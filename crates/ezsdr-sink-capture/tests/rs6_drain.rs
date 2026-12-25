//! HD-11 and RS-6 at Run level (#141 step 2): a device-paced Run ends with a backlog in the capture Sink's link far above what
//! 16 blocks a round could drain inside `STEP_ROUND_CAP`, and the orderly cleaning round still empties it; an abort drains nothing.
//! The real coordinator, the real `CaptureSink`, the Kernel's own test doubles for the Authority, the Provider and the link.
//! Waits are conditions with an expiry a right run never reaches; no assertion reads a clock.

// The Kernel's test doubles (`WallAuthority`, `ThreadedProvider`, `Probe`, a link Module), included as the Kernel's own tests do (precedent: `ezsdr-acceptance/tests/parity.rs`).
// This test depends on the whole of that `tests/support/mod.rs` and its submodules: a change there is checked by this crate's tests too.
#[path = "../../ezsdr-kernel/tests/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration as Wall;

use ezsdr_kernel::binding::AdmissionCheckRegistry;
use ezsdr_kernel::coordinator::{connect_session_spec, start_spec_run};
use ezsdr_kernel::event::{EventKind, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::manifest::{ArtifactRef, Manifest};
use ezsdr_kernel::module_api::{Endpoint, Factories, ModuleError, PrepareContext, Sink, SinkDescriptor, StepOutcome, StopMode};
use ezsdr_kernel::plan::{Fragment, PrepareReport};
use ezsdr_kernel::run::{CleanupMode, Lease, RunState, Stage, StopCause, Termination};
use ezsdr_kernel::session::{Outcome, SessionAction};
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::stream::{BackPressure, BlockRef, ContinuityMap, DataLink, DropCarry, Gap, GapCause, PublishOutcome, Segment};
use ezsdr_kernel::time::TimePoint;
use support::start_window::{Gate, OpenOnDrop, gate, infra, open, wait};
use support::{FinishChecked, Probe, TestLinkModule, ThreadedProvider, mref, paced, provider};

const CAPACITY: u32 = 20_000;
const BLOCK: u32 = 8;
/// A request larger than every block the Run delivers, so the capture is still open (`partial`) at the end.
const WANTED: u64 = 1_000_000;

/// A directory under `/tmp` removed when the test ends, a panic included.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        TempDir(std::env::temp_dir().join(format!("ezsdr-rs6-{name}-{}", std::process::id())))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Receives by the data thread (`taken`), by any other thread (`cleaned`: the cleaning round) and the cleaned count when `Sink::stop` was called.
#[derive(Clone, Default)]
struct Counts {
    taken: Arc<AtomicU64>,
    cleaned: Arc<AtomicU64>,
    at_stop: Arc<AtomicU64>,
}

/// Hands the data thread at most `allow` blocks and every other thread as many as it asks for, so a backlog stands at the join (RS-6 step 3).
/// `carry` is what the link reports as its drop carry, if set.
struct GatedLink {
    inner: Arc<dyn DataLink>,
    allow: u64,
    counts: Counts,
    carry: Option<DropCarry>,
}

impl DataLink for GatedLink {
    fn publish(&self, block: BlockRef) -> PublishOutcome {
        self.inner.publish(block)
    }

    fn receive(&self) -> Option<(BlockRef, DropCarry)> {
        // KC-46's one data thread; the cleaning round runs on a worker.
        if std::thread::current().name() == Some("ezsdr-data") {
            if self.counts.taken.load(Ordering::SeqCst) >= self.allow {
                return None;
            }
            let item = self.inner.receive()?;
            self.counts.taken.fetch_add(1, Ordering::SeqCst);
            return Some(item);
        }
        let item = self.inner.receive()?;
        self.counts.cleaned.fetch_add(1, Ordering::SeqCst);
        Some(item)
    }

    fn drops(&self) -> u64 {
        self.inner.drops()
    }

    fn take_drop_carry(&self) -> DropCarry {
        self.carry.unwrap_or_else(|| self.inner.take_drop_carry())
    }

    fn policy(&self) -> BackPressure {
        self.inner.policy()
    }
}

/// The real Sink behind a [`GatedLink`].
struct GatedSink {
    inner: ezsdr_sink_capture::CaptureSink,
    allow: u64,
    counts: Counts,
    carry: Option<DropCarry>,
    /// The data thread's first step waits here (KC-21a: a step that does not return).
    hold: Option<Gate>,
}

impl Sink for GatedSink {
    fn descriptor(&self) -> &SinkDescriptor {
        self.inner.descriptor()
    }

    fn prepare(&mut self, fragment: &Fragment, mut ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        for attached in &mut ctx.links {
            if let Endpoint::StreamIn(link) = &attached.endpoint {
                attached.endpoint = Endpoint::StreamIn(Arc::new(GatedLink { inner: link.clone(), allow: self.allow, counts: self.counts.clone(), carry: self.carry }));
            }
        }
        self.inner.prepare(fragment, ctx)
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        self.inner.arm()
    }

    fn start(&mut self) -> Result<(), ModuleError> {
        self.inner.start()
    }

    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        if let Some(hold) = &self.hold {
            wait(hold);
        }
        self.inner.step(until)
    }

    fn stop(&mut self, mode: StopMode) -> Result<Vec<ArtifactRef>, ModuleError> {
        self.counts.at_stop.store(self.counts.cleaned.load(Ordering::SeqCst), Ordering::SeqCst);
        self.inner.stop(mode)
    }

    fn cleanup(&mut self) {
        self.inner.cleanup()
    }
}

/// A device-paced Run of `radio` feeding the capture Sink `rec` through a 20 000-block link.
fn start(probe: &Probe, radio: ThreadedProvider, allow: u64, carry: Option<DropCarry>, dir: &std::path::Path) -> (ezsdr_kernel::coordinator::RunHandle, Counts) {
    start_with(probe, radio, allow, carry, dir, None)
}

/// As [`start`]; with a `hold`, a Session instead of a Spec Run, whose Sink's first step waits for the gate.
fn start_with(probe: &Probe, radio: ThreadedProvider, allow: u64, carry: Option<DropCarry>, dir: &std::path::Path, hold: Option<Gate>) -> (ezsdr_kernel::coordinator::RunHandle, Counts) {
    let (mut spec, mut profile) = support::output_docs(CAPACITY);
    spec["requirements"]["vocabularies"] = serde_json::json!([{ "id": "test", "major": 1 }, { "id": "sink", "major": 1 }]);
    spec["outputs"][0]["kind"] = "sink.capture".into();
    spec["outputs"][0]["params"] = serde_json::json!({ "sink.capture_samples": WANTED });
    profile["bindings"]["rec"] = serde_json::json!({
        "module": { "id": "ezsdr.sink.capture", "version": { "major": 1, "minor": 2, "patch": 0 } },
        "selector": { "dir": dir.to_string_lossy() }
    });
    let mut assembly = provider(paced().assembly, "radio", radio);
    let mut checks = AdmissionCheckRegistry::new();
    ezsdr_sink::register(&mut assembly.registry, &mut checks, &mut assembly.kinds).expect("the sink Vocabulary registers once");
    assembly.registry.register(ezsdr_sink_capture::descriptor(), Factories { sink: true, ..Factories::default() }).expect("the capture Module registers once");
    let counts = Counts::default();
    let sink = GatedSink {
        inner: ezsdr_sink_capture::CaptureSink::from_binding(&serde_json::from_value(profile["bindings"]["rec"].clone()).expect("a Binding")).expect("a valid binding"),
        allow,
        counts: counts.clone(),
        carry,
        hold: hold.clone(),
    };
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(sink));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(probe)));
    if hold.is_some() {
        // A recorder with a `feed` is the Session's output (EA-10); no Spec output names it.
        profile["bindings"]["rec"]["feed"] = spec["outputs"][0]["feed"].clone();
        let session_spec = serde_json::json!({ "version": 1, "graph": { "components": {} } });
        return (connect_session_spec(&profile, &Default::default(), Some(&session_spec), assembly, Lease::attached()).expect("the Session connects"), counts);
    }
    (start_spec_run(&spec, &profile, assembly).expect("the Run starts"), counts)
}

fn artifact(manifest: &Manifest) -> &ArtifactRef {
    let artifacts = &manifest.artifacts[&Ident::parse("rec").unwrap()];
    assert_eq!(artifacts.len(), 1);
    &artifacts[0]
}

/// The file the capture wrote, read back and checked against the artifact's size and hash.
fn file_bytes(artifact: &ArtifactRef) -> Vec<u8> {
    let bytes = std::fs::read(artifact.uri.strip_prefix("file://").expect("a file URI")).expect("the capture file");
    assert_eq!((bytes.len() as u64, Some(ContentHash::of_bytes(&bytes))), (artifact.size_bytes, artifact.hash.clone()));
    bytes
}

#[test]
fn hd_11_an_orderly_end_drains_a_backlog_far_above_a_fixed_bound_of_the_cleaning_round() {
    let dir = TempDir::new("orderly");
    let probe = Probe::new();
    // 20 000 blocks reach the link while the Provider stops, and the data thread takes none: the cleaning round drains all of them.
    let radio = ThreadedProvider::new("radio", "radio", &probe).publishing(BLOCK, Wall::from_secs(3_600)).with_stop_tail(CAPACITY);
    let (run, counts) = start(&probe, radio, 0, None, &dir.0);
    let manifest = run.finish();
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert!(manifest.termination.also.is_empty() && manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination);
    let livelock = EventKind::parse(EventKind::STEP_LIVELOCK).unwrap();
    assert!(!manifest.events.delivered.iter().any(|event| event.kind == livelock), "STEP_LIVELOCK: the drain did not fit the round cap");
    assert_eq!(counts.taken.load(Ordering::SeqCst), 0, "the backlog stood at the join");
    // Every block was received by the cleaning round, and before `Sink::stop` (RS-6 step 3, then step 4).
    let backlog = u64::from(CAPACITY);
    assert_eq!((counts.cleaned.load(Ordering::SeqCst), counts.at_stop.load(Ordering::SeqCst)), (backlog, backlog));
    let artifact = artifact(&manifest);
    assert!(artifact.partial);
    let bytes = backlog * u64::from(BLOCK) * 8;
    assert_eq!(file_bytes(artifact), vec![0_u8; bytes as usize], "every block of the backlog is in the capture");
    let map = &artifact.continuity[0];
    let (first, len) = (map.first.ticks_in(map.domain).unwrap(), backlog * u64::from(BLOCK));
    let end = TimePoint::new(map.domain, first + len as i64);
    assert_eq!(
        artifact.continuity,
        [ContinuityMap { domain: map.domain, channels: 1, valid: vec![vec![Segment { start: map.first, len }]], gaps: vec![], channel_gaps: vec![], first: map.first, end }]
    );
    assert_eq!(manifest.links.iter().map(|link| link.drops).collect::<Vec<_>>(), [Some(0)]);
}

#[test]
fn hd_11_an_abort_leaves_the_backlog_unread() {
    let dir = TempDir::new("abort");
    let probe = Probe::new();
    let loss = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    // Blocks arrive every 5 ms and the data thread takes the first three; the device is then lost (a Policy abort) and the Provider's stop adds 20 more.
    // The link reports a carry of 2 dropped blocks, which `Sink::stop` takes as the capture's trailing carry.
    let radio = ThreadedProvider::new("radio", "radio", &probe).publishing(BLOCK, Wall::from_millis(5)).with_stop_tail(20).losing_device_on(loss.clone());
    let (run, counts) = start(&probe, radio, 3, Some(DropCarry { flags: ezsdr_kernel::stream::BlockFlags::NONE, lost: None, blocks: 2 }), &dir.0);
    let expiry = Wall::from_secs(30);
    let begun = std::time::Instant::now();
    while counts.taken.load(Ordering::SeqCst) < 3 {
        assert!(begun.elapsed() < expiry, "the data thread took {} blocks", counts.taken.load(Ordering::SeqCst));
        std::thread::yield_now();
    }
    *loss.0.lock().unwrap() = true;
    loss.1.notify_all();
    assert!(probe.wait_for_count("radio:tail", 20, expiry), "{:?}", probe.lines());
    let manifest = run.finish();
    assert!(manifest.run.transitions.iter().any(|t| matches!(t.state, RunState::Stopping { mode: CleanupMode::Abort })), "{:?}", manifest.run.transitions);
    assert_eq!(counts.cleaned.load(Ordering::SeqCst), 0, "an abort receives nothing more");
    let artifact = artifact(&manifest);
    assert!(artifact.partial);
    let len = 3 * u64::from(BLOCK);
    assert_eq!(file_bytes(artifact), vec![0_u8; (len * 8) as usize], "the prefix the data thread took, and no cleaning drain");
    let map = &artifact.continuity[0];
    let end = TimePoint::new(map.domain, map.first.ticks_in(map.domain).unwrap() + len as i64);
    let gap = Gap { start: end, len: 0, lost: None, cause: GapCause::LinkDrop {}, link_dropped: 2 };
    assert_eq!(
        artifact.continuity,
        [ContinuityMap { domain: map.domain, channels: 1, valid: vec![vec![Segment { start: map.first, len }]], gaps: vec![gap], channel_gaps: vec![], first: map.first, end }]
    );
}

#[test]
fn kc_21a_a_blocked_data_thread_fails_a_capture_cancel_submit() {
    // F1-19, KC-21a, HD-11: `sink.cancel` is a submit like any Sink verb, so while the data thread is held in the capture Sink's step the wait for the Sink's Action ends in
    // `Failed { run }`, whatever the cancel would have answered; a client that cancels a timed-out request on a stuck Run gets `ended`, never a hang. The real 5 s is the Run's
    // own: the test waits for its consequence (the Provider's stop) as a condition and asserts no elapsed time.
    let dir = TempDir::new("blocked-cancel");
    let probe = Probe::new();
    let hold = gate();
    let _open = OpenOnDrop(hold.clone());
    let radio = ThreadedProvider::new("radio", "radio", &probe).publishing(BLOCK, Wall::from_millis(5));
    let (mut run, _) = start_with(&probe, radio, u64::MAX, None, &dir.0, Some(hold.clone()));
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let cancel = SessionAction::Vocabulary {
        ns: support::ns("sink"),
        verb: Ident::parse("cancel").unwrap(),
        target: Target::Output { output: Ident::parse("rec").unwrap() },
        at: None,
        params: [(ezsdr_kernel::spec::Key::parse("sink.request").unwrap(), 1_i64.into())].into_iter().collect(),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let entry = run.submit(cancel, None);
        let _ = tx.send(entry);
        run
    });
    assert!(probe.wait_for("radio:stop", Wall::from_secs(60)), "{}", infra("the Run did not abort within 60 s"));
    assert!(rx.try_recv().is_err(), "`submit` returned while the Sink's step was held: cleanup joins the data thread (KC-46c)");
    open(&hold);
    let entry = rx.recv_timeout(Wall::from_secs(10)).unwrap_or_else(|_| panic!("{}", infra("`submit` did not return within 10 s of the hold's opening"))).unwrap();
    let Outcome::Admitted { dispatched, .. } = entry.outcome else { panic!("{entry:?}") };
    let manifest = worker.join().unwrap().finish_checked();
    let Termination::Failed { stage: Stage::Run, reason } = &manifest.termination.reason else { panic!("{:?}", manifest.termination.reason) };
    assert!(reason.starts_with("KC-21a: rec did not finish its Actions within 5000 ms"), "{reason}");
    assert_eq!(manifest.termination.undelivered, dispatched, "the cancel the Sink never took");
}
