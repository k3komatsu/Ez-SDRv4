//! S1a-3, MR-44 on the Kernel's path: a stage that gives a non-finite sample fails the Run with its reason, and the Run still ends cleanly.

mod support;

use std::collections::BTreeMap;

use ezsdr_acceptance::{experiments, rig};
use ezsdr_kernel::run::Termination;
use serde_json::json;
use support::{T0, finish_at, root, spec_run};

/// A Spec Run of one transmit burst of constant samples on a loopback `radio`, with `chain` on the transmit (`side` "tx") or receive channel 0.
fn failed_run(name: &str, side: &str, chain: Vec<serde_json::Value>) -> (String, usize) {
    let (bytes, waveform) = experiments::waveform_of(&vec![(0.5, 0.0); 1_000]);
    let spec = experiments::transmit(1.0e6, &waveform, false, "drop_and_flag", 5_000, None);
    let environment = json!({
        "sim.seed": 0,
        "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] },
        "sim.radios": { "radio": { side: { "0": { "stages": chain } } } },
    });
    let temp = rig::TempDir::new(name);
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, environment);
    let run = spec_run(&temp, &spec, &profile, BTreeMap::from([(waveform.hash, bytes)]));
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 20_000_000);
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
