//! Phase 5's carriers (plan/phase5/00-overview.md §8): the Mini Reactive Radio, a PING
//! answered by a component with a timed PONG, run through the coordinator with the real
//! Modules — two MockRadios on a SimulationChannel with a coupling each way, the responder
//! on an Island of the native Executor, and the recorder on the pinging radio.
//!
//! The timing every test relies on (00-overview.md §7): at 1 Msps on `x3xx` a PING at
//! transmit sample 10 000 is radiated 45 samples late (MR-3) and crosses a 1 µs path, so its
//! first sample reaches the responder at receive sample 10 046; a 5 ms turnaround targets
//! 15 046, which reaches the pinger at 15 092. The block holding 10 046 is published at
//! 12 000 µs (MR-14), and with MR-3's 2 ms device lead a target before 14 000 is late.

mod support;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use ezsdr_acceptance::{experiments, responder, rig};
use ezsdr_exec_native::{Component, ComponentContext, Implementation, NativeExecutor, Out, Params};
use ezsdr_kernel::manifest::{InputRef, Manifest};
use ezsdr_kernel::module_api::{ModuleError, StepOutcome, StopMode, StopOutcome};
use ezsdr_kernel::run::{StopCause, Termination};
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::stream::{BurstEnd, BurstRecord};
use ezsdr_kernel::time::TimePoint;
use serde_json::json;
use support::{T0, artifact, finish_at, root, section};

/// The transmit clock starts at arm and the receive clock at T0, 2 s later (MR-9, MR-11),
/// so transmit tick `2 000 000 + k` is receive sample `k` at 1 Msps.
const TX_AT_T0: i64 = 2_000_000;
const TURNAROUND_NS: i64 = 5_000_000;
/// With block-length jitter a block holds up to 4 000 samples (MR-12), so the responder may
/// learn of a PING up to 4 ms after it began, and a 5 ms turnaround can then be late (the
/// radio's verdict, as on hardware; the decision itself does not move). The carriers that
/// jitter use 7 ms, which no block length makes late: 4 ms + MR-3's 2 ms device lead < 7 ms.
const JITTER_TURNAROUND_NS: i64 = 7_000_000;

fn constant(len: usize, value: (f32, f32)) -> Vec<(f32, f32)> {
    vec![value; len]
}

/// The PING: 1 000 samples of amplitude 0.5. The PONG: 500 samples of `0.5j`.
fn waveforms() -> ((Vec<u8>, InputRef), (Vec<u8>, InputRef)) {
    let ping = experiments::waveform_of(&constant(1_000, (0.5, 0.0)));
    let (pong_bytes, mut pong) = experiments::waveform_of(&constant(500, (0.0, 0.5)));
    pong.id = Ident::parse("pong").unwrap();
    (ping, (pong_bytes, pong))
}

/// Both couplings at −6 dB over 1 µs, with the same noise at both receivers when asked.
fn couplings(a: &str, b: &str, noise_dbfs: Option<f64>, seed: u64) -> serde_json::Value {
    let mut channel = json!({ "couplings": [
        { "tx": a, "tx_channel": 0, "rx": b, "rx_channel": 0, "gain_db": -6.0, "delay_ns": 1_000 },
        { "tx": b, "tx_channel": 0, "rx": a, "rx_channel": 0, "gain_db": -6.0, "delay_ns": 1_000 }
    ] });
    if let Some(noise) = noise_dbfs {
        channel["noise_dbfs_at_0db_gain"] = json!({ a: noise, b: noise });
    }
    json!({ "sim.seed": seed, "sim.channel": channel })
}

struct Ping<'a> {
    pinger: &'a str,
    responder: &'a str,
    pings: &'a [i64],
    turnaround_ns: i64,
    late_policy: &'a str,
    jitter: bool,
    noise_dbfs: Option<f64>,
    seed: u64,
    /// Where the Run is stopped: `None` runs to T0 + 25 ms as the other carriers do.
    stop_at: Option<i64>,
    /// The responder's implementation, when a test wraps it.
    implementation: Option<Implementation>,
    /// The Spec's `policies.failure`: the reaction table of the Run.
    failure: Option<serde_json::Value>,
    /// Wraps the recorder Sink so that the mode of every `stop` it gets is kept in `SINK_STOPS`.
    spy_sink: bool,
    /// Edits the Spec before the Run.
    spec_edit: Option<fn(&mut serde_json::Value)>,
}

impl Default for Ping<'_> {
    fn default() -> Self {
        Ping {
            pinger: "a",
            responder: "b",
            pings: &[10_000],
            turnaround_ns: TURNAROUND_NS,
            late_policy: "drop_and_flag",
            jitter: false,
            noise_dbfs: None,
            seed: 0,
            stop_at: None,
            implementation: None,
            failure: None,
            spy_sink: false,
            spec_edit: None,
        }
    }
}

/// Runs the Mini Reactive Radio. Runs compared through `determinism_projection` must
/// share `temp`, because the capture directory is in the recorded BindingProfile.
fn ping_pong(temp: &rig::TempDir, ping: Ping<'_>) -> (Manifest, Vec<(f32, f32)>) {
    let ((ping_bytes, ping_ref), (pong_bytes, pong_ref)) = waveforms();
    let hash = responder::impl_hash();
    let mut spec = experiments::ping_pong(ping.pinger, ping.responder, 1.0e6, &ping_ref, &pong_ref, ping.pings[0], ping.turnaround_ns, ping.late_policy, 20_000, (responder::IMPL_ID, &hash));
    if let Some(failure) = &ping.failure {
        spec["policies"]["failure"] = failure.clone();
    }
    for offset in &ping.pings[1..] {
        let mut entry = spec["schedule"][0].clone();
        entry["at"]["offset_ticks"] = json!(offset);
        spec["schedule"].as_array_mut().unwrap().push(entry);
    }
    if let Some(edit) = ping.spec_edit {
        edit(&mut spec);
    }
    let environment = couplings(ping.pinger, ping.responder, ping.noise_dbfs, ping.seed);
    let profile = rig::ping_pong_profile("x3xx", ping.pinger, ping.responder, ping.jitter, &temp.0, environment);
    let inputs = BTreeMap::from([(ping_ref.hash.clone(), ping_bytes), (pong_ref.hash.clone(), pong_bytes)]);
    let mut assembly = rig::assemble(&profile, inputs);
    if let Some(implementation) = ping.implementation {
        assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(NativeExecutor::new(vec![implementation]).unwrap()));
    }
    if ping.spy_sink {
        let key = Ident::parse("rec").unwrap();
        let inner = assembly.sinks.remove(&key).expect("the recorder is a Sink");
        assembly.sinks.insert(key, Box::new(StopSpy(inner)));
    }
    let mut run = ezsdr_kernel::coordinator::start_spec_run(&spec, &profile, assembly).expect("Spec Run starts");
    let clock = root(&run);
    let manifest = match ping.stop_at {
        Some(tick) => {
            run.advance_to(TimePoint::new(clock, tick)).expect("the Run is live");
            run.finish()
        }
        None => finish_at(run, clock, T0 + 25_000_000),
    };
    let capture = rig::read_capture(artifact(&manifest, "rec", 0), 1).remove(0);
    (manifest, capture)
}

fn bursts(manifest: &Manifest, device: &str) -> Vec<BurstRecord> {
    serde_json::from_value(section(manifest, device, "ezsdr.radio.mock.bursts").clone()).unwrap()
}

fn time_errors(manifest: &Manifest) -> Vec<serde_json::Value> {
    support::delivered_of(manifest, ezsdr_radio::kinds::TIME_ERROR).iter().map(|e| e.payload.clone()).collect()
}

#[test]
fn a_helper_that_counts_bodies_refuses_a_list_the_kernel_bound_cut() {
    // RS-34a: a Run these helpers read never passes N (single digits); if one does, the helper names the cut row instead of counting what survived.
    use ezsdr_kernel::event::{CounterRow, EventKind, EventSource};
    let row = |kind: &str, source: EventSource, omitted| CounterRow { source, kind: EventKind::parse(kind).unwrap(), count: 3 + omitted, dropped: 0, omitted };
    let events = |rows| ezsdr_kernel::manifest::EventsSection { counters: rows, delivered: Vec::new(), delivered_per_source_kind: Some(3) };
    let node = || support::source("radio");
    let kind = ezsdr_radio::kinds::TIME_ERROR;
    assert!(support::bodies_of(&events(vec![row(kind, node(), 0)]), kind).is_empty(), "an uncut row is read");
    for (cut, what) in [(row(kind, node(), 2), "the kind's own row"), (row("ezsdr.unforeseen", EventSource::Unforeseen {}, 2), "the fallback row")] {
        let events = events(vec![cut]);
        let text = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| support::bodies_of(&events, kind).len())).expect_err(what);
        let text = text.downcast_ref::<String>().cloned().unwrap_or_default();
        assert!(text.contains("RS-34a") && text.contains("2 of 5 omitted"), "{what}: {text}");
    }
    assert!(support::bodies_of(&events(vec![row("radio.RX_OVERFLOW", node(), 2)]), kind).is_empty(), "another kind's cut row does not refuse this kind");
}

fn heard(capture: &[(f32, f32)]) -> Option<usize> {
    capture.iter().position(|sample| *sample != (0.0, 0.0))
}

/// A burst record without its clock domains, whose local ids depend on allocation order.
fn decision(record: &BurstRecord) -> (i64, Option<i64>, Option<i64>, u64, u64) {
    (
        record.target.ticks_in(record.target.domain()).unwrap(),
        record.requested_target.map(|t| t.ticks_in(t.domain()).unwrap()),
        record.late_by.map(|d| d.ticks_in(d.domain()).unwrap()),
        record.samples,
        record.blocks,
    )
}

fn clean_stop(manifest: &Manifest) {
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert!(manifest.termination.also.is_empty(), "{:?}", manifest.termination.also);
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
}

#[test]
fn v58_09_a_responder_answers_a_ping_with_a_timed_pong() {
    let (manifest, capture) = ping_pong(&rig::TempDir::new("v58-09-pong"), Ping::default());
    clean_stop(&manifest);
    assert!(!serde_json::to_string(&manifest.spec.body).unwrap().contains("sim."), "the Spec carries no channel");

    // The decision, as the responder radio recorded it (SC-28): one burst at receive sample
    // 15 046 = 10 046 + 5 000, on time, not moved.
    let answered = bursts(&manifest, "dev_b");
    assert_eq!(answered.len(), 1, "{answered:?}");
    assert_eq!(answered[0].target.ticks_in(answered[0].target.domain()).unwrap(), TX_AT_T0 + 15_046);
    assert_eq!(answered[0].requested_target, None);
    assert_eq!(answered[0].late_by, None);
    assert_eq!(answered[0].samples, 500);
    assert!(time_errors(&manifest).is_empty());

    // The pinger hears the PONG from sample 15 092 for 500 samples, at −6 dB; x3xx
    // rotates it by the two radios' LO phases (MR-34), so its magnitude is what is checked. The sent 0.5 is code 16384 (D(16384) = 16384 * fl32(1/32767), written out here);
    // the receive quantization moves each component by at most half a step, h = 0.5 / 32767, so the magnitude by at most sqrt(2) h = 2.16e-5 (2.2e-5 with float slack).
    assert_eq!(heard(&capture), Some(15_092));
    let expected = f64::from(16_384.0f32 * f32::from_bits(0x3800_0100)) * 10f64.powf(-6.0 / 20.0);
    for (k, (re, im)) in capture.iter().enumerate() {
        let magnitude = (f64::from(*re).powi(2) + f64::from(*im).powi(2)).sqrt();
        if (15_092..15_592).contains(&k) {
            assert!((magnitude - expected).abs() < 2.2e-5, "sample {k}: {magnitude}");
            // RX quantizes after the rotation (RM-2): each component is on the grid, the bits of D(code) (an unquantized rotation has the same magnitude but is off it).
            let scale = f32::from_bits(0x3800_0100);
            for component in [*re, *im] {
                assert_eq!(component.to_bits(), ((component / scale).round() * scale).to_bits(), "sample {k}: {component} is off the grid");
            }
        } else {
            assert_eq!((*re, *im), (0.0, 0.0), "sample {k}");
        }
    }

    // Provenance: the listed input first, then the scheduled one (KC-9), and the
    // component's implementation hash (KC-45).
    let ((_, ping), (_, pong)) = waveforms();
    assert_eq!(manifest.inputs, vec![pong, ping]);
    assert_eq!(manifest.components.get(&Ident::parse("responder").unwrap()), Some(&responder::impl_hash()));
}

#[test]
fn v58_09_every_ping_gets_one_pong() {
    // Two PINGs 2.5 ms apart: two decisions, two closed bursts (SC-24), heard in turn.
    let (manifest, capture) = ping_pong(&rig::TempDir::new("v58-09-two"), Ping { pings: &[10_000, 12_500], ..Ping::default() });
    clean_stop(&manifest);
    let answered = bursts(&manifest, "dev_b");
    assert_eq!(answered.iter().map(|b| b.target.ticks_in(b.target.domain()).unwrap() - TX_AT_T0).collect::<Vec<_>>(), vec![15_046, 17_546]);
    assert!(answered.iter().all(|b| b.end == ezsdr_kernel::stream::BurstEnd::Eob && b.samples == 500), "{answered:?}");
    let loud: Vec<usize> = capture.iter().enumerate().filter(|(_, s)| **s != (0.0, 0.0)).map(|(k, _)| k).collect();
    assert_eq!(loud.len(), 1_000);
    assert_eq!((loud[0], loud[499], loud[500], loud[999]), (15_092, 15_591, 17_592, 18_091));
}

#[test]
fn v58_09_a_pong_short_of_the_lead_is_late_as_on_hardware() {
    // §22: the radio decides a runtime burst's lead against the same envelope as hardware,
    // counted from when it delivered the samples the responder reacts to (MR-14, MR-17).
    let late = |policy: &'static str, turnaround_ns: i64, test: &str| ping_pong(&rig::TempDir::new(test), Ping { late_policy: policy, turnaround_ns, ..Ping::default() });

    // A 1 ms turnaround targets 11 046, before the device's 14 000: dropped and flagged.
    let (dropped, capture) = late("drop_and_flag", 1_000_000, "v58-09-drop");
    clean_stop(&dropped);
    assert!(bursts(&dropped, "dev_b").is_empty());
    let errors = time_errors(&dropped);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!((errors[0]["cause"].as_str(), errors[0]["outcome"].as_str()), (Some("late"), Some("drop")));
    assert_eq!(errors[0]["late_by_ns"], json!(2_954_000));
    assert_eq!(errors[0]["target"]["ticks"], json!(TX_AT_T0 + 11_046));
    assert_eq!(section(&dropped, "dev_b", "ezsdr.radio.mock.rejected")[0]["reason"], json!("MR-17: the late policy dropped the burst"));
    assert_eq!(heard(&capture), None);

    // The same under send_asap_and_flag: sent at 14 000, both targets recorded (SC-28).
    let (moved, capture) = late("send_asap_and_flag", 1_000_000, "v58-09-asap");
    let sent = bursts(&moved, "dev_b");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].target.ticks_in(sent[0].target.domain()).unwrap(), TX_AT_T0 + 14_000);
    assert_eq!(sent[0].requested_target.map(|t| t.ticks_in(t.domain()).unwrap()), Some(TX_AT_T0 + 11_046));
    assert_eq!(sent[0].late_by.map(|d| d.ticks_in(d.domain()).unwrap()), Some(2_954_000));
    assert_eq!(time_errors(&moved)[0]["outcome"], json!("send_asap"));
    assert_eq!(heard(&capture), Some(14_046));

    // The boundary is where the arithmetic puts it: a target at 14 000 is on time, one
    // sample earlier is late.
    let (on_time, _) = late("drop_and_flag", 3_954_000, "v58-09-edge-on");
    assert_eq!(bursts(&on_time, "dev_b").iter().map(decision).collect::<Vec<_>>(), vec![(TX_AT_T0 + 14_000, None, None, 500, 1)]);
    let (one_early, _) = late("drop_and_flag", 3_953_000, "v58-09-edge-late");
    assert!(bursts(&one_early, "dev_b").is_empty());
    assert_eq!(time_errors(&one_early)[0]["late_by_ns"], json!(1_000));
    // A turnaround between two samples is rounded up to the next one, so 3 953.5 µs is
    // on time where 3 953 µs is not (Review F, P2-8).
    let (rounded, _) = late("drop_and_flag", 3_953_500, "v58-09-edge-rounded");
    assert_eq!(bursts(&rounded, "dev_b").iter().map(decision).collect::<Vec<_>>(), vec![(TX_AT_T0 + 14_000, None, None, 500, 1)]);
}

/// The responder names the PONG by hash, and the radio still judges what the Spec declared of it (pre-freeze D18; RM-13).
#[test]
fn a_component_s_burst_is_refused_by_what_its_declared_input_states() {
    let two_channels: fn(&mut serde_json::Value) = |spec| {
        spec["resources"]["b"]["requires"]["radio.tx.c1.stream"] = json!({ "kind": "eq", "value": 0 });
        spec["inputs"][0]["channels"] = json!(1);
    };
    let sc16: fn(&mut serde_json::Value) = |spec| spec["inputs"][0]["contract"] = json!("ezsdr.stream.sc16");
    for (edit, reason, temp) in [
        (two_channels, "RM-13: the input's channel count is 1 and transmit stream s0's is 2", "d18-channels"),
        (sc16, "RM-13: the input's contract is ezsdr.stream.sc16 and a transmit stream takes ezsdr.stream.cf32: convert it with waveform(samples(data, artifact))", "d18-contract"),
    ] {
        let (manifest, capture) = ping_pong(&rig::TempDir::new(temp), Ping { spec_edit: Some(edit), ..Ping::default() });
        assert!(bursts(&manifest, "dev_b").is_empty(), "{reason}");
        assert_eq!(section(&manifest, "dev_b", "ezsdr.radio.mock.rejected")[0]["reason"], json!(reason));
        assert_eq!(heard(&capture), None, "{reason}");
    }
}

#[test]
fn v58_03_component_decisions_reproduce_with_their_seed() {
    let temp = rig::TempDir::new("v58-03-responder");
    let noisy = |seed: u64, pinger: &'static str, responder: &'static str| {
        ping_pong(&temp, Ping { pinger, responder, noise_dbfs: Some(-30.0), seed, jitter: true, turnaround_ns: JITTER_TURNAROUND_NS, ..Ping::default() })
    };
    let (first, first_capture) = noisy(7, "a", "b");
    let (second, _) = noisy(7, "a", "b");
    let (other, other_capture) = noisy(8, "a", "b");
    // One seed, one Manifest projection: events, decisions and capture alike.
    assert_eq!(rig::determinism_projection(&first), rig::determinism_projection(&second));
    // Another seed is other noise and other block lengths, and the same decision.
    assert_ne!(first_capture, other_capture);
    let decisions = |manifest: &Manifest, device: &str| bursts(manifest, device).iter().map(decision).collect::<Vec<_>>();
    assert_eq!(decisions(&first, "dev_b"), vec![(TX_AT_T0 + 17_046, None, None, 500, 1)]);
    assert_eq!(decisions(&other, "dev_b"), decisions(&first, "dev_b"));
    // The radios' names do not decide it either: the responder sorts first here (MA-30).
    let (swapped, swapped_capture) = noisy(7, "z", "a");
    assert_eq!(decisions(&swapped, "dev_a"), decisions(&first, "dev_b"));
    // What the pinger hears first is the PONG, not noise above the capture's zero: with
    // noise every sample is nonzero, so compare the loud stretch instead.
    let loud = |capture: &[(f32, f32)]| capture.iter().position(|(re, im)| f64::from(*re).powi(2) + f64::from(*im).powi(2) > 0.02);
    assert_eq!(loud(&first_capture), Some(17_092));
    assert_eq!(loud(&swapped_capture), Some(17_092));
}

#[test]
fn v58_12_a_responder_answers_whatever_the_block_lengths() {
    let (plain, plain_capture) = ping_pong(&rig::TempDir::new("v58-12-responder-plain"), Ping { turnaround_ns: JITTER_TURNAROUND_NS, ..Ping::default() });
    let (jittered, jittered_capture) = ping_pong(&rig::TempDir::new("v58-12-responder-jitter"), Ping { jitter: true, turnaround_ns: JITTER_TURNAROUND_NS, ..Ping::default() });
    // §58 #12 for a component: the decision and what the pinger hears do not depend on
    // the blocks the responder was handed.
    assert_eq!(heard(&plain_capture), Some(17_092));
    assert_eq!(bursts(&plain, "dev_b").iter().map(decision).collect::<Vec<_>>(), bursts(&jittered, "dev_b").iter().map(decision).collect::<Vec<_>>());
    assert_eq!(plain_capture, jittered_capture);
    // … and the blocks really differed, or the equality proves nothing.
    let blocks = |manifest: &Manifest| section(manifest, "dev_b", "ezsdr.radio.mock.stats")["rx_blocks"].clone();
    assert_ne!(blocks(&plain), blocks(&jittered));

    // The first PING straddles the 12 000 block boundary; the second starts after only 50
    // quiet samples in the next block. Rearm state must survive that boundary, so only the
    // first PING gets a PONG (Review F, P1-3).
    let (straddling, _) = ping_pong(&rig::TempDir::new("v58-12-responder-straddle"), Ping { pings: &[11_000, 12_050], turnaround_ns: JITTER_TURNAROUND_NS, ..Ping::default() });
    assert_eq!(bursts(&straddling, "dev_a").len(), 2, "both PINGs were sent");
    assert_eq!(bursts(&straddling, "dev_b").iter().map(decision).collect::<Vec<_>>(), vec![(TX_AT_T0 + 18_046, None, None, 500, 1)]);
}

/// The mode of every `stop` the spied recorder Sink got (`Ping::spy_sink`), for `ke_03`, the only test that spies (a cleanup step runs on a thread of its own, RS-8a).
static SINK_STOPS: std::sync::Mutex<Vec<StopMode>> = std::sync::Mutex::new(Vec::new());

struct StopSpy(Box<dyn ezsdr_kernel::module_api::Sink>);

impl ezsdr_kernel::module_api::Sink for StopSpy {
    fn descriptor(&self) -> &ezsdr_kernel::module_api::SinkDescriptor {
        self.0.descriptor()
    }
    fn prepare(&mut self, f: &ezsdr_kernel::plan::Fragment, ctx: ezsdr_kernel::module_api::PrepareContext) -> Result<ezsdr_kernel::plan::PrepareReport, ModuleError> {
        self.0.prepare(f, ctx)
    }
    fn arm(&mut self) -> Result<(), ModuleError> {
        self.0.arm()
    }
    fn start(&mut self) -> Result<(), ModuleError> {
        self.0.start()
    }
    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        self.0.step(until)
    }
    fn stop(&mut self, mode: StopMode) -> StopOutcome {
        SINK_STOPS.lock().unwrap_or_else(|e| e.into_inner()).push(mode);
        self.0.stop(mode)
    }
    fn cleanup(&mut self) {
        self.0.cleanup()
    }
}

/// How many Actions the wrapped responder decided, for `ke_03`, the only test that wraps it
/// (a cleanup step runs on a thread of its own, RS-8a, so a thread-local would miss it).
static DECIDED: AtomicUsize = AtomicUsize::new(0);

struct Counting(Box<dyn Component>);

impl Component for Counting {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.0.prepare(ctx)
    }
    fn step(&mut self, until: TimePoint, params: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let before = out.len();
        let outcome = self.0.step(until, params, out);
        DECIDED.fetch_add(out.len() - before, Ordering::SeqCst);
        outcome
    }
    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        self.0.stop(mode)
    }
    fn cleanup(&mut self) {
        self.0.cleanup()
    }
}

#[test]
fn ke_03_a_decision_after_the_stop_is_not_an_abort() {
    // Under the defaults, and under a Policy that stops or aborts on every COMPONENT_ACTION_REFUSED: the refusal caused by the frozen dispatch takes no Policy reaction (NX-6, RS-26), so the client's stop stays the
    // Run's cause, `also` stays empty and the cleanup stays orderly in all three.
    for failure in [
        None,
        Some(json!({ "ezsdr.COMPONENT_ACTION_REFUSED": "abort" })),
        Some(json!({ "ezsdr.COMPONENT_ACTION_REFUSED": "stop" })),
        Some(json!({ "ezsdr.COMPONENT_ACTION_REFUSED": "mark_artifact" })),
    ] {
        ke_03_run(failure);
    }
}

fn ke_03_run(failure: Option<serde_json::Value>) {
    DECIDED.store(0, Ordering::SeqCst);
    SINK_STOPS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    // The PING starts at 25 960 µs and the Run is stopped at 26 040 µs. The x3xx Mock's
    // 10 ms in-flight window carries the whole burst through its EOB at 26 960 µs; those
    // samples reach the responder during the orderly drain (KA-12; RM-16). Dispatch is
    // frozen by then, admit() refuses the PONG with ezsdr.dispatch, and that refusal must
    // not become an abort (KE-3, NX-6).
    let counting = Implementation { id: responder::IMPL_ID.to_owned(), hash: responder::impl_hash(), make: || Box::new(Counting((responder::implementation().make)())) };
    let (manifest, _) =
        ping_pong(&rig::TempDir::new("ke-03-drain"), Ping { pings: &[25_960], stop_at: Some(T0 + 26_040_000), implementation: Some(counting), failure, spy_sink: true, ..Ping::default() });
    // The responder did decide — in the drain, the one place it heard the PING — and the
    // refusal left the stop clean (Review F, P2-6: without the count the test would pass
    // with no decision at all).
    assert_eq!(DECIDED.load(Ordering::SeqCst), 1);
    clean_stop(&manifest);
    assert_eq!(*SINK_STOPS.lock().unwrap(), [StopMode::Orderly], "the recorder Sink got the orderly stop, once");
    assert!(manifest.artifacts[&Ident::parse("rec").unwrap()].iter().all(|artifact| artifact.marks.is_empty()), "a refusal the frozen dispatch caused marks no artifact: {:?}", manifest.artifacts);
    let pinged = bursts(&manifest, "dev_a");
    assert_eq!((pinged.len(), pinged[0].samples, pinged[0].end), (1, 1_000, BurstEnd::Eob), "{pinged:?}");
    assert!(section(&manifest, "dev_b", "ezsdr.radio.mock.stats")["rx_samples"].as_u64().unwrap() > 26_006, "the PING's first sample was delivered");
    assert!(bursts(&manifest, "dev_b").is_empty());
    // NX-6, no special case for a Run that is ending: the refusal is dropped, counted and reported like any other. The PONG decided in the drain is refused by the frozen
    // dispatch, so the responder's row counts exactly 1 and exactly one body of it is delivered, naming `ezsdr.dispatch`; the count is the bodies and the drops together (RS-34a).
    let kind = ezsdr_kernel::event::EventKind::parse(ezsdr_kernel::event::EventKind::COMPONENT_ACTION_REFUSED).unwrap();
    let responder_row = |source: &ezsdr_kernel::event::EventSource| matches!(source, ezsdr_kernel::event::EventSource::Component { component, .. } if component.as_str() == "responder");
    let rows: Vec<_> = manifest.events.counters.iter().filter(|row| row.kind == kind && responder_row(&row.source)).collect();
    assert_eq!(rows.len(), 1, "{:?}", manifest.events.counters);
    assert_eq!((rows[0].count, rows[0].dropped, rows[0].omitted), (1, 0, 0), "{:?}", rows[0]);
    let bodies: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind == kind && event.source == rows[0].source).collect();
    assert_eq!(bodies.len(), 1, "{:?}", manifest.events.delivered);
    let payload = ezsdr_kernel::event::ComponentActionRefusedPayload::from_payload(&bodies[0].payload).unwrap();
    assert_eq!((payload.action, payload.violations, payload.check.as_str()), (0, 1, "ezsdr.dispatch"), "a TxBurst refused once, by the frozen dispatch");
}

#[test]
fn v58_09_a_responder_runs_in_a_child_run_of_a_session() {
    // Phase 5 deferred "a reacting component in a Session" to Phase 6's child Runs (KF-3): a Session
    // binds both radios, and the ping-pong Spec runs as its child, with the responder on
    // the native Executor, through the server (spec 16 EA-14).
    use ezsdr_server::protocol::{Reply, Request, Response};
    let temp = rig::TempDir::new("v58-09-child");
    let ((ping_bytes, ping_ref), (pong_bytes, pong_ref)) = waveforms();
    let hash = responder::impl_hash();
    let spec = experiments::ping_pong("a", "b", 1.0e6, &ping_ref, &pong_ref, 10_000, TURNAROUND_NS, "drop_and_flag", 20_000, (responder::IMPL_ID, &hash));
    let child_profile = rig::ping_pong_profile("x3xx", "a", "b", false, &temp.0, couplings("a", "b", None, 0));
    // The Session's own profile: the same radios and Authority, the recorder fed from `a`,
    // and no Executor, which only the child places.
    let mut session_profile = child_profile.clone();
    session_profile["bindings"].as_object_mut().unwrap().remove("exec");
    session_profile["bindings"]["rec"]["feed"] = ezsdr_acceptance::experiments::rx_feed("a", 0);
    session_profile["placements"] = json!({ "links": [child_profile["placements"]["links"][0].clone()] });

    let mut server = ezsdr_server::Server::new(ezsdr_server::Config { implementations: vec![responder::implementation()], ..ezsdr_server::Config::new(temp.0.join("runs")) });
    let result = |handled: ezsdr_server::Handled| match handled.reply {
        Reply::Result(response) => response,
        Reply::Error(error) => panic!("{error:?}"),
    };
    result(server.handle(Request::Hello { protocol: 2 }, Vec::new()));
    let Response::Connected { run: session, .. } =
        result(server.handle(Request::Connect { profile: Some(session_profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!()
    };
    let inputs = vec![ping_bytes.len() as u64, pong_bytes.len() as u64];
    let request = Request::RunChild { spec, profile: Some(child_profile), inputs, duration_ns: Some(25_000_000) };
    let Response::Ran { entry, manifest: Some(child), .. } = result(server.handle(request, [ping_bytes, pong_bytes].concat())) else { panic!("the child was refused") };
    assert!(matches!(entry.outcome, ezsdr_kernel::session::Outcome::Admitted { .. }));
    assert_eq!(child.run.parent, Some(session));
    clean_stop(&child);
    // The same decision as `v58_09_a_responder_answers_a_ping_with_a_timed_pong`'s.
    let answered = bursts(&child, "dev_b");
    assert_eq!(answered.iter().map(decision).collect::<Vec<_>>(), vec![(TX_AT_T0 + 15_046, None, None, 500, 1)]);
    let capture = rig::read_capture(artifact(&child, "rec", 0), 1).remove(0);
    assert_eq!(heard(&capture), Some(15_092));
    let Response::Finished { manifest, .. } = result(server.handle(Request::Finish {}, Vec::new())) else { panic!() };
    assert_eq!(manifest.run.children.len(), 1);
}
