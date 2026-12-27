//! #74 S3c, the D8 smoke's loopback cell and its judgements. Nothing here names an S3-only API: the file is cherry-picked onto a branch cut from `main` (fc32 on the host), where the same
//! `level_cell` produces the pre-S3 reference the S3 build's level is compared with (`level_agrees`). It needs `pub mod n74smoke;` in `common/mod.rs` and
//! only what `common` and the crates already have there (`waveform_of`, `with_burst`, `spec_run`, `captured`, `correlate`, `section`, `MCR`, `iii::run_faults`, `ResourceId`; checked
//! with `git show main:` and a build on main, 2026-12-04). For the same reason the bench amplitude check below is its own, not raw.rs's, e3.rs's or d9.rs's.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use ezsdr_kernel::id::ResourceId;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_radio_uhd::Device;
use serde_json::{Value as Json, json};

use super::iii::{Faults, run_faults};
use super::tone::Verdict;
use super::{
    MCR, TempDir, bench_envelope, bench_hz, bench_profile, capture_of, captured, correlate, output, read_capture, receive_spec, require_stream_timing, section, spec_run, waveform_of, with_burst,
    with_tx,
};

/// The loopback cell's burst start and capture start, in samples at `LEVEL_RATE`: B6's.
pub const LEVEL_AT: i64 = 10_000;
pub const LEVEL_RATE: f64 = 1e6;
/// The level gate: the received level of the S3 build must lie within `max(LEVEL_FLOOR_DB, LEVEL_SPREAD_FACTOR x the reference repeats' spread)` of their mean, and a reference whose
/// tolerance would exceed `LEVEL_CAP_DB` (a factor of 2 is 6 dB: the error the gate exists to catch) proves nothing.
pub const LEVEL_FLOOR_DB: f64 = 0.5;
pub const LEVEL_SPREAD_FACTOR: f64 = 3.0;
pub const LEVEL_CAP_DB: f64 = 3.0;
/// The fewest trials of a build, and of reference values for the level gate: the spread is measured over at least ten.
pub const MIN_TRIALS: usize = 10;

/// The bench's bound on a transmitted sample's complex magnitude (plan/phase8/bench.md, RF safety).
pub const BENCH_MAX_MAGNITUDE: f64 = 0.5;

/// Panics when a sample of a waveform about to be booked exceeds `BENCH_MAX_MAGNITUDE` (a NaN does too).
pub fn assert_bench_amplitude(wave: &[(f32, f32)], what: &str) {
    for (index, &(re, im)) in wave.iter().enumerate() {
        let magnitude = f64::from(re).hypot(f64::from(im));
        assert!(magnitude <= BENCH_MAX_MAGNITUDE, "bench.md RF safety: {what} sample {index} has magnitude {magnitude}, above {BENCH_MAX_MAGNITUDE}");
    }
}

/// The burst: QPSK pseudo-noise of component amplitude 0.35 (complex magnitude 0.495, within `BENCH_MAX_MAGNITUDE`), plain `f32`, so the same bytes go to a fc32 build and to the sc16 one.
pub fn level_wave() -> Vec<(f32, f32)> {
    level_wave_seeded(0x1234_5678)
}

/// `level_wave`'s generator from `seed` (TX2's second code).
pub fn level_wave_seeded(seed: u32) -> Vec<(f32, f32)> {
    let mut state = seed;
    (0..1_000)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let bit = |b: u32| if state >> b & 1 == 1 { 0.35f32 } else { -0.35 };
            (bit(30), bit(29))
        })
        .collect()
}

/// Root ticks an acknowledgement may lie before or after the finite burst's end and still be its own: one sample and ten samples at 1 MS/s on the 200 MS/s root. The X300 acknowledged
/// timed bursts at end + 1 tick, and split sends at end − 3 … end + 53 ticks (plan/phase8/bench-results.md, 1 and 2 MS/s); another burst's report, ending at least a sample earlier or later,
/// falls outside.
pub const ACK_BEFORE_TICKS: i64 = 200;
pub const ACK_AFTER_TICKS: i64 = 2_000;

/// The `BurstAck` rows of transmit stream 0, channel 0, that are not a flush's and whose tick lies within the window around `end_tick` (the finite burst's end, in root ticks).
pub fn acks_in(rows: &Json, end_tick: i64) -> usize {
    let near = |row: &Json| row["tick"].as_i64().is_some_and(|tick| tick >= end_tick - ACK_BEFORE_TICKS && tick <= end_tick + ACK_AFTER_TICKS);
    rows.as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["tx_flush"] != true && row["code"].as_str() == Some("BurstAck") && row["stream"].as_u64() == Some(0) && row["channel"].as_u64() == Some(0) && near(row))
        .count()
}

/// The root tick of the Run's radio clock's origin (`offset_ticks` 0 of a schedule's `\"clock\": \"radio\"`): the origin of its receive stream's sample clock, the Run's start `t0`.
fn radio_origin(manifest: &Manifest) -> i64 {
    let rx = ResourceId::parse("usrp/rx/s0").unwrap();
    let clock = manifest.clocks.sample_clocks.iter().find(|record| record.stream() == Some(&rx)).expect("the Run has a receive sample clock");
    clock.origin.ticks_in(clock.root).unwrap()
}

/// The acknowledgements of a Run's finite burst: `len` samples at sample `start` of the Run's radio clock at `rate` (a run that drops every report has no fault, so no-fault is not enough).
pub fn acks(manifest: &Manifest, start: i64, len: usize, rate: f64) -> usize {
    acks_in(section(manifest, "async"), radio_origin(manifest) + (start + len as i64) * (MCR as f64 / rate).round() as i64)
}

/// The root-mean-square of a capture's samples, in dB (`20 log10 rms`).
pub fn rms_db(samples: &[(f32, f32)]) -> f64 {
    let power: f64 = samples.iter().map(|&(re, im)| f64::from(re) * f64::from(re) + f64::from(im) * f64::from(im)).sum::<f64>() / samples.len() as f64;
    10.0 * power.log10()
}

/// One loopback trial: what it measured.
#[derive(Debug)]
pub struct LevelRow {
    /// The received burst's level, dB.
    pub rms_db: f64,
    /// The burst's offset in the capture (the loop's delay), samples.
    pub delay: usize,
    pub acks: usize,
    pub faults: Faults,
}

/// B6's single-burst loopback, measured: a finite `level_wave` burst at `LEVEL_AT`, a capture of 5 000 samples from `LEVEL_AT`. The capture's first index is asserted to be the requested one; the
/// burst's level is the RMS over the span the correlation finds it in. The device transmits: only after the owner's attenuator check.
pub fn level_cell(device: Arc<dyn Device>) -> LevelRow {
    let wave = level_wave();
    assert_bench_amplitude(&wave, "the level cell's burst");
    let (bytes, waveform) = waveform_of(&wave);
    let mut spec = with_burst(with_tx(receive_spec(1, LEVEL_RATE, bench_hz(&*device), None), LEVEL_RATE), &waveform, false, "drop_and_flag", LEVEL_AT);
    spec["schedule"].as_array_mut().unwrap().push(json!({
        "at": { "clock": "radio", "offset_ticks": LEVEL_AT },
        "action": { "kind": "command", "target": serde_json::to_value(output("rec")).unwrap(), "ns": "sink", "verb": "capture", "params": { "sink.capture_samples": 5_000 } }
    }));
    let dir = TempDir::new();
    let manifest = captured(spec_run(&spec, &bench_profile(&*device, &dir, json!({}), bench_envelope(&*device), false), device, BTreeMap::from([(waveform.hash.clone(), bytes)])));
    require_stream_timing(&manifest, "N74 level cell", true);
    let artifact = capture_of(&manifest, "rec");
    let map = &artifact.continuity[0];
    assert_eq!(map.first.ticks_in(map.domain).unwrap(), LEVEL_AT, "the capture starts at the requested index");
    let samples = read_capture(&artifact, 1).remove(0);
    let delay = correlate(&samples, &wave).unwrap_or_else(|| panic!("the burst's correlation peak: async {}", section(&manifest, "async")));
    LevelRow { rms_db: rms_db(&samples[delay..delay + wave.len()]), delay, acks: acks(&manifest, LEVEL_AT, wave.len(), LEVEL_RATE), faults: run_faults(&manifest) }
}

/// The verdict on the S3 build's received levels `s3_values` (dB, one per trial) against the pre-S3 build's repeats from the same session. The tolerance is `max(LEVEL_FLOOR_DB, LEVEL_SPREAD_FACTOR x
/// the repeats' peak-to-peak spread)`, so the noise of the loop is measured, not assumed; above `LEVEL_CAP_DB` the cell is INCONCLUSIVE, never PASS. Every trial must lie within it of the reference mean:
/// an average would let errors of opposite sign hide.
pub fn level_agrees(reference_repeats: &[f64], s3_values: &[f64]) -> Verdict {
    if reference_repeats.len() < MIN_TRIALS {
        return Verdict::Inconclusive(format!("{} reference value(s): the spread needs at least {MIN_TRIALS}", reference_repeats.len()));
    }
    if s3_values.is_empty() {
        return Verdict::Inconclusive("no S3 trial".to_owned());
    }
    let lo = reference_repeats.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = reference_repeats.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let tolerance = LEVEL_FLOOR_DB.max(LEVEL_SPREAD_FACTOR * (hi - lo));
    if tolerance > LEVEL_CAP_DB {
        return Verdict::Inconclusive(format!("the pre-S3 repeats spread {:.3} dB, so the tolerance {tolerance:.3} dB exceeds {LEVEL_CAP_DB} dB: the loop is too noisy to judge a level", hi - lo));
    }
    let mean = reference_repeats.iter().sum::<f64>() / reference_repeats.len() as f64;
    let outside = s3_values
        .iter()
        .filter(|value| {
            let difference = (**value - mean).abs();
            difference.is_nan() || difference > tolerance
        })
        .count();
    let worst = s3_values.iter().map(|value| (value - mean).abs()).fold(0.0, |worst: f64, difference| if difference.is_nan() { f64::NAN } else { worst.max(difference) });
    let text = format!(
        "{} S3 trial(s), {outside} outside; pre-S3 mean {mean:.3} dB over {} repeats (spread {:.3} dB): worst difference {worst:.3} dB, tolerance {tolerance:.3} dB",
        s3_values.len(),
        reference_repeats.len(),
        hi - lo
    );
    if outside == 0 { Verdict::Pass(text) } else { Verdict::Fail(text) }
}

/// The line a hardware test prints for a verdict (the neighbouring tests' `VERDICT <claim>: <WORD>: <detail>`).
pub fn verdict_line(claim: &str, verdict: &Verdict) -> String {
    let (word, detail) = match verdict {
        Verdict::Pass(detail) => ("PASS", detail),
        Verdict::Inconclusive(detail) => ("INCONCLUSIVE", detail),
        Verdict::Fail(detail) => ("FAIL", detail),
    };
    format!("VERDICT {claim}: {word}: {detail}")
}

/// Which build a run of `hw_n74_s3_tx_loopback_level` measures.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Mode {
    /// The pre-S3 build: records the reference, compares nothing.
    Reference,
    /// The S3 build: its level is judged against the reference, and only a level PASS passes.
    S3,
}

/// The run's conditions, checked before the device opens: the mode text (`EZSDR_N74_MODE`, no default), the trial count, and how many reference values were given (`None`: not set).
pub fn check_run(mode: Option<&str>, trials: usize, reference_count: Option<usize>) -> Result<Mode, String> {
    let mode = match mode {
        Some("reference") => Mode::Reference,
        Some("s3") => Mode::S3,
        other => return Err(format!("EZSDR_N74_MODE is `reference` or `s3` (no default), got {other:?}")),
    };
    if trials < MIN_TRIALS {
        return Err(format!("EZSDR_N74_TRIALS is at least {MIN_TRIALS}, got {trials}"));
    }
    if mode == Mode::S3 && reference_count.is_none() {
        return Err("EZSDR_N74_MODE=s3 needs EZSDR_N74_REF_DB (the reference build's rms_db values)".to_owned());
    }
    Ok(mode)
}

/// Whether the run passes: no verdict is a FAIL, and an S3 run also has a level verdict that is a PASS (INCONCLUSIVE or none does not pass).
pub fn run_passes(mode: Mode, others: &[&Verdict], level: Option<&Verdict>) -> bool {
    others.iter().all(|v| !matches!(v, Verdict::Fail(_)))
        && match (mode, level) {
            (_, Some(Verdict::Fail(_))) => false,
            (Mode::S3, level) => matches!(level, Some(Verdict::Pass(_))),
            (Mode::Reference, _) => true,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten reference values: `a`, `b` and eight of `fill` (so the spread is `|b - a|` when `fill` lies between them).
    fn ten(a: f64, b: f64, fill: f64) -> Vec<f64> {
        let mut v = vec![a, b];
        v.extend([fill; 8]);
        v
    }

    fn word(verdict: &Verdict) -> &'static str {
        match verdict {
            Verdict::Pass(_) => "PASS",
            Verdict::Inconclusive(_) => "INCONCLUSIVE",
            Verdict::Fail(_) => "FAIL",
        }
    }

    /// A BurstAck row of stream `stream`, channel `channel` at `tick`.
    fn ack(stream: u64, channel: u64, tick: i64) -> Json {
        json!({ "code": "BurstAck", "tick": tick, "channel": channel, "stream": stream })
    }

    #[test]
    fn acks_counts_the_finite_bursts_own_ack_only() {
        let end = 2_200_000;
        assert_eq!(acks_in(&json!([ack(0, 0, end + 1)]), end), 1, "the matching acknowledgement");
        assert_eq!(acks_in(&json!([ack(0, 0, end - ACK_BEFORE_TICKS), ack(0, 0, end + ACK_AFTER_TICKS)]), end), 2, "both window edges are inclusive");
        assert_eq!(acks_in(&json!([ack(0, 0, 150_000)]), end), 0, "a stale flush's acknowledgement, long before the burst, alone is no PASS");
        assert_eq!(acks_in(&json!([ack(0, 0, end - ACK_BEFORE_TICKS - 1)]), end), 0, "a hair before the window");
        assert_eq!(acks_in(&json!([ack(0, 0, end + ACK_AFTER_TICKS + 1)]), end), 0, "a hair after the window");
        assert_eq!(acks_in(&json!([ack(0, 1, end)]), end), 0, "another channel's");
        assert_eq!(acks_in(&json!([ack(1, 0, end)]), end), 0, "another stream's");
        assert_eq!(acks_in(&json!([{ "code": "BurstAck", "tick": null, "channel": 0, "stream": 0 }]), end), 0, "an acknowledgement without a tick cannot be matched");
        assert_eq!(acks_in(&json!([ack(0, 0, 150_000), ack(0, 0, end)]), end), 1, "the stale one beside the matching one counts once");
        assert_eq!(acks_in(&json!([ack(0, 0, end - 1_000), ack(0, 0, end + 5_000)]), end), 0, "a burst's ending five samples before or 25 after at 1 MS/s is not this one's");
        let rows = json!([
            { "code": "BurstAck", "tick": end, "channel": 0, "stream": 0, "tx_flush": true },
            { "code": "Underflow", "tick": end, "channel": 0, "stream": 0 },
            { "code": "TimeError" },
        ]);
        assert_eq!(acks_in(&rows, end), 0, "a flush's acknowledgement and the faults are not the burst's");
        assert_eq!(acks_in(&json!([]), end), 0);
        assert_eq!(acks_in(&Json::Null, end), 0);
    }

    #[test]
    fn the_level_wave_stays_within_the_bench_amplitude() {
        let wave = level_wave();
        assert_eq!(wave.len(), 1_000);
        assert!(wave.iter().all(|&(re, im)| f64::from(re).hypot(f64::from(im)) <= BENCH_MAX_MAGNITUDE));
        assert!(wave.iter().any(|&(re, im)| f64::from(re).hypot(f64::from(im)) > 0.45), "the burst is not scaled far below the bound, the level stays measurable");
        assert_bench_amplitude(&wave, "the level wave");
        assert_bench_amplitude(&[(0.5, 0.0), (0.0, -0.5), (0.0, 0.0)], "exactly the bound");
    }

    #[test]
    #[should_panic(expected = "RF safety: a test burst sample 1 has magnitude")]
    fn a_sample_above_the_bench_amplitude_is_refused() {
        // The old level burst: components of 0.4 have magnitude 0.566.
        assert_bench_amplitude(&[(0.0, 0.0), (0.4, 0.4)], "a test burst");
    }

    #[test]
    #[should_panic(expected = "RF safety")]
    fn a_nan_sample_is_refused() {
        assert_bench_amplitude(&[(f32::NAN, 0.0)], "a test burst");
    }

    #[test]
    fn rms_db_is_twenty_log_rms() {
        assert!((rms_db(&[(3.0, 4.0)]) - 13.979_400_086_720_376).abs() < 1e-9, "rms 5");
        assert!((rms_db(&[(0.5, 0.0), (0.0, 0.5)]) + 6.020_599_913_279_624).abs() < 1e-9, "rms 0.5");
    }

    /// The tolerance is `max(0.5, 3 x spread)`: with identical repeats the 0.5 dB floor decides, with repeats 0.5 dB apart 3 x 0.5 = 1.5 dB does (all values exact in binary).
    #[test]
    fn level_agrees_books_the_floor_and_the_spread_factor() {
        let flat = [-30.0; 10];
        assert_eq!(word(&level_agrees(&flat, &[-29.5])), "PASS", "the floor is inclusive");
        assert_eq!(word(&level_agrees(&flat, &[-30.5])), "PASS");
        assert_eq!(word(&level_agrees(&flat, &[-29.500_1])), "PASS");
        assert_eq!(word(&level_agrees(&flat, &[-29.499_9])), "FAIL", "a hair over the 0.5 dB floor");
        assert_eq!(word(&level_agrees(&flat, &[-24.0])), "FAIL", "a factor of 2 (6 dB) is the error the gate exists to catch");
        // Repeats 0.5 dB apart: mean 0.25, tolerance 1.5.
        let spread = ten(0.0, 0.5, 0.25);
        assert_eq!(word(&level_agrees(&spread, &[1.75])), "PASS", "mean + 3 x spread is inclusive");
        assert_eq!(word(&level_agrees(&spread, &[-1.25])), "PASS");
        assert_eq!(word(&level_agrees(&spread, &[1.750_1])), "FAIL", "a hair beyond 3 x spread (a factor of 4 would pass it)");
        assert_eq!(word(&level_agrees(&spread, &[-1.250_1])), "FAIL");
    }

    /// A tolerance above 3 dB is INCONCLUSIVE whatever the S3 value is (even the reference's own mean): spread 1.0 dB gives exactly 3.0 and judges; a hair over does not.
    #[test]
    fn level_agrees_is_inconclusive_when_the_tolerance_passes_the_cap() {
        let at_cap = ten(0.0, 1.0, 0.5);
        assert_eq!(word(&level_agrees(&at_cap, &[0.5])), "PASS", "tolerance exactly 3 dB still judges");
        assert_eq!(word(&level_agrees(&at_cap, &[3.5])), "PASS");
        assert_eq!(word(&level_agrees(&at_cap, &[3.500_1])), "FAIL");
        assert_eq!(word(&level_agrees(&ten(0.0, 1.000_1, 0.5), &[0.5])), "INCONCLUSIVE", "a hair over the cap");
        assert_eq!(word(&level_agrees(&ten(0.0, 1.2, 0.6), &[0.6])), "INCONCLUSIVE", "tolerance 3.6 dB (a cap of 4 dB would judge)");
        assert_eq!(word(&level_agrees(&ten(0.0, 10.0, 5.0), &[100.0])), "INCONCLUSIVE", "never FAIL on a noisy reference either");
    }

    #[test]
    fn level_agrees_needs_ten_reference_values_and_fails_a_nan() {
        assert_eq!(word(&level_agrees(&[], &[0.0])), "INCONCLUSIVE");
        assert_eq!(word(&level_agrees(&[1.0; 2], &[1.0])), "INCONCLUSIVE", "two equal values are not a measured spread");
        assert_eq!(word(&level_agrees(&[1.0; 9], &[1.0])), "INCONCLUSIVE");
        assert_eq!(word(&level_agrees(&[1.0; 10], &[1.0])), "PASS");
        assert_eq!(word(&level_agrees(&[1.0; 10], &[f64::NAN])), "FAIL");
    }

    /// Every S3 trial is judged: errors of opposite sign do not average out, and one trial outside fails the lot.
    #[test]
    fn level_agrees_judges_each_trial_not_their_mean() {
        let reference = [-30.0; 10];
        let split: Vec<f64> = [-36.0; 5].into_iter().chain([-24.0; 5]).collect();
        assert_eq!(word(&level_agrees(&reference, &split)), "FAIL", "their mean is -30 dB, every trial is 6 dB off");
        let one_out: Vec<f64> = [-30.0; 9].into_iter().chain([-24.0]).collect();
        assert_eq!(word(&level_agrees(&reference, &one_out)), "FAIL", "one trial outside");
        let one_out_low: Vec<f64> = [-36.0].into_iter().chain([-30.0; 9]).collect();
        assert_eq!(word(&level_agrees(&reference, &one_out_low)), "FAIL");
        assert_eq!(word(&level_agrees(&reference, &[-30.5, -29.5, -30.0, -30.25])), "PASS", "all inside");
        assert_eq!(word(&level_agrees(&reference, &[-30.0, f64::NAN])), "FAIL", "a NaN trial is outside");
        assert_eq!(word(&level_agrees(&reference, &[])), "INCONCLUSIVE", "no trial proves nothing");
    }

    #[test]
    fn check_run_books_the_mode_the_trials_and_the_reference() {
        assert_eq!(check_run(Some("reference"), 10, None), Ok(Mode::Reference));
        assert_eq!(check_run(Some("s3"), 10, Some(10)), Ok(Mode::S3));
        assert!(check_run(None, 10, None).is_err(), "no default mode");
        assert!(check_run(Some("S3"), 10, Some(10)).is_err(), "an unknown mode");
        assert!(check_run(Some("reference"), 9, None).is_err(), "nine trials");
        assert!(check_run(Some("s3"), 0, Some(10)).is_err(), "no trial transmits nothing");
        assert!(check_run(Some("s3"), 10, None).is_err(), "s3 without a reference");
        assert_eq!(check_run(Some("s3"), 10, Some(0)), Ok(Mode::S3), "a given but short reference is judged INCONCLUSIVE by level_agrees, not refused here");
    }

    #[test]
    fn run_passes_needs_a_level_pass_in_s3_only() {
        let (p, i, f) = (Verdict::Pass(String::new()), Verdict::Inconclusive(String::new()), Verdict::Fail(String::new()));
        assert!(run_passes(Mode::Reference, &[&p, &p], None), "the reference run has no level");
        assert!(!run_passes(Mode::Reference, &[&p, &f], None));
        assert!(run_passes(Mode::S3, &[&p, &p], Some(&p)));
        assert!(!run_passes(Mode::S3, &[&p, &p], None), "an S3 run without a level verdict");
        assert!(!run_passes(Mode::S3, &[&p, &p], Some(&i)), "INCONCLUSIVE is not a pass");
        assert!(!run_passes(Mode::S3, &[&p, &p], Some(&f)));
        assert!(!run_passes(Mode::S3, &[&p, &f], Some(&p)), "an ack or fault FAIL");
    }

    #[test]
    fn the_verdict_line_names_the_claim_and_the_word() {
        assert_eq!(verdict_line("c", &Verdict::Pass("d".into())), "VERDICT c: PASS: d");
        assert_eq!(verdict_line("c", &Verdict::Inconclusive("d".into())), "VERDICT c: INCONCLUSIVE: d");
        assert_eq!(verdict_line("c", &Verdict::Fail("d".into())), "VERDICT c: FAIL: d");
    }
}
