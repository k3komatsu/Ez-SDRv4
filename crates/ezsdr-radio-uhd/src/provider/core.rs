//! What the Provider's three threads share (UR-14…UR-30).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration as Wall;

use ezsdr_kernel::event::{ActionId, Event, EventHandle, EventKind, EventSink, EventSource, Severity};
use ezsdr_kernel::id::{ClockDomainId, ResourceId};
use ezsdr_kernel::module_api::{InputStore, ModuleError, StopMode};
#[cfg(test)]
use ezsdr_kernel::spec::Key;
use ezsdr_kernel::stream::{DataLink, Direction};
use ezsdr_kernel::time::{ClockRegistry, Duration, Rescaled, SampleClockHandle, TimeAuthority, TimeError, TimePoint};
use ezsdr_radio::kinds;
use ezsdr_radio::payloads::{CommandRejectedPayload, StartOutcome, StartResultPayload};
use ezsdr_radio::staging::{Started, StopReach, TxBook, closed_short_gap, stop_bound, stop_sample};
use ezsdr_radio::start_result::AskedStarts;
use ezsdr_radio::timeline::{self, Channels, Config, Item, Kind, Line, StreamKey};
use serde_json::{Value as Json, json};

use super::control::{ColdConfig, Planned};
use super::mode::{DescriptionExt, channel_list};
use super::tx::{Held, Tail};
use crate::bundle::Bundle;
use crate::device::{Device, DeviceError, Dir, Settings, decimation};
use crate::device::{Iq, TxCode, TxReport};
use crate::host::{ClockGuard, ClockMutex};
use crate::profile::{DELIVERY_ALLOWANCE_NS, DEVICE_LEAD_NS};
use crate::replay::ReplayRole;
use ezsdr_radio::x3xx::Slot;

mod records;
pub(crate) use records::{Records, applied_key, async_key, burst_key, rejected_key, timing_key, timing_stat};

/// A guard of the instance's state (UR-25): a `MutexGuard`, except that the test build counts
/// how many `core::lock` guards this thread holds — `streams`, `rec` and `rates` all
/// count — so that [`assert_line_free`] sees a lock order a `try_lock` cannot: another
/// thread's line is not this caller's.
pub(crate) struct Locked<'a, T> {
    guard: MutexGuard<'a, T>,
    #[cfg(test)]
    address: usize,
}

impl<T> std::ops::Deref for Locked<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> std::ops::DerefMut for Locked<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

impl<T> Drop for Locked<'_, T> {
    fn drop(&mut self) {
        #[cfg(test)]
        super::test_support::left_lock(self.address);
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> Locked<'_, T> {
    #[cfg(test)]
    let address = std::ptr::from_ref(m) as usize;
    #[cfg(test)]
    {
        super::test_support::before_lock(address);
        super::test_support::note_lock(address);
        super::test_support::entered_lock(address);
    }
    Locked {
        guard: m.lock().unwrap_or_else(|e| e.into_inner()),
        #[cfg(test)]
        address,
    }
}

/// UR-25: the caller holds no guard of the instance's state — `streams`, `rec` or
/// `rates` —, so a publication that takes them may begin. The whole of the check: the
/// other order (`rec` taken before `streams`) is not detected.
pub(crate) fn assert_line_free(what: &str) {
    #[cfg(test)]
    super::test_support::assert_line_free(what);
    #[cfg(not(test))]
    let _ = what;
}

/// A test's probe of a section (no effect outside the test build), by name.
#[cfg(test)]
pub(crate) type Probe = Arc<dyn Fn(Option<&Streams>) + Send + Sync>;

#[cfg(test)]
pub(crate) fn key(name: &str) -> Key {
    Key::parse(name).expect("a declared radio key")
}

/// A registered stream clock: `N` root ticks per sample from `origin` (UR-12, RM-25).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Clock {
    pub domain: ClockDomainId,
    pub origin: i64,
    pub n: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct SegmentKey {
    pub by: Option<u64>,
    pub origin: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum RxDevice {
    #[default]
    Off,
    Armed {
        at: i64,
    },
    Streaming,
    Uncertain,
    Lost,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct RxIntent {
    cut: Option<i64>,
    end_now: bool,
    terminate: Option<StopMode>,
}

/// One receive stream's device state and the owner's intent.
#[derive(Default)]
pub(crate) struct RxChain {
    device: RxDevice,
    intent: RxIntent,
    segment: Option<SegmentKey>,
}

impl RxChain {
    pub fn device(&self) -> RxDevice {
        self.device
    }
    pub fn segment(&self) -> Option<SegmentKey> {
        self.segment
    }
    pub fn cut(&self) -> Option<i64> {
        self.intent.cut
    }
    pub fn end_now(&self) -> bool {
        self.intent.end_now
    }
    pub fn terminate(&self) -> Option<StopMode> {
        self.intent.terminate
    }
    pub fn adopt_start(&mut self, segment: SegmentKey, at: i64) {
        assert!(matches!(self.device, RxDevice::Off));
        self.segment = Some(segment);
        self.device = RxDevice::Armed { at };
    }

    pub fn begin_result(&mut self, segment: SegmentKey, at: i64, result: Result<(), DeviceError>) -> Result<(), DeviceError> {
        assert!(matches!(self.device, RxDevice::Off | RxDevice::Uncertain));
        match result {
            Ok(()) => {
                self.segment = Some(segment);
                self.device = RxDevice::Armed { at };
                Ok(())
            }
            Err(error) => {
                if error.lost {
                    self.device = RxDevice::Lost;
                }
                Err(error)
            }
        }
    }

    pub fn restart_result(&mut self, at: i64, result: Result<(), DeviceError>) -> Result<(), DeviceError> {
        assert!(matches!(self.device, RxDevice::Armed { .. } | RxDevice::Streaming));
        match result {
            Ok(()) => {
                self.device = RxDevice::Armed { at };
                Ok(())
            }
            Err(error) => {
                if error.lost {
                    self.device = RxDevice::Lost;
                }
                Err(error)
            }
        }
    }

    pub fn first_sample(&mut self, segment: SegmentKey) {
        if self.segment == Some(segment) && matches!(self.device, RxDevice::Armed { .. }) {
            self.device = RxDevice::Streaming;
        }
    }

    pub fn request_cut(&mut self, cut: i64) {
        self.intent.cut = Some(self.intent.cut.map_or(cut, |old| old.min(cut)));
    }

    pub fn request_end_now(&mut self) {
        self.intent.end_now = true;
    }

    pub fn request_terminate(&mut self, mode: StopMode) {
        self.intent.terminate.get_or_insert(mode);
    }

    pub fn stop_result(&mut self, result: Result<(), DeviceError>) -> Result<(), DeviceError> {
        assert!(matches!(self.device, RxDevice::Armed { .. } | RxDevice::Streaming));
        match result {
            Ok(()) => {
                self.device = RxDevice::Off;
                Ok(())
            }
            Err(error) => {
                self.device = if error.lost { RxDevice::Lost } else { RxDevice::Uncertain };
                Err(error)
            }
        }
    }

    pub fn lose(&mut self) {
        self.device = RxDevice::Lost;
    }

    pub fn finish(&mut self) {
        assert!(matches!(self.device, RxDevice::Off | RxDevice::Uncertain | RxDevice::Lost));
        self.segment = None;
        self.intent.cut = None;
        self.intent.end_now = false;
    }

    pub fn abandon_unowned(&mut self) {
        if self.device != RxDevice::Lost {
            self.device = RxDevice::Uncertain;
        }
        self.segment = None;
        self.intent.end_now = true;
        self.intent.terminate.get_or_insert(StopMode::Abort);
    }
}

impl Clock {
    /// The root tick of sample `k`, or `None` when it does not fit in an `i64`.
    pub fn try_instant(&self, k: i64) -> Option<i64> {
        i64::try_from(i128::from(self.origin) + i128::from(k) * i128::from(self.n)).ok()
    }

    /// The root tick of sample `k`.
    pub fn instant(&self, k: i64) -> i64 {
        self.try_instant(k).expect("a representable stream instant")
    }

    /// The first sample at or after root tick `t`, or `None` when it does not fit in an `i64`.
    pub fn try_at_or_after(&self, t: i64) -> Option<i64> {
        i64::try_from((i128::from(t) - i128::from(self.origin) + i128::from(self.n) - 1).div_euclid(i128::from(self.n))).ok()
    }

    /// The first sample at or after root tick `t`.
    pub fn at_or_after(&self, t: i64) -> i64 {
        self.try_at_or_after(t).expect("a representable sample index")
    }
}

/// Each stream's planned state, once, shared by uhd-control, uhd-rx and uhd-tx and booked by
/// whichever learns an event (maintenance note 23): uhd-control the commands, uhd-rx and
/// uhd-tx a configuration their device refused, the thread that finds the device lost the
/// loss, and `Provider::stop` the streams' end. What belongs to the instance stays on
/// [`Streams`] (`seq`, `ended`, `stop`); what belongs to a stream is in its
/// [`StreamState`] (RM-29, design 33 D15). Lock order: this, then `rec`; never held across a
/// device call.
pub(crate) struct Streams {
    /// The instance's lines, one per stream, keyed by `(direction, k)` (RM-25, RM-29); none for
    /// a receive side with no link.
    pub lines: timeline::Lines,
    /// The instance's receive streams; `k` is a stream's number (RM-29).
    pub rx: Vec<StreamState>,
    /// The instance's transmit streams; `k` is a stream's number (RM-29).
    pub tx: Vec<StreamState>,
    /// The arrival order of the last command booked (RM-25).
    pub seq: u64,
    /// The streams' end — a loss or `Provider::stop` — has been booked, once; a command booked
    /// after it takes no effect, by the timeline's `End` rule.
    pub ended: bool,
    /// `Provider::stop`'s instant and mode, once it has begun (UR-26).
    pub stop: Option<(i64, StopMode)>,
    /// The instant of the device's loss, once a thread found it (UR-29): the end's `S` when
    /// the loss comes first (design 38 D2 (4)).
    pub lost_at: Option<i64>,
    /// RM-44: the starts that asked and are not answered.
    pub asked: AskedStarts,
    /// Refusals decided under this lock, published by [`Core::release_streams`] once it is dropped (UR-25: no event under the line
    /// lock): the Action, its kind and the reason.
    refused: Vec<(Option<ActionId>, &'static str, String)>,
    /// The payloads of the bookings a halt received under this lock cancels before the owner reads them (RM-41, UR-26), dropped by [`Core::release_streams`] once the lock is released: a
    /// decoded waveform is large, and its drop is not work for the lock the owner and uhd-control share.
    pub released: Vec<super::tx::Released>,
    /// What `Control` admitted of the Replay bookings (RM-40): the declared link schedules and the bookings a Stop may cancel.
    pub replay: super::replay::Admission,
    /// The receive Replay's readout queue (RM-40): what a `start_rx`'s ready instant and the owners' turns are read from.
    pub rx_readouts: ezsdr_radio::replay::ReadoutLedger,
}

impl Default for Streams {
    /// One stream per direction in the default test state (design 33 D4).
    fn default() -> Streams {
        Streams::with_streams(1, 1)
    }
}

impl Streams {
    /// One state and one line slot per declared stream of each direction (RM-29).
    pub fn with_streams(rx: usize, tx: usize) -> Streams {
        Streams {
            lines: timeline::Lines::new(),
            rx: (0..rx.max(1)).map(|_| StreamState::default()).collect(),
            tx: (0..tx.max(1)).map(|_| StreamState::default()).collect(),
            seq: 0,
            ended: false,
            stop: None,
            lost_at: None,
            asked: AskedStarts::default(),
            refused: Vec::new(),
            released: Vec::new(),
            replay: Default::default(),
            rx_readouts: Default::default(),
        }
    }
}

/// What the device holds open for a stream, as the Provider recorded it (UR-13): the channel
/// set of its streamer, or nothing known. Written after each device call, under `streams`.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) enum DeviceSet {
    /// Unknown: a failed open or a refused rate comparison, or no open yet.
    #[default]
    Unknown,
    /// The streamer is open on this set, and its rates compared.
    Open(Channels),
}

/// What a segment's owner does before it begins, from the record (UR-25): configure the open
/// streamer, or open it again and configure.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Owner {
    Configure,
    Open,
}

/// One stream's device-call holder and report read (UR-25). Only [`Streams`]'s transitions
/// change them; a [`Claim`] holds a taken holder until the caller gives it back.
#[derive(Default)]
pub(crate) struct Claims {
    holder: Holder,
    reading: bool,
}

/// Who may call a stream's device now (UR-25).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Holder {
    /// Nobody: an owner or uhd-control may take the stream.
    #[default]
    Free,
    /// Its owner: a receive or transmit segment's device calls (UR-25).
    Owner,
}

/// A holder taken from a stream, to be given back once the section that booked its outcome is
/// done (UR-25). The test build panics when one is dropped without [`Streams::give_back`];
/// the production build does not, and takes no lock.
#[must_use]
#[derive(Debug)]
pub(crate) struct Claim {
    stream: StreamKey,
    holder: Holder,
}

impl Drop for Claim {
    fn drop(&mut self) {
        // Not while another panic unwinds: a second panic would abort the test binary.
        #[cfg(test)]
        if !std::thread::panicking() {
            panic!("UR-25: a claim of {:?} was not given back", self.holder);
        }
    }
}

/// RM-44: a transmit booking that asked carries this. Its drop, wherever the booking goes, notes the Action; it takes no lock of the Provider.
pub(crate) struct StartMark {
    action: ActionId,
    noted: Sender<ActionId>,
}

impl StartMark {
    pub fn new(action: ActionId, stream: &StreamState) -> StartMark {
        StartMark { action, noted: stream.noted.0.clone() }
    }
}

impl Drop for StartMark {
    fn drop(&mut self) {
        // The receiver lives as long as the stream; nothing is owed once it is gone.
        let _ = self.noted.send(self.action);
    }
}

/// RM-44: what a transmit booking takes with it when it leaves to be refused, in that section, so that the refusal and its answer leave together.
pub(crate) struct Refusal {
    action: Option<ActionId>,
    asked: bool,
    outcome: Option<StartOutcome>,
}

/// One stream's own state (RM-29, design 33 D15): stream `k` of its direction, and not the
/// instance's other streams.
pub(crate) struct StreamState {
    /// The configuration each segment begins with, by the command that began it (UR-25).
    pub configs: BTreeMap<u64, Arc<ColdConfig>>,
    /// RM-46: the starts whose segment reached its scheduled end and has left the line: a `stop_rx` of one is refused.
    // shortcut: one id a start for as long as the Run lasts; drop the oldest if a Run ever books millions.
    ran_out: BTreeSet<ActionId>,
    /// RM-44: a receive stream's booked starts that asked, by the command's arrival order.
    pub asking: BTreeMap<u64, ActionId>,
    /// RM-44: a transmit stream's bookings that asked and were dropped, noted by [`StartMark`] and read by uhd-tx.
    pub noted: (Sender<ActionId>, Receiver<ActionId>),
    /// The device's record of the stream's streamer (UR-13, UR-36): its channel set.
    pub set: DeviceSet,
    /// The streamer's open generation: every successful open of the stream is a new streamer with a
    /// new report queue, which the correlations of the bursts in flight are told from (UR-36,
    /// UR-28).
    pub generation: u64,
    /// The command of the segment whose configuration the device was last given, `seq`; none
    /// after a failed configure or open. The owner configures again unless this is its own
    /// segment's command and the record holds its set open (UR-36). For a transmit stream it is
    /// the generation of the values the device holds (RM-21): arm publishes 0, a loss clears it.
    pub configured: Option<u64>,
    /// Who may call the stream's device and whether uhd-tx's report read is in flight
    /// (UR-25).
    claims: Claims,
    /// uhd-rx's segment: its origin and configuration, and the first sample of it not yet
    /// delivered (UR-17, RM-16); none while it delivers nothing.
    delivered: Option<(i64, Config, i64)>,
    /// The origin of the last segment uhd-rx started on this stream (UR-17): a running segment with another origin has been given no sample, whatever the plan says (RM-16, RM-43).
    last_started: Option<i64>,
    /// The transmit clock registered at `arm` (RM-25): none or one.
    pub clock: Option<Clock>,
    /// The transmit stream's book (RM-21): the record a receipt is judged by (never the hand-over state), the accepted bookings and halts
    /// in receipt order (UR-21, UR-26), the repeat a switch replaces (RM-37) and the device chain only the owner writes, under one lock.
    pub book: TxBook<Held, Tail>,
    /// A Replay stream's last Stop that radiated (RM-21, RM-40): the Stop term the next booking's floor and a later Stop's bound are read from.
    pub replay_stop: Option<ezsdr_radio::replay::ReplayStop>,
    /// The command and origin of the segment the owner last claimed the stream to configure (UR-42).
    configuring: Option<(Option<u64>, i64)>,
}

impl Default for StreamState {
    /// A stream with no clock yet: its record is unarmed (RM-15) until [`StreamState::arm_record`].
    fn default() -> StreamState {
        StreamState {
            configs: BTreeMap::new(),
            ran_out: BTreeSet::new(),
            asking: BTreeMap::new(),
            noted: channel(),
            set: DeviceSet::default(),
            generation: 0,
            configured: None,
            claims: Claims::default(),
            delivered: None,
            last_started: None,
            clock: None,
            book: TxBook::new(Started::AtFirstIssue),
            replay_stop: None,
            configuring: None,
        }
    }
}

/// RM-15, UR-22: the samples a closed short device burst's successor keeps on a stream with `clock` (one root tick is one master-clock tick, so
/// the rate is `mcr / n`). The one place uhd-tx's own front and the record's arming read it.
pub fn stream_gap(mcr: u64, clock: Clock) -> i64 {
    closed_short_gap(mcr, clock.n as u64, 1)
}

impl StreamState {
    /// RM-15: a transmit stream's record learns its closed short burst gap from its clock (one root tick is one master-clock tick, so the
    /// stream's rate is `mcr / n`). Called wherever the stream's clock is registered; the rate is fixed for the Run (RM-27).
    pub fn arm_record(&mut self, mcr: u64, clock: Clock, tx_booked_bytes: u64) {
        self.book.record.arm(stream_gap(mcr, clock));
        self.book.record.limit(tx_booked_bytes);
    }

    /// RM-16: a `Stop` taking effect at root tick `at` ends the stream's transmit bookings: the
    /// value rule and the overlap rule are both bounded by the stream's clock. A stream with no clock has none. A `lost` device played the
    /// samples before the loss sample only (RM-37); a Stop leaves what was handed.
    /// Returns the root tick the bookings end at (the `tx_stop_applied` timing row).
    pub fn stop_at(&mut self, at: i64, in_flight: i64, lost: bool) -> Option<i64> {
        let reach = self.stop_reach(at, in_flight)?;
        let played = reach.1.filter(|_| lost).map_or(i64::MAX, |(at_stop, _)| at_stop);
        self.book.stop_played(reach, played);
        Some(reach.0)
    }

    /// RM-37: a loss at root tick `at` after the streams already ended: no end is booked again, but the loss sample is kept on a switch
    /// still waiting for its boundary send's result.
    pub fn lose_at(&mut self, at: i64) {
        if let Some(played) = self.clock.and_then(|clock| clock.try_at_or_after(at)) {
            self.book.record.lose(played);
        }
    }

    /// RM-16: what a `Stop` at root tick `at` reaches on the record; none for a stream with no clock.
    pub fn stop_reach(&self, at: i64, in_flight: i64) -> Option<StopReach> {
        let clock = self.clock?;
        // A Stop received at a bound that does not fit is refused before this (`stop_fits`); what is not received (a Provider stop) saturates.
        let at_or_after = |t| clock.try_at_or_after(t).unwrap_or(i64::MAX);
        let bound = stop_bound(at, in_flight, at_or_after, |k| clock.try_instant(k).unwrap_or(i64::MAX));
        Some((bound, clock.try_at_or_after(at).map(|at_stop| (at_stop, stop_sample(at, in_flight, at_or_after)))))
    }
}

/// UR-42: the error of a lock wait nothing waits for any more.
const ABANDONED: &str = "UR-42: the wait for the LO's lock was abandoned";

impl DeviceError {
    /// UR-42: the configuration was superseded while its LO was waited for, so it is no failure.
    pub(crate) fn abandoned(&self) -> bool {
        self.message == ABANDONED
    }
}

/// The key the instance's lines hold `dir`'s stream `k` under (RM-29).
pub(crate) fn stream_key(dir: Dir, k: usize) -> StreamKey {
    match dir {
        Dir::Rx => (Direction::Rx, k as u32),
        Dir::Tx => (Direction::Tx, k as u32),
    }
}

/// The stream the command names (RM-29).
#[cfg(test)]
pub(crate) fn booked_stream(dir: Dir) -> StreamKey {
    stream_key(dir, 0)
}

impl Streams {
    /// A stream's state, by its key (RM-29).
    pub fn stream(&self, stream: StreamKey) -> &StreamState {
        match stream.0 {
            Direction::Rx => &self.rx[stream.1 as usize],
            Direction::Tx => &self.tx[stream.1 as usize],
        }
    }

    /// A stream's state, to change (RM-29).
    pub fn stream_mut(&mut self, stream: StreamKey) -> &mut StreamState {
        match stream.0 {
            Direction::Rx => &mut self.rx[stream.1 as usize],
            Direction::Tx => &mut self.tx[stream.1 as usize],
        }
    }

    /// Who may call the stream's device now (UR-25).
    pub fn holder(&self, stream: StreamKey) -> Holder {
        self.stream(stream).claims.holder
    }

    /// UR-25: takes `stream` for its owner's device calls; `None`, with nothing changed, when
    /// another holder has it.
    #[must_use]
    pub fn claim_owner(&mut self, stream: StreamKey) -> Option<Claim> {
        let claims = &mut self.stream_mut(stream).claims;
        if claims.holder != Holder::Free {
            return None;
        }
        claims.holder = Holder::Owner;
        Some(Claim { stream, holder: Holder::Owner })
    }

    /// UR-25: uhd-tx takes the stream for a report read; `false`, with nothing changed, when
    /// its holder is not `Free` or a read is already in flight.
    pub fn begin_read(&mut self, stream: StreamKey) -> bool {
        let claims = &mut self.stream_mut(stream).claims;
        if claims.holder != Holder::Free || claims.reading {
            return false;
        }
        claims.reading = true;
        true
    }

    /// UR-25: the shutdown's report read takes no holder check, so that a detached uhd-control
    /// still holding the stream cannot block it (UR-16).
    pub fn begin_shutdown_read(&mut self, stream: StreamKey) {
        self.stream_mut(stream).claims.reading = true;
    }

    /// UR-25: the report read in flight ends; in the test build, one that never began panics.
    pub fn end_read(&mut self, stream: StreamKey) {
        let claims = &mut self.stream_mut(stream).claims;
        if !claims.reading {
            #[cfg(test)]
            panic!("UR-25: end_read without a read in flight");
            #[cfg(not(test))]
            return;
        }
        claims.reading = false;
    }

    /// UR-25: gives a taken holder back. The test build panics if the stream no longer holds
    /// what the claim took; the production build leaves the stream as it is.
    pub fn give_back(&mut self, claim: Claim) {
        let (stream, holder) = (claim.stream, claim.holder);
        let current = self.holder(stream);
        if current != holder {
            std::mem::forget(claim);
            #[cfg(test)]
            panic!("UR-25: a claim of {holder:?} was given back to {current:?}");
            #[cfg(not(test))]
            return;
        }
        self.stream_mut(stream).claims.holder = Holder::Free;
        std::mem::forget(claim);
    }

    /// How many streams of `dir` the instance holds (RM-29).
    pub fn count(&self, dir: Dir) -> usize {
        match dir {
            Dir::Rx => self.rx.len(),
            Dir::Tx => self.tx.len(),
        }
    }

    /// UR-17, UR-25: uhd-rx begins a segment; the first sample not delivered is zero, named by the
    /// clock and configuration uhd-rx's stream has.
    pub fn started(&mut self, stream: StreamKey, origin: i64, config: Config) {
        self.stream_mut(stream).delivered = Some((origin, config, 0));
        self.stream_mut(stream).last_started = Some(origin);
    }

    /// UR-17: uhd-rx delivered its segment up to `k`.
    pub fn delivered(&mut self, stream: StreamKey, origin: i64, config: Config, k: i64) {
        if let Some(delivered) = self.stream_mut(stream).delivered.as_mut() {
            *delivered = (origin, config, k);
        }
    }

    /// RM-38, UR-17: the block uhd-rx wrote the floor for was discarded: the floor goes back to `back`, the first sample no accepted block carries. An end booked while the block was being published took a floor of its own (SC-20a): that floor stands.
    pub fn undeliver(&mut self, stream: StreamKey, back: i64) {
        let pinned = self.lines.line(stream).into_iter().flat_map(|line| line.items.iter()).filter(|item| matches!(item.kind, Kind::End { .. })).filter_map(|item| item.delivered).max();
        if let Some(delivered) = self.stream_mut(stream).delivered.as_mut() {
            delivered.2 = back.max(pinned.unwrap_or(i64::MIN));
        }
    }

    /// UR-17: the owner finishes its segment.
    pub fn finished(&mut self, stream: StreamKey) {
        self.stream_mut(stream).delivered = None;
    }

    /// UR-17, RM-16: the first sample of the segment uhd-rx is delivering that it has not yet
    /// delivered.
    pub fn first_undelivered(&self, stream: StreamKey) -> Option<(i64, Config, i64)> {
        self.stream(stream).delivered
    }

    /// Whether uhd-tx's report read is in flight (UR-25), as a test reads it.
    #[cfg(test)]
    pub fn reading(&self, stream: StreamKey) -> bool {
        self.stream(stream).claims.reading
    }

    /// The line of `stream`, if it has one.
    pub fn line(&self, stream: StreamKey) -> Option<&Line> {
        self.lines.line(stream)
    }

    pub fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// Books a command or fault on `stream`'s timeline; the end of a receive stream with the
    /// first sample uhd-rx has not delivered of the segment it cuts (RM-16). False when the
    /// stream has no line, or when its plan cannot be represented, which refuses it.
    pub fn book(&mut self, core: &Core, stream: StreamKey, mut item: Item, id: Option<ActionId>) -> bool {
        let delivered = self.first_undelivered(stream);
        let Some(line) = self.lines.line(stream) else { return false };
        if stream.0 == Direction::Rx && matches!(item.kind, Kind::End { .. }) {
            let cuts = |origin, config| line.made(origin, config, item.e, item.seq).ok().flatten().is_some_and(|s| s.cut.is_none());
            item.delivered = item.delivered.or(delivered.filter(|(origin, config, _)| cuts(*origin, *config)).map(|(_, _, k)| k));
            // RM-16, RM-43: an abort that cuts a segment uhd-rx never started (its restart is still being configured, or the owner never got to it) finds no sample delivered: it cuts it at sample 0,
            // whichever path the owner then takes (a start, a loss, a shutdown). A segment started and since finished keeps the end's instant (it is not the one cut here).
            if item.delivered.is_none() && matches!(item.kind, Kind::End { abort: true }) {
                let started = self.stream(stream).last_started;
                if line.plan.iter().any(|segment| Some(segment.origin) != started && cuts(segment.origin, segment.config)) {
                    item.delivered = Some(0);
                }
            }
        }
        if let Err(error) = self.lines.book(stream, item) {
            // The Action being booked names the refusal: a `start_rx` is a command, a Stop or an end a stop.
            self.refused.push((id, if matches!(item.kind, Kind::Start { .. }) { "command" } else { "stop" }, format!("RM-25: {error}")));
            return false;
        }
        self.changed(core, stream, id);
        true
    }

    /// RM-46: ends the segment of the `start_rx` `start` alone, at `stop`'s instant. False when it reached its scheduled end. With it, the instant that segment begins or was to begin at, while the line holds it.
    pub fn stop_start(&mut self, core: &Core, stream: StreamKey, start: ActionId, stop: Item) -> Result<(bool, Option<i64>), TimeError> {
        let state = self.stream(stream);
        let Some(seq) = state.configs.iter().find(|(_, config)| config.action() == Some(start)).map(|(seq, _)| *seq) else { return Ok((!state.ran_out.contains(&start), None)) };
        let origin = self.line(stream).and_then(|line| line.plan.iter().find(|segment| segment.by == Some(seq))).map(|segment| segment.origin);
        let ended = self.lines.stop_start(stream, seq, stop)?;
        self.changed(core, stream, None);
        Ok((ended, origin))
    }

    /// RM-25, VH-2: the device refused the configuration of the segment command `seq` began;
    /// the command is booked as refused, which halts the stream. `Some(false)` when it is no
    /// longer booked, or when the stream has no line. `None` when the configuration was abandoned
    /// because a `Stop` moved the start: nothing is refused, and it begins at its new origin.
    pub fn refuse(&mut self, core: &Core, stream: StreamKey, next: &Planned, error: &DeviceError) -> Option<bool> {
        if error.abandoned() && self.planned(stream).iter().any(|p| p.segment.by == next.segment.by && p.segment.origin != next.segment.origin) {
            return None;
        }
        let Some(seq) = next.segment.by.filter(|_| self.lines.line(stream).is_some()) else { return Some(false) };
        super::replay::rx::release(core, self, core.now());
        match self.lines.refuse(stream, seq) {
            Ok(refused) => {
                self.changed(core, stream, None);
                Some(refused)
            }
            Err(error) => {
                // Only a `start_rx` is refused at its instant (RM-25).
                self.refused.push((None, "command", format!("RM-25: {error}")));
                Some(false)
            }
        }
    }

    /// RM-16, VH-2: a loss or `Provider::stop` at `at` ends every stream, once, each line with
    /// the same instant and arrival order; a loss counts as received with the faults, at the
    /// Run's start (RM-25).
    pub fn end(&mut self, core: &Core, at: i64, abort: bool, lost: bool) {
        // A loss clears every transmit mark, even when a Stop or `Provider::stop` ended the Run first (RM-21).
        if lost {
            for stream in &mut self.tx {
                stream.configured = None;
            }
        }
        if std::mem::replace(&mut self.ended, true) {
            if lost {
                self.tx.iter_mut().for_each(|stream| stream.lose_at(at));
            }
            return;
        }
        let seq = if lost { 0 } else { self.next_seq() };
        let mut released = Vec::new();
        for stream in &mut self.tx {
            stream.stop_at(at, core.tx_in_flight(), lost);
            // A loss pushes nothing: the owner idles and its shutdown cancels with ProviderStop (UR-26).
            if !lost {
                released.extend(stream.book.list.halt_bounded(ezsdr_radio::CancelReason::ProviderStop, None, Held::release));
            }
        }
        for dir in [Dir::Rx, Dir::Tx] {
            for k in 0..self.count(dir) {
                self.book(core, stream_key(dir, k), Item { e: at, seq, ready: at, delivered: None, refused: false, kind: Kind::End { abort } }, None);
            }
        }
        self.released.append(&mut released);
    }

    /// #63, #145: the items before `before` are pruned: nothing booked later takes effect before it, and no command before it can be refused any more (uhd-rx's idle `begin` chooses it,
    /// UR-17). The segments they ended are recorded (RM-43, UR-30), and a configuration is kept while a segment of the plan names its command. Once the Run has ended nothing is pruned,
    /// so the end items stay for `undeliver` and a detached owner cannot push after the record.
    pub fn prune(&mut self, core: &Core, stream: StreamKey, before: i64) {
        if self.ended || self.lines.line(stream).is_none() {
            return;
        }
        let handed = self.lines.prune_stream(stream, before);
        // Streams, then records, as `timing` is written under the streams lock (UR-25).
        self.record_segments(core, stream, &handed);
        let state = self.stream_mut(stream);
        let ran_out = handed.iter().filter(|segment| segment.ends_at_bound()).filter_map(|segment| state.configs.get(&segment.by?)?.action());
        state.ran_out.extend(ran_out);
        let Some(line) = self.lines.line(stream) else { return };
        let kept: Vec<u64> = self.stream(stream).configs.keys().copied().filter(|seq| line.names(*seq)).collect();
        self.stream_mut(stream).configs.retain(|seq, _| kept.contains(seq));
    }

    /// RM-43, UR-30: one `segments` row for each of `segments` of `stream`, in order.
    fn record_segments(&self, core: &Core, stream: StreamKey, segments: &[timeline::Segment]) {
        if segments.is_empty() {
            return;
        }
        let (direction, k) = (if stream.0 == Direction::Rx { "rx" } else { "tx" }, stream.1);
        let mut rec = lock(&core.rec);
        for segment in segments {
            let row = json!({
                "direction": direction,
                "stream": k,
                "sequence": segment.by,
                "origin": core.at(segment.origin),
                "ended_at": segment.cut.and_then(|cut| segment.instant(cut).ok()).map(|end| core.at(end)),
                "channels": segment.config.channels.iter().collect::<Vec<u32>>(),
                "ticks_per_sample": [segment.config.ratio.num(), segment.config.ratio.den()],
            });
            rec.segments.push(ezsdr_radio::records::RowKey::stream(Some(direction), k as usize), row);
        }
    }

    /// The segment `stream`'s receive owner begins next, the first planned at or after `from`; `None` while another holder has the streamer or once the Run's end is booked. What the owner has finished with
    /// leaves the line (UR-17, #145).
    pub fn next_segment(&mut self, core: &Core, stream: StreamKey, from: i64) -> Option<Planned> {
        // UR-25: another holder owns the streamer this turn; the plan is read again at the next, and the cursor stands.
        // UR-26: once the Run's end is booked (`Provider::stop`, a loss) no segment begins, whatever the plan still holds: a bounded segment never started whose bound the end found past stays in the plan for
        // its row, and a `Shutdown` still on its way does not make it startable. Decided under the lock that picks the segment.
        if self.holder(stream) != Holder::Free || self.ended {
            return None;
        }
        let next = self.planned(stream).into_iter().find(|planned| planned.segment.origin >= from);
        // UR-17, #145: the owner holds no segment, so the items before `now` leave the line, but not past the start of the segment it may still refuse (its item takes effect at or after the boundary, so a
        // refusal finds it). The Run's first segment has no command: nothing is pruned before it begins.
        let now = core.now();
        let before = match next.as_ref().map(|planned| planned.segment.by) {
            Some(Some(by)) => self.line(stream).and_then(|line| line.items.iter().find(|item| item.seq == by)).map(|item| item.e.min(now)),
            Some(None) => None,
            None => Some(now),
        };
        if let Some(before) = before {
            self.prune(core, stream, before);
        }
        next
    }

    /// RM-44: the one place a receive start ends without a refusal: each booked start that asked and has no planned segment at or after uhd-rx's cursor `from`. The caller, uhd-rx with no
    /// segment in hand, sends the answers once the lock is released.
    pub fn sweep_starts(&mut self, stream: StreamKey, from: i64) -> Vec<(ActionId, Option<StartOutcome>)> {
        let plan = self.lines.line(stream).map(|line| &line.plan);
        let mut gone = Vec::new();
        self.rx[stream.1 as usize].asking.retain(|&seq, &mut id| {
            let ahead = plan.is_some_and(|plan| plan.iter().any(|segment| segment.by == Some(seq) && segment.origin >= from));
            if !ahead {
                gone.push(id);
            }
            ahead
        });
        gone.into_iter().map(|id| (id, self.asked.end(id))).collect()
    }

    /// RM-44: the one place a transmit start ends without a refusal: the bookings of stream `k` that asked and were dropped. The caller, uhd-tx where it finds its list empty, sends the
    /// answers once the lock is released.
    pub fn sweep_dropped(&mut self, k: usize) -> Vec<(ActionId, Option<StartOutcome>)> {
        let dropped: Vec<ActionId> = self.tx[k].noted.1.try_iter().collect();
        dropped.into_iter().map(|id| (id, self.asked.end(id))).collect()
    }

    /// RM-44: the refusal of a booking of `action`, which asked when `asked`, decided in this section.
    pub fn take_refusal(&mut self, (action, asked): (Option<ActionId>, bool)) -> Refusal {
        Refusal { action, asked, outcome: action.filter(|_| asked).and_then(|id| self.asked.end(id)) }
    }

    /// The plan of `stream`, each segment with its configuration and its transmit clock.
    pub fn planned(&self, stream: StreamKey) -> Vec<Planned> {
        let Some(line) = self.lines.line(stream) else { return Vec::new() };
        let state = self.stream(stream);
        line.plan
            .iter()
            .map(|segment| Planned {
                segment: *segment,
                k: stream.1 as usize,
                settings: segment.by.and_then(|by| state.configs.get(&by)).cloned(),
                refused: segment.by.is_some_and(|by| line.items.iter().any(|item| item.seq == by && item.refused)),
            })
            .collect()
    }

    /// What the owner of `stream` does before it begins a segment that holds `set` (UR-36): a
    /// configure when the record has that set open; an open otherwise.
    pub fn owner_step(&self, stream: StreamKey, set: Channels) -> Owner {
        match self.stream(stream).set {
            DeviceSet::Open(open) if open == set => Owner::Configure,
            _ => Owner::Open,
        }
    }

    /// The record of an open of `stream`'s streamer: the set it is open on, or unknown after a
    /// failed open; the generation moves on for each successful open, so that a correlation
    /// against the replaced streamer's reports is told from the new one's (UR-28, UR-36). Any
    /// configuration it had is no longer known (UR-13).
    pub fn record_open(&mut self, stream: StreamKey, set: Option<Channels>) {
        let state = self.stream_mut(stream);
        state.generation += u64::from(set.is_some());
        state.set = set.map_or(DeviceSet::Unknown, DeviceSet::Open);
        state.configured = None;
    }

    /// The record of one open and its rate comparison: a device refusal leaves the set
    /// unknown with the generation as it was; a successful open moves it on, and a refused
    /// comparison after it leaves the set and the configuration unknown (UR-13, UR-36).
    pub fn record_opened(&mut self, stream: StreamKey, set: Channels, opened: &Result<(), DeviceError>, checked: &Result<(), DeviceError>) {
        match (opened, checked) {
            (Err(_), _) => self.record_open(stream, None),
            (Ok(()), Ok(())) => self.record_open(stream, Some(set)),
            (Ok(()), Err(_)) => {
                self.record_open(stream, Some(set));
                self.record_refused(stream);
            }
        }
    }

    /// A rate comparison refused after a successful open: the streamer is the new one all the
    /// same, so the generation stands, and its set and configuration are unknown (UR-13, UR-36).
    pub fn record_refused(&mut self, stream: StreamKey) {
        let state = self.stream_mut(stream);
        state.set = DeviceSet::Unknown;
        state.configured = None;
    }

    /// The record of a configure of `stream`: its segment's command, or a transmit value generation,
    /// once it succeeded; none when it failed (UR-36).
    pub fn record_configured(&mut self, stream: StreamKey, mark: Option<u64>) {
        self.stream_mut(stream).configured = mark;
    }

    /// The record of a transmit configure of value generation `generation` and its `result` (UR-36): marked when it succeeded on a device that is not lost, unknown when it failed, and left
    /// alone when it succeeded on a lost one. The one place the host owner and the Replay owner both mark a configure.
    pub fn note_tx_configure(&mut self, stream: StreamKey, generation: u64, result: &Result<(), DeviceError>, lost: bool) {
        match result {
            Ok(()) if !lost => self.record_configured(stream, Some(generation)),
            Ok(()) => {}
            Err(_) => self.record_configured(stream, None),
        }
    }

    /// UR-42: whether nothing waits for what `stream`'s owner is configuring: the Run ended, a transmit stream's Stop is queued, or a receive Stop
    /// or a `stop_rx` of this start (RM-46) took the segment from the plan or came after its origin.
    pub fn abandoned(&self, stream: StreamKey) -> bool {
        let state = self.stream(stream);
        if self.ended || state.book.list.halted() {
            return true;
        }
        let Some((by, origin)) = state.configuring else { return false };
        let planned = self.planned(stream).iter().any(|p| p.segment.by == by && p.segment.origin == origin && p.segment.cut.is_none_or(|cut| cut > 0));
        !planned || by.is_some_and(|by| self.line(stream).is_some_and(|line| line.items.iter().any(|item| [Kind::Stop, Kind::StopStart(by)].contains(&item.kind) && item.seq > by && item.e >= origin)))
    }

    /// A plan changed: a transmit clock whose segment the plan now cuts ends at the cut (RM-25,
    /// VH-2). uhd-tx reads the cut on its next turn (UR-25).
    pub fn changed(&mut self, core: &Core, stream: StreamKey, id: Option<ActionId>) {
        // A loss or `Provider::stop` at or before the clock's origin cuts its segment there; a
        // clock the registry already ended is not ended again. Only a transmit stream holds a
        // clock here and a transmit line is booked only with its end (a Stop is not booked there, #145), so the failure is
        // always a `stop`'s.
        let cut = self.stream(stream).clock.zip(self.lines.line(stream).and_then(|line| line.plan.first()).and_then(|segment| segment.cut));
        if let Some((clock, cut)) = cut.filter(|(clock, _)| !core.clocks.get(clock.domain).is_ok_and(|domain| domain.ended_at.is_some())) {
            if let Err(error) = core.clocks.end(clock.domain, core.at(clock.instant(cut))) {
                self.refused.push((id, "stop", format!("UR-25: {error}")));
            }
        }
    }

    /// UR-30: the segments still on the lines, each stream's in plan order, receive then transmit, recorded as `segments` rows after the ones a prune handed back.
    pub fn record(&self, core: &Core) {
        for dir in [Dir::Rx, Dir::Tx] {
            for k in 0..self.count(dir) {
                let key = stream_key(dir, k);
                if let Some(line) = self.lines.line(key) {
                    self.record_segments(core, key, &line.plan);
                }
            }
        }
    }
}

/// The context `prepare` gathered, shared by uhd-control, uhd-rx and uhd-tx.
pub(crate) struct Core {
    pub device: Arc<Bundle>,
    /// Serializes streamer open/close admission with publishing device loss (UR-29).
    device_gate: Mutex<()>,
    /// Each receive chain's owner transitions share a clock lock (L1).
    pub rx_chain: Vec<ClockMutex<RxChain>>,
    /// Every tx_async reader, including shutdown, shares one per-stream gate.
    tx_report_gates: Vec<ClockMutex<()>>,
    tx_report_stash: Vec<Mutex<VecDeque<TxReport>>>,
    pub id: ResourceId,
    /// Stream 0's node of each direction (tests).
    #[cfg(test)]
    pub rx_id: ResourceId,
    #[cfg(test)]
    pub tx_id: ResourceId,
    pub mcr: u64,
    pub root: ClockDomainId,
    pub time: Arc<dyn TimeAuthority>,
    pub clocks: Arc<ClockRegistry>,
    pub events: Arc<dyn EventSink>,
    /// One hot-path handle per receive stream (UR-20, RM-29).
    pub overflow: Vec<EventHandle>,
    pub inputs: Arc<dyn InputStore>,
    /// Each receive stream's cf32 links, by its number (RM-29): the port `rx<k>`'s.
    pub links: Vec<Vec<Arc<dyn DataLink>>>,
    /// Each receive stream's sc16 links, by its number (RM-2, RM-29): the port `rx<k>_sc16`'s.
    pub links16: Vec<Vec<Arc<dyn DataLink>>>,
    /// The description built from the binding's layout (RM-29).
    pub description: ezsdr_radio::channels::Description,
    pub block_len: usize,
    /// The Replay blocks' report routers (UR-28): one per device, each with its own lock, drain, watch and stash (R3.1); read through `replay_block`.
    replay_blocks: Vec<Mutex<super::replay::block::ReplayBlock>>,
    pub rec: Mutex<Records>,
    /// RM-41's `tx_booked_bytes`: the bound each transmit stream's record is armed with.
    pub tx_booked_bytes: u64,
    /// UR-22's `m` in nanoseconds: the profile's 10 ms unless a measurement Run replaced it (`UhdRadio::with_measurement_resume_margin`).
    resume_margin_ns: i64,
    pub streams: Mutex<Streams>,
    /// UR-13's rate-set comparison, once per device and direction: `None` until the direction's first streamer opened on that device, then the check's outcome (design 33 D5).
    rates: Mutex<Vec<[Option<RateOutcome>; 2]>>,
    /// `S`, the end of the device's start-up (UR-13).
    pub start_up: AtomicI64,
    lost: AtomicBool,
    /// The device the published loss named (`Some(None)`: none known), once it is published; read by tests (UR-29).
    #[cfg(test)]
    pub lost_device: Mutex<Option<Option<usize>>>,
    /// The test build's probes, by section name (UR-25, UR-29).
    #[cfg(test)]
    pub probes: Mutex<BTreeMap<&'static str, Probe>>,
}

pub(crate) struct TxFlushResult {
    pub acknowledged: bool,
    pub ack_tick: Option<i64>,
    /// What the attempt's `tx_flush` row says, when it had a problem.
    pub problem: Option<String>,
}

/// UR-22: the recovery flush is tried on at most this many fresh streamers.
const T3_ATTEMPTS: usize = 3;

/// UR-22: a recovery's pre-send time reads that keep failing this long end it `Failed`.
const T3_READ_CAP: Wall = Wall::from_secs(2);

/// The loop's name in its texts: the open's flush refuses `arm` (UR-13); the recovery's fails the stream.
const OPEN_FLUSH: &str = "UR-13: the open flush (UR-22)";
const RECOVERY_FLUSH: &str = "UR-22: the recovery flush";

/// UR-13's outcome of one rate comparison: a pass, or the refusal's text.
type RateOutcome = Result<(), String>;

/// One strict flush attempt: its number, and the first tick a `BurstAck` may carry besides the device time read before its send: the old
/// burst's padded end plus one tick (`i64::MIN` without an old front).
#[derive(Clone, Copy)]
struct Attempt {
    number: usize,
    not_before: i64,
    /// `OPEN_FLUSH` or `RECOVERY_FLUSH`.
    what: &'static str,
}

/// A recovery flush that was confirmed: the largest `BurstAck` tick across the channel positions.
pub(crate) struct Confirmed {
    pub ack_tick: i64,
}

impl Core {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: Arc<Bundle>,
        id: ResourceId,
        root: ClockDomainId,
        time: Arc<dyn TimeAuthority>,
        clocks: Arc<ClockRegistry>,
        events: Arc<dyn EventSink>,
        inputs: Arc<dyn InputStore>,
        mut links: Vec<Vec<Arc<dyn DataLink>>>,
        mut links16: Vec<Vec<Arc<dyn DataLink>>>,
        description: ezsdr_radio::channels::Description,
        record_rows: usize,
        tx_booked_bytes: u64,
        resume_margin_ns: i64,
    ) -> Result<Core, ModuleError> {
        #[cfg(test)]
        let rx_id = description.stream_node(&id, Dir::Rx, 0);
        #[cfg(test)]
        let tx_id = description.stream_node(&id, Dir::Tx, 0);
        let rx_count = description.stream_count(Dir::Rx);
        let tx_count = description.stream_count(Dir::Tx);
        let host = device.host();
        links.resize_with(rx_count, Vec::new);
        links16.resize_with(rx_count, Vec::new);
        // UR-12, UR-20: every receive stream's node is below the instance root the Kernel
        // handed this instance, so the bound view resolves it; a refusal is a Module error,
        // not a Kernel event (item 3).
        let mut overflow = Vec::with_capacity(rx_count);
        for k in 0..rx_count {
            let node = description.stream_node(&id, Dir::Rx, k);
            overflow.push(
                events
                    .resolve(&EventSource::Node { node }, &EventKind::parse(kinds::RX_OVERFLOW).expect("a radio kind"))
                    .map_err(|error| ModuleError::rejected(format!("UR-12: the rx stream's event handle: {error}")))?,
            );
        }
        let device_count = device.len();
        let mut records = Records::with_limit(record_rows);
        // UR-30: a receive Replay radio's three counters are there from the start (a counter at 0 is never added).
        if description.rx_replay.is_some() {
            records.stats.extend([("rx_record_samples", 0), ("rx_readout_retries", 0), ("rx_unread_samples", 0)]);
        }
        Ok(Core {
            mcr: device.master_clock_rate(),
            block_len: description.block_len as usize,
            device,
            device_gate: Mutex::new(()),
            rx_chain: (0..rx_count).map(|_| host.clock_mutex(RxChain::default())).collect(),
            tx_report_gates: (0..tx_count).map(|_| host.clock_mutex(())).collect(),
            tx_report_stash: (0..tx_count).map(|_| Mutex::new(VecDeque::new())).collect(),
            id,
            #[cfg(test)]
            rx_id,
            #[cfg(test)]
            tx_id,
            root,
            time,
            clocks,
            events,
            overflow,
            inputs,
            links,
            links16,
            description,
            replay_blocks: (0..device_count).map(|_| Mutex::new(Default::default())).collect(),
            rec: Mutex::new(records),
            tx_booked_bytes,
            resume_margin_ns,
            streams: Mutex::new(Streams::with_streams(rx_count, tx_count)),
            rates: Mutex::new(vec![[None, None]; device_count]),
            start_up: AtomicI64::new(i64::MIN),
            lost: AtomicBool::new(false),
            #[cfg(test)]
            lost_device: Mutex::new(None),
            #[cfg(test)]
            probes: Mutex::new(BTreeMap::new()),
        })
    }

    /// Receive stream `k`'s cf32 links (RM-29): the port `rx<k>`'s.
    pub fn links(&self, k: usize) -> &[Arc<dyn DataLink>] {
        self.links.get(k).map_or(&[], Vec::as_slice)
    }

    /// Receive stream `k`'s sc16 links (RM-2, RM-29): the port `rx<k>_sc16`'s.
    pub fn links16(&self, k: usize) -> &[Arc<dyn DataLink>] {
        self.links16.get(k).map_or(&[], Vec::as_slice)
    }

    /// Whether either view of receive stream `k` has a link: a stream with none has no streamer, no line and no clock (UR-13, UR-15).
    pub fn linked(&self, k: usize) -> bool {
        !self.links(k).is_empty() || !self.links16(k).is_empty()
    }

    /// Receive stream `k`'s RX_OVERFLOW handle (UR-20).
    pub fn overflow(&self, k: usize) -> EventHandle {
        self.overflow[k]
    }

    /// A test's synchronisation point, by section name: what a wrong ownership or lock order
    /// would pass through unseen. Nothing outside the test build.
    pub(crate) fn probe(&self, name: &'static str, streams: Option<&Streams>) {
        #[cfg(test)]
        {
            let probe = self.probes.lock().unwrap().get(name).cloned();
            if let Some(probe) = probe {
                probe(streams);
            }
        }
        #[cfg(not(test))]
        let _ = (name, streams);
    }

    /// Opens and closes of streamers cannot cross the publication of device loss.
    fn lock_device_gate(&self) -> MutexGuard<'_, ()> {
        match self.device_gate.try_lock() {
            Ok(gate) => gate,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                self.probe("device_gate_waiting", None);
                self.device_gate.lock().unwrap_or_else(|error| error.into_inner())
            }
        }
    }

    /// The current instant on the primary root.
    pub fn now(&self) -> i64 {
        self.time.now(self.root).and_then(|t| t.ticks_in(self.root)).unwrap_or(i64::MIN)
    }

    /// The in-flight window of a transmit stream, in root ticks (RM-16): what a Stop leaves in the device.
    pub fn tx_in_flight(&self) -> i64 {
        self.ticks(self.description.timing.tx_in_flight_ns)
    }

    /// RM-14, UR-21: a span of `ticks` on `clock` as the host's late duration, the one rescale a late verdict and its record share (a ceiling when inexact).
    pub fn late_by(&self, clock: Clock, ticks: i64) -> Result<Duration, TimeError> {
        self.late_by_in(clock.domain, ticks)
    }

    /// [`Core::late_by`] for a span of `ticks` of any clock domain (a Replay floor's shortfall is in root ticks).
    pub fn late_by_in(&self, domain: ClockDomainId, ticks: i64) -> Result<Duration, TimeError> {
        match self.clocks.rescale(Duration::new(domain, ticks), ClockDomainId::HOST_MONOTONIC)? {
            Rescaled::Exact { duration } => Ok(duration),
            Rescaled::Inexact { floor, .. } => floor.checked_add(Duration::new(ClockDomainId::HOST_MONOTONIC, 1)),
        }
    }

    /// RM-15 (note 47 stage 5, §0): `J(e)`, the root tick by which a booking at sample `e` of `clock` must be received to
    /// continue the chain that ends there. The one value `accept` and the owner's close both read.
    pub fn join_by(&self, clock: Clock, e: i64) -> i64 {
        // fits (#155): e is a joinable chain's booked end, checked at receipt or move (UR-21); its tick is at least the start-up instant, so subtracting the lead and allowance cannot underflow.
        clock.instant(e) - (self.device_lead() + self.ticks(DELIVERY_ALLOWANCE_NS))
    }

    /// RM-14, RM-15: the device lead in root ticks, the one value a booking's decision instant and its join deadline both read.
    pub fn device_lead(&self) -> i64 {
        self.ticks(DEVICE_LEAD_NS)
    }

    /// UR-22: the margin `m` a repeat's resume point adds to `busy`, in root ticks.
    pub fn resume_margin(&self) -> i64 {
        self.ticks(self.resume_margin_ns)
    }

    pub fn at(&self, ticks: i64) -> TimePoint {
        TimePoint::new(self.root, ticks)
    }

    /// Nanoseconds as root ticks, rounded up.
    pub fn ticks(&self, ns: i64) -> i64 {
        ((ns as i128 * self.mcr as i128 + 999_999_999) / 1_000_000_000) as i64
    }

    /// Root ticks as nanoseconds.
    pub fn ns(&self, ticks: i64) -> i64 {
        (ticks as i128 * 1_000_000_000 / self.mcr as i128) as i64
    }

    /// Device `device`'s Replay block router (R3.1).
    pub fn replay_block(&self, device: usize) -> &Mutex<super::replay::block::ReplayBlock> {
        &self.replay_blocks[device]
    }

    /// A layout port whose Stop was never confirmed or that could not be cleared of an unfinished upload, on any device: it makes the whole radio unusable for Replay (UR-39, R5).
    pub fn unusable_port(&self) -> Option<(usize, super::replay::block::Why)> {
        self.replay_blocks().find_map(|block| lock(block).unusable_port())
    }

    /// Every device's Replay block router, in device order.
    pub fn replay_blocks(&self) -> impl Iterator<Item = &Mutex<super::replay::block::ReplayBlock>> {
        self.replay_blocks.iter()
    }

    /// The device and that device's own port of transmit channel `port` (the layout's position): a Replay port is the channel's number among the transmit channels of its device (UR-2, UR-13).
    pub fn tx_place(&self, port: usize) -> (usize, usize) {
        let device = |channel: &ezsdr_radio::channels::Channel| channel.element.map_or(0, |element| element.timekeeper as usize);
        let tx = &self.description.tx;
        let on = tx.get(port).map_or(0, device);
        (on, tx[..port.min(tx.len())].iter().filter(|channel| device(channel) == on).count())
    }

    /// The device and that device's own Replay port of receive channel `channel` (the layout's position) on a receive Replay radio: the receive ports follow the transmit ones (UR-13d).
    pub fn rx_place(&self, channel: usize) -> (usize, usize) {
        let device = self.description.rx.get(channel).and_then(|c| c.element).map_or(0, |element| element.timekeeper as usize);
        let at = self.rx_ports_of(device).iter().position(|&c| c == channel).expect("a receive Replay channel");
        (device, self.tx_ports_of(device).len() + at)
    }

    /// The roles of device `device`'s Replay ports (UR-3b): its Replay transmit channels first, then its Replay receive channels, each in its own slot (and front end).
    pub fn replay_roles(&self, device: usize) -> Vec<ReplayRole> {
        let element = |channel: &ezsdr_radio::channels::Channel| channel.element.expect("RM-40: a Replay channel has a slot");
        let slot = |element: ezsdr_radio::channels::Element| usize::from(element.slot == Slot::B);
        let tx = self.tx_ports_of(device).into_iter().enumerate().map(|(local, port)| ReplayRole::Tx { slot: slot(element(&self.description.tx[port])), tx_channel: local });
        let rx = self.rx_ports_of(device).into_iter().enumerate().map(|(local, port)| {
            let element = element(&self.description.rx[port]);
            ReplayRole::Rx { slot: slot(element), frontend: element.frontend as usize, rx_channel: local }
        });
        tx.chain(rx).collect()
    }

    /// The Replay transmit channels (layout positions) of device `device`, in order: its Replay ports 0, 1, ... None without transmit Replay.
    pub fn tx_ports_of(&self, device: usize) -> Vec<usize> {
        if self.description.replay.is_none() {
            return Vec::new();
        }
        (0..self.description.tx.len()).filter(|port| self.tx_place(*port).0 == device).collect()
    }

    /// The Replay receive channels (layout positions) of device `device`, in order: its Replay ports after the transmit ones. None without receive Replay.
    pub fn rx_ports_of(&self, device: usize) -> Vec<usize> {
        if self.description.rx_replay.is_none() {
            return Vec::new();
        }
        (0..self.description.rx.len()).filter(|&port| self.description.rx[port].element.map_or(0, |element| element.timekeeper as usize) == device).collect()
    }

    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    /// A test's loss that the `Bundle` does not know: the flag alone, so that a call a Provider path makes after it is stopped by the Provider's own check and not by the Bundle's admission (UR-29).
    #[cfg(test)]
    pub(crate) fn set_lost_flag_only(&self) {
        self.lost.swap(true, Ordering::AcqRel);
    }

    pub fn stat(&self, name: &'static str, n: i64) {
        *lock(&self.rec).stats.entry(name).or_default() += n;
    }

    /// A stat that keeps the largest value it was given.
    pub fn stat_max(&self, name: &'static str, n: i64) {
        let mut rec = lock(&self.rec);
        let stat = rec.stats.entry(name).or_insert(n);
        *stat = (*stat).max(n);
    }

    /// A `timing` row; one only an Action writes is also counted in its `stats` counter, here, so the count outlives the row (UR-30).
    pub fn timing(&self, row: Json) {
        let mut rec = lock(&self.rec);
        if let Some(stat) = timing_stat(&row) {
            *rec.stats.entry(stat).or_default() += 1;
        }
        rec.timing.push(timing_key(&row), row);
    }

    pub fn reject_note(&self, row: Json) {
        lock(&self.rec).rejected.push(rejected_key(&row), row);
    }

    /// A Replay stream's row of `ezsdr.radio.uhd.replay` (UR-28d): its `row` names the kind the bound counts it under.
    pub fn replay_row(&self, row: Json) {
        let kind = row["row"].as_str().unwrap_or("other").to_owned();
        lock(&self.rec).replay.push(ezsdr_radio::records::RowKey::kind(kind), row);
    }

    /// An asynchronous report's row (UR-28); `booked_ack`: it acknowledges the end of a booked burst of the row's `stream`, kept under `BurstAck:s<k>` (UR-30, RM-42).
    pub fn async_row(&self, row: Json, booked_ack: bool) {
        lock(&self.rec).device_async.push(async_key(&row, booked_ack), row);
    }

    /// A control-path event from `source` at `time` (RM-11, UR-20), never under the line lock (UR-25): [`Core::emit`] comes here too.
    pub fn emit_at(&self, source: &ResourceId, kind: &str, severity: Severity, payload: Json, time: TimePoint) {
        self.emit_routed(None, source, kind, severity, payload, time);
    }

    /// [`Core::emit_at`], as the refusal of the Action `refused` when it names one (MA-14, KC-27; #128: it is never cut by the Run's event bound).
    fn emit_routed(&self, refused: Option<ActionId>, source: &ResourceId, kind: &str, severity: Severity, payload: Json, time: TimePoint) {
        assert_line_free("emit");
        let event = Event { source: EventSource::Node { node: source.clone() }, time, severity, kind: EventKind::parse(kind).expect("a radio kind"), payload };
        let sent = match refused {
            Some(action) => self.events.emit_refusal(action, event),
            None => self.events.emit_control(event),
        };
        if let Err(error) = sent {
            self.reject_note(json!({ "event_not_emitted": kind, "error": error.to_string() }));
        }
    }

    /// RM-11: root tick `t` as the time of an event of the stream whose SampleClock is `clock`: the sample at or before `t` on it (the Kernel's
    /// conversion, floored, as MockRadio's `now_tx`), or `t` on the primary root while the stream has none.
    pub fn event_time(&self, clock: Option<ClockDomainId>, t: i64) -> TimePoint {
        let root = self.at(t);
        // fits (#155): UR-40 keeps `t` and the clock's origin within 2^63 of each other, so the conversion never fails and the root is reached only with no clock.
        clock.and_then(|domain| self.clocks.convert(root, domain).ok()).map_or(root, |converted| converted.floor())
    }

    pub fn emit(&self, source: &ResourceId, kind: &str, severity: Severity, payload: Json) {
        self.emit_at(source, kind, severity, payload, self.at(self.now()));
    }

    /// Drops the streams guard, then the payloads the halts booked under it released (RM-41) and publishes the refusals booked under it (UR-25: no event under the line lock).
    pub(crate) fn release_streams(&self, mut streams: Locked<'_, Streams>) {
        let refused = std::mem::take(&mut streams.refused);
        let released = std::mem::take(&mut streams.released);
        drop(streams);
        drop(released);
        for (id, kind, reason) in refused {
            self.command_rejected(id, kind, &reason);
        }
    }

    /// RM-44: a start's refusal, when it has one, then its answer, when a word about it ended its state; `at` is a root tick. Never under the streams' lock.
    pub fn tell(&self, refusal: Option<(&str, &str)>, action: ActionId, outcome: Option<StartOutcome>, at: Option<i64>) {
        if outcome.is_some() {
            self.probe("answer_unsent", None);
        }
        if let Some((kind, reason)) = refusal {
            self.command_rejected(Some(action), kind, reason);
        }
        let Some(outcome) = outcome else { return };
        assert_line_free("emit");
        let payload = serde_json::to_value(StartResultPayload { action, outcome, at: at.map(|at| self.at(at)) }).expect("a payload");
        let kind = EventKind::parse(kinds::START_RESULT).expect("a radio kind");
        let event = Event { source: EventSource::Node { node: self.id.clone() }, time: self.at(self.now()), severity: Severity::Info, kind, payload };
        if let Err(error) = self.events.emit_answer(action, event) {
            self.reject_note(json!({ "event_not_emitted": kinds::START_RESULT, "error": error.to_string() }));
        }
    }

    /// RM-44: a booking's named refusal and its answer. One that asked and has nothing left to answer (the loss took it, or it was told `started`) gets no refusal event, only a row.
    pub fn tell_refusal(&self, refusal: Refusal, reason: &str) {
        match refusal.action {
            Some(action) if refusal.outcome.is_some() || !refusal.asked => self.tell(Some(("tx_burst", reason)), action, refusal.outcome, None),
            Some(_) => self.refusal_row("tx_burst", reason),
            None => self.command_rejected(None, "tx_burst", reason),
        }
    }

    pub fn refusal_row(&self, kind: &str, reason: &str) {
        self.reject_note(json!({ "kind": kind, "reason": reason, "at": self.at(self.now()) }));
    }

    /// `radio.COMMAND_REJECTED` from the device, naming the Action by `id` when uhd-control
    /// refuses it as it takes it, and its reason recorded (UR-21, UR-30, RM-22).
    pub fn command_rejected(&self, id: Option<ActionId>, kind: &str, reason: &str) {
        self.reject_note(json!({ "kind": kind, "reason": reason, "at": self.at(self.now()) }));
        let payload = serde_json::to_value(CommandRejectedPayload { action: id, kind: kind.to_owned(), reason: reason.to_owned() }).expect("a payload");
        self.emit_routed(id, &self.id, kinds::COMMAND_REJECTED, Severity::Error, payload, self.at(self.now()));
    }

    /// MA-9a: `DEVICE_LOST`, once, from this Provider; then no thread uses the device. The
    /// thread that finds the loss books it on both streams, before any thread can see the
    /// device lost (RM-16).
    /// `device` is the index in `args` of the device that was lost, `None` when it is not known (a Provider thread's panic). Production code reaches it through
    /// `publish_loss`, which reads `DeviceError::device`, except for a receive silence (the stream's device), uhd-control's 1 s of failing time reads (the failing read's device) and the panic. The event's message begins `device <i>: `
    /// (`device unknown: ` for `None`) and the `device_lost` row has `device: <i>` (`null` for `None`) (UR-29).
    pub fn device_lost(&self, device: Option<usize>, message: &str) {
        assert_line_free("device_lost");
        let _device_gate = self.lock_device_gate();
        self.device_lost_locked(device, message);
    }

    /// Publishes loss while the caller owns `device_gate`.
    fn device_lost_locked(&self, device: Option<usize>, message: &str) {
        let mut streams = lock(&self.streams);
        if self.lost.load(Ordering::Acquire) {
            return;
        }
        #[cfg(test)]
        {
            *lock(&self.lost_device) = Some(device);
        }
        // D2 (4): the loss's own instant, read once, is the end's `S`. Then the `Bundle` is closed before the flag shows the loss to a thread past its own check (UR-29): a store with no leaf callback, so it is safe under `streams`.
        let at = self.now();
        streams.lost_at = streams.lost_at.or(Some(at));
        streams.end(self, at, false, true);
        // RM-44: what is booked or in doubt is the loss's to answer, after `DEVICE_LOST`.
        let unanswered = streams.asked.lose();
        self.device.close_admission();
        self.probe("device_lost_admission_closed", Some(&streams));
        self.lost.store(true, Ordering::Release);
        self.release_streams(streams);
        self.probe("loss_untold", None);
        // Before anything can free it: a lost device is never freed (F4).
        self.device.mark_lost();
        self.timing(json!({ "what": "device_lost", "device": device, "message": message, "at": at }));
        let named = device.map_or_else(|| format!("device unknown: {message}"), |i| format!("device {i}: {message}"));
        self.emit(&self.id, EventKind::DEVICE_LOST, Severity::Fatal, json!({ "message": named }));
        for action in unanswered {
            self.tell(None, action, Some(StartOutcome::Uncertain), None);
        }
    }

    /// UR-29: a device error that is the device's loss is published (`DEVICE_LOST`, `mark_lost`); whether it was. The one place a Provider path
    /// turns an error's `lost` into the event, for a refusal of `prepare` or `arm` and for an owner's failure alike.
    pub fn publish_loss(&self, error: &DeviceError) -> bool {
        if error.lost {
            self.probe("publish_loss_of_a_lost_error", None);
            self.device_lost(error.device, &error.message);
        }
        error.lost
    }

    /// A device failure: `DEVICE_LOST` when the device is gone, else the reason.
    pub fn device_failed(&self, id: Option<ActionId>, action: &str, error: &DeviceError) {
        // UR-42: a Stop or the Run's end superseded the configuration, so there is nothing to refuse.
        if error.abandoned() {
            return;
        }
        if !self.publish_loss(error) {
            self.command_rejected(id, action, &error.message);
        }
    }

    /// The node stream `k` of `dir` reports from (RM-29, UR-17, UR-20): `<id>/rx` and
    /// `<id>/tx/s<k>`. The one place a Provider reads a stream's event source from.
    pub fn stream_node(&self, dir: Dir, k: usize) -> ResourceId {
        self.description.stream_node(&self.id, dir, k)
    }

    /// UR-13, design 33 D5: the rate set a device reports for one channel of `dir` is the profile's, compared by set once per device and direction (the device is the channel's, UR-2)
    /// after the direction's first streamer opened on it, and the outcome held for every later open. A mismatch is the refusal `UR-13:`, naming the device when there are several.
    pub fn check_rates(&self, dir: Dir, chan: usize) -> Result<(), DeviceError> {
        self.probe("rates", None);
        if self.is_lost() {
            return Err(DeviceError { lost: true, message: "UR-29: the device is lost before the rate comparison".to_owned(), device: None, reached: false });
        }
        let device = self.device.channel_device(dir, chan).unwrap_or(0);
        if let Some(outcome) = &lock(&self.rates)[device][dir as usize] {
            return outcome.clone().map_err(DeviceError::failed);
        }
        // The device is read outside the `rates` lock: no device call is made under one (UR-25).
        self.probe("rates_before_gate", None);
        let device_gate = self.lock_device_gate();
        if self.is_lost() {
            return Err(DeviceError { lost: true, message: "UR-29: the device is lost before the rate comparison".to_owned(), device: None, reached: false });
        }
        // The outcome another owner stored while this one waited for the gate is the one every open sees: the set is read once.
        if let Some(outcome) = &lock(&self.rates)[device][dir as usize] {
            return outcome.clone().map_err(DeviceError::failed);
        }
        let outcome = match self.device.rates(dir, chan) {
            Ok(ranges) if ezsdr_radio::device::rate_set_matches(&self.description.rates, &ranges) => Ok(()),
            Ok(_) if self.device.len() > 1 => Err(format!("UR-13: the {} rates device {device} reports are not the profile's rate set", dir.name())),
            Ok(_) => Err(format!("UR-13: the {} rates the device reports are not the profile's rate set", dir.name())),
            // UR-29: a lost read is no outcome: nothing is held for it, and its caller publishes the loss.
            Err(error) if error.lost => return Err(error),
            // A read that failed without a loss is no comparison either: it holds nothing, so `rates_checked` stays false; `arm` names its device in the refusal (UR-13b).
            Err(error) => return Err(DeviceError { message: format!("UR-13: {}", error.message), ..error }),
        };
        lock(&self.rates)[device][dir as usize] = Some(outcome.clone());
        drop(device_gate);
        self.probe("rates_returned", None);
        outcome.map_err(DeviceError::failed)
    }

    /// UR-13, UR-30: whether `device`'s rate set of a direction has been compared yet, a mismatch included; the Manifest's `device` rows record it.
    pub fn rates_checked_of(&self, device: usize, dir: Dir) -> bool {
        lock(&self.rates)[device][dir as usize].is_some()
    }

    /// RM-37, UR-30: the Manifest is about to be written, so a boundary send the owner never reported is settled as a send whose result is
    /// unknown ([`ezsdr_radio::staging::Bookings::settle_unresolved`]).
    pub fn settle_unresolved_switches(&self) {
        let mut streams = lock(&self.streams);
        (0..self.description.stream_count(Dir::Tx)).for_each(|k| streams.stream_mut(stream_key(Dir::Tx, k)).book.record.settle_unresolved());
    }

    /// RM-37, UR-30: drains every switch the transmit records settled: each outcome is counted in `stats` here, where it is decided, and written into
    /// its row of the `switches` section when the row was kept (a row past N was never written, and its outcome is only counted). Every transmit
    /// turn drains its own stream through [`Core::record_settled`], so `Bookings.settled` does not grow; this drains every stream before the sections are written.
    pub fn settle_switches(&self) {
        let mut streams = lock(&self.streams);
        let settled = (0..self.description.stream_count(Dir::Tx)).flat_map(|k| streams.stream_mut(stream_key(Dir::Tx, k)).book.record.take_settled()).collect();
        // Recorded under the streams lock, as the owner's turn does: nothing settled is held outside both (UR-30).
        self.record_settled(settled);
    }

    /// [`Core::settle_switches`] for switches a caller took from a record inside a streams section it still holds (the order is `streams`, then `rec`).
    pub fn record_settled(&self, settled: Vec<ezsdr_radio::staging::Settled>) {
        if settled.is_empty() {
            return;
        }
        let mut rec = lock(&self.rec);
        for s in &settled {
            let stat = match s.outcome {
                ezsdr_radio::staging::SwitchOutcome::Applied => "tx_switches_applied",
                ezsdr_radio::staging::SwitchOutcome::Cancelled => "tx_switches_cancelled",
                ezsdr_radio::staging::SwitchOutcome::Uncertain => "tx_switches_uncertain",
            };
            *rec.stats.entry(stat).or_default() += 1;
        }
        let newest = rec.newest_kept_switch;
        ezsdr_radio::staging::write_settled(rec.switches.rows_mut(), settled, newest);
    }

    /// RM-45: `handle`, a receive segment's, with the frequencies its channels read back when they were configured for it.
    pub fn with_frequencies(&self, handle: SampleClockHandle, channels: Channels) -> SampleClockHandle {
        let read: Option<Vec<f64>> = {
            let rec = lock(&self.rec);
            channels.iter().map(|chan| rec.rx_frequency_hz.get(&(chan as usize)).copied()).collect()
        };
        match read {
            Some(frequency_hz) => ezsdr_radio::annotate_rx_clock(handle, &frequency_hz),
            None => handle,
        }
    }

    /// **Configuring a direction** (UR-12): each given channel's own settings, untimed,
    /// read back, the applied rows under the mode's keys — the rate's is stream `k`'s key,
    /// a channel's setting its own —; the stream's rate must be exactly
    /// the claim on every channel, a decimation of the master clock
    /// ([`crate::device::decimation`]). Returns that decimation `N`.
    pub fn configure(&self, dir: Dir, channels: &[(usize, Settings)], rate: f64, k: usize) -> Result<i64, DeviceError> {
        let mut tuned = Vec::new();
        for (chan, settings) in channels {
            self.probe("apply", None);
            // UR-29: the device was lost between two channels of one configuration; the rest
            // is not applied (the owner's configure comes through here too).
            if self.is_lost() {
                return Err(DeviceError { lost: true, message: "UR-29: the device is lost before the next channel's apply".to_owned(), device: None, reached: false });
            }
            let applied = self.device.apply(dir, *chan, settings)?;
            let at = self.at(self.now());
            let mut rec = lock(&self.rec);
            if dir == Dir::Rx {
                rec.rx_frequency_hz.insert(*chan, applied.freq);
            }
            for (name, claimed, read) in [("sample_rate_hz", Some(rate), applied.rate), ("frequency_hz", settings.freq, applied.freq), ("gain_db", settings.gain, applied.gain)] {
                let row = json!({
                    "key": self.description.applied_key(dir, *chan, k, name), "channel": chan,
                    "claimed": claimed, "read_back": read, "difference": claimed.map(|c| read - c), "at": at,
                });
                rec.applied.push(applied_key(&row), row);
            }
            if let Some(antenna) = &settings.antenna {
                let row = json!({
                    "key": self.description.applied_key(dir, *chan, k, "antenna"), "channel": chan,
                    "claimed": antenna, "read_back": applied.antenna, "at": at,
                });
                rec.applied.push(applied_key(&row), row);
            }
            drop(rec);
            if applied.rate != rate {
                return Err(DeviceError::failed(format!("UR-12: the device applied {} S/s for the claimed {rate}", applied.rate)));
            }
            if let (Some(antenna), read) = (settings.antenna.as_ref(), applied.antenna.as_deref()) {
                if read != Some(antenna.as_str()) {
                    return Err(DeviceError::failed(format!(
                        "UR-12: the device reads back {} for the claimed {antenna} antenna of {}",
                        read.unwrap_or("no antenna"),
                        self.description.applied_key(dir, *chan, k, "antenna")
                    )));
                }
            }
            tuned.extend(settings.freq.map(|hz| (*chan, hz)));
        }
        // Every channel is applied before any is waited for, so that the waits overlap in the lead (UR-42).
        self.wait_lo_locks(dir, k, tuned)?;
        decimation(self.mcr, rate).map(|n| n as i64).ok_or_else(|| DeviceError::failed(format!("UR-12: {rate} S/s is no decimation of {} Hz", self.mcr)))
    }

    /// UR-42: polls `lo_locked` of the channels `waiting` holds, each with the frequency applied to it, for [`crate::profile::LO_LOCK_WAIT`] on the
    /// device's host clock; a channel with no such sensor passes. It ends early on a loss (the read is refused) and when [`Streams::abandoned`].
    fn wait_lo_locks(&self, dir: Dir, k: usize, mut waiting: Vec<(usize, f64)>) -> Result<(), DeviceError> {
        let host = self.device.host();
        let until = host.now() + crate::profile::LO_LOCK_WAIT;
        loop {
            let mut still = Vec::new();
            for (chan, hz) in waiting {
                if self.device.lo_locked(dir, chan)? == Some(false) {
                    still.push((chan, hz));
                }
            }
            waiting = still;
            let Some(&(chan, hz)) = waiting.first() else { return Ok(()) };
            if lock(&self.streams).abandoned(stream_key(dir, k)) {
                return Err(DeviceError::failed(ABANDONED));
            }
            if host.now() >= until {
                return Err(DeviceError::failed(format!(
                    "UR-42: {} channel {chan}: the LO did not lock at {} within {} ms",
                    dir.name(),
                    ezsdr_radio::hz_text(hz),
                    crate::profile::LO_LOCK_WAIT.as_millis()
                )));
            }
            host.sleep(Wall::from_millis(1));
        }
    }

    pub fn lock_tx_reports(&self, stream: usize) -> ClockGuard<'_, ()> {
        self.tx_report_gates[stream].lock()
    }

    pub fn take_stashed_tx_report(&self, stream: usize) -> Option<TxReport> {
        lock(&self.tx_report_stash[stream]).pop_front()
    }

    pub fn stash_tx_report(&self, stream: usize, report: TxReport) {
        lock(&self.tx_report_stash[stream]).push_back(report);
    }

    fn record_tx_async(&self, stream: usize, report: TxReport) {
        self.async_row(json!({ "code": format!("{:?}", report.code), "tick": report.tick, "channel": report.channel, "stream": stream, "tx_flush": true }), false);
    }

    /// The open-time four-zero burst (UR-22) clears stale TX header state. One device-clock deadline
    /// bounds both report waits and immediate-error/unrelated-report progress.
    #[cfg(test)]
    pub fn tx_flush(&self, stream: usize, channels: &[usize]) -> TxFlushResult {
        self.tx_flush_attempt(stream, channels, Attempt { number: 1, not_before: i64::MIN, what: OPEN_FLUSH })
    }

    /// `tx_flush` as strict attempt `number` with the old burst's bound `not_before`, for the unit tests.
    #[cfg(test)]
    fn tx_flush_attempt(&self, stream: usize, channels: &[usize], attempt: Attempt) -> TxFlushResult {
        if channels.is_empty() || self.is_lost() {
            return TxFlushResult { acknowledged: channels.is_empty(), ack_tick: None, problem: None };
        }
        let _reports = self.lock_tx_reports(stream);
        let floor = match self.t3_floor(stream, attempt) {
            Ok(floor) => floor,
            Err(error) => return TxFlushResult { acknowledged: false, ack_tick: None, problem: Some(error.message) },
        };
        self.tx_flush_locked(stream, channels, attempt, floor)
    }

    /// The flush send's text for the attempt's row, and the row: it carries the attempt's number.
    fn flush_row(&self, stream: usize, attempt: Attempt, error: String) {
        self.reject_note(json!({ "call": "tx_flush", "stream": stream, "error": error, "attempt": attempt.number }));
    }

    /// The floor of a strict attempt: the device time read before its send, or the old burst's padded end if later. A read that fails is
    /// retried every 1 ms and costs the attempt nothing (its 100 ms window starts at the send), until it succeeds, a Stop or a loss ends the
    /// loop, or it has failed for `T3_READ_CAP`: then the streamer is closed and the recovery ends `Failed`, in case uhd-control's loss rule
    /// (1 s of failing reads) never fires.
    fn t3_floor(&self, stream: usize, attempt: Attempt) -> Result<i64, DeviceError> {
        let host = self.device.host();
        // The floor is the time of the device the stream is open on (UR-22): a follower's clock is not device 0's.
        let device = self.device.stream_device(Dir::Tx, stream).unwrap_or(0);
        let mut failing_since = None;
        loop {
            let begun = host.now();
            self.probe("t3_time_read_begins", None);
            match self.device.time_now_of(device) {
                Ok(now) => {
                    // A Stop or a loss published while the read was in flight must not let the T3 go out.
                    self.probe("t3_time_read_returned", None);
                    self.t3_interrupted()?;
                    return Ok(now.max(attempt.not_before));
                }
                Err(error) if error.lost => {
                    self.publish_loss(&error);
                    self.t3_interrupted()?;
                    return Err(error);
                }
                Err(error) => {
                    self.probe("t3_time_read", None);
                    let since = *failing_since.get_or_insert(begun);
                    if host.now().saturating_sub(since) >= T3_READ_CAP {
                        let problem = format!("flush time read failed: {}", error.message);
                        self.flush_row(stream, attempt, problem.clone());
                        self.close_device(Dir::Tx, stream);
                        return Err(DeviceError::failed(format!("{} could not read the device time for {T3_READ_CAP:?}: {problem}", attempt.what)));
                    }
                    // A Stop or a loss published during the back-off ends the loop before the next read.
                    host.sleep(Wall::from_millis(1));
                    self.t3_interrupted()?;
                }
            }
        }
    }

    /// One attempt (its `floor` from `t3_floor`): confirmed only by a whole send and a `BurstAck` with a tick at or after the floor on every
    /// channel position; it ends at once when its send is not whole.
    fn tx_flush_locked(&self, stream: usize, channels: &[usize], attempt: Attempt, floor: i64) -> TxFlushResult {
        let expected: BTreeSet<usize> = (0..channels.len()).collect();
        let mut acknowledged = BTreeSet::new();
        let mut ack_tick: Option<i64> = None;
        let mut problem = None;
        let zeros = [Iq::default(); 4];
        let buffers: Vec<&[Iq]> = channels.iter().map(|_| &zeros[..]).collect();
        let host = self.device.host();
        let until = host.now() + Wall::from_millis(100);
        let send_timeout = until.saturating_sub(host.now());
        match self.device.tx_send(stream, &buffers, None, true, true, send_timeout) {
            Ok(4) => {}
            Ok(n) => problem = Some(format!("flush send accepted {n} of 4 samples")),
            Err(error) => {
                if error.lost {
                    self.device_failed(None, "tx_flush", &error);
                }
                let text = format!("flush send failed: {}", error.message);
                if error.lost {
                    self.flush_row(stream, attempt, text.clone());
                    return TxFlushResult { acknowledged: false, ack_tick: None, problem: Some(text) };
                }
                problem = Some(text);
            }
        }
        if let Some(text) = &problem {
            self.flush_row(stream, attempt, text.clone());
            return TxFlushResult { acknowledged: false, ack_tick: None, problem };
        }

        let mut stopped = false;
        while acknowledged != expected {
            if self.is_lost() || lock(&self.streams).stop.is_some() {
                stopped = true;
                break;
            }
            let remaining = until.saturating_sub(host.now());
            if remaining.is_zero() {
                break;
            }
            match self.device.tx_async(stream, remaining) {
                Ok(Some(report)) => {
                    if host.now() >= until {
                        self.stash_tx_report(stream, report);
                        break;
                    }
                    if report.code == TxCode::BurstAck && expected.contains(&report.channel) && report.tick.is_some_and(|tick| tick >= floor) && acknowledged.insert(report.channel) {
                        ack_tick = match (ack_tick, report.tick) {
                            (Some(old), Some(tick)) => Some(old.max(tick)),
                            (None, tick) => tick,
                            (old, None) => old,
                        };
                        self.record_tx_async(stream, report);
                    } else if matches!(report.code, TxCode::Underflow | TxCode::TimeError) && expected.contains(&report.channel) && !acknowledged.contains(&report.channel) {
                        self.record_tx_async(stream, report);
                    } else {
                        self.stash_tx_report(stream, report);
                        host.sleep(until.saturating_sub(host.now()).min(Wall::from_millis(1)));
                    }
                }
                Ok(None) => {}
                Err(error) if error.lost => {
                    self.publish_loss(&error);
                    stopped = true;
                    break;
                }
                Err(error) => {
                    let first = lock(&self.rec).stats.get("tx_errors").is_none_or(|n| *n == 0);
                    self.stat("tx_errors", 1);
                    if first {
                        self.reject_note(json!({ "call": "tx_async", "error": error.message }));
                    }
                    host.sleep(until.saturating_sub(host.now()).min(Wall::from_millis(1)));
                }
            }
        }
        // `stopped`: a Stop published while the final blocking read was in flight, or a loss, ends the wait; it is no unconfirmed attempt (no
        // "missing" problem below), and the caller's `t3_interrupted` decides what the end is.
        stopped |= !self.is_lost() && lock(&self.streams).stop.is_some();

        let missing: Vec<usize> = expected.difference(&acknowledged).copied().collect();
        if !missing.is_empty() && !stopped {
            let detail = format!("BurstAck missing on channel positions {missing:?} before the 100 ms deadline");
            problem = Some(problem.map_or(detail.clone(), |old| format!("{old}; {detail}")));
        }
        if let Some(error) = &problem {
            self.flush_row(stream, attempt, error.clone());
        }
        TxFlushResult { acknowledged: acknowledged == expected, ack_tick, problem }
    }

    /// Replaces an uncertain TX streamer and runs its recovery flush (UR-22) without allowing a
    /// concurrent reader to take reports from the old generation. `not_before`: see [`Attempt`].
    pub fn reopen_tx_streamer(&self, k: usize, set: Channels, not_before: i64) -> Result<Confirmed, DeviceError> {
        let stream = stream_key(Dir::Tx, k);
        let channels = channel_list(set);
        let _reports = self.lock_tx_reports(k);
        self.close_device(Dir::Tx, k);
        lock(&self.streams).record_open(stream, None);
        let opened = self.open_tx_confirmed_locked(k, set, &channels, not_before, RECOVERY_FLUSH);
        let checked = if opened.is_ok() { self.check_opened(Dir::Tx, set) } else { Ok(()) };
        self.close_if_refused(Dir::Tx, k, &checked);
        let opened_for_record: Result<(), DeviceError> = opened.as_ref().map(|_| ()).map_err(Clone::clone);
        lock(&self.streams).record_opened(stream, set, &opened_for_record, &checked);
        match opened {
            Ok(confirmed) => checked.map(|()| confirmed),
            Err(error) => Err(error),
        }
    }

    /// The loss or `Provider::stop` that ends a flush loop, with the texts of the open flush.
    fn t3_interrupted(&self) -> Result<(), DeviceError> {
        if self.is_lost() {
            return Err(DeviceError { lost: true, message: "UR-29: device lost during TX open flush".to_owned(), device: None, reached: false });
        }
        if lock(&self.streams).stop.is_some() {
            return Err(DeviceError::failed("UR-25: Provider::stop during TX open flush"));
        }
        Ok(())
    }

    /// UR-22: opens `k`'s TX streamer and runs its flush until one attempt is confirmed (a whole send and a fresh `BurstAck` on every channel
    /// position), at most `T3_ATTEMPTS` times, each on a fresh streamer; the report gate stays held across the attempts. After the last
    /// unconfirmed one the streamer is closed and the result is an error that is not a loss. Loss and `Provider::stop` end the loop at its
    /// boundaries (before the close, before the open, before the flush) and inside an attempt.
    fn open_tx_confirmed_locked(&self, k: usize, set: Channels, channels: &[usize], not_before: i64, what: &'static str) -> Result<Confirmed, DeviceError> {
        let mut retired = VecDeque::new();
        let result = self.t3_attempts(k, set, channels, not_before, what, &mut retired);
        // UR-28: the reports an earlier attempt stashed were not read by it and a later open clears the stash. They come back in front of what
        // the last attempt stashed, so the report owner reads them in order, as it reads a single attempt's: the events a report makes
        // (an underflow, a lost sequence) are the owner's, and the old generation's reports are never matched to the new streamer's bursts.
        let mut stash = lock(&self.tx_report_stash[k]);
        for report in retired.into_iter().rev() {
            stash.push_front(report);
        }
        drop(stash);
        result
    }

    fn t3_attempts(&self, k: usize, set: Channels, channels: &[usize], not_before: i64, what: &'static str, retired: &mut VecDeque<TxReport>) -> Result<Confirmed, DeviceError> {
        let mut last = String::new();
        for number in 1..=T3_ATTEMPTS {
            if number > 1 {
                self.probe("t3_between", None);
                self.t3_interrupted()?;
                self.close_device(Dir::Tx, k);
                retired.extend(lock(&self.tx_report_stash[k]).drain(..));
                self.t3_interrupted()?;
            }
            self.open_device_locked(Dir::Tx, k, set)?;
            self.t3_interrupted()?;
            let attempt = Attempt { number, not_before, what };
            let floor = self.t3_floor(k, attempt)?;
            let flush = self.tx_flush_locked(k, channels, attempt, floor);
            self.t3_interrupted()?;
            if flush.acknowledged {
                let ack_tick = flush.ack_tick.expect("a confirmed attempt's acknowledgements carry ticks");
                return Ok(Confirmed { ack_tick });
            }
            last = flush.problem.unwrap_or_default();
        }
        self.close_device(Dir::Tx, k);
        Err(DeviceError::failed(format!("{what} was not confirmed after {T3_ATTEMPTS} attempts: {last}")))
    }

    /// The open's flush (`OPEN_FLUSH`) under its own gate.
    pub fn open_tx_confirmed(&self, k: usize, set: Channels, not_before: i64) -> Result<Confirmed, DeviceError> {
        let channels = channel_list(set);
        let _reports = self.lock_tx_reports(k);
        self.open_tx_confirmed_locked(k, set, &channels, not_before, OPEN_FLUSH)
    }

    /// UR-13, UR-36: the device's open of `k`'s streamer of `dir` on `set`; the record is the
    /// caller's (see `record_opened`).
    pub fn open_device(&self, dir: Dir, k: usize, set: Channels) -> Result<(), DeviceError> {
        let _reports = (dir == Dir::Tx).then(|| self.lock_tx_reports(k));
        self.open_device_locked(dir, k, set)
    }

    fn open_device_locked(&self, dir: Dir, k: usize, set: Channels) -> Result<(), DeviceError> {
        self.probe("open", None);
        if dir == Dir::Rx {
            self.assert_rx_chain_reusable(k, "open");
        }
        let device_gate = self.lock_device_gate();
        if self.is_lost() {
            return Err(DeviceError { lost: true, message: "UR-29: the device is lost before opening a streamer".to_owned(), device: None, reached: false });
        }
        let list = channel_list(set);
        let opened = match dir {
            // An untimed stop before the streamer's first start cancels a start an earlier close left queued on the radio (UR-16).
            Dir::Rx => self.device.rx_open(k, &list).and_then(|()| self.device.rx_stop(k).map_err(|e| DeviceError { message: format!("UR-16: the untimed stop on open: {}", e.message), ..e })),
            Dir::Tx => self.device.tx_open(k, &list),
        };
        if dir == Dir::Tx && opened.is_ok() {
            lock(&self.tx_report_stash[k]).clear();
        }
        drop(device_gate);
        self.probe("open_returned", None);
        opened
    }

    /// UR-13, UR-36: the rate comparison after an open on `set`, the direction's first one or
    /// a later one's stored outcome (`check_rates`).
    pub fn check_opened(&self, dir: Dir, set: Channels) -> Result<(), DeviceError> {
        self.check_rates(dir, channel_list(set)[0])
    }

    /// UR-13, UR-36: opens `k`'s streamer of `dir` on `set` and compares its rates. The owner
    /// and `arm` call this with `streams` released (UR-25).
    pub fn open_streamer(&self, dir: Dir, k: usize, set: Channels) -> Result<(), DeviceError> {
        let stream = stream_key(dir, k);
        let opened = match dir {
            Dir::Tx => self.open_tx_confirmed(k, set, i64::MIN).map(|_| ()),
            Dir::Rx => self.open_device(dir, k, set),
        };
        let checked = if opened.is_ok() { self.check_opened(dir, set) } else { Ok(()) };
        self.close_if_refused(dir, k, &checked);
        lock(&self.streams).record_opened(stream, set, &opened, &checked);
        opened.and(checked)
    }

    /// UR-13, UR-36: the streamer a refused rate comparison left open is closed at once, never on a device the comparison found lost: its read
    /// made the loss known, and no device call is made between it and the caller's publication (UR-29).
    fn close_if_refused(&self, dir: Dir, k: usize, checked: &Result<(), DeviceError>) {
        if matches!(checked, Err(error) if !error.lost) && !self.is_lost() {
            self.close_device(dir, k);
        }
    }

    pub fn close_device(&self, dir: Dir, k: usize) {
        if dir == Dir::Rx {
            self.assert_rx_chain_reusable(k, "close");
        }
        let _device_gate = self.lock_device_gate();
        if self.is_lost() {
            return;
        }
        match dir {
            Dir::Rx => self.device.rx_close(k),
            Dir::Tx => self.device.tx_close(k),
        }
    }

    /// UR-29: a device call admitted under `device_gate`, which a loss is published under: a loss published after the caller's check is never followed by the call. `None`: the device was lost by then and no call was made. `before_gate` names the probe a test hooks between the caller's check and the gate.
    fn admitted<T>(&self, before_gate: &'static str, call: impl FnOnce() -> T) -> Option<T> {
        self.probe(before_gate, None);
        let _device_gate = self.lock_device_gate();
        (!self.is_lost()).then(call)
    }

    /// UR-17, UR-29: a receive stop (the first of a stream's end, the second of an overrun stream, or the one after a failed clock declaration) admitted under `device_gate`; `None`: the device was lost and no stop was made.
    pub fn rx_stop_admitted(&self, k: usize, before_gate: &'static str) -> Option<Result<(), DeviceError>> {
        self.admitted(before_gate, || self.device.rx_stop(k))
    }

    /// UR-17, UR-29: a receive start (a segment's, a later stream's first, or the restart after a missed start) admitted under `device_gate`; `None`: the device was lost and no start was made.
    pub fn rx_start_admitted(&self, k: usize, at: i64, before_gate: &'static str) -> Option<Result<(), DeviceError>> {
        self.admitted(before_gate, || self.device.rx_start(k, at))
    }

    #[cfg(test)]
    fn assert_rx_chain_reusable(&self, k: usize, operation: &str) {
        let chain = self.rx_chain[k].lock();
        assert!(matches!(chain.device, RxDevice::Off | RxDevice::Uncertain | RxDevice::Lost), "L1: RX {operation} requires an idle device chain, got {:?}", chain.device);
    }

    #[cfg(not(test))]
    fn assert_rx_chain_reusable(&self, _k: usize, _operation: &str) {}

    #[cfg(test)]
    pub fn assert_rx_chains_reusable(&self) {
        for k in 0..self.rx_chain.len() {
            self.assert_rx_chain_reusable(k, "close_streams");
        }
    }

    /// The owner's device calls for a segment it begins (UR-13, UR-36): the record decides what
    /// is opened and configured. Each device call is made with `streams` released, and its
    /// outcome is recorded after it; a successful open moves the record's generation on, which
    /// is how a thread holding correlations against the replaced streamer learns of it (UR-28).
    /// On error, the caller books the refusal before giving the claim back (UR-25).
    pub fn owner_configure(&self, dir: Dir, k: usize, next: &Planned) -> Result<bool, (DeviceError, Claim)> {
        self.owner_claim_configure(dir, k, next, true)
    }

    /// [`Core::owner_configure`] that opens no streamer: a Replay direction has none (UR-13).
    pub fn owner_configure_only(&self, dir: Dir, k: usize, next: &Planned) -> Result<bool, (DeviceError, Claim)> {
        self.owner_claim_configure(dir, k, next, false)
    }

    fn owner_claim_configure(&self, dir: Dir, k: usize, next: &Planned, streamer: bool) -> Result<bool, (DeviceError, Claim)> {
        let stream = stream_key(dir, k);
        let (current, step, claim) = {
            let mut streams = lock(&self.streams);
            if self.is_lost() {
                return Ok(false);
            }
            if streams.holder(stream) != Holder::Free {
                return Ok(false);
            }
            let Some(current) = streams.planned(stream).into_iter().find(|planned| planned.segment == next.segment) else { return Ok(false) };
            if current.refused {
                return Ok(false);
            }
            let step = streams.owner_step(stream, current.set());
            let Some(claim) = streams.claim_owner(stream) else { return Ok(false) };
            streams.stream_mut(stream).configuring = Some((current.segment.by, current.segment.origin));
            (current, step, claim)
        };
        let opened = if streamer && step == Owner::Open { self.open_streamer(dir, k, current.set()) } else { Ok(()) };
        if let Err(error) = opened {
            lock(&self.streams).record_configured(stream, None);
            return Err((error, claim));
        }
        match current.configure(self, dir) {
            Ok(_) => {
                // UR-36: the record's mark is published only once the configuration returned.
                self.probe("configured", None);
                let mut streams = lock(&self.streams);
                streams.record_configured(stream, current.segment.by);
                streams.give_back(claim);
                Ok(true)
            }
            Err(error) => {
                lock(&self.streams).record_configured(stream, None);
                Err((error, claim))
            }
        }
    }

    /// Declares and registers stream 0's clock with origin `origin` (UR-12, RM-25), for the
    /// unit rigs.
    #[cfg(test)]
    pub fn register(&self, dir: Dir, n: i64, origin: i64) -> Result<Clock, String> {
        self.register_in(dir, 0, n, origin)
    }

    /// Declares and registers stream `k`'s clock with origin `origin` (UR-12, RM-25), for the
    /// unit rigs.
    #[cfg(test)]
    pub fn register_in(&self, dir: Dir, k: usize, n: i64, origin: i64) -> Result<Clock, String> {
        let stream = self.description.stream_node(&self.id, dir, k);
        let ratio = ezsdr_kernel::time::Rational::new(n as u64, 1).map_err(|e| e.to_string())?;
        let handle = self.clocks.declare_sample_clock(stream, self.root, ratio).map_err(|e| e.to_string())?;
        let domain = self.clocks.register_sample_clock(&handle, origin).map_err(|e| e.to_string())?;
        let clock = Clock { domain, origin, n };
        if dir == Dir::Tx {
            lock(&self.streams).stream_mut(stream_key(Dir::Tx, k)).arm_record(self.mcr, clock, self.tx_booked_bytes);
        }
        Ok(clock)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ezsdr_kernel::time::Rational;

    fn rx_segment() -> SegmentKey {
        SegmentKey { by: Some(7), origin: 100 }
    }

    #[test]
    fn rx_chain_adopt_start_transitions() {
        let mut chain = RxChain::default();
        let segment = rx_segment();
        chain.adopt_start(segment, 90);
        assert_eq!(chain.device(), RxDevice::Armed { at: 90 });
        assert_eq!(chain.segment(), Some(segment));
        assert_eq!(chain.cut(), None);
        assert!(!chain.end_now());
        assert_eq!(chain.terminate(), None);
    }

    #[test]
    fn rx_chain_begin_transitions() {
        for prior in [RxDevice::Off, RxDevice::Uncertain] {
            for outcome in [0, 1, 2] {
                let mut chain = RxChain { device: prior, ..RxChain::default() };
                let result = match outcome {
                    0 => Ok(()),
                    1 => Err(DeviceError::failed("scripted refusal")),
                    _ => Err(DeviceError { lost: true, message: "scripted loss".to_owned(), device: None, reached: true }),
                };
                let actual = chain.begin_result(rx_segment(), 90, result);
                match outcome {
                    0 => {
                        assert!(actual.is_ok());
                        assert_eq!(chain.device(), RxDevice::Armed { at: 90 });
                        assert_eq!(chain.segment(), Some(rx_segment()));
                    }
                    1 => {
                        assert!(actual.is_err());
                        assert_eq!(chain.device(), prior);
                        assert_eq!(chain.segment(), None);
                    }
                    _ => {
                        assert!(actual.unwrap_err().lost);
                        assert_eq!(chain.device(), RxDevice::Lost);
                        assert_eq!(chain.segment(), None);
                    }
                }
            }
        }
    }

    #[test]
    fn rx_chain_restart_transitions() {
        for prior in [RxDevice::Armed { at: 90 }, RxDevice::Streaming] {
            for outcome in [0, 1, 2] {
                let mut chain = RxChain { device: prior, segment: Some(rx_segment()), ..RxChain::default() };
                let actual = chain.restart_result(
                    120,
                    match outcome {
                        0 => Ok(()),
                        1 => Err(DeviceError::failed("scripted refusal")),
                        _ => Err(DeviceError { lost: true, message: "scripted loss".to_owned(), device: None, reached: true }),
                    },
                );
                match outcome {
                    0 => {
                        assert!(actual.is_ok());
                        assert_eq!(chain.device(), RxDevice::Armed { at: 120 });
                    }
                    1 => {
                        assert!(actual.is_err());
                        assert_eq!(chain.device(), prior);
                    }
                    _ => {
                        assert!(actual.unwrap_err().lost);
                        assert_eq!(chain.device(), RxDevice::Lost);
                    }
                }
                assert_eq!(chain.segment(), Some(rx_segment()));
            }
        }
    }

    #[test]
    fn rx_chain_first_sample_transition() {
        let mut chain = RxChain::default();
        chain.adopt_start(rx_segment(), 90);
        chain.first_sample(SegmentKey { by: Some(8), origin: 100 });
        assert_eq!(chain.device(), RxDevice::Armed { at: 90 });
        chain.first_sample(rx_segment());
        assert_eq!(chain.device(), RxDevice::Streaming);
        assert_eq!(chain.segment(), Some(rx_segment()));
    }

    #[test]
    fn rx_chain_stop_transitions() {
        for outcome in [0, 1, 2] {
            let mut chain = RxChain::default();
            chain.adopt_start(rx_segment(), 90);
            let result = chain.stop_result(match outcome {
                0 => Ok(()),
                1 => Err(DeviceError::failed("scripted refusal")),
                _ => Err(DeviceError { lost: true, message: "scripted loss".to_owned(), device: None, reached: true }),
            });
            let expected = match outcome {
                0 => RxDevice::Off,
                1 => RxDevice::Uncertain,
                _ => RxDevice::Lost,
            };
            assert_eq!(chain.device(), expected);
            assert_eq!(chain.segment(), Some(rx_segment()));
            assert_eq!(result.is_ok(), outcome == 0);
        }
    }

    #[test]
    fn rx_chain_finish_transitions() {
        for device in [RxDevice::Off, RxDevice::Uncertain, RxDevice::Lost] {
            let mut chain = RxChain { device, intent: RxIntent { cut: Some(80), end_now: true, terminate: Some(StopMode::Abort) }, segment: Some(rx_segment()) };
            chain.finish();
            assert_eq!(chain.device(), device);
            assert_eq!(chain.segment(), None);
            assert_eq!(chain.cut(), None);
            assert!(!chain.end_now());
            assert_eq!(chain.terminate(), Some(StopMode::Abort));
        }
    }

    #[test]
    fn rx_chain_lose_is_terminal() {
        for prior in [RxDevice::Off, RxDevice::Armed { at: 90 }, RxDevice::Streaming, RxDevice::Uncertain, RxDevice::Lost] {
            let mut chain = RxChain { device: prior, segment: Some(rx_segment()), ..RxChain::default() };
            chain.lose();
            assert_eq!(chain.device(), RxDevice::Lost);
            chain.finish();
            assert_eq!(chain.device(), RxDevice::Lost);
            assert_eq!(chain.segment(), None);
        }
    }

    #[test]
    fn rx_chain_abandon_unowned_records_cleanup_state() {
        let mut chain = RxChain::default();
        chain.adopt_start(rx_segment(), 90);
        chain.request_cut(150);
        chain.abandon_unowned();
        assert_eq!(chain.device(), RxDevice::Uncertain);
        assert_eq!(chain.segment(), None);
        assert_eq!(chain.cut(), Some(150));
        assert!(chain.end_now());
        assert_eq!(chain.terminate(), Some(StopMode::Abort));
    }

    #[test]
    fn rx_chain_abandon_unowned_preserves_loss() {
        let mut chain = RxChain::default();
        chain.lose();
        chain.abandon_unowned();
        assert_eq!(chain.device(), RxDevice::Lost);
        assert_eq!(chain.segment(), None);
        assert!(chain.end_now());
        assert_eq!(chain.terminate(), Some(StopMode::Abort));
    }

    #[test]
    fn ur_22_t3_flush_ack_is_not_taken_by_shutdown() {
        use crate::device::Dir;
        use crate::provider::test_support::LockSpy;
        use std::sync::Arc;

        // The third case drops attempt 1's ack: the recovery retries under the same report gate, and the shutdown reader stays queued across the boundary.
        for (reopen, retried) in [(false, false), (true, false), (true, true)] {
            let faults = if retried { vec![crate::device::FakeFault::DropAckOfSend(0)] } else { Vec::new() };
            let spy = Arc::new(LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, faults, ..crate::device::FakeConfig::default() }));
            let (core, _time, _events) = super::super::test_support::rig_on(spy.clone(), Vec::new(), 2_000);
            spy.watch(&core);
            let at_boundary = Arc::new(Mutex::new(None));
            if retried {
                let (seen, owner, reads) = (at_boundary.clone(), core.clone(), spy.clone());
                super::super::test_support::probe(&core, "t3_between", move |_| *seen.lock().unwrap() = Some((owner.tx_report_gates[0].queued(), reads.seen("tx_async"))));
            }
            let gate = spy.stop_before("tx_async");
            let (opened, flush_result) = std::sync::mpsc::channel();
            let opener = core
                .device
                .host()
                .spawn("tx-flush-open", {
                    let core = core.clone();
                    move || {
                        let confirmed = if reopen {
                            core.reopen_tx_streamer(0, Channels::first(1), i64::MIN).unwrap();
                            true
                        } else {
                            core.open_tx_confirmed(0, Channels::first(1), i64::MIN).unwrap();
                            true
                        };
                        let _ = opened.send(confirmed);
                    }
                })
                .unwrap();
            gate.wait();
            // The flush's acknowledgement is due now: a reader that got past the report gate
            // would take it at once (the host clock stays put, so the flush's deadline does not move).
            spy.set_time(spy.time_now().unwrap() + 1_000_000);

            let shutdown_stream = stream_key(Dir::Tx, 0);
            lock(&core.streams).begin_shutdown_read(shutdown_stream);
            let (shutdown_done, shutdown_report) = std::sync::mpsc::channel();
            let shutdown = core
                .device
                .host()
                .spawn("shutdown-tx-report", {
                    let core = core.clone();
                    move || {
                        let _reports = core.lock_tx_reports(0);
                        let report = core.device.tx_async(0, Wall::ZERO).unwrap();
                        lock(&core.streams).end_read(shutdown_stream);
                        let _ = shutdown_done.send(report);
                    }
                })
                .unwrap();
            let deadline = std::time::Instant::now() + Wall::from_secs(2);
            while core.tx_report_gates[0].queued() == 0 && spy.seen("tx_async") == 1 && std::time::Instant::now() < deadline {
                std::thread::yield_now();
            }
            let queued_at_release = core.tx_report_gates[0].queued();
            let reads_at_release = spy.seen("tx_async");

            gate.release();
            opener.join().unwrap();
            shutdown.join().unwrap();
            let confirmed = flush_result.recv().unwrap();
            let shutdown_got = shutdown_report.recv().unwrap();
            assert!(confirmed, "the opener's flush was not acknowledged (reopen: {reopen})");
            assert!(shutdown_got.is_none(), "shutdown's reader took a report from the opener's flush (reopen: {reopen})");
            let flush_acks = lock(&core.rec).device_async.iter().filter(|row| row["code"] == "BurstAck" && row["channel"] == 0 && row["tx_flush"] == true).count();
            assert_eq!(flush_acks, 1, "the flush's BurstAck is recorded once (reopen: {reopen})");
            assert_eq!(lock(&core.rec).rejected.iter().filter(|row| row["call"] == "tx_flush").count(), usize::from(retried), "only the dropped ack is missing (reopen: {reopen})");
            let order = spy.order();
            let send = order.iter().position(|call| *call == "tx_send").unwrap();
            let ack = order.iter().position(|call| *call == "tx_async").unwrap();
            assert!(send < ack, "flush -> ack read: {order:?} (reopen: {reopen})");
            assert_eq!(spy.log().iter().filter(|call| call.starts_with("tx_send")).count(), if retried { 2 } else { 1 });
            assert_eq!((queued_at_release, reads_at_release), (1, 1), "shutdown was not queued on the report lock behind the opener (reopen: {reopen})");
            if retried {
                let (queued, reads) = at_boundary.lock().unwrap().expect("the retry boundary was reached");
                assert_eq!(queued, 1, "the report gate is held across the retry boundary: the shutdown reader is still queued");
                assert_eq!(spy.seen("tx_async"), reads + 2, "attempt 2's one read, then shutdown's: nothing read behind the opener at the boundary");
            } else {
                assert_eq!(spy.seen("tx_async"), 2, "shutdown owns the next read after the flush (reopen: {reopen})");
            }
        }
    }

    #[test]
    fn ur_22_t3_missing_ack_is_bounded_and_read_faults_keep_progressing() {
        use crate::device::{FakeConfig, FakeFault, TxCode};

        for (faults, expect_read_error, expect_other) in [
            (vec![FakeFault::DropBurstAck], false, false),
            (vec![FakeFault::TxAsyncFails(Wall::ZERO, false)], true, false),
            (vec![FakeFault::DropBurstAck, FakeFault::TxReport(Wall::ZERO, TxCode::Other(77))], false, true),
        ] {
            let config = FakeConfig { faults, ..FakeConfig::default() };
            let (core, device, _time, _events) = super::super::test_support::rig_with(config, Vec::new());
            core.device.tx_open(0, &[0]).unwrap();
            let before = device.host().now();
            let result = core.tx_flush(0, &[0]);
            let elapsed = device.host().now().saturating_sub(before);
            let rejected: Vec<_> = lock(&core.rec).rejected.iter().filter(|row| row["call"] == "tx_flush").cloned().collect();
            assert!(!result.acknowledged, "a missing flush ack was treated as success");
            assert!(elapsed >= Wall::from_millis(100), "flush did not use its total device-clock deadline: {elapsed:?}");
            assert_eq!(rejected.len(), 1, "{rejected:?}");
            assert!(!core.is_lost(), "a missing acknowledgement is not device loss");
            assert_eq!(lock(&core.rec).stats.get("tx_errors").copied().unwrap_or_default() > 0, expect_read_error);
            assert_eq!(core.take_stashed_tx_report(0).is_some_and(|report| report.code == TxCode::Other(77)), expect_other);
        }
    }

    #[test]
    fn ur_22_t3_flush_send_faults_record_a_missing_ack() {
        use crate::device::{FakeConfig, FakeFault};

        for fault in [FakeFault::ShortSend(0), FakeFault::StalledSend(0), FakeFault::FailSend(0)] {
            let config = FakeConfig { faults: vec![fault.clone()], ..FakeConfig::default() };
            let (core, device, _time, _events) = super::super::test_support::rig_with(config, Vec::new());
            core.device.tx_open(0, &[0]).unwrap();
            let result = core.tx_flush(0, &[0]);
            assert!(!result.acknowledged, "{fault:?}: incomplete flush was treated as success");
            assert_eq!(lock(&core.rec).rejected.iter().filter(|row| row["call"] == "tx_flush").count(), 1, "{fault:?}");
            assert!(device.calls().iter().any(|call| call.starts_with("tx_send")), "{fault:?}: {:?}", device.calls());
        }
    }

    #[test]
    fn ur_22_t3_flush_requires_each_channel_ack_and_device_loss_stays_distinct() {
        use crate::device::{FakeConfig, FakeFault};

        let (core, _device, _time, _events) = super::super::test_support::rig_with(FakeConfig::default(), Vec::new());
        core.device.tx_open(0, &[0, 1]).unwrap();
        let result = core.tx_flush(0, &[0, 1]);
        assert!(result.acknowledged, "both channel-position acks are required: {:?}", lock(&core.rec).device_async);
        assert_eq!(lock(&core.rec).device_async.iter().filter(|row| row["code"] == "BurstAck" && row["tx_flush"] == true).map(|row| row["channel"].as_u64()).collect::<Vec<_>>(), [Some(0), Some(1)]);

        let config = FakeConfig { faults: vec![FakeFault::TxAsyncFails(Wall::ZERO, true)], ..FakeConfig::default() };
        let (lost_core, _lost_device, _time, events) = super::super::test_support::rig_with(config, Vec::new());
        lost_core.device.tx_open(0, &[0]).unwrap();
        let result = lost_core.tx_flush(0, &[0]);
        assert!(!result.acknowledged && lost_core.is_lost());
        // UR-29: the flush's own `tx_async` read found the loss (the only failing call): named device 0 in the event and the row.
        super::super::test_support::assert_one_device_lost(&lost_core, &events, "device 0: fake: uhd_tx_streamer_recv_async_msg failed", Some(0));
        assert!(lock(&lost_core.rec).rejected.iter().all(|row| row["call"] != "tx_flush"), "loss is not a missing ack: {:?}", lock(&lost_core.rec).rejected);
    }

    #[test]
    fn ur_22_a_flush_underflows_are_recorded_as_the_flushs() {
        // UR-28 (T3): an Underflow of an unacknowledged flush channel, read before the flush ends, is the flush's; after its channel's ACK it is a Run report.
        use crate::device::{FakeConfig, TxCode, TxReport};

        let inner = Arc::new(crate::device::FakeDevice::new(FakeConfig { clock: crate::ClockMode::Manual, ..FakeConfig::default() }));
        let feed = Arc::new(super::super::test_support::ReportFeed::new(inner.clone()));
        // The flush counts an ack stamped at or after the device time it reads before its send: the clock is held at it while the reports are set.
        let _guard = super::super::test_support::clock_guard(&inner.host());
        let (core, _time, _events) = super::super::test_support::rig_on(feed.clone(), Vec::new(), 2_000);
        core.device.tx_open(0, &[0, 1]).unwrap();
        let now = feed.time_now().unwrap();
        let report = |code, channel| TxReport { code, tick: Some(now), channel };
        feed.give(report(TxCode::Underflow, 0));
        feed.give(report(TxCode::TimeError, 0));
        feed.give(report(TxCode::BurstAck, 1));
        feed.give(report(TxCode::Underflow, 1));
        feed.give(report(TxCode::BurstAck, 0));
        let result = core.tx_flush(0, &[0, 1]);
        assert!(result.acknowledged, "{:?}", lock(&core.rec).device_async);
        let flush_rows: Vec<_> = lock(&core.rec).device_async.iter().filter(|row| row["tx_flush"] == true).map(|row| (row["code"].as_str().unwrap().to_owned(), row["channel"].as_u64())).collect();
        assert_eq!(flush_rows, [("Underflow".to_owned(), Some(0)), ("TimeError".to_owned(), Some(0)), ("BurstAck".to_owned(), Some(1)), ("BurstAck".to_owned(), Some(0))]);
        assert_eq!(core.take_stashed_tx_report(0).map(|report| (report.code, report.channel)), Some((TxCode::Underflow, 1)), "the Underflow after channel 1's ACK is a Run report");
        assert!(core.take_stashed_tx_report(0).is_none());
    }

    #[test]
    fn ur_22_a_recovery_reopen_flush_records_its_underflows_as_its_own() {
        // UR-28 (T3, recovery): the reopen that replaces an uncertain streamer runs the same flush attribution as the open flush.
        use crate::device::{FakeConfig, TxCode, TxReport};

        let inner = Arc::new(crate::device::FakeDevice::new(FakeConfig { clock: crate::ClockMode::Manual, ..FakeConfig::default() }));
        let feed = Arc::new(super::super::test_support::ReportFeed::new(inner.clone()));
        let _guard = super::super::test_support::clock_guard(&inner.host());
        let (core, _time, _events) = super::super::test_support::rig_on(feed.clone(), Vec::new(), 2_000);
        core.device.tx_open(0, &[0, 1]).unwrap();
        // The strict flush counts an ack stamped at or after the device time read before its send: the clock is held at it.
        let now = feed.time_now().unwrap();
        let report = |code, channel| TxReport { code, tick: Some(now), channel };
        feed.give(report(TxCode::Underflow, 0));
        feed.give(report(TxCode::TimeError, 0));
        feed.give(report(TxCode::BurstAck, 1));
        feed.give(report(TxCode::Underflow, 1));
        feed.give(report(TxCode::BurstAck, 0));
        let reopened = core.reopen_tx_streamer(0, Channels::first(2), i64::MIN).is_ok();
        assert!(reopened, "{:?}", lock(&core.rec).device_async);
        let flush_rows: Vec<_> = lock(&core.rec).device_async.iter().filter(|row| row["tx_flush"] == true).map(|row| (row["code"].as_str().unwrap().to_owned(), row["channel"].as_u64())).collect();
        assert_eq!(flush_rows, [("Underflow".to_owned(), Some(0)), ("TimeError".to_owned(), Some(0)), ("BurstAck".to_owned(), Some(1)), ("BurstAck".to_owned(), Some(0))]);
        assert_eq!(core.take_stashed_tx_report(0).map(|report| (report.code, report.channel)), Some((TxCode::Underflow, 1)), "the Underflow after channel 1's ACK is a Run report");
    }

    #[test]
    fn ur_22_a_flush_is_four_zeros_and_draws_no_underflow() {
        // UR-22 (F1-4): the flush is one untimed SOB+EOB of four zeros per channel; its ACK is a flush row, and no Underflow is drawn.
        use crate::device::FakeConfig;

        let inner = Arc::new(crate::device::FakeDevice::new(FakeConfig { clock: crate::ClockMode::Manual, ..FakeConfig::default() }));
        let (core, _time, events) = super::super::test_support::rig_on(inner.clone(), Vec::new(), 2_000);
        core.device.tx_open(0, &[0]).unwrap();
        let result = core.tx_flush(0, &[0]);
        assert!(result.acknowledged, "{:?}", lock(&core.rec).device_async);
        let sends: Vec<_> = inner.calls().into_iter().filter(|call| call.starts_with("tx_send")).collect();
        assert_eq!(sends, ["tx_send 0 n=4 at=- sob=true eob=true"], "{:?}", inner.calls());
        let events = events.drain(TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0));
        assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TX_UNDERFLOW), "{events:?}");
        let rec = lock(&core.rec);
        assert!(rec.device_async.iter().all(|row| row["code"] != "Underflow"), "{:?}", rec.device_async);
        assert_eq!(rec.device_async.iter().filter(|row| row["tx_flush"] == true && row["code"] == "BurstAck").count(), 1, "{:?}", rec.device_async);
    }

    #[test]
    fn ur_22_t3_flush_attribution_is_per_channel_and_code_bounded() {
        // UR-28 (T3): a duplicate ACK does not complete another channel, and a report of another code is never the flush's.
        use crate::device::{FakeConfig, TxCode, TxReport};

        let inner = Arc::new(crate::device::FakeDevice::new(FakeConfig { clock: crate::ClockMode::Manual, ..FakeConfig::default() }));
        let feed = Arc::new(super::super::test_support::ReportFeed::new(inner.clone()));
        // The flush counts an ack stamped at or after the device time it reads before its send: the clock is held at it while the reports are set.
        let _guard = super::super::test_support::clock_guard(&inner.host());
        let (core, _time, _events) = super::super::test_support::rig_on(feed.clone(), Vec::new(), 2_000);
        core.device.tx_open(0, &[0, 1]).unwrap();
        let now = feed.time_now().unwrap();
        let report = |code, channel| TxReport { code, tick: Some(now), channel };
        feed.give(report(TxCode::BurstAck, 0));
        feed.give(report(TxCode::BurstAck, 0));
        feed.give(report(TxCode::Other(77), 1));
        feed.give(report(TxCode::BurstAck, 1));
        let result = core.tx_flush(0, &[0, 1]);
        assert!(result.acknowledged, "{:?}", lock(&core.rec).device_async);
        let flush_rows: Vec<_> = lock(&core.rec).device_async.iter().filter(|row| row["tx_flush"] == true).map(|row| (row["code"].as_str().unwrap().to_owned(), row["channel"].as_u64())).collect();
        assert_eq!(flush_rows, [("BurstAck".to_owned(), Some(0)), ("BurstAck".to_owned(), Some(1))]);
        let stashed: Vec<_> = std::iter::from_fn(|| core.take_stashed_tx_report(0)).map(|report| (report.code, report.channel)).collect();
        assert_eq!(stashed, [(TxCode::BurstAck, 0), (TxCode::Other(77), 1)]);
    }

    #[test]
    fn ur_22_t3_flush_reports_after_the_deadline_stay_the_runs() {
        // UR-28 (T3): an Underflow read after the flush's deadline is not the flush's; it is stashed for the Run.
        use crate::device::{FakeConfig, FakeFault, TxCode};
        use crate::provider::test_support::LockSpy;
        use std::sync::Arc;

        let faults = vec![FakeFault::DropBurstAck, FakeFault::TxReport(Wall::ZERO, TxCode::Underflow)];
        let spy = Arc::new(LockSpy::new(FakeConfig { clock: crate::ClockMode::Real, faults, ..FakeConfig::default() }));
        let (core, _time, _events) = super::super::test_support::rig_on(spy.clone(), Vec::new(), 2_000);
        spy.watch(&core);
        let gate = spy.stop_after("tx_async");
        let (done, finished) = std::sync::mpsc::channel();
        let opener = core
            .device
            .host()
            .spawn("late-tx-flush-underflow", {
                let core = core.clone();
                move || {
                    core.open_device(Dir::Tx, 0, Channels::first(1)).unwrap();
                    let _ = done.send(core.tx_flush(0, &[0]));
                }
            })
            .unwrap();
        gate.wait();
        std::thread::sleep(Wall::from_millis(120));
        gate.release();
        opener.join().unwrap();

        let flush = finished.recv().unwrap();
        assert!(!flush.acknowledged);
        assert!(core.take_stashed_tx_report(0).is_some_and(|report| report.code == TxCode::Underflow), "the late Underflow remains for the Run");
        assert!(lock(&core.rec).device_async.iter().all(|row| row["tx_flush"] != true), "a late report is not recorded as the flush's: {:?}", lock(&core.rec).device_async);
    }

    #[test]
    fn ur_22_t3_loss_during_flush_records_its_reports() {
        // UR-28, UR-29 (T3): an Underflow read before a device loss during the flush wait is the flush's; the loss is one DEVICE_LOST and no TX_UNDERFLOW.
        use crate::device::{FakeConfig, FakeFault, TxCode};

        let config =
            FakeConfig { faults: vec![FakeFault::DropBurstAck, FakeFault::TxReport(Wall::ZERO, TxCode::Underflow), FakeFault::TxAsyncFails(Wall::from_millis(50), true)], ..FakeConfig::default() };
        let (core, _device, _time, events) = super::super::test_support::rig_with(config, Vec::new());
        core.device.tx_open(0, &[0]).unwrap();
        let result = core.tx_flush(0, &[0]);
        assert!(!result.acknowledged && core.is_lost());
        let flush_rows: Vec<_> = lock(&core.rec).device_async.iter().filter(|row| row["tx_flush"] == true).map(|row| row["code"].as_str().unwrap().to_owned()).collect();
        assert_eq!(flush_rows, ["Underflow"], "{:?}", lock(&core.rec).device_async);
        let emitted = events.drain(core.at(core.now()));
        assert_eq!(emitted.iter().filter(|event| event.kind.as_str() == EventKind::DEVICE_LOST).count(), 1, "{emitted:?}");
        assert!(emitted.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TX_UNDERFLOW), "{emitted:?}");
    }

    #[test]
    fn ur_22_t3_ack_read_returned_after_deadline_is_not_a_flush_success() {
        use crate::device::FakeConfig;
        use crate::provider::test_support::LockSpy;
        use std::sync::Arc;

        let spy = Arc::new(LockSpy::new(FakeConfig { clock: crate::ClockMode::Real, ..FakeConfig::default() }));
        let (core, _time, _events) = super::super::test_support::rig_on(spy.clone(), Vec::new(), 2_000);
        spy.watch(&core);
        let gate = spy.stop_after("tx_async");
        let (done, finished) = std::sync::mpsc::channel();
        let opener = core
            .device
            .host()
            .spawn("late-tx-flush-ack", {
                let core = core.clone();
                move || {
                    core.open_device(Dir::Tx, 0, Channels::first(1)).unwrap();
                    let _ = done.send(core.tx_flush(0, &[0]));
                }
            })
            .unwrap();
        gate.wait();
        std::thread::sleep(Wall::from_millis(120));
        gate.release();
        opener.join().unwrap();

        let flush = finished.recv().unwrap();
        assert!(!flush.acknowledged, "an ack read returned after the total deadline completed T3");
        assert!(core.take_stashed_tx_report(0).is_some_and(|report| report.code == TxCode::BurstAck), "the late ack remains available to the report owner");
        assert_eq!(lock(&core.rec).rejected.iter().filter(|row| row["call"] == "tx_flush").count(), 1);
        assert!(lock(&core.rec).device_async.iter().all(|row| row["tx_flush"] != true), "a late ack is not recorded as a timely flush ack");
    }

    #[test]
    fn ur_22_t3_stop_interrupts_an_open_flush_wait() {
        use crate::device::FakeConfig;
        use crate::provider::test_support::LockSpy;
        use std::sync::Arc;

        let spy = Arc::new(LockSpy::new(FakeConfig { clock: crate::ClockMode::Manual, ..FakeConfig::default() }));
        let (core, _time, _events) = super::super::test_support::rig_on(spy.clone(), Vec::new(), 2_000);
        spy.watch(&core);
        let gate = spy.stop_before("tx_async");
        let (done, result_rx) = std::sync::mpsc::channel();
        let opener = core
            .device
            .host()
            .spawn("tx-flush-stop", {
                let core = core.clone();
                move || {
                    let _ = done.send(core.open_tx_confirmed(0, Channels::first(1), i64::MIN));
                }
            })
            .unwrap();
        gate.wait();
        lock(&core.streams).stop = Some((core.now(), StopMode::Orderly));
        gate.release();
        opener.join().unwrap();
        let error = match result_rx.recv().unwrap() {
            Err(error) => error,
            Ok(_) => panic!("Provider::stop let streamer open complete"),
        };
        assert!(!error.lost && error.message.contains("Provider::stop"), "{error:?}");
        assert!(!core.is_lost());
        assert!(lock(&core.rec).rejected.iter().all(|row| row["call"] != "tx_flush"), "Stop is distinct from a missing ack");
    }

    fn cfg(channels: u32) -> Config {
        Config { channels: Channels::first(channels), ratio: Rational::new(200, 1).unwrap() }
    }

    fn line(direction: Direction) -> Line {
        Line::new(timeline::Stream { direction, origin: 0, config: cfg(1), lead: 0, call: 2_000, allowance: 0 })
    }

    fn two_by_two_with_device() -> (Arc<Core>, Arc<crate::device::FakeDevice>) {
        let (core, device, _, _) = super::super::test_support::rig();
        {
            let mut streams = lock(&core.streams);
            *streams = Streams::with_streams(2, 2);
            for dir in [Direction::Rx, Direction::Tx] {
                for k in 0..2 {
                    streams.lines.insert((dir, k), line(dir));
                }
            }
        }
        (core, device)
    }

    fn two_by_two() -> Arc<Core> {
        two_by_two_with_device().0
    }

    fn active_rx_chain(core: &Core, k: usize) {
        core.rx_chain[k].lock().adopt_start(SegmentKey { by: Some(1), origin: 0 }, 0);
    }

    #[test]
    fn rx_chain_reuse_guard_rejects_open_and_close_of_an_active_chain() {
        let (core, device) = two_by_two_with_device();
        active_rx_chain(&core, 0);
        let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = core.open_device(Dir::Rx, 0, Channels::first(1));
        }));
        assert!(opened.is_err(), "an Armed chain cannot be reopened");
        assert!(!device.calls().iter().any(|call| call.starts_with("rx_open")), "the guard runs before the device call: {:?}", device.calls());

        let closed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| core.close_device(Dir::Rx, 0)));
        assert!(closed.is_err(), "an Armed chain cannot be closed");
        assert!(!device.calls().iter().any(|call| call.starts_with("rx_close")), "the guard runs before the device call: {:?}", device.calls());
    }

    #[test]
    fn ur_34_a_device_loss_waits_for_an_admitted_streamer_open_and_close() {
        for (call, opening) in [("rx_open", true), ("rx_close", false)] {
            let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
            let (core, _time, _events) = super::super::test_support::rig_on(spy.clone(), Vec::new(), 2_000);
            spy.watch(&core);
            if !opening {
                core.device.rx_open(0, &[0]).unwrap();
            }
            let gate = spy.stop_before(call);
            let call_core = core.clone();
            let call_thread = core
                .device
                .host()
                .spawn("streamer-lifecycle", move || {
                    if opening {
                        call_core.open_device(Dir::Rx, 0, Channels::first(1)).unwrap();
                    } else {
                        call_core.close_device(Dir::Rx, 0);
                    }
                })
                .unwrap();
            gate.wait();

            let (waiting, reached) = std::sync::mpsc::channel();
            let (continue_loss, continue_rx) = std::sync::mpsc::channel();
            let continue_rx = Mutex::new(continue_rx);
            super::super::test_support::probe(&core, "device_gate_waiting", move |_| {
                let _ = waiting.send(());
                let _ = continue_rx.lock().unwrap().recv();
            });
            let loss_core = core.clone();
            let loss_thread = core.device.host().spawn("device-loss", move || loss_core.device_lost(Some(0), "test loss")).unwrap();
            assert!(reached.recv_timeout(Wall::from_secs(10)).is_ok(), "loss waits for the admitted {call}");
            let _ = continue_loss.send(());
            gate.release();
            call_thread.join().unwrap();
            loss_thread.join().unwrap();

            let log = spy.log();
            let call = log.iter().position(|entry| entry == if opening { "rx_open 0 [0]" } else { "rx_close 0" }).unwrap_or_else(|| panic!("{call}: {log:?}"));
            let marked_lost = log.iter().position(|entry| entry == "mark_lost").unwrap_or_else(|| panic!("no mark_lost: {log:?}"));
            assert!(call < marked_lost, "the admitted call completed before loss publication: {log:?}");
            let before = log.len();
            assert!(core.open_device(Dir::Rx, 0, Channels::first(1)).unwrap_err().lost);
            core.close_device(Dir::Rx, 0);
            assert_eq!(spy.log().len(), before, "no open or close reaches a lost device: {:?}", spy.log());
        }
    }

    #[test]
    fn ur_34_a_rate_read_waiting_for_device_gate_does_not_call_after_loss() {
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let (core, _time, _events) = super::super::test_support::rig_on(spy.clone(), Vec::new(), 2_000);
        spy.watch(&core);
        let (entered, reached) = std::sync::mpsc::channel();
        let (resume, waiting) = std::sync::mpsc::channel();
        let waiting = Mutex::new(waiting);
        super::super::test_support::probe(&core, "rates_before_gate", move |_| {
            let _ = entered.send(());
            let _ = waiting.lock().unwrap().recv();
        });
        let worker = core.clone();
        let (done, result_rx) = std::sync::mpsc::channel();
        let reader = core
            .device
            .host()
            .spawn("rate-read", move || {
                let _ = done.send(worker.check_rates(Dir::Rx, 0));
            })
            .unwrap();
        assert!(reached.recv_timeout(Wall::from_secs(10)).is_ok(), "the rate read passed its first loss check before waiting for the gate");
        core.device_lost(Some(0), "test loss");
        let _ = resume.send(());
        reader.join().unwrap();
        // The refusal is the Provider's own (UR-29): the read never reached the Bundle, whose admission would also have refused it (#129).
        let error = result_rx.recv_timeout(Wall::from_secs(10)).unwrap().unwrap_err();
        assert!(error.lost && !error.reached, "a refusal before any device call");
        assert_eq!(error.message, "UR-29: the device is lost before the rate comparison");
        assert_eq!(core.device.refusals(), 0, "the Bundle refused nothing: the read was stopped before it");
        assert!(!spy.log().iter().any(|call| call.starts_with("rates ")), "the rate read called a lost device: {:?}", spy.log());
    }

    #[test]
    fn ur_34_a_rate_refusal_leaves_the_stream_record_unknown() {
        let (core, device) = two_by_two_with_device();
        lock(&core.rates)[0][Dir::Rx as usize] = Some(Err("UR-13: test rate-set refusal".to_owned()));
        assert!(core.open_streamer(Dir::Rx, 0, Channels::first(1)).is_err());
        let streams = lock(&core.streams);
        let state = streams.stream(stream_key(Dir::Rx, 0));
        assert_eq!(state.set, DeviceSet::Unknown);
        assert_eq!(state.configured, None);
        let calls = device.calls();
        let open = calls.iter().position(|call| call == "rx_open 0 [0]").unwrap();
        let close = calls.iter().position(|call| call == "rx_close 0").unwrap();
        assert!(open < close, "the opened streamer was closed before the record was refused: {calls:?}");
    }

    fn lost_rates_spy(nth_open_fault: Vec<crate::device::FakeFault>) -> (Arc<Core>, Arc<super::super::test_support::LockSpy>) {
        let spy = Arc::new(super::super::test_support::LockSpy::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, faults: nth_open_fault, ..crate::device::FakeConfig::default() }));
        let (core, _time, _events) = super::super::test_support::rig_on(spy.clone(), Vec::new(), 2_000);
        spy.watch(&core);
        (core, spy)
    }

    #[test]
    fn ur_29_a_lost_rate_read_is_the_devices_own_error_and_is_not_cached() {
        // UR-29, UR-13, #101: a rate read that finds the device gone is that error, unchanged; nothing is held for it, so the direction is not
        // compared; once the loss is published a later comparison makes no device call.
        let (core, spy) = lost_rates_spy(vec![crate::device::FakeFault::LostOnCall("rates", 0)]);
        let error = core.check_rates(Dir::Rx, 0).unwrap_err();
        assert!(error.lost);
        assert_eq!(error.message, "fake: the device is gone (lost on rates)");
        assert!(!core.rates_checked_of(0, Dir::Rx), "a lost read compared nothing");
        assert_eq!(spy.seen("rates"), 1);
        // The Bundle closed on that answer: a later read is refused with the same answer and no device call, and still compares nothing.
        let again = core.check_rates(Dir::Rx, 0).unwrap_err();
        assert!(again.lost, "the loss is not held as a refusal: {again:?}");
        assert_eq!(again.message, error.message, "the refused read returns the first lost answer");
        assert!(!core.rates_checked_of(0, Dir::Rx), "a refused read compared nothing");
        assert_eq!(spy.seen("rates"), 1, "and the read is not made again");
        core.device_lost(Some(0), "test: published");
        let published = core.check_rates(Dir::Rx, 0).unwrap_err();
        assert_eq!(published.message, "UR-29: the device is lost before the rate comparison");
        assert_eq!(spy.seen("rates"), 1, "a published loss makes no device call");
    }

    #[test]
    fn ur_29_an_open_whose_rate_read_is_lost_closes_no_streamer() {
        // UR-29, UR-13, UR-36, #101: after a successful open the rate read finds the device gone; the loss is the caller's to publish and no device
        // call (a close of the streamer just opened) is made between the read and it. One fresh device for each open: the loss lasts.
        for dir in [Dir::Rx, Dir::Tx] {
            let (core, spy) = lost_rates_spy(vec![crate::device::FakeFault::LostOnCall("rates", 0)]);
            let error = core.open_streamer(dir, 0, Channels::first(1)).unwrap_err();
            assert!(error.lost, "{dir:?}");
            let order = spy.order();
            assert_eq!(order.iter().rfind(|name| **name != "mark_lost"), Some(&"rates"), "{dir:?}: no close after the lost read: {order:?}");
            let streams = lock(&core.streams);
            let state = streams.stream(stream_key(dir, 0));
            assert_eq!(state.set, DeviceSet::Unknown, "{dir:?}");
            assert_eq!(state.configured, None, "{dir:?}");
        }
    }

    #[test]
    fn ur_13_an_open_whose_rate_comparison_refuses_closes_the_streamer() {
        // UR-13, UR-36: the non-lost twin: a refused comparison closes the streamer it followed, last of the device's calls.
        for dir in [Dir::Rx, Dir::Tx] {
            let (core, spy) = lost_rates_spy(vec![crate::device::FakeFault::RatesMismatch(0)]);
            let error = core.open_streamer(dir, 0, Channels::first(1)).unwrap_err();
            assert!(!error.lost && error.message.starts_with("UR-13:"), "{dir:?}: {error:?}");
            let order = spy.order();
            assert_eq!(order.last(), Some(&if dir == Dir::Rx { "rx_close" } else { "tx_close" }), "{dir:?}: {order:?}");
        }
    }

    #[test]
    fn ur_36_the_owner_step_follows_the_record() {
        // UR-36: a configure when the record has the set open; an open when nothing is open or the set is not the open one.
        let mut streams = Streams::with_streams(2, 2);
        let (k, set) = (stream_key(Dir::Rx, 0), Channels::first(1));
        assert_eq!(streams.owner_step(k, set), Owner::Open, "nothing is open");
        streams.record_open(k, Some(set));
        assert_eq!(streams.owner_step(k, set), Owner::Configure, "open");
        assert_eq!(streams.owner_step(k, Channels::first(2)), Owner::Open, "another set");
    }

    #[test]
    fn ur_26_an_end_takes_delivered_from_each_segment_s_own_stream() {
        // UR-26, RM-16 (S12b): an end cuts each receive line at its own first sample not
        // delivered; an Orderly end floors it at its own instant, per line.
        let core = two_by_two();
        {
            let mut streams = lock(&core.streams);
            for (stream, k) in [(stream_key(Dir::Rx, 0), 1_000), (stream_key(Dir::Rx, 1), 500)] {
                streams.started(stream, 0, cfg(1));
                streams.delivered(stream, 0, cfg(1), k);
            }
            streams.end(&core, 5_000, true, false);
            core.release_streams(streams);
        }
        let streams = lock(&core.streams);
        assert_eq!(streams.planned(stream_key(Dir::Rx, 0))[0].segment.cut, Some(1_000));
        assert_eq!(streams.planned(stream_key(Dir::Rx, 1))[0].segment.cut, Some(500));

        let core = two_by_two();
        {
            let mut streams = lock(&core.streams);
            for (stream, k) in [(stream_key(Dir::Rx, 0), 3_000), (stream_key(Dir::Rx, 1), 500)] {
                streams.started(stream, 0, cfg(1));
                streams.delivered(stream, 0, cfg(1), k);
            }
            streams.end(&core, 400_000, false, false);
            core.release_streams(streams);
        }
        let streams = lock(&core.streams);
        assert_eq!(streams.planned(stream_key(Dir::Rx, 0))[0].segment.cut, Some(3_000), "its own floor");
        assert_eq!(streams.planned(stream_key(Dir::Rx, 1))[0].segment.cut, Some(2_000), "its own instant, its own floor");

        // One end, one item per line, the same instant and arrival order.
        let core = two_by_two();
        {
            let mut streams = lock(&core.streams);
            streams.end(&core, 5_000, false, false);
            streams.end(&core, 6_000, false, false);
            core.release_streams(streams);
        }
        let streams = lock(&core.streams);
        for dir in [Direction::Rx, Direction::Tx] {
            for k in 0..2 {
                let ends: Vec<_> = streams.line((dir, k)).unwrap().items.iter().filter(|item| matches!(item.kind, Kind::End { .. })).collect();
                assert_eq!(ends.len(), 1, "{dir:?} {k}");
                assert_eq!((ends[0].e, ends[0].seq), (5_000, 1), "{dir:?} {k}");
            }
        }
    }

    /// The two-by-two rig with transmit stream 0's clock registered at root tick `origin`, as `arm`
    /// does, and its line planned from there.
    fn tx_clock_at(origin: i64) -> (Arc<Core>, Clock) {
        let core = two_by_two();
        let clock = core.register_in(Dir::Tx, 0, 200, origin).unwrap();
        {
            let mut streams = lock(&core.streams);
            streams.stream_mut(stream_key(Dir::Tx, 0)).clock = Some(clock);
            streams.lines.insert(stream_key(Dir::Tx, 0), Line::new(timeline::Stream { direction: Direction::Tx, origin, config: cfg(1), lead: 0, call: 2_000, allowance: 0 }));
        }
        (core, clock)
    }

    /// The `ended_at` root tick of the transmit clock `clock`'s registry record.
    fn tx_clock_end(core: &Core, clock: Clock) -> Option<i64> {
        let record = core.clocks.sample_clock_records().into_iter().find(|record| record.domain == clock.domain).expect("the clock is registered");
        record.ended_at.map(|end| end.ticks_in(record.root).unwrap())
    }

    #[test]
    fn ur_23_a_transmit_clock_cut_at_its_origin_ends_at_the_booking() {
        // RM-25, VH-2: a Provider::stop at or before the clock's origin (S <= O) cuts the
        // segment at sample 0 and ends the clock at O; after O the plan has no cut and the
        // clock stays open. A booking after the end does not end it again.
        const O: i64 = 10_000;
        for (stop, ended) in [(O - 4_000, Some(O)), (O, Some(O)), (O + 400, None)] {
            let (core, clock) = tx_clock_at(O);
            crate::provider::test_support::end_streams(&core, stop, false, false);
            assert_eq!(lock(&core.streams).planned(stream_key(Dir::Tx, 0))[0].segment.cut, ended.map(|_| 0), "S {stop}");
            assert_eq!(tx_clock_end(&core, clock), ended, "S {stop}");
            let mut streams = lock(&core.streams);
            streams.changed(&core, stream_key(Dir::Tx, 0), None);
            // A refusal under the lock is published when the lock is released (UR-25).
            core.release_streams(streams);
            assert!(lock(&core.rec).rejected.is_empty(), "S {stop}: {:?}", lock(&core.rec).rejected);
        }
        // A loss: the same end through the thread that finds it, which bypasses the owner's work.
        let (core, clock) = tx_clock_at(O);
        core.device_lost(Some(0), "scripted loss");
        assert_eq!(tx_clock_end(&core, clock), Some(O));
        assert!(lock(&core.rec).rejected.is_empty(), "{:?}", lock(&core.rec).rejected);
    }

    // ------------------------------------------------------------ 1b-6a: the holder and the read

    #[test]
    fn ur_25_a_claim_owner_takes_only_a_free_stream() {
        let mut streams = Streams::with_streams(1, 1);
        let k = stream_key(Dir::Rx, 0);
        assert_eq!(streams.holder(k), Holder::Free);
        let claim = streams.claim_owner(k).expect("a free stream");
        assert_eq!(streams.holder(k), Holder::Owner);
        assert!(streams.claim_owner(k).is_none());
        assert_eq!(streams.holder(k), Holder::Owner);
        streams.give_back(claim);
        assert_eq!(streams.holder(k), Holder::Free);
        let claim = streams.claim_owner(k).expect("free again");
        assert_eq!(streams.holder(k), Holder::Owner);
        streams.give_back(claim);
        assert_eq!(streams.holder(k), Holder::Free);
    }

    // ------------------------------------------------------------ 1b-6b: the owner's delivered floor

    #[test]
    fn ur_26_a_finished_stream_clears_only_its_own_floor() {
        // UR-26, RM-16: finishing stream 1 clears its own floor and leaves stream 0's; an
        // abort's end after both delivered floors cuts stream 0 at its own floor and stream 1,
        // no longer running, at the end's instant instead.
        let core = two_by_two();
        let (rx0, rx1) = (stream_key(Dir::Rx, 0), stream_key(Dir::Rx, 1));
        {
            let mut streams = lock(&core.streams);
            for (stream, k) in [(rx0, 3_000), (rx1, 500)] {
                streams.started(stream, 0, cfg(1));
                streams.delivered(stream, 0, cfg(1), k);
            }
            streams.finished(rx1);
            assert_eq!(streams.first_undelivered(rx0), Some((0, cfg(1), 3_000)), "stream 0's floor stands");
            assert_eq!(streams.first_undelivered(rx1), None, "stream 1's floor is cleared");
            streams.end(&core, 800_000, true, false);
            core.release_streams(streams);
        }
        let streams = lock(&core.streams);
        assert_eq!(streams.planned(rx0)[0].segment.cut, Some(3_000), "stream 0's own delivered floor");
        assert_eq!(streams.planned(rx1)[0].segment.cut, Some(4_000), "stream 1 is cut at the end's instant, not its old floor");
    }

    #[test]
    fn ur_26_an_abort_end_floors_only_a_segment_uhd_rx_never_started() {
        // RM-16, RM-43: an abort that cuts a running segment uhd-rx never marked started cuts it at sample 0 (the plan drops it); an end that is not an abort keeps the end's instant, and so does
        // an abort of a segment that was started and has delivered (its own floor).
        for (abort, started, planned_cut) in [(true, false, None), (false, false, Some(4_000)), (true, true, Some(3_000))] {
            let core = two_by_two();
            let rx0 = stream_key(Dir::Rx, 0);
            {
                let mut streams = lock(&core.streams);
                if started {
                    streams.started(rx0, 0, cfg(1));
                    streams.delivered(rx0, 0, cfg(1), 3_000);
                }
                streams.end(&core, 800_000, abort, false);
                core.release_streams(streams);
            }
            let streams = lock(&core.streams);
            let cuts: Vec<Option<i64>> = streams.planned(rx0).iter().map(|planned| planned.segment.cut).collect();
            assert_eq!(cuts, planned_cut.into_iter().map(Some).collect::<Vec<_>>(), "abort {abort}, started {started}");
        }
    }

    #[test]
    fn ur_25_a_begin_read_needs_a_free_stream_and_no_read() {
        let mut streams = Streams::with_streams(1, 1);
        let k = stream_key(Dir::Rx, 0);
        assert!(streams.begin_read(k));
        assert!(streams.reading(k));
        assert_eq!(streams.holder(k), Holder::Free);
        assert!(!streams.begin_read(k), "a read is already in flight");
        assert!(streams.reading(k));
        streams.end_read(k);
        assert!(!streams.reading(k));

        let claim = streams.claim_owner(k).expect("free");
        assert!(!streams.begin_read(k));
        assert!(!streams.reading(k));
        streams.give_back(claim);
    }

    #[test]
    fn ur_25_a_begin_shutdown_read_ignores_the_holder() {
        let mut streams = Streams::with_streams(1, 1);
        let k = stream_key(Dir::Rx, 0);

        streams.begin_shutdown_read(k);
        assert!(streams.reading(k));
        assert_eq!(streams.holder(k), Holder::Free);
        streams.end_read(k);

        let claim = streams.claim_owner(k).expect("free");
        streams.begin_shutdown_read(k);
        assert!(streams.reading(k));
        assert_eq!(streams.holder(k), Holder::Owner);
        streams.end_read(k);
        streams.give_back(claim);

        let claim = streams.claim_owner(k).expect("free");
        streams.begin_shutdown_read(k);
        streams.begin_shutdown_read(k);
        assert!(streams.reading(k), "a second shutdown read leaves it set");
        streams.end_read(k);
        assert!(!streams.reading(k));
        streams.give_back(claim);
    }

    #[test]
    #[should_panic(expected = "UR-25: end_read without a read in flight")]
    fn ur_25_an_end_read_without_a_read_panics_in_the_test_build() {
        let mut streams = Streams::with_streams(1, 1);
        streams.end_read(stream_key(Dir::Rx, 0));
    }

    #[test]
    #[should_panic(expected = "UR-25: a claim of Owner was not given back")]
    fn ur_25_a_claim_dropped_without_give_back_panics_in_the_test_build() {
        let mut streams = Streams::with_streams(1, 1);
        let claim = streams.claim_owner(stream_key(Dir::Rx, 0)).expect("free");
        drop(claim);
    }

    #[test]
    fn ur_25_a_give_back_of_another_holder_panics_in_the_test_build_and_changes_nothing() {
        let mut streams = Streams::with_streams(1, 1);
        let k = stream_key(Dir::Rx, 0);
        let claim = streams.claim_owner(k).expect("free");
        let wrong = Claim { stream: k, holder: Holder::Free };
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            streams.give_back(wrong);
        }));
        assert!(caught.is_err(), "a claim the stream does not hold is refused");
        assert_eq!(streams.holder(k), Holder::Owner, "the real holder is untouched");
        streams.give_back(claim);
        assert_eq!(streams.holder(k), Holder::Free);
    }

    /// The `DEVICE_LOST` events delivered so far, draining the collector.
    fn devices_lost(events: &ezsdr_kernel::event::EventCollector) -> usize {
        events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count()
    }

    /// UR-29, design 8b §3.1: the `Bundle`'s stamp is what the Provider publishes — the first error's leaf names the loss, and a later one does not name it again.
    #[test]
    fn bundle_errors_carry_the_failing_handle_through_publication() {
        use crate::RxRecv;
        use crate::bundle::test_leaf::RecSpy;
        use crate::host::HostClock;
        use ezsdr_kernel::module_api::Fidelity;

        let clock = HostClock::manual();
        let a = RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let b = RecSpy::new("b", clock.clone(), 200_000_000, Fidelity::NONE, 2, 1);
        let bundle = Arc::new(crate::Bundle::new(vec![a.clone(), b.clone()]).unwrap());
        let (core, _time, events) = crate::provider::test_support::rig_on_bundle(bundle.clone());
        a.clear();
        b.clear();

        assert!(!core.publish_loss(&DeviceError::failed("not a loss")));
        assert_eq!(*core.lost_device.lock().unwrap(), None);
        assert_eq!(devices_lost(&events), 0, "a failure that is not a loss publishes nothing");

        // Instance channel 1 is leaf 1's and channel 0 leaf 0's: stream 0 lives on leaf 1, stream 1 on leaf 0.
        bundle.rx_open(0, &[1]).unwrap();
        bundle.rx_open(1, &[0]).unwrap();
        b.fail_next("rx_recv", DeviceError { lost: true, message: "UR-29: the receive failed".to_owned(), device: None, reached: true });
        a.fail_next("rx_start", DeviceError { lost: true, message: "UR-29: the start failed".to_owned(), device: None, reached: true });

        let first = match bundle.rx_recv(0, 10, Wall::from_millis(1), false) {
            RxRecv::Failed(error) => error,
            other => panic!("the receive's failure: {other:?}"),
        };
        assert_eq!(first.device, Some(1), "stream 0's leaf is leaf 1");
        // The Bundle closed on that answer: the next call, on the other leaf, is refused with that answer and reaches no leaf.
        let second = bundle.rx_start(1, 0).unwrap_err();
        assert_eq!(second.device, Some(1), "a refused call returns the first lost answer, whose leaf is leaf 1");
        assert_eq!(second.message, first.message);
        assert!(!a.log().iter().any(|line| line.starts_with("rx_start")), "leaf 0 was not called: {:?}", a.log());

        assert!(core.publish_loss(&first));
        assert_eq!(*core.lost_device.lock().unwrap(), Some(Some(1)), "the published loss names leaf 1");
        assert!(core.publish_loss(&second));
        assert_eq!(*core.lost_device.lock().unwrap(), Some(Some(1)), "the first publication names the loss; the later one does not overwrite it");
        // C4b: the event's message and the row name leaf 1, the device of the error published first; the later one is not published at all.
        crate::provider::test_support::assert_one_device_lost(&core, &events, "device 1: UR-29: the receive failed", Some(1));
        for spy in [&a, &b] {
            assert_eq!(spy.log().iter().filter(|line| *line == "mark_lost").count(), 1, "both leaves are marked lost once: {:?}", spy.log());
        }
    }

    /// UR-29, #129: a call refused after a loss carries the first lost answer, so whichever of the two errors the Provider publishes first, the event and the row name that answer.
    #[test]
    fn ur_29_a_refusal_that_publishes_first_names_the_first_lost_answer() {
        use crate::RxRecv;
        use crate::bundle::test_leaf::RecSpy;
        use crate::host::HostClock;
        use ezsdr_kernel::module_api::Fidelity;

        let clock = HostClock::manual();
        let a = RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let b = RecSpy::new("b", clock.clone(), 200_000_000, Fidelity::NONE, 2, 1);
        let bundle = Arc::new(crate::Bundle::new(vec![a.clone(), b.clone()]).unwrap());
        let (core, _time, events) = crate::provider::test_support::rig_on_bundle(bundle.clone());
        bundle.rx_open(0, &[1]).unwrap();
        bundle.rx_open(1, &[0]).unwrap();
        b.fail_next("rx_recv", DeviceError { lost: true, message: "UR-29: the receive failed".to_owned(), device: None, reached: true });
        a.clear();
        let first = match bundle.rx_recv(0, 10, Wall::from_millis(1), false) {
            RxRecv::Failed(error) => error,
            other => panic!("the receive's failure: {other:?}"),
        };
        let second = bundle.rx_start(1, 0).unwrap_err();
        assert_eq!(second.device, Some(1));
        assert_eq!(second.message, "UR-29: the receive failed");
        assert!(!a.log().iter().any(|line| line.starts_with("rx_start")), "leaf 0 was not called: {:?}", a.log());
        // The refused call's error is published first; the first answer after it changes nothing.
        assert!(core.publish_loss(&second));
        assert!(core.publish_loss(&first));
        assert_eq!(*core.lost_device.lock().unwrap(), Some(Some(1)));
        crate::provider::test_support::assert_one_device_lost(&core, &events, "device 1: UR-29: the receive failed", Some(1));
    }

    /// UR-29, #129: the loss closes the `Bundle` after the end is booked and before the flag shows it; the latch is a store, so no leaf is called under `streams`, and the leaves are marked after.
    #[test]
    fn ur_29_the_bundle_admits_no_call_before_the_loss_shows_and_after_the_end_is_booked() {
        use crate::bundle::test_leaf::RecSpy;
        use crate::host::HostClock;
        use ezsdr_kernel::module_api::Fidelity;

        let clock = HostClock::manual();
        let a = RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let bundle = Arc::new(crate::Bundle::new(vec![a.clone()]).unwrap());
        let (core, _time, _events) = crate::provider::test_support::rig_on_bundle(bundle.clone());
        a.clear();
        let seen = Arc::new(Mutex::new(None));
        {
            let (seen, core, a) = (seen.clone(), core.clone(), a.clone());
            crate::provider::test_support::probe(&core.clone(), "device_lost_admission_closed", move |streams| {
                let before = a.log().len();
                let refused = core.device.time_now_of(0).is_err_and(|error| error.lost);
                *seen.lock().unwrap() = Some((
                    {
                        let streams = streams.expect("the probe is given the streams");
                        streams.lost_at.is_some() && streams.ended
                    },
                    core.is_lost(),
                    refused,
                    core.device.refusals(),
                    a.log().len() == before,
                    a.log(),
                ));
            });
        }
        core.device_lost(Some(0), "the loss");
        let (booked, flag, refused, refusals, no_leaf_call, log) = seen.lock().unwrap().take().expect("the probe ran");
        assert!(booked, "the loss's instant and the streams' end are booked before the latch");
        assert!(!flag, "the Provider's flag shows the loss only after the latch");
        assert!(refused && refusals == 1, "a read made at the latch is refused by the Bundle");
        assert!(no_leaf_call && !log.iter().any(|line| line == "mark_lost" || line == "time_now"), "no leaf call under `streams`: {log:?}");
        assert!(core.is_lost());
        assert_eq!(a.log().iter().filter(|line| *line == "mark_lost").count(), 1, "the leaf is marked once, after the publication: {:?}", a.log());
    }

    #[test]
    fn ur_30_a_refusal_naming_its_action_is_a_refusal() {
        // #128 E1: a refusal that names its Action goes to the sink as that Action's refusal (MA-14; the Run's event bound never cuts it); one with no Action is an ordinary control event.
        let (core, _device, _time, _events, _log, routes) = super::super::test_support::rig_with_links_tapped(Vec::new());
        core.command_rejected(Some(ActionId(7)), "update_parameter", "refused as taken");
        core.command_rejected(None, "tx_burst", "cancelled later");
        let refused = kinds::COMMAND_REJECTED.to_owned();
        assert_eq!(*routes.lock().unwrap(), [(format!("refusal:{refused}"), Some(ActionId(7))), (refused, None)]);
    }
}

#[cfg(test)]
mod t3;
