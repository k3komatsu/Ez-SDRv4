//! The Vision §59 rehearsal on `FakeDevice` (plan/phase7/00-overview.md §7, §8): the
//! Phase 2–6 experiments under a UHD profile, assembled by the server's catalogue, with
//! the fake device in place of a USRP. The same steps on an X310 are bench B3–B7.

mod support;

// The shared per-test wall watchdog (plan 30 §7, R05): a manual clock a mutant freezes would
// hang the test until the harness's timeout; this aborts instead. One implementation, shared
// with `ezsdr-radio-uhd`'s `tests/common` and `ezsdr-server`'s `tests/protocol.rs`.
#[path = "../../ezsdr-radio-uhd/tests/common/watchdog.rs"]
mod watchdog;

// The Run a UHD test drives (note 51 §6.2): names a real-time bound at the call that met it. `run.rs` takes `creation_limit` and `infra` from this root.
#[path = "../../ezsdr-radio-uhd/tests/common/run.rs"]
mod run;

use std::collections::BTreeMap;
use std::sync::Arc;

use ezsdr_acceptance::{experiments, rig};
use ezsdr_kernel::event::EventKind;
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ResourceId;
use ezsdr_kernel::manifest::{ArtifactRef, Manifest};
use ezsdr_kernel::run::{StopCause, Termination};
use ezsdr_kernel::session::{Outcome, SessionAction};
use ezsdr_kernel::spec::{Ident, Key, Namespace, Scalar, Value};
use ezsdr_kernel::stream::BurstRecord;
use ezsdr_kernel::time::TimePoint;
use ezsdr_radio::payloads::{RxOverflowCause, RxOverflowPayload};
use ezsdr_radio_uhd::{Device, FakeConfig, FakeDevice, FakeFault};
use run::{Declared, Expect, Run};
use serde_json::{Value as Json, json};
use support::{T0, artifact, end_session, finish_at, loopback_run, modules, output, resource, root, section, source, spec_run};
use watchdog::infra::{creation_limit, infra, rig_delay, timing};

/// Root ticks per millisecond: the X310's 200 MHz master clock (UR-7).
const MS: i64 = 200_000;

fn fake() -> Arc<dyn Device> {
    fake_device()
}

fn fake_device() -> Arc<FakeDevice> {
    // The smoke set runs on the manual clock (plan 30 §4.4), which is what the watchdog
    // bounds (R05): every Run of this file builds its device here, before it starts.
    watchdog::watch();
    Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, ..FakeConfig::default() }))
}

fn envelope() -> Json {
    json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 999_000_000.0, "hi_hz": 1_001_000_000.0 }], "max_gain_db": 0.0, "tx_enabled": [true] } })
}

fn uhd_spec_run(temp: &rig::TempDir, spec: &Json, inputs: BTreeMap<ContentHash, Vec<u8>>) -> Run {
    let profile = rig::uhd_profile(&temp.0, false, envelope());
    Run::start_spec(spec, &profile, rig::assemble_on(&profile, inputs, fake()), Declared::default()).expect("Spec Run starts")
}

fn uhd_session(temp: &rig::TempDir) -> Run {
    uhd_session_asking(temp, support::rx0)
}

/// A Session that receives and transmits on c0, both asked for at `connect` (RS-12).
fn uhd_loopback_session(temp: &rig::TempDir) -> Run {
    uhd_session_asking(temp, support::rx0_tx0)
}

fn uhd_session_asking(temp: &rig::TempDir, asking: fn(&ezsdr_kernel::coordinator::Assembly) -> ezsdr_kernel::session::InitialRequests) -> Run {
    let profile = rig::uhd_profile(&temp.0, true, envelope());
    let assembly = rig::assemble_on(&profile, BTreeMap::new(), fake());
    let mut run = Run::connect(&profile, &asking(&assembly), assembly, Declared::default()).expect("Session connects");
    let t0 = run.start_instant().expect("a start instant");
    run.advance_to(TimePoint::new(t0.domain(), t0.ticks_in(t0.domain()).unwrap() + MS)).unwrap();
    run
}

/// Runs a Spec Run for `ms` after T0, in the device's time, and finishes it.
fn finish_after(mut run: Run, ms: i64) -> Manifest {
    let t0 = run.start_instant().expect("a start instant");
    let _ = run.run_until_end(TimePoint::new(t0.domain(), t0.ticks_in(t0.domain()).unwrap() + ms * MS));
    run.finish()
}

/// A Mock Spec Run of `spec` under the `x3xx` profile with `environment`, advanced to
/// `horizon_ms` after T0 (the acceptance Mock root is 1 GHz, so a millisecond is 1 000 000
/// ticks). `advance_to` schedules its horizon as a wakeup: `run_until_end` would run the round at
/// the Mock's next own wakeup — past a 140 ms gap — before it compares the horizon.
fn mock_spec_manifest(temp: &rig::TempDir, spec: &Json, environment: Json, horizon_ms: i64) -> Manifest {
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, environment);
    let mut run = spec_run(temp, spec, &profile, BTreeMap::new());
    let clock = root(&run);
    // `Ended` is the expected answer for a Run the Policy stopped before its horizon.
    let _ = run.advance_to(TimePoint::new(clock, T0 + horizon_ms * 1_000_000));
    run.finish()
}

/// A UHD Spec Run on `device`, its binding asking for `block_len` samples a receive call (the
/// one input a test reads a device's prefix from: a scripted fault fires at the next call).
fn uhd_spec_run_on(temp: &rig::TempDir, spec: &Json, block_len: i64, device: Arc<dyn Device>, declared: Declared) -> Run {
    let mut profile = rig::uhd_profile(&temp.0, false, envelope());
    profile["bindings"]["radio"]["selector"]["block_len"] = json!(block_len);
    let assembly = rig::assemble_on(&profile, BTreeMap::new(), device);
    Run::start_spec(spec, &profile, assembly, declared).expect("Spec Run starts")
}

/// The UHD Spec Run's T0 in device ticks, read from a throwaway Run of the same Spec on a fresh
/// fake: a scripted fault is the fake's device time since its zero, and T0 is known only after a
/// Run has armed. The manual clock runs at real time while its participants are idle (host.rs
/// M5), so two builds of one Run differ by their construction time; a caller places a fault far
/// enough from a call boundary that the difference cannot move it, and asserts the difference is
/// inside that margin.
fn spec_t0(spec: &Json) -> i64 {
    let temp = rig::TempDir::new("uhd-59-t0");
    let run = uhd_spec_run(&temp, spec, BTreeMap::new());
    let t0 = run.start_instant().expect("a start instant");
    let ticks = t0.ticks_in(t0.domain()).unwrap();
    let _ = finish_after(run, 1);
    ticks
}

/// The fake's device time `ticks` after its zero, as a scripted fault takes it: `FakeDevice::ticks_of`
/// turns it into master-clock ticks (5 ns a tick at 200 MHz), so the nanosecond value is exact.
fn device_ns(ticks: i64) -> std::time::Duration {
    std::time::Duration::from_nanos((i128::from(ticks) * 1_000_000_000 / (MS as i128 * 1_000)) as u64)
}

/// A manual-clock fake with scripted faults.
fn fake_with_faults(faults: Vec<FakeFault>) -> Arc<dyn Device> {
    watchdog::watch();
    Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, faults, ..FakeConfig::default() }))
}

/// Asserts a Run's T0 is within `margin` of the probe's: the fault a test placed from the probe's
/// T0 stays where it was derived.
fn started_within(run: &Run, t0: i64, margin: i64) {
    let started = run.start_instant().expect("a start instant");
    let ticks = started.ticks_in(started.domain()).unwrap();
    // A drift past the margin is a missed timing precondition (the manual clock runs at real time while its participants idle), not a verdict on the code under test: the runners re-run the test alone.
    if (ticks - t0).abs() >= margin {
        timing(&format!("the UHD Run's T0 drifted {} ticks from the probe's (margin {margin})", ticks - t0));
    }
    assert!((ticks - t0).abs() < margin, "the UHD Run's T0 drifted {} ticks from the probe's (margin {margin})", ticks - t0);
}

fn written() -> EventKind {
    EventKind::parse(ezsdr_sink::CAPTURE_WRITTEN).unwrap()
}

/// Waits up to three seconds of the device's time for the next capture the Session writes.
fn wait_capture(run: &mut Run, from: usize) {
    let now = run.now();
    let found = run.wait_for(&[written()], from, TimePoint::new(now.domain(), now.ticks_in(now.domain()).unwrap() + 3_000 * MS)).unwrap();
    assert!(found.is_some(), "no capture was written");
}

fn capture(n: i64, at: Option<TimePoint>) -> SessionAction {
    SessionAction::Vocabulary {
        ns: Namespace::parse("sink").unwrap(),
        verb: Ident::parse("capture").unwrap(),
        target: output("rec"),
        at,
        params: BTreeMap::from([(Key::parse("sink.capture_samples").unwrap(), Value::from(n))]),
    }
}

fn set(key: &str, value: Value) -> SessionAction {
    SessionAction::SetParameter { target: resource("radio"), key: Key::parse(key).unwrap(), value, at: None }
}

fn admitted(run: &mut Run, action: SessionAction, waveform: Option<&[u8]>) {
    let entry = run.submit(action, waveform).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
}

/// A QPSK pseudo-noise waveform, so that each offset of it is unambiguous.
fn pn(n: usize) -> Vec<(f32, f32)> {
    let mut state: u32 = 0x1234_5678;
    (0..n)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // Amplitude: the sc16 code 13 107 (0.40000305), so that the Module's quantization leaves the waveform as it is (#74 S3a).
            let bit = |b: u32| if state >> b & 1 == 1 { ezsdr_hostmem::dequantize(13_107) } else { -ezsdr_hostmem::dequantize(13_107) };
            (bit(30), bit(29))
        })
        .collect()
}

fn capture_artifact(manifest: &Manifest) -> &ArtifactRef {
    manifest.artifacts.iter().find(|(output, _)| output.as_str() == "rec").and_then(|(_, list)| list.first()).unwrap_or_else(|| panic!("no capture: {:?}", manifest.artifacts))
}

fn samples(artifact: &ArtifactRef) -> Vec<(f32, f32)> {
    rig::read_capture(artifact, 1).remove(0)
}

#[test]
fn uhd_59_one_spec_mock_and_uhd_profiles() {
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(10_000));
    let temp = rig::TempDir::new("uhd-59-mock");
    let mock_profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let run = spec_run(&temp, &spec, &mock_profile, BTreeMap::new());
    let clock = root(&run);
    let mock = finish_at(run, clock, T0 + 20_000_000);
    let uhd_temp = rig::TempDir::new("uhd-59-uhd");
    let uhd = finish_after(uhd_spec_run(&uhd_temp, &spec, BTreeMap::new()), 50);
    // The same Spec document, byte for byte; only the profile changed (§58 #1, §59).
    assert_eq!(mock.spec.hash, uhd.spec.hash);
    assert_eq!(mock.spec.body, uhd.spec.body);
    assert!(modules(&mock).contains(&"ezsdr.radio.mock"));
    assert!(modules(&uhd).contains(&"ezsdr.radio.uhd"));
    assert_eq!(uhd.run.execution_class, Some(ezsdr_kernel::module_api::ExecutionClass::Hardware));
    for manifest in [&mock, &uhd] {
        assert_eq!(artifact(manifest, "rec", 0).size_bytes, 80_000, "10 000 cf32 samples");
    }
}

#[test]
fn uhd_59_a_rate_and_a_frequency_one_ulp_off_their_grid_values_are_those_values_under_reject() {
    // RM-8, SB-6a on the UHD Module: the Run completes under the keys' default `reject` with no coercion, the report holds the grid values to the bit, and the device was asked for the grid values, never the written ones.
    let (rate, frequency) = (1.0 / (11.0 / 200e6), 0.1 * 3.0 * 1e9);
    assert!(rate != 200e6 / 11.0 && frequency != 3e8, "the requests are not the grid values");
    let spec = experiments::receive(1, rate, frequency, Some(1_000));
    let temp = rig::TempDir::new("uhd-59-ulp");
    let device = fake_device();
    let run = uhd_spec_run_on(&temp, &spec, 1_000, device.clone(), Declared::default());
    let manifest = finish_after(run, 20);
    assert!(!matches!(manifest.termination.reason, Termination::Failed { .. }), "{:?}", manifest.termination.reason);
    assert!(manifest.admission.coercions_preview.is_empty(), "{:?}", manifest.admission.coercions_preview);
    let effective = &manifest.prepare.reports[&Ident::parse("radio").unwrap()].effective;
    for (name, grid) in [("radio.rx.s0.sample_rate_hz", 200e6_f64 / 11.0), ("radio.rx.c0.frequency_hz", 3e8_f64)] {
        assert!(matches!(&effective[&Key::parse(name).unwrap()], Value::Scalar(Scalar::Num(x)) if x.get().to_bits() == grid.to_bits()), "{name}: {:?}", effective[&Key::parse(name).unwrap()]);
    }
    assert_eq!(manifest.spec.body["resources"]["radio"]["requires"]["radio.rx.s0.sample_rate_hz"]["value"].as_f64(), Some(rate), "the Spec holds what was written");
    let calls = device.calls();
    let apply = &calls[first(&calls, "apply rx 0")];
    assert!(apply.contains(&format!("rate={} ", 200e6_f64 / 11.0)) && apply.contains("freq=300000000 "), "the device was asked for the grid values: {apply}");
    assert!(!apply.contains(&format!("rate={rate} ")), "{apply}");
}

#[test]
fn uhd_59_a_nearest_request_records_the_asked_and_the_chosen_value_with_no_coercion() {
    // RM-8: a rate and a gain the grids do not hold, asked as `nearest` under the keys' default `reject`: both Providers choose alike, and the Manifest keeps the request and the choice.
    let mut spec = experiments::receive(1, 1.0e6, 1.0e9, Some(1_000));
    let requires = &mut spec["resources"]["radio"]["requires"];
    requires["radio.rx.s0.sample_rate_hz"] = json!({ "kind": "nearest", "value": 1_100_000.0, "min": 1_100_000.0 });
    requires["radio.rx.c0.gain_db"] = json!({ "kind": "nearest", "value": 0.2 });
    let temp = rig::TempDir::new("uhd-59-nearest-mock");
    let mock = mock_spec_manifest(&temp, &spec, envelope(), 20);
    let uhd_temp = rig::TempDir::new("uhd-59-nearest-uhd");
    let uhd = finish_after(uhd_spec_run(&uhd_temp, &spec, BTreeMap::new()), 50);
    for manifest in [&mock, &uhd] {
        assert!(!matches!(manifest.termination.reason, Termination::Failed { .. }), "{:?}", manifest.termination.reason);
        assert!(manifest.admission.coercions_preview.is_empty() && manifest.admission.warnings.is_empty(), "{:?}", manifest.admission);
        let report = &manifest.prepare.reports[&Ident::parse("radio").unwrap()];
        assert!(report.coercions.is_empty() && report.warnings.is_empty(), "{report:?}");
        assert_eq!(report.effective[&Key::parse("radio.rx.s0.sample_rate_hz").unwrap()], Value::num(200e6 / 181.0).unwrap());
        assert_eq!(report.effective[&Key::parse("radio.rx.c0.gain_db").unwrap()], Value::num(0.0).unwrap());
        assert_eq!(manifest.spec.body["resources"]["radio"]["requires"]["radio.rx.c0.gain_db"], json!({ "kind": "nearest", "value": 0.2, "min": null, "max": null }), "the Spec holds what was asked");
    }
}

#[test]
fn uhd_59_receive_capture_starts_at_the_requested_index() {
    let mut spec = experiments::receive(1, 1.0e6, 1.0e9, None);
    spec["schedule"] = json!([]);
    let spec = experiments::with_timed_capture(spec, 10_000, 50_000);
    let temp = rig::TempDir::new("uhd-59-index");
    let manifest = finish_after(uhd_spec_run(&temp, &spec, BTreeMap::new()), 100);
    let map = &capture_artifact(&manifest).continuity[0];
    assert_eq!((map.first.ticks_in(map.first.domain()).unwrap(), map.end.ticks_in(map.end.domain()).unwrap()), (50_000, 60_000));
}

#[test]
fn uhd_59_a_capture_s_file_says_its_frequency_and_when_it_was() {
    // HD-15a, HD-15b: a receiver's file opened in another tool shows the frequency and the date: the device's read-back and the Run's relation to UTC reached the Sink. On the fake's
    // running clock, since a manual one's relation holds at one instant only, and there the file has no date.
    let mut spec = experiments::receive(1, 1.0e6, 1.0e9, None);
    spec["schedule"] = json!([]);
    let spec = experiments::with_timed_capture(spec, 10_000, 50_000);
    let temp = rig::TempDir::new("uhd-59-sigmf");
    let real = || Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Real, ..FakeConfig::default() }));
    let meta_on = |device: Arc<FakeDevice>| -> (Manifest, Json) {
        let manifest = finish_after(uhd_spec_run_on(&temp, &spec, 2_000, device, Declared::default()), 100);
        let data = capture_artifact(&manifest).uri.strip_prefix("file://").unwrap().to_owned();
        let meta = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(&data).with_extension("sigmf-meta")).unwrap()).unwrap();
        (manifest, meta)
    };
    let (manifest, meta) = meta_on(real());
    let segment = &meta["captures"][0];
    assert_eq!((&segment["core:frequency"], &meta["global"]["ezsdr:frequency"]), (&json!(1.0e9), &json!([1.0e9])));
    // The same instant by the Manifest: sample 50 000's root tick through the recorded relation, within a microsecond below.
    let relation = manifest.clocks.relations.iter().find(|relation| relation.target() == ezsdr_kernel::id::ClockDomainId::UTC).expect("a relation to UTC");
    let clock = manifest.clocks.sample_clocks.iter().find(|clock| clock.domain == capture_artifact(&manifest).continuity[0].domain).expect("the capture's clock");
    let tick = clock.origin.ticks_in(clock.root).unwrap() + 50_000 * clock.root_ticks_per_tick.num() as i64;
    let nanos = relation.offset().ticks_in(relation.target()).unwrap() + (tick - relation.measured_at().ticks_in(clock.root).unwrap()) * 5;
    let date = segment["core:datetime"].as_str().expect("a date");
    let fraction: i64 = date.strip_suffix('Z').and_then(|date| date.split_once('.')).expect("a fraction").1.parse().unwrap();
    assert_eq!(fraction, nanos / 1_000 % 1_000_000, "{date}");
    assert!(segment["ezsdr:datetime_uncertainty_ns"].as_i64().unwrap() > 0, "{segment}");
    let (_, meta) = meta_on(fake_device());
    assert!(meta["captures"][0].get("core:datetime").is_none(), "{meta}");
}

#[test]
fn uhd_59_a_scheduled_burst_is_recorded() {
    let wave = pn(1_000);
    let (bytes, waveform) = experiments::waveform_of(&wave);
    let spec = experiments::transmit(1.0e6, &waveform, false, "drop_and_flag", 5_000, None);
    let temp = rig::TempDir::new("uhd-59-burst");
    let run = uhd_spec_run(&temp, &spec, BTreeMap::from([(waveform.hash, bytes)]));
    let t0 = run.start_instant().unwrap();
    let manifest = finish_after(run, 50);
    let bursts: Vec<BurstRecord> = serde_json::from_value(section(&manifest, "usrp", "ezsdr.radio.uhd.bursts").clone()).unwrap();
    assert_eq!(bursts.len(), 1, "{bursts:?}");
    assert_eq!(bursts[0].samples, 1_000);
    let clock = manifest.clocks.sample_clocks.iter().find(|r| r.domain == bursts[0].target.domain()).expect("the burst's SampleClock");
    let n = clock.root_ticks_per_tick.num() as i64;
    assert_eq!(
        clock.origin.ticks_in(clock.origin.domain()).unwrap() + bursts[0].target.ticks_in(bursts[0].target.domain()).unwrap() * n,
        t0.ticks_in(t0.domain()).unwrap() + 5_000 * n,
        "5 000 samples after T0"
    );
    assert!(!manifest.events.delivered.iter().any(|e| e.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR));
}

#[test]
fn uhd_59_a_value_outside_the_rf_envelope_is_refused_at_connect_and_at_runtime() {
    // Note 47 stage 4: the envelope is checked on the initial values and on a transmit value during the Run (RM-19, RM-21, RM-27: `cold`). The
    // receive form is the next test.
    let (_, refused) = session_on(&[("radio.tx.c0.stream", Scalar::Int(0)), ("radio.tx.c0.frequency_hz", num(2.4e9))], envelope(), 10, refused());
    assert!(
        matches!(refused.state(), ezsdr_kernel::run::RunState::CleanedUp { termination: ezsdr_kernel::run::Termination::Failed { reason, .. } } if reason.contains("radio.rf_envelope")),
        "{:?}",
        refused.state()
    );
    let _ = refused.finish();
    let temp = rig::TempDir::new("uhd-59-rf");
    let mut run = uhd_loopback_session(&temp);
    let entry = run.submit(set("radio.tx.c0.frequency_hz", Value::num(2.4e9).unwrap()), None).unwrap();
    let Outcome::Rejected { violations } = &entry.outcome else { panic!("a runtime radio value change was admitted") };
    assert!(violations.iter().any(|violation| violation.check.as_str() == "radio.rf_envelope"), "{violations:?}");
    assert!(run.effective()[&Ident::parse("radio").unwrap()].get(&Key::parse("radio.tx.c0.frequency_hz").unwrap()) != Some(&Value::num(2.4e9).unwrap()));
    let manifest = run.finish();
    assert!(manifest.action_log.iter().any(|logged| logged.seq == entry.seq && matches!(logged.outcome, Outcome::Rejected { .. })), "the rejection is logged");
}

#[test]
fn uhd_59_a_receive_antenna_outside_the_rf_envelope_is_refused_on_a_stopped_stream_without_a_device_call() {
    // §58 #16 on the UHD Module, receive form: on a stopped stream an antenna outside the envelope is refused at admission, logged, and never
    // dispatched, so the device is not touched (RM-19, RM-21); one inside it is staged.
    let mut envelope = envelope();
    envelope["radio.rf_envelope"]["antenna_ports"] = json!(["RX2"]);
    let (device, mut run) = session_on(&[("radio.rx.c0.stream", Scalar::Int(0))], envelope, 10, Declared::default());
    admitted(&mut run, SessionAction::Stop { target: Some(resource("radio/rx/s0")) }, None);
    let calls = device.calls().len();
    let entry = run.submit(set("radio.rx.c0.antenna", Value::from("TX/RX")), None).unwrap();
    let Outcome::Rejected { violations } = &entry.outcome else { panic!("an antenna outside the envelope was admitted: {:?}", entry.outcome) };
    assert!(violations.iter().any(|v| v.check.as_str() == "radio.rf_envelope"), "{violations:?}");
    admitted(&mut run, set("radio.rx.c0.antenna", Value::from("RX2")), None);
    assert!(!device.calls()[calls..].iter().any(|call| call.starts_with("apply")), "{:?}", device.calls());
    let manifest = run.finish();
    assert!(manifest.action_log.iter().any(|logged| logged.seq == entry.seq && matches!(logged.outcome, Outcome::Rejected { .. })), "the rejection is logged");
    assert!(!manifest.events.delivered.iter().any(|e| e.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED), "nothing was dispatched, so the Provider refused nothing");
}

#[test]
fn uhd_57_the_session_loopback_captures_what_it_transmits() {
    let temp = rig::TempDir::new("uhd-57");
    let mut run = uhd_loopback_session(&temp);
    let wave = pn(1_000);
    let (bytes, _) = experiments::waveform_of(&wave);
    let repeat = SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_repeat").unwrap(), target: resource("radio/tx/s0"), at: None, params: BTreeMap::new() };
    admitted(&mut run, repeat, Some(&bytes));
    let from = run.events(0).len();
    let now = run.now();
    // Ahead of the Run's time, past the repeat's restart lead (EA-17, UR-25).
    admitted(&mut run, capture(3_000, Some(TimePoint::new(now.domain(), now.ticks_in(now.domain()).unwrap() + 100 * MS))), None);
    wait_capture(&mut run, from);
    let manifest = run.finish();
    let captured = samples(capture_artifact(&manifest));
    assert_eq!(captured.len(), 3_000);
    // QPSK takes four values, so the offset is found from a run of 32 samples.
    let offset = (0..1_000).find(|k| (0..32).all(|i| captured[i] == wave[(k + i) % 1_000])).expect("the capture holds the waveform");
    for (index, sample) in captured.iter().enumerate() {
        assert_eq!(*sample, wave[(offset + index) % 1_000], "captured sample {index}");
    }
}

/// `D(q)`, written from the spec: `q * fl32(1/32767)` as the bits `0x3800_0100` (RM-2), not through hostmem.
fn oracle_d(q: i16) -> f32 {
    f32::from(q) * f32::from_bits(0x3800_0100)
}

/// `Q(x) = clamp(rne(fl32(x * 32767)), -32768, 32767)` (RM-13), written from the spec, not through hostmem.
fn oracle_q(x: f32) -> i16 {
    (x * 32_767.0).round_ties_even().clamp(-32_768.0, 32_767.0) as i16
}

/// One waveform for both Providers: off-grid values, ties, a saturating value on each side, -0.0, `D(-32768)`, and an imaginary part that differs from the real one.
fn off_grid_waveform() -> Vec<(f32, f32)> {
    let mut wave: Vec<(f32, f32)> = pn(1_000).iter().enumerate().map(|(k, &(re, im))| (re + 0.000_03 * k as f32, 0.7 * im - 0.000_02 * k as f32)).collect();
    let tie = 2.5f32 / 32_767.0;
    assert_eq!(tie * 32_767.0, 2.5, "the tie is exact in binary32");
    wave[10] = (tie, -tie);
    wave[11] = (-tie, tie);
    wave[12] = (1.5, -1.5);
    wave[13] = (1.0e30, -3.4e38);
    wave[14] = (-0.0, oracle_d(-32_768));
    wave[15] = (1.0, 0.5 / 32_767.0);
    wave
}

/// Every I/Q bit of both Providers' captures of one waveform is `D(Q(x))` and the two captures are equal (RM-13, MR-32, MR-35, UR).
#[test]
fn n74_s5_the_mock_and_the_fake_give_one_code_for_one_waveform() {
    let wave = off_grid_waveform();
    let expected: Vec<(f32, f32)> = wave.iter().map(|&(re, im)| (oracle_d(oracle_q(re)), oracle_d(oracle_q(im)))).collect();
    // The oracle holds what the test claims: a tie to even (2.5 -> 2, -2.5 -> -2), saturation on each side, the lowest code.
    let codes: Vec<(i16, i16)> = wave.iter().map(|&(re, im)| (oracle_q(re), oracle_q(im))).collect();
    assert_eq!(&codes[10..16], &[(2, -2), (-2, 2), (32_767, -32_768), (32_767, -32_768), (0, -32_768), (32_767, 0)]);
    let (bytes, _) = experiments::waveform_of(&wave);

    // (a) the Mock, `ideal` software loopback.
    let temp = rig::TempDir::new("n74-s5-mock");
    let environment = json!({ "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] } });
    let profile = rig::session_profile("ideal", json!({ "id": "mock" }), &temp.0, environment);
    let mut run = loopback_run(&temp, &profile);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 1_000_000)).unwrap();
    let repeat = SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_repeat").unwrap(), target: resource("radio/tx/s0"), at: None, params: BTreeMap::new() };
    assert!(matches!(run.submit(repeat, Some(&bytes)).unwrap().outcome, Outcome::Admitted { .. }));
    assert!(matches!(run.submit(capture(3_000, None), None).unwrap().outcome, Outcome::Admitted { .. }));
    let manifest = end_session(run, clock, T0 + 20_000_000);
    let from_mock = rig::read_capture(artifact(&manifest, "rec", 0), 1).remove(0);

    // (b) the UHD FakeDevice, loopback Session.
    let temp = rig::TempDir::new("n74-s5-fake");
    let mut run = uhd_loopback_session(&temp);
    admitted(
        &mut run,
        SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_repeat").unwrap(), target: resource("radio/tx/s0"), at: None, params: BTreeMap::new() },
        Some(&bytes),
    );
    let from = run.events(0).len();
    let now = run.now();
    admitted(&mut run, capture(3_000, Some(TimePoint::new(now.domain(), now.ticks_in(now.domain()).unwrap() + 100 * MS))), None);
    wait_capture(&mut run, from);
    let from_fake = samples(capture_artifact(&run.finish()));

    // Each Provider starts at its own delay: align modulo the repeat period by a run of 32 samples (every bit of the waveform differs somewhere within it).
    let bits = |s: &(f32, f32)| (s.0.to_bits(), s.1.to_bits());
    let aligned = |captured: &[(f32, f32)], name: &str| {
        assert_eq!(captured.len(), 3_000, "{name}: 3 000 samples");
        let offset = (0..1_000).find(|k| (0..32).all(|i| bits(&captured[i]) == bits(&expected[(k + i) % 1_000]))).unwrap_or_else(|| panic!("{name}: the capture holds the waveform"));
        // Wrong implementation per assertion: truncation or ties-away (a code off), a clamp to +-1 (the saturated pair), a /32768 scale (every sample), a -0.0 kept as -0.0 where `D(Q(-0.0))` is +0.0 (index 14), a lost imaginary part (the pairs).
        for (index, sample) in captured.iter().enumerate() {
            assert_eq!(bits(sample), bits(&expected[(offset + index) % 1_000]), "{name}: sample {index} is D(Q(x))");
        }
        // The capture as one period of the waveform, from the waveform's own first sample.
        let mut period = vec![(0f32, 0f32); 1_000];
        for (index, sample) in captured.iter().enumerate().take(1_000) {
            period[(offset + index) % 1_000] = *sample;
        }
        period
    };
    let mock = aligned(&from_mock, "Mock");
    let fake = aligned(&from_fake, "Fake");
    // The Providers equal each other bit for bit: implied by the two oracle checks, kept as the statement this test exists for.
    assert_eq!(mock.iter().map(bits).collect::<Vec<_>>(), fake.iter().map(bits).collect::<Vec<_>>(), "the Mock and the Fake agree");
}

// ---------------------------------------------------------------- connect's initial streams (RS-12, RM-30)

/// A Session on a FakeDevice the test keeps, asking `requests` of the radio at `connect`, advanced
/// `ms` past T0; the device's call trace and the Run.
fn session_on(requests: &[(&str, Scalar)], envelope: Json, ms: i64, declared: Declared) -> (Arc<FakeDevice>, Run) {
    session_with_layout(requests, envelope, ms, None, declared)
}

/// As [`session_on`], the radio's `rx` and `tx` lists replaced by `layout` when given.
fn session_with_layout(requests: &[(&str, Scalar)], envelope: Json, ms: i64, layout: Option<(Json, Json)>, declared: Declared) -> (Arc<FakeDevice>, Run) {
    let temp = rig::TempDir::new("uhd-initial");
    let mut profile = rig::uhd_profile(&temp.0, true, envelope);
    if let Some((rx, tx)) = layout {
        profile["bindings"]["radio"]["selector"]["rx"] = rx;
        profile["bindings"]["radio"]["selector"]["tx"] = tx;
    }
    let device = fake_device();
    let assembly = rig::assemble_on(&profile, BTreeMap::new(), device.clone());
    let mut run = Run::connect(&profile, &support::asking("radio", requests), assembly, declared).expect("the Session's entry is valid");
    if matches!(run.state(), ezsdr_kernel::run::RunState::Running {}) {
        let t0 = run.start_instant().expect("a start instant");
        run.advance_to(TimePoint::new(t0.domain(), t0.ticks_in(t0.domain()).unwrap() + ms * MS)).unwrap();
    }
    drop(temp);
    (device, run)
}

/// A Session its test expects refused at `connect` (RM-31, RM-33, RM-19).
fn refused() -> Declared {
    Declared { end: Some(Expect::Refused), ..Declared::default() }
}

fn first(calls: &[String], prefix: &str) -> usize {
    calls.iter().position(|call| call.starts_with(prefix)).unwrap_or_else(|| panic!("no call starts with {prefix:?}: {calls:?}"))
}

fn num(x: f64) -> Scalar {
    Scalar::Num(ezsdr_kernel::spec::Finite::new(x).unwrap())
}

#[test]
fn uhd_59_a_default_session_configures_and_opens_nothing() {
    // RM-30: no stream, so no streamer is opened and no front end configured, and the recorder
    // linked to `rx0` hears nothing; the Session still connects.
    let (device, run) = session_on(&[], envelope(), 100, Declared::default());
    assert!(matches!(run.state(), ezsdr_kernel::run::RunState::Running {}), "{:?}", run.state());
    let calls = device.calls();
    for prefix in ["apply rx", "apply tx", "rx_open", "tx_open", "rx_start", "tx_send"] {
        assert!(!calls.iter().any(|call| call.starts_with(prefix)), "{prefix}: {calls:?}");
    }
    let manifest = run.finish();
    assert!(manifest.clocks.sample_clocks.is_empty() && manifest.artifacts.is_empty(), "{:?}", manifest.clocks.sample_clocks);
}

#[test]
fn uhd_59_initial_values_are_applied_before_the_streamers_open() {
    // What a Session asks at connect is configured in prepare, ahead of the arm that opens the
    // streamers, and the streams start and send afterwards (UR-12, UR-13, UR-15).
    let envelope = json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 999_000_000.0, "hi_hz": 1_001_500_000.0 }], "max_gain_db": 20.0, "tx_enabled": [true] } });
    let requests = [
        ("radio.rx.c0.stream", Scalar::Int(0)),
        ("radio.rx.s0.sample_rate_hz", num(2.0e6)),
        ("radio.rx.c0.frequency_hz", num(1.0005e9)),
        ("radio.rx.c0.gain_db", num(10.0)),
        ("radio.rx.c0.antenna", Scalar::from("TX/RX")),
        ("radio.tx.c0.stream", Scalar::Int(0)),
        ("radio.tx.s0.sample_rate_hz", num(2.0e6)),
        ("radio.tx.c0.frequency_hz", num(1.0005e9)),
        ("radio.tx.c0.gain_db", num(5.0)),
    ];
    // The transmit channel is in a stream, so a receive antenna on TX/RX would break RM-31: ask RX2.
    let requests: Vec<_> = requests.into_iter().map(|(key, value)| if key == "radio.rx.c0.antenna" { (key, Scalar::from("RX2")) } else { (key, value) }).collect();
    let (device, mut run) = session_on(&requests, envelope, 5, Declared::default());
    assert!(matches!(run.state(), ezsdr_kernel::run::RunState::Running {}), "{:?}", run.state());
    let calls = device.calls();
    let (apply_rx, apply_tx) = (first(&calls, "apply rx 0 rate=2000000 freq=1000500000 gain=10 antenna=RX2"), first(&calls, "apply tx 0 rate=2000000 freq=1000500000 gain=5"));
    let (open_rx, open_tx) = (first(&calls, "rx_open"), first(&calls, "tx_open"));
    assert!(apply_rx < open_rx && apply_rx < open_tx && apply_tx < open_rx && apply_tx < open_tx, "every initial value is applied before any streamer opens: {calls:?}");
    assert!(open_rx < first(&calls, "rx_start"), "the receive streamer starts after it opens: {calls:?}");
    let _ = &mut run;
    let manifest = run.finish();
    assert_eq!(manifest.action_log.len(), 0, "no call but connect asked for any of it");
    let rx = manifest.clocks.sample_clocks.iter().find(|c| c.stream().is_some_and(|s| s.path() == "usrp/rx/s0")).expect("the receive clock");
    assert_eq!((rx.nominal_rate.num(), rx.nominal_rate.den()), (2_000_000, 1), "the first clock has the asked rate");
}

#[test]
fn uhd_59_a_named_selector_calls_the_device_as_the_unnamed_one() {
    // RM-28: the same Session on the same layout written plain and with names: the device sees the same
    // calls, none carrying a name, and the Manifest has the same clocks.
    let envelope = json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 999_000_000.0, "hi_hz": 1_001_500_000.0 }], "max_gain_db": 20.0, "tx_enabled": [true, true] } });
    let requests = [
        ("radio.rx.c1.stream", Scalar::Int(0)),
        ("radio.rx.s0.sample_rate_hz", num(2.0e6)),
        ("radio.rx.c1.frequency_hz", num(1.0005e9)),
        ("radio.rx.c1.gain_db", num(10.0)),
        ("radio.rx.c1.antenna", Scalar::from("RX2")),
        ("radio.tx.c0.stream", Scalar::Int(0)),
        ("radio.tx.s0.sample_rate_hz", num(2.0e6)),
        ("radio.tx.c0.frequency_hz", num(1.0005e9)),
        ("radio.tx.c0.gain_db", num(5.0)),
    ];
    let run = |layout: (Json, Json)| {
        let (device, run) = session_with_layout(&requests, envelope.clone(), 5, Some(layout), Declared::default());
        assert!(matches!(run.state(), ezsdr_kernel::run::RunState::Running {}), "{:?}", run.state());
        let manifest = run.finish();
        // `rx_start`'s argument is a device time read from the wall clock; the call itself is compared.
        let calls: Vec<String> = device.calls().into_iter().map(|call| if call.starts_with("rx_start") { "rx_start".to_owned() } else { call }).collect();
        // The clocks' origins are wall-clock device times; their streams and rates are the Session's.
        let clocks: Vec<(String, u64)> = manifest.clocks.sample_clocks.iter().filter_map(|c| Some((c.stream()?.path().to_owned(), c.nominal_rate.num()))).collect();
        (calls, clocks)
    };
    let plain = run((json!(["0:B:ubx:0", "0:A:ubx:0"]), json!(["0:A:ubx:0", "0:B:ubx:0"])));
    let named = run((json!(["0:B:ubx:0#side-rx", "0:A:ubx:0#main-rx"]), json!(["0:A:ubx:0#main-tx", "0:B:ubx:0"])));
    assert_eq!(plain.0, named.0, "the same device calls");
    assert_eq!(plain.1, named.1, "the same clocks");
    assert!(first(&named.0, "apply rx 1") < first(&named.0, "rx_open"), "{:?}", named.0);
    assert!(!named.0.iter().any(|call| call.contains('#')), "a name reached the device: {:?}", named.0);
}

#[test]
fn uhd_59_membership_alone_sends_nothing() {
    // A transmit channel in a stream is configured and its streamer opened, and no waveform sample
    // is sent while nothing is repeated or transmitted (RM-30).
    let (device, run) = session_on(&[("radio.tx.c0.stream", Scalar::Int(0))], envelope(), 50, Declared::default());
    let calls = device.calls();
    assert!(first(&calls, "apply tx 0") < first(&calls, "tx_open"), "{calls:?}");
    // The only send is the four-zero burst a streamer's opening makes to clear stale header state (UR-22).
    let sends: Vec<_> = calls.iter().filter(|call| call.starts_with("tx_send")).collect();
    assert_eq!(sends, ["tx_send 0 n=4 at=- sob=true eob=true"], "no waveform sample went out: {calls:?}");
    let manifest = run.finish();
    assert!(!manifest.events.delivered.iter().any(|event| event.kind.as_str() == ezsdr_radio::kinds::TX_UNDERFLOW), "no underflow: nothing was due");
}

#[test]
fn uhd_59_a_refused_initial_request_configures_nothing() {
    // RM-31 judged at Validate: a transmit channel in a stream with its board's receive antenna on
    // TX/RX; no device call follows, as on the Mock (`v58_connect_refuses_what_the_layout_cannot_carry_at_validate`).
    let (device, run) = session_on(&[("radio.tx.c0.stream", Scalar::Int(0)), ("radio.rx.c0.stream", Scalar::Int(0)), ("radio.rx.c0.antenna", Scalar::from("TX/RX"))], envelope(), 5, refused());
    assert!(matches!(run.state(), ezsdr_kernel::run::RunState::CleanedUp { .. }), "{:?}", run.state());
    let manifest = run.finish();
    assert!(matches!(manifest.termination.reason, ezsdr_kernel::run::Termination::Failed { stage: ezsdr_kernel::run::Stage::Validate, .. }), "{:?}", manifest.termination.reason);
    assert!(manifest.admission.rejected.iter().any(|item| item.reason.starts_with("RM-31") && item.reason.contains("transmit channel c0")), "{:?}", manifest.admission.rejected);
    let calls = device.calls();
    for prefix in ["apply rx", "apply tx", "rx_open", "tx_open", "rx_start"] {
        assert!(!calls.iter().any(|call| call.starts_with(prefix)), "{prefix}: {calls:?}");
    }
}

#[test]
fn uhd_59_the_rf_envelope_judges_an_assigned_transmit_channel_at_validate() {
    // RM-33: a transmit channel asked for at connect is judged on its band and its enable like any
    // other. The check does not look at receive bands, so the case is a transmit channel.
    let refused = |requests: &[(&str, Scalar)], envelope: Json, what: &str| {
        let (device, run) = session_on(requests, envelope, 5, refused());
        let manifest = run.finish();
        assert!(matches!(manifest.termination.reason, ezsdr_kernel::run::Termination::Failed { stage: ezsdr_kernel::run::Stage::Validate, .. }), "{what}: {:?}", manifest.termination.reason);
        assert!(manifest.admission.violations.iter().any(|v| v.check.as_str() == "radio.rf_envelope"), "{what}: {:?}", manifest.admission.violations);
        let calls = device.calls();
        for prefix in ["apply tx", "tx_open", "tx_send"] {
            assert!(!calls.iter().any(|call| call.starts_with(prefix)), "{what}: {prefix}: {calls:?}");
        }
    };
    let band = json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 999_000_000.0, "hi_hz": 1_001_000_000.0 }], "max_gain_db": 0.0, "tx_enabled": [true] } });
    refused(&[("radio.tx.c0.stream", Scalar::Int(0)), ("radio.tx.c0.frequency_hz", num(2.0e9))], band.clone(), "outside the band");
    let disabled = json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 999_000_000.0, "hi_hz": 1_001_000_000.0 }], "max_gain_db": 0.0, "tx_enabled": [false] } });
    refused(&[("radio.tx.c0.stream", Scalar::Int(0))], disabled, "transmit not enabled");
    // The same request inside the band and enabled connects.
    let (_, run) = session_on(&[("radio.tx.c0.stream", Scalar::Int(0))], band, 5, Declared::default());
    assert!(matches!(run.state(), ezsdr_kernel::run::RunState::Running {}), "{:?}", run.state());
    let _ = run.finish();
}

#[test]
fn uhd_61_01_repeat_is_continuous_across_the_wrap() {
    let wave = pn(1_000);
    let (bytes, waveform) = experiments::waveform_of(&wave);
    let spec = experiments::with_timed_capture(experiments::transmit(1.0e6, &waveform, true, "send_asap_and_flag", 10_000, None), 5_000, 10_500);
    let temp = rig::TempDir::new("uhd-61-01");
    let manifest = finish_after(uhd_spec_run(&temp, &spec, BTreeMap::from([(waveform.hash, bytes)])), 100);
    // Five wraps of the waveform, sample for sample: the repeat starts at 10 000, the
    // capture at 10 500 (v3 behaviour 1).
    let captured = samples(capture_artifact(&manifest));
    assert_eq!(captured.len(), 5_000);
    for (index, sample) in captured.iter().enumerate() {
        assert_eq!(*sample, wave[(500 + index) % 1_000], "captured sample {index}");
    }
}

#[test]
fn uhd_61_02_capture_starts_at_the_requested_sample_index() {
    let temp = rig::TempDir::new("uhd-61-02");
    let mut run = uhd_session(&temp);
    // The receive SampleClock is registered at its first block (RM-25, UR-17).
    let first_block = TimePoint::new(run.now().domain(), run.now().ticks_in(run.now().domain()).unwrap() + 10 * MS);
    run.advance_to(first_block).unwrap();
    let rx = run.sample_clocks().into_iter().find(|r| r.stream() == Some(&ResourceId::parse("usrp/rx/s0").unwrap())).expect("the receive SampleClock");
    let n = rx.root_ticks_per_tick.num() as i64;
    // A sample index 100 ms ahead of the Run's time (v3's capture at a sample index).
    let index = (run.now().ticks_in(run.now().domain()).unwrap() - rx.origin.ticks_in(rx.origin.domain()).unwrap()) / n + 100_000;
    let from = run.events(0).len();
    admitted(&mut run, capture(100, Some(TimePoint::new(rx.domain, index))), None);
    wait_capture(&mut run, from);
    let manifest = run.finish();
    let map = &capture_artifact(&manifest).continuity[0];
    let (first, end) = (map.first.ticks_in(map.first.domain()).unwrap(), map.end.ticks_in(map.end.domain()).unwrap());
    // A test thread delayed between the index and the request makes the capture start
    // later; what holds either way is that it starts no earlier than asked and holds its
    // 100 samples. The exact start is pinned on a Spec by
    // `uhd_59_receive_capture_starts_at_the_requested_index`.
    assert!(first >= index, "the first sample at {first}, asked {index}");
    assert_eq!(end - first, 100, "the map names the samples it holds");
}

#[test]
fn uhd_61_03_timed_start_of_tx_and_capture() {
    let wave = pn(1_000);
    let (bytes, waveform) = experiments::waveform_of(&wave);
    let spec = experiments::with_timed_capture(experiments::transmit(1.0e6, &waveform, false, "drop_and_flag", 5_000, None), 1_000, 5_000);
    let temp = rig::TempDir::new("uhd-61-03");
    let manifest = finish_after(uhd_spec_run(&temp, &spec, BTreeMap::from([(waveform.hash, bytes)])), 50);
    // The burst and the capture both start at sample 5 000 after T0: the capture is the burst.
    let capture = capture_artifact(&manifest);
    assert_eq!(capture.continuity[0].valid[0][0].start.ticks_in(capture.continuity[0].valid[0][0].start.domain()).unwrap(), 5_000);
    assert_eq!(samples(capture), wave);
}

/// RM-14, KC-28 (stage 4a): a Session admits an untimed burst at its Provider's declared command lead, 5 ms after the Action's instant on the
/// UHD Module, as on MockRadio (`v58.rs`).
#[test]
fn s4a_an_untimed_session_burst_is_admitted_at_now_plus_the_declared_lead_on_the_uhd_module() {
    let temp = rig::TempDir::new("s4a-declared-lead-uhd");
    let mut run = uhd_loopback_session(&temp);
    // `uhd_loopback_session` has advanced 1 ms past T0; the transmit clock's origin is before that.
    let (bytes, _) = experiments::waveform_of(&pn(1_000));
    let repeat = SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_repeat").unwrap(), target: resource("radio/tx/s0"), at: None, params: BTreeMap::new() };
    let entry = run.submit(repeat, Some(&bytes)).unwrap();
    let Outcome::Admitted { coercions, warnings, at, .. } = &entry.outcome else { panic!("{:?}", entry.outcome) };
    assert!(coercions.is_empty() && warnings.is_empty(), "{:?}", entry.outcome);
    let at = at.expect("the untimed burst is given an instant");
    // The instant is on the transmit clock: the first of its samples at or after the wanted root instant (SC-23a).
    let tx = run.sample_clocks().into_iter().find(|record| record.domain == at.domain()).expect("on the transmit clock");
    let step = tx.root_ticks_per_tick.num() as i64;
    assert_eq!(tx.root_ticks_per_tick.den(), 1);
    let root_at = tx.origin.ticks_in(tx.root).unwrap() + at.ticks_in(tx.domain).unwrap() * step;
    let want = entry.time.ticks_in(entry.time.domain()).unwrap() + 5 * MS;
    assert!(root_at >= want && root_at - step < want, "{root_at} for {want}");
}

#[test]
fn ea_16_untimed_repeat_after_stop_starts_at_the_stop_region_end() {
    // RM-15, RM-16 (sequence 1) on UHD: an untimed repeat submitted right after a transmit stream's Stop is placed past the Stop region, with
    // no TIME_ERROR and no refusal (the same test as the Mock's, in repeat_switch.rs).
    let temp = rig::TempDir::new("ea-16-untimed-after-stop-uhd");
    let mut run = uhd_loopback_session(&temp);
    let wave = pn(1_000);
    let (bytes, _) = experiments::waveform_of(&wave);
    let repeat = SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_repeat").unwrap(), target: resource("radio/tx/s0"), at: None, params: BTreeMap::new() };
    admitted(&mut run, repeat.clone(), Some(&bytes));
    let now = run.now();
    run.advance_to(TimePoint::new(now.domain(), now.ticks_in(now.domain()).unwrap() + 20 * MS)).unwrap();
    // The Stop's own log stamp, taken before the Provider's receipt, not a time read after `submit` returned: a delayed thread reads a later time (note 51 §3).
    let stopped = run.submit(SessionAction::Stop { target: Some(resource("radio/tx/s0")) }, None).unwrap();
    assert!(matches!(stopped.outcome, Outcome::Admitted { .. }), "{:?}", stopped.outcome);
    let now = stopped.time;
    let stop_root = now.ticks_in(now.domain()).unwrap();
    let record = run.sample_clocks().into_iter().find(|r| r.stream().is_some_and(|s| s.path().ends_with("tx/s0"))).expect("the transmit SampleClock");
    let origin = record.origin.ticks_in(record.origin.domain()).unwrap();
    let stop = (stop_root - origin) / record.root_ticks_per_tick.num() as i64;
    admitted(&mut run, repeat, Some(&bytes));
    let _ = run.run_until_end(TimePoint::new(now.domain(), stop_root + 50 * MS));
    let manifest = run.finish();
    let rows = section(&manifest, "usrp", "ezsdr.radio.uhd.bursts").as_array().unwrap();
    assert_eq!(rows.len(), 2, "the repeat and the one after the Stop: {rows:?}");
    let gap = rows[1]["target"]["ticks"].as_i64().unwrap() - stop;
    // The window is 10 ms to within its rounding onto the sample grid (KL-13, KL-15): 9 988 samples here, 10 003 on the Mock.
    assert!(gap >= 9_900, "the repeat starts past the Stop region, {gap} samples after the Stop: {rows:?}");
    assert!(rows[1]["late_by"].is_null(), "an untimed repeat reports no lateness: {rows:?}");
    assert!(manifest.events.delivered.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR && event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED));
}

// ---------------------------------------------------------------- 4b-2b: the tail reaches the Manifest (S2c, S7)

/// The x3xx profile's receive restart gap in nanoseconds (MR-17).
fn gap_ns() -> i64 {
    ezsdr_radio::x3xx::timing().overflow_restart_gap_ns
}

/// One Provider's Manifest as S2c reads it: the capture holds exactly the delivered prefix
/// `[0, kf)` and is partial, one `RX_OVERFLOW` sits at sample `kf` of the segment's
/// SampleClock with `lost` the distance to the clock's end, the cut capture carries its mark, and the
/// counter row for the stream's node counts one. `horizon` is the sample the Run's end cuts at;
/// `exact` pins it where the Provider's own clock is stepped (the Mock), while a device-paced
/// Provider's end follows the horizon by the coordinator's own work in real time, which the
/// manual clock counts (host.rs M5), so it is read from the record with only its lower bound
/// asserted. That the cut is inside the gap and not at the restart is pinned without wall time:
/// the capture holds exactly `[0, kf)`, and the one tail's `lost` is the positive
/// distance from `kf` to the recorded end.
fn assert_cut_overflow(manifest: &Manifest, node: &str, kf: i64, horizon: i64, exact: bool, what: &str) {
    let capture = artifact(manifest, "rec", 0);
    assert!(capture.partial, "{what}: the Run ended while the capture was open");
    // The capture holds the delivered prefix and nothing after it: `kf * 8` bytes of cf32.
    assert_eq!(capture.size_bytes, kf as u64 * 8, "{what}: the capture holds [0, {kf})");
    let map = &capture.continuity[0];
    assert_eq!((map.first.ticks_in(map.first.domain()).unwrap(), map.end.ticks_in(map.end.domain()).unwrap()), (0, kf), "{what}: one run, [0, {kf})");
    assert_eq!(capture.continuity.len(), 1, "{what}: the prefix is contiguous");
    let overflows = support::delivered_of(manifest, ezsdr_radio::kinds::RX_OVERFLOW);
    assert_eq!(overflows.len(), 1, "{what}: one tail: {:?}", manifest.events.delivered);
    let event = overflows[0];
    assert_eq!(event.source, source(node), "{what}: the stream's own node");
    assert_eq!(event.payload.as_object().map(|members| members.keys().map(String::as_str).collect::<Vec<_>>()), Some(vec!["cause", "lost"]), "{what}: RM-11's object: {}", event.payload);
    let payload = RxOverflowPayload::from_payload(&event.payload).unwrap();
    assert_eq!(payload.cause, RxOverflowCause::Overrun, "{what}");
    let clock = manifest.clocks.sample_clocks.iter().find(|record| record.stream().is_some_and(|s| s.path() == node)).unwrap_or_else(|| panic!("{what}: no receive clock"));
    assert_eq!(event.time.domain(), clock.domain, "{what}: the tail is stamped in the segment's SampleClock");
    assert_eq!(event.time.ticks_in(clock.domain).unwrap(), kf, "{what}: at the first sample not delivered");
    assert_eq!(
        capture.marks.iter().map(|mark| (mark.kind.as_str(), mark.time)).collect::<Vec<_>>(),
        [(ezsdr_radio::kinds::RX_OVERFLOW, event.time)],
        "{what}: the tail at the cut capture's end marks it (KC-42)"
    );
    let origin = clock.origin.ticks_in(clock.origin.domain()).unwrap();
    let at = clock.ended_at.unwrap_or_else(|| panic!("{what}: the Run's end ends the clock")).ticks_in(clock.root).unwrap();
    let sample = (at - origin) / clock.root_ticks_per_tick.num() as i64;
    if exact {
        assert_eq!(sample, horizon, "{what}: the Run's end at the horizon");
    } else {
        assert!(sample >= horizon, "{what}: the Run's end is at the {horizon}-sample horizon, not before it: {sample}");
    }
    assert!(payload.lost > 0, "{what}: the report was spent by the cut, not carried by a block");
    assert_eq!(payload.lost as i64, sample - kf, "{what}: `lost` is the cut's distance from the first sample not delivered");
    let counter = manifest.events.counters.iter().find(|row| row.source == source(node) && row.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).unwrap_or_else(|| panic!("{what}: no counter row"));
    assert_eq!(counter.count, 1, "{what}");
}

/// The same Provider's control: the Run ran past the restart, so the block after it carried the
/// report inside the capture, and exactly one mark is recorded (RS-30).
fn assert_one_mark(manifest: &Manifest, what: &str) {
    let capture = artifact(manifest, "rec", 0);
    assert!(!capture.partial, "{what}: the 100 000-sample capture completed");
    assert_eq!(capture.size_bytes, 800_000, "{what}: 100 000 cf32 samples");
    assert_eq!(capture.marks.len(), 1, "{what}: the block-carried event is inside the capture: {:?}", capture.marks);
    assert_eq!(capture.marks[0].kind.as_str(), ezsdr_radio::kinds::RX_OVERFLOW, "{what}");
}

#[test]
fn uhd_59_a_cut_overflow_reaches_the_manifest_and_marks_the_cut_capture_alike() {
    // S2c: one Spec with a capture, an overrun early in the first segment, and the Run ended
    // inside the 140 ms gap, so the segment is cut with the report unspent. On both Providers the
    // report reaches the Manifest as one `RX_OVERFLOW` at the first sample not
    // delivered (`kf`), the capture holds the prefix `[0, kf)`, and the tail's stamp is the
    // cut capture's exclusive end: one mark (KC-42). A fault is the fake's device time since its
    // zero, so its placement comes from a throwaway Run's T0 — and the fake reports it only at a
    // receive call's start, so that call's size is the window the placement may drift in:
    // 20 000 samples = 20 ms at 1 MS/s, with the fault at its middle, survives 10 ms of the
    // manual clock's real-time construction difference (host.rs M5; `started_within` asserts the
    // margin). The Mock's own clock is stepped, so its fault at exactly 1 ms needs no margin.
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(100_000));
    let faults = json!({ "sim.faults": [{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }] });
    // The Mock's block at 2 000 samples is cut at the fault's instant (MR-20), so its prefix is
    // [0, 1 000) and kf = 1 000 = 1 ms at 1 MS/s; its end at 20 ms makes `lost` 19 000.
    let temp = rig::TempDir::new("uhd-59-cut-mock");
    let mock = mock_spec_manifest(&temp, &spec, faults.clone(), 20);
    let mock_control = mock_spec_manifest(&temp, &spec, faults, (gap_ns() + 1_000_000 + 100_000_000 + 60_000_000) / 1_000_000);
    // The UHD: the first call delivers [0, 20 000) — 20 ms — and the second, whose next sample
    // is at 20 ms, reports the overrun, so kf = 20 000. The Run ends 40 ms after T0, inside the
    // gap: `lost` is the distance from kf to the end the Manifest records.
    let t0 = spec_t0(&spec);
    let uhd_temp = rig::TempDir::new("uhd-59-cut-uhd");
    let run = uhd_spec_run_on(&uhd_temp, &spec, 20_000, fake_with_faults(vec![FakeFault::Overflow(device_ns(t0 + 10 * MS))]), Declared::default());
    started_within(&run, t0, 10 * MS);
    let uhd = finish_after(run, 40);
    let run = uhd_spec_run_on(&uhd_temp, &spec, 20_000, fake_with_faults(vec![FakeFault::Overflow(device_ns(t0 + 10 * MS))]), Declared::default());
    started_within(&run, t0, 10 * MS);
    let uhd_control = finish_after(run, (gap_ns() + 1_000_000 + 100_000_000 + 60_000_000) / 1_000_000);
    // The shape first: the overrun reached each Provider, the Mock's row with the profile's
    // restart gap, and the UHD's counter once.
    let rows = section(&mock, "mock", "ezsdr.radio.mock.faults").as_array().expect("the Mock's fault rows");
    assert_eq!((rows.len(), rows[0]["applied"].as_bool(), rows[0]["lost"].as_u64()), (1, Some(true), Some(144_996)), "the Mock's overrun applied with the bound G + w (RM-17)");
    assert_eq!(section(&uhd, "usrp", "ezsdr.radio.uhd.stats")["rx_overflows"], 1, "the UHD received the report");
    assert_cut_overflow(&mock, "mock/rx/s0", 1_000, 20_000, true, "the Mock");
    assert_cut_overflow(&uhd, "usrp/rx/s0", 20_000, 40_000, false, "the UHD");
    assert_one_mark(&mock_control, "the Mock's control");
    assert_one_mark(&uhd_control, "the UHD's control");
}

#[test]
fn uhd_59_a_loss_after_an_overrun_stops_the_run_and_keeps_the_tail() {
    // S7 on the UHD: an overrun at 10 ms after T0 leaves the second call's report pending (the
    // first call delivered [0, 20 000), 20 ms), and the device is lost at 30 ms, found by the
    // next receive call (the 23 ms wait for the restart, 20 000 samples and the 3 ms allowance).
    // The default Policy aborts the Run with `DEVICE_LOST`; the tail survives it: one
    // `RX_OVERFLOW` at kf = 20 000 with `lost` the distance to the cut the loss booked — the
    // clock's recorded end, which is not 30 000 itself.
    let spec = experiments::receive(1, 1.0e6, 1.0e9, Some(100_000));
    let t0 = spec_t0(&spec);
    let temp = rig::TempDir::new("uhd-59-tail-loss");
    let faults = vec![FakeFault::Overflow(device_ns(t0 + 10 * MS)), FakeFault::Lost(device_ns(t0 + 30 * MS))];
    let run = uhd_spec_run_on(&temp, &spec, 20_000, fake_with_faults(faults), Declared::default()).expecting(Expect::Policy("ezsdr.DEVICE_LOST"));
    started_within(&run, t0, 10 * MS);
    let manifest = finish_after(run, 60);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: EventKind::parse(EventKind::DEVICE_LOST).unwrap() } });
    let overflows: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW).collect();
    assert_eq!(overflows.len(), 1, "one tail: {:?}", manifest.events.delivered);
    let event = overflows[0];
    assert_eq!(event.source, source("usrp/rx/s0"));
    assert_eq!(event.payload.as_object().map(serde_json::Map::len), Some(2), "RM-11's object: {}", event.payload);
    let payload = RxOverflowPayload::from_payload(&event.payload).unwrap();
    assert_eq!(payload.cause, RxOverflowCause::Overrun);
    let kf = 20_000;
    let clock = manifest.clocks.sample_clocks.iter().find(|record| record.stream().is_some_and(|s| s.path() == "usrp/rx/s0")).expect("the receive clock");
    assert_eq!(event.time.domain(), clock.domain);
    assert_eq!(event.time.ticks_in(clock.domain).unwrap(), kf, "the first sample not delivered");
    // The shape: the capture is partial and holds exactly that prefix, and the tail's stamp is
    // its exclusive end, so it marks it (KC-42).
    let capture = artifact(&manifest, "rec", 0);
    assert!(capture.partial, "the loss ends the Run while the capture is open");
    assert_eq!(capture.size_bytes, 160_000, "the capture holds the delivered prefix [0, 20 000)");
    assert_eq!(
        capture.marks.iter().map(|mark| (mark.kind.as_str(), mark.time)).collect::<Vec<_>>(),
        [(ezsdr_radio::kinds::RX_OVERFLOW, event.time)],
        "the tail at the cut capture's end marks it (KC-42)"
    );
    let origin = clock.origin.ticks_in(clock.origin.domain()).unwrap();
    let end = clock.ended_at.expect("the loss ends the stream").ticks_in(clock.root).unwrap();
    let sample = (end - origin) / clock.root_ticks_per_tick.num() as i64;
    assert!(sample >= 30_000, "the loss's cut is at or after its instant 30 000, not before it: {sample}");
    assert_eq!(payload.lost, (sample - kf) as u64, "the tail reaches the cut the loss booked");
    assert!(payload.lost > 0);
    assert_eq!(manifest.events.delivered.iter().filter(|event| event.kind.as_str() == EventKind::DEVICE_LOST).count(), 1, "one DEVICE_LOST");
}

fn cancel(request: u64) -> SessionAction {
    SessionAction::Vocabulary {
        ns: Namespace::parse("sink").unwrap(),
        verb: Ident::parse("cancel").unwrap(),
        target: output("rec"),
        at: None,
        params: BTreeMap::from([(Key::parse("sink.request").unwrap(), Value::from(request as i64))]),
    }
}

/// Submits `action` and returns the id its first Kernel Action got and the events that were in the Run's list when `submit` returned (HD-11, F1-21).
fn submit_and_read(run: &mut Run, action: SessionAction, from: usize) -> (u64, Vec<ezsdr_kernel::event::Event>) {
    let entry = run.submit(action, None).unwrap();
    let Outcome::Admitted { dispatched, .. } = entry.outcome else { panic!("{:?}", entry.outcome) };
    (dispatched[0].0, run.events(from))
}

fn answers_of(events: &[ezsdr_kernel::event::Event]) -> Vec<(String, u64, Option<bool>)> {
    events
        .iter()
        .filter(|e| e.kind.as_str() == ezsdr_sink::CAPTURE_WRITTEN || e.kind.as_str() == ezsdr_sink::REQUEST_REJECTED)
        .map(|e| (e.kind.as_str().to_owned(), e.payload["action"].as_u64().unwrap_or(0), e.payload["artifact"]["partial"].as_bool()))
        .collect()
}

#[test]
fn f1_21_a_cancel_on_the_fake_device_has_its_answer_in_the_event_list_when_submit_returns() {
    // Device-paced, so the Sink steps on the data thread: the answer to a cancel is in `events` the moment `submit` returns, with no further advance or wait (HD-11, KC-21a's drain).
    let temp = rig::TempDir::new("f1-21");
    let mut run = uhd_session(&temp);
    let now = run.now();
    let (domain, tick) = (now.domain(), now.ticks_in(now.domain()).unwrap());

    // (a) a capture that has filled; the cancel finds nothing queued and is answered on its own id
    let from = run.events(0).len();
    let (filled, _) = submit_and_read(&mut run, capture(100, None), from);
    wait_capture(&mut run, from);
    let from = run.events(0).len();
    let (cancel_id, events) = submit_and_read(&mut run, cancel(filled), from);
    assert_eq!(answers_of(&events), [(ezsdr_sink::REQUEST_REJECTED.to_owned(), cancel_id, None)], "{events:?}");

    // (b) a capture that has started and is cancelled: partial, in the list at once
    let from = run.events(0).len();
    let (partial, _) = submit_and_read(&mut run, capture(1_000_000_000, None), from);
    let now = run.now();
    run.advance_to(TimePoint::new(domain, now.ticks_in(domain).unwrap() + 20 * MS)).unwrap();
    let from = run.events(0).len();
    let (_, events) = submit_and_read(&mut run, cancel(partial), from);
    assert_eq!(answers_of(&events), [(ezsdr_sink::CAPTURE_WRITTEN.to_owned(), partial, Some(true))], "the answer is the request's own, partial: {events:?}");

    // (c) a request that has not started (its instant is far ahead) is answered on its own id
    let from = run.events(0).len();
    let (unstarted, _) = submit_and_read(&mut run, capture(100, Some(TimePoint::new(domain, tick + 100_000 * MS))), from);
    let from = run.events(0).len();
    let (_, events) = submit_and_read(&mut run, cancel(unstarted), from);
    assert_eq!(answers_of(&events), [(ezsdr_sink::REQUEST_REJECTED.to_owned(), unstarted, None)], "{events:?}");
    run.finish();
}

#[test]
fn kc_27_both_radios_keep_the_value_the_next_start_uses() {
    // One table on the Mock and on UHD over the FakeDevice: after each step the configuration shows the value the next start or burst uses.
    const MHZ: f64 = 1.0e6;
    let envelope = json!({ "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 999_000_000.0, "hi_hz": 1_001_000_000.0 }], "max_gain_db": 20.0, "tx_enabled": [true] } });
    let requests = [
        ("radio.rx.c0.stream", Scalar::Int(0)),
        ("radio.tx.c0.stream", Scalar::Int(0)),
        ("radio.rx.s0.sample_rate_hz", num(2.0 * MHZ)),
        ("radio.tx.s0.sample_rate_hz", num(2.0 * MHZ)),
        ("radio.rx.c0.gain_db", num(10.0)),
        ("radio.tx.c0.gain_db", num(5.0)),
    ];
    let burst = vec![0u8; 200_000 * 8];
    macro_rules! table {
        ($run:ident, $ms:expr, $radio:literal) => {{
            let t0 = $run.now();
            let mut now = t0.ticks_in(t0.domain()).unwrap();
            macro_rules! pass {
                ($n:expr) => {{
                    now += $n * $ms;
                    $run.advance_to(TimePoint::new(t0.domain(), now)).unwrap();
                }};
            }
            macro_rules! gains {
                ($rx:expr, $tx:expr, $step:expr) => {{
                    let effective = $run.effective();
                    let gain = |key: &str| effective[&Ident::parse("radio").unwrap()][&Key::parse(key).unwrap()].clone();
                    assert_eq!((gain("radio.rx.c0.gain_db"), gain("radio.tx.c0.gain_db")), (Value::num($rx).unwrap(), Value::num($tx).unwrap()), "{} {}", $radio, $step);
                }};
            }
            macro_rules! send {
                ($action:expr, $bytes:expr) => {{
                    let entry = $run.submit($action, $bytes).unwrap();
                    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
                }};
            }
            let verb = |verb: &str, path: &str, params: BTreeMap<Key, Value>| SessionAction::Vocabulary {
                ns: Namespace::parse("radio").unwrap(),
                verb: Ident::parse(verb).unwrap(),
                target: resource(path),
                at: None,
                params,
            };
            // Past T0, which the Mock Session's start lead puts 2 s ahead.
            pass!(2_500);
            send!(set("radio.rx.c0.gain_db", Value::num(1.0).unwrap()), None);
            pass!(5);
            gains!(10.0, 5.0, "a receive set while streaming");
            send!(SessionAction::Stop { target: Some(resource("radio/rx/s0")) }, None);
            pass!(5);
            send!(set("radio.rx.c0.gain_db", Value::num(2.0).unwrap()), None);
            pass!(5);
            gains!(2.0, 5.0, "while stopped");
            send!(verb("start_rx", "radio/rx/s0", BTreeMap::from([(Key::parse("radio.rx.samples").unwrap(), Value::from(1_000_000))])), None);
            pass!(5);
            send!(set("radio.rx.c0.gain_db", Value::num(3.0).unwrap()), None);
            pass!(5);
            gains!(3.0, 5.0, "while a finite segment runs");
            pass!(1_000);
            send!(verb("send", "radio/tx/s0", BTreeMap::new()), Some(&burst));
            pass!(5);
            send!(set("radio.tx.c0.gain_db", Value::num(4.0).unwrap()), None);
            pass!(5);
            gains!(3.0, 5.0, "a transmit set while a burst is ahead");
            pass!(500);
            send!(set("radio.tx.c0.gain_db", Value::num(6.0).unwrap()), None);
            pass!(5);
            gains!(3.0, 6.0, "when idle");
            let at = Some(TimePoint::new(t0.domain(), now + 50 * $ms));
            send!(SessionAction::SetParameter { target: resource("radio"), key: Key::parse("radio.rx.c0.gain_db").unwrap(), value: Value::num(7.0).unwrap(), at }, None);
            pass!(100);
            gains!(3.0, 6.0, "a value with an instant");
            send!(set("radio.rx.c0.gain_db", Value::num(10.3).unwrap()), None);
            pass!(5);
            gains!(10.5, 6.0, "a gain off the grid: taken on the grid (Warn)");
            send!(verb("start_rx", "radio/rx/s0", BTreeMap::new()), None);
            send!(verb("send", "radio/tx/s0", BTreeMap::new()), Some(&burst));
            pass!(100);
        }};
    }

    let temp = rig::TempDir::new("kc-27-x1-mock");
    let profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, envelope.clone());
    let assembly = rig::assemble(&profile, BTreeMap::new());
    let mut run = support::session_run_with(&temp, &profile, assembly, &support::asking("radio", &requests));
    table!(run, 1_000_000, "mock");
    let _ = support::finish_checked(run);

    let (device, mut run) = session_on(&requests, envelope, 5, Declared::default());
    table!(run, MS, "uhd");
    let calls = device.calls();
    for (prefix, gain) in [("apply rx 0", "gain=10.5 "), ("apply tx 0", "gain=6 ")] {
        let last = calls.iter().rev().find(|call| call.starts_with(prefix)).unwrap_or_else(|| panic!("{prefix}: {calls:?}"));
        assert!(format!("{last} ").contains(gain), "{prefix} applied what the configuration shows: {last}");
    }
    let _ = run.finish();
}

/// RM-46, KC-21a: the answer to a `stop_rx` that asks is among the delivered events when its `submit` returns, from a Provider with threads of its own too: a client reads it and waits for none (EA-16).
#[test]
fn rm_46_the_answer_to_a_stop_rx_is_there_when_its_submit_returns() {
    let temp = rig::TempDir::new("rm-46-answer");
    let mut run = uhd_session(&temp);
    let command = |verb: &str, params: Vec<(&str, Value)>| SessionAction::Vocabulary {
        ns: Namespace::parse("radio").unwrap(),
        verb: Ident::parse(verb).unwrap(),
        target: resource("radio/rx/s0"),
        at: None,
        params: params.into_iter().map(|(key, value)| (Key::parse(key).unwrap(), value)).collect(),
    };
    let dispatched = |run: &mut Run, action: SessionAction| match run.submit(action, None).unwrap().outcome {
        Outcome::Admitted { dispatched, .. } => dispatched[0],
        other => panic!("{other:?}"),
    };
    admitted(&mut run, SessionAction::Stop { target: Some(resource("radio/rx/s0")) }, None);
    for round in 0..50 {
        let start = dispatched(&mut run, command("start_rx", vec![("radio.rx.samples", Value::from(2_000i64))]));
        let from = run.events(0).len();
        let stop = dispatched(&mut run, command("stop_rx", vec![("radio.rx.start_action", Value::from(start.0 as i64)), ("radio.report_start", Value::from(true))]));
        let answers: Vec<Json> =
            run.events(from).into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::START_RESULT && event.payload["action"] == stop.0).map(|event| event.payload).collect();
        assert!(answers.len() == 1 && answers[0]["outcome"] == "planned" && answers[0]["at"].is_object(), "round {round}: {answers:?}");
    }
    let _ = run.finish();
}
