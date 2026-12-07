//! Ez-SDR v4 Module `ezsdr.exec.native` 1.0.0: the step-driven, in-process Executor
//! (design/14-native-executor.md, rules `NX-n`).
//!
//! It loads each component of its Islands by the `impl` identity the Spec's
//! `ComponentDescriptor` names, from the compiled-in implementations the runtime hands
//! it, and steps them in component-id order inside its own `step`. How a component is
//! called is this crate's [`Component`] trait: the execution ABI is the Executor's,
//! never the Kernel's (MA-21).
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod instant;
mod params;

use std::collections::BTreeMap;
use std::sync::Arc;

use ezsdr_kernel::event::{Action, ComponentActionRefusedPayload, EventHandle, EventKind, EventSink, EventSource, ProcessorDeadlineMissPayload, Severity, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, MemoryDomainId, ModuleId};
use ezsdr_kernel::module_api::{
    ActionReceiver, ActionSubmitter, AttachedPort, ComponentDescriptor, ExecutionClass, Executor, ExecutorDescriptor, InputStore, IslandDecl, KERNEL_API, ModuleDescriptor, ModuleError,
    ModuleErrorKind, ModuleRef, PrepareContext, Role, StepOutcome, StopMode, Version,
};
use ezsdr_kernel::plan::PrepareReport;
use ezsdr_kernel::spec::{Ident, Namespace};
use ezsdr_kernel::time::{ClockRegistry, Converted, ScheduleHandle, TimeAuthority, TimePoint};

use instant::{Ordered, not_after};
use params::ParamTable;
pub use params::Params;

/// The Module id (NX-1).
pub const MODULE_ID: &str = "ezsdr.exec.native";
/// The Executor kind a component's `requires.executor_kind` names (NX-2).
pub const EXECUTOR_KIND: &str = "ezsdr.exec.native";
/// The one implementation kind this Executor loads (NX-2).
pub const IMPL_KIND: &str = "ezsdr.impl.native";

fn module_ref() -> ModuleRef {
    ModuleRef { id: ModuleId::parse(MODULE_ID).expect("a valid Module id"), version: Version::new(1, 0, 0) }
}

/// The Module descriptor for `ezsdr.exec.native` 1.0.0 (NX-1).
pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        id: ModuleId::parse(MODULE_ID).expect("a valid Module id"),
        version: Version::new(1, 0, 0),
        kernel_api: KERNEL_API,
        roles: vec![Role::Executor],
        vocabularies: Vec::new(),
        impl_hash: Some(ContentHash::of_bytes(b"ezsdr.exec.native 1.0.0")),
    }
}

/// What the Executor declares: its kind, host memory and the native implementation
/// kind (NX-2, MA-18).
pub fn executor_descriptor() -> ExecutorDescriptor {
    ExecutorDescriptor {
        module: module_ref(),
        kind: Namespace::parse(EXECUTOR_KIND).expect("a valid Executor kind"),
        // HD-1's HOST_MEMORY; a Module crate depends on no other Module crate (MA-3).
        memory_domains: vec![MemoryDomainId::local(0)],
        impl_kinds: vec![Namespace::parse(IMPL_KIND).expect("a valid implementation kind")],
        capabilities: BTreeMap::new(),
    }
}

/// One component this Executor runs: the execution ABI the Executor owns (MA-21, NX-4).
///
/// A component is stepped under MA-20's contract, as a whole Executor is: `step` emits nothing
/// after `until`, never blocks, never calls `wait_until` and returns within the host budget, and
/// reports `progressed` exactly when it consumed or produced something; in the Simulation class it
/// also consumes every input at or before `until`, while in a device-paced class input it leaves
/// stays in its link. In a device-paced class a component's turn (its due `on_timer` calls and its
/// `step`) longer than the descriptor's budget is a miss (NX-10). `on_timer` is bound by the same
/// contract as `step`: it emits nothing after `until`, never blocks and returns within the host
/// budget. A component does not submit Actions itself: it pushes the ones it decides onto
/// `out`, in order, and the Executor submits them (NX-6), so that every component's
/// refusals are handled one way. It reads its parameters through `params` (NX-11).
pub trait Component: Send {
    /// Takes the component's descriptor, its ports' link ends and the Run's handles.
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError>;
    /// Runs the component up to `until`, pushing the Actions it decides onto `out`
    /// (MA-20, NX-6).
    fn step(&mut self, until: TimePoint, params: &Params<'_>, out: &mut Vec<Action>) -> Result<StepOutcome, ModuleError>;
    /// A timer the component set with `SetTimer` is due: `at` is the instant it asked for, `until` the
    /// instant of the step that fires it (the first at or after `at`); `token` is its own. Called
    /// before the same turn's `step`; the default does nothing (NX-12).
    fn on_timer(&mut self, _token: u64, _at: TimePoint, _until: TimePoint, _params: &Params<'_>, _out: &mut Vec<Action>) -> Result<(), ModuleError> {
        Ok(())
    }
    /// Stops; the default does nothing.
    fn stop(&mut self, _mode: StopMode) -> Result<(), ModuleError> {
        Ok(())
    }
    /// Releases every handle; infallible and idempotent (MA-7). The default does nothing.
    fn cleanup(&mut self) {}
}

/// What one component is handed at `prepare`: its own descriptor, the link ends bound
/// to its own ports, and the Run's handles (NX-4).
pub struct ComponentContext {
    /// The descriptor the Spec's graph carries, parameters and all (MA-36).
    pub descriptor: ComponentDescriptor,
    /// The Run's class (MA-41).
    pub class: ExecutionClass,
    /// The Run's single source of "now" (TM-16a).
    pub time: Arc<dyn TimeAuthority>,
    /// The node's clock registry (TM-13a).
    pub clocks: Arc<ClockRegistry>,
    /// Where to emit events (RS-31); the source is [`ComponentContext::source`].
    pub events: Arc<dyn EventSink>,
    /// The Run's inputs by content hash (RS-44a, MA-5a).
    pub inputs: Arc<dyn InputStore>,
    /// The link ends bound to this component's ports (MA-27).
    pub links: Vec<AttachedPort>,
    /// The Island's event source, as the Kernel handed it to the Executor (KC-8, KC-30).
    pub source: EventSource,
}

/// A compiled-in component implementation, found by the `impl.id` a descriptor names
/// and checked against its `impl.hash` (NX-3, MA-19b).
#[derive(Clone)]
pub struct Implementation {
    /// Its identity within [`IMPL_KIND`] (MA-19b).
    pub id: String,
    /// The hash a Spec must name for it (RS-45).
    pub hash: ContentHash,
    /// Builds a fresh instance.
    pub make: fn() -> Box<dyn Component>,
}

/// What a budgeted component's `step` is measured against in a device-paced class (NX-10): its
/// declared budget, the Run's clock, and the handle of its own miss row (RS-32).
struct Budget {
    ns: u64,
    time: Arc<dyn TimeAuthority>,
    handle: EventHandle,
}

/// One component, the view of the Island that prepared it, through which its refused Actions (NX-6) and its
/// deadline misses (NX-10) go out, the handle of its own `COMPONENT_ACTION_REFUSED` row, resolved once at
/// `prepare`, and, in a device-paced class, the budget it declares; a component without one is never timed (NX-10).
struct Slot {
    component: Box<dyn Component>,
    view: Arc<dyn EventSink>,
    refusal: EventHandle,
    budget: Option<Budget>,
    params: ParamTable,
    /// Pending timers: the token, and in the Simulation class the handle of the wake booked for it (NX-12).
    timers: Ordered<(u64, Option<ScheduleHandle>)>,
    /// Set by a `Stop` Action: the component is never stepped again and takes no more Actions (NX-8).
    stopped: bool,
}

/// The Run's handles the Executor reads at `step`, kept from `prepare` (NX-11, NX-12).
struct RunHandles {
    time: Arc<dyn TimeAuthority>,
    clocks: Arc<ClockRegistry>,
    class: ExecutionClass,
}

/// NX-10: a `step` that took longer than the budget is a miss; exactly the budget is not.
fn is_miss(elapsed_ns: u64, budget_ns: u64) -> bool {
    elapsed_ns > budget_ns
}

/// The Run's `host.monotonic` now, in nanoseconds (TM-16a).
fn host_now(time: &dyn TimeAuthority) -> Result<i64, ModuleError> {
    let now = time.now(ClockDomainId::HOST_MONOTONIC).map_err(|e| internal(format!("NX-10: host.monotonic cannot be read: {e}")))?;
    now.ticks_in(ClockDomainId::HOST_MONOTONIC).map_err(|e| internal(format!("NX-10: host.monotonic cannot be read: {e}")))
}

fn internal(message: String) -> ModuleError {
    ModuleError { kind: ModuleErrorKind::Internal, message, detail: serde_json::Value::Null }
}

impl Budget {
    /// NX-10: emits one `PROCESSOR_DEADLINE_MISS` on the hot path when the step that began at
    /// `started` and ended at `ended` (both `host.monotonic` ns) overran, stamped `until`.
    fn report(&self, view: &dyn EventSink, ended: i64, started: i64, until: TimePoint) -> Result<(), ModuleError> {
        // A negative difference cannot come from a conforming clock (TM-16a): not a miss.
        let Some(elapsed_ns) = ended.checked_sub(started).and_then(|d| u64::try_from(d).ok()).filter(|&e| is_miss(e, self.ns)) else {
            return Ok(());
        };
        let payload = ProcessorDeadlineMissPayload { budget_ns: self.ns, elapsed_ns }.to_hot();
        view.emit(self.handle, until, Severity::Warning, &payload).map_err(|e| internal(format!("NX-10: the deadline miss was refused: {e}")))
    }
}

/// The `ezsdr.exec.native` Executor (NX-1…NX-10).
pub struct NativeExecutor {
    descriptor: ExecutorDescriptor,
    implementations: BTreeMap<String, Implementation>,
    components: BTreeMap<Ident, Slot>,
    actions: Option<Arc<dyn ActionReceiver>>,
    actions_out: Option<Arc<dyn ActionSubmitter>>,
    run: Option<RunHandles>,
}

impl NativeExecutor {
    /// An Executor that can load exactly `implementations`; a second implementation
    /// with one id is refused, because which one a Spec meant would be undecidable
    /// (NX-3).
    pub fn new(implementations: Vec<Implementation>) -> Result<NativeExecutor, ModuleError> {
        let mut table = BTreeMap::new();
        for implementation in implementations {
            let id = implementation.id.clone();
            if table.insert(id.clone(), implementation).is_some() {
                return Err(ModuleError::rejected(format!("NX-3: two implementations are registered as {id}")));
            }
        }
        Ok(NativeExecutor { descriptor: executor_descriptor(), implementations: table, components: BTreeMap::new(), actions: None, actions_out: None, run: None })
    }
}

impl Executor for NativeExecutor {
    fn descriptor(&self) -> &ExecutorDescriptor {
        &self.descriptor
    }

    fn prepare(&mut self, island: &IslandDecl, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        if ctx.class == ExecutionClass::RealtimeEmulation {
            return Err(ModuleError {
                kind: ModuleErrorKind::Unsupported,
                message: "NX-4: ezsdr.exec.native 1.0.0 steps its components in the Simulation, HardwareInLoop and Hardware classes, not RealtimeEmulation".to_owned(),
                detail: serde_json::Value::Null,
            });
        }
        let source = ctx.source.clone();
        for link in &ctx.links {
            if !island.components.iter().any(|entry| entry.component == link.component) {
                return Err(ModuleError::rejected(format!("NX-4: a link end names {}, which is not in this Island", link.component)));
            }
        }
        for id in island.components.iter().map(|entry| &entry.component) {
            if self.components.contains_key(id) {
                return Err(ModuleError::rejected(format!("NX-4: component {id} is placed twice on this Executor")));
            }
            let descriptor = ctx.components.get(id).cloned().ok_or_else(|| ModuleError::rejected(format!("NX-4: no descriptor for component {id}")))?;
            let make = self.load(&descriptor)?.make;
            let budget = Self::budget(&ctx, &descriptor)?;
            let params = ParamTable::new(&descriptor)?;
            let refusal = Self::row(&ctx, id, EventKind::COMPONENT_ACTION_REFUSED, "NX-6")?;
            // Kept before its `prepare` runs, so that `stop` and `cleanup` reach a component
            // whose `prepare` failed as MA-7 has them reach every instance that reached it.
            let slot = self.components.entry(id.clone()).or_insert_with(|| Slot { component: make(), view: ctx.events.clone(), refusal, budget, params, timers: Ordered::default(), stopped: false });
            slot.component.prepare(ComponentContext {
                descriptor,
                class: ctx.class,
                time: ctx.time.clone(),
                clocks: ctx.clocks.clone(),
                events: ctx.events.clone(),
                inputs: ctx.inputs.clone(),
                links: ctx.links.iter().filter(|l| &l.component == id).cloned().collect(),
                source: source.clone(),
            })?;
        }
        self.actions = Some(ctx.actions.clone());
        self.actions_out = Some(ctx.actions_out.clone());
        self.run = Some(RunHandles { time: ctx.time.clone(), clocks: ctx.clocks.clone(), class: ctx.class });
        Ok(PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new() })
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }

    fn start(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }

    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        let NativeExecutor { components, actions, actions_out, run, .. } = self;
        // After `cleanup` nothing is held and nothing runs.
        let Some(run) = run.as_ref() else { return Ok(StepOutcome { progressed: false }) };
        let mut progressed = false;
        // NX-5: the whole queue first, then each component's turn.
        if let Some(actions) = actions {
            while let Some(dispatched) = actions.recv() {
                apply(components, run, dispatched.action, until)?;
                progressed = true;
            }
        }
        let mut out = Vec::new();
        for (id, slot) in components.iter_mut().filter(|(_, slot)| !slot.stopped) {
            let Slot { component, view: events, refusal, budget, params, timers, .. } = slot;
            let started = budget.as_ref().map(|b| host_now(&*b.time)).transpose()?;
            let view = Params { table: params, registry: &run.clocks, until, component: id };
            for (at, (token, _wake)) in timers.take_due(&run.clocks, until)? {
                component.on_timer(token, at, until, &view, &mut out)?;
                progressed = true;
            }
            progressed |= component.step(until, &view, &mut out)?.progressed;
            // The component's whole turn, `on_timer` included, before the Actions it pushed are submitted (NX-10).
            if let (Some(budget), Some(started)) = (&*budget, started) {
                budget.report(&**events, host_now(&*budget.time)?, started, until)?;
            }
            progressed |= !out.is_empty();
            for action in out.drain(..) {
                let submitter = actions_out.as_ref().expect("an Executor is prepared before it is stepped");
                // NX-6: the Run's refusal of this Action is the Run's answer to the component, not a fault of the
                // Executor: the Action is dropped, counted and reported, and the turn goes on.
                let (code, name) = (ComponentActionRefusedPayload::action_code(&action), action_name(&action));
                if let Err(violations) = submitter.submit(action) {
                    let payload = ComponentActionRefusedPayload::hot_of(code, &violations);
                    events.emit(*refusal, until, Severity::Warning, &payload).map_err(|e| internal(format!("NX-6: component {id}'s refused {name} could not be reported: {e}")))?;
                }
            }
        }
        Ok(StepOutcome { progressed })
    }

    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        let mut first = None;
        let clock = self.run.as_ref().map(|run| run.time.clone());
        for slot in self.components.values_mut().filter(|slot| !slot.stopped) {
            if let Some(clock) = &clock {
                cancel_wakes(slot, &**clock);
            }
            if let Err(error) = slot.component.stop(mode) {
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    fn cleanup(&mut self) {
        let time = self.run.as_ref().map(|run| run.time.clone());
        for slot in self.components.values_mut() {
            if let Some(time) = &time {
                cancel_wakes(slot, &**time);
            }
            slot.component.cleanup();
        }
        self.components.clear();
        self.actions = None;
        self.actions_out = None;
        self.run = None;
    }
}

impl NativeExecutor {
    /// The handle of component `id`'s `kind` row, resolved once at `prepare` on this Island's own view: the component
    /// is the one of the Island `ctx.source` names, and `rule` (NX-6, NX-10) names the rule that refuses otherwise.
    fn row(ctx: &PrepareContext, id: &Ident, kind: &str, rule: &str) -> Result<EventHandle, ModuleError> {
        let EventSource::Island { island } = &ctx.source else {
            return Err(ModuleError::rejected(format!("{rule}: component {id}'s {kind} row needs its Island's event source, and it is {}, not an island", ctx.source)));
        };
        let source = EventSource::Component { island: *island, component: id.clone() };
        let kind = EventKind::parse(kind).expect("Kernel event kind");
        ctx.events.resolve(&source, &kind).map_err(|e| ModuleError::rejected(format!("{rule}: component {id}'s {kind} source was refused: {e}")))
    }

    /// NX-10: the budget `descriptor` declares, in a device-paced class only, with the handle of its miss row.
    fn budget(ctx: &PrepareContext, descriptor: &ComponentDescriptor) -> Result<Option<Budget>, ModuleError> {
        let Some(declared) = descriptor.timing.budget.filter(|_| ctx.class.device_paced()) else {
            return Ok(None);
        };
        // `RelativeBudget::new` guarantees a positive duration in `host.monotonic` (TM-15).
        let ns = u64::try_from(declared.duration().ticks_in(ClockDomainId::HOST_MONOTONIC).expect("TM-15: a budget is in host.monotonic")).expect("TM-15: a budget is positive");
        let handle = Self::row(ctx, &descriptor.id, EventKind::PROCESSOR_DEADLINE_MISS, "NX-10")?;
        Ok(Some(Budget { ns, time: ctx.time.clone(), handle }))
    }

    /// MA-19b: the implementation a descriptor's `impl` names — its kind, its id among
    /// the compiled-in ones, and the hash the Spec recorded for it (NX-3).
    fn load(&self, descriptor: &ComponentDescriptor) -> Result<&Implementation, ModuleError> {
        let named = &descriptor.implementation;
        if named.kind.as_str() != IMPL_KIND {
            return Err(ModuleError::rejected(format!("NX-3: component {} is a {} implementation, and this Executor loads {IMPL_KIND}", descriptor.id, named.kind)));
        }
        let implementation = self
            .implementations
            .get(&named.id)
            .ok_or_else(|| ModuleError::rejected(format!("NX-3: component {} names implementation {}, which this Executor does not have", descriptor.id, named.id)))?;
        if implementation.hash != named.hash {
            return Err(ModuleError::rejected(format!("NX-3: component {} names {} with hash {}, and this Executor's is {}", descriptor.id, named.id, named.hash, implementation.hash)));
        }
        Ok(implementation)
    }
}

/// NX-7: applies one Action addressed to a component of this Executor, at the step whose `until` is given.
fn apply(components: &mut BTreeMap<Ident, Slot>, run: &RunHandles, action: Action, until: TimePoint) -> Result<(), ModuleError> {
    let name = action_name(&action);
    let Some(Target::Component { component: target }) = action.target().cloned() else {
        return Err(ModuleError::rejected(format!(
            "NX-7: ezsdr.exec.native 1.0.0 applies Actions addressed to its components, and {name} for {} reached it",
            action.target().map_or_else(|| "the Run".to_owned(), ToString::to_string)
        )));
    };
    let slot = components.get_mut(&target).ok_or_else(|| ModuleError::rejected(format!("NX-7: {name} names component {target}, which this Executor does not run")))?;
    // An instant this Executor cannot order against `until` names the Action that carried it.
    let ordered = |at: TimePoint| not_after(&run.clocks, at, until).map_err(|e| ModuleError::rejected(format!("{}; {name} for component {target}", e.message)));
    match action {
        // A component stopped by a Stop takes no more of these Actions; they are dropped (NX-8).
        Action::UpdateParameter { .. } | Action::SetTimer { .. } | Action::Stop { .. } if slot.stopped => Ok(()),
        Action::UpdateParameter { key, value, at, .. } => {
            let at = at.map_or(until, |a| a.time_point);
            ordered(at)?;
            slot.params.update(&run.clocks, &target, key.as_str(), at, value)
        }
        Action::SetTimer { at, token, .. } => {
            let at = at.time_point;
            let due = ordered(at)?;
            // A Simulation advances only to instants something booked; a past timer fires in this very step.
            let wake = if !due && run.class == ExecutionClass::Simulation { Some(wake(run, at)?) } else { None };
            slot.timers.insert(&run.clocks, at, (token, wake))
        }
        Action::Stop { .. } => {
            slot.stopped = true;
            cancel_wakes(slot, &*run.time);
            slot.component.stop(StopMode::Orderly)
        }
        // Every other kind, a Command or an Emit included, is refused whatever the component's state.
        _ => Err(ModuleError::rejected(format!("NX-7: ezsdr.exec.native 1.0.0 applies no {name} for component {target}"))),
    }
}

/// NX-12: books a no-op wake at the first root tick at or after `at`, so that the Simulation reaches it.
fn wake(run: &RunHandles, at: TimePoint) -> Result<ScheduleHandle, ModuleError> {
    let root = run.time.primary_root();
    let tick = match run.clocks.convert(at, root).map_err(|e| ModuleError::rejected(format!("NX-12: the timer's instant {at} cannot be placed on {root}: {e}")))? {
        Converted::Exact { point } => point,
        Converted::Inexact { floor, .. } => {
            let next = floor.ticks_in(root).expect("a floor is in the target domain").checked_add(1);
            TimePoint::new(root, next.ok_or_else(|| ModuleError::rejected(format!("NX-12: the timer's instant {at} is beyond the last tick of {root}")))?)
        }
    };
    run.time.schedule(tick, Box::new(|_| {})).map_err(|e| internal(format!("NX-12: the timer's wake at {tick} was refused: {e}")))
}

/// NX-8, NX-12: drops a component's pending timers and cancels the wakes booked for them, so that a
/// component that will not run again leaves nothing for the Simulation to advance to.
fn cancel_wakes(slot: &mut Slot, time: &dyn TimeAuthority) {
    for (_, (_, wake)) in slot.timers.drain() {
        if let Some(handle) = wake {
            time.cancel(handle);
        }
    }
}

fn action_name(action: &Action) -> &'static str {
    match action {
        Action::TxBurst { .. } => "TxBurst",
        Action::SetTimer { .. } => "SetTimer",
        Action::UpdateParameter { .. } => "UpdateParameter",
        Action::Command { .. } => "Command",
        Action::Emit { .. } => "Emit",
        Action::Stop { .. } => "Stop",
        Action::Abort { .. } => "Abort",
    }
}

#[cfg(test)]
mod tests {
    use super::is_miss;

    #[test]
    fn is_miss_is_strictly_greater_than_the_budget() {
        // Rule: NX-10. Exactly the budget is not a miss.
        let budget = 1_000_000;
        assert!(!is_miss(0, budget));
        assert!(!is_miss(budget - 1, budget));
        assert!(!is_miss(budget, budget));
        assert!(is_miss(budget + 1, budget));
        assert!(is_miss(u64::MAX, 1));
    }
}
