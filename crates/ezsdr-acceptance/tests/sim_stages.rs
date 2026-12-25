//! S1a-3, MR-44 on the Kernel's path: a stage that gives a non-finite sample, or panics, fails the Run with its reason, and the Run still ends cleanly (S1a-3, U-3); a stage run is reproduced by its seed (CH-13).

mod support;

use std::collections::BTreeMap;

use std::sync::atomic::{AtomicUsize, Ordering};

use ezsdr_acceptance::{experiments, lab, rig};
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::run::Termination;
use ezsdr_sim::frontend::{Air, FrontEnd, FrontEndContext, Rf, Tone};
use ezsdr_sim::stage::{Begin, Iq, Make, Stage, StageImpl};
use serde_json::{Value, json};
use support::{T0, artifact, finish_at, root, section, source, spec_run_with_stages};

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
    let run = spec_run_with_stages(&spec, &profile, BTreeMap::from([(waveform.hash.unwrap(), bytes)]), stages);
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
    // MA-7: the cleanup still stops the radio whose prepare failed, and that is no failure of its own (#165).
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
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

/// The front-end tests share the counters above; one runs at a time.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

static RECEIVES: AtomicUsize = AtomicUsize::new(0);
static FAIL_AT: AtomicUsize = AtomicUsize::new(usize::MAX);
static PANIC_AT: AtomicUsize = AtomicUsize::new(usize::MAX);

/// A front end whose `receive` counts its calls: the `FAIL_AT`-th reads `tx(9, 0)` and throws the value away (MR-45), the `PANIC_AT`-th panics.
struct Reader;

impl FrontEnd for Reader {
    fn window(&self) -> u32 {
        0
    }

    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>) {
        out.extend(rf.tx(port, 0));
    }

    fn receive(&self, _channel: u16, own_frequency_hz: f64, rf: &Rf, air: &Air) -> Iq {
        let n = RECEIVES.fetch_add(1, Ordering::SeqCst) + 1;
        if n == FAIL_AT.load(Ordering::SeqCst) {
            let _ = rf.tx(9, 0);
        }
        if n == PANIC_AT.load(Ordering::SeqCst) {
            panic!("test.fe: a front end that panics");
        }
        air.hear(own_frequency_hz, 0)
    }
}

fn front_ends() -> Vec<StageImpl> {
    vec![test_stage("test.fe", Make::FrontEnd(|_: &Value, _: &FrontEndContext| Ok(Box::new(Reader))))]
}

/// A Spec Run of one burst on a loopback `radio` with a `test.fe` front end whose `n`-th receive fails (or panics) and the Run's end at `T0 + end`.
fn front_end_run(name: &str, fail_at: usize, panic_at: usize, end: i64) -> (Manifest, rig::TempDir) {
    front_end_run_ended(name, fail_at, panic_at, end, false)
}

/// As [`front_end_run`]; with `mid_block` the Run ends by `advance_to(end)` then `finish`, which books `end` as a wakeup, so a block in progress is published by the Orderly Stop's own `stop_at`.
fn front_end_run_ended(name: &str, fail_at: usize, panic_at: usize, end: i64, mid_block: bool) -> (Manifest, rig::TempDir) {
    RECEIVES.store(0, Ordering::SeqCst);
    FAIL_AT.store(fail_at, Ordering::SeqCst);
    PANIC_AT.store(panic_at, Ordering::SeqCst);
    let (bytes, waveform) = experiments::waveform_of(&vec![(0.5, 0.0); 1_000]);
    let spec = experiments::transmit(1.0e6, &waveform, false, "drop_and_flag", 5_000, None);
    let environment = json!({
        "sim.seed": 0,
        "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] },
        "sim.radios": { "radio": { "frontend": { "model": "test.fe", "hash": "test.fe 1", "k": 3 } } },
    });
    let temp = rig::TempDir::new(name);
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, environment);
    let run = spec_run_with_stages(&spec, &profile, BTreeMap::from([(waveform.hash.unwrap(), bytes)]), front_ends());
    let clock = root(&run);
    let manifest = if mid_block { support::end_session(run, clock, T0 + end) } else { finish_at(run, clock, T0 + end) };
    (manifest, temp)
}

/// MR-45, KC-30, SE-6: a front end that fails fails the Run with the radio and the model in the reason, the Run ends in order, and the Manifest keeps the front end as written.
#[test]
fn mr_45_a_front_end_failure_fails_the_run() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|error| error.into_inner());
    let (manifest, _temp) = front_end_run("c-k1", 3_000, usize::MAX, 20_000_000);
    let Termination::Failed { reason, .. } = &manifest.termination.reason else { panic!("the Run did not fail: {:?}", manifest.termination.reason) };
    assert_eq!(reason, "KC-30: radio: MR-45: sim.radios.radio.frontend (test.fe) read tx(9, 0), beyond its 2 transmit channels");
    assert_eq!(manifest.termination.cleanup_failures.len(), 0, "the Run was ended in order");
    assert_eq!(RECEIVES.load(Ordering::SeqCst), 3_000, "nothing called the front end after the failure");
    assert_eq!(manifest.binding.body["environment"]["sim.radios"]["radio"]["frontend"], json!({ "model": "test.fe", "hash": "test.fe 1", "k": 3 }));
}

/// MR-45, KC-30: a Run that ends in the middle of a block (`advance_to` books the end, then `finish`) publishes the rest of that block in the Orderly Stop's own `stop_at`; a front end that fails there is a
/// cleanup failure of the step that stops the providers, the Run itself is not failed, and the receive segment still has its end row (K2; K2b is the failure the rounds meet first).
#[test]
fn mr_45_the_orderly_stop_reports_a_cleanup_failure() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|error| error.into_inner());
    let (clean, _temp) = front_end_run_ended("c-k2-clean", usize::MAX, usize::MAX, 2_500_000, true);
    assert!(!matches!(clean.termination.reason, Termination::Failed { .. }));
    assert_eq!(RECEIVES.load(Ordering::SeqCst), 2_500, "(hand) one block of 2 000 and the 500 samples of the Stop's tail");
    let (manifest, _temp) = front_end_run_ended("c-k2", 2_250, usize::MAX, 2_500_000, true);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: ezsdr_kernel::run::StopCause::Client {} });
    let failures = &manifest.termination.cleanup_failures;
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].reason, "MR-45: sim.radios.radio.frontend (test.fe) read tx(9, 0), beyond its 2 transmit channels");
    assert_eq!(failures[0].step, ezsdr_kernel::run::CleanupStep::StopProviders);
    assert_eq!(failures[0].fragment, Some(ezsdr_kernel::spec::Ident::parse("radio").unwrap()));
    assert!(!failures[0].timed_out);
    assert_eq!(RECEIVES.load(Ordering::SeqCst), 2_250, "nothing called the front end after the failure");
    let segments = section(&manifest, "mock", "ezsdr.radio.mock.segments").as_array().unwrap();
    let rx: Vec<_> = segments.iter().filter(|row| row["direction"] == "rx").collect();
    assert_eq!(rx.len(), 1);
    assert_eq!(rx[0]["ended_at"]["ticks"], 2_002_500_000i64, "the receive segment ends at the Stop's instant: {rx:?}");
}

/// MR-45, KC-30: a failure at the last receive of a Run that `finish_at` ends on a block's own wakeup is a failure of the Run: no round is left for the Stop to publish (K2b; the Stop's own publish is K2).
#[test]
fn mr_45_the_last_receive_fails_the_run() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|error| error.into_inner());
    let (clean, _temp) = front_end_run("c-k2b-clean", usize::MAX, usize::MAX, 20_000_000);
    assert!(!matches!(clean.termination.reason, Termination::Failed { .. }));
    let last = RECEIVES.load(Ordering::SeqCst);
    assert_eq!(last, 22_000, "(hand) the receives of the Run");
    let (manifest, _temp) = front_end_run("c-k2b", last, usize::MAX, 20_000_000);
    let Termination::Failed { reason, .. } = &manifest.termination.reason else { panic!("the Run did not fail: {:?}", manifest.termination.reason) };
    assert_eq!(reason, "KC-30: radio: MR-45: sim.radios.radio.frontend (test.fe) read tx(9, 0), beyond its 2 transmit channels");
    assert_eq!(manifest.termination.cleanup_failures.len(), 0);
    let segments = section(&manifest, "mock", "ezsdr.radio.mock.segments").as_array().unwrap();
    assert!(segments.iter().any(|row| row["direction"] == "rx" && row["ended_at"].is_object()), "the receive segment has its end row: {segments:?}");
}

static READS: std::sync::Mutex<BTreeMap<String, usize>> = std::sync::Mutex::new(BTreeMap::new());

/// A front end of the radio named in its parameters (`"radio"`): its first `receive` fails (MR-45), and every call is counted by radio.
struct FailsFirst {
    radio: String,
    /// "fail" (MR-45), "panic" or "none", in the first `receive`.
    how: String,
}

impl FrontEnd for FailsFirst {
    fn window(&self) -> u32 {
        0
    }

    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>) {
        if self.how == "radiate-panic" {
            panic!("test.fe2: a radiate that panics");
        }
        out.extend(rf.tx(port, 0));
    }

    fn receive(&self, _channel: u16, own_frequency_hz: f64, rf: &Rf, air: &Air) -> Iq {
        let n = {
            let mut reads = READS.lock().unwrap_or_else(|error| error.into_inner());
            let entry = reads.entry(self.radio.clone()).or_default();
            *entry += 1;
            *entry
        };
        if n == 1 && self.how == "fail" {
            let _ = rf.tx(9, 0);
        }
        if n == 1 && self.how == "panic" {
            panic!("test.fe2: a front end that panics");
        }
        air.hear(own_frequency_hz, 0)
    }
}

fn two_readers(x: &str, readers: [&str; 2], ids: [&str; 2], lost: Option<&str>, how: &str) -> (Manifest, rig::TempDir) {
    READS.lock().unwrap_or_else(|error| error.into_inner()).clear();
    let (bytes, waveform) = experiments::waveform_of(&vec![(0.5, 0.0); 3_000]);
    let mut spec = experiments::link(x, readers[0], 1.0e6, &waveform, 10_000, 20_000);
    let second = spec["resources"][readers[0]].clone();
    spec["resources"][readers[1]] = second;
    let mut environment = json!({
        "sim.seed": 0,
        "sim.channel": { "couplings": [
            { "tx": x, "tx_channel": 0, "rx": readers[0], "rx_channel": 0, "gain_db": 0.0, "delay_ns": 1_000 },
            { "tx": x, "tx_channel": 0, "rx": readers[1], "rx_channel": 0, "gain_db": 0.0, "delay_ns": 1_000 }
        ] },
        "sim.radios": {
            readers[0]: { "frontend": { "model": "test.fe2", "hash": "test.fe2 1", "radio": readers[0], "how": how } },
            readers[1]: { "frontend": { "model": "test.fe2", "hash": "test.fe2 1", "radio": readers[1], "how": how } }
        },
    });
    if how == "radiate-panic" {
        // The transmitter has the front end; the readers have none.
        environment["sim.radios"] = json!({ x: { "frontend": { "model": "test.fe2", "hash": "test.fe2 1", "radio": x, "how": how } } });
    }
    if let Some(target) = lost {
        environment["sim.faults"] = json!([{ "at_ns": 1_999_001, "fault": "device_lost", "target": target }]);
    }
    let mut output = spec["outputs"][0].clone();
    output["id"] = json!("rec2");
    output["feed"] = experiments::rx_feed(readers[1], 0);
    spec["outputs"].as_array_mut().unwrap().push(output);
    let temp = rig::TempDir::new("c-f5");
    let mut profile = rig::link_profile("x3xx", x, readers[0], false, &temp.0, environment);
    let mut first = profile["bindings"][readers[0]].clone();
    first["selector"]["id"] = json!(ids[0]);
    profile["bindings"][readers[0]] = first;
    let mut other = profile["bindings"][readers[0]].clone();
    other["selector"]["id"] = json!(ids[1]);
    profile["bindings"][readers[1]] = other;
    let mut recorder = profile["bindings"]["rec"].clone();
    recorder["selector"]["dir"] = json!(temp.0.join("rec2").to_string_lossy());
    std::fs::create_dir_all(temp.0.join("rec2")).unwrap();
    profile["bindings"]["rec2"] = recorder;
    let link = profile["placements"]["links"][0].clone();
    let mut second = link.clone();
    second["from"]["component"] = json!(readers[1]);
    second["to"]["component"] = json!("rec2");
    profile["placements"]["links"].as_array_mut().unwrap().push(second);
    let stages = vec![test_stage(
        "test.fe2",
        Make::FrontEnd(|params: &Value, _: &FrontEndContext| Ok(Box::new(FailsFirst { radio: params["radio"].as_str().unwrap().to_owned(), how: params["how"].as_str().unwrap().to_owned() }))),
    )];
    let run = spec_run_with_stages(&spec, &profile, BTreeMap::from([(waveform.hash.unwrap(), bytes)]), stages);
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 25_000_000);
    (manifest, temp)
}

/// MR-45, MA-30, KC-32 (the premise of KL-63 item 13): two readers fail in the same round and a third radio loses its device in it, whichever of the names sorts first. The reason names the reader the round
/// steps first (by fragment name: `["b", "c"]` names `b`, `["d", "c"]` names `c` though `d` is the first coupling and link), the other's failure is in `termination.also`, `DEVICE_LOST` is delivered once with the
/// failing round's time and the Run's `also` has the Policy stop; the round's blocks tell it was one round: the readers publish 1 block with only the loss and none with the failure (with both, none).
#[test]
fn mr_45_two_readers_and_a_device_loss() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|error| error.into_inner());
    let lost = ezsdr_kernel::event::EventKind::parse(ezsdr_kernel::event::EventKind::DEVICE_LOST).unwrap();
    let text = |radio: &str| format!("KC-30: {radio}: MR-45: sim.radios.{radio}.frontend (test.fe2) read tx(9, 0), beyond its 2 transmit channels");
    for (readers, ids, first, second) in [(["b", "c"], ["dev_b", "dev_c"], "b", "c"), (["d", "c"], ["dev_1", "dev_2"], "c", "d")] {
        let blocks = |m: &Manifest| section(m, ids[0], "ezsdr.radio.mock.stats")["rx_blocks"].as_u64().unwrap();
        let (mr45_only, _t1) = two_readers("a", readers, ids, None, "fail");
        let (loss_only, _t2) = two_readers("a", readers, ids, Some("a"), "none");
        assert_eq!((blocks(&mr45_only), blocks(&loss_only)), (0, 1), "{readers:?}");
        for x in ["a", "z"] {
            let (combined, _t) = two_readers(x, readers, ids, Some(x), "fail");
            assert_eq!(blocks(&combined), blocks(&mr45_only), "the loss is in the failing round: no block more than the failure alone ({readers:?}, radio {x})");
            let Termination::Failed { reason, .. } = &combined.termination.reason else { panic!("{:?}", combined.termination.reason) };
            assert_eq!(*reason, text(first), "the reader stepped first is named ({readers:?}, {x} lost)");
            assert_eq!(combined.termination.also.len(), 2, "{:?}", combined.termination.also);
            assert!(matches!(&combined.termination.also[0], Termination::Failed { reason, .. } if *reason == text(second)), "{:?}", combined.termination.also);
            assert_eq!(combined.termination.also[1], Termination::Stopped { cause: ezsdr_kernel::run::StopCause::Policy { event: lost.clone() } });
            let delivered: Vec<_> = combined.events.delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).collect();
            assert_eq!(delivered.len(), 1);
            assert_eq!(delivered[0].source, source("dev_tx"));
            assert_eq!(delivered[0].time.ticks_in(delivered[0].time.domain()).unwrap(), 2_001_999_001, "the failing round's instant");
            let reads = READS.lock().unwrap().clone();
            assert_eq!(
                (reads.get("b").copied(), reads.get("c").copied(), reads.get("d").copied()),
                if readers[0] == "b" { (Some(1), Some(1), None) } else { (None, Some(1), Some(1)) },
                "each reader was called once ({readers:?}, {x})"
            );
        }
    }
}

/// MR-45, KC-32 (the limit of KL-63 item 13): a device loss of the failing reader itself, at the tick of its failing round, is not delivered: its step fails first and the failure mark stops its fault handling. Only a device loss
/// reported by another radio in the round is kept (the test before).
#[test]
fn mr_45_the_failing_reader_s_own_device_loss_is_not_delivered() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|error| error.into_inner());
    let delivered = |m: &Manifest| m.events.delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count();
    let (control, _t) = two_readers("a", ["b", "c"], ["dev_b", "dev_c"], Some("b"), "none");
    assert_eq!(delivered(&control), 1, "the same loss of `b` is delivered when `b` does not fail");
    let (manifest, _temp) = two_readers("a", ["b", "c"], ["dev_b", "dev_c"], Some("b"), "fail");
    let Termination::Failed { reason, .. } = &manifest.termination.reason else { panic!("{:?}", manifest.termination.reason) };
    assert_eq!(*reason, "KC-30: b: MR-45: sim.radios.b.frontend (test.fe2) read tx(9, 0), beyond its 2 transmit channels");
    assert_eq!(delivered(&manifest), 0, "no DEVICE_LOST of the failing reader");
}

/// MR-45, KC-30: the transmitter `a`'s `radiate` panics inside the field of `b`, a reader without a front end of its own: the Run fails with the reader's name, not the transmitter's.
#[test]
fn mr_45_a_panic_names_the_reader() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|error| error.into_inner());
    let (manifest, _temp) = two_readers("a", ["b", "c"], ["dev_b", "dev_c"], None, "radiate-panic");
    let Termination::Failed { reason, .. } = &manifest.termination.reason else { panic!("the Run did not fail: {:?}", manifest.termination.reason) };
    assert_eq!(reason, "KC-30: b: a Module panicked");
}
