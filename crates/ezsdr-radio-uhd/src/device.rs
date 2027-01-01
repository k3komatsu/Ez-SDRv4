//! The device boundary (UR-2): everything the Provider and the Authority do to a USRP
//! goes through [`Device`], whose ticks are master-clock ticks since the device's time
//! was set. [`FakeDevice`] is its wall-clock double (UR-33), constructed only by Rust
//! code (GZ-9).

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use ezsdr_kernel::module_api::Fidelity;

use crate::host::{ClockMode, HostClock};
#[path = "fake_replay.rs"]
pub(crate) mod fake_replay;
use crate::replay::{PlayOutcome, ReplayInfo, ReplayPlay, ReplayPoll, ReplayRecv, ReplayRole};
use fake_replay::ReplayState;
pub use fake_replay::{FakeReplayConfig, LeftPlaying, LeftRecording};

/// One complex `sc16` sample, UHD's `std::complex<int16_t>` (UR-2, UR-3): the host format of every stream is `sc16`, so no conversion runs between the host buffer and the wire.
pub type Iq = [i16; 2];

/// The FakeDevice's receive sample where nothing is transmitted (UR-33): the sample index modulo 65 536 as a wrapping `i16` on the real part, `0` on the imaginary.
pub fn idle_ramp(index: i64) -> Iq {
    [index.rem_euclid(65_536) as u16 as i16, 0]
}

/// UHD's `cpu_format` string of the host buffers, the pair of [`Iq`] (UR-3).
pub const HOST_CPU_FORMAT: &str = "sc16";
/// UHD's `otw_format` string, the wire (UR-3).
pub const OTW_FORMAT: &str = "sc16";

/// The bytes of one sample of a UHD format string, from UHD's table; anything else is a build error.
pub const fn cpu_format_bytes(format: &str) -> usize {
    match format.as_bytes() {
        b"sc16" => 4,
        b"fc32" => 8,
        _ => panic!("a cpu_format this module does not know"),
    }
}

// The element type and its format string are one pair: an edit of either alone does not build.
const _: () = assert!(std::mem::size_of::<Iq>() == cpu_format_bytes(HOST_CPU_FORMAT));

/// `Q` of a cf32 sample (hostmem's quantizer), for tests and the Fake's helpers.
pub fn iq_from_cf32(sample: [f32; 2]) -> Iq {
    [ezsdr_hostmem::quantize(sample[0]), ezsdr_hostmem::quantize(sample[1])]
}

/// `D` of a sample.
pub fn cf32_from_iq(sample: Iq) -> [f32; 2] {
    [ezsdr_hostmem::dequantize(sample[0]), ezsdr_hostmem::dequantize(sample[1])]
}

/// A stream direction (UR-2).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Dir {
    /// Receive.
    Rx,
    /// Transmit.
    Tx,
}

impl Dir {
    /// `rx` or `tx`, as the Radio Model's keys spell it.
    pub fn name(self) -> &'static str {
        match self {
            Dir::Rx => "rx",
            Dir::Tx => "tx",
        }
    }
}

impl From<ezsdr_kernel::stream::Direction> for Dir {
    /// The device direction of a Stream Contract direction (RM-29).
    fn from(direction: ezsdr_kernel::stream::Direction) -> Dir {
        match direction {
            ezsdr_kernel::stream::Direction::Rx => Dir::Rx,
            ezsdr_kernel::stream::Direction::Tx => Dir::Tx,
        }
    }
}

/// What to change on one channel; `None` leaves a setting alone (UR-2).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Settings {
    /// Sample rate in S/s.
    pub rate: Option<f64>,
    /// Centre frequency in Hz.
    pub freq: Option<f64>,
    /// Gain in dB.
    pub gain: Option<f64>,
    /// Antenna port.
    pub antenna: Option<String>,
}

/// What the device reports back after an untimed change (UR-2).
#[derive(Clone, PartialEq, Debug)]
pub struct Applied {
    /// The sample rate it runs at.
    pub rate: f64,
    /// The frequency it tuned to.
    pub freq: f64,
    /// The gain it applied.
    pub gain: f64,
    /// The antenna read back after a change that named one, untimed; `None` when the change
    /// named none or was timed (UR-2, design 33 D16).
    pub antenna: Option<String>,
}

/// A device call's failure; `lost` means the device is gone (UR-2, UR-29).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DeviceError {
    /// The device is gone.
    pub lost: bool,
    /// What happened.
    pub message: String,
    /// The index in the binding's `args` of the device whose call failed: `None` from a leaf, set by the [`Bundle`](crate::Bundle) on every error it returns (UR-2).
    pub device: Option<usize>,
    /// For a `lost` error: whether it comes from the call itself, after it was handed to the device (UR-29a). `false` for a loss refused before the call: the Provider's loss flag, the [`Bundle`](crate::Bundle)'s closed admission, a leaf's own check for a lost device. A command whose call did not reach the device is not one the device may hold. A failure that is not a loss (`DeviceError::failed`) says `true`; a Replay `send` that fails with `false` put nothing on the wire (UR-13d).
    pub reached: bool,
}

impl DeviceError {
    /// The loss a call is refused with before it is made (UR-29): nothing was handed to the device.
    pub fn lost_before_call() -> DeviceError {
        DeviceError { lost: true, message: "UR-29: the device is lost".to_owned(), device: None, reached: false }
    }

    /// A failure that does not mean the device is gone.
    pub fn failed(message: impl Into<String>) -> DeviceError {
        DeviceError { lost: false, message: message.into(), device: None, reached: true }
    }

    /// The same error, of a call refused before it was handed to the device.
    pub fn unsent(self) -> DeviceError {
        DeviceError { reached: false, ..self }
    }
}

impl fmt::Display for DeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// The answer of a Replay method on a device without the block (UR-2b): a refusal, not a loss.
pub(crate) fn no_replay() -> DeviceError {
    DeviceError::failed("the device's FPGA image has no Replay block (selector tx_replay or rx_replay)")
}

/// One `rx_recv` outcome (UR-2; UHD's receive metadata codes, spec 18 §2).
#[derive(Clone, PartialEq, Debug)]
pub enum RxRecv {
    /// Samples, one vector per channel, all of one length ≥ 1.
    Samples {
        /// The device tick of the first sample.
        first_tick: i64,
        /// Planar per channel.
        samples: Vec<Vec<Iq>>,
    },
    /// Samples were lost; `out_of_sequence` distinguishes a sequence error.
    Overflow {
        /// A sequence error, not an overrun.
        out_of_sequence: bool,
    },
    /// A timed command (a start) arrived late.
    LateCommand,
    /// The device discarded samples to keep the channels aligned.
    Alignment,
    /// A malformed packet.
    BadPacket,
    /// Nothing arrived within the timeout.
    Timeout,
    /// The call failed.
    Failed(DeviceError),
}

/// UHD's asynchronous transmit event codes (UR-2; spec 18 §2).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TxCode {
    /// A burst's end-of-burst was played.
    BurstAck,
    /// The device ran out of samples.
    Underflow,
    /// The device ran out of samples inside a packet.
    UnderflowInPacket,
    /// A sequence error.
    SeqError,
    /// A sequence error inside a burst.
    SeqErrorInBurst,
    /// A timed packet arrived late.
    TimeError,
    /// Any other code, raw.
    Other(i32),
}

/// One asynchronous transmit report (UR-2).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TxReport {
    /// What happened.
    pub code: TxCode,
    /// When, in device ticks, when the device says.
    pub tick: Option<i64>,
    /// Which channel.
    pub channel: usize,
}

/// The device boundary (UR-2). Object-safe and shared by the Provider's and the
/// Authority's threads. Streams are numbered from 0 in each direction (design 33 D5), and
/// the channels of a call are the device's own channel numbers of its current subdev spec.
pub trait Device: Send + Sync {
    /// Identity for the Manifest (UR-30).
    fn describe(&self) -> serde_json::Value;
    /// What a Run on this device may claim (UR-31).
    fn fidelity(&self) -> Fidelity;
    /// The master clock rate in whole hertz.
    fn master_clock_rate(&self) -> u64;
    /// Channels in one direction: the size of its current subdev spec. A failed read is the device's error, never a count of 0 (UR-2).
    fn channels(&self, dir: Dir) -> Result<usize, DeviceError>;
    /// UHD's name of the front end serving one channel, such as `UBX RX` (UR-5).
    fn front_end(&self, dir: Dir, chan: usize) -> Result<String, DeviceError>;
    /// The motherboard's serial, the identity of the device itself (UR-33; design 33 D5
    /// refuses a second binding of one serial).
    fn serial(&self) -> Result<String, DeviceError>;
    /// Selects a direction's front ends as UHD's subdev spec markup, e.g. `"A:0 B:0"`:
    /// after it, `channels` and `front_end` name that spec's channels, and that direction's
    /// open streamers are gone with the channel map UHD rebuilds (UR-2, UR-33). Called with
    /// no thread holding one of that direction's streamers.
    fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), DeviceError>;
    /// The rates one channel can run at, as UHD's `(start, stop, step)` ranges (UR-2).
    fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError>;
    /// Selects the 10 MHz and PPS sources, the clock source first (UR-7).
    fn set_sources(&self, clock: &str, time: &str) -> Result<(), DeviceError>;
    /// Sets the device's time to `ticks` master-clock ticks at once, cancelling a pending `set_time_next_pps` arm on a device that does (UR-2, UR-7).
    fn set_time_now(&self, ticks: i64) -> Result<(), DeviceError>;
    /// The device's current time in master-clock ticks: the value it was last set to (`set_time_now`, or an armed time at its PPS edge) plus the ticks since, so after a preset of
    /// `T` it reads `T` and more, not the ticks since the set.
    fn time_now(&self) -> Result<i64, DeviceError>;
    /// The device time, in master-clock ticks, latched at the last PPS edge (UR-2). A device with no such call answers with a `DeviceError` that is not a loss.
    fn time_last_pps(&self) -> Result<i64, DeviceError> {
        Err(DeviceError::failed("UR-2: time_last_pps is not on this device"))
    }
    /// Arms the device time that holds from the next PPS edge (UR-2); success promises the arming only. A device with no such call answers with a `DeviceError`
    /// that is not a loss.
    fn set_time_next_pps(&self, _ticks: i64) -> Result<(), DeviceError> {
        Err(DeviceError::failed("UR-2: set_time_next_pps is not on this device"))
    }
    /// Whether the reference is locked; `None` when the device has no such sensor.
    fn ref_locked(&self) -> Result<Option<bool>, DeviceError>;
    /// Whether one channel's LO is locked, UHD's `lo_locked` sensor; `None` when the board lists no such sensor (UR-42).
    fn lo_locked(&self, dir: Dir, chan: usize) -> Result<Option<bool>, DeviceError>;
    /// Applies settings to one channel now.
    fn apply(&self, dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError>;
    /// Opens receive stream `stream` for the device channels `channels` (UR-2, UR-3;
    /// design 33 D5's `uhd_stream_args_t.channel_list`).
    fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError>;
    /// A timed continuous start of receive stream `stream`.
    fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError>;
    /// Samples a receive packet of stream `stream` carries (UHD's `max_num_samps`); 0 when
    /// that streamer is not open or packets are not known (UR-25: a stop's delivery waits
    /// for the packet holding the cut).
    fn rx_packet_samples(&self, stream: usize) -> usize;
    /// Stops stream `stream`'s continuous stream.
    fn rx_stop(&self, stream: usize) -> Result<(), DeviceError>;
    /// Receives up to `n` samples per channel; `one_packet` returns after the first packet.
    fn rx_recv(&self, stream: usize, n: usize, timeout: Duration, one_packet: bool) -> RxRecv;
    /// Opens transmit stream `stream` for the device channels `channels`.
    fn tx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError>;
    /// Sends one buffer per channel of stream `stream`; returns the samples accepted per
    /// channel.
    fn tx_send(&self, stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: Duration) -> Result<usize, DeviceError>;
    /// Stream `stream`'s next asynchronous transmit report, if one arrives within the
    /// timeout; a call that fails is an error, not the absence of a report (UR-3).
    fn tx_async(&self, stream: usize, timeout: Duration) -> Result<Option<TxReport>, DeviceError>;
    /// Frees one stream's streamer if it is open; no-op when it is not (UR-33).
    fn rx_close(&self, stream: usize);
    /// Frees one stream's streamer if it is open; no-op when it is not (UR-33).
    fn tx_close(&self, stream: usize);
    /// Frees every streamer of both directions (UR-2, UR-16); called only when no thread
    /// holds one.
    fn close_streams(&self);
    /// UR-2b: opens the Replay block of this device, wires each port for `roles` (`roles[p]` is port `p`, the rest unused), and STOPs every port, in port order, before it returns.
    /// A second open takes the same roles. The default refuses: a device without a Replay block.
    fn replay_open(&self, _roles: &[ReplayRole]) -> Result<ReplayInfo, DeviceError> {
        Err(no_replay())
    }
    /// UR-2b: the radio of receive port `port` records `radio_samples` samples (counted before decimation) from device tick `at`.
    fn replay_rx_start(&self, _port: usize, _radio_samples: u64, _at: i64) -> Result<(), DeviceError> {
        Err(no_replay())
    }
    /// UR-2b: one packet of receive port `port`'s readout, waiting at most `timeout`.
    fn replay_recv(&self, _port: usize, _buf: &mut [Iq], _timeout: Duration) -> Result<ReplayRecv, DeviceError> {
        Err(no_replay())
    }
    /// UR-2b: an untimed STOP of the radio of receive port `port`, or with `None` of every receive port of every radio.
    fn replay_rx_stop(&self, _port: Option<usize>) -> Result<(), DeviceError> {
        Err(no_replay())
    }
    /// UR-2b: points the port's upload at `bytes` from `offset_bytes` and restarts its count.
    fn replay_record(&self, _port: usize, _offset_bytes: u64, _bytes: u64) -> Result<(), DeviceError> {
        Err(no_replay())
    }
    /// UR-2b: sends one chunk of the port's upload, waiting at most `timeout`; the count of samples taken, which may be short.
    fn replay_send(&self, _port: usize, _samples: &[Iq], _timeout: Duration) -> Result<usize, DeviceError> {
        Err(no_replay())
    }
    /// UR-2b: the bytes of the port's upload that have landed in memory.
    fn replay_fullness(&self, _port: usize) -> Result<u64, DeviceError> {
        Err(no_replay())
    }
    /// UR-2b: restarts the port's upload count (the clean-up after a failed or cancelled upload).
    fn replay_record_restart(&self, _port: usize) -> Result<(), DeviceError> {
        Err(no_replay())
    }
    /// UR-2b: queues one play command.
    fn replay_play(&self, _play: &ReplayPlay) -> Result<PlayOutcome, DeviceError> {
        Err(no_replay())
    }
    /// UR-2b: STOPs a port.
    fn replay_stop(&self, _port: usize) -> Result<(), DeviceError> {
        Err(no_replay())
    }
    /// UR-2b: drains the block's two report queues, play and record, without waiting.
    fn replay_poll(&self) -> Result<ReplayPoll, DeviceError> {
        Err(no_replay())
    }
    /// Everything else the Provider and the Authority read the host's time with (UR-2;
    /// spec 18 UR-33): the real clock, or a manual one a `FakeDevice` may be built with.
    fn host(&self) -> HostClock {
        real_host()
    }
    /// The Provider has found the device gone (UR-29): from now on neither the device
    /// nor its streamers are freed, since UHD's teardown of an unreachable X300 ends the
    /// process (design-notes §17, F4).
    fn mark_lost(&self);
    /// Puts the calling thread at a real-time priority, so that the transmit owner is not
    /// preempted while the device's buffer drains (UR-23). A refusal is an error the caller
    /// records and survives: it is not a loss of the device.
    fn raise_thread_priority(&self) -> Result<(), DeviceError>;
}

/// The one real host clock per process: `Device::host`'s default and a `ClockMode::Real`
/// `FakeDevice` share an origin, instead of measuring from their own creation — so a wrapper
/// that forgets to forward `host()` still reads the same axis (UR-2, UR-33).
pub(crate) fn real_host() -> HostClock {
    static REAL: std::sync::OnceLock<HostClock> = std::sync::OnceLock::new();
    REAL.get_or_init(HostClock::real).clone()
}

/// A tick as UHD's `(full_secs, frac_secs)` (UR-3, TM-20).
pub fn to_time_spec(tick: i64, mcr: u64) -> (i64, f64) {
    let rate = mcr as i64;
    (tick.div_euclid(rate), tick.rem_euclid(rate) as f64 / mcr as f64)
}

/// A time spec as a tick, rounding to nearest with ties away from zero; an overflow
/// is a `DeviceError` (UR-3, TM-20).
pub fn from_time_spec(full: i64, frac: f64, mcr: u64) -> Result<i64, DeviceError> {
    let overflow = || DeviceError::failed("UR-3: a time spec overflows the tick count");
    let fraction = (frac * mcr as f64).round();
    if !fraction.is_finite() || fraction.abs() > i64::MAX as f64 / 2.0 {
        return Err(overflow());
    }
    full.checked_mul(mcr as i64).and_then(|whole| whole.checked_add(fraction as i64)).ok_or_else(overflow)
}

/// UR-12 as Review L (P0-2) corrected it: the integer decimation `N = round(mcr /
/// rate)` that is one of UHD's decimations (`ezsdr_radio::x3xx::decimations`, design 33
/// D5), whose rate is `mcr / N` computed in `f64` — MockRadio's rule
/// (`Profile::decimation`), so every rate the profile advertises is one the Provider
/// accepts. `N` itself is exact whatever the `f64` rate's last bit: a SampleClock's
/// ratio is `N / 1` (K13's hazard was computing `N` by float division, not the rate).
pub fn decimation(mcr: u64, rate: f64) -> Option<u64> {
    ezsdr_radio::x3xx::decimation(mcr, rate)
}

// ---------------------------------------------------------------- the fake

/// A fault `FakeDevice` produces on command (UR-33). Instants are device time since
/// its time was set.
#[derive(Clone, Debug, PartialEq)]
pub enum FakeFault {
    /// An overrun: the receive stream skips the profile's `overflow_restart_gap_ns` (`x3xx::timing`) plus the wait the call that finds it was handed (RM-17: G + w, UR-33) and reports `Overflow`.
    Overflow(Duration),
    /// UHD's queued restart overtakes the stop (UR-17, UR-18): after an overrun (a scripted `Overflow` or a behind overflow), until a sample of its restart
    /// has been returned, the first `rx_stop` leaves the stream running from its restart, and the next `rx_stop` clears it, as does any stop once the
    /// restart's samples have flowed. A start issued while the stream survives is queued behind it. UHD posts the restart request asynchronously from inside
    /// the receive call and a stop is a synchronous post into the same action queue (`rfnoc_rx_streamer.cpp:131–150, 179–186`, `graph.cpp:573–622`): a stop
    /// queued before the radio's handler has posted its START is processed first and the START survives it; that stop's own post returns only on an empty,
    /// idle queue, so the START is already written when the next stop is issued, and the next stop clears it (`radio_rx_core.v:171–183`). The order is the knob's, scripted; the fake invents no timing for the
    /// race, which is INFERRED. Consumed once.
    RestartOvertakesStop,
    /// A sequence error: one block lost, reported `Overflow { out_of_sequence }`.
    SequenceError(Duration),
    /// An alignment error: one block lost, reported `Alignment`.
    Alignment(Duration),
    /// One block lost with no report.
    Jump(Duration),
    /// The block after this instant is delivered twice.
    Repeat(Duration),
    /// The first receive start is reported late.
    LateStart,
    /// `rx_recv` panics.
    RxPanic(Duration),
    /// `rx_recv` returns only `Timeout`.
    Silence(Duration),
    /// Every timed `tx_send` blocks forever.
    TxBlocks,
    /// Every `tx_send` takes this long before the device sees it.
    SlowSend(Duration),
    /// An asynchronous transmit report.
    TxReport(Duration, TxCode),
    /// Suppress every TX BurstAck, to exercise the bounded open-time flush.
    DropBurstAck,
    /// Suppress the BurstAck of the `nth` `tx_send` carrying samples (0-based, `ShortSend`'s ordinal), once: a lost report
    /// on a whole send (the recovery flush's retry, #75).
    DropAckOfSend(usize),
    /// Every call fails with `lost: true`.
    Lost(Duration),
    /// The `nth` (0-based) call of the named `Device` method — `"apply"`, `"rates"`, `"ref_locked"`, `"rx_open"`, `"rx_start"`, `"tx_open"`, `"time_now"`, `"time_last_pps"`, `"set_time_next_pps"` or a Replay method (`"replay_open"`, `"replay_rx_start"`, `"replay_recv"`, `"replay_rx_stop"`, `"replay_record"`, `"replay_send"`, `"replay_fullness"`, `"replay_record_restart"`, `"replay_play"`, `"replay_stop"`, `"replay_poll"`) — fails with
    /// `lost: true`, and so does every later call that checks for a lost device: the link is gone from that call on (UR-29).
    LostOnCall(&'static str, usize),
    /// `tx_async` fails from this instant on, with this `lost` (UR-28).
    TxAsyncFails(Duration, bool),
    /// `ref_locked` reports an unlocked reference.
    Unlocked(Duration),
    /// The first `reads` `lo_locked` reads of channel `chan` after each `apply` that sets `hz` report unlocked (`usize::MAX`: it never locks) (UR-33, UR-42).
    LoUnlocked {
        /// The direction.
        dir: Dir,
        /// The channel.
        chan: usize,
        /// The frequency applied.
        hz: f64,
        /// How many reads report unlocked.
        reads: usize,
    },
    /// `lo_locked` fails, not lost, while channel `chan` is at `hz`.
    LoReadFails(Dir, usize, f64),
    /// The `nth` untimed `apply` of the rate `claimed` (0-based) applies `applied`.
    WrongRate {
        /// The rate asked for.
        claimed: f64,
        /// The rate applied instead.
        applied: f64,
        /// Which occurrence.
        nth: usize,
    },
    /// Every receive `apply` of a frequency tunes this many Hz above it, and reads that back.
    RxTunesOff(f64),
    /// The clock steps back by this many ticks, once.
    StepBack(Duration, i64),
    /// From this device time on, `time_now` takes 5 ms before it reads (UR-7's 1 ms
    /// bracket rule).
    SlowTimeRead(Duration),
    /// The `nth` `tx_send` carrying samples (0-based) takes only its first half and
    /// returns their count, its end-of-burst not sent (UHD's `send` timing out part way;
    /// Review P, NB-1).
    ShortSend(usize),
    /// The same `tx_send` takes its first half (nothing of one sample), then fails without
    /// the device being lost (UHD failing after some packets went, which is not known to
    /// happen; Review Q, NB-Q1).
    FailSend(usize),
    /// The same `tx_send` takes nothing and returns 0 (UHD's `send` timing out on its first
    /// packet; Review Q, TG-Q2).
    StalledSend(usize),
    /// The first `n` calls of `set_time_next_pps` (0-based ordinals, not instants; a call that fails still counts, as for `LostOnCall`) apply one whole PPS edge later than
    /// they would although the call returned before that edge (UR-33). Stricter than the X300, whose acknowledged control write returns only after it landed (a resent write
    /// waits 1.0 s a try, `x300_fw_ctrl.cpp` `__poke32`): it stands for an ignored or delayed arm the host cannot see by the call's return.
    ArmLate(usize),
    /// No PPS reaches this device (UR-33): its `time_last_pps` never moves and no arm is stored, though `set_time_next_pps` still answers success, as a device with no
    /// incoming PPS does; its count keeps running.
    NoPps,
    /// This device's PPS edges come this many nanoseconds after the host clock's whole seconds (negative: before), for the latch, the arms and the count's changes alike
    /// (UR-33): an independent PPS source out of phase with the others. The offset is taken modulo one second, so every edge lies at or after the clock's origin and the
    /// state before the first edge is distinct from it.
    PpsOffset(i64),
    /// `set_sources` fails as the X300 does when its reference PLL does not lock within
    /// UHD's 30 s (`x300_mb_controller.cpp:243–255`), with UHD's own text.
    ReferenceDoesNotLock,
    /// The `nth` untimed `apply` that names the antenna `claimed` (0-based) makes the
    /// channel read that back as `applied` — a front end whose getter disagrees with its
    /// setter (UR-33; design 33 D16's read-back check).
    WrongAntenna {
        /// The antenna asked for.
        claimed: &'static str,
        /// The antenna the read-back reports instead.
        applied: &'static str,
    },
    /// From this device time on the link is dead but no call says the device is lost:
    /// control calls wait 100 ms and fail as UHD's `op_timeout` does (`UHD_ERROR_EXCEPT`,
    /// not lost), receives time out, sends take nothing (Review S, TG-S1).
    Unreachable(Duration),
    /// `time_now` fails, not lost, from the first device time for the second's length, and
    /// succeeds again after it (Review T, TG-T1).
    TimeReadFailsFor(Duration, Duration),
    /// From this device time on, every `ref_locked` fails, not lost, while the time reads
    /// succeed (Review T, NB-T1).
    RefLockedFails(Duration),
    /// The first `rx_open` is refused, once: an owner's open fails before any rate comparison
    /// (UR-25).
    RxOpenFails,
    /// The `nth` `tx_open` (0-based) is refused, once (UR-22 reopen failure).
    TxOpenFails(usize),
    /// The `nth` device `rates` read (0-based) reports a non-profile set, once (UR-13 post-open check).
    RatesMismatch(usize),
    /// The first receive `apply` is refused, once, whichever caller makes it: a configure after
    /// an open fails (UR-13).
    RxApplyFails,
    /// Every transmit `apply` that sets this frequency on this channel is refused, until the
    /// test stops the fake: a configure whose device refuses the value keeps refusing it (UR-21, M3).
    TxApplyRefused(usize, f64),
    /// The `n`th (0-based) `replay_send` of the device fails, not lost, and lands nothing (spec 18 UR-2b).
    ReplayUploadFails(usize),
    /// `replay_fullness` of this port reports one word fewer than has landed, once, when the whole upload has landed.
    ReplayUploadShort(usize),
    /// The `n`th (0-based) `replay_play` is answered `QueueFull` though the FIFO has room, and queues nothing: UHD's full-queue `op_failed` (U3).
    ReplayOpFailed(usize),
    /// The `n`th (0-based) `replay_play` is queued and then answered with a failed control response: UHD's `op_failed` that is no full queue (not a loss).
    ReplayPlayUnanswered(usize),
    /// The EOB ACK of the `n`th (0-based) `replay_play` the device accepted is never reported: a port whose Stop cannot be confirmed (R5).
    ReplayDropAckOfPlay(usize),
    /// The `n`th (0-based) `replay_send` lands half its words and returns the short count: not an error, the caller sends the rest (UR-3b).
    ReplaySendShort(usize),
    /// The `n`th (0-based) `replay_send` lands half its bytes and then the device is lost.
    ReplayUploadLost(usize),
    /// The first command of this port, if it has no EOB, finds the DRAM dry this long into its run: it is cut there with an UNDERFLOW while the commands behind it stay queued, and the radio is left with
    /// an `Untimed` DUC: the successor streams on arrival (R11; INFERRED, no bench measures it).
    ReplayDramUnderflow(usize, Duration),
    /// As `ReplayDramUnderflow`, for the port's `n`th (0-based) command without an EOB: the commands the arm's zero plays and an EOB close made do not count.
    ReplayDramUnderflowNth(usize, usize, Duration),
    /// The radio recording into this port overruns at output sample `m` of its command: it stops there with one record report (once). Never the port's first command since the open, which is the arm's.
    ReplayRecordOverrun(usize, u64),
    /// The first `n` output samples (whole words) that radios put into this port after the open are lost: each record lacks its head, until `n` is used up (bench 2026-12-23: after a process was killed while it recorded).
    ReplayRecordHeadLoss(usize, u64),
    /// An untimed STOP of the radio `(slot, front end)` does nothing.
    ReplayRadioStopIgnored(usize, usize),
    /// The `n`th (0-based) `replay_recv` of the device loses the packet it would have returned and answers `Sequence`.
    ReplayRecvSequence(usize),
    /// The `n`th (0-based) `replay_recv` answers `Timeout` after its wait, whatever has arrived.
    ReplayRecvTimeout(usize),
    /// The `n`th (0-based) `replay_recv`'s packet, if it carries a time, carries one tick more.
    ReplayRecvWrongTime(usize),
    /// The `n`th (0-based) `replay_recv` finds the device lost.
    ReplayRecvLost(usize),
    /// Every `replay_rx_start` above decimation 1 decimates by half as much as the channel's rate says.
    ReplayHalfDecimation,
}

/// How [`FakeDevice`] behaves (UR-33).
#[derive(Clone, Debug)]
pub struct FakeConfig {
    /// Integer hertz.
    pub master_clock_rate: u64,
    /// How fast the fake's clock runs against the host's, in parts per million.
    pub drift_ppm: f64,
    /// The wall time an untimed `apply` takes.
    pub apply_delay: Duration,
    /// The loopback's delay in receive samples.
    pub loopback_delay_samples: i64,
    /// The scripted faults.
    pub faults: Vec<FakeFault>,
    /// One board per slot, each direction (at most two slots), the name without ` RX` or
    /// ` TX`, such as `UBX` or `CBX-120`; a Basic/LF board has its own front ends (UR-33).
    pub front_ends: Vec<&'static str>,
    /// The motherboard's serial (UR-33; design 33 D5 tells two bindings of one apart). The
    /// default is one value per `FakeDevice`, so two devices of a test binary never look
    /// like one device (UR-33).
    pub serial: String,
    /// Whether `rates` reports UHD's pre-chain answer `[(1.0, 1.0, 0.0)]` for a channel no
    /// streamer has opened yet (INFERRED, design 33 D5; BP0 measures the hardware), instead
    /// of the profile's rate grid.
    pub rates_before_open: bool,
    /// How long after its last sample a receive packet reaches `rx_recv` (the host's
    /// delivery; the bench's orderly stops put it at 2–4 ms, INFERRED; Review N, T1).
    pub rx_latency: Duration,
    /// The samples of one receive packet (UHD's samples per packet; 1 996 on the bench's
    /// X300 at MTU 9000); `None` makes a whole request one packet.
    pub rx_packet: Option<usize>,
    /// Whether its host clock is the real one or a manual one (spec 18 UR-33, plan 30 §4.4).
    pub clock: ClockMode,
    /// The Replay block of the device (spec 18 UR-2b); `None`: none, and every Replay call is refused.
    pub replay: Option<FakeReplayConfig>,
}

impl Default for FakeConfig {
    fn default() -> Self {
        // UR-33: one serial per instance, so that two default `FakeDevice`s of one test
        // binary are two devices (a test binary's tests run in parallel; design 33 D5
        // refuses a second binding of one live serial).
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let serial = format!("FAKE{:07}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        FakeConfig {
            master_clock_rate: 200_000_000,
            drift_ppm: 0.0,
            apply_delay: Duration::ZERO,
            loopback_delay_samples: 0,
            faults: Vec::new(),
            front_ends: vec!["UBX", "UBX"],
            serial,
            rates_before_open: false,
            rx_latency: Duration::ZERO,
            rx_packet: None,
            clock: ClockMode::Real,
            replay: None,
        }
    }
}

#[derive(Clone, Debug)]
struct Channel {
    rate: f64,
    freq: f64,
    gain: f64,
    antenna: String,
    /// `lo_locked` reads since the last `apply` of a frequency.
    lo_reads: usize,
}

impl Channel {
    /// A front end's settings before anything is applied (UR-33).
    fn default_of(dir: Dir) -> Channel {
        Channel { rate: 1_000_000.0, freq: 1_000_000_000.0, gain: 0.0, antenna: if dir == Dir::Rx { "RX2" } else { "TX/RX" }.to_owned(), lo_reads: 0 }
    }
}

/// The front ends UHD's front end numbers name on a board in `dir` (UR-33): a receive-side
/// Basic/LF board has `0` and `1`, its transmit side (`db_basic_and_lf.hpp`'s `rx_frontends`
/// and `tx_frontends`) and every other board one front end `0` per direction.
fn board_front_ends(board: &str, dir: Dir) -> Vec<u32> {
    let basic_rx = board.starts_with("BasicRX") || board.starts_with("LFRX");
    let basic_tx = board.starts_with("BasicTX") || board.starts_with("LFTX");
    match dir {
        Dir::Rx if basic_rx => vec![0, 1],
        Dir::Rx if basic_tx => Vec::new(),
        Dir::Tx if basic_tx => vec![0],
        Dir::Tx if basic_rx => Vec::new(),
        _ => vec![0],
    }
}

/// The front end table of a fake whose boards are `front_ends` (UR-33): every `(slot, front
/// end)` pair of its boards, in slot order.
fn table_of(front_ends: &[&'static str], dir: Dir) -> Vec<(usize, u32)> {
    front_ends.iter().enumerate().flat_map(|(slot, board)| board_front_ends(board, dir).into_iter().map(move |fe| (slot, fe))).collect()
}

/// UHD's name of the front end `fe` of `board` in `dir` (UR-33): `<board> RX` or
/// `<board> TX` as the boards whose drivers name their subtree so (`db_ubx.cpp:562`,
/// `db_sbx_common.cpp:154`), and `BasicRX (0)` for a Basic/LF board, whose name carries the
/// front end's number (`db_basic_and_lf.cpp:101-111`).
fn front_end_name(board: &str, dir: Dir, fe: u32) -> String {
    let basic = ["BasicRX", "LFRX", "BasicTX", "LFTX"].iter().any(|prefix| board.starts_with(prefix));
    if basic { format!("{board} ({fe})") } else { format!("{board} {}", if dir == Dir::Rx { "RX" } else { "TX" }) }
}

/// One open receive streamer of the fake (UR-33): its own channel list and its own stream
/// state, as UHD's streamers have.
struct RxStreamer {
    /// The device channels it was opened for, each an index into the direction's current
    /// subdev spec.
    channels: Vec<usize>,
    next: Option<i64>,
    /// The running stream's root ticks a sample, fixed when it starts.
    ratio: i64,
    /// A stopped stream's end: its samples before it are still delivered (the device's
    /// in-flight tail), ahead of the next stream's.
    end: Option<i64>,
    /// A start issued while a stopped stream's tail is still being delivered: its origin and its ticks a sample.
    then: Option<(i64, i64)>,
    /// The pending restart of an overrun whose START UHD has queued and no sample of which has been returned.
    restart: bool,
    /// A stop left the restart running.
    survivor: bool,
    /// Where the running stream's packets begin: its start (UHD's packets are the
    /// stream's, not a request's; Review O, N-2).
    origin: i64,
    /// The tick the latest start's exact-zero head runs to (UR-33, MR-35): its start, or an overrun's restart, plus `rx_fill_samples` samples.
    head_until: i64,
    late: Option<i64>,
    last: Option<i64>,
}

impl RxStreamer {
    fn new(channels: Vec<usize>) -> RxStreamer {
        RxStreamer { channels, next: None, ratio: 1, end: None, then: None, restart: false, survivor: false, origin: 0, head_until: 0, late: None, last: None }
    }

    /// A start at tick `at` with `ratio` ticks a sample: the packets begin there and so does the head.
    fn begin(&mut self, at: i64, ratio: i64) {
        self.next = Some(at);
        self.origin = at;
        self.ratio = ratio;
        self.head_until = rx_head_until(at, ratio);
    }
}

/// UR-33, MR-35: the tick the head of a receive start (or an overrun restart) at `at` runs to. The decimation is the master-clock ticks a sample.
fn rx_head_until(at: i64, ratio: i64) -> i64 {
    at + ezsdr_radio::x3xx::rx_fill_samples(ratio as u64) as i64 * ratio
}

/// An overrun's restart (RM-17, UR-33) and the tick its head runs to: `gap_ticks` after `from` (the stream's next sample for a scripted overrun, the device's now for a reader far behind), rounded up to a
/// whole sample from `next`. `None` when any of it is past the range of a tick count, so that the caller refuses the call before it changes the stream.
fn overflow_restart(next: i64, from: i64, gap_ticks: i64, ratio: i64) -> Option<(i64, i64)> {
    let whole_samples = from.checked_add(gap_ticks)?.checked_sub(next)?.checked_add(ratio - 1)? / ratio;
    let restart = next.checked_add(whole_samples.checked_mul(ratio)?)?;
    let head = restart.checked_add((ezsdr_radio::x3xx::rx_fill_samples(ratio as u64) as i64).checked_mul(ratio)?)?;
    Some((restart, head))
}

/// One chain's DDC (receive) or DUC (transmit) frequency state in the fake (UR-33): every change
/// it has made, and the DUC's last header time. The chain belongs to the front end, not to a
/// streamer, so closing a streamer does not reset it.
struct Dsp {
    /// The value before the first entry of `log`.
    initial: f64,
    /// Each change of the value, `(tick, frequency)`: an untimed write at the time it was made.
    log: Vec<(i64, f64)>,
    /// Last DUC header time, retained across streamer close/reopen (F7).
    tx_header: Option<i64>,
    tx_header_stale: bool,
}

impl Dsp {
    fn new(initial: f64) -> Dsp {
        Dsp { initial, log: Vec::new(), tx_header: None, tx_header_stale: false }
    }
}

/// The chain of `dir`'s channel `chan`, made on first use (its front end under the spec now).
fn dsp_of(st: &mut Fake, dir: Dir, chan: usize) -> Option<&mut Dsp> {
    let dest = *st.spec[dir as usize].get(chan)?;
    let initial = st.settings[dir as usize].get(chan).map_or(0.0, |channel| channel.freq);
    Some(st.dsp.entry((dir as usize, dest)).or_insert_with(|| Dsp::new(initial)))
}

/// The frequency channel `chan`'s chain has at tick `t`, from what it has taken so far.
fn freq_of(st: &Fake, dir: Dir, chan: usize, t: i64) -> f64 {
    let current = st.settings[dir as usize].get(chan).map_or(0.0, |channel| channel.freq);
    let Some(dest) = st.spec[dir as usize].get(chan) else { return current };
    let Some(chain) = st.dsp.get(&(dir as usize, *dest)) else { return current };
    chain.log.iter().rev().find(|(tick, _)| *tick <= t).map_or(chain.initial, |(_, freq)| *freq)
}

/// The frequency of `dir`'s channel `chan` over ticks `(from, to]` when no change falls inside
/// them, so that a block of samples need not look it up one by one.
fn freq_constant(st: &Fake, dir: Dir, chan: usize, from: i64, to: i64) -> Option<f64> {
    let dest = st.spec[dir as usize].get(chan)?;
    match st.dsp.get(&(dir as usize, *dest)) {
        None => st.settings[dir as usize].get(chan).map(|channel| channel.freq),
        Some(chain) if chain.log.iter().any(|(tick, _)| *tick > from && *tick <= to) => None,
        Some(_) => Some(freq_of(st, dir, chan, from)),
    }
}

/// A transmit streamer goes: its channels' header goes stale and its drain waits for the stream's next open (UR-33).
fn retire_tx(st: &mut Fake, stream: usize) {
    if let Some(old) = st.tx.remove(&stream) {
        stale_tx_header(st, &old.channels);
        if let Some(drain) = old.radio.drain {
            st.tx_drains.insert(stream, drain);
        }
    }
}

/// An untimed STOP of one receive stream: what the radio already produced is still delivered, a start that has not begun is cancelled.
fn stop_streamer(streamer: &mut RxStreamer, now: i64) {
    streamer.restart = false;
    streamer.survivor = false;
    streamer.then = None;
    match streamer.next {
        Some(next) if next < now => streamer.end = Some(streamer.end.map_or(now, |end| end.min(now))),
        _ => {
            streamer.next = None;
            streamer.end = None;
        }
    }
}

/// A closed streamer's start that has not reached its origin stays queued on each of its channels
/// (`Fake::orphans`).
fn orphan_queued_start(st: &mut Fake, old: Option<RxStreamer>, now: i64) {
    let Some(old) = old else { return };
    // A start behind a stopped stream's unread tail is queued too (`then`).
    let queued = old.next.filter(|at| *at == old.origin && *at >= now).map(|at| (at, old.ratio)).or(old.then.filter(|(at, _)| *at >= now));
    if let Some(start) = queued {
        for chan in old.channels {
            st.orphans.insert(chan, start);
        }
    }
}

fn stale_tx_header(st: &mut Fake, channels: &[usize]) {
    for chan in channels {
        if let Some(chain) = dsp_of(st, Dir::Tx, *chan) {
            chain.tx_header_stale |= chain.tx_header.is_some();
        }
    }
}

fn clear_tx_header(st: &mut Fake, channels: &[usize]) {
    for chan in channels {
        if let Some(chain) = dsp_of(st, Dir::Tx, *chan) {
            chain.tx_header = None;
            chain.tx_header_stale = false;
        }
    }
}

/// The DUC consumes input packets and their EOBs before the downstream radio sees them.
struct Duc {
    burst: bool,
    has_time: bool,
    time: Option<i64>,
    /// A one-sample EOB can be lost by the X3x0 DUC, leaving its next timed header ignored.
    eob_lost: bool,
}

impl Duc {
    fn packet(&mut self, at: Option<i64>, sob: bool, eob: bool, n: usize, ratio: i64, stale_header: Option<i64>) -> DucPacket {
        let was_burst = self.burst;
        let ignored_header = self.eob_lost;
        let radio_time = if ignored_header {
            None
        } else if was_burst {
            self.time
        } else {
            at
        };
        let lost_eob = eob && n == 1 && (sob || !was_burst);

        if ignored_header {
            if sob {
                self.has_time = false;
                self.time = None;
            }
        } else if !self.burst {
            self.burst = true;
            self.has_time = radio_time.is_some();
            self.time = radio_time.map(|t| t.max(stale_header.unwrap_or(t)));
        }

        let logical_start = self.time;
        let timed = self.has_time && n > 0;
        if timed {
            self.time = logical_start.map(|t| t.saturating_add(n as i64 * ratio));
        }
        if at.is_none() {
            self.has_time = false;
            self.time = None;
        }
        if lost_eob {
            self.eob_lost = true;
        } else if eob {
            self.burst = false;
            self.has_time = false;
            self.time = None;
            self.eob_lost = false;
        }

        DucPacket { radio_time, logical_start, timed, stamped: at.is_some(), was_burst, ignored_header, lost_eob, clear_header: eob && !lost_eob && at.is_none(), n, ratio, sob, eob }
    }
}

/// One open transmit streamer of the fake (UR-33): the DUC and downstream radio have
/// independent state; the radio owns UHD's per-stream asynchronous report queue.
struct TxStreamer {
    channels: Vec<usize>,
    duc: Duc,
    radio: Radio,
}

struct DucPacket {
    radio_time: Option<i64>,
    logical_start: Option<i64>,
    timed: bool,
    /// The packet's own timestamp; `radio_time` of a continuation is the DUC's residual time, not this.
    stamped: bool,
    was_burst: bool,
    ignored_header: bool,
    lost_eob: bool,
    clear_header: bool,
    n: usize,
    ratio: i64,
    sob: bool,
    eob: bool,
}

struct Radio {
    cursor: i64,
    active: bool,
    /// What the device burst's later packets do after its first packet was faulted (UR-33).
    burst: Burst,
    /// Samples of the current device burst, summed over every packet the host sent for it, refused or dropped ones included (UR-33): the DUC
    /// consumes them before the radio applies packet policy. It is the transmitted count unless a fault dropped packets, which can only raise it
    /// (INFERRED for the hardware: the bench measured no faulted burst).
    burst_samples: i64,
    /// Ticks before which an idle timed SOB is refused: [`Radio::short_gap`] samples past a closed device burst of at most 32 samples (as
    /// `burst_samples` counts them), three past a longer one (UR-22, UR-33).
    short_until: Option<i64>,
    /// The master clock rate, for the gap in samples of a stream's rate.
    mcr: i64,
    /// Whether the current device burst's SOB was accepted. Only an accepted burst's dropped close arms the guard (UR-33).
    accepted: bool,
    /// The current device burst's head was dropped late, so the DUC keeps consuming its later packets, which drain too (UR-33). Cleared by an SOB and by the burst's EOB.
    late: bool,
    /// What the radio has dropped late and the DUC is still consuming, if anything (UR-33).
    drain: Option<Drain>,
    reports: VecDeque<TxReport>,
}

/// Dropped packets the DUC consumes at one sample per `ratio` ticks (UR-33): `end` is the tick its samples reach, `samples`, `packets` (sends) and `bursts` (device bursts
/// closed by their EOB) how many it has taken since the drain began.
#[derive(Clone, Copy)]
struct Drain {
    end: i64,
    samples: i64,
    packets: i64,
    bursts: i64,
}

/// A device burst's fault state (UR-33). `Armed` is an open first packet of fewer than `OPEN_FAULT_BELOW` samples: the next
/// packet of its burst faults it when it arrives at a later device tick (or a read finds it dry), and a same-tick packet clears it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Burst {
    Clean,
    Armed(i64),
    /// Faulted: each later timed packet is refused with a TimeError, and the first later untimed one too; then `Silent`.
    Timed,
    /// Faulted: later packets are dropped through the burst's EOB, with no report.
    Silent,
}

/// The samples per channel a closed device burst's first packet carries at least (UR-22): fewer are
/// dropped at 1 and 2 MS/s (2026-11-05 bench, `plan/phase8/bench-results.md`, minimal UHD reproduction).
pub const MIN_FIRST_SEND: usize = 4;

/// The fake's own copy of UR-22's short-burst bound: the model states the bench's rule itself, not through the owner's or the record's
/// `ezsdr_radio::x3xx::PACKETS`, so a change to the shared constant fails these tests rather than being followed.
const SHORT_BURST_MAX: i64 = 32;
/// The fake's own copy of UR-22's gaps (as for `SHORT_BURST_MAX`): past a longer closed burst the next timed SOB keeps three samples; past a
/// short one it keeps `max(3, ceil(15 µs × rate))` samples. Stricter than the bench at interpolation 4 and up, never looser at the rates the Modules allow, 1 MS/s and up; at 0.4 MS/s and below the bench saw closed bursts of at most four samples underflow themselves, which no gap models (UR-33).
const LONG_CLOSE_GAP: i64 = 3;
const SHORT_GAP_NANOS: i128 = 15_000;
/// The DUC's wait after a burst's EOB before the next burst starts, in the drain's pad (UR-33; INFERRED, bench cell C3).
const DUC_WAIT_NANOS: i128 = 10_000;

/// The samples a closed burst of `burst_samples` samples leaves before the next timed start: `max(3, ceil(15 µs × rate))` after a burst of at most 32, three after a longer one, the rate being
/// `mcr / ratio` (UR-22, UR-33). The one rule of the host-TX fake and of the fake's Replay line (UR-33b).
pub(crate) fn close_gap_samples(burst_samples: i64, mcr: i64, ratio: i64) -> i64 {
    if burst_samples > SHORT_BURST_MAX {
        return LONG_CLOSE_GAP;
    }
    samples_in(mcr, SHORT_GAP_NANOS, ratio).max(LONG_CLOSE_GAP)
}

/// The samples of a stream at `ratio` master ticks a sample that `nanos` takes, rounded up.
fn samples_in(mcr: i64, nanos: i128, ratio: i64) -> i64 {
    let ticks = (nanos * i128::from(mcr) + 999_999_999) / 1_000_000_000;
    i64::try_from((ticks + i128::from(ratio) - 1) / i128::from(ratio.max(1))).unwrap_or(i64::MAX)
}

/// The model's threshold for that bench result (UR-33): an open first packet of fewer samples faults at interpolation 80 or more.
/// 29 samples are not measured (design note 48, G3); the model keeps the bench's 30.
const OPEN_FAULT_BELOW: usize = 30;
const OPEN_FAULT_MIN_RATIO: i64 = 80;

impl Radio {
    /// The device's clock was set or the streamer opened: no short-burst guard holds across it (UR-33).
    fn reset_clock(&mut self) {
        self.cursor = i64::MIN;
        self.active = false;
        self.short_until = None;
        self.drain = None;
    }

    /// The tick before which an idle timed packet is late while `drain` runs: its end, then a pad and the guard `g` (UR-33). The pad sums the costs the evidence names: a share
    /// of the samples, two clocks a send, and for each device burst the guard and the DUC's wait after its EOB. It is the fake's own margin over the device, INFERRED to cover it.
    fn drain_limit(&self, drain: Drain, ratio: i64) -> i64 {
        let g = self.short_gap(ratio);
        let pad = (drain.samples + 99) / 100 + 2 * drain.packets + drain.bursts * (g + self.samples_in(DUC_WAIT_NANOS, ratio));
        drain.end + (pad + g) * ratio
    }

    /// The radio drops a packet of `n` samples, timed `at`, late: the DUC consumes it behind the samples queued before it and the drain's, so the device reads it, and its
    /// TimeErrors carry the tick this returns: the latest of the device's time, the radio's cursor, the drain's end and the packet's own time. The drain grows.
    fn drain(&mut self, now: i64, n: i64, ratio: i64, at: Option<i64>, eob: bool) -> i64 {
        let mut from = now.max(self.cursor);
        let mut drain = Drain { end: 0, samples: 0, packets: 0, bursts: 0 };
        if let Some(held) = self.drain.filter(|&held| from < self.drain_limit(held, ratio)) {
            from = from.max(held.end);
            drain = held;
        }
        from = from.max(at.unwrap_or(from));
        if n > 0 {
            self.drain = Some(Drain { end: from + n * ratio, samples: drain.samples + n, packets: drain.packets + 1, bursts: drain.bursts + i64::from(eob) });
        }
        from
    }

    /// UR-33: a late packet is dropped with one TimeError per channel; if its burst goes on, the rest is dropped through the EOB as a refused SOB's is.
    fn drop_late(&mut self, packet: &DucPacket, now: i64, channel_count: usize) {
        let tick = Some(self.drain(now, packet.n as i64, packet.ratio, packet.radio_time, packet.eob));
        for channel in 0..channel_count {
            self.reports.push_back(TxReport { code: TxCode::TimeError, tick, channel });
        }
        if !packet.eob {
            self.late = true;
            self.burst = Burst::Timed;
        }
    }

    /// The samples a closed short burst's successor keeps (UR-22, UR-33).
    fn short_gap(&self, ratio: i64) -> i64 {
        close_gap_samples(0, self.mcr, ratio)
    }

    /// The samples of a stream at `ratio` master ticks a sample that `nanos` takes, rounded up.
    fn samples_in(&self, nanos: i128, ratio: i64) -> i64 {
        samples_in(self.mcr, nanos, ratio)
    }

    /// Arms the guard after a closed device burst that ended at `end`: the gap past it (`close_gap_samples`, UR-22, UR-33).
    fn arm_short_guard(&mut self, end: i64, ratio: i64) {
        self.short_until = Some(end + close_gap_samples(self.burst_samples, self.mcr, ratio) * ratio);
    }

    fn packet(&mut self, packet: &DucPacket, now: i64, channel_count: usize, drop_ack: bool, unended: &mut u64, restarts: &mut u64) -> Option<(i64, i64)> {
        if packet.sob {
            self.burst = Burst::Clean;
            self.burst_samples = 0;
            self.accepted = false;
            self.late = false;
        }
        // Every packet of a device burst counts toward its length, refused or dropped ones too (UR-33).
        self.burst_samples += packet.n as i64;
        if !packet.sob && self.faulted(packet, now, channel_count) {
            // A dropped close of an accepted burst still arms the guard, from where the device ran dry (UR-33).
            if packet.eob && !packet.lost_eob && self.accepted {
                self.arm_short_guard(self.cursor + packet.n as i64 * packet.ratio, packet.ratio);
            }
            return None;
        }
        let undersized = packet.sob && packet.eob && (1..MIN_FIRST_SEND).contains(&packet.n) && !packet.lost_eob;
        if undersized && packet.radio_time.is_some() {
            for channel in 0..channel_count {
                self.reports.push_back(TxReport { code: TxCode::TimeError, tick: packet.radio_time.map(|t| t.max(now)), channel });
            }
            return None;
        }
        if undersized {
            for channel in 0..channel_count {
                self.reports.push_back(TxReport { code: TxCode::Underflow, tick: Some(now), channel });
            }
        }
        if self.active && packet.n > 0 && now > self.cursor {
            self.reports.push_back(TxReport { code: TxCode::Underflow, tick: Some(self.cursor), channel: 0 });
            self.active = false;
        }
        // UR-33: an idle timed SOB inside the gap after a closed device burst (the short gap after at most 32 transmitted samples, three after more) is refused.
        if !self.active && packet.sob && packet.radio_time.is_some_and(|t| self.short_until.is_some_and(|until| t < until)) {
            for channel in 0..channel_count {
                self.reports.push_back(TxReport { code: TxCode::TimeError, tick: packet.radio_time.map(|t| t.max(now)), channel });
            }
            if !packet.eob {
                self.burst = Burst::Timed;
            }
            return None;
        }
        // UR-33: an idle timed packet before the drain's limit is late too, whatever its own time.
        if !self.active && packet.radio_time.is_some_and(|t| self.drain.is_some_and(|drain| t < self.drain_limit(drain, packet.ratio))) {
            self.drop_late(packet, now, channel_count);
            return None;
        }
        if !self.active && packet.radio_time.is_some_and(|t| t < now || t <= self.cursor) {
            self.drop_late(packet, now, channel_count);
            return None;
        }
        if !self.active {
            self.cursor = packet.radio_time.unwrap_or(self.cursor.max(now));
        }
        if packet.sob {
            self.accepted = true;
            if packet.radio_time.is_some() && self.active && packet.was_burst && !packet.ignored_header {
                *unended += 1;
            }
            if packet.ignored_header {
                self.cursor = self.cursor.max(now);
                self.active = true;
            } else {
                match packet.radio_time {
                    Some(_) => {}
                    None if self.active => *restarts += 1,
                    None => {}
                }
                self.active = true;
            }
        } else {
            self.active = true;
        }
        if packet.n > 0 {
            self.cursor = self.cursor.max(now);
        }
        let start = self.cursor;
        self.cursor = start + packet.n as i64 * packet.ratio;
        if packet.eob && !packet.lost_eob {
            self.arm_short_guard(self.cursor, packet.ratio);
            let tick = Some(self.cursor.saturating_add(1));
            if !drop_ack {
                for channel in 0..channel_count {
                    self.reports.push_back(TxReport { code: TxCode::BurstAck, tick, channel });
                }
            }
            self.active = false;
        }
        if packet.sob && !packet.eob && (1..OPEN_FAULT_BELOW).contains(&packet.n) && packet.ratio >= OPEN_FAULT_MIN_RATIO {
            self.burst = Burst::Armed(now);
        }
        Some((start, self.cursor))
    }

    /// UR-33: a packet after a device burst's first packet, which was open and short, ran dry. The first later packet that arrives at a
    /// later device tick faults it: one Underflow per channel (the bench's first report), and each later timed packet is refused with a
    /// TimeError (one for the first later untimed packet, then none), so no BurstAck follows. True when the packet is dropped.
    fn faulted(&mut self, packet: &DucPacket, now: i64, channel_count: usize) -> bool {
        let burst = match std::mem::replace(&mut self.burst, Burst::Clean) {
            Burst::Clean => return false,
            Burst::Armed(armed) if now <= armed => return false,
            Burst::Armed(_) => {
                for channel in 0..channel_count {
                    self.reports.push_back(TxReport { code: TxCode::Underflow, tick: Some(self.cursor), channel });
                }
                self.active = false;
                Burst::Timed
            }
            burst => burst,
        };
        let timed = packet.stamped;
        // A late head's burst drains whatever each later packet's own timing; a refused one's does not.
        let drained = self.late.then(|| self.drain(now, packet.n as i64, packet.ratio, packet.radio_time, packet.eob));
        if burst != Burst::Silent {
            for channel in 0..channel_count {
                self.reports.push_back(TxReport { code: TxCode::TimeError, tick: Some(drained.unwrap_or_else(|| packet.radio_time.unwrap_or(now).max(now))), channel });
            }
        }
        self.burst = if packet.eob {
            self.late = false;
            Burst::Clean
        } else if burst == Burst::Timed && timed {
            Burst::Timed
        } else {
            Burst::Silent
        };
        true
    }
}

impl TxStreamer {
    fn new(channels: Vec<usize>, mcr: i64) -> TxStreamer {
        let mut radio = Radio { cursor: 0, active: true, burst: Burst::Clean, burst_samples: 0, short_until: None, mcr, accepted: false, late: false, drain: None, reports: VecDeque::new() };
        radio.reset_clock();
        TxStreamer { channels, duc: Duc { burst: false, has_time: false, time: None, eob_lost: false }, radio }
    }
}

/// One `tx_send` the Fake accepted, as recorded after its fault cuts: the codes of each channel (`FakeDevice::sends`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SendRecord {
    /// The stream number.
    pub stream: usize,
    /// The start instant, when timed.
    pub at: Option<i64>,
    /// Start of burst.
    pub sob: bool,
    /// End of burst.
    pub eob: bool,
    /// The accepted samples, one vector per channel of the streamer.
    pub samples: Vec<Vec<Iq>>,
}

struct Fake {
    zero: Duration,
    offset: i64,
    /// The number of the last PPS edge `pps_last` was latched at: the host's whole second, moved by `FakeFault::PpsOffset`.
    pps_edge: u64,
    /// The count at that edge (UR-33's `time_last_pps`), latched before any count change passes it.
    pps_last: i64,
    /// An armed `set_time_next_pps`, until a count change folds it into `offset`.
    pps_arm: Option<PpsArm>,
    /// Each direction's current front ends (UHD's subdev spec), in channel order: a
    /// `(slot, front end)` pair per channel.
    spec: [Vec<(usize, u32)>; 2],
    /// Each direction's settings, parallel to its spec.
    settings: [Vec<Channel>; 2],
    /// Each direction's channels some streamer has been opened on (UR-33's `rates`
    /// pre-chain path and the duplicate-open refusal).
    opened: [std::collections::BTreeSet<usize>; 2],
    /// Each direction's channels some streamer was ever opened on: unlike `opened` never cleared (UR-3b).
    hosted: [std::collections::BTreeSet<usize>; 2],
    /// Each chain's DSP state, by direction and front end (UR-33).
    dsp: BTreeMap<(usize, (usize, u32)), Dsp>,
    rx: BTreeMap<usize, RxStreamer>,
    /// A timed start a closed streamer left queued, by device channel: `(origin, ratio)`. The
    /// radio's command FIFO outlives the streamer, so a streamer opened later on the channel
    /// delivers it at its origin (VERIFIED on the bench 2026-11-13, #67); only an untimed stop
    /// on that streamer cancels it.
    orphans: BTreeMap<usize, (i64, i64)>,
    tx: BTreeMap<usize, TxStreamer>,
    /// What a closed transmit stream's radio was still draining, by stream number: the FPGA keeps draining, so the stream's next `tx_open` picks it up (UR-33). Cleared by
    /// `set_time_now`.
    tx_drains: BTreeMap<usize, Drain>,
    /// The shortest timeout an `rx_recv` was given.
    rx_min_timeout: Duration,
    rx_max_timeout: Duration,
    /// What the device transmitted per transmit channel: at each start instant, its ratio
    /// and samples.
    tx_samples: BTreeMap<usize, BTreeMap<i64, (i64, Vec<Iq>)>>,
    /// The `tx_send` calls carrying samples so far (`FakeFault::ShortSend`).
    tx_sends: usize,
    /// `FakeDevice::trace_sends`: the most `SendRecord`s kept (0 = off) and the ones kept so far; nothing is retained unless a test asks.
    send_trace: (usize, Vec<SendRecord>),
    tx_opens: usize,
    rate_reads: usize,
    restarts: u64,
    unended: u64,
    fired: Vec<bool>,
    rates_seen: Vec<f64>,
    calls: Vec<String>,
    /// How many times each method `FakeFault::LostOnCall` can name was called.
    named_calls: BTreeMap<&'static str, usize>,
    /// A `FakeFault::LostOnCall` fired: the device is gone.
    gone: bool,
    /// An open of a front end another stream's streamer held: UHD 4.10 refuses it, cuts the
    /// holder's edge and later aborts the process (`bench-results.md`, 2026-10-21), so the
    /// fake's drop fails the test unless the test takes it with `take_abort`.
    aborted: Option<String>,
    /// The Replay block's model (spec 18 UR-2b).
    pub(crate) replay: ReplayState,
}

/// The fake's count or latch is not a tick count (UR-33): an arm near the top of the range, read past its edge. The device's error, not its loss.
fn pps_out_of_range() -> DeviceError {
    DeviceError::failed("fake: the PPS latch is out of range")
}

/// `FakeFault::PpsOffset`'s nanoseconds modulo one second (0 without it): the device's edges lie at `r + n` seconds of the host clock, `n ≥ 0`.
fn pps_offset(config: &FakeConfig) -> i128 {
    config.faults.iter().find_map(|f| if let FakeFault::PpsOffset(ns) = f { Some((*ns as i128).rem_euclid(1_000_000_000)) } else { None }).unwrap_or(0)
}

/// The number of the last PPS edge at host time `at` for a device whose edges are at `offset + n` seconds: `⌊(at − offset) / 1 s⌋ + 1`, so edge `k ≥ 1` is the one at `offset + (k − 1)`
/// seconds and `0` is the state before the first edge (no clamp merges the two).
fn pps_index(offset: i128, at: Duration) -> u64 {
    ((at.as_nanos() as i128 - offset).div_euclid(1_000_000_000) + 1) as u64
}

/// The host instant of PPS edge `k ≥ 1`: `offset + (k − 1)` seconds. Edge 0 is no edge (a call with 0 gives edge 1's instant).
fn pps_instant(offset: i128, k: u64) -> Duration {
    Duration::from_nanos(((k.saturating_sub(1)) as i128 * 1_000_000_000 + offset) as u64)
}

/// A pending `set_time_next_pps`: the count `ticks` holds from the device's PPS edge number `edge` on (a whole host second, moved by `FakeFault::PpsOffset`).
#[derive(Clone, Copy)]
struct PpsArm {
    ticks: i64,
    edge: u64,
}

/// A wall-clock double of a USRP, faithful in the ways the tests depend on (UR-33).
pub struct FakeDevice {
    config: FakeConfig,
    host: HostClock,
    state: Mutex<Fake>,
    /// Whether the device has answered `lost: true` or been told `mark_lost`: what a `UhdDevice` keeps in `lost` (UR-29).
    marked_lost: AtomicBool,
    #[cfg(test)]
    pub(crate) eob_error: Mutex<Option<DeviceError>>,
    #[cfg(test)]
    tx_send_gate: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    /// The next `time_now` first sleeps this long on the host clock, once, as
    /// `FakeFault::SlowTimeRead` does from its instant on: a test's one wide bracket (UR-7).
    #[cfg(test)]
    pub(crate) slow_next_read: Mutex<Option<Duration>>,
    /// Test knobs of the PPS procedure's rig (UR-7a): `slow_next_arm` is the next `set_time_next_pps` sleeping first, once; `slow_latch_read_from` the first `time_last_pps` issued at or after
    /// a host instant sleeping first, once; `slow_every_read` every `time_now` sleeping first; `fail_next_time_now` the next `time_now` failing, not lost, once; `poll_budget` the
    /// `time_last_pps` calls allowed, the next one panicking (a spin or an endless loop fails by assertion).
    #[cfg(test)]
    slow_next_arm: Mutex<Option<Duration>>,
    #[cfg(test)]
    slow_latch_read_from: Mutex<Option<(Duration, Duration)>>,
    /// `early_latch_read_from`: the first `time_last_pps` issued at or after a host instant samples the latch at once and returns that sample after sleeping, once: a read whose reply is
    /// slow but whose sample was taken at its start (the other knob samples at the end of the stall).
    #[cfg(test)]
    early_latch_read_from: Mutex<Option<(Duration, Duration)>>,
    #[cfg(test)]
    slow_every_read: Mutex<Option<Duration>>,
    #[cfg(test)]
    fail_next_time_now: Mutex<Option<DeviceError>>,
    /// `on_next_send`: runs once, inside the next `tx_send` that carries samples, after the send is counted and before it is cut: a test's way to publish a loss while the send is in the device.
    #[cfg(test)]
    on_next_send: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    poll_budget: Mutex<Option<(usize, usize)>>,
    /// `step_back_on_read`: the `time_now` call of this ordinal first steps the count back by these ticks, once. `ignore_set_time_now`: how many of the next `set_time_now` calls answer
    /// success and change nothing (a preset that did not take effect).
    #[cfg(test)]
    step_back_read: Mutex<Option<(usize, i64)>>,
    #[cfg(test)]
    ignore_set_time_now: Mutex<usize>,
}

impl Drop for FakeDevice {
    fn drop(&mut self) {
        if let Some(open) = self.lock().aborted.take() {
            if !std::thread::panicking() {
                panic!("UR-33: {open} — on UHD 4.10 this aborts the process");
            }
        }
        if !std::thread::panicking() {
            let mut st = self.lock();
            if st.replay.check_drop && !self.marked_lost.load(Ordering::Acquire) && self.lost(&st).is_ok() {
                let now = self.fold_now(&mut st).unwrap_or(i64::MAX);
                if let Some(port) = st.replay.unconfirmed(now) {
                    panic!("UR-33d: Replay port {port} was left playing or its STOP unconfirmed — on UHD 4.10 the block goes on streaming after the process");
                }
            }
        }
    }
}

const OVERRUN_BEHIND: Duration = Duration::from_millis(100);
const TX_AHEAD: Duration = Duration::from_millis(50);

impl FakeDevice {
    /// A fake with the front ends `FakeConfig::front_ends` names (UR-33): one channel per
    /// front end of each slot's board, each direction, in slot order.
    pub fn new(config: FakeConfig) -> FakeDevice {
        let host = match config.clock {
            ClockMode::Manual => HostClock::manual(),
            ClockMode::Real => real_host(),
        };
        FakeDevice::on_clock(config, host)
    }

    /// One fake per config on `host`, and the `Bundle` of them (UR-2, UR-33): what a multi-device rig needs, shared by the crate's own rigs and the integration tests'.
    pub fn bundle_on(configs: Vec<FakeConfig>, host: &HostClock) -> (Vec<std::sync::Arc<FakeDevice>>, std::sync::Arc<crate::Bundle>) {
        let fakes: Vec<std::sync::Arc<FakeDevice>> = configs.into_iter().map(|config| std::sync::Arc::new(FakeDevice::on_clock(config, host.clone()))).collect();
        let leaves: Vec<std::sync::Arc<dyn Device>> = fakes.iter().map(|fake| fake.clone() as std::sync::Arc<dyn Device>).collect();
        (fakes, std::sync::Arc::new(crate::Bundle::new(leaves).expect("fakes on one clock form a Bundle")))
    }

    /// `new` on the given host clock, whatever `config.clock` says (the stored config then names the clock it really has), so that several fakes share one manual clock (UR-33):
    /// a `Bundle` of them needs it (UR-2).
    pub fn on_clock(config: FakeConfig, host: HostClock) -> FakeDevice {
        let config = FakeConfig { clock: if host.is_manual() { ClockMode::Manual } else { ClockMode::Real }, ..config };
        assert!(config.front_ends.len() <= 2, "the fake has at most two slots");
        let fired = vec![false; config.faults.len()];
        // Report-only class mark (note 51 §6.5): the mutation runner sets this variable for a row's baseline so that it can count the rows that select a real-clock test.
        if !host.is_manual() && std::env::var_os("EZSDR_REAL_CLOCK_PROBE").is_some() {
            eprintln!("EZSDR-CLASS: real-clock");
        }
        let spec = [table_of(&config.front_ends, Dir::Rx), table_of(&config.front_ends, Dir::Tx)];
        let settings = [(0..spec[0].len()).map(|_| Channel::default_of(Dir::Rx)).collect(), (0..spec[1].len()).map(|_| Channel::default_of(Dir::Tx)).collect()];
        // The device's own zero (item 7): a real clock's origin is the process's, so a device
        // built later would otherwise start with time already past its creation and a
        // `Lost(d)`-style fault deadline already met. Count from this creation instead.
        let zero = host.now();
        FakeDevice {
            marked_lost: AtomicBool::new(false),
            state: Mutex::new(Fake {
                zero,
                offset: 0,
                pps_edge: pps_index(pps_offset(&config), zero),
                pps_last: 0,
                pps_arm: None,
                spec,
                settings,
                opened: [std::collections::BTreeSet::new(), std::collections::BTreeSet::new()],
                hosted: Default::default(),
                dsp: BTreeMap::new(),
                rx: BTreeMap::new(),
                orphans: BTreeMap::new(),
                tx: BTreeMap::new(),
                tx_drains: BTreeMap::new(),
                rx_min_timeout: Duration::MAX,
                rx_max_timeout: Duration::ZERO,
                tx_samples: BTreeMap::new(),
                tx_sends: 0,
                send_trace: (0, Vec::new()),
                tx_opens: 0,
                rate_reads: 0,
                restarts: 0,
                unended: 0,
                fired,
                rates_seen: Vec::new(),
                calls: Vec::new(),
                named_calls: BTreeMap::new(),
                gone: false,
                aborted: None,
                replay: ReplayState::new(config.replay.as_ref(), &config.faults, config.master_clock_rate),
            }),
            config,
            host,
            #[cfg(test)]
            eob_error: Mutex::new(None),
            #[cfg(test)]
            tx_send_gate: Mutex::new(None),
            #[cfg(test)]
            slow_next_read: Mutex::new(None),
            #[cfg(test)]
            slow_next_arm: Mutex::new(None),
            #[cfg(test)]
            slow_latch_read_from: Mutex::new(None),
            #[cfg(test)]
            early_latch_read_from: Mutex::new(None),
            #[cfg(test)]
            slow_every_read: Mutex::new(None),
            #[cfg(test)]
            fail_next_time_now: Mutex::new(None),
            #[cfg(test)]
            on_next_send: Mutex::new(None),
            #[cfg(test)]
            poll_budget: Mutex::new(None),
            #[cfg(test)]
            step_back_read: Mutex::new(None),
            #[cfg(test)]
            ignore_set_time_now: Mutex::new(0),
        }
    }

    /// The next `set_time_next_pps` first sleeps `d` on the host clock, once.
    #[cfg(test)]
    pub(crate) fn slow_next_arm(&self, d: Duration) {
        *self.slow_next_arm.lock().unwrap_or_else(|e| e.into_inner()) = Some(d);
    }

    /// The first `time_last_pps` issued at host time `at` or later samples the latch at once and returns that sample `d` later, once.
    #[cfg(test)]
    pub(crate) fn early_latch_read_from(&self, at: Duration, d: Duration) {
        *self.early_latch_read_from.lock().unwrap_or_else(|e| e.into_inner()) = Some((at, d));
    }

    /// The first `time_last_pps` issued at host time `at` or later first sleeps `d`, once.
    #[cfg(test)]
    pub(crate) fn slow_latch_read_from(&self, at: Duration, d: Duration) {
        *self.slow_latch_read_from.lock().unwrap_or_else(|e| e.into_inner()) = Some((at, d));
    }

    /// Every `time_now` first sleeps `d` on the host clock.
    #[cfg(test)]
    pub(crate) fn slow_every_read(&self, d: Duration) {
        *self.slow_every_read.lock().unwrap_or_else(|e| e.into_inner()) = Some(d);
    }

    /// `f` runs once, inside the next `tx_send` that carries samples (UR-29): a loss published there reaches a send the `Bundle` already admitted.
    #[cfg(test)]
    pub(crate) fn on_next_send(&self, f: impl FnOnce() + Send + 'static) {
        *self.on_next_send.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
    }

    /// The next `time_now` fails with `error` (a failure that is not a loss), once.
    #[cfg(test)]
    pub(crate) fn fail_next_time_now(&self, error: DeviceError) {
        *self.fail_next_time_now.lock().unwrap_or_else(|e| e.into_inner()) = Some(error);
    }

    /// Whether `fail_next_time_now`'s error has been taken.
    #[cfg(test)]
    pub(crate) fn fail_next_time_now_taken(&self) -> bool {
        self.fail_next_time_now.lock().unwrap_or_else(|e| e.into_inner()).is_none()
    }

    /// The `nth` (0-based) `time_now` call from the start steps the count back by `ticks` first, once: a clock that moves back between two reads.
    #[cfg(test)]
    pub(crate) fn step_back_on_read(&self, nth: usize, ticks: i64) {
        *self.step_back_read.lock().unwrap_or_else(|e| e.into_inner()) = Some((nth, ticks));
    }

    /// The next `n` `set_time_now` calls answer success and change nothing.
    #[cfg(test)]
    pub(crate) fn ignore_next_set_time_now(&self, n: usize) {
        *self.ignore_set_time_now.lock().unwrap_or_else(|e| e.into_inner()) = n;
    }

    /// At most `n` `time_last_pps` calls from now on; the next one panics.
    #[cfg(test)]
    pub(crate) fn poll_budget(&self, n: usize) {
        *self.poll_budget.lock().unwrap_or_else(|e| e.into_inner()) = Some((0, n));
    }

    #[cfg(test)]
    pub(crate) fn gate_next_payload_eob_send(&self) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered, reached) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        *self.tx_send_gate.lock().unwrap() = Some((entered, released));
        (reached, release)
    }

    /// The device's front end table for `dir`: every `(slot, front end)` pair of its
    /// boards, in slot order (UR-33).
    fn table(&self, dir: Dir) -> Vec<(usize, u32)> {
        table_of(&self.config.front_ends, dir)
    }

    /// UHD's name of one entry of the front end table (UR-33).
    fn front_end_name(&self, dir: Dir, entry: (usize, u32)) -> String {
        front_end_name(self.config.front_ends[entry.0], dir, entry.1)
    }

    /// Parses a subdev spec markup for `dir` against the device's front end table (UR-33):
    /// UHD's `<slot>:<front end>` pairs, space-separated, each naming one table entry; an
    /// entry named twice and an empty spec are refused too, so a spec the fake takes is one
    /// UHD could stream with.
    fn parse_spec(&self, dir: Dir, markup: &str) -> Result<Vec<(usize, u32)>, DeviceError> {
        let call = format!("uhd_usrp_set_{}_subdev_spec", dir.name());
        let mut spec: Vec<(usize, u32)> = Vec::new();
        // UHD tokenizes on ASCII spaces alone (`boost::char_separator<char>(" ")`,
        // `subdev_spec.cpp:19-20`), dropping empty tokens: a tab is part of its token, so
        // `"A:0\tB:0"` is one three-part token below, not two pairs.
        for pair in markup.split(' ').filter(|pair| !pair.is_empty()) {
            // `subdev_spec_t` parses a token with one or two `:`-separated parts, a bare
            // front end having no slot, and refuses three or more (`subdev_spec.cpp:58-59`).
            let parts: Vec<&str> = pair.split(':').collect();
            let (db, sd) = match parts.len() {
                1 => ("", parts[0]),
                2 => (parts[0], parts[1]),
                _ => {
                    // That parse is `uhd_subdev_spec_make`'s, which is where the call name
                    // comes from (UR-3, UR-33).
                    return Err(DeviceError::failed(format!("uhd_subdev_spec_make: UHD error 43: ValueError: invalid subdev-spec markup string: {markup}")));
                }
            };
            let entry = self.table(dir).into_iter().find(|(slot, fe)| (if *slot == 0 { "A" } else { "B" }) == db && fe.to_string() == sd);
            // UHD searches its radios for the pair and throws a `lookup_error` when none
            // matches (`multi_usrp_rfnoc.cpp:1226-1254`).
            let Some(entry) = entry else {
                return Err(DeviceError::failed(format!("{call}: UHD error 41: LookupError: Could not find radio on mboard 0 that matches subdev {db}:{sd}")));
            };
            if spec.contains(&entry) {
                // INFERRED: UHD 4.10's RFNoC `set_rx_subdev_spec` registers a repeated pair
                // twice instead of refusing it (`multi_usrp_rfnoc.cpp:2796-2850`); the fake
                // refuses it so that no test streams one front end twice.
                return Err(DeviceError::failed(format!("{call}: UHD error 43: ValueError: duplicate subdev {db}:{sd}")));
            }
            spec.push(entry);
        }
        if spec.is_empty() {
            // INFERRED: UHD 4.10's RFNoC `set` would leave the device with no channel
            // instead of refusing the empty spec (`multi_usrp_rfnoc.cpp:2796`).
            return Err(DeviceError::failed(format!("{call}: UHD error 43: ValueError: empty subdev-spec markup string")));
        }
        Ok(spec)
    }

    /// The `lo_locked` reads of channel `chan` since its last applied frequency.
    pub fn lo_reads(&self, dir: Dir, chan: usize) -> usize {
        self.lock().settings[dir as usize][chan].lo_reads
    }

    /// Every call the fake saw, in order (UR-33).
    pub fn calls(&self) -> Vec<String> {
        self.lock().calls.clone()
    }

    /// The open that would have aborted a real device's process, cleared so the drop
    /// does not fail a test that makes it on purpose.
    pub fn take_abort(&self) -> Option<String> {
        self.lock().aborted.take()
    }

    /// The shortest timeout any `rx_recv` was given (UHD truncates it to whole
    /// milliseconds, so less than 1 ms would be a zero wait).
    pub fn min_recv_timeout(&self) -> Duration {
        self.lock().rx_min_timeout
    }

    /// The longest timeout any `rx_recv` was given.
    pub fn max_recv_timeout(&self) -> Duration {
        self.lock().rx_max_timeout
    }

    /// Starts of burst without a time spec inside a burst (UR-22, RM-13's CORDIC reset).
    pub fn restarts(&self) -> u64 {
        self.lock().restarts
    }

    /// What the device transmitted at `n` transmit sample instants from root tick `from`
    /// on, channel 0, `None` where it transmitted nothing (Review P, TG-1). Kept for 2 s
    /// behind a receive stream.
    pub fn transmitted(&self, from: i64, n: usize) -> Vec<Option<Iq>> {
        self.transmitted_on(0, from, n)
    }

    /// `transmitted` for transmit channel `chan`.
    pub fn transmitted_on(&self, chan: usize, from: i64, n: usize) -> Vec<Option<Iq>> {
        let st = self.lock();
        let Some(channel) = st.settings[1].get(chan) else { return vec![None; n] };
        let ratio = self.ratio(channel.rate);
        let empty = BTreeMap::new();
        let a_channel = st.tx_samples.get(&chan).unwrap_or(&empty);
        (0..n as i64)
            .map(|i| {
                let t = from + i * ratio;
                let (start, (r, samples)) = a_channel.range(..=t).next_back()?;
                let offset = t - start;
                if offset % r == 0 { samples.get((offset / r) as usize).copied() } else { None }
            })
            .collect()
    }

    /// Starts recording the `tx_send`s the Fake accepts, keeping the first `max` (UR-33); nothing is recorded before this call.
    pub fn trace_sends(&self, max: usize) {
        self.lock().send_trace = (max, Vec::new());
    }

    /// The `tx_send`s recorded since `trace_sends`, in order: stream, instant, flags and each channel's accepted codes (what `transmitted` does not show: a flush, a padding, a close).
    pub fn sends(&self) -> Vec<SendRecord> {
        self.lock().send_trace.1.clone()
    }

    /// Timed starts of burst sent while a burst was still open: the device would start
    /// a burst inside one that never ended (UR-23; Review L, P1-4).
    pub fn unended_bursts(&self) -> u64 {
        self.lock().unended
    }

    fn lock(&self) -> MutexGuard<'_, Fake> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mcr(&self) -> i64 {
        self.config.master_clock_rate as i64
    }

    fn ticks_of(&self, duration: Duration) -> i64 {
        (duration.as_nanos() as i128 * self.config.master_clock_rate as i128 / 1_000_000_000) as i64
    }

    /// The profile's overflow restart gap G in master-clock ticks (`x3xx::timing`); an overflow restart adds the wait of the call that found it (RM-17: G + w).
    fn restart_gap_ticks(&self) -> i64 {
        self.ticks_of(Duration::from_nanos(ezsdr_radio::x3xx::timing().overflow_restart_gap_ns as u64))
    }

    /// The count now, for the fake's own timing (its faults' instants, a stream's ticks): a count past the range of a tick count reads as the top of it here. The device's answers
    /// (`time_now`, `time_last_pps`) and the changes of the count (`fold`) go through `count_at`, which reports it as an error instead.
    fn now(&self, st: &Fake) -> i64 {
        self.count_at(st, self.host.now()).unwrap_or(i64::MAX)
    }

    /// The count at host time `at` (UR-33): the clock's own count, or from an armed `set_time_next_pps`'s edge on, that arm's ticks plus what has run since the edge.
    /// A count that is not a tick count is the device's error (not a loss): an arm near the top of the range holds its own value at its edge and nothing past it.
    fn count_at(&self, st: &Fake, at: Duration) -> Result<i64, DeviceError> {
        match st.pps_arm {
            Some(arm) if self.pps_index(at) >= arm.edge => arm.ticks.checked_add(self.base_at(st, at) - self.base_at(st, self.pps_instant(arm.edge))).ok_or_else(pps_out_of_range),
            _ => self.base_at(st, at).checked_add(st.offset).ok_or_else(pps_out_of_range),
        }
    }

    /// `time_last_pps`: the count latched at the device's last PPS edge as of host time `at` — a whole host second, moved by `PpsOffset`, and none after the first with `NoPps`. Pure; a
    /// count change calls `fold` first, so that the latch is taken before it.
    fn latched_at(&self, st: &Fake, at: Duration) -> Result<i64, DeviceError> {
        let edge = self.pps_index(at);
        if edge > st.pps_edge && !self.config.faults.contains(&FakeFault::NoPps) { self.count_at(st, self.pps_instant(edge)) } else { Ok(st.pps_last) }
    }

    /// The number of the last PPS edge at host time `at`, 0 before the first (`FakeFault::PpsOffset` moves them).
    fn pps_index(&self, at: Duration) -> u64 {
        pps_index(pps_offset(&self.config), at)
    }

    /// The host instant of PPS edge `k`.
    fn pps_instant(&self, k: u64) -> Duration {
        pps_instant(pps_offset(&self.config), k)
    }

    /// Run before every change of the count (`set_time_now`, `set_time`, a `StepBack`, a new arm): latches the passed PPS edge and folds an arm whose edge has passed into
    /// `offset`, so that the change finds the count it changes and the latch holds the count before it.
    fn fold(&self, st: &mut Fake) -> Result<(), DeviceError> {
        self.fold_at(st, self.host.now())
    }

    /// `fold` as of host time `at`: a caller that goes on to decide on the same instant (an arm's edge) reads the host clock once, so that its two decisions cannot straddle a second.
    /// A count that is not a tick count is an error before anything changes: the state stays as it was.
    fn fold_at(&self, st: &mut Fake, at: Duration) -> Result<(), DeviceError> {
        let last = self.latched_at(st, at)?;
        let armed = st.pps_arm.filter(|arm| self.pps_index(at) >= arm.edge);
        let folded = match armed {
            Some(arm) => {
                let offset = arm.ticks.checked_sub(self.base_at(st, self.pps_instant(arm.edge))).ok_or_else(pps_out_of_range)?;
                let old_edge = st.offset.checked_add(self.base_at(st, self.pps_instant(arm.edge))).ok_or_else(pps_out_of_range)?;
                let delta = offset.checked_sub(st.offset).ok_or_else(pps_out_of_range)?;
                Some((offset, old_edge, delta, arm.ticks))
            }
            None => None,
        };
        st.pps_last = last;
        st.pps_edge = st.pps_edge.max(self.pps_index(at));
        if let Some((offset, old_edge, delta, ticks)) = folded {
            // The count jumps at the edge: the Replay line runs to the old count there, then moves with the new one (as `set_time_now` does).
            st.replay.line.advance(old_edge);
            st.replay.line.rebase(delta, ticks);
            self.rp_advance_rx(st, old_edge);
            st.replay.rx_rebase(delta, ticks);
            st.offset = offset;
            st.pps_arm = None;
        }
        Ok(())
    }

    /// `fold` at one host instant, and the count at that instant (the top of the range for one that is not a tick count, as `now`): a caller that reads the count to advance the Replay line folds and reads at the same instant.
    fn fold_now(&self, st: &mut Fake) -> Result<i64, DeviceError> {
        let at = self.host.now();
        self.fold_at(st, at)?;
        Ok(self.count_at(st, at).unwrap_or(i64::MAX))
    }

    /// The device's clock without its offset at host time `at`: the host clock's count since `zero`, at the
    /// nominal rate, and the drift.
    fn base_at(&self, st: &Fake, at: Duration) -> i64 {
        let ns = at.saturating_sub(st.zero).as_nanos() as i128;
        // Exact integer arithmetic at the nominal rate, so that the device's count and the
        // Authority's extrapolation are the same floor of the same product, tick for tick (a
        // `f64` product truncated to `i64` can land one tick low, which the Authority's
        // integer arithmetic then sees as a one-tick offset it cannot account for). The drift
        // is a separate, small term: exactly zero at the default `drift_ppm`.
        let base = ns * self.config.master_clock_rate as i128 / 1_000_000_000;
        let drift = (base as f64 * self.config.drift_ppm * 1e-6) as i128;
        (base + drift) as i64
    }

    /// The device's clock set to root tick `at`, for a test that reads what the device holds at an
    /// instant of its own (UR-33). Forward only — the clock is never taken back — and on a manual
    /// clock whose participants stop it (the test thread's `test_support::clock_guard`), so the test's assertion holds.
    #[cfg(test)]
    pub fn set_time(&self, at: i64) {
        let mut st = self.lock();
        self.fold(&mut st).expect("a count in range");
        st.pps_arm = None;
        let base = self.base_at(&st, self.host.now());
        st.offset = at - base;
    }

    /// What the device holds on `dir`'s channel `chan` now (UR-33's read-back; a test's view of the
    /// setting, not of a stream's samples).
    #[cfg(test)]
    pub fn read_back(&self, dir: Dir, chan: usize) -> Settings {
        let st = self.lock();
        let channel = &st.settings[dir as usize][chan];
        Settings { rate: Some(channel.rate), freq: Some(channel.freq), gain: Some(channel.gain), antenna: Some(channel.antenna.clone()) }
    }

    /// The frequency `dir`'s channel `chan` has at tick `tick`, as the samples of that tick see
    /// it (UR-33): what later writes or later samples take does not change it.
    pub fn freq_at(&self, dir: Dir, chan: usize, tick: i64) -> f64 {
        let st = self.lock();
        freq_of(&st, dir, chan, tick)
    }

    /// Whether the fault at `index` is due: `at` has passed and it has not fired.
    fn due(&self, st: &Fake, index: usize, at: Duration) -> bool {
        !st.fired[index] && self.now(st) >= self.ticks_of(at)
    }

    /// Whether a `lost: true` answer or `mark_lost` has marked the device, as a `UhdDevice`'s own `lost` flag is (UR-29).
    pub fn marked_lost(&self) -> bool {
        self.marked_lost.load(Ordering::Acquire)
    }

    /// `FakeFault::Unreachable`: whether the link is dead now.
    fn unreachable(&self) -> bool {
        let st = self.lock();
        let now = self.now(&st);
        self.config.faults.iter().any(|f| matches!(f, FakeFault::Unreachable(at) if now >= self.ticks_of(*at)))
    }

    /// A control call on a dead link: it waits and fails, not lost.
    fn timed_out(&self) -> DeviceError {
        self.host.sleep(Duration::from_millis(100));
        DeviceError::failed("fake: control operation timed out waiting for ACK (UHD error 47)")
    }

    fn lost(&self, st: &Fake) -> Result<(), DeviceError> {
        let now = self.now(st);
        let gone = st.gone || self.config.faults.iter().any(|f| matches!(f, FakeFault::Lost(at) if now >= self.ticks_of(*at)));
        if gone {
            self.marked_lost.store(true, Ordering::Release);
            Err(DeviceError { lost: true, message: "fake: the device is gone".to_owned(), device: None, reached: true })
        } else {
            Ok(())
        }
    }

    /// `lost`, for a method `FakeFault::LostOnCall` can name: counts the call and trips the fault when it is the named one.
    fn lost_at(&self, st: &mut Fake, call: &'static str) -> Result<(), DeviceError> {
        let nth = st.named_calls.entry(call).or_default();
        let this = *nth;
        *nth += 1;
        if self.config.faults.contains(&FakeFault::LostOnCall(call, this)) {
            st.gone = true;
            self.marked_lost.store(true, Ordering::Release);
            return Err(DeviceError { lost: true, message: format!("fake: the device is gone (lost on {call})"), device: None, reached: true });
        }
        self.lost(st)
    }

    fn sleep_ticks(&self, ticks: i64) {
        if ticks > 0 {
            self.host.sleep(Duration::from_nanos((ticks as i128 * 1_000_000_000 / self.config.master_clock_rate as i128) as u64));
        }
    }

    fn ratio(&self, rate: f64) -> i64 {
        ((self.mcr() as f64 / rate).round() as i64).max(1)
    }

    /// The sample the device produces on receive channel `chan` at tick `t` (UR-33): the
    /// signal transmitted on transmit channel `chan`, when the two channels' frequencies
    /// and the transmit channel's rate match, else a ramp.
    fn sample_at(&self, st: &Fake, chan: usize, t: i64, rx_ratio: i64, constant: (Option<f64>, Option<f64>)) -> Iq {
        if let (Some(_), Some(tx)) = (st.settings[0].get(chan), st.settings[1].get(chan)) {
            let tx_ratio = self.ratio(tx.rate);
            let source = t - self.config.loopback_delay_samples * rx_ratio;
            // Each side's frequency is the chain's at the sample's own tick (UR-33).
            let rx_freq = constant.0.unwrap_or_else(|| freq_of(st, Dir::Rx, chan, t));
            let tx_freq = constant.1.unwrap_or_else(|| freq_of(st, Dir::Tx, chan, source));
            if rx_freq == tx_freq && tx_ratio == rx_ratio {
                if let Some((start, (ratio, samples))) = st.tx_samples.get(&chan).and_then(|map| map.range(..=source).next_back()) {
                    let offset = source - start;
                    if offset % ratio == 0 {
                        if let Some(sample) = samples.get((offset / ratio) as usize) {
                            return *sample;
                        }
                    }
                }
            }
        }
        // The wire model: the sample index modulo 65 536 as a wrapping int16 on the real part, so the ramp crosses 32 767 -> -32 768 (UR-33).
        idle_ramp(t / rx_ratio)
    }

    fn start_rx(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
        if self.unreachable() {
            return Err(self.timed_out());
        }
        let mut st = self.lock();
        self.lost_at(&mut st, "rx_start")?;
        st.calls.push(format!("rx_start {stream} {at}"));
        if !st.rx.contains_key(&stream) {
            return Err(DeviceError::failed(format!("fake: receive stream {stream} is not open")));
        }
        let now = self.now(&st);
        let ratio = st.rx[&stream].channels.first().and_then(|chan| st.settings[0].get(*chan)).map_or(1, |channel| self.ratio(channel.rate));
        let scripted = self.config.faults.iter().position(|f| *f == FakeFault::LateStart).filter(|i| !st.fired[*i]);
        match scripted {
            Some(index) => {
                st.fired[index] = true;
                st.rx.get_mut(&stream).expect("checked").late = Some(at);
            }
            None if at < now => st.rx.get_mut(&stream).expect("checked").late = Some(at),
            // Queued behind a surviving restart, which the next stop clears.
            None if st.rx[&stream].survivor => st.rx.get_mut(&stream).expect("checked").then = Some((at, ratio)),
            // Behind the stopped stream's tail, which is delivered first.
            None if st.rx[&stream].end.is_some() => st.rx.get_mut(&stream).expect("checked").then = Some((at, ratio)),
            None => st.rx.get_mut(&stream).expect("checked").begin(at, ratio),
        }
        Ok(())
    }
}

impl Device for FakeDevice {
    fn describe(&self) -> serde_json::Value {
        serde_json::json!({
            "args": "fake",
            "master_clock_rate": self.config.master_clock_rate,
            "rx_channels": self.channels(Dir::Rx).ok(),
            "tx_channels": self.channels(Dir::Tx).ok(),
            "pp_string": "FakeDevice (UR-33)",
            "uhd_version": null,
            "fake": true,
        })
    }

    fn fidelity(&self) -> Fidelity {
        Fidelity::NONE
    }

    fn host(&self) -> HostClock {
        self.host.clone()
    }

    fn master_clock_rate(&self) -> u64 {
        self.config.master_clock_rate
    }

    fn channels(&self, dir: Dir) -> Result<usize, DeviceError> {
        Ok(self.lock().spec[dir as usize].len())
    }

    fn front_end(&self, dir: Dir, chan: usize) -> Result<String, DeviceError> {
        let st = self.lock();
        let entry = st.spec[dir as usize].get(chan).copied().ok_or_else(|| DeviceError::failed(format!("no channel {chan}")))?;
        Ok(self.front_end_name(dir, entry))
    }

    fn serial(&self) -> Result<String, DeviceError> {
        let mut st = self.lock();
        self.lost(&st)?;
        st.calls.push("serial".to_owned());
        Ok(self.config.serial.to_owned())
    }

    fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), DeviceError> {
        let mut st = self.lock();
        self.lost(&st)?;
        st.calls.push(format!("set_subdev_spec {} {markup}", dir.name()));
        let spec = self.parse_spec(dir, markup)?;
        crate::replay::check_spec_free(st.replay.roles.iter().flatten().any(|r| *r != ReplayRole::Unused))?;
        // UHD rebuilds the direction's channel map: its open streamers are disconnected with
        // it (`_set_subdev_spec`'s "Disconnect and clear existing chains",
        // `multi_usrp_rfnoc.cpp:2822-2834`; the other direction's stay). No thread holds one
        // (the trait's precondition).
        match dir {
            Dir::Rx => {
                st.rx.clear();
                st.orphans.clear();
            }
            Dir::Tx => st.tx.clear(),
        }
        // A rebuilt channel map's chains are new: its channels count as unconnected again
        // (UR-33's `rates_before_open`).
        st.opened[dir as usize].clear();
        // A front end that stays keeps its settings; a new one starts at its defaults
        // (UR-33). The device's channels are the spec's, in its order.
        let old = std::mem::replace(&mut st.spec[dir as usize], spec);
        let old_settings = std::mem::take(&mut st.settings[dir as usize]);
        st.settings[dir as usize] = st.spec[dir as usize].iter().map(|entry| old.iter().position(|o| o == entry).map_or_else(|| Channel::default_of(dir), |i| old_settings[i].clone())).collect();
        Ok(())
    }

    fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError> {
        let mut st = self.lock();
        self.lost_at(&mut st, "rates")?;
        st.calls.push(format!("rates {} {chan}", dir.name()));
        if chan >= st.spec[dir as usize].len() {
            return Err(DeviceError::failed(format!("fake: no {} channel {chan}", dir.name())));
        }
        let nth = st.rate_reads;
        st.rate_reads += 1;
        if let Some(index) = self.config.faults.iter().position(|fault| *fault == FakeFault::RatesMismatch(nth)).filter(|index| !st.fired[*index]) {
            st.fired[index] = true;
            return Ok(vec![(1.0, 1.0, 0.0)]);
        }
        if self.config.rates_before_open && !st.opened[dir as usize].contains(&chan) {
            // INFERRED (design 33 D5): UHD's X3x0 reports `[1.0, 1.0, 0.0]` before the
            // DDC's chain is connected; BP0 measures the hardware.
            return Ok(vec![(1.0, 1.0, 0.0)]);
        }
        Ok(ezsdr_radio::x3xx::rates(self.config.master_clock_rate).into_iter().map(|rate| (rate, rate, 0.0)).collect())
    }

    fn set_sources(&self, clock: &str, time: &str) -> Result<(), DeviceError> {
        let mut st = self.lock();
        self.lost(&st)?;
        st.calls.push(format!("set_sources {clock} {time}"));
        if self.config.faults.contains(&FakeFault::ReferenceDoesNotLock) {
            return Err(DeviceError::failed(format!("uhd_usrp_set_clock_source: UHD error 44: RuntimeError: Reference Clock PLL failed to lock to {clock} source.")));
        }
        Ok(())
    }

    fn set_time_now(&self, ticks: i64) -> Result<(), DeviceError> {
        let mut st = self.lock();
        self.lost(&st)?;
        st.calls.push(format!("set_time_now {ticks}"));
        #[cfg(test)]
        {
            let mut ignored = self.ignore_set_time_now.lock().unwrap_or_else(|e| e.into_inner());
            if *ignored > 0 {
                *ignored -= 1;
                return Ok(());
            }
        }
        // One host instant for the fold and for the new origin, as the arm path takes: a PPS edge between two reads would be latched with the old count and then read as the new one's.
        // The Replay block's timeline first runs to the old clock's now (so a poll before and after the preset give one outcome), then moves with the new count (UR-33).
        let at = self.host.now();
        self.fold_at(&mut st, at)?;
        let old_now = self.count_at(&st, at).unwrap_or(i64::MAX);
        st.replay.line.advance(old_now);
        self.rp_advance_rx(&mut st, old_now);
        st.pps_arm = None;
        st.zero = at;
        st.offset = ticks;
        let new_now = self.count_at(&st, at).unwrap_or(i64::MAX);
        if let (true, Some(delta)) = (old_now != i64::MAX && new_now != i64::MAX, new_now.checked_sub(old_now)) {
            st.replay.line.rebase(delta, new_now);
            st.replay.rx_rebase(delta, new_now);
        }
        for streamer in st.tx.values_mut() {
            streamer.radio.reset_clock();
            streamer.duc.burst = false;
            streamer.duc.has_time = false;
            streamer.duc.time = None;
            streamer.duc.eob_lost = false;
        }
        st.tx_drains.clear();
        st.tx_samples.clear();
        st.orphans.clear();
        for streamer in st.rx.values_mut() {
            streamer.next = None;
            streamer.end = None;
            streamer.then = None;
            streamer.restart = false;
            streamer.survivor = false;
            streamer.late = None;
        }
        Ok(())
    }

    fn time_now(&self) -> Result<i64, DeviceError> {
        if self.unreachable() {
            return Err(self.timed_out());
        }
        let slow = {
            let st = self.lock();
            self.config.faults.iter().any(|f| matches!(f, FakeFault::SlowTimeRead(at) if self.now(&st) >= self.ticks_of(*at)))
        };
        if slow {
            self.host.sleep(Duration::from_millis(5));
        }
        #[cfg(test)]
        {
            let once = self.slow_next_read.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(d) = once {
                self.host.sleep(d);
            }
            let every = *self.slow_every_read.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(d) = every {
                self.host.sleep(d);
            }
            if let Some(error) = self.fail_next_time_now.lock().unwrap_or_else(|e| e.into_inner()).take() {
                return Err(error);
            }
        }
        let mut st = self.lock();
        self.lost_at(&mut st, "time_now")?;
        #[cfg(test)]
        {
            let nth = st.named_calls["time_now"] - 1;
            let step = {
                let mut knob = self.step_back_read.lock().unwrap_or_else(|e| e.into_inner());
                match *knob {
                    Some((n, ticks)) if n == nth => knob.take().map(|_| ticks),
                    _ => None,
                }
            };
            if let Some(ticks) = step {
                self.fold(&mut st)?;
                st.offset -= ticks;
            }
        }
        for (index, fault) in self.config.faults.iter().enumerate() {
            match fault {
                FakeFault::TimeReadFailsFor(at, length) if self.now(&st) >= self.ticks_of(*at) && self.now(&st) < self.ticks_of(*at + *length) => {
                    return Err(DeviceError::failed("fake: the time read failed for a while"));
                }
                FakeFault::StepBack(at, ticks) if self.due(&st, index, *at) => {
                    st.fired[index] = true;
                    self.fold(&mut st)?;
                    st.offset -= ticks;
                }
                _ => {}
            }
        }
        self.count_at(&st, self.host.now())
    }

    fn time_last_pps(&self) -> Result<i64, DeviceError> {
        if self.unreachable() {
            return Err(self.timed_out());
        }
        #[cfg(test)]
        {
            let stall = {
                let mut from = self.slow_latch_read_from.lock().unwrap_or_else(|e| e.into_inner());
                match *from {
                    Some((at, d)) if self.host.now() >= at => from.take().map(|_| d),
                    _ => None,
                }
            };
            if let Some(d) = stall {
                self.host.sleep(d);
            }
            if let Some((used, limit)) = self.poll_budget.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                *used += 1;
                assert!(*used <= *limit, "the procedure spun: more than {limit} time_last_pps calls");
            }
            let early = {
                let mut from = self.early_latch_read_from.lock().unwrap_or_else(|e| e.into_inner());
                match *from {
                    Some((at, d)) if self.host.now() >= at => from.take().map(|_| d),
                    _ => None,
                }
            };
            if let Some(d) = early {
                // The knob is spent, so this is an ordinary read: sampled now, answered after the sleep.
                let sampled = self.time_last_pps();
                self.host.sleep(d);
                return sampled;
            }
        }
        let mut st = self.lock();
        self.lost_at(&mut st, "time_last_pps")?;
        st.calls.push("time_last_pps".to_owned());
        self.latched_at(&st, self.host.now())
    }

    fn set_time_next_pps(&self, ticks: i64) -> Result<(), DeviceError> {
        if self.unreachable() {
            return Err(self.timed_out());
        }
        #[cfg(test)]
        {
            let once = self.slow_next_arm.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(d) = once {
                self.host.sleep(d);
            }
        }
        let mut st = self.lock();
        self.lost_at(&mut st, "set_time_next_pps")?;
        st.calls.push(format!("set_time_next_pps {ticks}"));
        let at = self.host.now();
        self.fold_at(&mut st, at)?;
        // The call `lost_at` just counted: one counter for `LostOnCall` and `ArmLate`, so a failing call consumes an ordinal in both.
        let ordinal = st.named_calls["set_time_next_pps"] - 1;
        // UR-33: strictly the next PPS edge of the device (an arm at a whole second applies at the following one); a second arm before the edge replaces the first. `ArmLate`'s first
        // calls apply one edge later; a device with no PPS stores none.
        let late = self.config.faults.iter().any(|f| matches!(f, FakeFault::ArmLate(n) if ordinal < *n)) as u64;
        if !self.config.faults.contains(&FakeFault::NoPps) {
            st.pps_arm = Some(PpsArm { ticks, edge: self.pps_index(at) + 1 + late });
        }
        Ok(())
    }

    fn ref_locked(&self) -> Result<Option<bool>, DeviceError> {
        if self.unreachable() {
            return Err(self.timed_out());
        }
        let mut st = self.lock();
        self.lost_at(&mut st, "ref_locked")?;
        let now = self.now(&st);
        if self.config.faults.iter().any(|f| matches!(f, FakeFault::RefLockedFails(at) if now >= self.ticks_of(*at))) {
            return Err(DeviceError::failed("fake: the reference sensor read failed"));
        }
        let unlocked = self.config.faults.iter().any(|f| matches!(f, FakeFault::Unlocked(at) if now >= self.ticks_of(*at)));
        Ok(Some(!unlocked))
    }

    fn lo_locked(&self, dir: Dir, chan: usize) -> Result<Option<bool>, DeviceError> {
        let board = self.front_end(dir, chan)?;
        if board.starts_with("Basic") || board.starts_with("LF") {
            return Ok(None);
        }
        if self.unreachable() {
            return Err(self.timed_out());
        }
        let mut st = self.lock();
        self.lost_at(&mut st, "lo_locked")?;
        let channel = &mut st.settings[dir as usize][chan];
        let (hz, read) = (channel.freq, channel.lo_reads);
        channel.lo_reads += 1;
        if self.config.faults.contains(&FakeFault::LoReadFails(dir, chan, hz)) {
            return Err(DeviceError::failed("fake: the LO sensor read failed"));
        }
        let unlocked = self.config.faults.iter().any(|f| matches!(f, FakeFault::LoUnlocked { dir: d, chan: c, hz: at, reads } if (*d, *c, *at) == (dir, chan, hz) && read < *reads));
        Ok(Some(!unlocked))
    }

    fn apply(&self, dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError> {
        if self.unreachable() {
            return Err(self.timed_out());
        }
        let describe = |s: &Settings| {
            format!(
                "rate={} freq={} gain={} antenna={}",
                s.rate.map_or("-".to_owned(), |v| v.to_string()),
                s.freq.map_or("-".to_owned(), |v| v.to_string()),
                s.gain.map_or("-".to_owned(), |v| v.to_string()),
                s.antenna.as_deref().unwrap_or("-")
            )
        };
        self.host.sleep(self.config.apply_delay);
        let mut st = self.lock();
        self.lost_at(&mut st, "apply")?;
        if chan >= st.spec[dir as usize].len() {
            return Err(DeviceError::failed(format!("fake: no {} channel {chan}", dir.name())));
        }
        st.calls.push(format!("apply {} {chan} {}", dir.name(), describe(s)));
        if dir == Dir::Rx {
            if let Some(index) = self.config.faults.iter().position(|f| *f == FakeFault::RxApplyFails).filter(|i| !st.fired[*i]) {
                st.fired[index] = true;
                return Err(DeviceError::failed("fake: scripted refusal of the first receive apply"));
            }
        }
        if dir == Dir::Tx && s.freq.is_some_and(|freq| self.config.faults.contains(&FakeFault::TxApplyRefused(chan, freq))) {
            return Err(DeviceError::failed("fake: scripted refusal of a transmit apply"));
        }
        if let Some(rate) = s.rate {
            let seen = st.rates_seen.iter().filter(|seen| **seen == rate).count();
            st.rates_seen.push(rate);
            let wrong = self.config.faults.iter().find_map(|f| match f {
                FakeFault::WrongRate { claimed, applied, nth } if *claimed == rate && *nth == seen => Some(*applied),
                _ => None,
            });
            let n = ezsdr_radio::x3xx::clip_decimation(self.mcr() as u64, rate);
            st.settings[dir as usize][chan].rate = wrong.unwrap_or(self.mcr() as f64 / n as f64);
        }
        if let Some(freq) = s.freq {
            let tick = self.now(&st);
            if let Some(chain) = dsp_of(&mut st, dir, chan) {
                chain.log.push((tick, freq));
            }
        }
        let channel = &mut st.settings[dir as usize][chan];
        if let Some(freq) = s.freq {
            let off = self.config.faults.iter().find_map(|f| if let FakeFault::RxTunesOff(hz) = f { Some(*hz) } else { None });
            channel.freq = freq + off.filter(|_| dir == Dir::Rx).unwrap_or(0.0);
            channel.lo_reads = 0;
        }
        if let Some(gain) = s.gain {
            channel.gain = (gain * 2.0).round() / 2.0;
        }
        if let Some(antenna) = &s.antenna {
            channel.antenna = antenna.clone();
            // UR-33 (design 33 D16's read-back): a scripted front end whose getter answers
            // another name than the one it was set to.
            if let Some(wrong) = self.config.faults.iter().find_map(|f| match f {
                FakeFault::WrongAntenna { claimed, applied } if *claimed == antenna.as_str() => Some(*applied),
                _ => None,
            }) {
                channel.antenna = wrong.to_owned();
            }
        }
        // The antenna read back after an untimed change that named one (UR-2, design 33 D16).
        let antenna = s.antenna.as_ref().map(|_| channel.antenna.clone());
        Ok(Applied { rate: channel.rate, freq: channel.freq, gain: channel.gain, antenna })
    }

    fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        let mut st = self.lock();
        self.lost_at(&mut st, "rx_open")?;
        st.calls.push(format!("rx_open {stream} {channels:?}"));
        crate::replay::check_host_channels(st.replay.roles.as_deref().unwrap_or_default(), Dir::Rx, channels)?;
        // UHD reads an empty channel list as channel 0 (`sanitize_stream_args`, UR-33), and
        // `UhdDevice` sends it as channel 0: the streamer the fake opens is the device's.
        let channels: &[usize] = if channels.is_empty() { &[0] } else { channels };
        // UR-25, as `UhdDevice` does: this stream's old streamer goes before the new one is
        // made, so a refused reopen leaves the stream with none.
        let now = self.now(&st);
        let old = st.rx.remove(&stream);
        orphan_queued_start(&mut st, old, now);
        if let Some(index) = self.config.faults.iter().position(|f| *f == FakeFault::RxOpenFails).filter(|i| !st.fired[*i]) {
            st.fired[index] = true;
            return Err(DeviceError::failed("fake: uhd_usrp_get_rx_stream: scripted refusal of the first open"));
        }
        // UHD's graph refuses a second streamer on one front end — the radio block's output
        // port is already connected (`graph.cpp:179-184`, "Attempting to reconnect output
        // port!"; UR-33) —, the channel twice in one streamer included.
        let mut seen: Vec<usize> = Vec::new();
        for chan in channels {
            if chan >= &st.spec[Dir::Rx as usize].len() {
                return Err(DeviceError::failed(format!("fake: no rx channel {chan}")));
            }
            if seen.contains(chan) || st.rx.values().any(|streamer| streamer.channels.contains(chan)) {
                let message = "fake: uhd_usrp_get_rx_stream: UHD error 47: RfnocError: Attempting to reconnect output port!";
                if !seen.contains(chan) {
                    st.aborted.get_or_insert(format!("rx_open({stream}, {channels:?}): {message}"));
                }
                return Err(DeviceError::failed(message));
            }
            seen.push(*chan);
        }
        let mut streamer = RxStreamer::new(channels.to_vec());
        // The pending starts of this streamer's own channels, whatever its number and channel
        // order (INFERRED: the bench reopened one channel); the earliest sets the streamer's.
        let adopted: Vec<(i64, i64)> = channels.iter().filter_map(|chan| st.orphans.remove(chan)).filter(|(at, _)| *at >= now).collect();
        if let Some(&(at, ratio)) = adopted.iter().min() {
            streamer.begin(at, ratio);
        }
        st.rx.insert(stream, streamer);
        st.opened[Dir::Rx as usize].extend(channels.iter().copied());
        st.hosted[Dir::Rx as usize].extend(channels.iter().copied());
        Ok(())
    }

    fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
        self.start_rx(stream, at)
    }

    fn rx_packet_samples(&self, stream: usize) -> usize {
        if !self.lock().rx.contains_key(&stream) {
            return 0;
        }
        self.config.rx_packet.unwrap_or(0)
    }

    fn rx_stop(&self, stream: usize) -> Result<(), DeviceError> {
        if self.unreachable() {
            return Err(self.timed_out());
        }
        let mut st = self.lock();
        self.lost(&st)?;
        // The X3x0 stops a continuous stream at once: UHD 4.10's `radio_rx_core.v` takes STOP
        // outside its command FIFO, and "timed STOP commands are not supported" (VERIFIED on the
        // bench, design-notes §11 F1). What it produced before the stop is still delivered (the
        // bench: 1–2 blocks after it).
        st.calls.push(format!("rx_stop {stream} now"));
        let now = self.now(&st);
        if !st.rx.contains_key(&stream) {
            return Err(DeviceError::failed(format!("fake: receive stream {stream} is not open")));
        }
        let st = &mut *st;
        let overtaken = self.config.faults.iter().position(|f| *f == FakeFault::RestartOvertakesStop).filter(|i| !st.fired[*i]);
        let streamer = st.rx.get_mut(&stream).expect("checked");
        if std::mem::take(&mut streamer.restart) {
            if let Some(index) = overtaken {
                streamer.survivor = true;
                st.fired[index] = true;
                st.calls.push(format!("rx_restart_survived {stream}"));
                return Ok(());
            }
        }
        stop_streamer(streamer, now);
        Ok(())
    }

    fn rx_recv(&self, stream: usize, n: usize, timeout: Duration, one_packet: bool) -> RxRecv {
        if self.unreachable() {
            self.host.sleep(timeout);
            return RxRecv::Timeout;
        }
        let mut st = self.lock();
        if let Err(error) = self.lost(&st) {
            drop(st);
            self.host.sleep(timeout.min(Duration::from_millis(10)));
            return RxRecv::Failed(error);
        }
        if !st.rx.contains_key(&stream) {
            // As on `UhdDevice`, no streamer means no call; the wait keeps a caller that
            // measures clock time across a loop on the clock (UR-33, plan 30 §4.7).
            drop(st);
            self.host.sleep(timeout.min(Duration::from_millis(10)));
            return RxRecv::Failed(DeviceError::failed(format!("fake: receive stream {stream} is not open")));
        }
        st.rx_min_timeout = st.rx_min_timeout.min(timeout);
        st.rx_max_timeout = st.rx_max_timeout.max(timeout);
        let now = self.now(&st);
        // The stream's ratio: its first channel's rate (UHD's one rate per streamer).
        let ratio0 = st.rx[&stream].channels.first().and_then(|chan| st.settings[0].get(*chan)).map_or(1, |channel| self.ratio(channel.rate));
        {
            let streamer = st.rx.get_mut(&stream).expect("checked");
            if streamer.end.is_some_and(|end| streamer.next.is_none_or(|next| next >= end)) {
                // The stopped stream's tail is delivered; the next stream, if one was started.
                streamer.end = None;
                streamer.next = None;
                if let Some((at, _)) = streamer.then.take() {
                    if at < now {
                        streamer.late = Some(at);
                    } else {
                        streamer.begin(at, ratio0);
                    }
                }
            }
        }
        let (mut next, ratio) = match (st.rx[&stream].late, st.rx[&stream].next) {
            (Some(at), _) if now >= at => {
                st.rx.get_mut(&stream).expect("checked").late = None;
                return RxRecv::LateCommand;
            }
            (None, Some(next)) => (next, st.rx[&stream].ratio),
            _ => {
                // UHD's `recv` on a stopped stream waits its whole timeout.
                st.rx.get_mut(&stream).expect("checked").next = None;
                drop(st);
                self.host.sleep(timeout);
                return RxRecv::Timeout;
            }
        };
        let mut jumped = false;
        for (index, fault) in self.config.faults.iter().enumerate() {
            let at = match fault {
                FakeFault::Overflow(at) | FakeFault::SequenceError(at) | FakeFault::Alignment(at) | FakeFault::Jump(at) | FakeFault::Repeat(at) | FakeFault::RxPanic(at) | FakeFault::Silence(at) => {
                    self.ticks_of(*at)
                }
                _ => continue,
            };
            let silent = matches!(fault, FakeFault::Silence(_));
            if next < at || (st.fired[index] && !silent) {
                continue;
            }
            st.fired[index] = true;
            let block = n as i64 * ratio;
            match fault {
                FakeFault::Overflow(_) => {
                    // RM-17, UR-33: G plus the wait this call was handed, to the stream's next sample (UHD restarts after the call's packet wait, which `recv_timeout` hands as w).
                    let Some((restart, head_until)) = overflow_restart(next, next, self.restart_gap_ticks().saturating_add(self.ticks_of(timeout)), ratio) else {
                        // Past the range of a tick count: refused before the stream changes, and the fault stays armed.
                        st.fired[index] = false;
                        return RxRecv::Failed(DeviceError::failed("fake: an overflow restart past the end of the device's tick range"));
                    };
                    let streamer = st.rx.get_mut(&stream).expect("checked");
                    streamer.next = Some(restart);
                    streamer.restart = true;
                    streamer.head_until = head_until;
                    return RxRecv::Overflow { out_of_sequence: false };
                }
                FakeFault::SequenceError(_) => {
                    st.rx.get_mut(&stream).expect("checked").next = Some(next + block);
                    return RxRecv::Overflow { out_of_sequence: true };
                }
                FakeFault::Alignment(_) => {
                    st.rx.get_mut(&stream).expect("checked").next = Some(next + block);
                    return RxRecv::Alignment;
                }
                FakeFault::Jump(_) => {
                    next += block;
                    jumped = true;
                }
                FakeFault::Repeat(_) => {
                    if let Some(last) = st.rx[&stream].last {
                        next = last;
                    }
                }
                FakeFault::RxPanic(_) => panic!("fake: rx_recv panics"),
                FakeFault::Silence(_) => {
                    drop(st);
                    self.host.sleep(timeout);
                    return RxRecv::Timeout;
                }
                _ => unreachable!(),
            }
        }
        let behind = self.ticks_of(OVERRUN_BEHIND);
        let mut n = n as i64;
        if let Some(stop) = st.rx[&stream].end {
            n = n.min((stop - next + ratio - 1) / ratio).max(1);
        }
        let end = next + n * ratio;
        if now - end > behind {
            let gap_ticks = self.restart_gap_ticks().saturating_add(self.ticks_of(timeout));
            let Some((restart, head_until)) = overflow_restart(next, now, gap_ticks, ratio) else {
                return RxRecv::Failed(DeviceError::failed("fake: an overflow restart past the end of the device's tick range"));
            };
            let streamer = st.rx.get_mut(&stream).expect("checked");
            streamer.next = Some(restart);
            streamer.restart = true;
            streamer.head_until = head_until;
            return RxRecv::Overflow { out_of_sequence: false };
        }
        drop(st);
        // Whole packets as they reach the host, each waited for up to the timeout, as
        // UHD's `recv` does; one that does not come in time cuts the call short, and the
        // next call waits as usual (UHD caches no timeout: `rx_streamer_impl.hpp`). The
        // packets are the stream's, on its own grid from its start: a sample is there
        // once the packet holding it is, and the rest of a packet a call left comes at once
        // (Review O, N-2).
        let latency = self.ticks_of(self.config.rx_latency);
        let origin = self.lock().rx[&stream].origin;
        let patience = self.ticks_of(timeout);
        let mut got = 0i64;
        while got < n {
            let k = (next - origin) / ratio + got;
            let (mut take, packet_end) = match self.config.rx_packet {
                Some(p) => {
                    let p = p.max(1) as i64;
                    let end = (k / p + 1) * p;
                    ((end - k).min(n - got), origin + end * ratio)
                }
                None => (n - got, next + n * ratio),
            };
            let (waiting, stop) = {
                let st = self.lock();
                (self.now(&st), st.rx.get(&stream).and_then(|streamer| streamer.end))
            };
            if let Some(stop) = stop {
                // Stopped meanwhile: nothing produced after the stop ever comes.
                take = take.min(((stop - next + ratio - 1) / ratio - got).max(0));
                if take == 0 {
                    self.host.sleep(timeout);
                    if got == 0 {
                        return RxRecv::Timeout;
                    }
                    break;
                }
            }
            // A stopped stream's last packet ends at the stop.
            let ready = stop.map_or(packet_end, |stop| packet_end.min(stop.max(next + (got + take) * ratio))) + latency;
            if ready - waiting > patience {
                if got == 0 {
                    self.host.sleep(timeout);
                    return RxRecv::Timeout;
                }
                break;
            }
            loop {
                let st = self.lock();
                let now = self.now(&st);
                drop(st);
                if now >= ready {
                    break;
                }
                self.sleep_ticks((ready - now).min(self.ticks_of(Duration::from_millis(5))));
            }
            got += take;
            if one_packet {
                break;
            }
        }
        let mut st = self.lock();
        if let Some(stop) = st.rx.get(&stream).and_then(|streamer| streamer.end) {
            // Stopped during the wait: nothing produced after the stop.
            got = got.min(((stop - next + ratio - 1) / ratio).max(0));
        }
        if got == 0 {
            return RxRecv::Timeout;
        }
        let channels = st.rx[&stream].channels.clone();
        let head_until = st.rx[&stream].head_until;
        let delay = self.config.loopback_delay_samples * ratio;
        let samples = channels
            .iter()
            .map(|chan| {
                let end = next + got * ratio;
                let constant = (freq_constant(&st, Dir::Rx, *chan, next, end), freq_constant(&st, Dir::Tx, *chan, next - delay, end - delay));
                (0..got).map(|i| if next + i * ratio < head_until { [0, 0] } else { self.sample_at(&st, *chan, next + i * ratio, ratio, constant) }).collect()
            })
            .collect();
        let _ = jumped;
        {
            let streamer = st.rx.get_mut(&stream).expect("checked");
            streamer.last = Some(next);
            streamer.restart = false;
            if streamer.next.is_some() {
                streamer.next = Some(next + got * ratio);
            }
        }
        let horizon = next + got * ratio - 2 * self.mcr();
        for channel in st.tx_samples.values_mut() {
            channel.retain(|start, (ratio, v)| start + v.len() as i64 * *ratio > horizon);
        }
        RxRecv::Samples { first_tick: next, samples }
    }

    fn tx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        let mut st = self.lock();
        self.lost_at(&mut st, "tx_open")?;
        st.calls.push(format!("tx_open {stream} {channels:?}"));
        crate::replay::check_host_channels(st.replay.roles.as_deref().unwrap_or_default(), Dir::Tx, channels)?;
        let nth = st.tx_opens;
        st.tx_opens += 1;
        // As on the receive side: an empty channel list is channel 0 (UR-33).
        let channels: &[usize] = if channels.is_empty() { &[0] } else { channels };
        // As on the receive side, this stream's old streamer goes before the new one is
        // made, and the graph refuses a second streamer on one front end: "Attempting to
        // reconnect input port!" (`graph.cpp:188-197`; UR-33).
        retire_tx(&mut st, stream);
        if let Some(index) = self.config.faults.iter().position(|fault| *fault == FakeFault::TxOpenFails(nth)).filter(|index| !st.fired[*index]) {
            st.fired[index] = true;
            return Err(DeviceError::failed("fake: scripted refusal of transmit open"));
        }
        let mut seen: Vec<usize> = Vec::new();
        for chan in channels {
            if chan >= &st.spec[Dir::Tx as usize].len() {
                return Err(DeviceError::failed(format!("fake: no tx channel {chan}")));
            }
            if seen.contains(chan) || st.tx.values().any(|streamer| streamer.channels.contains(chan)) {
                let message = "fake: uhd_usrp_get_tx_stream: UHD error 47: RfnocError: Attempting to reconnect input port!";
                if !seen.contains(chan) {
                    st.aborted.get_or_insert(format!("tx_open({stream}, {channels:?}): {message}"));
                }
                return Err(DeviceError::failed(message));
            }
            seen.push(*chan);
        }
        // The FPGA keeps draining what the old streamer's radio dropped (UR-33).
        let mut streamer = TxStreamer::new(channels.to_vec(), self.mcr());
        streamer.radio.drain = st.tx_drains.remove(&stream);
        st.tx.insert(stream, streamer);
        st.opened[Dir::Tx as usize].extend(channels.iter().copied());
        st.hosted[Dir::Tx as usize].extend(channels.iter().copied());
        Ok(())
    }

    fn tx_send(&self, stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: Duration) -> Result<usize, DeviceError> {
        #[cfg(test)]
        if let Some((entered, release)) = self.tx_send_gate.lock().unwrap().take() {
            assert!(sob && eob && samples.first().is_some_and(|samples| !samples.is_empty()), "the test gate is for a payload-bearing SOB/EOB send");
            let _ = entered.send(());
            let _ = release.recv();
        }
        #[cfg(test)]
        if eob {
            if let Some(error) = self.eob_error.lock().unwrap().clone() {
                return Err(error);
            }
        }
        if self.unreachable() {
            self.host.sleep(timeout.min(Duration::from_millis(100)));
            return Ok(0);
        }
        if at.is_some() && self.config.faults.contains(&FakeFault::TxBlocks) {
            loop {
                // A permanent host stop, not a clock wait: the participant stays busy and
                // the manual clock stays frozen (the wedged test keeps the real clock).
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        for fault in &self.config.faults {
            if let FakeFault::SlowSend(delay) = fault {
                self.host.sleep(*delay);
            }
        }
        // As `UhdDevice` refuses them before the C call (UR-3, UR-33): a send carries one
        // buffer per channel of its streamer, none shorter than the first.
        {
            let st = self.lock();
            let Some(streamer) = st.tx.get(&stream) else {
                return Err(DeviceError::failed(format!("fake: transmit stream {stream} is not open")));
            };
            if samples.len() != streamer.channels.len() {
                return Err(DeviceError::failed(format!("fake: {} buffers for {} channels", samples.len(), streamer.channels.len())));
            }
            let n = samples.first().map_or(0, |s| s.len());
            if samples.iter().any(|samples| samples.len() < n) {
                return Err(DeviceError::failed(format!("fake: a transmit channel buffer is shorter than {n} samples")));
            }
        }
        // UHD sends an empty end-of-burst as one zero sample: a CHDR packet carries at
        // least one (`tx_streamer_impl.hpp:266–276`; the bench: `hw_b8_raw_empty_eob_gap`).
        let zero: Vec<Iq> = vec![[0, 0]];
        let padded: Vec<&[Iq]> = vec![&zero; samples.len().max(1)];
        let samples = if eob && samples.first().is_none_or(|s| s.is_empty()) { &padded[..] } else { samples };
        let n = samples.first().map_or(0, |s| s.len());
        // `ShortSend`, `FailSend`, `StalledSend`: what this send takes, if it is cut.
        let nth = (n >= 1).then(|| {
            let mut st = self.lock();
            st.tx_sends += 1;
            st.tx_sends - 1
        });
        #[cfg(test)]
        if nth.is_some() {
            let hook = self.on_next_send.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let cut = nth.and_then(|nth| {
            self.config.faults.iter().find_map(|fault| match fault {
                FakeFault::ShortSend(k) if *k == nth => Some((n / 2, false)),
                FakeFault::FailSend(k) if *k == nth => Some((n / 2, true)),
                FakeFault::StalledSend(k) if *k == nth => Some((0, false)),
                _ => None,
            })
        });
        let (short, fail, took) = match cut {
            Some((took, fail)) => (true, fail, took),
            None => (false, false, n),
        };
        if short && took == 0 {
            // `FailSend` fails even with nothing taken, a one-sample send included (Review R,
            // NB-R3).
            let what = if fail { "failed" } else { "stalled" };
            self.lock().calls.push(format!("tx_send n=0 {what} sob={sob} eob={eob}"));
            return if fail { Err(DeviceError::failed("fake: the send failed after half its samples")) } else { Ok(0) };
        }
        let half: Vec<&[Iq]> = samples.iter().map(|s| &s[..took]).collect();
        let (samples, eob) = if short { (&half[..], false) } else { (samples, eob) };
        let n = samples.first().map_or(0, |s| s.len());
        let cursor = {
            let mut st = self.lock();
            self.lost(&st)?;
            let now = self.now(&st);
            // The stream's ratio: its first channel's rate (UHD's one rate per streamer).
            let ratio = st.tx.get(&stream).and_then(|streamer| streamer.channels.first().copied()).and_then(|chan| st.settings[1].get(chan)).map_or(1, |channel| self.ratio(channel.rate));
            let channels = st.tx.get(&stream).map(|streamer| streamer.channels.clone()).ok_or_else(|| DeviceError::failed(format!("fake: transmit stream {stream} is not open")))?;
            let mut stale_header = None;
            if sob && at.is_some() {
                for chan in &channels {
                    if let Some(chain) = dsp_of(&mut st, Dir::Tx, *chan) {
                        if chain.tx_header_stale {
                            stale_header = chain.tx_header.max(stale_header);
                        }
                    }
                }
            }
            let Fake { tx, tx_samples, restarts, unended, calls, send_trace, .. } = &mut *st;
            if send_trace.1.len() < send_trace.0 && n > 0 {
                send_trace.1.push(SendRecord { stream, at, sob, eob, samples: samples.iter().map(|s| s[..n].to_vec()).collect() });
            }
            calls.push(format!("tx_send {stream} n={n} at={} sob={sob} eob={eob}", at.map_or("-".to_owned(), |t| t.to_string())));
            let Some(streamer) = tx.get_mut(&stream) else {
                return Err(DeviceError::failed(format!("fake: transmit stream {stream} is not open")));
            };
            // The DUC consumes samples and its EOB before the downstream radio applies packet
            // policy. A rejected packet still advances or ends this upstream burst.
            let packet = streamer.duc.packet(at, sob, eob, n, ratio, stale_header);
            let radio_interval = streamer.radio.packet(
                &packet,
                now,
                channels.len(),
                self.config.faults.contains(&FakeFault::DropBurstAck) || nth.is_some_and(|nth| self.config.faults.contains(&FakeFault::DropAckOfSend(nth))),
                unended,
                restarts,
            );
            if let Some((start, _)) = radio_interval {
                if n > 0 {
                    for (position, chan) in channels.iter().enumerate() {
                        if let Some(samples) = samples.get(position) {
                            tx_samples.entry(*chan).or_default().insert(start, (ratio, samples[..n].to_vec()));
                        }
                    }
                }
            }
            let passing = (packet.timed && n > 0).then(|| {
                let (from, to) = radio_interval.unwrap_or_else(|| {
                    let from = packet.radio_time.unwrap_or(now);
                    (from, from + n as i64 * ratio)
                });
                (from, to, packet.logical_start.unwrap_or(from), channels.clone())
            });
            (streamer.radio.cursor, passing, packet.clear_header, channels, radio_interval.is_some())
        };
        let (cursor, passing, clear_header, channels, accepted) = cursor;
        // Record DUC sample flow even when radio policy drops its packet.
        if let Some((from, to, logical, channels)) = passing {
            let mut st = self.lock();
            for chan in channels {
                if let Some(chain) = dsp_of(&mut st, Dir::Tx, chan) {
                    chain.tx_header = Some(logical.saturating_add(to.saturating_sub(from)));
                    chain.tx_header_stale = false;
                }
            }
        }
        if clear_header {
            clear_tx_header(&mut self.lock(), &channels);
        }
        if !accepted {
            return Ok(n);
        }
        // Flow control: at most 50 ms ahead of the device's time (UR-33).
        let deadline = self.host.now() + timeout;
        loop {
            let now = {
                let st = self.lock();
                self.now(&st)
            };
            let ahead = cursor - now - self.ticks_of(TX_AHEAD);
            if ahead <= 0 || self.host.now() >= deadline {
                break;
            }
            self.sleep_ticks(ahead.min(self.ticks_of(Duration::from_millis(5))));
        }
        if fail {
            return Err(DeviceError::failed("fake: the send failed after half its samples"));
        }
        Ok(n)
    }

    fn tx_async(&self, stream: usize, timeout: Duration) -> Result<Option<TxReport>, DeviceError> {
        let deadline = self.host.now() + timeout;
        loop {
            let wait = {
                let mut st = self.lock();
                // As on `UhdDevice`, no streamer means no call, and no call fails; its queue is
                // the streamer's, so there is none to read (UR-33).
                if !st.tx.contains_key(&stream) {
                    drop(st);
                    if !timeout.is_zero() {
                        self.host.sleep(timeout);
                    }
                    return Ok(None);
                }
                self.lost(&st)?;
                let now = self.now(&st);
                for fault in &self.config.faults {
                    if let FakeFault::TxAsyncFails(at, lost) = fault {
                        if now >= self.ticks_of(*at) {
                            if *lost {
                                st.gone = true;
                                self.marked_lost.store(true, Ordering::Release);
                            }
                            return Err(DeviceError { lost: *lost, message: "fake: uhd_tx_streamer_recv_async_msg failed".to_owned(), device: None, reached: true });
                        }
                    }
                }
                let mut scripted = Vec::new();
                for (index, fault) in self.config.faults.iter().enumerate() {
                    if let FakeFault::TxReport(at, code) = fault {
                        if self.due(&st, index, *at) {
                            st.fired[index] = true;
                            scripted.push(*code);
                        }
                    }
                }
                let now = self.now(&st);
                let streamer = st.tx.get_mut(&stream).expect("checked");
                for code in scripted {
                    streamer.radio.reports.push_back(TxReport { code, tick: Some(now), channel: 0 });
                }
                if streamer.radio.active && now > streamer.radio.cursor {
                    // The radio went idle at the underflow; the DUC's burst timeline remains live.
                    streamer.radio.active = false;
                    let tick = Some(streamer.radio.cursor);
                    if let Burst::Armed(_) = streamer.radio.burst {
                        // UR-33: this report is the open short burst's one Underflow per channel, so its next packet is refused without another.
                        streamer.radio.burst = Burst::Timed;
                        for channel in 0..streamer.channels.len() {
                            streamer.radio.reports.push_back(TxReport { code: TxCode::Underflow, tick, channel });
                        }
                    } else {
                        streamer.radio.reports.push_back(TxReport { code: TxCode::Underflow, tick, channel: 0 });
                    }
                }
                // The EOB ack is timestamped at the last sample's strobe and cannot precede it.
                if streamer.radio.reports.front().is_some_and(|r| r.code != TxCode::BurstAck || r.tick.is_none_or(|t| t <= now)) {
                    return Ok(streamer.radio.reports.pop_front());
                }
                let remaining = deadline.saturating_sub(self.host.now());
                if remaining.is_zero() {
                    return Ok(None);
                }
                let until_ack = streamer.radio.reports.front().and_then(|report| report.tick).filter(|tick| *tick > now).map(|tick| {
                    let ticks = (tick - now) as i128;
                    let nanos = (ticks * 1_000_000_000 + i128::from(self.config.master_clock_rate) - 1) / i128::from(self.config.master_clock_rate);
                    Duration::from_nanos(nanos.max(1).min(u64::MAX as i128) as u64)
                });
                until_ack.map_or(remaining, |duration| duration.min(remaining))
            };
            // A read with no report waits its bound; the open flush's clock can expire it.
            self.host.sleep(wait);
        }
    }

    fn rx_close(&self, stream: usize) {
        let mut st = self.lock();
        st.calls.push(format!("rx_close {stream}"));
        let now = self.now(&st);
        let old = st.rx.remove(&stream);
        orphan_queued_start(&mut st, old, now);
    }

    fn tx_close(&self, stream: usize) {
        let mut st = self.lock();
        st.calls.push(format!("tx_close {stream}"));
        retire_tx(&mut st, stream);
    }

    fn close_streams(&self) {
        // UR-2, UR-16: every streamer of both directions, as UHD frees each of a device's.
        let mut st = self.lock();
        st.calls.push("close_streams".to_owned());
        let now = self.now(&st);
        for streamer in std::mem::take(&mut st.rx).into_values() {
            orphan_queued_start(&mut st, Some(streamer), now);
        }
        let streams: Vec<usize> = st.tx.keys().copied().collect();
        for stream in streams {
            retire_tx(&mut st, stream);
        }
    }

    fn mark_lost(&self) {
        self.marked_lost.store(true, Ordering::Release);
        self.lock().calls.push("mark_lost".to_owned());
    }

    fn raise_thread_priority(&self) -> Result<(), DeviceError> {
        Ok(())
    }

    fn replay_open(&self, roles: &[ReplayRole]) -> Result<ReplayInfo, DeviceError> {
        self.rp_open(roles)
    }
    fn replay_rx_start(&self, port: usize, radio_samples: u64, at: i64) -> Result<(), DeviceError> {
        self.rp_rx_start(port, radio_samples, at)
    }

    fn replay_recv(&self, port: usize, buf: &mut [Iq], timeout: Duration) -> Result<ReplayRecv, DeviceError> {
        self.rp_recv(port, buf, timeout)
    }

    fn replay_rx_stop(&self, port: Option<usize>) -> Result<(), DeviceError> {
        self.rp_rx_stop(port)
    }
    fn replay_record(&self, port: usize, offset_bytes: u64, bytes: u64) -> Result<(), DeviceError> {
        self.rp_record(port, offset_bytes, bytes)
    }
    fn replay_send(&self, port: usize, samples: &[Iq], timeout: Duration) -> Result<usize, DeviceError> {
        self.rp_send(port, samples, timeout)
    }
    fn replay_fullness(&self, port: usize) -> Result<u64, DeviceError> {
        self.rp_fullness(port)
    }
    fn replay_record_restart(&self, port: usize) -> Result<(), DeviceError> {
        self.rp_restart(port)
    }
    fn replay_play(&self, play: &ReplayPlay) -> Result<PlayOutcome, DeviceError> {
        self.rp_play(play)
    }
    fn replay_stop(&self, port: usize) -> Result<(), DeviceError> {
        self.rp_stop(port)
    }
    fn replay_poll(&self) -> Result<ReplayPoll, DeviceError> {
        self.rp_poll()
    }
}

/// The fake's restart after an overrun: the first tick of the stream's grid at or after `now` plus the profile's gap plus the wait the call that found the overflow was handed (`timeout_ticks`),
/// from its cursor `next` (the fake's own formula; RM-17: G + w).
#[cfg(test)]
pub(crate) fn restart_from(next: i64, now: i64, timeout_ticks: i64) -> i64 {
    let ratio = 200; // 200 MHz master clock / 1 MS/s: one sample is 200 ticks.
    let gap_ticks = ezsdr_radio::x3xx::timing().overflow_restart_gap_ns * 200_000_000 / 1_000_000_000;
    next + (now + gap_ticks + timeout_ticks - next + ratio - 1) / ratio * ratio
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::mpsc::channel;

    #[test]
    fn ur_33_the_idle_ramp_is_the_index_as_a_wrapping_int16() {
        // Literals, so the oracle is not the production expression.
        for (index, code) in [(0, 0), (1, 1), (32_767, 32_767), (32_768, -32_768), (65_535, -1), (65_536, 0), (-1, -1)] {
            assert_eq!(idle_ramp(index), [code, 0], "index {index}");
        }
    }

    #[test]
    fn ur_33_a_close_of_an_unopened_stream_does_nothing() {
        let device = FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() });
        device.rx_close(3);
        device.tx_close(3);
        device.rx_open(0, &[0]).unwrap();
        device.rx_close(0);
        device.rx_open(1, &[0]).unwrap();
        device.tx_open(0, &[0]).unwrap();
        device.tx_close(0);
        device.tx_open(1, &[0]).unwrap();
        assert!(
            device.calls().ends_with(&[
                "rx_close 3".to_owned(),
                "tx_close 3".to_owned(),
                "rx_open 0 [0]".to_owned(),
                "rx_close 0".to_owned(),
                "rx_open 1 [0]".to_owned(),
                "tx_open 0 [0]".to_owned(),
                "tx_close 0".to_owned(),
                "tx_open 1 [0]".to_owned(),
            ]),
            "{:?}",
            device.calls()
        );
    }

    #[test]
    fn ur_33_a_real_fake_s_time_counts_from_its_own_creation() {
        // R07: a real-clock fake's zero — the origin of its time and of its faults' deadlines
        // — is the process-wide real clock's reading at its creation, bracketed by readings
        // just before and after it, not that clock's origin. A bracket, not a bound: it holds
        // however long this thread is descheduled (R12).
        let host = real_host();
        std::thread::sleep(Duration::from_millis(2));
        let before = host.now();
        let fake = FakeDevice::new(FakeConfig::default());
        let after = host.now();
        let zero = fake.lock().zero;
        assert!(before <= zero && zero <= after, "zero {zero:?} is not its creation, within [{before:?}, {after:?}]");
    }

    // The fake's receive strictness (UR-33; Review N, T2), each scenario run on participants of
    // the fake's manual clock (M1): the device's time moves only while they wait on it, so its
    // instants do not depend on the host's scheduling, and the wall clock is only the guard
    // (plan 30 D2: these were integration tests whose plain test threads a loaded host delayed).

    /// Root ticks of `n` milliseconds on the fake's 200 MHz master clock.
    fn ms(n: i64) -> i64 {
        n * 200_000
    }

    /// A fake on a manual host clock.
    fn manual(config: FakeConfig) -> Arc<FakeDevice> {
        Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..config }))
    }

    /// The receive link as the bench measured it (INFERRED from its stops: 2–4 ms), with the
    /// X300's 1 996-sample packets.
    fn bench_link(latency_ms: u64) -> FakeConfig {
        FakeConfig { rx_latency: Duration::from_millis(latency_ms), rx_packet: Some(1_996), ..FakeConfig::default() }
    }

    /// Runs `f` on a participant of `device`'s clock and returns what it returns, failing after a
    /// wall bound instead of hanging on a clock that freezes.
    fn participant<T: Send + 'static>(device: &Arc<FakeDevice>, f: impl FnOnce(Arc<FakeDevice>) -> T + Send + 'static) -> T {
        const BOUND: Duration = Duration::from_secs(10);
        let (done, result) = channel();
        let receiver = device.clone();
        device
            .host()
            .spawn("receiver", move || {
                let _ = done.send(f(receiver));
            })
            .unwrap();
        result.recv_timeout(BOUND).unwrap_or_else(|e| panic!("the receiver's result within {BOUND:?}: {e}"))
    }

    /// Opens channel 0 at 1 MS/s as stream 0 and starts it 5 000 samples ahead; returns the
    /// start.
    fn start_rx(device: &FakeDevice) -> i64 {
        device.set_time_now(0).unwrap();
        device.apply(Dir::Rx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
        device.rx_open(0, &[0]).unwrap();
        let start = (device.time_now().unwrap() / 200 + 5_000) * 200;
        device.rx_start(0, start).unwrap();
        start
    }

    /// Every block's (first tick, length) until `until` or two timeouts in a row.
    fn blocks_until(device: &FakeDevice, until: impl Fn(&[(i64, usize)]) -> bool) -> Vec<(i64, usize)> {
        let mut blocks = Vec::new();
        let mut timeouts = 0;
        while timeouts < 2 && !until(&blocks) {
            match device.rx_recv(0, 2_000, Duration::from_millis(50), false) {
                RxRecv::Samples { first_tick, samples } => {
                    timeouts = 0;
                    blocks.push((first_tick, samples[0].len()));
                }
                RxRecv::Timeout => timeouts += 1,
                other => panic!("{other:?}"),
            }
        }
        blocks
    }

    /// The tick after the last sample of `blocks` (at 1 MS/s), 0 when there are none.
    fn end_of(blocks: &[(i64, usize)]) -> i64 {
        blocks.last().map_or(0, |(t, n)| t + *n as i64 * 200)
    }

    #[test]
    fn ur_33_a_stopped_stream_s_tail_comes_before_the_next_stream() {
        // The bench: 1–2 blocks after an untimed stop. The stop's tail, then the next stream from
        // its start. On the bench's 3 ms link the receiver is behind the device when it stops.
        let device = manual(bench_link(3));
        let (stopped, next, blocks) = participant(&device, |device| {
            let start = start_rx(&device);
            let _ = blocks_until(&device, |b| end_of(b) >= start + ms(20));
            let stopped = device.time_now().unwrap();
            device.rx_stop(0).unwrap();
            let next = (stopped / 200 + 30_000) * 200;
            device.rx_start(0, next).unwrap();
            (stopped, next, blocks_until(&device, |b| b.iter().any(|(t, _)| *t >= next)))
        });
        let tail: Vec<_> = blocks.iter().filter(|(t, _)| *t < stopped).collect();
        assert!(!tail.is_empty(), "no tail: {blocks:?}");
        let first_new = blocks.iter().position(|(t, _)| *t >= next).expect("the next stream");
        assert!(blocks[..first_new].iter().all(|(t, _)| *t < stopped), "{blocks:?}");
        assert_eq!(blocks[first_new].0, next);
    }

    #[test]
    fn ur_33_a_stopped_stream_s_recv_waits_its_whole_timeout() {
        // design-notes §11 F2: UHD's `recv` on a stopped stream waits its whole timeout, here on
        // the device's own clock.
        let device = manual(FakeConfig::default());
        let (got, waited) = participant(&device, |device| {
            let _ = start_rx(&device);
            device.rx_stop(0).unwrap();
            let _ = blocks_until(&device, |_| false);
            let begun = device.host().now();
            let got = device.rx_recv(0, 2_000, Duration::from_millis(60), false);
            (got, device.host().now() - begun)
        });
        assert_eq!(got, RxRecv::Timeout);
        assert!(waited >= Duration::from_millis(60), "the stopped stream's call waited {waited:?} of the device's clock");
    }

    #[test]
    fn ur_33_a_recv_cut_short_by_a_packet_s_timeout_returns_what_it_has() {
        // UHD's `recv` waits for each packet up to its timeout and returns what it has; it caches
        // no timeout, so the next call waits as usual (`rx_streamer_impl.hpp:25–47`; Review O,
        // N-1). A stream on the bench's link stopped 8 ms into a 20 ms request, by a second
        // participant: the stop lands 8 ms of device time after the request began, inside it —
        // a plain thread's stopper let a loaded host finish the request first (plan 30 D2).
        let device = manual(bench_link(1));
        let (from, stop, cut, next, waited) = participant(&device, |device| {
            let start = start_rx(&device);
            let from = end_of(&blocks_until(&device, |b| end_of(b) >= start + ms(10)));
            // This participant is busy, so the clock stands still until both the stopper's sleep
            // and the request's first packet wait have begun: the stop is 8 ms after this read.
            let stop = device.time_now().unwrap() + ms(8);
            let (stopper, clock) = (device.clone(), device.host());
            let stopping = device
                .host()
                .spawn("stopper", move || {
                    clock.sleep(Duration::from_millis(8));
                    stopper.rx_stop(0).unwrap();
                })
                .unwrap();
            let cut = device.rx_recv(0, 20_000, Duration::from_millis(5), false);
            stopping.join().unwrap();
            let begun = device.host().now();
            let next = device.rx_recv(0, 2_000, Duration::from_millis(50), false);
            (from, stop, cut, next, device.host().now() - begun)
        });
        let RxRecv::Samples { first_tick, samples } = cut else { panic!("the request cut short returned {cut:?}") };
        let end = first_tick + samples[0].len() as i64 * 200;
        // Every sample produced before the stop, from where the stream was, and none after it.
        assert!(first_tick == from && end >= stop && end - 200 < stop, "the request cut short returned [{first_tick}, {end}) of the stream at {from} stopped at {stop}");
        assert_eq!(next, RxRecv::Timeout, "the call after it");
        assert!(waited >= Duration::from_millis(50), "the call after it waited {waited:?} of the device's clock, not its whole timeout");
    }

    #[test]
    fn ur_33_a_recv_on_a_stream_with_no_streamer_waits_its_10_ms() {
        // UR-33: a call naming a stream no streamer is open for does not return at once as
        // `UhdDevice`'s does — `rx_recv` waits at most 10 ms of its host clock and then fails
        // —, so a caller that measures clock time across a loop waits on the clock in every
        // pass (plan 30 §4.7). The manual clock makes the wait exact.
        let device = manual(FakeConfig::default());
        let (got, waited) = participant(&device, |device| {
            let begun = device.host().now();
            let got = device.rx_recv(0, 2_000, Duration::from_millis(60), false);
            (got, device.host().now() - begun)
        });
        assert!(matches!(got, RxRecv::Failed(_)), "{got:?}");
        assert_eq!(waited, Duration::from_millis(10), "the failed call waited {waited:?} of the device's clock, not its 10 ms");
    }

    #[test]
    fn ur_33_a_report_read_on_a_stream_with_no_streamer_waits_its_timeout() {
        // UR-33: `tx_async` with no streamer is a read that finds no report after its whole
        // timeout, as the shutdown's ACK reads do (UR-26, plan 30 §4.7).
        let device = manual(FakeConfig::default());
        let (report, waited) = participant(&device, |device| {
            let begun = device.host().now();
            let report = device.tx_async(0, Duration::from_millis(60)).unwrap();
            (report, device.host().now() - begun)
        });
        assert!(report.is_none(), "{report:?}");
        assert_eq!(waited, Duration::from_millis(60), "the read waited {waited:?} of the device's clock, not its timeout");
    }

    #[test]
    fn ur_33_a_packet_size_read_of_a_stream_with_no_streamer_is_zero() {
        // UR-33: `rx_packet_samples` answers 0 for a stream with no streamer, as `UhdDevice`'s
        // does, and the configured packet size once one is open.
        let device = manual(FakeConfig { rx_packet: Some(1_996), ..FakeConfig::default() });
        assert_eq!(device.rx_packet_samples(0), 0, "no streamer, no packet size");
        device.rx_open(0, &[0]).unwrap();
        assert_eq!(device.rx_packet_samples(0), 1_996, "the open streamer's packet size");
    }

    // The fake's transmit and report strictness (UR-33; Review N, T2, and Reviews O–R), each
    // scenario on a participant of the fake's clock (M1): the device's time moves only while it
    // waits on it, so no verdict depends on when the test thread runs (plan 30 D2; design note
    // 37). These were integration tests in `tests/fake.rs`, whose plain test threads a loaded
    // host delayed.

    /// The device's transmit reports until its time passes `tick` (a burst's acknowledgement
    /// comes once its end has played, and a later report behind it).
    fn reports_until(device: &FakeDevice, tick: i64) -> Vec<TxReport> {
        let mut reports = Vec::new();
        while device.time_now().unwrap() <= tick + ms(1) {
            reports.extend(device.tx_async(0, Duration::from_millis(1)).unwrap());
        }
        reports.extend(std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()));
        reports
    }

    #[test]
    fn ur_33_the_fake_device_loops_back_what_it_transmits() {
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.rx_open(0, &[0]).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let start = device.time_now().unwrap() + ms(20);
            let wave: Vec<Iq> = (0..500).map(|i| [i as i16, 16_384]).collect();
            device.tx_send(0, &[&wave], Some(start), true, true, Duration::from_secs(1)).unwrap();
            device.rx_start(0, start).unwrap();
            let mut got = Vec::new();
            while got.len() < 500 {
                if let RxRecv::Samples { samples, first_tick } = device.rx_recv(0, 100, Duration::from_millis(100), false) {
                    assert_eq!(first_tick, start + got.len() as i64 * 200);
                    got.extend(samples[0].clone());
                }
            }
            // MR-35, UR-33: the start's head is zero, the samples after it are the transmitted ones for their own ticks.
            let head = ezsdr_radio::x3xx::rx_fill_samples(200) as usize;
            assert_eq!(got[..head], vec![[0, 0]; head]);
            assert_eq!(got[head..], wave[head..]);
        });
    }

    #[test]
    fn ur_33_scripted_faults_fire() {
        let device = manual(FakeConfig {
            faults: vec![FakeFault::Overflow(Duration::from_millis(20)), FakeFault::TxReport(Duration::from_millis(5), TxCode::Underflow), FakeFault::Lost(Duration::from_millis(200))],
            ..FakeConfig::default()
        });
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.rx_open(0, &[0]).unwrap();
            device.rx_start(0, device.time_now().unwrap() + ms(1)).unwrap();
            // Reports are per streamer (UR-33): the scripted report needs an open transmit stream.
            device.tx_open(0, &[0]).unwrap();
            let mut saw_overflow = false;
            while !saw_overflow {
                saw_overflow = matches!(device.rx_recv(0, 1_000, Duration::from_millis(100), false), RxRecv::Overflow { out_of_sequence: false });
            }
            device.host().sleep(Duration::from_millis(10));
            assert_eq!(device.tx_async(0, Duration::ZERO).unwrap().map(|r| r.code), Some(TxCode::Underflow));
            device.host().sleep(Duration::from_millis(200));
            assert!(device.time_now().unwrap_err().lost);
        });
    }

    #[test]
    fn ur_02_a_lost_tx_async_fault_marks_the_device_gone_and_lost() {
        // UR-2, UR-33: a lost `TxAsyncFails` marks the device gone and lost before it answers, as the other lost paths do.
        let device = manual(FakeConfig { faults: vec![FakeFault::TxAsyncFails(Duration::ZERO, true)], ..FakeConfig::default() });
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let error = device.tx_async(0, Duration::ZERO).expect_err("the report read fails");
            assert!(error.lost && error.message.contains("recv_async_msg"), "{error:?}");
            assert!(device.marked_lost(), "the device marked itself lost before answering");
            let later = device.time_now().expect_err("the device is gone");
            assert!(later.lost && later.message.contains("device is gone"), "{later:?}");
        });
    }

    #[test]
    fn ur_21_n74_the_record_of_a_longer_channel_buffer_ends_where_the_send_does() {
        // #74 S3 review: UHD consumes the first buffer's length from every channel, so a longer second buffer's tail is not transmitted and not recorded.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0, 1]).unwrap();
            let start = device.time_now().unwrap() + ms(20);
            let a: Vec<Iq> = (1..=4).map(|i| [i * 10, 1]).collect();
            let b: Vec<Iq> = (1..=5).map(|i| [-i * 10, 2]).collect();
            assert_eq!(device.tx_send(0, &[&a, &b], Some(start), true, true, Duration::from_secs(1)).unwrap(), 4);
            let seen = device.transmitted_on(1, start, 6);
            assert_eq!(seen[..4], b[..4].iter().map(|s| Some(*s)).collect::<Vec<_>>()[..], "channel 1 as far as the send");
            assert_eq!(seen[4..], [None, None], "the fifth sample of channel 1 never left the host");
        });
    }

    #[test]
    fn ur_33_two_receive_streamers_keep_their_own_channels() {
        // UR-33: each receive stream has its own channel list, start, stop and packets, and the
        // loopback returns transmit channel `c` on receive channel `c`. Stopping one stream ends
        // only its own: the other goes on delivering samples produced after the stop's instant,
        // and the stopped one delivers nothing of its own past its tail — a stop that took the
        // other stream (P216) can pass neither check.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0, 1]).unwrap();
            device.rx_open(0, &[0]).unwrap();
            device.rx_open(1, &[1]).unwrap();
            let start = device.time_now().unwrap() + ms(20);
            let a: Vec<Iq> = (0..600).map(|i| [i as i16 * 10, 8_192]).collect();
            let b: Vec<Iq> = (1..=600).map(|i| [-(i as i16) * 10, -8_192]).collect();
            device.tx_send(0, &[&a, &b], Some(start), true, true, Duration::from_secs(1)).unwrap();
            device.rx_start(0, start).unwrap();
            device.rx_start(1, start).unwrap();
            let read = |stream: usize, n: usize| {
                let mut got: Vec<Iq> = Vec::new();
                let mut timeouts = 0;
                while got.len() < n && timeouts < 3 {
                    match device.rx_recv(stream, 100, Duration::from_millis(100), false) {
                        RxRecv::Samples { samples, .. } => {
                            timeouts = 0;
                            assert_eq!(samples.len(), 1, "stream {stream} carries one channel");
                            got.extend(samples[0].clone());
                        }
                        RxRecv::Timeout => timeouts += 1,
                        other => panic!("{other:?}"),
                    }
                }
                got
            };
            // Each stream's start begins with the head of zeros (MR-35, UR-33); the signal is its own channel's after it.
            let head = ezsdr_radio::x3xx::rx_fill_samples(200) as usize;
            let (first_a, first_b) = (read(0, 300), read(1, 300));
            assert_eq!((&first_a[..head], &first_b[..head]), (&vec![[0, 0]; head][..], &vec![[0, 0]; head][..]));
            assert_eq!(first_a[head..], a[head..300], "stream 0 returns its own channel's signal");
            assert_eq!(first_b[head..], b[head..300], "stream 1 returns its own channel's signal");
            // Each streamer carries its own stop: stopping stream 1 leaves stream 0 running.
            device.rx_stop(1).unwrap();
            // The instant is read after the stop, so it is at or past the stop the device took: a
            // stop that took stream 0 (P216) delivers no sample at or after that instant, ever.
            let stopped = device.time_now().unwrap();
            assert_eq!(read(0, 300), a[300..600], "the other stream keeps running");
            // Stream 0 goes on, well past the stop's instant, delivering samples produced after it.
            let past = stopped + ms(1);
            let mut reached = stopped;
            let mut blocks = 0usize;
            while reached < past && blocks < 2_000 {
                blocks += 1;
                match device.rx_recv(0, 100, Duration::from_millis(100), false) {
                    RxRecv::Samples { first_tick, samples } => reached = first_tick + samples[0].len() as i64 * 200,
                    RxRecv::Overflow { .. } => {}
                    other => panic!("stream 0 after the stop: {other:?}"),
                }
            }
            assert!(reached >= past, "stream 0 must keep delivering past the stop's instant {stopped}: reached {reached}");
            // Stream 1's tail holds only samples produced before its stop; once delivered, its calls
            // time out. A stop that took stream 0 instead leaves stream 1 streaming, and no call of
            // its would ever time out, however far the reader falls behind.
            let mut timed_out = false;
            let mut calls = 0usize;
            while calls < 2_000 && !timed_out {
                calls += 1;
                match device.rx_recv(1, 100, Duration::from_millis(2), false) {
                    RxRecv::Samples { first_tick, samples } => {
                        let last = first_tick + (samples[0].len() as i64 - 1) * 200;
                        assert!(last < stopped, "stream 1 delivered a sample at or after its stop at {stopped}: tick {last}");
                    }
                    RxRecv::Overflow { .. } => {}
                    RxRecv::Timeout => timed_out = true,
                    other => panic!("stream 1 after its stop: {other:?}"),
                }
            }
            assert!(timed_out, "a stopped stream's calls time out once its tail is delivered");
        });
    }

    // UR-33, MR-35: every receive start begins with `rx_fill_samples(D)` exact zeros, whichever source supplies the later samples; the samples after it are the ones the
    // device produces for their ticks. Each case reads in pieces of 7, 7 and 11 samples, so the head is counted from the start, not per read.

    /// Where a receive start's later samples come from: a loopback of equal rate and frequency, a ramp when nothing was transmitted, a ramp when the transmit rate differs.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Source {
        Loopback,
        ReceiveOnly,
        Mismatched,
    }

    /// How the start at the end of the case is made.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Begin {
        /// A freshly opened streamer.
        Fresh,
        /// A stop with an unread tail, then a start with the same values.
        Restart,
        /// The same, with a new receive frequency.
        Retune,
        /// The same, with a new rate.
        Rate,
    }

    fn ramp_at(t: i64, ratio: i64) -> Iq {
        idle_ramp(t / ratio)
    }

    /// Reads in pieces of 7, 7, 11 samples until a sample at or after `last` is in, as `(tick, sample)`; `ratio_at` gives the ticks a sample of a block starting at a tick.
    fn read_pieces(device: &FakeDevice, last: i64, ratio_at: impl Fn(i64) -> i64) -> Vec<(i64, Iq)> {
        let mut got: Vec<(i64, Iq)> = Vec::new();
        let mut sizes = [7usize, 7, 11].into_iter().cycle();
        for _ in 0..20_000 {
            if got.last().is_some_and(|(t, _)| *t >= last) {
                break;
            }
            match device.rx_recv(0, sizes.next().unwrap(), Duration::from_millis(100), false) {
                RxRecv::Samples { first_tick, samples } => {
                    let ratio = ratio_at(first_tick);
                    got.extend(samples[0].iter().enumerate().map(|(i, sample)| (first_tick + i as i64 * ratio, *sample)));
                }
                RxRecv::Timeout => {}
                other => panic!("{other:?}"),
            }
        }
        got
    }

    /// The segment that starts at `start` at decimation `d`, as read: `head` exact zeros, then `expect` at each tick.
    fn assert_segment(got: &[(i64, Iq)], start: i64, d: u64, expect: &dyn Fn(i64) -> Iq, what: &str) {
        let head = ezsdr_radio::x3xx::rx_fill_samples(d) as usize;
        assert!(got.len() >= head + 16 && got[0].0 == start, "{what}: {} samples from {:?}", got.len(), got.first().map(|g| g.0));
        for (k, (t, sample)) in got.iter().enumerate() {
            let want = if k < head { [0, 0] } else { expect(*t) };
            assert!(*sample == want, "{what}: sample {k} at {t}: {sample:?}, expected {want:?}");
        }
    }

    fn head_case(source: Source, begin: Begin, d0: u64, d1: u64) {
        let device = manual(FakeConfig::default());
        participant(&device, move |device| {
            let rate = |d: u64| 200e6 / d as f64;
            let what = format!("{source:?} {begin:?} D {d0} -> {d1}");
            device.set_time_now(0).unwrap();
            device.apply(Dir::Rx, 0, &Settings { rate: Some(rate(d0)), ..Settings::default() }).unwrap();
            // At most 50 ms ahead of the device's time (the fake's flow control): a 20 ms wave starting 5 ms ahead is sent without a wait.
            let wave: Vec<Iq> = (0..20_000).map(|i| [(i + 1) as i16, 16_384]).collect();
            let t_tx = (device.time_now().unwrap() + ms(5)) / 200 * 200;
            if source != Source::ReceiveOnly {
                let tx_rate = if source == Source::Loopback {
                    rate(d0)
                } else if d0 == 200 {
                    2e6
                } else {
                    1e6
                };
                device.apply(Dir::Tx, 0, &Settings { rate: Some(tx_rate), ..Settings::default() }).unwrap();
                device.tx_open(0, &[0]).unwrap();
                device.tx_send(0, &[&wave], Some(t_tx), true, true, Duration::from_secs(1)).unwrap();
            }
            let (d0, d1) = (d0 as i64, d1 as i64);
            let old = |t: i64| if source == Source::Loopback { wave[((t - t_tx) / d0) as usize] } else { ramp_at(t, d0) };
            let new_matches = source == Source::Loopback && matches!(begin, Begin::Fresh | Begin::Restart);
            let new = |t: i64| if new_matches { wave[((t - t_tx) / d1) as usize] } else { ramp_at(t, d1) };
            let at = t_tx + 3_000 * d0;
            device.rx_open(0, &[0]).unwrap();
            if begin != Begin::Fresh {
                let at0 = t_tx + 1_000 * d0;
                device.rx_start(0, at0).unwrap();
                let first = read_pieces(&device, at0 + 199 * d0, |_| d0);
                assert_segment(&first[..200], at0, d0 as u64, &old, &what);
                // An unread tail: the device runs on for 500 samples after the reader stops.
                device.host().sleep(Duration::from_nanos(2_500 * d0 as u64));
                device.rx_stop(0).unwrap();
                match begin {
                    Begin::Retune => drop(device.apply(Dir::Rx, 0, &Settings { freq: Some(2.4e9), ..Settings::default() }).unwrap()),
                    Begin::Rate => drop(device.apply(Dir::Rx, 0, &Settings { rate: Some(rate(d1 as u64)), ..Settings::default() }).unwrap()),
                    _ => {}
                }
            }
            device.rx_start(0, at).unwrap();
            let got = read_pieces(&device, at + (ezsdr_radio::x3xx::rx_fill_samples(d1 as u64) as i64 + 24) * d1, |first| if first < at { d0 } else { d1 });
            let split = got.iter().position(|(t, _)| *t >= at).expect("the new segment is delivered");
            if begin != Begin::Fresh {
                // The old tail comes first and is unchanged: no head in it, every sample as the old stream produced it.
                assert!(split > 0, "{what}: an unread tail was left");
                assert!(got[..split].iter().all(|(t, sample)| *sample == old(*t)), "{what}: the old tail is as it was");
            }
            assert_segment(&got[split..], at, d1 as u64, &new, &what);
        });
    }

    #[test]
    fn ur_33_a_receive_start_begins_with_the_head_of_its_rate() {
        let sources = [Source::Loopback, Source::ReceiveOnly, Source::Mismatched];
        for source in sources {
            for begin in [Begin::Fresh, Begin::Restart, Begin::Retune] {
                head_case(source, begin, 200, 200);
            }
            head_case(source, Begin::Rate, 200, 2);
        }
        // The four classes at every start the loopback sees as matching: D = 25, 10, 4, 2, 1 (2, 13, 18, 13, 2 zeros).
        for d in [25, 10, 4, 2, 1] {
            head_case(Source::Loopback, Begin::Fresh, d, d);
            head_case(Source::Loopback, Begin::Restart, d, d);
        }
        // A new rate's head is the new rate's, not the old one's.
        for d1 in [25, 10, 4, 1] {
            head_case(Source::Loopback, Begin::Rate, 200, d1);
        }
        head_case(Source::Loopback, Begin::Rate, 4, 200);
        head_case(Source::ReceiveOnly, Begin::Rate, 2, 200);
    }

    /// A receive-only segment at 1 MS/s (the ramp supplies the samples) that an overrun restarts: after the restart the first `rx_fill_samples(200)` samples are zero and
    /// the ramp follows on its ticks.
    fn overrun_case(late_reader: bool) {
        let faults = if late_reader { Vec::new() } else { vec![FakeFault::Overflow(Duration::from_millis(8))] };
        let device = manual(FakeConfig { faults, ..FakeConfig::default() });
        participant(&device, move |device| {
            device.set_time_now(0).unwrap();
            device.apply(Dir::Rx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            device.rx_open(0, &[0]).unwrap();
            let at = ms(5);
            device.rx_start(0, at).unwrap();
            // G + the 100 ms the call that finds the overflow is handed (RM-17, UR-33).
            let gap_ticks = ezsdr_radio::x3xx::timing().overflow_restart_gap_ns * 200_000_000 / 1_000_000_000 + ms(100);
            let mut seen = 0;
            let mut cursor = at;
            let mut overrun_now = None;
            let mut got: Vec<(i64, Iq)> = Vec::new();
            for call in 0..20_000 {
                if late_reader && call == 20 {
                    device.host().sleep(Duration::from_millis(150));
                }
                let now = device.time_now().unwrap();
                match device.rx_recv(0, 100, Duration::from_millis(100), false) {
                    RxRecv::Samples { first_tick, samples } => {
                        if seen == 0 {
                            cursor = first_tick + samples[0].len() as i64 * 200;
                        } else {
                            got.extend(samples[0].iter().enumerate().map(|(i, sample)| (first_tick + i as i64 * 200, *sample)));
                        }
                    }
                    RxRecv::Timeout => {}
                    RxRecv::Overflow { out_of_sequence: false } => {
                        overrun_now = Some(now);
                        seen += 1;
                    }
                    other => panic!("{other:?}"),
                }
                if got.len() >= 100 {
                    break;
                }
            }
            assert_eq!(seen, 1, "one overrun");
            let restart = got[0].0;
            if late_reader {
                let now = overrun_now.expect("the overrun's device time");
                assert!(restart >= now + gap_ticks, "the restart is at or after now + the gap: {restart} < {}", now + gap_ticks);
                assert!(restart < now + gap_ticks + 200, "the restart is the first sample at or after now + the gap: {restart}");
                assert_eq!((restart - at) % 200, 0, "the restart is on the stream's grid: {restart}");
            } else {
                assert_eq!(restart, cursor + (gap_ticks + 199) / 200 * 200, "the restart is the gap after the last sample the reader got");
            }
            assert_segment(&got, restart, 200, &|t| ramp_at(t, 200), if late_reader { "a reader behind" } else { "the scripted overflow" });
        });
    }

    #[test]
    fn ur_33_the_fakes_overflow_restart_begins_with_the_head() {
        overrun_case(false);
        overrun_case(true);
    }

    /// T8 (OVR A2): the fake restarts at the first sample of the stream's grid at or after `next + G + the timeout the call was handed` (scripted overflow) or `now + G + that timeout`
    /// (the reader behind), at 1 MS/s on the 200 MHz root (200 ticks a sample, G = 28 000 000 ticks). The literals are G + the timeout in ticks, rounded up to a sample: 1 ms 28 200 000, 5 ms
    /// 29 000 000, 100 ms 48 000 000, 1.0001 ms (200 020 ticks) 28 200 200; behind at 300 ms (60 000 000 ticks): + 28 200 000, + 48 000 000. The head follows the restart sample.
    #[test]
    fn ur_33_the_fakes_restart_is_the_gap_plus_the_wait_the_call_was_handed() {
        let cases: [(bool, Duration, i64); 6] = [
            (true, Duration::from_millis(1), 28_200_000),
            (true, Duration::from_millis(5), 29_000_000),
            (true, Duration::from_millis(100), 48_000_000),
            (true, Duration::from_nanos(1_000_100), 28_200_200),
            (false, Duration::from_millis(1), 88_200_000),
            (false, Duration::from_millis(100), 108_000_000),
        ];
        for (scripted, timeout, restart) in cases {
            let faults = if scripted { vec![FakeFault::Overflow(Duration::ZERO)] } else { Vec::new() };
            let device = manual(FakeConfig { faults, ..FakeConfig::default() });
            participant(&device, move |device| {
                zero_start(&device, &[0]);
                if !scripted {
                    device.set_time(ms(300));
                }
                assert_eq!(device.rx_recv(0, 100, timeout, false), RxRecv::Overflow { out_of_sequence: false }, "scripted {scripted}, timeout {timeout:?}: the overflow");
                device.set_time(restart + ms(5));
                match device.rx_recv(0, 100, Duration::from_millis(1), false) {
                    RxRecv::Samples { first_tick, .. } => assert_eq!(first_tick, restart, "scripted {scripted}, timeout {timeout:?}: the first sample after the restart"),
                    other => panic!("scripted {scripted}, timeout {timeout:?}: the restart's samples: {other:?}"),
                }
            });
        }
    }

    /// T22 (OVR A2, the fake half): the wait reaches the fake as nanoseconds, floored to ticks. At 1.92 MS/s on a 184.32 MHz root (96 ticks a sample, G = 25 804 800 ticks) the 4 039 584 ns that
    /// `recv_timeout` hands for w = 744 576 ticks (4 039 583 1/3 ns, rounded up) is exactly 744 576 ticks, so the restart is G + w = 26 549 376 ticks = sample 276 556.
    #[test]
    fn ur_33_the_fakes_restart_comes_from_the_handed_wait_at_184_32_mhz() {
        let device = manual(FakeConfig { master_clock_rate: 184_320_000, rx_packet: Some(1_996), faults: vec![FakeFault::Overflow(Duration::ZERO)], ..FakeConfig::default() });
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.apply(Dir::Rx, 0, &Settings { rate: Some(1.92e6), ..Settings::default() }).unwrap();
            device.rx_open(0, &[0]).unwrap();
            device.rx_start(0, 0).unwrap();
            assert_eq!(device.rx_recv(0, 100, Duration::from_nanos(4_039_584), false), RxRecv::Overflow { out_of_sequence: false });
            device.set_time(26_549_376 + 96 * 4_000);
            match device.rx_recv(0, 100, Duration::from_millis(1), false) {
                RxRecv::Samples { first_tick, .. } => assert_eq!(first_tick, 26_549_376, "G + w on the 184.32 MHz root, sample 276 556"),
                other => panic!("the restart's samples: {other:?}"),
            }
        });
    }

    /// T19 (OVR A2, the fake half): a two-channel streamer restarts at the same bound as a one-channel one, `G + w` = 144 996 samples at 1 MS/s with the 4 996 000 ns the wait is
    /// (the packet 1 996). The real second channel's packet wait is not modelled (INFERRED, KL-15).
    #[test]
    fn ur_33_a_two_channel_overflow_restarts_at_the_same_bound() {
        let device = manual(FakeConfig { rx_packet: Some(1_996), faults: vec![FakeFault::Overflow(Duration::ZERO)], ..FakeConfig::default() });
        participant(&device, |device| {
            zero_start(&device, &[0, 1]);
            assert_eq!(device.rx_recv(0, 100, Duration::from_nanos(4_996_000), false), RxRecv::Overflow { out_of_sequence: false });
            let restart = 144_996 * 200;
            device.set_time(restart + ms(5));
            match device.rx_recv(0, 100, Duration::from_millis(1), false) {
                RxRecv::Samples { first_tick, samples } => assert_eq!((first_tick, samples.len()), (restart, 2), "both channels restart at G + w"),
                other => panic!("the restart's samples: {other:?}"),
            }
        });
    }

    /// The paired device test of S12 (OVR A2): packets come one at a time, each waited for up to the timeout it was handed, so a second packet later than that timeout cuts a 4 000-sample
    /// request after the first packet's 1 996 samples (UHD's `recv`; the fake's own per-packet model: `rx_latency` and the packet grid are per packet). The next call continues from sample 1 996.
    #[test]
    fn ur_33_a_late_second_packet_ends_the_call_at_the_handed_timeout() {
        let device = manual(FakeConfig { rx_packet: Some(1_996), ..FakeConfig::default() });
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.apply(Dir::Rx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            device.rx_open(0, &[0]).unwrap();
            device.rx_start(0, 0).unwrap();
            // At 2 ms the first packet (complete at 1.996 ms) is there; the second completes at 3.992 ms, 1.992 ms later than a 1 ms wait allows.
            device.set_time(ms(2));
            match device.rx_recv(0, 4_000, Duration::from_millis(1), false) {
                RxRecv::Samples { first_tick, samples } => assert_eq!((first_tick, samples[0].len()), (0, 1_996), "the first packet only, not the whole request"),
                other => panic!("the first packet: {other:?}"),
            }
            device.set_time(ms(4));
            match device.rx_recv(0, 4_000, Duration::from_millis(1), false) {
                RxRecv::Samples { first_tick, samples } => assert_eq!((first_tick, samples[0].len()), (1_996 * 200, 1_996), "the next call continues from sample 1 996"),
                other => panic!("the second packet: {other:?}"),
            }
        });
    }

    /// Sets `device`'s time to zero, opens `channels` as stream 0 at 1 MS/s and starts it at tick 0.
    fn zero_start(device: &FakeDevice, channels: &[usize]) {
        device.set_time_now(0).unwrap();
        for chan in channels {
            device.apply(Dir::Rx, *chan, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
        }
        device.rx_open(0, channels).unwrap();
        device.rx_start(0, 0).unwrap();
    }

    #[test]
    fn ur_33_an_overflow_restart_past_the_end_of_device_time_fails_the_call_and_changes_nothing() {
        // V4 (Sol): at 1 MS/s on the 200 MHz root G is 28 000 000 ticks and a 5 ms wait 1 000 000 more; a stream 28 500 000 ticks below the top of the tick range has room for G alone.
        let near = (i64::MAX - 28_500_000) / 200 * 200;
        // The scripted overrun: the restart is the stream's next sample plus G plus the wait the call was handed.
        let device = manual(FakeConfig { faults: vec![FakeFault::Overflow(Duration::ZERO)], ..FakeConfig::default() });
        participant(&device, move |device| {
            device.set_time_now(near).unwrap();
            device.apply(Dir::Rx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            device.rx_open(0, &[0]).unwrap();
            device.rx_start(0, near).unwrap();
            assert!(matches!(device.rx_recv(0, 100, Duration::from_millis(5), false), RxRecv::Failed(_)), "a restart past the range fails the call");
            // Nothing changed: the fault is still armed, and a call handed 1 ms gets its overrun, restarted inside the range.
            assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Overflow { out_of_sequence: false });
        });
        // The reader far behind: the restart is dated from the device's now.
        let device = manual(FakeConfig::default());
        participant(&device, move |device| {
            zero_start(&device, &[0]);
            device.set_time(near);
            assert!(matches!(device.rx_recv(0, 100, Duration::from_millis(5), false), RxRecv::Failed(_)), "a late reader's restart past the range fails the call");
            assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Overflow { out_of_sequence: false });
        });
    }

    #[test]
    fn ur_33_a_restart_that_overtakes_the_first_stop_survives_it_and_the_second_clears_it() {
        // UR-17, UR-18: UHD posts an overrun's restart asynchronously and a stop synchronously into one action queue; a
        // stop that overtakes the queued START leaves the stream running from its restart, and the next stop clears it.
        let ratio = 200; // 200 MHz master clock / 1 MS/s: one sample is 200 ticks.
        let restart = restart_from(0, 0, ms(1)); // The restart of a stream at tick 0, whole samples, after a call handed 1 ms.
        // 1. No knob: the stop clears the queued restart, and no sample follows it.
        {
            let device = manual(FakeConfig { faults: vec![FakeFault::Overflow(Duration::ZERO)], ..FakeConfig::default() });
            participant(&device, move |device| {
                zero_start(&device, &[0]);
                assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Overflow { out_of_sequence: false }, "the scripted overrun");
                device.rx_stop(0).unwrap();
                assert!(device.calls().iter().any(|call| call == "rx_stop 0 now"), "the stop reached the device: {:?}", device.calls());
                assert!(!device.calls().iter().any(|call| call == "rx_restart_survived 0"), "no knob, no survivor: {:?}", device.calls());
                device.set_time(restart + ms(1));
                assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Timeout, "the cleared restart delivered nothing");
            });
        }
        // 2. The knob: the first stop leaves the restart running; the samples prove the survivor, not a call count.
        {
            let device = manual(FakeConfig { faults: vec![FakeFault::Overflow(Duration::ZERO), FakeFault::RestartOvertakesStop], ..FakeConfig::default() });
            participant(&device, move |device| {
                zero_start(&device, &[0]);
                assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Overflow { out_of_sequence: false }, "the scripted overrun");
                device.rx_stop(0).unwrap();
                assert!(device.calls().iter().any(|call| call == "rx_stop 0 now"), "the swallowed stop still reached the device: {:?}", device.calls());
                assert_eq!(device.calls().iter().filter(|call| *call == "rx_restart_survived 0").count(), 1, "one marker for the stop the restart survived: {:?}", device.calls());
                device.set_time(restart + ms(1));
                match device.rx_recv(0, 100, Duration::from_millis(1), false) {
                    RxRecv::Samples { first_tick, samples } => {
                        assert_eq!(first_tick, restart, "the survivor runs from the restart UHD queued");
                        assert!(samples.iter().all(|channel| channel.len() == 100), "{samples:?}");
                    }
                    other => panic!("the survivor's samples: {other:?}"),
                }
            });
        }
        // 3. A start issued while the survivor runs is queued behind it; the second stop clears both.
        {
            let device = manual(FakeConfig { faults: vec![FakeFault::Overflow(Duration::ZERO), FakeFault::RestartOvertakesStop], ..FakeConfig::default() });
            participant(&device, move |device| {
                zero_start(&device, &[0]);
                assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Overflow { out_of_sequence: false }, "the scripted overrun");
                device.rx_stop(0).unwrap();
                device.set_time(restart + ms(1));
                // Catch the reader up to the device's time: 1 ms of samples from the restart.
                match device.rx_recv(0, 1_000, Duration::from_millis(1), false) {
                    RxRecv::Samples { first_tick, .. } => assert_eq!(first_tick, restart, "the survivor's first block"),
                    other => panic!("the survivor's first block: {other:?}"),
                }
                let at = restart + ms(50); // well beyond every block the survivor delivers below.
                device.rx_start(0, at).unwrap();
                device.set_time(at);
                match device.rx_recv(0, 49_000, Duration::from_millis(1), false) {
                    RxRecv::Samples { first_tick, samples } => {
                        assert_eq!(first_tick, restart + ms(1), "the survivor's next block, not the queued start's origin");
                        assert!(first_tick < at, "nothing at the queued origin arrives while the survivor runs: {first_tick} >= {at}");
                        assert_eq!(samples[0].len(), 49_000, "the survivor keeps producing up to the queued origin");
                    }
                    other => panic!("the survivor's samples at the queued origin: {other:?}"),
                }
                device.rx_stop(0).unwrap();
                assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Timeout, "the second stop cleared the survivor");
                assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Timeout, "and the queued start with it");
                assert_eq!(device.calls().iter().filter(|call| *call == "rx_restart_survived 0").count(), 1, "the first stop's marker, and the second's none: {:?}", device.calls());
                // The cleared survivor holds no start: a new one begins at its own origin, 10 ms on (whole samples at 1 MS/s).
                let at2 = device.time_now().unwrap() + ms(10);
                assert_eq!(at2 % ratio, 0, "a whole number of samples after the clock's time");
                device.rx_start(0, at2).unwrap();
                device.set_time(at2 + ms(1));
                match device.rx_recv(0, 100, Duration::from_millis(1), false) {
                    RxRecv::Samples { first_tick, .. } => assert_eq!(first_tick, at2, "the new start is not queued behind a survivor: it begins at its own origin"),
                    other => panic!("the new start's samples: {other:?}"),
                }
            });
        }
        // 4. The knob needs that no sample of the restart has been returned: a stop after samples flowed clears normally.
        {
            let device = manual(FakeConfig { faults: vec![FakeFault::Overflow(Duration::ZERO), FakeFault::RestartOvertakesStop], ..FakeConfig::default() });
            participant(&device, move |device| {
                zero_start(&device, &[0]);
                assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Overflow { out_of_sequence: false }, "the scripted overrun");
                device.set_time(restart + ms(1));
                match device.rx_recv(0, 1_000, Duration::from_millis(1), false) {
                    RxRecv::Samples { first_tick, .. } => assert_eq!(first_tick, restart, "a sample of the restart was returned"),
                    other => panic!("a sample of the restart: {other:?}"),
                }
                device.rx_stop(0).unwrap();
                assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Timeout, "no survivor: the knob needs that no sample of the restart has been returned");
                assert!(!device.calls().iter().any(|call| call == "rx_restart_survived 0"), "a sample of the restart was returned, so no survivor: {:?}", device.calls());
            });
        }
        // 5. Two channels of one streamer both survive.
        {
            let device = manual(FakeConfig { faults: vec![FakeFault::Overflow(Duration::ZERO), FakeFault::RestartOvertakesStop], ..FakeConfig::default() });
            participant(&device, move |device| {
                zero_start(&device, &[0, 1]);
                assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Overflow { out_of_sequence: false }, "the scripted overrun");
                device.rx_stop(0).unwrap();
                assert_eq!(device.calls().iter().filter(|call| *call == "rx_restart_survived 0").count(), 1, "one marker for the streamer's stop, not one per channel: {:?}", device.calls());
                device.set_time(restart + ms(1));
                match device.rx_recv(0, 100, Duration::from_millis(1), false) {
                    RxRecv::Samples { first_tick, samples } => {
                        assert_eq!(first_tick, restart, "both channels run from the restart");
                        assert_eq!(samples.len(), 2, "both channels of the streamer survive the stop: {samples:?}");
                        assert!(samples.iter().all(|channel| channel.len() == 100), "{samples:?}");
                    }
                    other => panic!("both channels' samples: {other:?}"),
                }
            });
        }
        // 6. The behind overflow arms the knob too: the reader is more than `OVERRUN_BEHIND` (100 ms) past the stream's
        //    cursor at its first call, so the fake reports an overrun whose restart the stop overtakes.
        {
            let device = manual(FakeConfig { faults: vec![FakeFault::RestartOvertakesStop], ..FakeConfig::default() });
            participant(&device, move |device| {
                zero_start(&device, &[0]);
                let restart = restart_from(0, ms(300), ms(1)); // nothing was read before: the cursor is still 0, the reader 300 ms behind.
                device.set_time(ms(300));
                assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Overflow { out_of_sequence: false }, "the reader is behind");
                device.rx_stop(0).unwrap();
                assert_eq!(device.calls().iter().filter(|call| *call == "rx_restart_survived 0").count(), 1, "the behind overflow armed the knob: {:?}", device.calls());
                device.set_time(restart + ms(1));
                match device.rx_recv(0, 100, Duration::from_millis(1), false) {
                    RxRecv::Samples { first_tick, .. } => assert_eq!(first_tick, restart, "the survivor runs from the restart UHD queued for the behind overflow"),
                    other => panic!("the survivor's samples: {other:?}"),
                }
            });
        }
        // 7a. A time reset spends the knob's pending restart: the stop after it finds none, though the streamer is the same.
        {
            let device = manual(FakeConfig { faults: vec![FakeFault::Overflow(Duration::ZERO), FakeFault::RestartOvertakesStop], ..FakeConfig::default() });
            participant(&device, move |device| {
                zero_start(&device, &[0]);
                assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Overflow { out_of_sequence: false }, "the scripted overrun");
                device.set_time_now(0).unwrap();
                // The streamer is still open; the reset cleared its stream state, so a start at 0 works and the stop meets no restart.
                device.rx_start(0, 0).unwrap();
                device.rx_stop(0).unwrap();
                assert!(!device.calls().iter().any(|call| *call == "rx_restart_survived 0"), "the reset spent the pending restart: {:?}", device.calls());
            });
        }
        // 7b. The reset clears the survivor: a start after it is not queued behind the stream the first stop left running.
        {
            let device = manual(FakeConfig { faults: vec![FakeFault::Overflow(Duration::ZERO), FakeFault::RestartOvertakesStop], ..FakeConfig::default() });
            participant(&device, move |device| {
                zero_start(&device, &[0]);
                assert_eq!(device.rx_recv(0, 100, Duration::from_millis(1), false), RxRecv::Overflow { out_of_sequence: false }, "the scripted overrun");
                device.rx_stop(0).unwrap();
                assert_eq!(device.calls().iter().filter(|call| *call == "rx_restart_survived 0").count(), 1, "the first stop survives: {:?}", device.calls());
                device.set_time_now(0).unwrap();
                let at = ms(10);
                device.rx_start(0, at).unwrap();
                device.set_time(at + ms(1));
                match device.rx_recv(0, 100, Duration::from_millis(1), false) {
                    RxRecv::Samples { first_tick, .. } => assert_eq!(first_tick, at, "the new start is not queued behind a survivor: it begins at its own origin"),
                    other => panic!("the new start's samples: {other:?}"),
                }
            });
        }
    }

    #[test]
    fn ur_33_the_fakes_sequence_error_skips_samples_and_has_no_head() {
        // A sequence error skips a block (`Overflow { out_of_sequence: true }`) and is not a start: the samples after it are the ramp on its ticks, no zeros.
        let device = manual(FakeConfig { faults: vec![FakeFault::SequenceError(Duration::from_millis(8))], ..FakeConfig::default() });
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.apply(Dir::Rx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            device.rx_open(0, &[0]).unwrap();
            device.rx_start(0, ms(5)).unwrap();
            let (mut seen, mut got) = (0, Vec::new());
            for _ in 0..20_000 {
                match device.rx_recv(0, 100, Duration::from_millis(100), false) {
                    RxRecv::Samples { first_tick, samples } if seen > 0 => got.extend(samples[0].iter().enumerate().map(|(i, sample)| (first_tick + i as i64 * 200, *sample))),
                    RxRecv::Samples { .. } | RxRecv::Timeout => {}
                    RxRecv::Overflow { out_of_sequence: true } => seen += 1,
                    other => panic!("{other:?}"),
                }
                if got.len() >= 100 {
                    break;
                }
            }
            assert_eq!(seen, 1, "one sequence error");
            assert!(got[0].0 > ms(8), "the samples after the skip");
            assert!(got.iter().all(|(t, sample)| *sample == ramp_at(*t, 200) && sample[0] != 0), "no head after a sequence error");
        });
    }

    #[test]
    fn ur_33_a_start_a_reopened_streamer_adopts_begins_with_the_head() {
        // A timed start a closed streamer left queued is delivered at its origin by the streamer opened next (#67); it is a receive start, so it begins with the head too.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.apply(Dir::Rx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            device.rx_open(0, &[0]).unwrap();
            let at = ms(5);
            device.rx_start(0, at).unwrap();
            device.rx_close(0);
            device.rx_open(0, &[0]).unwrap();
            let got = read_pieces(&device, at + 40 * 200, |_| 200);
            assert_segment(&got, at, 200, &|t| ramp_at(t, 200), "an adopted start");
        });
    }

    #[test]
    fn ur_33_two_transmit_streamers_keep_their_own_reports() {
        // UR-33: UHD's asynchronous reports are per streamer (`uhd_tx_streamer_recv_async_msg`):
        // a burst's acknowledgement reaches only the stream that sent it.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.tx_open(1, &[1]).unwrap();
            let wave = vec![[3277, 0]; 100];
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&wave], Some(t0), true, true, Duration::from_secs(1)).unwrap();
            let mut reports = Vec::new();
            while device.time_now().unwrap() <= t0 + 100 * 200 {
                reports.extend(device.tx_async(0, Duration::from_millis(1)).unwrap());
            }
            reports.extend(std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()));
            assert_eq!(reports.iter().map(|r| r.code).collect::<Vec<_>>(), [TxCode::BurstAck], "the sending stream's own report");
            assert!(device.tx_async(1, Duration::ZERO).unwrap().is_none(), "the other stream has none");
            let t1 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(1, &[&wave], Some(t1), true, true, Duration::from_secs(1)).unwrap();
            let mut reports = Vec::new();
            while device.time_now().unwrap() <= t1 + 100 * 200 {
                reports.extend(device.tx_async(1, Duration::from_millis(1)).unwrap());
            }
            reports.extend(std::iter::from_fn(|| device.tx_async(1, Duration::ZERO).unwrap()));
            assert_eq!(reports.iter().map(|r| r.code).collect::<Vec<_>>(), [TxCode::BurstAck], "the second stream's own report");
            assert!(device.tx_async(0, Duration::ZERO).unwrap().is_none());
        });
    }

    #[test]
    fn ur_33_an_empty_channel_list_is_channel_zero() {
        // UR-33: UHD reads an empty channel list as channel 0 (`sanitize_stream_args`), and
        // `UhdDevice` sends it as channel 0, so a streamer opened with none is channel 0's —
        // one receive vector, one channel of transmit buffers — and holds channel 0 like any
        // other streamer.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.rx_open(0, &[]).unwrap();
            device.rx_start(0, device.time_now().unwrap() + ms(1)).unwrap();
            match device.rx_recv(0, 100, Duration::from_millis(100), false) {
                RxRecv::Samples { samples, .. } => assert_eq!(samples.len(), 1, "the streamer's one channel is channel 0"),
                other => panic!("{other:?}"),
            }
            let error = device.rx_open(1, &[]).expect_err("channel 0 is stream 0's").message;
            assert!(error.contains("Attempting to reconnect output port!"), "{error}");
            assert!(device.take_abort().is_some());
            // The empty list took channel 0: channel 1 is still free, channel 0 is not.
            device.rx_open(2, &[1]).expect("channel 1 is free");
            let error = device.rx_open(3, &[0]).expect_err("channel 0 is stream 0's").message;
            assert!(error.contains("Attempting to reconnect output port!"), "{error}");
            assert!(device.take_abort().is_some());
        });
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.tx_open(0, &[]).unwrap();
            let wave = vec![[3277, 0]; 8];
            assert_eq!(device.tx_send(0, &[&wave], None, false, false, Duration::from_secs(1)).unwrap(), 8, "one buffer is its channel 0's");
            let error = device.tx_open(1, &[]).expect_err("channel 0 is stream 0's").message;
            assert!(error.contains("Attempting to reconnect input port!"), "{error}");
            assert!(device.take_abort().is_some());
            // The empty list took channel 0: channel 1 is still free, channel 0 is not.
            device.tx_open(2, &[1]).expect("channel 1 is free");
            let error = device.tx_open(3, &[0]).expect_err("channel 0 is stream 0's").message;
            assert!(error.contains("Attempting to reconnect input port!"), "{error}");
            assert!(device.take_abort().is_some());
        });
    }

    #[test]
    fn ur_33_the_antenna_is_read_back_after_an_untimed_change() {
        // UR-33, design 33 D16: `Applied.antenna` is what the device reports back after a
        // change that named one, and a change that names none reads back none.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let dir = Dir::Rx;
            let set = |name: &str| Settings { antenna: Some(name.to_owned()), ..Settings::default() };
            assert_eq!(device.apply(dir, 0, &set("TX/RX")).unwrap().antenna.as_deref(), Some("TX/RX"));
            assert_eq!(device.apply(dir, 0, &Settings::default()).unwrap().antenna, None, "a change that names none");
        });
    }

    #[test]
    fn ur_33_a_lost_on_call_fault_fails_that_call_and_every_call_after_it() {
        // UR-29, UR-33: the `nth` call of the named method finds the device gone, and so does every later call that checks; the calls before it
        // are the healthy device's. The second `tx_open` is the one named, so the first one (an owner's setup) succeeds.
        let device = manual(FakeConfig { faults: vec![FakeFault::LostOnCall("rates", 0), FakeFault::LostOnCall("tx_open", 1)], ..FakeConfig::default() });
        participant(&device, |device| {
            device.tx_open(0, &[0]).expect("the first tx_open is before the fault");
            device.rx_open(0, &[0]).expect("a method the fault does not name");
            let error = device.rates(Dir::Rx, 0).unwrap_err();
            assert!(error.lost && error.message.contains("lost on rates"), "{error:?}");
            assert!(!device.calls().iter().any(|call| call.starts_with("rates")), "the lost call is not recorded: {:?}", device.calls());
            for later in [device.rx_open(1, &[1]), device.tx_open(1, &[1]), device.apply(Dir::Rx, 0, &Settings::default()).map(|_| ())] {
                assert!(later.unwrap_err().lost, "every later call fails lost");
            }
            assert!(device.time_now().unwrap_err().lost);
        });
        let device = manual(FakeConfig { faults: vec![FakeFault::LostOnCall("tx_open", 1)], ..FakeConfig::default() });
        participant(&device, |device| {
            device.tx_open(0, &[0]).unwrap();
            let error = device.tx_open(0, &[0]).unwrap_err();
            assert!(error.lost && error.message.contains("lost on tx_open"), "{error:?}");
        });
    }

    #[test]
    fn untimed_apply_sleeps_apply_delay_on_the_host_clock() {
        // G1: an untimed change takes the device's apply delay on the host's clock; the manual
        // clock makes the wait exact.
        let device = manual(FakeConfig { apply_delay: Duration::from_millis(7), ..FakeConfig::default() });
        let waited = participant(&device, |device| {
            let begun = device.host().now();
            device.apply(Dir::Rx, 0, &Settings::default()).unwrap();
            device.host().now() - begun
        });
        assert_eq!(waited, Duration::from_millis(7));
    }

    #[test]
    fn start_rx_staged_values_are_read_back() {
        // G1, UR-12: a stopped stream takes untimed values at once. The device coerces the gain to
        // a half step, reads back the frequency and antenna, and answers a rate it does not provide
        // with another; the next start runs on the staged frequency.
        let device = manual(FakeConfig { faults: vec![FakeFault::WrongRate { claimed: 2e6, applied: 1.9e6, nth: 0 }], ..FakeConfig::default() });
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.rx_open(0, &[0]).unwrap();
            let staged = Settings { rate: Some(2e6), freq: Some(2e9), gain: Some(3.3), antenna: Some("RX2".to_owned()) };
            let applied = device.apply(Dir::Rx, 0, &staged).unwrap();
            assert_eq!((applied.rate, applied.freq, applied.gain, applied.antenna.as_deref()), (1.9e6, 2e9, 3.5, Some("RX2")));
            let start = (device.time_now().unwrap() / 200 + 5_000) * 200;
            device.rx_start(0, start).unwrap();
            assert_eq!(device.freq_at(Dir::Rx, 0, start), 2e9, "the stream starts on the staged frequency");
        });
    }

    #[test]
    fn ur_33_a_timed_sob_met_while_a_burst_plays_does_not_restart_it() {
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let wave = vec![[3277, 0]; 100];
            let now = device.time_now().unwrap();
            device.tx_send(0, &[&wave], Some(now + ms(10)), true, false, Duration::from_secs(1)).unwrap();
            // A timed SOB met while playback is active is not time-checked by the radio core.
            device.tx_send(0, &[&wave], Some(now + ms(10) + 1), true, true, Duration::from_secs(1)).unwrap();
            let mut codes = Vec::new();
            while let Some(report) = device.tx_async(0, Duration::ZERO).unwrap() {
                codes.push(report.code);
            }
            assert!(!codes.contains(&TxCode::TimeError), "an active burst's timed SOB was checked: {codes:?}");
            assert_eq!(device.unended_bursts(), 1, "the active device burst was not restarted by SOB");
            assert_eq!(device.transmitted(now + ms(10), 200), vec![Some(wave[0]); 200], "the active radio timeline continues contiguously");
        });
    }

    #[test]
    fn ur_33_an_empty_end_of_burst_is_one_zero_sample() {
        // UHD sends an empty end-of-burst as one zero sample (`tx_streamer_impl.hpp:266–276`):
        // the burst ends a sample later, and a timed start one sample after its data is late
        // (`hw_b8_raw_empty_eob_gap`: 4 of 4), while after end-of-burst on the data it is not.
        for (empty, late) in [(true, true), (false, false)] {
            // After the data's own end-of-burst the next timed start keeps three samples (UR-33, D3); after the empty one it is late at one.
            let start = if empty { 101 } else { 103 };
            let device = manual(FakeConfig::default());
            participant(&device, move |device| {
                device.set_time_now(0).unwrap();
                device.tx_open(0, &[0]).unwrap();
                let wave = vec![[3277, 0]; 100];
                let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
                device.tx_send(0, &[&wave], Some(t0), true, !empty, Duration::from_secs(1)).unwrap();
                if empty {
                    device.tx_send(0, &[&[][..]], None, false, true, Duration::from_secs(1)).unwrap();
                }
                device.tx_send(0, &[&wave], Some(t0 + start * 200), true, true, Duration::from_secs(1)).unwrap();
                let codes: Vec<_> = reports_until(&device, t0 + 203 * 200).into_iter().map(|r| r.code).collect();
                assert_eq!(codes.contains(&TxCode::TimeError), late, "empty end-of-burst {empty}: {codes:?}");
                let seen = device.transmitted(t0, 104);
                assert_eq!(seen[99], Some(wave[99]), "the burst's last sample: {seen:?}");
                assert_eq!(seen[100], if empty { Some([0, 0]) } else { None }, "the empty end-of-burst's one zero sample: {seen:?}");
                assert_eq!(seen[start as usize], if late { None } else { Some(wave[0]) }, "the burst at {start}: {seen:?}");
            });
        }
    }

    #[test]
    fn ur_33_a_timed_start_at_the_previous_burst_s_end_is_late() {
        // design-notes §11 F3 (`hw_b8_raw_burst_gap`): at gap 0 the second burst is late and
        // dropped, at one and two samples it is refused by the guard, at three it is played. The late report's tick is at or after its time.
        // After a long close (100 samples) the fake keeps three samples (UR-33, D3), stricter than the bench's one at 1 MS/s.
        for (gap, late) in [(0i64, true), (1, true), (2, true), (3, false)] {
            let device = manual(FakeConfig::default());
            participant(&device, move |device| {
                device.set_time_now(0).unwrap();
                device.tx_open(0, &[0]).unwrap();
                let wave = vec![[3277, 0]; 100];
                let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
                device.tx_send(0, &[&wave], Some(t0), true, true, Duration::from_secs(1)).unwrap();
                let t1 = t0 + (100 + gap) * 200;
                device.tx_send(0, &[&wave], Some(t1), true, true, Duration::from_secs(1)).unwrap();
                let reports = reports_until(&device, t1 + 100 * 200);
                let error = reports.iter().find(|r| r.code == TxCode::TimeError);
                assert_eq!(error.is_some(), late, "gap {gap}: {reports:?}");
                if let Some(error) = error {
                    assert!(error.tick.unwrap() >= t1, "{error:?}");
                }
                let seen = device.transmitted(t1, 1);
                assert_eq!(seen[0], if late { None } else { Some(wave[0]) }, "the burst at the previous end, gap {gap}: {seen:?}");
            });
        }
    }

    // The device burst is the unit of a late drop (UR-33): the radio drops a late packet, the DUC keeps consuming the burst's later ones at real time, and a burst handed
    // before the drain's limit is late too. The pad and the guard in the limit are the fake's own margin, never a device value (INFERRED, bench cell C4).

    /// A stream on `channels` at 1 MS/s whose device clock stands 1 ms past `t0`, the instant the first burst is booked for.
    fn late_stream(device: &FakeDevice, channels: &[usize]) -> i64 {
        device.set_time_now(0).unwrap();
        device.tx_open(0, channels).unwrap();
        let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
        device.set_time(t0 + ms(1));
        t0
    }

    /// Sends `chunks` (samples each) as one device burst from `t0` on, every packet timed with its first sample's instant.
    fn send_chunked(device: &FakeDevice, channels: usize, t0: i64, chunks: &[usize]) {
        let mut at = t0;
        for (i, n) in chunks.iter().enumerate() {
            send_channels(device, channels, Some(at), *n, i == 0, i + 1 == chunks.len());
            at += *n as i64 * 200;
        }
    }

    /// A late device burst of `chunks` leaves a drain whose raw end is `D` and whose limit is `D + limit` samples. Then a closed 100-sample burst B timed `offset` samples past `D`
    /// is dropped (one TimeError at or after `D`, nothing sent), and B′, 1 000 samples past the limit, plays whole and is acknowledged.
    fn assert_drain_band(chunks: &[usize], offset: i64, limit: i64) {
        let device = manual(FakeConfig::default());
        let chunks = chunks.to_vec();
        participant(&device, move |device| {
            let t0 = late_stream(&device, &[0]);
            let end = t0 + ms(1) + chunks.iter().sum::<usize>() as i64 * 200;
            send_chunked(&device, 1, t0, &chunks);
            let (inside, past) = (end + offset * 200, end + (limit + 1_000) * 200);
            send(&device, Some(inside), 100, true, true);
            send(&device, Some(past), 100, true, true);
            let reports = reports_until(&device, past + ms(1));
            let codes: Vec<_> = reports.iter().map(|r| r.code).collect();
            let mut expected = vec![TxCode::TimeError; chunks.len() + 1];
            expected.push(TxCode::BurstAck);
            assert_eq!(codes, expected, "the late burst's packets and B are dropped, B′ is acknowledged: {reports:?}");
            assert!(reports[chunks.len()].tick.unwrap() >= end.max(inside), "B is reported after the drain's raw end and its own time: {reports:?}");
            assert_eq!(device.transmitted(inside, 100), vec![None; 100], "B sent nothing");
            assert_eq!(device.transmitted(past, 100), vec![Some(BURST); 100], "B′ plays at its time");
        });
    }

    #[test]
    fn ur_33_a_late_first_chunk_drops_the_whole_device_burst() {
        // The first chunk is 1 ms late; its later chunks are in the future by their own times and are dropped with it, and the closing one has no BurstAck.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let t0 = late_stream(&device, &[0]);
            send_chunked(&device, 1, t0, &[2_500, 2_500, 100]);
            let reports = reports_until(&device, t0 + ms(1) + 5_100 * 200 + ms(2));
            assert_eq!(reports.iter().map(|r| r.code).collect::<Vec<_>>(), [TxCode::TimeError; 3], "one TimeError per packet, no acknowledgement: {reports:?}");
            assert_eq!(device.transmitted(t0, 5_100), vec![None; 5_100], "nothing of the burst is sent");
        });
    }

    #[test]
    fn ur_33_a_late_burst_drops_one_time_error_per_channel_per_send() {
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let t0 = late_stream(&device, &[0, 1]);
            send_chunked(&device, 2, t0, &[2_500, 2_500, 100]);
            let reports = reports_until(&device, t0 + ms(1) + 5_100 * 200 + ms(2));
            assert_eq!(reports.len(), 6, "{reports:?}");
            for pair in reports.chunks(2) {
                assert_eq!((pair[0].code, pair[0].channel, pair[1].code, pair[1].channel), (TxCode::TimeError, 0, TxCode::TimeError, 1), "{reports:?}");
                assert_eq!(pair[0].tick, pair[1].tick, "the channels share a packet's tick: {reports:?}");
            }
        });
    }

    #[test]
    fn ur_33_dropped_packets_drain_at_real_time() {
        // The DUC consumes one sample per tick of the rate: each dropped packet is read when the previous one has been consumed, not all at once. No clock moves between the sends.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let t0 = late_stream(&device, &[0]);
            let now = t0 + ms(1);
            send_chunked(&device, 1, t0, &[2_500, 2_500, 100]);
            let ticks: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|r| r.tick.unwrap()).collect();
            assert_eq!(ticks, [now, now + 2_500 * 200, now + 5_000 * 200]);
        });
    }

    #[test]
    fn ur_33_a_device_burst_inside_a_drain_is_late_and_one_past_it_plays() {
        // The drain of 5 100 samples in 3 sends and one burst: B is 1 000 samples before its raw end, B′ 1 000 after its limit (a pad of 51 + 6 + 25, a guard of 15: 97 samples past the end).
        assert_drain_band(&[2_500, 2_500, 100], -1_000, 97);
    }

    #[test]
    fn ur_33_the_fake_s_drain_pad_grows_with_the_drained_length() {
        // The fake's own margin: 20 000 samples in 8 sends and one burst, a pad of 200 + 16 + 25 and a guard of 15 (limit +256). B at +120 is inside the pad; without its share of the
        // samples the limit is +56.
        assert_drain_band(&[2_500; 8], 120, 256);
    }

    #[test]
    fn ur_33_the_fake_s_drain_guard_follows_the_pad() {
        // The fake's own margin: B at +248 is 7 samples past the pad (+241) and 8 before the limit (+256).
        assert_drain_band(&[2_500; 8], 248, 256);
    }

    #[test]
    fn ur_33_the_fake_s_drain_pad_adds_the_guard_and_the_duc_wait_per_burst() {
        // The fake's own margin: a closed 200-sample burst, a pad of 2 + 2 for samples and send and 15 + 10 for the burst (the guard and the DUC's wait), a guard of 15: limit +44.
        // B at +30 is 11 samples past the limit without the burst's share (+19) and 14 before the limit.
        assert_drain_band(&[200], 30, 44);
    }

    #[test]
    fn ur_33_the_fake_s_drain_pad_counts_two_samples_per_packet() {
        // The fake's own margin: 20 000 samples in 200 sends of one burst. The device lags about two clocks a send, so the pad is 200 + 400 + 25 and the limit +640. B at +300 is 60
        // samples past the limit without the two clocks (+240).
        assert_drain_band(&[100; 200], 300, 640);
    }

    #[test]
    fn ur_33_the_fake_s_drain_pad_sums_its_terms() {
        // The fake's own margin: a 10 000-sample send and 100 sends of 100 in one burst: the samples' share (200) and the sends' two clocks (202) both count, a pad of 200 + 202 + 25 and a
        // guard of 15 is +442; taking the larger of the two gives +242. B at +300 is between.
        assert_drain_band(&[vec![10_000], vec![100; 100]].concat(), 300, 442);
    }

    #[test]
    fn ur_33_closely_spaced_closed_bursts_behind_a_late_one_stay_dropped() {
        // Four closed 200-sample bursts A-D, each 5 samples after the one before, A 20 µs late, then E (100 samples): each dropped burst adds its guard and the DUC's wait, so the
        // limit is 131 samples past the drain's raw end (820). E 35 samples past it (40 after D) is late, and without the bursts' share (limit +31) it would play; E 100 past it is
        // late too, and with the share of one burst only (limit +56) it would play.
        for past_end in [35, 100] {
            let device = manual(FakeConfig::default());
            participant(&device, move |device| {
                let t0 = late_stream(&device, &[0]);
                device.set_time(t0 + 20 * 200);
                for k in 0..4 {
                    send(&device, Some(t0 + k * 205 * 200), 200, true, true);
                }
                let e = t0 + (820 + past_end) * 200;
                send(&device, Some(e), 100, true, true);
                let reports = reports_until(&device, e + ms(1));
                assert_eq!(reports.iter().map(|r| r.code).collect::<Vec<_>>(), [TxCode::TimeError; 5], "A-D and E at +{past_end} are dropped: {reports:?}");
                assert_eq!(device.transmitted(t0, 1_100), vec![None; 1_100], "nothing is sent");
            });
        }
    }

    #[test]
    fn ur_33_a_drain_survives_a_reopen_of_its_stream() {
        // The FPGA keeps draining what the radio dropped: after an open that replaces the stream's streamer, a close and an open (as the Module reopens) or a close of every
        // streamer, a burst before the limit is late.
        for how in ["replace", "close", "close_streams"] {
            let device = manual(FakeConfig::default());
            participant(&device, move |device| {
                let t0 = late_stream(&device, &[0]);
                send_chunked(&device, 1, t0, &[2_500, 2_500, 100]);
                let end = t0 + ms(1) + 5_100 * 200;
                match how {
                    "close" => device.tx_close(0),
                    "close_streams" => device.close_streams(),
                    _ => {}
                }
                device.tx_open(0, &[0]).unwrap();
                send(&device, Some(end - 1_000 * 200), 100, true, true);
                let reports = reports_until(&device, end + ms(2));
                assert_eq!(reports.iter().map(|r| r.code).collect::<Vec<_>>(), [TxCode::TimeError], "{how}: {reports:?}");
                assert_eq!(device.transmitted(end - 1_000 * 200, 100), vec![None; 100], "the burst inside the drain sent nothing");
            });
        }
    }

    #[test]
    fn ur_33_a_late_packet_is_read_behind_the_samples_queued_before_it() {
        // A closed burst A is queued ahead of the device's clock; a timed packet without a start of burst before A's end is late, and the DUC reads it when A has played: its report is at
        // A's end and a burst 60 samples after A's end is inside its drain (the probe is read when the drain's 100 samples are consumed). Read at the device's time, the drain would be over.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let a = (device.time_now().unwrap() / 200 + 5_000) * 200;
            let a_end = a + 1_000 * 200;
            send(&device, Some(a), 1_000, true, true);
            send(&device, Some(a + 100 * 200), 100, false, true);
            send(&device, Some(a_end + 60 * 200), 100, true, true);
            let reports = reports_until(&device, a_end + ms(2));
            assert_eq!(
                reports.iter().map(|r| (r.code, r.tick)).collect::<Vec<_>>(),
                [(TxCode::BurstAck, Some(a_end + 1)), (TxCode::TimeError, Some(a_end)), (TxCode::TimeError, Some(a_end + 100 * 200))],
                "{reports:?}"
            );
            assert_eq!(device.transmitted(a_end, 200), vec![None; 200], "nothing after A's end is sent");
        });
    }

    #[test]
    fn ur_33_an_idle_timed_packet_without_a_start_inside_a_drain_is_late() {
        // After a late burst's EOB the DUC starts a new burst with a timed packet that has no start of burst; inside the drain it is late, and outside it plays.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let t0 = late_stream(&device, &[0]);
            send_chunked(&device, 1, t0, &[2_500, 100]);
            let end = t0 + ms(1) + 2_600 * 200;
            send(&device, Some(end - 1_000 * 200), 100, false, true);
            let past = end + 1_100 * 200;
            send(&device, Some(past), 100, false, true);
            let reports = reports_until(&device, past + ms(1));
            assert_eq!(reports.iter().map(|r| r.code).collect::<Vec<_>>(), [TxCode::TimeError, TxCode::TimeError, TxCode::TimeError, TxCode::BurstAck], "{reports:?}");
            assert_eq!(device.transmitted(end - 1_000 * 200, 100), vec![None; 100], "the packet inside the drain sent nothing");
            assert_eq!(device.transmitted(past, 100), vec![Some(BURST); 100], "the packet past it plays");
        });
    }

    #[test]
    fn ur_33_a_drain_ends_with_real_time() {
        // Once the device clock passes the limit the drain is over: a second late burst starts a drain of its own (its pad is that of 100 samples, not of both), and a burst past it plays.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let t0 = late_stream(&device, &[0]);
            send_chunked(&device, 1, t0, &[2_500, 2_500, 100]);
            let first = reports_until(&device, t0 + ms(1) + 5_100 * 200 + ms(2));
            assert_eq!(first.len(), 3, "{first:?}");
            let now = t0 + ms(1) + (5_100 + 66 + 5_000) * 200;
            device.set_time(now);
            send(&device, Some(t0), 100, true, true);
            // The drop's end is `now + 100` samples; its limit is 43 samples past it (pad 1 + 2 + 25, guard 15), 126 if the first drain's samples still counted. P is 60 past the end.
            let probe = now + 160 * 200;
            send(&device, Some(probe), 100, true, true);
            let reports = reports_until(&device, probe + ms(1));
            assert_eq!(reports.iter().map(|r| (r.code, r.tick)).collect::<Vec<_>>(), [(TxCode::TimeError, Some(now)), (TxCode::BurstAck, Some(probe + 100 * 200 + 1))], "{reports:?}");
            assert_eq!(device.transmitted(probe, 100), vec![Some(BURST); 100]);
        });
    }

    #[test]
    fn ur_33_a_clock_reset_clears_a_drain() {
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let t0 = late_stream(&device, &[0]);
            send_chunked(&device, 1, t0, &[2_500, 2_500, 100]);
            assert_eq!(reports_until(&device, t0 + ms(1) + 5_100 * 200 + ms(2)).len(), 3);
            device.set_time_now(0).unwrap();
            let start = ms(1);
            send(&device, Some(start), 100, true, true);
            let reports = reports_until(&device, start + 100 * 200 + ms(1));
            assert_eq!(reports.iter().map(|r| r.code).collect::<Vec<_>>(), [TxCode::BurstAck], "the drain did not survive the reset: {reports:?}");
            assert_eq!(device.transmitted(start, 100), vec![Some(BURST); 100]);
        });
    }

    #[test]
    fn ur_33_a_late_timed_head_takes_the_first_untimed_continuation_as_timed() {
        // A refused head's rule (UR-33): a timed continuation, and the first untimed one, get a TimeError; later untimed packets through the EOB are silent. The X310 plays the
        // untimed tail late (bench 2026-11-13, H1's second cell), so the fake is stricter there.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let t0 = late_stream(&device, &[0]);
            send(&device, Some(t0), 500, true, false);
            send(&device, None, 100, false, false);
            send(&device, None, 50, false, true);
            let reports = reports_until(&device, t0 + ms(1) + 700 * 200 + ms(2));
            assert_eq!(reports.iter().map(|r| r.code).collect::<Vec<_>>(), [TxCode::TimeError, TxCode::TimeError], "{reports:?}");
            assert_eq!(device.transmitted(t0, 1_000), vec![None; 1_000], "nothing of the burst is sent");
        });
    }

    #[test]
    fn ur_33_after_a_starvation_the_timed_rest_drains() {
        // An accepted open burst runs dry (Underflow); the timed rest of its device burst is late and drains, so a burst inside it is late too, and no BurstAck follows.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let start = (device.time_now().unwrap() / 200 + 5_000) * 200;
            send(&device, Some(start), 32, true, false);
            let dry = start + 32 * 200;
            device.set_time(dry + ms(5));
            let now = dry + ms(5);
            send(&device, Some(now), 500, false, false);
            send(&device, Some(now + 500 * 200), 500, false, true);
            let end = now + 1_000 * 200;
            send(&device, Some(end - 300 * 200), 100, true, true);
            let reports = reports_until(&device, end + ms(2));
            assert_eq!(reports.iter().map(|r| r.code).collect::<Vec<_>>(), [TxCode::Underflow, TxCode::TimeError, TxCode::TimeError, TxCode::TimeError], "{reports:?}");
            assert_eq!(device.transmitted(now, 1_000), vec![None; 1_000], "nothing of the rest, nor of the burst inside its drain, is sent");
        });
    }

    #[test]
    fn ur_33_a_one_sample_eob_loses_the_next_timed_header() {
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let zero = [Iq::default()];
            let first = (device.time_now().unwrap() / 200 + 5_000) * 200;
            assert_eq!(device.tx_send(0, &[&zero], Some(first), true, true, Duration::from_secs(1)).unwrap(), 1);
            assert_eq!(device.tx_async(0, Duration::ZERO).unwrap(), None, "the one-sample EOB has no acknowledgement");

            device.set_time(first + 200);
            device.apply(Dir::Tx, 0, &freq(2e9)).unwrap();
            let target = (device.time_now().unwrap() / 200 + 150_000) * 200;
            let wave = [[8192, 0]; 100];
            device.tx_send(0, &[&wave], Some(target), true, true, Duration::from_secs(1)).unwrap();
            let ack = device.tx_async(0, Duration::from_millis(1)).unwrap().expect("the timed packet's EOB is acknowledged");
            assert_eq!(ack.code, TxCode::BurstAck);
            let start = ack.tick.unwrap() - 1 - wave.len() as i64 * 200;
            assert!(start < target - ms(100), "the lost DUC header made the next timed packet start early: {start} vs {target}");
            assert_eq!(device.transmitted(start, 1), [Some(wave[0])]);
            assert_eq!(device.transmitted(target, 1), [None]);
            assert_eq!(tx_header(&device), Some(first + 200), "the lost header's packet takes no DUC time, so the one-sample packet's header stays");
        });
    }

    #[test]
    fn ur_33_idle_checks_each_tx_packet_and_accepts_a_future_continuation() {
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let wave = [[8192, 0]; 2];
            let late = (device.time_now().unwrap() / 200 + 5_000) * 200;
            device.host().sleep(Duration::from_millis(30));
            assert!(device.time_now().unwrap() > late + 200);

            device.tx_send(0, &[&[[8192, 0]; 4]], Some(late), true, false, Duration::from_secs(1)).unwrap();
            // The late head holds its device burst, so the continuation is dropped with a TimeError of its own and reaches its DUC EOB; the next no-SOB packet gets a fresh timed header.
            device.tx_send(0, &[&wave], Some(late + 200), false, true, Duration::from_secs(1)).unwrap();
            let future = (device.time_now().unwrap() / 200 + 5_000) * 200;
            device.tx_send(0, &[&wave], Some(future), false, true, Duration::from_secs(1)).unwrap();
            while device.time_now().unwrap() < future + 2_000 * 200 {
                device.host().sleep(Duration::from_millis(1));
            }

            let mut reports = Vec::new();
            while let Some(report) = device.tx_async(0, Duration::ZERO).unwrap() {
                reports.push(report);
            }
            assert_eq!(reports.iter().filter(|report| report.code == TxCode::TimeError).count(), 2, "the late head and its dropped EOB have a report each: {reports:?}");
            assert_eq!(reports.iter().filter(|report| report.code == TxCode::BurstAck).count(), 1, "the future no-SOB packet starts and closes playback: {reports:?}");
            assert_eq!(device.transmitted(future, wave.len()), wave.map(Some), "the acceptable future continuation is played");
        });
    }

    #[test]
    fn ur_33_a_burst_that_runs_dry_underflows() {
        // The X300 reports an underflow when an open burst runs out of samples before its
        // end-of-burst.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let wave = vec![[3277, 0]; 1_000];
            let t0 = (device.time_now().unwrap() / 200 + 5_000) * 200;
            device.tx_send(0, &[&wave], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.host().sleep(Duration::from_millis(30));
            let mut codes = Vec::new();
            while let Some(report) = device.tx_async(0, Duration::ZERO).unwrap() {
                codes.push(report.code);
            }
            assert!(codes.contains(&TxCode::Underflow), "{codes:?}");
        });
    }

    #[test]
    fn ur_33_a_late_continuation_without_eob_advances_the_duc_before_radio_drops_the_next_packet() {
        // The DUC consumes a late continuation even when radio policy drops it; without its EOB,
        // the next packet still carries the old sample-count timeline.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let first = [[3277, 0]; 32];
            let rest = [[6553, 0]; 2];
            let next = [[9830, 0]; 2];
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            let dry = t0 + first.len() as i64 * 200;
            device.tx_send(0, &[&first], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.set_time(dry + ms(5));
            assert_eq!(device.tx_async(0, Duration::ZERO).unwrap().unwrap().code, TxCode::Underflow);

            let resumed = device.time_now().unwrap();
            device.tx_send(0, &[&rest], Some(resumed), false, false, Duration::from_secs(1)).unwrap();
            assert_eq!(tx_header(&device), Some(dry + rest.len() as i64 * 200), "the DUC consumes the dropped continuation");
            let future = (resumed / 200 + 5_000) * 200;
            device.tx_send(0, &[&next], Some(future), false, true, Duration::from_secs(1)).unwrap();
            let reports: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).collect();
            let codes: Vec<_> = reports.iter().map(|r| r.code).collect();
            assert_eq!(codes, [TxCode::TimeError, TxCode::TimeError], "{reports:?}");
            assert!(reports.iter().all(|report| report.tick.is_some_and(|tick| tick >= resumed)), "{reports:?}");
            assert_eq!(device.transmitted(dry, rest.len() + next.len()), vec![None; rest.len() + next.len()]);
        });
    }

    #[test]
    fn ur_33_a_late_eob_ends_the_duc_before_a_future_timed_burst() {
        // The DUC consumes the late continuation's EOB even though the idle radio drops it;
        // that boundary lets a later timed SOB establish a new timeline.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let wave = [[3277, 0]; 100];
            let rest = [[6553, 0]; 20];
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            let dry = t0 + wave.len() as i64 * 200;
            device.tx_send(0, &[&wave], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.set_time(dry + ms(5));
            assert_eq!(device.tx_async(0, Duration::ZERO).unwrap().unwrap().code, TxCode::Underflow);

            device.tx_send(0, &[&rest], None, false, true, Duration::from_secs(1)).unwrap();
            let resumed = device.time_now().unwrap();
            let future = (resumed / 200 + 10_000) * 200;
            device.tx_send(0, &[&wave], Some(future), true, true, Duration::from_secs(1)).unwrap();
            device.set_time(future + wave.len() as i64 * 200 + 1);

            let reports: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).collect();
            assert_eq!(reports.iter().map(|report| report.code).collect::<Vec<_>>(), [TxCode::TimeError, TxCode::BurstAck], "{reports:?}");
            assert!(reports[0].tick.is_some_and(|tick| tick >= resumed), "{reports:?}");
            assert_eq!(reports[1].tick, Some(future + wave.len() as i64 * 200 + 1));
            assert_eq!(device.transmitted(dry, rest.len()), vec![None; rest.len()], "the late continuation was radio-dropped");
            assert_eq!(device.transmitted(future, wave.len()), vec![Some(wave[0]); wave.len()], "the new DUC burst plays at its requested time");
        });
    }

    #[test]
    fn ur_33_a_duc_timeline_survives_radio_underflow() {
        // Underflow idles the radio but does not restart the DUC's sample-count timeline: the
        // continuation after it still carries the timed count, so the idle radio rejects it.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let first = [[3277, 0]; 32];
            let t0 = (device.time_now().unwrap() / 200 + 5_000) * 200;
            device.tx_send(0, &[&first], Some(t0), true, false, Duration::from_secs(1)).unwrap();

            let dry = t0 + first.len() as i64 * 200;
            device.set_time(dry + ms(5));
            assert_eq!(device.tx_async(0, Duration::ZERO).unwrap().unwrap().code, TxCode::Underflow);

            let resume = (device.time_now().unwrap() / 200 + 5_000) * 200;
            let rest = [[6553, 0]; 2];
            device.tx_send(0, &[&rest], Some(resume), false, true, Duration::from_secs(1)).unwrap();
            let late = device.tx_async(0, Duration::ZERO).unwrap().expect("the idle radio rejects the stale DUC timestamp");
            assert_eq!(late.code, TxCode::TimeError);
            assert!(late.tick.unwrap() < resume, "the report is radio-current-time, not the host header: {late:?}");
            device.set_time(resume + 200);
            assert_eq!(device.transmitted(resume, rest.len()), [None, None], "the late continuation was dropped");
        });
    }

    #[test]
    fn ur_33_an_untimed_continuation_clears_the_duc_timeline() {
        // UR-33: an untimed continuation takes the DUC's timed sample count and then clears it, so
        // a continuation after it has no time and leaves the header where it was.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let wave = [[3277, 0]; 4];
            let t0 = (device.time_now().unwrap() / 200 + 5_000) * 200;
            device.tx_send(0, &[&wave], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            assert_eq!(tx_header(&device), Some(t0 + 4 * 200));
            device.tx_send(0, &[&wave], None, false, false, Duration::from_secs(1)).unwrap();
            assert_eq!(tx_header(&device), Some(t0 + 8 * 200), "the untimed continuation runs on the timed count");
            device.tx_send(0, &[&wave], None, false, false, Duration::from_secs(1)).unwrap();
            assert_eq!(tx_header(&device), Some(t0 + 8 * 200), "the continuation after it has no DUC time");
        });
    }

    #[test]
    fn ur_33_an_untimed_sob_clears_duc_time_until_a_fresh_burst() {
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let t0 = device.time_now().unwrap();
            let ratio = 200;
            let command = t0 + 5 * ratio;
            send(&device, Some(t0), 2, true, false);
            send(&device, None, 2, true, false);
            assert_eq!(tx_header(&device), Some(t0 + 4 * ratio), "the untimed SOB runs on the timed count");
            send(&device, Some(command), 2, false, false);
            assert_eq!(tx_header(&device), Some(t0 + 4 * ratio), "the timed continuation after the untimed SOB has no DUC time");

            send(&device, None, 2, false, true);
            let next = command + 5 * ratio;
            device.set_time(next);
            send(&device, Some(next), 2, true, false);
            assert_eq!(tx_header(&device), Some(next + 2 * ratio), "the fresh timed burst takes its own time");
        });
    }

    #[test]
    fn ur_33_an_active_timed_sob_keeps_the_duc_sample_timeline() {
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let t0 = (device.time_now().unwrap() / 200 + 5_000) * 200;
            send(&device, Some(t0), 2, true, false);
            assert_eq!(tx_header(&device), Some(t0 + 2 * 200));
            send(&device, Some(t0 + ms(2)), 2, true, true);
            assert_eq!(tx_header(&device), Some(t0 + 4 * 200), "an active timed SOB did not reset the DUC's sample-count timeline");
        });
    }

    #[test]
    fn ur_33_an_untimed_burst_takes_no_duc_entry() {
        // UR-33 (R5, H4): a burst that starts without a time never has one.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            send(&device, None, 2_000, false, false);
            assert_eq!(tx_header(&device), None, "an untimed burst has no DUC time");
        });
    }

    #[test]
    fn ur_33_a_burst_s_acknowledgement_comes_once_its_end_has_played() {
        // The device sends BURST_ACK when a burst's end plays, so a later burst's report waits
        // behind it (Review Q, TG-Q1).
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let wave = vec![[3277, 0]; 100];
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&wave], Some(t0), true, true, Duration::from_secs(1)).unwrap();
            device.tx_send(0, &[&wave], Some(t0 + 100 * 200), true, true, Duration::from_secs(1)).unwrap();
            assert!(device.tx_async(0, Duration::ZERO).unwrap().is_none(), "an acknowledgement before the burst played");
            device.set_time(t0 + 50 * 200);
            assert!(device.tx_async(0, Duration::ZERO).unwrap().is_none(), "the EOB ack waits through the middle of playback");
            device.set_time(t0 + 99 * 200);
            assert!(device.tx_async(0, Duration::ZERO).unwrap().is_none(), "the acknowledgement is at the exclusive end + 1 tick, not the last sample");
            device.set_time(t0 + 100 * 200 + 1);
            let ack = device.tx_async(0, Duration::ZERO).unwrap().expect("the burst's end + 1 tick acknowledges the first burst");
            assert_eq!((ack.code, ack.tick), (TxCode::BurstAck, Some(t0 + 100 * 200 + 1)));
            assert_eq!(device.tx_async(0, Duration::ZERO).unwrap().map(|report| report.code), Some(TxCode::TimeError), "the second burst's report follows the first's acknowledgement");
        });
    }

    #[test]
    fn ur_33_an_undersized_timed_first_packet_is_dropped() {
        // UR-33 (M1): a closed timed first packet of one to three samples is refused per channel, and it is the whole device burst (no BurstAck).
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&[[3277, 0]; 2]], Some(t0), true, true, Duration::from_secs(1)).unwrap();
            device.set_time(t0 + 4 * 200 + 1);
            let codes: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect();
            assert_eq!(codes, [TxCode::TimeError], "no acknowledgement follows a dropped burst");
            assert_eq!(device.transmitted(t0, 4), vec![None; 4]);
        });
    }

    #[test]
    fn ur_33_an_undersized_untimed_first_packet_underflows_then_acks() {
        // UR-33 (M1): an untimed closed undersized first packet reports Underflow, then its device burst still acknowledges.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.tx_send(0, &[&[[3277, 0]; 2]], None, true, true, Duration::from_secs(1)).unwrap();
            device.set_time(device.time_now().unwrap() + 400 + 1_000);
            let codes: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect();
            let underflow = codes.iter().position(|code| *code == TxCode::Underflow).expect("the undersized packet underflows");
            let ack = codes.iter().position(|code| *code == TxCode::BurstAck).expect("the device burst still acknowledges");
            assert!(underflow < ack, "{codes:?}");
        });
    }

    #[test]
    fn ur_33_a_four_plus_two_split_is_clean() {
        // UR-33 (M1 control): a first packet of four and a closing packet of two play with no report but their acknowledgement.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&[[3277, 0]; 4]], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.tx_send(0, &[&[[6553, 0]; 2]], Some(t0 + 4 * 200), false, true, Duration::from_secs(1)).unwrap();
            device.set_time(t0 + 6 * 200 + 1);
            let reports: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).collect();
            assert_eq!(reports.iter().map(|report| (report.code, report.tick)).collect::<Vec<_>>(), [(TxCode::BurstAck, Some(t0 + 6 * 200 + 1))]);
            assert_eq!(device.transmitted(t0, 6), [[3277, 0]; 4].iter().chain([[6553, 0]; 2].iter()).map(|sample| Some(*sample)).collect::<Vec<_>>());
        });
    }

    /// An open timed first packet of `n` samples at `ratio` root ticks a sample, then a timed two-sample EOB packet one
    /// millisecond later, at a later device tick; returns the first packet's start and the channel-0 reports.
    fn open_short_then_delayed_close(device: &FakeDevice, ratio: i64, n: usize) -> (i64, Vec<TxCode>) {
        let sent = device.time_now().unwrap();
        device.tx_open(0, &[0]).unwrap();
        device.apply(Dir::Tx, 0, &Settings { rate: Some(200e6 / ratio as f64), ..Settings::default() }).unwrap();
        let t0 = (sent / 200 + 20_000) * 200;
        device.tx_send(0, &[&vec![[3277, 0]; n]], Some(t0), true, false, Duration::from_secs(1)).unwrap();
        device.set_time(sent + ms(1));
        device.tx_send(0, &[&[[6553, 0]; 2]], Some(t0 + n as i64 * ratio), false, true, Duration::from_secs(1)).unwrap();
        device.set_time(t0 + ms(1));
        (t0, std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect())
    }

    #[test]
    fn ur_33_the_open_short_rule_starts_at_interpolation_80() {
        // UR-33: a two-sample open first packet faults at interpolation 80 (2.5 MS/s) and plays at 79 (2.53 MS/s).
        for (ratio, faults) in [(79, false), (80, true)] {
            let device = manual(FakeConfig::default());
            participant(&device, move |device| {
                device.set_time_now(0).unwrap();
                let (t0, codes) = open_short_then_delayed_close(&device, ratio, 2);
                if faults {
                    assert_eq!(codes, [TxCode::Underflow, TxCode::TimeError], "interpolation {ratio}: {codes:?}");
                    assert_eq!(device.transmitted(t0 + 2 * ratio, 2), [None, None], "the continuation is dropped");
                } else {
                    assert_eq!(codes, [TxCode::BurstAck], "interpolation {ratio}: {codes:?}");
                }
            });
        }
    }

    #[test]
    fn ur_33_a_short_open_send_at_10_mhz_is_clean() {
        // UR-33: the open-short rule is for interpolation 80 or more; at 10 MS/s (interpolation 20) two open samples play.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            let (_, codes) = open_short_then_delayed_close(&device, 20, 2);
            assert_eq!(codes, [TxCode::BurstAck], "{codes:?}");
        });
    }

    #[test]
    fn ur_33_an_open_first_packet_of_29_samples_faults() {
        // UR-33: at interpolation 200, an open first packet of 29 samples faults when its burst continues at a later tick (30 is the
        // smallest that plays, the next test; 29 is not measured on the bench, design note 48 G3).
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            let (_, codes) = open_short_then_delayed_close(&device, 200, 29);
            assert_eq!(codes, [TxCode::Underflow, TxCode::TimeError], "{codes:?}");
        });
    }

    #[test]
    fn ur_33_an_open_first_send_of_30_is_clean() {
        // UR-33: an open first packet of 30 samples plays when its burst continues at a later tick, as the bench measured.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            let (_, codes) = open_short_then_delayed_close(&device, 200, 30);
            assert_eq!(codes, [TxCode::BurstAck], "{codes:?}");
        });
    }

    #[test]
    fn ur_33_a_short_open_send_continued_at_the_same_tick_is_clean() {
        // UR-33: the rule needs a later device tick: a 28-sample open first packet continued at the same tick (the bench's no-gap case) plays.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&[[3277, 0]; 28]], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.tx_send(0, &[&[[6553, 0]; 2]], Some(t0 + 28 * 200), false, true, Duration::from_secs(1)).unwrap();
            device.set_time(t0 + ms(1));
            let codes: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect();
            assert_eq!(codes, [TxCode::BurstAck], "{codes:?}");
        });
    }

    #[test]
    fn ur_33_a_refused_sob_packet_does_not_arm_the_short_rule() {
        // UR-33: a first packet refused as late does not arm the rule, so the packet after it, at a later tick, does not fault.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.set_time(ms(1));
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            let now = device.time_now().unwrap();
            device.tx_send(0, &[&[[3277, 0]; 2]], Some(now - 200), true, false, Duration::from_secs(1)).unwrap();
            device.set_time(now + ms(1));
            device.tx_send(0, &[&[[6553, 0]; 2]], None, false, true, Duration::from_secs(1)).unwrap();
            let codes: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect();
            assert!(!codes.contains(&TxCode::Underflow), "{codes:?}");
        });
    }

    #[test]
    fn ur_33_a_new_burst_s_sob_clears_the_short_rule() {
        // UR-33: a new burst's first packet clears the fault state of the one before, so the new burst's packet at a later tick does not fault.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            device.tx_send(0, &[&[[3277, 0]; 2]], None, true, false, Duration::from_secs(1)).unwrap();
            device.tx_send(0, &[&[[9830, 0]; 50]], None, true, false, Duration::from_secs(1)).unwrap();
            // Later than the first packet's tick, but before the 50-sample burst runs dry (50 µs).
            device.set_time(device.time_now().unwrap() + 4_000);
            device.tx_send(0, &[&[[6553, 0]; 2]], None, false, true, Duration::from_secs(1)).unwrap();
            device.set_time(device.time_now().unwrap() + ms(1));
            let codes: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect();
            assert!(!codes.contains(&TxCode::Underflow) && codes.contains(&TxCode::BurstAck), "{codes:?}");
        });
    }

    #[test]
    fn ur_33_an_open_short_burst_reports_one_underflow_per_channel() {
        // UR-33: a faulted device burst reports one Underflow per channel, however many later packets arrive.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0, 1]).unwrap();
            for channel in [0, 1] {
                device.apply(Dir::Tx, channel, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            }
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            let (a, b) = (vec![[3277, 0]; 2], vec![[3277, 0]; 2]);
            device.tx_send(0, &[&a, &b], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.set_time(device.time_now().unwrap() + ms(1));
            device.tx_send(0, &[&a, &b], Some(t0 + 400), false, false, Duration::from_secs(1)).unwrap();
            device.set_time(device.time_now().unwrap() + ms(1));
            device.tx_send(0, &[&a, &b], Some(t0 + 800), false, true, Duration::from_secs(1)).unwrap();
            device.set_time(t0 + ms(2));
            let codes: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect();
            assert_eq!(codes.iter().filter(|code| **code == TxCode::Underflow).count(), 2, "{codes:?}");
            assert!(!codes.contains(&TxCode::BurstAck), "{codes:?}");
        });
    }

    #[test]
    fn ur_33_a_read_that_finds_the_short_burst_dry_is_its_one_underflow() {
        // UR-33: a read that finds an open short burst dry reports its Underflow per channel, and the continuation after it is refused
        // without another Underflow.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0, 1]).unwrap();
            for channel in [0, 1] {
                device.apply(Dir::Tx, channel, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            }
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            let (a, b) = (vec![[3277, 0]; 2], vec![[3277, 0]; 2]);
            device.tx_send(0, &[&a, &b], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.set_time(t0 + ms(1));
            let mut codes: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect();
            device.set_time(t0 + ms(2));
            device.tx_send(0, &[&a, &b], Some(t0 + 400), false, true, Duration::from_secs(1)).unwrap();
            device.set_time(t0 + ms(3));
            codes.extend(std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code));
            assert_eq!(codes.iter().filter(|code| **code == TxCode::Underflow).count(), 2, "{codes:?}");
            assert_eq!(codes.iter().filter(|code| **code == TxCode::TimeError).count(), 2, "{codes:?}");
            assert!(!codes.contains(&TxCode::BurstAck), "{codes:?}");
        });
    }

    #[test]
    fn ur_33_a_delayed_timed_open_burst_underflows_with_no_ack() {
        // UR-33: an open timed burst of two samples whose later packets arrive at later ticks: one Underflow, then one TimeError for
        // each later timed packet, no BurstAck, and the continuation's samples are not transmitted.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&[[3277, 0]; 2]], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.set_time(device.time_now().unwrap() + ms(1));
            device.tx_send(0, &[&[[6553, 0]; 2]], Some(t0 + 400), false, false, Duration::from_secs(1)).unwrap();
            device.set_time(device.time_now().unwrap() + ms(1));
            device.tx_send(0, &[&[[6553, 0]; 2]], Some(t0 + 800), false, true, Duration::from_secs(1)).unwrap();
            device.set_time(t0 + ms(2));
            let codes: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect();
            assert_eq!(codes, [TxCode::Underflow, TxCode::TimeError, TxCode::TimeError], "{codes:?}");
            assert_eq!(device.transmitted(t0 + 400, 4), vec![None; 4], "the continuation's samples are not transmitted");
        });
    }

    #[test]
    fn ur_33_a_delayed_untimed_open_burst_underflows_with_no_ack() {
        // UR-33: an untimed open burst of two samples, closed by an untimed packet at a later tick: one Underflow, one TimeError for the
        // untimed closing packet, no BurstAck, and the closing packet's samples are not transmitted.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            device.tx_send(0, &[&[[3277, 0]; 2]], None, true, false, Duration::from_secs(1)).unwrap();
            let start = device.time_now().unwrap();
            device.set_time(start + ms(1));
            device.tx_send(0, &[&[[6553, 0]; 2]], None, false, true, Duration::from_secs(1)).unwrap();
            device.set_time(start + ms(2));
            let codes: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect();
            assert_eq!(codes, [TxCode::Underflow, TxCode::TimeError], "{codes:?}");
            assert_eq!(device.transmitted(start + 400, 2), vec![None; 2], "the closing packet's samples are not transmitted");
        });
    }

    #[test]
    fn ur_33_a_delayed_untimed_open_burst_with_a_middle_packet_reports_once() {
        // UR-33: an untimed open burst of two samples, an untimed middle packet and an untimed end at later ticks: one Underflow, one TimeError for the middle packet, nothing for the end, no BurstAck, and no continuation sample is transmitted.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            device.tx_send(0, &[&[[3277, 0]; 2]], None, true, false, Duration::from_secs(1)).unwrap();
            let start = device.time_now().unwrap();
            device.set_time(start + ms(1));
            device.tx_send(0, &[&[[6553, 0]; 2]], None, false, false, Duration::from_secs(1)).unwrap();
            device.set_time(start + ms(2));
            device.tx_send(0, &[&[[6553, 0]; 2]], None, false, true, Duration::from_secs(1)).unwrap();
            device.set_time(start + ms(3));
            let codes: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect();
            assert_eq!(codes, [TxCode::Underflow, TxCode::TimeError], "{codes:?}");
            assert_eq!(device.transmitted(start + 400, 4), vec![None; 4], "the continuation's samples are not transmitted");
        });
    }

    #[test]
    fn ur_33_a_timed_open_burst_with_untimed_continuations_reports_once_per_channel() {
        // UR-33: a timed open first packet whose later packets are untimed reports as the bench did (2026-11-06): one Underflow per channel,
        // then one TimeError per channel for the first untimed continuation and none for the packets after it.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0, 1]).unwrap();
            for channel in [0, 1] {
                device.apply(Dir::Tx, channel, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            }
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            let (a, b) = (vec![[3277, 0]; 2], vec![[3277, 0]; 2]);
            device.tx_send(0, &[&a, &b], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.set_time(device.time_now().unwrap() + ms(1));
            device.tx_send(0, &[&a, &b], None, false, false, Duration::from_secs(1)).unwrap();
            device.set_time(device.time_now().unwrap() + ms(1));
            device.tx_send(0, &[&a, &b], None, false, true, Duration::from_secs(1)).unwrap();
            device.set_time(t0 + ms(2));
            let codes: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect();
            assert_eq!(codes, [TxCode::Underflow, TxCode::Underflow, TxCode::TimeError, TxCode::TimeError], "{codes:?}");
            assert_eq!(device.transmitted(t0 + 400, 4), vec![None; 4], "the continuation's samples are not transmitted");
        });
    }

    #[test]
    fn ur_33_a_closed_four_sample_packet_is_not_dropped() {
        // UR-33: a closed timed first packet of four samples is the smallest that plays at 1 MS/s (the closed control of the drop above).
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&[[3277, 0]; 4]], Some(t0), true, true, Duration::from_secs(1)).unwrap();
            device.set_time(t0 + ms(1));
            let codes: Vec<_> = std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect();
            assert_eq!(codes, [TxCode::BurstAck], "{codes:?}");
        });
    }

    /// The reports queued on transmit stream 0 that are due: a BurstAck is due at its tick (the fake holds it until then).
    fn reports(device: &FakeDevice) -> Vec<TxCode> {
        std::iter::from_fn(|| device.tx_async(0, Duration::ZERO).unwrap()).map(|report| report.code).collect()
    }

    /// Sets the device's time to `end + 1` and reads the one BurstAck a device burst that ended at `end` makes.
    fn acked(device: &FakeDevice, end: i64) {
        device.set_time(end + 1);
        assert_eq!(reports(device), [TxCode::BurstAck], "the device burst that ended at {end} is acknowledged");
    }

    /// A manual device at `rate` (`ratio` ticks a sample) with a closed device burst of `len` samples at t0, acknowledged. Returns its end.
    fn closed_burst_at(device: &FakeDevice, rate: f64, ratio: i64, len: usize) -> i64 {
        device.set_time_now(0).unwrap();
        device.tx_open(0, &[0]).unwrap();
        device.apply(Dir::Tx, 0, &Settings { rate: Some(rate), ..Settings::default() }).unwrap();
        let t0 = (device.time_now().unwrap() / ratio + 20_000) * ratio;
        device.tx_send(0, &[&vec![[3277, 0]; len]], Some(t0), true, true, Duration::from_secs(1)).unwrap();
        let end = t0 + len as i64 * ratio;
        acked(device, end);
        end
    }

    /// A manual device at 1 MS/s (200 ticks a sample) with a closed device burst of `len` samples at `t0`, acknowledged. Returns its end.
    fn closed_burst(device: &FakeDevice, len: usize) -> i64 {
        closed_burst_at(device, 1e6, 200, len)
    }

    /// A timed closed SOB of four samples at `at` is refused: one TimeError, nothing transmitted. The clock does not move.
    fn assert_refused(device: &FakeDevice, at: i64, case: &str) {
        device.tx_send(0, &[&[[6553, 0]; 4]], Some(at), true, true, Duration::from_secs(1)).unwrap();
        assert_eq!(reports(device), [TxCode::TimeError], "{case}: refused at {at}");
        assert_eq!(device.transmitted(at, 4), vec![None; 4], "{case}: nothing is transmitted");
    }

    /// A timed closed SOB of four samples at `at` plays: a BurstAck after its end, its samples transmitted. Moves the clock past it.
    fn assert_plays(device: &FakeDevice, at: i64, ratio: i64, case: &str) {
        device.tx_send(0, &[&[[6553, 0]; 4]], Some(at), true, true, Duration::from_secs(1)).unwrap();
        device.set_time(at + 4 * ratio + 1);
        assert_eq!(reports(device), [TxCode::BurstAck], "{case}: plays at {at}");
        assert_eq!(device.transmitted(at, 4), vec![Some([6553, 0]); 4], "{case}");
    }

    #[test]
    fn ur_33_a_timed_sob_within_the_gap_of_a_closed_short_burst_is_refused() {
        // UR-33 (F8): an idle timed SOB less than the gap (15 samples at 1 MS/s) after a closed device burst of at most 32 transmitted
        // samples is refused per channel and sets no BurstAck; the gap after it plays.
        for len in [4usize, 32] {
            let device = manual(FakeConfig::default());
            participant(&device, move |device| {
                let end = closed_burst(&device, len);
                for gap in 1..15i64 {
                    assert_refused(&device, end + gap * 200, &format!("len {len}, gap {gap}"));
                }
                assert_plays(&device, end + 15 * 200, 200, &format!("len {len}, gap 15"));
            });
        }
    }

    #[test]
    fn ur_33_a_timed_sob_before_the_gap_after_a_closed_short_burst_is_refused_at_each_rate() {
        // UR-33 (UR-22): the gap is max(3, ceil(15 µs x rate)) samples at the stream's rate, here written out: 15, 30, 43 (N = 70, 42.86
        // rounded up), 150, 1 500 and 3 000 samples at 1, 2, 2.857, 10, 100 and 200 MS/s. One tick before it the SOB is refused; at it, it plays.
        for (rate, ratio, gap) in [(1e6, 200i64, 15i64), (2e6, 100, 30), (200e6 / 70.0, 70, 43), (10e6, 20, 150), (100e6, 2, 1_500), (200e6, 1, 3_000)] {
            let device = manual(FakeConfig::default());
            participant(&device, move |device| {
                let end = closed_burst_at(&device, rate, ratio, 4);
                let case = format!("{rate} S/s, gap {gap}");
                assert_refused(&device, end + gap * ratio - 1, &case);
                assert_plays(&device, end + gap * ratio, ratio, &case);
            });
        }
    }

    #[test]
    fn ur_33_the_fake_guard_has_a_floor_of_three_samples_at_a_slow_rate() {
        // UR-33: at 98 kS/s (ratio 2 040) 15 µs is under two samples, so the floor of three decides. The raw fake takes the rate: the grid
        // floor of 1 MS/s is the Provider's (RM-8), not the device's. This pins the formula's floor only: the bench saw closed bursts of at most four
        // samples underflow themselves at 0.4 MS/s and below (and an unacknowledged flush at 0.25), a shape no gap models.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let end = closed_burst_at(&device, 200e6 / 2_040.0, 2_040, 4);
            assert_refused(&device, end + 3 * 2_040 - 1, "98 kS/s");
            assert_plays(&device, end + 3 * 2_040, 2_040, "98 kS/s");
        });
    }

    #[test]
    fn ur_33_a_closed_burst_over_32_keeps_the_gap_of_three() {
        // UR-33 (F8): the short guard is for a device burst of at most 32 transmitted samples. After a 33-sample closed burst, and after a
        // 32-sample open first send closed by a two-sample continuation (34 in all), a timed SOB one or two samples past the end is refused,
        // and three past it plays.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let end = closed_burst(&device, 33);
            assert_refused(&device, end + 200, "33 samples, gap 1");
            assert_refused(&device, end + 2 * 200, "33 samples, gap 2");
            assert_plays(&device, end + 3 * 200, 200, "33 samples, gap 3");
        });
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&[[3277, 0]; 32]], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.tx_send(0, &[&[[3277, 0]; 2]], None, false, true, Duration::from_secs(1)).unwrap();
            let end = t0 + 34 * 200;
            acked(&device, end);
            assert_refused(&device, end + 2 * 200, "34 samples, gap 2");
            assert_plays(&device, end + 3 * 200, 200, "34 samples, gap 3");
        });
    }

    #[test]
    fn ur_33_a_timed_sob_within_three_samples_of_a_longer_close_is_refused() {
        // UR-33 (D3): after a closed burst of more than 32 samples the next timed SOB keeps three samples at every ratio, at 1 and 200 MS/s alike
        // (the bench needs fewer at interpolation 4 and up; the fake is stricter there, and never looser at 1 MS/s and up). The slow-rate test below pins the formula's floor only.
        for (rate, ratio) in [(1e6, 200i64), (200e6, 1)] {
            let device = manual(FakeConfig::default());
            participant(&device, move |device| {
                let end = closed_burst_at(&device, rate, ratio, 33);
                assert_refused(&device, end + 3 * ratio - 1, &format!("{rate} S/s"));
                assert_plays(&device, end + 3 * ratio, ratio, &format!("{rate} S/s"));
            });
        }
    }

    #[test]
    fn ur_33_a_refused_open_sob_refuses_its_device_burst_through_its_eob() {
        // UR-33 (F8): a refused open SOB refuses its whole device burst: each timed continuation is refused, and an untimed one is
        // refused once and then the rest are silent, through the EOB. No BurstAck follows, and the next normal SOB plays.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let end = closed_burst(&device, 4);
            device.tx_send(0, &[&[[6553, 0]; 100]], Some(end + 14 * 200), true, false, Duration::from_secs(1)).unwrap();
            assert_eq!(reports(&device), [TxCode::TimeError], "the open SOB at end + 14 is refused");
            device.tx_send(0, &[&[[6553, 0]; 4]], Some(end + 114 * 200), false, true, Duration::from_secs(1)).unwrap();
            assert_eq!(reports(&device), [TxCode::TimeError], "a timed continuation is refused through its EOB");
            assert_eq!(device.transmitted(end + 14 * 200, 104), vec![None; 104], "nothing of the refused burst is sent");
            assert_plays(&device, end + 15 * 200, 200, "the next normal SOB");
        });
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let end = closed_burst(&device, 4);
            device.tx_send(0, &[&[[6553, 0]; 100]], Some(end + 14 * 200), true, false, Duration::from_secs(1)).unwrap();
            assert_eq!(reports(&device), [TxCode::TimeError]);
            device.tx_send(0, &[&[[6553, 0]; 50]], None, false, false, Duration::from_secs(1)).unwrap();
            device.tx_send(0, &[&[[6553, 0]; 4]], None, false, true, Duration::from_secs(1)).unwrap();
            assert_eq!(reports(&device), [TxCode::TimeError], "an untimed continuation is refused once, then silent through the EOB");
            assert_plays(&device, end + 15 * 200, 200, "the next normal SOB");
        });
    }

    #[test]
    fn ur_33_a_refused_open_sob_s_dropped_close_leaves_the_short_guard() {
        // UR-33 (Sol finding 2): only an accepted burst's dropped close arms the guard. A closed 4 guards the gap (15 samples) past its end; a refused
        // 100-sample open SOB and its refused closing continuation (104 samples, over the bound) must not clear that guard.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let end = closed_burst(&device, 4);
            device.tx_send(0, &[&[[6553, 0]; 100]], Some(end + 14 * 200), true, false, Duration::from_secs(1)).unwrap();
            assert_eq!(reports(&device), [TxCode::TimeError], "the open SOB at end + 14 is refused");
            device.tx_send(0, &[&[[6553, 0]; 4]], Some(end + 114 * 200), false, true, Duration::from_secs(1)).unwrap();
            assert_eq!(reports(&device), [TxCode::TimeError], "its timed closing continuation is refused");
            // A dropped close armed from where the device stands (end + 4) would keep three samples (104 transmitted): end + 7. The closed 4's own guard
            // holds until end + 15, so a SOB at end + 10 is refused only if the refused burst left it alone.
            assert_refused(&device, end + 10 * 200, "a timed SOB at end + 10 is still refused by the closed 4's guard");
        });
    }

    #[test]
    fn ur_33_the_short_guard_counts_the_device_burst_not_its_last_packet() {
        // UR-33 (F8): the guard counts the transmitted samples of the whole device burst. A 30-sample open first packet (not armed) with a
        // two-sample closing continuation is 32 and guarded at the gap; with a 32-sample first packet it is 34 and keeps three.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&[[3277, 0]; 30]], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.tx_send(0, &[&[[3277, 0]; 2]], None, false, true, Duration::from_secs(1)).unwrap();
            let end = t0 + 32 * 200;
            acked(&device, end);
            assert_refused(&device, end + 14 * 200, "32 transmitted samples");
            assert_plays(&device, end + 15 * 200, 200, "32 transmitted samples");
        });
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&[[3277, 0]; 32]], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.tx_send(0, &[&[[3277, 0]; 2]], None, false, true, Duration::from_secs(1)).unwrap();
            let end = t0 + 34 * 200;
            acked(&device, end);
            assert_refused(&device, end + 2 * 200, "34 transmitted samples, gap 2");
            assert_plays(&device, end + 3 * 200, 200, "34 transmitted samples, gap 3");
        });
    }

    #[test]
    fn ur_33_an_abandoned_30_sample_open_send_is_guarded_as_a_short_burst() {
        // UR-33 (F8, the abandon exception): a 30-sample open first send (not armed) closed by its two-zero end packet is 32 transmitted
        // samples and guarded at the gap past its end; the owner's front for this close is the gap past its padded end too (tx.rs), so they agree.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&[[3277, 0]; 30]], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.tx_send(0, &[&[[0, 0]; 2]], None, false, true, Duration::from_secs(1)).unwrap();
            let end = t0 + 32 * 200;
            acked(&device, end);
            assert_refused(&device, end + 3 * 200, "three past the end");
            assert_refused(&device, end + 14 * 200, "fourteen past the end");
            assert_plays(&device, end + 15 * 200, 200, "at the gap past the end");
        });
    }

    #[test]
    fn ur_33_an_armed_burst_s_dropped_close_arms_the_short_guard() {
        // UR-33 (F8): a 20-sample open first packet at 1 MS/s is armed; its two-zero close, at a later device tick, is dropped by the fault.
        // The 22 samples still close a device burst of at most 32, so it is guarded at the gap (15 samples) past where the device ran dry plus the close.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&[[3277, 0]; 20]], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.set_time(t0 + 1);
            device.tx_send(0, &[&[[0, 0]; 2]], None, false, true, Duration::from_secs(1)).unwrap();
            assert_eq!(reports(&device), [TxCode::Underflow, TxCode::TimeError], "the armed burst runs dry and its close is dropped");
            let end = t0 + 22 * 200;
            assert_refused(&device, end + 5 * 200, "five samples past the end");
            assert_refused(&device, end + 14 * 200, "fourteen past the end");
            assert_plays(&device, end + 15 * 200, 200, "the gap past the end");
        });
    }

    #[test]
    fn ur_33_a_30_sample_open_send_below_interpolation_80_is_guarded_at_the_gap_past_its_end() {
        // UR-33 (F8): at 4 MS/s (interpolation 50) an open first packet is not armed; closed by two zeros it is 32 samples, guarded 60 samples
        // (15 µs at 4 MS/s) past its end.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(4e6), ..Settings::default() }).unwrap();
            let t0 = (device.time_now().unwrap() / 50 + 20_000) * 50;
            device.tx_send(0, &[&[[3277, 0]; 30]], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.tx_send(0, &[&[[0, 0]; 2]], None, false, true, Duration::from_secs(1)).unwrap();
            let end = t0 + 32 * 50;
            acked(&device, end);
            assert_refused(&device, end + 5 * 50, "five samples past the end");
            assert_refused(&device, end + 59 * 50, "59 past the end");
            assert_plays(&device, end + 60 * 50, 50, "60 past the end");
        });
    }

    #[test]
    fn ur_33_a_new_sob_restarts_the_short_burst_count() {
        // UR-33 (F8): a closed 4-sample burst after a 32-sample one starts its own count, so its own guard holds. A count carried over
        // (36 samples) would leave it at three samples, not the gap.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
            device.tx_send(0, &[&[[3277, 0]; 30]], Some(t0), true, false, Duration::from_secs(1)).unwrap();
            device.tx_send(0, &[&[[0, 0]; 2]], None, false, true, Duration::from_secs(1)).unwrap();
            let end = t0 + 32 * 200;
            acked(&device, end);
            let second = end + 15 * 200;
            device.tx_send(0, &[&[[6553, 0]; 4]], Some(second), true, true, Duration::from_secs(1)).unwrap();
            let second_end = second + 4 * 200;
            acked(&device, second_end);
            assert_refused(&device, second_end + 5 * 200, "five samples past the second burst's end");
        });
    }

    #[test]
    fn ur_33_set_time_now_clears_the_short_guard() {
        // UR-33: a new time zero ends the guard of the old one, whose ticks belong to the old time base.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            closed_burst(&device, 4);
            device.set_time_now(0).unwrap();
            device.tx_send(0, &[&[[13107, 0]; 4]], Some(1_000_000), true, true, Duration::from_secs(1)).unwrap();
            device.set_time(1_000_000 + 4 * 200 + 1);
            assert_eq!(reports(&device), [TxCode::BurstAck], "after a new time zero the old guard does not refuse it");
        });
    }

    #[test]
    fn ur_33_an_untimed_four_zero_flush_is_a_closed_short_burst() {
        // UR-33: the owner's T3 flush (four zeros, untimed, SOB and EOB) is a closed short device burst: a timed start less than the gap
        // (15 samples at 1 MS/s) past its end is refused.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
            let start = device.time_now().unwrap();
            device.tx_send(0, &[&[[0, 0]; 4]], None, true, true, Duration::from_secs(1)).unwrap();
            let end = start + 4 * 200;
            acked(&device, end);
            assert_refused(&device, end + 5 * 200, "five samples past the flush");
            assert_refused(&device, end + 14 * 200, "fourteen past the flush");
            assert_plays(&device, end + 15 * 200, 200, "the gap past the flush");
        });
    }

    fn freq(hz: f64) -> Settings {
        Settings { freq: Some(hz), ..Settings::default() }
    }

    /// Transmits `n` samples of one value from `start` on transmit channel 0, so that a
    /// receive sample at the same tick shows the value exactly while the two frequencies agree.
    const BURST: Iq = [16384, 8192];
    fn loopback_burst(device: &FakeDevice, start: i64, n: usize) {
        device.tx_open(0, &[0]).unwrap();
        let wave = vec![BURST; n];
        device.tx_send(0, &[&wave], Some(start), true, true, Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn ur_33_an_untimed_write_lands_at_once() {
        // UR-33 (R5): an untimed write is the chain's value from the instant it is made.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let _ = start_rx(&device);
            device.apply(Dir::Rx, 0, &freq(3e9)).unwrap();
            let written = device.time_now().unwrap();
            assert_eq!(device.freq_at(Dir::Rx, 0, written), 3e9, "the untimed write is at once");
        });
    }

    #[test]
    fn untimed_write_in_a_loopback_burst_splits_the_received_samples() {
        // UR-33 (R5): a sample's value is the chain's at its own tick. An untimed write made in the
        // middle of a loopback burst leaves the samples before it as the burst, and the samples
        // after it do not carry the burst's frequency.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let start = start_rx(&device);
            loopback_burst(&device, start, 7_000);
            device.host().sleep(Duration::from_millis(9));
            device.apply(Dir::Rx, 0, &freq(2e9)).unwrap();
            device.host().sleep(Duration::from_millis(2));
            let RxRecv::Samples { samples, .. } = device.rx_recv(0, 5_000, Duration::from_millis(50), false) else { panic!("samples") };
            assert_eq!(samples[0][100], BURST, "before the write");
            assert_eq!(samples[0][3_000], BURST, "before the write");
            assert_ne!(samples[0][4_500], BURST, "after the write");
        });
    }

    #[test]
    fn untimed_front_end_value_follows_the_spec() {
        // UR-33: a spec change moves each front end with its settings: an untimed frequency set on
        // channel 1 is read back on channel 0 once the spec reorders the front ends, and channel 1
        // takes the default.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let dir = Dir::Rx;
            device.set_time_now(0).unwrap();
            device.apply(dir, 1, &freq(2e9)).unwrap();
            device.set_subdev_spec(dir, "B:0 A:0").unwrap();
            assert_eq!(device.read_back(dir, 0).freq, Some(2e9), "the front end followed its settings to channel 0");
            assert_eq!(device.read_back(dir, 1).freq, Some(1e9), "and channel 1 took the default");
        });
    }

    /// A timed transmit send of `n` samples at `at` (`None` for one without a time).
    fn tx_header(device: &FakeDevice) -> Option<i64> {
        device.lock().dsp.get(&(Dir::Tx as usize, (0, 0))).and_then(|chain| chain.tx_header)
    }

    fn send(device: &FakeDevice, at: Option<i64>, n: usize, sob: bool, eob: bool) {
        send_channels(device, 1, at, n, sob, eob);
    }

    fn send_channels(device: &FakeDevice, channels: usize, at: Option<i64>, n: usize, sob: bool, eob: bool) {
        let wave = vec![BURST; n];
        let buffers: Vec<&[Iq]> = (0..channels).map(|_| &wave[..]).collect();
        device.tx_send(0, &buffers, at, sob, eob, Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn ur_33_an_untimed_two_zero_eob_clears_the_stale_duc_header() {
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let start = device.time_now().unwrap();
            send(&device, Some(start), 2, true, false);
            device.tx_close(0);
            {
                let st = device.lock();
                let chain = st.dsp.get(&(Dir::Tx as usize, (0, 0))).unwrap();
                assert!(chain.tx_header.is_some() && chain.tx_header_stale);
            }

            device.tx_open(0, &[0]).unwrap();
            send(&device, None, 2, true, true);
            let st = device.lock();
            let chain = st.dsp.get(&(Dir::Tx as usize, (0, 0))).unwrap();
            assert_eq!(chain.tx_header, None);
            assert!(!chain.tx_header_stale);
        });
    }

    #[test]
    fn ur_33_a_one_sample_eob_has_no_burst_ack() {
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            device.set_time_now(0).unwrap();
            device.tx_open(0, &[0]).unwrap();
            let start = device.time_now().unwrap();
            send(&device, Some(start), 1, true, true);
            device.set_time(start);
            assert!(device.tx_async(0, Duration::ZERO).unwrap().is_none(), "the one-sample EOB loses its acknowledgement");
        });
    }
    // A timed receive start queued on the radio's command FIFO outlives its streamer: a close and a
    // reopen do not cancel it, an untimed stop does (UR-33; the bench of 2026-11-13, #67). Each
    // scenario runs on participants of the manual clock, 50 ms ahead of an origin on a 1 MS/s grid.

    /// Opens `channels` as stream `stream` (channel 0's rate is 1 MS/s on both), starts it 50 ms
    /// ahead and returns the origin.
    fn queue_start(device: &FakeDevice, stream: usize, channels: &[usize]) -> i64 {
        device.set_time_now(0).unwrap();
        for chan in [0, 1] {
            device.apply(Dir::Rx, chan, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
        }
        device.rx_open(stream, channels).unwrap();
        let origin = device.time_now().unwrap() / 200 * 200 + ms(50);
        device.rx_start(stream, origin).unwrap();
        origin
    }

    /// Reads `stream` until the device's time passes `tick`, returning every block's first tick.
    fn first_ticks_until(device: &FakeDevice, stream: usize, tick: i64) -> Vec<i64> {
        let mut ticks = Vec::new();
        while device.time_now().unwrap() <= tick {
            if let RxRecv::Samples { first_tick, .. } = device.rx_recv(stream, 2_000, Duration::from_millis(10), false) {
                ticks.push(first_tick);
            }
        }
        ticks
    }

    #[test]
    fn ur_33_an_untimed_stop_before_a_queued_origin_cancels_it() {
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let origin = queue_start(&device, 0, &[0]);
            device.rx_stop(0).unwrap();
            assert_eq!(first_ticks_until(&device, 0, origin + ms(100)), Vec::<i64>::new(), "nothing of the cancelled start");
            let fresh = device.time_now().unwrap() / 200 * 200 + ms(5);
            device.rx_start(0, fresh).unwrap();
            assert_eq!(first_ticks_until(&device, 0, fresh + ms(10)).first(), Some(&fresh), "a fresh start delivers from its own origin");
        });
    }

    #[test]
    fn ur_33_a_close_and_reopen_does_not_cancel_a_queued_start() {
        for variant in ["close_streams", "rx_close", "a replacing rx_open"] {
            let device = manual(FakeConfig::default());
            participant(&device, move |device| {
                let origin = queue_start(&device, 0, &[0]);
                match variant {
                    "close_streams" => device.close_streams(),
                    "rx_close" => device.rx_close(0),
                    _ => {}
                }
                device.rx_open(0, &[0]).unwrap();
                let ticks = first_ticks_until(&device, 0, origin + ms(10));
                assert_eq!(ticks.first(), Some(&origin), "{variant}: the old start's first block arrives on the reopened streamer at its origin");
            });
        }
    }

    #[test]
    fn ur_33_a_stop_before_the_close_or_on_the_reopened_streamer_cancels_the_orphan() {
        for stop_first in [true, false] {
            let device = manual(FakeConfig::default());
            participant(&device, move |device| {
                let origin = queue_start(&device, 0, &[0]);
                if stop_first {
                    device.rx_stop(0).unwrap();
                }
                device.close_streams();
                device.rx_open(0, &[0]).unwrap();
                if !stop_first {
                    device.rx_stop(0).unwrap();
                    // The stop took the start out of the radio's queue: a later close and reopen finds none.
                    device.close_streams();
                    device.rx_open(0, &[0]).unwrap();
                }
                assert_eq!(first_ticks_until(&device, 0, origin + ms(100)), Vec::<i64>::new(), "stop before the close: {stop_first}");
            });
        }
    }

    #[test]
    fn ur_33_an_orphan_is_adopted_per_channel_whatever_the_stream_number() {
        // A start on channels 0 and 1, the streamer closed: each channel's pending start goes to
        // the streamer that opens that channel (INFERRED: the bench reopened one channel), by
        // channel, not by stream number, and an adopted start used up or stopped leaves the other's.
        for stop_the_first in [false, true] {
            let device = manual(FakeConfig::default());
            participant(&device, move |device| {
                let origin = queue_start(&device, 0, &[0, 1]);
                device.close_streams();
                device.rx_open(5, &[0]).unwrap();
                if stop_the_first {
                    device.rx_stop(5).unwrap();
                }
                device.rx_open(6, &[1]).unwrap();
                assert_eq!(first_ticks_until(&device, 6, origin + ms(10)).first(), Some(&origin), "channel 1 still has its start (stop of channel 0's: {stop_the_first})");
                assert_eq!(!first_ticks_until(&device, 5, origin + ms(20)).is_empty(), !stop_the_first, "channel 0's start, on a stream of another number, unless stopped");
            });
        }
    }

    #[test]
    fn ur_33_a_start_queued_behind_an_unread_tail_survives_a_close_and_reopen() {
        // A runs past its origin and is stopped with samples unread; B is queued behind that tail and
        // the streamer is closed before B's origin: B is the radio's pending start, and arrives at
        // its origin on the reopened streamer, none of A's tail with it.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let origin = queue_start(&device, 0, &[0]);
            device.host().sleep(Duration::from_millis(60));
            device.rx_stop(0).unwrap();
            let queued = device.time_now().unwrap() / 200 * 200 + ms(50);
            device.rx_start(0, queued).unwrap();
            device.close_streams();
            device.rx_open(0, &[0]).unwrap();
            let ticks = first_ticks_until(&device, 0, queued + ms(10));
            assert!(origin < queued && ticks.first() == Some(&queued), "B's first block is at its origin {queued}: {ticks:?}");
            assert_eq!(ticks[1] - ticks[0], 2_000 * 200, "at B's own rate, 1 MS/s: {ticks:?}");
        });
    }

    #[test]
    fn ur_33_a_close_of_a_stream_that_has_begun_leaves_no_start_for_a_reopen() {
        // The fake's model of a close after the origin (INFERRED for the hardware): a stream that already delivers leaves nothing queued.
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let origin = queue_start(&device, 0, &[0]);
            assert_eq!(first_ticks_until(&device, 0, origin + ms(10)).first(), Some(&origin), "the stream begins");
            device.close_streams();
            device.rx_open(0, &[0]).unwrap();
            assert_eq!(first_ticks_until(&device, 0, device.time_now().unwrap() + ms(100)), Vec::<i64>::new(), "nothing from the closed stream");
        });
    }

    #[test]
    fn ur_33_a_reopen_on_other_channels_inherits_nothing() {
        let device = manual(FakeConfig::default());
        participant(&device, |device| {
            let origin = queue_start(&device, 0, &[0]);
            device.close_streams();
            device.rx_open(0, &[1]).unwrap();
            assert_eq!(first_ticks_until(&device, 0, origin + ms(100)), Vec::<i64>::new(), "channel 1 had no start");
        });
    }

    #[test]
    fn ur_33_an_orphan_does_not_outlive_its_origin_a_new_time_or_a_spec_change() {
        // INFERRED limits (the bench reopened before the origin): a reopen after the origin, a new
        // time base (`set_time_now`) or a rebuilt channel map inherits nothing.
        for variant in ["after the origin", "set_time_now", "set_subdev_spec"] {
            let device = manual(FakeConfig::default());
            participant(&device, move |device| {
                let origin = queue_start(&device, 0, &[0]);
                device.close_streams();
                match variant {
                    "after the origin" => device.host().sleep(Duration::from_millis(70)),
                    "set_time_now" => device.set_time_now(0).unwrap(),
                    _ => device.set_subdev_spec(Dir::Rx, "A:0 B:0").unwrap(),
                }
                // A rebuilt channel map starts its channels at their defaults again.
                device.apply(Dir::Rx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
                device.rx_open(0, &[0]).unwrap();
                let until = if variant == "after the origin" { device.time_now().unwrap() + ms(100) } else { origin + ms(100) };
                assert_eq!(first_ticks_until(&device, 0, until), Vec::<i64>::new(), "{variant}");
            });
        }
    }

    // ---------------------------------------------------------------- PPS (UR-33's time paragraph)

    /// Root ticks of `seconds` seconds on the fake's 200 MHz master clock.
    fn ticks(seconds: i64) -> i64 {
        seconds * 200_000_000
    }

    /// Moves a manual clock to host time `at` exactly: the calling thread is its one participant.
    fn sleep_to(device: &FakeDevice, at: Duration) {
        let now = device.host().now();
        assert!(now <= at, "the clock is already at {now:?}, past {at:?}");
        device.host().sleep(at - now);
    }

    /// A device with only the required methods: the two PPS calls are the trait's defaults (UR-2).
    struct Minimal;

    impl Device for Minimal {
        fn describe(&self) -> serde_json::Value {
            unimplemented!()
        }
        fn fidelity(&self) -> Fidelity {
            unimplemented!()
        }
        fn master_clock_rate(&self) -> u64 {
            unimplemented!()
        }
        fn channels(&self, _dir: Dir) -> Result<usize, DeviceError> {
            unimplemented!()
        }
        fn front_end(&self, _dir: Dir, _chan: usize) -> Result<String, DeviceError> {
            unimplemented!()
        }
        fn serial(&self) -> Result<String, DeviceError> {
            unimplemented!()
        }
        fn set_subdev_spec(&self, _dir: Dir, _markup: &str) -> Result<(), DeviceError> {
            unimplemented!()
        }
        fn rates(&self, _dir: Dir, _chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError> {
            unimplemented!()
        }
        fn set_sources(&self, _clock: &str, _time: &str) -> Result<(), DeviceError> {
            unimplemented!()
        }
        fn set_time_now(&self, _ticks: i64) -> Result<(), DeviceError> {
            unimplemented!()
        }
        fn time_now(&self) -> Result<i64, DeviceError> {
            unimplemented!()
        }
        fn ref_locked(&self) -> Result<Option<bool>, DeviceError> {
            unimplemented!()
        }
        fn lo_locked(&self, _dir: Dir, _chan: usize) -> Result<Option<bool>, DeviceError> {
            unimplemented!()
        }
        fn apply(&self, _dir: Dir, _chan: usize, _s: &Settings) -> Result<Applied, DeviceError> {
            unimplemented!()
        }
        fn rx_open(&self, _stream: usize, _channels: &[usize]) -> Result<(), DeviceError> {
            unimplemented!()
        }
        fn rx_start(&self, _stream: usize, _at: i64) -> Result<(), DeviceError> {
            unimplemented!()
        }
        fn rx_packet_samples(&self, _stream: usize) -> usize {
            unimplemented!()
        }
        fn rx_stop(&self, _stream: usize) -> Result<(), DeviceError> {
            unimplemented!()
        }
        fn rx_recv(&self, _stream: usize, _n: usize, _timeout: Duration, _one_packet: bool) -> RxRecv {
            unimplemented!()
        }
        fn tx_open(&self, _stream: usize, _channels: &[usize]) -> Result<(), DeviceError> {
            unimplemented!()
        }
        fn tx_send(&self, _stream: usize, _samples: &[&[Iq]], _at: Option<i64>, _sob: bool, _eob: bool, _timeout: Duration) -> Result<usize, DeviceError> {
            unimplemented!()
        }
        fn tx_async(&self, _stream: usize, _timeout: Duration) -> Result<Option<TxReport>, DeviceError> {
            unimplemented!()
        }
        fn rx_close(&self, _stream: usize) {
            unimplemented!()
        }
        fn tx_close(&self, _stream: usize) {
            unimplemented!()
        }
        fn close_streams(&self) {
            unimplemented!()
        }
        fn mark_lost(&self) {
            unimplemented!()
        }
        fn raise_thread_priority(&self) -> Result<(), DeviceError> {
            unimplemented!()
        }
    }

    #[test]
    fn rp2_16_the_replay_defaults_refuse_without_a_loss() {
        // UR-2b: a device with no Replay block, `UhdDevice` until it has one included, refuses every Replay call and is not lost.
        let device = Minimal;
        let play = ReplayPlay { port: 0, offset_bytes: 0, buffer_bytes: 8, num_samps: 2, at: None, eob: true };
        let answers = [
            ("replay_open", device.replay_open(&[]).err()),
            ("replay_rx_start", device.replay_rx_start(0, 2, 0).err()),
            ("replay_recv", device.replay_recv(0, &mut [], Duration::ZERO).err()),
            ("replay_rx_stop", device.replay_rx_stop(None).err()),
            ("replay_record", device.replay_record(0, 0, 8).err()),
            ("replay_send", device.replay_send(0, &[], Duration::ZERO).err()),
            ("replay_fullness", device.replay_fullness(0).err()),
            ("replay_record_restart", device.replay_record_restart(0).err()),
            ("replay_play", device.replay_play(&play).err()),
            ("replay_stop", device.replay_stop(0).err()),
            ("replay_poll", device.replay_poll().err()),
        ];
        for (what, error) in answers {
            let error = error.unwrap_or_else(|| panic!("{what} answered Ok"));
            assert!(!error.lost && error.device.is_none() && error.message.contains("has no Replay block"), "{what}: {error:?}");
        }
    }

    #[test]
    fn ur_02_the_two_pps_methods_default_to_not_on_this_device() {
        // UR-2: a device with no such call answers both with an error that is not a loss.
        let device = Minimal;
        for (what, error) in [("time_last_pps", device.time_last_pps().unwrap_err()), ("set_time_next_pps", device.set_time_next_pps(ticks(1)).unwrap_err())] {
            assert!(!error.lost, "{what}'s default is not a loss: {error:?}");
            assert_eq!(error.device, None, "{what}'s default names no device: {error:?}");
            assert!(error.message.contains("not on this device"), "{what}'s default: {:?}", error.message);
        }
    }

    #[test]
    fn fake_time_last_pps_is_the_count_at_the_last_whole_host_second() {
        // UR-33: the latch is the count the device held at the last whole second of its *host*
        // clock (the creation counts as an edge at count 0), and a change of the count latches
        // the edge it passes before the change takes effect. The fake counts from its creation,
        // a fraction of a microsecond after the host clock's zero, so an edge's count is read
        // from the device at that edge, and the seconds between two edges are asserted exactly.
        let device = manual(FakeConfig::default());
        let _guard = device.host().drive();
        sleep_to(&device, Duration::from_millis(400));
        assert_eq!(device.time_last_pps().unwrap(), 0, "the creation's edge at count 0, before the first whole host second");
        sleep_to(&device, Duration::from_secs(1));
        let edge_1 = device.time_now().unwrap();
        assert_eq!(device.time_last_pps().unwrap(), edge_1, "the count the clock held at host second 1");
        sleep_to(&device, Duration::from_secs(2));
        let edge_2 = device.time_now().unwrap();
        assert_eq!(device.time_last_pps().unwrap(), edge_2, "the count the clock held at host second 2");
        assert_eq!(edge_2 - edge_1, ticks(1), "one master-clock second between host seconds 1 and 2");
        // A count change at 2.9 s latches edge 2 first: at 2.95 s the latch is still that count,
        // not one re-derived from the count the change set.
        sleep_to(&device, Duration::from_millis(2_900));
        device.set_time(ticks(10));
        sleep_to(&device, Duration::from_millis(2_950));
        assert_eq!(device.time_last_pps().unwrap(), edge_2, "edge 2's latch, taken before set_time changed the count");
        // At 3.1 s the latch is the count the device held at host second 3: 10 s set at 2.9 s
        // plus the 0.1 s that ran to the edge (10 * 200_000_000 + 0.1 * 200_000_000 ticks).
        sleep_to(&device, Duration::from_millis(3_100));
        assert_eq!(device.time_last_pps().unwrap(), 2_020_000_000, "10 s at 2.9 s plus the 0.1 s to host second 3");
        assert_eq!(device.time_now().unwrap(), 2_040_000_000, "the current count, 10 s at 2.9 s plus the 0.2 s to 3.1 s: the latch is not the time now");
    }

    #[test]
    fn fake_a_count_change_by_set_time_now_or_a_step_back_latches_the_edge_it_passes_first() {
        // UR-33: `set_time_now` and a `StepBack` are count changes like `set_time`, and latch the edge they pass before they take effect. No `time_last_pps` is read before the
        // change, so only the change's own latch can hold edge 2's count: a latch derived afterwards from the changed count would be another number.
        for name in ["set_time_now", "a StepBack"] {
            let faults = if name == "a StepBack" { vec![FakeFault::StepBack(Duration::from_millis(2_500), ticks(1))] } else { Vec::new() };
            let device = &manual(FakeConfig { faults, ..FakeConfig::default() });
            let _guard = device.host().drive();
            sleep_to(device, Duration::from_secs(2));
            let edge_2 = device.time_now().unwrap();
            sleep_to(device, Duration::from_millis(2_900));
            if name == "set_time_now" {
                device.set_time_now(0).unwrap();
            } else {
                assert_eq!(device.time_now().unwrap(), edge_2 + ticks(1) * 9 / 10 - ticks(1), "the step back fired at this read");
            }
            sleep_to(device, Duration::from_millis(2_950));
            assert_eq!(device.time_last_pps().unwrap(), edge_2, "{name}: edge 2's latch, taken before the count changed");
        }
    }

    #[test]
    fn fake_set_time_next_pps_applies_at_the_host_edge_not_the_device_count_edge() {
        // UR-33: the arm applies at the next whole second of the *host* clock. The count was
        // reset at 0.4 s, so its own whole second falls at 1.4 s: the arm must not wait for
        // that, and the reset must not derive the creation latch from the new count.
        let device = manual(FakeConfig::default());
        let _guard = device.host().drive();
        let at = ticks(12) + ticks(1) / 4; // 12 s + 0.25 s
        sleep_to(&device, Duration::from_millis(400));
        device.set_time_now(0).unwrap();
        sleep_to(&device, Duration::from_millis(700));
        device.set_time_next_pps(at).unwrap();
        sleep_to(&device, Duration::from_millis(990));
        assert_eq!(device.time_last_pps().unwrap(), 0, "the creation's latch, not one derived from the count reset at 0.4 s (that would be -0.4 s of ticks)");
        assert_eq!(device.time_now().unwrap(), ticks(1) * 59 / 100, "the old count at 0.99 s: 0.99 - 0.4 s");
        sleep_to(&device, Duration::from_secs(1));
        assert_eq!(device.time_now().unwrap(), at, "the arm applies at host second 1, not at the count's own edge at 1.4 s");
        sleep_to(&device, Duration::from_millis(1_200));
        assert_eq!(device.time_now().unwrap(), at + ticks(1) / 5, "0.2 s past the edge");
        assert_eq!(device.time_last_pps().unwrap(), at, "the count at host second 1, the edge the arm applied at");
    }

    #[test]
    fn fake_set_time_next_pps_after_a_reset_applies_at_the_next_host_second() {
        // UR-33: the edge is a whole second of the *host* clock whatever the count. The count was reset at 0.4 s, so at 1.2 s it reads 0.8 s: an arm made then applies at
        // host second 2, not at the count's second 1 (already passed, which would apply it at once).
        let device = manual(FakeConfig::default());
        let _guard = device.host().drive();
        sleep_to(&device, Duration::from_millis(400));
        device.set_time_now(0).unwrap();
        sleep_to(&device, Duration::from_millis(1_200));
        device.set_time_next_pps(ticks(30)).unwrap();
        sleep_to(&device, Duration::from_millis(1_500));
        assert_eq!(device.time_now().unwrap(), ticks(11) / 10, "the old count, 1.1 s since the reset, before host second 2");
        sleep_to(&device, Duration::from_secs(2));
        assert_eq!(device.time_now().unwrap(), ticks(30), "the armed count from host second 2");
    }

    #[test]
    fn fake_set_time_next_pps_returns_without_waiting() {
        // UR-33: the call arms and returns; it does not wait for the edge.
        let device = manual(FakeConfig::default());
        let _guard = device.host().drive();
        sleep_to(&device, Duration::from_millis(500));
        let before = device.host().now();
        device.set_time_next_pps(ticks(3)).unwrap();
        assert_eq!(device.host().now(), before, "the call waited for the edge instead of returning after the arming");
    }

    #[test]
    fn fake_set_time_next_pps_twice_before_the_edge_keeps_the_later() {
        // UR-33: a second arm before the edge replaces the first.
        let device = manual(FakeConfig::default());
        let _guard = device.host().drive();
        sleep_to(&device, Duration::from_millis(300));
        device.set_time_next_pps(ticks(5)).unwrap();
        sleep_to(&device, Duration::from_millis(600));
        device.set_time_next_pps(ticks(7)).unwrap();
        sleep_to(&device, Duration::from_millis(1_200));
        assert_eq!(device.time_now().unwrap(), ticks(7) + ticks(1) / 5, "the later arm at host second 1, plus the 0.2 s since");
    }

    #[test]
    fn fake_set_time_next_pps_at_a_whole_second_applies_at_the_next_edge() {
        // UR-33: strictly the next whole second — an arm made at exactly 1.000 s applies at 2.000 s.
        let device = manual(FakeConfig::default());
        let _guard = device.host().drive();
        sleep_to(&device, Duration::from_secs(1));
        let before = device.time_now().unwrap();
        device.set_time_next_pps(ticks(4)).unwrap();
        sleep_to(&device, Duration::from_millis(1_500));
        assert_eq!(device.time_now().unwrap(), before + ticks(1) / 2, "the old count still runs at 1.5 s: the arm did not apply at the second it was made in");
        sleep_to(&device, Duration::from_secs(2));
        assert_eq!(device.time_now().unwrap(), ticks(4), "the arm applies at host second 2");
    }

    #[test]
    fn fake_the_latch_of_an_arm_near_the_top_of_the_range_is_its_own_value_at_the_edge_and_an_error_past_it() {
        // UR-33: an arm of `i64::MAX - 1` latches that value at its edge (the ticks run since it are added to the arm's, not after the clock's base, which overflows first), and a
        // count past the range is the device's error, not a lost device and not a saturated, plausible latch. One-line wrong change: `arm.ticks + base(at) - base(edge)` (a panic with
        // the checks on), or `saturating_add` (the second edge answers `i64::MAX`).
        let device = manual(FakeConfig::default());
        let _guard = device.host().drive();
        device.set_time_next_pps(i64::MAX - 1).unwrap();
        sleep_to(&device, Duration::from_secs(1));
        assert_eq!(device.time_last_pps().unwrap(), i64::MAX - 1, "the latch at the arm's own edge");
        sleep_to(&device, Duration::from_secs(2));
        for (what, read) in [("time_last_pps", device.time_last_pps()), ("time_now", device.time_now())] {
            let error = read.expect_err(what);
            assert!(!error.lost && error.message == "fake: the PPS latch is out of range", "{what}: {error:?}");
        }
    }

    #[test]
    fn fake_a_fold_of_an_arm_near_the_bottom_of_the_range_is_an_error_and_changes_nothing() {
        // UR-33: folding an arm of `i64::MIN + 1` past its edge needs an offset below the range: `set_time_now` answers the device's error (not a loss), and the pending arm and
        // the count are as they were. One-line wrong change: `arm.ticks - base(edge)` (a panic with the checks on).
        let device = manual(FakeConfig::default());
        let _guard = device.host().drive();
        device.set_time_next_pps(i64::MIN + 1).unwrap();
        sleep_to(&device, Duration::from_millis(1_500));
        let error = device.set_time_now(0).expect_err("the fold is out of range");
        assert!(!error.lost && error.message == "fake: the PPS latch is out of range", "{error:?}");
        assert_eq!(device.time_now().unwrap(), i64::MIN + 1 + ticks(1) / 2, "the arm still pending, its count running from the edge");
    }

    #[test]
    fn fake_set_time_cancels_a_pending_arm() {
        // UR-33: a test's `set_time` cancels a pending arm (`set_time_now` does: `fake_set_time_now_sets_the_count_cancels_an_arm_and_latches_the_edge_it_passes`).
        let moved = manual(FakeConfig::default());
        let _guard = moved.host().drive();
        sleep_to(&moved, Duration::from_millis(400));
        moved.set_time_next_pps(ticks(6)).unwrap();
        sleep_to(&moved, Duration::from_millis(700));
        moved.set_time(ticks(3));
        sleep_to(&moved, Duration::from_millis(1_500));
        assert_eq!(moved.time_now().unwrap(), ticks(3) + ticks(1) * 8 / 10, "3 s at 0.7 s plus the 0.8 s since: the arm did not survive set_time");
    }

    /// A manual clock the calling thread drives, stopped at a whole second `S` the thread recorded: the clock runs from its creation, so its origin is no recorded instant, and a fake
    /// built after this has `zero == S` exactly. The returned guard keeps the clock stopped between the test's own waits.
    fn at_whole_second() -> (HostClock, crate::host::Driver, Duration) {
        let clock = HostClock::manual();
        let guard = clock.drive();
        let now = clock.now();
        let start = Duration::from_secs(now.as_secs() + 1);
        clock.sleep(start - now);
        assert_eq!(clock.now(), start, "the driven clock stands at the whole second");
        (clock, guard, start)
    }

    /// A fake on `clock` (UR-33's `on_clock`).
    fn on(clock: &HostClock, config: FakeConfig) -> Arc<FakeDevice> {
        Arc::new(FakeDevice::on_clock(config, clock.clone()))
    }

    #[test]
    fn fake_on_clock_shares_one_clock_and_a_bundle_accepts_it() {
        // UR-33, UR-2: two fakes built on one manual clock read it together, and a `Bundle` of them is built (it refuses leaves on different clocks). One-line wrong change:
        // `on_clock` builds a clock of its own (the Bundle refuses it, and the counts differ), or takes `zero` from another clock.
        let (clock, _hold, start) = at_whole_second();
        let (a, b) = (on(&clock, FakeConfig::default()), on(&clock, FakeConfig::default()));
        assert!(a.host().same_clock(&b.host()) && a.host().same_clock(&clock));
        assert_eq!(a.config.clock, ClockMode::Manual, "a fake built on a manual clock says so, whatever its config said");
        crate::Bundle::new(vec![a.clone(), b.clone()]).expect("two fakes on one clock make a Bundle");
        let own = (manual(FakeConfig::default()), manual(FakeConfig::default()));
        assert!(crate::Bundle::new(vec![own.0, own.1]).is_err(), "fakes that build their own manual clocks are refused, as before");
        sleep_to(&a, start + Duration::from_millis(2_500));
        assert_eq!(a.time_now().unwrap(), ticks(5) / 2);
        assert_eq!(b.time_now().unwrap(), a.time_now().unwrap(), "one clock, one zero: the two counts are the same");
        assert_eq!((a.time_last_pps().unwrap(), b.time_last_pps().unwrap()), (ticks(2), ticks(2)), "and the same latch, the count at host second S+2");
    }

    #[test]
    fn fake_no_pps_freezes_the_latch_and_never_applies_an_arm() {
        // UR-33: a device with no incoming PPS answers an arm with success and applies none, and its latch stays its creation latch. A distinct armed value (12.25 s) is stored by a
        // healthy device and not by this one, which the pending state shows directly. One-line wrong change: the arm stored (and applied), the latch advancing, or an error answered.
        let (clock, _hold, start) = at_whole_second();
        let (healthy, silent) = (on(&clock, FakeConfig::default()), on(&clock, FakeConfig { faults: vec![FakeFault::NoPps], ..FakeConfig::default() }));
        let armed = ticks(12) + ticks(1) / 4;
        sleep_to(&healthy, start + Duration::from_millis(1_500));
        healthy.set_time_next_pps(armed).unwrap();
        silent.set_time_next_pps(armed).expect("a device with no PPS answers the arm with success");
        assert!(healthy.lock().pps_arm.is_some(), "the healthy device holds the pending arm");
        assert!(silent.lock().pps_arm.is_none(), "the silent device stored none");
        sleep_to(&healthy, start + Duration::from_millis(3_500));
        assert_eq!(healthy.time_now().unwrap(), armed + ticks(3) / 2, "applied at S+2, 1.5 s before this read");
        assert_eq!(healthy.time_last_pps().unwrap(), armed + ticks(1), "the latch is the count at S+3");
        assert_eq!(silent.time_now().unwrap(), ticks(7) / 2, "the silent device's count runs on from its creation");
        assert_eq!(silent.time_last_pps().unwrap(), 0, "no edge ever reached it");
    }

    #[test]
    fn fake_arm_late_applies_the_first_n_arms_one_second_late() {
        // UR-33: `ArmLate(n)` counts calls, not instants: the first `n` arms apply one whole PPS edge after the edge they would. One-line wrong change: every arm late (the count ignored),
        // late by none or by two edges, or the ordinal counted per edge.
        let (clock, _hold, start) = at_whole_second();
        let late = on(&clock, FakeConfig { faults: vec![FakeFault::ArmLate(1)], ..FakeConfig::default() });
        let plain = on(&clock, FakeConfig { faults: vec![FakeFault::ArmLate(0)], ..FakeConfig::default() });
        sleep_to(&late, start + Duration::from_millis(400));
        late.set_time_next_pps(ticks(12)).unwrap();
        plain.set_time_next_pps(ticks(12)).unwrap();
        sleep_to(&late, start + Duration::from_millis(1_500));
        assert_eq!(late.time_now().unwrap(), ticks(3) / 2, "call 1 is late: still pending at S+1.5");
        assert_eq!(plain.time_now().unwrap(), ticks(12) + ticks(1) / 2, "`ArmLate(0)` is no fault: applied at S+1");
        sleep_to(&late, start + Duration::from_secs(2));
        assert_eq!(late.time_now().unwrap(), ticks(12), "applied at S+2, one edge late");
        sleep_to(&late, start + Duration::from_millis(2_600));
        late.set_time_next_pps(ticks(20)).unwrap();
        sleep_to(&late, start + Duration::from_secs(3));
        assert_eq!(late.time_now().unwrap(), ticks(20), "call 2 is on time: applied at S+3");
    }

    #[test]
    fn fake_pps_offset_moves_the_latch_and_the_arm_edge() {
        // UR-33: a device whose PPS is 5 ms behind the host's whole seconds latches and applies an arm 5 ms after them, one 5 ms ahead 5 ms before them: the arm made at S+1.000 lands
        // at S+1.005 (behind) and S+1.995 (ahead), against S+2.000 without an offset. One-line wrong change: the offset used by the latch and not by the arm (or the reverse), or its sign
        // swapped.
        let (clock, _hold, start) = at_whole_second();
        let ms = |n: u64| start + Duration::from_millis(n);
        let (behind, ahead, plain) = (
            on(&clock, FakeConfig { faults: vec![FakeFault::PpsOffset(5_000_000)], ..FakeConfig::default() }),
            on(&clock, FakeConfig { faults: vec![FakeFault::PpsOffset(-5_000_000)], ..FakeConfig::default() }),
            on(&clock, FakeConfig::default()),
        );
        sleep_to(&plain, ms(4));
        assert_eq!(behind.time_last_pps().unwrap(), 0, "the behind device's first edge is at S+0.005");
        sleep_to(&plain, ms(6));
        assert_eq!(behind.time_last_pps().unwrap(), ticks(1) / 200, "latched at S+0.005: 5 ms of ticks");
        sleep_to(&plain, ms(1_000));
        for device in [&behind, &ahead, &plain] {
            device.set_time_next_pps(ticks(30)).unwrap();
        }
        sleep_to(&plain, ms(1_004));
        assert!(behind.lock().pps_arm.is_some(), "behind: the arm is pending at S+1.004");
        assert_eq!(behind.time_now().unwrap(), ticks(1) * 1_004 / 1_000, "behind: the old count runs on");
        assert_eq!(behind.time_last_pps().unwrap(), ticks(1) / 200, "behind: S+1.005 has not come, the latch is still S+0.005's");
        sleep_to(&plain, ms(1_006));
        assert_eq!(behind.time_now().unwrap(), ticks(30) + ticks(1) / 1000, "behind: applied at S+1.005");
        assert_eq!(behind.time_last_pps().unwrap(), ticks(30), "behind: the latch is the armed value at its own edge");
        assert_eq!(plain.time_now().unwrap(), ticks(1) + ticks(1) / 1000 * 6, "no offset: nothing applied yet at S+1.006");
        // Ahead: the edge at S+1.995. A second arm at S+1.5 is still before it and replaces the first (an offset-blind fold would apply the first at once); one at S+1.997 comes
        // after it, so the arm applied is folded into the count before the new one is stored.
        sleep_to(&plain, ms(1_500));
        ahead.set_time_next_pps(ticks(40)).unwrap();
        let ahead_at = |at: u64| {
            sleep_to(&plain, ms(at));
            (ahead.time_now().unwrap(), ahead.time_last_pps().unwrap())
        };
        assert_eq!(ahead_at(1_700).0, ticks(1) * 17 / 10, "ahead: both arms pending at S+1.7, the old count runs on");
        assert_eq!(ahead_at(1_990).0, ticks(1) * 199 / 100, "ahead: pending at S+1.990");
        assert_eq!(ahead_at(1_996), (ticks(40) + ticks(1) / 1000, ticks(40)), "ahead: the second arm applied at S+1.995, 1 ms before this read");
        sleep_to(&plain, ms(1_997));
        ahead.set_time_next_pps(ticks(50)).unwrap();
        assert_eq!(ahead_at(1_998).0, ticks(40) + ticks(1) * 3 / 1000, "ahead: the applied arm was folded into the count by the arm after its edge");
        sleep_to(&plain, ms(2_000));
        assert_eq!(plain.time_now().unwrap(), ticks(30), "no offset: applied at S+2");
        // Edge numbers: edge `k` is at `offset + (k - 1)` seconds, and a time before the first edge is edge 0, whatever the offset.
        for offset in [0, 5_000_000, 995_000_000] {
            assert_eq!(pps_index(offset, Duration::from_nanos(offset as u64).saturating_sub(Duration::from_nanos(1))), if offset == 0 { 1 } else { 0 }, "{offset}: just before the first edge");
            for k in 1..4u64 {
                assert_eq!(pps_index(offset, pps_instant(offset, k)), k, "{offset}: an edge's own instant is that edge");
                assert_eq!(pps_index(offset, pps_instant(offset, k) + Duration::from_millis(500)), k, "{offset}: half a second after it is still that edge");
            }
        }
        // The clock's origin: before its first edge a device is in a state of its own, so an arm made then applies at that edge, not a second later, and the edge's latch is the armed
        // value. 900 ms and -5 ms (an edge at 995 ms) are far enough from the creation not to depend on how long the test thread took to start.
        for (offset, first) in [(900_000_000i64, 900u64), (-5_000_000, 995)] {
            let clock = HostClock::manual();
            let _hold = clock.drive();
            let fresh = on(&clock, FakeConfig { faults: vec![FakeFault::PpsOffset(offset)], ..FakeConfig::default() });
            assert_eq!(fresh.time_last_pps().unwrap(), 0, "offset {offset}: the creation latch");
            fresh.set_time_next_pps(ticks(30)).unwrap();
            sleep_to(&fresh, Duration::from_millis(first - 1));
            assert_eq!((fresh.time_last_pps().unwrap(), fresh.time_now().unwrap() < ticks(30)), (0, true), "offset {offset}: nothing applied before the first edge at {first} ms");
            sleep_to(&fresh, Duration::from_millis(first + 1));
            assert_eq!((fresh.time_last_pps().unwrap(), fresh.time_now().unwrap() >= ticks(30)), (ticks(30), true), "offset {offset}: applied at the first edge, its latch the armed value");
        }
    }

    #[test]
    fn fake_set_time_now_sets_the_count_cancels_an_arm_and_latches_the_edge_it_passes() {
        // UR-33, UR-2: `set_time_now(F)` sets the count to `F` at once, cancels a pending arm, and latches the edge it passes before the count changes (the latch is unchanged until
        // the next edge, then `F` plus what ran since the call). One-line wrong change: the count not set (or set from 0), the arm kept (it would apply at S+2), or the latch re-derived
        // from the new count.
        let (clock, _hold, start) = at_whole_second();
        let device = on(&clock, FakeConfig::default());
        let far = ticks(1_000);
        sleep_to(&device, start + Duration::from_millis(500));
        device.set_time_next_pps(ticks(12)).unwrap();
        sleep_to(&device, start + Duration::from_millis(1_200));
        device.set_time_next_pps(ticks(20)).unwrap();
        assert!(device.lock().pps_arm.is_some(), "the second arm is pending for S+2");
        sleep_to(&device, start + Duration::from_millis(1_400));
        device.set_time_now(far).unwrap();
        assert!(device.lock().pps_arm.is_none(), "the pending arm is cancelled");
        assert_eq!(device.time_now().unwrap(), far, "the count is `ticks` at the call");
        assert_eq!(device.time_last_pps().unwrap(), ticks(12), "the latch is the first arm's value at the edge S+1, taken before the change");
        sleep_to(&device, start + Duration::from_millis(1_600));
        assert_eq!(device.time_now().unwrap(), far + ticks(1) / 5, "the count runs on from `ticks`");
        sleep_to(&device, start + Duration::from_millis(2_100));
        assert_eq!(device.time_last_pps().unwrap(), far + ticks(3) / 5, "the edge S+2 latches `ticks` plus the 0.6 s since the call, not the cancelled arm's 20 s");
        assert_eq!(device.time_now().unwrap(), far + ticks(7) / 10);
    }

    #[test]
    fn fake_a_far_set_time_makes_count_keyed_faults_due() {
        // UR-33: a fault keyed to an instant counts device time since the time was set, so a time set to 1000 s makes `Lost(1 s)` due at once, and a time set to 0 does not. The
        // procedure of UR-7a presets the time to 1000 s, so a test that builds an Authority with an external time source must not carry such a fault (the audit of plan 8b-3 §9.3).
        let (clock, _hold, _start) = at_whole_second();
        let far = on(&clock, FakeConfig { faults: vec![FakeFault::Lost(Duration::from_secs(1))], ..FakeConfig::default() });
        far.set_time_now(ticks(1_000)).unwrap();
        assert!(far.time_now().unwrap_err().lost, "due after a set time of 1000 s");
        let zero = on(&clock, FakeConfig { faults: vec![FakeFault::Lost(Duration::from_secs(1))], ..FakeConfig::default() });
        zero.set_time_now(0).unwrap();
        assert_eq!(zero.time_now().unwrap(), 0, "not due after a set time of 0");
    }

    #[test]
    fn fake_lost_on_call_names_the_pps_path_methods() {
        // UR-33, UR-29: `LostOnCall` counts the calls of `time_now`, `time_last_pps` and `set_time_next_pps` and trips on the named ordinal; the call before it succeeds. One-line wrong
        // change: the ordinal off by one, or a method not wired to the counter.
        let lost = |call: &'static str, nth: usize| manual(FakeConfig { faults: vec![FakeFault::LostOnCall(call, nth)], ..FakeConfig::default() });
        let run = |call: &str, device: &FakeDevice| match call {
            "time_now" => device.time_now().map(|_| ()),
            "time_last_pps" => device.time_last_pps().map(|_| ()),
            _ => device.set_time_next_pps(ticks(1)),
        };
        for (call, nth) in [("time_now", 1), ("time_last_pps", 0), ("set_time_next_pps", 0)] {
            let device = lost(call, nth);
            for earlier in 0..nth {
                run(call, &device).unwrap_or_else(|e| panic!("{call} call {earlier} is before the named one: {e:?}"));
            }
            assert!(!device.marked_lost(), "{call}: nothing marked before the named call");
            let error = run(call, &device).expect_err(call);
            assert!(error.lost && error.message.contains(call), "{call}: {error:?}");
            assert!(device.marked_lost(), "{call}: the device is marked");
        }
    }

    #[test]
    fn fake_test_knobs_act_once_and_are_consumed() {
        // The in-crate knobs of the PPS procedure's rig: each once-knob acts on exactly one call, `slow_every_read` on every call, and a spent `poll_budget` panics on the call after it.
        let (clock, _hold, start) = at_whole_second();
        let device = on(&clock, FakeConfig::default());
        device.slow_next_arm(Duration::from_millis(300));
        device.set_time_next_pps(ticks(1)).unwrap();
        assert_eq!(clock.now(), start + Duration::from_millis(300), "the next arm slept");
        device.set_time_next_pps(ticks(1)).unwrap();
        assert_eq!(clock.now(), start + Duration::from_millis(300), "and only that one");
        device.slow_latch_read_from(start + Duration::from_secs(1), Duration::from_millis(200));
        device.time_last_pps().unwrap();
        assert_eq!(clock.now(), start + Duration::from_millis(300), "a read before the instant is not slowed");
        sleep_to(&device, start + Duration::from_secs(1));
        device.time_last_pps().unwrap();
        assert_eq!(clock.now(), start + Duration::from_millis(1_200), "the first read at the instant slept");
        device.time_last_pps().unwrap();
        assert_eq!(clock.now(), start + Duration::from_millis(1_200), "and only that one");
        device.slow_every_read(Duration::from_millis(50));
        device.time_now().unwrap();
        device.time_now().unwrap();
        assert_eq!(clock.now(), start + Duration::from_millis(1_300), "every `time_now` sleeps");
        device.fail_next_time_now(DeviceError { lost: false, message: "refused".to_owned(), device: None, reached: true });
        assert!(!device.fail_next_time_now_taken());
        let error = device.time_now().unwrap_err();
        assert!(!error.lost && error.message == "refused", "{error:?}");
        assert!(device.fail_next_time_now_taken(), "consumed");
        device.time_now().unwrap();
        device.poll_budget(2);
        device.time_last_pps().unwrap();
        device.time_last_pps().unwrap();
        let spun = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| device.time_last_pps()));
        let message = spun.expect_err("the third read is over the budget").downcast::<String>().expect("an assert message");
        assert!(message.contains("the procedure spun"), "{message}");
    }

    #[test]
    fn fake_pps_calls_answer_a_lost_device_as_lost_and_an_unreachable_one_as_time_now_does() {
        // UR-33: both calls answer a lost device with `lost: true`, and an unreachable one as
        // time_now does — a 100 ms control wait and an error that is not a loss.
        let lost = manual(FakeConfig { faults: vec![FakeFault::Lost(Duration::ZERO)], ..FakeConfig::default() });
        let _guard = lost.host().drive();
        for error in [lost.time_last_pps().unwrap_err(), lost.set_time_next_pps(ticks(1)).unwrap_err()] {
            assert!(error.lost, "a lost device, not a failed call: {error:?}");
        }
        let unreachable = manual(FakeConfig { faults: vec![FakeFault::Unreachable(Duration::ZERO)], ..FakeConfig::default() });
        let _guard = unreachable.host().drive();
        let expected = unreachable.time_now().unwrap_err();
        for error in [unreachable.time_last_pps().unwrap_err(), unreachable.set_time_next_pps(ticks(1)).unwrap_err()] {
            assert!(!error.lost, "an unreachable device is not a loss: {error:?}");
            assert_eq!(error.message, expected.message, "the error time_now gives an unreachable device");
        }
    }
    #[test]
    fn ur_03_n74_the_host_format_pairs_its_string_and_element_size() {
        // UR-3 (#74): the host format string and the element size are one pair; the `const _` assertion above is the compile-time half, this is its table.
        assert_eq!(HOST_CPU_FORMAT, "sc16");
        assert_eq!(OTW_FORMAT, "sc16");
        assert_eq!(std::mem::size_of::<Iq>(), ezsdr_hostmem::SC16_BYTES);
        assert_eq!(std::mem::size_of::<Iq>(), 4);
        assert_eq!((cpu_format_bytes("sc16"), cpu_format_bytes("fc32")), (4, 8));
    }
}
