use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ezsdr_hostmem::{HOST_MEMORY, HostPool, write_cf32};
use ezsdr_kernel::binding::{Binding, Violation};
use ezsdr_kernel::contract::{DataContractId, PortRef};
use ezsdr_kernel::event::{Action, ActionId, Event, EventCollector, EventHandle, EventKind, EventSink, EventSource, Severity, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, ModuleId, ResourceId};
use ezsdr_kernel::manifest::ArtifactRef;
use ezsdr_kernel::module_api::{
    ActionReceiver, ActionSubmitter, AttachedPort, Endpoint, ExecutionClass, KERNEL_API, ModuleError, ModuleErrorKind, ModuleRef, Pacing, ProfileRef, Sink, SteppedInstance, SteppedRef, StopMode,
    StopOutcome, Version, VersionReq, VocabularyRequirement, step_until_quiescent,
};
use ezsdr_kernel::plan::Fragment;
use ezsdr_kernel::policy::Policy;
use ezsdr_kernel::run::RunError;
use ezsdr_kernel::spec::{Ident, Key, Namespace, OutputReq, SinkFeed, Value};
use ezsdr_kernel::stream::{BackPressure, BlockFlags, BlockHeader, BlockRef, ChannelMask, DataLink, Direction, DropCarry, PublishOutcome, SampleBlock};
use ezsdr_kernel::time::{AbsoluteDeadline, ClockDomain, ClockRegistry, ClockRelation, EpochRef, ManualTimeAuthority, Rational, TimePoint};
use ezsdr_sink::{CAPTURE_ARTIFACT_KIND, CAPTURE_IN_MEMORY, CAPTURE_SAMPLES, CAPTURE_WRITTEN, CaptureWrittenPayload, REQUEST_REJECTED};
use ezsdr_sink_capture::{CHUNK_BYTES, CaptureSink, CaptureStore, MemKey, NotHeld, Peek, Take, descriptor, sigmf_meta, sink_descriptor};
use serde_json::json;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let path = std::env::temp_dir().join(format!("ezsdr-capture-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        TempDir(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type ReceiveHook = Box<dyn Fn(u64) + Send>;

/// SC-20b's link, as HostLink implements it (this crate may not depend on that Module).
struct TestLink {
    policy: BackPressure,
    capacity: usize,
    queue: Mutex<(VecDeque<(BlockRef, DropCarry)>, DropCarry)>,
    drops: AtomicU64,
    /// Receives that returned a block, shared with the Rig's Action queue so a test sees the order of the two (HD-11).
    received: Arc<AtomicU64>,
    /// First time of every block this link evicted (the ledger a conservation check reads).
    evicted: Mutex<Vec<TimePoint>>,
    /// Called after each receive that returned a block, with the running count.
    on_receive: Mutex<Option<ReceiveHook>>,
}

impl TestLink {
    fn new(policy: BackPressure, capacity: usize) -> TestLink {
        TestLink {
            policy,
            capacity: capacity.max(1),
            queue: Mutex::new((VecDeque::new(), DropCarry::default())),
            drops: AtomicU64::new(0),
            received: Arc::default(),
            evicted: Mutex::default(),
            on_receive: Mutex::default(),
        }
    }

    fn received(&self) -> u64 {
        self.received.load(Ordering::SeqCst)
    }

    fn queued(&self) -> usize {
        self.queue.lock().expect("queue lock").0.len()
    }

    /// The first tick of the block the next receive returns.
    fn front_tick(&self, clock: ClockDomainId) -> Option<i64> {
        self.queue.lock().expect("queue lock").0.front().map(|(block, _)| block.header().first_sample_time.ticks_in(clock).expect("the sample clock"))
    }

    /// Queues a block with a carry the way an earlier eviction would have left it.
    fn publish_with_carry(&self, block: BlockRef, carry: DropCarry) {
        self.queue.lock().expect("queue lock").0.push_back((block, carry));
    }
}

impl DataLink for TestLink {
    fn publish(&self, block: BlockRef) -> PublishOutcome {
        let mut guard = self.queue.lock().expect("queue lock");
        let (queue, tail) = &mut *guard;
        let outcome = match (queue.len() < self.capacity, self.policy) {
            (true, _) => PublishOutcome::Accepted,
            (false, BackPressure::Block) => return PublishOutcome::Full,
            (false, BackPressure::DropOldest) => {
                let (evicted, mut carry) = queue.pop_front().expect("queue is full");
                self.evicted.lock().expect("evicted lock").push(evicted.header().first_sample_time);
                carry.absorb(&evicted);
                queue.front_mut().map_or(&mut *tail, |(_, next)| next).merge(carry);
                PublishOutcome::DroppedOldest
            }
            (false, BackPressure::DropNewest) => {
                tail.absorb(&block);
                PublishOutcome::DroppedNewest
            }
        };
        if outcome != PublishOutcome::Accepted {
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
        if outcome != PublishOutcome::DroppedNewest {
            let carry = std::mem::take(tail);
            queue.push_back((block, carry));
        }
        outcome
    }

    fn receive(&self) -> Option<(BlockRef, DropCarry)> {
        let item = self.queue.lock().expect("queue lock").0.pop_front()?;
        let count = self.received.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(hook) = self.on_receive.lock().expect("hook lock").as_ref() {
            hook(count);
        }
        Some(item)
    }

    fn drops(&self) -> u64 {
        self.drops.load(Ordering::Relaxed)
    }

    fn take_drop_carry(&self) -> DropCarry {
        let mut guard = self.queue.lock().expect("queue lock");
        let (queue, tail) = &mut *guard;
        let mut carry = std::mem::take(tail);
        for (_, queued) in queue.iter_mut() {
            carry.merge(std::mem::take(queued));
        }
        carry
    }

    fn policy(&self) -> BackPressure {
        self.policy
    }
}

/// Every `recv()` and every routed event in the order they happened, as text (HD-11: handling before acknowledgement).
type Order = Arc<Mutex<Vec<String>>>;

/// The Rig's Action queue. `log` records every `recv()` as (it returned an Action, receives on the Sink's link so far), the
/// Kernel's acknowledgement of an Action being the `recv()` after it (HD-11, KC-21a).
#[derive(Default)]
struct ActionQueue(Mutex<VecDeque<(Action, bool)>>, std::sync::atomic::AtomicU64, Mutex<Vec<(bool, u64)>>, Arc<AtomicU64>, Order);

impl ActionQueue {
    fn push(&self, action: Action) {
        self.0.lock().expect("action lock").push_back((action, false));
    }

    /// An Action the Kernel chose the instant of because its Session action had no `at` (RS-19): `Dispatched.untimed`.
    fn push_untimed(&self, action: Action) {
        self.0.lock().expect("action lock").push_back((action, true));
    }
}

impl ActionReceiver for ActionQueue {
    /// Ids count from 1, as the Kernel's do (KC-24).
    fn recv(&self) -> Option<ezsdr_kernel::module_api::Dispatched> {
        let id = || ActionId(self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1);
        let next = self.0.lock().expect("action lock").pop_front().map(|(action, untimed)| {
            let mut dispatched = ezsdr_kernel::module_api::Dispatched::new(id(), action, None);
            dispatched.untimed = untimed;
            dispatched
        });
        let receives = self.3.load(Ordering::SeqCst);
        self.2.lock().expect("log lock").push((next.is_some(), receives));
        self.4.lock().expect("order lock").push(format!("{}@{receives}", if next.is_some() { "action" } else { "ack" }));
        next
    }
}

/// What `RouteSink` records per control emission: the kind, and the Action when it went through `emit_answer`.
type Routes = Arc<Mutex<Vec<(String, Option<ActionId>)>>>;

/// An `EventSink` that hands everything to the collector and records the route of each control emission (#128 E3).
struct RouteSink {
    inner: Arc<EventCollector>,
    routes: Routes,
    hook: Hook,
}

/// Called with each routed control event before the collector sees it (HD-16's order and lock checks).
type Hook = Arc<Mutex<Option<Box<dyn Fn(&Event) + Send>>>>;

impl RouteSink {
    fn call_hook(&self, event: &Event) {
        if let Some(hook) = self.hook.lock().unwrap().as_ref() {
            hook(event);
        }
    }
}

impl EventSink for RouteSink {
    fn resolve(&self, source: &EventSource, kind: &EventKind) -> Result<EventHandle, RunError> {
        self.inner.resolve(source, kind)
    }

    fn emit(&self, handle: EventHandle, time: TimePoint, severity: Severity, payload: &[u8]) -> Result<(), RunError> {
        self.inner.emit(handle, time, severity, payload)
    }

    fn emit_control(&self, event: Event) -> Result<(), RunError> {
        self.routes.lock().unwrap().push((event.kind.as_str().to_owned(), None));
        self.call_hook(&event);
        self.inner.emit_control(event)
    }

    fn emit_answer(&self, action: ActionId, event: Event) -> Result<(), RunError> {
        self.routes.lock().unwrap().push((event.kind.as_str().to_owned(), Some(action)));
        self.call_hook(&event);
        self.inner.emit_answer(action, event)
    }

    fn emit_refusal(&self, action: ActionId, event: Event) -> Result<(), RunError> {
        self.inner.emit_refusal(action, event)
    }
}

struct NoopSubmitter;

impl ActionSubmitter for NoopSubmitter {
    fn submit(&self, _action: Action) -> Result<ActionId, Vec<Violation>> {
        Err(Vec::new())
    }
}

struct Environment {
    clocks: Arc<ClockRegistry>,
    root: ClockDomainId,
    sample_clock: ClockDomainId,
    changed_clock: ClockDomainId,
    unrelated_root: ClockDomainId,
    time: Arc<ManualTimeAuthority>,
    events: Arc<EventCollector>,
    routes: Routes,
    hook: Hook,
    actions: Arc<ActionQueue>,
    submitter: Arc<NoopSubmitter>,
    class: ExecutionClass,
}

impl Environment {
    fn new() -> Environment {
        let clocks = Arc::new(ClockRegistry::new());
        let root = clocks.allocate_id().unwrap();
        clocks.register(ClockDomain::root(root, Rational::new(1_000_000_000, 1).expect("root rate"), EpochRef::Arbitrary { set_by: "sink_capture_test".to_owned() })).expect("root registration");
        let time = Arc::new(ManualTimeAuthority::new(clocks.clone(), root, &[], Pacing::FreeRunning).expect("manual time"));
        let stream = ResourceId::parse("dev/rx").expect("stream id");
        let sample_handle = clocks.declare_sample_clock(stream.clone(), root, Rational::new(1_000, 1).expect("sample rate ratio")).expect("sample clock declaration");
        let sample_clock = clocks.register_sample_clock(&sample_handle, 0).expect("sample clock registration");
        let changed_handle = clocks.declare_sample_clock(stream, root, Rational::new(2_000, 1).expect("changed sample rate ratio")).expect("changed sample clock declaration");
        clocks.end(sample_clock, TimePoint::new(root, 58_000)).expect("old sample clock end");
        let changed_clock = clocks.register_sample_clock(&changed_handle, 58_000).expect("changed sample clock registration");
        let unrelated_root = clocks.allocate_id().unwrap();
        clocks
            .register(ClockDomain::root(unrelated_root, Rational::new(1_000_000_000, 1).expect("unrelated rate"), EpochRef::Arbitrary { set_by: "unrelated_test_root".to_owned() }))
            .expect("unrelated root registration");
        let source = source();
        let kind = EventKind::parse(REQUEST_REJECTED).expect("Sink event kind");
        let events = Arc::new(EventCollector::new(&[(source, kind)], &[], 32, &Policy::default()));
        Environment {
            clocks,
            root,
            sample_clock,
            changed_clock,
            unrelated_root,
            time,
            events,
            routes: Routes::default(),
            hook: Hook::default(),
            actions: Arc::new(ActionQueue::default()),
            submitter: Arc::new(NoopSubmitter),
            class: ExecutionClass::Simulation,
        }
    }

    fn context(&self, links: Vec<AttachedPort>) -> ezsdr_kernel::module_api::PrepareContext {
        let mut ctx = ezsdr_kernel::module_api::PrepareContext::testing(
            source(),
            self.time.clone(),
            self.clocks.clone(),
            Arc::new(RouteSink { inner: self.events.clone(), routes: self.routes.clone(), hook: self.hook.clone() }),
            self.actions.clone(),
            self.submitter.clone(),
        );
        ctx.links = links;
        ctx.class = self.class;
        ctx
    }
}

struct Rig {
    _temp: TempDir,
    env: Environment,
    link: Arc<TestLink>,
    sink: CaptureSink,
    pool: HostPool,
    /// The output's id and the store its Sink shares, if any (HD-17).
    output: &'static str,
    store: Option<CaptureStore>,
}

impl Rig {
    fn new(name: &str, params: BTreeMap<Key, Value>) -> Rig {
        Rig::with_link(name, params, BackPressure::DropOldest, 64)
    }

    fn with_link(name: &str, params: BTreeMap<Key, Value>, policy: BackPressure, capacity: usize) -> Rig {
        Rig::build(name, "rec", params, policy, capacity, None, ExecutionClass::Simulation, 8)
    }

    /// A Rig whose Sink prepares in `class` with a feed of `capacity` blocks (the link holds as many), as production does (HD-11).
    fn paced(name: &str, params: BTreeMap<Key, Value>, capacity: usize, class: ExecutionClass) -> Rig {
        Rig::build(name, "rec", params, BackPressure::DropOldest, capacity, None, class, capacity as u32)
    }

    /// A Rig whose Sink for `output` holds captures in `store`.
    fn with_store(name: &str, output: &'static str, store: &CaptureStore) -> Rig {
        Rig::with_store_in(name, output, store, ExecutionClass::Simulation)
    }

    /// `with_store` in `class`, with a feed of 64 blocks (HD-11).
    fn with_store_in(name: &str, output: &'static str, store: &CaptureStore, class: ExecutionClass) -> Rig {
        Rig::build(name, output, BTreeMap::new(), BackPressure::DropOldest, 64, Some(store.clone()), class, 64)
    }

    #[allow(clippy::too_many_arguments)]
    fn build(name: &str, output: &'static str, params: BTreeMap<Key, Value>, policy: BackPressure, capacity: usize, store: Option<CaptureStore>, class: ExecutionClass, feed_capacity: u32) -> Rig {
        let temp = TempDir::new(name);
        let mut env = Environment::new();
        env.class = class;
        let mut link = TestLink::new(policy, capacity);
        link.received = env.actions.3.clone();
        let link = Arc::new(link);
        let mut sink = CaptureSink::from_binding(&binding(temp.path(), false, None)).expect("valid binding");
        if let Some(store) = &store {
            sink = sink.with_store(store.clone());
        }
        let attached = attached(output, "in", Endpoint::StreamIn(link.clone()));
        sink.prepare(&fragment_with(output, params, feed_capacity), env.context(vec![attached])).expect("valid prepare");
        Rig {
            _temp: temp,
            env,
            link,
            sink,
            // a slot holds one block, so a link of thousands of small blocks must not pin 80 kB each
            pool: HostPool::new(if capacity > 1_000 { 64 } else { 80_000 }),
            output,
            store,
        }
    }

    /// The key of this output's capture requested by Action `action` (the Rig's ActionQueue counts from 1).
    fn mem(&self, action: u64) -> MemKey {
        MemKey::new(ident(self.output), ActionId(action))
    }

    fn push_ramp(&mut self, first: i64, len: u32) -> PublishOutcome {
        let block = ramp_block(&mut self.pool, self.env.sample_clock, first, first as f32, len, BlockFlags::NONE, None);
        self.link.publish(block)
    }

    fn step(&mut self) -> Result<bool, ModuleError> {
        let progressed = self.sink.step(TimePoint::new(self.env.root, 0)).map(|outcome| outcome.progressed);
        if let Some(store) = &self.store {
            store.audit().expect("the store stays consistent after every step");
        }
        progressed
    }

    fn stop(&mut self, mode: StopMode) -> Vec<ArtifactRef> {
        let StopOutcome { artifacts, failure } = self.sink.stop(mode);
        assert_eq!(failure, None, "Sink stop");
        artifacts
    }
}

fn ident(value: &str) -> Ident {
    Ident::parse(value).expect("valid identifier")
}

fn key(value: &str) -> Key {
    Key::parse(value).expect("valid key")
}

fn binding(dir: &Path, extra_selector: bool, profile: Option<ezsdr_kernel::module_api::ProfileRef>) -> Binding {
    let descriptor = descriptor();
    let mut selector = BTreeMap::from([(ident("dir"), Value::from(dir.to_string_lossy().into_owned()))]);
    if extra_selector {
        selector.insert(ident("unused"), Value::from(1));
    }
    Binding { module: ModuleRef { id: descriptor.id, version: descriptor.version }.into(), selector, profile: profile.map(Into::into), feed: None }
}

/// The refusal `CaptureSink::from_binding` gives for `binding` (HD-8); a Sink is not
/// `Debug`, so `expect_err` cannot be used.
fn refused_binding(binding: &Binding) -> ModuleError {
    match CaptureSink::from_binding(binding) {
        Ok(_) => panic!("the binding must be refused"),
        Err(error) => error,
    }
}

fn fragment(params: BTreeMap<Key, Value>) -> Fragment {
    fragment_for("rec", params)
}

fn fragment_for(output: &str, params: BTreeMap<Key, Value>) -> Fragment {
    fragment_with(output, params, 8)
}

fn fragment_with(output: &str, params: BTreeMap<Key, Value>, capacity: u32) -> Fragment {
    let descriptor = descriptor();
    let request = OutputReq {
        id: ident(output),
        kind: Namespace::parse(CAPTURE_ARTIFACT_KIND).expect("artifact kind"),
        feed: SinkFeed { port: PortRef { component: ident("source"), port: ident("out") }, policy: BackPressure::DropOldest, capacity },
        params,
    };
    Fragment {
        id: ident(output),
        instance: ModuleRef { id: descriptor.id, version: descriptor.version },
        role: ezsdr_kernel::module_api::Role::Sink,
        content: serde_json::to_value(request).expect("OutputReq JSON"),
    }
}

fn attached(component: &str, port: &str, endpoint: Endpoint) -> AttachedPort {
    AttachedPort::new(ident(component), ident(port), endpoint)
}

/// The source the context gives the Sink. It is not `rec`, the fragment's id, so a
/// Sink that formatted its own source from its output would be seen (KC-8).
fn source() -> EventSource {
    EventSource::Output { output: ident("given") }
}

fn own() -> Option<Target> {
    Some(Target::Output { output: ident("rec") })
}

fn sample_count(count: i64) -> BTreeMap<Key, Value> {
    BTreeMap::from([(key(CAPTURE_SAMPLES), Value::from(count))])
}

fn capture_command(output: &str, params: impl IntoIterator<Item = (&'static str, Value)>, at: Option<AbsoluteDeadline>) -> Action {
    let params = params.into_iter().map(|(name, value)| (key(name), value)).collect();
    Action::Command { target: Target::Output { output: ident(output) }, ns: Namespace::parse("sink").unwrap(), verb: ident("capture"), params, at }
}

fn request(n: Value, at: Option<AbsoluteDeadline>) -> Action {
    capture_command("rec", [(CAPTURE_SAMPLES, n)], at)
}

fn ramp_block(pool: &mut HostPool, domain: ClockDomainId, first: i64, value_first: f32, len: u32, flags: BlockFlags, lost: Option<u64>) -> BlockRef {
    let len_usize = len as usize;
    let bytes = pool.fill(len_usize * ezsdr_hostmem::CF32_BYTES, |buf| {
        for index in 0..len_usize {
            let value = value_first + index as f32;
            write_cf32(buf, len_usize, 0, index, value, -value);
        }
    });
    let header = BlockHeader {
        first_sample_time: TimePoint::new(domain, first),
        len,
        channels: 1,
        direction: Direction::Rx,
        valid: ChannelMask::full(1),
        flags,
        lost,
        contract: DataContractId::parse("ezsdr.stream.cf32").expect("cf32 contract"),
    };
    BlockRef::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, ezsdr_hostmem::CF32_BYTES as u32).expect("well-formed CF32 block"))
}

fn artifact_samples(artifact: &ArtifactRef) -> Vec<f32> {
    let path = artifact.uri.strip_prefix("file://").expect("file URI");
    let bytes = fs::read(path).expect("capture file");
    assert_eq!(bytes.len() as u64, artifact.size_bytes);
    assert_eq!(Some(ContentHash::of_bytes(&bytes)), artifact.hash);
    bytes.chunks_exact(8).map(|sample| f32::from_le_bytes(sample[..4].try_into().expect("real sample"))).collect()
}

fn assert_ramp(artifact: &ArtifactRef, first: usize, count: usize) {
    let values = artifact_samples(artifact);
    assert_eq!(values.len(), count);
    for (offset, value) in values.into_iter().enumerate() {
        assert_eq!(value, (first + offset) as f32);
    }
}

fn tx_burst() -> Action {
    Action::TxBurst {
        target: Target::Resource { resource: ident("dev"), path: "tx".to_owned() },
        waveform: ezsdr_kernel::manifest::InputRef {
            id: ident("wave"),
            kind: Namespace::parse("test.waveform").expect("waveform kind"),
            uri: "memory://waveform".to_owned(),
            hash: ContentHash::of_bytes(&[]),
            size_bytes: 0,
            channels: None,
            contract: None,
        }
        .into(),
        repeat: false,
        at: AbsoluteDeadline::new(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 1)),
        requested_at: None,
        late_policy: ezsdr_kernel::stream::LatePolicy::DropAndFlag,
        metadata: BTreeMap::new(),
    }
}

#[test]
fn hd_07_descriptor() {
    let module = descriptor();
    assert_eq!(module.id, ModuleId::parse("ezsdr.sink.capture").expect("module id"));
    assert_eq!(module.version, Version::new(1, 2, 0));
    assert_eq!(module.kernel_api, KERNEL_API);
    assert_eq!(module.roles, vec![ezsdr_kernel::module_api::Role::Sink]);
    assert_eq!(module.impl_hash, Some(ContentHash::of_bytes(b"ezsdr.sink.capture 1.2.0")));
    assert_eq!(module.vocabularies, vec![VocabularyRequirement { id: Namespace::parse("sink").expect("namespace"), req: VersionReq(Version::new(1, 1, 0)) }]);
    let sink = sink_descriptor();
    assert_eq!(sink.module.id, module.id);
    assert_eq!(sink.kind, Namespace::parse("ezsdr.sink.capture").expect("sink kind"));
    assert_eq!(sink.memory_domains, vec![HOST_MEMORY]);
    assert_eq!(sink.contracts.iter().map(DataContractId::as_str).collect::<Vec<_>>(), vec!["ezsdr.stream.cf32", "ezsdr.stream.sc16"]);
    assert_eq!(sink.artifact_kinds, vec![Namespace::parse(CAPTURE_ARTIFACT_KIND).expect("artifact kind")]);
}

#[test]
fn hd_09_prepare_cases() {
    let temp = TempDir::new("prepare-cases");
    let env = Environment::new();
    let link_a = Arc::new(TestLink::new(BackPressure::DropOldest, 4));
    let link_b = Arc::new(TestLink::new(BackPressure::DropOldest, 4));
    let one = attached("rec", "in", Endpoint::StreamIn(link_a.clone()));
    let two = attached("rec", "in", Endpoint::StreamIn(link_b.clone()));

    let mut no_link = CaptureSink::from_binding(&binding(temp.path(), false, None)).expect("valid binding");
    assert!(no_link.prepare(&fragment(BTreeMap::new()), env.context(Vec::new())).is_err());

    let mut two_links = CaptureSink::from_binding(&binding(temp.path(), false, None)).expect("valid binding");
    assert!(two_links.prepare(&fragment(BTreeMap::new()), env.context(vec![one.clone(), two])).is_err());

    let mut wrong_port = CaptureSink::from_binding(&binding(temp.path(), false, None)).expect("valid binding");
    assert!(wrong_port.prepare(&fragment(BTreeMap::new()), env.context(vec![attached("rec", "out", Endpoint::StreamIn(link_a.clone()))]),).is_err());

    assert!(CaptureSink::from_binding(&binding(temp.path(), true, None)).is_err());

    // HD-8: this Sink's version must satisfy the binding's requirement; an older compatible one it does.
    let mut other_module = binding(temp.path(), false, None);
    other_module.module = ModuleRef { id: descriptor().id, version: Version::new(1, 1, 0) }.into();
    CaptureSink::from_binding(&other_module).map(|_| ()).expect("1.2.0 satisfies ^1.1.0");
    other_module.module = ModuleRef { id: descriptor().id, version: Version::new(1, 3, 0) }.into();
    let error = refused_binding(&other_module);
    assert_eq!(error.kind, ModuleErrorKind::Rejected);
    assert_eq!(error.message, "HD-8: needs ezsdr.sink.capture ^1.3.0; registered: 1.2.0");

    // HD-8: the capture Sink has no profiles, so a binding must name none.
    let profiled = binding(temp.path(), false, Some(ProfileRef { name: "x3xx".to_owned(), version: Version::new(1, 0, 0) }));
    let error = refused_binding(&profiled);
    assert_eq!(error.kind, ModuleErrorKind::Rejected);
    assert!(error.message.starts_with("HD-8: the capture Sink has no profiles"), "{}", error.message);

    // HD-8: the selector must hold exactly the `dir` string.
    let mut not_a_string = binding(temp.path(), false, None);
    not_a_string.selector = BTreeMap::from([(ident("dir"), Value::from(1))]);
    let error = refused_binding(&not_a_string);
    assert_eq!(error.kind, ModuleErrorKind::Rejected);
    assert_eq!(error.message, "HD-8: selector must contain exactly the `dir` string");

    let mut zero = CaptureSink::from_binding(&binding(temp.path(), false, None)).expect("valid binding");
    assert!(zero.prepare(&fragment(sample_count(0)), env.context(vec![one.clone()])).is_err());

    let mut unknown = CaptureSink::from_binding(&binding(temp.path(), false, None)).expect("valid binding");
    assert!(unknown.prepare(&fragment(BTreeMap::from([(key("other.key"), Value::from(1))])), env.context(vec![one.clone()]),).is_err());

    let file_dir = temp.path().join("regular-file");
    fs::create_dir_all(temp.path()).expect("create temporary parent");
    fs::write(&file_dir, b"not a directory").expect("create regular file");
    let mut blocked_dir = CaptureSink::from_binding(&binding(&file_dir, false, None)).expect("binding path need not exist yet");
    assert!(blocked_dir.prepare(&fragment(BTreeMap::new()), env.context(vec![one])).is_err());
}

/// The bytes of ramp samples `from..to`, as `ramp_block` writes them: `(v, -v)` as f32 LE.
fn ramp_bytes(from: usize, to: usize) -> Vec<u8> {
    (from..to).flat_map(|i| [(i as f32).to_le_bytes(), (-(i as f32)).to_le_bytes()].concat()).collect()
}

#[test]
fn hd_10_the_hash_is_over_every_written_byte_once_in_order() {
    let mut rig = Rig::new("hash-once", BTreeMap::new());
    rig.env.actions.push(request(Value::from(3_000), None));
    let mut first = 0_i64;
    for len in [1_u32, 7, 1_999, 3, 1_024, 67] {
        assert_eq!(rig.push_ramp(first, len), PublishOutcome::Accepted);
        rig.step().expect("step succeeds");
        first += i64::from(len);
    }
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1);
    assert!(!artifacts[0].partial);
    let expected = ramp_bytes(0, 3_000);
    assert_eq!(artifacts[0].size_bytes, expected.len() as u64);
    assert_eq!(artifacts[0].hash, Some(ContentHash::of_bytes(&expected)), "no block hashed twice or skipped, and the cut block hashed only as far as it was written");
    let path = artifacts[0].uri.strip_prefix("file://").expect("file URI");
    assert_eq!(artifacts[0].hash, Some(ContentHash::of_bytes(&fs::read(path).unwrap())));

    let mut partial = Rig::new("hash-partial", sample_count(5_000));
    for (first, len) in [(0, 1_500_u32), (1_500, 2_500)] {
        partial.push_ramp(first, len);
        partial.step().expect("step succeeds");
    }
    let artifacts = partial.stop(StopMode::Abort);
    assert!(artifacts[0].partial);
    assert_eq!(artifacts[0].hash, Some(ContentHash::of_bytes(&ramp_bytes(0, 4_000))));
    assert_eq!(artifacts[0].size_bytes, 4_000 * 8);
}

#[test]
fn hd_10_capture_of_n_samples_across_jittered_blocks() {
    let mut rig = Rig::new("jittered", BTreeMap::new());
    let at = AbsoluteDeadline::new(TimePoint::new(rig.env.sample_clock, 123));
    rig.env.actions.push(request(Value::from(5_000), Some(at)));
    let lengths = [1_u32, 7, 1_999, 3, 1_024, 67, 3_000, 3_899];
    let mut first = 0_i64;
    for len in lengths {
        assert_eq!(rig.push_ramp(first, len), PublishOutcome::Accepted);
        assert!(rig.step().expect("step succeeds"));
        first += i64::from(len);
    }
    assert_eq!(first, 10_000);
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].id, ident("capture_1"));
    assert!(!artifacts[0].partial);
    assert_ramp(&artifacts[0], 123, 5_000);
    assert_eq!(artifacts[0].continuity.len(), 1);
    assert_eq!(artifacts[0].continuity[0].valid[0].len(), 1);
    assert_eq!(artifacts[0].continuity[0].valid[0][0].start.ticks_in(rig.env.sample_clock).unwrap(), 123);
    assert_eq!(artifacts[0].continuity[0].valid[0][0].len, 5_000);
}

/// Two clocks of one stream placed by estimate (TM-13d), as a Provider leaves them after a restart it did not count: X' (1 000 root ticks per sample, origin 5 970 000) ended at root
/// 6 000 000, so 30 samples long, and Y' (the same ratio) from 7 000 000. The root's own clocks are the Rig's.
fn estimated_pair(env: &Environment) -> (ClockDomainId, ClockDomainId) {
    let estimate = ezsdr_kernel::time::ClockEstimate { uncertainty_ticks: Some(1), drift_uncertainty_ppb: None };
    let stream = ResourceId::parse("dev/est").expect("stream id");
    let first = env.clocks.declare_sample_clock(stream.clone(), env.root, Rational::new(1_000, 1).expect("ratio")).expect("X' declaration");
    let x = env.clocks.register_estimated_sample_clock(&first, 5_970_000, estimate).expect("X' registration");
    env.clocks.end(x, TimePoint::new(env.root, 6_000_000)).expect("X' end");
    let second = env.clocks.declare_sample_clock(stream, env.root, Rational::new(1_000, 1).expect("ratio")).expect("Y' declaration");
    let y = env.clocks.register_estimated_sample_clock(&second, 7_000_000, estimate).expect("Y' registration");
    (x, y)
}

/// A gap as (start sample, length, lost, cause), its start read on `clock`.
fn gap_row(gap: &ezsdr_kernel::stream::Gap, clock: ClockDomainId) -> (i64, u64, Option<u64>, ezsdr_kernel::stream::GapCause) {
    (gap.start.ticks_in(clock).expect("the map's clock"), gap.len, gap.lost, gap.cause)
}

#[test]
fn hd_10_a_capture_across_an_uncounted_restart_has_two_maps() {
    let restart = BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED;
    let cause = ezsdr_kernel::stream::GapCause::OverflowRestart {};
    // (a) X' [0, 30), then Y' [0, 30) after a restart that counted nothing (`lost` absent).
    let mut rig = Rig::new("uncounted-restart", sample_count(60));
    let (x, y) = estimated_pair(&rig.env);
    let first = ramp_block(&mut rig.pool, x, 0, 0.0, 30, BlockFlags::NONE, None);
    rig.link.publish(first);
    rig.step().expect("X' block");
    let second = ramp_block(&mut rig.pool, y, 0, 30.0, 30, restart, None);
    rig.link.publish(second);
    rig.step().expect("Y' block");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1, "(a) one capture");
    let maps = &artifacts[0].continuity;
    assert_eq!(maps.len(), 2, "(a) two maps");
    assert_eq!((maps[0].domain, maps[0].first.ticks_in(x).unwrap(), maps[0].end.ticks_in(x).unwrap(), maps[0].gaps.len()), (x, 0, 30, 0), "(a) map 0 is X' [0, 30), no gap");
    assert_eq!((maps[1].domain, maps[1].first.ticks_in(y).unwrap(), maps[1].end.ticks_in(y).unwrap()), (y, 0, 30), "(a) map 1 is Y' [0, 30)");
    let rows: Vec<_> = maps[1].gaps.iter().map(|gap| gap_row(gap, y)).collect();
    assert_eq!(rows, vec![(0, 0, None, cause)], "(a) the restart is a gap of length 0, lost unknown");
    // (b) The link evicts the restart block while Y' [30, 60) arrives: both maps count the one drop (SC-30c) and nothing claims a `lost`.
    let mut rig = Rig::with_link("uncounted-restart-evicted", sample_count(60), BackPressure::DropOldest, 1);
    let (x, y) = estimated_pair(&rig.env);
    let first = ramp_block(&mut rig.pool, x, 0, 0.0, 30, BlockFlags::NONE, None);
    rig.link.publish(first);
    rig.step().expect("X' block");
    let restarted = ramp_block(&mut rig.pool, y, 0, 30.0, 30, restart, None);
    assert_eq!(rig.link.publish(restarted), PublishOutcome::Accepted, "(b) premise: the restart block is queued");
    let later = ramp_block(&mut rig.pool, y, 30, 60.0, 30, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(later), PublishOutcome::DroppedOldest, "(b) premise: it is evicted");
    rig.step().expect("Y' block");
    let artifacts = rig.stop(StopMode::Orderly);
    let maps = &artifacts[0].continuity;
    assert_eq!(maps.len(), 2, "(b) two maps");
    for (index, map) in maps.iter().enumerate() {
        assert!(map.gaps.iter().all(|gap| gap.lost.is_none()), "(b) map {index}: no gap states a count: {:?}", map.gaps);
        assert_eq!(map.gaps.iter().map(|gap| gap.link_dropped).sum::<u32>(), 1, "(b) map {index} counts the drop: {:?}", map.gaps);
    }
}

#[test]
fn hd_10_a_capture_at_between_spans_starts_at_the_new_origin() {
    let restart = BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED;
    let cause = ezsdr_kernel::stream::GapCause::OverflowRestart {};
    // `at` is root 6 500 000: after X' ended (6 000 000) and before Y' begins (7 000 000).
    for (case, first, lost, expect) in [("(a) the restart's first block", 0_i64, None, (0, 0, None)), ("(b) after a discarded block", 10, Some(10), (0, 10, Some(10)))] {
        let mut rig = Rig::new("capture-between-spans", BTreeMap::new());
        let (x, y) = estimated_pair(&rig.env);
        rig.env.actions.push(request(Value::from(30), Some(AbsoluteDeadline::new(TimePoint::new(rig.env.root, 6_500_000)))));
        let before = ramp_block(&mut rig.pool, x, 0, 0.0, 30, BlockFlags::NONE, None);
        rig.link.publish(before);
        rig.step().expect("X' block");
        let after = ramp_block(&mut rig.pool, y, first, 30.0, 30, restart, lost);
        rig.link.publish(after);
        rig.step().expect("Y' block");
        let artifacts = rig.stop(StopMode::Orderly);
        assert_eq!(artifacts.len(), 1, "{case}: one capture");
        let maps = &artifacts[0].continuity;
        assert_eq!(maps.len(), 1, "{case}: one map, none of X': {maps:?}");
        assert_eq!(maps[0].domain, y, "{case}: on Y'");
        assert_eq!((maps[0].first.ticks_in(y).unwrap(), maps[0].end.ticks_in(y).unwrap()), (0, first + 30), "{case}: from Y' sample 0");
        let rows: Vec<_> = maps[0].gaps.iter().map(|gap| gap_row(gap, y)).collect();
        assert_eq!(rows, vec![(expect.0, expect.1, expect.2, cause)], "{case}");
    }
}

#[test]
fn hd_10_a_capture_spans_a_gap_and_a_clock_change() {
    let mut rig = Rig::new("gap-clock", sample_count(12));
    let first = ramp_block(&mut rig.pool, rig.env.sample_clock, 0, 0.0, 4, BlockFlags::NONE, None);
    rig.link.publish(first);
    rig.step().expect("first block");
    let overflow = ramp_block(&mut rig.pool, rig.env.sample_clock, 54, 54.0, 4, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(50));
    rig.link.publish(overflow);
    rig.step().expect("overflow block");
    let changed = ramp_block(&mut rig.pool, rig.env.changed_clock, 0, 58.0, 4, BlockFlags::NONE, None);
    rig.link.publish(changed);
    rig.step().expect("new SampleClock block");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1);
    let maps = &artifacts[0].continuity;
    assert_eq!(maps.len(), 2);
    assert_eq!(maps[0].domain, rig.env.sample_clock);
    assert_eq!(maps[1].domain, rig.env.changed_clock);
    assert_eq!(maps[0].gaps.len(), 1);
    assert_eq!(maps[0].gaps[0].lost, Some(50));
    assert_eq!(maps[0].gaps[0].cause, ezsdr_kernel::stream::GapCause::OverflowRestart {});
}

#[test]
fn hd_10_session_requests_are_sequential() {
    let mut rig = Rig::new("sequential", BTreeMap::new());
    rig.env.actions.push(request(Value::from(100), Some(AbsoluteDeadline::new(TimePoint::new(rig.env.sample_clock, 100)))));
    rig.env.actions.push(request(Value::from(100), Some(AbsoluteDeadline::new(TimePoint::new(rig.env.sample_clock, 150)))));
    rig.push_ramp(0, 500);
    rig.step().expect("step succeeds");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["capture_1", "capture_2"]);
    assert_ramp(&artifacts[0], 100, 100);
    assert_ramp(&artifacts[1], 200, 100);
}

#[test]
fn hd_10_the_own_capture_comes_first() {
    let mut rig = Rig::new("own-first", sample_count(50));
    rig.env.actions.push(request(Value::from(20), Some(AbsoluteDeadline::new(TimePoint::new(rig.env.sample_clock, 0)))));
    rig.push_ramp(0, 100);
    rig.step().expect("step succeeds");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["rec", "capture_1"]);
    assert_ramp(&artifacts[0], 0, 50);
    assert_ramp(&artifacts[1], 50, 20);
}

#[test]
fn hd_10_no_capture_no_artifact() {
    let mut rig = Rig::new("no-capture", BTreeMap::new());
    rig.push_ramp(0, 1_000);
    rig.step().expect("step succeeds");
    assert!(rig.stop(StopMode::Orderly).is_empty());
}

#[test]
fn hd_10_the_carry_attributes_a_dropped_overflow() {
    let mut rig = Rig::with_link("drop-carry", sample_count(100), BackPressure::DropOldest, 1);
    rig.push_ramp(0, 10);
    rig.step().expect("start capture before link drop");
    let overflow = ramp_block(&mut rig.pool, rig.env.sample_clock, 10, 10.0, 10, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(50));
    assert_eq!(rig.link.publish(overflow), PublishOutcome::Accepted);
    let after_drop = ramp_block(&mut rig.pool, rig.env.sample_clock, 70, 70.0, 10, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(after_drop), PublishOutcome::DroppedOldest);
    rig.step().expect("carry reaches continuity builder");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1);
    let gaps = &artifacts[0].continuity[0].gaps;
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].cause, ezsdr_kernel::stream::GapCause::OverflowRestart {});
    assert_eq!(gaps[0].lost, Some(50));
    assert_eq!(gaps[0].link_dropped, 1);
}

#[test]
fn hd_10_a_carry_before_a_capture_is_discarded() {
    // HD-10: a carry reaches a capture that starts in its block only when a timed `at`
    // is earlier than that block's first sample; a capture at the block's first sample discards it, since the
    // drops it counts all precede the capture's start.
    let mut rig = Rig::with_link("carry-before-capture", BTreeMap::new(), BackPressure::DropOldest, 1);
    rig.env.actions.push(request(Value::from(4), Some(AbsoluteDeadline::new(TimePoint::new(rig.env.sample_clock, 58)))));
    let overflow = ramp_block(&mut rig.pool, rig.env.sample_clock, 54, 54.0, 4, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(50));
    assert_eq!(rig.link.publish(overflow), PublishOutcome::Accepted);
    // The block in which the capture starts evicts the one that carried the overflow.
    let starts = ramp_block(&mut rig.pool, rig.env.sample_clock, 58, 58.0, 4, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(starts), PublishOutcome::DroppedOldest);
    rig.step().expect("the capture starts and completes in the delivered block");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].id, ident("capture_1"));
    assert!(!artifacts[0].partial);
    assert_ramp(&artifacts[0], 58, 4);
    assert_eq!(artifacts[0].continuity.len(), 1, "one map: the carry's gap is not recorded");
    let map = &artifacts[0].continuity[0];
    assert_eq!(map.first.ticks_in(rig.env.sample_clock).unwrap(), 58);
    assert!(map.gaps.is_empty(), "the overflow precedes the capture: {:?}", map.gaps);
}

#[test]
fn hd_10_a_timed_capture_keeps_a_carry_from_a_flagless_block_inside_its_window() {
    // HD-10: `at` 54 precedes the block at 58; the dropped block [54,58) lies inside the window,
    // so the carry is kept whether or not the block carries GAP_BEFORE.
    let mut rig = Rig::with_link("carry-inside-window", BTreeMap::new(), BackPressure::DropOldest, 1);
    rig.env.actions.push(request(Value::from(4), Some(AbsoluteDeadline::new(TimePoint::new(rig.env.sample_clock, 54)))));
    let overflow = ramp_block(&mut rig.pool, rig.env.sample_clock, 54, 54.0, 4, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(50));
    assert_eq!(rig.link.publish(overflow), PublishOutcome::Accepted);
    let starts = ramp_block(&mut rig.pool, rig.env.sample_clock, 58, 58.0, 4, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(starts), PublishOutcome::DroppedOldest);
    rig.step().expect("the capture starts in the delivered block");
    let artifacts = rig.stop(StopMode::Orderly);
    let map = &artifacts[0].continuity[0];
    assert_eq!(map.gaps.len(), 1, "{:?}", map.gaps);
    assert_eq!((map.gaps[0].len, map.gaps[0].link_dropped), (0, 1));
    assert_eq!(map.gaps[0].cause, ezsdr_kernel::stream::GapCause::OverflowRestart {});
}

#[test]
fn hd_10_a_flagless_eviction_inside_a_timed_window_is_not_hidden_by_a_later_omitted_gap() {
    // Y[0:10] is evicted by a flagless Y[10:20]; the capture (at Y:0) starts in Y[10:20].
    let go = BlockFlags::GAP_BEFORE | BlockFlags::OMITTED;
    let mut rig = Rig::with_link("flagless-eviction", BTreeMap::new(), BackPressure::DropOldest, 1);
    let clock = rig.env.sample_clock;
    rig.env.actions.push(request(Value::from(20), Some(AbsoluteDeadline::new(TimePoint::new(clock, 0)))));
    let first = ramp_block(&mut rig.pool, clock, 0, 0.0, 10, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(first), PublishOutcome::Accepted);
    let second = ramp_block(&mut rig.pool, clock, 10, 10.0, 10, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(second), PublishOutcome::DroppedOldest);
    rig.step().expect("the capture starts in Y[10:20]");
    let third = ramp_block(&mut rig.pool, clock, 30, 30.0, 10, go, Some(10));
    assert_eq!(rig.link.publish(third), PublishOutcome::Accepted);
    rig.step().expect("Y[30:40]");
    let map = &rig.stop(StopMode::Orderly)[0].continuity[0];
    assert_eq!(map.gaps.iter().map(|gap| gap.link_dropped).sum::<u32>(), 1, "{:?}", map.gaps);
}

#[test]
fn hd_10_a_contract_change_does_not_consume_the_carry_of_a_capture_starting_in_the_same_block() {
    // Capture 1 (cf32, recording) ends at the sc16 block; capture 2 (timed, at Y:0) starts in
    // it. The block carries the eviction of Y[0:10]: capture 1 gets it as a trailing drop and
    // capture 2's leading gap counts it too, so neither reads Omitted.
    let go = BlockFlags::GAP_BEFORE | BlockFlags::OMITTED;
    let mut rig = Rig::with_link("contract-then-timed", sample_count(100), BackPressure::DropOldest, 1);
    let (x, y) = (rig.env.sample_clock, rig.env.changed_clock);
    let first = ramp_block(&mut rig.pool, x, 0, 0.0, 2, BlockFlags::NONE, None);
    rig.link.publish(first);
    rig.step().expect("X[0:2]");
    rig.env.actions.push(request(Value::from(10), Some(AbsoluteDeadline::new(TimePoint::new(y, 0)))));
    let sc16 = |rig: &mut Rig, first: i64, flags: BlockFlags, lost: Option<u64>| {
        let bytes = rig.pool.fill(10 * 4, |buf| buf.fill(0));
        let header = BlockHeader {
            first_sample_time: TimePoint::new(y, first),
            len: 10,
            channels: 1,
            direction: Direction::Rx,
            valid: ChannelMask::full(1),
            flags,
            lost,
            contract: DataContractId::parse("ezsdr.stream.sc16").unwrap(),
        };
        BlockRef::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, 4).unwrap())
    };
    let evicted = sc16(&mut rig, 0, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(evicted), PublishOutcome::Accepted);
    let gated = sc16(&mut rig, 20, go, Some(10));
    assert_eq!(rig.link.publish(gated), PublishOutcome::DroppedOldest);
    rig.step().expect("capture 2 starts in Y[20:30]");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 2);
    assert_eq!(artifacts[0].continuity[0].gaps[0].link_dropped, 1, "capture 1 keeps the trailing drop");
    let gaps = &artifacts[1].continuity[0].gaps;
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].link_dropped, 1);
    assert_eq!(gaps[0].cause, ezsdr_kernel::stream::GapCause::Stream {});
}

#[test]
fn hd_10_an_omitted_gap_is_recorded_with_its_cause() {
    let go = BlockFlags::GAP_BEFORE | BlockFlags::OMITTED;
    // A gap in the middle of a capture.
    let mut rig = Rig::new("omitted-middle", sample_count(20));
    let (a, b) = (ramp_block(&mut rig.pool, rig.env.sample_clock, 0, 0.0, 10, BlockFlags::NONE, None), ramp_block(&mut rig.pool, rig.env.sample_clock, 50, 50.0, 10, go, Some(40)));
    rig.link.publish(a);
    rig.link.publish(b);
    rig.step().expect("blocks");
    let artifacts = rig.stop(StopMode::Orderly);
    let map = &artifacts[0].continuity[0];
    assert_eq!(map.gaps.len(), 1);
    assert_eq!((map.gaps[0].start.ticks_in(rig.env.sample_clock).unwrap(), map.gaps[0].len, map.gaps[0].lost, map.gaps[0].link_dropped), (10, 40, Some(40), 0));
    assert_eq!(map.gaps[0].cause, ezsdr_kernel::stream::GapCause::Omitted {});

    // A leading gap, kept where the request names a start instant before the first sample.
    let mut rig = Rig::new("omitted-leading", BTreeMap::new());
    rig.env.actions.push(request(Value::from(10), Some(AbsoluteDeadline::new(TimePoint::new(rig.env.sample_clock, 30)))));
    let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 40, 40.0, 10, go, Some(40));
    rig.link.publish(block);
    rig.step().expect("one block");
    let map = &rig.stop(StopMode::Orderly)[0].continuity[0];
    assert_eq!(map.gaps.len(), 1);
    assert_eq!((map.gaps[0].start.ticks_in(rig.env.sample_clock).unwrap(), map.gaps[0].len, map.gaps[0].lost), (30, 10, Some(10)));
    assert_eq!(map.gaps[0].cause, ezsdr_kernel::stream::GapCause::Omitted {});
}

#[test]
fn hd_10_a_gap_beside_a_dropped_gated_block_is_stream_not_omitted() {
    let go = BlockFlags::GAP_BEFORE | BlockFlags::OMITTED;
    let mut rig = Rig::with_link("omitted-dropped", sample_count(8), BackPressure::DropOldest, 1);
    let clock = rig.env.sample_clock;
    let first = ramp_block(&mut rig.pool, clock, 0, 0.0, 4, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(first), PublishOutcome::Accepted);
    rig.step().expect("first");
    let gated = ramp_block(&mut rig.pool, clock, 10, 10.0, 4, go, Some(6));
    assert_eq!(rig.link.publish(gated), PublishOutcome::Accepted);
    let next = ramp_block(&mut rig.pool, clock, 14, 14.0, 4, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(next), PublishOutcome::DroppedOldest);
    rig.step().expect("second");
    let map = &rig.stop(StopMode::Orderly)[0].continuity[0];
    assert_eq!(map.gaps.len(), 1);
    assert_eq!((map.gaps[0].start.ticks_in(clock).unwrap(), map.gaps[0].len, map.gaps[0].lost, map.gaps[0].link_dropped), (4, 10, Some(6), 1));
    assert_eq!(map.gaps[0].cause, ezsdr_kernel::stream::GapCause::Stream {});
}

#[test]
fn hd_10_a_drop_at_a_clock_replacement_is_charged_to_both_maps_and_never_omitted() {
    // HD-10: the carry stays with the outgoing map (SC-30c) and the incoming map's gap before
    // its first block counts it too, whether or not that block has a gap before it.
    let go = BlockFlags::GAP_BEFORE | BlockFlags::OMITTED;
    let mut rig = Rig::with_link("rollover-carry", sample_count(100), BackPressure::DropOldest, 1);
    let (x, y) = (rig.env.sample_clock, rig.env.changed_clock);
    let first = ramp_block(&mut rig.pool, x, 0, 0.0, 10, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(first), PublishOutcome::Accepted);
    rig.step().expect("X[0:10]");
    let evicted = ramp_block(&mut rig.pool, y, 0, 0.0, 10, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(evicted), PublishOutcome::Accepted);
    let gated = ramp_block(&mut rig.pool, y, 20, 20.0, 10, go, Some(10));
    assert_eq!(rig.link.publish(gated), PublishOutcome::DroppedOldest);
    rig.step().expect("Y[20:30] carries the eviction");
    let maps = rig.stop(StopMode::Orderly).remove(0).continuity;
    assert_eq!(maps.len(), 2);
    assert_eq!((maps[0].gaps.len(), maps[0].gaps[0].link_dropped), (1, 1), "the outgoing map keeps the carry");
    assert_eq!(maps[1].gaps.len(), 1);
    assert_eq!(maps[1].gaps[0].link_dropped, 1, "the incoming map counts it too");
    assert_ne!(maps[1].gaps[0].cause, ezsdr_kernel::stream::GapCause::Omitted {});
    assert_eq!(maps[1].gaps[0].cause, ezsdr_kernel::stream::GapCause::Stream {});
}

#[test]
fn hd_10_a_rollover_onto_a_flagless_block_charges_the_carry_to_both_maps() {
    // A clock replacement (X to Y) and a channel-count change (1 to 2 channels on X): the carry
    // rides on a block with no GAP_BEFORE; both maps count it, the incoming one as a zero-extent gap.
    for channels_change in [false, true] {
        let mut rig = Rig::with_link("rollover-flagless", sample_count(100), BackPressure::DropOldest, 1);
        let (x, y) = (rig.env.sample_clock, rig.env.changed_clock);
        let first = ramp_block(&mut rig.pool, x, 0, 0.0, 10, BlockFlags::NONE, None);
        rig.link.publish(first);
        rig.step().expect("X[0:10]");
        let (evicted, last) = if channels_change {
            (channel_block(&mut rig.pool, x, 10, 10, 2, ChannelMask::full(2), BlockFlags::NONE), channel_block(&mut rig.pool, x, 20, 10, 2, ChannelMask::full(2), BlockFlags::NONE))
        } else {
            (ramp_block(&mut rig.pool, y, 0, 0.0, 10, BlockFlags::NONE, None), ramp_block(&mut rig.pool, y, 10, 10.0, 10, BlockFlags::NONE, None))
        };
        assert_eq!(rig.link.publish(evicted), PublishOutcome::Accepted);
        assert_eq!(rig.link.publish(last), PublishOutcome::DroppedOldest);
        rig.step().expect("the second block carries the eviction");
        let maps = rig.stop(StopMode::Orderly).remove(0).continuity;
        assert_eq!(maps.len(), 2, "channels_change {channels_change}");
        assert_eq!(maps[0].gaps.iter().map(|gap| gap.link_dropped).sum::<u32>(), 1, "the outgoing map keeps the carry");
        assert_eq!(maps[1].gaps.len(), 1, "channels_change {channels_change}");
        assert_eq!((maps[1].gaps[0].len, maps[1].gaps[0].link_dropped), (0, 1));
        assert_eq!(maps[1].gaps[0].cause, ezsdr_kernel::stream::GapCause::LinkDrop {});
    }
}

#[test]
fn hd_10_a_timed_capture_keeps_a_carry_that_can_lie_inside_its_window() {
    // HD-10: the carry of the block a capture starts in is kept when `at` precedes the
    // block's first sample; that gap records the drop and is not Omitted.
    let go = BlockFlags::GAP_BEFORE | BlockFlags::OMITTED;
    let mut rig = Rig::with_link("timed-carry", BTreeMap::new(), BackPressure::DropOldest, 1);
    let clock = rig.env.sample_clock;
    rig.env.actions.push(request(Value::from(10), Some(AbsoluteDeadline::new(TimePoint::new(clock, 0)))));
    let evicted = ramp_block(&mut rig.pool, clock, 0, 0.0, 10, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(evicted), PublishOutcome::Accepted);
    let gated = ramp_block(&mut rig.pool, clock, 20, 20.0, 10, go, Some(10));
    assert_eq!(rig.link.publish(gated), PublishOutcome::DroppedOldest);
    rig.step().expect("the capture starts in Y[20:30]");
    let map = &rig.stop(StopMode::Orderly)[0].continuity[0];
    assert_eq!(map.gaps.len(), 1);
    assert_eq!(map.gaps[0].link_dropped, 1);
    assert_eq!(map.gaps[0].cause, ezsdr_kernel::stream::GapCause::Stream {});
}

#[test]
fn hd_10_a_start_instant_a_fraction_of_a_tick_before_the_block_keeps_the_carry() {
    // HD-10: the carry is kept when `at` itself precedes the block's first sample, though its
    // conversion rounded up to that sample (an Inexact conversion from another clock).
    let go = BlockFlags::GAP_BEFORE | BlockFlags::OMITTED;
    let mut rig = Rig::with_link("timed-carry-inexact", BTreeMap::new(), BackPressure::DropOldest, 1);
    let (x, y, root) = (rig.env.sample_clock, rig.env.changed_clock, rig.env.root);
    // Y tick 20 is root 58_000 + 20 * 2_000; the request is one root tick earlier.
    rig.env.actions.push(request(Value::from(10), Some(AbsoluteDeadline::new(TimePoint::new(root, 97_999)))));
    let evicted = ramp_block(&mut rig.pool, x, 0, 0.0, 10, BlockFlags::NONE, None);
    assert_eq!(rig.link.publish(evicted), PublishOutcome::Accepted);
    let gated = ramp_block(&mut rig.pool, y, 20, 20.0, 10, go, Some(10));
    assert_eq!(rig.link.publish(gated), PublishOutcome::DroppedOldest);
    rig.step().expect("the capture starts in Y[20:30]");
    let maps = rig.stop(StopMode::Orderly).remove(0).continuity;
    let gaps = &maps.last().expect("a map").gaps;
    assert_eq!(gaps.iter().map(|gap| gap.link_dropped).sum::<u32>(), 1, "the drop is counted");
    assert!(gaps.iter().all(|gap| gap.cause != ezsdr_kernel::stream::GapCause::Omitted {}), "never Omitted");
}

#[test]
fn hd_10_a_capture_keeps_of_a_leading_gap_only_what_follows_its_start() {
    // SC-13: a first block's GAP_BEFORE counts back from its first sample; a capture
    // keeps of it only the samples at or after its own start instant.
    let gap = |rig: &mut Rig| {
        let flags = BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED;
        ramp_block(&mut rig.pool, rig.env.sample_clock, 40, 40.0, 10, flags, Some(40))
    };
    let mut rig = Rig::new("leading-gap-at", BTreeMap::new());
    let at = AbsoluteDeadline::new(TimePoint::new(rig.env.sample_clock, 30));
    rig.env.actions.push(request(Value::from(10), Some(at)));
    let block = gap(&mut rig);
    rig.link.publish(block);
    rig.step().expect("one block");
    let artifacts = rig.stop(StopMode::Orderly);
    let map = &artifacts[0].continuity[0];
    assert_eq!(map.first.ticks_in(rig.env.sample_clock).unwrap(), 30);
    assert_eq!(map.gaps.len(), 1);
    assert_eq!((map.gaps[0].start.ticks_in(rig.env.sample_clock).unwrap(), map.gaps[0].len, map.gaps[0].lost), (30, 10, Some(10)));
    assert_eq!(map.gaps[0].cause, ezsdr_kernel::stream::GapCause::OverflowRestart {});

    // With no start instant the capture begins at its first delivered sample.
    let mut rig = Rig::new("leading-gap-own", sample_count(10));
    let block = gap(&mut rig);
    rig.link.publish(block);
    rig.step().expect("one block");
    let artifacts = rig.stop(StopMode::Orderly);
    let map = &artifacts[0].continuity[0];
    assert_eq!((map.first.ticks_in(rig.env.sample_clock).unwrap(), map.gaps.len()), (40, 0));

    // A start instant at the block's first sample keeps none of the gap either.
    let mut rig = Rig::new("leading-gap-at-start", BTreeMap::new());
    let at = AbsoluteDeadline::new(TimePoint::new(rig.env.sample_clock, 40));
    rig.env.actions.push(request(Value::from(10), Some(at)));
    let block = gap(&mut rig);
    rig.link.publish(block);
    rig.step().expect("one block");
    let map = &rig.stop(StopMode::Orderly)[0].continuity[0];
    assert_eq!((map.first.ticks_in(rig.env.sample_clock).unwrap(), map.gaps.len()), (40, 0));
    let at = AbsoluteDeadline::new(TimePoint::new(rig.env.sample_clock, 30));

    // An unknown `lost` is clipped the same way: kept as a zero-extent gap at a block
    // after the start instant, cleared with no start instant.
    let unknown = |rig: &mut Rig| {
        let flags = BlockFlags::GAP_BEFORE;
        ramp_block(&mut rig.pool, rig.env.sample_clock, 40, 40.0, 10, flags, None)
    };
    let mut rig = Rig::new("leading-gap-unknown-at", BTreeMap::new());
    rig.env.actions.push(request(Value::from(10), Some(at)));
    let block = unknown(&mut rig);
    rig.link.publish(block);
    rig.step().expect("one block");
    let map = &rig.stop(StopMode::Orderly)[0].continuity[0];
    assert_eq!((map.first.ticks_in(rig.env.sample_clock).unwrap(), map.gaps.len(), map.gaps[0].len, map.gaps[0].lost), (40, 1, 0, None));
    let mut rig = Rig::new("leading-gap-unknown-own", sample_count(10));
    let block = unknown(&mut rig);
    rig.link.publish(block);
    rig.step().expect("one block");
    let map = &rig.stop(StopMode::Orderly)[0].continuity[0];
    assert_eq!((map.first.ticks_in(rig.env.sample_clock).unwrap(), map.gaps.len()), (40, 0));
}

#[test]
fn hd_11_an_unexpected_action_is_rejected() {
    let mut rig = Rig::new("unexpected-action", BTreeMap::new());
    rig.env.actions.push(tx_burst());
    assert!(rig.step().expect("unexpected Action is an event"));
    let events = rig.env.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].source, source());
    assert_eq!(events[0].kind.as_str(), REQUEST_REJECTED);
    assert_eq!(events[0].payload["kind"], "tx_burst");
    assert!(events[0].payload["reason"].as_str().unwrap().starts_with("HD-14"));
    rig.env.actions.push(Action::Command {
        target: Target::Output { output: ident("rec") },
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: ident("start_rx"),
        params: BTreeMap::new(),
        at: None,
    });
    assert!(rig.step().expect("unexpected Command is an event"));
    let events = rig.env.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    assert_eq!(events[0].payload["kind"], "command");
    // The verb is the Sink Vocabulary's: another namespace's `capture` records nothing.
    rig.env.actions.push(Action::Command {
        target: Target::Output { output: ident("rec") },
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: ident("capture"),
        params: BTreeMap::from([(ezsdr_kernel::spec::Key::parse("sink.capture_samples").unwrap(), Value::from(4))]),
        at: None,
    });
    assert!(rig.step().expect("another namespace's capture is an event"));
    let events = rig.env.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    assert_eq!((events[0].kind.as_str(), &events[0].payload["kind"]), (REQUEST_REJECTED, &serde_json::json!("command")));
}

#[test]
fn hd_14_a_bad_capture_value_is_an_event_not_a_failure() {
    let mut rig = Rig::new("bad-capture-values", BTreeMap::new());
    rig.env.actions.push(request(Value::from(0), None));
    rig.env.actions.push(request(Value::num(5.0).unwrap(), None));
    assert!(rig.step().expect("bad values are rejected events"));
    rig.env.actions.push(request(Value::from(5), Some(AbsoluteDeadline::new(TimePoint::new(rig.env.unrelated_root, 0)))));
    rig.env.actions.push(request(Value::from(10), None));
    rig.push_ramp(0, 10);
    assert!(rig.step().expect("unrelated time is rejected and valid request runs"));
    // Phase 6, VD-1: the served request is announced too (HD-16); the three refusals remain.
    let events: Vec<_> =
        rig.env.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() != CAPTURE_WRITTEN).collect();
    assert_eq!(events.len(), 3);
    assert!(events.iter().all(|event| event.kind.as_str() == REQUEST_REJECTED));
    assert!(events.iter().all(|event| { event.payload["kind"] == "command" && event.payload["reason"].as_str().unwrap().starts_with("HD-14") }));
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].id, ident("capture_4"));
    assert_ramp(&artifacts[0], 0, 10);
}

#[test]
fn hd_14_a_parameter_the_capture_verb_does_not_have_is_refused() {
    // HD-6: accepted means it takes effect, so a parameter the Sink would ignore refuses the request; so does a flag that is no Bool.
    let mut rig = Rig::new("parameters", BTreeMap::new());
    let n = (CAPTURE_SAMPLES, Value::from(4));
    rig.env.actions.push(capture_command("rec", [n.clone(), ("sink.nonsense", Value::from(3))], None));
    rig.env.actions.push(capture_command("rec", [n.clone(), (CAPTURE_IN_MEMORY, Value::from(1))], None));
    rig.env.actions.push(capture_command("rec", [], None));
    rig.env.actions.push(capture_command("rec", [n, (CAPTURE_IN_MEMORY, Value::Scalar(ezsdr_kernel::spec::Scalar::Bool(false)))], None));
    assert!(rig.step().expect("a refusal is an event"));
    let reasons: Vec<_> =
        rig.env.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0)).iter().map(|event| event.payload["reason"].as_str().unwrap().to_owned()).collect();
    assert_eq!(
        reasons,
        ["HD-14: sink.capture takes no parameter sink.nonsense", "HD-14: sink.in_memory must be a Bool", "HD-14: a capture takes 1 sample or more (sink.capture_samples, a positive Int)"]
    );
    rig.feed(0, 4, 4);
    let outcome = rig.sink.stop(StopMode::Orderly);
    assert_eq!(outcome.artifacts.len(), 1, "the flag that is false asks for a file: {:?}", outcome.artifacts);
}

#[test]
fn hd_14_a_requests_refusal_is_an_answer() {
    // #128 E3a: a refusal of a request is `emit_answer` under the request's own id, not an ordinary control event the Run's event bound could cut.
    let mut rig = Rig::new("refusal-is-an-answer", BTreeMap::new());
    rig.env.actions.push(request(Value::from(0), None));
    rig.step().expect("a bad value is a rejected event");
    assert_eq!(*rig.env.routes.lock().unwrap(), [(REQUEST_REJECTED.to_owned(), Some(ActionId(1)))]);
}

#[test]
fn hd_16_a_capture_written_for_an_action_is_an_answer_and_the_outputs_own_is_not() {
    // #128 E3b: the capture queued at prepare names no Action (control); a requested capture answers its Action.
    let mut rig = Rig::new("written-is-an-answer", sample_count(8));
    rig.env.actions.push(request(Value::from(4), None));
    rig.push_ramp(0, 12);
    rig.step().expect("both captures are written");
    assert_eq!(*rig.env.routes.lock().unwrap(), [(CAPTURE_WRITTEN.to_owned(), None), (CAPTURE_WRITTEN.to_owned(), Some(ActionId(1)))]);
}

#[test]
fn hd_13_partial_on_abort_and_on_an_unfinished_capture() {
    let mut aborted = Rig::new("partial-abort", sample_count(5_000));
    aborted.push_ramp(0, 4_000);
    aborted.env.actions.push(request(Value::from(100), None));
    aborted.step().expect("partial samples");
    let artifacts = aborted.stop(StopMode::Abort);
    assert_eq!(artifacts.len(), 1);
    assert!(artifacts[0].partial);
    assert_eq!(artifacts[0].size_bytes, 4_000 * 8);

    let mut orderly = Rig::new("partial-orderly", sample_count(5_000));
    orderly.push_ramp(0, 4_000);
    orderly.step().expect("partial samples");
    let artifacts = orderly.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1);
    assert!(artifacts[0].partial);
    assert_eq!(artifacts[0].size_bytes, 4_000 * 8);
}

#[test]
fn hd_13_a_request_the_run_ends_before_is_answered() {
    for mode in [StopMode::Abort, StopMode::Orderly] {
        let mut rig = Rig::new("unstarted", sample_count(5_000));
        rig.push_ramp(0, 4_000);
        for _ in 0..2 {
            rig.env.actions.push(request(Value::from(100), None));
        }
        rig.step().expect("the own capture records");
        assert_eq!(rig.stop(mode).len(), 1, "the own capture alone");
        let (_, rejected) = rig.announced();
        assert_eq!(
            rejected.iter().map(|r| (&r["action"], &r["reason"])).collect::<Vec<_>>(),
            [(&json!(1), &json!("HD-13: the Run ended before the capture began")), (&json!(2), &json!("HD-13: the Run ended before the capture began"))],
            "{mode:?}"
        );
    }
}

#[test]
fn hd_13_stop_preserves_trailing_drop_carry() {
    for mode in [StopMode::Abort, StopMode::Orderly] {
        let mut rig = Rig::with_link("trailing-carry", sample_count(100), BackPressure::DropOldest, 1);
        rig.push_ramp(0, 2);
        rig.step().expect("begin capture");
        let overflow = ramp_block(&mut rig.pool, rig.env.sample_clock, 52, 52.0, 2, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(50));
        assert_eq!(rig.link.publish(overflow), PublishOutcome::Accepted);
        assert_eq!(rig.push_ramp(54, 2), PublishOutcome::DroppedOldest);
        let artifacts = rig.stop(mode);
        assert_eq!(artifacts.len(), 1);
        assert!(artifacts[0].partial);
        assert_eq!(artifacts[0].size_bytes, 16);
        let map = &artifacts[0].continuity[0];
        assert_eq!(map.end.ticks_in(rig.env.sample_clock).unwrap(), 2);
        assert_eq!(map.gaps.len(), 1);
        assert_eq!(map.gaps[0].start.ticks_in(rig.env.sample_clock).unwrap(), 2);
        assert_eq!(map.gaps[0].len, 0);
        assert_eq!(map.gaps[0].lost, Some(50));
        assert_eq!(map.gaps[0].link_dropped, 1);
        assert_eq!(map.gaps[0].cause, ezsdr_kernel::stream::GapCause::OverflowRestart {});
        assert_eq!(rig.link.take_drop_carry().blocks, 0);
        assert_eq!(
            meta_of(&artifacts[0]).unwrap()["global"]["ezsdr:gaps"],
            json!([
                {"sample_start": 2, "global_index": 2, "len": 0, "lost": 50,
                 "cause": {"kind": "overflow_restart"}, "link_dropped": 1}
            ])
        );
    }
}

#[test]
fn hd_11_targeted_stop_keeps_carry_on_the_finished_capture() {
    let mut rig = Rig::with_link("stop-carry", sample_count(100), BackPressure::DropOldest, 1);
    rig.push_ramp(0, 2);
    rig.step().expect("begin capture");
    let overflow = ramp_block(&mut rig.pool, rig.env.sample_clock, 52, 52.0, 2, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(50));
    rig.link.publish(overflow);
    assert_eq!(rig.push_ramp(54, 2), PublishOutcome::DroppedOldest);
    rig.env.actions.push(Action::Stop { target: own() });
    rig.env.actions.push(request(Value::from(2), None));
    rig.step().expect("Stop then a new capture request");
    // The block queued before the Stop lost its carry to it and is discarded; C records the next one.
    rig.push_ramp(56, 2);
    rig.step().expect("C records");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 2);
    assert!(artifacts[0].partial);
    assert_eq!(artifacts[0].continuity[0].gaps.len(), 1);
    assert_eq!(artifacts[0].continuity[0].gaps[0].lost, Some(50));
    assert_eq!(artifacts[0].continuity[0].gaps[0].link_dropped, 1);
    assert!(!artifacts[1].partial);
    assert!(artifacts[1].continuity[0].gaps.is_empty());
    assert_ramp(&artifacts[1], 56, 2);
    assert_eq!(rig.link.take_drop_carry().blocks, 0);
}

#[test]
fn hd_11_stop_for_another_target_is_rejected() {
    let mut rig = Rig::new("stop-other-target", sample_count(8));
    rig.push_ramp(0, 4);
    rig.step().expect("start partial capture");
    rig.env.actions.push(Action::Stop { target: Some(Target::Resource { resource: ident("radio"), path: String::new() }) });
    rig.env.actions.push(Action::Stop { target: Some(Target::Output { output: ident("other") }) });
    assert!(rig.step().expect("wrong-target Stop is rejected as an event"));
    let events = rig.env.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    assert_eq!(events.len(), 2, "a resource's Stop and another output's Stop");
    for event in &events {
        assert_eq!(event.kind.as_str(), REQUEST_REJECTED);
        assert_eq!(event.payload["kind"], "stop");
        assert!(event.payload["reason"].as_str().unwrap().starts_with("HD-14"));
    }

    rig.push_ramp(4, 4);
    rig.step().expect("capture continues after unrelated Stop");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1);
    assert!(!artifacts[0].partial);
    assert_eq!(artifacts[0].size_bytes, 8 * 8);
    assert_ramp(&artifacts[0], 0, 8);
}

#[test]
fn hd_11_stop_for_own_target_finishes_the_capture() {
    let mut rig = Rig::new("stop-own-target", sample_count(8));
    rig.push_ramp(0, 4);
    rig.step().expect("start partial capture");
    rig.env.actions.push(Action::Stop { target: own() });
    assert!(rig.step().expect("own Stop finishes the capture"));
    // Phase 6, VD-1: the only event is the partial capture's announcement (HD-16).
    let events = rig.env.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    assert_eq!(events.iter().map(|event| event.kind.as_str()).collect::<Vec<_>>(), [CAPTURE_WRITTEN]);

    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1);
    assert!(artifacts[0].partial);
    assert_eq!(artifacts[0].size_bytes, 4 * 8);
    assert_ramp(&artifacts[0], 0, 4);
}

#[test]
fn hd_11_a_stop_discards_unstarted_requests_and_later_ones_are_served() {
    let mut rig = Rig::new("stop-discards-queue", sample_count(8));
    rig.push_ramp(0, 4);
    rig.step().expect("start the own capture");
    rig.env.actions.push(request(Value::from(3), None));
    rig.env.actions.push(Action::Stop { target: own() });
    rig.step().expect("the Stop finishes the own capture");
    rig.env.actions.push(request(Value::from(2), None));
    rig.push_ramp(4, 6);
    rig.step().expect("a request after the Stop is served");

    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["rec", "capture_3"]);
    assert!(artifacts[0].partial);
    assert_ramp(&artifacts[0], 0, 4);
    assert!(!artifacts[1].partial);
    assert_ramp(&artifacts[1], 4, 2);
}

#[test]
fn hd_10_unknown_contract_is_rejected() {
    let mut rig = Rig::new("unknown-contract", sample_count(4));
    let header = BlockHeader {
        first_sample_time: TimePoint::new(rig.env.sample_clock, 0),
        len: 1,
        channels: 1,
        direction: Direction::Rx,
        valid: ChannelMask::full(1),
        flags: BlockFlags::NONE,
        lost: None,
        contract: DataContractId::parse("test.unknown").expect("test contract"),
    };
    let bytes: Arc<[u8]> = vec![0; 8].into();
    rig.link.publish(BlockRef::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, 8).expect("host block")));
    let error = rig.step().expect_err("unknown contract is a Module defect");
    assert!(error.message.starts_with("HD-10: contract test.unknown"));
}

#[test]
fn hd_10_a_pdu_block_is_refused_by_the_capture_sink() {
    // A PDU is not a sample stream: the Sink's contract gate refuses it before any continuity is built (SC-34).
    let mut rig = Rig::new("pdu-contract", sample_count(4));
    let header = BlockHeader {
        first_sample_time: TimePoint::new(rig.env.sample_clock, 0),
        len: 2,
        channels: 1,
        direction: Direction::Rx,
        valid: ChannelMask::full(1),
        flags: BlockFlags::NONE,
        lost: None,
        contract: DataContractId::parse("ezsdr.pdu.bytes").expect("the PDU contract"),
    };
    let bytes: Arc<[u8]> = vec![1, 2].into();
    rig.link.publish(BlockRef::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, 1).expect("a PDU block")));
    let error = rig.step().expect_err("a PDU block is a Module defect for the capture Sink");
    assert!(error.message.starts_with("HD-10: contract ezsdr.pdu.bytes"), "{}", error.message);
}

/// A block of `channels` channels whose sample `i` of channel `c` is `(first + i, c)`,
/// with the valid mask and flags given (HD-15's per-channel cases).
fn channel_block(pool: &mut HostPool, domain: ClockDomainId, first: i64, len: u32, channels: u16, valid: ChannelMask, flags: BlockFlags) -> BlockRef {
    let len_usize = len as usize;
    let bytes = pool.fill(len_usize * channels as usize * ezsdr_hostmem::CF32_BYTES, |buf| {
        for c in 0..channels as usize {
            for index in 0..len_usize {
                write_cf32(buf, len_usize, c, index, (first + index as i64) as f32, c as f32);
            }
        }
    });
    let header = BlockHeader {
        first_sample_time: TimePoint::new(domain, first),
        len,
        channels,
        direction: Direction::Rx,
        valid,
        flags,
        lost: None,
        contract: DataContractId::parse("ezsdr.stream.cf32").expect("cf32 contract"),
    };
    BlockRef::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, ezsdr_hostmem::CF32_BYTES as u32).expect("well-formed CF32 block"))
}

fn meta_of(artifact: &ArtifactRef) -> Option<serde_json::Value> {
    let data = artifact.uri.strip_prefix("file://").expect("file URI");
    let meta = Path::new(data).with_extension("sigmf-meta");
    fs::read_to_string(meta).ok().map(|text| serde_json::from_str(&text).expect("the metadata is JSON"))
}

#[test]
fn hd_15_a_capture_is_a_sigmf_recording() {
    let mut rig = Rig::new("sigmf-recording", sample_count(300));
    let before = ramp_block(&mut rig.pool, rig.env.sample_clock, 100, 100.0, 100, BlockFlags::NONE, None);
    rig.link.publish(before);
    let after = ramp_block(&mut rig.pool, rig.env.sample_clock, 250, 250.0, 200, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(50));
    rig.link.publish(after);
    rig.step().expect("both blocks");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1);
    let artifact = &artifacts[0];
    assert!(!artifact.partial);
    assert!(artifact.uri.ends_with("_rec.sigmf-data"), "{}", artifact.uri);
    // The Dataset is HD-10's bytes: the delivered samples, the gap not filled.
    let samples = artifact_samples(artifact);
    assert_eq!(samples.len(), 300);
    assert_eq!((samples[0], samples[99], samples[100], samples[299]), (100.0, 199.0, 250.0, 449.0));
    assert_eq!(
        meta_of(artifact).expect("a one-map capture has metadata"),
        json!({
            "global": {
                "core:datatype": "cf32_le",
                "core:version": "1.2.6",
                "core:num_channels": 1,
                "core:sample_rate": 1_000_000.0,
                "core:recorder": "ezsdr.sink.capture 1.2.0",
                "core:extensions": [{ "name": "ezsdr", "version": "1.0.0", "optional": true }],
                "ezsdr:sample_rate": { "num": 1_000_000, "den": 1 },
                "ezsdr:partial": false,
                "ezsdr:gaps": [{
                    "sample_start": 100, "global_index": 200, "len": 50, "lost": 50,
                    "cause": { "kind": "overflow_restart" }, "link_dropped": 0
                }],
                "ezsdr:valid": [[
                    { "sample_start": 0, "sample_count": 100 },
                    { "sample_start": 100, "sample_count": 200 }
                ]]
            },
            "captures": [
                { "core:sample_start": 0, "core:global_index": 100 },
                { "core:sample_start": 100, "core:global_index": 250 }
            ],
            "annotations": []
        })
    );
}

#[test]
fn hd_15_channel_validity() {
    let mut rig = Rig::new("sigmf-channels", sample_count(40));
    let full = ChannelMask::full(2);
    let only_first = ChannelMask::from_bits(0b01);
    let domain = rig.env.sample_clock;
    for (first, valid, flags) in [(0, full, BlockFlags::NONE), (10, only_first, BlockFlags::NONE), (20, full, BlockFlags::NONE), (30, only_first, BlockFlags::NONE)] {
        let block = channel_block(&mut rig.pool, domain, first, 10, 2, valid, flags);
        rig.link.publish(block);
    }
    rig.step().expect("four blocks");
    let artifacts = rig.stop(StopMode::Orderly);
    let meta = meta_of(&artifacts[0]).expect("metadata");
    assert_eq!(meta["global"]["core:num_channels"], 2);
    assert_eq!(
        meta["global"]["ezsdr:valid"],
        json!([
            [{ "sample_start": 0, "sample_count": 40 }],
            [{ "sample_start": 0, "sample_count": 10 }, { "sample_start": 20, "sample_count": 10 }]
        ])
    );
    // SC-31d: one annotation per break; SC-31c: a channel still invalid at the end has
    // a break running to the end.
    assert_eq!(
        meta["annotations"],
        json!([
            { "core:sample_start": 10, "core:sample_count": 10, "core:label": "invalid channel",
              "ezsdr:channel": 1 },
            { "core:sample_start": 30, "core:sample_count": 10, "core:label": "invalid channel",
              "ezsdr:channel": 1 }
        ])
    );
    assert_eq!(meta["captures"], json!([{ "core:sample_start": 0, "core:global_index": 0 }]));
}

#[test]
fn hd_15_a_capture_across_a_clock_change_has_no_metadata() {
    let mut rig = Rig::new("sigmf-clock-change", sample_count(8));
    let first = ramp_block(&mut rig.pool, rig.env.sample_clock, 0, 0.0, 4, BlockFlags::NONE, None);
    rig.link.publish(first);
    let changed = ramp_block(&mut rig.pool, rig.env.changed_clock, 0, 4.0, 4, BlockFlags::NONE, None);
    rig.link.publish(changed);
    rig.step().expect("two clocks");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts[0].continuity.len(), 2);
    assert!(artifacts[0].uri.ends_with(".sigmf-data"));
    assert!(Path::new(artifacts[0].uri.strip_prefix("file://").unwrap()).exists());
    assert_eq!(meta_of(&artifacts[0]), None, "one Recording has one sample rate");

    // The other way to two maps: a channel-count change (SC-30a).
    let mut rig = Rig::new("sigmf-channels-change", sample_count(8));
    let one = channel_block(&mut rig.pool, rig.env.sample_clock, 0, 4, 1, ChannelMask::full(1), BlockFlags::NONE);
    rig.link.publish(one);
    let two = channel_block(&mut rig.pool, rig.env.sample_clock, 4, 4, 2, ChannelMask::full(2), BlockFlags::NONE);
    rig.link.publish(two);
    rig.step().expect("two channel counts");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts[0].continuity.len(), 2);
    assert_eq!(meta_of(&artifacts[0]), None, "one Recording has one channel count");
}

#[test]
fn hd_15_the_datatype_follows_the_contract() {
    let clock = ClockDomainId::local(9);
    let header = BlockHeader {
        first_sample_time: TimePoint::new(clock, 0),
        len: 4,
        channels: 1,
        direction: Direction::Rx,
        valid: ChannelMask::full(1),
        flags: BlockFlags::NONE,
        lost: None,
        contract: DataContractId::parse("ezsdr.stream.cf32").expect("cf32 contract"),
    };
    let mut builder = ezsdr_kernel::stream::ContinuityBuilder::new(clock, 1, false);
    builder.push(&header, DropCarry::default()).expect("one block");
    let map = builder.finish(DropCarry::default());
    let rate = Rational::new(3, 2).expect("rate");
    let datatype = |contract: &str| sigmf_meta(&map, rate, &DataContractId::parse(contract).expect("contract id"), false).map(|meta| meta["global"]["core:datatype"].clone());
    assert_eq!(datatype("ezsdr.stream.cf32"), Ok(json!("cf32_le")));
    assert_eq!(datatype("ezsdr.stream.sc16"), Ok(json!("ci16_le")));
    assert!(datatype("ezsdr.stream.cs8").unwrap_err().starts_with("HD-15"));
    let meta = sigmf_meta(&map, rate, &DataContractId::parse("ezsdr.stream.sc16").unwrap(), false).unwrap();
    assert_eq!(meta["global"]["core:sample_rate"], json!(1.5));
    assert_eq!(meta["global"]["ezsdr:sample_rate"], json!({ "num": 3, "den": 2 }));
}

/// A one-channel map built from the headers given, then finished with `trailing`.
fn map_of(headers: &[(i64, u32, BlockFlags, Option<u64>, DropCarry)], trailing: DropCarry) -> ezsdr_kernel::stream::ContinuityMap {
    let clock = ClockDomainId::local(9);
    let mut builder = ezsdr_kernel::stream::ContinuityBuilder::new(clock, 1, false);
    for (first, len, flags, lost, carry) in headers {
        let header = BlockHeader {
            first_sample_time: TimePoint::new(clock, *first),
            len: *len,
            channels: 1,
            direction: Direction::Rx,
            valid: ChannelMask::full(1),
            flags: *flags,
            lost: *lost,
            contract: DataContractId::parse("ezsdr.stream.cf32").expect("cf32 contract"),
        };
        builder.push(&header, *carry).expect("a well-formed header");
    }
    builder.finish(trailing)
}

fn cf32() -> DataContractId {
    DataContractId::parse("ezsdr.stream.cf32").expect("cf32 contract")
}

#[test]
fn hd_15_gap_fields_carry_the_continuity_causes() {
    let none = DropCarry::default();
    let dropped = DropCarry { flags: BlockFlags::NONE, lost: None, blocks: 1 };
    let evicted_overflow = DropCarry { flags: BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, lost: Some(50), blocks: 1 };
    // [0, 10); a link drop of 5 (SC-31 LinkDrop); [15, 25); a stream gap of 50 that
    // reported 30 lost (Mixed); [75, 85); then a carry no block follows (SC-30c).
    let map = map_of(&[(0, 10, BlockFlags::NONE, None, none), (15, 10, BlockFlags::NONE, None, dropped), (75, 10, BlockFlags::GAP_BEFORE, Some(30), none)], evicted_overflow);
    let meta = sigmf_meta(&map, Rational::integer(1).unwrap(), &cf32(), true).unwrap();
    assert_eq!(meta["global"]["ezsdr:partial"], true);
    assert_eq!(
        meta["global"]["ezsdr:gaps"],
        json!([
            { "sample_start": 10, "global_index": 10, "len": 5, "lost": null, "cause": { "kind": "link_drop" }, "link_dropped": 1 },
            { "sample_start": 20, "global_index": 25, "len": 50, "lost": 30, "cause": { "kind": "mixed", "stream_lost": 30 }, "link_dropped": 0 },
            { "sample_start": 30, "global_index": 85, "len": 0, "lost": 50, "cause": { "kind": "overflow_restart" }, "link_dropped": 1 }
        ])
    );
    // The zero-extent gap at the end opens no empty capture segment.
    assert_eq!(
        meta["captures"],
        json!([
            { "core:sample_start": 0, "core:global_index": 0 },
            { "core:sample_start": 10, "core:global_index": 15 },
            { "core:sample_start": 20, "core:global_index": 75 }
        ])
    );
}

/// HD-15 at scale: the file indices come from one sorted pass, not a sum per call. A map of
/// 10 000 gaps equals the definition (a tick's index is its offset less every gap that ends at
/// or before it), and a small map of the same shape has the literal values.
#[test]
fn hd_15_many_gaps_give_the_defined_file_indices() {
    let none = DropCarry::default();
    // Blocks of 10 at every 15 ticks: a gap of 5 between each pair.
    let n = 10_000_i64;
    let headers: Vec<_> = (0..n).map(|i| (i * 15, 10, BlockFlags::NONE, None, none)).collect();
    let map = map_of(&headers, none);
    let meta = sigmf_meta(&map, Rational::integer(1).unwrap(), &cf32(), false).unwrap();
    let gaps = meta["global"]["ezsdr:gaps"].as_array().unwrap();
    let captures = meta["captures"].as_array().unwrap();
    assert_eq!((gaps.len() as i64, captures.len() as i64), (n - 1, n));
    for (i, gap) in gaps.iter().enumerate() {
        let i = i as i64;
        // Gap i starts at 15 i + 10; the file holds 10 (i + 1) samples before it.
        assert_eq!((gap["global_index"].as_i64(), gap["sample_start"].as_i64()), (Some(15 * i + 10), Some(10 * (i + 1))));
    }
    for (i, capture) in captures.iter().enumerate() {
        assert_eq!((capture["core:global_index"].as_i64(), capture["core:sample_start"].as_i64()), (Some(15 * i as i64), Some(10 * i as i64)));
    }
    // The same shape, small, spelled out.
    let small = map_of(&[(0, 10, BlockFlags::NONE, None, none), (15, 10, BlockFlags::NONE, None, none), (30, 10, BlockFlags::NONE, None, none)], none);
    let meta = sigmf_meta(&small, Rational::integer(1).unwrap(), &cf32(), false).unwrap();
    assert_eq!(
        meta["captures"],
        json!([{ "core:sample_start": 0, "core:global_index": 0 }, { "core:sample_start": 10, "core:global_index": 15 }, { "core:sample_start": 20, "core:global_index": 30 }])
    );
}

/// A hand-built map whose gaps are out of order, of different lengths, two ending on the same
/// tick: each capture's file index is its tick less the lengths of the gaps ending at or before it.
#[test]
fn hd_15_file_index_counts_the_gaps_ending_at_or_before_the_tick_in_any_order() {
    let none = DropCarry::default();
    let blocks = [(0, 10, BlockFlags::NONE, None, none), (13, 10, BlockFlags::NONE, None, none), (30, 5, BlockFlags::NONE, None, none), (37, 10, BlockFlags::NONE, None, none)];
    let mut map = map_of(&blocks, none);
    assert_eq!(map.gaps.iter().map(|g| g.len).collect::<Vec<_>>(), [3, 7, 2]);
    let mut tied = map.gaps[1].clone();
    tied.start = TimePoint::new(map.domain, 28);
    tied.len = 2; // ends on 30 with the 7-gap
    map.gaps = vec![map.gaps[2].clone(), tied, map.gaps[1].clone(), map.gaps[0].clone()];
    let meta = sigmf_meta(&map, Rational::integer(1).unwrap(), &cf32(), false).unwrap();
    let ends: Vec<(i64, i64)> = map.gaps.iter().map(|g| (g.start.ticks_in(map.domain).unwrap() + g.len as i64, g.len as i64)).collect();
    let gaps = meta["global"]["ezsdr:gaps"].as_array().unwrap();
    assert_eq!(gaps.len(), 4);
    for (gap, (end, _)) in gaps.iter().zip(&ends) {
        let skipped: i64 = ends.iter().filter(|(e, _)| e <= end).map(|(_, len)| len).sum();
        assert_eq!(gap["sample_start"].as_i64(), Some(end - skipped), "gap ending at {end}");
    }
}

#[test]
fn hd_15_an_omitted_gap_is_written_as_kind_omitted() {
    let none = DropCarry::default();
    let go = BlockFlags::GAP_BEFORE | BlockFlags::OMITTED;
    let map = map_of(&[(0, 10, BlockFlags::NONE, None, none), (50, 10, go, Some(40), none)], none);
    let meta = sigmf_meta(&map, Rational::integer(1).unwrap(), &cf32(), false).unwrap();
    assert_eq!(meta["global"]["ezsdr:gaps"], json!([{ "sample_start": 10, "global_index": 10, "len": 40, "lost": 40, "cause": { "kind": "omitted" }, "link_dropped": 0 }]));
}

#[test]
fn hd_15_annotations_are_sorted_by_index_then_channel() {
    // Channel 1 is off in [20, 30) and channel 2 in [10, 40): the lower channel's run starts later, so neither the map's order (SC-31d) nor the channels' is the file's.
    let clock = ClockDomainId::local(9);
    let mut builder = ezsdr_kernel::stream::ContinuityBuilder::new(clock, 3, false);
    for (first, valid) in [(0, 0b111), (10, 0b011), (20, 0b001), (30, 0b011), (40, 0b111)] {
        let header = BlockHeader {
            first_sample_time: TimePoint::new(clock, first),
            len: 10,
            channels: 3,
            direction: Direction::Rx,
            valid: ChannelMask::from_bits(valid),
            flags: BlockFlags::NONE,
            lost: None,
            contract: cf32(),
        };
        builder.push(&header, DropCarry::default()).expect("a well-formed header");
    }
    let map = builder.finish(DropCarry::default());
    assert_eq!(map.channel_gaps.iter().map(|g| g.channel).collect::<Vec<_>>(), [1, 2]);
    let meta = sigmf_meta(&map, Rational::integer(1).unwrap(), &cf32(), false).unwrap();
    let order: Vec<_> =
        meta["annotations"].as_array().unwrap().iter().map(|a| (a["core:sample_start"].as_u64().unwrap(), a["ezsdr:channel"].as_u64().unwrap(), a["core:sample_count"].as_u64().unwrap())).collect();
    assert_eq!(order, [(10, 2, 30), (20, 1, 10)]);
}

#[test]
fn hd_15_a_channel_invalid_at_the_start_or_throughout_is_annotated() {
    // Blocks of 10 with a link drop of 5 after the first: 0 is always valid, 1 comes on at the third block, 2 never, 3 goes off for the last.
    let clock = ClockDomainId::local(9);
    let mut builder = ezsdr_kernel::stream::ContinuityBuilder::new(clock, 4, false);
    for (first, valid) in [(0, 0b1001), (15, 0b1001), (25, 0b1011), (35, 0b0011)] {
        let header = BlockHeader {
            first_sample_time: TimePoint::new(clock, first),
            len: 10,
            channels: 4,
            direction: Direction::Rx,
            valid: ChannelMask::from_bits(valid),
            flags: BlockFlags::NONE,
            lost: None,
            contract: cf32(),
        };
        builder.push(&header, DropCarry::default()).expect("a well-formed header");
    }
    let meta = sigmf_meta(&builder.finish(DropCarry::default()), Rational::integer(1).unwrap(), &cf32(), false).unwrap();
    let runs: Vec<_> = meta["annotations"].as_array().unwrap().iter().map(|a| [&a["core:sample_start"], &a["core:sample_count"], &a["ezsdr:channel"]].map(|v| v.as_u64().unwrap())).collect();
    assert_eq!(runs, [[0, 20, 1], [0, 40, 2], [30, 10, 3]]);
}

#[test]
fn hd_15_a_map_it_cannot_describe_is_refused() {
    // `sigmf_meta` is public and so are a map's fields: a hand-built map whose file
    // indices would be negative or out of range is refused, not written as invalid
    // SigMF (a `core:sample_start` below 0).
    let mut before_first = map_of(&[(100, 10, BlockFlags::NONE, None, DropCarry::default())], DropCarry::default());
    before_first.gaps.push(ezsdr_kernel::stream::Gap { start: TimePoint::new(before_first.domain, 0), len: 5, lost: None, cause: ezsdr_kernel::stream::GapCause::Stream {}, link_dropped: 0 });
    let refused = sigmf_meta(&before_first, Rational::integer(1).unwrap(), &cf32(), false).unwrap_err();
    assert!(refused.starts_with("HD-15") && refused.contains("has no file index"), "{refused}");
    let mut huge = map_of(&[(0, 10, BlockFlags::NONE, None, DropCarry::default())], DropCarry::default());
    huge.gaps.push(ezsdr_kernel::stream::Gap { start: TimePoint::new(huge.domain, 10), len: u64::MAX, lost: None, cause: ezsdr_kernel::stream::GapCause::Stream {}, link_dropped: 0 });
    assert!(sigmf_meta(&huge, Rational::integer(1).unwrap(), &cf32(), false).unwrap_err().starts_with("HD-15"));
    let mut long = map_of(&[(0, 10, BlockFlags::NONE, None, DropCarry::default())], DropCarry::default());
    long.valid[0][0].len = u64::MAX;
    assert!(sigmf_meta(&long, Rational::integer(1).unwrap(), &cf32(), false).unwrap_err().starts_with("HD-15"));
}

#[test]
fn hd_15_a_partial_capture_has_metadata() {
    let mut rig = Rig::new("sigmf-partial", sample_count(5_000));
    let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 0, 0.0, 1_000, BlockFlags::NONE, None);
    rig.link.publish(block);
    rig.step().expect("one block");
    let artifacts = rig.stop(StopMode::Abort);
    assert!(artifacts[0].partial);
    let meta = meta_of(&artifacts[0]).expect("a partial capture is a Recording too");
    assert_eq!(meta["global"]["ezsdr:partial"], true);
    assert_eq!(meta["captures"], json!([{ "core:sample_start": 0, "core:global_index": 0 }]));
    let data = artifacts[0].uri.strip_prefix("file://").unwrap();
    assert!(!Path::new(data).with_extension("sigmf-meta.partial").exists(), "no staging file is left behind");
}

#[test]
fn hd_15_an_sc16_capture_is_ci16_le() {
    let mut rig = Rig::new("sigmf-sc16", sample_count(16));
    let len = 16usize;
    let bytes = rig.pool.fill(len * 2 * 4, |buf| {
        for c in 0..2 {
            for i in 0..len {
                let at = (c * len + i) * 4;
                buf[at..at + 2].copy_from_slice(&(i as i16).to_le_bytes());
                buf[at + 2..at + 4].copy_from_slice(&(c as i16).to_le_bytes());
            }
        }
    });
    let header = BlockHeader {
        first_sample_time: TimePoint::new(rig.env.sample_clock, 0),
        len: len as u32,
        channels: 2,
        direction: Direction::Rx,
        valid: ChannelMask::full(2),
        flags: BlockFlags::NONE,
        lost: None,
        contract: DataContractId::parse("ezsdr.stream.sc16").expect("sc16 contract"),
    };
    rig.link.publish(BlockRef::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, 4).expect("sc16 block")));
    rig.step().expect("one block");
    let artifacts = rig.stop(StopMode::Orderly);
    let data = fs::read(artifacts[0].uri.strip_prefix("file://").unwrap()).unwrap();
    assert_eq!(data.len(), 16 * 2 * 4);
    // SigMF's interleave: sample 1 of channel 0, then of channel 1 (I then Q, LE).
    assert_eq!(&data[8..16], &[1, 0, 0, 0, 1, 0, 1, 0]);
    let meta = meta_of(&artifacts[0]).expect("metadata");
    assert_eq!(meta["global"]["core:datatype"], "ci16_le");
    assert_eq!(meta["global"]["core:num_channels"], 2);
}

#[test]
fn hd_16_a_written_capture_is_announced() {
    let mut rig = Rig::new("capture-written", BTreeMap::new());
    rig.env.actions.push(request(Value::from(1_000), None));
    rig.push_ramp(0, 600);
    rig.step().expect("the capture starts");
    assert!(rig.env.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0)).is_empty(), "nothing is announced before the capture is recorded");
    rig.push_ramp(600, 600);
    rig.step().expect("the capture completes");
    let first = rig.env.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].kind.as_str(), CAPTURE_WRITTEN);
    assert_eq!(first[0].source, source());
    let announced: ezsdr_sink::CaptureWrittenPayload = serde_json::from_value(first[0].payload.clone()).expect("the payload is a CaptureWrittenPayload");
    assert_eq!(announced.action, Some(ActionId(1)), "the request it served");
    let path = PathBuf::from(announced.artifact.uri.strip_prefix("file://").expect("a file URI"));
    assert!(path.with_extension("sigmf-meta").exists(), "the metadata is written before the announcement");

    // A second request, finished partial by a Stop for the Sink (HD-11).
    rig.env.actions.push(request(Value::from(1_000), None));
    rig.push_ramp(1_200, 300);
    rig.step().expect("the second capture starts");
    rig.env.actions.push(Action::Stop { target: own() });
    rig.step().expect("the Stop finishes it");
    let second = rig.env.events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].kind.as_str(), CAPTURE_WRITTEN);
    let partial: ezsdr_sink::CaptureWrittenPayload = serde_json::from_value(second[0].payload.clone()).expect("payload");
    assert!(partial.artifact.partial);
    assert_eq!(partial.action, Some(ActionId(2)));

    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts, vec![announced.artifact, partial.artifact], "each announcement is the artifact stop returns");
}

#[test]
fn hd_16_a_capture_whose_metadata_write_fails_is_not_announced() {
    // HD-16: the announcement follows the metadata write (HD-15), so a capture whose
    // metadata cannot be written is never announced; the Sink's `Err` comes back from
    // `step` and the capture is still recorded.
    let mut rig = Rig::new("metadata-write-fails", BTreeMap::new());
    rig.env.actions.push(request(Value::from(4), None));
    rig.push_ramp(0, 2);
    rig.step().expect("the capture starts with its data file open");
    let _ = rig.env.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));

    let dir = rig._temp.path().to_path_buf();
    // HD-15 writes the metadata through `<data>.sigmf-meta.partial` and renames it into
    // place. A directory at that staging path makes the write fail for any user, root
    // included; a read-only directory would not, since root writes anyway.
    let staged = fs::read_dir(&dir)
        .expect("the capture directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|extension| extension == "sigmf-data"))
        .expect("the capture's data file")
        .with_extension("sigmf-meta.partial");
    fs::create_dir(&staged).expect("a directory where the metadata is staged");
    rig.push_ramp(2, 2);
    let error = rig.step().expect_err("the metadata write fails and fails the step");
    assert!(error.message.starts_with("HD-15: cannot write"), "{}", error.message);

    let announced: Vec<_> = rig.env.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == CAPTURE_WRITTEN).collect();
    assert!(announced.is_empty(), "a capture whose metadata write failed is not announced");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1, "a failed metadata write does not cost the capture");
    assert!(!artifacts[0].partial);
    assert_eq!(artifacts[0].size_bytes, 4 * 8);
}

#[test]
fn hd_13_a_stop_that_fails_still_returns_the_finished_captures() {
    // MA-26: one capture is complete when the last one cannot be finished at `stop`.
    let mut rig = Rig::new("stop_fails", sample_count(2));
    rig.env.actions.push(request(Value::from(4), None));
    rig.push_ramp(0, 3);
    rig.step().expect("the first capture is complete and the second has begun");
    let data = |rig: &Rig| -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = fs::read_dir(rig._temp.path()).unwrap().map(|entry| entry.unwrap().path()).filter(|path| path.extension().is_some_and(|e| e == "sigmf-data")).collect();
        paths.sort();
        paths
    };
    let open = data(&rig).into_iter().find(|path| !path.with_extension("sigmf-meta").exists()).expect("the second capture's data file");
    fs::create_dir(open.with_extension("sigmf-meta.partial")).expect("a directory where its metadata is staged");
    let StopOutcome { artifacts, failure } = rig.sink.stop(StopMode::Orderly);
    let error = failure.expect("the metadata write fails");
    assert!(error.message.starts_with("HD-15: cannot write"), "{}", error.message);
    // The second capture's data is whole and closed, so it is listed too (HD-15).
    let sizes: Vec<_> = artifacts.iter().map(|artifact| (artifact.partial, artifact.size_bytes)).collect();
    assert_eq!(sizes, [(false, 2 * 8), (true, 8)]);
}

#[test]
fn hd_13_a_failed_write_clears_the_seam() {
    // Capture 1 ends at 2 with capture 2 and 3 queued (the seam is 2); capture 2's write fails. Capture 3 starts where its own blocks do, with no gap back to 2.
    let mut rig = Rig::new("disk_full_seam", sample_count(2));
    rig.env.actions.push(request(Value::from(4), None));
    rig.env.actions.push(request(Value::from(2), None));
    rig.push_ramp(0, 3);
    rig.step().expect("the first capture is complete and the second has begun");
    rig.sink.fail_writes();
    rig.push_ramp(3, 1);
    rig.step().expect_err("the write fails the step");
    rig.push_ramp(10, 2);
    rig.step().expect("the third capture completes");
    let third = rig.stop(StopMode::Orderly).pop().expect("the third capture");
    assert_eq!(third.continuity.len(), 1);
    assert_eq!((third.continuity[0].first.ticks_in(rig.env.sample_clock).unwrap(), third.continuity[0].gaps.len()), (10, 0));
}

#[test]
fn hd_16_every_capture_states_the_contract_of_its_blocks() {
    let contract = |artifact: &ArtifactRef| artifact.contract.as_ref().map(|contract| contract.as_str().to_owned()).unwrap_or_default();
    // cf32 in a file and in memory, whole and partial.
    for scenario in ["plain", "partial"] {
        for memory in [false, true] {
            assert_eq!(contract(&record_of(scenario, memory, None)), "ezsdr.stream.cf32", "{scenario} {memory}");
        }
    }
    // A contract change ends the first capture with the first contract; the next has the second.
    let store = CaptureStore::new(BIG);
    let mut rig = Rig::with_store("contracts", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(100), None));
    rig.env.actions.push(request(Value::from(2), None));
    rig.push_ramp(0, 4);
    rig.step().unwrap();
    let block = sc16_block(&mut rig.pool, rig.env.sample_clock, 4, 4, 1);
    rig.link.publish(block);
    rig.step().unwrap();
    let stated: Vec<_> = rig.stop(StopMode::Orderly).iter().map(|artifact| (artifact.partial, contract(artifact))).collect();
    assert_eq!(stated, [(true, "ezsdr.stream.cf32".to_owned()), (false, "ezsdr.stream.sc16".to_owned())]);
}

#[test]
fn hd_13_a_capture_whose_data_cannot_be_written_is_left_out() {
    // A block was half written when the disk filled: the file no longer matches the capture's continuity.
    let mut rig = Rig::new("disk_full", sample_count(2));
    rig.env.actions.push(request(Value::from(4), None));
    rig.push_ramp(0, 3);
    rig.step().expect("the first capture is complete and the second has begun");
    rig.sink.fail_writes();
    rig.push_ramp(3, 1);
    let error = rig.step().expect_err("the write fails the step");
    assert!(error.message.starts_with("HD-10: cannot write"), "{}", error.message);
    let sizes: Vec<_> = rig.stop(StopMode::Orderly).iter().map(|artifact| (artifact.partial, artifact.size_bytes)).collect();
    assert_eq!(sizes, [(false, 2 * 8)]);
}

#[test]
fn hd_16_every_answer_names_its_action() {
    // Refused or served, each answer carries the ActionId of the Action it answers, and the
    // output's own capture has none; a client waits for its own (spec 27 §3).
    let mut rig = Rig::new("numbered", sample_count(4));
    rig.push_ramp(0, 4);
    rig.step().expect("the own capture completes");
    rig.env.actions.push(request(Value::from(0), None));
    rig.env.actions.push(request(Value::num(5.0).unwrap(), None));
    rig.env.actions.push(request(Value::from(5), Some(AbsoluteDeadline::new(TimePoint::new(rig.env.unrelated_root, 0)))));
    rig.env.actions.push(request(Value::from(3), None));
    rig.env.actions.push(tx_burst());
    rig.push_ramp(4, 10);
    rig.step().expect("the requests are handled");
    let numbers: Vec<(String, serde_json::Value)> = rig
        .env
        .events
        .drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
        .iter()
        .map(|event| (event.kind.as_str().to_owned(), event.payload["action"].clone()))
        .collect();
    assert_eq!(
        numbers,
        vec![
            (CAPTURE_WRITTEN.to_owned(), json!(null)),
            (REQUEST_REJECTED.to_owned(), json!(1)),
            (REQUEST_REJECTED.to_owned(), json!(2)),
            (REQUEST_REJECTED.to_owned(), json!(5)),
            (REQUEST_REJECTED.to_owned(), json!(3)),
            (CAPTURE_WRITTEN.to_owned(), json!(4)),
        ]
    );
}

#[test]
fn hd_16_each_requester_gets_its_own_answer() {
    // Two clients and a component between them capture on one recorder: each answer names
    // its own Action and artifact, so the component's capture shifts neither client's.
    let mut rig = Rig::new("requesters", BTreeMap::new());
    rig.env.actions.push(request(Value::from(3), None));
    rig.env.actions.push(request(Value::from(2), None));
    rig.env.actions.push(request(Value::from(4), None));
    rig.push_ramp(0, 9);
    rig.step().expect("the requests are served");
    let answers: Vec<(serde_json::Value, serde_json::Value, serde_json::Value)> = rig
        .env
        .events
        .drain(TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
        .iter()
        .filter(|event| event.kind.as_str() == CAPTURE_WRITTEN)
        .map(|event| (event.payload["action"].clone(), event.payload["artifact"]["id"].clone(), event.payload["artifact"]["continuity"][0]["first"]["ticks"].clone()))
        .collect();
    assert_eq!(answers, vec![(json!(1), json!("capture_1"), json!(0)), (json!(2), json!("capture_2"), json!(3)), (json!(3), json!("capture_3"), json!(5)),]);
}

#[test]
fn hd_16_a_discarded_request_is_answered() {
    // A Stop for the Sink discards the requests that have not started; each is answered
    // with its ActionId, so a client does not wait out its timeout (Review I, P2-1).
    let mut rig = Rig::new("discarded", BTreeMap::new());
    rig.env.actions.push(request(Value::from(8), None));
    rig.env.actions.push(request(Value::from(3), None));
    rig.push_ramp(0, 4);
    rig.step().expect("the first request starts");
    rig.env.actions.push(Action::Stop { target: own() });
    rig.step().expect("the Stop");
    let answers: Vec<(String, serde_json::Value)> = rig
        .env
        .events
        .drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
        .iter()
        .map(|event| (event.kind.as_str().to_owned(), event.payload["action"].clone()))
        .collect();
    assert_eq!(answers, vec![(CAPTURE_WRITTEN.to_owned(), json!(1)), (REQUEST_REJECTED.to_owned(), json!(2))]);
}

#[test]
fn hd_10_a_colliding_request_preserves_the_completed_recording() {
    let mut rig = Rig::new("collision", BTreeMap::new());
    let mut other = CaptureSink::from_binding(&binding(rig._temp.path(), false, None)).unwrap();
    let other_link = Arc::new(TestLink::new(BackPressure::DropOldest, 8));
    let mut own = fragment(sample_count(2));
    own.id = ident("rec_capture_1");
    own.content["id"] = json!("rec_capture_1");
    other.prepare(&own, rig.env.context(vec![attached("rec_capture_1", "in", Endpoint::StreamIn(other_link.clone()))])).unwrap();
    other_link.publish(ramp_block(&mut rig.pool, rig.env.sample_clock, 0, 0.0, 2, BlockFlags::NONE, None));
    other.step(TimePoint::new(rig.env.root, 0)).unwrap();
    let StopOutcome { artifacts: mut original, failure } = other.stop(StopMode::Orderly);
    assert_eq!(failure, None);
    let original = original.remove(0);
    let path = Path::new(original.uri.strip_prefix("file://").unwrap());
    let data = fs::read(path).unwrap();
    let meta_path = path.with_extension("sigmf-meta");
    let meta = fs::read(&meta_path).unwrap();

    rig.env.actions.push(request(Value::from(3), None));
    rig.push_ramp(2, 3);
    assert!(rig.step().unwrap_err().message.contains("cannot create"));
    assert_eq!(fs::read(path).unwrap(), data);
    assert_eq!(Some(ContentHash::of_bytes(&data)), original.hash);
    assert_eq!(fs::read(meta_path).unwrap(), meta);
    assert!(rig.stop(StopMode::Abort).is_empty());
}

#[test]
fn hd_10_contract_changes_keep_drop_carry_on_the_outgoing_capture() {
    fn publish(rig: &mut Rig, contract: &str, domain: ClockDomainId, first: i64, flags: BlockFlags, lost: Option<u64>) -> PublishOutcome {
        let bps = if contract == "ezsdr.stream.cf32" { 8 } else { 4 };
        let bytes = rig.pool.fill(2 * bps, |buf| buf.fill(0));
        let header = BlockHeader {
            first_sample_time: TimePoint::new(domain, first),
            len: 2,
            channels: 1,
            direction: Direction::Rx,
            valid: ChannelMask::full(1),
            flags,
            lost,
            contract: DataContractId::parse(contract).unwrap(),
        };
        rig.link.publish(BlockRef::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, bps as u32).unwrap()))
    }
    for (old, new) in [("ezsdr.stream.cf32", "ezsdr.stream.sc16"), ("ezsdr.stream.sc16", "ezsdr.stream.cf32")] {
        for queued in [false, true] {
            let mut rig = Rig::with_link("contract-carry", sample_count(100), BackPressure::DropOldest, 1);
            let old_clock = rig.env.sample_clock;
            publish(&mut rig, old, old_clock, 0, BlockFlags::NONE, None);
            rig.step().unwrap();
            if queued {
                rig.env.actions.push(request(Value::from(2), None));
            }
            assert_eq!(publish(&mut rig, old, old_clock, 12, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(10)), PublishOutcome::Accepted);
            let new_clock = rig.env.changed_clock;
            assert_eq!(publish(&mut rig, new, new_clock, 0, BlockFlags::NONE, None), PublishOutcome::DroppedOldest);
            rig.step().unwrap();
            let artifacts = rig.stop(StopMode::Orderly);
            assert_eq!(artifacts.len(), if queued { 2 } else { 1 });
            assert!(artifacts[0].partial);
            assert_eq!(artifacts[0].size_bytes, if old == "ezsdr.stream.cf32" { 16 } else { 8 });
            let map = &artifacts[0].continuity[0];
            assert_eq!(map.end.ticks_in(old_clock).unwrap(), 2);
            assert_eq!(map.gaps.len(), 1);
            assert_eq!(map.gaps[0].start.ticks_in(old_clock).unwrap(), 2);
            assert_eq!(map.gaps[0].len, 0);
            assert_eq!(map.gaps[0].lost, Some(10));
            assert_eq!(map.gaps[0].link_dropped, 1);
            assert_eq!(map.gaps[0].cause, ezsdr_kernel::stream::GapCause::OverflowRestart {});
            if queued {
                assert!(!artifacts[1].partial);
                assert_eq!(artifacts[1].continuity[0].domain, new_clock);
                assert!(artifacts[1].continuity[0].gaps.is_empty());
                assert_eq!(artifacts[1].size_bytes, if new == "ezsdr.stream.cf32" { 16 } else { 8 });
            }
            assert_eq!(rig.link.take_drop_carry().blocks, 0);
        }
    }
}

// ---- Captures in memory (HD-10, HD-14a, HD-16, HD-17) ----------------------------------

/// Samples in one chunk of the store at one cf32 channel.
const CHUNK_SAMPLES: i64 = (CHUNK_BYTES / ezsdr_hostmem::CF32_BYTES) as i64;
const BIG: u64 = 1 << 30;

fn chunks(n: i64) -> i64 {
    n * CHUNK_SAMPLES
}

fn request_in_memory(n: Value, at: Option<AbsoluteDeadline>) -> Action {
    capture_command("rec", [(CAPTURE_SAMPLES, n), (CAPTURE_IN_MEMORY, Value::Scalar(ezsdr_kernel::spec::Scalar::Bool(true)))], at)
}

fn host_now() -> TimePoint {
    TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)
}

impl Rig {
    /// Publishes ramp samples `from..to` in blocks of at most `block` samples, stepping after each.
    fn feed(&mut self, from: i64, to: i64, block: i64) {
        let mut first = from;
        while first < to {
            let len = block.min(to - first);
            assert_eq!(self.push_ramp(first, len as u32), PublishOutcome::Accepted);
            self.step().expect("step succeeds");
            first += len;
        }
    }

    /// Every `CAPTURE_WRITTEN` announced so far, in order; REQUEST_REJECTED events are returned separately.
    fn announced(&mut self) -> (Vec<CaptureWrittenPayload>, Vec<serde_json::Value>) {
        let (mut written, mut rejected) = (Vec::new(), Vec::new());
        for event in self.env.events.drain(host_now()) {
            if event.kind.as_str() == CAPTURE_WRITTEN {
                written.push(serde_json::from_value(event.payload).expect("a CaptureWrittenPayload"));
            } else {
                rejected.push(event.payload);
            }
        }
        (written, rejected)
    }
}

fn held_bytes(store: &CaptureStore, key: &MemKey) -> Vec<u8> {
    match store.take(key) {
        Take::Bytes(taken) => {
            let mut bytes = Vec::new();
            taken.write_to(&mut bytes).expect("a Vec takes the body");
            assert_eq!(bytes.len() as u64, taken.len());
            bytes
        }
        other => panic!("{:?} should hold its bytes, got {other:?}", key),
    }
}

fn is_held(store: &CaptureStore, key: &MemKey) -> bool {
    matches!(store.peek(key), Peek::Held { .. })
}

fn data_files(dir: &Path, extension: &str) -> usize {
    fs::read_dir(dir).map_or(0, |entries| entries.filter_map(Result::ok).filter(|entry| entry.path().to_string_lossy().ends_with(extension)).count())
}

#[test]
fn hd_10_requests_in_memory_and_to_files_share_one_queue() {
    let store = CaptureStore::new(BIG);
    let mut rig = Rig::with_store("memory-and-files", "rec", &store);
    for (memory, n) in [(true, 20), (false, 12), (true, 20), (false, 12)] {
        rig.env.actions.push(if memory { request_in_memory(Value::from(n), None) } else { request(Value::from(n), None) });
    }
    rig.feed(0, 64, 10);
    let (written, rejected) = rig.announced();
    assert!(rejected.is_empty());
    assert_eq!(written.len(), 4);
    let uris: Vec<&str> = written.iter().map(|w| w.artifact.uri.as_str()).collect();
    assert!(uris[0].starts_with("mem:") && uris[0].ends_with("/rec/capture_1"), "{}", uris[0]);
    assert!(uris[1].starts_with("file://") && uris[3].starts_with("file://"));
    assert!(uris[2].ends_with("/rec/capture_3"), "{}", uris[2]);
    // Each starts where the previous ended: the queue is one FIFO for both keys.
    for (index, (first, len)) in [(0, 20), (20, 12), (32, 20), (52, 12)].into_iter().enumerate() {
        let map = &written[index].artifact.continuity[0];
        assert_eq!(map.valid[0][0].start.ticks_in(rig.env.sample_clock).unwrap(), first, "capture {index} starts where the previous ended");
        assert_eq!(map.valid[0][0].len, len);
    }
    assert_eq!(data_files(rig._temp.path(), ".sigmf-data"), 2, "only the two file captures have data files");
    assert_eq!(data_files(rig._temp.path(), ".sigmf-meta"), 2);
    for (index, (from, to)) in [(0, 0, 20), (2, 32, 52)].map(|(i, a, b)| (i, (a, b))) {
        let artifact = &written[index].artifact;
        let bytes = held_bytes(&store, &rig.mem(index as u64 + 1));
        assert_eq!(bytes, ramp_bytes(from as usize, to as usize));
        assert_eq!(artifact.hash, Some(ContentHash::of_bytes(&bytes)), "the hash is of the bytes the store holds");
        assert_eq!(artifact.size_bytes, bytes.len() as u64);
    }
}

/// One capture of `scenario`, requested on the file key or the memory key, on a fresh Rig.
fn record_of(scenario: &str, memory: bool, cap: Option<u64>) -> ArtifactRef {
    let store = CaptureStore::new(cap.unwrap_or(BIG));
    let mut rig = if memory { Rig::with_store(&format!("record-{scenario}-{memory}-{cap:?}"), "rec", &store) } else { Rig::new(&format!("record-{scenario}-{memory}-{cap:?}"), BTreeMap::new()) };
    let ask = |rig: &Rig, n: i64| rig.env.actions.push(if memory { request_in_memory(Value::from(n), None) } else { request(Value::from(n), None) });
    match scenario {
        "plain" => {
            ask(&rig, 100);
            rig.feed(0, 150, 40);
        }
        "partial" => {
            ask(&rig, 1_000);
            rig.feed(0, 300, 100);
        }
        "gap-and-clock" => {
            ask(&rig, 12);
            let first = ramp_block(&mut rig.pool, rig.env.sample_clock, 0, 0.0, 4, BlockFlags::NONE, None);
            rig.link.publish(first);
            rig.step().unwrap();
            let overflow = ramp_block(&mut rig.pool, rig.env.sample_clock, 54, 54.0, 4, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(50));
            rig.link.publish(overflow);
            rig.step().unwrap();
            let changed = ramp_block(&mut rig.pool, rig.env.changed_clock, 0, 58.0, 4, BlockFlags::NONE, None);
            rig.link.publish(changed);
            rig.step().unwrap();
        }
        other => panic!("unknown scenario {other}"),
    }
    rig.stop(StopMode::Orderly).remove(0)
}

#[test]
fn hd_10_an_in_memory_capture_has_the_record_of_the_same_capture_in_a_file() {
    for scenario in ["plain", "partial", "gap-and-clock"] {
        let file = record_of(scenario, false, None);
        let memory = record_of(scenario, true, None);
        assert!(file.uri.starts_with("file://") && memory.uri.ends_with("/rec/capture_1"), "{scenario}");
        assert_eq!((memory.id.clone(), memory.kind.clone()), (file.id.clone(), file.kind.clone()));
        assert_eq!(memory.hash, file.hash, "{scenario}: the hash covers the same bytes");
        assert_eq!(memory.size_bytes, file.size_bytes, "{scenario}");
        assert_eq!((memory.partial, &memory.marks, &memory.continuity), (file.partial, &file.marks, &file.continuity), "{scenario}");
    }
    assert!(record_of("partial", true, None).partial);
    assert_eq!(record_of("gap-and-clock", true, None).continuity.len(), 2);
    // A capture the store never holds (cap 0) still hashes and counts every byte it recorded.
    let never = record_of("plain", true, Some(0));
    let file = record_of("plain", false, None);
    assert_eq!((never.hash, never.size_bytes), (file.hash, file.size_bytes));
}

#[test]
fn hd_10_the_record_does_not_depend_on_the_store() {
    // Three requests over 4 096-sample blocks; the third is cut by a Stop. c2 spans two chunks, so a later failure comes after a written prefix.
    #[allow(clippy::type_complexity)]
    fn run(cap: u64, fail_after: Option<u64>) -> (Vec<(String, Option<ActionId>)>, Vec<ArtifactRef>, Vec<serde_json::Value>, usize) {
        let store = CaptureStore::new(cap);
        if let Some(after) = fail_after {
            store.inject_alloc_failure(after);
        }
        let mut rig = Rig::with_store(&format!("independent-{cap}-{fail_after:?}"), "rec", &store);
        for n in [chunks(1), chunks(2), chunks(3)] {
            rig.env.actions.push(request_in_memory(Value::from(n), None));
        }
        rig.feed(0, chunks(5), 4_096);
        rig.env.actions.push(Action::Stop { target: own() });
        rig.step().unwrap();
        let held = (1..=3).filter(|n| is_held(&store, &rig.mem(*n))).count();
        let routes = rig.env.routes.lock().unwrap().clone();
        let (written, _) = rig.announced();
        let events = written.iter().map(|w| serde_json::to_value(&w.artifact).unwrap()).collect();
        (routes, rig.stop(StopMode::Orderly), events, held)
    }
    let runs = [run(BIG, None), run(3 * CHUNK_BYTES as u64, None), run(0, None), run(BIG, Some(0)), run(BIG, Some(2))];
    let held: Vec<usize> = runs.iter().map(|r| r.3).collect();
    assert_eq!(held[0], 3, "a large store holds all three");
    assert_eq!(held[1], 1, "a store of three chunks keeps only the last");
    assert_eq!(held[2], 0, "a store of no capacity holds nothing");
    assert_eq!(held[3], 0, "no chunk can be made");
    assert!(held[4] < 3, "a failure at the third chunk costs a capture whose prefix was written: held {}", held[4]);
    for run in &runs[1..] {
        assert_eq!(run.0, runs[0].0, "the routed events do not depend on the store");
        assert_eq!(run.1, runs[0].1, "every ArtifactRef (hash, size, continuity, partial) does not depend on the store");
        assert_eq!(run.2, runs[0].2, "the announced artifacts do not depend on the store");
    }
    assert!(runs[0].1[2].partial && runs[0].1.len() == 3);
}

/// The ramp samples a capture of `n` samples starting at `first` would hold, as a chunk-count slice.
fn pipelined(store: &CaptureStore, take_r1: bool) {
    let mut rig = Rig::with_store(&format!("pipelined-{take_r1}"), "rec", store);
    rig.env.actions.push(request_in_memory(Value::from(chunks(5)), None));
    rig.env.actions.push(request_in_memory(Value::from(chunks(6)), None));
    let (r1, r2) = (rig.mem(1), rig.mem(2));
    let block = chunks(2);
    rig.feed(0, block, block);
    rig.feed(block, 2 * block, block);
    assert_eq!(store.peek(&r1), Peek::InProgress { chunks: 4 });
    rig.feed(2 * block, 3 * block, block);
    assert_eq!(store.peek(&r1), Peek::Held { bytes: 5 * CHUNK_BYTES as u64 }, "r1 completes in the block where r2 starts");
    assert_eq!(store.peek(&r2), Peek::InProgress { chunks: 1 });
    rig.feed(3 * block, 4 * block, block);
    assert_eq!(store.peek(&r2), Peek::InProgress { chunks: 3 }, "nothing is evicted at b4: r1 held 5 + r2 in progress 3");
    rig.feed(4 * block, 5 * block, block);
    assert_eq!(store.peek(&r2), Peek::InProgress { chunks: 5 });
    assert!(is_held(store, &r1), "held 5 + in progress 5 is exactly full: r1 is still held");
    if take_r1 {
        assert_eq!(held_bytes(store, &r1), ramp_bytes(0, chunks(5) as usize));
    }
    rig.feed(5 * block, 6 * block, block);
    if take_r1 {
        assert_eq!(store.stats().evicted, 0, "r1 was read, so the sixth chunk of r2 evicts nothing");
    } else {
        assert_eq!(store.peek(&r1), Peek::Evicted, "the sixth chunk needs r1's room: it is evicted at b6, not before");
    }
    assert_eq!(store.peek(&r2), Peek::Held { bytes: 6 * CHUNK_BYTES as u64 });
}

#[test]
fn hd_10_a_pipelined_capture_does_not_evict_before_it_needs_memory() {
    pipelined(&CaptureStore::new(10 * CHUNK_BYTES as u64), true);
    pipelined(&CaptureStore::new(10 * CHUNK_BYTES as u64), false);
}

#[test]
fn hd_10_captures_in_progress_over_the_cap_drop_the_one_that_crosses() {
    let cap = 10 * CHUNK_BYTES as u64;
    let store = CaptureStore::new(cap);
    let mut a = Rig::with_store("crossing-a", "a", &store);
    let mut b = Rig::with_store("crossing-b", "b", &store);
    for rig in [&a, &b] {
        rig.env.actions.push(request_in_memory(Value::from(chunks(8)), None));
    }
    let block = chunks(2);
    let (a0, b0) = (0, 100_000);
    for step in 0..4 {
        a.feed(a0 + step * block, a0 + (step + 1) * block, block);
        if step == 2 {
            assert_eq!(store.stats().in_progress, 10);
        }
        b.feed(b0 + step * block, b0 + (step + 1) * block, block);
    }
    assert_eq!(
        store.peek(&b.mem(1)),
        Peek::NotHeld(NotHeld::Needed { bytes: 6 * CHUNK_BYTES as u64, cap }),
        "B's third block would take the captures in progress to 12 of 10; the refusal states B's own 6 chunks"
    );
    assert!(is_held(&store, &a.mem(1)), "A completed and is held");
    assert_eq!(store.stats().held, 8);
    // Both requests finished and both records are whole.
    let (a_written, _) = a.announced();
    let (b_written, _) = b.announced();
    assert_eq!(held_bytes(&store, &a.mem(1)), ramp_bytes(a0 as usize, (a0 + chunks(8)) as usize));
    assert_eq!(a_written[0].artifact.hash, Some(ContentHash::of_bytes(&ramp_bytes(a0 as usize, (a0 + chunks(8)) as usize))));
    let reference = CaptureStore::new(BIG);
    let mut big = Rig::with_store("crossing-b", "b", &reference);
    big.env.actions.push(request_in_memory(Value::from(chunks(8)), None));
    big.feed(b0, b0 + chunks(8), block);
    assert_eq!(b_written[0].artifact, big.announced().0[0].artifact, "B's record is the one a large store gives");
    assert_eq!(b_written[0].artifact.size_bytes, 8 * CHUNK_BYTES as u64);
}

#[test]
fn hd_10_a_request_over_the_cap_is_recorded_and_never_held() {
    let cap = 10 * CHUNK_BYTES as u64;
    let store = CaptureStore::new(cap);
    let mut rig = Rig::with_store("over-cap", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(chunks(1)), None));
    rig.feed(0, chunks(1), chunks(1));
    // One channel: n x 8 bytes over the cap.
    let n = chunks(10) + 1;
    rig.env.actions.push(request_in_memory(Value::from(n), None));
    rig.feed(chunks(1), chunks(1) + n, chunks(2));
    assert_eq!(store.peek(&rig.mem(2)), Peek::NotHeld(NotHeld::Needed { bytes: 11 * CHUNK_BYTES as u64, cap }));
    assert!(is_held(&store, &rig.mem(1)), "the earlier capture is not evicted for a capture that cannot fit");
    // Two channels: n x 2 x 8 bytes over the cap with n well under the one-channel limit.
    let n = chunks(5) + 1;
    rig.env.actions.push(request_in_memory(Value::from(n), None));
    let first = chunks(1) + chunks(10) + 1;
    let block = channel_block(&mut rig.pool, rig.env.sample_clock, first, n as u32, 2, ChannelMask::full(2), BlockFlags::NONE);
    rig.link.publish(block);
    rig.step().unwrap();
    assert_eq!(store.peek(&rig.mem(3)), Peek::NotHeld(NotHeld::Needed { bytes: 11 * CHUNK_BYTES as u64, cap }), "the estimate is n x channels x 8");
    assert!(is_held(&store, &rig.mem(1)));
    let (written, _) = rig.announced();
    assert_eq!(written.len(), 3, "each request is announced all the same");
    assert_eq!(written[2].artifact.size_bytes, n as u64 * 16);

    // The same n at one channel that is exactly the cap is held.
    let store = CaptureStore::new(cap);
    let mut exact = Rig::with_store("exactly-cap", "rec", &store);
    exact.env.actions.push(request_in_memory(Value::from(chunks(10)), None));
    exact.feed(0, chunks(10), chunks(2));
    assert!(is_held(&store, &exact.mem(1)));
}

#[test]
fn hd_14_a_run_without_a_store_refuses_an_in_memory_request() {
    let mut rig = Rig::new("no-store", BTreeMap::new());
    rig.env.actions.push(request_in_memory(Value::from(10), None));
    rig.env.actions.push(request(Value::from(10), None));
    rig.push_ramp(0, 30);
    rig.step().expect("a refused request is an event, not a failure");
    let (written, rejected) = rig.announced();
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0]["action"], json!(1));
    assert_eq!(rejected[0]["reason"], "HD-14: this Run holds no capture in memory; ask sink.capture without sink.in_memory");
    assert_eq!(written.len(), 1, "the file request is served");
    assert_eq!(written[0].action, Some(ActionId(2)));
    assert_ramp(&written[0].artifact, 0, 10);
    assert_eq!(*rig.env.routes.lock().unwrap(), [(REQUEST_REJECTED.to_owned(), Some(ActionId(1))), (CAPTURE_WRITTEN.to_owned(), Some(ActionId(2)))], "the refusal is an answer under the request's id");
}

#[test]
fn hd_14_a_bad_in_memory_value_is_an_event_not_a_failure() {
    let store = CaptureStore::new(BIG);
    let mut rig = Rig::with_store("bad-memory-values", "rec", &store);
    for value in [Value::from(0), Value::from(-1), Value::Scalar(ezsdr_kernel::spec::Scalar::Bool(true)), Value::num(1.0).unwrap(), Value::from("x".to_owned())] {
        rig.env.actions.push(request_in_memory(value, None));
    }
    assert!(rig.step().expect("bad values are rejected events"));
    let (written, rejected) = rig.announced();
    assert!(written.is_empty());
    assert_eq!(rejected.len(), 5);
    assert!(rejected.iter().all(|payload| payload["reason"] == "HD-14: a capture takes 1 sample or more (sink.capture_samples, a positive Int)"));
    assert_eq!(rig.env.routes.lock().unwrap().iter().map(|route| route.1).collect::<Vec<_>>(), (1..=5).map(|n| Some(ActionId(n))).collect::<Vec<_>>(), "each refusal is answered under its own id");
    store.quiesce();
    assert_eq!(store.stats().refill_allocs, 0, "a refused request does not arm the store");
    rig.env.actions.push(request_in_memory(Value::from(5), None));
    rig.feed(0, 5, 5);
    assert!(is_held(&store, &rig.mem(6)), "the Sink goes on");
}

#[test]
fn hd_09_an_output_param_for_a_capture_in_memory_is_refused_at_prepare() {
    let temp = TempDir::new("params-in-memory");
    let env = Environment::new();
    let link = Arc::new(TestLink::new(BackPressure::DropOldest, 4));
    let mut sink = CaptureSink::from_binding(&binding(temp.path(), false, None)).expect("valid binding").with_store(CaptureStore::new(BIG));
    let params = BTreeMap::from([(key(CAPTURE_IN_MEMORY), Value::from(10))]);
    let error = sink.prepare(&fragment(params), env.context(vec![attached("rec", "in", Endpoint::StreamIn(link))])).expect_err("a capture in memory is a request, not a param");
    assert!(error.to_string().contains("HD-9: params may contain only sink.capture_samples"), "{error}");
}

#[test]
fn hd_11_a_stop_discards_unstarted_in_memory_requests() {
    let store = CaptureStore::new(BIG);
    let mut rig = Rig::with_store("stop-discards", "rec", &store);
    for n in [100, 20, 20] {
        rig.env.actions.push(request_in_memory(Value::from(n), None));
    }
    rig.push_ramp(0, 5);
    rig.step().unwrap();
    rig.env.actions.push(Action::Stop { target: own() });
    rig.step().unwrap();
    let (written, rejected) = rig.announced();
    assert_eq!(written.len(), 1);
    assert!(written[0].artifact.partial);
    assert_eq!(written[0].artifact.size_bytes, 5 * 8);
    assert_eq!(held_bytes(&store, &rig.mem(1)), ramp_bytes(0, 5));
    assert_eq!(
        rejected.iter().map(|p| (p["action"].clone(), p["reason"].clone())).collect::<Vec<_>>(),
        [(json!(2), json!("HD-11: discarded by a Stop for the Sink")), (json!(3), json!("HD-11: discarded by a Stop for the Sink"))]
    );
    for n in [2, 3] {
        assert_eq!(store.peek(&rig.mem(n)), Peek::Absent, "a discarded request leaves no entry");
    }
    rig.env.actions.push(request_in_memory(Value::from(4), None));
    rig.feed(5, 9, 4);
    assert_eq!(held_bytes(&store, &rig.mem(5)), ramp_bytes(5, 9), "a later request is served (the Stop was Action 4)");
}

#[test]
fn hd_13_stop_finishes_an_in_memory_capture_as_partial() {
    for mode in [StopMode::Orderly, StopMode::Abort] {
        let store = CaptureStore::new(BIG);
        let mut rig = Rig::with_store("stop-partial", "rec", &store);
        rig.env.actions.push(request_in_memory(Value::from(1_000), None));
        rig.feed(0, 300, 100);
        assert_eq!(store.peek(&rig.mem(1)), Peek::InProgress { chunks: 1 });
        let artifacts = rig.stop(mode);
        assert_eq!(artifacts.len(), 1);
        assert!(artifacts[0].partial);
        assert!(artifacts[0].uri.ends_with("/rec/capture_1"), "{}", artifacts[0].uri);
        assert_eq!(artifacts[0].hash, Some(ContentHash::of_bytes(&ramp_bytes(0, 300))));
        assert_eq!(store.stats().in_progress, 0, "stop moved the bytes out of progress");
        assert_eq!(held_bytes(&store, &rig.mem(1)), ramp_bytes(0, 300));
        rig.sink.cleanup();
        rig.sink.cleanup();
    }
}

#[test]
fn hd_10_a_contract_change_finishes_an_in_memory_capture_partial() {
    let store = CaptureStore::new(BIG);
    let mut rig = Rig::with_store("contract-change", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(100), None));
    rig.env.actions.push(request_in_memory(Value::from(2), None));
    rig.push_ramp(0, 4);
    rig.step().unwrap();
    let block = sc16_block(&mut rig.pool, rig.env.sample_clock, 4, 4, 1);
    rig.link.publish(block);
    rig.step().unwrap();
    let (written, _) = rig.announced();
    assert_eq!(written.len(), 2);
    assert!(written[0].artifact.partial, "the cf32 capture ends at the contract change");
    assert_eq!(held_bytes(&store, &rig.mem(1)), ramp_bytes(0, 4), "its bytes are the cf32 samples only");
    assert!(!written[1].artifact.partial, "the next request takes the sc16 block");
    assert_eq!(held_bytes(&store, &rig.mem(2)), sc16_bytes(0, 2, 1));
}

/// A block of `channels` sc16 channels: sample `i` of channel `c` is I = i, Q = c (as `hd_15_an_sc16_capture_is_ci16_le` writes).
fn sc16_block(pool: &mut HostPool, domain: ClockDomainId, first: i64, len: u32, channels: u16) -> BlockRef {
    let len_usize = len as usize;
    let bytes = pool.fill(len_usize * channels as usize * 4, |buf| {
        for c in 0..channels as usize {
            for i in 0..len_usize {
                let at = (c * len_usize + i) * 4;
                buf[at..at + 2].copy_from_slice(&(i as i16).to_le_bytes());
                buf[at + 2..at + 4].copy_from_slice(&(c as i16).to_le_bytes());
            }
        }
    });
    let header = BlockHeader {
        first_sample_time: TimePoint::new(domain, first),
        len,
        channels,
        direction: Direction::Rx,
        valid: ChannelMask::full(channels),
        flags: BlockFlags::NONE,
        lost: None,
        contract: DataContractId::parse("ezsdr.stream.sc16").expect("sc16 contract"),
    };
    BlockRef::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, 4).expect("sc16 block"))
}

/// What a capture of samples `from..to` of an sc16 block holds, interleaved by sample then channel.
fn sc16_bytes(from: usize, to: usize, channels: usize) -> Vec<u8> {
    (from..to).flat_map(|i| (0..channels).flat_map(move |c| [(i as i16).to_le_bytes(), (c as i16).to_le_bytes()].concat())).collect()
}

/// What a capture of samples `from..to` of a cf32 `channel_block` holds: `(first + i, c)` for each channel, interleaved.
fn cf32_channel_bytes(first: i64, from: usize, to: usize, channels: usize) -> Vec<u8> {
    (from..to).flat_map(|i| (0..channels).flat_map(move |c| [((first + i as i64) as f32).to_le_bytes(), (c as f32).to_le_bytes()].concat())).collect()
}

#[test]
fn hd_16_an_in_memory_capture_is_announced_after_the_store_has_it_and_outside_the_lock() {
    // Each announcement is checked from inside `emit_answer`: the store's mutex is free, and the key is already Held or recorded as not held.
    fn observed(cap: u64, fail_after: Option<u64>, stop_early: bool) -> Vec<(bool, Peek)> {
        let store = CaptureStore::new(cap);
        // No refill thread: it could hold the store's lock while the hook probes it, and a probe cannot tell that from the Sink's own hold.
        store.inject_spawn_failure();
        if let Some(after) = fail_after {
            store.inject_alloc_failure(after);
        }
        let mut rig = Rig::with_store(&format!("announce-{cap}-{fail_after:?}-{stop_early}"), "rec", &store);
        let seen: Arc<Mutex<Vec<(bool, Peek)>>> = Arc::default();
        {
            let (store, seen) = (store.clone(), seen.clone());
            *rig.env.hook.lock().unwrap() = Some(Box::new(move |event: &Event| {
                if event.kind.as_str() == CAPTURE_WRITTEN {
                    let written: CaptureWrittenPayload = serde_json::from_value(event.payload.clone()).unwrap();
                    // A locked store must fail the test, not hang it: `peek` takes the lock, so it runs only after the probe said free.
                    let unlocked = store.is_unlocked();
                    let peek = if unlocked { store.peek(&MemKey::parse(&written.artifact.uri).expect("a mem: URI")) } else { Peek::Absent };
                    seen.lock().unwrap().push((unlocked, peek));
                }
            }));
        }
        rig.env.actions.push(request_in_memory(Value::from(if stop_early { 100 } else { 10 }), None));
        rig.feed(0, if stop_early { 5 } else { 10 }, 5);
        if stop_early {
            rig.env.actions.push(Action::Stop { target: own() });
            rig.step().unwrap();
        }
        seen.lock().unwrap().clone()
    }
    let routes_of_held = observed(BIG, None, false);
    assert_eq!(routes_of_held, vec![(true, Peek::Held { bytes: 80 })]);
    let partial = observed(BIG, None, true);
    assert_eq!(partial, vec![(true, Peek::Held { bytes: 40 })], "a capture finished by a Stop is announced after the store holds it");
    let never = observed(0, None, false);
    assert!(never[0].0 && matches!(never[0].1, Peek::NotHeld(NotHeld::Needed { .. })), "{never:?}");
    let late = observed(BIG, Some(0), false);
    assert!(late[0].0 && matches!(late[0].1, Peek::NotHeld(NotHeld::Allocation { .. })), "{late:?}");
    // The announcement is the request's answer (RS-34b).
    let store = CaptureStore::new(BIG);
    let mut rig = Rig::with_store("announce-route", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(4), None));
    rig.feed(0, 4, 4);
    assert_eq!(*rig.env.routes.lock().unwrap(), [(CAPTURE_WRITTEN.to_owned(), Some(ActionId(1)))]);
}

#[test]
fn hd_10_a_channel_count_or_width_change_mid_capture_grows_the_held_bytes() {
    // (1) One cf32 capture over a one-channel and then a two-channel block: the held bytes are both, interleaved as the file's would be.
    let store = CaptureStore::new(BIG);
    let mut rig = Rig::with_store("channels-grow", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(10), None));
    let first = channel_block(&mut rig.pool, rig.env.sample_clock, 0, 4, 1, ChannelMask::full(1), BlockFlags::NONE);
    rig.link.publish(first);
    rig.step().unwrap();
    let second = channel_block(&mut rig.pool, rig.env.sample_clock, 4, 6, 2, ChannelMask::full(2), BlockFlags::NONE);
    rig.link.publish(second);
    rig.step().unwrap();
    let (written, _) = rig.announced();
    let expected = [cf32_channel_bytes(0, 0, 4, 1), cf32_channel_bytes(4, 0, 6, 2)].concat();
    let bytes = held_bytes(&store, &rig.mem(1));
    assert_eq!(bytes, expected);
    assert_eq!(bytes.len(), 4 * 8 + 6 * 16);
    assert_eq!((written[0].artifact.size_bytes, written[0].artifact.hash.clone()), (expected.len() as u64, Some(ContentHash::of_bytes(&expected))));
    assert_eq!(written[0].artifact.continuity.len(), 2, "one continuity map per channel count");

    // (2) A capture on sc16 only: four bytes a sample in the estimate and in the interleave. Cap one chunk, n x 1 x 4 = one chunk.
    let store = CaptureStore::new(CHUNK_BYTES as u64);
    let mut rig = Rig::with_store("sc16-only", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(CHUNK_SAMPLES * 2), None));
    let block = sc16_block(&mut rig.pool, rig.env.sample_clock, 0, (CHUNK_SAMPLES * 2) as u32, 1);
    rig.link.publish(block);
    rig.step().unwrap();
    assert_eq!(held_bytes(&store, &rig.mem(1)), sc16_bytes(0, (CHUNK_SAMPLES * 2) as usize, 1), "sc16 counts four bytes a sample: the capture fits one chunk");
    let store = CaptureStore::new(BIG);
    let mut rig = Rig::with_store("sc16-two-channels", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(6), None));
    let block = sc16_block(&mut rig.pool, rig.env.sample_clock, 0, 6, 2);
    rig.link.publish(block);
    rig.step().unwrap();
    assert_eq!(held_bytes(&store, &rig.mem(1)), sc16_bytes(0, 6, 2), "two sc16 channels interleave sample by sample");

    // (3) A cap that fits only the first part: the capture is dropped at the second block, its record is unchanged.
    let cap = 2 * CHUNK_BYTES as u64;
    let store = CaptureStore::new(cap);
    let mut rig = Rig::with_store("channels-over-cap", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(CHUNK_SAMPLES * 2), None));
    let first = channel_block(&mut rig.pool, rig.env.sample_clock, 0, CHUNK_SAMPLES as u32, 1, ChannelMask::full(1), BlockFlags::NONE);
    rig.link.publish(first);
    rig.step().unwrap();
    assert_eq!(store.peek(&rig.mem(1)), Peek::InProgress { chunks: 1 }, "held at its first block: n x 1 channel x 8 fits");
    let second = channel_block(&mut rig.pool, rig.env.sample_clock, CHUNK_SAMPLES, CHUNK_SAMPLES as u32, 2, ChannelMask::full(2), BlockFlags::NONE);
    rig.link.publish(second);
    rig.step().unwrap();
    assert_eq!(store.peek(&rig.mem(1)), Peek::NotHeld(NotHeld::Needed { bytes: 3 * CHUNK_BYTES as u64, cap }), "the transition is checked at the second block");
    let (written, _) = rig.announced();
    assert_eq!(written[0].artifact.size_bytes, CHUNK_BYTES as u64 + 2 * CHUNK_BYTES as u64, "the record counts every byte");
    let all = [cf32_channel_bytes(0, 0, CHUNK_SAMPLES as usize, 1), cf32_channel_bytes(CHUNK_SAMPLES, 0, CHUNK_SAMPLES as usize, 2)].concat();
    assert_eq!(written[0].artifact.hash, Some(ContentHash::of_bytes(&all)), "the hash covers the bytes the store dropped too");
    assert_eq!(written[0].artifact.continuity.len(), 2, "and so does the continuity");
}

#[test]
fn hd_10_identical_captures_are_two_entries() {
    let store = CaptureStore::new(BIG);
    let mut rig = Rig::with_store("identical", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(10), None));
    rig.env.actions.push(request_in_memory(Value::from(10), None));
    // Two blocks of the same silent samples.
    let bytes: Vec<u8> = vec![0; 80];
    for first in [0_i64, 10] {
        let header = BlockHeader {
            first_sample_time: TimePoint::new(rig.env.sample_clock, first),
            len: 10,
            channels: 1,
            direction: Direction::Rx,
            valid: ChannelMask::full(1),
            flags: BlockFlags::NONE,
            lost: None,
            contract: DataContractId::parse("ezsdr.stream.cf32").unwrap(),
        };
        rig.link.publish(BlockRef::new(SampleBlock::new_host(header, HOST_MEMORY, bytes.clone().into(), 8).unwrap()));
    }
    rig.step().unwrap();
    let (written, _) = rig.announced();
    assert_eq!(written[0].artifact.hash, written[1].artifact.hash, "identical samples, identical hashes");
    assert_ne!(written[0].artifact.uri, written[1].artifact.uri);
    assert_eq!(held_bytes(&store, &rig.mem(1)), bytes);
    assert_eq!(held_bytes(&store, &rig.mem(2)), bytes, "two keys, not one content-addressed entry");
}

#[test]
fn hd_15_an_in_memory_capture_has_no_metadata() {
    let store = CaptureStore::new(BIG);
    let mut rig = Rig::with_store("no-metadata", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(10), None));
    rig.feed(0, 10, 10);
    for extension in [".sigmf-data", ".sigmf-meta", ".partial"] {
        assert_eq!(data_files(rig._temp.path(), extension), 0, "a capture in memory has no {extension} file");
    }
}

#[test]
fn hd_10_the_sink_arms_the_refill_only_for_an_accepted_in_memory_request() {
    // A file request, refused values and a Run with no store arm nothing.
    let store = CaptureStore::new(BIG);
    let mut rig = Rig::with_store("arm-nothing", "rec", &store);
    rig.env.actions.push(request(Value::from(5), None));
    rig.env.actions.push(request_in_memory(Value::from(0), None));
    rig.env.actions.push(request_in_memory(Value::Scalar(ezsdr_kernel::spec::Scalar::Bool(true)), None));
    rig.push_ramp(0, 10);
    rig.step().unwrap();
    store.quiesce();
    assert_eq!(store.stats().refill_allocs, 0);
    let bare = Rig::new("arm-no-store", BTreeMap::new());
    drop(bare);
    // An accepted request arms: the reserve is min(256, cap chunks).
    rig.env.actions.push(request_in_memory(Value::from(5), None));
    rig.step().unwrap();
    store.quiesce();
    assert_eq!(store.stats().refill_allocs, 256);
    let small = CaptureStore::new(10 * CHUNK_BYTES as u64);
    let mut rig = Rig::with_store("arm-small", "rec", &small);
    rig.env.actions.push(request_in_memory(Value::from(5), None));
    rig.step().unwrap();
    small.quiesce();
    assert_eq!(small.stats().refill_allocs, 10, "min(256, the effective capacity)");
}

#[test]
fn hd_10_the_estimate_is_checked_for_samples_times_channels_times_width() {
    // i64::MAX samples on a two-channel block: the product saturates, nothing panics, the capture is never held, and the request runs on until it is cut.
    let cap = 4 * CHUNK_BYTES as u64;
    let store = CaptureStore::new(cap);
    let mut rig = Rig::with_store("estimate-saturates", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(i64::MAX), None));
    let block = channel_block(&mut rig.pool, rig.env.sample_clock, 0, 100, 2, ChannelMask::full(2), BlockFlags::NONE);
    rig.link.publish(block);
    rig.step().unwrap();
    assert_eq!(store.peek(&rig.mem(1)), Peek::NotHeld(NotHeld::Needed { bytes: u64::MAX, cap }));
    let artifacts = rig.stop(StopMode::Orderly);
    assert!(artifacts[0].partial);
    assert_eq!(artifacts[0].size_bytes, 100 * 16);
    // The same capture in a file, which has no estimate.
    let mut rig = Rig::new("estimate-saturates-file", BTreeMap::new());
    rig.env.actions.push(request(Value::from(i64::MAX), None));
    let block = channel_block(&mut rig.pool, rig.env.sample_clock, 0, 100, 2, ChannelMask::full(2), BlockFlags::NONE);
    rig.link.publish(block);
    rig.step().unwrap();
    let reference = rig.stop(StopMode::Orderly);
    assert_eq!(
        (&artifacts[0].hash, artifacts[0].size_bytes, artifacts[0].partial, &artifacts[0].marks, &artifacts[0].continuity),
        (&reference[0].hash, reference[0].size_bytes, reference[0].partial, &reference[0].marks, &reference[0].continuity),
        "the record is the one the same capture in a file gives"
    );
    // An ordinary n on four sc16 channels: n x 4 x 4 bytes, exactly one chunk.
    let store = CaptureStore::new(CHUNK_BYTES as u64);
    let mut rig = Rig::with_store("estimate-sc16", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(CHUNK_SAMPLES / 2), None));
    let block = sc16_block(&mut rig.pool, rig.env.sample_clock, 0, (CHUNK_SAMPLES / 2) as u32, 4);
    rig.link.publish(block);
    rig.step().unwrap();
    assert!(is_held(&store, &rig.mem(1)), "four channels of sc16 are 16 bytes a sample");
    // Two channels: the estimate n x 2 x 8 needs 11 chunks of a 10-chunk capacity, though n x 8 would fit; a first block of 100 samples shows only the estimate refusing it.
    let store = CaptureStore::new(10 * CHUNK_BYTES as u64);
    let mut rig = Rig::with_store("estimate-channels", "rec", &store);
    rig.env.actions.push(request_in_memory(Value::from(chunks(5) + 1), None));
    let block = channel_block(&mut rig.pool, rig.env.sample_clock, 0, 100, 2, ChannelMask::full(2), BlockFlags::NONE);
    rig.link.publish(block);
    rig.step().unwrap();
    assert_eq!(store.peek(&rig.mem(1)), Peek::NotHeld(NotHeld::Needed { bytes: 11 * CHUNK_BYTES as u64, cap: 10 * CHUNK_BYTES as u64 }), "the estimate counts the channels");
}

// ---------------------------------------------------------------- HD-11: a device-paced step takes a bounded number of blocks (#141 step 2)

const BLOCK: u32 = 100;

/// The blocks a scenario queues: `count` of `len` samples from tick 0; every `carry_every`-th carries one dropped block; blocks at `gap_at` follow a gap of 3 lost samples.
struct Blocks {
    count: usize,
    len: u32,
    carry_every: usize,
    gap_at: Vec<usize>,
}

impl Blocks {
    fn new(count: usize) -> Blocks {
        Blocks { count, len: BLOCK, carry_every: 0, gap_at: Vec::new() }
    }
}

impl Rig {
    /// Queues `blocks` from index `from` without stepping.
    fn queue_blocks(&mut self, from: usize, blocks: &Blocks) {
        for i in from..from + blocks.count {
            let (flags, lost) = if blocks.gap_at.contains(&i) { (BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(3)) } else { (BlockFlags::NONE, None) };
            // A gap of 3 lost samples shifts every block from `gap_at` on.
            let first = i as i64 * i64::from(blocks.len) + 3 * blocks.gap_at.iter().filter(|gap| **gap <= i).count() as i64;
            let block = ramp_block(&mut self.pool, self.env.sample_clock, first, first as f32, blocks.len, flags, lost);
            let carry = if blocks.carry_every > 0 && (i + 1) % blocks.carry_every == 0 { DropCarry { flags: BlockFlags::NONE, lost: None, blocks: 1 } } else { DropCarry::default() };
            self.link.publish_with_carry(block, carry);
        }
    }

    /// Steps until a step reports no progress; returns (receives so far, progressed) per step.
    fn settle(&mut self) -> Vec<(u64, bool)> {
        let mut log = Vec::new();
        loop {
            let progressed = self.step().expect("step succeeds");
            log.push((self.link.received(), progressed));
            if !progressed {
                return log;
            }
            assert!(log.len() < 10_000, "a step that never stops progressing");
        }
    }

    /// Re-prepares the Sink in `class`, with its link and a feed of `capacity` blocks.
    fn reprepare(&mut self, class: ExecutionClass, capacity: u32) {
        self.env.class = class;
        let attached = attached(self.output, "in", Endpoint::StreamIn(self.link.clone()));
        self.sink.prepare(&fragment_with(self.output, BTreeMap::new(), capacity), self.env.context(vec![attached])).expect("valid prepare");
    }
}

/// The artifacts `rig` records for `actions` and `blocks` with every block queued before the first step, run to quiescence.
fn drive(mut rig: Rig, actions: Vec<Action>, blocks: &Blocks) -> Vec<ArtifactRef> {
    for action in actions {
        rig.env.actions.push(action);
    }
    rig.queue_blocks(0, blocks);
    rig.settle();
    rig.stop(StopMode::Orderly)
}

/// The record a capture leaves, without where its file lies.
fn same_record(got: &[ArtifactRef], want: &[ArtifactRef]) {
    assert_eq!(got.len(), want.len());
    for (g, w) in got.iter().zip(want) {
        assert_eq!((&g.id, &g.hash, g.size_bytes, g.partial, &g.continuity), (&w.id, &w.hash, w.size_bytes, w.partial, &w.continuity));
    }
}

/// What a Simulation-class Rig (one unbounded step) records for the same blocks (the reference `same_record` compares with).
fn unbounded_reference(name: &str, params: BTreeMap<Key, Value>, blocks: &Blocks) -> Vec<ArtifactRef> {
    drive(Rig::with_link(name, params, BackPressure::DropOldest, blocks.count.max(1)), Vec::new(), blocks)
}

const PACED: [ExecutionClass; 1] = [ExecutionClass::Hardware];

#[test]
fn hd_11_a_device_paced_step_takes_at_most_n_blocks_and_the_capture_equals_the_unbounded_one() {
    let steps = |k: usize| -> Vec<(u64, bool)> {
        match k {
            53 => vec![(16, true), (32, true), (48, true), (53, true), (53, false)],
            17 => vec![(16, true), (17, true), (17, false)],
            16 => vec![(16, true), (16, false)],
            _ => vec![(15, true), (15, false)],
        }
    };
    for class in PACED {
        for k in [15, 16, 17, 53] {
            let n = k as i64 * i64::from(BLOCK);
            let blocks = Blocks { carry_every: 5, ..Blocks::new(k) };
            let mut rig = Rig::paced(&format!("hd11-s1-{k}-{class:?}"), sample_count(n), 64, class);
            rig.queue_blocks(0, &blocks);
            assert_eq!(rig.settle(), steps(k), "K = {k}, {class:?}");
            assert_eq!(rig.link.drops(), 0);
            let got = rig.stop(StopMode::Orderly);
            assert!(!got[0].partial);
            same_record(&got, &unbounded_reference(&format!("hd11-s1-ref-{k}"), sample_count(n), &blocks));
        }
    }
    // No capture at all: the bound still applies, and blocks are taken in order.
    let mut rig = Rig::paced("hd11-s1-idle", BTreeMap::new(), 64, ExecutionClass::Hardware);
    rig.queue_blocks(0, &Blocks::new(40));
    let clock = rig.env.sample_clock;
    rig.step().unwrap();
    assert_eq!((rig.link.received(), rig.link.front_tick(clock)), (16, Some(1_600)));
    rig.step().unwrap();
    assert_eq!((rig.link.received(), rig.link.front_tick(clock)), (32, Some(3_200)));
}

#[test]
fn hd_11_a_stepped_class_takes_every_queued_block_in_one_step() {
    let blocks = Blocks::new(80);
    let want = unbounded_reference("hd11-s2-ref", sample_count(8_000), &blocks);
    for class in [ExecutionClass::Simulation, ExecutionClass::RealtimeEmulation] {
        let mut rig = Rig::paced(&format!("hd11-s2-{class:?}"), sample_count(8_000), 128, class);
        rig.queue_blocks(0, &blocks);
        assert!(rig.step().unwrap());
        assert_eq!((rig.link.received(), rig.link.queued()), (80, 0), "{class:?}");
        assert!(!rig.step().unwrap());
        same_record(&rig.stop(StopMode::Orderly), &want);
    }
    // A Sink prepared device-paced and then Simulation takes everything: the bound is not left over from the earlier prepare.
    let mut rig = Rig::paced("hd11-s2-reprepare", BTreeMap::new(), 128, ExecutionClass::Hardware);
    rig.stop(StopMode::Abort);
    rig.reprepare(ExecutionClass::Simulation, 128);
    rig.queue_blocks(0, &blocks);
    rig.step().unwrap();
    assert_eq!(rig.link.received(), 80);
}

#[test]
fn hd_11_two_over_budget_sinks_record_overlapping_spans() {
    // Both links start with 64 blocks; every receive on either link publishes 2 new blocks to both (a producer that outruns each Sink), until T blocks exist.
    const T: i64 = 4_000;
    const SEED: i64 = 64;
    let n = T * i64::from(BLOCK);
    let mut a = Rig::paced("hd11-s3-a", sample_count(n), 64, ExecutionClass::Hardware);
    let mut b = Rig::paced("hd11-s3-b", sample_count(n), 64, ExecutionClass::Hardware);
    let clock = a.env.sample_clock;
    assert_eq!(clock, b.env.sample_clock);
    let links = [a.link.clone(), b.link.clone()];
    let pool = Mutex::new(HostPool::new(1_000));
    let next = Arc::new(AtomicU64::new(0));
    let produce = {
        let next = next.clone();
        Arc::new(move |count: usize| {
            for _ in 0..count {
                let i = next.fetch_add(1, Ordering::SeqCst) as i64;
                if i >= T {
                    return;
                }
                let block = ramp_block(&mut pool.lock().unwrap(), clock, i * 100, (i * 100) as f32, BLOCK, BlockFlags::NONE, None);
                for link in &links {
                    link.publish(block.clone());
                }
            }
        })
    };
    produce(SEED as usize);
    for rig in [&a, &b] {
        let produce = produce.clone();
        *rig.link.on_receive.lock().unwrap() = Some(Box::new(move |_| produce(2)));
    }
    // The first pass: A takes 16 and leaves more; B then takes 16 from a link that A's receives pushed forward by 32 blocks.
    a.step().unwrap();
    assert_eq!(a.link.received(), 16, "A takes N, not its whole link");
    assert!(a.link.queued() > 0);
    assert_eq!(b.link.front_tick(clock), Some(32 * 100), "A's 16 receives published 32 blocks to B's 64-block link");
    b.step().unwrap();
    assert_eq!(b.link.received(), 16, "B receives while A still has queued data");
    loop {
        let (pa, pb) = (a.step().unwrap(), b.step().unwrap());
        if !pa && !pb {
            break;
        }
    }
    // The hooks hold the producer, which holds both links: cut the cycle.
    for rig in [&a, &b] {
        *rig.link.on_receive.lock().unwrap() = None;
    }
    let ledgers: Vec<Vec<TimePoint>> = [&a, &b].iter().map(|rig| rig.link.evicted.lock().unwrap().clone()).collect();
    let spans: Vec<(i64, i64, u64, u64)> = [&mut a, &mut b]
        .into_iter()
        .zip(&ledgers)
        .map(|(rig, evicted)| {
            let artifacts = rig.stop(StopMode::Orderly);
            let map = &artifacts[0].continuity[0];
            let (first, end) = (map.first.ticks_in(clock).unwrap(), map.end.ticks_in(clock).unwrap());
            let recorded = artifacts[0].size_bytes / 8;
            let lost: u64 = map.gaps.iter().map(|gap| gap.len).sum();
            // Conservation: every sample between the first and the end is recorded or inside a gap, and every block the link evicted after the capture's first sample is one gap block.
            assert_eq!(recorded + lost, (end - first) as u64);
            let dropped_blocks: u32 = map.gaps.iter().map(|gap| gap.link_dropped).sum();
            let expected = evicted.iter().filter(|t| t.ticks_in(clock).unwrap() >= first).count();
            assert_eq!(dropped_blocks as usize, expected, "the carry of every evicted block is on a gap");
            (first, end, recorded, lost)
        })
        .collect();
    let [(a_first, a_end, a_rec, a_lost), (b_first, b_end, b_rec, b_lost)] = spans[..] else { unreachable!() };
    assert!(a_first < 100 * i64::from(BLOCK) && b_first < 100 * i64::from(BLOCK), "both captures start within the first 100 blocks");
    let overlap = a_end.min(b_end) - a_first.max(b_first);
    assert!(overlap as f64 / (a_end - a_first).min(b_end - b_first) as f64 >= 0.9, "the spans overlap");
    assert!(a_rec.min(b_rec) as f64 >= 0.25 * n as f64, "each recorded a share: {a_rec} and {b_rec} of {n}");
    assert!(a_lost.min(b_lost) as f64 / a_lost.max(b_lost) as f64 >= 0.5, "the loss is shared: {a_lost} and {b_lost}");
}

#[test]
fn hd_11_an_action_is_handled_before_blocks_in_a_step_with_a_backlog() {
    let mut rig = Rig::paced("hd11-s4a", BTreeMap::new(), 64, ExecutionClass::Hardware);
    rig.queue_blocks(0, &Blocks::new(48));
    rig.env.actions.push(request(Value::from(16 * i64::from(BLOCK)), None));
    rig.step().unwrap();
    assert_eq!(rig.link.received(), 16);
    // The sweep (the Action, then None) happened before receive #1.
    assert_eq!(*rig.env.actions.2.lock().unwrap(), [(true, 0), (false, 0)]);
    rig.settle();
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 1);
    assert!(!artifacts[0].partial);
    assert_ramp(&artifacts[0], 0, 1_600);
}

#[test]
fn hd_11_a_stop_then_a_request_with_a_backlog_starts_after_the_queued_blocks() {
    let blocks = Blocks { carry_every: 5, ..Blocks::new(17) };
    // The scenario up to the Stop, on `rig`: capture A recorded two blocks, B waits behind it, 17 blocks are queued.
    let up_to_stop = |rig: &mut Rig| {
        rig.queue_blocks(0, &Blocks::new(2));
        rig.step().unwrap();
        rig.env.actions.push(request(Value::from(300), None));
        rig.step().unwrap();
        rig.queue_blocks(2, &blocks);
        rig.env.actions.push(Action::Stop { target: own() });
    };
    let mut reference = Rig::with_link("hd11-s4b-ref", sample_count(10_000), BackPressure::DropOldest, 64);
    up_to_stop(&mut reference);
    reference.settle();
    let want = reference.stop(StopMode::Orderly);

    let mut rig = Rig::paced("hd11-s4b", sample_count(10_000), 64, ExecutionClass::Hardware);
    up_to_stop(&mut rig);
    let before = rig.link.received();
    rig.step().unwrap();
    // A is finalised from its two-block prefix with the whole carry of the queued blocks; B is rejected under its own ActionId; the step took every queued block.
    assert_eq!(rig.link.received() - before, 17);
    assert_eq!(rig.link.queued(), 0);
    assert!(rig.env.routes.lock().unwrap().contains(&(REQUEST_REJECTED.to_owned(), Some(ActionId(1)))), "B is answered under its id");
    let (written, _) = rig.announced();
    assert_eq!(written.len(), 1);
    assert!(written[0].artifact.partial);
    assert_eq!(written[0].artifact.size_bytes, 2 * 100 * 8, "A holds its prefix and none of the queued blocks");
    let carried: u32 = written[0].artifact.continuity[0].gaps.iter().map(|gap| gap.link_dropped).sum();
    assert_eq!(carried, 3, "the carries of queued blocks 5, 10 and 15 are A's trailing carry");
    assert_eq!(written[0].artifact.continuity, want[0].continuity);
    // C starts on the first block published after the Stop (HD-10: the next delivered sample).
    rig.env.actions.push(request(Value::from(100), None));
    rig.step().unwrap();
    rig.queue_blocks(19, &Blocks::new(1));
    rig.settle();
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 2);
    assert_ramp(&artifacts[1], 1_900, 100);
}

/// Publishes block `i` (a ramp of `BLOCK` samples) to `rig`'s link.
fn publish_ramp(rig: &mut Rig, i: i64, flags: BlockFlags, lost: Option<u64>) -> PublishOutcome {
    let block = ramp_block(&mut rig.pool, rig.env.sample_clock, i * 100, (i * 100) as f32, BLOCK, flags, lost);
    rig.link.publish(block)
}

/// DropNewest, 64 blocks: A is recording (block 0); block 65 (a restart that lost 50) is dropped into the tail, and block 66 is queued carrying it. The Stop for A is not yet pushed.
fn rig_before_a_targeted_stop(name: &str, class: ExecutionClass) -> Rig {
    let mut rig = Rig::build(name, "rec", sample_count(10_000), BackPressure::DropNewest, 64, None, class, 64);
    publish_ramp(&mut rig, 0, BlockFlags::NONE, None);
    rig.step().unwrap();
    for i in 1..=64 {
        assert_eq!(publish_ramp(&mut rig, i, BlockFlags::NONE, None), PublishOutcome::Accepted);
    }
    assert_eq!(publish_ramp(&mut rig, 65, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(50)), PublishOutcome::DroppedNewest);
    rig.step().unwrap();
    assert_eq!(rig.link.received(), if class == ExecutionClass::Hardware { 17 } else { 65 }, "the second step took 16 (paced) or every block (Simulation)");
    assert_eq!(publish_ramp(&mut rig, 66, BlockFlags::NONE, None), PublishOutcome::Accepted);
    rig
}

#[test]
fn hd_11_a_targeted_stop_leaves_no_queued_block_without_its_carry() {
    let mut rig = rig_before_a_targeted_stop("hd11-s4c", ExecutionClass::Hardware);
    let publish = |rig: &mut Rig, i: i64| publish_ramp(rig, i, BlockFlags::NONE, None);
    rig.env.actions.push(Action::Stop { target: own() });
    rig.step().unwrap();
    // The Stop took the link's carry for A; no block that lost its carry to it stays queued for a later capture.
    assert_eq!(rig.link.queued(), 0, "the Stop's step discards every queued block");
    let (written, _) = rig.announced();
    let gaps = &written[0].artifact.continuity[0].gaps;
    assert_eq!(gaps.iter().map(|gap| gap.link_dropped).sum::<u32>(), 1);
    assert_eq!((gaps[0].lost, gaps[0].cause), (Some(50), ezsdr_kernel::stream::GapCause::OverflowRestart {}));
    // C records only blocks published after the Stop: no gap is left unattributed.
    rig.env.actions.push(request(Value::from(200), None));
    rig.step().unwrap();
    publish(&mut rig, 67);
    publish(&mut rig, 68);
    rig.settle();
    // The Stop's drain was for that step only: the next step is bounded again.
    for i in 69..109 {
        publish(&mut rig, i);
    }
    let before = rig.link.received();
    rig.step().unwrap();
    assert_eq!(rig.link.received() - before, 16);
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 2);
    assert_ramp(&artifacts[1], 6_700, 200);
    assert!(artifacts[1].continuity[0].gaps.is_empty());
}

#[test]
fn hd_11_a_request_in_the_stops_own_step_records_no_block_queued_before_the_stop() {
    for class in [ExecutionClass::Hardware, ExecutionClass::Simulation] {
        let mut rig = rig_before_a_targeted_stop(&format!("hd11-s4d-{class:?}"), class);
        // [Stop, request C] in one step: C must not start on block 66, whose carry the Stop took.
        rig.env.actions.push(Action::Stop { target: own() });
        rig.env.actions.push(request(Value::from(200), None));
        rig.step().unwrap();
        assert_eq!(rig.link.queued(), 0, "{class:?}: the Stop's step discards what was queued");
        publish_ramp(&mut rig, 67, BlockFlags::NONE, None);
        publish_ramp(&mut rig, 68, BlockFlags::NONE, None);
        rig.settle();
        let artifacts = rig.stop(StopMode::Orderly);
        assert_eq!(artifacts.len(), 2, "{class:?}");
        let gaps = &artifacts[0].continuity[0].gaps;
        assert_eq!(gaps.iter().map(|gap| gap.link_dropped).sum::<u32>(), 1, "{class:?}");
        assert_eq!((gaps[0].lost, gaps[0].cause), (Some(50), ezsdr_kernel::stream::GapCause::OverflowRestart {}), "{class:?}");
        assert_ramp(&artifacts[1], 6_700, 200);
        assert!(artifacts[1].continuity[0].gaps.is_empty(), "{class:?}: no gap is invented for the carry the Stop took");
    }
}

#[test]
fn hd_11_a_targeted_stop_discards_at_most_the_capacity_under_a_live_producer() {
    // Every receive publishes 2 more blocks (a producer that outruns the Sink) until 5 000 exist: a discard bounded only by an empty link would run to the end.
    let mut rig = Rig::build("hd11-s4e", "rec", sample_count(1_000_000), BackPressure::DropOldest, 100_000, None, ExecutionClass::Hardware, 64);
    publish_ramp(&mut rig, 0, BlockFlags::NONE, None);
    rig.step().unwrap();
    for i in 1..=64 {
        publish_ramp(&mut rig, i, BlockFlags::NONE, None);
    }
    let (clock, link) = (rig.env.sample_clock, rig.link.clone());
    let pool = Mutex::new(HostPool::new(1_000));
    let next = AtomicU64::new(65);
    *rig.link.on_receive.lock().unwrap() = Some(Box::new(move |_| {
        for _ in 0..2 {
            let i = next.fetch_add(1, Ordering::SeqCst) as i64;
            if i < 5_000 {
                link.publish(ramp_block(&mut pool.lock().unwrap(), clock, i * 100, (i * 100) as f32, BLOCK, BlockFlags::NONE, None));
            }
        }
    }));
    rig.env.actions.push(Action::Stop { target: own() });
    let before = rig.link.received();
    rig.step().unwrap();
    *rig.link.on_receive.lock().unwrap() = None;
    assert_eq!(rig.link.received() - before, 64 + 16, "the discard takes the capacity and the step's own bound takes N more, though the producer keeps publishing");
    rig.stop(StopMode::Orderly);
}

#[test]
fn hd_11_a_batch_boundary_does_not_change_what_a_capture_records() {
    // Carries sit on blocks 16 and 33 (0-based); block 16 is the first receive of the second step, and it also follows a gap.
    let blocks = Blocks { carry_every: 17, gap_at: vec![16], ..Blocks::new(40) };
    // Each case runs once unbounded (Simulation) and once device-paced; `case` builds the Rig and the Actions for a class.
    type Case = Box<dyn Fn(ExecutionClass) -> (Rig, Vec<Action>)>;
    let mut cases: Vec<(&str, Case)> = Vec::new();
    cases.push((
        "memory",
        Box::new(|class| {
            let rig = Rig::with_store_in(&format!("hd11-s6-mem-{class:?}"), "rec", &CaptureStore::new(BIG), class);
            (rig, vec![request_in_memory(Value::from(1_950), None)])
        }),
    ));
    for (name, requests) in [
        ("at", vec![(1_307, 300), (1_900, 250)]),
        ("finish-and-start", vec![(-1, 1_450), (-1, 600)]),
        ("last-budgeted-block", vec![(-1, 1_600), (-1, 300)]),
        ("inside-the-last-budgeted-block", vec![(-1, 1_550), (-1, 300)]),
        ("carry-on-the-first-block-of-step-2", vec![(-1, 3_500)]),
    ] {
        cases.push((
            name,
            Box::new(move |class| {
                let rig = Rig::paced(&format!("hd11-s6-{name}-{class:?}"), BTreeMap::new(), 64, class);
                let actions = requests.iter().map(|&(tick, n)| request(Value::from(n), (tick >= 0).then(|| AbsoluteDeadline::new(TimePoint::new(rig.env.sample_clock, tick))))).collect();
                (rig, actions)
            }),
        ));
    }
    for (name, case) in &cases {
        let run = |class| {
            let (rig, actions) = case(class);
            let held = rig.store.clone().map(|store| (store, rig.mem(1)));
            let artifacts = drive(rig, actions, &blocks);
            (artifacts, held.map(|(store, key)| held_bytes(&store, &key)))
        };
        let (want, want_bytes) = run(ExecutionClass::Simulation);
        let (got, got_bytes) = run(ExecutionClass::Hardware);
        assert!(!want.is_empty(), "{name}");
        same_record(&got, &want);
        assert_eq!(got_bytes, want_bytes, "{name}: the bytes the store holds");
        assert_eq!(want_bytes.is_some(), *name == "memory");
        if *name == "carry-on-the-first-block-of-step-2" {
            // The capture starts in block 0, so the carries of blocks 16 (the first receive of step 2) and 33 are its own.
            assert_eq!(got[0].continuity[0].gaps.iter().map(|gap| gap.link_dropped).sum::<u32>(), 2);
        }
    }
}

#[test]
fn hd_11_progressed_is_true_while_blocks_remain_and_false_only_when_the_link_is_empty() {
    let mut rig = Rig::paced("hd11-s7", BTreeMap::new(), 64, ExecutionClass::Hardware);
    rig.queue_blocks(0, &Blocks::new(17));
    assert_eq!(rig.settle(), [(16, true), (17, true), (17, false)]);
    rig.env.actions.push(request(Value::from(100), None));
    assert!(rig.step().unwrap(), "an Action alone is progress");
    assert!(!rig.step().unwrap(), "neither an Action nor a block is not");
}

/// Runs one step of a Rig whose link calls `script` at its 5th receive; the Rig's `Order` log then holds every `recv()` and every event routed.
fn step_with_scripted_action(rig: &mut Rig, script: Action) {
    let (order, receives) = (rig.env.actions.4.clone(), rig.env.actions.3.clone());
    *rig.env.hook.lock().unwrap() = Some(Box::new(move |event| order.lock().unwrap().push(format!("{}@{}", event.kind.as_str(), receives.load(Ordering::SeqCst)))));
    let (actions, slot) = (rig.env.actions.clone(), Mutex::new(Some(script)));
    *rig.link.on_receive.lock().unwrap() = Some(Box::new(move |count| {
        if count == 5 {
            actions.push(slot.lock().unwrap().take().expect("fires once"));
        }
    }));
    rig.step().unwrap();
}

#[test]
fn hd_11_an_action_submitted_during_a_bounded_step_is_swept_at_the_next_step_head() {
    // R is an invalid request, so its rejection (an answer under its ActionId) shows when it was swept; the Stop row shows A's CAPTURE_WRITTEN.
    for (script, event, at_event, received) in [(request(Value::from(0), None), REQUEST_REJECTED, 16, 32), (Action::Stop { target: own() }, CAPTURE_WRITTEN, 48, 48)] {
        let mut rig = Rig::paced("hd11-s8", sample_count(1_000_000), 64, ExecutionClass::Hardware);
        rig.queue_blocks(0, &Blocks::new(48));
        step_with_scripted_action(&mut rig, script);
        assert_eq!(rig.env.actions.4.lock().unwrap()[..], ["ack@0"], "nothing is swept in the middle of the step, which took 16");
        assert_eq!(rig.link.received(), 16, "the Action does not change how many blocks the step takes");
        rig.step().unwrap();
        // The next step's sweep handled the Action (its event) before the `recv()` that acknowledges it, and before its first receive; a Stop discards the queued blocks before it announces A.
        assert_eq!(rig.env.actions.4.lock().unwrap()[1..], ["action@16".to_owned(), format!("{event}@{at_event}"), format!("ack@{at_event}")]);
        if event == REQUEST_REJECTED {
            assert_eq!(rig.env.routes.lock().unwrap()[..], [(REQUEST_REJECTED.to_owned(), Some(ActionId(1)))]);
        }
        // A request leaves the bound as it was; a Stop that finished a capture discards every queued block (its carry is gone from them).
        assert_eq!(rig.link.received(), received);
    }
}

#[test]
fn hd_11_a_shared_store_evicts_the_oldest_capture_under_the_bounded_interleaving() {
    // A (17 chunk-sized blocks) sorts before B (one block); the store holds 17 chunks. N = 16: A takes 16, B takes its block, A's 17th append needs a chunk.
    let output_request = |output: &str| {
        let n = Value::from(CHUNK_SAMPLES * if output == "a" { 17 } else { 1 });
        capture_command(output, [(CAPTURE_SAMPLES, n), (CAPTURE_IN_MEMORY, Value::Scalar(ezsdr_kernel::spec::Scalar::Bool(true)))], None)
    };
    let run = |class: ExecutionClass| {
        let store = CaptureStore::new(17 * CHUNK_BYTES as u64);
        let mut a = Rig::with_store_in(&format!("hd11-s9-a-{class:?}"), "a", &store, class);
        let mut b = Rig::with_store_in(&format!("hd11-s9-b-{class:?}"), "b", &store, class);
        a.env.actions.push(output_request("a"));
        b.env.actions.push(output_request("b"));
        a.queue_blocks(0, &Blocks { len: CHUNK_SAMPLES as u32, ..Blocks::new(17) });
        b.queue_blocks(0, &Blocks { len: CHUNK_SAMPLES as u32, ..Blocks::new(1) });
        loop {
            let (pa, pb) = (a.step().unwrap(), b.step().unwrap());
            if !pa && !pb {
                break;
            }
        }
        let held = (store.peek(&a.mem(1)), store.peek(&b.mem(1)));
        assert_eq!((a.link.drops(), b.link.drops()), (0, 0));
        assert_eq!((a.announced().0.len(), b.announced().0.len()), (1, 1), "each capture is announced whichever the store holds");
        (held, a.stop(StopMode::Orderly), b.stop(StopMode::Orderly))
    };
    let (bounded, a_art, b_art) = run(ExecutionClass::Hardware);
    let (unbounded, ..) = run(ExecutionClass::Simulation);
    let held = |bytes: u64| Peek::Held { bytes };
    // (A, B): the bounded step lets B finish between A's turns, and A's last append then evicts B; the full drain gives the other outcome.
    assert_eq!(bounded, (held(17 * CHUNK_BYTES as u64), Peek::Evicted), "the interleaving decides which capture a shared store keeps (HD-17: oldest first)");
    assert_eq!(unbounded, (Peek::Evicted, held(CHUNK_BYTES as u64)));
    assert_eq!((a_art.len(), b_art.len()), (1, 1), "both captures are recorded whichever the store holds");
}

#[test]
fn hd_11_the_cleanup_loop_drains_a_bounded_sink_completely() {
    // RS-6's orderly cleaning round is `step_until_quiescent`: a link of up to `capacity` blocks must drain inside STEP_ROUND_CAP (HD-11).
    // (capacity, queued, rounds): ceil(queued / N) progressing rounds and one quiet one.
    for (capacity, queued, rounds) in [(64, 64, 5), (20_000, 20_000, 501), (20_000, 16_001, 402)] {
        let blocks = Blocks { len: 8, ..Blocks::new(queued) };
        let params = sample_count(queued as i64 * 8 + 1_000);
        let mut rig = Rig::paced(&format!("hd11-s5b-{capacity}-{queued}"), params.clone(), capacity, ExecutionClass::Hardware);
        rig.queue_blocks(0, &blocks);
        let until = TimePoint::new(rig.env.root, 0);
        let mut instances = [SteppedInstance { id: ident("rec"), inner: SteppedRef::Sink(&mut rig.sink) }];
        assert_eq!(step_until_quiescent(&mut instances, until, rig.env.events.as_ref()).expect("the drain fits the round cap"), rounds);
        assert_eq!(rig.link.queued(), 0);
        let got = rig.stop(StopMode::Orderly);
        assert!(got[0].partial, "the request is larger than the data");
        same_record(&got, &unbounded_reference(&format!("hd11-s5b-ref-{capacity}-{queued}"), params, &blocks));
    }
}

// ---- Stage F1: sink.cancel and the seam between queued captures (HD-10, HD-11, HD-14; Phase 10 stage F) ----------------

fn cancel(request: i64) -> Action {
    Action::Command {
        target: Target::Output { output: ident("rec") },
        ns: ezsdr_kernel::spec::Namespace::parse("sink").unwrap(),
        verb: ident("cancel"),
        params: BTreeMap::from([(key("sink.request"), Value::from(request))]),
        at: None,
    }
}

fn cancel_at(request: i64, at: Option<AbsoluteDeadline>) -> Action {
    Action::Command {
        target: Target::Output { output: ident("rec") },
        ns: ezsdr_kernel::spec::Namespace::parse("sink").unwrap(),
        verb: ident("cancel"),
        params: BTreeMap::from([(key("sink.request"), Value::from(request))]),
        at,
    }
}

/// The first sample tick of an artifact's first map.
fn first_tick(artifact: &ArtifactRef) -> i64 {
    let map = &artifact.continuity[0];
    map.first.ticks_in(map.domain).unwrap()
}

/// Every answer the Sink emitted since the last call, as (kind, the Action it answers, the reason of a rejection).
fn answers(rig: &Rig) -> Vec<(String, u64, String)> {
    let drained = rig.env.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    drained
        .into_iter()
        .map(|event| {
            let action = event.payload["action"].as_u64().unwrap_or(0);
            let reason = event.payload["reason"].as_str().unwrap_or("").to_owned();
            (event.kind.as_str().to_owned(), action, reason)
        })
        .collect()
}

fn rejected(list: &[(String, u64, String)]) -> Vec<(u64, String)> {
    list.iter().filter(|(kind, _, _)| kind == REQUEST_REJECTED).map(|(_, action, reason)| (*action, reason.clone())).collect()
}

fn gaps(artifact: &ArtifactRef) -> Vec<(i64, u64, Option<u64>, ezsdr_kernel::stream::GapCause, u32)> {
    artifact.continuity.iter().flat_map(|map| map.gaps.iter().map(|g| (g.start.ticks_in(map.domain).unwrap(), g.len, g.lost, g.cause, g.link_dropped))).collect()
}

fn at_tick(rig: &Rig, tick: i64) -> Option<AbsoluteDeadline> {
    Some(AbsoluteDeadline::new(TimePoint::new(rig.env.sample_clock, tick)))
}

#[test]
fn f1_1_cancel_of_an_unstarted_front_answers_its_own_id_and_the_next_request_takes_the_first_sample() {
    let mut rig = Rig::new("f1-1", BTreeMap::new());
    let at = at_tick(&rig, 1_000);
    rig.env.actions.push(request(Value::from(5), at)); // 1, in the future: never starts
    rig.env.actions.push(request(Value::from(3), None)); // 2
    rig.push_ramp(0, 10);
    rig.step().unwrap();
    rig.env.actions.push_untimed(cancel(1)); // 3
    rig.push_ramp(10, 10);
    rig.step().unwrap();
    let list = answers(&rig);
    assert_eq!(rejected(&list).iter().map(|(a, _)| *a).collect::<Vec<_>>(), [1], "the cancelled request is answered under its own id: {list:?}");
    assert!(rejected(&list)[0].1.contains("cancel"), "{list:?}");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["capture_2"]);
    assert_ramp(&artifacts[0], 10, 3);
}

#[test]
fn hd_11_a_cancel_of_another_namespace_cancels_nothing() {
    // HD-11, HD-14: the command is `sink.cancel`; `radio.cancel` is an Action the Sink does not support.
    let mut rig = Rig::new("hd11-foreign-cancel", BTreeMap::new());
    rig.env.actions.push(request(Value::from(5), None)); // 1
    let mut foreign = cancel(1);
    if let Action::Command { ns, .. } = &mut foreign {
        *ns = ezsdr_kernel::spec::Namespace::parse("radio").unwrap();
    }
    rig.env.actions.push_untimed(foreign); // 2
    rig.step().unwrap();
    assert_eq!(rejected(&answers(&rig)), [(2, "HD-14: Action kind `command` is not supported by the capture Sink".to_owned())]);
    rig.env.actions.push_untimed(cancel(1)); // 3
    rig.step().unwrap();
    assert_eq!(rejected(&answers(&rig)).iter().map(|(action, _)| *action).collect::<Vec<_>>(), [1], "`sink.cancel` cancels");
}

#[test]
fn f1_2_cancel_of_a_queued_non_front_request_leaves_the_front_alone() {
    let mut rig = Rig::new("f1-2", BTreeMap::new());
    rig.env.actions.push(request(Value::from(4), None)); // 1
    rig.env.actions.push(request(Value::from(2), None)); // 2
    rig.env.actions.push(request(Value::from(2), None)); // 3
    rig.push_ramp(0, 2);
    rig.step().unwrap();
    rig.env.actions.push_untimed(cancel(3)); // 4
    rig.push_ramp(2, 20);
    rig.step().unwrap();
    let list = answers(&rig);
    assert_eq!(rejected(&list).iter().map(|(a, _)| *a).collect::<Vec<_>>(), [3], "{list:?}");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["capture_1", "capture_2"]);
    assert_ramp(&artifacts[0], 0, 4);
    assert_ramp(&artifacts[1], 4, 2);
}

#[test]
fn f1_3_cancel_of_a_started_front_closes_it_partial_keeps_the_queued_blocks_and_adds_no_trailing_gap() {
    let mut rig = Rig::new("f1-3", BTreeMap::new());
    rig.env.actions.push(request(Value::from(10), None)); // 1
    rig.env.actions.push(request(Value::from(3), None)); // 2
    rig.push_ramp(0, 4);
    rig.step().unwrap();
    rig.push_ramp(4, 10); // already in the link when the cancel is handled
    rig.env.actions.push_untimed(cancel(1)); // 3
    rig.step().unwrap();
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["capture_1", "capture_2"]);
    assert!(artifacts[0].partial, "a cancelled started capture is partial");
    assert_ramp(&artifacts[0], 0, 4);
    assert!(gaps(&artifacts[0]).is_empty(), "no carry is taken: no zero-extent trailing gap");
    assert!(!artifacts[1].partial);
    assert_ramp(&artifacts[1], 4, 3);
    assert!(gaps(&artifacts[1]).is_empty(), "the queued block was not discarded and is contiguous");
}

#[test]
fn f1_5_a_cancel_that_names_nothing_queued_is_answered_on_its_own_id_and_changes_nothing() {
    for (name, parameter) in [("answered", 1_i64), ("unknown", 99), ("own", 0), ("itself", 3)] {
        let mut rig = Rig::new(&format!("f1-5-{name}"), sample_count(4));
        rig.env.actions.push(request(Value::from(2), None)); // 1
        rig.push_ramp(0, 20);
        rig.step().unwrap(); // the own capture and request 1 are written
        let _ = answers(&rig);
        rig.env.actions.push(request(Value::from(2), None)); // 2
        rig.env.actions.push_untimed(cancel(parameter)); // 3
        rig.push_ramp(20, 10);
        rig.step().unwrap();
        let list = answers(&rig);
        let refused = rejected(&list);
        assert_eq!(refused.iter().map(|(a, _)| *a).collect::<Vec<_>>(), [3], "{name}: the cancel is answered on its own id: {list:?}");
        assert!(refused[0].1.starts_with("HD-14"), "{name}: {list:?}");
        let artifacts = rig.stop(StopMode::Orderly);
        assert_eq!(artifacts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["rec", "capture_1", "capture_2"], "{name}");
    }
}

#[test]
fn f1_5b_a_malformed_cancel_is_refused_on_its_own_id_and_the_queue_is_untouched() {
    let key_request = key("sink.request");
    let cases: Vec<(&str, BTreeMap<Key, Value>)> = vec![
        ("missing", BTreeMap::new()),
        ("negative", BTreeMap::from([(key_request.clone(), Value::from(-1))])),
        ("string", BTreeMap::from([(key_request.clone(), Value::from("1"))])),
        ("extra", BTreeMap::from([(key_request.clone(), Value::from(1)), (key("sink.other"), Value::from(1))])),
    ];
    for (name, params) in cases {
        let mut rig = Rig::new(&format!("f1-5b-{name}"), BTreeMap::new());
        rig.env.actions.push(request(Value::from(2), None)); // 1
        rig.env.actions.push_untimed(Action::Command {
            target: Target::Output { output: ident("rec") },
            ns: ezsdr_kernel::spec::Namespace::parse("sink").unwrap(),
            verb: ident("cancel"),
            params,
            at: None,
        }); // 2
        rig.push_ramp(0, 10);
        rig.step().unwrap();
        let list = answers(&rig);
        let refused = rejected(&list);
        assert_eq!(refused.iter().map(|(a, _)| *a).collect::<Vec<_>>(), [2], "{name}: {list:?}");
        assert!(refused[0].1.contains("sink.request"), "{name}: the reason names the parameter: {list:?}");
        let artifacts = rig.stop(StopMode::Orderly);
        assert_eq!(artifacts.len(), 1, "{name}: request 1 is still served");
    }
}

#[test]
fn f1_6_a_cancel_with_an_instant_is_refused_and_one_without_is_taken_whatever_its_origin() {
    // A Session's untimed cancel arrives with the earliest instant and `Dispatched.untimed`; a Module's or a component's has `at: None` and `untimed: false`; a timed one carries an `at`.
    for (origin, served) in [("timed", 1_usize), ("session", 0), ("module", 0)] {
        let mut rig = Rig::new(&format!("f1-6-{origin}"), BTreeMap::new());
        let at = at_tick(&rig, 1_000);
        rig.env.actions.push(request(Value::from(2), at)); // 1, never starts
        match origin {
            "timed" => rig.env.actions.push(cancel_at(1, at_tick(&rig, 5))), // 2, with `at` and not untimed
            "session" => rig.env.actions.push_untimed(cancel_at(1, at_tick(&rig, 5))),
            _ => rig.env.actions.push(cancel(1)), // `at: None`, `untimed: false`
        }
        rig.push_ramp(0, 10);
        rig.step().unwrap();
        let list = answers(&rig);
        let refused = rejected(&list);
        if origin == "timed" {
            assert_eq!(refused.iter().map(|(a, _)| *a).collect::<Vec<_>>(), [2], "the cancel itself is refused: {list:?}");
            assert!(refused[0].1.starts_with("HD-14"), "{list:?}");
        } else {
            assert_eq!(refused.iter().map(|(a, _)| *a).collect::<Vec<_>>(), [1], "{origin}: the request is cancelled: {list:?}");
        }
        rig.push_ramp(1_000, 10);
        rig.step().unwrap();
        assert_eq!(rig.stop(StopMode::Orderly).len(), served, "{origin}");
    }
}

#[test]
fn f1_7_a_cancel_in_the_step_that_would_fill_the_front_wins_and_one_after_the_fill_loses() {
    let mut rig = Rig::new("f1-7-first", BTreeMap::new());
    rig.env.actions.push(request(Value::from(6), None)); // 1
    rig.push_ramp(0, 4);
    rig.step().unwrap();
    rig.push_ramp(4, 4); // would fill request 1
    rig.env.actions.push_untimed(cancel(1)); // 2
    rig.step().unwrap();
    let artifacts = rig.stop(StopMode::Orderly);
    assert!(artifacts[0].partial, "the Action is handled before the block");
    assert_ramp(&artifacts[0], 0, 4);

    let mut late = Rig::new("f1-7-late", BTreeMap::new());
    late.env.actions.push(request(Value::from(6), None)); // 1
    late.push_ramp(0, 8);
    late.step().unwrap(); // filled and closed
    let _ = answers(&late);
    late.env.actions.push_untimed(cancel(1)); // 2
    late.step().unwrap();
    let list = answers(&late);
    assert_eq!(rejected(&list).iter().map(|(a, _)| *a).collect::<Vec<_>>(), [2], "the filled request has left the queue: {list:?}");
    let artifacts = late.stop(StopMode::Orderly);
    assert!(!artifacts[0].partial);
    assert_ramp(&artifacts[0], 0, 6);
}

#[test]
fn f1_8_stop_and_cancel_answer_each_request_exactly_once() {
    for stop_first in [true, false] {
        let mut rig = Rig::new(&format!("f1-8-{stop_first}"), BTreeMap::new());
        let at = at_tick(&rig, 1_000);
        rig.env.actions.push(request(Value::from(2), at)); // 1
        rig.env.actions.push(request(Value::from(2), at)); // 2
        if stop_first {
            rig.env.actions.push(Action::Stop { target: own() }); // 3
            rig.env.actions.push_untimed(cancel(2)); // 4
        } else {
            rig.env.actions.push_untimed(cancel(2)); // 3
            rig.env.actions.push(Action::Stop { target: own() }); // 4
        }
        rig.step().unwrap();
        let list = answers(&rig);
        let mut per_action: BTreeMap<u64, usize> = BTreeMap::new();
        for (action, _) in rejected(&list) {
            *per_action.entry(action).or_default() += 1;
        }
        let expected: BTreeMap<u64, usize> = if stop_first { BTreeMap::from([(1, 1), (2, 1), (4, 1)]) } else { BTreeMap::from([(1, 1), (2, 1)]) };
        assert_eq!(per_action, expected, "stop_first={stop_first}: {list:?}");
    }
}

#[test]
fn f1_8c_a_request_after_cancel_and_stop_starts_on_a_post_stop_block() {
    let mut rig = Rig::new("f1-8c", BTreeMap::new());
    rig.env.actions.push(request(Value::from(10), None)); // 1
    rig.env.actions.push(request(Value::from(3), None)); // 2
    rig.push_ramp(0, 4);
    rig.step().unwrap(); // 1 is recording
    rig.push_ramp(4, 4);
    rig.push_ramp(8, 4); // blocks queued before the Stop
    rig.env.actions.push_untimed(cancel(1)); // 3
    rig.env.actions.push(Action::Stop { target: own() }); // 4
    rig.env.actions.push(request(Value::from(2), None)); // 5
    rig.step().unwrap();
    rig.push_ramp(12, 4);
    rig.step().unwrap();
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["capture_1", "capture_5"]);
    assert_ramp(&artifacts[1], 12, 2);
    assert!(gaps(&artifacts[1]).is_empty() && first_tick(&artifacts[1]) == 12, "the Stop cleared the seam cancel(1) left: {:?}", gaps(&artifacts[1]));
}

#[test]
fn f1_8d_a_cancel_after_a_stop_that_closed_the_front_is_answered_as_not_queued() {
    let mut rig = Rig::new("f1-8d", BTreeMap::new());
    rig.env.actions.push(request(Value::from(10), None)); // 1
    rig.push_ramp(0, 4);
    rig.step().unwrap();
    rig.env.actions.push(Action::Stop { target: own() }); // 2 closes request 1 partial
    rig.step().unwrap();
    rig.env.actions.push_untimed(cancel(1)); // 3
    rig.step().unwrap();
    let list = answers(&rig);
    assert_eq!(list.iter().filter(|(kind, _, _)| kind == CAPTURE_WRITTEN).count(), 1, "answered once, by the Stop: {list:?}");
    assert_eq!(rejected(&list).iter().map(|(a, _)| *a).collect::<Vec<_>>(), [3], "{list:?}");
    let artifacts = rig.stop(StopMode::Orderly);
    assert!(artifacts.len() == 1 && artifacts[0].partial);
}

#[test]
fn f1_9_cancelling_one_request_twice_answers_the_second_as_not_queued() {
    let mut rig = Rig::new("f1-9", BTreeMap::new());
    let at = at_tick(&rig, 1_000);
    rig.env.actions.push(request(Value::from(2), at)); // 1
    rig.env.actions.push_untimed(cancel(1)); // 2
    rig.env.actions.push_untimed(cancel(1)); // 3
    rig.step().unwrap();
    let list = answers(&rig);
    assert_eq!(rejected(&list).iter().map(|(a, _)| *a).collect::<Vec<_>>(), [1, 3], "{list:?}");
}

/// R1 (10 samples) ends at tick 10 with R2 (5 samples) queued; the next block starts at tick 30 as `build` says. Returns R2.
fn seam_artifact(name: &str, build: impl FnOnce(&mut Rig)) -> (ArtifactRef, Vec<f32>) {
    let mut rig = Rig::new(name, BTreeMap::new());
    rig.env.actions.push(request(Value::from(10), None)); // 1
    rig.env.actions.push(request(Value::from(5), None)); // 2
    rig.push_ramp(0, 10);
    build(&mut rig);
    rig.step().unwrap();
    let mut artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 2, "{name}");
    let second = artifacts.remove(1);
    let samples = artifact_samples(&second);
    (second, samples)
}

#[test]
fn f1_10_a_queued_capture_records_the_whole_seam_interval_with_its_cause() {
    use ezsdr_kernel::stream::GapCause;
    // omission only: GAP_BEFORE | OMITTED, lost = the jump
    let (a, a_samples) = seam_artifact("f1-10-omitted", |rig| {
        let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 30, 30.0, 10, BlockFlags::GAP_BEFORE | BlockFlags::OMITTED, Some(20));
        rig.link.publish(block);
    });
    assert_eq!(a_samples, [30.0, 31.0, 32.0, 33.0, 34.0]);
    assert_eq!(gaps(&a), [(10, 20, Some(20), GapCause::Omitted {}, 0)]);
    // a link drop only: a carry of one block, no flags, no lost
    let (b, _) = seam_artifact("f1-10-linkdrop", |rig| {
        let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 30, 30.0, 10, BlockFlags::NONE, None);
        rig.link.publish_with_carry(block, DropCarry { flags: BlockFlags::NONE, lost: None, blocks: 1 });
    });
    assert_eq!(gaps(&b), [(10, 20, None, GapCause::LinkDrop {}, 1)]);
    // an omission of 10 in the delivered block and 10 lost in a dropped block: the loss wins over Omitted
    let (c, _) = seam_artifact("f1-10-mixed", |rig| {
        let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 30, 30.0, 10, BlockFlags::GAP_BEFORE | BlockFlags::OMITTED, Some(10));
        rig.link.publish_with_carry(block, DropCarry { flags: BlockFlags::GAP_BEFORE, lost: Some(10), blocks: 1 });
    });
    assert_eq!(gaps(&c), [(10, 20, Some(20), GapCause::Stream {}, 1)]);
    // an overflow
    let (d, _) = seam_artifact("f1-10-overflow", |rig| {
        let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 30, 30.0, 10, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(20));
        rig.link.publish(block);
    });
    assert_eq!(gaps(&d), [(10, 20, Some(20), GapCause::OverflowRestart {}, 0)]);
    // no gap: contiguous
    let (e, e_samples) = seam_artifact("f1-10-contiguous", |rig| {
        let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 10, 10.0, 10, BlockFlags::NONE, None);
        rig.link.publish(block);
    });
    assert_eq!(e_samples, [10.0, 11.0, 12.0, 13.0, 14.0]);
    assert!(gaps(&e).is_empty());
}

#[test]
fn f1_11_the_seam_is_dropped_when_the_queue_empties_by_completion_cancel_stop_or_a_refusal() {
    use ezsdr_kernel::stream::GapCause;
    for how in ["completion", "cancel", "stop", "refusal"] {
        let mut rig = Rig::new(&format!("f1-11-{how}"), BTreeMap::new());
        rig.env.actions.push(request(Value::from(10), None)); // 1
        if how != "completion" {
            let at = if how == "refusal" { Some(AbsoluteDeadline::new(TimePoint::new(rig.env.unrelated_root, 0))) } else { None };
            rig.env.actions.push(request(Value::from(5), at)); // 2
        }
        // 1 fills in this step; with 2 queued behind it the seam is 10
        rig.push_ramp(0, 10);
        rig.step().unwrap();
        match how {
            "cancel" => rig.env.actions.push_untimed(cancel(2)), // 3: the last queued request
            "stop" => rig.env.actions.push(Action::Stop { target: own() }),
            _ => {}
        }
        // [10, 30) passes unrecorded (and, for the refusal, 2 is refused on this block), then a standalone request arrives and the next block carries its own gap flags
        rig.push_ramp(30, 10);
        rig.step().unwrap();
        rig.env.actions.push(request(Value::from(5), None));
        let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 5_000, 5_000.0, 10, BlockFlags::GAP_BEFORE | BlockFlags::OMITTED, Some(4_900));
        rig.link.publish(block);
        rig.step().unwrap();
        let artifacts = rig.stop(StopMode::Orderly);
        let last = artifacts.last().unwrap();
        assert_ramp(last, 5_000, 5);
        assert_eq!(gaps(last), Vec::<(i64, u64, Option<u64>, GapCause, u32)>::new(), "{how}: a standalone request carries no seam");
    }
}

#[test]
fn f1_11c_cancelling_the_last_queued_successor_clears_the_seam_and_cancelling_a_middle_one_keeps_it() {
    use ezsdr_kernel::stream::GapCause;
    for (label, cancelled, kept) in [("last", 2, false), ("middle", 2, true)] {
        let mut rig = Rig::new(&format!("f1-11c-{label}"), BTreeMap::new());
        rig.env.actions.push(request(Value::from(10), None)); // 1
        rig.env.actions.push(request(Value::from(5), None)); // 2
        if kept {
            rig.env.actions.push(request(Value::from(5), None)); // 3
        }
        rig.push_ramp(0, 10);
        rig.step().unwrap();
        rig.env.actions.push_untimed(cancel(cancelled));
        let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 30, 30.0, 10, BlockFlags::GAP_BEFORE | BlockFlags::OMITTED, Some(20));
        rig.link.publish(block);
        rig.step().unwrap();
        if !kept {
            rig.env.actions.push(request(Value::from(5), None)); // a standalone request after the queue emptied
            let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 80, 80.0, 10, BlockFlags::GAP_BEFORE | BlockFlags::OMITTED, Some(40));
            rig.link.publish(block);
            rig.step().unwrap();
        }
        let artifacts = rig.stop(StopMode::Orderly);
        let last = artifacts.last().unwrap();
        if kept {
            assert_eq!(gaps(last), [(10, 20, Some(20), GapCause::Omitted {}, 0)]);
        } else {
            assert!(gaps(last).is_empty(), "the seam went with the queue: {:?}", gaps(last));
        }
    }
}

#[test]
fn f1_12_the_seam_and_at_take_the_later_and_the_gap_starts_at_the_later() {
    use ezsdr_kernel::stream::GapCause;
    for (at, expected) in [(5, vec![(10, 20, Some(20), GapCause::Omitted {}, 0)]), (20, vec![(20, 10, Some(10), GapCause::Omitted {}, 0)]), (35, vec![])] {
        let mut rig = Rig::new(&format!("f1-12-{at}"), BTreeMap::new());
        rig.env.actions.push(request(Value::from(10), None)); // 1
        let deadline = at_tick(&rig, at);
        rig.env.actions.push(request(Value::from(5), deadline)); // 2
        rig.push_ramp(0, 10);
        let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 30, 30.0, 10, BlockFlags::GAP_BEFORE | BlockFlags::OMITTED, Some(20));
        rig.link.publish(block);
        rig.step().unwrap();
        let artifacts = rig.stop(StopMode::Orderly);
        assert_eq!(gaps(&artifacts[1]), expected, "at {at}");
    }
}

#[test]
fn f1_12b_a_carry_before_the_later_of_at_and_the_seam_is_not_taken() {
    // R1 ends at 10; R2's `at` is 5 (or 9.5 ticks), earlier than the seam; the block starts at 10 and brings a carry. `max(at, seam) = 10 = first`: the drops precede the capture.
    let root = |rig: &Rig, ticks| Some(AbsoluteDeadline::new(TimePoint::new(rig.env.root, ticks)));
    for (label, make) in [("early", Box::new(|rig: &Rig| at_tick(rig, 5)) as Box<dyn Fn(&Rig) -> Option<AbsoluteDeadline>>), ("fraction", Box::new(move |rig: &Rig| root(rig, 9_500)))] {
        let mut rig = Rig::new(&format!("f1-12b-{label}"), BTreeMap::new());
        rig.env.actions.push(request(Value::from(10), None));
        let at = make(&rig);
        rig.env.actions.push(request(Value::from(5), at));
        rig.push_ramp(0, 10);
        let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 10, 10.0, 10, BlockFlags::NONE, None);
        rig.link.publish_with_carry(block, DropCarry { flags: BlockFlags::NONE, lost: None, blocks: 1 });
        rig.step().unwrap();
        let list = answers(&rig);
        let artifacts = rig.stop(StopMode::Orderly);
        assert_eq!(artifacts.len(), 2, "{label}: {list:?}");
        assert_ramp(&artifacts[1], 10, 5);
        assert!(gaps(&artifacts[1]).is_empty(), "{label}: the carry precedes the capture's start");
    }
}

#[test]
fn f1_14_after_a_partial_cancel_the_next_request_carries_the_drop_once() {
    let mut rig = Rig::new("f1-14", BTreeMap::new());
    rig.env.actions.push(request(Value::from(100), None)); // 1
    rig.env.actions.push(request(Value::from(5), None)); // 2
    rig.push_ramp(0, 10);
    rig.step().unwrap();
    let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 30, 30.0, 10, BlockFlags::NONE, None);
    rig.link.publish_with_carry(block, DropCarry { flags: BlockFlags::GAP_BEFORE, lost: Some(20), blocks: 1 });
    rig.env.actions.push_untimed(cancel(1)); // 3
    rig.step().unwrap();
    let artifacts = rig.stop(StopMode::Orderly);
    assert!(artifacts[0].partial);
    let dropped: u32 = artifacts.iter().flat_map(gaps).map(|g| g.4).sum();
    assert_eq!(dropped, 1, "the drop is recorded once: {:?}", artifacts.iter().map(gaps).collect::<Vec<_>>());
    assert!(gaps(&artifacts[0]).is_empty(), "not as the cancelled capture's trailing gap");
    assert_eq!(gaps(&artifacts[1]).len(), 1);
}

#[test]
fn f1_15a_a_seam_is_not_carried_to_another_sample_clock_and_a_valid_at_still_governs() {
    for timed in [false, true] {
        let mut rig = Rig::new(&format!("f1-15a-{timed}"), BTreeMap::new());
        rig.env.actions.push(request(Value::from(10), None)); // 1
        let at = timed.then(|| AbsoluteDeadline::new(TimePoint::new(rig.env.changed_clock, 2)));
        rig.env.actions.push(request(Value::from(3), at)); // 2
        rig.push_ramp(0, 10);
        let block = ramp_block(&mut rig.pool, rig.env.changed_clock, 0, 100.0, 10, BlockFlags::GAP_BEFORE | BlockFlags::OMITTED, Some(20));
        rig.link.publish(block);
        rig.step().unwrap();
        let list = answers(&rig);
        assert!(rejected(&list).is_empty(), "no request is refused for the clock change: {list:?}");
        let artifacts = rig.stop(StopMode::Orderly);
        assert_eq!(artifacts.len(), 2);
        assert!(gaps(&artifacts[1]).is_empty(), "timed={timed}: no seam across another SampleClock");
        assert_eq!(artifact_samples(&artifacts[1]), if timed { vec![102.0, 103.0, 104.0] } else { vec![100.0, 101.0, 102.0] });
    }
}

#[test]
fn f1_16b_the_seam_does_not_cross_a_contract_change_of_the_same_sample_clock() {
    // R1 (cf32) is finished partial by an sc16 block of the same SampleClock; R2 starts in that block. The outgoing capture owns the block's carry (HD-10), and R2 inherits no interval.
    let mut rig = Rig::new("f1-16b", BTreeMap::new());
    rig.env.actions.push(request(Value::from(100), None));
    rig.env.actions.push(request(Value::from(2), None));
    rig.push_ramp(0, 2);
    let clock = rig.env.sample_clock;
    let bytes = rig.pool.fill(8, |buf| buf.fill(0));
    let header = BlockHeader {
        first_sample_time: TimePoint::new(clock, 12),
        len: 2,
        channels: 1,
        direction: Direction::Rx,
        valid: ChannelMask::full(1),
        flags: BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED,
        lost: Some(10),
        contract: DataContractId::parse("ezsdr.stream.sc16").unwrap(),
    };
    rig.link.publish(BlockRef::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, 4).unwrap()));
    rig.step().unwrap();
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 2);
    assert!(artifacts[0].partial);
    assert!(gaps(&artifacts[1]).is_empty(), "no seam across a contract change: {:?}", gaps(&artifacts[1]));
}

#[test]
fn f1_16c_a_contract_change_after_the_front_filled_exactly_keeps_the_seam() {
    // R1 (cf32) fills exactly at tick 2 while R2 waits behind it, so the seam is 2; the next block is sc16 at tick 12. No capture is open for the block to close, so R2 inherits the seam: [2, 12) (HD-10).
    let mut rig = Rig::new("f1-16c", BTreeMap::new());
    rig.env.actions.push(request(Value::from(2), None));
    rig.env.actions.push(request(Value::from(2), None));
    rig.push_ramp(0, 2);
    let clock = rig.env.sample_clock;
    let bytes = rig.pool.fill(8, |buf| buf.fill(0));
    let header = BlockHeader {
        first_sample_time: TimePoint::new(clock, 12),
        len: 2,
        channels: 1,
        direction: Direction::Rx,
        valid: ChannelMask::full(1),
        flags: BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED,
        lost: Some(10),
        contract: DataContractId::parse("ezsdr.stream.sc16").unwrap(),
    };
    rig.link.publish(BlockRef::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, 4).unwrap()));
    rig.step().unwrap();
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 2);
    assert!(!artifacts[0].partial);
    assert_eq!(gaps(&artifacts[1]).iter().map(|g| (g.0, g.1)).collect::<Vec<_>>(), [(2, 10)], "the gap is [2, 12): {:?}", gaps(&artifacts[1]));
}

#[test]
fn f1_4_cancel_of_an_in_memory_request_keeps_the_partial_readable_and_holds_nothing_for_an_unstarted_one() {
    let store = CaptureStore::new(BIG);
    let mut rig = Rig::with_store("f1-4", "rec", &store);
    for n in [10, 5, 5] {
        rig.env.actions.push(request_in_memory(Value::from(n), None)); // 1, 2, 3
    }
    rig.feed(0, 4, 4);
    rig.env.actions.push_untimed(cancel(1)); // 4: the started front
    rig.env.actions.push_untimed(cancel(3)); // 5: unstarted
    rig.feed(4, 9, 5);
    let (written, rejected) = rig.announced();
    assert_eq!(written.iter().map(|w| (w.artifact.id.as_str().to_owned(), w.artifact.partial)).collect::<Vec<_>>(), [("capture_1".to_owned(), true), ("capture_2".to_owned(), false)]);
    assert_eq!(rejected.iter().map(|p| p["action"].as_u64().unwrap()).collect::<Vec<_>>(), [3], "{rejected:?}");
    let (first, second, third) = (MemKey::new(ident("rec"), ActionId(1)), MemKey::new(ident("rec"), ActionId(2)), MemKey::new(ident("rec"), ActionId(3)));
    assert!(!is_held(&store, &third), "the unstarted request took no space");
    assert_eq!(held_bytes(&store, &first).len(), 4 * 8, "the partial holds the 4 samples it had");
    assert_eq!(held_bytes(&store, &second).len(), 5 * 8);
    rig.stop(StopMode::Orderly);
    assert_eq!(store.stats().in_progress, 0);
    store.audit().expect("the store's books balance");
}

#[test]
fn f1_10b_a_request_with_no_instant_queued_behind_the_own_capture_records_the_interval() {
    // A Spec Run's queue: the output's own capture first, then a request that carries no lower bound of its own; the Sink cannot tell it from a Session's (HD-10).
    use ezsdr_kernel::stream::GapCause;
    let mut rig = Rig::new("f1-10b", sample_count(10));
    rig.env.actions.push(request(Value::from(5), None)); // 1
    rig.push_ramp(0, 10);
    let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 30, 30.0, 10, BlockFlags::GAP_BEFORE | BlockFlags::OMITTED, Some(20));
    rig.link.publish(block);
    rig.step().unwrap();
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 2);
    assert!(gaps(&artifacts[0]).is_empty());
    assert_eq!(artifact_samples(&artifacts[1]), [30.0, 31.0, 32.0, 33.0, 34.0]);
    assert_eq!(gaps(&artifacts[1]), [(10, 20, Some(20), GapCause::Omitted {}, 0)]);
}

#[test]
fn f1_15b_a_seam_is_dropped_for_a_block_of_an_unrelated_root_and_a_valid_at_still_governs() {
    let mut rig = Rig::new("f1-15b", BTreeMap::new());
    rig.env.actions.push(request(Value::from(10), None)); // 1
    let at = Some(AbsoluteDeadline::new(TimePoint::new(rig.env.unrelated_root, 2)));
    rig.env.actions.push(request(Value::from(3), at)); // 2
    rig.push_ramp(0, 10);
    let block = ramp_block(&mut rig.pool, rig.env.unrelated_root, 0, 100.0, 10, BlockFlags::GAP_BEFORE | BlockFlags::OMITTED, Some(20));
    rig.link.publish(block);
    rig.step().unwrap();
    let list = answers(&rig);
    assert!(rejected(&list).is_empty(), "the seam's failed conversion refuses nothing: {list:?}");
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.len(), 2);
    assert!(gaps(&artifacts[1]).is_empty());
    assert_eq!(artifact_samples(&artifacts[1]), [102.0, 103.0, 104.0]);
}

#[test]
fn f1_12c_a_carry_is_taken_only_when_the_known_start_precedes_the_block() {
    use ezsdr_kernel::stream::GapCause;
    // R1 ends at 10 (seam 10); [10, 20) was dropped; the block [20, 30) brings the carry. The known start is max(ceil(at), seam).
    let root = |rig: &Rig, ticks| Some(AbsoluteDeadline::new(TimePoint::new(rig.env.root, ticks)));
    for (label, at_root, expected) in [
        ("no instant", None, Some((10, 10, 1))),                       // known start 10 < 20: the interval [10, 20) is the carry's
        ("a fraction before the block", Some(19_500), None),           // ceil(19.5) = 20 = first: the drops precede the capture, and nothing is held for a later gap
        ("at the block", Some(20_000), None),                          // at = first: no gap, the carry is discarded
        ("a fraction after the seam", Some(10_500), Some((11, 9, 1))), // ceil(10.5) = 11: the gap is [11, 20)
    ] {
        let mut rig = Rig::new(&format!("f1-12c-{label}"), BTreeMap::new());
        rig.env.actions.push(request(Value::from(10), None));
        let at = at_root.and_then(|ticks| root(&rig, ticks));
        rig.env.actions.push(request(Value::from(5), at));
        rig.push_ramp(0, 10);
        let block = ramp_block(&mut rig.pool, rig.env.sample_clock, 20, 20.0, 10, BlockFlags::NONE, None);
        rig.link.publish_with_carry(block, DropCarry { flags: BlockFlags::NONE, lost: None, blocks: 1 });
        rig.step().unwrap();
        let artifacts = rig.stop(StopMode::Orderly);
        assert_eq!(artifacts.len(), 2, "{label}");
        let want: Vec<_> = expected.into_iter().map(|(start, len, blocks)| (start, len, None, GapCause::LinkDrop {}, blocks)).collect();
        assert_eq!(gaps(&artifacts[1]), want, "{label}");
        assert_eq!(artifact_samples(&artifacts[1]).len(), 5, "{label}");
    }
}

#[test]
fn f1_22_the_seam_moves_over_samples_a_waiting_request_skips() {
    // R2 waits for tick 1 000; the delivered [10, 110) is skipped and nobody records it. When R2 is cancelled, R3 starts after what was skipped, with no gap: the link dropped nothing.
    let mut rig = Rig::new("f1-22", BTreeMap::new());
    rig.env.actions.push(request(Value::from(10), None)); // 1
    let at = at_tick(&rig, 1_000);
    rig.env.actions.push(request(Value::from(5), at)); // 2
    rig.env.actions.push(request(Value::from(5), None)); // 3
    rig.push_ramp(0, 10);
    rig.step().unwrap();
    rig.push_ramp(10, 100);
    rig.step().unwrap();
    rig.env.actions.push_untimed(cancel(2)); // 4
    rig.push_ramp(110, 10);
    rig.step().unwrap();
    let artifacts = rig.stop(StopMode::Orderly);
    assert_eq!(artifacts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["capture_1", "capture_3"]);
    assert_ramp(&artifacts[1], 110, 5);
    assert!(gaps(&artifacts[1]).is_empty() && first_tick(&artifacts[1]) == 110, "{:?}", gaps(&artifacts[1]));
}

/// The `.sigmf-meta` of a 30-sample capture with a gap after its first 10, on a clock of `dev/rx` at 3 samples in 10 000 root ticks from root tick 1 000 000,
/// annotated with `frequency_hz` and with `relations` in the context.
fn described(name: &str, frequency_hz: Option<&[f64]>, estimate: bool, channels: u16, relations: impl Fn(&Environment) -> Vec<ClockRelation>) -> serde_json::Value {
    let temp = TempDir::new(name);
    let env = Environment::new();
    let handle = env.clocks.declare_sample_clock(ResourceId::parse("dev/rx").unwrap(), env.root, Rational::new(10_000, 3).unwrap()).unwrap();
    let handle = frequency_hz.map_or(handle.clone(), |hz| ezsdr_radio::annotate_rx_clock(handle, hz));
    let clock = if estimate { env.clocks.register_estimated_sample_clock(&handle, 1_000_000, Default::default()) } else { env.clocks.register_sample_clock(&handle, 1_000_000) }.unwrap();
    let link = Arc::new(TestLink::new(BackPressure::DropOldest, 64));
    let mut sink = CaptureSink::from_binding(&binding(temp.path(), false, None)).unwrap();
    let mut ctx = env.context(vec![attached("rec", "in", Endpoint::StreamIn(link.clone()))]);
    ctx.relations = relations(&env).into();
    sink.prepare(&fragment_with("rec", sample_count(30), 64), ctx).unwrap();
    let mut pool = HostPool::new(80_000);
    for (first, len, flags) in [(0, 10, BlockFlags::NONE), (16, 20, BlockFlags::GAP_BEFORE)] {
        let bytes = pool.fill(len as usize * usize::from(channels) * ezsdr_hostmem::CF32_BYTES, |buf| buf.fill(0));
        let mut header = BlockHeader::new(TimePoint::new(clock, first), len, channels, Direction::Rx, cf32());
        header.flags = flags;
        link.publish(BlockRef::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, ezsdr_hostmem::CF32_BYTES as u32).expect("a block")));
    }
    sink.step(TimePoint::new(env.root, 0)).unwrap();
    let artifacts = sink.stop(StopMode::Orderly).artifacts;
    meta_of(&artifacts[0]).expect("metadata")
}

/// The root to UTC: root tick 500 000 is 2027-01-01T00:15:30.123456789Z, within 100 ns then and 10 us a second later on, and holds until `to`.
fn to_utc(env: &Environment, to: Option<i64>) -> Vec<ClockRelation> {
    let (root, at) = (env.root, |tick| TimePoint::new(env.root, tick));
    let utc = TimePoint::new(ClockDomainId::UTC, 1_798_762_530_123_456_789);
    let bound = ezsdr_kernel::time::Duration::new(ClockDomainId::UTC, 100);
    let valid = ezsdr_kernel::time::Validity { from: at(500_000), to: to.map(at) };
    let host = ClockRelation::new(
        root,
        ClockDomainId::HOST_MONOTONIC,
        at(500_000),
        TimePoint::new(ClockDomainId::HOST_MONOTONIC, 7),
        0.0,
        0.0,
        ezsdr_kernel::time::Duration::new(ClockDomainId::HOST_MONOTONIC, 0),
        "test".to_owned(),
        valid,
    );
    vec![host.unwrap(), ClockRelation::new(root, ClockDomainId::UTC, at(500_000), utc, 0.0, 1e-5, bound, "test".to_owned(), valid).unwrap()]
}

#[test]
fn hd_15a_the_metadata_has_the_frequencies_of_the_clock() {
    let none = |_: &Environment| Vec::new();
    let equal = described("sigmf-equal", Some(&[2.45e9, 2.45e9]), false, 2, none);
    assert_eq!(equal["global"]["ezsdr:frequency"], json!([2.45e9, 2.45e9]));
    assert_eq!(
        equal["captures"],
        json!([{ "core:sample_start": 0, "core:global_index": 0, "core:frequency": 2.45e9 }, { "core:sample_start": 10, "core:global_index": 16, "core:frequency": 2.45e9 }])
    );
    // One number would be wrong of one channel.
    let unequal = described("sigmf-unequal", Some(&[2.1e9, 2.2e9]), false, 2, none);
    assert_eq!(unequal["global"]["ezsdr:frequency"], json!([2.1e9, 2.2e9]));
    assert!(unequal["captures"].as_array().unwrap().iter().all(|segment| segment.get("core:frequency").is_none()), "{unequal}");
    let unknown = described("sigmf-unknown", None, false, 1, none);
    assert!(unknown["global"].get("ezsdr:frequency").is_none() && unknown["captures"][0].get("core:frequency").is_none(), "{unknown}");
}

#[test]
fn hd_15b_each_segment_has_the_utc_time_of_its_first_sample() {
    // Sample 0 is at root tick 1 000 000, 500 us after the relation: .123956789, written to the microsecond, 789 ns below. Its bound: 100 ns, 5 ns of drift, the conversion's
    // 1 ns and those 789. Sample 16 is 53 333 1/3 root ticks later: .124010122, 122 below; 100 ns, 6 of drift, 1, those 122, and 1 to the next root tick.
    let meta = described("sigmf-utc", None, false, 1, |env| to_utc(env, None));
    let times: Vec<_> = meta["captures"].as_array().unwrap().iter().map(|segment| (segment["core:datetime"].clone(), segment["ezsdr:datetime_uncertainty_ns"].clone())).collect();
    assert_eq!(times, [(json!("2027-01-01T00:15:30.123956Z"), json!(895)), (json!("2027-01-01T00:15:30.124010Z"), json!(230))]);
    // The relation ends between the two segments: the second has no time.
    let meta = described("sigmf-utc-ends", None, false, 1, |env| to_utc(env, Some(1_000_000)));
    assert_eq!(meta["captures"][0]["core:datetime"], "2027-01-01T00:15:30.123956Z");
    assert!(meta["captures"][1].get("core:datetime").is_none() && meta["captures"][1].get("ezsdr:datetime_uncertainty_ns").is_none(), "{meta}");
    // It ends inside the root tick the second segment's first sample lies in: the sample is past it.
    let meta = described("sigmf-utc-ends-within", None, false, 1, |env| to_utc(env, Some(1_053_333)));
    assert!(meta["captures"][0].get("core:datetime").is_some() && meta["captures"][1].get("core:datetime").is_none(), "{meta}");
    let meta = described("sigmf-utc-ends-after", None, false, 1, |env| to_utc(env, Some(1_053_334)));
    assert!(meta["captures"][1].get("core:datetime").is_some(), "{meta}");
    // A bound that leaves i64 with the rounding is no bound.
    let meta = described("sigmf-utc-overflow", None, false, 1, |env| {
        let r = to_utc(env, None).remove(1);
        let bound = ezsdr_kernel::time::Duration::new(ClockDomainId::UTC, i64::MAX - 500);
        vec![ClockRelation::new(r.source(), r.target(), r.measured_at(), r.offset(), 0.0, 0.0, bound, "test".to_owned(), r.valid()).unwrap()]
    });
    assert!(meta["captures"][0].get("core:datetime").is_none(), "{meta}");
    // No time on a clock whose instants are an estimate, nor without a relation to UTC.
    for meta in [described("sigmf-utc-estimate", None, true, 1, |env| to_utc(env, None)), described("sigmf-no-utc", None, false, 1, |env| to_utc(env, None)[..1].to_vec())] {
        assert!(meta["captures"].as_array().unwrap().iter().all(|segment| segment.get("core:datetime").is_none()), "{meta}");
    }
}
