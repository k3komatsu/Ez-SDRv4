//! HD-10, HD-14a: a Spec's scheduled captures, and the acceptance rig, which holds no capture memory, so a Run it assembles refuses an in-memory one.

mod support;

use std::collections::BTreeMap;

use ezsdr_acceptance::{experiments, rig};
use serde_json::json;
use support::{T0, delivered_of, finish_at, root, spec_run};

#[test]
fn ea_13_the_acceptance_rig_holds_no_store() {
    let temp = rig::TempDir::new("no-store");
    let mut spec = experiments::receive(1, 1.0e6, 1.0e9, Some(1_000));
    spec["schedule"] = json!([{
        "at": { "clock": "radio", "offset_ticks": 5_000 },
        "action": { "kind": "command", "target": { "kind": "output", "output": "rec" }, "ns": "sink", "verb": "capture", "params": { "sink.capture_samples": 100, "sink.in_memory": true } }
    }]);
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let run = spec_run(&temp, &spec, &profile, BTreeMap::new());
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 20_000_000);
    let rejected = delivered_of(&manifest, "sink.REQUEST_REJECTED");
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert!(rejected[0].payload["reason"].as_str().unwrap().contains("HD-14: this Run holds no capture in memory"), "{:?}", rejected[0].payload);
    let artifacts: Vec<_> = manifest.artifacts.values().flatten().collect();
    assert!(artifacts.iter().all(|artifact| artifact.uri.starts_with("file://")), "no mem: artifact: {artifacts:?}");
}

/// A `sink.capture` of `n` samples into `rec`, `offset` radio ticks after the start.
fn capture_at(offset: i64, n: i64) -> serde_json::Value {
    json!({
        "at": { "clock": "radio", "offset_ticks": offset },
        "action": { "kind": "command", "target": { "kind": "output", "output": "rec" }, "ns": "sink", "verb": "capture", "params": { "sink.capture_samples": n } }
    })
}

#[test]
fn hd_10_scheduled_captures_beside_a_retune_are_served_in_schedule_order() {
    let temp = rig::TempDir::new("scheduled-captures");
    let mut spec = experiments::receive(1, 1.0e6, 1.0e9, None);
    // A retune and two captures at one instant: the captures are served one after another, and neither stands in the configuration.
    spec["schedule"] = json!([
        { "at": { "clock": "radio", "offset_ticks": 5_000 },
          "action": { "kind": "update_parameter", "target": { "kind": "resource", "resource": "radio", "path": "" }, "key": "radio.rx.c0.frequency_hz", "value": 1.1e9 } },
        capture_at(5_000, 100),
        capture_at(5_000, 50),
    ]);
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let run = spec_run(&temp, &spec, &profile, BTreeMap::new());
    assert!(!format!("{:?}", run.effective()).contains("sink."), "{:?}", run.effective());
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 20_000_000);
    assert!(delivered_of(&manifest, "sink.REQUEST_REJECTED").is_empty());
    let spans: Vec<_> = manifest.artifacts.values().flatten().map(|artifact| (artifact.continuity[0].first.ticks_in(artifact.continuity[0].domain).unwrap(), artifact.size_bytes)).collect();
    assert_eq!(spans.len(), 2, "{spans:?}");
    assert_eq!((spans[1].0 - spans[0].0, spans[0].1, spans[1].1), (100, 800, 400), "{spans:?}");
}

#[test]
fn rs_52_a_scheduled_update_of_the_capture_count_is_refused_and_shows_the_command() {
    let temp = rig::TempDir::new("old-form");
    let mut spec = experiments::receive(1, 1.0e6, 1.0e9, None);
    spec["schedule"] = json!([{
        "at": { "clock": "radio", "offset_ticks": 5_000 },
        "action": { "kind": "update_parameter", "target": { "kind": "output", "output": "rec" }, "key": "sink.capture_samples", "value": 100 }
    }]);
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let run = spec_run(&temp, &spec, &profile, BTreeMap::new());
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 20_000_000);
    let text = serde_json::to_string(&manifest.run.transitions).unwrap();
    assert!(text.contains("RS-52: schedule entry updates sink.capture_samples, which declares no update class; an operation asks for it: {\\\"kind\\\": \\\"command\\\""), "{text}");
    assert!(text.contains("its verb one of capture, cancel"), "{text}");
}
