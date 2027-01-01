//! A controlled Provider clock for command-order tests without host deadlines.
use super::core::Core;
use crate::bundle::Bundle;
use crate::device::{Applied, Device, DeviceError, Dir, FakeConfig, FakeDevice, Iq, RxRecv, Settings, TxCode, TxReport};
use crate::host::{ClockMode, HostClock};
use crate::profile::RESUME_MARGIN_NS;
use ezsdr_kernel::event::{ActionId, Event, EventCollector, EventHandle, EventSink, EventSource, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, ResourceId};
use ezsdr_kernel::module_api::{Fidelity, ModuleRegistry, Pacing};
use ezsdr_kernel::policy::{EventKindRegistry, Policy};
use ezsdr_kernel::run::RunError;
use ezsdr_kernel::spec::{Ident, Scalar, Value};
use ezsdr_kernel::stream::{BackPressure, BlockRef, DataLink, DropCarry, PublishOutcome};
use ezsdr_kernel::time::{ClockDomain, ClockRegistry, EpochRef, ManualTimeAuthority, Rational, TimeAuthority};
use ezsdr_radio::records::DEFAULT_RECORD_ROWS;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration as Wall;

pub(super) fn rig() -> (Arc<Core>, Arc<FakeDevice>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_with_links(Vec::new())
}

/// `rig` on a fake of `config`.
pub(super) fn rig_with_config(config: FakeConfig) -> (Arc<Core>, Arc<FakeDevice>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_with(config, Vec::new())
}

/// `rig` with the receive stream's links.
pub(super) fn rig_with_links(links: Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>) -> (Arc<Core>, Arc<FakeDevice>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_with(FakeConfig::default(), links)
}

/// `rig_with_links` on a FakeDevice of `config`, whose clock is overridden to the manual one: a test that needs a real clock builds its
/// own device and calls `rig_on`.
pub(super) fn rig_with(config: FakeConfig, links: Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>) -> (Arc<Core>, Arc<FakeDevice>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..config }));
    let (core, time, events) = rig_on(device.clone(), links, 2_000);
    (core, device, time, events)
}

/// `rig` with the Run's Command inputs, for a test that books a waveform (UR-21: a burst's
/// bytes must be an input of its Run).
pub(super) fn rig_with_inputs(inputs: BTreeMap<ContentHash, Arc<[u8]>>) -> (Arc<Core>, Arc<FakeDevice>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
    let (core, time, events) = rig_on_inputs(device.clone(), Vec::new(), 2_000, inputs);
    (core, device, time, events)
}

/// The rig on any device, with `block_len`.
pub(super) fn rig_on(device: Arc<dyn Device>, links: Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>, block_len: u32) -> (Arc<Core>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_on_inputs(device, links, block_len, BTreeMap::new())
}

/// `rig_on` with the Run's Command inputs.
pub(super) fn rig_on_inputs(
    device: Arc<dyn Device>,
    links: Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>,
    block_len: u32,
    inputs: BTreeMap<ContentHash, Arc<[u8]>>,
) -> (Arc<Core>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_on_description(device, links, inputs, default_description(block_len))
}

/// `rig_on_inputs` with UR-22's resume margin `m` of `margin_ns` in place of the profile's.
pub(super) fn rig_on_inputs_with_margin(
    device: Arc<dyn Device>,
    links: Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>,
    block_len: u32,
    inputs: BTreeMap<ContentHash, Arc<[u8]>>,
    margin_ns: i64,
) -> (Arc<Core>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_on_description_links_with_margin(device, vec![links], inputs, default_description(block_len), margin_ns)
}

pub(super) fn default_description(block_len: u32) -> ezsdr_radio::channels::Description {
    let selector = BTreeMap::from([
        (Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("0:B:ubx:0")])),
        (Ident::parse("tx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("0:B:ubx:0")])),
    ]);
    let layout = ezsdr_radio::channels::from_selector(&selector).unwrap();
    ezsdr_radio::channels::Description::new(&layout, block_len)
}

/// `rig_on_inputs` with a specific layout description.
pub(super) fn rig_on_description(
    device: Arc<dyn Device>,
    links: Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>,
    inputs: BTreeMap<ContentHash, Arc<[u8]>>,
    description: ezsdr_radio::channels::Description,
) -> (Arc<Core>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_on_description_links(device, vec![links], inputs, description)
}

/// `rig_on_description` with each receive stream's links (RM-29): index `k` is stream `k`'s.
pub(super) fn rig_on_description_links(
    device: Arc<dyn Device>,
    links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
    inputs: BTreeMap<ContentHash, Arc<[u8]>>,
    description: ezsdr_radio::channels::Description,
) -> (Arc<Core>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_on_description_links_with_margin(device, links, inputs, description, RESUME_MARGIN_NS)
}

fn rig_on_description_links_with_margin(
    device: Arc<dyn Device>,
    links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
    inputs: BTreeMap<ContentHash, Arc<[u8]>>,
    description: ezsdr_radio::channels::Description,
    margin_ns: i64,
) -> (Arc<Core>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_on_bundle_description(Bundle::one(device), links, Vec::new(), inputs, description, margin_ns, checked)
}

/// `rig_on_description_links_with_margin` whose `Core` is given `sink`'s view of the collector,
/// so a test can tap the `EventSink` boundary (UR-20's order test).
fn rig_on_description_links_with_sink(
    device: Arc<dyn Device>,
    links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
    inputs: BTreeMap<ContentHash, Arc<[u8]>>,
    description: ezsdr_radio::channels::Description,
    margin_ns: i64,
    sink: impl FnOnce(Arc<EventCollector>) -> Arc<dyn EventSink>,
) -> (Arc<Core>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_on_bundle_description(Bundle::one(device), links, Vec::new(), inputs, description, margin_ns, sink)
}

/// J7 of note 44's plan: the default sink of the rigs, which panics on any emission under a lock of the instance's state.
fn checked(inner: Arc<EventCollector>) -> Arc<dyn EventSink> {
    Arc::new(TapSink { inner, log: Arc::default(), routes: TapRoutes::default(), kinds: Mutex::new(Vec::new()) })
}

/// `rig_on`'s reverse: a rig on a ready `Bundle`, with the default description (`block_len` 2 000), no inputs and no links.
pub(super) fn rig_on_bundle(bundle: Arc<Bundle>) -> (Arc<Core>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_on_bundle_description(bundle, vec![Vec::new()], Vec::new(), BTreeMap::new(), default_description(2_000), RESUME_MARGIN_NS, checked)
}

/// A rig on the `Bundle` the radio under test was built on, as the server shares one `Bundle` between the Provider and its Core: a loss then marks the device once.
pub(super) fn rig_on_bundle_links(
    bundle: Arc<Bundle>,
    links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
    description: ezsdr_radio::channels::Description,
) -> (Arc<Core>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_on_bundle_views(bundle, links, Vec::new(), description)
}

/// `rig_on_bundle_links` with each receive stream's sc16 links too (RM-2): index `k` of `links16` is stream `k`'s `rx<k>_sc16` links.
pub(super) fn rig_on_bundle_views(
    bundle: Arc<Bundle>,
    links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
    links16: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
    description: ezsdr_radio::channels::Description,
) -> (Arc<Core>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_on_bundle_description(bundle, links, links16, BTreeMap::new(), description, RESUME_MARGIN_NS, checked)
}

/// `rig_with_links` with stream 0's sc16 links too (RM-2): `links` are `rx0`'s, `links16` are `rx0_sc16`'s.
pub(super) fn rig_with_views(
    links: Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>,
    links16: Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>,
) -> (Arc<Core>, Arc<FakeDevice>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
    let (core, time, events) = rig_on_bundle_views(Bundle::one(device.clone()), vec![links], vec![links16], default_description(2_000));
    (core, device, time, events)
}

/// A rig on a ready `Bundle` with the inputs and the description of a Replay rig (several devices, R3.1).
pub(super) fn rig_on_bundle_inputs(
    bundle: Arc<Bundle>,
    links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
    inputs: BTreeMap<ContentHash, Arc<[u8]>>,
    description: ezsdr_radio::channels::Description,
) -> (Arc<Core>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    rig_on_bundle_description(bundle, links, Vec::new(), inputs, description, RESUME_MARGIN_NS, checked)
}

thread_local! {
    /// The pacing of the next rig's time authority on this thread. Under `Device` `host.monotonic` does not follow the root, so the root can be set at the end of the time range (RM-46's planning error).
    pub(super) static PACING: std::cell::Cell<Pacing> = const { std::cell::Cell::new(Pacing::FreeRunning) };
}

fn rig_on_bundle_description(
    bundle: Arc<Bundle>,
    links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
    links16: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
    inputs: BTreeMap<ContentHash, Arc<[u8]>>,
    description: ezsdr_radio::channels::Description,
    margin_ns: i64,
    sink: impl FnOnce(Arc<EventCollector>) -> Arc<dyn EventSink>,
) -> (Arc<Core>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    let clocks = Arc::new(ClockRegistry::new());
    let root = clocks.allocate_id().unwrap();
    clocks.register(ClockDomain::root(root, Rational::new(200_000_000, 1).unwrap(), EpochRef::Arbitrary { set_by: "uhd.test".to_owned() })).unwrap();
    let time = Arc::new(ManualTimeAuthority::new(clocks.clone(), root, &[], PACING.replace(Pacing::FreeRunning)).unwrap());
    let mut kinds = EventKindRegistry::with_kernel_kinds();
    ezsdr_radio::register(&mut ModuleRegistry::new(), &mut ezsdr_kernel::binding::AdmissionCheckRegistry::new(), &mut kinds).unwrap();
    // The instance's own nodes, under either key set (RM-29): a layout's events come from
    // its stream nodes.
    let pairs: Vec<_> = ["usrp", "usrp/rx/s0", "usrp/tx/s0", "usrp/rx/s1", "usrp/tx/s1", "usrp/rx/s2", "usrp/tx/s2", "usrp/rx/s3", "usrp/tx/s3"]
        .iter()
        .flat_map(|s| kinds.kinds().into_iter().map(move |k| (EventSource::Node { node: ResourceId::parse(s).unwrap() }, k)))
        .collect();
    let events = Arc::new(EventCollector::new(&pairs, &kinds.kinds(), 4096, &Policy::default()).decoding(&kinds));
    let core = core_on(bundle, clocks, time.clone(), sink(events.clone()), inputs, links, links16, description, margin_ns);
    (core, time, events)
}

/// `rig_with_links` whose sink records every emission at the `EventSink` boundary into the
/// returned log, in call order, which a link's publish hook shares (UR-20).
#[allow(clippy::type_complexity)]
pub(super) fn rig_with_links_tapped(
    links: Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>,
) -> (Arc<Core>, Arc<FakeDevice>, Arc<ManualTimeAuthority>, Arc<EventCollector>, Arc<Mutex<Vec<String>>>, TapRoutes) {
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
    let log = Arc::new(Mutex::new(Vec::new()));
    let routes = TapRoutes::default();
    let (core, time, events) = rig_on_description_links_with_sink(device.clone(), vec![links], BTreeMap::new(), default_description(2_000), RESUME_MARGIN_NS, {
        let (log, routes) = (log.clone(), routes.clone());
        move |collector| -> Arc<dyn EventSink> { Arc::new(TapSink { inner: collector, log, routes, kinds: Mutex::new(Vec::new()) }) }
    });
    (core, device, time, events, log, routes)
}

/// A layout rig with `links` on receive stream `k` alone.
pub(super) fn rig_with_links_on(
    k: usize,
    links: Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>,
    description: ezsdr_radio::channels::Description,
) -> (Arc<Core>, Arc<FakeDevice>, Arc<ManualTimeAuthority>, Arc<EventCollector>) {
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
    let mut per_stream: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>> = Vec::new();
    per_stream.resize_with(k + 1, Vec::new);
    per_stream[k] = links;
    let (core, time, events) = rig_on_description_links(device.clone(), per_stream, BTreeMap::new(), description);
    (core, device, time, events)
}

/// The rig's `Core` on `sink`.
#[allow(clippy::too_many_arguments)]
fn core_on(
    bundle: Arc<Bundle>,
    clocks: Arc<ClockRegistry>,
    time: Arc<ManualTimeAuthority>,
    events: Arc<dyn EventSink>,
    inputs: BTreeMap<ContentHash, Arc<[u8]>>,
    links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
    links16: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
    description: ezsdr_radio::channels::Description,
    margin_ns: i64,
) -> Arc<Core> {
    let root = time.primary_root();
    Arc::new(
        Core::new(
            bundle,
            ResourceId::parse("usrp").unwrap(),
            root,
            time,
            clocks,
            events,
            Arc::new(inputs),
            links,
            links16,
            description,
            DEFAULT_RECORD_ROWS,
            ezsdr_radio::records::DEFAULT_TX_BOOKED_BYTES,
            margin_ns,
        )
        .expect("the rx node is inside the instance root"),
    )
}

/// What `TapSink` records per control emission: the kind, and the Action when it went through `emit_answer` or, with the kind marked `refusal:`, `emit_refusal`.
pub(super) type TapRoutes = Arc<Mutex<Vec<(String, Option<ActionId>)>>>;

/// A sink that records every emission at the `EventSink` boundary into one shared log, then
/// hands it to the collector: the point where `emit_overflow` and `Core::emit_at` hand an event
/// over, in call order with a link's `publish` (UR-20). The hot-path rule's no-allocation
/// ceiling does not apply to a test build.
pub(super) struct TapSink {
    inner: Arc<EventCollector>,
    log: Arc<Mutex<Vec<String>>>,
    /// The route of every control emission: its kind, and the Action when it went through `emit_answer`.
    routes: TapRoutes,
    /// The kind of every resolved handle, since `emit` names the event by handle only.
    kinds: Mutex<Vec<(EventHandle, String)>>,
}

impl EventSink for TapSink {
    fn resolve(&self, source: &EventSource, kind: &ezsdr_kernel::event::EventKind) -> Result<EventHandle, RunError> {
        let handle = self.inner.resolve(source, kind)?;
        self.kinds.lock().unwrap().push((handle, kind.as_str().to_owned()));
        Ok(handle)
    }

    fn emit(&self, handle: EventHandle, time: ezsdr_kernel::time::TimePoint, severity: ezsdr_kernel::event::Severity, payload: &[u8]) -> Result<(), RunError> {
        assert_line_free("sink");
        let kind = self.kinds.lock().unwrap().iter().find(|(resolved, _)| *resolved == handle).map(|(_, kind)| kind.clone()).unwrap_or_else(|| "?".to_owned());
        self.log.lock().unwrap().push(format!("{kind}:{}", time.ticks_in(time.domain()).expect("an event's time is a tick of its own domain"))); // own domain: the tap logs the event's own sample index
        self.inner.emit(handle, time, severity, payload)
    }

    fn emit_control(&self, event: Event) -> Result<(), RunError> {
        assert_line_free("sink");
        self.tap(&event, None);
        self.inner.emit_control(event)
    }

    fn emit_answer(&self, action: ActionId, event: Event) -> Result<(), RunError> {
        assert_line_free("sink");
        self.tap(&event, Some(action));
        self.inner.emit_answer(action, event)
    }

    fn emit_refusal(&self, action: ActionId, event: Event) -> Result<(), RunError> {
        assert_line_free("sink");
        self.tap(&event, Some(action));
        let mut routes = self.routes.lock().unwrap();
        let last = routes.last_mut().expect("tapped above");
        last.0 = format!("refusal:{}", last.0);
        drop(routes);
        self.inner.emit_refusal(action, event)
    }
}

impl TapSink {
    /// The log line is the same for both control routes (UR-20's ordering tests read it); the route
    /// (`None` for `emit_control`, the Action for `emit_answer`) goes to `routes`, beside it.
    fn tap(&self, event: &Event, route: Option<ActionId>) {
        self.log.lock().unwrap().push(format!("{}:{}", event.kind.as_str(), event.time.ticks_in(event.time.domain()).expect("an event's time is a tick of its own domain"))); // own domain: the tap logs the event's own sample index
        self.routes.lock().unwrap().push((event.kind.as_str().to_owned(), route));
    }
}

/// `(n, port, answer)`: what the `n`th `replay_recv` answer since it was set becomes.
pub(super) type AnswerHook = Box<dyn FnMut(usize, usize, crate::replay::ReplayRecv) -> crate::replay::ReplayRecv + Send>;

/// A hook a test runs inside `ScriptedLink::publish`, before the answer is returned.
pub(super) type PublishHook = Box<dyn Fn(&BlockRef) + Send + Sync>;

/// A receive link whose publish answers a test scripts by the block's first sample in its own
/// SampleClock (RM-38): `Full` where a consumer has stopped taking blocks, a drop outcome for a
/// drop-class test, `Accepted` everywhere else. It records what it refused and what it accepted,
/// and panics on a second publish of one first sample of one clock: a block a Provider published
/// twice is the Provider's defect, not the script's.
pub(super) struct ScriptedLink {
    policy: BackPressure,
    /// `[from, to)` of the first sample, in that sample's own clock domain, and the answer.
    answers: Mutex<Vec<(i64, i64, PublishOutcome)>>,
    refused: Mutex<Vec<(i64, u32)>>,
    accepted: Mutex<Vec<(i64, u32)>>,
    queue: Mutex<VecDeque<BlockRef>>,
    dropped: AtomicU64,
    seen: Mutex<BTreeSet<(ClockDomainId, i64)>>,
    hook: Mutex<Option<PublishHook>>,
}

impl ScriptedLink {
    /// A link with `policy`: `Full` for the first sample of a block in one of `ranges` when it is
    /// `Block`, the policy's drop outcome otherwise; every other block is accepted.
    pub(super) fn new(policy: BackPressure, ranges: &[(i64, i64)]) -> ScriptedLink {
        let answer = if policy == BackPressure::Block {
            PublishOutcome::Full
        } else if policy == BackPressure::DropOldest {
            PublishOutcome::DroppedOldest
        } else {
            PublishOutcome::DroppedNewest
        };
        ScriptedLink {
            policy,
            answers: Mutex::new(ranges.iter().map(|&(from, to)| (from, to, answer)).collect()),
            refused: Mutex::new(Vec::new()),
            accepted: Mutex::new(Vec::new()),
            queue: Mutex::new(VecDeque::new()),
            dropped: AtomicU64::new(0),
            seen: Mutex::new(BTreeSet::new()),
            hook: Mutex::new(None),
        }
    }

    /// Answers `outcome` for a block whose first sample lies in `[from, to)`, the first matching
    /// answer winning; called before anything is published.
    pub(super) fn answer(&self, from: i64, to: i64, outcome: PublishOutcome) {
        self.answers.lock().unwrap().push((from, to, outcome));
    }

    /// Runs `f` inside `publish`, before the answer is returned (RM-38's order test).
    pub(super) fn hook(&self, f: impl Fn(&BlockRef) + Send + Sync + 'static) {
        *self.hook.lock().unwrap() = Some(Box::new(f));
    }

    /// The `(first sample, len)` of every block it answered `Full` for, in order.
    pub(super) fn refused(&self) -> Vec<(i64, u32)> {
        self.refused.lock().unwrap().clone()
    }

    /// The `(first sample, len)` of every block it accepted, in order.
    pub(super) fn accepted(&self) -> Vec<(i64, u32)> {
        self.accepted.lock().unwrap().clone()
    }

    /// The samples of every block it refused.
    pub(super) fn refused_samples(&self) -> u64 {
        self.refused().iter().map(|(_, len)| u64::from(*len)).sum()
    }
}

impl DataLink for ScriptedLink {
    fn publish(&self, b: BlockRef) -> PublishOutcome {
        let header = b.header();
        let first = header.first_sample_time;
        let ticks = first.ticks_in(first.domain()).expect("a block's first sample is a tick of its own clock"); // own domain: the link answers by the block's own sample index
        assert!(self.seen.lock().unwrap().insert((first.domain(), ticks)), "test link: first sample {ticks} was published twice");
        if let Some(hook) = self.hook.lock().unwrap().as_ref() {
            hook(&b);
        }
        let outcome = self.answers.lock().unwrap().iter().find(|(from, to, _)| (*from..*to).contains(&ticks)).map_or(PublishOutcome::Accepted, |(_, _, outcome)| *outcome);
        match outcome {
            PublishOutcome::Accepted => {
                self.accepted.lock().unwrap().push((ticks, header.len));
                self.queue.lock().unwrap().push_back(b);
            }
            PublishOutcome::Full => self.refused.lock().unwrap().push((ticks, header.len)),
            PublishOutcome::DroppedOldest => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                let mut queue = self.queue.lock().unwrap();
                queue.pop_front();
                queue.push_back(b);
            }
            PublishOutcome::DroppedNewest => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        outcome
    }

    fn receive(&self) -> Option<(BlockRef, DropCarry)> {
        self.queue.lock().unwrap().pop_front().map(|block| (block, DropCarry::default()))
    }

    fn drops(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn take_drop_carry(&self) -> DropCarry {
        DropCarry::default()
    }

    fn policy(&self) -> BackPressure {
        self.policy
    }
}

/// A target the Kernel would resolve to `node` (KC-23): its first segment as the resource
/// and the rest as the path. A Provider matches on the node it is handed, not on this.
pub(super) fn target_of(node: &ResourceId) -> Target {
    let (resource, path) = node.path().split_once('/').unwrap_or((node.path(), ""));
    Target::Resource { resource: ezsdr_kernel::spec::Ident::parse(resource).unwrap(), path: path.to_owned() }
}

/// The calling thread made a participant of `clock` until the guard drops (M1, M3): the clock stops while the thread is busy and runs only
/// while it waits on the clock (a reopen's flush, shutdown's acknowledgement window), so a test reads the device's settings at an instant of its
/// own and a delay of the test thread cannot let device time pass (note 51 §4.4). On a manual clock alone: on a real one `drive()` registers
/// nothing and the hold would be silent. A thread waits off the clock (a channel, a spin, a join) only after the guard is dropped, when the
/// awaited owner is a participant that needs the clock (W1).
pub(super) fn clock_guard(clock: &HostClock) -> crate::host::Driver {
    assert!(clock.is_manual(), "a clock is held on a manual clock alone");
    clock.drive()
}

/// The device's clock moved to `ticks`, with its queue's commands due by then applied, and
/// asserted to be there: the two clocks a test reads are the Core's, which it advances, and
/// the device's, which it fixes.
pub(super) fn device_at(core: &Core, time: &ManualTimeAuthority, device: &FakeDevice, ticks: i64) {
    if core.now() < ticks {
        time.advance_to(core.at(ticks)).expect("the Core's clock reaches the device's instant");
    }
    device.set_time(ticks);
    assert_eq!((core.now(), device.time_now().unwrap()), (ticks, ticks), "the Core's clock and the device's are not at the same instant");
}

/// The fake's transmit streamer calls as `open | send | close`, in order: the shape of a recovery flush's attempts (UR-22).
pub(super) fn t3_calls(device: &FakeDevice) -> Vec<&'static str> {
    device
        .calls()
        .iter()
        .filter_map(|call| match call.split_whitespace().next() {
            Some("tx_open") => Some("open"),
            Some("tx_send") => Some("send"),
            Some("tx_close") => Some("close"),
            _ => None,
        })
        .collect()
}

/// The rows an unconfirmed recovery flush attempt writes: `tx_flush` rows, each carrying its `attempt` number (each unconfirmed attempt of the open at `arm` and of the recovery writes one).
pub(super) fn flush_attempt_rows(core: &Core) -> Vec<serde_json::Value> {
    super::core::lock(&core.rec).rejected.iter().filter(|row| row["call"] == "tx_flush").cloned().collect()
}

/// A recovery whose first attempt is meant to be confirmed wrote no attempt row: a silent second attempt would otherwise only change a
/// golden nobody reads (the floor of a flush's ACK is the later of the device time and the old burst's padded end, UR-22).
pub(super) fn assert_no_flush_rows(core: &Core) {
    assert!(flush_attempt_rows(core).is_empty(), "a recovery flush attempt was unconfirmed: {:?}", flush_attempt_rows(core));
}

/// A hook `on_next_lock` arms.
type LockHook = Box<dyn FnOnce()>;

thread_local! {
    static LOCKS: RefCell<Option<Vec<usize>>> = const { RefCell::new(None) };
    /// The line guards this thread holds, by the mutex's address (UR-25): what `LockSpy` and `assert_line_free` see,
    /// where a `try_lock` can only see some other thread holding the line.
    static LINE_HELD: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    /// A one-shot hook this thread runs on its next `core::lock` of one mutex, by its address, before taking it (`on_next_lock`).
    static NEXT_LOCK: RefCell<Option<(usize, LockHook)>> = const { RefCell::new(None) };
}

/// Runs `f` on this thread immediately before its next `core::lock` of `mutex`, once, with no guard of that call held: the point
/// between the code before a section and the section's own acquisition, which no probe reaches. `f` may lock and arm again; what it
/// arms fires on a later call.
pub(super) fn on_next_lock<T>(mutex: &Mutex<T>, f: impl FnOnce() + 'static) {
    NEXT_LOCK.with(|slot| *slot.borrow_mut() = Some((std::ptr::from_ref(mutex) as usize, Box::new(f))));
}

/// Whether a hook `on_next_lock` armed on this thread has not run yet.
pub(super) fn next_lock_armed() -> bool {
    NEXT_LOCK.with(|slot| slot.borrow().is_some())
}

/// `core::lock`'s check of the armed hook, before the acquisition.
pub(super) fn before_lock(address: usize) {
    let hook = NEXT_LOCK.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_ref().is_some_and(|(armed, _)| *armed == address) { slot.take().map(|(_, f)| f) } else { None }
    });
    if let Some(f) = hook {
        f();
    }
}

/// Starts recording the addresses of the line locks this thread takes (UR-25).
pub(super) fn record_locks() {
    LOCKS.with(|locks| *locks.borrow_mut() = Some(Vec::new()));
}

/// The addresses of the locks taken since `record_locks`, in order, and stops recording.
pub(super) fn taken_locks() -> Vec<usize> {
    LOCKS.with(|locks| locks.borrow_mut().take().unwrap_or_default())
}

/// `core::lock`'s record of one acquisition, by the mutex's address (UR-25, #63).
pub(super) fn note_lock(address: usize) {
    LOCKS.with(|locks| {
        if let Some(taken) = locks.borrow_mut().as_mut() {
            taken.push(address);
        }
    });
}

/// One line guard taken by this thread: a mutex it already holds would hang it, so that panics instead.
pub(super) fn entered_lock(address: usize) {
    LINE_HELD.with(|held| {
        let mut held = held.borrow_mut();
        assert!(!held.contains(&address), "this thread re-entered a Core mutex it holds (UR-25)");
        held.push(address);
    });
}

/// One line guard dropped by this thread.
pub(super) fn left_lock(address: usize) {
    LINE_HELD.with(|held| {
        let mut held = held.borrow_mut();
        let at = held.iter().rposition(|taken| *taken == address).expect("a guard this thread took");
        held.remove(at);
    });
}

/// How many line guards this thread holds (a hook that publishes a loss or takes the record's lock may run on this thread only at none).
pub(super) fn line_held() -> usize {
    LINE_HELD.with(|held| held.borrow().len())
}

/// UR-25's order: the caller holds no line guard, so no `updates` may be taken.
pub(super) fn assert_line_free(what: &str) {
    assert!(LINE_HELD.with(|held| held.borrow().is_empty()), "{what} was made under the line lock (UR-25)");
}

/// The streams' end at `at` (a loss or `Provider::stop`, as `Streams::end` books it), with the lock released as production releases it,
/// so that the refusals booked under it are published (UR-25).
pub(super) fn end_streams(core: &Core, at: i64, abort: bool, lost: bool) {
    let mut streams = super::core::lock(&core.streams);
    streams.end(core, at, abort, lost);
    core.release_streams(streams);
}

/// Registers the probe `name` on `core`'s test hooks (UR-25, UR-29): a section a test holds
/// open, or reads while the section's own state is as the rule expects.
pub(super) fn probe(core: &Core, name: &'static str, f: impl Fn(Option<&super::core::Streams>) + Send + Sync + 'static) {
    core.probes.lock().unwrap().insert(name, Arc::new(f));
}

/// Writes `EZSDR-INFRA: <test>: <what>` straight to stderr, not captured by libtest, before a test panics on an
/// expired real-time bound: `mutate.py` and `gate.py` then count the failure as a bound, not as an assertion (note 51 §6.3).
pub(super) fn infra(what: &str) {
    use std::io::Write;
    let line = format!("EZSDR-INFRA: {}: {what}\n", std::thread::current().name().unwrap_or("a test"));
    let _ = std::io::stderr().write_all(line.as_bytes());
}

/// Runs `f` on its own thread, named as the test's so that an [`infra`] marker inside it names the test, and fails
/// the test if it does not finish within `bound`: a mutant that deadlocks or wedges the Provider must fail the
/// test, not hang the suite. A failure inside `f` fails the test at once.
pub(super) fn bounded<T: Send + 'static>(what: &str, bound: Wall, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, finished) = channel();
    let name = std::thread::current().name().unwrap_or("a test").to_owned();
    let _ = std::thread::Builder::new().name(name).spawn(move || {
        let _ = done.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|_| ()));
    });
    match finished.recv_timeout(bound) {
        Ok(Ok(value)) => value,
        Ok(Err(())) => panic!("{what} failed"),
        Err(_) => {
            infra(&format!("{what} did not finish within {bound:?}"));
            panic!("{what} did not finish within {bound:?}")
        }
    }
}

/// A gated device call's handshake: the call is held until the test releases it.
pub(super) struct Gate {
    reached: Receiver<()>,
    release: Sender<()>,
}

impl Gate {
    /// Waits until the gated call is reached.
    pub fn wait(&self) {
        assert!(self.reached.recv_timeout(Wall::from_secs(10)).is_ok(), "the gated call was not reached within 10 s");
    }

    /// Waits until the gated call is reached, as a clock participant: the caller drives the manual host clock, so time (the owner's waits) passes only while this thread waits.
    pub fn wait_on_clock(&self, host: &crate::host::HostClock) {
        for _ in 0..10_000 {
            if self.reached.try_recv().is_ok() {
                return;
            }
            // A wait bounded by real time too: a clock stopped by a busy owner does not stall it.
            let seen = host.generation();
            host.wait(None, Some(std::time::Instant::now() + Wall::from_millis(1)), seen);
        }
        panic!("the gated call was not reached within 10 s");
    }

    /// Lets the gated call go on.
    pub fn release(self) {
        let _ = self.release.send(());
    }
}

/// A gate the spy holds a device call at.
struct Hold {
    reached: Sender<()>,
    release: Receiver<()>,
}

/// The direction a device call belongs to, for the gate's "no other call of this direction
/// while one is held" check.
fn family(name: &str) -> Option<Dir> {
    match name {
        "rx_open" | "rx_close" | "rx_start" | "rx_recv" | "rx_packet_samples" | "rx_stop" => Some(Dir::Rx),
        "tx_open" | "tx_close" | "tx_send" | "tx_async" => Some(Dir::Tx),
        _ => None,
    }
}

/// A one-shot answer a test scripts for `rx_recv`.
type RxHook = Box<dyn FnOnce(Wall) -> RxRecv + Send>;

/// A one-shot answer a test scripts for `rx_stop`: it sees the call's result (the injected refusal or the device's) and returns the one the caller gets; it may publish a loss from inside the call.
type RxStopHook = Box<dyn FnOnce(Result<(), DeviceError>) -> Result<(), DeviceError> + Send>;

/// A `FakeDevice` that fails its test when a device call is made under the Provider's line
/// lock (UR-25, design 33 D15): the test build counts the caller's own guards, so a line
/// another thread holds is not mistaken for the caller's. It counts each call, so a test can
/// prove its sequence passed one, and it can hold a chosen call until the test lets it go.
pub(super) struct LockSpy {
    inner: FakeDevice,
    core: Mutex<Weak<Core>>,
    calls: Mutex<BTreeMap<&'static str, usize>>,
    order: Mutex<Vec<&'static str>>,
    rx_requests: Mutex<Vec<usize>>,
    rx_one_packet: Mutex<Vec<bool>>,
    rx_timeouts: Mutex<Vec<Wall>>,
    rx_hooks: Mutex<VecDeque<RxHook>>,
    rx_stop_hooks: Mutex<VecDeque<RxStopHook>>,
    rx_packet_max: Mutex<Option<usize>>,
    hosts: Mutex<Vec<bool>>,
    before: Mutex<BTreeMap<&'static str, Hold>>,
    after: Mutex<BTreeMap<&'static str, Hold>>,
    pub(super) rx_apply_error: Mutex<Option<DeviceError>>,
    pub(super) rx_start_error: Mutex<Option<DeviceError>>,
    rx_stop_error: Mutex<Option<DeviceError>>,
    /// The call a gate holds now: no other call of its direction may enter meanwhile.
    holding: Mutex<Option<&'static str>>,
}

impl LockSpy {
    pub fn new(config: FakeConfig) -> LockSpy {
        LockSpy {
            inner: FakeDevice::new(config),
            core: Mutex::new(Weak::new()),
            calls: Mutex::new(BTreeMap::new()),
            order: Mutex::new(Vec::new()),
            rx_requests: Mutex::new(Vec::new()),
            rx_one_packet: Mutex::new(Vec::new()),
            rx_timeouts: Mutex::new(Vec::new()),
            rx_hooks: Mutex::new(VecDeque::new()),
            rx_stop_hooks: Mutex::new(VecDeque::new()),
            rx_packet_max: Mutex::new(None),
            hosts: Mutex::new(Vec::new()),
            before: Mutex::new(BTreeMap::new()),
            after: Mutex::new(BTreeMap::new()),
            rx_apply_error: Mutex::new(None),
            rx_start_error: Mutex::new(None),
            rx_stop_error: Mutex::new(None),
            holding: Mutex::new(None),
        }
    }

    /// The Core this device serves, taken once the rig has built it.
    pub fn watch(&self, core: &Arc<Core>) {
        *self.core.lock().unwrap() = Arc::downgrade(core);
    }

    /// How many calls of `name` the spy saw.
    pub fn seen(&self, name: &str) -> usize {
        self.calls.lock().unwrap().get(name).copied().unwrap_or(0)
    }

    /// Device call order, including calls the underlying fake does not record.
    pub fn order(&self) -> Vec<&'static str> {
        self.order.lock().unwrap().clone()
    }

    /// Sample count requested by each receive call, in order.
    pub fn rx_requests(&self) -> Vec<usize> {
        self.rx_requests.lock().unwrap().clone()
    }

    pub fn rx_packet_modes(&self) -> Vec<bool> {
        self.rx_one_packet.lock().unwrap().clone()
    }

    /// The timeout each receive call was given, in order.
    pub fn rx_timeouts(&self) -> Vec<Wall> {
        self.rx_timeouts.lock().unwrap().clone()
    }

    /// Answers the next receive call with `hook`, in place of the inner device.
    pub fn script_rx_recv(&self, hook: impl FnOnce(Wall) -> RxRecv + Send + 'static) {
        self.rx_hooks.lock().unwrap().push_back(Box::new(hook));
    }

    /// Answers the next stop with `hook`, which sees the call's result, in place of the inner device's.
    pub fn script_rx_stop(&self, hook: impl FnOnce(Result<(), DeviceError>) -> Result<(), DeviceError> + Send + 'static) {
        self.rx_stop_hooks.lock().unwrap().push_back(Box::new(hook));
    }

    pub fn report_rx_packet_max(&self, samples: usize) {
        *self.rx_packet_max.lock().unwrap() = Some(samples);
    }

    /// Every call the fake behind the spy saw, in order.
    pub fn log(&self) -> Vec<String> {
        self.inner.calls()
    }

    pub fn set_time(&self, ticks: i64) {
        self.inner.set_time(ticks);
    }

    pub fn time_now(&self) -> Result<i64, DeviceError> {
        self.inner.time_now()
    }

    /// Holds the next call of `name` before it reaches the device (UR-25).
    pub fn stop_before(&self, name: &'static str) -> Gate {
        let (gate, hold) = gate();
        self.before.lock().unwrap().insert(name, hold);
        gate
    }

    /// Holds the next call of `name` after the device returned (UR-29).
    pub fn stop_after(&self, name: &'static str) -> Gate {
        let (gate, hold) = gate();
        self.after.lock().unwrap().insert(name, hold);
        gate
    }

    pub fn refuse_rx_stop(&self, error: DeviceError) {
        *self.rx_stop_error.lock().unwrap() = Some(error);
    }

    /// Records the call, fails when its caller holds the line, and holds it at its gate.
    fn enter(&self, name: &'static str) {
        *self.calls.lock().unwrap().entry(name).or_default() += 1;
        self.order.lock().unwrap().push(name);
        assert_line_free(name);
        if let Some(other) = *self.holding.lock().unwrap() {
            if other != name && family(other).is_some() && family(other) == family(name) {
                panic!("{name} entered while {other} of its direction is held (UR-25)");
            }
        }
        let hold = self.before.lock().unwrap().remove(name);
        if let Some(hold) = hold {
            *self.holding.lock().unwrap() = Some(name);
            let _ = hold.reached.send(());
            let _ = hold.release.recv();
            *self.holding.lock().unwrap() = None;
        }
    }

    /// Holds the call after the device returned.
    fn leave(&self, name: &'static str) {
        let hold = self.after.lock().unwrap().remove(name);
        if let Some(hold) = hold {
            let _ = hold.reached.send(());
            let _ = hold.release.recv();
        }
    }

    fn call<T>(&self, name: &'static str, f: impl FnOnce() -> T) -> T {
        self.enter(name);
        let value = f();
        self.leave(name);
        value
    }
}

/// A gate and its hold.
fn gate() -> (Gate, Hold) {
    let (reached, reached_rx) = channel();
    let (release, release_rx) = channel();
    (Gate { reached: reached_rx, release }, Hold { reached, release: release_rx })
}

impl Device for LockSpy {
    fn describe(&self) -> serde_json::Value {
        self.inner.describe()
    }
    fn fidelity(&self) -> Fidelity {
        self.inner.fidelity()
    }
    fn master_clock_rate(&self) -> u64 {
        self.inner.master_clock_rate()
    }
    fn channels(&self, dir: Dir) -> Result<usize, crate::DeviceError> {
        self.inner.channels(dir)
    }
    fn front_end(&self, dir: Dir, chan: usize) -> Result<String, DeviceError> {
        self.inner.front_end(dir, chan)
    }
    fn serial(&self) -> Result<String, DeviceError> {
        self.inner.serial()
    }
    fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), DeviceError> {
        self.inner.set_subdev_spec(dir, markup)
    }
    fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError> {
        self.call("rates", || self.inner.rates(dir, chan))
    }
    fn set_sources(&self, clock: &str, time: &str) -> Result<(), DeviceError> {
        self.inner.set_sources(clock, time)
    }
    fn set_time_now(&self, ticks: i64) -> Result<(), DeviceError> {
        self.inner.set_time_now(ticks)
    }
    fn time_now(&self) -> Result<i64, DeviceError> {
        self.inner.time_now()
    }
    fn time_last_pps(&self) -> Result<i64, DeviceError> {
        self.inner.time_last_pps()
    }
    fn set_time_next_pps(&self, ticks: i64) -> Result<(), DeviceError> {
        self.inner.set_time_next_pps(ticks)
    }
    fn ref_locked(&self) -> Result<Option<bool>, DeviceError> {
        self.inner.ref_locked()
    }
    fn lo_locked(&self, dir: crate::Dir, chan: usize) -> Result<Option<bool>, crate::DeviceError> {
        self.inner.lo_locked(dir, chan)
    }
    fn apply(&self, dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError> {
        self.call("apply", || {
            if dir == Dir::Rx {
                if let Some(error) = self.rx_apply_error.lock().unwrap().take() {
                    return Err(error);
                }
            }
            self.inner.apply(dir, chan, s)
        })
    }
    fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.call("rx_open", || self.inner.rx_open(stream, channels))
    }
    fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
        self.call("rx_start", || match self.rx_start_error.lock().unwrap().take() {
            Some(error) => Err(error),
            None => self.inner.rx_start(stream, at),
        })
    }
    fn rx_packet_samples(&self, stream: usize) -> usize {
        self.call("rx_packet_samples", || self.rx_packet_max.lock().unwrap().unwrap_or_else(|| self.inner.rx_packet_samples(stream)))
    }
    fn rx_stop(&self, stream: usize) -> Result<(), DeviceError> {
        self.call("rx_stop", || {
            let result = match self.rx_stop_error.lock().unwrap().take() {
                Some(error) => Err(error),
                None => self.inner.rx_stop(stream),
            };
            let hook = self.rx_stop_hooks.lock().unwrap().pop_front();
            match hook {
                Some(hook) => hook(result),
                None => result,
            }
        })
    }
    fn rx_recv(&self, stream: usize, n: usize, timeout: std::time::Duration, one_packet: bool) -> RxRecv {
        self.rx_requests.lock().unwrap().push(n);
        self.rx_one_packet.lock().unwrap().push(one_packet);
        self.rx_timeouts.lock().unwrap().push(timeout);
        self.call("rx_recv", || {
            let hook = self.rx_hooks.lock().unwrap().pop_front();
            match hook {
                Some(hook) => hook(timeout),
                None => self.inner.rx_recv(stream, n, timeout, one_packet),
            }
        })
    }
    fn tx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.call("tx_open", || self.inner.tx_open(stream, channels))
    }
    fn tx_send(&self, stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: std::time::Duration) -> Result<usize, DeviceError> {
        self.call("tx_send", || self.inner.tx_send(stream, samples, at, sob, eob, timeout))
    }
    fn tx_async(&self, stream: usize, timeout: std::time::Duration) -> Result<Option<TxReport>, DeviceError> {
        self.call("tx_async", || self.inner.tx_async(stream, timeout))
    }
    fn rx_close(&self, stream: usize) {
        self.call("rx_close", || self.inner.rx_close(stream))
    }
    fn tx_close(&self, stream: usize) {
        self.call("tx_close", || self.inner.tx_close(stream))
    }
    fn close_streams(&self) {
        self.call("close_streams", || self.inner.close_streams())
    }
    fn mark_lost(&self) {
        self.call("mark_lost", || self.inner.mark_lost())
    }
    fn raise_thread_priority(&self) -> Result<(), DeviceError> {
        self.inner.raise_thread_priority()
    }
    fn host(&self) -> HostClock {
        // Only once the rig has watched: `Control::new` reads the clock before the test does.
        if self.core.lock().unwrap().upgrade().is_some() {
            self.hosts.lock().unwrap().push(LINE_HELD.with(|held| !held.borrow().is_empty()));
        }
        self.inner.host()
    }
}

/// A `FakeDevice` with one scripted refusal `FakeConfig::faults` does not carry (UR-33's
/// vocabulary keeps to what a device does): the first `apply` of `dir` — of the device channel
/// `chan`, when one is named — fails before anything is applied, which a set
/// whose channels are applied one by one and a configuration of a streamer already open need
/// (UR-13). The fake behind it is unchanged by the refused call. Every `apply` it was given is
/// kept, in order, so a test sees an attempt a refusal cut short.
pub(super) struct ApplyFails {
    inner: Arc<FakeDevice>,
    dir: Dir,
    chan: Option<usize>,
    /// Whether the refusal is a lost device (`DeviceError::lost`).
    lost: bool,
    fired: AtomicBool,
    attempts: Mutex<Vec<(Dir, usize)>>,
}

impl ApplyFails {
    pub fn new(inner: Arc<FakeDevice>, dir: Dir, chan: Option<usize>) -> ApplyFails {
        ApplyFails::of(inner, dir, chan, false)
    }

    /// The first `apply` of `dir` — of `chan`, when one is named — fails as a lost device.
    pub fn lost(inner: Arc<FakeDevice>, dir: Dir, chan: Option<usize>) -> ApplyFails {
        ApplyFails::of(inner, dir, chan, true)
    }

    fn of(inner: Arc<FakeDevice>, dir: Dir, chan: Option<usize>, lost: bool) -> ApplyFails {
        ApplyFails { inner, dir, chan, lost, fired: AtomicBool::new(false), attempts: Mutex::new(Vec::new()) }
    }
}

impl Device for ApplyFails {
    fn describe(&self) -> serde_json::Value {
        self.inner.describe()
    }
    fn fidelity(&self) -> Fidelity {
        self.inner.fidelity()
    }
    fn master_clock_rate(&self) -> u64 {
        self.inner.master_clock_rate()
    }
    fn channels(&self, dir: Dir) -> Result<usize, crate::DeviceError> {
        self.inner.channels(dir)
    }
    fn front_end(&self, dir: Dir, chan: usize) -> Result<String, DeviceError> {
        self.inner.front_end(dir, chan)
    }
    fn serial(&self) -> Result<String, DeviceError> {
        self.inner.serial()
    }
    fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), DeviceError> {
        self.inner.set_subdev_spec(dir, markup)
    }
    fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError> {
        self.inner.rates(dir, chan)
    }
    fn set_sources(&self, clock: &str, time: &str) -> Result<(), DeviceError> {
        self.inner.set_sources(clock, time)
    }
    fn set_time_now(&self, ticks: i64) -> Result<(), DeviceError> {
        self.inner.set_time_now(ticks)
    }
    fn time_now(&self) -> Result<i64, DeviceError> {
        self.inner.time_now()
    }
    fn time_last_pps(&self) -> Result<i64, DeviceError> {
        self.inner.time_last_pps()
    }
    fn set_time_next_pps(&self, ticks: i64) -> Result<(), DeviceError> {
        self.inner.set_time_next_pps(ticks)
    }
    fn ref_locked(&self) -> Result<Option<bool>, DeviceError> {
        self.inner.ref_locked()
    }
    fn lo_locked(&self, dir: crate::Dir, chan: usize) -> Result<Option<bool>, crate::DeviceError> {
        self.inner.lo_locked(dir, chan)
    }
    fn apply(&self, dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError> {
        self.attempts.lock().unwrap().push((dir, chan));
        if dir == self.dir && self.chan.is_none_or(|want| want == chan) && !self.fired.swap(true, Ordering::SeqCst) {
            return if self.lost {
                Err(DeviceError { lost: true, message: "test: scripted loss on an apply".to_owned(), device: None, reached: true })
            } else {
                Err(DeviceError::failed("test: scripted refusal of an apply"))
            };
        }
        self.inner.apply(dir, chan, s)
    }
    fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.inner.rx_open(stream, channels)
    }
    fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
        self.inner.rx_start(stream, at)
    }
    fn rx_packet_samples(&self, stream: usize) -> usize {
        self.inner.rx_packet_samples(stream)
    }
    fn rx_stop(&self, stream: usize) -> Result<(), DeviceError> {
        self.inner.rx_stop(stream)
    }
    fn rx_recv(&self, stream: usize, n: usize, timeout: std::time::Duration, one_packet: bool) -> RxRecv {
        self.inner.rx_recv(stream, n, timeout, one_packet)
    }
    fn tx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.inner.tx_open(stream, channels)
    }
    fn tx_send(&self, stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: std::time::Duration) -> Result<usize, DeviceError> {
        self.inner.tx_send(stream, samples, at, sob, eob, timeout)
    }
    fn tx_async(&self, stream: usize, timeout: std::time::Duration) -> Result<Option<TxReport>, DeviceError> {
        self.inner.tx_async(stream, timeout)
    }
    fn rx_close(&self, stream: usize) {
        self.inner.rx_close(stream)
    }
    fn tx_close(&self, stream: usize) {
        self.inner.tx_close(stream)
    }
    fn close_streams(&self) {
        self.inner.close_streams()
    }
    fn mark_lost(&self) {
        self.inner.mark_lost()
    }
    fn raise_thread_priority(&self) -> Result<(), crate::DeviceError> {
        self.inner.raise_thread_priority()
    }
    fn host(&self) -> HostClock {
        self.inner.host()
    }
}

/// A `FakeDevice` whose `apply` of one direction and channel is held after the
/// device returned (L1, L2, S16a in the unit rigs): the test publishes a loss while the
/// owner is between its configuration and its start.
pub(super) struct HoldApply {
    inner: Arc<FakeDevice>,
    dir: Dir,
    chan: Option<usize>,
    reached: Mutex<Option<Sender<()>>>,
    release: Mutex<Option<Receiver<()>>>,
    pending: Mutex<bool>,
}

impl HoldApply {
    pub fn new(inner: Arc<FakeDevice>, dir: Dir, chan: Option<usize>) -> HoldApply {
        HoldApply { inner, dir, chan, reached: Mutex::new(None), release: Mutex::new(None), pending: Mutex::new(false) }
    }

    /// Arms the gate for the next apply of its direction and channel.
    pub fn arm(&self) -> (Receiver<()>, Sender<()>) {
        let (reached, reached_rx) = channel();
        let (release, release_rx) = channel();
        *self.reached.lock().unwrap() = Some(reached);
        *self.release.lock().unwrap() = Some(release_rx);
        *self.pending.lock().unwrap() = true;
        (reached_rx, release)
    }
}

impl Device for HoldApply {
    fn describe(&self) -> serde_json::Value {
        self.inner.describe()
    }
    fn fidelity(&self) -> Fidelity {
        self.inner.fidelity()
    }
    fn master_clock_rate(&self) -> u64 {
        self.inner.master_clock_rate()
    }
    fn channels(&self, dir: Dir) -> Result<usize, crate::DeviceError> {
        self.inner.channels(dir)
    }
    fn front_end(&self, dir: Dir, chan: usize) -> Result<String, DeviceError> {
        self.inner.front_end(dir, chan)
    }
    fn serial(&self) -> Result<String, DeviceError> {
        self.inner.serial()
    }
    fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), DeviceError> {
        self.inner.set_subdev_spec(dir, markup)
    }
    fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError> {
        self.inner.rates(dir, chan)
    }
    fn set_sources(&self, clock: &str, time: &str) -> Result<(), DeviceError> {
        self.inner.set_sources(clock, time)
    }
    fn set_time_now(&self, ticks: i64) -> Result<(), DeviceError> {
        self.inner.set_time_now(ticks)
    }
    fn time_now(&self) -> Result<i64, DeviceError> {
        self.inner.time_now()
    }
    fn time_last_pps(&self) -> Result<i64, DeviceError> {
        self.inner.time_last_pps()
    }
    fn set_time_next_pps(&self, ticks: i64) -> Result<(), DeviceError> {
        self.inner.set_time_next_pps(ticks)
    }
    fn ref_locked(&self) -> Result<Option<bool>, DeviceError> {
        self.inner.ref_locked()
    }
    fn lo_locked(&self, dir: crate::Dir, chan: usize) -> Result<Option<bool>, crate::DeviceError> {
        self.inner.lo_locked(dir, chan)
    }
    fn apply(&self, dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError> {
        let applied = self.inner.apply(dir, chan, s)?;
        let held = dir == self.dir && self.chan.is_none_or(|want| want == chan) && std::mem::replace(&mut *self.pending.lock().unwrap(), false);
        if held {
            if let Some(reached) = self.reached.lock().unwrap().take() {
                let _ = reached.send(());
            }
            if let Some(release) = self.release.lock().unwrap().take() {
                let _ = release.recv_timeout(Wall::from_secs(10));
            }
        }
        Ok(applied)
    }
    fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.inner.rx_open(stream, channels)
    }
    fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
        self.inner.rx_start(stream, at)
    }
    fn rx_packet_samples(&self, stream: usize) -> usize {
        self.inner.rx_packet_samples(stream)
    }
    fn rx_stop(&self, stream: usize) -> Result<(), DeviceError> {
        self.inner.rx_stop(stream)
    }
    fn rx_recv(&self, stream: usize, n: usize, timeout: std::time::Duration, one_packet: bool) -> RxRecv {
        self.inner.rx_recv(stream, n, timeout, one_packet)
    }
    fn tx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.inner.tx_open(stream, channels)
    }
    fn tx_send(&self, stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: std::time::Duration) -> Result<usize, DeviceError> {
        self.inner.tx_send(stream, samples, at, sob, eob, timeout)
    }
    fn tx_async(&self, stream: usize, timeout: std::time::Duration) -> Result<Option<TxReport>, DeviceError> {
        self.inner.tx_async(stream, timeout)
    }
    fn rx_close(&self, stream: usize) {
        self.inner.rx_close(stream)
    }
    fn tx_close(&self, stream: usize) {
        self.inner.tx_close(stream)
    }
    fn close_streams(&self) {
        self.inner.close_streams()
    }
    fn mark_lost(&self) {
        self.inner.mark_lost()
    }
    fn raise_thread_priority(&self) -> Result<(), crate::DeviceError> {
        self.inner.raise_thread_priority()
    }
    fn host(&self) -> HostClock {
        self.inner.host()
    }
}

/// A `FakeDevice` whose asynchronous reports the test writes: `tx_async` returns the reports
/// given to it before any the fake holds, so a test puts a report on a streamer's queue at the
/// point its owner reads it (UR-28). Everything else is the fake's.
pub(super) struct ReportFeed {
    inner: Arc<FakeDevice>,
    given: Mutex<VecDeque<TxReport>>,
    reads: Mutex<[usize; 2]>,
    /// The error the next `rates` read answers with (once).
    rates_error: Mutex<Option<crate::DeviceError>>,
}

impl ReportFeed {
    pub fn new(inner: Arc<FakeDevice>) -> ReportFeed {
        ReportFeed { inner, given: Mutex::new(VecDeque::new()), reads: Mutex::new([0, 0]), rates_error: Mutex::new(None) }
    }

    /// Makes the next `rates` read fail with `error`.
    pub fn fail_next_rates(&self, error: crate::DeviceError) {
        *self.rates_error.lock().unwrap() = Some(error);
    }

    /// Queues `report` for the next `tx_async`.
    pub fn give(&self, report: TxReport) {
        self.given.lock().unwrap().push_back(report);
    }

    /// How many `tx_async` reads stream `k` was given (T3).
    pub fn reads(&self, stream: usize) -> usize {
        self.reads.lock().unwrap().get(stream).copied().unwrap_or(0)
    }
}

impl Device for ReportFeed {
    fn describe(&self) -> serde_json::Value {
        self.inner.describe()
    }
    fn fidelity(&self) -> Fidelity {
        self.inner.fidelity()
    }
    fn master_clock_rate(&self) -> u64 {
        self.inner.master_clock_rate()
    }
    fn channels(&self, dir: Dir) -> Result<usize, crate::DeviceError> {
        self.inner.channels(dir)
    }
    fn front_end(&self, dir: Dir, chan: usize) -> Result<String, DeviceError> {
        self.inner.front_end(dir, chan)
    }
    fn serial(&self) -> Result<String, DeviceError> {
        self.inner.serial()
    }
    fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), DeviceError> {
        self.inner.set_subdev_spec(dir, markup)
    }
    fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError> {
        if let Some(error) = self.rates_error.lock().unwrap().take() {
            return Err(error);
        }
        self.inner.rates(dir, chan)
    }
    fn set_sources(&self, clock: &str, time: &str) -> Result<(), DeviceError> {
        self.inner.set_sources(clock, time)
    }
    fn set_time_now(&self, ticks: i64) -> Result<(), DeviceError> {
        self.inner.set_time_now(ticks)
    }
    fn time_now(&self) -> Result<i64, DeviceError> {
        self.inner.time_now()
    }
    fn time_last_pps(&self) -> Result<i64, DeviceError> {
        self.inner.time_last_pps()
    }
    fn set_time_next_pps(&self, ticks: i64) -> Result<(), DeviceError> {
        self.inner.set_time_next_pps(ticks)
    }
    fn ref_locked(&self) -> Result<Option<bool>, DeviceError> {
        self.inner.ref_locked()
    }
    fn lo_locked(&self, dir: crate::Dir, chan: usize) -> Result<Option<bool>, crate::DeviceError> {
        self.inner.lo_locked(dir, chan)
    }
    fn apply(&self, dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError> {
        self.inner.apply(dir, chan, s)
    }
    fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.inner.rx_open(stream, channels)
    }
    fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
        self.inner.rx_start(stream, at)
    }
    fn rx_packet_samples(&self, stream: usize) -> usize {
        self.inner.rx_packet_samples(stream)
    }
    fn rx_stop(&self, stream: usize) -> Result<(), DeviceError> {
        self.inner.rx_stop(stream)
    }
    fn rx_recv(&self, stream: usize, n: usize, timeout: std::time::Duration, one_packet: bool) -> RxRecv {
        self.inner.rx_recv(stream, n, timeout, one_packet)
    }
    fn tx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.inner.tx_open(stream, channels)
    }
    fn tx_send(&self, stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: std::time::Duration) -> Result<usize, DeviceError> {
        self.inner.tx_send(stream, samples, at, sob, eob, timeout)
    }
    fn tx_async(&self, stream: usize, timeout: std::time::Duration) -> Result<Option<TxReport>, DeviceError> {
        *self.reads.lock().unwrap().get_mut(stream).unwrap_or(&mut 0) += 1;
        let given = self.given.lock().unwrap().pop_front();
        match given {
            Some(report) => Ok(Some(report)),
            None => self.inner.tx_async(stream, timeout),
        }
    }
    fn rx_close(&self, stream: usize) {
        self.inner.rx_close(stream)
    }
    fn tx_close(&self, stream: usize) {
        self.inner.tx_close(stream)
    }
    fn close_streams(&self) {
        self.inner.close_streams()
    }
    fn mark_lost(&self) {
        self.inner.mark_lost()
    }
    fn raise_thread_priority(&self) -> Result<(), crate::DeviceError> {
        self.inner.raise_thread_priority()
    }
    fn host(&self) -> HostClock {
        self.inner.host()
    }
}

/// One call `TxSpy` saw: its place in the common order, the host clock when it was made and the calling thread's name.
#[derive(Clone, Debug)]
pub(super) struct TxRec {
    pub what: &'static str,
    pub host: Wall,
    pub thread: String,
    pub n: usize,
    pub eob: bool,
}

/// Where `TxSpy` holds an owner: its `nth` `tx_async` after `after_sends` sends (an idle one: nothing was sent since). The
/// snapshot is taken on the owner's own thread and the owner waits on `release` — an ordinary channel wait, so the manual clock
/// stands still — until the test lets it go (design note 37).
struct IdleTrap {
    after_sends: usize,
    nth: usize,
    snapshot: Sender<Vec<TxRec>>,
    release: Receiver<()>,
}

/// A `FakeDevice` behind a recorder of the transmit calls and of `raise_thread_priority`, whose answer a test sets (UR-23).
pub(super) struct TxSpy {
    inner: Arc<FakeDevice>,
    refusal: Mutex<Option<(DeviceError, Option<String>)>>,
    log: Mutex<Vec<TxRec>>,
    idle: Mutex<usize>,
    trap: Mutex<Option<IdleTrap>>,
}

impl TxSpy {
    pub fn new(inner: Arc<FakeDevice>) -> TxSpy {
        TxSpy { inner, refusal: Mutex::new(None), log: Mutex::new(Vec::new()), idle: Mutex::new(0), trap: Mutex::new(None) }
    }

    /// `raise_thread_priority` answers `Err(refusal)` from now on, to the thread named `only` alone when given.
    pub fn refuse_priority(&self, refusal: DeviceError, only: Option<&str>) {
        *self.refusal.lock().unwrap() = Some((refusal, only.map(str::to_owned)));
    }

    pub fn recs(&self) -> Vec<TxRec> {
        self.log.lock().unwrap().clone()
    }

    /// Holds the owner at its `nth` idle `tx_async` after `after_sends` sends; the snapshot comes on the returned receiver, the
    /// owner goes on when the sender is used or dropped.
    pub fn trap_idle(&self, after_sends: usize, nth: usize) -> (Receiver<Vec<TxRec>>, Sender<()>) {
        let (snapshot, snapshots) = channel();
        let (release, released) = channel();
        *self.trap.lock().unwrap() = Some(IdleTrap { after_sends, nth, snapshot, release: released });
        (snapshots, release)
    }

    fn record(&self, what: &'static str, n: usize, eob: bool) {
        let rec = TxRec { what, host: self.inner.host().now(), thread: std::thread::current().name().unwrap_or("").to_owned(), n, eob };
        self.log.lock().unwrap().push(rec);
    }
}

impl Device for TxSpy {
    fn describe(&self) -> serde_json::Value {
        self.inner.describe()
    }
    fn fidelity(&self) -> Fidelity {
        self.inner.fidelity()
    }
    fn master_clock_rate(&self) -> u64 {
        self.inner.master_clock_rate()
    }
    fn channels(&self, dir: Dir) -> Result<usize, crate::DeviceError> {
        self.inner.channels(dir)
    }
    fn front_end(&self, dir: Dir, chan: usize) -> Result<String, DeviceError> {
        self.inner.front_end(dir, chan)
    }
    fn serial(&self) -> Result<String, DeviceError> {
        self.inner.serial()
    }
    fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), DeviceError> {
        self.inner.set_subdev_spec(dir, markup)
    }
    fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError> {
        self.inner.rates(dir, chan)
    }
    fn set_sources(&self, clock: &str, time: &str) -> Result<(), DeviceError> {
        self.inner.set_sources(clock, time)
    }
    fn set_time_now(&self, ticks: i64) -> Result<(), DeviceError> {
        self.inner.set_time_now(ticks)
    }
    fn time_now(&self) -> Result<i64, DeviceError> {
        self.inner.time_now()
    }
    fn time_last_pps(&self) -> Result<i64, DeviceError> {
        self.inner.time_last_pps()
    }
    fn set_time_next_pps(&self, ticks: i64) -> Result<(), DeviceError> {
        self.inner.set_time_next_pps(ticks)
    }
    fn ref_locked(&self) -> Result<Option<bool>, DeviceError> {
        self.inner.ref_locked()
    }
    fn lo_locked(&self, dir: crate::Dir, chan: usize) -> Result<Option<bool>, crate::DeviceError> {
        self.inner.lo_locked(dir, chan)
    }
    fn apply(&self, dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError> {
        self.inner.apply(dir, chan, s)
    }
    fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.inner.rx_open(stream, channels)
    }
    fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
        self.inner.rx_start(stream, at)
    }
    fn rx_packet_samples(&self, stream: usize) -> usize {
        self.inner.rx_packet_samples(stream)
    }
    fn rx_stop(&self, stream: usize) -> Result<(), DeviceError> {
        self.inner.rx_stop(stream)
    }
    fn rx_recv(&self, stream: usize, n: usize, timeout: Wall, one_packet: bool) -> RxRecv {
        self.inner.rx_recv(stream, n, timeout, one_packet)
    }
    fn tx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.record("tx_open", 0, false);
        self.inner.tx_open(stream, channels)
    }
    fn tx_send(&self, stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: Wall) -> Result<usize, DeviceError> {
        self.record("tx_send", samples.first().map_or(0, |ch| ch.len()), eob);
        self.inner.tx_send(stream, samples, at, sob, eob, timeout)
    }
    fn tx_async(&self, stream: usize, timeout: Wall) -> Result<Option<TxReport>, DeviceError> {
        self.record("tx_async", 0, false);
        let sends = self.log.lock().unwrap().iter().filter(|rec| rec.what == "tx_send").count();
        // No lock is held across the owner's waits: a thread blocked on one would hold the manual clock still.
        let held = {
            let mut trap = self.trap.lock().unwrap();
            let fire = trap.as_ref().is_some_and(|held| {
                if sends < held.after_sends {
                    return false;
                }
                let mut idle = self.idle.lock().unwrap();
                *idle += 1;
                *idle == held.nth
            });
            if fire { trap.take() } else { None }
        };
        if let Some(held) = held {
            let _ = held.snapshot.send(self.recs());
            let _ = held.release.recv();
        }
        self.inner.tx_async(stream, timeout)
    }
    fn rx_close(&self, stream: usize) {
        self.inner.rx_close(stream)
    }
    fn tx_close(&self, stream: usize) {
        self.inner.tx_close(stream)
    }
    fn close_streams(&self) {
        self.inner.close_streams()
    }
    fn mark_lost(&self) {
        self.inner.mark_lost()
    }
    fn host(&self) -> HostClock {
        self.inner.host()
    }
    fn raise_thread_priority(&self) -> Result<(), DeviceError> {
        self.record("raise_thread_priority", 0, false);
        let me = std::thread::current().name().unwrap_or("").to_owned();
        match self.refusal.lock().unwrap().clone() {
            Some((refusal, only)) if only.as_ref().is_none_or(|name| *name == me) => Err(refusal),
            _ => Ok(()),
        }
    }
}

/// UR-29: the events delivered so far hold exactly one `DEVICE_LOST`, whose message is `named` (it begins `device <i>: `, or `device unknown: ` for `None`), and `core` holds exactly one
/// `device_lost` row, with `device` and the message without that name.
pub(super) fn assert_one_device_lost(core: &Core, events: &EventCollector, named: &str, device: Option<usize>) {
    let delivered = events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    let lost: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).collect();
    assert_eq!(lost.len(), 1, "{delivered:?}");
    assert_eq!(lost[0].payload["message"], named);
    let rows: Vec<_> = crate::provider::core::lock(&core.rec).timing.iter().filter(|row| row["what"] == "device_lost").cloned().collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["device"], serde_json::json!(device), "{rows:?}");
    let prefix = device.map_or_else(|| "device unknown: ".to_owned(), |i| format!("device {i}: "));
    assert_eq!(named, format!("{prefix}{}", rows[0]["message"].as_str().unwrap()), "the row's message is the event's without the name");
}

/// A hook run inside the next call of a name (`ReplaySpy::on_call`).
type CallHook = Box<dyn FnOnce() + Send>;

/// A check run at the entry of every call of the spy.
type EachCallHook = Arc<dyn Fn(&'static str) + Send + Sync>;

/// W1 (8c-2b): a `Device` decorator over a `FakeDevice` that forwards every call and keeps **one ordered log** for both APIs (the C API's opens and the nine Replay calls), the arguments of the Replay
/// calls included, so that a test sees what was submitted and in which order across the two (the Fake's own log is what the device did). A scripted refusal fails the `n`th call of a name once without
/// a loss (`fail_nth`). `on_call` runs a hook inside the next call of a name, and `stop_before` holds it at a gate.
pub(super) struct ReplaySpy {
    pub inner: Arc<FakeDevice>,
    log: Mutex<Vec<String>>,
    fails: Mutex<Vec<(&'static str, usize)>>,
    lost_fails: Mutex<Vec<(&'static str, usize)>>,
    unreached_fails: Mutex<Vec<(&'static str, usize)>>,
    always: Mutex<Vec<&'static str>>,
    seen: Mutex<BTreeMap<&'static str, usize>>,
    hooks: Mutex<BTreeMap<&'static str, CallHook>>,
    /// Hooks for the `n`th call of a name (`on_call_after`).
    nth_hooks: Mutex<Vec<(&'static str, usize, CallHook)>>,
    /// A check run at the entry of every call (`on_each_call`).
    each_call: Mutex<Option<EachCallHook>>,
    overflow_poll: std::sync::atomic::AtomicBool,
    /// The next poll is padded with idle reports up to this many (0: not padded).
    pad_poll: std::sync::atomic::AtomicUsize,
    fullness_short: std::sync::atomic::AtomicU64,
    /// The next this many `replay_fullness` answers are 16 bytes over (words left in a port).
    fullness_over: std::sync::atomic::AtomicUsize,
    withheld_acks: std::sync::atomic::AtomicBool,
    withheld_underflows: std::sync::atomic::AtomicBool,
    marks: std::sync::atomic::AtomicUsize,
    stops_returned: std::sync::atomic::AtomicUsize,
    /// The count `time_now` answers once `freeze_time` was called (`i64::MIN`: the device's own).
    frozen: std::sync::atomic::AtomicI64,
    /// `replay_recv` answers a sequence error, a millisecond a call.
    endless_recv: AtomicBool,
    /// What each `replay_recv` answer becomes on its way back (`on_answer`), and how many there were since.
    answers: Mutex<Option<(usize, AnswerHook)>>,
    /// The calls answered by `frozen` or `endless_recv`: past `STUCK_CALLS` the spy gives up, so that a wait with no bound fails its test instead of hanging it.
    stuck_calls: std::sync::atomic::AtomicUsize,
    /// Once marked lost, a Replay call answers lost before the device is called, as a `UhdDevice`'s own check under its lock does (UR-29).
    refuse_marked: AtomicBool,
}

impl ReplaySpy {
    pub fn new(inner: Arc<FakeDevice>) -> ReplaySpy {
        ReplaySpy {
            inner,
            log: Mutex::new(Vec::new()),
            fails: Mutex::new(Vec::new()),
            lost_fails: Mutex::new(Vec::new()),
            unreached_fails: Mutex::new(Vec::new()),
            always: Mutex::new(Vec::new()),
            seen: Mutex::new(BTreeMap::new()),
            hooks: Mutex::new(BTreeMap::new()),
            nth_hooks: Mutex::new(Vec::new()),
            each_call: Mutex::new(None),
            overflow_poll: AtomicBool::new(false),
            pad_poll: std::sync::atomic::AtomicUsize::new(0),
            fullness_short: AtomicU64::new(0),
            fullness_over: Default::default(),
            withheld_acks: AtomicBool::new(false),
            withheld_underflows: AtomicBool::new(false),
            marks: std::sync::atomic::AtomicUsize::new(0),
            stops_returned: Default::default(),
            refuse_marked: AtomicBool::new(false),
            frozen: std::sync::atomic::AtomicI64::new(i64::MIN),
            answers: Mutex::default(),
            endless_recv: AtomicBool::new(false),
            stuck_calls: Default::default(),
        }
    }

    /// Whether a frozen or endless answer has been given often enough (10 000 of them: seconds of the manual clock, past any bound of the arm).
    fn gave_up(&self) -> bool {
        self.stuck_calls.fetch_add(1, Ordering::SeqCst) >= 10_000
    }

    /// `time_now` answers `tick` from now on; `i64::MIN`: the device's own again.
    pub fn freeze_time_at(&self, tick: i64) {
        self.frozen.store(tick, Ordering::SeqCst);
    }

    /// From now on the device's time stands still, at what it reads now.
    pub fn freeze_time(&self) {
        self.frozen.store(self.inner.time_now().unwrap(), Ordering::SeqCst);
    }

    /// From now on every `replay_recv` answer goes through `hook` (a damaged readout).
    pub fn on_answer(&self, hook: impl FnMut(usize, usize, crate::replay::ReplayRecv) -> crate::replay::ReplayRecv + Send + 'static) {
        *self.answers.lock().unwrap() = Some((0, Box::new(hook)));
    }

    /// From now on a readout never ends.
    pub fn endless_recv(&self) {
        self.endless_recv.store(true, Ordering::SeqCst);
    }

    /// Takes the arm's sweep out of the log (the records, counts and restarts before the zero write's record), for a rig whose tests read the calls of the Run's own uploads.
    pub fn forget_sweep(&self) {
        let mut log = self.log.lock().unwrap();
        let Some(sent) = log.iter().position(|line| line.starts_with("replay_send ")) else { return };
        let zero = log[..sent].iter().rposition(|line| line.starts_with("replay_record ")).expect("the zero write's record");
        let mut i = 0;
        log.retain(|line| {
            let swept = i < zero && ["replay_record ", "replay_record_restart ", "replay_fullness "].iter().any(|call| line.starts_with(call));
            i += 1;
            !swept
        });
    }

    /// From now on a call made after `mark_lost` is refused as a lost device's own pre-call check refuses it (`reached: false`).
    pub fn refuse_when_marked(&self) {
        self.refuse_marked.store(true, Ordering::SeqCst);
    }

    /// Every logged call, oldest first: its name and, for a Replay call, its arguments.
    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    /// The names of the logged calls, oldest first.
    pub fn names(&self) -> Vec<String> {
        self.log().into_iter().map(|line| line.split(' ').next().unwrap_or_default().to_owned()).collect()
    }

    /// The log lines of the calls of `name`, oldest first.
    pub fn lines_of(&self, name: &str) -> Vec<String> {
        self.log().into_iter().filter(|line| line.split(' ').next() == Some(name)).collect()
    }

    /// How many calls of `name` were made.
    pub fn count(&self, name: &str) -> usize {
        self.names().iter().filter(|n| *n == name).count()
    }

    /// The `n`th (0-based) call of `name` is refused once, not as a loss.
    pub fn fail_nth(&self, name: &'static str, n: usize) {
        self.fails.lock().unwrap().push((name, n));
    }

    /// The call of `name` that is `skip` calls after the next one is refused once, not as a loss (`skip` 0: the next call).
    pub fn fail_after(&self, name: &'static str, skip: usize) {
        let seen = self.seen.lock().unwrap().get(name).copied().unwrap_or(0);
        self.fails.lock().unwrap().push((name, seen + skip));
    }

    /// The call of `name` that is `skip` calls after the next one is refused once before it is made (not a loss, `reached: false`: nothing went to the device).
    pub fn fail_unreached_after(&self, name: &'static str, skip: usize) {
        let seen = self.seen.lock().unwrap().get(name).copied().unwrap_or(0);
        self.unreached_fails.lock().unwrap().push((name, seen + skip));
    }

    /// The call of `name` that is `skip` calls after the next one answers a loss once.
    pub fn lose_after(&self, name: &'static str, skip: usize) {
        let seen = self.seen.lock().unwrap().get(name).copied().unwrap_or(0);
        self.lost_fails.lock().unwrap().push((name, seen + skip));
    }

    /// Every call of `name` from now on is refused, not as a loss.
    pub fn fail_always(&self, name: &'static str) {
        self.always.lock().unwrap().push(name);
    }

    /// Runs `hook` inside the next call of `name`, before it reaches the device (a clock advance, a gate): the one per-call hook of W1.
    pub fn on_call(&self, name: &'static str, hook: impl FnOnce() + Send + 'static) {
        self.hooks.lock().unwrap().insert(name, Box::new(hook));
    }

    /// Runs `hook` inside the call of `name` that is `skip` calls after the next one (`skip` 0: the next call), as `on_call` does.
    pub fn on_call_after(&self, name: &'static str, skip: usize, hook: impl FnOnce() + Send + 'static) {
        let seen = self.seen.lock().unwrap().get(name).copied().unwrap_or(0);
        self.nth_hooks.lock().unwrap().push((name, seen + skip, Box::new(hook)));
    }

    /// Runs `check` with the call's name at the entry of every call from now on (a time read included), before any hook.
    pub fn on_each_call(&self, check: impl Fn(&'static str) + Send + Sync + 'static) {
        *self.each_call.lock().unwrap() = Some(Arc::new(check));
    }

    /// How many calls of each name the spy has seen, `time_now` included (it is not logged).
    pub fn seen_counts(&self) -> BTreeMap<&'static str, usize> {
        self.seen.lock().unwrap().clone()
    }

    /// Holds the next call of `name` before it reaches the device until the returned gate is released.
    pub fn stop_before(&self, name: &'static str) -> Gate {
        let (gate, hold) = gate();
        self.on_call(name, move || {
            let _ = hold.reached.send(());
            let _ = hold.release.recv();
        });
        gate
    }

    /// How many `replay_stop` calls have come back from the device (the log's line is written before the device is called).
    pub fn stops_returned(&self) -> usize {
        self.stops_returned.load(Ordering::SeqCst)
    }

    pub fn fullness_over_next(&self, calls: usize) {
        self.fullness_over.store(calls, Ordering::SeqCst);
    }

    /// Every `replay_fullness` answers `bytes` less than the device (an upload that never lands in full).
    pub fn short_fullness(&self, bytes: u64) {
        self.fullness_short.store(bytes, Ordering::SeqCst);
    }

    /// How many times the device was marked lost (kept, not freed) through this spy.
    pub fn mark_losts(&self) -> usize {
        self.marks.load(Ordering::SeqCst)
    }

    /// From now on `replay_poll` leaves out every `BurstAck` (a zero play's confirmation that never reaches the host).
    pub fn withhold_acks(&self) {
        self.withheld_acks.store(true, Ordering::SeqCst);
    }

    /// From now on `replay_poll` leaves out every UNDERFLOW (a STOP's confirmation that never reaches the host).
    pub fn withhold_underflows(&self) {
        self.withheld_underflows.store(true, Ordering::SeqCst);
    }

    /// The next `replay_poll` answers 128 reports (the device's queue full): the device's own, padded with `BurstAck`s on port 0.
    /// The next poll holds `n` reports (padded with idle ones on channel 0), a full queue only when `n` reaches the queue's size.
    pub fn pad_next_poll(&self, n: usize) {
        self.pad_poll.store(n, Ordering::SeqCst);
    }

    pub fn overflow_next_poll(&self) {
        self.overflow_poll.store(true, Ordering::SeqCst);
    }

    /// Logs the call and answers the scripted refusal, if any.
    fn enter(&self, name: &'static str, detail: String) -> Result<(), DeviceError> {
        self.log.lock().unwrap().push(if detail.is_empty() { name.to_owned() } else { format!("{name} {detail}") });
        self.checked(name)
    }

    /// `enter` without the log line: the hooks and the checks of a call (`time_now` is not logged, but it is a device call the hooks and a loss must reach).
    fn checked(&self, name: &'static str) -> Result<(), DeviceError> {
        let each = self.each_call.lock().unwrap().clone();
        if let Some(check) = each {
            check(name);
        }
        let hook = self.hooks.lock().unwrap().remove(name);
        if let Some(hook) = hook {
            hook();
        }
        let nth = self.seen.lock().unwrap().get(name).copied().unwrap_or(0);
        let hook = {
            let mut hooks = self.nth_hooks.lock().unwrap();
            hooks.iter().position(|(n, at, _)| *n == name && *at == nth).map(|i| hooks.remove(i).2)
        };
        if let Some(hook) = hook {
            hook();
        }
        if self.refuse_marked.load(Ordering::SeqCst) && self.marks.load(Ordering::SeqCst) > 0 {
            return Err(DeviceError::lost_before_call());
        }
        self.scripted(name)
    }

    /// The scripted refusal of the next call of `name`, if any (a call that is not logged asks it alone).
    fn scripted(&self, name: &'static str) -> Result<(), DeviceError> {
        let nth = {
            let mut seen = self.seen.lock().unwrap();
            let n = seen.entry(name).or_default();
            *n += 1;
            *n - 1
        };
        let lost = {
            let mut lost_fails = self.lost_fails.lock().unwrap();
            lost_fails.iter().position(|f| *f == (name, nth)).map(|i| lost_fails.remove(i))
        };
        if lost.is_some() {
            return Err(DeviceError { lost: true, message: format!("test: scripted loss at {name} #{nth}"), device: Some(0), reached: true });
        }
        let unreached = {
            let mut unreached = self.unreached_fails.lock().unwrap();
            unreached.iter().position(|f| *f == (name, nth)).map(|i| unreached.remove(i))
        };
        if unreached.is_some() {
            return Err(DeviceError { lost: false, message: format!("test: scripted refusal of {name} #{nth} before the call"), device: None, reached: false });
        }
        if self.always.lock().unwrap().contains(&name) {
            return Err(DeviceError::failed(format!("test: {name} keeps failing")));
        }
        let mut fails = self.fails.lock().unwrap();
        match fails.iter().position(|f| *f == (name, nth)) {
            Some(i) => {
                fails.remove(i);
                Err(DeviceError::failed(format!("test: scripted refusal of {name} #{nth}")))
            }
            None => Ok(()),
        }
    }
}

impl Device for ReplaySpy {
    fn describe(&self) -> serde_json::Value {
        self.inner.describe()
    }
    fn fidelity(&self) -> Fidelity {
        self.inner.fidelity()
    }
    fn master_clock_rate(&self) -> u64 {
        self.inner.master_clock_rate()
    }
    fn channels(&self, dir: Dir) -> Result<usize, DeviceError> {
        self.inner.channels(dir)
    }
    fn front_end(&self, dir: Dir, chan: usize) -> Result<String, DeviceError> {
        self.inner.front_end(dir, chan)
    }
    fn serial(&self) -> Result<String, DeviceError> {
        self.inner.serial()
    }
    fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), DeviceError> {
        self.inner.set_subdev_spec(dir, markup)
    }
    fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError> {
        self.enter("rates", String::new())?;
        self.inner.rates(dir, chan)
    }
    fn set_sources(&self, clock: &str, time: &str) -> Result<(), DeviceError> {
        self.inner.set_sources(clock, time)
    }
    fn set_time_now(&self, ticks: i64) -> Result<(), DeviceError> {
        self.inner.set_time_now(ticks)
    }
    fn time_now(&self) -> Result<i64, DeviceError> {
        self.checked("time_now")?;
        match self.frozen.load(Ordering::SeqCst) {
            i64::MIN => self.inner.time_now(),
            _ if self.gave_up() => Err(DeviceError::failed("test: a wait on a still clock did not end")),
            frozen => Ok(frozen),
        }
    }
    fn time_last_pps(&self) -> Result<i64, DeviceError> {
        self.inner.time_last_pps()
    }
    fn set_time_next_pps(&self, ticks: i64) -> Result<(), DeviceError> {
        self.inner.set_time_next_pps(ticks)
    }
    fn ref_locked(&self) -> Result<Option<bool>, DeviceError> {
        self.inner.ref_locked()
    }
    fn lo_locked(&self, dir: crate::Dir, chan: usize) -> Result<Option<bool>, crate::DeviceError> {
        self.inner.lo_locked(dir, chan)
    }
    fn apply(&self, dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError> {
        self.enter("apply", format!("{dir:?} chan={chan} freq={:?}", s.freq))?;
        self.inner.apply(dir, chan, s)
    }
    fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.enter("rx_open", String::new())?;
        self.inner.rx_open(stream, channels)
    }
    fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
        self.inner.rx_start(stream, at)
    }
    fn rx_packet_samples(&self, stream: usize) -> usize {
        self.inner.rx_packet_samples(stream)
    }
    fn rx_stop(&self, stream: usize) -> Result<(), DeviceError> {
        self.inner.rx_stop(stream)
    }
    fn rx_recv(&self, stream: usize, n: usize, timeout: Wall, one_packet: bool) -> RxRecv {
        self.inner.rx_recv(stream, n, timeout, one_packet)
    }
    fn tx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.enter("tx_open", String::new())?;
        self.inner.tx_open(stream, channels)
    }
    fn tx_send(&self, stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: Wall) -> Result<usize, DeviceError> {
        self.enter("tx_send", String::new())?;
        self.inner.tx_send(stream, samples, at, sob, eob, timeout)
    }
    fn tx_async(&self, stream: usize, timeout: Wall) -> Result<Option<TxReport>, DeviceError> {
        self.enter("tx_async", String::new())?;
        self.inner.tx_async(stream, timeout)
    }
    fn rx_close(&self, stream: usize) {
        self.inner.rx_close(stream)
    }
    fn tx_close(&self, stream: usize) {
        self.inner.tx_close(stream)
    }
    fn close_streams(&self) {
        self.inner.close_streams()
    }
    fn replay_open(&self, roles: &[crate::replay::ReplayRole]) -> Result<crate::replay::ReplayInfo, DeviceError> {
        self.enter("replay_open", format!("{roles:?}"))?;
        self.inner.replay_open(roles)
    }
    fn replay_rx_start(&self, port: usize, radio_samples: u64, at: i64) -> Result<(), DeviceError> {
        self.enter("replay_rx_start", format!("port={port} n={radio_samples} at={at}"))?;
        self.inner.replay_rx_start(port, radio_samples, at)
    }
    fn replay_recv(&self, port: usize, buf: &mut [Iq], timeout: Wall) -> Result<crate::replay::ReplayRecv, DeviceError> {
        self.enter("replay_recv", format!("port={port} cap={} timeout={timeout:?}", buf.len()))?;
        if self.endless_recv.load(Ordering::SeqCst) && !self.gave_up() {
            self.inner.host().sleep(Wall::from_millis(1));
            return Ok(crate::replay::ReplayRecv::Sequence);
        }
        let mut answer = self.inner.replay_recv(port, buf, timeout);
        if let (Some((n, hook)), Ok(was)) = (self.answers.lock().unwrap().as_mut(), &answer) {
            answer = Ok(hook(*n, port, *was));
            *n += 1;
        }
        // What came back, for a test that asks which command's packet it was.
        if let Ok(crate::replay::ReplayRecv::Packet { samples, tick, eob }) = answer {
            self.log.lock().unwrap().push(format!("got port={port} tick={tick:?} n={samples} eob={eob}"));
        }
        answer
    }
    fn replay_rx_stop(&self, port: Option<usize>) -> Result<(), DeviceError> {
        self.enter("replay_rx_stop", format!("port={port:?}"))?;
        self.inner.replay_rx_stop(port)
    }
    fn replay_record(&self, port: usize, offset_bytes: u64, bytes: u64) -> Result<(), DeviceError> {
        self.enter("replay_record", format!("port={port} offset={offset_bytes} bytes={bytes}"))?;
        self.inner.replay_record(port, offset_bytes, bytes)
    }
    fn replay_send(&self, port: usize, samples: &[Iq], timeout: Wall) -> Result<usize, DeviceError> {
        self.enter("replay_send", format!("port={port} n={} timeout={timeout:?}", samples.len()))?;
        self.inner.replay_send(port, samples, timeout)
    }
    fn replay_fullness(&self, port: usize) -> Result<u64, DeviceError> {
        self.enter("replay_fullness", format!("port={port}"))?;
        let over = self.fullness_over.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1)).map_or(0, |_| 16);
        Ok(self.inner.replay_fullness(port)?.saturating_sub(self.fullness_short.load(Ordering::SeqCst)) + over)
    }
    fn replay_record_restart(&self, port: usize) -> Result<(), DeviceError> {
        self.enter("replay_record_restart", format!("port={port}"))?;
        self.inner.replay_record_restart(port)
    }
    fn replay_play(&self, play: &crate::replay::ReplayPlay) -> Result<crate::replay::PlayOutcome, DeviceError> {
        self.enter("replay_play", format!("port={} offset={} bytes={} num={} at={:?} eob={}", play.port, play.offset_bytes, play.buffer_bytes, play.num_samps, play.at, play.eob))?;
        self.inner.replay_play(play)
    }
    fn replay_stop(&self, port: usize) -> Result<(), DeviceError> {
        self.enter("replay_stop", format!("port={port}"))?;
        let answer = self.inner.replay_stop(port);
        self.stops_returned.fetch_add(1, Ordering::SeqCst);
        answer
    }
    fn replay_poll(&self) -> Result<crate::replay::ReplayPoll, DeviceError> {
        self.enter("replay_poll", String::new())?;
        let mut poll = self.inner.replay_poll()?;
        if self.withheld_acks.load(Ordering::SeqCst) {
            poll.reports.retain(|report| report.code != TxCode::BurstAck);
        }
        if self.withheld_underflows.load(Ordering::SeqCst) {
            poll.reports.retain(|report| !matches!(report.code, TxCode::Underflow | TxCode::UnderflowInPacket));
        }
        let pad = self.pad_poll.swap(0, Ordering::SeqCst);
        if pad > 0 {
            let idle = TxReport { code: TxCode::BurstAck, tick: None, channel: 0 };
            poll.reports.resize(pad, idle);
            poll = crate::replay::ReplayPoll::from_drained(poll.reports);
        }
        if self.overflow_poll.swap(false, Ordering::SeqCst) {
            let pad = TxReport { code: TxCode::BurstAck, tick: None, channel: 0 };
            poll.reports.resize(crate::replay::REPLAY_QUEUE, pad);
            poll = crate::replay::ReplayPoll::from_drained(poll.reports);
        }
        Ok(poll)
    }
    fn mark_lost(&self) {
        self.marks.fetch_add(1, Ordering::SeqCst);
        self.inner.mark_lost()
    }
    fn raise_thread_priority(&self) -> Result<(), DeviceError> {
        self.enter("raise_thread_priority", String::new())?;
        self.inner.raise_thread_priority()
    }
    fn host(&self) -> HostClock {
        self.inner.host()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_guard_holds_the_clock_while_the_test_thread_is_slow() {
        let clock = HostClock::manual();
        let guard = clock_guard(&clock);
        let held = clock.now();
        std::thread::sleep(Wall::from_millis(100));
        assert_eq!(clock.now(), held, "the clock ran while the thread that holds it did not wait on it");
        drop(guard);
    }

    // q10d_12 (8c-3 3a): the seam the detached-owner tests rely on. `time_now` runs the hooks and the enter-level checks of the spy and stays out of its log.
    #[test]
    fn q10d_12_the_spy_hooks_time_now_without_logging_it() {
        let spy = Arc::new(ReplaySpy::new(Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }))));
        spy.time_now().unwrap();
        assert!(spy.log().is_empty(), "time_now is not logged: {:?}", spy.log());
        // `on_call` fires on time_now.
        let fired = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hook = fired.clone();
        spy.on_call("time_now", move || {
            hook.fetch_add(1, Ordering::SeqCst);
        });
        spy.time_now().unwrap();
        assert_eq!(fired.load(Ordering::SeqCst), 1, "the on_call hook of time_now fired");
        // `stop_before` holds the call at its gate.
        let gate = spy.stop_before("time_now");
        let done = Arc::new(AtomicBool::new(false));
        let worker = {
            let (spy, done) = (spy.clone(), done.clone());
            std::thread::spawn(move || {
                spy.time_now().unwrap();
                done.store(true, Ordering::SeqCst);
            })
        };
        gate.wait();
        std::thread::sleep(Wall::from_millis(50));
        assert!(!done.load(Ordering::SeqCst), "the gate holds time_now");
        gate.release();
        worker.join().unwrap();
        assert!(done.load(Ordering::SeqCst));
        // The enter-level check: a marked spy that refuses marked calls refuses time_now.
        spy.refuse_when_marked();
        spy.mark_lost();
        let error = spy.time_now().unwrap_err();
        assert!(error.lost && !error.reached, "{error:?}");
        assert!(spy.log().is_empty(), "the log is as it was: {:?}", spy.log());
    }

    #[test]
    fn a_one_shot_rx_recv_hook_runs_outside_its_queue_lock() {
        // The first hook scripts the second from inside its own call: a hook run under the
        // queue's guard would deadlock here. The third call has no hook and reaches the fake.
        let spy = Arc::new(LockSpy::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
        let ran = Arc::new(Mutex::new(Vec::new()));
        let (script, again) = (spy.clone(), ran.clone());
        spy.script_rx_recv(move |_| {
            again.lock().unwrap().push(1);
            let (script, again) = (script.clone(), again.clone());
            script.script_rx_recv(move |_| {
                again.lock().unwrap().push(2);
                RxRecv::Timeout
            });
            RxRecv::Timeout
        });

        assert!(matches!(spy.rx_recv(0, 1, Wall::from_millis(1), false), RxRecv::Timeout));
        assert!(matches!(spy.rx_recv(0, 1, Wall::from_millis(2), false), RxRecv::Timeout));
        assert_eq!(*ran.lock().unwrap(), [1, 2], "both hooks ran, in order, once each");
        let plain = spy.rx_recv(0, 1, Wall::ZERO, false);
        assert!(matches!(plain, RxRecv::Failed(_)), "the third call goes to the fake: {plain:?}");
        assert_eq!(spy.rx_timeouts(), [Wall::from_millis(1), Wall::from_millis(2), Wall::ZERO], "every call records its timeout");
        assert_eq!(spy.seen("rx_recv"), 3);
    }

    #[test]
    fn a_one_shot_rx_stop_hook_runs_outside_its_queue_lock() {
        // The first hook scripts the second from inside its own call: a hook run under the
        // queue's guard would deadlock here. The third call has no hook and reaches the fake;
        // the fourth's hook turns the device's answer into the caller's.
        let spy = Arc::new(LockSpy::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
        spy.rx_open(0, &[0]).unwrap();
        let ran = Arc::new(Mutex::new(Vec::new()));
        let (script, again) = (spy.clone(), ran.clone());
        spy.script_rx_stop(move |result| {
            assert_eq!(result, Ok(()), "the first hook sees the device's result");
            again.lock().unwrap().push(1);
            let (script, again) = (script.clone(), again.clone());
            script.script_rx_stop(move |result| {
                assert_eq!(result, Ok(()), "the second hook sees the device's result");
                again.lock().unwrap().push(2);
                Ok(())
            });
            Err(DeviceError::failed("scripted from the hook"))
        });

        assert_eq!(spy.rx_stop(0), Err(DeviceError::failed("scripted from the hook")), "the first hook's answer reaches the caller");
        assert_eq!(spy.rx_stop(0), Ok(()), "the second hook's answer");
        assert_eq!(*ran.lock().unwrap(), [1, 2], "both hooks ran, in order, once each");
        assert_eq!(spy.rx_stop(0), Ok(()), "the third call goes to the fake");
        spy.script_rx_stop(|result| {
            assert_eq!(result, Ok(()), "the fourth hook sees the device's result");
            Err(DeviceError::failed("refused by the hook"))
        });
        assert_eq!(spy.rx_stop(0), Err(DeviceError::failed("refused by the hook")), "a hook's Err is the caller's");
        assert_eq!(spy.seen("rx_stop"), 4);
    }
}
