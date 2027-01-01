//! Ez-SDR v4 Module ezsdr.radio.mock 2.0.0 (design/09-mock-radio.md).
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod channel;
mod device;
mod profile;
mod rx_replay;
mod time;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use ezsdr_hostmem::{HOST_MEMORY, HostPool, dequantize, quantize, saturates, write_cf32, write_sc16};
use ezsdr_kernel::binding::Binding;
use ezsdr_kernel::event::{Action, ActionId, Event, EventHandle, EventKind, EventSink, EventSource, Severity};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, ModuleId, ResourceId};
use ezsdr_kernel::module_api::{
    ActionReceiver, CoerceReport, Dispatched, Driving, Endpoint, ExecutionClass, ModuleDescriptor, ModuleError, ModuleRef, PrepareContext, ProfileRef, Provider, ProviderInstance, Requested, Role,
    StepOutcome, StopMode, Version, VersionReq, VocabularyRequirement,
};
use ezsdr_kernel::module_api::{GeneratedWaveform, InputStore};
use ezsdr_kernel::plan::{Fragment, PrepareReport};
use ezsdr_kernel::spec::{Ident, Namespace, Scalar, Value};
use ezsdr_kernel::stream::{
    BackPressure, BlockFlags, BlockHeader, BurstEnd, BurstOpen, BurstRecord, BurstStep, BurstTracker, DataLink, Direction, LateOutcome, LatePolicy, PublishOutcome, SampleBlock,
};
use ezsdr_kernel::time::{ClockRegistry, Duration, Rational, SampleClockHandle, ScheduleHandle, TimeAuthority, TimePoint};
use ezsdr_radio::payloads::StartOutcome;
use ezsdr_radio::records::{Budget, RowKey, Slot, limits_section, rows_per_kind, rule_id, tx_booked_bytes};
use ezsdr_radio::replay::Upload;
use ezsdr_radio::segment::{self, Extent, Pending, Waveform};
use ezsdr_radio::staging::{
    DeviceEnd, Outcome, Overlap, Playing, Read, Staging, SwitchRecord, SwitchRefusal, TxBook, TxSend, handover_horizon, is_switch, ordinary_k, stop_bound, stop_fits, stop_sample, write_settled,
};
use ezsdr_radio::start_result::{AskedStarts, take_report_start};
use ezsdr_radio::timeline::{self, Item, Kind, Line, Segment, StreamKey};
use ezsdr_radio::{Addressed, channels, x3xx};
use ezsdr_sim::channel::{Interpolation, Medium, Receive, RootInstant, RxGrid, Transmitter, TxGrid};
use ezsdr_sim::radios::{self, Source};
use ezsdr_sim::stage::{StageImpl, Why};
use ezsdr_sim::{FaultEntry, FaultKind, SimRng};

pub use device::{DeviceModel, DeviceTimeError};
pub use profile::{BLOCK_LEN, Profile, ProfileKind};

/// The reason a lost device gives for everything it cancels or refuses (MR-20).
const DEVICE_LOST: &str = "MR-20: device lost";
const STAGE_FAILED: &str = "MR-44: a stage or front end failed earlier in this Run; the radio takes no more Actions";

fn module_ref() -> ModuleRef {
    ModuleRef { id: ModuleId::parse("ezsdr.radio.mock").expect("valid module id"), version: Version::new(2, 0, 0) }
}

/// What [`MockRadio::retained`] counts.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retained {
    /// Transmit segments in the plan.
    pub segments: usize,
    /// Changes held by the transmit channels' gain, frequency and phase timelines.
    pub tx_changes: usize,
    /// Changes held by the receive channels' timelines.
    pub rx_changes: usize,
    /// Burst records a loss can still cut (MR-20, RM-42).
    pub at_risk: usize,
    /// Items on the receive lines, summed over the streams (RM-25, #145).
    pub rx_items: usize,
    /// Segments in the receive lines' plans, summed over the streams.
    pub rx_plan: usize,
    /// `start_rx` snapshots the receive streams hold.
    pub snapshots: usize,
    /// Asked instants of timed `start_rx` the receive streams hold (RM-25).
    pub asked: usize,
    /// Whether a start that asked has no answer yet (RM-44).
    pub starts_open: bool,
}

/// The Module descriptor for `ezsdr.radio.mock` 2.0.0 (MR-1).
pub fn descriptor() -> ModuleDescriptor {
    let mut descriptor = ModuleDescriptor::new(
        module_ref(),
        vec![Role::Provider],
        [("radio", Version::new(2, 0, 0)), ("sim", Version::new(1, 1, 0))]
            .into_iter()
            .map(|(id, version)| VocabularyRequirement { id: Namespace::parse(id).expect("valid vocabulary"), req: VersionReq(version) })
            .collect(),
    );
    descriptor.impl_hash = Some(ContentHash::of_bytes(b"ezsdr.radio.mock 2.0.0"));
    descriptor
}

/// The ramp test pattern's sample on the device's lattice (MR-13): `D(k as a wrapping i16)`, `k` any tick (`as u16` truncates, so a negative tick wraps too) and `D(512 * c)` with `c` the block position, wrapping as an `i16`.
fn ramp_code(sample: i64, channel: usize) -> (i16, i16) {
    (sample as u16 as i16, (512 * channel as i32) as i16)
}

/// The wire codes of one block (MR-35): computed by the channel model (`received`, channel after channel) or the test pattern, or recorded and kept (MR-46).
struct Codes {
    received: Option<Vec<(i16, i16)>>,
    ramp: bool,
    first: i64,
    len: usize,
}

impl Codes {
    fn at(&self, channel: usize, index: usize) -> (i16, i16) {
        match &self.received {
            Some(received) => received[channel * self.len + index],
            None if self.ramp => ramp_code(self.first + index as i64, channel),
            None => (0, 0),
        }
    }
}

/// Publishes `block` to every link of one view; whether any answered `Full` (RM-38). Every link is offered the block.
fn publish_to(links: &[std::sync::Arc<dyn DataLink>], block: &std::sync::Arc<SampleBlock>) -> bool {
    links.iter().fold(false, |full, link| (link.publish(block.clone()) == PublishOutcome::Full) | full)
}

/// Deterministic in-process radio Provider (MR-1…MR-30).
///
/// An instance owns its streams: receive and transmit state lives in [`RxStream`] and
/// [`TxStream`], one entry per stream number `k` (RM-29), and their timelines live together
/// in [`timeline::Lines`]. Logical-channel RF timelines
/// and the instance's one SimulationChannel stay here.
pub struct MockRadio {
    instance: ProviderInstance,
    /// The root node of this instance's event sources, as `prepare`'s context names it
    /// (KC-8); sub-nodes are named below it.
    source_root: Option<ResourceId>,
    /// The Spec resource this instance is bound to, as `prepare`'s fragment names it (RM-21).
    resource: String,
    profile: Profile,
    config: BTreeMap<ezsdr_kernel::spec::Key, Value>,
    /// RM-21, MR-18: the receive values a stopped stream accepted, on top of the Run's configuration.
    staging: Staging,
    prepare_called: bool,
    prepared: bool,
    armed: bool,
    started: bool,
    selector: Selector,
    actions: Option<std::sync::Arc<dyn ActionReceiver>>,
    clocks: Option<std::sync::Arc<ClockRegistry>>,
    time: Option<std::sync::Arc<dyn TimeAuthority>>,
    events: Option<std::sync::Arc<dyn EventSink>>,
    root: Option<ClockDomainId>,
    /// The instance's streams' timelines, one line per stream, keyed by `(direction, k)`
    /// (RM-25); a stream's line is absent until `start` and `arm` book it.
    lines: timeline::Lines,
    /// The instance's receive streams; `k` is a stream's number (RM-29, MR-10).
    rx: Vec<RxStream>,
    /// The instance's transmit streams; `k` is a stream's number (RM-29, MR-10).
    tx: Vec<TxStream>,
    faults: Vec<ScheduledFault>,
    start_tick: Option<i64>,
    sync_end: Option<i64>,
    wakeup: Option<ScheduleHandle>,
    device_lost_reported: bool,
    /// RM-44: the starts that asked and are not answered.
    starts: AskedStarts,
    /// RM-44: the booked starts a loss took, answered in the next step or `stop`: after the Kernel's `DEVICE_LOST` (KC-30).
    lost_starts: Vec<ActionId>,
    /// The instant of the step or `stop` in progress, which stamps an answer as its refusal is stamped.
    step_at: i64,
    /// Set while a device loss settles the receive streams' cuts, which count no stop (RM-42).
    losing: bool,
    next_order: u64,
    medium: Option<std::sync::Arc<Medium>>,
    channel: Option<ChannelMode>,
    /// The Run's inputs, read at every `TxBurst` in every mode (RM-13).
    inputs: Option<std::sync::Arc<dyn InputStore>>,
    /// RM-42, MR-23: what each row list keeps, and the burst records a loss can still cut.
    records: Records,
    /// RM-41's `tx_booked_bytes`: the bound each transmit stream's record is armed with (MR-2).
    tx_booked_bytes: u64,
    /// The stage implementations `sim.radios` may name (MR-44): the built-in ones, and what a server adds with [`MockRadio::with_stages`].
    stages: Vec<StageImpl>,
    /// MR-44: set before a stage's code runs and cleared when every stage of the call passed; a stage that fails (or panics) leaves it set, and then no stage code runs again and no receive block is published.
    user_code_failed: bool,
    /// The receive Replay's readout queue (RM-40, MR-46).
    ledger: ezsdr_radio::replay::ReadoutLedger,
    /// Set while `stop` brings the due work up to date: a receive Replay delivers no readout block then (RM-40, MR-46).
    stopping: bool,
}

/// RM-42: the Mock's row lists live in `instance.sections`; a [`Budget`] per list decides which rows go in and counts the rest, and `record_bound` states the counts.
struct Records {
    budgets: BTreeMap<&'static str, Budget>,
    /// The burst records a Stop emitted (kept or counted), until device time passes their end: a later loss cuts them (MR-20), and `tx_blocks` and `tx_bursts` follow.
    at_risk: Vec<AtRisk>,
    /// Set while a Stop's tail is emitted: the records pushed meanwhile are `at_risk`. A loss sets nothing: it is terminal.
    collecting: bool,
    /// Per transmit stream, the switch last counted and the `stats` counter it went to: a revisit by a loss (RM-37) moves the count (MR-42).
    last_switch: BTreeMap<usize, (ActionId, &'static str)>,
    /// The newest switch whose row was kept: a later one has none (RM-42), and settling it searches no row.
    newest_kept_switch: Option<ActionId>,
}

struct AtRisk {
    record: BurstRecord,
    slot: Slot,
    /// The kept row as written, to find it again.
    row: Option<serde_json::Value>,
}

/// The channel-coupled state of a Mock whose environment declares `sim.channel` (MR-31).
/// What an individual stream models of the channel lives on the stream (MR-33…MR-35).
struct ChannelMode {
    medium: std::sync::Arc<Medium>,
    fragment: Ident,
    /// The radio names written in `sim.radios`, checked against the medium at `arm` (MR-44).
    sim_radios: Vec<Ident>,
    /// Receive channels keep their own gain, frequency and phase timelines.
    rx_channels: Vec<channel::RxChannelModel>,
    /// The Run's `sim.seed`: a burst's stage instance draws from a stream named by its origin (SE-6).
    seed: u64,
    /// MR-44: the transmit stage chains by logical channel; a burst makes its own instances from them.
    tx_chains: Vec<Vec<StageDef>>,
    /// MR-44: the receive stage instances by logical channel, made at `prepare` and kept for the Run.
    rx_stages: Vec<Vec<RxStage>>,
    /// CH-14: the window of this radio's RF front end, `0` for a radio without one; the receive floor is that many receive samples lower.
    window: u32,
    /// CH-15, MR-27: the `windows` section is written once, at the first receive publish, when every radio has armed.
    windows_written: bool,
}

type MakeFn = fn(&serde_json::Value, ezsdr_sim::stage::StageContext) -> Result<Box<dyn ezsdr_sim::stage::Stage>, String>;

/// The transmit chains and the receive instances `prepare` makes (MR-44).
type MadeStages = (Vec<Vec<StageDef>>, Vec<Vec<RxStage>>);

/// One stage of a transmit chain as `sim.radios` wrote it (MR-44).
#[derive(Clone)]
struct StageDef {
    model: String,
    value: serde_json::Value,
    make: MakeFn,
    /// A built-in's parameters, already read and checked: its stages are made from them, and its lookups are counted (MR-44).
    built_in: Option<std::sync::Arc<radios::BuiltIn>>,
}

impl StageDef {
    /// The parameters of a built-in `fir`, which the transmit side convolves over a whole burst.
    fn fir(&self) -> Option<&radios::Fir> {
        match self.built_in.as_deref() {
            Some(radios::BuiltIn::Fir(fir)) => Some(fir),
            _ => None,
        }
    }

    /// A new instance; a built-in is made from the parameters `sim.radios` was read with, not from its JSON again.
    fn make_stage(&self, context: ezsdr_sim::stage::StageContext) -> Result<Box<dyn ezsdr_sim::stage::Stage>, String> {
        match &self.built_in {
            Some(built_in) => Ok(ezsdr_sim::stage::from_built_in(built_in.clone())),
            None => (self.make)(&self.value, context),
        }
    }
}

/// One receive stage instance (MR-44).
struct RxStage {
    model: String,
    stage: Box<dyn ezsdr_sim::stage::Stage>,
    built_in: Option<std::sync::Arc<radios::BuiltIn>>,
}

/// The stage definitions of one channel's chain; `Err` is the refusal text of a model that has no `make` (the reader already refused the unregistered ones).
fn stage_defs(stages: &[StageImpl], chain: &[radios::StageSpec]) -> Result<Vec<StageDef>, String> {
    chain
        .iter()
        .map(|spec| {
            let (model, value, built_in) = match spec {
                radios::StageSpec::BuiltIn { stage, value } => (stage.id().to_owned(), value.clone(), Some(std::sync::Arc::new(stage.clone()))),
                radios::StageSpec::Other { model, value } => (model.clone(), value.clone(), None),
            };
            let make = stages
                .iter()
                .find(|stage| stage.id == model)
                .and_then(|stage| match stage.make {
                    ezsdr_sim::stage::Make::Stage(make) => Some(make),
                    _ => None,
                })
                .ok_or_else(|| format!("{model} is not a stage this Mock can make"))?;
            Ok(StageDef { model, value, make, built_in })
        })
        .collect()
}

fn finite(chunk: &[ezsdr_sim::stage::Iq]) -> bool {
    chunk.iter().all(|sample| sample.re.is_finite() && sample.im.is_finite())
}

/// MR-44: a run of a transmit chain that holds no `fir`, over one channel's buffer chunk by chunk; a `repeat` runs enough periods for the run's memory to settle, and the last one replaces the input (the steady period).
/// A non-finite sample after a stage is returned as the stage's index in `stages`.
fn run_chain(stages: &mut [Box<dyn ezsdr_sim::stage::Stage>], samples: &mut [ezsdr_sim::stage::Iq], repeat: bool) -> Result<(), usize> {
    const CHUNK: usize = 65_536;
    let memory = stages.iter().fold(0usize, |sum, stage| sum.saturating_add(stage.memory()));
    let periods = if repeat && memory > 0 { memory.div_ceil(samples.len()).saturating_add(1) } else { 1 };
    for period in 0..periods {
        for piece in samples.chunks_mut(CHUNK) {
            let mut chunk = piece.to_vec();
            for (index, stage) in stages.iter_mut().enumerate() {
                stage.process(&mut chunk);
                if !finite(&chunk) {
                    return Err(index);
                }
            }
            if period + 1 == periods {
                piece.copy_from_slice(&chunk);
            }
        }
    }
    Ok(())
}

#[derive(Clone)]
struct Selector {
    block_len_jitter: bool,
    rx_test_pattern: String,
}

/// What the pending fault reports owe the event (RM-17, MR-37): the merged report, and the sample intervals the faults lost, which a cut inside a gap clips (MR-27). A discard is no report (RM-38).
#[derive(Clone, Debug)]
struct PendingReport {
    report: ezsdr_radio::rx_link::LossReport,
    gaps: Vec<(i64, i64)>,
}

/// The receive segment being delivered (RM-21).
struct Rx {
    handle: SampleClockHandle,
    /// Its SampleClock, registered at the first block published (RM-25).
    domain: Option<ClockDomainId>,
    origin: i64,
    ratio: Rational,
    /// The set of channels it holds, in the stream's own set (RM-3, RM-21): a layout
    /// stream's set need not be the first `n` channels.
    channels: timeline::Channels,
    by: Option<u64>,
    next: i64,
    /// The first sample no block has been accepted for: `next` less what a fault or a refusal skipped (RM-16, RM-17). A fault never moves it.
    undelivered: i64,
    /// MR-35: the exact-zero samples each start of the segment begins with, and the sample index (exclusive) its latest start's head runs to.
    head: i64,
    head_until: i64,
    planned: Option<i64>,
    flags: BlockFlags,
    lost: Option<u64>,
    /// What the pending fault reports owe the event (RM-17, MR-37).
    report: Option<PendingReport>,
    /// RM-38's event is owed once per receive segment.
    discards: ezsdr_radio::rx_link::Discards,
    /// Its SampleClock has ended.
    ended: bool,
    /// MR-44: why the receive stages begin with the next block: the strongest of a start, an overrun and a gap since the last block (the order is the strength).
    begin: Option<ezsdr_sim::stage::Why>,
    /// The row written at the first accepted block or at its cut (RM-43, MR-27), held until one of them.
    pending_row: Option<serde_json::Value>,
    /// The index of its row in the `segments` section, when that row was kept (RM-42): the row `end_layout_segment` updates, so it does not scan the section (#145).
    row: Option<usize>,
    /// A receive Replay segment (RM-40): the samples it may record, `radio.rx.samples`, kept from its booking because a Stop clears the plan's bound.
    limit: i64,
    /// The codes it recorded, per channel (MR-46); they are taken from here when its readout delivers them.
    code: Vec<Vec<(i16, i16)>>,
    /// The end of each block it recorded, which its readout cuts at `[A, B)`.
    cuts: Vec<i64>,
    /// The sample an overrun stopped its record at: the record does not restart, and the segment waits for its logical cut (RM-40).
    recorded_to: Option<i64>,
}

/// A receive Replay segment after its cut (RM-40, MR-46): the readout still owed. It owns the segment (`rx`, `ended`), which carries the delivery state of RM-38 (`next` is `P`, the first sample no
/// block has been accepted or dropped for); the stream's `running` is the next segment's, independent of it.
struct Readout {
    /// The segment it reads out, moved here at its settle: its codes, SampleClock handle and block boundaries are its own, whatever the stream records next (`None` only while it is swapped into
    /// the stream's `running` for a step, `with_readout`).
    rx: Option<Rx>,
    /// The guaranteed end `g` every port of the segment has and the number of its ports (RM-39): `A`, `B` and the tails are `ezsdr_radio::replay`'s.
    g: i64,
    ports: usize,
    /// `A`, the first sample every port recorded from (the Mock never misses the start: 0).
    a: i64,
    /// The cut as the plan has it, which its clock ends at, and the end of what was recorded (a stage's failure stops the record short of the cut).
    c: i64,
    c_tail: i64,
    /// The blocks left to deliver, `[first, stop)` each: the recorded blocks cut at `[A, B)`, and how many are out.
    blocks: Vec<(i64, i64)>,
    sent: usize,
}

impl Rx {
    /// MR-44: the strongest reason wins (Start over Overrun over Gap).
    fn begin_with(&mut self, why: ezsdr_sim::stage::Why) {
        use ezsdr_sim::stage::Why;
        let strength = |why: Why| match why {
            Why::Start => 3,
            Why::Overrun => 2,
            _ => 1,
        };
        if self.begin.is_none_or(|held| strength(why) > strength(held)) {
            self.begin = Some(why);
        }
    }

    fn config(&self) -> timeline::Config {
        timeline::Config { channels: self.channels, ratio: self.ratio }
    }

    /// RM-17, MR-37: merges the fault that lost samples `[kf, kg)` into the pending report.
    fn note(&mut self, kf: i64, kg: i64, cause: ezsdr_radio::payloads::RxOverflowCause) {
        let fault = ezsdr_radio::rx_link::LossReport { first: kf, lost: (kg - kf) as u64, cause };
        match self.report.as_mut() {
            Some(pending) => {
                pending.report.merge(&fault);
                pending.gaps.push((kf, kg));
            }
            None => self.report = Some(PendingReport { report: fault, gaps: vec![(kf, kg)] }),
        }
    }
}

/// One receive stream of an instance (RM-29, MR-10): its node, the SampleClock it
/// was declared with, the segment it is delivering, the links its two views (`rx<k>` and
/// `rx<k>_sc16`, RM-2) publish to, and its channel-mode state (MR-7, MR-12, MR-25, MR-33…MR-35).
struct RxStream {
    /// Its node, `<device>/rx/s<k>` (MR-10, RM-29): the stream its SampleClock is declared
    /// for (RM-7) and the node a `Stop` or `start_rx` names (RM-21).
    node: ResourceId,
    /// The stream's node below the device, `rx/s<k>`: the path the context's source root
    /// gives it (MR-28).
    path: String,
    /// `radio.RX_OVERFLOW`'s handle on its event node, resolved in `prepare` (MR-37).
    overflow: Option<EventHandle>,
    /// The receive SampleClock declared in `prepare`, registered at the first block
    /// published (MR-7, MR-25).
    clock: Option<SampleClockHandle>,
    /// The earliest origin of a receive segment not yet begun (RM-25).
    from: i64,
    /// The segment being delivered (RM-21).
    running: Option<Rx>,
    /// Whether a segment has begun on the clock declared in `prepare` (RM-3): the first one takes it, the others declare their own (RM-25).
    begun: bool,
    /// The settled segments whose readouts are owed, in the order they arrived; only the first is delivered (MR-46).
    readouts: std::collections::VecDeque<Readout>,
    /// The `radio.rx.samples` each booked `start_rx` took, by arrival order, kept as long as `snapshots` is (MR-46).
    limits: BTreeMap<u64, i64>,
    /// The instant each booked timed `start_rx` asked for, by arrival order, kept as long as `snapshots` is (RM-25).
    asked: BTreeMap<u64, i64>,
    /// The Action of each booked `start_rx` that asked and has delivered no block, by arrival order (RM-44).
    asking: BTreeMap<u64, ActionId>,
    /// The Action of each booked `start_rx`, by arrival order, kept as long as `snapshots` is: what a `stop_rx` names (RM-46).
    actions: BTreeMap<u64, ActionId>,
    /// The starts whose segment reached its scheduled end and has left the line: a `stop_rx` of one is refused (RM-46).
    // shortcut: one id a start for as long as the Run lasts; drop the oldest if a Run ever books millions.
    ran_out: BTreeSet<ActionId>,
    /// The links the stream's cf32 view `rx<k>` is attached to (MR-7).
    links: Vec<std::sync::Arc<dyn DataLink>>,
    /// The links the stream's sc16 view `rx<k>_sc16` is attached to (MR-7).
    links16: Vec<std::sync::Arc<dyn DataLink>>,
    /// The pool its cf32 blocks come from (MR-13).
    pool: Option<HostPool>,
    /// The pool its sc16 blocks come from (MR-13).
    pool16: Option<HostPool>,
    /// `block_len_jitter`'s generator, `<device>/rx/s<k>` (MR-12).
    rng: Option<SimRng>,
    /// The last segment whose untimed tunes were taken, by its origin and arrival order (MR-34).
    tuned: Option<(i64, Option<u64>)>,
    /// The configuration each `start_rx` took at its booking, by arrival order: what the segment it begins starts with (RM-21, MR-33).
    snapshots: BTreeMap<u64, std::sync::Arc<BTreeMap<ezsdr_kernel::spec::Key, Value>>>,
}

impl RxStream {
    fn new(node: ResourceId, path: String) -> RxStream {
        RxStream {
            node,
            path,
            overflow: None,
            clock: None,
            from: i64::MIN,
            running: None,
            begun: false,
            readouts: std::collections::VecDeque::new(),
            limits: BTreeMap::new(),
            asked: BTreeMap::new(),
            asking: BTreeMap::new(),
            actions: BTreeMap::new(),
            ran_out: BTreeSet::new(),
            links: Vec::new(),
            links16: Vec::new(),
            pool: None,
            pool16: None,
            rng: None,
            tuned: None,
            snapshots: BTreeMap::new(),
        }
    }

    /// Whether either view has a link: an unlinked stream runs no segment and declares no clock (MR-7, RM-21).
    fn linked(&self) -> bool {
        !self.links.is_empty() || !self.links16.is_empty()
    }
}

/// One transmit stream of an instance (RM-29, MR-10): its node, the clock its plan registered,
/// the bursts booked on it, and the tracker and device model of that clock (MR-15, MR-18, MR-25).
struct TxStream {
    /// Its node, `<device>/tx/s<k>` (MR-10,
    /// RM-29): the stream its SampleClock is declared for (RM-7) and the node a `TxBurst`
    /// names (RM-15).
    node: ResourceId,
    /// The stream's node below the device, `tx/s<k>`: the path the context's
    /// source root gives it (MR-28).
    path: String,
    /// The transmit SampleClock declared in `prepare`, registered at `arm` (MR-9).
    clock: Option<SampleClockHandle>,
    /// The stream's one transmit clock, registered for the Run (MR-18, RM-25): none or one.
    registered: Option<TxClock>,
    /// The clock's tracker (MR-15).
    tracker: Option<BurstTracker>,
    /// The current clock's device framing model (MR-15, MR-24).
    device: DeviceModel,
    /// The stream's book (RM-13, RM-15, RM-21): the record of the bookings and Stops, their receipts in order (`book.list.held` is the bursts
    /// booked on the current clock, by their first sample), the repeat booked last, which a switch replaces, and the burst being
    /// transmitted (MR-15).
    book: TxBook<HeldBurst>,
    /// The value generation of the last burst that opened; 0, the connect values, after `prepare` (MR-34).
    configured: u64,
    /// The payload cut made by the last Stop on this SampleClock (MR-25); a Replay stream holds its cut in `replay_stop`.
    stop_cut: Option<TxFront>,
    /// RM-44: the last opened burst: the Action, `at`, and the first root tick after its first sample. It tells `started` while its start is unanswered (`opening_tick`).
    opening: Option<(ActionId, i64, i64)>,
    /// A Replay stream's last Stop that radiated (RM-21, RM-40): the one fact its bound, cut and busy end are read from.
    replay_stop: Option<ezsdr_radio::replay::ReplayStop>,
    /// The uploads of this stream's Replay bookings (RM-40): the device link's schedule is read from them; a cancelled booking stays as an upload of no duration that ends when the link is free of it, so it frees its own share and holds the link only for its chunk.
    uploads: Vec<ezsdr_radio::replay::Upload>,
    /// The instance-wide transmitter, read by logical channel and clock segment (MR-32).
    plan: Option<std::sync::Arc<channel::TxShared>>,
}

impl TxStream {
    fn new(node: ResourceId, path: String) -> TxStream {
        TxStream {
            node,
            path,
            clock: None,
            registered: None,
            tracker: None,
            device: DeviceModel::new(),
            book: TxBook::new(ezsdr_radio::staging::Started::AtAcceptance),
            configured: 0,
            stop_cut: None,
            opening: None,
            replay_stop: None,
            uploads: Vec::new(),
            plan: None,
        }
    }
}

/// A registered transmit clock.
struct TxClock {
    handle: SampleClockHandle,
    domain: ClockDomainId,
    origin: i64,
    by: Option<u64>,
    ended: bool,
    /// The index of its row in the `segments` section, when that row was kept (RM-42).
    row: Option<usize>,
}

#[derive(Clone)]
struct ScheduledFault {
    tick: i64,
    entry: FaultEntry,
    applied: bool,
    resolved: bool,
    order: u64,
}

impl ScheduledFault {
    /// MR-20: whether the fault fires in the step's ordered loop at its instant, cutting the
    /// block in progress and waking the step.
    fn fires(&self) -> bool {
        !self.resolved
    }
}

struct HeldBurst {
    start: i64,
    len: i64,
    repeat: bool,
    /// A repeat switch's new waveform (RM-37), and the Action that booked the burst: what the stream's book reads of it.
    switch: bool,
    id: ActionId,
    open: BurstOpen,
    order: u64,
    /// The stream's channel values the burst takes at its start (RM-21, MR-33).
    values: Vec<ChannelValues>,
    /// The value generation those were taken at (`Staging::tx_snapshot`, UR-26).
    generation: u64,
}

/// MR-34: the LO phase an untimed tune at root tick `tick` gives channel `number`: draw `tick` of the channel's own stream.
fn tuned_phase(seed: u64, device: impl std::fmt::Display, direction: &str, number: usize, tick: i64) -> f64 {
    let mut lo = SimRng::new(seed, &format!("{device}/lo/retune/{direction}/{number}"));
    lo.skip(tick as u64);
    channel::lo_phase(&mut lo)
}

impl ezsdr_radio::staging::Booked for HeldBurst {
    fn id(&self) -> Option<ActionId> {
        Some(self.id)
    }

    fn is_switch(&self) -> bool {
        self.switch
    }
}

/// One logical transmit channel's frequency and gain, as a burst's snapshot holds them.
#[derive(Clone, Copy)]
struct ChannelValues {
    channel: usize,
    frequency_hz: f64,
    gain_db: f64,
}

/// What a burst's stages need of its place on the transmit clock (MR-44).
struct StageBurst {
    channels: usize,
    length: usize,
    repeat: bool,
    start: i64,
    origin: i64,
    ratio: Rational,
}

#[derive(Clone, Copy)]
struct TxFront {
    domain: ClockDomainId,
    sample: i64,
}

/// RM-15: the latest end the bookings received before receipt `before` contribute to the hand-over front: each as `segment::handed_end` counts it
/// for the hand-over horizon `window_end`.
fn handed_front(bookings: impl IntoIterator<Item = (u64, Pending)>, before: u64, window_end: i64) -> Option<i64> {
    bookings.into_iter().filter(|(order, _)| *order < before).fold(None, |front, (_, pending)| merge_front(front, segment::handed_end(&x3xx::PACKETS, pending, window_end)))
}

fn merge_front(front: Option<i64>, candidate: Option<i64>) -> Option<i64> {
    match (front, candidate) {
        (Some(old), Some(end)) => Some(old.max(end)),
        (old, end) => old.or(end),
    }
}

#[derive(Clone, Copy)]
enum WorkKind {
    Fault { index: usize },
    HeldBurst { stream: usize, start: i64 },
    Begun { stream: usize },
    RxBegin { stream: usize, origin: i64 },
    Tune { stream: usize, key: (i64, Option<u64>) },
}

impl MockRadio {
    /// The instance's streams: one receive and one transmit stream per channel in its
    /// layout (RM-29, MR-10). A stream whose direction has no channel holds no channel,
    /// declares no SampleClock and publishes no block (MR-3, MR-5).
    fn streams(profile: &Profile, id: &ResourceId) -> (Vec<RxStream>, Vec<TxStream>) {
        let rx = (0..profile.rx_streams())
            .map(|k| {
                let path = profile.stream_path(Direction::Rx, k);
                let node = id.child(&path).expect("a valid stream id");
                RxStream::new(node, path)
            })
            .collect();
        let tx = (0..profile.tx_streams())
            .map(|k| {
                let path = profile.stream_path(Direction::Tx, k);
                let node = id.child(&path).expect("a valid stream id");
                TxStream::new(node, path)
            })
            .collect();
        (rx, tx)
    }

    /// The key the instance's lines hold receive stream `k` under (RM-29).
    fn rx_key(k: usize) -> StreamKey {
        stream_key(Direction::Rx, k)
    }

    /// The key the instance's lines hold transmit stream `k` under (RM-29).
    fn tx_key(k: usize) -> StreamKey {
        stream_key(Direction::Tx, k)
    }

    /// Constructs a Mock Provider from a binding, rejecting unsupported content (MR-2).
    pub fn from_binding(binding: &Binding) -> Result<MockRadio, ModuleError> {
        let reject = |why: &str| ModuleError::rejected(format!("MR-2: {why}"));
        binding.module.resolve_own(&module_ref()).map_err(|why| reject(&why))?;
        // The exact profile this radio runs, which its instance reports (MA-33).
        let own = [x3xx::profile_ref(), ProfileRef { name: channels::IDEAL_PROFILE.to_owned(), version: channels::IDEAL_PROFILE_VERSION }];
        let Some(needs) = binding.profile.as_ref() else {
            return Err(reject("the binding names no profile; this Module runs x3xx 0.1.0 and ideal 2.0.0"));
        };
        let run = needs.resolve(&own).map_err(|why| reject(&why))?;
        let kind = if run == x3xx::profile_ref() { ProfileKind::X3xx } else { ProfileKind::Ideal };
        if binding.feed.is_some() {
            return Err(reject("Provider binding cannot carry a feed"));
        }
        let allowed: Vec<&str> = ["id", "block_len_jitter", "rx_test_pattern"]
            .into_iter()
            .chain(x3xx::SELECTOR_KEYS.into_iter().filter(|_| kind == ProfileKind::X3xx))
            .chain(["devices"].into_iter().filter(|_| kind == ProfileKind::X3xx))
            .chain(["rx", "tx", "record_rows_per_kind", "tx_booked_bytes"])
            .collect();
        if let Some(name) = binding.selector.keys().find(|name| !allowed.contains(&name.as_str())) {
            let why = x3xx::removed_key(name.as_str()).filter(|_| kind == ProfileKind::X3xx).map_or_else(|| x3xx::known_keys(&allowed), str::to_owned);
            return Err(reject(&format!("unsupported selector key `{name}`{why}")));
        }
        let selector_value = |name: &str| binding.selector.get(&Ident::parse(name).expect("selector key"));
        let id = match selector_value("id") {
            None => ResourceId::parse("mock").expect("default resource id"),
            Some(Value::Scalar(Scalar::Str(raw))) => ResourceId::parse(raw).ok().filter(|id| id.segments().count() == 1).ok_or_else(|| reject("selector `id` must be one resource path segment"))?,
            Some(_) => return Err(reject("selector `id` must be a string")),
        };
        let block_len_jitter = match selector_value("block_len_jitter") {
            None => false,
            Some(Value::Scalar(Scalar::Bool(value))) => *value,
            _ => return Err(reject("selector `block_len_jitter` must be a Bool")),
        };
        let rx_test_pattern = match selector_value("rx_test_pattern") {
            None => "zero".to_owned(),
            Some(Value::Scalar(Scalar::Str(value))) if value == "zero" || value == "ramp" => value.clone(),
            _ => return Err(reject("selector `rx_test_pattern` must be `zero` or `ramp`")),
        };
        // MR-2: the number of X3xx devices the one radio holds (an `ideal` binding is refused the key above).
        let devices = match selector_value("devices") {
            None => 1,
            Some(Value::Scalar(Scalar::Int(n))) if (1..=64).contains(n) => *n as usize,
            _ => return Err(reject("selector `devices` must be an Int in 1..=64")),
        };
        let record_rows = rows_per_kind(&binding.selector, "MR-2").map_err(ModuleError::rejected)?;
        let tx_booked_bytes = tx_booked_bytes(&binding.selector, "MR-2").map_err(ModuleError::rejected)?;
        let layout = match kind {
            ProfileKind::X3xx => channels::from_selector_with(&binding.selector, devices).map_err(|why| reject(&why))?,
            ProfileKind::Ideal => channels::ideal_from_selector(&binding.selector).map_err(|why| reject(&why))?,
        };
        let profile = Profile::new(kind, layout);
        let timing = profile.timing();
        let mut sections = BTreeMap::new();
        sections.insert(section("envelope"), serde_json::to_value(profile.envelope()).expect("serializable envelope"));
        sections.insert(section("bursts"), serde_json::json!([]));
        sections.insert(section("faults"), serde_json::json!([]));
        sections.insert(section("rejected"), serde_json::json!([]));
        sections.insert(section("stats"), serde_json::json!({"rx_blocks": 0, "rx_samples": 0, "rx_link_discarded_samples": 0, "tx_blocks": 0, "rx_clipped": 0, "tx_clipped": 0, "tx_bursts": 0, "tx_switches_applied": 0, "tx_switches_cancelled": 0, "tx_switches_uncertain": 0, "impairment_interpolated": 0, "impairment_outside": 0, "tx_stops_applied": 0, "rx_stops_applied": 0}));
        if profile.rx_replay().is_some() {
            // MR-46: a receive Replay radio's three counters, from the start (a counter at 0 is never added).
            if let Some(serde_json::Value::Object(stats)) = sections.get_mut(&section("stats")) {
                for name in ["rx_record_samples", "rx_readout_retries", "rx_unread_samples"] {
                    stats.insert(name.to_owned(), serde_json::json!(0));
                }
            }
        }
        sections.insert(section("segments"), serde_json::json!([]));
        sections.insert(section("switches"), serde_json::json!([]));
        sections.insert(section("delays"), serde_json::json!([]));
        sections.insert(section("windows"), serde_json::json!([]));
        sections.insert(section("limits"), limits_section(record_rows, tx_booked_bytes));
        sections.insert(section("record_bound"), serde_json::json!({ "omitted": {} }));
        let mut instance = ProviderInstance::new(
            id.clone(),
            module_ref(),
            Some(run),
            profile.tree(&id, HOST_MEMORY),
            profile.fidelity(),
            Driving { stepped: true },
            (timing.min_timed_command_lead_ns > 0).then(|| Duration::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, timing.min_timed_command_lead_ns)),
        );
        instance.sections = sections;
        let (rx, tx) = MockRadio::streams(&profile, &id);
        let defaults = profile.defaults().clone();
        let staging = Staging::new(defaults.clone(), profile.channels());
        Ok(MockRadio {
            instance,
            source_root: None,
            resource: String::new(),
            profile,
            staging,
            config: defaults,
            prepare_called: false,
            prepared: false,
            armed: false,
            started: false,
            selector: Selector { block_len_jitter, rx_test_pattern },
            actions: None,
            clocks: None,
            time: None,
            events: None,
            root: None,
            lines: timeline::Lines::new(),
            rx,
            tx,
            faults: Vec::new(),
            start_tick: None,
            sync_end: None,
            wakeup: None,
            device_lost_reported: false,
            starts: AskedStarts::default(),
            lost_starts: Vec::new(),
            step_at: 0,
            losing: false,
            next_order: 0,
            medium: None,
            channel: None,
            inputs: None,
            records: Records {
                budgets: LISTS.into_iter().map(|list| (list, Budget::new(record_rows))).collect(),
                at_risk: Vec::new(),
                collecting: false,
                last_switch: BTreeMap::new(),
                newest_kept_switch: None,
            },
            tx_booked_bytes,
            stages: ezsdr_sim::stage::builtin(),
            user_code_failed: false,
            ledger: Default::default(),
            stopping: false,
        })
    }

    /// Hands this instance the Run's shared SimulationChannel medium; a Mock whose
    /// environment declares `sim.channel` refuses `prepare` without one (MR-31, CH-6).
    pub fn with_medium(mut self, medium: std::sync::Arc<Medium>) -> MockRadio {
        self.medium = Some(medium);
        self
    }

    /// Adds stage implementations to the table `sim.radios` reads (MR-44); a server hands the same table to the `sim.radios` check.
    pub fn with_stages(mut self, stages: Vec<StageImpl>) -> MockRadio {
        self.stages.extend(stages);
        self
    }

    /// A transmit channel's grid (CH-8); a test hook, on no contract.
    #[doc(hidden)]
    pub fn tx_grid(&self, channel: u16) -> Option<TxGrid> {
        let plan = self.tx.iter().find_map(|stream| stream.plan.clone())?;
        plan.grid(channel)
    }

    /// What the transmit side still holds (#144); a test hook, on no contract.
    #[doc(hidden)]
    pub fn retained(&self) -> Retained {
        let plan = self.tx.iter().find_map(|stream| stream.plan.clone());
        let segments = plan.as_ref().map_or(0, |plan| plan.plan().segments.len());
        let tx_changes = plan.map_or(0, |plan| plan.plan().channel_models.iter().map(|model| model.gain_db.len() + model.frequency_hz.len() + model.phase.len()).sum());
        let rx_changes = self.channel.as_ref().map_or(0, |mode| mode.rx_channels.iter().map(|model| model.gain_db.len() + model.frequency_hz.len() + model.phase.len()).sum());
        let rx_lines = || (0..self.rx.len()).filter_map(|k| self.lines.line(Self::rx_key(k)));
        Retained {
            segments,
            tx_changes,
            rx_changes,
            at_risk: self.records.at_risk.len(),
            rx_items: rx_lines().map(|line| line.items.len()).sum(),
            rx_plan: rx_lines().map(|line| line.plan.len()).sum(),
            snapshots: self.rx.iter().map(|stream| stream.snapshots.len()).sum(),
            asked: self.rx.iter().map(|stream| stream.asked.len()).sum(),
            starts_open: !self.starts.is_empty() || !self.lost_starts.is_empty() || self.rx.iter().any(|stream| !stream.asking.is_empty()),
        }
    }

    /// The number of receive and of transmit channels (RM-4), known from the binding alone: the stream count of each direction, which `connect` checks a request against before any device opens.
    pub fn channel_counts(&self) -> (usize, usize) {
        (self.profile.channel_count(Direction::Rx), self.profile.channel_count(Direction::Tx))
    }

    /// RM-29, EA-10e: the description built from this binding's layout, for `connected` and a Session's feed, known before any device opens.
    pub fn description(&self) -> &channels::Description {
        self.profile.channels()
    }

    fn reject(&self, reason: impl Into<String>) -> ModuleError {
        ModuleError::rejected(reason)
    }

    fn selector_id(&self) -> &str {
        self.instance.id.path()
    }

    /// What an Action's resolved node names (KC-23, RM-12, RM-15, RM-21): this instance,
    /// one of its streams, or something else. The judgement is `ezsdr_radio::addressed`'s
    /// one function, shared with the UHD Module.
    fn addressed(&self, node: Option<&ResourceId>) -> ezsdr_radio::Addressed {
        ezsdr_radio::addressed(&self.instance.id, node, |direction| match direction {
            Direction::Rx => self.rx.len(),
            Direction::Tx => self.tx.len(),
        })
    }

    /// Whether `key` is a configuration key of this instance's key set (RM-5, RM-27).
    fn is_configuration(&self, key: &ezsdr_kernel::spec::Key) -> bool {
        ezsdr_radio::channels::is_configuration(key)
    }

    /// RM-3, RM-30: the channel set and sample rate stream `k` of `direction` has in
    /// `configuration`.
    fn stream_set(&self, direction: Direction, k: usize, configuration: &BTreeMap<ezsdr_kernel::spec::Key, Value>) -> (timeline::Channels, f64) {
        let side = if direction == Direction::Rx { "rx" } else { "tx" };
        let description = self.profile.channels();
        (description.stream_channels(configuration, direction == Direction::Rx, k as u32), num_config(configuration, &ezsdr_radio::keys::stream(side, k as u32)))
    }

    /// RM-3, RM-30: how many channels stream `k` of `direction` holds in the configuration
    /// in force (MR-16's channel count).
    fn effective_stream_channels(&self, direction: Direction, k: usize) -> i64 {
        i64::from(self.stream_set(direction, k, &self.config).0.count())
    }

    /// The node the context's source root gives `path` (MR-28): the root itself for an
    /// empty path, and `path`'s segments below it otherwise.
    fn source_node(&self, path: &str) -> ResourceId {
        let root = self.source_root.clone().expect("prepared source root");
        let mut node = root.clone();
        for segment in path.split('/').filter(|segment| !segment.is_empty()) {
            match node.child(segment) {
                Ok(child) => node = child,
                Err(_) => return root,
            }
        }
        node
    }

    /// MR-28: an event whose source is the instance's root, or one of its streams, named
    /// by the stream's own path below the root.
    fn emit_event(&self, path: &str, kind: &str, severity: Severity, payload: serde_json::Value, at: TimePoint) -> Result<(), ModuleError> {
        self.emit_event_for(None, path, kind, severity, payload, at)
    }

    /// [`Self::emit_event`], as the refusal of the Action `refused` when it names one (MA-14, KC-27; #128: it is never cut by the Run's event bound).
    fn emit_event_for(&self, refused: Option<ActionId>, path: &str, kind: &str, severity: Severity, payload: serde_json::Value, at: TimePoint) -> Result<(), ModuleError> {
        let (Some(events), Some(_root), Some(_source_root)) = (&self.events, self.root, &self.source_root) else {
            return Ok(());
        };
        let node = self.source_node(path);
        let event = Event { source: EventSource::Node { node }, time: at, severity, kind: EventKind::parse(kind).expect("declared radio event kind"), payload };
        let sent = match refused {
            Some(action) => events.emit_refusal(action, event),
            None => events.emit_control(event),
        };
        sent.map_err(|error| ModuleError {
            kind: ezsdr_kernel::module_api::ModuleErrorKind::Internal,
            message: format!("MR-10: registered Radio event could not be emitted: {error:?}"),
            detail: serde_json::Value::Null,
        })?;
        Ok(())
    }

    /// RM-44: sends `radio.START_RESULT` for `action`, when a word about it ended its state; `at` is a root tick.
    fn answer(&self, action: ActionId, outcome: Option<StartOutcome>, at: Option<i64>) -> Result<(), ModuleError> {
        let (Some(outcome), Some(events), Some(root)) = (outcome, &self.events, self.root) else {
            return Ok(());
        };
        let payload = serde_json::to_value(ezsdr_radio::payloads::StartResultPayload { action, outcome, at: at.map(|at| TimePoint::new(root, at)) }).expect("a start result payload");
        let event = Event {
            source: EventSource::Node { node: self.source_node("") },
            time: TimePoint::new(root, self.step_at),
            severity: Severity::Info,
            kind: EventKind::parse(ezsdr_radio::kinds::START_RESULT).expect("declared radio event kind"),
            payload,
        };
        events.emit_answer(action, event).map_err(|error| ModuleError {
            kind: ezsdr_kernel::module_api::ModuleErrorKind::Internal,
            message: format!("RM-44: the answer could not be emitted: {error:?}"),
            detail: serde_json::Value::Null,
        })
    }

    /// RM-44: a transmit start's refusal, then its answer if it asked.
    fn refuse_burst(&mut self, id: ActionId, reason: &str, now: i64) -> Result<(), ModuleError> {
        self.reject_action_at(Some(id), "tx_burst", reason, now)?;
        self.end_start(id)
    }

    /// RM-44: a receive start's refusal, then its answer if it asked.
    fn refuse_start_rx(&mut self, id: ActionId, reason: &str, now: i64) -> Result<(), ModuleError> {
        self.reject_action_at(Some(id), "command", reason, now)?;
        self.end_start(id)
    }

    /// RM-44: answers a start that ends here, if it asked and is not answered. A refusal comes first, from the caller.
    fn end_start(&mut self, id: ActionId) -> Result<(), ModuleError> {
        let outcome = self.starts.end(id);
        self.answer(id, outcome, None)
    }

    /// RM-44: the first sample of the burst stream `k` opened last is out.
    fn burst_started(&mut self, k: usize) -> Result<(), ModuleError> {
        let Some((id, at, _)) = self.tx[k].opening.take() else { return Ok(()) };
        let outcome = self.starts.begin(id);
        self.answer(id, outcome, Some(at))
    }

    /// RM-44: sends every answer of `answers`, and returns the first failure after the last.
    fn answer_all(&self, answers: Vec<(ActionId, Option<StartOutcome>)>) -> Result<(), ModuleError> {
        let mut told = Ok(());
        for (id, outcome) in answers {
            told = told.and(self.answer(id, outcome, None));
        }
        told
    }

    /// RM-44, RM-46: takes the question out of the params or metadata of a start or a `stop_rx`, and records one that asks. Any other Action asks nothing.
    fn take_question(&mut self, id: ActionId, action: &mut Action) -> Result<(), String> {
        let params = match action {
            Action::TxBurst { metadata, .. } => metadata,
            Action::Command { ns, verb, params, .. } if ezsdr_radio::is_start_rx(ns, verb) || ezsdr_radio::is_stop_rx(ns, verb) => params,
            _ => return Ok(()),
        };
        if take_report_start(params)? {
            self.starts.ask(id);
        }
        Ok(())
    }

    fn stop_radio(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        // MA-7: `stop` also follows a refused `prepare`, which left nothing running.
        let Some(root) = self.root.filter(|_| self.prepared) else { return Ok(()) };
        let now = self.time.as_ref().expect("prepared time").now(root).and_then(|t| t.ticks_in(root)).map_err(|error| self.reject(format!("MR-25: {error}")))?;
        self.step_at = now;
        // What is due by now first, the stop then at now (RM-16, RM-25).
        // MR-44: a stage that fails while the due work is done does not leave the Stop undone; its error is returned after the Stop.
        let mut failed = None;
        let mut panicked: Option<Box<dyn std::any::Any + Send>> = None;
        if self.started && !self.device_lost_reported {
            let was_failed = self.user_code_failed;
            // MR-46, RM-40: the Run's end publishes nothing of a readout (the block due at `now` that no step has seen is unread).
            self.stopping = true;
            let advanced = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.advance(now))) {
                Ok(advanced) => advanced,
                Err(payload) if was_failed || !self.user_code_failed => std::panic::resume_unwind(payload),
                Err(payload) => {
                    panicked = Some(payload);
                    Ok(false)
                }
            };
            self.stopping = false;
            match advanced {
                Err(error) if error.kind == ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost => {}
                Err(error) if self.user_code_failed => failed = Some(error),
                other => {
                    other?;
                }
            }
        }
        if self.device_lost_reported {
            // MR-20: the device stopped at its loss, as an `abort` there, and `step` is gated
            // from then on, so nothing is published after it whatever `stop` does; `stop`
            // only refuses an Action still queued, having nothing left to stop.
            let told = self.answer_lost_starts();
            self.refuse_actions(DEVICE_LOST, now);
            return told;
        }
        let seq = self.arrival();
        let stopped = self.stop_at(mode, now, ezsdr_radio::RUN_ENDED, seq, ezsdr_radio::CancelReason::ProviderStop);
        if let Some(payload) = panicked {
            std::panic::resume_unwind(payload);
        }
        stopped.and_then(|()| failed.map_or(Ok(()), Err))
    }

    fn step_radio(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        if !self.prepared {
            return Ok(StepOutcome { progressed: false });
        }
        let root = self.root.ok_or_else(|| self.reject("MR-12: not prepared"))?;
        let u = time::to_v(self.clocks.as_ref().expect("prepared clocks"), root, until).map_err(|error| self.reject(format!("MR-12: {error}")))?;
        self.step_at = u;
        if self.device_lost_reported {
            // MR-20: a lost device carries out nothing; what reaches it is refused.
            let told = self.answer_lost_starts();
            self.refuse_actions(DEVICE_LOST, u);
            self.reclaim_tx();
            told?;
            return Ok(StepOutcome { progressed: false });
        }
        let mut progressed = false;
        // MR-20: in the step that applies a loss, the Actions reach the device at `u`, at or
        // after the loss, so none is carried out; the loss itself is applied below, in order.
        let loss_due = self.started && self.faults.iter().any(|fault| !fault.resolved && fault.entry.fault == FaultKind::DeviceLost && fault.tick <= u);
        if loss_due {
            self.refuse_actions(DEVICE_LOST, u);
        } else if self.user_code_failed {
            // MR-44: after a stage failed no new Action is carried out (nor is a stage called for it); what is booked and the Stop's cleanup go on.
            self.refuse_actions(STAGE_FAILED, u);
        } else if let Some(actions) = self.actions.clone() {
            while let Some(dispatched) = actions.recv() {
                self.handle_action(dispatched, u)?;
                progressed = true;
            }
        }
        progressed |= self.advance(u)?;
        Ok(StepOutcome { progressed })
    }

    /// RM-44: a booked start that nothing transmits or receives any more is `not_started`. Run on the way out of `step` and `stop`, after their refusals.
    fn sweep_starts(&mut self) -> Result<(), ModuleError> {
        // An entry counts while its start is unanswered; after a stage failed no receive segment begins or publishes (MR-44).
        for rx in &mut self.rx {
            rx.asking.retain(|_, id| !self.user_code_failed && self.starts.asked(*id));
        }
        let booked = self.starts.booked();
        if booked.is_empty() {
            return Ok(());
        }
        let mut held = std::collections::BTreeSet::new();
        for tx in &self.tx {
            held.extend(tx.book.list.unread_bookings().into_iter().map(|burst| burst.id));
            held.extend(tx.book.list.held.values().map(|burst| burst.id));
            held.extend(tx.book.open.as_ref().map(|open| open.booking.id));
        }
        for k in 0..self.rx.len() {
            // A segment can still publish while it runs uncut, or while the plan has it ahead.
            let (running, from) = (self.rx[k].running.as_ref().map(|rx| (rx.by, rx.ended)), self.rx[k].from);
            let plan = self.lines.line(Self::rx_key(k)).map(|line| &line.plan);
            self.rx[k].asking.retain(|&seq, _| match running {
                Some((Some(by), ended)) if by == seq => !ended,
                _ => plan.is_some_and(|plan| plan.iter().any(|segment| segment.by == Some(seq) && segment.origin >= from)),
            });
            held.extend(self.rx[k].asking.values().copied());
        }
        let gone = booked.into_iter().filter(|id| !held.contains(id)).map(|id| (id, self.starts.end(id))).collect();
        self.answer_all(gone)
    }

    /// The tick that answers stream `k`'s open burst, while its start is unanswered (RM-44).
    fn opening_tick(&self, k: usize) -> Option<i64> {
        self.tx[k].opening.filter(|&(id, ..)| self.starts.asked(id)).map(|(_, _, tick)| tick)
    }

    /// RM-44: the starts a loss took are `uncertain`.
    fn answer_lost_starts(&mut self) -> Result<(), ModuleError> {
        let lost = std::mem::take(&mut self.lost_starts);
        self.answer_all(lost.into_iter().map(|id| (id, Some(StartOutcome::Uncertain))).collect())
    }

    /// Emits receive stream `k`'s `radio.RX_OVERFLOW` on the hot path with RM-24's bytes, as
    /// a device's sample path must (MR-37, RS-32).
    fn emit_overflow(&self, k: usize, payload: ezsdr_radio::payloads::RxOverflowPayload, at: TimePoint) -> Result<(), ModuleError> {
        let (Some(events), Some(handle)) = (&self.events, self.rx[k].overflow) else {
            return Ok(());
        };
        events.emit(handle, at, Severity::Warning, &payload.to_hot()).map_err(|error| ModuleError {
            kind: ezsdr_kernel::module_api::ModuleErrorKind::Internal,
            message: format!("MR-37: registered Radio event could not be emitted: {error:?}"),
            detail: serde_json::Value::Null,
        })
    }

    fn plan_rx_block(&mut self, k: usize) {
        if self.rx[k].running.as_ref().is_none_or(|rx| rx.planned.is_some()) {
            return;
        }
        if let Some(rx) = self.rx[k].running.as_ref() {
            debug_assert_eq!(rx.handle.root_ticks_per_tick(), rx.ratio);
        }
        let len = if self.selector.block_len_jitter {
            let jitter = self.rx[k].rng.as_mut().map(|rng| rng.below(u64::from(self.profile.block_len() * 2))).unwrap_or(0);
            1 + jitter as i64
        } else {
            i64::from(self.profile.block_len())
        };
        if let Some(rx) = self.rx[k].running.as_mut() {
            rx.planned = Some(len);
        }
    }

    fn emit_rx_until(&mut self, k: usize, until: i64) -> Result<bool, ModuleError> {
        // MR-44: after a stage failed nothing more is published, and no stage runs again.
        if self.user_code_failed {
            return Ok(false);
        }
        let mut progressed = false;
        // MR-46: nothing in the loop applies a fault, so a receive Replay's cutting fault is found once.
        let replay_fault = self.profile.rx_replay().is_some().then(|| self.rx_replay_fault_tick(k));
        while let Some(rx) = self.rx[k].running.as_ref() {
            let (next, origin, ratio) = (rx.next, rx.origin, rx.ratio);
            let cut = self.rx_cut(k);
            if cut.is_some_and(|cut| cut <= next) {
                self.rx_settle(k, until)?;
                break;
            }
            if self.rx[k].running.as_ref().is_some_and(|rx| rx.recorded_to.is_some()) {
                // MR-46: an overrun stopped the record; the segment waits for its logical cut.
                self.rx_settle(k, until)?;
                break;
            }
            // Every fault cuts the block in progress at its instant (MR-20).
            let fault = self.faults.iter().filter(|fault| fault.fires()).map(|fault| fault.tick).min();
            // MR-46: a receive Replay's record is cut only by the overrun that stops it and a device loss (`rx_replay_fault_tick`), found once above the loop.
            let fault = replay_fault.unwrap_or(fault);
            let fault_cut = fault.map(|tick| time::k_at_or_after(origin, ratio, tick).ok_or_else(|| self.reject("MR-12: receive cut overflow"))).transpose()?;
            if fault_cut.is_some_and(|fault_cut| fault_cut <= next) {
                break;
            }
            self.plan_rx_block(k);
            let Some(planned) = self.rx[k].running.as_ref().and_then(|rx| rx.planned) else {
                break;
            };
            let mut stop = next.checked_add(planned).ok_or_else(|| self.reject("MR-12: sample index overflow"))?;
            for bound in [fault_cut, cut].into_iter().flatten() {
                stop = stop.min(bound);
            }
            let after = time::v_after(origin, ratio, stop - 1).ok_or_else(|| self.reject("MR-14: block time overflow"))?;
            if after > until {
                break;
            }
            let (flags, lost, channels) = self.rx[k].running.as_ref().map(|rx| (rx.flags, rx.lost, rx.channels.count() as u16)).expect("a receive stream");
            if self.profile.rx_replay().is_some() {
                // MR-46: a receive Replay records the codes of the block; its readout publishes them later.
                self.record_rx(k, next, stop, channels)?;
                progressed = true;
                continue;
            }
            let full = self.publish_rx(k, next, stop, channels, flags, lost)?;
            progressed = true;
            self.rx_published(k, next, stop, full, lost)?;
        }
        Ok(progressed)
    }

    /// RM-38, MR-19: what the block `[next, stop)` leaves once its views were offered: a `Full` link discarded it and the next block carries the gap; an accepted one moves the delivered position.
    /// The one place both a host receive and a receive Replay's readout come to (MR-46).
    fn rx_published(&mut self, k: usize, next: i64, stop: i64, full: bool, lost: Option<u64>) -> Result<(), ModuleError> {
        // RM-44: the segment's first block starts it, also one a full link discards.
        if let Some((by, origin, ratio)) = self.rx[k].running.as_ref().and_then(|rx| Some((rx.by?, rx.origin, rx.ratio))) {
            if let Some(id) = self.rx[k].asking.remove(&by) {
                let outcome = self.starts.begin(id);
                self.answer(id, outcome, time::v_of(origin, ratio, next))?;
            }
        }
        if full {
            // RM-38: the device does not wait; the block is discarded and the next one carries the gap. Nothing else moves: `undelivered`, the head and the pending report stay (RM-16, MR-35).
            let samples = (stop - next) as u64;
            let refused = self.rx[k].running.as_mut().map(|rx| rx.discards.refuse(samples)).expect("a receive stream");
            self.add_stat(ezsdr_radio::rx_link::DISCARDED_STAT, refused.samples);
            if refused.raise_event {
                let domain = self.rx[k].running.as_ref().and_then(|rx| rx.domain).expect("a published block registered the clock");
                let path = self.rx[k].path.clone();
                self.emit_event(&path, EventKind::LINK_BACKPRESSURE, Severity::Warning, ezsdr_radio::rx_link::event_payload(), TimePoint::new(domain, next))?;
            }
            if let Some(rx) = self.rx[k].running.as_mut() {
                rx.next = stop;
                rx.planned = None;
                rx.flags = rx.flags | ezsdr_radio::rx_link::GAP_FLAGS;
                rx.lost = Some(lost.unwrap_or(0).saturating_add(samples));
            }
        } else if self.rx[k].running.is_some() {
            let pending_row = self.rx[k].running.as_mut().and_then(|rx| rx.pending_row.take());
            let pushed = pending_row.map(|row| self.push_segment_row(Direction::Rx, k, row));
            let rx = self.rx[k].running.as_mut().expect("a receive stream");
            if let Some(row) = pushed {
                rx.row = row;
            }
            rx.next = stop;
            rx.undelivered = stop;
            rx.planned = None;
            rx.flags = BlockFlags::NONE;
            rx.lost = None;
            // `stop > next` was checked above, so both counts are at least one.
            let samples = (stop - next) as u64;
            self.add_stat("rx_blocks", 1);
            self.add_stat("rx_samples", samples);
        }
        Ok(())
    }

    /// MR-35, RM-2: the wire codes of samples `[first, stop)` of receive stream `k`'s running segment, channel after channel: the channel model, the stages and the RF front end, or the test pattern.
    /// One function for a host receive's block and a receive Replay's record (MR-46); it starts the stages' `begin`, counts what they looked up and what clipped.
    fn rx_code(&mut self, k: usize, first: i64, stop: i64, channels: u16) -> Result<Codes, ModuleError> {
        let len = u32::try_from(stop - first).map_err(|_| self.reject("MR-13: block length overflow"))?;
        let samples = channels as usize * len as usize;
        let pattern = self.selector.rx_test_pattern.clone();
        let (origin, ratio, head_until) = self.rx[k].running.as_ref().map(|rx| (rx.origin, rx.ratio, rx.head_until)).expect("a receive stream publishes");
        let mut clipped = 0u64;
        let (mut interpolated, mut outside) = (0u64, 0u64);
        let begin = self.rx[k].running.as_mut().and_then(|rx| rx.begin.take());
        let root_rate = if begin.is_some() {
            Some(self.clocks.as_ref().expect("prepared clocks").nominal_rate(self.root.expect("prepared root")).map_err(|error| self.reject(format!("MR-35: {error}")))?)
        } else {
            None
        };
        // A stage's failure ends the loops; the lookups its begins already made are counted before the error is returned (MR-44).
        let mut failure: Option<ModuleError> = None;
        // The wire codes of the channel model's samples, kept as codes until a view is built (MR-35, RM-2).
        let received: Option<Vec<(i16, i16)>> = if self.channel.is_some() {
            let Some((mode, channel_set)) = self.channel.as_mut().and_then(|mode| Some((mode, self.rx[k].running.as_ref()?.channels))) else {
                return Err(self.reject("MR-35: layout receive channel model is absent"));
            };
            let length = len as usize;
            let mut out = vec![(0, 0); samples];
            if !std::mem::replace(&mut mode.windows_written, true) {
                let rows: Vec<serde_json::Value> = mode
                    .medium
                    .windows(&mode.fragment)
                    .into_iter()
                    .map(|row| {
                        let kernel = match row.kernel {
                            Interpolation::Full => "full",
                            Interpolation::Shrunk => "shrunk",
                            Interpolation::Zoh => "zoh",
                        };
                        serde_json::json!({ "coupling": row.coupling, "tx": row.tx.as_str(), "tx_channel": row.tx_channel, "rx_channel": row.rx_channel, "window_ticks": format!("{}/{}", row.window_ticks.num, row.window_ticks.den), "kernel": kernel })
                    })
                    .collect();
                if let Some(serde_json::Value::Array(list)) = self.instance.sections.get_mut(&section("windows")) {
                    list.extend(rows);
                }
            }
            // CH-14: a front end's `radiate` of any radio runs inside this publish, so the mark stands from here until every channel has passed, not only while a stage runs (MR-44, MR-45).
            let front_end = mode.medium.has_front_end();
            if front_end {
                self.user_code_failed = true;
            }
            'channels: for (position, logical) in channel_set.iter().enumerate() {
                let model = &mode.rx_channels[logical as usize];
                let receive = RxGrid { period: ratio, delay_samples: u64::try_from(model.path_delay_samples).expect("MR-44: an applied path delay is not negative") };
                // Loop 1: the field, the receive gain and the LO phase, then the stages (MR-35, MR-44); the head's samples go through the stages too.
                let mut signal = Vec::with_capacity(length);
                for sample in first..stop {
                    let stamp = RootInstant::of_sample(origin, ratio, sample);
                    let antenna = RootInstant::of_sample(origin, ratio, sample.saturating_sub(model.path_delay_samples));
                    let f_r = model.frequency_hz.at(stamp) + model.frequency_shift_hz;
                    let (fr, fi) = match mode.medium.field(&mode.fragment, logical as u16, f_r, receive, antenna) {
                        Ok((fr, fi)) => (fr, fi),
                        Err(reason) => {
                            // CH-14, CH-15: a failure of the field marks the receive like a stage's, so a Stop after it does not evaluate the block again (MR-44).
                            self.user_code_failed = true;
                            failure = Some(ModuleError::rejected(format!("MR-45: {reason}")));
                            break 'channels;
                        }
                    };
                    let amplitude = 10f64.powf(model.gain_db.at(stamp) / 20.0);
                    let (sin, cos) = model.phase.at(stamp).sin_cos();
                    let (re, im) = (amplitude * (fr * cos + fi * sin), amplitude * (fi * cos - fr * sin));
                    signal.push(ezsdr_sim::stage::Iq { re, im });
                }
                let chain = &mut mode.rx_stages[logical as usize];
                if !chain.is_empty() {
                    self.user_code_failed = true;
                    if let Some(why) = begin {
                        let at = RootInstant::of_sample(origin, ratio, first);
                        let (frequency_hz, gain_db) = (model.frequency_hz.at(at), model.gain_db.at(at));
                        let rate = root_rate.expect("a begin has the root rate").checked_div(ratio).map_err(|error| ModuleError::rejected(format!("MR-35: {error}")))?;
                        for entry in chain.iter_mut() {
                            entry.stage.begin(&ezsdr_sim::stage::Begin::new(why, at, rate, frequency_hz, gain_db));
                            if let (Some(built_in), Why::Start) = (&entry.built_in, why) {
                                match built_in.class(radios::rate_key(rate), frequency_hz, gain_db) {
                                    radios::Class::Interpolated => interpolated += 1,
                                    radios::Class::Outside => outside += 1,
                                    radios::Class::Exact => {}
                                }
                            }
                        }
                    }
                    for (index, entry) in chain.iter_mut().enumerate() {
                        for piece in signal.chunks_mut(65_536) {
                            entry.stage.process(piece);
                            if !finite(piece) {
                                failure = Some(ModuleError::rejected(format!("MR-44: sim.radios.{}.rx.{logical}.stages[{index}] ({}) gave a non-finite sample", mode.fragment, entry.model)));
                                break 'channels;
                            }
                        }
                    }
                    self.user_code_failed = front_end;
                }
                // Loop 2: the head is exact zero, then the f32 cast comes first, because `Q` is defined on an f32 (MR-35).
                for (sample, value) in (first..stop).zip(signal) {
                    let (re, im) = (value.re, value.im);
                    let (re, im) = if sample < head_until { (0.0, 0.0) } else { (re, im) };
                    let (re, im) = (re as f32, im as f32);
                    if saturates(re) || saturates(im) {
                        clipped += 1;
                    }
                    out[position * length + (sample - first) as usize] = (quantize(re), quantize(im));
                }
            }
            // A failure leaves the mark set (MR-44): `break 'channels` comes here too.
            if failure.is_none() {
                self.user_code_failed = false;
            }
            Some(out)
        } else {
            None
        };
        self.add_stat("impairment_interpolated", interpolated);
        self.add_stat("impairment_outside", outside);
        if let Some(error) = failure {
            return Err(error);
        }
        self.add_stat("rx_clipped", clipped);
        Ok(Codes { received, ramp: pattern == "ramp", first, len: len as usize })
    }

    fn publish_rx(&mut self, k: usize, first: i64, stop: i64, channels: u16, flags: BlockFlags, lost: Option<u64>) -> Result<bool, ModuleError> {
        let domain = self.rx_register(k)?;
        let len = u32::try_from(stop - first).map_err(|_| self.reject("MR-13: block length overflow"))?;
        let samples = channels as usize * len as usize;
        if self.rx[k].pool.is_none() || self.rx[k].pool16.is_none() {
            return Err(self.reject("MR-13: receive pool is absent"));
        }
        // MR-46: a receive Replay's readout publishes the codes it recorded; every other block's codes are computed now (MR-35).
        let codes = match self.readout_codes(k, first, stop) {
            Some(codes) => codes,
            None => self.rx_code(k, first, stop, channels)?,
        };
        let code = |channel: usize, index: usize| codes.at(channel, index);
        // RM-2: `D` runs only when the cf32 view is linked, and the sc16 view is the codes themselves.
        let bytes = (!self.rx[k].links.is_empty()).then(|| {
            self.rx[k].pool.as_mut().expect("pool was checked").fill(samples * channels::RxView::Cf32.bytes_per_sample() as usize, |buffer| {
                for channel in 0..channels as usize {
                    for index in 0..len as usize {
                        let (i, q) = code(channel, index);
                        write_cf32(buffer, len as usize, channel, index, dequantize(i), dequantize(q));
                    }
                }
            })
        });
        let bytes16 = (!self.rx[k].links16.is_empty()).then(|| {
            self.rx[k].pool16.as_mut().expect("pool was checked").fill(samples * channels::RxView::Sc16.bytes_per_sample() as usize, |buffer| {
                for channel in 0..channels as usize {
                    for index in 0..len as usize {
                        let (i, q) = code(channel, index);
                        write_sc16(buffer, len as usize, channel, index, i, q);
                    }
                }
            })
        });
        // One header for both views (RM-2): the same time, length, validity, flags and loss; only the contract differs.
        let mut header = BlockHeader::new(TimePoint::new(domain, first), len, channels, Direction::Rx, channels::RxView::Cf32.contract());
        header.flags = flags;
        header.lost = lost;
        let mut full = false;
        if let Some(bytes) = bytes {
            let block =
                std::sync::Arc::new(SampleBlock::new_host(header.clone(), HOST_MEMORY, bytes, channels::RxView::Cf32.bytes_per_sample()).map_err(|error| self.reject(format!("MR-13: {error}")))?);
            full |= publish_to(&self.rx[k].links, &block);
        }
        if let Some(bytes) = bytes16 {
            let mut header = header;
            header.contract = channels::RxView::Sc16.contract();
            let block = std::sync::Arc::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, channels::RxView::Sc16.bytes_per_sample()).map_err(|error| self.reject(format!("MR-13: {error}")))?);
            full |= publish_to(&self.rx[k].links16, &block);
        }
        // MR-19, RM-38: a block the link refused consumes no pending report; the report waits for the block a link accepts.
        if !full {
            // RM-17, MR-37: one event for the faults' loss, at their first lost sample and with their causes.
            if let Some(PendingReport { report, .. }) = self.rx[k].running.as_mut().and_then(|rx| rx.report.take()) {
                if let Some(payload) = report.payload() {
                    self.emit_overflow(k, payload, TimePoint::new(domain, report.first))?;
                }
            }
        }
        Ok(full)
    }

    /// MR-21: whether receive stream `k` runs its segment at the fault instant `f` received
    /// with `seq`.
    fn rx_runs(&self, k: usize, f: i64, seq: u64) -> Result<bool, ModuleError> {
        // MR-21: on a receive Replay radio a stream records at `f` iff `o <= f < c`, so a segment that begins at `f` records and one cut at `f` (a bound or a `Stop` Action) does not: Replay counts both before the fault with `seq = u64::MAX`, a host radio counts by the fault's `seq`. `Provider::stop` comes after `advance(now)`, which applies the fault first.
        let replay = self.profile.rx_replay().is_some();
        let seq = if replay { u64::MAX } else { seq };
        let running = match (self.rx[k].running.as_ref(), self.lines.line(Self::rx_key(k))) {
            (Some(rx), _) if rx.ended => false,
            (Some(rx), Some(line)) => f >= rx.origin && line.made(rx.origin, rx.config(), f, seq).map_err(rm25)?.filter(|segment| segment.by == rx.by).is_some_and(|segment| segment.cut.is_none()),
            _ => false,
        };
        if running || !replay {
            return Ok(running);
        }
        // The fault is found (`rx_replay_fault_tick`) before a segment that begins at or before `f` has begun.
        Ok(match (self.rx_next_segment(k).filter(|segment| segment.origin <= f), self.lines.line(Self::rx_key(k))) {
            (Some(segment), Some(line)) => line.made(segment.origin, segment.config, f, seq).map_err(rm25)?.filter(|made| made.by == segment.by).is_some_and(|made| made.cut.is_none()),
            _ => false,
        })
    }

    /// MR-21, MR-22, D5: the lowest-numbered receive stream the fault at `index` cuts — one
    /// running at the fault's instant (RM-29); none when no stream runs then, which leaves
    /// the fault unapplied (MR-20).
    fn faulted_rx_stream(&self, index: usize) -> Result<Option<usize>, ModuleError> {
        let (f, seq) = (self.faults[index].tick, self.faults[index].order);
        // MR-21, MR-46: a receive Replay record an overrun stopped cannot overflow again, so it is not the stream the next fault names.
        for k in 0..self.rx.len() {
            if self.rx_runs(k, f, seq)? && (self.rx_next_segment(k).is_some_and(|segment| segment.origin <= f) || self.rx[k].running.as_ref().is_some_and(|rx| rx.recorded_to.is_none())) {
                return Ok(Some(k));
            }
        }
        Ok(None)
    }

    /// MR-21, MR-22: an overrun or a sequence error at `f`, on the receive stream `k`'s
    /// segment running then; its row is written now and never revised, its event comes with
    /// the block that carries its loss, if any (MR-20; spec 22, VH-5).
    fn apply_rx_fault(&mut self, k: usize, index: usize) -> Result<(), ModuleError> {
        if self.faults[index].resolved {
            return Ok(());
        }
        self.faults[index].resolved = true;
        let (f, seq) = (self.faults[index].tick, self.faults[index].order);
        let runs = self.rx_runs(k, f, seq)?;
        let Some(rx) = self.rx[k].running.as_ref().filter(|_| runs) else {
            self.record_fault(index, 0);
            return Ok(());
        };
        if self.profile.rx_replay().is_some() {
            return self.apply_replay_fault(k, index);
        }
        let (origin, ratio, next) = (rx.origin, rx.ratio, rx.next);
        let kf = time::k_at_or_after(origin, ratio, f).unwrap_or(next).max(next);
        let (kg, cause) = match self.faults[index].entry.fault {
            FaultKind::RxOverflow => {
                // RM-17: G plus the receive wait w at this stream's rate (`x3xx::rx_wait_ticks` through the profile: one packet plus the allowance; `ideal` has none).
                let clocks = self.clocks.as_ref().expect("prepared clocks");
                let root = self.root.expect("prepared root");
                let ticks = |ns: i64| time::ns_to_v(clocks, root, ns).map_err(|error| self.reject(format!("MR-21: {error}")));
                let gap = ticks(self.profile.timing().overflow_restart_gap_ns)?;
                let wait = self.profile.rx_wait_ticks(ratio, ticks(self.profile.delivery_allowance_ns())?, ticks(x3xx::RX_WAIT_MAX_NS)?);
                let target = f.checked_add(gap).and_then(|target| target.checked_add(wait)).ok_or_else(|| self.reject("MR-21: restart time overflow"))?;
                (time::k_at_or_after(origin, ratio, target).unwrap_or(kf).max(kf), ezsdr_radio::payloads::RxOverflowCause::Overrun)
            }
            FaultKind::RxSequenceError => (kf.saturating_add(i64::from(self.profile.block_len())), ezsdr_radio::payloads::RxOverflowCause::Sequence),
            FaultKind::DeviceLost => unreachable!("a loss ends the device (MR-20)"),
        };
        let lost = kg - kf;
        if let Some(rx) = self.rx[k].running.as_mut() {
            rx.next = kg;
            rx.planned = None;
            if lost > 0 {
                if matches!(cause, ezsdr_radio::payloads::RxOverflowCause::Overrun) {
                    rx.head_until = kg + rx.head;
                }
                rx.flags = rx.flags
                    | BlockFlags::GAP_BEFORE
                    | match cause {
                        ezsdr_radio::payloads::RxOverflowCause::Overrun => BlockFlags::RESTARTED,
                        ezsdr_radio::payloads::RxOverflowCause::Sequence => BlockFlags::SEQ_DISCONTINUITY,
                    };
                rx.lost = Some(rx.lost.unwrap_or(0).saturating_add(lost as u64));
                rx.note(kf, kg, cause);
                rx.begin_with(match cause {
                    ezsdr_radio::payloads::RxOverflowCause::Overrun => ezsdr_sim::stage::Why::Overrun,
                    ezsdr_radio::payloads::RxOverflowCause::Sequence => ezsdr_sim::stage::Why::Gap,
                });
            }
        }
        self.faults[index].applied = true;
        self.record_fault(index, lost as u64);
        Ok(())
    }

    fn record_fault(&mut self, index: usize, lost: u64) {
        #[derive(serde::Serialize)]
        struct Record {
            at: TimePoint,
            fault: FaultKind,
            applied: bool,
            lost: u64,
        }
        let fault = &self.faults[index];
        let record = Record { at: TimePoint::new(self.root.expect("prepared root"), fault.tick), fault: fault.entry.fault, applied: fault.applied, lost };
        let kind = serde_json::to_value(record.fault).expect("fault kind").as_str().map(str::to_owned);
        self.push_row("faults", RowKey::kind(kind.unwrap_or_else(|| "other".to_owned())), serde_json::to_value(record).expect("fault section row"));
    }

    /// MR-20: the faults not yet fired are recorded in the order they would have fired (SE-4): by instant, document order (`self.faults`' own) breaking ties.
    fn record_pending_faults(&mut self) {
        let mut pending: Vec<usize> = (0..self.faults.len()).filter(|&index| !self.faults[index].resolved).collect();
        pending.sort_by_key(|&index| self.faults[index].tick);
        for index in pending {
            self.faults[index].resolved = true;
            self.record_fault(index, 0);
        }
    }

    fn schedule_wakeup(&mut self) -> Result<(), ModuleError> {
        let (Some(time), Some(root)) = (self.time.clone(), self.root) else {
            return Ok(());
        };
        let now = time.now(root).and_then(|t| t.ticks_in(root)).map_err(|error| self.reject(format!("MR-14: {error}")))?;
        let mut next: Option<i64> = None;
        let mut wake = |tick: i64| next = Some(next.map_or(tick, |next| next.min(tick)));
        if self.started {
            self.faults.iter().filter(|fault| fault.fires()).for_each(|fault| wake(fault.tick));
            for k in 0..self.rx.len() {
                if let Some(segment) = self.rx_next_segment(k) {
                    wake(segment.origin);
                }
            }
        }
        for k in 0..self.rx.len() {
            let cut = self.rx_cut(k);
            if self.rx[k].running.as_ref().is_some_and(|rx| rx.recorded_to.is_none() && cut.is_none_or(|cut| rx.next < cut)) {
                let fault = self.faults.iter().filter(|fault| fault.fires()).map(|fault| fault.tick).min();
                let fault = if self.profile.rx_replay().is_some() { self.rx_replay_fault_tick(k) } else { fault };
                let rx = self.rx[k].running.as_ref().expect("a receive stream");
                let fault_cut = fault.and_then(|tick| time::k_at_or_after(rx.origin, rx.ratio, tick));
                if fault_cut.is_none_or(|fault_cut| fault_cut > rx.next) {
                    self.plan_rx_block(k);
                }
                if let Some(rx) = self.rx[k].running.as_ref() {
                    if let Some(planned) = rx.planned {
                        let stop = [fault_cut, cut].into_iter().flatten().fold(rx.next.saturating_add(planned), i64::min);
                        if stop > rx.next {
                            if let Some(tick) = time::v_after(rx.origin, rx.ratio, stop - 1) {
                                wake(tick);
                            }
                        }
                    }
                }
            }
            // RM-16: a running segment whose samples are all at or past its cut (the last block ended there, or an overrun skipped beyond it) still wakes at the cut's instant to settle.
            if let Some(cut) = cut {
                if let Some(rx) = self.rx[k].running.as_ref().filter(|rx| !rx.ended && rx.next >= cut) {
                    if let Some(tick) = time::v_of(rx.origin, rx.ratio, cut) {
                        wake(tick);
                    }
                }
            }
            // MR-46: a receive Replay whose record an overrun stopped settles at its logical cut, though it has not reached it.
            if let (Some(cut), Some(rx)) = (cut, self.rx[k].running.as_ref().filter(|rx| !rx.ended && rx.recorded_to.is_some())) {
                if let Some(tick) = time::v_of(rx.origin, rx.ratio, cut) {
                    wake(tick);
                }
            }
        }
        // MR-46: a receive Replay wakes for the next block of its readout, or the end of an empty one.
        if let Some(tick) = self.rx_readout_wake()? {
            wake(tick);
        }
        for k in 0..self.tx.len() {
            if let (Some(block), Some(clock)) = (self.tx_block(k, None), self.tx_now(k)) {
                if let Some(tick) = time::v_after(clock.origin, clock.handle.root_ticks_per_tick(), block.next.saturating_add(block.wanted) - 1) {
                    wake(tick);
                }
            }
            if let Some(tick) = self.opening_tick(k) {
                wake(tick);
            }
            if let Some(clock) = self.tx_now(k) {
                let (handle, origin) = (&clock.handle, clock.origin);
                if let Some(start) = self.tx[k].book.list.held.keys().next().copied() {
                    if let Some(tick) = time::v_floor(origin, handle.root_ticks_per_tick(), start) {
                        wake(tick);
                    }
                }
            }
        }
        let wanted = next.filter(|tick| *tick > now);
        if self.wakeup.is_some_and(|handle| wanted == Some(handle.ticks)) {
            return Ok(());
        }
        if let Some(handle) = self.wakeup.take() {
            time.cancel(handle);
        }
        if let Some(tick) = wanted {
            self.wakeup = Some(time.schedule(TimePoint::new(root, tick), Box::new(|_| {})).map_err(|error| self.reject(format!("MR-14: {error}")))?);
        }
        Ok(())
    }

    /// MR-20, MR-44: takes every queued Action without carrying it out, recording each in `rejected` with `reason`. An
    /// `UpdateParameter` is also refused by name, so it leaves the Kernel's configuration (MA-14), and so are a start (RM-44) and a `stop_rx` (RM-46); the others emit nothing.
    fn refuse_actions(&mut self, reason: &str, at: i64) {
        let Some(actions) = self.actions.clone() else { return };
        while let Some(mut dispatched) = actions.recv() {
            let id = dispatched.id;
            let name = Self::action_name(&dispatched.action);
            // RM-44: a question that is no Bool records nothing; the refusal below is the Action's.
            let _ = self.take_question(id, &mut dispatched.action);
            // An event that cannot be emitted does not stop the drain, nor `stop`; an update's value is restored all the same.
            let _ = match &dispatched.action {
                Action::UpdateParameter { .. } => self.reject_action_at(Some(id), name, reason, at),
                Action::TxBurst { .. } => self.refuse_burst(id, reason, at),
                Action::Command { ns, verb, .. } if ezsdr_radio::is_start_rx(ns, verb) || ezsdr_radio::is_stop_rx(ns, verb) => self.refuse_start_rx(id, reason, at),
                _ => {
                    self.record_rejected_action(name, reason, at);
                    Ok(())
                }
            };
        }
    }

    fn record_rejected_action(&mut self, kind: &str, reason: &str, at: i64) {
        #[derive(serde::Serialize)]
        struct Rejected {
            kind: String,
            reason: String,
            at: TimePoint,
        }
        let time = TimePoint::new(self.root.expect("prepared root"), at);
        // RM-42: a row's kind is its `kind` and the rule id its `reason` starts with.
        let key = rule_id(reason).map_or_else(|| kind.to_owned(), |id| format!("{kind}:{id}"));
        self.push_row("rejected", RowKey::kind(key), serde_json::to_value(Rejected { kind: kind.to_owned(), reason: reason.to_owned(), at: time }).expect("rejection section row"));
    }

    /// RM-22: `COMMAND_REJECTED`, naming the Action by `id` when it is refused at receipt; a named Action is refused with `emit_refusal` (KC-27), the Action-less refusal is an ordinary control event.
    fn reject_action_at(&mut self, id: Option<ActionId>, kind: &str, reason: &str, at: i64) -> Result<(), ModuleError> {
        self.record_rejected_action(kind, reason, at);
        let time = TimePoint::new(self.root.expect("prepared root"), at);
        let payload = serde_json::to_value(ezsdr_radio::payloads::CommandRejectedPayload { action: id, kind: kind.to_owned(), reason: reason.to_owned() }).expect("command rejection payload");
        self.emit_event_for(id, "", ezsdr_radio::kinds::COMMAND_REJECTED, Severity::Error, payload, time)
    }

    /// RM-42: appends `row` to the section `list` if its kind has budget, else counts it in `record_bound`.
    fn push_row(&mut self, list: &'static str, key: RowKey, row: serde_json::Value) -> Slot {
        let slot = self.records.budgets.get_mut(list).expect("a bounded list").admit(key);
        if slot.is_kept() {
            if let Some(serde_json::Value::Array(rows)) = self.instance.sections.get_mut(&section(list)) {
                rows.push(row);
            }
        } else {
            self.refresh_bound();
        }
        slot
    }

    /// RM-42: writes the `record_bound` section from the lists' budgets.
    fn refresh_bound(&mut self) {
        let omitted: serde_json::Map<String, serde_json::Value> =
            self.records.budgets.iter().filter(|(_, budget)| !budget.omitted().is_empty()).map(|(list, budget)| ((*list).to_owned(), serde_json::json!(budget.omitted()))).collect();
        self.instance.sections.insert(section("record_bound"), serde_json::json!({ "omitted": omitted }));
    }

    /// MR-23: a burst record of transmit stream `k`; `tx_bursts` counts it here, and a Stop's tail is held in `at_risk` until a loss can no longer cut it.
    fn record_burst(&mut self, k: usize, record: BurstRecord) {
        let row = serde_json::to_value(&record).expect("burst record");
        let slot = self.push_row("bursts", RowKey::stream(None, k), row.clone());
        self.add_stat("tx_bursts", 1);
        if self.records.collecting {
            self.records.at_risk.push(AtRisk { record, row: slot.is_kept().then_some(row), slot });
        }
    }

    fn sub_stat(&mut self, name: &str) {
        if let Some(serde_json::Value::Object(stats)) = self.instance.sections.get_mut(&section("stats")) {
            let total = stats.get(name).and_then(serde_json::Value::as_u64).unwrap_or(0);
            stats.insert(name.to_owned(), serde_json::json!(total.saturating_sub(1)));
        }
    }

    fn add_stat(&mut self, name: &str, n: u64) {
        if n == 0 {
            return;
        }
        if let Some(serde_json::Value::Object(stats)) = self.instance.sections.get_mut(&section("stats")) {
            let total = stats.get(name).and_then(serde_json::Value::as_u64).unwrap_or(0);
            stats.insert(name.to_owned(), serde_json::json!(total + n));
        }
    }

    /// Cuts every burst of transmit stream `k`'s current clock at sample `k_cut` and
    /// withdraws the bursts that start at or after it, as a stop does
    /// (MR-32).
    fn cut_segments(&mut self, k: usize, k_cut: i64) {
        let Some(shared) = self.tx[k].plan.clone() else { return };
        let mut plan = shared.plan();
        plan.segments.retain(|(_, _, stream, start), _| *stream != k || *start < k_cut);
        for ((_, _, stream, _), segment) in plan.segments.iter_mut() {
            if *stream == k {
                segment.end = Some(segment.end.map_or(k_cut, |end| end.min(k_cut)));
            }
        }
    }

    /// MR-20: a loss cuts the records as it cuts the signal. A burst record of the SampleClock `domain` that planned samples at or after sample `cut` (a Stop's tail, emitted
    /// at the Stop, so one of `at_risk`, kept or only counted) keeps those before it: its `samples`, `wraps` and `blocks` (each repetition is `ceil(len / block_len)` blocks, the last
    /// repetition's rest likewise) are recomputed, it ends by the loss (`Stop`), a record with nothing left is removed (its row, or its place in `record_bound`, with it), and
    /// `stats.tx_blocks` and `stats.tx_bursts` lose what was taken out.
    fn settle_records_to(&mut self, domain: ClockDomainId, cut: i64) {
        let chunk = u64::from(self.profile.block_len().max(1));
        let (mut removed_blocks, mut removed_bursts) = (0u64, 0u64);
        let mut risk = std::mem::take(&mut self.records.at_risk);
        risk.retain_mut(|entry| {
            let record = &mut entry.record;
            let kept = match record.target.ticks_in(domain) {
                Ok(target) if record.target.domain() == domain => u64::try_from(cut.saturating_sub(target)).unwrap_or(0),
                _ => u64::MAX,
            };
            if record.samples <= kept {
                return true;
            }
            let blocks = match record.waveform_len.filter(|len| *len > 0) {
                Some(len) => {
                    let len = u64::from(len);
                    kept / len * len.div_ceil(chunk) + (kept % len).div_ceil(chunk)
                }
                None => kept.div_ceil(chunk),
            };
            let blocks = blocks.min(record.blocks);
            removed_blocks += record.blocks - blocks;
            let rows = match self.instance.sections.get_mut(&section("bursts")) {
                Some(serde_json::Value::Array(rows)) => Some(rows),
                _ => None,
            };
            let at = entry.row.as_ref().and_then(|old| rows.as_ref().and_then(|rows| rows.iter().rposition(|row| row == old)));
            if kept == 0 {
                removed_bursts += 1;
                self.records.budgets.get_mut("bursts").expect("the bursts list").release(&entry.slot);
                if let (Some(rows), Some(at)) = (rows, at) {
                    rows.remove(at);
                }
                return false;
            }
            record.samples = kept;
            record.blocks = blocks;
            record.wraps = record.waveform_len.filter(|len| *len > 0).map_or(record.wraps, |len| kept / u64::from(len));
            record.end = BurstEnd::Stop;
            let row = serde_json::to_value(&*record).expect("burst record");
            if let (Some(rows), Some(at)) = (rows, at) {
                rows[at] = row.clone();
                entry.row = Some(row);
            }
            true
        });
        // A loss is terminal: what it cut ends at its cut and can be cut no more.
        risk.retain(|entry| end_in(&entry.record, domain).is_none());
        self.records.at_risk = risk;
        if removed_blocks > 0 || removed_bursts > 0 {
            if let Some(serde_json::Value::Object(stats)) = self.instance.sections.get_mut(&section("stats")) {
                for (name, removed) in [("tx_blocks", removed_blocks), ("tx_bursts", removed_bursts)] {
                    if let Some(total) = stats.get(name).and_then(serde_json::Value::as_u64) {
                        stats.insert(name.to_owned(), serde_json::json!(total.saturating_sub(removed)));
                    }
                }
            }
            self.refresh_bound();
        }
    }

    /// Ends the open burst's radiation at transmit stream `k`'s sample `stop` (MR-32).
    fn end_open_segment(&mut self, k: usize, stop: i64) {
        let Some(shared) = self.tx[k].plan.clone() else { return };
        let Some(open) = self.tx[k].book.open.as_ref() else { return };
        if let Some(clock) = self.tx_now(k) {
            let key = (clock.origin, clock.by, k, open.booking.start);
            if let Some(segment) = shared.plan().segments.get_mut(&key) {
                segment.end = Some(segment.end.map_or(stop, |end| end.min(stop)));
            }
        }
    }

    /// Transmits every sample of stream `k` before `cut`: the open burst up to it, and every
    /// held burst that starts before it, opened in turn (MR-25, MR-32).
    fn transmit_until_cut(&mut self, k: usize, now: i64, cut: i64) -> Result<(), ModuleError> {
        loop {
            if self.tx[k].book.open.is_some() {
                self.emit_tx_until(k, now, Some(cut))?;
            }
            if self.tx[k].book.open.is_some() {
                break;
            }
            let Some(start) = self.tx[k].book.list.held.keys().next().copied().filter(|start| *start < cut) else { break };
            let held = self.tx[k].book.list.held.remove(&start).expect("the first held burst");
            self.open_held(k, held)?;
        }
        Ok(())
    }

    /// Opens a held burst for transmission and sets the values it takes at its start (RM-21,
    /// MR-33). Called in instant order, which [`channel::Timeline::at`] relies on.
    fn open_held(&mut self, k: usize, held: HeldBurst) -> Result<(), ModuleError> {
        // RM-44: nothing is out yet: a `Stop` or a switch at this instant still takes the whole burst back.
        let id = held.id;
        let opening = self.tx_now(k).and_then(|clock| {
            let (origin, ratio) = (clock.origin, clock.handle.root_ticks_per_tick());
            Some((id, time::v_of(origin, ratio, held.start)?, time::v_after(origin, ratio, held.start)?))
        });
        let at = self.tx_now(k).map(|clock| RootInstant::of_sample(clock.origin, clock.handle.root_ticks_per_tick(), held.start));
        if let (Some(at), Some(plan)) = (at, self.tx[k].plan.clone()) {
            let mut plan = plan.plan();
            // MR-34, UR-26: the USRP tunes untimed at a burst of another value generation, whatever value changed.
            let retuned = held.generation != self.tx[k].configured;
            self.tx[k].configured = held.generation;
            let tune = self.channel.as_ref().filter(|_| retuned).map(|mode| (mode.seed, at.num.div_euclid(at.den) as i64));
            for value in &held.values {
                let model = &mut plan.channel_models[value.channel];
                model.frequency_hz.set_at(at, value.frequency_hz);
                model.gain_db.set_at(at, value.gain_db);
                if let Some((seed, tick)) = tune.filter(|_| model.phase_behavior != "deterministic") {
                    model.phase.set_at(at, tuned_phase(seed, self.selector_id(), "tx", value.channel, tick));
                }
            }
        }
        let next = held.start;
        // MR-42: a switch at the open repeat's next sample ends it there (UHD's `join_open` ends the booking too but keeps the device burst; the Mock closes it, MR-15).
        if let Some(open) = self.tx[k].book.open.as_ref() {
            debug_assert_eq!(open.next, next, "only a switch at the open booking's next sample meets it here");
            if let Some(record) = self.tx[k].tracker.as_mut().and_then(BurstTracker::stop) {
                self.record_burst(k, record);
            }
            self.tx[k].device.close();
            self.tx[k].book.end_open(DeviceEnd::Keep);
        }
        self.tx[k].book.take(held, next);
        self.tx[k].opening = opening;
        Ok(())
    }

    fn action_name(action: &Action) -> &'static str {
        match action {
            Action::TxBurst { .. } => "tx_burst",
            Action::SetTimer { .. } => "set_timer",
            Action::UpdateParameter { .. } => "update_parameter",
            Action::Command { .. } => "command",
            Action::Emit { .. } => "emit",
            Action::Stop { .. } => "stop",
            Action::Abort { .. } => "abort",
        }
    }

    fn emit_late_burst(
        &self,
        k: usize,
        late_by: Duration,
        target: TimePoint,
        now_tx: TimePoint,
        outcome: ezsdr_radio::payloads::TimeErrorOutcome,
        starts_at: Option<TimePoint>,
    ) -> Result<(), ModuleError> {
        let late_by_ns = time::to_ns(self.clocks.as_ref().expect("prepared clocks"), late_by).ok();
        let payload = serde_json::to_value(ezsdr_radio::payloads::TimeErrorPayload { cause: ezsdr_radio::payloads::TimeErrorCause::Late, outcome, late_by_ns, target, resumes_at: None, starts_at })
            .expect("time error payload");
        self.emit_event(&self.tx[k].path, ezsdr_radio::kinds::TIME_ERROR, Severity::Error, payload, now_tx)
    }

    /// MR-34: the first segment of receive stream `k`'s line after the one it last tuned, by
    /// origin and arrival order.
    fn tune_next(&self, k: usize) -> Option<(i64, Option<u64>)> {
        let line = self.lines.line(stream_key(Direction::Rx, k))?;
        let tuned = self.rx[k].tuned;
        line.plan.iter().map(|segment| (segment.origin, segment.by)).find(|key| tuned.is_none_or(|tuned| *key > tuned))
    }

    /// MR-34: receive stream `k`'s segment `key` begins at `tick` with an untimed tune of every
    /// channel it carries. The stream's first segment has no arrival order and takes none of
    /// these: its phases are drawn at `prepare`.
    fn tune(&mut self, k: usize, key: (i64, Option<u64>), tick: i64) {
        self.rx[k].tuned = Some(key);
        // Nobody reads its samples (MR-39), nor prunes the models a tune would write.
        if !self.rx[k].linked() {
            return;
        }
        let Some(line) = self.lines.line(stream_key(Direction::Rx, k)) else { return };
        let Some(index) = line.plan.iter().position(|segment| (segment.origin, segment.by) == key) else { return };
        let segment = line.plan[index];
        if segment.by.is_none() {
            return;
        }
        let channels: Vec<u32> = segment.config.channels.iter().collect();
        // MR-33: the snapshot's frequency and gain are the channel's from this origin on.
        if let (Some(snapshot), Some(mode)) = (segment.by.and_then(|seq| self.rx[k].snapshots.get(&seq)), self.channel.as_mut()) {
            for number in &channels {
                if let Some(model) = mode.rx_channels.get_mut(*number as usize) {
                    model.frequency_hz.set(tick, num_config(snapshot, &ezsdr_radio::keys::channel("rx", *number, "frequency_hz")));
                    model.gain_db.set(tick, num_config(snapshot, &ezsdr_radio::keys::channel("rx", *number, "gain_db")));
                }
            }
        }
        self.untimed_tune(&channels, tick);
    }

    /// MR-34: each named receive channel takes the LO phase of its own stream at `tick`, so no other restart changes it;
    /// a `deterministic` channel keeps its zero phase.
    fn untimed_tune(&mut self, channels: &[u32], tick: i64) {
        let device = self.selector_id().to_string();
        for &number in channels {
            if let Some(mode) = self.channel.as_mut() {
                if let Some(model) = mode.rx_channels.get_mut(number as usize) {
                    if model.phase_behavior != "deterministic" {
                        model.phase.set(tick, tuned_phase(mode.seed, &device, "rx", number as usize, tick));
                    }
                }
            }
        }
    }

    /// MR-27: records the logical channel order of a layout SampleClock segment.
    fn layout_phase_basis(&self, direction: Direction, channels: &[u32]) -> (String, bool) {
        if self.channel.is_none() {
            return ("unmodelled".to_owned(), false);
        }
        let mut fixed = true;
        for number in channels {
            let behavior = match direction {
                Direction::Rx => {
                    let Some(model) = self.channel.as_ref().and_then(|mode| mode.rx_channels.get(*number as usize)) else {
                        return ("unmodelled".to_owned(), false);
                    };
                    model.phase_behavior.clone()
                }
                Direction::Tx => {
                    let Some(shared) = self.tx.iter().find_map(|stream| stream.plan.clone()) else {
                        return ("unmodelled".to_owned(), false);
                    };
                    let plan = shared.plan();
                    let Some(model) = plan.channel_models.get(*number as usize) else {
                        return ("unmodelled".to_owned(), false);
                    };
                    model.phase_behavior.clone()
                }
            };
            if behavior != "deterministic" {
                fixed = false;
            }
        }
        if fixed { ("deterministic".to_owned(), true) } else { ("none".to_owned(), false) }
    }

    /// MR-27, MR-33: the frequency, gain and antenna the receive segment begun by `sequence` starts with, per channel:
    /// its `start_rx`'s snapshot, or the Run's configuration for the stream's first segment.
    fn rx_values(&self, k: usize, sequence: Option<u64>, channels: timeline::Channels) -> serde_json::Value {
        let snapshot = sequence.and_then(|seq| self.rx[k].snapshots.get(&seq).map(|snapshot| &**snapshot)).unwrap_or(&self.config);
        let mut values = serde_json::Map::new();
        for number in channels.iter() {
            let mut channel = serde_json::Map::new();
            for leaf in ["frequency_hz", "gain_db", "antenna"] {
                let key = ezsdr_kernel::spec::Key::parse(&ezsdr_radio::keys::channel("rx", number, leaf)).expect("a declared radio key");
                channel.insert(leaf.to_owned(), snapshot.get(&key).map_or(serde_json::Value::Null, |value| serde_json::to_value(value).expect("a value is JSON")));
            }
            values.insert(format!("c{number}"), serde_json::Value::Object(channel));
        }
        serde_json::Value::Object(values)
    }

    /// MR-27: the row of a layout segment states where it ended. `row` is where the row was kept (`push_segment_row`), none for a segment whose row RM-42 left out; the row found there
    /// is checked to be the segment's own.
    fn end_layout_segment(&mut self, direction: Direction, k: usize, origin: i64, sequence: Option<u64>, at: i64, row: Option<usize>) {
        let Some(row) = row else { return };
        let ended_at = serde_json::to_value(TimePoint::new(self.root.expect("prepared root"), at)).expect("segment end time");
        if let Some(serde_json::Value::Array(rows)) = self.instance.sections.get_mut(&section("segments")) {
            if let Some(row) = rows.get_mut(row).filter(|row| {
                row["direction"] == if direction == Direction::Rx { "rx" } else { "tx" }
                    && row["stream"].as_u64() == Some(k as u64)
                    && row["sequence"] == serde_json::to_value(sequence).expect("optional sequence")
                    && row["origin"]["ticks"].as_i64() == Some(origin)
            }) {
                row["ended_at"] = ended_at;
            }
        }
    }

    /// MR-27: the logical channel order and D13 phase basis of a layout segment's row.
    fn layout_row(&self, direction: Direction, k: usize, origin: i64, sequence: Option<u64>, channels: timeline::Channels) -> serde_json::Value {
        let values = (direction == Direction::Rx).then(|| self.rx_values(k, sequence, channels));
        let channel_numbers: Vec<u32> = channels.iter().collect();
        let phase_behavior: Vec<&str> = channel_numbers.iter().map(|number| self.profile.channel_model_terms(direction, *number as usize).0).collect();
        let (basis, valid) = self.layout_phase_basis(direction, &channel_numbers);
        let mut row = serde_json::json!({
            "direction": if direction == Direction::Rx { "rx" } else { "tx" },
            "stream": k,
            "sequence": sequence,
            "origin": TimePoint::new(self.root.expect("prepared root"), origin),
            "channels": channel_numbers,
            "phase_behavior": phase_behavior,
            "coherence": [{ "at": TimePoint::new(self.root.expect("prepared root"), origin), "basis": basis, "valid": valid }],
            "ended_at": serde_json::Value::Null,
        });
        if let Some(values) = values {
            row["values"] = values;
        }
        row
    }

    /// MR-27, RM-43: pushes a layout segment's row and returns where it was kept (RM-42).
    fn push_segment_row(&mut self, direction: Direction, k: usize, row: serde_json::Value) -> Option<usize> {
        let index = match self.instance.sections.get(&section("segments")) {
            Some(serde_json::Value::Array(rows)) => rows.len(),
            _ => 0,
        };
        let slot = self.push_row("segments", RowKey::stream(Some(if direction == Direction::Rx { "rx" } else { "tx" }), k), row);
        slot.is_kept().then_some(index)
    }

    fn record_cancelled_burst(&mut self, id: ActionId, reason: &str, now: i64, cancel_reason: ezsdr_radio::CancelReason) -> Result<(), ModuleError> {
        if ezsdr_radio::cancellation_reports(cancel_reason) {
            self.refuse_burst(id, reason, now)
        } else {
            self.record_rejected_action("tx_burst", reason, now);
            Ok(())
        }
    }

    /// Reads the stream's list in receipt order: a booking is held by its start, a halt cancels what was read before it, with `reason`.
    fn read_tx(&mut self, k: usize, now: i64, reason: &str) -> Result<(), ModuleError> {
        while let Some(read) = self.tx[k].book.read() {
            match read {
                Read::Booking(held) => {
                    self.tx[k].book.list.held.insert(held.start, held);
                }
                Read::Halt { reason: cancel_reason, cancelled, .. } => {
                    let orders: Vec<u64> = cancelled.values().map(|held| held.order).collect();
                    self.free_uploads(k, &orders, now);
                    for held in cancelled.into_values() {
                        self.record_cancelled_burst(held.id, reason, now, cancel_reason)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// RM-16, MR-25: ends transmit stream `k`'s bookings at `now`. On a Stop (a handover) the burst records emitted meanwhile are the ones a later loss can cut (`at_risk`,
    /// released as device time passes them, `prune_at_risk`); a loss's own Stop holds nothing, as it is terminal.
    fn stop_tx(&mut self, k: usize, now: i64, reason: &str, cancel_reason: ezsdr_radio::CancelReason) -> Result<(), ModuleError> {
        let result = self.stop_tx_records(k, now, reason, cancel_reason);
        self.records.collecting = false;
        result
    }

    /// The records of `domain` that end at or before sample `now_k` can no longer be cut: a cut is never before device time.
    fn prune_at_risk(&mut self, domain: ClockDomainId, now_k: i64) {
        self.records.at_risk.retain(|entry| end_in(&entry.record, domain).is_none_or(|end| end > now_k));
    }

    fn stop_tx_records(&mut self, k: usize, now: i64, reason: &str, cancel_reason: ezsdr_radio::CancelReason) -> Result<(), ModuleError> {
        self.tx[k].book.list.halt(cancel_reason);
        if let Some(clock) = self.tx_now(k) {
            let (ratio, origin, domain) = (clock.handle.root_ticks_per_tick(), clock.origin, clock.domain);
            let replay = self.profile.replay_terms().is_some();
            let window = self.stream_window(k)?;
            let at_or_after = |t: i64| time::k_at_or_after(origin, ratio, t).unwrap_or(i64::MAX);
            let instant = |k: i64| time::v_of(origin, ratio, k).unwrap_or(i64::MAX);
            // MR-25's payload cut and MR-17's later-booking margin stay separate.
            let handover = matches!(cancel_reason, ezsdr_radio::CancelReason::Stop | ezsdr_radio::CancelReason::ProviderStop);
            self.records.collecting = handover;
            // RM-16, RM-40: a Replay stream's Stop has no host `+5` front: a Stop that radiates cuts the payload at the exclusive `max(s, at) + W` and bounds the next booking there;
            // one that cancelled only unissued bookings (`radiates` false) leaves no region and no busy end.
            let issued_at = if replay && handover { self.replay_issued_at(k, now)? } else { None };
            let radiates = issued_at.is_some();
            // `max(s, at) + W` is computed once (`replay::stop_reach`): it bounds the stream, cuts the payload and is never moved earlier by a later Stop; a Stop that was admitted fits, and a
            // loss at the clock's edge saturates.
            let reach = ezsdr_radio::replay::stop_reach(now, issued_at, window, |t| time::k_at_or_after(origin, ratio, t), |k| time::v_of(origin, ratio, k))
                .unwrap_or(ezsdr_radio::replay::StopReach { end: i64::MAX, cut: i64::MAX, busy_until: i64::MAX });
            let (end, cut) = (reach.end, reach.cut);
            let decision = replay.then(|| ezsdr_radio::replay::stop_term(self.tx[k].replay_stop, domain, radiates, handover, now, reach, time::k_at_or_after(origin, ratio, now)));
            let (bound, region) = if let Some(decision) = decision {
                (decision.bound, decision.region)
            } else {
                (stop_bound(now, window, at_or_after, instant), time::k_at_or_after(origin, ratio, now).map(|at_stop| (at_stop, stop_sample(now, window, at_or_after))))
            };
            let mut planned = None;
            if let Some((at_stop, _)) = region {
                planned = Some(if handover {
                    let payload = if replay { radiates.then_some(cut) } else { self.tx_handed_end(k, now, self.next_order)? };
                    // RM-40: a Stop that radiated holds the stream until `max(s, at) + W`, unrounded; the same bound cuts the payload, rounded up to the sample.
                    // A plain assignment: a radiating Stop's end is after the earlier one's, as a booking after a Stop starts no earlier than its bound. A Replay stream's cut is held
                    // once, in `replay_stop`; `stop_cut` is the host path's.
                    if let Some(stop) = decision.and_then(|decision| decision.stop) {
                        self.tx[k].replay_stop = Some(stop);
                    }
                    let held = if replay { self.tx[k].replay_stop.map(|stop| TxFront { domain: stop.domain, sample: stop.cut }) } else { self.tx[k].stop_cut };
                    let previous = held.filter(|front| front.domain == domain).map(|front| front.sample);
                    (end, timeline::later_bound(at_stop, merge_front(payload, previous)))
                } else {
                    (now, at_stop)
                });
            }
            // RM-37, MR-42: a switch is applied iff its boundary is below the payload cut, the first sample the Mock does not emit.
            self.tx[k].book.stop_played((bound, region), planned.map_or(i64::MAX, |(_, cut)| cut));
            if let Some((until, cut)) = planned {
                // The cut is known, so the record does not hold a sent switch back for device time (RM-37); a later loss cuts the burst records (MR-20, `settle_records_to`).
                self.tx[k].book.record.settle_unresolved();
                self.settle_switches(k);
                self.transmit_until_cut(k, until, cut)?;
                self.cut_segments(k, cut);
                if !handover {
                    self.settle_records_to(domain, cut);
                }
                if handover && !replay {
                    self.tx[k].stop_cut = Some(TxFront { domain, sample: cut });
                }
            }
        }
        if let Some(record) = self.tx[k].tracker.as_mut().and_then(BurstTracker::stop) {
            self.record_burst(k, record);
        }
        self.tx[k].device.close();
        // The halt pushed above cancels the held bookings and an open one that has emitted no block (#85, the book's one rule).
        self.read_tx(k, now, reason)?;
        self.tx[k].book.end_open(DeviceEnd::Keep);
        Ok(())
    }

    /// MR-25's `stop` at `now`, its cancellations recorded with `reason`; a loss runs its
    /// `abort` body at the loss's instant with `DEVICE_LOST` (MR-20), as an item received
    /// with the faults (RM-25). Every stream of the instance is stopped.
    fn stop_at(&mut self, mode: StopMode, now: i64, reason: &str, seq: u64, cancel_reason: ezsdr_radio::CancelReason) -> Result<(), ModuleError> {
        for k in 0..self.tx.len() {
            self.stop_tx(k, now, reason, cancel_reason)?;
        }
        self.record_pending_faults();
        if let Some(handle) = self.wakeup.take() {
            if let Some(time) = &self.time {
                time.cancel(handle);
            }
        }
        // RM-16: under `abort` the receive cut is the first sample not yet delivered; a loss
        // cuts at its instant, having delivered the block in progress (MR-20).
        let abort = mode == StopMode::Abort && cancel_reason != ezsdr_radio::CancelReason::Loss;
        // A segment the Mock never began (queued behind a settled one) is cut at sample 0, as uhd-control's `Streams::book` does (RM-43): `rx_runs` is that predicate.
        let mut delivered: Vec<Option<i64>> = Vec::with_capacity(self.rx.len());
        for k in 0..self.rx.len() {
            delivered.push(if !abort {
                None
            } else if self.rx_runs(k, now, seq)? {
                self.rx[k].running.as_ref().map(|rx| rx.undelivered).or(Some(0))
            } else {
                Some(0)
            });
        }
        for (k, delivered) in delivered.into_iter().enumerate() {
            self.book_rx(k, Item { e: now, seq, ready: now, delivered, refused: false, kind: Kind::End { abort } })?;
        }
        for k in 0..self.tx.len() {
            if self.lines.line(Self::tx_key(k)).is_none() {
                continue;
            }
            self.book_tx(k, Item { e: now, seq, ready: now, delivered: None, refused: false, kind: Kind::End { abort } })?;
            self.end_tx_clock(k)?;
        }
        // An orderly stop delivers the block in progress up to its cut; a loss has (MR-20).
        // MR-44: a stage that fails here is remembered and returned at the end, after the Stop is carried out (the other streams, the release and the drain round).
        // A stage that panics here is held too: the Stop is finished and the panic is raised again at the end (the Kernel classifies it).
        let mut failed = None;
        let mut panicked: Option<Box<dyn std::any::Any + Send>> = None;
        if mode == StopMode::Orderly {
            for k in 0..self.rx.len() {
                let was_failed = self.user_code_failed;
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.emit_rx_until(k, now))) {
                    Ok(Err(error)) => {
                        failed.get_or_insert(error);
                    }
                    Ok(Ok(_)) => {}
                    // Only a panic of a stage this call ran is held (it set the latch); the Mock's own goes up at once.
                    Err(payload) if was_failed || !self.user_code_failed => std::panic::resume_unwind(payload),
                    Err(payload) => {
                        panicked.get_or_insert(payload);
                    }
                }
            }
        }
        // A held panic is raised before any error of the rest of the Stop is returned.
        let raise_held = |panicked: Option<Box<dyn std::any::Any + Send>>| {
            if let Some(payload) = panicked {
                std::panic::resume_unwind(payload);
            }
        };
        self.losing = cancel_reason == ezsdr_radio::CancelReason::Loss;
        for k in 0..self.rx.len() {
            if let Err(error) = self.rx_finish(k, now) {
                raise_held(panicked);
                return Err(error);
            }
        }
        self.losing = false;
        // MR-46: what a receive Replay's readouts still owe is reported at an orderly end, and its clocks end whatever the end was.
        if self.profile.rx_replay().is_some() {
            if let Err(error) = self.rx_replay_end(mode == StopMode::Orderly) {
                raise_held(panicked);
                return Err(error);
            }
        }
        // CH-12: a stopped or lost device reads nothing more, whatever the other devices still hold of its signal.
        if let Some(channel) = self.channel.as_ref() {
            channel.medium.release(&channel.fragment, ezsdr_sim::channel::Floor::Never);
        }
        if mode == StopMode::Abort {
            self.started = false;
        } else if let (Some(time), Some(root)) = (self.time.clone(), self.root) {
            // MA-7: one drain round at the stop instant hands the last block to the Executors
            // and Sinks that read it.
            match time.schedule(TimePoint::new(root, now), Box::new(|_| {})) {
                Ok(wakeup) => self.wakeup = Some(wakeup),
                Err(error) => {
                    raise_held(panicked);
                    return Err(self.reject(format!("MR-25: {error}")));
                }
            }
        }
        raise_held(panicked);
        failed.map_or(Ok(()), Err)
    }

    /// The cut of the receive segment stream `k` is delivering, as a sample index of it:
    /// the plan's, or 0 when the plan has dropped the segment, cut with no sample (RM-16,
    /// RM-25).
    fn rx_cut(&self, k: usize) -> Option<i64> {
        let (rx, line) = (self.rx[k].running.as_ref()?, self.lines.line(Self::rx_key(k))?);
        // A settled segment has delivered every sample below its cut, and the line may have handed it back (RM-25): it is asked no more.
        if rx.ended {
            return Some(0);
        }
        line.segment(rx.origin, rx.config()).filter(|segment| segment.by == rx.by).map_or(Some(0), |segment| segment.cut)
    }

    /// RM-25: receive stream `k`'s segment's SampleClock, registered at the first block
    /// published.
    fn rx_register(&mut self, k: usize) -> Result<ClockDomainId, ModuleError> {
        let clocks = self.clocks.clone().expect("prepared clocks");
        let rx = self.rx[k].running.as_mut().expect("a receive stream");
        if let Some(domain) = rx.domain {
            return Ok(domain);
        }
        let domain = clocks.register_sample_clock(&rx.handle, rx.origin).map_err(|error| ModuleError::rejected(format!("MR-12: {error}")))?;
        rx.domain = Some(domain);
        Ok(domain)
    }

    /// RM-42: a cut that ends stream `k`'s running segment counts `rx_stops_applied` once, as a successful device stop does on the UHD Module: a Stop Action's cut and the Provider's own
    /// stop's, not a device loss's (nothing is stopped then).
    fn count_rx_stop(&mut self) {
        if !self.losing {
            self.add_stat("rx_stops_applied", 1);
        }
    }

    /// RM-16, RM-25: once the items in effect by `t` cut receive stream `k`'s segment, its
    /// SampleClock, if it has published a block (accepted or refused), ends at the cut's
    /// instant; a segment cut at its origin has none unless a refused first block registered
    /// it, which then ends at the origin, and another segment may begin there in its place.
    fn rx_settle(&mut self, k: usize, t: i64) -> Result<(), ModuleError> {
        let Some((origin, config, by, ended, row)) = self.rx[k].running.as_ref().map(|rx| (rx.origin, rx.config(), rx.by, rx.ended, rx.row)) else { return Ok(()) };
        // A settled cut is settled once: the line may have handed the segment back since (#145), and `made` would then find none.
        if ended {
            return Ok(());
        }
        let Some(line) = self.lines.line(Self::rx_key(k)) else { return Ok(()) };
        match line.made(origin, config, t, u64::MAX).map_err(rm25)?.filter(|s| s.by == by) {
            None => {
                self.count_rx_stop();
                debug_assert!(row.is_none(), "a receive segment whose plan kept a row is never cut at sample 0");
                // RM-25: a segment cut at or before its origin ends at its origin, whatever instant `t` the cut is settled at: it has no clock, except one whose refused first block registered it (MR-19), which ends there too.
                let registered = self.rx[k].running.as_ref().and_then(|rx| rx.domain);
                if let Some(domain) = registered {
                    self.clocks
                        .as_ref()
                        .expect("prepared clocks")
                        .end(domain, TimePoint::new(self.root.expect("prepared root"), origin))
                        .map_err(|error| ModuleError::rejected(format!("MR-12: {error}")))?;
                }
                self.rx[k].running = None;
                self.rx[k].from = origin;
            }
            Some(Segment { cut: Some(cut), .. }) if self.profile.rx_replay().is_some() => self.rx_replay_settle(k, cut)?,
            Some(Segment { cut: Some(cut), .. }) => {
                self.count_rx_stop();
                self.rx_tail(k, cut)?;
                let at = time::v_of(origin, config.ratio, cut).ok_or_else(|| self.reject("MR-12: receive cut overflow"))?;
                if let Some(domain) = self.rx[k].running.as_ref().and_then(|rx| rx.domain) {
                    self.clocks
                        .as_ref()
                        .expect("prepared clocks")
                        .end(domain, TimePoint::new(self.root.expect("prepared root"), at))
                        .map_err(|error| ModuleError::rejected(format!("MR-12: {error}")))?;
                }
                let pending_row = self.rx[k].running.as_mut().and_then(|rx| rx.pending_row.take());
                if let Some(mut row) = pending_row {
                    row["ended_at"] = serde_json::to_value(TimePoint::new(self.root.expect("prepared root"), at)).expect("segment end time");
                    let kept = self.push_segment_row(Direction::Rx, k, row);
                    if let Some(rx) = self.rx[k].running.as_mut() {
                        rx.row = kept;
                    }
                } else {
                    self.end_layout_segment(Direction::Rx, k, origin, by, at, row);
                }
                if let Some(rx) = self.rx[k].running.as_mut() {
                    rx.ended = true;
                }
            }
            Some(_) => {}
        }
        Ok(())
    }

    /// RM-17, MR-37: the fault reports no block carried, up to the cut `cut` (a sample index): one `RX_OVERFLOW` at their first lost sample, `lost` the device loss up to the cut (a discard excluded, RM-38), in the segment's SampleClock once registered, else in the primary root (RM-11).
    fn rx_tail(&mut self, k: usize, cut: i64) -> Result<(), ModuleError> {
        let Some(rx) = self.rx[k].running.as_mut() else { return Ok(()) };
        let Some(PendingReport { report, gaps }) = rx.report.take() else { return Ok(()) };
        let (domain, origin, ratio) = (rx.domain, rx.origin, rx.ratio);
        let Some(payload) = (ezsdr_radio::rx_link::LossReport { lost: ezsdr_radio::rx_link::lost_before(&gaps, cut), ..report }).payload() else { return Ok(()) };
        let at = match domain {
            Some(domain) => TimePoint::new(domain, report.first),
            None => TimePoint::new(self.root.expect("prepared root"), time::v_of(origin, ratio, report.first).ok_or_else(|| self.reject("MR-12: receive cut overflow"))?),
        };
        self.emit_overflow(k, payload, at)
    }

    /// The receive segment stream `k` is delivering ends, its cut made by `t` (RM-16).
    fn rx_finish(&mut self, k: usize, t: i64) -> Result<(), ModuleError> {
        self.rx_settle(k, t)?;
        // MR-46: a receive Replay's settled segment is its readout's already (moved out of `running`); a host's, or a lost device's, is dropped here.
        if self.rx[k].running.as_ref().is_some_and(|rx| rx.ended) {
            self.rx[k].running = None;
        }
        Ok(())
    }

    /// MR-35: the exact-zero samples a receive start at `ratio` root ticks a sample begins with. The decimation is read back from the ratio
    /// (`ratio = root rate · D / master clock`), never from the root's own ratio to the sample clock.
    fn rx_head(&self, ratio: Rational) -> Result<i64, ModuleError> {
        let root_rate = self.clocks.as_ref().expect("prepared clocks").nominal_rate(self.root.expect("prepared root")).map_err(|error| self.reject(format!("MR-35: {error}")))?;
        let decimation = u128::from(ratio.num()) * u128::from(x3xx::MASTER_CLOCK_HZ) / (u128::from(ratio.den()) * u128::from(root_rate.num()));
        Ok(self.profile.rx_head_samples(decimation as u64))
    }

    /// The next receive segment of stream `k`'s plan, after the last one begun (RM-25).
    fn rx_next_segment(&self, k: usize) -> Option<Segment> {
        if !self.rx[k].linked() {
            return None;
        }
        let line = self.lines.line(Self::rx_key(k))?;
        line.plan.iter().find(|segment| segment.origin >= self.rx[k].from).copied()
    }

    /// RM-25: a receive segment of stream `k` begins at its origin, with the configuration
    /// the plan gives it.
    fn rx_begin(&mut self, k: usize, segment: Segment, handle: Option<SampleClockHandle>) -> Result<(), ModuleError> {
        self.rx_finish(k, segment.origin)?;
        self.rx[k].running = None;
        let handle = match handle {
            Some(handle) => handle,
            None => {
                let stream = self.rx[k].node.clone();
                self.clocks
                    .as_ref()
                    .expect("prepared clocks")
                    .declare_sample_clock(stream, self.root.expect("prepared root"), segment.config.ratio)
                    .map_err(|error| ModuleError::rejected(format!("MR-18: {error}")))?
            }
        };
        let channels = segment.config.channels;
        let head = self.rx_head(segment.config.ratio)?;
        let pending_row = self.layout_row(Direction::Rx, k, segment.origin, segment.by, channels);
        let frequency_hz: Option<Vec<f64>> = channels.iter().map(|number| pending_row["values"][format!("c{number}")]["frequency_hz"].as_f64()).collect();
        let handle = match frequency_hz {
            Some(frequency_hz) => ezsdr_radio::annotate_rx_clock(handle, &frequency_hz),
            None => handle,
        };
        self.rx[k].running = Some(Rx {
            handle,
            domain: None,
            origin: segment.origin,
            ratio: segment.config.ratio,
            channels,
            by: segment.by,
            next: 0,
            undelivered: 0,
            head,
            head_until: head,
            planned: None,
            flags: BlockFlags::NONE,
            lost: None,
            report: None,
            discards: ezsdr_radio::rx_link::Discards::default(),
            ended: false,
            begin: Some(ezsdr_sim::stage::Why::Start),
            pending_row: Some(pending_row),
            row: None,
            limit: segment.by.and_then(|by| self.rx[k].limits.get(&by).copied()).or(segment.bound).or(segment.cut).unwrap_or(0),
            code: vec![Vec::new(); channels.count() as usize],
            cuts: Vec::new(),
            recorded_to: None,
        });
        self.rx[k].begun = true;
        let asked = segment.by.and_then(|by| self.rx[k].asked.get(&by).copied());
        // RM-25: a device lost at the origin, a fault that follows at this tick, leaves the segment unbegun.
        let lost = self.faults.iter().any(|fault| fault.fires() && fault.entry.fault == FaultKind::DeviceLost && fault.tick == segment.origin);
        if let Some(asked) = timeline::late_start(asked, segment.origin, segment.config.ratio).filter(|_| !lost) {
            let root = self.root.expect("prepared root");
            let origin = TimePoint::new(root, segment.origin);
            let payload = serde_json::to_value(ezsdr_radio::payloads::LateCommandPayload { requested: TimePoint::new(root, asked), applied: Some(origin) }).expect("a payload");
            let path = self.rx[k].path.clone();
            self.emit_event(&path, ezsdr_radio::kinds::LATE_COMMAND, Severity::Warning, payload, origin)?;
        }
        self.rx[k].pool = Some(HostPool::new(self.profile.block_len() as usize * 2 * channels.count() as usize * 8));
        self.rx[k].pool16 = Some(HostPool::new(self.profile.block_len() as usize * 2 * channels.count() as usize * channels::RxView::Sc16.bytes_per_sample() as usize));
        self.rx[k].from = segment.origin.saturating_add(1);
        Ok(())
    }

    /// Books a receive command or fault on receive stream `k`'s timeline (RM-25); returns
    /// its effective instant, or the item's own when the stream has no line yet (a change
    /// before `start`).
    fn book_rx(&mut self, k: usize, item: Item) -> Result<i64, ModuleError> {
        if self.lines.line(Self::rx_key(k)).is_none() {
            return Ok(item.e);
        }
        self.lines.book(Self::rx_key(k), item).map_err(rm25)
    }

    /// Books a transmit command on transmit stream `k`'s timeline (RM-25); nothing when the
    /// stream has no line (no transmit clock).
    fn book_tx(&mut self, k: usize, item: Item) -> Result<(), ModuleError> {
        if self.lines.line(Self::tx_key(k)).is_none() {
            return Ok(());
        }
        self.lines.book(Self::tx_key(k), item).map_err(rm25)?;
        Ok(())
    }

    /// Transmit stream `k`'s clock (MR-18).
    fn tx_now(&self, k: usize) -> Option<&TxClock> {
        self.tx[k].registered.as_ref()
    }

    /// The cut of transmit stream `k`'s clock, from the plan (RM-25).
    fn tx_cut(&self, k: usize) -> Option<i64> {
        self.tx_now(k)?;
        self.lines.line(Self::tx_key(k))?.plan.first()?.cut
    }

    /// RM-16: the in-flight window of a transmit stream, in root ticks.
    fn tx_window(&self) -> Result<i64, ModuleError> {
        time::ns_to_v(self.clocks.as_ref().expect("prepared clocks"), self.root.expect("prepared root"), self.profile.timing().tx_in_flight_ns)
            .map_err(|error| ModuleError::rejected(format!("MR-25: {error}")))
    }

    /// RM-16, RM-40: the Stop window of transmit stream `k` in root ticks: the in-flight window, and on a Replay radio `W = T + N / rate` at the stream's rate.
    fn stream_window(&self, k: usize) -> Result<i64, ModuleError> {
        match (self.tx_now(k), self.profile.replay_terms()) {
            (Some(clock), Some(_)) => self.replay_window(clock.handle.root_ticks_per_tick()),
            _ => self.tx_window(),
        }
    }

    /// RM-40: the issue lead of a Replay radio in root ticks: a held repeat is handed to the device that long before its start.
    fn issue_lead_ticks(&self) -> Result<i64, ModuleError> {
        let terms = self.profile.replay_terms().expect("a Replay radio");
        time::ns_to_v(self.clocks.as_ref().expect("prepared clocks"), self.root.expect("prepared root"), terms.tx_issue_lead_ns).map_err(|error| ModuleError::rejected(format!("MR-25: {error}")))
    }

    /// RM-16, RM-40: the starts of stream `k`'s held repeats a `Stop` at `now` cancels: those not yet issued, a repeat being handed to the device `issue lead` before its start.
    fn replay_unissued(&self, k: usize, now: i64) -> Result<Vec<i64>, ModuleError> {
        let Some(clock) = self.tx_now(k) else { return Ok(Vec::new()) };
        let (ratio, origin, lead) = (clock.handle.root_ticks_per_tick(), clock.origin, self.issue_lead_ticks()?);
        Ok(self.tx[k].book.list.held.keys().copied().filter(|start| ezsdr_radio::replay::unissued(time::v_of(origin, ratio, *start).unwrap_or(i64::MAX), lead, now)).collect())
    }

    /// RM-16, RM-40: the start (root tick, the latest) of the repeat stream `k` has issued at `now`, `None` when it has issued none: an open booking is playing (its start is not after `now`), a held
    /// one is issued when it is not among `replay_unissued`. Whether the Stop radiates, and where its bound starts (`max(s, at) + W`).
    fn replay_issued_at(&self, k: usize, now: i64) -> Result<Option<i64>, ModuleError> {
        let Some(clock) = self.tx_now(k) else { return Ok(None) };
        let (ratio, origin) = (clock.handle.root_ticks_per_tick(), clock.origin);
        let unissued = self.replay_unissued(k, now)?;
        let held = self.tx[k].book.list.held.keys().copied().filter(|start| !unissued.contains(start)).map(|start| time::v_of(origin, ratio, start).unwrap_or(i64::MAX)).max();
        Ok(held.or(self.tx[k].book.open.is_some().then_some(now)))
    }

    /// RM-16: whether a `Stop` at `now` has a bound on transmit stream `k`'s clock; a stream with no clock has nothing to bound.
    fn tx_stop_fits(&self, k: usize, now: i64) -> Result<bool, ModuleError> {
        let Some(clock) = self.tx_now(k) else { return Ok(true) };
        let (ratio, origin) = (clock.handle.root_ticks_per_tick(), clock.origin);
        let (at_or_after, instant) = (|t| time::k_at_or_after(origin, ratio, t), |k| time::v_of(origin, ratio, k));
        let window = self.stream_window(k)?;
        // RM-16, RM-40: a Replay Stop has no host close margin.
        Ok(if self.profile.replay_terms().is_some() {
            ezsdr_radio::replay::stop_reach(now, self.replay_issued_at(k, now)?, window, at_or_after, instant).is_some()
        } else {
            stop_fits(now, window, at_or_after, instant)
        })
    }

    /// MR-15: the next block of stream `k`'s open booking before `extra_cut` (a Stop's cut, which ends no Kernel burst): at most one block, cut at the
    /// booking's wrap or end, the next held booking's start and the plan's cut.
    fn tx_block(&self, k: usize, extra_cut: Option<i64>) -> Option<Extent> {
        let open = self.tx[k].book.open.as_ref()?;
        let waveform = Waveform { start: open.booking.start, len: open.booking.len, repeat: open.booking.repeat, tiled: false };
        let held_cut = self.tx[k].book.list.held.keys().next().copied();
        let hard_cut = self.tx_cut(k).into_iter().chain(extra_cut).min();
        segment::extent(waveform, open.next, i64::from(self.profile.block_len()), held_cut, hard_cut)
    }

    /// RM-15: the handed payload end of stream `k`'s clock (MR-25's payload cut): the latest end of the bursts whose first send fits the hand-over window.
    fn tx_handed_end(&self, k: usize, now: i64, before: u64) -> Result<Option<i64>, ModuleError> {
        let Some(clock) = self.tx_now(k) else { return Ok(None) };
        let window_end = handover_horizon(now, self.tx_window()?, |t| time::k_at_or_after(clock.origin, clock.handle.root_ticks_per_tick(), t).unwrap_or(i64::MAX));
        let pending = |booking: &HeldBurst, open: bool| (booking.order, Pending { start: booking.start, len: booking.len, repeat: booking.repeat, open });
        let book = &self.tx[k].book;
        Ok(handed_front(book.open.iter().map(|open| pending(&open.booking, true)).chain(book.list.held.values().map(|held| pending(held, false))), before, window_end))
    }

    /// RM-25, VH-2: the transmit clock of stream `k` ends at its origin when a stop is booked at
    /// or before it, as `Streams::changed` ends it (`core.rs:666–672`). A stream with no declared
    /// clock registers its own here, once.
    fn end_tx_clock(&mut self, k: usize) -> Result<(), ModuleError> {
        let Some(segment) = self.lines.line(Self::tx_key(k)).and_then(|line| line.plan.first()).copied() else { return Ok(()) };
        let clocks = self.clocks.clone().expect("prepared clocks");
        let root = self.root.expect("prepared root");
        if self.tx[k].registered.is_none() {
            let stream = self.tx[k].node.clone();
            let handle = clocks.declare_sample_clock(stream, root, segment.config.ratio).map_err(|error| ModuleError::rejected(format!("MR-18: {error}")))?;
            let domain = clocks.register_sample_clock(&handle, segment.origin).map_err(|error| ModuleError::rejected(format!("MR-18: {error}")))?;
            self.tx[k].registered = Some(TxClock { handle, domain, origin: segment.origin, by: segment.by, ended: false, row: None });
            let row = self.layout_row(Direction::Tx, k, segment.origin, segment.by, segment.config.channels);
            let row = self.push_segment_row(Direction::Tx, k, row);
            if let Some(clock) = self.tx[k].registered.as_mut() {
                clock.row = row;
            }
        }
        let ended_at = {
            let clock = self.tx[k].registered.as_mut().expect("registered above");
            if let Some(cut) = segment.cut.filter(|_| !clock.ended) {
                let at = time::v_of(clock.origin, clock.handle.root_ticks_per_tick(), cut).ok_or_else(|| ModuleError::rejected("MR-18: transmit cut overflow"))?;
                clocks.end(clock.domain, TimePoint::new(root, at)).map_err(|error| ModuleError::rejected(format!("MR-18: {error}")))?;
                clock.ended = true;
                Some(at)
            } else {
                None
            }
        };
        if let Some(at) = ended_at {
            let row = self.tx[k].registered.as_ref().and_then(|clock| clock.row);
            self.end_layout_segment(Direction::Tx, k, segment.origin, segment.by, at, row);
        }
        Ok(())
    }

    /// RM-25, M3: root ticks per sample at `rate` on this profile, from the decimation
    /// integer on `x3xx` and the integer rate on `ideal`, never from the `f64` rate
    /// (TM-20). `rule` is the rule a refusal is reported under.
    /// MR-44: every stage of this radio's chains is made once at `prepare`, so a stage's refusal is a refusal here; the receive instances are kept, the transmit ones were trials (a burst makes its own).
    fn make_stages(&self, fragment: &Ident, radio: Option<&radios::Radio>, seed: u64, tx_max: usize, rx_max: usize) -> Result<MadeStages, ModuleError> {
        use ezsdr_sim::stage::{Place, StageContext};
        let name = fragment.clone();
        let refused = |side: &str, number: usize, index: usize, model: &str, text: &str| self.reject(format!("MR-44: sim.radios.{fragment}.{side}.{number}.stages[{index}] ({model}): {text}"));
        let mut tx_chains = Vec::new();
        for number in 0..tx_max {
            let specs = radio.and_then(|radio| radio.tx.get(&(number as u16))).map_or(&[][..], |channel| &channel.stages[..]);
            let defs = stage_defs(&self.stages, specs).map_err(|text| self.reject(format!("MR-44: sim.radios.{fragment}.tx.{number}.stages: {text}")))?;
            for (index, def) in defs.iter().enumerate() {
                let context = StageContext::new(Place::new(name.clone(), Direction::Tx, number as u16), SimRng::new(seed, &format!("sim.stage/{fragment}/tx/{number}/{index}/prepare")));
                def.make_stage(context).map_err(|text| refused("tx", number, index, &def.model, &text))?;
            }
            tx_chains.push(defs);
        }
        let mut rx_stages = Vec::new();
        for number in 0..rx_max {
            let specs = radio.and_then(|radio| radio.rx.get(&(number as u16))).map_or(&[][..], |channel| &channel.stages[..]);
            let defs = stage_defs(&self.stages, specs).map_err(|text| self.reject(format!("MR-44: sim.radios.{fragment}.rx.{number}.stages: {text}")))?;
            let mut chain = Vec::new();
            for (index, def) in defs.into_iter().enumerate() {
                let context = StageContext::new(Place::new(name.clone(), Direction::Rx, number as u16), SimRng::new(seed, &format!("sim.stage/{fragment}/rx/{number}/{index}")));
                let stage = def.make_stage(context).map_err(|text| refused("rx", number, index, &def.model, &text))?;
                chain.push(RxStage { model: def.model, stage, built_in: def.built_in });
            }
            rx_stages.push(chain);
        }
        Ok((tx_chains, rx_stages))
    }

    /// MR-44: the radio's RF front end, made once at `prepare` for the Medium to join with. In order, a coupling from a transmit channel that is in no transmit stream, a `make` that refuses, and
    /// a window above the limit are refused, all before anything joins (CH-14).
    #[allow(clippy::too_many_arguments)]
    fn make_front_end(
        &self,
        fragment: &Ident,
        front_end: &radios::FrontEndSpec,
        spec: &ezsdr_sim::channel::ChannelSpec,
        seed: u64,
        tx_rate_keys: &[Option<u64>],
        tx_max: i64,
        rx_max: i64,
    ) -> Result<ezsdr_sim::channel::Joined, ModuleError> {
        let model = &front_end.model;
        if let Some(coupling) = spec.couplings.iter().find(|c| c.tx == *fragment && tx_rate_keys.get(usize::from(c.tx_channel)).is_none_or(Option::is_none)) {
            return Err(self.reject(format!(
                "MR-44: sim.radios.{fragment}.frontend: transmit channel {} is coupled to the medium (sim.channel.couplings) but is in no transmit stream; put it in a stream or write couplings without it",
                coupling.tx_channel
            )));
        }
        // The reader checked the model's kind against this same table, so the `ok_or_else` below is an `expect` and has no test.
        let make = self
            .stages
            .iter()
            .find_map(|stage| match stage.make {
                ezsdr_sim::stage::Make::FrontEnd(make) if stage.id == *model => Some(make),
                _ => None,
            })
            .ok_or_else(|| self.reject(format!("MR-44: sim.radios.{fragment}.frontend ({model}): not a front end this Mock can make")))?;
        let context = ezsdr_sim::frontend::FrontEndContext::new(seed, fragment.as_str(), tx_max as u16, rx_max as u16);
        let made = make(&front_end.value, &context).map_err(|text| self.reject(format!("MR-44: sim.radios.{fragment}.frontend ({model}): {text}")))?;
        let window = made.window();
        if window > ezsdr_sim::stage::MAX_FRONT_END_WINDOW {
            return Err(self.reject(format!("MR-44: sim.radios.{fragment}.frontend: {model} asks for window {window}, above {}", ezsdr_sim::stage::MAX_FRONT_END_WINDOW)));
        }
        Ok(ezsdr_sim::channel::Joined { model: model.clone(), front_end: made.into(), window, tx_channels: tx_max as u16 })
    }

    fn rate_ratio(&self, root_rate: Rational, rate: f64, rule: &str) -> Result<Rational, ModuleError> {
        match self.profile.kind {
            ProfileKind::X3xx => {
                let n = self.profile.decimation(rate).ok_or_else(|| self.reject(format!("{rule}: rate {rate} is not an X3xx decimation")))?;
                Rational::new(root_rate.num().checked_mul(n).ok_or_else(|| self.reject(format!("{rule}: ratio overflow")))?, x3xx::MASTER_CLOCK_HZ)
            }
            // CH-5: the noise is indexed by whole root ticks.
            ProfileKind::Ideal if rate as u64 > root_rate.num() => return Err(self.reject(format!("{rule}: rate {rate} is above the root rate {} Hz", root_rate.num()))),
            ProfileKind::Ideal => Rational::new(root_rate.num(), rate as u64),
        }
        .map_err(|error| self.reject(format!("{rule}: {error}")))
    }

    /// RM-25: root ticks per sample at `rate` on this profile.
    fn ratio(&self, rate: f64) -> Result<Rational, ModuleError> {
        let root = self.root.expect("root");
        let clocks = self.clocks.as_ref().expect("clocks");
        let root_rate = clocks.nominal_rate(root).map_err(|error| ModuleError::rejected(format!("MR-18: {error}")))?;
        self.rate_ratio(root_rate, rate, "MR-18")
    }

    /// A stream's timeline terms on this profile (RM-25, MR-18, RM-29).
    fn line(&self, direction: Direction, k: usize, origin: i64, config: &BTreeMap<ezsdr_kernel::spec::Key, Value>) -> Result<Line, ModuleError> {
        let (channels, rate) = self.stream_set(direction, k, config);
        let ratio = self.ratio(rate)?;
        let clocks = self.clocks.as_ref().expect("prepared clocks");
        let root = self.root.expect("prepared root");
        let ticks = |ns: i64| time::ns_to_v(clocks, root, ns).map_err(|error| ModuleError::rejected(format!("MR-18: {error}")));
        let stream = timeline::Stream {
            direction,
            origin,
            config: timeline::Config { channels, ratio },
            lead: match direction {
                Direction::Rx => ticks(timeline::start_lead_ns(&self.profile.timing()))?,
                Direction::Tx => 0,
            },
            call: self.profile.rx_call_samples(),
            allowance: ticks(self.profile.delivery_allowance_ns())?,
        };
        // MR-46, RM-25: a receive Replay's stream is off until its first `start_rx`, and its call is one packet of the Replay's path: with the allowance `w_r`, for which the device sweeps a port that recorded nothing too (RM-40).
        if direction == Direction::Rx && self.profile.rx_replay().is_some() {
            return Ok(Line::off(timeline::Stream { call: self.profile.rx_replay_spp() as i64, ..stream }));
        }
        Ok(Line::new(stream))
    }

    /// `node` is what the Kernel resolved the target to (KC-23), which is what a
    /// Provider matches on: the instance's own node or one of its stream nodes (RM-12, D14).
    fn handle_action(&mut self, dispatched: Dispatched, now: i64) -> Result<(), ModuleError> {
        let id = dispatched.id;
        let node = dispatched.node.as_ref();
        let untimed = dispatched.untimed;
        let carried = dispatched.waveform;
        let mut action = dispatched.action;
        if let Err(why) = self.take_question(id, &mut action) {
            // Nothing was asked, so no answer follows.
            return self.reject_action_at(Some(id), Self::action_name(&action), &why, now);
        }
        match action {
            // MR-13, MR-16: a burst names its transmit stream (RM-13, RM-29).
            action @ Action::TxBurst { .. } => match self.addressed(node) {
                Addressed::Stream { direction: Direction::Tx, k } => self.handle_tx_burst(k, id, action, carried, node, untimed, now),
                _ => self.refuse_tx_burst(id, now),
            },
            Action::UpdateParameter { key, value, at, .. } => self.handle_update(id, node, key, value, at.is_some(), now),
            // RM-16, MR-25: a `Stop` of the device or of a stream cancels no update; on
            // receive it is a cut at its instant, on transmit it ends the bursts. A `Stop`
            // of the device stops every stream of the instance; one of a stream node names
            // that stream alone (RM-12, D14).
            Action::Stop { target } => {
                let device = target.is_none() || node == Some(&self.instance.id);
                let stream = match self.addressed(node) {
                    Addressed::Stream { direction, k } => Some((direction, k)),
                    Addressed::Instance | Addressed::Other => None,
                };
                if !device && stream.is_none() {
                    return self.reject_action_at(Some(id), "stop", "MR-25: Stop target is not this device or its stream", now);
                }
                self.rx_replay_release(now)?;
                let streams: Vec<(Direction, usize)> =
                    if device { (0..self.tx.len()).map(|k| (Direction::Tx, k)).chain((0..self.rx.len()).map(|k| (Direction::Rx, k))).collect() } else { stream.into_iter().collect() };
                // RM-16, MR-25: a stream whose Stop has no bound that fits its clock is refused with the Action's id, nothing changed; the others go on.
                for (direction, k) in streams {
                    if direction == Direction::Tx {
                        if !self.tx_stop_fits(k, now)? {
                            self.reject_action_at(Some(id), "stop", "MR-25: the Stop's bound overflows the transmit clock", now)?;
                            continue;
                        }
                        self.stop_tx(k, now, "MR-25: cancelled by stop", ezsdr_radio::CancelReason::Stop)?;
                        // A stream with no transmit clock has nothing to stop (RM-42; the UHD Module finds no bound for it).
                        if self.tx_now(k).is_some() {
                            self.add_stat("tx_stops_applied", 1);
                        }
                    } else {
                        let seq = self.arrival();
                        self.book_rx(k, Item { e: now, seq, ready: now, delivered: None, refused: false, kind: Kind::Stop })?;
                    }
                }
                Ok(())
            }
            // RM-12, RM-21, RM-29: `start_rx` turns the receive stream on at its `at`, or at its
            // receipt if that is later, never before T0 nor before the bound of the segment the
            // line ends on; it is never refused as late, and a late segment is told when it begins (RM-25). Only a receive stream's own node is that command;
            // its params are RM-12's, parsed before its instant is converted.
            Action::Command { ns, verb, params, at, .. } if ezsdr_radio::is_start_rx(&ns, &verb) => {
                let Addressed::Stream { direction: Direction::Rx, k } = self.addressed(node) else {
                    return self.refuse_start_rx(id, "MR-29: Action `command` is not supported by MockRadio", now);
                };
                let record = self.profile.rx_replay().map(|terms| ezsdr_radio::RecordLimits { max_samples: terms.record_max_samples, align_samples: terms.record_align_samples });
                let bound = match ezsdr_radio::start_rx_samples(&params, record) {
                    Ok(bound) => bound,
                    Err(reason) => return self.refuse_start_rx(id, &format!("MR-29: {reason}"), now),
                };
                let requested = match at.map(|at| time::to_v(self.clocks.as_ref().expect("prepared clocks"), self.root.expect("prepared root"), at.time_point)).transpose() {
                    Ok(requested) => requested,
                    Err(error) => return self.refuse_start_rx(id, &format!("MR-29: start_rx's instant cannot be converted: {error}"), now),
                };
                // RM-21: a stream that is streaming (a booked start not yet begun counts) takes no start; the line is unchanged.
                let line = self.lines.line(Self::rx_key(k));
                let snapshot = match self.staging.start(k as u32, line.is_some_and(Line::streaming)) {
                    Ok(snapshot) => snapshot,
                    Err(refusal) => return self.refuse_start_rx(id, &format!("MR-29: {}", refusal.reason()), now),
                };
                // RM-25: an untimed start takes effect at its receipt, not at the instant the Kernel gave it (RS-19).
                let asked = requested.filter(|_| !untimed);
                let e = timeline::command_instant(line, asked, now);
                // MR-46, RM-40: a receive Replay's next segment is ready after the readout and the sweep of the one before it (the stream's last booking on the queue, or its finished readout).
                let ready = if self.profile.rx_replay().is_some() { self.rx_replay_ready(k, now)? } else { now };
                let seq = self.arrival();
                // RM-25: a booking the line cannot represent (an instant that overflows) is a refusal with the Action's id, never a failed Run.
                if let Err(error) = self.book_rx(k, Item { e, seq, ready, delivered: None, refused: false, kind: Kind::Start { bound } }) {
                    return self.refuse_start_rx(id, &error.message, now);
                }
                if let Some(bound) = bound {
                    self.rx[k].limits.insert(seq, bound);
                }
                // An unlinked stream begins no segment, so nothing would read it.
                if let Some(asked) = asked.filter(|_| self.rx[k].linked()) {
                    self.rx[k].asked.insert(seq, asked);
                }
                self.rx[k].actions.insert(seq, id);
                self.rx[k].snapshots.insert(seq, snapshot);
                // RM-44: a finite segment, and a stream that reads nothing, are only planned; the answer says where.
                let read = self.rx[k].linked() && !self.stream_set(Direction::Rx, k, &self.config).0.is_empty();
                if bound.is_some() || !read {
                    let origin = self.lines.line(Self::rx_key(k)).and_then(|line| line.plan.iter().find(|segment| segment.by == Some(seq))).map(|segment| segment.origin).filter(|_| read);
                    let outcome = self.starts.plan(id);
                    self.answer(id, outcome, origin)?;
                } else {
                    self.starts.book(id);
                    if self.starts.asked(id) {
                        self.rx[k].asking.insert(seq, id);
                    }
                }
                Ok(())
            }
            // RM-46: `stop_rx` ends the segment of one `start_rx` at its receipt, and no other.
            Action::Command { ns, verb, params, at, .. } if ezsdr_radio::is_stop_rx(&ns, &verb) => match self.stop_rx(node, &params, at.is_some() && !untimed, now)? {
                Ok(origin) => {
                    let outcome = self.starts.plan(id);
                    self.answer(id, outcome, origin)
                }
                Err(why) => self.refuse_start_rx(id, &format!("MR-29: {why}"), now),
            },
            other => {
                let name = Self::action_name(&other);
                self.reject_action_at(Some(id), name, &format!("MR-29: Action `{name}` is not supported by MockRadio"), now)?;
                Ok(())
            }
        }
    }

    /// The next arrival order (RM-25): the faults have the first.
    fn arrival(&mut self) -> u64 {
        let order = self.next_order;
        self.next_order = self.next_order.saturating_add(1);
        order
    }

    /// MR-16: the refusal of a burst whose target, clock, waveform size, channel count or
    /// metadata this Provider does not accept, named by the id it was dispatched with.
    fn refuse_tx_burst(&mut self, id: ActionId, now: i64) -> Result<(), ModuleError> {
        self.refuse_burst(id, "MR-16: target, clock, waveform size, channel count or metadata is invalid", now)
    }

    /// RM-40: a Replay stream's Stop window `W = T + N / rate` in root ticks, `ratio` root ticks a sample.
    fn replay_window(&self, ratio: Rational) -> Result<i64, ModuleError> {
        let terms = self.profile.replay_terms().expect("a Replay radio");
        Ok(ezsdr_radio::replay::stop_window_ticks(self.tx_window()?, terms.tx_stop_held_samples, ratio))
    }

    /// The device (timekeeper) transmit stream `k` is on (RM-39): the one its first channel belongs to.
    fn tx_device(&self, k: usize) -> u32 {
        let first = self.stream_set(Direction::Tx, k, &self.config).0.iter().next();
        first.and_then(|channel| self.profile.channels().tx.get(channel as usize)).and_then(|channel| channel.element).map_or(0, |element| element.timekeeper)
    }

    /// RM-40: the uploads of the streams on `device`, for `ezsdr_radio::replay`'s link rules.
    fn device_uploads(&self, device: u32) -> Vec<Upload> {
        (0..self.tx.len()).filter(|&j| self.tx_device(j) == device).flat_map(|j| self.tx[j].uploads.iter().copied()).collect()
    }

    /// RM-40: the instant, in root ticks, the device link of stream `k` is free of the uploads booked before: the end of the schedule.
    fn link_free_at(&self, k: usize) -> Option<i64> {
        ezsdr_radio::replay::link_free_at(&self.device_uploads(self.tx_device(k)))
    }

    /// RM-40: the bookings `orders` are cancelled at `now`: each frees its share of the link (`ezsdr_radio::replay::cancel_upload`), on whichever stream of the device holds it.
    fn free_uploads(&mut self, k: usize, orders: &[u64], now: i64) {
        let device = self.tx_device(k);
        // One chunk's link time, in root ticks: what a cancelled upload still holds the link for (RM-40).
        let hold = self.profile.replay_terms().and_then(|terms| time::ns_to_v(self.clocks.as_ref()?, self.root?, ezsdr_radio::replay::chunk_hold_ns(&terms)).ok()).unwrap_or(0);
        let mut orders = orders.to_vec();
        orders.sort_unstable();
        for order in orders {
            let mut uploads = self.device_uploads(device);
            if ezsdr_radio::replay::cancel_upload(&mut uploads, order, now, hold) {
                self.set_device_uploads(device, &uploads);
            }
        }
    }

    /// RM-40: puts `uploads` back on the streams of `device`, each where it was held; one no longer in `uploads` is dropped.
    fn set_device_uploads(&mut self, device: u32, uploads: &[Upload]) {
        for j in 0..self.tx.len() {
            if self.tx_device(j) == device {
                let held = std::mem::take(&mut self.tx[j].uploads);
                self.tx[j].uploads = uploads.iter().copied().filter(|u| held.iter().any(|h| h.order == u.order)).collect();
            }
        }
    }

    /// RM-40: the earliest start of a Replay repeat of `len` samples on `channels` ports of stream `k`, decided at `decided`, its upload's `ready` instant and duration, and its preparation in ticks; a refusal's
    /// reason when the waveform has no upload.
    #[allow(clippy::too_many_arguments)]
    fn replay_floor(&self, k: usize, terms: &x3xx::ReplayTxTerms, len: u64, channels: u64, decided: i64) -> Result<(ezsdr_radio::replay::StartFloor, i64, i64, i64), String> {
        use ezsdr_radio::replay::FloorRefusal;
        let clock = self.tx_now(k).expect("a transmit clock");
        let (origin, ratio) = (clock.origin, clock.handle.root_ticks_per_tick());
        let (at_or_after, instant) = (|t| time::k_at_or_after(origin, ratio, t), |k| time::v_of(origin, ratio, k));
        let (clocks, root) = (self.clocks.as_ref().expect("prepared clocks"), self.root.expect("prepared root"));
        let ticks = |ns: i64| time::ns_to_v(clocks, root, ns).map_err(|error| format!("MR-17: {error}"));
        let stop = self.tx[k].replay_stop.map(|stop| stop.bound);
        // The one composition (`replay::booking_floor`): the UHD Module's admission calls it too.
        let floor = ezsdr_radio::replay::booking_floor(
            terms,
            self.profile.device_lead_ns(),
            len,
            self.profile.repeat_max_samples(),
            channels,
            decided,
            stop,
            self.link_free_at(k),
            ticks,
            at_or_after,
            instant,
        )
        .map_err(|refusal| match refusal {
            FloorRefusal::NoUpload => "MR-16: the repeated waveform has no upload".to_owned(),
            FloorRefusal::Ticks(reason) => reason,
            FloorRefusal::DoesNotFit => "MR-16: the repeat's earliest start does not fit the transmit clock".to_owned(),
        })?;
        Ok((floor.floor, floor.ready, floor.upload_ticks, floor.prepare_ticks))
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_tx_burst(&mut self, k: usize, id: ActionId, action: Action, carried: Option<GeneratedWaveform>, node: Option<&ResourceId>, untimed: bool, now: i64) -> Result<(), ModuleError> {
        let Action::TxBurst { waveform, repeat, at, requested_at, late_policy, metadata, .. } = action else { unreachable!("only TxBurst is dispatched to handle_tx_burst") };
        let size_bytes = waveform.size_bytes();
        let switch = is_switch(repeat, late_policy, &metadata);
        // RM-14: the on-time mark, on a timed burst only.
        let on_time = !untimed && ezsdr_radio::staging::is_on_time(repeat, late_policy, &metadata);
        let metadata_ok = metadata.is_empty() || switch || on_time;
        let root = self.root.expect("prepared root");
        let tx_id = self.tx[k].node.clone();
        // The burst's clock: the stream's one (KC-21a, RM-25).
        let Some((ratio, origin, tx_domain, clock_order)) =
            self.tx_now(k).filter(|clock| clock.domain == at.time_point.domain()).map(|clock| (clock.handle.root_ticks_per_tick(), clock.origin, clock.domain, clock.by))
        else {
            let reason = if self.tx_now(k).is_none() { "MR-16: no transmit channel is configured" } else { "MR-16: target, clock, waveform size, channel count or metadata is invalid" };
            self.refuse_burst(id, reason, now)?;
            return Ok(());
        };
        let channels = self.effective_stream_channels(Direction::Tx, k);
        let unit = channels.max(0) as u64 * 8;
        if let Some(reason) = ezsdr_radio::staging::input_statement_refusal(&waveform, k, channels.max(0) as u64).filter(|_| node == Some(&tx_id) && channels > 0) {
            self.refuse_burst(id, &reason, now)?;
            return Ok(());
        }
        if node != Some(&tx_id) || channels <= 0 || size_bytes == 0 || unit == 0 || size_bytes % unit != 0 || !metadata_ok {
            self.refuse_tx_burst(id, now)?;
            return Ok(());
        }
        // RM-13, MR-16: a Replay radio plays a repeated waveform only, and does not switch one (RM-37).
        let replay = self.profile.replay_terms();
        if replay.is_some() && (switch || !repeat) {
            let reason = if switch {
                "MR-16: a Replay radio does not switch a repeat; stop it and book the next one (RM-13)"
            } else {
                "MR-16: a Replay radio transmits a repeat only; book `repeat` and end it with a Stop (RM-13)"
            };
            self.refuse_burst(id, reason, now)?;
            return Ok(());
        }
        let Ok(waveform_len) = u32::try_from(size_bytes / unit) else {
            self.refuse_burst(id, "MR-16: the waveform has more samples than a burst can hold", now)?;
            return Ok(());
        };
        let length = i64::from(waveform_len);
        if repeat {
            let (max, align) = (self.profile.repeat_max_samples(), self.profile.repeat_align_samples());
            let reason = if length as u64 > max {
                Some(ezsdr_radio::replay::refusal_over_limit("MR-16", length as u64, max))
            } else if length as u64 % align != 0 {
                Some(ezsdr_radio::replay::refusal_not_aligned("MR-16", length as u64, align))
            } else {
                None
            };
            if let Some(reason) = reason {
                self.refuse_burst(id, &reason, now)?;
                return Ok(());
            }
        }
        let bytes = self.inputs.as_ref().and_then(|inputs| waveform.bytes(carried.as_ref(), &**inputs));
        if let Some(reason) = ezsdr_radio::staging::waveform_bytes_refusal(bytes.as_deref(), size_bytes) {
            self.refuse_burst(id, reason, now)?;
            return Ok(());
        }
        // MR-36: the saturations are counted for every held burst; the decoded samples are kept only when there is a medium to carry them.
        let decoded = channel::decode_waveform(bytes.as_deref().expect("present: waveform_bytes_refusal passed"), self.channel.is_some());
        let clocks = self.clocks.as_ref().expect("prepared clocks");
        // RM-22: a time that does not fit a clock is a refusal of the Action with its id, never a failed Run.
        let instants = || -> Result<_, String> {
            let lead = time::ns_to_v(clocks, root, self.profile.device_lead_ns()).map_err(|error| format!("MR-17: {error}"))?;
            let join_lead = lead + time::ns_to_v(clocks, root, self.profile.delivery_allowance_ns()).map_err(|error| format!("MR-17: {error}"))?;
            let window = time::ns_to_v(clocks, root, self.profile.timing().tx_in_flight_ns).map_err(|error| format!("MR-25: {error}"))?;
            // RM-15: decided at the clock's origin less the lead if that is later.
            let decided = timeline::decided_at(now, origin, lead);
            let now_tx = clocks.convert(TimePoint::new(root, now), tx_domain).map_err(|error| format!("MR-17: {error}"))?.floor();
            let decided_tx = match clocks.convert(TimePoint::new(root, decided), tx_domain).map_err(|error| format!("MR-17: {error}"))? {
                ezsdr_kernel::time::Converted::Exact { point } => point,
                ezsdr_kernel::time::Converted::Inexact { floor, .. } => floor.checked_add(Duration::new(tx_domain, 1)).map_err(|error| format!("MR-17: {error}"))?,
            };
            let target = at.time_point.ticks_in(tx_domain).map_err(|error| format!("MR-17: {error}"))?;
            Ok((lead, join_lead, window, decided, now_tx, decided_tx, target))
        };
        let (lead, join_lead, window, decided, now_tx, decided_tx, target) = match instants() {
            Ok(instants) => instants,
            Err(reason) => {
                self.refuse_burst(id, &reason, now)?;
                return Ok(());
            }
        };
        let at_or_after = |t: i64| time::k_at_or_after(origin, ratio, t).unwrap_or(i64::MAX);
        let instant = |k: i64| time::v_of(origin, ratio, k).unwrap_or(i64::MAX);
        // RM-40 (owner, 2026-12-09): a Replay booking's upload starts when the booking is received, `now`.
        // RM-40: a Replay repeat's earliest start is the floor of its upload (the Stop term, the device link's earlier uploads, its own upload and the lead); `(floor, the upload's `ready`, its duration)`.
        let replay_floor = match replay {
            Some(terms) => match self.replay_floor(k, &terms, length as u64, channels as u64, now) {
                Ok(floor) => Some(floor),
                Err(reason) => {
                    self.refuse_burst(id, &reason, now)?;
                    return Ok(());
                }
            },
            None => None,
        };
        let ordinary = replay_floor.map_or_else(|| ordinary_k(decided, lead, at_or_after, instant), |(floor, ..)| floor.k);
        let now_k = time::k_at_or_after(origin, ratio, now).unwrap_or(i64::MAX);
        let horizon = handover_horizon(now, window, |t| time::k_at_or_after(origin, ratio, t).unwrap_or(i64::MAX));
        let join_by = |e: i64| time::v_of(origin, ratio, e).map_or(i64::MIN, |instant| instant.saturating_sub(join_lead));
        let decision = if switch || untimed {
            Ok(LateOutcome::OnTime {})
        } else if let Some((floor, ..)) = replay_floor {
            // RM-40: the target is judged against the unrounded floor, so a late burst reports the shortfall the device would feel.
            let target_ticks = time::v_floor(origin, ratio, target).unwrap_or(i64::MIN);
            ezsdr_radio::replay::late_outcome(late_policy, target, floor, target_ticks, |behind| {
                time::to_ns(clocks, Duration::new(root, behind)).map(|ns| Duration::new(ClockDomainId::HOST_MONOTONIC, ns))
            })
        } else {
            late_policy.decide(clocks, at.time_point, decided_tx, Duration::new(ClockDomainId::HOST_MONOTONIC, self.profile.device_lead_ns()))
        };
        let mut policy = match decision {
            Ok(policy) => policy,
            Err(error) => {
                self.refuse_burst(id, &format!("MR-17: {error}"), now)?;
                return Ok(());
            }
        };
        self.tx[k].book.record.prune(now_k);
        self.settle_switches(k);
        let mut start = target;
        let mut requested = requested_at.map(|deadline| deadline.time_point);
        let mut send_asap_late_by = None;
        let mut unplaced = false;
        let mut switched_from = None;
        let mut boundary_overflows = false;
        let sync_k = self.sync_end.and_then(|sync| time::k_at_or_after(origin, ratio, sync)).unwrap_or(i64::MIN);
        let overlap_text = |overlap: Overlap| -> Cow<'static, str> {
            match overlap {
                Overlap::Booking => "MR-16: burst overlaps an accepted booking".into(),
                Overlap::Handed => "MR-16: burst starts before a booking that may already be handed".into(),
                booked @ Overlap::Booked { .. } => booked.booked_reason().expect("RM-41's text").into(),
            }
        };
        if untimed && !switch {
            match self.tx[k].book.record.place_untimed(target, ordinary.max(sync_k), (!repeat).then_some(length), now, join_by, horizon) {
                Some(free) => start = free,
                None => unplaced = true,
            }
        }
        match policy {
            LateOutcome::OnTime {} if late_policy == LatePolicy::SendAsapAndFlag && !switch && !untimed => {
                match self.tx[k].book.record.region_move(target, (!repeat).then_some(length), now, join_by, horizon) {
                    Ok(moved) if moved != target => {
                        let late_ns = match time::to_ns(self.clocks.as_ref().expect("prepared clocks"), Duration::new(tx_domain, moved - target)) {
                            Ok(late_ns) => late_ns,
                            Err(error) => {
                                self.refuse_burst(id, &format!("MR-17: {error}"), now)?;
                                return Ok(());
                            }
                        };
                        if on_time {
                            self.refuse_burst(id, &ezsdr_radio::staging::on_time_refusal(late_ns), now)?;
                            return Ok(());
                        }
                        let late_by = Duration::new(ClockDomainId::HOST_MONOTONIC, late_ns);
                        start = moved;
                        policy = LateOutcome::SendAsap { late_by };
                        requested = requested.or(Some(at.time_point));
                        send_asap_late_by = Some(late_by);
                    }
                    Ok(_) => {}
                    Err(_) => unplaced = true,
                }
            }
            LateOutcome::OnTime {} => {}
            LateOutcome::SendAsap { late_by } | LateOutcome::Drop { late_by } if on_time => {
                let late_ns = late_by.ticks_in(ClockDomainId::HOST_MONOTONIC).unwrap_or(i64::MAX);
                self.refuse_burst(id, &ezsdr_radio::staging::on_time_refusal(late_ns), now)?;
                return Ok(());
            }
            LateOutcome::SendAsap { late_by } => {
                match self.tx[k].book.record.place(ordinary, (!repeat).then_some(length), now, join_by, horizon) {
                    Some(free) => start = free,
                    None => unplaced = true,
                }
                requested = requested.or(Some(at.time_point));
                send_asap_late_by = Some(late_by);
            }
            LateOutcome::Drop { late_by } => {
                self.emit_late_burst(k, late_by, at.time_point, now_tx, ezsdr_radio::payloads::TimeErrorOutcome::Drop, None)?;
                self.record_rejected_action("tx_burst", "MR-17: the late policy dropped the burst", now);
                return self.end_start(id);
            }
            LateOutcome::PlanViolation { late_by } => {
                self.emit_late_burst(k, late_by, at.time_point, now_tx, ezsdr_radio::payloads::TimeErrorOutcome::PlanViolation, None)?;
                self.record_rejected_action("tx_burst", "MR-17: the planned burst arrived late", now);
                return self.end_start(id);
            }
        }
        let switch_bound = time::k_at_or_after(origin, ratio, now.saturating_add(window).saturating_add(lead)).unwrap_or(i64::MAX);
        // A switch's boundary previewed for the overflow and synchronization checks, which refuse before the book changes; the booking
        // takes the one `receive_switch` returns.
        if switch {
            switched_from = self.tx[k].book.playing;
            match self.tx[k].book.switch_boundary(target, switch_bound) {
                Ok(boundary) => start = boundary,
                Err(SwitchRefusal::TimeOverflow) => boundary_overflows = true,
                // No playing repeat and the like are the booking's to refuse, after the stages.
                Err(_) => {}
            }
        }
        // RM-22: the instants are computed before anything is booked: one that does not fit the clock is a refusal, not a booked chain.
        let start_v = if boundary_overflows { None } else { time::v_of(origin, ratio, start) };
        let end = (!repeat).then(|| time::v_of(origin, ratio, start.saturating_add(length)));
        let (generation, values) = self.staging.tx_snapshot(k as u32);
        let values: Vec<ChannelValues> = self
            .stream_set(Direction::Tx, k, &values)
            .0
            .iter()
            .map(|number| {
                let channel = number as usize;
                ChannelValues {
                    channel,
                    frequency_hz: num_config(&values, &ezsdr_radio::keys::channel("tx", number, "frequency_hz")),
                    gain_db: num_config(&values, &ezsdr_radio::keys::channel("tx", number, "gain_db")),
                }
            })
            .collect();
        let overflow = "MR-16: the burst time overflows the transmit clock";
        let refusal = if start_v.is_none() || end.is_some_and(|end| end.is_none()) {
            Some(overflow.into())
        } else if start_v.is_some_and(|start_v| start_v < self.sync_end.unwrap_or(i64::MIN)) {
            Some("MR-16: burst begins before synchronization".into())
        } else {
            None
        };
        // MR-32, MR-44: the stages run once the burst's time is sound (its begin takes the instant of its first sample), before the book decides: a burst the book then refuses still ran its stage once, and a stage that fails leaves nothing booked.
        let staged =
            if refusal.is_none() { self.apply_tx_stages(decoded.0.clone(), &values, StageBurst { channels: channels as usize, length: length as usize, repeat, start, origin, ratio })? } else { None };
        let decoded = (staged.or(decoded.0), decoded.1);
        let refusal = if refusal.is_some() {
            refusal
        } else if switch {
            match self.tx[k].book.receive_switch(id, length, target, switch_bound, untimed, now_k) {
                Ok(accepted) => {
                    debug_assert_eq!(start, accepted.boundary, "the previewed switch boundary is the book's");
                    start = accepted.boundary;
                    requested = requested.or(accepted.requested_target.map(|_| at.time_point));
                    None
                }
                // The preview above refused an overflowing boundary before the stages, with the same inputs.
                Err(SwitchRefusal::TimeOverflow) => unreachable!("a boundary that overflows is refused by the preview"),
                Err(_) => Some("MR-16: a repeat switch needs a playing repeat and no pending switch".into()),
            }
        } else if unplaced {
            Some("MR-16: burst overlaps an accepted booking".into())
        } else {
            self.tx[k]
                .book
                .record
                .accept(
                    start,
                    (!repeat).then_some(length),
                    now,
                    join_by,
                    horizon,
                    ezsdr_radio::staging::Receipt { generated: ezsdr_radio::staging::generated_weight(&waveform, channels as u64), now_k },
                )
                .err()
                .map(overlap_text)
        };
        self.settle_switches(k);
        if let Some(reason) = refusal {
            if let Some(late_by) = send_asap_late_by {
                self.emit_late_burst(k, late_by, at.time_point, now_tx, ezsdr_radio::payloads::TimeErrorOutcome::Refused, None)?;
            }
            self.refuse_burst(id, &reason, now)?;
            return Ok(());
        }
        if let Some(late_by) = send_asap_late_by {
            self.emit_late_burst(k, late_by, at.time_point, now_tx, ezsdr_radio::payloads::TimeErrorOutcome::SendAsap, Some(TimePoint::new(at.time_point.domain(), start)))?;
        }
        // MR-44: the burst is accepted; each of its channels' `gain_table` lookups is counted once, a Stop that cancels it later leaves the count.
        self.count_tx_lookups(&values, ratio);
        let (samples, clipped) = decoded;
        self.add_stat("tx_clipped", clipped);
        if let (Some(shared), Some(samples)) = (self.tx[k].plan.clone(), samples) {
            let channel_numbers: Vec<u16> =
                self.lines.line(Self::tx_key(k)).and_then(|line| line.plan.first()).map(|segment| segment.config.channels.iter().map(|number| number as u16).collect()).unwrap_or_default();
            shared.plan().admit((origin, clock_order, k, start), channel::Segment { origin, ratio, start, len: length, repeat, channels: channels as u16, channel_numbers, samples, end: None });
        }
        let held = HeldBurst {
            start,
            len: length,
            repeat,
            switch,
            id,
            open: BurstOpen {
                waveform_len: Some(waveform_len),
                waveform_hash: waveform.hash().map(ezsdr_kernel::hash::ContentHash::digest),
                late: (!matches!(policy, LateOutcome::OnTime {})).then_some(policy),
                requested_target: requested,
            },
            order: self.next_order,
            values,
            generation,
        };
        if let Some((_, ready, dur, prepare)) = replay_floor {
            // Uploads that ended by `now` cannot delay a later one, so they are dropped and the schedule stays the same (`replay::prune_uploads`).
            let device = self.tx_device(k);
            let mut uploads = self.device_uploads(device);
            ezsdr_radio::replay::prune_uploads(&mut uploads, now);
            self.set_device_uploads(device, &uploads);
            self.tx[k].uploads.push(Upload { order: held.order, ready, dur, prepare });
        }
        self.tx[k].book.book(held, end.flatten());
        self.starts.book(id);
        self.read_tx(k, now, "")?;
        self.next_order = self.next_order.saturating_add(1);
        if let Some(from) = switched_from {
            self.record_switch(from, id, length, start, now);
        }
        self.tx[k].book.play(repeat, id, start, length);
        Ok(())
    }

    /// MR-44: the transmit stages of one burst over its decoded samples; `None` when no channel of it has a stage (its samples stay as they were, bit for bit).
    /// A non-finite sample is a failed step, naming the stage (the last one, when only the cast back to f32 overflows).
    fn apply_tx_stages(&mut self, samples: Option<std::sync::Arc<[f32]>>, values: &[ChannelValues], burst: StageBurst) -> Result<Option<std::sync::Arc<[f32]>>, ModuleError> {
        use ezsdr_sim::stage::{Begin, Place, StageContext};
        // MR-44: after a stage failed no stage is called again, and only `cleanup` clears the latch.
        debug_assert!(!self.user_code_failed, "step refuses Actions while a stage has failed");
        let (Some(samples), Some(mode)) = (samples, self.channel.as_ref()) else { return Ok(None) };
        if values.iter().all(|value| mode.tx_chains.get(value.channel).is_none_or(Vec::is_empty)) {
            return Ok(None);
        }
        let root_rate = self.clocks.as_ref().expect("prepared clocks").nominal_rate(self.root.expect("prepared root")).map_err(|error| ModuleError::rejected(format!("MR-44: {error}")))?;
        let rate = root_rate.checked_div(burst.ratio).map_err(|error| ModuleError::rejected(format!("MR-44: {error}")))?;
        let at = RootInstant::of_sample(burst.origin, burst.ratio, burst.start);
        let mut out = samples.to_vec();
        self.user_code_failed = true;
        let mode = self.channel.as_ref().expect("checked above");
        for (position, value) in values.iter().enumerate() {
            let chain = &mode.tx_chains[value.channel];
            if chain.is_empty() {
                continue;
            }
            let place = Place::new(mode.fragment.clone(), Direction::Tx, value.channel as u16);
            let mut stages = Vec::with_capacity(chain.len());
            for (index, def) in chain.iter().enumerate() {
                let rng = SimRng::new(mode.seed, &format!("sim.stage/{}/tx/{}/{index}/{}", mode.fragment, value.channel, burst.start));
                let mut stage = def
                    .make_stage(StageContext::new(place.clone(), rng))
                    .map_err(|text| ModuleError::rejected(format!("MR-44: sim.radios.{}.tx.{}.stages[{index}] ({}): {text}", mode.fragment, value.channel, def.model)))?;
                stage.begin(&Begin::new(Why::Burst, at, rate, value.frequency_hz, value.gain_db));
                stages.push(stage);
            }
            use ezsdr_sim::stage::Iq;
            let sample = |n: usize| (n * burst.channels + position) * 2;
            let mut buffer: Vec<Iq> = (0..burst.length).map(|n| Iq { re: f64::from(out[sample(n)]), im: f64::from(out[sample(n) + 1]) }).collect();
            let named = |index: usize| ModuleError::rejected(format!("MR-44: sim.radios.{}.tx.{}.stages[{index}] ({}) gave a non-finite sample", mode.fragment, value.channel, chain[index].model));
            // MR-44: a `fir` takes the whole burst; the stages between two of them run chunk by chunk.
            let mut from = 0;
            while from < chain.len() {
                if let Some(fir) = chain[from].fir() {
                    fir.apply(radios::rate_key(rate), value.frequency_hz, burst.repeat, &mut buffer);
                    if !finite(&buffer) {
                        return Err(named(from));
                    }
                    from += 1;
                } else {
                    let to = chain[from..].iter().position(|def| def.fir().is_some()).map_or(chain.len(), |next| from + next);
                    run_chain(&mut stages[from..to], &mut buffer, burst.repeat).map_err(|index| named(from + index))?;
                    from = to;
                }
            }
            for (n, value) in buffer.iter().enumerate() {
                let (re, im) = (value.re as f32, value.im as f32);
                if !re.is_finite() || !im.is_finite() {
                    return Err(named(chain.len() - 1));
                }
                out[sample(n)] = re;
                out[sample(n) + 1] = im;
            }
        }
        self.user_code_failed = false;
        Ok(Some(out.into()))
    }

    /// MR-44: the built-ins' lookups of an accepted burst, per channel, that fell between grid points or outside them.
    fn count_tx_lookups(&mut self, values: &[ChannelValues], ratio: Rational) {
        let Some(mode) = self.channel.as_ref() else { return };
        let root_rate = self.clocks.as_ref().expect("prepared clocks").nominal_rate(self.root.expect("prepared root")).expect("the root has a rate");
        let rate = radios::rate_key(root_rate.checked_div(ratio).expect("the stream's rate came from this ratio"));
        let (mut interpolated, mut outside) = (0u64, 0u64);
        for value in values {
            for built_in in mode.tx_chains.get(value.channel).into_iter().flatten().filter_map(|def| def.built_in.as_ref()) {
                match built_in.class(rate, value.frequency_hz, value.gain_db) {
                    radios::Class::Interpolated => interpolated += 1,
                    radios::Class::Outside => outside += 1,
                    radios::Class::Exact => {}
                }
            }
        }
        self.add_stat("impairment_interpolated", interpolated);
        self.add_stat("impairment_outside", outside);
    }

    /// RM-13: a switch accepted at `now` is a row of the `switches` section, `pending` until it is settled.
    fn record_switch(&mut self, from: Playing, id: ActionId, new_period: i64, boundary: i64, now: i64) {
        let row = SwitchRecord {
            action_id: id,
            predecessor: from.id,
            selected_at: TimePoint::new(self.root.expect("prepared root"), now),
            old_period: from.period,
            new_period,
            boundary,
            outcome: "pending",
        };
        if self.push_row("switches", RowKey::kind("switch"), serde_json::to_value(row).expect("switch section row")).is_kept() {
            self.records.newest_kept_switch = Some(self.records.newest_kept_switch.map_or(id, |kept| kept.max(id)));
        }
    }

    /// RM-13: writes the outcome of every switch the stream's record settled since the last call into its row.
    fn settle_switches(&mut self, k: usize) {
        let settled = self.tx[k].book.record.take_settled();
        // RM-42: the outcome is counted where it is decided, whether or not its row was kept.
        for s in &settled {
            let name = match s.outcome {
                ezsdr_radio::staging::SwitchOutcome::Applied => "tx_switches_applied",
                ezsdr_radio::staging::SwitchOutcome::Cancelled => "tx_switches_cancelled",
                ezsdr_radio::staging::SwitchOutcome::Uncertain => "tx_switches_uncertain",
            };
            // A loss before the boundary re-settles the switch a Stop applied (RM-37): its count moves, so the counters sum to the switches settled.
            if let Some((_, old)) = self.records.last_switch.insert(k, (s.id, name)).filter(|(id, _)| *id == s.id) {
                self.sub_stat(old);
            }
            self.add_stat(name, 1);
        }
        if let Some(serde_json::Value::Array(rows)) = self.instance.sections.get_mut(&section("switches")) {
            write_settled(rows, settled, self.records.newest_kept_switch);
        }
    }

    /// RM-37: applies each taken switch whose boundary device time `u` has reached, in every transmit stream, and settles its row.
    /// `advance` calls it after the step's faults and bursts, so a loss or Stop before a boundary cancels the switch first (`halt`).
    fn settle_switches_to(&mut self, u: i64) {
        for k in 0..self.tx.len() {
            if let Some((ratio, origin)) = self.tx_now(k).map(|clock| (clock.handle.root_ticks_per_tick(), clock.origin)) {
                if let Some(now_k) = time::k_at_or_after(origin, ratio, u) {
                    self.tx[k].book.advance(now_k);
                    if let Some(domain) = self.tx_now(k).map(|clock| clock.domain) {
                        self.prune_at_risk(domain, now_k);
                    }
                }
            }
            self.settle_switches(k);
        }
    }

    fn emit_tx_until(&mut self, k: usize, until: i64, extra_cut: Option<i64>) -> Result<bool, ModuleError> {
        let mut progressed = false;
        while let Some(open) = self.tx[k].book.open.as_ref() {
            let Some((ratio, origin, domain)) = self.tx_now(k).map(|clock| (clock.handle.root_ticks_per_tick(), clock.origin, clock.domain)) else {
                break;
            };
            let Some(block) = self.tx_block(k, extra_cut) else { break };
            let stop = block.next.saturating_add(block.wanted);
            let last = time::v_after(origin, ratio, stop - 1).ok_or_else(|| ModuleError::rejected("MR-15: transmit time overflow"))?;
            if last > until {
                break;
            }
            let next = open.next;
            let first = open.first;
            let burst_open = open.booking.open;
            let len = u32::try_from(stop - next).map_err(|_| ModuleError::rejected("MR-15: transmit block length overflow"))?;
            let channels = self.effective_stream_channels(Direction::Tx, k) as u16;
            let ends = block.ends_waveform(block.wanted) || block.ends_at_held(block.wanted);
            let flags = (if first { BlockFlags::START_OF_BURST } else { BlockFlags::NONE }) | if ends { BlockFlags::END_OF_BURST } else { BlockFlags::NONE };
            let mut header = BlockHeader::new(TimePoint::new(domain, next), len, channels, Direction::Tx, ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("cf32"));
            header.flags = flags;
            let tracker_result = self.tx[k].tracker.as_mut().expect("tracker").on_block(&header, first.then_some(burst_open));
            match tracker_result {
                Ok(BurstStep::Ended { record }) => self.record_burst(k, record),
                Ok(BurstStep::Discontinuity { closed, then_ended, .. }) => {
                    self.record_burst(k, closed);
                    if let Some(record) = then_ended {
                        self.record_burst(k, record);
                    }
                    self.reject_action_at(None, "tx_burst", "MR-15: the burst's blocks were not contiguous", until)?;
                }
                Ok(BurstStep::Started | BurstStep::Continued) => {}
                Err(error) => {
                    // CH-9, INFERRED: a reserved sequence never reaches a refusal, so the cut at `next` (which may lie before the round) is not one a window reads past.
                    debug_assert!(self.channel.is_none(), "CH-9: a refused block cuts the plan at `next`");
                    self.reject_action_at(None, "tx_burst", &format!("MR-15: {error}"), until)?;
                    self.end_open_segment(k, next);
                    if let Some(record) = self.tx[k].tracker.as_mut().and_then(BurstTracker::stop) {
                        self.record_burst(k, record);
                    }
                    self.tx[k].device.close();
                    self.tx[k].book.end_open(DeviceEnd::Keep);
                    break;
                }
            }
            if self.tx[k].device.on_tx_block(&header).is_err() {
                let payload = serde_json::to_value(ezsdr_radio::payloads::TimeErrorPayload {
                    cause: ezsdr_radio::payloads::TimeErrorCause::UnclosedBurst,
                    outcome: ezsdr_radio::payloads::TimeErrorOutcome::Refused,
                    late_by_ns: None,
                    target: header.first_sample_time,
                    resumes_at: None,
                    starts_at: None,
                })
                .expect("device error payload");
                self.emit_event(&self.tx[k].path, ezsdr_radio::kinds::TIME_ERROR, Severity::Error, payload, header.first_sample_time)?;
                // CH-9, INFERRED: as for MR-15 above.
                debug_assert!(self.channel.is_none(), "CH-9: a device refusal cuts the plan at `next`");
                self.record_rejected_action("tx_burst", "MR-24: the device rejected an unclosed burst", until);
                self.end_open_segment(k, next);
                if let Some(record) = self.tx[k].tracker.as_mut().and_then(BurstTracker::stop) {
                    self.record_burst(k, record);
                }
                self.tx[k].device.close();
                self.tx[k].book.end_open(DeviceEnd::Keep);
                progressed = true;
                break;
            }
            self.add_stat("tx_blocks", 1);
            progressed = true;
            // MR-15: the block is the device's whole result; the book advances the burst, and its last block ends it.
            let block = i64::from(len);
            let id = self.tx[k].book.issue(TxSend { count: block, device_count: block, ends });
            self.tx[k].book.complete(id, Outcome::Accepted(block), None);
            self.burst_started(k)?;
            if ends {
                self.tx[k].device.close();
            }
        }
        Ok(progressed)
    }

    /// RM-46: ends the segment of the one `start_rx` that `params` name. Where that segment begins or was to begin, while the line holds it and something reads the stream; or why this is refused.
    fn stop_rx(&mut self, node: Option<&ResourceId>, params: &BTreeMap<ezsdr_kernel::spec::Key, Value>, timed: bool, now: i64) -> Result<Result<Option<i64>, String>, ModuleError> {
        let Addressed::Stream { direction: Direction::Rx, k } = self.addressed(node) else {
            return Ok(Err("Action `command` is not supported by MockRadio".to_owned()));
        };
        let start = match ezsdr_radio::stop_rx_start(params, timed) {
            Ok(start) => start,
            Err(why) => return Ok(Err(why)),
        };
        self.rx_replay_release(now)?;
        let stop = Item { e: now, seq: self.arrival(), ready: now, delivered: None, refused: false, kind: Kind::Stop };
        let linked = self.rx[k].linked();
        let booked = self.rx[k].actions.iter().find(|(_, action)| **action == start).map(|(seq, _)| *seq);
        // Read first: afterwards the plan no longer holds a start that had not begun.
        let line = self.lines.line(Self::rx_key(k)).filter(|_| linked);
        let origin = line.and_then(|line| line.plan.iter().find(|segment| booked.is_some() && segment.by == booked)).map(|segment| segment.origin);
        let ended = match booked {
            Some(seq) => self.lines.stop_start(Self::rx_key(k), seq, stop),
            None => Ok(!self.rx[k].ran_out.contains(&start)),
        };
        Ok(match ended {
            // A stream without a link records nothing, so none of its starts is refused as recorded.
            Ok(ended) if ended || !linked => Ok(origin),
            Ok(_) => Err(ezsdr_radio::RAN_TO_ITS_END.to_owned()),
            Err(error) => Err(format!("RM-25: {error}")),
        })
    }

    /// MR-18, RM-21: a receive channel's frequency, gain or antenna is staged for the next `start_rx` of its
    /// stream when the stream is not streaming, and refused with the cause otherwise (the Kernel refuses a
    /// classless key first; the refusal of one here is the Provider's own guard for a harness that calls it directly).
    fn handle_update(&mut self, id: ActionId, node: Option<&ResourceId>, key: ezsdr_kernel::spec::Key, value: Value, has_at: bool, now: i64) -> Result<(), ModuleError> {
        // RM-21: a channel's setting is the radio's; what changes is what `key` says.
        let addressed = self.addressed(node);
        if matches!(addressed, Addressed::Other) {
            return self.reject_action_at(Some(id), "update_parameter", "MR-18: the target is not this device", now);
        }
        if let Some(why) = ezsdr_radio::stream_setting_refusal(&self.resource, &addressed).filter(|_| !has_at) {
            return self.reject_action_at(Some(id), "update_parameter", &format!("MR-18: {why}"), now);
        }
        let lines = &self.lines;
        let tx = &self.tx;
        match self.staging.set(&key, value, has_at, now, |k| lines.line(Self::rx_key(k as usize)).is_some_and(Line::streaming), |k| tx.get(k as usize).and_then(|stream| stream.book.record.until())) {
            Ok(()) => Ok(()),
            Err(refusal) => self.reject_action_at(Some(id), "update_parameter", &format!("MR-18: {}", refusal.reason()), now),
        }
    }

    /// The step's ordered loop up to `u` (RM-25, MR-20): every stream's receive segment
    /// beginnings, then faults and held bursts by instant and arrival, then the untimed tunes of
    /// the instant (MR-34), the streams emitted up to each.
    fn advance(&mut self, u: i64) -> Result<bool, ModuleError> {
        debug_assert!(self.tx.iter().all(|stream| !stream.book.list.unread()), "advance runs with every receipt read");
        let mut progressed = false;
        loop {
            let mut candidates: Vec<(i64, u8, u64, WorkKind)> = Vec::new();
            // MR-44: after a stage failed, no receive work is queued: a fault, a segment beginning or a tune would publish or change what the failed stage left unfinished.
            if self.started && !self.user_code_failed {
                candidates.extend(self.faults.iter().enumerate().filter(|(_, fault)| fault.fires()).map(|(index, fault)| (fault.tick, 1, fault.order, WorkKind::Fault { index })));
                for k in 0..self.rx.len() {
                    if let Some(segment) = self.rx_next_segment(k) {
                        candidates.push((segment.origin, 0, 0, WorkKind::RxBegin { stream: k, origin: segment.origin }));
                    }
                }
            }
            // MR-34: an untimed tune comes after the instant's faults and held bursts (rank 2). The
            // pushes into each `channel::Timeline` are then in instant order, which
            // `channel::Timeline::at` relies on. On a deterministic channel an untimed tune leaves its
            // stream's phases as they are; otherwise it redraws them (MR-34). MA-30 does not order an instant's Actions before the loop passes that
            // instant.
            if self.started && !self.user_code_failed {
                for k in 0..self.rx.len() {
                    if let Some(key) = self.tune_next(k) {
                        candidates.push((key.0, 2, tune_order(k), WorkKind::Tune { stream: k, key }));
                    }
                }
            }
            for k in 0..self.tx.len() {
                candidates.extend(self.opening_tick(k).map(|tick| (tick, 0, 0, WorkKind::Begun { stream: k })));
                candidates.extend(self.tx[k].book.list.held.iter().filter_map(|(start, burst)| {
                    let clock = self.tx_now(k)?;
                    // shortcut: a held burst opens at the last root tick at or before its first sample, which comes after the previous sample only while a sample spans a whole root tick (true on the 1 GHz root for every rate the Mock accepts), upgrade by opening on the sample's rational instant when a slower root is declared.
                    let tick = time::v_floor(clock.origin, clock.handle.root_ticks_per_tick(), *start)?;
                    Some((tick, 1, burst.order, WorkKind::HeldBurst { stream: k, start: *start }))
                }));
            }
            candidates.sort_by_key(|(tick, rank, order, _)| (*tick, *rank, *order));
            let Some((tick, _, _, kind)) = candidates.first().copied() else {
                break;
            };
            if tick > u {
                break;
            }
            if self.started {
                // MR-46: a segment's cut settles first (its readout exists then), and the readout blocks that fell due by `tick` go out before what happens at `tick`.
                for k in 0..self.rx.len() {
                    self.emit_rx_until(k, tick)?;
                }
                progressed |= self.deliver_readouts(tick)?;
                for k in 0..self.tx.len() {
                    self.emit_tx_until(k, tick, None)?;
                }
            }
            match kind {
                WorkKind::Fault { index } => match self.faults[index].entry.fault {
                    // The instance's faults cut the lowest-numbered receive stream running
                    // at their instant (RM-29, MR-21).
                    FaultKind::RxOverflow | FaultKind::RxSequenceError => match self.faulted_rx_stream(index)? {
                        Some(k) => self.apply_rx_fault(k, index)?,
                        None => {
                            self.faults[index].resolved = true;
                            self.record_fault(index, 0);
                        }
                    },
                    FaultKind::DeviceLost => {
                        // MR-20: the blocks before `f` are out; the device stops at `f` as an
                        // `abort` would there, the receive stream cut at `f`, and the step fails.
                        self.faults[index].applied = true;
                        self.faults[index].resolved = true;
                        self.record_fault(index, 0);
                        self.device_lost_reported = true;
                        let seq = self.faults[index].order;
                        // RM-44: taken before the Stop's cancellations, which would answer `not_started`. Inside `stop` the Kernel tells no loss, so `stop` answers.
                        if !self.stopping {
                            self.lost_starts = self.starts.lose();
                        }
                        self.stop_at(StopMode::Abort, tick, DEVICE_LOST, seq, ezsdr_radio::CancelReason::Loss)?;
                        // KC-30: the Kernel tells the loss after this step fails, so the answers wait for one more step at this instant.
                        if let (false, Some(time), Some(root)) = (self.lost_starts.is_empty(), self.time.clone(), self.root) {
                            let now = time.now(root).map_err(|error| self.reject(format!("MR-20: {error}")))?;
                            self.wakeup = Some(time.schedule(now, Box::new(|_| {})).map_err(|error| self.reject(format!("MR-20: {error}")))?);
                        }
                        return Err(ModuleError { kind: ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost, message: DEVICE_LOST.to_owned(), detail: serde_json::Value::Null });
                    }
                },
                WorkKind::Begun { stream } => self.burst_started(stream)?,
                WorkKind::HeldBurst { stream, start } => {
                    if let Some(held) = self.tx[stream].book.list.held.remove(&start) {
                        self.open_held(stream, held)?;
                    }
                }
                WorkKind::RxBegin { stream, origin } => match self.rx_next_segment(stream).filter(|segment| segment.origin == origin) {
                    Some(segment) => {
                        // RM-3, MR-46: a receive Replay's first segment is not at T0, so it takes the clock `prepare` declared when it begins.
                        let declared = self.rx[stream].clock.clone().filter(|_| !self.rx[stream].begun && self.profile.rx_replay().is_some());
                        self.rx_begin(stream, segment, declared)?
                    }
                    None => self.rx[stream].from = origin.saturating_add(1),
                },
                WorkKind::Tune { stream, key } => {
                    self.tune(stream, key, tick);
                    continue;
                }
            }
            progressed = true;
        }
        self.settle_switches_to(u);
        if self.started {
            for k in 0..self.rx.len() {
                progressed |= self.emit_rx_until(k, u)?;
            }
            progressed |= self.deliver_readouts(u)?;
            for k in 0..self.tx.len() {
                progressed |= self.emit_tx_until(k, u, None)?;
            }
            for k in 0..self.rx.len() {
                self.rx_settle(k, u)?;
            }
            self.prune_rx(u);
        }
        self.release_and_retire(u);
        // Before the wakeups: a start that ended here wakes nothing.
        self.sweep_starts()?;
        self.schedule_wakeup()?;
        Ok(progressed)
    }

    /// RM-25, #145: at the end of a step, after its receive streams settled, every receive line forgets what takes effect before `u`, and the snapshots of the commands no planned segment names go
    /// with it. A segment handed back has begun and settled (its row, if any, was written by then, MR-27); nothing asks for it again: later bookings take effect at or after `u`, MockRadio refuses
    /// none, and a settled segment keeps its cut (`Rx.ended`).
    fn prune_rx(&mut self, u: i64) {
        for k in 0..self.rx.len() {
            let key = Self::rx_key(k);
            if self.lines.line(key).is_none() {
                continue;
            }
            for segment in self.lines.prune_stream(key, u).iter().filter(|segment| segment.ends_at_bound()) {
                let action = segment.by.and_then(|seq| self.rx[k].actions.get(&seq)).copied();
                self.rx[k].ran_out.extend(action);
            }
            if let Some(line) = self.lines.line(key) {
                self.rx[k].snapshots.retain(|seq, _| line.names(*seq));
                self.rx[k].limits.retain(|seq, _| line.names(*seq));
                self.rx[k].asked.retain(|seq, _| line.names(*seq));
                self.rx[k].actions.retain(|seq, _| line.names(*seq));
            }
        }
    }

    /// MR-32, MR-33: drops the transmit segments and folds the transmit timelines that the medium's horizons make unreachable. A radio without transmit streams has nothing to drop. The horizons are
    /// read before the plan's lock is taken (CH-8). A lost radio still runs it: its receivers published `Never`, but the receivers of its transmissions read on.
    fn reclaim_tx(&self) {
        let (Some(mode), Some(shared)) = (self.channel.as_ref(), self.tx.iter().find_map(|stream| stream.plan.clone())) else { return };
        let channels = shared.plan().channel_models.len();
        let horizons: Vec<ezsdr_sim::channel::Floor> = (0..channels).map(|channel| mode.medium.horizon(&mode.fragment, channel as u16)).collect();
        shared.plan().retire(&horizons);
        shared.plan().fold(&horizons);
    }

    /// CH-12, MR-35: publishes what this radio's receive side may still read, and drops the transmit segments that promise makes unreachable (MR-32). Runs once at the end of
    /// `advance(u)`, after every block up to `u` has been emitted and settled; with `reclaim_tx` in a lost radio's later steps, the only places a segment is retired. A radio that is not started has promised nothing.
    fn release_and_retire(&mut self, u: i64) {
        let (Some(mode), true) = (self.channel.as_ref(), self.started) else { return };
        let delay = mode.rx_channels.iter().map(|model| model.path_delay_samples).max().unwrap_or(0);
        let delay = i64::from(mode.window).saturating_add(delay);
        let streams: Vec<(usize, channel::RxCursor)> = self
            .rx
            .iter()
            .enumerate()
            .filter(|(_, stream)| stream.linked())
            .filter_map(|(k, stream)| {
                let ratio = stream.clock.as_ref()?.root_ticks_per_tick();
                Some(match stream.running.as_ref().filter(|rx| !rx.ended).filter(|rx| rx.recorded_to.is_none()) {
                    Some(rx) => (k, channel::RxCursor { origin: rx.origin, ratio, next: Some(rx.next) }),
                    None => (k, channel::RxCursor { origin: 0, ratio, next: None }),
                })
            })
            .collect();
        let cursors: Vec<channel::RxCursor> = streams.iter().map(|(_, cursor)| channel::RxCursor { origin: cursor.origin, ratio: cursor.ratio, next: cursor.next }).collect();
        mode.medium.release(&mode.fragment, channel::read_floor(&cursors, u, delay));
        self.reclaim_tx();
        // MR-33: each receive channel's timelines fold at its own stream's next read (CH-12 does not apply: they are local).
        let sets: Vec<(timeline::Channels, RootInstant)> = streams.iter().map(|(k, cursor)| (self.stream_set(Direction::Rx, *k, &self.config).0, cursor.next_read(u))).collect();
        if let Some(mode) = self.channel.as_mut() {
            for (channels, horizon) in sets {
                for number in channels.iter() {
                    if let Some(model) = mode.rx_channels.get_mut(number as usize) {
                        model.fold_to(horizon);
                    }
                }
            }
        }
    }
}

fn rm25(error: ezsdr_kernel::time::TimeError) -> ModuleError {
    ModuleError::rejected(format!("RM-25: {error}"))
}

/// The key the instance's lines hold a stream under (RM-29).
fn stream_key(direction: Direction, k: usize) -> StreamKey {
    (direction, k as u32)
}

/// The order of the untimed tunes at one instant, among themselves: by stream number.
/// `advance` takes them after the receive segment beginnings, the faults and the held bursts of
/// the same instant (rank 2).
fn tune_order(k: usize) -> u64 {
    k as u64 + 1
}

fn num_config(config: &BTreeMap<ezsdr_kernel::spec::Key, Value>, name: &str) -> f64 {
    let key = ezsdr_kernel::spec::Key::parse(name).expect("radio key");
    match config.get(&key).and_then(Value::as_scalar) {
        Some(Scalar::Num(value)) => value.get(),
        Some(Scalar::Int(value)) => *value as f64,
        _ => 0.0,
    }
}

/// MR-44: resolves one stream-holding channel's delay, appends its `delays` row and counts a
/// missing measured rate once; a channel in no stream keeps its declared delay without a row.
fn apply_delay(table: Option<&radios::Delays>, key: Option<u64>, declared: i64, direction: &str, channel: usize, rows: &mut Vec<serde_json::Value>, outside: &mut u64) -> i64 {
    let Some(key) = key else { return declared };
    let (applied, source, is_outside) = radios::delay(table, key, declared);
    if is_outside {
        *outside += 1;
    }
    rows.push(serde_json::json!({
        "direction": direction,
        "channel": channel,
        "rate_hz": key,
        "declared": declared,
        "applied": applied,
        "source": match source {
            Source::Measured => "measured",
            Source::Declared => "declared",
        },
    }));
    applied
}

/// The sample a burst record ends at in the sample clock `domain`, if it is a record of that clock.
fn end_in(record: &BurstRecord, domain: ClockDomainId) -> Option<i64> {
    (record.target.domain() == domain).then(|| record.target.ticks_in(domain).ok()).flatten().map(|target| target.saturating_add(i64::try_from(record.samples).unwrap_or(i64::MAX)))
}

/// The row lists RM-42 bounds, by section name.
const LISTS: [&str; 5] = ["bursts", "faults", "rejected", "segments", "switches"];

/// One of a MockRadio instance's eleven Manifest sections, `ezsdr.radio.mock.<suffix>`; the
/// Kernel files it under the instance's source root (MR-27, RS-39).
fn section(suffix: &str) -> Namespace {
    Namespace::parse(&format!("ezsdr.radio.mock.{suffix}")).expect("module section")
}

impl Provider for MockRadio {
    fn instance(&self) -> &ProviderInstance {
        &self.instance
    }

    fn coerce(&self, request: &Requested) -> Result<CoerceReport, ModuleError> {
        self.profile.coerce(&self.instance.id, request)
    }

    fn prepare(&mut self, f: &Fragment, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        if self.prepare_called {
            return Err(self.reject("MR-7: prepare was already called"));
        }
        self.prepare_called = true;
        self.resource = f.id.to_string();
        if ctx.class != ExecutionClass::Simulation {
            return Err(ModuleError {
                kind: ezsdr_kernel::module_api::ModuleErrorKind::Unsupported,
                message: "MR-7: MockRadio requires the Simulation execution class".to_owned(),
                detail: serde_json::Value::Null,
            });
        }
        let requested = f.content.get("requested").cloned().ok_or_else(|| self.reject("MR-7: fragment has no requested configuration"))?;
        let requested: Requested = serde_json::from_value(requested).map_err(|error| self.reject(format!("MR-7: invalid Requested: {error}")))?;
        let report = self.coerce(&requested)?;
        if !report.rejected.is_empty() {
            return Err(self.reject(format!("MR-7: rejected requests: {}", report.rejected.iter().map(|r| format!("{} ({}): {}", r.key, r.requested, r.reason)).collect::<Vec<_>>().join("; "))));
        }
        let mut config = self.profile.defaults().clone();
        for (key, value) in report.applied {
            if self.is_configuration(&key) {
                config.insert(key, value);
            }
        }
        if f.instance != module_ref() || f.role != Role::Provider {
            return Err(self.reject("MR-7: fragment identity or role does not match this Provider"));
        }
        let root = ctx.time.primary_root();
        let root_rate = ctx.clocks.nominal_rate(root).map_err(|error| self.reject(format!("MR-7: {error}")))?;
        if root_rate.den() != 1 {
            return Err(ModuleError { kind: ezsdr_kernel::module_api::ModuleErrorKind::Unsupported, message: "MR-7: primary root rate is not an integer".to_owned(), detail: serde_json::Value::Null });
        }
        // MR-7, RM-29: one SampleClock per stream that holds a channel, declared on that
        // stream's own node; the stream's rate key serves MR-44's delay lookup.
        let mut rx_rate_keys: Vec<Option<u64>> = vec![None; self.profile.channel_count(Direction::Rx)];
        let mut tx_rate_keys: Vec<Option<u64>> = vec![None; self.profile.channel_count(Direction::Tx)];
        let mut rx_periods: Vec<Option<Rational>> = vec![None; self.profile.channel_count(Direction::Rx)];
        for k in 0..self.rx.len() {
            let (channels, rate) = self.stream_set(Direction::Rx, k, &config);
            if channels.is_empty() {
                continue;
            }
            let ratio = self.rate_ratio(root_rate, rate, "MR-7")?;
            let key = radios::rate_key(root_rate.checked_div(ratio).map_err(|error| self.reject(format!("MR-7: {error}")))?);
            for number in channels.iter() {
                rx_rate_keys[number as usize] = Some(key);
                rx_periods[number as usize] = Some(ratio);
            }
            let node = self.rx[k].node.clone();
            self.rx[k].clock = Some(ctx.clocks.declare_sample_clock(node, root, ratio).map_err(|error| self.reject(format!("MR-7: {error}")))?);
        }
        for k in 0..self.tx.len() {
            let (channels, rate) = self.stream_set(Direction::Tx, k, &config);
            if channels.is_empty() {
                continue;
            }
            let ratio = self.rate_ratio(root_rate, rate, "MR-7")?;
            let key = radios::rate_key(root_rate.checked_div(ratio).map_err(|error| self.reject(format!("MR-7: {error}")))?);
            for number in channels.iter() {
                tx_rate_keys[number as usize] = Some(key);
            }
            let node = self.tx[k].node.clone();
            // RM-15: the stream's record learns its closed short burst gap with its clock (the rate is fixed for the Run, RM-27).
            self.tx[k].book.record.arm(ezsdr_radio::staging::closed_short_gap(root_rate.num(), ratio.num(), ratio.den()));
            self.tx[k].book.record.limit(self.tx_booked_bytes);
            self.tx[k].clock = Some(ctx.clocks.declare_sample_clock(node, root, ratio).map_err(|error| self.reject(format!("MR-7: {error}")))?);
        }
        // MR-7, RM-29: every attached link is this fragment's, on one of its receive
        // streams' views (`rx<k>`, `rx<k>_sc16`); a stream's links are its own, so the
        // one-Block-link rule (RM-38) holds for each stream, across both views.
        let mut links: Vec<Vec<std::sync::Arc<dyn DataLink>>> = vec![Vec::new(); self.rx.len()];
        let mut links16: Vec<Vec<std::sync::Arc<dyn DataLink>>> = vec![Vec::new(); self.rx.len()];
        for attached in &ctx.links {
            let Some((port, view)) = channels::rx_view_of(attached.port.as_str(), self.rx.len()) else {
                return Err(self.reject("MR-7: only this fragment's rx port may be attached"));
            };
            if attached.component != f.id {
                return Err(self.reject("MR-7: only this fragment's rx port may be attached"));
            }
            match &attached.endpoint {
                Endpoint::StreamOut(link) => match view {
                    channels::RxView::Cf32 => links[port].push(link.clone()),
                    channels::RxView::Sc16 => links16[port].push(link.clone()),
                },
                _ => return Err(self.reject("MR-7: rx must attach to a StreamOut link")),
            }
        }
        for (cf32, sc16) in links.iter().zip(&links16) {
            if let Some(reason) = ezsdr_radio::rx_link::refusal(&cf32.iter().chain(sc16).map(|link| link.policy()).collect::<Vec<BackPressure>>()) {
                return Err(self.reject(reason));
            }
        }
        let seed = ezsdr_sim::seed(&ctx.environment).map_err(|error| self.reject(format!("MR-7: {error}")))?;
        let mut faults = Vec::new();
        for (order, entry) in ezsdr_sim::faults(&ctx.environment).map_err(|error| self.reject(format!("MR-7: {error}")))?.into_iter().filter(|fault| fault.target == f.id).enumerate() {
            let offset = i64::try_from(entry.at_ns).map_err(|_| self.reject("MR-20: fault offset overflow"))?;
            let tick = time::ns_to_v(&ctx.clocks, root, offset).map_err(|error| self.reject(format!("MR-20: {error}")))?;
            faults.push(ScheduledFault { tick, entry, applied: false, resolved: false, order: order as u64 });
        }
        let radios_spec = radios::read(&ctx.environment, &self.stages).map_err(|error| self.reject(format!("MR-7: {error}")))?;
        let radio_spec = radios_spec.as_ref().and_then(|spec| spec.radios.get(&f.id));
        let sim_radios: Vec<Ident> = radios_spec.as_ref().map(|spec| spec.radios.keys().cloned().collect()).unwrap_or_default();
        let channel_mode = match ezsdr_sim::channel::read(&ctx.environment).map_err(|error| self.reject(format!("MR-7: {error}")))? {
            None => {
                if radio_spec.is_some() {
                    return Err(self.reject(format!("MR-44: sim.radios.{} needs sim.channel, which this Run does not have", f.id)));
                }
                None
            }
            Some(spec) => {
                let (rx_max, tx_max) = (self.profile.channel_count(Direction::Rx) as i64, self.profile.channel_count(Direction::Tx) as i64);
                if let Some(radio) = radio_spec {
                    if let Some(number) = radio.tx.keys().copied().find(|number| i64::from(*number) >= tx_max) {
                        return Err(self.reject(format!("MR-44: sim.radios.{}.tx.{number}: the layout has {tx_max} transmit channels", f.id)));
                    }
                    if let Some(number) = radio.rx.keys().copied().find(|number| i64::from(*number) >= rx_max) {
                        return Err(self.reject(format!("MR-44: sim.radios.{}.rx.{number}: the layout has {rx_max} receive channels", f.id)));
                    }
                }
                let (tx_chains, rx_stages) = self.make_stages(&f.id, radio_spec, seed, tx_max as usize, rx_max as usize)?;
                let medium = self.medium.clone().ok_or_else(|| self.reject("MR-31: the environment declares sim.channel, but this instance has no medium"))?;
                if self.selector.rx_test_pattern != "zero" {
                    return Err(self.reject("MR-31: a channel-coupled Mock takes no receive test pattern"));
                }
                if let Some(coupling) = spec.couplings.iter().find(|c| (c.tx == f.id && i64::from(c.tx_channel) >= tx_max) || (c.rx == f.id && i64::from(c.rx_channel) >= rx_max)) {
                    let max = if coupling.tx == f.id && i64::from(coupling.tx_channel) >= tx_max { tx_max } else { rx_max };
                    return Err(self.reject(format!("MR-31: a coupling {} -> {} names a channel beyond this profile's {max}", coupling.tx, coupling.rx)));
                }
                let front_end = match radio_spec.and_then(|radio| radio.frontend.as_ref()) {
                    Some(front_end) => Some(self.make_front_end(&f.id, front_end, &spec, seed, &tx_rate_keys, tx_max, rx_max)?),
                    None => None,
                };
                let lookback = front_end.as_ref().map(|joined| joined.window);
                let mut lo = SimRng::new(seed, &format!("{}/lo", self.selector_id()));
                let mut phases = |direction, count: usize| {
                    (0..count)
                        .map(|number| {
                            let (behavior, _) = self.profile.channel_model_terms(direction, number);
                            if behavior != "deterministic" { channel::lo_phase(&mut lo) } else { 0.0 }
                        })
                        .collect::<Vec<_>>()
                };
                let rx_phase = phases(Direction::Rx, rx_max as usize);
                let tx_phase = phases(Direction::Tx, tx_max as usize);
                let mut delay_rows = Vec::new();
                let mut outside = 0u64;
                let rx_channels = (0..rx_max as usize)
                    .map(|number| {
                        let side = "rx";
                        let (behavior, delay) = self.profile.channel_model_terms(Direction::Rx, number);
                        let table = radio_spec.and_then(|radio| radio.rx.get(&(number as u16))).and_then(|channel| channel.rx_delay_samples.as_ref());
                        let applied = apply_delay(table, rx_rate_keys[number], delay, "rx", number, &mut delay_rows, &mut outside);
                        channel::RxChannelModel {
                            gain_db: channel::Timeline::new(num_config(&config, &ezsdr_radio::keys::channel(side, number as u32, "gain_db"))),
                            frequency_hz: channel::Timeline::new(num_config(&config, &ezsdr_radio::keys::channel(side, number as u32, "frequency_hz"))),
                            phase: channel::Timeline::new(rx_phase[number]),
                            phase_behavior: behavior.to_owned(),
                            path_delay_samples: applied,
                            frequency_shift_hz: radio_spec.and_then(|radio| radio.rx.get(&(number as u16))).map_or(0.0, |channel| channel.frequency_shift_hz),
                        }
                    })
                    .collect::<Vec<_>>();
                let tx_channels = (0..tx_max as usize)
                    .map(|number| {
                        let side = "tx";
                        let (behavior, delay) = self.profile.channel_model_terms(Direction::Tx, number);
                        let table = radio_spec.and_then(|radio| radio.tx.get(&(number as u16))).and_then(|channel| channel.loop_delay_samples.as_ref().or(channel.tx_delay_samples.as_ref()));
                        let applied = apply_delay(table, tx_rate_keys[number], delay, "tx", number, &mut delay_rows, &mut outside);
                        channel::ChannelModel {
                            gain_db: channel::Timeline::new(num_config(&config, &ezsdr_radio::keys::channel(side, number as u32, "gain_db"))),
                            frequency_hz: channel::Timeline::new(num_config(&config, &ezsdr_radio::keys::channel(side, number as u32, "frequency_hz"))),
                            phase: channel::Timeline::new(tx_phase[number]),
                            phase_behavior: behavior.to_owned(),
                            path_delay_samples: applied,
                            clock: None,
                            frequency_shift_hz: radio_spec.and_then(|radio| radio.tx.get(&(number as u16))).map_or(0.0, |channel| channel.frequency_shift_hz),
                        }
                    })
                    .collect::<Vec<_>>();
                let tx = channel::TxShared::new(channel::TxPlan { segments: BTreeMap::new(), channel_models: tx_channels, lookback });
                // One transmitter covers the instance's logical channels; segment membership
                // selects the owning stream at each instant (MR-32).
                // CH-15: each stream-holding receive channel declares the grid its samples sit on, the applied delay included.
                let declared = rx_channels
                    .iter()
                    .zip(&rx_periods)
                    .map(|(model, period)| period.map(|period| RxGrid { period, delay_samples: u64::try_from(model.path_delay_samples).expect("MR-44: an applied path delay is not negative") }))
                    .collect();
                let receive = Receive::Grids(declared);
                if let Some(joined) = front_end {
                    medium.join_with_front_end(&ctx.run, &f.id, &spec, seed, root_rate.num(), tx.clone(), joined, receive).map_err(|error| self.reject(format!("MR-31: {error}")))?;
                } else {
                    medium.join(&ctx.run, &f.id, &spec, seed, root_rate.num(), tx.clone(), receive).map_err(|error| self.reject(format!("MR-31: {error}")))?;
                }
                for stream in &mut self.tx {
                    stream.plan = Some(tx.clone());
                }
                self.instance.sections.insert(section("delays"), serde_json::json!(delay_rows));
                self.add_stat("impairment_outside", outside);
                Some(ChannelMode { medium, fragment: f.id.clone(), sim_radios, rx_channels, seed, tx_chains, rx_stages, window: lookback.unwrap_or(0), windows_written: false })
            }
        };
        if channel_mode.is_some() {
            self.instance.fidelity.rf = ezsdr_kernel::module_api::RfFidelity::ImpairmentModel;
        }
        self.channel = channel_mode;
        self.inputs = Some(ctx.inputs.clone());
        self.root = Some(root);
        self.clocks = Some(ctx.clocks);
        self.time = Some(ctx.time);
        // MR-37: `resolve` is control-path only (RS-33), so the handles are taken here;
        // the view refuses a source outside this instance's root (item 3).
        let EventSource::Node { node: source_root } = ctx.source else {
            return Err(self.reject("KC-8: a Provider's event source root is a node"));
        };
        let overflow = EventKind::parse(ezsdr_radio::kinds::RX_OVERFLOW).expect("declared radio event kind");
        for (k, (stream, stream16)) in links.into_iter().zip(links16).enumerate() {
            let path = self.rx[k].path.clone();
            let rx_node = source_root.child(&path).map_err(|error| self.reject(format!("MR-37: {error}")))?;
            self.rx[k].overflow = Some(ctx.events.resolve(&EventSource::Node { node: rx_node }, &overflow).map_err(|error| self.reject(format!("MR-37: {error}")))?);
            self.rx[k].links = stream;
            self.rx[k].links16 = stream16;
            self.rx[k].rng = Some(SimRng::new(seed, &format!("{}/{path}", self.selector_id())));
        }
        self.source_root = Some(source_root);
        self.events = Some(ctx.events);
        self.actions = Some(ctx.actions);
        self.faults = faults;
        self.next_order = self.faults.len() as u64;
        self.config = config.clone();
        self.staging = Staging::new(config.clone(), self.profile.channels());
        self.prepared = true;
        Ok(PrepareReport::new(config, report.coercions))
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        if !self.prepared {
            return Err(self.reject("MR-9: prepare must precede arm"));
        }
        if let Some(mode) = &self.channel {
            let missing = mode.medium.missing();
            if !missing.is_empty() {
                let names: Vec<&str> = missing.iter().map(Ident::as_str).collect();
                return Err(self.reject(format!("MR-31: the channel names {}, which did not join its medium", names.join(", "))));
            }
            let missing: Vec<&str> = mode.sim_radios.iter().filter(|name| !mode.medium.has_joined(name)).map(Ident::as_str).collect();
            if !missing.is_empty() {
                return Err(self.reject(format!("MR-44: sim.radios names {}, which did not join its medium", missing.join(", "))));
            }
        }
        let root = self.root.expect("prepared root");
        let time = self.time.as_ref().expect("prepared time");
        let clocks = self.clocks.clone().expect("prepared clocks");
        let now = time.now(root).and_then(|t| t.ticks_in(root)).map_err(|error| self.reject(format!("MR-9: {error}")))?;
        let latency = self.profile.timing().startup_latency_ns;
        self.sync_end =
            Some(now.checked_add(time::ns_to_v(&clocks, root, latency).map_err(|error| self.reject(format!("MR-9: {error}")))?).ok_or_else(|| self.reject("MR-9: synchronisation time overflow"))?);
        // RM-25, MR-9: each transmit stream's clock starts at the first lattice instant at
        // or after the arm instant (VE-4), and its line is booked.
        for k in 0..self.tx.len() {
            let stream = Self::tx_key(k);
            let (channels, rate) = self.stream_set(Direction::Tx, k, &self.config);
            let ratio = self.ratio(rate)?;
            let origin = timeline::lattice(now, ratio).map_err(|error| self.reject(format!("MR-9: {error}")))?;
            let line = self.line(Direction::Tx, k, origin, &self.config)?;
            let by = line.plan.first().and_then(|segment| segment.by);
            if let Some(handle) = self.tx[k].clock.clone() {
                let domain = clocks.register_sample_clock(&handle, origin).map_err(|error| self.reject(format!("MR-9: {error}")))?;
                self.tx[k].registered = Some(TxClock { handle, domain, origin, by, ended: false, row: None });
            }
            if let Some(plan) = self.tx[k].plan.clone() {
                let mut plan = plan.plan();
                for channel in channels.iter() {
                    plan.channel_models[channel as usize].clock = Some((origin, ratio));
                }
            }
            let current = self.tx[k].registered.is_some();
            self.lines.insert(stream, line);
            if let Some(segment) = self.lines.line(stream).and_then(|line| line.plan.first()).copied() {
                if current {
                    let row = self.layout_row(Direction::Tx, k, segment.origin, segment.by, segment.config.channels);
                    let row = self.push_segment_row(Direction::Tx, k, row);
                    if let Some(clock) = self.tx[k].registered.as_mut() {
                        clock.row = row;
                    }
                }
            }
            self.tx[k].tracker = self.tx_now(k).map(|clock| BurstTracker::new(clock.domain));
            self.tx[k].device = DeviceModel::new();
        }
        self.armed = true;
        Ok(())
    }

    fn start(&mut self, at: Option<TimePoint>) -> Result<(), ModuleError> {
        if !self.armed {
            return Err(self.reject("MR-11: arm must precede start"));
        }
        let root = self.root.expect("prepared root");
        let clocks = self.clocks.as_ref().expect("prepared clocks");
        let time = self.time.as_ref().expect("prepared time").clone();
        let now = time.now(root).and_then(|t| t.ticks_in(root)).map_err(|error| self.reject(format!("MR-11: {error}")))?;
        let target = match at {
            Some(at) => time::to_v(clocks, root, at).map_err(|error| self.reject(format!("MR-11: {error}")))?,
            None => now,
        };
        let sync_end = self.sync_end.unwrap_or(now);
        if target < sync_end {
            self.emit_event(
                "",
                ezsdr_radio::kinds::LATE_COMMAND,
                Severity::Warning,
                serde_json::to_value(ezsdr_radio::payloads::LateCommandPayload { requested: TimePoint::new(root, target), applied: None }).expect("late command payload"),
                TimePoint::new(root, now),
            )?;
            return Err(
                self.reject(format!("MR-11: the start at {target} precedes synchronisation at {sync_end}; the profile needs ezsdr.time.start_lead_ns ≥ {}", self.profile.timing().startup_latency_ns))
            );
        }
        let fault_offsets: Vec<i64> = self.faults.iter().map(|fault| fault.tick).collect();
        let fault_ticks: Vec<i64> = fault_offsets.iter().map(|offset| target.checked_add(*offset).ok_or_else(|| ModuleError::rejected("MR-20: fault time overflow"))).collect::<Result<_, _>>()?;
        // RM-21, RM-25: every receive stream with a link runs from T0, its first segment's
        // clock registered at its first block.
        for k in 0..self.rx.len() {
            if self.profile.rx_replay().is_some() {
                // MR-46, RM-25: a receive Replay's stream, linked or not, is off at T0: no segment, no Stop to book.
                let line = self.line(Direction::Rx, k, target, &self.config)?;
                self.lines.insert(Self::rx_key(k), line);
                continue;
            }
            if !self.rx[k].linked() {
                let line = self.line(Direction::Rx, k, target, &self.config)?;
                self.lines.insert(Self::rx_key(k), line);
                let seq = self.arrival();
                self.lines.book(Self::rx_key(k), Item { e: target, seq, ready: target, delivered: None, refused: false, kind: Kind::Stop }).map_err(rm25)?;
                continue;
            }
            let line = self.line(Direction::Rx, k, target, &self.config)?;
            let first = line.plan.first().copied();
            self.lines.insert(Self::rx_key(k), line);
            if let Some(segment) = first {
                self.rx_begin(k, segment, self.rx[k].clock.clone())?;
            }
        }
        for (fault, tick) in self.faults.iter_mut().zip(fault_ticks) {
            fault.tick = tick;
        }
        self.start_tick = Some(target);
        self.started = true;
        if let Err(error) = self.schedule_wakeup() {
            if let Some(handle) = self.wakeup.take() {
                time.cancel(handle);
            }
            self.started = false;
            self.start_tick = None;
            // A start that failed leaves no receive stream behind: the instance's lines are
            // rebuilt without the receive ones, and every transmit stream's line — inserted at
            // `arm`, before `start` — is put back. Nothing else is booked between `arm` and
            // `start`, so the rebuild drops nothing: a Session or Module Action is
            // refused unless the Run is Running (RS-18), and a scheduled UpdateParameter is
            // dispatched only after every `start` returns (KC-14, KC-17, KC-18).
            let tx_lines: Vec<(usize, Line)> = (0..self.tx.len()).filter_map(|k| self.lines.line(Self::tx_key(k)).cloned().map(|line| (k, line))).collect();
            self.lines = timeline::Lines::new();
            for (k, line) in tx_lines {
                self.lines.insert(Self::tx_key(k), line);
            }
            for k in 0..self.rx.len() {
                self.rx[k].running = None;
                self.rx[k].from = i64::MIN;
                self.rx[k].pool = None;
                self.rx[k].pool16 = None;
            }
            for (fault, offset) in self.faults.iter_mut().zip(fault_offsets) {
                fault.tick = offset;
            }
            return Err(error);
        }
        Ok(())
    }

    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        // A stage's panic is raised after the sweep, as every other way out comes through it.
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.stop_radio(mode)));
        let swept = self.sweep_starts();
        stopped.unwrap_or_else(|payload| std::panic::resume_unwind(payload)).and(swept)
    }

    fn cleanup(&mut self) {
        self.records.at_risk.clear();
        self.records.last_switch.clear();
        if self.root.is_some() {
            self.record_pending_faults();
        }
        if let (Some(time), Some(handle)) = (&self.time, self.wakeup.take()) {
            time.cancel(handle);
        }
        self.started = false;
        self.armed = false;
        self.prepared = false;
        self.actions = None;
        self.lines = timeline::Lines::new();
        let (rx, tx) = Self::streams(&self.profile, &self.instance.id);
        self.rx = rx;
        self.tx = tx;
        self.wakeup = None;
        self.faults.clear();
        self.clocks = None;
        self.time = None;
        self.events = None;
        self.source_root = None;
        self.root = None;
        self.channel = None;
        self.user_code_failed = false;
        self.ledger = Default::default();
        self.starts = AskedStarts::default();
        self.lost_starts.clear();
        self.stopping = false;
        self.step_at = 0;
        self.medium = None;
        self.inputs = None;
    }

    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        let stepped = self.step_radio(until);
        let swept = self.sweep_starts();
        stepped.and_then(|outcome| swept.map(|()| outcome))
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;

    fn held(start: i64) -> HeldBurst {
        HeldBurst { start, len: 1, repeat: false, switch: false, id: ActionId(start as u64), open: BurstOpen::default(), order: start as u64, values: Vec::new(), generation: 0 }
    }

    fn radio_with_reservations() -> (MockRadio, std::sync::Arc<channel::TxShared>, std::sync::Arc<ezsdr_kernel::event::EventCollector>) {
        let binding = Binding {
            module: module_ref().into(),
            selector: BTreeMap::from([
                (Ident::parse("id").unwrap(), Value::from("radio")),
                (Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")])),
                (Ident::parse("tx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")])),
            ]),
            profile: Some(x3xx::profile_ref().into()),
            feed: None,
        };
        let mut radio = MockRadio::from_binding(&binding).unwrap();
        let root = ClockDomainId::local(80);
        let source_root = ResourceId::parse("radio").unwrap();
        let clocks = std::sync::Arc::new(ClockRegistry::new());
        clocks
            .register(ezsdr_kernel::time::ClockDomain::root(root, Rational::new(200_000_000, 1).unwrap(), ezsdr_kernel::time::EpochRef::Arbitrary { set_by: "cancellation-test".to_owned() }))
            .unwrap();
        let stream = ResourceId::parse("radio/tx/s0").unwrap();
        let mut segments = BTreeMap::new();
        let (origin, by, start) = (0, None, 20);
        let handle = clocks.declare_sample_clock(stream.clone(), root, Rational::new(200, 1).unwrap()).unwrap();
        let domain = clocks.register_sample_clock(&handle, origin).unwrap();
        let registered = TxClock { handle, domain, origin, by, ended: false, row: None };
        segments.insert(
            (origin, by, 0, start),
            channel::Segment { origin, ratio: Rational::new(200, 1).unwrap(), start, len: 1, repeat: false, channels: 1, channel_numbers: vec![0], samples: vec![0.0f32, 0.0].into(), end: None },
        );
        let shared = channel::TxShared::new(channel::TxPlan { segments, channel_models: Vec::new(), lookback: None });
        let (mut registry, mut admission, mut kinds) =
            (ezsdr_kernel::module_api::ModuleRegistry::new(), ezsdr_kernel::binding::AdmissionCheckRegistry::new(), ezsdr_kernel::policy::EventKindRegistry::with_kernel_kinds());
        ezsdr_radio::register(&mut registry, &mut admission, &mut kinds).unwrap();
        let event_kinds = kinds.kinds();
        let source = EventSource::Node { node: source_root.clone() };
        let pairs: Vec<_> = event_kinds.iter().cloned().map(|kind| (source.clone(), kind)).collect();
        let events = std::sync::Arc::new(ezsdr_kernel::event::EventCollector::new(&pairs, &event_kinds, 4096, &ezsdr_kernel::policy::Policy::default()).decoding(&kinds));
        radio.root = Some(root);
        radio.source_root = Some(source_root);
        radio.clocks = Some(clocks);
        radio.events = Some(events.clone());
        radio.tx[0].clock = Some(registered.handle.clone());
        radio.tx[0].tracker = Some(BurstTracker::new(registered.domain));
        // As production arms a stream's record where its clock is registered: 1 MS/s on this 200 MHz root (RM-15).
        radio.tx[0].book.record.arm(ezsdr_radio::staging::closed_short_gap(200_000_000, 200, 1));
        radio.tx[0].registered = Some(registered);
        radio.tx[0].plan = Some(shared.clone());
        radio.tx[0].book.list.held.insert(20, held(20));
        (radio, shared, events)
    }

    /// #144: a segment that is missing (retired) is no error for the two writers that look one up by key.
    #[test]
    fn i144_u7_end_open_segment_and_cut_segments_with_a_missing_key() {
        let (mut radio, shared, _events) = radio_with_reservations();
        let held = radio.tx[0].book.list.held.remove(&20).expect("the fixture's held burst");
        radio.open_held(0, held).unwrap();
        assert!(radio.tx[0].book.open.is_some(), "the booking is open, so end_open_segment reaches its lookup");
        shared.plan().segments.clear();
        let before = radio.instance.sections.get(&section("bursts")).cloned();
        radio.cut_segments(0, 5);
        radio.end_open_segment(0, 5);
        assert!(shared.plan().segments.is_empty());
        assert_eq!(radio.instance.sections.get(&section("bursts")).cloned(), before);
    }

    #[test]
    fn mr_24_an_unclosed_burst_tells_no_lateness() {
        let (mut radio, _, events) = radio_with_reservations();
        let held = radio.tx[0].book.list.held.remove(&20).unwrap();
        radio.open_held(0, held).unwrap();
        // The device model still holds an earlier burst open, which the tracker does not know.
        let mut before =
            BlockHeader::new(TimePoint::new(radio.tx[0].registered.as_ref().unwrap().domain, 0), 1, 1, Direction::Tx, ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").unwrap());
        before.flags = BlockFlags::START_OF_BURST;
        radio.tx[0].device.on_tx_block(&before).unwrap();
        radio.emit_tx_until(0, 100_000, None).unwrap();
        let events = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!((&events[0].payload["cause"], events[0].payload.get("late_by_ns")), (&serde_json::json!("unclosed_burst"), None), "nothing was late: {events:?}");
    }

    #[test]
    fn a_cancelled_held_burst_releases_the_shared_reservation() {
        let (mut radio, shared, events) = radio_with_reservations();
        radio.stop_tx(0, 0, "MR-25: cancelled by stop", ezsdr_radio::CancelReason::Stop).unwrap();
        assert!(radio.tx[0].book.list.held.is_empty());
        assert!(shared.plan().segments.is_empty());
        let rows = radio.instance.sections[&section("rejected")].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows.iter().all(|row| row["reason"] == "MR-25: cancelled by stop"), "{rows:?}");
        assert!(events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED));
    }

    /// An `EventSink` that hands everything to the collector and records the route of each control emission: `None` for `emit_control`, the Action for `emit_answer`, and for `emit_refusal` the Action with the kind marked `refusal:`.
    struct RouteSink {
        inner: std::sync::Arc<ezsdr_kernel::event::EventCollector>,
        routes: std::sync::Mutex<Vec<(String, Option<ActionId>)>>,
    }

    impl ezsdr_kernel::event::EventSink for RouteSink {
        fn resolve(&self, source: &EventSource, kind: &EventKind) -> Result<ezsdr_kernel::event::EventHandle, ezsdr_kernel::run::RunError> {
            self.inner.resolve(source, kind)
        }

        fn emit(&self, handle: ezsdr_kernel::event::EventHandle, time: TimePoint, severity: Severity, payload: &[u8]) -> Result<(), ezsdr_kernel::run::RunError> {
            self.inner.emit(handle, time, severity, payload)
        }

        fn emit_control(&self, event: Event) -> Result<(), ezsdr_kernel::run::RunError> {
            self.routes.lock().unwrap().push((event.kind.as_str().to_owned(), None));
            self.inner.emit_control(event)
        }

        fn emit_answer(&self, action: ActionId, event: Event) -> Result<(), ezsdr_kernel::run::RunError> {
            self.routes.lock().unwrap().push((event.kind.as_str().to_owned(), Some(action)));
            // No Kernel dispatches Action 0: its answer stands for one that cannot be emitted.
            if action == ActionId(0) {
                return Err(ezsdr_kernel::run::RunError::RunNotRunning);
            }
            self.inner.emit_answer(action, event)
        }

        fn emit_refusal(&self, action: ActionId, event: Event) -> Result<(), ezsdr_kernel::run::RunError> {
            self.routes.lock().unwrap().push((format!("refusal:{}", event.kind.as_str()), Some(action)));
            self.inner.emit_refusal(action, event)
        }
    }

    #[test]
    fn mr_44_an_update_after_a_failed_stage_is_refused() {
        // MR-44, MA-14: no Run steps a Mock after a stage failed (its error ends the Run), so the drain is pinned on `step` itself.
        struct One(std::sync::Mutex<Option<ezsdr_kernel::module_api::Dispatched>>);
        impl ActionReceiver for One {
            fn recv(&self) -> Option<ezsdr_kernel::module_api::Dispatched> {
                self.0.lock().unwrap().take()
            }
        }
        let (mut radio, _, events) = radio_with_reservations();
        let sink = std::sync::Arc::new(RouteSink { inner: events, routes: std::sync::Mutex::new(Vec::new()) });
        radio.events = Some(sink.clone());
        let update = Action::UpdateParameter {
            target: ezsdr_kernel::event::Target::Resource { resource: Ident::parse("radio").unwrap(), path: String::new() },
            key: ezsdr_kernel::spec::Key::parse("radio.rx.c0.gain_db").unwrap(),
            value: Value::num(3.0).unwrap(),
            class: ezsdr_kernel::module_api::UpdateClass::HardwareTimed,
            at: None,
        };
        radio.actions = Some(std::sync::Arc::new(One(std::sync::Mutex::new(Some(ezsdr_kernel::module_api::Dispatched::new(ActionId(7), update, None))))));
        radio.prepared = true;
        radio.user_code_failed = true;
        radio.step(TimePoint::new(radio.root.unwrap(), 10)).unwrap();
        assert_eq!(*sink.routes.lock().unwrap(), [(format!("refusal:{}", ezsdr_radio::kinds::COMMAND_REJECTED), Some(ActionId(7)))]);
        let rows = radio.instance.sections[&section("rejected")].as_array().unwrap();
        assert_eq!(rows.iter().map(|row| row["reason"].as_str().unwrap()).collect::<Vec<_>>(), [STAGE_FAILED]);
    }

    #[test]
    fn mr_28_a_refusal_naming_its_action_is_a_refusal() {
        // #128 E2, MA-14: a refusal names its Action and goes as its refusal (the Run's event bound never cuts it); an event that names none is an ordinary control event.
        let (mut radio, _, events) = radio_with_reservations();
        let sink = std::sync::Arc::new(RouteSink { inner: events, routes: std::sync::Mutex::new(Vec::new()) });
        radio.events = Some(sink.clone());
        radio.reject_action_at(Some(ActionId(5)), "tx_burst", "refused at receipt", 0).unwrap();
        // A burst whose clock ended is refused by its own Action; an event that names none goes as a control event.
        radio.stop_tx(0, 0, "clock ended", ezsdr_radio::CancelReason::ClockEnded).unwrap();
        radio.reject_action_at(None, "tx_burst", "no Action", 0).unwrap();
        let refused = ezsdr_radio::kinds::COMMAND_REJECTED.to_owned();
        let routes = sink.routes.lock().unwrap();
        assert_eq!(*routes, [(format!("refusal:{refused}"), Some(ActionId(5))), (format!("refusal:{refused}"), Some(ActionId(20))), (refused, None)]);
    }

    #[test]
    fn rm_44_after_a_failed_stage_and_an_ended_clock_the_answer_follows_the_named_refusal() {
        // RM-44, RM-11: a start that reaches a failed stage, and a held burst whose clock ended, are refused by name and then answered, each by its own route.
        struct Queue(std::sync::Mutex<Vec<ezsdr_kernel::module_api::Dispatched>>);
        impl ActionReceiver for Queue {
            fn recv(&self) -> Option<ezsdr_kernel::module_api::Dispatched> {
                self.0.lock().unwrap().pop()
            }
        }
        let (mut radio, _, events) = radio_with_reservations();
        let sink = std::sync::Arc::new(RouteSink { inner: events, routes: std::sync::Mutex::new(Vec::new()) });
        radio.events = Some(sink.clone());
        let root = radio.root.unwrap();
        radio.time = Some(std::sync::Arc::new(ezsdr_kernel::time::ManualTimeAuthority::new(radio.clocks.clone().unwrap(), root, &[], ezsdr_kernel::module_api::Pacing::FreeRunning).unwrap()));
        let start = Action::Command {
            target: ezsdr_kernel::event::Target::Resource { resource: Ident::parse("radio").unwrap(), path: "rx/s0".to_owned() },
            ns: Namespace::parse("radio").unwrap(),
            verb: Ident::parse("start_rx").unwrap(),
            params: BTreeMap::from([(ezsdr_kernel::spec::Key::parse(ezsdr_radio::start_result::REPORT_START).unwrap(), Value::from(true))]),
            at: None,
        };
        radio.actions = Some(std::sync::Arc::new(Queue(std::sync::Mutex::new(vec![ezsdr_kernel::module_api::Dispatched::new(ActionId(7), start, None)]))));
        radio.prepared = true;
        radio.user_code_failed = true;
        radio.step(TimePoint::new(root, 10)).unwrap();
        radio.starts.ask(ActionId(20));
        radio.starts.book(ActionId(20));
        radio.stop_tx(0, 10, "clock ended", ezsdr_radio::CancelReason::ClockEnded).unwrap();
        let refused = |id| (format!("refusal:{}", ezsdr_radio::kinds::COMMAND_REJECTED), Some(ActionId(id)));
        let answered = |id| (ezsdr_radio::kinds::START_RESULT.to_owned(), Some(ActionId(id)));
        assert_eq!(*sink.routes.lock().unwrap(), [refused(7), answered(7), refused(20), answered(20)]);
        // The answer is stamped as its refusal is, with the step's instant, not with the Authority's.
        let events = sink.inner.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(events.iter().map(|event| event.time).collect::<Vec<_>>(), [TimePoint::new(root, 10); 4]);
    }

    // The Mock reads each booking as it makes it, so no run leaves one unread at the end of a step.
    #[test]
    fn rm_44_the_sweep_holds_every_transmit_booking() {
        let (mut radio, _, _) = radio_with_reservations();
        let id = ActionId(30);
        radio.starts.ask(id);
        radio.starts.book(id);
        radio.tx[0].book.list.book(held(30));
        radio.sweep_starts().unwrap();
        assert!(radio.starts.asked(id), "unread");
        radio.read_tx(0, 0, "").unwrap();
        radio.sweep_starts().unwrap();
        assert!(radio.starts.asked(id), "held");
        let booking = radio.tx[0].book.list.held.remove(&30).unwrap();
        radio.tx[0].book.take(booking, 30);
        radio.sweep_starts().unwrap();
        assert!(radio.starts.asked(id), "open");
        radio.tx[0].book.end_open(DeviceEnd::Keep);
        radio.sweep_starts().unwrap();
        assert!(!radio.starts.asked(id), "nothing holds it");
    }

    #[test]
    fn rm_44_an_answer_that_cannot_be_emitted_takes_no_other() {
        let (mut radio, _, events) = radio_with_reservations();
        let sink = std::sync::Arc::new(RouteSink { inner: events, routes: std::sync::Mutex::new(Vec::new()) });
        radio.events = Some(sink.clone());
        let root = radio.root.unwrap();
        radio.time = Some(std::sync::Arc::new(ezsdr_kernel::time::ManualTimeAuthority::new(radio.clocks.clone().unwrap(), root, &[], ezsdr_kernel::module_api::Pacing::FreeRunning).unwrap()));
        radio.lost_starts = vec![ActionId(0), ActionId(1)];
        radio.answer_lost_starts().unwrap_err();
        assert_eq!(sink.routes.lock().unwrap().iter().map(|(_, action)| *action).collect::<Vec<_>>(), [Some(ActionId(0)), Some(ActionId(1))]);
    }

    #[test]
    fn a_loss_cuts_the_open_burst_at_its_instant() {
        let (mut radio, _, _) = radio_with_reservations();
        radio.tx[0].book.open = Some(ezsdr_radio::staging::Open::new(
            HeldBurst { start: 20, len: 1, repeat: true, switch: false, id: ActionId(1), open: BurstOpen::default(), order: 1, values: Vec::new(), generation: 0 },
            25,
            false,
        ));
        radio.stop_tx(0, 0, "test termination", ezsdr_radio::CancelReason::Loss).unwrap();
        assert!(radio.tx[0].book.open.is_none(), "a loss must cut at its instant");
    }
}

#[cfg(test)]
mod payload_cut_tests {
    use super::handed_front;
    use ezsdr_radio::segment::Pending;

    #[test]
    fn mr_17_handed_front_reduction_cases() {
        let finite = |start, len| Pending { start, len, repeat: false, open: false };
        let open_repeat = Pending { start: 9, len: 1, repeat: true, open: true };
        assert_eq!(handed_front([(1, finite(0, 3)), (2, finite(0, 8))], 3, 10), Some(8), "the front is the greatest candidate");
        assert_eq!(handed_front([(1, finite(0, 8)), (2, finite(0, 3))], 3, 10), Some(8), "whatever the order of the candidates");
        assert_eq!(handed_front([(1, finite(0, 3)), (2, open_repeat)], 3, 10), Some(10), "a handed repeat reaches the horizon");
        assert_eq!(handed_front([(4, open_repeat)], 5, 10), Some(10), "an earlier same-instant receipt counts");
        assert_eq!(handed_front([(5, open_repeat)], 5, 10), None, "the current receipt is excluded");
        assert_eq!(handed_front([(6, open_repeat), (1, finite(20, 5))], 5, 10), None, "a later receipt is excluded, and a burst past the horizon is not handed");
    }
}

#[cfg(test)]
mod ramp_tests {
    use super::ramp_code;

    /// `q * fl32(1/32767)`, the sc16 grid step written out here (not taken from `ezsdr_hostmem`).
    fn d(q: i16) -> f32 {
        f32::from(q) * f32::from_bits(0x3800_0100)
    }

    #[test]
    fn n74_s5_the_ramp_is_on_the_device_lattice() {
        // `re` is the tick as a wrapping i16 (MR-13): 32 767 reads +1.0, 32 768 reads the code -32 768, 65 535 reads -1, 65 536 wraps to 0, and a negative tick wraps the same way.
        for (tick, code) in [
            (0i64, 0i16),
            (1, 1),
            (2, 2),
            (32_766, 32_766),
            (32_767, 32_767),
            (32_768, -32_768),
            (32_769, -32_767),
            (65_535, -1),
            (65_536, 0),
            (-1, -1),
            (-32_768, -32_768),
            (-65_536, 0),
            (-65_537, -1),
            (i64::MIN, 0),
            (i64::MAX, -1),
        ] {
            assert_eq!(ramp_code(tick, 0).0, code, "tick {tick}");
        }
        assert_eq!(d(ramp_code(32_767, 0).0), 1.0);
        assert_eq!(d(ramp_code(32_768, 0).0).to_bits(), 0xbf80_0100);
        // `im` is 512 * the block position: D(512) at 1, D(32 256) at 63, the last position a stream has (at most 64 channels, numbered 0-63).
        for (position, code) in [(0usize, 0i16), (1, 512), (2, 1_024), (63, 32_256)] {
            assert_eq!(ramp_code(0, position).1, code, "position {position}");
        }
        assert_eq!(d(ramp_code(1, 1).1).to_bits(), 0x3c80_0100);
    }
}

#[cfg(test)]
mod view_tests {
    use super::*;
    use ezsdr_kernel::module_api::{ActionReceiver, ActionSubmitter, AttachedPort, Dispatched, ExecutionClass, PrepareContext, ProfileRef, Requested, Role, Version};
    use ezsdr_kernel::time::{ClockDomain, EpochRef, ManualTimeAuthority};

    /// A link that takes every block and keeps none, so a pool slot is free again after each publish.
    struct Taking;
    impl DataLink for Taking {
        fn publish(&self, _block: std::sync::Arc<SampleBlock>) -> PublishOutcome {
            PublishOutcome::Accepted
        }
        fn receive(&self) -> Option<(std::sync::Arc<SampleBlock>, ezsdr_kernel::stream::DropCarry)> {
            None
        }
        fn drops(&self) -> u64 {
            0
        }
        fn take_drop_carry(&self) -> ezsdr_kernel::stream::DropCarry {
            ezsdr_kernel::stream::DropCarry::default()
        }
        fn policy(&self) -> BackPressure {
            BackPressure::DropOldest
        }
    }

    /// A link that keeps every block it is given, to read the samples back.
    #[derive(Default)]
    struct Keeping(std::sync::Mutex<Vec<std::sync::Arc<SampleBlock>>>);
    impl DataLink for Keeping {
        fn publish(&self, block: std::sync::Arc<SampleBlock>) -> PublishOutcome {
            self.0.lock().unwrap().push(block);
            PublishOutcome::Accepted
        }
        fn receive(&self) -> Option<(std::sync::Arc<SampleBlock>, ezsdr_kernel::stream::DropCarry)> {
            None
        }
        fn drops(&self) -> u64 {
            0
        }
        fn take_drop_carry(&self) -> ezsdr_kernel::stream::DropCarry {
            ezsdr_kernel::stream::DropCarry::default()
        }
        fn policy(&self) -> BackPressure {
            BackPressure::DropOldest
        }
    }
    struct NoActions;
    impl ActionReceiver for NoActions {
        fn recv(&self) -> Option<Dispatched> {
            None
        }
    }

    struct Accepting;
    impl ActionSubmitter for Accepting {
        fn submit(&self, _action: Action) -> Result<ActionId, Vec<ezsdr_kernel::binding::Violation>> {
            Ok(ActionId(1))
        }
    }

    /// The pool slots `(cf32, sc16)` of stream 0 after a Run of one `ideal` stream linked to the views named by `(cf32 linked, sc16 linked)` has produced several blocks, driven through `prepare`, `arm`, `start` and `step`.
    fn slots_after_a_run(linked: (bool, bool)) -> (usize, usize) {
        let binding = Binding {
            module: module_ref().into(),
            selector: BTreeMap::from([(Ident::parse("id").unwrap(), Value::from("radio")), (Ident::parse("rx").unwrap(), Value::from(1_i64)), (Ident::parse("tx").unwrap(), Value::from(1_i64))]),
            profile: Some(ProfileRef { name: "ideal".to_owned(), version: Version::new(2, 0, 0) }.into()),
            feed: None,
        };
        let mut radio = MockRadio::from_binding(&binding).unwrap();
        let root = ClockDomainId::local(80);
        let clocks = std::sync::Arc::new(ClockRegistry::new());
        clocks.register(ClockDomain::root(root, Rational::new(1_000_000_000, 1).unwrap(), EpochRef::Arbitrary { set_by: "view-test".to_owned() })).unwrap();
        let auth = std::sync::Arc::new(ManualTimeAuthority::new(clocks.clone(), root, &[], ezsdr_kernel::module_api::Pacing::FreeRunning).unwrap());
        let (mut registry, mut admission, mut kinds) =
            (ezsdr_kernel::module_api::ModuleRegistry::new(), ezsdr_kernel::binding::AdmissionCheckRegistry::new(), ezsdr_kernel::policy::EventKindRegistry::with_kernel_kinds());
        ezsdr_radio::register(&mut registry, &mut admission, &mut kinds).unwrap();
        let event_kinds = kinds.kinds();
        let sources: Vec<EventSource> = ["radio", "radio/rx/s0", "radio/tx/s0"].iter().map(|node| EventSource::Node { node: ResourceId::parse(node).unwrap() }).collect();
        let pairs: Vec<_> = sources.iter().flat_map(|source| event_kinds.iter().cloned().map(move |kind| (source.clone(), kind))).collect();
        let events = std::sync::Arc::new(ezsdr_kernel::event::EventCollector::new(&pairs, &event_kinds, 4096, &ezsdr_kernel::policy::Policy::default()).decoding(&kinds));
        let mut ctx = PrepareContext::testing(sources[0].clone(), auth.clone(), clocks, events, std::sync::Arc::new(NoActions), std::sync::Arc::new(Accepting));
        ctx.class = ExecutionClass::Simulation;
        let port = |name: &str| AttachedPort::new(Ident::parse("radio").unwrap(), Ident::parse(name).unwrap(), ezsdr_kernel::module_api::Endpoint::StreamOut(std::sync::Arc::new(Taking)));
        ctx.links = [(linked.0, "rx0"), (linked.1, "rx0_sc16")].into_iter().filter(|(on, _)| *on).map(|(_, name)| port(name)).collect();
        let requested = Requested {
            resource: ResourceId::parse("radio").unwrap(),
            constraints: BTreeMap::from([(ezsdr_kernel::spec::Key::parse("radio.rx.c0.stream").unwrap(), ezsdr_kernel::spec::Constraint::Eq { value: Scalar::from(0) })]),
        };
        let fragment = Fragment { id: Ident::parse("radio").unwrap(), instance: module_ref(), role: Role::Provider, content: serde_json::json!({ "selector": {}, "requested": requested }) };
        radio.prepare(&fragment, ctx).unwrap();
        radio.arm().unwrap();
        radio.start(Some(TimePoint::new(root, 0))).unwrap();
        // Five blocks of 2 000 samples at 1 MS/s on a 1 GHz root.
        auth.advance_to(TimePoint::new(root, 10_000_000)).unwrap();
        radio.step(TimePoint::new(root, 10_000_000)).unwrap();
        (radio.rx[0].pool.as_ref().unwrap().slots(), radio.rx[0].pool16.as_ref().unwrap().slots())
    }

    /// #144 (MR-35): a receive path delay of five samples. A marker of 16 samples from 1 982 ends three samples before the block boundary at 2 000, and the next block reads from sample
    /// 1 995 of the transmit clock; a floor without the delay would drop it after the first block. No profile has a receive delay, so `sim.radios` sets it before `prepare`, which declares it to the Medium (CH-15).
    #[test]
    fn i144_l1_a_receive_path_delay_keeps_the_marker_the_next_block_still_reads() {
        let binding = Binding {
            module: module_ref().into(),
            selector: BTreeMap::from([(Ident::parse("id").unwrap(), Value::from("radio")), (Ident::parse("rx").unwrap(), Value::from(1_i64)), (Ident::parse("tx").unwrap(), Value::from(1_i64))]),
            profile: Some(ProfileRef { name: "ideal".to_owned(), version: Version::new(2, 0, 0) }.into()),
            feed: None,
        };
        let link = std::sync::Arc::new(Keeping::default());
        let mut radio = MockRadio::from_binding(&binding).unwrap().with_medium(Medium::new());
        let root = ClockDomainId::local(80);
        let clocks = std::sync::Arc::new(ClockRegistry::new());
        clocks.register(ClockDomain::root(root, Rational::new(1_000_000_000, 1).unwrap(), EpochRef::Arbitrary { set_by: "i144".to_owned() })).unwrap();
        let auth = std::sync::Arc::new(ManualTimeAuthority::new(clocks.clone(), root, &[], ezsdr_kernel::module_api::Pacing::FreeRunning).unwrap());
        let (mut registry, mut admission, mut kinds) =
            (ezsdr_kernel::module_api::ModuleRegistry::new(), ezsdr_kernel::binding::AdmissionCheckRegistry::new(), ezsdr_kernel::policy::EventKindRegistry::with_kernel_kinds());
        ezsdr_radio::register(&mut registry, &mut admission, &mut kinds).unwrap();
        ezsdr_sim::register(&mut registry, &mut admission, &mut kinds).unwrap();
        let event_kinds = kinds.kinds();
        let sources: Vec<EventSource> = ["radio", "radio/rx/s0", "radio/tx/s0"].iter().map(|node| EventSource::Node { node: ResourceId::parse(node).unwrap() }).collect();
        let pairs: Vec<_> = sources.iter().flat_map(|source| event_kinds.iter().cloned().map(move |kind| (source.clone(), kind))).collect();
        let events = std::sync::Arc::new(ezsdr_kernel::event::EventCollector::new(&pairs, &event_kinds, 4096, &ezsdr_kernel::policy::Policy::default()).decoding(&kinds));
        let mut ctx = PrepareContext::testing(sources[0].clone(), auth.clone(), clocks, events, std::sync::Arc::new(NoActions), std::sync::Arc::new(Accepting));
        ctx.class = ExecutionClass::Simulation;
        ctx.environment = std::sync::Arc::new(BTreeMap::from([
            (Namespace::parse("sim.seed").unwrap(), serde_json::json!(5)),
            (Namespace::parse("sim.channel").unwrap(), serde_json::json!({ "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] })),
            (Namespace::parse("sim.radios").unwrap(), serde_json::json!({ "radio": { "rx": { "0": { "rx_delay_samples": { "1000000": 5 } } } } })),
        ]));
        ctx.links = vec![AttachedPort::new(Ident::parse("radio").unwrap(), Ident::parse("rx0").unwrap(), ezsdr_kernel::module_api::Endpoint::StreamOut(link.clone()))];
        let requested = Requested {
            resource: ResourceId::parse("radio").unwrap(),
            constraints: BTreeMap::from([
                (ezsdr_kernel::spec::Key::parse("radio.rx.c0.stream").unwrap(), ezsdr_kernel::spec::Constraint::Eq { value: Scalar::from(0) }),
                (ezsdr_kernel::spec::Key::parse("radio.tx.c0.stream").unwrap(), ezsdr_kernel::spec::Constraint::Eq { value: Scalar::from(0) }),
            ]),
        };
        let fragment = Fragment { id: Ident::parse("radio").unwrap(), instance: module_ref(), role: Role::Provider, content: serde_json::json!({ "selector": {}, "requested": requested }) };
        radio.prepare(&fragment, ctx).unwrap();
        radio.arm().unwrap();
        radio.start(Some(TimePoint::new(root, 0))).unwrap();
        let plan = radio.tx[0].plan.clone().expect("channel mode");
        let samples: Vec<f32> = (0..16).flat_map(|n| [0.25 + n as f32 / 64.0, -0.25]).collect();
        plan.plan().admit(
            (0, None, 0, 1_982),
            channel::Segment { origin: 0, ratio: Rational::new(1_000, 1).unwrap(), start: 1_982, len: 16, repeat: false, channels: 1, channel_numbers: vec![0], samples: samples.into(), end: None },
        );
        let mut kept = Vec::new();
        for block in 1..=3i64 {
            let t = block * 2_000_000;
            auth.advance_to(TimePoint::new(root, t)).unwrap();
            radio.step(TimePoint::new(root, t)).unwrap();
            kept.push(radio.retained().segments);
        }
        assert_eq!(kept, vec![1, 0, 0], "kept while the next block still reads it, gone once it has");
        // The marker is heard five samples late, in both blocks: samples 1 987 … 2 002, rising.
        let mut heard = Vec::new();
        let domain = radio.rx[0].running.as_ref().and_then(|rx| rx.domain).expect("the receive segment's SampleClock");
        for block in link.0.lock().unwrap().iter() {
            let bytes = block.host_bytes().unwrap();
            let len = block.header().len as usize;
            for n in 0..len {
                let re = f32::from_le_bytes(bytes[8 * n..8 * n + 4].try_into().unwrap());
                if re != 0.0 {
                    heard.push((block.header().first_sample_time.ticks_in(domain).unwrap() + n as i64, re));
                }
            }
        }
        assert_eq!(heard.iter().map(|(sample, _)| *sample).collect::<Vec<_>>(), (1_987..2_003).collect::<Vec<_>>());
        assert!(heard.windows(2).all(|pair| pair[0].1 < pair[1].1), "{heard:?}");
    }

    #[test]
    fn n74_s2_an_unlinked_view_uses_no_pool() {
        // MR-13: each view has a pool of its own, filled only when that view has a link; a taken block frees its slot, so the blocks of a Run reuse one.
        assert_eq!(slots_after_a_run((true, false)), (1, 0), "only cf32");
        assert_eq!(slots_after_a_run((false, true)), (0, 1), "only sc16");
        assert_eq!(slots_after_a_run((true, true)), (1, 1), "both");
    }
}
