//! Phase 10 stage D1 on the FakeDevice (T5a, T5b): the detector → PDU → answering chain of `pdu_chain` in the device-paced class, the radio the Authority and its loopback returning the PING. The Simulation
//! chain is `pdu_path.rs`; here the instants are the device's and the Run is not deterministic, so each verdict is read from what a component decided (the Actions the answering component submitted, read at the
//! Executor's boundary) against the receive stream's own record of where each PING began, never from how long the host took.
//!
//! Receive blocks are cut at multiples of 2 000 samples and a PING scheduled at transmit sample `p` is received from sample `p + 37` (`uhd_component_actions.rs`'s header; calibration test
//! `nx_11_the_fake_device_cuts_blocks_where_the_fixtures_assume`).

mod hold;
mod observe;
mod ping_pong;
mod support;

use std::sync::{Arc, Mutex};

use ezsdr_acceptance::{experiments, pdu_chain, rig};
use ezsdr_exec_native::{Component, ComponentContext, Implementation, Out, Params};
use ezsdr_kernel::event::EventKind;
use ezsdr_kernel::manifest::InputRef;
use ezsdr_kernel::module_api::{Endpoint, ModuleError, StepOutcome};
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::stream::{BackPressure, BlockRef, DataLink, DropCarry, PublishOutcome};
use ezsdr_kernel::time::{AbsoluteDeadline, TimePoint};
use hold::*;
use observe::*;
use ping_pong::*;
use support::artifact;

/// A PING of `(1.0, 0.6)` (power 1.36) is class 0 and one of `(1.0, 1.0)` (power 2.0, full scale on both components) is class 1: either side of the detector's class threshold, both over its threshold
/// (`FAKE_LEVELS`, 1.085, which is over the FakeDevice's idle ramp, whose power is at most 1.00006) and neither clipped (a component is at most full scale, RM-13).
const PING_LEVELS: [(f32, f32); 2] = [(1.0, 0.6), (1.0, 1.0)];
const CLASS_THRESHOLD: f64 = 1.7;
/// The two PONGs: 500 samples of `(0, 1.0)` and 700 of `(0, 0.9)`, power 1 and 0.81, under the detector's threshold so that neither is answered.
const PONG_AMPLITUDES: [f32; 2] = [1.0, 0.9];
const PONG_LENGTHS: [usize; 2] = [PONG_SAMPLES, 700];
/// The second PING of T5a: at most 150 000 samples after the first, so that the Run's `Stop` (the second onset, the turnaround and the 100 ms tail) is inside the 600 ms `finish` advances to.
const SECOND_PING: i64 = PING_AT + 150_000;
const END_A: i64 = SECOND_PING + FAKE_DELAY_SAMPLES + 120_000 + 100_000 + 1_000;
/// The receive block that holds the first PING's onset starts at `BLOCK`, and the device publishes it when its count reaches the block's exclusive end, `BLOCK + 2 000` samples: the `uhd-rx` thread sleeps to that
/// count and the manual clock stops there until the thread has run (host.rs M4). The hold is two root ticks after that count. The thread's wake lies in `[end, end + 1)` ticks (its sleep starts somewhere inside a
/// tick), the helper's in `[end + 2, end + 4)` (it sleeps from the Authority's `now`, which reads the device's count or one less), so the clock stops after the block is published; a hold of none races the wake,
/// one tick does not, and two keep a tick of margin. What T5b proves is that the PDU, the answering component's decision and the Kernel's acknowledgment of its Action need no device time past the hold: they happened before the
/// clock stopped or while it stood. A hop that waits up to two ticks past the block's end passes unseen, one that waits three passes in some runs, and one that waits four or more never completes (the clock does not
/// move: an `EZSDR-INFRA:` expiry, never a kill). The next block is published at `BLOCK + 4 000` samples.
const BLOCK: i64 = PING_AT / 2_000 * 2_000;
const HOLD_PAST_END_TICKS: i64 = 2;
/// The hold's instant in root ticks after T0 (the receive SampleClock starts at T0, so `BLOCK` samples are `BLOCK * ROOT_TICKS_PER_SAMPLE` ticks).
const HOLD: i64 = (BLOCK + 2_000) * ROOT_TICKS_PER_SAMPLE + HOLD_PAST_END_TICKS;
/// A step is stamped with the Authority's `now`, `anchor + floor(host elapsed · 0.2)`, and the helper sleeps from that reading to the hold, whereas the device's count is `floor(host · 0.2) + offset`: the two floors
/// differ by at most one tick (an Authority re-anchored while the clock stands still reads the device's count), so a step at the held clock is stamped at the hold or the hold plus one. The stamps are compared with
/// the hold plus this slack, which is a bound on that difference and no allowance for time.
const HOLD_SLACK_TICKS: i128 = 1;

// ---- the traced detector ----

/// A link end that passes everything through and writes what it saw into `TRACE`: on the end a component reads, a `block` entry per receive (`until` the block's first sample, `what` its length); on the end it
/// writes, a `pdu` entry per publish the link took (`until` the step's stamp, as the wrapper of the component last recorded it; `what` the octets, the PDU's instant and its clock domain).
struct TracedLink {
    inner: Arc<dyn DataLink>,
    who: String,
    stamp: Arc<Mutex<Option<TimePoint>>>,
}

impl TracedLink {
    fn log(&self, kind: &'static str, until: Option<TimePoint>, what: String) {
        let thread = std::thread::current().name().unwrap_or("").to_owned();
        TRACE.lock().unwrap().push(Entry { who: self.who.clone(), thread, kind, until, timer: None, what });
    }
}

impl DataLink for TracedLink {
    fn publish(&self, b: BlockRef) -> PublishOutcome {
        let (first, bytes) = (b.header().first_sample_time, b.host_bytes().map(<[u8]>::to_vec));
        let outcome = self.inner.publish(b);
        if outcome != PublishOutcome::Full {
            let stamp = *self.stamp.lock().unwrap();
            self.log("pdu", stamp, format!("{bytes:?} @{} in {:?}", ticks(first), first.domain()));
        }
        outcome
    }
    fn receive(&self) -> Option<(BlockRef, DropCarry)> {
        let got = self.inner.receive();
        if let Some((block, _)) = &got {
            let header = block.header();
            self.log("block", Some(header.first_sample_time), header.len.to_string());
        }
        got
    }
    fn drops(&self) -> u64 {
        self.inner.drops()
    }
    fn take_drop_carry(&self) -> DropCarry {
        self.inner.take_drop_carry()
    }
    fn policy(&self) -> BackPressure {
        self.inner.policy()
    }
}

/// The detector with its two link ends traced and the stamp of each of its steps recorded for the `pdu` entries. The detector submits no Action, so `Traced`'s `push` entries cannot show where it decided.
struct TracedDetector {
    inner: Box<dyn Component>,
    stamp: Arc<Mutex<Option<TimePoint>>>,
}

impl Component for TracedDetector {
    fn prepare(&mut self, mut ctx: ComponentContext) -> Result<(), ModuleError> {
        let who = ctx.descriptor.id.to_string();
        for attached in &mut ctx.links {
            let wrap = |link: &Arc<dyn DataLink>| -> Arc<dyn DataLink> { Arc::new(TracedLink { inner: link.clone(), who: who.clone(), stamp: self.stamp.clone() }) };
            attached.endpoint = match &attached.endpoint {
                Endpoint::StreamIn(link) => Endpoint::StreamIn(wrap(link)),
                Endpoint::StreamOut(link) => Endpoint::StreamOut(wrap(link)),
                other => other.clone(),
            };
        }
        self.inner.prepare(ctx)
    }
    fn step(&mut self, until: TimePoint, params: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        *self.stamp.lock().unwrap() = Some(until);
        self.inner.step(until, params, out)
    }
    fn cleanup(&mut self) {
        self.inner.cleanup()
    }
}

/// `pdu_chain`'s detector and answering component under their own implementation ids and hashes (the Spec names those), traced.
fn traced_chain() -> Vec<Implementation> {
    vec![
        Implementation { id: pdu_chain::DETECT_ID.to_owned(), hash: pdu_chain::detector_hash(), make: || Box::new(TracedDetector { inner: (pdu_chain::detector().make)(), stamp: Arc::default() }) },
        Implementation { id: pdu_chain::ANSWER_ID.to_owned(), hash: pdu_chain::answer_hash(), make: || Box::new(Traced { inner: (pdu_chain::answer().make)(), who: String::new() }) },
    ]
}

// ---- the carrier ----

/// The FakeDevice's Mini Reactive Radio with the responder rewritten into the chain: the radio sends a PING of class `class` at each of `pings` (transmit samples, in order), the Run ends at transmit sample
/// `end`, and the detector and the answering component respond with the class's PONG.
fn chained(temp: &rig::TempDir, pings: &[(i64, usize)], end: i64) -> Carrier {
    let mut c = carrier(temp, "send_asap_and_flag", FAKE_TURNAROUND_NS);
    // The carrier's own PONG (a tone of the same id as the class-0 PONG below, another content) is not used by the chain: drop it so that each input is one name and one content (KC-9).
    let own = c.spec["inputs"].as_array().unwrap().iter().find(|input| input["id"] == "pong").expect("the carrier's PONG input").clone();
    c.spec["inputs"].as_array_mut().unwrap().retain(|input| input["id"] != "pong");
    c.inputs.remove(&serde_json::from_value::<InputRef>(own).unwrap().hash);
    let pong = |class: usize, id: &str| -> (Vec<u8>, InputRef) {
        let (bytes, mut reference) = experiments::waveform_of(&vec![(0.0_f32, PONG_AMPLITUDES[class]); PONG_LENGTHS[class]]);
        reference.id = Ident::parse(id).unwrap();
        (bytes, reference)
    };
    let ((bytes0, pong0), (bytes1, pong1)) = (pong(0, "pong"), pong(1, "pong1"));
    c.inputs.insert(pong0.hash.clone(), bytes0);
    c.inputs.insert(pong1.hash.clone(), bytes1);
    // One schedule entry per PING, each its own waveform (two amplitudes are two inputs of two names, KC-9).
    let template = c.spec["schedule"].as_array().unwrap().iter().find(|entry| entry["action"]["kind"] == "tx_burst").unwrap().clone();
    c.spec["schedule"].as_array_mut().unwrap().retain(|entry| entry["action"]["kind"] != "tx_burst");
    for (at, class) in pings {
        let (bytes, mut ping) = experiments::waveform_of(&vec![PING_LEVELS[*class]; PING_SAMPLES]);
        ping.id = Ident::parse(&format!("ping{class}")).unwrap();
        let mut entry = template.clone();
        entry["at"]["offset_ticks"] = serde_json::json!(at);
        entry["action"]["waveform"] = serde_json::to_value(&ping).unwrap();
        c.spec["schedule"].as_array_mut().unwrap().push(entry);
        c.inputs.insert(ping.hash.clone(), bytes);
    }
    extend(&mut c, end);
    pdu_chain::chain(&mut c.spec, &mut c.profile, [&pong0, &pong1], CLASS_THRESHOLD, None);
    c
}

/// The class's PONG waveform's content hash: what an Action that carries that class's answer names.
fn pong_hash(class: usize) -> ezsdr_kernel::hash::ContentHash {
    experiments::waveform_of(&vec![(0.0_f32, PONG_AMPLITUDES[class]); PONG_LENGTHS[class]]).1.hash
}

/// The deadline the answering component is specified to ask for (`pdu_chain::Answer`: the PDU's instant plus the turnaround, in the PDU's own domain): the receive SampleClock's, whatever tick number another domain would give.
fn deadline(manifest: &ezsdr_kernel::manifest::Manifest, onset: i64) -> TimePoint {
    TimePoint::new(rx_domain(manifest), pong_expectation(onset, FAKE_TURNAROUND_NS, RATE_HZ as i64))
}

/// The Actions the components submitted, in order, each as `{:?}` writes it (`describe` shortens the length and drops the deadline's clock domain), are exactly the answers `answers` lists as `(class, onset)`:
/// each names that class's PONG by its content hash and carries the deadline of `deadline` as a whole TimePoint, domain and ticks, and each was admitted (`-> Ok`, and an `ack` entry in the trace, no
/// `COMPONENT_ACTION_REFUSED` delivered). A refused submission is counted here on purpose (it then fails the `-> Ok(` check), unlike `submitted`.
fn assert_answers(manifest: &ezsdr_kernel::manifest::Manifest, log: &Log, answers: &[(usize, i64)]) {
    let full: Vec<String> = log.lock().unwrap().iter().filter_map(|(seen, text)| if let Seen::Submitted(..) = seen { Some(text.clone()) } else { None }).collect();
    assert_eq!(full.len(), answers.len(), "{full:#?}");
    for (text, (class, onset)) in full.iter().zip(answers) {
        assert!(text.contains(&format!("{:?}", pong_hash(*class))), "the Action does not name the class-{class} PONG's content {}: {text}", pong_hash(*class));
        let at = format!("at: {:?}", AbsoluteDeadline::new(deadline(manifest, *onset)));
        assert!(text.contains(&at), "the Action's deadline is not {at}: {text}");
        assert!(text.contains(" -> Ok("), "the Action was not admitted: {text}");
    }
    assert_eq!(trace().iter().filter(|e| acknowledged(e)).count(), answers.len(), "an acknowledgment for each submitted Action");
    assert!(support::delivered_of(manifest, EventKind::COMPONENT_ACTION_REFUSED).is_empty(), "a submitted Action was refused");
}

/// The answering component's reply to a PING received from sample `onset` and of class `class`, as the recording Executor writes it: the class's PONG at the onset plus the turnaround.
fn answer(class: usize, onset: i64) -> String {
    format!("tx radio/tx/s0 {}smp @{}", PONG_LENGTHS[class], pong_expectation(onset, FAKE_TURNAROUND_NS, RATE_HZ as i64))
}

/// The `pdu` entry the detector wrote for a PDU `[class, seq]` of the PING received from sample `onset`.
fn published(manifest: &ezsdr_kernel::manifest::Manifest, class: usize, seq: u8, onset: i64) -> String {
    format!("{:?} @{onset} in {:?}", Some(vec![class as u8, seq]), rx_domain(manifest))
}

// ---- T5a ----

#[test]
fn uhd_d1_a_pdu_responder_submits_the_answer_each_ping_asks_for() {
    let _trace = trace_lock();
    let temp = rig::TempDir::new("uhd-d1-answers");
    // Two PINGs, class 0 then class 1, far enough apart that the PONGs do not overlap each other or the PINGs.
    let c = chained(&temp, &[(PING_AT, 0), (SECOND_PING, 1)], END_A);
    let (executor, log) = recording(traced_chain());
    let manifest = run_with(&c, executor);

    // Where each PING really began: the capture's rising edges (the capture is gap-free, so an index is a time). Nothing of the chain is in this reading.
    let onset = onsets(&manifest);
    assert_eq!(onset.len(), 2, "onsets {onset:?}");
    // The PDUs the detector published: one per PING, in order, `[class, seq]` at the PING's onset, on the receive SampleClock.
    let all = trace();
    let pdus: Vec<&str> = all.iter().filter(|e| e.who == "detect" && e.kind == "pdu").map(|e| e.what.as_str()).collect();
    assert_eq!(pdus, vec![published(&manifest, 0, 0, onset[0]), published(&manifest, 1, 1, onset[1])], "{all:#?}");
    // What the answering component decided, at the Executor's boundary and whatever the radio then did with it: exactly two answers, the class-0 PONG at the first onset plus the turnaround and the class-1 PONG at the
    // second onset plus the turnaround. An answer dated from the schedule, from a block's start or from the wrong class differs here.
    assert_eq!(submitted(&log), vec![answer(0, onset[0]), answer(1, onset[1])]);
    assert_answers(&manifest, &log, &[(0, onset[0]), (1, onset[1])]);
    // The radio booked the two PINGs and one burst per answer, of the answer's length. Where it booked the answers is not asserted: the manual clock does not wait for the Kernel's data thread (a non-participant,
    // host.rs M6), so under load a correct answer can reach the Provider late and be moved (`send_asap_and_flag`); the answering component's verdict is the Action above.
    assert_eq!(bursts(&manifest).len(), 4, "{:?}", bursts(&manifest));
    for class in [0, 1] {
        assert_eq!(of_length(&manifest, PONG_LENGTHS[class]).len(), 1, "{:?}", bursts(&manifest));
    }
}

// ---- T5b ----

/// The release: the Kernel's `submit` returned `Ok` for the answering component's `tx` Action (`Submitting`'s `ack` entry). It acknowledges the admission and the queue push, not a Provider's booking.
fn acknowledged(entry: &Entry) -> bool {
    entry.who == "executor-out" && entry.kind == "ack" && entry.what.starts_with("tx ")
}

/// One Run of one PING of class `class`, with the device's clock held at `HOLD` until the answering component's reply is acknowledged: whatever the detector and the answering component do about the PING's block, they do without device time
/// past the hold (`HOLD`'s comment says what that does and does not prove).
fn decides_with_the_clock_held(class: usize) {
    let _trace = trace_lock();
    let temp = rig::TempDir::new(&format!("uhd-d1-held-{class}"));
    let c = chained(&temp, &[(PING_AT, class)], stop_at(FAKE_TURNAROUND_NS));
    let (executor, log) = recording(traced_chain());
    let (manifest, held, held_at) = run_holding(&c, executor, HOLD, acknowledged);
    let all = trace();
    let position = |who: &str, kind: &str| -> Vec<usize> { all.iter().enumerate().filter(|(_, e)| e.who == who && e.kind == kind).map(|(k, _)| k).collect() };
    let (blocks, pdus, pushes, acks) = (position("detect", "block"), position("detect", "pdu"), position("answer", "push"), position("executor-out", "ack"));
    if !held {
        // An expiry cannot tell a hop that needs device time from a stalled executor or a stalled submission, so it is no verdict on the hop: it is infrastructure, with the evidence there is. The trace is read after
        // the helper gave up and the Run went on, so its counts say what happened by the end, not what was there at the expiry.
        let why = format!(
            "the answering component's reply was not acknowledged within 10 s of real time while the device's clock was held at root tick {held_at}; evidence in the trace once the Run had ended: {} receive blocks taken by the detector, {} PDUs published, {} pushes, {} acknowledgments",
            blocks.len(),
            pdus.len(),
            pushes.len(),
            acks.len()
        );
        ping_pong::watchdog::infra::infra(&why);
        panic!("EZSDR-INFRA: {why}");
    }

    // The PING's onset, read from the capture, and what the chain made of it.
    let onset = onsets(&manifest);
    assert_eq!(onset.len(), 1, "onsets {onset:?}");
    let block = all.iter().position(|e| e.who == "detect" && e.kind == "block" && e.until.is_some_and(|t| ticks(t) == BLOCK)).expect("the detector took the block that holds the PING");
    assert_eq!(all[block].what, "2000", "the block that holds the onset {onset:?}");
    assert!((BLOCK..BLOCK + 2_000).contains(&onset[0]), "the onset {onset:?} is not in the block at {BLOCK}: the fixture moved");
    assert_eq!((pdus.len(), pushes.len(), acks.len()), (1, 1, 1), "{all:#?}");
    assert_eq!(all[pdus[0]].what, published(&manifest, class, 0, onset[0]));

    // The decision was made with the clock held: the step that published the PDU and the step that pushed the answer are stamped no later than the hold (the instant `run_holding` held at), and the acknowledgment
    // came after the push, the push after the PDU and the PDU after the block (the order of the trace, whatever the stamps).
    let hold = i128::from(held_at) + HOLD_SLACK_TICKS;
    let stamp = |k: usize| i128::from(ticks(all[k].until.expect("a stamped entry")));
    assert!(stamp(pdus[0]) <= hold, "the PDU was published by a step stamped {} after the hold {hold}", stamp(pdus[0]));
    assert!(stamp(pushes[0]) <= hold, "the answering component pushed in a step stamped {} after the hold {hold}", stamp(pushes[0]));
    assert!(block < pdus[0] && pdus[0] < pushes[0] && pushes[0] < acks[0], "block {block}, PDU {}, push {}, acknowledgment {}", pdus[0], pushes[0], acks[0]);

    // What was acknowledged is the class's PONG at the onset plus the turnaround, and it is the Action the answering component pushed and the only one it submitted.
    let expected = answer(class, onset[0]);
    assert_eq!((all[pushes[0]].what.as_str(), all[acks[0]].what.as_str()), (expected.as_str(), expected.as_str()));
    assert_eq!(submitted(&log), vec![expected]);
    assert_answers(&manifest, &log, &[(class, onset[0])]);

    // After the release the Run completed (`run_holding` checked), the radio booked one burst of that length and the capture holds that class's PONG at its place: the loopback returns the transmitted samples
    // (as `D(Q(x))`, below), so the other class's amplitude, or none, is a wrong answer.
    let records = of_length(&manifest, PONG_LENGTHS[class]);
    assert_eq!((records.len(), bursts(&manifest).len()), (1, 2), "{:?}", bursts(&manifest));
    // The booking's place is not the verdict (the Action above is: the hold ends at the Kernel's acknowledgment, before the Provider books); the capture is read where the burst was actually booked.
    let first = artifact(&manifest, "rec", 0).continuity[0].first;
    let offset = (root_ticks(&manifest, records[0].target) - root_ticks(&manifest, first)) / i128::from(ROOT_TICKS_PER_SAMPLE);
    let place = usize::try_from(offset).unwrap_or_else(|_| panic!("the PONG was booked {offset} samples before the capture's first sample")) + FAKE_DELAY_SAMPLES as usize;
    let samples = rig::read_capture(artifact(&manifest, "rec", 0), 1).remove(0);
    // The loopback returns what was transmitted as `D(Q(x))`: the power the capture holds is that of the quantized amplitude.
    let want = f64::from(ezsdr_radio_uhd::device::cf32_from_iq(ezsdr_radio_uhd::device::iq_from_cf32([0.0, PONG_AMPLITUDES[class]]))[1]).powi(2);
    // The whole interval checked below is in the capture: an interval past its end would be an empty loop and pass without a sample examined. The capture is gap-free (`onsets`), so a short one means the PONG
    // was booked past its end: a wrong answer, not lost evidence.
    assert!(
        samples.len() >= place + PONG_LENGTHS[class] - 8,
        "the PONG was booked past the capture's end: {} samples, the checked interval {}..{}",
        samples.len(),
        place + 8,
        place + PONG_LENGTHS[class] - 8
    );
    for (k, sample) in samples.iter().enumerate().take(place + PONG_LENGTHS[class] - 8).skip(place + 8) {
        let power = f64::from(sample.0).powi(2) + f64::from(sample.1).powi(2);
        assert!((power - want).abs() < 1e-4, "capture sample {k} (the burst's place is {place}..{}): power {power}, the class-{class} PONG's is {want}", place + PONG_LENGTHS[class]);
    }
}

#[test]
fn uhd_d1_the_pdu_hop_decides_with_the_device_clock_held_class_0() {
    decides_with_the_clock_held(0);
}

#[test]
fn uhd_d1_the_pdu_hop_decides_with_the_device_clock_held_class_1() {
    decides_with_the_clock_held(1);
}
