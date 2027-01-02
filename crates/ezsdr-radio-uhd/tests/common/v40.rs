//! The raw and Replay bodies of the bench before v4.0 (plan/maintenance/45-bench-2027-01.md §3): the LO lock time, a Replay play whose reply is lost, and what two devices stream at once. `tests/hardware.rs`
//! calls each on real devices, `tests/fake.rs` on fakes.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration as Wall, Instant};

use ezsdr_kernel::module_api::Fidelity;
use ezsdr_kernel::spec::Value;
use ezsdr_kernel::time::TimePoint;
use ezsdr_radio_uhd::replay::{PlayOutcome, ReplayInfo, ReplayPlay, ReplayPoll, ReplayRecv, ReplayRole};
use ezsdr_radio_uhd::{Applied, Bundle, Device, DeviceError, Dir, HostClock, Iq, RxRecv, Settings, TxCode, TxReport};
use serde_json::{Value as Json, json};

use super::raw::{iq, timed, tone_wave};
use super::replay_run::{Check, Open, Replay};
use super::two::forward;
use super::{admitted, events_of, ms, resource, verb};

// ---------------------------------------------------------------- the LO lock time

/// One channel's tunes: what each took.
#[derive(Default, Debug)]
pub struct LockTimes {
    /// `apply` of the frequency alone.
    pub apply: Vec<Wall>,
    /// From the return of `apply` to the end of the first read that said locked, and the frequency.
    pub lock: Vec<(Wall, f64)>,
    /// Each `lo_locked` read.
    pub read: Vec<Wall>,
    /// Tunes whose first read already said locked: the sensor was not seen unlocked, so when it locked is not known.
    pub at_once: usize,
    /// Tunes whose sensor said unlocked again a millisecond after it had said locked.
    pub relost: usize,
}

/// How long an LO may take before the body gives up on it: ten times the Module's own wait.
const LOCK_LIMIT: Wall = Wall::from_secs(1);

/// Tunes channel `chan` through `freqs` `rounds` times and reads `lo_locked` without a pause until it is true. `Ok(None)`: the board has no such sensor. A frequency the board does not reach is left out.
pub fn lo_lock_times(device: &dyn Device, dir: Dir, chan: usize, freqs: &[f64], rounds: usize) -> Result<Option<LockTimes>, String> {
    // First, since an empty slot has a channel with no sensor and no frequency. It also leaves the listing of the sensors out of the times.
    if device.lo_locked(dir, chan).map_err(|e| e.to_string())?.is_none() {
        return Ok(None);
    }
    if dir == Dir::Tx {
        device.apply(dir, chan, &Settings { gain: Some(0.0), ..Settings::default() }).map_err(|e| e.to_string())?;
    }
    let mut out = LockTimes::default();
    let tune = |hz: f64| timed(|| device.apply(dir, chan, &Settings { freq: Some(hz), ..Settings::default() }));
    let mut reached = Vec::new();
    for &hz in freqs {
        if (tune(hz).0.map_err(|e| e.to_string())?.freq - hz).abs() < 1e6 {
            reached.push(hz);
        }
    }
    for hz in (0..rounds).flat_map(|_| reached.iter().copied()) {
        let (applied, took) = tune(hz);
        applied.map_err(|e| format!("{hz} Hz: {e}"))?;
        out.apply.push(took);
        let begun = Instant::now();
        for reads in 1.. {
            let (locked, took) = timed(|| device.lo_locked(dir, chan));
            let Some(locked) = locked.map_err(|e| format!("{hz} Hz: {e}"))? else { return Ok(None) };
            out.read.push(took);
            if locked {
                out.lock.push((begun.elapsed(), hz));
                out.at_once += usize::from(reads == 1);
                std::thread::sleep(Wall::from_millis(1));
                out.relost += usize::from(device.lo_locked(dir, chan).map_err(|e| format!("{hz} Hz: {e}"))? == Some(false));
                break;
            }
            if begun.elapsed() > LOCK_LIMIT {
                return Err(format!("{hz} Hz: not locked {LOCK_LIMIT:?} after the tune ({reads} reads)"));
            }
        }
    }
    if out.lock.is_empty() { Err("the board reaches none of the frequencies".to_owned()) } else { Ok(Some(out)) }
}

/// Mean power of 20 ms of receive channel 0 at 1 GHz, 1 MS/s, in dB of full scale.
pub fn receive_power_db(device: &dyn Device) -> f64 {
    super::raw::raw_rx_on(device, &[0], 1e6, 1e9);
    super::raw::rx_start_ahead(device);
    let read = super::raw::read(device, Wall::from_secs(2), Some(200), |read| read.samples.len() >= 25_000);
    device.rx_stop(0).unwrap();
    device.rx_close(0);
    let tail = &read.samples[5_000..]; // the DC removal settles in about 5 ms
    10.0 * (tail.iter().map(|(_, [re, im])| f64::from(re * re + im * im)).sum::<f64>() / tail.len() as f64 + 1e-12).log10()
}

/// Median and maximum, in microseconds.
pub fn median_max_us(times: &[Wall]) -> (u128, u128) {
    let mut us: Vec<u128> = times.iter().map(Wall::as_micros).collect();
    us.sort_unstable();
    (us[us.len() / 2], us[us.len() - 1])
}

// ---------------------------------------------------------------- a play whose reply is lost

/// A device that, once told to, hands the next head (a timed play with no end) over and answers that the call failed; with `stops` it then answers every STOP the same way without handing it over.
pub struct LostReply {
    inner: Arc<dyn Device>,
    next_play: AtomicBool,
    stops: AtomicBool,
}

impl LostReply {
    pub fn new(inner: Arc<dyn Device>) -> Arc<LostReply> {
        Arc::new(LostReply { inner, next_play: AtomicBool::new(false), stops: AtomicBool::new(false) })
    }
}

impl Device for LostReply {
    forward! {
        describe() -> Json;
        fidelity() -> Fidelity;
        master_clock_rate() -> u64;
        channels(dir: Dir) -> Result<usize, DeviceError>;
        front_end(dir: Dir, chan: usize) -> Result<String, DeviceError>;
        serial() -> Result<String, DeviceError>;
        set_subdev_spec(dir: Dir, markup: &str) -> Result<(), DeviceError>;
        rates(dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError>;
        set_sources(clock: &str, time: &str) -> Result<(), DeviceError>;
        set_time_now(ticks: i64) -> Result<(), DeviceError>;
        time_now() -> Result<i64, DeviceError>;
        time_last_pps() -> Result<i64, DeviceError>;
        set_time_next_pps(ticks: i64) -> Result<(), DeviceError>;
        ref_locked() -> Result<Option<bool>, DeviceError>;
        lo_locked(dir: Dir, chan: usize) -> Result<Option<bool>, DeviceError>;
        apply(dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError>;
        rx_open(stream: usize, channels: &[usize]) -> Result<(), DeviceError>;
        rx_start(stream: usize, at: i64) -> Result<(), DeviceError>;
        rx_recv(stream: usize, n: usize, timeout: Wall, one_packet: bool) -> RxRecv;
        rx_packet_samples(stream: usize) -> usize;
        rx_stop(stream: usize) -> Result<(), DeviceError>;
        tx_open(stream: usize, channels: &[usize]) -> Result<(), DeviceError>;
        tx_send(stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: Wall) -> Result<usize, DeviceError>;
        tx_async(stream: usize, timeout: Wall) -> Result<Option<TxReport>, DeviceError>;
        rx_close(stream: usize) -> ();
        tx_close(stream: usize) -> ();
        close_streams() -> ();
        replay_open(roles: &[ReplayRole]) -> Result<ReplayInfo, DeviceError>;
        replay_rx_start(port: usize, radio_samples: u64, at: i64) -> Result<(), DeviceError>;
        replay_rx_stop(port: Option<usize>) -> Result<(), DeviceError>;
        replay_record(port: usize, offset_bytes: u64, bytes: u64) -> Result<(), DeviceError>;
        replay_send(port: usize, samples: &[Iq], timeout: Wall) -> Result<usize, DeviceError>;
        replay_fullness(port: usize) -> Result<u64, DeviceError>;
        replay_record_restart(port: usize) -> Result<(), DeviceError>;
        replay_recv(port: usize, buf: &mut [Iq], timeout: Wall) -> Result<ReplayRecv, DeviceError>;
        replay_poll() -> Result<ReplayPoll, DeviceError>;
        host() -> HostClock;
        mark_lost() -> ();
        raise_thread_priority() -> Result<(), DeviceError>;
    }

    fn replay_play(&self, play: &ReplayPlay) -> Result<PlayOutcome, DeviceError> {
        let outcome = self.inner.replay_play(play)?;
        let head = outcome == PlayOutcome::Queued && play.at.is_some() && !play.eob;
        if head && self.next_play.swap(false, Ordering::SeqCst) { Err(DeviceError::failed("bench: the play's reply was lost")) } else { Ok(outcome) }
    }

    fn replay_stop(&self, port: usize) -> Result<(), DeviceError> {
        if self.stops.load(Ordering::SeqCst) { Err(DeviceError::failed("bench: the STOP was not handed over")) } else { self.inner.replay_stop(port) }
    }
}

/// `hw_8c_replay_lost_reply` (TX): a 1 MS/s repeat whose first play reached the device and whose reply was lost is told `uncertain`. Without `lose_stop` the port confirms its STOP within the Module's own bound,
/// so the next repeat is `started`. With it no STOP reaches the device: the next repeat is refused, the radio unusable, and the caller opens the device again.
pub fn lost_reply(open: Open, lose_stop: bool) -> Check {
    let lost = std::cell::OnceCell::new();
    let wrapped = || lost.get_or_init(|| LostReply::new(open())).clone() as Arc<dyn Device>;
    let mut replay = Replay::open(&wrapped, 1e6, 1).ok_or("the layout has no transmit channel")?;
    let lost = lost.get().expect("the Run opened the device");
    let bytes = replay.wave_bytes(1_000);
    let settled = replay.window() + ms(100);
    let book = |replay: &mut Replay| {
        let k = replay.grid().0(replay.now() + ms(60)).unwrap();
        let at = TimePoint::new(replay.run.sample_clocks().iter().rev().find(|r| r.stream().is_some_and(|s| s.to_string().ends_with("usrp/tx/s0")) && r.ended_at.is_none()).unwrap().domain, k);
        let entry = replay.run.submit(verb("start_repeat", resource("radio/tx/s0"), Some(at), &[("radio.report_start", Value::from(true))]), Some(&bytes)).unwrap();
        assert!(admitted(&entry), "{entry:?}");
        replay.wait(ms(60) + settled);
    };
    lost.next_play.store(true, Ordering::SeqCst);
    lost.stops.store(lose_stop, Ordering::SeqCst);
    book(&mut replay);
    book(&mut replay);
    if !lose_stop {
        replay.stop();
        replay.wait(settled);
    }
    let manifest = replay.run.finish();
    let outcomes: Vec<String> = events_of(&manifest, "radio.START_RESULT").iter().map(|e| e.payload["outcome"].as_str().unwrap_or("?").to_owned()).collect();
    let refused: Vec<String> = events_of(&manifest, "radio.COMMAND_REJECTED").iter().map(|e| e.payload["reason"].to_string()).collect();
    println!("LOSTREPLY lose_stop={lose_stop} outcomes={outcomes:?} refused={refused:?}");
    let unusable = refused.iter().any(|reason| reason.contains("did not confirm its stop"));
    let told = outcomes.iter().map(String::as_str).collect::<Vec<_>>();
    match (lose_stop, unusable) {
        (false, false) if told == ["uncertain", "started"] => Ok(()),
        (true, true) if told.first() == Some(&"uncertain") && !told.contains(&"started") => Ok(()),
        _ => Err(format!("lose_stop={lose_stop}: outcomes {outcomes:?}, refusals {refused:?}")),
    }
}

// ---------------------------------------------------------------- two devices at once

/// What one device's stream did in a cell.
#[derive(Default, Debug)]
pub struct Flow {
    pub samples: u64,
    /// Overflows of a receive, underflows of a transmit.
    pub starved: usize,
    /// Every other outcome that is not samples or the closing ACK.
    pub other: Vec<String>,
    /// First to last call, by the host's clock.
    pub took: Wall,
    /// The burst's end was acknowledged (a transmit).
    pub acked: bool,
}

/// Samples a call: 65 536, as the Module asks for at 100 MS/s and more.
const CHUNK: usize = 65_536;

/// Every device of `bundle` streams its first channel in `dir` at `rate` and `freq` for `secs` at once, each from its own thread. Gain 0 dB, a tone of amplitude 0.4 on a transmit.
pub fn throughput(bundle: &Bundle, dir: Dir, rate: f64, freq: f64, secs: f64) -> Result<Vec<Flow>, String> {
    let antenna = if dir == Dir::Rx { "RX2" } else { "TX/RX" };
    let settings = Settings { rate: Some(rate), freq: Some(freq), gain: Some(0.0), antenna: Some(antenna.to_owned()) };
    for i in 0..bundle.len() {
        let chan = (0..bundle.channels(dir).map_err(|e| e.to_string())?).find(|&chan| bundle.channel_device(dir, chan) == Some(i)).ok_or_else(|| format!("device {i} has no {dir:?} channel"))?;
        let applied = bundle.apply(dir, chan, &settings).map_err(|e| format!("device {i}: {e}"))?;
        if (applied.freq - freq).abs() > 1e3 || applied.gain != 0.0 || applied.rate != rate {
            return Err(format!("device {i} applied {applied:?} for {freq} Hz at {rate} S/s"));
        }
        match dir {
            Dir::Rx => bundle.rx_open(i, &[chan]),
            Dir::Tx => bundle.tx_open(i, &[chan]),
        }
        .map_err(|e| format!("device {i}: {e}"))?;
    }
    let wanted = (rate * secs) as u64;
    let limit = Wall::from_secs_f64(2.0 * secs + 2.0);
    let flows = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..bundle.len())
            .map(|i| {
                scope.spawn(move || {
                    let _ = bundle.raise_thread_priority();
                    if dir == Dir::Rx { receive(bundle, i, rate, wanted, limit) } else { transmit(bundle, i, rate, wanted, limit) }
                })
            })
            .collect();
        threads.into_iter().map(|thread| thread.join().expect("a stream's thread")).collect::<Result<Vec<_>, _>>()
    });
    (0..bundle.len()).for_each(|i| if dir == Dir::Rx { bundle.rx_close(i) } else { bundle.tx_close(i) });
    flows
}

fn start_tick(bundle: &Bundle, i: usize) -> Result<i64, String> {
    Ok(bundle.time_now_of(i).map_err(|e| format!("device {i}: {e}"))? + ms(200))
}

fn receive(bundle: &Bundle, i: usize, rate: f64, wanted: u64, limit: Wall) -> Result<Flow, String> {
    let mut flow = Flow::default();
    let (per, mut next) = (bundle.master_clock_rate() as i64 / rate as i64, None);
    bundle.rx_start(i, start_tick(bundle, i)?).map_err(|e| format!("device {i}: {e}"))?;
    let begun = Instant::now();
    while flow.samples < wanted && begun.elapsed() < limit {
        match bundle.rx_recv(i, CHUNK, Wall::from_millis(500), false) {
            RxRecv::Samples { first_tick, samples } => {
                if next.is_some_and(|next| next != first_tick) {
                    flow.other.push(format!("a jump of {} ticks", first_tick - next.unwrap()));
                }
                next = Some(first_tick + samples[0].len() as i64 * per);
                flow.samples += samples[0].len() as u64;
            }
            RxRecv::Overflow { out_of_sequence: false } => flow.starved += 1,
            RxRecv::Failed(error) => return Err(format!("device {i}: {error}")),
            other => flow.other.push(format!("{other:?}")),
        }
    }
    flow.took = begun.elapsed();
    bundle.rx_stop(i).map_err(|e| format!("device {i}: {e}"))?;
    Ok(flow)
}

fn transmit(bundle: &Bundle, i: usize, rate: f64, wanted: u64, limit: Wall) -> Result<Flow, String> {
    let wave = iq(&tone_wave(rate, CHUNK, rate * 64.0 / CHUNK as f64)); // whole periods, so chunks join
    let mut flow = Flow::default();
    let hear = |flow: &mut Flow, timeout: Wall| -> Result<bool, String> {
        let Some(report) = bundle.tx_async(i, timeout).map_err(|e| format!("device {i}: {e}"))? else { return Ok(false) };
        match report.code {
            TxCode::Underflow | TxCode::UnderflowInPacket => flow.starved += 1,
            TxCode::BurstAck => flow.acked = true,
            other => flow.other.push(format!("{other:?}")),
        }
        Ok(true)
    };
    let mut at = Some(start_tick(bundle, i)?);
    let begun = Instant::now();
    let mut sent = 0; // of the current chunk
    while flow.samples < wanted && begun.elapsed() < limit {
        let n = bundle.tx_send(i, &[&wave[sent..]], at, flow.samples == 0, false, Wall::from_millis(500)).map_err(|e| format!("device {i}: {e}"))?;
        flow.samples += n as u64;
        sent = (sent + n) % CHUNK;
        at = if flow.samples == 0 { at } else { None };
        while hear(&mut flow, Wall::ZERO)? {}
    }
    flow.took = begun.elapsed();
    bundle.tx_send(i, &[&[Iq::default(); 2]], None, false, true, Wall::from_millis(500)).map_err(|e| format!("device {i}: {e}"))?;
    while !flow.acked && hear(&mut flow, Wall::from_secs(1))? {}
    Ok(flow)
}

/// A cell passes when every device moved all its samples with nothing lost and, on a transmit, its end was acknowledged.
pub fn verdict_throughput(flows: &[Flow], dir: Dir, wanted: u64) -> Check {
    match flows.iter().position(|f| f.samples < wanted || f.starved > 0 || !f.other.is_empty() || (dir == Dir::Tx && !f.acked)) {
        Some(i) => Err(format!("device {i} of {wanted} samples: {:?}", flows[i])),
        None => Ok(()),
    }
}

/// One line a cell.
pub fn throughput_line(dir: Dir, rate: f64, secs: f64, flows: &[Flow]) -> String {
    let rows: Vec<Json> = flows.iter().map(|f| json!({ "samples": f.samples, "starved": f.starved, "other": f.other.len(), "took_ms": f.took.as_millis() as u64, "acked": f.acked })).collect();
    format!("THROUGHPUT dir={dir:?} rate={rate} secs={secs} devices={}", Json::from(rows))
}
