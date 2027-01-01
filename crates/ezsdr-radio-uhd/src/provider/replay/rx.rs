//! uhd-rx for a receive Replay stream (RM-40, UR-17): the single-stream owner. A segment is recorded into each port's share of the device memory, checked at `2 w_r` after its start and
//! issued again when the radio did not run it, ended at its cut, settled when its counts stand still, and queued for its readout in the order the segments were booked. One thread a stream, one `pass` a
//! turn, no lock held across a device call, no wait but the run loop's and a `recv`'s. The head of the queue is read out a chunk and a port at a time and published as a host receive's blocks are. The start check and the cut are the device's instants, bounded on the host's clock so that a device clock that stands still holds
//! nothing (UR-29a); the quiet windows are the host's.
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration as Wall;

use ezsdr_hostmem::HostPool;
use ezsdr_kernel::event::{EventKind, Severity};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::stream::{BlockFlags, BlockHeader, Direction};
use ezsdr_kernel::time::{Rational, SampleClockHandle, TimePoint};
use ezsdr_radio::channels::RxView;
use ezsdr_radio::kinds;
use ezsdr_radio::payloads::{LateCommandPayload, RxUnreadPayload, StartLeadShortPayload};
use ezsdr_radio::replay::{self, Readout, RxIntervals, SegmentEnd, Span};
use ezsdr_radio::timeline::{Channels, Config, Kind, StreamKey};
use ezsdr_radio::{rx_link, x3xx};
use serde_json::json;

use super::super::control::Planned;
use super::super::core::{Claim, Core, Streams, applied_key, lock, stream_key};
use super::super::rx::{RxCmd, publish_views};
use super::arm::{STALL_MARGIN, SWEEP_BOUND, SWEEP_PASSES, Sweep, Swept};
use super::block::{self, Why};
use super::call::ReplayCall;
use crate::device::{Device, DeviceError, Dir, Iq};
use crate::replay::{PlayOutcome, ReplayPlay, ReplayRecv};
use ezsdr_kernel::module_api::StopMode;

/// `w_r` (RM-40) in root ticks at `ratio` root ticks a sample: one packet of the Replay's path, as the profile declares it, and the delivery allowance.
fn window(core: &Core, ratio: Rational) -> i64 {
    replay::rx_window_ticks(x3xx::RX_REPLAY_PACKET_SAMPLES, ratio, core.ticks(x3xx::DELIVERY_ALLOWANCE_NS), core.ticks(x3xx::RX_WAIT_MAX_NS))
}

/// The declared readout of a segment (RM-40): ready `2 w_r` after its cut at `at`, and as long as `samples` of `channels` channels take.
fn declared(core: &Core, order: u64, at: i64, ratio: Rational, channels: u32, samples: i64) -> Readout {
    let terms = core.description.rx_replay.expect("a receive Replay radio");
    let ready = at.saturating_add(window(core, ratio).saturating_mul(2));
    Readout { order, ready, dur: core.ticks(replay::readout_ns(&terms, (samples as u64).saturating_mul(u64::from(channels) * 4))) }
}

/// RM-40: the segments the receive streams' lines still hold with a cut above sample 0, as the queue's bookings.
fn booked(core: &Core, streams: &Streams) -> Vec<(usize, Readout)> {
    let mut booked = Vec::new();
    for k in 0..streams.count(Dir::Rx) {
        for segment in streams.line(stream_key(Dir::Rx, k)).into_iter().flat_map(|line| &line.plan) {
            if let (Some(order), Some(cut)) = (segment.by, segment.cut.filter(|cut| *cut > 0)) {
                let at = segment.instant(cut).unwrap_or(i64::MAX);
                booked.push((k, declared(core, order, at, segment.config.ratio, segment.config.channels.count(), cut)));
            }
        }
    }
    booked
}

/// RM-40: the ready instant of a `start_rx` of `stream` received at `now`; `now` on a host radio and on a stream with no line. The caller holds `streams`.
pub(crate) fn ready(core: &Core, streams: &Streams, stream: StreamKey, now: i64) -> i64 {
    match streams.line(stream) {
        Some(line) if core.description.rx_replay.is_some() => streams.rx_readouts.ready(&booked(core, streams), stream.1 as usize, now, window(core, line.stream.config.ratio)),
        _ => now,
    }
}

/// RM-40: a `Stop` or a refusal at `now` may take a booking off the queue: called before it is booked. The caller holds `streams`.
pub(crate) fn release(core: &Core, streams: &mut Streams, now: i64) {
    if core.description.rx_replay.is_some() {
        let planned = booked(core, streams);
        streams.rx_readouts.release(&planned, now);
    }
}

/// As `STALL_MARGIN`, once the Run has ended: the join waits 1 s for the owner in all, and a host clock may be ahead of the device's by this much over a long record.
const END_MARGIN: Wall = Wall::from_millis(100);

/// R (design 8c RX 6.5): the times one chunk of a readout is read again before the rest of the segment is given up. Fixed by the owner (2026-12-23).
const READOUT_RETRIES: u32 = 3;

/// A device instant with the host instant it was expected at when first set: the device's clock decides, and the host's only bounds a clock that stands still or runs behind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Due {
    tick: i64,
    host: Wall,
}

impl Due {
    fn reached(self, now: i64, host_now: Wall, margin: Wall) -> bool {
        now >= self.tick || host_now >= self.host + margin
    }

    /// `ticks` (`wall` on the host's clock) later.
    fn after(self, ticks: i64, wall: Wall) -> Due {
        Due { tick: self.tick.saturating_add(ticks), host: self.host + wall }
    }
}

/// One port of one segment. `s` is the sample its record begins at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PortState {
    /// Its radio has a command; the start is checked at `check_at`.
    Armed { s: i64, check_at: Due, reissued: bool },
    /// It recorded nothing by the check (or its start had passed before the command): its radio is stopped, or was never commanded, and it is read once more at `until`.
    Rechecking { s: i64, until: Wall, reissued: bool },
    /// The start was seen.
    Recording { s: i64 },
    /// STOPped: quiet when its count is `words` again a window after `from`, unusable past `deadline`.
    Stopped { s: i64, words: u64, from: Wall, deadline: Wall },
    /// What it holds: samples `[s, g)` are guaranteed.
    Settled { s: i64, g: i64 },
    /// It recorded nothing: its start is the segment's cut.
    Never,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PortRec {
    /// The device's own Replay port.
    pub port: usize,
    share: Span,
    pub state: PortState,
}

/// The segment the owner holds, from its first command to its last tail.
pub(crate) struct Seg {
    /// The booking order of its `start_rx` (RM-40).
    by: u64,
    origin: i64,
    config: Config,
    /// The instant a timed `start_rx` asked for, when this segment begins later than that and has not told it (RM-25).
    late: Option<i64>,
    /// Root ticks a sample.
    n: i64,
    /// The bound its `start_rx` asked for: the record's length, whatever cuts the segment.
    samples: i64,
    /// `w_r` in root ticks.
    w: i64,
    pub ports: Vec<PortRec>,
    /// The cut the plan gives and its instant, fixed when first seen.
    cut_at: Option<(i64, Due)>,
    /// The segment's SampleClock as declared before its commands, until a block registers it (RM-3, RM-25).
    handle: Option<SampleClockHandle>,
    /// The registered one: it ends at the cut.
    domain: Option<ClockDomainId>,
}

impl Seg {
    fn tick(&self, sample: i64) -> i64 {
        self.origin.saturating_add(sample.saturating_mul(self.n))
    }

    /// Whether a port recorded nothing, so that no sample is common to all.
    fn has_never(&self) -> bool {
        self.ports.iter().any(|rec| rec.state == PortState::Never)
    }
}

/// The one command under way of a readout.
enum Attempt {
    /// None: the next chunk and port are commanded at their instant.
    Next,
    /// The packets of the command marked `mark` are taken: `seen` once its first one arrived.
    Taking { mark: i64, deadline: Wall, seen: bool, data: Vec<Iq> },
    /// The port was STOPped: what is on the way is thrown away, until an end of burst or a `w_r` without a packet; unusable past `bound`.
    Draining { bound: Wall },
}

/// The readout of a settled segment (design 8c RX 6.5): `[A, B)` in chunks, each read port by port and published once every port has it.
pub(crate) struct Reading {
    seg: Box<Seg>,
    /// `p` moves with each block handed to the links.
    intervals: RxIntervals,
    c: i64,
    /// The host instant the readout began: a chunk is not asked for before its time at the link's rate.
    began: Wall,
    /// The first sample of the chunk under way.
    chunk: i64,
    /// The port of it that is read; the ones before have it.
    port: usize,
    /// How often this port's chunk was read again.
    retries: u32,
    attempt: Attempt,
    /// Each port's samples from sample `p` on that no block has carried.
    held: Vec<Vec<Iq>>,
    /// The end of the last block a link accepted: a block beginning later has a gap (RM-38).
    accepted: i64,
    discards: rx_link::Discards,
    buf: Vec<Iq>,
    pool: HostPool,
    pool16: HostPool,
}

#[cfg(test)]
impl State {
    /// A readout command is out.
    pub(super) fn taking(&self) -> bool {
        matches!(self, State::Reading(r) if matches!(r.attempt, Attempt::Taking { .. }))
    }
}

/// Where the stream's owner is: one segment at a time.
pub(crate) enum State {
    /// Swept, no segment: the next planned one begins.
    Idle,
    /// The ports record.
    Recording(Box<Seg>),
    /// Settled: waits to be the head of the radio's readout queue.
    Queued { seg: Box<Seg>, intervals: RxIntervals, c: i64 },
    /// The head of the queue: its record is read out and published.
    Reading(Box<Reading>),
    /// The ports' inputs are emptied, a step a pass.
    Sweeping(Sweep, usize),
    /// The Run has ended: nothing more, until `Shutdown`.
    Ended,
    /// The device is lost: no call, no tail.
    Lost,
}

/// What the lines say of the held segment, read in one section of `streams`.
struct Plan {
    /// The cut and whether it is an outside one: a `Stop`'s or an end's, and after the Run's end the segment's own bound too. `None`: the segment left the plan.
    cut: Option<(i64, bool)>,
    ended: Option<StopMode>,
}

pub(crate) struct ReplayRx {
    core: Arc<Core>,
    k: usize,
    cmds: Receiver<RxCmd>,
    device: usize,
    /// `prepare`'s clock handle, the first segment's (RM-3).
    declared: Option<SampleClockHandle>,
    /// The origin the next segment is planned at or after.
    from: i64,
    /// The order of the segment a non-empty port sent back to the sweep: it is sent back once.
    retried: Option<u64>,
    /// Each port's last readout command's mark: a packet of another command is told by it.
    marks: std::collections::BTreeMap<usize, i64>,
    state: State,
}

impl ReplayRx {
    pub fn new(core: Arc<Core>, k: usize, cmds: Receiver<RxCmd>, declared: Option<SampleClockHandle>, channels: Channels) -> ReplayRx {
        let device = channels.iter().next().map_or(0, |channel| core.rx_place(channel as usize).0);
        ReplayRx { core, k, cmds, device, declared, from: i64::MIN, retried: None, marks: Default::default(), state: State::Idle }
    }

    pub fn run(mut self) {
        let host = self.core.device.host();
        let mut shutdown = false;
        loop {
            shutdown |= matches!(self.cmds.try_recv(), Ok(RxCmd::Shutdown(_)) | Err(TryRecvError::Disconnected));
            let busy = self.pass();
            if shutdown && matches!(self.state, State::Idle | State::Ended | State::Lost) {
                return;
            }
            if !busy {
                host.sleep(self.idle());
            }
        }
    }

    /// What the run loop sleeps after a turn that found nothing to do: 1 ms, or less when a readout command is due before that.
    fn idle(&self) -> Wall {
        let ms = Wall::from_millis(1);
        match &self.state {
            State::Reading(reading) => self.command_at(reading).saturating_sub(self.core.device.host().now()).min(ms),
            _ => ms,
        }
    }

    /// The host instant the next command of a readout is due: its start plus the time the bytes before the chunk take on the link.
    fn command_at(&self, r: &Reading) -> Wall {
        let terms = self.core.description.rx_replay.expect("a receive Replay radio");
        let before = (r.chunk - r.intervals.a) as u64 * 4 * r.seg.ports.len() as u64;
        r.began + Wall::from_nanos(replay::chunk_issue_ns(&terms, before) as u64)
    }

    #[cfg(test)]
    pub(crate) fn state(&self) -> &State {
        &self.state
    }

    /// One turn: the state's step. True when the owner went to another state.
    pub(crate) fn pass(&mut self) -> bool {
        if self.core.is_lost() {
            if let State::Reading(reading) = std::mem::replace(&mut self.state, State::Lost) {
                self.end_clock(&reading.seg, reading.c);
            }
            return false;
        }
        let state = std::mem::replace(&mut self.state, State::Idle);
        let before = std::mem::discriminant(&state);
        let step = match state {
            State::Idle => self.begin(),
            State::Recording(seg) => self.record(seg),
            State::Queued { seg, intervals, c } => Ok(self.queued(seg, intervals, c)),
            State::Reading(mut reading) => match self.read(&mut reading) {
                Ok(None) => Ok(State::Reading(reading)),
                Ok(Some(state)) => Ok(state),
                // A loss: the registered clock ends at its cut all the same, and nothing else is told.
                Err(error) => {
                    self.end_clock(&reading.seg, reading.c);
                    Err(error)
                }
            },
            State::Sweeping(sweep, port) => self.sweeping(sweep, port),
            done @ (State::Ended | State::Lost) => Ok(done),
        };
        // Only a loss comes out of a step as an error: every other failure is that step's to handle.
        self.state = step.unwrap_or_else(|error| {
            self.core.publish_loss(&error);
            State::Lost
        });
        // A `recv` waits by itself: the run loop sleeps only when nothing is on the way and no command is due.
        before != std::mem::discriminant(&self.state)
            || matches!(&self.state, State::Reading(reading) if !matches!(reading.attempt, Attempt::Next) || self.core.device.host().now() >= self.command_at(reading))
    }

    fn key(&self) -> StreamKey {
        stream_key(Dir::Rx, self.k)
    }

    /// A call's answer: a loss goes up, any other failure is recorded and is `None`.
    fn answer<T>(&self, answer: Result<T, DeviceError>) -> Result<Option<T>, DeviceError> {
        match answer {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.lost => Err(error),
            Err(error) => {
                self.core.reject_note(json!({ "what": "rx_replay_owner_error", "stream": self.k, "error": error.message }));
                Ok(None)
            }
        }
    }

    /// The device's time; the Authority's, the same root, when the read fails without a loss.
    fn now(&self, call: &ReplayCall) -> Result<i64, DeviceError> {
        Ok(self.answer(call.now())?.unwrap_or_else(|| self.core.now()))
    }

    /// The radio does not take another start until the device is opened again (UR-39).
    fn unusable(&self, port: usize) {
        lock(self.core.replay_block(self.device)).set_unusable((Dir::Rx, self.k), Some((port, Why::Record)));
    }

    /// The next planned segment: configured, its ports' records set and empty, then their radios commanded (design 8c RX 6.1).
    fn begin(&mut self) -> Result<State, DeviceError> {
        let (core, key) = (self.core.clone(), self.key());
        let next = lock(&core.streams).next_segment(&core, key, self.from);
        let Some(next) = next else { return Ok(State::Idle) };
        let (Some(by), origin) = (next.segment.by, next.segment.origin) else {
            self.from = next.segment.origin.saturating_add(1);
            return Ok(State::Idle);
        };
        if let Some((port, why)) = core.unusable_port() {
            self.refuse(&next, None, DeviceError::failed(super::tx::text::unusable_for(port, why)));
            return Ok(State::Idle);
        }
        match core.owner_configure_only(Dir::Rx, self.k, &next) {
            Ok(true) => {}
            Ok(false) => return Ok(State::Idle),
            Err((error, claim)) => {
                self.refuse(&next, Some(claim), error);
                return Ok(State::Idle);
            }
        }
        let planned = |streams: &Streams| !streams.ended && streams.line(key).is_some_and(|line| line.plan.iter().any(|segment| segment.by == Some(by) && segment.origin == origin));
        // The plan's segment has no bound once a `Stop` cut it: the record is as long as its `start_rx` asked, which one stopped meanwhile (RM-46) no longer says.
        let samples = {
            let streams = lock(&core.streams);
            let item = streams.line(key).filter(|_| planned(&streams)).and_then(|line| line.items.iter().find(|item| item.seq == by));
            item.and_then(|item| match item.kind {
                Kind::Start { bound } => bound,
                _ => None,
            })
        };
        let Some(samples) = samples else { return Ok(State::Idle) };
        let call = ReplayCall::new(&core, self.device);
        let dram = lock(core.replay_block(self.device)).dram.clone();
        let align = core.description.rx_replay.expect("a receive Replay radio").record_align_samples;
        let n = next.segment.config.ratio.num() as i64;
        let (mut ports, mut words_left) = (Vec::new(), None);
        for channel in next.set().iter() {
            let (_, port) = core.rx_place(channel as usize);
            let share = dram.as_ref().and_then(|dram| dram.shares.get(port).copied());
            let span = share.and_then(|share| replay::record_span(share, 0, samples as u64, align));
            let (Some(share), Some(span)) = (share, span) else {
                self.refuse(&next, None, DeviceError::failed(format!("UR-17: Replay port {port} has no room for {samples} samples")));
                return Ok(State::Idle);
            };
            ports.push(PortRec { port, share, state: PortState::Never });
            match call.record_local(port, span.start, span.len).and_then(|()| call.fullness_local(port)) {
                Ok(0) => {}
                Ok(_) => words_left = Some(port),
                Err(error) if error.lost => return Err(error),
                Err(error) => {
                    self.refuse(&next, None, error);
                    return Ok(self.sweep(&ports, window(&core, next.segment.config.ratio)));
                }
            }
        }
        let w = window(&core, next.segment.config.ratio);
        // Words of an earlier record would head this one: swept and begun again, once a segment, and after that the port does not stop.
        if let Some(port) = words_left {
            if self.retried.replace(by) == Some(by) {
                self.unusable(port);
                self.refuse(&next, None, DeviceError::failed(super::tx::text::unusable_for(port, Why::Record)));
                return Ok(State::Idle);
            }
            return Ok(self.sweep(&ports, w));
        }
        // The configure and the records took time: the segment, the Run and the device are looked at again before a radio is commanded.
        core.probe("rx_replay_before_first_command", None);
        if !planned(&lock(&core.streams)) || core.is_lost() {
            return Ok(State::Idle);
        }
        // RM-3: the segment's clock is `prepare`'s for the first one begun, else declared here, before any command; a block registers it.
        if self.declared.as_ref().is_none_or(|handle| handle.root_ticks_per_tick() != next.segment.config.ratio) {
            match core.clocks.declare_sample_clock(core.stream_node(Dir::Rx, self.k), core.root, next.segment.config.ratio) {
                Ok(handle) => self.declared = Some(handle),
                Err(error) => {
                    self.refuse(&next, None, DeviceError::failed(format!("UR-25: {error}")));
                    return Ok(self.sweep(&ports, w));
                }
            }
        }
        let host = core.device.host();
        let mut check_at = None;
        for at in 0..ports.len() {
            core.probe("rx_replay_before_command", None);
            let now = self.now(&call)?;
            // The start has passed: no command; the recheck reads an empty port and issues again (design 8c RX 6.4).
            if now >= origin {
                ports[at].state = PortState::Rechecking { s: 0, until: host.now(), reissued: false };
                continue;
            }
            if check_at.is_none() {
                self.start_lead(origin, now);
                check_at = Some(self.due(origin.saturating_add(w.saturating_mul(2)), now));
            }
            if let Err(error) = call.rx_start_local(ports[at].port, (samples as u64).saturating_mul(n as u64), origin) {
                if error.lost {
                    return Err(error);
                }
                // The failing command may have reached its radio: that one is stopped too.
                for (i, rec) in ports[..=at].iter().enumerate() {
                    if (i == at || matches!(rec.state, PortState::Armed { .. })) && self.answer(call.rx_stop(Some(rec.port)))?.is_none() {
                        self.unusable(rec.port);
                    }
                }
                self.refuse(&next, None, error);
                return Ok(self.sweep(&ports, w));
            }
            ports[at].state = PortState::Armed { s: 0, check_at: check_at.expect("set above"), reissued: false };
        }
        let handle = self.declared.take().map(|handle| core.with_frequencies(handle, next.set()));
        {
            let mut streams = lock(&core.streams);
            if planned(&streams) {
                streams.started(key, origin, next.segment.config);
            }
        }
        let late = ezsdr_radio::timeline::late_start(next.settings.as_ref().and_then(|settings| settings.asked), origin, next.segment.config.ratio);
        Ok(State::Recording(Box::new(Seg { by, origin, config: next.segment.config, late, n, samples, w, ports, cut_at: None, handle, domain: None })))
    }

    /// RM-25, UR-25: a start issued with less than the declared command lead before its origin is reported, as a host start is.
    fn start_lead(&self, origin: i64, now: i64) {
        let core = &self.core;
        if let Some(left) = ezsdr_radio::timeline::lead_left(origin, now, core.ticks(core.description.timing.min_timed_command_lead_ns)) {
            let payload = StartLeadShortPayload { requested: core.at(origin), configured: core.at(now), lead_left_ns: core.ns(left), min_lead_ns: core.description.timing.min_timed_command_lead_ns };
            core.emit(&core.stream_node(Dir::Rx, self.k), kinds::START_LEAD_SHORT, Severity::Warning, serde_json::to_value(payload).expect("a payload"));
        }
    }

    /// Device tick `tick` and the host instant it is expected at, the device's time being `now`.
    fn due(&self, tick: i64, now: i64) -> Due {
        Due { tick, host: self.core.device.host().now() + Wall::from_nanos(self.core.ns(tick.saturating_sub(now).max(0)) as u64) }
    }

    /// The whole samples' words a count of `bytes` is: a DRAM word is `record_align_samples` samples of 4 bytes.
    fn words(&self, bytes: u64) -> u64 {
        bytes / (4 * self.core.description.rx_replay.expect("a receive Replay radio").record_align_samples.max(1))
    }

    /// The segment is refused at its instant: its `start_rx` Action is named, the stream halts (RM-25) and its order leaves the queue.
    fn refuse(&mut self, next: &Planned, claim: Option<Claim>, error: DeviceError) {
        let (core, key) = (self.core.clone(), self.key());
        core.probe("rx_replay_before_refuse", None);
        // UR-29: a lost device books nothing more.
        if core.publish_loss(&error) || core.is_lost() {
            if let Some(claim) = claim {
                lock(&core.streams).give_back(claim);
            }
            return;
        }
        let mut streams = lock(&core.streams);
        core.probe("refused_booking", Some(&streams));
        let Some(refused) = streams.refuse(&core, key, next, &error) else {
            if let Some(claim) = claim {
                streams.give_back(claim);
            }
            return core.release_streams(streams);
        };
        // RM-40: the order leaves the queue with the mark the refusal may have given it, also when the line could not drop the segment.
        if let Some(by) = next.segment.by {
            streams.rx_readouts.forget(by);
        }
        if let Some(claim) = claim {
            streams.give_back(claim);
        }
        core.release_streams(streams);
        if !refused {
            self.from = next.segment.origin.saturating_add(1);
        }
        core.device_failed(next.settings.as_ref().and_then(|settings| settings.action()), "command", &error);
    }

    /// STOPs the port's radio and takes its count: the start of its quiet window. A port whose STOP or count fails is unusable and keeps what its start promises.
    fn halt(&self, call: &ReplayCall, seg_w: i64, rec: &mut PortRec, s: i64) -> Result<bool, DeviceError> {
        let words = match self.answer(call.rx_stop(Some(rec.port)))? {
            Some(()) => self.answer(call.fullness_local(rec.port))?,
            None => None,
        };
        let host = self.core.device.host();
        let w = Wall::from_nanos(self.core.ns(seg_w) as u64);
        rec.state = match words {
            Some(bytes) => PortState::Stopped { s, words: self.words(bytes), from: host.now(), deadline: host.now() + w * 4 },
            None => {
                self.unusable(rec.port);
                PortState::Settled { s, g: s }
            }
        };
        Ok(words.is_some())
    }

    fn plan(&self, seg: &Seg) -> Plan {
        let streams = lock(&self.core.streams);
        let cut = streams
            .line(self.key())
            .and_then(|line| line.plan.iter().find(|segment| segment.by == Some(seg.by) && segment.origin == seg.origin))
            .map(|segment| (segment.cut.unwrap_or(seg.samples), segment.bound.is_none() || streams.stop.is_some()));
        Plan { cut, ended: streams.stop.map(|(_, mode)| mode) }
    }

    /// The segment's recording, one turn: each port's state (the table of design 8c RX 6.3, 6.4), then the settled segment once every port has one.
    fn record(&mut self, mut seg: Box<Seg>) -> Result<State, DeviceError> {
        let core = self.core.clone();
        let call = ReplayCall::new(&core, self.device);
        let host = core.device.host();
        core.probe("rx_replay_record_turn", None);
        let plan = self.plan(&seg);
        let now = self.now(&call)?;
        // Out of the plan is looked at before the Run's end: a Run that ended before the origin leaves only the STOPs.
        let (Some((cut, external)), false) = (plan.cut, plan.ended == Some(StopMode::Abort)) else {
            return self.give_up(&call, &seg, plan.ended, now);
        };
        if seg.cut_at.is_none_or(|(seen, _)| seen != cut) {
            seg.cut_at = Some((cut, self.due(seg.tick(cut), now)));
        }
        let host_now = host.now();
        let w = Wall::from_nanos(core.ns(seg.w) as u64);
        // The Run's end is at or after every cut: however the device's clock reads, the cut's instant is now.
        let margin = if plan.ended.is_some() { END_MARGIN } else { STALL_MARGIN };
        let (_, cut_due) = seg.cut_at.as_mut().expect("set above");
        if plan.ended.is_some() {
            *cut_due = Due { tick: cut_due.tick.min(now), host: cut_due.host.min(host_now) };
        }
        let past = cut_due.reached(now, host_now, margin);
        // RM-25: a late start is told once its origin has passed, or before it settles by the host's clock (UR-29a); a segment that left the plan before never began.
        if now >= seg.origin || past {
            if let Some(asked) = seg.late.take() {
                let origin = core.at(seg.origin);
                let payload = serde_json::to_value(LateCommandPayload { requested: core.at(asked), applied: Some(origin) }).expect("a payload");
                core.emit_at(&core.stream_node(Dir::Rx, self.k), kinds::LATE_COMMAND, Severity::Warning, payload, origin);
            }
        }
        // `w_r` past the cut.
        let late = cut_due.after(seg.w, w).reached(now, host_now, margin);
        let align = core.description.rx_replay.expect("a receive Replay radio").record_align_samples;
        let samples = seg.samples;
        let mut broken = false;
        for at in 0..seg.ports.len() {
            let mut rec = seg.ports[at];
            match rec.state {
                PortState::Armed { s, .. } | PortState::Recording { s } => {
                    let check = matches!(rec.state, PortState::Armed { check_at, .. } if check_at.reached(now, host_now, margin));
                    let armed = match rec.state {
                        PortState::Armed { reissued, .. } => Some(reissued),
                        _ => None,
                    };
                    // A cut at or before the port's start needs no word: `stop_words` is 0.
                    if past || check {
                        match self.answer(call.fullness_local(rec.port))? {
                            None => {
                                self.answer(call.rx_stop(Some(rec.port)))?;
                                self.unusable(rec.port);
                                (rec.state, broken) = (PortState::Settled { s, g: s }, true);
                            }
                            Some(bytes) => {
                                let words = self.words(bytes);
                                if words.saturating_mul(align) == (samples - s) as u64 {
                                    rec.state = PortState::Settled { s, g: samples };
                                } else if (external && words >= replay::stop_words(s as u64, cut as u64, samples as u64, align)) || ((external || armed.is_none()) && late) {
                                    broken |= !self.halt(&call, seg.w, &mut rec, s)?;
                                } else if check && words > 0 {
                                    rec.state = PortState::Recording { s };
                                } else if check {
                                    match self.answer(call.rx_stop(Some(rec.port)))? {
                                        Some(()) => rec.state = PortState::Rechecking { s, until: host.now() + w, reissued: armed == Some(true) },
                                        None => {
                                            self.unusable(rec.port);
                                            (rec.state, broken) = (PortState::Settled { s, g: s }, true);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                PortState::Stopped { s, words, from, deadline } if host_now >= from + w => match self.answer(call.fullness_local(rec.port))? {
                    Some(bytes) if self.words(bytes) == words => {
                        rec.state = PortState::Settled { s, g: replay::guaranteed_end(s as u64, words, samples as u64, false, align) as i64 };
                    }
                    // Another window only if it ends by the deadline.
                    Some(bytes) if host.now() + w <= deadline => rec.state = PortState::Stopped { s, words: self.words(bytes), from: host.now(), deadline },
                    _ => {
                        self.unusable(rec.port);
                        (rec.state, broken) = (PortState::Settled { s, g: s }, true);
                    }
                },
                _ => {}
            }
            seg.ports[at] = rec;
        }
        // The silent ports are read again in one turn, once every commanded port has been looked at and the window of the one STOPped last has passed: they are issued again at one sample with one event,
        // though each STOP takes time. A start that passed between two commands leaves one port uncommanded and one that may be silent too.
        let silent = seg.ports.iter().filter_map(|rec| if let PortState::Rechecking { until, .. } = rec.state { Some(until) } else { None }).max();
        let unseen = seg.ports.iter().any(|rec| matches!(rec.state, PortState::Armed { .. }));
        if silent.is_some_and(|until| host_now >= until) && !unseen && !broken && !seg.has_never() {
            broken = self.reread(&call, &mut seg, now, external, past)?;
        }
        // No common interval is left, or a port is given up: the others stop now.
        if broken || seg.has_never() {
            for rec in &mut seg.ports {
                match rec.state {
                    PortState::Armed { s, .. } | PortState::Recording { s } => {
                        self.halt(&call, seg.w, rec, s)?;
                    }
                    // Its radio is stopped already, or was never commanded.
                    PortState::Rechecking { .. } => rec.state = PortState::Never,
                    _ => {}
                }
            }
        }
        // A segment given up early settles at its cut all the same, with the cut the plan has then (RM-25, RM-40): until then no call is left to make.
        if past && seg.ports.iter().all(|rec| matches!(rec.state, PortState::Settled { .. } | PortState::Never)) { self.settle(seg, cut, now) } else { Ok(State::Recording(seg)) }
    }

    /// The second read of the ports whose radios did not run their command, and their one second issue (design 8c RX 6.4), unless a port is given up: then the segment has no common interval to save.
    /// True when a port became unusable.
    fn reread(&self, call: &ReplayCall, seg: &mut Seg, now: i64, external: bool, past: bool) -> Result<bool, DeviceError> {
        let core = &self.core;
        let host = core.device.host();
        let w = Wall::from_nanos(core.ns(seg.w) as u64);
        let mut empty = Vec::new();
        for at in 0..seg.ports.len() {
            let PortRec { port, state: PortState::Rechecking { s, reissued, .. }, .. } = seg.ports[at] else { continue };
            seg.ports[at].state = match self.answer(call.fullness_local(port))? {
                None => {
                    self.unusable(port);
                    seg.ports[at].state = PortState::Settled { s, g: s };
                    return Ok(true);
                }
                Some(bytes) if bytes > 0 => PortState::Stopped { s, words: self.words(bytes), from: host.now(), deadline: host.now() + w * 4 },
                // Issued again once only: a radio that did not run that either records nothing (design 8c RX S9c).
                Some(_) if external || reissued => PortState::Never,
                Some(_) => {
                    empty.push(at);
                    continue;
                }
            };
        }
        if empty.is_empty() || seg.has_never() {
            return Ok(false);
        }
        let align = core.description.rx_replay.expect("a receive Replay radio").record_align_samples;
        let align_i = align as i64;
        let lead = core.ticks(ezsdr_radio::timeline::start_lead_ns(&core.description.timing));
        let behind = now.saturating_add(lead).saturating_sub(seg.origin).max(0);
        let i1 = ((behind + seg.n - 1) / seg.n + align_i - 1) / align_i * align_i;
        let t1 = seg.tick(i1);
        let mut issued = false;
        // Told once it is known whether a port was issued again (RM-11); after a loss nothing is (UR-17).
        let broken = self.reissue(call, seg, empty, i1, now, past, &mut issued)?;
        core.probe("rx_replay_before_late_command", None);
        if core.is_lost() {
            return Ok(broken);
        }
        let payload = LateCommandPayload { requested: core.at(seg.origin), applied: issued.then(|| core.at(t1)) };
        core.emit(&core.stream_node(Dir::Rx, self.k), kinds::LATE_COMMAND, Severity::Warning, serde_json::to_value(payload).expect("a payload"));
        Ok(broken)
    }

    /// Issues the ports `empty` again at sample `i1`; `issued` is set with the first. True when a port became unusable.
    #[allow(clippy::too_many_arguments)]
    fn reissue(&self, call: &ReplayCall, seg: &mut Seg, empty: Vec<usize>, i1: i64, now: i64, past: bool, issued: &mut bool) -> Result<bool, DeviceError> {
        let core = &self.core;
        let align = core.description.rx_replay.expect("a receive Replay radio").record_align_samples;
        let (samples, t1) = (seg.samples, seg.tick(i1));
        for at in empty {
            let rec = &mut seg.ports[at];
            // Past the cut's own instant nothing is issued, whatever the device's clock says.
            if i1 >= samples || past {
                rec.state = PortState::Never;
                return Ok(false);
            }
            let span = replay::record_span(rec.share, i1 as u64, samples as u64, align).expect("a span inside the one the segment began with");
            match self.answer(call.record_local(rec.port, span.start, span.len).and_then(|()| call.fullness_local(rec.port)))? {
                Some(0) => {}
                // Words came back into the port, which this turn cannot sweep: it records nothing more.
                Some(_) => {
                    rec.state = PortState::Never;
                    return Ok(false);
                }
                None => {
                    self.unusable(rec.port);
                    rec.state = PortState::Settled { s: i1, g: i1 };
                    return Ok(true);
                }
            }
            if self.answer(call.rx_start_local(rec.port, ((samples - i1) as u64).saturating_mul(seg.n as u64), t1))?.is_none() {
                // The failing command may have reached the radio.
                self.answer(call.rx_stop(Some(rec.port)))?;
                self.unusable(rec.port);
                rec.state = PortState::Settled { s: i1, g: i1 };
                return Ok(true);
            }
            *issued = true;
            rec.state = PortState::Armed { s: i1, check_at: self.due(t1.saturating_add(seg.w.saturating_mul(2)), now), reissued: true };
        }
        Ok(false)
    }

    /// The segment left the plan, or the Run was aborted: the radios that may record are stopped, nothing is told, and its order leaves the queue.
    fn give_up(&mut self, call: &ReplayCall, seg: &Seg, ended: Option<StopMode>, now: i64) -> Result<State, DeviceError> {
        for rec in &seg.ports {
            if matches!(rec.state, PortState::Armed { .. } | PortState::Recording { .. }) && self.answer(call.rx_stop(Some(rec.port)))?.is_none() {
                self.unusable(rec.port);
            }
        }
        self.core.probe("rx_replay_before_give_up_booking", None);
        // RM-42: an abort that stops a segment under way counts as a stop, as on the Mock. A loss published by then books nothing (UR-29).
        if ended == Some(StopMode::Abort) && now >= seg.origin && !self.core.is_lost() {
            self.core.stat("rx_stops_applied", 1);
        }
        // A segment that left the plan left the queue with it.
        lock(&self.core.streams).finished(self.key());
        Ok(if ended.is_some() { State::Ended } else { self.sweep(&seg.ports, seg.w) })
    }

    /// Once a segment: the intervals of the cut from the ports' own counts, its stop row and counts, and its place on the queue at its real length (RM-40).
    fn settle(&mut self, seg: Box<Seg>, c: i64, now: i64) -> Result<State, DeviceError> {
        let core = self.core.clone();
        core.probe("rx_replay_before_settle", None);
        // UR-29: a loss another owner published books nothing more.
        if core.is_lost() {
            return Ok(State::Lost);
        }
        let (starts, ends): (Vec<i64>, Vec<i64>) = seg
            .ports
            .iter()
            .map(|rec| match rec.state {
                PortState::Settled { s, g } => (s.min(c), g),
                _ => (c, c),
            })
            .unzip();
        let intervals = replay::intervals(&starts, &ends, c, 0);
        let common = intervals.a.max(intervals.b) - intervals.a;
        let row = json!({ "key": "rx_stop", "at": core.at(seg.tick(c)), "issued": core.at(now) });
        {
            let mut rec = lock(&core.rec);
            *rec.stats.entry("rx_stops_applied").or_default() += 1;
            *rec.stats.entry("rx_record_samples").or_default() += common;
            rec.applied.push(applied_key(&row), row);
        }
        let readout = declared(&core, seg.by, seg.tick(c), seg.config.ratio, seg.config.channels.count(), common);
        {
            let mut streams = lock(&core.streams);
            streams.rx_readouts.settle(self.k, readout);
            streams.finished(self.key());
        }
        self.answer(block::drain(&core, self.device))?;
        self.from = seg.origin.saturating_add(1);
        Ok(State::Queued { seg, intervals, c })
    }

    /// Waits to be the head of the queue: the smallest order not finished (RM-40). The declared start is not waited for.
    fn queued(&mut self, seg: Box<Seg>, intervals: RxIntervals, c: i64) -> State {
        let core = self.core.clone();
        let mut streams = lock(&core.streams);
        match streams.stop {
            Some((_, StopMode::Abort)) => return State::Ended,
            // RM-40, Q5': the Run's end reads nothing: what was recorded is unread.
            Some(_) => {
                drop(streams);
                self.tails(&seg, intervals, c, SegmentEnd::RunEnd, false);
                return State::Ended;
            }
            None => {}
        }
        let planned = booked(&core, &streams);
        streams.rx_readouts.prune(&planned);
        let head = streams.rx_readouts.queue(&planned).first().copied();
        let Some(head) = head.filter(|head| head.order == seg.by) else {
            drop(streams);
            return State::Queued { seg, intervals, c };
        };
        streams.rx_readouts.begin(seg.by, head.start);
        // Nothing recorded needs no readout.
        if intervals.b <= intervals.a {
            streams.rx_readouts.finish(seg.by);
            drop(streams);
            self.tails(&seg, intervals, c, SegmentEnd::Delivered, false);
            return self.sweep(&seg.ports, seg.w);
        }
        drop(streams);
        let buf = vec![[0i16; 2]; lock(core.replay_block(self.device)).rx_recv_max];
        let held = vec![Vec::new(); seg.ports.len()];
        let (block, channels) = (core.block_len, seg.ports.len());
        State::Reading(Box::new(Reading {
            seg,
            intervals,
            c,
            began: core.device.host().now(),
            chunk: intervals.a,
            port: 0,
            retries: 0,
            attempt: Attempt::Next,
            held,
            accepted: 0,
            discards: rx_link::Discards::default(),
            buf,
            pool: HostPool::new(block * channels * RxView::Cf32.bytes_per_sample() as usize),
            pool16: HostPool::new(block * channels * RxView::Sc16.bytes_per_sample() as usize),
        }))
    }

    /// The samples of the chunk under way: whole DRAM words, so the last may pass `B`.
    fn chunk_len(&self, r: &Reading) -> i64 {
        let align = self.core.description.rx_replay.expect("a receive Replay radio").record_align_samples as i64;
        let end = (r.intervals.b + align - 1) / align * align;
        (self.core.description.rx_readout_chunk_samples as i64).min(end - r.chunk)
    }

    /// One turn of the readout: a command, or one `recv` of the command's or of a STOP's packets. `Some`: the readout is over.
    fn read(&mut self, r: &mut Reading) -> Result<Option<State>, DeviceError> {
        let core = self.core.clone();
        let call = ReplayCall::new(&core, self.device);
        let host = core.device.host();
        let terms = core.description.rx_replay.expect("a receive Replay radio");
        core.probe("rx_replay_read_turn", None);
        let ended = lock(&core.streams).stop.map(|(_, mode)| mode);
        let port = r.seg.ports[r.port].port;
        let w = Wall::from_nanos(core.ns(r.seg.w) as u64);
        let len = self.chunk_len(r);
        match std::mem::replace(&mut r.attempt, Attempt::Next) {
            Attempt::Next => {
                if let Some(mode) = ended {
                    return Ok(Some(self.run_end(r, mode)));
                }
                if host.now() < self.command_at(r) {
                    return Ok(None);
                }
                let mark = self.marks.entry(port).or_default();
                *mark += 1;
                let mark = *mark;
                let (offset, bytes) = (r.seg.ports[r.port].share.start + 4 * r.chunk as u64, 4 * len as u64);
                let play = ReplayPlay { port, offset_bytes: offset, buffer_bytes: bytes, num_samps: len as u64, at: Some(mark), eob: true };
                let deadline = host.now() + Wall::from_nanos(replay::readout_ns(&terms, bytes) as u64) + w;
                if self.answer(call.play_local(&play))? != Some(PlayOutcome::Queued) {
                    return self.failed(r, &call, port);
                }
                r.attempt = Attempt::Taking { mark, deadline, seen: false, data: Vec::with_capacity(len as usize) };
            }
            Attempt::Taking { mark, deadline, mut seen, mut data } => {
                if ended.is_some() {
                    return self.failed(r, &call, port);
                }
                let timeout = w.min(deadline.saturating_sub(host.now())).max(Wall::from_millis(1));
                let good = match self.answer(call.recv_local(port, &mut r.buf, timeout))? {
                    Some(ReplayRecv::Timeout) => true,
                    Some(ReplayRecv::Packet { samples, tick, eob }) => {
                        // An earlier command's packets head this one's: thrown away, their end of burst too.
                        seen |= tick == Some(mark);
                        if !seen {
                            true
                        } else if tick.is_some_and(|tick| tick != mark) {
                            false
                        } else {
                            data.extend_from_slice(&r.buf[..samples]);
                            if eob && data.len() == len as usize {
                                return self.got(r, data);
                            }
                            // Past the chunk's count without an EOB there is no chunk.
                            !eob && data.len() < len as usize
                        }
                    }
                    _ => false,
                };
                // The deadline is the command's: no packet moves it.
                if !good || host.now() >= deadline {
                    return self.failed(r, &call, port);
                }
                r.attempt = Attempt::Taking { mark, deadline, seen, data };
            }
            Attempt::Draining { bound } => {
                if host.now() >= bound {
                    return Ok(Some(self.give_up_readout(r, port, ended)));
                }
                let timeout = w.min(bound.saturating_sub(host.now())).max(Wall::from_millis(1));
                let quiet = match self.answer(call.recv_local(port, &mut r.buf, timeout))? {
                    Some(ReplayRecv::Timeout) => timeout == w,
                    Some(ReplayRecv::Packet { eob, .. }) => eob,
                    Some(_) => false,
                    // A `recv` that failed did not wait.
                    None => {
                        host.sleep(Wall::from_millis(1));
                        false
                    }
                };
                // The `recv` may have waited: an end booked in it is the one acted on.
                let ended_after = lock(&core.streams).stop.map(|(_, mode)| mode);
                if !quiet {
                    r.attempt = Attempt::Draining { bound };
                } else if let Some(mode) = ended_after {
                    return Ok(Some(self.run_end(r, mode)));
                } else if r.retries == READOUT_RETRIES {
                    self.over(r, SegmentEnd::Delivered, true);
                    return Ok(Some(self.sweep(&r.seg.ports, r.seg.w)));
                } else {
                    r.retries += 1;
                    core.stat("rx_readout_retries", 1);
                }
            }
        }
        Ok(None)
    }

    /// The command of `port` failed, or the Run ended under it: STOPped, and its packets drained.
    fn failed(&mut self, r: &mut Reading, call: &ReplayCall, port: usize) -> Result<Option<State>, DeviceError> {
        if self.answer(call.stop_local(port))?.is_none() {
            let ended = lock(&self.core.streams).stop.map(|(_, mode)| mode);
            return Ok(Some(self.give_up_readout(r, port, ended)));
        }
        let w = Wall::from_nanos(self.core.ns(r.seg.w) as u64);
        r.attempt = Attempt::Draining { bound: self.core.device.host().now() + w * 4 };
        Ok(None)
    }

    /// `port` cannot be stopped from reading out: the radio is unusable, and the segment's rest is lost.
    fn give_up_readout(&mut self, r: &Reading, port: usize, ended: Option<StopMode>) -> State {
        lock(self.core.replay_block(self.device)).set_unusable((Dir::Rx, self.k), Some((port, Why::Readout)));
        match ended {
            Some(mode) => self.run_end(r, mode),
            None => {
                self.over(r, SegmentEnd::Delivered, true);
                State::Idle
            }
        }
    }

    fn run_end(&mut self, r: &Reading, mode: StopMode) -> State {
        self.over(r, if mode == StopMode::Abort { SegmentEnd::Abort } else { SegmentEnd::RunEnd }, false);
        State::Ended
    }

    /// The readout is over: its tails, its clock's end and its place on the queue, at its declared end.
    fn over(&mut self, r: &Reading, end: SegmentEnd, retries_exhausted: bool) {
        self.tails(&r.seg, r.intervals, r.c, end, retries_exhausted);
        self.end_clock(&r.seg, r.c);
        lock(&self.core.streams).rx_readouts.finish(r.seg.by);
    }

    /// A port has its chunk; with the last one the chunk is delivered, unless the Run's end is booked by then.
    fn got(&mut self, r: &mut Reading, mut data: Vec<Iq>) -> Result<Option<State>, DeviceError> {
        // The words past `B` are never published: `publish` ends its last block at `B`.
        r.held[r.port].append(&mut data);
        if r.port + 1 < r.seg.ports.len() {
            // The bound is each port's, for each chunk.
            (r.port, r.retries) = (r.port + 1, 0);
            return Ok(None);
        }
        let core = self.core.clone();
        core.probe("rx_replay_before_delivery", None);
        // Booked before this look, nothing of the chunk goes out; after it, the chunk is delivered. A loss is looked at first: another owner's ends this one too (UR-29).
        let (lost, ended) = {
            let streams = lock(&core.streams);
            (core.is_lost(), streams.stop.map(|(_, mode)| mode))
        };
        if lost {
            self.end_clock(&r.seg, r.c);
            return Ok(Some(State::Lost));
        }
        if let Some(mode) = ended {
            return Ok(Some(self.run_end(r, mode)));
        }
        self.publish(r);
        r.chunk += self.chunk_len(r);
        (r.port, r.retries) = (0, 0);
        if r.chunk < r.intervals.b {
            return Ok(None);
        }
        self.over(r, SegmentEnd::Delivered, false);
        Ok(Some(self.sweep(&r.seg.ports, r.seg.w)))
    }

    /// The blocks that are whole in what is held, on the grid of `block_len` from sample 0 clipped to `[A, B)`; a discard is carried as RM-38 says.
    fn publish(&mut self, r: &mut Reading) {
        let core = self.core.clone();
        let block_len = core.block_len as i64;
        // What of `held` the blocks have taken: it is drained once, after the last.
        let mut at = 0;
        loop {
            let first = r.intervals.p;
            let end = ((first / block_len + 1) * block_len).min(r.intervals.b);
            let len = end - first;
            if len <= 0 || ((r.held[0].len() - at) as i64) < len {
                break;
            }
            if let Some(handle) = r.seg.handle.take() {
                // RM-25: the clock is registered at its first block.
                r.seg.domain = Some(handle.id());
                if let Err(error) = core.clocks.register_sample_clock(&handle, r.seg.origin) {
                    core.reject_note(json!({ "clock_not_registered": error.to_string() }));
                }
            }
            let domain = r.seg.domain.expect("registered above");
            let lost = (first > r.accepted).then(|| (first - r.accepted) as u64);
            let channels = r.seg.ports.len() as u16;
            let mut header = BlockHeader::new(TimePoint::new(domain, first), len as u32, channels, Direction::Rx, RxView::Cf32.contract());
            header.flags = if lost.is_some() { rx_link::GAP_FLAGS } else { BlockFlags::NONE };
            header.lost = lost;
            let views: Vec<&[Iq]> = r.held.iter().map(|held| &held[at..]).collect();
            let (built, full, refused) = publish_views(&core, self.k, header, &views, &mut r.pool, &mut r.pool16);
            if let Some(error) = refused {
                core.timing(json!({ "what": "rx_block_refused", "error": error }));
            }
            if full {
                core.stat(rx_link::DISCARDED_STAT, len);
                if r.discards.refuse(len as u64).raise_event {
                    core.emit_at(&core.stream_node(Dir::Rx, self.k), EventKind::LINK_BACKPRESSURE, Severity::Warning, rx_link::event_payload(), TimePoint::new(domain, first));
                }
            } else {
                r.accepted = end;
                if built {
                    core.stat("rx_blocks", 1);
                    core.stat("rx_samples", len);
                }
            }
            r.intervals.p = end;
            at += len as usize;
        }
        r.held.iter_mut().for_each(|held| drop(held.drain(..at)));
    }

    /// RM-17, RM-40: the tails of a segment, at their first samples: in its SampleClock once registered, else on the primary root (RM-11).
    fn tails(&self, seg: &Seg, intervals: RxIntervals, c: i64, end: SegmentEnd, retries_exhausted: bool) {
        let core = &self.core;
        core.probe("rx_replay_before_tails", None);
        // UR-29: after a loss no tail is told.
        if core.is_lost() {
            return;
        }
        let tails = replay::rx_tails(intervals, c, end, retries_exhausted);
        let at = |sample: i64| match seg.domain {
            Some(domain) => TimePoint::new(domain, sample),
            None => TimePoint::new(core.root, seg.tick(sample)),
        };
        if let Some((first, lost)) = tails.unread {
            let payload = serde_json::to_value(RxUnreadPayload { lost }).expect("a payload");
            core.emit_at(&core.stream_node(Dir::Rx, self.k), kinds::RX_UNREAD, Severity::Warning, payload, at(first));
            core.stat("rx_unread_samples", lost as i64);
        }
        if let Some((first, lost, cause)) = tails.overflow {
            super::super::rx::emit_overflow(core, self.k, at(first), &ezsdr_radio::payloads::RxOverflowPayload { cause, lost });
        }
    }

    /// RM-25: a registered clock ends at its segment's cut.
    fn end_clock(&self, seg: &Seg, c: i64) {
        if let Some(domain) = seg.domain {
            if let Err(error) = self.core.clocks.end(domain, self.core.at(seg.tick(c))) {
                self.core.reject_note(json!({ "clock_not_ended": error.to_string() }));
            }
        }
    }

    fn sweep(&self, ports: &[PortRec], w: i64) -> State {
        let window = Wall::from_nanos(self.core.ns(w) as u64);
        State::Sweeping(Sweep::new(ports.iter().map(|rec| (rec.port, rec.share)).collect(), window, SWEEP_PASSES, SWEEP_BOUND), ports.first().map_or(0, |rec| rec.port))
    }

    fn sweeping(&mut self, mut sweep: Sweep, port: usize) -> Result<State, DeviceError> {
        // The next arm sweeps what an ended Run leaves.
        if lock(&self.core.streams).stop.is_some() {
            return Ok(State::Ended);
        }
        let call = ReplayCall::new(&self.core, self.device);
        Ok(match self.answer(sweep.step(&call, &self.core.device.host()))? {
            Some(Swept::Wait(_)) => State::Sweeping(sweep, port),
            Some(Swept::Quiet) => State::Idle,
            Some(Swept::Stuck(stuck)) => {
                self.unusable(stuck);
                State::Idle
            }
            None => {
                self.unusable(port);
                State::Idle
            }
        })
    }
}
