//! `hw_8c_rx_replay_*`: the receive Replay through the Module (RM-40), and what the bench has to measure of it. `tests/fake.rs` rehearses the parts the Fake can judge.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration as Wall;

use ezsdr_kernel::module_api::Fidelity;
use ezsdr_kernel::session::SessionAction;
use ezsdr_kernel::spec::Scalar;
use ezsdr_kernel::time::TimePoint;
use ezsdr_radio_uhd::replay::{PlayOutcome, ReplayInfo, ReplayPlay, ReplayPoll, ReplayRecv, ReplayRole};
use ezsdr_radio_uhd::{Applied, Device, DeviceError, Dir, HostClock, Iq, RxRecv, Settings, TxReport};
use serde_json::{Value as Json, json};

use super::two::forward;
use super::*;

const MCR: i64 = 200_000_000;

/// What the Run's calls showed.
#[derive(Default)]
pub struct Seen {
    /// Each port's readout packets' samples, in the order read: sample 0 of the record first.
    pub readout: [Vec<Iq>; 2],
    /// Each readout command's end: the port and the device tick its last packet was here.
    pub chunks: Vec<(usize, i64)>,
    /// The host receive's packets of its one channel: the first sample's tick and the samples.
    pub host: Vec<(i64, Vec<Iq>)>,
}

/// A device that keeps what is read through it.
pub struct Logged {
    inner: Arc<dyn Device>,
    pub seen: Mutex<Seen>,
}

impl Logged {
    pub fn new(inner: Arc<dyn Device>) -> Arc<Logged> {
        Arc::new(Logged { inner, seen: Mutex::default() })
    }
}

impl Device for Logged {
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
        replay_play(play: &ReplayPlay) -> Result<PlayOutcome, DeviceError>;
        replay_stop(port: usize) -> Result<(), DeviceError>;
        replay_poll() -> Result<ReplayPoll, DeviceError>;
        host() -> HostClock;
        mark_lost() -> ();
        raise_thread_priority() -> Result<(), DeviceError>;
    }

    fn rx_recv(&self, stream: usize, n: usize, timeout: Wall, one_packet: bool) -> RxRecv {
        let got = self.inner.rx_recv(stream, n, timeout, one_packet);
        if let RxRecv::Samples { first_tick, samples } = &got {
            self.seen.lock().unwrap().host.push((*first_tick, samples[0].clone()));
        }
        got
    }

    fn replay_recv(&self, port: usize, buf: &mut [Iq], timeout: Wall) -> Result<ReplayRecv, DeviceError> {
        let got = self.inner.replay_recv(port, buf, timeout)?;
        if let ReplayRecv::Packet { samples, eob, .. } = got {
            let end = if eob { Some(self.inner.time_now()?) } else { None };
            let mut seen = self.seen.lock().unwrap();
            seen.readout[port].extend_from_slice(&buf[..samples]);
            seen.chunks.extend(end.map(|tick| (port, tick)));
        }
        Ok(got)
    }
}

/// A device with a token that lives as long as it does: the rehearsal's open sees whether an earlier one is gone.
pub struct Held {
    inner: Arc<dyn Device>,
    _token: Arc<()>,
}

impl Held {
    pub fn new(inner: Arc<dyn Device>, token: Arc<()>) -> Held {
        Held { inner, _token: token }
    }
}

impl Device for Held {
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
        replay_play(play: &ReplayPlay) -> Result<PlayOutcome, DeviceError>;
        replay_recv(port: usize, buf: &mut [Iq], timeout: Wall) -> Result<ReplayRecv, DeviceError>;
        replay_stop(port: usize) -> Result<(), DeviceError>;
        replay_poll() -> Result<ReplayPoll, DeviceError>;
        host() -> HostClock;
        mark_lost() -> ();
        raise_thread_priority() -> Result<(), DeviceError>;
    }
}

/// One receive Run of one bounded segment.
#[derive(Clone, Copy, Debug)]
pub struct Cell {
    pub ports: usize,
    pub decimation: i64,
    pub samples: i64,
    pub block_len: i64,
    /// A receive Replay radio; else a host radio.
    pub replay: bool,
    /// Transmit a burst 1 ms after the segment's start (the loopback: the owner confirms the attenuator first).
    pub burst: bool,
}

pub struct Ran {
    pub manifest: Manifest,
    pub device: Arc<Logged>,
    /// The link the profile declares, in Gb/s.
    gbps: u8,
}

/// The receive start and the burst's instant for a run whose earliest start is `from`: the start on the stream's lattice (counted from the root's zero) and the burst a whole number of samples after it, so
/// that it has the same index in both of `marker`'s Runs.
pub fn instants(from: i64, decimation: i64) -> (i64, i64) {
    let start = (from + decimation - 1) / decimation * decimation;
    (start, start + ms(1) / decimation * decimation)
}

/// KL-64's rule for the capture's feed: a readout delivers a chunk at once, so the feed holds twice a chunk's blocks.
pub fn feed_capacity(link_gbps: u8, block_len: i64) -> u64 {
    let selector: BTreeMap<ezsdr_kernel::spec::Ident, ezsdr_kernel::spec::Value> = serde_json::from_value(json!({
        "rx": ["0:A:ubx:0"], "tx": ["0:A:ubx:0"], "rx_replay": true, "link_gbps": [link_gbps]
    }))
    .expect("a selector");
    let layout = ezsdr_radio::channels::from_selector(&selector).expect("a receive Replay layout");
    u64::from(ezsdr_radio::channels::Description::new(&layout, block_len as u32).rx_feed_capacity().expect("a receive Replay radio"))
}

/// Runs `cell`, or says why the layout cannot.
pub fn run(open: &dyn Fn() -> Arc<dyn Device>, cell: Cell) -> Option<Ran> {
    let device = Logged::new(open());
    let dir = TempDir::new();
    // A receive-only Run declares no transmit channel, and so needs no RF envelope.
    let environment = if cell.burst { bench_envelope_at(&*device, MCR as f64 / cell.decimation as f64) } else { json!({}) };
    let mut profile = bench_profile(&*device, &dir, json!({ "rx_replay": cell.replay, "block_len": cell.block_len }), environment, true);
    let selector = &mut profile["bindings"]["radio"]["selector"];
    for (dir, keep) in [("rx", cell.ports), ("tx", usize::from(cell.burst))] {
        let elements = selector[dir].as_array().cloned().unwrap_or_default();
        if elements.len() < keep {
            println!("SKIPPED: the layout has {} {dir} channel(s), the cell needs {keep}", elements.len());
            return None;
        }
        selector[dir] = json!(elements[..keep]);
    }
    let gbps = selector["link_gbps"][0].as_u64().unwrap_or(10) as u8;
    profile["bindings"]["rec"]["feed"]["capacity"] = json!(feed_capacity(gbps, cell.block_len));
    let rate = Scalar::try_from(MCR as f64 / cell.decimation as f64).unwrap();
    let keys: Vec<String> = (0..cell.ports).map(|c| format!("radio.rx.c{c}.stream")).collect();
    let mut extra: Vec<(&str, Scalar)> = keys.iter().map(|key| (key.as_str(), Scalar::from(0))).collect();
    extra.push(("radio.rx.s0.sample_rate_hz", rate.clone()));
    if cell.burst {
        extra.push(("radio.tx.c0.stream", Scalar::from(0)));
        extra.push(("radio.tx.s0.sample_rate_hz", rate));
    }
    let initial = with_initial(BTreeMap::from([(Ident::parse("radio").unwrap(), BTreeMap::new())]), &extra);
    let mut run = session_on(&profile, &initial, assembly(&profile, device.clone(), BTreeMap::new(), |r| r));
    past_t0(&mut run, ms(1));
    if !cell.replay {
        // A host radio receives from T0: its stream is stopped before the bounded start (RM-21).
        assert!(admitted(&run.submit(SessionAction::Stop { target: Some(resource("radio/rx/s0")) }, None).unwrap()));
        wait(&mut run, ms(20));
    }
    let from = after(&run, ms(100));
    let (rx_at, tx_at) = instants(from.ticks_in(from.domain()).unwrap(), cell.decimation);
    let at = TimePoint::new(from.domain(), rx_at);
    let entry = run.submit(verb("start_rx", resource("radio/rx/s0"), Some(at), &[(ezsdr_radio::RX_SAMPLES, Value::from(cell.samples))]), None).unwrap();
    assert!(admitted(&entry), "{entry:?}");
    if cell.burst {
        let (bytes, _) = transmit_waveform(BURST);
        let at = TimePoint::new(from.domain(), tx_at);
        let entry = run.submit(verb("send", resource("radio/tx/s0"), Some(at), &[]), Some(&bytes)).unwrap();
        assert!(admitted(&entry), "{entry:?}");
    }
    // The record, and a readout four times the declared one on the slower link.
    wait(&mut run, ms(100) + cell.samples * cell.decimation + cell.samples * cell.ports as i64 * 4 * 10 + ms(500));
    Some(Ran { manifest: run.finish(), device, gbps })
}

/// The root tick of the receive segment's clock's start and end.
pub fn segment(manifest: &Manifest) -> Result<(i64, i64), String> {
    let clock = manifest.clocks.sample_clocks.iter().rev().find(|r| r.stream().is_some_and(|s| s.path().ends_with("rx/s0"))).ok_or("no receive clock")?;
    Ok((clock.origin.ticks_in(clock.root).unwrap(), clock.ended_at.ok_or("the clock did not end")?.ticks_in(clock.root).unwrap()))
}

/// The receive counters of one Replay cell. A link drop is a hole in the user's capture that MockRadio, which publishes block by block, does not have.
pub fn counts(cell: Cell, stats: &Json) -> Vec<String> {
    let wanted = [
        ("rx_samples", cell.samples),
        ("rx_record_samples", cell.samples),
        ("rx_readout_retries", 0),
        ("rx_unread_samples", 0),
        ("rx_stops_applied", 1),
        ("rx_link_discarded_samples", 0),
        ("link_drops_seen", 0),
    ];
    wanted.into_iter().filter(|(key, want)| stats[*key].as_i64() != Some(*want)).map(|(key, want)| format!("{key} = {}, not {want}", stats[key])).collect()
}

/// The receive-only checks of one Replay cell (test plan §5): the counts, the clock, no fault, and no chunk later than MockRadio publishes it. Every failure, or none.
pub fn check(cell: Cell, ran: &Ran) -> Result<(), String> {
    let manifest = &ran.manifest;
    let stats = section(manifest, "stats");
    println!("RXREPLAY {cell:?}: link_drops_seen={}", stats["link_drops_seen"]);
    let mut failed = counts(cell, stats);
    for name in ["radio.RX_OVERFLOW", "radio.LATE_COMMAND", "radio.RX_UNREAD", "ezsdr.LINK_BACKPRESSURE"] {
        let events = events_of(manifest, name);
        if !events.is_empty() {
            failed.push(format!("{name}: {events:?}"));
        }
    }
    let (origin, end) = segment(manifest)?;
    let clock = manifest.clocks.sample_clocks.last().ok_or("no clock")?;
    if (clock.root_ticks_per_tick.num(), end - origin) != (cell.decimation as u64, cell.samples * cell.decimation) {
        failed.push(format!("the clock: {} ticks a sample, {} ticks long", clock.root_ticks_per_tick.num(), end - origin));
    }
    // The readout's terms depend on the link alone; the memory plan is not read here.
    let dram = ezsdr_radio::replay::Dram { word_bytes: 8, zero: ezsdr_radio::replay::Span { start: 0, len: 0 }, share_bytes: 1 << 30, shares: Vec::new() };
    let terms = ezsdr_radio::x3xx::replay_rx_terms(ran.gbps, &dram);
    let w = ezsdr_radio::replay::rx_window_ticks(ezsdr_radio::x3xx::RX_REPLAY_PACKET_SAMPLES, ezsdr_kernel::time::Rational::new(cell.decimation as u64, 1).unwrap(), ms(3), ms(100));
    let chunk = ezsdr_radio::x3xx::rx_readout_chunk_samples(ran.gbps) as i64;
    let seen = ran.device.seen.lock().unwrap();
    let mut ticks = Vec::new();
    for port in 0..cell.ports {
        let of: Vec<i64> = seen.chunks.iter().filter(|c| c.0 == port).map(|c| c.1).collect();
        if of.len() as i64 != (cell.samples + chunk - 1) / chunk || seen.readout[port].len() as i64 != cell.samples {
            failed.push(format!("port {port}: {} chunks, {} samples read", of.len(), seen.readout[port].len()));
        }
        let steps: Vec<i64> = of.windows(2).map(|w| (w[1] - w[0]) / 200).collect();
        println!("RXREPLAY chunk_us block_len={} port={port}: first {:?} us after the cut, then {steps:?}", cell.block_len, of.first().map(|first| (first - end) / 200));
        ticks.push(of);
    }
    // A chunk is here with its last port's packets, and releases blocks then: MockRadio publishes the first of them at `cut + 2 w_r + readout_ns(bytes through that block)` (RM-40).
    for j in 0..(cell.samples + chunk - 1) / chunk {
        let Some(tick) = ticks.iter().filter_map(|of| of.get(j as usize)).max() else { continue };
        let through = ((j * chunk / cell.block_len + 1) * cell.block_len).min(cell.samples);
        let due = end + 2 * w + (ezsdr_radio::replay::readout_ns(&terms, (through * cell.ports as i64 * 4) as u64) + 4) / 5;
        if *tick > due {
            failed.push(format!("chunk {j} was here {} ticks after MockRadio publishes its first block", tick - due));
        }
    }
    if failed.is_empty() { Ok(()) } else { Err(failed.join("; ")) }
}

/// The receive-only cells: D = 1, 200 and 2040, two ports, and the time per chunk at two block lengths.
pub fn cells() -> Vec<Cell> {
    let cell = |ports, decimation, samples, block_len| Cell { ports, decimation, samples, block_len, replay: true, burst: false };
    vec![cell(1, 1, 2_000_000, 2_000), cell(1, 1, 2_000_000, 256), cell(1, 200, 500_000, 2_000), cell(1, 2040, 100_000, 2_000), cell(2, 200, 500_000, 2_000), cell(2, 200, 500_000, 256)]
}

/// The burst's onset, the first sample at half the peak: at `offset` or up to `allow` samples after it (the path's delay), with nothing over a quarter of the peak before `offset` (the burst's own rise is not judged).
pub fn onset(samples: &[Iq], offset: usize, allow: usize) -> Result<usize, String> {
    let size = |s: &Iq| i32::from(s[0]).abs() + i32::from(s[1]).abs();
    let peak = samples.iter().map(size).max().ok_or("no samples")?;
    let at = samples.iter().position(|s| size(s) * 2 >= peak).ok_or("no onset")?;
    if !(offset..=offset + allow).contains(&at) {
        return Err(format!("the onset is at sample {at}, not in {offset}..={}", offset + allow));
    }
    let before = samples[..offset].iter().map(size).max().unwrap_or(0);
    if before * 4 > peak {
        return Err(format!("{before} before the burst is over a quarter of the peak {peak}"));
    }
    Ok(at)
}

/// The marker's burst, in samples (`transmit_waveform`: pseudo-noise).
pub const BURST: usize = 1_000;

/// The marker's decimations: transmit rates run from 1 to 200 MS/s (RM-8), so D = 200 is the largest.
pub const MARKER_DECIMATIONS: [i64; 3] = [1, 10, 200];

/// The marker's cell, and the onset it expects and how far after it: the record holds twice the burst's offset, which at D = 1 is 200 000 samples.
pub fn marker_cell(decimation: i64) -> (Cell, usize, usize) {
    let offset = ms(1) / decimation;
    let cell = Cell { ports: 1, decimation, samples: (2 * offset).max(100_000), block_len: 2_000, replay: true, burst: true };
    // The path's delay: 10 us of cable and front ends, and 64 samples of the two filter chains (INFERRED; the printed onsets are the measurement).
    (cell, offset as usize, (ms(1) / 100 / decimation) as usize + 64)
}

/// The shift of at most `most` either way with the largest `|sum replay[i + shift] * conj(host[i])|` over `span` of `host`, each side less its mean.
fn shift(replay: &[Iq], host: &[Iq], span: std::ops::Range<usize>, most: i64) -> i64 {
    let size = |shift: i64| {
        let pairs: Vec<((f64, f64), (f64, f64))> = span
            .clone()
            .filter_map(|i| Some((replay.get(usize::try_from(i as i64 + shift).ok()?)?, host.get(i)?)))
            .map(|(a, b)| ((f64::from(a[0]), f64::from(a[1])), (f64::from(b[0]), f64::from(b[1]))))
            .collect();
        let n = pairs.len().max(1) as f64;
        let (a, b) = pairs.iter().fold(((0.0, 0.0), (0.0, 0.0)), |(a, b), (x, y)| ((a.0 + x.0 / n, a.1 + x.1 / n), (b.0 + y.0 / n, b.1 + y.1 / n)));
        let (re, im) = pairs.iter().fold((0.0, 0.0), |(re, im), (x, y)| {
            let (x, y) = ((x.0 - a.0, x.1 - a.1), (y.0 - b.0, y.1 - b.1));
            (re + x.0 * y.0 + x.1 * y.1, im + x.1 * y.0 - x.0 * y.1)
        });
        re * re + im * im
    };
    (-most..=most).map(|shift| (shift, size(shift))).max_by(|a, b| a.1.total_cmp(&b.1)).expect("a shift").0
}

/// Each receive has the burst's onset inside the bounds, and the two are aligned: the correlation over the burst peaks at shift 0. (The onsets themselves may differ by a few samples: the half-peak sample
/// moves with the peak, which varies by some percent; bench 2026-12-23 at D = 1, 200 345 against 200 355 with lag 0.) Returns the onsets `(replay, host)`.
pub fn aligned(replay: &[Iq], host: &[Iq], offset: usize, allow: usize) -> Result<(usize, usize), String> {
    match (onset(replay, offset, allow), onset(host, offset, allow)) {
        (Ok(at_replay), Ok(at_host)) => {
            // Both onsets are inside the bounds, so no shift is longer than `allow`.
            let shift = shift(replay, host, offset..offset + allow + BURST, allow as i64);
            println!("RXREPLAY marker onsets: Replay {at_replay}, host {at_host}; shift {shift}");
            if shift == 0 { Ok((at_replay, at_host)) } else { Err(format!("the Replay receive is {shift} samples from the host receive (onsets {at_replay}, {at_host})")) }
        }
        (replay, host) => Err(format!("onset: Replay {replay:?}, host {host:?}")),
    }
}

/// The transmitting part: the burst, 1 ms into the segment, is at the same sample in a Replay receive and in a host receive. Returns the onsets `(replay, host)`.
pub fn marker(open: &dyn Fn() -> Arc<dyn Device>, decimation: i64) -> Result<(usize, usize), String> {
    let (cell, offset, allow) = marker_cell(decimation);
    let replay = run(open, cell).ok_or("skipped: the layout has no receive and transmit channel")?;
    let read = replay.device.seen.lock().unwrap().readout[0].clone();
    // The host Run opens the device again: nothing of the Replay Run may hold it, or its graph is reused.
    drop(replay);
    let host = run(open, Cell { replay: false, ..cell }).ok_or("skipped")?;
    let (origin, _) = segment(&host.manifest)?;
    let mut samples = vec![[0i16; 2]; cell.samples as usize];
    for (tick, packet) in &host.device.seen.lock().unwrap().host {
        for (i, sample) in packet.iter().enumerate() {
            if let Some(slot) = usize::try_from((tick - origin).div_euclid(decimation) + i as i64).ok().and_then(|at| samples.get_mut(at)) {
                *slot = *sample;
            }
        }
    }
    aligned(&read, &samples, offset, allow)
}

/// What one STOP or overrun of the block showed.
#[derive(Clone, Debug)]
pub struct Measured {
    pub overrun_case: bool,
    /// The count's last change after the STOP.
    pub moved: Wall,
    /// The count after the STOP, and the bytes the radio was commanded to send.
    pub recorded: u64,
    pub commanded: u64,
    pub overrun_reported: bool,
    /// Each window of the sweep: the count at its start and `w_r` later.
    pub windows: Vec<(u64, u64)>,
}

/// What the product relies on (UR-13d, UR-17), for `w` the window: the record happened as the case says, the count stands within `w` of a STOP, and one window of the sweep shows nothing.
pub fn verdict(m: &Measured, w: Wall) -> Vec<String> {
    let mut failed = Vec::new();
    if m.overrun_case != m.overrun_reported || m.recorded == 0 || m.recorded >= m.commanded {
        failed.push(format!("the record: {} of {} bytes, overrun reported {}", m.recorded, m.commanded, m.overrun_reported));
    }
    if m.moved >= w {
        failed.push(format!("the count still moved {:?} after the STOP", m.moved));
    }
    match m.windows.iter().position(|window| *window == (0, 0)) {
        Some(0) => {}
        Some(i) => failed.push(format!("the sweep took {} windows", i + 1)),
        None => failed.push(format!("the sweep was never quiet: {:?}", m.windows)),
    }
    failed.into_iter().map(|why| format!("{} case: {why}", if m.overrun_case { "overrun" } else { "stop" })).collect()
}

/// What the bench has to measure of the block itself (receive only): how long the count moves after a STOP, and the sweep after a Stop and after an overrun, step for step as the Module's owner sweeps.
pub fn measure(open: &dyn Fn() -> Arc<dyn Device>) -> Result<(), String> {
    let device = open();
    let fail = |e: DeviceError| e.to_string();
    let info = device.replay_open(&[ReplayRole::Unused, super::replay_smoke::roundtrip_roles(0)[1]]).map_err(fail)?;
    let share = ezsdr_radio::replay::plan_dram(info.mem_bytes, u64::from(info.word_bytes), 0, 2, info.ports as u64).map_err(|why| format!("{why:?}"))?.shares[1];
    let pause = |d: Wall| device.host().sleep(d);
    let mut failed = Vec::new();
    // A Stop 20 ms into a record of the share, and ranges of 10 000 samples STOPped 250 ms in: the 1.96 MB over each are more than the way from the radio holds (up to about 470 KiB, bench R9), so it overruns.
    let overrun = |decimation| (true, decimation, 40_000, 500_000u64, 300);
    for (overrun_case, decimation, range, radio_samples, wait) in [(false, 200, share.len, 1_000_000, 70), overrun(1), overrun(20), overrun(200)] {
        device.apply(Dir::Rx, 0, &Settings { rate: Some((MCR / decimation) as f64), ..Settings::default() }).map_err(fail)?;
        let w = Wall::from_nanos((2_032 * decimation * 5 + 3_000_000) as u64);
        device.replay_record(1, share.start, range).map_err(fail)?;
        let at = device.time_now().map_err(fail)? + MCR / 20;
        device.replay_rx_start(1, radio_samples * decimation as u64, at).map_err(fail)?;
        pause(Wall::from_millis(wait));
        device.replay_rx_stop(Some(1)).map_err(fail)?;
        let stopped = device.host().now();
        let (mut recorded, mut moved) = (device.replay_fullness(1).map_err(fail)?, Wall::ZERO);
        while device.host().now() < stopped + w * 3 {
            let now = device.replay_fullness(1).map_err(fail)?;
            if now != recorded {
                (recorded, moved) = (now, device.host().now() - stopped);
            }
            pause(Wall::from_micros(200));
        }
        let overrun_reported = device.replay_poll().map_err(fail)?.record.contains(&0x8);
        // The sweep over the whole share: record, 1 ms, count, restart when not 0 and count again, `w_r`, count; further windows restart first.
        let mut windows = Vec::new();
        device.replay_record(1, share.start, share.len).map_err(fail)?;
        pause(Wall::from_millis(1));
        let mut first = device.replay_fullness(1).map_err(fail)?;
        let at_look = first;
        while windows.len() < 8 {
            if first != 0 {
                device.replay_record_restart(1).map_err(fail)?;
                first = device.replay_fullness(1).map_err(fail)?;
            }
            pause(w);
            let later = device.replay_fullness(1).map_err(fail)?;
            windows.push((first, later));
            if (first, later) == (0, 0) {
                break;
            }
            first = later;
        }
        let measured = Measured { overrun_case, moved, recorded, commanded: radio_samples * 4, overrun_reported, windows };
        let later = measured.windows.iter().any(|window| *window != (0, 0));
        println!("RXREPLAY block: D={decimation}: {at_look} bytes 1 ms after the sweep's record, more landed later: {later}; {measured:?}");
        failed.extend(verdict(&measured, w));
    }
    if failed.is_empty() { Ok(()) } else { Err(failed.join("; ")) }
}

/// `hw_8c_rx_replay_module`: every cell and every measurement is run and printed; every failure is listed at the end, a skipped cell among them.
pub fn bench(open: &dyn Fn() -> Arc<dyn Device>) -> Result<(), String> {
    let mut failed = Vec::new();
    for cell in cells() {
        match run(open, cell).ok_or_else(|| "skipped".to_owned()).and_then(|ran| check(cell, &ran)) {
            Ok(()) => println!("RXREPLAY {cell:?}: PASS"),
            Err(why) => failed.push(format!("{cell:?}: {why}")),
        }
    }
    failed.extend(measure(open).err());
    if failed.is_empty() { Ok(()) } else { Err(failed.join("\n")) }
}
