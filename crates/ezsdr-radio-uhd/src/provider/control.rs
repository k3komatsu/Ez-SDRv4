//! uhd-control (UR-14): drains the `ActionReceiver` with MA-14b's loop, books each
//! Action — a stream's commands on its timeline, which it shares with the stream's owner —
//! and every 500 ms checks the reference and reads the device's time. It never waits for a
//! device instant.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use std::time::Duration as Wall;

use ezsdr_kernel::event::{Action, ActionId, Severity};
use ezsdr_kernel::id::{ClockDomainId, ResourceId};
use ezsdr_kernel::module_api::{ActionReceiver, Dispatched};
use ezsdr_kernel::spec::{Key, Value};
use ezsdr_kernel::stream::{BurstOpen, Direction, LateOutcome};
use ezsdr_kernel::time::{AbsoluteDeadline, Duration, Rational, TimeError, TimePoint};
use ezsdr_radio::kinds;
use ezsdr_radio::payloads::{ClockLostPayload, ClockReference, TimeErrorCause, TimeErrorOutcome, TimeErrorPayload};
use ezsdr_radio::staging::{Overlap, Staging, SwitchRefusal, handover_horizon, ordinary_k};
use ezsdr_radio::start_result::take_report_start;
use ezsdr_radio::timeline::{self, Channels, Config, Item, Kind, Line, Segment, StreamKey};
use serde_json::json;

#[cfg(test)]
use super::core::booked_stream;
use super::core::{Clock, Core, StartMark, lock, stream_key};
use super::mode::DescriptionExt;
use super::tx::Held;
use crate::device::{Device, DeviceError, Dir, Iq, Settings, decimation};
use crate::host::HostClock;
use crate::profile::{DELIVERY_ALLOWANCE_NS, DEVICE_LEAD_NS};
use ezsdr_radio::Addressed;

/// UR-29: why a start taken after the loss is refused.
const LOST: &str = "UR-29: the device is lost";
const POLL: Wall = Wall::from_millis(1);
const CHECK: Wall = Wall::from_millis(500);

/// The configuration a segment begins with, shared with its owner: the one in effect at the
/// segment's origin (UR-12, UR-17), its rate and channel set the segment's. It is the
/// configuration `start_rx` snapshots at its booking (RM-21, UR-26).
pub(crate) struct ColdConfig {
    /// The values of record when the snapshot was taken, shared with every other snapshot taken while no value was set (RM-21, RM-41: a booking does not copy the map).
    base: Arc<BTreeMap<Key, Value>>,
    /// The Action that took this snapshot, which a refusal of its configuration names.
    action: Option<ActionId>,
    /// The transmit stream's generation the snapshot carries (RM-21); none for a receive start.
    generation: Option<u64>,
    /// The root tick a timed `start_rx` asked for (RM-25); none for an untimed one and for a burst.
    pub(crate) asked: Option<i64>,
}

impl ColdConfig {
    #[cfg(test)]
    pub(crate) fn new(base: impl Into<Arc<BTreeMap<Key, Value>>>) -> Self {
        Self { base: base.into(), action: None, generation: None, asked: None }
    }

    /// The snapshot of the `start_rx` `id`.
    pub(crate) fn of(base: impl Into<Arc<BTreeMap<Key, Value>>>, id: ActionId) -> Self {
        Self { base: base.into(), action: Some(id), generation: None, asked: None }
    }

    /// The snapshot of the transmit burst `id` at the stream's `generation` (RM-21).
    pub(crate) fn of_tx(base: impl Into<Arc<BTreeMap<Key, Value>>>, id: ActionId, generation: u64) -> Self {
        Self { base: base.into(), action: Some(id), generation: Some(generation), asked: None }
    }

    pub(crate) fn action(&self) -> Option<ActionId> {
        self.action
    }

    /// The values map this snapshot refers to (a test counts the references to it).
    #[cfg(test)]
    pub(crate) fn values(&self) -> &Arc<BTreeMap<Key, Value>> {
        &self.base
    }

    /// Configures the direction for `segment` (UR-12), each of its channels' own settings;
    /// returns the decimation.
    pub fn configure(&self, core: &Core, dir: Dir, segment: &Segment, k: usize) -> Result<i64, DeviceError> {
        let ratio = segment.config.ratio;
        let rate = core.mcr as f64 * ratio.den() as f64 / ratio.num() as f64;
        let channels: Vec<(usize, Settings)> = segment
            .config
            .channels
            .iter()
            .map(|chan| {
                let mut settings = core.description.settings(&self.base, dir, k, chan as usize);
                settings.rate = Some(rate);
                (chan as usize, settings)
            })
            .collect();
        core.configure(dir, &channels, rate, k)
    }

    /// Configures transmit stream `k`'s `channels` to this snapshot's values, untimed (R4). The rate
    /// is the Run's, so it is not set; `rate` is what the read-back is checked against.
    pub fn configure_tx(&self, core: &Core, channels: Channels, k: usize, rate: f64) -> Result<(), DeviceError> {
        let channels: Vec<(usize, Settings)> = channels
            .iter()
            .map(|chan| {
                let mut settings = core.description.settings(&self.base, Dir::Tx, k, chan as usize);
                settings.rate = None;
                (chan as usize, settings)
            })
            .collect();
        core.configure(Dir::Tx, &channels, rate, k).map(|_| ())
    }

    pub(crate) fn generation(&self) -> Option<u64> {
        self.generation
    }

    /// The snapshot of a booking a halt released (RM-41): the Action and the generation the owner still reads, and no values.
    pub(crate) fn released(&self) -> ColdConfig {
        static NONE: std::sync::OnceLock<Arc<BTreeMap<Key, Value>>> = std::sync::OnceLock::new();
        ColdConfig { base: NONE.get_or_init(Default::default).clone(), action: self.action, generation: self.generation, asked: self.asked }
    }
}

/// A planned segment as the stream's owner reads it (UR-25).
#[derive(Clone)]
pub(crate) struct Planned {
    pub segment: Segment,
    /// The stream's number (RM-29), which an applied rate row names: the rate is the
    /// stream's key under the layout.
    pub k: usize,
    /// The configuration in effect at its origin; none for the stream's first segment, or one
    /// whose command is pruned, which the owner has begun already.
    pub settings: Option<Arc<ColdConfig>>,
    /// The command that began it was refused at its instant, by uhd-control or by the stream's
    /// owner; a refused segment halts its stream (UR-25).
    pub refused: bool,
}

impl Planned {
    /// The segment's channel set (RM-29): the stream's channels in channel order.
    pub fn set(&self) -> Channels {
        self.segment.config.channels
    }

    /// Root ticks per sample.
    pub fn n(&self) -> i64 {
        self.segment.config.ratio.num() as i64
    }

    /// Configures the direction for the segment (UR-12), as [`ColdConfig::configure`].
    pub fn configure(&self, core: &Core, dir: Dir) -> Result<i64, DeviceError> {
        match &self.settings {
            Some(settings) => settings.configure(core, dir, &self.segment, self.k),
            None => Err(DeviceError::failed("UR-25: the segment has no configuration")),
        }
    }
}

pub(crate) struct Control {
    pub core: Arc<Core>,
    /// The Spec resource a refusal names (RM-21); `start` sets it from the fragment.
    pub resource: String,
    pub actions: Arc<dyn ActionReceiver>,
    /// The receive values of record: the Run's configuration and the values a stopped stream accepted,
    /// which a `start_rx` snapshots at its booking (RM-21, UR-26).
    pub staging: Staging,
    /// What the poll knows of each device, in `args` order (UR-27, UR-29).
    watch: Vec<Watch>,
    /// When each device's turn in the poll falls (UR-14).
    /// Set when the poll begins (`begin_poll`), so that the first turn is one period after that and not after the construction.
    poller: Option<Poller>,
    /// The device's host clock (plan 30 §4.3): the control poll and its checks run on it.
    host: HostClock,
    /// The decoded copies of the Run's inputs the transmit bookings hold (RM-41, UR-21), shared per `(hash, stream)`.
    share: InputShare,
}

/// The decoded copies of input waveforms that the transmit bookings of a stream hold (RM-41, UR-21). Booking one input many times on a stream holds one decoded copy, not one per booking: a
/// copy lives while some booking, or an open burst holds it (a repeat's tiling gives it a copy of its own), and the cache keeps only a `Weak` to it, so it never keeps a copy alive. A generated waveform is never shared
/// (its bytes are the booking's own, and RM-41 counts each). The key carries the stream because the decoded shape (channels) is the stream's.
///
/// It is a field of `Control` and is read and written only by uhd-control's own thread, before the booking's critical section: no decode and no lookup runs under the streams lock the
/// transmit owner shares.
#[derive(Default)]
struct InputShare {
    copies: std::collections::HashMap<(ezsdr_kernel::hash::ContentHash, usize), std::sync::Weak<Vec<Vec<Iq>>>>,
    /// The map's size at which dead entries are swept next: twice what the last sweep left (at least [`SHARE_SWEEP_FLOOR`]), so a miss costs amortised constant work, not a scan of the map.
    sweep_at: usize,
    /// The sweeps made (a test reads it).
    #[cfg(test)]
    sweeps: u64,
    /// The decodes made (a test reads it).
    #[cfg(test)]
    decodes: u64,
    /// Whether the streams lock was free at each decode and each lookup (a test reads it).
    #[cfg(test)]
    lock_free: Vec<bool>,
}

/// The fewest entries an [`InputShare`] holds before it sweeps the dead ones.
const SHARE_SWEEP_FLOOR: usize = 8;

impl InputShare {
    /// The decoded copy of `bytes` for transmit stream `k` of `channels` channels: the live copy of an input already decoded for the stream, else a new one.
    fn get(&mut self, core: &Core, waveform: &ezsdr_kernel::event::WaveformRef, bytes: &[u8], k: usize, channels: usize) -> Arc<Vec<Vec<Iq>>> {
        #[cfg(test)]
        self.lock_free.push(core.streams.try_lock().is_ok());
        #[cfg(not(test))]
        let _ = core;
        let key = match waveform {
            ezsdr_kernel::event::WaveformRef::Input { artifact } => Some((artifact.hash.clone(), k)),
            ezsdr_kernel::event::WaveformRef::Generated { .. } => None,
            // A waveform this build does not know is not kept for reuse.
            _ => None,
        };
        if let Some(copy) = key.as_ref().and_then(|key| self.copies.get(key)).and_then(std::sync::Weak::upgrade) {
            return copy;
        }
        #[cfg(test)]
        {
            self.decodes += 1;
            self.lock_free.push(core.streams.try_lock().is_ok());
        }
        let unit = 8 * channels;
        let mut samples: Vec<Vec<Iq>> = vec![Vec::with_capacity(bytes.len() / unit); channels];
        for frame in bytes.chunks_exact(unit) {
            for (chan, pair) in frame.chunks_exact(8).enumerate() {
                let re = f32::from_le_bytes(pair[0..4].try_into().expect("four bytes"));
                let im = f32::from_le_bytes(pair[4..8].try_into().expect("four bytes"));
                samples[chan].push([ezsdr_hostmem::quantize(re), ezsdr_hostmem::quantize(im)]);
            }
        }
        let copy = Arc::new(samples);
        if let Some(key) = key {
            if self.copies.len() >= self.sweep_at {
                self.copies.retain(|_, copy| copy.strong_count() > 0);
                self.sweep_at = (2 * self.copies.len()).max(SHARE_SWEEP_FLOOR);
                #[cfg(test)]
                {
                    self.sweeps += 1;
                }
            }
            self.copies.insert(key, Arc::downgrade(&copy));
        }
        copy
    }
}

/// One device's facts in the control poll, kept with the device so that a read of another cannot change them.
struct Watch {
    /// Its `clock_source` is not `internal`: its reference is read at its turn (UR-27).
    monitored: bool,
    /// `CLOCK_LOST` was emitted for it, once.
    clock_lost: bool,
    /// When its time reads began failing without a lost-device error (Review S, S-B1); in the host clock's time (plan 30 §4.3).
    failing_since: Option<Wall>,
}

/// When each device's turn of the control poll falls (UR-14): one device per turn, in rotation, a turn due once `CHECK / count` (rounded down to a nanosecond) has passed since the previous
/// one; a loop that wakes late gets one turn, never the turns it missed. Pure: the instants are the caller's.
pub(crate) struct Poller {
    period: Wall,
    last: Wall,
    next: usize,
    count: usize,
}

impl Poller {
    /// The first turn is due one period after `start`.
    pub(crate) fn new(start: Wall, count: usize) -> Poller {
        Poller { period: CHECK / count.max(1) as u32, last: start, next: 0, count: count.max(1) }
    }

    /// The device whose turn it is at `now`, if a period has passed since the last turn.
    pub(crate) fn due(&mut self, now: Wall) -> Option<usize> {
        if now.saturating_sub(self.last) < self.period {
            return None;
        }
        self.last = now;
        let device = self.next;
        self.next = (self.next + 1) % self.count;
        Some(device)
    }
}

/// How long the device reads may fail, whatever the error, before the device is lost: a
/// dead link's control requests time out in UHD as `op_timeout`, which its C API returns as
/// `UHD_ERROR_EXCEPT`, not counted lost (UR-29; Review S, S-B1).
const FAILING_FOR: Wall = Wall::from_secs(1);

/// The streams at the Run's start (UR-15): each receive stream's first segment at T0, when
/// it has a channel and a link, and each transmit stream's clock registered at `arm`.
pub(crate) struct Start {
    pub t0: i64,
    /// Per receive stream `k`: its channel set and root ticks per sample, when it starts.
    pub rx: Vec<Option<(Channels, i64)>>,
    /// Per transmit stream `k`: its clock and channel set, when it has channels.
    pub tx: Vec<Option<(Clock, Channels)>>,
}

#[cfg(test)]
impl Control {
    /// The input decodes uhd-control has made (RM-41: the input share).
    pub(crate) fn decodes(&self) -> u64 {
        self.share.decodes
    }

    /// Whether the streams lock was free at each decode and each lookup of the input share.
    pub(crate) fn share_lock_free(&self) -> &[bool] {
        &self.share.lock_free
    }

    /// An independent `Weak` to the decoded copy of input `hash` on transmit stream `k`, when the share has one.
    pub(crate) fn copy_of(&self, hash: &ezsdr_kernel::hash::ContentHash, k: usize) -> Option<std::sync::Weak<Vec<Vec<Iq>>>> {
        self.share.copies.get(&(hash.clone(), k)).cloned()
    }

    /// The sweeps of dead entries the input share has made.
    pub(crate) fn share_sweeps(&self) -> u64 {
        self.share.sweeps
    }

    /// The entries the input share holds, dead ones included.
    pub(crate) fn share_entries(&self) -> usize {
        self.share.copies.len()
    }

    /// The decoded copies of stream `k`'s inputs that some booking still holds.
    pub(crate) fn live_decoded(&self, k: usize) -> usize {
        self.share.copies.iter().filter(|((_, stream), copy)| *stream == k && copy.strong_count() > 0).count()
    }
}

impl Control {
    /// uhd-control, with the streams' timelines shared from the Run's start.
    pub fn new(core: Arc<Core>, actions: Arc<dyn ActionReceiver>, config: BTreeMap<Key, Value>, monitored: Vec<bool>, start: Start) -> Control {
        let host = core.device.host();
        // RM-25, VH-4: this Module's terms — each direction's start lead, and, for a receive
        // segment after a cut, the receive call in progress there and the delivery
        // allowance (UR-25). The call term is each receive stream's own packet size.
        let allowance = core.ticks(DELIVERY_ALLOWANCE_NS);
        let line = |key: StreamKey, origin: i64, channels: Channels, n: i64, call: i64| {
            let stream = timeline::Stream {
                direction: key.0,
                origin,
                config: Config { channels, ratio: Rational::new(n.max(1) as u64, 1).expect("a positive ratio") },
                lead: match key.0 {
                    Direction::Rx => core.ticks(ezsdr_radio::timeline::start_lead_ns(&core.description.timing)),
                    Direction::Tx => 0,
                },
                call,
                allowance,
            };
            // RM-25, RM-40: a receive Replay's stream is off until its first `start_rx`, and its call is one packet of the Replay's path: with the allowance `w_r`, for which a port that recorded nothing is swept too.
            if key.0 == Direction::Rx && core.description.rx_replay.is_some() {
                Line::off(timeline::Stream { call: ezsdr_radio::x3xx::RX_REPLAY_PACKET_SAMPLES as i64, ..stream })
            } else {
                Line::new(stream)
            }
        };
        let n = |dir: Dir, k: usize| {
            let rate = core.description.stream_rate(&config, dir, k);
            decimation(core.mcr, rate).map_or(1, |n| n as i64)
        };
        let rx_count = core.description.stream_count(Dir::Rx);
        let tx_count = core.description.stream_count(Dir::Tx);
        let mut rx = Vec::new();
        for k in 0..rx_count {
            if !core.linked(k) {
                rx.push(None);
                continue;
            }
            let call = core.block_len.max(core.device.rx_packet_samples(k)) as i64;
            let (channels, n) = start.rx.get(k).copied().flatten().unwrap_or((Channels::first(0), n(Dir::Rx, k)));
            rx.push(Some(line(stream_key(Dir::Rx, k), start.t0, channels, n, call)));
        }
        let mut tx = Vec::new();
        for k in 0..tx_count {
            tx.push(match start.tx.get(k).copied().flatten() {
                Some((clock, channels)) => line(stream_key(Dir::Tx, k), clock.origin, channels, clock.n, core.block_len as i64),
                None => line(stream_key(Dir::Tx, k), 0, Channels::first(0), n(Dir::Tx, k), core.block_len as i64),
            });
        }
        {
            let mut streams = lock(&core.streams);
            for (k, line) in rx.iter().enumerate() {
                if let Some(line) = line.clone() {
                    streams.lines.insert(stream_key(Dir::Rx, k), line);
                }
            }
            for (k, line) in tx.iter().enumerate() {
                let clock = start.tx.get(k).copied().flatten().map(|(clock, _)| clock);
                let stream = streams.stream_mut(stream_key(Dir::Tx, k));
                stream.clock = clock;
                if let Some(clock) = clock {
                    stream.arm_record(core.mcr, clock, core.tx_booked_bytes);
                }
                streams.lines.insert(stream_key(Dir::Tx, k), line.clone());
            }
        }
        let watch = monitored.into_iter().map(|monitored| Watch { monitored, clock_lost: false, failing_since: None }).collect();
        let staging = Staging::new(config, &core.description);
        Control { resource: core.id.path().to_string(), core, actions, staging, watch, poller: None, host, share: InputShare::default() }
    }

    pub fn run(mut self) {
        self.begin_poll();
        loop {
            if lock(&self.core.streams).stop.is_some() {
                return;
            }
            // MA-14b: each Action is booked before the next `recv()`.
            while let Some(dispatched) = self.actions.recv() {
                self.book(dispatched);
            }
            self.poll();
            self.host.sleep(POLL);
        }
    }

    /// UR-29: refuses an update taken after the loss was published, so it leaves the Kernel's configuration (MA-14). Never under the streams' lock.
    fn refuse_lost(&self, id: ActionId) {
        self.core.command_rejected(Some(id), "update_parameter", LOST);
    }

    /// The poll begins now: its first turn is one period from this instant (UR-14).
    pub(super) fn begin_poll(&mut self) {
        self.poller = Some(Poller::new(self.host.now(), self.watch.len()));
    }

    /// The device whose turn of the poll it is, if any, checked (UR-14).
    pub(super) fn poll(&mut self) {
        if !self.core.is_lost() {
            if let Some(device) = self.poller.as_mut().and_then(|poller| poller.due(self.host.now())) {
                self.check_device(device);
            }
        }
    }

    /// Books one Action; a start or a `stop_rx` that asked and is still only received after its arm was refused (RM-44, RM-46).
    pub(super) fn book(&mut self, mut dispatched: Dispatched) {
        let id = dispatched.id;
        let (params, kind) = match &mut dispatched.action {
            Action::TxBurst { metadata, .. } => (Some(metadata), "tx_burst"),
            Action::Command { ns, verb, params, .. } if ezsdr_radio::is_start_rx(ns, verb) || ezsdr_radio::is_stop_rx(ns, verb) => (Some(params), "command"),
            _ => (None, ""),
        };
        let mut asks = false;
        if let Some(params) = params {
            asks = match take_report_start(params) {
                Ok(asks) => asks,
                Err(why) => return self.core.command_rejected(Some(id), kind, &why),
            };
        }
        if asks {
            lock(&self.core.streams).asked.ask(id);
        }
        self.carry_out(dispatched);
        if asks {
            let outcome = lock(&self.core.streams).asked.end_received(id);
            self.core.tell(None, id, outcome, None);
        }
    }

    /// `node` is what the Kernel resolved the target to (KC-23), which is what a
    /// Provider matches on.
    fn carry_out(&mut self, dispatched: Dispatched) {
        let id = dispatched.id;
        let node = dispatched.node.as_ref();
        let addressed = self.addressed(node);
        let untimed = dispatched.untimed;
        let carried = dispatched.waveform;
        match dispatched.action {
            Action::TxBurst { waveform, repeat, at, requested_at, late_policy, metadata, .. } => {
                self.book_burst(id, addressed, waveform, carried, repeat, at, requested_at, late_policy, &metadata, untimed);
            }
            // RM-21, UR-26: a receive channel's frequency, gain or antenna is staged for the next `start_rx`
            // of its stream when the stream is not streaming, with no device call, and refused with the
            // cause otherwise. The Kernel refuses a classless key first; its refusal here is the Provider's
            // own guard for a harness that calls it directly.
            Action::UpdateParameter { key, value, at, .. } => {
                // RM-21: a channel's setting is addressed to the instance.
                if matches!(addressed, Addressed::Other) {
                    return self.core.command_rejected(Some(id), "update_parameter", "UR-26: the target is not this device");
                }
                if let Some(why) = ezsdr_radio::stream_setting_refusal(&self.resource, &addressed).filter(|_| at.is_none()) {
                    return self.core.command_rejected(Some(id), "update_parameter", &format!("UR-26: {why}"));
                }
                let streams = lock(&self.core.streams);
                // UR-29: looked again under the lock, as a `Stop` does: a loss published since the loop's check must not stage a value on a dead device.
                if streams.lost_at.is_some() {
                    drop(streams);
                    return self.refuse_lost(id);
                }
                let receipt = self.core.now();
                let staged = self.staging.set(
                    &key,
                    value,
                    at.is_some(),
                    receipt,
                    |k| streams.line(stream_key(Dir::Rx, k as usize)).is_some_and(Line::streaming),
                    |k| streams.tx.get(k as usize).and_then(|stream| stream.book.record.until()),
                );
                drop(streams);
                if let Err(refusal) = staged {
                    self.core.command_rejected(Some(id), "update_parameter", &format!("UR-26: {}", refusal.reason()));
                }
            }
            // RM-16, UR-26: a `Stop` cancels no update; on receive it cuts at its booking, on
            // transmit it ends the bursts, not the clock. `<id>` stops every stream; a
            // stream node stops that stream alone (RM-12, D14); under the layout the old
            // `<id>/rx` and `<id>/tx` are no targets.
            Action::Stop { target: Some(_) } => {
                let (rx, tx): (Vec<usize>, Vec<usize>) = match addressed {
                    Addressed::Instance => ((0..self.core.description.stream_count(Dir::Rx)).collect(), (0..self.core.description.stream_count(Dir::Tx)).collect()),
                    Addressed::Stream { direction, k } => {
                        let dir = Dir::from(direction);
                        ((dir == Dir::Rx).then_some(k).into_iter().collect(), (dir == Dir::Tx).then_some(k).into_iter().collect())
                    }
                    Addressed::Other => {
                        return self.core.command_rejected(Some(id), "stop", "UR-26: the Stop target is not this device or its streams");
                    }
                };
                for k in tx {
                    let stream = stream_key(Dir::Tx, k);
                    let mut streams = lock(&self.core.streams);
                    // UR-26: a Stop received after the loss was published (read under this lock) is dropped as `run` drops an action after a loss it sees first: nothing of it is applied or recorded, and what it would
                    // cut is the shutdown's, reported by `Provider::stop`.
                    if streams.lost_at.is_some() {
                        continue;
                    }
                    let now = self.core.now();
                    // RM-16: a Stop with no bound that fits the stream's clock is refused with its id, nothing changed; the other streams go on.
                    let window = self.core.tx_in_flight();
                    let replay = self.core.description.replay;
                    // RM-16, RM-40: a Replay Stop's reach is `max(s, at) + W` at the stream's rate (`at` the start of the issued repeat), with no host close margin.
                    let lead = replay.map_or(0, |terms| self.core.ticks(terms.tx_issue_lead_ns));
                    let clock = streams.stream_mut(stream).clock;
                    let fits = |clock: Clock| match replay {
                        Some(terms) => super::replay::reach(&self.core, &terms, clock, now, streams.replay.issued_at(k, now, lead, super::replay::instant_of(clock))).is_some(),
                        None => ezsdr_radio::staging::stop_fits(now, window, |t| clock.try_at_or_after(t), |k| clock.try_instant(k)),
                    };
                    if clock.is_some_and(|clock| !fits(clock)) {
                        drop(streams);
                        self.core.command_rejected(Some(id), "stop", "UR-26: the Stop's bound overflows the transmit clock");
                        continue;
                    }
                    // A transmit line takes only its end (#145): a Stop changes nothing a line plans, so it is not booked there and spends no arrival order.
                    let bound = match replay {
                        Some(terms) => self.stop_replay(&mut streams, &terms, k, now),
                        None => streams.stream_mut(stream).stop_at(now, self.core.tx_in_flight(), false),
                    };
                    if let Some(bound) = bound {
                        self.core.timing(json!({ "what": "tx_stop_applied", "stream": k, "at": now, "bound": bound }));
                    }
                    // The Stop reaches uhd-tx in receipt order with the bookings (UR-26).
                    // The Stop term in force at this receipt travels with it (`stream.replay_stop` is overwritten by a later Stop): the owner settles this halt against it, never a later receipt's.
                    let receipt_bound = replay.and(streams.stream(stream).replay_stop).map(|stop| stop.bound);
                    // The bookings the owner has not read are cancelled by this Stop whatever happens: their payloads go now, and are dropped after the lock (`release_streams`).
                    let released = streams.stream_mut(stream).book.list.halt_bounded(ezsdr_radio::CancelReason::Stop, receipt_bound, Held::release);
                    streams.released.extend(released);
                    self.core.release_streams(streams);
                }
                if !rx.is_empty() {
                    let mut streams = lock(&self.core.streams);
                    let now = self.core.now();
                    // UR-26: each stream's receipt is ordered against the loss in its own section: a receive Stop received after the loss is dropped as the transmit one is.
                    if streams.lost_at.is_none() {
                        // RM-40: before the Stop is booked, so that what it removes leaves the queue behind it where it stands.
                        super::replay::rx::release(&self.core, &mut streams, now);
                        for k in rx {
                            let stream = stream_key(Dir::Rx, k);
                            let seq = streams.next_seq();
                            streams.book(&self.core, stream, Item { e: now, seq, ready: now, delivered: None, refused: false, kind: Kind::Stop }, Some(id));
                        }
                    }
                    self.core.release_streams(streams);
                }
            }
            Action::Stop { target: None } | Action::Abort { .. } => {}
            Action::SetTimer { .. } => self.core.command_rejected(Some(id), "set_timer", "UR-26: not supported by this Provider"),
            // RM-12, RM-21: `start_rx` turns the receive stream on at its `at`, or at its booking
            // if that is later; it is never refused as late, and a late segment is told when it begins (RM-25). A stream the layout holds no channel for is
            // accepted and carries out nothing, as MockRadio's does (D14).
            // Another target, with or without params, is an unserved command (below).
            Action::Command { ns, verb, params, at, .. } if ezsdr_radio::is_start_rx(&ns, &verb) && matches!(addressed, Addressed::Stream { direction: Direction::Rx, .. }) => {
                let Addressed::Stream { k, .. } = addressed else { unreachable!("the guard names a receive stream") };
                // RM-12: the params are parsed before the instant is converted, so a bad `at` with a bad `samples` names RM-12.
                let record = self.core.description.rx_replay.map(|terms| ezsdr_radio::RecordLimits { max_samples: terms.record_max_samples, align_samples: terms.record_align_samples });
                let bound = match ezsdr_radio::start_rx_samples(&params, record) {
                    Ok(bound) => bound,
                    Err(reason) => return self.core.command_rejected(Some(id), "command", &format!("UR-26: {reason}")),
                };
                let requested = match self.ceil_root(at) {
                    Ok(requested) => requested,
                    Err(error) => return self.core.command_rejected(Some(id), "command", &format!("UR-26: start_rx's instant cannot be converted: {error}")),
                };
                // One critical section takes the instant and the arrival order and books the
                // start, so that nothing pruned meanwhile takes effect after them (#63).
                let mut streams = lock(&self.core.streams);
                if streams.lost_at.is_some() {
                    drop(streams);
                    return self.core.command_rejected(Some(id), "command", LOST);
                }
                let stream = stream_key(Dir::Rx, k);
                // RM-21: a stream that is streaming (a booked start not yet begun counts) takes no start; the line is unchanged.
                let snapshot = match self.staging.start(k as u32, streams.line(stream).is_some_and(Line::streaming)) {
                    Ok(snapshot) => snapshot,
                    Err(refusal) => {
                        drop(streams);
                        return self.core.command_rejected(Some(id), "command", &format!("UR-26: {}", refusal.reason()));
                    }
                };
                let (seq, now) = (streams.next_seq(), self.core.now());
                // RM-25: an untimed start takes effect at its receipt, not at the instant the Kernel gave it (RS-19).
                let asked = requested.filter(|_| !untimed);
                let e = timeline::command_instant(streams.line(stream), asked, now);
                // The configuration is kept only for a start the line booked (#145): none for an unlinked stream or an instant that overflows.
                // RM-40: a receive Replay's next segment is ready after the readout and the sweep of the one before it.
                let ready = super::replay::rx::ready(&self.core, &streams, stream, now);
                let booked = streams.book(&self.core, stream, Item { e, seq, ready, delivered: None, refused: false, kind: Kind::Start { bound } }, Some(id));
                if booked {
                    streams.stream_mut(stream).configs.insert(seq, Arc::new(ColdConfig { asked, ..ColdConfig::of(snapshot, id) }));
                }
                // RM-44: a finite segment, and a stream that reads nothing (no line, or no channel), are only planned; a start the line refused stays received.
                let mut planned = None;
                if streams.asked.asked(id) {
                    let line = streams.line(stream);
                    let read = line.is_some_and(|line| !line.stream.config.channels.is_empty());
                    if !read || (booked && bound.is_some()) {
                        let origin = line.filter(|_| read).and_then(|line| line.plan.iter().find(|segment| segment.by == Some(seq))).map(|segment| segment.origin);
                        planned = Some((streams.asked.plan(id), origin));
                    } else if booked {
                        streams.asked.book(id);
                        streams.stream_mut(stream).asking.insert(seq, id);
                    }
                }
                self.core.release_streams(streams);
                if let Some((outcome, at)) = planned {
                    self.core.tell(None, id, outcome, at);
                }
            }
            // RM-46: `stop_rx` ends the segment of one `start_rx` at its receipt, and no other.
            Action::Command { ns, verb, params, at, .. } if ezsdr_radio::is_stop_rx(&ns, &verb) && matches!(addressed, Addressed::Stream { direction: Direction::Rx, .. }) => {
                let Addressed::Stream { k, .. } = addressed else { unreachable!("the guard names a receive stream") };
                let start = match ezsdr_radio::stop_rx_start(&params, at.is_some() && !untimed) {
                    Ok(start) => start,
                    Err(why) => return self.core.command_rejected(Some(id), "command", &format!("UR-26: {why}")),
                };
                let mut streams = lock(&self.core.streams);
                if streams.lost_at.is_some() {
                    drop(streams);
                    return self.core.command_rejected(Some(id), "command", LOST);
                }
                let now = self.core.now();
                super::replay::rx::release(&self.core, &mut streams, now);
                let stop = Item { e: now, seq: streams.next_seq(), ready: now, delivered: None, refused: false, kind: Kind::Stop };
                let ended = streams.stop_start(&self.core, stream_key(Dir::Rx, k), start, stop);
                let outcome = if matches!(ended, Ok((true, _))) { streams.asked.plan(id) } else { None };
                self.core.release_streams(streams);
                match ended {
                    Ok((true, at)) => self.core.tell(None, id, outcome, at),
                    Ok((false, _)) => self.core.command_rejected(Some(id), "command", &format!("UR-26: {}", ezsdr_radio::RAN_TO_ITS_END)),
                    Err(error) => self.core.command_rejected(Some(id), "command", &format!("UR-26: RM-25: {error}")),
                }
            }
            Action::Command { .. } => self.core.command_rejected(Some(id), "command", "UR-26: not supported by this Provider"),
            Action::Emit { .. } => self.core.command_rejected(Some(id), "emit", "UR-26: not supported by this Provider"),
        }
    }

    /// What an Action's resolved node names (KC-23, RM-12, RM-29): the instance, one of its
    /// streams, or something else. The judgement is the shared `ezsdr_radio::addressed`.
    fn addressed(&self, node: Option<&ResourceId>) -> Addressed {
        self.core.description.addressed(&self.core, node)
    }

    /// RM-16, RM-21, RM-40: a Stop of Replay stream `k` at `now`, booked: the bookings not yet issued are cancelled and free their share of the link, a Stop that radiates (a booking was issued)
    /// bounds the stream until `max(s, at) + W` and cuts there, one that cancelled only unissued bookings keeps an earlier Stop's bound. Writes the stream's record and Stop term; returns the busy bound.
    fn stop_replay(&self, streams: &mut super::core::Streams, terms: &ezsdr_radio::x3xx::ReplayTxTerms, k: usize, now: i64) -> Option<i64> {
        let clock = streams.stream(stream_key(Dir::Tx, k)).clock?;
        let lead = self.core.ticks(terms.tx_issue_lead_ns);
        let reach = super::replay::reach(&self.core, terms, clock, now, streams.replay.issued_at(k, now, lead, super::replay::instant_of(clock)))?;
        let radiates = streams.replay.stop(k, now, lead, super::replay::chunk_hold(&self.core, terms), super::replay::instant_of(clock));
        let stream = streams.stream_mut(stream_key(Dir::Tx, k));
        let decision = super::replay::stop_decision(stream.replay_stop, clock, radiates, now, reach);
        if let Some(stop) = decision.stop {
            stream.replay_stop = Some(stop);
        }
        stream.book.stop_played((decision.bound, decision.region), i64::MAX);
        Some(decision.bound)
    }

    fn ceil_root(&self, at: Option<AbsoluteDeadline>) -> Result<Option<i64>, TimeError> {
        let Some(t) = at.map(|deadline| deadline.time_point) else {
            return Ok(None);
        };
        let root = self.core.root;
        if let Ok(ticks) = t.ticks_in(root) {
            return Ok(Some(ticks));
        }
        let ticks = match self.core.clocks.convert(t, root)? {
            ezsdr_kernel::time::Converted::Exact { point } => point.ticks_in(root)?,
            ezsdr_kernel::time::Converted::Inexact { floor, .. } => floor.ticks_in(root)?.checked_add(1).ok_or(TimeError::Overflow)?,
        };
        Ok(Some(ticks))
    }

    // ------------------------------------------------------------ UR-21

    #[allow(clippy::too_many_arguments)]
    fn book_burst(
        &mut self,
        id: ActionId,
        addressed: Addressed,
        waveform: ezsdr_kernel::event::WaveformRef,
        carried: Option<ezsdr_kernel::module_api::GeneratedWaveform>,
        repeat: bool,
        at: AbsoluteDeadline,
        requested_at: Option<AbsoluteDeadline>,
        late_policy: ezsdr_kernel::stream::LatePolicy,
        metadata: &BTreeMap<Key, Value>,
        untimed: bool,
    ) {
        let reject = |reason: &str| self.core.command_rejected(Some(id), "tx_burst", reason);
        // RM-37: a repeat with the switch mark replaces the repeat playing on its stream; the mark on anything else is refused.
        let switch = ezsdr_radio::staging::is_switch(repeat, late_policy, metadata);
        // RM-14: the on-time mark, on a timed burst only.
        let on_time = !untimed && ezsdr_radio::staging::is_on_time(repeat, late_policy, metadata);
        // RM-12, RM-29: the target must be a transmit stream's node.
        let k = match addressed {
            Addressed::Stream { direction: Direction::Tx, k } => k,
            _ => return reject("UR-21: the target is not this device's transmit stream"),
        };
        // KC-21a: the transmit clock registered at `arm`, while its segment has not ended.
        let current = {
            let streams = lock(&self.core.streams);
            if streams.lost_at.is_some() {
                drop(streams);
                return reject(LOST);
            }
            let stream = stream_key(Dir::Tx, k);
            let last = streams.line(stream).and_then(|line| line.plan.last()).filter(|segment| segment.cut.is_none());
            streams.stream(stream).clock.zip(last.map(|segment| (segment.config.channels.count() as usize, segment.config.channels.iter().next().unwrap_or(0) as usize)))
        };
        if current.is_none() {
            return reject("UR-21: no transmit channel is configured");
        }
        let Some((clock, (channels, first_channel))) = current else {
            return reject("UR-21: no transmit channel is configured");
        };
        // RM-40: a Replay radio's transmit streams are Replay; its terms and the device of this stream's first channel (the link its upload shares).
        let replay = self.core.description.replay;
        // The device whose link this stream's upload shares: the one of its first channel's front end (the ledger entry keeps it).
        let device = self.core.tx_place(first_channel).0;
        if at.time_point.domain() != clock.domain {
            return reject("UR-21: the start is not on the current transmit SampleClock");
        }
        if let Some(reason) = ezsdr_radio::staging::input_statement_refusal(&waveform, k, channels as u64) {
            return reject(&reason);
        }
        let unit = 8 * channels as u64;
        if waveform.size_bytes() == 0 || waveform.size_bytes() % unit != 0 {
            return reject("UR-21: the waveform size is not a positive multiple of 8 · channels");
        }
        // The order MockRadio's MR-16/MR-32 refuse in, metadata, repeat length (each Provider its own limits), then the bytes (RM-13).
        if !(metadata.is_empty() || switch || on_time) {
            return reject("UR-21: TxBurst.metadata must be empty or one mark (RM-13)");
        }
        // RM-13, MR-16: a Replay radio plays a repeated waveform only, and does not switch one (RM-37).
        if replay.is_some() && (switch || !repeat) {
            return reject(if switch {
                "UR-21: a Replay radio does not switch a repeat; stop it and book the next one (RM-13)"
            } else {
                "UR-21: a Replay radio transmits a repeat only; book `repeat` and end it with a Stop (RM-13)"
            });
        }
        let len = (waveform.size_bytes() / unit) as usize;
        if repeat {
            let (max, align) = (self.core.description.repeat_max_samples, self.core.description.repeat_align_samples);
            if len as u64 > max {
                return reject(&ezsdr_radio::replay::refusal_over_limit("UR-21", len as u64, max));
            }
            if len as u64 % align.max(1) != 0 {
                return reject(&ezsdr_radio::replay::refusal_not_aligned("UR-21", len as u64, align));
            }
        }
        // RM-41: the class and weight of the booking, decided once for the record and for the held booking.
        let generated = ezsdr_radio::staging::generated_weight(&waveform, channels as u64);
        let bytes = waveform.bytes(carried.as_ref(), &*self.core.inputs);
        if let Some(reason) = ezsdr_radio::staging::waveform_bytes_refusal(bytes.as_deref(), waveform.size_bytes()) {
            return reject(reason);
        }
        let bytes = bytes.expect("present: waveform_bytes_refusal passed");
        let samples = self.share.get(&self.core, &waveform, &bytes, k, channels);
        let (generation, values) = self.staging.tx_snapshot(k as u32);
        let settings = Arc::new(ColdConfig::of_tx(values, id, generation));
        self.core.probe("tx_book_cut_checked", None);
        // One critical section from the instant read to the booking on the list: what a later Stop or `Provider::stop` finds is exactly what was accepted before it (UR-21, UR-26).
        let time_error = |outcome: TimeErrorOutcome, late_by: Duration, starts_at: Option<i64>| {
            let payload = serde_json::to_value(TimeErrorPayload {
                cause: TimeErrorCause::Late,
                outcome,
                late_by_ns: late_by.ticks_in(ClockDomainId::HOST_MONOTONIC).ok(),
                target: at.time_point,
                resumes_at: None,
                starts_at: starts_at.map(|k| TimePoint::new(clock.domain, k)),
            })
            .expect("a payload");
            // The burst's own stream (RM-29).
            self.core.emit_at(&self.core.stream_node(Dir::Tx, k), kinds::TIME_ERROR, Severity::Error, payload, self.core.event_time(Some(clock.domain), self.core.now()));
        };
        // An early refusal or drop is decided inside the section and emitted after the guard is released (an emit may block on the collector).
        let mut send_asap = None;
        let mut placed = None;
        let early: Result<Option<Cow<'static, str>>, Early> = 'section: {
            let mut streams = lock(&self.core.streams);
            if streams.lost_at.is_some() {
                break 'section Err(Early::Reject(LOST.into()));
            }
            // UR-26: a burst booked behind `Provider::stop`'s halt could still be sent before the owner's `Shutdown`: past the clock's origin the stop cuts no segment.
            if streams.stop.is_some() {
                break 'section Err(Early::Reject("UR-26: the Run is being stopped".into()));
            }
            // The cut was checked above in another section: a `Provider::stop` cut may have come in between, and a booking after a cut is refused.
            if streams.line(stream_key(Dir::Tx, k)).and_then(|line| line.plan.last()).is_none_or(|segment| segment.cut.is_some()) {
                break 'section Err(Early::Reject("UR-21: no transmit channel is configured".into()));
            }
            // RM-14 on the device lead, RM-15's origin bound (VE-2; N-P0-1).
            let lead = self.core.device_lead();
            let receipt = self.core.now();
            // The host path's decision instant, raised to the clock's origin less the lead (VE-2). A Replay booking is decided at its receipt instead (owner, 2026-12-09).
            let host_decided = || timeline::decided_at(receipt, clock.origin, lead);
            // RM-40: a Replay repeat's earliest start: the stream's Stop term, the device link's declared schedule, its own upload and the lead (the shared composition).
            let floor = match replay {
                Some(terms) => {
                    let (stop, link) = (streams.stream(stream_key(Dir::Tx, k)).replay_stop, streams.replay.link_free_at(device));
                    match super::replay::floor(&self.core, &terms, clock, len as u64, channels as u64, receipt, stop, link) {
                        Ok(floor) => Some(floor),
                        Err(ezsdr_radio::replay::FloorRefusal::NoUpload) => break 'section Err(Early::Reject(super::replay::tx::text::NO_UPLOAD.into())),
                        Err(ezsdr_radio::replay::FloorRefusal::DoesNotFit) => break 'section Err(Early::Reject("UR-21: the repeat's earliest start does not fit the transmit clock".into())),
                        Err(ezsdr_radio::replay::FloorRefusal::Ticks(never)) => match never {},
                    }
                }
                None => None,
            };
            let order = floor.map(|_| streams.replay.reserve());
            // RM-37: a switch's boundary is not judged late at receipt: it is the first of its grid the device can still take (UR-38).
            // RM-15: an untimed burst's late policy is not consulted; it is placed (below).
            let decided = if switch || untimed {
                Ok(LateOutcome::OnTime {})
            } else if let Some(floor) = floor {
                // RM-40: the target is judged against the unrounded floor, so a late burst reports the shortfall the device would feel.
                let target = at.time_point.ticks_in(clock.domain);
                match target {
                    Ok(target) => {
                        ezsdr_radio::replay::late_outcome(late_policy, target, floor.floor, clock.try_instant(target).unwrap_or(i64::MIN), |behind| self.core.late_by_in(self.core.root, behind))
                    }
                    Err(error) => Err(error),
                }
            } else {
                // fits (#155): the decision tick is at least the origin less the lead and at most a device tick UR-40 bounds, so the sample index fits.
                late_policy.decide(&self.core.clocks, at.time_point, TimePoint::new(clock.domain, clock.at_or_after(host_decided())), Duration::new(ClockDomainId::HOST_MONOTONIC, DEVICE_LEAD_NS))
            };
            let mut outcome = match decided {
                Ok(outcome) => outcome,
                Err(error) => break 'section Err(Early::Reject(format!("UR-21: {error}"))),
            };
            let mut start = match at.time_point.ticks_in(clock.domain) {
                Ok(k) => k,
                Err(error) => break 'section Err(Early::Reject(format!("UR-21: {error}"))),
            };
            let mut requested = requested_at.map(|d| d.time_point);
            match outcome {
                LateOutcome::OnTime {} => {}
                LateOutcome::SendAsap { late_by } | LateOutcome::Drop { late_by } if on_time => {
                    break 'section Err(Early::Reject(ezsdr_radio::staging::on_time_refusal(late_by.ticks_in(ClockDomainId::HOST_MONOTONIC).unwrap_or(i64::MAX))));
                }
                LateOutcome::SendAsap { late_by } => {
                    requested = requested.or(Some(at.time_point));
                    send_asap = Some(late_by);
                }
                LateOutcome::Drop { late_by } => {
                    break 'section Err(Early::Dropped(TimeErrorOutcome::Drop, late_by, "UR-21: the late policy dropped the burst"));
                }
                LateOutcome::PlanViolation { late_by } => {
                    break 'section Err(Early::Dropped(TimeErrorOutcome::PlanViolation, late_by, "UR-21: the planned burst arrived late"));
                }
            }
            let join_by = |e: i64| self.core.join_by(clock, e);
            // fits (#155): the decision sample's tick is within one sample of a decision tick UR-40 keeps far below i64::MAX.
            let ordinary = floor.map_or_else(|| ordinary_k(host_decided(), lead, |t| clock.at_or_after(t), |k| clock.instant(k)), |floor| floor.floor.k);
            let window = self.core.ticks(self.core.description.timing.tx_in_flight_ns);
            // fits (#155): UR-40 bounds the device tick; adding a timing window (under 2^61 ticks) neither saturates nor leaves 2^63 of the origin.
            let horizon = handover_horizon(receipt, window, |t| clock.at_or_after(t));
            let asks = streams.asked.asked(id);
            let refusal = {
                let stream = streams.stream_mut(stream_key(Dir::Tx, k));
                let playing = stream.book.playing;
                let at_k = start;
                // fits (#155): UR-40 keeps device ticks and the clock's origin within 2^63 of each other, so the sample index fits.
                stream.book.record.prune(clock.at_or_after(receipt));
                let rec_len = (!repeat).then_some(len as i64);
                let mut unplaced = false;
                if untimed && !switch {
                    // RM-15: no free sample lies before the start-up ends.
                    let ordinary = clock.try_at_or_after(self.core.start_up.load(Ordering::Acquire)).map_or(ordinary, |up| ordinary.max(up));
                    match stream.book.record.place_untimed(start, ordinary, rec_len, receipt, join_by, horizon) {
                        Some(free) => start = free,
                        None => unplaced = true,
                    }
                } else if send_asap.is_some() {
                    match stream.book.record.place(ordinary, rec_len, receipt, join_by, horizon) {
                        Some(free) => start = free,
                        None => unplaced = true,
                    }
                } else if late_policy == ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag && !switch && matches!(outcome, LateOutcome::OnTime {}) {
                    // RM-16 (F36): a timed SendAsap burst that meets only the Stop region moves past it, with TIME_ERROR{send_asap}.
                    match stream.book.record.region_move(start, rec_len, receipt, join_by, horizon) {
                        Ok(moved) if moved != start => {
                            let late_by = match self.core.late_by(clock, moved - start) {
                                Ok(late_by) => late_by,
                                Err(error) => break 'section Err(Early::Reject(format!("UR-21: {error}"))),
                            };
                            if on_time {
                                break 'section Err(Early::Reject(ezsdr_radio::staging::on_time_refusal(late_by.ticks_in(ClockDomainId::HOST_MONOTONIC).unwrap_or(i64::MAX))));
                            }
                            start = moved;
                            outcome = LateOutcome::SendAsap { late_by };
                            send_asap = Some(late_by);
                            requested = requested.or(Some(at.time_point));
                        }
                        Ok(_) => {}
                        Err(_) => unplaced = true,
                    }
                }
                // fits (#155): UR-40 bounds the device tick; adding a timing window (under 2^61 ticks) neither saturates nor leaves 2^63 of the origin.
                let switch_bound = clock.at_or_after(receipt.saturating_add(window).saturating_add(lead));
                // A switch's boundary previewed for the overflow and start-up checks, which refuse before the book changes; the booking takes
                // the one `receive_switch` returns.
                if switch {
                    start = stream.book.switch_boundary(start, switch_bound).unwrap_or(start);
                }
                // The instants are computed before anything is booked: one that does not fit is a refusal, not a booked chain.
                let end = (!repeat).then(|| clock.try_instant(start.saturating_add(len as i64)));
                let overflow = "UR-21: the burst time overflows the transmit clock";
                let refusal = if clock.try_instant(start).is_none() || end.is_some_and(|end| end.is_none()) {
                    Some(overflow.into())
                } else if clock.instant(start) < self.core.start_up.load(Ordering::Acquire) {
                    Some("UR-21: the burst begins before the device's start-up".into())
                } else if switch {
                    // fits (#155): UR-40 keeps device ticks and the clock's origin within 2^63 of each other, so the sample index fits.
                    match stream.book.receive_switch(id, len as i64, at_k, switch_bound, untimed, clock.at_or_after(receipt)) {
                        Ok(accepted) => {
                            debug_assert_eq!(start, accepted.boundary, "the previewed switch boundary is the book's");
                            start = accepted.boundary;
                            requested = requested.or(accepted.requested_target.map(|_| at.time_point));
                            None
                        }
                        Err(SwitchRefusal::NotStarted) => Some("UR-38: the repeat the switch replaces has not started on the device".into()),
                        Err(SwitchRefusal::NoPlayingRepeat | SwitchRefusal::PendingSwitch) => Some("UR-21: a repeat switch needs a playing repeat and no pending switch".into()),
                        Err(SwitchRefusal::TimeOverflow) => Some(overflow.into()),
                    }
                } else if unplaced {
                    Some("UR-21: the burst overlaps an accepted booking".into())
                } else {
                    stream
                        .book
                        .record
                        // fits (#155): UR-40 keeps device ticks and the clock's origin within 2^63 of each other, so the sample index fits.
                        .accept(start, (!repeat).then_some(len as i64), receipt, join_by, horizon, ezsdr_radio::staging::Receipt { generated, now_k: clock.at_or_after(receipt) })
                        .err()
                        .map(|overlap| match overlap {
                            Overlap::Booking => "UR-21: the burst overlaps an accepted booking".into(),
                            Overlap::Handed => "UR-21: the burst starts before a booking that may already be handed".into(),
                            booked @ Overlap::Booked { .. } => booked.booked_reason().expect("RM-41's text").into(),
                        })
                };
                if refusal.is_none() {
                    // The row exists before uhd-tx can read the switch.
                    if let (true, Some(from)) = (switch, playing) {
                        let row = ezsdr_radio::staging::SwitchRecord {
                            action_id: id,
                            predecessor: from.id,
                            selected_at: self.core.at(receipt),
                            old_period: from.period,
                            new_period: len as i64,
                            boundary: start,
                            outcome: "pending",
                        };
                        lock(&self.core.rec).push_switch(id, serde_json::to_value(row).expect("a switch row"));
                    }
                    let open = BurstOpen {
                        waveform_len: u32::try_from(len).ok(),
                        waveform_hash: waveform.hash().map(ezsdr_kernel::hash::ContentHash::digest),
                        late: (!matches!(outcome, LateOutcome::OnTime {})).then_some(outcome),
                        requested_target: requested,
                    };
                    let held = Held {
                        k: start,
                        domain: clock.domain,
                        samples: Some(samples),
                        waveform_len: len,
                        repeat,
                        switch,
                        untimed,
                        on_time,
                        open,
                        policy: late_policy,
                        target: at.time_point,
                        settings,
                        moved_from: None,
                        order,
                        generated,
                        asked: asks.then(|| StartMark::new(id, stream)),
                    };
                    stream.book.play(repeat, id, start, len as i64);
                    stream.book.book(held, end.flatten());
                }
                refusal
            };
            // RM-44: booked in the section that puts it on the list, so that uhd-tx finds it booked.
            if refusal.is_none() {
                placed = Some(start);
                streams.asked.book(id);
            }
            if let (None, Some(floor), Some(order)) = (refusal.as_ref(), floor, order) {
                streams.replay.admit(order, device, k, start, &floor, receipt);
                // The order joins the device's link queue in the same section as the ledger.
                streams.replay.register(device, order);
            }
            drop(streams);
            Ok(refusal)
        };
        let refusal = match early {
            Ok(refusal) => refusal,
            Err(Early::Reject(reason)) => return reject(&reason),
            Err(Early::Dropped(outcome, late_by, reason)) => {
                time_error(outcome, late_by, None);
                return self.core.reject_note(json!({ "kind": "tx_burst", "reason": reason }));
            }
        };
        if let Some(reason) = refusal {
            if let Some(late_by) = send_asap {
                time_error(TimeErrorOutcome::Refused, late_by, None);
            }
            return reject(&reason);
        }
        if let Some(late_by) = send_asap {
            time_error(TimeErrorOutcome::SendAsap, late_by, placed);
        }
    }

    // ------------------------------------------------------------ UR-27, UR-29

    /// One device's turn (UR-27, UR-29): its reference, then its time.
    fn check_device(&mut self, device: usize) {
        self.core.probe("poll_device_begins", None);
        if self.watch[device].monitored && !self.watch[device].clock_lost {
            match self.core.device.ref_locked_of(device) {
                Ok(Some(false)) => {
                    self.watch[device].clock_lost = true;
                    let payload = serde_json::to_value(ClockLostPayload { reference: ClockReference::Frequency }).expect("a payload");
                    // The row first, as `device_lost`'s: a Policy that ends the Run on the event cannot reach the Manifest before it.
                    self.core.timing(json!({ "what": "clock_lost", "device": device, "at": self.core.now() }));
                    self.core.probe("clock_lost_row_booked", None);
                    self.core.emit(&self.core.id, kinds::CLOCK_LOST, Severity::Fatal, payload);
                }
                Ok(_) => {}
                Err(error) if error.lost => {
                    self.core.publish_loss(&error);
                    return;
                }
                // Recorded only: a device whose time it can read is not gone (Review T, NB-T1).
                Err(error) => self.core.timing(json!({ "what": "ref_locked_failed", "device": device, "error": error.message })),
            }
        }
        // Time reads failing for 1 s from the start of the first that failed on this device: the device is
        // gone, however UHD classified the error (one read on a dead link waits out UHD's
        // timeouts); a read that succeeds starts this device's count again.
        self.core.probe("poll_between_reads", None);
        let begun = self.host.now();
        match self.core.device.time_now_of(device) {
            Ok(_) => self.watch[device].failing_since = None,
            Err(error) if error.lost => {
                self.core.publish_loss(&error);
            }
            Err(error) => {
                self.core.timing(json!({ "what": "time_read_failed", "device": device, "error": error.message }));
                let since = *self.watch[device].failing_since.get_or_insert(begun);
                if self.host.now().saturating_sub(since) >= FAILING_FOR {
                    self.core.device_lost(error.device, &format!("UR-29: the device time reads have failed for 1 s: {}", error.message));
                }
            }
        }
    }
}

/// An early exit of `book_burst`, decided under the `streams` guard and emitted after it is released.
enum Early {
    Reject(String),
    Dropped(TimeErrorOutcome, Duration, &'static str),
}

#[cfg(test)]
mod differential;

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::super::core::key;
    use super::*;
    use crate::provider::test_support::device_at;
    use ezsdr_kernel::spec::Scalar;
    use ezsdr_kernel::stream::{BackPressure, BlockRef, DataLink, DropCarry, PublishOutcome};
    use ezsdr_radio::staging::{Read, Refusal, Until};

    struct NoActions;
    impl ActionReceiver for NoActions {
        fn recv(&self) -> Option<ezsdr_kernel::module_api::Dispatched> {
            None
        }
    }

    /// A receive link that takes nothing, so that the receive side has a stream.
    struct NoLink;
    impl DataLink for NoLink {
        fn publish(&self, _block: BlockRef) -> PublishOutcome {
            PublishOutcome::Accepted
        }
        fn receive(&self) -> Option<(BlockRef, DropCarry)> {
            None
        }
        fn drops(&self) -> u64 {
            0
        }
        fn take_drop_carry(&self) -> DropCarry {
            DropCarry::default()
        }
        fn policy(&self) -> BackPressure {
            BackPressure::DropOldest
        }
    }

    fn rig() -> (Arc<Core>, Arc<crate::device::FakeDevice>, Arc<ezsdr_kernel::time::ManualTimeAuthority>) {
        let (core, device, time, _) = crate::provider::test_support::rig_with_links(vec![Arc::new(NoLink)]);
        (core, device, time)
    }

    /// uhd-control with one channel at 1 MS/s on each direction in `on` from 0.
    /// The booking uhd-control put on transmit stream 0's list, if the next receipt is one (UR-21).
    fn next_booking(core: &Core) -> Option<Held> {
        match lock(&core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.read() {
            Some(Read::Booking(held)) => Some(held),
            _ => None,
        }
    }

    /// Every booking left on transmit stream 0's list, Stops skipped, in receipt order.
    fn booked(core: &Core) -> Vec<Held> {
        let mut streams = lock(&core.streams);
        std::iter::from_fn(|| streams.stream_mut(stream_key(Dir::Tx, 0)).book.list.read()).filter_map(|read| if let Read::Booking(held) = read { Some(held) } else { None }).collect()
    }

    /// Whether the next receipt on transmit stream 0's list is a Stop (UR-26).
    fn stop_halted(core: &Core) -> bool {
        matches!(lock(&core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.read(), Some(Read::Halt { reason: ezsdr_radio::CancelReason::Stop, .. }))
    }

    fn control(core: &Arc<Core>, on: &[Dir]) -> Control {
        control_monitoring(core, on, vec![false])
    }

    /// `control`, with one monitored flag per device (UR-27): the poll visits as many devices as the list has.
    fn control_monitoring(core: &Arc<Core>, on: &[Dir], monitored: Vec<bool>) -> Control {
        control_with_tx_channels(core, on, monitored, 1)
    }

    /// `control_monitoring` with `tx_channels` channels on transmit stream 0.
    fn control_with_tx_channels(core: &Arc<Core>, on: &[Dir], monitored: Vec<bool>, tx_channels: u32) -> Control {
        let mut config = core.description.defaults();
        let mut start = Start { t0: 0, rx: vec![None; core.description.stream_count(Dir::Rx)], tx: vec![None; core.description.stream_count(Dir::Tx)] };
        config.insert(key("radio.rx.c0.stream"), Value::from(if on.contains(&Dir::Rx) { 0 } else { -1 }));
        config.insert(key("radio.tx.c0.stream"), Value::from(if on.contains(&Dir::Tx) { 0 } else { -1 }));
        for dir in on {
            match dir {
                Dir::Rx => {
                    start.rx[0] = Some((Channels::first(1), 200));
                }
                Dir::Tx => {
                    start.tx[0] = Some((core.register(Dir::Tx, 200, 0).unwrap(), Channels::first(tx_channels)));
                }
            }
        }
        Control::new(core.clone(), Arc::new(NoActions), config, monitored, start)
    }

    /// The plan of `dir`'s stream as its owner reads it.
    fn plan_of(core: &Core, dir: Dir) -> Vec<Planned> {
        lock(&core.streams).planned(booked_stream(dir))
    }

    /// Transmit stream 0's clock, registered at `arm` (RM-25).
    fn tx_clock(core: &Core) -> Clock {
        lock(&core.streams).stream(booked_stream(Dir::Tx)).clock.expect("the transmit clock is registered at arm")
    }

    /// The device's clock held still from its epoch, tick 0, asserted: every instant a test sets
    /// later is past it (`clock_guard`).
    fn hold(core: &Core, time: &ezsdr_kernel::time::ManualTimeAuthority, device: &crate::device::FakeDevice) -> crate::host::Driver {
        let guard = crate::provider::test_support::clock_guard(&crate::device::Device::host(device));
        device_at(core, time, device, 0);
        guard
    }

    /// The layout (RM-27): two receive front ends, one transmit.
    fn layout_description() -> ezsdr_radio::channels::Description {
        let selector = BTreeMap::from([
            (ezsdr_kernel::spec::Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("0:B:ubx:0")])),
            (ezsdr_kernel::spec::Ident::parse("tx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")])),
        ]);
        let layout = ezsdr_radio::channels::from_selector(&selector).unwrap();
        ezsdr_radio::channels::Description::new(&layout, 2_000)
    }

    #[test]
    fn ur_34_a_transmit_stop_books_the_wait_exit_and_queues_the_owner_stop() {
        let (core, _device, _time) = rig();
        let mut control = control(&core, &[Dir::Tx]);
        control.book(Dispatched::new(ActionId(1), Action::Stop { target: Some(super::super::test_support::target_of(&core.tx_id)) }, Some(core.tx_id.clone())));
        let stream = booked_stream(Dir::Tx);
        assert!(lock(&core.streams).line(stream).unwrap().items.iter().all(|item| item.kind != Kind::Stop), "a transmit line takes no Stop (#145)");
        assert!(stop_halted(&core));
    }

    #[test]
    fn ur_34_transmit_stops_book_nothing_on_the_line_and_spend_no_arrival_order() {
        // #145: a Stop changes nothing a transmit line plans, so 1 000 of them leave the line without an item and the arrival counter where it was, and each is still applied: a
        // `tx_stop_applied` row and a count in `stats.tx_stops_applied` for each, and the booking list holds a halt.
        let (core, mut control, _time, _events) = tx_rig();
        *lock(&core.rec) = crate::provider::core::Records::with_limit(1_000);
        for id in 1..=1_000u64 {
            control.book(Dispatched::new(ActionId(id), Action::Stop { target: Some(super::super::test_support::target_of(&core.tx_id)) }, Some(core.tx_id.clone())));
        }
        let streams = lock(&core.streams);
        assert!(streams.line(booked_stream(Dir::Tx)).unwrap().items.is_empty());
        assert_eq!(streams.seq, 0, "no arrival order was spent");
        drop(streams);
        let rec = lock(&core.rec);
        assert_eq!(rec.timing.iter().filter(|row| row["what"] == "tx_stop_applied").count(), 1_000);
        assert_eq!(rec.stats["tx_stops_applied"], 1_000);
        drop(rec);
        assert!(stop_halted(&core));
    }

    #[test]
    fn ur_29_an_update_taken_after_a_loss_is_refused() {
        // UR-29, MA-14: what the loop takes after a published loss is refused by name, so an update leaves the Kernel's configuration; no device call.
        let (core, device, _time, _events, _log, routes) = crate::provider::test_support::rig_with_links_tapped(vec![Arc::new(NoLink)]);
        let queue = Arc::new(Scripted { queue: std::sync::Mutex::new(std::collections::VecDeque::new()), empty_polls: std::sync::atomic::AtomicUsize::new(0) });
        let config = core.description.defaults();
        let start = Start { t0: 0, rx: vec![None; core.description.stream_count(Dir::Rx)], tx: vec![None; core.description.stream_count(Dir::Tx)] };
        let control = Control::new(core.clone(), queue.clone(), config, vec![false], start);
        core.device_lost(Some(0), "scripted");
        let calls = device.calls();
        routes.lock().unwrap().clear();
        {
            let update = Action::UpdateParameter {
                target: crate::provider::test_support::target_of(&core.id),
                key: key("radio.rx.c0.gain_db"),
                value: Value::num(3.0).unwrap(),
                class: ezsdr_kernel::module_api::UpdateClass::Cold,
                at: None,
            };
            let start_rx = Action::Command {
                target: crate::provider::test_support::target_of(&core.rx_id),
                ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
                verb: ezsdr_kernel::spec::Ident::parse("start_rx").unwrap(),
                params: BTreeMap::new(),
                at: None,
            };
            let mut waiting = queue.queue.lock().unwrap();
            waiting.push_back(Dispatched::new(ActionId(4), update, Some(core.id.clone())));
            waiting.push_back(Dispatched::new(ActionId(5), start_rx, Some(core.rx_id.clone())));
        }
        let handle = std::thread::spawn(move || control.run());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !(queue.queue.lock().unwrap().is_empty() && queue.empty_polls.load(std::sync::atomic::Ordering::SeqCst) > 0) {
            assert!(std::time::Instant::now() < deadline, "the loop took both");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        lock(&core.streams).stop = Some((core.now(), ezsdr_kernel::module_api::StopMode::Orderly));
        handle.join().unwrap();
        let refusal = |id| (format!("refusal:{}", ezsdr_radio::kinds::COMMAND_REJECTED), Some(ActionId(id)));
        assert_eq!(*routes.lock().unwrap(), [refusal(4), refusal(5)]);
        assert_eq!(device.calls(), calls, "no new device call");
    }

    #[test]
    fn ur_26_a_start_taken_after_a_loss_is_refused_by_name() {
        // UR-26, UR-29: a `start_rx` that arrives after a published loss is refused by name and leaves the line and the configurations as they were: no item, no configuration, no segment. The loop runs on its own thread; the receiver says when it has been asked again after the start,
        // that is, when the loop has dealt with it.
        let (core, _device, time, events) = crate::provider::test_support::rig_with(crate::device::FakeConfig::default(), vec![Arc::new(NoLink)]);
        let queue = Arc::new(Scripted { queue: std::sync::Mutex::new(std::collections::VecDeque::new()), empty_polls: std::sync::atomic::AtomicUsize::new(0) });
        let mut config = core.description.defaults();
        config.insert(key("radio.rx.c0.stream"), Value::from(0));
        config.insert(key("radio.tx.c0.stream"), Value::from(-1));
        let mut start = Start { t0: 0, rx: vec![None; core.description.stream_count(Dir::Rx)], tx: vec![None; core.description.stream_count(Dir::Tx)] };
        start.rx[0] = Some((Channels::first(1), 200));
        let control = Control::new(core.clone(), queue.clone(), config, vec![false], start);
        let handle = std::thread::spawn(move || control.run());
        let wait_for = |what: &str, mut reached: Box<dyn FnMut() -> bool>| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !reached() {
                assert!(std::time::Instant::now() < deadline, "{what}");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        let rx_target = crate::provider::test_support::target_of(&core.rx_id);
        let key = stream_key(Dir::Rx, 0);
        queue.queue.lock().unwrap().push_back(Dispatched::new(ActionId(1), Action::Stop { target: Some(rx_target.clone()) }, Some(core.rx_id.clone())));
        let booked = core.clone();
        wait_for("the Stop was booked", Box::new(move || lock(&booked.streams).line(key).unwrap().items.iter().any(|item| item.kind == Kind::Stop)));
        // The clock is past the Stop, so a start the loop took before the loss would be booked: only the refusal leaves the line as it was.
        time.advance_to(core.at(core.ticks(10_000_000))).unwrap();
        core.device_lost(Some(0), "scripted");
        let before = lock(&core.streams).line(key).unwrap().items.clone();
        let start = Action::Command {
            target: rx_target,
            ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
            verb: ezsdr_kernel::spec::Ident::parse("start_rx").unwrap(),
            params: BTreeMap::new(),
            at: None,
        };
        // The push and the reading are one step under the queue's lock (an empty poll is counted under it too): every empty poll after the reading comes after the loop popped the start.
        let polls = {
            let mut waiting = queue.queue.lock().unwrap();
            waiting.push_back(Dispatched::new(ActionId(2), start, Some(core.rx_id.clone())));
            queue.empty_polls.load(std::sync::atomic::Ordering::SeqCst)
        };
        // The queue is empty again and the loop has asked once more: the start was taken and dealt with. The clock is not held: the loop's sleep ends by itself and the Core's time is moved on directly.
        let seen = queue.clone();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !(seen.queue.lock().unwrap().is_empty() && seen.empty_polls.load(std::sync::atomic::Ordering::SeqCst) > polls) {
            assert!(std::time::Instant::now() < deadline, "the loop dealt with the start");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        lock(&core.streams).stop = Some((core.now(), ezsdr_kernel::module_api::StopMode::Orderly));
        handle.join().unwrap();
        let streams = lock(&core.streams);
        let line = streams.line(key).unwrap();
        assert_eq!(line.items, before, "no item after the loss");
        assert!(!streams.stream(key).configs.contains_key(&2), "no configuration");
        assert!(line.plan.iter().all(|segment| segment.by != Some(2)), "no segment");
        drop(streams);
        let refused = events_of(&events, kinds::COMMAND_REJECTED);
        assert_eq!(refused.iter().map(|event| (event.payload["action"].as_u64(), event.payload["reason"].as_str())).collect::<Vec<_>>(), [(Some(2), Some("UR-29: the device is lost"))]);
    }

    #[test]
    fn ur_26_a_start_booked_after_the_loss_lands_leaves_no_item_and_no_configuration() {
        // UR-26, UR-29: `book` looks at the loss in the start's own section, so a start that reaches it after the loss is refused by name: no item, no configuration.
        let (core, device, time, events) = crate::provider::test_support::rig_with(crate::device::FakeConfig::default(), vec![Arc::new(NoLink)]);
        let _guard = hold(&core, &time, &device);
        let mut control = control(&core, &[Dir::Rx]);
        book_stop(&mut control, &core, 1);
        device_at(&core, &time, &device, core.ticks(10_000_000));
        core.device_lost(Some(0), "scripted");
        let key = stream_key(Dir::Rx, 0);
        let before = lock(&core.streams).line(key).unwrap().items.clone();
        book_start(&mut control, &core, 2, None);
        let streams = lock(&core.streams);
        assert_eq!(streams.line(key).unwrap().items, before, "no item");
        assert!(streams.stream(key).configs.is_empty(), "no configuration");
        drop(streams);
        let refused = events_of(&events, kinds::COMMAND_REJECTED);
        assert_eq!(refused.iter().map(|event| event.payload["action"].as_u64()).collect::<Vec<_>>(), [Some(2)], "refused by name");
    }

    #[test]
    fn ur_26_a_start_the_line_did_not_book_keeps_no_configuration() {
        // #145: the configuration of a `start_rx` is kept only once the line booked it: 1 000 starts on a receive stream with no line (a layout with no receive stream linked) leave none.
        let (core, device, time, _events) = crate::provider::test_support::rig_with(crate::device::FakeConfig::default(), vec![Arc::new(NoLink)]);
        let _guard = hold(&core, &time, &device);
        let mut control = control(&core, &[Dir::Tx]);
        lock(&core.streams).lines = timeline::Lines::new();
        for id in 1..=1_000u64 {
            book_start(&mut control, &core, id, None);
        }
        assert!(lock(&core.streams).stream(stream_key(Dir::Rx, 0)).configs.is_empty());
    }

    #[test]
    fn ur_30_a_transmit_stop_records_the_bound_its_bookings_end_at() {
        // RM-16 (#83): the `tx_stop_applied` row holds the Stop's root instant and the bound the bookings end at, the values the
        // parity test compares the repeat with. The bound is the first sample at or after `at + tx_in_flight`, plus five (as S3 states).
        let (core, mut control, time, _events) = tx_rig();
        book_tx_burst(&mut control, &core, 1, 10_000, true, ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag);
        let stop = core.ticks(5_000_000);
        time.advance_to(core.at(stop)).unwrap();
        control.book(Dispatched::new(ActionId(2), Action::Stop { target: Some(crate::provider::test_support::target_of(&core.tx_id)) }, Some(core.tx_id.clone())));
        let clock = tx_clock(&core);
        let bound = clock.instant(clock.at_or_after(stop + core.tx_in_flight()) + 5);
        let row = lock(&core.rec).timing.iter().find(|row| row["what"] == "tx_stop_applied").cloned().expect("the Stop row");
        assert_eq!((row["stream"].as_u64(), row["at"].as_i64(), row["bound"].as_i64()), (Some(0), Some(stop), Some(bound)));
    }

    #[test]
    fn ur_30_a_stop_per_action_is_bounded_past_n_and_counted_exactly() {
        // UR-30, RM-42: no row is exempt: N = 2 and five Stops keep the first two `tx_stop_applied` rows and count the other three, and `stats.tx_stops_applied` is 5.
        let (core, mut control, time, _events) = tx_rig();
        *lock(&core.rec) = crate::provider::core::Records::with_limit(2);
        for i in 0..5i64 {
            book_tx_burst(&mut control, &core, 10 + i as u64 * 2, 10_000 + i * 100_000, true, ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag);
            time.advance_to(core.at(core.ticks((5 + i * 100) * 1_000_000))).unwrap();
            control.book(Dispatched::new(ActionId(11 + i as u64 * 2), Action::Stop { target: Some(crate::provider::test_support::target_of(&core.tx_id)) }, Some(core.tx_id.clone())));
        }
        let rec = lock(&core.rec);
        assert_eq!(rec.timing.iter().filter(|row| row["what"] == "tx_stop_applied").count(), 2);
        assert!(rec.written().iter().any(|(name, value)| *name == "record_bound" && value["omitted"]["timing"] == serde_json::json!({ "tx_stop_applied": 3 })));
        assert_eq!(rec.stats["tx_stops_applied"], 5, "counted where the Stop is applied, never derived from the kept rows");
    }

    #[test]
    fn ur_21_an_untimed_repeat_after_a_stop_starts_at_the_bound_or_its_ordinary_start() {
        // RM-15, RM-16 (#83), on the controlled clock: a Stop at 5 ms bounds the stream at 10 ms of samples past it, plus five (the bound,
        // 15 ms here). An untimed repeat received inside that region (7 ms) starts at the bound; one received after it (20 ms) starts at
        // its ordinary start, which the device lead after its receipt sets. The test sets the instants, so no thread timing moves either.
        // The switch between the two is pinned at its edge: the smallest receipt whose ordinary start reaches the bound (found by search, with
        // the same `ordinary_k` the test uses), the tick before it and the tick after it each start at the later of the two.
        let held_at = |receipt: i64| {
            let (core, mut control, time, _events) = tx_rig();
            book_tx_burst(&mut control, &core, 1, 10_000, true, ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag);
            let stop = core.ticks(5_000_000);
            time.advance_to(core.at(stop)).unwrap();
            control.book(Dispatched::new(ActionId(2), Action::Stop { target: Some(crate::provider::test_support::target_of(&core.tx_id)) }, Some(core.tx_id.clone())));
            let clock = tx_clock(&core);
            let bound = clock.at_or_after(stop + core.tx_in_flight()) + 5;
            time.advance_to(core.at(receipt)).unwrap();
            let ordinary =
                ezsdr_radio::staging::ordinary_k(ezsdr_radio::timeline::decided_at(receipt, clock.origin, core.device_lead()), core.device_lead(), |t| clock.at_or_after(t), |k| clock.instant(k));
            while next_booking(&core).is_some() {}
            // The Kernel stamps an untimed burst at its receipt; the Provider takes the later of that and the ordinary start.
            control.book(tx_burst_dispatch(&core, 3, clock.at_or_after(receipt), true, ezsdr_kernel::stream::LatePolicy::DropAndFlag, true));
            let held = next_booking(&core).expect("the untimed repeat is handed to uhd-tx");
            (held.k, bound, ordinary)
        };
        let (probe, ..) = tx_rig();
        let ms = |n: i64| probe.ticks(n * 1_000_000);
        for (receipt_ms, inside) in [(7, true), (20, false)] {
            let (k, bound, ordinary) = held_at(ms(receipt_ms));
            let expected = if inside { bound } else { ordinary };
            assert_eq!(k, expected, "received at {receipt_ms} ms: the bound is {bound}, the ordinary start {ordinary}");
        }
        let clock = tx_clock(&probe);
        let bound = clock.at_or_after(probe.ticks(5_000_000) + probe.tx_in_flight()) + 5;
        let ordinary_at = |receipt: i64| {
            ezsdr_radio::staging::ordinary_k(ezsdr_radio::timeline::decided_at(receipt, clock.origin, probe.device_lead()), probe.device_lead(), |t| clock.at_or_after(t), |k| clock.instant(k))
        };
        let (mut low, mut high) = (ms(7), ms(20));
        assert!(ordinary_at(low) < bound && ordinary_at(high) >= bound, "the switch lies between 7 and 20 ms");
        while high - low > 1 {
            let mid = low + (high - low) / 2;
            if ordinary_at(mid) >= bound { high = mid } else { low = mid }
        }
        let switch = high;
        for receipt in [switch - 1, switch, switch + 1] {
            let (k, held_bound, ordinary) = held_at(receipt);
            assert_eq!(held_bound, bound, "the bound does not depend on the receipt");
            assert_eq!(k, bound.max(ordinary), "received at tick {receipt} (the switch is {switch}): the bound is {bound}, the ordinary start {ordinary}");
        }
        assert!(ordinary_at(switch) >= bound && ordinary_at(switch - 1) < bound, "{switch} is the smallest receipt whose ordinary start reaches the bound");
    }

    /// RM-13: a burst with invalid metadata and a non-finite sample gets the metadata refusal, as MockRadio's (MR-16 before MR-32): the same first refusal on both Providers.
    #[test]
    fn rm_13_the_metadata_refusal_comes_before_the_waveform_bytes() {
        let bytes: Vec<u8> = [f32::NAN, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let (core, _device, _time, events) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
        let mut control = control(&core, &[Dir::Tx]);
        let clock = tx_clock(&core);
        control.book(Dispatched::new(
            ActionId(1),
            Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.into(),
                repeat: false,
                at: AbsoluteDeadline::new(TimePoint::new(clock.domain, 0)),
                requested_at: None,
                late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
                metadata: BTreeMap::from([(key("radio.note"), ezsdr_kernel::spec::Value::Scalar(Scalar::from("x")))]),
            },
            Some(core.tx_id.clone()),
        ));
        let reasons: Vec<String> = events
            .drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0))
            .iter()
            .filter(|e| e.kind.as_str() == kinds::COMMAND_REJECTED)
            .map(|e| e.payload["reason"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(reasons, ["UR-21: TxBurst.metadata must be empty or one mark (RM-13)"]);
    }

    #[test]
    fn rm_13_an_input_that_states_another_channel_count_is_refused() {
        // RM-13: transmit stream 0 holds `held` channels; the eight samples' bytes are a whole number of samples either way, so only the stated count tells.
        for (held, stated) in [(2u32, 1u32), (1, 2)] {
            let bytes: Vec<u8> = [0.25f32; 16].iter().flat_map(|v| v.to_le_bytes()).collect();
            let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
            let input = ezsdr_kernel::manifest::ingest_input(
                ezsdr_kernel::spec::Ident::parse("waveform").unwrap(),
                ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(),
                format!("mem:{hash}"),
                &bytes,
            );
            let (core, _device, _time, events) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
            let mut control = control_with_tx_channels(&core, &[Dir::Tx], vec![false], held);
            let clock = tx_clock(&core);
            let mut book = |id: u64, start: i64, channels: Option<u32>| {
                let action = Action::TxBurst {
                    target: super::super::test_support::target_of(&core.tx_id),
                    waveform: ezsdr_kernel::manifest::InputRef { channels, ..input.clone() }.into(),
                    repeat: false,
                    at: AbsoluteDeadline::new(TimePoint::new(clock.domain, start)),
                    requested_at: None,
                    late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
                    metadata: BTreeMap::new(),
                };
                control.book(Dispatched::new(ActionId(id), action, Some(core.tx_id.clone())));
                events_of(&events, kinds::COMMAND_REJECTED).iter().map(|e| e.payload["reason"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
            };
            assert_eq!(book(1, 10_000, Some(stated)), [format!("RM-13: the input's channel count is {stated} and transmit stream s0's is {held}")]);
            assert!(next_booking(&core).is_none(), "nothing is handed over");
            assert_eq!(book(2, 20_000, Some(held)), Vec::<String>::new());
            assert_eq!(book(3, 30_000, None), Vec::<String>::new());
        }
    }

    #[test]
    fn rm_13_an_input_of_another_contract_is_refused() {
        // RM-13: the bytes are a whole number of cf32 samples and finite, so only the stated contract tells.
        for repeat in [false, true] {
            let bytes: Vec<u8> = [0.25f32; 16].iter().flat_map(|v| v.to_le_bytes()).collect();
            let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
            let input = ezsdr_kernel::manifest::ingest_input(
                ezsdr_kernel::spec::Ident::parse("waveform").unwrap(),
                ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(),
                format!("mem:{hash}"),
                &bytes,
            );
            let (core, _device, _time, events) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
            let mut control = control_with_tx_channels(&core, &[Dir::Tx], vec![false], 1);
            let clock = tx_clock(&core);
            let mut book = |id: u64, start: i64, contract: Option<&str>| {
                let action = Action::TxBurst {
                    target: super::super::test_support::target_of(&core.tx_id),
                    waveform: ezsdr_kernel::manifest::InputRef { contract: contract.map(|c| ezsdr_kernel::contract::DataContractId::parse(c).unwrap()), ..input.clone() }.into(),
                    repeat,
                    at: AbsoluteDeadline::new(TimePoint::new(clock.domain, start)),
                    requested_at: None,
                    late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
                    metadata: BTreeMap::new(),
                };
                control.book(Dispatched::new(ActionId(id), action, Some(core.tx_id.clone())));
                events_of(&events, kinds::COMMAND_REJECTED).iter().map(|e| e.payload["reason"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
            };
            let reason = "RM-13: the input's contract is ezsdr.stream.sc16 and a transmit stream takes ezsdr.stream.cf32: convert it with waveform(samples(data, artifact))";
            assert_eq!(book(1, 10_000, Some("ezsdr.stream.sc16")), [reason.to_owned()], "repeat {repeat}");
            assert!(next_booking(&core).is_none(), "nothing is handed over");
            assert_eq!(book(2, 20_000, Some("ezsdr.stream.cf32")), Vec::<String>::new(), "cf32 is taken");
            assert!(next_booking(&core).is_some(), "cf32 is handed over");
        }
        // No conversion is advised for a contract that holds no samples of a view.
        let waveform = ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), "mem:x", &[0u8; 8]);
        let pdu = ezsdr_kernel::manifest::InputRef { contract: Some(ezsdr_kernel::contract::DataContractId::parse("ezsdr.pdu.bytes").unwrap()), ..waveform };
        assert_eq!(ezsdr_radio::staging::input_statement_refusal(&pdu.into(), 0, 1), Some("RM-13: the input's contract is ezsdr.pdu.bytes and a transmit stream takes ezsdr.stream.cf32".to_owned()));
    }

    #[test]
    fn ur_21_the_receipt_site_reserves_the_moved_start_before_any_hand_over() {
        // UR-21 (plan 30 stage A): the receipt site's `SendAsap` move reserves the moved start
        // before uhd-tx decides again at its first hand-over — that reservation is what the
        // moved start's collision, its start-up refusal and the handed-over start observe.
        // Removing the move leaves the requested start reserved instead (row J315).
        let samples: Vec<(f32, f32)> = vec![(0.25, 0.0), (0.5, 0.0), (0.75, 0.0), (1.0, 0.0)];
        let bytes: Vec<u8> = samples.iter().flat_map(|(re, im)| [re.to_le_bytes(), im.to_le_bytes()].concat()).collect();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let (core, _device, time, events) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
        let mut control = control(&core, &[Dir::Tx]);
        let clock = tx_clock(&core);
        // Booking 10 ms in: the requested start (sample 0) is far behind the 2 ms device lead.
        time.advance_to(core.at(core.ticks(10_000_000))).unwrap();
        let requested = TimePoint::new(clock.domain, 0);
        control.book(Dispatched::new(
            ActionId(1),
            Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.into(),
                repeat: false,
                at: AbsoluteDeadline::new(requested),
                requested_at: None,
                late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
                metadata: BTreeMap::new(),
            },
            Some(core.tx_id.clone()),
        ));
        let verdict =
            events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().find(|e| e.kind.as_str() == kinds::TIME_ERROR).expect("the SendAsap verdict at booking");
        assert_eq!(verdict.payload["outcome"], "send_asap", "{verdict:?}");
        // Still between the booking and uhd-tx's first hand-over: what uhd-control hands over
        // is the moved start, and the moved start is what its reservation holds.
        let held = next_booking(&core).expect("the receipt site handed the burst to uhd-tx");
        let moved = held.k;
        assert_ne!(moved, requested.ticks_in(clock.domain).unwrap(), "the receipt move was not applied");
        assert!(clock.instant(moved) >= core.ticks(10_000_000) + core.ticks(DEVICE_LEAD_NS), "the moved start is not the device lead past the booking instant: {}", clock.instant(moved));
        let booked = lock(&core.streams).stream(stream_key(Dir::Tx, 0)).book.record.stageable(core.now()).err();
        assert_eq!(booked, Some(Refusal::TxBusy { until: Until::At(clock.instant(moved + held.waveform_len as i64)) }), "the moved start is booked before the hand-over");
    }

    #[test]
    fn ur_21_production_booking_preserves_the_original_repeat_length() {
        let samples: Vec<[f32; 2]> = (0..997).map(|i| [i as f32 / 1_000.0, 0.25]).collect();
        let bytes: Vec<u8> = samples.iter().flat_map(|sample| [sample[0].to_le_bytes(), sample[1].to_le_bytes()].concat()).collect();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let (core, _device, time, _) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
        let mut control = control(&core, &[Dir::Tx]);
        let clock = tx_clock(&core);
        time.advance_to(core.at(core.ticks(10_000_000))).unwrap();
        control.book(Dispatched::new(
            ActionId(1),
            Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.into(),
                repeat: true,
                at: AbsoluteDeadline::new(TimePoint::new(clock.domain, 20_000)),
                requested_at: None,
                late_policy: ezsdr_kernel::stream::LatePolicy::DropAndFlag,
                metadata: BTreeMap::new(),
            },
            Some(core.tx_id.clone()),
        ));
        let held = next_booking(&core).expect("production booking hands the repeat to uhd-tx");
        assert_eq!(held.waveform_len, 997);
        assert_eq!(held.open.waveform_len, Some(997));
        assert_eq!(held.waveform()[0].len(), 997, "booking stores the untiled waveform");
        assert!(held.repeat);
    }

    /// Books `bytes` (planar-per-frame cf32, `channels` channels) on transmit stream 0 as a one-shot or a repeat and returns the held booking (#74 S3b).
    fn book_cf32(frames: &[Vec<[f32; 2]>], repeat: bool) -> Held {
        let channels = frames[0].len();
        let bytes: Vec<u8> = frames.iter().flat_map(|frame| frame.iter().flat_map(|[re, im]| [re.to_le_bytes(), im.to_le_bytes()].concat())).collect();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let (core, _device, time, _) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
        let mut control = control_with_tx_channels(&core, &[Dir::Tx], vec![false], channels as u32);
        let clock = tx_clock(&core);
        time.advance_to(core.at(core.ticks(10_000_000))).unwrap();
        control.book(Dispatched::new(
            ActionId(1),
            Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.into(),
                repeat,
                at: AbsoluteDeadline::new(TimePoint::new(clock.domain, 20_000)),
                requested_at: None,
                late_policy: ezsdr_kernel::stream::LatePolicy::DropAndFlag,
                metadata: BTreeMap::new(),
            },
            Some(core.tx_id.clone()),
        ));
        next_booking(&core).expect("the booking is handed to uhd-tx")
    }

    #[test]
    fn ur_21_n74_a_booking_stores_q_of_every_component() {
        // UR-21, RM-13 (#74): each component is stored as its sc16 code `Q(x)`, once, at booking. (i) Every code survives: a waveform of `D(q)` for all 65 536 q comes back as `q`.
        let all: Vec<Vec<[f32; 2]>> = (i16::MIN..=i16::MAX).map(|q| vec![[ezsdr_hostmem::dequantize(q), ezsdr_hostmem::dequantize(!q)]]).collect();
        let held = book_cf32(&all, false);
        assert_eq!(held.waveform().len(), 1);
        for (i, sample) in held.waveform()[0].iter().enumerate() {
            let q = (i as i32 + i32::from(i16::MIN)) as i16;
            assert_eq!(*sample, [q, !q], "sample {i}");
        }
        assert_eq!(held.waveform()[0].len(), 65_536);
    }

    #[test]
    fn ur_21_n74_a_booking_quantizes_with_saturation_and_ties_to_even() {
        // Literal expectations (computed with numpy f32 outside the code): saturation, rounding to even and the signed edges.
        let inputs = [0.25f32, -0.25, 0.4, 1.0, -1.0, 1.0001, 2.0, -1.5, 1e30, -3.4e38, 0.0, -0.0];
        let expect = [8192i16, -8192, 13107, 32767, -32767, 32767, 32767, -32768, 32767, -32768, 0, 0];
        let frames: Vec<Vec<[f32; 2]>> = inputs.iter().map(|x| vec![[*x, 0.0]]).collect();
        let held = book_cf32(&frames, false);
        assert_eq!(held.waveform()[0].iter().map(|s| s[0]).collect::<Vec<_>>(), expect);
        // Ties: x * 32767 is exactly 0.5 or 2.5 in f32 (a precondition), so ties-to-even gives 0 and 2 where ties-away gives 1 and 3.
        let (half, two_and_half) = (0.5f32 / 32767.0, 2.5f32 / 32767.0);
        assert_eq!((half * 32767.0, two_and_half * 32767.0), (0.5, 2.5));
        let held = book_cf32(&[vec![[half, -half]], vec![[two_and_half, -two_and_half]]], false);
        assert_eq!(held.waveform()[0].as_slice(), &[[0, 0], [2, -2]]);
    }

    #[test]
    fn ur_21_n74_a_two_channel_booking_keeps_each_channel_s_codes_and_a_repeat_tiles_them() {
        // Two channels with different values per channel and position: channel c, sample i is `[Q(re), Q(im)]` of frame i, position c; a repeat stays sc16
        // through its hand-over (`tile_repeat`), whose payload holds the same literal codes repeated.
        let frames = vec![vec![[0.25f32, -0.25], [0.5, 0.0]], vec![[-0.5, 0.4], [0.25, 0.25]], vec![[1.0, -1.0], [0.0, 0.5]]];
        let mut held = book_cf32(&frames, true);
        let ch0 = [[8192i16, -8192], [-16384, 13107], [32767, -32767]];
        let ch1 = [[16384i16, 0], [8192, 8192], [0, 16384]];
        assert_eq!(held.waveform().len(), 2);
        assert_eq!((held.waveform()[0].as_slice(), held.waveform()[1].as_slice()), (&ch0[..], &ch1[..]), "the held booking, before dispatch");
        held.tile_repeat();
        let tiled_len = held.waveform()[0].len();
        assert!(tiled_len >= ezsdr_radio::segment::SEND_CAP_MAX as usize && tiled_len % 3 == 0, "{tiled_len}");
        for (c, wave) in [ch0, ch1].iter().enumerate() {
            for (i, sample) in held.waveform()[c].iter().enumerate() {
                assert_eq!(*sample, wave[i % 3], "channel {c}, sample {i} of the tiled payload");
            }
        }
    }

    #[test]
    fn rm_14_the_handed_burst_keeps_its_requested_at() {
        // RM-14 (SC-23a): `BurstOpen.requested_target` is SC-23a's `requested_at` when
        // admission already advanced the target — for a burst on time at its `at` and for one
        // `SendAsap` moves —, never the `at` the burst starts at.
        let samples: Vec<(f32, f32)> = vec![(0.25, 0.0), (0.5, 0.0)];
        let bytes: Vec<u8> = samples.iter().flat_map(|(re, im)| [re.to_le_bytes(), im.to_le_bytes()].concat()).collect();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let (core, _device, time, _events) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
        let mut control = control(&core, &[Dir::Tx]);
        let clock = tx_clock(&core);
        time.advance_to(core.at(core.ticks(10_000_000))).unwrap();
        // On time at 20 ms, asked for at 5 ms.
        let requested = TimePoint::new(clock.domain, 5_000);
        control.book(Dispatched::new(
            ActionId(1),
            Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.clone().into(),
                repeat: false,
                at: AbsoluteDeadline::new(TimePoint::new(clock.domain, 20_000)),
                requested_at: Some(AbsoluteDeadline::new(requested)),
                late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
                metadata: BTreeMap::new(),
            },
            Some(core.tx_id.clone()),
        ));
        let held = next_booking(&core).expect("the receipt site handed the burst to uhd-tx");
        assert_eq!(held.k, 20_000, "an on-time burst starts at its `at`");
        assert_eq!(held.open.requested_target, Some(requested), "the on-time burst's requested target is the `requested_at`");
        // Late: its `at` is behind the booking, asked for at 2 ms; `SendAsap` moves the start.
        let requested = TimePoint::new(clock.domain, 2_000);
        control.book(Dispatched::new(
            ActionId(2),
            Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.into(),
                repeat: false,
                at: AbsoluteDeadline::new(TimePoint::new(clock.domain, 0)),
                requested_at: Some(AbsoluteDeadline::new(requested)),
                late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
                metadata: BTreeMap::new(),
            },
            Some(core.tx_id.clone()),
        ));
        let held = next_booking(&core).expect("the receipt site handed the moved burst to uhd-tx");
        assert_eq!(held.k, 12_000, "the moved start is the device lead past the booking");
        assert_eq!(held.open.requested_target, Some(requested), "the moved burst's requested target is its `requested_at`, not its moved start");
    }

    #[test]
    fn ur_21_a_burst_before_start_up_is_refused() {
        // UR-21: a start before the device's start-up — the arm's synchronisation end — is
        // refused at booking. On the controlled clock: the session path read the target from
        // a time the test thread's own delay could pass, and the refusal then came from the
        // late policy instead.
        let samples: Vec<(f32, f32)> = vec![(0.25, 0.0), (0.5, 0.0)];
        let bytes: Vec<u8> = samples.iter().flat_map(|(re, im)| [re.to_le_bytes(), im.to_le_bytes()].concat()).collect();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let (core, _device, _time, events) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
        let mut control = control(&core, &[Dir::Tx]);
        core.start_up.store(core.ticks(1_000_000_000), std::sync::atomic::Ordering::Release);
        let clock = tx_clock(&core);
        // 20 ms ahead: past the device lead, so the late policy is not what refuses it, and
        // before the start-up.
        let target = TimePoint::new(clock.domain, 20_000);
        control.book(Dispatched::new(
            ActionId(1),
            Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.into(),
                repeat: false,
                at: AbsoluteDeadline::new(target),
                requested_at: None,
                late_policy: ezsdr_kernel::stream::LatePolicy::DropAndFlag,
                metadata: BTreeMap::new(),
            },
            Some(core.tx_id.clone()),
        ));
        let rejected = lock(&core.rec).rejected.clone();
        assert!(rejected.iter().any(|row| row["reason"].as_str().unwrap_or("").starts_with("UR-21: the burst begins before the device's start-up")), "{rejected:?}");
        assert!(next_booking(&core).is_none(), "a refused burst was handed to uhd-tx");
        // The refusal reaches the caller as `COMMAND_REJECTED`, naming the Action it answers.
        let event = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().find(|event| event.kind.as_str() == kinds::COMMAND_REJECTED).expect("COMMAND_REJECTED");
        assert_eq!(event.payload["reason"], "UR-21: the burst begins before the device's start-up", "{event:?}");
        assert_eq!(event.payload["action"], 1, "{event:?}");
    }

    #[test]
    fn ur_21_an_untimed_burst_before_start_up_is_placed_at_its_end() {
        // RM-15: the same instant as the timed burst above; an untimed one is placed, not refused.
        let (core, mut control, _time, events) = tx_rig();
        let start_up = core.ticks(1_000_000_000);
        core.start_up.store(start_up, std::sync::atomic::Ordering::Release);
        control.book(tx_burst_dispatch(&core, 1, 20_000, false, ezsdr_kernel::stream::LatePolicy::DropAndFlag, true));
        assert!(events_of(&events, kinds::COMMAND_REJECTED).is_empty(), "{:?}", lock(&core.rec).rejected);
        assert_eq!(next_booking(&core).expect("placed").k, tx_clock(&core).at_or_after(start_up));
    }

    #[test]
    fn ur_25_a_transmit_stream_has_one_clock_for_the_run() {
        // RM-25, UR-21: a transmit stream's clock is registered once, at arm; every burst after it is booked on that clock.
        let samples: Vec<(f32, f32)> = vec![(0.25, 0.0), (0.5, 0.0)];
        let bytes: Vec<u8> = samples.iter().flat_map(|(re, im)| [re.to_le_bytes(), im.to_le_bytes()].concat()).collect();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let (core, _device, _time, _events) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
        let mut control = control(&core, &[Dir::Tx]);
        let clock = tx_clock(&core);
        for (id, at) in [(1, 20_000), (2, 40_000)] {
            control.book(Dispatched::new(
                ActionId(id),
                Action::TxBurst {
                    target: super::super::test_support::target_of(&core.tx_id),
                    waveform: waveform.clone().into(),
                    repeat: false,
                    at: AbsoluteDeadline::new(TimePoint::new(clock.domain, at)),
                    requested_at: None,
                    late_policy: ezsdr_kernel::stream::LatePolicy::DropAndFlag,
                    metadata: BTreeMap::new(),
                },
                Some(core.tx_id.clone()),
            ));
            assert!(lock(&core.rec).rejected.is_empty(), "{:?}", lock(&core.rec).rejected);
            let held = next_booking(&core).expect("the burst is handed to uhd-tx");
            assert_eq!(held.domain, clock.domain);
            assert_eq!(lock(&core.streams).stream(booked_stream(Dir::Tx)).clock.map(|c| c.domain), Some(clock.domain));
        }
    }

    /// uhd-control with a transmit clock at 2 MS/s (100 root ticks a sample) whose origin is `origin` root ticks (RM-25).
    fn control_with_tx_origin(core: &Arc<Core>, origin: i64) -> Control {
        let mut config = core.description.defaults();
        config.insert(key("radio.rx.c0.stream"), Value::from(-1));
        config.insert(key("radio.tx.c0.stream"), Value::from(0));
        let mut start = Start { t0: 0, rx: vec![None; core.description.stream_count(Dir::Rx)], tx: vec![None; core.description.stream_count(Dir::Tx)] };
        start.tx[0] = Some((core.register(Dir::Tx, 100, origin).unwrap(), Channels::first(1)));
        Control::new(core.clone(), Arc::new(NoActions), config, vec![false], start)
    }

    #[test]
    fn ur_21_a_burst_before_its_clock_s_origin_is_late() {
        // RM-14, RM-15, KC-21a: a start before the transmit clock's origin is decided at
        // the device lead before that origin (`timeline::decided_at`), so a late policy moves
        // it onto the origin rather than refusing it for want of a clock. On the controlled
        // clock, the clock's origin is 50 ms ahead (`arm`'s lattice instant lies ahead of the Run's start).
        let samples: Vec<(f32, f32)> = vec![(0.25, 0.0), (0.5, 0.0), (0.75, 0.0), (1.0, 0.0)];
        let bytes: Vec<u8> = samples.iter().flat_map(|(re, im)| [re.to_le_bytes(), im.to_le_bytes()].concat()).collect();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let (core, _device, _time, events) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
        let mut control = control_with_tx_origin(&core, core.ticks(50_000_000));
        let plan = plan_of(&core, Dir::Tx);
        assert_eq!(plan.len(), 1, "the clock's segment is planned");
        let clock = tx_clock(&core);
        assert_eq!(plan[0].segment.origin, core.ticks(50_000_000), "the clock's origin");
        // 5 ms before that origin: more than the 2 ms device lead away, so the booking is late
        // and the moved start is the origin (10 000 samples at 2 MS/s).
        let target = TimePoint::new(clock.domain, -10_000);
        control.book(Dispatched::new(
            ActionId(2),
            Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.into(),
                repeat: false,
                at: AbsoluteDeadline::new(target),
                requested_at: None,
                late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
                metadata: BTreeMap::new(),
            },
            Some(core.tx_id.clone()),
        ));
        let verdict =
            events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().find(|e| e.kind.as_str() == kinds::TIME_ERROR).expect("the SendAsap verdict at booking");
        assert_eq!(verdict.payload["outcome"], "send_asap", "{verdict:?}");
        assert_eq!(verdict.payload["target"], serde_json::to_value(target).unwrap(), "{verdict:?}");
        // RM-11 (#156): timed at the Authority's now (root tick 0) on the transmit clock, floored: (0 - 10 000 000) / 100 = -100 000.
        assert_eq!(core.now(), 0);
        assert_eq!(verdict.time, TimePoint::new(clock.domain, -100_000), "{verdict:?}");
        let held = next_booking(&core).expect("the receipt site handed the burst to uhd-tx");
        assert_eq!(held.k, 0, "the moved start is not the clock's origin");
        assert_eq!(clock.instant(held.k), plan[0].segment.origin);
        let booked = lock(&core.streams).stream(stream_key(Dir::Tx, 0)).book.record.stageable(core.now()).err();
        assert_eq!(booked, Some(Refusal::TxBusy { until: Until::At(clock.instant(held.k + held.waveform_len as i64)) }), "the origin is booked before the hand-over");
    }

    #[test]
    fn ur_21_an_untimed_send_is_placed_after_its_delivery() {
        // KG-8 (spike K6), on the controlled clock: the Kernel stamps an untimed send at its receipt plus the profile's 5 ms lead
        // (the 2 ms device lead and the 3 ms delivery allowance), and uhd-control books it when it next reads it. Its start is the later
        // of that instant and the ordinary start at the read, placed by the one untimed rule: no `TIME_ERROR`, whatever the read's delay,
        // and the late policy (`drop_and_flag` here) is not consulted. The fake's thread timing cannot move either: the test sets the instants.
        let samples: Vec<(f32, f32)> = vec![(0.25, 0.0), (0.5, 0.0)];
        let bytes: Vec<u8> = samples.iter().flat_map(|(re, im)| [re.to_le_bytes(), im.to_le_bytes()].concat()).collect();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let (core, _device, time, events) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
        let mut control = control(&core, &[Dir::Tx]);
        let clock = tx_clock(&core);
        let lead = core.ticks(crate::profile::DEVICE_LEAD_NS + crate::profile::DELIVERY_ALLOWANCE_NS);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        // (milliseconds from receipt to uhd-control's read): 1 and 3 ms leave the send's own instant binding, 4 ms leaves less than the device lead, so the ordinary start binds.
        for (n, read_after) in [1, 3, 4].into_iter().enumerate() {
            let receipt = ms(100 * (n as i64 + 1));
            time.advance_to(core.at(receipt)).unwrap();
            let target = clock.at_or_after(receipt + lead);
            let read = receipt + ms(read_after);
            time.advance_to(core.at(read)).unwrap();
            control.book(Dispatched::new_untimed(
                ActionId(n as u64 + 1),
                Action::TxBurst {
                    target: super::super::test_support::target_of(&core.tx_id),
                    waveform: waveform.clone().into(),
                    repeat: false,
                    at: AbsoluteDeadline::new(TimePoint::new(clock.domain, target)),
                    requested_at: None,
                    late_policy: ezsdr_kernel::stream::LatePolicy::DropAndFlag,
                    metadata: BTreeMap::new(),
                },
                Some(core.tx_id.clone()),
            ));
            let errors = events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|e| e.kind.as_str() == kinds::TIME_ERROR).count();
            assert_eq!(errors, 0, "read {read_after} ms after receipt: an untimed burst has no TIME_ERROR");
            let held = next_booking(&core).expect("the untimed burst is handed to uhd-tx");
            let ordinary =
                ezsdr_radio::staging::ordinary_k(ezsdr_radio::timeline::decided_at(read, clock.origin, core.device_lead()), core.device_lead(), |t| clock.at_or_after(t), |k| clock.instant(k));
            assert_eq!(held.k, target.max(ordinary), "read {read_after} ms after receipt");
        }
    }

    #[test]
    fn ur_21_an_untimed_burst_before_the_clock_s_origin_is_placed() {
        // RS-19, on the controlled clock: with no `at`, a burst before the transmit clock's origin (50 ms ahead) is stamped at that
        // origin. uhd-control reads it a poll later and it starts on time at the origin; read 49 ms in, with less than the 2 ms
        // device lead left, it is placed after its ordinary start, with no `TIME_ERROR` (the late policy is not consulted).
        let samples: Vec<(f32, f32)> = vec![(0.25, 0.0), (0.5, 0.0)];
        let bytes: Vec<u8> = samples.iter().flat_map(|(re, im)| [re.to_le_bytes(), im.to_le_bytes()].concat()).collect();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        for read_after_ms in [1, 49] {
            let (core, _device, time, events) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash.clone(), Arc::<[u8]>::from(bytes.clone()))]));
            let mut control = control_with_tx_origin(&core, core.ticks(50_000_000));
            let plan = plan_of(&core, Dir::Tx);
            let clock = tx_clock(&core);
            assert_eq!(plan[0].segment.origin, core.ticks(50_000_000), "the clock's origin");
            let read = core.ticks(read_after_ms * 1_000_000);
            time.advance_to(core.at(read)).unwrap();
            events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
            control.book(Dispatched::new_untimed(
                ActionId(2),
                Action::TxBurst {
                    target: super::super::test_support::target_of(&core.tx_id),
                    waveform: waveform.clone().into(),
                    repeat: false,
                    at: AbsoluteDeadline::new(TimePoint::new(clock.domain, 0)),
                    requested_at: None,
                    late_policy: ezsdr_kernel::stream::LatePolicy::DropAndFlag,
                    metadata: BTreeMap::new(),
                },
                Some(core.tx_id.clone()),
            ));
            let errors = events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|e| e.kind.as_str() == kinds::TIME_ERROR).count();
            assert_eq!(errors, 0, "read {read_after_ms} ms after the change");
            let held = next_booking(&core).expect("the untimed burst is handed to uhd-tx");
            let ordinary =
                ezsdr_radio::staging::ordinary_k(ezsdr_radio::timeline::decided_at(read, clock.origin, core.device_lead()), core.device_lead(), |t| clock.at_or_after(t), |k| clock.instant(k));
            assert_eq!(held.k, ordinary.max(0), "read {read_after_ms} ms after the change");
        }
    }

    /// The Stop-region rig: a repeat at sample 2 500 booked at device time 0, then a `Stop` there that cancels it, so the Stop region
    /// is `[0, stop)`. Returns the Provider's control, the handed bursts, the transmit clock, the waveform's reference and the events.
    #[allow(clippy::type_complexity)]
    fn stopped_repeat(late_policy: ezsdr_kernel::stream::LatePolicy) -> (Control, Clock, ezsdr_kernel::manifest::InputRef, Arc<ezsdr_kernel::event::EventCollector>, Arc<Core>) {
        let samples: Vec<(f32, f32)> = vec![(0.25, 0.0), (0.5, 0.0)];
        let bytes: Vec<u8> = samples.iter().flat_map(|(re, im)| [re.to_le_bytes(), im.to_le_bytes()].concat()).collect();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let (core, _device, _time, events) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
        let mut control = control(&core, &[Dir::Tx]);
        let clock = tx_clock(&core);
        control.book(Dispatched::new(
            ActionId(1),
            Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.clone().into(),
                repeat: true,
                at: AbsoluteDeadline::new(TimePoint::new(clock.domain, 2_500)),
                requested_at: None,
                late_policy,
                metadata: BTreeMap::new(),
            },
            Some(core.tx_id.clone()),
        ));
        control.book(Dispatched::new(ActionId(2), Action::Stop { target: Some(super::super::test_support::target_of(&core.tx_id)) }, Some(core.tx_id.clone())));
        (control, clock, waveform, events, core)
    }

    #[test]
    fn ur_21_s16_timed_send_asap_in_the_stop_region_moves_with_time_error() {
        // RM-16 (F36, UHD): a timed `SendAsap` burst on time at receipt whose start is in the Stop region moves past it, with one
        // `TIME_ERROR { send_asap }`, and its record is late by the same amount and reports its `at` as the requested target.
        let (mut control, clock, waveform, events, core) = stopped_repeat(ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag);
        let at = TimePoint::new(clock.domain, 2_010);
        control.book(Dispatched::new(
            ActionId(3),
            Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.into(),
                repeat: false,
                at: AbsoluteDeadline::new(at),
                requested_at: None,
                late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
                metadata: BTreeMap::new(),
            },
            Some(core.tx_id.clone()),
        ));
        let verdicts: Vec<_> = events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|e| e.kind.as_str() == kinds::TIME_ERROR).collect();
        assert_eq!(verdicts.len(), 1, "{verdicts:?}");
        assert_eq!(verdicts[0].payload["outcome"], "send_asap", "{verdicts:?}");
        let bursts: Vec<_> = booked(&core);
        let moved = bursts.iter().find(|held| !held.repeat).expect("the moved burst is handed to uhd-tx");
        assert!(moved.k > 2_010, "the burst starts after its `at`, past the Stop region: {}", moved.k);
        // The late amount is the whole move, in nanoseconds of the root clock (UR-21).
        let late_ns = (moved.k - 2_010) * clock.n * 1_000_000_000 / core.ticks(1_000_000_000);
        assert_eq!(verdicts[0].payload["late_by_ns"], late_ns, "{verdicts:?}");
        assert_eq!(moved.open.requested_target, Some(at), "the record reports the instant the caller asked for");
        assert!(matches!(moved.open.late, Some(LateOutcome::SendAsap { .. })), "{:?}", moved.open.late);
    }

    #[test]
    fn rm_14_the_on_time_mark_refuses_a_late_or_displaced_repeat_at_receipt() {
        // RM-14: with the mark, a move past the Stop region and a late start are refusals with no `TIME_ERROR` and nothing handed to uhd-tx; an on-time repeat past the region is booked, marked.
        let mark = BTreeMap::from([(Key::parse("radio.tx.start").unwrap(), Value::Scalar(Scalar::from("on_time")))]);
        let (mut control, clock, waveform, events, core) = stopped_repeat(ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag);
        let mut id = 10;
        let mut book = |control: &mut Control, at: i64, repeat: bool, untimed: bool| {
            id += 1;
            let action = Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.clone().into(),
                repeat,
                at: AbsoluteDeadline::new(TimePoint::new(clock.domain, at)),
                requested_at: None,
                late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
                metadata: mark.clone(),
            };
            let dispatched = Dispatched::new(ActionId(id), action, Some(core.tx_id.clone()));
            let mut dispatched = dispatched;
            dispatched.untimed = untimed;
            control.book(dispatched);
            let drained = events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
            assert_eq!(drained.iter().filter(|e| e.kind.as_str() == kinds::TIME_ERROR).count(), 0, "{drained:?}");
            drained.iter().filter(|e| e.kind.as_str() == kinds::COMMAND_REJECTED).map(|e| e.payload["reason"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        booked(&core);
        for (what, at) in [("in the Stop region", 2_010), ("late", -1)] {
            let reasons = book(&mut control, at, true, false);
            assert!(reasons.len() == 1 && reasons[0].starts_with("RM-14: the transmission cannot start at its instant: the radio is "), "{what}: {reasons:?}");
        }
        for (what, repeat, untimed) in [("finite", false, false), ("untimed", true, true)] {
            let reasons = book(&mut control, 20_000, repeat, untimed);
            assert!(reasons.len() == 1 && reasons[0].starts_with("UR-21: TxBurst.metadata"), "{what}: {reasons:?}");
        }
        assert!(booked(&core).is_empty());
        // A finite burst under `send`'s policy takes the mark too.
        control.book(Dispatched::new(
            ActionId(40),
            Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.clone().into(),
                repeat: false,
                at: AbsoluteDeadline::new(TimePoint::new(clock.domain, 15_000)),
                requested_at: None,
                late_policy: ezsdr_kernel::stream::LatePolicy::DropAndFlag,
                metadata: mark.clone(),
            },
            Some(core.tx_id.clone()),
        ));
        let held = booked(&core);
        assert!(held.iter().any(|held| !held.repeat && held.on_time && held.k == 15_000), "{:?}", events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)));
        assert_eq!(book(&mut control, 20_000, true, false), Vec::<String>::new());
        let held = booked(&core);
        assert!(held.len() == 1 && held[0].on_time && held[0].k == 20_000);
    }

    #[test]
    fn ur_21_s16_timed_drop_in_the_stop_region_is_refused() {
        // RM-16 (F36, UHD): a timed `DropAndFlag` burst whose start is in the Stop region is refused, with no `TIME_ERROR`.
        let (mut control, clock, waveform, events, core) = stopped_repeat(ezsdr_kernel::stream::LatePolicy::DropAndFlag);
        control.book(Dispatched::new(
            ActionId(3),
            Action::TxBurst {
                target: super::super::test_support::target_of(&core.tx_id),
                waveform: waveform.into(),
                repeat: false,
                at: AbsoluteDeadline::new(TimePoint::new(clock.domain, 2_010)),
                requested_at: None,
                late_policy: ezsdr_kernel::stream::LatePolicy::DropAndFlag,
                metadata: BTreeMap::new(),
            },
            Some(core.tx_id.clone()),
        ));
        let events = events.drain(ezsdr_kernel::time::TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert!(events.iter().all(|e| e.kind.as_str() != kinds::TIME_ERROR), "{events:?}");
        assert_eq!(events.iter().filter(|e| e.kind.as_str() == kinds::COMMAND_REJECTED).count(), 1, "{events:?}");
        assert!(booked(&core).iter().all(|held| held.repeat), "a refused burst is not handed to uhd-tx");
    }

    #[test]
    fn ur_26_an_orderly_stop_cuts_at_its_instant() {
        // RM-16, UR-26 (Review M, N-6): `Provider::stop`'s cut is booked at the stop instant:
        // under `orderly` the first sample at or after it, or, once uhd-rx has delivered past
        // it, the first sample it has not delivered.
        for (delivered, cut) in [(None, 5_000), (Some(6_000), 6_000)] {
            let (core, _, time) = rig();
            let _control = control(&core, &[Dir::Rx]);
            time.advance_to(core.at(core.ticks(8_000_000))).unwrap();
            let config = plan_of(&core, Dir::Rx)[0].segment.config;
            if let Some(k) = delivered {
                let mut streams = lock(&core.streams);
                streams.started(booked_stream(Dir::Rx), 0, config);
                streams.delivered(booked_stream(Dir::Rx), 0, config, k);
            }
            crate::provider::test_support::end_streams(&core, core.ticks(5_000_000), false, false);
            assert_eq!(plan_of(&core, Dir::Rx)[0].segment.cut, Some(cut));
        }
    }

    #[test]
    fn ur_26_a_stop_ends_every_line_once() {
        // RM-16, UR-26 (design 33 D15): a loss or `Provider::stop` books one `End` on every
        // stream's line, each with the same instant and arrival order, and a second end
        // books nothing: `ended` is the instance's, not a stream's.
        let (core, _, _) = rig();
        let _control = control(&core, &[Dir::Rx, Dir::Tx]);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let (rx, tx) = (booked_stream(Dir::Rx), booked_stream(Dir::Tx));
        crate::provider::test_support::end_streams(&core, ms(5), false, false);
        let seq = lock(&core.streams).seq;
        crate::provider::test_support::end_streams(&core, ms(7), true, false);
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
        assert_eq!(ends(rx), [(ms(5), seq, false)], "the receive line");
        assert_eq!(ends(tx), [(ms(5), seq, false)], "the transmit line");
        assert_eq!(lock(&core.streams).seq, seq, "the second end took a new arrival order");
    }

    #[test]
    fn ur_25_a_start_rx_takes_the_line_lock_once_for_its_instant_and_its_booking() {
        // RM-12, #63 (O1): start_rx's instant, its arrival order and its booking are one critical
        // section of the line lock, including its configuration snapshot.
        let selector = BTreeMap::from([
            (ezsdr_kernel::spec::Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("0:B:ubx:0")])),
            (ezsdr_kernel::spec::Ident::parse("tx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")])),
        ]);
        let layout = ezsdr_radio::channels::from_selector(&selector).unwrap();
        let description = ezsdr_radio::channels::Description::new(&layout, 2_000);
        let (core, _time, _) = crate::provider::test_support::rig_on_description(
            Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() })),
            vec![Arc::new(NoLink)],
            BTreeMap::new(),
            description,
        );
        let mut control = control(&core, &[Dir::Rx]);
        let streams = std::ptr::from_ref(&core.streams) as usize;
        let instant = core.ticks(300_000_000);
        let at = Some(AbsoluteDeadline::new(core.at(instant)));
        let node = core.stream_node(Dir::Rx, 0);
        // A start of a streaming stream is refused (RM-21), so the stream is stopped first.
        control.book(Dispatched::new(ActionId(1), Action::Stop { target: Some(super::super::test_support::target_of(&node)) }, Some(node.clone())));
        crate::provider::test_support::record_locks();
        control.book(Dispatched::new(
            ActionId(2),
            Action::Command {
                target: super::super::test_support::target_of(&node),
                ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
                verb: ezsdr_kernel::spec::Ident::parse(ezsdr_radio::START_RX).unwrap(),
                params: BTreeMap::new(),
                at,
            },
            Some(node),
        ));
        let taken = crate::provider::test_support::taken_locks();
        assert_eq!(taken.iter().filter(|address| **address == streams).count(), 1, "an accepted start_rx took the line lock {taken:?}");
        let start = lock(&core.streams).line(booked_stream(Dir::Rx)).unwrap().items.iter().find(|item| matches!(item.kind, Kind::Start { .. })).map(|item| item.e);
        assert_eq!(start, Some(instant), "start_rx ignored its requested instant");
    }

    // ------------------------------------------------------------ 1b-4d-1b: ownership, loss and stop

    /// The manual-clock `LockSpy` rig the ownership series runs on: the device's calls are
    /// gated and counted, and `links` gives the receive side a stream.
    fn spy_rig(links: bool) -> (Arc<Core>, Arc<crate::provider::test_support::LockSpy>, Arc<ezsdr_kernel::time::ManualTimeAuthority>) {
        use crate::ClockMode;
        let spy = Arc::new(crate::provider::test_support::LockSpy::new(crate::device::FakeConfig { clock: ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let links: Vec<Arc<dyn DataLink>> = if links { vec![Arc::new(NoLink)] } else { Vec::new() };
        let (core, time, _) = crate::provider::test_support::rig_on(spy.clone(), links, 2_000);
        (core, spy, time)
    }

    #[test]
    fn ur_25_a_device_call_passes_while_another_thread_holds_the_line() {
        // UR-25 (S13's control): the line's check is the caller's own guard, not a lock the
        // spy cannot take — another thread holding the line while this one calls the device
        // is no violation.
        let (core, spy, _time) = spy_rig(false);
        let (ready, held) = channel();
        let (release, done) = channel();
        let core_ = core.clone();
        let holder = std::thread::spawn(move || {
            let _line = lock(&core_.streams);
            let _ = ready.send(());
            let _ = done.recv();
        });
        held.recv_timeout(Wall::from_secs(10)).expect("the other thread holds the line");
        core.device.rx_open(0, &[0]).expect("a device call while another thread holds the line");
        release.send(()).unwrap();
        holder.join().unwrap();
        assert_eq!(spy.seen("rx_open"), 1);
    }

    #[test]
    fn ur_25_an_open_is_recorded_only_after_the_device_returns() {
        // UR-25 (S13b): an open writes the stream's record only after the device returned, so
        // the call itself never sees the set it is opening.
        let (core, spy, _time) = spy_rig(true);
        let during = Arc::new(std::sync::Mutex::new(Vec::new()));
        {
            let during = during.clone();
            let weak = Arc::downgrade(&core);
            crate::provider::test_support::probe(&core, "open", move |_| {
                if let Some(core) = weak.upgrade() {
                    during.lock().unwrap().push(lock(&core.streams).stream(booked_stream(Dir::Rx)).set);
                }
            });
        }
        let _control = control(&core, &[]);
        lock(&core.streams).record_open(booked_stream(Dir::Rx), None);
        core.open_streamer(Dir::Rx, 0, Channels::first(1)).expect("the owner's open");
        let seen = during.lock().unwrap().clone();
        assert_eq!(seen, [super::super::core::DeviceSet::Unknown], "an open saw the set it was opening");
        assert_eq!(lock(&core.streams).stream(booked_stream(Dir::Rx)).set, super::super::core::DeviceSet::Open(Channels::first(1)), "the open is recorded after its return");
        assert!(spy.seen("rx_open") >= 1, "the spy saw no open");
    }

    /// The events of `kind` since the last drain.
    fn events_of(events: &Arc<ezsdr_kernel::event::EventCollector>, kind: &str) -> Vec<ezsdr_kernel::event::Event> {
        events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == kind).collect()
    }

    #[test]
    fn ur_26_d14_a_layout_instance_names_its_streams() {
        // RM-12, RM-29, D14 (design note 37): under the layout the instance's node and its
        // streams' nodes (`<id>/rx/s<k>`) are the targets, and a stream node's `Stop` stops that
        // stream alone: a transmit burst held ahead of its instant is not cancelled, and the
        // transmit clock is untouched. The held burst's own play through its instant is
        // `ur_23_a_burst_booked_at_a_sent_burst_s_end_continues_it`'s rig.
        let samples: Vec<(f32, f32)> = (0..1_000).map(|i| (i as f32 / 1_000.0, 0.0)).collect();
        let bytes: Vec<u8> = samples.iter().flat_map(|(re, im)| [re.to_le_bytes(), im.to_le_bytes()].concat()).collect();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let links = vec![vec![Arc::new(NoLink) as Arc<dyn DataLink>]];
        let (core, time, events) = crate::provider::test_support::rig_on_description_links(device.clone(), links, BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]), layout_description());
        let _guard = hold(&core, &time, &device);
        let mut control = control(&core, &[Dir::Rx, Dir::Tx]);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let clock = tx_clock(&core);
        let k = (ms(30) - clock.origin) / clock.n;
        assert!(clock.instant(k) >= ms(30), "the burst is booked ahead of its instant");
        control.book(Dispatched::new(
            ActionId(1),
            Action::TxBurst {
                target: super::super::test_support::target_of(&ResourceId::parse("usrp/tx/s0").unwrap()),
                waveform: waveform.into(),
                repeat: false,
                at: AbsoluteDeadline::new(TimePoint::new(clock.domain, k)),
                requested_at: None,
                late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
                metadata: BTreeMap::new(),
            },
            Some(ResourceId::parse("usrp/tx/s0").unwrap()),
        ));
        assert!(next_booking(&core).is_some(), "the burst was not booked on the list");
        let booked = lock(&core.streams).stream(stream_key(Dir::Tx, 0)).book.record.stageable(core.now()).err();
        assert!(booked.is_some(), "the burst is not booked ahead of its instant");
        control.book(Dispatched::new(
            ActionId(2),
            Action::Stop { target: Some(super::super::test_support::target_of(&ResourceId::parse("usrp/rx/s0").unwrap())) },
            Some(ResourceId::parse("usrp/rx/s0").unwrap()),
        ));
        assert!(!stop_halted(&core), "the receive stream's Stop reached uhd-tx");
        assert_eq!(lock(&core.streams).stream(stream_key(Dir::Tx, 0)).book.record.stageable(core.now()).err(), booked, "the receive stream's Stop cancelled the transmit burst");
        assert_eq!(
            lock(&core.streams).line(stream_key(Dir::Tx, 0)).map_or(0, |line| line.items.iter().filter(|item| item.kind == Kind::Stop).count()),
            0,
            "the receive Stop was booked on the transmit line"
        );
        assert_eq!(lock(&core.streams).line(stream_key(Dir::Rx, 0)).map_or(0, |line| line.items.iter().filter(|item| item.kind == Kind::Stop).count()), 1, "the receive stream is not stopped");
        assert!(events_of(&events, kinds::COMMAND_REJECTED).is_empty(), "{:?}", device.calls());
    }

    /// Hands out the Actions a test pushes, and counts the `recv`s that found none.
    struct Scripted {
        queue: std::sync::Mutex<std::collections::VecDeque<Dispatched>>,
        empty_polls: std::sync::atomic::AtomicUsize,
    }
    impl ActionReceiver for Scripted {
        fn recv(&self) -> Option<Dispatched> {
            let mut queue = self.queue.lock().unwrap();
            let next = queue.pop_front();
            if next.is_none() {
                self.empty_polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            next
        }
    }

    /// Hands out its Actions in order, and notes each `recv` that comes before the previous
    /// Action's refusal is on record.
    struct InOrder {
        queue: std::sync::Mutex<std::collections::VecDeque<Action>>,
        handed: std::sync::atomic::AtomicU64,
        core: Arc<Core>,
        early: std::sync::Mutex<Vec<u64>>,
    }
    impl ActionReceiver for InOrder {
        fn recv(&self) -> Option<Dispatched> {
            let last = self.handed.load(std::sync::atomic::Ordering::SeqCst);
            if last > 0 && (lock(&self.core.rec).rejected.len() as u64) < last {
                self.early.lock().unwrap().push(last);
            }
            let action = self.queue.lock().unwrap().pop_front()?;
            let id = self.handed.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            Some(Dispatched::new(ActionId(id), action, None))
        }
    }

    #[test]
    fn ur_14_each_action_is_booked_before_the_next_recv() {
        // MA-14b, KC-21a: a submit returns once its Action is booked, with its refusal on
        // record, so the loop takes the next Action only after booking the one it holds.
        let (core, _device, _time) = rig();
        let timer = || Action::SetTimer { target: crate::provider::test_support::target_of(&core.id), at: AbsoluteDeadline::new(TimePoint::new(core.root, 1)), token: 1 };
        let receiver = Arc::new(InOrder {
            queue: std::sync::Mutex::new([timer(), timer()].into_iter().collect()),
            handed: std::sync::atomic::AtomicU64::new(0),
            core: core.clone(),
            early: std::sync::Mutex::new(Vec::new()),
        });
        let start = Start { t0: 0, rx: vec![None; core.description.stream_count(Dir::Rx)], tx: vec![None; core.description.stream_count(Dir::Tx)] };
        let control = Control::new(core.clone(), receiver.clone(), core.description.defaults(), vec![false], start);
        let handle = std::thread::spawn(move || control.run());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while lock(&core.rec).rejected.len() < 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        lock(&core.streams).stop = Some((core.now(), ezsdr_kernel::module_api::StopMode::Orderly));
        handle.join().unwrap();
        assert_eq!(lock(&core.rec).rejected.len(), 2, "both Actions were booked");
        assert!(receiver.early.lock().unwrap().is_empty(), "a recv came before the previous Action was booked: {:?}", receiver.early.lock().unwrap());
    }

    // ------------------------------------------------------------ note 47 stage 3: staging and the snapshot (RM-21, UR-26)

    /// A receive-only rig with its events: uhd-control booking on the manual clock held at 0.
    fn staging_rig() -> (Arc<Core>, Control, Arc<crate::device::FakeDevice>, Arc<ezsdr_kernel::event::EventCollector>, crate::host::Driver) {
        let config = crate::device::FakeConfig::default();
        let (core, device, time, events) = crate::provider::test_support::rig_with(config, vec![Arc::new(NoLink)]);
        let guard = hold(&core, &time, &device);
        let control = control(&core, &[Dir::Rx]);
        (core, control, device, events, guard)
    }

    fn book_value(control: &mut Control, core: &Core, id: u64, name: &str, value: Value, at: Option<i64>) {
        let action = Action::UpdateParameter {
            target: crate::provider::test_support::target_of(&core.id),
            key: key(name),
            value,
            class: ezsdr_kernel::module_api::UpdateClass::Cold,
            at: at.map(|ticks| AbsoluteDeadline::new(core.at(ticks))),
        };
        control.book(Dispatched::new(ActionId(id), action, Some(core.id.clone())));
    }

    #[test]
    fn ur_29_an_update_that_crosses_the_loss_is_not_staged() {
        // UR-29: the loss is published after the loop's check and before `book` takes the streams' lock; calling `book` after the loss is that order without a race.
        let (core, _device, _time, _events, _log, routes) = crate::provider::test_support::rig_with_links_tapped(Vec::new());
        let mut control = control(&core, &[Dir::Rx]);
        let staged = control.staging.snapshot();
        core.device_lost(Some(0), "scripted");
        routes.lock().unwrap().clear();
        book_value(&mut control, &core, 6, "radio.rx.c0.gain_db", Value::num(3.0).unwrap(), None);
        assert_eq!(control.staging.snapshot(), staged, "nothing staged on a dead device");
        assert_eq!(*routes.lock().unwrap(), [(format!("refusal:{}", ezsdr_radio::kinds::COMMAND_REJECTED), Some(ActionId(6)))]);
    }

    fn book_stop(control: &mut Control, core: &Core, id: u64) {
        control.book(Dispatched::new(ActionId(id), Action::Stop { target: Some(crate::provider::test_support::target_of(&core.rx_id)) }, Some(core.rx_id.clone())));
    }

    fn book_start(control: &mut Control, core: &Core, id: u64, at: Option<i64>) {
        book_start_with(control, core, id, at, BTreeMap::new());
    }

    fn book_start_with(control: &mut Control, core: &Core, id: u64, at: Option<i64>, params: BTreeMap<ezsdr_kernel::spec::Key, Value>) {
        let action = Action::Command {
            target: crate::provider::test_support::target_of(&core.rx_id),
            ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
            verb: ezsdr_kernel::spec::Ident::parse("start_rx").unwrap(),
            params,
            at: at.map(|ticks| AbsoluteDeadline::new(core.at(ticks))),
        };
        control.book(Dispatched::new(ActionId(id), action, Some(core.rx_id.clone())));
    }

    fn frequency(value: f64) -> Value {
        Value::num(value).unwrap()
    }

    /// The frequency of each `start_rx` snapshot of receive stream 0, by the command's arrival order.
    fn snapshots(core: &Core) -> Vec<f64> {
        let streams = lock(&core.streams);
        let stream = stream_key(Dir::Rx, 0);
        let seqs: Vec<u64> = streams.line(stream).unwrap().items.iter().filter(|item| matches!(item.kind, Kind::Start { .. })).map(|item| item.seq).collect();
        let name = key("radio.rx.c0.frequency_hz");
        seqs.iter()
            .map(|seq| match streams.stream(stream).configs[seq].base.get(&name) {
                Some(Value::Scalar(Scalar::Num(value))) => value.get(),
                other => panic!("no frequency in the snapshot: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn rm_25_an_untimed_start_keeps_no_asked_instant() {
        // RS-19: the Kernel gives an untimed start an instant of its own, which the user never asked for.
        for untimed in [false, true] {
            let (core, mut control, _device, _events, _guard) = staging_rig();
            book_stop(&mut control, &core, 1);
            let action = Action::Command {
                target: crate::provider::test_support::target_of(&core.rx_id),
                ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
                verb: ezsdr_kernel::spec::Ident::parse("start_rx").unwrap(),
                params: BTreeMap::new(),
                at: Some(AbsoluteDeadline::new(core.at(1_000))),
            };
            control.book(if untimed { Dispatched::new_untimed(ActionId(2), action, Some(core.rx_id.clone())) } else { Dispatched::new(ActionId(2), action, Some(core.rx_id.clone())) });
            let asked: Vec<_> = lock(&core.streams).stream(stream_key(Dir::Rx, 0)).configs.values().map(|config| config.asked).collect();
            assert_eq!(asked, [(!untimed).then_some(1_000)], "untimed {untimed}");
        }
    }

    #[test]
    fn ur_26_a_value_for_a_streaming_stream_is_refused_without_a_device_call() {
        let (core, mut control, device, events, _guard) = staging_rig();
        let calls = device.calls().len();
        book_value(&mut control, &core, 7, "radio.rx.c0.frequency_hz", frequency(2.4e9), None);
        let refused = events_of(&events, kinds::COMMAND_REJECTED);
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].payload["action"], 7, "the refusal names the Action");
        assert_eq!(refused[0].payload["kind"], "update_parameter");
        let reason = refused[0].payload["reason"].as_str().unwrap();
        assert!(reason.starts_with("UR-26: RM-21:") && reason.contains("streaming"), "{reason}");
        assert_eq!(device.calls().len(), calls, "no device call");
        assert!(lock(&core.streams).stream(stream_key(Dir::Rx, 0)).configs.is_empty());
        // After a `Stop` and a start the snapshot still holds the value the Run began with.
        let begun = core.description.defaults()[&key("radio.rx.c0.frequency_hz")].clone();
        book_stop(&mut control, &core, 8);
        book_start(&mut control, &core, 9, None);
        assert_eq!(snapshots(&core).len(), 1);
        assert_eq!(
            snapshots(&core)[0],
            match begun {
                Value::Scalar(Scalar::Num(value)) => value.get(),
                other => panic!("{other:?}"),
            }
        );
    }

    #[test]
    fn rm_21_a_module_s_value_the_description_does_not_take_is_refused_without_a_device_call() {
        // An Action booked here has passed no control-path `coerce`, as a Module's has not (RS-17).
        let (core, mut control, device, events, _guard) = staging_rig();
        book_stop(&mut control, &core, 1);
        let calls = device.calls().len();
        book_value(&mut control, &core, 2, "radio.rx.c0.frequency_hz", frequency(1.0e13), None);
        let refused = events_of(&events, kinds::COMMAND_REJECTED);
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].payload["action"], 2);
        let reason = refused[0].payload["reason"].as_str().unwrap();
        assert!(reason.starts_with("UR-26: RM-21: radio.rx.c0.frequency_hz"), "{reason}");
        assert_eq!(device.calls().len(), calls, "no device call");
        book_start(&mut control, &core, 3, None);
        let begun = match core.description.defaults()[&key("radio.rx.c0.frequency_hz")] {
            Value::Scalar(Scalar::Num(value)) => value.get(),
            ref other => panic!("{other:?}"),
        };
        assert_eq!(snapshots(&core), [begun]);
    }

    #[test]
    fn ur_26_the_last_value_before_a_start_is_the_one_it_snapshots_and_a_second_stop_leaves_it() {
        let (core, mut control, _device, events, _guard) = staging_rig();
        book_stop(&mut control, &core, 1);
        book_value(&mut control, &core, 2, "radio.rx.c0.frequency_hz", frequency(2.0e9), None);
        book_value(&mut control, &core, 3, "radio.rx.c0.frequency_hz", frequency(3.0e9), None);
        book_start(&mut control, &core, 4, None);
        // `Stop`, a value, `Stop`, `start_rx`: the second Stop clears nothing.
        book_stop(&mut control, &core, 5);
        book_value(&mut control, &core, 6, "radio.rx.c0.frequency_hz", frequency(4.0e9), None);
        book_stop(&mut control, &core, 7);
        book_start(&mut control, &core, 8, None);
        // `Stop`, `start_rx` with nothing staged: the previous value is the configuration of record.
        book_stop(&mut control, &core, 9);
        book_start(&mut control, &core, 10, None);
        assert!(events_of(&events, kinds::COMMAND_REJECTED).is_empty());
        // Each snapshot is its own copy: the first is not changed by the later values.
        assert_eq!(snapshots(&core), [3.0e9, 4.0e9, 4.0e9]);
    }

    #[test]
    fn rx1_ur_26_start_rx_takes_radio_rx_samples() {
        // RM-12, RM-21, RM-25: `start_rx` takes `radio.rx.samples` (an Int of at least 1) as the bound of the segment it begins; another param, a bad value, or a start of a streaming stream is
        // refused naming the Action, with the line unchanged; a bound the line cannot represent is RM-25's refusal; a start while a bounded segment runs is accepted behind its bound.
        let (core, mut control, _device, events, _guard) = staging_rig();
        let samples = |value: Value| BTreeMap::from([(ezsdr_kernel::spec::Key::parse(ezsdr_radio::RX_SAMPLES).unwrap(), value)]);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let items = |core: &Core| lock(&core.streams).line(stream_key(Dir::Rx, 0)).unwrap().items.clone();
        let reasons = |events: &Arc<ezsdr_kernel::event::EventCollector>| {
            events_of(events, kinds::COMMAND_REJECTED)
                .into_iter()
                .map(|event| (event.payload["action"].clone(), event.payload["kind"].clone(), event.payload["reason"].as_str().unwrap().to_owned()))
                .collect::<Vec<_>>()
        };
        // S5d: the Run's own segment has no bound, so it is streaming: refused with RM-21, the line unchanged.
        book_start_with(&mut control, &core, 1, None, samples(Value::from(100_000)));
        let told = reasons(&events);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].2.starts_with("UR-26: RM-21:"), "{told:?}");
        assert!(items(&core).is_empty() && snapshots(&core).is_empty());
        book_stop(&mut control, &core, 2);
        let line = items(&core).len();
        // The refusals: each names its Action, kind `command`, RM-12's words; none changes the line.
        let radio_now = ezsdr_kernel::spec::Key::parse("radio.now").unwrap();
        let unknown = BTreeMap::from([(radio_now.clone(), Value::from(1))]);
        let mixed = BTreeMap::from([(radio_now, Value::from(1)), (ezsdr_kernel::spec::Key::parse(ezsdr_radio::RX_SAMPLES).unwrap(), Value::from(0))]);
        let nowhere = Some(AbsoluteDeadline::new(TimePoint::new(ClockDomainId::local(12_345), 0)));
        book_start_with(&mut control, &core, 3, None, samples(Value::from(0)));
        book_start_with(&mut control, &core, 4, None, unknown);
        book_start_with(&mut control, &core, 5, None, mixed.clone());
        // X2: a bad instant with a bad bound names the params first.
        let mut bad = Vec::new();
        control.book(Dispatched::new(
            ActionId(6),
            Action::Command {
                target: crate::provider::test_support::target_of(&core.rx_id),
                ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
                verb: ezsdr_kernel::spec::Ident::parse("start_rx").unwrap(),
                params: samples(Value::from(0)),
                at: nowhere,
            },
            Some(core.rx_id.clone()),
        ));
        bad.extend(reasons(&events));
        let want = [
            (3, "UR-26: RM-12: start_rx radio.rx.samples must be an Int of at least 1"),
            (4, "UR-26: RM-12: start_rx takes no param radio.now"),
            (5, "UR-26: RM-12: start_rx takes no param radio.now"),
            (6, "UR-26: RM-12: start_rx radio.rx.samples must be an Int of at least 1"),
        ];
        assert_eq!(
            bad.iter().map(|(action, kind, reason)| (action.as_u64().unwrap(), kind.as_str().unwrap(), reason.as_str())).collect::<Vec<_>>(),
            want.map(|(id, reason)| (id, "command", reason)),
            "{bad:?}"
        );
        assert_eq!(items(&core).len(), line, "a refused start leaves the line unchanged");
        assert!(snapshots(&core).is_empty());
        // X1: a bound the line cannot represent is RM-25's refusal, with no snapshot.
        book_start_with(&mut control, &core, 7, None, samples(Value::from(i64::MAX)));
        let told = reasons(&events);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!((told[0].0.clone(), told[0].1.as_str().unwrap(), told[0].2.starts_with("RM-25:")), (serde_json::json!(7), "command", true), "{told:?}");
        assert_eq!(items(&core).len(), line);
        assert!(snapshots(&core).is_empty());
        assert!(lock(&core.streams).stream(stream_key(Dir::Rx, 0)).configs.is_empty(), "a start the line did not book keeps no configuration");
        // S17: the bound is the item's; the snapshot is kept.
        book_start_with(&mut control, &core, 8, None, samples(Value::from(4_999)));
        assert!(events_of(&events, kinds::COMMAND_REJECTED).is_empty());
        let a = items(&core).into_iter().find(|item| matches!(item.kind, Kind::Start { .. })).expect("the start");
        assert_eq!(a.kind, Kind::Start { bound: Some(4_999) });
        assert_eq!(snapshots(&core).len(), 1);
        // S5: a start while the bounded segment runs is accepted and floored at its bound.
        let bound_end = lock(&core.streams).line(stream_key(Dir::Rx, 0)).unwrap().bound_end().expect("a bounded segment is last");
        book_start(&mut control, &core, 9, Some(core.now()));
        assert!(events_of(&events, kinds::COMMAND_REJECTED).is_empty(), "a start behind a bounded segment is accepted");
        let b = items(&core).into_iter().filter(|item| matches!(item.kind, Kind::Start { .. })).nth(1).expect("the second start");
        assert_eq!((b.kind, b.e), (Kind::Start { bound: None }, bound_end.max(ms(0))));
    }

    #[test]
    fn ur_26_a_value_after_a_booked_start_is_refused_even_before_its_instant() {
        let (core, mut control, _device, events, _guard) = staging_rig();
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book_stop(&mut control, &core, 1);
        book_start(&mut control, &core, 2, Some(ms(50)));
        book_value(&mut control, &core, 3, "radio.rx.c0.frequency_hz", frequency(2.4e9), None);
        assert_eq!(events_of(&events, kinds::COMMAND_REJECTED).len(), 1, "the start is booked, so the value would be lost silently");
        assert_ne!(snapshots(&core)[0], 2.4e9);
    }

    #[test]
    fn ur_26_a_stop_after_a_booked_future_start_does_not_make_the_stream_stopped() {
        // The line replayed in the order the commands take effect: the start at +1 s still begins its segment with its snapshot, so the value after
        // the second `Stop` is refused; an arrival-order flag would accept it while every sample came at the old value.
        let (core, mut control, device, events, _guard) = staging_rig();
        let begun = snapshots_default(&core);
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book_stop(&mut control, &core, 1);
        book_start(&mut control, &core, 2, Some(ms(1_000)));
        book_stop(&mut control, &core, 3);
        let calls = device.calls().len();
        book_value(&mut control, &core, 4, "radio.rx.c0.frequency_hz", frequency(2.4e9), None);
        assert_eq!(events_of(&events, kinds::COMMAND_REJECTED).len(), 1);
        assert_eq!(device.calls().len(), calls);
        assert_eq!(snapshots(&core), [begun]);
        // The plan: the start still begins its segment at +1 s.
        let plan = plan_of(&core, Dir::Rx);
        assert!(
            plan.iter().any(|planned| planned.segment.by == Some(2) && planned.segment.origin >= ms(1_000)),
            "{:?}",
            plan.iter().map(|planned| (planned.segment.origin, planned.segment.by)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn ur_26_a_start_of_a_streaming_stream_is_refused_with_the_start_s_id_and_leaves_the_line_unchanged() {
        // RM-21: the Run begins streaming, so a first `start_rx` is refused, naming the Action with kind `command`; after a `Stop` a start booked ahead
        // (+1 s) counts as streaming too, so a second one at +200 ms is refused and the line keeps the first (its instant is never revised).
        let (core, mut control, _device, events, _guard) = staging_rig();
        let ms = |n: i64| core.ticks(n * 1_000_000);
        book_start(&mut control, &core, 5, None);
        let refused = events_of(&events, kinds::COMMAND_REJECTED);
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!((refused[0].payload["kind"].as_str(), &refused[0].payload["action"]), (Some("command"), &serde_json::json!(5)));
        let reason = refused[0].payload["reason"].as_str().unwrap();
        assert!(reason.starts_with("UR-26: RM-21:") && reason.contains("without radio.rx.samples") && reason.contains("Stop"), "{reason}");
        assert!(snapshots(&core).is_empty() && lock(&core.streams).stream(stream_key(Dir::Rx, 0)).configs.is_empty(), "a refused start leaves no snapshot");
        book_stop(&mut control, &core, 6);
        book_start(&mut control, &core, 7, Some(ms(1_000)));
        book_start(&mut control, &core, 8, Some(ms(200)));
        let refused = events_of(&events, kinds::COMMAND_REJECTED);
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!(refused[0].payload["action"], 8);
        let starts: Vec<u64> = lock(&core.streams).line(stream_key(Dir::Rx, 0)).unwrap().items.iter().filter(|item| matches!(item.kind, Kind::Start { .. })).map(|item| item.seq).collect();
        assert_eq!(starts.len(), 1, "the line holds the first start alone");
        let plan = plan_of(&core, Dir::Rx);
        assert_eq!(plan.iter().filter_map(|planned| planned.segment.by).collect::<Vec<_>>(), starts, "only the first start is in the plan");
        assert!(plan.iter().any(|planned| planned.segment.by == Some(starts[0]) && planned.segment.origin >= ms(1_000)));
        assert_eq!(snapshots(&core).len(), 1);
    }

    #[test]
    fn ur_25_a_booking_the_line_cannot_represent_is_refused_with_the_start_s_id() {
        // RM-25: a start whose origin overflows the tick range is refused at its booking and the refusal names the Action, so the submit reply (EA-11)
        // can match it; the line keeps no item for it.
        let (core, mut control, _device, events, _guard) = staging_rig();
        book_stop(&mut control, &core, 1);
        book_start(&mut control, &core, 2, Some(i64::MAX));
        let refused = events_of(&events, kinds::COMMAND_REJECTED);
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!((refused[0].payload["kind"].as_str(), &refused[0].payload["action"]), (Some("command"), &serde_json::json!(2)));
        assert!(refused[0].payload["reason"].as_str().unwrap().starts_with("RM-25:"));
        assert_eq!(lock(&core.streams).line(stream_key(Dir::Rx, 0)).unwrap().items.iter().filter(|item| matches!(item.kind, Kind::Start { .. })).count(), 0);
        assert!(lock(&core.streams).stream(stream_key(Dir::Rx, 0)).configs.is_empty(), "a start the line refused keeps no configuration");
    }

    fn snapshots_default(core: &Core) -> f64 {
        match core.description.defaults()[&key("radio.rx.c0.frequency_hz")] {
            Value::Scalar(Scalar::Num(value)) => value.get(),
            ref other => panic!("{other:?}"),
        }
    }

    #[test]
    fn ur_26_a_staged_value_with_an_instant_or_another_target_is_refused_and_the_instance_is_accepted() {
        let (core, mut control, _device, events, _guard) = staging_rig();
        book_stop(&mut control, &core, 1);
        book_value(&mut control, &core, 2, "radio.rx.c0.frequency_hz", frequency(2.0e9), Some(core.ticks(5_000_000)));
        let other = ResourceId::parse("elsewhere").unwrap();
        control.book(Dispatched::new(
            ActionId(3),
            Action::UpdateParameter {
                target: crate::provider::test_support::target_of(&other),
                key: key("radio.rx.c0.frequency_hz"),
                value: frequency(2.0e9),
                class: ezsdr_kernel::module_api::UpdateClass::Cold,
                at: None,
            },
            Some(other),
        ));
        let refused = events_of(&events, kinds::COMMAND_REJECTED);
        assert_eq!(refused.len(), 2);
        assert!(refused[0].payload["reason"].as_str().unwrap().contains("instant"));
        assert_eq!(refused[1].payload["reason"], "UR-26: the target is not this device");
        // The instance's node accepts and a stream's node is refused (RM-21).
        for (id, node) in [(4, core.rx_id.clone()), (5, core.id.clone())] {
            control.book(Dispatched::new(
                ActionId(id),
                Action::UpdateParameter {
                    target: crate::provider::test_support::target_of(&node),
                    key: key("radio.rx.c0.frequency_hz"),
                    value: frequency(2.0e9 + id as f64),
                    class: ezsdr_kernel::module_api::UpdateClass::Cold,
                    at: None,
                },
                Some(node),
            ));
        }
        let refused = events_of(&events, kinds::COMMAND_REJECTED);
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].payload["reason"].as_str().unwrap().starts_with("UR-26: RM-21: a channel's setting is addressed to the radio, not to a stream"), "{refused:?}");
        book_start(&mut control, &core, 6, None);
        assert_eq!(snapshots(&core), [2.0e9 + 5.0], "the later value, the refused ones kept nothing");
    }

    #[test]
    fn ur_26_a_peer_stream_s_state_does_not_matter_and_an_instance_stop_stops_both() {
        // S5 on the layout (two receive streams, c0 in stream 0 and c1 in stream 1): after a `Stop` of stream 0 only c0's value is accepted, and
        // stream 1's line takes nothing; a `Stop` of the instance makes c1's value acceptable as well.
        let device = Arc::new(crate::device::FakeDevice::new(crate::device::FakeConfig { clock: crate::ClockMode::Manual, ..crate::device::FakeConfig::default() }));
        let links = vec![vec![Arc::new(NoLink) as Arc<dyn DataLink>], vec![Arc::new(NoLink) as Arc<dyn DataLink>]];
        let (core, time, events) = crate::provider::test_support::rig_on_description_links(device.clone(), links, BTreeMap::new(), layout_description());
        let _guard = hold(&core, &time, &device);
        let mut config = core.description.defaults();
        config.insert(key("radio.rx.c0.stream"), Value::from(0));
        config.insert(key("radio.rx.c1.stream"), Value::from(1));
        let start = Start { t0: 0, rx: vec![Some((Channels::first(0).with(0), 200)), Some((Channels::first(0).with(1), 200))], tx: vec![None; core.description.stream_count(Dir::Tx)] };
        let mut control = Control::new(core.clone(), Arc::new(NoActions), config, vec![false], start);
        let calls = device.calls().len();
        control.book(Dispatched::new(
            ActionId(1),
            Action::Stop { target: Some(crate::provider::test_support::target_of(&ResourceId::parse("usrp/rx/s0").unwrap())) },
            Some(ResourceId::parse("usrp/rx/s0").unwrap()),
        ));
        book_value(&mut control, &core, 2, "radio.rx.c0.frequency_hz", frequency(2.0e9), None);
        book_value(&mut control, &core, 3, "radio.rx.c1.frequency_hz", frequency(2.0e9), None);
        let refused = events_of(&events, kinds::COMMAND_REJECTED);
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!(refused[0].payload["action"], 3, "stream 1 is streaming");
        assert_eq!(lock(&core.streams).line(stream_key(Dir::Rx, 1)).unwrap().items.len(), 0, "stream 1's line took nothing");
        assert_eq!(device.calls().len(), calls, "no device call for either value");
        control.book(Dispatched::new(ActionId(4), Action::Stop { target: Some(crate::provider::test_support::target_of(&core.id)) }, Some(core.id.clone())));
        book_value(&mut control, &core, 5, "radio.rx.c1.frequency_hz", frequency(2.0e9), None);
        assert!(events_of(&events, kinds::COMMAND_REJECTED).is_empty(), "the instance's Stop stopped stream 1 too");
    }

    // ------------------------------------------------------------ note 47 stage 4, part (b) b2: transmit values (RM-21, UR-26)

    /// Four transmit samples, the one waveform the transmit tests book.
    fn four_samples() -> Vec<u8> {
        [(0.25f32, 0.0f32), (0.5, 0.0), (0.75, 0.0), (1.0, 0.0)].iter().flat_map(|(re, im)| [re.to_le_bytes(), im.to_le_bytes()].concat()).collect()
    }

    /// Transmit stream 0's clock and its input (the four samples), with `control` on transmit only.
    fn tx_rig() -> (Arc<Core>, Control, Arc<ezsdr_kernel::time::ManualTimeAuthority>, Arc<ezsdr_kernel::event::EventCollector>) {
        let bytes = four_samples();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let (core, _device, time, events) = crate::provider::test_support::rig_with_inputs(BTreeMap::from([(hash, Arc::<[u8]>::from(bytes))]));
        let control = control(&core, &[Dir::Tx]);
        (core, control, time, events)
    }

    /// Books a burst of the four samples at sample `start` of transmit stream 0's clock.
    fn book_tx_burst(control: &mut Control, core: &Core, id: u64, start: i64, repeat: bool, late_policy: ezsdr_kernel::stream::LatePolicy) {
        control.book(tx_burst_dispatch(core, id, start, repeat, late_policy, false));
    }

    /// The burst of `book_tx_burst` as the Kernel dispatches it: untimed (RS-19) when `untimed`.
    fn tx_burst_dispatch(core: &Core, id: u64, start: i64, repeat: bool, late_policy: ezsdr_kernel::stream::LatePolicy, untimed: bool) -> Dispatched {
        let bytes = four_samples();
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
        let waveform =
            ezsdr_kernel::manifest::ingest_input(ezsdr_kernel::spec::Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let clock = tx_clock(core);
        let at = AbsoluteDeadline::new(TimePoint::new(clock.domain, start));
        let action =
            Action::TxBurst { target: crate::provider::test_support::target_of(&core.tx_id), waveform: waveform.into(), repeat, at, requested_at: None, late_policy, metadata: BTreeMap::new() };
        if untimed { Dispatched::new_untimed(ActionId(id), action, Some(core.tx_id.clone())) } else { Dispatched::new(ActionId(id), action, Some(core.tx_id.clone())) }
    }

    fn tx_frequency(settings: &ColdConfig) -> f64 {
        match settings.base.get(&key("radio.tx.c0.frequency_hz")) {
            Some(Value::Scalar(Scalar::Num(value))) => value.get(),
            other => panic!("no transmit frequency in the snapshot: {other:?}"),
        }
    }

    const TX_FREQUENCY: &str = "radio.tx.c0.frequency_hz";

    #[test]
    fn ur_21_a_value_while_a_burst_is_booked_is_refused_with_its_action_id() {
        // S2: a burst booked for the future keeps its stream busy to its end; the value is refused with its own Action id.
        let (core, mut control, _time, events) = tx_rig();
        book_tx_burst(&mut control, &core, 1, 10_000, false, ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag);
        book_value(&mut control, &core, 2, TX_FREQUENCY, frequency(2.4e9), None);
        let refused = events_of(&events, kinds::COMMAND_REJECTED);
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!((refused[0].payload["kind"].as_str(), &refused[0].payload["action"]), (Some("update_parameter"), &serde_json::json!(2)));
        assert!(refused[0].payload["reason"].as_str().unwrap().starts_with("UR-26: RM-21:"), "{refused:?}");
    }

    #[test]
    fn ur_21_a_value_after_the_hand_over_and_before_the_end_is_refused() {
        // F2 (#79): the burst's reservation and hand-over do not free the stream; only its booked end does.
        let (core, mut control, _time, events) = tx_rig();
        book_tx_burst(&mut control, &core, 1, 10_000, false, ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag);
        next_booking(&core).expect("the burst is handed over at booking");
        book_value(&mut control, &core, 2, TX_FREQUENCY, frequency(2.4e9), None);
        assert_eq!(events_of(&events, kinds::COMMAND_REJECTED).len(), 1, "a value after the hand-over is refused until the burst's end");
    }

    #[test]
    fn ur_23_a_value_at_the_exclusive_end_of_a_burst_is_accepted() {
        // S5: one sample before the exclusive end is refused, the end itself is accepted.
        let (core, mut control, time, events) = tx_rig();
        book_tx_burst(&mut control, &core, 1, 10_000, false, ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag);
        let end = tx_clock(&core).instant(10_004);
        time.advance_to(core.at(end - 1)).unwrap();
        book_value(&mut control, &core, 2, TX_FREQUENCY, frequency(2.4e9), None);
        assert_eq!(events_of(&events, kinds::COMMAND_REJECTED).len(), 1, "one sample before the end is refused");
        time.advance_to(core.at(end)).unwrap();
        book_value(&mut control, &core, 3, TX_FREQUENCY, frequency(2.5e9), None);
        assert!(events_of(&events, kinds::COMMAND_REJECTED).is_empty(), "at the exclusive end the value is accepted");
    }

    #[test]
    fn ur_25_the_last_value_before_a_burst_is_the_one_it_plays() {
        // S4: the last value before the burst is the one it snapshots, with the stream's generation; a value after the booking is refused.
        let (core, mut control, _time, events) = tx_rig();
        book_value(&mut control, &core, 1, TX_FREQUENCY, frequency(2.0e9), None);
        book_value(&mut control, &core, 2, TX_FREQUENCY, frequency(3.0e9), None);
        book_tx_burst(&mut control, &core, 3, 10_000, false, ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag);
        book_value(&mut control, &core, 4, TX_FREQUENCY, frequency(4.0e9), None);
        let refused = events_of(&events, kinds::COMMAND_REJECTED);
        assert_eq!(refused.iter().map(|event| event.payload["action"].clone()).collect::<Vec<_>>(), [serde_json::json!(4)]);
        let held = next_booking(&core).expect("the burst is handed over");
        assert_eq!(tx_frequency(&held.settings), 3.0e9);
        assert_eq!(held.settings.generation, Some(2), "two accepted values, the burst takes the generation of its booking");
    }

    #[test]
    fn ur_23_a_value_is_taken_only_after_a_stopped_repeat_s_in_flight_window() {
        // S3: a repeat keeps the stream busy; a `Stop` at `s` leaves it busy until the first sample at or after `s + tx_in_flight`, plus five (RM-16), and a value at that bound is taken.
        let (core, mut control, time, events) = tx_rig();
        book_tx_burst(&mut control, &core, 1, 10_000, true, ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag);
        book_value(&mut control, &core, 2, TX_FREQUENCY, frequency(2.4e9), None);
        assert_eq!(events_of(&events, kinds::COMMAND_REJECTED).len(), 1, "a value while the repeat plays is refused");
        let stop = core.ticks(5_000_000);
        time.advance_to(core.at(stop)).unwrap();
        control.book(Dispatched::new(ActionId(3), Action::Stop { target: Some(crate::provider::test_support::target_of(&core.tx_id)) }, Some(core.tx_id.clone())));
        let clock = tx_clock(&core);
        let bound = clock.instant(clock.at_or_after(stop + core.tx_in_flight()) + 5);
        time.advance_to(core.at(bound - 1)).unwrap();
        book_value(&mut control, &core, 4, TX_FREQUENCY, frequency(2.5e9), None);
        assert_eq!(events_of(&events, kinds::COMMAND_REJECTED).len(), 1, "one tick before the bound is refused");
        time.advance_to(core.at(bound)).unwrap();
        book_value(&mut control, &core, 5, TX_FREQUENCY, frequency(2.6e9), None);
        assert!(events_of(&events, kinds::COMMAND_REJECTED).is_empty(), "at the bound the value is taken");
    }

    #[test]
    fn ur_23_a_provider_stop_ends_a_repeat_at_its_in_flight_window() {
        // RM-16, VH-2: `Provider::stop` (the stream ends at `at`) bounds the repeat as a `Stop` does.
        let (core, mut control, time, events) = tx_rig();
        book_tx_burst(&mut control, &core, 1, 10_000, true, ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag);
        let stop = core.ticks(5_000_000);
        time.advance_to(core.at(stop)).unwrap();
        crate::provider::test_support::end_streams(&core, stop, false, false);
        let clock = tx_clock(&core);
        let bound = clock.instant(clock.at_or_after(stop + core.tx_in_flight()) + 5);
        time.advance_to(core.at(bound - 1)).unwrap();
        book_value(&mut control, &core, 2, TX_FREQUENCY, frequency(2.4e9), None);
        assert_eq!(events_of(&events, kinds::COMMAND_REJECTED).len(), 1, "one tick before the bound is refused");
        time.advance_to(core.at(bound)).unwrap();
        book_value(&mut control, &core, 3, TX_FREQUENCY, frequency(2.5e9), None);
        assert!(events_of(&events, kinds::COMMAND_REJECTED).is_empty(), "at the bound the value is taken");
    }

    #[test]
    fn ur_21_a_burst_dropped_at_booking_is_not_booked() {
        // S-book (P4): a booking its late policy drops occupies no span. At 10 ms the device lead
        // ends at 12 000: the burst at 11 999 is late and would span [11 999, 12 004), so the
        // burst at 12 002, on time at receipt, is accepted.
        let (core, mut control, time, events) = tx_rig();
        time.advance_to(core.at(core.ticks(10_000_000))).unwrap();
        book_tx_burst(&mut control, &core, 1, 11_999, false, ezsdr_kernel::stream::LatePolicy::DropAndFlag);
        assert!(next_booking(&core).is_none(), "the dropped burst is not handed over");
        book_value(&mut control, &core, 3, TX_FREQUENCY, frequency(2.5e9), None);
        assert!(events_of(&events, kinds::COMMAND_REJECTED).is_empty(), "a dropped burst leaves the stream unbooked: the value is taken");
        book_tx_burst(&mut control, &core, 2, 12_002, false, ezsdr_kernel::stream::LatePolicy::DropAndFlag);
        assert!(events_of(&events, kinds::COMMAND_REJECTED).is_empty(), "a dropped burst occupies no span");
        assert!(next_booking(&core).is_some(), "the on-time burst is handed over");
    }

    #[test]
    fn ur_21_a_value_is_judged_by_a_booking_time_move() {
        // R2, S2: a burst the booking moves (SendAsap, the device is late at 15 ms) keeps the stream busy to its moved end, not its requested one.
        let (core, mut control, time, events) = tx_rig();
        time.advance_to(core.at(core.ticks(15_000_000))).unwrap();
        book_tx_burst(&mut control, &core, 1, 10_000, false, ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag);
        let held = next_booking(&core).expect("the moved burst is handed over at booking");
        assert!(held.k > 10_004, "the booking moved the burst past its requested end: {}", held.k);
        let end = tx_clock(&core).instant(held.k + 4);
        time.advance_to(core.at(end - 1)).unwrap();
        book_value(&mut control, &core, 2, TX_FREQUENCY, frequency(2.4e9), None);
        assert_eq!(events_of(&events, kinds::COMMAND_REJECTED).len(), 1, "one sample before the moved end is refused");
        time.advance_to(core.at(end)).unwrap();
        book_value(&mut control, &core, 3, TX_FREQUENCY, frequency(2.5e9), None);
        assert!(events_of(&events, kinds::COMMAND_REJECTED).is_empty(), "at the moved end the value is accepted");
    }

    #[test]
    fn ur_27_the_clock_lost_row_is_booked_before_the_event_is_emitted() {
        // UR-27: a Policy that ends the Run on `CLOCK_LOST` must find the `clock_lost` row in the Manifest, so the row is booked first. The probe sits between the two statements:
        // the row is there and the event is not yet delivered. One-line wrong change: the two statements swapped: the probe sees the event and no row.
        use crate::bundle::test_leaf::RecSpy;
        let leaf = RecSpy::new("a", crate::host::HostClock::manual(), 200_000_000, ezsdr_kernel::module_api::Fidelity::NONE, 2, 2);
        leaf.set_ref_locked(Ok(Some(false)));
        let (core, _time, events) = crate::provider::test_support::rig_on_bundle(Arc::new(crate::Bundle::new(vec![leaf.clone()]).unwrap()));
        let mut control = control(&core, &[]);
        control.watch[0].monitored = true;
        let _drive = core.device.host().drive();
        let seen = Arc::new(std::sync::Mutex::new(None));
        let (probed, probe_core, probe_events) = (seen.clone(), core.clone(), events.clone());
        crate::provider::test_support::probe(&core, "clock_lost_row_booked", move |_| {
            let rows = lock(&probe_core.rec).timing.iter().filter(|row| row["what"] == "clock_lost").count();
            *probed.lock().unwrap() = Some((rows, events_of(&probe_events, kinds::CLOCK_LOST).len()));
        });
        control.check_device(0);
        assert_eq!(*seen.lock().unwrap(), Some((1, 0)), "at the probe: one row, no event yet");
        assert_eq!(events_of(&events, kinds::CLOCK_LOST).len(), 1, "the event follows the row");
    }

    #[test]
    fn ur_29_time_reads_failing_for_a_second_publish_the_loss_with_the_failing_device() {
        // UR-29, UR-2: the time read is device 0's, and the loss published after a second of failed reads names the device the failed read named (never none).
        use crate::bundle::test_leaf::RecSpy;
        let leaf = RecSpy::new("a", crate::host::HostClock::manual(), 200_000_000, ezsdr_kernel::module_api::Fidelity::NONE, 2, 2);
        let (core, _time, _events) = crate::provider::test_support::rig_on_bundle(Arc::new(crate::Bundle::new(vec![leaf.clone()]).unwrap()));
        let mut control = control(&core, &[]);
        let _drive = core.device.host().drive();
        for _ in 0..2 {
            leaf.fail_next("time_now", DeviceError { lost: false, message: "a read failed".to_owned(), device: None, reached: true });
        }
        control.check_device(0);
        assert!(!core.is_lost(), "one failed read is not a loss");
        core.device.host().sleep(FAILING_FOR);
        control.check_device(0);
        assert!(core.is_lost(), "reads that failed for a second are a loss");
        assert_eq!(*core.lost_device.lock().unwrap(), Some(Some(0)), "the loss names the device whose read failed");
    }

    // ------------------------------------------------------------ UR-14: the poll of N devices

    type PollSpy = Arc<crate::bundle::test_leaf::RecSpy>;
    use crate::bundle::test_leaf::TimedLog;

    /// A rig of `monitored.len()` spy leaves `d0`, `d1`, … on one manual clock with one timestamped log of their calls, a Core on their `Bundle` and uhd-control over it. The test thread is a participant of the clock
    /// (`_driver`), so the clock stands still except where `step` moves it. A manual clock runs at real speed until a participant holds it, so its reading when the rig is built is not 0: `origin` is the reading at which
    /// the poll began, and the instants a test reads are relative to it, exact whatever real time the build took.
    struct PollRig {
        leaves: Vec<PollSpy>,
        core: Arc<Core>,
        control: Control,
        events: Arc<ezsdr_kernel::event::EventCollector>,
        log: TimedLog,
        origin: Wall,
        _driver: crate::host::Driver,
    }

    fn poll_rig(monitored: &[bool]) -> PollRig {
        use crate::bundle::test_leaf::RecSpy;
        let clock = crate::host::HostClock::manual();
        let driver = clock.drive();
        let leaves: Vec<PollSpy> = (0..monitored.len()).map(|i| RecSpy::new(&format!("d{i}"), clock.clone(), 200_000_000, ezsdr_kernel::module_api::Fidelity::NONE, 2, 2)).collect();
        let bundle = Arc::new(crate::Bundle::new(leaves.iter().map(|leaf| leaf.clone() as Arc<dyn Device>).collect()).unwrap());
        let log: TimedLog = Arc::new(std::sync::Mutex::new(Vec::new()));
        leaves.iter().for_each(|leaf| leaf.share_timed_log(log.clone()));
        let (core, _time, events) = crate::provider::test_support::rig_on_bundle(bundle);
        let mut control = control_monitoring(&core, &[], monitored.to_vec());
        control.begin_poll();
        PollRig { leaves, core, control, events, log, origin: clock.now(), _driver: driver }
    }

    impl PollRig {
        /// One step of the poll: the clock moves by `by_ms` and the poll takes its turn.
        fn step(&mut self, by_ms: u64) {
            self.core.device.host().advance_for_test(Wall::from_millis(by_ms));
            self.control.poll();
        }

        /// The `(instant in ms, device and call)` of every `ref_locked` and `time_now` read, in order.
        fn reads(&self) -> Vec<(u128, String)> {
            reads_in(&self.log).into_iter().map(|(at, line)| ((at - self.origin).as_millis(), line)).collect()
        }
    }

    /// The clock reading and the line of every `ref_locked` and `time_now` call in `log`, in order.
    fn reads_in(log: &TimedLog) -> Vec<(Wall, String)> {
        lock_std(log).iter().filter(|(_, line)| line.ends_with("ref_locked") || line.ends_with("time_now")).cloned().collect()
    }

    fn lock_std<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn poller_due_instants() {
        // UR-14: one device's turn every `CHECK / N` (first due one period after the start), in rotation; a loop that wakes late gets one turn, never the turns it missed. One-line wrong change: the period
        // `CHECK` at every N, a catch-up burst, a cursor that stays, or a turn before the first period has passed.
        let ms = Wall::from_millis;
        let mut one = Poller::new(ms(100), 1);
        assert_eq!(one.due(ms(599)), None, "N = 1: not before 500 ms after the start");
        assert_eq!(one.due(ms(600)), Some(0));
        assert_eq!(one.due(ms(1_099)), None);
        assert_eq!(one.due(ms(1_100)), Some(0));

        let mut two = Poller::new(ms(0), 2);
        let turns: Vec<_> = (1..=8).filter_map(|step| two.due(ms(step * 250)).map(|device| (step * 250, device))).collect();
        assert_eq!(turns, [(250, 0), (500, 1), (750, 0), (1_000, 1), (1_250, 0), (1_500, 1), (1_750, 0), (2_000, 1)], "N = 2: a device every 250 ms in rotation");
        assert_eq!(two.due(ms(2_100)), None);

        let mut three = Poller::new(ms(0), 3);
        assert_eq!(three.due(ms(165)), None);
        let turns: Vec<_> = (1..=7).filter_map(|step| three.due(ms(step * 167)).map(|device| (device, step))).collect();
        assert_eq!(turns, [(0, 1), (1, 2), (2, 3), (0, 4), (1, 5), (2, 6), (0, 7)], "N = 3: device 2's turn is the third period, then the rotation wraps");

        let mut late = Poller::new(ms(0), 2);
        assert_eq!(late.due(ms(250 + 3 * 250)), Some(0), "a wake 3 periods late is one turn");
        assert_eq!(late.due(ms(250 + 3 * 250)), None, "and not a second at the same instant");
        assert_eq!(late.due(ms(1_000 + 249)), None, "the next is a period after the late one");
        assert_eq!(late.due(ms(1_000 + 250)), Some(1), "and the rotation went on");
    }

    #[test]
    fn ur_27_the_poll_alternates_devices_each_every_500_ms() {
        // UR-27, UR-14: at N = 2 one device is read every 250 ms, device 0 at 250, 750, ..., device 1 at 500, 1000, ...; each device's reference before its own time, and never both in one turn. One-line wrong change: device 0
        // polled every turn (`let polled = 0`), both every turn, or the period left at 500 ms.
        let mut rig = poll_rig(&[true, true]);
        for _ in 0..8 {
            rig.step(250);
        }
        let expected: Vec<(u128, String)> = [(250, 0), (500, 1), (750, 0), (1_000, 1), (1_250, 0), (1_500, 1), (1_750, 0), (2_000, 1)]
            .into_iter()
            .flat_map(|(at, device)| [(at, format!("d{device} ref_locked")), (at, format!("d{device} time_now"))])
            .collect();
        assert_eq!(rig.reads(), expected);
    }

    #[test]
    fn ur_27_n1_polls_every_500_ms_as_before() {
        // UR-27: one device is read every 500 ms from the start, as before the Bundle: the turn's period is `CHECK / N`, N = 1.
        let mut rig = poll_rig(&[true]);
        for _ in 0..8 {
            rig.step(250);
        }
        let expected: Vec<(u128, String)> = [500, 1_000, 1_500, 2_000].into_iter().flat_map(|at| [(at, "d0 ref_locked".to_owned()), (at, "d0 time_now".to_owned())]).collect();
        assert_eq!(rig.reads(), expected);
    }

    #[test]
    fn ur_14_the_first_turn_is_one_period_after_run_begins() {
        // UR-14: uhd-control built long before it runs (the other owners start between) takes its first turn exactly one period after `run` begins: not at once because the period since its construction has passed, and not
        // later. The clock stands still (this thread and the loop are busy) except while both wait, so the instants are exact; every wait is a count of that clock, and the observations are taken before any assertion so that a
        // loop that never polls fails here and does not hang. One-line wrong change: the poller begun in `Control::new` only, or never.
        // The verdict is on the manual clock; the real-time bound only stops a control thread that spins while busy (the clock then stands still) from hanging the suite.
        crate::provider::test_support::bounded("the first turn of the poll", Wall::from_secs(30), || {
            let rig = poll_rig(&[true]);
            let host = rig.core.device.host();
            host.advance_for_test(Wall::from_secs(10));
            let (core, log) = (rig.core.clone(), rig.log.clone());
            let control = rig.control;
            let began = Arc::new(std::sync::Mutex::new(None));
            let handle = {
                let (began, host) = (began.clone(), host.clone());
                host.clone().spawn("uhd-control", move || {
                    *began.lock().unwrap() = Some(host.now());
                    control.run()
                })
            }
            .unwrap();
            host.sleep(Wall::from_millis(499));
            let early = reads_in(&log);
            let mut first = None;
            for _ in 0..2_000 {
                host.sleep(Wall::from_millis(1));
                if let Some((at, _)) = reads_in(&log).first() {
                    first = Some(*at);
                    break;
                }
            }
            lock(&core.streams).stop = Some((core.now(), ezsdr_kernel::module_api::StopMode::Orderly));
            for _ in 0..2_000 {
                if handle.is_finished() {
                    break;
                }
                host.sleep(Wall::from_millis(1));
            }
            assert!(handle.is_finished(), "uhd-control returns once the stop is booked");
            handle.join().unwrap();
            let began = began.lock().unwrap().expect("`run` began");
            assert!(early.is_empty(), "no read before a period has passed since `run` began: {early:?}");
            assert_eq!(first, Some(began + Wall::from_millis(500)), "the first read is one period after `run` began at {began:?}");
        });
    }

    fn clock_lost_rows(core: &Core) -> Vec<serde_json::Value> {
        lock(&core.rec).timing.iter().filter(|row| row["what"] == "clock_lost").cloned().collect()
    }

    #[test]
    fn ur_27_an_unlocked_device_1_is_one_clock_lost_naming_it() {
        // UR-27: device 1's reference unlocks from its first read: over 3 s exactly one `CLOCK_LOST` and one `clock_lost` row `{device: 1}`, the row booked before the event is emitted; device 0's reads never name it. One-line wrong
        // change: the row without `device`, the report repeated at every poll of device 1, or the event emitted before the row.
        let mut rig = poll_rig(&[true, true]);
        rig.leaves[1].set_ref_locked(Ok(Some(false)));
        let seen = Arc::new(std::sync::Mutex::new(None));
        let (probed, probe_core, probe_events) = (seen.clone(), rig.core.clone(), rig.events.clone());
        crate::provider::test_support::probe(&rig.core, "clock_lost_row_booked", move |_| {
            *probed.lock().unwrap() = Some((clock_lost_rows(&probe_core).len(), events_of(&probe_events, kinds::CLOCK_LOST).len()));
        });
        for _ in 0..12 {
            rig.step(250);
        }
        assert_eq!(*seen.lock().unwrap(), Some((1, 0)), "at the probe: the row is booked and the event is not yet emitted");
        assert_eq!(events_of(&rig.events, kinds::CLOCK_LOST).len(), 1, "one event over 3 s, device 1 read six times");
        let rows = clock_lost_rows(&rig.core);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["device"], 1);
        assert!(!rig.core.is_lost(), "an unlocked reference is not a loss of the device");
    }

    #[test]
    fn ur_27_each_device_loses_its_clock_once() {
        // UR-27: device 0 unlocks at once and device 1 a second later: two events and two rows, devices 0 and 1, each once however long the Run goes on. One-line wrong change: one `clock_lost` flag for the radio (device 1's
        // report swallowed by device 0's).
        let mut rig = poll_rig(&[true, true]);
        rig.leaves[0].set_ref_locked(Ok(Some(false)));
        for step in 0..16 {
            if step == 4 {
                rig.leaves[1].set_ref_locked(Ok(Some(false)));
            }
            rig.step(250);
        }
        assert_eq!(events_of(&rig.events, kinds::CLOCK_LOST).len(), 2);
        let devices: Vec<_> = clock_lost_rows(&rig.core).iter().map(|row| row["device"].clone()).collect();
        assert_eq!(devices, [0, 1]);
    }

    #[test]
    fn ur_27_a_chain_does_not_monitor_device_0_internal() {
        // UR-27: a device on its own 10 MHz (`internal`) is not monitored: its `ref_locked` is never read, whatever it would say, while the follower's is. One-line wrong change: every device monitored by device 0's setting, or
        // none by the follower's.
        let mut rig = poll_rig(&[false, true]);
        rig.leaves[0].set_ref_locked(Ok(Some(false)));
        for _ in 0..8 {
            rig.step(250);
        }
        assert!(events_of(&rig.events, kinds::CLOCK_LOST).is_empty());
        let reads = rig.reads();
        assert!(!reads.iter().any(|(_, line)| line == "d0 ref_locked"), "{reads:?}");
        assert_eq!(reads.iter().filter(|(_, line)| line == "d1 ref_locked").count(), 4, "{reads:?}");
        assert_eq!(reads.iter().filter(|(_, line)| line == "d0 time_now").count(), 4, "device 0's time is still read: {reads:?}");
    }

    #[test]
    fn ur_27_a_failed_reference_read_is_recorded_with_its_device() {
        // UR-27: a reference read that fails without a loss is recorded only, `ref_locked_failed {device, error}`, and the poll goes on to the device's time.
        let mut rig = poll_rig(&[true, true]);
        rig.leaves[1].fail_next("ref_locked", DeviceError { lost: false, message: "a read failed".to_owned(), device: None, reached: true });
        for _ in 0..2 {
            rig.step(250);
        }
        let rows: Vec<_> = lock(&rig.core.rec).timing.iter().filter(|row| row["what"] == "ref_locked_failed").cloned().collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!((rows[0]["device"].clone(), rows[0]["error"].clone()), (1.into(), "a read failed".into()));
        assert!(!rig.core.is_lost());
    }

    fn time_read_failed_devices(core: &Core) -> Vec<serde_json::Value> {
        lock(&core.rec).timing.iter().filter(|row| row["what"] == "time_read_failed").map(|row| row["device"].clone()).collect()
    }

    /// `n` reads of `leaf`'s time that fail without a loss, then its reads succeed.
    fn fail_time_reads(leaf: &PollSpy, n: usize) {
        (0..n).for_each(|_| leaf.fail_next("time_now", DeviceError { lost: false, message: "a read failed".to_owned(), device: None, reached: true }));
    }

    #[test]
    fn ur_29_device_0_successes_do_not_reset_device_1_failing_count() {
        // UR-29: device 1's time reads fail from its first read (500 ms) while device 0's succeed: no loss at its 1000 ms read (500 ms of failing), the loss at 1500 ms (1.0 s), naming device 1, with a `time_read_failed` row
        // `{device: 1}` per failed read; and the same run with one read that succeeds at 1000 ms: no loss through 3 s. One-line wrong change: the count shared by the radio (device 0's success at 750 clears it, so no loss at 1500), a loss at
        // 1250 ms or 1750 ms, or a row without `device`.
        let mut rig = poll_rig(&[false, false]);
        fail_time_reads(&rig.leaves[1], 10);
        for _ in 0..4 {
            rig.step(250);
        }
        assert!(!rig.core.is_lost(), "device 1 has failed for 500 ms at its second read, at 1000 ms");
        assert_eq!(time_read_failed_devices(&rig.core), [1, 1]);
        for _ in 0..2 {
            rig.step(250);
        }
        assert!(rig.core.is_lost(), "device 1's reads have failed for 1.0 s at 1500 ms");
        assert_eq!(*rig.core.lost_device.lock().unwrap(), Some(Some(1)));
        assert_eq!(events_of(&rig.events, ezsdr_kernel::event::EventKind::DEVICE_LOST).len(), 1);
        assert_eq!(time_read_failed_devices(&rig.core), [1, 1, 1]);

        // Recovery: device 1's second read succeeds, and its failures start a new count after it.
        let mut rig = poll_rig(&[false, false]);
        rig.leaves[1].fail_next("time_now", DeviceError { lost: false, message: "a read failed".to_owned(), device: None, reached: true });
        for _ in 0..12 {
            rig.step(250);
        }
        assert!(!rig.core.is_lost(), "one failed read and then reads that succeed: no loss through 3 s");
    }

    #[test]
    fn ur_29_a_success_resets_only_its_own_device() {
        // UR-29: device 1 fails for 0.5 s (one read at 500 ms), succeeds at 1000 ms and fails again from 1500 ms: no loss for the second failing run's first second, and at 2500 ms (1.0 s since 1500 ms) the loss. One-line wrong
        // change: the count not reset by the device's own success (the loss at 1500 ms, 1.0 s after the first failure).
        let mut rig = poll_rig(&[false, false]);
        rig.leaves[1].fail_next("time_now", DeviceError { lost: false, message: "a read failed".to_owned(), device: None, reached: true });
        for _ in 0..4 {
            rig.step(250);
        }
        assert!(!rig.core.is_lost());
        fail_time_reads(&rig.leaves[1], 10);
        for _ in 0..5 {
            rig.step(250);
        }
        assert!(!rig.core.is_lost(), "failing again since 1500 ms: 500 ms at 2000 ms, nothing at the 2250 ms turn of device 0");
        for _ in 0..4 {
            rig.step(250);
        }
        assert!(rig.core.is_lost(), "1.0 s after the second run began");
        assert_eq!(*rig.core.lost_device.lock().unwrap(), Some(Some(1)));
    }

    #[test]
    fn ur_29_the_clock_check_names_the_polled_device_at_n_3() {
        // UR-29, UR-14: at N = 3 a turn falls every 167 ms and device 2's is the third: its reads fail from its first turn (501 ms), and the loss at its third read (1503 ms) names device 2. One-line wrong change: a cursor
        // that wraps at 2, or a device named by the stream.
        let mut rig = poll_rig(&[false, false, false]);
        fail_time_reads(&rig.leaves[2], 10);
        for _ in 0..4 {
            rig.step(167);
        }
        assert_eq!(time_read_failed_devices(&rig.core), [2], "device 2's first turn is the third period");
        for _ in 0..4 {
            rig.step(167);
        }
        assert!(!rig.core.is_lost(), "device 2's second read, at 1002 ms, is 501 ms after its first");
        rig.step(167);
        assert!(rig.core.is_lost(), "its third read, at 1503 ms, is 1.0 s after the first");
        assert_eq!(*rig.core.lost_device.lock().unwrap(), Some(Some(2)));
    }

    /// Makes `rig`'s probe `name` publish a loss at its `nth` (0-based) call: another owner's publication at the poll's seam.
    fn publish_loss_at_probe(rig: &PollRig, name: &'static str, nth: usize, message: &'static str) {
        let (core, seen) = (rig.core.clone(), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
        crate::provider::test_support::probe(&rig.core, name, move |_| {
            if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == nth {
                core.device_lost(Some(0), message);
            }
        });
    }

    #[test]
    fn ur_29_a_loss_published_after_the_polls_check_makes_no_device_read() {
        // UR-29: the loss is published after `poll` checked `is_lost` and before its first read: the read is refused by the Bundle, no leaf is called, and the one loss is the other owner's. Twin: the
        // first turn, before any loss, reads both. One-line wrong change: no admission check (the read goes out on a dead link).
        let mut rig = poll_rig(&[true]);
        publish_loss_at_probe(&rig, "poll_device_begins", 1, "another owner");
        rig.step(500);
        let first = rig.reads();
        assert_eq!(first.iter().map(|(_, line)| line.as_str()).collect::<Vec<_>>(), ["d0 ref_locked", "d0 time_now"], "the twin: a turn before the loss reads both");
        rig.step(500);
        assert_eq!(rig.reads(), first, "the turn the loss came before made no read: {:?}", rig.leaves[0].log());
        assert_eq!(rig.leaves[0].log().iter().filter(|line| *line == "mark_lost").count(), 1);
        crate::provider::test_support::assert_one_device_lost(&rig.core, &rig.events, "device 0: another owner", Some(0));
    }

    #[test]
    fn ur_29_a_loss_published_between_the_polls_two_reads_makes_no_time_read() {
        // UR-29: the loss comes after the reference read and before the time read: that read is refused. One-line wrong change: `is_lost` re-checked at the top of `check_device` only (it passes the
        // first seam and fails this one).
        let mut rig = poll_rig(&[true]);
        publish_loss_at_probe(&rig, "poll_between_reads", 1, "another owner");
        rig.step(500);
        rig.step(500);
        let lines: Vec<String> = rig.reads().into_iter().map(|(_, line)| line).collect();
        assert_eq!(lines, ["d0 ref_locked", "d0 time_now", "d0 ref_locked"], "the second turn's reference read was made, its time read was not");
        crate::provider::test_support::assert_one_device_lost(&rig.core, &rig.events, "device 0: another owner", Some(0));
    }

    #[test]
    fn ur_29_an_unmonitored_device_s_time_read_after_a_published_loss_is_not_made() {
        // UR-29: an unmonitored device's turn is its time read alone; a loss published before it refuses it. One-line wrong change: the check inside the monitored branch only.
        let mut rig = poll_rig(&[false]);
        publish_loss_at_probe(&rig, "poll_device_begins", 1, "another owner");
        rig.step(500);
        rig.step(500);
        let lines: Vec<String> = rig.reads().into_iter().map(|(_, line)| line).collect();
        assert_eq!(lines, ["d0 time_now"], "the twin's read only");
        crate::provider::test_support::assert_one_device_lost(&rig.core, &rig.events, "device 0: another owner", Some(0));
    }

    #[test]
    fn ur_29_device_1_s_turn_after_device_0_s_lost_answer_makes_no_call_and_names_device_0() {
        // UR-29, D2: a leaf answers `lost` to a call of another owner, which has not published it yet; the poll's next turn (device 1's) is refused with that answer, publishes first, and the event and the
        // row name device 0 and its message, not device 1 or a generic text. One-line wrong change: a refusal stamped with the polled device, or one that carries the generic text.
        let mut rig = poll_rig(&[true, true]);
        rig.step(250);
        let first: Vec<String> = rig.reads().into_iter().map(|(_, line)| line).collect();
        assert_eq!(first, ["d0 ref_locked", "d0 time_now"], "the twin: device 0's turn");
        rig.leaves[0].fail_next("time_now", crate::DeviceError { lost: true, message: "d0 link down".to_owned(), device: None, reached: true });
        assert!(rig.core.device.time_now_of(0).unwrap_err().lost, "owner A's call: the Bundle is closed, nothing is published");
        assert!(!rig.core.is_lost());
        let reads = rig.reads();
        rig.leaves[0].clear();
        rig.leaves[1].clear();
        rig.step(250);
        assert_eq!(rig.reads(), reads, "device 1's turn made no read");
        assert_eq!(rig.leaves[1].log(), Vec::<String>::new(), "and no call of any kind on leaf 1");
        crate::provider::test_support::assert_one_device_lost(&rig.core, &rig.events, "device 0: d0 link down", Some(0));
    }

    #[test]
    fn ur_29_a_poll_during_a_paused_publication_is_refused_and_the_publication_goes_on() {
        // UR-29: the publication has closed the Bundle but not yet set the Provider's flag (it is parked in the probe); the poll, which still sees `is_lost` false, is refused, and publishing that refusal waits at the
        // gate for the parked publisher, whose waiting probe lets it go. One-line wrong change: the Bundle closed after the flag is stored (the poll's reads reach the leaf and it returns without ever waiting).
        use std::sync::mpsc::channel;
        let mut rig = poll_rig(&[true]);
        let (latched, parked) = channel::<()>();
        let (release, resume) = channel::<()>();
        let resume = std::sync::Mutex::new(resume);
        crate::provider::test_support::probe(&rig.core, "device_lost_admission_closed", move |_| {
            let _ = latched.send(());
            let _ = resume.lock().unwrap().recv();
        });
        /// Lets the parked publisher go when the test ends, however it ends.
        struct Release(std::sync::mpsc::Sender<()>);
        impl Drop for Release {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let guard = Release(release.clone());
        crate::provider::test_support::probe(&rig.core, "device_gate_waiting", move |_| {
            let _ = release.send(());
        });
        // The clock moves before the publisher exists: it is a participant, and the test clock cannot be advanced while another one is active.
        rig.core.device.host().advance_for_test(Wall::from_millis(500));
        let publisher = {
            let core = rig.core.clone();
            rig.core.device.host().spawn("publisher", move || core.device_lost(Some(0), "the publisher")).unwrap()
        };
        if parked.recv_timeout(Wall::from_secs(10)).is_err() {
            crate::provider::test_support::infra("the publisher did not park in the admission probe within 10 s");
            panic!("the publisher closed the Bundle and parked");
        }
        assert!(!rig.core.is_lost(), "the flag is not yet set");
        rig.control.poll();
        assert_eq!(rig.reads(), Vec::new(), "the poll was refused: no leaf read; the leaf's log: {:?}", rig.leaves[0].log());
        drop(guard);
        publisher.join().unwrap();
        crate::provider::test_support::assert_one_device_lost(&rig.core, &rig.events, "device 0: the publisher", Some(0));
    }
}
