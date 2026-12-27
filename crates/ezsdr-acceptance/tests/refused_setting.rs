//! A setting the radio refuses at receipt leaves the Run's configuration (KC-27), on the Mock in the Simulation class. The same table on UHD with the FakeDevice is in `uhd.rs`.

mod support;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use ezsdr_acceptance::{experiments, rig};
use ezsdr_exec_native::{Component, ComponentContext, Implementation, NativeExecutor, Out, Params};
use ezsdr_kernel::coordinator::RunHandle;
use ezsdr_kernel::event::{Action, EventKind, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::module_api::{ModuleError, StepOutcome, UpdateClass};
use ezsdr_kernel::run::{CleanupMode, RunState, StopCause, Termination};
use ezsdr_kernel::session::{Outcome, SessionAction};
use ezsdr_kernel::spec::{Ident, Key, Namespace, Scalar, Value};
use ezsdr_kernel::time::TimePoint;
use serde_json::{Value as Json, json};
use support::{T0, asking, resource, root, spec_run};

const MS: i64 = 1_000_000;

// ---- components ----

thread_local! {
    /// What the `poker` sends to the radio at its next step (the Simulation class steps on the test's own thread).
    static POKES: RefCell<Vec<(&'static str, f64)>> = const { RefCell::new(Vec::new()) };
    /// The node the `poker` sends to.
    static POKE_AT: Cell<&'static str> = const { Cell::new("radio") };
    /// What each `reader` last read of its `k`.
    static READ: RefCell<BTreeMap<String, i64>> = const { RefCell::new(BTreeMap::new()) };
}

struct Poker;

impl Component for Poker {
    fn prepare(&mut self, _ctx: ComponentContext) -> Result<(), ModuleError> {
        Ok(())
    }
    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let pokes = POKES.take();
        // Progress when something was sent, so that the radio takes it in this round.
        let progressed = !pokes.is_empty();
        for (key, value) in pokes {
            out.push(Action::UpdateParameter { target: resource(POKE_AT.get()), key: Key::parse(key).unwrap(), value: Value::num(value).unwrap(), class: UpdateClass::Cold, at: None });
        }
        Ok(StepOutcome { progressed })
    }
}

const K: &str = "ext.ezsdr.exec.native.reader.k";

struct Reader(String);

impl Component for Reader {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.0 = ctx.descriptor.id.to_string();
        Ok(())
    }
    fn step(&mut self, until: TimePoint, params: &Params<'_>, _out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let Value::Scalar(Scalar::Int(k)) = params.value(K, until)? else { return Err(ModuleError::rejected("reader: k is not an int")) };
        READ.with_borrow_mut(|read| read.insert(self.0.clone(), *k));
        Ok(StepOutcome { progressed: false })
    }
}

fn implementation(id: &'static str, make: fn() -> Box<dyn Component>) -> Implementation {
    Implementation { id: id.to_owned(), hash: ContentHash::of_bytes(id.as_bytes()), make }
}

fn poker() -> Implementation {
    implementation("ezsdr.acceptance.test_poker", || Box::new(Poker))
}

fn reader() -> Implementation {
    implementation("ezsdr.acceptance.test_reader", || Box::new(Reader(String::new())))
}

/// An `x3xx` Session that receives and transmits on c0 at 1 MS/s, with `components` on one Island.
fn session(temp: &rig::TempDir, components: &[(&str, Implementation)]) -> RunHandle {
    let mut profile = rig::session_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    profile["bindings"]["exec"] = json!({ "module": { "id": "ezsdr.exec.native", "version": { "major": 1, "minor": 0, "patch": 0 } }, "selector": {} });
    let placed: Vec<Json> = components.iter().map(|(name, _)| json!({ "component": name, "memory_domain": { "node": 0, "local": 0 } })).collect();
    profile["placements"]["islands"] = json!([{ "id": { "node": 0, "local": 0 }, "executor": "exec", "components": placed }]);
    let graph: serde_json::Map<String, Json> = components
        .iter()
        .map(|(name, implementation)| {
            let params = json!([{ "key": K, "schema": {}, "default": 0, "update_class": "atomic_realtime" }]);
            let component = json!({ "id": name, "kind": "reactor", "ports": [], "params": params, "timing": {}, "requires": { "executor_kind": "ezsdr.exec.native" },
                "impl": { "kind": "ezsdr.impl.native", "id": implementation.id, "hash": implementation.hash } });
            ((*name).to_owned(), component)
        })
        .collect();
    let mut assembly = rig::assemble(&profile, BTreeMap::new());
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(NativeExecutor::new(vec![poker(), reader()]).unwrap()));
    let initial =
        asking("radio", &[("radio.rx.c0.stream", Scalar::Int(0)), ("radio.tx.c0.stream", Scalar::Int(0)), ("radio.rx.s0.sample_rate_hz", num(1.0e6)), ("radio.tx.s0.sample_rate_hz", num(1.0e6))]);
    let session_spec = json!({ "version": 1, "graph": { "components": graph, "links": [] } });
    ezsdr_kernel::coordinator::connect_session_spec(&profile, &initial, Some(&session_spec), assembly).expect("the Session connects")
}

fn num(x: f64) -> Scalar {
    match Value::num(x).unwrap() {
        Value::Scalar(scalar) => scalar,
        other => panic!("{other:?}"),
    }
}

/// A Session's clock and the tick it stands at.
struct Clock(ClockDomainId, i64);

impl Clock {
    fn of(run: &RunHandle) -> Clock {
        Clock(root(run), T0)
    }
    fn pass(&mut self, run: &mut RunHandle, ticks: i64) {
        self.1 += ticks;
        run.advance_to(TimePoint::new(self.0, self.1)).expect("advances");
    }
}

fn eff(run: &RunHandle, key: &str) -> Value {
    run.effective()[&Ident::parse("radio").unwrap()][&Key::parse(key).unwrap()].clone()
}

fn submit(run: &mut RunHandle, action: SessionAction, waveform: Option<&[u8]>) {
    let entry = run.submit(action, waveform).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
}

fn set(run: &mut RunHandle, key: &str, value: f64) {
    submit(run, SessionAction::SetParameter { target: resource("radio"), key: Key::parse(key).unwrap(), value: Value::num(value).unwrap(), at: None }, None);
}

fn verb(run: &mut RunHandle, verb: &str, path: &str, waveform: Option<&[u8]>) {
    submit(run, SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse(verb).unwrap(), target: resource(path), at: None, params: BTreeMap::new() }, waveform);
}

fn stop_rx(run: &mut RunHandle) {
    submit(run, SessionAction::Stop { target: Some(resource("radio/rx/s0")) }, None);
}

/// Has the `poker` send `key = value` to the radio. The set on the poker itself is what gets it stepped when no stream runs.
fn poke(run: &mut RunHandle, key: &'static str, value: f64) {
    POKES.with_borrow_mut(|pokes| pokes.push((key, value)));
    set_component(run, "poker", 1);
}

// ---- X2 ----

/// A burst of 1 s at 1 MS/s, far longer than the operations between two waits.
const BURST_SAMPLES: usize = 1_000_000;

#[test]
fn kc_27_random_settings_follow_the_radio_model() {
    // Only gains and frequencies on the grid and in range, no instants, no finite segments; a transmit value is set well inside a burst or well after it.
    const KEYS: [&str; 4] = ["radio.rx.c0.gain_db", "radio.rx.c0.frequency_hz", "radio.tx.c0.gain_db", "radio.tx.c0.frequency_hz"];
    let burst = vec![0u8; BURST_SAMPLES * 8];
    let splitmix = |state: &mut u64| {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    // Taken and refused, by the Session and by a component.
    let mut counts = [[0u32; 2]; 2];
    for seed in 0..4u64 {
        let mut state = seed;
        let mut rnd = |n: u64| splitmix(&mut state) % n;
        let temp = rig::TempDir::new("kc-27-random");
        let mut run = session(&temp, &[("poker", poker())]);
        let mut clock = Clock::of(&run);
        clock.pass(&mut run, 5 * MS);
        let mut model: Vec<Value> = KEYS.iter().map(|key| eff(&run, key)).collect();
        let (mut receiving, mut bursting) = (true, false);
        let mut ops = Vec::new();
        for _ in 0..60 {
            match rnd(8) {
                choice @ 0..=4 => {
                    let k = rnd(4) as usize;
                    let value = if k % 2 == 0 { rnd(31) as f64 } else { 9.0e8 + rnd(100) as f64 * 1.0e6 };
                    let by_component = choice > 2;
                    let taken = if k < 2 { !receiving } else { !bursting };
                    ops.push(format!("{} {} = {value}", if by_component { "component" } else { "session" }, KEYS[k]));
                    if by_component {
                        poke(&mut run, KEYS[k], value);
                    } else {
                        set(&mut run, KEYS[k], value);
                    }
                    counts[usize::from(by_component)][usize::from(taken)] += 1;
                    if taken {
                        model[k] = Value::num(value).unwrap();
                    }
                }
                5 => {
                    ops.push("stop".to_owned());
                    stop_rx(&mut run);
                    receiving = false;
                }
                6 if !receiving => {
                    ops.push("start".to_owned());
                    verb(&mut run, "start_rx", "radio/rx/s0", None);
                    receiving = true;
                }
                _ if !bursting => {
                    ops.push("burst".to_owned());
                    verb(&mut run, "send", "radio/tx/s0", Some(&burst));
                    bursting = true;
                }
                _ => {
                    ops.push("wait".to_owned());
                    clock.pass(&mut run, 1_500 * MS);
                    bursting = false;
                }
            }
            // Past the start lead, so a `start` or a `stop` is in force and a component's update is handled.
            clock.pass(&mut run, 5 * MS);
            let shown: Vec<Value> = KEYS.iter().map(|key| eff(&run, key)).collect();
            assert_eq!(shown, model, "seed {seed}: {ops:#?}");
        }
        let _ = support::finish_checked(run);
    }
    assert!(counts.iter().flatten().all(|n| *n > 0), "a source never had a value taken or refused: {counts:?}");
}

// ---- X3, X4 ----

#[test]
fn kc_27_a_components_refused_gain_does_not_block_a_frequency() {
    let temp = rig::TempDir::new("kc-27-x3");
    let mut run = session(&temp, &[("poker", poker())]);
    let mut clock = Clock::of(&run);
    stop_rx(&mut run);
    clock.pass(&mut run, 5 * MS);
    let gain = eff(&run, "radio.rx.c0.gain_db");
    poke(&mut run, "radio.rx.c0.gain_db", 999.0);
    clock.pass(&mut run, 5 * MS);
    set(&mut run, "radio.rx.c0.frequency_hz", 9.5e8);
    assert_eq!((eff(&run, "radio.rx.c0.gain_db"), eff(&run, "radio.rx.c0.frequency_hz")), (gain, Value::num(9.5e8).unwrap()));
    let manifest = support::finish_checked(run);
    assert_eq!(support::delivered_of(&manifest, ezsdr_radio::kinds::COMMAND_REJECTED).len(), 1, "premise: the radio refused the gain");
}

fn set_component(run: &mut RunHandle, component: &str, value: i64) {
    let target = Target::Component { component: Ident::parse(component).unwrap() };
    submit(run, SessionAction::SetParameter { target, key: Key::parse(K).unwrap(), value: Value::from(value), at: None }, None);
}

#[test]
fn kc_27_an_islands_shared_key_shows_the_last_value_dispatched() {
    // KC-27's Ceiling: one value a key per Island, so A's value stands over B's. A stopped A's update is refused (NX-8) and B's value stands again.
    for stop_a in [true, false] {
        READ.take();
        let temp = rig::TempDir::new("kc-27-x4");
        let mut run = session(&temp, &[("a", reader()), ("b", reader())]);
        let mut clock = Clock::of(&run);
        set_component(&mut run, "b", 5);
        clock.pass(&mut run, 5 * MS);
        if stop_a {
            submit(&mut run, SessionAction::Stop { target: Some(Target::Component { component: Ident::parse("a").unwrap() }) }, None);
        }
        set_component(&mut run, "a", 7);
        clock.pass(&mut run, 5 * MS);
        assert_eq!(READ.with_borrow(|read| read["b"]), 5, "stop_a {stop_a}: B works with its own value");
        let shown = run.effective().values().find_map(|values| values.get(&Key::parse(K).unwrap()).cloned());
        assert_eq!(shown, Some(Value::from(if stop_a { 5 } else { 7 })), "stop_a {stop_a}");
        let _ = support::finish_checked(run);
    }
}

// ---- P1, P2 ----

/// A receive Run under `ideal` (T0 is 0) whose device is lost at T0, in the step that takes a scheduled gain.
fn lost_at_the_start(policies: Json) -> (RunHandle, Value) {
    let temp = rig::TempDir::new("mr-20-refusal-before-loss");
    let mut spec = experiments::receive(1, 1.0e6, 1.0e9, Some(1_000));
    spec["policies"] = policies;
    spec["schedule"] = json!([{ "at": { "clock": "radio", "offset_ticks": 0 },
        "action": { "kind": "update_parameter", "target": { "kind": "resource", "resource": "radio", "path": "" }, "key": "radio.rx.c0.gain_db", "value": 3 } }]);
    let faults = json!({ "sim.faults": [{ "at_ns": 0, "fault": "device_lost", "target": "radio" }], "ezsdr.time": { "class": "simulation", "start_lead_ns": 0 } });
    let profile = rig::spec_profile("ideal", json!({ "id": "mock" }), &temp.0, faults);
    let mut run = spec_run(&temp, &spec, &profile, BTreeMap::new());
    let clock = root(&run);
    let _ = run.advance_to(TimePoint::new(clock, 10 * MS));
    let gain = eff(&run, "radio.rx.c0.gain_db");
    (run, gain)
}

fn delivered_order(manifest: &ezsdr_kernel::manifest::Manifest) -> Vec<&str> {
    manifest.events.delivered.iter().map(|event| event.kind.as_str()).filter(|kind| [ezsdr_radio::kinds::COMMAND_REJECTED, EventKind::DEVICE_LOST].contains(kind)).collect()
}

fn check_loss(manifest: &ezsdr_kernel::manifest::Manifest, gain: Value) {
    assert_eq!(gain, manifest.prepare.reports[&Ident::parse("radio").unwrap()].effective[&Key::parse("radio.rx.c0.gain_db").unwrap()], "the refused value left");
    assert!(manifest.run.transitions.iter().any(|t| t.state == RunState::Stopping { mode: CleanupMode::Abort }));
    assert_eq!(delivered_order(manifest), [ezsdr_radio::kinds::COMMAND_REJECTED, EventKind::DEVICE_LOST]);
    let rejected = support::section(manifest, "mock", "ezsdr.radio.mock.rejected").as_array().unwrap();
    assert_eq!(rejected.iter().filter(|row| row["kind"] == "update_parameter").map(|row| row["reason"].clone()).collect::<Vec<_>>(), [json!("MR-20: device lost")], "{rejected:?}");
}

#[test]
fn mr_20_a_refusal_before_the_loss_leaves_the_loss_as_the_end() {
    let (run, gain) = lost_at_the_start(json!({}));
    let manifest = support::finish_checked(run);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: EventKind::parse(EventKind::DEVICE_LOST).unwrap() } });
    check_loss(&manifest, gain);
}

#[test]
fn mr_20_a_policy_on_refusals_is_the_first_cause_before_the_loss() {
    let (run, gain) = lost_at_the_start(json!({ "failure": { "radio.COMMAND_REJECTED": "stop" } }));
    let manifest = support::finish_checked(run);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: EventKind::parse(ezsdr_radio::kinds::COMMAND_REJECTED).unwrap() } });
    assert!(manifest.termination.also.iter().any(|also| format!("{also:?}").contains(EventKind::DEVICE_LOST)), "the loss is named: {:?}", manifest.termination.also);
    check_loss(&manifest, gain);
}

#[test]
fn kc_27_a_setting_addressed_to_a_stream_is_refused_from_a_session_and_a_component() {
    // RM-21: the Run keeps its value, and the reason names the address that takes one.
    let temp = rig::TempDir::new("kc-27-stream-target");
    let mut run = session(&temp, &[("poker", poker())]);
    let mut clock = Clock::of(&run);
    clock.pass(&mut run, 5 * MS);
    stop_rx(&mut run);
    clock.pass(&mut run, 5 * MS);
    let before = eff(&run, "radio.rx.c0.gain_db");
    for path in ["radio/rx/s0", "radio/tx/s0"] {
        submit(&mut run, SessionAction::SetParameter { target: resource(path), key: Key::parse("radio.rx.c0.gain_db").unwrap(), value: Value::num(3.0).unwrap(), at: None }, None);
        clock.pass(&mut run, MS);
    }
    POKE_AT.set("radio/rx/s0");
    poke(&mut run, "radio.rx.c0.gain_db", 4.0);
    clock.pass(&mut run, MS);
    POKE_AT.set("radio");
    assert_eq!(eff(&run, "radio.rx.c0.gain_db"), before);
    let manifest = support::end_session(run, clock.0, clock.1 + MS);
    let reasons: Vec<_> = support::delivered_of(&manifest, ezsdr_radio::kinds::COMMAND_REJECTED).iter().map(|event| event.payload["reason"].as_str().unwrap().to_owned()).collect();
    let why = "MR-18: RM-21: a channel's setting is addressed to the radio, not to a stream: address it to resource `radio` with no stream path";
    assert_eq!(reasons, [why, why, why]);
}

#[test]
fn rm_09_a_spec_that_requires_a_repeatable_phase_fails_validate() {
    let temp = rig::TempDir::new("rm-09-phase");
    let mut spec = experiments::receive(1, 1.0e6, 1.0e9, Some(1_000));
    spec["resources"]["radio"]["requires"]["radio.rx.c0.phase_behavior_on_retune"] = json!({ "kind": "eq", "value": "random_unless_timed_tune" });
    let profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let run = ezsdr_kernel::coordinator::start_spec_run(&spec, &profile, rig::assemble(&profile, BTreeMap::new())).expect("a Spec starts");
    let RunState::CleanedUp { termination: Termination::Failed { reason, .. }, .. } = run.state() else { panic!("{:?}", run.state()) };
    assert_eq!(
        reason,
        "KC-7: not admitted: radio radio.rx.c0.phase_behavior_on_retune (\"random_unless_timed_tune\"): SB-7: the declared capability {\"kind\":\"one\",\"value\":\"random\"} does not satisfy it and the key is not coercible"
    );
}
