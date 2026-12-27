//! Phase 10 stage D2's reference producers (spec 01 TM-13f, spec 02 SC-13): test components that publish a stream of their own, in a SampleClock they declare as a *port clock*.
//! They are application logic on the native Executor's component ABI and not shipped (the crate is `publish = false`); the rules they obey are producer obligations, so a product component
//! that wants them reads these for the clock and gap rules only: they allocate a buffer per block, which is not the model for product code (SC-9's pool rule).
//!
//! * The **scripted source** publishes the exact blocks, flags and clock changes its script names, one script step per receive block it is triggered by, and can submit a timed `sink.capture`.
//! * The **gate** and the **decimator** are one [`Producer`]: input samples at multiples of `D` (1 for a gate) reach the output, unless they fall in the closed span `[closed_from, closed_to)`
//!   of the input clock. The output sample `j` is the input sample `j·D`. The producer registers its output clock before its first block, ends it at an input domain change and at `stop`
//!   (TM-13f), and reports what it removed through [`GapAccumulator`] (SC-13: an omission only when nothing was lost; loss dominates).
//! * The **tap** records every block it receives on a link beside the producer's output.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ezsdr_exec_native::{Component, ComponentContext, Implementation, Out, Params};
use ezsdr_hostmem::HOST_MEMORY;
use ezsdr_kernel::contract::{DataContractId, PortRef};
use ezsdr_kernel::event::{Action, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::module_api::{Endpoint, ModuleError, StepOutcome};
use ezsdr_kernel::spec::{Ident, Key, Namespace, Scalar, Value};
use ezsdr_kernel::stream::{BlockFlags, BlockHeader, ChannelMask, DataLink, Direction, DropCarry, PublishOutcome, SampleBlock};
use ezsdr_kernel::time::{AbsoluteDeadline, ClockDomainKind, ClockEstimate, ClockRegistry, Converted, Rational, TimePoint};
use serde_json::Value as Json;

/// The scripted source's implementation id.
pub const SOURCE_ID: &str = "ezsdr.acceptance.clock_source";
/// The gate's implementation id.
pub const GATE_ID: &str = "ezsdr.acceptance.clock_gate";
/// The decimator's implementation id.
pub const DECIMATOR_ID: &str = "ezsdr.acceptance.clock_decimator";
/// The tap's implementation id.
pub const TAP_ID: &str = "ezsdr.acceptance.clock_tap";

/// The parameter keys, under the native Executor's `ext.` prefix (MA-34).
pub mod params {
    /// The source: its script, a JSON array of steps (string).
    pub const SCRIPT: &str = "ext.ezsdr.exec.native.clock.script";
    /// The decimator: the factor `D` (int, at least 1); a gate ignores it.
    pub const FACTOR: &str = "ext.ezsdr.exec.native.clock.factor";
    /// The producer: the first input sample of the closed span (int); absent or negative for none.
    pub const CLOSED_FROM: &str = "ext.ezsdr.exec.native.clock.closed_from";
    /// The producer: just past the last input sample of the closed span (int).
    pub const CLOSED_TO: &str = "ext.ezsdr.exec.native.clock.closed_to";
}

fn hash_of(id: &str) -> ContentHash {
    ContentHash::of_bytes(format!("{id} 1.0.0").as_bytes())
}

fn rejected(who: &str, what: impl std::fmt::Display) -> ModuleError {
    ModuleError::rejected(format!("{who}: {what}"))
}

fn ticks(t: TimePoint) -> i64 {
    let domain = t.domain();
    t.ticks_in(domain).expect("a point reads in its own domain")
}

fn cf32() -> DataContractId {
    DataContractId::parse("ezsdr.stream.cf32").expect("a valid contract id")
}

fn param<'a>(ctx: &'a ComponentContext, key: &str) -> Option<&'a Value> {
    ctx.descriptor.params.iter().find(|p| p.key.as_str() == key).map(|p| &p.default)
}

fn int_param(ctx: &ComponentContext, key: &str) -> Result<Option<i64>, ModuleError> {
    match param(ctx, key) {
        None => Ok(None),
        Some(Value::Scalar(Scalar::Int(v))) => Ok(Some(*v)),
        Some(_) => Err(rejected("clock component", format!("parameter {key} must be an int"))),
    }
}

// ---- what a producer saw ----

/// What one consumed block told a producer about loss and omission (SC-13).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Seen {
    /// The loss qualifiers the block's header and its carry brought: `GAP_BEFORE`, `RESTARTED`, `SEQ_DISCONTINUITY`, `ALIGNMENT` (never `OMITTED`), and none for an upstream omission.
    pub qualifiers: BlockFlags,
    /// Check (c): the block's carry is not empty, also on a contiguous block.
    pub carry: bool,
    /// Check (g): the block's own header flags a gap that is not an upstream omission.
    pub gap: bool,
    /// Check (j): the block's first sample is after the expected one and its header flags no gap.
    pub jump: bool,
    /// The block's gap is an upstream omission.
    pub omission: bool,
}

impl Seen {
    /// True when any loss check fired.
    pub fn loss(&self) -> bool {
        self.carry || self.gap || self.jump
    }
}

/// The flags of `flags` that qualify a loss: a link's carry keeps exactly these (SC-20b).
fn only_loss_qualifiers(flags: BlockFlags) -> BlockFlags {
    BlockFlags::from_bits(flags.bits() & DropCarry::CARRIED_FLAGS.bits())
}

/// What `header` and `carry` mean for a producer whose next expected input sample is `expected_in` (0, the clock's origin, for the first block of an input domain). An **upstream omission** is a gap whose flags are
/// `GAP_BEFORE | OMITTED` and no qualifier, with an empty carry and `lost` equal to the input jump; every other gap, every non-empty carry and every unflagged jump is loss (SC-13).
pub fn decide(header: &BlockHeader, carry: &DropCarry, expected_in: i64) -> Seen {
    let first = ticks(header.first_sample_time);
    let flagged = header.flags.contains(BlockFlags::GAP_BEFORE);
    let input_jump = first - expected_in;
    let omission_shape = flagged && only_loss_qualifiers(header.flags) == BlockFlags::GAP_BEFORE && header.flags.contains(BlockFlags::OMITTED);
    let lost_is_the_jump = header.lost.is_some_and(|lost| i64::try_from(lost).is_ok_and(|lost| lost == input_jump));
    let omission = omission_shape && carry.is_empty() && lost_is_the_jump;
    let mut qualifiers = only_loss_qualifiers(carry.flags);
    if !omission {
        qualifiers = qualifiers | only_loss_qualifiers(header.flags);
    }
    Seen { qualifiers, carry: !carry.is_empty(), gap: flagged && !omission, jump: !flagged && input_jump > 0, omission }
}

/// What a producer has seen since its last emission: the loss qualifiers and whether any loss check fired, and whether anything was left out on purpose (the gate's closed span or an upstream
/// omission). It is kept across a domain change except for the pending omission (OD14, TM-13f).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct GapAccumulator {
    qualifiers: BlockFlags,
    loss: bool,
    omitted: bool,
}

impl GapAccumulator {
    /// Folds in what one consumed block said.
    pub fn add(&mut self, seen: &Seen) {
        self.qualifiers = self.qualifiers | seen.qualifiers;
        self.loss |= seen.loss();
        self.omitted |= seen.omission;
    }

    /// Notes that samples were left out on purpose.
    pub fn omit(&mut self) {
        self.omitted = true;
    }

    /// The header flags and `lost` of the next emitted block, whose output jump from the expected sample is `jump` and which is the first of its clock when `first`: `GAP_BEFORE` for a positive jump,
    /// or for loss seen when the block starts its clock with no jump (then `lost` is absent, OD14); `OMITTED` only when nothing was lost.
    pub fn header_fields(&self, jump: i64, first: bool) -> (BlockFlags, Option<u64>) {
        if jump > 0 {
            let flags = if self.loss {
                BlockFlags::GAP_BEFORE | self.qualifiers
            } else if self.omitted {
                BlockFlags::GAP_BEFORE | BlockFlags::OMITTED
            } else {
                BlockFlags::GAP_BEFORE
            };
            (flags, Some(jump as u64))
        } else if first && self.loss {
            (BlockFlags::GAP_BEFORE | self.qualifiers, None)
        } else {
            (BlockFlags::NONE, None)
        }
    }

    /// Forgets what the emission reported.
    pub fn emitted(&mut self) {
        *self = GapAccumulator::default();
    }

    /// Forgets a pending omission: the input's clock changed (TM-13f).
    pub fn domain_changed(&mut self) {
        self.omitted = false;
    }
}

// ---- the producer ----

/// The output clock a producer holds live: the input domain it follows, its own domain, the input sample after the last consumed one, the output sample the next block should start at and the end
/// of the last consumed block.
struct Live {
    input: ClockDomainId,
    output: ClockDomainId,
    expected_in: i64,
    expected_out: i64,
    last_end: Option<TimePoint>,
    fresh: bool,
    ended: bool,
}

/// A gate or decimator without its component shell: it follows the clock of its input, owns one output clock at a time and publishes through the links it is handed (TM-13f).
pub struct Producer {
    clocks: Arc<ClockRegistry>,
    port: PortRef,
    factor: i64,
    closed: Option<(i64, i64)>,
    live: Option<Live>,
    acc: GapAccumulator,
}

impl Producer {
    /// A producer for out port `port`, keeping the input samples at multiples of `factor` outside `closed` (input sample indices, a half-open span).
    pub fn new(clocks: Arc<ClockRegistry>, port: PortRef, factor: i64, closed: Option<(i64, i64)>) -> Producer {
        assert!(factor >= 1, "a decimation factor is at least 1");
        Producer { clocks, port, factor, closed, live: None, acc: GapAccumulator::default() }
    }

    /// TM-13f: where an output clock that follows `input` ends: the input's own `ended_at` when it has one, else the end of the last consumed block on the root, rounded up.
    fn end_instant(&self, input: ClockDomainId, last_end: Option<TimePoint>) -> Result<Option<TimePoint>, ModuleError> {
        let domain = self.clocks.get(input).map_err(|e| rejected("producer", e))?;
        if let Some(at) = domain.ended_at {
            return Ok(Some(at));
        }
        let Some(last_end) = last_end else { return Ok(None) };
        root_end(&self.clocks, last_end, domain.root_id()).map(Some)
    }

    fn end_live(&mut self) -> Result<(), ModuleError> {
        let Some(live) = &self.live else { return Ok(()) };
        if live.ended {
            return Ok(());
        }
        if let Some(at) = self.end_instant(live.input, live.last_end)? {
            self.clocks.end(live.output, at).map_err(|e| rejected("producer", format!("the output clock cannot end: {e}")))?;
            self.live.as_mut().expect("checked").ended = true;
        }
        Ok(())
    }

    /// The order of TM-13f: end the old output clock, declare and register the new one at the root tick of the input's origin; then the first block of the new domain is consumed, its jump measured from the origin (sample 0 of both clocks).
    fn follow(&mut self, input: ClockDomainId) -> Result<(), ModuleError> {
        self.end_live()?;
        let ClockDomainKind::Derived { root, root_ticks_per_tick, origin } = self.clocks.get(input).map_err(|e| rejected("producer", e))?.kind else {
            return Err(rejected("producer", "the input's domain is not a SampleClock"));
        };
        let ratio = root_ticks_per_tick.checked_mul(Rational::integer(self.factor as u64).map_err(|e| rejected("producer", e))?).map_err(|e| rejected("producer", e))?;
        let handle = self.clocks.declare_port_clock(self.port.clone(), root, ratio).map_err(|e| rejected("producer", e))?;
        let output = match self.clocks.sample_clock_record(input).and_then(|r| r.estimate) {
            Some(estimate) => self.clocks.register_estimated_sample_clock(&handle, origin, estimate),
            None => self.clocks.register_sample_clock(&handle, origin),
        }
        .map_err(|e| rejected("producer", e))?;
        self.live = Some(Live { input, output, expected_in: 0, expected_out: 0, last_end: None, fresh: true, ended: false });
        self.acc.domain_changed();
        Ok(())
    }

    /// [`Producer::consume`] for a squelch: the whole block is left out (and noted as an omission) when `open` is false, whatever span the producer was built with.
    pub fn consume_squelched(&mut self, block: &SampleBlock, carry: DropCarry, out: &[Arc<dyn DataLink>], open: bool) -> Result<(), ModuleError> {
        let header = block.header();
        let first = ticks(header.first_sample_time);
        self.closed = (!open).then_some((first, first + i64::from(header.len)));
        self.consume(block, carry, out)
    }

    /// Consumes one input block with its carry and publishes what survives, on every link of `out`.
    pub fn consume(&mut self, block: &SampleBlock, carry: DropCarry, out: &[Arc<dyn DataLink>]) -> Result<(), ModuleError> {
        let header = block.header();
        let (input, first, len) = (header.first_sample_time.domain(), ticks(header.first_sample_time), i64::from(header.len));
        // Before `follow` registers a clock: a refused block must not leave an output clock open that `stop` cannot end.
        if header.channels != 1 {
            return Err(rejected("producer", "only a one-channel input is supported"));
        }
        let bytes = block.host_bytes().ok_or_else(|| rejected("producer", "a block is not in host memory"))?;
        let block_end = header.end_time().map_err(|e| rejected("producer", e))?;
        if self.live.as_ref().is_none_or(|live| live.input != input) {
            self.follow(input)?;
        }
        let seen = decide(header, &carry, self.live.as_ref().expect("followed").expected_in);
        self.acc.add(&seen);
        {
            let live = self.live.as_mut().expect("followed");
            live.expected_in = first + len;
            live.last_end = Some(block_end);
        }
        let end = first + len;
        // The block in three parts: before the closed span, the span, after it.
        let (cf, ct) = self.closed.unwrap_or((i64::MAX, i64::MAX));
        let parts = [(first, end.min(cf), true), (first.max(cf), end.min(ct), false), (first.max(ct), end, true)];
        for (from, to, open) in parts {
            if from >= to {
                continue;
            }
            let (m0, n) = multiples(from, to, self.factor);
            if n == 0 {
                continue;
            }
            if open {
                self.emit(header, bytes, first, m0, n, out)?;
            } else {
                self.acc.omit();
            }
        }
        Ok(())
    }

    fn emit(&mut self, header: &BlockHeader, bytes: &[u8], first: i64, m0: i64, n: i64, out: &[Arc<dyn DataLink>]) -> Result<(), ModuleError> {
        let live = self.live.as_mut().expect("followed");
        let j0 = m0 / self.factor;
        let (flags, lost) = self.acc.header_fields(j0 - live.expected_out, live.fresh);
        let mut samples = Vec::with_capacity(n as usize * 8);
        for k in 0..n {
            let at = ((m0 + k * self.factor - first) * 8) as usize;
            samples.extend_from_slice(&bytes[at..at + 8]);
        }
        let out_header = BlockHeader {
            first_sample_time: TimePoint::new(live.output, j0),
            len: n as u32,
            channels: 1,
            direction: Direction::Rx,
            valid: header.valid,
            flags,
            lost,
            contract: header.contract.clone(),
        };
        let block = Arc::new(SampleBlock::new_host(out_header, HOST_MEMORY, samples.into(), 8).map_err(|e| rejected("producer", e))?);
        // A fixture fed by finite input (T11b): a full `Block` link fails the Run rather than retrying, as the D1 detector does.
        for link in out {
            if link.publish(block.clone()) == PublishOutcome::Full {
                return Err(rejected("producer", "the output link is full"));
            }
        }
        live.expected_out = j0 + n;
        live.fresh = false;
        // An emission with no gap reports nothing, so it forgets nothing: a carry on a contiguous block waits for the next gap (SC-13).
        if flags != BlockFlags::NONE {
            self.acc.emitted();
        }
        Ok(())
    }

    /// TM-13f: ends the live output clock when the component stops.
    pub fn stop(&mut self) -> Result<(), ModuleError> {
        self.end_live()
    }
}

/// `at` on `root`, an inexact conversion rounded up to an integer tick (TM-13f).
fn root_end(clocks: &ClockRegistry, at: TimePoint, root: ClockDomainId) -> Result<TimePoint, ModuleError> {
    Ok(match clocks.convert(at, root).map_err(|e| rejected("producer", e))? {
        Converted::Exact { point } => point,
        Converted::Inexact { floor, .. } => {
            TimePoint::new(root, floor.ticks_in(root).map_err(|e| rejected("producer", e))?.checked_add(1).ok_or_else(|| rejected("producer", "the end instant overflows"))?)
        }
    })
}

/// `ceil(a / d)` for `d >= 1`.
fn ceil_div(a: i64, d: i64) -> i64 {
    a.div_euclid(d) + i64::from(a.rem_euclid(d) != 0)
}

/// The first multiple of `d` in `[from, to)` and how many there are.
fn multiples(from: i64, to: i64, d: i64) -> (i64, i64) {
    let first = ceil_div(from, d) * d;
    (first, if first >= to { 0 } else { (to - 1 - first) / d + 1 })
}

// ---- the gate and the decimator ----

struct Clocked {
    gate: bool,
    producer: Option<Producer>,
    rx: Option<Arc<dyn DataLink>>,
    out: Vec<Arc<dyn DataLink>>,
}

impl Component for Clocked {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        let factor = if self.gate { 1 } else { int_param(&ctx, params::FACTOR)?.unwrap_or(1) };
        if factor < 1 {
            return Err(rejected("clock producer", "the factor must be at least 1"));
        }
        let closed = match (int_param(&ctx, params::CLOSED_FROM)?, int_param(&ctx, params::CLOSED_TO)?) {
            (Some(from), Some(to)) if from > to => return Err(rejected("clock producer", format!("the closed window [{from}, {to}) is inverted"))),
            (Some(from), Some(to)) if from >= 0 => Some((from, to)),
            _ => None,
        };
        for attached in &ctx.links {
            match (&attached.endpoint, attached.port.as_str()) {
                (Endpoint::StreamIn(link), "rx") => self.rx = Some(link.clone()),
                (Endpoint::StreamOut(link), "out") => self.out.push(link.clone()),
                _ => return Err(rejected("clock producer", format!("unexpected link end on port {}", attached.port))),
            }
        }
        if self.rx.is_none() || self.out.is_empty() {
            return Err(rejected("clock producer", "port rx or port out is not linked"));
        }
        let port = PortRef { component: ctx.descriptor.id.clone(), port: Ident::parse("out").expect("a valid port name") };
        self.producer = Some(Producer::new(ctx.clocks.clone(), port, factor, closed));
        Ok(())
    }

    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, _out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let (rx, producer) = (self.rx.clone().expect("prepared"), self.producer.as_mut().expect("prepared"));
        let mut progressed = false;
        while let Some((block, carry)) = rx.receive() {
            progressed = true;
            producer.consume(&block, carry, &self.out)?;
        }
        Ok(StepOutcome { progressed })
    }

    fn stop(&mut self, _mode: ezsdr_kernel::module_api::StopMode) -> Result<(), ModuleError> {
        self.producer.as_mut().map_or(Ok(()), Producer::stop)
    }

    fn cleanup(&mut self) {
        self.rx = None;
        self.out.clear();
        self.producer = None;
    }
}

/// The compiled-in gate (the factor is 1).
pub fn gate() -> Implementation {
    Implementation { id: GATE_ID.to_owned(), hash: hash_of(GATE_ID), make: || Box::new(Clocked { gate: true, producer: None, rx: None, out: Vec::new() }) }
}

/// The compiled-in decimator.
pub fn decimator() -> Implementation {
    Implementation { id: DECIMATOR_ID.to_owned(), hash: hash_of(DECIMATOR_ID), make: || Box::new(Clocked { gate: false, producer: None, rx: None, out: Vec::new() }) }
}

// ---- the scripted source ----

/// One request the source submitted: the output, the sample count and the instant on the root.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Submitted {
    /// The output the request names.
    pub output: String,
    /// `sink.capture_samples`.
    pub samples: i64,
    /// The `at` of the request, a root tick.
    pub at: i64,
}

/// Every request a source submitted, in order: an `Implementation`'s `make` captures nothing, so the record is process-wide; a test that reads it holds its own lock and clears it first.
pub static SUBMITTED: Mutex<Vec<Submitted>> = Mutex::new(Vec::new());

/// In the place of a Provider (port `rx` is only a trigger, port `out` the stream): at each block of `rx` and at each of its own timers it runs the next step of its script. A step is a JSON array of operations:
/// `{"op":"clock","origin":O,"ratio":[n,d],"estimate":E}` declares and registers a port clock at root tick `O`, with optional `estimate` (`null` or absent for none, an object for an estimated clock); `{"op":"end","at":E}` ends it at root tick `E`;
/// `{"op":"block","first":s,"len":n,"flags":["gap","restarted","seq","align","omitted"],"lost":N}` publishes `n` samples from sample `s`, sample `i` being the value `i`;
/// `{"op":"timer","after":N}` sets a timer `N` root ticks ahead; `{"op":"stop","target":"radio/rx/s0"}` and `{"op":"start_rx","target":...}` submit those Actions at once;
/// `{"op":"capture","output":"name","samples":N,"at":O}` submits `sink.capture` to that output, effective at root tick `O`.
#[derive(Default)]
struct Source {
    rx: Option<Arc<dyn DataLink>>,
    out: Vec<Arc<dyn DataLink>>,
    clocks: Option<Arc<ClockRegistry>>,
    root: Option<ClockDomainId>,
    port: Option<PortRef>,
    script: Vec<Vec<Json>>,
    next: usize,
    domain: Option<ClockDomainId>,
    /// The end of the last block published in `domain`.
    last_end: Option<TimePoint>,
    me: Option<Ident>,
    until: Option<TimePoint>,
    timers: u64,
}

fn num(op: &Json, key: &str) -> Result<i64, ModuleError> {
    op[key].as_i64().ok_or_else(|| rejected("clock source", format!("operation {op} has no integer {key}")))
}

impl Source {
    fn next_step(&mut self, out: &mut Out) -> Result<(), ModuleError> {
        if let Some(step) = self.script.get(self.next).cloned() {
            self.next += 1;
            for op in &step {
                self.run(op, out)?;
            }
        }
        Ok(())
    }

    fn run(&mut self, op: &Json, actions: &mut Out) -> Result<(), ModuleError> {
        let (clocks, root) = (self.clocks.clone().expect("prepared"), self.root.expect("prepared"));
        match op["op"].as_str() {
            Some("clock") => {
                let ratio = Rational::new(op["ratio"][0].as_u64().unwrap_or(1), op["ratio"][1].as_u64().unwrap_or(1)).map_err(|e| rejected("clock source", e))?;
                let handle = clocks.declare_port_clock(self.port.clone().expect("prepared"), root, ratio).map_err(|e| rejected("clock source", e))?;
                let estimate = match op.get("estimate") {
                    None | Some(Json::Null) => None,
                    Some(value) => Some(serde_json::from_value::<ClockEstimate>(value.clone()).map_err(|e| rejected("clock source", format!("the clock's estimate is not valid: {e}")))?),
                };
                let origin = num(op, "origin")?;
                let domain = match estimate {
                    Some(estimate) => clocks.register_estimated_sample_clock(&handle, origin, estimate),
                    None => clocks.register_sample_clock(&handle, origin),
                }
                .map_err(|e| rejected("clock source", e))?;
                self.domain = Some(domain);
                self.last_end = None;
            }
            Some("end") => {
                let domain = self.domain.take().ok_or_else(|| rejected("clock source", "no clock to end"))?;
                clocks.end(domain, TimePoint::new(root, num(op, "at")?)).map_err(|e| rejected("clock source", e))?;
            }
            Some("block") => {
                let domain = self.domain.ok_or_else(|| rejected("clock source", "a block before a clock"))?;
                let (first, len) = (num(op, "first")?, num(op, "len")?);
                let mut flags = BlockFlags::NONE;
                for name in op["flags"].as_array().into_iter().flatten().filter_map(Json::as_str) {
                    flags = flags
                        | match name {
                            "gap" => BlockFlags::GAP_BEFORE,
                            "restarted" => BlockFlags::RESTARTED,
                            "seq" => BlockFlags::SEQ_DISCONTINUITY,
                            "align" => BlockFlags::ALIGNMENT,
                            "omitted" => BlockFlags::OMITTED,
                            other => return Err(rejected("clock source", format!("no flag {other}"))),
                        };
                }
                let header = BlockHeader {
                    first_sample_time: TimePoint::new(domain, first),
                    len: u32::try_from(len).map_err(|e| rejected("clock source", e))?,
                    channels: 1,
                    direction: Direction::Rx,
                    valid: ChannelMask::full(1),
                    flags,
                    lost: op["lost"].as_u64(),
                    contract: cf32(),
                };
                self.last_end = Some(header.end_time().map_err(|e| rejected("clock source", e))?);
                let bytes: Vec<u8> = (0..len).flat_map(|k| ((first + k) as f32).to_le_bytes().into_iter().chain(0f32.to_le_bytes())).collect();
                let block = Arc::new(SampleBlock::new_host(header, HOST_MEMORY, bytes.into(), 8).map_err(|e| rejected("clock source", e))?);
                for link in &self.out {
                    if link.publish(block.clone()) == PublishOutcome::Full {
                        return Err(rejected("clock source", "the output link is full"));
                    }
                }
            }
            Some(verb @ ("stop" | "start_rx")) => {
                // A Stop or a `start_rx` of a resource's stream, `<resource>/<path>`, at once (the Provider admits it from a component like any other Action).
                let target = op["target"].as_str().unwrap_or_default();
                let (resource, path) = target.split_once('/').unwrap_or((target, ""));
                let target = Target::Resource { resource: Ident::parse(resource).map_err(|e| rejected("clock source", e))?, path: path.to_owned() };
                actions.push(if verb == "stop" {
                    Action::Stop { target: Some(target) }
                } else {
                    Action::Command { target, ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").expect("a valid verb"), params: Default::default(), at: None }
                });
            }
            Some("timer") => {
                // A timer of its own `after` root ticks from now, whose turn runs the next script step: the radio's blocks stop with its stream, and a Run needs something booked to go on.
                let until = self.until.ok_or_else(|| rejected("clock source", "no turn yet"))?;
                self.timers += 1;
                actions.push(Action::SetTimer {
                    target: Target::Component { component: self.me.clone().expect("prepared") },
                    at: AbsoluteDeadline::new(TimePoint::new(root, ticks(until) + num(op, "after")?)),
                    token: self.timers,
                });
            }
            Some("capture") => {
                let (output, samples, at) = (op["output"].as_str().unwrap_or_default().to_owned(), num(op, "samples")?, num(op, "at")?);
                SUBMITTED.lock().unwrap_or_else(|e| e.into_inner()).push(Submitted { output: output.clone(), samples, at });
                actions.push(Action::Command {
                    target: Target::Output { output: Ident::parse(&output).map_err(|e| rejected("clock source", e))? },
                    ns: Namespace::parse("sink").expect("a valid namespace"),
                    verb: Ident::parse("capture").expect("a valid verb"),
                    params: BTreeMap::from([(Key::parse("sink.capture_samples").expect("a valid key"), Value::Scalar(Scalar::Int(samples)))]),
                    at: Some(AbsoluteDeadline::new(TimePoint::new(root, at))),
                });
            }
            other => return Err(rejected("clock source", format!("no operation {other:?}"))),
        }
        Ok(())
    }
}

impl Component for Source {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        let Some(Value::Scalar(Scalar::Str(script))) = param(&ctx, params::SCRIPT) else { return Err(rejected("clock source", "no script")) };
        self.script = serde_json::from_str(script).map_err(|e| rejected("clock source", format!("the script is not JSON steps: {e}")))?;
        for attached in &ctx.links {
            match (&attached.endpoint, attached.port.as_str()) {
                (Endpoint::StreamIn(link), "rx") => self.rx = Some(link.clone()),
                (Endpoint::StreamOut(link), "out") => self.out.push(link.clone()),
                _ => return Err(rejected("clock source", format!("unexpected link end on port {}", attached.port))),
            }
        }
        if self.rx.is_none() {
            return Err(rejected("clock source", "port rx is not linked"));
        }
        self.me = Some(ctx.descriptor.id.clone());
        self.port = Some(PortRef { component: ctx.descriptor.id.clone(), port: Ident::parse("out").expect("a valid port name") });
        self.clocks = Some(ctx.clocks.clone());
        self.root = Some(ctx.time.primary_root());
        Ok(())
    }

    fn step(&mut self, until: TimePoint, _params: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        // One script step per trigger block and per turn, so that the consumers of the source's link take their turn between two script steps.
        let Some((_, _)) = self.rx.clone().expect("prepared").receive() else { return Ok(StepOutcome { progressed: false }) };
        self.until = Some(until);
        self.next_step(out)?;
        Ok(StepOutcome { progressed: true })
    }

    /// OD6 at stop: a clock the script left running ends where its last block ended (or at its origin when it published none), like a Provider's at the end of its stream.
    fn stop(&mut self, _mode: ezsdr_kernel::module_api::StopMode) -> Result<(), ModuleError> {
        let (Some(clocks), Some(domain)) = (self.clocks.clone(), self.domain.take()) else { return Ok(()) };
        let root = self.root.expect("prepared");
        let at = root_end(&clocks, self.last_end.unwrap_or(TimePoint::new(domain, 0)), root)?;
        clocks.end(domain, at).map_err(|e| rejected("clock source", e))
    }

    fn on_timer(&mut self, _token: u64, _at: TimePoint, until: TimePoint, _params: &Params<'_>, out: &mut Out) -> Result<(), ModuleError> {
        self.until = Some(until);
        self.next_step(out)
    }

    fn cleanup(&mut self) {
        self.rx = None;
        self.out.clear();
        self.clocks = None;
    }
}

/// The compiled-in scripted source.
pub fn source() -> Implementation {
    Implementation { id: SOURCE_ID.to_owned(), hash: hash_of(SOURCE_ID), make: || Box::new(Source::default()) }
}

// ---- the tap ----

/// One block a tap received: which tap, the header, the bytes and the carry that came with it.
#[derive(Clone, PartialEq, Debug)]
pub struct Tapped {
    /// The tap component's id.
    pub who: String,
    /// The block's header.
    pub header: BlockHeader,
    /// The block's bytes.
    pub bytes: Vec<u8>,
    /// What the link dropped before it.
    pub carry: DropCarry,
}

/// Every block a tap received, in order; process-wide like [`SUBMITTED`].
pub static TAPPED: Mutex<Vec<Tapped>> = Mutex::new(Vec::new());

/// A component with one in port `in` that writes every block it receives into [`TAPPED`].
#[derive(Default)]
struct Tap {
    who: String,
    link: Option<Arc<dyn DataLink>>,
}

impl Component for Tap {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.who = ctx.descriptor.id.to_string();
        self.link = ctx.links.iter().find_map(|a| if let (Endpoint::StreamIn(link), "in") = (&a.endpoint, a.port.as_str()) { Some(link.clone()) } else { None });
        self.link.as_ref().map(|_| ()).ok_or_else(|| rejected("clock tap", "port in is not linked"))
    }

    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, _out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let mut progressed = false;
        while let Some((block, carry)) = self.link.as_ref().expect("prepared").receive() {
            progressed = true;
            TAPPED.lock().unwrap_or_else(|e| e.into_inner()).push(Tapped { who: self.who.clone(), header: block.header().clone(), bytes: block.host_bytes().expect("host bytes").to_vec(), carry });
        }
        Ok(StepOutcome { progressed })
    }

    fn cleanup(&mut self) {
        self.link = None;
    }
}

/// The compiled-in tap.
pub fn tap() -> Implementation {
    Implementation { id: TAP_ID.to_owned(), hash: hash_of(TAP_ID), make: || Box::new(Tap::default()) }
}

/// Every reference component, for the rig's assembly of the native Executor.
pub fn implementations() -> Vec<Implementation> {
    vec![source(), gate(), decimator(), tap()]
}
