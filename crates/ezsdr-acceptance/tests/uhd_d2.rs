//! Phase 10 stage D2 on the FakeDevice (T11b): the receive stream through a gate into a capture in the device-paced class. A port clock is declared on the data thread of a component while the Provider owns
//! the receive stream's own clock. The gate's window is given in input sample indices, so the gap it leaves in the capture is the same whatever the receive blocks' length; the verdicts read only that gap,
//! the clock records and the receive block lengths the tap saw, never how long the host took.

mod hold;
mod observe;
mod ping_pong;
mod support;

use std::sync::Arc;

use ezsdr_acceptance::{rig, stream_clock};
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::stream::GapCause;
use ezsdr_radio_uhd::{Device, FakeConfig, FakeDevice};
use hold::*;
use observe::*;
use ping_pong::watchdog;
use ping_pong::*;
use serde_json::json;
use support::artifact;

/// The gate is closed for input samples `[CLOSED_FROM, CLOSED_TO)`: inside the 2 000-sample blocks' second and third block, inside the 3 000-sample blocks' second.
const CLOSED_FROM: i64 = 3_000;
const CLOSED_TO: i64 = 4_500;
/// The capture ends after this many samples, well before the Run's `Stop`.
const CAPTURE: i64 = 20_000;

/// One Run with receive blocks of `block_len` samples a call. Returns the Manifest and the length of the first receive block the tap saw.
fn run(block_len: i64) -> (Manifest, u32) {
    let temp = rig::TempDir::new("uhd_d2");
    let mut c = carrier(&temp, "send_asap_and_flag", FAKE_TURNAROUND_NS);
    let port = |name: &str, direction: &str| json!({ "name": name, "direction": direction, "contract": "ezsdr.stream.cf32" });
    // The carrier's responder answers nothing here: leave it, its links and its placement out.
    c.spec["graph"]["components"].as_object_mut().unwrap().remove("responder");
    c.spec["graph"]["links"].as_array_mut().unwrap().retain(|l| l["to"]["component"] != "responder" && l["from"]["component"] != "responder");
    c.profile["placements"]["links"].as_array_mut().unwrap().retain(|l| l["to"]["component"] != "responder" && l["from"]["component"] != "responder");
    c.profile["placements"]["islands"][0]["components"] = json!([]);
    add_component(
        &mut c.spec,
        &mut c.profile,
        "gate",
        &stream_clock::gate(),
        &[(stream_clock::params::CLOSED_FROM, json!(CLOSED_FROM), None), (stream_clock::params::CLOSED_TO, json!(CLOSED_TO), None)],
    );
    add_component(&mut c.spec, &mut c.profile, "tap", &stream_clock::tap(), &[]);
    c.spec["graph"]["components"]["gate"]["ports"] = json!([port("rx", "in"), port("out", "out")]);
    c.spec["graph"]["components"]["tap"]["ports"] = json!([port("in", "in")]);
    let end = |component: &str, name: &str| json!({ "component": component, "port": name });
    let link = |from: (&str, &str), to: (&str, &str)| json!({ "from": end(from.0, from.1), "to": end(to.0, to.1), "policy": "drop_oldest", "capacity": 64 });
    c.spec["graph"]["links"].as_array_mut().unwrap().extend([link(("radio", "rx0"), ("gate", "rx")), link(("radio", "rx0"), ("tap", "in"))]);
    let module = c.profile["placements"]["links"][0]["link"].clone();
    // The capture's feed is the gate's output: its placed link leaves the gate, not the radio.
    c.profile["placements"]["links"][0] = json!({ "link": module, "from": end("gate", "out"), "to": end("rec", "in") });
    for (from, to) in [(("radio", "rx0"), ("gate", "rx")), (("radio", "rx0"), ("tap", "in"))] {
        c.profile["placements"]["links"].as_array_mut().unwrap().push(json!({ "link": module, "from": end(from.0, from.1), "to": end(to.0, to.1) }));
    }
    c.spec["outputs"][0]["feed"] = json!({ "port": end("gate", "out"), "policy": "drop_oldest", "capacity": 64 });
    c.spec["outputs"][0]["params"]["sink.capture_samples"] = json!(CAPTURE);

    c.profile["bindings"]["radio"]["selector"]["block_len"] = json!(block_len);
    watchdog::watch();
    let device: Arc<dyn Device> = Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, loopback_delay_samples: FAKE_DELAY_SAMPLES, ..FakeConfig::default() }));
    let open: ezsdr_server::OpenDevice = Arc::new(move |_: &str| Ok(device.clone()));
    let implementations = stream_clock::implementations();
    stream_clock::TAPPED.lock().unwrap().clear();
    let assembly = ezsdr_server::assemble(&c.profile, c.inputs.clone(), implementations, Some(&open), None, None, Vec::new()).expect("a valid profile");
    let (manifest, _) = finish(start(&c, assembly));
    completed(&manifest);
    let first = stream_clock::TAPPED.lock().unwrap().iter().find(|t| t.who == "tap").expect("the tap saw a receive block").header.len;
    (manifest, first)
}

#[test]
fn uhd_d2_a_gated_receive_is_one_omitted_gap_whatever_the_block_length() {
    let _guard = trace_lock();
    let (short, long) = (run(2_000), run(3_000));
    assert_ne!(short.1, long.1, "the two Runs must cut the receive stream differently");
    for (manifest, _) in [&short, &long] {
        let capture = artifact(manifest, "rec", 0);
        // A drop on either `drop_oldest` link of the chain (radio to gate, gate to the capture) would turn the `Omitted` gap into a `Stream` one: it is lost evidence, not a verdict.
        let plan = manifest.plan.as_ref().expect("a plan");
        let dropped: Vec<_> = manifest
            .links
            .iter()
            .filter(|record| plan.links.iter().any(|l| l.id == record.link && ((l.from.component.as_str() == "radio" && l.to.component.as_str() == "gate") || l.from.component.as_str() == "gate")))
            .filter(|record| record.drops != Some(0))
            .collect();
        if !dropped.is_empty() || capture.continuity.iter().any(|map| map.gaps.iter().any(|gap| gap.link_dropped > 0)) {
            lost_capture(format!("{dropped:?} {:?}", capture.continuity));
        }
        assert_eq!(capture.continuity.len(), 1, "{:?}", capture.continuity);
        let gaps: Vec<_> = capture.continuity[0].gaps.iter().map(|gap| (gap.start.ticks_in(gap.start.domain()).unwrap(), gap.len, gap.lost, gap.cause)).collect();
        assert_eq!(gaps, vec![(CLOSED_FROM, (CLOSED_TO - CLOSED_FROM) as u64, Some((CLOSED_TO - CLOSED_FROM) as u64), GapCause::Omitted {})]);
        // The Provider's own record is untouched: one stream record for the receive stream, and the gate's is the one port record, which is the capture's clock and is ended.
        let records = &manifest.clocks.sample_clocks;
        let streams = records.iter().filter(|r| r.stream().is_some_and(|s| s.path().ends_with("rx/s0"))).count();
        let ports: Vec<_> = records.iter().filter(|r| r.port().is_some_and(|p| p.component.as_str() == "gate")).collect();
        assert_eq!((streams, ports.len()), (1, 1), "{records:?}");
        assert_eq!(capture.continuity[0].domain, ports[0].domain);
        assert!(ports[0].ended_at.is_some(), "{:?}", ports[0]);
    }
}
