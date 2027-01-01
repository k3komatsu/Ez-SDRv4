//! uhd-rx: owns the receive streamer. It carries out the receive plan it shares with
//! uhd-control — each segment configured, started at its origin, its clock registered at its
//! first block and ended at its cut — and turns `rx_recv` results into Stream Contract blocks on
//! every attached link, gaps into flags and losses into events (UR-17…UR-20, UR-25, UR-26,
//! UR-29).

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration as Wall, Instant};

use ezsdr_hostmem::{HOST_MEMORY, HostPool, dequantize, write_cf32, write_sc16};
use ezsdr_kernel::event::{ActionId, EventKind, Severity};
use ezsdr_kernel::module_api::StopMode;
use ezsdr_kernel::stream::{BlockFlags, BlockHeader, Direction, PublishOutcome, SampleBlock};
use ezsdr_kernel::time::{Rational, SampleClockHandle, TimePoint};
use ezsdr_radio::channels::RxView;
use ezsdr_radio::kinds;
use ezsdr_radio::payloads::{AlignmentErrorPayload, LateCommandPayload, RxOverflowCause};
use ezsdr_radio::rx_link::{self, LossReport};
use ezsdr_radio::timeline::{Channels, Config, StreamKey};
use ezsdr_radio::x3xx;
use serde_json::json;

use super::control::Planned;
use super::core::{Clock, Core, RxChain, RxDevice, SegmentKey, applied_key, lock, stream_key};
use super::mode::DescriptionExt;
use crate::device::{Device, Dir, Iq, RxRecv};
use crate::host::HostClock;
use crate::profile::{DELIVERY_ALLOWANCE_NS, DEVICE_LEAD_NS};

pub(crate) enum RxCmd {
    /// `Provider::stop`, which has booked the stream's end (UR-26).
    Shutdown(StopMode),
}

/// What a turn of uhd-rx's run loop leaves it to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Turn {
    /// Return: `Provider::stop` has ended the stream.
    Exit,
    /// Wait a millisecond: nothing to begin or receive.
    Idle,
    /// Go on at once.
    Busy,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Overrun,
    Sequence,
    Alignment,
    MissedStart,
}

/// What the discarded blocks of one stretch yielded and no accepted block has carried yet (RM-38): the flags, the device loss and the alignment report of the device reports they were read with.
#[derive(Default)]
struct Carry {
    flags: BlockFlags,
    loss: Option<LossReport>,
    /// The sample intervals `loss` sums, so that a cut clips it without counting the samples between two reports (RM-17).
    gaps: Vec<(i64, i64)>,
    /// The first sample and the samples an `ALIGNMENT_ERROR` states (UR-19).
    alignment: Option<(i64, u64)>,
}

#[derive(Clone, Copy)]
enum Progress {
    Nothing,
    /// A usable sample came; `answered` when that answered a `started` (RM-44).
    Delivered {
        answered: bool,
    },
    /// A refused restart is the segment's last: a later late command is a row only.
    RestartRefused,
}

struct Stream {
    clock: Clock,
    /// Its clock's handle until the clock is registered, at its first block (RM-25).
    handle: Option<SampleClockHandle>,
    config: Config,
    channels: Channels,
    /// The first sample no accepted block carries (RM-16): the abort floor, the header's `lost`, the tail's start.
    expected: i64,
    /// The end of the last block the device returned, a discarded one included (RM-38): the overlap trim, the report qualification and the receive length read it. It differs from `expected` only while a discard is pending.
    read: i64,
    /// What the blocks read since `expected` yielded (RM-38).
    carry: Carry,
    /// RM-38's event is owed once per segment.
    discards: rx_link::Discards,
    /// The distinct reports since the last block, in arrival order (UR-17…UR-19).
    pending: Vec<Pending>,
    /// An overrun the origin gate dropped: UHD requested a restart for it, so the stream's end stops once more until a block is published (UR-17, UR-18).
    stale_overrun: bool,
    /// An overrun was reported and no packet has come back since: the next receive is one-packet (UR-17). One packet ends it, published or not.
    one_packet: bool,
    /// The timed start's instant: the segment's origin (UR-17).
    start: i64,
    /// The instant a timed `start_rx` asked for, when this segment begins later than that and has not told it (RM-25).
    late: Option<i64>,
    /// The streamer's packet in samples as this segment's open reported it, 0 when unknown (UR-17): the receive wait reads it, and a reopen reads the new streamer's.
    packet: usize,
    /// UR-29: the host-clock instant of the first result without a usable sample, at or after the origin, since the last usable block.
    silent_since: Option<Wall>,
    /// The `start_rx` that began the segment; none for the Run's own.
    action: Option<ActionId>,
    /// What the segment has come to, for a restart after a missed start.
    progress: Progress,
    /// Blocks before this root tick are the previous stream's, still in flight after its
    /// untimed stop, whatever this stream's origin (Review N, B1).
    not_before: i64,
}

impl Stream {
    fn new(clock: Clock, handle: SampleClockHandle, channels: Channels, packet: usize, not_before: Option<i64>) -> Stream {
        Stream {
            clock,
            handle: Some(handle),
            config: Config { channels, ratio: Rational::new(clock.n as u64, 1).expect("a positive ratio") },
            channels,
            expected: 0,
            read: 0,
            carry: Carry::default(),
            discards: rx_link::Discards::default(),
            pending: Vec::new(),
            stale_overrun: false,
            one_packet: false,
            start: clock.origin,
            late: None,
            packet,
            silent_since: None,
            action: None,
            progress: Progress::Nothing,
            not_before: not_before.unwrap_or(i64::MIN),
        }
    }

    /// Keeps each distinct report until the next block; repeats of one kind coalesce.
    fn report(&mut self, pending: Pending) {
        self.one_packet |= pending == Pending::Overrun;
        if !self.pending.contains(&pending) {
            self.pending.push(pending);
        }
    }
}

pub(crate) struct Rx {
    core: Arc<Core>,
    /// The stream's number, `k` (RM-29): every device call and line reference names it.
    k: usize,
    cmds: Receiver<RxCmd>,
    stream: Option<Stream>,
    /// The earliest origin of a planned segment not yet begun.
    from: i64,
    /// `from` before the running stream's `begin` moved it: restored when the plan no longer holds that stream's start (UR-25).
    from_before: i64,
    pool: HostPool,
    /// The sc16 view's blocks come from this pool (RM-2); it is filled only when that view has a link.
    pool16: HostPool,
    /// The device's host clock (plan 30 §4.3): the UR-29 silence monitor, the idle wait and
    /// the stall run on it; `started` is real, for the `host_delay_ms` diagnostic only.
    host: HostClock,
    started: Instant,
    last_samples: Wall,
    /// The newest `first_tick` a receive has given.
    newest_tick: i64,
    stall: Option<(Wall, Wall)>,
    first: bool,
    /// The host-clock instant of the first block, the stall's origin (plan 30 §4.3).
    stall_at: Option<Wall>,
    /// When the last untimed stop was issued: the next stream drops what precedes it.
    last_stop: Option<i64>,
    /// Set when `finish_locked` took a stream: the next stream begun is a successor (UR-18).
    successor: bool,
}

impl Rx {
    /// uhd-rx for stream `k`, with the stream `start` started at T0, its clock declared
    /// (UR-15).
    pub fn new(core: Arc<Core>, k: usize, cmds: Receiver<RxCmd>, first: Option<(SampleClockHandle, Channels, i64)>, stall: Option<(Wall, Wall)>) -> Rx {
        let channels = first.as_ref().map_or(Channels::first(0), |(_, channels, _)| *channels);
        let pool = HostPool::new(core.block_len * channels.count().max(1) as usize * 8);
        let pool16 = HostPool::new(core.block_len * channels.count().max(1) as usize * RxView::Sc16.bytes_per_sample() as usize);
        let stream = first.map(|(handle, channels, t0)| {
            let clock = Clock { domain: handle.id(), origin: t0, n: handle.root_ticks_per_tick().num() as i64 };
            Stream::new(clock, handle, channels, core.device.rx_packet_samples(k), None)
        });
        let key = stream_key(Dir::Rx, k);
        if let Some(stream) = stream.as_ref() {
            let mut chain = core.rx_chain[k].lock();
            let mut streams = lock(&core.streams);
            let active = streams
                .planned(key)
                .into_iter()
                .find(|planned| planned.segment.origin == stream.clock.origin && planned.segment.config == stream.config)
                .map(|planned| (planned.segment.origin, planned.segment.config, planned.segment.by));
            let segment = SegmentKey { by: active.and_then(|active| active.2), origin: stream.clock.origin };
            if core.is_lost() {
                chain.lose();
            } else {
                chain.adopt_start(segment, stream.clock.origin);
            }
            streams.started(key, stream.clock.origin, stream.config);
        }
        let host = core.device.host();
        let now = host.now();
        let from = stream.as_ref().map_or(i64::MIN, |stream| stream.clock.origin + 1);
        Rx {
            from,
            from_before: from,
            stream,
            core,
            k,
            cmds,
            pool,
            pool16,
            host,
            started: Instant::now(),
            last_samples: now,
            newest_tick: i64::MIN,
            stall,
            first: true,
            stall_at: None,
            last_stop: None,
            successor: false,
        }
    }

    /// Carries out every command that has arrived, and follows the plan.
    fn poll(&mut self) {
        loop {
            match self.cmds.try_recv() {
                Ok(cmd) => self.command(cmd),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.command(RxCmd::Shutdown(StopMode::Abort));
                    break;
                }
            }
        }
        self.follow();
    }

    /// Reads the plan as the owner does before each receive call; whether it still holds a stream.
    #[cfg(test)]
    pub(super) fn poll_for_test(&mut self) -> bool {
        self.poll();
        self.stream.is_some()
    }

    /// The chain lock orders plan intent with receive completion.
    fn follow(&mut self) {
        let Some(stream) = self.stream.as_ref() else { return };
        let key = stream_key(Dir::Rx, self.k);
        let mut chain = self.core.rx_chain[self.k].lock();
        let streams = lock(&self.core.streams);
        refresh_intent(&mut chain, &streams, key, stream);
        // UR-17 (#67): a cut at or before the first undelivered sample ends the stream at once, before the origin of a start the device holds too: the untimed stop cancels it.
        let done = chain.cut().is_some_and(|cut| stream.clock.at_or_after(cut) <= stream.read);
        let end_now = chain.end_now();
        drop(streams);
        drop(chain);
        if done || end_now {
            self.try_end();
        }
    }

    pub fn run(mut self) {
        loop {
            match self.turn() {
                Turn::Exit => return,
                Turn::Idle => self.host.sleep(Wall::from_millis(1)),
                Turn::Busy => {}
            }
        }
    }

    /// One pass of the run loop: the commands that arrived, then a segment begun or one
    /// receive call carried out.
    pub(super) fn turn(&mut self) -> Turn {
        self.poll();
        let terminate = self.core.rx_chain[self.k].lock().terminate().is_some();
        if terminate && self.stream.is_none() {
            self.finish();
            return Turn::Exit;
        }
        if self.core.is_lost() {
            self.finish();
            return if terminate { Turn::Exit } else { Turn::Idle };
        }
        self.core.probe("rx_after_early_loss_check", None);
        if self.stream.is_none() {
            return if self.begin() { Turn::Busy } else { Turn::Idle };
        }
        if let Some((after, duration)) = self.stall {
            // Counted from the first block, in the host clock's time (plan 30 §4.3), so that
            // `after` is into the stream and a busy thread does not fire the stall early.
            if self.stall_at.is_some_and(|at| self.host.now().saturating_sub(at) >= after) {
                // UR-34's B5 builder: stop reading once, to provoke a real overflow.
                self.stall = None;
                self.host.sleep(duration);
                // UR-34: the instant the reader resumed, in root ticks, for the bench tools' restart-after-resume.
                self.core.timing(json!({ "what": "rx_stall", "ms": duration.as_millis() as u64, "resumed": self.core.now() }));
            }
        }
        // A cut booked during the wait cuts this block too: `samples` reads the plan (RM-16).
        let len = self.recv_len();
        let timeout = self.recv_timeout();
        if len == 0 {
            self.core.rx_chain[self.k].lock().request_end_now();
            self.try_end();
            return Turn::Idle;
        }
        let (one_packet, lost) = {
            let chain = self.core.rx_chain[self.k].lock();
            (chain.cut().is_some_and(|cut| self.core.now() >= cut), self.core.is_lost() || matches!(chain.device(), RxDevice::Lost))
        };
        // UR-17: after an overrun report, until a packet comes back, UHD is silent for its restart delay and then collects packets for the whole request: one packet bounds the call by its wait.
        let one_packet = one_packet || self.stream.as_ref().is_some_and(|stream| stream.one_packet);
        if lost {
            self.finish();
            return if terminate { Turn::Exit } else { Turn::Idle };
        }
        let result = self.core.device.rx_recv(self.k, len, timeout, one_packet);
        self.receive(result);
        Turn::Busy
    }

    fn command(&mut self, cmd: RxCmd) {
        let RxCmd::Shutdown(mode) = cmd;
        self.core.rx_chain[self.k].lock().request_terminate(mode);
        if mode == StopMode::Abort {
            // RM-16: an abort ends the stream uhd-rx has at the first sample not yet delivered,
            // a segment still being delivered up to an earlier cut included.
            self.follow();
            if let Some(stream) = self.stream.as_ref() {
                let floor = floor(&lock(&self.core.streams), stream_key(Dir::Rx, self.k), stream);
                self.core.rx_chain[self.k].lock().request_cut(stream.clock.instant(floor));
            }
            self.core.rx_chain[self.k].lock().request_end_now();
            self.try_end();
        }
    }

    /// Stops the device at the segment's cut and ends the stream (UR-17, UR-26).
    pub(super) fn try_end(&mut self) {
        let Some(stream) = self.stream.as_ref() else { return };
        let clock = stream.clock;
        // UR-17: an overrun reported since the last published block — or the origin gate dropped one (UR-18) — may have left UHD's restart START queued behind this stop; a second stop clears it.
        let overrun = stream.pending.contains(&Pending::Overrun) || stream.stale_overrun;
        let core = self.core.clone();
        let mut chain = core.rx_chain[self.k].lock();
        let streams = lock(&self.core.streams);
        refresh_intent(&mut chain, &streams, stream_key(Dir::Rx, self.k), stream);
        drop(streams);
        let end = self.end_cut(&chain, stream);
        // Kept although the gate re-checks the loss: past it, a lost device would still get the `rx_stop_untimed` row of a stop never made.
        if self.core.is_lost() || matches!(chain.device(), RxDevice::Lost) {
            chain.lose();
            self.finish_locked(&mut chain, end);
            return;
        }
        let cut = end.unwrap_or_else(|| {
            assert!(chain.end_now());
            clock.instant(self.stream.as_ref().expect("a stream").expected)
        });
        let active = matches!(chain.device(), RxDevice::Armed { .. } | RxDevice::Streaming);
        if active {
            let now = self.core.now();
            self.core.timing(json!({ "what": "rx_stop_untimed", "cut": cut, "at": now }));
            // UR-29: each stop is admitted under the device gate; `None` is a device lost before the gate, with no call made.
            let result = self.core.rx_stop_admitted(self.k, "rx_first_stop_before_gate");
            // The pair's last result is the stop's: the chain takes one transition (`stop_result` needs an `Armed` or `Streaming` chain). A device lost since the first stop returned makes no second call (the gate's check), and the first stop's result stands as the pair's.
            let result = match result {
                Some(Ok(())) if overrun => {
                    self.core.timing(json!({ "what": "rx_stop_overrun_clear", "at": self.core.now() }));
                    self.core.rx_stop_admitted(self.k, "rx_stop_before_gate").or(Some(Ok(())))
                }
                result => result,
            };
            // No stop was made, so none is applied: the loss ends the chain below.
            match result.map(|result| chain.stop_result(result)) {
                Some(Ok(())) => {
                    let row = json!({ "key": "rx_stop", "at": self.core.at(cut), "issued": self.core.at(now) });
                    let mut rec = lock(&self.core.rec);
                    *rec.stats.entry("rx_stops_applied").or_default() += 1;
                    rec.applied.push(applied_key(&row), row);
                    drop(rec);
                    self.last_stop = Some(self.core.now() + self.core.ticks(DEVICE_LEAD_NS)).or(self.last_stop);
                }
                Some(Err(error)) => self.core.device_failed(None, "stop", &error),
                None => {}
            }
        }
        if self.core.is_lost() && !matches!(chain.device(), RxDevice::Lost) {
            chain.lose();
        }
        self.core.probe("rx_before_finish", None);
        self.finish_locked(&mut chain, end);
    }

    /// The root tick the stream ends at (UR-17, UR-18): the chain's cut; with a loss report pending, the plan's cut, which a later abort does not lower.
    fn end_cut(&self, chain: &RxChain, stream: &Stream) -> Option<i64> {
        let cut = chain.cut();
        if loss_causes(&stream.pending).is_empty() && stream.carry.loss.is_none() { cut } else { self.planned_end(stream).or(cut) }
    }

    fn finish(&mut self) {
        let core = self.core.clone();
        let mut chain = core.rx_chain[self.k].lock();
        if let Some(stream) = self.stream.as_ref() {
            let streams = lock(&core.streams);
            refresh_intent(&mut chain, &streams, stream_key(Dir::Rx, self.k), stream);
        }
        if self.core.is_lost() {
            chain.lose();
        }
        let end = self.stream.as_ref().and_then(|stream| self.end_cut(&chain, stream));
        self.finish_locked(&mut chain, end);
    }

    /// RM-25: tells a late start once its segment has begun (`begun`, or its origin passed) and the plan still holds it; one cut before its origin never began.
    fn tell_late(&mut self, begun: bool) {
        let Some(stream) = self.stream.as_mut() else { return };
        if stream.late.is_none() || !begun && self.core.now() < stream.clock.origin {
            return;
        }
        let held = lock(&self.core.streams).line(stream_key(Dir::Rx, self.k)).and_then(|line| line.segment(stream.clock.origin, stream.config)).is_some();
        let Some(asked) = stream.late.take().filter(|_| held) else { return };
        let origin = self.core.at(stream.clock.origin);
        self.late_command(asked, Some(origin), origin);
    }

    /// `LATE_COMMAND` for the root tick `requested`; `applied` is the instant given instead, absent when none was (RM-11).
    fn late_command(&self, requested: i64, applied: Option<TimePoint>, time: TimePoint) {
        let payload = serde_json::to_value(LateCommandPayload { requested: self.core.at(requested), applied }).expect("a payload");
        self.core.emit_at(&self.core.stream_node(Dir::Rx, self.k), kinds::LATE_COMMAND, Severity::Warning, payload, time);
    }

    fn finish_locked(&mut self, chain: &mut RxChain, end: Option<i64>) {
        self.tell_late(false);
        let stream = self.stream.take();
        chain.finish();
        if let Some(stream) = stream {
            // UR-18: the next stream begun is a successor.
            self.successor = true;
            let key = stream_key(Dir::Rx, self.k);
            // RM-17, UR-18: the reports no block carried are one tail event, up to the end cut.
            self.emit_tail(&stream, end);
            let mut streams = lock(&self.core.streams);
            // UR-25: a start the plan no longer holds at its origin (a Stop moved it earlier, RM-25) ended here, not begun for good: the cursor goes back so the plan's start begins.
            if streams.line(key).and_then(|line| line.segment(stream.clock.origin, stream.config)).is_none() {
                self.from = self.from_before;
            }
            if let (None, Some(end)) = (&stream.handle, end) {
                if let Err(error) = self.core.clocks.end(stream.clock.domain, self.core.at(end)) {
                    self.core.reject_note(json!({ "clock_not_ended": error.to_string() }));
                }
            }
            streams.finished(key);
        }
    }

    /// The stream's end at the plan's cut of its segment, as a root tick, or `None` when the plan has no cut for it (RM-16, RM-17).
    fn planned_end(&self, stream: &Stream) -> Option<i64> {
        let streams = lock(&self.core.streams);
        let planned = streams.line(stream_key(Dir::Rx, self.k)).and_then(|line| line.segment(stream.clock.origin, stream.config)).and_then(|segment| segment.cut)?;
        Some(stream.clock.instant(planned.max(stream.expected)))
    }

    /// RM-17, UR-18: the device loss the stream reported and no block carried, up to the end `end` it was cut at: one `RX_OVERFLOW` at its first lost sample, `lost` the loss the discarded blocks' reports carry plus, with a loss report pending, the samples from the end of the last read to the end (a discard is no loss, RM-38; a loss of 0 makes none).
    fn emit_tail(&self, stream: &Stream, end: Option<i64>) {
        let Some(end) = end else { return };
        // The carried loss counts to the cut only: an abort after a `Full` publish cuts before the discarded block's device loss (RM-17).
        let cut = stream.clock.at_or_after(end);
        let mut report = stream.carry.loss.map(|report| LossReport { lost: rx_link::lost_before(&stream.carry.gaps, cut), ..report });
        if let Some(payload) = ezsdr_radio::payloads::rx_overflow_payload(&loss_causes(&stream.pending), Some((cut - stream.read).max(0) as u64)) {
            let pending = LossReport { first: stream.read, lost: payload.lost, cause: payload.cause };
            match report.as_mut() {
                Some(carried) => carried.merge(&pending),
                None => report = Some(pending),
            }
        }
        let Some(report) = report else { return };
        let Some(payload) = report.payload() else { return };
        // RM-11: in the segment's SampleClock once registered (a block was published), else in the primary root.
        let at = if stream.handle.is_none() { TimePoint::new(stream.clock.domain, report.first) } else { self.core.at(stream.clock.instant(report.first)) };
        emit_overflow(&self.core, self.k, at, &payload);
    }

    /// RM-25, UR-17: the next planned segment begins: the streamer reopened when its
    /// channel set changed, the direction configured with the configuration in effect at its
    /// origin and a timed start
    /// issued there. A configuration the device refuses halts the stream: uhd-rx books the
    /// refusal, and the plan it then reads keeps the next segment where it was (RM-25).
    pub(super) fn begin(&mut self) -> bool {
        let key = stream_key(Dir::Rx, self.k);
        let (next, ended) = {
            let mut streams = lock(&self.core.streams);
            let next = streams.next_segment(&self.core, key, self.from);
            (next, streams.sweep_starts(key, self.from))
        };
        for (action, outcome) in ended {
            self.core.tell(None, action, outcome, None);
        }
        let Some(next) = next else { return false };
        let origin = next.segment.origin;
        // The record decides what is opened and configured (UR-13, UR-36).
        let core = self.core.clone();
        match core.owner_configure(Dir::Rx, self.k, &next) {
            Ok(true) => {}
            Ok(false) => return true,
            Err((error, claim)) => {
                self.refuse_segment(&next, Some(claim), error);
                return true;
            }
        }
        let channels = next.set();
        let segment = SegmentKey { by: next.segment.by, origin };
        let mut chain = self.core.rx_chain[self.k].lock();
        if self.core.is_lost() || chain.device() == RxDevice::Lost {
            drop(chain);
            self.finish();
            return true;
        }
        // RM-25, UR-25: the start's configure has run inside the start lead. When it left less than the declared
        // command lead before the planned origin the start still goes out at the origin, and that is reported.
        let completion = self.core.now();
        let min_lead = self.core.ticks(self.core.description.timing.min_timed_command_lead_ns);
        if let Some(left) = ezsdr_radio::timeline::lead_left(origin, completion, min_lead) {
            let payload = serde_json::to_value(ezsdr_radio::payloads::StartLeadShortPayload {
                requested: self.core.at(origin),
                configured: self.core.at(completion),
                lead_left_ns: self.core.ns(left),
                min_lead_ns: self.core.description.timing.min_timed_command_lead_ns,
            })
            .expect("a payload");
            self.core.emit(&self.core.stream_node(Dir::Rx, self.k), kinds::START_LEAD_SHORT, Severity::Warning, payload);
        }
        // UR-29: a loss published since the check above makes no start call; the segment ends as that check does.
        let Some(started) = self.core.rx_start_admitted(self.k, origin, "rx_segment_start_before_gate") else {
            drop(chain);
            self.finish();
            return true;
        };
        if let Err(error) = chain.begin_result(segment, origin, started) {
            drop(chain);
            self.refuse_segment(&next, None, error);
            return true;
        }
        let stream = self.core.description.stream_node(&self.core.id, Dir::Rx, self.k);
        let declared = self.core.clocks.declare_sample_clock(stream, self.core.root, next.segment.config.ratio).map_err(|e| e.to_string());
        match declared {
            Ok(handle) => {
                // The cursor moves only for a segment that begins: a refused begin (a start or a clock the device or the id space refuses) leaves it as the configure's refusal does (`refuse_segment`).
                self.from_before = self.from;
                self.from = origin.saturating_add(1);
                let clock = Clock { domain: handle.id(), origin, n: next.n() };
                self.pool = HostPool::new(self.core.block_len * channels.count().max(1) as usize * 8);
                self.pool16 = HostPool::new(self.core.block_len * channels.count().max(1) as usize * RxView::Sc16.bytes_per_sample() as usize);
                let handle = self.core.with_frequencies(handle, channels);
                let mut begun = Stream::new(clock, handle, channels, self.core.device.rx_packet_samples(self.k), self.last_stop.take());
                begun.action = next.settings.as_ref().and_then(|settings| settings.action());
                begun.late = ezsdr_radio::timeline::late_start(next.settings.as_ref().and_then(|settings| settings.asked), origin, next.segment.config.ratio);
                self.stream = Some(begun);
                let mut streams = lock(&self.core.streams);
                streams.started(key, origin, next.segment.config);
                drop(streams);
                drop(chain);
                self.last_samples = self.host.now();
                self.follow();
            }
            Err(error) => {
                // UR-29: a lost device gets no stop call.
                match self.core.rx_stop_admitted(self.k, "rx_declare_failed_stop_before_gate") {
                    Some(stop) => {
                        if let Err(stop_error) = chain.stop_result(stop) {
                            self.core.device_failed(None, "stop", &stop_error);
                        }
                    }
                    None => chain.lose(),
                }
                chain.finish();
                drop(chain);
                self.refuse_segment(&next, None, crate::device::DeviceError { lost: false, message: format!("UR-25: {error}"), device: None, reached: true });
            }
        }
        self.core.timing(json!({ "what": "rx_segment", "origin": origin, "channels": channels.iter().collect::<Vec<_>>(), "at": self.core.now() }));
        true
    }

    /// The refusal names the `start_rx` Action whose configuration the device refused, as kind `command` (RM-22), and this exit takes a start that asked out in its own section (RM-44).
    fn refuse_segment(&mut self, next: &Planned, claim: Option<super::core::Claim>, error: crate::device::DeviceError) {
        let key = stream_key(Dir::Rx, self.k);
        let mut streams = lock(&self.core.streams);
        self.core.probe("refused_booking", Some(&streams));
        let Some(refused) = streams.refuse(&self.core, key, next, &error) else {
            if let Some(claim) = claim {
                streams.give_back(claim);
            }
            return self.core.release_streams(streams);
        };
        // The loss answers its own, and an abandoned wait refuses nothing: uhd-rx's sweep answers that one.
        let asking = next.segment.by.filter(|_| !error.lost && !error.abandoned()).and_then(|by| streams.stream_mut(key).asking.remove(&by));
        let asked = asking.map(|action| (action, streams.asked.end(action)));
        if let Some(claim) = claim {
            streams.give_back(claim);
        }
        self.core.release_streams(streams);
        if !refused {
            self.from = next.segment.origin.saturating_add(1);
        }
        match asked {
            Some((action, Some(outcome))) => self.core.tell(Some(("command", &error.message)), action, Some(outcome), None),
            // The loss took it: no refusal event later, only a row (RM-44).
            Some((_, None)) => self.core.refusal_row("command", &error.message),
            None => self.core.device_failed(next.settings.as_ref().and_then(|settings| settings.action()), "command", &error),
        }
    }

    /// UR-17, RM-44: the device refused the restart after a missed start: a named refusal of the segment's `start_rx`; the stream stays on and is lost after 1 s (UR-29).
    fn refuse_restart(&mut self, reason: &str) {
        let by = self.core.rx_chain[self.k].lock().segment().and_then(|segment| segment.by);
        let Some(stream) = self.stream.as_mut() else { return };
        let progress = std::mem::replace(&mut stream.progress, Progress::RestartRefused);
        // After samples the refusal is no start's: nameless, or a row where `started` was said.
        let action = stream.action.filter(|_| !matches!(progress, Progress::Delivered { answered: false }));
        let Some(action) = action else { return self.core.command_rejected(None, "start", reason) };
        let mut streams = lock(&self.core.streams);
        let asking = by.and_then(|by| streams.stream_mut(stream_key(Dir::Rx, self.k)).asking.remove(&by));
        let asked = asking.map(|action| streams.asked.end(action));
        drop(streams);
        match asked {
            Some(Some(outcome)) => self.core.tell(Some(("command", reason)), action, Some(outcome), None),
            None if matches!(progress, Progress::Nothing) => self.core.command_rejected(Some(action), "command", reason),
            // The loss took it, or it was told `started`: no refusal follows an answer.
            _ => self.core.refusal_row("command", reason),
        }
    }

    /// How many samples to ask `rx_recv` for: while a cut is pending, no more than up to
    /// the cut, so that the last block ends at the cut and the stream is stopped about a
    /// delivery after it, whatever `block_len` (Review N, B1).
    fn recv_len(&self) -> usize {
        let block = self.core.block_len;
        let Some(stream) = self.stream.as_ref() else { return block };
        let chain = self.core.rx_chain[self.k].lock();
        let Some(cut) = chain.cut() else { return block };
        // After a missed start the device streams from the restart's sample, not from the first one still unread (UR-17): what is left to the cut counts from there.
        let from = match chain.device() {
            RxDevice::Armed { at } => stream.read.max(stream.clock.at_or_after(at)),
            _ => stream.read,
        };
        let left = stream.clock.at_or_after(cut) - from;
        left.clamp(1, block as i64) as usize
    }

    /// How long `rx_recv` may wait (UR-17): one wait `w` (RM-17: one packet at the stream's rate plus the delivery allowance, at most 100 ms) and, with a cut pending, no
    /// longer than to the cut plus `quiet_span`, at least 1 ms (UHD truncates the timeout to whole milliseconds). The conversion from root ticks rounds up to whole nanoseconds, so
    /// the device is never handed less than the ticks computed (a pending cut or the 1 ms floor sets those ticks).
    fn recv_timeout(&self) -> Wall {
        let Some(stream) = self.stream.as_ref() else { return Wall::from_nanos(x3xx::RX_WAIT_MAX_NS as u64) };
        let chain = self.core.rx_chain[self.k].lock();
        let wait =
            i128::from(x3xx::rx_wait_ticks(self.core.block_len as u64, stream.packet as u64, stream.config.ratio, self.core.ticks(DELIVERY_ALLOWANCE_NS), self.core.ticks(x3xx::RX_WAIT_MAX_NS)));
        let left = match chain.cut() {
            Some(cut) => wait.min(i128::from(cut) + i128::from(quiet_span(&self.core, stream)) - i128::from(self.core.now())),
            None => wait,
        };
        let ns = ((left.max(0) * 1_000_000_000 + i128::from(self.core.mcr) - 1) / i128::from(self.core.mcr)).max(1_000_000);
        Wall::from_nanos(ns.min(u64::MAX as i128) as u64)
    }

    /// One `rx_recv` result, then the 1 s rule, which every result passes (UR-29).
    pub(super) fn receive(&mut self, result: RxRecv) {
        // Read before the result is handled: a restart made in it is not ended by the old cut.
        let now = self.core.now();
        let usable = self.carry_result(result);
        if !usable {
            self.end_quiet(now);
        }
        self.watch_silence(usable);
    }

    /// Carries out one result; `true` when it gave a usable sample.
    fn carry_result(&mut self, result: RxRecv) -> bool {
        // The device's clock is an extrapolation: samples stamped at or after the origin say the segment has begun, before their block is published.
        let begun = matches!(&result, RxRecv::Samples { first_tick, .. } if self.stream.as_ref().is_some_and(|stream| *first_tick >= stream.clock.origin && *first_tick >= stream.not_before));
        self.tell_late(begun);
        let now = self.core.now();
        if matches!(&result, RxRecv::Timeout) {
            return false;
        }
        // UR-17: a late command with a cut pending is a stop that came late, unless the cut is the segment's own bound and no Run end is booked: then the start is missed, and the instant of the bound is `own_bound`.
        let mut own_bound = None;
        if matches!(&result, RxRecv::LateCommand) {
            let (cut, bound_at) = {
                // The chain lock first, then streams, as `follow` takes them.
                let chain = &mut *self.core.rx_chain[self.k].lock();
                match self.stream.as_ref() {
                    Some(stream) => {
                        let streams = lock(&self.core.streams);
                        refresh_intent(chain, &streams, stream_key(Dir::Rx, self.k), stream);
                        let segment = streams.line(stream_key(Dir::Rx, self.k)).and_then(|line| line.segment(stream.clock.origin, stream.config));
                        let bound_at = segment
                            .filter(|segment| segment.ends_at_bound() && streams.stop.is_none() && !streams.ended)
                            .and_then(|segment| segment.bound.map(|bound| segment.instant(bound).expect("a booked bound is representable")));
                        (chain.cut(), bound_at)
                    }
                    None => (chain.cut(), None),
                }
            };
            match (cut, bound_at) {
                (Some(cut), None) => {
                    self.core.timing(json!({ "what": "rx_stop_late", "cut": cut, "at": now }));
                    self.core.rx_chain[self.k].lock().request_end_now();
                    self.try_end();
                    return false;
                }
                _ => own_bound = bound_at,
            }
        }
        let Some(stream) = self.stream.as_mut() else { return false };
        // UR-18: a device report that reaches a successor before its origin is the previous stream's: counted, noted, not attached.
        let before_origin = self.successor && now < stream.clock.origin;
        match result {
            RxRecv::Overflow { .. } | RxRecv::BadPacket | RxRecv::Alignment if before_origin => {
                if !matches!(result, RxRecv::Alignment) {
                    self.core.stat("rx_overflows", 1);
                }
                if matches!(result, RxRecv::Overflow { out_of_sequence: false }) {
                    stream.stale_overrun = true;
                }
                self.core.timing(json!({ "what": "rx_report_before_origin", "origin": stream.clock.origin, "at": now }));
            }
            RxRecv::Samples { first_tick, samples } => {
                stream.one_packet = false;
                // A block no newer than one already seen is no sign that more is on its way.
                if first_tick > self.newest_tick {
                    (self.newest_tick, self.last_samples) = (first_tick, self.host.now());
                }
                return self.samples(first_tick, samples);
            }
            RxRecv::Overflow { out_of_sequence: false } => {
                stream.report(Pending::Overrun);
                self.core.stat("rx_overflows", 1);
            }
            RxRecv::Overflow { out_of_sequence: true } | RxRecv::BadPacket => {
                stream.report(Pending::Sequence);
                self.core.stat("rx_overflows", 1);
            }
            RxRecv::Alignment => stream.report(Pending::Alignment),
            RxRecv::LateCommand => {
                // UR-17: the device missed the timed start; the origin stays. The new start
                // waits the profile's start lead from now (spec 20, VF-6).
                // A refused restart told its missed start already (RM-44).
                let refused = matches!(stream.progress, Progress::RestartRefused);
                let restart = match ezsdr_radio::timeline::lattice(now.saturating_add(self.core.ticks(ezsdr_radio::timeline::start_lead_ns(&self.core.description.timing))), stream.config.ratio) {
                    Ok(restart) => restart,
                    Err(_) if refused => {
                        self.core.refusal_row("command", "UR-17: a late command after a refused restart");
                        return false;
                    }
                    Err(error) => {
                        let (missed, time) = (stream.start, self.core.event_time(stream.handle.is_none().then_some(stream.clock.domain), now));
                        self.late_command(missed, None, time);
                        self.refuse_restart(&format!("UR-17: {error}"));
                        return false;
                    }
                };
                // UR-17: a restart at or past the segment's own bound would deliver nothing: no command, the segment ends at its bound.
                let past_bound = own_bound.filter(|bound| restart >= *bound);
                if past_bound.is_none() {
                    // UR-17: after a refused restart nothing more is commanded, so no `LATE_COMMAND` tells a new start.
                    if refused {
                        self.core.refusal_row("command", "UR-17: a late command after a refused restart");
                        return false;
                    }
                    stream.report(Pending::MissedStart);
                }
                let (missed, time) = (stream.start, self.core.event_time(stream.handle.is_none().then_some(stream.clock.domain), self.core.now()));
                if let Some(bound) = past_bound {
                    if !refused {
                        self.late_command(missed, None, time);
                    }
                    self.tell_late(true); // RM-25: the segment ends here, with the clock perhaps before its origin
                    self.core.timing(json!({ "what": "rx_stop_late", "cut": bound, "at": now }));
                    self.core.rx_chain[self.k].lock().request_end_now();
                    self.try_end();
                    return false;
                }
                self.core.timing(json!({ "what": "rx_restart", "requested": missed, "at": restart }));
                let result = {
                    let mut chain = self.core.rx_chain[self.k].lock();
                    // UR-29: admitted under the device gate: a device lost before it makes no start (`None`).
                    if self.core.is_lost() || chain.device() == RxDevice::Lost {
                        None
                    } else {
                        self.core.rx_start_admitted(self.k, restart, "rx_start_before_gate").map(|started| chain.restart_result(restart, started))
                    }
                };
                // After a loss nothing is told of the start (UR-17).
                let lost = self.core.is_lost() || result.as_ref().is_none_or(|started| started.as_ref().is_err_and(|error| error.lost));
                if !lost {
                    self.late_command(missed, matches!(result, Some(Ok(()))).then(|| self.core.at(restart)), time);
                }
                match result {
                    None => self.try_end(),
                    Some(Err(error)) if error.lost => self.core.device_failed(None, "start", &error),
                    Some(Err(error)) => self.refuse_restart(&error.message),
                    Some(Ok(())) => {}
                }
            }
            RxRecv::Failed(error) if error.lost => {
                self.core.publish_loss(&error);
            }
            RxRecv::Failed(error) => {
                self.core.stat("rx_errors", 1);
                self.core.timing(json!({ "what": "rx_error", "error": error.message }));
            }
            RxRecv::Timeout => unreachable!("a timeout returned above"),
        }
        false
    }

    /// UR-29: the device is lost when a segment yields no usable sample for 1 s of the host's clock, counted from the first result without one at or after the origin; a cut that has passed, or an origin
    /// less than 1 s ago, is no loss.
    fn watch_silence(&mut self, usable: bool) {
        let Some(stream) = self.stream.as_mut() else { return };
        if usable {
            stream.silent_since = None;
            return;
        }
        let now = self.core.now();
        if now < stream.start {
            return;
        }
        let since = *stream.silent_since.get_or_insert(self.host.now());
        if self.host.now().saturating_sub(since) <= Wall::from_secs(1) || i128::from(now) <= i128::from(stream.start) + i128::from(self.core.mcr) {
            return;
        }
        // The intent is read again, as `follow` reads it: a cut booked while `rx_recv` ran is no loss.
        let cut = {
            let chain = &mut *self.core.rx_chain[self.k].lock();
            refresh_intent(chain, &lock(&self.core.streams), stream_key(Dir::Rx, self.k), stream);
            chain.cut()
        };
        if cut.is_none_or(|cut| now < cut) {
            self.core.device_lost(self.core.device.stream_device(Dir::Rx, self.k), "UR-29: the receive stream yielded nothing for 1 s");
        }
    }

    /// UR-17: a stream past its cut that has been quiet for the quiet span is ended.
    fn end_quiet(&mut self, now: i64) {
        let Some(stream) = self.stream.as_ref() else { return };
        let span = quiet_span(&self.core, stream);
        let quiet = self.host.now().saturating_sub(self.last_samples) >= Wall::from_nanos(self.core.ns(span).max(0) as u64);
        let cut = self.core.rx_chain[self.k].lock().cut();
        let ended = cut.is_some_and(|cut| quiet && i128::from(now) >= i128::from(cut) + i128::from(span));
        if ended {
            self.core.rx_chain[self.k].lock().request_end_now();
            self.try_end();
        }
    }

    /// `true` when the block held a sample not delivered before.
    fn samples(&mut self, first_tick: i64, mut samples: Vec<Vec<Iq>>) -> bool {
        let clock = self.stream.as_ref().map(|stream| stream.clock).expect("a stream");
        let mut chain = self.core.rx_chain[self.k].lock();
        let segment = chain.segment().expect("an active RX stream has a chain segment");
        chain.first_sample(segment);
        let mut streams = lock(&self.core.streams);
        let key = stream_key(Dir::Rx, self.k);
        refresh_intent(&mut chain, &streams, key, self.stream.as_ref().expect("a stream"));
        let cut = chain.cut();
        let stream = self.stream.as_mut().expect("a stream");
        if first_tick < clock.origin || first_tick < stream.not_before {
            // The old stream's samples still in flight after its stop (Review M, N-3;
            // Review N, B1: after a late switch they can follow the new origin).
            self.core.stat("rx_before_origin", 1);
            drop(streams);
            drop(chain);
            return false;
        }
        let offset = first_tick - clock.origin;
        if offset.rem_euclid(clock.n) != 0 {
            self.core.stat("rx_off_lattice", 1);
        }
        let mut k = crate::lattice_index(offset, clock.n);
        let mut len = samples.first().map_or(0, Vec::len) as i64;
        let mut ended = false;
        // The cut and what this block delivers are read and written together, so that a
        // `Stop` booked after them cuts after the block (RM-16's floor, `Item.delivered`).
        if let Some(cut_k) = cut.map(|cut| clock.at_or_after(cut)).filter(|cut_k| k + len >= *cut_k) {
            len = (cut_k - k).max(0);
            ended = true;
        }
        // RM-38: a block wholly behind what the device has returned is dropped below, so it writes no floor.
        let usable = len > 0;
        let mut started = None;
        // RM-44: the segment's first usable block starts it, also one a full link then discards.
        if usable {
            if matches!(stream.progress, Progress::Nothing) {
                stream.progress = Progress::Delivered { answered: false };
            }
            if let Some(action) = segment.by.and_then(|by| streams.stream_mut(key).asking.remove(&by)) {
                started = Some((action, streams.asked.begin(action), clock.instant(k.max(stream.read))));
            }
        }
        if k + len > stream.read {
            let delivered = cut.map_or(k + len, |cut| (k + len).min(clock.at_or_after(cut)));
            streams.delivered(stream_key(Dir::Rx, self.k), clock.origin, stream.config, delivered);
        }
        drop(streams);
        drop(chain);
        if k < stream.read {
            let trim = stream.read - k;
            if trim >= len {
                self.core.stat("rx_overlapping", 1);
                if ended {
                    self.try_end();
                }
                return false;
            }
            self.core.stat("rx_overlapping", 1);
            for channel in &mut samples {
                channel.drain(..trim as usize);
            }
            len -= trim;
            k = stream.read;
        }
        if len > 0 {
            if let Some(handle) = stream.handle.take() {
                // RM-25, UR-17: the clock is registered at its first block.
                if let Err(error) = self.core.clocks.register_sample_clock(&handle, stream.clock.origin) {
                    self.core.reject_note(json!({ "clock_not_registered": error.to_string() }));
                }
            }
            let (expected, read) = (stream.expected, stream.read);
            let lost = (k > expected).then(|| (k - expected) as u64);
            let pending = std::mem::take(&mut stream.pending);
            stream.stale_overrun = false;
            // UR-17…UR-19, RM-38: the reports are qualified against this read, so a report never takes an earlier gap; what a discarded block yields waits in the carry for the block a link accepts.
            let own = k - read;
            if own > 0 {
                // Each report adds its flag; a jump no report announced is a sequence discontinuity (UR-18).
                stream.carry.flags = stream.carry.flags | BlockFlags::GAP_BEFORE | if pending.is_empty() { BlockFlags::SEQ_DISCONTINUITY } else { BlockFlags::NONE };
                for cause in &pending {
                    stream.carry.flags = stream.carry.flags
                        | match cause {
                            Pending::Overrun => BlockFlags::RESTARTED,
                            Pending::MissedStart => BlockFlags::NONE,
                            Pending::Sequence => BlockFlags::SEQ_DISCONTINUITY,
                            Pending::Alignment => BlockFlags::ALIGNMENT,
                        };
                }
                if let Some(payload) = ezsdr_radio::payloads::rx_overflow_payload(&loss_causes(&pending), Some(own as u64)) {
                    let fresh = LossReport { first: read, lost: payload.lost, cause: payload.cause };
                    match stream.carry.loss.as_mut() {
                        Some(carried) => carried.merge(&fresh),
                        None => stream.carry.loss = Some(fresh),
                    }
                    stream.carry.gaps.push((read, k));
                }
            }
            if pending.contains(&Pending::Alignment) {
                let (first, lost) = stream.carry.alignment.unwrap_or((read, 0));
                stream.carry.alignment = Some((first.min(read), lost + own as u64));
            }
            let flags = if lost.is_some() { BlockFlags::GAP_BEFORE } else { BlockFlags::NONE } | stream.carry.flags;
            let channels = stream.channels.count().max(1) as usize;
            let mut header = BlockHeader::new(TimePoint::new(clock.domain, k), len as u32, channels as u16, Direction::Rx, RxView::Cf32.contract());
            header.flags = flags;
            header.lost = lost;
            let views: Vec<&[Iq]> = samples.iter().map(Vec::as_slice).collect();
            let (built, full, refused) = publish_views(&self.core, self.k, header, &views, &mut self.pool, &mut self.pool16);
            if let Some(error) = refused {
                // One row per block, whichever views could not build it.
                self.core.timing(json!({ "what": "rx_block_refused", "error": error }));
            }
            if built && !full {
                self.core.stat("rx_blocks", 1);
                self.core.stat("rx_samples", len);
            }
            if full {
                self.core.stat(rx_link::DISCARDED_STAT, len);
                // The floor written before the publish goes back: the block carried nothing (SC-20a).
                let mut streams = lock(&self.core.streams);
                streams.undeliver(stream_key(Dir::Rx, self.k), stream.expected);
                drop(streams);
                stream.read = k + len;
                if stream.discards.refuse(len as u64).raise_event {
                    self.core.emit_at(&self.core.stream_node(Dir::Rx, self.k), EventKind::LINK_BACKPRESSURE, Severity::Warning, rx_link::event_payload(), TimePoint::new(clock.domain, k));
                }
            } else {
                // RM-17, UR-20: the events of the reports this block carries, after its publish, once for the whole jump.
                let carry = std::mem::take(&mut stream.carry);
                stream.expected = k + len;
                stream.read = k + len;
                if let Some(payload) = carry.loss.and_then(|report| report.payload()) {
                    emit_overflow(&self.core, self.k, TimePoint::new(clock.domain, carry.loss.expect("a loss report").first), &payload);
                }
                if let Some((first, lost)) = carry.alignment {
                    let payload = serde_json::to_value(AlignmentErrorPayload { lost }).expect("a payload");
                    self.core.emit_at(&self.core.stream_node(Dir::Rx, self.k), kinds::ALIGNMENT_ERROR, Severity::Error, payload, TimePoint::new(clock.domain, first));
                }
            }
            if self.first {
                self.first = false;
                // The stall's origin is the host clock's time; `host_delay_ms` is real
                // (plan 30 §4.3: the diagnostic stays wall time).
                self.stall_at = Some(self.host.now());
                self.core.timing(json!({
                    "what": "first_rx_block", "index": k, "host_delay_ms": self.started.elapsed().as_millis() as u64,
                    "packet_samples": stream.packet, "block_len": self.core.block_len,
                }));
            }
        }
        if let Some((action, outcome, at)) = started {
            stream.progress = Progress::Delivered { answered: true };
            self.core.tell(None, action, outcome, Some(at));
        }
        if ended {
            self.try_end();
        }
        usable
    }
}

impl Rx {
    /// The slots each view's pool holds so far, `(cf32, sc16)`: a view no link takes is never filled (RM-2).
    #[cfg(test)]
    pub(super) fn pool_slots(&self) -> (usize, usize) {
        (self.pool.slots(), self.pool16.slots())
    }
}

/// RM-2: builds each linked view's block of stream `k` from the device codes and publishes it: sc16 is the codes, cf32 is `D` of them, computed only when that view is linked. `header` is the cf32 view's.
/// Answers whether a block was built, whether a link answered `Full` on either view (RM-38: a discard, not a drop; a block that could not be built is no discard either) and why one could not be built.
pub(super) fn publish_views(core: &Core, k: usize, header: BlockHeader, samples: &[&[Iq]], pool: &mut HostPool, pool16: &mut HostPool) -> (bool, bool, Option<String>) {
    let (channels, n) = (usize::from(header.channels), header.len as usize);
    let (mut built, mut full, mut refused) = (false, false, None);
    if !core.links(k).is_empty() {
        let bytes = pool.fill(channels * n * RxView::Cf32.bytes_per_sample() as usize, |buffer| {
            for (c, channel) in samples.iter().take(channels).enumerate() {
                for (i, sample) in channel.iter().take(n).enumerate() {
                    write_cf32(buffer, n, c, i, dequantize(sample[0]), dequantize(sample[1]));
                }
            }
        });
        match publish_view(core, header.clone(), bytes, RxView::Cf32, core.links(k)) {
            Ok(discarded) => (built, full) = (true, full | discarded),
            Err(error) => refused = Some(error),
        }
    }
    if !core.links16(k).is_empty() {
        let bytes = pool16.fill(channels * n * RxView::Sc16.bytes_per_sample() as usize, |buffer| {
            for (c, channel) in samples.iter().take(channels).enumerate() {
                for (i, sample) in channel.iter().take(n).enumerate() {
                    write_sc16(buffer, n, c, i, sample[0], sample[1]);
                }
            }
        });
        let mut header = header;
        header.contract = RxView::Sc16.contract();
        match publish_view(core, header, bytes, RxView::Sc16, core.links16(k)) {
            Ok(discarded) => (built, full) = (true, full | discarded),
            Err(error) => refused = refused.or(Some(error)),
        }
    }
    (built, full, refused)
}

/// Publishes one view's block to that view's links (UR-17): whether a link answered `Full` (RM-38), or why the block could not be built; any other refusal is a counted drop.
fn publish_view(core: &Core, header: BlockHeader, bytes: Arc<[u8]>, view: RxView, links: &[Arc<dyn ezsdr_kernel::stream::DataLink>]) -> Result<bool, String> {
    let block = Arc::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, view.bytes_per_sample()).map_err(|error| error.to_string())?);
    let mut full = false;
    for link in links {
        match link.publish(block.clone()) {
            PublishOutcome::Accepted => {}
            PublishOutcome::Full => full = true,
            _ => core.stat("link_drops_seen", 1),
        }
    }
    Ok(full)
}

/// RM-16: the first sample no accepted block carries, as the bookings read it (`Streams`' floor), which a block being published and discarded may move (SC-20a).
fn floor(streams: &super::core::Streams, key: StreamKey, stream: &Stream) -> i64 {
    streams.first_undelivered(key).map_or(stream.expected, |(_, _, delivered)| delivered)
}

fn refresh_intent(chain: &mut RxChain, streams: &super::core::Streams, key: StreamKey, stream: &Stream) {
    let planned = streams.line(key).and_then(|line| line.segment(stream.clock.origin, stream.config));
    if let Some(cut) = planned.map_or(Some(0), |segment| segment.cut) {
        chain.request_cut(stream.clock.instant(cut.max(stream.expected)));
    }
    if matches!(streams.stop, Some((_, StopMode::Abort))) {
        chain.request_cut(stream.clock.instant(floor(streams, key, stream)));
    }
}

/// How long a stream past its cut must have been silent to be taken as ended: a block and
/// the delivery allowance, so that a slow link's last samples before the cut are waited
/// for (Review N, B2).
fn quiet_span(core: &Core, stream: &Stream) -> i64 {
    x3xx::rx_span_ticks(core.block_len as u64, stream.config.ratio, core.ticks(DELIVERY_ALLOWANCE_NS))
}

/// The causes of the loss reports among `pending`, in arrival order: an alignment report or a missed start is not a loss (RM-17).
fn loss_causes(pending: &[Pending]) -> Vec<RxOverflowCause> {
    pending
        .iter()
        .filter_map(|pending| match pending {
            Pending::Overrun => Some(RxOverflowCause::Overrun),
            Pending::Sequence => Some(RxOverflowCause::Sequence),
            Pending::Alignment | Pending::MissedStart => None,
        })
        .collect()
}

/// UR-20: one hot-path `RX_OVERFLOW` of stream `k`.
pub(super) fn emit_overflow(core: &Core, k: usize, at: TimePoint, payload: &ezsdr_radio::payloads::RxOverflowPayload) {
    if let Err(error) = core.events.emit(core.overflow(k), at, Severity::Warning, &payload.to_hot()) {
        core.reject_note(json!({ "event_not_emitted": kinds::RX_OVERFLOW, "error": error.to_string() }));
    }
}

#[cfg(test)]
mod differential;

#[cfg(test)]
mod tests {
    use super::super::control::ColdConfig;
    use super::super::core::{Holder, RxDevice};
    use super::super::test_support::ScriptedLink;
    use super::*;
    use crate::device::Device;
    use ezsdr_kernel::module_api::Link;
    use ezsdr_kernel::stream::{BackPressure, DataLink};
    use ezsdr_kernel::stream::{ContinuityBuilder, DropCarry, GapCause};
    use ezsdr_radio::payloads::RxOverflowPayload;
    use ezsdr_radio::timeline::{Item, Kind, Line, Segment};
    use std::collections::BTreeMap;

    struct NoActions;
    impl ezsdr_kernel::module_api::ActionReceiver for NoActions {
        fn recv(&self) -> Option<ezsdr_kernel::module_api::Dispatched> {
            None
        }
    }

    fn link() -> Arc<dyn ezsdr_kernel::stream::DataLink> {
        link_of(RxView::Cf32)
    }

    /// A link on `view`'s port with its contract (RM-2).
    fn link_of(view: RxView) -> Arc<dyn ezsdr_kernel::stream::DataLink> {
        let decl = ezsdr_kernel::stream::DataLinkDecl {
            id: ezsdr_kernel::id::DataLinkId::local(0),
            from: ezsdr_kernel::contract::PortRef { component: ezsdr_kernel::spec::Ident::parse("radio").unwrap(), port: ezsdr_kernel::spec::Ident::parse("rx").unwrap() },
            to: ezsdr_kernel::contract::PortRef { component: ezsdr_kernel::spec::Ident::parse("rec").unwrap(), port: ezsdr_kernel::spec::Ident::parse("in").unwrap() },
            contract: view.contract(),
            policy: BackPressure::DropOldest,
            capacity: 16,
        };
        ezsdr_link_host::HostLinkModule::new().create(&decl).unwrap()
    }

    /// uhd-rx with the stream T0 started at 0, `channels` at 1 MS/s on the 200 MHz root, and
    /// its timeline with this Module's terms.
    fn rx(core: &Arc<Core>, channels: usize) -> (Rx, Clock) {
        let (handle, clock) = rx_setup(core, channels);
        let set = Channels::first(channels as u32);
        core.device.rx_open(0, &(0..channels).collect::<Vec<usize>>()).unwrap();
        // The record of an open that arm made (UR-13).
        lock(&core.streams).record_open(stream_key(Dir::Rx, 0), Some(set));
        core.device.rx_start(0, clock.origin).unwrap();
        let (to_rx, cmds) = std::sync::mpsc::channel();
        std::mem::forget(to_rx);
        (Rx::new(core.clone(), 0, cmds, Some((handle, set, clock.origin)), None), clock)
    }

    /// An owner with no segment yet, its streamer not opened.
    fn rx_unopened(core: &Arc<Core>, channels: usize) -> (Rx, Clock) {
        let (_, clock) = rx_setup(core, channels);
        let (to_rx, cmds) = std::sync::mpsc::channel();
        std::mem::forget(to_rx);
        (Rx::new(core.clone(), 0, cmds, None, None), clock)
    }

    fn rx_setup(core: &Arc<Core>, channels: usize) -> (SampleClockHandle, Clock) {
        let stream = core.id.child("rx").unwrap();
        let handle = core.clocks.declare_sample_clock(stream, core.root, Rational::new(200, 1).unwrap()).unwrap();
        let clock = Clock { domain: handle.id(), origin: 0, n: 200 };
        rx_line_on(core, 0, channels);
        (handle, clock)
    }

    /// Receive stream `k`'s timeline line, `channels` at 1 MS/s.
    fn rx_line_on(core: &Arc<Core>, k: usize, channels: usize) {
        let config = Config { channels: Channels::first(channels as u32), ratio: Rational::new(200, 1).unwrap() };
        lock(&core.streams).lines.insert(
            stream_key(Dir::Rx, k),
            Line::new(ezsdr_radio::timeline::Stream {
                direction: Direction::Rx,
                origin: 0,
                config,
                lead: core.ticks(ezsdr_radio::timeline::start_lead_ns(&core.description.timing)),
                call: core.block_len as i64,
                allowance: core.ticks(DELIVERY_ALLOWANCE_NS),
            }),
        );
    }

    /// The receive plan set to segments at 1 MS/s, one channel, each `(origin, cut, by)`,
    /// as bookings would have left it.
    fn plan(core: &Core, segments: &[(i64, Option<i64>, Option<u64>)]) {
        let config = Config { channels: Channels::first(1), ratio: Rational::new(200, 1).unwrap() };
        let mut streams = lock(&core.streams);
        let key = stream_key(Dir::Rx, 0);
        for by in segments.iter().filter_map(|(_, _, by)| *by) {
            streams.stream_mut(key).configs.insert(by, Arc::new(ColdConfig::new(BTreeMap::new())));
        }
        let mut line = streams.line(key).expect("the receive line").clone();
        line.plan = segments.iter().map(|&(origin, cut, by)| Segment { origin, cut, config, by, bound: None }).collect();
        streams.lines.insert(key, line);
    }

    fn rx_with_plan(core: &Arc<Core>, segments: &[Segment]) -> (Rx, Clock) {
        rx_with_plan_on(core, 0, segments)
    }

    fn rx_with_plan_on(core: &Arc<Core>, k: usize, segments: &[Segment]) -> (Rx, Clock) {
        let first = segments[0];
        let handle = core.clocks.declare_sample_clock(core.stream_node(Dir::Rx, k), core.root, first.config.ratio).unwrap();
        let clock = Clock { domain: handle.id(), origin: first.origin, n: first.config.ratio.num() as i64 };
        let key = stream_key(Dir::Rx, k);
        {
            let mut streams = lock(&core.streams);
            let mut line = streams.line(key).unwrap().clone();
            line.plan = segments.to_vec();
            streams.lines.insert(key, line);
            for by in segments.iter().filter_map(|segment| segment.by) {
                streams.stream_mut(key).configs.insert(by, Arc::new(ColdConfig::new(core.description.defaults())));
            }
        }
        let channels = first.config.channels;
        core.device.rx_open(k, &channels.iter().map(|channel| channel as usize).collect::<Vec<_>>()).unwrap();
        lock(&core.streams).record_open(key, Some(channels));
        core.device.rx_start(k, first.origin).unwrap();
        let (to_rx, cmds) = std::sync::mpsc::channel();
        std::mem::forget(to_rx);
        (Rx::new(core.clone(), k, cmds, Some((handle, channels, first.origin)), None), clock)
    }

    /// Books a receive command as uhd-control does, its segment's configuration with it.
    fn book(core: &Core, e: i64, seq: u64, kind: Kind) {
        let key = stream_key(Dir::Rx, 0);
        let mut streams = lock(&core.streams);
        streams.stream_mut(key).configs.insert(seq, Arc::new(ColdConfig::new(BTreeMap::new())));
        assert!(streams.book(core, key, Item { e, seq, ready: 0, delivered: None, refused: false, kind }, None));
    }

    /// `book` for a `start_rx` whose configuration is the snapshot of Action `id`, as uhd-control keeps it: a refused configure names the Action.
    fn book_start_of(core: &Core, e: i64, seq: u64, id: u64) {
        let (key, id) = (stream_key(Dir::Rx, 0), ezsdr_kernel::event::ActionId(id));
        let mut streams = lock(&core.streams);
        streams.stream_mut(key).configs.insert(seq, Arc::new(ColdConfig::of(core.description.defaults(), id)));
        assert!(streams.book(core, key, Item { e, seq, ready: 0, delivered: None, refused: false, kind: Kind::Start { bound: None } }, Some(id)));
    }

    /// The refusals told so far: each `COMMAND_REJECTED`'s Action and reason.
    fn rejections(events: &ezsdr_kernel::event::EventCollector) -> Vec<(serde_json::Value, String)> {
        events
            .drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0))
            .into_iter()
            .filter(|event| event.kind.as_str() == kinds::COMMAND_REJECTED)
            .map(|event| (event.payload["action"].clone(), event.payload["reason"].as_str().unwrap().to_owned()))
            .collect()
    }

    /// An owner on stream `k` (#126's two-stream tests) with `set`'s channels, its line as `rx` makes stream 0's.
    fn rx_stream(core: &Arc<Core>, k: usize, set: Channels) -> (Rx, Clock) {
        let handle = core.clocks.declare_sample_clock(core.stream_node(Dir::Rx, k), core.root, Rational::new(200, 1).unwrap()).unwrap();
        let clock = Clock { domain: handle.id(), origin: 0, n: 200 };
        let config = Config { channels: set, ratio: Rational::new(200, 1).unwrap() };
        lock(&core.streams).lines.insert(
            stream_key(Dir::Rx, k),
            Line::new(ezsdr_radio::timeline::Stream {
                direction: Direction::Rx,
                origin: 0,
                config,
                lead: core.ticks(ezsdr_radio::timeline::start_lead_ns(&core.description.timing)),
                call: core.block_len as i64,
                allowance: core.ticks(DELIVERY_ALLOWANCE_NS),
            }),
        );
        core.device.rx_open(k, &set.iter().map(|channel| channel as usize).collect::<Vec<usize>>()).unwrap();
        lock(&core.streams).record_open(stream_key(Dir::Rx, k), Some(set));
        core.device.rx_start(k, clock.origin).unwrap();
        let (to_rx, cmds) = std::sync::mpsc::channel();
        std::mem::forget(to_rx);
        (Rx::new(core.clone(), k, cmds, Some((handle, set, clock.origin)), None), clock)
    }

    /// What `Provider::stop(mode)` books while it runs: the streams' end at the current instant.
    fn stop_now(core: &Core, mode: StopMode) {
        let at = core.now();
        let mut streams = lock(&core.streams);
        streams.stop = Some((at, mode));
        streams.end(core, at, mode == StopMode::Abort, false);
        core.release_streams(streams);
    }

    /// Every event the collector holds, drained (a drain consumes).
    fn drained(events: &ezsdr_kernel::event::EventCollector) -> Vec<ezsdr_kernel::event::Event> {
        events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0))
    }

    /// The events of one kind among `events`, in delivery order.
    fn of_kind<'a>(events: &'a [ezsdr_kernel::event::Event], kind: &str) -> Vec<&'a ezsdr_kernel::event::Event> {
        events.iter().filter(|event| event.kind.as_str() == kind).collect()
    }

    /// The blocks `link` delivered, drained, as `(domain, first sample, len, flags, lost)`.
    fn delivered(link: &dyn ezsdr_kernel::stream::DataLink) -> Vec<(ClockDomainId, i64, u32, BlockFlags, Option<u64>)> {
        std::iter::from_fn(|| link.receive().map(|(block, _)| block))
            .map(|block| {
                let header = block.header();
                (header.first_sample_time.domain(), header.first_sample_time.ticks_in(header.first_sample_time.domain()).unwrap(), header.len, header.flags, header.lost) // own domain: each block's clock is returned beside its ticks
            })
            .collect()
    }

    /// The floor a booking reads: the first sample of the running segment no accepted block carries.
    fn floor_of(core: &Core, k: usize) -> Option<i64> {
        lock(&core.streams).first_undelivered(stream_key(Dir::Rx, k)).map(|(_, _, delivered)| delivered)
    }

    #[test]
    fn ur_24_an_abort_keeps_overflow_and_later_samples_off_the_link() {
        let output = link();
        let (core, _device, _time, _) = super::super::test_support::rig_with_links(vec![output.clone()]);
        let (mut rx, clock) = rx(&core, 2);

        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        rx.command(RxCmd::Shutdown(StopMode::Abort));
        assert!(rx.stream.is_none(), "abort ends the stream at the first sample not delivered");
        rx.receive(samples(clock.instant(6_000), 6_000));

        assert!(output.receive().is_none(), "abort publishes no overflow/drain tail at or after its cut");
        assert_eq!(clock.origin, 0);
    }

    #[test]
    fn ur_24_fake_host_silence_delivers_no_block() {
        let device = crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, faults: vec![crate::device::FakeFault::Silence(Wall::ZERO)], ..Default::default() });
        let _guard = super::super::test_support::clock_guard(&device.host());
        device.set_time(0);
        device.rx_open(0, &[0]).unwrap();
        device.rx_start(0, 0).unwrap();
        assert!(matches!(device.rx_recv(0, 2_000, Wall::ZERO, false), RxRecv::Timeout));
        device.set_time(400_000);
        assert!(matches!(device.rx_recv(0, 2_000, Wall::ZERO, false), RxRecv::Timeout), "no host block is delivered");
    }

    #[test]
    fn ur_24_a_cut_receive_uses_one_short_packet_and_preserves_successor_lead() {
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig {
            clock: crate::ClockMode::Manual,
            rx_latency: Wall::from_micros(6_500),
            rx_packet: Some(500),
            ..Default::default()
        }));
        let mut description = super::super::test_support::default_description(20_000);
        description.timing.rx_start_lead_ns = 3_000_000;
        let (core, time, _) = super::super::test_support::rig_on_description(spy.clone(), vec![link()], BTreeMap::new(), description);
        spy.watch(&core);
        spy.report_rx_packet_max(20_000);
        let guard = super::super::test_support::clock_guard(&spy.host());
        spy.set_time(core.now());
        let (mut rx, clock) = rx(&core, 1);
        let now = clock.instant(46_000);
        let expected = 23_000;
        let cut_index = 43_000;
        let cut = clock.instant(cut_index);
        let call = core.block_len.max(spy.rx_packet_samples(0)) as i64;
        assert_eq!(call, 20_000);
        time.advance_to(core.at(now)).unwrap();
        spy.set_time(now);
        spy.apply(Dir::Rx, 0, &crate::device::Settings { rate: Some(1e6), freq: Some(1e9), ..Default::default() }).unwrap();
        spy.rx_start(0, now).unwrap();
        rx.stream.as_mut().unwrap().expected = expected;
        core.rx_chain[0].lock().request_cut(cut);
        let allowance = core.ticks(DELIVERY_ALLOWANCE_NS);
        let lead = core.ticks(core.description.timing.rx_start_lead_ns);
        let successor = cut + call * clock.n + allowance + lead;
        plan(&core, &[(0, Some(cut_index), None), (successor, None, Some(1))]);

        let gate = spy.stop_after("rx_recv");
        let (done, finished) = std::sync::mpsc::channel();
        let worker = core
            .device
            .host()
            .spawn("rx-short-packet-deadline", move || {
                rx.turn();
                let _ = done.send(rx);
            })
            .unwrap();
        // The worker is a participant before the clock is released, so the exact return time below does not depend on this thread.
        drop(guard);
        gate.wait();
        let returned_at = spy.time_now().unwrap();
        assert_eq!(returned_at, now + core.ticks(7_000_000), "the one-packet receive returned after 500 samples and delivery latency");
        time.advance_to(core.at(returned_at)).unwrap();
        spy.set_time(returned_at);
        gate.release();
        let rx = finished.recv_timeout(Wall::from_secs(10)).expect("the owner completed its cut receive");
        worker.join().unwrap();

        assert!(rx.stream.is_none(), "the late packet is clipped at the cut and the owner stops");
        assert_eq!(spy.rx_requests(), [20_000], "the request is larger than the FakeDevice's actual 500-sample packets");
        assert!(successor - core.now() >= lead, "a repeated per-packet timeout consumed the successor's lead: successor={successor}, now={}", core.now());
    }

    #[test]
    fn ur_24_a_far_future_cut_keeps_pre_cut_receives_multi_packet() {
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, rx_packet: Some(500), ..Default::default() }));
        let output = link();
        let (core, time, _) = super::super::test_support::rig_on_description(spy.clone(), vec![output.clone()], BTreeMap::new(), super::super::test_support::default_description(2_000));
        spy.watch(&core);
        let guard = super::super::test_support::clock_guard(&spy.host());
        spy.set_time(core.now());
        let (mut rx, clock) = rx(&core, 1);
        let cut_at = core.ticks(40_000_000);
        plan(&core, &[(0, Some(clock.at_or_after(cut_at)), None)]);
        spy.rx_start(0, 0).unwrap();

        // Register before releasing the freeze; channel waits keep the owner busy between turns.
        let (turn, turns) = std::sync::mpsc::channel();
        let (first_done, first_turn) = std::sync::mpsc::channel();
        let (second_done, second_turn) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let worker = spy
            .host()
            .spawn("rx-far-future-cut", move || {
                turns.recv().unwrap();
                rx.turn();
                first_done.send(()).unwrap();
                turns.recv().unwrap();
                rx.turn();
                second_done.send(rx).unwrap();
                let _ = released.recv();
            })
            .unwrap();
        drop(guard);

        turn.send(()).unwrap();
        first_turn.recv_timeout(Wall::from_secs(10)).expect("the pre-cut receive completed");
        assert_eq!(spy.rx_requests(), [2_000], "the booked cut does not shrink the ordinary request");
        assert_eq!(spy.rx_packet_modes(), [false], "a read that starts before the cut remains multi-packet");
        assert_eq!(received(&output).iter().map(|(_, _, len)| *len).collect::<Vec<_>>(), [2_000], "the pre-cut read returned four 500-sample packets");

        time.advance_to(core.at(cut_at)).unwrap();
        spy.set_time(cut_at);
        turn.send(()).unwrap();
        let _rx = second_turn.recv_timeout(Wall::from_secs(10)).expect("the post-cut receive completed");
        assert_eq!(spy.rx_requests(), [2_000, 2_000], "the request size is unchanged after the cut");
        assert_eq!(spy.rx_packet_modes(), [false, true], "only the read starting at/after the cut is one-packet");
        assert_eq!(received(&output).iter().map(|(_, _, len)| *len).collect::<Vec<_>>(), [500], "the post-cut read returns one device packet");
        drop(release);
        worker.join().unwrap();
    }

    #[test]
    fn rx_chain_abandon_unowned_records_cleanup_state() {
        let (core, device, _, _) = super::super::test_support::rig_with_links(vec![link()]);
        let (to_rx, cmds) = std::sync::mpsc::channel();
        std::mem::forget(to_rx);
        let mut rx = Rx::new(core.clone(), 0, cmds, None, None);
        core.rx_chain[0].lock().abandon_unowned();

        assert!(matches!(rx.turn(), Turn::Exit));

        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Uncertain);
        assert!(!device.calls().iter().any(|call| call.starts_with("rx_start") || call.starts_with("rx_recv")), "shutdown has no streamer to recover");
    }

    #[test]
    fn ur_24_nonloss_rx_stop_failure_leaves_the_chain_uncertain() {
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..Default::default() }));
        let (core, time, events) = super::super::test_support::rig_on_description(spy.clone(), vec![link()], BTreeMap::new(), super::super::test_support::default_description(2_000));
        spy.watch(&core);
        let _guard = super::super::test_support::clock_guard(&spy.host());
        spy.set_time(core.now());
        let (mut rx, clock) = rx(&core, 1);
        let starts = spy.seen("rx_start");
        let stop_at = core.now();
        {
            let mut streams = lock(&core.streams);
            streams.stop = Some((stop_at, StopMode::Orderly));
        }
        core.rx_chain[0].lock().request_cut(stop_at);
        let flush_at = stop_at + core.block_len as i64 * clock.n;
        time.advance_to(core.at(flush_at)).unwrap();
        spy.set_time(flush_at);
        spy.refuse_rx_stop(crate::DeviceError::failed("test: scripted rx_stop refusal"));

        rx.try_end();

        assert!(rx.stream.is_none());
        assert_eq!(spy.seen("rx_stop"), 1);
        assert_eq!(spy.seen("rx_start"), starts, "a failed stop starts no recovery");
        assert_eq!(spy.seen("rx_recv"), 0);
        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Uncertain, "a refused stop leaves the device fact uncertain");
        // The refusal is labelled as a stop (RM-22), not as an update.
        let refused: Vec<_> = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == kinds::COMMAND_REJECTED).collect();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!(refused[0].payload["kind"], "stop");
    }

    /// A manual-clock fake behind the spy, its rig and the held clock, for the open of a receive streamer.
    fn spied_open_rig() -> (Arc<super::super::test_support::LockSpy>, Arc<Core>, Arc<ezsdr_kernel::event::EventCollector>, crate::host::Driver) {
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..Default::default() }));
        let (core, _time, events) = super::super::test_support::rig_on_description(spy.clone(), vec![link()], BTreeMap::new(), super::super::test_support::default_description(2_000));
        spy.watch(&core);
        let _guard = super::super::test_support::clock_guard(&spy.host());
        spy.set_time(core.now());
        (spy, core, events, _guard)
    }

    #[test]
    fn ur_16_an_open_stops_the_streamer_before_its_first_start_and_cancels_an_orphaned_start() {
        // UR-16, UR-33 (#67): a start an earlier close left queued on the radio — a failed owner
        // spawn, a stop that failed, a process that died — is cancelled by the untimed stop the
        // next open makes before anything is started; the device log reads open, stop, then the
        // start, and the reopened streamer is silent through the old origin.
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let (core, time, _events) = super::super::test_support::rig_on(device.clone(), vec![link()], 2_000);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let origin = core.ticks(5_000_000_000);
        core.open_streamer(Dir::Rx, 0, Channels::first(1)).unwrap();
        device.rx_start(0, origin).unwrap();
        device.close_streams();
        core.open_streamer(Dir::Rx, 0, Channels::first(1)).unwrap();
        let calls = device.calls();
        let position = |name: &str, nth: usize| calls.iter().enumerate().filter(|(_, call)| call.starts_with(name)).map(|(i, _)| i).nth(nth).unwrap_or_else(|| panic!("{name} #{nth}: {calls:?}"));
        assert!(position("rx_start", 0) < position("close_streams", 0) && position("close_streams", 0) < position("rx_open", 1) && position("rx_open", 1) < position("rx_stop", 1), "{calls:?}");
        assert_eq!(calls.iter().filter(|call| call.starts_with("rx_stop")).count(), 2, "one untimed stop on each open: {calls:?}");
        super::super::test_support::device_at(&core, &time, &device, origin - core.ticks(50_000_000));
        for _ in 0..6 {
            assert_eq!(device.rx_recv(0, 2_000, Wall::from_millis(100), false), RxRecv::Timeout, "the orphaned start delivered: {:?}", device.calls());
        }
        assert!(device.time_now().unwrap() >= origin + core.ticks(500_000_000));
    }

    #[test]
    fn ur_16_a_failed_stop_on_open_refuses_the_segment_and_starts_nothing() {
        // UR-16, UR-24, UR-25: the open's stop refused (not a loss) is the open's refusal: the
        // owner makes no start, the refusal is the segment's, and the streamer is recorded as not open.
        let (spy, core, events, _guard) = spied_open_rig();
        let (mut rx, _) = rx_unopened(&core, 1);
        plan(&core, &[(core.ticks(5_000_000_000), None, Some(1))]);
        spy.refuse_rx_stop(crate::DeviceError::failed("test: scripted rx_stop refusal"));
        assert!(rx.begin());
        assert_eq!((spy.seen("rx_open"), spy.seen("rx_stop"), spy.seen("rx_start")), (1, 1, 0), "{:?}", spy.order());
        let refused: Vec<_> = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == kinds::COMMAND_REJECTED).collect();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].payload["reason"].as_str().unwrap().starts_with("UR-16: the untimed stop on open:"), "{refused:?}");
        assert!(rx.stream.is_none());
        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Off, "no start was issued");
        assert!(matches!(lock(&core.streams).stream(stream_key(Dir::Rx, 0)).set, super::super::core::DeviceSet::Unknown), "the streamer is not recorded as open");
    }

    #[test]
    fn ur_29_a_loss_found_by_the_stop_on_open_is_published_once_and_nothing_follows() {
        let (spy, core, events, _guard) = spied_open_rig();
        let (mut rx, _) = rx_unopened(&core, 1);
        plan(&core, &[(core.ticks(5_000_000_000), None, Some(1))]);
        spy.refuse_rx_stop(crate::DeviceError { lost: true, message: "test: lost at the open's stop".to_owned(), device: None, reached: true });
        assert!(rx.begin());
        assert!(core.is_lost());
        let order = spy.order();
        let stop = order.iter().position(|name| *name == "rx_stop").expect("the stop on open");
        assert!(order[stop + 1..].iter().all(|name| *name == "mark_lost"), "no device call but the loss's follows the lost stop: {order:?}");
        assert_eq!(spy.seen("rx_start"), 0);
        let lost = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count();
        assert_eq!(lost, 1);
    }

    #[test]
    fn ur_24_a_loss_during_rx_receive_finishes_without_recovery_calls() {
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..Default::default() }));
        let (core, _time, events) = super::super::test_support::rig_on_description(spy.clone(), vec![link()], BTreeMap::new(), super::super::test_support::default_description(2_000));
        spy.watch(&core);
        let _guard = super::super::test_support::clock_guard(&spy.host());
        spy.set_time(core.now());
        let (mut rx, _) = rx(&core, 1);

        rx.receive(RxRecv::Failed(crate::DeviceError { lost: true, message: "scripted loss during RX receive".to_owned(), device: None, reached: true }));
        let calls_at_loss = spy.log().len();
        rx.try_end();

        assert_eq!(spy.log().len(), calls_at_loss, "finish makes no recovery call after loss: {:?}", spy.log());
        // The loss branch ends the stream before any stop is booked: without it the gate would return `None` after the `rx_stop_untimed` row of a stop never made.
        assert!(!lock(&core.rec).timing.iter().any(|row| row["what"] == "rx_stop_untimed"), "no stop row for a stop never made: {:?}", lock(&core.rec).timing);
        assert!(rx.stream.is_none());
        let chain = core.rx_chain[0].lock();
        assert_eq!(chain.device(), RxDevice::Lost);
        drop(chain);
        assert_eq!(events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count(), 1);
    }

    #[test]
    fn ur_24_a_loss_published_before_rx_recv_skips_the_device_call() {
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..Default::default() }));
        let (core, _time, events) = super::super::test_support::rig_on_description(spy.clone(), vec![link()], BTreeMap::new(), super::super::test_support::default_description(2_000));
        spy.watch(&core);
        let _guard = super::super::test_support::clock_guard(&spy.host());

        let mut config = core.description.defaults();
        config.insert(super::super::core::key("radio.rx.c0.stream"), ezsdr_kernel::spec::Value::from(0));
        let _control = super::super::control::Control::new(
            core.clone(),
            Arc::new(NoActions),
            config,
            vec![false],
            super::super::control::Start { t0: 0, rx: vec![Some((Channels::first(1), 200)); core.description.stream_count(Dir::Rx)], tx: vec![None; core.description.stream_count(Dir::Tx)] },
        );
        let segment = Segment { origin: 0, cut: None, config: Config { channels: Channels::first(1), ratio: Rational::new(200, 1).unwrap() }, by: None, bound: None };
        let (mut rx, _) = rx_with_plan(&core, &[segment]);

        let (entered, at_probe) = std::sync::mpsc::channel();
        let (resume, waiting) = std::sync::mpsc::channel();
        let waiting = std::sync::Mutex::new(waiting);
        let probe_core = core.clone();
        super::super::test_support::probe(&core, "rx_after_early_loss_check", move |_| {
            assert!(!probe_core.is_lost(), "RX paused after its early loss check");
            let _ = entered.send(());
            let _ = waiting.lock().unwrap().recv();
        });
        let (returned, turn_result) = std::sync::mpsc::channel();
        let owner = spy
            .host()
            .spawn("rx-loss-before-recv", move || {
                let turn = rx.turn();
                let _ = returned.send((rx, turn));
            })
            .unwrap();
        at_probe.recv_timeout(Wall::from_secs(10)).expect("RX passed its early loss check");

        core.device_lost(Some(0), "scripted loss after RX's early loss check");
        assert!(core.is_lost());
        assert_eq!(spy.seen("rx_recv"), 0, "RX has not called the device before resuming");
        resume.send(()).unwrap();
        let (rx, turn) = turn_result.recv_timeout(Wall::from_secs(10)).expect("RX finalized the lost chain");
        owner.join().unwrap();

        assert_eq!(turn, Turn::Idle);
        assert!(rx.stream.is_none());
        assert_eq!(spy.seen("rx_recv"), 0, "no receive call follows loss");
        let calls = spy.order();
        let lost = calls.iter().position(|call| *call == "mark_lost").expect("the device loss was published");
        assert!(!calls[lost + 1..].contains(&"rx_recv"), "no receive call follows loss: {calls:?}");
        let chain = core.rx_chain[0].lock();
        assert_eq!(chain.device(), RxDevice::Lost);
        assert_eq!(chain.segment(), None);
        drop(chain);
        assert_eq!(events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count(), 1);
    }

    #[test]
    fn ur_29_a_lost_receive_owner_configure_releases_stream_lock_before_reporting() {
        let inner = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let device: Arc<dyn Device> = Arc::new(super::super::test_support::ApplyFails::lost(inner.clone(), Dir::Rx, Some(0)));
        let (core, _time, events) = super::super::test_support::rig_on(device, vec![link()], 2_000);
        let (mut rx, _) = rx_unopened(&core, 1);
        plan(&core, &[(10_000, None, Some(1))]);

        assert!(rx.begin(), "the owner handled the lost configure: {:?}", inner.calls());
        assert!(core.is_lost());
        assert_eq!(lock(&core.streams).holder(stream_key(Dir::Rx, 0)), Holder::Free);
        assert!(!inner.calls().iter().any(|call| call.starts_with("rx_start")), "the lost owner began a segment: {:?}", inner.calls());
        assert!(
            events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0)).iter().any(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST)
        );
    }

    #[test]
    fn ur_29_a_receive_owner_open_whose_rate_read_is_lost_publishes_it_and_closes_no_streamer() {
        // UR-29, UR-13, #101: the owner's first open of the direction compares its rates; a read that finds the device gone is the loss (not a
        // refusal), published once by the owner's refusal path, with no device call between the read and the publication.
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig {
            clock: crate::ClockMode::Manual,
            faults: vec![crate::device::FakeFault::LostOnCall("rates", 0)],
            ..crate::device::FakeConfig::default()
        }));
        let (core, _time, events) = super::super::test_support::rig_on(spy.clone(), vec![link()], 2_000);
        spy.watch(&core);
        let (mut rx, _) = rx_unopened(&core, 1);
        plan(&core, &[(10_000, None, Some(1))]);

        assert!(rx.begin(), "the owner handled the lost open");
        assert!(core.is_lost());
        assert_eq!(lock(&core.streams).holder(stream_key(Dir::Rx, 0)), Holder::Free);
        let order = spy.order();
        let rates = order.iter().position(|call| *call == "rates").expect("the open's rate comparison");
        assert_eq!(&order[rates + 1..], ["mark_lost"], "{order:?}");
        let delivered = events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
        let kinds: Vec<_> = delivered.iter().map(|event| event.kind.as_str()).collect();
        assert_eq!(kinds.iter().filter(|kind| **kind == ezsdr_kernel::event::EventKind::DEVICE_LOST).count(), 1, "{kinds:?}");
        assert!(!kinds.contains(&ezsdr_radio::kinds::COMMAND_REJECTED), "a loss is no refusal: {kinds:?}");
    }

    fn samples(first_tick: i64, n: usize) -> RxRecv {
        RxRecv::Samples { first_tick, samples: vec![vec![[0, 0]; n]] }
    }

    fn received(link: &Arc<dyn ezsdr_kernel::stream::DataLink>) -> Vec<(ClockDomainId, i64, u32)> {
        std::iter::from_fn(|| link.receive().map(|(b, _)| b))
            .map(|block| {
                let t = block.header().first_sample_time;
                (t.domain(), t.ticks_in(t.domain()).unwrap(), block.header().len) // own domain: each block's clock is returned beside its ticks
            })
            .collect()
    }

    use ezsdr_kernel::id::ClockDomainId;

    fn clocks(core: &Core) -> Vec<(i64, Option<i64>)> {
        core.clocks.sample_clock_records().iter().map(|record| (record.origin.ticks_in(record.root).unwrap(), record.ended_at.map(|end| end.ticks_in(record.root).unwrap()))).collect()
    }

    /// A layout with two receive front ends, so that stream 1 exists (RM-29).
    fn layout_description() -> ezsdr_radio::channels::Description {
        use ezsdr_kernel::spec::{Ident, Scalar, Value};
        let selector = std::collections::BTreeMap::from([
            (Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("0:B:ubx:0")])),
            (Ident::parse("tx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")])),
        ]);
        let layout = ezsdr_radio::channels::from_selector(&selector).unwrap();
        ezsdr_radio::channels::Description::new(&layout, 2_000)
    }

    #[test]
    fn ur_19_a_later_receive_stream_s_overflow_names_its_node() {
        // UR-20, RM-29 (R19): stream 1's RX_OVERFLOW goes by stream 1's handle, from
        // `usrp/rx/s1`, emitted as RM-24's bytes; stream 0's stay its own (the existing test).
        let link = link();
        let (core, _device, _time, events) = super::super::test_support::rig_with_links_on(1, vec![link.clone()], layout_description());
        let handle = core.clocks.declare_sample_clock(core.stream_node(Dir::Rx, 1), core.root, Rational::new(200, 1).unwrap()).unwrap();
        lock(&core.streams).lines.insert(
            stream_key(Dir::Rx, 1),
            Line::new(ezsdr_radio::timeline::Stream {
                direction: Direction::Rx,
                origin: 0,
                config: Config { channels: Channels::first(1), ratio: Rational::new(200, 1).unwrap() },
                lead: 0,
                call: 2_000,
                allowance: 0,
            }),
        );
        let (to_rx, cmds) = std::sync::mpsc::channel();
        std::mem::forget(to_rx);
        let mut rx = Rx::new(core.clone(), 1, cmds, Some((handle, Channels::first(1), 0)), None);
        let clock = rx.stream.as_ref().unwrap().clock;
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        rx.receive(samples(clock.instant(2), 2));
        let block = link.receive().expect("the block after the overflow").0;
        assert_eq!(block.header().flags, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED);
        let got: Vec<_> =
            events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].source, ezsdr_kernel::event::EventSource::Node { node: ezsdr_kernel::id::ResourceId::parse("usrp/rx/s1").unwrap() });
        assert_eq!(got[0].time, TimePoint::new(clock.domain, 0));
        assert_eq!(got[0].payload.as_object().map(serde_json::Map::len), Some(2), "RM-11's object: {}", got[0].payload);
        assert_eq!(RxOverflowPayload::from_payload(&got[0].payload).unwrap(), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 2 });
    }

    #[test]
    fn ur_19_reports_before_one_block_keep_each_kind() {
        // A reported block gets one summary event; flags still retain every distinct report.
        for (reports, flags, cause, alignment) in [
            (Vec::new(), BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, None, false),
            (vec![RxRecv::Alignment], BlockFlags::GAP_BEFORE | BlockFlags::ALIGNMENT, None, true),
            (vec![RxRecv::Overflow { out_of_sequence: true }], BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, Some(RxOverflowCause::Sequence), false),
            (
                vec![RxRecv::Alignment, RxRecv::Overflow { out_of_sequence: true }, RxRecv::Alignment],
                BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY | BlockFlags::ALIGNMENT,
                Some(RxOverflowCause::Sequence),
                true,
            ),
            (vec![RxRecv::Overflow { out_of_sequence: false }, RxRecv::Alignment], BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED | BlockFlags::ALIGNMENT, Some(RxOverflowCause::Overrun), true),
            (
                vec![RxRecv::Overflow { out_of_sequence: false }, RxRecv::Overflow { out_of_sequence: true }],
                BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED | BlockFlags::SEQ_DISCONTINUITY,
                Some(RxOverflowCause::Overrun),
                false,
            ),
            (vec![RxRecv::Overflow { out_of_sequence: false }, RxRecv::Overflow { out_of_sequence: false }], BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(RxOverflowCause::Overrun), false),
            (
                vec![RxRecv::Overflow { out_of_sequence: true }, RxRecv::Overflow { out_of_sequence: true }],
                BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY,
                Some(RxOverflowCause::Sequence),
                false,
            ),
        ] {
            let link = link();
            let (core, _, _, events, _, routes) = super::super::test_support::rig_with_links_tapped(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 2);
            for report in reports {
                rx.receive(report);
            }
            rx.receive(RxRecv::Samples { first_tick: clock.instant(2), samples: vec![vec![[0, 0]; 2]; 2] });
            let block = link.receive().expect("the block after the reports").0;
            assert_eq!((block.header().flags, block.header().lost), (flags, Some(2)));
            assert_eq!(block.header().valid, ezsdr_kernel::stream::ChannelMask::full(2), "a whole-stream gap");
            let got: Vec<_> = events
                .drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0))
                .into_iter()
                .filter(|e| [kinds::ALIGNMENT_ERROR, kinds::RX_OVERFLOW].contains(&e.kind.as_str()))
                .collect();
            for event in &got {
                assert_eq!(event.source, ezsdr_kernel::event::EventSource::Node { node: core.rx_id.clone() });
            }
            let overflow: Vec<_> = got.iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
            assert_eq!(overflow.len(), if cause.is_some() { 1 } else { 0 }, "{got:?}");
            // UR-20: the object alone does not show the path, so the tap must have seen no control emission of it.
            assert!(routes.lock().unwrap().iter().all(|(kind, _)| kind != kinds::RX_OVERFLOW), "RX_OVERFLOW is emitted on the hot path");
            if let Some(cause) = cause {
                assert_eq!(overflow[0].time, TimePoint::new(clock.domain, 0));
                assert_eq!(overflow[0].payload.as_object().map(serde_json::Map::len), Some(2), "{}", overflow[0].payload);
                assert_eq!(RxOverflowPayload::from_payload(&overflow[0].payload).unwrap(), RxOverflowPayload { cause, lost: 2 });
            }
            let alignments: Vec<_> = got.iter().filter(|event| event.kind.as_str() == kinds::ALIGNMENT_ERROR).collect();
            assert_eq!(alignments.len(), if alignment { 1 } else { 0 }, "{got:?}");
            if alignment {
                assert_eq!(alignments[0].payload["lost"], 2);
            }
        }
    }

    #[test]
    fn ur_17_a_block_s_channels_are_planar_cf32() {
        // UR-17, SC-4: a block's bytes are the planar cf32 of its channels — channel `c`'s
        // samples at `[c · len, (c + 1) · len)`. Every sample carries its own value, so a
        // channel/index swap, a frozen index or a reversed order inside a channel moves one.
        let value = |channel: usize, index: usize| {
            let v = (10 * channel + index + 1) as i16;
            [v, -v]
        };
        let link = link();
        let (core, _, _, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 2);
        rx.receive(RxRecv::Samples { first_tick: clock.origin, samples: (0..2).map(|channel| (0..3).map(|index| value(channel, index)).collect()).collect() });
        let block = link.receive().expect("the block").0;
        let bytes = block.host_bytes().expect("a host block");
        assert_eq!((block.header().len, block.header().channels), (3, 2));
        for channel in 0..2 {
            for index in 0..3 {
                let [re, im] = value(channel, index);
                assert_eq!(ezsdr_hostmem::read_cf32(bytes, 3, channel, index), (ezsdr_hostmem::dequantize(re), ezsdr_hostmem::dequantize(im)), "channel {channel}, sample {index}");
            }
        }
    }

    /// The cf32 view of the device's codes, bit for bit (#74 S3b): `fl32(1/32767)` is written here, not taken from hostmem.
    const SCALE: f32 = f32::from_bits(0x3800_0100);

    #[test]
    fn ur_17_n74_the_cf32_view_is_dequantize_of_the_device_codes() {
        // Every code q (re = q, im = !q, which differs from q) goes through `receive` and comes out as `q * SCALE` in the published block, by its bits.
        let link = link();
        let (core, _, _, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let codes: Vec<i16> = (i16::MIN..=i16::MAX).collect();
        let mut seen: Vec<(f32, f32)> = Vec::new();
        for (piece, chunk) in codes.chunks(2_000).enumerate() {
            let samples = vec![chunk.iter().map(|&q| [q, !q]).collect::<Vec<_>>()];
            rx.receive(RxRecv::Samples { first_tick: clock.instant((piece * 2_000) as i64), samples });
            while let Some((block, _)) = link.receive() {
                let (len, bytes) = (block.header().len as usize, block.host_bytes().expect("a host block"));
                assert_eq!(block.header().first_sample_time, TimePoint::new(clock.domain, (seen.len()) as i64), "the block's first sample time");
                seen.extend((0..len).map(|i| ezsdr_hostmem::read_cf32(bytes, len, 0, i)));
            }
        }
        assert_eq!(seen.len(), codes.len(), "every sample was published");
        for (&q, &(re, im)) in codes.iter().zip(&seen) {
            assert_eq!((re.to_bits(), im.to_bits()), ((q as f32 * SCALE).to_bits(), (!q as f32 * SCALE).to_bits()), "code {q}");
        }
        // The edges, literally: -1.0000305 is reachable; the view is not clamped to [-1, 1] and not scaled by 1/32768.
        let literal = |q: i16| codes.iter().position(|&c| c == q).map(|i| seen[i].0.to_bits()).unwrap();
        assert_eq!([-32768, -32767, -1, 0, 1, 16384, 32767].map(literal), [0xBF80_0100, 0xBF80_0000, 0xB800_0100, 0x0000_0000, 0x3800_0100, 0x3F00_0100, 0x3F80_0000]);
    }

    /// Channel `channel`'s device code at sample `index`: the extremes first (rotated per channel, so a channel swap moves them), then a walk of its own per channel; the imaginary part is the bitwise
    /// complement, which differs from the real part for every code.
    fn code_at(channel: usize, index: usize) -> [i16; 2] {
        let extremes = [i16::MIN, i16::MAX, -1, 0, 1];
        let re = if index < 5 { extremes[(index + 2 * channel) % 5] } else { ((index * 7_919 + channel * 12_345) % 65_536) as u16 as i16 };
        [re, !re]
    }

    /// A block of `n` samples of `channels` channels from `code_at`.
    fn coded(first_tick: i64, channels: usize, n: usize) -> RxRecv {
        RxRecv::Samples { first_tick, samples: (0..channels).map(|channel| (0..n).map(|index| code_at(channel, index)).collect()).collect() }
    }

    #[test]
    fn ur_17_n74_s2_both_views_are_one_device_read() {
        // RM-2, UR-17: one device read of two channels gives one block per linked view, with one header but the contract: the sc16 view's bytes are the device's codes, planar, I then Q, little-endian, and the
        // cf32 view's are `code * SCALE`; both are written out here (`to_le_bytes`), not read through hostmem. n = 1 500 is above half the nominal block (`block_len / 2`) and below it, so a view built at 8 bytes per sample
        // overflows the sc16 slot and fails the Kernel's size check, a plane stride taken from `block_len` instead of `n` shows other bytes, and one built from the wrong pool or the wrong bytes shows other bytes.
        let (cf32, sc16) = (link_of(RxView::Cf32), link_of(RxView::Sc16));
        let (core, _device, _time, events) = super::super::test_support::rig_with_views(vec![cf32.clone()], vec![sc16.clone()]);
        let (mut rx, clock) = rx(&core, 2);
        let n = 1_500;
        assert!(n > core.block_len / 2 && n < core.block_len);
        rx.receive(coded(clock.origin, 2, n));
        let (wide, narrow) = (cf32.receive().expect("a cf32 block").0, sc16.receive().expect("an sc16 block").0);
        assert!(cf32.receive().is_none() && sc16.receive().is_none(), "one block per view");
        let (hw, hn) = (wide.header(), narrow.header());
        assert_eq!((hw.contract.as_str(), hn.contract.as_str()), ("ezsdr.stream.cf32", "ezsdr.stream.sc16"));
        assert_eq!((hw.len as usize, hw.channels), (n, 2));
        assert_eq!(&BlockHeader { contract: hw.contract.clone(), ..hn.clone() }, hw, "the views' headers differ in the contract alone");
        let (wide_bytes, narrow_bytes) = (wide.host_bytes().expect("a host block"), narrow.host_bytes().expect("a host block"));
        assert!(wide_bytes.len() >= 2 * n * 8 && narrow_bytes.len() >= 2 * n * 4, "each view's bytes hold its samples");
        for channel in 0..2 {
            for index in 0..n {
                let [re, im] = code_at(channel, index);
                let at = (channel * n + index) * 4;
                assert_eq!(narrow_bytes[at..at + 4], [re.to_le_bytes(), im.to_le_bytes()].concat(), "sc16 channel {channel} sample {index}");
                let at = (channel * n + index) * 8;
                assert_eq!(wide_bytes[at..at + 8], [(f32::from(re) * SCALE).to_le_bytes(), (f32::from(im) * SCALE).to_le_bytes()].concat(), "cf32 channel {channel} sample {index}");
            }
        }
        let stats = lock(&core.rec).stats.clone();
        assert_eq!((stats["rx_blocks"], stats["rx_samples"], stats["link_drops_seen"]), (1, n as i64, 0), "the stream's counts, once per block whatever the number of linked views");
        assert!(drained(&events).is_empty());
    }

    #[test]
    fn ur_17_n74_s2_each_view_is_one_block_shared_by_its_links() {
        // RM-2, UR-17, SC-22: with two links on each view, the two cf32 links hold the very same block (one construction, one `D` pass), the two sc16 links hold another, and the two differ: a build per
        // link, or a cf32 block handed to the sc16 links, breaks the pointer identity. A drop-class link that discards its copy is the link's cost, which no row claims.
        let (cf, sc) = ([link_of(RxView::Cf32), link_of(RxView::Cf32)], [link_of(RxView::Sc16), link_of(RxView::Sc16)]);
        let (core, _device, _time, _events) = super::super::test_support::rig_with_views(cf.to_vec(), sc.to_vec());
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(coded(clock.origin, 1, 2_000));
        let take = |link: &Arc<dyn ezsdr_kernel::stream::DataLink>| link.receive().expect("a block").0;
        let (a, b, c, d) = (take(&cf[0]), take(&cf[1]), take(&sc[0]), take(&sc[1]));
        assert!(Arc::ptr_eq(&a, &b), "one cf32 block for both cf32 links");
        assert!(Arc::ptr_eq(&c, &d), "one sc16 block for both sc16 links");
        assert!(!Arc::ptr_eq(&a, &c) && a.host_bytes().unwrap().as_ptr() != c.host_bytes().unwrap().as_ptr(), "the views are two blocks over two buffers");
        assert_eq!((a.header().contract.as_str(), c.header().contract.as_str()), ("ezsdr.stream.cf32", "ezsdr.stream.sc16"));
    }

    #[test]
    fn n74_s2_an_unlinked_view_uses_no_pool() {
        // RM-2, UR-17: each view has a pool of its own, filled only when that view has a link. Every block is taken and dropped before the next, so a pool reuses its one slot over the Run: only cf32 `(1, 0)`,
        // only sc16 `(0, 1)`, both `(1, 1)`; a shared pool would show 2 slots with both linked, a filled unlinked view 1 where 0 is asserted.
        for (links, links16, expected) in [(1, 0, (1, 0)), (0, 1, (0, 1)), (1, 1, (1, 1))] {
            let cf: Vec<_> = (0..links).map(|_| link_of(RxView::Cf32)).collect();
            let sc: Vec<_> = (0..links16).map(|_| link_of(RxView::Sc16)).collect();
            let (core, _device, _time, _events) = super::super::test_support::rig_with_views(cf.clone(), sc.clone());
            let (mut rx, clock) = rx(&core, 1);
            for block in 0..3 {
                rx.receive(coded(clock.instant(block * 2_000), 1, 2_000));
                for link in cf.iter().chain(&sc) {
                    assert!(link.receive().is_some(), "block {block} reached a link");
                }
            }
            assert_eq!(rx.pool_slots(), expected, "{links} cf32 and {links16} sc16 links");
        }
    }

    #[test]
    fn ur_17_n74_s2_a_gap_is_the_same_on_both_views_and_one_event() {
        // RM-2, RM-17, UR-20: an overrun report and the block that resumes after it: both views' blocks carry the same `GAP_BEFORE | RESTARTED` and `lost`, the loss makes one `RX_OVERFLOW`, and the stream counts one block.
        let (cf32, sc16) = (link_of(RxView::Cf32), link_of(RxView::Sc16));
        let (core, _device, _time, events) = super::super::test_support::rig_with_views(vec![cf32.clone()], vec![sc16.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        rx.receive(samples(clock.instant(5_000), 2_000));
        let (wide, narrow) = (delivered(&*cf32), delivered(&*sc16));
        assert_eq!(wide, [(clock.domain, 5_000, 2_000, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(5_000))]);
        assert_eq!(narrow, wide, "the sc16 view's block has the cf32 view's time, length, flags and loss");
        let got = drained(&events);
        assert_eq!(of_kind(&got, kinds::RX_OVERFLOW).len(), 1, "one loss, one event: {got:?}");
        assert_eq!(lock(&core.rec).stats["rx_blocks"], 1, "one block of the stream, not one per view");
    }

    #[test]
    fn ur_17_n74_s2_a_block_the_views_cannot_build_is_one_refusal_row() {
        // UR-17, SC-16a: a receive block that carries `LATE` is refused by the Kernel's block check; both views build one header (a view differs only in the contract), so with both linked each refuses, and
        // the stream writes ONE `rx_block_refused` row for the block, not one per view; with one view linked, one row. Nothing is published or counted, and the refusal is no discard.
        for (links, links16, name) in [(1, 0, "cf32 only"), (0, 1, "sc16 only"), (1, 1, "both views")] {
            let cf: Vec<_> = (0..links).map(|_| link_of(RxView::Cf32)).collect();
            let sc: Vec<_> = (0..links16).map(|_| link_of(RxView::Sc16)).collect();
            let (core, _device, _time, events) = super::super::test_support::rig_with_views(cf.clone(), sc.clone());
            let (mut rx, clock) = rx(&core, 1);
            rx.stream.as_mut().expect("the stream runs").carry.flags = BlockFlags::LATE;
            rx.receive(samples(clock.origin, 2_000));
            assert!(cf.iter().chain(&sc).all(|link| link.receive().is_none()), "{name}: nothing was published");
            let rows: Vec<_> = lock(&core.rec).timing.iter().filter(|row| row["what"] == "rx_block_refused").cloned().collect();
            assert_eq!(rows.len(), 1, "{name}: one row for one block: {rows:?}");
            assert!(rows[0]["error"].as_str().is_some_and(|error| error.contains("LATE")), "{name}: {rows:?}");
            let stats = lock(&core.rec).stats.clone();
            assert_eq!(
                (stats.get("rx_blocks").copied().unwrap_or(0), stats.get("rx_link_discarded_samples").copied().unwrap_or(0)),
                (0, 0),
                "{name}: a refused block is neither counted nor a discard"
            );
            assert!(drained(&events).is_empty(), "{name}");
        }
    }

    #[test]
    fn ur_17_the_missed_start_lead_is_measured_from_the_decision_s_now() {
        // UR-17: a missed start restarts at the first lattice instant at or after the instant
        // the late start is decided at plus `radio.timing.rx_start_lead_ns` — measured from
        // the decision's `now`, not from the origin the start missed.
        let link = link();
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let mut description = super::super::test_support::default_description(2_000);
        description.timing.rx_start_lead_ns = 19_000_005;
        let (core, time, events) = super::super::test_support::rig_on_description(device, vec![link], BTreeMap::new(), description);
        let (mut rx, clock) = rx(&core, 1);
        time.advance_to(core.at(core.ticks(40_000_000))).unwrap();
        rx.receive(RxRecv::LateCommand);
        let lead = core.ticks(ezsdr_radio::timeline::start_lead_ns(&core.description.timing));
        let expected = ezsdr_radio::timeline::lattice(core.ticks(40_000_000) + lead, Rational::new(clock.n as u64, 1).unwrap()).unwrap();
        assert!(expected > clock.origin + lead, "the lead was measured from the origin, not the decision");
        let row = lock(&core.rec).timing.iter().find(|row| row["what"] == "rx_restart").expect("the restart row").clone();
        assert_eq!(row["at"].as_i64(), Some(expected), "{row}");
        let late: Vec<_> = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == kinds::LATE_COMMAND).collect();
        assert_eq!(late.len(), 1, "{late:?}");
        let payload: LateCommandPayload = serde_json::from_value(late[0].payload.clone()).unwrap();
        assert_eq!(payload.applied, Some(core.at(expected)), "{payload:?}");
        assert_eq!(late[0].time, core.at(core.ticks(40_000_000)), "RM-11 (#156): no block yet, so the primary root: {late:?}");
    }

    #[test]
    fn rehearsal_b5_overflow() {
        // UR-19, UR-20, RM-17 (the B5 overflow, design note 37): a stalled reader's overrun is
        // one report, and the block the device resumes with carries what the stall lost —
        // `GAP_BEFORE` with `RESTARTED` and that count — which the continuity derivation a Sink
        // makes from the same header reads back as one `OverflowRestart` gap whose `lost` is the
        // event's. The rig's clock is the test's, so no capture write-out and no host deadline is
        // in the verdict (the bench rehearsal's `tests/fake.rs` copy is gone; the hardware's is
        // `hw_b5_overflow`).
        let link = link();
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        // The overrun, then the first block after it: the device skipped samples 0…4 999.
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        rx.receive(samples(clock.instant(5_000), 2_000));
        let block = link.receive().expect("the block that resumes after the overflow").0;
        let header = block.header().clone();
        assert_eq!(header.first_sample_time, TimePoint::new(clock.domain, 5_000));
        assert_eq!((header.len, header.flags, header.lost), (2_000, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(5_000)));
        let got: Vec<_> = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
        assert_eq!(got.len(), 1, "one event for one report: {got:?}");
        let payload = RxOverflowPayload::from_payload(&got[0].payload).unwrap();
        assert_eq!(payload, RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 5_000 });
        let mut builder = ContinuityBuilder::new(clock.domain, 1, false);
        builder.push(&header, DropCarry::default()).expect("the resumed block follows the gap it names");
        let map = builder.finish(DropCarry::default());
        assert_eq!(map.gaps.len(), 1, "{:?}", map.gaps);
        let gap = &map.gaps[0];
        assert_eq!(gap.cause, GapCause::OverflowRestart {});
        assert_eq!(gap.lost, Some(payload.lost), "the gap's lost is the overflow event's");
        assert_eq!((gap.start.ticks_in(clock.domain).unwrap(), gap.len, gap.link_dropped), (0, 5_000, 0));
        assert_eq!(map.end, TimePoint::new(clock.domain, 7_000));
        assert_eq!((map.valid[0].len(), map.valid[0][0].start, map.valid[0][0].len), (1, TimePoint::new(clock.domain, 5_000), 2_000));
    }

    #[test]
    fn rm_11_a_missed_start_after_a_published_block_is_timed_on_the_segment_s_clock() {
        // RM-11 (#156): once a block registered the segment's SampleClock, LATE_COMMAND is at now on it, floored (before: the root, ur_17_…_decision_s_now).
        let link = link();
        let (core, _, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(samples(clock.instant(0), 2));
        link.receive().expect("the first block arrived");
        time.advance_to(core.at(clock.instant(1_000) + 1)).unwrap();
        rx.receive(RxRecv::LateCommand);
        let late: Vec<_> = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == kinds::LATE_COMMAND).collect();
        assert_eq!(late.len(), 1, "{late:?}");
        assert_eq!(late[0].time, TimePoint::new(clock.domain, 1_000), "{late:?}");
    }

    #[test]
    fn ur_17_a_missed_start_without_another_report_is_not_an_overflow() {
        let link = link();
        let (core, _, _, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(RxRecv::LateCommand);
        let restart = lock(&core.rec).timing.iter().find(|row| row["what"] == "rx_restart").unwrap()["at"].as_i64().unwrap();
        let lost = ((restart - clock.origin) / clock.n) as u64;
        rx.receive(samples(restart, 2));
        let block = link.receive().expect("the restarted samples arrived").0;
        assert!(lost > 0);
        assert_eq!(block.header().flags, BlockFlags::GAP_BEFORE);
        assert_eq!(block.header().lost, Some(lost));
        let events = events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(events.iter().filter(|event| event.kind.as_str() == kinds::LATE_COMMAND).count(), 1);
        assert_eq!(events.iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).count(), 0);
    }

    #[test]
    fn ur_17_a_missed_start_and_overrun_share_the_block_summary() {
        let link = link();
        let (core, _, _, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(RxRecv::LateCommand);
        let restart = lock(&core.rec).timing.iter().find(|row| row["what"] == "rx_restart").unwrap()["at"].as_i64().unwrap();
        let missed = ((restart - clock.origin) / clock.n) as u64;
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        let gap = core.ticks(ezsdr_radio::x3xx::timing().overflow_restart_gap_ns);
        let first = restart + gap;
        rx.receive(samples(first, 2));

        let block = link.receive().expect("the samples after both gaps arrived").0;
        assert_eq!(block.header().flags, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED);
        assert_eq!(block.header().lost, Some(missed + (gap / clock.n) as u64));
        let events = events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(events.iter().filter(|event| event.kind.as_str() == kinds::LATE_COMMAND).count(), 1);
        let overflows: Vec<_> = events.iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
        assert_eq!(overflows.len(), 1, "{events:?}");
        assert_eq!(overflows[0].time, TimePoint::new(clock.domain, 0));
        assert_eq!(RxOverflowPayload::from_payload(&overflows[0].payload).unwrap(), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: block.header().lost.unwrap() });
    }

    #[test]
    fn ur_18_a_report_on_a_gapless_block_is_consumed_without_an_event() {
        let link = link();
        let (core, _, _, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        rx.receive(samples(clock.instant(0), 2));
        let no_gap = link.receive().expect("the gapless block arrived").0;
        assert_eq!((no_gap.header().flags, no_gap.header().lost), (BlockFlags::NONE, None));
        rx.receive(samples(clock.instant(4), 2));
        let jump = link.receive().expect("the later unreported jump arrived").0;
        assert_eq!((jump.header().flags, jump.header().lost), (BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, Some(2)));
        assert_eq!(events.drain(ezsdr_kernel::time::TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0)).iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).count(), 0);
    }

    // ------------------------------------------------------------ RM-38: a `Full` is a discard

    #[test]
    fn ur_17_a_full_block_link_discards_and_the_next_block_carries_the_gap() {
        // UR-17, RM-38 (U1): a `Block` link answering `Full` is a discard, not an overrun: the
        // block is not counted, the first sample no accepted block carries stays, the next block
        // a link accepts carries `GAP_BEFORE` with its whole jump, and the segment owes one
        // `ezsdr.LINK_BACKPRESSURE` at its first discarded block. Two stretches in one segment
        // make one event.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(2000, 6000), (8000, 10000)]));
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let mut accepted = Vec::new();
        let mut expected = 0;
        for (k, full) in [(0, false), (2000, true), (4000, true), (6000, false), (8000, true), (10000, false)] {
            rx.receive(samples(clock.instant(k), 2000));
            let stream = rx.stream.as_ref().expect("the stream runs");
            assert!(stream.read >= stream.expected, "the first sample no accepted block carries never moves past the device's read");
            if full {
                assert_eq!(stream.read, k + 2000, "the discarded block moves the device's read to its end");
                assert_eq!(stream.expected, expected, "a discard leaves the first sample no accepted block carries");
                assert!(stream.carry.flags.is_empty() && stream.carry.loss.is_none() && stream.carry.alignment.is_none(), "a discard with no report carries nothing");
                assert!(delivered(&*link).is_empty(), "a discarded block reaches no consumer");
            } else {
                assert_eq!((stream.read, stream.expected), (k + 2000, k + 2000), "an accepted block carries everything up to its end");
                assert!(stream.carry.flags.is_empty() && stream.carry.loss.is_none() && stream.carry.alignment.is_none(), "an accepted block takes the carry");
                accepted.extend(delivered(&*link));
                expected = k + 2000;
            }
        }
        assert_eq!(
            accepted,
            [(clock.domain, 0, 2000, BlockFlags::NONE, None), (clock.domain, 6000, 2000, BlockFlags::GAP_BEFORE, Some(4000)), (clock.domain, 10000, 2000, BlockFlags::GAP_BEFORE, Some(2000)),]
        );
        assert_eq!(link.refused(), [(2000, 2000), (4000, 2000), (8000, 2000)], "the discarded blocks, in order");
        let got = drained(&events);
        assert!(of_kind(&got, kinds::RX_OVERFLOW).is_empty(), "a discard is no report: {got:?}");
        assert!(of_kind(&got, kinds::ALIGNMENT_ERROR).is_empty(), "{got:?}");
        let raised = of_kind(&got, ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE);
        assert_eq!(raised.len(), 1, "one event per segment, not per stretch: {got:?}");
        assert_eq!(raised[0].source, ezsdr_kernel::event::EventSource::Node { node: core.rx_id.clone() });
        assert_eq!(raised[0].time, TimePoint::new(clock.domain, 2000), "the first discarded block's first sample");
        assert_eq!(raised[0].severity, Severity::Warning);
        assert_eq!(raised[0].payload, json!({}), "RM-38's payload is empty; the node names the stream");
        let stats = lock(&core.rec).stats.clone();
        assert_eq!((stats["rx_blocks"], stats["rx_samples"]), (3, 6000), "accepted blocks only");
        assert_eq!(stats["rx_link_discarded_samples"], 6000, "2 000 + 2 000 + 2 000");
        assert_eq!(stats["link_drops_seen"], 0, "a `Full` has its own count");
        assert_eq!(stats["rx_overflows"], 0);
    }

    #[test]
    fn ur_17_a_segment_change_on_one_receive_owner_raises_a_second_event() {
        // UR-17, RM-38 (U2): the once-per-segment memory belongs to the segment, not to the
        // owner: the same owner's second segment owes its own event at its own first discarded
        // block, in its own SampleClock, and starts with nothing carried into it.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(0, 1000), (2000, 3000)]));
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, _) = rx_unopened(&core, 1);
        let cut = 4000;
        let origin2 = cut * 200;
        // Each segment is begun by a command, whose configuration the owner configures before its start.
        plan(&core, &[(0, Some(cut), Some(1)), (origin2, None, Some(2))]);
        assert!(rx.begin(), "the first segment begins");
        assert!(rx.stream.is_some(), "the first segment's stream: {:?}", lock(&core.rec).rejected);
        let clock1 = rx.stream.as_ref().expect("the first segment").clock;
        rx.receive(samples(clock1.instant(0), 1000)); // discarded
        assert_eq!(floor_of(&core, 0), Some(0));
        rx.receive(samples(clock1.instant(1000), 1000)); // accepted
        rx.receive(samples(clock1.instant(2000), 1000)); // discarded
        rx.receive(samples(clock1.instant(3000), 1000)); // accepted, up to the cut
        assert!(rx.stream.is_none(), "the cut ends the first segment");
        assert_eq!(clocks(&core), [(0, Some(clock1.instant(cut)))]);
        assert_eq!(
            delivered(&*link),
            [(clock1.domain, 1000, 1000, BlockFlags::GAP_BEFORE, Some(1000)), (clock1.domain, 3000, 1000, BlockFlags::GAP_BEFORE, Some(1000))],
            "the first segment's accepted blocks"
        );

        assert!(rx.begin(), "the same owner begins the second segment");
        let (clock2, read, expected, carry, discards) = {
            let stream = rx.stream.as_ref().expect("the second segment");
            (stream.clock, stream.read, stream.expected, (&stream.carry.flags, stream.carry.loss, stream.carry.alignment), stream.discards)
        };
        assert_ne!(clock2.domain, clock1.domain, "each segment has its own SampleClock");
        assert_eq!(clock2.origin, origin2);
        assert_eq!((read, expected), (0, 0), "the second segment has read and carried nothing");
        assert!(carry.0.is_empty() && carry.1.is_none() && carry.2.is_none(), "nothing is carried into a new segment: {carry:?}");
        assert_eq!(discards, ezsdr_radio::rx_link::Discards::default(), "the event is owed again");

        rx.receive(samples(clock2.instant(0), 1000)); // discarded again
        rx.receive(samples(clock2.instant(1000), 1000)); // accepted
        assert_eq!(delivered(&*link), [(clock2.domain, 1000, 1000, BlockFlags::GAP_BEFORE, Some(1000))], "the second segment's only accepted block");
        let got = drained(&events);
        let raised = of_kind(&got, ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE);
        assert_eq!(raised.len(), 2, "one per segment: {got:?}");
        assert_eq!(raised[0].time, TimePoint::new(clock1.domain, 0));
        assert_eq!(raised[1].time, TimePoint::new(clock2.domain, 0), "the second segment's own first sample");
        assert_ne!(raised[0].time.domain(), raised[1].time.domain(), "each in its segment's clock");
        assert!(raised.iter().all(|event| event.source == ezsdr_kernel::event::EventSource::Node { node: core.rx_id.clone() }));
        let stats = lock(&core.rec).stats.clone();
        assert_eq!((stats["rx_blocks"], stats["rx_samples"]), (3, 3000), "the accepted blocks of both segments");
        assert_eq!(stats["rx_link_discarded_samples"], 3000, "the discards of both segments add");
        assert_eq!(stats["rx_overflows"], 0);
    }

    #[test]
    fn ur_17_a_refusal_on_rx1_names_its_own_stream_node() {
        // UR-17, RM-38 (U12), RM-29: the event comes from the stream that discarded, its own
        // node, and no event of stream 0 exists; the other stream's blocks stay gapless.
        let link0 = Arc::new(ScriptedLink::new(BackPressure::DropOldest, &[]));
        let link1 = Arc::new(ScriptedLink::new(BackPressure::Block, &[(0, 1000)]));
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..Default::default() }));
        let (core, _time, events) = super::super::test_support::rig_on_description_links(device, vec![vec![link0.clone()], vec![link1.clone()]], BTreeMap::new(), layout_description());
        let (mut rx0, clock0) = rx(&core, 1);
        let (mut rx1, clock1) = rx_stream(&core, 1, Channels::first(0).with(1));

        rx0.receive(samples(clock0.instant(0), 2000));
        rx0.receive(samples(clock0.instant(2000), 2000));
        rx1.receive(samples(clock1.instant(0), 1000)); // discarded
        rx1.receive(samples(clock1.instant(1000), 1000)); // accepted

        assert_eq!(delivered(&*link0), [(clock0.domain, 0, 2000, BlockFlags::NONE, None), (clock0.domain, 2000, 2000, BlockFlags::NONE, None)], "the other stream's blocks stay gapless");
        assert_eq!(delivered(&*link1), [(clock1.domain, 1000, 1000, BlockFlags::GAP_BEFORE, Some(1000))]);
        let got = drained(&events);
        let raised = of_kind(&got, ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE);
        assert_eq!(raised.len(), 1, "one stream discarded: {got:?}");
        assert_eq!(raised[0].source, ezsdr_kernel::event::EventSource::Node { node: core.stream_node(Dir::Rx, 1) }, "the event names the stream that discarded");
        assert_eq!(raised[0].time, TimePoint::new(clock1.domain, 0));
        let stream0: Vec<_> = got.iter().filter(|event| event.source == ezsdr_kernel::event::EventSource::Node { node: core.rx_id.clone() }).collect();
        assert!(stream0.is_empty(), "no event of stream 0: {stream0:?}");
        let stats = lock(&core.rec).stats.clone();
        assert_eq!(stats["rx_link_discarded_samples"], 1000, "stream 1's one discarded block");
        assert_eq!((stats["rx_blocks"], stats["rx_samples"]), (3, 5000), "stream 0's two blocks and stream 1's one");
    }

    #[test]
    fn ur_18_a_stop_inside_a_stretch_makes_no_event_and_counts_to_the_cut() {
        // UR-17, UR-18, RM-38 (U3a): a `Stop` inside a stretch ends the stream at its cut with
        // no tail (a discard is no report), and each discarded block counts its length up to the
        // cut; the receive length reads the discarded blocks too.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(2000, 10000)]));
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut owner, clock) = rx(&core, 1);
        plan(&core, &[(0, Some(9000), None)]);
        owner.poll();
        owner.receive(samples(clock.instant(0), 2000));
        for k in [2000, 4000, 6000, 8000] {
            owner.receive(samples(clock.instant(k), 2000));
        }
        assert!(owner.stream.is_none(), "the block that reaches the cut ends the stream");
        assert_eq!(clocks(&core), [(0, Some(clock.instant(9000)))], "the stream ends at the plan's cut");
        let stats = lock(&core.rec).stats.clone();
        assert_eq!(stats["rx_link_discarded_samples"], 7000, "2 000 + 2 000 + 2 000 and the last block's 1 000 up to the cut");
        assert_eq!((stats["rx_blocks"], stats["rx_samples"]), (1, 2000));
        assert_eq!(stats["rx_overflows"], 0);
        let got = drained(&events);
        assert!(of_kind(&got, kinds::RX_OVERFLOW).is_empty(), "a stop inside a stretch makes no tail: {got:?}");
        assert_eq!(of_kind(&got, ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).len(), 1);

        // The receive length counts from what the device returned, not from the floor.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(2000, 4000)]));
        let (core, _device, _time, _events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut next_rx, clock) = rx(&core, 1);
        plan(&core, &[(0, Some(5000), None)]);
        next_rx.poll();
        next_rx.receive(samples(clock.instant(0), 2000));
        next_rx.receive(samples(clock.instant(2000), 2000));
        let stream = next_rx.stream.as_ref().expect("the stream runs to its cut");
        assert_eq!(stream.read, 4000);
        assert_eq!(next_rx.recv_len(), 1000, "the next call asks only for the samples up to the cut");
    }

    #[test]
    fn ur_24_an_abort_in_a_stretch_cuts_at_its_first_undelivered_sample() {
        // UR-17, RM-16, RM-38 (U3b): the floor a booking reads is the first sample no accepted
        // block carries, which a discarded block's optimistic write leaves where it was; the
        // abort's plan cut, applied stop and clock end are all that sample.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(2000, 6000)]));
        let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(samples(clock.instant(0), 2000));
        rx.receive(samples(clock.instant(2000), 2000));
        rx.receive(samples(clock.instant(4000), 2000));
        assert_eq!(floor_of(&core, 0), Some(2000), "the discarded blocks' floor writes went back");
        assert_eq!(rx.stream.as_ref().expect("the stream runs").read, 6000, "the device read every sample of the stretch");
        time.advance_to(core.at(clock.instant(2000))).unwrap();
        stop_now(&core, StopMode::Abort);
        assert_eq!(lock(&core.streams).planned(stream_key(Dir::Rx, 0))[0].segment.cut, Some(2000), "the plan cuts at the floor the booking took");
        rx.command(RxCmd::Shutdown(StopMode::Abort));
        assert!(rx.stream.is_none(), "the abort ends the stream at the first sample no accepted block carries");
        assert_eq!(clocks(&core), [(0, Some(clock.instant(2000)))], "the clock ends there too");
        let applied = lock(&core.rec).applied.clone();
        let stops: Vec<_> = applied.iter().filter(|row| row["key"] == "rx_stop").collect();
        assert_eq!(stops.len(), 1, "{applied:?}");
        assert_eq!(stops[0]["at"]["ticks"].as_i64(), Some(clock.instant(2000)), "the applied stop is the same sample: {applied:?}");
        assert_eq!(lock(&core.rec).stats["rx_link_discarded_samples"], 4000, "the discards are not retracted");
        assert!(of_kind(&drained(&events), kinds::RX_OVERFLOW).is_empty(), "no report, no tail");
    }

    #[test]
    fn ur_24_an_abort_booked_while_a_block_is_discarded_ends_the_stream_at_that_block_s_end() {
        // UR-17, SC-20a (U3c), #126: an end booked while a block was being published and
        // discarded took that block's end as its floor, and the floor stands: the plan's cut,
        // the applied stop and the clock's end are that sample.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(2000, 4000)]));
        let (core, device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let (hook_core, hook_clock) = (core.clone(), clock);
        link.hook(move |block| {
            if block.header().first_sample_time.ticks_in(hook_clock.domain).ok() == Some(2000) {
                stop_now(&hook_core, StopMode::Abort);
            }
        });
        rx.receive(samples(clock.instant(0), 2000));
        rx.receive(samples(clock.instant(2000), 2000));
        assert_eq!(floor_of(&core, 0), Some(4000), "the end booked inside the publish keeps the block's end");
        assert_eq!(lock(&core.streams).planned(stream_key(Dir::Rx, 0))[0].segment.cut, Some(4000), "and the plan cuts there");
        rx.command(RxCmd::Shutdown(StopMode::Abort));
        assert!(rx.stream.is_none());
        assert_eq!(clocks(&core), [(0, Some(clock.instant(4000)))], "the clock ends where the plan cuts");
        let applied = lock(&core.rec).applied.clone();
        let stops: Vec<_> = applied.iter().filter(|row| row["key"] == "rx_stop").collect();
        assert_eq!(stops.len(), 1, "one end, no second: {applied:?}");
        assert_eq!(stops[0]["at"]["ticks"].as_i64(), Some(clock.instant(4000)), "{applied:?}");
        assert_eq!(device.calls().iter().filter(|call| call.starts_with("rx_stop ")).count(), 1, "the device is stopped once");
        assert_eq!(lock(&core.rec).stats["rx_link_discarded_samples"], 2000);
        assert!(of_kind(&drained(&events), kinds::RX_OVERFLOW).is_empty());
    }

    #[test]
    fn ur_24_another_stream_s_booking_in_the_publish_window_does_not_pin_the_floor() {
        // UR-17, SC-20a (U3d), #126: the floor goes back wherever no end of its own stream took
        // it; an end booked on another stream is that stream's floor, not this one's.
        let link0 = Arc::new(ScriptedLink::new(BackPressure::Block, &[(2000, 4000)]));
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..Default::default() }));
        let (core, _time, _events) = super::super::test_support::rig_on_description_links(device, vec![vec![link0.clone()], Vec::new()], BTreeMap::new(), layout_description());
        let (mut rx0, clock0) = rx(&core, 1);
        let (mut rx1, clock1) = rx_stream(&core, 1, Channels::first(0).with(1));
        rx1.receive(samples(clock1.instant(0), 2000));
        assert_eq!(floor_of(&core, 1), Some(2000));
        let (hook_core, hook_clock) = (core.clone(), clock0);
        link0.hook(move |block| {
            if block.header().first_sample_time.ticks_in(hook_clock.domain).ok() == Some(2000) {
                let key = stream_key(Dir::Rx, 1);
                let at = hook_core.now();
                let mut streams = lock(&hook_core.streams);
                assert!(streams.book(&hook_core, key, Item { e: at, seq: 9, ready: at, delivered: None, refused: false, kind: Kind::End { abort: true } }, None));
            }
        });
        rx0.receive(samples(clock0.instant(0), 2000));
        rx0.receive(samples(clock0.instant(2000), 2000)); // discarded, while rx1's end is booked
        assert_eq!(floor_of(&core, 0), Some(2000), "rx0's floor goes back: no end of rx0 was booked");
        assert_eq!(floor_of(&core, 1), Some(2000));
        let line1 = lock(&core.streams).line(stream_key(Dir::Rx, 1)).cloned().expect("rx1's line");
        let end = line1.items.iter().find(|item| matches!(item.kind, Kind::End { .. })).expect("rx1's end");
        assert_eq!(end.delivered, Some(2000), "the booking took rx1's floor");
        assert_eq!(lock(&core.streams).planned(stream_key(Dir::Rx, 1))[0].segment.cut, Some(2000));
        rx0.receive(samples(clock0.instant(4000), 2000)); // accepted: the whole stretch is one jump
        assert_eq!(delivered(&*link0), [(clock0.domain, 0, 2000, BlockFlags::NONE, None), (clock0.domain, 4000, 2000, BlockFlags::GAP_BEFORE, Some(2000))]);
    }

    #[test]
    fn ur_24_a_pinned_floor_stands_when_a_later_block_is_discarded() {
        // UR-17, SC-20a (U3d), #126: a floor an end took is never rolled back by a later block
        // a link discards, nor moved on by it; the samples read after it are discards.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(1000, 4000)]));
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let (hook_core, hook_clock) = (core.clone(), clock);
        // The loss's end is booked at 4 ms while the block [1 000, 2 000) is being published:
        // its floor is that block's end, its cut the loss's sample.
        link.hook(move |block| {
            if block.header().first_sample_time.ticks_in(hook_clock.domain).ok() == Some(1000) {
                let key = stream_key(Dir::Rx, 0);
                let at = hook_clock.instant(4000);
                let mut streams = lock(&hook_core.streams);
                assert!(streams.book(&hook_core, key, Item { e: at, seq: 9, ready: at, delivered: None, refused: false, kind: Kind::End { abort: false } }, None));
            }
        });
        rx.receive(samples(clock.instant(0), 1000));
        rx.receive(samples(clock.instant(1000), 1000));
        assert_eq!(floor_of(&core, 0), Some(2000), "the end booked while the block was published keeps its end");
        rx.receive(samples(clock.instant(2000), 1000));
        assert_eq!(floor_of(&core, 0), Some(2000), "a floor once pinned stands");
        assert_eq!(rx.stream.as_ref().expect("the stream runs").read, 3000);
        rx.receive(samples(clock.instant(3000), 1000)); // clipped at the plan's cut
        assert!(rx.stream.is_none(), "the stream ends at the plan's cut");
        assert_eq!(clocks(&core), [(0, Some(clock.instant(4000)))], "the stream ends at the plan's cut, not the pinned floor");
        let applied = lock(&core.rec).applied.clone();
        let stops: Vec<_> = applied.iter().filter(|row| row["key"] == "rx_stop").collect();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0]["at"]["ticks"].as_i64(), Some(clock.instant(4000)), "{applied:?}");
        assert_eq!(lock(&core.rec).stats["rx_link_discarded_samples"], 3000, "every discarded block counts");
        assert!(of_kind(&drained(&events), kinds::RX_OVERFLOW).is_empty());
    }

    #[test]
    fn ur_18_a_report_read_with_a_discarded_block_reaches_the_next_accepted_block() {
        // UR-18, UR-19, RM-17, RM-38 (U4a…U4e): a report is qualified against the read of the
        // block that read it; a discarded block carries its flags and its device loss to the
        // block a link accepts next, whose events come after its own publish. The event states
        // the device's loss only; the accepted block's `lost` is the whole jump.
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Report {
            Overrun,
            Sequence,
            Alignment,
            MissedStart,
            OverrunAndAlignment,
        }
        for (report, flags, device_loss, alignment) in [
            (Report::Overrun, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(RxOverflowCause::Overrun), false),
            (Report::Sequence, BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, Some(RxOverflowCause::Sequence), false),
            (Report::Alignment, BlockFlags::GAP_BEFORE | BlockFlags::ALIGNMENT, None, true),
            (Report::MissedStart, BlockFlags::GAP_BEFORE, None, false),
            (Report::OverrunAndAlignment, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED | BlockFlags::ALIGNMENT, Some(RxOverflowCause::Overrun), true),
        ] {
            let case = format!("{report:?}");
            let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(5000, 6000)]));
            let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            rx.receive(samples(clock.instant(0), 1000));
            match report {
                Report::Overrun => rx.receive(RxRecv::Overflow { out_of_sequence: false }),
                Report::Sequence => rx.receive(RxRecv::Overflow { out_of_sequence: true }),
                Report::Alignment => rx.receive(RxRecv::Alignment),
                Report::MissedStart => rx.receive(RxRecv::LateCommand),
                Report::OverrunAndAlignment => {
                    rx.receive(RxRecv::Overflow { out_of_sequence: false });
                    rx.receive(RxRecv::Alignment);
                }
            }
            rx.receive(samples(clock.instant(5000), 1000)); // the device jumped 4 000; the block is discarded
            {
                let stream = rx.stream.as_ref().expect("the stream runs");
                assert!(stream.pending.is_empty(), "{case}: the block read the reports at its own read");
                assert_eq!(stream.carry.flags, flags, "{case}");
                assert_eq!(stream.carry.loss.map(|report| (report.first, report.lost, report.cause)), device_loss.map(|cause| (1000, 4000, cause)), "{case}");
                assert_eq!(stream.carry.alignment, alignment.then_some((1000, 4000)), "{case}");
                assert_eq!((stream.read, stream.expected), (6000, 1000), "{case}");
            }
            let early = drained(&events);
            assert!(of_kind(&early, kinds::RX_OVERFLOW).is_empty() && of_kind(&early, kinds::ALIGNMENT_ERROR).is_empty(), "{case}: a discard makes no report event: {early:?}");
            assert_eq!(of_kind(&early, ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).len(), 1, "{case}: the discard's own event: {early:?}");

            rx.receive(samples(clock.instant(6000), 1000));
            assert_eq!(delivered(&*link), [(clock.domain, 0, 1000, BlockFlags::NONE, None), (clock.domain, 6000, 1000, flags, Some(5000))], "{case}: the block carries the flags and the whole jump");
            let got = drained(&events);
            let overflows = of_kind(&got, kinds::RX_OVERFLOW);
            assert_eq!(overflows.len(), usize::from(device_loss.is_some()), "{case}: {got:?}");
            if let Some(cause) = device_loss {
                assert_eq!(RxOverflowPayload::from_payload(&overflows[0].payload).unwrap(), RxOverflowPayload { cause, lost: 4000 }, "{case}: the device's loss, not the jump");
                assert_eq!(overflows[0].time, TimePoint::new(clock.domain, 1000), "{case}: the first lost sample");
            }
            let alignments = of_kind(&got, kinds::ALIGNMENT_ERROR);
            assert_eq!(alignments.len(), usize::from(alignment), "{case}: {got:?}");
            if alignment {
                assert_eq!(alignments[0].payload["lost"], 4000, "{case}");
                assert_eq!(alignments[0].time, TimePoint::new(clock.domain, 1000), "{case}");
            }
            let stats = lock(&core.rec).stats.clone();
            assert_eq!(stats["rx_link_discarded_samples"], 1000, "{case}");
            assert_eq!(stats["rx_overflows"], i64::from(matches!(report, Report::Overrun | Report::Sequence | Report::OverrunAndAlignment)), "{case}");
        }
    }

    #[test]
    fn ur_18_a_report_spent_on_a_gapless_discarded_block_makes_no_event() {
        // UR-18, UR-19, RM-38 (U4s): a report is spent at its own read, so a discarded block
        // with no device jump consumes it and carries no flag and no loss: the next accepted
        // block is `GAP_BEFORE` alone and the end stops once.
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum When {
            Before,
            After,
        }
        for (reports, when, alignment) in [
            (vec![RxRecv::Overflow { out_of_sequence: false }], When::Before, false),
            (vec![RxRecv::Overflow { out_of_sequence: false }, RxRecv::Alignment], When::Before, true),
            (vec![RxRecv::Overflow { out_of_sequence: false }], When::After, false),
        ] {
            let case = format!("{when:?}, alignment {alignment}");
            let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(1000, 2000)]));
            let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            rx.receive(samples(clock.instant(0), 1000));
            if when == When::Before {
                for report in &reports {
                    rx.receive(report.clone());
                }
            }
            rx.receive(samples(clock.instant(1000), 1000)); // discarded, gapless: the reports are spent here
            if when == When::After {
                for report in &reports {
                    rx.receive(report.clone());
                }
            }
            {
                let stream = rx.stream.as_ref().expect("the stream runs");
                assert_eq!((stream.read, stream.expected), (2000, 1000), "{case}");
                assert_eq!(stream.carry.flags, BlockFlags::NONE, "{case}: a gapless discard carries no flag");
                assert!(stream.carry.loss.is_none(), "{case}");
                if when == When::Before {
                    assert!(stream.pending.is_empty(), "{case}: the discard's own read spent the report");
                    assert_eq!(stream.carry.alignment, alignment.then_some((1000, 0)), "{case}");
                }
            }
            rx.receive(samples(clock.instant(2000), 1000));
            {
                let stream = rx.stream.as_ref().expect("the stream runs");
                assert!(stream.pending.is_empty(), "{case}: the gapless block spent the report");
                assert!(stream.carry.flags.is_empty() && stream.carry.loss.is_none() && stream.carry.alignment.is_none(), "{case}: nothing is carried on");
            }
            assert_eq!(
                delivered(&*link),
                [(clock.domain, 0, 1000, BlockFlags::NONE, None), (clock.domain, 2000, 1000, BlockFlags::GAP_BEFORE, Some(1000))],
                "{case}: the accepted block is `GAP_BEFORE` alone"
            );
            let got = drained(&events);
            assert!(of_kind(&got, kinds::RX_OVERFLOW).is_empty(), "{case}: no event for a spent report: {got:?}");
            assert!(!got.iter().any(|event| event.kind.as_str() == kinds::RX_OVERFLOW), "{case}");
            assert_eq!(of_kind(&got, ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).len(), 1, "{case}");
            let alignments = of_kind(&got, kinds::ALIGNMENT_ERROR);
            assert_eq!(alignments.len(), usize::from(alignment), "{case}: {got:?}");
            if alignment {
                assert_eq!(alignments[0].payload["lost"], 0, "{case}: the gapless value, not the discard's 1 000");
            }
            // The end: the report was spent, so the overrun does not stop a second time.
            book(&core, core.ticks(6_000_000), 1, Kind::Stop);
            rx.poll();
            end_quietly(&mut rx, &core, &time);
            assert!(rx.stream.is_none(), "{case}");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(6000)))], "{case}");
            let timing = lock(&core.rec).timing.clone();
            assert_eq!(timing.iter().filter(|row| row["what"] == "rx_stop_overrun_clear").count(), 0, "{case}: an answered overrun needs no second stop");
            let applied = lock(&core.rec).applied.clone();
            assert_eq!(applied.iter().filter(|row| row["key"] == "rx_stop").count(), 1, "{case}: {applied:?}");
            assert!(of_kind(&drained(&events), kinds::RX_OVERFLOW).is_empty(), "{case}: the end makes no tail");
        }
    }

    #[test]
    fn ur_18_an_unannounced_jump_in_a_stretch_is_a_sequence_discontinuity() {
        // UR-18, RM-38 (U5): a device jump no report announced is a sequence discontinuity,
        // carried with the discard's flags; the same block boundaries with no jump are
        // `GAP_BEFORE` alone.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(1000, 2000), (3000, 4000)]));
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut owner, clock) = rx(&core, 1);
        for k in [0, 1000, 3000, 4000] {
            owner.receive(samples(clock.instant(k), 1000));
            let stream = owner.stream.as_ref().expect("the stream runs");
            assert!(stream.read >= stream.expected, "read never falls behind the first sample no accepted block carries");
        }
        assert_eq!(
            delivered(&*link),
            [(clock.domain, 0, 1000, BlockFlags::NONE, None), (clock.domain, 4000, 1000, BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, Some(3000)),],
            "one jump of 3 000, no report"
        );
        assert!(of_kind(&drained(&events), kinds::RX_OVERFLOW).is_empty(), "no report, no event");

        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(1000, 2000)]));
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut next_rx, clock) = rx(&core, 1);
        for k in [0, 1000, 2000] {
            next_rx.receive(samples(clock.instant(k), 1000));
        }
        assert_eq!(
            delivered(&*link),
            [(clock.domain, 0, 1000, BlockFlags::NONE, None), (clock.domain, 2000, 1000, BlockFlags::GAP_BEFORE, Some(1000))],
            "the contrast: no jump, no sequence discontinuity"
        );
        assert!(of_kind(&drained(&events), kinds::RX_OVERFLOW).is_empty());
    }

    #[test]
    fn ur_18_a_later_report_does_not_take_an_earlier_gap() {
        // UR-18, RM-38 (U5b, Sol's sequence): every block is judged against the end of the last
        // block the device returned, so a report arriving after an unannounced jump is spent on
        // the gapless read after it: no `RESTARTED`, no `RX_OVERFLOW`, and the jump keeps its
        // `SEQ_DISCONTINUITY`.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(3000, 4000)]));
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(samples(clock.instant(0), 1000));
        rx.receive(samples(clock.instant(3000), 1000)); // an unannounced jump of 2 000, discarded
        assert_eq!(rx.stream.as_ref().expect("the stream runs").carry.flags, BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY);
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        rx.receive(samples(clock.instant(4000), 1000)); // contiguous with the last read: its own read is gapless
        assert_eq!(
            delivered(&*link),
            [(clock.domain, 0, 1000, BlockFlags::NONE, None), (clock.domain, 4000, 1000, BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, Some(3000)),],
            "the report took no earlier gap"
        );
        assert!(of_kind(&drained(&events), kinds::RX_OVERFLOW).is_empty(), "the report is spent, not credited with the jump");
        assert_eq!(lock(&core.rec).stats["rx_overflows"], 1, "the device reported once");
    }

    #[test]
    fn ur_17_an_overlap_inside_a_stretch_is_trimmed_against_the_read_end() {
        // UR-17, RM-38 (U6): a block wholly behind what the device returned is trimmed against
        // `read`, not against the first sample no accepted block carries, so a repeat inside a
        // stretch is one discard and not two, and leaves no floor behind.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(1000, 2000)]));
        let (core, _device, _time, _events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(samples(clock.instant(1000), 1000));
        assert_eq!(rx.stream.as_ref().expect("the stream runs").read, 2000);
        assert_eq!(floor_of(&core, 0), Some(0), "the discarded block leaves no floor");
        rx.receive(samples(clock.instant(1000), 1000)); // the repeat shape: wholly behind `read`
        let stats = lock(&core.rec).stats.clone();
        assert_eq!(stats["rx_overlapping"], 1);
        assert_eq!(stats["rx_link_discarded_samples"], 1000, "the copy is no second discard");
        assert_eq!(floor_of(&core, 0), Some(0), "a dropped copy writes no floor");
        assert_eq!(rx.stream.as_ref().expect("the stream runs").read, 2000, "and moves no read");
        assert_eq!(link.refused(), [(1000, 1000)], "the copy reached no link");
        assert!(delivered(&*link).is_empty());
    }

    #[test]
    fn ur_26_a_carried_overrun_makes_no_second_stop() {
        // UR-26, UR-17, RM-38 (U7, Q8): a block that was discarded took its report into the
        // carry, so no overrun report is unanswered and the end stops once; a report no block
        // carried still stops twice.
        for carried in [true, false] {
            let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(3000, 4000)]));
            let Second { mut rx, spy, core, time, events, clock, _guard } = second_stop_rig_with(vec![link.clone()]);
            rx.receive(RxRecv::Overflow { out_of_sequence: false });
            if carried {
                rx.receive(samples(clock.instant(3000), 1000)); // discarded, with a device jump: the report goes into the carry
                let stream = rx.stream.as_ref().expect("the stream runs");
                assert!(stream.pending.is_empty(), "the discarded block took the report");
                assert_eq!(stream.carry.loss.map(|report| report.lost), Some(2000));
            } else {
                assert!(rx.stream.as_ref().expect("the stream runs").pending == [Pending::Overrun], "the report is unanswered");
            }
            book(&core, core.ticks(6_000_000), 1, Kind::Stop);
            rx.poll();
            end_quietly(&mut rx, &core, &time);
            assert!(rx.stream.is_none(), "carried {carried}");
            assert_eq!(spy.seen("rx_stop"), if carried { 1 } else { 2 }, "a carried overrun is no unanswered report: carried {carried}");
            let timing = lock(&core.rec).timing.clone();
            assert_eq!(timing.iter().filter(|row| row["what"] == "rx_stop_overrun_clear").count(), if carried { 0 } else { 1 }, "carried {carried}");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(6000)))], "carried {carried}");
            let got = drained(&events);
            let tails = of_kind(&got, kinds::RX_OVERFLOW);
            assert_eq!(tails.len(), 1, "carried {carried}: {got:?}");
            let lost = if carried { 2000 } else { 5000 };
            assert_tail(tails[0], &core, TimePoint::new(clock.domain, 1000), RxOverflowCause::Overrun, lost);
        }
    }

    #[test]
    fn ur_18_a_tail_counts_the_carried_loss_only() {
        // UR-18, RM-17, RM-38 (U7t): the end's tail is the device loss the discarded blocks
        // carried; the samples the device read on after it are discards, not device loss.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(5000, 6000)]));
        let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        plan(&core, &[(0, Some(9000), None)]);
        rx.poll();
        rx.receive(samples(clock.instant(0), 1000));
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        rx.receive(samples(clock.instant(5000), 1000)); // discarded: the device jumped 4 000 and the report went into the carry
        let stream = rx.stream.as_ref().expect("the stream runs");
        assert_eq!(stream.read, 6000);
        assert_eq!(stream.carry.loss.map(|report| (report.first, report.lost)), Some((1000, 4000)));
        end_quietly(&mut rx, &core, &time);
        assert!(rx.stream.is_none());
        assert_eq!(clocks(&core), [(0, Some(clock.instant(9000)))], "a carried loss keeps the plan's cut");
        let got = drained(&events);
        let tails = of_kind(&got, kinds::RX_OVERFLOW);
        assert_eq!(tails.len(), 1, "{got:?}");
        assert_tail(tails[0], &core, TimePoint::new(clock.domain, 1000), RxOverflowCause::Overrun, 4000);
        assert_eq!(lock(&core.rec).stats["rx_link_discarded_samples"], 1000, "the discarded block, not the distance to the cut");
    }

    #[test]
    fn ur_18_an_abort_after_a_full_publish_counts_the_carried_loss_to_its_cut() {
        // UR-18, RM-17, RM-38, #126 (Sol M1): an abort after a block was discarded cuts at the first
        // sample no accepted block carries, so the device loss the discarded block's report carried
        // lies past the cut and makes no tail; an earlier `Stop`'s cut is kept, and the loss is
        // counted up to it only.
        for (stop_at, tail) in [(None, None), (Some(3000), Some(2000u64))] {
            let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(5000, 6000)]));
            let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            rx.receive(samples(clock.instant(0), 1000));
            rx.receive(RxRecv::Overflow { out_of_sequence: false });
            rx.receive(samples(clock.instant(5000), 1000)); // discarded: the loss [1000, 5000) is in the carry
            assert_eq!(rx.stream.as_ref().expect("the stream runs").carry.loss.map(|report| (report.first, report.lost)), Some((1000, 4000)));
            if let Some(stop_at) = stop_at {
                time.advance_to(core.at(clock.instant(stop_at))).unwrap();
                stop_now(&core, StopMode::Orderly);
            }
            stop_now(&core, StopMode::Abort);
            rx.command(RxCmd::Shutdown(StopMode::Abort));
            assert!(rx.stream.is_none());
            let end = stop_at.unwrap_or(1000);
            assert_eq!(clocks(&core), [(0, Some(clock.instant(end)))], "the clock ends at the cut: the first sample no accepted block carries, or the Stop's");
            let got = drained(&events);
            let tails = of_kind(&got, kinds::RX_OVERFLOW);
            match tail {
                None => assert!(tails.is_empty(), "the loss lies past the cut: {got:?}"),
                Some(lost) => {
                    assert_eq!(tails.len(), 1, "{got:?}");
                    assert_tail(tails[0], &core, TimePoint::new(clock.domain, 1000), RxOverflowCause::Overrun, lost);
                }
            }
        }
    }

    #[test]
    fn ur_17_a_refused_first_block_registers_the_clock() {
        // UR-17, RM-25, RM-38 (U8): a segment whose first block a link discards has a clock,
        // registered at that block, in which the event is stamped; the first accepted block's
        // gap is `GAP_BEFORE` alone with `lost` its index.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(0, 2000)]));
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(samples(clock.instant(0), 2000));
        assert_eq!(clocks(&core), [(0, None)], "the refused first block registered the segment's clock");
        rx.receive(samples(clock.instant(2000), 2000));
        assert_eq!(delivered(&*link), [(clock.domain, 2000, 2000, BlockFlags::GAP_BEFORE, Some(2000))], "a first block's gap is its index, with no sequence discontinuity");
        let got = drained(&events);
        let raised = of_kind(&got, ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE);
        assert_eq!(raised.len(), 1, "{got:?}");
        assert_eq!(raised[0].source, ezsdr_kernel::event::EventSource::Node { node: core.rx_id.clone() });
        assert_eq!(raised[0].time, TimePoint::new(clock.domain, 0), "stamped in the segment's own clock");
        assert_eq!(lock(&core.rec).stats["rx_link_discarded_samples"], 2000);
    }

    #[test]
    fn ur_17_a_drop_class_link_s_outcomes_are_counted_and_discard_nothing() {
        // UR-17, SC-20, RM-38 (U10): a drop outcome is not `Full`: the block is counted, the
        // first sample no accepted block carries advances, nothing is carried and no
        // `LINK_BACKPRESSURE` is raised.
        for (policy, outcome) in [(BackPressure::DropOldest, PublishOutcome::DroppedOldest), (BackPressure::DropNewest, PublishOutcome::DroppedNewest)] {
            let case = format!("{policy:?}");
            let link = Arc::new(ScriptedLink::new(policy, &[]));
            link.answer(1000, 2000, outcome);
            let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            for k in [0, 1000, 2000] {
                rx.receive(samples(clock.instant(k), 1000));
                let stream = rx.stream.as_ref().expect("the stream runs");
                assert_eq!(stream.read, k + 1000, "{case}");
                assert_eq!((stream.read, stream.expected), (k + 1000, k + 1000), "{case}: a drop is no discard");
                assert!(stream.carry.flags.is_empty() && stream.carry.loss.is_none() && stream.carry.alignment.is_none(), "{case}");
            }
            assert_eq!(link.drops(), 1, "{case}");
            assert_eq!(link.accepted(), [(0, 1000), (2000, 1000)], "{case}: the dropped block is no `Accepted`");
            assert!(link.refused().is_empty(), "{case}: a drop is no `Full`");
            let got = drained(&events);
            assert!(of_kind(&got, ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).is_empty(), "{case}: {got:?}");
            assert!(of_kind(&got, kinds::RX_OVERFLOW).is_empty(), "{case}");
            let stats = lock(&core.rec).stats.clone();
            assert_eq!(stats["link_drops_seen"], 1, "{case}");
            assert_eq!((stats["rx_blocks"], stats["rx_samples"]), (3, 3000), "{case}: every block is counted");
            assert_eq!(stats["rx_link_discarded_samples"], 0, "{case}");
            assert_eq!(stats["rx_overflows"], 0, "{case}");
            let queued: Vec<i64> = delivered(&*link).iter().map(|(_, first, _, _, _)| *first).collect();
            let kept = if policy == BackPressure::DropOldest { vec![1000, 2000] } else { vec![0, 2000] };
            assert_eq!(queued, kept, "{case}: what the drop-class link kept");
        }
    }

    #[test]
    fn ur_20_the_overflow_follows_the_publish_of_the_block_that_carries_it() {
        // UR-19, UR-20, RM-17 (event order): a block's `RX_OVERFLOW` and `ALIGNMENT_ERROR` are
        // handed to the sink after its publish, `RX_OVERFLOW` first. The link's publish hook and
        // the sink's emissions share one log, so an event before the block's publish, or the two
        // calls reversed, is visible however the collector later drains them.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[]));
        let (core, _device, _time, events, log, _routes) = super::super::test_support::rig_with_links_tapped(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        {
            let log = log.clone();
            link.hook(move |block| {
                let first = block.header().first_sample_time;
                log.lock().unwrap().push(format!("publish:{}", first.ticks_in(first.domain()).expect("a tick"))); // own domain: a block's own sample index
            });
        }
        rx.receive(samples(clock.instant(0), 1000));
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        rx.receive(RxRecv::Alignment);
        rx.receive(samples(clock.instant(3000), 1000)); // the block that carries both events
        assert_eq!(
            *log.lock().unwrap(),
            ["publish:0", "publish:3000", "radio.RX_OVERFLOW:1000", "radio.ALIGNMENT_ERROR:1000"],
            "the calls in call order: each block is published, then the block that carries the events emits them, `RX_OVERFLOW` before `ALIGNMENT_ERROR`"
        );
        let got = drained(&events);
        let overflows = of_kind(&got, kinds::RX_OVERFLOW);
        let alignments = of_kind(&got, kinds::ALIGNMENT_ERROR);
        assert_eq!((overflows.len(), alignments.len()), (1, 1), "{got:?}");
        assert_eq!(RxOverflowPayload::from_payload(&overflows[0].payload).unwrap(), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 2000 });
        assert_eq!(alignments[0].payload["lost"], 2000);
        assert_eq!(overflows[0].time, TimePoint::new(clock.domain, 1000));
        assert_eq!(alignments[0].time, TimePoint::new(clock.domain, 1000));
    }

    #[test]
    fn ur_17_a_long_stretch_makes_no_device_overflow() {
        // UR-17, RM-38 (UL10, Sol M5): a Provider that reads the device while its link is full
        // never falls behind: 400 ms of device time discarded one block per turn, with no
        // `RX_OVERFLOW` at any turn. A Provider that stalled on the full link would leave the
        // device more than 100 ms ahead (`FakeDevice`'s behind overrun).
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(4000, 404000)]));
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let (core, _time, _events) = super::super::test_support::rig_on(spy.clone(), vec![link.clone()], 2_000);
        spy.watch(&core);
        let _guard = super::super::test_support::clock_guard(&spy.host());
        // The device's clock at the Run's origin, so that the start at 0 is not late.
        spy.set_time(core.now());
        let (mut rx, clock) = rx(&core, 1);
        let ticks = |samples: i64| samples * clock.n;
        let mut turns = 0;
        while link.accepted().len() < 3 {
            assert!(turns < 400, "the stretch did not end within 400 turns: {} refused", link.refused().len());
            turns += 1;
            // The device's clock stands at the end of the block this call asks for, and never goes
            // back: a slow test thread adds nothing, while a Provider that held the clock adds it all.
            let returned: i64 = spy.rx_requests().iter().map(|n| *n as i64).sum();
            let now = spy.time_now().expect("the device's time");
            spy.set_time(now.max(ticks(returned + 2000)));
            rx.turn();
            let stream = rx.stream.as_ref().expect("the stream runs");
            assert_eq!(lock(&core.rec).stats["rx_overflows"], 0, "turn {turns}: a discard is no device overflow");
            assert!(!stream.pending.contains(&Pending::Overrun), "turn {turns}: no overrun report is read");
            assert_ne!(spy.rx_packet_modes().last(), Some(&true), "turn {turns}: no overrun made the receive one-packet");
        }
        assert!(spy.rx_requests().len() >= 200, "{} receive calls for 400 ms of device time", spy.rx_requests().len());
        let refused = link.refused();
        assert_eq!(refused.len(), 200, "2 000 samples per block over 400 000 samples");
        for (i, (first, len)) in refused.iter().enumerate() {
            assert_eq!((*first, *len), (4000 + 2000 * i as i64, 2000), "the refused spans are contiguous from 4 000");
        }
        assert_eq!(link.refused_samples(), 400000, "the reader read every sample of the stretch");
        let blocks = delivered(&*link);
        assert_eq!(blocks.last(), Some(&(clock.domain, 404_000, 2000, BlockFlags::GAP_BEFORE, Some(400_000))), "the first block after the stretch carries it");
        assert!(!blocks.iter().any(|(_, _, _, flags, _)| flags.contains(BlockFlags::RESTARTED)), "no restart: a discard is no overrun");
        let stats = lock(&core.rec).stats.clone();
        assert_eq!(stats["rx_link_discarded_samples"], 400000);
        assert_eq!(stats["rx_overflows"], 0);
    }

    #[test]
    fn ur_29_a_loss_inside_a_stretch_makes_no_tail() {
        // UR-17, UR-29, RM-38 (U11): a device loss found inside a stretch ends the stream at
        // the loss with no `RX_OVERFLOW` (no report was read) and counts the discards up to it.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(2000, 20000)]));
        let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(samples(clock.instant(0), 2000));
        rx.receive(samples(clock.instant(2000), 2000));
        rx.receive(samples(clock.instant(4000), 2000));
        time.advance_to(core.at(core.ticks(6_000_000))).unwrap();
        core.device_lost(Some(0), "test: lost inside a stretch");
        time.advance_to(core.at(core.ticks(7_000_000))).unwrap();
        rx.finish();
        assert!(rx.stream.is_none());
        assert_eq!(clocks(&core), [(0, Some(clock.instant(6000)))], "the stream ends at the loss's sample");
        assert_eq!(lock(&core.rec).stats["rx_link_discarded_samples"], 4000, "the discards up to the loss");
        let got = drained(&events);
        assert_eq!(of_kind(&got, ezsdr_kernel::event::EventKind::DEVICE_LOST).len(), 1, "{got:?}");
        assert!(of_kind(&got, kinds::RX_OVERFLOW).is_empty(), "no report, no tail: {got:?}");
        assert_eq!(of_kind(&got, ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).len(), 1);
    }

    #[test]
    fn ur_29_a_loss_after_a_configure_starts_no_receive_segment() {
        // UR-29 (L1): the device is found lost while the owner's configuration is in
        // flight; the owner issues no timed start and registers no clock.
        let inner = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let holder = Arc::new(super::super::test_support::HoldApply::new(inner.clone(), Dir::Rx, Some(0)));
        let (core, _time, _events) = super::super::test_support::rig_on(holder.clone(), vec![link()], 2_000);
        let (mut rx, _clock) = rx_unopened(&core, 1);
        plan(&core, &[(core.ticks(50_000_000), None, Some(1))]);
        let (reached, release) = holder.arm();
        let worker = core.clone();
        let running = std::thread::spawn(move || rx.begin());
        reached.recv_timeout(Wall::from_secs(10)).expect("the owner's configure");
        worker.device_lost(Some(0), "test: lost during the configure");
        release.send(()).unwrap();
        assert!(running.join().unwrap(), "the owner found its segment");
        assert!(!inner.calls().iter().any(|call| call.starts_with("rx_start")), "{:?}", inner.calls());
        assert!(core.clocks.sample_clock_records().is_empty(), "{:?}", core.clocks.sample_clock_records());
        let streams = lock(&core.streams);
        assert_eq!(streams.first_undelivered(stream_key(Dir::Rx, 0)), None);
    }

    #[test]
    fn ur_29_a_begin_rechecks_loss_after_acquiring_the_chain_before_rx_start() {
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..Default::default() }));
        let (core, _, events) = super::super::test_support::rig_on_description(spy.clone(), vec![link()], BTreeMap::new(), super::super::test_support::default_description(2_000));
        spy.watch(&core);
        let _guard = super::super::test_support::clock_guard(&spy.host());
        let (mut rx, _) = rx_unopened(&core, 1);
        plan(&core, &[(0, None, Some(1))]);
        lock(&core.streams).stream_mut(stream_key(Dir::Rx, 0)).configs.insert(1, Arc::new(ColdConfig::new(core.description.defaults())));
        let next = lock(&core.streams).planned(stream_key(Dir::Rx, 0))[0].clone();
        assert!(core.owner_configure(Dir::Rx, 0, &next).unwrap(), "the segment is configured before the lock race");
        let reached_start = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = reached_start.clone();
        super::super::test_support::probe(&core, "rx_segment_start_before_gate", move |_| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let chain = core.rx_chain[0].lock();
        let (done, returned) = std::sync::mpsc::channel();
        let owner = core
            .device
            .host()
            .spawn("rx-begin-loss-recheck", move || {
                let began = rx.begin();
                let _ = done.send((began, rx));
            })
            .unwrap();
        let deadline = Instant::now() + Wall::from_secs(10);
        while core.rx_chain[0].waiters() == 0 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(core.rx_chain[0].waiters() > 0, "begin passed its pre-lock loss check and reached the chain lock");

        core.device_lost(Some(0), "test: loss after begin's pre-lock check");
        let starts_at_loss = spy.seen("rx_start");
        drop(chain);
        let (began, _rx) = returned.recv_timeout(Wall::from_secs(10)).expect("begin handled loss after acquiring the chain");
        owner.join().unwrap();

        assert!(began);
        assert_eq!(spy.seen("rx_start"), starts_at_loss, "begin made no device start call after loss");
        // The early check ends `begin` before the start's admission: a segment begun after the loss does not even reach it, which the re-check under the gate alone would.
        assert_eq!(reached_start.load(std::sync::atomic::Ordering::SeqCst), 0, "begin did not reach the start's gate after the loss");
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert!(short_lead_events(&delivered).is_empty(), "no START_LEAD_SHORT after the loss: {delivered:?}");
        let calls = spy.log();
        let marked = calls.iter().position(|call| call == "mark_lost").expect("loss was published");
        assert!(!calls[marked + 1..].iter().any(|call| call.starts_with("rx_start") || call.starts_with("rx_close")), "no receive device call follows loss: {calls:?}");
        let chain = core.rx_chain[0].lock();
        assert_eq!(chain.device(), RxDevice::Lost);
        assert_eq!(chain.segment(), None);
        assert!(core.clocks.sample_clock_records().is_empty());
        assert_eq!(lock(&core.streams).first_undelivered(stream_key(Dir::Rx, 0)), None);
    }

    #[test]
    fn ur_26_a_receive_start_queued_by_the_stop_ends_its_owner_without_detaching() {
        // UR-26 (S16a, #67): the owner does not re-read `Provider::stop` after its configuration;
        // the start it queued at its origin is issued, the plan cuts the segment there — no
        // block, and an untimed stop at once, before the origin or after it —, and the owner
        // leaves through its own turn, so a stop joins it inside the 1 s bound instead of
        // leaving it detached.
        for passed in [false, true] {
            let inner = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
            let holder = Arc::new(super::super::test_support::HoldApply::new(inner.clone(), Dir::Rx, Some(0)));
            let link = link();
            let (core, time, _events) = super::super::test_support::rig_on(holder.clone(), vec![link.clone()], 2_000);
            let origin = if passed { core.ticks(10_000_000) } else { core.ticks(5_000_000_000) };
            // The stream's first segment is cut with no sample, so that the plan's one segment is the
            // `start_rx`'s, at `origin`.
            lock(&core.streams).lines.insert(
                stream_key(Dir::Rx, 0),
                Line::new(ezsdr_radio::timeline::Stream {
                    direction: Direction::Rx,
                    origin: 0,
                    config: Config { channels: Channels::first(1), ratio: Rational::new(200, 1).unwrap() },
                    lead: 0,
                    call: 2_000,
                    allowance: 0,
                }),
            );
            book(&core, 0, 1, Kind::Stop);
            book(&core, origin, 2, Kind::Start { bound: None });
            let (to_rx, cmds) = std::sync::mpsc::channel();
            let mut rx = Rx::new(core.clone(), 0, cmds, None, None);
            let (reached, release) = holder.arm();
            let (done, finished) = std::sync::mpsc::channel();
            let running = std::thread::spawn(move || {
                let began = rx.begin();
                let _ = done.send((began, rx));
            });
            reached.recv_timeout(Wall::from_secs(10)).expect("the owner's configure");
            {
                // As `Provider::stop(orderly)` books it, before the segment's origin.
                let mut streams = lock(&core.streams);
                let at = core.now();
                streams.stop = Some((at, StopMode::Orderly));
                streams.end(&core, at, false, false);
                core.release_streams(streams);
            }
            if passed {
                time.advance_to(core.at(origin)).unwrap();
            }
            release.send(()).unwrap();
            let (began, mut rx) = finished.recv_timeout(Wall::from_secs(1)).expect("the owner's begin returned within the join bound");
            assert!(began, "passed {passed}: the owner found its segment");
            assert!(inner.calls().iter().any(|call| call.starts_with("rx_start 0 ")), "the queued start is issued: {:?}", inner.calls());
            assert!(link.receive().is_none(), "nothing is delivered at the origin: {:?}", inner.calls());
            let stop = lock(&core.rec).timing.iter().find(|row| row["what"] == "rx_stop_untimed").cloned().expect("the untimed stop at the origin");
            assert_eq!((stop["cut"].as_i64().unwrap(), stop["at"].as_i64().unwrap()), (origin, if passed { origin } else { 0 }), "passed {passed}: {stop}");
            to_rx.send(RxCmd::Shutdown(StopMode::Orderly)).unwrap();
            assert_eq!(rx.turn(), Turn::Exit, "the owner ends through its own loop");
            {
                let streams = lock(&core.streams);
                assert_eq!(streams.first_undelivered(stream_key(Dir::Rx, 0)), None, "the ended segment leaves no delivered floor");
            }
            running.join().expect("the owner's begin thread");
        }
    }

    #[test]
    fn ur_26_a_stream_s_delivered_is_cleared_alone() {
        // RM-16 (S12c): a stream's `finish` clears its own delivered floor; the other
        // stream's stands for the end that comes later.
        let (core, device, _time, _events) = super::super::test_support::rig_with_links_on(1, vec![link()], layout_description());
        let config = Config { channels: Channels::first(1), ratio: Rational::new(200, 1).unwrap() };
        {
            let mut streams = lock(&core.streams);
            streams.started(stream_key(Dir::Rx, 0), 0, config);
            streams.delivered(stream_key(Dir::Rx, 0), 0, config, 700);
        }
        let handle = core.clocks.declare_sample_clock(core.stream_node(Dir::Rx, 1), core.root, Rational::new(200, 1).unwrap()).unwrap();
        lock(&core.streams).lines.insert(
            stream_key(Dir::Rx, 1),
            Line::new(ezsdr_radio::timeline::Stream {
                direction: Direction::Rx,
                origin: 0,
                config: Config { channels: Channels::first(1), ratio: Rational::new(200, 1).unwrap() },
                lead: 0,
                call: 2_000,
                allowance: 0,
            }),
        );
        let (to_rx, cmds) = std::sync::mpsc::channel();
        std::mem::forget(to_rx);
        core.device.rx_open(1, &[0]).unwrap();
        lock(&core.streams).record_open(stream_key(Dir::Rx, 1), Some(Channels::first(1)));
        device.rx_start(1, 0).unwrap();
        let mut rx = Rx::new(core.clone(), 1, cmds, Some((handle, Channels::first(1), 0)), None);
        {
            let streams = lock(&core.streams);
            assert_eq!(streams.first_undelivered(stream_key(Dir::Rx, 1)), Some((0, config, 0)), "the T0 stream begins at its planned segment");
            assert_eq!(streams.first_undelivered(stream_key(Dir::Rx, 0)), Some((0, config, 700)), "stream 0's floor stands");
        }
        core.rx_chain[1].lock().stop_result(device.rx_stop(1)).unwrap();
        rx.finish();
        let streams = lock(&core.streams);
        assert_eq!(streams.first_undelivered(stream_key(Dir::Rx, 0)), Some((0, config, 700)), "stream 0's floor stands");
        assert_eq!(streams.first_undelivered(stream_key(Dir::Rx, 1)), None, "stream 1's floor is cleared");
    }

    #[test]
    fn ur_26_a_receive_start_of_no_planned_segment() {
        // RM-16 (P1b): a loss between the start and uhd-rx's creation of its T0 stream removes
        // the segment from the plan. uhd-rx still begins the stream with the delivered tuple it
        // started with; finishing records nothing, and the loss's end is untouched.
        let (core, _device, time, _events) = super::super::test_support::rig_with_links(vec![link()]);
        let key = stream_key(Dir::Rx, 0);
        let config = Config { channels: Channels::first(1), ratio: Rational::new(200, 1).unwrap() };
        let t0 = core.ticks(10_000_000);
        let loss = core.ticks(5_000_000);
        let node = core.stream_node(Dir::Rx, 0);
        let handle = core.clocks.declare_sample_clock(node, core.root, config.ratio).unwrap();
        {
            let mut streams = lock(&core.streams);
            streams.lines.insert(key, Line::new(ezsdr_radio::timeline::Stream { direction: Direction::Rx, origin: t0, config, lead: 0, call: 2_000, allowance: 0 }));
        }
        core.device.rx_open(0, &[0]).unwrap();
        lock(&core.streams).record_open(key, Some(Channels::first(1)));
        core.device.rx_start(0, t0).unwrap();
        time.advance_to(core.at(loss)).unwrap();
        core.device_lost(Some(0), "test: loss between start and RX owner creation");
        assert!(lock(&core.streams).planned(key).is_empty(), "the loss removed the T0 segment");
        let (to_rx, cmds) = std::sync::mpsc::channel();
        std::mem::forget(to_rx);
        let mut rx = Rx::new(core.clone(), 0, cmds, Some((handle, Channels::first(1), t0)), None);
        {
            let streams = lock(&core.streams);
            assert_eq!(streams.first_undelivered(key), Some((t0, config, 0)), "HEAD keeps the tuple");
        }
        rx.finish();
        let streams = lock(&core.streams);
        assert_eq!(streams.first_undelivered(key), None);
        assert!(streams.planned(key).is_empty(), "finishing invented no segment");
        let ends: Vec<_> = streams.line(key).unwrap().items.iter().filter(|item| matches!(item.kind, Kind::End { .. })).collect();
        assert_eq!(ends.len(), 1, "one end");
        assert_eq!(ends[0].e, loss, "the loss's end is unchanged");
    }

    #[test]
    fn ur_17_an_overlap_trimmed_to_nothing_is_dropped() {
        // UR-17: a block the device delivers again is dropped whole, one that overlaps what was
        // delivered is trimmed to its new samples, and neither is a gap.
        let link = link();
        let (core, _, _, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        for (first, n) in [(0, 2_000), (0, 2_000), (1_000, 2_000), (3_000, 1_000)] {
            rx.receive(samples(clock.instant(first), n));
        }
        let blocks: Vec<_> = std::iter::from_fn(|| link.receive().map(|(b, _)| b))
            .map(|block| (block.header().first_sample_time.ticks_in(clock.domain).unwrap(), block.header().len, block.header().flags, block.header().lost))
            .collect();
        assert_eq!(blocks, [(0, 2_000, BlockFlags::NONE, None), (2_000, 1_000, BlockFlags::NONE, None), (3_000, 1_000, BlockFlags::NONE, None)]);
        assert_eq!(lock(&core.rec).stats["rx_overlapping"], 2);
    }

    #[test]
    fn ur_26_a_late_start_after_abort_does_not_stop_again() {
        let (core, device, _, _) = super::super::test_support::rig();
        let (mut rx, _) = rx(&core, 1);
        crate::provider::test_support::end_streams(&core, 0, true, false);
        rx.poll();
        rx.receive(RxRecv::LateCommand);
        crate::provider::test_support::end_streams(&core, 0, true, false);
        rx.command(RxCmd::Shutdown(StopMode::Abort));
        assert_eq!(device.calls().iter().filter(|c| c.starts_with("rx_stop ")).count(), 1);
        assert_eq!(lock(&core.rec).applied.iter().filter(|r| r["key"] == "rx_stop").count(), 1);
        assert_eq!(lock(&core.rec).stats.get("rx_stops_applied"), Some(&1), "the stop is counted where it is applied");
        assert_eq!(device.calls().iter().filter(|c| c.starts_with("rx_start ")).count(), 1, "only the initial start");
    }

    #[test]
    fn ur_26_a_late_start_during_orderly_stop_is_recorded_once() {
        let (core, device, _, _) = super::super::test_support::rig();
        let (mut rx, _) = rx(&core, 1);
        // `Provider::stop(orderly)` at 0: the stream is cut at sample 0 (RM-16).
        crate::provider::test_support::end_streams(&core, 0, false, false);
        rx.poll();
        rx.receive(RxRecv::LateCommand);
        rx.receive(RxRecv::LateCommand);
        rx.command(RxCmd::Shutdown(StopMode::Abort));
        assert!(rx.stream.is_none());
        assert_eq!(device.calls().iter().filter(|c| c.starts_with("rx_stop ")).count(), 1);
        let rec = lock(&core.rec);
        let stops: Vec<_> = rec.applied.iter().filter(|r| r["key"] == "rx_stop").collect();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0]["at"], serde_json::to_value(core.at(0)).unwrap());
        assert_eq!(device.calls().iter().filter(|c| c.starts_with("rx_start ")).count(), 1, "only the initial start");
    }

    #[test]
    fn ur_26_a_stopped_stream_keeps_its_end() {
        // RM-16, UR-26 (spec 21, VG-1; spec 22, VH-1): a `Stop` at 1 ms cuts the stream at
        // sample 1 000; `Provider::stop` from 5 ms keeps that end under `orderly`, and under
        // `abort` once 1 000 samples are delivered, while an abort with fewer delivered ends
        // the stream there, earlier: an end moves only earlier. With no `Stop` before it, an
        // abort ends the stream at the first sample not yet delivered as soon as uhd-rx reads
        // it, a stream already cut later included. The clock ends at the stream's end; the
        // device is stopped once.
        for (mode, delivered, end, stop) in [(StopMode::Orderly, 300, 1_000, true), (StopMode::Abort, 1_000, 1_000, true), (StopMode::Abort, 300, 300, true), (StopMode::Abort, 300, 300, false)] {
            let link = link();
            let (core, device, time, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            if stop {
                book(&core, core.ticks(1_000_000), 1, Kind::Stop);
            }
            rx.receive(samples(clock.instant(0), delivered as usize));
            time.advance_to(core.at(core.ticks(5_000_000))).unwrap();
            {
                // As `Provider::stop` books it.
                let mut streams = lock(&core.streams);
                streams.stop = Some((core.ticks(5_000_000), mode));
                streams.end(&core, core.ticks(5_000_000), mode == StopMode::Abort, false);
                core.release_streams(streams);
            }
            rx.poll();
            let case = format!("{mode:?}, {delivered} delivered, a Stop before: {stop}");
            if mode == StopMode::Abort {
                assert!(rx.stream.is_none(), "{case}: ended as soon as uhd-rx reads the abort");
                assert_eq!(device.calls().iter().filter(|c| c.starts_with("rx_stop ")).count(), 1, "{case}");
            }
            rx.command(RxCmd::Shutdown(mode));
            if delivered < 1_000 {
                rx.receive(samples(clock.instant(delivered), 6_000));
            }
            let blocks: i64 = received(&link).iter().map(|(_, _, len)| i64::from(*len)).sum();
            assert_eq!(blocks, end, "{case}");
            assert!(rx.stream.is_none(), "{case}");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(end)))], "{case}");
            assert_eq!(device.calls().iter().filter(|c| c.starts_with("rx_stop ")).count(), 1, "{case}");
            assert_eq!(lock(&core.rec).applied.iter().filter(|r| r["key"] == "rx_stop").count(), 1, "{case}");
        }
    }

    #[test]
    fn ur_17_a_finite_segment_delivers_through_its_cut() {
        // UR-17, RM-16 (design note 37, the finite middle segment): a stream whose segment is
        // cut at sample 5 000 delivers what arrives up to that sample and no further, ends its
        // clock there, and its next segment begins at its own origin on a new clock whose
        // first sample is index 0. `Segment.cut` is a sample of the segment's own clock
        // (`timeline.rs`), so the cut is 5 000, not its instant: on the clock that instant is
        // 5 ms's root tick.
        let link = link();
        // The device's clock is held at 0, so the next segment's start is issued strictly
        // before its instant and the device delivers rather than reports a missed start.
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let (core, time, _events) =
            super::super::test_support::rig_on_description_links(device.clone(), vec![Vec::new(), vec![link.clone()]], BTreeMap::new(), super::super::test_support::default_description(2_000));
        let _guard = crate::provider::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let stream = core.id.child("rx/s1").unwrap();
        let handle = core.clocks.declare_sample_clock(stream, core.root, Rational::new(200, 1).unwrap()).unwrap();
        let clock = Clock { domain: handle.id(), origin: 0, n: 200 };
        let config = Config { channels: Channels::first(0).with(1), ratio: Rational::new(200, 1).unwrap() };
        {
            let mut streams = lock(&core.streams);
            let mut line = Line::new(ezsdr_radio::timeline::Stream { direction: Direction::Rx, origin: 0, config, lead: 0, call: 0, allowance: 0 });
            line.plan = vec![Segment { origin: 0, cut: Some(5_000), config, by: None, bound: None }, Segment { origin: clock.instant(5_000), cut: None, config, by: Some(1), bound: None }];
            streams.lines.insert(stream_key(Dir::Rx, 1), line);
            streams.stream_mut(stream_key(Dir::Rx, 1)).configs.insert(1, Arc::new(ColdConfig::new(BTreeMap::new())));
        }
        let (to_rx, cmds) = std::sync::mpsc::channel();
        std::mem::forget(to_rx);
        let mut rx = Rx::new(core.clone(), 1, cmds, Some((handle, config.channels, 0)), None);
        rx.poll();
        // The device returns no more than the cut (the request is its bound:
        // `ur_17_a_request_ends_at_the_pending_cut`), so the segment delivers up to it.
        rx.receive(samples(clock.instant(0), 4_000));
        rx.receive(samples(clock.instant(4_000), 1_000));
        let blocks = received(&link);
        assert_eq!(blocks.iter().map(|(_, _, len)| i64::from(*len)).sum::<i64>(), 5_000, "the cut's own samples: {blocks:?}");
        assert!(blocks.iter().all(|(_, first, len)| *first + i64::from(*len) <= 5_000), "a block runs past the cut: {blocks:?}");
        // The old clock ends at its cut's instant — the next segment's own origin.
        assert_eq!(clocks(&core), [(0, Some(clock.instant(5_000)))], "the old clock does not end at its cut");
        // The next segment begins at its own origin, on a new clock whose first sample is 0.
        assert!(rx.begin(), "the next segment begins: {:?}", device.calls());
        let next = rx.stream.as_ref().map(|stream| (stream.clock.domain, stream.clock.origin));
        assert!(next.is_some_and(|(domain, origin)| domain != clock.domain && origin == clock.instant(5_000)), "the next segment's own clock: {next:?}");
        // Its start went out before its instant (the device's clock is still at 0), so the
        // device delivers its samples; a missed start would come back as `LateCommand`.
        assert!(device.time_now().unwrap() < clock.instant(5_000), "the device's clock reached the start before it was issued");
        super::super::test_support::device_at(&core, &time, &device, clock.instant(5_000) + 1_000 * 200);
        let got = device.rx_recv(1, 1_000, Wall::from_millis(100), false);
        assert!(matches!(got, RxRecv::Samples { .. }), "the next segment's start was late: {got:?}");
        rx.receive(got);
        let blocks = received(&link);
        assert_eq!(blocks.len(), 1, "the next segment's own block: {blocks:?}");
        assert_ne!(blocks[0].0, clock.domain, "the block is on the old clock: {blocks:?}");
        assert_eq!((blocks[0].1, blocks[0].2), (0, 1_000), "the new clock's first sample is not index 0: {blocks:?}");
    }

    #[test]
    fn ur_17_a_cut_is_never_before_what_was_delivered() {
        // RM-16, UR-17: a plan's cut before the first sample not yet delivered — the segment's,
        // or the segment dropped from the plan, the plan then empty or not — ends the stream at
        // that sample.
        for case in ["cut", "dropped", "empty"] {
            let link = link();
            let (core, _, _, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            rx.receive(samples(clock.instant(0), 3_000));
            match case {
                "cut" => plan(&core, &[(0, Some(1_000), None)]),
                "dropped" => plan(&core, &[(core.ticks(500_000_000), None, Some(9))]),
                _ => plan(&core, &[]),
            }
            rx.poll();
            rx.receive(samples(clock.instant(3_000), 1_000));
            assert!(rx.stream.is_none(), "{case}");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(3_000)))], "{case}");
        }
    }

    #[test]
    fn ur_26_uhd_rx_follows_the_stop_it_reads() {
        // RM-16, UR-26: `Provider::stop(orderly)` from 5 ms books the stream's end, which
        // uhd-rx reads at its next turn: what arrives is published only up to 5 ms's sample,
        // and a later stop instant does not move the stream's end.
        let link = link();
        let (core, _, time, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(samples(clock.instant(0), 300));
        time.advance_to(core.at(core.ticks(8_000_000))).unwrap();
        crate::provider::test_support::end_streams(&core, core.ticks(5_000_000), false, false);
        crate::provider::test_support::end_streams(&core, core.ticks(7_000_000), false, false);
        rx.poll();
        rx.receive(samples(clock.instant(300), 10_000));
        let end: i64 = received(&link).iter().map(|(_, _, len)| i64::from(*len)).sum();
        assert_eq!(end, 5_000);
        assert_eq!(clocks(&core), [(0, Some(clock.instant(5_000)))]);
    }

    #[test]
    fn ur_26_the_stop_s_device_lead_guard_is_exact() {
        // #108: after a stop the next stream drops what arrives before the stop's time plus the device lead (`last_stop`, `Stream::not_before`); a packet stamped
        // exactly at the guard is kept, one a tick before it is dropped, and the guard is the stop's `now` plus exactly `DEVICE_LEAD_NS`.
        let link = link();
        let (core, _, time, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(samples(clock.instant(0), 300));
        time.advance_to(core.at(core.ticks(8_000_000))).unwrap();
        crate::provider::test_support::end_streams(&core, core.ticks(5_000_000), false, false);
        rx.poll();
        rx.receive(samples(clock.instant(300), 10_000));
        assert_eq!(rx.last_stop, Some(core.now() + core.ticks(DEVICE_LEAD_NS)), "the guard is the stop's time plus the device lead");
    }

    #[test]
    fn ur_26_a_packet_at_the_guard_is_kept_and_one_before_it_is_dropped() {
        let link = link();
        let (core, _, _, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.stream.as_mut().expect("a stream").not_before = clock.instant(1_000);
        rx.receive(samples(clock.instant(1_000) - 1, 100));
        assert!(received(&link).is_empty(), "a packet a tick before the guard is dropped");
        rx.receive(samples(clock.instant(1_000), 100));
        assert_eq!(received(&link).iter().map(|(_, first, len)| (*first, *len)).collect::<Vec<_>>(), [(1_000, 100)], "a packet exactly at the guard is kept");
    }

    #[test]
    fn ur_29_a_loss_ends_the_stream_at_its_instant() {
        // RM-16, UR-29: the thread that finds the device lost books the loss with the first
        // sample uhd-rx has not delivered, and uhd-rx ends the stream at the loss's sample —
        // not at a later cut its plan already had —, never before what it delivered: lost at
        // 5 ms and noticed by uhd-rx at 7 ms, the end is 5 ms's sample; lost at 2 ms with 3 000
        // samples delivered, it is sample 3 000.
        for (lost, expected) in [(5_000_000, 5_000), (2_000_000, 3_000)] {
            let link = link();
            let (core, _, time, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            book(&core, core.ticks(10_000_000), 1, Kind::Stop);
            rx.poll();
            rx.receive(samples(clock.instant(0), 3_000));
            time.advance_to(core.at(core.ticks(lost))).unwrap();
            core.device_lost(Some(0), "test");
            time.advance_to(core.at(core.ticks(7_000_000))).unwrap();
            assert_eq!(rx.turn(), Turn::Idle);
            assert!(rx.stream.is_none());
            assert_eq!(clocks(&core), [(0, Some(clock.instant(expected)))], "lost at {lost}");
            assert_eq!(lock(&core.streams).planned(stream_key(Dir::Rx, 0))[0].segment.cut, Some(expected), "the plan's cut, lost at {lost}");
        }
    }

    #[test]
    fn ur_29_a_loss_found_after_uhd_rx_read_the_plan_ends_the_stream() {
        // RM-16, UR-29: a loss another thread finds after uhd-rx's turn read the plan — the
        // plan with no cut, or with a later one — still ends the stream and its clock at the
        // loss's sample: uhd-rx reads the plan again when it sees the device lost.
        for later_cut in [false, true] {
            let link = link();
            let (core, _, time, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            if later_cut {
                book(&core, core.ticks(10_000_000), 1, Kind::Stop);
            }
            rx.poll();
            rx.receive(samples(clock.instant(0), 3_000));
            time.advance_to(core.at(core.ticks(5_000_000))).unwrap();
            core.device_lost(Some(0), "test");
            rx.finish();
            assert!(rx.stream.is_none());
            assert_eq!(clocks(&core), [(0, Some(clock.instant(5_000)))], "a later cut: {later_cut}");
        }
    }

    #[test]
    fn ur_29_a_silent_stream_ends_at_a_cut_booked_during_its_wait() {
        // RM-16, UR-29: a loss, or `Provider::stop`'s orderly end, booked by another thread
        // while uhd-rx waits in a receive call ends a stream that has gone silent at the
        // plan's cut, not at the later one its turn read: `finish` reads the plan.
        for lost in [true, false] {
            let (core, _, time, _) = super::super::test_support::rig_with_links(vec![link()]);
            let (mut rx, clock) = rx(&core, 1);
            let ms = |n: i64| core.ticks(n * 1_000_000);
            book(&core, ms(10), 1, Kind::Stop);
            rx.receive(samples(clock.instant(0), 3_000));
            rx.poll();
            time.advance_to(core.at(ms(5))).unwrap();
            if lost {
                core.device_lost(Some(0), "test");
            } else {
                let mut streams = lock(&core.streams);
                streams.stop = Some((ms(5), StopMode::Orderly));
                streams.end(&core, ms(5), false, false);
                core.release_streams(streams);
            }
            end_quietly(&mut rx, &core, &time);
            assert!(rx.stream.is_none(), "lost: {lost}");
            let cut = lock(&core.streams).planned(stream_key(Dir::Rx, 0))[0].segment.cut;
            assert_eq!(cut, Some(5_000), "lost: {lost}");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(5_000)))], "lost: {lost}");
        }
    }

    // ------------------------------------------------------------ 4b-2b: the tail (UR-18, RM-17)

    /// The `RX_OVERFLOW` events the collector holds, drained (a drain consumes).
    fn overflow_events(events: &ezsdr_kernel::event::EventCollector) -> Vec<ezsdr_kernel::event::Event> {
        events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect()
    }

    /// The stream is past its cut and quiet for longer than the quiet span: the owner ends it (the sequence every tail test repeated).
    fn end_quietly(rx: &mut Rx, core: &Core, time: &ezsdr_kernel::time::ManualTimeAuthority) {
        time.advance_to(core.at(core.ticks(50_000_000))).unwrap();
        rx.last_samples = rx.host.now();
        rx.host.sleep(Wall::from_millis(10));
        rx.receive(RxRecv::Timeout);
    }

    /// UR-18, RM-17, RM-24: a tail is this stream's, at `at`, as RM-11's object, with `lost`.
    fn assert_tail(event: &ezsdr_kernel::event::Event, core: &Core, at: TimePoint, cause: RxOverflowCause, lost: u64) {
        assert_eq!(event.source, ezsdr_kernel::event::EventSource::Node { node: core.rx_id.clone() }, "the tail names the receive stream's node");
        assert_eq!(event.time, at);
        assert_eq!(event.payload.as_object().map(serde_json::Map::len), Some(2), "RM-11's object: {}", event.payload);
        assert_eq!(RxOverflowPayload::from_payload(&event.payload).unwrap(), RxOverflowPayload { cause, lost });
    }

    // ------------------------------------------------------------ 4b-2c: the second stop (UR-26, S18)

    /// The S18 rig: a `LockSpy` on a manual clock whose stream 0 began at 0 and published 1 000 samples
    /// (`kf` = 1 000: its clock is registered and the chain is `Streaming`).
    struct Second {
        rx: Rx,
        spy: Arc<super::super::test_support::LockSpy>,
        core: Arc<Core>,
        time: Arc<ezsdr_kernel::time::ManualTimeAuthority>,
        events: Arc<ezsdr_kernel::event::EventCollector>,
        clock: Clock,
        _guard: crate::host::Driver,
    }

    fn second_stop_rig() -> Second {
        second_stop_rig_with(vec![link()])
    }

    /// The S18 rig with `links` on stream 0.
    fn second_stop_rig_with(links: Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>) -> Second {
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let (core, time, events) = super::super::test_support::rig_on_description(spy.clone(), links, BTreeMap::new(), super::super::test_support::default_description(2_000));
        spy.watch(&core);
        let _guard = super::super::test_support::clock_guard(&spy.host());
        spy.set_time(core.now());
        let (mut rx, clock) = rx(&core, 1);
        rx.receive(samples(clock.instant(0), 1_000));
        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Streaming, "the first block made the chain streaming");
        Second { rx, spy, core, time, events, clock, _guard }
    }

    #[test]
    fn ur_26_a_second_stop_follows_only_an_unanswered_overrun_report() {
        // UR-17, UR-26 (S18a, S18g, S18h): a stop follows an overrun the device reported and no block has carried
        // since, because the restart UHD queued may still be behind it; the second stop clears it. A report a block
        // carried, or no loss, makes the one stop. S18 runs on `LockSpy`, whose every device call fails under the
        // line lock, so the second call is covered by UR-25's rule without a test of its own.
        // One-line wrong change: no second stop: the overrun cases see one call and no `rx_stop_overrun_clear` row.
        for (case, stops, tail) in [
            ("overrun unanswered", 2usize, Some((RxOverflowCause::Overrun, 5_000))),
            ("overrun then timeouts", 2, Some((RxOverflowCause::Overrun, 5_000))),
            ("sequence only", 1, Some((RxOverflowCause::Sequence, 5_000))),
            ("alignment only", 1, None),
            ("missed start only", 1, None),
            ("no report", 1, None),
            ("overrun then a recovered block", 1, None),
            ("overrun then a gapless block", 1, None),
        ] {
            let Second { mut rx, spy, core, time, events, clock, _guard } = second_stop_rig();
            let ms = |n: i64| core.ticks(n * 1_000_000);
            match case {
                "overrun unanswered" => {
                    rx.receive(RxRecv::Overflow { out_of_sequence: false });
                    assert!(rx.stream.as_ref().unwrap().pending == [Pending::Overrun], "{case}");
                }
                "overrun then timeouts" => {
                    rx.receive(RxRecv::Overflow { out_of_sequence: false });
                    for _ in 0..3 {
                        rx.receive(RxRecv::Timeout);
                    }
                    assert!(rx.stream.as_ref().unwrap().pending == [Pending::Overrun], "{case}: the timeouts change nothing");
                }
                "sequence only" => {
                    rx.receive(RxRecv::Overflow { out_of_sequence: true });
                    assert!(rx.stream.as_ref().unwrap().pending == [Pending::Sequence], "{case}");
                }
                "alignment only" => {
                    rx.receive(RxRecv::Alignment);
                    assert!(rx.stream.as_ref().unwrap().pending == [Pending::Alignment], "{case}");
                }
                "missed start only" => {
                    rx.receive(RxRecv::LateCommand);
                    assert!(rx.stream.as_ref().unwrap().pending == [Pending::MissedStart], "{case}");
                }
                "no report" => assert!(rx.stream.as_ref().unwrap().pending.is_empty(), "{case}"),
                "overrun then a recovered block" => {
                    rx.receive(RxRecv::Overflow { out_of_sequence: false });
                    rx.receive(samples(clock.instant(3_000), 1_000));
                    assert!(rx.stream.as_ref().unwrap().pending.is_empty(), "{case}: the block carried the report");
                    // The block's own event: the 2 000 samples it jumped, not a tail at the end.
                    let carried = overflow_events(&events);
                    assert_eq!(carried.len(), 1, "{case}: {carried:?}");
                    assert_tail(&carried[0], &core, TimePoint::new(clock.domain, 1_000), RxOverflowCause::Overrun, 2_000);
                }
                "overrun then a gapless block" => {
                    rx.receive(RxRecv::Overflow { out_of_sequence: false });
                    rx.receive(samples(clock.instant(1_000), 1_000));
                    assert!(rx.stream.as_ref().unwrap().pending.is_empty(), "{case}: the block spent the report with no event");
                }
                other => panic!("{other}"),
            }
            book(&core, ms(6), 1, Kind::Stop);
            rx.poll();
            end_quietly(&mut rx, &core, &time);

            assert!(rx.stream.is_none(), "{case}");
            assert_eq!(spy.seen("rx_stop"), stops, "{case}");
            assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Off, "{case}");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(6_000)))], "{case}");
            let applied = lock(&core.rec).applied.clone();
            let rows: Vec<_> = applied.iter().filter(|row| row["key"] == "rx_stop").collect();
            assert_eq!(rows.len(), 1, "{case}: {applied:?}");
            assert_eq!(rows[0]["at"]["ticks"].as_i64(), Some(clock.instant(6_000)), "{case}: the row names the cut the clock ends at: {applied:?}");
            let timing = lock(&core.rec).timing.clone();
            assert_eq!(timing.iter().filter(|row| row["what"] == "rx_stop_untimed").count(), 1, "{case}");
            assert_eq!(timing.iter().filter(|row| row["what"] == "rx_stop_overrun_clear").count(), stops - 1, "{case}");
            let got = overflow_events(&events);
            match tail {
                Some((cause, lost)) => {
                    assert_eq!(got.len(), 1, "{case}: {got:?}");
                    assert_tail(&got[0], &core, TimePoint::new(clock.domain, 1_000), cause, lost);
                }
                None => assert!(got.is_empty(), "{case}: no tail: {got:?}"),
            }
        }
    }

    #[test]
    fn ur_26_a_failed_first_stop_makes_no_second() {
        // UR-26 (S18b, S18c): the first stop's failure is the stop's: no second call and no applied row. A lost
        // refusal loses the chain; a plain one leaves it uncertain and is the refusal of a stop.
        // One-line wrong change: a second stop after a failed first: `seen("rx_stop")` is 2.
        for lost in [true, false] {
            let Second { mut rx, spy, core, time, events, clock, _guard } = second_stop_rig();
            let ms = |n: i64| core.ticks(n * 1_000_000);
            rx.receive(RxRecv::Overflow { out_of_sequence: false });
            assert!(rx.stream.as_ref().unwrap().pending == [Pending::Overrun], "lost {lost}");
            book(&core, ms(6), 1, Kind::Stop);
            rx.poll();
            spy.refuse_rx_stop(crate::DeviceError { lost, message: "test: scripted refusal".to_owned(), device: None, reached: true });
            end_quietly(&mut rx, &core, &time);

            assert!(rx.stream.is_none(), "lost {lost}");
            assert_eq!(spy.seen("rx_stop"), 1, "lost {lost}: the failed first stop makes no second");
            let applied = lock(&core.rec).applied.clone();
            assert_eq!(applied.iter().filter(|row| row["key"] == "rx_stop").count(), 0, "lost {lost}: a failed stop is no applied row: {applied:?}");
            let timing = lock(&core.rec).timing.clone();
            assert_eq!(timing.iter().filter(|row| row["what"] == "rx_stop_overrun_clear").count(), 0, "lost {lost}");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(6_000)))], "lost {lost}");
            let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
            let device_lost = delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count();
            let rejected: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::COMMAND_REJECTED).collect();
            let tails: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
            assert_eq!(tails.len(), 1, "lost {lost}: {delivered:?}");
            assert_tail(tails[0], &core, TimePoint::new(clock.domain, 1_000), RxOverflowCause::Overrun, 5_000);
            if lost {
                assert!(core.is_lost(), "lost {lost}");
                assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Lost, "lost {lost}");
                assert_eq!(device_lost, 1, "lost {lost}: {delivered:?}");
                assert!(rejected.is_empty(), "lost {lost}: a loss is no refusal: {delivered:?}");
            } else {
                assert!(!core.is_lost(), "lost {lost}");
                assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Uncertain, "lost {lost}");
                assert_eq!(device_lost, 0, "lost {lost}: {delivered:?}");
                assert_eq!(rejected.len(), 1, "lost {lost}: {delivered:?}");
                assert_eq!(rejected[0].payload["kind"], "stop", "lost {lost}: {}", rejected[0].payload);
            }
        }
    }

    #[test]
    fn ur_29_a_lost_receive_call_names_the_device() {
        // UR-29, C4: the receive call answers `Failed` with `lost` (the only failing call): the owner publishes it through `publish_loss`, which reads the `Bundle`'s stamp.
        // One-line wrong change: the stamp not read (`None`) or a constant: `device unknown` or the wrong index in the event and the row.
        let Second { mut rx, spy, core, events, .. } = second_stop_rig();
        spy.script_rx_recv(|_| RxRecv::Failed(crate::DeviceError { lost: true, message: "test: the receive call is lost".to_owned(), device: None, reached: true }));
        rx.turn();
        assert!(core.is_lost(), "the receive call's loss was published");
        super::super::test_support::assert_one_device_lost(&core, &events, "device 0: test: the receive call is lost", Some(0));
    }

    #[test]
    fn ur_29_a_lost_stop_names_the_device() {
        // UR-29, C4: a stop that answers `lost` is published by `device_failed`, the one place the owners' refusals become the loss (the transmit side's calls reach the same line).
        let Second { mut rx, spy, core, time, events, .. } = second_stop_rig();
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        book(&core, ms(6), 1, Kind::Stop);
        rx.poll();
        spy.refuse_rx_stop(crate::DeviceError { lost: true, message: "test: scripted refusal".to_owned(), device: None, reached: true });
        end_quietly(&mut rx, &core, &time);
        assert_eq!(spy.seen("rx_stop"), 1, "the refused first stop is the call that found the loss");
        super::super::test_support::assert_one_device_lost(&core, &events, "device 0: test: scripted refusal", Some(0));
    }

    #[test]
    fn ur_26_a_failing_second_stop_is_the_stops_failure() {
        // UR-26 (S18d, S18e): the first stop passed and the second failed: the pair's last result is the stop's,
        // so the applied row and the chain follow the second.
        // One-line wrong change: the first stop's result kept as the stop's: the applied row appears and the chain is Off.
        for lost in [true, false] {
            let Second { mut rx, spy, core, time, events, clock, _guard } = second_stop_rig();
            let ms = |n: i64| core.ticks(n * 1_000_000);
            rx.receive(RxRecv::Overflow { out_of_sequence: false });
            assert!(rx.stream.as_ref().unwrap().pending == [Pending::Overrun], "lost {lost}");
            book(&core, ms(6), 1, Kind::Stop);
            rx.poll();
            spy.script_rx_stop(|result| result);
            spy.script_rx_stop(move |_| Err(crate::DeviceError { lost, message: "test: second stop".to_owned(), device: None, reached: true }));
            end_quietly(&mut rx, &core, &time);

            assert!(rx.stream.is_none(), "lost {lost}");
            assert_eq!(spy.seen("rx_stop"), 2, "lost {lost}");
            let applied = lock(&core.rec).applied.clone();
            assert_eq!(applied.iter().filter(|row| row["key"] == "rx_stop").count(), 0, "lost {lost}: the second stop's failure is the stop's: {applied:?}");
            let timing = lock(&core.rec).timing.clone();
            assert_eq!(timing.iter().filter(|row| row["what"] == "rx_stop_overrun_clear").count(), 1, "lost {lost}");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(6_000)))], "lost {lost}");
            let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
            let device_lost = delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count();
            let rejected: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::COMMAND_REJECTED).collect();
            let tails: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
            assert_eq!(tails.len(), 1, "lost {lost}: {delivered:?}");
            assert_tail(tails[0], &core, TimePoint::new(clock.domain, 1_000), RxOverflowCause::Overrun, 5_000);
            if lost {
                assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Lost, "lost {lost}");
                assert_eq!(device_lost, 1, "lost {lost}: {delivered:?}");
                assert!(rejected.is_empty(), "lost {lost}: a loss is no refusal: {delivered:?}");
            } else {
                assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Uncertain, "lost {lost}");
                assert_eq!(device_lost, 0, "lost {lost}: {delivered:?}");
                assert_eq!(rejected.len(), 1, "lost {lost}: {delivered:?}");
                assert_eq!(rejected[0].payload["kind"], "stop", "lost {lost}: {}", rejected[0].payload);
            }
        }
    }

    #[test]
    fn ur_29_a_loss_found_before_the_stop_of_an_overrun_stream_makes_no_stop_call() {
        // UR-29, UR-26 (S18f): a loss published before the stop ends the stream with no device call.
        // One-line wrong change: the stop is called even when the device is lost: `seen("rx_stop")` is 1.
        let Second { mut rx, spy, core, events, _guard, .. } = second_stop_rig();
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        assert!(rx.stream.as_ref().unwrap().pending == [Pending::Overrun], "the overrun is pending");
        core.device_lost(Some(0), "test: loss before the stop");
        rx.poll();
        // The poll itself ends the stream: its cut at the first sample not delivered takes `try_end`'s loss branch before any device call, so no quiet wait is needed.
        assert!(rx.stream.is_none(), "the loss ends the stream at the poll");
        assert_eq!(spy.seen("rx_stop"), 0, "the loss needs no stop call");
        // The loss branch ends the stream before any stop is booked: the gate alone would return `None` after the `rx_stop_untimed` row of a stop never made.
        assert!(!lock(&core.rec).timing.iter().any(|row| row["what"] == "rx_stop_untimed"), "no stop row for a stop never made: {:?}", lock(&core.rec).timing);
        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Lost);
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count(), 1, "{delivered:?}");
    }

    #[test]
    fn ur_29_a_loss_publication_waits_for_the_second_stop_in_the_device() {
        // UR-17, UR-29 (S18i): a loss the transmit async path publishes while the second stop is in
        // the device waits for it — the second stop is admitted under `device_gate`, which the
        // publication takes — so no device call follows a published loss. One-line wrong change: no
        // gate on the second stop: the loss publishes at once and "done" arrives before "waiting".
        let Second { mut rx, spy, core, time, events, _guard, .. } = second_stop_rig();
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        assert!(rx.stream.as_ref().unwrap().pending == [Pending::Overrun]);
        book(&core, ms(6), 1, Kind::Stop);
        rx.poll();

        let (events_tx, events_rx) = std::sync::mpsc::channel::<&'static str>();
        let waiting = std::sync::Mutex::new(events_tx.clone());
        super::super::test_support::probe(&core, "device_gate_waiting", move |_| {
            let _ = waiting.lock().unwrap().send("waiting");
        });
        let (handles, handled) = std::sync::mpsc::channel::<std::thread::JoinHandle<()>>();
        let hook_core = core.clone();
        spy.script_rx_stop(|result| result);
        spy.script_rx_stop(move |result| {
            let loss_core = hook_core.clone();
            let done = events_tx.clone();
            let handle = hook_core
                .device
                .host()
                .spawn("tx-async-loss", move || {
                    loss_core.device_lost(Some(0), "test: the transmit path loses the device");
                    let _ = done.send("done");
                })
                .expect("the loss thread");
            let _ = handles.send(handle);
            let event = events_rx.recv_timeout(Wall::from_secs(10)).expect("the loss thread's first event");
            assert_eq!(event, "waiting", "the loss publication waits for the second stop");
            assert!(!hook_core.is_lost(), "the loss is not published while the second stop is in the device");
            result
        });
        end_quietly(&mut rx, &core, &time);
        let handle = handled.recv_timeout(Wall::from_secs(10)).expect("the loss thread's handle");
        handle.join().unwrap();
        // The stop pair's own turn ended before the publication landed: the owner's next turn
        // reads the loss and loses the chain, as its run loop does.
        assert!(rx.stream.is_none());
        rx.turn();

        assert!(rx.stream.is_none());
        assert_eq!(spy.seen("rx_stop"), 2);
        assert!(core.is_lost());
        let calls = spy.log();
        let stops: Vec<usize> = calls.iter().enumerate().filter(|(_, call)| *call == "rx_stop 0 now").map(|(at, _)| at).collect();
        assert_eq!(stops.len(), 2, "{calls:?}");
        let mark = calls.iter().position(|call| call == "mark_lost").expect("the loss marks the device");
        assert!(stops[1] < mark, "the second stop precedes the mark: {calls:?}");
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count(), 1, "{delivered:?}");
        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Lost);
    }

    #[test]
    fn ur_29_a_loss_published_just_before_the_second_stop_s_gate_makes_no_call() {
        // UR-17, UR-29: a loss published after the second-stop branch read `!is_lost()` and before
        // the gate is taken makes no second call; the pair's `Ok` and the decision's clear row stand,
        // and the chain is lost. One-line wrong change: no second loss check under the gate — the
        // second call is made and `seen("rx_stop")` is 2.
        // 1 MS/s on the 200 MHz root: the `Stop` at 6 ms cuts at sample 6 000 (1 200 000 root
        // ticks ÷ 200); 1 000 samples were delivered, so the clock ends at 6 000 and the tail's
        // `lost` is 5 000 = 6 000 − 1 000.
        let Second { mut rx, spy, core, time, events, clock, _guard } = second_stop_rig();
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        assert!(rx.stream.as_ref().unwrap().pending == [Pending::Overrun]);
        book(&core, ms(6), 1, Kind::Stop);
        rx.poll();
        let hook_core = core.clone();
        super::super::test_support::probe(&core, "rx_stop_before_gate", move |_| hook_core.device_lost(Some(0), "test: lost before the gate"));
        end_quietly(&mut rx, &core, &time);

        assert!(rx.stream.is_none());
        assert_eq!(spy.seen("rx_stop"), 1, "the loss before the gate makes no second call");
        assert!(core.is_lost());
        assert_eq!(clocks(&core), [(0, Some(clock.instant(6_000)))], "the end cut was fixed before the call");
        let timing = lock(&core.rec).timing.clone();
        assert_eq!(timing.iter().filter(|row| row["what"] == "rx_stop_overrun_clear").count(), 1, "the decision to clear was made");
        let applied = lock(&core.rec).applied.clone();
        assert_eq!(applied.iter().filter(|row| row["key"] == "rx_stop").count(), 1, "{applied:?}");
        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Lost);
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count(), 1, "{delivered:?}");
        let tails: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
        assert_eq!(tails.len(), 1, "{delivered:?}");
        assert_tail(tails[0], &core, TimePoint::new(clock.domain, 1_000), RxOverflowCause::Overrun, 5_000);
    }

    #[test]
    fn ur_29_a_loss_publication_waits_for_the_first_stop_in_the_device() {
        // UR-29: a loss the transmit async path publishes while the first stop is in the
        // device waits for it — the stop is admitted under `device_gate`, which the
        // publication takes — so no device call follows a published loss. One-line wrong
        // change: no gate on the first stop: the loss publishes at once and "done" arrives
        // before "waiting".
        let Second { mut rx, spy, core, time, events, _guard, .. } = second_stop_rig();
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(6), 1, Kind::Stop);
        rx.poll();

        let (events_tx, events_rx) = std::sync::mpsc::channel::<&'static str>();
        let waiting = std::sync::Mutex::new(events_tx.clone());
        super::super::test_support::probe(&core, "device_gate_waiting", move |_| {
            let _ = waiting.lock().unwrap().send("waiting");
        });
        let (handles, handled) = std::sync::mpsc::channel::<std::thread::JoinHandle<()>>();
        let hook_core = core.clone();
        spy.script_rx_stop(move |result| {
            let loss_core = hook_core.clone();
            let done = events_tx.clone();
            let handle = hook_core
                .device
                .host()
                .spawn("tx-async-loss", move || {
                    loss_core.device_lost(Some(0), "test: the transmit path loses the device");
                    let _ = done.send("done");
                })
                .expect("the loss thread");
            let _ = handles.send(handle);
            let event = events_rx.recv_timeout(Wall::from_secs(10)).expect("the loss thread's first event");
            assert_eq!(event, "waiting", "the loss publication waits for the first stop");
            assert!(!hook_core.is_lost(), "the loss is not published while the first stop is in the device");
            result
        });
        end_quietly(&mut rx, &core, &time);
        let handle = handled.recv_timeout(Wall::from_secs(10)).expect("the loss thread's handle");
        handle.join().unwrap();
        // The stop's own turn ended before the publication landed: the owner's next turn
        // reads the loss and loses the chain, as its run loop does.
        rx.turn();

        assert!(rx.stream.is_none());
        assert_eq!(spy.seen("rx_stop"), 1, "an ordinary stream makes one stop");
        assert!(core.is_lost());
        let calls = spy.log();
        let stops: Vec<usize> = calls.iter().enumerate().filter(|(_, call)| *call == "rx_stop 0 now").map(|(at, _)| at).collect();
        assert_eq!(stops.len(), 1, "{calls:?}");
        let mark = calls.iter().position(|call| call == "mark_lost").expect("the loss marks the device");
        assert!(stops[0] < mark, "the stop precedes the mark: {calls:?}");
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count(), 1, "{delivered:?}");
        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Lost);
    }

    #[test]
    fn ur_29_a_loss_published_just_before_the_first_stop_s_gate_makes_no_call() {
        // UR-29: a loss published after `try_end` read `!is_lost()` and before the first
        // stop's gate is taken makes no stop call: no call, no `applied` row, the chain lost,
        // and the loss is no refusal. One-line wrong change: no gate on the first stop — the
        // stop is called.
        let Second { mut rx, spy, core, time, events, _guard, .. } = second_stop_rig();
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(6), 1, Kind::Stop);
        rx.poll();
        let hook_core = core.clone();
        super::super::test_support::probe(&core, "rx_first_stop_before_gate", move |_| hook_core.device_lost(Some(0), "test: lost before the first stop's gate"));
        end_quietly(&mut rx, &core, &time);

        assert!(core.is_lost(), "the pre-gate hook published the loss");
        assert_eq!(spy.seen("rx_stop"), 0, "the loss before the gate makes no call");
        let applied = lock(&core.rec).applied.clone();
        assert_eq!(applied.iter().filter(|row| row["key"] == "rx_stop").count(), 0, "no call, no applied row: {applied:?}");
        assert!(rx.stream.is_none());
        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Lost);
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count(), 1, "{delivered:?}");
        assert_eq!(delivered.iter().filter(|event| event.kind.as_str() == kinds::COMMAND_REJECTED).count(), 0, "{delivered:?}");
    }

    #[test]
    fn ur_29_a_loss_published_just_before_the_restart_start_s_gate_makes_no_call() {
        // UR-29: a missed start's restart is admitted under the device gate: a loss published
        // between the owner's check and the gate makes no start call, and the stream ends.
        // One-line wrong change: no gate on the restart — the call is made and
        // `seen("rx_start")` grows by one.
        let Second { mut rx, spy, core, events, _guard, .. } = second_stop_rig();
        let starts = spy.seen("rx_start");
        assert_eq!(starts, 1, "the stream's own timed start");
        let hook_core = core.clone();
        super::super::test_support::probe(&core, "rx_start_before_gate", move |_| hook_core.device_lost(Some(0), "test: lost before the restart's gate"));
        rx.receive(RxRecv::LateCommand);

        assert_eq!(spy.seen("rx_start"), starts, "the loss before the gate makes no restart call");
        assert!(core.is_lost(), "the pre-gate hook published the loss");
        assert!(rx.stream.is_none(), "the restart that was not made ends the stream");
        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Lost);
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count(), 1, "{delivered:?}");
    }

    #[test]
    fn ur_18_a_restart_packet_past_the_cut_is_dropped_and_the_tail_is_emitted_once() {
        // UR-18 (S5): 1 000 samples are delivered, an overrun is reported and a `Stop` at 6 ms
        // cuts the segment at sample 6 000 (1 MS/s on the 200 MHz root: 6 ms = 1 200 000 root
        // ticks ÷ 200 = 6 000). The device's next packet starts at 7 000, past the cut: it
        // delivers nothing, and the report no block carried is one tail at the first sample not
        // delivered, `lost` 5 000 = 6 000 − 1 000.
        let link = link();
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(samples(clock.instant(0), 1_000));
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        book(&core, ms(6), 1, Kind::Stop);
        rx.poll();
        rx.receive(samples(clock.instant(7_000), 2_000));

        assert!(rx.stream.is_none(), "the cut ends the stream");
        let kf = 1_000;
        let cut = 6_000;
        assert!(cut > kf);
        assert_eq!(lock(&core.rec).stats["rx_overflows"], 1);
        assert_eq!(received(&link), [(clock.domain, 0, 1_000)], "the prefix only: the packet past the cut publishes nothing");
        assert_eq!(clocks(&core), [(0, Some(clock.instant(cut)))]);
        let got = overflow_events(&events);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_tail(&got[0], &core, TimePoint::new(clock.domain, kf), RxOverflowCause::Overrun, 5_000);
    }

    #[test]
    fn ur_18_a_packet_across_the_cut_carries_the_event_and_no_tail_follows() {
        // UR-18 (S5b): the packet that contains the cut 6 000 is published up to it — [5 000,
        // 6 000) — and carries the overrun: `lost` 4 000 = 5 000 − 1 000 (the jump it skipped)
        // and `GAP_BEFORE | RESTARTED`. The report is spent with that event, so the end makes
        // no second one.
        let link = link();
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(samples(clock.instant(0), 1_000));
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        book(&core, ms(6), 1, Kind::Stop);
        rx.poll();
        rx.receive(samples(clock.instant(5_000), 2_000));

        assert!(rx.stream.is_none(), "the packet ends at the cut");
        let kf = 1_000;
        let cut = 6_000;
        assert!(cut > kf);
        assert_eq!(lock(&core.rec).stats["rx_overflows"], 1);
        let mut blocks = Vec::new();
        while let Some((block, _)) = link.receive() {
            blocks.push(block);
        }
        let shape: Vec<_> = blocks.iter().map(|block| (block.header().first_sample_time, block.header().len)).collect();
        assert_eq!(shape, [(TimePoint::new(clock.domain, 0), 1_000), (TimePoint::new(clock.domain, 5_000), 1_000)], "the prefix and the packet's part before the cut");
        assert!(blocks.iter().all(|block| block.header().first_sample_time.ticks_in(clock.domain).unwrap() < cut), "no block starts at or after the cut");
        let second = &blocks[1];
        assert_eq!((second.header().lost, second.header().flags), (Some(4_000), BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED), "5 000 − 1 000 samples skipped");
        let got = overflow_events(&events);
        assert_eq!(got.len(), 1, "one event for the block's loss, none from the tail: {got:?}");
        assert_tail(&got[0], &core, TimePoint::new(clock.domain, kf), RxOverflowCause::Overrun, 4_000);
    }

    #[test]
    fn ur_24_an_abort_in_the_gap_cuts_at_the_first_undelivered_sample() {
        // UR-18, UR-24 (S6u): with an overrun pending and no block since it, an abort ends the
        // stream at the first sample not delivered (1 000), so the gap is empty: no tail (a loss
        // of 0), the clock ends at 1 000 and the report is spent with no event. The three ways
        // the abort reaches uhd-rx are the same cut.
        for variant in ["a command alone", "booked as Provider::stop books it", "booked, then a packet"] {
            let link = link();
            let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            rx.receive(samples(clock.instant(0), 1_000));
            rx.receive(RxRecv::Overflow { out_of_sequence: false });
            assert_eq!(lock(&core.rec).stats["rx_overflows"], 1, "{variant}");
            if variant != "a command alone" {
                // As `Provider::stop(abort)` books it (UR-26).
                let now = core.now();
                let mut streams = lock(&core.streams);
                streams.stop = Some((now, StopMode::Abort));
                streams.end(&core, now, true, false);
                core.release_streams(streams);
                if variant == "booked, then a packet" {
                    // A packet in the gap, before uhd-rx reads the plan: nothing at or after 1 000 is published.
                    rx.receive(samples(clock.instant(3_000), 4_000));
                }
                rx.poll();
            }
            rx.command(RxCmd::Shutdown(StopMode::Abort));

            assert!(rx.stream.is_none(), "{variant}");
            let kf = 1_000;
            let cut = kf; // the abort cuts at the first sample not delivered, so the gap is empty
            assert_eq!(cut, kf, "{variant}: a loss of 0 is the one cut that cannot lie past the first sample not delivered");
            assert_eq!(received(&link), [(clock.domain, 0, 1_000)], "{variant}: the prefix only");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(cut)))], "{variant}");
            assert_eq!(lock(&core.rec).applied.iter().filter(|row| row["key"] == "rx_stop").count(), 1, "{variant}");
            let got = overflow_events(&events);
            assert!(got.is_empty(), "{variant}: a loss of 0 makes no tail: {got:?}");
        }
    }

    #[test]
    fn ur_18_an_orderly_stop_in_the_gap_emits_the_tail_to_its_cut() {
        // UR-18 (S6o): a `Stop` at 6 ms ends a stream that went silent past it; with an overrun
        // pending and no block after the 1 000th sample, the tail reports the gap to the cut:
        // `lost` 5 000 = 6 000 − 1 000.
        let link = link();
        let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(samples(clock.instant(0), 1_000));
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        book(&core, ms(6), 1, Kind::Stop);
        rx.poll();
        // Past the cut and quiet for longer than the quiet span: the owner ends the stream.
        end_quietly(&mut rx, &core, &time);

        assert!(rx.stream.is_none());
        let kf = 1_000;
        let cut = 6_000;
        assert!(cut > kf);
        assert_eq!(lock(&core.rec).stats["rx_overflows"], 1);
        assert_eq!(received(&link), [(clock.domain, 0, 1_000)]);
        assert_eq!(clocks(&core), [(0, Some(clock.instant(cut)))]);
        let got = overflow_events(&events);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_tail(&got[0], &core, TimePoint::new(clock.domain, kf), RxOverflowCause::Overrun, 5_000);
    }

    #[test]
    fn ur_29_a_loss_in_a_gap_emits_the_tail_to_the_loss() {
        // UR-18, UR-29 (S7): the loss at 6 ms books the stream's end at sample 6 000 (6 ms =
        // 1 200 000 root ticks ÷ 200); uhd-rx ends it there, and the pending overrun's tail
        // reports the gap to that end: `lost` 5 000 = 6 000 − 1 000.
        let link = link();
        let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(samples(clock.instant(0), 1_000));
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        time.advance_to(core.at(ms(6))).unwrap();
        core.device_lost(Some(0), "test");
        time.advance_to(core.at(ms(7))).unwrap();
        rx.finish();

        assert!(rx.stream.is_none());
        let kf = 1_000;
        let cut = 6_000;
        assert!(cut > kf);
        assert_eq!(lock(&core.rec).stats["rx_overflows"], 1);
        assert_eq!(received(&link), [(clock.domain, 0, 1_000)]);
        assert_eq!(clocks(&core), [(0, Some(clock.instant(cut)))]);
        // One drain holds both: the loss's DEVICE_LOST and the tail.
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        let lost: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).collect();
        assert_eq!(lost.len(), 1, "{delivered:?}");
        let tails: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
        assert_eq!(tails.len(), 1, "{delivered:?}");
        assert_tail(tails[0], &core, TimePoint::new(clock.domain, kf), RxOverflowCause::Overrun, 5_000);
    }

    #[test]
    fn ur_29_a_loss_then_a_policy_abort_in_the_gap_keeps_the_tail() {
        // UR-18, UR-29 (S7c): the loss at 6 ms books the end at 6 000; the abort `Provider::stop`
        // reads afterwards lowers the chain's cut to the first sample not delivered (1 000), but
        // the plan's cut stands (RM-17): the tail reports the loss's cut, `lost` 5 000, and the
        // clock ends at 6 000, not at 1 000.
        let link = link();
        let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(samples(clock.instant(0), 1_000));
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        time.advance_to(core.at(ms(6))).unwrap();
        core.device_lost(Some(0), "test");
        rx.command(RxCmd::Shutdown(StopMode::Abort));

        assert!(rx.stream.is_none());
        let kf = 1_000;
        let cut = 6_000;
        assert!(cut > kf);
        assert_eq!(lock(&core.rec).stats["rx_overflows"], 1);
        assert_eq!(received(&link), [(clock.domain, 0, 1_000)]);
        assert_eq!(clocks(&core), [(0, Some(clock.instant(cut)))], "the loss's cut, not the abort's");
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        let lost: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).collect();
        assert_eq!(lost.len(), 1, "{delivered:?}");
        let tails: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
        assert_eq!(tails.len(), 1, "one tail, no second event: {delivered:?}");
        assert_tail(tails[0], &core, TimePoint::new(clock.domain, kf), RxOverflowCause::Overrun, 5_000);
    }

    #[test]
    fn ur_18_a_sequence_error_cut_inside_its_skip_emits_the_tail_to_the_cut() {
        // UR-18 (S8a): a sequence error's skip, then a `Stop` at 2 ms — 1 000 samples past the
        // first not delivered and less than a block: the tail is the sequence's, from 1 000 to
        // the cut 2 000, `lost` 1 000 = 2 000 − 1 000.
        let link = link();
        let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(samples(clock.instant(0), 1_000));
        rx.receive(RxRecv::Overflow { out_of_sequence: true });
        book(&core, ms(2), 1, Kind::Stop);
        rx.poll();
        end_quietly(&mut rx, &core, &time);

        assert!(rx.stream.is_none());
        let kf = 1_000;
        let cut = 2_000;
        assert!(cut > kf);
        assert_eq!(lock(&core.rec).stats["rx_overflows"], 1);
        assert_eq!(received(&link), [(clock.domain, 0, 1_000)]);
        assert_eq!(clocks(&core), [(0, Some(clock.instant(cut)))]);
        let got = overflow_events(&events);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_tail(&got[0], &core, TimePoint::new(clock.domain, kf), RxOverflowCause::Sequence, 1_000);
    }

    #[test]
    fn ur_18_a_tail_names_the_overrun_over_the_sequence_error() {
        // UR-18 (S8b): both loss reports reach one cut at 6 ms with no block between; the tail
        // is one event and names the overrun, whatever the reports' arrival order.
        for reports in
            [[RxRecv::Overflow { out_of_sequence: true }, RxRecv::Overflow { out_of_sequence: false }], [RxRecv::Overflow { out_of_sequence: false }, RxRecv::Overflow { out_of_sequence: true }]]
        {
            let order: Vec<bool> = reports.iter().map(|report| matches!(report, RxRecv::Overflow { out_of_sequence: true })).collect();
            let link = link();
            let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            let ms = |n: i64| core.ticks(n * 1_000_000);
            rx.receive(samples(clock.instant(0), 1_000));
            for report in reports {
                rx.receive(report);
            }
            assert_eq!(rx.stream.as_ref().unwrap().pending.len(), 2, "{order:?}: both reports are pending");
            assert_eq!(lock(&core.rec).stats["rx_overflows"], 2, "{order:?}");
            book(&core, ms(6), 1, Kind::Stop);
            rx.poll();
            end_quietly(&mut rx, &core, &time);

            assert!(rx.stream.is_none(), "{order:?}");
            let kf = 1_000;
            let cut = 6_000;
            assert!(cut > kf);
            assert_eq!(received(&link), [(clock.domain, 0, 1_000)], "{order:?}");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(cut)))], "{order:?}");
            let got = overflow_events(&events);
            assert_eq!(got.len(), 1, "{order:?}: {got:?}");
            assert_tail(&got[0], &core, TimePoint::new(clock.domain, kf), RxOverflowCause::Overrun, 5_000);
        }
    }

    #[test]
    fn ur_18_two_overflows_then_a_cut_report_one_tail() {
        // UR-18 (S8c): a repeated overrun is the same pending report, so the tail is one event
        // at the cut's distance, `lost` 5 000 = 6 000 − 1 000 — not a sum of the reports and not
        // a doubled count. A report does not move the first sample not delivered.
        let link = link();
        let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(samples(clock.instant(0), 1_000));
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        assert_eq!(rx.stream.as_ref().unwrap().expected, 1_000, "an overflow does not move the first sample not delivered");
        assert_eq!(lock(&core.rec).stats["rx_overflows"], 2);
        book(&core, ms(6), 1, Kind::Stop);
        rx.poll();
        end_quietly(&mut rx, &core, &time);

        assert!(rx.stream.is_none());
        let kf = 1_000;
        let cut = 6_000;
        assert!(cut > kf);
        assert_eq!(received(&link), [(clock.domain, 0, 1_000)]);
        assert_eq!(clocks(&core), [(0, Some(clock.instant(cut)))]);
        let got = overflow_events(&events);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_tail(&got[0], &core, TimePoint::new(clock.domain, kf), RxOverflowCause::Overrun, 5_000);
    }

    #[test]
    fn ur_18_a_tail_with_no_block_published_is_stamped_in_the_primary_root() {
        // UR-18, RM-11 (ROOT): no block was ever published, so the segment's SampleClock is
        // never registered and there is no clock record; the tail is stamped in the primary root
        // at the clock's origin (sample 0, root tick 0), and `lost` counts from sample 0: the
        // cut at 6 ms is sample 6 000, so `lost` 6 000 = 6 000 − 0.
        let link = link();
        let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        book(&core, ms(6), 1, Kind::Stop);
        rx.poll();
        end_quietly(&mut rx, &core, &time);

        assert!(rx.stream.is_none());
        let kf = 0;
        let cut = 6_000;
        assert!(cut > kf);
        assert_eq!(lock(&core.rec).stats["rx_overflows"], 1);
        assert!(received(&link).is_empty(), "no block was published");
        assert!(clocks(&core).is_empty(), "no clock was registered");
        let got = overflow_events(&events);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_tail(&got[0], &core, core.at(clock.instant(0)), RxOverflowCause::Overrun, 6_000);
    }

    #[test]
    fn ur_18_a_silent_end_with_no_report_makes_no_tail() {
        // UR-18 (S16d, m2): the stream ends at the cut 5 000 samples after the first not
        // delivered (the clock ends at 6 000), and with no report pending the gap makes no
        // event: a tail is a pending loss, not every gap.
        let link = link();
        let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(samples(clock.instant(0), 1_000));
        book(&core, ms(6), 1, Kind::Stop);
        rx.poll();
        end_quietly(&mut rx, &core, &time);

        assert!(rx.stream.is_none());
        let kf = 1_000;
        let cut = 6_000;
        assert!(cut > kf, "a positive distance to the cut");
        assert_eq!(lock(&core.rec).stats.get("rx_overflows").copied().unwrap_or(0), 0);
        assert_eq!(received(&link), [(clock.domain, 0, 1_000)]);
        assert_eq!(clocks(&core), [(0, Some(clock.instant(cut)))]);
        let got = overflow_events(&events);
        assert!(got.is_empty(), "no report, no tail: {got:?}");
    }

    #[test]
    fn ur_19_an_alignment_report_with_no_following_block_makes_no_event_and_no_tail() {
        // UR-18, UR-19 (S17): an alignment report is no loss (RM-17), and the ALIGNMENT_ERROR is
        // the block's own: with the stream cut at 6 ms and no block after it, neither event is
        // made and the clock ends cleanly at 6 000.
        let link = link();
        let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(samples(clock.instant(0), 1_000));
        rx.receive(RxRecv::Alignment);
        book(&core, ms(6), 1, Kind::Stop);
        rx.poll();
        end_quietly(&mut rx, &core, &time);

        assert!(rx.stream.is_none());
        let kf = 1_000;
        let cut = 6_000;
        assert!(cut > kf);
        assert_eq!(lock(&core.rec).stats.get("rx_overflows").copied().unwrap_or(0), 0);
        assert_eq!(received(&link), [(clock.domain, 0, 1_000)]);
        assert_eq!(clocks(&core), [(0, Some(clock.instant(cut)))]);
        // One drain holds both: the alignment report and the absence of a tail.
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        let overflows: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
        assert!(overflows.is_empty(), "{delivered:?}");
        let alignments: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::ALIGNMENT_ERROR).collect();
        assert!(alignments.is_empty(), "{delivered:?}");
    }

    #[test]
    fn ur_29_a_loss_takes_effect_before_a_change_at_its_instant() {
        // RM-25: a loss counts as received with the faults, at the Run's start: a change booked
        // earlier at the loss's instant takes effect after it, so the loss cuts the running
        // segment, floored at the first sample uhd-rx has not delivered (RM-16), and the
        // change's cut never applies.
        let (core, _, time, _) = super::super::test_support::rig_with_links(vec![link()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        rx.receive(samples(clock.instant(0), 12_000));
        book(&core, ms(10), 1, Kind::Stop);
        time.advance_to(core.at(ms(10))).unwrap();
        core.device_lost(Some(0), "test");
        let planned: Vec<_> = lock(&core.streams).planned(stream_key(Dir::Rx, 0)).iter().map(|p| (p.segment.origin, p.segment.cut)).collect();
        assert_eq!(planned, [(0, Some(12_000))]);
    }

    #[test]
    fn ur_26_an_end_takes_delivered_only_from_the_segment_it_cuts() {
        // RM-16: an end carries the first sample uhd-rx has not delivered only when uhd-rx's
        // segment still runs at the end. A `Stop` at 10 ms cuts the stream at sample 10 000;
        // an abort at 12 ms, with 9 000 delivered, leaves that cut and plans no segment after
        // it — not the next segment cut at the previous one's sample index.
        let (core, _, time, _) = super::super::test_support::rig_with_links(vec![link()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(10), 1, Kind::Stop);
        book(&core, ms(11), 2, Kind::Start { bound: None });
        rx.poll();
        rx.receive(samples(clock.instant(0), 9_000));
        time.advance_to(core.at(ms(12))).unwrap();
        crate::provider::test_support::end_streams(&core, ms(12), true, false);
        let planned: Vec<_> = lock(&core.streams).planned(stream_key(Dir::Rx, 0)).iter().map(|p| (p.segment.origin, p.segment.cut)).collect();
        assert_eq!(planned, [(0, Some(10_000))]);
    }

    #[test]
    fn ur_26_an_abort_stops_a_queued_start_when_uhd_rx_reads_the_plan() {
        // UR-26, RM-16 (#67): under `abort`, a segment whose timed start uhd-rx has queued and
        // whose origin has not passed is stopped when uhd-rx reads the plan, once; its shutdown
        // stops nothing again; it has no sample, so no clock.
        let (core, device, time, _) = super::super::test_support::rig_with_links(vec![link()]);
        let (mut rx, clock) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        plan(&core, &[(0, Some(10_000), None), (ms(65), None, Some(1))]);
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.begin());
        time.advance_to(core.at(ms(20))).unwrap();
        {
            let mut streams = lock(&core.streams);
            streams.stop = Some((ms(20), StopMode::Abort));
            streams.end(&core, ms(20), true, false);
            core.release_streams(streams);
        }
        rx.poll();
        let stops = || device.calls().iter().filter(|c| c.starts_with("rx_stop ")).count();
        assert!(rx.stream.is_none());
        assert_eq!(stops(), 2, "the first stream's and the queued start's");
        rx.command(RxCmd::Shutdown(StopMode::Abort));
        assert_eq!(stops(), 2, "the shutdown stops nothing again");
        assert_eq!(clocks(&core), [(0, Some(clock.instant(10_000)))]);
    }

    #[test]
    fn ur_26_uhd_rx_aborts_when_its_provider_is_gone() {
        // RM-16: with its command channel gone and no Provider::stop, uhd-rx aborts at the first
        // sample not yet delivered, shortening a future planned Stop and ending its clock there.
        let (core, device, _, _) = super::super::test_support::rig_with_links(vec![link()]);
        let (mut rx, clock) = rx(&core, 1);
        book(&core, clock.instant(1_000), 1, Kind::Stop);
        rx.receive(samples(clock.instant(0), 300));
        let (to_rx, cmds) = std::sync::mpsc::channel();
        drop(to_rx);
        rx.cmds = cmds;
        rx.poll();
        assert_eq!(core.rx_chain[0].lock().terminate(), Some(StopMode::Abort));
        assert!(rx.stream.is_none());
        assert_eq!(clocks(&core), [(0, Some(clock.instant(300)))]);
        assert_eq!(device.calls().iter().filter(|c| c.starts_with("rx_stop ")).count(), 1);
    }

    #[test]
    fn ur_17_a_request_ends_at_the_pending_cut() {
        // UR-17: uhd-rx asks the device for no more than up to a pending cut.
        let (core, _, _, _) = super::super::test_support::rig_with_links(vec![link()]);
        let (mut rx, clock) = rx(&core, 1);
        plan(&core, &[(0, Some(1_000), None)]);
        rx.poll();
        assert_eq!(rx.recv_len(), 1_000.min(core.block_len));
        rx.receive(samples(clock.instant(0), 300));
        assert_eq!(rx.recv_len(), 700.min(core.block_len));
    }

    #[test]
    fn ur_25_largest_aligned_cut_is_safe_in_rx_owner() {
        let (core, _, _, _) = super::super::test_support::rig();
        let (mut rx, _) = rx(&core, 1);
        plan(&core, &[(0, Some(i64::MAX.div_euclid(200)), None)]);
        rx.poll();
        assert_eq!(rx.recv_len(), core.block_len);
        // UR-17 (a): a cut booked far ahead leaves the wait at one wait (5 ms with the packet unknown), not at the 100 ms cap.
        assert_eq!(rx.recv_timeout(), Wall::from_millis(5));
        rx.receive(crate::device::RxRecv::Timeout);
        assert!(rx.stream.is_some());
    }

    #[test]
    fn ur_25_a_stream_silent_before_e1_switches_before_e2() {
        // UR-25 (design note 37): a stream silent before its cut is stopped at the cut and its
        // successor begun before its origin. The receive wait is bounded by the cut and its
        // quiet span, not by the 100 ms timeout that would carry the switch past e2. On the
        // controlled clock: the last block and the cut are fixed instants.
        let (core, device, time, _) =
            super::super::test_support::rig_with(crate::device::FakeConfig { faults: vec![crate::device::FakeFault::Silence(Wall::ZERO)], ..Default::default() }, vec![link()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.host = crate::host::HostClock::manual();
        let ms = |n: i64| core.ticks(n * 1_000_000);
        // Segment A ends at e1 = 10 ms; segment B, the switch, starts a receive start lead later.
        plan(&core, &[(0, Some(10_000), None), (ms(60), None, Some(1))]);
        rx.poll();
        rx.receive(samples(clock.instant(0), 5_000));
        // Silent from 5 ms: at the cut, the wait is no longer than to the cut plus its span.
        time.advance_to(core.at(ms(10))).unwrap();
        rx.poll();
        assert!(rx.stream.is_some(), "the stream runs up to its cut");
        // `recv_timeout` is cut + quiet span - now: a 2 000-sample block at 1 MS/s and the 3 ms
        // allowance are 5 ms, so from the 10 ms cut it is 5 ms, not the 100 ms default that
        // would carry the switch past e2 = 60 ms.
        assert_eq!(rx.recv_timeout(), Wall::from_millis(5), "the wait ends at the cut plus its span");
        // Advance the owner's controlled host clock rather than subtracting from real time.
        rx.host.advance_for_test(Wall::from_millis(6));
        rx.last_samples = Wall::ZERO;
        time.advance_to(core.at(ms(15))).unwrap();
        // Past the cut plus its span the wait floors at 1 ms (UHD truncates the timeout to
        // whole milliseconds), and the receive call is given exactly that.
        assert_eq!(rx.recv_timeout(), Wall::from_millis(1), "the wait floors at 1 ms");
        assert_eq!(rx.turn(), Turn::Busy);
        assert_eq!(device.min_recv_timeout(), Wall::from_millis(1), "the bounded wait reaches rx_recv");
        assert!(rx.stream.is_none(), "a stream silent past its cut is ended");
        let applied = lock(&core.rec).applied.clone();
        let stops: Vec<_> = applied.iter().filter(|r| r["key"] == "rx_stop").collect();
        assert_eq!(stops.len(), 1, "the silent stream's stop is recorded: {applied:?}");
        assert_eq!(stops[0]["at"]["ticks"].as_i64(), Some(ms(10)), "{:?}", stops[0]);
        assert_eq!(clocks(&core), [(0, Some(clock.instant(10_000)))], "its clock ends at the cut");
        // The successor begins before its origin, its timed start at that origin. Its
        // acceptance by the device is not this property's: the owner's switch is.
        assert!(rx.begin(), "the switch begins");
        let timing = lock(&core.rec).timing.clone();
        let switch = timing.iter().find(|r| r["what"] == "rx_segment").unwrap_or_else(|| panic!("no switch: {timing:?}"));
        assert_eq!(switch["origin"].as_i64(), Some(ms(60)), "{switch}");
        assert_eq!(switch["at"].as_i64(), Some(ms(15)), "{switch}");
        assert!(device.calls().iter().any(|c| *c == format!("rx_start 0 {}", ms(60))), "{:?}", device.calls());
    }

    // ------------------------------------------------------------ 4b-2c: a surviving restart (UR-17, S13)

    #[test]
    fn ur_17_a_restart_that_overtakes_the_stop_is_cleared_by_the_second_stop() {
        // UR-17, UR-18 (S13a): the fake's overrun leaves UHD's restart START queued; the stop that overtakes it
        // leaves the stream running from the restart, so the owner's second stop clears it. Without that stop the
        // successor's start is queued behind the survivor (the device's next samples are 140 ms away) and its first
        // block never arrives. One-line wrong change: no second stop: the log lacks the second `rx_stop` and the
        // successor's first block never arrives.
        let link = link();
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig {
            clock: crate::ClockMode::Manual,
            faults: vec![crate::device::FakeFault::Overflow(Wall::ZERO), crate::device::FakeFault::RestartOvertakesStop],
            ..crate::device::FakeConfig::default()
        }));
        let (core, time, events) = super::super::test_support::rig_on(device.clone(), vec![link.clone()], 2_000);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut rx, clock) = rx(&core, 1);
        // The module's own host clock, moved by the test: the device's is held for `device_at`.
        rx.host = crate::host::HostClock::manual();
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let restart = crate::device::restart_from(0, 0, 1_000_000); // The overrun's restart, whole samples, after the 5 ms wait of a 2 000-sample block (packet unknown).
        assert_eq!(rx.turn(), Turn::Busy);
        // The overrun came from the fake's own `rx_recv`, which armed the knob.
        assert!(rx.stream.as_ref().unwrap().pending == [Pending::Overrun], "the overrun is pending");
        assert_eq!(lock(&core.rec).stats["rx_overflows"], 1);
        assert_eq!(rx.stream.as_ref().unwrap().expected, 0, "nothing was delivered: the fault fires at the first call");
        assert!(!device.calls().iter().any(|call| call.starts_with("rx_stop")), "{:?}", device.calls());

        book(&core, ms(10), 1, Kind::Stop);
        book(&core, ms(10), 2, Kind::Start { bound: None });
        rx.poll();
        let origin = lock(&core.streams).planned(stream_key(Dir::Rx, 0))[1].segment.origin;
        assert_eq!(origin, ms(10) + 400_000 + core.ticks(3_000_000) + core.ticks(10_000_000), "the successor's origin: the cut, one 2 000-sample call, the allowance and the lead");
        assert_eq!(origin, ms(25));
        assert!(origin < restart, "the successor's origin is before the survivor's next sample at {restart}: without the second stop its start would be queued behind it");
        // The old stream is silent past its cut: the owner ends it at the cut once it has been quiet for the span.
        super::super::test_support::device_at(&core, &time, &device, ms(15));
        rx.host.advance_for_test(Wall::from_millis(6));
        rx.last_samples = Wall::ZERO;
        let mut turns = 0;
        while rx.stream.is_some() {
            assert!(turns < 10, "the old stream did not end in 10 turns");
            turns += 1;
            rx.turn();
        }
        // 1. The first stop left the restart running; the second cleared it.
        assert!(rx.begin(), "the successor begins");
        let calls = device.calls();
        let first_stop = calls.iter().position(|call| call == "rx_stop 0 now").expect("the first stop");
        let next_start = calls[first_stop..].iter().position(|call| call.starts_with("rx_start")).map(|at| first_stop + at).expect("the successor's start");
        // The window also holds the successor's own configure (`apply rx 0 …`); the stops in it are the pair.
        let stops_in_window: Vec<_> = calls[first_stop..next_start].iter().filter(|call| call.starts_with("rx_stop") || call.starts_with("rx_restart_survived")).cloned().collect();
        assert_eq!(stops_in_window, ["rx_stop 0 now", "rx_restart_survived 0", "rx_stop 0 now"], "the first stop's survivor and the second's clear: {calls:?}");
        // 2. One applied stop at the cut; one untimed stop and one overrun clear.
        let applied = lock(&core.rec).applied.clone();
        let stops: Vec<_> = applied.iter().filter(|row| row["key"] == "rx_stop").collect();
        assert_eq!(stops.len(), 1, "{applied:?}");
        assert_eq!(stops[0]["at"]["ticks"].as_i64(), Some(clock.instant(10_000)), "{stops:?}");
        let timing = lock(&core.rec).timing.clone();
        assert_eq!(timing.iter().filter(|row| row["what"] == "rx_stop_untimed").count(), 1);
        assert_eq!(timing.iter().filter(|row| row["what"] == "rx_stop_overrun_clear").count(), 1);
        // 3. No block was published, so no clock was registered: the tail is in the primary root at the origin.
        assert!(clocks(&core).is_empty(), "no block was published");
        let got = overflow_events(&events);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_tail(&got[0], &core, core.at(clock.instant(0)), RxOverflowCause::Overrun, 10_000);
        // 4. The successor's start, and its first block at its own index 0.
        assert!(device.calls().contains(&format!("rx_start 0 {origin}")), "the successor's start: {:?}", device.calls());
        super::super::test_support::device_at(&core, &time, &device, origin + ms(5));
        let mut turns = 0;
        let mut blocks = Vec::new();
        while blocks.is_empty() {
            assert!(turns < 10, "the successor's first block did not arrive in 10 turns");
            turns += 1;
            assert_eq!(rx.turn(), Turn::Busy, "turn {turns}");
            blocks = std::iter::from_fn(|| link.receive().map(|(block, _)| block)).collect();
        }
        let successor = rx.stream.as_ref().expect("the successor").clock.domain;
        assert_eq!(blocks.len(), 1, "one block: the successor's first");
        assert_eq!(blocks[0].header().first_sample_time, TimePoint::new(successor, 0), "the successor's first sample is its own 0");
        assert_eq!(blocks[0].header().flags, BlockFlags::NONE);
        assert_eq!(lock(&core.rec).stats.get("rx_before_origin").copied().unwrap_or(0), 0);
    }

    #[test]
    fn ur_17_a_restart_that_overtakes_an_abort_or_a_two_channel_stop_is_cleared_by_the_second_stop() {
        // UR-17 (S13b): the same survivor under an abort (one and two channels) and an orderly Stop of two
        // channels; the stop pair is the streamer's, not one per channel. One-line wrong change: no second stop:
        // the log lacks the second `rx_stop` and the device is not clear.
        for (case, channels, abort) in [("abort, one channel", 1usize, true), ("orderly stop, two channels", 2, false), ("abort, two channels", 2, true)] {
            let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig {
                clock: crate::ClockMode::Manual,
                faults: vec![crate::device::FakeFault::Overflow(Wall::ZERO), crate::device::FakeFault::RestartOvertakesStop],
                ..crate::device::FakeConfig::default()
            }));
            let (core, time, _events) = super::super::test_support::rig_on(device.clone(), vec![link()], 2_000);
            let _guard = super::super::test_support::clock_guard(&device.host());
            super::super::test_support::device_at(&core, &time, &device, 0);
            let (mut rx, _clock) = rx(&core, channels);
            rx.host = crate::host::HostClock::manual();
            let ms = |n: i64| core.ticks(n * 1_000_000);
            let restart = crate::device::restart_from(0, 0, 1_000_000);
            assert_eq!(rx.turn(), Turn::Busy, "{case}");
            assert!(rx.stream.as_ref().unwrap().pending == [Pending::Overrun], "{case}: the overrun is pending");
            assert_eq!(lock(&core.rec).stats["rx_overflows"], 1, "{case}");
            assert_eq!(rx.stream.as_ref().unwrap().expected, 0, "{case}: nothing was delivered: the fault fires at the first call");
            assert!(!device.calls().iter().any(|call| call.starts_with("rx_stop")), "{case}: {:?}", device.calls());
            if abort {
                rx.command(RxCmd::Shutdown(StopMode::Abort));
            } else {
                book(&core, ms(10), 1, Kind::Stop);
                rx.poll();
                super::super::test_support::device_at(&core, &time, &device, ms(15));
                rx.host.advance_for_test(Wall::from_millis(6));
                rx.last_samples = Wall::ZERO;
                let mut turns = 0;
                while rx.stream.is_some() {
                    assert!(turns < 10, "{case}: the old stream did not end in 10 turns");
                    turns += 1;
                    rx.turn();
                }
            }
            assert!(rx.stream.is_none(), "{case}");
            let calls = device.calls();
            let first_stop = calls.iter().position(|call| call == "rx_stop 0 now").expect("the first stop");
            let end = calls[first_stop..].iter().position(|call| call.starts_with("rx_start")).map_or(calls.len(), |at| first_stop + at);
            assert_eq!(&calls[first_stop..end], ["rx_stop 0 now", "rx_restart_survived 0", "rx_stop 0 now"], "{case}: one survivor and one clear for the streamer: {calls:?}");
            let applied = lock(&core.rec).applied.clone();
            assert_eq!(applied.iter().filter(|row| row["key"] == "rx_stop").count(), 1, "{case}: {applied:?}");
            // A surviving restart would deliver from `restart`; a cleared one leaves the stream stopped.
            super::super::test_support::device_at(&core, &time, &device, restart + ms(1));
            assert_eq!(device.rx_recv(0, 2_000, Wall::from_millis(1), false), RxRecv::Timeout, "{case}: a surviving restart would deliver from {restart}");
        }
    }

    #[test]
    fn ur_17_a_gated_overrun_arms_the_successor_s_second_stop() {
        // UR-18 (S13d): the successor's first call reads an overrun from before its origin — the previous stream's —
        // and the gate drops it; UHD has still queued a restart for it, so the successor's stop leaves it running
        // unless the stream stops once more. The control rows (a sequence error, an alignment, a bad packet) ask UHD
        // for no restart, so they make one stop.
        // One-line wrong change: the gate does not arm: the list lacks the second stop and the device keeps streaming.
        // One-line wrong change for the control rows: the gate arms for every gated class: the control rows show a second stop.
        for (case, faults, stop) in [
            ("an abort", vec![crate::device::FakeFault::Overflow(Wall::from_millis(20)), crate::device::FakeFault::RestartOvertakesStop], "abort"),
            ("the plan drops the successor", vec![crate::device::FakeFault::Overflow(Wall::from_millis(20)), crate::device::FakeFault::RestartOvertakesStop], "plan"),
            ("a gated sequence error", Vec::new(), "sequence"),
            ("a gated alignment", Vec::new(), "alignment"),
            ("a gated bad packet", Vec::new(), "badpacket"),
        ] {
            let origin = lock_ticks(25);
            let restart = origin + crate::device::restart_from(0, 0, 1_000_000); // the scripted fault fires at B's cursor, which is its origin
            let mut q = queued(origin, faults);
            let armed = matches!(stop, "abort" | "plan");
            match stop {
                // A's cut is 10 ms and it reads no device sample after it; the fault at 20 ms is between A's cut and
                // B's origin, so B's first call is where the fake fires it.
                "abort" | "plan" => assert_eq!(q.rx.turn(), Turn::Busy, "{case}: one receive that is a gate, not a wait"),
                "sequence" => q.rx.receive(RxRecv::Overflow { out_of_sequence: true }),
                "alignment" => q.rx.receive(RxRecv::Alignment),
                _ => q.rx.receive(RxRecv::BadPacket),
            }
            // Before the stop: the report reached the gate, nothing carried it, and the stream is armed for one more stop.
            // The gate counts a loss; an alignment is not one and never sets the stat: 0 for that row, 1 for the others.
            assert_eq!(lock(&q.core.rec).stats.get("rx_overflows").copied().unwrap_or(0), if stop == "alignment" { 0 } else { 1 }, "{case}");
            let gate: Vec<_> = lock(&q.core.rec).timing.iter().filter(|row| row["what"] == "rx_report_before_origin").cloned().collect();
            assert_eq!(gate.len(), 1, "{case}: {gate:?}");
            assert!(q.rx.stream.as_ref().unwrap().pending.is_empty(), "{case}: the gated report enters nothing pending");
            assert_eq!(q.rx.stream.as_ref().unwrap().stale_overrun, armed, "{case}");
            assert!(overflow_events(&q.events).is_empty(), "{case}: a gated report makes no event");
            assert!(q.after_start(origin).is_empty(), "{case}: no stop yet since B began");
            match stop {
                "abort" => q.rx.command(RxCmd::Shutdown(StopMode::Abort)),
                "plan" => {
                    plan(&q.core, &[(0, Some(10_000), None)]);
                    q.rx.poll();
                }
                _ => q.rx.command(RxCmd::Shutdown(StopMode::Abort)),
            }
            assert!(q.rx.stream.is_none(), "{case}");
            let expected = if armed { vec!["rx_stop 0 now".to_owned(), "rx_restart_survived 0".to_owned(), "rx_stop 0 now".to_owned()] } else { vec!["rx_stop 0 now".to_owned()] };
            assert_eq!(q.after_start(origin), expected, "{case}: {:?}", q.device.calls());
            let applied = lock(&q.core.rec).applied.clone();
            assert_eq!(applied.iter().filter(|row| row["key"] == "rx_stop").count(), 2, "{case}: A's and B's: {applied:?}");
            // A's stop had no overrun pending and B's report made no tail: only B's second stop writes a clear row.
            let clear = lock(&q.core.rec).timing.iter().filter(|row| row["what"] == "rx_stop_overrun_clear").count();
            assert_eq!(clear, if armed { 1 } else { 0 }, "{case}");
            assert!(overflow_events(&q.events).is_empty(), "{case}: the gated report makes no tail");
            super::super::test_support::device_at(&q.core, &q.time, &q.device, restart + lock_ticks(1));
            assert_eq!(q.device.rx_recv(0, 2_000, Wall::from_millis(1), false), RxRecv::Timeout, "{case}: a survivor would deliver from {restart}");
        }
    }

    #[test]
    fn ur_17_a_block_ends_the_successor_s_gated_arming() {
        // UR-18 (S13d): the gated overrun arms the successor's end only until it publishes a block; the block carries no
        // flag and clears the arming, so the stream's end stops once.
        // One-line wrong change: the block does not clear the arming: `stale_overrun` stays set and the end stops twice.
        let origin = lock_ticks(25);
        let mut q = queued(origin, Vec::new());
        q.rx.receive(RxRecv::Overflow { out_of_sequence: false }); // 0 < the origin: the gate drops it.
        assert!(q.rx.stream.as_ref().unwrap().stale_overrun, "the gated overrun arms the end");
        assert!(q.rx.stream.as_ref().unwrap().pending.is_empty(), "a gated report enters nothing pending");
        super::super::test_support::device_at(&q.core, &q.time, &q.device, origin + lock_ticks(3));
        q.rx.receive(samples(origin, 2_000));
        let domain = q.rx.stream.as_ref().unwrap().clock.domain;
        let mut blocks = Vec::new();
        while let Some((block, _)) = q.link.receive() {
            blocks.push(block);
        }
        assert_eq!(blocks.len(), 2, "A's block and B's: {:?}", received(&q.link));
        let b = &blocks[1];
        assert_eq!((b.header().first_sample_time, b.header().len, b.header().flags), (TimePoint::new(domain, 0), 2_000, BlockFlags::NONE), "B's first block carries no flag");
        assert!(!q.rx.stream.as_ref().unwrap().stale_overrun, "a published block ends the arming");
        q.rx.command(RxCmd::Shutdown(StopMode::Abort));
        assert!(q.rx.stream.is_none());
        assert_eq!(q.after_start(origin), ["rx_stop 0 now"], "one stop: {:?}", q.device.calls());
        assert_eq!(lock(&q.core.rec).timing.iter().filter(|row| row["what"] == "rx_stop_overrun_clear").count(), 0);
    }

    #[test]
    fn ur_17_the_receive_wait_without_a_cut_is_one_packet_plus_the_allowance() {
        // UR-17, RM-17, #108: with no cut pending the wait is one packet at the stream's rate (the shorter of the block and the
        // packet; the block when the packet is unknown) plus the 3 ms delivery allowance, capped at 100 ms. Each expectation is a
        // literal, not read from the code under test.
        let shapes = [
            (2_000u32, 200u64, None, 5_000_000u64),
            (65_536, 200, None, 68_536_000),
            (65_536, 512, None, 100_000_000),
            (2_000, 200, Some(1_996usize), 4_996_000),
            (65_536, 200, Some(1_996), 4_996_000),
            (500, 200, Some(1_996), 3_500_000),
        ];
        for (block_len, ratio, packet, expected_ns) in shapes {
            let expected = Wall::from_nanos(expected_ns);
            let config = crate::device::FakeConfig { faults: vec![crate::device::FakeFault::Silence(Wall::ZERO)], rx_packet: packet, ..Default::default() };
            let fake = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..config }));
            let (core, _, _) = super::super::test_support::rig_on(fake.clone(), vec![link()], block_len);
            let mut rx = if ratio == 200 {
                rx(&core, 1).0
            } else {
                let _ = rx_setup(&core, 1);
                rx_with_plan(&core, &[Segment { origin: 0, cut: None, config: Config { channels: Channels::first(1), ratio: Rational::new(512, 1).unwrap() }, by: None, bound: None }]).0
            };
            assert_eq!(rx.recv_timeout(), expected, "block {block_len}, ratio {ratio}, packet {packet:?}");
            // The value reaches `rx_recv`: a silent fake returns at once and records the wait.
            rx.host = crate::host::HostClock::manual();
            rx.turn();
            assert_eq!(fake.min_recv_timeout(), expected, "block {block_len}, ratio {ratio}, packet {packet:?}");
        }
    }

    #[test]
    fn ur_17_the_wait_follows_the_stream_s_own_packet_size() {
        // UR-17 (P4): stream 1's wait is read from stream 1's own streamer. Only stream 1 is open on a plain fake (packet 500), so
        // `rx_packet_samples(0)` answers 0 and a read of stream 0 would fall back to the block: 5 ms against the right 3.5 ms.
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig {
            clock: crate::ClockMode::Manual,
            rx_packet: Some(500),
            faults: vec![crate::device::FakeFault::Silence(Wall::ZERO)],
            ..Default::default()
        }));
        let (core, _time, _events) = super::super::test_support::rig_on_description_links(device.clone(), vec![vec![link()], vec![link()]], BTreeMap::new(), layout_description());
        let (mut rx1, _clock) = rx_stream(&core, 1, Channels::first(0).with(1));
        assert_eq!(rx1.recv_timeout(), Wall::from_nanos(3_500_000), "min(2 000, 500) samples at 1 MS/s plus 3 ms");
        rx1.host = crate::host::HostClock::manual();
        rx1.turn();
        assert_eq!(device.min_recv_timeout(), Wall::from_nanos(3_500_000), "the wait reaches stream 1's rx_recv");
    }

    #[test]
    fn ur_17_the_wait_is_read_again_after_a_reopen() {
        // UR-17 (P4): each segment reads its streamer's packet size: 500, then 1 996, then 1 000 give 3.5, 4.996 and 4 ms with the
        // block at 2 000 samples; a value cached from an earlier segment would repeat.
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig {
            clock: crate::ClockMode::Manual,
            faults: vec![crate::device::FakeFault::Silence(Wall::ZERO)],
            ..Default::default()
        }));
        let (core, time, _events) = super::super::test_support::rig_on(spy.clone(), vec![link()], 2_000);
        spy.watch(&core);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        spy.report_rx_packet_max(500);
        let (mut rx, _clock) = rx(&core, 1);
        rx.host = crate::host::HostClock::manual();
        plan(&core, &[(0, Some(10_000), None), (ms(60), Some(10_000), Some(1)), (ms(200), None, Some(2))]);
        rx.poll();
        assert_eq!(rx.recv_timeout(), Wall::from_nanos(3_500_000), "the first segment: packet 500");
        rx.turn();
        assert_eq!(spy.rx_timeouts().last(), Some(&Wall::from_nanos(3_500_000)), "the first segment's rx_recv is handed its wait");
        end_quietly(&mut rx, &core, &time);
        assert!(rx.stream.is_none(), "the first segment ended");
        spy.report_rx_packet_max(1_996);
        assert!(rx.begin(), "the second segment begins");
        assert_eq!(rx.recv_timeout(), Wall::from_nanos(4_996_000), "the second segment: packet 1 996");
        rx.turn();
        assert_eq!(spy.rx_timeouts().last(), Some(&Wall::from_nanos(4_996_000)), "the second segment's rx_recv is handed the new streamer's wait");
        time.advance_to(core.at(ms(100))).unwrap();
        rx.last_samples = rx.host.now();
        rx.host.sleep(Wall::from_millis(10));
        rx.receive(RxRecv::Timeout);
        assert!(rx.stream.is_none(), "the second segment ended");
        spy.report_rx_packet_max(1_000);
        assert!(rx.begin(), "the third segment begins");
        assert_eq!(rx.recv_timeout(), Wall::from_nanos(4_000_000), "the third segment: packet 1 000");
        rx.turn();
        assert_eq!(spy.rx_timeouts().last(), Some(&Wall::from_nanos(4_000_000)), "the third segment's rx_recv is handed the third streamer's wait");
    }

    #[test]
    fn ur_17_the_packet_is_read_after_the_streamer_is_open() {
        // UR-17 (P4), on the fake's own `rx_packet` (the spy answers before open): a read before the streamer is open gives 0 and the
        // 68.536 ms fallback of a 65 536-sample block. Both ways a segment begins read it after the open: the first segment
        // (`Rx::new`) and a later one (`begin`, whose configure may reopen the streamer).
        let fake = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, rx_packet: Some(1_996), ..Default::default() }));
        let (core, _time, _events) = super::super::test_support::rig_on(fake, vec![link()], 65_536);
        let (mut rx, clock) = rx(&core, 1);
        assert_eq!(rx.recv_timeout(), Wall::from_nanos(4_996_000), "the first segment's wait is one packet's");
        rx.receive(samples(clock.instant(0), 1_996));
        let row = lock(&core.rec).timing.iter().find(|row| row["what"] == "first_rx_block").cloned().expect("the first block's row");
        assert_eq!((row["packet_samples"].as_u64(), row["block_len"].as_u64()), (Some(1_996), Some(65_536)), "the row records what the wait used: {row}");

        let fake = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, rx_packet: Some(1_996), ..Default::default() }));
        let (core, _time, _events) = super::super::test_support::rig_on(fake, vec![link()], 65_536);
        let (mut rx, _) = rx_unopened(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        plan(&core, &[(ms(60), None, Some(1))]);
        assert!(rx.begin(), "the segment begins");
        assert_eq!(rx.recv_timeout(), Wall::from_nanos(4_996_000), "a segment begun after its streamer was opened reads the packet");
    }

    #[test]
    fn ur_17_a_cut_booked_far_ahead_leaves_the_wait_at_one_packet_plus_the_allowance() {
        // UR-17 (a): with a cut a second away the wait is the no-cut wait, not min(cut + span - now, 100 ms): 4.996 ms with a 65 536
        // block and a 1 996-sample packet, and the overflow call is handed it.
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, rx_packet: Some(1_996), ..Default::default() }));
        let (core, _time, _events) = super::super::test_support::rig_on(spy.clone(), vec![link()], 65_536);
        spy.watch(&core);
        let (mut rx, _clock) = rx(&core, 1);
        rx.host = crate::host::HostClock::manual();
        plan(&core, &[(0, Some(1_000_000), None)]);
        rx.poll();
        assert_eq!(rx.recv_timeout(), Wall::from_nanos(4_996_000));
        spy.script_rx_recv(|_| RxRecv::Overflow { out_of_sequence: false });
        rx.turn();
        assert_eq!(spy.rx_timeouts().last(), Some(&Wall::from_nanos(4_996_000)), "the call that returned the overflow was handed one wait");
    }

    #[test]
    fn ur_17_a_wait_before_a_cut_is_the_lesser_of_one_wait_and_the_time_to_its_span() {
        // UR-17 (a): 1 MS/s on the 200 MHz root (1 tick = 5 ns), block 2 000, packet 1 996: one wait 4 996 000 ns, quiet span
        // 5 000 000 ns. The wait at `now` is the lesser of the wait and cut + span - now, at least 1 ms: both sides of the minimum
        // (the tie at c + 4 000 ns and the first point below it, c + 4 005 ns: a tick is 5 ns, so 4 001 ns is not on the grid) and
        // of the floor (c + 4.5 ms is 0.5 ms left, c + 6 ms is past the span).
        let (core, _device, time, _) = super::super::test_support::rig_with(crate::device::FakeConfig { rx_packet: Some(1_996), ..Default::default() }, vec![link()]);
        let (mut rx, _clock) = rx(&core, 1);
        let c = 1_010_000i64 * 200;
        plan(&core, &[(0, Some(1_010_000), None)]);
        rx.poll();
        let points: [(i64, u64); 7] = [(-1_000_000_000, 4_996_000), (0, 4_996_000), (4_000, 4_996_000), (4_005, 4_995_995), (1_000_000, 4_000_000), (4_500_000, 1_000_000), (6_000_000, 1_000_000)];
        for (from_cut_ns, expected_ns) in points {
            time.advance_to(core.at(c + from_cut_ns / 5)).unwrap();
            assert_eq!(rx.recv_timeout(), Wall::from_nanos(expected_ns), "now = cut + {from_cut_ns} ns");
        }
    }

    #[test]
    fn ur_17_the_silence_test_after_a_cut_stays_one_block_plus_the_allowance() {
        // UR-17, UR-25: a stream past its cut is ended only after one block (65 536 samples) plus the allowance of silence, 68.536 ms,
        // not after one wait (4.996 ms): a slow link's last samples before the cut are waited for (Review N, B2). The cut is at
        // 1 ms; the quiet span ends at 69.536 ms.
        let fake = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, rx_packet: Some(1_996), ..Default::default() }));
        let (core, time, _events) = super::super::test_support::rig_on(fake, vec![link()], 65_536);
        let (mut rx, clock) = rx(&core, 1);
        rx.host = crate::host::HostClock::manual();
        plan(&core, &[(0, Some(1_000), None)]);
        rx.poll();
        rx.receive(samples(clock.instant(0), 500));
        let mut at = 0i64;
        for (ns, ended) in [(11_000_000i64, false), (69_500_000, false), (69_537_000, true)] {
            let to = core.ticks(ns);
            time.advance_to(core.at(to)).unwrap();
            rx.host.advance_for_test(Wall::from_nanos(core.ns(to - at) as u64));
            at = to;
            rx.receive(RxRecv::Timeout);
            assert_eq!(rx.stream.is_none(), ended, "silent until {ns} ns: the stream ends only past the block's quiet span");
        }
    }

    #[test]
    fn ur_17_a_late_second_packet_with_a_long_block_cuts_the_call_short_and_loses_nothing() {
        // UR-17: the wait is per packet, so with a 65 536-sample block and 1 996-sample packets a packet later than the wait ends
        // the call with what it has: the first call returns its 1 996 samples at first packet + 4.996 ms (the second packet is 8 ms
        // behind the first), the next call returns the second packet and the following ones contiguously: no gap flag, no overflow.
        let link = link();
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, rx_packet: Some(1_996), ..Default::default() }));
        let (core, time, events) = super::super::test_support::rig_on(spy.clone(), vec![link.clone()], 65_536);
        spy.watch(&core);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let (mut rx, clock) = rx(&core, 1);
        rx.host = crate::host::HostClock::manual();
        let first_at = ms(2);
        let late = first_at + ms(8);
        // (device instant the call returns at, first sample of what it returns)
        let calls = [(first_at + core.ticks(4_996_000), 0i64), (late, 1_996), (late + ms(2), 3_992)];
        for (returns_at, first) in calls {
            let (hook_core, hook_time, hook_host) = (core.clone(), time.clone(), rx.host.clone());
            spy.script_rx_recv(move |timeout| {
                assert_eq!(timeout, Wall::from_nanos(4_996_000), "every call is handed one wait");
                advance_both(&hook_core, &hook_time, &hook_host, returns_at);
                samples(clock.instant(first), 1_996)
            });
            assert_eq!(rx.turn(), Turn::Busy);
        }
        let mut blocks = Vec::new();
        while let Some((block, _)) = link.receive() {
            blocks.push(block);
        }
        let published: Vec<_> = blocks.iter().map(|block| (block.header().first_sample_time.ticks_in(clock.domain).unwrap(), block.header().len, block.header().flags)).collect();
        assert_eq!(published, [(0, 1_996, BlockFlags::NONE), (1_996, 1_996, BlockFlags::NONE), (3_992, 1_996, BlockFlags::NONE)], "short non-empty blocks, contiguous, no flag");
        assert_eq!(spy.rx_timeouts(), [Wall::from_nanos(4_996_000); 3]);
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert!(delivered.iter().all(|event| event.kind.as_str() != kinds::RX_OVERFLOW && event.kind.as_str() != kinds::LATE_COMMAND), "{delivered:?}");
        assert_eq!(lock(&core.rec).stats.get("rx_overflows").copied().unwrap_or(0), 0);
    }

    #[test]
    fn ur_17_the_wait_conversion_rounds_up_at_184_32_mhz() {
        // UR-17 (T22): 1.92 MS/s on a 184.32 MHz root is 96 ticks a sample, so the wait is 1 996 * 96 + 552 960 = 744 576 ticks =
        // 4 039 583 1/3 ns; the handed `Duration` is rounded up to 4 039 584 ns (a floor would hand 4 039 583 ns, one tick short).
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig {
            clock: crate::ClockMode::Manual,
            master_clock_rate: 184_320_000,
            rx_packet: Some(1_996),
            faults: vec![crate::device::FakeFault::Silence(Wall::ZERO)],
            ..Default::default()
        }));
        let (core, _time, _events) = super::super::test_support::rig_on(device.clone(), vec![link()], 2_000);
        let _ = rx_setup(&core, 1);
        let (mut rx, _) = rx_with_plan(&core, &[Segment { origin: 0, cut: None, config: Config { channels: Channels::first(1), ratio: Rational::new(96, 1).unwrap() }, by: None, bound: None }]);
        assert_eq!(rx.recv_timeout(), Wall::from_nanos(4_039_584));
        rx.host = crate::host::HostClock::manual();
        rx.turn();
        assert_eq!(device.min_recv_timeout(), Wall::from_nanos(4_039_584), "the rounded wait reaches rx_recv");
    }

    #[test]
    fn ur_34_the_stall_row_has_its_length_and_the_resume_instant_and_follows_the_first_block() {
        // UR-34 (b): the stall builder writes one `rx_stall` row after its sleep, with `resumed` (root ticks) beside `ms`, and after the
        // stream's first block (the stall is counted from it). The value of `resumed` cannot tell a row before the sleep from one
        // after it on this rig (the manual root clock does not follow `host.sleep`): `s4_overflow_trial_with_a_65536_block_...` on the
        // fake does, through the stall's own shift of the restart.
        let (core, _device, _time, _) =
            super::super::test_support::rig_with(crate::device::FakeConfig { faults: vec![crate::device::FakeFault::Silence(Wall::ZERO)], ..Default::default() }, vec![link()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.host = crate::host::HostClock::manual();
        rx.stall = Some((Wall::ZERO, Wall::from_millis(10)));
        rx.receive(samples(clock.instant(0), 1_000));
        let before = core.now();
        assert_eq!(rx.turn(), Turn::Busy);
        let timing = lock(&core.rec).timing.clone();
        let stalls: Vec<_> = timing.iter().enumerate().filter(|(_, row)| row["what"] == "rx_stall").collect();
        assert_eq!(stalls.len(), 1, "one stall row: {timing:?}");
        assert_eq!(stalls[0].1["ms"].as_u64(), Some(10), "{}", stalls[0].1);
        assert!(stalls[0].1["resumed"].as_i64().is_some_and(|resumed| resumed >= before), "{}", stalls[0].1);
        let first = timing.iter().position(|row| row["what"] == "first_rx_block").expect("the first block's row");
        assert!(first < stalls[0].0, "the stall row follows the first block's: {timing:?}");
    }

    #[test]
    fn ur_17_a_stop_and_start_booked_during_a_no_cut_receive_start_at_their_origin() {
        // S2a, S3, #108: the receive wait with no cut pending is one packet (1 996 samples at 1 MS/s) plus the 3 ms allowance, 4.996 ms
        // at either block length; the first turn after the booking observes it, the physical stop lies in
        // [cut + quiet span, cut + quiet span + one wait], and the successor begins at its RM-25 origin with its lead.
        // Later waits are min(wait, cut + quiet span - now), at least 1 ms, computed here from literals.
        let wait_ns = 4_996_000i64;
        for (block_len, span_ns) in [(2_000u32, 5_000_000i64), (65_536, 68_536_000)] {
            let link = link();
            let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, rx_packet: Some(1_996), ..Default::default() }));
            let (core, time, events) = super::super::test_support::rig_on(spy.clone(), vec![link.clone()], block_len);
            spy.watch(&core);
            let ms = |n: i64| core.ticks(n * 1_000_000);
            let t_call = ms(20);
            let e = t_call + ms(1);
            let (mut rx, clock) = rx(&core, 1);
            rx.host = crate::host::HostClock::manual();

            spy.script_rx_recv(move |_| samples(clock.instant(0), 1_000));
            assert_eq!(rx.turn(), Turn::Busy);
            spy.script_rx_recv(|_| RxRecv::Overflow { out_of_sequence: false });
            rx.turn();

            time.advance_to(core.at(t_call)).unwrap();
            rx.host.advance_for_test(Wall::from_millis(20));

            // The wait under test: the Stop and Start are booked while the receive call is open.
            let (hook_core, hook_time, hook_host) = (core.clone(), time.clone(), rx.host.clone());
            spy.script_rx_recv(move |timeout| {
                hook_time.advance_to(hook_core.at(e)).unwrap();
                hook_host.advance_for_test(Wall::from_millis(1));
                book(&hook_core, e, 1, Kind::Stop);
                book(&hook_core, e, 2, Kind::Start { bound: None });
                hook_time.advance_to(hook_core.at(t_call + hook_core.ticks(timeout.as_nanos() as i64))).unwrap();
                hook_host.advance_for_test(timeout - Wall::from_millis(1));
                RxRecv::Timeout
            });
            rx.turn();
            assert_eq!(spy.rx_timeouts()[2], Wall::from_nanos(wait_ns as u64), "the no-cut wait of block {block_len}");

            // (i) The first turn after the booking reads it: the chain's cut is set and the next wait comes from the plan.
            rx.poll();
            assert_eq!(core.rx_chain[0].lock().cut(), Some(e), "block {block_len}: the booking's Stop is the chain's cut");

            // Every later wait is the lesser of one wait and the time to cut + quiet span (at least 1 ms) and runs the controlled clocks on by what the call was given.
            let expected_wait = |now: i64| (((e - now) * 5 + span_ns).min(wait_ns)).max(1_000_000) as u64;
            let mut turns = 0;
            while rx.stream.is_some() {
                assert!(turns < 25, "block {block_len}: the stream did not end within 25 turns");
                turns += 1;
                let expected = Wall::from_nanos(expected_wait(core.now()));
                assert_eq!(rx.recv_timeout(), expected, "block {block_len}, turn {turns}: a wait is the lesser of one wait and the time to the quiet span");
                let (hook_core, hook_time, hook_host) = (core.clone(), time.clone(), rx.host.clone());
                spy.script_rx_recv(move |timeout| {
                    hook_time.advance_to(hook_core.at(hook_core.now() + hook_core.ticks(timeout.as_nanos() as i64))).unwrap();
                    hook_host.advance_for_test(timeout);
                    RxRecv::Timeout
                });
                rx.turn();
                assert_eq!(spy.rx_timeouts().last(), Some(&expected), "block {block_len}, turn {turns}: the wait reaches rx_recv");
            }
            rx.turn();
            assert!(rx.stream.is_some(), "block {block_len}: the successor is the active stream");

            let applied = lock(&core.rec).applied.clone();
            let stops: Vec<_> = applied.iter().filter(|row| row["key"] == "rx_stop").collect();
            assert_eq!(stops.len(), 1, "block {block_len}: {applied:?}");
            let issued = stops[0]["issued"]["ticks"].as_i64().expect("the stop's issued instant");
            let (span, wait) = (core.ticks(span_ns), core.ticks(wait_ns));
            assert!(issued >= e + span && issued <= e + span + wait, "block {block_len}: the stop was issued at {issued}, cut={e}, quiet span={span}, wait={wait}");

            let call = spy.rx_packet_samples(0).max(block_len as usize) as i64 * 200;
            let origin = e + call + core.ticks(3_000_000) + core.ticks(10_000_000);
            let planned = lock(&core.streams).planned(stream_key(Dir::Rx, 0));
            assert_eq!(planned.len(), 2, "block {block_len}");
            assert_eq!(planned[1].segment.origin, origin, "block {block_len}: the successor's origin");
            let timing = lock(&core.rec).timing.clone();
            let switch = timing.iter().find(|row| row["what"] == "rx_segment").unwrap_or_else(|| panic!("no switch: {timing:?}"));
            assert_eq!(switch["origin"].as_i64(), Some(origin), "block {block_len}");
            let at = switch["at"].as_i64().expect("the start's instant");
            assert!(origin - at >= core.ticks(DEVICE_LEAD_NS), "block {block_len}: the start was issued at {at}, origin {origin}");
            assert!(spy.log().iter().any(|call| *call == format!("rx_start 0 {origin}")), "block {block_len}: {:?}", spy.log());

            rx.receive(samples(origin, 2_000));
            let mut blocks = Vec::new();
            while let Some((block, _)) = link.receive() {
                blocks.push(block);
            }
            let domain = rx.stream.as_ref().expect("the successor").clock.domain;
            let block = blocks.iter().find(|block| block.header().first_sample_time.domain() == domain).expect("the successor's block");
            assert_eq!(block.header().first_sample_time.ticks_in(domain).unwrap(), 0, "block {block_len}: the successor's first sample is its own 0");
            assert_eq!(block.header().flags, BlockFlags::NONE, "block {block_len}");

            let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
            let late: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::LATE_COMMAND).collect();
            assert_eq!(late.len(), 0, "block {block_len}: {late:?}");
            // UR-18, RM-17: the overrun the OLD segment reported and no block of it carried is
            // one tail at its first sample not delivered (1 000). The Stop at e = 21 ms cuts at
            // sample 21 000 whatever the block length: 21 ms = 4 200 000 root ticks ÷ 200, so the
            // tail's `lost` is 20 000 = 21 000 − 1 000 and its clock ends at 21 000.
            let overflow: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
            assert_eq!(overflow.len(), 1, "block {block_len}: {delivered:?}");
            assert_tail(overflow[0], &core, TimePoint::new(clock.domain, 1_000), RxOverflowCause::Overrun, 20_000);
            assert_eq!(clocks(&core)[0], (0, Some(clock.instant(21_000))), "block {block_len}: the old clock ends at the cut");
            assert_eq!(lock(&core.rec).stats.get("rx_before_origin").copied().unwrap_or(0), 0, "block {block_len}");
        }
    }

    /// Moves the device clock and the owner's controlled host clock together to the root tick `to` (the template every scripted receive uses).
    fn advance_both(core: &Core, time: &ezsdr_kernel::time::ManualTimeAuthority, host: &crate::host::HostClock, to: i64) {
        let by = core.ns(to - core.now()).max(0) as u64;
        time.advance_to(core.at(to)).unwrap();
        host.advance_for_test(Wall::from_nanos(by));
    }

    #[test]
    fn ur_17_an_overrun_silence_receive_returns_at_its_first_packet() {
        // UR-17, #108, S12: after an overrun UHD is silent for its restart delay and then returns packets, each waited for up to the
        // wait; the calls before t0 stand for that silence and time out at 4.996 ms each. The call under test is entered at t0 = 14.988 ms
        // and a Stop and a start_rx are booked at t0 + 1 ms, inside it, so the stop cuts at sample 15 988 and the successor is due at
        // 15.988 + 65.536 + 3 + 10 = 94.524 ms. Case one: the restart's first 1 996-sample packet completes at t0 + 3 ms (inside the
        // wait), so the call returns it as one packet. Case two: it completes at t0 + 6 ms (past the wait): the call times out at
        // t0 + 4.996 ms, the next call returns the packet, and nothing is lost. A multi-packet call would collect to the whole 65 536.
        for packet_at_ms in [3i64, 6] {
            let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, rx_packet: Some(1_996), ..Default::default() }));
            let (core, time, events) = super::super::test_support::rig_on(spy.clone(), vec![link()], 65_536);
            spy.watch(&core);
            let ms = |n: i64| core.ticks(n * 1_000_000);
            let wait = core.ticks(4_996_000);
            let t0 = 3 * wait;
            let e = t0 + ms(1);
            let (mut rx, clock) = rx(&core, 1);
            rx.host = crate::host::HostClock::manual();

            spy.script_rx_recv(move |_| samples(clock.instant(0), 1_000));
            assert_eq!(rx.turn(), Turn::Busy);
            spy.script_rx_recv(|_| RxRecv::Overflow { out_of_sequence: false });
            rx.turn();
            // UHD's restart silence: three calls that time out after the wait they were given.
            for _ in 0..3 {
                let (hook_core, hook_time, hook_host) = (core.clone(), time.clone(), rx.host.clone());
                spy.script_rx_recv(move |timeout| {
                    advance_both(&hook_core, &hook_time, &hook_host, hook_core.now() + hook_core.ticks(timeout.as_nanos() as i64));
                    RxRecv::Timeout
                });
                rx.turn();
            }
            assert_eq!(core.now(), t0, "case {packet_at_ms}: the silence calls end at t0");

            // The call under test: the Stop and Start are booked inside it; the packet completes `packet_at_ms` after t0.
            let packet_at = t0 + ms(packet_at_ms);
            let first = packet_at.div_euclid(200) - 1_996;
            let (hook_core, hook_time, hook_host) = (core.clone(), time.clone(), rx.host.clone());
            spy.script_rx_recv(move |timeout| {
                advance_both(&hook_core, &hook_time, &hook_host, e);
                book(&hook_core, e, 1, Kind::Stop);
                book(&hook_core, e, 2, Kind::Start { bound: None });
                if packet_at - t0 > hook_core.ticks(timeout.as_nanos() as i64) {
                    advance_both(&hook_core, &hook_time, &hook_host, t0 + hook_core.ticks(timeout.as_nanos() as i64));
                    return RxRecv::Timeout;
                }
                advance_both(&hook_core, &hook_time, &hook_host, packet_at);
                samples(clock.instant(first), 1_996)
            });
            rx.turn();
            if packet_at_ms == 6 {
                assert!(rx.stream.is_some(), "case 6: the packet is past the wait: the call timed out and the stream goes on");
                assert_eq!(core.now(), t0 + wait, "case 6: the call returned at its wait");
                let hook_first = first;
                let (hook_core, hook_time, hook_host) = (core.clone(), time.clone(), rx.host.clone());
                spy.script_rx_recv(move |_| {
                    advance_both(&hook_core, &hook_time, &hook_host, packet_at);
                    samples(clock.instant(hook_first), 1_996)
                });
                rx.turn();
            }
            // Either way the packet ended the stream (it lies past the cut) and the call that returned it was the last before the successor.
            assert!(rx.stream.is_none(), "case {packet_at_ms}: the packet past the cut ended the stream");
            rx.turn();
            assert!(rx.stream.is_some(), "case {packet_at_ms}: the successor is the active stream");

            let mut modes = vec![false, false];
            modes.extend(std::iter::repeat_n(true, if packet_at_ms == 6 { 5 } else { 4 }));
            assert_eq!(spy.rx_packet_modes(), modes, "case {packet_at_ms}: the silence calls and the calls under test are one-packet; the first two are not");
            assert!(spy.rx_timeouts().iter().all(|timeout| *timeout == Wall::from_nanos(4_996_000)), "case {packet_at_ms}: {:?}", spy.rx_timeouts());

            let applied = lock(&core.rec).applied.clone();
            let stops: Vec<_> = applied.iter().filter(|row| row["key"] == "rx_stop").collect();
            assert_eq!(stops.len(), 1, "case {packet_at_ms}: {applied:?}");
            let issued = stops[0]["issued"]["ticks"].as_i64().expect("the stop's issued instant");
            // The silence rule's boundary is the latest (cut + quiet span: 68.536 ms); the packet ends the stream at its return.
            assert!(issued >= e && issued <= e + core.ticks(68_536_000), "case {packet_at_ms}: the stop was issued at {issued}, e={e}");
            assert!(issued <= packet_at, "case {packet_at_ms}: the stop is issued by the first packet, not after the whole block: {issued}");

            let call = spy.rx_packet_samples(0).max(65_536) as i64 * 200;
            let origin = e + call + core.ticks(3_000_000) + core.ticks(10_000_000);
            assert!(spy.log().iter().any(|call| *call == format!("rx_start 0 {origin}")), "case {packet_at_ms}: {:?}", spy.log());
            let timing = lock(&core.rec).timing.clone();
            let switch = timing.iter().find(|row| row["what"] == "rx_segment").unwrap_or_else(|| panic!("no switch: {timing:?}"));
            assert_eq!(switch["origin"].as_i64(), Some(origin), "case {packet_at_ms}: the successor's origin");
            let at = switch["at"].as_i64().expect("the start's instant");
            assert!(origin - at >= core.ticks(DEVICE_LEAD_NS), "case {packet_at_ms}: the start was issued at {at}, origin {origin}");

            let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
            let late: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::LATE_COMMAND).collect();
            assert_eq!(late.len(), 0, "case {packet_at_ms}: {late:?}");
            assert_eq!(lock(&core.rec).stats.get("rx_before_origin").copied().unwrap_or(0), 0, "case {packet_at_ms}: no old-stream packet reaches the successor");
            // The Stop at 15.988 ms cuts at sample 15 988; the first sample not delivered is 1 000; the packet came back whole, so nothing is lost beyond the one tail.
            let overflow: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
            assert_eq!(overflow.len(), 1, "case {packet_at_ms}: {delivered:?}");
            assert_tail(overflow[0], &core, TimePoint::new(clock.domain, 1_000), RxOverflowCause::Overrun, 14_988);
        }
    }

    #[test]
    fn ur_17_only_an_overrun_report_makes_the_next_receive_one_packet() {
        // UR-17: the one-packet call belongs to a pending overrun alone — a sequence error or an
        // alignment leaves the call multi-packet — and a block that carries the report clears it.
        // One-line wrong change: every pending report is one-packet, or none is.
        for case in ["no report", "overrun", "sequence", "alignment", "overrun then a block"] {
            let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..Default::default() }));
            let (core, _time, _) = super::super::test_support::rig_on(spy.clone(), vec![link()], 2_000);
            spy.watch(&core);
            let _guard = super::super::test_support::clock_guard(&spy.host());
            spy.set_time(core.now());
            let (mut rx, clock) = rx(&core, 1);
            match case {
                "no report" => {}
                "overrun" => rx.receive(RxRecv::Overflow { out_of_sequence: false }),
                "sequence" => rx.receive(RxRecv::Overflow { out_of_sequence: true }),
                "alignment" => rx.receive(RxRecv::Alignment),
                "overrun then a block" => {
                    rx.receive(RxRecv::Overflow { out_of_sequence: false });
                    spy.script_rx_recv(move |_| samples(clock.instant(0), 1_000));
                    assert_eq!(rx.turn(), Turn::Busy, "{case}");
                    assert!(rx.stream.as_ref().unwrap().pending.is_empty(), "{case}: the block carried the report");
                }
                other => panic!("{other}"),
            }
            let pending_overrun = rx.stream.as_ref().unwrap().pending == [Pending::Overrun];
            assert_eq!(pending_overrun, case == "overrun", "{case}: {} reports pending", rx.stream.as_ref().unwrap().pending.len());
            spy.script_rx_recv(|_| RxRecv::Timeout);
            rx.turn();
            assert_eq!(spy.rx_packet_modes().last().copied(), Some(pending_overrun), "{case}: only a pending overrun makes the next call one-packet");
        }
    }

    #[test]
    fn ur_17_the_one_packet_receive_ends_after_one_packet_returned_published_or_not() {
        // UR-17: one packet ends the one-packet call, published or not. Turn 1 publishes
        // [0, 1 000) (1 MS/s, 200 root ticks a sample), so the stream's next expected sample
        // is 1 000. An overrun then arms the mode. Turn 2 returns the same packet again: it
        // overlaps that delivery whole, so the Provider counts one `rx_overlapping`, publishes
        // nothing and keeps the report pending — under the old rule (a pending overrun) every
        // later call would stay one-packet. Turn 3 times out with the mode already over, and
        // the modes read [false (the first call), true (the pending overrun), false (one packet
        // came back)].
        let link = link();
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..Default::default() }));
        let (core, _time, _) = super::super::test_support::rig_on(spy.clone(), vec![link.clone()], 2_000);
        spy.watch(&core);
        let _guard = super::super::test_support::clock_guard(&spy.host());
        spy.set_time(core.now());
        let (mut rx, clock) = rx(&core, 1);

        spy.script_rx_recv(move |_| samples(clock.instant(0), 1_000));
        assert_eq!(rx.turn(), Turn::Busy, "the first packet is published");
        rx.receive(RxRecv::Overflow { out_of_sequence: false });

        spy.script_rx_recv(move |_| samples(clock.instant(0), 1_000));
        assert_eq!(rx.turn(), Turn::Busy);
        assert_eq!(spy.rx_packet_modes(), [false, true], "the pending overrun makes the call one-packet");
        assert_eq!(lock(&core.rec).stats["rx_overlapping"], 1, "the repeated packet overlaps [0, 1 000) whole");
        assert!(rx.stream.as_ref().unwrap().pending == [Pending::Overrun], "the dropped packet carries no report");
        assert_eq!(received(&link), [(clock.domain, 0, 1_000)], "the prefix only: the overlapping packet publishes nothing");

        spy.script_rx_recv(|_| RxRecv::Timeout);
        assert_eq!(rx.turn(), Turn::Busy);
        assert_eq!(spy.rx_packet_modes(), [false, true, false], "the packet that came back ended the one-packet mode");
    }

    #[test]
    fn ur_17_a_restart_booked_while_the_backlog_is_read_is_a_reported_missed_start() {
        // UR-17, M1 (S10b): a Stop and Start booked after an overflow while uhd-rx is still
        // reading the samples buffered before it are a reported missed start. The backlog is read
        // to its end; the stream ends only once it has been quiet past the booked cut; the
        // successor's origin is by then in the past, so the fake's own timed start is late, the
        // owner reports one LATE_COMMAND and restarts a start lead on, and the restart's first
        // block carries the gap. Not rehearsed here: the device's own drain after a stall (the
        // fake has no backlog; whether it occurs on the USRP is bench S9's cell B) and the
        // 20–90 ms figure (INFERRED from S4).
        let link = link();
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..Default::default() }));
        let (core, time, events) = super::super::test_support::rig_on(spy.clone(), vec![link.clone()], 2_000);
        spy.watch(&core);
        let _guard = super::super::test_support::clock_guard(&spy.host());
        spy.set_time(core.now());
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let (mut rx, clock) = rx(&core, 1);
        rx.host = crate::host::HostClock::manual();

        // The first block: 1 000 samples at sample 0 (0 root ticks), published at device time 0.
        spy.script_rx_recv(move |_| samples(clock.instant(0), 1_000));
        assert_eq!(rx.turn(), Turn::Busy, "the first block is published");

        // The backlog: blocks i = 1…7 at sample 1 000 + 2 000·(i−1), 2 000 samples each, so
        // contiguous from the first block and ending at sample 15 000 = 1 000 + 7·2 000. Each
        // turn moves the device and the owner's host clock 5 ms on; the third books the Stop and
        // the Start at e = 15 ms + 1 ms = 16 ms (16 ms · 200 000 ticks/ms = 3 200 000 root ticks,
        // sample 16 000), past the backlog's end: ending the stream at the cut while samples still
        // arrive is the wrong behaviour this test forbids.
        for i in 1..=7i64 {
            let first = clock.instant(1_000 + 2_000 * (i - 1));
            let (hook_core, hook_time, hook_host) = (core.clone(), time.clone(), rx.host.clone());
            spy.script_rx_recv(move |_| {
                hook_time.advance_to(hook_core.at(hook_core.now() + hook_core.ticks(5_000_000))).unwrap();
                hook_host.advance_for_test(Wall::from_millis(5));
                if i == 3 {
                    let e = hook_core.now() + hook_core.ticks(1_000_000);
                    book(&hook_core, e, 1, Kind::Stop);
                    book(&hook_core, e, 2, Kind::Start { bound: None });
                }
                samples(first, 2_000)
            });
            assert_eq!(rx.turn(), Turn::Busy, "backlog block {i} is read");
        }
        assert!(rx.stream.is_some(), "the backlog is read past the booking: the stream did not end at the cut");
        assert!(!spy.log().iter().any(|call| call.starts_with("rx_stop")), "no rx_stop is issued before the overflow result is read: {:?}", spy.log());
        assert_eq!(lock(&core.rec).stats.get("rx_overflows").copied().unwrap_or(0), 0, "the overflow has not been read yet");

        // The overflow result at t_o = 7 · 5 ms = 35 ms (7 000 000 root ticks).
        spy.script_rx_recv(|_| RxRecv::Overflow { out_of_sequence: false });
        rx.turn();
        let t_o = core.now();
        assert_eq!(t_o, ms(35), "the overflow is read after the seventh 5 ms backlog turn");
        assert_eq!(lock(&core.rec).stats["rx_overflows"], 1, "one overrun reported");

        // The cut (16 ms) is past; the stop goes out once the stream has been quiet the quiet
        // span = 2 000 samples · 200 ticks + 3 ms = 1 000 000 ticks = 5 ms, i.e. at 40 ms. Each
        // wait is 1 ms because cut + span (21 ms) is already behind: five 1 ms turns.
        let span = core.block_len as i64 * clock.n + core.ticks(3_000_000);
        assert_eq!(span, core.ticks(5_000_000), "the quiet span is one block plus the 3 ms allowance");
        let mut turns = 0;
        while rx.stream.is_some() {
            assert!(turns < 10, "the stream did not end within 10 quiet turns");
            turns += 1;
            let (hook_core, hook_time, hook_host) = (core.clone(), time.clone(), rx.host.clone());
            spy.script_rx_recv(move |timeout| {
                hook_time.advance_to(hook_core.at(hook_core.now() + hook_core.ticks(timeout.as_nanos() as i64))).unwrap();
                hook_host.advance_for_test(timeout);
                RxRecv::Timeout
            });
            rx.turn();
        }
        assert!(rx.stream.is_none(), "the stream ends once it is quiet past its cut");

        // One applied stop, at the cut (sample 16 000 = 3 200 000 root ticks) and issued at
        // t_o + span = 40 ms: a stop at the booking instant (16 ms) while samples still arrive is
        // what the assertion above the applied row guards against. The overrun is unanswered, so
        // the device sees the pair (UR-26); the applied row is one for the pair, as the S13/S18
        // tests read it, the second stop being the device call.
        let applied = lock(&core.rec).applied.clone();
        let stops: Vec<_> = applied.iter().filter(|row| row["key"] == "rx_stop").collect();
        assert_eq!(stops.len(), 1, "one applied stop for the pair: {applied:?}");
        assert_eq!(stops[0]["at"]["ticks"].as_i64(), Some(clock.instant(16_000)), "the stop names the cut: {applied:?}");
        let issued = stops[0]["issued"]["ticks"].as_i64().expect("the stop's issued instant");
        assert!(issued >= t_o + span, "the stop was issued at {issued}, before t_o {t_o} + span {span}: it ended at the cut while the backlog still arrived");
        assert!(issued <= t_o + span + ms(1), "the stop was issued at {issued}, more than a millisecond past t_o {t_o} + span {span}");
        let device_stops: Vec<_> = spy.log().into_iter().filter(|call| call.starts_with("rx_stop")).collect();
        assert_eq!(device_stops, ["rx_stop 0 now", "rx_stop 0 now"], "the stop and the unanswered overrun's second stop are both rx_stop calls");
        assert_eq!(spy.seen("rx_stop"), 2, "the unanswered overrun's second stop follows: {:?}", spy.log());
        let timing = lock(&core.rec).timing.clone();
        assert_eq!(timing.iter().filter(|row| row["what"] == "rx_stop_overrun_clear").count(), 1, "one clear of the queued restart");

        // The successor, begun at 40 ms: its origin is the cut (16 ms) plus one 2 000-sample call
        // (2 ms) plus the allowance (3 ms) plus the start lead (10 ms) = 31 ms, before the 40 ms
        // it is issued at. The device is at the owner's now, so its timed start is late.
        let now_at_begin = core.now();
        spy.set_time(now_at_begin);
        assert!(rx.begin(), "the successor begins");
        let now_at_begin = core.now();
        let planned = lock(&core.streams).planned(stream_key(Dir::Rx, 0));
        assert_eq!(planned.len(), 2, "the old segment and the successor");
        let origin = planned[1].segment.origin;
        assert_eq!(origin, ms(31), "the successor's origin: 16 ms + 2 ms + 3 ms + 10 ms = 31 ms");
        let timing = lock(&core.rec).timing.clone();
        let switch = timing.iter().find(|row| row["what"] == "rx_segment").unwrap_or_else(|| panic!("no switch: {timing:?}"));
        assert_eq!(switch["origin"].as_i64(), Some(origin), "the timing row names the origin");
        assert_eq!(switch["at"].as_i64(), Some(now_at_begin), "the timing row names the issuance");
        assert!(origin < now_at_begin, "the start is late by construction: origin {origin} (31 ms) is before its issuance {now_at_begin} (40 ms)");
        assert!(spy.log().iter().any(|call| *call == format!("rx_start 0 {origin}")), "the start at its origin: {:?}", spy.log());

        // The fake's own timed start is late: one turn returns LateCommand, and the owner restarts
        // a start lead (10 ms) after now: 40 ms + 10 ms = 50 ms.
        rx.turn();
        let timing = lock(&core.rec).timing.clone();
        let restart = timing.iter().find(|row| row["what"] == "rx_restart").expect("the owner restarted the missed start")["at"].as_i64().unwrap();
        assert_eq!(restart, ms(50), "the restart waits the 10 ms start lead from 40 ms");
        let lead = core.ticks(ezsdr_radio::timeline::start_lead_ns(&core.description.timing));
        assert!(restart >= now_at_begin + lead, "the restart {restart} waits the start lead past now {now_at_begin}");

        // Past the restart, the device's first block: in the successor's own domain, from the
        // restart 50 ms, carrying GAP_BEFORE and the samples between the origin and the restart:
        // (50 ms − 31 ms) · 200 000 ticks/ms ÷ 200 = 19 000.
        time.advance_to(core.at(restart + ms(5))).unwrap();
        spy.set_time(core.now());
        rx.turn();
        let blocks: Vec<_> = std::iter::from_fn(|| link.receive().map(|(block, _)| block)).collect();
        let domain = rx.stream.as_ref().expect("the successor").clock.domain;
        let block = blocks.iter().find(|block| block.header().first_sample_time.domain() == domain).expect("the successor's first block");
        assert_eq!(block.header().first_sample_time.ticks_in(domain).unwrap(), 19_000, "the first sample is at (50 ms − 31 ms) ÷ 200 = 19 000");
        assert_eq!(block.header().flags, BlockFlags::GAP_BEFORE, "the restart's first block carries the missed start's gap");
        assert_eq!(block.header().lost, Some(((restart - origin) / 200) as u64), "the lost samples: (50 − 31) ms ÷ 200 ticks = 19 000");

        // The old segment's tail: its clock ends at the cut (16 000 = 3 200 000 ÷ 200), the first
        // sample not delivered is the backlog's end 15 000 = 1 000 + 7 · 2 000, and lost is
        // 1 000 = 16 000 − 15 000, at sample 15 000 in the old domain.
        assert_eq!(clocks(&core)[0], (0, Some(clock.instant(16_000))), "the old clock ends at the cut");
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        let late: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::LATE_COMMAND).collect();
        assert_eq!(late.len(), 1, "one missed start: {delivered:?}");
        let payload: LateCommandPayload = serde_json::from_value(late[0].payload.clone()).unwrap();
        assert_eq!((payload.requested, payload.applied), (core.at(origin), Some(core.at(restart))), "the missed start names its origin and its restart");
        let tails: Vec<_> = delivered.iter().filter(|event| event.kind.as_str() == kinds::RX_OVERFLOW).collect();
        assert_eq!(tails.len(), 1, "one tail: {delivered:?}");
        assert_tail(tails[0], &core, TimePoint::new(clock.domain, 15_000), RxOverflowCause::Overrun, 1_000);
        assert_eq!(lock(&core.rec).stats.get("rx_before_origin").copied().unwrap_or(0), 0, "the successor's block was not dropped at the origin gate");
    }

    #[test]
    fn ur_25_a_silent_stream_past_its_cut_records_its_stop() {
        let (core, _, time, _) = super::super::test_support::rig_with_links(vec![link()]);
        let (mut rx, clock) = rx(&core, 1);
        rx.host = crate::host::HostClock::manual();
        let ms = |n: i64| core.ticks(n * 1_000_000);
        plan(&core, &[(0, Some(10_000), None)]);
        rx.poll();
        rx.receive(samples(clock.instant(0), 5_000));

        rx.host.advance_for_test(Wall::from_millis(6));
        rx.last_samples = Wall::ZERO;
        time.advance_to(core.at(ms(15))).unwrap();
        rx.receive(RxRecv::Timeout);

        assert!(rx.stream.is_none(), "the silent stream past its cut is ended");
        let applied = lock(&core.rec).applied.clone();
        let stops: Vec<_> = applied.iter().filter(|row| row["key"] == "rx_stop").collect();
        assert_eq!(stops.len(), 1, "the silent stream's stop is recorded: {applied:?}");
        assert_eq!(stops[0]["at"]["ticks"].as_i64(), Some(ms(10)), "{:?}", stops[0]);
        assert_eq!(clocks(&core), [(0, Some(clock.instant(10_000)))]);
    }

    #[test]
    fn ur_25_a_second_change_follows_the_first() {
        // RM-25 (spec 22, VH-2): a second change before the first's origin replaces the
        // first's segment, which has no sample, so no clock: uhd-rx registers a clock at its
        // first block, whether the second change comes before or after it began the first.
        for began in [false, true] {
            let link = link();
            let (core, _, time, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            let ms = |n: i64| core.ticks(n * 1_000_000);
            plan(&core, &[(0, Some(10_000), None), (ms(65), None, Some(1))]);
            rx.poll();
            rx.receive(samples(0, 10_000));
            assert!(rx.stream.is_none());
            if began {
                assert!(rx.begin());
                plan(&core, &[(0, Some(10_000), None), (ms(115), None, Some(2))]);
                rx.poll();
                time.advance_to(core.at(ms(70))).unwrap();
                rx.receive(samples(ms(65), 1_000));
                assert!(rx.stream.is_none(), "the first's segment ends at its origin");
            } else {
                plan(&core, &[(0, Some(10_000), None), (ms(115), None, Some(2))]);
            }
            assert!(rx.begin());
            rx.receive(samples(ms(115), 1_000));
            let blocks = received(&link);
            assert_eq!(blocks.iter().map(|(_, first, len)| (*first, *len)).collect::<Vec<_>>(), [(0, 10_000), (0, 1_000)], "began {began}");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(10_000))), (ms(115), None)], "began {began}");
        }
    }

    #[test]
    fn ur_13_a_failed_open_by_the_owner_is_opened_again() {
        // UR-13 (S7): an open by uhd-rx that fails leaves the stream's set unknown, so the next
        // segment opens the streamer again, though the owner recorded the same set before.
        let config = crate::device::FakeConfig { faults: vec![crate::device::FakeFault::RxOpenFails], ..Default::default() };
        let (core, device, _, _) = super::super::test_support::rig_with(config, vec![link()]);
        let (mut rx, _) = rx_unopened(&core, 1);
        rx.stream = None;
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let opens = || device.calls().iter().filter(|c| c.starts_with("rx_open ")).count();
        book(&core, ms(20), 2, Kind::Stop);
        book(&core, ms(40), 3, Kind::Start { bound: None });
        book(&core, ms(60), 4, Kind::Start { bound: None });
        assert!(rx.begin());
        assert!(rx.stream.is_none(), "the failed open begins no stream");
        assert_eq!(opens(), 1, "{:?}", device.calls());
        assert!(matches!(lock(&core.streams).stream(stream_key(Dir::Rx, 0)).set, crate::provider::core::DeviceSet::Unknown));
        assert!(rx.begin());
        assert_eq!(opens(), 2, "the next segment opens the streamer again: {:?}", device.calls());
    }

    #[test]
    fn ur_13_a_partly_applied_set_is_configured_whole_without_reopen() {
        // UR-13 (S25): channel 1 of {0,1} is refused after channel 0 applied. The record keeps
        // the set open and not configured, so the next segment configures both channels, and no
        // streamer is opened again.
        let inner = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let device: Arc<dyn crate::device::Device> = Arc::new(super::super::test_support::ApplyFails::new(inner.clone(), Dir::Rx, Some(1)));
        let (core, _, _) = super::super::test_support::rig_on(device, vec![link()], 2_000);
        let (mut rx, _) = rx(&core, 2);
        core.rx_chain[0].lock().request_end_now();
        rx.try_end();
        assert!(rx.stream.is_none(), "the first segment is stopped before its successor is configured");
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(20), 2, Kind::Stop);
        book(&core, ms(40), 3, Kind::Start { bound: None });
        assert!(rx.begin(), "the partly applied configure is reported");
        assert!(lock(&core.streams).stream(stream_key(Dir::Rx, 0)).configured.is_none());
        // The halted stream is stopped and started again.
        book(&core, ms(100), 4, Kind::Stop);
        book(&core, ms(110), 5, Kind::Start { bound: None });
        assert!(rx.begin());
        let calls = inner.calls();
        assert_eq!(calls.iter().filter(|call| call.starts_with("rx_open")).count(), 1, "{calls:?}");
        assert_eq!(calls.iter().filter(|call| call.starts_with("apply rx 0")).count(), 2, "the next segment configures the first channel again: {calls:?}");
        assert_eq!(calls.iter().filter(|call| call.starts_with("apply rx 1")).count(), 1, "and the channel the device refused: {calls:?}");
        assert!(lock(&core.streams).stream(stream_key(Dir::Rx, 0)).configured.is_some_and(|by| by == 5), "{calls:?}");
    }

    #[test]
    fn ur_13_a_failed_configure_is_configured_again_without_reopen() {
        // UR-13 (S6, the owner's side): a configure that fails leaves the streamer open; the
        // next segment configures it without a second open.
        let config = crate::device::FakeConfig { faults: vec![crate::device::FakeFault::RxApplyFails], ..Default::default() };
        let (core, device, _, _) = super::super::test_support::rig_with(config, vec![link()]);
        let (mut rx, _) = rx(&core, 1);
        core.rx_chain[0].lock().request_end_now();
        rx.try_end();
        assert!(rx.stream.is_none(), "the first segment is stopped before its successor is configured");
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(20), 2, Kind::Stop);
        book(&core, ms(40), 3, Kind::Start { bound: None });
        assert!(rx.begin(), "the failed configure is reported");
        // The halted stream is stopped and started again.
        book(&core, ms(100), 4, Kind::Stop);
        book(&core, ms(110), 5, Kind::Start { bound: None });
        assert!(rx.begin());
        let calls = device.calls();
        assert_eq!(calls.iter().filter(|call| call.starts_with("rx_open")).count(), 1, "the initial open is reused: {calls:?}");
        assert_eq!(calls.iter().filter(|call| call.starts_with("apply")).count(), 2, "{calls:?}");
    }

    #[test]
    fn ur_25_a_refused_segment_is_booked_by_uhd_rx() {
        // RM-25: when the device refuses a segment's configuration, uhd-rx books the `start_rx` as
        // refused itself, which halts the stream, and reads the plan made so at once. The `start_rx`
        // after the owner's Stop at 10 ms begins after the call in progress there (2 ms at 1 MS/s),
        // the allowance (3 ms) and the start lead (10 ms): 25 ms.
        let refuse = crate::device::FakeFault::WrongRate { claimed: 1e6, applied: 1e6 - 1_000.0, nth: 0 };
        let (core, device, _, _) = super::super::test_support::rig_with(crate::device::FakeConfig { faults: vec![refuse], ..Default::default() }, vec![link()]);
        let (mut rx, _) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(10), 1, Kind::Stop);
        book(&core, ms(15), 2, Kind::Start { bound: None });
        assert_eq!(
            lock(&core.streams).planned(stream_key(Dir::Rx, 0)).iter().map(|p| (p.segment.origin, p.segment.by)).collect::<Vec<_>>(),
            [(0, None), (ms(15) + core.ticks(ezsdr_radio::x3xx::timing().rx_start_lead_ns), Some(2))]
        );
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.stream.is_none());
        {
            let streams = lock(&core.streams);
            assert_eq!(streams.first_undelivered(stream_key(Dir::Rx, 0)), None);
        }
        assert!(rx.begin());
        assert!(lock(&core.streams).line(stream_key(Dir::Rx, 0)).unwrap().items.iter().any(|item| item.seq == 2 && item.refused));
        // The owner learns of the refusal, stops the halted stream and starts it again.
        book(&core, ms(90), 3, Kind::Stop);
        book(&core, ms(95), 4, Kind::Start { bound: None });
        let resumed = ms(95) + core.ticks(ezsdr_radio::x3xx::timing().rx_start_lead_ns);
        assert!(rx.begin());
        let starts: Vec<_> = device.calls().into_iter().filter(|c| c.starts_with("rx_start ")).collect();
        assert_eq!(starts, ["rx_start 0 0".to_owned(), format!("rx_start 0 {}", resumed)]);
        let stream = rx.stream.as_ref().expect("the resumed segment");
        assert_eq!(stream.clock.origin, resumed, "the resumed segment begins from the refused one's cut");
        assert_eq!(stream.config.ratio.num(), 200);
        let streams = lock(&core.streams);
        assert_eq!(streams.first_undelivered(stream_key(Dir::Rx, 0)), Some((resumed, stream.config, 0)));
        assert_eq!(streams.planned(stream_key(Dir::Rx, 0)).last().map(|planned| planned.segment.by), Some(Some(4)), "the command that began the resumed segment is the second Start's");
        // #145: the refused segment has no row; the one that succeeded after it has its own.
        streams.record(&core);
        drop(streams);
        assert_eq!(segment_rows_of(&core).into_iter().map(|(_, sequence)| sequence).collect::<Vec<_>>(), [serde_json::Value::Null, json!(4)]);
    }

    #[test]
    fn rx1_ur_25_a_start_armed_during_a_halt_begins_at_its_moved_origin() {
        // UR-25, RM-25 (v2-2'): a refused finite A halts the stream to its bound (125 ms); B, booked at 40 ms, is armed at once for 140 ms. A Stop at 50 ms ends the halt at 50 ms: B's origin moves
        // to its floor, 125 ms (the lead is not counted again). uhd-rx cancels the stale start and begins B again there: one rx_start at each origin, the clock and the segment row at 125 ms.
        let refuse = crate::device::FakeFault::WrongRate { claimed: 1e6, applied: 1e6 - 1_000.0, nth: 0 };
        let (core, device, _, _) = super::super::test_support::rig_with(crate::device::FakeConfig { faults: vec![refuse], ..Default::default() }, vec![link()]);
        let (mut rx, _) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let key = stream_key(Dir::Rx, 0);
        let book_with_id = |e: i64, seq: u64, id: u64, bound: Option<i64>| {
            let id = ezsdr_kernel::event::ActionId(id);
            let mut streams = lock(&core.streams);
            streams.stream_mut(key).configs.insert(seq, Arc::new(ColdConfig::of(core.description.defaults(), id)));
            assert!(streams.book(&core, key, Item { e, seq, ready: 0, delivered: None, refused: false, kind: Kind::Start { bound } }, Some(id)));
        };
        book(&core, ms(10), 1, Kind::Stop);
        book_with_id(ms(15), 2, 2, Some(100_000));
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.begin(), "A's configuration is refused");
        assert!(lock(&core.streams).line(key).unwrap().items.iter().any(|item| item.seq == 2 && item.refused));
        book_with_id(ms(125), 3, 3, None); // e: the end of A's halt (its bound), where `command_instant` puts a start booked at 40 ms
        let armed = lock(&core.streams).planned(key).last().map(|planned| planned.segment.origin).unwrap();
        assert_eq!(armed, ms(140));
        assert!(rx.begin());
        assert_eq!(rx.stream.as_ref().map(|stream| stream.clock.origin), Some(armed));
        book(&core, ms(50), 4, Kind::Stop);
        let moved = lock(&core.streams).planned(key).last().map(|planned| planned.segment.origin).unwrap();
        assert_eq!(moved, ms(125), "the halt ends earlier, B's floor stands");
        rx.poll();
        assert!(rx.stream.is_none(), "the stale start is cancelled");
        assert!(rx.begin());
        assert_eq!(rx.stream.as_ref().map(|stream| stream.clock.origin), Some(moved), "B begins at its moved origin");
        assert_eq!(rx_starts(&device), ["rx_start 0 0".to_owned(), format!("rx_start 0 {armed}"), format!("rx_start 0 {moved}")]);
        rx.receive(samples(moved, 2_000)); // the SampleClock registers with its first block
        assert_eq!(clocks(&core).last().map(|clock| clock.0), Some(moved));
        lock(&core.streams).record(&core);
        assert_eq!(segment_rows_of(&core).into_iter().map(|(_, sequence)| sequence).filter(|sequence| *sequence == json!(3)).count(), 1);
    }

    // ------------------------------------------------- RX-1 1b: a segment's own bound (UR-17, UR-25, UR-26)

    type BoundedRig = (Rx, Arc<Core>, Arc<crate::device::FakeDevice>, Arc<ezsdr_kernel::time::ManualTimeAuthority>, Arc<ezsdr_kernel::event::EventCollector>, Arc<dyn ezsdr_kernel::stream::DataLink>);

    /// The 25 ms rig of `ur_25_a_refused_segment_is_booked_by_uhd_rx`: a Stop at 10 ms, a `start_rx` at 15 ms (bound `bound`; origin 25 ms), T0's 10 000 samples delivered, `begin` made.
    fn bounded_rig(bound: Option<i64>, begin: bool) -> BoundedRig {
        bounded_rig_on(link(), bound, begin)
    }

    fn bounded_rig_on(link: Arc<dyn ezsdr_kernel::stream::DataLink>, bound: Option<i64>, begin: bool) -> BoundedRig {
        let (core, device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, _) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(10), 1, Kind::Stop);
        book(&core, ms(15), 2, Kind::Start { bound });
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.stream.is_none());
        if begin {
            assert!(rx.begin());
            assert_eq!(rx.stream.as_ref().map(|stream| stream.clock.origin), Some(ms(25)), "the start's origin: 15 ms + 10 ms lead");
            rx.poll();
        }
        while link.receive().is_some() {}
        (rx, core, device, time, events, link)
    }

    /// `bounded_rig` with its start timed: it asked for 15 ms and its segment begins at 25 ms.
    fn late_rig(bound: Option<i64>) -> BoundedRig {
        let mut rig = bounded_rig(bound, false);
        let asked = rig.1.ticks(15_000_000);
        let mut settings = ColdConfig::new(BTreeMap::new());
        settings.asked = Some(asked);
        lock(&rig.1.streams).stream_mut(stream_key(Dir::Rx, 0)).configs.insert(2, Arc::new(settings));
        assert!(rig.0.begin());
        rig.0.poll();
        while rig.5.receive().is_some() {}
        drained(&rig.4);
        rig
    }

    #[test]
    fn rm_25_samples_tell_a_late_start_while_the_clock_reads_before_its_origin() {
        // The device's clock is an extrapolation and may lag the sample stamps: a segment whose samples have arrived has begun, a short one that they end too.
        for bound in [None, Some(500)] {
            let (mut rx, core, _device, _time, events, link) = late_rig(bound);
            let clock = rx.stream.as_ref().unwrap().clock;
            assert!(core.now() < clock.origin, "{bound:?}");
            rx.receive(samples(clock.instant(0), 500));
            let late = late_of(&drained(&events));
            assert_eq!(late.len(), 1, "{bound:?}: {late:?}");
            assert_eq!(late[0].applied, Some(core.at(clock.origin)));
            assert!(link.receive().is_some(), "{bound:?}: the block is published");
        }
    }

    #[test]
    fn rm_25_a_missed_start_past_its_bound_tells_the_late_start_before_it_ends() {
        // UR-17: the restart would be past the bound, so the segment ends at once, the clock still before its origin.
        // The two events say the same whatever the clock reads: the origin the start was given instead of the instant asked, and that the missed origin was given no other.
        for (at, timeout) in [(20_000_000, false), (26_000_000, false), (26_000_000, true)] {
            let (mut rx, core, _device, time, events, _link) = late_rig(Some(2));
            let (asked, origin) = (core.at(core.ticks(15_000_000)), core.at(rx.stream.as_ref().unwrap().clock.origin));
            time.advance_to(core.at(core.ticks(at))).unwrap();
            if timeout {
                rx.receive(RxRecv::Timeout);
            }
            rx.receive(RxRecv::LateCommand);
            assert!(rx.stream.is_none());
            let mut late = late_of(&drained(&events));
            late.sort_by_key(|late| late.requested.ticks_in(core.root).unwrap());
            assert_eq!(late, [LateCommandPayload { requested: asked, applied: Some(origin) }, LateCommandPayload { requested: origin, applied: None }], "{at} {timeout}");
        }
    }

    #[test]
    fn ur_17_a_restart_that_leaves_the_clock_is_told_without_an_instant() {
        let (mut rx, core, _device, time, events, _link) = bounded_rig(None, true);
        let origin = rx.stream.as_ref().unwrap().clock.origin;
        // No instant but 0 is on this lattice, and the next one does not fit.
        let ratio = Rational::new(u64::MAX, 1).unwrap();
        rx.stream.as_mut().unwrap().config.ratio = ratio;
        {
            let mut streams = lock(&core.streams);
            let mut line = streams.line(stream_key(Dir::Rx, 0)).unwrap().clone();
            line.plan.iter_mut().for_each(|segment| segment.config.ratio = ratio);
            streams.lines.insert(stream_key(Dir::Rx, 0), line);
        }
        time.advance_to(core.at(origin)).unwrap();
        rx.receive(RxRecv::LateCommand);
        let told = drained(&events);
        assert_eq!(late_of(&told), [LateCommandPayload { requested: core.at(origin), applied: None }]);
        assert_eq!(of_kind(&told, kinds::COMMAND_REJECTED).len(), 1, "{told:?}");
        rx.receive(RxRecv::LateCommand);
        assert!(drained(&events).is_empty(), "told and refused once");
    }

    #[test]
    fn rm_25_a_segment_ended_after_its_origin_tells_the_late_start() {
        let (mut rx, core, _device, time, events, _link) = late_rig(None);
        time.advance_to(core.at(core.ticks(26_000_000))).unwrap();
        core.rx_chain[0].lock().request_end_now(); // as a failure of the device ends it
        rx.try_end();
        assert_eq!(late_of(&drained(&events)).len(), 1);
    }

    #[test]
    fn rm_25_a_late_start_cut_before_its_origin_is_not_told_after_it() {
        let (mut rx, core, _device, time, events, _link) = late_rig(None);
        book(&core, core.ticks(20_000_000), 3, Kind::Stop);
        time.advance_to(core.at(core.ticks(26_000_000))).unwrap();
        rx.receive(RxRecv::Timeout);
        assert_eq!(late_of(&drained(&events)).len(), 0);
    }

    fn late_of(events: &[ezsdr_kernel::event::Event]) -> Vec<LateCommandPayload> {
        of_kind(events, kinds::LATE_COMMAND).iter().map(|event| serde_json::from_value(event.payload.clone()).unwrap()).collect()
    }

    fn timing_rows(core: &Core, what: &str) -> Vec<serde_json::Value> {
        lock(&core.rec).timing.iter().filter(|row| row["what"] == what).cloned().collect()
    }

    fn rx_starts(device: &crate::device::FakeDevice) -> Vec<String> {
        device.calls().into_iter().filter(|call| call.starts_with("rx_start ")).collect()
    }

    #[test]
    fn rx1_ur_17_a_bounded_segment_delivers_to_an_odd_cut() {
        // UR-17, RM-16: a segment bounded at sample 4 999 delivers 4 999 samples and no more, over two reads, and its clock ends at the bound's instant.
        let (mut rx, core, device, _time, _events, link) = bounded_rig(Some(4_999), true);
        let clock = rx.stream.as_ref().unwrap().clock;
        assert_eq!(core.rx_chain[0].lock().cut(), Some(clock.instant(4_999)), "the bound is the chain's cut");
        rx.receive(samples(clock.instant(0), 4_000));
        assert_eq!(rx.recv_len(), 999, "the next read asks for no more than the bound");
        rx.receive(samples(clock.instant(4_000), 1_000));
        let blocks = received(&link);
        assert_eq!(blocks.iter().map(|(_, _, len)| i64::from(*len)).sum::<i64>(), 4_999, "{blocks:?}");
        assert!(blocks.iter().all(|(_, first, len)| *first + i64::from(*len) <= 4_999), "{blocks:?}");
        assert_eq!(clocks(&core)[1], (clock.origin, Some(clock.instant(4_999))));
        assert_eq!(device.calls().iter().filter(|call| call.starts_with("rx_stop")).count(), 2, "T0's stop and this segment's, neither with a time: {:?}", device.calls());
        assert_eq!(lock(&core.rec).stats["rx_stops_applied"], 2);
    }

    #[test]
    fn rx1_ur_17_a_late_bounded_start_restarts_and_keeps_its_bound() {
        // UR-17, S17b: a bound of 20 001 samples is at 45.001 ms; a start missed at 26 ms restarts at 36 ms (lead 10 ms) and keeps its bound. A restart at the sample before the bound
        // is still made (now 35.000 ms, restart 45.000 ms, one sample); a restart at the bound's instant or later makes none (now 35.001 ms and 35.002 ms).
        for (now, restarts) in [(26_000_000i64, true), (35_000_000, true), (35_001_000, false), (35_002_000, false)] {
            let (mut rx, core, device, time, events, link) = bounded_rig(Some(20_001), true);
            let clock = rx.stream.as_ref().unwrap().clock;
            let (origin, bound_at) = (clock.origin, clock.instant(20_001));
            assert_eq!(core.rx_chain[0].lock().cut(), Some(bound_at), "{now}: the bound is the chain's cut before the late command");
            let now = core.ticks(now);
            time.advance_to(core.at(now)).unwrap();
            let lead = core.ticks(ezsdr_radio::timeline::start_lead_ns(&core.description.timing));
            let restart = ezsdr_radio::timeline::lattice(now + lead, Rational::new(200, 1).unwrap()).unwrap();
            assert!(origin < restart, "{now}");
            assert_eq!(restart < bound_at, restarts, "{now}: the case is on its side of the bound");
            rx.receive(RxRecv::LateCommand);
            let late = late_of(&drained(&events));
            assert_eq!(late.len(), 1, "{now}: {late:?}");
            if restarts {
                // The next request asks for what is left to the bound from the restart's sample (20 001 - 20 000 = 1 at the last), never for a block from sample 0.
                let first = (restart - origin) / 200;
                assert_eq!(rx.recv_len() as i64, (20_001 - first).min(core.block_len as i64), "{now}: the request after the restart");
            }
            assert_eq!((late[0].requested, late[0].applied), (core.at(origin), restarts.then(|| core.at(restart))), "{now}: past the bound nothing is started");
            if !restarts {
                assert_eq!(rx_starts(&device), ["rx_start 0 0".to_owned(), format!("rx_start 0 {origin}")], "{now}: no restart");
                assert_eq!(timing_rows(&core, "rx_stop_late").len(), 1, "{now}");
                continue;
            }
            assert_eq!(rx_starts(&device), ["rx_start 0 0".to_owned(), format!("rx_start 0 {origin}"), format!("rx_start 0 {restart}")], "{now}");
            assert_eq!((timing_rows(&core, "rx_restart").len(), timing_rows(&core, "rx_stop_late").len()), (1, 0), "{now}");
            let first = (restart - origin) / 200;
            rx.receive(samples(restart, 1));
            assert_eq!(delivered(&*link), [(clock.domain, first, 1, BlockFlags::GAP_BEFORE, Some(first as u64))], "{now}: the first block after the restart");
            if first == 20_000 {
                assert!(rx.stream.is_none(), "{now}: the one sample before the bound is the segment's last: it ends");
            }
            let planned = lock(&core.streams).planned(stream_key(Dir::Rx, 0));
            assert_eq!(planned.last().map(|planned| (planned.segment.origin, planned.segment.cut)), Some((origin, Some(20_001))), "{now}: the bound is kept");
        }
    }

    #[test]
    fn rx1_ur_17_a_late_bounded_start_past_its_bound_makes_no_restart() {
        // UR-17, S17c: a bound of 2 samples (25.002 ms) a start is missed at 26 ms: no restart, no block, no overflow; the stop is late at the bound, its row is the segment's.
        let (mut rx, core, device, time, events, link) = bounded_rig(Some(2), true);
        let clock = rx.stream.as_ref().unwrap().clock;
        time.advance_to(core.at(core.ticks(26_000_000))).unwrap();
        rx.receive(RxRecv::LateCommand);
        let told = drained(&events);
        let late = late_of(&told);
        assert_eq!(late.len(), 1);
        assert_eq!((late[0].requested, late[0].applied), (core.at(clock.origin), None), "nothing is started");
        assert_eq!(rx_starts(&device), ["rx_start 0 0".to_owned(), format!("rx_start 0 {}", clock.origin)], "no restart");
        assert!(link.receive().is_none() && of_kind(&told, kinds::RX_OVERFLOW).is_empty(), "no block, no overflow");
        let stops = timing_rows(&core, "rx_stop_late");
        assert_eq!(stops.len(), 1, "{stops:?}");
        assert_eq!(stops[0]["cut"].as_i64(), Some(clock.instant(2)));
        assert_eq!(lock(&core.rec).stats["rx_stops_late"], 1);
        assert_eq!(clocks(&core).len(), 1, "the segment's clock was never registered: {:?}", clocks(&core));
        assert!(rx.stream.is_none(), "the stream ended");
        lock(&core.streams).record(&core);
        let rows = lock(&core.rec).segments.to_vec();
        assert_eq!(rows.last().map(|row| (row["origin"]["ticks"].as_i64(), row["ended_at"]["ticks"].as_i64())), Some((Some(clock.origin), Some(clock.instant(2)))), "{rows:?}");
    }

    #[test]
    fn rx1_ur_17_a_pending_end_makes_a_late_bounded_start_stop_late() {
        // UR-17, S17d: a late command with a cut pending is a stop that came late unless the cut is the segment's own bound and no end of the Run is booked.
        // (a) a Stop booked while the owner read (its cut is read at the late command), (b) a Stop that rounds to the bound's sample is not the bound, (c) a Stop at the bound's instant is
        // not earlier (the bound is, S17c), (d) the Run's end booked at or past the bound, (e) at 25.5 ms, before it; (a') an unbounded segment with a Stop booked while the owner read.
        for case in ["a", "b", "c", "d", "e", "a'"] {
            let bound = match case {
                "a" | "e" => Some(20_001),
                "a'" => None,
                _ => Some(2),
            };
            let (mut rx, core, device, time, events, _link) = bounded_rig(bound, true);
            let clock = rx.stream.as_ref().unwrap().clock;
            let ms = |n: i64| core.ticks(n * 1_000_000);
            let stop_at = |e: i64| book(&core, e, 3, Kind::Stop);
            let end_at = |at: i64| {
                let mut streams = lock(&core.streams);
                streams.stop = Some((at, StopMode::Orderly));
                streams.end(&core, at, false, false);
                core.release_streams(streams);
            };
            let late_cut = match case {
                "a" => {
                    stop_at(ms(25) + ms(1) / 2);
                    clock.instant(500)
                }
                "a'" => {
                    stop_at(ms(30));
                    clock.instant(5_000)
                }
                "b" => {
                    stop_at(clock.origin + 300);
                    clock.instant(2)
                }
                "c" => {
                    stop_at(clock.instant(2));
                    clock.instant(2)
                }
                "d" => {
                    end_at(clock.origin + ms(1));
                    clock.instant(2)
                }
                _ => {
                    end_at(ms(25) + ms(1) / 2);
                    clock.instant(500)
                }
            };
            time.advance_to(core.at(ms(26))).unwrap();
            let segment = lock(&core.streams).line(stream_key(Dir::Rx, 0)).unwrap().segment(clock.origin, rx.stream.as_ref().unwrap().config).expect("the segment");
            assert_eq!(segment.ends_at_bound(), matches!(case, "c" | "d"), "{case}: {segment:?}");
            rx.receive(RxRecv::LateCommand);
            if case == "c" {
                assert_eq!(late_of(&drained(&events)).len(), 1, "c: the bound came first: a missed start");
                assert_eq!(rx_starts(&device).len(), 2, "c: no restart");
                continue;
            }
            assert!(late_of(&drained(&events)).is_empty(), "{case}: a stop that came late is no missed start");
            assert_eq!(rx_starts(&device).len(), 2, "{case}: no restart");
            let stops = timing_rows(&core, "rx_stop_late");
            assert_eq!(stops.len(), 1, "{case}: {stops:?}");
            assert_eq!(stops[0]["cut"].as_i64(), Some(late_cut), "{case}: the cut read after the refresh");
            assert_eq!(lock(&core.rec).stats["rx_stops_late"], 1, "{case}");
        }
    }

    #[test]
    fn rx1_ur_26_an_abort_cuts_an_unstarted_bounded_segment_at_sample_0() {
        // RM-16, RM-43, UR-26 (E4): a bounded segment uhd-rx never started whose origin an abort finds past, before its bound, is cut at sample 0: no plan entry, no row. (b) An abort past
        // the bound's instant leaves it: its row stays, its bound is its end, and no clock is registered.
        // The abort's instant is in ticks from the origin (25 ms): 5 ms is before `instant(20 001)`; `instant(2)` is 400 ticks, so an abort at 399 ticks is before the bound (cut 0, no row), one at 400 is
        // exactly the bound's instant: the bound comes first (RM-16), the cut is the bound, the row stays, no clock; and 5 ms is past it.
        for (bound, abort_from_origin, kept) in [(20_001, 1_000_000, false), (2, 399, false), (2, 400, true), (2, 1_000_000, true)] {
            let (_rx, core, _device, time, _events, _link) = bounded_rig(Some(bound), false);
            let key = stream_key(Dir::Rx, 0);
            let ms = |n: i64| core.ticks(n * 1_000_000);
            let origin = ms(25);
            let cut_of = || lock(&core.streams).planned(key).last().map(|planned| (planned.segment.origin, planned.segment.cut));
            assert_eq!(cut_of(), Some((origin, Some(bound))), "the plan shows the bound as the cut before the abort");
            let abort_at = origin + abort_from_origin;
            time.advance_to(core.at(abort_at)).unwrap();
            crate::provider::test_support::end_streams(&core, abort_at, true, false);
            lock(&core.streams).record(&core);
            let rows: Vec<_> = lock(&core.rec).segments.to_vec().iter().map(|row| (row["origin"]["ticks"].as_i64().unwrap(), row["ended_at"]["ticks"].as_i64())).collect();
            if kept {
                assert_eq!(cut_of(), Some((origin, Some(bound))), "an abort after the bound cuts nothing");
                assert_eq!(rows.last(), Some(&(origin, Some(origin + bound * 200))), "{rows:?}");
            } else {
                assert_eq!(cut_of().map(|(origin, _)| origin), Some(0), "the unstarted segment is not in the plan: {:?}", lock(&core.streams).planned(key).len());
                assert_eq!(rows.len(), 1, "T0's row only: {rows:?}");
            }
            assert_eq!(clocks(&core).len(), 1, "no clock for the segment");
        }
    }

    #[test]
    fn rx1_ur_26_no_segment_begins_after_the_end_of_the_run_is_booked() {
        // UR-26 (Astra F6): a bounded segment never started whose bound the end of the Run found past stays in the plan (its row is kept), and the owner that turns before its `Shutdown` arrives
        // configures and starts nothing for it, after an abort and after an orderly end alike: no device call, no clock, the row kept. One-line wrong change: `begin` does not read `ended`.
        for abort in [true, false] {
            let (mut rx, core, device, time, _events, _link) = bounded_rig(Some(2), false);
            let key = stream_key(Dir::Rx, 0);
            let origin = core.ticks(25_000_000);
            let at = origin + 1_000_000;
            time.advance_to(core.at(at)).unwrap();
            crate::provider::test_support::end_streams(&core, at, abort, false);
            let calls = device.calls();
            assert!(lock(&core.streams).planned(key).last().is_some_and(|planned| planned.segment.origin == origin), "{abort}: the segment is still in the plan");
            assert!(!rx.begin(), "{abort}: nothing begins");
            assert_eq!(device.calls(), calls, "{abort}: no configure and no start");
            assert!(rx.stream.is_none() && clocks(&core).len() == 1, "{abort}: no stream, no clock");
            lock(&core.streams).record(&core);
            let rows: Vec<_> = lock(&core.rec).segments.to_vec().iter().map(|row| row["origin"]["ticks"].as_i64().unwrap()).collect();
            assert_eq!(rows.last(), Some(&origin), "{abort}: the row is kept: {rows:?}");
        }
    }

    #[test]
    fn rx1_ur_26_an_abort_after_the_bound_ends_as_after_a_stop() {
        // UR-26, RM-16, RM-17 (E3): an abort past the bound's instant leaves the plan's cut the bound (the bound came first), and uhd-rx ends as after a Stop. (i) a loss report pending: the
        // end is the plan's cut, the tail the gap to it. (ii) no report: the end is the first sample not delivered, no tail. (iii) a segment booked behind it that never started leaves no trace.
        for case in ["i", "ii", "iii"] {
            let bound = if case == "i" { 6_000 } else { 1_000 };
            let (mut rx, core, _device, time, events, link) = bounded_rig(Some(bound), true);
            let (clock, key) = (rx.stream.as_ref().unwrap().clock, stream_key(Dir::Rx, 0));
            let ms = |n: i64| core.ticks(n * 1_000_000);
            // Past the origin: a device report before it would be the previous stream's (UR-18).
            time.advance_to(core.at(ms(26))).unwrap();
            rx.receive(samples(clock.instant(0), if case == "i" { 1_000 } else { 300 }));
            if case == "i" {
                rx.receive(RxRecv::Overflow { out_of_sequence: true });
            }
            if case == "iii" {
                let e = ezsdr_radio::timeline::command_instant(lock(&core.streams).line(key), None, core.now());
                assert_eq!(e, clock.instant(bound), "{case}: the start behind the bound is floored at it");
                book(&core, e, 4, Kind::Start { bound: None });
                assert_eq!(lock(&core.streams).planned(key).last().map(|planned| planned.segment.origin), Some(ms(41)), "{case}: 26 ms + R (5 ms) + L (10 ms)");
            }
            let at = ms(if case == "i" { 32 } else { 42 });
            time.advance_to(core.at(at)).unwrap();
            {
                let mut streams = lock(&core.streams);
                streams.stop = Some((at, StopMode::Abort));
                streams.end(&core, at, true, false);
                core.release_streams(streams);
            }
            rx.command(RxCmd::Shutdown(StopMode::Abort));
            assert!(rx.stream.is_none(), "{case}");
            let planned = lock(&core.streams).planned(key);
            assert_eq!(planned.last().map(|planned| planned.segment.cut), Some(Some(bound)), "{case}: the abort cuts nothing the bound did not");
            let got = overflow_events(&events);
            if case == "i" {
                assert_eq!(received(&link), [(clock.domain, 0, 1_000)], "{case}");
                assert_eq!(got.len(), 1, "{case}: {got:?}");
                assert_tail(&got[0], &core, TimePoint::new(clock.domain, 1_000), RxOverflowCause::Sequence, 5_000);
                assert_eq!(clocks(&core)[1], (clock.origin, Some(clock.instant(bound))), "{case}: the end is the plan's cut");
                let applied = lock(&core.rec).applied.clone();
                let stops: Vec<_> = applied.iter().filter(|row| row["key"] == "rx_stop").collect();
                assert_eq!(stops.last().map(|row| row["at"]["ticks"].as_i64()), Some(Some(clock.instant(bound))), "{case}: {stops:?}");
            } else {
                assert_eq!(received(&link), [(clock.domain, 0, 300)], "{case}");
                assert!(got.is_empty(), "{case}: no report, no tail: {got:?}");
                assert_eq!(clocks(&core)[1], (clock.origin, Some(clock.instant(300))), "{case}: the end is the first sample not delivered");
            }
            if case == "iii" {
                assert_eq!(planned.len(), 2, "{case}: C is in no plan");
                lock(&core.streams).record(&core);
                assert_eq!(lock(&core.rec).segments.to_vec().len(), 2, "{case}: C has no row");
            }
        }
    }

    #[test]
    fn rx1_ur_17_a_full_link_at_the_bound_discards_and_the_next_segment_starts_clean() {
        // UR-17, RM-38 (G3): the last block before the bound is refused by a `Block` link: it is a discard, not a loss: counted, one LINK_BACKPRESSURE, no RX_OVERFLOW, no block past the
        // bound, the clock ends at the bound's instant, and the segment behind carries nothing of it.
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[(4_000, 6_000)]));
        let (mut rx, core, _device, _time, events, _) = bounded_rig_on(link.clone(), Some(6_000), true);
        let clock = rx.stream.as_ref().unwrap().clock;
        rx.receive(samples(clock.instant(0), 4_000));
        rx.receive(samples(clock.instant(4_000), 2_000));
        rx.receive(samples(clock.instant(6_000), 1_000));
        assert_eq!(delivered(&*link).iter().map(|block| (block.1, block.2)).collect::<Vec<_>>(), [(0, 4_000)], "no block at or past the bound");
        assert_eq!(link.refused(), [(4_000, 2_000)]);
        assert_eq!(lock(&core.rec).stats["rx_link_discarded_samples"], 2_000, "the discarded samples are counted");
        let got = drained(&events);
        assert!(of_kind(&got, kinds::RX_OVERFLOW).is_empty(), "a discard is no loss: {got:?}");
        assert_eq!(of_kind(&got, ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).len(), 1, "{got:?}");
        assert_eq!(clocks(&core)[1], (clock.origin, Some(clock.instant(6_000))));
        // The segment behind starts with no gap carried over.
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let e = ezsdr_radio::timeline::command_instant(lock(&core.streams).line(stream_key(Dir::Rx, 0)), None, ms(30));
        assert_eq!(e, clock.instant(6_000));
        book(&core, e, 4, Kind::Start { bound: None });
        assert!(rx.stream.is_none() && rx.begin());
        let next = rx.stream.as_ref().unwrap().clock;
        rx.receive(samples(next.instant(0), 1_000));
        assert_eq!(delivered(&*link), [(next.domain, 0, 1_000, BlockFlags::NONE, None)]);
    }

    #[test]
    fn rx1_ur_25_a_refused_bounded_start_halts_to_its_bound() {
        // RM-25, UR-25, UR-37 (M4): a bounded start the device refuses halts the stream to its own bound: no plan entry, no row, no `rx_start`; a start booked while it halts is floored
        // at the bound (45 ms), its origin is the bound plus R and L (60 ms).
        let refuse = crate::device::FakeFault::WrongRate { claimed: 1e6, applied: 1e6 - 1_000.0, nth: 0 };
        let (core, device, _, events) = super::super::test_support::rig_with(crate::device::FakeConfig { faults: vec![refuse], ..Default::default() }, vec![link()]);
        let (mut rx, _) = rx(&core, 1);
        let (ms, key) = (|n: i64| core.ticks(n * 1_000_000), stream_key(Dir::Rx, 0));
        book(&core, ms(10), 1, Kind::Stop);
        {
            let id = ezsdr_kernel::event::ActionId(2);
            let mut streams = lock(&core.streams);
            streams.stream_mut(key).configs.insert(2, Arc::new(ColdConfig::of(core.description.defaults(), id)));
            assert!(streams.book(&core, key, Item { e: ms(15), seq: 2, ready: 0, delivered: None, refused: false, kind: Kind::Start { bound: Some(20_000) } }, Some(id)));
        }
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.begin());
        let planned = lock(&core.streams).planned(key);
        assert_eq!(planned.iter().map(|planned| planned.segment.by).collect::<Vec<_>>(), [None], "the refused segment is not in the plan");
        let told = rejections(&events);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].0, json!(2), "the refusal names A's Action");
        let e = ezsdr_radio::timeline::command_instant(lock(&core.streams).line(key), None, ms(30));
        assert_eq!(e, ms(45), "the bound's instant: A's origin 25 ms + 20 000 samples");
        book(&core, e, 3, Kind::Start { bound: None });
        let origin = lock(&core.streams).planned(key).last().map(|planned| planned.segment.origin);
        assert_eq!(origin, Some(ms(60)), "45 ms + R (5 ms) + L (10 ms)");
        assert!(rx.begin());
        assert_eq!(device.calls().into_iter().filter(|call| call.starts_with("rx_start ")).collect::<Vec<_>>(), ["rx_start 0 0".to_owned(), format!("rx_start 0 {}", ms(60))]);
        lock(&core.streams).record(&core);
        assert_eq!(segment_rows_of(&core).into_iter().map(|(_, sequence)| sequence).collect::<Vec<_>>(), [serde_json::Value::Null, json!(3)]);
    }

    #[test]
    fn ur_17_nothing_is_pruned_once_the_run_has_ended() {
        // #145: after the streams' end, a prune at a boundary past the `End` item (a command booked after it, whose instant is later) leaves the
        // line and the rows as they are: the end items stay for `undeliver`, and a detached owner cannot record a segment after the stop's record.
        let (core, _, _, _) = super::super::test_support::rig_with_links(vec![link()]);
        let (_rx, _) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(10), 1, Kind::Stop);
        book(&core, ms(100), 2, Kind::Start { bound: None });
        book(&core, ms(200), 3, Kind::Stop);
        let key = stream_key(Dir::Rx, 0);
        let mut streams = lock(&core.streams);
        streams.end(&core, ms(500), false, false);
        // A command booked after the end: it takes no effect, but its instant is the boundary.
        streams.book(&core, key, Item { e: ms(900), seq: 99, ready: ms(900), delivered: None, refused: false, kind: Kind::Start { bound: None } }, None);
        let (items, plan) = (streams.line(key).unwrap().items.clone(), streams.line(key).unwrap().plan.clone());
        streams.prune(&core, key, ms(900));
        let line = streams.line(key).unwrap();
        assert_eq!((&line.items, &line.plan), (&items, &plan), "the end items stay");
        drop(streams);
        assert!(lock(&core.rec).segments.is_empty(), "no row after the end: {:?}", lock(&core.rec).segments.to_vec());
    }

    #[test]
    fn ur_17_an_ended_segment_prunes_the_items_before_it() {
        // #63, #145: the idle `begin` prunes the items before the start it reads next (or `now`, when that is earlier), with their segments' configurations: after a restart at 100 ms,
        // another at 300 ms and a `Stop` at 400 ms, the first pair goes when uhd-rx reads the second restart at 250 ms. Configurations are kept for the segments of the plan alone.
        let (core, device, time, _) = super::super::test_support::rig_with_links(vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut rx, _) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(10), 1, Kind::Stop);
        book(&core, ms(100), 2, Kind::Start { bound: None });
        book(&core, ms(200), 3, Kind::Stop);
        book(&core, ms(300), 4, Kind::Start { bound: None });
        book(&core, ms(400), 5, Kind::Stop);
        rx.poll();
        rx.receive(samples(0, 10_000));
        for (now, origin, len) in [(ms(50), ms(100), 100_000), (ms(250), ms(300), 100_000)] {
            super::super::test_support::device_at(&core, &time, &device, now);
            assert!(rx.begin());
            rx.receive(samples(origin, len));
            assert!(rx.stream.is_none(), "the segment from {origin} ends at its cut");
        }
        let streams = lock(&core.streams);
        let items: Vec<u64> = streams.line(stream_key(Dir::Rx, 0)).unwrap().items.iter().map(|item| item.seq).collect();
        assert_eq!(items, [4, 5]);
        assert_eq!(streams.stream(stream_key(Dir::Rx, 0)).configs.keys().copied().collect::<Vec<_>>(), [4], "a configuration is kept while a segment of the plan names its command");
        // #145: the segments the pruned items ended left the plan and are recorded, in origin order; the one that just ended stays.
        assert_eq!(streams.planned(stream_key(Dir::Rx, 0)).iter().map(|planned| planned.segment.by).collect::<Vec<_>>(), [Some(4)]);
        drop(streams);
        let rows = lock(&core.rec).segments.to_vec();
        assert_eq!(
            rows.iter().map(|row| (row["direction"].clone(), row["stream"].clone(), row["sequence"].clone())).collect::<Vec<_>>(),
            [(json!("rx"), json!(0), serde_json::Value::Null), (json!("rx"), json!(0), json!(2))],
            "{rows:?}"
        );
        assert!(rows[0]["origin"]["ticks"].as_i64() < rows[1]["origin"]["ticks"].as_i64());
    }

    /// An owner that began the Run's first segment and ended it at the cut a `Stop` at 10 ms gave it: idle, so that `begin` runs (the manual clock is at 0).
    fn idle_after_the_first_segment(core: &Arc<Core>) -> Rx {
        let (mut rx, _) = rx(core, 1);
        book(core, core.ticks(10_000_000), 1, Kind::Stop);
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.stream.is_none(), "the first segment ended at its cut");
        rx
    }

    /// `(items, plan, configurations)` of receive stream 0's line.
    fn line_sizes(core: &Core) -> (usize, usize, usize) {
        let streams = lock(&core.streams);
        let key = stream_key(Dir::Rx, 0);
        let line = streams.line(key).unwrap();
        (line.items.len(), line.plan.len(), streams.stream(key).configs.len())
    }

    fn segment_rows_of(core: &Core) -> Vec<(serde_json::Value, serde_json::Value)> {
        lock(&core.rec).segments.to_vec().iter().map(|row| (row["origin"]["ticks"].clone(), row["sequence"].clone())).collect()
    }

    #[test]
    fn ur_17_cancelled_restarts_leave_the_line_small() {
        // #145, UR-17: a restart a later Stop cancels before its origin makes no segment, so no prune ever waits for one: each idle `begin` folds what is before `now`. 1 000 restarts
        // (`Stop`, `start_rx` 50 ms ahead, a `Stop` at the start's own instant) leave at most a few items, plan entries and configurations, and no row but the first segment's.
        let (core, device, time, _) = super::super::test_support::rig_with_links(vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let mut rx = idle_after_the_first_segment(&core);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let mut seq = 1;
        for round in 1..=1_000i64 {
            let t = ms(100) * round;
            super::super::test_support::device_at(&core, &time, &device, t);
            for (e, kind) in [(t, Kind::Stop), (t + ms(50), Kind::Start { bound: None }), (t + ms(50), Kind::Stop)] {
                seq += 1;
                book(&core, e, seq, kind);
            }
            super::super::test_support::device_at(&core, &time, &device, t + ms(60));
            assert!(!rx.begin(), "round {round}: no segment is planned");
            let (items, plan, configs) = line_sizes(&core);
            assert!(items <= 3 && plan <= 3 && configs <= 3, "round {round}: {items} items, {plan} planned, {configs} configurations");
        }
        assert_eq!(segment_rows_of(&core), [(json!(0), serde_json::Value::Null)], "only the first segment has a row");
    }

    #[test]
    fn ur_17_refused_restarts_leave_the_line_small() {
        // #145: a restart the device refuses is booked refused by uhd-rx and makes no segment; the next idle `begin` folds it. Each of 300 restarts is refused at its configure
        // and finds its item (a refusal never meets a folded start).
        let refuse: Vec<_> = (0..300).map(|nth| crate::device::FakeFault::WrongRate { claimed: 1e6, applied: 1e6 - 1_000.0, nth }).collect();
        let (core, device, time, events) = super::super::test_support::rig_with(crate::device::FakeConfig { faults: refuse, ..Default::default() }, vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let mut rx = idle_after_the_first_segment(&core);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let mut seq = 1;
        for round in 1..=300i64 {
            let t = ms(100) * round;
            super::super::test_support::device_at(&core, &time, &device, t);
            book(&core, t, seq + 1, Kind::Stop);
            book_start_of(&core, t + ms(50), seq + 2, seq + 2);
            seq += 2;
            super::super::test_support::device_at(&core, &time, &device, t + ms(60));
            assert!(rx.begin(), "round {round}: the owner configured the segment");
            let refused = lock(&core.streams).line(stream_key(Dir::Rx, 0)).unwrap().items.iter().any(|item| item.seq == seq && item.refused);
            assert!(refused, "round {round}: the refusal found its item");
            let told = rejections(&events);
            assert_eq!(told.len(), 1, "round {round}: {told:?}");
            assert_eq!(told[0].0, json!(seq), "round {round}: the refusal names the start");
            assert!(told[0].1.starts_with("UR-12:"), "round {round}: {told:?}");
            assert!(!rx.begin(), "round {round}: nothing is planned now");
            let (items, plan, configs) = line_sizes(&core);
            assert!(items <= 4 && plan <= 3 && configs <= 3, "round {round}: {items} items, {plan} planned, {configs} configurations");
        }
        assert_eq!(segment_rows_of(&core), [(json!(0), serde_json::Value::Null)], "no refused segment has a row");
    }

    #[test]
    fn ur_17_stops_of_a_stopped_stream_leave_the_line_small() {
        // #145: a Stop of a stream that is off changes nothing; 5 000 of them, each followed by an idle `begin`, leave the line as it is.
        let (core, device, time, _) = super::super::test_support::rig_with_links(vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let mut rx = idle_after_the_first_segment(&core);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        for round in 1..=5_000i64 {
            let t = ms(10) * round;
            super::super::test_support::device_at(&core, &time, &device, t);
            book(&core, t, round as u64 + 1, Kind::Stop);
            super::super::test_support::device_at(&core, &time, &device, t + ms(1));
            assert!(!rx.begin());
            let (items, plan, configs) = line_sizes(&core);
            assert!(items <= 3 && plan <= 3 && configs <= 3, "round {round}: {items} items, {plan} planned, {configs} configurations");
        }
    }

    #[test]
    fn ur_17_starts_of_a_channel_less_stream_leave_the_line_small() {
        // #145: a linked stream with no channel has a line and an owner that never begins a segment (its plan stays empty), so every `start_rx` is an item and a configuration nothing
        // names: an idle `begin` folds them all, whatever the stream's channels.
        let (core, device, time, _) = super::super::test_support::rig_with_links(vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (to_rx, cmds) = std::sync::mpsc::channel();
        std::mem::forget(to_rx);
        let config = Config { channels: Channels::first(0), ratio: Rational::new(200, 1).unwrap() };
        let stream =
            ezsdr_radio::timeline::Stream { direction: Direction::Rx, origin: 0, config, lead: core.ticks(10_000_000), call: core.block_len as i64, allowance: core.ticks(DELIVERY_ALLOWANCE_NS) };
        lock(&core.streams).lines.insert(stream_key(Dir::Rx, 0), Line::new(stream));
        let mut rx = Rx::new(core.clone(), 0, cmds, None, None);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        for round in 1..=1_000i64 {
            let t = ms(10) * round;
            super::super::test_support::device_at(&core, &time, &device, t);
            book(&core, t, round as u64, Kind::Start { bound: None });
            assert_eq!(line_sizes(&core).0, 1, "round {round}: the start is an item");
            super::super::test_support::device_at(&core, &time, &device, t + ms(1));
            assert!(!rx.begin(), "round {round}: no segment to begin");
            assert_eq!(line_sizes(&core), (0, 0, 0), "round {round}: the idle turn folded the start and its configuration");
        }
    }

    #[test]
    fn ur_17_a_refused_start_still_finds_its_item() {
        // #145: uhd-rx may refuse the start it reads next, so a prune never passes that start's instant, even when `now` is already past it: a start booked at 30 ms, `now` at 35 ms, the
        // configure refused: the item is still there to be marked refused (a boundary of `now` alone would have folded it first).
        let refuse = crate::device::FakeFault::WrongRate { claimed: 1e6, applied: 1e6 - 1_000.0, nth: 0 };
        let (core, device, time, events) = super::super::test_support::rig_with(crate::device::FakeConfig { faults: vec![refuse], ..Default::default() }, vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let mut rx = idle_after_the_first_segment(&core);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(20), 2, Kind::Stop);
        book_start_of(&core, ms(30), 3, 41);
        super::super::test_support::device_at(&core, &time, &device, ms(35));
        assert!(rx.begin(), "the owner configured the segment");
        {
            let streams = lock(&core.streams);
            let line = streams.line(stream_key(Dir::Rx, 0)).unwrap();
            assert!(line.items.iter().any(|item| item.seq == 3 && item.refused), "the start is booked refused: {:?}", line.items);
            assert!(line.plan.iter().all(|segment| segment.by != Some(3)), "a refused start makes no segment");
        }
        // The configuration survived the idle prune and the device refused it: one refusal, naming the start's Action, by the device's own reason.
        let told = rejections(&events);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].0, json!(41));
        assert!(told[0].1.starts_with("UR-12:"), "{told:?}");
        assert!(segment_rows_of(&core).iter().all(|(_, sequence)| *sequence != json!(3)), "no row for the refused start");
    }

    #[test]
    fn ur_17_a_refused_start_s_configuration_goes_at_the_next_idle_turn() {
        // #145: a configuration is kept while a segment of the plan names its command. `Stop` at t1, a start at t1 + 50 ms refused at t1 + 20 ms, another turn at t1 + 30 ms: the start is
        // still an item (its instant is not before the boundary), no segment names it, and its configuration is gone.
        let refuse = crate::device::FakeFault::WrongRate { claimed: 1e6, applied: 1e6 - 1_000.0, nth: 0 };
        let (core, device, time, _) = super::super::test_support::rig_with(crate::device::FakeConfig { faults: vec![refuse], ..Default::default() }, vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let mut rx = idle_after_the_first_segment(&core);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let t1 = ms(100);
        super::super::test_support::device_at(&core, &time, &device, t1);
        book(&core, t1, 2, Kind::Stop);
        book(&core, t1 + ms(50), 3, Kind::Start { bound: None });
        super::super::test_support::device_at(&core, &time, &device, t1 + ms(20));
        assert!(rx.begin(), "refused");
        super::super::test_support::device_at(&core, &time, &device, t1 + ms(30));
        assert!(!rx.begin());
        let streams = lock(&core.streams);
        let key = stream_key(Dir::Rx, 0);
        let line = streams.line(key).unwrap();
        assert!(line.items.iter().any(|item| item.seq == 3 && item.refused), "the start is still an item: {:?}", line.items);
        assert!(!line.names(3));
        assert!(!streams.stream(key).configs.contains_key(&3), "no segment names the start, so its configuration is not kept");
    }

    #[test]
    fn ur_17_commands_received_while_a_segment_is_held_leave_at_the_next_idle_turn() {
        // #145, UR-17: while uhd-rx holds a segment the line also keeps the commands received meanwhile (a time-bounded growth: they arrive at the command rate); the next idle turn folds them.
        let (core, device, time, _) = super::super::test_support::rig_with_links(vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut rx, _) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(10), 1, Kind::Stop);
        for round in 0..1_000i64 {
            book(&core, ms(11) + round, round as u64 + 2, Kind::Stop);
        }
        assert!(line_sizes(&core).0 > 3, "the held segment's line keeps what arrived: {:?}", line_sizes(&core));
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.stream.is_none());
        super::super::test_support::device_at(&core, &time, &device, ms(100));
        assert!(!rx.begin());
        let (items, plan, configs) = line_sizes(&core);
        assert!(items <= 3 && plan <= 3 && configs <= 3, "one idle turn: {items} items, {plan} planned, {configs} configurations");
    }

    #[test]
    fn ur_17_a_turn_with_a_segment_held_prunes_nothing_and_a_begin_under_another_holder_reads_no_plan() {
        // #145: pruning belongs to the idle `begin`; `turn` with a stream held (`begin` is not called) and a `begin` while another holder has the streamer (it returns before the plan)
        // leave the items as they are.
        let (core, device, time, _) = super::super::test_support::rig_with_links(vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut rx, _) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        for (round, e) in [ms(1), ms(2), ms(3)].into_iter().enumerate() {
            book(&core, e, round as u64 + 1, Kind::Start { bound: None });
        }
        super::super::test_support::device_at(&core, &time, &device, ms(2_000));
        let before = line_sizes(&core);
        for _ in 0..20 {
            rx.turn();
        }
        assert_eq!(line_sizes(&core), before, "a held segment's turns fold nothing");
        let claim = lock(&core.streams).claim_owner(stream_key(Dir::Rx, 0)).expect("the streamer is free");
        rx.stream = None;
        assert!(!rx.begin(), "another holder owns the streamer");
        assert_eq!(line_sizes(&core), before, "begin returned before it read the plan");
        lock(&core.streams).give_back(claim);
    }

    #[test]
    fn ur_26_no_segment_begins_once_provider_stop_has_begun() {
        // UR-25, UR-26 (spec 22, VH-4; #58): `Provider::stop` ends the stream in the plan, so
        // uhd-rx starts no planned segment after it, the one a `start_rx` booked before it included.
        let (core, device, _, _) = super::super::test_support::rig_with_links(vec![link()]);
        let (mut rx, _) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(10), 1, Kind::Stop);
        book(&core, ms(11), 2, Kind::Start { bound: None });
        crate::provider::test_support::end_streams(&core, ms(5), false, false);
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.stream.is_none());
        assert!(!rx.begin());
        assert_eq!(device.calls().iter().filter(|c| c.starts_with("rx_start ")).count(), 1, "no successor start: {:?}", device.calls());
    }

    /// uhd-rx whose first stream delivered samples 0..10 000 (10 ms) and ended at its cut, then
    /// began the planned second segment: its timed start is queued in the device for `origin`.
    /// The device's clock and the Core's are held at 0 (a manual clock).
    struct Queued {
        core: Arc<Core>,
        device: Arc<crate::device::FakeDevice>,
        time: Arc<ezsdr_kernel::time::ManualTimeAuthority>,
        events: Arc<ezsdr_kernel::event::EventCollector>,
        link: Arc<dyn ezsdr_kernel::stream::DataLink>,
        rx: Rx,
        _guard: crate::host::Driver,
    }

    fn queued(origin: i64, faults: Vec<crate::device::FakeFault>) -> Queued {
        let link = link();
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, faults, ..crate::device::FakeConfig::default() }));
        let (core, time, events) = super::super::test_support::rig_on(device.clone(), vec![link.clone()], 2_000);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut rx, _) = rx(&core, 1);
        plan(&core, &[(0, Some(10_000), None), (origin, None, Some(1))]);
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.begin());
        assert!(device.calls().contains(&format!("rx_start 0 {origin}")), "the second start is queued: {:?}", device.calls());
        Queued { core, device, time, events, link, rx, _guard }
    }

    impl Queued {
        /// The device calls after the queued start.
        fn after_start(&self, origin: i64) -> Vec<String> {
            let calls = self.device.calls();
            let at = calls.iter().position(|call| *call == format!("rx_start 0 {origin}")).expect("the queued start");
            calls[at + 1..].to_vec()
        }

        /// The device's clock moved to just before `origin` and read through `origin` + 500 ms:
        /// only timeouts, so the queued start is gone.
        fn assert_silent_through(self, origin: i64) {
            super::super::test_support::device_at(&self.core, &self.time, &self.device, origin - self.core.ticks(50_000_000));
            for _ in 0..6 {
                assert_eq!(self.device.rx_recv(0, 2_000, Wall::from_millis(100), false), RxRecv::Timeout, "the cancelled start delivered: {:?}", self.device.calls());
            }
            assert!(self.device.time_now().unwrap() >= origin + self.core.ticks(500_000_000));
        }

        fn untimed_stops(&self) -> Vec<serde_json::Value> {
            lock(&self.core.rec).timing.iter().filter(|row| row["what"] == "rx_stop_untimed").cloned().collect()
        }
    }

    #[test]
    fn ur_26_a_cut_at_a_queued_origin_stops_the_stream_at_once() {
        // UR-17, UR-26 (#67): a plan that drops the queued segment (a `Stop`) or cuts it at its
        // first sample (`Provider::stop`, orderly or abort) is followed at once, whatever the
        // distance to the origin: one untimed stop, before the origin, which cancels the start
        // the device holds — no sample of it, no clock for it.
        for origin_ms in [300, 900, 1_100, 5_000] {
            for cut in ["stop", "provider stop", "provider abort"] {
                let case = format!("origin {origin_ms} ms, {cut}");
                let origin = lock_ticks(origin_ms);
                let mut q = queued(origin, Vec::new());
                match cut {
                    "stop" => plan(&q.core, &[(0, Some(10_000), None)]),
                    _ => {
                        let at = q.core.now();
                        let mut streams = lock(&q.core.streams);
                        streams.stop = Some((at, if cut == "provider abort" { StopMode::Abort } else { StopMode::Orderly }));
                        streams.end(&q.core, at, cut == "provider abort", false);
                        q.core.release_streams(streams);
                    }
                }
                q.rx.poll();
                assert!(q.rx.stream.is_none(), "{case}");
                assert_eq!(q.after_start(origin), ["rx_stop 0 now"], "{case}");
                let stops = q.untimed_stops();
                assert_eq!(stops.len(), 2, "{case}: the first stream's and the queued one's");
                assert_eq!((stops[1]["cut"].as_i64().unwrap(), stops[1]["at"].as_i64().unwrap()), (origin, 0), "{case}: {}", stops[1]);
                assert_eq!(q.core.rx_chain[0].lock().device(), RxDevice::Off, "{case}");
                assert_eq!(received(&q.link).len(), 1, "{case}: nothing of the queued start");
                assert_eq!(clocks(&q.core).len(), 1, "{case}: no clock for it");
                q.assert_silent_through(origin);
            }
        }
    }

    fn lock_ticks(ms: i64) -> i64 {
        ms * 200_000
    }

    #[test]
    fn ur_26_a_cut_after_a_queued_origin_keeps_the_stream() {
        // UR-17: a cut that leaves samples of the queued segment (index 5 000) does not stop it
        // before its origin; the stream waits and is stopped at the cut as before.
        let origin = lock_ticks(900);
        let mut q = queued(origin, Vec::new());
        plan(&q.core, &[(0, Some(10_000), None), (origin, Some(5_000), Some(1))]);
        q.rx.poll();
        assert!(q.rx.stream.is_some());
        assert!(q.after_start(origin).is_empty(), "no stop: {:?}", q.device.calls());
        assert_eq!(q.untimed_stops().len(), 1, "only the first stream's");
    }

    #[test]
    fn ur_26_a_cut_after_the_origin_of_a_silent_start_stops_at_once() {
        // UR-17: the plan drops the segment once its origin has passed and nothing came: the
        // stream is stopped at that poll (`at` at or after the origin), and what arrives later
        // is not published.
        let link = link();
        let (core, device, time, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, _) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        plan(&core, &[(0, Some(10_000), None), (ms(65), None, Some(1))]);
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.begin());
        assert!(device.calls().contains(&format!("rx_start 0 {}", ms(65))));
        time.advance_to(core.at(ms(80))).unwrap();
        plan(&core, &[(0, Some(10_000), None)]);
        rx.poll();
        assert!(rx.stream.is_none());
        let stops: Vec<_> = lock(&core.rec).timing.iter().filter(|r| r["what"] == "rx_stop_untimed").map(|r| r["at"].as_i64().unwrap()).collect();
        assert_eq!(stops.len(), 2);
        assert!(stops[1] >= ms(65), "the second stop after the origin: {stops:?}");
        rx.receive(samples(ms(65), 2_000));
        assert_eq!(received(&link).len(), 1, "nothing on a new clock");
        assert_eq!(core.clocks.sample_clock_records().len(), 1);
    }

    #[test]
    fn ur_26_a_stop_and_provider_stop_in_one_turn_stop_a_queued_start_once() {
        // UR-26: the plan drops the queued segment and `Provider::stop` cuts it, both before uhd-rx
        // reads: one stop, one row of each kind, the chain off, and the shutdown that follows
        // (orderly or abort) stops nothing again.
        for mode in [StopMode::Orderly, StopMode::Abort] {
            let origin = lock_ticks(900);
            let mut q = queued(origin, Vec::new());
            plan(&q.core, &[(0, Some(10_000), None)]);
            let at = q.core.now();
            {
                let mut streams = lock(&q.core.streams);
                streams.stop = Some((at, mode));
                streams.end(&q.core, at, mode == StopMode::Abort, false);
                q.core.release_streams(streams);
            }
            q.rx.poll();
            q.rx.command(RxCmd::Shutdown(mode));
            assert!(q.rx.stream.is_none());
            assert_eq!(q.after_start(origin), ["rx_stop 0 now"], "{mode:?}");
            assert_eq!(q.untimed_stops().len(), 2, "{mode:?}");
            assert_eq!(lock(&q.core.rec).applied.iter().filter(|row| row["key"] == "rx_stop").count(), 2, "{mode:?}");
            assert_eq!(q.core.rx_chain[0].lock().device(), RxDevice::Off, "{mode:?}");
            assert_eq!(clocks(&q.core).len(), 1, "{mode:?}");
        }
    }

    #[test]
    fn ur_26_a_start_after_a_cancelled_queued_start_delivers_at_its_own_origin() {
        // RM-25, UR-17 (#67): a `Stop` that drops the queued segment B, then a `start_rx` C: B's
        // start is stopped before its origin, C's start is issued at C's origin — not before B's
        // origin and its ready term — and the first block the device delivers is C's first
        // sample, on a clock of its own; B has no clock.
        let link = link();
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let (core, time, _events) = super::super::test_support::rig_on(device.clone(), vec![link.clone()], 2_000);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut rx, _) = rx(&core, 1);
        let key = stream_key(Dir::Rx, 0);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(10), 1, Kind::Stop);
        book(&core, ms(10), 2, Kind::Start { bound: None });
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.begin());
        let origin_b = lock(&core.streams).planned(key).iter().find(|planned| planned.segment.by == Some(2)).expect("B is planned").segment.origin;
        assert!(device.calls().contains(&format!("rx_start 0 {origin_b}")), "B is queued: {:?}", device.calls());
        super::super::test_support::device_at(&core, &time, &device, ms(20));
        assert!(ms(20) < origin_b);
        book(&core, ms(20), 3, Kind::Stop);
        book(&core, ms(20), 4, Kind::Start { bound: None });
        rx.poll();
        assert!(rx.stream.is_none(), "B is stopped before its origin");
        let origin_c = lock(&core.streams).planned(key).iter().find(|planned| planned.segment.by == Some(4)).expect("C is planned").segment.origin;
        assert!(origin_c >= origin_b, "RM-25: C starts at or after B's origin ({origin_c}, {origin_b})");
        assert!(rx.begin());
        let streams: Vec<_> = device.calls().into_iter().filter(|call| call.starts_with("rx_st")).collect();
        let (start_b, start_c) = (format!("rx_start 0 {origin_b}"), format!("rx_start 0 {origin_c}"));
        assert_eq!(streams[streams.len() - 3..], [start_b, "rx_stop 0 now".to_owned(), start_c], "B's start, its stop, C's start: {streams:?}");
        super::super::test_support::device_at(&core, &time, &device, origin_c + 1_000 * 200);
        let got = device.rx_recv(0, 1_000, Wall::from_millis(100), false);
        assert!(matches!(got, RxRecv::Samples { first_tick, .. } if first_tick == origin_c), "the device's first block is C's: {got:?}");
        rx.receive(got);
        let blocks = received(&link);
        assert_eq!(blocks.len(), 2, "A's block and C's: {blocks:?}");
        assert_ne!(blocks[0].0, blocks[1].0);
        assert_eq!((blocks[1].1, blocks[1].2), (0, 1_000), "C's first sample is index 0 on its own clock: {blocks:?}");
        assert_eq!(clocks(&core), [(0, Some(core.at(ms(10)).ticks_in(core.root).unwrap())), (origin_c, None)], "A and C, none for B");
    }

    #[test]
    fn ur_29_a_loss_found_before_the_stop_of_a_queued_start_makes_no_stop_call() {
        // UR-29: the loss is published while the start is queued; the plan uhd-rx reads then
        // ends the stream with no device call.
        let origin = lock_ticks(900);
        let mut q = queued(origin, Vec::new());
        // The first stream's own stop is booked by now; the loss must add none.
        let stops = q.untimed_stops().len();
        q.core.device_lost(Some(0), "test: loss while a start is queued");
        let calls = q.device.calls().len();
        q.rx.poll();
        assert!(q.rx.stream.is_none());
        assert_eq!(q.device.calls().len(), calls, "no device call after the loss: {:?}", q.device.calls());
        // The loss branch ends the stream before any stop is booked: the gate alone would return `None` after the `rx_stop_untimed` row of a stop never made.
        assert_eq!(q.untimed_stops().len(), stops, "no stop row for a stop never made: {:?}", q.untimed_stops());
        assert_eq!(q.core.rx_chain[0].lock().device(), RxDevice::Lost);
        assert_eq!(clocks(&q.core).len(), 1, "no clock for the queued start");
    }

    #[test]
    fn ur_29_a_stop_of_a_queued_start_that_finds_the_loss_publishes_it_once() {
        // UR-29: the device is lost between the plan read and the stop call: the stop's error
        // publishes the loss, once, and ends the stream with no clock.
        let origin = lock_ticks(900);
        let mut q = queued(origin, vec![crate::device::FakeFault::Lost(Wall::from_millis(5))]);
        plan(&q.core, &[(0, Some(10_000), None)]);
        // `device_at` reads the device's time back, which a lost device refuses.
        q.device.set_time(lock_ticks(6));
        q.time.advance_to(q.core.at(lock_ticks(6))).unwrap();
        q.rx.poll();
        assert!(q.rx.stream.is_none());
        assert!(q.core.is_lost());
        assert_eq!(q.core.rx_chain[0].lock().device(), RxDevice::Lost);
        assert_eq!(clocks(&q.core).len(), 1);
        let lost = q.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count();
        assert_eq!(lost, 1);
    }

    /// The transmit stream's line, as `Control::new` makes it for a transmit stream with one
    /// channel at 1 MS/s.
    fn tx_line(core: &Core) -> Line {
        Line::new(ezsdr_radio::timeline::Stream {
            direction: Direction::Tx,
            origin: 0,
            config: Config { channels: Channels::first(1), ratio: Rational::new(200, 1).unwrap() },
            lead: 0,
            call: core.block_len as i64,
            allowance: core.ticks(DELIVERY_ALLOWANCE_NS),
        })
    }

    #[test]
    fn ur_29_a_loss_ends_every_stream_once() {
        // RM-16, UR-29 (design 33 D15): the thread that finds the device lost books the loss
        // on every stream's line, once, each with the loss's instant and arrival order 0; a
        // `Provider::stop` booked after it books nothing more, and the receive stream's end
        // stays the loss's floor.
        let link = link();
        let (core, _, time, _) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, clock) = rx(&core, 1);
        let (rx_key, tx_key) = (stream_key(Dir::Rx, 0), stream_key(Dir::Tx, 0));
        lock(&core.streams).lines.insert(tx_key, tx_line(&core));
        rx.receive(samples(clock.instant(0), 3_000));
        time.advance_to(core.at(core.ticks(2_000_000))).unwrap();
        core.device_lost(Some(0), "test");
        let ends = |stream: StreamKey| -> Vec<(i64, u64, bool)> {
            let streams = lock(&core.streams);
            streams
                .line(stream)
                .expect("the line")
                .items
                .iter()
                .filter_map(|item| match item.kind {
                    Kind::End { abort } => Some((item.e, item.seq, abort)),
                    _ => None,
                })
                .collect()
        };
        let loss = core.ticks(2_000_000);
        assert_eq!(ends(rx_key), [(loss, 0, false)], "the receive line");
        assert_eq!(ends(tx_key), [(loss, 0, false)], "the transmit line");
        assert_eq!(lock(&core.streams).planned(rx_key)[0].segment.cut, Some(3_000), "the loss's floor");
        // `Provider::stop` after the loss books nothing more: `ended` is the instance's.
        {
            let mut streams = lock(&core.streams);
            streams.stop = Some((core.ticks(5_000_000), StopMode::Abort));
            streams.end(&core, core.ticks(5_000_000), true, false);
            core.release_streams(streams);
        }
        assert_eq!(ends(rx_key), [(loss, 0, false)], "the receive line after the stop");
        assert_eq!(ends(tx_key), [(loss, 0, false)], "the transmit line after the stop");
        assert_eq!(lock(&core.streams).planned(rx_key)[0].segment.cut, Some(3_000), "the end moved");
    }

    #[test]
    fn ur_25_the_line_lock_is_free_inside_every_receive_device_call() {
        // UR-25 (design 33 D15): uhd-rx holds no line lock across its device calls — the
        // streamer's reopen, the direction's configuration, the start, the receive call and
        // the untimed stop — and the spy proves the sequence passed each one.
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let (core, _, _) = super::super::test_support::rig_on(spy.clone(), vec![link()], 2_000);
        spy.watch(&core);
        let (mut rx, clock) = rx(&core, 1);
        // The running stream's receive call.
        assert_eq!(rx.turn(), Turn::Busy);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let key = stream_key(Dir::Rx, 0);
        let configs = [Config { channels: Channels::first(1), ratio: Rational::new(100, 1).unwrap() }, Config { channels: Channels::first(2), ratio: Rational::new(200, 1).unwrap() }];
        {
            let mut streams = lock(&core.streams);
            let mut line = streams.line(key).expect("the receive line").clone();
            line.plan = vec![
                Segment { origin: 0, cut: Some(1_000), config: line.stream.config, by: None, bound: None },
                Segment { origin: ms(65), cut: None, config: configs[0], by: Some(1), bound: None },
                Segment { origin: ms(200), cut: None, config: configs[1], by: Some(2), bound: None },
            ];
            streams.lines.insert(key, line);
            streams.stream_mut(key).configs.insert(1, Arc::new(ColdConfig::new(BTreeMap::new())));
            streams.stream_mut(key).configs.insert(2, Arc::new(ColdConfig::new(BTreeMap::new())));
        }
        // The cut ends the stream at the untimed stop; the next segment configures alone, the
        // one after it reopens the streamer for its channel count.
        rx.poll();
        rx.receive(samples(clock.instant(0), 1_000));
        assert!(rx.stream.is_none());
        assert!(rx.begin());
        core.rx_chain[0].lock().request_end_now();
        rx.try_end();
        assert!(rx.stream.is_none());
        assert!(rx.begin());
        for name in ["rx_open", "rx_start", "rx_recv", "rx_stop", "apply"] {
            assert!(spy.seen(name) > 0, "the spy never saw {name}");
        }
        assert_eq!(spy.seen("rx_open"), 2, "the reopen of the two-channel segment");
    }

    #[test]
    fn ur_25_a_refused_receive_owner_books_and_gives_back_in_one_line_section() {
        // UR-25 (S2, receive): uhd-rx books the refusal while its claim still holds the
        // streamer, in the section that holds the line.
        let refuse = crate::device::FakeFault::WrongRate { claimed: 1e6, applied: 1e6 - 1_000.0, nth: 0 };
        let (core, device, _, _) = super::super::test_support::rig_with(crate::device::FakeConfig { faults: vec![refuse], ..Default::default() }, vec![link()]);
        let (mut rx, _) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book(&core, ms(10), 1, Kind::Stop);
        book(&core, ms(20), 2, Kind::Start { bound: None });
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.stream.is_none());

        let (entered, reached) = std::sync::mpsc::channel();
        let (resume, wait) = std::sync::mpsc::channel();
        let wait = std::sync::Mutex::new(Some(wait));
        let (seen, holders) = std::sync::mpsc::channel();
        super::super::test_support::probe(&core, "refused_booking", move |streams| {
            if let Some(wait) = wait.lock().unwrap().take() {
                let streams = streams.expect("the caller's section");
                let _ = seen.send(streams.holder(stream_key(Dir::Rx, 0)));
                let _ = entered.send(());
                let _ = wait.recv();
            }
        });
        let owner = std::thread::spawn(move || {
            let mut rx = rx;
            assert!(rx.begin(), "the owner handled the refusal");
        });
        reached.recv_timeout(Wall::from_secs(10)).expect("the owner reached its refusal book");
        assert_eq!(holders.recv().unwrap(), Holder::Owner, "the claim still holds the stream");
        assert!(core.streams.try_lock().is_err(), "the refusal is booked under the line lock");
        let _ = resume.send(());
        owner.join().expect("the receive owner");
        let streams = lock(&core.streams);
        assert_eq!(streams.holder(stream_key(Dir::Rx, 0)), Holder::Free);
        assert!(!streams.reading(stream_key(Dir::Rx, 0)));
        assert!(streams.line(stream_key(Dir::Rx, 0)).unwrap().items.iter().any(|item| item.seq == 2 && item.refused), "the refusal is booked");
        drop(streams);
        assert_eq!(device.calls().iter().filter(|call| call.starts_with("rx_start")).count(), 1, "only the initial start: {:?}", device.calls());
    }

    #[test]
    fn ur_24_a_missed_start_after_a_loss_makes_no_restart_call() {
        // UR-24, UR-29: a missed-start retry that finds the device lost issues no `rx_start`.
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..Default::default() }));
        let (core, _time, _events) = super::super::test_support::rig_on_description(spy.clone(), vec![link()], BTreeMap::new(), super::super::test_support::default_description(2_000));
        spy.watch(&core);
        let _guard = super::super::test_support::clock_guard(&spy.host());
        let (mut rx, _) = rx(&core, 1);
        // The flag alone: a loss the plan has no end for yet, so the late command is a missed start that the gate stops (a published loss books an end, which makes it a late stop: below).
        core.set_lost_flag_only();
        let starts = spy.seen("rx_start");
        rx.receive(RxRecv::LateCommand);
        assert_eq!(spy.seen("rx_start"), starts, "a restart call after the loss: {:?}", spy.order());
        assert_eq!(core.device.refusals(), 0, "the Provider's own gate stopped the call: the Bundle refused nothing (UR-29, #129)");
    }

    #[test]
    fn rx1_ur_17_a_loss_or_a_stop_of_the_run_during_a_receive_makes_a_late_command_a_stop_late() {
        // UR-17, UR-24: a loss or `Provider::stop` booked while the owner was in `rx_recv` is a cut pending when its `LateCommand` returns (the owner reads the plan first): no
        // missed start, no `LATE_COMMAND`, no restart call, one `rx_stop_late`, the stream ended.
        for how in ["loss", "stop"] {
            let (core, device, _time, events) = super::super::test_support::rig_with_links(vec![link()]);
            let (mut rx, _) = rx(&core, 1);
            if how == "loss" {
                core.device_lost(Some(0), "test: lost while the owner was receiving");
            } else {
                let mut streams = lock(&core.streams);
                streams.stop = Some((0, StopMode::Orderly));
                streams.end(&core, 0, false, false);
                core.release_streams(streams);
            }
            let starts = rx_starts(&device);
            rx.receive(RxRecv::LateCommand);
            assert_eq!(rx_starts(&device), starts, "{how}: no restart");
            assert!(late_of(&drained(&events)).is_empty(), "{how}: no missed start is told");
            assert_eq!(timing_rows(&core, "rx_stop_late").len(), 1, "{how}");
            assert!(rx.stream.is_none(), "{how}: the stream ended");
        }
    }

    #[test]
    fn rx1_ur_17_a_loss_after_the_bound_makes_a_late_command_a_stop_late() {
        // UR-17, UR-29: a device loss booked at 26 ms, after a 2-sample segment's bound (25.002 ms), while the owner was in `rx_recv`: the loss is a booked end of the Run, so the late command is a stop
        // that came late, not a missed start: no `LATE_COMMAND`, no restart, one `rx_stop_late`. One-line wrong change: the predicate reads `streams.stop` only (`Provider::stop`'s), not `ended`.
        let (mut rx, core, device, time, events, _link) = bounded_rig(Some(2), true);
        time.advance_to(core.at(core.ticks(26_000_000))).unwrap();
        core.device_lost(Some(0), "test: lost after the bound, while the owner was receiving");
        let starts = rx_starts(&device);
        rx.receive(RxRecv::LateCommand);
        assert_eq!(rx_starts(&device), starts, "no restart");
        assert!(late_of(&drained(&events)).is_empty(), "no missed start is told");
        assert_eq!(timing_rows(&core, "rx_stop_late").len(), 1);
        assert!(rx.stream.is_none(), "the stream ended");
    }

    #[test]
    fn ur_29_a_loss_between_two_channels_of_a_configure_applies_no_more() {
        // UR-29, UR-36: a segment's configuration applies channel by channel; a loss published
        // after the first channel's apply stops the second's.
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let (core, _time, _events) = super::super::test_support::rig_on_description(spy.clone(), vec![link()], BTreeMap::new(), super::super::test_support::default_description(2_000));
        spy.watch(&core);
        let (mut rx, _) = rx_unopened(&core, 2);
        {
            let config = Config { channels: Channels::first(2), ratio: Rational::new(200, 1).unwrap() };
            let mut streams = lock(&core.streams);
            let key = stream_key(Dir::Rx, 0);
            streams.stream_mut(key).configs.insert(1, Arc::new(ColdConfig::new(core.description.defaults())));
            let mut line = streams.line(key).unwrap().clone();
            line.plan = vec![Segment { origin: core.ticks(50_000_000), cut: None, config, by: Some(1), bound: None }];
            streams.lines.insert(key, line);
        }
        let applies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (seen, lost) = (applies.clone(), core.clone());
        super::super::test_support::probe(&core, "apply", move |_| {
            if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                lost.device_lost(Some(0), "test: lost between two channels");
            }
        });
        rx.begin();
        let order = spy.order();
        let marked = order.iter().position(|call| *call == "mark_lost").expect("the loss was published");
        assert!(!order[marked + 1..].contains(&"apply"), "an apply after the loss: {order:?}");
        assert_eq!(core.device.refusals(), 0, "the Provider stopped the second apply itself: the Bundle refused nothing (UR-29, #129)");
    }

    #[test]
    fn ur_29_an_owner_does_not_configure_a_segment_a_stop_dropped_from_the_plan() {
        // UR-25, UR-36: a Stop booked between the owner's read of the plan and its configure
        // drops the not yet running segment; the owner makes no device call for it.
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let dynamic: Arc<dyn Device> = device.clone();
        let (core, _time, _events) = super::super::test_support::rig_on(dynamic, vec![link()], 2_000);
        let (_rx, _) = rx_unopened(&core, 1);
        plan(&core, &[(core.ticks(50_000_000), None, Some(1))]);
        let next = lock(&core.streams).planned(stream_key(Dir::Rx, 0))[0].clone();
        book(&core, core.ticks(1_000_000), 2, Kind::Stop);
        assert!(lock(&core.streams).planned(stream_key(Dir::Rx, 0)).iter().all(|planned| planned.segment != next.segment), "the Stop dropped the segment");
        let mark = device.calls().len();
        assert!(matches!(core.owner_configure(Dir::Rx, 0, &next), Ok(false)));
        assert!(device.calls()[mark..].is_empty(), "{:?}", &device.calls()[mark..]);
    }

    // ------------------------------------------------------------ note 47 stage 3: the configure and the start lead (RM-25, UR-25)

    /// uhd-rx with the manual clock held, one segment planned at `origin` begun by the command 1, and the owner's configure taking until
    /// `completion` (the probe moves the Core's clock and the device's together, as a slow `apply` does). Returns what `begin` left.
    fn begin_with_configure_ending_at(origin_ms: i64, completion_ns: i64) -> (Arc<Core>, Arc<crate::device::FakeDevice>, Vec<ezsdr_kernel::event::Event>, i64) {
        let config = crate::device::FakeConfig::default();
        let (core, device, time, events) = super::super::test_support::rig_with(config, vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut rx, _clock) = rx_unopened(&core, 1);
        let origin = core.ticks(origin_ms * 1_000_000);
        plan(&core, &[(origin, None, Some(1))]);
        let completion = core.ticks(completion_ns);
        let (probe_core, probe_device) = (core.clone(), device.clone());
        super::super::test_support::probe(&core, "apply", move |_| super::super::test_support::device_at(&probe_core, &time, &probe_device, completion));
        assert!(rx.begin());
        let emitted = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        (core, device, emitted, origin)
    }

    fn short_lead_events(events: &[ezsdr_kernel::event::Event]) -> Vec<&ezsdr_kernel::event::Event> {
        events.iter().filter(|event| event.kind.as_str() == kinds::START_LEAD_SHORT).collect()
    }

    #[test]
    fn ur_25_a_configure_that_leaves_less_than_the_declared_lead_reports_it_and_starts_at_the_origin() {
        // The declared command lead is 5 ms (2 ms device lead and 3 ms delivery allowance). The origin is 100 ms; the configure ends 4.5 ms before it.
        let (core, device, events, origin) = begin_with_configure_ending_at(100, 95_500_000);
        let short = short_lead_events(&events);
        assert_eq!(short.len(), 1, "{events:?}");
        let payload: ezsdr_radio::payloads::StartLeadShortPayload = serde_json::from_value(short[0].payload.clone()).unwrap();
        assert_eq!(payload.requested, core.at(origin));
        assert_eq!(payload.configured, core.at(core.ticks(95_500_000)));
        assert_eq!((payload.lead_left_ns, payload.min_lead_ns), (4_500_000, 5_000_000));
        assert_eq!(short[0].source, ezsdr_kernel::event::EventSource::Node { node: core.stream_node(Dir::Rx, 0) });
        assert_eq!(short[0].severity, Severity::Warning);
        // The start stays at the planned origin; nothing is late.
        assert!(device.calls().iter().any(|call| *call == format!("rx_start 0 {origin}")), "{:?}", device.calls());
        assert!(events.iter().all(|event| event.kind.as_str() != kinds::LATE_COMMAND));
        assert_eq!(lock(&core.streams).first_undelivered(stream_key(Dir::Rx, 0)), Some((origin, Config { channels: Channels::first(1), ratio: Rational::new(200, 1).unwrap() }, 0)));
    }

    #[test]
    fn ur_30_an_abort_booked_while_a_restart_is_configured_leaves_no_row_for_the_segment_that_delivered_nothing() {
        // UR-30, RM-43: a restart whose configure ran past its origin, with `Provider::stop(Abort)` booked after the configure and before the start's gate (so before the owner marked the
        // segment started): the segment was never started, so the end's booking floors it at sample 0; the owner then stops there, the segment delivered nothing and the UHD Module writes no
        // row for it, as for an abort after the origin before the first sample.
        let (core, device, time, _events) = super::super::test_support::rig_with(crate::device::FakeConfig::default(), vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let mut rx = idle_after_the_first_segment(&core);
        book(&core, core.ticks(100_000_000), 2, Kind::Start { bound: None });
        let origin = lock(&core.streams).planned(stream_key(Dir::Rx, 0)).last().expect("the restart is planned").segment.origin;
        super::super::test_support::device_at(&core, &time, &device, origin - core.ticks(60_000_000));
        let (hook_core, hook_device) = (core.clone(), device.clone());
        let seen_at = Arc::new(std::sync::atomic::AtomicI64::new(0));
        let recorded = seen_at.clone();
        super::super::test_support::probe(&core, "rx_segment_start_before_gate", move |_| {
            super::super::test_support::device_at(&hook_core, &time, &hook_device, origin + hook_core.ticks(5_000_000));
            let at = hook_core.now();
            recorded.store(at, std::sync::atomic::Ordering::SeqCst);
            lock(&hook_core.streams).end(&hook_core, at, true, false);
        });
        assert!(rx.begin());
        assert!(seen_at.load(std::sync::atomic::Ordering::SeqCst) > origin, "the end was booked after the planned origin, while the restart was configured");
        lock(&core.streams).record(&core);
        let rows = lock(&core.rec).segments.to_vec();
        assert!(rows.iter().all(|row| row["sequence"] != json!(2)), "a segment that delivered nothing has no row: {rows:?}");
    }

    /// An owner idle after its first segment, `start_rx` 2 booked and planned, and the clock 5 ms past the restart's origin (the device and the Core together): what `Provider::stop(Abort)` finds when
    /// the owner has not begun the restart. Returns the owner, the sender of its commands, the restart's origin and the device's call count.
    fn idle_before_a_restart_past_its_origin(
        core: &Arc<Core>,
        device: &Arc<crate::device::FakeDevice>,
        time: &Arc<ezsdr_kernel::time::ManualTimeAuthority>,
        past: bool,
    ) -> (Rx, std::sync::mpsc::Sender<RxCmd>, i64, usize) {
        let (handle, clock) = rx_setup(core, 1);
        let set = Channels::first(1);
        core.device.rx_open(0, &[0]).unwrap();
        lock(&core.streams).record_open(stream_key(Dir::Rx, 0), Some(set));
        core.device.rx_start(0, clock.origin).unwrap();
        let (to_rx, cmds) = std::sync::mpsc::channel();
        let mut owner = Rx::new(core.clone(), 0, cmds, Some((handle, set, clock.origin)), None);
        book(core, core.ticks(10_000_000), 1, Kind::Stop);
        owner.poll();
        owner.receive(samples(0, 10_000));
        assert!(owner.stream.is_none(), "the first segment ended at its cut");
        book(core, core.ticks(100_000_000), 2, Kind::Start { bound: None });
        let origin = lock(&core.streams).planned(stream_key(Dir::Rx, 0)).last().expect("the restart is planned").segment.origin;
        if past {
            super::super::test_support::device_at(core, time, device, origin + core.ticks(5_000_000));
        }
        (owner, to_rx, origin, device.calls().len())
    }

    /// `Provider::stop(Abort)` as it books the end: the stop, then the stream's end at `now`.
    fn book_abort(core: &Core) {
        let mut streams = lock(&core.streams);
        let at = core.now();
        streams.stop = Some((at, StopMode::Abort));
        streams.end(core, at, true, false);
    }

    /// Records the segments once and checks the rows of receive stream 0: the Run's first segment (no command) keeps its row, and `start_rx` 2, never started, has none.
    fn assert_no_row_for_the_restart(core: &Core) {
        lock(&core.streams).record(core);
        let rows: Vec<serde_json::Value> = lock(&core.rec).segments.iter().filter(|&row| row["direction"] == "rx").cloned().collect();
        let sequences: Vec<&serde_json::Value> = rows.iter().map(|row| &row["sequence"]).collect();
        assert_eq!(sequences, [&serde_json::Value::Null], "the first segment's row is kept and the restart has none: {rows:?}");
    }

    #[test]
    fn ur_30_an_abort_that_finds_an_idle_owner_leaves_no_row_for_the_restart_it_never_began() {
        // UR-30, RM-43: the owner is idle (it ended its first segment and has not read `start_rx` 2) when `Provider::stop(Abort)` books the end past the restart's origin; its next turn takes the
        // shutdown and returns. The restart was never started and delivered nothing: no row, and the device is called no more.
        let (core, device, time, _events) = super::super::test_support::rig_with(crate::device::FakeConfig::default(), vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut owner, to_rx, _origin, calls) = idle_before_a_restart_past_its_origin(&core, &device, &time, true);
        book_abort(&core);
        to_rx.send(RxCmd::Shutdown(StopMode::Abort)).unwrap();
        let mut turns = 0;
        while owner.turn() != Turn::Exit {
            turns += 1;
            assert!(turns < 20, "the owner took the shutdown");
        }
        assert_eq!(device.calls().len(), calls, "the owner made no device call: {:?}", &device.calls()[calls..]);
        assert_no_row_for_the_restart(&core);
    }

    #[test]
    fn ur_30_an_abort_between_the_owner_s_read_of_the_plan_and_its_configure_leaves_no_row() {
        // UR-30, RM-43: the owner read the restart from the plan before the abort was booked (the plan it holds has no cut); its configure finds the plan changed and does nothing, and the
        // shutdown ends it. No row for the restart, and no device call.
        let (core, device, time, _events) = super::super::test_support::rig_with(crate::device::FakeConfig::default(), vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut owner, to_rx, origin, calls) = idle_before_a_restart_past_its_origin(&core, &device, &time, true);
        let stale = lock(&core.streams).planned(stream_key(Dir::Rx, 0)).into_iter().find(|planned| planned.segment.origin == origin).expect("the owner read the restart");
        assert_eq!(stale.segment.cut, None, "the plan the owner holds has no cut");
        book_abort(&core);
        assert!(matches!(core.owner_configure(Dir::Rx, 0, &stale), Ok(false)));
        to_rx.send(RxCmd::Shutdown(StopMode::Abort)).unwrap();
        let mut turns = 0;
        while owner.turn() != Turn::Exit {
            turns += 1;
            assert!(turns < 20, "the owner took the shutdown");
        }
        assert_eq!(device.calls().len(), calls, "no device call: {:?}", &device.calls()[calls..]);
        assert_no_row_for_the_restart(&core);
    }

    #[test]
    fn ur_30_a_loss_after_an_abort_booked_before_the_start_gate_leaves_no_row_and_no_start() {
        // UR-30, RM-43, UR-29: the abort is booked after the restart's configure returned and before its start's gate, past its origin, and a loss is published there too: no start call, `started` never runs, and the
        // restart (cut at sample 0 by the abort) has no row.
        let (core, device, time, _events) = super::super::test_support::rig_with(crate::device::FakeConfig::default(), vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut owner, _to_rx, origin, calls) = idle_before_a_restart_past_its_origin(&core, &device, &time, false);
        let (hook_core, hook_device) = (core.clone(), device.clone());
        super::super::test_support::probe(&core, "rx_segment_start_before_gate", move |_| {
            super::super::test_support::device_at(&hook_core, &time, &hook_device, origin + hook_core.ticks(5_000_000));
            book_abort(&hook_core);
            hook_core.device_lost(Some(0), "test: lost after the abort, before the start's gate");
        });
        assert!(owner.begin());
        assert!(core.is_lost());
        assert!(owner.stream.is_none());
        assert!(!device.calls()[calls..].iter().any(|call| call.starts_with("rx_start")), "no start call: {:?}", &device.calls()[calls..]);
        assert_no_row_for_the_restart(&core);
    }

    #[test]
    fn ur_29_a_loss_published_just_before_the_segment_start_s_gate_makes_no_call() {
        // UR-29: a loss published after `begin` read `!is_lost()` and before the start's gate is taken makes no start call, and the segment ends as a loss seen earlier ends it.
        // One-line wrong change: no gate on the start: `seen("rx_start")` is 1.
        let (core, device, time, _events) = super::super::test_support::rig_with(crate::device::FakeConfig::default(), vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut rx, _clock) = rx_unopened(&core, 1);
        plan(&core, &[(core.ticks(100_000_000), None, Some(1))]);
        let hook_core = core.clone();
        super::super::test_support::probe(&core, "rx_segment_start_before_gate", move |_| hook_core.device_lost(Some(0), "test: lost before the segment start's gate"));
        assert!(rx.begin());

        assert!(core.is_lost(), "the pre-gate hook published the loss");
        assert!(!device.calls().iter().any(|call| call.starts_with("rx_start")), "the loss before the gate makes no start call: {:?}", device.calls());
        assert!(rx.stream.is_none());
        assert_eq!(core.device.refusals(), 0, "the Provider's own gate stopped the call: the Bundle refused nothing (UR-29, #129)");
        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Lost);
    }

    #[test]
    fn ur_29_a_loss_published_just_before_the_failed_declaration_s_stop_gate_makes_no_call() {
        // UR-29: a segment whose SampleClock cannot be declared (the id space is exhausted) is stopped again; a loss published before that stop's gate makes no stop call, the chain ends lost and the segment is refused.
        // One-line wrong change: no gate on that stop: `rx_stop` is called after the loss.
        let (core, device, time, events) = super::super::test_support::rig_with(crate::device::FakeConfig::default(), vec![link()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut rx, _clock) = rx_unopened(&core, 1);
        plan(&core, &[(core.ticks(100_000_000), None, Some(1))]);
        let top = ezsdr_kernel::id::ClockDomainId::local(u32::MAX - 1);
        core.clocks.register(ezsdr_kernel::time::ClockDomain::root(top, Rational::new(3, 1).unwrap(), ezsdr_kernel::time::EpochRef::Arbitrary { set_by: "test".to_owned() })).unwrap();
        let (hook_core, hook_device) = (core.clone(), device.clone());
        let stops_at_loss = Arc::new(std::sync::Mutex::new(None));
        let recorded = stops_at_loss.clone();
        super::super::test_support::probe(&core, "rx_declare_failed_stop_before_gate", move |_| {
            hook_core.device_lost(Some(0), "test: lost before the failed declaration's stop gate");
            *recorded.lock().unwrap() = Some(hook_device.calls().len());
        });
        assert!(rx.begin());

        let at_loss = stops_at_loss.lock().unwrap().expect("the pre-gate hook ran after the start succeeded");
        assert!(core.is_lost(), "the pre-gate hook published the loss");
        assert!(device.calls().iter().any(|call| call.starts_with("rx_start")), "the start was made: {:?}", device.calls());
        assert!(!device.calls()[at_loss..].iter().any(|call| call.starts_with("rx_stop")), "the loss before the gate makes no stop call: {:?}", device.calls());
        assert_eq!(core.device.refusals(), 0, "the Provider's own gate stopped the call: the Bundle refused nothing (UR-29, #129)");
        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Lost);
        assert!(rx.stream.is_none());
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(delivered.iter().filter(|event| event.kind.as_str() == kinds::COMMAND_REJECTED).count(), 1, "the segment is refused: {delivered:?}");
    }

    #[test]
    fn rx1_ur_25_a_refused_begin_leaves_the_cursor_where_it_was() {
        // UR-25: a booked start whose SampleClock cannot be declared (the id space is exhausted) is refused after its device start; the cursor stays where it was, as after a refused configure
        // (`refuse_segment`), so that a start the plan places before that origin afterwards still begins. One-line wrong change: `from` advanced before the declaration.
        let (core, _device, _, _) = super::super::test_support::rig_with(crate::device::FakeConfig::default(), vec![link()]);
        let (mut rx, _) = rx(&core, 1);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let key = stream_key(Dir::Rx, 0);
        book(&core, ms(10), 1, Kind::Stop);
        let id = ezsdr_kernel::event::ActionId(2);
        {
            let mut streams = lock(&core.streams);
            streams.stream_mut(key).configs.insert(2, Arc::new(ColdConfig::of(core.description.defaults(), id)));
            assert!(streams.book(&core, key, Item { e: ms(15), seq: 2, ready: 0, delivered: None, refused: false, kind: Kind::Start { bound: None } }, Some(id)));
        }
        rx.poll();
        rx.receive(samples(0, 10_000));
        let before = rx.from;
        let top = ezsdr_kernel::id::ClockDomainId::local(u32::MAX - 1);
        core.clocks.register(ezsdr_kernel::time::ClockDomain::root(top, Rational::new(3, 1).unwrap(), ezsdr_kernel::time::EpochRef::Arbitrary { set_by: "test".to_owned() })).unwrap();
        assert!(rx.begin());
        assert!(rx.stream.is_none());
        assert!(lock(&core.streams).line(key).unwrap().items.iter().any(|item| item.seq == 2 && item.refused), "the start is booked as refused");
        assert_eq!(rx.from, before, "a refused begin leaves the cursor");
    }

    #[test]
    fn ur_25_a_configure_that_leaves_the_declared_lead_whole_reports_nothing() {
        // Exactly the declared 5 ms before the origin, 25 ms before it (inside the 50 ms start lead), and the lattice-rounded origin itself.
        for completion in [95_000_000, 75_000_000, 0] {
            let (core, device, events, origin) = begin_with_configure_ending_at(100, completion);
            assert!(short_lead_events(&events).is_empty(), "completion {completion}: {events:?}");
            assert!(device.calls().iter().any(|call| *call == format!("rx_start 0 {origin}")));
            drop(core);
        }
    }

    /// What the fake device produces after a configure that ended at `completion_ns` for a segment planned at 100 ms: `begin`, then the clock at the
    /// origin, one receive turn (the fake's `LateCommand` is the owner's input, not injected), then the clock past the restart and a second turn that
    /// delivers its first block. Returns the events, the first block's header and the restart instant `rx_restart` recorded.
    fn begin_and_recover_from_a_missed_start(completion_ns: i64, faults: Vec<crate::device::FakeFault>) -> (Arc<Core>, Vec<ezsdr_kernel::event::Event>, ezsdr_kernel::stream::BlockHeader, i64, i64) {
        let link = link();
        let config = crate::device::FakeConfig { faults, ..crate::device::FakeConfig::default() };
        let (core, device, time, events) = super::super::test_support::rig_with(config, vec![link.clone()]);
        let _guard = super::super::test_support::clock_guard(&device.host());
        super::super::test_support::device_at(&core, &time, &device, 0);
        let (mut rx, _clock) = rx_unopened(&core, 1);
        let origin = core.ticks(100_000_000);
        plan(&core, &[(origin, None, Some(1))]);
        let completion = core.ticks(completion_ns);
        let (probe_core, probe_device, probe_time) = (core.clone(), device.clone(), time.clone());
        super::super::test_support::probe(&core, "apply", move |_| super::super::test_support::device_at(&probe_core, &probe_time, &probe_device, completion));
        assert!(rx.begin());
        // The device's time reaches the origin (5 ms past it or the configure's end, so a missing late report fails the restart lookup below instead of
        // hanging the turn), and the fake reports the timed command late.
        super::super::test_support::device_at(&core, &time, &device, origin.max(completion) + core.ticks(5_000_000));
        rx.turn();
        let restart = lock(&core.rec).timing.iter().find(|row| row["what"] == "rx_restart").expect("the owner restarted the missed start")["at"].as_i64().unwrap();
        super::super::test_support::device_at(&core, &time, &device, restart + core.ticks(5_000_000));
        rx.turn();
        let header = link.receive().expect("the restarted stream's first block").0.header().clone();
        let emitted = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        (core, emitted, header, origin, restart)
    }

    #[test]
    fn ur_25_a_configure_that_ends_after_the_origin_is_a_missed_start_reported_once() {
        // The configure ends 20 ms past the origin: no pre-start report (the device's own late report owns it), and the missed start restarts once;
        // the first block carries GAP_BEFORE with the samples between the origin and the restart, and the origin is unchanged.
        let (core, emitted, header, origin, restart) = begin_and_recover_from_a_missed_start(120_000_000, Vec::new());
        assert!(short_lead_events(&emitted).is_empty(), "a configure past the origin never reports a short lead: {emitted:?}");
        let late: Vec<_> = emitted.iter().filter(|event| event.kind.as_str() == kinds::LATE_COMMAND).collect();
        assert_eq!(late.len(), 1, "{emitted:?}");
        let payload: LateCommandPayload = serde_json::from_value(late[0].payload.clone()).unwrap();
        assert_eq!((payload.requested, payload.applied), (core.at(origin), Some(core.at(restart))));
        assert!(restart >= core.ticks(120_000_000), "the restart waits the start lead after now");
        assert_eq!((header.flags, header.lost), (BlockFlags::GAP_BEFORE, Some(((restart - origin) / 200) as u64)));
    }

    #[test]
    fn ur_25_a_short_lead_and_a_missed_start_are_each_reported_once() {
        // The configure ends 4.5 ms before the origin (a short lead), and the fake reports that timed start late anyway (`LateStart`): one
        // START_LEAD_SHORT, then one LATE_COMMAND, the restart emitting no second short lead, and the first block carries the gap to the restart.
        let (core, emitted, header, origin, restart) = begin_and_recover_from_a_missed_start(95_500_000, vec![crate::device::FakeFault::LateStart]);
        let order: Vec<&str> = emitted.iter().map(|event| event.kind.as_str()).filter(|kind| *kind == kinds::START_LEAD_SHORT || *kind == kinds::LATE_COMMAND).collect();
        assert_eq!(order, [kinds::START_LEAD_SHORT, kinds::LATE_COMMAND], "{emitted:?}");
        assert_eq!(emitted.iter().find(|event| event.kind.as_str() == kinds::LATE_COMMAND).map(|event| event.payload["requested"].clone()), Some(serde_json::to_value(core.at(origin)).unwrap()));
        assert_eq!((header.flags, header.lost), (BlockFlags::GAP_BEFORE, Some(((restart - origin) / 200) as u64)));
    }

    #[test]
    fn ur_25_a_refused_start_is_labelled_as_a_command_with_the_start_s_id() {
        // The start's refusal names the `start_rx` Action by its id with kind `command`; a failed `rx_stop` is kind `stop`.
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig {
            clock: crate::ClockMode::Manual,
            faults: vec![crate::device::FakeFault::RxApplyFails],
            ..crate::device::FakeConfig::default()
        }));
        let dynamic: Arc<dyn Device> = device.clone();
        let (core, _time, events) = super::super::test_support::rig_on(dynamic, vec![link()], 2_000);
        let (mut rx, _) = rx_unopened(&core, 1);
        plan(&core, &[(core.ticks(50_000_000), None, Some(1))]);
        lock(&core.streams).stream_mut(stream_key(Dir::Rx, 0)).configs.insert(1, Arc::new(ColdConfig::of(core.description.defaults(), ezsdr_kernel::event::ActionId(41))));
        rx.begin();
        let refused: Vec<_> = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == kinds::COMMAND_REJECTED).collect();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!((refused[0].payload["kind"].as_str(), &refused[0].payload["action"]), (Some("command"), &serde_json::json!(41)));
    }

    #[test]
    fn ur_25_a_booking_the_timeline_cannot_represent_is_refused_with_the_kind_of_its_action() {
        // RM-25: a start whose origin overflows the tick range is refused at its booking, and the refusal is of kind `command`, the booked Action's.
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link()]);
        let (_rx, _) = rx_unopened(&core, 1);
        let key = stream_key(Dir::Rx, 0);
        let mut streams = lock(&core.streams);
        assert!(streams.book(&core, key, Item { e: 0, seq: 1, ready: 0, delivered: None, refused: false, kind: Kind::Stop }, None));
        assert!(!streams.book(&core, key, Item { e: i64::MAX, seq: 2, ready: 0, delivered: None, refused: false, kind: Kind::Start { bound: None } }, Some(ezsdr_kernel::event::ActionId(2))));
        core.release_streams(streams);
        let refused: Vec<_> = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == kinds::COMMAND_REJECTED).collect();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!((refused[0].payload["kind"].as_str(), &refused[0].payload["action"]), (Some("command"), &serde_json::json!(2)), "the booked Action's kind and id");
        assert!(refused[0].payload["reason"].as_str().unwrap().starts_with("RM-25:"));
    }

    #[test]
    fn ur_36_owner_configure_takes_each_command_s_own_snapshot() {
        // UR-36: each segment's configure applies its own command's snapshot, not the values of the one before, and a command with the same
        // values as the one before still configures (the device may have been retuned by a refusal's partial apply).
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let dynamic: Arc<dyn Device> = device.clone();
        let (core, _time, _events) = super::super::test_support::rig_on(dynamic, vec![link()], 2_000);
        let (_rx, _) = rx_unopened(&core, 1);
        plan(&core, &[(core.ticks(50_000_000), None, Some(1)), (core.ticks(150_000_000), None, Some(2)), (core.ticks(250_000_000), None, Some(3))]);
        let snapshot = |frequency: f64| {
            let mut config = core.description.defaults();
            config.insert(super::super::core::key("radio.rx.c0.frequency_hz"), ezsdr_kernel::spec::Value::num(frequency).unwrap());
            Arc::new(ColdConfig::new(config))
        };
        {
            let mut streams = lock(&core.streams);
            let stream = stream_key(Dir::Rx, 0);
            streams.stream_mut(stream).configs.insert(1, snapshot(2.0e9));
            streams.stream_mut(stream).configs.insert(2, snapshot(3.0e9));
            streams.stream_mut(stream).configs.insert(3, snapshot(3.0e9));
        }
        let planned = lock(&core.streams).planned(stream_key(Dir::Rx, 0));
        let applies = || device.calls().iter().filter(|call| call.starts_with("apply rx 0")).cloned().collect::<Vec<_>>();
        assert!(core.owner_configure(Dir::Rx, 0, &planned[0]).unwrap());
        assert_eq!(applies().len(), 1);
        assert!(applies()[0].contains("freq=2000000000"), "{:?}", applies());
        assert!(core.owner_configure(Dir::Rx, 0, &planned[1]).unwrap());
        assert_eq!(applies().len(), 2);
        assert!(applies()[1].contains("freq=3000000000"), "the new command's own snapshot: {:?}", applies());
        assert!(core.owner_configure(Dir::Rx, 0, &planned[2]).unwrap());
        assert_eq!(applies().len(), 3, "a command with the same values configures again: {:?}", device.calls());
    }

    // ------------------------------------------------- 4b-2b-2b: the P5 and P6 rules (UR-18, UR-26)

    #[test]
    fn ur_26_a_reached_stop_cut_survives_a_later_abort_while_a_loss_is_pending() {
        // UR-18, UR-26 (P5): a `Stop` at 6 ms cuts the segment at sample 6 000 (1 200 000 root
        // ticks ÷ 200) and the sequence report is still pending; a later abort lowers the chain's
        // cut to the first sample not delivered (1 000) but not the stream's end, which is the
        // plan's cut while a report is pending: the tail is that gap (5 000 = 6 000 − 1 000), the
        // clock ends at 1 200 000, and delivery stops at 1 000. The rule reads the plan, not
        // `now`: the `off` row books the abort ten ticks before the cut's instant. The `rx_stop`
        // row names the same cut: its `at` is the instant the clock ends at.
        for (how, lattice) in [("direct", "on"), ("direct", "off"), ("published", "on"), ("published", "off"), ("in flight", "on"), ("in flight", "off")] {
            let case = format!("{how}, {lattice}");
            let link = link();
            let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            let ms = |n: i64| core.ticks(n * 1_000_000);
            rx.receive(samples(clock.instant(0), 1_000));
            rx.receive(RxRecv::Overflow { out_of_sequence: true });
            // The cut is the first sample at or after the Stop's tick: 6 000 for 6 ms, and still
            // 6 000 for the half sample before its instant, ceil(1 199 900 / 200).
            let stop_at = if lattice == "on" { ms(6) } else { ms(6) - 100 };
            book(&core, stop_at, 1, Kind::Stop);
            rx.poll();
            let now = if lattice == "on" { ms(7) } else { stop_at + 10 };
            time.advance_to(core.at(now)).unwrap();
            assert!(rx.stream.is_some(), "{case}: the stream still runs when the abort arrives");
            assert_eq!(lock(&core.streams).planned(stream_key(Dir::Rx, 0))[0].segment.cut, Some(6_000), "{case}: the Stop's cut is in the plan");
            assert_eq!(core.rx_chain[0].lock().cut(), Some(clock.instant(6_000)), "{case}: the Stop's cut took effect");
            assert_eq!(rx.stream.as_ref().unwrap().expected, 1_000, "{case}");
            assert_eq!(lock(&core.rec).stats["rx_overflows"], 1, "{case}");
            if lattice == "on" {
                assert!(now > clock.instant(6_000), "{case}: the abort is after the cut's instant");
            } else {
                assert!(now < clock.instant(6_000), "{case}: the abort is before the cut's instant");
            }
            if how != "direct" {
                // As `Provider::stop(abort)` books it (UR-26).
                let mut streams = lock(&core.streams);
                streams.stop = Some((now, StopMode::Abort));
                streams.end(&core, now, true, false);
                core.release_streams(streams);
                assert_eq!(lock(&core.streams).stop, Some((now, StopMode::Abort)), "{case}: the abort was published");
            }
            if how == "in flight" {
                // The receive that was in flight when the abort was published: only the abort's cut
                // bounds it, not the plan's cut past it.
                rx.receive(samples(clock.instant(3_000), 4_000));
            } else {
                rx.command(RxCmd::Shutdown(StopMode::Abort));
            }
            assert!(rx.stream.is_none(), "{case}: the abort ends the stream");
            assert_eq!(received(&link), [(clock.domain, 0, 1_000)], "{case}: the prefix only: delivery follows the first sample not delivered, not the plan's cut");
            let got = overflow_events(&events);
            assert_eq!(got.len(), 1, "{case}: one tail, and no block's: {got:?}");
            assert_tail(&got[0], &core, TimePoint::new(clock.domain, 1_000), RxOverflowCause::Sequence, 5_000);
            assert_eq!(clocks(&core), [(0, Some(clock.instant(6_000)))], "{case}: the Stop's cut is the end, not the abort's");
            let applied = lock(&core.rec).applied.clone();
            let stops: Vec<_> = applied.iter().filter(|row| row["key"] == "rx_stop").collect();
            assert_eq!(stops.len(), 1, "{case}: {applied:?}");
            assert_eq!(stops[0]["at"]["ticks"].as_i64(), Some(clock.instant(6_000)), "{case}: the row names the cut the clock ends at: {}", stops[0]);
        }
    }

    #[test]
    fn ur_26_a_stop_cut_with_no_loss_report_does_not_survive_an_abort_and_a_plain_abort_has_no_tail() {
        // UR-18, UR-26 (P5's controls). (i) A `Stop` at 1 ms cut the chain at 1 000 and no report
        // ever came: the abort at 5 ms ends the stream at the first sample not delivered (300), not
        // at the Stop's cut, and makes no tail. (ii) An overrun is pending and no Stop exists: the
        // abort's own cut is the first sample not delivered (1 000, which its `End` carries into
        // the plan), so the gap is 0 and no tail is made.
        {
            let link = link();
            let (core, _device, time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            let ms = |n: i64| core.ticks(n * 1_000_000);
            rx.receive(samples(clock.instant(0), 300));
            book(&core, ms(1), 1, Kind::Stop);
            rx.poll();
            assert_eq!(lock(&core.streams).planned(stream_key(Dir::Rx, 0))[0].segment.cut, Some(1_000), "(i): the Stop's cut is in the plan");
            assert_eq!(core.rx_chain[0].lock().cut(), Some(clock.instant(1_000)), "(i): the Stop's cut took effect");
            assert!(rx.stream.is_some(), "(i)");
            let now = ms(5);
            time.advance_to(core.at(now)).unwrap();
            {
                // As `Provider::stop(abort)` books it (UR-26).
                let mut streams = lock(&core.streams);
                streams.stop = Some((now, StopMode::Abort));
                streams.end(&core, now, true, false);
                core.release_streams(streams);
            }
            assert_eq!(lock(&core.streams).stop, Some((now, StopMode::Abort)), "(i): the abort was published");
            rx.command(RxCmd::Shutdown(StopMode::Abort));
            assert!(rx.stream.is_none(), "(i)");
            assert_eq!(received(&link), [(clock.domain, 0, 300)], "(i): the prefix only");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(300)))], "(i): the end is the first sample not delivered, not the Stop's cut");
            let got = overflow_events(&events);
            assert!(got.is_empty(), "(i): no report, no tail: {got:?}");
        }
        {
            let link = link();
            let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, clock) = rx(&core, 1);
            let ms = |n: i64| core.ticks(n * 1_000_000);
            rx.receive(samples(clock.instant(0), 1_000));
            rx.receive(RxRecv::Overflow { out_of_sequence: false });
            assert_eq!(rx.stream.as_ref().unwrap().pending.len(), 1, "(ii): the overrun is pending");
            assert_eq!(lock(&core.rec).stats["rx_overflows"], 1, "(ii)");
            let now = ms(5);
            {
                // As `Provider::stop(abort)` books it (UR-26).
                let mut streams = lock(&core.streams);
                streams.stop = Some((now, StopMode::Abort));
                streams.end(&core, now, true, false);
                core.release_streams(streams);
            }
            assert_eq!(lock(&core.streams).planned(stream_key(Dir::Rx, 0))[0].segment.cut, Some(1_000), "(ii): the abort's own cut is the first sample not delivered");
            assert!(rx.stream.is_some(), "(ii): publishing alone ends nothing");
            rx.poll();
            assert!(rx.stream.is_none(), "(ii): the owner ends the stream at the abort");
            assert_eq!(received(&link), [(clock.domain, 0, 1_000)], "(ii): the prefix only");
            assert_eq!(clocks(&core), [(0, Some(clock.instant(1_000)))], "(ii): the abort's own cut is the end");
            let got = overflow_events(&events);
            assert!(got.is_empty(), "(ii): a loss of 0 makes no tail: {got:?}");
        }
    }

    /// What a P6 test reads once B is the active stream: B's clock and its origin, in the future of
    /// the device's clock (0).
    struct Successor {
        core: Arc<Core>,
        rx: Rx,
        link: Arc<dyn ezsdr_kernel::stream::DataLink>,
        events: Arc<ezsdr_kernel::event::EventCollector>,
        time: Arc<ezsdr_kernel::time::ManualTimeAuthority>,
        clock: Clock,
        origin: i64,
    }

    /// uhd-rx after A (samples 0…10 000, ended at a `Stop`'s cut at 10 ms) has begun its successor B
    /// at B's own origin (15 ms plus the start lead), the device's clock still at 0. With `spy`, A's
    /// stop is that spy's one refusal: the chain is left Uncertain, with no loss, and B begins on it.
    fn successor(spy: Option<&Arc<super::super::test_support::LockSpy>>) -> Successor {
        let link = link();
        let device: Arc<dyn Device> = match spy {
            Some(spy) => spy.clone(),
            None => Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() })),
        };
        let (core, time, events) = super::super::test_support::rig_on(device, vec![link.clone()], 2_000);
        if let Some(spy) = spy {
            spy.watch(&core);
        }
        let (mut rx, clock_a) = rx(&core, 1);
        book(&core, core.ticks(10_000_000), 1, Kind::Stop);
        book(&core, core.ticks(15_000_000), 2, Kind::Start { bound: None });
        rx.poll();
        rx.receive(samples(0, 10_000));
        assert!(rx.stream.is_none(), "A ends at its Stop's cut");
        assert_eq!(received(&link), [(clock_a.domain, 0, 10_000)], "A's prefix, up to its cut");
        if spy.is_some() {
            assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Uncertain, "A's stop was refused without losing the device");
        }
        assert!(rx.begin(), "the successor begins");
        let stream = rx.stream.as_ref().expect("B is the active stream");
        assert!(rx.successor, "the owner remembers the stream it ended");
        let (clock, origin) = (stream.clock, stream.clock.origin);
        Successor { core, rx, link, events, time, clock, origin }
    }

    #[test]
    fn ur_18_a_late_overflow_before_the_next_stream_s_first_block_makes_no_event() {
        // UR-18 (P6, S16a): a report that reaches a successor before its origin is the previous
        // stream's: it is counted and noted, not pending on B. B's first block starts at its
        // expected sample 0, so it has no flags and no `lost`, and no overrun event is made.
        let Successor { mut rx, link, events, core, clock, .. } = successor(None);
        assert!(core.now() < clock.origin, "the report arrives before B's origin");
        let before = lock(&core.rec).stats["rx_overflows"];
        assert_eq!(before, 0, "a fresh successor rig counted no report");
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        assert!(rx.stream.as_ref().unwrap().pending.is_empty(), "the report did not reach B");
        assert_eq!(lock(&core.rec).stats["rx_overflows"], before + 1, "the gated report is counted once");
        rx.receive(samples(clock.instant(0), 1_000));
        let block = link.receive().expect("B's first block").0;
        assert_eq!((block.header().flags, block.header().lost), (BlockFlags::NONE, None), "B's block at its expected sample takes nothing from the report");
        assert!(overflow_events(&events).is_empty(), "the gated report makes no event");
        let rows: Vec<_> = lock(&core.rec).timing.iter().filter(|row| row["what"] == "rx_report_before_origin").cloned().collect();
        assert_eq!(rows.len(), 1, "one gate row: {rows:?}");
        assert_eq!(rows[0]["origin"].as_i64(), Some(clock.origin), "{rows:?}");
    }

    #[test]
    fn ur_18_a_late_overflow_does_not_mark_the_next_stream_s_first_jump_block() {
        // UR-18 (P6, S16b): the same gated report, then B's first kept block starts at sample 2:
        // the jump is B's own, an unannounced sequence discontinuity — not a restart, which would
        // put the previous stream's overrun on this stream's block — and no overrun event is made.
        let Successor { mut rx, link, events, core, clock, .. } = successor(None);
        assert!(core.now() < clock.origin, "the report arrives before B's origin");
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        rx.receive(samples(clock.instant(2), 1_000));
        let block = link.receive().expect("B's first block").0;
        assert_eq!((block.header().flags, block.header().lost), (BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, Some(2)), "the gated overrun adds no RESTARTED");
        assert!(overflow_events(&events).is_empty(), "the gated report makes no event");
    }

    #[test]
    fn ur_18_a_genuine_overflow_is_kept() {
        // UR-18 (P6, S16c): at or after its origin a report is B's. (1) At exactly B's origin the
        // overrun is pending: its first block (a jump to 2) is `GAP_BEFORE | RESTARTED` with `lost`
        // 2, and one RX_OVERFLOW names the overrun at B's expected sample 0. (2) A rig's first
        // stream has no earlier stream to have reported before its origin, so its report is kept
        // before the origin too.
        {
            let Successor { mut rx, link, events, core, time, clock, origin } = successor(None);
            time.advance_to(core.at(origin)).unwrap();
            assert_eq!(core.now(), origin, "the report arrives at B's origin");
            rx.receive(RxRecv::Overflow { out_of_sequence: false });
            assert_eq!(rx.stream.as_ref().unwrap().pending.len(), 1, "the report is B's");
            rx.receive(samples(clock.instant(2), 1_000));
            let block = link.receive().expect("B's first block").0;
            assert_eq!((block.header().flags, block.header().lost), (BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(2)));
            let got = overflow_events(&events);
            assert_eq!(got.len(), 1, "{got:?}");
            assert_tail(&got[0], &core, TimePoint::new(clock.domain, 0), RxOverflowCause::Overrun, 2);
            assert!(lock(&core.rec).timing.iter().all(|row| row["what"] != "rx_report_before_origin"), "no gate row at the origin");
        }
        {
            let link = link();
            let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
            let (mut rx, _) = rx_unopened(&core, 1);
            let origin = core.ticks(5_000_000);
            plan(&core, &[(origin, None, Some(1))]);
            assert!(rx.begin(), "the first segment begins");
            let clock = rx.stream.as_ref().expect("the first stream").clock;
            assert!(!rx.successor, "no earlier stream: not a successor");
            assert!(core.now() < clock.origin, "the report arrives before the origin");
            rx.receive(RxRecv::Overflow { out_of_sequence: false });
            assert_eq!(rx.stream.as_ref().unwrap().pending.len(), 1, "the first stream keeps its report");
            rx.receive(samples(clock.instant(2), 1_000));
            let block = link.receive().expect("the first block").0;
            assert_eq!((block.header().flags, block.header().lost), (BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(2)));
            let got = overflow_events(&events);
            assert_eq!(got.len(), 1, "{got:?}");
            assert_tail(&got[0], &core, TimePoint::new(clock.domain, 0), RxOverflowCause::Overrun, 2);
            assert!(lock(&core.rec).timing.iter().all(|row| row["what"] != "rx_report_before_origin"), "no gate row on a first stream");
        }
    }

    #[test]
    fn ur_18_the_origin_gate_is_strict() {
        // UR-18 (P6, S16e): the gate is `now < origin` itself, so a report one tick before a
        // successor's origin is the previous stream's, and one at the origin is the successor's.
        {
            let Successor { mut rx, link, events, core, time, clock, origin } = successor(None);
            time.advance_to(core.at(origin - 1)).unwrap();
            assert_eq!(core.now(), origin - 1, "one tick before B's origin");
            rx.receive(RxRecv::Overflow { out_of_sequence: false });
            rx.receive(samples(clock.instant(2), 1_000));
            let block = link.receive().expect("B's first block").0;
            assert_eq!((block.header().flags, block.header().lost), (BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, Some(2)), "one tick before the origin is gated");
            assert!(overflow_events(&events).is_empty(), "no event from the gated report");
        }
        {
            let Successor { mut rx, link, events, core, time, clock, origin } = successor(None);
            time.advance_to(core.at(origin)).unwrap();
            assert_eq!(core.now(), origin, "at B's origin");
            rx.receive(RxRecv::Overflow { out_of_sequence: false });
            rx.receive(samples(clock.instant(2), 1_000));
            let block = link.receive().expect("B's first block").0;
            assert_eq!((block.header().flags, block.header().lost), (BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(2)), "at the origin the report is B's");
            assert_eq!(overflow_events(&events).len(), 1, "B's overrun makes its event");
        }
    }

    #[test]
    fn ur_18_a_failed_stop_does_not_stop_the_gate() {
        // UR-18 (P6, S16f): A's stop was refused without losing the device, which leaves the chain
        // Uncertain; B still begins as a successor — the record of the end is the stream's, not the
        // stop's — so a report before B's origin is still gated.
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        spy.refuse_rx_stop(crate::DeviceError::failed("test: scripted rx_stop refusal"));
        let Successor { mut rx, link, events, core, clock, .. } = successor(Some(&spy));
        assert_eq!(spy.seen("rx_stop"), 1, "A's stop went out once: {:?}", spy.order());
        assert_eq!(core.rx_chain[0].lock().device(), RxDevice::Armed { at: clock.origin }, "B began on the uncertain chain: {:?}", spy.order());
        assert!(core.now() < clock.origin, "the report arrives before B's origin");
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        rx.receive(samples(clock.instant(2), 1_000));
        let block = link.receive().expect("B's first block").0;
        assert_eq!((block.header().flags, block.header().lost), (BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, Some(2)), "the gate held after the refused stop");
        assert!(overflow_events(&events).is_empty(), "no event from the gated report");
        let rows: Vec<_> = lock(&core.rec).timing.iter().filter(|row| row["what"] == "rx_report_before_origin").cloned().collect();
        assert_eq!(rows.len(), 1, "one gate row: {rows:?}");
    }

    #[test]
    fn ur_18_the_origin_gate_covers_every_report_class() {
        // UR-18 (P6, S16g): every device report class is gated before a successor's origin — the
        // two loss classes counted once, an alignment not counted — leaving nothing on B's first
        // jump block; at or after the origin each is B's, with the flags
        // `ur_19_reports_before_one_block_keep_each_kind` gives it.
        for (what, report, gated, kept, overflows) in [
            ("overrun", RxRecv::Overflow { out_of_sequence: false }, BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, 1),
            ("sequence error", RxRecv::Overflow { out_of_sequence: true }, BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, 1),
            ("bad packet", RxRecv::BadPacket, BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, 1),
            ("alignment", RxRecv::Alignment, BlockFlags::GAP_BEFORE | BlockFlags::SEQ_DISCONTINUITY, BlockFlags::GAP_BEFORE | BlockFlags::ALIGNMENT, 0),
        ] {
            {
                let Successor { mut rx, link, events, core, clock, .. } = successor(None);
                assert!(core.now() < clock.origin, "{what}: the report arrives before B's origin");
                let before = lock(&core.rec).stats["rx_overflows"];
                rx.receive(report.clone());
                assert_eq!(lock(&core.rec).stats["rx_overflows"], before + overflows, "{what}: the gate counts a loss once and an alignment not at all");
                assert!(rx.stream.as_ref().unwrap().pending.is_empty(), "{what}: the report did not reach B");
                rx.receive(samples(clock.instant(2), 1_000));
                let block = link.receive().expect("B's first block").0;
                assert_eq!((block.header().flags, block.header().lost), (gated, Some(2)), "{what}: the gated report adds no flag");
                let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
                assert!(!delivered.iter().any(|event| [kinds::RX_OVERFLOW, kinds::ALIGNMENT_ERROR].contains(&event.kind.as_str())), "{what}: {delivered:?}");
                let rows: Vec<_> = lock(&core.rec).timing.iter().filter(|row| row["what"] == "rx_report_before_origin").cloned().collect();
                assert_eq!(rows.len(), 1, "{what}: one gate row: {rows:?}");
            }
            {
                let Successor { mut rx, link, core, time, clock, origin, .. } = successor(None);
                time.advance_to(core.at(origin)).unwrap();
                assert_eq!(core.now(), clock.origin, "{what}: at B's origin");
                rx.receive(report);
                assert_eq!(rx.stream.as_ref().unwrap().pending.len(), 1, "{what}: the report is B's");
                rx.receive(samples(clock.instant(2), 1_000));
                let block = link.receive().expect("B's first block").0;
                assert_eq!((block.header().flags, block.header().lost), (kept, Some(2)), "{what}: the report's own flags");
                assert!(lock(&core.rec).timing.iter().all(|row| row["what"] != "rx_report_before_origin"), "{what}: no gate row at the origin");
            }
        }
    }

    #[test]
    fn ur_18_a_first_stream_after_an_empty_finish_is_not_a_successor() {
        // UR-18 (P6, S16h): an owner that finished with no stream ended nothing, so the first stream
        // it begins afterwards is nobody's successor and keeps a report that arrives before its
        // origin. A defensive pin (row N108-76): production reaches `finish` with no stream only at
        // a Run's end or after a loss, when no stream follows; the flag is still set only where a
        // stream was taken.
        let link = link();
        let (core, _device, _time, events) = super::super::test_support::rig_with_links(vec![link.clone()]);
        let (mut rx, _) = rx_unopened(&core, 1);
        rx.finish();
        assert!(rx.stream.is_none(), "there was no stream");
        assert!(!rx.successor, "nothing ended, so nothing has a successor");
        let origin = core.ticks(5_000_000);
        plan(&core, &[(origin, None, Some(1))]);
        assert!(rx.begin(), "the first segment begins");
        let clock = rx.stream.as_ref().expect("the first stream").clock;
        assert!(!rx.successor, "a first stream is not a successor");
        assert!(core.now() < clock.origin, "the report arrives before the origin");
        rx.receive(RxRecv::Overflow { out_of_sequence: false });
        assert_eq!(rx.stream.as_ref().unwrap().pending.len(), 1, "the first stream keeps its report");
        rx.receive(samples(clock.instant(2), 1_000));
        let block = link.receive().expect("the first block").0;
        assert_eq!((block.header().flags, block.header().lost), (BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(2)));
        let got = overflow_events(&events);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_tail(&got[0], &core, TimePoint::new(clock.domain, 0), RxOverflowCause::Overrun, 2);
        assert!(lock(&core.rec).timing.iter().all(|row| row["what"] != "rx_report_before_origin"), "no gate row on a first stream");
    }

    #[test]
    fn ur_29_a_receive_silence_names_the_device_its_stream_lives_on() {
        // UR-29, UR-2: the silence has no error, so its owner names the stream's device. Leaf 0 has no receive channel, so stream 0's channel 0 is on leaf 1: a constant 0, the stream's own number (0) or none is wrong.
        use crate::bundle::test_leaf::RecSpy;
        use ezsdr_kernel::module_api::Fidelity;
        let clock = crate::host::HostClock::manual();
        let leaves: Vec<Arc<dyn Device>> = vec![RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 0, 1), RecSpy::new("b", clock.clone(), 200_000_000, Fidelity::NONE, 2, 1)];
        let (core, time, _events) = super::super::test_support::rig_on_bundle(Arc::new(crate::Bundle::new(leaves).unwrap()));
        rx_line_on(&core, 0, 1);
        let segment = Segment { origin: 0, cut: None, config: Config { channels: Channels::first(1), ratio: Rational::new(200, 1).unwrap() }, by: None, bound: None };
        let (mut rx, _) = rx_with_plan_on(&core, 0, &[segment]);
        assert_eq!(core.device.stream_device(Dir::Rx, 0), Some(1), "the stream was opened on leaf 1");
        let _drive = core.device.host().drive();
        time.advance_to(core.at(core.mcr as i64 * 2)).unwrap();
        core.device.host().sleep(Wall::from_millis(1_500));
        rx.receive(RxRecv::Timeout);
        assert!(!core.is_lost(), "the second begins at the first result without a sample");
        core.device.host().sleep(Wall::from_millis(1_500));
        rx.receive(RxRecv::Timeout);
        assert!(core.is_lost(), "a second of silence is a loss");
        assert_eq!(*core.lost_device.lock().unwrap(), Some(Some(1)), "the loss names the stream's device");
    }

    #[test]
    fn ur_29_a_silent_stream_on_device_1_names_device_1_through_both_guards() {
        // UR-29, UR-2: a stream silent on device 1 is a loss naming device 1 only when both strict guards of `timeout` hold: the device's time is more than 1 s past the stream's start, and more than 1 s of the host clock has passed since
        // the first result without a sample. At the boundary of either (time exactly 1 s past; silence exactly 1 s) no loss; one tick or 1 ms past both, the loss. One-line wrong change: either `>` made `>=` or dropped, or the device left unnamed.
        use crate::bundle::test_leaf::RecSpy;
        use ezsdr_kernel::module_api::Fidelity;
        // `time_past` ticks of root time past the start, `silence` of the host clock since the first timeout: the Core after the next one.
        let silent = |time_past: i64, silence: Wall| {
            let clock = crate::host::HostClock::manual();
            let _drive = clock.drive();
            let leaves: Vec<Arc<dyn Device>> = vec![RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 0, 1), RecSpy::new("b", clock.clone(), 200_000_000, Fidelity::NONE, 2, 1)];
            let (core, time, _events) = super::super::test_support::rig_on_bundle(Arc::new(crate::Bundle::new(leaves).unwrap()));
            rx_line_on(&core, 0, 1);
            let segment = Segment { origin: 0, cut: None, config: Config { channels: Channels::first(1), ratio: Rational::new(200, 1).unwrap() }, by: None, bound: None };
            let (mut rx, _) = rx_with_plan_on(&core, 0, &[segment]);
            assert_eq!(core.device.stream_device(Dir::Rx, 0), Some(1), "stream 0's channel is on leaf 1");
            time.advance_to(core.at(core.mcr as i64 + time_past)).unwrap();
            rx.receive(RxRecv::Timeout);
            core.device.host().sleep(silence);
            rx.receive(RxRecv::Timeout);
            (core.is_lost(), *core.lost_device.lock().unwrap())
        };
        assert_eq!(silent(0, Wall::from_millis(1_500)), (false, None), "the device's time is exactly 1 s past the start: the first guard is strict");
        assert_eq!(silent(1, Wall::from_secs(1)), (false, None), "the silence is exactly 1 s: the second guard is strict");
        assert_eq!(silent(1, Wall::from_millis(1_001)), (true, Some(Some(1))), "past both: the loss names device 1");
    }
}
