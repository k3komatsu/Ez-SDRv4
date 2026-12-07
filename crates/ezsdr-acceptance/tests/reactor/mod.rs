//! Shared by `uhd_reactor.rs` (FakeDevice, default suite) and `hardware_reactor.rs` (an X310, GZ-8): the Mini Reactive Radio's carrier on one
//! USRP and the readings of its Manifest. The Run wrapper and the per-test watchdog are the radio-uhd tests' (`run.rs` takes `creation_limit`
//! and `infra` from this module's root).
#![allow(dead_code)]

#[path = "../../../ezsdr-radio-uhd/tests/common/watchdog.rs"]
pub mod watchdog;

#[path = "../../../ezsdr-radio-uhd/tests/common/run.rs"]
pub mod run;

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::support::{artifact, section};
use ezsdr_acceptance::{experiments, responder, rig};
use ezsdr_exec_native::Implementation;
use ezsdr_kernel::coordinator::Assembly;
use ezsdr_kernel::event::{EventKind, EventSource};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::run::Termination;
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::stream::BurstRecord;
use ezsdr_kernel::time::TimePoint;
use ezsdr_radio::payloads::TimeErrorPayload;
use ezsdr_radio_uhd::profile::DEVICE_LEAD_NS;
use ezsdr_radio_uhd::{Device, FakeConfig, FakeDevice};
use run::{Declared, Run};
use serde_json::{Value as Json, json};
use watchdog::infra::{creation_limit, infra, rig_delay};

/// Root ticks per millisecond: the X310's 200 MHz master clock (UR-7).
pub const MS: i64 = 200_000;
pub const RATE_HZ: f64 = 1.0e6;
/// The PING starts this many transmit samples after T0 and lasts `PING_SAMPLES`; the PONG is `PONG_SAMPLES` long. At 1 MS/s a sample is a microsecond.
pub const PING_AT: i64 = 10_000;
pub const PING_SAMPLES: usize = 1_000;
pub const PONG_SAMPLES: usize = 500;
/// The long case's turnaround, from the PING's first received sample to the PONG's target. The bench fixes the real values (B10); this one is generous on a FakeDevice.
pub const TURNAROUND_NS: i64 = 20_000_000;
/// The short case's turnaround: half the device lead, so the target is inside it at the Provider's receipt whatever the host did (the receipt cannot precede the onset's arrival).
pub const SHORT_TURNAROUND_NS: i64 = DEVICE_LEAD_NS / 2;
/// What the responder's reaction (receive delivery, one data-thread pass) is bounded by, in ns: INFERRED until the bench measures it (B10). The turnaround must exceed it and the device lead.
pub const REACTION_BOUND_NS: i64 = 10_000_000;
/// The FakeDevice tests' turnaround: the PONG's target is 120 ms after the received onset, 100 ms more than the responder's reaction bound and the device lead need, and the Run's `Stop` comes 100 ms after
/// that target (`TAIL_SAMPLES`). The FakeDevice's manual clock does not wait for the Kernel's data thread (`host.rs`, M6), so a correct responder fails these tests only if that thread is starved for about
/// 100 ms or more, the same residual every FakeDevice end-to-end test of `uhd.rs` carries; no test here classifies an absent prerequisite as infrastructure.
pub const FAKE_TURNAROUND_NS: i64 = 120_000_000;
/// Samples after the PONG's target, then the Run ends by its scheduled `Stop` (two thousand of them after the capture's end): the PONG's return and the capture are inside it. 100 ms at 1 MS/s.
const TAIL_SAMPLES: i64 = 100_000;
/// The loopback delay of the FakeDevice, in samples: the received PING is not on the scheduled PING nor on a block start, as on an X310 (about 44 samples), so a responder that dates its answer from the
/// schedule or from the block start fails.
pub const FAKE_DELAY_SAMPLES: i64 = 37;

/// Whole samples in `ns` at the Run's rate, rounded up (the responder's own rescale).
pub fn samples_of(ns: i64) -> i64 {
    (ns * RATE_HZ as i64 + 999_999_999) / 1_000_000_000
}

/// The transmit sample the Run ends at, for a turnaround: the PING, the turnaround, and `TAIL_SAMPLES`.
pub fn stop_at(turnaround_ns: i64) -> i64 {
    PING_AT + samples_of(turnaround_ns) + TAIL_SAMPLES
}

pub fn fake() -> Arc<dyn Device> {
    watchdog::watch();
    Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, loopback_delay_samples: FAKE_DELAY_SAMPLES, ..FakeConfig::default() }))
}

pub fn envelope() -> Json {
    json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 999_000_000.0, "hi_hz": 1_001_000_000.0 }], "max_gain_db": 0.0, "tx_enabled": [true] } })
}

pub struct Carrier {
    pub spec: Json,
    pub profile: Json,
    pub inputs: BTreeMap<ezsdr_kernel::hash::ContentHash, Vec<u8>>,
}

pub fn set_param(spec: &mut Json, component: &str, key: &str, value: Json) {
    let params = spec["graph"]["components"][component]["params"].as_array_mut().unwrap();
    params.iter_mut().find(|param| param["key"] == key).unwrap_or_else(|| panic!("no parameter {key}"))["default"] = value;
}

/// The two waveforms' amplitudes, the responder's threshold (a power at the receiver) and the tones' start phase in radians (`tone`).
#[derive(Clone, Copy)]
pub struct Levels {
    pub ping: f32,
    pub pong: f32,
    pub threshold: f64,
    pub phase: f32,
}

/// `len` samples of a complex tone at +fs/8 with amplitude `amplitude`, sample `k` at the angle `k * 45` degrees plus `phase` (constant power `amplitude^2` while no component is over full scale, which
/// saturates, RM-13). Not a constant: the X310's receive DC-offset correction (on by default) answers the end of a constant waveform with a decaying tail of its opposite, which a power threshold reads as
/// energy (P10-B10, bench 2026-12-07); a tone has no DC to unlearn, whatever its phase.
pub fn tone(amplitude: f32, len: usize, phase: f32) -> Vec<(f32, f32)> {
    (0..len).map(|k| (std::f32::consts::FRAC_PI_4 * (k % 8) as f32 + phase).sin_cos()).map(|(sin, cos)| (amplitude * cos, amplitude * sin)).collect()
}

/// The FakeDevice's. Its idle receive ramp is the wrapping `i16` code (`fake_ramp_at`), so its power reaches 1.00006 (`D(-32768)` on `re`), and a component cannot exceed full scale (RM-13): the threshold has to
/// sit over the ramp's 1.00006 and under the PING's power on every PING sample, so the PING's power is constant and its largest component is at full scale. A tone starting at 22.5 degrees
/// has components `A cos` and `A sin` of the angles 22.5, 67.5, 112.5, ... degrees, the largest `0.924 A`: at `A` = 1.08 that is 0.998 and the power is 1.166 on every sample (a phase of 0 or 45 degrees
/// has samples with one component only, clipped at power 1.0, which the ramp's peak cannot be told from). The PONG keeps half the amplitude (0.54, power 0.29, under the threshold); the threshold is 1.085, a
/// power between the ramp's peak (1.00006) and the PING's.
pub const FAKE_LEVELS: Levels = Levels { ping: 1.08, pong: 0.54, threshold: 1.085, phase: std::f32::consts::FRAC_PI_8 };

/// The Mini Reactive Radio on one USRP: `radio` pings itself (the FakeDevice's loopback returns the transmit stream on the receive stream) and the responder on the native Executor answers
/// each PING with a PONG `turnaround_ns` after its first received sample. The Run ends by a scheduled `Stop` at `stop_at(turnaround_ns)` samples, so it `Completed`s.
pub fn carrier(temp: &rig::TempDir, late_policy: &str, turnaround_ns: i64) -> Carrier {
    carrier_at(temp, late_policy, turnaround_ns, FAKE_LEVELS)
}

pub fn carrier_at(temp: &rig::TempDir, late_policy: &str, turnaround_ns: i64, levels: Levels) -> Carrier {
    let ping = experiments::waveform_of(&tone(levels.ping, PING_SAMPLES, levels.phase));
    let (pong_bytes, mut pong_ref) = experiments::waveform_of(&tone(levels.pong, PONG_SAMPLES, levels.phase));
    pong_ref.id = Ident::parse("pong").unwrap();
    let hash = responder::impl_hash();
    let mut spec = experiments::ping_pong("radio", "radio", RATE_HZ, &ping.1, &pong_ref, PING_AT, turnaround_ns, late_policy, stop_at(turnaround_ns) - 2_000, (responder::IMPL_ID, &hash));
    set_param(&mut spec, "responder", "ext.ezsdr.exec.native.ping.threshold", json!(levels.threshold));
    spec["schedule"].as_array_mut().unwrap().push(json!({ "at": { "clock": "radio", "offset_ticks": stop_at(turnaround_ns) }, "action": { "kind": "stop" } }));
    let mut profile = rig::uhd_profile(&temp.0, false, envelope());
    profile["bindings"]["exec"] = json!({ "module": { "id": "ezsdr.exec.native", "version": { "major": 1, "minor": 0, "patch": 0 } }, "selector": {} });
    let link = profile["placements"]["links"][0]["link"].clone();
    profile["placements"]["islands"] = json!([{ "id": { "node": 0, "local": 0 }, "executor": "exec", "components": [{ "component": "responder", "memory_domain": { "node": 0, "local": 0 } }] }]);
    profile["placements"]["links"].as_array_mut().unwrap().push(json!({ "link": link, "from": { "component": "radio", "port": "rx0" }, "to": { "component": "responder", "port": "rx" } }));
    Carrier { spec, profile, inputs: BTreeMap::from([(ping.1.hash.clone(), ping.0), (pong_ref.hash.clone(), pong_bytes)]) }
}

/// The responder's descriptor declares `budget_ns` (host.monotonic), as `reactor_budget.rs` writes it.
pub fn budgeted(mut carrier: Carrier, component: &str, budget_ns: i64) -> Carrier {
    carrier.spec["graph"]["components"][component]["timing"] = json!({ "budget": { "duration": { "domain": ClockDomainId::HOST_MONOTONIC, "ticks": budget_ns } } });
    carrier
}

/// Adds a component `id` of the implementation `implementation` (no ports, no parameters) to the Island, with a budget when `budget_ns` is given.
pub fn with_stub(mut carrier: Carrier, id: &str, implementation: &Implementation, budget_ns: Option<i64>) -> Carrier {
    let mut component = json!({
        "id": id, "kind": "reactor", "ports": [], "params": [], "timing": {},
        "requires": { "executor_kind": "ezsdr.exec.native" },
        "impl": { "kind": "ezsdr.impl.native", "id": implementation.id, "hash": implementation.hash }
    });
    if let Some(ns) = budget_ns {
        component["timing"] = json!({ "budget": { "duration": { "domain": ClockDomainId::HOST_MONOTONIC, "ticks": ns } } });
    }
    carrier.spec["graph"]["components"][id] = component;
    carrier.profile["placements"]["islands"][0]["components"].as_array_mut().unwrap().push(json!({ "component": id, "memory_domain": { "node": 0, "local": 0 } }));
    carrier
}

pub fn assemble(carrier: &Carrier, implementations: Vec<Implementation>) -> Assembly {
    let device = fake();
    let open: ezsdr_server::OpenDevice = Arc::new(move |_: &str| Ok(device.clone()));
    ezsdr_server::assemble(&carrier.profile, carrier.inputs.clone(), implementations, Some(&open), None, None).expect("a valid profile")
}

pub fn start(carrier: &Carrier, assembly: Assembly) -> Run {
    Run::start_spec(&carrier.spec, &carrier.profile, assembly, Declared::default()).expect("Spec Run starts")
}

/// Runs to the scheduled `Stop` (or 600 ms of device time at most) and finishes; also returns the Run's primary root.
pub fn finish(mut run: Run) -> (Manifest, ClockDomainId) {
    let t0 = run.start_instant().expect("a start instant");
    let root = t0.domain();
    let _ = run.run_until_end(TimePoint::new(root, t0.ticks_in(root).unwrap() + 600 * MS));
    (run.finish(), root)
}

pub fn run_of(carrier: &Carrier, implementations: Vec<Implementation>) -> (Manifest, ClockDomainId) {
    finish(start(carrier, assemble(carrier, implementations)))
}

pub fn bursts(manifest: &Manifest) -> Vec<BurstRecord> {
    serde_json::from_value(section(manifest, "usrp", "ezsdr.radio.uhd.bursts").clone()).unwrap()
}

pub fn time_errors(manifest: &Manifest) -> Vec<TimeErrorPayload> {
    crate::support::delivered_of(manifest, ezsdr_radio::kinds::TIME_ERROR).iter().map(|event| serde_json::from_value(event.payload.clone()).unwrap()).collect()
}

/// `point` in root ticks, through the Manifest's SampleClock records (TM-13a).
pub fn root_ticks(manifest: &Manifest, point: TimePoint) -> i128 {
    let clock = manifest.clocks.sample_clocks.iter().find(|record| record.domain == point.domain()).expect("a SampleClock of the Run");
    assert_eq!(clock.root_ticks_per_tick.den(), 1, "a whole number of root ticks a sample");
    i128::from(clock.origin.ticks_in(clock.origin.domain()).unwrap()) + i128::from(point.ticks_in(point.domain()).unwrap()) * i128::from(clock.root_ticks_per_tick.num())
}

/// The PONG's target in the receive SampleClock: the PING's received onset plus the turnaround, rounded up to a whole sample, as the responder computes it. The same function the X310's B10 uses.
pub fn pong_expectation(onset: i64, turnaround_ns: i64, rate_hz: i64) -> i64 {
    onset + (turnaround_ns * rate_hz + 999_999_999) / 1_000_000_000
}

/// The first capture sample louder than `threshold`: the PING's received onset, as a receive-clock point. The capture must have no gap, so the index is a time. `Err("INCONCLUSIVE: ...")` when no sample is
/// that loud (the PING did not come back, or came back under the threshold): a level problem, not a verdict on the responder.
pub fn try_received_onset(manifest: &Manifest, threshold: f64) -> Result<TimePoint, String> {
    let capture = artifact(manifest, "rec", 0);
    let map = &capture.continuity[0];
    assert!(map.gaps.is_empty() && map.channel_gaps.is_empty(), "the capture has a gap, so an index is not a time: {:?}", map.gaps);
    let index = find_onset(&rig::read_capture(capture, 1).remove(0), threshold)?;
    Ok(TimePoint::new(map.first.domain(), map.first.ticks_in(map.first.domain()).unwrap() + index as i64))
}

/// The index of the first sample over `threshold` in power, or `Err("INCONCLUSIVE: ...")`.
pub fn find_onset(samples: &[(f32, f32)], threshold: f64) -> Result<usize, String> {
    let power = |(re, im): &(f32, f32)| f64::from(*re).powi(2) + f64::from(*im).powi(2);
    samples.iter().position(|sample| power(sample) > threshold).ok_or_else(|| {
        let loudest = samples.iter().map(power).fold(0.0, f64::max);
        format!("INCONCLUSIVE: no capture sample is over the responder's threshold {threshold:e} (the loudest is {loudest:e}): the PING was not received at that level")
    })
}

pub fn received_onset(manifest: &Manifest, threshold: f64) -> TimePoint {
    try_received_onset(manifest, threshold).expect("the capture holds the PING")
}

/// The PONG's record: the second burst, after the PING's. Returns the target it asked for, in root ticks (`requested_target` when the late policy moved it).
pub fn pong_asked_root(manifest: &Manifest) -> i128 {
    let records = bursts(manifest);
    assert_eq!(records.len(), 2, "one PING and one PONG: {records:?}");
    assert_eq!((records[0].samples, records[1].samples), (PING_SAMPLES as u64, PONG_SAMPLES as u64), "{records:?}");
    root_ticks(manifest, records[1].requested_target.unwrap_or(records[1].target))
}

/// The responder asked for the PONG at exactly the received onset plus the turnaround (`requested_target`, or `target` when the late policy did not move it), from the booking records: the booking's own
/// arithmetic, independent of any RF tolerance. `threshold` is the responder's (what the onset is read with).
pub fn assert_pong_asked_at_the_expected_instant(manifest: &Manifest, turnaround_ns: i64, threshold: f64) {
    let onset = received_onset(manifest, threshold);
    let expected = TimePoint::new(onset.domain(), pong_expectation(onset.ticks_in(onset.domain()).unwrap(), turnaround_ns, RATE_HZ as i64));
    let errors = time_errors(manifest);
    assert_eq!(pong_asked_root(manifest), root_ticks(manifest, expected), "the PONG is asked for at the received onset plus the turnaround; TIME_ERRORs: {errors:?}");
}

/// The PONG is answered at the received onset plus the turnaround AND booked there: its booked `target` is what the responder asked for, not a target the late policy moved. With the FakeDevice tests'
/// slack (`FAKE_TURNAROUND_NS`) a moved booking is a failure of the code under test, not a host effect, so it fails like any other assertion.
pub fn assert_pong_answers_the_received_onset(manifest: &Manifest, turnaround_ns: i64) {
    assert_pong_asked_at_the_expected_instant(manifest, turnaround_ns, FAKE_LEVELS.threshold);
    let onset = received_onset(manifest, FAKE_LEVELS.threshold);
    let expected = TimePoint::new(onset.domain(), pong_expectation(onset.ticks_in(onset.domain()).unwrap(), turnaround_ns, RATE_HZ as i64));
    let records = bursts(manifest);
    assert!(records[1].requested_target.is_none() && records[1].late_by.is_none(), "the PONG's booking was moved by its late policy: {:?}", records[1]);
    assert_eq!(root_ticks(manifest, records[1].target), root_ticks(manifest, expected), "the PONG is booked at its target: {:?}", records[1]);
}

pub fn completed(manifest: &Manifest) {
    assert_eq!(manifest.termination.reason, Termination::Completed {}, "{:?}", manifest.termination);
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
}

pub fn miss_kind() -> EventKind {
    EventKind::parse(EventKind::PROCESSOR_DEADLINE_MISS).unwrap()
}

/// The counter row of `component`'s deadline misses.
pub fn miss_row<'a>(manifest: &'a Manifest, component: &str) -> &'a ezsdr_kernel::event::CounterRow {
    manifest
        .events
        .counters
        .iter()
        .find(|row| row.kind == miss_kind() && matches!(&row.source, EventSource::Component { component: c, .. } if c.as_str() == component))
        .unwrap_or_else(|| panic!("no PROCESSOR_DEADLINE_MISS row for {component}: {:?}", manifest.events.counters))
}

// ---------------------------------------------------------------- the loopback verdict (B10), used by the FakeDevice's rehearsal and by the X310's test

/// The bench's tolerance on where the PONG's energy begins against its target plus the loopback delay, in samples: INFERRED until the bench records the spread.
pub const PONG_TOLERANCE_SAMPLES: i64 = 4;
/// The moving mean's length, in samples, that finds the PONG's energy: short, so that its edge is found to within the tolerance.
const MEAN_WINDOW: usize = 8;
/// The capture's first samples are the stream-start transient: the noise is read after them, and only well before the PING.
const NOISE_SKIP: usize = 2_000;
const NOISE_GUARD: usize = 100;
/// The PONG's energy is sustained when at least this fraction of the moving means across its length are over the threshold (one strong sample is not a PONG).
const SUSTAINED_FRACTION: f64 = 0.8;

/// What one Run's capture says about the answer (all powers are means of re^2 + im^2 at the receiver).
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// The loopback delay in samples: the PING's received onset against its booked target.
    pub delay: i64,
    pub noise: f64,
    pub ping_power: f64,
    /// The PONG's power, measured from the energy onset on.
    pub pong_power: f64,
    /// Capture index where the PONG's energy begins, and where its booking asked it to (before the delay).
    pub pong_onset: i64,
    pub pong_target: i64,
}

impl Reading {
    /// The PONG's energy onset against its target plus the loopback delay, in samples.
    pub fn timing_error(&self) -> i64 {
        self.pong_onset - (self.pong_target + self.delay)
    }

    pub fn on_target(&self) -> bool {
        self.timing_error().abs() <= PONG_TOLERANCE_SAMPLES
    }
}

fn power_at(capture: &[(f32, f32)], k: usize) -> f64 {
    f64::from(capture[k].0).powi(2) + f64::from(capture[k].1).powi(2)
}

/// The mean power of `capture[from..to]`.
pub fn mean_power(capture: &[(f32, f32)], from: usize, to: usize) -> f64 {
    (from..to).map(|k| power_at(capture, k)).sum::<f64>() / (to - from) as f64
}

/// Reads a capture whose PING's onset is at `onset` (a sample index): the noise before it, the PING's power, and where the PONG's energy begins, found by a short moving mean against a threshold half-way
/// between the noise and the PONG's power as the PING's measured power predicts it (`amps` are the two waveforms' amplitudes). `Err("INCONCLUSIVE: ...")` when the PING or the PONG cannot be told from the
/// noise, before any timing is judged: a level problem is not a verdict on the responder.
pub fn analyse(capture: &[(f32, f32)], onset: usize, pong_target: i64, delay: i64, amps: (f32, f32)) -> Result<Reading, String> {
    let inconclusive = |why: String| Err(format!("INCONCLUSIVE: {why}"));
    if onset < NOISE_SKIP + NOISE_GUARD + 1 || onset + PING_SAMPLES + MEAN_WINDOW >= capture.len() {
        return inconclusive(format!("the PING's onset {onset} leaves no quiet window before it or no capture after it (capture of {})", capture.len()));
    }
    let noise = mean_power(capture, NOISE_SKIP, onset - NOISE_GUARD);
    let ping_power = mean_power(capture, onset + 50, onset + PING_SAMPLES - 50);
    let ping_net = ping_power - noise;
    if ping_net < 10.0 * noise {
        return inconclusive(format!("the PING is not 10 times the noise ({ping_power:e} against {noise:e}); check the loopback and the gains"));
    }
    let pong_expected = ping_net * (f64::from(amps.1) / f64::from(amps.0)).powi(2);
    if pong_expected < 4.0 * noise {
        return inconclusive(format!("the PONG would be under 4 times the noise ({pong_expected:e} predicted from the PING against {noise:e}); raise the PONG or the loop's level"));
    }
    let threshold = noise + 0.5 * pong_expected;
    // The first sample where the mean of the window ending there crosses the threshold has `MEAN_WINDOW / 2 + 1` PONG samples in it.
    let crossing = (onset + PING_SAMPLES + MEAN_WINDOW..capture.len()).find(|&k| mean_power(capture, k + 1 - MEAN_WINDOW, k + 1) > threshold);
    let Some(crossing) = crossing else {
        return inconclusive(format!("no PONG energy after the PING (threshold {threshold:e}, noise {noise:e})"));
    };
    let pong_onset = crossing as i64 - (MEAN_WINDOW / 2) as i64;
    let from = pong_onset as usize + MEAN_WINDOW;
    let to = (pong_onset as usize + PONG_SAMPLES).saturating_sub(MEAN_WINDOW);
    if to <= from || to > capture.len() {
        return inconclusive(format!("the capture ends inside the PONG (onset {pong_onset}, capture of {})", capture.len()));
    }
    let over = (from..to).filter(|&k| mean_power(capture, k + 1 - MEAN_WINDOW, k + 1) > threshold).count();
    if (over as f64) < SUSTAINED_FRACTION * (to - from) as f64 {
        return inconclusive(format!(
            "the PONG's energy is not sustained: {over} of {} moving means across its length are over the threshold {threshold:e} (at least {SUSTAINED_FRACTION} needed)",
            to - from
        ));
    }
    Ok(Reading { delay, noise, ping_power, pong_power: mean_power(capture, from, to), pong_onset, pong_target })
}

/// The FakeDevice's receive sample where nothing is transmitted (`FakeDevice::sample_at`, UR-33): the sample count modulo 65 536 as a wrapping `i16` code on `re`, from a phase the device's clock sets, read
/// back through `D` (the cf32 view). The same expression as `FakeDevice::sample_at`'s (private there) and `c7_rf.rs`'s ramp; `cf32_from_iq` is the Module's own `D`.
pub fn fake_ramp_at(count: i64) -> (f32, f32) {
    let [re, im] = ezsdr_radio_uhd::device::cf32_from_iq([count.rem_euclid(65_536) as u16 as i16, 0]);
    (re, im)
}

/// Replaces the FakeDevice's ramp in `capture` by quiet, and nothing else. The capture starts with a few zero samples (the stream's start), then the ramp of `FakeDevice::sample_at`; its phase is read off
/// the first sample that is not zero, and exactly the samples equal to it are replaced, so that a transmitted sample (an edge that is early or late included) stays as it was received. A sample that is
/// neither ramp nor within 16 samples of an echo `(start, length)` panics: the ramp model does not describe the capture.
pub fn mask_fake_ramp(capture: &mut [(f32, f32)], echoes: &[(i64, i64)]) {
    let start = capture.iter().position(|sample| *sample != (0.0, 0.0)).expect("the capture is not all zero");
    // The first non-zero sample is `D` of a ramp code (mod 65 536): `Q` of it is that code.
    let phase = i64::from(ezsdr_hostmem::quantize(capture[start].0)) - start as i64;
    assert!(echoes.iter().all(|(echo, _)| *echo > start as i64 + 100), "the first echo {echoes:?} is not after the stream's start {start}");
    for (k, sample) in capture.iter_mut().enumerate() {
        if k < start || *sample == fake_ramp_at(k as i64 + phase) {
            *sample = (0.01, 0.0);
        } else {
            let near = echoes.iter().any(|(echo, len)| (echo - 16..echo + len + 16).contains(&(k as i64)));
            assert!(near, "the FakeDevice's ramp model does not describe capture sample {k} ({sample:?}), outside the echoes {echoes:?} (phase {phase}, stream start {start})");
        }
    }
}

/// What `measure` reads of a Run: the capture, where its first sample is in the primary root's ticks, the root ticks of a sample, and the booked bursts' targets (root ticks) and lengths.
pub struct Observed {
    pub capture: Vec<(f32, f32)>,
    pub first_root: i128,
    pub per_sample: i128,
    pub bursts: Vec<(i128, u64)>,
}

/// The capture's verdict from what a Run observed: the PING's onset (the first sample over `levels.threshold`), the loopback delay against the PING's booked target, the PONG's expected target (the
/// received onset plus the turnaround, the responder's own rule) and `analyse`. Panics (a FAIL of the responder) when the radio does not hold exactly the PING and the PONG; returns
/// `Err("INCONCLUSIVE: ...")` for a level problem. `fake_ramp` is for the FakeDevice (`mask_fake_ramp`): its receive path is a ramp where nothing is transmitted, not noise.
pub fn measure_observed(observed: Observed, turnaround_ns: i64, levels: Levels, fake_ramp: bool) -> Result<Reading, String> {
    let mut capture = observed.capture;
    let onset_index = find_onset(&capture, levels.threshold)?;
    assert_eq!(observed.bursts.len(), 2, "one PING and one PONG: {:?}", observed.bursts);
    let to_index = |root: i128| i64::try_from((root - observed.first_root) / observed.per_sample).unwrap();
    let delay = onset_index as i64 - to_index(observed.bursts[0].0);
    if fake_ramp {
        let echoes: Vec<(i64, i64)> = observed.bursts.iter().map(|(target, samples)| (to_index(*target) + delay, *samples as i64)).collect();
        mask_fake_ramp(&mut capture, &echoes);
    }
    let target = pong_expectation(onset_index as i64, turnaround_ns, RATE_HZ as i64);
    analyse(&capture, onset_index, target, delay, (levels.ping, levels.pong))
}

/// `measure_observed` on a finished Run's Manifest.
pub fn measure(manifest: &Manifest, turnaround_ns: i64, levels: Levels, fake_ramp: bool) -> Result<Reading, String> {
    let onset = try_received_onset(manifest, levels.threshold)?;
    let domain = onset.domain();
    let first = artifact(manifest, "rec", 0).continuity[0].first;
    let observed = Observed {
        capture: rig::read_capture(artifact(manifest, "rec", 0), 1).remove(0),
        first_root: root_ticks(manifest, first),
        per_sample: i128::from(manifest.clocks.sample_clocks.iter().find(|record| record.domain == domain).unwrap().root_ticks_per_tick.num()),
        bursts: bursts(manifest).iter().map(|record| (root_ticks(manifest, record.target), record.samples)).collect(),
    };
    measure_observed(observed, turnaround_ns, levels, fake_ramp)
}
