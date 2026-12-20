//! Phase 10 stage C on the FakeDevice (C-3): the native Executor applies the Actions addressed to its components in a device-paced class, on the data thread. The Simulation class's end-to-end tests are
//! `component_actions.rs`; here the instants are the device's and the Run is not deterministic, so each verdict is read from what the Run did (the receipt of an Action, the passes that followed, the
//! bursts the radio booked), not from a margin on nominal instants.
//!
//! Instants are samples after T0 at 1 MS/s on the radio's clock (a sample is 200 root ticks): the receive clock starts at T0, so a schedule offset `n` is receive sample `n`. The FakeDevice's loopback delay is
//! `FAKE_DELAY_SAMPLES` (37), so a PING scheduled at offset `p` is received from sample `p + 37`, and the receive blocks are cut at multiples of 2 000 samples from sample 0 (the calibration test
//! `nx_11_the_fake_device_cuts_blocks_where_the_fixtures_assume` observes both, and every test that depends on them states its precondition).

mod hold;
mod observe;
mod reactor;
mod support;

use std::sync::{Arc, Mutex};

use ezsdr_acceptance::{responder, rig};
use ezsdr_exec_native::{Component, ComponentContext, Implementation, Out, Params};
use ezsdr_kernel::module_api::{Endpoint, KeptWaveform, ModuleError, StepOutcome, WaveformKeeper};
use ezsdr_kernel::stream::DataLink;
use ezsdr_kernel::time::TimePoint;
use ezsdr_radio_uhd::{ClockMode, Device, FakeConfig, FakeDevice};
use hold::*;
use observe::*;
use reactor::*;
use serde_json::json;
use support::section;

const TURNAROUND_KEY: &str = "ext.ezsdr.exec.native.ping.turnaround_ns";
/// The turnaround the responder changes to.
const LONGER_NS: i64 = 150_000_000;

// ---- BlockLog ----

/// A component with one receive port: a second consumer of the radio's `rx0` (fan-out, SC-22) that writes every block it receives into the shared trace (`kind` "block", `until` the block's first sample, `what` its
/// length, on the thread that stepped it), so that a test can place an update inside a known block. It gives the blocks' geometry only: which step took a block, relative to an update's receipt, is read from the
/// responder's own `push` entries.
#[derive(Default)]
struct BlockLog {
    link: Option<Arc<dyn DataLink>>,
}

impl Component for BlockLog {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        for attached in &ctx.links {
            if let (Endpoint::StreamIn(link), "rx") = (&attached.endpoint, attached.port.as_str()) {
                self.link = Some(link.clone());
            }
        }
        self.link.as_ref().map(|_| ()).ok_or_else(|| ModuleError::rejected("blocklog: port rx is not linked"))
    }
    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, _out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let mut progressed = false;
        while let Some((block, _)) = self.link.as_ref().expect("prepared").receive() {
            progressed = true;
            let header = block.header();
            let thread = std::thread::current().name().unwrap_or("").to_owned();
            TRACE.lock().unwrap().push(Entry { who: "blocklog".to_owned(), thread, kind: "block", until: Some(header.first_sample_time), timer: None, what: header.len.to_string() });
        }
        Ok(StepOutcome { progressed })
    }
    fn cleanup(&mut self) {
        self.link = None;
    }
}

fn block_log() -> Implementation {
    Implementation {
        id: "ezsdr.acceptance.test_block_log".to_owned(),
        hash: ezsdr_kernel::hash::ContentHash::of_bytes(b"ezsdr.acceptance.test_block_log 1.0.0"),
        make: || Box::new(BlockLog::default()),
    }
}

/// Adds `BlockLog` to the Island, fed by the radio's `rx0` beside the recorder and the responder.
fn add_block_log(c: &mut Carrier) {
    let implementation = block_log();
    c.spec["graph"]["components"]["blocklog"] = json!({
        "id": "blocklog", "kind": "reactor", "ports": [{ "name": "rx", "direction": "in", "contract": "ezsdr.stream.cf32" }], "params": [], "timing": {},
        "requires": { "executor_kind": "ezsdr.exec.native" },
        "impl": { "kind": "ezsdr.impl.native", "id": implementation.id, "hash": implementation.hash }
    });
    let link = c.profile["placements"]["links"][0]["link"].clone();
    c.spec["graph"]["links"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "from": { "component": "radio", "port": "rx0" }, "to": { "component": "blocklog", "port": "rx" }, "policy": "drop_oldest", "capacity": 64 }));
    c.profile["placements"]["islands"][0]["components"].as_array_mut().unwrap().push(json!({ "component": "blocklog", "memory_domain": { "node": 0, "local": 0 } }));
    c.profile["placements"]["links"].as_array_mut().unwrap().push(json!({ "link": link, "from": { "component": "radio", "port": "rx0" }, "to": { "component": "blocklog", "port": "rx" } }));
}

// ---- fixtures ----

/// The carrier of the responder tests: the radio pings itself at each of `pings`, the responder's `turnaround_ns` is `block_boundary`, `BlockLog` listens beside it, and the Run ends at transmit sample
/// `end` (the capture two thousand samples before).
fn responder_carrier(temp: &rig::TempDir, pings: &[i64], end: i64) -> Carrier {
    let mut c = responder_without_block_log(temp, pings, end);
    add_block_log(&mut c);
    c
}

/// [`responder_carrier`] without `BlockLog`: for a test that reads no block, so that it writes nothing into the shared `TRACE` and needs no `trace_lock()`.
fn responder_without_block_log(temp: &rig::TempDir, pings: &[i64], end: i64) -> Carrier {
    let mut c = carrier(temp, "send_asap_and_flag", FAKE_TURNAROUND_NS);
    for offset in &pings[1..] {
        let mut entry = c.spec["schedule"][0].clone();
        entry["at"]["offset_ticks"] = json!(offset);
        c.spec["schedule"].as_array_mut().unwrap().push(entry);
    }
    c.spec["schedule"][0]["at"]["offset_ticks"] = json!(pings[0]);
    declare_class(&mut c.spec, "responder", TURNAROUND_KEY, "block_boundary");
    extend(&mut c, end);
    c
}

/// A verdict the Run cannot give. It is red all the same: the cause is a moved fixture (block length, loopback delay, origin), a control thread so late that the Action came after the step it was to precede, or a
/// Kernel or Executor regression that moved or dropped the Action, so `why` is read before anything is recalibrated.
fn inconclusive(why: String) -> ! {
    panic!("INCONCLUSIVE (a moved fixture, a late control thread, or a regression in the Action's delivery): {why}")
}

/// The blocks `BlockLog` took, in trace order: `(position in the trace, first sample, length, thread)`.
fn blocks(all: &[Entry]) -> Vec<(usize, i64, i64, String)> {
    all.iter().enumerate().filter(|(_, e)| e.kind == "block").map(|(k, e)| (k, ticks(e.until.unwrap()), e.what.parse().unwrap(), e.thread.clone())).collect()
}

// ---- C11 (1): the responder's turnaround changes after a scheduled update ----

/// The second PING's onset is `B + 700` for the block start `B = 60 000`, so the update at `E = B + 10` falls inside the block, before the PING; the third PING's onset is `B + 2 700`, inside the next block, the
/// first that starts at or after `E`.
const BLOCK: i64 = 60_000;
const E: i64 = BLOCK + 10;
const PINGS: [i64; 3] = [10_000, BLOCK + 700 - FAKE_DELAY_SAMPLES, BLOCK + 2_700 - FAKE_DELAY_SAMPLES];
/// The Run ends past the third PONG (onset + 150 ms) and the 100 ms tail.
const END_1: i64 = PINGS[2] + FAKE_DELAY_SAMPLES + 150_000 + 100_000 + 1_000;

#[test]
fn nx_11_the_fake_device_cuts_blocks_where_the_fixtures_assume() {
    // The calibration the other tests in this file stand on, observed (not assumed): a second consumer of `rx0` is accepted (SC-22), the radio cuts 2 000-sample blocks from sample 0, and the loopback
    // puts a PING `FAKE_DELAY_SAMPLES` after its scheduled sample.
    let _trace = trace_lock();
    let temp = rig::TempDir::new("nx-11-calibration");
    let c = responder_carrier(&temp, &[PINGS[0]], PINGS[0] + 150_000);
    let (executor, _) = recording(vec![responder::implementation(), block_log()]);
    let manifest = run_with(&c, executor);
    let all = trace();
    let blocks = blocks(&all);
    assert!(blocks.len() > 50, "BlockLog saw {} blocks", blocks.len());
    let rx = rx_domain(&manifest);
    assert!(all.iter().filter(|e| e.kind == "block").all(|e| e.until.unwrap().domain() == rx));
    let mut next = 0;
    for (_, first, len, _) in &blocks {
        assert_eq!(*first, next, "the blocks follow one another");
        next += len;
    }
    assert!(blocks.iter().take(blocks.len() - 1).all(|(_, first, len, _)| *len == 2_000 && first % 2_000 == 0), "{:?}", blocks.iter().map(|(_, t, l, _)| (*t, *l)).collect::<Vec<_>>());
    assert_eq!(onsets(&manifest), vec![PINGS[0] + FAKE_DELAY_SAMPLES]);
}

#[test]
fn nx_11_the_responder_s_turnaround_changes_after_a_scheduled_update_on_the_data_thread() {
    let _trace = trace_lock();
    let temp = rig::TempDir::new("nx-11-update");
    let mut c = responder_carrier(&temp, &PINGS, END_1);
    set_param(&mut c.spec, "responder", TURNAROUND_KEY, json!(FAKE_TURNAROUND_NS));
    schedule(&mut c.spec, "radio", E, update("responder", TURNAROUND_KEY, LONGER_NS));
    let (executor, _) = recording(vec![traced_responder(), block_log()]);
    // The device's clock is held at sample `E + 500`, inside the second block and 1 500 samples short of its end, until the Executor has received the update: the block that holds PING 2 does not exist before the
    // receipt, so the pass that takes it has `until >= E` and the update in the timeline by construction, and no scheduling of the data thread can move the verdict.
    let (manifest, held, _) = run_holding(&c, executor, (E + 500) * ROOT_TICKS_PER_SAMPLE, |e| e.who == "executor" && e.kind == "recv" && e.what.starts_with("update responder"));
    assert!(held, "the update did not reach the Executor while the device's clock was held at sample {E} + 500 (a regression in the Action's delivery)");

    // The three PINGs were received, and each got a PONG (the radio holds three PINGs and three PONGs).
    let rx = rx_domain(&manifest);
    let onset = onsets(&manifest);
    let (pings, pongs) = (of_length(&manifest, PING_SAMPLES), of_length(&manifest, PONG_SAMPLES));
    assert_eq!((onset.len(), pings.len(), pongs.len()), (3, 3, 3), "onsets {onset:?}, bursts {:?}", bursts(&manifest));

    // Preconditions, each a failure and never a pass: the update reached the Executor, the second PING's onset is inside a block that began before the update and at least 300 samples after the block's start, and the
    // third PING's onset is inside the first block that starts at or after the update's instant. A fixture that moved (a different block length, loopback delay or origin) is recalibrated from this observation.
    let all = trace();
    let expected_update = format!("update responder turnaround_ns={LONGER_NS} @Some({})", root_ticks(&manifest, TimePoint::new(rx, E)));
    let Some(receipt) = all.iter().position(|e| e.who == "executor" && e.kind == "recv" && e.what == expected_update) else {
        inconclusive(format!("the update did not reach the Executor at receive sample {E}: {all:#?}"))
    };
    assert_eq!(all[receipt].thread, "ezsdr-data", "the update is received on the data thread");
    let blocks = blocks(&all);
    let block_start = |sample: i64| blocks.iter().find(|(_, first, len, _)| (*first..*first + len).contains(&sample)).map(|b| b.1);
    let (Some(start_2), Some(start_3)) = (block_start(onset[1]), block_start(onset[2])) else { inconclusive(format!("no block holds an onset: {onset:?}")) };
    let first_eligible = blocks.iter().find(|(_, first, ..)| *first >= E).map(|b| b.1);
    if !(start_2 < E && E < onset[1] && onset[1] - start_2 >= 300 && first_eligible == Some(start_3)) {
        inconclusive(format!(
            "the update at {E} does not straddle: block of the second onset {start_2}, onset {}, block of the third onset {start_3}, first block from {E}: {first_eligible:?}",
            onset[1]
        ));
    }

    // The responder's own steps judge the order, not `BlockLog`'s: the step in which it pushed a PONG is the step that took that PING's block and looked its turnaround up at the block's first sample (a PING lies inside
    // one block), and the Executor drains its queue before any turn, so an update received before that step is in the timeline when it looks.
    // `BlockLog`'s entries do not decide it: a block can be published between its read and the responder's within one pass, so its entry can follow the receipt while the responder took the block before it.
    let pushed: Vec<(usize, &Entry)> = all.iter().enumerate().filter(|(_, e)| e.who == "responder" && e.kind == "push").collect();
    assert_eq!(pushed.len(), 3, "the responder pushed one PONG per PING: {pushed:#?}");
    assert!(pushed.iter().all(|(_, e)| e.thread == "ezsdr-data"), "the responder decides on the data thread: {pushed:#?}");
    // By construction (the hold) the update was received before the step that took the second block: a receipt after it is a failure of the hold or of the delivery, not a fixture that cannot be judged.
    assert!(receipt < pushed[1].0, "the update (trace position {receipt}) was received after the responder's step that pushed PONG 2 (position {}): {all:#?}", pushed[1].0);

    // The PONGs, each asked for at its PING's received onset plus the turnaround in force at its step: the old one for a block that began before the update (the second PING's onset is after it, but its block began
    // before it: no block mixes two values, UC-4), the new one for the first block that starts at or after it.
    let ns = |k: usize| [FAKE_TURNAROUND_NS, FAKE_TURNAROUND_NS, LONGER_NS][k];
    let expected = |sample: i64, ns: i64| root_ticks(&manifest, TimePoint::new(rx, pong_expectation(sample, ns, RATE_HZ as i64)));
    assert_eq!(asked(&manifest, &pongs[0]), expected(onset[0], ns(0)), "PONG 1");
    assert_eq!(asked(&manifest, &pongs[1]), expected(onset[1], ns(1)), "PONG 2: its block began before the update");
    assert_eq!(asked(&manifest, &pongs[2]), expected(onset[2], ns(2)), "PONG 3: the first block from the update's instant");
}

// ---- C11 (2), (3): a Beacon's timers and Stop on the data thread ----

/// 30 ms between a Beacon's timers, and 120 ms from a timer to its burst (the carrier's slack, `FAKE_TURNAROUND_NS`: the device's lead is 2 ms), in the units the Beacon is given and in root ticks.
const PERIOD_US: i64 = 30_000;
const LEAD_US: i64 = 120_000;
const PERIOD_ROOT: i64 = PERIOD_US * 200;
const LEAD_ROOT: i128 = LEAD_US as i128 * 200;
/// The Beacon's first timer.
const FIRST: i64 = 40_000;

/// The carrier with no responder and no PING: a Beacon (count `count`) alone on the Island, its first timer scheduled at `FIRST`, the Run ending at transmit sample `end`.
fn beacon_carrier(temp: &rig::TempDir, count: i64, end: i64) -> Carrier {
    let mut c = carrier(temp, "send_asap_and_flag", FAKE_TURNAROUND_NS);
    let not_responder = |link: &serde_json::Value| link["to"]["component"] != "responder";
    c.spec["graph"]["components"].as_object_mut().unwrap().remove("responder");
    c.spec["graph"]["links"].as_array_mut().unwrap().retain(not_responder);
    c.profile["placements"]["links"].as_array_mut().unwrap().retain(not_responder);
    c.profile["placements"]["islands"][0]["components"] = json!([]);
    c.spec["schedule"].as_array_mut().unwrap().retain(|entry| entry["action"]["kind"] != "tx_burst");
    add_beacon(&mut c.spec, &mut c.profile, &mut c.inputs, "beacon", "radio", count, LEAD_US, PERIOD_US, 0);
    schedule(&mut c.spec, "radio", FIRST, set_timer("beacon", 1));
    extend(&mut c, end);
    c
}

#[test]
fn nx_12_a_scheduled_timer_fires_on_the_first_eligible_pass_and_chains() {
    let _trace = trace_lock();
    let temp = rig::TempDir::new("nx-12-fake-timer");
    let c = beacon_carrier(&temp, 3, FIRST + 2 * PERIOD_US + LEAD_US + 100_000 + 1_000);
    let (executor, _) = recording(vec![traced_beacon()]);
    let manifest = run_with(&c, executor);

    let all = trace();
    let beacon: Vec<&Entry> = all.iter().filter(|entry| entry.who == "beacon").collect();
    let fired: Vec<&Entry> = beacon.iter().filter(|entry| entry.kind == "on_timer").copied().collect();
    assert_eq!(fired.len(), 3, "{beacon:#?}");
    let first_at = ticks(fired[0].timer.unwrap().1);
    // The first deadline is the authored one, not whatever the first callback reports: sample `FIRST` of the receive clock, from the Run's clock origin (the whole chain shifting together would pass the rest).
    assert_eq!(i128::from(first_at), root_ticks(&manifest, TimePoint::new(rx_domain(&manifest), FIRST)), "the first timer's deadline");
    for (k, entry) in fired.iter().enumerate() {
        let (token, at) = entry.timer.unwrap();
        let until = entry.until.unwrap();
        assert_eq!(token, k as u64 + 1);
        assert_eq!(ticks(at), first_at + k as i64 * PERIOD_ROOT, "timer {token} is at the authored instant");
        assert!(ticks(until) >= ticks(at), "timer {token} fired early: until {} at {}", ticks(until), ticks(at));
        assert_eq!(entry.thread, "ezsdr-data", "timer {token}");
        // The first pass with `until >= at` after the receipt of its SetTimer is the pass that fired it: from the receipt on, the Beacon's own entries are `step`s with `until < at` until the turn that holds
        // the `on_timer` (called before that turn's `step`, with that step's `until`). An Executor that skips an eligible pass fails here; a control thread that delivers the timer late does not.
        let receipt = all.iter().position(|e| e.who == "executor" && e.kind == "recv" && e.timer == Some((token, at))).unwrap_or_else(|| panic!("no receipt of timer {token}: {all:#?}"));
        let after: Vec<&Entry> = all[receipt..].iter().filter(|e| e.who == "beacon").collect();
        let eligible = after.iter().position(|e| e.kind == "step" && ticks(e.until.unwrap()) >= ticks(at)).unwrap_or_else(|| panic!("no pass at or after timer {token}'s instant"));
        assert!(eligible >= 1 && std::ptr::eq(after[eligible - 1], *entry), "timer {token} did not fire on the first eligible pass: {:#?}", &after[..=eligible]);
        assert_eq!(after[eligible].until, entry.until, "timer {token}: the turn's step has the callback's `until`");
    }
    // The Beacon's bursts: each asked for at its timer's instant plus the lead.
    let records = of_length(&manifest, 300);
    assert_eq!(records.len(), 3, "{:?}", bursts(&manifest));
    for (k, record) in records.iter().enumerate() {
        assert_eq!(asked(&manifest, record), i128::from(first_at + k as i64 * PERIOD_ROOT) + LEAD_ROOT, "burst {}", k + 1);
    }
}

#[test]
fn rs_44c_the_fake_device_records_a_generated_run_s_waveform_fields() {
    // RS-44b, RS-44c on the device-paced path: a Generator (three bursts of four samples, each different) under `hash`, on the FakeDevice. The UHD Provider records the same fields the Mock does for the same script
    // (`generated_waveforms.rs`): both are read against the one oracle, `generator::waveform_bytes`, which does not use the Kernel's hasher.
    let _trace = trace_lock();
    let temp = rig::TempDir::new("rs-44c-fake-generator");
    let mut c = beacon_carrier(&temp, 0, FIRST + 2 * PERIOD_US + LEAD_US + 100_000 + 1_000);
    c.spec["graph"]["components"].as_object_mut().unwrap().remove("beacon");
    c.profile["placements"]["islands"][0]["components"] = json!([]);
    c.spec["schedule"].as_array_mut().unwrap().retain(|entry| entry["action"]["kind"] != "set_timer");
    c.spec["policies"] = json!({ "generated_waveforms": "hash" });
    add_generator(&mut c.spec, &mut c.profile, "gen", "radio", "seq:4", "fresh", 1, 3, LEAD_US, PERIOD_US);
    schedule(&mut c.spec, "radio", FIRST, set_timer("gen", 1));
    let (executor, _) = recording(vec![ezsdr_acceptance::generator::implementation()]);
    let manifest = run_with(&c, executor);
    assert_eq!(manifest.generated_waveforms.admitted, 3);
    let records = of_length(&manifest, 4);
    assert_eq!(records.len(), 3, "{:?}", bursts(&manifest));
    for (i, record) in records.iter().enumerate() {
        assert_eq!(record.waveform_len, Some(4), "row {i}");
        assert_eq!(record.waveform_hash, Some(ezsdr_kernel::hash::ContentHash::of_bytes(&ezsdr_acceptance::generator::waveform_bytes("seq", 4, 1, i as u64 + 1, false))), "row {i}");
    }
}

#[test]
fn rm_41_the_fake_device_refuses_a_generator_s_bookings_past_the_bound() {
    // S10c (RM-41, UR-21): the Generator books four four-sample bursts 120 ms ahead, 1 ms apart, so the first plays 117 ms after the fourth is received (a stalled data thread cannot reorder them). The bound is two bookings' charge: the first two
    // are accepted and sent, the third and fourth are refused with `RM-41:` at receipt on the device-paced path, as on the Mock; the Kernel counts all four.
    let _trace = trace_lock();
    const SHORT_PERIOD_US: i64 = 1_000;
    let temp = rig::TempDir::new("rm-41-fake-generator");
    let mut c = beacon_carrier(&temp, 0, FIRST + 3 * SHORT_PERIOD_US + LEAD_US + 100_000 + 1_000);
    c.spec["graph"]["components"].as_object_mut().unwrap().remove("beacon");
    c.profile["placements"]["islands"][0]["components"] = json!([]);
    c.spec["schedule"].as_array_mut().unwrap().retain(|entry| entry["action"]["kind"] != "set_timer");
    c.spec["policies"] = json!({ "generated_waveforms": "count" });
    let charge = 8 * 4 + ezsdr_radio::staging::BOOKING_CHARGE;
    c.profile["bindings"]["radio"]["selector"]["tx_booked_bytes"] = json!(2 * charge);
    add_generator(&mut c.spec, &mut c.profile, "gen", "radio", "seq:4", "fresh", 1, 4, LEAD_US, SHORT_PERIOD_US);
    schedule(&mut c.spec, "radio", FIRST, set_timer("gen", 1));
    let (executor, _) = recording(vec![ezsdr_acceptance::generator::implementation()]);
    let manifest = run_with(&c, executor);
    assert_eq!(manifest.generated_waveforms.admitted, 4, "the Kernel counts every burst it admitted");
    assert_eq!(of_length(&manifest, 4).len(), 2, "{:?}", bursts(&manifest));
    let text = format!("RM-41: the stream already holds {} bytes of generated bookings not yet played (each charged its cf32 bytes plus 1 KiB); the bound is {}", 2 * charge, 2 * charge);
    let rejected = section(&manifest, "usrp", "ezsdr.radio.uhd.rejected");
    let reasons: Vec<&str> = rejected.as_array().unwrap().iter().map(|row| row["reason"].as_str().unwrap()).filter(|reason| reason.starts_with("RM-41:")).collect();
    assert_eq!(reasons, vec![text.as_str(); 2], "{rejected}");
    assert_eq!(section(&manifest, "usrp", "ezsdr.radio.uhd.limits")["tx_booked_bytes"], 2 * charge);
}

/// A keeper that holds every waveform it is offered until the test answers them all.
#[derive(Default)]
struct HoldKeeper {
    held: Mutex<Vec<KeptWaveform>>,
}

impl WaveformKeeper for HoldKeeper {
    fn offer(&self, kept: KeptWaveform) {
        self.held.lock().unwrap().push(kept);
    }
}

#[test]
fn uhd_generated_a_device_paced_run_books_the_burst_while_the_keeper_is_blocked() {
    // RS-44d, R-2 on the device-paced path (sequence 17's F): a Generator's two bursts under `keep`, on the FakeDevice, with a keeper that answers nothing until the device has both bursts, and an unwritten bound of one waveform (32 bytes). The Run never waits for the keeper: when the answering thread sees
    // `tx_send` of four samples twice, A is offered and unanswered and B, which the bound refuses, was booked all the same. Then the keeper answers: A is kept and B is not. A Run that waited as a stepped one does would
    // still book B (admission dispatches before the hand-over) but hold B for keeping: the Manifest would show B unwritten or step 5 timed out, not `kept` 1 and `not_kept` 1 with no cleanup failure.
    let _trace = trace_lock();
    let temp = rig::TempDir::new("uhd-generated-keeper-blocked");
    let mut c = beacon_carrier(&temp, 0, FIRST + PERIOD_US + LEAD_US + 100_000 + 1_000);
    c.spec["graph"]["components"].as_object_mut().unwrap().remove("beacon");
    c.profile["placements"]["islands"][0]["components"] = json!([]);
    c.spec["schedule"].as_array_mut().unwrap().retain(|entry| entry["action"]["kind"] != "set_timer");
    c.spec["policies"] = json!({ "generated_waveforms": "keep" });
    add_generator(&mut c.spec, &mut c.profile, "gen", "radio", "seq:4", "fresh", 1, 2, LEAD_US, PERIOD_US);
    schedule(&mut c.spec, "radio", FIRST, set_timer("gen", 1));
    let (executor, _) = recording(vec![ezsdr_acceptance::generator::implementation()]);
    reactor::watchdog::watch();
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, loopback_delay_samples: FAKE_DELAY_SAMPLES, ..FakeConfig::default() }));
    let open: ezsdr_server::OpenDevice = Arc::new({
        let device: Arc<dyn Device> = device.clone();
        move |_: &str| Ok(device.clone())
    });
    let mut assembly = ezsdr_server::assemble(&c.profile, c.inputs.clone(), vec![], Some(&open), None, None, Vec::new()).expect("a valid profile");
    assembly.executors.insert(ezsdr_kernel::spec::Ident::parse("exec").unwrap(), executor);
    let keeper = Arc::new(HoldKeeper::default());
    assembly.keeper = Some(keeper.clone());
    assembly.set_generated_limits(ezsdr_kernel::coordinator::GeneratedLimits { keep_unwritten_bytes: 32, ..Default::default() });
    // The keeper's answering thread: it answers only when the device has both bursts and the keeper holds A (10 s of real time at most, a hang bound), and reports what it saw at that instant.
    let answering = {
        let (keeper, device) = (keeper.clone(), device.clone());
        std::thread::spawn(move || {
            let sends = || device.calls().iter().filter(|call| call.starts_with("tx_send") && call.contains("n=4 ")).count();
            let start = std::time::Instant::now();
            while (sends() < 2 || keeper.held.lock().unwrap().is_empty()) && start.elapsed() < std::time::Duration::from_secs(10) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let seen = (sends(), keeper.held.lock().unwrap().len());
            for kept in std::mem::take(&mut *keeper.held.lock().unwrap()) {
                let uri = format!("mem:{}", kept.hash());
                assert!(kept.written(uri));
            }
            seen
        })
    };
    let mut run = start(&c, assembly);
    let t0 = run.start_instant().expect("a start instant");
    let _ = run.run_until_end(TimePoint::new(t0.domain(), t0.ticks_in(t0.domain()).unwrap() + 600 * MS));
    assert_eq!(answering.join().unwrap(), (2, 1), "both bursts were booked and only A offered before the keeper answered: {:?}", device.calls());
    let manifest = run.finish();
    completed(&manifest);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.kept.len(), manifest.generated_waveforms.not_kept), (2, 1, 1));
    assert_eq!(of_length(&manifest, 4).len(), 2, "{:?}", bursts(&manifest));
}

#[test]
fn nx_08_a_scheduled_stop_of_a_component_on_the_data_thread_ends_its_timers() {
    let _trace = trace_lock();
    let temp = rig::TempDir::new("nx-08-fake-stop");
    // The Stop is received long after the first timer (sample 40 000), so a pass that fires it normally comes first; the verdict is read from the receipt order all the same.
    let mut c = beacon_carrier(&temp, 10, 400_000);
    schedule(&mut c.spec, "radio", 150_000, stop(Some("beacon")));
    let (executor, _) = recording(vec![traced_beacon()]);
    let manifest = run_with(&c, executor);

    let all = trace();
    let receipt = all.iter().position(|e| e.who == "executor" && e.kind == "recv" && e.what == "stop beacon").expect("the Stop reached the Executor");
    let called = |kind: &str, range: std::ops::Range<usize>| all[range].iter().filter(|e| e.who == "beacon" && e.kind == kind).count();
    // Nothing of the Beacon runs after the Stop's receipt but its `stop` and `cleanup`, each once; every timer that fired before it booked its burst, and no other burst exists.
    assert_eq!((called("step", receipt..all.len()), called("on_timer", receipt..all.len())), (0, 0), "{:#?}", &all[receipt..]);
    assert_eq!((called("stop", 0..all.len()), called("cleanup", 0..all.len())), (1, 1));
    // The first timer fires in the first pass with `until >= at` after its receipt. If such a pass came before the Stop's receipt, a timer fired before it; if the data thread was so late that the timer and the Stop
    // were drained together (the Stop applied before any turn), none did, and that is correct.
    let first_timer = all[..receipt].iter().position(|e| e.who == "executor" && e.kind == "recv" && e.timer.is_some_and(|(token, _)| token == 1));
    let eligible_pass = first_timer.is_some_and(|k| {
        let at = ticks(all[k].timer.unwrap().1);
        all[k..receipt].iter().any(|e| e.who == "beacon" && e.kind == "step" && ticks(e.until.unwrap()) >= at)
    });
    let before = called("on_timer", 0..receipt);
    assert_eq!(before >= 1, eligible_pass, "timers fired before the Stop: {before}; a pass at or after the first timer's instant came between its receipt and the Stop's: {eligible_pass}: {all:#?}");
    assert_eq!(of_length(&manifest, 300).len(), before, "one burst for each timer that fired before the Stop");
}

// ---- Phase 10 stage C′: the Run's refusal of a component's Action on the data thread (NX-6) ----

#[test]
fn nx_06_a_refusal_on_the_data_thread_keeps_the_run_running() {
    // A component whose `TxBurst` aims at an output and whose update names a key it does not declare is refused twice by the Run, in the device-paced class; each refusal is counted and reported, the valid Action pushed
    // after it is applied, and the Run, stopped by its own schedule, completes. Which pass takes each Action is the device's, so the verdict is read from what the Run did, not from an instant.
    let _one = refusing();
    let temp = rig::TempDir::new("nx-06-fake");
    // No `BlockLog` (this test reads no block), so the Run writes nothing into the shared `TRACE`, which a Run of another test of this file reads under `trace_lock()`.
    let mut c = responder_without_block_log(&temp, &[10_000], 10_000 + 150_000);
    add_component(&mut c.spec, &mut c.profile, "refuser", &refuser(), &refuser_params("target,class", 0));
    let executor = Box::new(ezsdr_exec_native::NativeExecutor::new(vec![responder::implementation(), refuser()]).unwrap());
    let manifest = run_with(&c, executor);
    let (row, bodies) = refusals_of(&manifest, "refuser");
    assert_eq!((row.count, row.dropped, row.omitted), (2, 0, 0), "{row:?}");
    assert_eq!(bodies, vec![(0, "ezsdr.target".to_owned()), (2, "ezsdr.update_class".to_owned())]);
    assert_eq!(ys("refuser"), vec![0, 1, 2]);
    let times: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind == refused_kind()).map(|event| ticks(event.time)).collect();
    assert!(times.len() == 2 && times[0] <= times[1] && times[0] > 0, "stamped with the steps' instants: {times:?}");
}
