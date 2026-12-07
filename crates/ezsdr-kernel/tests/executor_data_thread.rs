//! Phase 10 stage B, the Kernel's part (B-1): a native Executor's components are stepped by the coordinator's one data thread in the device-paced classes (KC-46), their
//! `PROCESSOR_DEADLINE_MISS` events come from a `component` source with a counter row each (RS-31, RS-34a, KC-8), and what stays true of that thread: a blocked step fails
//! a client's submit (KC-21a), cleanup joins the thread before any Executor stops (KC-46c, RS-6 step 3), and a Detached Lease's expiry waits for a blocked pass (KC-36).
//!
//! No verdict is a wall interval. A positive wait is a condition with a 10 s expiry that fails through `infra` and is meant to be a hundred times what the right
//! behaviour takes; the one real 5 s is KC-21a's own, which the Run enforces and the test waits for as a condition. The one bounded negative wait (B8a, 200 ms) only
//! bounds how fast a regression is caught; a correct Run passes it whatever the window.

mod support;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration as Wall;

use ezsdr_kernel::coordinator::lock_record::{self, Held};
use ezsdr_kernel::coordinator::start_probe::{self, FreezePoint, Point};
use ezsdr_kernel::coordinator::{RunHandle, connect_session_spec, start_spec_run};
use ezsdr_kernel::event::{EventKind, EventSink, EventSource, ProcessorDeadlineMissPayload, Severity, Target};
use ezsdr_kernel::id::IslandId;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::module_api::{Executor, ExecutorDescriptor, IslandDecl, ModuleError, PrepareContext, StepOutcome, StopMode};
use ezsdr_kernel::plan::PrepareReport;
use ezsdr_kernel::run::{CleanupStep, Lease, RunState, Stage, StopCause, Termination};
use ezsdr_kernel::session::{Outcome, SessionAction};
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::time::TimePoint;
use support::start_window::{Gate, OpenOnDrop, SubmitterSlot, gate, infra, open, wait};
use support::{FakeHostClock, FinishChecked, Probe, ProbeExecutor, RecordingSink, ThreadedProvider, executor_docs, ns, output_docs, paced, provider, sink, with_events_bound};

// ---------------------------------------------------------------- fixtures

const TEN: Wall = Wall::from_secs(10);

fn ident(name: &str) -> Ident {
    Ident::parse(name).unwrap()
}

fn miss() -> EventKind {
    EventKind::parse(EventKind::PROCESSOR_DEADLINE_MISS).unwrap()
}

fn component(name: &str) -> EventSource {
    EventSource::Component { island: IslandId::local(0), component: ident(name) }
}

/// `executor_docs` (one budgeted component `c1` on Island 0 of the Executor `exec`) with the extra budgeted `components` in the same Island, and the Spec output `rec`
/// fed from `radio.rx`.
fn docs(extra: &[&str]) -> (serde_json::Value, serde_json::Value) {
    let (mut spec, mut profile) = executor_docs();
    let (output_spec, output_profile) = output_docs(64);
    spec["outputs"] = output_spec["outputs"].clone();
    profile["bindings"]["rec"] = output_profile["bindings"]["rec"].clone();
    profile["placements"]["links"] = output_profile["placements"]["links"].clone();
    for name in extra {
        let mut c = spec["graph"]["components"]["c1"].clone();
        c["id"] = serde_json::json!(name);
        c["impl"]["id"] = serde_json::json!(name);
        spec["graph"]["components"][name] = c;
        profile["placements"]["islands"][0]["components"].as_array_mut().unwrap().push(serde_json::json!({ "component": name, "memory_domain": { "node": 0, "local": 0 } }));
    }
    (spec, profile)
}

/// A device-paced Spec Run of `docs` with `executor` as `exec` and `rec` as the Sink.
fn start(spec: &serde_json::Value, profile: &serde_json::Value, probe: &Probe, executor: impl Executor + 'static, recorder: RecordingSink) -> RunHandle {
    let mut assembly = sink(provider(paced().assembly, "radio", ThreadedProvider::new("radio", "radio", probe)), recorder, probe);
    assembly.executors.insert(ident("exec"), Box::new(executor));
    let run = start_spec_run(spec, profile, assembly).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    run
}

fn first_step_tick(probe: &Probe) -> i64 {
    probe.with_prefix("x:step:").first().expect("the Executor stepped").trim_start_matches("x:step:").parse().unwrap()
}

// ---------------------------------------------------------------- doubles

/// One call a [`Timeline`] saw, with the thread it ran on and the coordinator locks that thread held (KC-24a).
#[derive(Clone, Debug)]
struct Entry {
    what: &'static str,
    thread: std::thread::ThreadId,
    name: Option<String>,
    held: Held,
    /// Whether a `step` of the Executor was in progress when this was noted.
    in_step: bool,
}

#[derive(Clone, Default)]
struct Timeline {
    entries: Arc<Mutex<Vec<Entry>>>,
    in_step: Arc<AtomicBool>,
}

impl Timeline {
    fn note(&self, what: &'static str) {
        let thread = std::thread::current();
        let entry = Entry { what, thread: thread.id(), name: thread.name().map(str::to_owned), held: lock_record::held(), in_step: self.in_step.load(Ordering::SeqCst) };
        self.entries.lock().unwrap().push(entry);
    }

    fn entries(&self) -> Vec<Entry> {
        self.entries.lock().unwrap().clone()
    }

    fn position(&self, what: &str) -> Vec<usize> {
        self.entries().iter().enumerate().filter(|(_, e)| e.what == what).map(|(i, _)| i).collect()
    }
}

/// A [`ProbeExecutor`] whose first `step` blocks on `hold` until the test opens it, and which notes its calls on a [`Timeline`]. Its probe lines are the inner double's, under the
/// name `x`, plus `x:entered` when the first step is inside the hold.
struct GatedExecutor {
    inner: ProbeExecutor,
    timeline: Timeline,
    hold: Gate,
    probe: Probe,
    held_once: bool,
}

impl GatedExecutor {
    fn new(probe: &Probe, timeline: &Timeline, hold: &Gate) -> GatedExecutor {
        GatedExecutor::around(ProbeExecutor::new("x", probe), probe, timeline, hold)
    }

    fn around(inner: ProbeExecutor, probe: &Probe, timeline: &Timeline, hold: &Gate) -> GatedExecutor {
        GatedExecutor { inner, timeline: timeline.clone(), hold: hold.clone(), probe: probe.clone(), held_once: false }
    }
}

impl Executor for GatedExecutor {
    fn descriptor(&self) -> &ExecutorDescriptor {
        self.inner.descriptor()
    }

    fn prepare(&mut self, island: &IslandDecl, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        self.timeline.note("prepare");
        self.inner.prepare(island, ctx)
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        self.inner.arm()
    }

    fn start(&mut self) -> Result<(), ModuleError> {
        self.inner.start()
    }

    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        self.timeline.in_step.store(true, Ordering::SeqCst);
        self.timeline.note("step");
        if !self.held_once {
            self.held_once = true;
            self.probe.record("x:entered");
            wait(&self.hold);
            self.timeline.note("step_released");
        }
        let outcome = self.inner.step(until);
        self.timeline.in_step.store(false, Ordering::SeqCst);
        outcome
    }

    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        self.timeline.note("stop");
        self.inner.stop(mode)
    }

    fn cleanup(&mut self) {
        self.timeline.note("cleanup");
        self.inner.cleanup()
    }
}

/// A [`ProbeExecutor`] that emits, on the hot path, one `PROCESSOR_DEADLINE_MISS` per step: first `repeats` of component `c1`, then one of `c2`, each carrying a 16-byte payload,
/// and then nothing. No clock: the counts are scripted.
struct ScriptedMissExecutor {
    inner: ProbeExecutor,
    probe: Probe,
    events: Option<(Arc<dyn EventSink>, ezsdr_kernel::event::EventHandle, ezsdr_kernel::event::EventHandle)>,
    steps: usize,
    repeats: usize,
}

impl ScriptedMissExecutor {
    fn new(probe: &Probe, repeats: usize) -> ScriptedMissExecutor {
        ScriptedMissExecutor { inner: ProbeExecutor::new("x", probe), probe: probe.clone(), events: None, steps: 0, repeats }
    }
}

impl Executor for ScriptedMissExecutor {
    fn descriptor(&self) -> &ExecutorDescriptor {
        self.inner.descriptor()
    }

    fn prepare(&mut self, island: &IslandDecl, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        let events = ctx.events.clone();
        let handle = |name: &str| events.resolve(&component(name), &miss()).map_err(|e| ModuleError::rejected(format!("test: {e}")));
        self.events = Some((events.clone(), handle("c1")?, handle("c2")?));
        self.inner.prepare(island, ctx)
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        self.inner.arm()
    }

    fn start(&mut self) -> Result<(), ModuleError> {
        self.inner.start()
    }

    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        let (events, a, b) = self.events.as_ref().expect("prepared");
        let handle = match self.steps {
            n if n < self.repeats => Some(*a),
            n if n == self.repeats => Some(*b),
            _ => None,
        };
        if let Some(handle) = handle {
            let payload = ProcessorDeadlineMissPayload { budget_ns: 1_000, elapsed_ns: 2_000 + self.steps as u64 }.to_hot();
            events.emit(handle, until, Severity::Warning, &payload).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
            self.steps += 1;
            if self.steps > self.repeats {
                self.probe.record("x:scripted_done");
            }
        }
        self.inner.step(until).map(|outcome| StepOutcome { progressed: outcome.progressed || handle.is_some() })
    }

    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        self.inner.stop(mode)
    }

    fn cleanup(&mut self) {
        self.inner.cleanup()
    }
}

// ---------------------------------------------------------------- B9 through the coordinator: each Island's view admits its own components only

/// A [`ProbeExecutor`] that, in each `prepare` (one per Island), tries to resolve the `PROCESSOR_DEADLINE_MISS` source of its own component (`c1` on Island 0, `c2` on Island 1)
/// and of the other Island's component under both Islands' ids, and records each verdict.
struct CrossIslandExecutor(ProbeExecutor, Probe);

impl Executor for CrossIslandExecutor {
    fn descriptor(&self) -> &ExecutorDescriptor {
        self.0.descriptor()
    }

    fn prepare(&mut self, island: &IslandDecl, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        let local = island.id.local;
        let (own, other) = if local == 0 { ("c1", "c2") } else { ("c2", "c1") };
        let verdict = |island: u32, name: &str| ctx.events.resolve(&EventSource::Component { island: IslandId::local(island), component: ident(name) }, &miss()).is_ok();
        self.1.record(format!("x:island_{local}:own={}:other_here={}:other_there={}", verdict(local, own), verdict(local, other), verdict(1 - local, other)));
        self.0.prepare(island, ctx)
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

    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        self.0.stop(mode)
    }

    fn cleanup(&mut self) {
        self.0.cleanup()
    }
}

#[test]
fn rs_32_each_islands_view_admits_the_components_placed_in_that_island_only() {
    // RS-32 through the coordinator: `c1` is placed on Island 0 and `c2` on Island 1 of one Executor. Each Island's view admits its own component under its own Island id and
    // refuses the other Island's component under either id, so a coordinator that hands every view the union of the Islands' members is seen.
    let probe = Probe::new();
    let (mut spec, mut profile) = docs(&[]);
    let mut second = spec["graph"]["components"]["c1"].clone();
    second["id"] = serde_json::json!("c2");
    second["impl"]["id"] = serde_json::json!("c2");
    spec["graph"]["components"]["c2"] = second;
    profile["placements"]["islands"].as_array_mut().unwrap().push(serde_json::json!({
        "id": { "node": 0, "local": 1 }, "executor": "exec",
        "components": [{ "component": "c2", "memory_domain": { "node": 0, "local": 0 } }]
    }));
    let executor = CrossIslandExecutor(ProbeExecutor::new("x", &probe), probe.clone());
    let run = start(&spec, &profile, &probe, executor, RecordingSink::new("rec", &probe));
    let lines = probe.with_prefix("x:island_");
    run.finish_checked();
    assert_eq!(lines.len(), 2, "one prepare per Island: {lines:?}");
    assert!(lines.contains(&"x:island_0:own=true:other_here=false:other_there=false".to_owned()), "{lines:?}");
    assert!(lines.contains(&"x:island_1:own=true:other_here=false:other_there=false".to_owned()), "{lines:?}");
}

// ---------------------------------------------------------------- B3m: the stamp marks the artifacts open then

#[test]
fn rs_30_a_miss_stamped_at_the_pass_instant_marks_only_the_artifacts_open_then_and_the_run_continues() {
    // RS-30, KC-42: the Executor stamps its miss at the `until` its step was given, an instant of the primary root. Three artifacts: one that ended before any pass
    // instant, one that holds every non-negative one, one that opens after every one. No timing decides which is which. The Run is not ended by the miss (RS-28's
    // default reaction is `mark_artifact`) and the data thread goes on stepping.
    let probe = Probe::new();
    let (spec, profile) = docs(&[]);
    let executor = ProbeExecutor::new("x", &probe).emitting_from(component("c1"), EventKind::PROCESSOR_DEADLINE_MISS, Severity::Warning);
    let spans = [(-10, -5), (-10, i64::MAX / 2), (i64::MAX / 4, i64::MAX / 2)];
    let run = start(&spec, &profile, &probe, executor, RecordingSink::new("rec", &probe).returning_spans(&spans));
    let kept_stepping = |lines: &[String]| lines.iter().filter(|l| l.starts_with("x:step:")).count() >= 3;
    assert!(probe.wait_until(kept_stepping, TEN), "{}", infra("the Executor was not stepped three times within 10 s"));
    assert!(matches!(run.state(), RunState::Running {}), "a miss does not end the Run: {:?}", run.state());
    let manifest = run.finish_checked();
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }, "not Failed, not Stopped by a policy");
    let u = first_step_tick(&probe);
    let artifacts = &manifest.artifacts[&ident("rec")];
    assert_eq!(artifacts.len(), 3);
    assert!(artifacts[0].marks.is_empty(), "ended before the miss: {:?}", artifacts[0].marks);
    assert!(artifacts[2].marks.is_empty(), "opens after the miss: {:?}", artifacts[2].marks);
    let marks = &artifacts[1].marks;
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert_eq!(marks[0].kind, miss());
    assert_eq!(marks[0].time.ticks_in(marks[0].time.domain()).unwrap(), u, "stamped at the pass instant the step was given");
}

// ---------------------------------------------------------------- KC-8: the rows planned for budgeted components

/// The `(source, count)` of every `component` row of PROCESSOR_DEADLINE_MISS (the Kernel's own row of that kind is not one).
fn miss_rows(manifest: &Manifest) -> Vec<(EventSource, u64)> {
    manifest.events.counters.iter().filter(|row| row.kind == miss() && matches!(row.source, EventSource::Component { .. })).map(|row| (row.source.clone(), row.count)).collect()
}

/// The Manifest of a device-paced Spec Run of `docs`, ended at once.
fn paced_manifest(spec: &serde_json::Value, profile: &serde_json::Value, probe: &Probe) -> Manifest {
    start(spec, profile, probe, ProbeExecutor::new("x", probe), RecordingSink::new("rec", probe)).finish_checked()
}

/// The Manifest of the same Spec Run in the Simulation class, ended at once.
fn simulation_manifest(spec: &serde_json::Value, profile: &serde_json::Value, probe: &Probe) -> Manifest {
    let clocks = Arc::new(ezsdr_kernel::time::ClockRegistry::new());
    let (authority, _) = support::SimAuthority::new(&clocks, support::mref("ezsdr.test.provider"), ezsdr_kernel::module_api::Pacing::FreeRunning);
    let assembly = provider(support::assembly_with(Box::new(authority), clocks), "radio", support::SteppedProvider::new("p", support::TestProvider::new("radio", 2), probe));
    let mut assembly = sink(assembly, RecordingSink::new("rec", probe), probe);
    assembly.executors.insert(ident("exec"), Box::new(ProbeExecutor::new("x", probe)));
    let mut simulation = profile.clone();
    simulation["environment"] = serde_json::json!({});
    let manifest = start_spec_run(spec, &simulation, assembly).unwrap().finish_checked();
    assert_eq!(manifest.run.execution_class, Some(ezsdr_kernel::module_api::ExecutionClass::Simulation));
    manifest
}

#[test]
fn kc_8_a_budgeted_component_has_its_own_row_in_a_device_paced_run_and_none_in_simulation() {
    // Two budgeted components and one without a budget in one Island: the table holds exactly the two budgeted pairs, at count 0 (RS-33, RS-34a). The unbudgeted
    // component has none, and the same Spec in the Simulation class has none at all: no Executor checks a budget there (NX-9).
    let probe = Probe::new();
    let (mut spec, profile) = docs(&["c2", "c3"]);
    spec["graph"]["components"]["c3"]["timing"] = serde_json::json!({});
    let manifest = paced_manifest(&spec, &profile, &probe);
    assert_eq!(miss_rows(&manifest), vec![(component("c1"), 0), (component("c2"), 0)], "{:?}", manifest.events.counters);
    let manifest = simulation_manifest(&spec, &profile, &probe);
    assert_eq!(miss_rows(&manifest), vec![], "{:?}", manifest.events.counters);
}

/// The `(source, count)` of every `component` row of COMPONENT_ACTION_REFUSED.
fn refused_rows(manifest: &Manifest) -> Vec<(EventSource, u64)> {
    let kind = EventKind::parse(EventKind::COMPONENT_ACTION_REFUSED).unwrap();
    manifest.events.counters.iter().filter(|row| row.kind == kind && matches!(row.source, EventSource::Component { .. })).map(|row| (row.source.clone(), row.count)).collect()
}

#[test]
fn kc_8_every_placed_component_has_its_refusal_row_in_every_class() {
    // NX-6: a budgeted component (`c1`, `c2`) and one without a budget (`c3`) each have a row for the Actions their Executor drops, in the device-paced class and in
    // the Simulation, at count 0, and no other component source has one (MA-39: every graph component is placed). Only the budget check is device-paced (the test above).
    let probe = Probe::new();
    let (mut spec, profile) = docs(&["c2", "c3"]);
    spec["graph"]["components"]["c3"]["timing"] = serde_json::json!({});
    let expected = vec![(component("c1"), 0), (component("c2"), 0), (component("c3"), 0)];
    let manifest = paced_manifest(&spec, &profile, &probe);
    assert_eq!(refused_rows(&manifest), expected, "{:?}", manifest.events.counters);
    let manifest = simulation_manifest(&spec, &profile, &probe);
    assert_eq!(refused_rows(&manifest), expected, "{:?}", manifest.events.counters);
}

// ---------------------------------------------------------------- B6: each component's row, through the Run

#[test]
fn rs_34a_a_run_delivers_three_of_a_components_eight_misses_and_the_next_components_first() {
    // N = 3. Component c1 misses eight times, then c2 once, all through the view's hot path with no clock. The Kernel's bound is the only limiter: c1's row counts 8 with 5
    // omitted, three bodies delivered and one EVENTS_OMITTED naming the row; c2's row is its own, with its one body delivered (the numbers of the crate-private
    // `rs_34a_components_of_one_island_have_rows_of_their_own`).
    let probe = Probe::new();
    let (spec, profile) = docs(&["c2"]);
    let run = start(&spec, &with_events_bound(profile, 3), &probe, ScriptedMissExecutor::new(&probe, 8), RecordingSink::new("rec", &probe));
    assert!(probe.wait_for("x:scripted_done", TEN), "{}", infra("the scripted Executor did not finish within 10 s"));
    let manifest = run.finish_checked();
    let row = |source: &EventSource| manifest.events.counters.iter().find(|row| &row.source == source && row.kind == miss()).unwrap();
    let delivered = |source: &EventSource| manifest.events.delivered.iter().filter(|event| &event.source == source && event.kind == miss()).count();
    let (a, b) = (row(&component("c1")), row(&component("c2")));
    assert_eq!((a.count, a.omitted, a.dropped, delivered(&component("c1"))), (8, 5, 0, 3), "{a:?}");
    assert_eq!((b.count, b.omitted, b.dropped, delivered(&component("c2"))), (1, 0, 0, 1), "{b:?}");
    let notices: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind == EventKind::parse(EventKind::EVENTS_OMITTED).unwrap()).collect();
    assert_eq!(notices.len(), 1, "one announcement, for c1's row only: {notices:?}");
    assert_eq!(notices[0].payload, serde_json::json!({ "source": component("c1"), "kind": EventKind::PROCESSOR_DEADLINE_MISS }));
    support::assert_row_identity(&manifest);
    let payloads: Vec<_> =
        manifest.events.delivered.iter().filter(|event| event.source == component("c1")).map(|event| ProcessorDeadlineMissPayload::from_payload(&event.payload).unwrap().elapsed_ns).collect();
    assert_eq!(payloads, [2_000, 2_001, 2_002], "the first three are the ones delivered, with the payload the Executor emitted");
}

// ---------------------------------------------------------------- B7: a blocked step fails a client submit

/// `docs` in the Session form: the Sink's binding carries its output's feed (SB-22g), and the component graph is the `session_spec` (RS-12).
fn session_docs() -> (serde_json::Value, serde_json::Value) {
    let (spec, mut profile) = docs(&[]);
    profile["bindings"]["rec"]["feed"] = spec["outputs"][0]["feed"].clone();
    (serde_json::json!({ "version": 1, "graph": spec["graph"] }), profile)
}

/// A Session on `session_docs` whose Executor holds its first step until `hold` opens (KC-21a): `submit` of a Sink verb is addressed to `rec`.
fn gated_session(probe: &Probe, timeline: &Timeline, hold: &Gate, lease: Lease, host: Option<Arc<FakeHostClock>>) -> RunHandle {
    let (session_spec, profile) = session_docs();
    let mut assembly = sink(provider(paced().assembly, "radio", ThreadedProvider::new("radio", "radio", probe)), RecordingSink::new("rec", probe).recording_threads(), probe);
    assembly.executors.insert(ident("exec"), Box::new(GatedExecutor::new(probe, timeline, hold)));
    if let Some(host) = host {
        assembly.host_clock = host;
    }
    let run = connect_session_spec(&profile, &Default::default(), Some(&session_spec), assembly, lease).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    run
}

/// A device-paced Session on `session_docs` whose Executor emits a `PROCESSOR_DEADLINE_MISS` for `c1` once its first step is released, with `policies` as the `session_spec`'s, and a Sink holding one artifact
/// open throughout. The first step waits for the returned guard's gate (opened on drop), so the miss cannot be reacted to before `connect` returns and the Run is `Running` (KC-21a).
fn missing_session(policies: Option<serde_json::Value>, probe: &Probe) -> (RunHandle, OpenOnDrop) {
    let (mut session_spec, profile) = session_docs();
    if let Some(policies) = policies {
        session_spec["policies"] = policies;
    }
    let hold = gate();
    // Made before `connect`, so a failing `connect` or `Running` assertion opens the gate on unwinding instead of leaving the data thread parked on it.
    let open_on_drop = OpenOnDrop(hold.clone());
    let executor = GatedExecutor::around(ProbeExecutor::new("x", probe).emitting_from(component("c1"), EventKind::PROCESSOR_DEADLINE_MISS, Severity::Warning), probe, &Timeline::default(), &hold);
    let recorder = RecordingSink::new("rec", probe).returning_spans(&[(-10, i64::MAX / 2)]);
    let mut assembly = sink(provider(paced().assembly, "radio", ThreadedProvider::new("radio", "radio", probe)), recorder, probe);
    assembly.executors.insert(ident("exec"), Box::new(executor));
    let run = connect_session_spec(&profile, &Default::default(), Some(&session_spec), assembly, Lease::attached()).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    (run, open_on_drop)
}

#[test]
fn rs_26_a_session_spec_policy_overrides_the_default_reaction() {
    // RS-26 through the Session: the miss's default reaction is `mark_artifact` (RS-28); the `session_spec`'s `policies.failure` replaces it. No entry: the open artifact is marked and the Run goes on;
    // `stop`: the Run ends `Stopped { Policy }` on the first miss; `continue`: neither.
    let kept_stepping = |lines: &[String]| lines.iter().filter(|l| l.starts_with("x:step:")).count() >= 3;
    let probe = Probe::new();
    let (run, hold) = missing_session(None, &probe);
    open(&hold.0);
    assert!(probe.wait_until(kept_stepping, TEN), "{}", infra("the Executor was not stepped three times within 10 s"));
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let manifest = run.finish_checked();
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert_eq!(manifest.artifacts[&ident("rec")][0].marks.len(), 1, "the default marks the open artifact");

    let probe = Probe::new();
    let (run, hold) = missing_session(Some(serde_json::json!({ "failure": { "ezsdr.PROCESSOR_DEADLINE_MISS": "continue" } })), &probe);
    open(&hold.0);
    assert!(probe.wait_until(kept_stepping, TEN), "{}", infra("the Executor was not stepped three times within 10 s"));
    let manifest = run.finish_checked();
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert!(manifest.artifacts[&ident("rec")][0].marks.is_empty(), "`continue` marks nothing: {:?}", manifest.artifacts);

    let probe = Probe::new();
    let (run, hold) = missing_session(Some(serde_json::json!({ "failure": { "ezsdr.PROCESSOR_DEADLINE_MISS": "stop" } })), &probe);
    open(&hold.0);
    // The Run's own policy stop is the condition: it reaches the Provider (RS-6 step 2) once the first miss is drained, before any client stop.
    assert!(probe.wait_for("radio:stop", TEN), "{}", infra("the policy's stop did not reach the Provider within 10 s"));
    let manifest = run.finish_checked();
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: miss() } });
}

/// A [`ProbeExecutor`] whose first `step` waits for `hold`, then emits on the hot path, in this order, one `PROCESSOR_DEADLINE_MISS` of `c1` when `with_miss`, and `refusals` `COMPONENT_ACTION_REFUSED` of `c1`
/// each naming `check`, and records `x:storm_done`: with `EVENT_RING_DEPTH + 4` of them the last refusals find the ring full.
struct StormExecutor {
    inner: ProbeExecutor,
    probe: Probe,
    hold: Gate,
    events: Option<(Arc<dyn EventSink>, ezsdr_kernel::event::EventHandle, ezsdr_kernel::event::EventHandle)>,
    stormed: bool,
    with_miss: bool,
    refusals: usize,
    check: &'static str,
}

impl StormExecutor {
    fn new(probe: &Probe, hold: &Gate, with_miss: bool, refusals: usize, check: &'static str) -> StormExecutor {
        StormExecutor { inner: ProbeExecutor::new("x", probe), probe: probe.clone(), hold: hold.clone(), events: None, stormed: false, with_miss, refusals, check }
    }
}

impl Executor for StormExecutor {
    fn descriptor(&self) -> &ExecutorDescriptor {
        self.inner.descriptor()
    }

    fn prepare(&mut self, island: &IslandDecl, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        let refused = EventKind::parse(EventKind::COMPONENT_ACTION_REFUSED).unwrap();
        let events = ctx.events.clone();
        let handle = |kind: &EventKind| events.resolve(&component("c1"), kind).map_err(|e| ModuleError::rejected(format!("test: {e}")));
        self.events = Some((events.clone(), handle(&miss())?, handle(&refused)?));
        self.inner.prepare(island, ctx)
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        self.inner.arm()
    }

    fn start(&mut self) -> Result<(), ModuleError> {
        self.inner.start()
    }

    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        if !self.stormed {
            self.stormed = true;
            wait(&self.hold);
            let (events, miss, refused) = self.events.as_ref().expect("prepared");
            let emit = |handle, payload: &[u8]| events.emit(handle, until, Severity::Warning, payload).map_err(|e| ModuleError::rejected(format!("test: {e}")));
            if self.with_miss {
                emit(*miss, &ProcessorDeadlineMissPayload { budget_ns: 1_000, elapsed_ns: 2_000 }.to_hot())?;
            }
            let payload = ezsdr_kernel::event::ComponentActionRefusedPayload { action: 0, violations: 1, check: self.check.to_owned() }.to_hot();
            for _ in 0..self.refusals {
                emit(*refused, &payload)?;
            }
            self.probe.record("x:storm_done");
        }
        self.inner.step(until)
    }

    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        self.inner.stop(mode)
    }

    fn cleanup(&mut self) {
        self.inner.cleanup()
    }
}

#[test]
fn rs_36_a_drain_reacts_to_the_bodies_it_took_before_the_drops_that_followed_them() {
    // RS-36, KC-31: policy DEADLINE_MISS -> stop, ACTION_REFUSED -> abort. The control drain at the end of `connect` takes the ring while it is empty and parks right after (the probe's hook, the
    // `delivered` lock held). The data thread then queues one miss and refuses until the ring is full, so the last refusals drop and raise the abort's escalation flag. Resumed, that drain must not
    // carry the flag: the miss is still queued, and the next drain reacts to it first, so the Run's cause is the miss's stop and the refusal's abort is a later request. A drain that reads the
    // flag after releasing the ring names the refusal the primary cause.
    let probe = Probe::new();
    let (hold, resume) = (gate(), gate());
    let (_open_hold, _open_resume) = (OpenOnDrop(hold.clone()), OpenOnDrop(resume.clone()));
    let (mut session_spec, profile) = session_docs();
    session_spec["policies"] = serde_json::json!({ "failure": { "ezsdr.PROCESSOR_DEADLINE_MISS": "stop", "ezsdr.COMPONENT_ACTION_REFUSED": "abort" } });
    let executor = StormExecutor::new(&probe, &hold, true, ezsdr_kernel::coordinator::EVENT_RING_DEPTH + 4, "ezsdr.input");
    let mut assembly = sink(provider(paced().assembly, "radio", ThreadedProvider::new("radio", "radio", &probe)), RecordingSink::new("rec", &probe), &probe);
    assembly.executors.insert(ident("exec"), Box::new(executor));
    let (hooked, parked) = (probe.clone(), resume.clone());
    let worker = std::thread::spawn(move || {
        let _installed = start_probe::install(move |point, p| {
            if point == Point::Released {
                let (probe, resume, first) = (hooked.clone(), parked.clone(), AtomicBool::new(true));
                p.on_drain_taken(move || {
                    if first.swap(false, Ordering::SeqCst) {
                        probe.record("test:taken");
                        wait(&resume);
                    }
                });
            }
        });
        connect_session_spec(&profile, &Default::default(), Some(&session_spec), assembly, Lease::attached()).unwrap()
    });
    assert!(probe.wait_for("test:taken", TEN), "{}", infra("the control drain did not take the ring within 10 s"));
    open(&hold);
    assert!(probe.wait_for("x:storm_done", TEN), "{}", infra("the Executor did not finish its emissions within 10 s"));
    open(&resume);
    let run = worker.join().unwrap();
    assert!(probe.wait_for("radio:stop", TEN), "{}", infra("the Run's end did not reach the Provider within 10 s"));
    let manifest = run.finish_checked();
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: miss() } }, "{:?}", manifest.termination);
    let refused = EventKind::parse(EventKind::COMPONENT_ACTION_REFUSED).unwrap();
    assert_eq!(manifest.termination.also, vec![Termination::Stopped { cause: StopCause::Policy { event: refused } }], "the refusals' abort is the later request");
    // The drops are reported by the drain that took their bodies, after the miss queued before them: the parked drain took an empty ring, so it carries no report.
    let delivered = &manifest.events.delivered;
    let dropped_kind = EventKind::parse(EventKind::EVENTS_DROPPED).unwrap();
    let report = delivered.iter().position(|event| event.kind == dropped_kind).unwrap_or_else(|| panic!("no EVENTS_DROPPED in {delivered:?}"));
    let first_miss = delivered.iter().position(|event| event.kind == miss()).unwrap();
    assert!(first_miss < report, "the drops' report is delivered after the miss: {delivered:?}");
    assert_eq!(delivered[report].payload, serde_json::json!({ "kind": EventKind::COMPONENT_ACTION_REFUSED, "count": 5 }));
}

/// A device-paced Session whose Executor is a [`StormExecutor`] of `refusals` refusals naming `check` (with a miss first when `with_miss`), under `policies.failure`, with a Sink holding one artifact open throughout. Returns the
/// Run once the Executor has emitted everything, with the guard that opens the gate on drop.
fn stormed_session(failure: serde_json::Value, with_miss: bool, refusals: usize, check: &'static str, probe: &Probe) -> (RunHandle, OpenOnDrop) {
    let hold = gate();
    let open_on_drop = OpenOnDrop(hold.clone());
    let (mut session_spec, profile) = session_docs();
    session_spec["policies"] = serde_json::json!({ "failure": failure });
    let recorder = RecordingSink::new("rec", probe).returning_spans(&[(-10, i64::MAX / 2)]);
    let mut assembly = sink(provider(paced().assembly, "radio", ThreadedProvider::new("radio", "radio", probe)), recorder, probe);
    assembly.executors.insert(ident("exec"), Box::new(StormExecutor::new(probe, &hold, with_miss, refusals, check)));
    let run = connect_session_spec(&profile, &Default::default(), Some(&session_spec), assembly, Lease::attached()).unwrap();
    open(&hold);
    assert!(probe.wait_for("x:storm_done", TEN), "{}", infra("the Executor did not finish its emissions within 10 s"));
    (run, open_on_drop)
}

fn refused() -> EventKind {
    EventKind::parse(EventKind::COMPONENT_ACTION_REFUSED).unwrap()
}

#[test]
fn nx_06_a_refusal_the_dispatch_freeze_caused_marks_no_artifact_and_any_other_does() {
    // Policy `COMPONENT_ACTION_REFUSED = mark_artifact` (RS-26, RS-30): one refusal naming `ezsdr.dispatch` is counted and delivered but marks nothing; one naming another check marks the open artifact.
    for (check, marks) in [("ezsdr.dispatch", 0), ("ezsdr.input", 1)] {
        let probe = Probe::new();
        let (run, _open) = stormed_session(serde_json::json!({ "ezsdr.COMPONENT_ACTION_REFUSED": "mark_artifact" }), false, 1, check, &probe);
        let manifest = run.finish_checked();
        assert_eq!(manifest.events.delivered.iter().filter(|event| event.kind == refused()).count(), 1, "{check}: the refusal is delivered");
        assert_eq!(manifest.artifacts[&ident("rec")][0].marks.len(), marks, "{check}: {:?}", manifest.artifacts);
    }
}

#[test]
fn nx_06_a_dropped_refusal_the_dispatch_freeze_caused_does_not_end_the_run_and_any_other_does() {
    // Policy `COMPONENT_ACTION_REFUSED = abort`, and refusals until the ring is full (RS-36): the freeze's, dropped, ends nothing and the client's stop stays the Run's cause in an orderly cleanup; the same refusals
    // naming another check end the Run on the Policy, as the primary cause or as the request after the client's stop.
    for check in ["ezsdr.dispatch", "ezsdr.input"] {
        let probe = Probe::new();
        let (run, _open) = stormed_session(serde_json::json!({ "ezsdr.COMPONENT_ACTION_REFUSED": "abort" }), false, ezsdr_kernel::coordinator::EVENT_RING_DEPTH + 4, check, &probe);
        let manifest = run.finish_checked();
        let row = manifest.events.counters.iter().find(|row| row.kind == refused() && row.source == component("c1")).unwrap();
        assert!(row.dropped >= 1, "{check}: the ring was full: {row:?}");
        let policy = Termination::Stopped { cause: StopCause::Policy { event: refused() } };
        let stops = probe.with_prefix("rec:stop:");
        if check == "ezsdr.dispatch" {
            assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }, "{:?}", manifest.termination);
            assert!(manifest.termination.also.is_empty(), "{:?}", manifest.termination);
            assert_eq!(stops, ["rec:stop:Orderly"], "the Sink got the orderly stop");
        } else {
            assert!(manifest.termination.reason == policy || manifest.termination.also.contains(&policy), "{:?}", manifest.termination);
            assert_eq!(stops, ["rec:stop:Abort"], "the refusals' abort reached the Sink");
        }
    }
}

#[test]
fn rs_6_a_module_action_between_stopping_and_the_freeze_is_refused_as_the_freeze_is() {
    // Owner 2026-12-06: the Run is `Stopping` from the cleanup's first publish, before RS-6 step 1's freeze, so the Action an Executor's component submits in that gap is refused with the freeze's check
    // `ezsdr.dispatch` (which the Policy exempts), not `ezsdr.run_state`. The hook submits at `FreezePoint::Serialise` (no lock held, dispatch not yet frozen) once the test arms it; a Module's refusal
    // does not itself emit a `COMPONENT_ACTION_REFUSED`, so the Policy side is pinned by the exemption's own tests and this one pins the check the gap's refusal carries. A client Action cannot reach
    // admission in the gap (the handle that submits is the one that cleans up), so only the Module origin is observed; both share the one branch of admission step 2.
    let probe = Probe::new();
    let slot: SubmitterSlot = Arc::new(Mutex::new(None));
    let armed = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (session_spec, profile) = session_docs();
    let mut assembly = sink(provider(paced().assembly, "radio", ThreadedProvider::new("radio", "radio", &probe)), RecordingSink::new("rec", &probe), &probe);
    assembly.executors.insert(ident("exec"), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let run = {
        let (slot, armed, seen) = (slot.clone(), armed.clone(), seen.clone());
        let _installed = start_probe::install(move |point, p| {
            if point == Point::Released {
                let (slot, armed, seen) = (slot.clone(), armed.clone(), seen.clone());
                p.on_freeze(move |point, reading| {
                    if point != FreezePoint::Serialise || !armed.load(Ordering::SeqCst) {
                        return;
                    }
                    let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
                    let refusal = submitter
                        .submit(ezsdr_kernel::event::Action::Stop { target: None })
                        .map_err(|violations| violations.iter().map(|v| (v.check.as_str().to_owned(), v.reason.clone())).collect::<Vec<_>>());
                    seen.lock().unwrap_or_else(|e| e.into_inner()).push((reading.dispatch_frozen, reading.held, refusal));
                });
            }
        });
        connect_session_spec(&profile, &Default::default(), Some(&session_spec), assembly, Lease::attached()).unwrap()
    };
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    armed.store(true, Ordering::SeqCst);
    let _ = run.finish_checked();
    let seen = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(!seen.is_empty(), "the freeze's Serialise point was reached");
    for (frozen, held, refusal) in seen {
        assert!(!frozen && held == Held::default(), "the submission is in the gap, under no lock: frozen {frozen}, {held:?}");
        assert_eq!(refusal, Err(vec![("ezsdr.dispatch".to_owned(), "RS-6: the Run is ending".to_owned())]));
    }
}

fn sweep() -> SessionAction {
    SessionAction::Vocabulary { ns: ns("test"), verb: ident("sweep"), target: Target::Output { output: ident("rec") }, at: None, params: BTreeMap::new() }
}

#[test]
fn kc_21a_an_executor_step_that_blocks_the_data_thread_fails_a_client_submit_in_abort_mode() {
    // KC-21a, KC-46: an Executor's step that does not return keeps the data thread from stepping the Sink the client's Action went to, so the wait for the Sink's
    // Action ends in `Failed { run }` and the abort mode. The real 5 s (DEFAULT_HOST_BUDGET_NS) is the Run's own; the test waits for its consequence, the cleanup's
    // Provider stop, as a condition, opens the hold after that, and asserts no elapsed time. RS-6 step 1 discarded the Action before the Sink could take it.
    let probe = Probe::new();
    let (timeline, hold) = (Timeline::default(), gate());
    let _open = OpenOnDrop(hold.clone());
    let mut run = gated_session(&probe, &timeline, &hold, Lease::attached(), None);
    assert!(probe.wait_for("x:entered", TEN), "{}", infra("the Executor's first step did not begin within 10 s"));
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let entry = run.submit(sweep(), None);
        let _ = tx.send(entry);
        run
    });
    // Positive condition, not a wall bound: the 5 s elapse inside `submit`; the Run's abort reaches the Provider's stop (RS-6 step 2) before cleanup step 3 joins the held thread.
    assert!(probe.wait_for("radio:stop", Wall::from_secs(60)), "{}", infra("the Run did not abort within 60 s"));
    assert!(rx.try_recv().is_err(), "`submit` returned while the Executor's step was held: cleanup joins the data thread (KC-46c)");
    open(&hold);
    let entry = rx.recv_timeout(TEN).unwrap_or_else(|_| panic!("{}", infra("`submit` did not return within 10 s of the hold's opening"))).unwrap();
    let Outcome::Admitted { dispatched, .. } = entry.outcome else { panic!("{entry:?}") };
    assert_eq!(dispatched.len(), 1, "{dispatched:?}");
    let manifest = worker.join().unwrap().finish_checked();
    let Termination::Failed { stage: Stage::Run, reason } = &manifest.termination.reason else { panic!("{:?}", manifest.termination.reason) };
    assert!(reason.starts_with("KC-21a: rec did not finish its Actions within 5000 ms"), "{reason}");
    assert!(probe.lines().iter().any(|line| line == "rec:stop:Abort"), "{:?}", probe.lines());
    assert!(manifest.artifacts[&ident("rec")].iter().all(|artifact| artifact.partial), "an aborted recorder's artifact is partial");
    assert_eq!(manifest.termination.undelivered, dispatched, "the Action the Sink never took");
    assert!(!probe.lines().iter().any(|line| line.starts_with("rec:action:")), "{:?}", probe.lines());
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
}

// ---------------------------------------------------------------- B8: stop and cleanup around a held step

fn finish_on_worker(run: RunHandle) -> mpsc::Receiver<Manifest> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || drop(tx.send(run.finish())));
    rx
}

#[test]
fn kc_46_finish_while_the_data_thread_is_inside_an_executor_step_joins_it_before_any_stop_and_cleans_up_once() {
    // RS-6 step 3 joins the data thread before any Executor or Sink stops (KC-46c). The hold keeps the first step inside the Executor; `finish` runs on another thread and
    // reaches step 3 (the probe's hook). With the join, nothing of the Executor's can happen until the hold opens: the test waits up to 200 ms for a stop, a cleanup or
    // the Manifest, finds none, and opens it. The 200 ms only bounds how fast a missing join is caught (without it, step 3 skips the held slot, step 4 finds it held and
    // the Manifest comes back at once), never a verdict on correct code.
    let probe = Probe::new();
    let (timeline, hold) = (Timeline::default(), gate());
    let _open = OpenOnDrop(hold.clone());
    let (spec, profile) = docs(&[]);
    let mut assembly = sink(provider(paced().assembly, "radio", ThreadedProvider::new("radio", "radio", &probe)), RecordingSink::new("rec", &probe).recording_threads(), &probe);
    assembly.executors.insert(ident("exec"), Box::new(GatedExecutor::new(&probe, &timeline, &hold)));
    let hooked = probe.clone();
    let _installed = start_probe::install(move |point, p| {
        if point == Point::Entered {
            let probe = hooked.clone();
            p.on_drain_cleanup(move || probe.record("test:drain_cleanup"));
        }
    });
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    assert!(probe.wait_for("x:entered", TEN), "{}", infra("the Executor's first step did not begin within 10 s"));
    // KC-24a: the data thread steps the Executor under no coordinator lock; read now, while the step is held, so a lock held across it is seen without waiting for any deadline.
    assert!(timeline.entries().iter().filter(|e| e.what == "step").all(|e| e.held == Held::default()), "a coordinator lock was held at the held step: {:?}", timeline.entries());
    let manifest_rx = finish_on_worker(run);
    assert!(probe.wait_for("test:drain_cleanup", TEN), "{}", infra("the cleanup did not reach step 3 within 10 s"));
    let early = manifest_rx.recv_timeout(Wall::from_millis(200));
    let executor_calls_while_held = probe.lines().iter().any(|line| line.starts_with("x:stop") || line == "x:cleanup");
    open(&hold);
    timeline.note("gate_open");
    let manifest = match early {
        Ok(manifest) => manifest,
        Err(_) => manifest_rx.recv_timeout(TEN).unwrap_or_else(|_| panic!("{}", infra("no Manifest within 10 s of the hold's opening"))),
    };
    assert!(!executor_calls_while_held, "the Executor was stopped or cleaned up while its step was held: {:?}", probe.lines());
    let whats: Vec<_> = timeline.entries().iter().map(|e| e.what).collect();
    let index = |what| whats.iter().position(|w| *w == what).unwrap_or_else(|| panic!("{what} missing from {whats:?}"));
    assert_eq!((timeline.position("stop").len(), timeline.position("cleanup").len()), (1, 1), "each once (NX-8): {whats:?}");
    assert!(index("step_released") < index("stop") && index("stop") < index("cleanup"), "{whats:?}");
    assert!(manifest.termination.cleanup_failures.is_empty(), "no `KC-39: … still held by an abandoned cleanup step`: {:?}", manifest.termination.cleanup_failures);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    // Threads: every step during the Run was the one data thread's, and so was every Sink step; the only steps elsewhere are RS-6 step 3's orderly tail, on a cleanup
    // thread after the join and before the stop. Stop and cleanup ran on cleanup's own threads. No coordinator lock was held at any call.
    let entries = timeline.entries();
    let data_ids: std::collections::HashSet<_> = entries.iter().filter(|e| e.name.as_deref() == Some("ezsdr-data")).map(|e| e.thread).collect();
    assert_eq!(data_ids.len(), 1, "{entries:?}");
    let data_id = *data_ids.iter().next().unwrap();
    let (released, stopped) = (index("step_released"), index("stop"));
    for (at, entry) in entries.iter().enumerate().filter(|(_, e)| e.what == "step" && e.thread != data_id) {
        assert!(released < at && at < stopped, "a step off the data thread outside the orderly tail: {at} {entry:?} in {whats:?}");
    }
    let sink_off_data: Vec<String> = probe.with_prefix("rec:step_on:").into_iter().filter(|line| !line.ends_with(":ezsdr-data")).collect();
    assert!(sink_off_data.len() <= 1, "at most the Sink's tail step ran off the data thread: {sink_off_data:?}");
    assert!(
        probe.with_prefix("rec:step_on:").iter().filter(|line| line.ends_with(":ezsdr-data")).all(|line| line == &format!("rec:step_on:{data_id:?}:ezsdr-data")),
        "{:?}",
        probe.with_prefix("rec:step_on:")
    );
    for entry in entries.iter().filter(|e| matches!(e.what, "stop" | "cleanup")) {
        assert_ne!(entry.thread, data_id, "{entry:?}");
        assert!(!entry.in_step, "a stop or cleanup began while a step was in progress: {entry:?}");
    }
    assert!(entries.iter().all(|e| e.held == Held::default()), "KC-24a: a coordinator lock was held at a call: {entries:?}");
}

/// RS-6 step 3, RS-8a (#134): the first cleanup worker of step 3 takes the data thread's join handle and is abandoned after its 5 s deadline while the Executor's step is held.
/// The next fragments then see an empty handle slot, which is not "joined": their steps fail with `RS-6 step 3` and call nothing, and step 4 stops no consumer either. The
/// end is the client's orderly `finish`, or, with `abort`, the abort KC-21a raises when a client `submit` waits 5 s for the Sink the held pass never reaches. The test waits for
/// the Manifest as a condition (the real 5 s are RS-8a's and KC-21a's own), reads the probe with the hold still closed, then opens it and watches for stray calls.
fn abandoned_join(abort: bool) {
    let probe = Probe::new();
    let (timeline, hold) = (Timeline::default(), gate());
    let _open = OpenOnDrop(hold.clone());
    let mut run = gated_session(&probe, &timeline, &hold, Lease::attached(), None);
    assert!(probe.wait_for("x:entered", TEN), "{}", infra("the Executor's first step did not begin within 10 s"));
    let manifest = if abort {
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _ = run.submit(sweep(), None);
            let _ = tx.send(());
            run
        });
        assert!(rx.recv_timeout(Wall::from_secs(60)).is_ok(), "{}", infra("`submit` did not return within 60 s"));
        worker.join().unwrap().finish()
    } else {
        finish_on_worker(run).recv_timeout(Wall::from_secs(60)).unwrap_or_else(|_| panic!("{}", infra("no Manifest within 60 s of the finish")))
    };
    let expected = if abort { "Failed" } else { "Stopped" };
    assert!(format!("{:?}", manifest.termination.reason).starts_with(expected), "{:?}", manifest.termination.reason);
    let held = probe.lines();
    assert!(
        !held.iter().any(|line| line.starts_with("rec:stop") || line.starts_with("x:stop") || line == "x:cleanup" || line == "rec:cleanup"),
        "a consumer was stopped while the data thread ran: {held:?}"
    );
    let failures = &manifest.termination.cleanup_failures;
    assert!(failures.iter().any(|f| f.step == CleanupStep::DrainAndStopConsumers && f.timed_out), "the first worker was abandoned: {failures:?}");
    let refused = |step| failures.iter().filter(|f| f.step == step && f.reason.starts_with("RS-6 step 3:")).count();
    assert!(refused(CleanupStep::DrainAndStopConsumers) >= 1, "a later step 3 failed without a call: {failures:?}");
    assert_eq!(refused(CleanupStep::RestoreBaseline), 2, "step 4 stopped neither consumer: {failures:?}");
    open(&hold);
    assert!(probe.wait_until(|lines| lines.iter().any(|line| line.starts_with("rec:step_on:")), TEN), "{}", infra("the held pass did not reach the Sink within 10 s of the hold's opening"));
    // The cleanup has finished and the Manifest is out: the abandoned worker whose join returns now touches no instance (RS-6 step 3). The held pass is the only pass (one Executor
    // step, one Sink step, both on the data thread); the 200 ms negative window only bounds how fast a worker that goes on is caught, never a verdict on correct code.
    let stray = |lines: &[String]| {
        let count = |prefix: &str| lines.iter().filter(|line| line.starts_with(prefix)).count();
        count("x:step:") > 1 || count("rec:step:") > 1 || lines.iter().any(|line| line.starts_with("rec:stop") || line.starts_with("x:stop") || line == "x:cleanup" || line == "rec:cleanup")
    };
    assert!(!probe.wait_until(stray, Wall::from_millis(200)), "an instance was stepped, stopped or cleaned up after the Manifest: {:?}", probe.lines());
}

#[test]
fn rs_6_a_join_the_cleanup_abandoned_leaves_every_consumer_unstopped_while_the_data_thread_runs() {
    abandoned_join(false);
}

#[test]
fn rs_6_a_join_the_cleanup_abandoned_in_abort_mode_leaves_every_consumer_unstopped_while_the_data_thread_runs() {
    abandoned_join(true);
}

#[test]
fn kg_02_a_detached_lease_expires_after_a_gated_pass_with_no_handle_call() {
    // KC-36 as KG-2 amends it: the data thread checks the Detached Lease's deadline after each pass, so a pass held in an Executor's step delays the expiry until the
    // step returns (the ceiling the KL names), and then the Run stops with no call on the handle: `check_lease` is the handle-side check and must not be what stops it.
    let probe = Probe::new();
    let (timeline, hold) = (Timeline::default(), gate());
    let _open = OpenOnDrop(hold.clone());
    let clock = Arc::new(FakeHostClock::new());
    let lease = Lease::detached(50, true, "token", &*clock).unwrap();
    let mut run = gated_session(&probe, &timeline, &hold, lease, Some(clock.clone()));
    assert!(probe.wait_for("x:entered", TEN), "{}", infra("the Executor's first step did not begin within 10 s"));
    run.disconnect();
    clock.advance(1_000);
    // A bounded negative window, as B8a's: the held pass cannot have checked the deadline, so the Run is still not stopped 200 ms after the clock passed it. The window only
    // bounds how fast a check made by another thread is caught.
    assert!(!probe.wait_for("radio:stop", Wall::from_millis(200)), "the held pass cannot have checked the deadline: {:?}", probe.lines());
    open(&hold);
    // The test thread makes no call on `run` from here until the Provider has stopped.
    assert!(probe.wait_for("radio:stop", TEN), "{}", infra("the data thread did not stop the Run after the held pass within 10 s"));
    let manifest = run.finish_checked();
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::LeaseExpiry {} });
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
}
