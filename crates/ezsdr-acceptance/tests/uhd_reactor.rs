//! Phase 10 stage B on the FakeDevice (plan/phase10/00-overview.md P10-2, P10-4): the Phase 5
//! responder on the native Executor in the device-paced classes, with a UHD radio that is also
//! the Authority and answers its own PING through the FakeDevice's loopback. The same Run on an
//! X310 is B10 (`hardware_reactor.rs`, `#[ignore]`).
//!
//! The FakeDevice answers a receive that has no transmit under it with a ramp of power up to
//! 1.00006 (`FakeDevice::sample_at`), so the PING here is louder than any ramp sample (`FAKE_LEVELS`:
//! amplitude 1.08, power 1.166, both components within full scale) and the responder's threshold
//! lies above the ramp; the PONG, of power 0.29, is below the threshold and is not answered.

mod reactor;
mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ezsdr_acceptance::{responder, rig};
use ezsdr_exec_native::{Component, ComponentContext, Implementation, Params};
use ezsdr_kernel::coordinator::lock_record::{self, Held};
use ezsdr_kernel::event::{Action, EventSource};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::module_api::{Authority, AuthorityDescriptor, ModuleError, StepOutcome, StopMode};
use ezsdr_kernel::time::{ClockRelation, ScheduleHandle, TimeAuthority, TimeError, TimePoint};
use ezsdr_radio::payloads::TimeErrorOutcome;
use ezsdr_radio_uhd::profile::DEVICE_LEAD_NS;
use reactor::*;
use serde_json::json;
use support::artifact;

#[test]
fn uhd_b10_pong_expectation_rounds_up_to_a_whole_sample() {
    assert_eq!(pong_expectation(100, 20_000_000, 1_000_000), 20_100, "an exact turnaround is exact");
    assert_eq!(pong_expectation(100, 1_500, 1_000_000), 102, "1.5 samples round up to two, as the responder rounds an inexact rescale");
    assert_eq!(pong_expectation(0, 2_000, 1_000_000), 2, "exactly two samples is not three");
}

/// The rule the bench's values obey: a turnaround leaves the responder's reaction and the Provider's device lead before the target, and a short one lies inside the lead.
fn turnaround_respects_the_lead(turnaround_ns: i64, reaction_ns: i64, lead_ns: i64) -> bool {
    turnaround_ns >= reaction_ns + lead_ns
}

#[test]
fn uhd_b10_the_turnaround_constants_respect_the_device_lead() {
    // Rehearsed without hardware (AGENTS §9): a change of the Provider's lead or of a constant turns this red. The rule's own boundary first, then the constants through it; the Provider's exact
    // boundary is B10-P (`ezsdr-radio-uhd`'s `b10.rs`), the dropped short case is B1c, the long case B1.
    assert!(turnaround_respects_the_lead(12, 10, 2) && !turnaround_respects_the_lead(11, 10, 2));
    assert!(turnaround_respects_the_lead(TURNAROUND_NS, REACTION_BOUND_NS, DEVICE_LEAD_NS), "{TURNAROUND_NS} < {REACTION_BOUND_NS} + {DEVICE_LEAD_NS}");
    assert!(turnaround_respects_the_lead(FAKE_TURNAROUND_NS, REACTION_BOUND_NS + 100_000_000, DEVICE_LEAD_NS), "the FakeDevice tests' turnaround leaves 100 ms over the reaction bound and the lead");
    assert!(!turnaround_respects_the_lead(SHORT_TURNAROUND_NS, 0, DEVICE_LEAD_NS), "the short case is inside the device lead");
}

/// A capture of `len` samples of constant noise power 1e-4, a PING of amplitude `amps.0` from `onset`, and a PONG of amplitude `amps.1` from `pong_at`.
fn synthetic(len: usize, onset: usize, pong_at: usize, amps: (f32, f32)) -> Vec<(f32, f32)> {
    let mut capture = vec![(0.01_f32, 0.0_f32); len];
    capture[onset..onset + PING_SAMPLES].fill((amps.0, 0.0));
    capture[pong_at..pong_at + PONG_SAMPLES].fill((0.0, amps.1));
    capture
}

#[test]
fn uhd_b10_the_ping_and_pong_are_tones_with_no_dc_and_their_amplitude_s_power() {
    // P10-B10 (bench 2026-12-07): a constant waveform leaves the X310's DC-offset correction a tail that the verdict reads as energy; the tone at +fs/8 has a zero mean over every 8 samples and the
    // constant power the responder's threshold and `analyse` assume.
    let wave = reactor::tone(0.5, 1_000, 0.0);
    assert_eq!(wave.len(), 1_000);
    assert!(wave.iter().all(|(re, im)| ((re * re + im * im) - 0.25).abs() < 1e-6), "{:?}", &wave[..8]);
    for block in wave.chunks_exact(8) {
        let (re, im) = block.iter().fold((0.0_f32, 0.0_f32), |(a, b), (re, im)| (a + re, b + im));
        assert!(re.abs() < 1e-5 && im.abs() < 1e-5, "a DC component {re} {im}");
    }
    assert!(wave[2].1 > 0.49, "+fs/8: the phase advances by pi/4 a sample: {:?}", &wave[..3]);
    // The FakeDevice's start phase (22.5 degrees): the same constant power and no DC, and no sample has a lone component, so the power over the idle ramp's peak (1.00006) holds on every sample, the first included.
    let shifted = reactor::tone(FAKE_LEVELS.ping, 1_000, FAKE_LEVELS.phase);
    let power = f64::from(FAKE_LEVELS.ping).powi(2);
    assert!(shifted.iter().all(|(re, im)| (f64::from(re * re + im * im) - power).abs() < 1e-5 && re.abs() <= 1.0 && im.abs() <= 1.0), "{:?}", &shifted[..8]);
    assert!(
        FAKE_LEVELS.threshold > 1.0001 && FAKE_LEVELS.threshold < power && f64::from(FAKE_LEVELS.pong).powi(2) < FAKE_LEVELS.threshold,
        "the threshold is over the ramp's peak, under the PING's power and over the PONG's"
    );
    for block in shifted.chunks_exact(8) {
        let (re, im) = block.iter().fold((0.0_f32, 0.0_f32), |(a, b), (re, im)| (a + re, b + im));
        assert!(re.abs() < 1e-5 && im.abs() < 1e-5, "a DC component {re} {im}");
    }
}

#[test]
fn uhd_b10_the_verdict_accepts_the_tolerance_and_refuses_one_sample_beyond() {
    // The X310's timing boundary, rehearsed on synthetic captures (AGENTS §9): the PONG's energy at the tolerance from its target plus the delay is on target, one sample further is not, both ways.
    let (onset, target, delay) = (10_000_usize, 30_000_i64, 44_i64);
    for error in [-PONG_TOLERANCE_SAMPLES - 1, -PONG_TOLERANCE_SAMPLES, 0, PONG_TOLERANCE_SAMPLES, PONG_TOLERANCE_SAMPLES + 1] {
        let capture = synthetic(34_000, onset, usize::try_from(target + delay + error).unwrap(), (0.5, 0.1));
        let reading = analyse(&capture, onset, target, delay, (0.5, 0.1)).unwrap();
        assert_eq!(reading.timing_error(), error, "{reading:?}");
        assert_eq!(reading.on_target(), error.abs() <= PONG_TOLERANCE_SAMPLES, "error {error}: {reading:?}");
        assert!((reading.pong_power - 0.01).abs() < 1e-4, "{reading:?}");
    }
}

#[test]
fn uhd_b10_the_verdict_is_inconclusive_when_the_ping_or_the_pong_cannot_be_told_from_the_noise() {
    let (onset, target, delay) = (10_000_usize, 30_000_i64, 44_i64);
    let pong_at = usize::try_from(target + delay).unwrap();
    // A PING as quiet as the noise, a PONG far under the noise, and no PONG at all: each is `INCONCLUSIVE`, never a timing verdict.
    for (what, capture, amps) in [
        ("no PING", synthetic(34_000, onset, pong_at, (0.01, 0.001)), (0.01, 0.001)),
        ("a PONG under the noise", synthetic(34_000, onset, pong_at, (0.5, 0.001)), (0.5, 0.001)),
        ("no PONG", vec![(0.01, 0.0); 34_000].into_iter().enumerate().map(|(k, s)| if (onset..onset + PING_SAMPLES).contains(&k) { (0.5, 0.0) } else { s }).collect(), (0.5, 0.1)),
    ] {
        let verdict = analyse(&capture, onset, target, delay, amps);
        assert!(verdict.as_ref().is_err_and(|why| why.starts_with("INCONCLUSIVE")), "{what}: {verdict:?}");
    }
    // One strong sample where the PONG should begin, and noise after it: the moving mean crosses the threshold, but the energy is not sustained over the PONG's length.
    let mut spike = vec![(0.01_f32, 0.0_f32); 34_000];
    spike[onset..onset + PING_SAMPLES].fill((0.5, 0.0));
    spike[pong_at + 4] = (0.0, 0.5);
    let verdict = analyse(&spike, onset, target, delay, (0.5, 0.1));
    assert!(verdict.as_ref().is_err_and(|why| why.starts_with("INCONCLUSIVE") && why.contains("not sustained")), "{verdict:?}");
    assert!(analyse(&synthetic(34_000, 1_000, pong_at, (0.5, 0.1)), 1_000, target, delay, (0.5, 0.1)).is_err_and(|why| why.starts_with("INCONCLUSIVE")), "an onset inside the stream-start transient");
}

/// A capture as the FakeDevice returns it: zero samples to `ZERO_SAMPLES`, then the ramp from `phase`, the PING (`FAKE_LEVELS`' tone) at `ping_at` and the PONG at `pong_at`, each replacing the ramp and
/// received as `D(Q(x))`, as the cf32 view delivers it.
fn fake_capture(len: usize, phase: i64, ping_at: usize, pong_at: usize) -> Vec<(f32, f32)> {
    const ZERO_SAMPLES: usize = 130;
    let mut capture: Vec<(f32, f32)> = (0..len).map(|k| if k < ZERO_SAMPLES { (0.0, 0.0) } else { fake_ramp_at(k as i64 + phase) }).collect();
    let received = |tone: Vec<(f32, f32)>| tone.into_iter().map(|(re, im)| ezsdr_radio_uhd::device::cf32_from_iq(ezsdr_radio_uhd::device::iq_from_cf32([re, im]))).map(|[re, im]| (re, im));
    for (at, wave) in [(ping_at, tone(FAKE_LEVELS.ping, PING_SAMPLES, FAKE_LEVELS.phase)), (pong_at, tone(FAKE_LEVELS.pong, PONG_SAMPLES, FAKE_LEVELS.phase))] {
        for (slot, sample) in capture[at..].iter_mut().zip(received(wave)) {
            *slot = sample;
        }
    }
    capture
}

#[test]
fn uhd_b10_the_fake_ramp_mask_keeps_a_pong_edge_that_is_off_its_booked_echo() {
    // The masking step on captures whose PONG really is `shift` samples off its booked echo (a booking that is right and an edge that is early or late, which the FakeDevice itself never returns): the
    // mask replaces the ramp and nothing else, so the energy onset is read where it is, at `shift` from the target plus the delay. A mask that keeps only the booked echoes erases an early edge and
    // reads zero.
    let (onset, delay) = (10_037_usize, 37_i64);
    let target = onset as i64 + samples_of(FAKE_TURNAROUND_NS);
    let booked_echo = usize::try_from(target + delay).unwrap();
    for shift in [-PONG_TOLERANCE_SAMPLES - 1, -PONG_TOLERANCE_SAMPLES, 0, PONG_TOLERANCE_SAMPLES, PONG_TOLERANCE_SAMPLES + 1] {
        let raw = fake_capture(stop_at(FAKE_TURNAROUND_NS) as usize - 2_000, 20_000, onset, usize::try_from(booked_echo as i64 + shift).unwrap());
        // The same capture through `measure`'s own path, with synthetic booking records: the PING booked at its scheduled sample (the onset less the delay), the PONG at its target.
        let (first_root, per_sample) = (400_894_000_i128, 200_i128);
        let at = |sample: i64| first_root + i128::from(sample) * per_sample;
        let observed = Observed { capture: raw.clone(), first_root, per_sample, bursts: vec![(at(onset as i64 - delay), PING_SAMPLES as u64), (at(target), PONG_SAMPLES as u64)] };
        let measured = measure_observed(observed, FAKE_TURNAROUND_NS, FAKE_LEVELS, true).unwrap();
        assert_eq!((measured.delay, measured.timing_error(), measured.on_target()), (delay, shift, shift.abs() <= PONG_TOLERANCE_SAMPLES), "shift {shift}: {measured:?}");
        // And through the masking step and `analyse` alone.
        let mut capture = raw;
        mask_fake_ramp(&mut capture, &[(onset as i64, PING_SAMPLES as i64), (booked_echo as i64, PONG_SAMPLES as i64)]);
        let reading = analyse(&capture, onset, target, delay, (FAKE_LEVELS.ping, FAKE_LEVELS.pong)).unwrap();
        assert_eq!(reading.timing_error(), shift, "{reading:?}");
        assert_eq!(reading.on_target(), shift.abs() <= PONG_TOLERANCE_SAMPLES, "shift {shift}: {reading:?}");
    }
}

// ---------------------------------------------------------------- B1, B1b, B1c

#[test]
fn nx_04_the_responder_answers_a_ping_and_the_pong_is_booked_at_its_target_from_the_received_onset() {
    // B1: HardwareInLoop on the FakeDevice. The quieter PONG returns to the responder through the loopback and is not answered (power 0.29 < the threshold), so the radio holds two bursts.
    let temp = rig::TempDir::new("nx-04-b1");
    let (manifest, _) = run_of(&carrier(&temp, "send_asap_and_flag", FAKE_TURNAROUND_NS), vec![responder::implementation()]);
    completed(&manifest);
    assert_eq!(manifest.run.execution_class, Some(ezsdr_kernel::module_api::ExecutionClass::HardwareInLoop));
    // The responder's intent (`requested_target`, or `target` when it was not moved) is the received onset plus the turnaround: the onset is read from the capture, not from the scheduled PING.
    assert_pong_answers_the_received_onset(&manifest, FAKE_TURNAROUND_NS);
    // The X310's verdict (B10) on this Run, with the FakeDevice's loopback delay: the delay is measured, the PONG's energy begins at its target plus the delay, and its power is the waveform's.
    let reading = measure(&manifest, FAKE_TURNAROUND_NS, FAKE_LEVELS, true).expect("the FakeDevice's levels are resolvable");
    assert_eq!(reading.delay, FAKE_DELAY_SAMPLES, "{reading:?}");
    assert!(reading.on_target(), "{reading:?}");
    assert!((reading.pong_power - f64::from(FAKE_LEVELS.pong).powi(2)).abs() < 0.05, "the PONG's measured power is the waveform's: {reading:?}");
    // The tolerance's boundary through `measure`'s own arithmetic (the booking records, the delay, the expected target): reading the same capture against a turnaround that is `shift` microseconds
    // (= samples at 1 MS/s) longer puts the expected target `shift` samples later. The masking step cannot be tested this way, the FakeDevice's PONG sits on its booked echo: see
    // `uhd_b10_the_fake_ramp_mask_keeps_a_pong_edge_that_is_off_its_booked_echo`.
    for shift in [-PONG_TOLERANCE_SAMPLES - 1, -PONG_TOLERANCE_SAMPLES, PONG_TOLERANCE_SAMPLES, PONG_TOLERANCE_SAMPLES + 1] {
        let shifted = measure(&manifest, FAKE_TURNAROUND_NS + shift * 1_000, FAKE_LEVELS, true).expect("resolvable");
        assert_eq!(shifted.timing_error(), -shift, "{shifted:?}");
        assert_eq!(shifted.on_target(), shift.abs() <= PONG_TOLERANCE_SAMPLES, "shift {shift}: {shifted:?}");
    }
    // A PING under the responder's threshold is `INCONCLUSIVE` through `measure`, not a panic.
    assert!(measure(&manifest, FAKE_TURNAROUND_NS, Levels { threshold: 100.0, ..FAKE_LEVELS }, true).is_err_and(|why| why.starts_with("INCONCLUSIVE")));
    // The booking's own arithmetic, through the check the X310's verdict runs on every trial: a turnaround one sample off the one the PONG was asked for at fails it, both ways.
    for off in [-1_000, 1_000] {
        let wrong = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| assert_pong_asked_at_the_expected_instant(&manifest, FAKE_TURNAROUND_NS + off, FAKE_LEVELS.threshold)));
        assert!(wrong.is_err(), "a target {off} ns off the onset plus the turnaround passed the exact-target check");
    }
    // No budget is declared, so no row exists for a component and the Kernel's own row for the kind has counted nothing.
    assert!(manifest.events.counters.iter().filter(|row| row.kind == miss_kind()).all(|row| row.count == 0), "{:?}", manifest.events.counters);
}

#[test]
fn nx_04_the_hardware_class_answers_as_the_hardware_in_loop_class_does() {
    // B1b: the second device-paced class. An over-the-air RF path derives Hardware (MA-41); the Executor accepts it and the Run answers the PING as B1 does.
    let temp = rig::TempDir::new("nx-04-b1b");
    let mut c = carrier(&temp, "send_asap_and_flag", FAKE_TURNAROUND_NS);
    c.profile["environment"]["ezsdr.time"]["class"] = json!("hardware");
    c.profile["environment"]["ezsdr.rf_path"] = json!({ "path": "over_the_air" });
    let (manifest, _) = run_of(&c, vec![responder::implementation()]);
    completed(&manifest);
    assert_eq!(manifest.run.execution_class, Some(ezsdr_kernel::module_api::ExecutionClass::Hardware));
    assert_pong_answers_the_received_onset(&manifest, FAKE_TURNAROUND_NS);
}

#[test]
fn uhd_b10_a_pong_inside_the_device_lead_is_dropped_with_its_own_time_error() {
    // B1c: under `drop_and_flag` a target inside the Provider's device lead at its receipt is dropped (UR-21). The target is the onset plus a millisecond and the receipt cannot precede the onset's arrival
    // on the device clock, so `target - receipt <= 1 ms < 2 ms` whatever the host did.
    let temp = rig::TempDir::new("uhd-b10-short");
    let (manifest, _) = run_of(&carrier(&temp, "drop_and_flag", SHORT_TURNAROUND_NS), vec![responder::implementation()]);
    completed(&manifest);
    let onset = received_onset(&manifest, FAKE_LEVELS.threshold);
    let expected = root_ticks(&manifest, TimePoint::new(onset.domain(), pong_expectation(onset.ticks_in(onset.domain()).unwrap(), SHORT_TURNAROUND_NS, RATE_HZ as i64)));
    // The PING (`send_asap_and_flag`) may carry a TIME_ERROR of its own; the PONG's is told by its outcome and target.
    let dropped: Vec<_> = time_errors(&manifest).into_iter().filter(|error| error.outcome == TimeErrorOutcome::Drop).collect();
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(root_ticks(&manifest, dropped[0].target), expected, "the drop names the PONG's own target");
    assert!(dropped[0].late_by_ns >= SHORT_TURNAROUND_NS, "{dropped:?}");
    let records = bursts(&manifest);
    assert_eq!(records.len(), 1, "only the PING was booked: {records:?}");
    assert_eq!(records[0].samples, PING_SAMPLES as u64);
}

// ---------------------------------------------------------------- a slow component: B3m, B3t, B8c

/// Waits until `ns` of the Run's `host.monotonic` have passed: a monotonic wait on the Authority's own clock (not a sleep), so the step certainly overruns a smaller budget whatever the host speed.
fn spin_for(time: &dyn TimeAuthority, ns: i64) {
    let now = || time.now(ClockDomainId::HOST_MONOTONIC).unwrap().ticks_in(ClockDomainId::HOST_MONOTONIC).unwrap();
    let begin = now();
    while now() - begin < ns {
        std::hint::spin_loop();
    }
}

/// The responder, then a wait of `SLOW_NS` in each later `step` that read blocks without answering, while its `until` is within `SLOW_WINDOW_TICKS` of the answering step's, and at most `SLOW_MAX_WAITS`
/// times: the waits come after the PONG is submitted, so they cannot delay its booking, and every one is stamped inside the capture (the answer is a few ms after T0, the window ends 110 ms later, the capture
/// runs far past that), so the capture is marked by construction, not by luck of where the data thread's passes fall; the window is longer than the 100 ms of starvation the FakeDevice tests tolerate
/// (`FAKE_TURNAROUND_NS`). The cap keeps the misses at a few dozen, far under the delivery bound of the row (RS-34a, N = 1 000), and the test's time at a fraction of a second.
struct Slow {
    inner: Box<dyn Component>,
    time: Option<Arc<dyn TimeAuthority>>,
    /// The `until` (primary root ticks) of the step that answered.
    answered: Option<i64>,
    waits: usize,
}

/// 110 ms of the primary root.
const SLOW_WINDOW_TICKS: i64 = 110 * MS;
const SLOW_MAX_WAITS: usize = 50;
const SLOW_NS: i64 = 8_000_000;
/// The budget the slow responder is measured against: above an ordinary step, so that only the waiting steps are certain to miss; an ordinary step that misses on a loaded host adds a body, and a thousand of them would be needed to spend the row's bound.
const SLOW_BUDGET_NS: i64 = 5_000_000;

impl Component for Slow {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.time = Some(ctx.time.clone());
        self.inner.prepare(ctx)
    }
    fn step(&mut self, until: TimePoint, params: &Params<'_>, out: &mut Vec<Action>) -> Result<StepOutcome, ModuleError> {
        let before = out.len();
        let outcome = self.inner.step(until, params, out);
        let now = until.ticks_in(until.domain()).unwrap();
        if out.len() > before {
            self.answered.get_or_insert(now);
        } else if self.waits < SLOW_MAX_WAITS && outcome.as_ref().is_ok_and(|outcome| outcome.progressed) && self.answered.is_some_and(|at| now - at < SLOW_WINDOW_TICKS) {
            spin_for(&**self.time.as_ref().expect("prepared"), SLOW_NS);
            self.waits += 1;
        }
        outcome
    }
    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        self.inner.stop(mode)
    }
    fn cleanup(&mut self) {
        self.inner.cleanup()
    }
}

/// The responder that waits (B3m).
fn slow_responder() -> Implementation {
    Implementation { id: responder::IMPL_ID.to_owned(), hash: responder::impl_hash(), make: || Box::new(Slow { inner: (responder::implementation().make)(), time: None, answered: None, waits: 0 }) }
}

#[test]
fn a_miss_marks_the_open_capture_and_the_pong_is_still_booked_and_the_run_completes() {
    // B3m, FakeDevice: a budget of 5 ms that every step that takes blocks (8 ms) certainly exceeds. The miss is stamped at the pass's device time in the primary root (NX-10), so the capture open then is marked
    // and the Run goes on to its milestone (the PONG booked at its target, `Completed`): the default reaction is `MarkArtifact`.
    let temp = rig::TempDir::new("b3m-fake");
    let c = budgeted(carrier(&temp, "send_asap_and_flag", FAKE_TURNAROUND_NS), "responder", SLOW_BUDGET_NS);
    let (manifest, root) = run_of(&c, vec![slow_responder()]);
    completed(&manifest);
    assert_pong_answers_the_received_onset(&manifest, FAKE_TURNAROUND_NS);
    let marks: Vec<_> = artifact(&manifest, "rec", 0).marks.iter().filter(|mark| mark.kind == miss_kind()).collect();
    let stamps: Vec<i64> = manifest.events.delivered.iter().filter(|event| event.kind == miss_kind()).map(|event| event.time.ticks_in(root).unwrap()).collect();
    let span = &artifact(&manifest, "rec", 0).continuity[0];
    assert!(
        !marks.is_empty(),
        "no mark on the capture {:?}..{:?}: the row {:?}; delivered stamps {:?}..{:?} ({} bodies)",
        span.first,
        span.end,
        miss_row(&manifest, "responder"),
        stamps.first(),
        stamps.last(),
        stamps.len()
    );
    assert!(marks.iter().all(|mark| mark.time.domain() == root), "a mark's time is in the primary root, not host.monotonic: {marks:?}");
    assert!(miss_row(&manifest, "responder").count >= 1);
}

/// The `until` of each step `Tail` took off the data thread: the tail round's own instants, by which its misses are told from any other.
static TAIL_UNTIL: Mutex<Vec<TimePoint>> = Mutex::new(Vec::new());
const TAIL_BUDGET_NS: i64 = 100_000_000;
const TAIL_SLOW_NS: i64 = 120_000_000;

/// A component that does nothing on the data thread and waits `TAIL_SLOW_NS` in a step on any other thread: the orderly cleanup's last round runs on the finishing thread, after the data thread's join.
#[derive(Default)]
struct Tail {
    time: Option<Arc<dyn TimeAuthority>>,
}

impl Component for Tail {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.time = Some(ctx.time.clone());
        Ok(())
    }
    fn step(&mut self, until: TimePoint, _params: &Params<'_>, _out: &mut Vec<Action>) -> Result<StepOutcome, ModuleError> {
        if std::thread::current().name() != Some("ezsdr-data") {
            TAIL_UNTIL.lock().unwrap().push(until);
            spin_for(&**self.time.as_ref().expect("prepared"), TAIL_SLOW_NS);
        }
        Ok(StepOutcome { progressed: false })
    }
}

fn tail_implementation() -> Implementation {
    Implementation { id: "ezsdr.acceptance.tail".to_owned(), hash: ezsdr_kernel::hash::ContentHash::of_bytes(b"ezsdr.acceptance.tail 1.0.0"), make: || Box::new(Tail::default()) }
}

#[test]
fn nx_10_a_slow_step_in_the_orderly_cleanups_last_round_emits_one_miss() {
    // B3t: every step in a device-paced class is measured, the orderly cleanup's last round (on the finishing thread, after the data thread's join) included. The component is slow only off the data
    // thread, by a wait on the Run's own clock longer than its budget, so each such step is a certain miss. Its miss is the one stamped with the `until` the tail round gave the step (and as long as
    // the wait); a miss on the data thread is not asserted away, since that is a wall-clock verdict.
    let temp = rig::TempDir::new("nx-10-tail");
    let tail = tail_implementation();
    let c = with_stub(carrier(&temp, "send_asap_and_flag", FAKE_TURNAROUND_NS), "tail", &tail, Some(TAIL_BUDGET_NS));
    let (manifest, _) = run_of(&c, vec![responder::implementation(), tail]);
    completed(&manifest);
    let untils = TAIL_UNTIL.lock().unwrap().clone();
    assert!(!untils.is_empty(), "the orderly tail stepped the Executor on no thread but the data thread's");
    let of_tail: Vec<_> = manifest
        .events
        .delivered
        .iter()
        .filter(|event| event.kind == miss_kind() && matches!(&event.source, EventSource::Component { component, .. } if component.as_str() == "tail"))
        .filter_map(|event| {
            let body = ezsdr_kernel::event::ProcessorDeadlineMissPayload::from_payload(&event.payload).unwrap();
            (untils.contains(&event.time) && body.elapsed_ns >= TAIL_SLOW_NS as u64).then_some((event.time, body))
        })
        .collect();
    assert_eq!(of_tail.len(), untils.len(), "exactly one miss for each step the tail round took, stamped at its instant: {of_tail:?} for {untils:?}");
    assert!(of_tail.iter().all(|(_, body)| body.budget_ns == TAIL_BUDGET_NS as u64), "{of_tail:?}");
    assert!(miss_row(&manifest, "tail").count >= untils.len() as u64);
}

/// A `TimeAuthority` that records, for each read of `host.monotonic`, the thread and the coordinator locks it holds (KC-24a).
struct HeldTime {
    inner: Arc<dyn TimeAuthority>,
    reads: Arc<Reads>,
}

#[derive(Default)]
struct Reads {
    /// Reads on the thread named `ezsdr-data`.
    data_thread: AtomicUsize,
    /// Every read that held a coordinator lock: `(thread, held)`.
    locked: Mutex<Vec<(String, Held)>>,
}

impl TimeAuthority for HeldTime {
    fn primary_root(&self) -> ClockDomainId {
        self.inner.primary_root()
    }
    fn pacing(&self) -> ezsdr_kernel::module_api::Pacing {
        self.inner.pacing()
    }
    fn governs(&self, domain: ClockDomainId) -> bool {
        self.inner.governs(domain)
    }
    fn now(&self, domain: ClockDomainId) -> Result<TimePoint, TimeError> {
        if domain == ClockDomainId::HOST_MONOTONIC {
            let thread = std::thread::current();
            let thread = thread.name().unwrap_or_default();
            if thread == "ezsdr-data" {
                self.reads.data_thread.fetch_add(1, Ordering::SeqCst);
            }
            let held = lock_record::held();
            if held != Held::default() {
                self.reads.locked.lock().unwrap().push((thread.to_owned(), held));
            }
        }
        self.inner.now(domain)
    }
    fn wait_until(&self, t: TimePoint) -> Result<(), TimeError> {
        self.inner.wait_until(t)
    }
    fn schedule(&self, t: TimePoint, f: Box<dyn FnOnce(TimePoint) + Send>) -> Result<ScheduleHandle, TimeError> {
        self.inner.schedule(t, f)
    }
    fn cancel(&self, h: ScheduleHandle) -> bool {
        self.inner.cancel(h)
    }
}

/// The assembled Authority, handing out a [`HeldTime`] over its own.
struct HeldAuthority {
    inner: Box<dyn Authority>,
    time: Arc<dyn TimeAuthority>,
}

impl Authority for HeldAuthority {
    fn descriptor(&self) -> &AuthorityDescriptor {
        self.inner.descriptor()
    }
    fn time(&self) -> Arc<dyn TimeAuthority> {
        self.time.clone()
    }
    fn next_wakeup(&self) -> Option<TimePoint> {
        self.inner.next_wakeup()
    }
    fn relations(&self) -> Vec<ClockRelation> {
        self.inner.relations()
    }
}

/// What stands in `Assembly::authority` while the real one is moved out to be wrapped.
struct Gone;

impl Authority for Gone {
    fn descriptor(&self) -> &AuthorityDescriptor {
        unreachable!("replaced before use")
    }
    fn time(&self) -> Arc<dyn TimeAuthority> {
        unreachable!("replaced before use")
    }
    fn next_wakeup(&self) -> Option<TimePoint> {
        unreachable!("replaced before use")
    }
}

#[test]
fn kc_24a_a_native_component_reads_host_time_under_no_coordinator_lock() {
    // B8c: the Executor reads `host.monotonic` around each budgeted component's step, on the data thread. KC-24a: it is called under none of the coordinator's own locks (the Module's slot lock is the
    // Executor's own and is not recorded). The wrapper reads each call's lock record at the very read the Executor makes.
    let temp = rig::TempDir::new("kc-24a-held");
    let c = budgeted(carrier(&temp, "send_asap_and_flag", FAKE_TURNAROUND_NS), "responder", 1_000_000_000);
    let mut assembly = assemble(&c, vec![responder::implementation()]);
    let reads = Arc::new(Reads::default());
    let inner = std::mem::replace(&mut assembly.authority, Box::new(Gone));
    let time: Arc<dyn TimeAuthority> = Arc::new(HeldTime { inner: inner.time(), reads: reads.clone() });
    assembly.authority = Box::new(HeldAuthority { inner, time });
    let (manifest, _) = finish(start(&c, assembly));
    completed(&manifest);
    // Vacuity guard: a budgeted component was timed, on the data thread, more than once.
    assert!(reads.data_thread.load(Ordering::SeqCst) >= 2, "the data thread read host.monotonic {} times", reads.data_thread.load(Ordering::SeqCst));
    assert_eq!(*reads.locked.lock().unwrap(), Vec::new(), "a read of host.monotonic under a coordinator lock");
}

// ---------------------------------------------------------------- B8d

/// Every `stop` and `cleanup` the counting components received, in order: `(component, call)`.
static CALLS: Mutex<Vec<(String, &'static str)>> = Mutex::new(Vec::new());

/// A component that logs the calls it receives, by its own id (NX-8).
#[derive(Default)]
struct Counting {
    id: String,
}

impl Component for Counting {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.id = ctx.descriptor.id.as_str().to_owned();
        Ok(())
    }
    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, _out: &mut Vec<Action>) -> Result<StepOutcome, ModuleError> {
        Ok(StepOutcome { progressed: false })
    }
    fn stop(&mut self, _mode: StopMode) -> Result<(), ModuleError> {
        CALLS.lock().unwrap().push((self.id.clone(), "stop"));
        Ok(())
    }
    fn cleanup(&mut self) {
        CALLS.lock().unwrap().push((self.id.clone(), "cleanup"));
    }
}

fn counting_implementation() -> Implementation {
    Implementation { id: "ezsdr.acceptance.counting".to_owned(), hash: ezsdr_kernel::hash::ContentHash::of_bytes(b"ezsdr.acceptance.counting 1.0.0"), make: || Box::new(Counting::default()) }
}

#[test]
fn nx_08_finish_stops_and_cleans_every_component_once_in_id_order() {
    // B8d: two components of one Island on a device-paced Run, finished by the scheduled `Stop`. Each is stopped once and cleaned up once, in id order (NX-8), with the data thread stepping the Executor.
    let temp = rig::TempDir::new("nx-08-every-component");
    let counting = counting_implementation();
    let c = with_stub(with_stub(carrier(&temp, "send_asap_and_flag", FAKE_TURNAROUND_NS), "b", &counting, None), "a", &counting, None);
    let (manifest, _) = run_of(&c, vec![responder::implementation(), counting]);
    completed(&manifest);
    let calls = CALLS.lock().unwrap().clone();
    let of = |call: &str| calls.iter().filter(|(_, c)| *c == call).map(|(id, _)| id.as_str()).collect::<Vec<_>>();
    assert_eq!((of("stop"), of("cleanup")), (vec!["a", "b"], vec!["a", "b"]), "{calls:?}");
}
