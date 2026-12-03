//! EA-7, HD-14a: the acceptance rig holds no capture memory, so a Run it assembles refuses an in-memory request.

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
        "action": { "kind": "update_parameter", "target": { "kind": "output", "output": "rec" }, "key": "sink.capture_in_memory_samples", "value": 100 }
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
