//! NX-9 in the Simulation class: a Spec whose responder declares a `timing.budget` runs as the
//! same Spec without one (Phase 10 stage B). The carrier is Phase 5's Mini Reactive Radio, as
//! `reactive.rs` builds it; the budget is 1 ns, smaller than any step, so a Simulation that
//! charged or checked it would show it.

mod support;

use std::collections::BTreeMap;

use ezsdr_acceptance::{experiments, responder, rig};
use ezsdr_kernel::event::{EventKind, EventSource};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::spec::Ident;
use serde_json::{Value, json};
use support::{T0, artifact, finish_at, root};

/// One PING at transmit sample 10 000, answered after 5 ms (reactive.rs's default carrier).
fn ping_pong(temp: &rig::TempDir, budget_ns: Option<i64>) -> Manifest {
    let ping = experiments::waveform_of(&vec![(0.5_f32, 0.0_f32); 1_000]);
    let (pong_bytes, mut pong_ref) = experiments::waveform_of(&vec![(0.0_f32, 0.5_f32); 500]);
    pong_ref.id = Ident::parse("pong").unwrap();
    let hash = responder::impl_hash();
    let mut spec = experiments::ping_pong("a", "b", 1.0e6, &ping.1, &pong_ref, 10_000, 5_000_000, "drop_and_flag", 20_000, (responder::IMPL_ID, &hash));
    if let Some(ns) = budget_ns {
        spec["graph"]["components"]["responder"]["timing"] = json!({ "budget": { "duration": { "domain": ClockDomainId::HOST_MONOTONIC, "ticks": ns } } });
    }
    let channel = json!({ "couplings": [
        { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": -6.0, "delay_ns": 1_000 },
        { "tx": "b", "tx_channel": 0, "rx": "a", "rx_channel": 0, "gain_db": -6.0, "delay_ns": 1_000 }
    ] });
    let profile = rig::ping_pong_profile("x3xx", "a", "b", false, &temp.0, json!({ "sim.seed": 0, "sim.channel": channel }));
    let inputs = BTreeMap::from([(ping.1.hash.clone().unwrap(), ping.0), (pong_ref.hash.clone().unwrap(), pong_bytes)]);
    let run = support::spec_run(temp, &spec, &profile, inputs);
    let clock = root(&run);
    finish_at(run, clock, T0 + 25_000_000)
}

/// The projection without the `spec` section (the Spec's hash and its body): a budget is in the
/// document, so those two differ by construction, and a diff of the two projections shows no other
/// top-level field does (checked when the test was written).
fn normalised(manifest: &Manifest) -> Value {
    let mut value = rig::determinism_projection(manifest);
    let object = value.as_object_mut().unwrap();
    for key in SPEC_IDENTITY {
        object.remove(*key);
    }
    value
}

const SPEC_IDENTITY: &[&str] = &["spec"];

#[test]
fn nx_09_a_budgeted_simulation_run_equals_an_unbudgeted_one() {
    let temp = rig::TempDir::new("nx-09-budget");
    let plain = ping_pong(&temp, None);
    let budgeted = ping_pong(&temp, Some(1));
    // The budget is in the document, so the Spec's identity is the one thing that differs.
    assert_ne!(serde_json::to_value(&plain).unwrap()["spec"], serde_json::to_value(&budgeted).unwrap()["spec"], "the budget reached the recorded Spec");
    assert_eq!(normalised(&plain), normalised(&budgeted), "a declared budget changes nothing in Simulation (NX-9, PO-11)");
    // The Responder really ran and answered, so the equality is not of two empty Runs.
    assert_eq!(artifact(&budgeted, "rec", 0).id.as_str(), "rec");
    assert!(
        !budgeted.events.counters.iter().any(|row| matches!(row.source, EventSource::Component { .. }) && row.kind.as_str() == EventKind::PROCESSOR_DEADLINE_MISS),
        "Simulation plans no deadline-miss row for a component: {:?}",
        budgeted.events.counters
    );
}
