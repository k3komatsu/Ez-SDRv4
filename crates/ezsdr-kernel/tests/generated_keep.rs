//! Phase 10 stage E, S3a: `policies.generated_waveforms: keep`, the Kernel's half (RS-44d). The Kernel rig, with a test keeper (no server, no file): the keep record's acceptance, the stepped wait,
//! the release by an end request, step 5's wait and the assembly's close. Every test that can wait puts the waiting side on a helper thread and reads its end from a channel with a 10 s bound whose
//! failure is a plain assertion, so a mutant that blocks fails the test and does not hang it; no sleep is an oracle.

mod support;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::Duration as Wall;

use ezsdr_kernel::binding::Violation;
use ezsdr_kernel::coordinator::lock_record::{self, Held};
use ezsdr_kernel::coordinator::start_probe::{self, KeepWait};
use ezsdr_kernel::coordinator::{
    Assembly, GENERATED_KEEP_BYTES, GENERATED_KEEP_COUNT, GENERATED_KEEP_UNWRITTEN_BYTES, GENERATED_KEEP_WAIT, GeneratedLimits, RunHandle, RunHandleError, connect_session_spec, start_spec_run,
};
use ezsdr_kernel::event::{Action, ActionId, EventSource, Severity};
use ezsdr_kernel::id::{ClockDomainId, IslandId, NodeId};
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::module_api::{ActionSubmitter, GeneratedWaveform};
use ezsdr_kernel::run::{CleanupMode, CleanupStep, Lease, RunState, Stage, StopCause, Termination};
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::time::{AbsoluteDeadline, TimePoint};
use support::generated::{Rig, docs, rig, tx_burst, wave};
use support::keeper::{Mode, TestKeeper};
use support::start_window::{OpenOnDrop, ProbeSlot, SubmitterSlot, gate, open, start_on_worker, wait};
use support::{FinishChecked, Probe, ProbeExecutor, Push, SteppedProvider, TestProvider};

// ---------------------------------------------------------------- the rig

const UNIT: usize = 8;
const BIG: usize = 1 << 20;

/// A waveform of `n` samples, every byte `fill`: the test keeper labels it by `fill`.
fn units(n: usize, fill: u8) -> GeneratedWaveform {
    wave(n * UNIT, fill)
}

/// The keep limits in samples (`UNIT` bytes each); the in-flight bound is out of the way, and the stepped wait's bound (30 s) is above every test's own 10 s hang bound, so only the tests of the bound lower it.
fn limits(keep_unwritten: usize, keep_bytes: usize, count: u64) -> GeneratedLimits {
    GeneratedLimits { in_flight_bytes: 1 << 20, keep_unwritten_bytes: (keep_unwritten * UNIT) as u64, keep_bytes: (keep_bytes * UNIT) as u64, keep_count: count, keep_wait: Wall::from_secs(30) }
}

/// `limits` with the stepped wait's bound lowered to `millis` ms.
fn with_wait(limits: GeneratedLimits, millis: u64) -> GeneratedLimits {
    GeneratedLimits { keep_wait: Wall::from_millis(millis), ..limits }
}

/// What a helper thread or a hook tells the test thread.
#[derive(Debug)]
enum Ev {
    /// The stepped wait is about to park (the hook of `on_generated_wait`).
    Reached,
    /// Step 5's wait is about to park, or ended after parking.
    Parking,
    Returned,
    /// A hand-over began (the hook of `on_hand_over`).
    HandOver,
    /// A setter of the Run's end stored it and is about to tell the keep record (the hook of `on_end_stored`).
    EndStored,
    /// The driver reached `Withdrawal`: its round is over and `settle` (hence cleanup) has not begun.
    BeforeSettle,
    /// A helper's `submit_generated` returned.
    Submitted(&'static str, Result<ActionId, Vec<Violation>>),
    Advanced(Result<(), RunHandleError>),
    Manifest(Box<Manifest>),
}

fn next(events: &Receiver<Ev>) -> Ev {
    events.recv_timeout(Wall::from_secs(10)).unwrap_or_else(|_| panic!("the 10 s bound: no event arrived"))
}

/// The coordinator locks, whether the admission lock was held, and the thread, at each park of the stepped wait.
type Seen = Arc<Mutex<Vec<(Held, Option<bool>, ThreadId)>>>;

struct KeepRun {
    run: RunHandle,
    submitter: Arc<dyn ActionSubmitter>,
    probe: Probe,
    start: start_probe::Probe,
    root: ClockDomainId,
    /// The thread each `submit_from_helper` call ran on, by name.
    helpers: Arc<Mutex<BTreeMap<&'static str, ThreadId>>>,
}

impl KeepRun {
    fn burst(&self, w: &GeneratedWaveform) -> Result<ActionId, Vec<Violation>> {
        self.submitter.submit_generated(tx_burst(self.root, "radio/tx", 10, w.reference()), w.clone())
    }

    /// Submits `w` from a helper thread; its result arrives as `Ev::Submitted(name, …)`.
    fn submit_from_helper(&self, name: &'static str, w: &GeneratedWaveform, events: &Sender<Ev>) {
        let (submitter, root, w, events, helpers) = (self.submitter.clone(), self.root, w.clone(), events.clone(), self.helpers.clone());
        std::thread::spawn(move || {
            helpers.lock().unwrap_or_else(|e| e.into_inner()).insert(name, std::thread::current().id());
            let _ = events.send(Ev::Submitted(name, submitter.submit_generated(tx_burst(root, "radio/tx", 10, w.reference()), w.clone())));
        });
    }
}

fn island_source() -> EventSource {
    EventSource::Island { island: IslandId { node: NodeId::LOCAL, local: 0 } }
}

/// A started Simulation Run under `keep`: the Provider declares `radio/tx` with a transmit clock; `executor` adjusts the Executor; `edit` the Spec.
fn start_with(limits: GeneratedLimits, keeper: Option<&TestKeeper>, edit: impl FnOnce(&mut serde_json::Value), executor: impl FnOnce(ProbeExecutor, ClockDomainId) -> ProbeExecutor) -> KeepRun {
    let (mut spec, profile) = docs("keep", false);
    edit(&mut spec);
    let probe = Probe::new();
    let Rig { root, mut assembly } = rig();
    assembly.set_generated_limits(limits);
    assembly.keeper = keeper.map(TestKeeper::keeper);
    let radio = SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx");
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(radio));
    let slot: SubmitterSlot = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(executor(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone()), root)));
    let probe_slot: ProbeSlot = Arc::new(Mutex::new(None));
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
    if let Some(keeper) = keeper {
        keeper.watch(&start);
    }
    KeepRun { run, submitter, probe, start, root, helpers: Arc::default() }
}

fn start(limits: GeneratedLimits, keeper: &TestKeeper) -> KeepRun {
    start_with(limits, Some(keeper), |_| {}, |executor, _| executor)
}

/// The Run's driver on a helper thread `R`: `advance_to` 100, tell the test, then wait for `finish` and send the Manifest. The test never joins it on a failure path.
fn drive(run: RunHandle, root: ClockDomainId, events: &Sender<Ev>) -> Sender<()> {
    let (finish, finishing) = mpsc::channel::<()>();
    let events = events.clone();
    std::thread::spawn(move || {
        let mut run = run;
        let advanced = run.advance_to(TimePoint::new(root, 100));
        let _ = events.send(Ev::Advanced(advanced));
        if finishing.recv().is_ok() {
            let _ = events.send(Ev::Manifest(Box::new(run.finish_checked())));
        }
    });
    finish
}

/// Hook of the stepped wait: records the coordinator locks, the admission lock's state and its thread, then sends `Reached`. It records before it sends, so a test that reacts to `Reached` never races the record.
fn watch_waits(start: &start_probe::Probe, events: &Sender<Ev>) -> Seen {
    let seen: Seen = Arc::default();
    let (reader, recorded, events) = (start.clone(), seen.clone(), events.clone());
    // The hook holds the keep record's mutex, so it reads nothing that takes another lock (`Probe::read` would).
    start.on_generated_wait(move || {
        recorded.lock().unwrap_or_else(|e| e.into_inner()).push((lock_record::held(), reader.admission_held(), std::thread::current().id()));
        let _ = events.send(Ev::Reached);
    });
    seen
}

fn watch_step_5(start: &start_probe::Probe, events: &Sender<Ev>) {
    let events = events.clone();
    start.on_keep_wait(move |at| {
        let _ = events.send(match at {
            KeepWait::Parking => Ev::Parking,
            KeepWait::Returned => Ev::Returned,
        });
    });
}

/// The next event must be `name`'s submission returning an id.
fn submitted(events: &Receiver<Ev>, name: &str) {
    match next(events) {
        Ev::Submitted(who, Ok(_)) if who == name => {}
        other => panic!("expected {name}'s submission to return an id, got {other:?}"),
    }
}

fn manifest_of(events: &Receiver<Ev>) -> Manifest {
    loop {
        if let Ev::Manifest(manifest) = next(events) {
            return *manifest;
        }
    }
}

fn kept_ids(manifest: &Manifest) -> Vec<String> {
    manifest.generated_waveforms.kept.iter().map(|file| file.id.to_string()).collect()
}

fn kept_uris(manifest: &Manifest) -> Vec<String> {
    manifest.generated_waveforms.kept.iter().map(|file| file.uri.clone()).collect()
}

fn keep_failures(manifest: &Manifest) -> Vec<String> {
    manifest
        .termination
        .cleanup_failures
        .iter()
        .filter(|failure| failure.step == CleanupStep::FinaliseArtifacts && failure.reason.starts_with("RS-44d"))
        .map(|failure| failure.reason.clone())
        .collect()
}

fn is_hash(manifest: &Manifest, n: usize, fill: u8, units: usize) -> bool {
    manifest.generated_waveforms.kept[n].hash == Some(ezsdr_kernel::hash::ContentHash::of_bytes(&vec![fill; units * UNIT]))
}

// ---------------------------------------------------------------- sequences 14 and 15: acceptance

#[test]
fn rs_44d_keep_dedups_and_stops_at_the_count_and_byte_caps() {
    // Seq 14, count cap 2: A, A, B, C, D, A. A and B are kept; C stops keeping; the second and third A are dedup (the last one after the stop: dedup precedes the stop test), so
    // `not_kept` is C and D only; the keeper was offered A and B once each.
    let keeper = TestKeeper::new(Mode::Immediate);
    let g = start(limits(BIG, BIG, 2), &keeper);
    for fill in [1, 1, 2, 3, 4, 1] {
        g.burst(&units(1, fill)).expect("admitted");
    }
    let manifest = g.run.finish_checked();
    assert_eq!(kept_ids(&manifest), ["generated_0", "generated_1"]);
    assert_eq!(kept_uris(&manifest), ["mem:1", "mem:2"]);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (6, 2));
    assert_eq!(keeper.log(), ["offer(1)", "written(1)", "offer(2)", "written(2)"]);
    assert!(manifest.generated_waveforms.kept.iter().all(|file| !file.partial && file.marks.is_empty() && file.continuity.is_empty() && file.kind.as_str() == "ezsdr.generated"));
    assert!(
        manifest.generated_waveforms.kept.iter().all(|file| file.contract.as_ref().map(|contract| contract.as_str()) == Some("ezsdr.stream.cf32")),
        "a kept waveform is in the cf32 layout (RM-13)"
    );
    assert!(is_hash(&manifest, 0, 1, 1) && is_hash(&manifest, 1, 2, 1), "each ref carries its waveform's hash");
    assert_eq!(manifest.generated_waveforms.kept[0].size_bytes, UNIT as u64);

    // Many files: the list is in acceptance order, not hash order.
    let keeper = TestKeeper::new(Mode::Immediate);
    let g = start(limits(BIG, BIG, 4096), &keeper);
    for fill in 1..=8 {
        g.burst(&units(1, fill)).expect("admitted");
    }
    let manifest = g.run.finish_checked();
    assert_eq!(kept_uris(&manifest), (1..=8).map(|fill| format!("mem:{fill}")).collect::<Vec<_>>(), "in acceptance order");

    // The cap pair: A, B at exactly the cap keep both, and C stops.
    let keeper = TestKeeper::new(Mode::Immediate);
    let g = start(limits(BIG, BIG, 2), &keeper);
    for fill in [1, 2, 3] {
        g.burst(&units(1, fill)).expect("admitted");
    }
    let manifest = g.run.finish_checked();
    assert_eq!(kept_uris(&manifest), ["mem:1", "mem:2"], "the cap is reached, not passed");
    assert_eq!(keeper.log().iter().filter(|line| line.starts_with("offer")).count(), 2);

    // Seq 15, byte cap 2 samples. (a) The exact fit with an earlier file still unwritten: A(1) then B(1) are 2 accepted bytes, not over the cap.
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start(limits(BIG, 2, 4096), &keeper);
    g.burst(&units(1, 1)).expect("admitted");
    g.burst(&units(1, 2)).expect("admitted");
    assert_eq!((keeper.next_offered(), keeper.next_offered()), (1, 2));
    keeper.release(1);
    keeper.release(2);
    assert_eq!((keeper.next_answered(), keeper.next_answered()), ((1, true), (2, true)));
    assert_eq!(kept_uris(&g.run.finish_checked()), ["mem:1", "mem:2"], "an exact fit is kept");

    // (b) Charged by what was accepted, not by what was written: A(1) is unwritten, B(2) takes the accepted bytes to 3 > 2 and stops keeping; C(1) would fit and is not kept (a prefix).
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start(limits(BIG, 2, 4096), &keeper);
    for (n, fill) in [(1, 1), (2, 2), (1, 3)] {
        g.burst(&units(n, fill)).expect("admitted");
    }
    assert_eq!(keeper.next_offered(), 1);
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    let manifest = g.run.finish_checked();
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (3, 2));
    assert_eq!(keeper.log(), ["offer(1)", "written(1)"], "B and C were never offered");

    // A waveform larger than the unwritten bound (2 samples) is never kept, even with the disk idle.
    let keeper = TestKeeper::new(Mode::Immediate);
    let g = start(limits(2, BIG, 4096), &keeper);
    g.burst(&units(3, 1)).expect("admitted");
    // The oversize waveform stops keeping for the Run: a later one that would fit is not kept either (a prefix).
    g.burst(&units(1, 2)).expect("admitted");
    let manifest = g.run.finish_checked();
    assert!(manifest.generated_waveforms.kept.is_empty(), "{:?}", manifest.generated_waveforms);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (2, 2));
    assert!(keeper.log().is_empty());
}

#[test]
fn rs_44d_the_kernel_constants_of_keep_are_the_decided_values() {
    assert_eq!((GENERATED_KEEP_UNWRITTEN_BYTES, GENERATED_KEEP_BYTES, GENERATED_KEEP_COUNT), (256 << 20, 4 << 30, 4096));
    let defaults = GeneratedLimits::default();
    assert_eq!((defaults.keep_unwritten_bytes, defaults.keep_bytes, defaults.keep_count), (GENERATED_KEEP_UNWRITTEN_BYTES, GENERATED_KEEP_BYTES, GENERATED_KEEP_COUNT));
}

#[test]
fn rs_44c_admitted_minus_not_kept_counts_the_bursts_of_kept_waveforms_under_keep() {
    // A, A, B kept: the difference is the three bursts of the two kept waveforms.
    let keeper = TestKeeper::new(Mode::Immediate);
    let g = start(limits(BIG, BIG, 4096), &keeper);
    for fill in [1, 1, 2] {
        g.burst(&units(1, fill)).expect("admitted");
    }
    let section = g.run.finish_checked().generated_waveforms;
    assert_eq!((section.admitted, section.not_kept, section.admitted - section.not_kept), (3, 0, 3));
}

// ---------------------------------------------------------------- sequence 16: the stepped wait

#[test]
fn rs_44d_a_stepped_run_waits_and_keeps_the_same_waveforms_at_any_disk_speed() {
    // Simulation, `keep`, 3 samples may be unwritten. An Executor submits A(2) then B(2) from its step on the control thread C. With a gated keeper B waits for A's answer; with an immediate one
    // nothing waits. The Runs record the same.
    let (a, b) = (units(2, 1), units(2, 2));
    let pushes = |root: ClockDomainId| vec![Push::Generated(tx_burst(root, "radio/tx", 10, a.reference()), a.clone()), Push::Generated(tx_burst(root, "radio/tx", 11, b.reference()), b.clone())];

    let keeper = TestKeeper::new(Mode::Hold);
    let (events, rx) = mpsc::channel();
    let g = start_with(limits(3, BIG, 4096), Some(&keeper), |_| {}, |executor, root| executor.submitting_pushes(pushes(root)));
    let seen = watch_waits(&g.start, &events);
    let (submitter, probe, root) = (g.submitter.clone(), g.probe.clone(), g.root);
    let finish = drive(g.run, g.root, &events);
    // 2. C accepts B (the decision never waits), finds 2 + 2 > 3 and parks.
    assert!(matches!(next(&rx), Ev::Reached), "B waits for A's answer");
    // 3. It holds no lock of the coordinator.
    {
        let seen = seen.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, Held::default(), "no admission, machine, freeze or state lock");
        assert_eq!(seen[0].1, Some(false), "the admission lock is free");
    }
    // 4. A real wait: B was not offered, the Run has not advanced, and another thread admits an Action while C is parked.
    assert_eq!(keeper.log(), ["offer(1)"]);
    let (admitted, h3) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = admitted.send(submitter.submit(Action::SetTimer { target: support::target("radio"), at: AbsoluteDeadline::new(TimePoint::new(root, 20)), token: 1 }));
    });
    assert!(h3.recv_timeout(Wall::from_secs(10)).expect("the admission lock is free while C is parked").is_ok());
    // 5. A's answer is what releases B, and `written` takes the keep mutex while C is parked. Nothing but a hook event has arrived so far: C has not advanced.
    assert!(rx.try_recv().is_err(), "C is still parked on B");
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    assert_eq!((keeper.next_offered(), keeper.next_offered()), (1, 2));
    assert_eq!(keeper.log(), ["offer(1)", "written(1)", "offer(2)"], "A.written precedes offer(B)");
    keeper.release(2);
    assert_eq!(keeper.next_answered(), (2, true));
    assert!(matches!(next(&rx), Ev::Advanced(Ok(()))));
    finish.send(()).unwrap();
    let gated = manifest_of(&rx);
    let gated_lines = probe.with_prefix("p:burst_generated:");
    let gated_pushes = probe.with_prefix("x:push:ok:");

    // The immediate keeper: the hook is never reached.
    let keeper = TestKeeper::new(Mode::Immediate);
    let (events, rx) = mpsc::channel();
    let g = start_with(limits(3, BIG, 4096), Some(&keeper), |_| {}, |executor, root| executor.submitting_pushes(pushes(root)));
    let _seen = watch_waits(&g.start, &events);
    let probe = g.probe.clone();
    let finish = drive(g.run, g.root, &events);
    assert!(matches!(next(&rx), Ev::Advanced(Ok(()))), "nothing waited: the first event is the advance's end");
    finish.send(()).unwrap();
    let immediate = manifest_of(&rx);
    assert!(rx.try_recv().is_err(), "the wait was never reached");

    assert_eq!(gated.generated_waveforms, immediate.generated_waveforms, "the same record at any disk speed");
    assert_eq!(gated.generated_waveforms.kept.len(), 2);
    assert_eq!(gated_lines, probe.with_prefix("p:burst_generated:"));
    assert_eq!(gated_pushes.len(), 2, "{gated_pushes:?}");
    assert_eq!(gated_pushes, probe.with_prefix("x:push:ok:"), "the same Action ids at any disk speed");
    assert!(gated.termination.cleanup_failures.is_empty() && immediate.termination.cleanup_failures.is_empty());
}

#[test]
fn rs_44d_offer_runs_with_no_lock_held() {
    // The keeper's `offer` is supplied code: it is called with no coordinator lock and not under the keep mutex, so an immediate keeper that answers `written` inside `offer` (taking that mutex)
    // completes. The submission runs on a helper, so a mutant that offers under the mutex fails here and does not hang the test.
    let keeper = TestKeeper::new(Mode::Immediate);
    let g = start(limits(BIG, BIG, 4096), &keeper);
    let (events, rx) = mpsc::channel();
    g.submit_from_helper("A", &units(1, 1), &events);
    submitted(&rx, "A");
    let seen = keeper.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].held, Held::default());
    assert!(!seen[0].keep_record_held, "the keep mutex is released before the offer");
    g.run.finish_checked();
}

// ---------------------------------------------------------------- sequence 28: two waiters and a healthy writer

#[test]
fn rs_44d_two_waiting_callers_do_not_deadlock_a_healthy_writer() {
    // 3 samples may be unwritten. A(3) is offered and held; B(2) and C(2) are accepted and park. When A is written exactly one of them is offered; the other parks again and is offered after the
    // first one's answer. At no offer does the unwritten total pass the limit.
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start(limits(3, BIG, 4096), &keeper);
    let (events, rx) = mpsc::channel();
    let seen = watch_waits(&g.start, &events);
    g.submit_from_helper("A", &units(3, 1), &events);
    submitted(&rx, "A");
    assert_eq!(keeper.next_offered(), 1);
    g.submit_from_helper("B", &units(2, 2), &events);
    g.submit_from_helper("C", &units(2, 3), &events);
    assert!(matches!(next(&rx), Ev::Reached) && matches!(next(&rx), Ev::Reached));
    assert!(seen.lock().unwrap_or_else(|e| e.into_inner()).iter().all(|(held, _, _)| *held == Held::default()));
    assert_eq!(keeper.log(), ["offer(1)"]);

    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    // Exactly one waiter proceeds; the other parks again (a third hit of the hook). Spurious wakes may add hits, never remove one.
    let (mut first, mut parks) = (None, 2);
    while first.is_none() || parks < 3 {
        match next(&rx) {
            Ev::Reached => parks += 1,
            Ev::Submitted(name, Ok(_)) => {
                assert!(first.replace(name).is_none(), "only one waiter proceeds before an answer");
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    let (x, y, y_name) = if first == Some("B") { (2, 3, "C") } else { (3, 2, "B") };
    assert_eq!(keeper.next_offered(), x);
    assert_eq!(keeper.log(), ["offer(1)".to_owned(), "written(1)".to_owned(), format!("offer({x})")]);
    keeper.release(x);
    assert_eq!(keeper.next_answered(), (x, true));
    // The second waiter returns after the first's answer; a spurious wake of it may add a hit of the hook first.
    loop {
        match next(&rx) {
            Ev::Reached => {}
            Ev::Submitted(_, Ok(_)) => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    // The re-park after the first two hits is the waiter that did not proceed: a hit of the hook on Y's thread.
    let y_thread = g.helpers.lock().unwrap_or_else(|e| e.into_inner())[y_name];
    assert!(seen.lock().unwrap_or_else(|e| e.into_inner()).iter().skip(2).any(|entry| entry.2 == y_thread), "{y_name} parked again");
    assert_eq!(keeper.next_offered(), y);
    keeper.release(y);
    assert_eq!(keeper.next_answered(), (y, true));
    assert!(keeper.seen().iter().all(|offer| offer.unwritten <= 3 * UNIT as u64), "no offer took the unwritten total past the limit: {:?}", keeper.seen());
    let manifest = g.run.finish_checked();
    assert_eq!(manifest.generated_waveforms.kept.len(), 3);
    assert_eq!(manifest.generated_waveforms.admitted, 3);
}

// ---------------------------------------------------------------- sequence 17: device-paced

/// A device-paced Run under `keep` with a threaded Provider that takes whatever it is dispatched; the submitter and the probe a test reads.
fn paced_keep_run(limits: GeneratedLimits, keeper: &TestKeeper) -> (RunHandle, Arc<dyn ActionSubmitter>, start_probe::Probe, TimePoint) {
    let probe = Probe::new();
    let (mut spec, profile) = support::executor_docs();
    spec["policies"] = serde_json::json!({ "generated_waveforms": "keep" });
    let mut assembly = support::provider(support::paced().assembly, "radio", support::ThreadedProvider::new("radio", "radio", &probe).declaring_tx());
    assembly.set_generated_limits(limits);
    assembly.keeper = Some(keeper.keeper());
    let slot: SubmitterSlot = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let probe_slot: ProbeSlot = Arc::new(Mutex::new(None));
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
    let reader = probe_slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the start probe was installed");
    keeper.watch(&reader);
    let at = run.start_instant().expect("the Run was armed");
    (run, submitter, reader, at)
}

fn paced_burst(submitter: &Arc<dyn ActionSubmitter>, at: TimePoint, w: &GeneratedWaveform) -> Result<ActionId, Vec<Violation>> {
    submitter.submit_generated(tx_burst(at.domain(), "radio/tx", at.ticks_in(at.domain()).unwrap() + 10_000_000_000, w.reference()), w.clone())
}

fn paced_helper(submitter: &Arc<dyn ActionSubmitter>, at: TimePoint, name: &'static str, w: &GeneratedWaveform, events: &Sender<Ev>) {
    let (submitter, w, events) = (submitter.clone(), w.clone(), events.clone());
    std::thread::spawn(move || {
        let _ = events.send(Ev::Submitted(name, paced_burst(&submitter, at, &w)));
    });
}

#[test]
fn rs_44d_a_device_paced_run_never_waits_and_stops_keeping_at_the_unwritten_bound() {
    // 4 samples may be unwritten. A(3) is accepted, charged with its acceptance and offered at once; B(3) would take the unwritten total to 6, so keeping stops and its submission returns at once while
    // A's answer is still outstanding; C is not kept either. A mutant that treats the Run as stepped makes B wait, and B's helper never returns.
    let keeper = TestKeeper::new(Mode::Hold);
    let (run, submitter, reader, at) = paced_keep_run(limits(4, BIG, 4096), &keeper);
    let (events, rx) = mpsc::channel();
    paced_helper(&submitter, at, "A", &units(3, 1), &events);
    submitted(&rx, "A");
    assert_eq!(keeper.next_offered(), 1);
    paced_helper(&submitter, at, "B", &units(3, 2), &events);
    submitted(&rx, "B");
    paced_helper(&submitter, at, "C", &units(3, 3), &events);
    submitted(&rx, "C");
    assert_eq!(keeper.log(), ["offer(1)"]);
    let reading = reader.keep().expect("the Run is alive");
    assert_eq!((reading.entries, reading.unwritten, reading.outstanding, reading.stopped), (1, 3 * UNIT as u64, 1, true));
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    let manifest = run.finish_checked();
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (3, 2));
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
}

#[test]
fn rs_44d_a_device_paced_charge_is_made_with_the_acceptance() {
    // The charge and the stop test are one section: while A's hand-over is held between its acceptance and its offer, B is already stopped by A's bytes. A mutant that charges at the offer lets B
    // through, and B's hand-over parks on the same gate, so its helper never returns.
    let keeper = TestKeeper::new(Mode::Hold);
    let (run, submitter, reader, at) = paced_keep_run(limits(4, BIG, 4096), &keeper);
    let (events, rx) = mpsc::channel();
    let hold = gate();
    let _release = OpenOnDrop(hold.clone());
    let (hook_events, hook_gate) = (events.clone(), hold.clone());
    reader.on_hand_over(move || {
        let _ = hook_events.send(Ev::HandOver);
        wait(&hook_gate);
    });
    paced_helper(&submitter, at, "A", &units(3, 1), &events);
    assert!(matches!(next(&rx), Ev::HandOver), "A is accepted and held before its offer");
    paced_helper(&submitter, at, "B", &units(3, 2), &events);
    submitted(&rx, "B");
    assert_eq!(reader.keep().expect("the Run is alive").entries, 1);
    open(&hold);
    submitted(&rx, "A");
    assert_eq!(keeper.next_offered(), 1);
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    assert_eq!(kept_uris(&run.finish_checked()), ["mem:1"]);
}

// ---------------------------------------------------------------- sequence 19: the first failed write

#[test]
fn rs_44d_the_first_failed_write_stops_keeping_and_is_one_cleanup_failure() {
    let b_hash = ezsdr_kernel::hash::ContentHash::of_bytes(&[2u8; UNIT]);
    // Case 1: an immediate keeper whose second offer fails. Keeping has stopped before C is submitted: C and D are never offered.
    let keeper = TestKeeper::new(Mode::FailingAt(2));
    let g = start(limits(BIG, BIG, 4096), &keeper);
    for fill in [1, 2, 3, 4] {
        g.burst(&units(1, fill)).expect("admitted");
    }
    let manifest = g.run.finish_checked();
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (4, 3));
    assert_eq!(keeper.log(), ["offer(1)", "written(1)", "offer(2)", "failed(2)"]);
    assert_eq!(keep_failures(&manifest), [format!("RS-44d: generated_1 ({b_hash}) was not written: test: the write failed")]);
    assert!(manifest.termination.cleanup_failures.iter().all(|failure| !failure.timed_out && failure.fragment.is_none()));
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }), "the Run's end is unchanged");

    // Case 2: a gated keeper. A, B, C are all offered before any answer; B fails, then A and C are written: a file written after an earlier failure is listed (it is complete). D, submitted after
    // the failure, is not offered. Still one failure.
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start(limits(BIG, BIG, 4096), &keeper);
    for fill in [1, 2, 3] {
        g.burst(&units(1, fill)).expect("admitted");
    }
    assert_eq!((keeper.next_offered(), keeper.next_offered(), keeper.next_offered()), (1, 2, 3));
    keeper.release_failed(2, "disk");
    assert_eq!(keeper.next_answered(), (2, false));
    g.burst(&units(1, 4)).expect("admitted");
    keeper.release(1);
    keeper.release(3);
    assert_eq!((keeper.next_answered(), keeper.next_answered()), ((1, true), (3, true)));
    let manifest = g.run.finish_checked();
    assert_eq!(kept_uris(&manifest), ["mem:1", "mem:3"]);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (4, 2));
    assert!(!keeper.log().contains(&"offer(4)".to_owned()));
    assert_eq!(keep_failures(&manifest), [format!("RS-44d: generated_1 ({b_hash}) was not written: disk")]);

    // Case 3: C fails as well. Still one failure, and it names B, the first.
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start(limits(BIG, BIG, 4096), &keeper);
    for fill in [1, 2, 3] {
        g.burst(&units(1, fill)).expect("admitted");
    }
    assert_eq!((keeper.next_offered(), keeper.next_offered(), keeper.next_offered()), (1, 2, 3));
    keeper.release_failed(2, "first");
    keeper.release_failed(3, "second");
    keeper.release(1);
    assert_eq!((keeper.next_answered(), keeper.next_answered(), keeper.next_answered()), ((2, false), (3, false), (1, true)));
    let manifest = g.run.finish_checked();
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!(keep_failures(&manifest), [format!("RS-44d: generated_1 ({b_hash}) was not written: first")]);

    // Case 4: A, B, B, C with B's write failing. The second B is a burst of an entry with no file (dedup precedes the stop test), so `not_kept` counts B, B and C: by bursts, not by files.
    let keeper = TestKeeper::new(Mode::FailingAt(2));
    let g = start(limits(BIG, BIG, 4096), &keeper);
    for fill in [1, 2, 2, 3] {
        g.burst(&units(1, fill)).expect("admitted");
    }
    let manifest = g.run.finish_checked();
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (4, 3));

    // Case 5: A, B, C, A with a count cap of 2: the repeated A, accepted and written before keeping stopped, still counts as kept.
    let keeper = TestKeeper::new(Mode::Immediate);
    let g = start(limits(BIG, BIG, 2), &keeper);
    for fill in [1, 2, 3, 1] {
        g.burst(&units(1, fill)).expect("admitted");
    }
    let manifest = g.run.finish_checked();
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (4, 1));
}

#[test]
fn rs_44d_a_dropped_keptwaveform_counts_as_failed() {
    // A keeper that drops the `KeptWaveform` unanswered: keeping stops, there is one failure, and step 5 does not wait (outstanding fell). With the drop ignored step 5 would wait RS-8a's 5 s
    // and a `timed_out` failure would appear: that is what the last assertion reads.
    let keeper = TestKeeper::new(Mode::Dropping);
    let g = start(limits(BIG, BIG, 4096), &keeper);
    g.burst(&units(1, 1)).expect("admitted");
    g.burst(&units(1, 2)).expect("admitted");
    let reading = g.start.keep().expect("the Run is alive");
    assert!(reading.stopped && reading.outstanding == 0 && reading.unwritten == 0, "{reading:?}");
    let manifest = g.run.finish_checked();
    assert!(manifest.generated_waveforms.kept.is_empty());
    assert_eq!(keeper.log(), ["offer(1)"], "keeping stopped at the first drop");
    let failures = keep_failures(&manifest);
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(failures[0].contains("generated_0") && failures[0].contains("dropped"), "{failures:?}");
    assert!(manifest.termination.cleanup_failures.iter().all(|failure| !failure.timed_out), "{:?}", manifest.termination.cleanup_failures);
}

// ---------------------------------------------------------------- sequence 20: unfinished at the cut

#[test]
fn rs_44d_a_waveform_unwritten_at_the_assembly_is_not_kept_and_a_late_answer_is_refused() {
    // (a) and (c). Nobody answers before the assembly: step 5 is abandoned after RS-8a's 5 000 ms (the test takes about that long, a bound that is RS-8a's own), the Manifest counts the
    // waveform as unwritten and does not keep it. (c) An answer after the assembly returns false, and the abandoned step-5 worker exits.
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start(limits(BIG, BIG, 4096), &keeper);
    let (events, rx) = mpsc::channel();
    watch_step_5(&g.start, &events);
    let w = units(1, 1);
    g.burst(&w).expect("admitted");
    g.burst(&w).expect("a second burst of the same waveform: one entry, two bursts");
    assert_eq!(keeper.next_offered(), 1);
    let finish = drive(g.run, g.root, &events);
    finish.send(()).unwrap();
    assert!(matches!(next(&rx), Ev::Advanced(Ok(()))));
    assert!(matches!(next(&rx), Ev::Parking), "step 5 waits for the answer");
    let mut returned = false;
    let manifest = loop {
        match next(&rx) {
            Ev::Manifest(manifest) => break *manifest,
            Ev::Returned => returned = true,
            Ev::Advanced(_) | Ev::Parking => {}
            other => panic!("unexpected {other:?}"),
        }
    };
    assert!(manifest.generated_waveforms.kept.is_empty(), "a waveform nobody answered is not kept");
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (2, 2), "both bursts of the unwritten waveform count");
    let abandoned: Vec<_> = manifest.termination.cleanup_failures.iter().filter(|failure| failure.step == CleanupStep::FinaliseArtifacts && failure.timed_out).collect();
    assert_eq!(abandoned.len(), 1, "{:?}", manifest.termination.cleanup_failures);
    assert_eq!(abandoned[0].reason, "RS-8a: abandoned after 5000 ms");
    assert_eq!(keep_failures(&manifest), ["RS-44d: 1 kept waveforms were not written when the Manifest was assembled"]);
    // (c) The Manifest is returned; the keeper answers now.
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, false), "written after the close is refused");
    assert!(returned || matches!(next(&rx), Ev::Returned), "the abandoned step-5 worker exits when the assembly closes the record");
    assert!(manifest.generated_waveforms.kept.is_empty());
}

#[test]
fn rs_44d_a_waveform_unwritten_at_the_assembly_is_listed_if_it_is_answered_before_the_close() {
    // (b) An answer after RS-8a's timeout but before the assembly is listed. The hook of the cut (step 6's worker; it also fires inside the assembly, so it acts once) tells the keeper to answer and
    // waits for the answer, so the answer completes strictly before the assembly closes the record.
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start(limits(BIG, BIG, 4096), &keeper);
    g.burst(&units(1, 1)).expect("admitted");
    assert_eq!(keeper.next_offered(), 1);
    let (hook_keeper, acted) = (keeper.clone(), AtomicBool::new(false));
    g.start.on_cut_done(move || {
        if !acted.swap(true, Ordering::SeqCst) {
            hook_keeper.release(1);
            assert_eq!(hook_keeper.next_answered(), (1, true));
        }
    });
    let manifest = g.run.finish_checked();
    assert_eq!(kept_uris(&manifest), ["mem:1"], "answered before the close, so listed");
    assert!(!manifest.generated_waveforms.kept[0].partial);
    assert_eq!(manifest.generated_waveforms.not_kept, 0);
    assert!(keep_failures(&manifest).is_empty(), "{:?}", manifest.termination.cleanup_failures);
    assert!(manifest.termination.cleanup_failures.iter().any(|failure| failure.step == CleanupStep::FinaliseArtifacts && failure.timed_out), "step 5's own abandonment stays recorded");
}

// ---------------------------------------------------------------- sequence 21: a Policy abort

#[test]
fn rs_44d_an_abort_still_waits_for_the_keepers_answers() {
    // A component pushes A (accepted, offered, the keeper gated) and the Executor's event makes the Policy abort the Run. Step 5 still waits for A's answer: the test opens A's gate only when step 5's
    // worker reports it is parking.
    let a = units(1, 1);
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start_with(
        limits(BIG, BIG, 4096),
        Some(&keeper),
        |spec| spec["policies"]["failure"] = serde_json::json!({ "test.custom": "abort" }),
        |executor, root| executor.emitting_from(island_source(), "test.custom", Severity::Warning).submitting_pushes(vec![Push::Generated(tx_burst(root, "radio/tx", 10, a.reference()), a.clone())]),
    );
    let (events, rx) = mpsc::channel();
    watch_step_5(&g.start, &events);
    let finish = drive(g.run, g.root, &events);
    assert!(matches!(next(&rx), Ev::Parking), "step 5 waits under an abort");
    assert_eq!(keeper.log(), ["offer(1)"]);
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    loop {
        if let Ev::Advanced(result) = next(&rx) {
            assert!(matches!(result, Err(RunHandleError::Ended { .. })));
            break;
        }
    }
    finish.send(()).unwrap();
    let manifest = manifest_of(&rx);
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert!(!manifest.generated_waveforms.kept[0].partial);
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { .. } }), "{:?}", manifest.termination.reason);
    assert!(manifest.run.transitions.iter().any(|transition| transition.state == RunState::Stopping { mode: CleanupMode::Abort }));
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
}

#[test]
fn rs_44d_kept_lists_only_complete_files() {
    // A is answered during step 5 and B never is: only A is listed, and B is counted as unwritten (step 5 gives up on B after RS-8a's 5 s).
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start(limits(BIG, BIG, 4096), &keeper);
    let (events, rx) = mpsc::channel();
    watch_step_5(&g.start, &events);
    g.burst(&units(1, 1)).expect("admitted");
    g.burst(&units(1, 2)).expect("admitted");
    assert_eq!((keeper.next_offered(), keeper.next_offered()), (1, 2));
    let finish = drive(g.run, g.root, &events);
    finish.send(()).unwrap();
    assert!(matches!(next(&rx), Ev::Advanced(Ok(()))));
    assert!(matches!(next(&rx), Ev::Parking));
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    let manifest = loop {
        match next(&rx) {
            Ev::Manifest(manifest) => break *manifest,
            Ev::Advanced(_) | Ev::Parking | Ev::Returned => {}
            other => panic!("unexpected {other:?}"),
        }
    };
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!(manifest.generated_waveforms.not_kept, 1);
    assert_eq!(keep_failures(&manifest), ["RS-44d: 1 kept waveforms were not written when the Manifest was assembled"]);
}

// ---------------------------------------------------------------- sequence 24: no keeper

/// An Assembly with the stepped Provider and the Executor, and no keeper.
fn plain_assembly() -> Assembly {
    let probe = Probe::new();
    let Rig { mut assembly, .. } = rig();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe)));
    assembly
}

#[test]
fn rs_44d_keep_without_a_keeper_fails_at_plan() {
    let (keep_spec, profile) = docs("keep", false);
    for mode in ["count", "hash"] {
        let mut spec = keep_spec.clone();
        spec["policies"]["generated_waveforms"] = serde_json::json!(mode);
        let manifest = start_spec_run(&spec, &profile, plain_assembly()).expect("the Spec parses").finish_checked();
        assert!(!matches!(manifest.termination.reason, Termination::Failed { .. }), "{mode} plans without a keeper: {:?}", manifest.termination.reason);
    }
    let manifest = start_spec_run(&keep_spec, &profile, plain_assembly()).expect("the Spec parses").finish_checked();
    let Termination::Failed { stage, reason } = &manifest.termination.reason else { panic!("{:?}", manifest.termination.reason) };
    assert_eq!(*stage, Stage::Plan);
    assert!(reason.contains("RS-44d: keep needs the runtime's keeper"), "{reason}");
    // A Session whose session_spec selects `keep` fails the same way, with its Manifest.
    let fragment = serde_json::json!({ "version": 1, "graph": keep_spec["graph"], "policies": { "generated_waveforms": "keep" } });
    let initial = Default::default();
    let run = connect_session_spec(&profile, &initial, Some(&fragment), plain_assembly(), Lease::attached()).expect("the session_spec parses");
    let manifest = run.finish_checked();
    let Termination::Failed { stage, reason } = &manifest.termination.reason else { panic!("{:?}", manifest.termination.reason) };
    assert_eq!(*stage, Stage::Plan);
    assert!(reason.contains("RS-44d: keep needs the runtime's keeper"), "{reason}");
}

#[test]
fn sb_19a_a_session_spec_sets_keep_and_it_keeps() {
    // A Session whose session_spec sets `keep`: the Manifest's Spec body states it and the keeper was offered the waveform and its file is listed (a hash alone would pass under `hash`).
    let keeper = TestKeeper::new(Mode::Immediate);
    let probe = Probe::new();
    let Rig { root, mut assembly } = rig();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    let slot: SubmitterSlot = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    assembly.keeper = Some(keeper.keeper());
    let (spec, profile) = docs("count", false);
    let fragment = serde_json::json!({ "version": 1, "graph": spec["graph"], "policies": { "generated_waveforms": "keep" } });
    let initial = [(Ident::parse("radio").unwrap(), [(ezsdr_kernel::spec::Key::parse("test.count").unwrap(), ezsdr_kernel::spec::Scalar::Int(2))].into_iter().collect())].into_iter().collect();
    let mut run = connect_session_spec(&profile, &initial, Some(&fragment), assembly, Lease::attached()).expect("the session_spec parses");
    let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
    let w = units(1, 3);
    submitter.submit_generated(tx_burst(root, "radio/tx", 10, w.reference()), w.clone()).expect("admitted");
    run.advance_to(TimePoint::new(root, 100)).expect("advances");
    let manifest = run.finish_checked();
    assert_eq!(manifest.spec.body["policies"]["generated_waveforms"], "keep");
    assert_eq!(keeper.log(), ["offer(3)", "written(3)"]);
    assert_eq!(kept_uris(&manifest), ["mem:3"]);
}

// ---------------------------------------------------------------- sequence 29: an end request releases a stepped wait

/// Everything of the control-thread cases: A(3) is offered and held, B(2) waits behind it at the 3-sample bound; the Run is driven on a helper; `silent` never answers A.
struct Waiting {
    keeper: TestKeeper,
    events: Sender<Ev>,
    rx: Receiver<Ev>,
    finish: Sender<()>,
    signal: Box<dyn Fn() + Send + Sync>,
    start: start_probe::Probe,
    probe: Probe,
}

fn waiting_on_the_control_thread() -> Waiting {
    let (a, b) = (units(3, 1), units(2, 2));
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start_with(
        limits(3, BIG, 4096),
        Some(&keeper),
        |_| {},
        |executor, root| {
            executor.submitting_pushes(vec![Push::Generated(tx_burst(root, "radio/tx", 10, a.reference()), a.clone()), Push::Generated(tx_burst(root, "radio/tx", 11, b.reference()), b.clone())])
        },
    );
    let (events, rx) = mpsc::channel();
    let _seen = watch_waits(&g.start, &events);
    watch_step_5(&g.start, &events);
    let signal: Box<dyn Fn() + Send + Sync> = Box::new(g.run.disconnect_signal());
    let (start, probe) = (g.start.clone(), g.probe.clone());
    let finish = drive(g.run, g.root, &events);
    Waiting { keeper, events, rx, finish, signal, start, probe }
}

#[test]
fn rs_44d_an_end_request_releases_a_stepped_wait() {
    // (a) C parks on B behind A's unanswered offer. A client disconnect is an end request on T: C returns B's id without offering and the Run proceeds to its cleanup, whose step 5 then waits for A
    // alone. The release does not depend on the writer: A's gate is still closed when step 5 parks.
    let w = waiting_on_the_control_thread();
    assert!(matches!(next(&w.rx), Ev::Reached));
    assert!(!w.start.read().expect("the Run is alive").end_requested);
    assert_eq!(w.keeper.log(), ["offer(1)"]);
    (w.signal)();
    assert!(matches!(next(&w.rx), Ev::Parking), "step 5 waits for A alone: B was released");
    assert_eq!(w.keeper.log(), ["offer(1)"], "B was never offered");
    let reading = w.start.keep().expect("the Run is alive");
    assert_eq!((reading.released, reading.outstanding, reading.unwritten, reading.stopped), (1, 1, 3 * UNIT as u64, false), "a release is not a failure");
    w.keeper.release(1);
    assert_eq!(w.keeper.next_answered(), (1, true));
    loop {
        match next(&w.rx) {
            Ev::Advanced(result) => {
                assert_eq!(result, Err(RunHandleError::Ended { termination: Termination::Stopped { cause: StopCause::ClientDisconnect {} } }));
                break;
            }
            Ev::Returned => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(w.start.keep().map(|reading| reading.unwritten), Some(0), "`unwritten` is back at 0");
    w.finish.send(()).unwrap();
    let manifest = manifest_of(&w.rx);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::ClientDisconnect {} });
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (2, 1));
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!(keep_failures(&manifest), ["RS-44d: 1 kept waveforms were not written when the Manifest was assembled"], "a release counts in the line and is no failure line");
    assert!(manifest.termination.cleanup_failures.iter().all(|failure| !failure.timed_out), "{:?}", manifest.termination.cleanup_failures);
    assert_eq!(w.probe.with_prefix("x:push:").len(), 2);
    assert!(w.probe.with_prefix("x:push:").iter().all(|line| line.starts_with("x:push:ok:")), "the released submission returned Ok: {:?}", w.probe.lines());
    drop(w.events);
}

#[test]
fn rs_44d_an_end_request_releases_a_stepped_wait_and_a_wedged_writer_still_ends_the_run() {
    // (b) The writer never answers A: the Run still ends and returns its Manifest; step 5 is abandoned after RS-8a's 5 s with `timed_out` (a writer was late), and the count line reports
    // A (unwritten) and B (released).
    let w = waiting_on_the_control_thread();
    assert!(matches!(next(&w.rx), Ev::Reached));
    (w.signal)();
    assert!(matches!(next(&w.rx), Ev::Parking));
    w.finish.send(()).unwrap();
    let manifest = loop {
        match next(&w.rx) {
            Ev::Manifest(manifest) => break *manifest,
            Ev::Advanced(_) | Ev::Returned => {}
            other => panic!("unexpected {other:?}"),
        }
    };
    assert!(manifest.generated_waveforms.kept.is_empty());
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (2, 2));
    assert_eq!(
        manifest.termination.cleanup_failures.iter().filter(|failure| failure.timed_out && failure.step == CleanupStep::FinaliseArtifacts).count(),
        1,
        "{:?}",
        manifest.termination.cleanup_failures
    );
    assert_eq!(keep_failures(&manifest), ["RS-44d: 2 kept waveforms were not written when the Manifest was assembled"]);
}

#[test]
fn rs_44d_a_first_end_from_another_thread_releases_a_waiter_parked_on_a_helper() {
    // (c) The two paths that set the Run's end other than a client's request. A waiter is parked on a helper H behind A. (1) A Policy `abort` reaction is the Run's first end (the drain's `first_end`);
    // (2) a Module's `Abort` Action (`request`). Each releases H, which returns B's id without offering it.
    for abort_action in [false, true] {
        let keeper = TestKeeper::new(Mode::Hold);
        let g = start_with(
            limits(3, BIG, 4096),
            Some(&keeper),
            |spec| spec["policies"]["failure"] = serde_json::json!({ "test.custom": "abort" }),
            |executor, _| if abort_action { executor } else { executor.after_start().emitting_from(island_source(), "test.custom", Severity::Warning) },
        );
        let (events, rx) = mpsc::channel();
        // B's return has a channel of its own, so step 5's `Parking` and B's `Submitted` can arrive in either order.
        let (b_events, b_rx) = mpsc::channel();
        let _seen = watch_waits(&g.start, &events);
        watch_step_5(&g.start, &events);
        g.submit_from_helper("A", &units(3, 1), &events);
        submitted(&rx, "A");
        g.submit_from_helper("B", &units(2, 2), &b_events);
        assert!(matches!(next(&rx), Ev::Reached), "B parks on a helper");
        let submitter = g.submitter.clone();
        // The Abort goes in before the Run is driven: a Run that finished its (empty) advance first could otherwise reach step 5 only after the test thread, which waits for step 5, had missed the Abort.
        if abort_action {
            submitter.submit(Action::Abort { cause: StopCause::Abort { message: "test".to_owned() } }).expect("an Abort is taken");
            assert!(matches!(next(&b_rx), Ev::Submitted("B", Ok(_))), "B is released by the Abort");
        }
        let finish = if abort_action {
            drive(g.run, g.root, &events)
        } else {
            // The driver is held before `settle`, where cleanup would tell the keep record of the end itself: B must be released by `first_end`'s own `note_end`.
            let (finish, finishing) = mpsc::channel::<()>();
            let before_settle = gate();
            let _open = OpenOnDrop(before_settle.clone());
            let (run, root, driver_events, hold) = (g.run, g.root, events.clone(), before_settle.clone());
            std::thread::spawn(move || {
                let mut run = run;
                let hook_events = driver_events.clone();
                let _hook = start_probe::install(move |point, _| {
                    if point == start_probe::Point::Withdrawal {
                        let _ = hook_events.send(Ev::BeforeSettle);
                        wait(&hold);
                    }
                });
                let advanced = run.advance_to(TimePoint::new(root, 100));
                let _ = driver_events.send(Ev::Advanced(advanced));
                if finishing.recv().is_ok() {
                    let _ = driver_events.send(Ev::Manifest(Box::new(run.finish_checked())));
                }
            });
            assert!(matches!(next(&b_rx), Ev::Submitted("B", Ok(_))), "B is released by the first end, before the driver settles");
            loop {
                match next(&rx) {
                    Ev::Reached => {}
                    Ev::BeforeSettle => break,
                    other => panic!("unexpected {other:?}"),
                }
            }
            open(&before_settle);
            finish
        };
        assert_eq!(keeper.log(), ["offer(1)"], "B was not offered");
        loop {
            match next(&rx) {
                Ev::Parking => break,
                Ev::Advanced(_) | Ev::Reached => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        keeper.release(1);
        assert_eq!(keeper.next_answered(), (1, true));
        finish.send(()).unwrap();
        let manifest = loop {
            match next(&rx) {
                Ev::Manifest(manifest) => break *manifest,
                Ev::Advanced(_) | Ev::Returned => {}
                other => panic!("unexpected {other:?}"),
            }
        };
        let cause = if abort_action { StopCause::Abort { message: "test".to_owned() } } else { StopCause::Policy { event: ezsdr_kernel::event::EventKind::parse("test.custom").unwrap() } };
        assert_eq!(manifest.termination.reason, Termination::Stopped { cause }, "abort_action = {abort_action}");
        assert_eq!(kept_uris(&manifest), ["mem:1"]);
        assert_eq!(manifest.generated_waveforms.not_kept, 1);
    }
}

#[test]
fn rs_44d_an_end_request_before_the_wait_releases_it_at_once() {
    // (d) A component pushes A, then an `Abort`, then B in one turn: when B reaches the wait the end is already requested, so B returns at once even though the writer never answers A, and the wait's hook
    // is never reached.
    let (a, b) = (units(3, 1), units(2, 2));
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start_with(
        limits(3, BIG, 4096),
        Some(&keeper),
        |_| {},
        |executor, root| {
            executor.submitting_pushes(vec![
                Push::Generated(tx_burst(root, "radio/tx", 10, a.reference()), a.clone()),
                Push::Plain(Action::Abort { cause: StopCause::Abort { message: "test".to_owned() } }),
                Push::Generated(tx_burst(root, "radio/tx", 11, b.reference()), b.clone()),
            ])
        },
    );
    let (events, rx) = mpsc::channel();
    let _seen = watch_waits(&g.start, &events);
    watch_step_5(&g.start, &events);
    let probe = g.probe.clone();
    let finish = drive(g.run, g.root, &events);
    // The first event is step 5 (a wait that parked would have sent `Reached` first).
    assert!(matches!(next(&rx), Ev::Parking), "B returned without waiting");
    assert_eq!(probe.with_prefix("x:push:").len(), 3);
    assert!(probe.with_prefix("x:push:").iter().all(|line| line.starts_with("x:push:ok:")), "{:?}", probe.lines());
    assert_eq!(keeper.log(), ["offer(1)"]);
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    finish.send(()).unwrap();
    let manifest = manifest_of(&rx);
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!(manifest.generated_waveforms.not_kept, 1);
}

#[test]
fn rs_44d_one_end_request_releases_every_waiter() {
    // (e) Two waiters behind A: one end request releases both (`notify_all`), and neither offers.
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start(limits(3, BIG, 4096), &keeper);
    let (events, rx) = mpsc::channel();
    let _seen = watch_waits(&g.start, &events);
    watch_step_5(&g.start, &events);
    g.submit_from_helper("A", &units(3, 1), &events);
    submitted(&rx, "A");
    g.submit_from_helper("B", &units(2, 2), &events);
    g.submit_from_helper("C", &units(2, 3), &events);
    assert!(matches!(next(&rx), Ev::Reached) && matches!(next(&rx), Ev::Reached));
    (g.run.disconnect_signal())();
    let mut returned = 0;
    while returned < 2 {
        match next(&rx) {
            Ev::Submitted(_, Ok(_)) => returned += 1,
            Ev::Reached => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(keeper.log(), ["offer(1)"], "neither was offered");
    let finish = drive(g.run, g.root, &events);
    assert!(matches!(next(&rx), Ev::Parking));
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    finish.send(()).unwrap();
    let manifest = loop {
        match next(&rx) {
            Ev::Manifest(manifest) => break *manifest,
            Ev::Advanced(_) | Ev::Returned => {}
            other => panic!("unexpected {other:?}"),
        }
    };
    assert_eq!(keep_failures(&manifest), ["RS-44d: 2 kept waveforms were not written when the Manifest was assembled"]);
}

/// One turn pushes A(2), an `Abort`, then B(2) with 3 samples unwritten allowed (RS-42's counterexample: B does not fit while A is unanswered, and fits once it is answered). `answer_first` answers A
/// inside B's hand-over hook, before B's decision; otherwise A is answered after step 5 parked, long after B returned. Returns the Manifest and what the keeper was offered.
fn after_an_abort(answer_first: bool) -> (Manifest, Vec<String>) {
    let (a, b) = (units(2, 1), units(2, 2));
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start_with(
        limits(3, BIG, 4096),
        Some(&keeper),
        |_| {},
        |executor, root| {
            executor.submitting_pushes(vec![
                Push::Generated(tx_burst(root, "radio/tx", 10, a.reference()), a.clone()),
                Push::Plain(Action::Abort { cause: StopCause::Abort { message: "test".to_owned() } }),
                Push::Generated(tx_burst(root, "radio/tx", 11, b.reference()), b.clone()),
            ])
        },
    );
    let (events, rx) = mpsc::channel();
    if answer_first {
        let (hand_overs, answering) = (Arc::new(Mutex::new(0)), keeper.clone());
        g.start.on_hand_over(move || {
            let mut n = hand_overs.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            if *n == 2 {
                answering.release(1);
                assert_eq!(answering.next_answered(), (1, true));
            }
        });
    } else {
        watch_step_5(&g.start, &events);
    }
    let finish = drive(g.run, g.root, &events);
    if answer_first {
        assert!(matches!(next(&rx), Ev::Advanced(_)));
    } else {
        assert!(matches!(next(&rx), Ev::Parking), "step 5 waits for A");
        keeper.release(1);
        assert_eq!(keeper.next_answered(), (1, true));
    }
    finish.send(()).unwrap();
    (manifest_of(&rx), keeper.log())
}

#[test]
fn rs_44d_after_an_end_request_the_kept_set_does_not_depend_on_the_writers_timing() {
    // RS-42: B is pushed after the end request. Whether A was answered before B's hand-over or after B returned, B is released and never offered, and the two Runs record the same.
    let (early, early_offers) = after_an_abort(true);
    let (late, late_offers) = after_an_abort(false);
    for (manifest, offers) in [(&early, &early_offers), (&late, &late_offers)] {
        assert_eq!(offers.iter().filter(|line| line.starts_with("offer")).collect::<Vec<_>>(), ["offer(1)"], "B is never offered after the end request, fits or not");
        assert_eq!(kept_uris(manifest), ["mem:1"]);
        assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (2, 1));
        assert_eq!(keep_failures(manifest), ["RS-44d: 1 kept waveforms were not written when the Manifest was assembled"], "a release is counted, not a failure");
    }
}

#[test]
fn rs_44d_cleanup_tells_the_keep_record_of_an_end_whose_setter_has_not() {
    // Neon M2: a thread stores the end (an `Abort`) and is delayed before it tells the keep record; the control thread settles at once and runs RS-6 steps 1 to 5. B(2) was accepted and is held at its
    // hand-over; A(3) is unanswered. A is answered, step 5 returns, and only then B decides: it is released, never offered, because cleanup told the record of the end itself. Without that, B finds
    // nothing unwritten and offers after step 5 returned, and whether it is kept would depend on the keeper's next answer.
    let (a, b) = (units(3, 1), units(2, 2));
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start(limits(3, BIG, 4096), &keeper);
    let (events, rx) = mpsc::channel();
    let (hold, gap, after_5) = (gate(), gate(), gate());
    let _open = [OpenOnDrop(hold.clone()), OpenOnDrop(gap.clone()), OpenOnDrop(after_5.clone())];
    let hand_overs = Arc::new(Mutex::new(0));
    let (hook_events, hook_gate) = (events.clone(), hold.clone());
    g.start.on_hand_over(move || {
        let mut n = hand_overs.lock().unwrap_or_else(|e| e.into_inner());
        *n += 1;
        if *n == 2 {
            drop(n);
            let _ = hook_events.send(Ev::HandOver);
            wait(&hook_gate);
        }
    });
    let (stored_events, stored_gate) = (events.clone(), gap.clone());
    g.start.on_end_stored(move || {
        let _ = stored_events.send(Ev::EndStored);
        wait(&stored_gate);
    });
    let (step_events, step_gate) = (events.clone(), after_5.clone());
    g.start.on_keep_wait(move |at| {
        let _ = step_events.send(match at {
            KeepWait::Parking => Ev::Parking,
            KeepWait::Returned => Ev::Returned,
        });
        if matches!(at, KeepWait::Returned) {
            wait(&step_gate);
        }
    });
    g.submit_from_helper("A", &a, &events);
    submitted(&rx, "A");
    assert_eq!(keeper.next_offered(), 1);
    g.submit_from_helper("B", &b, &events);
    assert!(matches!(next(&rx), Ev::HandOver), "B is accepted and held before its hand-over");
    let submitter = g.submitter.clone();
    std::thread::spawn(move || {
        let _ = submitter.submit(Action::Abort { cause: StopCause::Abort { message: "test".to_owned() } });
    });
    assert!(matches!(next(&rx), Ev::EndStored), "the end is stored and its setter is held before it tells the record");
    let finish = drive(g.run, g.root, &events);
    assert!(matches!(next(&rx), Ev::Parking), "step 5 waits for A");
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    assert!(matches!(next(&rx), Ev::Returned), "step 5 returned");
    open(&hold);
    submitted(&rx, "B");
    open(&after_5);
    open(&gap);
    finish.send(()).unwrap();
    let manifest = manifest_of(&rx);
    assert_eq!(keeper.log(), ["offer(1)", "written(1)"], "B was never offered");
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (2, 1));
    assert_eq!(keep_failures(&manifest), ["RS-44d: 1 kept waveforms were not written when the Manifest was assembled"]);
}

#[test]
fn rs_44d_a_waveform_accepted_but_not_yet_handed_over_is_counted_at_the_assembly() {
    // The window between the acceptance (under the admission lock) and the hand-over: a helper's hand-over is held at its first act while the Run finishes. The assembly counts the accepted, unanswered
    // waveform in its line, and the hand-over that follows the close does not offer it.
    let keeper = TestKeeper::new(Mode::Immediate);
    let g = start(limits(BIG, BIG, 4096), &keeper);
    let (events, rx) = mpsc::channel();
    let hold = gate();
    let _release = OpenOnDrop(hold.clone());
    let (hook_events, hook_gate) = (events.clone(), hold.clone());
    g.start.on_hand_over(move || {
        let _ = hook_events.send(Ev::HandOver);
        wait(&hook_gate);
    });
    g.submit_from_helper("A", &units(1, 1), &events);
    assert!(matches!(next(&rx), Ev::HandOver), "A is accepted and held before its hand-over");
    let manifest = g.run.finish_checked();
    assert!(manifest.generated_waveforms.kept.is_empty());
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (1, 1));
    assert_eq!(keep_failures(&manifest), ["RS-44d: 1 kept waveforms were not written when the Manifest was assembled"]);
    open(&hold);
    submitted(&rx, "A");
    assert!(keeper.log().is_empty(), "a hand-over after the close offers nothing: {:?}", keeper.log());
}

// ---------------------------------------------------------------- OQ1': the stepped wait's bound

/// The text of the cleanup failure that names the wait that reached the bound, for a bound of `millis` ms.
fn silence(millis: u64) -> String {
    format!("RS-44d: a submission waited {millis} ms for the keeper; keeping stopped")
}

#[test]
fn rs_44d_the_stepped_wait_is_bounded_at_5_s() {
    assert_eq!(GENERATED_KEEP_WAIT, Wall::from_secs(5));
    assert_eq!(GeneratedLimits::default().keep_wait, GENERATED_KEEP_WAIT);
}

#[test]
fn rs_44d_two_waiters_are_both_released_when_the_bound_is_reached_and_the_silence_is_one_failure() {
    // A(3) is offered and the keeper never answers; B(2) and C(1) are accepted from two helper threads and both park (3 samples may be unwritten, so neither fits). The bound (1.5 s here, far above the test's
    // own steps) is reached: keeping stops, both waiters return their ids without an offer, the silence is one cleanup failure and the count line counts the two released. Neither is offered, whichever of
    // them reached the bound itself and whichever was released by it.
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start(with_wait(limits(3, BIG, 4096), 1500), &keeper);
    let (events, rx) = mpsc::channel();
    let _seen = watch_waits(&g.start, &events);
    g.burst(&units(3, 1)).expect("A is admitted and offered");
    assert_eq!(keeper.next_offered(), 1);
    g.submit_from_helper("B", &units(2, 2), &events);
    assert!(matches!(next(&rx), Ev::Reached), "B parks");
    g.submit_from_helper("C", &units(1, 3), &events);
    assert!(matches!(next(&rx), Ev::Reached), "C parks");
    let mut returned = 0;
    while returned < 2 {
        match next(&rx) {
            Ev::Submitted(_, Ok(_)) => returned += 1,
            Ev::Reached => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(keeper.log(), ["offer(1)"], "neither waiter was offered");
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    let manifest = g.run.finish_checked();
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (3, 2));
    assert_eq!(keep_failures(&manifest), [silence(1500), "RS-44d: 2 kept waveforms were not written when the Manifest was assembled".to_owned()]);
    assert!(manifest.termination.cleanup_failures.iter().all(|failure| !failure.timed_out), "{:?}", manifest.termination.cleanup_failures);
}

#[test]
fn rs_44d_a_waveform_deciding_after_the_silence_is_released_even_when_the_backlog_has_drained() {
    // A(3) is offered; B(2) waits behind it and its bound (300 ms) passes: keeping stops. C(1) was accepted before that and is held before its decision. A is answered (nothing is unwritten any more, so C
    // would fit) and only then C decides: it is released, never offered, because keeping stopped.
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start(with_wait(limits(3, BIG, 4096), 300), &keeper);
    let (events, rx) = mpsc::channel();
    let _seen = watch_waits(&g.start, &events);
    let hold = gate();
    let _open = OpenOnDrop(hold.clone());
    let hand_overs = Arc::new(Mutex::new(0));
    let (hook_events, hook_gate) = (events.clone(), hold.clone());
    g.start.on_hand_over(move || {
        let mut n = hand_overs.lock().unwrap_or_else(|e| e.into_inner());
        *n += 1;
        if *n == 2 {
            drop(n);
            let _ = hook_events.send(Ev::HandOver);
            wait(&hook_gate);
        }
    });
    g.burst(&units(3, 1)).expect("A is admitted and offered");
    assert_eq!(keeper.next_offered(), 1);
    // C is accepted and held before its decision first, so no wait of B's bound can come before it.
    g.submit_from_helper("C", &units(1, 3), &events);
    let ev = next(&rx);
    assert!(matches!(ev, Ev::HandOver), "C is accepted and held before its decision: {ev:?}");
    g.submit_from_helper("B", &units(2, 2), &events);
    assert!(matches!(next(&rx), Ev::Reached), "B parks");
    loop {
        match next(&rx) {
            Ev::Reached => {}
            Ev::Submitted("B", Ok(_)) => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    open(&hold);
    loop {
        match next(&rx) {
            Ev::Reached => {}
            Ev::Submitted("C", Ok(_)) => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(keeper.log(), ["offer(1)", "written(1)"], "C was never offered");
    let manifest = g.run.finish_checked();
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (3, 2));
}

#[test]
fn rs_44d_a_push_in_the_start_round_to_a_wedged_keeper_does_not_hold_the_start() {
    // The Executor's first step, taken by the start round before the Run has a handle, pushes A(3) (offered, the keeper never answers), B(2) (waits behind A) and C(1). Bounded by 10 s here, which the
    // unbounded wait would pass: `start_spec_run` never returned. With the wait's bound at 300 ms B's wait ends, keeping stops for the Run, and C is not kept either.
    let (a, b, c) = (units(3, 1), units(2, 2), units(1, 3));
    let keeper = TestKeeper::new(Mode::Hold);
    let (spec, profile) = docs("keep", false);
    let probe = Probe::new();
    let Rig { root, mut assembly } = rig();
    assembly.set_generated_limits(with_wait(limits(3, BIG, 4096), 300));
    assembly.keeper = Some(keeper.keeper());
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    let pushes = vec![
        Push::Generated(tx_burst(root, "radio/tx", 10, a.reference()), a.clone()),
        Push::Generated(tx_burst(root, "radio/tx", 11, b.reference()), b.clone()),
        Push::Generated(tx_burst(root, "radio/tx", 12, c.reference()), c.clone()),
    ];
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting_pushes(pushes).pushing_in_the_start_round()));
    let (started, start_result) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = started.send(start_spec_run(&spec, &profile, assembly));
    });
    let run = start_result.recv_timeout(Wall::from_secs(10)).unwrap_or_else(|_| panic!("the 10 s bound: start_spec_run did not return")).expect("the Run starts");
    assert_eq!(keeper.log(), ["offer(1)"], "B and C were never offered");
    assert_eq!(probe.with_prefix("x:push:ok:").len(), 3, "every push returned an id: {:?}", probe.lines());
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    let manifest = run.finish_checked();
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (3, 2), "B and every later waveform count as not kept");
    assert_eq!(keep_failures(&manifest), [silence(300), "RS-44d: 1 kept waveforms were not written when the Manifest was assembled".to_owned()]);
    assert!(manifest.termination.cleanup_failures.iter().all(|failure| !failure.timed_out), "{:?}", manifest.termination.cleanup_failures);
}

#[test]
fn rs_44d_a_wedged_keeper_does_not_hold_a_detached_sessions_advance() {
    // A Session with a Detached Lease: nothing but the control thread's own return can end a wait inside `advance_to` (a client stop, `finish` and the lease check all take `&mut` of the handle). The
    // push on C waits behind A for the bound (300 ms) and `advance_to` returns; `finish` then gives the Manifest. Bounded by the helper's 10 s `Advanced` event.
    let (a, b) = (units(3, 1), units(2, 2));
    let keeper = TestKeeper::new(Mode::Hold);
    let probe = Probe::new();
    let Rig { root, mut assembly } = rig();
    assembly.set_generated_limits(with_wait(limits(3, BIG, 4096), 300));
    assembly.keeper = Some(keeper.keeper());
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    let pushes = vec![Push::Generated(tx_burst(root, "radio/tx", 10, a.reference()), a.clone()), Push::Generated(tx_burst(root, "radio/tx", 11, b.reference()), b.clone())];
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting_pushes(pushes)));
    let lease = Lease::detached(60_000, false, "token", &*assembly.host_clock).expect("a Detached Lease");
    let (spec, profile) = docs("count", false);
    let fragment = serde_json::json!({ "version": 1, "graph": spec["graph"], "policies": { "generated_waveforms": "keep" } });
    let initial = [(Ident::parse("radio").unwrap(), [(ezsdr_kernel::spec::Key::parse("test.count").unwrap(), ezsdr_kernel::spec::Scalar::Int(2))].into_iter().collect())].into_iter().collect();
    let run = connect_session_spec(&profile, &initial, Some(&fragment), assembly, lease).expect("the session_spec parses");
    let (events, rx) = mpsc::channel();
    let finish = drive(run, root, &events);
    assert!(matches!(next(&rx), Ev::Advanced(Ok(()))), "advance_to returned after the bound");
    assert_eq!(keeper.log(), ["offer(1)"], "B was not offered");
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    finish.send(()).unwrap();
    let manifest = manifest_of(&rx);
    assert_eq!(kept_uris(&manifest), ["mem:1"]);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (2, 1));
    assert_eq!(keep_failures(&manifest), [silence(300), "RS-44d: 1 kept waveforms were not written when the Manifest was assembled".to_owned()]);
}

#[test]
fn rs_44d_a_keeper_that_answers_inside_the_bound_keeps_the_waveform_without_a_failure() {
    // The wait is observed (the hook's `Reached`), and only then does the test open A's gate: B is offered and kept, and no failure is recorded, the bound (30 s here, above any runner's load) never being reached.
    let (a, b) = (units(2, 1), units(2, 2));
    let keeper = TestKeeper::new(Mode::Hold);
    let g = start_with(
        limits(3, BIG, 4096),
        Some(&keeper),
        |_| {},
        |executor, root| {
            executor.submitting_pushes(vec![Push::Generated(tx_burst(root, "radio/tx", 10, a.reference()), a.clone()), Push::Generated(tx_burst(root, "radio/tx", 11, b.reference()), b.clone())])
        },
    );
    let (events, rx) = mpsc::channel();
    let _seen = watch_waits(&g.start, &events);
    let finish = drive(g.run, g.root, &events);
    assert!(matches!(next(&rx), Ev::Reached), "B waits for A");
    keeper.release(1);
    assert_eq!(keeper.next_answered(), (1, true));
    assert_eq!((keeper.next_offered(), keeper.next_offered()), (1, 2));
    keeper.release(2);
    assert_eq!(keeper.next_answered(), (2, true));
    finish.send(()).unwrap();
    let manifest = manifest_of(&rx);
    assert_eq!(kept_uris(&manifest), ["mem:1", "mem:2"]);
    assert_eq!(manifest.generated_waveforms.not_kept, 0);
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
}

#[test]
fn rs_44d_a_waveform_dropped_at_the_freeze_is_still_kept() {
    // Sequence 3's keep half, on the device-paced rig of `rs_44b_bytes_discarded_at_the_freeze_leave_the_count`: G1 is taken and held by the Provider, G2 stays queued, the data thread's early stop and the
    // cleanup's `FreezeDispatch` discard G2. Both waveforms were accepted at admission and offered to the keeper then, so both are kept: admitted, not sent, is still a waveform the Run generated.
    let probe = Probe::new();
    let loss = gate();
    let _release_loss = OpenOnDrop(loss.clone());
    let (mut spec, profile) = support::executor_docs();
    spec["policies"] = serde_json::json!({ "generated_waveforms": "keep" });
    let keeper = TestKeeper::new(Mode::Immediate);
    let mut assembly = support::provider(support::paced().assembly, "radio", support::ThreadedProvider::new("radio", "radio", &probe).declaring_tx().never_finishing().losing_device_on(loss.clone()));
    assembly.keeper = Some(keeper.keeper());
    let slot: SubmitterSlot = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let started = start_on_worker(&probe, |_, _| {}, move || start_spec_run(&spec, &profile, assembly));
    let run = started.finish();
    let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
    let at = run.start_instant().expect("the Run was armed");
    let (g1, g2) = (units(5, 1), units(5, 2));
    paced_burst(&submitter, at, &g1).expect("G1 is admitted");
    assert!(probe.wait_for("radio:took:TxBurst", Wall::from_secs(10)), "the Provider did not take G1 within 10 s");
    let id2 = paced_burst(&submitter, at, &g2).expect("G2 is admitted while G1 is held");
    open(&loss);
    let (manifest_tx, manifest_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = manifest_tx.send(run.finish_checked());
    });
    let manifest = manifest_rx.recv_timeout(Wall::from_secs(10)).unwrap_or_else(|_| panic!("the 10 s bound: the Run did not finish"));
    assert_eq!(manifest.termination.undelivered, vec![id2], "G2 only: G1 was taken");
    assert_eq!(kept_uris(&manifest), ["mem:1", "mem:2"], "the discarded waveform is kept too");
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (2, 0));
    assert!(keep_failures(&manifest).is_empty(), "{:?}", manifest.termination.cleanup_failures);
}

#[test]
fn rs_44d_a_burst_refused_at_its_target_is_never_accepted_for_keeping() {
    // Step 7 refuses a target the Provider does not declare: nothing is accepted or offered, and the next waveform is the first file (`generated_0`).
    let keeper = TestKeeper::new(Mode::Immediate);
    let g = start(limits(BIG, BIG, 4096), &keeper);
    let refused = units(1, 1);
    let violations = g.submitter.submit_generated(tx_burst(g.root, "radio/other", 10, refused.reference()), refused.clone()).expect_err("refused at its target");
    assert_eq!(violations[0].check.to_string(), "ezsdr.target");
    assert!(keeper.log().is_empty(), "{:?}", keeper.log());
    g.burst(&units(1, 2)).expect("admitted");
    let manifest = g.run.finish_checked();
    assert_eq!(kept_ids(&manifest), ["generated_0"]);
    assert_eq!(kept_uris(&manifest), ["mem:2"]);
    assert_eq!((manifest.generated_waveforms.admitted, manifest.generated_waveforms.not_kept), (1, 0));
}
