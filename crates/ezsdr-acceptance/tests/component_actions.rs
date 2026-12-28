//! Phase 10 stage C: the native Executor applies the Actions addressed to its components
//! (NX-5, NX-7, NX-8, NX-11, NX-12), end to end in the Simulation class. The Mini Reactive Radio
//! of `reactive.rs` supplies the PING and the responder; the Beacon (a port-less timer-driven
//! transmitter) and two relay components supply the Actions a Spec cannot make a radio send.
//!
//! Instants are µs from T0 at 1 Msps: `at` in a schedule entry is a sample count on a radio's
//! clock, and the root tick is 1 ns (T0 = 2e9), so a timer at offset `n` fires at `T0 + n · 1000`.

mod observe;
mod support;

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

use ezsdr_acceptance::{beacon, experiments, responder, rig};
use ezsdr_exec_native::{Component, ComponentContext, Implementation, NativeExecutor, Out, Params};
use ezsdr_kernel::event::{Action, EventSource, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::module_api::{Executor, ModuleError, StepOutcome};
use ezsdr_kernel::run::{RunState, Stage, StopCause, Termination};
use ezsdr_kernel::session::{Outcome, SessionAction};
use ezsdr_kernel::spec::{Ident, Scalar, Value};
use ezsdr_kernel::stream::BurstRecord;
use ezsdr_kernel::time::TimePoint;
use observe::*;
use serde_json::{Value as Json, json};
use support::{T0, finish_at, root, section};

/// The transmit clock starts at arm and the receive clock at T0, 2 s later, so transmit tick `2 000 000 + k` is receive sample `k` at 1 Msps.
const TX_AT_T0: i64 = 2_000_000;
/// The Run's end tick, past every exchange of these tests.
const END: i64 = T0 + 60_000_000;
const RESPONDER_TURNAROUND: &str = "ext.ezsdr.exec.native.ping.turnaround_ns";

/// A Spec, its BindingProfile and the Run's inputs.
struct Carrier {
    spec: Json,
    profile: Json,
    inputs: BTreeMap<ContentHash, Vec<u8>>,
}

/// The Mini Reactive Radio: `a` pings `b` at each of `pings` (transmit samples after T0), and the responder, whose `turnaround_ns` is declared `block_boundary`, answers on `b`. The Run is not stopped by the Spec.
fn carrier(temp: &rig::TempDir, pings: &[i64], turnaround_ns: i64) -> Carrier {
    let (ping_bytes, ping_ref) = experiments::waveform_of(&constant(1_000, (0.5, 0.0)));
    let (pong_bytes, mut pong_ref) = experiments::waveform_of(&constant(500, (0.0, 0.5)));
    pong_ref.id = Ident::parse("pong").unwrap();
    let hash = responder::impl_hash();
    let mut spec = experiments::ping_pong("a", "b", 1.0e6, &ping_ref, &pong_ref, pings[0], turnaround_ns, "drop_and_flag", 20_000, (responder::IMPL_ID, &hash));
    for offset in &pings[1..] {
        let mut entry = spec["schedule"][0].clone();
        entry["at"]["offset_ticks"] = json!(offset);
        spec["schedule"].as_array_mut().unwrap().push(entry);
    }
    declare_class(&mut spec, "responder", RESPONDER_TURNAROUND, "block_boundary");
    let environment = json!({ "sim.seed": 0, "sim.channel": { "couplings": [
        { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": -6.0, "delay_ns": 1_000 },
        { "tx": "b", "tx_channel": 0, "rx": "a", "rx_channel": 0, "gain_db": -6.0, "delay_ns": 1_000 }
    ] } });
    let profile = rig::ping_pong_profile("x3xx", "a", "b", false, &temp.0, environment);
    let inputs = BTreeMap::from([(ping_ref.hash.clone(), ping_bytes), (pong_ref.hash.clone(), pong_bytes)]);
    Carrier { spec, profile, inputs }
}

/// Runs the Carrier to `end` (or the Run's own end), with `executor` standing in for the profile's Executor.
fn run(carrier: &Carrier, executor: Option<Box<dyn Executor>>, end: i64) -> Manifest {
    let mut assembly = rig::assemble(&carrier.profile, carrier.inputs.clone());
    if let Some(executor) = executor {
        assembly.executors.insert(Ident::parse("exec").unwrap(), executor);
    }
    let run = ezsdr_kernel::coordinator::start_spec_run(&carrier.spec, &carrier.profile, assembly).expect("Spec Run starts");
    let clock = root(&run);
    finish_at(run, clock, end)
}

fn native(implementations: Vec<Implementation>) -> Box<dyn Executor> {
    Box::new(NativeExecutor::new(implementations).unwrap())
}

fn bursts(manifest: &Manifest, device: &str) -> Vec<BurstRecord> {
    serde_json::from_value(section(manifest, device, "ezsdr.radio.mock.bursts").clone()).unwrap()
}

/// A burst record's target tick, and its length in samples.
fn decision(record: &BurstRecord) -> (i64, u64) {
    (record.target.ticks_in(record.target.domain()).unwrap(), record.samples)
}

/// The targets of the bursts of one length (the responder's PONG is 500 samples, a Beacon's 300).
fn targets(manifest: &Manifest, device: &str, samples: u64) -> Vec<i64> {
    bursts(manifest, device).iter().map(decision).filter(|(_, len)| *len == samples).map(|(target, _)| target).collect()
}

fn failure(manifest: &Manifest) -> (Stage, &str) {
    match &manifest.termination.reason {
        Termination::Failed { stage, reason } => (*stage, reason),
        other => panic!("the Run did not fail: {other:?}"),
    }
}

// ---- relays: two components that update each other ----

const RELAY_X: &str = "ext.ezsdr.exec.native.relay.x";
const RELAY_OTHER: &str = "ext.ezsdr.exec.native.relay.other";
const RELAY_ID: &str = "ezsdr.acceptance.test_relay";

/// The highest `x` any relay has seen: a vacuity guard for the livelock test (a relay that never saw its update proves nothing).
static RELAY_HIGHEST: AtomicI64 = AtomicI64::new(0);

/// When its `atomic_realtime` `x` is not what it last saw, asks the other relay to set its own `x` one higher.
#[derive(Default)]
struct Relay {
    other: Option<Ident>,
    seen: i64,
}

impl Component for Relay {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        let other = ctx.descriptor.params.iter().find(|p| p.key.as_str() == RELAY_OTHER).map(|p| p.default.clone());
        let Some(Value::Scalar(Scalar::Str(other))) = other else { return Err(ModuleError::rejected("relay: no `other`")) };
        self.other = Some(Ident::parse(&other).unwrap());
        Ok(())
    }
    fn step(&mut self, until: TimePoint, params: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let Value::Scalar(Scalar::Int(x)) = params.value(RELAY_X, until)? else { return Err(ModuleError::rejected("relay: x is not an int")) };
        if *x != self.seen {
            self.seen = *x;
            RELAY_HIGHEST.fetch_max(*x, Ordering::SeqCst);
            out.push(Action::UpdateParameter {
                target: Target::Component { component: self.other.clone().unwrap() },
                key: ezsdr_kernel::spec::Key::parse(RELAY_X).unwrap(),
                value: Value::Scalar(Scalar::Int(*x + 1)),
                class: ezsdr_kernel::module_api::UpdateClass::AtomicRealtime,
                at: None,
            });
        }
        Ok(StepOutcome { progressed: false })
    }
}

fn relay() -> Implementation {
    Implementation { id: RELAY_ID.to_owned(), hash: ContentHash::of_bytes(b"ezsdr.acceptance.test_relay 1.0.0"), make: || Box::new(Relay::default()) }
}

// ---- C1 ----

#[test]
fn nx_11_a_block_straddling_the_effective_instant_keeps_the_old_turnaround() {
    // The update to 7 ms takes effect at receive sample 10 020, between the first block's first sample (10 000) and the PING's onset in it (10 046): the whole block keeps 5 ms (UC-4), so the first
    // PONG is at 15 046. The second PING's block starts at 20 000, after the update: 20 046 + 7 000.
    let temp = rig::TempDir::new("nx-11-straddle");
    let mut c = carrier(&temp, &[10_000, 20_000], 5_000_000);
    schedule(&mut c.spec, "b", 10_020, update("responder", RESPONDER_TURNAROUND, 7_000_000));
    let manifest = run(&c, None, END);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    // The fixture's precondition: the responder's radio cuts whole blocks of BLOCK_LEN samples from sample 0 (no jitter), so a block starts at 10 000 and the next at 12 000.
    let stats = section(&manifest, "dev_b", "ezsdr.radio.mock.stats");
    let block = u64::from(ezsdr_mock_radio::BLOCK_LEN);
    assert_eq!(block, 2_000);
    assert_eq!(stats["rx_samples"].as_u64().unwrap(), stats["rx_blocks"].as_u64().unwrap() * block, "{stats}");
    assert_eq!(bursts(&manifest, "dev_b").iter().map(decision).collect::<Vec<_>>(), vec![(TX_AT_T0 + 15_046, 500), (TX_AT_T0 + 27_046, 500)]);
}

// ---- C3 ----

#[test]
fn nx_11_two_scheduled_updates_at_one_instant_apply_in_schedule_order() {
    // Two updates at 12 000, whose order in the schedule is their order of arrival: the later one is in effect for the block at 20 000 (UC-2).
    for (first, second, expected) in [(6_000_000, 8_000_000, 28_046), (8_000_000, 6_000_000, 26_046)] {
        let temp = rig::TempDir::new("nx-11-same-instant");
        let mut c = carrier(&temp, &[20_000], 5_000_000);
        schedule(&mut c.spec, "b", 12_000, update("responder", RESPONDER_TURNAROUND, first));
        schedule(&mut c.spec, "b", 12_000, update("responder", RESPONDER_TURNAROUND, second));
        let manifest = run(&c, None, END);
        assert_eq!(targets(&manifest, "dev_b", 500), vec![TX_AT_T0 + expected], "{first} then {second}");
    }
}

// ---- C5 ----

#[test]
fn nx_11_a_spec_run_whose_responder_declares_a_cold_parameter_fails_prepare() {
    let temp = rig::TempDir::new("nx-11-cold");
    let mut c = carrier(&temp, &[10_000], 5_000_000);
    declare_class(&mut c.spec, "responder", "ext.ezsdr.exec.native.ping.rearm_samples", "cold");
    let manifest = run(&c, None, END);
    let (stage, reason) = failure(&manifest);
    assert_eq!(stage, Stage::Prepare);
    assert!(reason.starts_with("KC-12: ") && reason.contains("NX-11") && reason.contains("rearm_samples") && reason.contains("cold"), "{reason}");
    assert!(bursts(&manifest, "dev_b").is_empty());
}

#[test]
fn nx_11_a_negative_scheduled_turnaround_fails_the_run_with_the_responders_message() {
    // The Executor does not check a value against the schema (Q9); the responder does, at each lookup.
    let temp = rig::TempDir::new("nx-11-negative");
    let mut c = carrier(&temp, &[10_000], 5_000_000);
    schedule(&mut c.spec, "b", 5_000, update("responder", RESPONDER_TURNAROUND, -1));
    let manifest = run(&c, None, END);
    let (stage, reason) = failure(&manifest);
    assert_eq!(stage, Stage::Run);
    assert!(reason.starts_with("KC-30: ") && reason.contains("responder: turnaround must be ≥ 0"), "{reason}");
    assert!(bursts(&manifest, "dev_b").is_empty());
}

// ---- C6 ----

/// The Beacon's timers of one Run: its first at 13 337 µs, whole microseconds off every other wake of the Run (the 2 ms blocks, the 12 000 µs receive wake, the PING's samples at 10 000 and 10 046 plus their
/// ends), so a wake booked at the timer's instant is the only thing that steps the Run there.
const FIRST: i64 = 13_337;
const PERIOD_US: i64 = 2_503;
const LEAD_US: i64 = 3_000;

#[test]
fn nx_12_a_timer_with_no_input_fires_at_exactly_its_instant() {
    let _trace = trace_lock();
    let temp = rig::TempDir::new("nx-12-beacon");
    let mut c = carrier(&temp, &[10_000], 5_000_000);
    add_beacon(&mut c.spec, &mut c.profile, &mut c.inputs, "beacon", "b", 3, LEAD_US, PERIOD_US, 0);
    schedule(&mut c.spec, "b", FIRST, set_timer("beacon", 1));
    let manifest = run(&c, Some(native(vec![responder::implementation(), traced_beacon()])), END);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });

    let trace = trace_of("beacon");
    let timers: Vec<usize> = (0..trace.len()).filter(|i| trace[*i].kind == "on_timer").collect();
    assert_eq!(timers.len(), 3, "{trace:#?}");
    for (k, i) in timers.iter().enumerate() {
        let (token, at) = trace[*i].timer.unwrap();
        let until = trace[*i].until.unwrap();
        assert_eq!(token, k as u64 + 1);
        assert_eq!(ticks(at), T0 + (FIRST + k as i64 * PERIOD_US) * 1_000, "timer {token} is at the authored instant");
        assert_eq!(until, at, "timer {token} fires in the step at exactly its instant");
        let before = &trace[i - 1];
        assert_eq!(before.kind, "step", "{trace:#?}");
        assert!(ticks(before.until.unwrap()) < ticks(at), "no earlier step was eligible: {before:?} before {token}");
        assert_eq!(trace[*i].thread, trace[0].thread);
    }
    // Each burst is derived from `at`, not from `until` (which equals it here, so the expectation is the authored instants plus the lead).
    assert_eq!(targets(&manifest, "dev_b", 300), (0..3).map(|k| TX_AT_T0 + FIRST + k * PERIOD_US + LEAD_US).collect::<Vec<_>>());
    // The responder still answered the PING in the same Run.
    assert_eq!(targets(&manifest, "dev_b", 500), vec![TX_AT_T0 + 15_046]);
}

#[test]
fn nx_12_two_timers_of_one_component_at_one_instant_fire_in_arrival_order() {
    // Tokens 1 then 2 in one instant fire in the order they arrived (UC-2); the bursts are staggered so the two do not overlap on the stream (and arrive in time order, which the radio requires).
    let _trace = trace_lock();
    let temp = rig::TempDir::new("nx-12-pair");
    let mut c = carrier(&temp, &[10_000], 5_000_000);
    add_beacon(&mut c.spec, &mut c.profile, &mut c.inputs, "beacon", "b", 0, LEAD_US, PERIOD_US, 1_000);
    schedule(&mut c.spec, "b", FIRST, set_timer("beacon", 1));
    schedule(&mut c.spec, "b", FIRST, set_timer("beacon", 2));
    let manifest = run(&c, Some(native(vec![responder::implementation(), traced_beacon()])), END);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    let fired: Vec<(u64, i64, i64)> = trace_of("beacon").iter().filter(|e| e.kind == "on_timer").map(|e| (e.timer.unwrap().0, ticks(e.timer.unwrap().1), ticks(e.until.unwrap()))).collect();
    assert_eq!(fired, vec![(1, T0 + FIRST * 1_000, T0 + FIRST * 1_000), (2, T0 + FIRST * 1_000, T0 + FIRST * 1_000)]);
    // Token 1's burst is at the lead, token 2's a stagger later.
    assert_eq!(targets(&manifest, "dev_b", 300), vec![TX_AT_T0 + FIRST + LEAD_US, TX_AT_T0 + FIRST + LEAD_US + 1_000]);
}

// ---- C7 ----

#[test]
fn nx_08_a_scheduled_stop_of_a_component_ends_its_timers() {
    let _trace = trace_lock();
    let temp = rig::TempDir::new("nx-08-stop");
    let mut c = carrier(&temp, &[10_000], 5_000_000);
    add_beacon(&mut c.spec, &mut c.profile, &mut c.inputs, "beacon", "b", 10, LEAD_US, PERIOD_US, 0);
    schedule(&mut c.spec, "b", FIRST, set_timer("beacon", 1));
    schedule(&mut c.spec, "b", 18_000, stop(Some("beacon")));
    schedule(&mut c.spec, "b", 40_000, stop(None));
    let manifest = run(&c, Some(native(vec![responder::implementation(), traced_beacon()])), END);
    assert_eq!(manifest.termination.reason, Termination::Completed {});
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);

    // The timers at 13 337 and 15 840 fired, and their bursts went out; the one due at 18 343 is gone with the Stop at 18 000.
    assert_eq!(targets(&manifest, "dev_b", 300), vec![TX_AT_T0 + FIRST + LEAD_US, TX_AT_T0 + FIRST + PERIOD_US + LEAD_US]);
    let trace = trace_of("beacon");
    let count = |kind| trace.iter().filter(|entry| entry.kind == kind).count();
    assert_eq!((count("on_timer"), count("stop"), count("cleanup")), (2, 1, 1), "{trace:#?}");
    let stop_at = T0 + 18_000_000;
    assert!(trace.iter().filter(|entry| entry.kind != "cleanup" && entry.kind != "stop").all(|entry| ticks(entry.until.unwrap()) < stop_at), "nothing is called after the Stop's instant: {trace:#?}");
    // The Run went on to its own Stop: the responder answered the PING and a stopped Beacon cost it nothing.
    assert_eq!(targets(&manifest, "dev_b", 500), vec![TX_AT_T0 + 15_046]);
}

// ---- #135 (C-4): the Run's stop is not moved by a pending timer ----

#[test]
fn nx_12_a_pending_component_timer_does_not_move_a_simulation_runs_stop() {
    // #135: a Beacon with count 2 books its second timer 10 s ahead when the first fires (13 ms), and the Run's own `stop` comes at 25 ms. RS-6 step 1 cancels the wake the Executor booked for that
    // timer, so step 3's drain does not advance to it: the Run ends where the same Run with count 1 (no second timer) ends, and the Beacon is called no more after the stop.
    let _trace = trace_lock();
    let ended = |count: i64| {
        TRACE.lock().unwrap().clear();
        let temp = rig::TempDir::new("nx-12-pending");
        let mut c = carrier(&temp, &[10_000], 5_000_000);
        add_beacon(&mut c.spec, &mut c.profile, &mut c.inputs, "beacon", "b", count, LEAD_US, 10_000_000, 0);
        schedule(&mut c.spec, "b", FIRST, set_timer("beacon", 1));
        schedule(&mut c.spec, "b", 25_000, stop(None));
        let manifest = run(&c, Some(native(vec![responder::implementation(), traced_beacon()])), END);
        (manifest, trace_of("beacon"))
    };
    let (twin, twin_trace) = ended(1);
    let (manifest, trace) = ended(2);
    assert_eq!(manifest.termination.reason, Termination::Completed {});
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
    let instants = |m: &Manifest| m.run.transitions.iter().map(|row| row.at.map(ticks)).collect::<Vec<_>>();
    assert_eq!(instants(&manifest), instants(&twin), "the pending timer moved the Run's time");
    assert!(manifest.termination.at.is_some_and(|at| ticks(at) <= T0 + 25_000_000 + 1_000_000), "the Run ended at {:?}", manifest.termination.at);
    let count = |trace: &[Entry], kind| trace.iter().filter(|entry| entry.kind == kind).count();
    assert_eq!((count(&trace, "on_timer"), count(&twin_trace, "on_timer")), (1, 1), "{trace:#?}");
    assert!(
        trace.iter().filter(|entry| entry.kind != "cleanup" && entry.kind != "stop").all(|entry| ticks(entry.until.unwrap()) <= T0 + 25_000_000),
        "the Beacon was called after the Run's stop: {trace:#?}"
    );
}

// ---- C8 ----

/// Pushes one `Command` addressed to another component at its first step: the component-originated Command the Spec's schedule can no longer carry (`validate()` refuses a scheduled one).
#[derive(Default)]
struct Commander {
    sent: bool,
}

impl Component for Commander {
    fn prepare(&mut self, _ctx: ComponentContext) -> Result<(), ModuleError> {
        Ok(())
    }
    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        if !std::mem::replace(&mut self.sent, true) {
            out.push(Action::Command {
                target: Target::Component { component: Ident::parse("responder").unwrap() },
                ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
                verb: Ident::parse("start_rx").unwrap(),
                params: BTreeMap::new(),
                at: None,
            });
        }
        Ok(StepOutcome { progressed: false })
    }
}

fn commander() -> Implementation {
    Implementation { id: "ezsdr.acceptance.test_commander".to_owned(), hash: ContentHash::of_bytes(b"ezsdr.acceptance.test_commander 1.0.0"), make: || Box::new(Commander::default()) }
}

#[test]
fn nx_07_a_scheduled_command_to_a_component_is_refused_at_validate_and_the_run_never_starts() {
    let temp = rig::TempDir::new("nx-07-command");
    let mut c = carrier(&temp, &[10_000], 5_000_000);
    schedule(&mut c.spec, "b", 5_000, json!({ "kind": "command", "target": component("responder"), "ns": "test", "verb": "retune", "params": {} }));
    // The Run fails at validate and never reaches Running.
    let manifest = run(&c, None, END);
    let (stage, reason) = failure(&manifest);
    assert_eq!(stage, Stage::Validate);
    assert_eq!(reason, "NX-7: a component applies no Command or Emit, and responder is a component");
    assert!(manifest.run.transitions.iter().all(|t| !matches!(t.state, RunState::Running {})), "the Run never ran");
}

#[test]
fn nx_07_a_command_a_component_pushes_for_a_component_fails_the_run_at_the_first_step_that_reads_it() {
    let temp = rig::TempDir::new("nx-07-component-command");
    let mut c = carrier(&temp, &[10_000], 5_000_000);
    let commander_impl = commander();
    add_component(&mut c.spec, &mut c.profile, "commander", &commander_impl, &[]);
    let manifest = run(&c, Some(native(vec![responder::implementation(), commander_impl])), END);
    let (stage, reason) = failure(&manifest);
    assert_eq!(stage, Stage::Run);
    assert_eq!(reason, "KC-30: island_0: NX-7: ezsdr.exec.native 1.0.0 applies no Command for component responder");
    // The Command is refused by the first round, before the PING at 10 000 gets its answer.
    let at = manifest.termination.at.expect("a failed Run records when");
    assert!(ticks(at) < T0 + 10_000_000, "the Run failed at root tick {}", ticks(at));
    assert!(bursts(&manifest, "dev_b").is_empty());
}

// ---- C9 ----

#[test]
fn nx_07_two_components_updating_each_other_at_one_instant_are_a_step_livelock() {
    let temp = rig::TempDir::new("nx-07-livelock");
    let mut c = carrier(&temp, &[10_000], 5_000_000);
    let relay_impl = relay();
    for (id, other) in [("relay_a", "relay_b"), ("relay_b", "relay_a")] {
        add_component(&mut c.spec, &mut c.profile, id, &relay_impl, &[(RELAY_X, json!(0), Some("atomic_realtime")), (RELAY_OTHER, json!(other), None)]);
    }
    // One scheduled update starts the exchange: relay_b sees 1 and asks relay_a for 2, relay_a asks relay_b for 3, and so on at one instant.
    schedule(&mut c.spec, "b", 5_000, update("relay_b", RELAY_X, 1));
    RELAY_HIGHEST.store(0, Ordering::SeqCst);
    let manifest = run(&c, Some(native(vec![responder::implementation(), relay_impl])), END);
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { .. } }), "{:?}", manifest.termination.reason);
    assert!(
        manifest
            .events
            .delivered
            .iter()
            .any(|event| event.kind.as_str() == "ezsdr.STEP_LIVELOCK" && event.source == EventSource::Kernel {} && event.payload == json!({ "rounds": ezsdr_kernel::module_api::STEP_ROUND_CAP }))
    );
    assert!(manifest.run.transitions.iter().any(|t| matches!(t.state, RunState::Stopping { mode: ezsdr_kernel::run::CleanupMode::Abort })));
    // Each round applied one update, so the loop ran the cap's rounds, not one.
    let highest = RELAY_HIGHEST.load(Ordering::SeqCst);
    assert!(highest >= 500, "the relays saw {highest}");
}

// ---- C10 ----

#[test]
fn nx_09_a_simulation_run_with_updates_and_timers_is_reproducible() {
    let _trace = trace_lock();
    let temp = rig::TempDir::new("nx-09-repro");
    let mut c = carrier(&temp, &[10_000, 20_000, 30_000], 5_000_000);
    add_beacon(&mut c.spec, &mut c.profile, &mut c.inputs, "beacon", "b", 3, LEAD_US, PERIOD_US, 0);
    add_beacon(&mut c.spec, &mut c.profile, &mut c.inputs, "beacon2", "a", 1, LEAD_US, PERIOD_US, 0);
    // Entries in schedule order: 0-2 the PINGs, then two updates of one instant, one later, two timers of one instant (one per Beacon, the second Beacon's first), the period's update, the Beacon's Stop and the Run's.
    schedule(&mut c.spec, "b", 12_000, update("responder", RESPONDER_TURNAROUND, 6_000_000));
    schedule(&mut c.spec, "b", 12_000, update("responder", RESPONDER_TURNAROUND, 8_000_000));
    schedule(&mut c.spec, "b", 22_000, update("responder", RESPONDER_TURNAROUND, 9_000_000));
    // beacon2's entry comes first, so arrival order (beacon2, beacon) differs from component-id order (beacon, beacon2), which is the order the two fire in (NX-5).
    schedule(&mut c.spec, "b", FIRST, set_timer("beacon2", 1));
    schedule(&mut c.spec, "b", FIRST, set_timer("beacon", 1));
    schedule(&mut c.spec, "b", 14_000, update("beacon", beacon::params::PERIOD_NS, 4_007_000));
    schedule(&mut c.spec, "b", 25_000, stop(Some("beacon")));
    schedule(&mut c.spec, "b", 45_000, stop(None));

    let one = |_: ()| {
        let (executor, log) = recording(vec![responder::implementation(), traced_beacon()]);
        let manifest = run(&c, Some(executor), END);
        let log = log.lock().unwrap().clone();
        (manifest, log, trace_of("beacon"), trace_of("beacon2"))
    };
    let (first, first_log, first_trace, first_trace2) = one(());
    TRACE.lock().unwrap().clear();
    let (second, second_log, second_trace, second_trace2) = one(());
    let short = |log: &[(Seen, String)]| log.iter().map(|(seen, _)| seen.clone()).collect::<Vec<_>>();
    let first_seen = short(&first_log);
    assert_eq!(first.termination.reason, Termination::Completed {});

    // (1) What the Executor received and its components submitted, with the ids admission gave, in the order of the Spec (instant, then schedule index) and then of the Run.
    let received = |id, text: &str| Seen::Received(id, text.to_owned());
    let submitted = |id, text: &str| Seen::Submitted(Some(id), text.to_owned());
    let t0 = |us: i64| T0 + us * 1_000;
    let expected = vec![
        // The start batch: entries by instant, the PINGs (ids 1, 7, 9) going to the radio, the Executor's own in schedule order at one instant.
        received(2, &format!("update responder turnaround_ns=6000000 @Some({})", t0(12_000))),
        received(3, &format!("update responder turnaround_ns=8000000 @Some({})", t0(12_000))),
        received(4, &format!("timer beacon2 #1 @{}", t0(FIRST))),
        received(5, &format!("timer beacon #1 @{}", t0(FIRST))),
        received(6, &format!("update beacon period_ns=4007000 @Some({})", t0(14_000))),
        received(8, &format!("update responder turnaround_ns=9000000 @Some({})", t0(22_000))),
        // The Run: the first PONG (block 10 000 holds the PING; old turnaround), both timers of 13 337 (beacon first although it arrived second: component order; a component's own SetTimer comes back to the Executor with its id), the
        // second and third timers of the Beacon (the second read the new period), the second PONG at the 8 ms of the later same-instant update, the Beacon's Stop at its instant, the third PONG at 9 ms.
        submitted(10, "tx b/tx/s0 500smp @15046"),
        submitted(11, &format!("tx b/tx/s0 300smp @{}", t0(FIRST + LEAD_US))),
        submitted(12, &format!("timer beacon #2 @{}", t0(FIRST + PERIOD_US))),
        submitted(13, &format!("tx a/tx/s0 300smp @{}", t0(FIRST + LEAD_US))),
        received(12, &format!("timer beacon #2 @{}", t0(FIRST + PERIOD_US))),
        submitted(14, &format!("tx b/tx/s0 300smp @{}", t0(FIRST + PERIOD_US + LEAD_US))),
        submitted(15, &format!("timer beacon #3 @{}", t0(FIRST + PERIOD_US + 4_007))),
        received(15, &format!("timer beacon #3 @{}", t0(FIRST + PERIOD_US + 4_007))),
        submitted(16, &format!("tx b/tx/s0 300smp @{}", t0(FIRST + PERIOD_US + 4_007 + LEAD_US))),
        submitted(17, "tx b/tx/s0 500smp @28046"),
        received(18, "stop beacon"),
        submitted(19, "tx b/tx/s0 500smp @39046"),
    ];
    assert_eq!(first_seen, expected);
    // The two Runs agree on every Action, field by field (metadata, waveform reference, late policy, node, id), not only on the short lines.
    assert_eq!(first_log, second_log);
    assert_eq!((&first_trace, &first_trace2), (&second_trace, &second_trace2));
    // (2) The Manifests agree, (3) and so do the radios' decisions, which are the targets the three features give.
    assert_eq!(rig::determinism_projection(&first), rig::determinism_projection(&second));
    let decisions = |manifest: &Manifest, device: &str| bursts(manifest, device).iter().map(decision).collect::<Vec<_>>();
    for device in ["dev_a", "dev_b"] {
        assert!(!bursts(&first, device).is_empty());
        assert_eq!(bursts(&first, device), bursts(&second, device), "{device}: the whole burst records");
    }
    assert_eq!(
        decisions(&first, "dev_b"),
        vec![
            (TX_AT_T0 + 15_046, 500),
            (TX_AT_T0 + FIRST + LEAD_US, 300),
            (TX_AT_T0 + FIRST + PERIOD_US + LEAD_US, 300),
            (TX_AT_T0 + FIRST + PERIOD_US + 4_007 + LEAD_US, 300),
            (TX_AT_T0 + 28_046, 500),
            (TX_AT_T0 + 39_046, 500)
        ]
    );
    assert_eq!(first_trace.iter().filter(|e| e.kind == "on_timer").count(), 3);
    assert_eq!(first_trace2.iter().filter(|e| e.kind == "on_timer").count(), 1);
}

// ---- Phase 10 stage C′ (S4): a Session addresses a component (RS-13) ----

const LOG_X: &str = "ext.ezsdr.exec.native.log.x";
const LOG_Y: &str = "ext.ezsdr.exec.native.log.y";
const LOG_FIXED: &str = "ext.ezsdr.exec.native.log.fixed";
const LOGGER_ID: &str = "ezsdr.acceptance.session_logger";

/// What the logger saw at one step: the test's operation counter at that moment, the step's `until`, and `x`, `y`.
type Logged = (usize, i64, i64, i64);

static LOGGED: Mutex<Vec<Logged>> = Mutex::new(Vec::new());
static OPERATION: AtomicUsize = AtomicUsize::new(0);
/// One logger test at a time: the log and the counter are process-wide because an `Implementation`'s `make` captures nothing.
static LOGGING: Mutex<()> = Mutex::new(());

/// Records `(operation, until, x, y)` at every step. `x` is read at the step's `until` (`atomic_realtime`); `y` at the previous step's `until`, the block's first instant (`block_boundary`).
#[derive(Default)]
struct Logger {
    previous: Option<TimePoint>,
}

impl Component for Logger {
    fn prepare(&mut self, _: ComponentContext) -> Result<(), ModuleError> {
        Ok(())
    }
    fn step(&mut self, until: TimePoint, params: &Params<'_>, _out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let int = |value: &Value| match value {
            Value::Scalar(Scalar::Int(n)) => *n,
            other => panic!("not an int: {other:?}"),
        };
        let (x, y) = (int(params.value(LOG_X, until)?), int(params.value(LOG_Y, self.previous.unwrap_or(until))?));
        LOGGED.lock().unwrap().push((OPERATION.load(Ordering::SeqCst), ticks(until), x, y));
        self.previous = Some(until);
        Ok(StepOutcome { progressed: false })
    }
}

fn logger() -> Implementation {
    Implementation { id: LOGGER_ID.to_owned(), hash: ContentHash::of_bytes(b"ezsdr.acceptance.session_logger 1.0.0"), make: || Box::new(Logger::default()) }
}

/// The ping-pong rig's Session: the profile with its recorder fed from `a`, and a `session_spec` whose component `responder` is the logger (`x` `atomic_realtime`, `y` `block_boundary`, `fixed` with no class).
fn logger_session(temp: &rig::TempDir, extra: &[(&str, &str)]) -> Result<ezsdr_kernel::coordinator::RunHandle, ezsdr_kernel::spec::SpecError> {
    let c = carrier(temp, &[10_000], 5_000_000);
    let mut profile = c.profile.clone();
    profile["bindings"]["rec"]["feed"] = experiments::rx_feed("a", 0);
    let mut component = c.spec["graph"]["components"]["responder"].clone();
    let decl = |key: &str, class: Option<&str>| {
        let mut decl = json!({ "key": key, "schema": {}, "default": 0 });
        if let Some(class) = class {
            decl["update_class"] = json!(class);
        }
        decl
    };
    let mut params = vec![decl(LOG_X, Some("atomic_realtime")), decl(LOG_Y, Some("block_boundary")), decl(LOG_FIXED, None)];
    params.extend(extra.iter().map(|(key, class)| decl(key, Some(class))));
    component["params"] = json!(params);
    component["impl"] = json!({ "kind": "ezsdr.impl.native", "id": LOGGER_ID, "hash": logger().hash });
    let session_spec = json!({ "version": 1, "graph": { "components": { "responder": component }, "links": c.spec["graph"]["links"].clone() } });
    let mut assembly = rig::assemble(&profile, c.inputs.clone());
    assembly.executors.insert(Ident::parse("exec").unwrap(), native(vec![logger()]));
    let initial = support::rx0_tx0(&assembly);
    ezsdr_kernel::coordinator::connect_session_spec(&profile, &initial, Some(&session_spec), assembly)
}

fn set_responder(key: &str, value: i64) -> SessionAction {
    SessionAction::SetParameter { target: Target::Component { component: Ident::parse("responder").unwrap() }, key: ezsdr_kernel::spec::Key::parse(key).unwrap(), value: Value::from(value), at: None }
}

/// The check a refusal of an Action for a stopped component names (NX-8).
const STOPPED: &str = "ezsdr.component_stopped";

#[test]
fn nx_08_a_session_update_for_a_stopped_component_is_refused_and_leaves_effective() {
    let _one = LOGGING.lock().unwrap_or_else(|e| e.into_inner());
    LOGGED.lock().unwrap().clear();
    let temp = rig::TempDir::new("nx-08-refused");
    let mut run = logger_session(&temp, &[]).expect("the Session connects");
    let clock = root(&run);
    let target = Target::Component { component: Ident::parse("responder").unwrap() };
    let stop = || SessionAction::Stop { target: Some(target.clone()) };
    let shown = |run: &ezsdr_kernel::coordinator::RunHandle| run.effective().values().find_map(|keys| keys.get(&ezsdr_kernel::spec::Key::parse(LOG_X).unwrap()).cloned());
    run.submit(set_responder(LOG_X, 1), None).unwrap();
    run.advance_to(TimePoint::new(clock, T0 + 10_000_000)).unwrap();
    run.submit(stop(), None).unwrap();
    run.advance_to(TimePoint::new(clock, T0 + 11_000_000)).unwrap();
    run.submit(set_responder(LOG_X, 7), None).unwrap();
    run.submit(stop(), None).unwrap();
    run.advance_to(TimePoint::new(clock, T0 + 20_000_000)).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    assert_eq!(shown(&run), Some(Value::from(1)), "the refused value is not shown");
    let manifest = support::finish_checked(run);
    let (row, bodies) = refusals_of(&manifest, "responder");
    assert_eq!((row.count, bodies), (1, vec![(2, STOPPED.to_owned())]), "the update alone: the second Stop is silent");
}

/// Once the Run is at 8 ms, pushes for `responder` an update, a timer and a Stop.
#[derive(Default)]
struct Poker {
    sent: bool,
}

impl Component for Poker {
    fn prepare(&mut self, _: ComponentContext) -> Result<(), ModuleError> {
        Ok(())
    }
    fn step(&mut self, until: TimePoint, _: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        if ticks(until) >= T0 + 8_000_000 && !std::mem::replace(&mut self.sent, true) {
            let target = Target::Component { component: Ident::parse("responder").unwrap() };
            let key = ezsdr_kernel::spec::Key::parse(RESPONDER_TURNAROUND).unwrap();
            out.push(Action::UpdateParameter { target: target.clone(), key, value: Value::from(6_000_000), class: ezsdr_kernel::module_api::UpdateClass::BlockBoundary, at: None });
            out.push(Action::SetTimer { target: target.clone(), at: ezsdr_kernel::time::AbsoluteDeadline::new(until), token: 1 });
            out.push(Action::Stop { target: Some(target) });
        }
        Ok(StepOutcome { progressed: false })
    }
}

fn poker() -> Implementation {
    Implementation { id: "ezsdr.acceptance.test_poker".to_owned(), hash: ContentHash::of_bytes(b"ezsdr.acceptance.test_poker 1.0.0"), make: || Box::new(Poker::default()) }
}

#[test]
fn nx_08_a_component_s_actions_for_a_stopped_component_are_refused_and_a_policy_can_stop_the_run() {
    for stops in [false, true] {
        let temp = rig::TempDir::new("nx-08-poker");
        let mut c = carrier(&temp, &[10_000], 5_000_000);
        add_component(&mut c.spec, &mut c.profile, "poker", &poker(), &[]);
        schedule(&mut c.spec, "b", 5_000, stop(Some("responder")));
        schedule(&mut c.spec, "b", 40_000, stop(None));
        if stops {
            c.spec["policies"] = json!({ "failure": { "ezsdr.COMPONENT_ACTION_REFUSED": "stop" } });
        }
        let manifest = run(&c, Some(native(vec![responder::implementation(), poker()])), END);
        // The refusal is filed under the component it was for, as the Executor reports it.
        let (row, bodies) = refusals_of(&manifest, "responder");
        assert_eq!((row.count, bodies), (2, vec![(2, STOPPED.to_owned()), (1, STOPPED.to_owned())]), "stops={stops}");
        let want = if stops { Termination::Stopped { cause: StopCause::Policy { event: refused_kind() } } } else { Termination::Completed {} };
        assert_eq!(manifest.termination.reason, want);
    }
}

#[test]
fn rs_13_a_session_set_parameter_reaches_a_component_at_the_step_at_or_after_its_instant() {
    let _one = LOGGING.lock().unwrap_or_else(|e| e.into_inner());
    LOGGED.lock().unwrap().clear();
    OPERATION.store(0, Ordering::SeqCst);
    let temp = rig::TempDir::new("rs-13-session-x");
    let mut run = logger_session(&temp, &[]).expect("the Session connects");
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 10_000_000)).unwrap();
    // Operation 1: the dispatch. The round `advance_to` ran at this instant was operation 0's, so an observation recorded there is valid and holds the old value.
    OPERATION.store(1, Ordering::SeqCst);
    let at = ticks(run.now());
    let entry = run.submit(set_responder(LOG_X, 7), None).unwrap();
    assert!(matches!(&entry.outcome, Outcome::Admitted { dispatched, .. } if dispatched.len() == 1), "{entry:?}");
    OPERATION.store(2, Ordering::SeqCst);
    run.advance_to(TimePoint::new(clock, T0 + 20_000_000)).unwrap();
    // Operation 3: a `block_boundary` key is read at the block's first instant.
    OPERATION.store(3, Ordering::SeqCst);
    let at_y = ticks(run.now());
    run.submit(set_responder(LOG_Y, 5), None).unwrap();
    OPERATION.store(4, Ordering::SeqCst);
    run.advance_to(TimePoint::new(clock, T0 + 30_000_000)).unwrap();
    let _ = support::finish_checked(run);

    let seen = LOGGED.lock().unwrap().clone();
    let before: Vec<_> = seen.iter().filter(|(op, ..)| *op == 0).collect();
    let after: Vec<_> = seen.iter().filter(|(op, ..)| (1..3).contains(op)).collect();
    assert!(!before.is_empty() && !after.is_empty(), "the component stepped on both sides: {seen:?}");
    assert!(before.iter().all(|(_, _, x, _)| *x == 0), "before the dispatch x is the default: {before:?}");
    let first = after[0];
    assert!(first.1 >= at && first.2 == 7, "the first observation after the dispatch is at or after its instant and holds 7: {first:?} (instant {at})");
    assert!(seen.iter().filter(|(op, ..)| *op >= 1).all(|(_, _, x, _)| *x == 7), "and every later one: {seen:?}");
    assert!(seen.iter().filter(|(_, until, ..)| *until < at).all(|(_, _, x, _)| *x == 0), "nothing earlier than the instant changes: {seen:?}");
    // y: the step whose block began before `at_y` keeps the old value; a block that began at or after it reads the new one. The expectation is computed from the log's own block starts.
    let mut start = None;
    for (op, until, _, y) in &seen {
        let block = start.unwrap_or(*until);
        let expected = if *op >= 3 && block >= at_y { 5 } else { 0 };
        assert_eq!(*y, expected, "step to {until}, block from {block}: {seen:?}");
        start = Some(*until);
    }
    assert!(seen.iter().any(|(_, _, _, y)| *y == 5), "the block-boundary update was read: {seen:?}");
}

#[test]
fn rs_19_a_session_set_parameter_with_a_time_applies_at_that_time_and_a_foreign_clock_costs_only_itself() {
    let _one = LOGGING.lock().unwrap_or_else(|e| e.into_inner());
    LOGGED.lock().unwrap().clear();
    OPERATION.store(0, Ordering::SeqCst);
    let temp = rig::TempDir::new("rs-19-session-at");
    let mut run = logger_session(&temp, &[]).expect("the Session connects");
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 10_000_000)).unwrap();
    let timed = |key: &str, value: i64, at: TimePoint| {
        let SessionAction::SetParameter { target, key, value, .. } = set_responder(key, value) else { unreachable!() };
        SessionAction::SetParameter { target, key, value, at: Some(at) }
    };
    let entry = run.submit(timed(LOG_X, 9, TimePoint::new(ezsdr_kernel::id::ClockDomainId::UTC, 5)), None).unwrap();
    assert!(matches!(&entry.outcome, Outcome::Rejected { violations } if violations[0].check.as_str() == "ezsdr.time"), "{entry:?}");
    let at = T0 + 15_000_001;
    // `at` lies inside a block, so for `y` the block's start and its end fall on different sides of it.
    for (key, value) in [(LOG_X, 7), (LOG_Y, 5)] {
        let entry = run.submit(timed(key, value, TimePoint::new(clock, at)), None).unwrap();
        assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{entry:?}");
    }
    run.advance_to(TimePoint::new(clock, T0 + 20_000_000)).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let _ = support::finish_checked(run);
    let seen = LOGGED.lock().unwrap().clone();
    assert!(seen.iter().any(|(_, until, ..)| (T0 + 10_000_000..at).contains(until)) && seen.iter().any(|(_, until, ..)| *until >= at), "steps on both sides: {seen:?}");
    assert!(seen.iter().all(|(_, until, x, _)| *x == if *until >= at { 7 } else { 0 }), "7 from its time on, and not before: {seen:?}");
    // y is read at the block's first instant: the block that holds `at` keeps the old value.
    for pair in seen.windows(2) {
        let (block, until, y) = (pair[0].1, pair[1].1, pair[1].3);
        assert_eq!(y, if block >= at { 5 } else { 0 }, "step to {until}, block from {block}: {seen:?}");
    }
    assert!(seen.windows(2).any(|pair| pair[0].1 < at && at < pair[1].1), "one block holds the time: {seen:?}");
    assert!(seen.iter().any(|(_, _, _, y)| *y == 5), "the block-boundary update was read: {seen:?}");
}

#[test]
fn rs_13_a_session_set_parameter_the_component_does_not_declare_is_refused_not_fatal() {
    let _one = LOGGING.lock().unwrap_or_else(|e| e.into_inner());
    LOGGED.lock().unwrap().clear();
    OPERATION.store(0, Ordering::SeqCst);
    let temp = rig::TempDir::new("rs-13-session-refused");
    let mut run = logger_session(&temp, &[]).expect("the Session connects");
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 10_000_000)).unwrap();
    let refused = |run: &mut ezsdr_kernel::coordinator::RunHandle, key: &str| run.submit(set_responder(key, 9), None).unwrap();
    for key in ["ext.ezsdr.exec.native.log.nothing", LOG_FIXED] {
        let entry = refused(&mut run, key);
        assert!(matches!(&entry.outcome, Outcome::Rejected { violations } if violations.iter().any(|v| v.check.as_str() == "ezsdr.update_class")), "{key}: {entry:?}");
    }
    assert!(matches!(run.state(), RunState::Running {}), "a refusal is not a failure: {:?}", run.state());
    let entry = run.submit(set_responder(LOG_X, 3), None).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{entry:?}");
    assert_eq!(entry.seq, 2, "the refusals took numbers of their own (RS-15)");
    run.advance_to(TimePoint::new(clock, T0 + 20_000_000)).unwrap();
    let manifest = support::finish_checked(run);
    assert_eq!(manifest.action_log.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![0, 1, 2], "the refusals are logged, densely");
    let seen = LOGGED.lock().unwrap().clone();
    assert!(seen.iter().all(|(_, _, x, y)| *y == 0 && (*x == 0 || *x == 3)), "no refused value reached the component: {seen:?}");
    assert!(seen.iter().any(|(_, _, x, _)| *x == 3), "the valid update after the refusals applied: {seen:?}");
}

#[test]
fn nx_07_a_session_command_to_a_component_is_refused_at_admission_and_the_session_goes_on() {
    // O7: a component applies no Command, so a Session's is refused at admission (`ezsdr.target`, "NX-7: …"), logged, and never reaches the Executor, which would fail the step and end the Run. The Session stays
    // `Running`, and a valid update after the refusal still applies. (A Session has no verb that compiles to an `Emit`.)
    let _one = LOGGING.lock().unwrap_or_else(|e| e.into_inner());
    LOGGED.lock().unwrap().clear();
    OPERATION.store(0, Ordering::SeqCst);
    let temp = rig::TempDir::new("nx-07-session-command");
    let mut run = logger_session(&temp, &[]).expect("the Session connects");
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 10_000_000)).unwrap();
    let command = SessionAction::Vocabulary {
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        target: Target::Component { component: Ident::parse("responder").unwrap() },
        at: None,
        params: BTreeMap::new(),
    };
    let entry = run.submit(command, None).unwrap();
    assert!(
        matches!(&entry.outcome, Outcome::Rejected { violations } if violations.len() == 1 && violations[0].check.as_str() == "ezsdr.target" && violations[0].reason.starts_with("NX-7: ") && violations[0].reason.contains("responder")),
        "{entry:?}"
    );
    run.advance_to(TimePoint::new(clock, T0 + 15_000_000)).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "a refusal is not a failure: {:?}", run.state());
    let entry = run.submit(set_responder(LOG_X, 3), None).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{entry:?}");
    assert_eq!(entry.seq, 1, "the refusal took a number of its own (RS-15)");
    run.advance_to(TimePoint::new(clock, T0 + 25_000_000)).unwrap();
    let manifest = support::finish_checked(run);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert!(LOGGED.lock().unwrap().iter().any(|(_, _, x, _)| *x == 3), "the update after the refusal applied");
}

#[test]
fn nx_11_a_session_component_declaring_a_cold_parameter_fails_prepare() {
    let temp = rig::TempDir::new("nx-11-session-cold");
    for class in ["cold", "hardware_timed"] {
        let run = logger_session(&temp, &[("ext.ezsdr.exec.native.log.slow", class)]).expect("the session_spec parses; the refusal is the Run's");
        let manifest = support::finish_checked(run);
        let (stage, reason) = failure(&manifest);
        assert_eq!(stage, Stage::Prepare, "{class}");
        assert!(reason.contains("NX-11") && reason.contains("log.slow") && reason.contains(class), "{reason}");
    }
}

// ---- Phase 10 stage C′ (S3): the Run's refusal of a component's Action is dropped, counted and reported (NX-6) ----

/// The Refuser starts at the first step at or after this instant, once the Session is running.
const REFUSER_START: i64 = T0 + 5_000_000;

/// A Session on the ping-pong rig (the recorder fed from `a`) whose graph holds the Refusers `(name, script)`, one Island each on the Executor `exec`, and whose `session_spec` carries `policies`;
/// `events_bound` is the profile's N (RS-34a).
fn refuser_session(temp: &rig::TempDir, components: &[(&str, &str)], events_bound: Option<u64>, policies: Option<Json>, held: &[&[u8]]) -> ezsdr_kernel::coordinator::RunHandle {
    refuser_session_in(temp, components, false, events_bound, policies, held)
}

/// `refuser_session`, with all the components on one Island when `one_island` is set.
fn refuser_session_in(temp: &rig::TempDir, components: &[(&str, &str)], one_island: bool, events_bound: Option<u64>, policies: Option<Json>, held: &[&[u8]]) -> ezsdr_kernel::coordinator::RunHandle {
    let c = carrier(temp, &[10_000], 5_000_000);
    let mut profile = c.profile.clone();
    profile["bindings"]["rec"]["feed"] = experiments::rx_feed("a", 0);
    // No component has a port, so only the recorder's link is placed.
    profile["placements"]["links"] = json!([c.profile["placements"]["links"][0].clone()]);
    let placed = |names: Vec<&str>| names.into_iter().map(|name| json!({ "component": name, "memory_domain": { "node": 0, "local": 0 } })).collect::<Vec<_>>();
    profile["placements"]["islands"] = if one_island {
        json!([{ "id": { "node": 0, "local": 0 }, "executor": "exec", "components": placed(components.iter().map(|(name, _)| *name).collect()) }])
    } else {
        Json::Array(components.iter().enumerate().map(|(i, (name, _))| json!({ "id": { "node": 0, "local": i }, "executor": "exec", "components": placed(vec![*name]) })).collect())
    };
    if let Some(n) = events_bound {
        profile["environment"]["ezsdr.events"] = json!({ "delivered_per_source_kind": n });
    }
    let graph: serde_json::Map<String, Json> = components.iter().map(|(name, script)| ((*name).to_owned(), component_json(name, &refuser(), &refuser_params(script, REFUSER_START)))).collect();
    let mut session_spec = json!({ "version": 1, "graph": { "components": graph, "links": [] } });
    if let Some(policies) = policies {
        session_spec["policies"] = policies;
    }
    let mut assembly = rig::assemble(&profile, held.iter().map(|bytes| (ContentHash::of_bytes(bytes), bytes.to_vec())).collect());
    assembly.executors.insert(Ident::parse("exec").unwrap(), native(vec![refuser()]));
    let initial = support::rx0_tx0(&assembly);
    ezsdr_kernel::coordinator::connect_session_spec(&profile, &initial, Some(&session_spec), assembly).expect("the Session connects")
}

/// The three refusals of `input,target,class`: a `TxBurst` of bytes the Run does not hold, a `TxBurst` aimed at an output, an `UpdateParameter` of a key the component does not declare.
fn three() -> Vec<(u8, String)> {
    vec![(0, "ezsdr.input".to_owned()), (0, "ezsdr.target".to_owned()), (2, "ezsdr.update_class".to_owned())]
}

#[test]
fn nx_06_a_session_goes_on_after_the_run_refuses_a_component_action() {
    let _one = refusing();
    let temp = rig::TempDir::new("nx-06-session");
    let mut run = refuser_session(&temp, &[("refuser", "input,target,class")], None, None, &[]);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 30_000_000)).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "a refusal does not end the Session: {:?}", run.state());
    let manifest = support::finish_checked(run);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }, "the test's own stop, not Failed");
    let (row, bodies) = refusals_of(&manifest, "refuser");
    assert_eq!((row.count, row.dropped, row.omitted), (3, 0, 0), "{row:?}");
    assert_eq!(bodies, three());
    // The valid Action pushed after each refusal was applied: the component saw each value in turn, up to the third.
    assert_eq!(ys("refuser"), vec![0, 1, 2, 3]);
    // `continue`, not `mark_artifact`: the recorder's artifact carries no mark.
    assert!(manifest.artifacts.values().flatten().all(|artifact| artifact.marks.is_empty()), "{:?}", manifest.artifacts);
}

#[test]
fn nx_06_a_spec_run_s_refusal_is_counted_and_the_run_completes() {
    let _one = refusing();
    let temp = rig::TempDir::new("nx-06-spec-run");
    let mut c = carrier(&temp, &[10_000], 5_000_000);
    add_component(&mut c.spec, &mut c.profile, "refuser", &refuser(), &refuser_params("input,target,class", REFUSER_START));
    schedule(&mut c.spec, "b", 40_000, stop(None));
    let manifest = run(&c, Some(native(vec![responder::implementation(), refuser()])), END);
    assert_eq!(manifest.termination.reason, Termination::Completed {}, "Session and Spec Run alike (NX-6)");
    let (row, bodies) = refusals_of(&manifest, "refuser");
    assert_eq!((row.count, row.dropped, row.omitted), (3, 0, 0), "{row:?}");
    assert_eq!(bodies, three());
    assert_eq!(ys("refuser"), vec![0, 1, 2, 3]);
}

#[test]
fn nx_06_a_native_executor_serving_two_islands_reports_each_refusal_under_its_own_island() {
    let _one = refusing();
    let temp = rig::TempDir::new("nx-06-two-islands");
    let mut run = refuser_session(&temp, &[("comp_a", "input"), ("comp_b", "target")], None, None, &[]);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 30_000_000)).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let manifest = support::finish_checked(run);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    let ((row_a, bodies_a), (row_b, bodies_b)) = (refusals_of(&manifest, "comp_a"), refusals_of(&manifest, "comp_b"));
    assert_eq!((row_a.count, row_b.count), (1, 1));
    assert_eq!((bodies_a, bodies_b), (vec![(0, "ezsdr.input".to_owned())], vec![(0, "ezsdr.target".to_owned())]));
    let island = |row: &ezsdr_kernel::event::CounterRow| match &row.source {
        EventSource::Component { island, .. } => *island,
        other => panic!("{other:?}"),
    };
    assert_ne!(island(&row_a), island(&row_b), "each refusal is filed under the Island that places its component");
}

#[test]
fn nx_06_two_components_each_get_their_own_first_event() {
    // N = 1: each component's row delivers its first body and omits the rest, so one component's refusals do not spend the other's slot (RS-34a); a shared row would deliver one body of the four.
    // On two Islands and on one: the Island's view admits both components, and each still has its own row, bound and notice.
    let _one = refusing();
    for one_island in [false, true] {
        let temp = rig::TempDir::new("nx-06-bound");
        let mut run = refuser_session_in(&temp, &[("comp_a", "input,input"), ("comp_b", "target,target")], one_island, Some(1), None, &[]);
        let clock = root(&run);
        run.advance_to(TimePoint::new(clock, T0 + 30_000_000)).unwrap();
        let manifest = support::finish_checked(run);
        let mut sources = Vec::new();
        for (name, check) in [("comp_a", "ezsdr.input"), ("comp_b", "ezsdr.target")] {
            let (row, bodies) = refusals_of(&manifest, name);
            assert_eq!((row.count, row.dropped, row.omitted), (2, 0, 1), "{name} (one Island: {one_island}): {row:?}");
            assert_eq!(bodies, vec![(0, check.to_owned())], "{name} (one Island: {one_island})");
            sources.push(serde_json::to_value(&row.source).unwrap());
        }
        // Each notice names its own row.
        let refused = serde_json::json!(ezsdr_kernel::event::EventKind::COMPONENT_ACTION_REFUSED);
        let mut notices: Vec<_> = manifest
            .events
            .delivered
            .iter()
            .filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::EVENTS_OMITTED)
            .map(|event| (event.payload["source"].clone(), event.payload["kind"].clone()))
            .collect();
        notices.sort_by_key(|(source, _)| source.to_string());
        let mut expected: Vec<_> = sources.into_iter().map(|source| (source, refused.clone())).collect();
        expected.sort_by_key(|(source, _)| source.to_string());
        assert_eq!(notices, expected, "one notice per cut row, naming it (one Island: {one_island})");
    }
}

#[test]
fn rs_26_a_session_spec_policy_makes_a_refusal_stop_the_run() {
    // The user's opt-in to fail-fast: `policies.failure` names the new kind and the Session ends on the first refusal.
    let _one = refusing();
    let temp = rig::TempDir::new("nx-06-policy");
    // A refusal for any reason but the dispatch freeze keeps its Policy reaction (NX-6): `ezsdr.input` here, under `stop` and under `abort`.
    for reaction in ["stop", "abort"] {
        let policies = json!({ "failure": { "ezsdr.COMPONENT_ACTION_REFUSED": reaction } });
        let mut run = refuser_session(&temp, &[("refuser", "input")], None, Some(policies), &[]);
        let clock = root(&run);
        // The refusal is the component's only one, and the Policy ends the Run on it; the advance finds the Run ended.
        let _ = run.advance_to(TimePoint::new(clock, T0 + 30_000_000));
        let manifest = support::finish_checked(run);
        assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: refused_kind() } }, "{reaction}");
        // The Policy's own end carries the reaction's mode: `abort` is not an orderly `stop`.
        let mode = if reaction == "abort" { ezsdr_kernel::run::CleanupMode::Abort } else { ezsdr_kernel::run::CleanupMode::Orderly };
        let stopping: Vec<_> = manifest.run.transitions.iter().filter_map(|t| if let RunState::Stopping { mode } = t.state { Some(mode) } else { None }).collect();
        assert_eq!(stopping, [mode], "{reaction}");
        let (row, _) = refusals_of(&manifest, "refuser");
        assert_eq!(row.count, 1, "{reaction}: {row:?}");
    }
}

#[test]
fn kc_30_an_executor_internal_error_in_a_session_component_fails_the_run() {
    // The contrast with a refusal: a component whose own `step` fails ends the Run, with the Island and the message.
    let _one = refusing();
    let temp = rig::TempDir::new("kc-30-boom");
    let mut run = refuser_session(&temp, &[("refuser", "boom")], None, None, &[]);
    let clock = root(&run);
    let _ = run.advance_to(TimePoint::new(clock, T0 + 30_000_000));
    let manifest = support::finish_checked(run);
    let (stage, reason) = failure(&manifest);
    assert_eq!(stage, Stage::Run);
    assert!(reason.starts_with("KC-30: ") && reason.contains("island_0") && reason.contains("boom"), "{reason}");
}

// ---- Phase 10 stage C′ (S2, S7): a Session's component steps and answers; its declared inputs ----

/// The Mini Reactive Radio as a Session: the Spec Run's responder, graph and link as the `session_spec`, the PONG declared in `inputs` when `declared` (its bytes are in the Assembly either way), the recorder fed from `a`.
/// The PING is not scheduled: the test submits it (`ping_session`'s second value is its bytes).
fn ping_session(temp: &rig::TempDir, declared: bool) -> Result<(ezsdr_kernel::coordinator::RunHandle, Vec<u8>), ezsdr_kernel::spec::SpecError> {
    ping_session_of(temp, declared, None).map(|(run, ping, _)| (run, ping))
}

/// `ping_session`, with `arm_order` as the profile's `ezsdr.arm_order` when given, and the profile the Session was connected on.
fn ping_session_of(temp: &rig::TempDir, declared: bool, arm_order: Option<Json>) -> Result<(ezsdr_kernel::coordinator::RunHandle, Vec<u8>, Json), ezsdr_kernel::spec::SpecError> {
    let c = carrier(temp, &[10_000], 5_000_000);
    let mut profile = c.profile.clone();
    profile["bindings"]["rec"]["feed"] = experiments::rx_feed("a", 0);
    if let Some(arm_order) = arm_order {
        profile["environment"]["ezsdr.arm_order"] = arm_order;
    }
    let (ping_bytes, _) = experiments::waveform_of(&constant(1_000, (0.5, 0.0)));
    let mut session_spec = json!({ "version": 1, "graph": c.spec["graph"].clone() });
    if declared {
        session_spec["inputs"] = c.spec["inputs"].clone();
    }
    let pong_bytes = c.inputs.iter().find(|(_, bytes)| bytes.len() != ping_bytes.len()).map(|(hash, bytes)| (hash.clone(), bytes.clone())).unwrap();
    let assembly = rig::assemble(&profile, BTreeMap::from([pong_bytes]));
    let initial = support::rx0_tx0(&assembly);
    ezsdr_kernel::coordinator::connect_session_spec(&profile, &initial, Some(&session_spec), assembly).map(|run| (run, ping_bytes, profile))
}

/// Submits the PING at the Spec Run's instant: transmit sample 10 000 of `a`, `radio.send` with its bytes.
fn send_ping(run: &mut ezsdr_kernel::coordinator::RunHandle, ping: &[u8]) {
    let clock = root(run);
    let action = SessionAction::Vocabulary {
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("send").unwrap(),
        target: support::resource("a/tx/s0"),
        at: Some(TimePoint::new(clock, T0 + 10_000_000)),
        params: BTreeMap::new(),
    };
    let entry = run.submit(action, Some(ping)).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{entry:?}");
}

#[test]
fn rs_12_a_session_component_steps_and_answers() {
    // The Session's responder is the Spec Run's: the PING goes in as a `radio.send` at the same instant, and the 500-sample PONG is booked at the decision `v58_09_a_responder_answers_a_ping_with_a_timed_pong` pins
    // (receive sample 10 046 + the 5 ms turnaround). The responder's refusal row stays at 0, and the declared PONG is among the Run's inputs.
    let _one = refusing();
    let temp = rig::TempDir::new("rs-12-session-pong");
    let (mut run, ping) = ping_session(&temp, true).expect("the Session connects");
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    send_ping(&mut run, &ping);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 25_000_000)).unwrap();
    let manifest = support::finish_checked(run);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert_eq!(bursts(&manifest, "dev_b").iter().map(decision).collect::<Vec<_>>(), vec![(TX_AT_T0 + 15_046, 500)]);
    assert_eq!(refusals_of(&manifest, "responder").0.count, 0);
    assert!(manifest.inputs.iter().any(|input| input.id.as_str() == "pong"), "the PONG declared in `session_spec.inputs` is the Run's (SB-20a): {:?}", manifest.inputs);
}

#[test]
fn sb_20a_an_undeclared_input_is_refused_at_runtime_and_fails_prepare_when_read_early() {
    // (i) The responder reads its PONG in `prepare`. The Assembly holds the bytes but the `session_spec` declares no `inputs`, so KC-9 keeps none of them and the Run fails at `prepare`: dropping `inputs` in the
    // merge shows here and not as a silent refusal later.
    let temp = rig::TempDir::new("sb-20a-undeclared-prepare");
    let (run, _) = ping_session(&temp, false).expect("the session_spec parses; the refusal is the Run's");
    let manifest = support::finish_checked(run);
    let (stage, reason) = failure(&manifest);
    assert_eq!(stage, Stage::Prepare, "{reason}");
    assert!(reason.starts_with("KC-12: ") && reason.contains("responder") && reason.contains("is not an input of this Run"), "{reason}");

    // (ii) A component that reads nothing in `prepare` submits the PONG's reference anyway: the Run refuses it (`ezsdr.input`), counts it, reports it, books no burst and goes on.
    let _one = refusing();
    let temp = rig::TempDir::new("sb-20a-undeclared-runtime");
    let (pong_bytes, _) = experiments::waveform_of(&constant(500, (0.0, 0.5)));
    let mut run = refuser_session(&temp, &[("refuser", "pong")], None, None, &[&pong_bytes]);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 30_000_000)).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let manifest = support::finish_checked(run);
    let (row, bodies) = refusals_of(&manifest, "refuser");
    assert_eq!(row.count, 1, "{row:?}");
    assert_eq!(bodies, vec![(0, "ezsdr.input".to_owned())]);
    assert!(bursts(&manifest, "dev_b").is_empty(), "no burst was booked");
}

// ---- Phase 10 stage C′-3: the default child profile of a Session with components (EA-14, RS-25a) ----

/// A child Spec for the Session of `ping_session`: the ping-pong rig's two radios and the recorder fed from `a`, no graph, no inputs, no PING, ended by a scheduled `Stop`.
fn child_spec(temp: &rig::TempDir) -> Json {
    let mut spec = carrier(temp, &[10_000], 5_000_000).spec;
    spec["graph"] = json!({ "components": {}, "links": [] });
    spec["inputs"] = json!([]);
    spec["schedule"] = json!([]);
    schedule(&mut spec, "b", 40_000, stop(None));
    spec
}

/// The Session of A0 with `a -> island_0` and `a -> rec` ordered, and the child of it on `child_profile` (a closure of the Session's profile): its entry and Manifest.
/// The parent is checked afterwards: still `Running`, and its responder still answers a PING.
fn child_of_session(name: &str, child_profile: impl FnOnce(&Json) -> Json) -> (ezsdr_kernel::session::LogEntry, Option<Manifest>) {
    let _one = refusing();
    let temp = rig::TempDir::new(name);
    let arm_order = json!([{ "before": "a", "after": "island_0" }, { "before": "a", "after": "rec" }]);
    let (mut run, ping, profile) = ping_session_of(&temp, true, Some(arm_order)).expect("the Session connects");
    let child_profile = child_profile(&profile);
    let assembly = rig::assemble(&child_profile, BTreeMap::new());
    let before = run.now();
    let (entry, manifest) = run
        .run_child(&child_spec(&temp), &child_profile, assembly, &mut |child| {
            let clock = root(child);
            let _ = child.run_until_end(TimePoint::new(clock, END));
        })
        .expect("the Session is live");
    assert!(matches!(run.state(), RunState::Running {}), "a child, admitted or not, leaves its parent Running: {:?}", run.state());
    assert_eq!(run.now(), before, "a child, admitted or not, moves none of its parent's time");
    send_ping(&mut run, &ping);
    let clock = root(&run);
    run.advance_to(TimePoint::new(clock, T0 + 25_000_000)).unwrap();
    let parent = support::finish_checked(run);
    assert_eq!(bursts(&parent, "dev_b").iter().map(decision).collect::<Vec<_>>(), vec![(TX_AT_T0 + 15_046, 500)], "the parent's Island still steps after the child");
    (entry, manifest)
}

fn child_plan_refusal(entry_and_manifest: &(ezsdr_kernel::session::LogEntry, Option<Manifest>), expected: &str) {
    let (entry, manifest) = entry_and_manifest;
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{entry:?}");
    let manifest = manifest.as_ref().expect("an admitted child has a Manifest");
    let (stage, reason) = failure(manifest);
    assert_eq!(stage, Stage::Plan, "{reason}");
    assert!(reason.contains(expected), "expected `{expected}` in `{reason}`");
}

fn for_child_run(profile: &Json) -> Json {
    serde_json::to_value(ezsdr_kernel::binding::BindingProfile::from_json(profile).unwrap().for_child_run()).unwrap()
}

#[test]
fn ea_14_a_child_of_a_session_with_components_is_admitted() {
    // The Session's profile places the responder on `island_0`, links `b.rx0 -> responder.rx`, and orders `a -> island_0` and `a -> rec`. Its default child has none of the Island, the link or the first edge, and keeps `a -> rec`.
    let (entry, manifest) = child_of_session("ea-14-child", for_child_run);
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{entry:?}");
    let manifest = manifest.expect("an admitted child has a Manifest");
    assert_eq!(manifest.termination.reason, Termination::Completed {}, "the child ran to its scheduled Stop");
    assert!(!manifest.artifacts[&Ident::parse("rec").unwrap()].is_empty(), "the child recorded through the output its own Spec declares");
}

#[test]
fn ea_14_a_child_with_the_stale_link_placement_fails_at_sb_25() {
    // The control for the defect `for_child_run` mends: the parent's profile minus its feeds only, Island and links kept.
    child_plan_refusal(&child_of_session("ea-14-stale-link", ezsdr_server::without_feeds), "SB-25: link placement b.rx0 -> responder.rx names no graph link or output feed");
}

#[test]
fn ea_14_a_child_whose_island_places_a_component_the_spec_lacks_fails_at_ma_39() {
    // The control that isolates MA-39: the component link goes too (SB-25 is checked first), the Island stays.
    child_plan_refusal(
        &child_of_session("ea-14-island-without-component", |profile| {
            let mut profile = ezsdr_server::without_feeds(profile);
            profile["placements"]["links"].as_array_mut().unwrap().retain(|link| link["to"]["component"] != "responder");
            profile
        }),
        "MA-39: island local:island#0 places unknown component responder",
    );
    // The control for the order: `for_child_run`'s profile with the edge to the removed Island put back.
    child_plan_refusal(
        &child_of_session("ea-14-dangling-edge", |profile| {
            let mut child = for_child_run(profile);
            child["environment"]["ezsdr.arm_order"].as_array_mut().unwrap().push(json!({ "before": "a", "after": "island_0" }));
            child
        }),
        "SB-39: ordering edge a -> island_0 names an unknown fragment",
    );
}

#[test]
fn ea_14_the_two_default_profile_rules_agree_where_both_apply() {
    // The server's `run_child` applies `for_child_run` and its top-level `run` only drops the feeds (`without_feeds`, EA-14a): on a profile with no Island the two rules give the same child, which is the one place they must agree.
    let temp = rig::TempDir::new("ea-14-agree");
    let mut profile = carrier(&temp, &[10_000], 5_000_000).profile;
    profile["bindings"]["rec"]["feed"] = experiments::rx_feed("a", 0);
    profile["bindings"].as_object_mut().unwrap().remove("exec");
    profile["placements"]["islands"] = json!([]);
    profile["placements"]["links"].as_array_mut().unwrap().retain(|link| link["to"]["component"] != "responder");
    let parse = |doc: &Json| serde_json::to_value(ezsdr_kernel::binding::BindingProfile::from_json(doc).unwrap()).unwrap();
    assert_eq!(for_child_run(&profile), parse(&ezsdr_server::without_feeds(&profile)));
    assert!(for_child_run(&profile)["bindings"]["rec"].get("feed").is_none());
}

// ---------------------------------------------------------------- Phase 10 stage F2: the server's `connect` with a `session_spec` (EA-4, EA-10, EA-14, EA-14a)

use ezsdr_server::protocol::{ChannelRef, Reply, Request, ResourceInit, Response, StreamInit};
use ezsdr_server::{Config, Handled, Server};

mod f2 {
    use super::*;

    /// The ping-pong rig's Session as a client would send it: the profile with the recorder fed from `a`, the `session_spec` (the responder, its link, the declared PONG) and the PONG's bytes.
    pub struct Docs {
        pub profile: Json,
        pub session_spec: Json,
        pub sizes: Vec<u64>,
        pub body: Vec<u8>,
        pub initial: Option<BTreeMap<String, ResourceInit>>,
    }

    pub fn docs(temp: &rig::TempDir) -> Docs {
        let c = carrier(temp, &[10_000], 5_000_000);
        let mut profile = c.profile.clone();
        profile["bindings"]["rec"]["feed"] = experiments::rx_feed("a", 0);
        let session_spec = json!({ "version": 1, "graph": c.spec["graph"].clone(), "inputs": c.spec["inputs"].clone() });
        let (ping_bytes, _) = experiments::waveform_of(&constant(1_000, (0.5, 0.0)));
        let pong = c.inputs.values().find(|bytes| bytes.len() != ping_bytes.len()).unwrap().clone();
        let stream = |_: ()| ResourceInit {
            rx: vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0)], ..StreamInit::default() }],
            tx: vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0)], ..StreamInit::default() }],
        };
        let initial = Some(BTreeMap::from([("a".to_owned(), stream(())), ("b".to_owned(), stream(()))]));
        Docs { profile, session_spec, sizes: vec![pong.len() as u64], body: pong, initial }
    }

    pub fn greeted(config: Config) -> Server {
        let mut server = Server::new(config);
        let Reply::Result(_) = server.handle(Request::Hello { protocol: 2 }, Vec::new()).reply else { panic!("hello") };
        server
    }

    /// The example server of `reactive.rs`: the responder is compiled in.
    pub fn example(temp: &rig::TempDir) -> Server {
        greeted(ezsdr_acceptance::example_server::config(temp.0.join("runs")))
    }

    pub fn connect(server: &mut Server, docs: &Docs, session_spec: Option<Json>) -> Handled {
        connect_on(server, docs, docs.profile.clone(), session_spec, docs.sizes.clone(), docs.body.clone())
    }

    pub fn connect_on(server: &mut Server, docs: &Docs, profile: Json, session_spec: Option<Json>, inputs: Vec<u64>, body: Vec<u8>) -> Handled {
        server.handle(Request::Connect { profile: Some(profile), initial: docs.initial.clone(), session_spec, inputs, capture_memory_bytes: None }, body)
    }

    pub fn connected(handled: Handled) -> Response {
        match handled.reply {
            Reply::Result(response @ Response::Connected { .. }) => response,
            other => panic!("expected connected, got {other:?}"),
        }
    }

    /// An `ended` reply from a server that wrote its Manifest: the Termination the reply names, and the written Manifest, whose reason is the same.
    pub fn ended(server: &Server, handled: Handled) -> (ezsdr_kernel::run::Termination, Manifest) {
        assert!(handled.exit, "a connect that ended ends the server");
        let Reply::Error(error) = handled.reply else { panic!("expected ended") };
        assert_eq!(error.kind, ezsdr_server::protocol::ErrorKind::Ended, "{}", error.message);
        let termination = error.termination.expect("ended names its reason");
        let manifest: Manifest = serde_json::from_slice(&std::fs::read(server.dir().expect("a Session directory").join("manifest.json")).expect("the Manifest was written")).unwrap();
        assert_eq!(manifest.termination.reason, termination);
        (termination, manifest)
    }

    pub fn failure_reason(termination: &ezsdr_kernel::run::Termination) -> (Stage, String) {
        match termination {
            Termination::Failed { stage, reason, .. } => (*stage, reason.clone()),
            other => panic!("expected a failed Run, got {other:?}"),
        }
    }
}

#[test]
fn a_component_with_the_shipped_server_ends_as_nx3_and_with_the_example_server_connects() {
    // NX-3: the shipped server compiles in no implementation, so a `session_spec` naming a component ends the Run at prepare, with a Manifest; the server that compiles the responder in connects.
    // The refusal is the Kernel's and the Executor's, after the device is opened (the Mock opens none): the server adds no rule of its own about components.
    let _one = refusing();
    let temp = rig::TempDir::new("f2-shipped");
    let docs = f2::docs(&temp);
    let mut shipped = f2::greeted(Config::new(temp.0.join("runs")));
    let handled = f2::connect(&mut shipped, &docs, Some(docs.session_spec.clone()));
    let (termination, _) = f2::ended(&shipped, handled);
    let (stage, reason) = f2::failure_reason(&termination);
    assert_eq!(stage, Stage::Prepare, "{reason}");
    assert!(reason.contains("responder") && reason.contains("NX-3"), "{reason}");

    let temp = rig::TempDir::new("f2-example");
    let docs = f2::docs(&temp);
    let mut example = f2::example(&temp);
    f2::connected(f2::connect(&mut example, &docs, Some(docs.session_spec.clone())));
    let Reply::Result(Response::Finished { manifest, .. }) = example.handle(Request::Finish {}, Vec::new()).reply else { panic!("finish") };
    assert!(manifest.components.contains_key(&Ident::parse("responder").unwrap()), "the component is in the Run: {:?}", manifest.components);
}

#[test]
fn connect_session_spec_refusals_the_validator_makes_end_with_a_manifest() {
    // SB-22a, MA-39, KC-9, SB-25: each is a Run that started and failed, so the reply is `ended` and `manifest.json` exists; none is a `refused`.
    let _one = refusing();
    type Edit = Box<dyn Fn(&mut f2::Docs)>;
    let cases: Vec<(&str, Edit, &str)> = vec![
        (
            "a name collision",
            Box::new(|d| {
                let c = d.session_spec["graph"]["components"]["responder"].clone();
                d.session_spec["graph"]["components"] = json!({ "a": c });
            }),
            "SB-22a",
        ),
        (
            "an input without bytes",
            Box::new(|d| {
                d.sizes = Vec::new();
                d.body = Vec::new();
            }),
            "KC-9",
        ),
        (
            "an Island placing a component the graph lacks",
            Box::new(|d| {
                d.session_spec["graph"] = json!({ "components": {}, "links": [] });
                d.profile["placements"]["links"].as_array_mut().unwrap().retain(|link| link["to"]["component"] != "responder");
            }),
            "MA-39",
        ),
        ("a stale link placement", Box::new(|d| d.session_spec["graph"] = json!({ "components": {}, "links": [] })), "SB-25"),
    ];
    for (what, edit, rule) in cases {
        let temp = rig::TempDir::new("f2-validator");
        let mut docs = f2::docs(&temp);
        edit(&mut docs);
        let mut server = f2::example(&temp);
        let handled = f2::connect(&mut server, &docs, Some(docs.session_spec.clone()));
        let (termination, _) = f2::ended(&server, handled);
        let (_, reason) = f2::failure_reason(&termination);
        assert!(reason.contains(rule), "{what}: {reason}");
    }
}

#[test]
fn connect_feed_from_a_component_port_in_a_profile_that_misnames_the_component_ends() {
    // The profile's Island and link placement name `responder`; the `session_spec` calls the component `echo`: the Run ends rather than running with names that do not match (MA-39, SB-25).
    let _one = refusing();
    let temp = rig::TempDir::new("f2-misnamed");
    let mut docs = f2::docs(&temp);
    let component = docs.session_spec["graph"]["components"]["responder"].clone();
    docs.session_spec["graph"]["components"] = json!({ "echo": component });
    for link in docs.session_spec["graph"]["links"].as_array_mut().unwrap() {
        let text = link.to_string().replace("responder", "echo");
        *link = serde_json::from_str(&text).unwrap();
    }
    let mut server = f2::example(&temp);
    let handled = f2::connect(&mut server, &docs, Some(docs.session_spec.clone()));
    let (termination, _) = f2::ended(&server, handled);
    let (stage, reason) = f2::failure_reason(&termination);
    assert_eq!(stage, Stage::Plan, "{reason}");

    // A `feed` that names a component the `session_spec` lacks ends at validate (SB-17).
    let temp = rig::TempDir::new("f2-feed-ghost");
    let mut docs = f2::docs(&temp);
    docs.profile["bindings"]["rec"]["feed"]["port"] = json!({ "component": "ghost", "port": "out" });
    let mut server = f2::example(&temp);
    let handled = f2::connect(&mut server, &docs, Some(docs.session_spec.clone()));
    let (termination, _) = f2::ended(&server, handled);
    let (stage, reason) = f2::failure_reason(&termination);
    assert_eq!((stage, reason.contains("ghost")), (Stage::Validate, true), "{reason}");
}

#[test]
fn connect_with_a_session_spec_records_graph_policies_and_extensions_in_manifest_and_hash() {
    let _one = refusing();
    let manifest_of = |edit: &dyn Fn(&mut Json)| {
        let temp = rig::TempDir::new("f2-hash");
        let docs = f2::docs(&temp);
        let mut session_spec = docs.session_spec.clone();
        edit(&mut session_spec);
        let mut server = f2::example(&temp);
        f2::connected(f2::connect(&mut server, &docs, Some(session_spec)));
        let Reply::Result(Response::Finished { manifest, .. }) = server.handle(Request::Finish {}, Vec::new()).reply else { panic!("finish") };
        manifest
    };
    let base = manifest_of(&|_| {});
    assert!(base.spec.body["graph"]["components"].get("responder").is_some(), "a non-empty graph is in the Manifest's Spec: {}", base.spec.body["graph"]);
    assert_eq!(manifest_of(&|_| {}).spec.hash, base.spec.hash, "the same documents, the same hash");
    let extended = manifest_of(&|spec| spec["extensions"] = json!({ "ext.f2": { "note": 1 } }));
    assert_eq!(extended.spec.body["extensions"]["ext.f2"]["note"], json!(1));
    assert_ne!(extended.spec.hash, base.spec.hash, "an extension is part of the hash");
    let coerced = manifest_of(&|spec| spec["policies"] = json!({ "generated_waveforms": "hash" }));
    assert_ne!(coerced.spec.hash, base.spec.hash, "a policy is part of the hash");
}

#[test]
fn a_child_run_uses_for_child_run_and_a_top_level_run_keeps_the_graph_placements() {
    let _one = refusing();
    // (1) A child of a Session with a component, on no profile of its own, is admitted: the default is `for_child_run`'s, which drops the Island, its executor binding and the component link placement.
    let temp = rig::TempDir::new("f2-child");
    let docs = f2::docs(&temp);
    let mut server = f2::example(&temp);
    f2::connected(f2::connect(&mut server, &docs, Some(docs.session_spec.clone())));
    let request = Request::RunChild { spec: child_spec(&temp), profile: None, inputs: Vec::new(), duration_ns: None };
    let Reply::Result(Response::Ran { entry, manifest: Some(child), .. }) = server.handle(request, Vec::new()).reply else { panic!("the child was refused") };
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{entry:?}");
    assert_eq!(child.termination.reason, Termination::Completed {}, "the child ran to its Stop");

    // (2) A top-level `run` on a configured default profile that has an Island, its executor and a component link placement keeps them (EA-14a): only the feed is dropped.
    let temp = rig::TempDir::new("f2-top-level");
    let c = carrier(&temp, &[10_000], 5_000_000);
    let default_path = temp.0.join("default-profile.json");
    let mut with_feed = c.profile.clone();
    with_feed["bindings"]["rec"]["feed"] = experiments::rx_feed("a", 0);
    std::fs::write(&default_path, serde_json::to_vec(&with_feed).unwrap()).unwrap();
    let mut server = f2::greeted(Config { default_profile: Some(default_path), ..ezsdr_acceptance::example_server::config(temp.0.join("runs")) });
    let (sizes, body): (Vec<u64>, Vec<u8>) = c.inputs.values().fold((Vec::new(), Vec::new()), |(mut sizes, mut body), bytes| {
        sizes.push(bytes.len() as u64);
        body.extend_from_slice(bytes);
        (sizes, body)
    });
    let handled = server.handle(Request::Run { spec: c.spec.clone(), profile: None, inputs: sizes, duration_ns: Some(25_000_000) }, body);
    let Reply::Result(Response::SpecRan { manifest, .. }) = handled.reply else { panic!("the top-level run was refused: {:?}", handled.reply) };
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }, "the Run ran to its duration");
    assert!(manifest.components.contains_key(&Ident::parse("responder").unwrap()), "the component ran on the kept Island");
    assert!(manifest.binding.body["bindings"]["rec"].get("feed").is_none(), "and the default profile's feed was dropped");
}
