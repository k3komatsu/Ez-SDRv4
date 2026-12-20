//! S1a-3, MR-44 on the Kernel's path: a stage that gives a non-finite sample, or panics, fails the Run with its reason, and the Run still ends cleanly (S1a-3, U-3); a stage run is reproduced by its seed (CH-13).

mod support;

use std::collections::BTreeMap;

use std::sync::atomic::{AtomicUsize, Ordering};

use ezsdr_acceptance::{experiments, lab, rig};
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::run::Termination;
use ezsdr_sim::stage::{Begin, Iq, Make, Stage, StageImpl};
use serde_json::{Value, json};
use support::{T0, artifact, finish_at, root, spec_run_with_stages};

/// A Spec Run (and the directory that holds its captures) of one transmit burst of constant samples on a loopback `radio`, with `chain` on the transmit (`side` "tx") or receive channel 0, `stages` the server's table and seed `seed`.
fn manifest_of(name: &str, profile_name: &str, seed: u64, side: &str, chain: Vec<serde_json::Value>, stages: Vec<StageImpl>, capture: Option<i64>) -> (Manifest, rig::TempDir) {
    let (bytes, waveform) = experiments::waveform_of(&vec![(0.5, 0.0); 1_000]);
    let spec = experiments::transmit(1.0e6, &waveform, false, "drop_and_flag", 5_000, capture);
    let environment = json!({
        "sim.seed": seed,
        "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] },
        "sim.radios": { "radio": { side: { "0": { "stages": chain } } } },
    });
    let temp = rig::TempDir::new(name);
    let profile = rig::spec_profile(profile_name, json!({ "id": "mock" }), &temp.0, environment);
    let run = spec_run_with_stages(&spec, &profile, BTreeMap::from([(waveform.hash, bytes)]), stages);
    let clock = root(&run);
    (finish_at(run, clock, T0 + 20_000_000), temp)
}

/// As [`manifest_of`] with the example `lab` stages: the Run's reason and its cleanup failures, when it failed.
fn failed_run(name: &str, side: &str, chain: Vec<serde_json::Value>) -> (String, usize) {
    failed_with(name, side, chain, lab::stages())
}

fn failed_with(name: &str, side: &str, chain: Vec<serde_json::Value>, stages: Vec<StageImpl>) -> (String, usize) {
    let (manifest, _temp) = manifest_of(name, "x3xx", 0, side, chain, stages, None);
    let Termination::Failed { reason, .. } = &manifest.termination.reason else { panic!("the Run did not fail: {:?}", manifest.termination.reason) };
    (reason.clone(), manifest.termination.cleanup_failures.len())
}

fn loud() -> serde_json::Value {
    json!({ "model": "gain_table", "lookup": "nearest", "points": [{ "frequency_hz": 1e9, "gain_db": 0.0, "db": 400.0, "deg": 0.0 }] })
}

#[test]
fn s1a_b5c_a_non_finite_stage_fails_the_run() {
    // (i) Two +400 dB tables on the transmit channel: finite in f64 (1e40), infinite as an f32; the last stage is named.
    let (reason, cleanup) = failed_run("s1a-b5c-tx", "tx", vec![loud(), loud()]);
    assert_eq!(reason, "KC-30: radio: MR-44: sim.radios.radio.tx.0.stages[1] (gain_table) gave a non-finite sample");
    assert_eq!(cleanup, 0, "the Run was ended in order");
    // (ii) Seventeen on the receive channel: 1e20^16 overflows f64 itself, so the first stage past it is named.
    let (reason, cleanup) = failed_run("s1a-b5c-rx", "rx", (0..17).map(|_| loud()).collect());
    assert!(reason.starts_with("KC-30: radio: MR-44: sim.radios.radio.rx.0.stages["), "{reason}");
    assert!(reason.ends_with("] (gain_table) gave a non-finite sample"), "{reason}");
    assert_eq!(cleanup, 0);
}

static NAN_CALLS: AtomicUsize = AtomicUsize::new(0);
static PANIC_CALLS: AtomicUsize = AtomicUsize::new(0);

/// `make` passes; `process` gives NaN and counts its calls.
struct Nan;

impl Stage for Nan {
    fn begin(&mut self, _: &Begin) {}

    fn process(&mut self, samples: &mut [Iq]) {
        NAN_CALLS.fetch_add(1, Ordering::SeqCst);
        samples[0].re = f64::NAN;
    }
}

/// `make` passes; `process` panics and counts its calls.
struct Panics;

impl Stage for Panics {
    fn begin(&mut self, _: &Begin) {}

    fn process(&mut self, _: &mut [Iq]) {
        PANIC_CALLS.fetch_add(1, Ordering::SeqCst);
        panic!("test.panic: a stage that panics");
    }
}

fn test_stage(id: &str, make: Make) -> StageImpl {
    StageImpl { id: id.to_owned(), hash: format!("{id} 1"), make }
}

fn test_stages() -> Vec<StageImpl> {
    vec![
        test_stage("test.nan", Make::Stage(|_, _| Ok(Box::new(Nan)))),
        test_stage("test.panic", Make::Stage(|_, _| Ok(Box::new(Panics)))),
        test_stage("test.panic_make", Make::Stage(|_, _| panic!("test.panic_make: a make that panics"))),
    ]
}

fn named(id: &str) -> Value {
    json!({ "model": id, "hash": format!("{id} 1") })
}

#[test]
fn mr_44_a_user_stage_fails_the_run_through_the_kernel() {
    // A stage that gives NaN: the reason names the stage, the Run ends in order (no cleanup failure), and the stage is called once. On `rx` the radio keeps publishing after the mark, so the count shows nothing runs the stage again; on `tx` the one burst has no sample left, so its count pins only the reason and the order (later transmit actions are `s1a_b5b_*`).
    for side in ["tx", "rx"] {
        NAN_CALLS.store(0, Ordering::SeqCst);
        let (reason, cleanup) = failed_with(&format!("u-k1-nan-{side}"), side, vec![named("test.nan")], test_stages());
        assert_eq!(reason, format!("KC-30: radio: MR-44: sim.radios.radio.{side}.0.stages[0] (test.nan) gave a non-finite sample"));
        assert_eq!(cleanup, 0, "the Run was ended in order ({side})");
        assert_eq!(NAN_CALLS.load(Ordering::SeqCst), 1, "the stage ran once ({side})");
    }
    // A stage that panics: the Module's panic fails the Run (the reason does not name the model: a Ceiling).
    for side in ["tx", "rx"] {
        PANIC_CALLS.store(0, Ordering::SeqCst);
        let (reason, cleanup) = failed_with(&format!("u-k1-panic-{side}"), side, vec![named("test.panic")], test_stages());
        assert_eq!(reason, "KC-30: radio: a Module panicked");
        assert_eq!(cleanup, 0, "the Run was ended in order ({side})");
        assert_eq!(PANIC_CALLS.load(Ordering::SeqCst), 1, "the stage ran once ({side})");
    }
}

#[test]
fn mr_44_a_stage_make_that_panics_at_prepare_fails_the_prepare() {
    let (manifest, _temp) = manifest_of("u-k2", "x3xx", 0, "tx", vec![named("test.panic_make")], test_stages(), None);
    let Termination::Failed { stage, reason } = &manifest.termination.reason else { panic!("the Run did not fail: {:?}", manifest.termination.reason) };
    assert_eq!(*stage, ezsdr_kernel::run::Stage::Prepare, "{reason}");
    assert_eq!(reason, "KC-12: fragment radio: a Module panicked");
    // Not asserted: a MockRadio whose prepare failed answers the cleanup's Stop with `MR-25: not prepared`, a cleanup failure older than U (any prepare refusal, Phase 2).
}

#[test]
fn ch_13_a_stage_run_is_reproduced_by_its_seed() {
    let chain = || vec![json!({ "model": "lab.phase_noise", "hash": "lab.phase_noise 1", "linewidth_hz": 1.0e4 })];
    // `ideal` has no random local oscillator, so without a stage the seed changes nothing in the capture: what differs between seeds is the stage's own stream (an `x3xx` LO phase follows the seed too).
    let capture_of = |name: &str, seed: u64, chain: Vec<Value>| {
        let (manifest, _temp) = manifest_of(name, "ideal", seed, "rx", chain.clone(), lab::stages(), Some(8_000));
        assert!(!matches!(manifest.termination.reason, Termination::Failed { .. }), "{:?}", manifest.termination.reason);
        let environment = &manifest.binding.body["environment"]["sim.radios"]["radio"]["rx"]["0"]["stages"];
        assert_eq!(environment, &Value::Array(chain), "the Manifest keeps the stage as written, `model` and `hash` included");
        let samples = rig::read_capture(artifact(&manifest, "rec", 0), 1).remove(0);
        samples.iter().flat_map(|(re, im)| [re.to_bits(), im.to_bits()]).collect::<Vec<u32>>()
    };
    assert_eq!(capture_of("u-k3-n7", 7, vec![]), capture_of("u-k3-n8", 8, vec![]), "without a stage the seed changes nothing");
    let (a, again, other) = (capture_of("u-k3-a", 7, chain()), capture_of("u-k3-b", 7, chain()), capture_of("u-k3-c", 8, chain()));
    assert!(a.iter().any(|&bits| bits != 0), "the burst reached the capture");
    assert_eq!(a, again, "the same seed gives the same capture");
    assert_ne!(a, other, "another seed gives another capture: the stage's random stream follows the seed");
}
