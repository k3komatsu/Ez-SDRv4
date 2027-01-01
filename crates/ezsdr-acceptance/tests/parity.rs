//! VH-8 for the layout's keys (RM-27…RM-32, design 33 §6): the same selector and the same
//! Spec through MockRadio and through `UhdRadio` on a `FakeDevice`, compared directly —
//! `PrepareReport.effective`, the declared SampleClocks (node and ratio), the same refusals,
//! and a short run's clock records and Manifest `segments` rows, per stream (0 and 1). PO-8: only
//! this crate may pair two Modules, so the two rigs are copies of `ezsdr-mock-radio`'s
//! `mock_layout.rs` and `ezsdr-radio-uhd`'s `fake.rs` harnesses, not shared code.
//!
//! What is not compared, by design: the device calls and read-backs (MockRadio has no
//! device), the UHD-only opening checks (the subdev spec, the serial, the rate set, the
//! front ends — UR-5, items 2–5) and the UHD-only refusals (UR-12's read-back, UR-21's
//! target kinds); block contents and physical instants beyond VH-8's own columns; and a
//! channel moving from one stream to another (RM-34, withdrawn: channel sets are fixed for
//! the Run). The Manifest's `sequence` is compared as an order, not as numbers: each
//! Provider counts its own arrivals from its own origin (MockRadio's faults first, uhd-control's
//! loss as 0). Both providers share `channels::Description`, so a shared mistake inside it
//! is invisible here: this file is a net for divergences, and the specs' own tests are the
//! ground truth.
//!
//! The Replay radio (8c-2c, the `rp_*` tests at the end): the same selector with `tx_replay: true` and the same Actions on MockRadio and on `UhdRadio` over a `FakeDevice` with a Replay block whose
//! link carries what the Vocabulary declares. Both Providers decide a Replay booking at one root tick (`rsubmit` pushes at `rel` and steps the Mock to `rel + 1 ms`, the first poll of the UHD control thread
//! after the push), and their refusals and earliest starts are compared against each other and against `ezsdr_radio::replay`, and each Stop end against the shared bound. The Stop bound is pinned from above twice: S8 by the end the record
//! shows, F2 by the earliest start of the booking placed right after the Stop. What is not compared there, by design: the poll delay of a real Session (the UHD control thread takes an Action up to 1 ms after its push, which moves its floor and `late_by_ns`
//! by as much; `rsubmit` aligns the two decision instants); the lease (the UHD Module hands the device one-second commands, two deep; the Mock models none, so `blocks` of a record differ: one command against
//! the Mock's block cuts); the UHD Manifest's `replay` rows (`upload`, `issue`, `end`: device ticks, the hold, the end kind; the Mock has no section to match them, and only S1, S7, S8, F3 and F5 read them: S1, S7 and S8 their kinds, `at` and `end_tick`, F3 the `upload` row's `bytes`, F5 the rows' counts, `cause`, `radiated`, `end_kind` and `end_tick`) and the queue's raw codes (in `ezsdr.radio.uhd.async`); the instant a Stop ends the record (the Mock records its model, the sample at or after the bound `max(s, at) + W`; the UHD Module
//! the radio's UNDERFLOW tick, which is inside it: S8 states both); the text of a cancellation (`MR-25: cancelled by stop`, `UR-26: cancelled by Stop`); and a device loss, with one device as with a bundle:
//! the Mock stops every device at the loss instant, while the UHD Module's healthy devices radiate their lease, up to two commands, about 2.7 s (KL-49), and a lost device's record closes at the end its
//! last command expected (KL-58, KL-16). That last one is a by-design difference: the Mock models no lease (KL-16), so no test pairs a loss in a Replay radio. The sealed `envelope.replay` object is compared (S1). F2 leaves uncompared the two Providers' `late_by_ns` and moved sample (the two stream clocks' sub-sample phases and the UHD receipt a few ticks after the push enter them; each is asserted against the shared floor with its own clock and Stop instant, and the moved samples may differ by one); F3 leaves uncompared a tiled length on the Mock, which has no upload row (its tiling is in its floor, which the late and on-time bookings bracket).

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration as Wall;

use ezsdr_kernel::binding::{AdmissionCheckRegistry, Binding, Violation};
use ezsdr_kernel::event::{Action, ActionId, Event, EventCollector, EventSource, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, ModuleId, ResourceId, RunId};
use ezsdr_kernel::module_api::{
    ActionReceiver, ActionSubmitter, AttachedPort, Authority, CoerceReport, Endpoint, ExecutionClass, ModuleRef, ModuleRegistry, Pacing, PrepareContext, ProfileRef, Provider, ProviderInstance,
    Requested, Version,
};
use ezsdr_kernel::plan::Fragment;
use ezsdr_kernel::policy::{EventKindRegistry, Policy};
use ezsdr_kernel::spec::{CapabilityValue, Constraint, Ident, Key, Namespace, Scalar, Value};
use ezsdr_kernel::stream::{BackPressure, BlockFlags, BlockRef, DataLink, DropCarry, PublishOutcome};
use ezsdr_kernel::time::{ClockDomain, ClockRegistry, Duration, EpochRef, ManualTimeAuthority, Rational, TimePoint};
use ezsdr_mock_radio::MockRadio;
use ezsdr_radio::payloads::{RxOverflowCause, RxOverflowPayload};
use ezsdr_radio_uhd::{Device, DeviceAuthority, FakeConfig, FakeDevice, FakeFault, UhdRadio};
use serde_json::json;

/// The marker the runners read when a real-time bound expires (note 51 §6.3): shared with the UHD tests.
#[path = "../../ezsdr-radio-uhd/tests/common/infra.rs"]
mod infra;
use infra::infra;

/// What this rig and the UHD tests' `Direct` share (note 51 stage 1c): the Action queue that withholds an Action until the device clock has moved past its push.
#[path = "../../ezsdr-radio-uhd/tests/common/rig.rs"]
mod rig;
use rig::{AuthorityGuard, assert_joined, assert_stands_still};

/// The cf32 value of the sc16 code `q`: a waveform that is told apart by value is built from codes, so the UHD Module's quantization leaves it as it is (#74 S3a).
fn g(q: i16) -> f32 {
    ezsdr_hostmem::dequantize(q)
}

/// The O1 spec oracle (design note 49 §5.4.11): one source shared with the UHD and Mock tests; it names no Provider type.
mod oracle;

const ROOT_HZ: i64 = 200_000_000;

fn ms(n: i64) -> i64 {
    n * ROOT_HZ / 1_000
}

fn key(name: &str) -> Key {
    Key::parse(name).unwrap()
}

fn rid(path: &str) -> ResourceId {
    ResourceId::parse(path).unwrap()
}

/// One registered SampleClock as both rigs compare it: `(node, ratio, origin, ended)`.
type ClockRow = (String, (u64, u64), i64, Option<i64>);

fn eq(value: Scalar) -> Constraint {
    Constraint::Eq { value }
}

/// The selector's shared layout values (design 33 D5).
fn selector(rx: &[&str], tx: &[&str]) -> BTreeMap<Ident, Value> {
    let list = |elements: &[&str]| Value::List(elements.iter().map(|e| Scalar::from(*e)).collect());
    BTreeMap::from([(Ident::parse("rx").unwrap(), list(rx)), (Ident::parse("tx").unwrap(), list(tx))])
}

fn mock_binding(mut selector: BTreeMap<Ident, Value>) -> Binding {
    selector.insert(Ident::parse("id").unwrap(), Value::from("radio".to_owned()));
    Binding {
        module: ModuleRef { id: ModuleId::parse("ezsdr.radio.mock").unwrap(), version: Version::new(2, 0, 0) }.into(),
        selector,
        profile: Some(ProfileRef { name: "x3xx".to_owned(), version: Version::new(0, 1, 0) }.into()),
        feed: None,
    }
}

fn uhd_binding(mut selector: BTreeMap<Ident, Value>) -> Binding {
    selector.insert(Ident::parse("args").unwrap(), Value::List(vec![Scalar::from("type=fake")]));
    selector.insert(Ident::parse("id").unwrap(), Value::from("radio".to_owned()));
    Binding {
        module: ModuleRef { id: ModuleId::parse("ezsdr.radio.uhd").unwrap(), version: Version::new(0, 4, 0) }.into(),
        selector,
        profile: Some(ProfileRef { name: "x3xx".to_owned(), version: Version::new(0, 1, 0) }.into()),
        feed: None,
    }
}

fn requested(constraints: &[(&str, Constraint)]) -> Requested {
    Requested { resource: rid("radio"), constraints: constraints.iter().map(|(name, constraint)| (key(name), constraint.clone())).collect() }
}

/// RM-30: no channel is in a stream unless a request puts it there; these comparisons receive on
/// c0, so a request that does not name it gets it, on both providers alike.
fn with_rx0<'a>(provider: &dyn ezsdr_kernel::module_api::Provider, constraints: &[(&'a str, Constraint)]) -> Vec<(&'a str, Constraint)> {
    let mut constraints = constraints.to_vec();
    if provider.instance().tree.capabilities.contains_key(&Key::parse("radio.rx.c0.stream").unwrap()) && !constraints.iter().any(|(name, _)| *name == "radio.rx.c0.stream") {
        constraints.push(("radio.rx.c0.stream", Constraint::Eq { value: Scalar::from(0) }));
    }
    constraints
}

fn fragment(module: ModuleRef, constraints: &[(&str, Constraint)]) -> Fragment {
    Fragment { id: Ident::parse("radio").unwrap(), instance: module, role: ezsdr_kernel::module_api::Role::Provider, content: json!({ "selector": {}, "requested": requested(constraints) }) }
}

// ---------------------------------------------------------------- the Mock's rig

struct Queue {
    actions: rig::Stamped<(Action, bool, Option<ezsdr_kernel::module_api::GeneratedWaveform>)>,
    given: AtomicU64,
}

impl ActionReceiver for Queue {
    fn recv(&self) -> Option<ezsdr_kernel::module_api::Dispatched> {
        self.actions.take().map(|(action, untimed, generated)| {
            let node = action.target().and_then(|target| match target {
                Target::Resource { resource, path } if path.is_empty() => rid(resource.as_str()).into(),
                Target::Resource { resource, path } => Some(rid(&format!("{resource}/{path}"))),
                _ => None,
            });
            let id = ActionId(self.given.fetch_add(1, Ordering::SeqCst) + 1);
            let dispatched = if untimed { ezsdr_kernel::module_api::Dispatched::new_untimed(id, action, node) } else { ezsdr_kernel::module_api::Dispatched::new(id, action, node) };
            match generated {
                Some(waveform) => dispatched.with_waveform(waveform),
                None => dispatched,
            }
        })
    }
}

impl Queue {
    /// `clock` is the device clock of a rig whose thread drives it, `None` for the Mock's (see `rig::Stamped`).
    fn new(clock: Option<ezsdr_radio_uhd::HostClock>) -> Queue {
        Queue { actions: rig::Stamped::new(clock), given: AtomicU64::new(0) }
    }

    /// The Actions the Provider has not taken yet: an empty queue means the control thread
    /// has taken the last one; its booking follows while the device clock stands still.
    fn queued(&self) -> usize {
        self.actions.len()
    }
}

struct Accepting;
impl ActionSubmitter for Accepting {
    fn submit(&self, _action: Action) -> Result<ActionId, Vec<Violation>> {
        Ok(ActionId(1))
    }
}

struct MemLink {
    queue: Mutex<VecDeque<BlockRef>>,
    /// The policy it answers (RM-38's admission, SC-19).
    policy: BackPressure,
    /// `Full` for a block whose first sample lies in one of these `[from, to)` ranges, and
    /// `Accepted` elsewhere; `None` is the drop-class link that never answers `Full` (RM-38).
    script: Option<Script>,
}

/// A scripted link's answers, and what it saw: RM-38's discard is scripted by the block's first
/// sample in its own SampleClock, so both Providers meet the same script whatever their blocks.
struct Script {
    ranges: Vec<(i64, i64)>,
    /// Every `(first sample, len)` it answered `Full` for, in order.
    refused: Mutex<Vec<(i64, u32)>>,
    /// Every `(first sample, len)` it accepted, in order.
    accepted: Mutex<Vec<(i64, u32)>>,
    /// `(domain, first sample)` it has published; a second publish of one is the Provider's defect.
    seen: Mutex<std::collections::BTreeSet<(ClockDomainId, i64)>>,
}

impl MemLink {
    fn new() -> MemLink {
        MemLink::with_policy(BackPressure::DropOldest)
    }

    /// A link with this policy that accepts every block (RM-38's admitted cases, P8-7).
    fn with_policy(policy: BackPressure) -> MemLink {
        MemLink { queue: Mutex::new(VecDeque::new()), policy, script: None }
    }

    /// A `Block` link that answers `Full` where the block's first sample lies in `ranges` (RM-38).
    fn scripted(ranges: &[(i64, i64)]) -> MemLink {
        MemLink {
            queue: Mutex::new(VecDeque::new()),
            policy: BackPressure::Block,
            script: Some(Script { ranges: ranges.to_vec(), refused: Mutex::new(Vec::new()), accepted: Mutex::new(Vec::new()), seen: Mutex::new(std::collections::BTreeSet::new()) }),
        }
    }

    fn take_blocks(&self) -> Vec<BlockRef> {
        self.queue.lock().unwrap().drain(..).collect()
    }

    /// The `(first sample, len)` of every block the script answered `Full` for, in order.
    fn refused(&self) -> Vec<(i64, u32)> {
        self.script.as_ref().map(|script| script.refused.lock().unwrap().clone()).unwrap_or_default()
    }

    /// The `(first sample, len)` of every block the script accepted, in order.
    fn accepted(&self) -> Vec<(i64, u32)> {
        self.script.as_ref().map(|script| script.accepted.lock().unwrap().clone()).unwrap_or_default()
    }
}

impl DataLink for MemLink {
    fn publish(&self, block: BlockRef) -> PublishOutcome {
        let outcome = if let Some(script) = &self.script {
            let header = block.header();
            let first = header.first_sample_time;
            let ticks = first.ticks_in(first.domain()).expect("a block's first sample is a tick of its own clock");
            assert!(script.seen.lock().unwrap().insert((first.domain(), ticks)), "test link: first sample {ticks} was published twice");
            if script.ranges.iter().any(|(from, to)| (*from..*to).contains(&ticks)) {
                script.refused.lock().unwrap().push((ticks, header.len));
                return PublishOutcome::Full;
            }
            script.accepted.lock().unwrap().push((ticks, header.len));
            PublishOutcome::Accepted
        } else {
            PublishOutcome::Accepted
        };
        let mut queue = self.queue.lock().unwrap();
        if queue.len() < 64 {
            queue.push_back(block);
        } else {
            queue.pop_front();
            queue.push_back(block);
        }
        outcome
    }
    fn receive(&self) -> Option<(BlockRef, DropCarry)> {
        self.queue.lock().unwrap().pop_front().map(|block| (block, DropCarry::default()))
    }
    fn drops(&self) -> u64 {
        0
    }
    fn take_drop_carry(&self) -> DropCarry {
        DropCarry::default()
    }
    fn policy(&self) -> BackPressure {
        self.policy
    }
}

struct MockRig {
    mock: MockRadio,
    clocks: Arc<ClockRegistry>,
    time: Arc<ManualTimeAuthority>,
    root: ClockDomainId,
    actions: Arc<Queue>,
    effective: BTreeMap<Key, Value>,
    events: Arc<EventCollector>,
    rx_links: Vec<Arc<MemLink>>,
}

impl MockRig {
    fn new(selector: BTreeMap<Ident, Value>, constraints: &[(&str, Constraint)]) -> MockRig {
        MockRig::with_ports(selector, constraints, &["rx0"])
    }

    /// With one link on each named receive port (RM-29: `rx0`, `rx1`, …), so that every
    /// stream a comparison runs has its own.
    fn with_ports(selector: BTreeMap<Ident, Value>, constraints: &[(&str, Constraint)], ports: &[&str]) -> MockRig {
        Self::with_run(selector, constraints, ports, BTreeMap::new(), BTreeMap::new())
    }

    /// With the links this test attaches, one policy each, so that one port can carry a `Block`
    /// link beside a drop-class one (RM-38's admission, P8-7).
    fn with_link_policies(selector: BTreeMap<Ident, Value>, constraints: &[(&str, Constraint)], links: &[(&str, BackPressure)]) -> Result<MockRig, ezsdr_kernel::module_api::ModuleError> {
        let links: Vec<(&str, Arc<MemLink>)> = links.iter().map(|(port, policy)| (*port, Arc::new(MemLink::with_policy(*policy)))).collect();
        Self::with_links(selector, constraints, &links, BTreeMap::new(), BTreeMap::new())
    }

    fn with_run(
        selector: BTreeMap<Ident, Value>,
        constraints: &[(&str, Constraint)],
        ports: &[&str],
        inputs: BTreeMap<ContentHash, Arc<[u8]>>,
        environment: BTreeMap<ezsdr_kernel::spec::Namespace, serde_json::Value>,
    ) -> MockRig {
        let links: Vec<(&str, Arc<MemLink>)> = ports.iter().map(|port| (*port, Arc::new(MemLink::new()))).collect();
        Self::with_links(selector, constraints, &links, inputs, environment).unwrap()
    }

    fn with_links(
        selector: BTreeMap<Ident, Value>,
        constraints: &[(&str, Constraint)],
        ports: &[(&str, Arc<MemLink>)],
        inputs: BTreeMap<ContentHash, Arc<[u8]>>,
        environment: BTreeMap<ezsdr_kernel::spec::Namespace, serde_json::Value>,
    ) -> Result<MockRig, ezsdr_kernel::module_api::ModuleError> {
        let mut mock = MockRadio::from_binding(&mock_binding(selector))?;
        mock = mock.with_medium(ezsdr_sim::channel::Medium::new());
        let clocks = Arc::new(ClockRegistry::new());
        let root = ClockDomainId::local(41);
        clocks.register(ClockDomain::root(root, Rational::new(ROOT_HZ as u64, 1).unwrap(), EpochRef::Arbitrary { set_by: "vh8".to_owned() })).unwrap();
        let time = Arc::new(ManualTimeAuthority::new(clocks.clone(), root, &[], Pacing::FreeRunning).unwrap());
        let actions = Arc::new(Queue::new(None));
        let mut kinds = EventKindRegistry::with_kernel_kinds();
        ezsdr_radio::register(&mut ModuleRegistry::new(), &mut AdmissionCheckRegistry::new(), &mut kinds).unwrap();
        ezsdr_sim::register(&mut ModuleRegistry::new(), &mut AdmissionCheckRegistry::new(), &mut kinds).unwrap();
        let stream_nodes: Vec<ResourceId> = mock.instance().tree.children.iter().map(|child| child.id.clone()).collect();
        let sources: Vec<EventSource> = std::iter::once(rid("radio")).chain(stream_nodes).map(|node| EventSource::Node { node }).collect();
        let event_kinds = kinds.kinds();
        let pairs: Vec<_> = sources.into_iter().flat_map(|source| event_kinds.iter().cloned().map(move |kind| (source.clone(), kind))).collect();
        let events = Arc::new(EventCollector::new(&pairs, &event_kinds, 4096, &Policy::default()).decoding(&kinds));
        let rx_links: Vec<Arc<MemLink>> = ports.iter().map(|(_, link)| link.clone()).collect();
        let links = ports.iter().map(|(port, link)| AttachedPort::new(Ident::parse("radio").unwrap(), Ident::parse(port).unwrap(), Endpoint::StreamOut(link.clone()))).collect();
        let ctx = {
            let mut ctx = PrepareContext::testing(EventSource::Node { node: rid("radio") }, time.clone(), clocks.clone(), events.clone(), actions.clone(), Arc::new(Accepting));
            ctx.run = RunId::from_string("vh8-mock".to_owned());
            ctx.class = ExecutionClass::Simulation;
            ctx.environment = Arc::new(environment);
            ctx.inputs = Arc::new(inputs);
            ctx.links = links;
            ctx.host_budget = RelativeBudget::new(Duration::new(ClockDomainId::HOST_MONOTONIC, 5_000_000_000)).unwrap();
            ctx
        };
        let constraints = with_rx0(&mock, constraints);
        let prepared = mock.prepare(&fragment(ModuleRef { id: ModuleId::parse("ezsdr.radio.mock").unwrap(), version: Version::new(2, 0, 0) }, &constraints), ctx)?;
        Ok(MockRig { mock, clocks, time, root, actions, effective: prepared.effective, events, rx_links })
    }

    /// `arm` and `start` at `t0`, both in root ticks.
    fn arm_start(&mut self, t0: i64) {
        self.mock.arm().unwrap();
        self.mock.start(Some(TimePoint::new(self.root, t0))).unwrap();
    }

    fn step(&mut self, tick: i64) {
        self.time.advance_to(TimePoint::new(self.root, tick)).unwrap();
        self.mock.step(TimePoint::new(self.root, tick)).unwrap();
    }

    fn push(&self, action: Action) {
        self.actions.actions.push((action, false, None));
    }

    fn push_untimed(&self, action: Action) {
        self.actions.actions.push((action, true, None));
    }

    fn stop_at(&self, node: &str) {
        self.push(Action::Stop { target: Some(Target::Resource { resource: Ident::parse("radio").unwrap(), path: node.to_owned() }) });
    }

    /// The declared clocks as `(node, ratio)`, smallest first (TM-12).
    fn declared(&self) -> Vec<(String, (u64, u64))> {
        let mut clocks: Vec<_> = self
            .clocks
            .declared_sample_clocks()
            .into_iter()
            .filter_map(|handle| Some((handle.stream()?.path().to_owned(), (handle.root_ticks_per_tick().num(), handle.root_ticks_per_tick().den()))))
            .collect();
        clocks.sort();
        clocks
    }

    /// The registered clocks as `(node, ratio, origin, ended)`, smallest first (TM-13d).
    fn records(&self) -> Vec<ClockRow> {
        let mut records: Vec<_> = self
            .clocks
            .sample_clock_records()
            .into_iter()
            .filter_map(|record| {
                let origin = record.origin.ticks_in(record.root).unwrap();
                Some((record.stream()?.path().to_owned(), (record.root_ticks_per_tick.num(), record.root_ticks_per_tick.den()), origin, record.ended_at.map(|end| end.ticks_in(record.root).unwrap())))
            })
            .collect();
        records.sort();
        records
    }

    fn events(&self) -> Vec<ezsdr_kernel::event::Event> {
        self.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0))
    }

    fn finish_in_place(&mut self) -> ProviderInstance {
        self.mock.stop(ezsdr_kernel::module_api::StopMode::Orderly).unwrap();
        self.mock.cleanup();
        self.mock.instance().clone()
    }

    /// `stop` and `cleanup`, as the Manifest's sections are written (MR-27).
    fn finish(mut self) -> ProviderInstance {
        self.finish_in_place()
    }

    /// `finish_in_place` with `Abort`: the receive cut is the first sample not delivered
    /// (RM-16), and the clock and the events are read after it.
    fn finish_abort_in_place(&mut self) -> ProviderInstance {
        self.mock.stop(ezsdr_kernel::module_api::StopMode::Abort).unwrap();
        self.mock.cleanup();
        self.mock.instance().clone()
    }
}

use ezsdr_kernel::time::RelativeBudget;

// ---------------------------------------------------------------- the UHD rig

struct UhdRig {
    /// First, so that it drops before the Authority: `DeviceAuthority::drop` waits in real time for `uhd-clock`, and a thread still registered (busy) would hold the clock that
    /// `uhd-clock` may be asleep on (note 51 §4.2).
    _driver: ezsdr_radio_uhd::host::Driver,
    radio: UhdRadio,
    device: Arc<FakeDevice>,
    clocks: Arc<ClockRegistry>,
    time: Arc<dyn ezsdr_kernel::time::TimeAuthority>,
    root: ClockDomainId,
    actions: Arc<Queue>,
    effective: BTreeMap<Key, Value>,
    events: Arc<EventCollector>,
    seen_events: Mutex<Vec<ezsdr_kernel::event::Event>>,
    rx_links: Vec<Arc<MemLink>>,
    _authority: AuthorityGuard,
}

impl UhdRig {
    fn new(selector: BTreeMap<Ident, Value>, constraints: &[(&str, Constraint)], config: FakeConfig) -> Result<UhdRig, ezsdr_kernel::module_api::ModuleError> {
        UhdRig::with_ports(selector, constraints, config, &["rx0"])
    }

    /// With one link on each named receive port, as `MockRig::with_ports` (RM-29).
    fn with_ports(selector: BTreeMap<Ident, Value>, constraints: &[(&str, Constraint)], config: FakeConfig, ports: &[&str]) -> Result<UhdRig, ezsdr_kernel::module_api::ModuleError> {
        Self::with_run(selector, constraints, config, ports, BTreeMap::new())
    }

    /// With the links a test attaches, one policy each, as `MockRig::with_link_policies` (P8-7).
    fn with_link_policies(
        selector: BTreeMap<Ident, Value>,
        constraints: &[(&str, Constraint)],
        config: FakeConfig,
        links: &[(&str, BackPressure)],
    ) -> Result<UhdRig, ezsdr_kernel::module_api::ModuleError> {
        let links: Vec<(&str, Arc<MemLink>)> = links.iter().map(|(port, policy)| (*port, Arc::new(MemLink::with_policy(*policy)))).collect();
        Self::with_links(selector, constraints, config, &links, BTreeMap::new())
    }

    fn with_run(
        selector: BTreeMap<Ident, Value>,
        constraints: &[(&str, Constraint)],
        config: FakeConfig,
        ports: &[&str],
        inputs: BTreeMap<ContentHash, Arc<[u8]>>,
    ) -> Result<UhdRig, ezsdr_kernel::module_api::ModuleError> {
        let links: Vec<(&str, Arc<MemLink>)> = ports.iter().map(|port| (*port, Arc::new(MemLink::new()))).collect();
        Self::with_links(selector, constraints, config, &links, inputs)
    }

    fn with_links(
        selector: BTreeMap<Ident, Value>,
        constraints: &[(&str, Constraint)],
        config: FakeConfig,
        ports: &[(&str, Arc<MemLink>)],
        inputs: BTreeMap<ContentHash, Arc<[u8]>>,
    ) -> Result<UhdRig, ezsdr_kernel::module_api::ModuleError> {
        // `TxBlocks` is a permanent busy loop in `tx_send`: on the rig's manual clock it freezes the clock for good, and every wait of the rig would hang.
        assert!(!config.faults.contains(&FakeFault::TxBlocks), "the rig refuses FakeFault::TxBlocks: it stops the manual clock for good");
        let device = Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, ..config }));
        let clocks = Arc::new(ClockRegistry::new());
        // One `Bundle` for the Authority and the radio, as the server builds it (UR-4).
        let bundle = ezsdr_radio_uhd::Bundle::one(device.clone());
        let authority = DeviceAuthority::new(bundle.clone(), clocks.clone(), &[ezsdr_radio_uhd::OneDevice::internal("type=fake")]).unwrap_or_else(|error| {
            // The Authority's first read has a real-time bound (UR-7, 5 s): an expiry is the host's, so it is a marker (note 51 §6.2).
            if error.contains("did not come within") {
                infra::infra(&format!("the rig's Authority: {error}"));
            }
            panic!("{error}")
        });
        let (time, root) = (authority.time(), authority.root());
        let mut registry = ModuleRegistry::new();
        let (mut checks, mut kinds) = (AdmissionCheckRegistry::new(), EventKindRegistry::with_kernel_kinds());
        ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).unwrap();
        let pairs: Vec<_> = ["radio", "radio/rx/s0", "radio/tx/s0", "radio/rx/s1", "radio/tx/s1"]
            .iter()
            .flat_map(|source| kinds.kinds().into_iter().map(move |kind| (EventSource::Node { node: rid(source) }, kind)))
            .collect();
        let events = Arc::new(EventCollector::new(&pairs, &kinds.kinds(), 4096, &Policy::default()).decoding(&kinds));
        let queue = Arc::new(Queue::new(Some(device.host())));
        let rx_links: Vec<Arc<MemLink>> = ports.iter().map(|(_, link)| link.clone()).collect();
        let ctx = {
            let mut ctx = PrepareContext::testing(EventSource::Node { node: rid("radio") }, time.clone(), clocks.clone(), events.clone(), queue.clone(), Arc::new(Accepting));
            ctx.run = RunId::from_string("vh8-uhd".to_owned());
            ctx.class = ExecutionClass::Hardware;
            // UR-41: the UHD side needs an envelope; this one limits nothing.
            ctx.environment = Arc::new(BTreeMap::from([(Namespace::parse("radio.rf_envelope").unwrap(), json!({ "allowed_bands": [{ "lo_hz": -1e11, "hi_hz": 1e11 }] }))]));
            ctx.inputs = Arc::new(inputs);
            ctx.links = ports.iter().map(|(port, link)| AttachedPort::new(Ident::parse("radio").unwrap(), Ident::parse(port).unwrap(), Endpoint::StreamOut(link.clone()))).collect();
            ctx.host_budget = RelativeBudget::new(Duration::new(ClockDomainId::HOST_MONOTONIC, 5_000_000_000)).unwrap();
            ctx
        };
        let mut radio = UhdRadio::from_binding(&uhd_binding(selector), bundle)?;
        let constraints = with_rx0(&radio, constraints);
        let prepared = radio.prepare(&fragment(ezsdr_radio_uhd::module_ref(), &constraints), ctx)?;
        // Last, so that no error or unwind path above holds a live registration; the Authority's first read (5 s) and `prepare` stay outside it.
        let driver = device.host().drive();
        Ok(UhdRig {
            _driver: driver,
            radio,
            device,
            clocks,
            time,
            root,
            actions: queue,
            effective: prepared.effective,
            events,
            seen_events: Mutex::new(Vec::new()),
            rx_links,
            _authority: AuthorityGuard::new(authority),
        })
    }

    fn push(&self, action: Action) {
        self.actions.actions.push((action, false, None));
    }

    fn push_untimed(&self, action: Action) {
        self.actions.actions.push((action, true, None));
    }

    fn stop_at(&self, node: &str) {
        self.push(Action::Stop { target: Some(Target::Resource { resource: Ident::parse("radio").unwrap(), path: node.to_owned() }) });
    }

    fn arm(&mut self) -> Result<(), ezsdr_kernel::module_api::ModuleError> {
        self.radio.arm()
    }

    fn start(&mut self, t0: i64) -> Result<(), ezsdr_kernel::module_api::ModuleError> {
        self.radio.start(Some(TimePoint::new(self.root, t0)))
    }

    /// A wait on the device's host clock: the rig's thread is a participant (`_driver`), so it is idle here and the device's time advances; between waits it is busy and the clock stands
    /// (note 51 §4.2).
    fn settle(&mut self, wall: Wall) {
        self.device.host().sleep(wall);
        self.end_wait();
    }

    /// Advances the device clock to `tick`, as an idle participant, letting its threads run on the way.
    fn wait_until(&mut self, tick: i64) {
        let _ = self.time.wait_until(TimePoint::new(self.root, tick));
        self.end_wait();
    }

    /// The end of every wait that ends on an instant the test chose (R1, test plan 1c "M3"; the polls of `wait_for_events` end on an observed state, which is whole once seen): one microsecond more on the clock, so every participant due at the instant the wait ended on has run (M4 holds
    /// the instant until each has), and what the test then observes is what happened up to that instant. The order of the test thread and a poll at the instant *after* it is the queue's, not the wait's:
    /// an Action is received at the first poll strictly after its push (R2, `rig::Stamped`).
    fn end_wait(&self) {
        self.device.host().sleep(Wall::from_micros(1));
    }

    fn declared(&self) -> Vec<(String, (u64, u64))> {
        let mut clocks: Vec<_> = self
            .clocks
            .declared_sample_clocks()
            .into_iter()
            .filter_map(|handle| Some((handle.stream()?.path().to_owned(), (handle.root_ticks_per_tick().num(), handle.root_ticks_per_tick().den()))))
            .collect();
        clocks.sort();
        clocks
    }

    /// The registered clocks as `(node, ratio, origin, ended)`, smallest first (TM-13d).
    fn records(&self) -> Vec<ClockRow> {
        let mut records: Vec<_> = self
            .clocks
            .sample_clock_records()
            .into_iter()
            .filter_map(|record| {
                let origin = record.origin.ticks_in(record.root).unwrap();
                Some((record.stream()?.path().to_owned(), (record.root_ticks_per_tick.num(), record.root_ticks_per_tick.den()), origin, record.ended_at.map(|end| end.ticks_in(record.root).unwrap())))
            })
            .collect();
        records.sort();
        records
    }

    fn events(&self) -> Vec<ezsdr_kernel::event::Event> {
        let mut seen = self.seen_events.lock().unwrap();
        seen.extend(self.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)));
        std::mem::take(&mut *seen)
    }

    fn wait_for_event(&self, what: &str, reached: impl Fn(&ezsdr_kernel::event::Event) -> bool) {
        self.wait_for_events(what, 1, reached);
    }

    fn wait_for_events(&self, what: &str, count: usize, reached: impl Fn(&ezsdr_kernel::event::Event) -> bool) {
        self.wait_for_events_within(what, count, reached, Wall::from_secs(5), Wall::from_secs(10));
    }

    /// Two bounds. `horizon` is device time, the one the events must come in: a plain failure, the test's own verdict (a row killed because an event does not come is `killed`, note 51 §6.5).
    /// `bound` is real time (the polls are clock waits, which a stopped clock never ends); its expiry is the host's, so it writes the marker (§6.2). The horizon is checked first, so a failure
    /// that took `horizon` of device time stays a verdict. Arguments only so that a fixture can expire either.
    fn wait_for_events_within(&self, what: &str, count: usize, reached: impl Fn(&ezsdr_kernel::event::Event) -> bool, horizon: Wall, bound: Wall) {
        let begun = self.device.host().now();
        let deadline = std::time::Instant::now() + bound;
        loop {
            let mut seen = self.seen_events.lock().unwrap();
            seen.extend(self.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)));
            if seen.iter().filter(|event| reached(event)).count() >= count {
                return;
            }
            drop(seen);
            assert!(self.device.host().now() - begun < horizon, "{what} did not come within {horizon:?} of device time: {:?}", self.device.calls());
            if std::time::Instant::now() >= deadline {
                infra::infra(&format!("the rig's wait for {what} did not end within {bound:?}"));
                panic!("timed out waiting for {what}: {:?}", self.device.calls());
            }
            self.device.host().sleep(Wall::from_millis(1));
        }
    }

    fn finish_in_place(&mut self) -> ProviderInstance {
        self.radio.stop(ezsdr_kernel::module_api::StopMode::Orderly).unwrap();
        self.radio.cleanup();
        self.radio.instance().clone()
    }

    /// The Provider's sections as `cleanup` writes them (UR-30).
    fn finish(mut self) -> ProviderInstance {
        self.finish_in_place()
    }

    /// `finish_in_place` with `Abort`: the receive cut is the first sample not delivered
    /// (RM-16), and the clock and the events are read after it.
    fn finish_abort_in_place(&mut self) -> ProviderInstance {
        self.radio.stop(ezsdr_kernel::module_api::StopMode::Abort).unwrap();
        self.radio.cleanup();
        self.radio.instance().clone()
    }
}

// ---------------------------------------------------------------- the comparisons

#[test]
fn vh_8_the_two_providers_prepare_one_layout_alike() {
    // Design 33 §6: one selector and one Spec, two Providers — `effective` is RM-30's key
    // set with the same values, and the declared SampleClocks are the same nodes and ratios
    // (the root at 200 MHz makes MockRadio's ratio `root_rate × N / 200 MHz` the same `N`).
    type Case = (&'static str, Vec<&'static str>, Vec<&'static str>, Vec<(&'static str, Constraint)>, Vec<&'static str>);
    let cases: [Case; 4] = [
        ("defaults", vec!["0:A:ubx:0", "0:B:ubx:0"], vec!["0:A:ubx:0"], vec![], vec!["UBX", "UBX"]),
        ("mixed boards, receive", vec!["0:A:ubx:0", "0:B:basic_rx:0"], vec!["0:A:ubx:0"], vec![], vec!["UBX", "BasicRX"]),
        ("mixed boards, transmit", vec!["0:A:ubx:0"], vec!["0:A:ubx:0", "0:B:lf_tx:0"], vec![("radio.tx.c0.stream", eq(Scalar::from(0)))], vec!["UBX", "LFTX"]),
        (
            "explicit values",
            vec!["0:A:ubx:0", "0:B:basic_rx:0"],
            vec!["0:A:ubx:0"],
            vec![
                ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1.1e9).unwrap())),
                ("radio.rx.c1.frequency_hz", eq(Scalar::try_from(1e6).unwrap())),
                ("radio.rx.c1.antenna", eq(Scalar::from("A"))),
                ("radio.rx.c1.stream", eq(Scalar::from(-1))),
                ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(10e6).unwrap())),
            ],
            vec!["UBX", "BasicRX"],
        ),
    ];
    for (name, rx, tx, constraints, front_ends) in cases {
        let constraints: Vec<(&str, Constraint)> = constraints;
        let mock = MockRig::new(selector(&rx, &tx), &constraints);
        let config = FakeConfig { front_ends, serial: format!("vh8-{name}"), ..FakeConfig::default() };
        let uhd = UhdRig::new(selector(&rx, &tx), &constraints, config).unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert_eq!(mock.effective, uhd.effective, "{name}: the effective configuration");
        assert_eq!(mock.declared(), uhd.declared(), "{name}: the declared SampleClocks");
        assert!(!mock.declared().is_empty(), "{name}: a clock is declared");
    }
    // The expected values themselves, so that both providers erring alike is caught too
    // (they share `channels::Description`): like `x3xx.rs`'s comparisons, one case's
    // defaults and one case's ratios.
    let mock = MockRig::new(selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0"]), &[]);
    assert_eq!(mock.effective[&key("radio.rx.c0.stream")], Value::from(0));
    assert_eq!(mock.effective[&key("radio.rx.c1.stream")], Value::from(-1));
    assert_eq!(mock.effective[&key("radio.rx.c0.frequency_hz")], Value::num(1e9).unwrap());
    assert_eq!(mock.effective[&key("radio.rx.c0.antenna")], Value::from("RX2"));
    assert_eq!(mock.effective[&key("radio.rx.s0.sample_rate_hz")], Value::num(1e6).unwrap());
    assert_eq!(mock.declared(), [("radio/rx/s0".to_owned(), (200, 1))]);
}

#[test]
fn vh_8_a_named_selector_prepares_as_the_unnamed_one_on_both_providers() {
    // RM-28: a name after `#` reaches no Provider's behaviour. For each layout, written plain and named: each
    // Provider's `effective` and declared SampleClocks equal its own plain ones and the other Provider's.
    let values = [("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1.1e9).unwrap())), ("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(10e6).unwrap()))];
    type Case<'a> = (&'a [&'a str], &'a [&'a str], &'a [&'a str], &'a [&'a str], Vec<&'a str>);
    let cases: [Case; 2] = [
        (&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0"], &["0:A:ubx:0#loop-rx", "0:B:ubx:0#mon"], &["0:A:ubx:0#loop-tx"], vec!["UBX", "UBX"]),
        (&["0:A:ubx:0", "0:B:basic_rx:0"], &["0:A:ubx:0"], &["0:A:ubx:0", "0:B:basic_rx:0#aux"], &["0:A:ubx:0#out"], vec!["UBX", "BasicRX"]),
    ];
    for (index, (rx, tx, named_rx, named_tx, front_ends)) in cases.into_iter().enumerate() {
        let rigs = |rx: &[&str], tx: &[&str], tag: &str| {
            let config = FakeConfig { front_ends: front_ends.clone(), serial: format!("vh8-named-{index}-{tag}"), ..FakeConfig::default() };
            (MockRig::new(selector(rx, tx), &values), UhdRig::new(selector(rx, tx), &values, config).unwrap())
        };
        let (plain_mock, plain_uhd) = rigs(rx, tx, "plain");
        let (named_mock, named_uhd) = rigs(named_rx, named_tx, "named");
        assert_eq!(plain_mock.effective, named_mock.effective, "case {index}: the Mock's effective configuration");
        assert_eq!(plain_uhd.effective, named_uhd.effective, "case {index}: the UHD Module's effective configuration");
        assert_eq!(named_mock.effective, named_uhd.effective, "case {index}: the Providers agree on a named selector");
        assert_eq!((plain_mock.declared(), plain_uhd.declared()), (named_mock.declared(), named_uhd.declared()), "case {index}: the declared SampleClocks");
        assert_eq!(named_mock.declared(), named_uhd.declared(), "case {index}");
        assert!(!named_mock.declared().is_empty());
    }
}

#[test]
fn vh_8_a_refusal_is_the_same_key_and_reason() {
    // Design 33 §6: the same Spec refused by both, with the same `(key, reason)` — the
    // `RM-` rules are the description's, which both Providers share.
    for constraints in [
        vec![("radio.rx.c2.gain_db", eq(Scalar::from(0)))],
        vec![("radio.rx.c0.frequency_hz", eq(Scalar::try_from(7e9).unwrap()))],
        vec![("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.antenna", eq(Scalar::from("TX/RX")))],
    ] {
        let selector = selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0"]);
        let mock = MockRig::new(selector.clone(), &[]);
        let uhd = UhdRig::new(selector, &[], FakeConfig::default()).unwrap();
        let request = requested(&constraints);
        let norm = |report: &CoerceReport| -> Vec<(Key, String)> { report.rejected.iter().map(|rejection| (rejection.key.clone(), rejection.reason.clone())).collect() };
        let mock_reported = norm(&mock.mock.coerce(&request).unwrap());
        let uhd_reported = norm(&uhd.radio.coerce(&request).unwrap());
        assert!(!mock_reported.is_empty(), "the Mock refuses: {constraints:?}");
        assert_eq!(mock_reported, uhd_reported, "{constraints:?}");
    }
}

#[test]
fn vh_8_the_same_transmit_stream_clock() {
    // Design 33 §6 and RM-25: both Providers register the transmit stream 0's clock at
    // `arm` on its lattice. The arm instants differ, so each provider's own lattice formula
    // is checked (`origin == lattice(arm instant, ratio)`, `origin % 200 == 0`).
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    let mut mock = MockRig::new(selector.clone(), &constraints);
    // The arm instant is each rig's own now; Mock's is zero, so its clock's origin is 0's
    // lattice (RM-25: the first lattice instant at or after `arm`).
    mock.arm_start(ms(2_000) + ms(1));
    let mut uhd = UhdRig::new(selector, &constraints, FakeConfig::default()).unwrap();
    uhd.arm().unwrap();
    let mock_records = mock.records();
    let uhd_records = uhd.records();
    let mock_tx = mock_records.iter().find(|record| record.0 == "radio/tx/s0").unwrap_or_else(|| panic!("{mock_records:?}"));
    let uhd_tx = uhd_records.iter().find(|record| record.0 == "radio/tx/s0").unwrap_or_else(|| panic!("{uhd_records:?}"));
    assert_eq!(mock_tx.0, uhd_tx.0, "the stream node");
    assert_eq!(mock_tx.1, uhd_tx.1, "the ratio");
    assert_eq!(mock_tx.2, ezsdr_radio::timeline::lattice(0, Rational::new(200, 1).unwrap()).unwrap(), "the Mock's origin is its arm instant's lattice");
    assert_eq!(uhd_tx.2 % 200, 0, "the UHD's origin is on the lattice");
}

#[test]
fn vh_8_a_channel_less_stream_is_the_same_on_both() {
    // Design 33 §6, item 12's send (b-5): a `start_rx` on a receive stream with no channel
    // is carried out as nothing, and a burst on a transmit stream with no channel is
    // refused naming no transmit channel — the same treatment on both Providers, and
    // neither registers a clock for such a stream.
    let constraints: [(&str, Constraint); 0] = [];
    let selector = selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    let mut mock = MockRig::new(selector.clone(), &constraints);
    let mut uhd = UhdRig::new(selector, &constraints, FakeConfig::default()).unwrap();
    let t0 = ms(2_000) + ms(1);
    mock.arm_start(t0);
    uhd.arm().unwrap();
    let uhd_t0 = uhd.time.now(uhd.root).unwrap().ticks_in(uhd.root).unwrap() + ms(2_000) + ms(1);
    uhd.start(uhd_t0).unwrap();
    uhd.wait_until(uhd_t0 + ms(5));
    uhd.settle(Wall::from_millis(5));
    mock.step(t0 + ms(5));
    // `start_rx` at the channel-less receive stream: carried out as nothing.
    let start = |node: &str| Action::Command {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: node.to_owned() },
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params: BTreeMap::new(),
        at: None,
    };
    mock.push(start("rx/s1"));
    mock.step(t0 + ms(20));
    uhd.actions.actions.push((start("rx/s1"), false, None));
    uhd.wait_until(uhd_t0 + ms(20));
    uhd.settle(Wall::from_millis(5));
    // A burst at the channel-less transmit stream: refused, no transmit channel named.
    let waveform = ezsdr_kernel::manifest::InputRef {
        id: Ident::parse("waveform").unwrap(),
        kind: ezsdr_kernel::spec::Namespace::parse("vh8").unwrap(),
        uri: "vh8://s1".to_owned(),
        hash: ContentHash::of(b"vh8-s1").unwrap(),
        size_bytes: 16,
        channels: None,
        contract: None,
    };
    let burst = |node: &str| Action::TxBurst {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: node.to_owned() },
        waveform: waveform.clone().into(),
        repeat: false,
        at: ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)),
        requested_at: None,
        late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
        metadata: BTreeMap::new(),
    };
    mock.push(burst("tx/s1"));
    mock.step(t0 + ms(30));
    uhd.actions.actions.push((burst("tx/s1"), false, None));
    uhd.wait_until(uhd_t0 + ms(30));
    uhd.settle(Wall::from_millis(5));
    let mock_rejected = rejected_reasons(&mock.events());
    let uhd_rejected = rejected_reasons(&uhd.events());
    assert_eq!(mock_rejected.len(), 1, "the Mock refuses the burst alone: {mock_rejected:?}");
    assert_eq!(uhd_rejected.len(), 1, "the UHD refuses the burst alone: {uhd_rejected:?}");
    for reason in [&mock_rejected[0], &uhd_rejected[0]] {
        assert!(reason.ends_with("no transmit channel is configured"), "{reason}");
    }
    for records in [mock.records(), uhd.records()] {
        assert!(records.iter().all(|record| !record.0.ends_with("/s1")), "no clock for a channel-less stream: {records:?}");
    }
}

/// Every `COMMAND_REJECTED` reason, in order (RM-22).
fn rejected_reasons(events: &[ezsdr_kernel::event::Event]) -> Vec<String> {
    events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).map(|event| event.payload["reason"].as_str().unwrap().to_owned()).collect()
}

// ---------------------------------------------------------------- the stream dimension

/// One Manifest segment row as both Providers name it (MR-27, UR-30): direction, stream,
/// the command that began the segment, its origin from T0, and its logical channels in block
/// order (design 33 D3's 6).
type SegmentRow = (String, u64, Option<u64>, i64, Vec<u64>);

/// A row's `sequence`: `null`, or an integer — a missing or other value fails (MR-27, UR-30).
fn sequence_of(row: &serde_json::Value) -> Option<u64> {
    let sequence = row.get("sequence").expect("a sequence");
    (!sequence.is_null()).then(|| sequence.as_u64().expect("an integer sequence"))
}

/// The rows of one Provider's `segments` section as the parity rows (RM-43): the Mock's `ezsdr.radio.mock.segments` and the UHD's
/// `ezsdr.radio.uhd.segments` share these fields, so one function reads both. It accepts a section that left rows out (RM-42: the first N of
/// a stream are there); a test that needs every row asserts `assert_left_nothing_out` itself.
fn segment_rows(instance: &ProviderInstance, namespace: &str, t0: i64) -> Vec<SegmentRow> {
    let rows = instance.sections[&Namespace::parse(namespace).unwrap()].as_array().unwrap_or_else(|| panic!("{namespace} is an array"));
    let mut segments: Vec<SegmentRow> = rows
        .iter()
        .map(|row| {
            (
                row["direction"].as_str().expect("a direction").to_owned(),
                row["stream"].as_u64().expect("a stream"),
                sequence_of(row),
                row["origin"]["ticks"].as_i64().expect("an origin") - t0,
                row["channels"].as_array().expect("the channels").iter().map(|channel| channel.as_u64().expect("a channel")).collect(),
            )
        })
        .collect();
    segments.sort();
    segments
}

/// The Mock's `ezsdr.radio.mock.segments` rows (MR-27, RM-43).
fn mock_segments(instance: &ProviderInstance, t0: i64) -> Vec<SegmentRow> {
    assert_left_nothing_out(instance, "ezsdr.radio.mock.segments");
    segment_rows(instance, "ezsdr.radio.mock.segments", t0)
}

/// The UHD's `ezsdr.radio.uhd.segments` rows as the same rows (UR-30, RM-43).
fn uhd_plan(instance: &ProviderInstance, t0: i64) -> Vec<SegmentRow> {
    assert_left_nothing_out(instance, "ezsdr.radio.uhd.segments");
    segment_rows(instance, "ezsdr.radio.uhd.segments", t0)
}

/// Two rigs of one stream comparison, armed and started at each one's own T0 — the Mock's
/// at `t0`, the UHD's at its own now plus the same lead after `arm` — and brought to the
/// same relative instant. The UHD's T0 is on the lattice every stream of these comparisons
/// shares (RM-25), so a cut and an origin at a whole number of milliseconds fall on the same
/// sample of both grids.
struct Started {
    mock: MockRig,
    uhd: UhdRig,
    t0: i64,
    uhd_t0: i64,
}

impl Started {
    fn new(selector: BTreeMap<Ident, Value>, constraints: &[(&str, Constraint)], ports: &[&str]) -> Started {
        Started::with_fake_config(selector, constraints, ports, FakeConfig::default())
    }

    fn with_fake_config(selector: BTreeMap<Ident, Value>, constraints: &[(&str, Constraint)], ports: &[&str], fake: FakeConfig) -> Started {
        Started::with_uhd_selector(selector, constraints, ports, fake, BTreeMap::new())
    }

    /// As `with_fake_config`, the UHD binding's selector given `uhd` beside the shared layout keys (the Mock refuses a key it does not know).
    fn with_uhd_selector(selector: BTreeMap<Ident, Value>, constraints: &[(&str, Constraint)], ports: &[&str], fake: FakeConfig, uhd: BTreeMap<Ident, Value>) -> Started {
        Started::build(selector, constraints, ports, fake, uhd, BTreeMap::new(), None, false)
    }

    /// Armed and started but **not** carried to T0 + 5 ms: an Action or a script the test installs
    /// after this lands before the UHD has read the samples it concerns (note 51 M4).
    fn booted(
        selector: BTreeMap<Ident, Value>,
        constraints: &[(&str, Constraint)],
        ports: &[&str],
        fake: FakeConfig,
        environment: BTreeMap<Namespace, serde_json::Value>,
        ranges: &[(i64, i64)],
    ) -> Started {
        Started::build(selector, constraints, ports, fake, BTreeMap::new(), environment, Some(ranges), true)
    }

    /// Both rigs armed and started at each one's own T0, with the receive links scripted (RM-38)
    /// when `ranges` is given, and carried to relative 5 ms unless `booted`.
    #[allow(clippy::too_many_arguments)]
    fn build(
        selector: BTreeMap<Ident, Value>,
        constraints: &[(&str, Constraint)],
        ports: &[&str],
        fake: FakeConfig,
        uhd: BTreeMap<Ident, Value>,
        environment: BTreeMap<Namespace, serde_json::Value>,
        ranges: Option<&[(i64, i64)]>,
        booted: bool,
    ) -> Started {
        let t0 = ms(2_000) + ms(1);
        let mock_links: Vec<(&str, Arc<MemLink>)> = ports.iter().map(|port| (*port, Arc::new(ranges.map_or_else(MemLink::new, MemLink::scripted)))).collect();
        let mut mock = MockRig::with_links(selector.clone(), constraints, &mock_links, BTreeMap::new(), environment).unwrap();
        mock.arm_start(t0);
        let mut uhd_selector = selector;
        uhd_selector.extend(uhd);
        let uhd_links: Vec<(&str, Arc<MemLink>)> = ports.iter().map(|port| (*port, Arc::new(ranges.map_or_else(MemLink::new, MemLink::scripted)))).collect();
        let mut uhd = UhdRig::with_links(uhd_selector, constraints, fake, &uhd_links, BTreeMap::new()).unwrap();
        uhd.arm().unwrap();
        // The UHD's own T0: the same lead after `arm` as the Mock's T0 is after its own
        // arm. The 200-tick lattice is the one these comparisons' streams share — their
        // rates are 1, 2 or 4 Msps, whose ratios divide 200 (RM-25: T0 is a sample instant
        // of every stream); a comparison with a coarser stream widens this.
        // T0 lies about 10 ticks after a poll of uhd-control's 1 ms grid, never on it: the Authority may read one tick below the device (its anchor drops the part of a tick), and a poll one tick
        // past a lattice instant cuts one sample later (0.6 % of the runs before this wait).
        let now = uhd.time.now(uhd.root).unwrap().ticks_in(uhd.root).unwrap();
        uhd.wait_until(ezsdr_radio::timeline::lattice(now, Rational::new(200, 1).unwrap()).unwrap() + 190);
        let now = uhd.time.now(uhd.root).unwrap().ticks_in(uhd.root).unwrap();
        let uhd_t0 = ezsdr_radio::timeline::lattice(now, Rational::new(200, 1).unwrap()).unwrap() + ms(2_000) + ms(1);
        uhd.start(uhd_t0).unwrap();
        if !booted {
            uhd.wait_until(uhd_t0 + ms(5));
            uhd.settle(Wall::from_millis(5));
            mock.step(t0 + ms(5));
        }
        Started { mock, uhd, t0, uhd_t0 }
    }

    /// Both carried to relative `at` ms with no Stop: the run ends where the test stops it.
    fn to(&mut self, at: i64) {
        self.run_to_us(at * 1_000);
    }

    /// As `to`, at `at_us` microseconds.
    fn run_to_us(&mut self, at_us: i64) {
        self.mock.step(self.t0 + at_us * ROOT_HZ / 1_000_000);
        self.uhd.wait_until(self.uhd_t0 + at_us * ROOT_HZ / 1_000_000);
    }

    /// Pushes a receive Stop to both Providers; each takes it at its own next step or poll.
    fn stop_both(&self, node: &str) {
        self.mock.stop_at(node);
        self.uhd.stop_at(node);
    }

    /// Waits until the UHD's control thread has taken every queued Action, a millisecond of device
    /// time per poll (its booking then follows while the clock stands still).
    fn take_uhd_actions(&mut self) {
        for _ in 0..1_000 {
            if self.uhd.actions.queued() == 0 {
                break;
            }
            self.uhd.settle(Wall::from_millis(1));
        }
        assert_eq!(self.uhd.actions.queued(), 0, "the UHD took the Action");
    }

    /// Both carried to relative `at` ms, then each stopped and cleaned up for the Manifest's
    /// sections.
    fn finish(mut self, at: i64) -> (ProviderInstance, ProviderInstance) {
        self.mock.step(self.t0 + ms(at));
        self.uhd.wait_until(self.uhd_t0 + ms(at));
        self.uhd.settle(Wall::from_millis(20));
        (self.mock.finish(), self.uhd.finish())
    }
}

fn rx_fault_pair(faults: &[(&str, i64)], fake_faults: Vec<FakeFault>) -> Started {
    rx_fault_pair_uhd(faults, fake_faults, BTreeMap::new())
}

/// As `rx_fault_pair`, the UHD binding's selector given `uhd` beside the shared layout keys, at 1 MS/s. A fault's instant is in nanoseconds.
fn rx_fault_pair_uhd(faults: &[(&str, i64)], fake_faults: Vec<FakeFault>, uhd: BTreeMap<Ident, Value>) -> Started {
    rx_fault_pair_at(faults, fake_faults, uhd, 1e6)
}

/// As `rx_fault_pair_uhd`, at `rate_hz`. The fake reports the bench X300's 1 996-sample packet, so its restart is G + w with the same w (one packet at the rate plus the allowance) the Mock plays (RM-17).
fn rx_fault_pair_at(faults: &[(&str, i64)], fake_faults: Vec<FakeFault>, uhd: BTreeMap<Ident, Value>, rate_hz: f64) -> Started {
    rx_fault_pair_ports(faults, fake_faults, uhd, rate_hz, &["rx0"])
}

/// As `rx_fault_pair_at`, with one link on each of `ports` in that order (`rx_links[i]` is `ports[i]`'s), so that a fault is seen by the stream's cf32 view, its sc16 view or both (#74 S2).
fn rx_fault_pair_ports(faults: &[(&str, i64)], fake_faults: Vec<FakeFault>, uhd: BTreeMap<Ident, Value>, rate_hz: f64, ports: &[&str]) -> Started {
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(rate_hz).unwrap()))];
    let environment = BTreeMap::from([(
        Namespace::parse("sim.faults").unwrap(),
        serde_json::Value::Array(
            faults
                .iter()
                .map(|(fault, at_ns)| {
                    json!({
                        "at_ns": at_ns,
                        "fault": fault,
                        "target": "radio",
                    })
                })
                .collect(),
        ),
    )]);
    Started::build(selector, &constraints, ports, FakeConfig { faults: fake_faults, rx_packet: Some(1_996), ..FakeConfig::default() }, uhd, environment, None, false)
}

fn assert_rx_overflow_output(events: Vec<Event>, blocks: Vec<BlockRef>, cause: RxOverflowCause, flags: BlockFlags, refused: &[(i64, u32)]) -> (i64, u64) {
    let overflows: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).collect();
    assert_eq!(overflows.len(), 1, "{events:?}");
    let payload = RxOverflowPayload::from_payload(&overflows[0].payload).unwrap();
    assert_eq!(payload.cause, cause);
    assert_eq!(overflows[0].payload.as_object().map(serde_json::Map::len), Some(2), "{}", overflows[0].payload);
    let gaps: Vec<_> = blocks.iter().filter(|block| block.header().lost.is_some()).collect();
    assert_eq!(gaps.len(), 1, "one reported jump block: {:?}", blocks.iter().map(|block| block.header().lost).collect::<Vec<_>>());
    let header = gaps[0].header();
    assert_eq!(header.flags, flags);
    let lost = header.lost.unwrap();
    let first = header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap();
    let event_at = overflows[0].time.ticks_in(overflows[0].time.domain()).unwrap();
    if refused.is_empty() {
        // With no discard in the jump, RM-17's event is the whole jump (Q1).
        assert_eq!(payload.lost, lost);
        assert_eq!(event_at, first - lost as i64, "the event names the first lost sample");
        let event_lost: u64 = overflows.iter().map(|event| RxOverflowPayload::from_payload(&event.payload).unwrap().lost).sum();
        let block_lost: u64 = gaps.iter().map(|block| block.header().lost.unwrap()).sum();
        assert_eq!(event_lost, block_lost, "T12: a nonempty event set accounts for each reported block jump");
    } else {
        // RM-38, Q1: the block's `lost` is the whole jump; the event states the device's loss
        // only, stamped at its own first lost sample at or after the jump's start.
        let discarded: u64 = refused.iter().map(|(_, len)| u64::from(*len)).sum();
        assert_eq!(payload.lost + discarded, lost, "the jump is the device loss the event states plus the discarded span");
        assert!(event_at >= first - lost as i64, "the event's stamp is at or after the jump's start");
    }
    (event_at, lost)
}

/// SC-13, RM-38: an accepted block begins where the previous accepted block ended plus its `lost`
/// (the segment's origin for the first block), and `GAP_BEFORE` is set exactly where `lost > 0`.
fn assert_gap_law(blocks: &[BlockRef], what: &str) {
    let mut end = 0i64;
    for block in blocks {
        let header = block.header();
        let first = header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap();
        let lost = header.lost.unwrap_or(0) as i64;
        assert_eq!(
            first,
            end + lost,
            "{what}: `first` is the previous end plus `lost`: {:?}",
            blocks.iter().map(|block| (block.header().first_sample_time.ticks_in(block.header().first_sample_time.domain()).unwrap(), block.header().len, block.header().lost)).collect::<Vec<_>>()
        );
        assert_eq!(header.flags.contains(BlockFlags::GAP_BEFORE), lost > 0, "{what}: `GAP_BEFORE` exactly where `lost > 0`");
        end = first + i64::from(header.len);
    }
}

/// RM-17, RM-38: over each jump of an accepted block, the `RX_OVERFLOW` losses stamped in it plus
/// the samples the link refused in it are the header's `lost`, and every event's stamp is its own
/// first lost sample, at or after the jump's start. Holds where every device gap in a jump has an
/// `RX_OVERFLOW` (an unannounced jump is `SEQ_DISCONTINUITY` and has none; fix 6).
fn assert_loss_law(blocks: &[BlockRef], events: &[Event], refused: &[(i64, u32)], what: &str) {
    let overflows: Vec<(i64, u64)> = events
        .iter()
        .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW)
        .map(|event| (event.time.ticks_in(event.time.domain()).unwrap(), RxOverflowPayload::from_payload(&event.payload).unwrap().lost))
        .collect();
    let mut end = 0i64;
    for block in blocks {
        let header = block.header();
        let first = header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap();
        let lost = header.lost.unwrap_or(0) as i64;
        if lost > 0 {
            let inside = |at: &i64| (end..first).contains(at);
            let device: u64 = overflows.iter().filter(|(at, _)| inside(at)).map(|(_, lost)| *lost).sum();
            let discarded: u64 = refused.iter().filter(|(at, _)| inside(at)).map(|(_, len)| u64::from(*len)).sum();
            assert_eq!(device + discarded, lost as u64, "{what}: the jump [{} , {first}) is the device loss {device} plus the discarded {discarded}", end);
            for (at, _) in overflows.iter().filter(|(at, _)| inside(at)) {
                assert!(*at >= end, "{what}: an event's stamp {at} is its own first lost sample, at or after the jump's start {end}");
            }
        }
        end = first + i64::from(header.len);
    }
}

fn assert_fault_rows(pair: &Started, expected_lost: &[u64]) {
    assert_left_nothing_out(pair.mock.mock.instance(), "ezsdr.radio.mock.faults");
    let rows = &pair.mock.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()];
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), expected_lost.len(), "{rows:?}");
    assert_eq!(rows.iter().map(|row| (row["applied"].as_bool().unwrap(), row["lost"].as_u64().unwrap())).collect::<Vec<_>>(), expected_lost.iter().map(|lost| (true, *lost)).collect::<Vec<_>>());
}

fn compare_rx_overflow(faults: &[(&str, i64)], fake_faults: Vec<FakeFault>, until_ms: i64, cause: RxOverflowCause, flags: BlockFlags, row_lost: &[u64], waits_for_gap: bool) {
    compare_rx_overflow_with(faults, fake_faults, BTreeMap::new(), 1e6, until_ms, cause, flags, row_lost, waits_for_gap);
}

/// As `compare_rx_overflow`, the UHD binding's selector `uhd` and the stream's rate given.
#[allow(clippy::too_many_arguments)]
fn compare_rx_overflow_with(
    faults: &[(&str, i64)],
    fake_faults: Vec<FakeFault>,
    uhd: BTreeMap<Ident, Value>,
    rate_hz: f64,
    until_ms: i64,
    cause: RxOverflowCause,
    flags: BlockFlags,
    row_lost: &[u64],
    waits_for_gap: bool,
) {
    let mut pair = rx_fault_pair_at(faults, fake_faults, uhd, rate_hz);
    if waits_for_gap {
        assert_eq!(pair.mock.events().iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).count(), 0, "the Mock waits for the block");
        assert_eq!(pair.uhd.events().iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).count(), 0, "UHD waits for the block");
    }
    pair.mock.step(pair.t0 + ms(until_ms));
    pair.uhd.wait_until(pair.uhd_t0 + ms(until_ms));
    pair.uhd.settle(Wall::from_millis(20));
    let mock = assert_rx_overflow_output(pair.mock.events(), pair.mock.rx_links[0].take_blocks(), cause, flags, &[]);
    let uhd = assert_rx_overflow_output(pair.uhd.events(), pair.uhd.rx_links[0].take_blocks(), cause, flags, &[]);
    assert_eq!(mock, uhd, "the Providers agree in sample-index time and lost samples");
    assert_fault_rows(&pair, row_lost);
    pair.mock.finish();
    pair.uhd.finish();
}

/// RM-17's bound G + w at these tests' 1 MS/s: the next whole millisecond (the horizons' unit) and the samples. A literal pinned by `rm_17_the_restart_bound_is_the_gap_plus_the_receive_wait`:
/// G = 140 000 and w = 4 996 samples (one packet of 1 996 at 1 MS/s plus the 3 ms allowance).
fn overflow_gap() -> (i64, u64) {
    (145, 144_996)
}

#[test]
fn vh_8_a_reported_overrun_matches_the_block_jump() {
    let (gap_ms, gap_samples) = overflow_gap();
    compare_rx_overflow(&[("rx_overflow", 0)], vec![FakeFault::Overflow(Wall::ZERO)], gap_ms + 10, RxOverflowCause::Overrun, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, &[gap_samples], true);
}

#[test]
fn vh_8_a_reported_sequence_error_matches_the_block_jump() {
    compare_rx_overflow(
        &[("rx_sequence_error", 0)],
        vec![FakeFault::SequenceError(Wall::ZERO)],
        10,
        RxOverflowCause::Sequence,
        BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY,
        &[2_000],
        false,
    );
}

/// #74 S2, RM-17 on both views of one stream: the same fault as `compare_rx_overflow`, with a link on `rx0` and one on `rx0_sc16`. Per Provider the two views carry one jump (equal header shapes, the same first sample, length, flags and `lost`),
/// the stream has one `RX_OVERFLOW` whichever view is read, `rx_blocks` counts the stream's blocks once, and the Providers agree on the jump's stamp and loss as in the one-view comparison.
#[allow(clippy::too_many_arguments)]
fn compare_rx_overflow_views(faults: &[(&str, i64)], fake_faults: Vec<FakeFault>, until_ms: i64, cause: RxOverflowCause, flags: BlockFlags, row_lost: &[u64], waits_for_gap: bool) {
    let mut pair = rx_fault_pair_ports(faults, fake_faults, BTreeMap::new(), 1e6, &["rx0", "rx0_sc16"]);
    if waits_for_gap {
        assert_eq!(overflows(&pair.mock.events()), 0, "the Mock waits for the block");
        assert_eq!(overflows(&pair.uhd.events()), 0, "UHD waits for the block");
    }
    pair.mock.step(pair.t0 + ms(until_ms));
    pair.uhd.wait_until(pair.uhd_t0 + ms(until_ms));
    pair.uhd.settle(Wall::from_millis(20));
    // Both views of a block are published by one call, so a stopped Provider holds both or neither.
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let mut agreed = Vec::new();
    for (instance, events, links, section, what) in
        [(&mock, pair.mock.events(), &pair.mock.rx_links, "ezsdr.radio.mock.stats", "the Mock"), (&uhd, pair.uhd.events(), &pair.uhd.rx_links, "ezsdr.radio.uhd.stats", "the UHD")]
    {
        let (cf32, sc16) = (links[0].take_blocks(), links[1].take_blocks());
        assert!(!cf32.is_empty(), "{what}: the cf32 view has blocks");
        assert_eq!(cf32.len(), sc16.len(), "{what}: one block per view");
        assert_eq!(shape(&cf32), shape(&sc16), "{what}: the two views have one header per block");
        // The complete headers (clock, length, channels, direction, validity, flags, `lost`) differ in the contract alone.
        for (wide, narrow) in cf32.iter().zip(&sc16) {
            let (wide, narrow) = (wide.header(), narrow.header());
            assert_eq!((wide.contract.as_str(), narrow.contract.as_str()), ("ezsdr.stream.cf32", "ezsdr.stream.sc16"), "{what}");
            assert_eq!(&ezsdr_kernel::stream::BlockHeader { contract: wide.contract.clone(), ..narrow.clone() }, wide, "{what}: the views' headers differ in the contract alone");
        }
        let by_cf32 = assert_rx_overflow_output(events.clone(), cf32.clone(), cause, flags, &[]);
        let by_sc16 = assert_rx_overflow_output(events, sc16, cause, flags, &[]);
        assert_eq!(by_cf32, by_sc16, "{what}: the one event and the one jump are the same whichever view is read");
        assert_eq!(stat(instance, section, "rx_blocks"), cf32.len() as u64, "{what}: rx_blocks counts the stream's blocks, not its views'");
        agreed.push(by_cf32);
    }
    assert_eq!(agreed[0], agreed[1], "the Providers agree in sample-index time and lost samples");
    assert_fault_rows(&pair, row_lost);
}

#[test]
fn n74_s2_an_overrun_is_the_same_gap_on_both_views_on_both_providers() {
    let (gap_ms, gap_samples) = overflow_gap();
    compare_rx_overflow_views(
        &[("rx_overflow", 0)],
        vec![FakeFault::Overflow(Wall::ZERO)],
        gap_ms + 10,
        RxOverflowCause::Overrun,
        BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED,
        &[gap_samples],
        true,
    );
}

#[test]
fn n74_s2_a_sequence_error_is_the_same_gap_on_both_views_on_both_providers() {
    compare_rx_overflow_views(
        &[("rx_sequence_error", 0)],
        vec![FakeFault::SequenceError(Wall::ZERO)],
        10,
        RxOverflowCause::Sequence,
        BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY,
        &[2_000],
        false,
    );
}

#[test]
fn n74_s2_two_reports_before_one_block_are_one_summary_on_both_views_on_both_providers() {
    let (gap_ms, gap_samples) = overflow_gap();
    compare_rx_overflow_views(
        &[("rx_overflow", 0), ("rx_sequence_error", gap_samples as i64 * 1_000)],
        vec![FakeFault::Overflow(Wall::ZERO), FakeFault::SequenceError(Wall::ZERO)],
        gap_ms + 10,
        RxOverflowCause::Overrun,
        BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED | BlockFlags::SEQ_DISCONTINUITY,
        &[gap_samples, 2_000],
        true,
    );
}

#[test]
fn vh_8_reports_before_one_block_make_one_overrun_summary() {
    let (gap_ms, gap_samples) = overflow_gap();
    compare_rx_overflow(
        // The sequence error at the restart sample itself, 144 996 us: the Mock's `max(k_f, next)` and the fake's cursor are both the restart, so one summary is the same on both; a fault at 144 ms
        // would fall inside the gap on the Mock (a jump of 288 996) and not on the fake (289 992).
        &[("rx_overflow", 0), ("rx_sequence_error", gap_samples as i64 * 1_000)],
        vec![FakeFault::Overflow(Wall::ZERO), FakeFault::SequenceError(Wall::ZERO)],
        gap_ms + 10,
        RxOverflowCause::Overrun,
        BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED | BlockFlags::SEQ_DISCONTINUITY,
        &[gap_samples, 2_000],
        true,
    );
}

#[test]
fn vh_8_repeated_overruns_before_one_block_make_one_summary() {
    let (gap_ms, gap_samples) = overflow_gap();
    compare_rx_overflow(
        // The second overrun at the restart sample 144 996 us, for the same reason: the Mock (`f2 + G + w`) and the fake (cursor + G + w) both lose a second 144 996.
        &[("rx_overflow", 0), ("rx_overflow", gap_samples as i64 * 1_000)],
        vec![FakeFault::Overflow(Wall::ZERO), FakeFault::Overflow(Wall::ZERO)],
        2 * gap_ms + 10,
        RxOverflowCause::Overrun,
        BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED,
        &[gap_samples, gap_samples],
        true,
    );
}

/// T10 (OVR A2): at 10 MS/s the bound is G + w = 140 ms + 3.1996 ms = 143.1996 ms = 1 431 996 samples on both Providers; a constant 5 ms wait would give 1 450 000.
#[test]
fn vh_8_a_reported_overrun_at_10_msps_matches_the_block_jump() {
    // The UHD block is 20 000 samples so that the fake's run to the horizon (and the settle) stays inside the harness link's 64 blocks; w is one packet (1 996) either way.
    let uhd = BTreeMap::from([(Ident::parse("block_len").unwrap(), Value::from(20_000i64))]);
    compare_rx_overflow_with(
        &[("rx_overflow", 0)],
        vec![FakeFault::Overflow(Wall::ZERO)],
        uhd,
        10e6,
        150,
        RxOverflowCause::Overrun,
        BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED,
        &[1_431_996],
        true,
    );
}

/// T11 (OVR A2): the UHD Module's 65 536-sample block does not stretch the wait: one packet plus the allowance, so G + w = 144 996 samples as on the Mock (a block-based wait would lose 208 536).
#[test]
fn vh_8_a_long_block_overrun_matches_the_mock() {
    let uhd = BTreeMap::from([(Ident::parse("block_len").unwrap(), Value::from(65_536i64))]);
    compare_rx_overflow_with(&[("rx_overflow", 0)], vec![FakeFault::Overflow(Wall::ZERO)], uhd, 1e6, 240, RxOverflowCause::Overrun, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, &[144_996], true);
}

#[test]
fn vh_8_an_overrun_cut_before_its_restart_emits_the_tail_on_both_providers() {
    // RM-17: the segment reported the overrun and the Stop cut it at 10 ms, before the restart
    // block could carry the report: one tail at the first sample not delivered, in the primary
    // root because no block registered the segment's clock.
    let (_, gap_samples) = overflow_gap();
    let mut pair = rx_fault_pair(&[("rx_overflow", 0)], vec![FakeFault::Overflow(Wall::ZERO)]);
    pair.mock.stop_at("rx/s0");
    pair.uhd.stop_at("rx/s0");
    pair.mock.step(pair.t0 + ms(10));
    pair.uhd.wait_until(pair.uhd_t0 + ms(10));
    for _ in 0..1_000 {
        if pair.uhd.actions.queued() == 0 {
            break;
        }
        pair.uhd.settle(Wall::from_millis(1));
    }
    assert_eq!(pair.uhd.actions.queued(), 0, "the stop Action was taken");
    // The UHD ends the segment once its cut has been quiet for a block and the delivery
    // allowance (2 000 samples and 3 ms, about 3.4 ms at 1 MS/s), well before the restart at
    // the 140 ms gap.
    pair.uhd.wait_until(pair.uhd_t0 + ms(30));
    pair.uhd.settle(Wall::from_millis(30));
    assert_eq!(pair.mock.rx_links[0].take_blocks().len(), 0);
    assert_eq!(pair.uhd.rx_links[0].take_blocks().len(), 0);
    // Neither segment published a block, so neither registered its SampleClock.
    assert!(pair.mock.records().is_empty(), "{:?}", pair.mock.records());
    assert!(pair.uhd.records().is_empty(), "{:?}", pair.uhd.records());
    assert_fault_rows(&pair, &[gap_samples]);
    let mock_events = pair.mock.events();
    let uhd_events = pair.uhd.events();
    let (t0, uhd_t0, mock_root, uhd_root) = (pair.t0, pair.uhd_t0, pair.mock.root, pair.uhd.root);
    let mock = pair.mock.finish();
    let uhd = pair.uhd.finish();
    assert_eq!(uhd.sections[&Namespace::parse("ezsdr.radio.uhd.stats").unwrap()]["rx_overflows"], 1, "the UHD report was received before stop despite no block carrying it");
    // Each Provider's own cut sample: the Mock's segment end and the UHD's applied Stop, as samples at 1 MS/s from the origin.
    let per_sample = ROOT_HZ / 1_000_000;
    assert_left_nothing_out(&mock, "ezsdr.radio.mock.segments");
    let segments = mock.sections[&Namespace::parse("ezsdr.radio.mock.segments").unwrap()].as_array().expect("the Mock's segments");
    let segment = segments.iter().find(|row| row["direction"] == "rx" && row["stream"].as_u64() == Some(0)).expect("the receive segment");
    let mock_cut = (segment["ended_at"]["ticks"].as_i64().expect("the segment's end") - t0) / per_sample;
    assert_left_nothing_out(&uhd, "ezsdr.radio.uhd.applied");
    let applied = uhd.sections[&Namespace::parse("ezsdr.radio.uhd.applied").unwrap()].as_array().expect("the UHD's applied rows");
    let stop = applied.iter().find(|row| row["key"] == "rx_stop").expect("the receive Stop");
    let uhd_cut = (stop["at"]["ticks"].as_i64().expect("the Stop's instant") - uhd_t0) / per_sample;
    let tail = |events: &[Event], root: ClockDomainId| {
        let overflows: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).collect();
        assert_eq!(overflows.len(), 1, "{events:?}");
        // The stream's own source and the delivered object, as a block-carried event has (RM-24, UR-20).
        assert_eq!(overflows[0].source, EventSource::Node { node: rid("radio/rx/s0") });
        assert_eq!(overflows[0].payload.as_object().map(serde_json::Map::len), Some(2), "{}", overflows[0].payload);
        assert_eq!(overflows[0].time.domain(), root, "the tail is in the primary root: no block registered the clock");
        (RxOverflowPayload::from_payload(&overflows[0].payload).unwrap(), overflows[0].time.ticks_in(root).unwrap())
    };
    let (mock_payload, mock_at) = tail(&mock_events, mock_root);
    let (uhd_payload, uhd_at) = tail(&uhd_events, uhd_root);
    // `lost` is the cut's distance from the first sample not delivered: no sample of either segment was delivered.
    assert_eq!(mock_payload.lost, mock_cut as u64);
    assert_eq!(uhd_payload.lost, uhd_cut as u64);
    // The same form: the cause, and the stamp at sample 0, the first sample not delivered.
    assert_eq!(mock_payload.cause, RxOverflowCause::Overrun);
    assert_eq!(mock_payload.cause, uhd_payload.cause);
    assert_eq!((mock_at, uhd_at), (t0, uhd_t0));
}

#[test]
fn vh_8_an_abort_in_a_gap_cuts_both_providers_at_the_first_undelivered_sample() {
    // RM-16, RM-17 (S6p): with an overrun reported and no block since it, an abort ends the
    // segment at the first sample not delivered on both Providers, and the gap is empty: no
    // tail (a loss of 0), and the clock ends at that sample.
    //
    // The overrun must leave a delivered prefix, so that the segment registered its SampleClock
    // and the test reads the clock's end (RM-25). At 1 MS/s on this rig's 200 MHz root one sample
    // is 200 ticks. The rig asks the UHD for 10 000 samples a call (the binding's `block_len`
    // selector), so the fake device's first call delivers [0, 10 000) and the next one reports
    // the overrun. The Mock's five 2 000-sample blocks reach the fault's cut at the same sample,
    // 10 000, and none follows it. Both first undelivered samples are therefore 10 000 = 10 ms at
    // 1 MS/s, not the layout's 2 000: see the fault's instant below.
    let (_, gap_samples) = overflow_gap();
    // `FakeFault::Overflow` is the fake's device time since its zero, never an offset from the
    // origin (`Wall::ZERO` fires before the origin). T0 is known only after a rig is built, and
    // the manual clock runs at real speed while its participants are idle (host.rs M5), so two
    // builds of one rig differ by their construction time: a throwaway pair of the same shape
    // reads T0, and the real pair's T0 must be within the half-call margin below. The fault is
    // placed in the middle of the first call's 10 ms — the call reports it only if it starts at
    // or after the fault's instant, which it does at `next` = T0 + 10 000 samples.
    let device_ns = |ticks: i64| Wall::from_nanos((i128::from(ticks) * 1_000_000_000 / i128::from(ROOT_HZ)) as u64);
    let uhd_selector = BTreeMap::from([(Ident::parse("block_len").unwrap(), Value::from(10_000i64))]);
    let mut probe = rx_fault_pair_uhd(&[("rx_overflow", 10_000_000)], vec![], uhd_selector.clone());
    let probe_t0 = probe.uhd_t0;
    let _ = probe.mock.finish_abort_in_place();
    let _ = probe.uhd.finish_abort_in_place();
    let half_a_call = ms(5);
    let mut pair = rx_fault_pair_uhd(&[("rx_overflow", 10_000_000)], vec![FakeFault::Overflow(device_ns(probe_t0 + half_a_call))], uhd_selector);
    // The margin is what makes the fault's placement a derivation, not a measurement: on either
    // side of the probe's T0, the fault still falls inside the first call's 10 ms.
    // A drift past the margin is a missed timing precondition, not a verdict on the code under test: the runners re-run the test alone.
    if (pair.uhd_t0 - probe_t0).abs() >= half_a_call {
        infra::timing(&format!("the UHD's T0 drifted {} ticks from the probe's: more than half a call", pair.uhd_t0 - probe_t0));
    }
    assert!((pair.uhd_t0 - probe_t0).abs() < half_a_call, "the UHD's T0 drifted {} ticks from the probe's: more than half a call", pair.uhd_t0 - probe_t0);
    // Both run to 20 ms after their origins: inside the 140 ms gap, past the fault.
    pair.mock.step(pair.t0 + ms(20));
    pair.uhd.wait_until(pair.uhd_t0 + ms(20));
    pair.uhd.settle(Wall::from_millis(20));
    let prefix = |blocks: Vec<BlockRef>, what: &str| {
        let shape: Vec<(i64, i64)> =
            blocks.iter().map(|block| (block.header().first_sample_time.ticks_in(block.header().first_sample_time.domain()).unwrap(), i64::from(block.header().len))).collect();
        // A contiguous run from sample 0: nothing before it, no jump inside it (the overrun's
        // report comes only after it), and it ends at the fault's cut.
        let mut next = 0;
        for (first, len) in &shape {
            assert_eq!(*first, next, "{what}: the delivered blocks are contiguous: {shape:?}");
            next += len;
        }
        assert_eq!(next, 10_000, "{what}: the prefix is [0, 10 000) and no sample at or after it: {shape:?}");
        shape
    };
    let mock_prefix = prefix(pair.mock.rx_links[0].take_blocks(), "the Mock");
    assert_eq!(mock_prefix, [(0, 2_000), (2_000, 2_000), (4_000, 2_000), (6_000, 2_000), (8_000, 2_000)], "the Mock's own block length splits the prefix");
    // The UHD asks for 10 000 samples a call, so the prefix is that one call's block.
    assert_eq!(prefix(pair.uhd.rx_links[0].take_blocks(), "the UHD"), [(0, 10_000)], "the UHD delivered the prefix before the report");
    // Each segment registered exactly one clock at that first block, so both ends are readable.
    let registered = |records: &[ClockRow]| {
        assert_eq!(records.iter().map(|(node, _, _, _)| node.as_str()).collect::<Vec<_>>(), ["radio/rx/s0"], "{records:?}");
    };
    registered(&pair.mock.records());
    registered(&pair.uhd.records());
    assert_fault_rows(&pair, &[gap_samples]);
    let _ = pair.mock.finish_abort_in_place();
    let uhd_instance = pair.uhd.finish_abort_in_place();
    assert_eq!(uhd_instance.sections[&Namespace::parse("ezsdr.radio.uhd.stats").unwrap()]["rx_overflows"], 1, "the UHD report was received before the abort");
    let (mock_records, uhd_records) = (pair.mock.records(), pair.uhd.records());
    let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
    // The abort's cut is the first sample not delivered (10 000), never its own instant (20 ms)
    // and never the gap's far side (10 000 + 140 000): the overrun's samples were not delivered
    // either.
    let ended = |records: &[ClockRow], what: &str| {
        let (node, ratio, origin, end) = &records[0];
        assert_eq!(node, "radio/rx/s0", "{what}");
        assert_eq!(*ratio, (200, 1), "{what}: one sample is 200 ticks");
        // The SampleClock's ticks are samples; `records` holds the root tick, converted back here.
        (end.unwrap_or_else(|| panic!("{what}: the abort ends the clock")) - origin) / (ROOT_HZ / 1_000_000)
    };
    let (mock_end, uhd_end) = (ended(&mock_records, "the Mock"), ended(&uhd_records, "the UHD"));
    assert_eq!((mock_end, uhd_end), (10_000, 10_000), "both cuts are the first undelivered sample");
    let overflows = |events: &[Event]| events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).count();
    assert_eq!((overflows(&mock_events), overflows(&uhd_events)), (0, 0), "a loss of 0 makes no tail: the report is spent with no event");
}

// ---------------------------------------------------------------- RM-38: a full `Block` link

/// A `(source, key)` stats value from a Provider's sections (MR-27, UR-30).
fn stat(instance: &ProviderInstance, section: &str, key: &str) -> u64 {
    instance.sections[&Namespace::parse(section).unwrap()][key].as_u64().unwrap_or_else(|| panic!("{section}.{key} is an integer: {:?}", instance.sections[&Namespace::parse(section).unwrap()]))
}

/// The Mock's receive segment cut in samples from T0 (MR-27's `ended_at`).
fn mock_segment_cut(instance: &ProviderInstance, t0: i64) -> i64 {
    assert_left_nothing_out(instance, "ezsdr.radio.mock.segments");
    let segments = instance.sections[&Namespace::parse("ezsdr.radio.mock.segments").unwrap()].as_array().expect("the Mock's segments");
    let segment = segments.iter().find(|row| row["direction"] == "rx" && row["stream"].as_u64() == Some(0)).expect("the receive segment");
    (segment["ended_at"]["ticks"].as_i64().expect("the segment's end") - t0) / (ROOT_HZ / 1_000_000)
}

/// A receive SampleClock's end in samples from its origin (RM-25).
fn clock_end_samples(records: &[ClockRow], what: &str) -> i64 {
    let (node, ratio, origin, end) = records.iter().find(|record| record.0 == "radio/rx/s0").unwrap_or_else(|| panic!("{what}: the receive clock: {records:?}"));
    assert_eq!(node, "radio/rx/s0", "{what}");
    assert_eq!(*ratio, (200, 1), "{what}: one sample is 200 ticks");
    (end.unwrap_or_else(|| panic!("{what}: the clock ends")) - origin) / (ROOT_HZ / 1_000_000)
}

/// The UHD's receive cut in root ticks, with the three places that must state it in agreement:
/// the plan's booked cut, the applied `rx_stop` and the SampleClock's end (UR-17, SC-20a).
fn uhd_cut_ticks(instance: &ProviderInstance, records: &[ClockRow], what: &str) -> i64 {
    assert_left_nothing_out(instance, "ezsdr.radio.uhd.timing");
    let timing = instance.sections[&Namespace::parse("ezsdr.radio.uhd.timing").unwrap()].as_array().expect("the UHD's timing");
    let planned = timing.iter().find(|row| row["what"] == "rx_stop_untimed").unwrap_or_else(|| panic!("{what}: the untimed Stop's plan row: {timing:?}"))["cut"].as_i64().expect("a cut");
    let applied = instance.sections[&Namespace::parse("ezsdr.radio.uhd.applied").unwrap()].as_array().expect("the UHD's applied rows");
    let stop = applied.iter().find(|row| row["key"] == "rx_stop").unwrap_or_else(|| panic!("{what}: the applied Stop: {applied:?}"))["at"]["ticks"].as_i64().expect("the Stop's instant");
    let end = records.iter().find(|record| record.0 == "radio/rx/s0").and_then(|record| record.3).unwrap_or_else(|| panic!("{what}: the receive clock's end: {records:?}"));
    assert_eq!((planned, stop), (stop, end), "{what}: the booked cut, the applied Stop and the clock's end agree");
    planned
}

/// RM-38's one `ezsdr.LINK_BACKPRESSURE` of a receive segment: from the stream's node, stamped at
/// the first sample of the first discarded block, payload `{}` (Q2).
fn assert_backpressure(events: &[Event], at: i64, what: &str) {
    let named: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).collect();
    assert_eq!(named.len(), 1, "{what}: one event per receive segment: {named:?}");
    assert_eq!(named[0].source, EventSource::Node { node: rid("radio/rx/s0") }, "{what}: the stream's node names the port");
    let time = named[0].time;
    assert_eq!(time.ticks_in(time.domain()).unwrap(), at, "{what}: stamped at the first sample of the first discarded block");
    assert!(named[0].payload.as_object().is_some_and(|object| object.is_empty()), "{what}: the payload is `{{}}`: {}", named[0].payload);
}

/// The samples a scripted link refused (RM-38's count).
fn refused_samples(refused: &[(i64, u32)]) -> u64 {
    refused.iter().map(|(_, len)| u64::from(*len)).sum()
}

/// The one `RX_OVERFLOW` a Provider emitted: its stamp and the device loss it states.
fn overflow_output(events: &[Event], what: &str) -> (i64, u64) {
    let named: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).collect();
    assert_eq!(named.len(), 1, "{what}: one report: {named:?}");
    let payload = RxOverflowPayload::from_payload(&named[0].payload).unwrap();
    (named[0].time.ticks_in(named[0].time.domain()).unwrap(), payload.lost)
}

fn overflows(events: &[Event]) -> usize {
    events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).count()
}

/// Every accepted block as `(first, len, flags, lost)` (SC-13, RM-38).
fn shape(blocks: &[BlockRef]) -> Vec<(i64, u32, BlockFlags, Option<u64>)> {
    blocks
        .iter()
        .map(|block| {
            let header = block.header();
            (header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len, header.flags, header.lost)
        })
        .collect()
}

/// The `sim.faults` environment of an injected Mock fault at `at_ms` (MR-21).
fn fault_environment(faults: &[(&str, i64)]) -> BTreeMap<Namespace, serde_json::Value> {
    BTreeMap::from([(
        Namespace::parse("sim.faults").unwrap(),
        serde_json::Value::Array(faults.iter().map(|(fault, at_ms)| json!({ "at_ns": at_ms * 1_000_000, "fault": fault, "target": "radio" })).collect()),
    )])
}

/// Both rigs armed and started but not carried past T0, with scripted `Block` receive links: a
/// Stop or a script the test installs afterwards lands before the UHD has read the samples it
/// concerns (note 51 M4).
fn scripted_pair(ranges: &[(i64, i64)]) -> Started {
    let constraints = [("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap()))];
    Started::booted(selector(&["0:A:ubx:0"], &["0:A:ubx:0"]), &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new(), ranges)
}

/// One row of the plan's table (§4.10 for s1, s2 and s6; §4.5/§4.6 for s4 and s5): the same
/// script and the same expectations for both Providers.
struct FullCase {
    name: &'static str,
    /// `[from, to)` of the first sample the scripted link answers `Full` for (RM-38).
    refuse: Vec<(i64, i64)>,
    /// An overrun at device/sim time 0 (s5), so no block precedes the report.
    overrun_at_zero: bool,
    /// An orderly Stop submitted at this relative millisecond (s4); the run then goes to `to_us`.
    stop_at: Option<i64>,
    /// How far both Providers run, in relative microseconds.
    to_us: i64,
    /// The accepted blocks both Providers must deliver; empty where the length is not assumed (s5).
    accepted: Vec<(i64, u32, BlockFlags, Option<u64>)>,
    /// The sample RM-38's one event names.
    backpressure_at: i64,
}

/// The plan's table with the profile's restart gap (`G`, never stated as a number).
fn cases(gap_samples: i64) -> Vec<FullCase> {
    let gap = gap_samples;
    let prefix = [(0, 2_000, BlockFlags::NONE, None), (2_000, 2_000, BlockFlags::NONE, None)];
    vec![
        FullCase {
            name: "s1",
            refuse: vec![(4_000, 8_000)],
            overrun_at_zero: false,
            stop_at: None,
            to_us: 10_000,
            accepted: prefix.iter().copied().chain([(8_000, 2_000, BlockFlags::GAP_BEFORE, Some(4_000))]).collect(),
            backpressure_at: 4_000,
        },
        FullCase {
            name: "s2",
            refuse: vec![(4_000, 8_000), (14_000, 16_000)],
            overrun_at_zero: false,
            stop_at: None,
            to_us: 18_000,
            accepted: prefix
                .iter()
                .copied()
                .chain([
                    (8_000, 2_000, BlockFlags::GAP_BEFORE, Some(4_000)),
                    (10_000, 2_000, BlockFlags::NONE, None),
                    (12_000, 2_000, BlockFlags::NONE, None),
                    (16_000, 2_000, BlockFlags::GAP_BEFORE, Some(2_000)),
                ])
                .collect(),
            backpressure_at: 4_000,
        },
        FullCase { name: "s4", refuse: vec![(4_000, i64::MAX)], overrun_at_zero: false, stop_at: Some(12), to_us: 40_000, accepted: prefix.to_vec(), backpressure_at: 4_000 },
        FullCase { name: "s5", refuse: vec![(gap, gap + 1)], overrun_at_zero: true, stop_at: None, to_us: 150_990, accepted: Vec::new(), backpressure_at: gap },
        FullCase { name: "s6", refuse: vec![(0, 2_000)], overrun_at_zero: false, stop_at: None, to_us: 4_000, accepted: vec![(2_000, 2_000, BlockFlags::GAP_BEFORE, Some(2_000))], backpressure_at: 0 },
    ]
}

#[test]
fn vh_8_a_full_block_link_discards_alike_on_both_providers() {
    full_block_link_discards_alike("rx0");
}

/// #74 S2, RM-38: the scripted `Block` link on the sc16 view alone (no `rx0` link) is the stream's only link, so the rows are the cf32 ones: the same accepted lists, discards, one `LINK_BACKPRESSURE` and carried gap.
#[test]
fn n74_s2_a_full_block_link_on_the_sc16_view_discards_alike_on_both_providers() {
    full_block_link_discards_alike("rx0_sc16");
}

fn full_block_link_discards_alike(port: &str) {
    // RM-38, SC-20a, Q1: while the only link is full the Provider reads on and discards; the next
    // block it accepts carries the whole jump, the event names the first discarded sample, and the
    // stats count the discards — the same row for both Providers.
    let (_, gap_samples) = overflow_gap();
    for case in cases(gap_samples as i64) {
        let constraints = [("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap()))];
        let fake = if case.overrun_at_zero { vec![FakeFault::Overflow(Wall::ZERO)] } else { Vec::new() };
        let environment = if case.overrun_at_zero { fault_environment(&[("rx_overflow", 0)]) } else { BTreeMap::new() };
        let mut pair = Started::booted(
            selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
            &constraints,
            &[port],
            FakeConfig { faults: fake, rx_packet: case.overrun_at_zero.then_some(1_996), ..FakeConfig::default() },
            environment,
            &case.refuse,
        );
        let (t0, uhd_t0) = (pair.t0, pair.uhd_t0);
        if let Some(at) = case.stop_at {
            pair.to(at);
            pair.stop_both("rx/s0");
            // The Mock drains its queue at the step it is given, so that step's instant is the
            // Stop's; the UHD's control thread books it at its own next poll.
            pair.mock.step(t0 + ms(at));
            pair.take_uhd_actions();
        }
        pair.run_to_us(case.to_us);
        let (mock_blocks, uhd_blocks) = (pair.mock.rx_links[0].take_blocks(), pair.uhd.rx_links[0].take_blocks());
        let (mock_refused, uhd_refused) = (pair.mock.rx_links[0].refused(), pair.uhd.rx_links[0].refused());
        let (mock_accepted, uhd_accepted) = (pair.mock.rx_links[0].accepted(), pair.uhd.rx_links[0].accepted());
        if !case.overrun_at_zero {
            // The last expected block ends at `to_us`, so the list is exact on both sides.
            assert_eq!(shape(&mock_blocks), case.accepted, "{}: the Mock's accepted blocks", case.name);
            assert_eq!(shape(&uhd_blocks), case.accepted, "{}: the UHD's accepted blocks", case.name);
        }
        // The run's end: a settle lets the reader take the block the cut clips, and the stop then
        // reads its sections.
        pair.uhd.settle(Wall::from_millis(20));
        let mock = pair.mock.finish_in_place();
        let uhd = pair.uhd.finish_in_place();
        let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
        // The same laws for both Providers, each against its own refused list; the link recorded
        // every block it accepted, so nothing was published twice or lost on the way.
        for (blocks, events, refused, what) in [(&mock_blocks, &mock_events, &mock_refused, "the Mock"), (&uhd_blocks, &uhd_events, &uhd_refused, "the UHD")] {
            assert_gap_law(blocks, what);
            assert_loss_law(blocks, events, refused, what);
            assert_backpressure(events, case.backpressure_at, what);
            let taken: Vec<(i64, u32)> = blocks.iter().map(|block| (block.header().first_sample_time.ticks_in(block.header().first_sample_time.domain()).unwrap(), block.header().len)).collect();
            assert_eq!(if what == "the Mock" { &mock_accepted } else { &uhd_accepted }, &taken, "{what}: the link recorded every block it accepted");
        }
        let mock_stat = stat(&mock, "ezsdr.radio.mock.stats", "rx_link_discarded_samples");
        let uhd_stat = stat(&uhd, "ezsdr.radio.uhd.stats", "rx_link_discarded_samples");
        let mock_refused_samples = refused_samples(&mock_refused);
        let uhd_refused_samples = refused_samples(&uhd_refused);
        if case.stop_at.is_some() {
            // s4: the stretch never ends of itself, so each Provider counts to its own cut.
            let mock_cut = mock_segment_cut(&mock, t0);
            assert!(mock_cut >= 12_000, "{}: the Mock's cut {mock_cut} is at or after the Stop's instant", case.name);
            assert_eq!(mock_stat, (mock_cut - 4_000) as u64, "{}: the Mock's discards are its own cut less the stretch's first sample", case.name);
            assert_eq!(mock_stat, mock_refused_samples, "{}: the Mock's stat is what its link refused", case.name);
            assert_eq!(clock_end_samples(&pair.mock.records(), "the Mock"), mock_cut, "{}: the Mock's clock ends at the cut", case.name);
            let uhd_cut = (uhd_cut_ticks(&uhd, &pair.uhd.records(), "the UHD") - uhd_t0) / (ROOT_HZ / 1_000_000);
            assert!(uhd_cut >= 12_000, "{}: the UHD's cut {uhd_cut} is at or after the Stop's instant", case.name);
            assert_eq!(uhd_stat, (uhd_cut - 4_000) as u64, "{}: the UHD's discards are its own cut less the stretch's first sample", case.name);
            assert_eq!(uhd_stat, uhd_refused_samples, "{}: the UHD's stat is what its link refused", case.name);
            assert_eq!((overflows(&mock_events), overflows(&uhd_events)), (0, 0), "{}: a discard is no device report", case.name);
        } else {
            assert_eq!(mock_stat, mock_refused_samples, "{}: the Mock's stat is what its link refused", case.name);
            assert_eq!(uhd_stat, uhd_refused_samples, "{}: the UHD's stat is what its link refused", case.name);
            assert_eq!(mock_segment_cut(&mock, t0), case.to_us, "{}: the Mock's segment ends where the test stopped it", case.name);
            if case.overrun_at_zero {
                // s5: one overrun before any sample; the restart block is the one the link refuses,
                // and the next accepted block is one jump of the device's loss plus the discard.
                // Precondition: the refused list is exactly one block, beginning at the restart.
                for (refused, what) in [(&mock_refused, "the Mock"), (&uhd_refused, "the UHD")] {
                    assert_eq!(refused.len(), 1, "{what}: one refused block: {refused:?}");
                    assert_eq!(refused[0].0, gap_samples as i64, "{what}: the refused block begins at the restart");
                }
                for (blocks, events, refused, what) in [(&mock_blocks, &mock_events, &mock_refused, "the Mock"), (&uhd_blocks, &uhd_events, &uhd_refused, "the UHD")] {
                    assert_eq!(blocks.len(), 1, "{what}: one accepted block after the report: {:?}", shape(blocks));
                    assert_eq!(blocks[0].header().flags, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, "{what}: the report's flags survive the discard");
                    let refused_samples = refused_samples(refused);
                    assert_eq!(blocks[0].header().lost, Some(gap_samples + refused_samples), "{what}: the header's lost is the device's loss plus the refused block");
                    let _ = assert_rx_overflow_output(events.clone(), blocks.clone(), RxOverflowCause::Overrun, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, refused);
                    assert_eq!(overflow_output(events, what), (0, gap_samples), "{what}: the event states the device's loss at sample 0, never the discarded span");
                }
            } else {
                assert_eq!((overflows(&mock_events), overflows(&uhd_events)), (0, 0), "{}: a discard is no device report", case.name);
            }
        }
    }
}

#[test]
fn vh_8_a_stop_or_abort_in_a_stretch_cuts_both_providers_alike() {
    // SC-20a, RM-38: an orderly Stop inside a stretch cuts where it is booked and counts to that
    // cut; an abort cuts at the first sample no accepted block carries (Q11's window allows the end
    // of the block being published), and its count may exceed that cut (Q3).
    let mut pair = scripted_pair(&[(4_000, i64::MAX)]);
    pair.to(12);
    let (t0, uhd_t0) = (pair.t0, pair.uhd_t0);
    pair.stop_both("rx/s0");
    pair.mock.step(t0 + ms(12));
    pair.take_uhd_actions();
    pair.to(40);
    let mock_refused = pair.mock.rx_links[0].refused();
    let uhd_refused = pair.uhd.rx_links[0].refused();
    let mock_blocks = pair.mock.rx_links[0].take_blocks();
    let uhd_blocks = pair.uhd.rx_links[0].take_blocks();
    pair.uhd.settle(Wall::from_millis(20));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
    assert_eq!(shape(&mock_blocks), [(0, 2_000, BlockFlags::NONE, None), (2_000, 2_000, BlockFlags::NONE, None)], "the Mock's prefix");
    assert_eq!(shape(&uhd_blocks), [(0, 2_000, BlockFlags::NONE, None), (2_000, 2_000, BlockFlags::NONE, None)], "the UHD's prefix");
    assert_backpressure(&mock_events, 4_000, "the Mock");
    assert_backpressure(&uhd_events, 4_000, "the UHD");
    assert_eq!((overflows(&mock_events), overflows(&uhd_events)), (0, 0), "no report, no RX_OVERFLOW");
    let mock_cut = mock_segment_cut(&mock, t0);
    assert!(mock_cut >= 12_000, "the Mock's cut {mock_cut} is at or after the Stop's instant");
    assert_eq!(mock_cut, clock_end_samples(&pair.mock.records(), "the Mock"), "the Mock's clock ends at the cut");
    assert_eq!(stat(&mock, "ezsdr.radio.mock.stats", "rx_link_discarded_samples"), (mock_cut - 4_000) as u64, "the Mock counts to its cut");
    let uhd_cut = (uhd_cut_ticks(&uhd, &pair.uhd.records(), "the UHD") - uhd_t0) / (ROOT_HZ / 1_000_000);
    assert!(uhd_cut >= 12_000, "the UHD's cut {uhd_cut} is at or after the Stop's instant");
    assert_eq!(stat(&uhd, "ezsdr.radio.uhd.stats", "rx_link_discarded_samples"), (uhd_cut - 4_000) as u64, "the UHD counts to its cut");
    assert_eq!(stat(&uhd, "ezsdr.radio.uhd.stats", "rx_link_discarded_samples"), refused_samples(&uhd_refused), "the UHD's stat is what its link refused");
    assert_eq!(stat(&mock, "ezsdr.radio.mock.stats", "rx_link_discarded_samples"), refused_samples(&mock_refused), "the Mock's stat is what its link refused");

    // The abort: at 20 ms inside the stretch, both end at the first sample no accepted block
    // carries; the UHD's may be the end of the block it was publishing (Q11's window).
    let mut pair = scripted_pair(&[(4_000, i64::MAX)]);
    pair.to(20);
    let (t0, uhd_t0) = (pair.t0, pair.uhd_t0);
    pair.uhd.settle(Wall::from_millis(20));
    let mock = pair.mock.finish_abort_in_place();
    let uhd = pair.uhd.finish_abort_in_place();
    let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
    let mock_refused = pair.mock.rx_links[0].refused();
    let uhd_refused = pair.uhd.rx_links[0].refused();
    assert_backpressure(&mock_events, 4_000, "the Mock");
    assert_backpressure(&uhd_events, 4_000, "the UHD");
    assert_eq!((overflows(&mock_events), overflows(&uhd_events)), (0, 0), "a discard makes no report");
    assert_eq!(mock_segment_cut(&mock, t0), 4_000, "the Mock aborts at the first sample no accepted block carries");
    assert_eq!(clock_end_samples(&pair.mock.records(), "the Mock"), 4_000, "the Mock's clock ends there");
    assert_eq!(stat(&mock, "ezsdr.radio.mock.stats", "rx_link_discarded_samples"), refused_samples(&mock_refused), "the Mock's stat is what it read and discarded (Q3)");
    let uhd_end = uhd_cut_ticks(&uhd, &pair.uhd.records(), "the UHD");
    let uhd_cut = (uhd_end - uhd_t0) / (ROOT_HZ / 1_000_000);
    let ends: Vec<i64> = uhd_refused.iter().map(|(first, len)| first + i64::from(*len)).collect();
    assert!(uhd_cut == 4_000 || ends.contains(&uhd_cut), "the UHD's cut {uhd_cut} is the abort's floor or the end of a refused block: {ends:?}");
    assert_eq!(stat(&uhd, "ezsdr.radio.uhd.stats", "rx_link_discarded_samples"), refused_samples(&uhd_refused), "the UHD's stat is what it read and discarded (Q3)");
}

#[test]
fn vh_8_a_discarded_restart_block_is_one_jump_on_both_providers() {
    // RM-38, Q1 (§4.6): an overrun before any sample makes a restart block; with that block
    // discarded the next accepted one carries the whole jump and the event states the device's
    // loss only, at its own first lost sample.
    let (_, gap_samples) = overflow_gap();
    let gap = gap_samples as i64;
    let constraints = [("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap()))];
    let mut pair = Started::booted(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &constraints,
        &["rx0"],
        FakeConfig { faults: vec![FakeFault::Overflow(Wall::ZERO)], rx_packet: Some(1_996), ..FakeConfig::default() },
        fault_environment(&[("rx_overflow", 0)]),
        &[(gap, gap + 1)],
    );
    // The UHD's second block (samples 2 000..4 000 after the restart) ends in its third 1 996-sample packet, at 144.996 + 5.988 = 150.984 ms; the Mock's third block ends at 150.996 ms.
    pair.run_to_us(150_990);
    let (mock_blocks, uhd_blocks) = (pair.mock.rx_links[0].take_blocks(), pair.uhd.rx_links[0].take_blocks());
    let (mock_refused, uhd_refused) = (pair.mock.rx_links[0].refused(), pair.uhd.rx_links[0].refused());
    pair.uhd.settle(Wall::from_millis(20));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
    // Precondition: the refused list is exactly one block, beginning at the restart (UR-17's one
    // packet after the report is not assumed to be one block length).
    for (refused, what) in [(&mock_refused, "the Mock"), (&uhd_refused, "the UHD")] {
        assert_eq!(refused.len(), 1, "{what}: one refused block: {refused:?}");
        assert_eq!(refused[0].0, gap, "{what}: the refused block begins at the restart");
    }
    for (blocks, events, refused, section, instance, what) in
        [(&mock_blocks, &mock_events, &mock_refused, "ezsdr.radio.mock.stats", &mock, "the Mock"), (&uhd_blocks, &uhd_events, &uhd_refused, "ezsdr.radio.uhd.stats", &uhd, "the UHD")]
    {
        assert_eq!(blocks.len(), 1, "{what}: one accepted block after the report: {:?}", shape(blocks));
        assert_eq!(blocks[0].header().flags, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, "{what}: the report's flags survive the discard");
        let refused_samples = refused_samples(refused);
        assert_eq!(blocks[0].header().lost, Some(gap_samples + refused_samples), "{what}: the header's lost is the device's loss plus the discarded span");
        let _ = assert_rx_overflow_output(events.clone(), blocks.clone(), RxOverflowCause::Overrun, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, refused);
        assert_eq!(overflow_output(events, what), (0, gap_samples), "{what}: the event states the device's loss at sample 0");
        assert_eq!(stat(instance, section, "rx_link_discarded_samples"), refused_samples, "{what}: the stat is the discarded span");
    }
}

#[test]
fn vh_8_an_abort_after_a_discarded_restart_block_counts_the_device_loss_to_its_cut_alike() {
    // RM-17, RM-38, SC-20a: the overrun before any sample makes a restart block, and every block
    // from the restart on is refused, so no block is accepted and the first sample no accepted
    // block carries stays 0. An abort then cuts at that sample or, where it was booked while a
    // refused block was being published, at that block's end (SC-20a); a discard is no report
    // (RM-38), so the only loss is the device's [0, G), and RM-17's tail may state it only up to
    // the cut: no event states a loss past the cut, every event names sample 0, and the clock
    // ends at the applied cut. Each Provider is read against its own refused blocks and its own
    // cut: the two Providers do not assume equal packet lengths.
    let (gap_ms, gap_samples) = overflow_gap();
    let gap = gap_samples as i64;
    let constraints = [("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap()))];
    let mut pair = Started::booted(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &constraints,
        &["rx0"],
        FakeConfig { faults: vec![FakeFault::Overflow(Wall::ZERO)], rx_packet: Some(1_996), ..FakeConfig::default() },
        fault_environment(&[("rx_overflow", 0)]),
        &[(gap, i64::MAX)],
    );
    pair.to(gap_ms + 4);
    pair.uhd.wait_for_event("the first discard", |event| event.kind.as_str() == ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE);
    // Precondition: each Provider refused the block beginning at the restart before the abort,
    // and accepted none.
    let (mock_before, uhd_before) = (pair.mock.rx_links[0].refused(), pair.uhd.rx_links[0].refused());
    let (mock_blocks_before, uhd_blocks_before) = (pair.mock.rx_links[0].take_blocks(), pair.uhd.rx_links[0].take_blocks());
    for (refused, blocks, what) in [(&mock_before, &mock_blocks_before, "the Mock"), (&uhd_before, &uhd_blocks_before, "the UHD")] {
        assert!(refused.iter().any(|(first, _)| *first == gap), "{what}: the block that begins at the restart was refused before the abort: {refused:?}");
        assert!(blocks.is_empty(), "{what}: no block was accepted before the abort: {:?}", shape(blocks));
    }
    // The abort, submitted after the refusal: each Provider ends at the cut, not at the device's loss.
    pair.uhd.settle(Wall::from_millis(20));
    let mock = pair.mock.finish_abort_in_place();
    let uhd = pair.uhd.finish_abort_in_place();
    let mock_refused = pair.mock.rx_links[0].refused();
    let uhd_refused = pair.uhd.rx_links[0].refused();
    let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
    let (mock_after, uhd_after) = (pair.mock.rx_links[0].take_blocks(), pair.uhd.rx_links[0].take_blocks());
    assert!(shape(&mock_after).is_empty(), "the Mock accepted no block: {:?}", shape(&mock_after));
    assert!(shape(&uhd_after).is_empty(), "the UHD accepted no block: {:?}", shape(&uhd_after));
    let mock_cut = clock_end_samples(&pair.mock.records(), "the Mock");
    if mock_cut > 0 {
        assert_eq!(mock_segment_cut(&mock, pair.t0), mock_cut, "the Mock's clock ends at the applied cut");
    }
    let uhd_cut = (uhd_cut_ticks(&uhd, &pair.uhd.records(), "the UHD") - pair.uhd_t0) / (ROOT_HZ / 1_000_000);
    for (instance, namespace, t0, cut, what) in [(&mock, "ezsdr.radio.mock.segments", pair.t0, mock_cut, "the Mock"), (&uhd, "ezsdr.radio.uhd.segments", pair.uhd_t0, uhd_cut, "the UHD")] {
        let rows: Vec<_> = segment_rows(instance, namespace, t0).into_iter().filter(|row| row.0 == "rx" && row.1 == 0).collect();
        assert_eq!(rows.len(), usize::from(cut > 0), "{what}: a segment cut at sample 0 has no row, one with samples has one: cut {cut}, rows {rows:?}");
    }
    for (events, refused, section, instance, cut, what) in
        [(&mock_events, &mock_refused, "ezsdr.radio.mock.stats", &mock, mock_cut, "the Mock"), (&uhd_events, &uhd_refused, "ezsdr.radio.uhd.stats", &uhd, uhd_cut, "the UHD")]
    {
        assert_backpressure(events, gap, what);
        let ends: Vec<i64> = refused.iter().map(|(first, len)| first + i64::from(*len)).collect();
        assert!(cut == 0 || ends.contains(&cut), "{what}: the abort's cut {cut} is the first sample no accepted block carries or the end of a refused block: {refused:?}");
        let overflows: Vec<(i64, u64)> = events
            .iter()
            .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW)
            .map(|event| (event.time.ticks_in(event.time.domain()).unwrap(), RxOverflowPayload::from_payload(&event.payload).unwrap().lost))
            .collect();
        for (at, lost) in &overflows {
            assert_eq!(*at, 0, "{what}: the overrun's loss begins at sample 0: {events:?}");
            assert!(*at + *lost as i64 <= cut, "{what}: no event states a loss past the cut {cut}: {events:?}");
        }
        let lost: u64 = overflows.iter().map(|(_, lost)| *lost).sum();
        let owed = gap_samples.min(cut as u64);
        assert_eq!(lost, owed, "{what}: the tail states the device's loss [0, {gap}) to the cut {cut}, no more and no less: {events:?}");
        assert_eq!(overflows.len(), usize::from(owed > 0), "{what}: one tail when the cut passes sample 0, none otherwise: {events:?}");
        assert_eq!(stat(instance, section, "rx_link_discarded_samples"), refused_samples(refused), "{what}: the stat is every refused sample, the abort's cut included");
    }
}

#[test]
fn vh_8_a_block_link_is_admitted_or_refused_alike() {
    // RM-38 (UR-12, MR-7): a `Block` link is admitted when it is its stream's only link, and
    // refused otherwise; one `Block` link per stream is admitted. Both Providers state the same
    // reason, in the same words.
    let reason = "RM-38: a Block link must be its receive stream's only link";
    #[allow(clippy::type_complexity)]
    let cases: [(&str, &[(&str, BackPressure)], bool); 9] = [
        ("a sole Block link", &[("rx0", BackPressure::Block)], true),
        ("a Block link beside a drop-class one", &[("rx0", BackPressure::Block), ("rx0", BackPressure::DropOldest)], false),
        ("two ports, one Block link each", &[("rx0", BackPressure::Block), ("rx1", BackPressure::Block)], true),
        // #74 S2, RM-38 across the views of one stream.
        ("a sole Block link on the sc16 view", &[("rx0_sc16", BackPressure::Block)], true),
        ("a Block link on the cf32 view beside a drop-class one on the sc16 view", &[("rx0", BackPressure::Block), ("rx0_sc16", BackPressure::DropOldest)], false),
        ("a Block link on the sc16 view beside a drop-class one on the cf32 view", &[("rx0_sc16", BackPressure::Block), ("rx0", BackPressure::DropOldest)], false),
        ("a Block link on each view of one stream", &[("rx0", BackPressure::Block), ("rx0_sc16", BackPressure::Block)], false),
        ("drop-class links on both views", &[("rx0", BackPressure::DropOldest), ("rx0_sc16", BackPressure::DropOldest)], true),
        ("a Block link on one stream's sc16 view and another stream's cf32 view", &[("rx0_sc16", BackPressure::Block), ("rx1", BackPressure::Block)], true),
    ];
    for (name, links, admitted) in cases {
        // Two front ends, so that the receive layout has two ports for the third case.
        let selector = selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0"]);
        let mock = MockRig::with_link_policies(selector.clone(), &[], links).map(|_| ());
        let uhd = UhdRig::with_link_policies(selector, &[], FakeConfig::default(), links).map(|_| ());
        assert_eq!(mock.is_ok(), admitted, "{name}: the Mock: {mock:?}");
        assert_eq!(uhd.is_ok(), admitted, "{name}: the UHD: {uhd:?}");
        if let (Err(mock_error), Err(uhd_error)) = (&mock, &uhd) {
            assert_eq!(mock_error.message, reason, "{name}: the Mock's reason");
            assert_eq!(uhd_error.message, reason, "{name}: the UHD's reason");
        }
    }
}

/// The constraints of two receive streams, one channel each: c0 in stream 0 at 2 Msps, c1
/// in stream 1 at 1 Msps — a 200-tick lattice.
fn rx_two() -> Vec<(&'static str, Constraint)> {
    vec![
        ("radio.rx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.c1.stream", eq(Scalar::from(1))),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(2e6).unwrap())),
        ("radio.rx.s1.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap())),
    ]
}

/// The same for two transmit streams.
fn tx_two() -> Vec<(&'static str, Constraint)> {
    vec![
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c1.stream", eq(Scalar::from(1))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(2e6).unwrap())),
        ("radio.tx.s1.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap())),
    ]
}

fn cancellation_waveform() -> (ezsdr_kernel::manifest::InputRef, BTreeMap<ContentHash, Arc<[u8]>>) {
    waveform_of(&[[g(8192), 0.0], [g(16384), 0.0]])
}

fn waveform_of(samples: &[[f32; 2]]) -> (ezsdr_kernel::manifest::InputRef, BTreeMap<ContentHash, Arc<[u8]>>) {
    let mut bytes = Vec::new();
    for sample in samples {
        bytes.extend_from_slice(&sample[0].to_le_bytes());
        bytes.extend_from_slice(&sample[1].to_le_bytes());
    }
    let hash = ContentHash::of_bytes(&bytes);
    let waveform = ezsdr_kernel::manifest::InputRef {
        id: Ident::parse("waveform").unwrap(),
        kind: Namespace::parse("ezsdr.input").unwrap(),
        uri: format!("mem:{hash}"),
        hash: hash.clone(),
        size_bytes: bytes.len() as u64,
        channels: None,
        contract: Some(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").unwrap()),
    };
    (waveform, BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]))
}

fn tx_sample_time(clocks: &ClockRegistry, stream: usize, segment: usize, root_tick: i64) -> TimePoint {
    let node = format!("radio/tx/s{stream}");
    let mut records: Vec<_> = clocks.sample_clock_records().into_iter().filter(|record| record.stream().is_some_and(|s| s.path() == node)).collect();
    records.sort_by_key(|record| record.origin.ticks_in(record.root).unwrap());
    let record = &records[segment];
    let origin = record.origin.ticks_in(record.root).unwrap();
    let ratio = record.root_ticks_per_tick;
    let delta = i128::from(root_tick - origin).max(0);
    let sample = (delta * i128::from(ratio.den()) + i128::from(ratio.num()) - 1) / i128::from(ratio.num());
    TimePoint::new(record.domain, i64::try_from(sample).unwrap())
}

/// The device tick at which transmit sample `sample` of the stream's first clock segment is sent: the segment's origin plus `sample` root
/// ticks per sample, the exact inverse of `tx_sample_time` on the device's grid.
fn tx_device_tick(clocks: &ClockRegistry, stream: usize, sample: i64) -> i64 {
    let node = format!("radio/tx/s{stream}");
    let record =
        clocks.sample_clock_records().into_iter().filter(|record| record.stream().is_some_and(|s| s.path() == node)).min_by_key(|record| record.origin.ticks_in(record.root).unwrap()).unwrap();
    root_of_sample(&record, sample)
}

/// The root tick of sample `sample` of one SampleClock segment: its origin plus `sample` root ticks per sample.
fn root_of_sample(record: &ezsdr_kernel::time::SampleClockRecord, sample: i64) -> i64 {
    let ratio = record.root_ticks_per_tick;
    record.origin.ticks_in(record.root).unwrap() + i64::try_from(i128::from(sample) * i128::from(ratio.num()) / i128::from(ratio.den())).unwrap()
}

fn tx_burst_action(node: &str, waveform: &ezsdr_kernel::manifest::InputRef, at: TimePoint) -> Action {
    tx_burst_action_with(node, waveform, at, ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag)
}

fn tx_burst_action_with(node: &str, waveform: &ezsdr_kernel::manifest::InputRef, at: TimePoint, late_policy: ezsdr_kernel::stream::LatePolicy) -> Action {
    Action::TxBurst {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: node.to_owned() },
        waveform: waveform.clone().into(),
        repeat: false,
        at: ezsdr_kernel::time::AbsoluteDeadline::new(at),
        requested_at: None,
        late_policy,
        metadata: BTreeMap::new(),
    }
}

fn timer_barrier(root: ClockDomainId, at: i64, token: u64) -> Action {
    Action::SetTimer { target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: String::new() }, at: ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(root, at)), token }
}

struct CancellationPair {
    mock: MockRig,
    uhd: UhdRig,
    waveform: ezsdr_kernel::manifest::InputRef,
    single: ezsdr_kernel::manifest::InputRef,
    sized: Vec<(usize, ezsdr_kernel::manifest::InputRef)>,
    /// Two-channel waveforms: `stereo(n)` holds `n` samples on each of two channels (for a two-channel stream).
    stereo: Vec<(usize, ezsdr_kernel::manifest::InputRef)>,
    /// A 500-sample waveform of samples other than the repeats' (for a switch whose new samples are told apart on the device).
    tone: ezsdr_kernel::manifest::InputRef,
    /// The oracle's `ramp(tag, len)` waveforms `new_with` prepared.
    ramps: Vec<((u8, usize), ezsdr_kernel::manifest::InputRef)>,
    t0: i64,
    uhd_t0: i64,
    uhd_barriers: std::cell::Cell<usize>,
}

impl CancellationPair {
    fn new(selector: BTreeMap<Ident, Value>, constraints: &[(&str, Constraint)], ports: &[&str], fake: FakeConfig, environment: BTreeMap<Namespace, serde_json::Value>) -> CancellationPair {
        CancellationPair::new_with(selector, constraints, ports, fake, environment, &[])
    }

    /// As `new`, and with the oracle's `ramp(tag, len)` waveforms of `ramps` prepared too (O1: a distinct value per sample).
    fn new_with(
        selector: BTreeMap<Ident, Value>,
        constraints: &[(&str, Constraint)],
        ports: &[&str],
        fake: FakeConfig,
        environment: BTreeMap<Namespace, serde_json::Value>,
        ramps: &[(u8, usize)],
    ) -> CancellationPair {
        let (waveform, mut inputs) = cancellation_waveform();
        let (single, extra) = waveform_of(&[[g(8192), 0.0]]);
        inputs.extend(extra);
        let mut sized = Vec::new();
        for samples in [4usize, 10, 31, 32, 40, 100, 500, 1_000] {
            let (artifact, extra) = waveform_of(&vec![[g(8192), 0.0]; samples]);
            inputs.extend(extra);
            sized.push((samples, artifact));
        }
        let mut stereo = Vec::new();
        for samples in [1usize, 2, 3, 4, 10, 31, 32, 40] {
            let (artifact, extra) = waveform_of(&vec![[g(8192), 0.0]; 2 * samples]);
            inputs.extend(extra);
            stereo.push((samples, artifact));
        }
        let (tone, extra) = waveform_of(&[[g(24576), g(-8192)]; 500]);
        inputs.extend(extra);
        let mut prepared_ramps = Vec::new();
        for (tag, len) in ramps {
            let (artifact, extra) = waveform_of(&oracle::ramp(*tag, *len));
            inputs.extend(extra);
            prepared_ramps.push(((*tag, *len), artifact));
        }
        let t0 = ms(2_001);
        let mut mock = MockRig::with_run(selector.clone(), constraints, ports, inputs.clone(), environment);
        mock.arm_start(t0);
        let mut uhd = UhdRig::with_run(selector, constraints, fake, ports, inputs).unwrap();
        uhd.arm().unwrap();
        let now = uhd.time.now(uhd.root).unwrap().ticks_in(uhd.root).unwrap();
        let uhd_t0 = now + ms(2_001);
        uhd.start(uhd_t0).unwrap();
        uhd.wait_until(uhd_t0 + ms(5));
        uhd.settle(Wall::from_millis(1));
        mock.step(t0 + ms(5));
        CancellationPair { mock, uhd, waveform, single, sized, stereo, tone, ramps: prepared_ramps, t0, uhd_t0, uhd_barriers: std::cell::Cell::new(0) }
    }

    /// The oracle's `ramp(tag, len)`, one `new_with` prepared.
    fn ramp(&self, tag: u8, len: usize) -> &ezsdr_kernel::manifest::InputRef {
        &self.ramps.iter().find(|(key, _)| *key == (tag, len)).expect("a prepared ramp").1
    }

    /// A waveform of `samples` samples, one of the four lengths `new` prepares.
    fn sized(&self, samples: usize) -> &ezsdr_kernel::manifest::InputRef {
        &self.sized.iter().find(|(length, _)| *length == samples).expect("a prepared length").1
    }

    /// A two-channel waveform of `samples` samples on each channel (for a stream with two channels).
    fn stereo(&self, samples: usize) -> &ezsdr_kernel::manifest::InputRef {
        &self.stereo.iter().find(|(length, _)| *length == samples).expect("a prepared length").1
    }

    fn burst(&self, node: &str, stream: usize, segment: usize, relative_ms: i64) -> Action {
        tx_burst_action(node, &self.waveform, tx_sample_time(&self.mock.clocks, stream, segment, self.t0 + ms(relative_ms)))
    }

    fn uhd_burst(&self, node: &str, stream: usize, segment: usize, relative_ms: i64) -> Action {
        tx_burst_action(node, &self.waveform, tx_sample_time(&self.uhd.clocks, stream, segment, self.uhd_t0 + ms(relative_ms)))
    }

    fn mock_barrier(&self, token: u64) {
        self.mock.push(timer_barrier(self.mock.root, self.t0 + ms(10), token));
    }

    fn uhd_barrier(&self, token: u64) {
        self.uhd.push(timer_barrier(self.uhd.root, self.uhd_t0 + ms(10), token));
        // Each barrier's own refusal: an earlier barrier's event must not satisfy a later one.
        self.uhd_barriers.set(self.uhd_barriers.get() + 1);
        self.uhd.wait_for_events("Action booking barrier", self.uhd_barriers.get(), |event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED && event.payload["kind"] == "set_timer");
    }
}

/// `submit` for untimed Actions: each Provider books them as the Kernel's untimed Actions (RM-15), with the late policy not consulted.
fn submit_untimed(pair: &mut CancellationPair, token: u64, relative_ms: i64, actions: impl FnOnce(&CancellationPair) -> Vec<(Action, Action)>) {
    pair.mock.step(pair.t0 + ms(relative_ms));
    pair.uhd.wait_until(pair.uhd_t0 + ms(relative_ms));
    for (mock, uhd) in actions(pair) {
        pair.mock.push_untimed(mock);
        pair.uhd.push_untimed(uhd);
    }
    pair.mock.step(pair.t0 + ms(relative_ms));
    pair.uhd_barrier(token);
}

/// The sample `samples` after the transmit sample at or after `root_tick`, in its own domain (S1's short bursts, UR-22).
fn tx_samples_after(clocks: &ClockRegistry, stream: usize, root_tick: i64, samples: i64) -> TimePoint {
    let at = tx_sample_time(clocks, stream, 0, root_tick);
    TimePoint::new(at.domain(), at.ticks_in(at.domain()).unwrap() + samples)
}

/// A burst of `waveform` at `samples` after the transmit sample at `relative_ms` from T0, on both Providers.
fn short_booking(pair: &CancellationPair, waveform: &ezsdr_kernel::manifest::InputRef, stream: usize, relative_ms: i64, samples: i64) -> (Action, Action) {
    let node = format!("tx/s{stream}");
    let late_policy = ezsdr_kernel::stream::LatePolicy::DropAndFlag;
    let mock_at = tx_samples_after(&pair.mock.clocks, stream, pair.t0 + ms(relative_ms), samples);
    let uhd_at = tx_samples_after(&pair.uhd.clocks, stream, pair.uhd_t0 + ms(relative_ms), samples);
    (tx_burst_action_with(&node, waveform, mock_at, late_policy), tx_burst_action_with(&node, waveform, uhd_at, late_policy))
}

fn stop_both(node: &str) -> (Action, Action) {
    let stop = || Action::Stop { target: Some(Target::Resource { resource: Ident::parse("radio").unwrap(), path: node.to_owned() }) };
    (stop(), stop())
}

/// Advances both Providers to `relative_ms`, queues the actions, and waits until each Provider has judged them there.
fn submit(pair: &mut CancellationPair, token: u64, relative_ms: i64, actions: impl FnOnce(&CancellationPair) -> Vec<(Action, Action)>) {
    submit_decided_at(pair, token, relative_ms, relative_ms, actions)
}

/// `submit` with the Mock stepped to `decided_ms` after T0 before the barrier: the instant it decides the pushed Actions at (the UHD Module decides them at its own receipt).
fn submit_decided_at(pair: &mut CancellationPair, token: u64, relative_ms: i64, decided_ms: i64, actions: impl FnOnce(&CancellationPair) -> Vec<(Action, Action)>) {
    pair.mock.step(pair.t0 + ms(relative_ms));
    pair.uhd.wait_until(pair.uhd_t0 + ms(relative_ms));
    for (mock, uhd) in actions(pair) {
        pair.mock.push(mock);
        pair.uhd.push(uhd);
    }
    pair.mock.step(pair.t0 + ms(decided_ms));
    pair.uhd_barrier(token);
}

/// How many bookings a Provider refused at receipt because they overlap an accepted booking (RM-15, MR-16, UR-21). A refused row names no booking,
/// so the tests say which booking survived through the accepted bursts' sample counts.
fn overlap_refusals(rows: &[serde_json::Value]) -> usize {
    rows.iter().filter(|row| row["reason"].as_str().is_some_and(|reason| reason.contains("overlaps an accepted booking"))).count()
}

/// How many bookings a Provider refused at receipt because they start before an accepted booking it may already have handed (RM-15): a
/// different refusal from an overlap, with its own reason on both Providers.
fn handed_refusals(rows: &[serde_json::Value]) -> usize {
    rows.iter().filter(|row| row["reason"].as_str().is_some_and(|reason| reason.contains("may already be handed"))).count()
}

/// The late-policy drops of a run: the `rejected` rows that name one, and the targets (in their own sample domain's ticks) of the TIME_ERROR drops.
fn late_drops(rejected: &[serde_json::Value], events: &[ezsdr_kernel::event::Event]) -> (usize, Vec<i64>) {
    let rows = rejected.iter().filter(|row| row["reason"].as_str().is_some_and(|reason| reason.contains("the late policy dropped"))).count();
    let targets = events
        .iter()
        .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR && event.payload["outcome"] == "drop")
        .map(|event| event.payload["target"]["ticks"].as_i64().unwrap())
        .collect();
    (rows, targets)
}

/// A Provider's `record_bound` (RM-42, UR-30): a reader that counts rows is right only when the Provider left none out, as UHD's `section` helper asserts. The section must exist.
fn assert_left_nothing_out(instance: &ProviderInstance, namespace: &str) {
    let source = if namespace.starts_with("ezsdr.radio.mock.") { "mock" } else { "uhd" };
    let bound = instance.sections.get(&Namespace::parse(&format!("ezsdr.radio.{source}.record_bound")).unwrap()).unwrap_or_else(|| panic!("the {source} Provider writes record_bound"));
    assert_eq!(bound["omitted"], serde_json::json!({}), "RM-42: the Provider left rows out ({bound}); the reader of `{namespace}` counts nothing then");
}

fn manifest_rows(instance: &ProviderInstance, namespace: &str) -> Vec<serde_json::Value> {
    assert_left_nothing_out(instance, namespace);
    instance.sections[&Namespace::parse(namespace).unwrap()].as_array().unwrap().clone()
}

fn tx_rejected_rows(instance: &ProviderInstance, namespace: &str) -> Vec<serde_json::Value> {
    manifest_rows(instance, namespace).into_iter().filter(|row| row["kind"] == "tx_burst").collect()
}

fn mock_tx_blocks(instance: &ProviderInstance) -> u64 {
    instance.sections[&Namespace::parse("ezsdr.radio.mock.stats").unwrap()]["tx_blocks"].as_u64().unwrap()
}

fn tx_cancel_events(events: &[ezsdr_kernel::event::Event]) -> Vec<&ezsdr_kernel::event::Event> {
    events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED && event.payload["kind"] == "tx_burst").collect()
}

fn assert_mock_barriers(events: &[ezsdr_kernel::event::Event], expected: usize) {
    let barriers = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED && event.payload["kind"] == "set_timer").count();
    assert_eq!(barriers, expected, "the Mock processed each queued-action barrier");
}

fn tx_send_calls(device: &FakeDevice, stream: usize) -> Vec<String> {
    device.calls().into_iter().filter(|call| call.starts_with(&format!("tx_send {stream} ")) && !call.contains(" at=- sob=true eob=true")).collect()
}

#[test]
fn vh_8_two_streams_each_prepare_alike() {
    // Design 33 §6: with two receive and two transmit streams, one channel in each,
    // `effective` and every stream's declared clock — node and ratio — are the same on both
    // Providers, stream 1's included (RM-29, RM-30).
    let mut constraints = rx_two();
    constraints.extend(tx_two());
    let selector = selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    let mock = MockRig::with_ports(selector.clone(), &constraints, &["rx0", "rx1"]);
    let uhd = UhdRig::with_ports(selector, &constraints, FakeConfig::default(), &["rx0", "rx1"]).unwrap();
    assert_eq!(mock.effective, uhd.effective, "the effective configuration");
    assert_eq!(mock.declared(), uhd.declared(), "the declared SampleClocks");
    // The expected values themselves: stream 1 is declared on its own node at its own rate.
    assert_eq!(mock.declared(), [("radio/rx/s0".to_owned(), (100, 1)), ("radio/rx/s1".to_owned(), (200, 1)), ("radio/tx/s0".to_owned(), (100, 1)), ("radio/tx/s1".to_owned(), (200, 1)),]);
}

/// The plan comparison's run: two receive and two transmit streams asked for at connect, a
/// Stop and a `start_rx` of receive stream 1, all stopped at 700 ms. The rows are the Mock's and
/// the UHD's, from each one's T0.
fn planned() -> (Vec<SegmentRow>, Vec<SegmentRow>) {
    let (mock, uhd, _) = planned_with_anchors();
    (mock, uhd)
}

/// `planned`, and each rig's T0 and arm instant: the Mock's T0 and arm 0, the UHD's T0 and its `arm` timing row's `at`.
fn planned_with_anchors() -> (Vec<SegmentRow>, Vec<SegmentRow>, [(i64, i64); 2]) {
    let mut constraints = rx_two();
    constraints.extend(tx_two());
    let selector = selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    let mut pair = Started::new(selector, &constraints, &["rx0", "rx1"]);
    let start = |root: ClockDomainId, at: i64| Action::Command {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: "rx/s1".to_owned() },
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params: BTreeMap::new(),
        at: Some(ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(root, at))),
    };
    pair.mock.stop_at("rx/s1");
    pair.mock.step(pair.t0 + ms(10));
    pair.uhd.wait_until(pair.uhd_t0 + ms(10));
    pair.uhd.stop_at("rx/s1");
    pair.uhd.settle(Wall::from_millis(20));
    pair.mock.push(start(pair.mock.root, pair.t0 + ms(200)));
    pair.mock.step(pair.t0 + ms(100));
    pair.uhd.wait_until(pair.uhd_t0 + ms(100));
    pair.uhd.push(start(pair.uhd.root, pair.uhd_t0 + ms(200)));
    pair.uhd.settle(Wall::from_millis(20));
    let (t0, uhd_t0) = (pair.t0, pair.uhd_t0);
    let (mock, uhd) = pair.finish(700);
    assert_left_nothing_out(&uhd, "ezsdr.radio.uhd.timing");
    let uhd_timing = uhd.sections[&Namespace::parse("ezsdr.radio.uhd.timing").unwrap()].as_array().unwrap();
    let uhd_arm = uhd_timing.iter().find(|row| row["what"] == "arm").expect("the arm row")["at"].as_i64().unwrap();
    (mock_segments(&mock, t0), uhd_plan(&uhd, uhd_t0), [(t0, 0), (uhd_t0, uhd_arm)])
}

#[test]
fn vh_8_the_same_manifest_plan_rows() {
    // Design 33 §6, D3's 6: after `stop`, the UHD's `segments` and the Mock's `segments`
    // name each stream's segments alike — the stream, its origin from T0 and its logical
    // channels (MR-27, UR-30). The command that began each segment is `sequence`'s own
    // comparison below. A transmit stream's initial segment starts at its Provider's own
    // `arm`, which the two rigs do not share, so its origin is not compared: it lies on the
    // stream's lattice at its arm instant, which each rig's `anchors` give (RM-25).
    let (mock_rows, uhd_rows, anchors) = planned_with_anchors();
    let without_sequence =
        |rows: Vec<SegmentRow>| -> Vec<(String, u64, i64, Vec<u64>)> { rows.into_iter().map(|(direction, stream, _, origin, channels)| (direction, stream, origin, channels)).collect() };
    let (mock, uhd) = (without_sequence(mock_rows), without_sequence(uhd_rows));
    let receive = |rows: &[(String, u64, i64, Vec<u64>)]| rows.iter().filter(|row| row.0 == "rx").cloned().collect::<Vec<_>>();
    assert_eq!(receive(&mock), receive(&uhd), "the receive segments of every stream, from each T0");
    assert_eq!(receive(&mock), [("rx".to_owned(), 0, 0, vec![0]), ("rx".to_owned(), 1, 0, vec![1]), ("rx".to_owned(), 1, ms(200), vec![1])]);
    for ((name, rows), (t0, arm)) in [("mock", &mock), ("uhd", &uhd)].into_iter().zip(anchors) {
        let transmit: Vec<_> = rows.iter().filter(|row| row.0 == "tx").collect();
        assert_eq!(transmit.iter().map(|row| (row.1, &row.3)).collect::<Vec<_>>(), [(0, &vec![0]), (1, &vec![1])], "{name}: one initial segment for each transmit stream");
        for (row, ratio) in transmit.iter().zip([100, 200]) {
            assert_eq!(row.2, ezsdr_radio::timeline::lattice(arm, Rational::new(ratio, 1).unwrap()).unwrap() - t0, "{name}: a transmit origin is its arm instant's lattice: {transmit:?}");
        }
    }
}

#[test]
fn vh_8_the_same_first_segments_and_omissions_at_n_2() {
    // RM-43, RM-42, #145: with N = 2 both Providers keep the first two `segments` rows of a stream and count the rest, by the same kind, after five
    // restarts and an orderly stop; the rows they keep name the same segments from each T0.
    let mut constraints = rx_two();
    constraints.extend(tx_two());
    let mut selector = selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    selector.insert(Ident::parse("record_rows_per_kind").unwrap(), Value::from(2i64));
    let mut pair = Started::new(selector, &constraints, &["rx0", "rx1"]);
    let start = |root: ClockDomainId, at: i64| Action::Command {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: "rx/s1".to_owned() },
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params: BTreeMap::new(),
        at: Some(ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(root, at))),
    };
    for restart in 0..5 {
        let base = ms(300) * restart;
        pair.mock.stop_at("rx/s1");
        pair.mock.step(pair.t0 + base + ms(10));
        pair.uhd.wait_until(pair.uhd_t0 + base + ms(10));
        pair.uhd.stop_at("rx/s1");
        pair.uhd.settle(Wall::from_millis(20));
        pair.mock.push(start(pair.mock.root, pair.t0 + base + ms(200)));
        pair.mock.step(pair.t0 + base + ms(100));
        pair.uhd.wait_until(pair.uhd_t0 + base + ms(100));
        pair.uhd.push(start(pair.uhd.root, pair.uhd_t0 + base + ms(200)));
        pair.uhd.settle(Wall::from_millis(20));
    }
    let (t0, uhd_t0) = (pair.t0, pair.uhd_t0);
    let (mock, uhd) = pair.finish(1_700);
    let receive = |rows: Vec<SegmentRow>| -> Vec<(String, u64, i64, Vec<u64>)> {
        rows.into_iter().filter(|row| row.0 == "rx").map(|(direction, stream, _, origin, channels)| (direction, stream, origin, channels)).collect()
    };
    let (mock_rows, uhd_rows) = (receive(segment_rows(&mock, "ezsdr.radio.mock.segments", t0)), receive(segment_rows(&uhd, "ezsdr.radio.uhd.segments", uhd_t0)));
    assert_eq!(mock_rows, uhd_rows, "the same first rows of every receive stream");
    assert_eq!(mock_rows, [("rx".to_owned(), 0, 0, vec![0]), ("rx".to_owned(), 1, 0, vec![1]), ("rx".to_owned(), 1, ms(200), vec![1])]);
    for (name, instance, namespace) in [("mock", &mock, "ezsdr.radio.mock.record_bound"), ("uhd", &uhd, "ezsdr.radio.uhd.record_bound")] {
        let bound = &instance.sections[&Namespace::parse(namespace).unwrap()];
        assert_eq!(bound["omitted"]["segments"], serde_json::json!({ "rx:s1": 4 }), "{name}: the first segment and five restarts are six segments, two kept");
    }
}

#[test]
fn vh_8_a_segment_cut_at_sample_0_has_no_row_on_either_provider() {
    // RM-43, VH-8 (#150): a receive segment cut at its sample 0 has no `segments` row on either Provider: a Stop
    // before T0 (orderly or abort), a restart before T0, and an abort before the first sample.
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap()))];
    let start_rx = || Action::Command {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: "rx/s0".to_owned() },
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params: BTreeMap::new(),
        at: None,
    };
    let receive_rows =
        |instance: &ProviderInstance, namespace: &str, t0: i64| -> Vec<SegmentRow> { segment_rows(instance, namespace, t0).into_iter().filter(|row| row.0 == "rx" && row.1 == 0).collect() };
    let assert_omitted_empty = |mock: &ProviderInstance, uhd: &ProviderInstance, cell: &str| {
        for (name, instance, source) in [("mock", mock, "mock"), ("uhd", uhd, "uhd")] {
            let bound = &instance.sections[&Namespace::parse(&format!("ezsdr.radio.{source}.record_bound")).unwrap()];
            assert_eq!(bound["omitted"], json!({}), "{cell}: {name} left rows out: {bound}");
        }
    };

    // (a) A Stop before T0, ended orderly in one rig and by an abort in another.
    for abort in [false, true] {
        let mut pair = Started::booted(selector.clone(), &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new(), &[]);
        pair.stop_both("rx/s0");
        pair.mock.step(pair.t0 - ms(100));
        pair.take_uhd_actions();
        let (t0, uhd_t0) = (pair.t0, pair.uhd_t0);
        let (mock, uhd) = if abort {
            pair.to(10);
            (pair.mock.finish_abort_in_place(), pair.uhd.finish_abort_in_place())
        } else {
            pair.finish(10)
        };
        let mock_rows = receive_rows(&mock, "ezsdr.radio.mock.segments", t0);
        let uhd_rows = receive_rows(&uhd, "ezsdr.radio.uhd.segments", uhd_t0);
        assert!(mock_rows.is_empty(), "cell (a), abort {abort}: the Mock wrote a row: {mock_rows:?}");
        assert!(uhd_rows.is_empty(), "cell (a), abort {abort}: the UHD wrote a row: {uhd_rows:?}");
        assert_omitted_empty(&mock, &uhd, &format!("a (abort {abort})"));
    }

    // (b) A Stop and a start_rx before T0: the zero-sample first segment has no row; the restart has one.
    let mut pair = Started::booted(selector.clone(), &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new(), &[]);
    pair.stop_both("rx/s0");
    pair.mock.push(start_rx());
    pair.uhd.push(start_rx());
    pair.mock.step(pair.t0 - ms(100));
    pair.take_uhd_actions();
    let (t0, uhd_t0) = (pair.t0, pair.uhd_t0);
    let (mock, uhd) = pair.finish(40);
    let mock_rows = receive_rows(&mock, "ezsdr.radio.mock.segments", t0);
    let uhd_rows = receive_rows(&uhd, "ezsdr.radio.uhd.segments", uhd_t0);
    assert_eq!(mock_rows.len(), 1, "cell (b): the Mock wrote one restart row: {mock_rows:?}");
    assert_eq!(uhd_rows.len(), 1, "cell (b): the UHD wrote one restart row: {uhd_rows:?}");
    assert!(mock_rows[0].2.is_some() && uhd_rows[0].2.is_some(), "cell (b): both rows name the restart: {mock_rows:?} {uhd_rows:?}");
    assert_eq!(mock_rows[0].3, uhd_rows[0].3, "cell (b): the restart's origin from each T0: {mock_rows:?} {uhd_rows:?}");
    assert_omitted_empty(&mock, &uhd, "b");

    // (c) An abort before either Provider's first block: no row on either.
    let mut pair = Started::booted(
        selector,
        &[("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap()))],
        &["rx0"],
        FakeConfig { rx_packet: Some(50_000), ..FakeConfig::default() },
        BTreeMap::new(),
        &[],
    );
    pair.run_to_us(500);
    let (mock_blocks, uhd_blocks) = (pair.mock.rx_links[0].take_blocks(), pair.uhd.rx_links[0].take_blocks());
    let (mock_refused, uhd_refused) = (pair.mock.rx_links[0].refused(), pair.uhd.rx_links[0].refused());
    assert!(mock_blocks.is_empty() && uhd_blocks.is_empty(), "cell (c): neither accepted a block: {:?} {:?}", mock_blocks.len(), uhd_blocks.len());
    assert!(mock_refused.is_empty() && uhd_refused.is_empty(), "cell (c): neither refused a block: {:?} {:?}", mock_refused.len(), uhd_refused.len());
    assert!(pair.uhd.device.calls().iter().any(|call| call.starts_with("rx_start")), "cell (c): the UHD began the receive stream: {:?}", pair.uhd.device.calls());
    let (t0, uhd_t0) = (pair.t0, pair.uhd_t0);
    let mock = pair.mock.finish_abort_in_place();
    let uhd = pair.uhd.finish_abort_in_place();
    let mock_rows = receive_rows(&mock, "ezsdr.radio.mock.segments", t0);
    let uhd_rows = receive_rows(&uhd, "ezsdr.radio.uhd.segments", uhd_t0);
    assert!(mock_rows.is_empty(), "cell (c): the Mock wrote a row: {mock_rows:?}");
    assert!(uhd_rows.is_empty(), "cell (c): the UHD wrote a row: {uhd_rows:?}");
    assert_omitted_empty(&mock, &uhd, "c");
}

#[test]
fn vh_8_the_same_manifest_sequence() {
    // Design 33 §6, D3's 6, MR-27 and UR-30: `sequence` is the arrival order of the command
    // that began the segment, `null` for a segment no command began. Each Provider numbers
    // from its own origin (MockRadio's first command follows its faults, uhd-control's
    // follows the loss's 0), so the comparison is each number's rank among the run's.
    let (mock_rows, uhd_rows) = planned();
    let ranks = |rows: &[SegmentRow]| -> Vec<Option<usize>> {
        let mut numbers: Vec<u64> = rows.iter().filter_map(|row| row.2).collect();
        numbers.sort();
        numbers.dedup();
        rows.iter().map(|row| row.2.map(|n| numbers.binary_search(&n).unwrap())).collect()
    };
    assert_eq!(ranks(&mock_rows), ranks(&uhd_rows), "the same arrival order: {mock_rows:?} {uhd_rows:?}");
    assert_eq!(ranks(&mock_rows), [None, None, Some(0), None, None], "{mock_rows:?}");
}

#[test]
fn vh_8_tx_stream_stop_cancels_held_bursts() {
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new());
    for relative in [100, 120] {
        pair.mock.push(pair.burst("tx/s0", 0, 0, relative));
        pair.uhd.push(pair.uhd_burst("tx/s0", 0, 0, relative));
    }
    pair.mock.stop_at("tx/s0");
    pair.mock_barrier(101);
    pair.mock.step(pair.t0 + ms(20));
    pair.uhd.stop_at("tx/s0");
    pair.uhd_barrier(101);
    pair.mock.step(pair.t0 + ms(200));
    pair.uhd.wait_until(pair.uhd_t0 + ms(200));
    let mock = pair.mock.finish_in_place();
    let mock_events = pair.mock.events();
    let uhd = pair.uhd.finish_in_place();
    let uhd_events = pair.uhd.events();
    let uhd_sends = tx_send_calls(&pair.uhd.device, 0);
    let mock_rejected = tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected");
    let uhd_rejected = tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected");
    assert_eq!(mock_rejected.len(), 2, "{mock_rejected:?}");
    assert_eq!(uhd_rejected.len(), 2, "{uhd_rejected:?}");
    assert!(mock_rejected.iter().all(|row| row["reason"] == "MR-25: cancelled by stop"), "{mock_rejected:?}");
    assert!(uhd_rejected.iter().all(|row| row["reason"] == "UR-26: cancelled by Stop"), "{uhd_rejected:?}");
    assert!(tx_cancel_events(&mock_events).is_empty());
    assert_mock_barriers(&mock_events, 1);
    assert!(tx_cancel_events(&uhd_events).is_empty());
    assert!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").is_empty());
    assert_eq!(mock_tx_blocks(&mock), 0);
    assert!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").is_empty());
    assert!(uhd_sends.is_empty(), "{uhd_sends:?}");
}

#[test]
fn vh_8_device_stop_cancels_held_bursts() {
    let selector = selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    let mut constraints = rx_two();
    constraints.extend(tx_two());
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0", "rx1"], FakeConfig::default(), BTreeMap::new());
    for stream in 0..2 {
        let node = format!("tx/s{stream}");
        for relative in [100, 120] {
            pair.mock.push(pair.burst(&node, stream, 0, relative));
            pair.uhd.push(pair.uhd_burst(&node, stream, 0, relative));
        }
    }
    pair.mock.stop_at("");
    pair.mock_barrier(102);
    pair.mock.step(pair.t0 + ms(20));
    pair.uhd.stop_at("");
    pair.uhd_barrier(102);
    pair.mock.step(pair.t0 + ms(200));
    pair.uhd.wait_until(pair.uhd_t0 + ms(200));
    let mock = pair.mock.finish_in_place();
    let mock_events = pair.mock.events();
    let uhd = pair.uhd.finish_in_place();
    let uhd_events = pair.uhd.events();
    let mock_rejected = tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected");
    let uhd_rejected = tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected");
    assert_eq!(mock_rejected.len(), 4, "{mock_rejected:?}");
    assert_eq!(uhd_rejected.len(), 4, "{uhd_rejected:?}");
    assert!(tx_cancel_events(&mock_events).is_empty());
    assert_mock_barriers(&mock_events, 1);
    assert!(tx_cancel_events(&uhd_events).is_empty());
    assert!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").is_empty());
    assert_eq!(mock_tx_blocks(&mock), 0);
    assert!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").is_empty());
    assert!(tx_send_calls(&pair.uhd.device, 0).is_empty());
    assert!(tx_send_calls(&pair.uhd.device, 1).is_empty());
}

#[test]
fn vh_8_provider_stop_cancels_held_bursts() {
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new());
    for relative in [100, 120] {
        pair.mock.push(pair.burst("tx/s0", 0, 0, relative));
        pair.uhd.push(pair.uhd_burst("tx/s0", 0, 0, relative));
    }
    pair.mock_barrier(103);
    pair.mock.step(pair.t0 + ms(20));
    pair.uhd_barrier(103);
    let mock = pair.mock.finish_in_place();
    let mock_events = pair.mock.events();
    let uhd = pair.uhd.finish_in_place();
    let uhd_events = pair.uhd.events();
    let mock_rejected = tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected");
    let uhd_rejected = tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected");
    assert_eq!(mock_rejected.len(), 2, "{mock_rejected:?}");
    assert_eq!(uhd_rejected.len(), 2, "{uhd_rejected:?}");
    // RM-16: a burst the Run's end cancelled is refused by name, on both radios.
    for (name, rows, events) in [("mock", &mock_rejected, &mock_events), ("uhd", &uhd_rejected, &uhd_events)] {
        assert!(rows.iter().all(|row| row["reason"] == ezsdr_radio::RUN_ENDED), "{name}: {rows:?}");
        let told = tx_cancel_events(events);
        assert_eq!(told.iter().map(|event| event.payload["reason"].as_str()).collect::<Vec<_>>(), [Some(ezsdr_radio::RUN_ENDED); 2], "{name}");
        let named: std::collections::BTreeSet<_> = told.iter().map(|event| event.payload["action"].as_u64().expect("the burst's Action")).collect();
        assert_eq!(named.len(), 2, "{name}: {told:?}");
    }
    assert_mock_barriers(&mock_events, 1);
    assert!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").is_empty());
    assert_eq!(mock_tx_blocks(&mock), 0);
    assert!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").is_empty());
    assert!(tx_send_calls(&pair.uhd.device, 0).is_empty());
}

#[test]
fn vh_8_loss_cancels_held_bursts_without_rejection() {
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let environment = BTreeMap::from([(Namespace::parse("sim.faults").unwrap(), json!([{ "at_ns": 50_000_000, "fault": "device_lost", "target": "radio" }]))]);
    let fake = FakeConfig { faults: vec![ezsdr_radio_uhd::FakeFault::Lost(Wall::from_millis(2_051))], ..FakeConfig::default() };
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0"], fake, environment);
    pair.mock.push(pair.burst("tx/s0", 0, 0, 100));
    pair.mock_barrier(105);
    pair.mock.step(pair.t0 + ms(20));
    pair.uhd.push(pair.uhd_burst("tx/s0", 0, 0, 100));
    pair.uhd_barrier(105);
    pair.mock.time.advance_to(TimePoint::new(pair.mock.root, pair.t0 + ms(60))).unwrap();
    let error = pair.mock.mock.step(TimePoint::new(pair.mock.root, pair.t0 + ms(60))).unwrap_err();
    assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
    pair.uhd.wait_until(pair.uhd_t0 + ms(60));
    pair.uhd.wait_for_event("FakeDevice loss", |event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST);
    let mock = pair.mock.finish_in_place();
    let mock_events = pair.mock.events();
    let uhd = pair.uhd.finish_in_place();
    let uhd_events = pair.uhd.events();
    let mock_rejected = tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected");
    let uhd_rejected = tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected");
    assert_eq!(mock_rejected.len(), 1, "{mock_rejected:?}");
    assert_eq!(uhd_rejected.len(), 1, "{uhd_rejected:?}");
    assert_eq!(mock_rejected[0]["reason"], "MR-20: device lost");
    assert_eq!(uhd_rejected[0]["reason"], "RM-16: the Run ended before the burst began");
    assert_mock_barriers(&mock_events, 1);
    assert!(mock_events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED || event.payload["kind"] != "tx_burst"));
    assert!(uhd_events.iter().any(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST));
    assert!(tx_cancel_events(&uhd_events).is_empty());
    assert!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").is_empty());
    assert!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").is_empty());
    assert_eq!(mock_tx_blocks(&mock), 0);
    assert!(tx_send_calls(&pair.uhd.device, 0).is_empty());
}

#[test]
fn vh_8_rx_stop_does_not_cancel_held_tx() {
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new());
    pair.mock.push(pair.burst("tx/s0", 0, 0, 100));
    pair.mock.stop_at("rx/s0");
    pair.mock_barrier(110);
    pair.mock.step(pair.t0 + ms(20));
    pair.uhd.push(pair.uhd_burst("tx/s0", 0, 0, 100));
    pair.uhd.stop_at("rx/s0");
    pair.uhd_barrier(110);
    pair.mock.step(pair.t0 + ms(200));
    pair.uhd.wait_until(pair.uhd_t0 + ms(200));
    let mock = pair.mock.finish_in_place();
    let mock_events = pair.mock.events();
    let uhd = pair.uhd.finish_in_place();
    let uhd_events = pair.uhd.events();
    assert!(tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected").is_empty());
    assert!(tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected").is_empty());
    assert!(tx_cancel_events(&mock_events).is_empty());
    assert_mock_barriers(&mock_events, 1);
    assert!(tx_cancel_events(&uhd_events).is_empty());
    assert!(mock_events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED || event.payload["kind"] != "stop"));
    assert!(uhd_events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED || event.payload["kind"] != "stop"));
    let mock_rx = pair.mock.records().into_iter().find(|row| row.0 == "radio/rx/s0").unwrap();
    assert!(mock_rx.3.is_some(), "the receive Stop ended its clock: {mock_rx:?}");
    assert!(pair.uhd.device.calls().iter().any(|call| call == "rx_stop 0 now"), "the receive Stop reached FakeDevice");
    assert_eq!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").len(), 1);
    assert_eq!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").len(), 1);
    assert!(mock_tx_blocks(&mock) > 0);
    assert!(!tx_send_calls(&pair.uhd.device, 0).is_empty());
}

#[test]
fn vh_8_tx_stop_allows_a_later_burst() {
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new());
    pair.mock.push(pair.burst("tx/s0", 0, 0, 100));
    pair.mock.stop_at("tx/s0");
    pair.mock.push(pair.burst("tx/s0", 0, 0, 150));
    pair.mock_barrier(111);
    pair.mock.step(pair.t0 + ms(20));
    pair.uhd.push(pair.uhd_burst("tx/s0", 0, 0, 100));
    pair.uhd.stop_at("tx/s0");
    pair.uhd.push(pair.uhd_burst("tx/s0", 0, 0, 150));
    pair.uhd_barrier(111);
    pair.mock.step(pair.t0 + ms(200));
    pair.uhd.wait_until(pair.uhd_t0 + ms(200));
    let mock = pair.mock.finish_in_place();
    let mock_events = pair.mock.events();
    let uhd = pair.uhd.finish_in_place();
    let uhd_events = pair.uhd.events();
    let mock_rejected = tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected");
    let uhd_rejected = tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected");
    assert_eq!(mock_rejected.len(), 1, "{mock_rejected:?}");
    assert_eq!(uhd_rejected.len(), 1, "{uhd_rejected:?}");
    assert_eq!(mock_rejected[0]["reason"], "MR-25: cancelled by stop");
    assert_eq!(uhd_rejected[0]["reason"], "UR-26: cancelled by Stop");
    assert!(tx_cancel_events(&mock_events).is_empty());
    assert_mock_barriers(&mock_events, 1);
    assert!(tx_cancel_events(&uhd_events).is_empty());
    assert_eq!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").len(), 1);
    assert_eq!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").len(), 1);
    assert!(mock_tx_blocks(&mock) > 0);
    assert!(!tx_send_calls(&pair.uhd.device, 0).is_empty());
}

#[test]
fn vh_8_tx_stream_stop_leaves_the_other_stream_held() {
    let selector = selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    let mut constraints = rx_two();
    constraints.extend(tx_two());
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0", "rx1"], FakeConfig::default(), BTreeMap::new());
    for (stream, relative) in [(0, 100), (1, 120)] {
        let node = format!("tx/s{stream}");
        pair.mock.push(pair.burst(&node, stream, 0, relative));
        pair.uhd.push(pair.uhd_burst(&node, stream, 0, relative));
    }
    pair.mock.stop_at("tx/s1");
    pair.mock_barrier(112);
    pair.mock.step(pair.t0 + ms(20));
    pair.uhd.stop_at("tx/s1");
    pair.uhd_barrier(112);
    pair.mock.step(pair.t0 + ms(200));
    pair.uhd.wait_until(pair.uhd_t0 + ms(200));
    let mock = pair.mock.finish_in_place();
    let mock_events = pair.mock.events();
    let uhd = pair.uhd.finish_in_place();
    let uhd_events = pair.uhd.events();
    let mock_rejected = tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected");
    let uhd_rejected = tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected");
    assert_eq!(mock_rejected.len(), 1, "{mock_rejected:?}");
    assert_eq!(uhd_rejected.len(), 1, "{uhd_rejected:?}");
    assert_eq!(mock_rejected[0]["reason"], "MR-25: cancelled by stop");
    assert_eq!(uhd_rejected[0]["reason"], "UR-26: cancelled by Stop");
    assert!(tx_cancel_events(&mock_events).is_empty());
    assert_mock_barriers(&mock_events, 1);
    assert!(tx_cancel_events(&uhd_events).is_empty());
    assert_eq!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").len(), 1);
    assert_eq!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").len(), 1);
    assert!(mock_tx_blocks(&mock) > 0);
    assert!(!tx_send_calls(&pair.uhd.device, 0).is_empty(), "stream 0's future burst is sent");
    assert!(tx_send_calls(&pair.uhd.device, 1).is_empty(), "stream 1's held burst is cancelled");
}

#[test]
fn s1_parity_short_burst_front_s_s3_s5() {
    // UR-22, RM-15 (S1): a one-sample burst at `s` is sent padded to four, so its front is `s + 19` on both Providers: its padded end plus
    // the gap (15 samples at 1 MS/s). Bookings at `s + 3`, `s + 5` and `s + 9` are refused at receipt; `s + 19` is accepted and plays on
    // time, at its target and with no TIME_ERROR.
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new());
    let single = pair.single.clone();
    submit(&mut pair, 201, 91, |pair| vec![short_booking(pair, &single, 0, 100, 0)]);
    submit(&mut pair, 202, 91, |pair| vec![short_booking(pair, &single, 0, 100, 3), short_booking(pair, &single, 0, 100, 5), short_booking(pair, &single, 0, 100, 9)]);
    submit(&mut pair, 203, 91, |pair| vec![short_booking(pair, &single, 0, 100, 19)]);
    pair.uhd.wait_until(pair.uhd_t0 + ms(140));
    pair.mock.step(pair.t0 + ms(140));
    let mock = pair.mock.finish_in_place();
    let mock_events = pair.mock.events();
    let uhd = pair.uhd.finish_in_place();
    let uhd_events = pair.uhd.events();
    let mock_rejected = tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected");
    let uhd_rejected = tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected");
    assert_eq!(overlap_refusals(&mock_rejected), 3, "the Mock refuses `s + 3`, `s + 5` and `s + 9`: {mock_rejected:?}");
    assert_eq!(overlap_refusals(&uhd_rejected), 3, "UHD refuses `s + 3`, `s + 5` and `s + 9`: {uhd_rejected:?}");
    assert_eq!(late_drops(&mock_rejected, &mock_events), (0, Vec::new()), "nothing is late on the Mock");
    assert_eq!(late_drops(&uhd_rejected, &uhd_events), (0, Vec::new()), "nothing is late on UHD");
    assert!(mock_events.iter().chain(&uhd_events).all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "no TIME_ERROR: `s + 19` is on time");
    for (case, rows) in [("Mock", manifest_rows(&mock, "ezsdr.radio.mock.bursts")), ("UHD", manifest_rows(&uhd, "ezsdr.radio.uhd.bursts"))] {
        let mut starts: Vec<i64> = rows.iter().map(|row| row["target"]["ticks"].as_i64().unwrap()).collect();
        starts.sort_unstable();
        assert_eq!(starts.len(), 2, "{case}: the one-sample burst and `s + 19`: {rows:?}");
        assert_eq!(starts[1] - starts[0], 19, "{case}: the admitted burst's target is `s + 19`");
        assert!(rows.iter().all(|row| row["late_by"].is_null()), "{case}: nothing is late: {rows:?}");
    }
}

#[test]
fn s1_parity_stop_during_padded_device_burst() {
    // UR-22 (S1, TBD-m2): after a one-sample burst at `s` is dispatched and then stopped, the padded front `s + 5` survives the Stop: a booking at `s + 3` is refused at receipt on both.
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new());
    let single = pair.single.clone();
    submit(&mut pair, 204, 91, |pair| vec![short_booking(pair, &single, 0, 100, 0)]);
    submit(&mut pair, 205, 92, |_| vec![]);
    assert!(!tx_send_calls(&pair.uhd.device, 0).is_empty(), "UHD dispatched A's padded packet before the Stop: {:?}", pair.uhd.device.calls());
    submit(&mut pair, 206, 92, |pair| vec![stop_both("tx/s0"), short_booking(pair, &single, 0, 100, 3)]);
    pair.uhd.wait_until(pair.uhd_t0 + ms(140));
    pair.mock.step(pair.t0 + ms(140));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let mock_rejected = tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected");
    let uhd_rejected = tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected");
    assert_eq!(overlap_refusals(&mock_rejected), 1, "the Mock refuses `s + 3`: {mock_rejected:?}");
    assert_eq!(overlap_refusals(&uhd_rejected), 1, "UHD refuses `s + 3`: {uhd_rejected:?}");
    assert_eq!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").len(), 1, "A only");
    assert_eq!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").len(), 1, "A only");
}

#[test]
fn s1_parity_padded_front_survives_normal_close() {
    // UR-22 (S1, TBD-m2): with no Stop, the padded device burst that closed at once still sets its front at `s + 19`: a booking at `s + 3` is refused at receipt on both, `s + 19` is on time.
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new());
    let single = pair.single.clone();
    submit(&mut pair, 213, 91, |pair| vec![short_booking(pair, &single, 0, 100, 0)]);
    submit(&mut pair, 214, 92, |_| vec![]);
    assert!(!tx_send_calls(&pair.uhd.device, 0).is_empty(), "UHD dispatched A's padded packet before the booking: {:?}", pair.uhd.device.calls());
    submit(&mut pair, 215, 92, |pair| vec![short_booking(pair, &single, 0, 100, 3), short_booking(pair, &single, 0, 100, 19)]);
    pair.uhd.wait_until(pair.uhd_t0 + ms(140));
    pair.mock.step(pair.t0 + ms(140));
    let mock = pair.mock.finish_in_place();
    let mock_events = pair.mock.events();
    let uhd = pair.uhd.finish_in_place();
    let uhd_events = pair.uhd.events();
    let mock_rejected = tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected");
    let uhd_rejected = tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected");
    assert_eq!(overlap_refusals(&mock_rejected), 1, "the Mock refuses `s + 3`: {mock_rejected:?}");
    assert_eq!(overlap_refusals(&uhd_rejected), 1, "UHD refuses `s + 3`: {uhd_rejected:?}");
    assert_eq!(late_drops(&mock_rejected, &mock_events), (0, Vec::new()), "nothing is late on the Mock");
    assert_eq!(late_drops(&uhd_rejected, &uhd_events), (0, Vec::new()), "nothing is late on UHD");
    assert_eq!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").len(), 2, "A and `s + 19`");
    assert_eq!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").len(), 2, "A and `s + 19`");
}

#[test]
fn s1_parity_short_head_region_is_end_plus_gap() {
    // RM-15, UR-22 (S1, sequences 1 and 2): a closed short head of `n` samples at `s` fronts at `s + max(n, 4) + g` on both Providers, `g` the
    // gap of the stream's rate (15 samples at 1 MS/s, 30 at 2; written out here, not read from the record). A booking at `s + max(n, 4) + k` is
    // refused at receipt for `k < g`, and at `k = g` it is accepted and plays on time at its target. A head of 33 samples holds a tail: its
    // front is its end plus four (`e + 3` refused, `e + 4` accepted).
    for (rate, gap) in [(1e6, 15i64), (2e6, 30)] {
        for n in [1usize, 2, 3, 4, 10, 31, 32, 33] {
            let mut pair = CancellationPair::new(
                selector(&["0:A:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]),
                &[
                    ("radio.rx.c0.stream", eq(Scalar::from(0))),
                    ("radio.tx.c0.stream", eq(Scalar::from(0))),
                    ("radio.tx.c1.stream", eq(Scalar::from(0))),
                    ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(rate).unwrap())),
                ],
                &["rx0"],
                FakeConfig::default(),
                BTreeMap::new(),
            );
            let head = pair.stereo(if n == 33 { 40 } else { n }).clone();
            let one = pair.stereo(1).clone();
            // A 33-sample waveform is not prepared (the prepared lengths are 1 to 4, 10, 31, 32, 40): a 40-sample head is long in the same way (a held tail, front end + 4).
            let (length, front) = if n == 33 { (40i64, 4i64) } else { (n.max(4) as i64, gap) };
            submit(&mut pair, 400, 91, |pair| vec![short_booking(pair, &head, 0, 100, 0)]);
            // All the probes are judged at one receipt, as the other parity tests judge a batch.
            // For the held tail the probes start at `e + 1`: a booking at `e` itself joins the chain, which moves its front.
            let first = i64::from(n == 33);
            submit(&mut pair, 401, 91, |pair| (first..=front).map(|k| short_booking(pair, &one, 0, 100, length + k)).collect());
            pair.uhd.wait_until(pair.uhd_t0 + ms(140));
            pair.mock.step(pair.t0 + ms(140));
            let mock = pair.mock.finish_in_place();
            let mock_events = pair.mock.events();
            let uhd = pair.uhd.finish_in_place();
            let uhd_events = pair.uhd.events();
            let refusals = front - first;
            for (case, rejected, events, rows) in [
                ("Mock", tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected"), &mock_events, manifest_rows(&mock, "ezsdr.radio.mock.bursts")),
                ("UHD", tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected"), &uhd_events, manifest_rows(&uhd, "ezsdr.radio.uhd.bursts")),
            ] {
                assert_eq!(overlap_refusals(&rejected) as i64, refusals, "{case}, {rate} S/s, n = {n}: `s + length + k` is refused below the front: {rejected:?}");
                assert_eq!(late_drops(&rejected, events), (0, Vec::new()), "{case}, {rate} S/s, n = {n}: nothing is late");
                assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{case}, {rate} S/s, n = {n}: no TIME_ERROR");
                let mut starts: Vec<i64> = rows.iter().map(|row| row["target"]["ticks"].as_i64().unwrap()).collect();
                starts.sort_unstable();
                if n == 33 {
                    assert!(starts.len() >= 2 && starts.contains(&(starts[0] + length + front)), "{case}, {rate} S/s: the booking at the held tail's front plays: {rows:?}");
                } else {
                    assert_eq!(starts.len(), 2, "{case}, {rate} S/s, n = {n}: the head and `s + max(n, 4) + g`: {rows:?}");
                    assert_eq!(starts[1] - starts[0], length + gap, "{case}, {rate} S/s, n = {n}: the admitted booking's target");
                }
                assert!(rows.iter().all(|row| row["late_by"].is_null()), "{case}, {rate} S/s, n = {n}: nothing is late: {rows:?}");
            }
        }
    }
}

#[test]
fn f_parity_two_transmit_streams_front_at_their_own_gap() {
    // RM-15: a front is per stream and the gap is its own stream's: stream 0 at 2 MS/s keeps 30 samples past a one-sample head's padded end,
    // stream 1 at 1 MS/s keeps 15. A record armed with one stream's gap for both Providers' every stream would refuse or accept the other's
    // probe wrongly. This arms through each Provider's production arm site (the Mock's `prepare`, uhd's `Control::new`).
    let selector = selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    let mut constraints = rx_two();
    constraints.extend(tx_two());
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0", "rx1"], FakeConfig::default(), BTreeMap::new());
    let single = pair.single.clone();
    submit(&mut pair, 501, 91, |pair| vec![short_booking(pair, &single, 0, 100, 0), short_booking(pair, &single, 1, 100, 0)]);
    // One sample before each stream's front: refused; at each front: accepted.
    submit(&mut pair, 502, 91, |pair| {
        vec![short_booking(pair, &single, 0, 100, 4 + 29), short_booking(pair, &single, 1, 100, 4 + 14), short_booking(pair, &single, 0, 100, 4 + 30), short_booking(pair, &single, 1, 100, 4 + 15)]
    });
    pair.uhd.wait_until(pair.uhd_t0 + ms(140));
    pair.mock.step(pair.t0 + ms(140));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let mock_rejected = tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected");
    let uhd_rejected = tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected");
    assert_eq!(overlap_refusals(&mock_rejected), 2, "the Mock refuses one probe on each stream: {mock_rejected:?}");
    assert_eq!(overlap_refusals(&uhd_rejected), 2, "UHD refuses one probe on each stream: {uhd_rejected:?}");
    // Which bursts played pins which probes were refused: each stream's head and its probe at its own front (s0 + 34 and s1 + 19), not s0 + 33
    // and s1 + 18 (a Mock that armed both streams with the 15-sample gap would take s0 + 33 and refuse s0 + 34).
    for (case, instance, namespace, clocks, base) in [("Mock", &mock, "ezsdr.radio.mock.bursts", &pair.mock.clocks, pair.t0), ("UHD", &uhd, "ezsdr.radio.uhd.bursts", &pair.uhd.clocks, pair.uhd_t0)] {
        let at = |stream: usize, samples: i64| serde_json::to_value(tx_samples_after(clocks, stream, base + ms(100), samples)).unwrap();
        let key = |value: &serde_json::Value| (value["domain"]["local"].as_u64(), value["ticks"].as_i64());
        let mut expected = vec![at(0, 0), at(1, 0), at(0, 4 + 30), at(1, 4 + 15)];
        let mut played: Vec<serde_json::Value> = manifest_rows(instance, namespace).iter().map(|row| row["target"].clone()).collect();
        expected.sort_by_key(key);
        played.sort_by_key(key);
        assert_eq!(played, expected, "{case}: the heads and the probes at their own stream's front played");
    }
}

#[test]
fn s1_parity_grouped_and_split_fronts() {
    // UR-22 (S1): a front is per stream. Stream 1's one-sample burst sets its front at `s + 5`: its booking at `s + 3` is refused at receipt; stream 0 has no front, so its booking at `s + 3` is on time.
    let selector = selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    let mut constraints = rx_two();
    constraints.extend(tx_two());
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0", "rx1"], FakeConfig::default(), BTreeMap::new());
    let single = pair.single.clone();
    submit(&mut pair, 207, 91, |pair| vec![short_booking(pair, &single, 1, 100, 0)]);
    submit(&mut pair, 208, 91, |pair| vec![short_booking(pair, &single, 1, 100, 3), short_booking(pair, &single, 0, 100, 3)]);
    pair.uhd.wait_until(pair.uhd_t0 + ms(140));
    pair.mock.step(pair.t0 + ms(140));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let mock_rejected = tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected");
    let uhd_rejected = tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected");
    assert_eq!(overlap_refusals(&mock_rejected), 1, "{mock_rejected:?}");
    assert_eq!(overlap_refusals(&uhd_rejected), 1, "{uhd_rejected:?}");
    assert_eq!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").len(), 2, "stream 1's burst and stream 0's booking");
    assert_eq!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").len(), 2, "stream 1's burst and stream 0's booking");
}

#[test]
fn s1_parity_payload_cut_separate_from_padding() {
    // UR-22 (S1): a two-sample burst is padded to four on the wire; its record counts the two samples of payload only. (A padded short send closes at once, so Stop cannot cut it.) The booking is SendAsapAndFlag: no instant here is the assertion, so a late host moves the burst and never drops it.
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new());
    let waveform = pair.waveform.clone();
    submit(&mut pair, 209, 91, |pair| vec![o1_asap(pair, &waveform, 100, false, false)]);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(30));
    pair.mock.step(pair.t0 + ms(110));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let mock_rows = manifest_rows(&mock, "ezsdr.radio.mock.bursts");
    let uhd_rows = manifest_rows(&uhd, "ezsdr.radio.uhd.bursts");
    assert_eq!(mock_rows.len(), 1, "{mock_rows:?}");
    assert_eq!(uhd_rows.len(), 1, "{uhd_rows:?}");
    assert_eq!(mock_rows[0]["samples"], 2, "{mock_rows:?}");
    assert_eq!(uhd_rows[0]["samples"], 2, "{uhd_rows:?}");
    assert_eq!(mock_tx_blocks(&mock), 1);
    assert_eq!(tx_send_calls(&pair.uhd.device, 0).len(), 1, "{:?}", pair.uhd.device.calls());
}

#[test]
fn s1_parity_short_burst_then_adjacent_burst_before_and_after_dispatch() {
    // UR-22 (S1, N3): a one-sample burst at `s` is padded and closed; an adjacent burst at `s + 1` is refused at receipt on both Providers, whether it is booked before the dispatch or after it.
    let mut before = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    let single = before.single.clone();
    submit(&mut before, 210, 91, |before| vec![short_booking(before, &single, 0, 100, 0), short_booking(before, &single, 0, 100, 1)]);
    before.uhd.wait_until(before.uhd_t0 + ms(110));
    before.mock.step(before.t0 + ms(110));
    let mut after = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    let single = after.single.clone();
    submit(&mut after, 211, 91, |after| vec![short_booking(after, &single, 0, 100, 0)]);
    submit(&mut after, 212, 91, |after| vec![short_booking(after, &single, 0, 100, 1)]);
    after.uhd.wait_until(after.uhd_t0 + ms(110));
    after.mock.step(after.t0 + ms(110));
    for (name, rig) in [("booked before", before), ("booked after", after)] {
        let mut rig = rig;
        let mock = rig.mock.finish_in_place();
        let mock_events = rig.mock.events();
        let uhd = rig.uhd.finish_in_place();
        let uhd_events = rig.uhd.events();
        assert_eq!(overlap_refusals(&tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected")), 1, "{name}: the Mock");
        assert_eq!(overlap_refusals(&tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected")), 1, "{name}: UHD");
        assert_eq!(late_drops(&tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected"), &mock_events), (0, Vec::new()), "{name}: the Mock is not late");
        assert_eq!(late_drops(&tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected"), &uhd_events), (0, Vec::new()), "{name}: UHD is not late");
        assert_eq!(tx_send_calls(&rig.uhd.device, 0).iter().filter(|call| call.contains("sob=true")).count(), 1, "{name}: nothing sent at `s + 1`: {:?}", rig.uhd.device.calls());
    }
}

#[test]
fn s3_parity_booking_after_a_closed_short_burst_follows_d5() {
    // UR-22, RM-15 (S3(a)): a closed standalone burst of 4 to 32 samples at `s` holds `[s, e + 15)`. A booking at its end `e`, or at `e + 14`, is refused
    // at receipt on both Providers; one at `e + 15` is accepted and on time, with none, one or two Stops between.
    for samples in [4usize, 10, 31, 32] {
        for stops in 0..=2usize {
            for offset in [0usize, 14, 15] {
                let case = format!("{samples} samples, {stops} Stop(s), B at {offset} after its end");
                let mut pair = CancellationPair::new(
                    selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
                    &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
                    &["rx0"],
                    FakeConfig::default(),
                    BTreeMap::new(),
                );
                let sized = pair.sized(samples).clone();
                let single = pair.single.clone();
                let at = samples as i64 + offset as i64;
                if stops == 0 {
                    submit(&mut pair, 201, 91, |pair| vec![short_booking(pair, &sized, 0, 100, 0), short_booking(pair, &single, 0, 100, at)]);
                } else {
                    submit(&mut pair, 201, 91, |pair| vec![short_booking(pair, &sized, 0, 100, 0)]);
                    for stop in 0..stops {
                        submit(&mut pair, 202 + stop as u64, 92 + stop as i64, |_| vec![stop_both("tx/s0")]);
                    }
                    submit(&mut pair, 204, 92 + stops as i64, |pair| vec![short_booking(pair, &single, 0, 100, at)]);
                }
                pair.uhd.wait_until(pair.uhd_t0 + ms(140));
                pair.mock.step(pair.t0 + ms(140));
                let mock = pair.mock.finish_in_place();
                let mock_events = pair.mock.events();
                let uhd = pair.uhd.finish_in_place();
                let uhd_events = pair.uhd.events();
                let refused = offset < 15;
                let (mock_refusals, uhd_refusals) = (overlap_refusals(&tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected")), overlap_refusals(&tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected")));
                assert_eq!(late_drops(&tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected"), &mock_events), (0, Vec::new()), "{case}: the Mock is not late");
                assert_eq!(late_drops(&tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected"), &uhd_events), (0, Vec::new()), "{case}: UHD is not late");
                // With a Stop before B the Stop tail decides (S7), so only the agreement is pinned there.
                if stops == 0 {
                    assert_eq!((mock_refusals, uhd_refusals), (usize::from(refused), usize::from(refused)), "{case}: the refusal");
                    let bursts = if refused { 1 } else { 2 };
                    assert_eq!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").len(), bursts, "{case}: the Mock's bursts");
                    assert_eq!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").len(), bursts, "{case}: UHD's bursts");
                } else {
                    assert_eq!(mock_refusals, uhd_refusals, "{case}: the Providers refuse alike");
                    assert_eq!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").len(), manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").len(), "{case}: the Providers play alike");
                }
            }
        }
    }
}

#[test]
fn s3_parity_booking_after_a_device_burst_s_short_tail_follows_d5() {
    // UR-22, RM-15 (S3(b), R1): a 10-sample burst booked at a 40-sample burst's end joins it (S4), so the joined piece holds `[e, e + 2)` and its chain front is `e + 2`. A booking at `e + 1` is refused at receipt on both Providers; one at `e + 2` is on time, with none, one or two Stops between.
    for stops in 0..=2usize {
        for offset in [3i64, 4] {
            let case = format!("long first, {stops} Stop(s), B at the short burst's end + {offset}");
            let mut pair = CancellationPair::new(
                selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
                &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
                &["rx0"],
                FakeConfig::default(),
                BTreeMap::new(),
            );
            let long = pair.sized(40).clone();
            let short = pair.sized(10).clone();
            let single = pair.single.clone();
            let at = 50 + offset;
            submit(&mut pair, 201, 50, |pair| vec![short_booking(pair, &long, 0, 100, 0), short_booking(pair, &short, 0, 100, 40)]);
            if stops == 0 {
                submit(&mut pair, 202, 91, |pair| vec![short_booking(pair, &single, 0, 100, at)]);
            } else {
                for stop in 0..stops {
                    submit(&mut pair, 202 + stop as u64, 91 + stop as i64, |_| vec![stop_both("tx/s0")]);
                }
                submit(&mut pair, 205, 91 + stops as i64, |pair| vec![short_booking(pair, &single, 0, 100, at)]);
            }
            pair.uhd.wait_until(pair.uhd_t0 + ms(140));
            pair.mock.step(pair.t0 + ms(140));
            let mock = pair.mock.finish_in_place();
            let mock_events = pair.mock.events();
            let uhd = pair.uhd.finish_in_place();
            let uhd_events = pair.uhd.events();
            let refused = offset == 3;
            let (mock_refusals, uhd_refusals) = (overlap_refusals(&tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected")), overlap_refusals(&tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected")));
            assert_eq!(late_drops(&tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected"), &mock_events), (0, Vec::new()), "{case}: the Mock is not late");
            assert_eq!(late_drops(&tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected"), &uhd_events), (0, Vec::new()), "{case}: UHD is not late");
            // With a Stop before B the Stop tail decides (S7), so only the agreement is pinned there.
            if stops == 0 {
                assert_eq!((mock_refusals, uhd_refusals), (usize::from(refused), usize::from(refused)), "{case}: the refusal");
                let bursts = if refused { 2 } else { 3 };
                assert_eq!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").len(), bursts, "{case}: the Mock's bursts");
                assert_eq!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").len(), bursts, "{case}: UHD's bursts");
            } else {
                assert_eq!(mock_refusals, uhd_refusals, "{case}: the Providers refuse alike");
                assert_eq!(manifest_rows(&mock, "ezsdr.radio.mock.bursts").len(), manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").len(), "{case}: the Providers play alike");
            }
        }
    }
}

#[test]
fn s5_parity_b_received_before_a_refuses_a() {
    // UR-21, RM-15 (S5): a 40-sample burst at `s` and a 10-sample burst at `s + 40` overlap. The one received second is refused: received in the order B, A, A is refused; received in the order A, B, B joins A (S4).
    for b_first in [true, false] {
        let case = if b_first { "B received first" } else { "A received first" };
        let mut pair = CancellationPair::new(
            selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
            &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
            &["rx0"],
            FakeConfig::default(),
            BTreeMap::new(),
        );
        let long = pair.sized(40).clone();
        let short = pair.sized(10).clone();
        if b_first {
            submit(&mut pair, 201, 91, |pair| vec![short_booking(pair, &short, 0, 100, 40)]);
            submit(&mut pair, 202, 91, |pair| vec![short_booking(pair, &long, 0, 100, 0)]);
        } else {
            submit(&mut pair, 201, 91, |pair| vec![short_booking(pair, &long, 0, 100, 0)]);
            submit(&mut pair, 202, 91, |pair| vec![short_booking(pair, &short, 0, 100, 40)]);
        }
        pair.uhd.wait_until(pair.uhd_t0 + ms(140));
        pair.mock.step(pair.t0 + ms(140));
        let mock = pair.mock.finish_in_place();
        let uhd = pair.uhd.finish_in_place();
        let mock_expected = usize::from(b_first);
        assert_eq!(overlap_refusals(&tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected")), mock_expected, "{case}: the Mock");
        let uhd_expected = usize::from(b_first);
        assert_eq!(overlap_refusals(&tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected")), uhd_expected, "{case}: UHD");
        // The refused booking is the 40-sample one when B came first; the 10-sample burst is kept either way.
        let kept: Vec<u64> = if b_first { vec![10] } else { vec![40, 10] };
        let sizes = |instance: &ProviderInstance, namespace: &str| manifest_rows(instance, namespace).iter().map(|row| row["samples"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(sizes(&mock, "ezsdr.radio.mock.bursts"), kept, "{case}: the Mock's bursts");
        assert_eq!(sizes(&uhd, "ezsdr.radio.uhd.bursts"), kept, "{case}: UHD's bursts");
    }
}

/// One receipt-order case: its name, its bookings as `(samples, offset from s)`, the receipt order (booking indices), and whether each
/// booking is refused, by index.
type Case = (String, Vec<(usize, i64)>, Vec<usize>, Vec<bool>);

/// The receipt-order cases of RM-15 and UR-21 (S1–S5, S4c): each is booked in both receipt orders.
fn receipt_order_cases() -> Vec<Case> {
    // The lengths of a case differ, so the kept lengths name the refused bookings.
    let mut cases: Vec<Case> = Vec::new();
    // Two bookings, `[A, B]`: `ab` and `ba` say whether B refused when A came first, and whether A refused when B came first.
    let mut pair_case = |name: String, bookings: Vec<(usize, i64)>, ab: bool, ba: bool| {
        cases.push((name.clone(), bookings.clone(), vec![0, 1], vec![false, ab]));
        cases.push((name, bookings, vec![1, 0], vec![ba, false]));
    };
    // S1: a one-sample A at `s`, fronting at `s + 19` (its padded end plus the gap, 15); B of two samples at `s + k`. Inside that front (k <= 18) B is
    // refused in either order; `s + 19` is not. B received first, A (earlier) is refused at receipt: a booking before a chain inside the
    // hand-over horizon (RM-15).
    for k in [1i64, 3, 4, 5, 9, 10, 13, 14, 18, 19] {
        pair_case(format!("S1 k={k}"), vec![(1, 0), (2, k)], k <= 18, true);
    }
    // S2: A of 4, 10 or 32 samples at `s`; B of one sample at its end `s + L` or `s + L + 14` is refused; at `s + L + 15` it is accepted.
    for length in [4usize, 10, 32] {
        pair_case(format!("S2 L={length}, B at the end"), vec![(length, 0), (1, length as i64)], true, true);
        pair_case(format!("S2 L={length}, B at the end + 14"), vec![(length, 0), (1, length as i64 + 14)], true, true);
        pair_case(format!("S2 L={length}, B at the end + 15"), vec![(length, 0), (1, length as i64 + 15)], false, true);
    }
    // S3: A of 40 at `s`; B of one sample inside it is refused, whichever comes first.
    for n in [1i64, 20, 39] {
        pair_case(format!("S3 n={n}"), vec![(40, 0), (1, n)], true, true);
    }
    // S4, S5: A of 40 at `s`; B of 10 at `s + 40` joins A when A came first (S4), and is refused when it came first (S5: A's region meets B's).
    // One sample later the gap refuses it in either order, up to `s + 43`; from `s + 44` (the held tail's front, its end plus four) B is accepted.
    pair_case("S4 B joins at s + 40".to_owned(), vec![(40, 0), (10, 40)], false, true);
    pair_case("S4 B at s + 41, the gap".to_owned(), vec![(40, 0), (10, 41)], true, true);
    pair_case("S4 B at s + 43, in the gap".to_owned(), vec![(40, 0), (10, 43)], true, true);
    pair_case("S4 B at s + 44, past the gap".to_owned(), vec![(40, 0), (10, 44)], false, true);
    // S4c: A came first, B joins A (its front is B's end + 4, `s + 54`), so C at `s + 53` is refused and C at `s + 54` is accepted. B came
    // first, A is refused, and B is a closed short head fronting at its end + 15 (`s + 65`): C is refused up to `s + 64`.
    for offset in [53i64, 54, 65] {
        let bookings = vec![(40, 0), (10, 40), (1, offset)];
        cases.push((format!("S4c C at s + {offset}, A first"), bookings.clone(), vec![0, 1, 2], vec![false, false, offset == 53]));
        cases.push((format!("S4c C at s + {offset}, B first"), bookings, vec![1, 0, 2], vec![true, false, offset < 65]));
    }
    cases
}

/// B received first (#79): the earlier-starting booking is refused at receipt when B is inside the hand-over horizon (RM-15).
fn b_first(case: &Case) -> bool {
    case.2[0] == 1
}

/// Runs each case on both Providers in its receipt order and returns one line per case where they disagree with each other or with the
/// expected refusals and plays.
fn receipt_order_mismatches<'a>(cases: impl IntoIterator<Item = &'a Case>) -> Vec<String> {
    let mut mismatches = Vec::new();
    for (case, bookings, order, refused) in cases {
        let mut pair = CancellationPair::new(
            selector(&["0:A:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]),
            &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(0)))],
            &["rx0"],
            FakeConfig::default(),
            BTreeMap::new(),
        );
        for (position, index) in order.iter().enumerate() {
            let (samples, offset) = bookings[*index];
            let waveform = pair.stereo(samples).clone();
            submit(&mut pair, 300 + position as u64, 91, |pair| vec![short_booking(pair, &waveform, 0, 100, offset)]);
        }
        pair.uhd.wait_until(pair.uhd_t0 + ms(140));
        pair.mock.step(pair.t0 + ms(140));
        let mock = pair.mock.finish_in_place();
        let mock_events = pair.mock.events();
        let uhd = pair.uhd.finish_in_place();
        let uhd_events = pair.uhd.events();
        let mut kept: Vec<u64> = bookings.iter().zip(refused.iter()).filter(|(_, refused)| !**refused).map(|((samples, _), _)| *samples as u64).collect();
        kept.sort_unstable();
        let refusals = refused.iter().filter(|refused| **refused).count();
        let sizes = |instance: &ProviderInstance, namespace: &str| {
            let mut sizes: Vec<u64> = manifest_rows(instance, namespace).iter().map(|row| row["samples"].as_u64().unwrap()).collect();
            sizes.sort_unstable();
            sizes
        };
        let (mock_rejected, uhd_rejected) = (tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected"), tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected"));
        let mock_plays = sizes(&mock, "ezsdr.radio.mock.bursts");
        let uhd_plays = sizes(&uhd, "ezsdr.radio.uhd.bursts");
        let late = |rejected: &[serde_json::Value], events: &[ezsdr_kernel::event::Event]| {
            late_drops(rejected, events) == (0, Vec::new()) && events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR)
        };
        let ok = overlap_refusals(&mock_rejected) + handed_refusals(&mock_rejected) == refusals
            && overlap_refusals(&uhd_rejected) + handed_refusals(&uhd_rejected) == refusals
            && overlap_refusals(&mock_rejected) == overlap_refusals(&uhd_rejected)
            && handed_refusals(&mock_rejected) == handed_refusals(&uhd_rejected)
            && mock_plays == kept
            && uhd_plays == kept
            && late(&mock_rejected, &mock_events)
            && late(&uhd_rejected, &uhd_events);
        if !ok {
            mismatches.push(format!(
                "{case} (receipt order {order:?}): refused Mock {} overlap + {} handed, UHD {} overlap + {} handed; played Mock {mock_plays:?}, UHD {uhd_plays:?}; expected refused {refusals}, played {kept:?}",
                overlap_refusals(&mock_rejected),
                handed_refusals(&mock_rejected),
                overlap_refusals(&uhd_rejected),
                handed_refusals(&uhd_rejected)
            ));
        }
    }
    mismatches
}

#[test]
fn s15_parity_booking_rule_both_receipt_orders() {
    // RM-15, UR-21 (S1–S5, S4c) on one two-channel transmit stream, the earlier-starting booking received first: each Provider refuses the
    // same bookings and plays the rest, on time. A booking is `(samples, offset from s)`. The later-starting-first orders are the next test.
    let cases = receipt_order_cases();
    let mismatches = receipt_order_mismatches(cases.iter().filter(|case| !b_first(case)));
    assert!(mismatches.is_empty(), "the Providers disagree:\n{}", mismatches.join("\n"));
}

#[test]
fn s15_parity_b_first_accepted_booking_rule() {
    // #79 (RM-15): the later-starting booking received first; the earlier-starting one is refused at receipt on both Providers, whenever the
    // later one is inside the hand-over horizon.
    let cases = receipt_order_cases();
    let mismatches = receipt_order_mismatches(cases.iter().filter(|case| b_first(case)));
    assert!(mismatches.is_empty(), "the Providers disagree:\n{}", mismatches.join("\n"));
}

/// The first root tick at which transmit stream `stream`'s sample clock is `samples` samples past the sample at `root_tick` (S13's value at `s + 5`).
fn tx_root_after(clocks: &ClockRegistry, stream: usize, root_tick: i64, samples: i64) -> i64 {
    let target = tx_samples_after(clocks, stream, root_tick, samples);
    let domain = target.domain();
    let want = target.ticks_in(domain).unwrap();
    (root_tick..).find(|&root| tx_sample_time(clocks, stream, 0, root).ticks_in(domain).unwrap() >= want).unwrap()
}

#[test]
fn s13_parity_b_refused_at_receipt_and_the_value_answers() {
    // S13 (#79's value case): a one-sample A at `s` (padded front `s + 5`); B of 100 samples at `s + 1` under DropAndFlag, booked before its start (the UHD rig's clock runs ahead of a submitted tick, so `s + 1` itself cannot be pinned); a value at `s + 5` samples is taken on both, and B is the only refusal.
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(2.0e9).unwrap()))];
    let mut pair = CancellationPair::new(selector, &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new());
    let single = pair.single.clone();
    let hundred = pair.sized(100).clone();
    submit(&mut pair, 201, 91, |pair| vec![short_booking(pair, &single, 0, 100, 0), short_booking(pair, &hundred, 0, 100, 1)]);
    let (mock_at, uhd_at) = (tx_root_after(&pair.mock.clocks, 0, pair.t0 + ms(100), 5), tx_root_after(&pair.uhd.clocks, 0, pair.uhd_t0 + ms(100), 5));
    s14_submit(&mut pair, 202, mock_at, uhd_at, s14_value(2.5e9));
    pair.uhd.wait_until(pair.uhd_t0 + ms(140));
    pair.mock.step(pair.t0 + ms(140));
    let (mock, uhd) = (tx_decisions(&pair.mock.events()), tx_decisions(&pair.uhd.events()));
    assert_eq!(mock, uhd, "the Providers answer alike");
    assert_eq!(mock.iter().map(|(kind, _)| kind.as_str()).collect::<Vec<_>>(), ["tx_burst"], "only B is refused; the value at `s + 5` is taken: {mock:?}");
}

#[test]
fn s15_parity_s4b_three_bookings_b_continues_a_and_c_plays_on_time() {
    // S4b (R4-5): A(40) at 20 ms is handed, C(10) is booked early at 100 samples past it, then B(10) joins A at 40 samples, received
    // before the join deadline (15.04 ms). B continues A with no end-of-burst between, and C plays on time on both Providers.
    // The scenario needs the bookings received at 6, 11 and 12 ms: the rig's thread is a participant of the device clock, so the clock stands
    // at each of those instants while the thread pushes (note 51 stage 1b), and a late or refused booking is a failure. The property itself, with exact receipt instants, is
    // also pinned on the frozen rigs: `o1_uhd_t2c_a_booking_joined_at_a_heads_end_…` (UHD) and `o1_mock_t2c_…` (Mock), and the join deadline's
    // equality by `o1_uhd_t2_a_join_is_inclusive_at_its_deadline` and `o1_mock_t2_a_join_is_inclusive_at_its_deadline`.
    let mut pair = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    let long = pair.sized(40).clone();
    let short = pair.sized(10).clone();
    submit(&mut pair, 201, 6, |pair| vec![short_booking(pair, &long, 0, 20, 0)]);
    submit(&mut pair, 202, 11, |pair| vec![short_booking(pair, &short, 0, 20, 100)]);
    submit(&mut pair, 203, 12, |pair| vec![short_booking(pair, &short, 0, 20, 40)]);
    submit(&mut pair, 204, 16, |_| Vec::new());
    pair.uhd.wait_until(pair.uhd_t0 + ms(30));
    pair.mock.step(pair.t0 + ms(30));
    let mock = pair.mock.finish_in_place();
    let mock_events = pair.mock.events();
    let uhd = pair.uhd.finish_in_place();
    let uhd_events = pair.uhd.events();
    let uhd_sends = tx_send_calls(&pair.uhd.device, 0);
    let late = |events: &[Event]| {
        events.iter().any(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR || (event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED && event.payload["kind"] == "tx_burst"))
    };
    assert!(!late(&uhd_events), "the UHD (its thread a participant of the device clock) receives and plays everything on time: {uhd_events:?}");
    assert!(!late(&mock_events), "the Mock (stepped by the test) is on time: {mock_events:?}");
    assert_eq!(overlap_refusals(&tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected")), 0, "the Mock refuses nothing");
    assert_eq!(overlap_refusals(&tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected")), 0, "UHD refuses nothing");
    let sizes = |instance: &ProviderInstance, namespace: &str| {
        let mut sizes: Vec<u64> = manifest_rows(instance, namespace).iter().map(|row| row["samples"].as_u64().unwrap()).collect();
        sizes.sort_unstable();
        sizes
    };
    assert_eq!(sizes(&mock, "ezsdr.radio.mock.bursts"), [10, 10, 40], "the Mock's bursts");
    assert_eq!(sizes(&uhd, "ezsdr.radio.uhd.bursts"), [10, 10, 40], "UHD's bursts");
    assert_eq!(uhd_sends.iter().filter(|call| call.contains("sob=true")).count(), 2, "A and B are one device burst, C another: {uhd_sends:?}");
}

/// Submits a switch to each of `waves`, in this order and at one receipt, once the UHD's repeat is observed started (`o1_wait_playing`: a
/// switch received before the owner issued the repeat's first send is refused, UR-38, KL-41). The Mock receives them at 24 ms with `at` at
/// 26 ms (it is stepped by the test); the UHD from the observed start, with `at` there too.
fn s15_switch(pair: &mut CancellationPair, token: u64, waves: &[&ezsdr_kernel::manifest::InputRef]) {
    let rel = o1_wait_playing(pair, 7);
    for wave in waves {
        let mock = o1_asap(pair, wave, 26, true, true).0;
        o1_mock_at(pair, 24, mock);
    }
    let uhd: Vec<Action> = waves.iter().map(|wave| o1_asap(pair, wave, rel, true, true).1).collect();
    o1_uhd_at(pair, token, rel, uhd);
}

/// A Provider's `switches` rows as (predecessor, old period, new period, outcome). The action id is left out: UHD's barrier takes
/// action ids the Mock never sees, so the two Providers number the same switch differently.
fn switch_rows(instance: &ProviderInstance, namespace: &str) -> Vec<(u64, i64, i64, String)> {
    manifest_rows(instance, namespace)
        .iter()
        .map(|row| (row["predecessor"].as_u64().unwrap(), row["old_period"].as_i64().unwrap(), row["new_period"].as_i64().unwrap(), row["outcome"].as_str().unwrap().to_owned()))
        .collect()
}

#[test]
fn s15_parity_switch_to_a_new_length() {
    // S8, S9 (RM-37): a 1 000-sample repeat from 20 ms, switched at 26 ms to a 500-sample waveform: both Providers record one applied
    // switch from the repeat's period to the new one.
    let mut pair = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    let long = pair.sized(1_000).clone();
    let short = pair.sized(500).clone();
    submit(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &long, 20, true, false)]);
    s15_switch(&mut pair, 202, &[&short]);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(60));
    pair.mock.step(pair.t0 + ms(60));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let (mock_rows, uhd_rows) = (switch_rows(&mock, "ezsdr.radio.mock.switches"), switch_rows(&uhd, "ezsdr.radio.uhd.switches"));
    assert_eq!(mock_rows, uhd_rows, "the Providers record alike");
    assert_eq!(mock_rows, [(1, 1_000, 500, "applied".to_owned())], "{mock_rows:?}");
}

/// A pair on one transmit stream (as the S15 tests), for the refusals of a time that does not fit the clock.
fn s16_pair() -> CancellationPair {
    CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    )
}

/// The Action ids the next pushes get on each Provider (mock, UHD): a queue numbers its Actions in the order its Provider takes them, so
/// the Providers number the same Action differently once one has had a barrier. Read while both queues are empty.
fn next_ids(pair: &CancellationPair) -> (u64, u64) {
    let next = |queue: &Queue| queue.given.load(Ordering::SeqCst) + queue.queued() as u64 + 1;
    (next(&pair.mock.actions), next(&pair.uhd.actions))
}

/// What each `tx_burst` refusal says, without its Provider's rule prefix, once its Action id and rule are as `expected` (id, rule): the
/// Providers answer alike when these are equal.
fn tx_burst_refusals(events: &[Event], expected: &[(u64, &str)]) -> Vec<String> {
    let refused: Vec<(u64, String, String)> = events
        .iter()
        .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED && event.payload["kind"] == "tx_burst")
        .map(|event| {
            let (rule, reason) = event.payload["reason"].as_str().unwrap().split_once(": ").unwrap();
            (event.payload["action"].as_u64().expect("a refusal at receipt names its Action"), rule.to_owned(), reason.to_owned())
        })
        .collect();
    assert_eq!(refused.iter().map(|(id, rule, _)| (*id, rule.as_str())).collect::<Vec<_>>(), expected, "the Action ids and rules of the refusals: {refused:?}");
    refused.into_iter().map(|(_, _, reason)| reason).collect()
}

#[test]
fn s16_parity_a_burst_time_that_does_not_fit_the_clock_is_refused_on_both_and_the_next_booking_is_served() {
    // RM-22, MR-16, UR-21 (#95): a burst at 2^62 samples (its instant passes i64::MAX) and a target whose lead overflows (i64::MIN) are
    // refused at receipt with their ids on both Providers, which go on; a burst received after them is booked and played on both.
    let mut pair = s16_pair();
    let hundred = pair.sized(100).clone();
    let at = |ticks: i64| {
        let at = |clocks: &ClockRegistry| TimePoint::new(tx_sample_time(clocks, 0, 0, 0).domain(), ticks);
        (
            tx_burst_action_with("tx/s0", &hundred, at(&pair.mock.clocks), ezsdr_kernel::stream::LatePolicy::DropAndFlag),
            tx_burst_action_with("tx/s0", &hundred, at(&pair.uhd.clocks), ezsdr_kernel::stream::LatePolicy::DropAndFlag),
        )
    };
    let (far, early) = (at(1 << 62), at(i64::MIN));
    let (mock_id, uhd_id) = next_ids(&pair);
    submit(&mut pair, 201, 6, |_| vec![far, early]);
    // SendAsapAndFlag: a host that is late moves the start, it never drops the burst.
    submit(&mut pair, 202, 12, |pair| vec![o1_asap(pair, &hundred, 60, false, false)]);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(100));
    pair.mock.step(pair.t0 + ms(100));
    let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
    // The lead of a target at i64::MIN overflows in the late policy: the Mock names MR-17 for it, the UHD UR-21, with one error text.
    let mock_refused = tx_burst_refusals(&mock_events, &[(mock_id, "MR-16"), (mock_id + 1, "MR-17")]);
    let uhd_refused = tx_burst_refusals(&uhd_events, &[(uhd_id, "UR-21"), (uhd_id + 1, "UR-21")]);
    assert_eq!(mock_refused, uhd_refused, "the Providers answer alike");
    assert_eq!(mock_refused[0], "the burst time overflows the transmit clock");
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let samples = |instance: &ProviderInstance, namespace: &str| manifest_rows(instance, namespace).iter().map(|row| row["samples"].as_u64().unwrap()).collect::<Vec<_>>();
    assert_eq!(samples(&mock, "ezsdr.radio.mock.bursts"), [100], "the Mock served the burst after the refusals");
    assert_eq!(samples(&uhd, "ezsdr.radio.uhd.bursts"), [100], "UHD served the burst after the refusals");
}

#[test]
fn s16_parity_a_switch_at_the_end_of_the_range_is_refused_on_both_and_the_next_one_is_taken() {
    // RM-37, MR-16, UR-21 (#94): a switch at i64::MAX has no boundary: refused at receipt with its id on both Providers, which make no
    // `switches` row for it and keep the repeat; a switch received after it is taken and applied on both.
    let mut pair = s16_pair();
    let long = pair.sized(1_000).clone();
    let short = pair.sized(500).clone();
    submit(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &long, 20, true, false)]);
    let rel = o1_wait_playing(&mut pair, 7);
    let (mut mock, mut uhd) = (o1_asap(&pair, &short, 26, true, true).0, o1_asap(&pair, &short, rel, true, true).1);
    for action in [&mut mock, &mut uhd] {
        if let Action::TxBurst { at, .. } = action {
            *at = ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(at.time_point.domain(), i64::MAX));
        }
    }
    let (mock_id, uhd_id) = next_ids(&pair);
    o1_mock_at(&mut pair, 24, mock);
    o1_uhd_at(&mut pair, 202, rel, [uhd]);
    s15_switch(&mut pair, 203, &[&short]);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(60));
    pair.mock.step(pair.t0 + ms(60));
    let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
    let (mock_refused, uhd_refused) = (tx_burst_refusals(&mock_events, &[(mock_id, "MR-16")]), tx_burst_refusals(&uhd_events, &[(uhd_id, "UR-21")]));
    assert_eq!(mock_refused, uhd_refused, "the Providers answer alike");
    assert_eq!(mock_refused, ["the burst time overflows the transmit clock"], "only the switch at i64::MAX is refused");
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let (mock_rows, uhd_rows) = (switch_rows(&mock, "ezsdr.radio.mock.switches"), switch_rows(&uhd, "ezsdr.radio.uhd.switches"));
    assert_eq!(mock_rows, uhd_rows, "the Providers record alike");
    assert_eq!(mock_rows, [(1, 1_000, 500, "applied".to_owned())], "the second switch is the only row: {mock_rows:?}");
}

#[test]
fn s15_parity_second_pending_switch_is_refused() {
    // S10 (RM-37): a second switch while the first is pending is refused with its id on both Providers, and the first still applies.
    let mut pair = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    let long = pair.sized(1_000).clone();
    let short = pair.sized(500).clone();
    submit(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &long, 20, true, false)]);
    s15_switch(&mut pair, 202, &[&short, &long]);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(60));
    pair.mock.step(pair.t0 + ms(60));
    let (mock, uhd) = (tx_decisions(&pair.mock.events()), tx_decisions(&pair.uhd.events()));
    let kinds = |decisions: &[(String, u64)]| decisions.iter().map(|(kind, _)| kind.clone()).collect::<Vec<_>>();
    assert_eq!(kinds(&mock), ["tx_burst"], "only the second switch is refused: {mock:?}");
    assert_eq!(kinds(&uhd), ["tx_burst"], "only the second switch is refused: {uhd:?}");
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let (mock_rows, uhd_rows) = (switch_rows(&mock, "ezsdr.radio.mock.switches"), switch_rows(&uhd, "ezsdr.radio.uhd.switches"));
    assert_eq!(mock_rows, uhd_rows, "the Providers record alike");
    assert_eq!(mock_rows, [(1, 1_000, 500, "applied".to_owned())], "the first switch still applies: {mock_rows:?}");
}

#[test]
fn s15_parity_switch_mark_under_another_late_policy_is_refused_at_receipt() {
    // RM-13, X1: the switch mark on a repeat whose late policy is not SendAsapAndFlag is refused at receipt on both Providers, with its
    // id, as a rejected action and no `TIME_ERROR`; no `switches` row is made and the repeat playing plays on.
    let mut pair = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    let long = pair.sized(1_000).clone();
    let short = pair.sized(500).clone();
    let dropping = |(mock, uhd): (Action, Action)| {
        let policy = |mut action: Action| {
            if let Action::TxBurst { late_policy, .. } = &mut action {
                *late_policy = ezsdr_kernel::stream::LatePolicy::DropAndFlag;
            }
            action
        };
        (policy(mock), policy(uhd))
    };
    submit(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &long, 20, true, false)]);
    let rel = o1_wait_playing(&mut pair, 7);
    let (mock_switch, _) = dropping(o1_asap(&pair, &short, 26, true, true));
    let (_, uhd_switch) = dropping(o1_asap(&pair, &short, rel, true, true));
    o1_mock_at(&mut pair, 24, mock_switch);
    o1_uhd_at(&mut pair, 202, rel, [uhd_switch]);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(60));
    pair.mock.step(pair.t0 + ms(60));
    let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
    let (mock, uhd) = (tx_decisions(&mock_events), tx_decisions(&uhd_events));
    assert_eq!(mock.iter().map(|(kind, _)| kind.as_str()).collect::<Vec<_>>(), ["tx_burst"], "the marked repeat is refused: {mock:?}");
    assert_eq!(uhd.iter().map(|(kind, _)| kind.as_str()).collect::<Vec<_>>(), ["tx_burst"], "the marked repeat is refused: {uhd:?}");
    // The refused switch reports no TIME_ERROR. The UHD's repeat may be late and report its own (send_asap, naming the repeat's target, which
    // is not the switch's: a TIME_ERROR names no action); the stepped Mock has none.
    assert!(mock_events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "a refusal at receipt reports no TIME_ERROR: {mock_events:?}");
    let repeat_at = tx_samples_after(&pair.uhd.clocks, 0, pair.uhd_t0 + ms(20), 0);
    let repeat_ticks = repeat_at.ticks_in(repeat_at.domain()).unwrap();
    assert!(
        uhd_events
            .iter()
            .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR)
            .all(|event| event.payload["outcome"] == "send_asap" && event.payload["target"]["ticks"].as_i64() == Some(repeat_ticks)),
        "a refusal at receipt reports no TIME_ERROR for the switch: {uhd_events:?}"
    );
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    assert_eq!(switch_rows(&mock, "ezsdr.radio.mock.switches"), []);
    assert_eq!(switch_rows(&uhd, "ezsdr.radio.uhd.switches"), []);
}

#[test]
fn s15_parity_switch_starts_on_the_old_repeats_end() {
    // S8 (RM-37, D57): a 1 000-sample repeat switched at 26 ms to a 500-sample waveform of other samples. Both Providers start the new
    // burst where the old one ends. On UHD the device sends the old samples up to that boundary and the new ones from it.
    let mut pair = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    let long = pair.sized(1_000).clone();
    let tone = pair.tone.clone();
    submit(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &long, 20, true, false)]);
    s15_switch(&mut pair, 202, &[&tone]);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(60));
    pair.mock.step(pair.t0 + ms(60));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    // The old repeat's burst, then the switched one: (start, samples) on each Provider's own sample grid.
    let bursts = |instance: &ProviderInstance, namespace: &str| {
        let rows = manifest_rows(instance, namespace);
        assert_eq!(rows.len(), 2, "{namespace}: the old repeat and the switched burst: {rows:?}");
        rows.iter().map(|row| (row["target"]["ticks"].as_i64().unwrap(), row["samples"].as_i64().unwrap())).collect::<Vec<_>>()
    };
    let (mock_bursts, uhd_bursts) = (bursts(&mock, "ezsdr.radio.mock.bursts"), bursts(&uhd, "ezsdr.radio.uhd.bursts"));
    // Each Provider's boundary is its own (RM-37), so the two may end the old repeat at different samples.
    for (case, bursts) in [("Mock", &mock_bursts), ("UHD", &uhd_bursts)] {
        let ((old_start, old_samples), (new_start, _)) = (bursts[0], bursts[1]);
        assert_eq!(new_start, old_start + old_samples, "{case}: the switched burst starts where the old repeat ends: {bursts:?}");
    }
    // UHD's device samples at the boundary: the old repeat's last sample, then the first of the new waveform.
    let boundary = uhd_bursts[1].0;
    assert_eq!(pair.uhd.device.transmitted(tx_device_tick(&pair.uhd.clocks, 0, boundary - 1), 2), vec![Some([8192, 0]), Some([24576, -8192])], "{:?}", pair.uhd.device.calls());
}

#[test]
fn s15_parity_provider_stop_cancels_a_pending_switch() {
    // S11, D58 (RM-37, UR-26, UR-38): a switch received at 22 ms is still pending when Provider::stop ends the Run at 23 ms, before its
    // boundary. Both Providers cancel it, and the new waveform is never sent: the old repeat is the only burst. The Mock is stepped, so
    // its half always runs. The UHD receives the switch from the repeat's observed start with `at` a second later, so its boundary is a
    // second past the Stop. A Stop whose bound (RM-16: the first
    // sample at or after the Stop's `at` plus the 10 ms in-flight window, plus five, which is what `Provider::stop` books and the oracle's
    // `stop_bound` computes) lies before the boundary cancels the switch; one whose bound lies after it applies the switch (correctly).
    // The rig's thread is a participant of the device clock, so the clock stands while it works (note 51 stage 1b) and the boundary is more than 1 ms past that
    // bound, the Stop's `at` read from the `stop` row of the Manifest's timing section: the test asserts it. The frozen rigs also own the case:
    // `ur_23_provider_stop_and_loss_cancel_the_pending_switch` (UHD, tx.rs) and `mr_25_s11_loss_and_provider_stop_cancel_pending_switch`
    // (Mock, mock_radio.rs).
    let mut pair = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    let long = pair.sized(1_000).clone();
    let tone = pair.tone.clone();
    submit(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &long, 20, true, false)]);
    let rel = o1_wait_playing(&mut pair, 7);
    let (mock_switch, _) = o1_asap(&pair, &tone, 26, true, true);
    let (_, uhd_switch) = o1_asap(&pair, &tone, rel + 1_000, true, true);
    o1_mock_at(&mut pair, 22, mock_switch);
    o1_uhd_at(&mut pair, 202, rel, [uhd_switch]);
    pair.mock.step(pair.t0 + ms(23));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let check = |case: &str, instance: &ProviderInstance, namespace: &str| {
        let outcomes: Vec<String> = switch_rows(instance, &format!("{namespace}.switches")).into_iter().map(|row| row.3).collect();
        assert_eq!(outcomes, ["cancelled"], "{case}: the switch is cancelled");
        assert_eq!(manifest_rows(instance, &format!("{namespace}.bursts")).len(), 1, "{case}: the old repeat is the only burst");
    };
    check("Mock", &mock, "ezsdr.radio.mock");
    let boundary = manifest_rows(&uhd, "ezsdr.radio.uhd.switches").first().map(|row| tx_device_tick(&pair.uhd.clocks, 0, row["boundary"].as_i64().unwrap()));
    if let Some(boundary) = boundary {
        let stop_at = manifest_rows(&uhd, "ezsdr.radio.uhd.timing").into_iter().find(|row| row["what"] == "stop").expect("the stop row")["at"].as_i64().unwrap();
        let params = o1_params(&pair.uhd.clocks);
        let bound = params.clock.instant(params.stop_bound(stop_at).1);
        assert!(boundary > bound + ms(1), "the Stop's bound {bound} is more than 1 ms before the switch's boundary {boundary}");
    }
    check("UHD", &uhd, "ezsdr.radio.uhd");
    let origin = manifest_rows(&uhd, "ezsdr.radio.uhd.bursts")[0]["target"]["ticks"].as_i64().unwrap();
    assert!(!pair.uhd.device.transmitted(tx_device_tick(&pair.uhd.clocks, 0, origin), 30_000).contains(&Some([24576, -8192])), "{:?}", pair.uhd.device.calls());
}

// ---------------------------------------------------------------- transmit values on an empty stream (S14)

#[test]
fn s15_parity_untimed_booking_after_stop() {
    // RM-15, RM-16 (sequence 1): an untimed repeat after a Stop starts past the Stop region, on both Providers, with no TIME_ERROR. The
    // second repeat is booked inside the region, so the placement, not the lead, moves it. This test's threads set when each repeat is
    // received, so it compares only what that timing cannot move: the Stop region's length on UHD (from the record the Provider keeps)
    // and that no repeat starts before its region's end. The exact start is pinned by manual-clock tests: for a repeat received inside
    // the region, by `ur_21_an_untimed_repeat_after_a_stop_starts_at_the_bound_or_its_ordinary_start` (UHD, control.rs) and
    // `mr_16_untimed_repeat_after_stop_starts_at_the_stop_region_end` (Mock, mock_radio.rs); for one received after it, by the UHD test
    // above and the pure `place_untimed` and `prune` tests in crates/ezsdr-radio/tests/staging.rs, which the Mock's placement calls.
    let mut pair = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    let long = pair.sized(1_000).clone();
    submit_untimed(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &long, 6, true, false)]);
    submit(&mut pair, 202, 20, |_| vec![stop_both("tx/s0")]);
    submit_untimed(&mut pair, 203, 21, |pair| vec![o1_asap(pair, &long, 21, true, false)]);
    pair.uhd.wait_until(pair.uhd_t0 + ms(60));
    pair.mock.step(pair.t0 + ms(60));
    let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
    assert!(mock_events.iter().chain(&uhd_events).all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "an untimed repeat has no TIME_ERROR");
    let stop = |clocks: &ClockRegistry, root: i64| {
        let at = tx_sample_time(clocks, 0, 0, root);
        at.ticks_in(at.domain()).unwrap()
    };
    let mock_stop = stop(&pair.mock.clocks, pair.t0 + ms(20));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    // The UHD's Stop as its Provider applied it (`tx_stop_applied`, #83): the sample it was applied at and the sample its bookings end at.
    let applied: Vec<_> = manifest_rows(&uhd, "ezsdr.radio.uhd.timing").into_iter().filter(|row| row["what"] == "tx_stop_applied").collect();
    assert_eq!(applied.len(), 1, "one transmit Stop is applied: {applied:?}");
    let uhd_at = stop(&pair.uhd.clocks, applied[0]["at"].as_i64().unwrap());
    let uhd_end = stop(&pair.uhd.clocks, applied[0]["bound"].as_i64().unwrap());
    // The repeat after the Stop, in samples after the Stop's sample on each Provider.
    let after = |instance: &ProviderInstance, namespace: &str, stop: i64| {
        let rows = manifest_rows(instance, namespace);
        assert_eq!(rows.len(), 2, "{namespace}: the repeat and the one after the Stop: {rows:?}");
        assert!(rows[1]["late_by"].is_null(), "{namespace}: an untimed repeat reports no lateness: {rows:?}");
        rows[1]["target"]["ticks"].as_i64().unwrap() - stop
    };
    let (mock_gap, uhd_gap) = (after(&mock, "ezsdr.radio.mock.bursts", mock_stop), after(&uhd, "ezsdr.radio.uhd.bursts", uhd_end));
    // The Stop region is 10 ms (KL-13, KL-15) and five samples (RM-16) past the Stop's sample, to one sample of rounding onto the grid.
    // The UHD's region comes from its record, so a record that is not 10 ms fails here. The Mock's region is exact on its own
    // deterministic step: its bound is 10 005 samples past the Stop's sample.
    assert!((10_005..=10_006).contains(&(uhd_end - uhd_at)), "UHD: the Stop region is {} samples past the Stop, not 10 ms", uhd_end - uhd_at);
    assert!(uhd_gap >= 0, "UHD: the repeat starts {uhd_gap} samples before the Stop region's end");
    assert!((10_005..=10_006).contains(&mock_gap), "Mock: the repeat starts {mock_gap} samples after the Stop, not at the region's end (10 005 samples)");
}

#[test]
fn s15_parity_untimed_queue_behind_a_booking() {
    // RM-15 (sequence 3): a timed burst B of 10 samples at s = 30 ms, then an untimed burst of 10 samples at s + 3, booked in that order.
    // The untimed one queues behind B's front (s + 25) on both Providers, with no refusal and no TIME_ERROR. B is SendAsapAndFlag (a late
    // host moves it, never drops it), so the comparison is made from B's observed start: the Mock's untimed burst starts exactly at B's front,
    // s + max(10, 4) + 15 (it is stepped by the test); the UHD's no earlier than that front (a late receipt can only move it later, RM-15:
    // the first free sample at or after the ordinary bound). The UHD's exact start, with receipt instants fixed, is pinned by
    // `o1_uhd_t5_a_late_send_asap_and_an_untimed_booking_are_placed_exactly` and `o1_mock_t5_…` (untimed rows (d) and (e)).
    let mut pair = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    let ten = pair.sized(10).clone();
    submit(&mut pair, 201, 17, |pair| vec![o1_asap(pair, &ten, 30, false, false)]);
    submit_untimed(&mut pair, 202, 17, |pair| vec![short_booking(pair, &ten, 0, 30, 3)]);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(60));
    pair.mock.step(pair.t0 + ms(60));
    let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
    assert!(tx_decisions(&mock_events).is_empty() && tx_decisions(&uhd_events).is_empty(), "both bursts are accepted: {mock_events:?}");
    // A late B reports its own TIME_ERROR (send_asap), which names B by its target (a TIME_ERROR names no action, RM-22);
    // the untimed burst never has one.
    assert!(mock_events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "the Mock is stepped by the test: no TIME_ERROR");
    let b_at = tx_samples_after(&pair.uhd.clocks, 0, pair.uhd_t0 + ms(30), 0);
    let b_ticks = b_at.ticks_in(b_at.domain()).unwrap();
    assert!(
        uhd_events
            .iter()
            .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR)
            .all(|event| event.payload["outcome"] == "send_asap" && event.payload["target"]["ticks"].as_i64() == Some(b_ticks)),
        "only B may be late: {uhd_events:?}"
    );
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let gap = |instance: &ProviderInstance, namespace: &str| {
        let mut starts: Vec<i64> = manifest_rows(instance, namespace).iter().map(|row| row["target"]["ticks"].as_i64().unwrap()).collect();
        starts.sort_unstable();
        assert_eq!(starts.len(), 2, "{namespace}: B and the untimed burst: {starts:?}");
        starts[1] - starts[0]
    };
    let (mock_gap, uhd_gap) = (gap(&mock, "ezsdr.radio.mock.bursts"), gap(&uhd, "ezsdr.radio.uhd.bursts"));
    assert_eq!(mock_gap, 25, "the Mock's untimed burst starts at B's front, s + max(10, 4) + 15");
    assert!(uhd_gap >= 25, "the UHD's untimed burst starts no earlier than B's front: {uhd_gap}");
}

/// What each Provider refused among transmit values and bursts: the kind and the Action id, in order (RM-22). The samples are not compared.
fn tx_decisions(events: &[Event]) -> Vec<(String, u64)> {
    events
        .iter()
        .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED && matches!(event.payload["kind"].as_str(), Some("update_parameter" | "tx_burst")))
        .map(|event| (event.payload["kind"].as_str().unwrap().to_owned(), event.payload["action"].as_u64().unwrap()))
        .collect()
}

/// A burst of 40 samples on transmit stream 0, booked at `relative` ms from T0 on each Provider; repeated when `repeat`.
fn s14_burst(pair: &CancellationPair, relative: i64, repeat: bool) -> (Action, Action) {
    let action = |at: TimePoint| Action::TxBurst {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: "tx/s0".to_owned() },
        waveform: pair.sized(40).clone().into(),
        repeat,
        at: ezsdr_kernel::time::AbsoluteDeadline::new(at),
        requested_at: None,
        late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
        metadata: BTreeMap::new(),
    };
    (action(tx_sample_time(&pair.mock.clocks, 0, 0, pair.t0 + ms(relative))), action(tx_sample_time(&pair.uhd.clocks, 0, 0, pair.uhd_t0 + ms(relative))))
}

/// The transmit frequency, set on the radio as a value (RM-27: `cold`).
fn s14_value(frequency: f64) -> (Action, Action) {
    let action = || Action::UpdateParameter {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: String::new() },
        key: key("radio.tx.c0.frequency_hz"),
        value: Value::num(frequency).unwrap(),
        class: ezsdr_kernel::module_api::UpdateClass::Cold,
        at: None,
    };
    (action(), action())
}

/// Queues `actions` at the given root ticks on each Provider, then waits until each has judged them.
fn s14_submit(pair: &mut CancellationPair, token: u64, mock_tick: i64, uhd_tick: i64, actions: (Action, Action)) {
    pair.mock.step(mock_tick);
    pair.uhd.wait_until(uhd_tick);
    pair.mock.push(actions.0);
    pair.uhd.push(actions.1);
    pair.mock_barrier(token);
    pair.mock.step(mock_tick);
    pair.uhd_barrier(token);
}

fn s14_at(pair: &mut CancellationPair, token: u64, relative: i64, actions: (Action, Action)) {
    let (mock_tick, uhd_tick) = (pair.t0 + ms(relative), pair.uhd_t0 + ms(relative));
    s14_submit(pair, token, mock_tick, uhd_tick, actions);
}

/// S14 (R2–R4): transmit values on an empty stream decide alike on both Providers, by the kind of each refusal and its Action id.
/// The bursts are 40 samples and each is booked at least the in-flight window after the one before (§5, P-6). The samples are not compared.
/// S5's sample-exact boundary is not here: a receipt on the UHD rig is the first uhd-control poll after the submitted tick (1 ms later, `POLL`), longer than a
/// 40-sample burst, so the boundary is pinned per Provider (`ur_23_a_value_at_the_exclusive_end_of_a_burst_is_accepted`, `mr_16_a_transmit_value_at_the_exclusive_end_is_accepted`).
#[test]
fn s14_transmit_values_on_an_empty_stream_decide_the_same_on_both_providers() {
    let selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(2.0e9).unwrap()))];
    let new_pair = || CancellationPair::new(selector.clone(), &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new());
    let decided = |pair: &mut CancellationPair| {
        pair.mock.step(pair.t0 + ms(200));
        pair.uhd.wait_until(pair.uhd_t0 + ms(200));
        (tx_decisions(&pair.mock.events()), tx_decisions(&pair.uhd.events()))
    };

    // S2 and S1: A is booked for 100 ms; a value before it starts is refused; one after its end is accepted, and so is B.
    let mut pair = new_pair();
    let a = s14_burst(&pair, 100, false);
    s14_at(&mut pair, 1, 20, a);
    s14_at(&mut pair, 2, 50, s14_value(2.5e9));
    s14_at(&mut pair, 3, 101, s14_value(2.6e9));
    let b = s14_burst(&pair, 120, false);
    s14_at(&mut pair, 4, 110, b);
    let (mock, uhd) = decided(&mut pair);
    assert_eq!(mock, uhd, "S1, S2: the Providers refuse the same");
    assert_eq!(mock.iter().map(|(kind, _)| kind.as_str()).collect::<Vec<_>>(), ["update_parameter"], "only the value before A's start is refused: {mock:?}");

    // S4: two values before a burst are both taken, and the burst is booked after them; a value before its start is refused.
    let mut pair = new_pair();
    s14_at(&mut pair, 1, 20, s14_value(2.5e9));
    s14_at(&mut pair, 2, 30, s14_value(2.55e9));
    let a = s14_burst(&pair, 100, false);
    s14_at(&mut pair, 3, 40, a);
    s14_at(&mut pair, 4, 60, s14_value(2.7e9));
    let (mock, uhd) = decided(&mut pair);
    assert_eq!(mock, uhd, "S4: the Providers refuse the same");
    assert_eq!(mock.iter().map(|(kind, _)| kind.as_str()).collect::<Vec<_>>(), ["update_parameter"], "the value after the booking is refused, and the two before it are taken: {mock:?}");

    // S3: a repeat plays, so a value is refused; after a Stop it is refused until the in-flight window ends, and taken after it.
    let mut pair = new_pair();
    let repeat = s14_burst(&pair, 20, true);
    s14_at(&mut pair, 1, 20, repeat);
    s14_at(&mut pair, 2, 50, s14_value(2.5e9));
    s14_at(&mut pair, 3, 60, stop_both("tx/s0"));
    s14_at(&mut pair, 4, 65, s14_value(2.6e9));
    s14_at(&mut pair, 5, 71, s14_value(2.7e9));
    let (mock, uhd) = decided(&mut pair);
    assert_eq!(mock, uhd, "S3: the Providers refuse the same");
    assert_eq!(mock.iter().map(|(kind, _)| kind.as_str()).collect::<Vec<_>>(), ["update_parameter", "update_parameter"], "the value while the repeat plays and the one inside the window: {mock:?}");
}

// ---------------------------------------------------------------- O1c: the spec oracle on both Providers, under any scheduling
//
// The paired rig's UHD owner runs on a thread against a manual clock and the rig's thread is a participant of it, so the SCENARIO is established independently of scheduling and only
// what no scheduling can move is asserted: bookings are SendAsapAndFlag (the poll phase of uhd-control, up to 1 ms, moves a start, which the records report, it never drops
// it), and a Stop or a switch is received only after the device is observed to have started the burst (`o1_wait_playing`: the wait's length
// changes when the Stop is received, never what is asserted). The Mock is stepped by the test and keeps its planned instants. The waveform's
// identity and phase against the burst's OBSERVED start (its record's `target`), the samples the device played against what the record
// counts, a Stop's cut against the Stop the Provider says it applied (`tx_stop_applied`), and a switch's new waveform against the boundary
// the row records. The Mock's side is deterministic (stepped by the test), so its records are compared with the oracle exactly. Receipt
// instants, admission, placement and lateness, and the switch row's outcome, are the frozen rigs' (`o1_uhd_*` in `tx.rs`, `o1_mock_*` in
// `mock_channel.rs`); this file asserts no cross-Provider switch row. Observation limit: `transmitted` is channel 0, and the Mock has no
// sample view in this rig.

fn o1_pair(ramps: &[(u8, usize)]) -> CancellationPair {
    CancellationPair::new_with(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
        ramps,
    )
}

/// The oracle's parameters for a Provider's transmit clock: window 10 ms, device lead 2 ms, allowance 3 ms (profile values, 1 MS/s on a 200 MHz root).
fn o1_params(clocks: &ClockRegistry) -> oracle::Params {
    let record = clocks
        .sample_clock_records()
        .into_iter()
        .filter(|record| record.stream().is_some_and(|s| s.path() == "radio/tx/s0"))
        .min_by_key(|record| record.origin.ticks_in(record.root).unwrap())
        .unwrap();
    assert_eq!(record.root_ticks_per_tick.den(), 1);
    oracle::Params {
        clock: oracle::Clock { origin: record.origin.ticks_in(record.root).unwrap(), n: record.root_ticks_per_tick.num() as i64 },
        root_hz: ROOT_HZ,
        window: ms(10),
        lead: ms(2),
        allowance: ms(3),
    }
}

/// The UHD device's samples `[from, to)` on channel 0.
fn o1_uhd_samples(pair: &CancellationPair, from: i64, to: i64) -> Vec<Option<[f32; 2]>> {
    // The device holds sc16 codes; the oracle's values are their cf32 view.
    pair.uhd.device.transmitted(tx_device_tick(&pair.uhd.clocks, 0, from), (to - from) as usize).into_iter().map(|sample| sample.map(ezsdr_radio_uhd::cf32_from_iq)).collect()
}

/// Checks the oracle's `slots` against the UHD device over `[from, to)`; the cut found, if the slots allow one.
fn o1_check_uhd(pair: &CancellationPair, slots: &oracle::Slots, from: i64, to: i64) -> Option<i64> {
    let seen = o1_uhd_samples(pair, from, to);
    slots.check(from, to, &|k| seen[(k - from) as usize]).unwrap_or_else(|error| panic!("{error}: {:?}", pair.uhd.device.calls()))
}

fn o1_records(instance: &ProviderInstance, namespace: &str) -> Vec<(i64, i64, i64, String)> {
    manifest_rows(instance, namespace)
        .iter()
        .map(|row| (row["target"]["ticks"].as_i64().unwrap(), row["samples"].as_i64().unwrap(), row["wraps"].as_i64().unwrap(), row["end"].as_str().unwrap().to_owned()))
        .collect()
}

/// A transmit burst on stream 0 for both Providers at `relative` ms from T0 under SendAsapAndFlag (the poll phase of uhd-control moves its start, which its
/// record reports; it is never dropped), repeating when `repeat`, as a switch when `switch`.
fn o1_asap(pair: &CancellationPair, wave: &ezsdr_kernel::manifest::InputRef, relative: i64, repeat: bool, switch: bool) -> (Action, Action) {
    let action = |clocks: &ClockRegistry, root: i64| Action::TxBurst {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: "tx/s0".to_owned() },
        waveform: wave.clone().into(),
        repeat,
        at: ezsdr_kernel::time::AbsoluteDeadline::new(tx_samples_after(clocks, 0, root + ms(relative), 0)),
        requested_at: None,
        late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
        metadata: if switch { BTreeMap::from([(key("radio.tx.start"), Value::Scalar(Scalar::from("switch")))]) } else { BTreeMap::new() },
    };
    (action(&pair.mock.clocks, pair.t0), action(&pair.uhd.clocks, pair.uhd_t0))
}

/// The Mock receives `action` at `relative` ms from its T0 (it is stepped by the test: its instants are its plan).
fn o1_mock_at(pair: &mut CancellationPair, relative: i64, action: Action) {
    pair.mock.step(pair.t0 + ms(relative));
    pair.mock.push(action);
    pair.mock.step(pair.t0 + ms(relative));
}

/// The UHD receives `actions` in one receipt (they enter its queue under one lock, so uhd-control takes them with no device time between,
/// whatever the test thread does) once its device clock is at `relative` ms from its T0: the clock stands there while the rig's thread, a participant, works, so a receipt is the first uhd-control poll after that tick (`UhdRig::wait_until`).
fn o1_uhd_at(pair: &mut CancellationPair, token: u64, relative: i64, actions: impl IntoIterator<Item = Action>) {
    pair.uhd.wait_until(pair.uhd_t0 + ms(relative));
    pair.uhd.actions.actions.push_all(actions.into_iter().map(|action| (action, false, None)));
    pair.uhd_barrier(token);
}

/// The UHD's device time now, in root ticks.
fn o1_uhd_now(pair: &CancellationPair) -> i64 {
    pair.uhd.time.now(pair.uhd.root).unwrap().ticks_in(pair.uhd.root).unwrap()
}

/// Advances the UHD's device clock a millisecond at a time from `from` ms until the owner has issued its first timed payload send (the first
/// send that names an instant: the burst's start), and returns the first ms, relative to T0, at which a Stop or a switch is received after the
/// device has passed that start. A wait is fine; the instant a Stop is received is not what the tests assert.
fn o1_wait_playing(pair: &mut CancellationPair, from: i64) -> i64 {
    for relative in from..from + 400 {
        pair.uhd.wait_until(pair.uhd_t0 + ms(relative));
        pair.uhd.settle(Wall::from_millis(1));
        let start = pair.uhd.device.calls().iter().find_map(|call| {
            let parts: Vec<&str> = call.split_whitespace().collect();
            let numbered = parts.first() == Some(&"tx_send") && parts.get(1).is_some_and(|s| s.parse::<usize>().is_ok());
            let at = parts.iter().find_map(|p| p.strip_prefix("at=")).filter(|at| *at != "-")?.parse::<i64>().ok()?;
            numbered.then_some(at)
        });
        if let Some(start) = start {
            return (start - pair.uhd_t0 + ms(1) - 1) / ms(1) + 3;
        }
    }
    panic!("the UHD never issued a timed payload send: {:?}", pair.uhd.device.calls());
}

#[test]
fn o1_parity_a_repeat_keeps_its_phase_across_wraps_from_its_observed_start() {
    // RM-13 (seq 3): a 1 000-sample repeat is `R[(k - target) mod 1000]` over every wrap the device played, from the start its record names; the
    // record counts exactly the samples the device played (a Stop ends it), `wraps = samples / 1000`; the Mock's record is its planned start
    // and its exact MR-25 cut for the Stop it received at 50 ms.
    let mut pair = o1_pair(&[(7, 1_000)]);
    let wave = pair.ramp(7, 1_000).clone();
    submit(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &wave, 40, true, false)]);
    let rel = o1_wait_playing(&mut pair, 7).max(50);
    let (mock_stop, uhd_stop) = (o1_asap_stop(), o1_asap_stop());
    o1_mock_at(&mut pair, 50, mock_stop);
    o1_uhd_at(&mut pair, 202, rel, [uhd_stop]);
    pair.uhd.wait_until(pair.uhd_t0 + ms(rel + 70));
    pair.mock.step(pair.t0 + ms(120));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let uhd_rows = o1_records(&uhd, "ezsdr.radio.uhd.bursts");
    assert_eq!(uhd_rows.len(), 1, "{uhd_rows:?}");
    let (target, samples, wraps, end) = uhd_rows[0].clone();
    assert_eq!((end.as_str(), wraps), ("stop", samples / 1_000));
    let slots = oracle::Slots { segs: vec![oracle::Seg::repeating(7, target, 1_000, i64::MAX).cuttable()], cut: Some((target + samples, target + samples + 1)) };
    let cut = o1_check_uhd(&pair, &slots, target - 10, target + samples + 100).expect("the Stop cuts the repeat");
    assert_eq!(cut - target, samples, "the device played exactly what the record counts");
    let p = o1_params(&pair.mock.clocks);
    let mock_rows = o1_records(&mock, "ezsdr.radio.mock.bursts");
    assert_eq!(mock_rows.len(), 1, "{mock_rows:?}");
    let cut = oracle::mock_cut(&p, pair.t0 + ms(50), &[oracle::MBurst { start: mock_rows[0].0, len: None, started: true, before_stop: true }], None);
    assert_eq!((mock_rows[0].1, mock_rows[0].2, mock_rows[0].3.as_str()), (cut - mock_rows[0].0, (cut - mock_rows[0].0) / 1_000, "stop"));
}

fn o1_asap_stop() -> Action {
    stop_both("tx/s0").0
}

#[test]
fn o1_parity_a_long_finite_burst_is_what_its_record_counts() {
    // RM-13, RM-15 (seq 1): a 3 000-sample burst, longer than one send, plays `F[k - target]` for every sample from the start its record names,
    // silence after; both Providers record exactly 3 000 payload samples ending at the waveform's end. The booking is SendAsapAndFlag: a host
    // that is late moves the start, which the record reports.
    let mut pair = o1_pair(&[(5, 3_000)]);
    let wave = pair.ramp(5, 3_000).clone();
    submit(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &wave, 40, false, false)]);
    let rel = o1_wait_playing(&mut pair, 7);
    pair.uhd.wait_until(pair.uhd_t0 + ms(rel + 60));
    pair.mock.step(pair.t0 + ms(120));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    for (case, rows) in [("UHD", o1_records(&uhd, "ezsdr.radio.uhd.bursts")), ("Mock", o1_records(&mock, "ezsdr.radio.mock.bursts"))] {
        assert_eq!(rows.iter().map(|row| (row.1, row.3.as_str())).collect::<Vec<_>>(), [(3_000, "eob")], "{case}: {rows:?}");
    }
    let target = o1_records(&uhd, "ezsdr.radio.uhd.bursts")[0].0;
    o1_check_uhd(&pair, &oracle::Slots { segs: vec![oracle::Seg::once(5, target, 3_000)], cut: None }, target - 10, target + 3_100);
    let played = o1_uhd_samples(&pair, target - 10, target + 3_100).into_iter().flatten().filter(|sample| *sample != [0.0, 0.0]).count();
    assert_eq!(played, 3_000, "the device played exactly the 3 000 samples the record counts");
}

#[test]
fn o1_parity_a_stop_cuts_a_playing_burst_inside_the_applied_range() {
    // RM-16, MR-25 (seq 3, 6): a 24 000-sample burst (longer than the 10 ms window) from 40 ms. The Mock receives a Stop at 41 ms; the UHD one
    // once the burst is observed started. The UHD's cut lies in [t_k, B], read from the Stop the Provider says it applied (`tx_stop_applied`,
    // #83); its record counts the samples the device played and ends `stop`, or ends with the waveform when a late-applied Stop found it
    // handed whole (which the Stop's bound allows only if it ended by `B`). The Mock's cut is MR-25's point and its record the same.
    let mut pair = o1_pair(&[(5, 24_000)]);
    let wave = pair.ramp(5, 24_000).clone();
    submit(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &wave, 40, false, false)]);
    let rel = o1_wait_playing(&mut pair, 7).max(41);
    o1_mock_at(&mut pair, 41, o1_asap_stop());
    o1_uhd_at(&mut pair, 202, rel, [o1_asap_stop()]);
    pair.uhd.wait_until(pair.uhd_t0 + ms(rel + 70));
    pair.mock.step(pair.t0 + ms(120));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let applied: Vec<_> = manifest_rows(&uhd, "ezsdr.radio.uhd.timing").into_iter().filter(|row| row["what"] == "tx_stop_applied").collect();
    assert_eq!(applied.len(), 1, "{applied:?}");
    let up = o1_params(&pair.uhd.clocks);
    let (t_k, bound) = (up.clock.at_or_after(applied[0]["at"].as_i64().unwrap()), up.clock.at_or_after(applied[0]["bound"].as_i64().unwrap()));
    assert!((10_005..=10_006).contains(&(bound - t_k)), "the applied Stop bound is the window plus five: {t_k} {bound}");
    let (target, samples, _, end) = o1_records(&uhd, "ezsdr.radio.uhd.bursts")[0].clone();
    let slots = oracle::Slots { segs: vec![oracle::Seg::once(5, target, 24_000).cuttable()], cut: Some((t_k, bound)) };
    let cut = o1_check_uhd(&pair, &slots, target - 10, target + 24_100);
    match end.as_str() {
        "stop" => {
            let cut = cut.expect("the Stop cuts the burst");
            assert!((t_k..=bound).contains(&cut), "the cut {cut} is outside [{t_k}, {bound}]");
            assert_eq!(samples, cut - target, "the record counts the samples the device played");
        }
        "eob" => assert!(samples == 24_000 && target + 24_000 <= bound, "a burst that ended by itself ended by the Stop's bound: {target} {bound} {samples}"),
        other => panic!("the burst ended {other}"),
    }
    let mp = o1_params(&pair.mock.clocks);
    let mock_rows = o1_records(&mock, "ezsdr.radio.mock.bursts");
    let mock_cut = oracle::mock_cut(&mp, pair.t0 + ms(41), &[oracle::MBurst { start: mock_rows[0].0, len: Some(24_000), started: true, before_stop: true }], None);
    assert_eq!((mock_rows[0].1, mock_rows[0].3.as_str()), (mock_cut - mock_rows[0].0, "stop"));
}

#[test]
fn o1_parity_a_switched_repeat_changes_waveform_at_its_recorded_boundary_on_its_grid() {
    // RM-37 (seq 4): R (700 samples, from 40 ms) switched to a 400-sample waveform, then a Stop closes the new repeat. The UHD receives the
    // switch once R is observed started; its new waveform starts at the boundary its `switches` row records, which lies on R's grid from
    // R's observed start; the old repeat is `R[(k - target) mod 700]` to it and the new one `N[(k - b) mod
    // 400]` from it to the Stop's cut (in the applied range), the old record ends there and the successor's record is its own: target `b`, the
    // samples played, wraps, end stop. The switch row names the switch (its action id) and R (the predecessor). The Mock's boundary is the
    // oracle's for its own receipt at 43 ms. No row outcome is compared between the Providers.
    let mut pair = o1_pair(&[(8, 700), (9, 400)]);
    let (old, new) = (pair.ramp(8, 700).clone(), pair.ramp(9, 400).clone());
    submit(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &old, 40, true, false)]);
    let rel = o1_wait_playing(&mut pair, 7).max(43);
    let (mock_switch, _) = o1_asap(&pair, &new, 44, true, true);
    let (_, uhd_switch) = o1_asap(&pair, &new, rel, true, true);
    o1_mock_at(&mut pair, 43, mock_switch);
    o1_uhd_at(&mut pair, 202, rel, [uhd_switch]);
    // The Stop that ends the new repeat: the Mock at 70 ms; the UHD 30 ms after the device time at which it actually received the switch (so
    // the Stop's bound can never come before the switch's boundary, however late the test thread was).
    let received = o1_uhd_now(&pair);
    let stop_rel = (rel + 30).max((received - pair.uhd_t0 + ms(1) - 1) / ms(1) + 30);
    o1_mock_at(&mut pair, 70, o1_asap_stop());
    o1_uhd_at(&mut pair, 203, stop_rel, [o1_asap_stop()]);
    pair.uhd.wait_until(pair.uhd_t0 + ms(stop_rel + 70));
    pair.mock.step(pair.t0 + ms(stop_rel + 70));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    let rows = manifest_rows(&uhd, "ezsdr.radio.uhd.switches");
    assert_eq!(rows.len(), 1, "{rows:?}");
    // The queue gives the UHD's ids in order, its barriers included: R is 1, its barrier 2, the switch 3.
    assert_eq!((rows[0]["action_id"].as_u64(), rows[0]["predecessor"].as_u64()), (Some(3), Some(1)), "{rows:?}");
    let b = rows[0]["boundary"].as_i64().unwrap();
    let uhd_recs = o1_records(&uhd, "ezsdr.radio.uhd.bursts");
    let target = uhd_recs[0].0;
    assert_eq!((b - target) % 700, 0, "the boundary {b} is on the repeat's grid from {target}");
    let applied: Vec<_> = manifest_rows(&uhd, "ezsdr.radio.uhd.timing").into_iter().filter(|row| row["what"] == "tx_stop_applied").collect();
    assert_eq!(applied.len(), 1, "{applied:?}");
    let up = o1_params(&pair.uhd.clocks);
    let (t_k, bound) = (up.clock.at_or_after(applied[0]["at"].as_i64().unwrap()), up.clock.at_or_after(applied[0]["bound"].as_i64().unwrap()));
    let slots = oracle::Slots { segs: vec![oracle::Seg::repeating(8, target, 700, b), oracle::Seg::repeating(9, b, 400, i64::MAX).cuttable()], cut: Some((t_k, bound)) };
    let cut = o1_check_uhd(&pair, &slots, target - 10, bound + 100).expect("the Stop cuts the new repeat");
    assert_eq!(uhd_recs.len(), 2, "{uhd_recs:?}");
    assert_eq!(uhd_recs[0].1, b - target, "the old repeat's record ends at the boundary");
    assert_eq!((uhd_recs[1].0, uhd_recs[1].1, uhd_recs[1].2, uhd_recs[1].3.as_str()), (b, cut - b, (cut - b) / 400, "stop"), "the successor's record");
    // The Mock: its boundary is the oracle's for its receipt at 43 ms and `at` of 44 ms; the repeat and its successor both record.
    let mp = o1_params(&pair.mock.clocks);
    let mock_rows = o1_records(&mock, "ezsdr.radio.mock.bursts");
    let at = tx_samples_after(&pair.mock.clocks, 0, pair.t0 + ms(44), 0);
    let at = at.ticks_in(at.domain()).unwrap();
    let mb = oracle::switch_boundary(&mp, mock_rows[0].0, 700, pair.t0 + ms(43), Some(at)).unwrap();
    let rows = manifest_rows(&mock, "ezsdr.radio.mock.switches");
    assert_eq!((rows.len(), rows[0]["boundary"].as_i64(), rows[0].get("moved_to")), (1, Some(mb), None), "{rows:?}");
    assert_eq!((rows[0]["action_id"].as_u64(), rows[0]["predecessor"].as_u64()), (Some(2), Some(1)), "the Mock's queue gives the repeat 1 and the switch 2: {rows:?}");
    let mock_cut = oracle::mock_cut(&mp, pair.t0 + ms(70), &[oracle::MBurst { start: mb, len: None, started: true, before_stop: true }], None);
    assert_eq!(mock_rows.len(), 2, "{mock_rows:?}");
    assert_eq!(mock_rows[0].1, mb - mock_rows[0].0, "the Mock's old repeat ends at the boundary");
    assert_eq!((mock_rows[1].0, mock_rows[1].1, mock_rows[1].2, mock_rows[1].3.as_str()), (mb, mock_cut - mb, (mock_cut - mb) / 400, "stop"), "the Mock's successor record");
}

#[test]
fn c2_parity_a_switch_whose_boundary_precedes_the_stops_bound_is_cancelled_alike() {
    // RM-37 (note 49 stage C2): the Stop's bound (the Stop's `at` plus the 10 ms window, plus five) is past a switch's boundary only when it
    // is, so a switch whose boundary is beyond it is cancelled: the same cell as `s15_parity_provider_stop_cancels_a_pending_switch`
    // with a Stop Action in place of `Provider::stop`. Both Providers cancel it, and the old repeat is the only burst.
    let mut pair = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    let long = pair.sized(1_000).clone();
    let tone = pair.tone.clone();
    submit(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &long, 20, true, false)]);
    let rel = o1_wait_playing(&mut pair, 7);
    let (mock_switch, _) = o1_asap(&pair, &tone, 26, true, true);
    let (_, uhd_switch) = o1_asap(&pair, &tone, rel + 1_000, true, true);
    o1_mock_at(&mut pair, 22, mock_switch);
    o1_uhd_at(&mut pair, 202, rel, [uhd_switch]);
    o1_mock_at(&mut pair, 23, o1_asap_stop());
    o1_uhd_at(&mut pair, 203, rel + 1, [o1_asap_stop()]);
    pair.uhd.wait_until(pair.uhd_t0 + ms(rel + 60));
    pair.mock.step(pair.t0 + ms(80));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    for (case, instance, namespace) in [("Mock", &mock, "ezsdr.radio.mock"), ("UHD", &uhd, "ezsdr.radio.uhd")] {
        let outcomes: Vec<String> = switch_rows(instance, &format!("{namespace}.switches")).into_iter().map(|row| row.3).collect();
        assert_eq!(outcomes, ["cancelled"], "{case}: the switch is cancelled");
        assert_eq!(manifest_rows(instance, &format!("{namespace}.bursts")).len(), 1, "{case}: the old repeat is the only burst");
    }
}

/// R (700 samples) from 40 ms, switched to a 400-sample waveform and stopped: the Mock's switch is received at 43 ms and its Stop at
/// `mock_stop` ms, the UHD's switch once R is observed started and its Stop `stop_after` ms (device time) after the switch.
fn c2_switch_then_stop(mock_stop: i64, stop_after: i64) -> (ProviderInstance, ProviderInstance) {
    let mut pair = o1_pair(&[(8, 700), (9, 400)]);
    let (old, new) = (pair.ramp(8, 700).clone(), pair.ramp(9, 400).clone());
    submit(&mut pair, 201, 6, |pair| vec![o1_asap(pair, &old, 40, true, false)]);
    let rel = o1_wait_playing(&mut pair, 7).max(43);
    let (mock_switch, _) = o1_asap(&pair, &new, 44, true, true);
    let (_, uhd_switch) = o1_asap(&pair, &new, rel, true, true);
    o1_mock_at(&mut pair, 43, mock_switch);
    o1_uhd_at(&mut pair, 202, rel, [uhd_switch]);
    o1_mock_at(&mut pair, mock_stop, o1_asap_stop());
    o1_uhd_at(&mut pair, 203, rel + stop_after, [o1_asap_stop()]);
    pair.uhd.wait_until(pair.uhd_t0 + ms(rel + stop_after + 70));
    pair.mock.step(pair.t0 + ms(mock_stop + 70));
    (pair.mock.finish_in_place(), pair.uhd.finish_in_place())
}

#[test]
fn c2_parity_a_stop_right_after_a_switch_cancels_it_alike() {
    // KL-42 (note 49 stage C2): a Stop 2 ms after the switch has its window edge short of the boundary (12 ms or more past the receipt): the
    // sample at the boundary was not sent on either Provider, so both say `cancelled` (the UHD's row used to say `applied` for a sample it
    // never sent) and the old repeat is the only burst.
    let (mock, uhd) = c2_switch_then_stop(45, 2);
    for (case, instance, namespace) in [("Mock", &mock, "ezsdr.radio.mock"), ("UHD", &uhd, "ezsdr.radio.uhd")] {
        let outcomes: Vec<String> = switch_rows(instance, &format!("{namespace}.switches")).into_iter().map(|row| row.3).collect();
        assert_eq!(outcomes, ["cancelled"], "{case}");
        assert_eq!(manifest_rows(instance, &format!("{namespace}.bursts")).len(), 1, "{case}: no successor record");
    }
}

#[test]
fn c2_parity_a_switch_sent_before_the_stop_is_applied_alike() {
    // RM-37, RM-16 (note 49 stage C2): the Stop comes 20 ms after the switch, after both Providers handed the new waveform's first sample: both
    // say `applied` and record a successor for it.
    let (mock, uhd) = c2_switch_then_stop(63, 20);
    for (case, instance, namespace) in [("Mock", &mock, "ezsdr.radio.mock"), ("UHD", &uhd, "ezsdr.radio.uhd")] {
        let outcomes: Vec<String> = switch_rows(instance, &format!("{namespace}.switches")).into_iter().map(|row| row.3).collect();
        assert_eq!(outcomes, ["applied"], "{case}");
        assert_eq!(manifest_rows(instance, &format!("{namespace}.bursts")).len(), 2, "{case}: the old repeat and its successor");
    }
}

// ---------------------------------------------------------------- the rig's driver (note 51 stage 1b)

fn one_stream_rig(config: FakeConfig) -> UhdRig {
    UhdRig::new(selector(&["0:A:ubx:0"], &["0:A:ubx:0"]), &[], config).unwrap()
}

#[test]
fn uhd_rig_the_device_clock_stands_still_while_the_test_thread_works_after_each_wait() {
    let mut rig = one_stream_rig(FakeConfig::default());
    let host = rig.device.host();
    assert_stands_still(&host, "built");
    rig.settle(Wall::from_millis(5));
    assert_stands_still(&host, "settle");
    rig.arm().unwrap();
    let now = rig.time.now(rig.root).unwrap().ticks_in(rig.root).unwrap();
    rig.start(now + ms(2_001)).unwrap();
    rig.wait_until(now + ms(5));
    assert_stands_still(&host, "wait_until");
    rig.push(timer_barrier(rig.root, now + ms(2_010), 1));
    rig.wait_for_event("the barrier's refusal", |event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED && event.payload["kind"] == "set_timer");
    assert_stands_still(&host, "wait_for_event");
    let _ = rig.finish();
    let gone = host.now();
    std::thread::sleep(Wall::from_millis(20));
    assert!(host.now() > gone, "the clock runs again once the rig is gone");
}

#[test]
fn uhd_rig_settle_advances_the_device_clock_by_its_duration_and_wait_until_reaches_its_tick() {
    let mut rig = one_stream_rig(FakeConfig::default());
    let host = rig.device.host();
    let before = host.now();
    rig.settle(Wall::from_millis(7));
    assert_eq!(host.now() - before, Wall::from_millis(7) + Wall::from_micros(1), "settle is the driver's own idle wait on the device clock, and ends one microsecond past its duration (R1)");
    let tick = rig.time.now(rig.root).unwrap().ticks_in(rig.root).unwrap() + ms(3);
    rig.wait_until(tick);
    let reached = rig.time.now(rig.root).unwrap().ticks_in(rig.root).unwrap();
    // One microsecond past the tick: the rig lets every participant due at the tick run before it returns (receipts at the next poll).
    assert!(reached >= tick + ROOT_HZ / 1_000_000 - 1 && reached < tick + ms(1), "wait_until returns just after its tick: {reached} for {tick}");
}

#[test]
fn uhd_rig_an_action_pushed_after_wait_until_is_received_at_the_first_poll_after_its_tick() {
    let mut pair = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    // uhd-control's poll grid has the phase of `uhd_t0`, so each of these ticks is an instant at which a poll is due: the receipt is the next one, every time, never the same instant. Without the wait's last microsecond the order of the two threads decides, and a run of 60 ticks shows it.
    let ticks: Vec<i64> = (0..60).map(|k| 10 + 3 * k).collect();
    for tick in &ticks {
        pair.uhd.wait_until(pair.uhd_t0 + ms(*tick));
        pair.uhd_barrier(*tick as u64);
    }
    let root = pair.uhd.root;
    let receipts: Vec<i64> = pair
        .uhd
        .events()
        .iter()
        .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED && event.payload["kind"] == "set_timer")
        .map(|event| event.time.ticks_in(root).unwrap())
        .collect();
    // A receipt's tick is the Authority's extrapolation of the host clock: the nanosecond of the poll converted to root ticks, which rounds by one tick.
    let expected: Vec<i64> = ticks.iter().map(|tick| pair.uhd_t0 + ms(tick + 1)).collect();
    assert_eq!(receipts.len(), expected.len(), "every barrier was refused once: {receipts:?}");
    for ((receipt, expected), tick) in receipts.iter().zip(&expected).zip(&ticks) {
        assert!(receipt.abs_diff(*expected) <= 1, "the barrier at {tick} ms is received at the poll one millisecond after it: {receipt} for {expected}");
    }
}

#[test]
fn uhd_rig_a_booking_after_the_test_thread_was_away_is_received_inside_its_window() {
    let mut pair = CancellationPair::new(
        selector(&["0:A:ubx:0"], &["0:A:ubx:0"]),
        &[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))],
        &["rx0"],
        FakeConfig::default(),
        BTreeMap::new(),
    );
    let single = pair.single.clone();
    submit(&mut pair, 201, 91, |pair| {
        std::thread::sleep(Wall::from_millis(200));
        vec![short_booking(pair, &single, 0, 100, 0)]
    });
    pair.uhd.wait_until(pair.uhd_t0 + ms(140));
    pair.mock.step(pair.t0 + ms(140));
    let mock = pair.mock.finish_in_place();
    let mock_events = pair.mock.events();
    let uhd = pair.uhd.finish_in_place();
    let uhd_events = pair.uhd.events();
    assert_eq!(late_drops(&tx_rejected_rows(&mock, "ezsdr.radio.mock.rejected"), &mock_events), (0, Vec::new()), "nothing is late on the Mock");
    assert_eq!(late_drops(&tx_rejected_rows(&uhd, "ezsdr.radio.uhd.rejected"), &uhd_events), (0, Vec::new()), "nothing is late on UHD, however long the test thread was away");
    assert_eq!(manifest_rows(&uhd, "ezsdr.radio.uhd.bursts").len(), 1, "the booking played");
}

#[test]
fn uhd_rig_two_rigs_on_one_thread_move_only_the_clock_the_thread_waits_on() {
    let mut a = one_stream_rig(FakeConfig::default());
    let mut b = one_stream_rig(FakeConfig::default());
    let (host_a, host_b) = (a.device.host(), b.device.host());
    let (a0, b0) = (host_a.now(), host_b.now());
    a.settle(Wall::from_millis(7));
    assert_eq!(host_a.now() - a0, Wall::from_millis(7) + Wall::from_micros(1), "A moved by the wait on A");
    assert_eq!(host_b.now(), b0, "B stood still while the thread waited on A");
    let a1 = host_a.now();
    b.settle(Wall::from_millis(5));
    assert_eq!(host_b.now() - b0, Wall::from_millis(5) + Wall::from_micros(1), "B moved by the wait on B");
    assert_eq!(host_a.now(), a1, "A stood still while the thread waited on B");
}

fn rig_with_uhd_clock_asleep_inside_its_read() -> UhdRig {
    let rig = one_stream_rig(FakeConfig { faults: vec![FakeFault::Unreachable(rig::FAULT_AT)], ..FakeConfig::default() });
    let host = rig.device.host();
    rig::asleep_inside_its_read(rig, &host, |rig| Arc::strong_count(&rig.time), UhdRig::settle)
}

#[test]
fn uhd_rig_dropped_joins_uhd_clock_even_asleep_inside_its_read() {
    let mut rig = rig_with_uhd_clock_asleep_inside_its_read();
    let seen = rig._authority.install_probe(&rig.time, rig.device.host());
    let before = rig.device.host().now();
    drop(rig);
    assert_joined(&seen, before, "dropped");
}

#[test]
fn uhd_rig_unwound_joins_uhd_clock_even_asleep_inside_its_read() {
    let probe = Mutex::new(None);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut rig = rig_with_uhd_clock_asleep_inside_its_read();
        let seen = rig._authority.install_probe(&rig.time, rig.device.host());
        *probe.lock().unwrap() = Some((seen, rig.device.host().now()));
        panic!("the test body fails");
    }));
    assert!(result.is_err());
    let (seen, before) = probe.into_inner().unwrap().unwrap();
    assert_joined(&seen, before, "unwound");
}

#[test]
fn uhd_rig_refuses_a_fault_that_stops_the_manual_clock_for_good() {
    let refused = std::panic::catch_unwind(|| UhdRig::new(selector(&["0:A:ubx:0"], &["0:A:ubx:0"]), &[], FakeConfig { faults: vec![FakeFault::TxBlocks], ..FakeConfig::default() }));
    let text = refused.err().and_then(|payload| payload.downcast_ref::<String>().cloned().or_else(|| payload.downcast_ref::<&str>().map(|text| (*text).to_owned()))).expect("the constructor panics");
    assert!(text.contains("TxBlocks"), "{text}");
}

#[test]
fn uhd_rig_wait_for_events_writes_the_infra_marker_when_its_bound_expires() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "uhd_rig_fixture_wait_for_events_expires", "--test-threads=1", "--nocapture"])
        .env("EZSDR_RIG_FIXTURE", "wait_for_events_expires")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "the fixture fails: {stderr}");
    assert!(stderr.contains("EZSDR-INFRA: uhd_rig_fixture_wait_for_events_expires: the rig's wait for an event that never comes"), "{stderr}");
}

/// Run by the test above in a child process; a no-op otherwise.
#[test]
fn uhd_rig_fixture_wait_for_events_expires() {
    if std::env::var("EZSDR_RIG_FIXTURE").is_ok_and(|name| name == "wait_for_events_expires") {
        one_stream_rig(FakeConfig::default()).wait_for_events_within("an event that never comes", 1, |_| false, Wall::from_secs(60), Wall::from_millis(50));
    }
}

#[test]
fn uhd_rig_an_action_is_not_received_at_the_instant_it_was_pushed() {
    let mut rig = one_stream_rig(FakeConfig::default());
    rig.push(timer_barrier(rig.root, 0, 1));
    assert!(rig.actions.recv().is_none(), "the driver is busy, so the clock stands at the instant of the push: a poll at it must not take the Action");
    rig.settle(Wall::from_micros(1));
    assert!(rig.actions.recv().is_some(), "the clock has moved past the push");
}

#[test]
fn uhd_rig_a_wait_that_ends_on_a_poll_instant_still_receives_at_the_next_poll() {
    let mut rig = one_stream_rig(FakeConfig::default());
    rig.arm().unwrap();
    let host = rig.device.host();
    // The clock stands while this thread works: both readings are of one instant, and uhd-control is spawned inside `start` at it, so its polls are at `g0 + k ms`.
    let (s0, g0) = (rig.time.now(rig.root).unwrap().ticks_in(rig.root).unwrap(), host.now());
    rig.start(s0 + ms(2_001)).unwrap();
    let mut pushed_on = Vec::new();
    for k in 1..=12u64 {
        // The next poll instant at least 2 ms ahead (the event waits end on a poll instant too, so where the clock is afterwards is not for the test to assume). `settle` ends one microsecond past its
        // duration (R1): this one ends exactly on the poll, where the driver's wake and the poll share the instant.
        let m = (host.now() - g0).as_millis() as u64 + 2;
        let grid = g0 + Wall::from_millis(m);
        rig.settle(grid - Wall::from_micros(1) - host.now());
        assert_eq!(host.now(), grid, "the wait ended on a poll instant");
        rig.push(timer_barrier(rig.root, s0 + ms(2_010), k));
        pushed_on.push(m as i64);
        rig.wait_for_events("the barrier's refusal", k as usize, |event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED && event.payload["kind"] == "set_timer");
    }
    let root = rig.root;
    let receipts: Vec<i64> = rig
        .events()
        .iter()
        .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED && event.payload["kind"] == "set_timer")
        .map(|event| event.time.ticks_in(root).unwrap())
        .collect();
    assert_eq!(receipts.len(), pushed_on.len(), "{receipts:?}");
    for (receipt, m) in receipts.iter().zip(&pushed_on) {
        assert!(receipt.abs_diff(s0 + ms(m + 1)) <= 1, "the Action pushed at poll {m} is received at the poll after it: {receipt} for {}", s0 + ms(m + 1));
    }
    let _ = rig.finish();
}

#[test]
fn uhd_rig_wait_for_events_fails_at_its_device_time_horizon_without_a_marker() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "uhd_rig_fixture_wait_for_events_horizon", "--test-threads=1", "--nocapture"])
        .env("EZSDR_RIG_FIXTURE", "wait_for_events_horizon")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    // The child's marker line is the child's: printed by this test it would be counted by the runner as a bound that expired here.
    let stderr = stderr.replace("EZSDR-INFRA", "child's marker");
    assert!(!out.status.success(), "the fixture fails: {stderr}");
    assert!(stderr.contains("an event that never comes did not come within"), "{stderr}");
    assert!(!stderr.contains("child's marker"), "the horizon is the test's verdict, not the host's: {stderr}");
}

/// Run by the test above in a child process; a no-op otherwise.
#[test]
fn uhd_rig_fixture_wait_for_events_horizon() {
    if std::env::var("EZSDR_RIG_FIXTURE").is_ok_and(|name| name == "wait_for_events_horizon") {
        one_stream_rig(FakeConfig::default()).wait_for_events_within("an event that never comes", 1, |_| false, Wall::from_millis(50), Wall::from_secs(5));
    }
}

// ---------------------------------------------------------------- the Replay radio (8c-2c)

fn replay_selector() -> BTreeMap<Ident, Value> {
    let mut selector = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    selector.insert(Ident::parse("tx_replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
    selector
}

/// A FakeDevice whose upload link carries exactly what the Vocabulary declares for the default 1 GbE link (RM-40's `U` and `C`), so a booking's upload takes the declared time on the UHD side as it does on the Mock's model.
fn replay_fake() -> FakeConfig {
    replay_fake_link(1)
}

/// `replay_fake` for a `link_gbps` link.
fn replay_fake_link(link_gbps: u8) -> FakeConfig {
    let terms = ezsdr_radio::x3xx::replay_terms(link_gbps);
    FakeConfig {
        replay: Some(ezsdr_radio_uhd::FakeReplayConfig { link_bytes_per_s: terms.tx_upload_bytes_per_s, upload_fixed_ns: terms.tx_upload_fixed_ns, ..ezsdr_radio_uhd::FakeReplayConfig::default() }),
        ..FakeConfig::default()
    }
}

fn replay_pair(ramps: &[(u8, usize)]) -> CancellationPair {
    replay_pair_with(ramps, replay_fake())
}

fn tx_repeat_action(waveform: &ezsdr_kernel::manifest::InputRef, at: TimePoint, late_policy: ezsdr_kernel::stream::LatePolicy) -> Action {
    match tx_burst_action_with("tx/s0", waveform, at, late_policy) {
        Action::TxBurst { target, waveform, at, requested_at, late_policy, metadata, .. } => Action::TxBurst { target, waveform, repeat: true, at, requested_at, late_policy, metadata },
        _ => unreachable!(),
    }
}

/// `replay_fake` with the radio acting on a STOP `stop_in_flight_ns` after the host's call: the Fake's model of the device's delay before it acts (RM-16's `T` is that delay plus what the owner adds to learn of the stop; a delay equal to `T` leaves no room for the owner's poll step and
/// is outside the model, S8).
fn replay_fake_with_t(stop_in_flight_ns: i64) -> FakeConfig {
    let mut fake = replay_fake();
    if let Some(replay) = fake.replay.as_mut() {
        replay.stop_in_flight_ns = stop_in_flight_ns;
    }
    fake
}

fn replay_pair_with(ramps: &[(u8, usize)], fake: FakeConfig) -> CancellationPair {
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0)))];
    CancellationPair::new_with(replay_selector(), &constraints, &["rx0"], fake, BTreeMap::new(), ramps)
}

/// The Replay DRAM plan of one transmit channel on the X300's block: the shares and the alignment the refusals and floors are judged against.
fn replay_plan() -> ezsdr_radio::replay::Dram {
    ezsdr_radio::replay::plan_dram(ezsdr_radio::x3xx::REPLAY_DRAM_BYTES, ezsdr_radio::x3xx::REPLAY_WORD_BYTES, 1, 0, ezsdr_radio::x3xx::REPLAY_PORTS).unwrap()
}

/// The root tick of a stream-0 sample instant, on the SampleClock the instant names.
fn root_of(clocks: &ClockRegistry, at: TimePoint) -> i64 {
    let record = clocks.sample_clock_records().into_iter().find(|record| record.domain == at.domain()).expect("a registered clock");
    root_of_sample(&record, at.ticks_in(at.domain()).unwrap())
}

/// The earliest start of a booking of `len` samples decided at root tick `decided`, with the Stop term `stop_bound` (`s + W`, unrounded) on a `link_gbps` link, from the shared composition (`ezsdr_radio::replay::booking_floor`, RM-40) on stream 0's clock: the oracle both Providers are compared against.
fn replay_floor(clocks: &ClockRegistry, decided: i64, len: u64, stop_bound: Option<i64>, link_gbps: u8) -> ezsdr_radio::replay::BookingFloor {
    let record = clocks
        .sample_clock_records()
        .into_iter()
        .filter(|record| record.stream().is_some_and(|s| s.path() == "radio/tx/s0"))
        .min_by_key(|record| record.origin.ticks_in(record.root).unwrap())
        .unwrap();
    let (origin, num, den) = (record.origin.ticks_in(record.root).unwrap(), i128::from(record.root_ticks_per_tick.num()), i128::from(record.root_ticks_per_tick.den()));
    let share = replay_plan().repeat_max_samples();
    ezsdr_radio::replay::booking_floor(
        &ezsdr_radio::x3xx::replay_terms(link_gbps),
        ezsdr_radio_uhd::profile::DEVICE_LEAD_NS,
        len,
        share,
        1,
        decided,
        stop_bound,
        None,
        |ns| Ok::<i64, ()>(i64::try_from((i128::from(ns) * i128::from(ROOT_HZ) + 999_999_999) / 1_000_000_000).unwrap()),
        |root| Some(i64::try_from((i128::from((root - origin).max(0)) * den + num - 1) / num).unwrap()),
        |k| Some(origin + i64::try_from(i128::from(k) * num / den).unwrap()),
    )
    .unwrap()
}

/// `submit` for the Replay comparisons: the Actions are pushed at `relative_ms` and each Provider decides them at `relative_ms + 1`. The UHD control thread polls every millisecond and takes an Action at the first poll after its push (`uhd_rig_a_wait_that_ends_on_a_poll_instant_still_receives_at_the_next_poll`),
/// so that is its receipt, which a Replay booking is decided at (RM-40); the Mock is stepped to the same instant, so both decide at one root tick and any difference in a decision is the Provider's.
fn rsubmit(pair: &mut CancellationPair, token: u64, relative_ms: i64, actions: impl FnOnce(&CancellationPair) -> Vec<(Action, Action)>) {
    submit_decided_at(pair, token, relative_ms, relative_ms + 1, actions)
}

/// A repeat of `waveform` at the transmit sample at or after `at_ms` after T0, on both Providers.
fn repeat_booking(pair: &CancellationPair, waveform: &ezsdr_kernel::manifest::InputRef, at_ms: i64, policy: ezsdr_kernel::stream::LatePolicy) -> (Action, Action) {
    let mock_at = tx_sample_time(&pair.mock.clocks, 0, 0, pair.t0 + ms(at_ms));
    let uhd_at = tx_sample_time(&pair.uhd.clocks, 0, 0, pair.uhd_t0 + ms(at_ms));
    (tx_repeat_action(waveform, mock_at, policy), tx_repeat_action(waveform, uhd_at, policy))
}

/// The `at` a booking asked for.
fn booked_at(action: &Action) -> TimePoint {
    match action {
        Action::TxBurst { at, .. } => at.time_point,
        _ => unreachable!(),
    }
}

fn burst_records(instance: &ProviderInstance, namespace: &str) -> Vec<ezsdr_kernel::stream::BurstRecord> {
    manifest_rows(instance, namespace).into_iter().map(|row| serde_json::from_value(row).unwrap()).collect()
}

fn events_of<'a>(events: &'a [Event], kind: &str) -> Vec<&'a Event> {
    events.iter().filter(|event| event.kind.as_str() == kind).collect()
}

/// Both Providers' run to the end: the instances and events, with the clock at the point the test names (`relative_ms` after T0).
struct Ended {
    mock: ProviderInstance,
    uhd: ProviderInstance,
    mock_events: Vec<Event>,
    uhd_events: Vec<Event>,
}

fn end_replay(mut pair: CancellationPair, relative_ms: i64) -> (Ended, CancellationPair) {
    pair.uhd.wait_until(pair.uhd_t0 + ms(relative_ms));
    pair.mock.step(pair.t0 + ms(relative_ms));
    let mock = pair.mock.finish_in_place();
    let mock_events = pair.mock.events();
    let uhd = pair.uhd.finish_in_place();
    let uhd_events = pair.uhd.events();
    (Ended { mock, uhd, mock_events, uhd_events }, pair)
}

/// The root tick of the first sample after a record's last one: where the record ends.
fn record_end(clocks: &ClockRegistry, r: &ezsdr_kernel::stream::BurstRecord) -> i64 {
    root_of(clocks, TimePoint::new(r.target.domain(), r.target.ticks_in(r.target.domain()).unwrap() + i64::try_from(r.samples).unwrap()))
}

/// The root tick at which the UHD Module's control thread received its first Stop of the Run (the `tx_stop_applied` row's `at`: its own clock read, a few ticks after the push's instant, `rsubmit`).
fn uhd_first_stop_receipt(uhd: &ProviderInstance) -> i64 {
    manifest_rows(uhd, "ezsdr.radio.uhd.timing").into_iter().find(|row| row["what"] == "tx_stop_applied").expect("a tx_stop_applied row")["at"].as_i64().unwrap()
}

/// The oracle's `W` at 1 MS/s in root ticks (RM-16, RM-40): `T = tx_in_flight_ns` in ticks plus the held samples at 200 ticks a sample, from the Vocabulary's terms.
fn replay_window_1msps() -> i64 {
    let t_ticks = ezsdr_radio::x3xx::timing().tx_in_flight_ns * ROOT_HZ / 1_000_000_000;
    ezsdr_radio::replay::stop_window_ticks(t_ticks, ezsdr_radio::x3xx::replay_terms(1).tx_stop_held_samples, Rational::new(ROOT_HZ as u64 / 1_000_000, 1).unwrap())
}

const SEND_ASAP: ezsdr_kernel::stream::LatePolicy = ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag;
const DROP: ezsdr_kernel::stream::LatePolicy = ezsdr_kernel::stream::LatePolicy::DropAndFlag;

/// S1 (RM-13, RM-40; MR-43, UR-21): a repeat booked for an `at` its upload allows starts at `at`, on time, as one unbroken burst, and a Stop ends it. This compares what each Provider recorded, not the device call: both the record's target and the `issue` row's `at`
/// derive from the Provider's held booking, so the instant the play command carries is `rp2b_n4_the_play_is_held_until_issue_lead`'s (the FakeDevice's call timestamp). Compared on both: no `TIME_ERROR`, no refusal, one record whose
/// target is exactly the `TimePoint` booked (each Provider's own stream clock; the two differ by a sub-sample phase), and for the UHD Module the `issue` row's `at` is that sample's instant; no lateness, the same waveform (length and hash), at
/// least 30 000 samples played, `wraps` the whole periods of `samples`, an end `stop`, and the same sealed `envelope.replay` object. Not compared: `blocks` (the Mock cuts its model into blocks, the UHD Module plays one command) and the cut itself, which S8 pins against the bound.
#[test]
fn rp_s1_parity_a_repeat_at_an_at_the_upload_allows_starts_there_and_a_stop_ends_it() {
    let mut pair = replay_pair(&[(1, 1000)]);
    let wave = pair.ramp(1, 1000).clone();
    // Decided at 92 ms: the floor is about 112.4 ms, so 130 ms is on time.
    let mut booked = None;
    rsubmit(&mut pair, 301, 91, |pair| {
        let booking = repeat_booking(pair, &wave, 130, SEND_ASAP);
        booked = Some((booked_at(&booking.0), booked_at(&booking.1)));
        vec![booking]
    });
    let booked = booked.unwrap();
    rsubmit(&mut pair, 302, 159, |_| vec![stop_both("tx/s0")]);
    let (ended, pair) = end_replay(pair, 400);
    let (mock, uhd) = (burst_records(&ended.mock, "ezsdr.radio.mock.bursts"), burst_records(&ended.uhd, "ezsdr.radio.uhd.bursts"));
    for (case, events, instance) in [("Mock", &ended.mock_events, &ended.mock), ("UHD", &ended.uhd_events, &ended.uhd)] {
        assert!(events_of(events, ezsdr_radio::kinds::TIME_ERROR).is_empty(), "{case}: on time: {events:?}");
        assert!(events_of(events, ezsdr_radio::kinds::COMMAND_REJECTED).iter().all(|e| e.payload["kind"] == "set_timer"), "{case}: no refusal: {events:?}");
        assert!(events_of(events, ezsdr_radio::kinds::TX_UNDERFLOW).is_empty(), "{case}: a Stop's UNDERFLOW is not a run underflow");
        let ns = if case == "Mock" { "ezsdr.radio.mock.rejected" } else { "ezsdr.radio.uhd.rejected" };
        assert!(tx_rejected_rows(instance, ns).is_empty(), "{case}: no rejected row");
    }
    assert_eq!((mock.len(), uhd.len()), (1, 1), "one burst on each, no gap: {mock:?} {uhd:?}");
    let (m, u) = (&mock[0], &uhd[0]);
    // Each record's target is the sample its booking asked for, exactly: a start one sample early or late is a divergence (the two Providers' stream clocks differ by a sub-sample phase, so the instants are compared per Provider).
    assert_eq!((m.target, u.target), booked, "each Provider starts the repeat at the sample it was booked for");
    // The UHD Module's own row of the start: the device tick of the play command is that sample's instant.
    let issue = manifest_rows(&ended.uhd, "ezsdr.radio.uhd.replay").into_iter().find(|row| row["row"] == "issue").expect("an issue row");
    assert_eq!(issue["at"].as_i64(), Some(root_of(&pair.uhd.clocks, u.target)), "UHD: the play command's `at` is the booked sample's instant: {issue:?}");
    let envelope = |instance: &ProviderInstance, name: &str| instance.sections[&Namespace::parse(&format!("ezsdr.radio.{name}.envelope")).unwrap()]["replay"].clone();
    assert!(envelope(&ended.mock, "mock").is_object() && envelope(&ended.uhd, "uhd").is_object(), "both seal an envelope `replay` object");
    assert_eq!(envelope(&ended.mock, "mock"), envelope(&ended.uhd, "uhd"), "the sealed envelope's `replay` object (the Replay terms and the share limits) is the same on both");
    assert_eq!(envelope(&ended.uhd, "uhd")["tx"]["tx_prepare_ns"], json!(2_000_000), "UHD: the envelope carries the preparation term");
    for (case, instance) in [("mock", &ended.mock), ("uhd", &ended.uhd)] {
        assert_eq!(instance.tree.capabilities[&Key::parse("radio.perf.tx_prepare_ns").unwrap()], CapabilityValue::One { value: Scalar::Int(2_000_000) }, "{case}: the preparation key");
    }
    assert_eq!((m.requested_target.is_none(), u.requested_target.is_none(), m.late_by.is_none(), u.late_by.is_none()), (true, true, true, true), "nothing moved or late: {m:?} {u:?}");
    assert_eq!((m.waveform_len, m.waveform_hash.clone()), (u.waveform_len, u.waveform_hash.clone()), "the same waveform");
    let rows: Vec<_> = manifest_rows(&ended.uhd, "ezsdr.radio.uhd.replay").into_iter().map(|row| row["row"].as_str().unwrap().to_owned()).collect();
    assert_eq!(rows, ["upload", "issue", "end"], "UHD: the repeat was uploaded, issued and ended (the rows S7 finds missing)");
    assert_eq!(m.waveform_len, Some(1000));
    for (case, r) in [("Mock", m), ("UHD", u)] {
        assert!(r.samples >= 30_000, "{case}: the repeat played from 130 ms to the Stop at 160 ms: {r:?}");
        assert_eq!(r.wraps, r.samples / 1000, "{case}: wraps counts whole periods: {r:?}");
        assert_eq!(r.end, ezsdr_kernel::stream::BurstEnd::Stop, "{case}: ended by the Stop");
    }
}

/// What one early booking did on one Provider: its `TIME_ERROR`s (outcome, `late_by_ns`), its records and its rejected rows.
#[derive(Debug)]
struct Early {
    errors: Vec<(String, i64)>,
    records: Vec<ezsdr_kernel::stream::BurstRecord>,
    dropped_rows: usize,
}

/// What a Provider recorded of its bookings: from its events and its Manifest sections `ezsdr.radio.<name>.{rejected,bursts}`.
fn early(events: &[Event], instance: &ProviderInstance, name: &str) -> Early {
    let ns = format!("ezsdr.radio.{name}");
    let rejected = tx_rejected_rows(instance, &format!("{ns}.rejected"));
    Early {
        errors: events_of(events, ezsdr_radio::kinds::TIME_ERROR).iter().map(|e| (e.payload["outcome"].as_str().unwrap().to_owned(), e.payload["late_by_ns"].as_i64().unwrap())).collect(),
        records: burst_records(instance, &format!("{ns}.bursts")),
        dropped_rows: late_drops(&rejected, events).0,
    }
}

/// S2 (RM-14, RM-15, RM-40; MR-43, UR-21): a repeat booked for an `at` before its earliest start is moved to it with `TIME_ERROR { send_asap }` (the Spec's `send_asap`), or dropped (`drop`), and the earliest start is the one
/// `ezsdr_radio::replay::booking_floor` gives for the decision's instant, on each Provider's own clock. Compared: the outcome, and on each Provider the `late_by_ns` and the moved sample exactly against the oracle (the compared instant: a Provider that left
/// out the upload or the lead would be milliseconds off). The Mock decides at 92 ms; the UHD Module decides at its receipt, 92 ms and the receipt's offset `delta` after its T0, which is read from its first Stop's receipt (the same control thread's poll, `rsubmit`),
/// so each expected value comes from that Provider's own decision tick and none depends on the phase of `arm()`'s zero upload. The two Providers' values are then compared only to within what their stream clocks' sub-sample phases allow (a sample, 1 000 ns, in `late_by_ns`
/// and in the moved distance), as in F2.
#[test]
fn rp_s2_parity_an_at_before_the_earliest_start_moves_to_it_or_is_dropped_by_the_same_rule() {
    for policy in [SEND_ASAP, DROP] {
        let mut pair = replay_pair(&[(1, 1000)]);
        let wave = pair.ramp(1, 1000).clone();
        // Decided at 92 ms: the floor is about 112.4 ms, so 100 ms is early.
        let mut booked = None;
        rsubmit(&mut pair, 311, 91, |pair| {
            let booking = repeat_booking(pair, &wave, 100, policy);
            booked = Some((booked_at(&booking.0), booked_at(&booking.1)));
            vec![booking]
        });
        let booked = booked.unwrap();
        rsubmit(&mut pair, 312, 159, |_| vec![stop_both("tx/s0")]);
        let (ended, pair) = end_replay(pair, 400);
        let (mock, uhd) = (early(&ended.mock_events, &ended.mock, "mock"), early(&ended.uhd_events, &ended.uhd, "uhd"));
        let outcome = if policy == SEND_ASAP { "send_asap" } else { "drop" };
        assert_eq!(mock.errors.len(), 1, "{outcome}: {:?}", ended.mock_events);
        assert_eq!(uhd.errors.len(), 1, "{outcome}: {:?}", ended.uhd_events);
        assert_eq!((mock.errors[0].0.as_str(), uhd.errors[0].0.as_str()), (outcome, outcome), "the same outcome: {:?}", ended.uhd_events);
        assert_eq!((mock.dropped_rows, uhd.dropped_rows), (usize::from(policy == DROP), usize::from(policy == DROP)), "{outcome}: a drop is a rejected row on both, a move is none");
        let delta = uhd_first_stop_receipt(&ended.uhd) - (pair.uhd_t0 + ms(160));
        assert!((0..200).contains(&delta), "the UHD receipt follows its push by a few ticks, not a sample: {delta}");
        // RM-11 (#156): each Provider's TIME_ERROR is timed on the booked stream's own SampleClock, at the sample at or before its decision's now.
        let (mt, ut) = (events_of(&ended.mock_events, ezsdr_radio::kinds::TIME_ERROR)[0].time, events_of(&ended.uhd_events, ezsdr_radio::kinds::TIME_ERROR)[0].time);
        assert_eq!((mt.domain(), ut.domain()), (booked.0.domain(), booked.1.domain()), "{outcome}: each TIME_ERROR is on its Provider's transmit SampleClock: {mt:?} {ut:?}");
        let sample = |clocks: &ClockRegistry, t: TimePoint| root_of(clocks, TimePoint::new(t.domain(), t.ticks_in(t.domain()).unwrap() + 1)) - root_of(clocks, t);
        let (md, ud) = (pair.t0 + ms(92), pair.uhd_t0 + ms(92) + delta);
        assert!(
            root_of(&pair.mock.clocks, mt) <= md && md - root_of(&pair.mock.clocks, mt) < sample(&pair.mock.clocks, mt),
            "{outcome}: the Mock's is the sample at or before its decision: {mt:?} {md}"
        );
        assert!((root_of(&pair.uhd.clocks, ut) - ud).abs() < sample(&pair.uhd.clocks, ut), "{outcome}: the UHD Module's is within a sample of its decision: {ut:?} {ud}");
        let m_floor = replay_floor(&pair.mock.clocks, pair.t0 + ms(92), 1000, None, 1);
        let u_floor = replay_floor(&pair.uhd.clocks, pair.uhd_t0 + ms(92) + delta, 1000, None, 1);
        let late = |clocks: &ClockRegistry, floor: &ezsdr_radio::replay::BookingFloor, at: TimePoint| (floor.floor.floor - root_of(clocks, at)) * 5;
        let (ml, ul) = (late(&pair.mock.clocks, &m_floor, booked.0), late(&pair.uhd.clocks, &u_floor, booked.1));
        assert_eq!((mock.errors[0].1, uhd.errors[0].1), (ml, ul), "{outcome}: `late_by_ns` is the shared floor's shortfall on each Provider, from its own decision tick");
        assert!((ml - ul).abs() <= 1_000, "{outcome}: the Providers' lateness differs by no more than their clocks' sub-sample phase: {ml} {ul}");
        if policy == DROP {
            assert!(mock.records.is_empty() && uhd.records.is_empty(), "a dropped repeat is not transmitted: {:?} {:?}", mock.records, uhd.records);
            continue;
        }
        assert_eq!((mock.records.len(), uhd.records.len()), (1, 1));
        let (m, u) = (&mock.records[0], &uhd.records[0]);
        assert_eq!(m.target.ticks_in(m.target.domain()).unwrap(), m_floor.floor.k, "the Mock's moved start is the shared floor's sample");
        assert_eq!(u.target.ticks_in(u.target.domain()).unwrap(), u_floor.floor.k, "the UHD Module's moved start is the shared floor's sample");
        let moved = |r: &ezsdr_kernel::stream::BurstRecord| r.target.ticks_in(r.target.domain()).unwrap() - r.requested_target.unwrap().ticks_in(r.target.domain()).unwrap();
        assert!((moved(m) - moved(u)).abs() <= 1, "the repeat moved by the same number of samples, to within the clocks' sub-sample phase: {m:?} {u:?}");
        assert!(moved(m) > 0 && m.late_by.is_some(), "{m:?}");
        for (events, record) in [(&ended.mock_events, m), (&ended.uhd_events, u)] {
            assert_eq!(events_of(events, ezsdr_radio::kinds::TIME_ERROR)[0].payload["starts_at"], serde_json::json!(record.target), "the event told the start the repeat had");
        }
        let late_ns = |r: &ezsdr_kernel::stream::BurstRecord| r.late_by.map(|d| d.ticks_in(d.domain()).unwrap());
        assert_eq!((late_ns(m), late_ns(u)), (Some(ml), Some(ul)), "each record's lateness is its event's `late_by_ns`");
    }
}

/// The reason of each `COMMAND_REJECTED` of a tx burst (not the rig's barrier).
fn tx_refusals(events: &[Event]) -> Vec<String> {
    tx_cancel_events(events).iter().map(|e| e.payload["reason"].as_str().unwrap().to_owned()).collect()
}

/// A booking the Replay radio refuses at admission, run on both: the refusing Action, then a valid repeat that must be served, then a Stop. Returns the ended pair.
fn refused_then_served(refused: impl FnOnce(&CancellationPair) -> (Action, Action)) -> (Ended, CancellationPair) {
    let mut pair = replay_pair(&[(1, 1000), (1, 1001)]);
    let wave = pair.ramp(1, 1000).clone();
    rsubmit(&mut pair, 321, 91, |pair| vec![refused(pair)]);
    rsubmit(&mut pair, 322, 92, |pair| vec![repeat_booking(pair, &wave, 130, SEND_ASAP)]);
    rsubmit(&mut pair, 323, 159, |_| vec![stop_both("tx/s0")]);
    end_replay(pair, 400)
}

fn assert_refused_then_served(ended: &Ended, mock_reason: &str, uhd_reason: &str) {
    let (mock, uhd) = (tx_refusals(&ended.mock_events), tx_refusals(&ended.uhd_events));
    assert_eq!((mock.len(), uhd.len()), (1, 1), "one refusal each: {mock:?} {uhd:?}");
    if !mock_reason.is_empty() {
        assert_eq!((mock[0].as_str(), uhd[0].as_str()), (mock_reason, uhd_reason));
    }
    assert_eq!(mock[0].split_once(": ").unwrap().1, uhd[0].split_once(": ").unwrap().1, "the two Providers word it alike but for their rule id");
    assert_eq!((tx_rejected_rows(&ended.mock, "ezsdr.radio.mock.rejected").len(), tx_rejected_rows(&ended.uhd, "ezsdr.radio.uhd.rejected").len()), (1, 1), "the refusal is a rejected row on both");
    // The next Action is served: the valid repeat is one burst at its `at` on both, and nothing else played.
    let (m, u) = (burst_records(&ended.mock, "ezsdr.radio.mock.bursts"), burst_records(&ended.uhd, "ezsdr.radio.uhd.bursts"));
    assert_eq!((m.len(), u.len()), (1, 1), "{m:?} {u:?}");
    assert_eq!((m[0].waveform_len, u[0].waveform_len), (Some(1000), Some(1000)));
}

/// S3 (RM-13, MR-16, UR-21): an odd length is refused at admission with the shared alignment text, before anything is uploaded, and the next Action is served. The rule ids differ (`MR-16`, `UR-21`) and the rest is `refusal_not_aligned`.
#[test]
fn rp_s3_parity_an_odd_repeat_is_refused_at_admission_alike() {
    let (ended, _pair) = refused_then_served(|pair| repeat_booking(pair, pair.ramp(1, 1001), 130, SEND_ASAP));
    let align = replay_plan().repeat_align_samples();
    assert_refused_then_served(&ended, &ezsdr_radio::replay::refusal_not_aligned("MR-16", 1001, align), &ezsdr_radio::replay::refusal_not_aligned("UR-21", 1001, align));
}

/// S4 (RM-13, MR-16, UR-21): a repeat over the share minus the zero region is refused by the length gate with the shared limit text, whatever bytes are held (the gate comes first on both), and the next Action is served.
/// The waveform is a reference whose `size_bytes` says `limit + 2` samples.
#[test]
fn rp_s4_parity_a_repeat_over_the_share_is_refused_at_admission_alike() {
    let limit = replay_plan().repeat_max_samples();
    let (ended, _pair) = refused_then_served(|pair| {
        let mut over = pair.waveform.clone();
        over.size_bytes = (limit + 2) * 8;
        repeat_booking(pair, &over, 130, SEND_ASAP)
    });
    assert_refused_then_served(&ended, &ezsdr_radio::replay::refusal_over_limit("MR-16", limit + 2, limit), &ezsdr_radio::replay::refusal_over_limit("UR-21", limit + 2, limit));
}

/// S5 (RM-12, RM-13, MR-16, UR-21): a finite burst (`send`, which compiles to `drop_and_flag`) on a Replay radio is refused at admission and the next Action is served. Both word it alike but for the rule id.
#[test]
fn rp_s5_parity_a_send_is_refused_at_admission_alike() {
    let (ended, _pair) = refused_then_served(|pair| {
        let mock_at = tx_sample_time(&pair.mock.clocks, 0, 0, pair.t0 + ms(130));
        let uhd_at = tx_sample_time(&pair.uhd.clocks, 0, 0, pair.uhd_t0 + ms(130));
        (tx_burst_action_with("tx/s0", pair.ramp(1, 1000), mock_at, DROP), tx_burst_action_with("tx/s0", pair.ramp(1, 1000), uhd_at, DROP))
    });
    assert_refused_then_served(&ended, "", "");
    assert!(tx_refusals(&ended.mock_events)[0].contains("transmits a repeat only"), "{:?}", tx_refusals(&ended.mock_events));
}

/// S6 (RM-37, MR-16, UR-21): a repeat switch on a Replay radio is refused at admission and the repeat that plays is unchanged. A repeat is booked first; the switch (the same Action with `radio.tx.start = switch`) is refused on both
/// with one wording but for the rule id, and the repeat goes on as one burst from its `at` until the Stop. Not compared: the Manifest's `switches` section (empty on both here, by the refusal).
#[test]
fn rp_s6_parity_a_switch_is_refused_and_the_playing_repeat_is_unchanged() {
    let mut pair = replay_pair(&[(1, 1000), (2, 1000)]);
    let (first, switch_to) = (pair.ramp(1, 1000).clone(), pair.ramp(2, 1000).clone());
    let mut booked = None;
    rsubmit(&mut pair, 331, 91, |pair| {
        let booking = repeat_booking(pair, &first, 130, SEND_ASAP);
        booked = Some((booked_at(&booking.0), booked_at(&booking.1)));
        vec![booking]
    });
    let booked = booked.unwrap();
    rsubmit(&mut pair, 332, 139, |pair| {
        let (mut mock, mut uhd) = repeat_booking(pair, &switch_to, 150, SEND_ASAP);
        for action in [&mut mock, &mut uhd] {
            if let Action::TxBurst { metadata, .. } = action {
                metadata.insert(key("radio.tx.start"), Value::Scalar(Scalar::from("switch")));
            }
        }
        vec![(mock, uhd)]
    });
    rsubmit(&mut pair, 333, 159, |_| vec![stop_both("tx/s0")]);
    let (ended, _pair) = end_replay(pair, 400);
    let (mock, uhd) = (tx_refusals(&ended.mock_events), tx_refusals(&ended.uhd_events));
    assert_eq!((mock.len(), uhd.len()), (1, 1), "{mock:?} {uhd:?}");
    assert!(mock[0].contains("does not switch a repeat") && uhd[0].contains("does not switch a repeat"), "{mock:?} {uhd:?}");
    assert_eq!(mock[0].split_once(": ").unwrap().1, uhd[0].split_once(": ").unwrap().1);
    assert_eq!((tx_rejected_rows(&ended.mock, "ezsdr.radio.mock.rejected").len(), tx_rejected_rows(&ended.uhd, "ezsdr.radio.uhd.rejected").len()), (1, 1));
    let (m, u) = (burst_records(&ended.mock, "ezsdr.radio.mock.bursts"), burst_records(&ended.uhd, "ezsdr.radio.uhd.bursts"));
    assert_eq!((m.len(), u.len()), (1, 1), "the first repeat plays on as one burst: {m:?} {u:?}");
    let first_hash = first.hash.clone();
    for (case, r, at) in [("Mock", &m[0], booked.0), ("UHD", &u[0], booked.1)] {
        assert_eq!(r.waveform_hash, Some(first_hash.clone()), "{case}: the first repeat's waveform, not the switch's");
        assert_eq!(r.target, at, "{case}: still starts at the first repeat's `at`, to the sample");
    }
}

/// S7 (RM-16, MR-25, UR-26): a Stop while the repeat is still uploading cancels it before it starts: a `rejected` row (and no `COMMAND_REJECTED`, no `TIME_ERROR`), no record, and nothing is played. The repeat is decided at 92 ms and its
/// upload runs to about 107 ms (the shared upload time); the Stop is decided at 100 ms. Not compared: the rows' text (`MR-25: cancelled by stop`, `UR-26: cancelled by Stop`: another rule id and another case), which is matched by the word.
#[test]
fn rp_s7_parity_a_stop_during_the_upload_cancels_the_repeat_before_it_starts() {
    let mut pair = replay_pair(&[(1, 1000)]);
    let wave = pair.ramp(1, 1000).clone();
    rsubmit(&mut pair, 341, 91, |pair| vec![repeat_booking(pair, &wave, 130, SEND_ASAP)]);
    let floor = replay_floor(&pair.mock.clocks, pair.t0 + ms(92), 1000, None, 1);
    let upload_end_ms = (floor.upload_ticks + ms(92)) / (ROOT_HZ / 1_000);
    assert!(upload_end_ms > 100, "the Stop at 100 ms falls inside the upload, which ends at {upload_end_ms} ms");
    rsubmit(&mut pair, 342, 99, |_| vec![stop_both("tx/s0")]);
    let (ended, _pair) = end_replay(pair, 300);
    for (case, events, instance, ns) in [("Mock", &ended.mock_events, &ended.mock, "ezsdr.radio.mock"), ("UHD", &ended.uhd_events, &ended.uhd, "ezsdr.radio.uhd")] {
        assert!(tx_refusals(events).is_empty(), "{case}: a cancellation is no COMMAND_REJECTED: {events:?}");
        assert!(events_of(events, ezsdr_radio::kinds::TIME_ERROR).is_empty(), "{case}");
        let rows = tx_rejected_rows(instance, &format!("{ns}.rejected"));
        assert_eq!(rows.len(), 1, "{case}: one rejected row: {rows:?}");
        assert!(rows[0]["reason"].as_str().unwrap().to_lowercase().contains("cancelled by stop"), "{case}: {rows:?}");
        assert!(manifest_rows(instance, &format!("{ns}.bursts")).is_empty(), "{case}: nothing was transmitted");
    }
    assert_eq!(mock_tx_blocks(&ended.mock), 0, "the Mock transmitted no block");
    // The UHD Module's own rows: the Stop met the booking mid-upload (no `upload` row is written until the last send lands), so it ended `cancelled` without a play (S1 shows the rows of a repeat that plays).
    let replay_rows = manifest_rows(&ended.uhd, "ezsdr.radio.uhd.replay");
    let end = replay_rows.iter().filter(|row| row["row"] == "end").collect::<Vec<_>>();
    assert_eq!(replay_rows.iter().filter(|row| row["row"] == "upload" || row["row"] == "issue").count(), 0, "UHD: not uploaded, not issued: {replay_rows:?}");
    assert_eq!(end.len(), 1, "UHD: one `end` row: {replay_rows:?}");
    assert_eq!((end[0]["cause"].as_str(), end[0]["radiated"].as_bool()), (Some("cancelled"), Some(false)), "UHD: a `cancelled` end, nothing radiated: {replay_rows:?}");
}

/// S8 (RM-16, RM-40; MR-43, UR-28, RC1): a Stop during play ends the record inside the shared bound `max(s, at) + W(rate)`, `s` the Stop's decision and `W` from `stop_window_ticks` (here 84.752 ms at 1 MS/s). Each Provider records a different
/// instant, by design: the Mock has no device and ends the record at its model, the sample at or after the bound; the UHD Module ends it at the radio's UNDERFLOW tick that confirms the Stop (`end_tick` of the replay `end` row), which is
/// after `s` plus the device's own `T` and the samples held, so inside the bound. Compared: both ends are in `[s, bound]` (the Mock's to the sample at or after the bound), the record's end is a whole sample at or after the UHD's `end_tick`, `wraps` counts whole periods, no
/// run `TX_UNDERFLOW`. Run with the Fake's `T` at 0 and at 5 ms, which puts the UHD end about 71.6 ms after `s`, inside the 84.75 ms bound (the edge itself is not exercised: the Fake holds 66 560 samples, the terms 74 752). The UHD Module's own Stop bound (`tx_stop_applied`) is
/// the rule's `s + W` from its receipt, to the sample, its end is observed, and the device is not marked lost.
#[test]
fn rp_s8_parity_a_stop_during_play_ends_inside_the_shared_bound() {
    // 5 ms, the order of B6's measured device overhead: the Fake's `T` must leave room, inside the rule's 10 ms, for the owner's own poll step, or the zero play's ACK misses the bound and the port is left unusable (2c-1 fix round).
    for t_ns in [0, 5_000_000] {
        let mut pair = replay_pair_with(&[(1, 1000)], replay_fake_with_t(t_ns));
        let wave = pair.ramp(1, 1000).clone();
        rsubmit(&mut pair, 351, 91, |pair| vec![repeat_booking(pair, &wave, 130, SEND_ASAP)]);
        rsubmit(&mut pair, 352, 159, |_| vec![stop_both("tx/s0")]);
        let (ended, pair) = end_replay(pair, 500);
        let w = replay_window_1msps();
        let (m, u) = (burst_records(&ended.mock, "ezsdr.radio.mock.bursts"), burst_records(&ended.uhd, "ezsdr.radio.uhd.bursts"));
        assert_eq!((m.len(), u.len()), (1, 1), "T = {t_ns}: {m:?} {u:?}");
        let (s_mock, s_uhd) = (pair.t0 + ms(160), pair.uhd_t0 + ms(160));
        let (m_end, u_end) = (record_end(&pair.mock.clocks, &m[0]), record_end(&pair.uhd.clocks, &u[0]));
        let sample = 200;
        assert!(m_end >= s_mock + w && m_end < s_mock + w + sample, "T = {t_ns}: the Mock ends at the sample at or after the bound: {} vs {}", m_end - s_mock, w);
        let end_row = manifest_rows(&ended.uhd, "ezsdr.radio.uhd.replay").into_iter().find(|row| row["row"] == "end").expect("an end row");
        let u_tick = end_row["end_tick"].as_i64().unwrap();
        assert_eq!((end_row["cause"].as_str(), end_row["radiated"].as_bool()), (Some("stop"), Some(true)), "{end_row:?}");
        assert!(u_tick >= s_uhd && u_tick <= s_uhd + w, "T = {t_ns}: the UNDERFLOW tick {} is inside the bound {}", u_tick - s_uhd, w);
        assert!(u_end >= u_tick && u_end < u_tick + sample && u_end <= s_uhd + w + sample, "T = {t_ns}: the record ends at the sample at or after the UNDERFLOW tick: {u_end} {u_tick}");
        // The Fake's `T` is observed: the UNDERFLOW comes after the delay and the samples the radio still emits (the Fake's 66 560 samples, 66.56 ms at 1 MS/s).
        let held = 66_560 * sample;
        assert!(u_tick - s_uhd >= t_ns * ROOT_HZ / 1_000_000_000 + held, "T = {t_ns}: the Fake's T is in the end: {}", u_tick - s_uhd);
        assert_eq!(end_row["end_kind"].as_str(), Some("observed"), "T = {t_ns}: the end was read from the UNDERFLOW: {end_row:?}");
        assert!(!pair.uhd.device.marked_lost(), "T = {t_ns}: the Stop was confirmed in time, so the port is usable and the device is not marked lost");
        let applied: Vec<_> = manifest_rows(&ended.uhd, "ezsdr.radio.uhd.timing").into_iter().filter(|row| row["what"] == "tx_stop_applied").collect();
        assert_eq!(applied.len(), 1, "{applied:?}");
        // The Stop's receipt is the UHD control thread's own clock read, a few ticks after the push's instant (`rsubmit`): the bound is the shared rule's `s + W` from that receipt.
        let s_receipt = applied[0]["at"].as_i64().unwrap();
        assert!(s_receipt >= s_uhd && s_receipt < s_uhd + ms(1), "T = {t_ns}: the receipt {} follows the push", s_receipt - s_uhd);
        let bound = applied[0]["bound"].as_i64().unwrap();
        assert!(
            bound >= s_receipt + w && bound < s_receipt + w + sample,
            "T = {t_ns}: the UHD Module's Stop bound is the shared rule's `s + W` (to the sample at or after it, as the Mock's end is): {applied:?}"
        );
        for (case, r) in [("Mock", &m[0]), ("UHD", &u[0])] {
            assert_eq!(r.wraps, r.samples / 1000, "{case}: {r:?}");
            assert_eq!(r.end, ezsdr_kernel::stream::BurstEnd::Stop, "{case}");
        }
        for (case, events) in [("Mock", &ended.mock_events), ("UHD", &ended.uhd_events)] {
            assert!(events_of(events, ezsdr_radio::kinds::TX_UNDERFLOW).is_empty(), "{case}: the Stop's UNDERFLOW is not a run underflow: {events:?}");
        }
    }
}

/// F2 (RM-16, RM-40; MR-43, UR-28b): at 1 MS/s a Stop's bound is the rate-scaled `s + W`, W = 84.752 ms, not the host's 10 ms, and a booking decided right after the Stop starts no earlier than that bound plus its upload and the lead. A repeat plays from 130 ms and is Stopped
/// at 160 ms; a repeat of the same waveform is booked at `s + 10 ms + 5 samples`, the old bound (`at_or_after(s + T) + 5`), decided at 162 ms. Compared: on each Provider the booking is late (`TIME_ERROR` with the Spec's policy, `send_asap` or `drop`, and `late_by_ns`), its moved
/// start is the shared floor's sample for that Provider's own Stop instant (`booking_floor` with the Stop term `s + W`: the Mock's `s` is its decision, 160 ms, and the UHD Module's the control thread's receipt, `tx_stop_applied`'s `at`, a few ticks later), and
/// `late_by` of the record equals the event's and the oracle's (the floor less the requested sample's instant). This pins the UHD Module's Stop bound from above (a bound that includes the owner's in-flight term twice would move the start later) as S8 pins the end. Not
/// compared exactly between the Providers: the `late_by_ns` and the moved sample. The two stream clocks have different sub-sample phases (the requested sample's instant differs by up to a sample) and the UHD receipt is a few ticks after the push (the Stop term enters
/// the floor unrounded, `start_floor`), so each is asserted against the rule with its own clock and `s`, and the moved samples may differ by one.
#[test]
fn rp_f2_parity_a_booking_after_a_stop_waits_for_the_rate_scaled_bound_alike() {
    let w = replay_window_1msps();
    for policy in [SEND_ASAP, DROP] {
        let mut pair = replay_pair(&[(1, 1000)]);
        let wave = pair.ramp(1, 1000).clone();
        rsubmit(&mut pair, 361, 91, |pair| vec![repeat_booking(pair, &wave, 130, SEND_ASAP)]);
        rsubmit(&mut pair, 362, 159, |_| vec![stop_both("tx/s0")]);
        let mut booked = None;
        rsubmit(&mut pair, 363, 161, |pair| {
            // The old bound: `at_or_after(s + T) + 5` samples (host radio, `Control` Stop bound), five samples after the sample at or after `s + 10 ms`.
            let (mock_at, uhd_at) = (tx_samples_after(&pair.mock.clocks, 0, pair.t0 + ms(170), 5), tx_samples_after(&pair.uhd.clocks, 0, pair.uhd_t0 + ms(170), 5));
            booked = Some((mock_at, uhd_at));
            vec![(tx_repeat_action(&wave, mock_at, policy), tx_repeat_action(&wave, uhd_at, policy))]
        });
        let booked = booked.unwrap();
        rsubmit(&mut pair, 364, 399, |_| vec![stop_both("tx/s0")]);
        let (ended, pair) = end_replay(pair, 600);
        let (m_stop, u_stop) = (pair.t0 + ms(160), uhd_first_stop_receipt(&ended.uhd));
        assert!(u_stop >= pair.uhd_t0 + ms(160) && u_stop < pair.uhd_t0 + ms(161), "the UHD receipt follows its push: {}", u_stop - pair.uhd_t0);
        let (m_floor, u_floor) = (replay_floor(&pair.mock.clocks, pair.t0 + ms(162), 1000, Some(m_stop + w), 1), replay_floor(&pair.uhd.clocks, pair.uhd_t0 + ms(162), 1000, Some(u_stop + w), 1));
        let outcome = if policy == SEND_ASAP { "send_asap" } else { "drop" };
        let (mock, uhd) = (early(&ended.mock_events, &ended.mock, "mock"), early(&ended.uhd_events, &ended.uhd, "uhd"));
        // Late on both, by the rate-scaled bound: the old bound's sample is before each floor, and the floor is after `s + W`.
        for (case, at, floor, stop) in [("Mock", booked.0, &m_floor, m_stop), ("UHD", booked.1, &u_floor, u_stop)] {
            assert!(at.ticks_in(at.domain()).unwrap() < floor.floor.k, "{outcome} {case}: the old bound is before the floor");
            assert!(floor.floor.floor > stop + w, "{outcome} {case}: the floor is after s + W, with the upload and the lead");
        }
        for (case, early) in [("Mock", &mock), ("UHD", &uhd)] {
            assert_eq!(early.errors.len(), 1, "{outcome} {case}: one late booking: {early:?}");
            assert_eq!(early.errors[0].0, outcome, "{outcome} {case}");
            assert!(early.errors[0].1 > 0, "{outcome} {case}");
        }
        let (ml, ul) = (mock.errors[0].1, uhd.errors[0].1);
        // `late_by_ns` is the unrounded floor less the instant of the sample the booking asked for, on that Provider's own clock: exactly the oracle's, at 5 ns a root tick.
        let oracle = |clocks: &ClockRegistry, floor: &ezsdr_radio::replay::BookingFloor, at: TimePoint| (floor.floor.floor - root_of(clocks, at)) * 5;
        assert_eq!((ml, ul), (oracle(&pair.mock.clocks, &m_floor, booked.0), oracle(&pair.uhd.clocks, &u_floor, booked.1)), "{outcome}: late_by_ns is the shared floor's shortfall on each Provider");
        if policy == DROP {
            assert!(mock.records.len() == 1 && uhd.records.len() == 1, "{outcome}: only the first repeat was transmitted: {:?} {:?}", mock.records, uhd.records);
            assert_eq!((mock.dropped_rows, uhd.dropped_rows), (1, 1));
            continue;
        }
        assert_eq!((mock.records.len(), uhd.records.len()), (2, 2), "{:?} {:?}", mock.records, uhd.records);
        let (m, u) = (&mock.records[1], &uhd.records[1]);
        assert_eq!(m.target.ticks_in(m.target.domain()).unwrap(), m_floor.floor.k, "the Mock starts at the shared floor's sample");
        assert_eq!(u.target.ticks_in(u.target.domain()).unwrap(), u_floor.floor.k, "the UHD Module starts at the shared floor's sample");
        assert_eq!((m.requested_target, u.requested_target), (Some(booked.0), Some(booked.1)));
        let late_ns = |r: &ezsdr_kernel::stream::BurstRecord| r.late_by.map(|d| d.ticks_in(d.domain()).unwrap());
        assert_eq!((late_ns(m), late_ns(u)), (Some(ml), Some(ul)), "each record's lateness is its event's");
        let moved = |r: &ezsdr_kernel::stream::BurstRecord| r.target.ticks_in(r.target.domain()).unwrap() - r.requested_target.unwrap().ticks_in(r.target.domain()).unwrap();
        assert!((moved(m) - moved(u)).abs() <= 1, "the repeat moved by the same number of samples, to within the receipt's sub-sample offset: {m:?} {u:?}");
    }
}

/// F3 (RM-13, RM-40; MR-43, UR-28b): at 200 MS/s on a 10 GbE link a 2-sample repeat is uploaded as its tiling, 8 192 samples (32 768 bytes), not its 8 raw bytes. Compared: the earliest start of the booking (`booking_floor` of the tiled bytes, decided at 92 ms; the raw
/// bytes would put it 17 242 samples earlier) by two bookings per Provider with the Spec's `drop`, one `MARGIN` samples before the Mock's and the UHD Module's own floor (late: the same `TIME_ERROR`, a `late_by_ns` of about the margin on both, a rejected row, no
/// record) and one `MARGIN` after (on time: no error, one record at the booked sample with `waveform_len` 2 on both); and the UHD Module's `upload` row, which carries the tiled bytes (`tile_samples` of the share: 8 192 samples at 4 bytes). The margin is not one sample
/// because at 200 MS/s a sample is one root tick and the UHD control thread's receipt is a few ticks after the push (`rsubmit`), which moves its floor by as many samples; it is far smaller than the 17 242 samples that tell the tiling from the raw bytes. Not compared:
/// a tiled length on the Mock, which has no upload row (what it uploads is in its floor).
#[test]
fn rp_f3_parity_a_two_sample_repeat_at_200_msps_is_uploaded_as_its_tiling_alike() {
    const MARGIN: i64 = 1_000;
    let share = replay_plan().repeat_max_samples();
    assert_eq!(ezsdr_radio::replay::tile_samples(2, share), Some(8_192), "the rule's tiling");
    for offset in [-MARGIN, MARGIN] {
        let mut pair = replay_pair_at_200msps(&[(1, 2)]);
        let wave = pair.ramp(1, 2).clone();
        let (m_floor, u_floor) = (replay_floor(&pair.mock.clocks, pair.t0 + ms(92), 2, None, 10), replay_floor(&pair.uhd.clocks, pair.uhd_t0 + ms(92), 2, None, 10));
        let raw = ezsdr_radio::replay::upload_ns(&ezsdr_radio::x3xx::replay_terms(10), 8);
        assert!(m_floor.upload_ticks > raw * ROOT_HZ / 1_000_000_000 + 10_000, "the upload is the tiling's, not the raw 8 bytes': {} ticks", m_floor.upload_ticks);
        let (m_domain, u_domain) = (tx_sample_time(&pair.mock.clocks, 0, 0, 0).domain(), tx_sample_time(&pair.uhd.clocks, 0, 0, 0).domain());
        let (m_at, u_at) = (TimePoint::new(m_domain, m_floor.floor.k + offset), TimePoint::new(u_domain, u_floor.floor.k + offset));
        rsubmit(&mut pair, 371, 91, |_| vec![(tx_repeat_action(&wave, m_at, DROP), tx_repeat_action(&wave, u_at, DROP))]);
        rsubmit(&mut pair, 372, 199, |_| vec![stop_both("tx/s0")]);
        let (ended, _pair) = end_replay(pair, 400);
        let (mock, uhd) = (early(&ended.mock_events, &ended.mock, "mock"), early(&ended.uhd_events, &ended.uhd, "uhd"));
        if offset < 0 {
            assert_eq!((mock.errors.len(), uhd.errors.len(), mock.dropped_rows, uhd.dropped_rows), (1, 1, 1, 1), "{MARGIN} samples before the floor is late: {mock:?} {uhd:?}");
            assert_eq!((mock.errors[0].0.as_str(), uhd.errors[0].0.as_str()), ("drop", "drop"));
            // 5 ns a sample: `MARGIN` samples, exactly on the Mock, to within the receipt's few ticks on the UHD Module.
            let late = |e: &Early| e.errors[0].1;
            assert!(late(&mock) == 5 * MARGIN && (late(&uhd) - 5 * MARGIN).abs() <= 25, "late_by_ns: {mock:?} {uhd:?}");
            assert!(mock.records.is_empty() && uhd.records.is_empty());
            continue;
        }
        assert!(mock.errors.is_empty() && uhd.errors.is_empty() && mock.dropped_rows == 0 && uhd.dropped_rows == 0, "{MARGIN} samples after the floor is on time: {mock:?} {uhd:?}");
        assert_eq!((mock.records.len(), uhd.records.len()), (1, 1));
        assert_eq!((mock.records[0].target, uhd.records[0].target), (m_at, u_at));
        assert_eq!((mock.records[0].waveform_len, uhd.records[0].waveform_len), (Some(2), Some(2)), "the record names the repeat's own length");
        let upload = manifest_rows(&ended.uhd, "ezsdr.radio.uhd.replay").into_iter().find(|row| row["row"] == "upload").expect("an upload row");
        assert_eq!(upload["bytes"].as_u64(), Some(8_192 * 4), "UHD: the upload row carries the tiling: {upload:?}");
    }
}

/// F5 (RM-16, RM-40, UR-26; MR-43): a Stop between a repeat's issue and its `at` still lets the repeat radiate, and the record is `[at, the end the Stop confirms)` within the bound `max(s, at) + W` (here `at + W`, from `at`, not from the earlier `s`); the issue
/// edge is the shared rule's `unissued(at, issue lead, s)`, the lead from `replay_terms` (5 ms today). A repeat booked for 300 ms (decided at 92 ms); a Stop decided 1 ms before the edge cancels it, one 1 ms after it does not. Before the edge, compared: a rejected row and no
/// record on both; on the UHD Module the Stop left no radiating bound (`tx_stop_applied`'s `bound` is its `at`) and its `replay` rows are one `upload`, no `issue`, one `end` that is `cancelled` and not radiated; and a booking decided right after the Stop (at 340 ms)
/// meets no Stop bound on either Provider: on time, one record at its sample (a Stop that wrongly counted as radiating would hold the stream to `at + W` and make it late). After the edge, compared: one record whose target is the booked sample, a Stop end,
/// no run `TX_UNDERFLOW`, an end in `[at, at + W]` (the Mock's the sample at or after the bound, the UHD Module's the UNDERFLOW tick that confirms the Stop, as S8, at least the Fake's held samples after `at`), and for the UHD Module its `tx_stop_applied` bound counted from
/// `at` and an observed `stop` end that radiated. Not compared: the instants of the two ends (the Mock records its model, the UHD Module the radio's), as in S8.
#[test]
fn rp_f5_parity_a_stop_between_issue_and_at_records_from_at_to_the_confirmation() {
    let w = replay_window_1msps();
    let edge_ms = 300 - ezsdr_radio::x3xx::replay_terms(1).tx_issue_lead_ns / 1_000_000;
    for (decided_ms, issued, follow_up) in [(edge_ms - 1, false, false), (edge_ms - 1, false, true), (edge_ms + 1, true, false)] {
        let mut pair = replay_pair(&[(1, 1000)]);
        let wave = pair.ramp(1, 1000).clone();
        let mut booked = None;
        rsubmit(&mut pair, 381, 91, |pair| {
            let booking = repeat_booking(pair, &wave, 300, SEND_ASAP);
            booked = Some((booked_at(&booking.0), booked_at(&booking.1)));
            vec![booking]
        });
        let booked = booked.unwrap();
        rsubmit(&mut pair, 382, decided_ms - 1, |_| vec![stop_both("tx/s0")]);
        let mut later = None;
        if follow_up {
            rsubmit(&mut pair, 383, decided_ms, |pair| {
                let booking = repeat_booking(pair, &wave, 340, SEND_ASAP);
                later = Some((booked_at(&booking.0), booked_at(&booking.1)));
                vec![booking]
            });
            rsubmit(&mut pair, 384, 399, |_| vec![stop_both("tx/s0")]);
        }
        let (ended, pair) = end_replay(pair, 700);
        let (mock, uhd) = (early(&ended.mock_events, &ended.mock, "mock"), early(&ended.uhd_events, &ended.uhd, "uhd"));
        for (case, events) in [("Mock", &ended.mock_events), ("UHD", &ended.uhd_events)] {
            assert!(events_of(events, ezsdr_radio::kinds::TIME_ERROR).is_empty() && tx_refusals(events).is_empty(), "{case}, Stop at {decided_ms}: {events:?}");
            assert!(events_of(events, ezsdr_radio::kinds::TX_UNDERFLOW).is_empty(), "{case}: no run underflow");
        }
        let applied: Vec<_> = manifest_rows(&ended.uhd, "ezsdr.radio.uhd.timing").into_iter().filter(|row| row["what"] == "tx_stop_applied").collect();
        let replay_rows = manifest_rows(&ended.uhd, "ezsdr.radio.uhd.replay");
        let end_rows = replay_rows.iter().filter(|row| row["row"] == "end").collect::<Vec<_>>();
        assert_eq!(applied.len(), if follow_up { 2 } else { 1 }, "{applied:?}");
        if !issued {
            let rows = (tx_rejected_rows(&ended.mock, "ezsdr.radio.mock.rejected"), tx_rejected_rows(&ended.uhd, "ezsdr.radio.uhd.rejected"));
            assert_eq!((rows.0.len(), rows.1.len()), (1, 1), "Stop at {decided_ms}, before the issue edge: cancelled: {rows:?}");
            assert_eq!(applied[0]["bound"], applied[0]["at"], "UHD: a Stop that cancelled an unissued repeat leaves no radiating bound: {applied:?}");
            if !follow_up {
                assert!(mock.records.is_empty() && uhd.records.is_empty(), "Stop at {decided_ms}, before the issue edge: nothing played: {mock:?} {uhd:?}");
                let count = |row: &str| replay_rows.iter().filter(|r| r["row"] == row).count();
                assert_eq!((count("upload"), count("issue"), count("end")), (1, 0, 1), "UHD: uploaded, never issued, ended: {replay_rows:?}");
                assert_eq!((end_rows[0]["cause"].as_str(), end_rows[0]["radiated"].as_bool()), (Some("cancelled"), Some(false)), "{end_rows:?}");
                continue;
            }
            let later = later.unwrap();
            assert_eq!((mock.records.len(), uhd.records.len()), (1, 1), "the booking after the cancelling Stop plays: {mock:?} {uhd:?}");
            assert_eq!((mock.records[0].target, uhd.records[0].target), later, "it starts at its booked sample, meeting no Stop bound");
            continue;
        }
        assert_eq!((mock.records.len(), uhd.records.len()), (1, 1), "Stop at {decided_ms}, after the issue edge: the repeat radiates: {mock:?} {uhd:?}");
        let (m, u) = (&mock.records[0], &uhd.records[0]);
        assert_eq!((m.target, u.target), booked, "each record starts at the booked sample");
        assert_eq!((m.end, u.end), (ezsdr_kernel::stream::BurstEnd::Stop, ezsdr_kernel::stream::BurstEnd::Stop));
        let sample = 200;
        let (m_at, u_at) = (root_of(&pair.mock.clocks, booked.0), root_of(&pair.uhd.clocks, booked.1));
        let (m_end, u_end) = (record_end(&pair.mock.clocks, m), record_end(&pair.uhd.clocks, u));
        assert!(m_end >= m_at + w && m_end < m_at + w + sample, "the Mock's record ends at the sample at or after `at + W`: {} vs {w}", m_end - m_at);
        assert_eq!(end_rows.len(), 1, "{replay_rows:?}");
        let end_row = end_rows[0];
        let u_tick = end_row["end_tick"].as_i64().unwrap();
        assert_eq!((end_row["cause"].as_str(), end_row["radiated"].as_bool(), end_row["end_kind"].as_str()), (Some("stop"), Some(true), Some("observed")), "{end_row:?}");
        assert!(!pair.uhd.device.marked_lost(), "the Stop was confirmed in time");
        // The Fake radiates its held 66 560 samples from `at` before the UNDERFLOW (as S8).
        assert!(u_tick >= u_at + 66_560 * sample && u_tick <= u_at + w, "UHD: the UNDERFLOW tick {} after `at` is inside `[held, bound {w}]`", u_tick - u_at);
        assert!(u_end >= u_tick && u_end < u_tick + sample, "UHD: the record ends at the sample at or after the UNDERFLOW tick");
        assert_eq!(applied.len(), 1, "{applied:?}");
        let bound = applied[0]["bound"].as_i64().unwrap();
        assert!(bound >= u_at + w && bound < u_at + w + sample, "UHD: the Stop bound counts from `at`, not from the earlier `s`: {applied:?}");
    }
}

/// `replay_pair` for a 200 MS/s transmit stream on a 10 GbE link (RM-32): the only configuration in which a 2-sample repeat's tiling is a large share of its floor.
fn replay_pair_at_200msps(ramps: &[(u8, usize)]) -> CancellationPair {
    let mut selector = replay_selector();
    selector.insert(Ident::parse("link_gbps").unwrap(), Value::List(vec![Scalar::from(10)]));
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(200e6).unwrap()))];
    CancellationPair::new_with(selector, &constraints, &["rx0"], replay_fake_link(10), BTreeMap::new(), ramps)
}

// ---------------------------------------------------------------- note 55 step B3: RM-41, the bound on a transmit stream's booked generated bytes

/// A generated waveform of `samples` one-channel samples (RS-44b): the Kernel's reference to it and the bytes a `Dispatched` carries.
fn rm41_generated(samples: usize) -> (ezsdr_kernel::event::WaveformRef, ezsdr_kernel::module_api::GeneratedWaveform) {
    let bytes: Vec<u8> = (0..samples).flat_map(|i| [(0.25 + i as f32 / 10_000.0).to_le_bytes(), 0f32.to_le_bytes()].concat()).collect();
    (ezsdr_kernel::event::WaveformRef::Generated { size_bytes: bytes.len() as u64, hash: Some(ContentHash::of_bytes(&bytes)) }, ezsdr_kernel::module_api::GeneratedWaveform::new(bytes))
}

/// What RM-41 charges a generated booking of `samples` one-channel samples that has none played: its cf32 bytes and [`ezsdr_radio::staging::BOOKING_CHARGE`].
fn rm41_charge(samples: u64) -> i64 {
    (8 * samples + ezsdr_radio::staging::BOOKING_CHARGE) as i64
}

/// A pair on one transmit stream (1 MS/s) whose binding sets `tx_booked_bytes` to `bound`.
fn rm41_pair(bound: i64) -> CancellationPair {
    rm41_pair_rows(bound, None)
}

fn rm41_pair_rows(bound: i64, rows: Option<i64>) -> CancellationPair {
    rm41_pair_with(bound, rows, &["0:A:ubx:0"], vec![("radio.tx.c0.stream", eq(Scalar::from(0)))])
}

/// The same on a transmit layout of the caller's: `tx` elements and the stream constraints.
fn rm41_pair_with(bound: i64, rows: Option<i64>, tx: &[&str], tx_constraints: Vec<(&'static str, Constraint)>) -> CancellationPair {
    let mut selector = selector(&["0:A:ubx:0"], tx);
    if let Some(rows) = rows {
        selector.insert(Ident::parse("record_rows_per_kind").unwrap(), Value::Scalar(Scalar::from(rows)));
    }
    selector.insert(Ident::parse("tx_booked_bytes").unwrap(), Value::Scalar(Scalar::from(bound)));
    let constraints: Vec<_> = [("radio.rx.c0.stream", eq(Scalar::from(0)))].into_iter().chain(tx_constraints).collect();
    CancellationPair::new(selector, &constraints, &["rx0"], FakeConfig::default(), BTreeMap::new())
}

/// Both Providers receive, at `receipt` root ticks from their T0, one generated burst per `(target ticks from T0, samples)` of `bursts` on `node`, and judge them there.
fn rm41_submit(pair: &mut CancellationPair, token: u64, receipt: i64, node: &str, bursts: &[(i64, usize)]) {
    pair.mock.step(pair.t0 + receipt);
    pair.uhd.wait_until(pair.uhd_t0 + receipt);
    for (target, samples) in bursts {
        let (reference, generated) = rm41_generated(*samples);
        let action = |clocks: &ClockRegistry, t0: i64| Action::TxBurst {
            target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: node.to_owned() },
            waveform: reference.clone(),
            repeat: false,
            at: ezsdr_kernel::time::AbsoluteDeadline::new(tx_sample_time(clocks, usize::from(node.ends_with("s1")), 0, t0 + target)),
            requested_at: None,
            late_policy: ezsdr_kernel::stream::LatePolicy::DropAndFlag,
            metadata: BTreeMap::new(),
        };
        pair.mock.actions.actions.push((action(&pair.mock.clocks, pair.t0), false, Some(generated.clone())));
        pair.uhd.actions.actions.push((action(&pair.uhd.clocks, pair.uhd_t0), false, Some(generated)));
    }
    pair.mock.step(pair.t0 + receipt);
    pair.uhd_barrier(token);
}

/// The RM-41 refusal events of a Run: `(Action id, reason)`.
fn rm41_refusals(events: &[Event]) -> Vec<(u64, String)> {
    events
        .iter()
        .filter(|event| {
            event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED && event.payload["kind"] == "tx_burst" && event.payload["reason"].as_str().is_some_and(|reason| reason.starts_with("RM-41:"))
        })
        .map(|event| (event.payload["action"].as_u64().expect("a refusal at receipt names its Action"), event.payload["reason"].as_str().unwrap().to_owned()))
        .collect()
}

fn rm41_text(held: i64, bound: i64) -> String {
    format!("RM-41: the stream already holds {held} bytes of generated bookings not yet played (each charged its cf32 bytes plus 1 KiB); the bound is {bound}")
}

#[test]
fn s9_parity_rm_41_refuses_the_same_actions_with_the_same_reason() {
    // S9, S17 (RM-41, MR-16, UR-21): the bound is three bookings' charge; five 100-sample generated bursts are booked ahead of both clocks. The third crosses the bound and is accepted,
    // the fourth and fifth are refused at receipt with their ids on both Providers: the same ids, `RM-41:` as the rule, the same text with the same held figure, a `rejected` row each.
    let (charge, bound) = (rm41_charge(100), 3 * rm41_charge(100));
    let mut pair = rm41_pair(bound);
    let (mock_id, uhd_id) = next_ids(&pair);
    let bursts: Vec<(i64, usize)> = (0..5).map(|i| (ms(20 + 2 * i), 100)).collect();
    rm41_submit(&mut pair, 201, ms(6), "tx/s0", &bursts);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(100));
    pair.mock.step(pair.t0 + ms(100));
    let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
    let want = |first: u64| vec![(first + 3, rm41_text(3 * charge, bound)), (first + 4, rm41_text(3 * charge, bound))];
    assert_eq!(rm41_refusals(&mock_events), want(mock_id), "the Mock");
    assert_eq!(rm41_refusals(&uhd_events), want(uhd_id), "UHD");
    // The refusals of RM-41 are the only refusals: a stream below its bound is judged by RM-15 alone.
    assert_eq!(tx_cancel_events(&mock_events).len(), 2);
    assert_eq!(tx_cancel_events(&uhd_events).len(), 2);
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    for (instance, source) in [(&mock, "mock"), (&uhd, "uhd")] {
        let rejected = tx_rejected_rows(instance, &format!("ezsdr.radio.{source}.rejected"));
        assert_eq!(rejected.iter().map(|row| row["reason"].as_str().unwrap().to_owned()).collect::<Vec<_>>(), vec![rm41_text(3 * charge, bound); 2], "{source}: a rejected row each");
        assert_eq!(manifest_rows(instance, &format!("ezsdr.radio.{source}.bursts")).len(), 3, "{source}: the three accepted bursts were sent");
    }
}

#[test]
fn s17_parity_rm_41_the_second_refusal_is_counted_not_listed_at_one_row_a_kind() {
    // S17 (RM-41, RM-42): with `record_rows_per_kind` 1 the first RM-41 refusal is a `rejected` row and the second is counted in `record_bound.omitted`, on both Providers.
    let bound = 3 * rm41_charge(100);
    let mut pair = rm41_pair_rows(bound, Some(1));
    let bursts: Vec<(i64, usize)> = (0..5).map(|i| (ms(20 + 2 * i), 100)).collect();
    rm41_submit(&mut pair, 201, ms(6), "tx/s0", &bursts);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(100));
    pair.mock.step(pair.t0 + ms(100));
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    for (instance, source) in [(&mock, "mock"), (&uhd, "uhd")] {
        let section = |name: &str| instance.sections[&Namespace::parse(&format!("ezsdr.radio.{source}.{name}")).unwrap()].clone();
        let listed: Vec<_> = section("rejected").as_array().unwrap().iter().filter(|row| row["kind"] == "tx_burst").cloned().collect();
        assert_eq!(listed.len(), 1, "{source}: one row listed");
        assert_eq!(section("record_bound")["omitted"]["rejected"], serde_json::json!({ "tx_burst:RM-41": 1 }), "{source}: the second refusal counted");
        assert_eq!(section("limits")["record_rows_per_kind"], 1, "{source}");
    }
}

#[test]
fn d4_parity_rm_41_two_channels_weigh_twice_and_two_streams_hold_apart() {
    // D4f (RM-41, RM-13): a 100-sample burst on a stream of two channels is 1 600 bytes, so one booking at the bound 2 000 fills it (a Provider counting one channel holds 1 824 and accepts the second).
    // D4c: with the bound at one one-channel booking, stream 0 refuses its second booking and stream 1, which holds nothing, accepts its first.
    let (stereo_held, mono) = (16 * 100 + ezsdr_radio::staging::BOOKING_CHARGE as i64, rm41_charge(100));
    let mut pair = rm41_pair_with(2_000, None, &["0:A:ubx:0", "0:B:ubx:0"], vec![("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(0)))]);
    let (mock_id, uhd_id) = next_ids(&pair);
    rm41_submit(&mut pair, 201, ms(6), "tx/s0", &[(ms(20), 200), (ms(30), 200)]);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(60));
    pair.mock.step(pair.t0 + ms(60));
    let want = |first: u64| vec![(first + 1, rm41_text(stereo_held, 2_000))];
    assert_eq!(rm41_refusals(&pair.mock.events()), want(mock_id), "two channels, the Mock");
    assert_eq!(rm41_refusals(&pair.uhd.events()), want(uhd_id), "two channels, UHD");
    let mut pair = rm41_pair_with(mono, None, &["0:A:ubx:0", "0:B:ubx:0"], tx_two().into_iter().filter(|(key, _)| key.contains("stream")).collect());
    let (mock_id, uhd_id) = next_ids(&pair);
    rm41_submit(&mut pair, 201, ms(6), "tx/s0", &[(ms(20), 100), (ms(30), 100)]);
    rm41_submit(&mut pair, 202, ms(7), "tx/s1", &[(ms(40), 100)]);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(60));
    pair.mock.step(pair.t0 + ms(60));
    let want = |first: u64| vec![(first + 1, rm41_text(mono, mono))];
    assert_eq!(rm41_refusals(&pair.mock.events()), want(mock_id), "two streams, the Mock");
    assert_eq!(rm41_refusals(&pair.uhd.events()), want(uhd_id), "two streams, UHD");
}

#[test]
fn s9b_parity_rm_41_a_stop_frees_the_bytes_on_both() {
    // S9b (RM-41, RM-16): the stream is full of three bookings; a Stop at 12 ms cancels the bookings it precedes, so a generated burst booked after it is accepted on both
    // Providers, where without the Stop it would be refused.
    let bound = 3 * rm41_charge(100);
    let mut pair = rm41_pair(bound);
    let bursts: Vec<(i64, usize)> = (0..3).map(|i| (ms(20 + 2 * i), 100)).collect();
    rm41_submit(&mut pair, 201, ms(6), "tx/s0", &bursts);
    submit(&mut pair, 202, 12, |_| vec![stop_both("tx/s0")]);
    rm41_submit(&mut pair, 203, ms(14), "tx/s0", &[(ms(40), 100)]);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(100));
    pair.mock.step(pair.t0 + ms(100));
    assert_eq!((rm41_refusals(&pair.mock.events()), rm41_refusals(&pair.uhd.events())), (vec![], vec![]), "no refusal on either");
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    for (instance, source) in [(&mock, "mock"), (&uhd, "uhd")] {
        assert_eq!(
            manifest_rows(instance, &format!("ezsdr.radio.{source}.bursts")).iter().map(|row| row["samples"].as_u64().unwrap()).collect::<Vec<_>>(),
            [100, 100],
            "{source}: the burst the Stop left and the one booked after it"
        );
    }
}

#[test]
fn d4_parity_rm_41_a_played_part_of_a_booking_leaves_the_count_on_both() {
    // D4a (RM-41, RM-14): a 20 000-sample burst A starts at 20 ms (1 MS/s) and ends at 40 ms; its charge is 160 000 + 1 024 bytes. A probe is received at 30 ms, in the middle of A
    // (UHD's receipt is a poll after that instant, so the played samples differ by a few hundred between the Providers: the bound sits far from both). Half of A is played, so it
    // holds about 80 000 bytes and the probe is accepted at the bound 120 000; a Provider that passed no receipt sample counted all of A and refused it. The refusal side is S9's.
    let bound = 120_000;
    let mut pair = rm41_pair(bound);
    rm41_submit(&mut pair, 201, ms(6), "tx/s0", &[(ms(20), 20_000)]);
    rm41_submit(&mut pair, 202, ms(30), "tx/s0", &[(ms(50), 10)]);
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(100));
    pair.mock.step(pair.t0 + ms(100));
    assert_eq!((rm41_refusals(&pair.mock.events()), rm41_refusals(&pair.uhd.events())), (vec![], vec![]), "A's played half is not counted on either");
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    for (instance, source) in [(&mock, "mock"), (&uhd, "uhd")] {
        let samples: Vec<u64> = manifest_rows(instance, &format!("ezsdr.radio.{source}.bursts")).iter().map(|row| row["samples"].as_u64().unwrap()).collect();
        assert_eq!(samples, [20_000, 10], "{source}: A and the probe were sent");
    }
}

#[test]
fn d4_parity_rm_41_an_input_probe_on_a_full_stream_is_accepted() {
    // D4d (RM-41, RM-13): the stream holds its bound of generated bytes; an input burst (a Run input, never counted) is accepted on both Providers.
    let bound = rm41_charge(100);
    let mut pair = rm41_pair(bound);
    rm41_submit(&mut pair, 201, ms(6), "tx/s0", &[(ms(20), 100)]);
    let hundred = pair.sized(100).clone();
    submit(&mut pair, 202, 8, |pair| {
        vec![(
            tx_burst_action_with("tx/s0", &hundred, tx_sample_time(&pair.mock.clocks, 0, 0, pair.t0 + ms(30)), ezsdr_kernel::stream::LatePolicy::DropAndFlag),
            tx_burst_action_with("tx/s0", &hundred, tx_sample_time(&pair.uhd.clocks, 0, 0, pair.uhd_t0 + ms(30)), ezsdr_kernel::stream::LatePolicy::DropAndFlag),
        )]
    });
    pair.uhd.wait_until(o1_uhd_now(&pair) + ms(100));
    pair.mock.step(pair.t0 + ms(100));
    assert_eq!((rm41_refusals(&pair.mock.events()), rm41_refusals(&pair.uhd.events())), (vec![], vec![]), "an input is never refused by RM-41");
    let mock = pair.mock.finish_in_place();
    let uhd = pair.uhd.finish_in_place();
    for (instance, source) in [(&mock, "mock"), (&uhd, "uhd")] {
        assert_eq!(manifest_rows(instance, &format!("ezsdr.radio.{source}.bursts")).len(), 2, "{source}: both bursts were sent");
    }
}

/// #162 (RM-40; MR-43, UR-21): every booking adds the preparation term on both Providers. Decided at 92 ms, a booking for 113 ms lies between the floor without the term (about 112.4 ms) and with it (about 114.4 ms): it is late on both by the
/// shared floor's shortfall from each Provider's own decision tick; one for 115 ms is on time on both and starts at its `at`.
#[test]
fn rp_c1_parity_every_booking_adds_the_preparation_term_alike() {
    for (at_ms, policy) in [(113, SEND_ASAP), (113, DROP), (115, DROP)] {
        let mut pair = replay_pair(&[(1, 1000)]);
        let wave = pair.ramp(1, 1000).clone();
        let mut booked = None;
        rsubmit(&mut pair, 331, 91, |pair| {
            let booking = repeat_booking(pair, &wave, at_ms, policy);
            booked = Some((booked_at(&booking.0), booked_at(&booking.1)));
            vec![booking]
        });
        let booked = booked.unwrap();
        rsubmit(&mut pair, 332, 159, |_| vec![stop_both("tx/s0")]);
        let (ended, pair) = end_replay(pair, 400);
        let (mock, uhd) = (early(&ended.mock_events, &ended.mock, "mock"), early(&ended.uhd_events, &ended.uhd, "uhd"));
        if at_ms == 115 {
            assert!(mock.errors.is_empty() && uhd.errors.is_empty(), "on time on both: {:?} {:?}", ended.mock_events, ended.uhd_events);
            assert_eq!((mock.records.len(), uhd.records.len()), (1, 1));
            assert_eq!(mock.records[0].target, booked.0);
            assert_eq!(uhd.records[0].target, booked.1);
            continue;
        }
        let outcome = if policy == SEND_ASAP { "send_asap" } else { "drop" };
        assert_eq!((mock.errors.len(), uhd.errors.len()), (1, 1), "{outcome}: {:?} {:?}", ended.mock_events, ended.uhd_events);
        assert_eq!((mock.errors[0].0.as_str(), uhd.errors[0].0.as_str()), (outcome, outcome));
        let delta = uhd_first_stop_receipt(&ended.uhd) - (pair.uhd_t0 + ms(160));
        assert!((0..200).contains(&delta), "{delta}");
        let m_floor = replay_floor(&pair.mock.clocks, pair.t0 + ms(92), 1000, None, 1);
        let u_floor = replay_floor(&pair.uhd.clocks, pair.uhd_t0 + ms(92) + delta, 1000, None, 1);
        assert_eq!((m_floor.prepare_ticks, u_floor.prepare_ticks), (2_000_000 / 5, 2_000_000 / 5), "the term, in root ticks");
        let late = |clocks: &ClockRegistry, floor: &ezsdr_radio::replay::BookingFloor, at: TimePoint| (floor.floor.floor - root_of(clocks, at)) * 5;
        let (ml, ul) = (late(&pair.mock.clocks, &m_floor, booked.0), late(&pair.uhd.clocks, &u_floor, booked.1));
        assert_eq!((mock.errors[0].1, uhd.errors[0].1), (ml, ul), "{outcome}: the shared floor's shortfall on each Provider");
        assert!((ml - ul).abs() <= 1_000, "{ml} {ul}");
        if policy == SEND_ASAP {
            assert_eq!(mock.records[0].target.ticks_in(mock.records[0].target.domain()).unwrap(), m_floor.floor.k);
            assert_eq!(uhd.records[0].target.ticks_in(uhd.records[0].target.domain()).unwrap(), u_floor.floor.k);
        }
    }
}

// ---------------------------------------------------------------- RM-46: one start stopped by its Action id

/// `stop_rx` of `rx/s0`, naming the start with Action id `start` (these rigs count the Actions they push from 1).
fn stop_rx(start: i64) -> Action {
    Action::Command {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: "rx/s0".to_owned() },
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("stop_rx").unwrap(),
        params: BTreeMap::from([(key(ezsdr_radio::RX_START_ACTION), Value::from(start))]),
        at: None,
    }
}

/// The same, asking where that start stood with `question` (RM-44).
fn asking_stop_rx(start: i64, question: Value) -> Action {
    let Action::Command { target, ns, verb, mut params, at } = stop_rx(start) else { unreachable!() };
    params.insert(key("radio.report_start"), question);
    Action::Command { target, ns, verb, params, at }
}

/// Each refusal and each answer of `events` with the Action it names; an answer with its instant in ticks from `t0`.
fn told_by_action(events: &[Event], t0: i64) -> Vec<(u64, String, Option<i64>)> {
    let told = |event: &Event| match event.kind.as_str() {
        ezsdr_radio::kinds::COMMAND_REJECTED => Some("refusal".to_owned()),
        ezsdr_radio::kinds::START_RESULT => event.payload["outcome"].as_str().map(str::to_owned),
        _ => None,
    };
    events.iter().filter_map(|event| Some((event.payload["action"].as_u64()?, told(event)?, event.payload["at"]["ticks"].as_i64().map(|at| at - t0)))).collect()
}

#[test]
fn rm_46_a_stop_that_asks_is_told_where_its_start_stood() {
    // Action 2 receives 20 000 samples from 26 ms; Action 3, without `samples`, stands behind them at 61 ms, which nobody was told. A `stop_rx` that asks is answered `planned` with that instant; a second one, and one that names
    // no start, with none. Of a start that runs it is its first sample's. One that is refused is answered `refused`; a question that is no Bool is refused and not answered. Action 12, without `samples`, is stopped while it runs.
    let yes = || Value::from(true);
    let mut pair = rx_stopped_pair();
    rx_submit(&mut pair, 12, vec![start_rx_samples(Some(20_000)), start_rx_samples(None)]);
    rx_submit(&mut pair, 20, vec![asking_stop_rx(3, yes()), asking_stop_rx(3, yes()), asking_stop_rx(77, yes()), start_rx_samples(Some(10_000))]);
    rx_submit(&mut pair, 30, vec![asking_stop_rx(2, yes()), asking_stop_rx(2, Value::from(1i64))]);
    rx_submit(&mut pair, 90, vec![asking_stop_rx(7, yes()), stop_rx(7)]);
    rx_submit(&mut pair, 99, vec![start_rx_samples(None)]);
    rx_submit(&mut pair, 130, vec![asking_stop_rx(12, yes())]);
    let (mock, uhd) = rx_run_out(pair, 160);
    let answer = |action, outcome: &str, at: Option<i64>| (action, outcome.to_owned(), at.map(ms));
    let expected = [
        answer(4, "planned", Some(61)),
        answer(5, "planned", None),
        answer(6, "planned", None),
        answer(8, "planned", Some(26)),
        answer(9, "refusal", None),
        answer(10, "refusal", None),
        answer(10, "refused", None),
        answer(11, "refusal", None),
        answer(13, "planned", Some(110)),
    ];
    for run in [&mock, &uhd] {
        assert_eq!(told_by_action(&run.events, run.t0), expected, "{}", run.namespace);
        assert_eq!(run.segments(0), [(0, Some(ms(11))), (ms(26), Some(ms(31))), (ms(76), Some(ms(86))), (ms(110), Some(ms(131)))], "{}", run.namespace);
    }
}

#[test]
fn rm_46_a_stopped_start_is_alike_on_both_providers() {
    // Three starts of 20 000 samples queued behind a Stop received at 11 ms (Action 1): origins 26, 61 and 96 ms. The second (Action 3) is stopped before it begins, while it runs and after its end, twice, and once
    // more when all is over and no line holds it; a fourth is booked. Host path: the origins and ends, the samples and the refusals are equal. (The UHD rig takes an Action up to half a microsecond before the Mock's, so none falls on the end, 81 ms.)
    for at in [20, 40, 59, 60, 70, 79, 81, 85] {
        let mut pair = rx_stopped_pair();
        rx_submit(&mut pair, 12, vec![start_rx_samples(Some(20_000)), start_rx_samples(Some(20_000)), start_rx_samples(Some(20_000))]);
        rx_submit(&mut pair, at, vec![stop_rx(3)]);
        rx_submit(&mut pair, at + 2, vec![stop_rx(3), start_rx_samples(Some(1_000))]);
        rx_submit(&mut pair, 150, vec![stop_rx(3)]);
        let (mock, uhd) = rx_run_out(pair, 200);
        let rows = mock.segments(0);
        assert_eq!(rows, uhd.segments(0), "stopped at {at} ms");
        let cut = ms(at + 1);
        let second = if cut <= ms(61) { vec![] } else { vec![(ms(61), Some(cut.min(ms(81))))] };
        let expected: Vec<_> = [(0, Some(ms(11))), (ms(26), Some(ms(46)))].into_iter().chain(second).chain([(ms(96), Some(ms(116))), (ms(131), Some(ms(132)))]).collect();
        assert_eq!(rows, expected, "stopped at {at} ms");
        let refused = if cut < ms(81) { vec![] } else { vec![ezsdr_radio::RAN_TO_ITS_END; 3] };
        for run in [&mock, &uhd] {
            let told: Vec<String> = rejected_reasons(&run.events).iter().map(|reason| reason.split_once(": ").expect("a prefix").1.to_owned()).collect();
            assert_eq!(told, refused, "stopped at {at} ms: {}", run.namespace);
        }
        let samples = |run: &RxRun| shape(&run.blocks).iter().map(|block| i64::from(block.1)).sum::<i64>();
        assert_eq!(samples(&mock), samples(&uhd), "stopped at {at} ms");
    }
}

#[test]
fn rm_46_a_stop_leaves_the_other_host_stream_alone() {
    // Two receive streams of one radio, each stopped at 11 ms and given two starts of 20 000 samples, origins 26 and 61 ms. The second of `rx/s0` (Action 4) is stopped before it begins or while it runs; named on `rx/s1`, whose
    // start it is not, it ends nothing. The other stream's segments and blocks are whole, and equal on both Providers.
    for at in [30, 70] {
        let selector = selector(&["0:A:ubx:0", "0:B:ubx:0"], &[]);
        let streams = [("radio.rx.c0.stream", eq(Scalar::from(0i64))), ("radio.rx.c1.stream", eq(Scalar::from(1i64)))];
        let mut pair = Started::build(selector, &streams, &["rx0", "rx1"], FakeConfig { rx_packet: Some(1_996), ..FakeConfig::default() }, BTreeMap::new(), BTreeMap::new(), None, false);
        let on = |k: usize, action: Action| {
            let Action::Command { ns, verb, params, at, .. } = action else { unreachable!() };
            Action::Command { target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: format!("rx/s{k}") }, ns, verb, params, at }
        };
        rx_submit(&mut pair, 10, [0, 1].map(|k| Action::Stop { target: Some(Target::Resource { resource: Ident::parse("radio").unwrap(), path: format!("rx/s{k}") }) }).to_vec());
        rx_submit(&mut pair, 12, vec![start_rx_samples(Some(20_000)), start_rx_samples(Some(20_000)), on(1, start_rx_samples(Some(20_000))), on(1, start_rx_samples(Some(20_000)))]);
        rx_submit(&mut pair, at, vec![on(1, asking_stop_rx(4, Value::from(true))), asking_stop_rx(4, Value::from(true))]);
        pair.to(120);
        pair.uhd.settle(Wall::from_millis(20));
        let blocks =
            [&pair.mock.rx_links, &pair.uhd.rx_links].map(|links| links.iter().map(|link| link.take_blocks().iter().map(|block| i64::from(block.header().len)).sum::<i64>()).collect::<Vec<_>>());
        let told = [told_by_action(&pair.mock.events(), pair.t0), told_by_action(&pair.uhd.events(), pair.uhd_t0)];
        let (mock, uhd) = (pair.mock.finish_in_place(), pair.uhd.finish_in_place());
        let ran = if at == 30 { vec![] } else { vec![(ms(61), Some(ms(71)))] };
        let expected = [[(0, Some(ms(11))), (ms(26), Some(ms(46)))].into_iter().chain(ran).collect::<Vec<_>>(), vec![(0, Some(ms(11))), (ms(26), Some(ms(46))), (ms(61), Some(ms(81)))]];
        for (side, (instance, namespace, t0)) in [(&mock, "ezsdr.radio.mock.segments", pair.t0), (&uhd, "ezsdr.radio.uhd.segments", pair.uhd_t0)].into_iter().enumerate() {
            let rows = [0, 1].map(|stream| {
                segment_rows(instance, namespace, t0).iter().filter(|row| row.0 == "rx" && row.1 == stream).map(|row| (row.3, segment_end(instance, namespace, t0, stream, row.3))).collect::<Vec<_>>()
            });
            assert_eq!(rows, expected, "{namespace}, stopped at {at} ms");
            assert_eq!(told[side], [(7, "planned".to_owned(), None), (8, "planned".to_owned(), Some(ms(61)))], "{namespace}, stopped at {at} ms");
        }
        assert_eq!(blocks[0], blocks[1], "the samples of each stream, stopped at {at} ms");
        assert_eq!(blocks[0][1], 51_000, "all of the other stream's, stopped at {at} ms");
    }
}

#[test]
fn rm_46_the_refusals_are_alike() {
    // A `stop_rx` with another param set, an id that is none, or an `at` is refused with one text on both Providers, one on the device's node or a transmit stream by name; one that names no start of the stream is taken and says
    // nothing. None changes the start booked meanwhile (Action 2, 10 000 samples from 26 ms).
    let command = |path: &str, params: &[(&str, Value)], at: Option<i64>| {
        let (path, params) = (path.to_owned(), params.iter().map(|(name, value)| (key(name), value.clone())).collect::<BTreeMap<_, _>>());
        move |root: ClockDomainId, t0: i64| Action::Command {
            target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: path.clone() },
            ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
            verb: Ident::parse("stop_rx").unwrap(),
            params: params.clone(),
            at: at.map(|at| ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(root, t0 + ms(at)))),
        }
    };
    let (id, two) = (ezsdr_radio::RX_START_ACTION, (ezsdr_radio::RX_SAMPLES, Value::from(1i64)));
    let named = (id, Value::from(2i64));
    let takes = "stop_rx takes one param, radio.rx.start_action, the Action id of the start_rx to stop (RM-46)";
    let cases = [
        (command("rx/s0", &[], None), Some(takes)),
        (command("rx/s0", &[named.clone(), two], None), Some(takes)),
        (command("rx/s0", &[(id, Value::from(-1i64))], None), Some(takes)),
        (command("rx/s0", &[(id, Value::num(2.0).unwrap())], None), Some(takes)),
        (command("rx/s0", std::slice::from_ref(&named), Some(40)), Some("stop_rx acts when it is received: send it without an `at` (RM-46)")),
        (command("tx/s0", std::slice::from_ref(&named), None), None),
        (command("", std::slice::from_ref(&named), None), None),
        (command("rx/s0", &[(id, Value::from(1i64))], None), Some("")),
        (command("rx/s0", &[(id, Value::from(77i64))], None), Some("")),
    ];
    let mut pair = rx_stopped_pair();
    rx_submit(&mut pair, 12, vec![start_rx_samples(Some(10_000))]);
    for (index, (action, _)) in cases.iter().enumerate() {
        pair.to(13 + index as i64);
        pair.mock.push(action(pair.mock.root, pair.t0));
        pair.uhd.push(action(pair.uhd.root, pair.uhd_t0));
        pair.mock.step(pair.t0 + ms(14 + index as i64));
        pair.take_uhd_actions();
    }
    let (mock, uhd) = rx_run_out(pair, 60);
    let expected: Vec<Option<&str>> = cases.iter().map(|(_, why)| *why).filter(|why| *why != Some("")).collect();
    for (run, prefix) in [(&mock, "MR-29: "), (&uhd, "UR-26: ")] {
        let told = rejected_reasons(&run.events);
        assert_eq!(told.len(), expected.len(), "{told:?}");
        for (said, why) in told.iter().zip(&expected) {
            assert!(said.strip_prefix(prefix).is_some_and(|said| why.map_or(said.contains("not supported by"), |why| said == why)), "{said}, not {why:?}");
        }
        assert_eq!(run.segments(0), [(0, Some(ms(11))), (ms(26), Some(ms(36)))], "{}", run.namespace);
    }
}

#[test]
fn rm_46_a_stream_nothing_reads_is_stopped_alike() {
    // A receive stream without a link: a start without `samples` is stopped by its id and another taken, which is stopped before, after and long after its end. Nothing is recorded, so neither Provider refuses. Nor of
    // Action 8, whose 9 500 samples from 221 ms run out at 230.5 ms: stopped half a millisecond later, before any step has dropped it from the line, and long after.
    let mut pair = rx_fault_pair_ports(&[], vec![], BTreeMap::new(), 1e6, &[]);
    rx_submit(&mut pair, 10, vec![Action::Stop { target: Some(Target::Resource { resource: Ident::parse("radio").unwrap(), path: "rx/s0".to_owned() }) }]);
    rx_submit(&mut pair, 12, vec![start_rx_samples(None)]);
    rx_submit(&mut pair, 20, vec![asking_stop_rx(2, Value::from(true)), start_rx_samples(Some(10_000))]);
    for at in [25, 50, 200] {
        rx_submit(&mut pair, at, vec![stop_rx(4)]);
    }
    rx_submit(&mut pair, 210, vec![start_rx_samples(Some(9_500))]);
    for at in [230, 300] {
        rx_submit(&mut pair, at, vec![stop_rx(8)]);
    }
    for events in [pair.mock.events(), pair.uhd.events()] {
        assert_eq!(told_by_action(&events, 0), [(3, "planned".to_owned(), None)], "no refusal, and no instant where nothing begins");
    }
}

#[test]
fn rm_21_a_stream_without_a_link_is_never_streaming_on_either_provider() {
    // Nothing reads the stream, so a start without `samples` leaves it free for the next start and for a new value; with a link the second start and the value are refused.
    for (ports, refused) in [(&[][..], &[][..]), (&["rx0"][..], &["command", "update_parameter"][..])] {
        let mut pair = rx_fault_pair_ports(&[], vec![], BTreeMap::new(), 1e6, ports);
        rx_submit(&mut pair, 10, vec![Action::Stop { target: Some(Target::Resource { resource: Ident::parse("radio").unwrap(), path: "rx/s0".to_owned() }) }]);
        rx_submit(&mut pair, 12, vec![start_rx_samples(None)]);
        let frequency = Action::UpdateParameter {
            target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: String::new() },
            key: key("radio.rx.c0.frequency_hz"),
            value: Value::num(1.25e9).unwrap(),
            class: ezsdr_kernel::module_api::UpdateClass::Cold,
            at: None,
        };
        rx_submit(&mut pair, 14, vec![start_rx_samples(Some(1_000)), frequency]);
        // A bound past the time range: taken in silence where nothing is recorded, and no later stop meets it.
        if ports.is_empty() {
            rx_submit(&mut pair, 16, vec![start_rx_samples(Some(10_000_000_000_000_000)), stop_rx(2)]);
            rx_submit(&mut pair, 18, vec![Action::Stop { target: None }]);
        }
        for events in [pair.mock.events(), pair.uhd.events()] {
            let kinds: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).map(|event| event.payload["kind"].as_str().unwrap().to_owned()).collect();
            assert_eq!(kinds, refused, "{ports:?}: {events:?}");
        }
        pair.mock.finish();
        pair.uhd.finish();
    }
}

#[test]
fn rm_46_a_stopped_record_is_alike_on_both_providers() {
    // The same on a receive Replay radio at 1 MS/s, of three records of 10 000 samples at 50, 150 and 250 ms, the second stopped in its wait, its lead, its record and its readout: every block, clock, event,
    // `segments` row and counter is equal (`alike`).
    for at in [30, 122, 138, 142, 148, 151, 155, 158, 160, 163, 170, 190] {
        let mut pair = RxPair::new(RxCase::default());
        for (k, from) in [50, 150, 250].into_iter().enumerate() {
            pair.start(10 + k as i64, 0, 10_000, Some(from));
        }
        pair.push_at(at, |_, _| stop_rx(2));
        pair.push_at(at + 1, |_, _| stop_rx(2));
        pair.start(at + 2, 0, 1_000, None);
        let side = alike(pair.end(400, false));
        let origins: Vec<i64> = side.segments.iter().map(|row| row.3).collect();
        let recorded = (at + 1 - 150).clamp(0, 10);
        let planned: Vec<i64> = [50, 150, 250].into_iter().filter(|from| *from != 150 || recorded > 0).map(ms).collect();
        assert_eq!((&origins[..planned.len()], origins.len()), (&planned[..], planned.len() + 1), "stopped at {at} ms: the two others where they were, and the fourth behind them");
        assert_eq!(side.refused_at.len(), if recorded == 10 { 2 } else { 0 }, "stopped at {at} ms");
        assert!((side.stats["rx_record_samples"] - 21_000 - recorded * 1_000).abs() <= 2, "stopped at {at} ms: {:?}", side.stats);
    }
}

#[test]
fn rm_46_a_stopped_record_in_front_of_another_streams_is_alike() {
    // Two receive Replay streams share the link's readouts: s0 records 10 000 samples from 50 ms and s1 from 55 ms, whose readout waits for s0's. s0's start is stopped before it begins, while both record, before
    // its readout, in it and after it, and a third record is asked on s0: every block, clock, event, row and counter is equal, so s1's readout begins where the queue then lets it (RM-40).
    for at in [30, 49, 52, 54, 57, 62, 68, 75, 90] {
        let mut pair = RxPair::new(RxCase { channels: 2, streams: 2, ..RxCase::default() });
        pair.start(10, 0, 10_000, Some(50));
        pair.start(11, 1, 10_000, Some(55));
        pair.push_at(at, |_, _| stop_rx(1));
        pair.start(at + 1, 0, 1_000, None);
        let side = alike(pair.end(300, false));
        let recorded = (at + 1 - 50).clamp(0, 10) * 1_000;
        assert!((side.samples(0) - recorded - 1_000).abs() <= 2 && side.samples(1) == 10_000, "stopped at {at} ms: {} and {}", side.samples(0), side.samples(1));
        assert_eq!(side.refused_at.len(), usize::from(recorded == 10_000), "stopped at {at} ms");
    }
    // s0 is booked first and for later, so s1's finished record waits for its readout; the stop of s0 frees that readout at once, and not in the past.
    for at in [75, 85] {
        let mut pair = RxPair::new(RxCase { channels: 2, streams: 2, ..RxCase::default() });
        pair.start(10, 0, 10_000, Some(100));
        pair.start(11, 1, 10_000, Some(50));
        pair.push_at(at, |_, _| stop_rx(1));
        pair.start(at + 1, 1, 1_000, None);
        let side = alike(pair.end(300, false));
        assert_eq!((side.samples(0), side.samples(1)), (0, 11_000), "stopped at {at} ms");
    }
}

#[test]
fn rm_46_the_run_ends_right_after_a_stopped_start() {
    // The Run ends, orderly or aborted, a millisecond after a start was stopped: one that had not begun leaves nothing on either Provider, one that had is cut where the Stop was received and not again. Host path: the second
    // of two starts, origins 26 and 61 ms, each of 20 000 samples. An abort cuts the first where its last block ended, so its own end is compared only once it is over. The `stop_rx` asks, and is answered before the Run ends.
    let segments = |instance: &ProviderInstance, namespace: &str, t0: i64| -> Vec<(i64, Option<i64>)> {
        let rows = segment_rows(instance, namespace, t0);
        rows.iter().filter(|row| row.0 == "rx").map(|row| (row.3, segment_end(instance, namespace, t0, 0, row.3))).collect()
    };
    for abort in [false, true] {
        for (at, expected) in [(14, vec![]), (30, vec![(26, None)]), (70, vec![(26, Some(46)), (61, Some(71))])] {
            let mut pair = rx_stopped_pair();
            rx_submit(&mut pair, 12, vec![start_rx_samples(Some(20_000)), start_rx_samples(Some(20_000))]);
            rx_submit(&mut pair, at, vec![asking_stop_rx(3, Value::from(true))]);
            let told = [told_by_action(&pair.mock.events(), pair.t0), told_by_action(&pair.uhd.events(), pair.uhd_t0)];
            assert!(told.iter().all(|told| *told == [(4, "planned".to_owned(), Some(ms(61)))]), "abort {abort}, stopped at {at} ms: {told:?}");
            let (mock, uhd) = if abort { (pair.mock.finish_abort_in_place(), pair.uhd.finish_abort_in_place()) } else { (pair.mock.finish_in_place(), pair.uhd.finish_in_place()) };
            for rows in [segments(&mock, "ezsdr.radio.mock.segments", pair.t0), segments(&uhd, "ezsdr.radio.uhd.segments", pair.uhd_t0)] {
                let rows: Vec<_> = rows.into_iter().skip(1).map(|(origin, end)| (origin, end.filter(|_| at != 30))).collect();
                assert_eq!(rows, expected.iter().map(|(from, to): &(i64, Option<i64>)| (ms(*from), to.map(ms))).collect::<Vec<_>>(), "abort {abort}, stopped at {at} ms");
            }
        }
        // A receive Replay radio, one record of 10 000 samples at 50 ms.
        for at in [45, 55] {
            let mut pair = RxPair::new(RxCase::default());
            pair.start(10, 0, 10_000, Some(50));
            pair.push_at(at, |_, _| asking_stop_rx(1, Value::from(true)));
            let mut sides = pair.end(at + 1, abort);
            let recorded = (at + 1 - 50).max(0);
            for side in &mut sides {
                // The answer's instant is on each rig's own root, so it is compared here and not by `alike`.
                let answers = side.events.remove(&("radio".to_owned(), ezsdr_radio::kinds::START_RESULT.to_owned())).unwrap_or_default();
                let told: Vec<(serde_json::Value, _)> = answers
                    .iter()
                    .map(|text| serde_json::from_str::<serde_json::Value>(&text[text.find('{').unwrap()..]).unwrap())
                    .map(|p| (p["outcome"].clone(), p["at"]["ticks"].as_i64().map(|t| t - side.t0)))
                    .collect();
                assert_eq!(told, [("planned".into(), Some(ms(50)))], "abort {abort}, stopped at {at} ms");
                let ends: Vec<_> = side.segments.iter().map(|row| row.3).zip(side.ends.clone()).collect();
                assert_eq!(ends, if recorded == 0 { vec![] } else { vec![(ms(50), Some(ms(at + 1)))] }, "abort {abort}, stopped at {at} ms");
                assert!(side.refused_at.is_empty() && side.samples(0) == 0, "abort {abort}, stopped at {at} ms: {side:?}");
            }
            // An abort reads no more of a record that runs, which each Provider counts its own way.
            if !abort || recorded == 0 {
                alike(sides);
            }
        }
    }
}

// ---------------------------------------------------------------- RX-1: a receive segment's bound (`radio.rx.samples`)

/// `start_rx` of `rx/s0` with `radio.rx.samples = samples` and no `at` (RM-12).
fn start_rx_samples(samples: Option<i64>) -> Action {
    Action::Command {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: "rx/s0".to_owned() },
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params: samples.map(|n| BTreeMap::from([(key(ezsdr_radio::RX_SAMPLES), Value::from(n))])).unwrap_or_default(),
        at: None,
    }
}

/// The SampleClock of `node` that began at root tick `origin`: its ratio, origin and end in root ticks.
fn rx_clock(records: &[ClockRow], node: &str, origin: i64) -> ((u64, u64), i64, Option<i64>) {
    let (_, ratio, origin, end) = records.iter().find(|record| record.0 == node && record.2 == origin).unwrap_or_else(|| panic!("no clock of {node} at {origin}: {records:?}"));
    (*ratio, *origin, *end)
}

/// The `ended_at` of the `segments` row of `stream` (a receive stream) that began `origin` ticks after T0, in ticks after T0 (RM-43). `None` when the row has no end.
fn segment_end(instance: &ProviderInstance, namespace: &str, t0: i64, stream: u64, origin: i64) -> Option<i64> {
    let rows = instance.sections[&Namespace::parse(namespace).unwrap()].as_array().unwrap_or_else(|| panic!("{namespace} is an array"));
    let row = rows
        .iter()
        .find(|row| row["direction"] == "rx" && row["stream"].as_u64() == Some(stream) && row["origin"]["ticks"].as_i64() == Some(t0 + origin))
        .unwrap_or_else(|| panic!("no rx row of stream {stream} at {origin}: {rows:?}"));
    row["ended_at"]["ticks"].as_i64().map(|end| end - t0)
}

/// The samples a clock covers, from its record: `(end - origin)` at the ratio.
fn clock_samples((ratio, origin, end): ((u64, u64), i64, Option<i64>)) -> i64 {
    (end.expect("the clock ended") - origin) * ratio.1 as i64 / ratio.0 as i64
}

/// Pushes `actions` to both Providers `rel_ms` after T0 and carries both to `rel_ms + 1`, the first poll of the UHD control thread after the push (as `rsubmit`): both decide them at one root tick.
fn rx_submit(pair: &mut Started, rel_ms: i64, actions: Vec<Action>) {
    pair.to(rel_ms);
    for action in actions {
        pair.mock.push(action.clone());
        pair.uhd.push(action);
    }
    pair.mock.step(pair.t0 + ms(rel_ms + 1));
    pair.take_uhd_actions();
}

/// One Provider's run, read after its `stop`: its sections, events, the blocks of its first receive link and its clocks.
struct RxRun {
    t0: i64,
    instance: ProviderInstance,
    namespace: &'static str,
    events: Vec<Event>,
    blocks: Vec<BlockRef>,
    records: Vec<ClockRow>,
    /// The device calls of the UHD's FakeDevice; the Mock has none.
    calls: Vec<String>,
}

impl RxRun {
    /// The `segments` rows of receive stream `stream`, in origin order, each its origin and end from T0.
    fn segments(&self, stream: u64) -> Vec<(i64, Option<i64>)> {
        let rows: Vec<_> = segment_rows(&self.instance, self.namespace, self.t0).into_iter().filter(|row| row.0 == "rx" && row.1 == stream).collect();
        rows.iter().map(|row| (row.3, segment_end(&self.instance, self.namespace, self.t0, stream, row.3))).collect()
    }

    fn stat(&self, key: &str) -> u64 {
        stat(&self.instance, &self.namespace.replace("segments", "stats"), key)
    }
}

/// Both Providers run to `until_ms` after T0 and stopped: the Mock's and the UHD's runs.
fn rx_run_out(mut pair: Started, until_ms: i64) -> (RxRun, RxRun) {
    pair.to(until_ms);
    pair.uhd.settle(Wall::from_millis(20));
    let (mock_blocks, uhd_blocks) = (pair.mock.rx_links[0].take_blocks(), pair.uhd.rx_links[0].take_blocks());
    let (mock_events, uhd_events) = (pair.mock.events(), pair.uhd.events());
    let (t0, uhd_t0) = (pair.t0, pair.uhd_t0);
    let mock_instance = pair.mock.finish_in_place();
    let uhd_instance = pair.uhd.finish_in_place();
    let (mock_records, uhd_records) = (pair.mock.records(), pair.uhd.records());
    let calls = pair.uhd.device.calls();
    (
        RxRun { t0, instance: mock_instance, namespace: "ezsdr.radio.mock.segments", events: mock_events, blocks: mock_blocks, records: mock_records, calls: Vec::new() },
        RxRun { t0: uhd_t0, instance: uhd_instance, namespace: "ezsdr.radio.uhd.segments", events: uhd_events, blocks: uhd_blocks, records: uhd_records, calls },
    )
}

/// A rx/s0 pair at 1 MS/s with nothing scripted, past its first Stop: the Stop is received at 11 ms, so the T0 segment ends at sample 11 000 and a successor's origin is 26 ms (c + R + L, R = call 2 000 + allowance 3 ms, L = 10 ms).
fn rx_stopped_pair() -> Started {
    rx_stopped_pair_with(&[], vec![], BTreeMap::new())
}

/// `rx_stopped_pair` with the faults the Mock and the Fake are given and the UHD binding's selector `uhd`.
fn rx_stopped_pair_with(faults: &[(&str, i64)], fake_faults: Vec<FakeFault>, uhd: BTreeMap<Ident, Value>) -> Started {
    let mut pair = rx_fault_pair_at(faults, fake_faults, uhd, 1e6);
    pair.to(10);
    pair.stop_both("rx/s0");
    pair.mock.step(pair.t0 + ms(11));
    pair.take_uhd_actions();
    pair
}

// No parity sequence for a start armed in a refused finite start's halt and moved earlier by a Stop (UR-25): the Mock has no device-refused configuration, so only uhd-rx's unit and layer-3 tests run it.
#[test]
fn vh_8_a_bounded_start_ends_alike_on_both_providers() {
    // RX-1, S17 (RM-12, RM-16): a Stop, then `start_rx(samples = n)`: both Providers start the segment at the same sample of the same grid and end it n samples later (4 999 and an even and an odd
    // small n alike); the last block ends there and each counts the bound as one applied stop.
    for n in [1, 2, 4_999] {
        let mut pair = rx_stopped_pair();
        rx_submit(&mut pair, 12, vec![start_rx_samples(Some(n))]);
        let (mock, uhd) = rx_run_out(pair, 60);
        let (mock_rows, uhd_rows) = (mock.segments(0), uhd.segments(0));
        assert_eq!(mock_rows.len(), 2, "n {n}: the T0 segment and the bounded one: {mock_rows:?}");
        assert_eq!(mock_rows, uhd_rows, "n {n}: the same origins and ends from each T0");
        let (origin, end) = mock_rows[1];
        assert_eq!(origin, ms(26), "n {n}: Stop 11 ms, so the origin is 11 + 5 + 10 ms");
        assert_eq!(end, Some(origin + n * 200), "n {n}: the end is the bound: {n} samples of 200 ticks");
        for run in [&mock, &uhd] {
            let clock = rx_clock(&run.records, "radio/rx/s0", run.t0 + origin);
            assert_eq!(clock_samples(clock), n, "n {n}: the clock ends at the bound");
            assert_eq!(clock.2.map(|end| end - run.t0), end, "n {n}: the clock and the `segments` row end together");
            let last = shape(&run.blocks).into_iter().next_back().expect("blocks");
            assert_eq!(last.0 + i64::from(last.1), n, "n {n}: the last block ends at the bound: {last:?}");
            assert_eq!(overflows(&run.events), 0, "n {n}: a bound is no loss");
            assert!(rejected_reasons(&run.events).is_empty(), "n {n}: nothing refused");
            assert_eq!(run.stat("rx_stops_applied"), 2, "n {n}: the Stop and the bound");
        }
    }
}

#[test]
fn vh_8_a_start_queued_behind_a_bound_is_alike() {
    // RX-1, S5, S5b', S5c (RM-21, RM-25, v2-2, v2-2'): a segment A with a bound takes the next start B while it runs. B's `e` is A's end (the floor) and B's origin is the RM-25 formula over A's cut, so
    // a Stop that ends A earlier moves B's origin toward `e`, never before it. A cold value set during A reaches B and not A.
    // Rig terms: L 10 ms, R 5 ms. Stop received at 11 ms; A received at 13 ms: origin 26 ms, bound at 26 + 100 = 126 ms.
    for stop_a_at in [None, Some(50), Some(115)] {
        let mut pair = rx_stopped_pair();
        rx_submit(&mut pair, 12, vec![start_rx_samples(Some(100_000))]);
        let frequency = Action::UpdateParameter {
            target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: String::new() },
            key: key("radio.rx.c0.frequency_hz"),
            value: Value::num(1.25e9).unwrap(),
            class: ezsdr_kernel::module_api::UpdateClass::Cold,
            at: None,
        };
        rx_submit(&mut pair, 30, vec![frequency]);
        rx_submit(&mut pair, 31, vec![start_rx_samples(None)]);
        if let Some(stop) = stop_a_at {
            rx_submit(&mut pair, stop, vec![]);
            pair.stop_both("rx/s0");
            pair.mock.step(pair.t0 + ms(stop + 1));
            pair.take_uhd_actions();
        }
        let (mock, uhd) = rx_run_out(pair, 300);
        let (mock_rows, uhd_rows) = (mock.segments(0), uhd.segments(0));
        assert_eq!(mock_rows.len(), 3, "stop of A {stop_a_at:?}: T0, A and B: {mock_rows:?}");
        // B runs until the Run's own end, which each rig reaches at its own instant: its origin is compared, not its end.
        assert_eq!(mock_rows[..2], uhd_rows[..2], "stop of A {stop_a_at:?}: the same origins and ends from each T0");
        assert_eq!(mock_rows[2].0, uhd_rows[2].0, "stop of A {stop_a_at:?}: B's origin");
        let (a, b) = (mock_rows[1], mock_rows[2]);
        assert_eq!(a.0, ms(26), "A's origin");
        let a_end = match stop_a_at {
            None => ms(126),
            Some(stop) => a.0 + (ms(stop + 1) - a.0).div_euclid(200) * 200,
        };
        assert_eq!(a.1, Some(a_end), "stop of A {stop_a_at:?}: A ends at its bound or at the Stop");
        // B's `e` is A's bound end (126 ms) however A ends; its origin is the RM-25 formula over A's cut c: max(e, c + L, c + R + L) = max(126, c + 15 ms), so 141 ms when A runs to its bound, `e` when a
        // Stop moved c before 111 ms, and later than `e` when the Stop came after (a Stop at 115 ms is received at 116: 131 ms).
        let expected_b = ms(126).max(a_end + ms(15));
        assert_eq!(b.0, expected_b, "stop of A {stop_a_at:?}: B's origin, never before A's bound end (126 ms)");
        // S5c: the value set during A is staged, not applied to A: A's start took the Run's value, and B's took the new one.
        let mock_values: Vec<f64> =
            mock.instance.sections[&Namespace::parse(mock.namespace).unwrap()].as_array().unwrap().iter().map(|row| row["values"]["c0"]["frequency_hz"].as_f64().unwrap()).collect();
        assert_eq!(mock_values, [1.0e9, 1.0e9, 1.25e9], "stop of A {stop_a_at:?}: the Mock's segments' frequencies");
        let applied: Vec<&String> = uhd.calls.iter().filter(|call| call.starts_with("apply rx 0 ")).collect();
        assert_eq!(applied.len(), 3, "stop of A {stop_a_at:?}: the prepare, A's start and B's start configure the device: {applied:?}");
        assert!(applied[1].contains("freq=1000000000 ") && applied[2].contains("freq=1250000000 "), "stop of A {stop_a_at:?}: A's configure has the old value, B's the new: {applied:?}");
        for run in [&mock, &uhd] {
            assert!(rejected_reasons(&run.events).is_empty(), "stop of A {stop_a_at:?}: B and the value are accepted: {:?}", rejected_reasons(&run.events));
            // B's SampleClock began at the origin the RM-25 formula gives, and T0, A and B are the stream's three clocks.
            rx_clock(&run.records, "radio/rx/s0", run.t0 + expected_b);
            assert_eq!(run.records.iter().filter(|record| record.0 == "radio/rx/s0").count(), 3, "stop of A {stop_a_at:?}: {}: T0, A and B", run.namespace);
        }
    }
}

#[test]
fn vh_8_a_bounded_start_is_refused_alike() {
    // RX-1, S5d, X1, X2 (RM-12, RM-21, RM-25): every refused `start_rx` has the same reason on both Providers, up to the Provider's own prefix (`MR-29: `, `UR-26: `); a start the line cannot place has
    // none (RM-25 is the shared rule's). Each is a Command refusal and leaves the line as it was.
    let bad_at = Some(ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(ClockDomainId::local(9_999), 0)));
    let command = |params: &[(&str, Value)], at: Option<ezsdr_kernel::time::AbsoluteDeadline>| Action::Command {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: "rx/s0".to_owned() },
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params: params.iter().map(|(name, value)| (key(name), value.clone())).collect(),
        at,
    };
    let mut pair = rx_fault_pair_at(&[], vec![], BTreeMap::new(), 1e6);
    // While the T0 segment streams, a bounded start is refused as any start (S5d).
    rx_submit(&mut pair, 6, vec![command(&[("radio.rx.samples", Value::from(5i64))], None)]);
    pair.stop_both("rx/s0");
    pair.mock.step(pair.t0 + ms(11));
    pair.take_uhd_actions();
    let cases: Vec<(&str, Action)> = vec![
        ("zero", command(&[("radio.rx.samples", Value::from(0i64))], None)),
        ("negative", command(&[("radio.rx.samples", Value::from(-3i64))], None)),
        ("a Bool", command(&[("radio.rx.samples", Value::from(true))], None)),
        ("a Num", command(&[("radio.rx.samples", Value::num(5.0).unwrap())], None)),
        ("an unknown param", command(&[("radio.now", Value::from(1i64))], None)),
        ("an unknown param first", command(&[("radio.rx.samples", Value::from(0i64)), ("radio.now", Value::from(1i64))], None)),
        ("a bad `at` and zero samples", command(&[("radio.rx.samples", Value::from(0i64))], bad_at)),
        ("a bound the line cannot place", command(&[("radio.rx.samples", Value::from(i64::MAX))], None)),
    ];
    for (index, (_, action)) in cases.iter().enumerate() {
        rx_submit(&mut pair, 12 + index as i64, vec![action.clone()]);
    }
    let (mock, uhd) = rx_run_out(pair, 60);
    let strip = |reason: &str, prefix: &str| reason.strip_prefix(prefix).unwrap_or(reason).to_owned();
    let (mock_reasons, uhd_reasons): (Vec<String>, Vec<String>) =
        (rejected_reasons(&mock.events).iter().map(|reason| strip(reason, "MR-29: ")).collect(), rejected_reasons(&uhd.events).iter().map(|reason| strip(reason, "UR-26: ")).collect());
    let at_least_1 = "RM-12: start_rx radio.rx.samples must be an Int of at least 1";
    let expected = [
        "RM-21: stream 0 has a start without radio.rx.samples running or booked; send Stop at or after that start's origin, then start_rx",
        at_least_1,
        at_least_1,
        at_least_1,
        at_least_1,
        "RM-12: start_rx takes no param radio.now",
        "RM-12: start_rx takes no param radio.now",
        at_least_1,
        "RM-25: tick arithmetic overflowed",
    ];
    assert_eq!(mock_reasons, expected, "the Mock's reasons, past its prefix: S5d, then {:?}", cases.iter().map(|case| case.0).collect::<Vec<_>>());
    assert_eq!(uhd_reasons, expected, "the UHD's reasons, past its prefix");
    for run in [&mock, &uhd] {
        let kinds: Vec<_> = run.events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).map(|event| event.payload["kind"].as_str().unwrap().to_owned()).collect();
        assert_eq!(kinds, vec!["command"; expected.len()], "{}: every refusal is a command's", run.namespace);
        assert_eq!(run.segments(0).len(), 1, "{}: no refused start left a segment: {:?}", run.namespace, run.segments(0));
    }
    // The prefix names the Provider, and only the Provider's own rules carry one: RM-25's text is the shared rule's.
    assert!(rejected_reasons(&mock.events)[..8].iter().all(|reason| reason.starts_with("MR-29: ")) && rejected_reasons(&mock.events)[8] == expected[8]);
    assert!(rejected_reasons(&uhd.events)[..8].iter().all(|reason| reason.starts_with("UR-26: ")) && rejected_reasons(&uhd.events)[8] == expected[8]);
}

#[test]
fn vh_8_an_overrun_across_a_bound_tails_alike() {
    // RX-1, G1 (RM-17, RM-16): an overrun reported 10 000 samples into a 25 000-sample segment leaves a gap (G + w is 145 ms) that the bound cuts: each Provider ends the segment at its bound and reports
    // one `RX_OVERFLOW` of `n - kf` = 15 000 samples at sample 10 000 (as a Stop at the bound would), the block that would carry the restart never coming.
    // As `vh_8_an_abort_in_a_gap_...`: the UHD is asked for 10 000 samples a call, so its call reports the overrun at sample 10 000, where the Mock's fault is; the Fake's fault is device time, placed
    // in the middle of the first call from a probe's T0 with that test's margin. The call size moves the UHD's origin (R = 10 000 samples + 3 ms: 34 ms against the Mock's 26 ms): each Provider's own.
    let device_ns = |ticks: i64| Wall::from_nanos((i128::from(ticks) * 1_000_000_000 / i128::from(ROOT_HZ)) as u64);
    let uhd_selector = BTreeMap::from([(Ident::parse("block_len").unwrap(), Value::from(10_000i64))]);
    let mut probe = rx_fault_pair_uhd(&[], vec![], uhd_selector.clone());
    let probe_t0 = probe.uhd_t0;
    let _ = probe.mock.finish_in_place();
    let _ = probe.uhd.finish_in_place();
    let half_a_call = ms(5);
    // The Mock's fault: 10 000 samples (10 ms) after its segment's origin, 26 ms. The Fake's: 5 ms into the UHD segment's first call, which starts at its origin, 34 ms.
    let mut pair = rx_stopped_pair_with(&[("rx_overflow", 36_000_000)], vec![FakeFault::Overflow(device_ns(probe_t0 + ms(34) + half_a_call))], uhd_selector);
    if (pair.uhd_t0 - probe_t0).abs() >= half_a_call {
        infra::timing(&format!("the UHD's T0 drifted {} ticks from the probe's: more than half a call", pair.uhd_t0 - probe_t0));
    }
    assert!((pair.uhd_t0 - probe_t0).abs() < half_a_call, "the UHD's T0 drifted {} ticks from the probe's: more than half a call", pair.uhd_t0 - probe_t0);
    rx_submit(&mut pair, 12, vec![start_rx_samples(Some(25_000))]);
    let (mock, uhd) = rx_run_out(pair, 120);
    for (run, origin) in [(&mock, ms(26)), (&uhd, ms(34))] {
        let rows = run.segments(0);
        assert_eq!(rows.len(), 2, "{}: {rows:?}", run.namespace);
        assert_eq!(rows[1], (origin, Some(origin + 25_000 * 200)), "{}: the bound ends the segment", run.namespace);
        let clock = rx_clock(&run.records, "radio/rx/s0", run.t0 + origin);
        assert_eq!(clock_samples(clock), 25_000, "{}: the clock ends at the bound", run.namespace);
        let tail = run.events.iter().find(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).expect("the tail event");
        assert_eq!(RxOverflowPayload::from_payload(&tail.payload).unwrap().cause, RxOverflowCause::Overrun, "{}: the tail's cause", run.namespace);
        let (at, lost) = overflow_output(&run.events, run.namespace);
        assert_eq!((at, lost), (10_000, 15_000), "{}: one tail at the first lost sample, in the segment's clock, of n - kf samples", run.namespace);
        let last = shape(&run.blocks).into_iter().next_back().expect("blocks");
        assert_eq!(last.0 + i64::from(last.1), 10_000, "{}: no block after the report: the prefix ends where the overrun began: {last:?}", run.namespace);
        assert_eq!(run.stat("rx_stops_applied"), 2, "{}: the Stop and the bound", run.namespace);
    }
    // The Mock's fault row states the gap the device would have lost, whole: the bound cuts what the event reports, not what the fault did (MR-20).
    let faults = mock.instance.sections[&Namespace::parse("ezsdr.radio.mock.faults").unwrap()].as_array().unwrap().clone();
    assert_eq!(faults.iter().map(|row| (row["applied"].as_bool().unwrap(), row["lost"].as_u64().unwrap())).collect::<Vec<_>>(), [(true, overflow_gap().1)]);
}

#[test]
fn vh_8_bounded_streams_and_channels_are_alike() {
    // RX-1, C2, C3 (RM-16, RM-27): a bound is a segment's, so a stream's two channels end at one sample, and one stream's bound does not cut another stream: a device Stop cuts what still runs.
    // C2: one stream of two channels, `start_rx(samples = 4 999)` after a Stop.
    let selector2 = selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    let constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(0))), ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap()))];
    let mut pair = Started::with_fake_config(selector2.clone(), &constraints, &["rx0"], FakeConfig { rx_packet: Some(1_996), ..FakeConfig::default() });
    pair.to(10);
    pair.stop_both("rx/s0");
    pair.mock.step(pair.t0 + ms(11));
    pair.take_uhd_actions();
    rx_submit(&mut pair, 12, vec![start_rx_samples(Some(4_999))]);
    let (mock, uhd) = rx_run_out(pair, 60);
    for run in [&mock, &uhd] {
        let rows = run.segments(0);
        assert_eq!(rows.len(), 2, "C2, {}: {rows:?}", run.namespace);
        assert_eq!(rows[1], (ms(26), Some(ms(26) + 4_999 * 200)), "C2, {}: one end for both channels", run.namespace);
        assert_eq!(clock_samples(rx_clock(&run.records, "radio/rx/s0", run.t0 + ms(26))), 4_999, "C2, {}", run.namespace);
        let last = run.blocks.last().expect("blocks").header();
        assert_eq!(
            (last.channels, last.first_sample_time.ticks_in(last.first_sample_time.domain()).unwrap() + i64::from(last.len)),
            (2, 4_999),
            "C2, {}: both channels, ending at the bound",
            run.namespace
        );
    }

    // C3: stream 0 takes a bound after a Stop; stream 1 runs on to the device Stop, which comes after the bound. Both at 1 MS/s: a Stop is received by the UHD within half a microsecond of the Mock's
    // instant, which moves a cut by a sample at 2 MS/s (100 ticks) and not at 1 MS/s (200).
    let two_at_1_msps = [
        ("radio.rx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.c1.stream", eq(Scalar::from(1))),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap())),
        ("radio.rx.s1.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap())),
    ];
    let mut pair = Started::new(selector2, &two_at_1_msps, &["rx0", "rx1"]);
    pair.to(10);
    pair.stop_both("rx/s0");
    pair.mock.step(pair.t0 + ms(11));
    pair.take_uhd_actions();
    rx_submit(&mut pair, 12, vec![start_rx_samples(Some(10_000))]);
    pair.to(60);
    pair.stop_both("");
    pair.mock.step(pair.t0 + ms(61));
    pair.take_uhd_actions();
    let (mock, uhd) = rx_run_out(pair, 100);
    for run in [&mock, &uhd] {
        let (s0, s1) = (run.segments(0), run.segments(1));
        assert_eq!(s0.len(), 2, "C3, {}: {s0:?}", run.namespace);
        assert_eq!(s1.len(), 1, "C3, {}: {s1:?}", run.namespace);
        let (origin, end) = s0[1];
        assert_eq!(end, Some(origin + 10_000 * 200), "C3, {}: stream 0 ends at its bound", run.namespace);
        assert_eq!(clock_samples(rx_clock(&run.records, "radio/rx/s0", run.t0 + origin)), 10_000, "C3, {}", run.namespace);
        assert_eq!(s1[0].1, Some(ms(61)), "C3, {}: stream 1 is cut by the device Stop at 61 ms, not by stream 0's bound", run.namespace);
        // The registered SampleClock of stream 1 ends there too, not at stream 0's bound.
        let s1_clock = rx_clock(&run.records, "radio/rx/s1", run.t0 + s1[0].0);
        assert_eq!(s1_clock.2.map(|end| end - run.t0), Some(ms(61)), "C3, {}: stream 1's clock ends at the device Stop", run.namespace);
    }
    assert_eq!(mock.segments(0), uhd.segments(0), "C3: the same origins and ends for stream 0");
}

// ---------------------------------------------------------------- RX-4: the receive Replay (test plan §5)
//
// The Mock and the UHD Module on the Fake take the same Actions; blocks (their clock, first sample, length, gap and loss), events (each stream's, kind by kind), clocks, `segments` rows, the receive
// counters and the envelope's `replay` object must be equal. Not compared: when a block reaches the host, and the `async` section. Left out: an overrun at sample 0 (the UHD Module reads it as a radio
// that did not start) or at the last sample (it reads it as a full record), a booking between an overrun's cut and its settling (the ledger still has the planned length), and `rx_record_samples` of an
// abort that comes while the counts settle (which side counted depends on how far the settling got).

/// One published block: its clock's origin from T0, first sample, length, flags and loss.
type RxBlock = (i64, i64, u32, BlockFlags, Option<u64>);

#[derive(PartialEq, Debug)]
struct RxSide {
    /// The rig's T0 on the root: the lattices count from the root's zero, not from here.
    t0: i64,
    /// Each refusal's receipt from T0, in order.
    refused_at: Vec<i64>,
    /// Each receive link's blocks.
    blocks: Vec<Vec<RxBlock>>,
    /// Each source's events by kind, in order: the time (in its clock, or from T0 on the root) and the payload, the root instants in it from T0, the Provider's prefix off a refusal.
    events: BTreeMap<(String, String), Vec<String>>,
    clocks: Vec<ClockRow>,
    segments: Vec<SegmentRow>,
    ends: Vec<Option<i64>>,
    stats: BTreeMap<String, i64>,
    replay_envelope: serde_json::Value,
}

struct RxCase {
    channels: usize,
    streams: usize,
    rate_hz: f64,
    fake_faults: Vec<FakeFault>,
    mock_faults: Vec<(&'static str, i64)>,
    full: Vec<(i64, i64)>,
}

impl Default for RxCase {
    fn default() -> RxCase {
        RxCase { channels: 1, streams: 1, rate_hz: 1e6, fake_faults: vec![], mock_faults: vec![], full: vec![] }
    }
}

struct RxPair {
    pair: Started,
    blocks: [Vec<Vec<BlockRef>>; 2],
    now_ms: i64,
}

fn rx_replay_selector(channels: usize) -> BTreeMap<Ident, Value> {
    let mut selector = selector(&["0:A:ubx:0", "0:B:ubx:0"][..channels], &[]);
    selector.insert(Ident::parse("rx_replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
    selector
}

impl RxPair {
    fn new(case: RxCase) -> RxPair {
        let keys: Vec<(String, Constraint)> = (0..case.channels)
            .map(|c| (format!("radio.rx.c{c}.stream"), eq(Scalar::from((c % case.streams) as i64))))
            .chain((0..case.streams).map(|k| (format!("radio.rx.s{k}.sample_rate_hz"), eq(Scalar::try_from(case.rate_hz).unwrap()))))
            .collect();
        let constraints: Vec<(&str, Constraint)> = keys.iter().map(|(name, constraint)| (name.as_str(), constraint.clone())).collect();
        let faults = case.mock_faults.iter().map(|(fault, at_ns)| json!({ "at_ns": at_ns, "fault": fault, "target": "radio" })).collect();
        let environment = BTreeMap::from([(Namespace::parse("sim.faults").unwrap(), serde_json::Value::Array(faults))]);
        let fake = FakeConfig { replay: Some(ezsdr_radio_uhd::FakeReplayConfig::default()), faults: case.fake_faults, ..FakeConfig::default() };
        let ports = &["rx0", "rx1"][..case.streams];
        let ranges = (!case.full.is_empty()).then_some(case.full.as_slice());
        let pair = Started::build(rx_replay_selector(case.channels), &constraints, ports, fake, BTreeMap::new(), environment, ranges, false);
        let blocks = [vec![Vec::new(); case.streams], vec![Vec::new(); case.streams]];
        RxPair { pair, blocks, now_ms: 5 }
    }

    fn take(&mut self) {
        for (side, links) in [&self.pair.mock.rx_links, &self.pair.uhd.rx_links].into_iter().enumerate() {
            for (k, link) in links.iter().enumerate() {
                self.blocks[side][k].extend(link.take_blocks());
            }
        }
    }

    /// Both carried to relative `ms`, a millisecond at a time, the links emptied on the way (they keep 64 blocks).
    fn to(&mut self, ms_to: i64) {
        while self.now_ms < ms_to {
            self.now_ms += 1;
            self.pair.to(self.now_ms);
            self.take();
        }
    }

    /// `action(root, t0)` pushed to both at relative `at` ms: each takes it a millisecond later, at one instant.
    fn push_at(&mut self, at: i64, action: impl Fn(ClockDomainId, i64) -> Action) {
        self.to(at);
        self.pair.mock.push(action(self.pair.mock.root, self.pair.t0));
        self.pair.uhd.push(action(self.pair.uhd.root, self.pair.uhd_t0));
        self.pair.mock.step(self.pair.t0 + ms(at + 1));
        self.pair.take_uhd_actions();
        self.now_ms = at + 1;
        self.take();
    }

    /// `start_rx` of stream `k` for `samples` at `at_ms`, at relative `from_ms` or untimed.
    fn start(&mut self, at_ms: i64, k: usize, samples: i64, from_ms: Option<i64>) {
        self.push_at(at_ms, |root, t0| start_rx_at(k, Some(samples), from_ms.map(|from| TimePoint::new(root, t0 + ms(from)))));
    }

    fn stop_stream(&mut self, at_ms: i64, k: usize) {
        self.push_at(at_ms, |_, _| Action::Stop { target: Some(Target::Resource { resource: Ident::parse("radio").unwrap(), path: format!("rx/s{k}") }) });
    }

    /// Both ended at relative `at` ms, orderly or aborted.
    fn end(mut self, at: i64, abort: bool) -> [RxSide; 2] {
        self.to(at);
        // The Fake's clock stands a microsecond past every wait's end: MockRadio ends at the same instant.
        self.pair.mock.step(self.pair.t0 + ms(at) + ms(1) / 1_000);
        let (mock_events, uhd_events) = (self.pair.mock.events(), self.pair.uhd.events());
        let mock = if abort { self.pair.mock.finish_abort_in_place() } else { self.pair.mock.finish_in_place() };
        let uhd = if abort { self.pair.uhd.finish_abort_in_place() } else { self.pair.uhd.finish_in_place() };
        self.take();
        let events = [mock_events.into_iter().chain(self.pair.mock.events()).collect::<Vec<_>>(), uhd_events.into_iter().chain(self.pair.uhd.events()).collect()];
        let t0 = [self.pair.t0, self.pair.uhd_t0];
        let clocks = [&self.pair.mock.clocks, &self.pair.uhd.clocks];
        let instances = [mock, uhd];
        let [mock_blocks, uhd_blocks] = self.blocks;
        let blocks = [mock_blocks, uhd_blocks];
        let sides: Vec<RxSide> = (0..2).map(|side| rx_side(["mock", "uhd"][side], t0[side], clocks[side], &instances[side], &events[side], &blocks[side])).collect();
        sides.try_into().expect("two sides")
    }
}

fn rx_side(name: &str, t0: i64, clocks: &ClockRegistry, instance: &ProviderInstance, events: &[Event], blocks: &[Vec<BlockRef>]) -> RxSide {
    let records = clocks.sample_clock_records();
    let origin_of = |domain: ClockDomainId| records.iter().find(|record| record.domain == domain).map(|record| record.origin.ticks_in(record.root).unwrap() - t0);
    let blocks = blocks
        .iter()
        .map(|link| {
            link.iter()
                .map(|block| {
                    let header = block.header();
                    let domain = header.first_sample_time.domain();
                    let first = header.first_sample_time.ticks_in(domain).unwrap();
                    (origin_of(domain).expect("a block's clock is registered"), first, header.len, header.flags, header.lost)
                })
                .collect()
        })
        .collect();
    let mut by_kind: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let mut refused_at = Vec::new();
    for event in events {
        let ezsdr_kernel::event::EventSource::Node { node } = &event.source else { continue };
        let domain = event.time.domain();
        let ticks = event.time.ticks_in(domain).unwrap();
        // A refusal's time is its receipt: the UHD Module takes a pushed Action at its own poll, up to a microsecond before MockRadio's round, so these are compared apart (`alike`).
        if event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED {
            refused_at.push(ticks - t0);
        }
        let time = if event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED {
            "receipt".to_owned()
        } else {
            origin_of(domain).map_or_else(|| format!("T0+{}", ticks - t0), |origin| format!("clock {origin}: {ticks}"))
        };
        let mut payload = event.payload.clone();
        if event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW {
            let overflow = ezsdr_radio::payloads::RxOverflowPayload::from_payload(&payload).expect("an overflow payload");
            payload = json!({ "cause": if overflow.cause == ezsdr_radio::payloads::RxOverflowCause::Overrun { "overrun" } else { "sequence" }, "lost": overflow.lost });
        }
        for field in ["requested", "applied", "configured"] {
            if let Some(at) = payload.get(field).and_then(|point| point["ticks"].as_i64()) {
                payload[field] = json!(at - t0);
            }
        }
        if let Some(reason) = payload.get("reason").and_then(|reason| reason.as_str()) {
            let reason = reason.strip_prefix("MR-29: ").or_else(|| reason.strip_prefix("UR-26: ")).unwrap_or(reason).to_owned();
            payload["reason"] = json!(reason);
        }
        by_kind.entry((node.path().to_owned(), event.kind.as_str().to_owned())).or_default().push(format!("{:?} at {time} {payload}", event.severity));
    }
    let mut clock_rows: Vec<ClockRow> = records
        .iter()
        .filter_map(|record| {
            let origin = record.origin.ticks_in(record.root).unwrap();
            let end = record.ended_at.map(|end| end.ticks_in(record.root).unwrap() - t0);
            Some((record.stream()?.path().to_owned(), (record.root_ticks_per_tick.num(), record.root_ticks_per_tick.den()), origin - t0, end))
        })
        .collect();
    clock_rows.sort();
    let namespace = format!("ezsdr.radio.{name}.segments");
    let written = instance.sections.contains_key(&Namespace::parse(&namespace).unwrap());
    let mut segments = if written { segment_rows(instance, &namespace, t0) } else { Vec::new() };
    let ends = segments.iter().map(|row| segment_end(instance, &namespace, t0, row.1, row.3)).collect();
    // RM-43: `sequence` is an order, never a count: MockRadio counts arrivals from 0 and the UHD Module from 1, so each is compared as its rank.
    let mut arrivals: Vec<Option<u64>> = segments.iter().map(|row| row.2).collect();
    arrivals.sort();
    for row in &mut segments {
        row.2 = row.2.map(|sequence| arrivals.iter().position(|a| *a == Some(sequence)).expect("listed") as u64);
    }
    let section = |suffix: &str| instance.sections[&Namespace::parse(&format!("ezsdr.radio.{name}.{suffix}")).unwrap()].clone();
    // The receive counters both Providers keep; the UHD Module's host-path ones beside them stay 0.
    let compared = ["rx_record_samples", "rx_unread_samples", "rx_readout_retries", "rx_stops_applied", "rx_blocks", "rx_samples", "rx_link_discarded_samples"];
    let section_stats = section("stats");
    let stats = section_stats.as_object().expect("stats");
    for (key, value) in stats.iter().filter(|(key, _)| key.starts_with("rx_") && !compared.contains(&key.as_str())) {
        assert_eq!(value.as_i64(), Some(0), "{name}: {key}");
    }
    // The receive Replay's three are there from the start (RM-42); a Provider may leave the others out until they count.
    for key in &compared[..3] {
        assert!(stats.contains_key(*key), "{name}: no {key}");
    }
    let stats = compared.iter().map(|key| (key.to_string(), stats.get(*key).map_or(0, |value| value.as_i64().unwrap()))).collect();
    RxSide { t0, refused_at, blocks, events: by_kind, clocks: clock_rows, segments, ends, stats, replay_envelope: section("envelope")["replay"].clone() }
}

fn start_rx_at(k: usize, samples: Option<i64>, at: Option<TimePoint>) -> Action {
    Action::Command {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: format!("rx/s{k}") },
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params: samples.map(|n| BTreeMap::from([(key(ezsdr_radio::RX_SAMPLES), Value::from(n))])).unwrap_or_default(),
        at: at.map(ezsdr_kernel::time::AbsoluteDeadline::new),
    }
}

impl RxSide {
    fn samples(&self, link: usize) -> i64 {
        self.blocks[link].iter().map(|block| i64::from(block.2)).sum()
    }

    fn events_of(&self, kind: &str) -> Vec<&String> {
        self.events.iter().filter(|((_, k), _)| k == kind).flat_map(|(_, events)| events).collect()
    }
}

/// The two Providers agree on everything compared; hands the Mock's side back for the scenario's own asserts.
fn alike([mock, uhd]: [RxSide; 2]) -> RxSide {
    assert_eq!(mock.blocks, uhd.blocks, "blocks");
    assert_eq!(mock.events, uhd.events, "events");
    assert_eq!(mock.clocks, uhd.clocks, "clocks");
    assert_eq!((&mock.segments, &mock.ends), (&uhd.segments, &uhd.ends), "segments");
    assert_eq!(mock.stats, uhd.stats, "stats");
    assert_eq!(mock.replay_envelope, uhd.replay_envelope, "envelope");
    assert_eq!(mock.refused_at.len(), uhd.refused_at.len(), "refusals");
    for (theirs, ours) in mock.refused_at.iter().zip(&uhd.refused_at) {
        assert!((theirs - ours).abs() <= ms(1) / 1_000, "refused at {theirs} and {ours}");
    }
    mock
}

/// Each of `side`'s clocks begins at the first instant of the `d`-tick lattice, counted from the root's zero, at or after T0 + `nominal`: exactly the rounding, whatever T0's own phase is. `nominal` is the
/// receipt or the instant plus the lead; a receipt may be a microsecond early.
fn assert_on_the_lattice(side: &RxSide, d: i64, nominal: i64, early: i64) {
    let first = |at: i64| (side.t0 + at + d - 1).div_euclid(d) * d - side.t0;
    for clock in &side.clocks {
        assert!((first(nominal - early)..=first(nominal)).contains(&clock.2), "origin {} from T0, not the lattice instant at or after {nominal} ({})", clock.2, first(nominal));
    }
}

/// As `alike`, at `d` root ticks a sample: T0 is on the 200-tick lattice only (`Started::build`), at another phase of a coarser one in each rig, so the two origins lie less than a sample apart. Each is
/// held to its own lattice instant (`assert_on_the_lattice`); then each segment's origin, its blocks', its clock's and its end move together to MockRadio's before the comparison.
fn alike_on_the_lattice([mock, mut uhd]: [RxSide; 2], d: i64, nominal: i64, early: i64) -> RxSide {
    assert_on_the_lattice(&mock, d, nominal, 0);
    assert_on_the_lattice(&uhd, d, nominal, early);
    for (index, theirs) in mock.clocks.iter().enumerate() {
        let origin = uhd.clocks[index].2;
        let delta = theirs.2 - origin;
        uhd.clocks[index].2 += delta;
        uhd.clocks[index].3 = uhd.clocks[index].3.map(|end| end + delta);
        for block in uhd.blocks.iter_mut().flatten().filter(|block| block.0 == origin) {
            block.0 += delta;
        }
        for (row, end) in uhd.segments.iter_mut().zip(&mut uhd.ends).filter(|(row, _)| row.3 == origin) {
            row.3 += delta;
            *end = end.map(|end| end + delta);
        }
    }
    alike([mock, uhd])
}

/// As `alike`, for a Run that ends in the middle of a readout: how far each got is when its blocks reach the host, so the blocks are each a prefix of the same segment and each side accounts for every
/// sample of `samples`: published or `RX_UNREAD`.
fn alike_but_for_the_split(sides: [RxSide; 2], samples: i64) {
    let [mock, uhd] = &sides;
    for (side, name) in [(mock, "mock"), (uhd, "uhd")] {
        let (published, unread) = (side.samples(0), side.stats["rx_unread_samples"]);
        assert!(published > 0 && published < samples, "{name}: the end found the readout under way: {published}");
        assert_eq!(published + unread, samples, "{name}: every sample is published or told unread");
        assert_eq!(side.events_of(ezsdr_radio::kinds::RX_UNREAD).len(), 1, "{name}");
        assert!(
            side.events_of(ezsdr_radio::kinds::RX_UNREAD)[0].contains(&format!("clock {}: {published} ", side.clocks[0].2)),
            "{name}: unread from the first sample not published: {:?}",
            side.events
        );
        assert!(side.events_of(ezsdr_radio::kinds::RX_OVERFLOW).is_empty(), "{name}: no false tail");
    }
    // RM-40: the UHD Module reads at the link's pace and publishes a block no later than MockRadio.
    assert!(uhd.samples(0) >= mock.samples(0), "{} and {}", uhd.samples(0), mock.samples(0));
    let shared = mock.blocks[0].len().min(uhd.blocks[0].len());
    assert_eq!(mock.blocks[0][..shared], uhd.blocks[0][..shared], "the common prefix");
    assert_eq!(mock.clocks, uhd.clocks, "clocks");
    assert_eq!((&mock.segments, &mock.ends), (&uhd.segments, &uhd.ends), "segments");
    for key in ["rx_record_samples", "rx_stops_applied", "rx_readout_retries"] {
        assert_eq!(mock.stats[key], uhd.stats[key], "{key}");
    }
    assert_eq!(mock.replay_envelope, uhd.replay_envelope, "envelope");
}

#[test]
fn rx4_d01_a_receive_replay_radio_records_nothing_at_t0() {
    let pair = RxPair::new(RxCase::default());
    let calls = pair.pair.uhd.device.calls();
    assert!(!calls.iter().any(|call| call.starts_with("rx_start") || call.starts_with("replay_rx_start")), "nothing is started: {calls:?}");
    let side = alike(pair.end(60, false));
    assert!(side.blocks[0].is_empty() && side.segments.is_empty() && side.clocks.is_empty() && side.events.is_empty(), "{side:?}");
    assert_eq!(side.stats.get("rx_record_samples"), Some(&0), "the three counters are there from the start: {:?}", side.stats);
}

#[test]
fn rx4_d02_the_receive_replay_refusals_are_alike() {
    // RM-12: the five texts, each naming its Action, each booking and staging nothing: the cold frequency set before them is taken by the start after them.
    let mut pair = RxPair::new(RxCase::default());
    pair.push_at(10, |_, _| Action::UpdateParameter {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: String::new() },
        key: key("radio.rx.c0.frequency_hz"),
        value: Value::num(1.25e9).unwrap(),
        class: ezsdr_kernel::module_api::UpdateClass::Cold,
        at: None,
    });
    let max = ezsdr_radio::channels::Description::new(&ezsdr_radio::channels::from_selector(&mock_binding(rx_replay_selector(1)).selector).unwrap(), 2_000)
        .envelope()
        .replay
        .and_then(|r| r.rx)
        .unwrap()
        .record_max_samples as i64;
    let command = |params: Vec<(&'static str, i64)>| {
        move |_: ClockDomainId, _: i64| Action::Command {
            target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: "rx/s0".to_owned() },
            ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
            verb: Ident::parse("start_rx").unwrap(),
            params: params.iter().map(|(name, n)| (key(name), Value::from(*n))).collect(),
            at: None,
        }
    };
    let cases = [vec![], vec![("radio.rx.samples", 0)], vec![("radio.rx.samples", max + 2)], vec![("radio.rx.samples", 1_001)], vec![("radio.now", 1)]];
    for (i, params) in cases.into_iter().enumerate() {
        pair.push_at(12 + 2 * i as i64, command(params));
    }
    pair.start(24, 0, 4_000, None);
    pair.to(60);
    let calls = pair.pair.uhd.device.calls();
    let side = alike(pair.end(90, false));
    let refused: Vec<serde_json::Value> = side.events_of(ezsdr_radio::kinds::COMMAND_REJECTED).iter().map(|e| serde_json::from_str(&e[e.find('{').unwrap()..]).unwrap()).collect();
    let reasons: Vec<&str> = refused.iter().map(|payload| payload["reason"].as_str().unwrap()).collect();
    assert_eq!(
        reasons,
        [
            "RM-12: start_rx on a receive Replay radio needs radio.rx.samples, the samples to record".to_owned(),
            "RM-12: start_rx radio.rx.samples must be an Int of at least 1".to_owned(),
            format!("RM-12: start_rx radio.rx.samples {} is more than the {max} samples the device memory holds per channel of this stream (radio.rx.record_max_samples)", max + 2),
            "RM-12: start_rx radio.rx.samples 1001 is not a multiple of 2 (radio.rx.record_align_samples)".to_owned(),
            "RM-12: start_rx takes no param radio.now".to_owned(),
        ]
    );
    let actions: Vec<u64> = refused.iter().map(|payload| payload["action"].as_u64().unwrap()).collect();
    assert!(actions.windows(2).all(|pair| pair[0] < pair[1]), "each names its own Action: {actions:?}");
    assert_eq!((side.segments.len(), side.samples(0)), (1, 4_000), "only the last one booked");
    assert!(calls.iter().any(|call| call.starts_with("apply rx 0 ") && call.contains("freq=1250000000 ")), "the staged frequency reached it: {calls:?}");
}

#[test]
fn rx4_d03_the_ready_instant_and_origin_are_alike() {
    // RM-25, RM-40: an untimed start, one at an instant, one booked while the one before is read out, and one after a Stop: the same origins on both.
    let mut pair = RxPair::new(RxCase::default());
    pair.start(10, 0, 4_000, None);
    pair.start(12, 0, 4_000, Some(100));
    // Its predecessor records 100 to 104 ms and is read out from about 114 ms: this one is received in that time.
    pair.start(120, 0, 4_000, None);
    pair.start(130, 0, 100_000, None);
    pair.stop_stream(200, 0);
    pair.start(202, 0, 4_000, None);
    let side = alike(pair.end(330, false));
    assert_eq!(side.segments.len(), 5, "{:?}", side.segments);
    assert_eq!(side.segments[1].3, ms(100), "the one with an instant begins there");
    assert!(side.ends[3].unwrap() - side.segments[3].3 < 100_000 * 200, "the Stop cut the fourth");
    assert_eq!(side.samples(0), 16_000 + (side.ends[3].unwrap() - side.segments[3].3) / 200);
}

#[test]
fn rp_r_s1_parity_a_timed_bounded_receive() {
    let mut pair = RxPair::new(RxCase::default());
    pair.start(10, 0, 10_000, Some(30));
    let side = alike(pair.end(100, false));
    assert_eq!((side.segments.len(), side.segments[0].3, side.samples(0), side.stats["rx_unread_samples"]), (1, ms(30), 10_000, 0), "{side:?}");
}

#[test]
fn rp_r_s1b_parity_the_run_ends_before_and_during_the_readout() {
    // Ends 1 ms after the record: nothing is out on either side.
    let mut pair = RxPair::new(RxCase::default());
    pair.start(10, 0, 100_000, Some(30));
    let side = alike(pair.end(131, false));
    assert_eq!((side.samples(0), side.stats["rx_unread_samples"]), (0, 100_000), "{side:?}");
    // Ends while 4 MB are read at 80 MB/s.
    let mut pair = RxPair::new(RxCase::default());
    pair.start(10, 0, 1_000_000, Some(30));
    alike_but_for_the_split(pair.end(1_070, false), 1_000_000);
}

#[test]
fn rp_r_s5_parity_a_start_behind_a_bound() {
    let mut pair = RxPair::new(RxCase::default());
    pair.start(10, 0, 10_000, Some(30));
    // At an instant before the first one's end: it is queued behind it, and does not cut it.
    pair.start(15, 0, 4_000, Some(35));
    let side = alike(pair.end(150, false));
    assert_eq!((side.segments.len(), side.ends[0], side.samples(0)), (2, Some(ms(40)), 14_000), "{side:?}");
}

#[test]
fn rp_r_s5b_parity_a_stop_cuts_a_and_b_follows() {
    let mut pair = RxPair::new(RxCase::default());
    pair.start(10, 0, 100_000, Some(30));
    pair.stop_stream(50, 0);
    // B records 100 to 140 ms: across 130 ms, where A's own bound was before the Stop.
    pair.start(60, 0, 40_000, Some(100));
    let side = alike(pair.end(260, false));
    assert_eq!((side.segments.len(), side.ends[0], side.segments[1].3), (2, Some(ms(51)), ms(100)), "{side:?}");
    assert_eq!((side.samples(0), side.ends[1]), (21_000 + 40_000, Some(ms(140))));
}

#[test]
fn rp_r_s5c_parity_a_cold_value_goes_to_the_later_booking() {
    let mut pair = RxPair::new(RxCase::default());
    pair.start(10, 0, 20_000, Some(30));
    pair.push_at(35, |_, _| Action::UpdateParameter {
        target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: String::new() },
        key: key("radio.rx.c0.frequency_hz"),
        value: Value::num(1.25e9).unwrap(),
        class: ezsdr_kernel::module_api::UpdateClass::Cold,
        at: None,
    });
    pair.start(40, 0, 4_000, Some(60));
    let calls_of = |pair: &RxPair| pair.pair.uhd.device.calls().into_iter().filter(|call| call.starts_with("apply rx 0 ")).collect::<Vec<_>>();
    pair.to(120);
    let applied = calls_of(&pair);
    assert_eq!(applied.len(), 3, "prepare, A and B: {applied:?}");
    assert!(applied[1].contains("freq=1000000000 ") && applied[2].contains("freq=1250000000 "), "{applied:?}");
    let [mock, uhd] = pair.end(150, false);
    let side = alike([mock, uhd]);
    assert_eq!((side.segments.len(), side.samples(0)), (2, 24_000), "{side:?}");
}

#[test]
fn rp_r_s6_parity_a_stop_during_the_record() {
    // D = 200: T0 and the Stop are on the sample lattice, so everything is equal.
    let mut pair = RxPair::new(RxCase::default());
    pair.start(10, 0, 100_000, Some(30));
    pair.stop_stream(70, 0);
    let side = alike(pair.end(200, false));
    let cut = (ms(71) - ms(30)) / 200;
    assert_eq!((side.ends[0], side.samples(0)), (Some(ms(30) + cut * 200), cut), "{side:?}");
    assert!(side.events.is_empty(), "no false tail: {:?}", side.events);
    // D = 2040 and D = 1: the lattice is counted from the root's zero, and the two take the Stop at receipts under a microsecond apart (the UHD Module's is the earlier here), so each side cuts at its own receipt on its own lattice.
    for (rate_hz, samples, d) in [(200e6 / 2040.0, 10_000, 2040), (200e6, 2_000_000, 1)] {
        let stop_at = if d == 1 { 33 } else { 70 };
        let mut pair = RxPair::new(RxCase { rate_hz, ..RxCase::default() });
        pair.start(10, 0, samples, Some(30));
        pair.stop_stream(stop_at, 0);
        let sides = pair.end(200, false);
        for side in &sides {
            let (origin, end) = (side.segments[0].3, side.ends[0].unwrap());
            assert!(origin >= ms(30) && origin < ms(30) + d, "D = {d}: {origin}");
            assert!((end - ms(stop_at + 1)).abs() <= 2_000.max(2 * d), "D = {d}: cut at the Stop's receipt: {end}");
            assert_eq!(side.samples(0), (end - origin) / d, "D = {d}: all up to the cut");
            assert!(side.events.is_empty(), "D = {d}: no false tail: {:?}", side.events);
            assert_eq!(side.clocks, [("radio/rx/s0".to_owned(), (d as u64, 1), origin, Some(end))], "D = {d}");
            assert_on_the_lattice(side, d, ms(30), 0);
            for (key, want) in [("rx_samples", side.samples(0)), ("rx_record_samples", side.samples(0)), ("rx_blocks", side.blocks[0].len() as i64), ("rx_stops_applied", 1)] {
                assert_eq!(side.stats[key], want, "D = {d}: {key}");
            }
            for key in ["rx_unread_samples", "rx_readout_retries", "rx_link_discarded_samples"] {
                assert_eq!(side.stats[key], 0, "D = {d}: {key}");
            }
        }
        assert_eq!(sides[0].replay_envelope, sides[1].replay_envelope, "D = {d}");
        if d != 1 {
            assert!((sides[0].samples(0) - sides[1].samples(0)).abs() <= 1, "{sides:?}");
        }
    }
}

#[test]
fn rp_r_s7_parity_an_abort_tells_nothing() {
    // While recording, and while reading.
    let mut pair = RxPair::new(RxCase::default());
    pair.start(10, 0, 100_000, Some(30));
    let side = alike(pair.end(60, true));
    assert_eq!(side.samples(0), 0, "{side:?}");
    assert!(side.events.is_empty(), "{:?}", side.events);
    let mut pair = RxPair::new(RxCase::default());
    pair.start(10, 0, 1_000_000, Some(30));
    let [mock, uhd] = pair.end(1_070, true);
    for side in [&mock, &uhd] {
        assert!(side.samples(0) > 0 && side.samples(0) < 1_000_000, "the abort found the readout under way: {}", side.samples(0));
        assert!(side.events.is_empty(), "{:?}", side.events);
        assert_eq!(side.stats["rx_unread_samples"], 0);
    }
    assert!(uhd.samples(0) >= mock.samples(0), "{} and {}", uhd.samples(0), mock.samples(0));
    assert_eq!((&mock.clocks, &mock.segments, &mock.ends), (&uhd.clocks, &uhd.segments, &uhd.ends));
    for key in ["rx_record_samples", "rx_stops_applied"] {
        assert_eq!(mock.stats[key], uhd.stats[key], "{key}");
    }
}

#[test]
fn rp_r_s8_parity_an_overrun_ends_the_record() {
    // The radio overruns at sample 4 000 of the segment that begins 30 ms after T0.
    let mut pair = RxPair::new(RxCase { fake_faults: vec![FakeFault::ReplayRecordOverrun(0, 4_000)], mock_faults: vec![("rx_overflow", 34_000_000)], ..RxCase::default() });
    pair.start(10, 0, 20_000, Some(30));
    let side = alike(pair.end(150, false));
    assert_eq!(side.samples(0), 3_998, "{side:?}");
    let told = side.events_of(ezsdr_radio::kinds::RX_OVERFLOW);
    assert!(told.len() == 1 && told[0].contains("\"cause\":\"overrun\"") && told[0].contains("\"lost\":16002"), "{told:?}");
}

#[test]
fn rp_r_s16_parity_the_run_ends_while_recording() {
    let mut pair = RxPair::new(RxCase::default());
    pair.start(10, 0, 100_000, Some(30));
    let side = alike(pair.end(60, false));
    // The end is a microsecond, one sample, past 60 ms.
    assert_eq!((side.samples(0), side.stats["rx_unread_samples"]), (0, 30_001), "{side:?}");
}

#[test]
fn rp_r_s16b_s16d_parity_the_run_ends_with_one_reading_and_one_queued() {
    let mut pair = RxPair::new(RxCase { channels: 2, streams: 2, ..RxCase::default() });
    pair.start(10, 0, 1_000_000, Some(30));
    pair.start(15, 1, 4_000, Some(40));
    let [mock, uhd] = pair.end(1_070, false);
    for side in [&mock, &uhd] {
        assert!(side.samples(0) > 0 && side.samples(0) < 1_000_000, "the first is being read: {}", side.samples(0));
        assert_eq!(side.samples(1), 0, "the second waits");
        assert_eq!(side.stats["rx_unread_samples"], 1_000_000 - side.samples(0) + 4_000);
        assert!(side.events_of(ezsdr_radio::kinds::RX_OVERFLOW).is_empty(), "{:?}", side.events);
        let of = |stream: &str| side.events.iter().find(|((source, kind), _)| source.ends_with(stream) && kind == ezsdr_radio::kinds::RX_UNREAD).map(|(_, told)| told.clone()).expect("an RX_UNREAD");
        // The first's on its segment's clock at the first sample not published; the second has no block, so no clock: on the root.
        let (first, second) = (of("rx/s0"), of("rx/s1"));
        assert!(first.len() == 1 && first[0].contains(&format!("clock {}: {} ", ms(30), side.samples(0))), "{first:?}");
        assert!(second.len() == 1 && second[0].contains(&format!("T0+{} ", ms(40))) && second[0].contains("\"lost\":4000"), "{second:?}");
    }
    assert!(uhd.samples(0) >= mock.samples(0), "{} and {}", uhd.samples(0), mock.samples(0));
    let shared = mock.blocks[0].len().min(uhd.blocks[0].len());
    assert_eq!(mock.blocks[0][..shared], uhd.blocks[0][..shared], "the common prefix");
    assert_eq!(mock.clocks, uhd.clocks, "clocks");
    assert_eq!((&mock.segments, &mock.ends), (&uhd.segments, &uhd.ends));
    for key in ["rx_record_samples", "rx_stops_applied", "rx_readout_retries"] {
        assert_eq!(mock.stats[key], uhd.stats[key], "{key}");
    }
    assert_eq!(mock.replay_envelope, uhd.replay_envelope, "envelope");
}

#[test]
fn rp_r_s19_parity_a_full_block_link_during_the_readout() {
    let mut pair = RxPair::new(RxCase { full: vec![(4_000, 9_000)], ..RxCase::default() });
    pair.start(10, 0, 20_000, Some(30));
    let side = alike(pair.end(150, false));
    assert_eq!((side.samples(0), side.stats["rx_link_discarded_samples"]), (14_000, 6_000), "{side:?}");
    assert_eq!(side.events_of(ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).len(), 1);
    assert_eq!(side.blocks[0].iter().filter(|block| block.3.contains(BlockFlags::GAP_BEFORE)).map(|block| block.4).collect::<Vec<_>>(), [Some(6_000)]);
}

#[test]
fn rp_r_s20_parity_one_short_port_cuts_both() {
    // Port 1 alone overruns at sample 5 000; MockRadio's fault names the stream.
    let mut pair = RxPair::new(RxCase { channels: 2, fake_faults: vec![FakeFault::ReplayRecordOverrun(1, 5_000)], mock_faults: vec![("rx_overflow", 35_000_000)], ..RxCase::default() });
    pair.start(10, 0, 20_000, Some(30));
    let side = alike(pair.end(150, false));
    assert_eq!(side.samples(0), 4_998, "{side:?}");
    let told = side.events_of(ezsdr_radio::kinds::RX_OVERFLOW);
    assert!(told.len() == 1 && told[0].contains("\"lost\":15002"), "{told:?}");
}

#[test]
fn rp_r_s24_parity_a_short_untimed_record_at_the_lowest_rate() {
    let mut pair = RxPair::new(RxCase { rate_hz: 200e6 / 2040.0, ..RxCase::default() });
    pair.start(10, 0, 1_000, None);
    // Untimed, taken at 11 ms: the origin is the lattice instant at or after the receipt and the 10 ms lead.
    let side = alike_on_the_lattice(pair.end(200, false), 2040, ms(11) + ms(10), ms(1) / 1_000);
    assert_eq!(side.samples(0), 1_000);
    assert!(side.events.is_empty(), "no START_LEAD_SHORT and no LATE_COMMAND: {:?}", side.events);
}

#[test]
fn rm_40_parity_the_record_behind_one_stopped_in_its_lead() {
    // #181: at the lowest rate the sweep behind a record stopped in its lead, one packet and 3 ms (23.7 ms), is longer than the start lead: the next one, booked at once, begins behind both and is whole.
    let mut pair = RxPair::new(RxCase { rate_hz: 200e6 / 2040.0, ..RxCase::default() });
    pair.start(10, 0, 1_000, None);
    pair.stop_stream(13, 0);
    pair.start(15, 0, 1_000, None);
    let sides = pair.end(300, false);
    // Taken at 11 ms, the first was to begin 10 ms later; the second a packet, 3 ms and 10 ms behind it, whole samples of 2 040 ticks.
    let behind = 2_032 + (ms(3) + ms(10) + 2_039) / 2_040;
    let side = alike_on_the_lattice(sides, 2040, ms(11) + ms(10) + behind * 2_040, ms(1) / 1_000);
    assert_eq!((side.segments.len(), side.samples(0)), (1, 1_000), "{side:?}");
    assert!(side.events.is_empty(), "no LATE_COMMAND: {:?}", side.events);
}

/// RX-2, RX-4: what a receive Replay radio declares is `channels::Description`'s, on both Providers: the capabilities `radio.rx.record_*` and `radio.perf.rx_readout_*` hold the envelope's `replay.rx` values,
/// and a radio without `rx_replay` seals no `replay.rx` on either Provider (the values they already declared do not change).
#[test]
fn parity_receive_replay_vocabulary() {
    let mut on = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    on.insert(Ident::parse("rx_replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
    let layout = ezsdr_radio::channels::from_selector(&mock_binding(on.clone()).selector).expect("a receive Replay layout");
    let terms = ezsdr_radio::channels::Description::new(&layout, 2_000).envelope().replay.and_then(|replay| replay.rx).expect("a receive Replay radio seals `replay.rx`");
    let fake = FakeConfig { replay: Some(ezsdr_radio_uhd::FakeReplayConfig::default()), ..FakeConfig::default() };
    let (mock, uhd) = (MockRig::new(on.clone(), &[]), UhdRig::new(on, &[], fake).unwrap());
    let instances = [(mock.mock.instance(), "mock"), (uhd.radio.instance(), "uhd")];
    for (instance, name) in instances {
        let sealed = &instance.sections[&Namespace::parse(&format!("ezsdr.radio.{name}.envelope")).unwrap()]["replay"]["rx"];
        assert_eq!(*sealed, serde_json::to_value(terms).unwrap(), "{name} seals the Description's receive terms");
    }
    for (name, value) in [
        ("radio.rx.record_max_samples", i64::try_from(terms.record_max_samples).unwrap()),
        ("radio.rx.record_align_samples", i64::try_from(terms.record_align_samples).unwrap()),
        ("radio.perf.rx_readout_bytes_per_s", i64::try_from(terms.rx_readout_bytes_per_s).unwrap()),
        ("radio.perf.rx_readout_fixed_ns", terms.rx_readout_fixed_ns),
    ] {
        for (instance, provider) in instances {
            assert_eq!(instance.tree.capabilities[&key(name)], CapabilityValue::One { value: Scalar::from(value) }, "{provider} {name}");
        }
    }
    let off = selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    let (mock, uhd) = (MockRig::new(off.clone(), &[]), UhdRig::new(off, &[], FakeConfig::default()).unwrap());
    for (instance, name) in [(mock.mock.instance(), "mock"), (uhd.radio.instance(), "uhd")] {
        let envelope = &instance.sections[&Namespace::parse(&format!("ezsdr.radio.{name}.envelope")).unwrap()];
        assert!(envelope["replay"]["rx"].is_null(), "{name}: no receive terms without rx_replay");
    }
}

/// One receive command of a late-start sequence, pushed at relative `rel` ms (each Provider takes it a millisecond later).
enum LateStep {
    Stop,
    /// `start_rx` for `samples`, at relative `at` ms or untimed.
    Start(Option<i64>, Option<i64>),
    /// A cold receive frequency.
    Set,
    /// An untimed `start_rx` as the Kernel dispatches it (RS-19): its instant the X3xx command lead after the push, `untimed` set.
    Bare,
}

/// A case's name, its commands by the instant they are pushed, and the `(asked, origin)` of every start told.
type LateCase = (&'static str, Vec<(i64, LateStep)>, Vec<(i64, i64)>);

/// The `LATE_COMMAND`s of one run as `(requested, applied, event time)`, each from T0.
fn late_commands(run: &RxRun) -> Vec<(i64, i64, i64)> {
    run.events
        .iter()
        .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::LATE_COMMAND)
        .map(|event| {
            let ticks = |field: &str| event.payload[field]["ticks"].as_i64().unwrap() - run.t0;
            (ticks("requested"), ticks("applied"), event.time.ticks_in(event.time.domain()).unwrap() - run.t0)
        })
        .collect()
}

#[test]
fn rm_25_parity_a_late_start_is_told_once_when_its_segment_begins() {
    use LateStep::{Bare, Set, Start, Stop};
    // The Stop is pushed at 10 ms and taken at 11 ms, so the earliest origin after it is 26 ms (`rx_stopped_pair`).
    // Each expectation: the `(asked, origin)` of every start told, in ms from T0.
    let cases: Vec<LateCase> = vec![
        ("enough lead", vec![(10, Stop), (12, Start(Some(40), None))], vec![]),
        ("exactly the earliest", vec![(10, Stop), (12, Start(Some(26), None))], vec![]),
        ("too near", vec![(10, Stop), (12, Start(Some(14), None))], vec![(14, 26)]),
        ("in the past", vec![(10, Stop), (12, Start(Some(5), None))], vec![(5, 26)]),
        ("untimed after a stop", vec![(10, Stop), (12, Start(None, None))], vec![]),
        ("untimed behind a finite one", vec![(10, Stop), (12, Start(Some(40), Some(4_000))), (20, Start(None, None))], vec![]),
        ("two finite at one instant", vec![(10, Stop), (12, Start(Some(40), Some(4_000))), (20, Start(Some(40), Some(4_000)))], vec![(40, 59)]),
        ("inside an untimed finite one", vec![(10, Stop), (12, Start(None, Some(30_000))), (20, Start(Some(40), None))], vec![(40, 71)]),
        ("cancelled before its origin", vec![(10, Stop), (12, Start(Some(14), None)), (18, Stop)], vec![]),
        ("refused while streaming", vec![(10, Start(Some(5), None))], vec![]),
        ("the Kernel's untimed start", vec![(10, Stop), (12, Bare)], vec![]),
        // The Stop takes effect at its receipt, so it ends the bare start before it at that start's origin, 26 ms: the stream is off, the start after them is taken and follows it.
        ("a bare start stopped at once", vec![(10, Stop), (12, Bare), (13, Stop), (20, Start(Some(14), None))], vec![(14, 41)]),
        ("a value set between", vec![(10, Stop), (11, Set), (12, Start(Some(14), None))], vec![(14, 26)]),
    ];
    for (name, steps, expected) in cases {
        let mut pair = rx_fault_pair_at(&[], vec![], BTreeMap::new(), 1e6);
        for (rel, step) in steps {
            pair.to(rel);
            let action = |root: ClockDomainId, t0: i64| match step {
                Stop => Action::Stop { target: Some(Target::Resource { resource: Ident::parse("radio").unwrap(), path: "rx/s0".to_owned() }) },
                Start(at, samples) => start_rx_at(0, samples, at.map(|at| TimePoint::new(root, t0 + ms(at)))),
                Bare => start_rx_at(0, None, Some(TimePoint::new(root, t0 + ms(rel + 5)))),
                Set => Action::UpdateParameter {
                    target: Target::Resource { resource: Ident::parse("radio").unwrap(), path: String::new() },
                    key: key("radio.rx.c0.frequency_hz"),
                    value: Value::num(1.25e9).unwrap(),
                    class: ezsdr_kernel::module_api::UpdateClass::Cold,
                    at: None,
                },
            };
            if matches!(step, Bare) {
                pair.mock.push_untimed(action(pair.mock.root, pair.t0));
                pair.uhd.push_untimed(action(pair.uhd.root, pair.uhd_t0));
            } else {
                pair.mock.push(action(pair.mock.root, pair.t0));
                pair.uhd.push(action(pair.uhd.root, pair.uhd_t0));
            }
            pair.mock.step(pair.t0 + ms(rel + 1));
            pair.take_uhd_actions();
        }
        let (mock, uhd) = rx_run_out(pair, 120);
        let expected: Vec<_> = expected.into_iter().map(|(asked, origin)| (ms(asked), ms(origin), ms(origin))).collect();
        assert_eq!(late_commands(&mock), expected, "{name}: Mock");
        assert_eq!(late_commands(&uhd), expected, "{name}: UHD");
        for run in [&mock, &uhd] {
            assert!(
                run.events
                    .iter()
                    .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::LATE_COMMAND)
                    .all(|event| matches!(&event.source, ezsdr_kernel::event::EventSource::Node { node } if node.path() == "radio/rx/s0")),
                "{name}"
            );
        }
    }
}

#[test]
fn ur_17_a_device_miss_of_an_on_time_start_is_told_once() {
    // The device reports the T0 start late: UR-17's event alone, the origin asked and the restart applied.
    let pair = rx_fault_pair_at(&[], vec![FakeFault::LateStart], BTreeMap::new(), 1e6);
    let (_, uhd) = rx_run_out(pair, 120);
    let told = late_commands(&uhd);
    assert!(matches!(told[..], [(0, applied, _)] if applied > 0), "{told:?}");
}

#[test]
fn rm_25_parity_a_receive_replay_start_behind_a_readout_is_told() {
    let mut pair = RxPair::new(RxCase { channels: 2, streams: 2, ..RxCase::default() });
    pair.start(10, 0, 200_000, Some(30));
    pair.start(12, 1, 4_000, Some(30));
    // The first record of stream 0 ends at 230 ms: the cut and the start lead allow 240 ms, the readout does not.
    pair.start(20, 0, 4_000, Some(241));
    // Stream 1's first record ended at 34 ms. A start too near is cancelled before its origin: not told.
    pair.start(50, 1, 4_000, Some(52));
    pair.stop_stream(55, 1);
    let side = alike(pair.end(400, false));
    let told: Vec<_> = side.events.iter().filter(|((_, kind), _)| kind == ezsdr_radio::kinds::LATE_COMMAND).collect();
    assert_eq!(told.len(), 1, "{:?}", side.events);
    assert_eq!((told[0].0.0.as_str(), told[0].1.len()), ("radio/rx/s0", 1), "{told:?}");
    assert!(told[0].1[0].contains(&format!("\"requested\":{}", ms(241))), "{told:?}");
}

/// Note 44 RM-44 on the Replay radio: one script of bookings that ask gives each Action the same answer, with a refusal before it or not, on both Providers. No switch is set; no repeat is booked before the one before it has
/// started or ended, which only the Mock takes.
#[test]
fn rm_44_one_script_on_both_radios() {
    let ask = |(mock, uhd): (Action, Action)| {
        let ask = |mut action: Action| {
            if let Action::TxBurst { metadata, .. } = &mut action {
                metadata.insert(key("radio.report_start"), Value::from(true));
            }
            action
        };
        (ask(mock), ask(uhd))
    };
    let mut pair = replay_pair(&[(1, 1000)]);
    let wave = pair.ramp(1, 1000).clone();
    // Before its earliest start, and its own policy drops it; then a burst that is no repeat, which this radio refuses.
    rsubmit(&mut pair, 301, 91, |pair| {
        let (mock, uhd) = repeat_booking(pair, &wave, 95, DROP);
        let once = |action: Action| match action {
            Action::TxBurst { target, waveform, at, requested_at, late_policy, metadata, .. } => Action::TxBurst { target, waveform, repeat: false, at, requested_at, late_policy, metadata },
            _ => unreachable!(),
        };
        vec![ask((mock.clone(), uhd.clone())), ask((once(mock), once(uhd)))]
    });
    rsubmit(&mut pair, 302, 100, |pair| vec![ask(repeat_booking(pair, &wave, 130, SEND_ASAP))]);
    rsubmit(&mut pair, 303, 159, |_| vec![stop_both("tx/s0")]);
    // Stopped before its issue.
    rsubmit(&mut pair, 304, 200, |pair| vec![ask(repeat_booking(pair, &wave, 400, SEND_ASAP))]);
    rsubmit(&mut pair, 305, 210, |_| vec![stop_both("tx/s0")]);
    let (ended, _) = end_replay(pair, 500);
    let told = |events: &[Event]| {
        let mut by_action = BTreeMap::<u64, Vec<String>>::new();
        for event in events {
            let line = match event.kind.as_str() {
                ezsdr_radio::kinds::COMMAND_REJECTED => "refusal".to_owned(),
                ezsdr_radio::kinds::START_RESULT => event.payload["outcome"].as_str().unwrap().to_owned(),
                _ => continue,
            };
            if let Some(action) = event.payload["action"].as_u64() {
                if event.payload["kind"] != "set_timer" {
                    by_action.entry(action).or_default().push(line);
                }
            }
        }
        // In the order booked: the two rigs may number their Actions from different origins.
        by_action.into_values().collect::<Vec<_>>()
    };
    let expected: Vec<Vec<&str>> = vec![vec!["refused"], vec!["refusal", "refused"], vec!["started"], vec!["not_started"]];
    assert_eq!(told(&ended.mock_events), expected, "Mock");
    assert_eq!(told(&ended.uhd_events), expected, "UHD");
}
