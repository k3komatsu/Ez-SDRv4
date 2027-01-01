mod support;

use std::collections::BTreeMap;

use ezsdr_acceptance::{experiments, rig};
use ezsdr_kernel::event::EventKind;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::run::{CleanupMode, RunState, Stage, StopCause, Termination};
use ezsdr_kernel::session::{Outcome, SessionAction};
use ezsdr_kernel::spec::{Ident, Key, Namespace, Scalar, Value};
use ezsdr_kernel::time::TimePoint;
use ezsdr_radio::payloads::{RxOverflowCause, RxOverflowPayload};
use serde_json::json;
use support::{T0, artifact, asking, end_session, finish_at, finish_checked, loopback_run, output, resource, root, section, session_run, source, spec_run};

/// MR-17's overflow restart gap from the x3xx profile, in root ticks (the acceptance root is 1 GHz).
fn gap_ns() -> i64 {
    ezsdr_radio::x3xx::timing().overflow_restart_gap_ns
}

/// RM-17's bound G + w at the tests' 1 MS/s: 140 000 + 4 996 samples (one 1 996-sample packet plus the 3 ms allowance), a literal pinned by `rm_17_the_restart_bound_is_the_gap_plus_the_receive_wait`.
fn gap_samples() -> i64 {
    144_996
}

fn complete(spec: &serde_json::Value, profile_name: &str, selector: serde_json::Value, environment: serde_json::Value, test: &str, horizon: i64) -> Manifest {
    let temp = rig::TempDir::new(test);
    let profile = rig::spec_profile(profile_name, selector, &temp.0, environment);
    let run = spec_run(&temp, spec, &profile, Default::default());
    let clock = root(&run);
    finish_at(run, clock, T0 + horizon)
}

#[test]
fn v58_01_one_spec_two_mock_profiles() {
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(10_000));
    let left = complete(&spec, "x3xx", json!({ "id": "mock" }), json!({}), "v58-01-x310", 20_000_000);
    let right = complete(&spec, "ideal", json!({ "id": "mock" }), json!({}), "v58-01-ideal", 20_000_000);
    assert_eq!(left.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert_eq!(right.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert_eq!(left.artifacts.len(), 1);
    assert_eq!(right.artifacts.len(), 1);
    assert_eq!(artifact(&left, "rec", 0).size_bytes, 80_000);
    assert_eq!(artifact(&right, "rec", 0).size_bytes, 80_000);
    assert!(!artifact(&left, "rec", 0).partial);
    assert!(!artifact(&right, "rec", 0).partial);
    assert_eq!(left.spec.body, right.spec.body);
}

#[test]
fn v58_02_ten_virtual_seconds_run_faster_than_wall_clock() {
    let temp = rig::TempDir::new("v58-02");
    let spec = experiments::receive(1, 1.0e6, 1.0e9, None);
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let mut run = spec_run(&temp, &spec, &profile, Default::default());
    let clock = root(&run);
    let began = std::time::Instant::now();
    run.run_until_end(ezsdr_kernel::time::TimePoint::new(clock, T0 + 10_000_000_000)).unwrap();
    assert!(began.elapsed().as_secs() < 10);
    assert!(run.now().ticks_in(run.now().domain()).unwrap() >= T0 + 10_000_000_000);
    let manifest = finish_checked(run);
    let stats = section(&manifest, "mock", "ezsdr.radio.mock.stats");
    let samples = stats["rx_samples"].as_u64().unwrap();
    assert!((10_000_000..=10_010_000).contains(&samples));
}

#[test]
fn v58_10_experiments_name_no_mock_type() {
    // The experiments and, since Phase 5, the responder component: application logic,
    // which speaks the Kernel contract and — the responder — the native Executor's
    // component ABI, and names no Mock (GX-6).
    let sources = [
        ("experiments.rs", include_str!("../src/experiments.rs"), &["use ezsdr_kernel", "use serde_json", "use std"][..]),
        ("responder.rs", include_str!("../src/responder.rs"), &["use ezsdr_kernel", "use ezsdr_exec_native", "use serde_json", "use std"][..]),
        ("beacon.rs", include_str!("../src/beacon.rs"), &["use ezsdr_kernel", "use ezsdr_exec_native", "use serde_json", "use std"][..]),
        ("pdu_chain.rs", include_str!("../src/pdu_chain.rs"), &["use ezsdr_kernel", "use ezsdr_exec_native", "use ezsdr_hostmem", "use serde_json", "use std"][..]),
    ];
    for (file, source, allowed) in sources {
        // The chain's detector and answering component reuse the responder's helpers: a path to another piece of application logic, not to the rig.
        let source = source.replace("crate::responder::", "responder::");
        let source = source.as_str();
        // `crate::` and `super::` would reach the rig, which builds the simulated radios
        // (Review G, P2-4).
        for forbidden in ["mock", "Mock", "x310", "ideal", "sim-engine", "sim_engine", "ezsdr_mock_radio", "pub use", "crate::", "super::"] {
            assert!(!source.contains(forbidden), "{file}: found forbidden name {forbidden}");
        }
        // Every crate path, not only a `use` line: an inline `ezsdr_radio::…` is a
        // dependency too (Review F, P2-5).
        let crates: Vec<&str> = allowed.iter().map(|prefix| prefix.trim_start_matches("use ")).collect();
        for (at, _) in source.match_indices("ezsdr_") {
            let name: String = source[at..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            assert!(crates.contains(&name.as_str()), "{file}: names crate {name}");
        }
        for line in source.lines().filter(|line| line.trim_start().starts_with("use ")) {
            assert!(allowed.iter().any(|prefix| line.trim_start().starts_with(prefix)), "{file}: unexpected import: {line}");
        }
    }
    // Since Phase 6 the Python package and its examples: they name Vocabulary keys, verbs
    // and event kinds, and no Module, device profile or simulation section (EA-18, GY-6).
    let python = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../python");
    let mut scanned = 0;
    for dir in ["ezsdr", "examples"] {
        for entry in std::fs::read_dir(python.join(dir)).expect("the Python sources are readable") {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "py") {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            for forbidden in [
                "mock",
                "Mock",
                "x310",
                "ideal",
                "sim-engine",
                "sim_engine",
                "sim.channel",
                "sim.seed",
                "sim.faults",
                "sim.radios",
                "ezsdr.radio",
                "ezsdr.sink",
                "ezsdr.sim",
                "ezsdr.link",
                "ezsdr.exec",
            ] {
                assert!(!source.contains(forbidden), "{}: found forbidden name {forbidden}", path.display());
            }
            scanned += 1;
        }
    }
    assert!(scanned >= 6, "the Python package and examples, bench_loopback.py included, were found ({scanned} files)");
}

#[test]
fn v58_03_same_seed_same_manifest_projection() {
    let temp = rig::TempDir::new("v58-03-same");
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(20_000));
    let selector = json!({ "id": "mock", "block_len_jitter": true, "rx_test_pattern": "ramp" });
    let first_profile = rig::spec_profile("x3xx", selector.clone(), &temp.0, json!({ "sim.seed": 7 }));
    let mut first = spec_run(&temp, &spec, &first_profile, BTreeMap::new());
    let clock = root(&first);
    first.advance_to(TimePoint::new(clock, T0 + 25_000_000)).unwrap();
    let first = finish_checked(first);
    let second_profile = rig::spec_profile("x3xx", selector, &temp.0, json!({ "sim.seed": 7 }));
    let mut second = spec_run(&temp, &spec, &second_profile, BTreeMap::new());
    let clock = root(&second);
    second.advance_to(TimePoint::new(clock, T0 + 25_000_000)).unwrap();
    let second = finish_checked(second);
    assert_eq!(rig::determinism_projection(&first), rig::determinism_projection(&second));
}

#[test]
fn v58_03_the_seed_changes_block_boundaries_not_data() {
    let temp = rig::TempDir::new("v58-03-seeds");
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(20_000));
    let selector = json!({ "id": "mock", "block_len_jitter": true, "rx_test_pattern": "ramp" });
    let run_seed = |seed| {
        let profile = rig::spec_profile("x3xx", selector.clone(), &temp.0, json!({ "sim.seed": seed }));
        let mut run = spec_run(&temp, &spec, &profile, BTreeMap::new());
        let clock = root(&run);
        run.advance_to(TimePoint::new(clock, T0 + 25_000_000)).unwrap();
        finish_checked(run)
    };
    let seven = run_seed(7);
    let eight = run_seed(8);
    assert_eq!(artifact(&seven, "rec", 0).hash, artifact(&eight, "rec", 0).hash);
    assert_eq!(section(&seven, "mock", "ezsdr.radio.mock.stats")["rx_blocks"], 12);
    assert_eq!(section(&eight, "mock", "ezsdr.radio.mock.stats")["rx_blocks"], 10);
}

#[test]
fn v58_04_mock_events_reach_counters_policy_and_manifest() {
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(100_000));
    let faults = json!({ "sim.faults": [{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }] });
    let horizon = gap_ns() + 1_000_000 + 100_000_000 + 60_000_000;
    let manifest = complete(&spec, "x3xx", json!({ "id": "mock" }), faults.clone(), "v58-04", horizon);
    let rows = &manifest.events.counters;
    assert_eq!(rows.iter().find(|row| row.source == source("mock/rx/s0") && row.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).unwrap().count, 1);
    let events: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).collect();
    assert_eq!(events.len(), 1);
    // MR-37: the Mock raises it on the hot path, as a device's sample path would, so the
    // Manifest holds the object the radio Vocabulary's decoder makes of RM-24's bytes (RS-32d).
    assert!(events[0].payload.is_object(), "{}", events[0].payload);
    assert_eq!(RxOverflowPayload::from_payload(&events[0].payload).unwrap().cause, RxOverflowCause::Overrun);
    assert_eq!(artifact(&manifest, "rec", 0).marks.len(), 1);
    assert_eq!(artifact(&manifest, "rec", 0).marks[0].kind.as_str(), ezsdr_radio::kinds::RX_OVERFLOW);

    let mut stopped = spec.clone();
    stopped["policies"]["failure"] = json!({ "radio.RX_OVERFLOW": "stop" });
    let temp = rig::TempDir::new("v58-04-stop");
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, faults);
    let run = spec_run(&temp, &stopped, &profile, BTreeMap::new());
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + horizon);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: EventKind::parse("radio.RX_OVERFLOW").unwrap() } });
    assert!(manifest.run.transitions.iter().any(|entry| entry.state == RunState::Stopping { mode: CleanupMode::Orderly }));
}

#[test]
fn v58_05_a_loss_after_an_overrun_stops_the_run_and_keeps_the_tail() {
    // S7: an overrun at 1 ms leaves its report unspent (the restart block never came), and the
    // loss at 6 ms ends the Run by Policy. The tail survives it: one `RX_OVERFLOW` at the first
    // sample not delivered, sample 1 000 (the block [0, 1 000) was cut at the overrun's instant,
    // MR-20), with `lost` the distance to the loss's cut — 5 000 = 6 000 − 1 000, 6 ms at
    // 1 MS/s — and the capture holds that prefix and no more: the tail is stamped at its
    // exclusive end, the first sample the cut capture wanted and lost, so it marks it (KC-42).
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(100_000));
    let faults = json!({ "sim.faults": [
        { "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" },
        { "at_ns": 6_000_000, "fault": "device_lost", "target": "radio" }
    ] });
    let manifest = complete(&spec, "x3xx", json!({ "id": "mock" }), faults, "v58-05-tail", 20_000_000);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: EventKind::parse(EventKind::DEVICE_LOST).unwrap() } });
    assert!(manifest.run.transitions.iter().any(|entry| entry.state == RunState::Stopping { mode: CleanupMode::Abort }));
    // The shape first: both faults took effect, the overrun with the profile's 140 000-sample
    // restart gap and the loss with none of its own.
    let rows = section(&manifest, "mock", "ezsdr.radio.mock.faults").as_array().expect("the Mock's fault rows");
    let applied: Vec<(String, bool, u64)> =
        rows.iter().map(|row| (row["fault"].as_str().expect("a fault kind").to_owned(), row["applied"].as_bool().unwrap(), row["lost"].as_u64().unwrap())).collect();
    assert_eq!(applied, [("rx_overflow".to_owned(), true, gap_samples() as u64), ("device_lost".to_owned(), true, 0)], "{rows:?}");
    // One tail, at sample 1 000 of the segment's own clock.
    let overflows: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).collect();
    assert_eq!(overflows.len(), 1, "{:?}", manifest.events.delivered);
    let event = overflows[0];
    assert_eq!(event.source, source("mock/rx/s0"));
    assert_eq!(
        serde_json::to_value(&manifest).unwrap()["events"]["delivered"].as_array().unwrap().iter().find(|e| e["kind"] == ezsdr_radio::kinds::RX_OVERFLOW).unwrap()["payload"],
        serde_json::json!({ "cause": "overrun", "lost": 5_000 }),
        "the Manifest holds the named object"
    );
    assert_eq!(RxOverflowPayload::from_payload(&event.payload).unwrap(), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 5_000 });
    let clock = manifest.clocks.sample_clocks.iter().find(|record| record.stream().is_some_and(|s| s.path() == "mock/rx/s0")).expect("the receive clock");
    assert_eq!(event.time.domain(), clock.domain, "the tail is stamped in the segment's SampleClock");
    assert_eq!(event.time.ticks_in(clock.domain).unwrap(), 1_000, "the first sample not delivered");
    let origin = clock.origin.ticks_in(clock.origin.domain()).unwrap();
    let end = clock.ended_at.expect("the loss ends the stream").ticks_in(clock.root).unwrap();
    assert_eq!((end - origin) / clock.root_ticks_per_tick.num() as i64, 6_000, "the loss's cut, 6 ms at 1 MS/s");
    assert_eq!(manifest.events.delivered.iter().filter(|event| event.kind.as_str() == EventKind::DEVICE_LOST).count(), 1, "one DEVICE_LOST");
    let capture = artifact(&manifest, "rec", 0);
    assert!(capture.partial, "the loss ends the Run while the capture is open");
    assert_eq!(capture.size_bytes, 8_000, "the capture holds the delivered prefix [0, 1 000)");
    assert_eq!(
        capture.marks.iter().map(|mark| (mark.kind.as_str(), mark.time)).collect::<Vec<_>>(),
        [(ezsdr_radio::kinds::RX_OVERFLOW, event.time)],
        "the tail at the cut capture's end marks it (KC-42)"
    );
}

#[test]
fn v58_05_a_capture_that_filled_where_an_overrun_began_is_not_marked() {
    // KC-42: the capture is complete at sample 1 000, where the loss begins: the loss is the next capture's, not its own.
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(1_000));
    let faults = json!({ "sim.faults": [{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }] });
    let manifest = complete(&spec, "x3xx", json!({ "id": "mock" }), faults, "v58-05-full", 20_000_000);
    let overflows: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).collect();
    let [event] = overflows[..] else { panic!("one tail: {:?}", manifest.events.delivered) };
    let capture = artifact(&manifest, "rec", 0);
    assert_eq!((capture.partial, capture.size_bytes), (false, 8_000));
    assert_eq!(capture.continuity[0].end, event.time, "premise: the loss begins at the capture's exclusive end");
    assert!(capture.marks.is_empty(), "{:?}", capture.marks);
}

#[test]
fn v58_05_device_lost_aborts_with_full_cleanup() {
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(100_000));
    let faults = json!({ "sim.faults": [{ "at_ns": 5_000_000, "fault": "device_lost", "target": "radio" }] });
    let manifest = complete(&spec, "x3xx", json!({ "id": "mock" }), faults, "v58-05", 10_000_000);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: EventKind::parse(EventKind::DEVICE_LOST).unwrap() } });
    assert!(manifest.run.transitions.iter().any(|entry| entry.state == RunState::Stopping { mode: CleanupMode::Abort }));
    assert!(manifest.termination.cleanup_failures.is_empty());
    assert!(artifact(&manifest, "rec", 0).partial);
    // MR-20 (spec 20, VF-3): the loss at 5 ms publishes the block in progress up to it.
    assert_eq!(artifact(&manifest, "rec", 0).size_bytes, 40_000);
    assert!(manifest.hash.is_some());
}

#[test]
fn v58_06_injected_overflow_is_a_uhd_overflow() {
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(100_000));
    let faults = json!({ "sim.faults": [{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }] });
    let manifest = complete(&spec, "x3xx", json!({ "id": "mock" }), faults, "v58-06-overflow", gap_ns() + 1_000_000 + 100_000_000 + 60_000_000);
    let capture = artifact(&manifest, "rec", 0);
    assert_eq!(capture.size_bytes, 800_000);
    assert_eq!(capture.continuity[0].gaps.len(), 1);
    let gap = &capture.continuity[0].gaps[0];
    assert_eq!(gap.cause, ezsdr_kernel::stream::GapCause::OverflowRestart {});
    assert_eq!(gap.start.ticks_in(gap.start.domain()).unwrap(), 1_000);
    assert_eq!(gap.len, gap_samples() as u64);
    assert_eq!(gap.lost, Some(gap_samples() as u64));
    assert_eq!(gap.link_dropped, 0);
    let event = manifest.events.delivered.iter().find(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).unwrap();
    assert_eq!(RxOverflowPayload::from_payload(&event.payload).unwrap(), RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: gap_samples() as u64 });
}

#[test]
fn v51_an_overflowed_capture_is_a_sigmf_recording() {
    // HD-15: v58_06's overflow Run, read as SigMF. The Dataset holds only delivered
    // samples, so the capture segment after the gap starts where the first run ends in
    // the file, and its global index is 50 000 samples further on.
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(100_000));
    let faults = json!({ "sim.faults": [{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }] });
    let temp = rig::TempDir::new("v51-sigmf");
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, faults);
    let run = spec_run(&temp, &spec, &profile, BTreeMap::new());
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + gap_ns() + 1_000_000 + 100_000_000 + 60_000_000);
    let capture = artifact(&manifest, "rec", 0);
    let data = capture.uri.strip_prefix("file://").unwrap();
    assert!(data.ends_with(".sigmf-data"), "{data}");
    let meta: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(data).with_extension("sigmf-meta")).unwrap()).unwrap();
    assert_eq!(meta["global"]["core:datatype"], "cf32_le");
    assert_eq!(meta["global"]["core:sample_rate"], json!(1_000_000.0));
    assert_eq!(meta["global"]["ezsdr:partial"], false);
    let restart = 1_000 + gap_samples();
    assert_eq!(
        meta["captures"],
        json!([
            { "core:sample_start": 0, "core:global_index": 0, "core:frequency": 1.0e9 },
            { "core:sample_start": 1_000, "core:global_index": restart, "core:frequency": 1.0e9 }
        ])
    );
    let gaps = meta["global"]["ezsdr:gaps"].as_array().unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0]["cause"], json!({ "kind": "overflow_restart" }));
    assert_eq!((gaps[0]["global_index"].clone(), gaps[0]["len"].clone(), gaps[0]["lost"].clone()), (json!(1_000), json!(gap_samples()), json!(gap_samples())));
}

#[test]
fn v58_06_sequence_error_is_seq_discontinuity() {
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(100_000));
    let faults = json!({ "sim.faults": [{ "at_ns": 1_000_000, "fault": "rx_sequence_error", "target": "radio" }] });
    let manifest = complete(&spec, "x3xx", json!({ "id": "mock" }), faults, "v58-06-seq", 160_000_000);
    let gaps = &artifact(&manifest, "rec", 0).continuity[0].gaps;
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].cause, ezsdr_kernel::stream::GapCause::SequenceError {});
    assert_eq!(gaps[0].start.ticks_in(gaps[0].start.domain()).unwrap(), 1_000);
    assert_eq!(gaps[0].len, 2_000);
    assert_eq!(gaps[0].lost, Some(2_000));
}

#[test]
fn v58_06_overflows_inside_a_gap_extend_the_recorded_loss() {
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(100_000));
    let faults = json!({ "sim.faults": [
        { "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" },
        { "at_ns": 10_000_000, "fault": "rx_overflow", "target": "radio" }
    ] });
    let manifest = complete(&spec, "x3xx", json!({ "id": "mock" }), faults, "v58-06-overlap", gap_ns() + 1_000_000 + 100_000_000 + 60_000_000);
    let gaps = &artifact(&manifest, "rec", 0).continuity[0].gaps;
    assert_eq!(gaps.len(), 1);
    let gap = &gaps[0];
    assert_eq!(gap.cause, ezsdr_kernel::stream::GapCause::OverflowRestart {});
    assert_eq!(gap.start.ticks_in(gap.start.domain()).unwrap(), 1_000);
    assert_eq!(gap.len, (gap_samples() + 9_000) as u64);
    assert_eq!(gap.lost, Some((gap_samples() + 9_000) as u64));
}

#[test]
fn v58_07_manifest_records_every_input_and_output() {
    let temp = rig::TempDir::new("v58-07");
    let (bytes, waveform) = experiments::waveform(1_000);
    let spec = experiments::transmit(1.0e6, &waveform, true, "send_asap_and_flag", 10_000, Some(10_000));
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let run = spec_run(&temp, &spec, &profile, BTreeMap::from([(waveform.hash.clone(), bytes)]));
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 20_000_000);
    assert_eq!(manifest.inputs, vec![waveform]);
    assert_eq!(manifest.artifacts.len(), 1);
    for module in ["ezsdr.sim-engine", "ezsdr.radio.mock", "ezsdr.link.host", "ezsdr.sink.capture"] {
        assert!(support::modules(&manifest).contains(&module));
    }
    for vocabulary in ["radio", "sim", "sink"] {
        assert!(manifest.vocabularies.keys().any(|id| id.as_str() == vocabulary));
    }
    for stream in ["mock/rx/s0", "mock/tx/s0"] {
        assert!(manifest.clocks.sample_clocks.iter().any(|clock| clock.stream().is_some_and(|s| s.path() == stream)));
    }
    assert_eq!(manifest.links.len(), manifest.plan.as_ref().unwrap().links.len());
    // MR-27: a MockRadio section carries no instance id; the Kernel files it under the
    // instance's source (RS-39).
    for suffix in ["envelope", "bursts", "faults", "rejected", "stats"] {
        let name = format!("ezsdr.radio.mock.{suffix}");
        assert!(manifest.section(&source("mock"), &name).is_some(), "missing section {name}");
    }
    // The documents as parsed, with every default written out (RS-45).
    let spec = ezsdr_kernel::spec::ExperimentSpec::from_json(&spec).unwrap();
    let profile = ezsdr_kernel::binding::BindingProfile::from_json(&profile).unwrap();
    assert_eq!(manifest.spec.body, serde_json::to_value(spec).unwrap());
    assert_eq!(manifest.binding.body, serde_json::to_value(profile).unwrap());
}

/// RM-14, KC-28 (stage 4a): a Session admits an untimed burst at its Provider's declared command lead, 5 ms after the Action's instant on
/// MockRadio (2 ms before the Mock's device lead and its declared lead were told apart).
#[test]
fn s4a_an_untimed_session_burst_is_admitted_at_now_plus_the_declared_lead_on_the_mock() {
    let temp = rig::TempDir::new("s4a-declared-lead-mock");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let mut run = loopback_run(&temp, &profile);
    let clock = root(&run);
    // Past the transmit clock's origin, so that the origin does not decide.
    run.advance_to(TimePoint::new(clock, T0 + 10_000_000)).unwrap();
    let (bytes, _) = experiments::waveform(1_000);
    let entry = run
        .submit(
            SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_repeat").unwrap(), target: resource("radio/tx/s0"), at: None, params: Default::default() },
            Some(&bytes),
        )
        .unwrap();
    let Outcome::Admitted { coercions, warnings, at, .. } = &entry.outcome else { panic!("{:?}", entry.outcome) };
    assert!(coercions.is_empty() && warnings.is_empty(), "{:?}", entry.outcome);
    let at = at.expect("the untimed burst is given an instant");
    // The instant is on the transmit clock: the first of its samples at or after the wanted root instant (SC-23a).
    let tx = run.sample_clocks().into_iter().find(|record| record.domain == at.domain()).expect("on the transmit clock");
    let step = tx.root_ticks_per_tick.num() as i64;
    assert_eq!(tx.root_ticks_per_tick.den(), 1);
    let root_at = tx.origin.ticks_in(tx.root).unwrap() + at.ticks_in(tx.domain).unwrap() * step;
    let want = entry.time.ticks_in(clock).unwrap() + 5_000_000;
    assert!(root_at >= want && root_at - step < want, "{root_at} for {want}");
}

#[test]
fn v58_11_short_lead_burst_is_a_time_error() {
    let temp = rig::TempDir::new("v58-11-short");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let mut run = loopback_run(&temp, &profile);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let (bytes, _) = experiments::waveform(1_000);
    run.submit(
        SessionAction::Vocabulary {
            ns: Namespace::parse("radio").unwrap(),
            verb: Ident::parse("start_repeat").unwrap(),
            target: resource("radio/tx/s0"),
            at: Some(TimePoint::new(clock, T0 + 2_000_000)),
            params: Default::default(),
        },
        Some(&bytes),
    )
    .unwrap();
    let manifest = end_session(run, clock, T0 + 60_000_000);
    // The transmit clock the Session asked for at connect begins at T0 + 3 ms (RM-25); the burst
    // for T0 + 2 ms is its tick T0/1000 + 2 000 (1 ms before the origin), before that origin, so it is late by 1 ms and starts at
    // the origin (RM-15).
    let events: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload["cause"], "late");
    assert_eq!(events[0].payload["outcome"], "send_asap");
    assert_eq!(events[0].payload["late_by_ns"], 1_000_000);
    assert_eq!(events[0].payload["target"]["ticks"], T0 / 1_000 + 2_000);
    let burst: ezsdr_kernel::stream::BurstRecord = serde_json::from_value(section(&manifest, "mock", "ezsdr.radio.mock.bursts")[0].clone()).unwrap();
    assert_eq!(burst.late_by.unwrap().ticks_in(burst.late_by.unwrap().domain()).unwrap(), 1_000_000);
    assert_eq!(burst.target.ticks_in(burst.target.domain()).unwrap(), T0 / 1_000 + 3_000);
}

#[test]
fn v58_11_19_5_msps_is_coerced_to_20() {
    let mut spec = experiments::receive(1, 19.5e6, 1.0e9, Some(1_000));
    spec["policies"]["coercion"] = json!({ "radio.rx.s0.sample_rate_hz": "warn" });
    let temp = rig::TempDir::new("v58-11-coerce");
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let run = spec_run(&temp, &spec, &profile, BTreeMap::new());
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 1_000_000);
    let preview = manifest.admission.coercions_preview.iter().find(|item| item.coercion.key.as_str() == "radio.rx.s0.sample_rate_hz").unwrap();
    assert_eq!(preview.coercion.requested, Value::num(19.5e6).unwrap());
    assert_eq!(preview.coercion.applied, Value::num(20.0e6).unwrap());
    assert_eq!(manifest.prepare.reports[&ezsdr_kernel::spec::Ident::parse("radio").unwrap()].effective[&Key::parse("radio.rx.s0.sample_rate_hz").unwrap()], Value::num(20.0e6).unwrap());
    let rx = manifest.clocks.sample_clocks.iter().find(|clock| clock.stream().is_some_and(|s| s.path() == "mock/rx/s0")).unwrap();
    assert_eq!((rx.nominal_rate.num(), rx.nominal_rate.den()), (20_000_000, 1));

    let refused_spec = experiments::receive(1, 19.5e6, 1.0e9, Some(1_000));
    let run = spec_run(&temp, &refused_spec, &profile, BTreeMap::new());
    let refused = finish_checked(run);
    assert!(matches!(refused.termination.reason, Termination::Failed { stage: Stage::Validate, .. }));
}

fn finite(x: f64) -> Scalar {
    Scalar::Num(ezsdr_kernel::spec::Finite::new(x).unwrap())
}

#[test]
fn v58_11_a_rate_and_a_frequency_one_ulp_off_their_grid_values_are_those_values_under_reject() {
    // RM-8, SB-6a: a value computed in double precision is its grid value. Under the keys' default `reject` the Run completes with no coercion; the Spec keeps what was written and the report holds the grid values to the bit.
    let (rate, frequency) = (1.0 / (11.0 / 200e6), 0.1 * 3.0 * 1e9);
    assert!(rate != 200e6 / 11.0 && frequency != 3e8, "the requests are not the grid values");
    let spec = experiments::receive(1, rate, frequency, Some(1_000));
    let temp = rig::TempDir::new("v58-11-ulp");
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let run = spec_run(&temp, &spec, &profile, BTreeMap::new());
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 1_000_000);
    assert!(!matches!(manifest.termination.reason, Termination::Failed { .. }), "{:?}", manifest.termination.reason);
    assert!(manifest.admission.coercions_preview.is_empty(), "{:?}", manifest.admission.coercions_preview);
    let effective = &manifest.prepare.reports[&Ident::parse("radio").unwrap()].effective;
    for (name, grid) in [("radio.rx.s0.sample_rate_hz", 200e6_f64 / 11.0), ("radio.rx.c0.frequency_hz", 3e8_f64)] {
        assert!(matches!(&effective[&Key::parse(name).unwrap()], Value::Scalar(Scalar::Num(x)) if x.get().to_bits() == grid.to_bits()), "{name}: {:?}", effective[&Key::parse(name).unwrap()]);
    }
    assert_eq!(manifest.spec.body["resources"]["radio"]["requires"]["radio.rx.s0.sample_rate_hz"]["value"].as_f64(), Some(rate), "the Spec holds what was written");
    // One part in 1e9 off is still a coercion: recorded under `accept`, refused under `reject`.
    let mut far = experiments::receive(1, 200e6 / 11.0 * (1.0 + 1e-9), 1.0e9, Some(1_000));
    far["policies"]["coercion"] = json!({ "radio.rx.s0.sample_rate_hz": "accept" });
    let run = spec_run(&temp, &far, &profile, BTreeMap::new());
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 1_000_000);
    let preview = manifest.admission.coercions_preview.iter().find(|item| item.coercion.key.as_str() == "radio.rx.s0.sample_rate_hz").expect("a coercion");
    assert_eq!(preview.coercion.applied, Value::num(200e6 / 11.0).unwrap());
    let refused = experiments::receive(1, 200e6 / 11.0 * (1.0 + 1e-9), 1.0e9, Some(1_000));
    let refused = finish_checked(spec_run(&temp, &refused, &profile, BTreeMap::new()));
    assert!(matches!(refused.termination.reason, Termination::Failed { stage: Stage::Validate, .. }));
}

#[test]
fn v58_11_a_set_of_integers_picks_its_valid_member_on_ideal() {
    // RM-8: an integer member is exact, so on `ideal` (a continuous frequency to 1 THz) the member a hair past the endpoint is no member and the Run proceeds with the second, which the re-match compares exactly too.
    let mut spec = experiments::receive(1, 1.0e6, 1.0e9, Some(1_000));
    spec["resources"]["radio"]["requires"]["radio.rx.c0.frequency_hz"] = json!({ "kind": "set", "values": [1_000_000_000_001_i64, 999_999_999_999_i64] });
    let temp = rig::TempDir::new("v58-11-int-set");
    let profile = rig::spec_profile("ideal", json!({ "id": "mock" }), &temp.0, json!({}));
    let run = spec_run(&temp, &spec, &profile, BTreeMap::new());
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 1_000_000);
    assert!(!matches!(manifest.termination.reason, Termination::Failed { .. }), "{:?}", manifest.termination.reason);
    let effective = &manifest.prepare.reports[&Ident::parse("radio").unwrap()].effective;
    assert!(
        matches!(&effective[&Key::parse("radio.rx.c0.frequency_hz").unwrap()], Value::Scalar(Scalar::Num(x)) if x.get().to_bits() == 999_999_999_999.0f64.to_bits()),
        "{:?}",
        effective[&Key::parse("radio.rx.c0.frequency_hz").unwrap()]
    );
}

#[test]
fn v58_11_a_session_asks_a_nearby_rate_at_connect_and_updates_a_nearby_frequency() {
    // The same through a Session: the initial request and a runtime update are their grid values, nothing is coerced or warned, the log keeps what was asked and the configuration holds the grid value.
    let temp = rig::TempDir::new("v58-11-session-ulp");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let assembly = rig::assemble(&profile, BTreeMap::new());
    let rate = 1.0 / (11.0 / 200e6);
    let initial = support::asking("radio", &[("radio.rx.c0.stream", Scalar::Int(0)), ("radio.rx.s0.sample_rate_hz", finite(rate))]);
    let mut run = support::session_run_with(&temp, &profile, assembly, &initial);
    let clock = root(&run);
    let radio = Ident::parse("radio").unwrap();
    assert!(matches!(&run.effective()[&radio][&Key::parse("radio.rx.s0.sample_rate_hz").unwrap()], Value::Scalar(Scalar::Num(x)) if x.get().to_bits() == (200e6f64 / 11.0).to_bits()));
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let frequency = 0.1 * 6.0 * 1e9;
    assert!(frequency != 6e8);
    // The radio takes a value on a stopped stream only; a refused one would leave the configuration (KC-27).
    run.submit(SessionAction::Stop { target: Some(resource("radio")) }, None).unwrap();
    let entry =
        run.submit(SessionAction::SetParameter { target: resource("radio"), key: Key::parse("radio.rx.c0.frequency_hz").unwrap(), value: Value::num(frequency).unwrap(), at: None }, None).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { ref coercions, ref warnings, .. } if coercions.is_empty() && warnings.is_empty()), "{:?}", entry.outcome);
    assert_eq!(
        entry.action,
        SessionAction::SetParameter { target: resource("radio"), key: Key::parse("radio.rx.c0.frequency_hz").unwrap(), value: Value::num(frequency).unwrap(), at: None },
        "the log keeps what was asked"
    );
    assert!(matches!(&run.effective()[&radio][&Key::parse("radio.rx.c0.frequency_hz").unwrap()], Value::Scalar(Scalar::Num(x)) if x.get().to_bits() == 6e8f64.to_bits()));
    let manifest = end_session(run, clock, T0 + 5_000_000);
    assert!(manifest.admission.coercions_preview.is_empty(), "{:?}", manifest.admission.coercions_preview);
}

#[test]
fn v58_16_a_gain_at_the_envelope_edge_runs_on_a_stepped_grid_and_is_refused_where_it_applies_as_written() {
    // RM-19, SB-6a. `3·0.1·10` is one ulp above the envelope's 3.0. On `x3xx` its grid value is 3.0, so `validate` (tolerant) and `prepare` (exact, on 3.0) both admit it. On `ideal` the applied value is the written one: `validate` admits it and `prepare` refuses it, and a runtime update one ulp over 3.0 is refused without a dispatch.
    let gain = 3.0 * 0.1 * 10.0;
    assert!(gain > 3.0);
    let envelope = json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 2.4e9, "hi_hz": 2.5e9 }], "max_gain_db": 3.0 } });
    let connect = |profile_name: &str, gain: f64| {
        let temp = rig::TempDir::new("v58-16-edge");
        let profile = rig::session_profile(profile_name, json!({ "id": "mock" }), &temp.0, envelope.clone());
        let assembly = rig::assemble(&profile, BTreeMap::new());
        let initial = asking("radio", &[("radio.tx.c0.stream", Scalar::Int(0)), ("radio.tx.c0.frequency_hz", finite(2.45e9)), ("radio.tx.c0.gain_db", finite(gain))]);
        ezsdr_kernel::coordinator::connect(&profile, &initial, assembly).expect("a Session's entry is valid")
    };
    let stepped = connect("x3xx", gain);
    assert!(matches!(stepped.state(), RunState::Running {}), "{:?}", stepped.state());
    assert!(matches!(&stepped.effective()[&Ident::parse("radio").unwrap()][&Key::parse("radio.tx.c0.gain_db").unwrap()], Value::Scalar(Scalar::Num(x)) if x.get().to_bits() == 3.0f64.to_bits()));
    let clock = root(&stepped);
    end_session(stepped, clock, T0 + 5_000_000);
    let ideal = connect("ideal", gain);
    assert!(matches!(ideal.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Prepare, reason } } if reason.contains("radio.rf_envelope")), "{:?}", ideal.state());
    // On `ideal` a gain of exactly 3.0 connects, and an update one ulp over it is refused by the check, with nothing dispatched and the configuration unchanged.
    let mut run = connect("ideal", 3.0);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let key = Key::parse("radio.tx.c0.gain_db").unwrap();
    let entry = run.submit(SessionAction::SetParameter { target: resource("radio"), key: key.clone(), value: Value::num(f64::from_bits(3.0f64.to_bits() + 1)).unwrap(), at: None }, None).unwrap();
    assert!(matches!(&entry.outcome, Outcome::Rejected { violations } if violations.iter().any(|v| v.check.as_str() == "radio.rf_envelope" && v.key.as_ref() == Some(&key))), "{:?}", entry.outcome);
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()][&key], Value::num(3.0).unwrap());
    let manifest = end_session(run, clock, T0 + 5_000_000);
    assert!(manifest.action_log.iter().all(|entry| !matches!(entry.outcome, Outcome::Admitted { .. })), "nothing was admitted");
}

#[test]
fn v58_11_beyond_the_performance_envelope_is_rejected_at_validate() {
    let spec = experiments::receive(2, 200.0e6, 1.0e9, None);
    let temp = rig::TempDir::new("v58-11-envelope");
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let run = spec_run(&temp, &spec, &profile, BTreeMap::new());
    let manifest = finish_checked(run);
    assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Validate, .. }));
    let rejected = manifest.admission.rejected.iter().find(|item| item.key.as_str() == "radio.rx.s0.sample_rate_hz").unwrap();
    assert!(rejected.reason.starts_with("RM-32"));
}

#[test]
fn v58_12_jitter_leaves_the_capture_unchanged() {
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(12_345));
    let selector = |jitter| json!({ "id": "mock", "block_len_jitter": jitter, "rx_test_pattern": "ramp" });
    let plain = complete(&spec, "x3xx", selector(false), json!({ "sim.seed": 7 }), "v58-12-plain", 20_000_000);
    let jitter = complete(&spec, "x3xx", selector(true), json!({ "sim.seed": 7 }), "v58-12-jitter", 20_000_000);
    assert_eq!(artifact(&plain, "rec", 0).hash, artifact(&jitter, "rec", 0).hash);
    assert_eq!(artifact(&plain, "rec", 0).continuity, artifact(&jitter, "rec", 0).continuity);
    assert_ne!(section(&plain, "mock", "ezsdr.radio.mock.stats")["rx_blocks"], section(&jitter, "mock", "ezsdr.radio.mock.stats")["rx_blocks"]);
}

#[test]
fn v58_13_session_manifest_has_log_waveform_and_capture() {
    let temp = rig::TempDir::new("v58-13");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let mut run = loopback_run(&temp, &profile);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let (bytes, _) = experiments::waveform(1_000);
    let b = run
        .submit(
            SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_repeat").unwrap(), target: resource("radio/tx/s0"), at: None, params: Default::default() },
            Some(&bytes),
        )
        .unwrap();
    let c = run
        .submit(
            SessionAction::Vocabulary {
                ns: Namespace::parse("sink").unwrap(),
                verb: Ident::parse("capture").unwrap(),
                target: output("rec"),
                at: None,
                params: BTreeMap::from([(Key::parse("sink.capture_samples").unwrap(), Value::from(5_000))]),
            },
            None,
        )
        .unwrap();
    assert_eq!([b.seq, c.seq], [0, 1], "the first logged call is the repeat: connect put the channels in their streams");
    assert!([b, c].iter().all(|entry| matches!(entry.outcome, Outcome::Admitted { .. })));
    let manifest = end_session(run, clock, T0 + 60_000_000);
    assert_eq!(manifest.action_log.len(), 2);
    assert_eq!(manifest.inputs.len(), 1);
    assert_eq!(artifact(&manifest, "rec", 0).size_bytes, 40_000);
    let bursts: Vec<ezsdr_kernel::stream::BurstRecord> = serde_json::from_value(section(&manifest, "mock", "ezsdr.radio.mock.bursts").clone()).unwrap();
    assert_eq!(bursts.len(), 1);
    assert_eq!(bursts[0].end, ezsdr_kernel::stream::BurstEnd::Stop);
    // RS-19: the untimed repeat is admitted no earlier than the transmit clock allows, so it
    // starts on time.
    assert_eq!(bursts[0].late_by, None);
    assert!(!manifest.events.delivered.iter().any(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR));
}

#[test]
fn rs_19_an_untimed_repeat_in_a_session_starts_at_the_declared_lead() {
    // A Session that asked for tx c0 at connect: the transmit clock begins at arm, before T0, so RS-19's earliest instant for the untimed
    // repeat is the Action's instant plus the declared 5 ms lead (KC-28), not the Mock's 2 ms device lead (RM-14) and not the origin.
    let temp = rig::TempDir::new("rs-19-enable");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let mut run = loopback_run(&temp, &profile);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let (bytes, _) = experiments::waveform(1_000);
    let repeat = run
        .submit(
            SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_repeat").unwrap(), target: resource("radio/tx/s0"), at: None, params: Default::default() },
            Some(&bytes),
        )
        .unwrap();
    assert!(matches!(repeat.outcome, Outcome::Admitted { .. }));
    let manifest = end_session(run, clock, T0 + 60_000_000);
    let bursts: Vec<ezsdr_kernel::stream::BurstRecord> = serde_json::from_value(section(&manifest, "mock", "ezsdr.radio.mock.bursts").clone()).unwrap();
    assert_eq!(bursts.len(), 1);
    // The burst starts 5 ms after the Action (T0 + 1 ms), on time.
    assert_eq!((bursts[0].target.ticks_in(bursts[0].target.domain()).unwrap(), bursts[0].late_by), (T0 / 1_000 + 6_000, None));
    assert!(!manifest.events.delivered.iter().any(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR));
}

#[test]
fn v58_13_a_session_stop_of_the_recorder_keeps_a_partial_capture() {
    // Phase 2's named Gate X risk: a `Stop` for the recorder routed through the Kernel's
    // admission and dispatch, not handed to the Sink directly (HD-11, HD-13).
    let temp = rig::TempDir::new("v58-13-stop");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let mut run = session_run(&temp, &profile);
    let clock = root(&run);
    let capture = |run: &mut ezsdr_kernel::coordinator::RunHandle, samples: i64| {
        run.submit(
            SessionAction::Vocabulary {
                ns: Namespace::parse("sink").unwrap(),
                verb: Ident::parse("capture").unwrap(),
                target: output("rec"),
                at: None,
                params: BTreeMap::from([(Key::parse("sink.capture_samples").unwrap(), Value::from(samples))]),
            },
            None,
        )
        .unwrap()
    };
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    assert!(matches!(capture(&mut run, 50_000).outcome, Outcome::Admitted { .. }));
    run.advance_to(TimePoint::new(clock, T0 + 10_000_000)).unwrap();
    let stop = run.submit(SessionAction::Stop { target: Some(output("rec")) }, None).unwrap();
    assert!(matches!(stop.outcome, Outcome::Admitted { .. }), "{:?}", stop.outcome);
    run.advance_to(TimePoint::new(clock, T0 + 11_000_000)).unwrap();
    assert!(matches!(capture(&mut run, 1_000).outcome, Outcome::Admitted { .. }));
    let manifest = end_session(run, clock, T0 + 20_000_000);
    let stopped = artifact(&manifest, "rec", 0);
    let later = artifact(&manifest, "rec", 1);
    // The Stop finished the recording capture with what it held — samples 1 000 to
    // 9 999, delivered before T0 + 10 ms — and the Sink went on to serve the next one.
    assert!(stopped.partial);
    assert_eq!(
        (stopped.continuity[0].first.ticks_in(stopped.continuity[0].first.domain()).unwrap(), stopped.continuity[0].end.ticks_in(stopped.continuity[0].end.domain()).unwrap(), stopped.size_bytes),
        (1_000, 10_000, 72_000)
    );
    assert!(!later.partial);
    assert_eq!((later.continuity[0].first.ticks_in(later.continuity[0].first.domain()).unwrap(), later.size_bytes), (11_000, 8_000));
    assert_eq!(manifest.action_log.len(), 3);
    // HD-15: the partial capture is a Recording too, and says it is partial.
    let data = stopped.uri.strip_prefix("file://").unwrap();
    let meta: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(data).with_extension("sigmf-meta")).unwrap()).unwrap();
    assert_eq!(meta["global"]["ezsdr:partial"], true);
    assert_eq!(meta["captures"], json!([{ "core:sample_start": 0, "core:global_index": 1_000, "core:frequency": 1.0e9 }]));
}

#[test]
fn v58_14_profiles_differing_only_in_environment_both_run() {
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(10_000));
    let base = complete(&spec, "x3xx", json!({ "id": "mock" }), json!({ "sim.seed": 1 }), "v58-14-a", 20_000_000);
    let other = complete(&spec, "x3xx", json!({ "id": "mock" }), json!({ "sim.seed": 2, "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 0.0, "hi_hz": 7.0e9 }] } }), "v58-14-b", 20_000_000);
    assert_eq!(base.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert_eq!(other.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert_eq!(base.spec.body, other.spec.body);
    assert_eq!(base.artifacts.len(), 1);
    assert_eq!(other.artifacts.len(), 1);
}

#[test]
fn v58_15_repeat_wraps_without_a_gap() {
    let (bytes, waveform) = experiments::waveform(1_000);
    let spec = experiments::transmit(1.0e6, &waveform, true, "send_asap_and_flag", 10_000, None);
    let temp = rig::TempDir::new("v58-15");
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let run = spec_run(&temp, &spec, &profile, BTreeMap::from([(waveform.hash, bytes)]));
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 15_000_000);
    let bursts: Vec<ezsdr_kernel::stream::BurstRecord> = serde_json::from_value(section(&manifest, "mock", "ezsdr.radio.mock.bursts").clone()).unwrap();
    assert_eq!(bursts.len(), 1);
    assert!(bursts[0].wraps >= 4);
    assert!(bursts[0].samples >= 4_000);
    assert_eq!(bursts[0].end, ezsdr_kernel::stream::BurstEnd::Stop);
    assert!(!manifest.events.delivered.iter().any(|event| [ezsdr_radio::kinds::TIME_ERROR, ezsdr_radio::kinds::TX_UNDERFLOW].contains(&event.kind.as_str())));
}

#[test]
fn v58_16_a_value_outside_the_rf_envelope_is_refused_at_connect() {
    // Note 47 stage 3: the envelope is checked on the initial values. The transmit runtime form is the next test; the receive forms are the two below.
    let temp = rig::TempDir::new("v58-16-rf");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 2.4e9, "hi_hz": 2.5e9 }] } }));
    let connect = |frequency: f64| {
        let assembly = rig::assemble(&profile, BTreeMap::new());
        let initial = asking("radio", &[("radio.tx.c0.stream", Scalar::Int(0)), ("radio.tx.c0.frequency_hz", Scalar::Num(ezsdr_kernel::spec::Finite::new(frequency).unwrap()))]);
        ezsdr_kernel::coordinator::connect(&profile, &initial, assembly)
    };
    let refused = connect(2.6e9).expect("a refused Session is a failed Run");
    assert!(
        matches!(refused.state(), RunState::CleanedUp { termination: Termination::Failed { reason, .. } } if reason.contains("radio.rf_envelope")),
        "an initial frequency outside the band is refused by the envelope: {:?}",
        refused.state()
    );
    let run = connect(2.45e9).expect("an initial frequency inside the band connects");
    let clock = root(&run);
    end_session(run, clock, T0 + 5_000_000);
}

#[test]
fn v58_16_a_transmit_value_outside_the_rf_envelope_is_refused_on_an_empty_stream() {
    // Note 47 stage 4, §58 #16 transmit form: on a stopped transmit stream a value inside the envelope is admitted and staged, one outside it is
    // refused at admission and logged (RM-19, RM-21), and the value in use stays the one admitted before.
    let temp = rig::TempDir::new("v58-16-tx-rf");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 2.4e9, "hi_hz": 2.5e9 }] } }));
    let assembly = rig::assemble(&profile, BTreeMap::new());
    let initial = asking("radio", &[("radio.tx.c0.stream", Scalar::Int(0)), ("radio.tx.c0.frequency_hz", Scalar::Num(ezsdr_kernel::spec::Finite::new(2.45e9).unwrap()))]);
    let mut run = ezsdr_kernel::coordinator::connect(&profile, &initial, assembly).expect("an initial frequency inside the band connects");
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let set = |run: &mut ezsdr_kernel::coordinator::RunHandle, frequency: f64| {
        run.submit(SessionAction::SetParameter { target: resource("radio"), key: Key::parse("radio.tx.c0.frequency_hz").unwrap(), value: Value::num(frequency).unwrap(), at: None }, None).unwrap()
    };
    let inside = set(&mut run, 2.42e9);
    assert!(matches!(inside.outcome, Outcome::Admitted { .. }), "{:?}", inside.outcome);
    let outside = set(&mut run, 2.6e9);
    let Outcome::Rejected { violations } = &outside.outcome else { panic!("a transmit value outside the envelope was admitted") };
    assert!(violations.iter().any(|v| v.check.as_str() == "radio.rf_envelope" && v.key.as_ref().is_some_and(|k| k.as_str() == "radio.tx.c0.frequency_hz")), "{violations:?}");
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()][&Key::parse("radio.tx.c0.frequency_hz").unwrap()], Value::num(2.42e9).unwrap(), "the refused value was never admitted");
    let seqs = [inside.seq, outside.seq];
    let manifest = end_session(run, clock, T0 + 5_000_000);
    for seq in seqs {
        assert!(manifest.action_log.iter().any(|logged| logged.seq == seq), "action {seq} is logged");
    }
}

#[test]
fn rm_21_a_session_radio_value_with_a_time_is_refused_by_the_radio() {
    let temp = rig::TempDir::new("rm-21-session-at");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let assembly = rig::assemble(&profile, BTreeMap::new());
    let initial = asking("radio", &[("radio.tx.c0.stream", Scalar::Int(0)), ("radio.tx.c0.frequency_hz", Scalar::Num(ezsdr_kernel::spec::Finite::new(2.45e9).unwrap()))]);
    let mut run = ezsdr_kernel::coordinator::connect(&profile, &initial, assembly).unwrap();
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let mut set =
        |at| run.submit(SessionAction::SetParameter { target: resource("radio"), key: Key::parse("radio.tx.c0.frequency_hz").unwrap(), value: Value::num(2.42e9).unwrap(), at }, None).unwrap();
    // No burst holds the stream, so the same value without a time is taken: the time is the reason. That a refused value stays unused is MockRadio's
    // `mr_18_a_staged_value_with_an_instant_a_channel_in_no_stream_and_another_stream_s_state`.
    let timed = set(Some(TimePoint::new(clock, T0 + 3_000_000)));
    let bare = set(None);
    assert!(matches!((&timed.outcome, &bare.outcome), (Outcome::Admitted { .. }, Outcome::Admitted { .. })));
    let manifest = end_session(run, clock, T0 + 5_000_000);
    let refused: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].payload["reason"].as_str().unwrap().contains("RM-21: a staged value takes effect at the next start, never at an instant"), "{refused:?}");
}

#[test]
fn v58_16_a_runtime_refusal_records_what_the_action_asked_not_the_coerced_value() {
    // #116: the RF-envelope check judges `proposed` after the Provider's `coerce` (KC-24 step 10),
    // so the value it sees can differ from the Action's. `requested` is what the experimenter
    // asked (2.9), while the reason names the coerced value the check actually judged (3.0, the
    // nearest 0.5 dB grid value).
    let temp = rig::TempDir::new("v58-16-tx-rf-asked");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 2.4e9, "hi_hz": 2.5e9 }], "max_gain_db": 2.95 } }));
    let assembly = rig::assemble(&profile, BTreeMap::new());
    let initial = asking(
        "radio",
        &[
            ("radio.tx.c0.stream", Scalar::Int(0)),
            ("radio.tx.c0.frequency_hz", Scalar::Num(ezsdr_kernel::spec::Finite::new(2.45e9).unwrap())),
            ("radio.tx.c0.gain_db", Scalar::Num(ezsdr_kernel::spec::Finite::new(0.0).unwrap())),
        ],
    );
    let mut run = ezsdr_kernel::coordinator::connect(&profile, &initial, assembly).expect("an initial gain inside the envelope connects");
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let gain = Key::parse("radio.tx.c0.gain_db").unwrap();
    let refused = run.submit(SessionAction::SetParameter { target: resource("radio"), key: gain.clone(), value: Value::num(2.9).unwrap(), at: None }, None).unwrap();
    let Outcome::Rejected { violations } = &refused.outcome else { panic!("a gain outside the envelope was admitted: {:?}", refused.outcome) };
    assert_eq!(violations.len(), 1, "the envelope is the only refusal: {violations:?}");
    let violation = &violations[0];
    assert_eq!(violation.check.as_str(), "radio.rf_envelope");
    assert_eq!(violation.key, Some(gain.clone()));
    assert_eq!(violation.requested, Some(Value::num(2.9).unwrap()), "the Action's value, not the coerced 3.0");
    assert!(violation.reason.contains("gain 3 dB exceeds 2.95"), "the check judged the coerced value: {violation:?}");
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()][&gain], Value::num(0.0).unwrap(), "the refused value was never admitted");
    let _ = end_session(run, clock, T0 + 5_000_000);
}

#[test]
fn v58_16_a_receive_antenna_outside_the_rf_envelope_is_refused_on_a_stopped_stream() {
    // Note 47 stage 3, §58 #16 in its envelope form: on a stopped receive stream a value outside the RF envelope is refused at admission,
    // logged, and never dispatched (RM-19, RM-21); a value inside it, or one a Provider's `coerce` refuses, is judged by those.
    let temp = rig::TempDir::new("v58-16-rx-antenna");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 1.0e8, "hi_hz": 6.0e9 }], "antenna_ports": ["RX2"] } }));
    let mut run = session_run(&temp, &profile);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let stop = run.submit(SessionAction::Stop { target: Some(resource("radio/rx/s0")) }, None).unwrap();
    assert!(matches!(stop.outcome, Outcome::Admitted { .. }));
    let set = |run: &mut ezsdr_kernel::coordinator::RunHandle, key: &str, value: Value| {
        run.submit(SessionAction::SetParameter { target: resource("radio"), key: Key::parse(key).unwrap(), value, at: None }, None).unwrap()
    };
    let outside = set(&mut run, "radio.rx.c0.antenna", Value::from("TX/RX"));
    let Outcome::Rejected { violations } = &outside.outcome else { panic!("an antenna outside the envelope was admitted: {:?}", outside.outcome) };
    assert!(violations.iter().any(|v| v.check.as_str() == "radio.rf_envelope" && v.key.as_ref().is_some_and(|k| k.as_str() == "radio.rx.c0.antenna")), "{violations:?}");
    // A frequency above the board's range is refused by the Provider's coerce at admission, whatever the stream state.
    let beyond = set(&mut run, "radio.rx.c0.frequency_hz", Value::num(7.0e9).unwrap());
    assert!(matches!(beyond.outcome, Outcome::Rejected { .. }), "{:?}", beyond.outcome);
    let inside = set(&mut run, "radio.rx.c0.antenna", Value::from("RX2"));
    assert!(matches!(inside.outcome, Outcome::Admitted { .. }), "{:?}", inside.outcome);
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()][&Key::parse("radio.rx.c0.antenna").unwrap()], Value::from("RX2"), "the refused value was never admitted");
    let seqs = [outside.seq, beyond.seq];
    let manifest = end_session(run, clock, T0 + 5_000_000);
    for seq in seqs {
        let logged = manifest.action_log.iter().find(|logged| logged.seq == seq).expect("the refusal is logged");
        assert!(matches!(logged.outcome, Outcome::Rejected { .. }), "action {seq}");
    }
    let rejected = manifest.events.delivered.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).count();
    assert_eq!(rejected, 0, "nothing was dispatched to the Provider, so it refused nothing");
}

#[test]
fn v58_16_an_allowed_value_for_a_streaming_stream_is_refused_by_the_provider_and_matched_by_action_id() {
    // The Kernel admits an allowed value; the Provider refuses it because the stream is streaming, naming the Action by its id (RM-21, RM-22).
    let temp = rig::TempDir::new("v58-16-streaming");
    let profile =
        rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 1.0e8, "hi_hz": 6.0e9 }], "antenna_ports": ["RX2", "TX/RX"] } }));
    let mut run = session_run(&temp, &profile);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let entry = run.submit(SessionAction::SetParameter { target: resource("radio"), key: Key::parse("radio.rx.c0.antenna").unwrap(), value: Value::from("TX/RX"), at: None }, None).unwrap();
    let Outcome::Admitted { dispatched, .. } = &entry.outcome else { panic!("an allowed value was rejected by the Kernel: {:?}", entry.outcome) };
    let id = serde_json::to_value(dispatched[0]).unwrap();
    // KC-27: a refused value leaves the configuration.
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()][&Key::parse("radio.rx.c0.antenna").unwrap()], Value::from("RX2"));
    let manifest = end_session(run, clock, T0 + 5_000_000);
    let refused: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].payload["action"], id, "matched by the Action's id");
    assert_eq!(refused[0].payload["kind"], "update_parameter");
    assert!(refused[0].payload["reason"].as_str().unwrap().contains("streaming"), "{}", refused[0].payload["reason"]);
}

#[test]
fn v58_16_a_rate_beyond_the_envelope_is_refused_at_connect_and_a_runtime_change_has_no_class() {
    let temp = rig::TempDir::new("v58-16-rate");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let assembly = rig::assemble(&profile, BTreeMap::new());
    let initial = asking("radio", &[("radio.rx.c0.stream", Scalar::Int(0)), ("radio.rx.s0.sample_rate_hz", Scalar::Num(ezsdr_kernel::spec::Finite::new(200.0e6).unwrap()))]);
    // The envelope is checked on the initial value, at validation (RM-32).
    let coerced = ezsdr_kernel::coordinator::connect(&profile, &initial, assembly).expect("connects");
    assert!(matches!(&coerced.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, reason } } if reason.contains("RM-32")), "{:?}", coerced.state());
    let _ = finish_checked(coerced);
    let mut run = session_run(&temp, &profile);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let prior = run.effective()[&Ident::parse("radio").unwrap()].get(&Key::parse("radio.rx.s0.sample_rate_hz").unwrap()).cloned();
    let entry =
        run.submit(SessionAction::SetParameter { target: resource("radio"), key: Key::parse("radio.rx.s0.sample_rate_hz").unwrap(), value: Value::num(200.0e6).unwrap(), at: None }, None).unwrap();
    let Outcome::Rejected { violations } = &entry.outcome else { panic!("a runtime radio value change was admitted") };
    assert!(violations.iter().any(|violation| violation.check.as_str() == "ezsdr.update_class" && violation.reason.contains("declares no update class")), "{violations:?}");
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()].get(&Key::parse("radio.rx.s0.sample_rate_hz").unwrap()).cloned(), prior);
    let seq = entry.seq;
    let manifest = end_session(run, clock, T0 + 5_000_000);
    assert!(manifest.action_log.iter().any(|logged| logged.seq == seq && matches!(logged.outcome, Outcome::Rejected { .. })), "the rejection is logged");
}

// ---------------------------------------------------------------- Phase 3: the SimulationChannel

/// The sc16 grid's step, `fl32(1/32767)`, written out here (not taken from `ezsdr_hostmem`) so that a rule change turns the tests red.
const SCALE: f32 = f32::from_bits(0x3800_0100);

/// The ramp `(n + 1) / 4096, -(n + 1) / 8192` rounded to the sc16 grid, codes `8 (n + 1)` and `-4 (n + 1)` (up to `len` 4 095): a sample on
/// the grid passes the Mock's sc16 quantization unchanged, so the capture equals what was sent.
fn ramp(len: usize) -> Vec<(f32, f32)> {
    (0..len).map(|n| (f32::from(8 * (n as i16 + 1)) * SCALE, f32::from(-4 * (n as i16 + 1)) * SCALE)).collect()
}

/// What the wire carries for an f64 value after the gain (MR-35): cast to f32, `rne(fl32(x * 32767))` clamped to the `i16` range, then `D`. The rule as the spec states it, written out here.
fn wire(x: f64) -> f32 {
    f32::from((x as f32 * 32_767.0).round_ties_even().clamp(-32_768.0, 32_767.0) as i16) * SCALE
}

fn link_run(temp: &rig::TempDir, tx: &str, rx: &str, profile: &str, rx_jitter: bool, environment: serde_json::Value, samples: &[(f32, f32)]) -> (Manifest, Vec<(f32, f32)>) {
    let (bytes, waveform) = experiments::waveform_of(samples);
    let spec = experiments::link(tx, rx, 1.0e6, &waveform, 10_000, 20_000);
    let profile = rig::link_profile(profile, tx, rx, rx_jitter, &temp.0, environment);
    let run = spec_run(temp, &spec, &profile, BTreeMap::from([(waveform.hash.clone(), bytes)]));
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 25_000_000);
    let capture = rig::read_capture(artifact(&manifest, "rec", 0), 1).remove(0);
    (manifest, capture)
}

fn coupling(tx: &str, rx: &str, gain_db: f64, delay_ns: u64, noise_dbfs: Option<f64>, seed: u64) -> serde_json::Value {
    let mut channel = json!({ "couplings": [{ "tx": tx, "tx_channel": 0, "rx": rx, "rx_channel": 0, "gain_db": gain_db, "delay_ns": delay_ns }] });
    if let Some(noise) = noise_dbfs {
        channel["noise_dbfs_at_0db_gain"] = json!({ rx: noise });
    }
    json!({ "sim.seed": seed, "sim.channel": channel })
}

#[test]
fn v58_08_two_mock_radios_communicate_through_the_channel() {
    let samples = ramp(3_000);
    let temp = rig::TempDir::new("v58-08");
    let (manifest, capture) = link_run(&temp, "a", "b", "ideal", false, coupling("a", "b", -6.0, 1_000, None, 0), &samples);
    assert!(!serde_json::to_string(&manifest.spec.body).unwrap().contains("sim."), "the Spec carries no channel");
    assert_eq!(manifest.run.fidelity.rf, ezsdr_kernel::module_api::RfFidelity::ImpairmentModel);
    assert_eq!(capture.len(), 20_000);
    let gain = 10f64.powf(-6.0 / 20.0);
    for (k, (re, im)) in capture.iter().enumerate() {
        let n = k as i64 - 10_001;
        let expected = if (0..3_000).contains(&n) {
            let (wr, wi) = samples[n as usize];
            (wire(gain * f64::from(wr)), wire(gain * f64::from(wi)))
        } else {
            (0.0, 0.0)
        };
        assert_eq!((re.to_bits(), im.to_bits()), (expected.0.to_bits(), expected.1.to_bits()), "captured sample {k}");
    }
}

#[test]
fn v58_08_b_two_mocks_in_one_run_keep_both_sets_of_sections() {
    // Decision 2, RS-39: two MockRadio instances write the same section names, and the
    // Kernel files each under its writer's source, so both survive. Keyed by name alone,
    // the last instance written won and the other's records were silently gone.
    let temp = rig::TempDir::new("v58-08-sections");
    let (manifest, _) = link_run(&temp, "a", "b", "x3xx", false, coupling("a", "b", -6.0, 1_000, Some(-30.0), 0), &ramp(3_000));
    for suffix in ["bursts", "envelope", "faults", "rejected", "stats"] {
        let name = format!("ezsdr.radio.mock.{suffix}");
        let writers: Vec<_> = manifest.sections.iter().filter(|s| s.name.as_str() == name).map(|s| s.source.clone()).collect();
        assert_eq!(writers, [source("dev_rx"), source("dev_tx")], "{name}");
    }
    // the two are genuinely different documents, not one written twice
    assert_eq!(section(&manifest, "dev_tx", "ezsdr.radio.mock.stats")["rx_blocks"], 0);
    assert_ne!(section(&manifest, "dev_rx", "ezsdr.radio.mock.stats")["rx_blocks"], 0);
    assert_eq!(section(&manifest, "dev_tx", "ezsdr.radio.mock.bursts").as_array().unwrap().len(), 1, "SC-28: the transmitter's burst record");
    assert_eq!(section(&manifest, "dev_rx", "ezsdr.radio.mock.bursts").as_array().unwrap().len(), 0, "the receiver transmits nothing");

    // and the winner does not depend on the selector: the other jitter value, same ids
    let (jitter, _) = link_run(&temp, "a", "b", "x3xx", true, coupling("a", "b", -6.0, 1_000, Some(-30.0), 0), &ramp(3_000));
    assert_eq!(section(&jitter, "dev_tx", "ezsdr.radio.mock.bursts").as_array().unwrap().len(), 1);
    assert_ne!(section(&jitter, "dev_rx", "ezsdr.radio.mock.stats")["rx_blocks"], 0);
}

#[test]
fn kd_01_a_faulted_round_does_not_depend_on_fragment_names() {
    // Phase 3's Review C P2-1, now MA-30's rule (Phase 4, KD-1): a transmitter that
    // reports `device_lost` in the round where the receiver publishes its first block
    // must not decide, by sorting before it, whether that block was published.
    let run = |tx: &str, rx: &str| {
        let temp = rig::TempDir::new("kd-01");
        let (bytes, waveform) = experiments::waveform_of(&ramp(3_000));
        let spec = experiments::link(tx, rx, 1.0e6, &waveform, 10_000, 20_000);
        let mut environment = coupling(tx, rx, -6.0, 1_000, None, 0);
        environment["sim.faults"] = json!([{ "at_ns": 1_999_001, "fault": "device_lost", "target": tx }]);
        let profile = rig::link_profile("x3xx", tx, rx, false, &temp.0, environment);
        let run = spec_run(&temp, &spec, &profile, BTreeMap::from([(waveform.hash.clone(), bytes)]));
        let clock = root(&run);
        let manifest = finish_at(run, clock, T0 + 25_000_000);
        assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: EventKind::parse(EventKind::DEVICE_LOST).unwrap() } });
        let stats = section(&manifest, "dev_rx", "ezsdr.radio.mock.stats");
        (stats["rx_blocks"].clone(), stats["rx_samples"].clone())
    };
    let transmitter_first = run("a", "b");
    let receiver_first = run("z", "a");
    assert_eq!(transmitter_first, receiver_first);
    assert_eq!(receiver_first, (json!(1), json!(2_000)));

    // Both radios lose their device in that round: each is reported, whichever sorts
    // first (Review D, P1-1: the second used to be found and dropped).
    for (tx, rx) in [("a", "b"), ("z", "a")] {
        let temp = rig::TempDir::new("kd-01-both");
        let (bytes, waveform) = experiments::waveform_of(&ramp(3_000));
        let spec = experiments::link(tx, rx, 1.0e6, &waveform, 10_000, 20_000);
        let mut environment = coupling(tx, rx, -6.0, 1_000, None, 0);
        environment["sim.faults"] = json!([
            { "at_ns": 1_999_001, "fault": "device_lost", "target": tx },
            { "at_ns": 1_999_001, "fault": "device_lost", "target": rx }
        ]);
        let profile = rig::link_profile("x3xx", tx, rx, false, &temp.0, environment);
        let run = spec_run(&temp, &spec, &profile, BTreeMap::from([(waveform.hash.clone(), bytes)]));
        let clock = root(&run);
        let manifest = finish_at(run, clock, T0 + 25_000_000);
        let mut lost: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind.as_str() == EventKind::DEVICE_LOST).map(|event| event.source.clone()).collect();
        lost.sort();
        assert_eq!(lost, [source("dev_rx"), source("dev_tx")], "tx {tx}, rx {rx}");
    }
}

#[test]
fn kg_07_a_burst_at_t0_plus_n_samples_is_exact() {
    // Replaces Phase 4's K3 ceiling test (GY-3, Phase 7): with T0 on every declared
    // grid (KC-15) and the transmit clock on its lattice (RM-25, MR-9), a start lead
    // that is not a whole number of samples no longer moves a burst at T0 + n samples.
    let heard = |start_lead_ns: u64| {
        let temp = rig::TempDir::new("kg07");
        let samples = ramp(3_000);
        let (bytes, waveform) = experiments::waveform_of(&samples);
        let spec = experiments::link("a", "b", 1.0e6, &waveform, 10_000, 20_000);
        let mut environment = coupling("a", "b", 0.0, 1_000, None, 0);
        environment["ezsdr.time"] = json!({ "class": "simulation", "start_lead_ns": start_lead_ns });
        let profile = rig::link_profile("ideal", "a", "b", false, &temp.0, environment);
        let run = spec_run(&temp, &spec, &profile, BTreeMap::from([(waveform.hash.clone(), bytes)]));
        let t0 = run.start_instant().unwrap().ticks_in(run.start_instant().unwrap().domain()).unwrap();
        let clock = root(&run);
        let manifest = finish_at(run, clock, T0 + 25_000_000);
        let capture = rig::read_capture(artifact(&manifest, "rec", 0), 1).remove(0);
        let first = capture.iter().position(|sample| *sample != (0.0, 0.0)).unwrap();
        let bursts: Vec<ezsdr_kernel::stream::BurstRecord> = serde_json::from_value(section(&manifest, "dev_tx", "ezsdr.radio.mock.bursts").clone()).unwrap();
        let burst = &bursts[0];
        let tx = manifest.clocks.sample_clocks.iter().find(|record| record.domain == burst.target.domain()).unwrap();
        let ratio = tx.root_ticks_per_tick;
        assert_eq!(ratio.den(), 1);
        assert_eq!(tx.origin.ticks_in(tx.origin.domain()).unwrap() % ratio.num() as i64, 0, "the transmit origin is on its lattice");
        let target = tx.origin.ticks_in(tx.origin.domain()).unwrap() + burst.target.ticks_in(burst.target.domain()).unwrap() * ratio.num() as i64;
        (first, target - t0, burst.requested_target.is_some(), burst.late_by.is_some())
    };
    for lead in [2_000_000_000, 2_000_000_500] {
        assert_eq!(heard(lead), (10_001, 10_000 * 1_000, false, false), "start_lead_ns {lead}");
    }
}

#[test]
fn kc_16_a_scheduled_burst_plays_at_the_sample_its_spec_names_at_3_msps() {
    // 1000/3 root ticks a sample: the instant of sample 10 000 is no whole tick (SB-16, SC-23a).
    let temp = rig::TempDir::new("kc16-3msps");
    let (bytes, waveform) = experiments::waveform_of(&ramp(3_000));
    let spec = experiments::link("a", "b", 3.0e6, &waveform, 10_000, 20_000);
    let profile = rig::link_profile("ideal", "a", "b", false, &temp.0, coupling("a", "b", 0.0, 1_000, None, 0));
    let run = spec_run(&temp, &spec, &profile, BTreeMap::from([(waveform.hash.clone(), bytes)]));
    let t0 = run.start_instant().unwrap().ticks_in(run.start_instant().unwrap().domain()).unwrap();
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 25_000_000);
    let bursts: Vec<ezsdr_kernel::stream::BurstRecord> = serde_json::from_value(section(&manifest, "dev_tx", "ezsdr.radio.mock.bursts").clone()).unwrap();
    let target = bursts[0].target;
    let tx = manifest.clocks.sample_clocks.iter().find(|record| record.domain == target.domain()).unwrap();
    assert_eq!((tx.root_ticks_per_tick.num(), tx.root_ticks_per_tick.den()), (1_000, 3));
    let after_t0 = (tx.origin.ticks_in(tx.origin.domain()).unwrap() - t0) * 3 + target.ticks_in(target.domain()).unwrap() * 1_000;
    assert_eq!(after_t0, 10_000 * 1_000, "in thirds of a root tick after T0");
    assert_eq!(bursts[0].requested_target.map(|at| at.ticks_in(clock).unwrap()), Some(t0 + 3_333_333), "the instant it was booked at, rounded down");
    let capture = rig::read_capture(artifact(&manifest, "rec", 0), 1).remove(0);
    assert_eq!(capture.iter().position(|sample| *sample != (0.0, 0.0)), Some(10_003), "1 us of delay is three samples");
}

#[test]
fn kc_16_a_scheduled_stop_cuts_at_the_sample_its_spec_names_at_3_msps() {
    // The first sample not received is the one the Spec names: rounding the instant up gave one sample more. A whole Run's Stop and a receiver's alike.
    for target in [json!(null), json!({ "kind": "resource", "resource": "b", "path": "" })] {
        for stop in [19_999, 20_000, 20_480] {
            let temp = rig::TempDir::new("kc16-stop");
            let (bytes, waveform) = experiments::waveform_of(&ramp(3_000));
            let mut spec = experiments::link("a", "b", 3.0e6, &waveform, 10_000, 100_000);
            spec["schedule"].as_array_mut().unwrap().push(json!({ "at": { "clock": "b", "offset_ticks": stop }, "action": { "kind": "stop", "target": target } }));
            let profile = rig::link_profile("ideal", "a", "b", false, &temp.0, coupling("a", "b", 0.0, 1_000, None, 0));
            let run = spec_run(&temp, &spec, &profile, BTreeMap::from([(waveform.hash.clone(), bytes)]));
            let clock = root(&run);
            let manifest = finish_at(run, clock, T0 + 60_000_000);
            assert_eq!(rig::read_capture(artifact(&manifest, "rec", 0), 1).remove(0).len(), stop, "stop of {target}");
        }
    }
}

#[test]
fn v58_08_without_a_channel_the_same_spec_hears_nothing() {
    let temp = rig::TempDir::new("v58-08-none");
    let (manifest, capture) = link_run(&temp, "a", "b", "ideal", false, json!({}), &ramp(3_000));
    assert_eq!(manifest.run.fidelity.rf, ezsdr_kernel::module_api::RfFidelity::None);
    assert_eq!(capture.len(), 20_000);
    assert!(capture.iter().all(|sample| *sample == (0.0, 0.0)));
}

#[test]
fn v58_03_channel_noise_reproduces_with_its_seed() {
    let samples = ramp(3_000);
    let temp = rig::TempDir::new("v58-03-noise");
    let noisy = |seed| link_run(&temp, "a", "b", "x3xx", false, coupling("a", "b", -6.0, 1_000, Some(-30.0), seed), &samples);
    let (first, first_capture) = noisy(7);
    let (second, _) = noisy(7);
    let (other, other_capture) = noisy(8);
    assert_eq!(rig::determinism_projection(&first), rig::determinism_projection(&second));
    assert_ne!(artifact(&first, "rec", 0).hash, artifact(&other, "rec", 0).hash);
    let power = |capture: &[(f32, f32)]| capture[..10_000].iter().map(|(re, im)| f64::from(*re).powi(2) + f64::from(*im).powi(2)).sum::<f64>() / 10_000.0;
    for capture in [&first_capture, &other_capture] {
        assert!((power(capture) - 0.001).abs() < 0.0001, "noise power {}", power(capture));
    }
}

#[test]
fn v58_03_a_channel_run_with_a_burst_that_ends_before_the_run_reproduces() {
    // #144: a burst of 3 000 samples ends, and its delayed tail is heard, well before the Run does, while the receiver is still recording; what it records, and every other number of the Manifest, is
    // the same in a second Run of the same seed. (That the transmitter's segment is dropped is witnessed by the Mock's own tests; a Run through the server exposes no count.)
    let samples = ramp(3_000);
    let temp = rig::TempDir::new("v58-03-retire");
    let run = || link_run(&temp, "a", "b", "x3xx", false, coupling("a", "b", -6.0, 1_000, Some(-30.0), 7), &samples);
    let ((first, first_capture), (second, second_capture)) = (run(), run());
    assert_eq!(rig::determinism_projection(&first), rig::determinism_projection(&second));
    assert_eq!(artifact(&first, "rec", 0).hash, artifact(&second, "rec", 0).hash);
    assert_eq!(first_capture, second_capture);
    // The burst ran to its natural end (one completed record, all its samples) and the receiver recorded past its delayed tail (T0 + 10 ms + 3 000 samples + 1 µs).
    let bursts = section(&first, "dev_tx", "ezsdr.radio.mock.bursts").as_array().unwrap();
    assert_eq!((bursts.len(), bursts[0]["samples"].as_u64(), bursts[0]["end"].as_str()), (1, Some(3_000), Some("eob")), "{bursts:?}");
    assert_eq!(first_capture.len(), 20_000);
    let power = |window: &[(f32, f32)]| window.iter().map(|(re, im)| f64::from(*re).powi(2) + f64::from(*im).powi(2)).sum::<f64>() / window.len() as f64;
    assert!(
        power(&first_capture[10_001..13_001]) > 30.0 * power(&first_capture[14_000..]),
        "the burst is heard and, past its tail, only noise is: {} {}",
        power(&first_capture[10_001..13_001]),
        power(&first_capture[14_000..])
    );
}

#[test]
fn v58_12_the_channel_output_does_not_depend_on_block_lengths() {
    let samples = ramp(3_000);
    let environment = coupling("a", "b", -6.0, 1_000, Some(-30.0), 7);
    let temp = rig::TempDir::new("v58-12-channel");
    let (plain, _) = link_run(&temp, "a", "b", "x3xx", false, environment.clone(), &samples);
    let (jitter, _) = link_run(&temp, "a", "b", "x3xx", true, environment, &samples);
    // §58 #12: the channel's output does not depend on the block lengths. Two things have
    // to hold, and the first is what makes the second mean anything.
    assert_eq!(artifact(&plain, "rec", 0).hash, artifact(&jitter, "rec", 0).hash, "the capture must not depend on the block lengths");
    // MR-27: the Run holds two Mocks, so the counts have to be read from the *receiver's*
    // own section. The unqualified name used to compare the transmitter's, whose
    // `rx_blocks` is 0 in both runs, so the assertion passed whatever the receiver did.
    // `rx_samples` is the witness and not `rx_blocks`: the Run's end depends on which block
    // the capture completes in, so jittering the block lengths changes how many samples the
    // receiver was given, while the block *count* rounds to the same 14 either way.
    let receiver = |manifest: &ezsdr_kernel::manifest::Manifest| section(manifest, "dev_rx", "ezsdr.radio.mock.stats").clone();
    let (plain_rx, jitter_rx) = (receiver(&plain), receiver(&jitter));
    assert_eq!(section(&plain, "dev_tx", "ezsdr.radio.mock.stats")["rx_blocks"], 0, "the transmitter has no receive link");
    assert_ne!(plain_rx["rx_samples"], jitter_rx["rx_samples"], "the two runs must really use different block lengths, or the equal capture proves nothing");
}

#[test]
fn v58_08_a_session_hears_a_burst_from_its_first_sample_in_either_instance_order() {
    // `ideal` (no command lead, no LO draws), one sample per microsecond. The transmitter is
    // `a` in one Run and `z` in the other, so the stepping loop visits it before the receiver
    // `b` in one and after it in the other (MA-30 orders by fragment id).
    let samples = ramp(1_000);
    let run = |tx: &str| {
        let temp = rig::TempDir::new(&format!("v58-08-session-{tx}"));
        let profile = rig::link_session_profile("ideal", tx, "b", &temp.0, coupling(tx, "b", 0.0, 0, None, 0));
        let assembly = rig::assemble(&profile, BTreeMap::new());
        let initial = support::rx0_tx0(&assembly);
        let mut run = support::session_run_with(&temp, &profile, assembly, &initial);
        let clock = root(&run);
        run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
        let (bytes, _) = experiments::waveform_of(&samples);
        let entries = [run
            .submit(
                SessionAction::Vocabulary {
                    ns: Namespace::parse("sink").unwrap(),
                    verb: Ident::parse("capture").unwrap(),
                    target: output("rec"),
                    at: Some(TimePoint::new(clock, T0 + 1_990_000)),
                    params: BTreeMap::from([(Key::parse("sink.capture_samples").unwrap(), Value::from(5_000))]),
                },
                None,
            )
            .unwrap()];
        // T0 + 1 999 000 ns is the instant of the receiver's sample 1 999, the last of its
        // first block; the burst starts there, in the round that could have published it.
        run.advance_to(TimePoint::new(clock, T0 + 1_999_000)).unwrap();
        let burst = run
            .submit(
                SessionAction::Vocabulary {
                    ns: Namespace::parse("radio").unwrap(),
                    verb: Ident::parse("start_repeat").unwrap(),
                    target: resource(&format!("{tx}/tx/s0")),
                    at: None,
                    params: Default::default(),
                },
                Some(&bytes),
            )
            .unwrap();
        run.advance_to(TimePoint::new(clock, T0 + 3_500_500)).unwrap();
        let stop = run.submit(SessionAction::Stop { target: Some(resource(&format!("{tx}/tx/s0"))) }, None).unwrap();
        assert!(entries.iter().chain([&burst, &stop]).all(|entry| matches!(entry.outcome, Outcome::Admitted { .. })));
        let manifest = end_session(run, clock, T0 + 8_000_000);
        let capture = artifact(&manifest, "rec", 0);
        (capture.continuity[0].first.ticks_in(capture.continuity[0].first.domain()).unwrap(), rig::read_capture(capture, 1).remove(0))
    };
    let (first_a, capture_a) = run("a");
    let (first_z, capture_z) = run("z");
    assert_eq!((first_a, &capture_a), (first_z, &capture_z), "CH-9: the capture does not depend on the stepping order");
    assert_eq!(first_a, 1_990);
    assert_eq!(capture_a.len(), 5_000);
    for (index, sample) in capture_a.iter().enumerate() {
        let k = first_a + index as i64;
        let expected = if (1_999..=3_500).contains(&k) { samples[((k - 1_999) % 1_000) as usize] } else { (0.0, 0.0) };
        assert_eq!(*sample, expected, "captured sample {k}");
    }
}

#[test]
fn v57_a_software_loopback_session_captures_what_it_transmits() {
    let temp = rig::TempDir::new("v57-loopback");
    let environment = json!({ "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] } });
    let profile = rig::session_profile("ideal", json!({ "id": "mock" }), &temp.0, environment);
    let mut run = loopback_run(&temp, &profile);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let samples = ramp(1_000);
    let (bytes, _) = experiments::waveform_of(&samples);
    let entries = [
        run.submit(
            SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_repeat").unwrap(), target: resource("radio/tx/s0"), at: None, params: Default::default() },
            Some(&bytes),
        )
        .unwrap(),
        run.submit(
            SessionAction::Vocabulary {
                ns: Namespace::parse("sink").unwrap(),
                verb: Ident::parse("capture").unwrap(),
                target: output("rec"),
                at: None,
                params: BTreeMap::from([(Key::parse("sink.capture_samples").unwrap(), Value::from(5_000))]),
            },
            None,
        )
        .unwrap(),
    ];
    assert!(entries.iter().all(|entry| matches!(entry.outcome, Outcome::Admitted { .. })));
    let manifest = end_session(run, clock, T0 + 20_000_000);
    assert_eq!(manifest.action_log.len(), 2, "the repeat and the capture: no Action put a channel in a stream, connect did");
    let capture = artifact(&manifest, "rec", 0);
    let first = capture.continuity[0].first.ticks_in(capture.continuity[0].first.domain()).unwrap();
    let received = rig::read_capture(capture, 1).remove(0);
    assert_eq!(received.len(), 5_000);
    for (index, sample) in received.iter().enumerate() {
        let k = first + index as i64;
        assert_eq!(*sample, samples[((k - 1_000) % 1_000) as usize], "captured sample {k}");
    }
}

// ---------------------------------------------------------------- connect's initial streams (RS-12, RM-30)

fn bursts_of(manifest: &Manifest) -> usize {
    section(manifest, "mock", "ezsdr.radio.mock.bursts").as_array().map_or(0, Vec::len)
}

#[test]
fn v58_a_default_session_has_no_stream_and_nothing_flows() {
    // RM-30: no channel is in a stream unless the Session asks. The default profile still links the
    // radio's `rx0` to its recorder, and the Session connects, advances and ends with nothing flowing.
    for profile_name in ["x3xx", "ideal"] {
        let temp = rig::TempDir::new(&format!("v58-no-stream-{profile_name}"));
        let profile = rig::session_profile(profile_name, json!({ "id": "mock" }), &temp.0, json!({}));
        let assembly = rig::assemble(&profile, BTreeMap::new());
        let run = support::session_run_with(&temp, &profile, assembly, &Default::default());
        assert!(matches!(run.state(), RunState::Running {}), "{profile_name}: {:?}", run.state());
        let clock = root(&run);
        let effective = &run.effective()[&Ident::parse("radio").unwrap()];
        for number in 0..2 {
            for direction in ["rx", "tx"] {
                assert_eq!(effective[&Key::parse(&format!("radio.{direction}.c{number}.stream")).unwrap()], Value::from(-1), "{profile_name}: {direction} c{number}");
            }
        }
        let manifest = end_session(run, clock, T0 + 100_000_000);
        assert!(manifest.clocks.sample_clocks.is_empty(), "{profile_name}: no stream, no SampleClock: {:?}", manifest.clocks.sample_clocks);
        assert!(manifest.artifacts.is_empty(), "{profile_name}: nothing was recorded");
        assert_eq!(manifest.action_log.len(), 0);
    }
}

#[test]
fn v58_membership_alone_transmits_nothing() {
    // A transmit channel in a stream gives the stream its clock and sends no waveform (RM-30).
    let temp = rig::TempDir::new("v58-membership-alone");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let assembly = rig::assemble(&profile, BTreeMap::new());
    let initial = support::asking("radio", &[("radio.rx.c0.stream", ezsdr_kernel::spec::Scalar::Int(0)), ("radio.tx.c0.stream", ezsdr_kernel::spec::Scalar::Int(0))]);
    let mut run = support::session_run_with(&temp, &profile, assembly, &initial);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 5_000_000)).unwrap();
    let capture = SessionAction::Vocabulary {
        ns: Namespace::parse("sink").unwrap(),
        verb: Ident::parse("capture").unwrap(),
        target: output("rec"),
        at: None,
        params: BTreeMap::from([(Key::parse("sink.capture_samples").unwrap(), Value::from(2_000))]),
    };
    run.submit(capture, None).unwrap();
    let manifest = end_session(run, clock, T0 + 20_000_000);
    assert!(manifest.clocks.sample_clocks.iter().any(|c| c.stream().is_some_and(|s| s.path() == "mock/tx/s0")), "the transmit stream has its clock");
    assert_eq!(bursts_of(&manifest), 0, "no burst was sent");
    assert!(rig::read_capture(artifact(&manifest, "rec", 0), 1).remove(0).iter().all(|s| *s == (0.0, 0.0)), "nothing was transmitted into the receiver");
}

#[test]
fn v58_connect_two_streams_each_have_their_own_clock() {
    // Streams are set at connect: two receive and two transmit streams of one channel each, a
    // SampleClock for each, and no Action that put a channel in a stream.
    let temp = rig::TempDir::new("v58-two-streams");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let assembly = rig::assemble(&profile, BTreeMap::new());
    let one = ezsdr_kernel::spec::Scalar::Int(1);
    let zero = ezsdr_kernel::spec::Scalar::Int(0);
    let initial = support::asking("radio", &[("radio.rx.c0.stream", zero.clone()), ("radio.rx.c1.stream", one.clone()), ("radio.tx.c0.stream", zero), ("radio.tx.c1.stream", one)]);
    let run = support::session_run_with(&temp, &profile, assembly, &initial);
    let clock = root(&run);
    let manifest = end_session(run, clock, T0 + 20_000_000);
    let mut streams: Vec<_> = manifest.clocks.sample_clocks.iter().filter_map(|c| Some(c.stream()?.path().to_owned())).collect();
    streams.sort();
    // The recorder is linked to `rx0` only, and a receive stream with no link has no block to give a clock.
    assert_eq!(streams, ["mock/rx/s0", "mock/tx/s0", "mock/tx/s1"], "one clock for each stream that runs, none shared");
    assert_eq!(manifest.action_log.len(), 0, "connect did it all");
}

#[test]
fn v58_initial_values_are_the_first_values() {
    // The rate a Session asks for at connect is the rate of its first SampleClock, and the
    // configuration it starts with holds the frequency and gain; a rate the grid does not hold is
    // coerced under a Session's `warn` and recorded (SB-45).
    let temp = rig::TempDir::new("v58-initial-values");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let assembly = rig::assemble(&profile, BTreeMap::new());
    let num = |x: f64| ezsdr_kernel::spec::Scalar::Num(ezsdr_kernel::spec::Finite::new(x).unwrap());
    let initial = support::asking(
        "radio",
        &[
            ("radio.rx.c0.stream", ezsdr_kernel::spec::Scalar::Int(0)),
            ("radio.rx.s0.sample_rate_hz", num(19.5e6)),
            ("radio.rx.c0.frequency_hz", num(2.45e9)),
            ("radio.rx.c0.gain_db", num(10.0)),
            ("radio.rx.c0.antenna", ezsdr_kernel::spec::Scalar::from("TX/RX")),
        ],
    );
    let run = support::session_run_with(&temp, &profile, assembly, &initial);
    let clock = root(&run);
    let effective = run.effective()[&Ident::parse("radio").unwrap()].clone();
    assert_eq!(effective[&Key::parse("radio.rx.s0.sample_rate_hz").unwrap()], Value::num(20.0e6).unwrap(), "coerced to the grid");
    assert_eq!(effective[&Key::parse("radio.rx.c0.frequency_hz").unwrap()], Value::num(2.45e9).unwrap());
    assert_eq!(effective[&Key::parse("radio.rx.c0.gain_db").unwrap()], Value::num(10.0).unwrap());
    assert_eq!(effective[&Key::parse("radio.rx.c0.antenna").unwrap()], Value::from("TX/RX"));
    let manifest = end_session(run, clock, T0 + 5_000_000);
    let rx = manifest.clocks.sample_clocks.iter().find(|c| c.stream().is_some_and(|s| s.path() == "mock/rx/s0")).expect("the receive clock");
    assert_eq!((rx.nominal_rate.num(), rx.nominal_rate.den()), (20_000_000, 1), "the first clock has the asked rate");
    let preview = manifest.admission.coercions_preview.iter().find(|item| item.coercion.key.as_str() == "radio.rx.s0.sample_rate_hz").expect("the coercion is recorded");
    assert_eq!((preview.coercion.requested.clone(), preview.coercion.applied.clone()), (Value::num(19.5e6).unwrap(), Value::num(20.0e6).unwrap()));
    assert_eq!(manifest.spec.body["resources"]["radio"]["requires"]["radio.rx.s0.sample_rate_hz"]["value"], 19.5e6, "the Spec holds what was asked, not what was applied");
    assert_eq!(manifest.spec.body["requirements"]["vocabularies"], json!([{ "id": "radio", "major": 2 }]));
}

#[test]
fn v58_connect_refuses_what_the_layout_cannot_carry_at_validate() {
    // The rules a Spec's `requires` meets, RM-31 and RM-32 among them, judge an initial request at
    // Validate, before anything is prepared (SB-39).
    let ask = |requests: &[(&str, ezsdr_kernel::spec::Scalar)], name: &str| {
        let temp = rig::TempDir::new(name);
        // One 10 GbE link, as the default profile has (RM-32).
        let selector = json!({ "id": "mock", "link_gbps": [10] });
        let profile = rig::session_profile("x3xx", selector, &temp.0, json!({}));
        let assembly = rig::assemble(&profile, BTreeMap::new());
        let run = support::session_run_with(&temp, &profile, assembly, &support::asking("radio", requests));
        finish_checked(run)
    };
    use ezsdr_kernel::spec::{Finite, Scalar};
    let num = |x: f64| Scalar::Num(Finite::new(x).unwrap());
    // RM-31: a transmit channel in a stream and the same board's receive antenna on TX/RX.
    let duplex = ask(&[("radio.tx.c0.stream", Scalar::Int(0)), ("radio.rx.c0.stream", Scalar::Int(0)), ("radio.rx.c0.antenna", Scalar::from("TX/RX"))], "v58-rm31");
    assert!(matches!(duplex.termination.reason, Termination::Failed { stage: Stage::Validate, .. }), "{:?}", duplex.termination.reason);
    assert!(duplex.admission.rejected.iter().any(|item| item.reason.starts_with("RM-31") && item.reason.contains("transmit channel c0")), "{:?}", duplex.admission.rejected);
    assert!(duplex.clocks.sample_clocks.is_empty(), "nothing started");
    // RM-32: 200 + 100 and 200 + 50 Msps are over one 10 GbE link (800 MB/s); 100 + 100 is exactly at it.
    let streams = |first: f64, second: f64| {
        [("radio.rx.c0.stream", Scalar::Int(0)), ("radio.rx.c1.stream", Scalar::Int(1)), ("radio.rx.s0.sample_rate_hz", num(first)), ("radio.rx.s1.sample_rate_hz", num(second))]
    };
    for (second, name) in [(100.0e6, "v58-rm32-over"), (50.0e6, "v58-rm32-over-50")] {
        let over = ask(&streams(200.0e6, second), name);
        assert!(matches!(over.termination.reason, Termination::Failed { stage: Stage::Validate, .. }), "{:?}", over.termination.reason);
        assert!(over.admission.rejected.iter().any(|item| item.reason.starts_with("RM-32")), "{:?}", over.admission.rejected);
        assert!(over.clocks.sample_clocks.is_empty());
    }
    let at = ask(&streams(100.0e6, 100.0e6), "v58-rm32-at");
    assert!(!matches!(at.termination.reason, Termination::Failed { .. }), "{:?}", at.termination.reason);
    // A key no Vocabulary owns is refused at Validate too, and the Run exists to say so (RS-12).
    let unknown = ask(&[("zzz.x", Scalar::Int(1))], "v58-unknown-key");
    assert!(matches!(unknown.termination.reason, Termination::Failed { stage: Stage::Validate, .. }), "{:?}", unknown.termination.reason);
}

#[test]
fn v58_03_a_run_reproduces_from_its_own_manifest() {
    let temp = rig::TempDir::new("v58-03-reproduce");
    let samples = ramp(3_000);
    let (first, _) = link_run(&temp, "a", "b", "x3xx", true, coupling("a", "b", -6.0, 1_000, Some(-30.0), 11), &samples);
    let (bytes, waveform) = experiments::waveform_of(&samples);
    assert_eq!(first.inputs, vec![waveform.clone()]);
    let rerun = spec_run(&temp, &first.spec.body, &first.binding.body, BTreeMap::from([(waveform.hash.clone(), bytes)]));
    let clock = root(&rerun);
    let second = finish_at(rerun, clock, T0 + 25_000_000);
    assert_eq!(rig::determinism_projection(&first), rig::determinism_projection(&second));
}

#[test]
fn mr_34_a_scheduled_radio_value_update_is_refused_at_validate() {
    // A radio key with no update class (a rate: RM-27) cannot be scheduled in a Spec (RS-52, SB-16).
    let temp = rig::TempDir::new("mr-34-scheduled-refused");
    let (bytes, waveform) = experiments::waveform_of(&vec![(0.5, 0.0); 1_000]);
    let mut spec = experiments::transmit(1.0e6, &waveform, true, "send_asap_and_flag", 1_000, Some(20_000));
    spec["schedule"].as_array_mut().unwrap().push(json!({
        "at": { "clock": "radio", "offset_ticks": 5_000 },
        "action": { "kind": "update_parameter", "target": { "kind": "resource", "resource": "radio", "path": "" }, "key": "radio.rx.s0.sample_rate_hz", "value": 1.0e6 }
    }));
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let assembly = rig::assemble(&profile, BTreeMap::from([(waveform.hash.clone(), bytes)]));
    let run = ezsdr_kernel::coordinator::start_spec_run(&spec, &profile, assembly).expect("a refused Spec is a failed Run");
    assert!(
        matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, reason } } if reason.contains("radio.rx.s0.sample_rate_hz")),
        "the schedule's radio value update is the reason: {:?}",
        run.state()
    );
    // The control: the same Spec without that schedule item is not refused at Validate.
    let mut control = experiments::transmit(1.0e6, &waveform, true, "send_asap_and_flag", 1_000, Some(20_000));
    control["schedule"].as_array_mut().unwrap().push(json!({
        "at": { "clock": "radio", "offset_ticks": 5_000 },
        "action": { "kind": "stop", "target": { "kind": "resource", "resource": "radio", "path": "" } }
    }));
    let (bytes, waveform) = experiments::waveform_of(&vec![(0.5, 0.0); 1_000]);
    let assembly = rig::assemble(&profile, BTreeMap::from([(waveform.hash.clone(), bytes)]));
    let run = ezsdr_kernel::coordinator::start_spec_run(&control, &profile, assembly).expect("the control Spec starts");
    assert!(!matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, .. } }), "{:?}", run.state());
    let _ = finish_checked(run);
}

#[test]
fn mr_18_a_scheduled_receive_value_is_refused_by_the_provider_for_its_instant() {
    // A receive value is `cold` (RM-27), so a Spec's schedule of one passes validate; its Action carries an instant, which a staged value
    // never has (RM-21), so the Provider refuses it at run time, naming the cause. Values change through Session actions only.
    let temp = rig::TempDir::new("mr-18-scheduled-receive");
    let (bytes, waveform) = experiments::waveform_of(&vec![(0.5, 0.0); 1_000]);
    let mut spec = experiments::transmit(1.0e6, &waveform, true, "send_asap_and_flag", 1_000, Some(20_000));
    spec["schedule"].as_array_mut().unwrap().push(json!({
        "at": { "clock": "radio", "offset_ticks": 5_000 },
        "action": { "kind": "update_parameter", "target": { "kind": "resource", "resource": "radio", "path": "" }, "key": "radio.rx.c0.frequency_hz", "value": 1.0e9 }
    }));
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let assembly = rig::assemble(&profile, BTreeMap::from([(waveform.hash.clone(), bytes)]));
    let run = ezsdr_kernel::coordinator::start_spec_run(&spec, &profile, assembly).expect("a Spec starts");
    assert!(!matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, .. } }), "validate passes: {:?}", run.state());
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 60_000_000);
    let refused: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].payload["kind"], "update_parameter");
    assert!(refused[0].payload["reason"].as_str().unwrap().contains("instant"), "{}", refused[0].payload["reason"]);
}
