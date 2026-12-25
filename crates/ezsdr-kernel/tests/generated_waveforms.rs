//! Phase 10 stage E, S1: a waveform a component generates (RS-44b, RS-44c, SB-19a). The Kernel rig, Simulation class:
//! a Spec Run with a stepped Provider, whose Run the test steps and whose Module-origin submitter the test holds.

mod support;

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration as Wall;

use ezsdr_kernel::coordinator::{GENERATED_IN_FLIGHT_BYTES, GeneratedLimits, RunHandle, connect_session_spec, start_probe, start_spec_run};
use ezsdr_kernel::event::{Action, ActionId, WaveformRef};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::module_api::{ActionSubmitter, GeneratedWaveform};
use ezsdr_kernel::run::{Lease, StopCause, Termination};
use ezsdr_kernel::spec::{ExperimentSpec, Ident, SpecError};
use ezsdr_kernel::time::{AbsoluteDeadline, TimePoint};
use support::generated::{Rig, docs, input_ref, rig, tx_burst, wave};
use support::start_window::{OpenOnDrop, gate, infra, open, start_on_worker};
use support::{FinishChecked, Probe, ProbeExecutor, SteppedProvider, TestProvider};

// ---------------------------------------------------------------- the rig

/// The Run, the Module-origin submitter the Executor shared, and the probes.
struct GenRun {
    run: RunHandle,
    submitter: Arc<dyn ActionSubmitter>,
    probe: Probe,
    start: start_probe::Probe,
    root: ClockDomainId,
}

impl GenRun {
    fn in_flight(&self) -> u64 {
        self.start.read().expect("the Run is alive").generated_in_flight
    }

    fn advance(&mut self, ticks: i64) {
        self.run.advance_to(TimePoint::new(self.root, ticks)).expect("the Run advances");
    }

    fn burst(&self, at: i64, waveform: &GeneratedWaveform) -> Result<ActionId, Vec<ezsdr_kernel::binding::Violation>> {
        self.submitter.submit_generated(tx_burst(self.root, "radio/tx", at, waveform.reference()), waveform.clone())
    }
}

/// A started Run whose Provider declares `radio/tx` with a transmit clock, the in-flight bound at `limit` bytes, the policy `mode`, and one stored input.
fn start(mode: &str, limit: u64, provider: impl FnOnce(SteppedProvider) -> SteppedProvider) -> GenRun {
    start_with(mode, limit, true, provider, None)
}

fn start_with(mode: &str, limit: u64, with_clock: bool, provider: impl FnOnce(SteppedProvider) -> SteppedProvider, second: Option<SteppedProvider>) -> GenRun {
    let (mut spec, profile) = docs(mode, second.is_some());
    let (bytes, reference) = input_ref();
    spec["inputs"] = serde_json::to_value([&reference]).unwrap();
    let probe = Probe::new();
    let Rig { root, mut assembly } = rig();
    assembly.inputs.insert(reference.hash.clone().unwrap(), bytes);
    assembly.set_generated_limits(GeneratedLimits { in_flight_bytes: limit, ..GeneratedLimits::default() });
    let mut radio = SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1);
    if with_clock {
        radio = radio.registering_at_arm("radio/tx");
    }
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider(radio)));
    if let Some(second) = second {
        assembly.providers.insert(Ident::parse("radio2").unwrap(), Box::new(second.declaring("radio2/tx", 1, 1).registering_at_arm("radio2/tx")));
    }
    let slot: support::start_window::SubmitterSlot = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let probe_slot: support::start_window::ProbeSlot = Arc::new(Mutex::new(None));
    let hook_slot = probe_slot.clone();
    let started = start_on_worker(
        &probe,
        move |point, p| {
            if point == start_probe::Point::Entered {
                *hook_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.clone());
            }
        },
        move || start_spec_run(&spec, &profile, assembly),
    );
    let run = started.finish();
    let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
    let start = probe_slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the start probe was installed");
    GenRun { run, submitter, probe, start, root }
}

type Submitted = Result<ActionId, Vec<ezsdr_kernel::binding::Violation>>;

fn violation_of(result: Submitted) -> (String, String) {
    let violations = result.expect_err("the submission is refused");
    assert_eq!(violations.len(), 1, "{violations:?}");
    (violations[0].check.to_string(), violations[0].reason.clone())
}

fn input_burst(rig: &GenRun) -> Action {
    tx_burst(rig.root, "radio/tx", 10, input_ref().1.into())
}

// ---------------------------------------------------------------- RS-44b

#[test]
fn rs_44b_the_kernel_constants_are_the_decided_values() {
    assert_eq!(GENERATED_IN_FLIGHT_BYTES, 1 << 30);
    assert_eq!(GeneratedLimits::default().in_flight_bytes, 1 << 30);
}

#[test]
fn rs_44b_the_kernel_sets_the_size_and_dispatches_the_bytes() {
    // Limit 80 bytes. An input burst counts nothing; G1 fills the bound; G2 is refused; the Provider's `recv` takes G1 and HOLDS it un-booked:
    // the budget is back before the Provider books, so G2 is admitted then.
    let (popped_tx, popped_rx) = mpsc::channel();
    let hold = gate();
    let _release = OpenOnDrop(hold.clone());
    let mut g = start("count", 80, |p| p.holding_after_pop(popped_tx, hold.clone()));
    g.submitter.submit(input_burst(&g)).expect("an input burst is admitted");
    assert_eq!(g.in_flight(), 0, "an input burst's bytes are not generated bytes");
    let (g1, g2) = (wave(80, 7), wave(8, 9));
    g.burst(10, &g1).expect("G1 fills the bound");
    assert_eq!(g.in_flight(), 80);
    let (check, reason) = violation_of(g.burst(10, &g2));
    assert_eq!(check, "ezsdr.generated");
    assert_eq!(reason, "RS-44b: 80 bytes of generated waveforms are not yet taken by their Providers; 8 more exceed 80");
    assert_eq!(g.in_flight(), 80, "a refused burst raises nothing");
    let (submitter, root, start_reading) = (g.submitter.clone(), g.root, g.start.clone());
    let stepping = std::thread::spawn(move || {
        g.advance(100);
        g
    });
    popped_rx.recv_timeout(Wall::from_secs(10)).unwrap_or_else(|_| panic!("{}", infra("the Provider did not take G1 within 10 s")));
    // The Provider holds G1 un-booked: the count fell at `recv`, not at booking or at the next `recv`.
    assert_eq!(start_reading.read().expect("the Run is alive").generated_in_flight, 0);
    assert_eq!(stepping_reading(&submitter, root, &g2), Ok(()), "G2 is admitted while the Provider holds G1: the budget was returned at the pop");
    open(&hold);
    let mut g = stepping.join().expect("the stepping thread does not panic");
    g.advance(200);
    assert_eq!(
        g.probe.with_prefix("p:burst_generated:"),
        vec!["p:burst_generated:80:none:0707070707070707".to_owned(), "p:burst_generated:8:none:0909090909090909".to_owned()],
        "the Provider saw the submitted bytes, and a reference the Kernel wrote (size, no hash under `count`)"
    );
    assert_eq!(g.in_flight(), 0);
    let manifest = g.run.finish_checked();
    assert_eq!(manifest.generated_waveforms.admitted, 2, "G1 and G2's second submission; the input burst is no generated burst");
}

/// Admits `waveform` through `submitter` while the Run's Provider holds a burst.
fn stepping_reading(submitter: &Arc<dyn ActionSubmitter>, root: ClockDomainId, waveform: &GeneratedWaveform) -> Result<(), String> {
    submitter.submit_generated(tx_burst(root, "radio/tx", 10, waveform.reference()), waveform.clone()).map(|_| ()).map_err(|v| format!("{v:?}"))
}

#[test]
fn rs_44b_a_pop_lowers_the_count_by_what_it_took() {
    // Two bursts of 40 and 24 queued at one Provider, which pops the first and holds: the second is still queued, so the count reads 24 (a reset at the pop reads 0, a release at the
    // end of the step reads 64).
    let (popped_tx, popped_rx) = mpsc::channel();
    let hold = gate();
    let _release = OpenOnDrop(hold.clone());
    let mut g = start("count", 1 << 20, |p| p.holding_after_pop(popped_tx, hold.clone()));
    g.burst(10, &wave(40, 1)).expect("admitted");
    g.burst(10, &wave(24, 2)).expect("admitted");
    assert_eq!(g.in_flight(), 64);
    let start_reading = g.start.clone();
    let stepping = std::thread::spawn(move || {
        g.advance(100);
        g
    });
    popped_rx.recv_timeout(Wall::from_secs(10)).unwrap_or_else(|_| panic!("{}", infra("the Provider did not take the first burst within 10 s")));
    assert_eq!(start_reading.read().expect("the Run is alive").generated_in_flight, 24, "only the popped burst's bytes left the count");
    open(&hold);
    let g = stepping.join().expect("the stepping thread does not panic");
    assert_eq!(g.in_flight(), 0);
    g.run.finish_checked();
}

#[test]
fn rs_44b_a_burst_refused_for_its_target_counts_nothing() {
    // A Provider that declares `radio/tx` and registers no transmit clock: step 7 refuses the target, so nothing was counted or consumed.
    let g = start_with("count", 1 << 20, false, |p| p, None);
    let (check, reason) = violation_of(g.burst(10, &wave(80, 1)));
    assert_eq!(check, "ezsdr.target");
    assert!(reason.ends_with("has no running transmit SampleClock"), "{reason}");
    assert_eq!(g.in_flight(), 0);
    let next = g.submitter.submit(Action::SetTimer { target: support::target("radio"), at: AbsoluteDeadline::new(TimePoint::new(g.root, 20)), token: 1 }).expect("a timer is admitted");
    assert_eq!(next, ActionId(1), "the refused burst consumed no id");
    assert_eq!(g.run.finish_checked().generated_waveforms.admitted, 0);
}

#[test]
fn rs_44b_past_the_bound_a_burst_is_refused_until_a_provider_takes_one() {
    // Limit 100, two Providers, nothing stepped: the count is Run-wide, not per queue.
    let probe_q = Probe::new();
    let mut g = start_with("count", 100, true, |p| p, Some(SteppedProvider::new("q", TestProvider::new("radio2", 2), &probe_q)));
    let to = |g: &GenRun, target: &str, w: &GeneratedWaveform| g.submitter.submit_generated(tx_burst(g.root, target, 10, w.reference()), w.clone());
    let w = wave(40, 1);
    to(&g, "radio/tx", &w).expect("40 in flight");
    to(&g, "radio2/tx", &w).expect("80 in flight, across both queues");
    let (check, reason) = violation_of(to(&g, "radio/tx", &w));
    assert_eq!(check, "ezsdr.generated");
    assert_eq!(reason, "RS-44b: 80 bytes of generated waveforms are not yet taken by their Providers; 40 more exceed 100");
    assert_eq!(g.in_flight(), 80);
    // The Run steps both Providers, so both take theirs and the count is 0 (a pop lowering by what it took, against a reset, is told apart by
    // `rs_44b_a_pop_lowers_the_count_by_what_it_took`); then the same waveform pushed three times counts three times.
    g.advance(100);
    assert_eq!(g.in_flight(), 0, "both Providers took theirs");
    for _ in 0..2 {
        to(&g, "radio/tx", &w).expect("40 each time");
    }
    assert_eq!(g.in_flight(), 80, "one waveform pushed twice counts twice");
    assert!(to(&g, "radio/tx", &w).is_err(), "and a third push of the same waveform does not fit");
    let manifest = g.run.finish_checked();
    assert_eq!(manifest.generated_waveforms.admitted, 4, "only admitted pushes are counted");
}

#[test]
fn rs_44b_a_waveform_exactly_the_bound_is_admitted() {
    let g = start("count", 100, |p| p);
    g.burst(10, &wave(100, 1)).expect("100 bytes at a bound of 100 and nothing in flight");
    assert_eq!(g.in_flight(), 100);
    let g2 = start("count", 100, |p| p);
    g2.burst(10, &wave(96, 1)).expect("96");
    assert!(g2.burst(10, &wave(8, 1)).is_err(), "96 + 8 > 100");
    g.run.finish_checked();
    g2.run.finish_checked();
}

#[test]
fn rs_44b_a_waveform_larger_than_the_bound_is_refused() {
    let g = start("count", 100, |p| p);
    let (check, _) = violation_of(g.burst(10, &wave(104, 1)));
    assert_eq!(check, "ezsdr.generated");
    assert_eq!(g.in_flight(), 0);
    g.burst(10, &wave(100, 1)).expect("the same Run then admits a waveform that fits");
    g.run.finish_checked();
}

#[test]
fn rs_44b_the_kernel_admits_an_empty_waveform() {
    // The Kernel never reads sample values nor judges a length against a stream: an empty waveform counts nothing and reaches the Provider;
    // RM-13's refusal of it is the Provider's (`mr_32_a_burst_reads_a_generated_waveform_from_the_dispatched`, the Mock's).
    let g = start("count", 100, |p| p);
    g.burst(10, &GeneratedWaveform::new(Vec::<u8>::new())).expect("admitted: the Provider refuses an empty waveform at receipt");
    assert_eq!(g.in_flight(), 0);
    assert_eq!(g.run.finish_checked().generated_waveforms.admitted, 1);
}

#[test]
fn rs_44b_a_generated_waveform_without_its_bytes_is_refused() {
    let g = start("count", 1 << 20, |p| p);
    let reference = wave(80, 1).reference();
    let (check, reason) = violation_of(g.submitter.submit(tx_burst(g.root, "radio/tx", 10, reference)));
    assert_eq!((check.as_str(), reason.as_str()), ("ezsdr.input", "RS-44b: a generated waveform is submitted with its bytes"));
    assert_eq!(g.in_flight(), 0);
    g.run.finish_checked();
}

#[test]
fn rs_44b_bytes_with_another_action_are_refused() {
    let g = start("count", 1 << 20, |p| p);
    let timer = Action::SetTimer { target: support::target("radio"), at: AbsoluteDeadline::new(TimePoint::new(g.root, 20)), token: 1 };
    let (check, reason) = violation_of(g.submitter.submit_generated(timer, wave(80, 1)));
    assert_eq!((check.as_str(), reason.as_str()), ("ezsdr.input", "RS-44b: only a TxBurst whose waveform is generated carries bytes"));
    // An input burst with bytes: the same refusal.
    let (check, reason) = violation_of(g.submitter.submit_generated(input_burst(&g), wave(80, 1)));
    assert_eq!((check.as_str(), reason.as_str()), ("ezsdr.input", "RS-44b: only a TxBurst whose waveform is generated carries bytes"));
    assert_eq!(
        g.submitter.submit(Action::SetTimer { target: support::target("radio"), at: AbsoluteDeadline::new(TimePoint::new(g.root, 20)), token: 2 }),
        Ok(ActionId(1)),
        "the refused timer was not admitted: it took no id"
    );
    assert_eq!(g.in_flight(), 0, "a refused burst raised nothing");
    assert_eq!(g.run.finish_checked().generated_waveforms.admitted, 0);
}

#[test]
fn rs_44b_bytes_with_abort_are_refused_and_the_run_stays_running() {
    let g = start("count", 1 << 20, |p| p);
    let abort = || Action::Abort { cause: StopCause::Abort { message: "test".to_owned() } };
    let (check, reason) = violation_of(g.submitter.submit_generated(abort(), wave(80, 1)));
    assert_eq!((check.as_str(), reason.as_str()), ("ezsdr.input", "RS-44b: only a TxBurst whose waveform is generated carries bytes"));
    assert!(!g.start.read().unwrap().end_requested, "the Abort path was not taken");
    assert_eq!(g.in_flight(), 0, "a refused Abort raised nothing");
    assert!(matches!(g.run.state(), ezsdr_kernel::run::RunState::Running {}), "{:?}", g.run.state());
    // The control: a plain Abort does end the Run, and it takes the next id, so the refusal took none.
    assert_eq!(g.submitter.submit(abort()), Ok(ActionId(1)));
    assert!(g.start.read().unwrap().end_requested, "the Abort path is alive");
    g.run.finish_checked();
}

#[test]
fn rs_44b_the_default_submit_generated_refuses() {
    struct PlainOnly;
    impl ActionSubmitter for PlainOnly {
        fn submit(&self, _: Action) -> Result<ActionId, Vec<ezsdr_kernel::binding::Violation>> {
            Ok(ActionId(1))
        }
    }
    let root = ClockDomainId::HOST_MONOTONIC;
    let (check, reason) = violation_of(PlainOnly.submit_generated(tx_burst(root, "radio/tx", 10, wave(8, 1).reference()), wave(8, 1)));
    assert_eq!((check.as_str(), reason.as_str()), ("ezsdr.input", "MA-14a: this submitter takes no generated waveform"));
}

#[test]
fn rs_44b_the_bytes_rows_have_their_place_in_step_7() {
    // Row 1 (a generated burst without its bytes) comes after step 7's own refusals: at a target with no running clock the refusal is the target's (`ezsdr.target`);
    // at a valid target it is the bytes row's. Row 2 (bytes with another Action) is step 7's first: with the same bytes at that target, an input burst is refused `ezsdr.input`.
    let no_clock = start_with("count", 1 << 20, false, |p| p, None);
    let (check, _) = violation_of(no_clock.submitter.submit(tx_burst(no_clock.root, "radio/tx", 10, wave(80, 1).reference())));
    assert_eq!(check, "ezsdr.target");
    let (check, reason) = violation_of(no_clock.submitter.submit_generated(input_burst(&no_clock), wave(80, 1)));
    assert_eq!((check.as_str(), reason.as_str()), ("ezsdr.input", "RS-44b: only a TxBurst whose waveform is generated carries bytes"));
    let valid = start("count", 1 << 20, |p| p);
    let (check, _) = violation_of(valid.submitter.submit(tx_burst(valid.root, "radio/tx", 10, wave(80, 1).reference())));
    assert_eq!(check, "ezsdr.input");
    no_clock.run.finish_checked();
    valid.run.finish_checked();
}

#[test]
fn rs_44b_what_the_submitter_wrote_in_a_generated_waveform_is_never_read() {
    for (mode, expected_hash) in [("count", None), ("hash", Some(ContentHash::of_bytes(&[5u8; 80])))] {
        let mut g = start(mode, 1 << 20, |p| p);
        // A reference with a wrong size and a wrong hash: neither is read, and a mismatch is not a refusal.
        let lie = WaveformRef::Generated { size_bytes: 7, hash: Some(ContentHash::of_bytes(b"wrong")) };
        g.submitter.submit_generated(tx_burst(g.root, "radio/tx", 10, lie), wave(80, 5)).expect("a mismatched reference is admitted");
        g.advance(100);
        let want = format!("p:burst_generated:80:{}:0505050505050505", expected_hash.as_ref().map_or("none", |hash| hash.as_str()));
        assert_eq!(g.probe.with_prefix("p:burst_generated:"), vec![want], "{mode}");
        g.run.finish_checked();
    }
}

// ---------------------------------------------------------------- RS-44c

#[test]
fn rs_44c_count_hashes_nothing() {
    let mut g = start("count", 1 << 20, |p| p);
    let w = wave(80, 4);
    for at in [10, 11, 12] {
        g.burst(at, &w).expect("admitted");
    }
    g.advance(100);
    assert_eq!(w.hash_computations(), 0, "`count` hashes nothing");
    assert_eq!(g.probe.with_prefix("p:burst_generated:").len(), 3);
    assert!(g.probe.with_prefix("p:burst_generated:").iter().all(|line| line.contains(":none:")), "no Action carries a hash under `count`");
    let manifest = g.run.finish_checked();
    let section = &manifest.generated_waveforms;
    assert_eq!((section.admitted, section.not_kept, section.kept.len()), (3, 3, 0), "outside `keep` every burst counts as not kept");
}

#[test]
fn rs_44c_hash_records_each_waveforms_hash_and_hashes_it_once() {
    let mut g = start("hash", 1 << 20, |p| p);
    let (shared, other) = (wave(80, 4), wave(80, 6));
    for i in 0..100 {
        g.burst(10 + i % 10, &shared).expect("admitted");
        if i % 10 == 9 {
            g.advance(100 + i);
        }
    }
    g.burst(10, &other).expect("admitted");
    g.advance(500);
    assert_eq!(shared.hash_computations(), 1, "one hash for 100 pushes of clones of one waveform");
    assert_eq!(other.hash_computations(), 1);
    let want_shared = ContentHash::of_bytes(&[4u8; 80]).as_str().to_owned();
    let lines = g.probe.with_prefix("p:burst_generated:");
    assert_eq!(lines.len(), 101);
    assert_eq!(lines.iter().filter(|line| line.contains(&want_shared)).count(), 100, "every Action of the shared waveform carries its hash");
    let manifest = g.run.finish_checked();
    let section = &manifest.generated_waveforms;
    assert_eq!((section.admitted, section.not_kept), (101, 101), "outside `keep` every burst counts as not kept");
    assert!(section.kept.is_empty());
}

#[test]
fn rs_44c_admitted_minus_not_kept_counts_the_bursts_of_kept_waveforms() {
    // S1 states the `count`/`hash` half: nothing is kept, so `admitted - not_kept` is 0 (the `keep` case is S3's).
    for mode in ["count", "hash"] {
        let g = start(mode, 1 << 20, |p| p);
        g.burst(10, &wave(8, 1)).expect("admitted");
        g.burst(11, &wave(8, 1)).expect("admitted");
        let section = g.run.finish_checked().generated_waveforms;
        assert_eq!(section.admitted - section.not_kept, 0, "{mode}");
    }
}

#[test]
fn rs_44c_no_hash_is_computed_once_dispatch_is_frozen() {
    // From the freeze hook, once `frozen` is set and the queues are cleared (RS-6 step 1): the submission is refused at RS-6 and the waveform was not hashed.
    let g = start("hash", 1 << 20, |p| p);
    let submitter = g.submitter.clone();
    let root = g.root;
    let w = wave(80, 8);
    let seen: Arc<Mutex<Vec<Submitted>>> = Arc::default();
    let counts: Arc<Mutex<Vec<u64>>> = Arc::default();
    let (hook_w, hook_seen, hook_counts, reader) = (w.clone(), seen.clone(), counts.clone(), g.start.clone());
    g.start.on_freeze(move |point, _| {
        if point == start_probe::FreezePoint::Done {
            hook_seen.lock().unwrap_or_else(|e| e.into_inner()).push(submitter.submit_generated(tx_burst(root, "radio/tx", 10, hook_w.reference()), hook_w.clone()));
            hook_counts.lock().unwrap_or_else(|e| e.into_inner()).push(reader.read().expect("the Run is alive").generated_in_flight);
        }
    });
    let manifest = g.run.finish_checked();
    let results = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(!results.is_empty(), "the freeze hook ran");
    for result in results {
        assert_eq!(violation_of(result).0, "ezsdr.dispatch");
    }
    assert_eq!(w.hash_computations(), 0, "no hash is computed once dispatch is frozen");
    assert_eq!(manifest.generated_waveforms.admitted, 0);
    assert!(counts.lock().unwrap_or_else(|e| e.into_inner()).iter().all(|n| *n == 0), "a refused push leaves the count at 0");
}

#[test]
fn rs_44b_bytes_discarded_at_the_freeze_leave_the_count() {
    // The device-paced rig. G1 (40 bytes) is popped and never finished (the Provider takes no second Action); G2 (40 bytes) stays queued. The Provider then loses its device from its thread, so the data
    // thread requests the end (`stop_early`, RS-6 step 1's first performance) and the test's `finish` runs the cleanup's `FreezeDispatch` (the second). At each `Done` the count is
    // exactly 0: G1 left at the pop, G2 by `clear` (an underflowing `u64` would not read 0 after the second performance).
    let probe = Probe::new();
    let loss = gate();
    let _release_loss = OpenOnDrop(loss.clone());
    let (spec, profile) = support::executor_docs();
    let mut assembly = support::provider(support::paced().assembly, "radio", support::ThreadedProvider::new("radio", "radio", &probe).declaring_tx().never_finishing().losing_device_on(loss.clone()));
    let slot: support::start_window::SubmitterSlot = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let probe_slot: support::start_window::ProbeSlot = Arc::new(Mutex::new(None));
    let readings: Arc<Mutex<Vec<u64>>> = Arc::default();
    let (hook_slot, hook_readings, hook_lines) = (probe_slot.clone(), readings.clone(), probe.clone());
    let started = start_on_worker(
        &probe,
        move |point, p| {
            if point == start_probe::Point::Entered {
                *hook_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.clone());
                let (reader, readings, lines) = (p.clone(), hook_readings.clone(), hook_lines.clone());
                p.on_freeze(move |point, _| {
                    if point == start_probe::FreezePoint::Done {
                        readings.lock().unwrap_or_else(|e| e.into_inner()).push(reader.read().expect("the Run is alive").generated_in_flight);
                        lines.record("freeze:Done");
                    }
                });
            }
        },
        move || start_spec_run(&spec, &profile, assembly),
    );
    let run = started.finish();
    let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
    let reader = probe_slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the start probe was installed");
    let in_flight = || reader.read().expect("the Run is alive").generated_in_flight;
    let at = run.start_instant().expect("the Run was armed");
    let (g1, g2) = (wave(40, 1), wave(40, 2));
    let submit = |w: &GeneratedWaveform| submitter.submit_generated(tx_burst(at.domain(), "radio/tx", at.ticks_in(at.domain()).unwrap() + 10_000_000_000, w.reference()), w.clone());
    let _id1 = submit(&g1).expect("G1 is admitted");
    assert!(probe.wait_for("radio:took:TxBurst", Wall::from_secs(10)), "{}", infra("the Provider did not take G1 within 10 s"));
    assert_eq!(in_flight(), 0, "G1 left the count at the pop");
    let id2 = submit(&g2).expect("G2 is admitted while G1 is held");
    assert_eq!(in_flight(), 40, "G2 only");
    open(&loss);
    assert!(probe.wait_until(|lines| lines.iter().any(|line| line == "freeze:Done"), Wall::from_secs(10)), "{}", infra("the data thread's freeze did not reach Done within 10 s"));
    let (manifest_tx, manifest_rx) = mpsc::channel();
    let finisher = std::thread::spawn(move || {
        let _ = manifest_tx.send(run.finish_checked());
    });
    assert!(probe.wait_until(|lines| lines.iter().filter(|line| *line == "freeze:Done").count() >= 2, Wall::from_secs(10)), "{}", infra("the cleanup's freeze did not reach Done within 10 s"));
    let manifest = manifest_rx.recv_timeout(Wall::from_secs(10)).unwrap_or_else(|_| panic!("{}", infra("the Run did not finish within 10 s")));
    finisher.join().expect("the finishing thread does not panic");
    assert_eq!(*readings.lock().unwrap_or_else(|e| e.into_inner()), vec![0, 0], "the count at each freeze's Done");
    assert_eq!(manifest.termination.undelivered, vec![id2], "G2 only: G1 was taken");
    assert_eq!(manifest.generated_waveforms.admitted, 2, "a discarded burst is admitted");
}

// ---------------------------------------------------------------- SB-19a

fn parsed(policies: serde_json::Value) -> Result<ExperimentSpec, SpecError> {
    let mut spec = serde_json::json!({ "version": 1 });
    if !policies.is_null() {
        spec["policies"] = policies;
    }
    ExperimentSpec::from_json(&spec)
}

#[test]
fn sb_19a_absent_is_count_and_the_body_states_it() {
    let absent = parsed(serde_json::Value::Null).expect("parses");
    let count = parsed(serde_json::json!({ "generated_waveforms": "count" })).expect("parses");
    assert_eq!(ContentHash::of(&absent).unwrap(), ContentHash::of(&count).unwrap(), "absent and `count` hash alike (RS-45)");
    // A `policies` object that leaves the member out is the commonest existing Spec: the member's own default applies, not the whole object's.
    for policies in [serde_json::json!({}), serde_json::json!({ "failure": {} })] {
        let partial = parsed(policies.clone()).unwrap_or_else(|e| panic!("{policies} parses: {e:?}"));
        assert_eq!(ContentHash::of(&partial).unwrap(), ContentHash::of(&absent).unwrap(), "{policies}");
        assert_eq!(serde_json::to_value(&partial).unwrap()["policies"]["generated_waveforms"], "count", "{policies}");
    }
    let body = serde_json::to_value(&absent).unwrap();
    assert_eq!(body["policies"]["generated_waveforms"], "count", "the parsed Spec always states the mode");
    let hash = parsed(serde_json::json!({ "generated_waveforms": "hash" })).expect("parses");
    assert_ne!(ContentHash::of(&hash).unwrap(), ContentHash::of(&count).unwrap());
}

#[test]
fn sb_19a_an_unknown_mode_is_refused() {
    let error = parsed(serde_json::json!({ "generated_waveforms": "bogus" })).expect_err("an unknown mode is refused");
    assert!(matches!(error, SpecError::Structural { .. }), "{error:?}");
    assert!(parsed(serde_json::json!({ "generated_waveforms": "keep" })).is_ok(), "`keep` is a mode (RS-44d)");
}

#[test]
fn sb_19a_a_session_spec_sets_the_mode() {
    // A Session whose session_spec sets `hash`: the Manifest's Spec body states it, and a generated burst's Action carries the hash (the mode is in force).
    let probe = Probe::new();
    let Rig { root, mut assembly } = rig();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    let slot: support::start_window::SubmitterSlot = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let (spec, profile) = docs("count", false);
    let fragment = serde_json::json!({ "version": 1, "graph": spec["graph"], "policies": { "generated_waveforms": "hash" } });
    let initial = [(Ident::parse("radio").unwrap(), [(ezsdr_kernel::spec::Key::parse("test.count").unwrap(), ezsdr_kernel::spec::Scalar::Int(2))].into_iter().collect())].into_iter().collect();
    let mut run = connect_session_spec(&profile, &initial, Some(&fragment), assembly, Lease::attached()).expect("the session_spec parses");
    let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
    let w = wave(80, 3);
    submitter.submit_generated(tx_burst(root, "radio/tx", 10, w.reference()), w.clone()).expect("admitted");
    run.advance_to(TimePoint::new(root, 100)).expect("advances");
    let want = format!("p:burst_generated:80:{}:0303030303030303", ContentHash::of_bytes(&[3u8; 80]));
    assert_eq!(probe.with_prefix("p:burst_generated:"), vec![want], "the Session's `hash` is in force");
    let manifest = run.finish_checked();
    assert_eq!(manifest.spec.body["policies"]["generated_waveforms"], "hash");
    assert_eq!(manifest.generated_waveforms.admitted, 1);
    assert!(matches!(manifest.termination.reason, Termination::Stopped { .. }));
}

#[test]
fn sb_19a_a_session_spec_refuses_an_unknown_mode() {
    let fragment = serde_json::json!({ "version": 1, "policies": { "generated_waveforms": "bogus" } });
    let error = ezsdr_kernel::session::SessionSpec::from_json(&fragment).expect_err("an unknown mode is refused");
    assert!(matches!(error, SpecError::Structural { .. }) && format!("{error:?}").contains("bogus"), "{error:?}");
    let (_, profile) = docs("count", false);
    let Rig { assembly, .. } = rig();
    let error = connect_session_spec(&profile, &Default::default(), Some(&fragment), assembly, Lease::attached()).err().expect("connect refuses it too");
    assert!(format!("{error:?}").contains("bogus"), "{error:?}");
}
