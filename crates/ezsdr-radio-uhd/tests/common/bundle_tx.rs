//! TX2, the two-device time-aligned transmit test on real devices or fakes (`hw_bundle_aligned_transmit_two_devices` and `hw_bundle_transmit_reference_loop`; the rehearsals in `fake.rs` run the
//! same helper on fakes). One Run of the Module over a two-device `Bundle`: device 0 sends code A and device 1 code B, two 1 000-sample PN codes, in three slots of one capture on device 0's receive
//! (slot 0 both at one instant `at`, slot 1 A alone, slot 2 B alone). [`judge`] is the one place the rules live: R1 reads each leaf's `ProbeDevice` rows (every burst handed on its own device and
//! stream, timed at exactly the requested tick, accepted whole through its end of burst, acknowledged on its own stream), R2 the faults, and R3 to R5 the arrivals the estimator located in the
//! capture, against the calibration the reference runs gave. FAIL wins over INCONCLUSIVE, and PASS needs neither.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::Arc;

use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ResourceId;
use ezsdr_kernel::manifest::{InputRef, Manifest, ingest_input};
use ezsdr_kernel::run::{Stage, StopCause, Termination};
use ezsdr_kernel::spec::{Ident, Namespace};
use ezsdr_radio::x3xx::Board;
use ezsdr_radio_uhd::{Bundle, Device, Dir, OneDevice, TimeSetting};
use serde_json::{Value as Json, json};

use super::bundle::{Find, Open, first_block_root_ticks, open_bundle};
use super::iii::is_async_fault;
use super::n74smoke::{ACK_AFTER_TICKS, ACK_BEFORE_TICKS, assert_bench_amplitude, level_wave, level_wave_seeded};
use super::probe_device::ProbeDevice;
use super::run::{Declared, Expect, Run};
use super::set_time::{Report, Verdict, refusal_verdict};
use super::{MCR, SAFE_TX_HZ, TempDir, events_cut, events_of_unchecked, omitted_rows, output, profile, read_capture, resource, try_assembly_on, two, usrp, x3xx};

/// The length of both codes, in samples.
pub const N: usize = 1_000;
/// The longest capture a cell books.
pub const MAX_CAPTURE_SAMPLES: usize = 200_000;
/// Both codes' seeds: A is `level_wave`'s, B's was searched so that its cross-correlation with A is under `CROSS_NEAR_DB` for relative lags up to 8 and under `CROSS_FAR_DB` for every lag.
pub const SEED_A: u32 = 0x1234_5678;
pub const SEED_B: u32 = 0x0174_6963;
pub const CROSS_NEAR_DB: f64 = -30.0;
pub const CROSS_FAR_DB: f64 = -20.0;
/// The bench frequency of both transmitters and the receiver, and the explicit antennas (bench.md: the transmitters on TX/RX, the receiver on RX2).
pub const FREQ_HZ: f64 = 1.0e9;
/// R3's bound, in root ticks (half a sample at 1 MS/s).
pub const BOUND_TICKS: f64 = 100.0;
/// P3's three thresholds (dB, as power ratios): a peak stands this far over the noise-only correlation level and over the other code's leak, and its second peak this far below it.
pub const P3_ABSOLUTE_DB: f64 = 20.0;
pub const P3_CROSS_DB: f64 = 10.0;
pub const P3_SECOND_DB: f64 = 6.0;
/// The estimator's error bound per code, in samples, and the pure test that books it.
pub const U_EST_SAMPLES: f64 = 0.05;

fn db(x: f64) -> f64 {
    10f64.powf(x / 10.0)
}

fn to_db(ratio: f64) -> f64 {
    10.0 * ratio.log10()
}

/// QPSK pseudo-noise of component amplitude 0.35 (complex magnitude 0.495) from `seed`: `level_wave`'s generator.
pub fn pn_code(seed: u32) -> Vec<(f32, f32)> {
    level_wave_seeded(seed)
}

/// `waveform_of` with a name of its own: two inputs of one Spec cannot both be called `waveform` (KC-9).
fn waveform_named(name: &str, samples: &[(f32, f32)]) -> (Vec<u8>, InputRef) {
    let bytes: Vec<u8> = samples.iter().flat_map(|(re, im)| re.to_le_bytes().into_iter().chain(im.to_le_bytes())).collect();
    let hash = ContentHash::of_bytes(&bytes);
    (bytes.clone(), ingest_input(Ident::parse(name).unwrap(), Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes))
}

pub fn code(which: usize) -> Vec<(f32, f32)> {
    let wave = pn_code(if which == 0 { SEED_A } else { SEED_B });
    assert_bench_amplitude(&wave, "a TX2 code");
    wave
}

/// What one rate's cell looks like: all counts are samples after T0 unless named, `step` is root ticks per sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub rate: f64,
    pub step: i64,
    /// The first slot's instant, and the three slots' starts after it.
    pub at: i64,
    pub slots: [i64; 3],
    /// The search half-width around a slot's expected arrival.
    pub m: i64,
    /// The quiet samples at the capture's start, before any search region.
    pub quiet: usize,
    /// The capture starts `pre` samples before `at` and holds `len` samples.
    pub pre: i64,
    pub len: usize,
}

impl Cell {
    /// The cell of `rate`: the 1 MS/s layout below 100 MS/s, the 100 MS/s layout from it on (a 200 MS/s cell is the admission refusal's: the layout is the fast one).
    pub fn new(rate: f64) -> Cell {
        Cell::for_loop(rate, 0)
    }

    /// The cell for an expected loop of `loop_samples`: every arrival is that much later than the layout's, so the slot spacing (> 2M + N, loop-free) stands and the capture grows by it.
    pub fn for_loop(rate: f64, loop_samples: i64) -> Cell {
        let step = (MCR as f64 / rate).round() as i64;
        if rate >= 100e6 {
            Cell { rate, step, at: 10_000, slots: [0, 20_000, 40_000], m: 1_500, quiet: 2_000, pre: 3_500, len: 46_000 + loop_samples.max(0) as usize }
        } else {
            Cell { rate, step, at: 30_000, slots: [0, 26_000, 52_000], m: 12_000, quiet: 2_000, pre: 14_000, len: 79_000 + loop_samples.max(0) as usize }
        }
    }

    /// Why a loop does not fit: a negative one, or a capture beyond `MAX_CAPTURE_SAMPLES` (the receive the bench has been run with is a few tens of thousands of samples).
    pub fn loop_problem(&self, loop_samples: i64) -> Option<String> {
        (loop_samples < 0 || self.len > MAX_CAPTURE_SAMPLES).then(|| {
            format!(
                "the expected loop of {loop_samples} samples needs a capture of {} samples at {} MS/s, beyond the {MAX_CAPTURE_SAMPLES} the cell allows (or is negative): check EZSDR_TX2_REF_A",
                self.len,
                self.rate / 1e6
            )
        })
    }

    /// How far before and after a burst's end its acknowledgement may lie, in root ticks. At 1 MS/s the window measured on the bench (`ACK_BEFORE_TICKS`, `ACK_AFTER_TICKS`); at 100 MS/s, which has no
    /// measurement, the burst's whole slot: from its request to the next slot's.
    pub fn ack_window(&self) -> (i64, i64) {
        if self.fast() {
            let slot = (self.slots[1] - self.slots[0]) * self.step;
            (N as i64 * self.step, slot - N as i64 * self.step - 1)
        } else {
            (ACK_BEFORE_TICKS, ACK_AFTER_TICKS)
        }
    }

    pub fn fast(&self) -> bool {
        self.rate >= 100e6
    }

    /// The root tick a slot's burst is requested at.
    pub fn request(&self, t0: i64, slot: usize) -> i64 {
        t0 + (self.at + self.slots[slot]) * self.step
    }

    /// R5's tolerance in root ticks: 0.1 sample at 1 MS/s, half a sample at 100 MS/s.
    pub fn same_play_ticks(&self) -> f64 {
        if self.fast() { 0.5 * self.step as f64 } else { 0.1 * self.step as f64 }
    }
}

/// `EZSDR_TX2_RATE`: 1e6 (the default) or 100e6, nothing else.
pub fn parse_rate(text: Option<&str>) -> Result<f64, String> {
    match text.map(str::trim) {
        None | Some("1e6") | Some("1000000") => Ok(1e6),
        Some("100e6") | Some("100000000") => Ok(100e6),
        Some(other) => Err(format!("EZSDR_TX2_RATE is 1e6 or 100e6, not `{other}`")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Both devices transmit; the verdict is the alignment.
    Judge,
    /// Device 0 alone sends code A in slots 0 and 1: the loops are the reference runs'.
    Reference,
}

/// One scheduled burst: its code (0 = A, 1 = B), its stream (= its device) and its slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Burst {
    pub code: usize,
    pub stream: usize,
    pub slot: usize,
}

pub fn schedule(mode: Mode) -> Vec<Burst> {
    let mut bursts = vec![Burst { code: 0, stream: 0, slot: 0 }, Burst { code: 0, stream: 0, slot: 1 }];
    if mode == Mode::Judge {
        bursts.extend([Burst { code: 1, stream: 1, slot: 0 }, Burst { code: 1, stream: 1, slot: 2 }]);
    }
    bursts
}

/// The calibration the reference runs and the owner's wiring give, in root ticks: code A's loop on the actual path and its spread, the branch difference c1 - c0 and the uncertainty of both.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cal {
    pub ref_a: f64,
    pub h_a: f64,
    pub branch: f64,
    pub u_cal: f64,
}

// ------------------------------------------------------------------------------------------------------------------------------------------ the estimator

fn fft(a: &mut [(f64, f64)], inverse: bool) {
    let n = a.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            a.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = 2.0 * PI / len as f64 * if inverse { 1.0 } else { -1.0 };
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (wr, wi) = ((angle * k as f64).cos(), (angle * k as f64).sin());
                let (u, v) = (a[start + k], a[start + k + len / 2]);
                let t = (v.0 * wr - v.1 * wi, v.0 * wi + v.1 * wr);
                a[start + k] = (u.0 + t.0, u.1 + t.1);
                a[start + k + len / 2] = (u.0 - t.0, u.1 - t.1);
            }
        }
        len <<= 1;
    }
    if inverse {
        a.iter_mut().for_each(|v| *v = (v.0 / n as f64, v.1 / n as f64));
    }
}

/// `r[k - lo] = sum_n y[k + n] * conj(code[n])` for `k` in `lo..=hi`, by FFT (`hi + code.len() <= y.len()`).
pub fn correlate_range(y: &[(f32, f32)], code: &[(f32, f32)], lo: usize, hi: usize) -> Vec<(f64, f64)> {
    let span = hi - lo + code.len();
    let size = span.next_power_of_two();
    let mut segment: Vec<(f64, f64)> = y[lo..lo + span].iter().map(|&(re, im)| (f64::from(re), f64::from(im))).collect();
    segment.resize(size, (0.0, 0.0));
    let mut kernel: Vec<(f64, f64)> = code.iter().map(|&(re, im)| (f64::from(re), f64::from(im))).collect();
    kernel.resize(size, (0.0, 0.0));
    fft(&mut segment, false);
    fft(&mut kernel, false);
    for (s, k) in segment.iter_mut().zip(&kernel) {
        *s = (s.0 * k.0 + s.1 * k.1, s.1 * k.0 - s.0 * k.1);
    }
    fft(&mut segment, true);
    segment.truncate(hi - lo + 1);
    segment
}

const REFINE_HALF: i64 = 8;

/// The windowed-sinc interpolation kernel (Hann over +-9 samples).
fn kernel(x: f64) -> f64 {
    if x.abs() >= 9.0 {
        return 0.0;
    }
    let sinc = if x == 0.0 { 1.0 } else { (PI * x).sin() / (PI * x) };
    sinc * 0.5 * (1.0 + (PI * x / 9.0).cos())
}

/// The fractional offset in `[-1/2, 1/2]` (on a 1/64 grid) at which the windowed-sinc interpolation of the complex correlation `r` around index `i` has its largest magnitude.
pub fn refine(r: &[(f64, f64)], i: usize) -> f64 {
    let at = |m: i64| {
        let j = i as i64 + m;
        if j < 0 || j as usize >= r.len() { (0.0, 0.0) } else { r[j as usize] }
    };
    let mut best = (-1.0, 0.0);
    for grid in -32..=32 {
        let d = f64::from(grid) / 64.0;
        let (mut re, mut im) = (0.0, 0.0);
        for m in -REFINE_HALF..=REFINE_HALF {
            let (w, v) = (kernel(d - m as f64), at(m));
            re += v.0 * w;
            im += v.1 * w;
        }
        let power = re * re + im * im;
        if power > best.0 {
            best = (power, d);
        }
    }
    best.1
}

/// One code's correlation peak in a region: its position in the capture (samples, fractional), its power `|r|^2` and the largest power further than 2 samples from it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Peak {
    pub k: f64,
    pub mag2: f64,
    pub second2: f64,
}

/// The peak of `code` in `y` over the correlation lags `center - half ..= center + half` (clipped to the capture), `None` when no lag is left.
pub fn peak(y: &[(f32, f32)], code: &[(f32, f32)], center: i64, half: i64) -> Option<Peak> {
    peak_span(y, code, center - half, center + half)
}

/// The peak of `code` in `y` over the correlation lags `lo ..= hi` (clipped to the capture).
pub fn peak_span(y: &[(f32, f32)], code: &[(f32, f32)], lo: i64, hi: i64) -> Option<Peak> {
    let lo = lo.max(0);
    let hi = hi.min(y.len() as i64 - code.len() as i64);
    if lo > hi {
        return None;
    }
    let r = correlate_range(y, code, lo as usize, hi as usize);
    let power: Vec<f64> = r.iter().map(|v| v.0 * v.0 + v.1 * v.1).collect();
    let mut top = 0;
    for (i, p) in power.iter().enumerate() {
        if *p > power[top] {
            top = i;
        }
    }
    let second2 = power.iter().enumerate().filter(|(j, _)| (*j as i64 - top as i64).abs() > 2).fold(0.0, |most, (_, p)| f64::max(most, *p));
    Some(Peak { k: lo as f64 + top as f64 + refine(&r, top), mag2: power[top], second2 })
}

/// P3: a peak is located when it has power (an all-zero capture locates nothing), stands `P3_ABSOLUTE_DB` over the noise-only correlation level (`energy * quiet`) and `P3_CROSS_DB` over the
/// other code's leak `x`.
pub fn located(p: &Peak, energy: f64, quiet: f64, x: f64) -> bool {
    p.mag2 > 0.0 && p.mag2 >= db(P3_ABSOLUTE_DB) * energy * quiet && p.mag2 >= db(P3_CROSS_DB) * x
}

/// P3: a located peak is ambiguous when another lag (more than 2 samples away) is within `P3_SECOND_DB` of it.
pub fn ambiguous(p: &Peak) -> bool {
    p.mag2 < db(P3_SECOND_DB) * p.second2
}

fn energy(code: &[(f32, f32)]) -> f64 {
    code.iter().map(|&(re, im)| f64::from(re) * f64::from(re) + f64::from(im) * f64::from(im)).sum()
}

/// What the estimator read from a capture.
#[derive(Clone, Debug, PartialEq)]
pub struct Analysis {
    /// Code `c`'s position in the capture (samples) in slot `s`: `Some` only for the slots the code is booked in, and only when located.
    pub k: [[Option<f64>; 3]; 2],
    pub ambiguous: Vec<String>,
    pub quiet_db: f64,
    /// Each code's alone-slot peak over the noise-only level, and the other code's leak into its correlator below that peak, dB.
    pub peak_db: [f64; 2],
    pub cross_db: [f64; 2],
    pub second_db: f64,
}

/// The slots code `c` is booked in.
pub fn slots_of(c: usize) -> [usize; 2] {
    if c == 0 { [0, 1] } else { [0, 2] }
}

/// Locates both codes (code A only in the reference mode) in every slot of the capture `y`: `ref_samples` is the expected loop, in samples, added to every slot's expected arrival.
pub fn analyze(y: &[(f32, f32)], cell: &Cell, mode: Mode, ref_samples: i64) -> Analysis {
    let codes = [code(0), code(1)];
    let count = if mode == Mode::Judge { 2 } else { 1 };
    let quiet = y[..cell.quiet].iter().map(|&(re, im)| f64::from(re) * f64::from(re) + f64::from(im) * f64::from(im)).sum::<f64>() / cell.quiet as f64;
    // The judge searches +-M around the expected arrival; the reference mode has none, so it searches each slot's whole span: from the slot's request to the next slot's (the capture's end for the last).
    let find = |c: usize, s: usize| {
        if mode == Mode::Judge {
            return peak(y, &codes[c], cell.pre + cell.slots[s] + ref_samples, cell.m);
        }
        // The reference mode books A in slots 0 and 1 only.
        let next = cell.slots.get(s + 1).map_or(y.len() as i64, |next| cell.pre + next);
        (s < 2).then(|| peak_span(y, &codes[c], cell.pre + cell.slots[s], next - 1)).flatten()
    };
    let peaks: Vec<Vec<Option<Peak>>> = (0..count).map(|c| (0..3).map(|s| find(c, s)).collect()).collect();
    // What the other code puts into a code's correlator: that correlator's largest power in the other code's alone slot.
    let leak = |c: usize| match (c, peaks.get(1 - c)) {
        (0, Some(_)) => peaks[0][2].map_or(0.0, |p| p.mag2),
        (1, Some(_)) => peaks[1][1].map_or(0.0, |p| p.mag2),
        _ => 0.0,
    };
    let mut analysis = Analysis { k: [[None; 3]; 2], ambiguous: Vec::new(), quiet_db: to_db(quiet), peak_db: [f64::NAN; 2], cross_db: [f64::NAN; 2], second_db: f64::NAN };
    for c in 0..count {
        let (e, x) = (energy(&codes[c]), leak(c));
        for s in slots_of(c) {
            let Some(p) = peaks[c][s] else { continue };
            if located(&p, e, quiet, x) {
                analysis.k[c][s] = Some(p.k);
                if ambiguous(&p) {
                    analysis.ambiguous.push(format!("{} slot {s}", ["A", "B"][c]));
                }
            }
        }
        let alone = if c == 0 { 1 } else { 2 };
        if let Some(p) = peaks[c][alone] {
            analysis.peak_db[c] = to_db(p.mag2 / (e * quiet));
            analysis.cross_db[c] = to_db(x / p.mag2);
            let second = to_db(p.second2 / p.mag2);
            analysis.second_db = if analysis.second_db.is_nan() { second } else { analysis.second_db.max(second) };
        }
    }
    analysis
}

// ------------------------------------------------------------------------------------------------------------------------------------------ the probe's record (R1)

/// One `tx_send` row of a leaf's probe.
#[derive(Clone, Debug, PartialEq)]
pub struct Send {
    pub stream: u64,
    pub at: Option<i64>,
    pub sob: bool,
    pub eob: bool,
    pub class: String,
    pub count: usize,
    pub accepted: Option<usize>,
}

/// What a leaf's probe recorded of its transmit side.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LeafProbe {
    /// The `tx_open` rows: stream and channels.
    pub opens: Vec<(u64, Vec<u64>)>,
    pub sends: Vec<Send>,
}

impl LeafProbe {
    pub fn from_rows(rows: &[Json]) -> LeafProbe {
        let mut probe = LeafProbe::default();
        for row in rows {
            match row["call"].as_str() {
                Some("tx_open") => probe.opens.push((row["stream"].as_u64().unwrap_or(u64::MAX), row["channels"].as_array().into_iter().flatten().filter_map(Json::as_u64).collect())),
                Some("tx_send") => probe.sends.push(Send {
                    stream: row["stream"].as_u64().unwrap_or(u64::MAX),
                    at: row["at"].as_i64(),
                    sob: row["sob"] == true,
                    eob: row["eob"] == true,
                    class: row["class"].as_str().unwrap_or("").to_owned(),
                    count: row["sample_counts"][0].as_u64().unwrap_or(0) as usize,
                    accepted: row["result"]["accepted_samples"].as_u64().map(|n| n as usize),
                }),
                _ => {}
            }
        }
        probe
    }
}

/// R1's hand-over rules for one leaf. `want` is the stream the leaf must transmit on (`None`: it must not transmit at all) and `requested` the root ticks its bursts are booked at, in order:
/// the leaf opened only that stream on its channel 0; every payload send (not T3's flush) is on it; the payload sends form exactly the scheduled device bursts; each burst's first send is timed at
/// the requested tick and each later one at the end of the one before it; every send was accepted whole; and the last send is the end of burst and ends `N` to `N + 2` samples after the request.
pub fn handed(leaf: usize, probe: &LeafProbe, want: Option<u64>, requested: &[i64], step: i64) -> Vec<String> {
    handed_of(leaf, probe, want, requested, step, true)
}

/// `handed`, for a Run that did (`complete`) or did not last to its end: an ended-early Run may lack bursts, the opening and the last burst's end, which is no hand-over fault.
pub fn handed_of(leaf: usize, probe: &LeafProbe, want: Option<u64>, requested: &[i64], step: i64, complete: bool) -> Vec<String> {
    let mut out = Vec::new();
    let name = format!("R1 device {leaf}");
    let payload: Vec<&Send> = probe.sends.iter().filter(|send| send.class != "flush").collect();
    let Some(stream) = want else {
        if !probe.opens.is_empty() || !payload.is_empty() {
            out.push(format!("{name}: it opened a transmit stream or sent a payload, and this mode books nothing on it"));
        }
        return out;
    };
    if probe.opens.is_empty() && complete {
        out.push(format!("{name}: stream {stream} was never opened"));
    }
    if probe.opens.iter().any(|(s, channels)| *s != stream || channels != &[0]) {
        out.push(format!("{name}: a transmit open other than stream {stream} channel 0 (misaddressed)"));
    }
    if payload.iter().any(|send| send.stream != stream) {
        out.push(format!("{name}: a payload send on another stream than {stream} (misaddressed)"));
    }
    let mut bursts: Vec<Vec<&Send>> = Vec::new();
    let mut open = false;
    for send in payload {
        if send.sob {
            bursts.push(vec![send]);
            open = !send.eob;
        } else if open {
            bursts.last_mut().expect("a burst is open").push(send);
            open = !send.eob;
        } else {
            out.push(format!("{name}: a payload send outside a device burst"));
        }
    }
    if if complete { bursts.len() != requested.len() } else { bursts.len() > requested.len() } {
        out.push(format!("{name}: {} device bursts, {} scheduled", bursts.len(), requested.len()));
    }
    for (b, (burst, request)) in bursts.iter().zip(requested).enumerate() {
        let mut next: Option<i64> = None;
        for (j, send) in burst.iter().enumerate() {
            match (send.at, j) {
                (None, _) => out.push(format!("{name} burst {b}: an untimed payload send")),
                (Some(at), 0) if at != *request => out.push(format!("{name} burst {b}: mistimed, handed at {at} for a request at {request}")),
                (Some(at), 1..) if Some(at) != next => out.push(format!("{name} burst {b}: a gap or an overlap, a send at {at} where {next:?} follows")),
                _ => {}
            }
            if send.accepted != Some(send.count) {
                out.push(format!("{name} burst {b}: a send of {} samples was accepted as {:?}", send.count, send.accepted));
            }
            next = send.at.map(|at| at + send.count as i64 * step);
        }
        let last = burst.last().expect("a burst has a send");
        if !last.eob && (complete || b + 1 < bursts.len()) {
            out.push(format!("{name} burst {b}: no end of burst"));
        }
        if let Some(end) = next.filter(|_| last.eob) {
            let length = end - request;
            if length < N as i64 * step || length > (N as i64 + 2) * step {
                out.push(format!("{name} burst {b}: it ends {length} ticks after its request, not {} to {}", N as i64 * step, (N as i64 + 2) * step));
            }
        }
    }
    out
}

/// One `BurstAck` row of the Run's async section.
#[derive(Clone, Debug, PartialEq)]
pub struct Ack {
    pub stream: u64,
    pub tick: i64,
    pub flush: bool,
}

pub fn acks_of(rows: &Json) -> Vec<Ack> {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["code"].as_str() == Some("BurstAck") && row["channel"].as_u64() == Some(0))
        .filter_map(|row| Some(Ack { stream: row["stream"].as_u64()?, tick: row["tick"].as_i64()?, flush: row["tx_flush"] == true }))
        .collect()
}

/// R1's acknowledgements of one stream: its non-flush acknowledgements, each burst ending at `ends` matched to one whose tick lies in `[end - before, end + after]` (the burst's own slot, disjoint from
/// the stream's other slots, so a stale acknowledgement of an earlier streamer matches no burst). Returns the failures and each burst's `ack - end` where it has one.
pub fn acked(acks: &[Ack], stream: u64, ends: &[i64], (before, after): (i64, i64)) -> (Vec<String>, Vec<i64>) {
    let own: Vec<i64> = acks.iter().filter(|ack| ack.stream == stream && !ack.flush).map(|ack| ack.tick).collect();
    let mut out = Vec::new();
    let mut minus = Vec::new();
    for end in ends {
        match own.iter().filter(|tick| **tick >= end - before && **tick <= end + after).min() {
            Some(tick) => minus.push(tick - end),
            None => out.push(format!("R1 stream {stream}: the burst ending at {end} has no acknowledgement of its own")),
        }
    }
    (out, minus)
}

// ------------------------------------------------------------------------------------------------------------------------------------------ the verdict

/// How the Run ended.
#[derive(Clone, Debug, PartialEq)]
pub enum End {
    /// By the client's stop.
    Client,
    /// A real loss of a device or of the clock (`DEVICE_LOST` not from a Provider thread's panic, `radio.CLOCK_LOST`): nothing can be judged, §4.2.
    Lost(String),
    /// Any other end (a Module's failure or panic, an abort, a Run that completed on its own): R2, a FAIL naming it, with the bursts and acknowledgements it never reached counted.
    Other(String),
}

/// Whether the Run's `DEVICE_LOST` events are a real loss: there is one, and none is a Provider thread's panic, published with an unknown device (UR-29), a defect and no loss.
pub fn real_loss(device_lost_messages: &[String]) -> bool {
    !device_lost_messages.is_empty() && device_lost_messages.iter().all(|m| !m.starts_with("device unknown:"))
}

/// How a Run that ended other than at a stage's refusal ended, given the messages of its `DEVICE_LOST` events.
pub fn classify_end(termination: &Termination, device_lost_messages: &[String]) -> End {
    let text = format!("{termination:?}");
    match termination {
        Termination::Stopped { cause: StopCause::Client {} } => End::Client,
        Termination::Stopped { cause: StopCause::Policy { event } } if event.as_str() == "ezsdr.DEVICE_LOST" && real_loss(device_lost_messages) => End::Lost(text),
        Termination::Stopped { cause: StopCause::Policy { event } } if event.as_str() == "radio.CLOCK_LOST" => End::Lost(text),
        _ => End::Other(text),
    }
}

/// The text `UhdRadio::arm` refuses an unlocked reference with (UR-13a): `UR-13: device <i>'s <source> reference is not locked`, or `UR-13: the <source> reference is not locked`. Every other arm refusal
/// carries the `UR-13:` prefix too (a streamer open, a rate mismatch, the T3 flush), so the prefix alone is no unlock.
fn unlocked_reference(reason: &str) -> bool {
    reason.contains("UR-13:") && reason.ends_with(" reference is not locked")
}

/// The verdict of a stage (validate, plan, prepare, arm) that refused the Run with `reason`: R0, a FAIL, except for what §4.2 calls INCONCLUSIVE, an unlocked reference refused at arm (UR-13a) and a real loss.
pub fn stage_verdict(stage: &Stage, reason: &str, lost: bool) -> Verdict {
    if lost || (*stage == Stage::Arm && unlocked_reference(reason)) {
        Verdict::Inconclusive(format!("a stage refused the Run: {reason}"))
    } else {
        Verdict::Fail(format!("R0 a stage refused the Run: {reason}"))
    }
}

/// What `run` read once the Run ended, in the units the verdict is judged in.
#[derive(Clone, Debug)]
pub struct Reading {
    pub cell: Cell,
    pub mode: Mode,
    pub t0: i64,
    pub end: End,
    /// No capture to read: a gap in it, one that does not start at its requested index or hold its length, or none written. The RF rules are not judged then.
    pub capture_problem: Option<String>,
    /// The probe's row trace overran its limit on a device.
    pub probe_problem: Option<String>,
    /// The Provider left rows out of the Manifest, or the Kernel left event bodies out: the acknowledgements and faults read from it are incomplete.
    pub rows_problem: Option<String>,
    pub leaves: [LeafProbe; 2],
    pub acks: Vec<Ack>,
    /// R2: the device and Run faults, as text.
    pub faults: Vec<String>,
    /// Absolute root ticks of code `c`'s arrival in slot `s`, `None` when not located.
    pub arrival: [[Option<f64>; 3]; 2],
    pub ambiguous: Vec<String>,
}

/// What `judge` measured, for the printed line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Numbers {
    pub loops: [[Option<f64>; 3]; 2],
    pub delta0: Option<f64>,
    pub delta_alone: Option<f64>,
    pub delta_ports: Option<f64>,
    /// U and its terms: the estimator's, the calibration's, the measured cross-slot difference.
    pub u: Option<(f64, f64, f64, f64)>,
    pub ack_minus_end: Vec<(u64, i64)>,
}

/// The verdict of one trial, and what it measured. Every FAIL rule fires on its own; INCONCLUSIVE is only for what no FAIL rule fired on. `cal` is required in the judge mode.
pub fn judge(r: &Reading, cal: Option<&Cal>) -> (Verdict, Numbers) {
    let cell = r.cell;
    let step = cell.step as f64;
    let names = ["A", "B"];
    let mut fails: Vec<String> = Vec::new();
    let mut incs: Vec<String> = Vec::new();
    let mut numbers = Numbers::default();
    let bursts = schedule(r.mode);

    // R0 and the end of the Run.
    match &r.end {
        End::Client => {}
        End::Lost(text) => incs.push(format!("the Run ended {text}")),
        End::Other(text) => fails.push(format!("R2 the Run ended {text}")),
    }
    // R1: the hand-over per leaf, and the acknowledgements per stream.
    // A Run that ended other than by the client's stop cannot be asked for the bursts and acknowledgements it never reached.
    let complete = !matches!(r.end, End::Lost(_));
    match &r.probe_problem {
        Some(problem) => incs.push(problem.clone()),
        None => {
            for leaf in 0..2 {
                let requested: Vec<i64> = bursts.iter().filter(|b| b.stream == leaf).map(|b| cell.request(r.t0, b.slot)).collect();
                fails.extend(handed_of(leaf, &r.leaves[leaf], (!requested.is_empty()).then_some(leaf as u64), &requested, cell.step, complete));
            }
        }
    }
    if let Some(problem) = &r.rows_problem {
        incs.push(problem.clone());
    }
    for stream in 0..2u64 {
        if r.rows_problem.is_some() || !complete {
            break;
        }
        let ends: Vec<i64> = bursts.iter().filter(|b| b.stream as u64 == stream).map(|b| cell.request(r.t0, b.slot) + N as i64 * cell.step).collect();
        if !ends.is_empty() {
            let (out, minus) = acked(&r.acks, stream, &ends, cell.ack_window());
            fails.extend(out);
            numbers.ack_minus_end.extend(minus.into_iter().map(|m| (stream, m)));
        }
    }
    // R2.
    fails.extend(r.faults.iter().map(|fault| format!("R2 {fault}")));
    // Without a usable capture nothing of the RF is judged: INCONCLUSIVE, with any R0 to R2 failure above still winning.
    if let Some(problem) = &r.capture_problem {
        incs.push(problem.clone());
        return (verdict_of(fails, incs), numbers);
    }

    // Location: a code located in one of its slots and not the other is a FAIL; in none, a FAIL at 100 MS/s and INCONCLUSIVE at 1 MS/s.
    let codes: &[usize] = if r.mode == Mode::Judge { &[0, 1] } else { &[0] };
    for &c in codes {
        let slots = slots_of(c);
        match (r.arrival[c][slots[0]].is_some(), r.arrival[c][slots[1]].is_some()) {
            (true, true) => {}
            (false, false) if cell.fast() => {
                fails.push(format!("code {} is located in none of its slots within +-{} samples (the reference mode: its whole span): a time error beyond that, or a broken path", names[c], cell.m))
            }
            (false, false) => incs.push(format!("no RF path for {}", names[c])),
            (first, _) => {
                let missing = if first { slots[1] } else { slots[0] };
                fails.push(format!("burst {} slot {missing} not at its instant", names[c]));
            }
        }
    }
    for text in &r.ambiguous {
        incs.push(format!("the peak of {text} is ambiguous"));
    }
    let loop_of = |c: usize, s: usize| r.arrival[c][s].map(|arrival| arrival - cell.request(r.t0, s) as f64);
    for (c, row) in numbers.loops.iter_mut().enumerate() {
        for (s, cell_loop) in row.iter_mut().enumerate() {
            *cell_loop = loop_of(c, s);
        }
    }
    // R5: each device plays the same with and without the other. R4: device 0 plays as it does alone on the same path (judge mode).
    let tolerance = cell.same_play_ticks();
    for &c in codes {
        let slots = slots_of(c);
        if let (Some(first), Some(second)) = (loop_of(c, slots[0]), loop_of(c, slots[1])) {
            if (first - second).abs() > tolerance {
                fails.push(format!("R5 code {}: its loop is {first:.2} ticks in slot {} and {second:.2} in slot {}, more than {tolerance} apart", names[c], slots[0], slots[1]));
            }
        }
    }
    if let (Some(cal), Mode::Judge) = (cal, r.mode) {
        for s in [0, 1] {
            if let Some(l) = loop_of(0, s) {
                let allowed = step / 2.0 + cal.h_a + U_EST_SAMPLES * step;
                if (l - cal.ref_a).abs() >= allowed {
                    fails.push(format!("R4 code A slot {s}: its loop {l:.2} ticks is not within {allowed:.2} of the reference {}", cal.ref_a));
                }
            }
        }
        // R3: the two ports within BOUND_TICKS after the uncertainty.
        if let (Some(a0), Some(b0), Some(a1), Some(b2)) = (loop_of(0, 0), loop_of(1, 0), loop_of(0, 1), loop_of(1, 2)) {
            let delta0 = b0 - a0;
            let alone = b2 - a1;
            let ports = delta0 - cal.branch;
            let (est, cross) = (2.0 * U_EST_SAMPLES * step, (delta0 - alone).abs());
            let u = est + cal.u_cal + cross;
            numbers.delta0 = Some(delta0);
            numbers.delta_alone = Some(alone);
            numbers.delta_ports = Some(ports);
            numbers.u = Some((u, est, cal.u_cal, cross));
            if ports.abs() - u >= BOUND_TICKS {
                fails.push(format!("R3 the ports start {ports:.2} ticks apart, uncertainty {u:.2}: beyond {BOUND_TICKS}"));
            } else if ports.abs() + u >= BOUND_TICKS {
                incs.push(format!("the uncertainty {u:.2} straddles the {BOUND_TICKS}-tick bound at {ports:.2} ticks"));
            }
        }
    }
    (verdict_of(fails, incs), numbers)
}

fn verdict_of(fails: Vec<String>, incs: Vec<String>) -> Verdict {
    if !fails.is_empty() {
        Verdict::Fail(fails.join("; "))
    } else if !incs.is_empty() {
        Verdict::Inconclusive(incs.join("; "))
    } else {
        Verdict::Pass
    }
}

/// The bound boards of the two-device cell: device 0 a UBX in slot A (receive and transmit), device 1 an OBX in slot A with no board the profile knows in slot B. `None` when they are.
pub fn boards_problem(rx0: &str, tx0: &str, tx1: &str, tx1_slot_b: Option<&str>) -> Option<String> {
    let of = |front_end: &str| Board::of_front_end(front_end);
    if of(rx0) != Some(Board::Ubx) || of(tx0) != Some(Board::Ubx) {
        return Some(format!("device 0's slot A is `{rx0}` / `{tx0}`, not the UBX the cell binds"));
    }
    if of(tx1) != Some(Board::Obx) {
        return Some(format!("device 1's slot A is `{tx1}`, not the OBX the cell binds"));
    }
    tx1_slot_b.filter(|name| of(name).is_some()).map(|name| format!("device 1's slot B holds `{name}`: it must be empty"))
}

// ------------------------------------------------------------------------------------------------------------------------------------------ the helper

/// What a trial is asked to do.
#[derive(Clone, Debug)]
pub struct Trial {
    pub mode: Mode,
    pub rate: f64,
    pub rx_gain_db: f64,
    pub cal: Option<Cal>,
}

/// R2's faults of a Run, as text: the transmit events (each with its stream) and the async section's reports that are not a flush's. The events and rows the Run left out are `rows_problem`'s.
pub fn fault_reasons(manifest: &Manifest, async_rows: &Json) -> Vec<String> {
    let mut out = Vec::new();
    for name in ["radio.TIME_ERROR", "radio.TX_UNDERFLOW", "radio.LATE_COMMAND"] {
        out.extend(events_of_unchecked(manifest, name).iter().map(|event| format!("{name} on {}", event.source)));
    }
    out.extend(super::refusals_not_after_loss(&manifest.events.delivered).map(|event| format!("radio.COMMAND_REJECTED on {}", event.source)));
    out.extend(async_rows.as_array().into_iter().flatten().filter(|row| is_async_fault(row)).map(|row| format!("{} on stream {}", row["code"].as_str().unwrap_or("?"), row["stream"])));
    out
}

/// Why the Manifest's rows cannot be counted: rows the Provider or the Kernel left out of it.
fn rows_problem(manifest: &Manifest) -> Option<String> {
    let (rows, events) = (omitted_rows(manifest), events_cut(manifest));
    (!rows.is_empty() || !events.is_empty()).then(|| format!("the Manifest left rows out ({rows:?}, {events:?}): the acknowledgements and faults are incomplete"))
}

/// The verdict of an assembly that refused with `error`: once the time setting passed, the refusal is the Provider's own (a binding, board or rate it will not take), R0, a FAIL; before that it is
/// the Authority's, which `refusal_verdict` tells from an attempt that could not judge (UR-7).
pub fn assembly_verdict(bundle: &Bundle, error: String) -> Verdict {
    // A loss in the Provider's own device calls (§4.2): the Bundle refuses every call with `lost: true` once admission is closed.
    if bundle.front_end(Dir::Rx, 0).is_err_and(|e| e.lost) {
        return Verdict::Inconclusive(error);
    }
    match bundle.time_setting() {
        TimeSetting::Passed(_) | TimeSetting::AtOnce => Verdict::Fail(format!("R0 the assembly refused: {error}")),
        _ => refusal_verdict(bundle, error),
    }
}

/// `list`'s two devices found through `find`, opened through `open`, and transmitted on as `trial` says; `label` (the topology) heads each line. `after_build` is the rehearsal's seam, called on the
/// probes once the `Bundle` is built and before anything else is read (the combiner and the send rewrites are installed there).
pub fn run(list: &[OneDevice], find: Find, open: Open, label: &str, trial: &Trial, after_build: &dyn Fn(&[Arc<ProbeDevice>])) -> Report {
    let mut probes = Vec::new();
    let (verdict, read) = attempt(list, find, open, trial, after_build, &mut probes);
    Report { line: line(label, trial, read.as_ref(), &verdict), verdict }
}

fn attempt(list: &[OneDevice], find: Find, open: Open, trial: &Trial, after_build: &dyn Fn(&[Arc<ProbeDevice>]), probes: &mut Vec<Arc<ProbeDevice>>) -> (Verdict, Option<(Reading, Numbers, Json)>) {
    let inconclusive = |reason: String| (Verdict::Inconclusive(reason), None);
    assert_eq!(list.len(), 2, "TX2 runs on two devices");
    assert!(SAFE_TX_HZ.contains(&FREQ_HZ), "bench.md RF safety: the bench frequency is inside SAFE_TX_HZ");
    let judge_mode = trial.mode == Mode::Judge;
    if judge_mode && trial.cal.is_none() {
        return inconclusive("the judge mode needs the calibration (EZSDR_TX2_REF_A, EZSDR_TX2_REF_SPREAD, EZSDR_TX2_BRANCH, EZSDR_TX2_U_CAL)".to_owned());
    }
    // The judged cell follows the loop it expects, and a loop that does not fit is refused before anything opens or transmits.
    let loop_samples = trial.cal.filter(|_| judge_mode).map_or(0, |cal| (cal.ref_a / (MCR as f64 / trial.rate).round()).round() as i64);
    let cell = Cell::for_loop(trial.rate, loop_samples);
    if let Some(reason) = cell.loop_problem(loop_samples) {
        return inconclusive(reason);
    }
    let bundle = match open_bundle(list, find, open, probes) {
        Ok(bundle) => bundle,
        Err(reason) => return inconclusive(reason),
    };
    // A 100 MS/s receive would overrun the probe's row limit, and nothing here reads a receive row.
    probes.iter().for_each(|probe| probe.rx_rows_off(true));
    after_build(probes);
    // The bound boards, before anything transmits.
    let read = |i: usize, dir: Dir, chan: usize| probes[i].front_end(dir, chan).map_err(|error| format!("device {i}'s {} front end {chan} read failed: {error}", dir.name()));
    let slot_b = match probes[1].channels(Dir::Tx) {
        Ok(n) if n > 1 => Some(read(1, Dir::Tx, 1)),
        Ok(_) => None,
        Err(error) => Some(Err(format!("device 1's transmit channel count read failed: {error}"))),
    };
    let fronts: Result<Vec<String>, String> = [read(0, Dir::Rx, 0), read(0, Dir::Tx, 0), read(1, Dir::Tx, 0)].into_iter().chain(slot_b).collect();
    let fronts = match fronts {
        Ok(fronts) => fronts,
        Err(reason) => return inconclusive(reason),
    };
    if let Some(reason) = boards_problem(&fronts[0], &fronts[1], &fronts[2], fronts.get(3).map(String::as_str)) {
        return inconclusive(reason);
    }

    let codes = [code(0), code(1)];
    let waveforms: Vec<_> = codes.iter().enumerate().map(|(i, c)| waveform_named(&format!("code_{}", ["a", "b"][i]), c)).collect();
    let inputs: BTreeMap<_, _> = waveforms.iter().map(|(bytes, reference)| (reference.hash.clone(), bytes.clone())).collect();
    let bursts = schedule(trial.mode);
    let tx_streams = if judge_mode { 2 } else { 1 };
    let envelope = json!({ "radio.rf_envelope": {
        "allowed_bands": [{ "lo_hz": FREQ_HZ - trial.rate.max(2e6) / 2.0, "hi_hz": FREQ_HZ + trial.rate.max(2e6) / 2.0 }],
        "max_gain_db": 0.0, "tx_enabled": if judge_mode { json!([true, true]) } else { json!([true, false]) }, "antenna_ports": ["TX/RX", "RX2"]
    } });
    let selector = json!({
        "args": list.iter().map(|one| &one.args).collect::<Vec<_>>(),
        "clock_source": list.iter().map(|one| &one.clock_source).collect::<Vec<_>>(),
        "time_source": list.iter().map(|one| &one.time_source).collect::<Vec<_>>(),
        "rx": ["0:A:ubx:0"], "tx": ["0:A:ubx:0", "1:A:obx:0"], "link_gbps": [10, 10],
    });
    let dir = TempDir::new();
    let doc = two::profile_with_recorders(profile(&dir, selector, envelope, false), 1);
    let mut spec = two::receive_spec_n(&[0], &[trial.rate], FREQ_HZ, None);
    let requires = &mut spec["resources"]["radio"]["requires"];
    let eq = |value: Json| json!({ "kind": "eq", "value": value });
    requires["radio.rx.c0.antenna"] = eq(json!("RX2"));
    requires["radio.rx.c0.gain_db"] = eq(json!(trial.rx_gain_db));
    for s in 0..tx_streams {
        requires[format!("radio.tx.c{s}.stream")] = eq(json!(s));
        requires[format!("radio.tx.s{s}.sample_rate_hz")] = eq(json!(trial.rate));
        requires[format!("radio.tx.c{s}.frequency_hz")] = eq(json!(FREQ_HZ));
        requires[format!("radio.tx.c{s}.gain_db")] = eq(json!(0.0));
        requires[format!("radio.tx.c{s}.antenna")] = eq(json!("TX/RX"));
    }
    let mut schedule_json: Vec<Json> = bursts
        .iter()
        .map(|b| {
            json!({
                "at": { "clock": "radio", "offset_ticks": cell.at + cell.slots[b.slot] },
                "action": { "kind": "tx_burst", "target": serde_json::to_value(resource(&format!("radio/tx/s{}", b.stream))).unwrap(),
                    "waveform": waveforms[b.code].1, "repeat": false, "late_policy": "drop_and_flag", "metadata": {} }
            })
        })
        .collect();
    schedule_json.push(json!({
        "at": { "clock": "radio", "offset_ticks": cell.at - cell.pre },
        "action": { "kind": "command", "target": serde_json::to_value(output("rec0")).unwrap(), "ns": "sink", "verb": "capture", "params": { "sink.capture_samples": cell.len } }
    }));
    spec["schedule"] = Json::Array(schedule_json);

    let assembly = match try_assembly_on(&doc, bundle.clone(), inputs, |radio| radio, |authority| Box::new(authority)) {
        Ok(assembly) => assembly,
        Err(error) => return (assembly_verdict(&bundle, error), None),
    };
    let run = match Run::start_spec(&spec, &doc, assembly, Declared { end: Some(Expect::Any), ..Declared::default() }) {
        Ok(run) => run,
        Err(error) => return (Verdict::Fail(format!("R0 the Run did not start: {error:?}")), None),
    };
    let t0 = run.start_instant();
    let manifest = two::captured_all(run, 1);
    let lost_messages: Vec<String> = events_of_unchecked(&manifest, "ezsdr.DEVICE_LOST").iter().filter_map(|event| event.payload["message"].as_str().map(str::to_owned)).collect();
    let end = match &manifest.termination.reason {
        // R0: a stage that refused the Run (validate, prepare, arm) is a FAIL with its reason, whatever else was or was not read; a loss or an unlocked reference there is not (§4.2).
        Termination::Failed { stage: stage @ (Stage::Validate | Stage::Plan | Stage::Prepare | Stage::Arm), reason } => return (stage_verdict(stage, reason, real_loss(&lost_messages)), None),
        other => classify_end(other, &lost_messages),
    };
    let (Some(t0), Some(devices)) = (t0, manifest.section(&usrp(), "ezsdr.radio.uhd.device")) else {
        // A Run that ended on its own account without a start or its device section (a Module's failure, an abort) is no loss: R2, like any end that is not one.
        if let End::Other(text) = &end {
            return (Verdict::Fail(format!("R2 the Run ended {text}")), None);
        }
        return inconclusive(format!("the Run ended {:?} before it started receiving", manifest.termination.reason));
    };
    let t0 = t0.ticks_in(t0.domain()).expect("the start instant is on its own domain");

    // The capture: its first sample's root tick, and what could make it unusable.
    let own = ResourceId::parse("usrp/rx/s0").expect("a stream id");
    let clock = manifest.clocks.sample_clocks.iter().find(|record| record.stream() == Some(&own));
    let artifact = manifest.artifacts.iter().find(|(o, _)| o.as_str() == "rec0").and_then(|(_, list)| list.first());
    let mut capture_problems = Vec::new();
    let (mut first, mut samples) = (None, Vec::new());
    match artifact {
        None => capture_problems.push("no capture artifact was written".to_owned()),
        Some(artifact) => {
            let map = artifact.continuity.first();
            first = clock.zip(map).and_then(|(clock, map)| first_block_root_ticks(clock, map));
            samples = read_capture(artifact, 1).remove(0);
            if let Some(map) = map {
                if !map.gaps.is_empty() || !map.channel_gaps.is_empty() {
                    capture_problems.push("the capture has a gap".to_owned());
                } else if map.first.ticks_in(map.domain).ok() != Some(cell.at - cell.pre) {
                    capture_problems.push(format!("the capture starts at index {:?}, not the requested {}", map.first.ticks_in(map.domain), cell.at - cell.pre));
                }
            }
            if samples.len() != cell.len {
                capture_problems.push(format!("the capture holds {} samples, not {}", samples.len(), cell.len));
            }
            if first.is_none() {
                capture_problems.push("the capture has no first block on the stream's clock".to_owned());
            }
        }
    }
    let capture_problem = (!capture_problems.is_empty()).then(|| capture_problems.join("; "));
    let mut arrival = [[None; 3]; 2];
    let mut ambiguous = Vec::new();
    let mut levels = (f64::NAN, [f64::NAN; 2], [f64::NAN; 2], f64::NAN);
    if capture_problem.is_none() {
        let analysis = analyze(&samples, &cell, trial.mode, loop_samples);
        let base = first.expect("checked") as f64;
        arrival = analysis.k.map(|slots| slots.map(|k| k.map(|k| base + k * cell.step as f64)));
        ambiguous = analysis.ambiguous.clone();
        levels = (analysis.quiet_db, analysis.peak_db, analysis.cross_db, analysis.second_db);
    }
    let probe_problem = probes.iter().enumerate().find_map(|(i, probe)| probe.rows_complete().err().map(|e| format!("device {i}'s probe record is incomplete: {e}")));
    // The async section can be missing after an early end: a real loss leaves the acknowledgements unread (INCONCLUSIVE), any other end is a FAIL.
    let lost_end = matches!(end, End::Lost(_));
    let missing = Json::Array(Vec::new());
    let (async_rows, async_missing) = match manifest.section(&usrp(), "ezsdr.radio.uhd.async") {
        Some(rows) => (rows, None),
        None => (&missing, Some("the Provider's async section is missing")),
    };
    let reading = Reading {
        cell,
        mode: trial.mode,
        t0,
        end,
        capture_problem,
        probe_problem,
        rows_problem: rows_problem(&manifest).or_else(|| async_missing.filter(|_| lost_end).map(str::to_owned)),
        leaves: [LeafProbe::from_rows(&probes[0].rows()), LeafProbe::from_rows(&probes[1].rows())],
        acks: acks_of(async_rows),
        faults: fault_reasons(&manifest, async_rows).into_iter().chain(async_missing.filter(|_| !lost_end).map(str::to_owned)).collect(),
        arrival,
        ambiguous,
    };
    let (verdict, numbers) = judge(&reading, trial.cal.as_ref());
    let extra = json!({ "devices": devices.clone(), "levels": { "quiet_db": levels.0, "peak_db": levels.1, "cross_db": levels.2, "second_db": levels.3 } });
    (verdict, Some((reading, numbers, extra)))
}

fn fmt(value: Option<f64>) -> String {
    value.map_or("none".to_owned(), |v| format!("{v:.2}"))
}

/// The printed lines: `TX2 ...` (`TX2REF ...` in the reference mode) when the Run was read, then `VERDICT tx2 PASS|FAIL <reasons>|INCONCLUSIVE <reasons>` (`tx2ref`).
pub fn line(label: &str, trial: &Trial, read: Option<&(Reading, Numbers, Json)>, verdict: &Verdict) -> String {
    let (head, claim) = if trial.mode == Mode::Judge { ("TX2", "tx2") } else { ("TX2REF", "tx2ref") };
    let mut lines = Vec::new();
    if let Some((r, n, extra)) = read {
        let serials: Vec<String> = (0..2).map(|i| extra["devices"][i]["serial"].to_string()).collect();
        let time_check: Vec<String> = (0..2).map(|i| extra["devices"][i]["time_check"].to_string()).collect();
        let sends: Vec<String> =
            r.leaves.iter().map(|leaf| format!("{}/{}", leaf.sends.iter().filter(|s| s.class != "flush").count(), leaf.sends.iter().filter(|s| s.class == "flush").count())).collect();
        // A level the run did not measure is null in the JSON: `nan`, like the plain fields, so that a parser reads one number per entry.
        let list = |v: &Json| v.as_array().into_iter().flatten().map(|x| x.as_f64().map_or("nan".to_owned(), |x| format!("{x:.1}"))).collect::<Vec<_>>().join(",");
        let loops = |c: usize| format!("{},{},{}", fmt(n.loops[c][0]), fmt(n.loops[c][1]), fmt(n.loops[c][2]));
        let u = n.u.map_or("none".to_owned(), |(u, est, cal, cross)| format!("{u:.2}(est={est:.2},cal={cal:.2},cross={cross:.2})"));
        let ack: Vec<String> = n.ack_minus_end.iter().map(|(s, m)| format!("s{s}:{m}")).collect();
        lines.push(format!(
            "{head} {label} rate={} serials={} t0={} at={} step={} n={N} loops=A:{} B:{} delta0={} delta_alone={} delta_ports={} u={u} peak_db={} cross_db={} second_db={:.1} quiet_db={:.1} ack_minus_end={} sends={} faults={:?} time_check={} ended={:?}",
            trial.rate,
            serials.join(","),
            r.t0,
            r.cell.request(r.t0, 0),
            r.cell.step,
            loops(0),
            loops(1),
            fmt(n.delta0),
            fmt(n.delta_alone),
            fmt(n.delta_ports),
            list(&extra["levels"]["peak_db"]),
            list(&extra["levels"]["cross_db"]),
            extra["levels"]["second_db"].as_f64().unwrap_or(f64::NAN),
            extra["levels"]["quiet_db"].as_f64().unwrap_or(f64::NAN),
            ack.join(","),
            sends.join(","),
            r.faults,
            time_check.join(","),
            r.end
        ));
    }
    lines.push(match verdict {
        Verdict::Pass => format!("VERDICT {claim} PASS"),
        Verdict::Fail(reason) => format!("VERDICT {claim} FAIL {reason}"),
        Verdict::Inconclusive(reason) => format!("VERDICT {claim} INCONCLUSIVE {reason}"),
    });
    lines.join("\n")
}

/// The calibration from the four environment values (root ticks), all or none: `None` when none is set.
pub fn cal_from(ref_a: Option<&str>, h_a: Option<&str>, branch: Option<&str>, u_cal: Option<&str>) -> Result<Option<Cal>, String> {
    let parse = |name: &str, text: &str| text.trim().parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("{name} is a number of root ticks, not `{text}`"));
    match (ref_a, h_a, branch, u_cal) {
        (None, None, None, None) => Ok(None),
        (Some(a), Some(h), Some(b), Some(u)) => {
            let cal = Cal { ref_a: parse("EZSDR_TX2_REF_A", a)?, h_a: parse("EZSDR_TX2_REF_SPREAD", h)?, branch: parse("EZSDR_TX2_BRANCH", b)?, u_cal: parse("EZSDR_TX2_U_CAL", u)? };
            if cal.h_a < 0.0 || cal.u_cal < 0.0 {
                return Err("EZSDR_TX2_REF_SPREAD and EZSDR_TX2_U_CAL are not negative".to_owned());
            }
            Ok(Some(cal))
        }
        _ => Err("EZSDR_TX2_REF_A, EZSDR_TX2_REF_SPREAD, EZSDR_TX2_BRANCH and EZSDR_TX2_U_CAL are given together or not at all".to_owned()),
    }
}

/// The trial the environment asks for (`get` reads a variable): `EZSDR_TX2_ATTENUATOR_CONFIRMED=1` (the owner's check, before anything opens), `EZSDR_TX2_RATE`, `EZSDR_TX2_RX_GAIN_DB` (default 0) and, in
/// the judge mode, the four calibration values, which it refuses to start without. The reference mode ignores the calibration.
pub fn trial_from(mode: Mode, get: &dyn Fn(&str) -> Option<String>) -> Result<Trial, String> {
    if get("EZSDR_TX2_ATTENUATOR_CONFIRMED").as_deref() != Some("1") {
        return Err("TRANSMITS: set EZSDR_TX2_ATTENUATOR_CONFIRMED=1 only after the owner confirmed the pads in both TX paths and the common pad in front of device 0's RX2 (handoff §2)".to_owned());
    }
    let rate = parse_rate(get("EZSDR_TX2_RATE").as_deref())?;
    let rx_gain_db = match get("EZSDR_TX2_RX_GAIN_DB") {
        None => 0.0,
        Some(text) => text.trim().parse::<f64>().ok().filter(|gain| gain.is_finite()).ok_or_else(|| format!("EZSDR_TX2_RX_GAIN_DB is a number of dB, not `{text}`"))?,
    };
    let cal = match mode {
        Mode::Reference => None,
        Mode::Judge => Some(
            cal_from(get("EZSDR_TX2_REF_A").as_deref(), get("EZSDR_TX2_REF_SPREAD").as_deref(), get("EZSDR_TX2_BRANCH").as_deref(), get("EZSDR_TX2_U_CAL").as_deref())?
                .ok_or("the judge mode needs EZSDR_TX2_REF_A, EZSDR_TX2_REF_SPREAD, EZSDR_TX2_BRANCH and EZSDR_TX2_U_CAL from the reference runs")?,
        ),
    };
    Ok(Trial { mode, rate, rx_gain_db, cal })
}

/// `level_wave` and A's seed agree: the one definition of code A.
pub fn code_a_is_the_level_wave() -> bool {
    pn_code(SEED_A) == level_wave()
}
