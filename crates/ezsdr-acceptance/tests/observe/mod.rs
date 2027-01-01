//! What the Phase 10 stage C end-to-end tests (`component_actions.rs`, `uhd_component_actions.rs`) share: the Spec JSON of a scheduled Action, a component added to a carrier, the Beacon's setup, a
//! wrapper that traces a component's calls (`Traced`) and an Executor that records the Actions it receives and its components submit (`Recording`).
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use ezsdr_acceptance::{beacon, experiments, generator, responder, rig};
use ezsdr_exec_native::{Component, ComponentContext, Implementation, NativeExecutor, Out, Params};
use ezsdr_kernel::event::{Action, EventSource, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::module_api::{ActionReceiver, ActionSubmitter, Dispatched, Executor, ExecutorDescriptor, IslandDecl, ModuleError, PrepareContext, StepOutcome, StopMode};
use ezsdr_kernel::plan::PrepareReport;
use ezsdr_kernel::spec::{Ident, Scalar, Value};
use ezsdr_kernel::time::TimePoint;
use serde_json::{Value as Json, json};

pub fn ticks(t: TimePoint) -> i64 {
    t.ticks_in(t.domain()).unwrap()
}

pub fn constant(len: usize, value: (f32, f32)) -> Vec<(f32, f32)> {
    vec![value; len]
}

pub fn declare_class(spec: &mut Json, component: &str, key: &str, class: &str) {
    let params = spec["graph"]["components"][component]["params"].as_array_mut().unwrap();
    params.iter_mut().find(|param| param["key"] == key).unwrap_or_else(|| panic!("no parameter {key}"))["update_class"] = json!(class);
}

/// The graph entry of the component `id` of `implementation`, with `params` as `(key, default, update class)`.
pub fn component_json(id: &str, implementation: &Implementation, params: &[(&str, Json, Option<&str>)]) -> Json {
    let params: Vec<Json> = params
        .iter()
        .map(|(key, default, class)| {
            let mut decl = json!({ "key": key, "schema": {}, "default": default });
            if let Some(class) = class {
                decl["update_class"] = json!(class);
            }
            decl
        })
        .collect();
    json!({
        "id": id, "ports": [], "params": params, "timing": {},
        "requires": { "executor_kind": "ezsdr.exec.native" },
        "impl": { "kind": "ezsdr.impl.native", "id": implementation.id, "hash": implementation.hash }
    })
}

/// Adds the component `id` of `implementation` to the Spec and the Island, with `params` as `(key, default, update class)`.
pub fn add_component(spec: &mut Json, profile: &mut Json, id: &str, implementation: &Implementation, params: &[(&str, Json, Option<&str>)]) {
    spec["graph"]["components"][id] = component_json(id, implementation, params);
    profile["placements"]["islands"][0]["components"].as_array_mut().unwrap().push(json!({ "component": id, "memory_domain": { "node": 0, "local": 0 } }));
}

/// A Beacon `id` transmitting its 300-sample waveform on `radio`'s stream: `count` timers, `lead_us` from a timer to its burst, `period_us` between timers (`atomic_realtime`), and `stagger_us` more lead for each token
/// after the first (so two timers of one instant do not book overlapping bursts).
#[allow(clippy::too_many_arguments)]
pub fn add_beacon(spec: &mut Json, profile: &mut Json, inputs: &mut BTreeMap<ContentHash, Vec<u8>>, id: &str, radio: &str, count: i64, lead_us: i64, period_us: i64, stagger_us: i64) {
    let (bytes, mut reference) = experiments::waveform_of(&constant(300, (0.25, 0.0)));
    reference.id = Ident::parse("beacon_wave").unwrap();
    if !inputs.contains_key(&reference.hash) {
        spec["inputs"].as_array_mut().unwrap().push(serde_json::to_value(&reference).unwrap());
        inputs.insert(reference.hash.clone(), bytes);
    }
    let params = [
        (beacon::params::TARGET, json!(format!("{radio}/tx/s0")), None),
        (beacon::params::WAVEFORM, json!(reference.hash), None),
        (beacon::params::COUNT, json!(count), None),
        (beacon::params::LEAD_NS, json!(lead_us * 1_000), None),
        (beacon::params::STAGGER_NS, json!(stagger_us * 1_000), None),
        (beacon::params::PERIOD_NS, json!(period_us * 1_000), Some("atomic_realtime")),
    ];
    add_component(spec, profile, id, &beacon::implementation(), &params);
}

/// A Generator `id` transmitting on `radio`'s stream `s0`, `count` bursts from the `script` (`<name>:<len>,...`) in `mode` (`fresh`, `same` or `nan`) on `channels` channels, `lead_us` from a timer to its burst and
/// `period_us` between timers.
#[allow(clippy::too_many_arguments)]
pub fn add_generator(spec: &mut Json, profile: &mut Json, id: &str, radio: &str, script: &str, mode: &str, channels: i64, count: i64, lead_us: i64, period_us: i64) {
    let params = [
        (generator::params::TARGET, json!(format!("{radio}/tx/s0")), None),
        (generator::params::SCRIPT, json!(script), None),
        (generator::params::MODE, json!(mode), None),
        (generator::params::CHANNELS, json!(channels), None),
        (generator::params::COUNT, json!(count), None),
        (generator::params::LEAD_NS, json!(lead_us * 1_000), None),
        (generator::params::STAGGER_NS, json!(0), None),
        (generator::params::PERIOD_NS, json!(period_us * 1_000), None),
    ];
    add_component(spec, profile, id, &generator::implementation(), &params);
}

/// A schedule entry at `offset` samples after T0 on `clock`'s radio.
pub fn schedule(spec: &mut Json, clock: &str, offset: i64, action: Json) {
    spec["schedule"].as_array_mut().unwrap().push(json!({ "at": { "clock": clock, "offset_ticks": offset }, "action": action }));
}

pub fn component(name: &str) -> Json {
    json!({ "kind": "component", "component": name })
}

pub fn update(component_name: &str, key: &str, value: i64) -> Json {
    json!({ "kind": "update_parameter", "target": component(component_name), "key": key, "value": value })
}

pub fn set_timer(component_name: &str, token: u64) -> Json {
    json!({ "kind": "set_timer", "target": component(component_name), "token": token })
}

pub fn stop(component_name: Option<&str>) -> Json {
    match component_name {
        Some(name) => json!({ "kind": "stop", "target": component(name) }),
        None => json!({ "kind": "stop" }),
    }
}

// ---- the trace of a component ----

/// What a traced component saw: its name, the thread, the call, `until`, and for a timer its token and `at`.
#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    pub who: String,
    pub thread: String,
    pub kind: &'static str,
    pub until: Option<TimePoint>,
    pub timer: Option<(u64, TimePoint)>,
    /// For a receipt, the Action as `describe` writes it; empty otherwise.
    pub what: String,
}

/// Components built by `Traced::make` log here, because an Implementation's `make` captures nothing (a cleanup step runs on a thread of its own, RS-8a, so the log is not thread-local). Every test that runs a `Traced`
/// component, a `BlockLog` or a `recording()` Executor writes it, so every such test holds `trace_lock()` for its whole length, and two never mix their entries.
pub static TRACE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
pub static TRACE_LOCK: Mutex<()> = Mutex::new(());

pub fn trace_lock() -> MutexGuard<'static, ()> {
    let guard = TRACE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    TRACE.lock().unwrap().clear();
    guard
}

pub fn trace_of(who: &str) -> Vec<Entry> {
    TRACE.lock().unwrap().iter().filter(|entry| entry.who == who).cloned().collect()
}

pub struct Traced {
    pub inner: Box<dyn Component>,
    pub who: String,
}

impl Traced {
    fn log(&self, kind: &'static str, until: Option<TimePoint>, timer: Option<(u64, TimePoint)>) {
        let thread = std::thread::current().name().unwrap_or("").to_owned();
        TRACE.lock().unwrap().push(Entry { who: self.who.clone(), thread, kind, until, timer, what: String::new() });
    }
}

impl Component for Traced {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.who = ctx.descriptor.id.to_string();
        self.inner.prepare(ctx)
    }
    fn step(&mut self, until: TimePoint, params: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        self.log("step", Some(until), None);
        let before = out.len();
        let outcome = self.inner.step(until, params, out);
        // Each Action this step's turn pushed (a `push` entry follows its `step` entry, on the same thread, before the Executor submits it): the step in which a component decided something.
        for action in out.iter().skip(before) {
            let thread = std::thread::current().name().unwrap_or("").to_owned();
            TRACE.lock().unwrap().push(Entry { who: self.who.clone(), thread, kind: "push", until: Some(until), timer: None, what: describe(action) });
        }
        outcome
    }
    fn on_timer(&mut self, token: u64, at: TimePoint, until: TimePoint, params: &Params<'_>, out: &mut Out) -> Result<(), ModuleError> {
        self.log("on_timer", Some(until), Some((token, at)));
        self.inner.on_timer(token, at, until, params, out)
    }
    fn accepts(&self, key: &str, value: &ezsdr_kernel::spec::Value) -> bool {
        self.inner.accepts(key, value)
    }
    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        self.log("stop", None, None);
        self.inner.stop(mode)
    }
    fn cleanup(&mut self) {
        self.log("cleanup", None, None);
        self.inner.cleanup()
    }
}

pub fn traced_responder() -> Implementation {
    Implementation { id: responder::IMPL_ID.to_owned(), hash: responder::impl_hash(), make: || Box::new(Traced { inner: (responder::implementation().make)(), who: String::new() }) }
}

pub fn traced_beacon() -> Implementation {
    Implementation { id: beacon::IMPL_ID.to_owned(), hash: beacon::impl_hash(), make: || Box::new(Traced { inner: (beacon::implementation().make)(), who: String::new() }) }
}

// ---- the recording Executor ----

/// What the Executor received from the Kernel and what its components submitted, in the order they happened.
#[derive(Clone, PartialEq, Debug)]
pub enum Seen {
    Received(u64, String),
    Submitted(Option<u64>, String),
}

/// Each entry with the whole Action as `{:?}` prints it (its id, every field, the node it was resolved to): the short `Seen` is for reading the order, the full text for comparing two Runs.
pub type Log = Arc<Mutex<Vec<(Seen, String)>>>;

/// The Action as one short line: its kind, target, and the instant or token that tells it from its neighbours.
pub fn describe(action: &Action) -> String {
    let target = |t: &Target| match t {
        Target::Resource { resource, path } => format!("{resource}/{path}"),
        Target::Component { component } => component.to_string(),
        other => format!("{other:?}"),
    };
    match action {
        Action::TxBurst { target: t, at, waveform, .. } => format!("tx {} {}smp @{}", target(t), waveform.size_bytes() / 8, ticks(at.time_point)),
        Action::SetTimer { target: t, at, token } => format!("timer {} #{token} @{}", target(t), ticks(at.time_point)),
        Action::UpdateParameter { target: t, key, value, at, .. } => {
            let short = key.as_str().rsplit('.').next().unwrap();
            format!("update {} {short}={} @{:?}", target(t), value_text(value), at.map(|at| ticks(at.time_point)))
        }
        Action::Stop { target: t } => format!("stop {}", t.as_ref().map(target).unwrap_or_else(|| "run".to_owned())),
        other => format!("{other:?}"),
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::Scalar(Scalar::Int(v)) => v.to_string(),
        other => format!("{other:?}"),
    }
}

/// The texts of the Actions the components submitted and admission accepted (`Some` id), in order: the responder's answers. A refused submission (`None`) is not one; a test that needs those reads `Seen::Submitted(None, _)` itself.
pub fn submitted(log: &Log) -> Vec<String> {
    log.lock().unwrap().iter().filter_map(|(seen, _)| if let Seen::Submitted(Some(_), text) = seen { Some(text.clone()) } else { None }).collect()
}

struct Receiving(Arc<dyn ActionReceiver>, Log);

impl ActionReceiver for Receiving {
    fn recv(&self) -> Option<Dispatched> {
        let dispatched = self.0.recv()?;
        let full = format!("{dispatched:?}");
        // The receipt joins the components' trace, in the order it happened: a device-paced test reads "the first pass after the receipt" off one sequence.
        let timer = match &dispatched.action {
            Action::SetTimer { at, token, .. } => Some((*token, at.time_point)),
            _ => None,
        };
        let thread = std::thread::current().name().unwrap_or("").to_owned();
        TRACE.lock().unwrap().push(Entry { who: "executor".to_owned(), thread, kind: "recv", until: None, timer, what: describe(&dispatched.action) });
        self.1.lock().unwrap().push((Seen::Received(dispatched.id.0, describe(&dispatched.action)), full));
        Some(dispatched)
    }
}

struct Submitting(Arc<dyn ActionSubmitter>, Log);

impl Submitting {
    /// Forwards one submission and writes what happened to the trace and the log.
    fn observed(
        &self,
        action: Action,
        send: impl FnOnce(Action) -> Result<ezsdr_kernel::event::ActionId, Vec<ezsdr_kernel::binding::Violation>>,
    ) -> Result<ezsdr_kernel::event::ActionId, Vec<ezsdr_kernel::binding::Violation>> {
        let (text, full) = (describe(&action), format!("{action:?}"));
        let result = send(action);
        // The Kernel's admission acknowledgment (`submit` returned `Ok`: the Action was admitted and queued, not booked by a Provider), in the order it happened beside the components' own entries.
        if result.is_ok() {
            let thread = std::thread::current().name().unwrap_or("").to_owned();
            TRACE.lock().unwrap().push(Entry { who: "executor-out".to_owned(), thread, kind: "ack", until: None, timer: None, what: text.clone() });
        }
        self.1.lock().unwrap().push((Seen::Submitted(result.as_ref().ok().map(|id| id.0), text), format!("{full} -> {:?}", result.as_ref().map(|id| id.0))));
        result
    }
}

impl ActionSubmitter for Submitting {
    fn submit(&self, action: Action) -> Result<ezsdr_kernel::event::ActionId, Vec<ezsdr_kernel::binding::Violation>> {
        self.observed(action, |action| self.0.submit(action))
    }

    fn submit_generated(&self, action: Action, waveform: ezsdr_kernel::module_api::GeneratedWaveform) -> Result<ezsdr_kernel::event::ActionId, Vec<ezsdr_kernel::binding::Violation>> {
        self.observed(action, |action| self.0.submit_generated(action, waveform))
    }
}

/// The native Executor, with the Actions it receives and its components submit written to a log: the only place a Spec Run shows their ids (a Spec Run has no action log, and a burst record carries no id).
pub struct Recording(NativeExecutor, Log);

impl Executor for Recording {
    fn descriptor(&self) -> &ExecutorDescriptor {
        self.0.descriptor()
    }
    fn prepare(&mut self, island: &IslandDecl, mut ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        ctx.actions = Arc::new(Receiving(ctx.actions.clone(), self.1.clone()));
        ctx.actions_out = Arc::new(Submitting(ctx.actions_out.clone(), self.1.clone()));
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

pub fn recording(implementations: Vec<Implementation>) -> (Box<dyn Executor>, Log) {
    let log = Log::default();
    (Box::new(Recording(NativeExecutor::new(implementations).unwrap(), log.clone())), log)
}

// ---- the Refuser: a component whose Actions the Run refuses (NX-6) ----

pub const REFUSER_ID: &str = "ezsdr.acceptance.session_refuser";
pub const REFUSER_Y: &str = "ext.ezsdr.exec.native.refuser.y";
pub const REFUSER_SCRIPT: &str = "ext.ezsdr.exec.native.refuser.script";
pub const REFUSER_AFTER: &str = "ext.ezsdr.exec.native.refuser.after";

/// `(component, until, y)` at every step of every Refuser.
pub static REFUSER_LOG: Mutex<Vec<(String, i64, i64)>> = Mutex::new(Vec::new());
/// One Refuser test at a time: the log is process-wide because an `Implementation`'s `make` captures nothing.
pub static REFUSING: Mutex<()> = Mutex::new(());

/// The `(key, default, update class)` of a Refuser's parameters: `y`, the `script` and the tick it starts at.
pub fn refuser_params(script: &str, after: i64) -> Vec<(&'static str, Json, Option<&'static str>)> {
    vec![(REFUSER_Y, json!(0), Some("atomic_realtime")), (REFUSER_SCRIPT, json!(script), None), (REFUSER_AFTER, json!(after), None)]
}

pub fn refusing() -> std::sync::MutexGuard<'static, ()> {
    let guard = REFUSING.lock().unwrap_or_else(|e| e.into_inner());
    REFUSER_LOG.lock().unwrap().clear();
    guard
}

/// A port-less component that starts at the first step at or after the tick `after`, and whose `script` (a comma-separated list of `input`, `pong`, `target`, `class` and `boom`) it works through one entry per step, from its `after`: `input` pushes a `TxBurst` naming bytes the Run
/// does not hold (`ezsdr.input`), `pong` one naming the PONG, which the Run holds only if the Spec declared it, `target` a `TxBurst` aimed at an output (`ezsdr.target`), `class` an `UpdateParameter` of a key it does not declare (`ezsdr.update_class`), and `boom` fails the step. After each
/// refusable Action it pushes a valid `UpdateParameter` of its own `y`, to the number of entries done, which a later step observes in the log.
#[derive(Default)]
struct Refuser {
    me: Option<Ident>,
    script: Vec<String>,
    after: i64,
    done: usize,
}

impl Component for Refuser {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        let param = |key: &str| ctx.descriptor.params.iter().find(|p| p.key.as_str() == key).map(|p| p.default.clone());
        let (Some(Value::Scalar(Scalar::Str(script))), Some(Value::Scalar(Scalar::Int(after)))) = (param(REFUSER_SCRIPT), param(REFUSER_AFTER)) else {
            return Err(ModuleError::rejected("refuser: no script or no start"));
        };
        self.script = script.split(',').filter(|entry| !entry.is_empty()).map(str::to_owned).collect();
        self.after = after;
        self.me = Some(ctx.descriptor.id.clone());
        Ok(())
    }

    fn step(&mut self, until: TimePoint, params: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let Value::Scalar(Scalar::Int(y)) = params.value(REFUSER_Y, until)? else { return Err(ModuleError::rejected("refuser: y is not an int")) };
        let me = self.me.clone().expect("prepared");
        REFUSER_LOG.lock().unwrap().push((me.to_string(), ticks(until), *y));
        if ticks(until) < self.after || self.done >= self.script.len() {
            return Ok(StepOutcome { progressed: false });
        }
        let burst = |target: Target| {
            let ghost = ezsdr_kernel::manifest::ingest_input(Ident::parse("ghost").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), "mem:ghost", &[7; 16]);
            burst_of(target, ghost, until)
        };
        match self.script[self.done].as_str() {
            "input" => out.push(burst(crate::support::resource("b/tx/s0"))),
            "target" => out.push(burst(crate::support::output("rec"))),
            "class" => out.push(Action::UpdateParameter {
                target: Target::Component { component: me.clone() },
                key: ezsdr_kernel::spec::Key::parse("ext.ezsdr.exec.native.refuser.nothing").unwrap(),
                value: Value::from(1),
                class: ezsdr_kernel::module_api::UpdateClass::AtomicRealtime,
                at: None,
            }),
            // The PONG's reference (the bytes may be in the Assembly, but the Spec does not declare them): the Run holds no such input.
            "pong" => out.push(burst_of(crate::support::resource("b/tx/s0"), experiments::waveform_of(&constant(500, (0.0, 0.5))).1, until)),
            "boom" => return Err(ModuleError::rejected("boom")),
            other => return Err(ModuleError::rejected(format!("refuser: no such entry {other}"))),
        }
        self.done += 1;
        out.push(Action::UpdateParameter {
            target: Target::Component { component: me },
            key: ezsdr_kernel::spec::Key::parse(REFUSER_Y).unwrap(),
            value: Value::from(self.done as i64),
            class: ezsdr_kernel::module_api::UpdateClass::AtomicRealtime,
            at: None,
        });
        Ok(StepOutcome { progressed: false })
    }
}

/// A `TxBurst` of `waveform` at `target`, four ms after `until`.
fn burst_of(target: Target, waveform: ezsdr_kernel::manifest::InputRef, until: TimePoint) -> Action {
    Action::TxBurst {
        target,
        waveform: waveform.into(),
        repeat: false,
        at: ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(until.domain(), ticks(until) + 4_000_000)),
        requested_at: None,
        late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
        metadata: Default::default(),
    }
}

pub fn refuser() -> Implementation {
    Implementation { id: REFUSER_ID.to_owned(), hash: ContentHash::of_bytes(b"ezsdr.acceptance.session_refuser 1.0.0"), make: || Box::new(Refuser::default()) }
}

pub fn refused_kind() -> ezsdr_kernel::event::EventKind {
    ezsdr_kernel::event::EventKind::parse(ezsdr_kernel::event::EventKind::COMPONENT_ACTION_REFUSED).unwrap()
}

/// The counter row of `component`'s refusals, and the `(Action code, check)` of each delivered body on it, in order.
pub fn refusals_of(manifest: &Manifest, component: &str) -> (ezsdr_kernel::event::CounterRow, Vec<(u8, String)>) {
    let rows: Vec<_> =
        manifest.events.counters.iter().filter(|row| row.kind == refused_kind() && matches!(&row.source, EventSource::Component { component: c, .. } if c.as_str() == component)).collect();
    assert_eq!(rows.len(), 1, "one row for {component}: {:?}", manifest.events.counters);
    let bodies = manifest
        .events
        .delivered
        .iter()
        .filter(|event| event.kind == refused_kind() && event.source == rows[0].source)
        .map(|event| {
            assert_eq!(event.severity, ezsdr_kernel::event::Severity::Warning);
            let payload = ezsdr_kernel::event::ComponentActionRefusedPayload::from_payload(&event.payload).unwrap();
            assert_eq!(payload.violations, 1, "{payload:?}");
            (payload.action, payload.check)
        })
        .collect();
    (rows[0].clone(), bodies)
}

/// The `y` values the Refuser `name` saw, in step order, with repeats folded.
pub fn ys(name: &str) -> Vec<i64> {
    let mut seen: Vec<i64> = REFUSER_LOG.lock().unwrap().iter().filter(|(who, ..)| who == name).map(|(_, _, y)| *y).collect();
    seen.dedup();
    seen
}

const LEAD_US: i64 = 3_000;
const PERIOD_US: i64 = 20;

/// The Mini Reactive Radio of `component_actions.rs` with one idle PING (the responder answers it with an input burst), the Spec's `generated_waveforms` policy set to `mode`, and a Generator `gen` on `b`.
pub struct GeneratedCarrier {
    pub spec: Json,
    pub profile: Json,
    pub inputs: BTreeMap<ContentHash, Vec<u8>>,
    pub pong: ContentHash,
}

pub fn generated_carrier(temp: &rig::TempDir, mode: &str, script: &str, gen_mode: &str, count: i64) -> GeneratedCarrier {
    generated_carrier_with_channels(temp, mode, script, gen_mode, count, 1)
}

/// `generated_carrier` whose Generator's radio `b` transmits on `channels` channels of its stream 0 (the waveforms hold `channels` channels each); the pinger and the responder's own PONG stay one channel.
pub fn generated_carrier_with_channels(temp: &rig::TempDir, mode: &str, script: &str, gen_mode: &str, count: i64, channels: i64) -> GeneratedCarrier {
    let (ping_bytes, ping_ref) = experiments::waveform_of(&constant(1_000, (0.5, 0.0)));
    let (pong_bytes, mut pong_ref) = experiments::waveform_of(&constant(500, (0.0, 0.5)));
    pong_ref.id = Ident::parse("pong").unwrap();
    let hash = responder::impl_hash();
    let mut spec = experiments::ping_pong("a", "b", 1.0e6, &ping_ref, &pong_ref, 10_000, 5_000_000, "drop_and_flag", 20_000, (responder::IMPL_ID, &hash));
    spec["policies"] = json!({ "generated_waveforms": mode });
    let environment = json!({ "sim.seed": 0, "sim.channel": { "couplings": [
        { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": -6.0, "delay_ns": 1_000 },
        { "tx": "b", "tx_channel": 0, "rx": "a", "rx_channel": 0, "gain_db": -6.0, "delay_ns": 1_000 }
    ] } });
    let mut profile = rig::ping_pong_profile("x3xx", "a", "b", false, &temp.0, environment);
    // RM-42: the Generator tests read one `bursts` row per burst, so the Mock keeps up to 100 000 rows of a kind.
    profile["bindings"]["b"]["selector"]["record_rows_per_kind"] = json!(100_000);
    for channel in 1..channels {
        let requires = spec["resources"]["b"]["requires"].as_object_mut().unwrap();
        requires.insert(experiments::channel_key("tx", channel as u32, "frequency_hz"), json!({ "kind": "eq", "value": 1.0e9 }));
        requires.insert(experiments::channel_key("tx", channel as u32, "stream"), json!({ "kind": "eq", "value": 0 }));
    }
    add_generator(&mut spec, &mut profile, "gen", "b", script, gen_mode, channels, count, LEAD_US, PERIOD_US);
    schedule(&mut spec, "b", 13_337, set_timer("gen", 1));
    let inputs = BTreeMap::from([(ping_ref.hash.clone(), ping_bytes), (pong_ref.hash.clone(), pong_bytes)]);
    GeneratedCarrier { spec, profile, inputs, pong: pong_ref.hash }
}
