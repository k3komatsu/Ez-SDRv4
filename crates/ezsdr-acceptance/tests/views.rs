//! #74 S2c, RM-2: the two views of a receive stream, `rx<k>` (cf32) and `rx<k>_sc16` (sc16), as a Spec reaches them through the Kernel on the Mock: SC-3 refuses a link between a view and a port of
//! the other contract, SB-17 names a feed from a view that does not exist, and a capture Sink on each view records the same stream in its own bytes, one gap alike. The oracles are written here
//! (the ramp's code, `D`, the byte layout), not taken from `ezsdr_hostmem` or the Mock.

mod support;

use std::collections::BTreeMap;
use std::path::Path;

use ezsdr_acceptance::{experiments, responder, rig};
use ezsdr_kernel::manifest::{ArtifactRef, Manifest};
use ezsdr_kernel::run::{RunState, Stage, Termination};
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::stream::GapCause;
use serde_json::{Value as Json, json};
use support::{T0, artifact, finish_at, finish_checked, root, spec_run};

/// `D` as RM-2 states it: the code times `fl32(1/32767)` (`0x3800_0100`), in f32.
fn d(code: i16) -> f32 {
    f32::from(code) * f32::from_bits(0x3800_0100)
}

/// The Mock's ramp code of the sample at stream tick `tick` on block position `channel` (MR-13): `re` the tick as a wrapping `i16`, `im` 512 per position.
fn ramp(tick: i64, channel: usize) -> (i16, i16) {
    ((tick.rem_euclid(65_536) as u16) as i16, (512 * channel) as i16)
}

/// A receive Spec of `channels` channels with the recorder `rec` on `rx0`, and its profile; with `with16`, the recorder `rec16` on `rx0_sc16` as well, bound and placed as `rec` is.
fn two_view_documents(dir: &Path, channels: i64, samples: i64, with16: bool, environment: Json) -> (Json, Json) {
    let mut spec = experiments::receive(channels, 1.0e6, 1.0e9, Some(samples));
    let mut profile = rig::spec_profile("x3xx", json!({ "id": "mock", "rx_test_pattern": "ramp" }), dir, environment);
    if with16 {
        let mut output = spec["outputs"][0].clone();
        output["id"] = json!("rec16");
        output["feed"]["port"]["port"] = json!("rx0_sc16");
        spec["outputs"].as_array_mut().unwrap().push(output);
        profile["bindings"]["rec16"] = profile["bindings"]["rec"].clone();
        let mut placement = profile["placements"]["links"][0].clone();
        placement["from"]["port"] = json!("rx0_sc16");
        placement["to"]["component"] = json!("rec16");
        profile["placements"]["links"].as_array_mut().unwrap().push(placement);
    }
    (spec, profile)
}

/// The Run of those documents to `horizon` ns after T0, finished: both recorders are written by then, and each test asserts the artifacts complete.
fn run_to(temp: &rig::TempDir, spec: &Json, profile: &Json, horizon: i64) -> Manifest {
    let run = spec_run(temp, spec, profile, BTreeMap::new());
    let clock = root(&run);
    finish_at(run, clock, T0 + horizon)
}

/// An artifact's file, read whole (once).
fn bytes_of(artifact: &ArtifactRef) -> Vec<u8> {
    std::fs::read(artifact.uri.strip_prefix("file://").expect("a file artifact")).expect("the artifact's file")
}

/// The SigMF metadata beside a capture's data file.
fn meta_of(artifact: &ArtifactRef) -> Json {
    let data = artifact.uri.strip_prefix("file://").expect("a file artifact");
    assert!(data.ends_with(".sigmf-data"), "{data}");
    serde_json::from_str(&std::fs::read_to_string(Path::new(data).with_extension("sigmf-meta")).expect("the metadata file")).expect("SigMF metadata is JSON")
}

/// The sample index a capture's first map starts at, which is the tick of its first sample in the stream's SampleClock.
fn first_tick(artifact: &ArtifactRef) -> i64 {
    let map = &artifact.continuity[0];
    map.first.ticks_in(map.domain).unwrap()
}

/// One capture of `samples` samples of `channels` channels in each view, checked down to the bytes: the files are `8 n c` and `4 n c` bytes, the SigMF datatypes are `cf32_le` and `ci16_le`, and each
/// sample's frame holds the channels one after another (HD-3), the sc16 codes being the ramp's and the cf32 components `D` of them bit for bit.
fn assert_two_captures(channels: usize, samples: usize, test: &str) {
    let temp = rig::TempDir::new(test);
    let (spec, profile) = two_view_documents(&temp.0, channels as i64, samples as i64, true, json!({}));
    let manifest = run_to(&temp, &spec, &profile, 60_000_000);
    let (wide, narrow) = (artifact(&manifest, "rec", 0), artifact(&manifest, "rec16", 0));
    assert!(!wide.partial && !narrow.partial, "both recorders finished");
    assert_eq!((wide.size_bytes, narrow.size_bytes), (8 * (samples * channels) as u64, 4 * (samples * channels) as u64), "8 and 4 bytes per sample and channel");
    assert_eq!(wide.continuity, narrow.continuity, "one stream: the same first sample, count, gaps and validity");
    assert_eq!((wide.continuity.len(), first_tick(wide)), (1, 0));
    assert_eq!((meta_of(wide)["global"]["core:datatype"].clone(), meta_of(narrow)["global"]["core:datatype"].clone()), (json!("cf32_le"), json!("ci16_le")));
    let (wide_bytes, narrow_bytes) = (bytes_of(wide), bytes_of(narrow));
    assert_eq!((wide_bytes.len(), narrow_bytes.len()), (8 * samples * channels, 4 * samples * channels), "the files are as long as the artifacts say");
    for sample in 0..samples {
        for channel in 0..channels {
            let code = ramp(sample as i64, channel);
            let (at16, at32) = ((sample * channels + channel) * 4, (sample * channels + channel) * 8);
            let got = (i16::from_le_bytes(narrow_bytes[at16..at16 + 2].try_into().unwrap()), i16::from_le_bytes(narrow_bytes[at16 + 2..at16 + 4].try_into().unwrap()));
            assert_eq!(got, code, "sc16 sample {sample} channel {channel}");
            let seen = (u32::from_le_bytes(wide_bytes[at32..at32 + 4].try_into().unwrap()), u32::from_le_bytes(wide_bytes[at32 + 4..at32 + 8].try_into().unwrap()));
            assert_eq!(seen, (d(code.0).to_bits(), d(code.1).to_bits()), "cf32 sample {sample} channel {channel}");
        }
    }
    // The Manifest names each recorder's view: the plan's link into `rec16` leaves `rx0_sc16` and carries sc16, the one into `rec` leaves `rx0` and carries cf32.
    let links = &manifest.plan.as_ref().expect("a plan").links;
    for (output, port, contract) in [("rec", "rx0", "ezsdr.stream.cf32"), ("rec16", "rx0_sc16", "ezsdr.stream.sc16")] {
        let link = links.iter().find(|link| link.to.component.as_str() == output).unwrap_or_else(|| panic!("no planned link into {output}"));
        assert_eq!((link.from.port.as_str(), link.contract.as_str()), (port, contract), "{output}");
    }
}

#[test]
fn n74_s2_a_capture_of_the_sc16_view_is_the_cf32_capture_in_codes() {
    // One channel, then two: 40 000 samples take the ramp's code past 32 767, so negative codes are compared too.
    assert_two_captures(1, 40_000, "views-1ch");
    assert_two_captures(2, 40_000, "views-2ch");
}

#[test]
fn n74_s2_recording_the_sc16_view_leaves_the_cf32_capture_unchanged() {
    // S2a T-m3: the second recorder changes nothing `rec` writes: the same bytes, size and ContentHash with and without it.
    let temp = rig::TempDir::new("views-unchanged");
    let (spec, profile) = two_view_documents(&temp.0, 2, 20_000, false, json!({}));
    let alone = run_to(&temp, &spec, &profile, 40_000_000);
    let (spec, profile) = two_view_documents(&temp.0, 2, 20_000, true, json!({}));
    let both = run_to(&temp, &spec, &profile, 40_000_000);
    let (left, right) = (artifact(&alone, "rec", 0), artifact(&both, "rec", 0));
    assert!(!left.partial && !right.partial);
    assert_eq!((left.size_bytes, right.size_bytes), (8 * 2 * 20_000, 8 * 2 * 20_000));
    assert_eq!(left.hash, right.hash);
    assert_eq!(left.continuity, right.continuity);
    let (a, b) = (bytes_of(left), bytes_of(right));
    assert_eq!((a.len(), b.len()), (320_000, 320_000));
    assert!(a == b, "the cf32 capture's bytes differ when the sc16 recorder is added");
}

#[test]
fn n74_s2_both_captures_of_an_overrun_keep_the_same_gap() {
    // RM-17, RM-2: an overrun is one gap, one event, and the same loss in both views' captures, whose cause is the overflow restart (not a link drop).
    let gap = ezsdr_radio::x3xx::timing().overflow_restart_gap_ns;
    let samples = 144_996_u64; // RM-17's bound G + w at 1 MS/s, as v58_06 pins it
    let faults = json!({ "sim.faults": [{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }] });
    let temp = rig::TempDir::new("views-overrun");
    let (spec, profile) = two_view_documents(&temp.0, 1, 100_000, true, faults);
    let manifest = run_to(&temp, &spec, &profile, gap + 1_000_000 + 100_000_000 + 60_000_000);
    let (wide, narrow) = (artifact(&manifest, "rec", 0), artifact(&manifest, "rec16", 0));
    assert!(!wide.partial && !narrow.partial, "both recorders finished");
    assert_eq!((wide.size_bytes, narrow.size_bytes), (800_000, 400_000));
    for (artifact, what) in [(wide, "cf32"), (narrow, "sc16")] {
        let gaps = &artifact.continuity[0].gaps;
        assert_eq!(gaps.len(), 1, "{what}: {gaps:?}");
        assert_eq!(gaps[0].cause, GapCause::OverflowRestart {}, "{what}: an overflow restart, not a link drop");
        assert_eq!((gaps[0].start.ticks_in(gaps[0].start.domain()).unwrap(), gaps[0].len, gaps[0].lost, gaps[0].link_dropped), (1_000, samples, Some(samples), 0), "{what}");
        assert_eq!(artifact.marks.len(), 1, "{what}: {:?}", artifact.marks);
        assert_eq!(artifact.marks[0].kind.as_str(), ezsdr_radio::kinds::RX_OVERFLOW, "{what}");
    }
    assert_eq!(wide.continuity, narrow.continuity, "the two maps are one");
    let counter = manifest.events.counters.iter().find(|row| row.source == support::source("mock/rx/s0") && row.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).expect("a counter row");
    assert_eq!(counter.count, 1, "one RX_OVERFLOW for the stream, not one per view");
    assert_eq!(manifest.events.delivered.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).count(), 1);
    // Whatever the gap, each cf32 component is D of the sc16 code at the same place, and the capture is no all-zero pair.
    let (wide_bytes, narrow_bytes) = (bytes_of(wide), bytes_of(narrow));
    assert_eq!((wide_bytes.len(), narrow_bytes.len()), (800_000, 400_000));
    let mut nonzero = 0;
    for component in 0..2 * 100_000 {
        let code = i16::from_le_bytes(narrow_bytes[component * 2..component * 2 + 2].try_into().unwrap());
        assert_eq!(u32::from_le_bytes(wide_bytes[component * 4..component * 4 + 4].try_into().unwrap()), d(code).to_bits(), "component {component}");
        nonzero += usize::from(code != 0);
    }
    assert!(nonzero > 0, "an all-zero capture proves no conversion");
}

/// The Mini Reactive Radio's Spec and profile with the responder fed from `from_port` of `b`, its `rx` port declared `consumer` (a contract id). The profile's placement names the same port.
fn reactor_documents(dir: &Path, from_port: &str, consumer: &str) -> (Json, Json, BTreeMap<ezsdr_kernel::hash::ContentHash, Vec<u8>>) {
    let (ping_bytes, ping) = experiments::waveform_of(&vec![(0.5, 0.0); 1_000]);
    let (pong_bytes, mut pong) = experiments::waveform_of(&vec![(0.0, 0.5); 500]);
    pong.id = Ident::parse("pong").unwrap();
    let hash = responder::impl_hash();
    let mut spec = experiments::ping_pong("a", "b", 1.0e6, &ping, &pong, 10_000, 5_000_000, "drop_and_flag", 20_000, (responder::IMPL_ID, &hash));
    spec["graph"]["links"][0]["from"]["port"] = json!(from_port);
    spec["graph"]["components"]["responder"]["ports"][0]["contract"] = json!(consumer);
    let mut profile = rig::ping_pong_profile("x3xx", "a", "b", false, dir, json!({}));
    profile["placements"]["links"][1]["from"]["port"] = json!(from_port);
    (spec, profile, BTreeMap::from([(ping.hash.clone().unwrap(), ping_bytes), (pong.hash.clone().unwrap(), pong_bytes)]))
}

/// How the Run of those documents began: the Validate-stage reason if it was refused there, `None` if it got past Validate.
fn validate_refusal(from_port: &str, consumer: &str, test: &str) -> Option<String> {
    let temp = rig::TempDir::new(test);
    let (spec, profile, inputs) = reactor_documents(&temp.0, from_port, consumer);
    let run = spec_run(&temp, &spec, &profile, inputs);
    let refusal = match run.state() {
        RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, reason } } => Some(reason.clone()),
        _ => None,
    };
    let _ = finish_checked(run);
    refusal
}

#[test]
fn n74_s2_sc3_refuses_a_link_between_the_other_contract_s_port_and_a_view() {
    // SC-3 in both directions, at Validate, naming both contracts: the sc16 view into a cf32 port, the cf32 view into an sc16 port. The same links with the views' own contracts get past it.
    let (cf32, sc16) = ("ezsdr.stream.cf32", "ezsdr.stream.sc16");
    for (port, consumer, mismatch) in [("rx0_sc16", cf32, true), ("rx0", sc16, true), ("rx0", cf32, false), ("rx0_sc16", sc16, false)] {
        let refusal = validate_refusal(port, consumer, &format!("views-sc3-{port}-{}", consumer.rsplit('.').next().unwrap()));
        match (mismatch, refusal) {
            (true, Some(reason)) => assert!(reason.contains(cf32) && reason.contains(sc16), "{port} into a {consumer} port: the reason names both contracts: {reason}"),
            (true, None) => panic!("{port} into a {consumer} port passed Validate"),
            (false, Some(reason)) => panic!("{port} into a {consumer} port was refused at Validate: {reason}"),
            (false, None) => {}
        }
    }
}

#[test]
fn n74_s2_the_kernel_still_checks_a_sink_feed_from_either_view() {
    // SB-17: a feed names a source port that exists. Both views are, and a name that merely starts like one is not.
    let temp = rig::TempDir::new("views-feeds");
    let (spec, profile) = two_view_documents(&temp.0, 1, 1_000, true, json!({}));
    let run = spec_run(&temp, &spec, &profile, BTreeMap::new());
    assert!(!matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, .. } }), "both views are admitted: {:?}", run.state());
    let _ = finish_checked(run);
    for (name, test) in [("rx0_sc17", "views-feed-sc17"), ("rx9_sc16", "views-feed-rx9"), ("rx0_sc16x", "views-feed-sc16x"), ("rx00_sc16", "views-feed-rx00")] {
        let temp = rig::TempDir::new(test);
        let (mut spec, profile) = two_view_documents(&temp.0, 1, 1_000, true, json!({}));
        spec["outputs"][1]["feed"]["port"]["port"] = json!(name);
        let run = spec_run(&temp, &spec, &profile, BTreeMap::new());
        match run.state() {
            RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, reason } } => {
                assert!(reason.contains("SB-17") && reason.contains(name) && reason.contains("does not exist"), "{name}: {reason}");
            }
            other => panic!("{name} was not refused at Validate: {other:?}"),
        }
        let _ = finish_checked(run);
    }
}
