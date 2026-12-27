use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use crate::binding::{CheckStage, Violation};
use crate::event::{Action, ActionId, PendingAction, Target, WaveformRef};
use crate::hash::ContentHash;
use crate::module_api::{GeneratedWaveform, Requested};
use crate::spec::{Coercion, Constraint, Ident, Key, Value, Warning};
use crate::time::AbsoluteDeadline;

use super::state::{Inst, Origin, Shared, contain, lock};

/// The bytes of a generated waveform with the hash the submitting thread computed under `hash` (RS-44b, RS-44c).
pub(super) struct Carried {
    pub(super) waveform: GeneratedWaveform,
    pub(super) hash: Option<ContentHash>,
}

pub(super) struct AdmittedAction {
    /// As authored: the log and every record read in the Spec's own names (KC-23).
    pub(super) action: Action,
    /// The node a `{resource}` target was resolved to, which a Provider matches on.
    pub(super) node: Option<crate::id::ResourceId>,
    pub(super) inst: Inst,
    pub(super) fragment: Ident,
    pub(super) coercions: Vec<Coercion>,
    pub(super) warnings: Vec<Warning>,
    /// RS-19: the Kernel chose the instant, so the Action carries no requested instant.
    pub(super) untimed: bool,
    /// Who submitted it, as admission judged it: dispatch records the id as answerable for the Session and the schedule (RS-34b).
    pub(super) origin: Origin,
    /// The bytes of a generated waveform, which dispatch hands the Provider (MA-14, RS-44b).
    pub(super) waveform: Option<GeneratedWaveform>,
}

pub(super) fn admit(shared: &Shared, action: Action, origin: Origin) -> Result<AdmittedAction, Vec<Violation>> {
    admit_generated(shared, action, origin, None)
}

/// `admit` for an Action submitted with the bytes of a generated waveform (RS-44b).
pub(super) fn admit_generated(shared: &Shared, action: Action, origin: Origin, carried: Option<Carried>) -> Result<AdmittedAction, Vec<Violation>> {
    let configuration = shared.configuration.lock().shown();
    admit_with(shared, PendingAction::Action(action), origin, &configuration, false, carried)
}

pub(super) fn admit_with(
    shared: &Shared,
    input: PendingAction,
    origin: Origin,
    configuration: &BTreeMap<Ident, BTreeMap<Key, Value>>,
    untimed: bool,
    carried: Option<Carried>,
) -> Result<AdmittedAction, Vec<Violation>> {
    // 1. dispatch is not frozen (RS-6 step 1)
    if shared.frozen.load(Ordering::Acquire) {
        return Err(vec![violation(crate::event::DISPATCH_FROZEN_CHECK, "RS-6: dispatch is frozen")]);
    }
    // 2. for a Session or Module origin, the Run is Running (RS-18); once the Run has
    // entered its ending the refusal is the freeze's (RS-6), so the Policy takes none
    if origin != Origin::Schedule {
        let machine = shared.lock_machine();
        if machine.is_ending() {
            return Err(vec![violation(crate::event::DISPATCH_FROZEN_CHECK, "RS-6: the Run is ending")]);
        }
        if machine.check_running().is_err() {
            return Err(vec![violation("ezsdr.run_state", "RS-18: the Run is not Running")]);
        }
    }
    // 3. the target resolves in its own role (KC-23), and a Module's `Stop { target:
    // None }` is refused here. A class-pending request states its own target, so it is
    // resolved exactly like a finished Action's.
    if origin == Origin::Module && matches!(input, PendingAction::Action(Action::Stop { target: None })) {
        return Err(vec![violation("ezsdr.target", "KC-24: a Module ends a Run only with Abort")]);
    }
    // 3. the target resolved in its own role (KC-23). An Action with no target
    // (`Stop {}`, `Abort`) is not resolved.
    let (node, inst, fragment) = match input.target() {
        Some(target) => {
            let (node, inst, fragment) = super::pipeline::resolve_target(shared, target).map_err(|reason| vec![violation("ezsdr.target", reason)])?;
            (node, Some(inst), Some(fragment))
        }
        None => (None, None, None),
    };
    // 3a. NX-7: a component applies no Command and no Emit, so a Session's is refused here and the Session goes on. A Spec's scheduled one never gets here (`validate()` refuses it); a Module's reaches the Executor, which fails the step.
    if origin == Origin::Session {
        if let PendingAction::Action(Action::Command { target: Target::Component { component }, .. } | Action::Emit { target: Target::Component { component }, .. }) = &input {
            return Err(vec![violation("ezsdr.target", crate::event::component_command_refusal(component))]);
        }
    }
    // 3b. a Command's verb is one its Vocabulary declares as a Command, so a Module's mistyped one is refused like a scheduled one (SB-16).
    if let PendingAction::Action(Action::Command { ns, verb, .. }) = &input {
        if let Some(refusal) = shared.ctx.registry.undeclared_command(ns, verb) {
            return Err(vec![violation("ezsdr.vocabulary", format!("KC-24: {refusal}"))]);
        }
    }
    // 4. (withdrawn: SB-9a; the number stays so that SB-6's citations of steps 5-13 hold)
    // 5. the declaration's update class, and for a Module's finished Action the
    // class it states (RS-52, SB-2, MA-35). A class-pending request is completed
    // here, from the Spec's declaration, and a fixed or missing one is refused with
    // the same violation a finished Action's mismatching class gets.
    let kind = match origin {
        Origin::Session => "vocabulary",
        _ => "command",
    };
    let no_class = |target: &Target, key: &Key, value: &Value| {
        vec![violation_with("ezsdr.update_class", key, value, format!("RS-52: {key} declares no update class{}", shared.ctx.registry.operation_hint(target, key, kind)))]
    };
    let mut action = match input {
        PendingAction::Action(action) => {
            if let Action::UpdateParameter { target, key, value, class, .. } = &action {
                // RS-52 (item 3): the declared class comes from the target's own
                // declaration — a `{resource}`/`{output}` key from its `KeyDecl`, a
                // `{component}` key from that component's `ParamDecl` — through the one
                // shared lookup, and a fixed or missing component declaration is not
                // resolved through a Vocabulary declaration.
                match shared.ctx.spec.declared_class(target, key, &shared.ctx.registry) {
                    Some(declared) if declared == *class => {}
                    Some(declared) => return Err(vec![violation_with("ezsdr.update_class", key, value, format!("RS-52: update states {class:?} for {key}, which declares {declared:?}"))]),
                    None => return Err(no_class(target, key, value)),
                }
            }
            action
        }
        PendingAction::Update(pending) => {
            let Some(class) = shared.ctx.spec.declared_class(&pending.target, &pending.key, &shared.ctx.registry) else {
                return Err(no_class(&pending.target, &pending.key, &pending.value));
            };
            Action::UpdateParameter { target: pending.target, key: pending.key, value: pending.value, class, at: pending.at }
        }
    };
    // 6. an `UpdateParameter` whose owner is a `KeyDecl` has a requested value of
    // that declaration's kind (SB-2, SB-6). A component parameter has an opaque
    // schema and no kind check: its key is owned by the component's own `ParamDecl`,
    // and a Vocabulary key that happens to share the name is not consulted (item 3,
    // plan §5).
    if let Action::UpdateParameter { target, key, value, .. } = &action {
        if !matches!(target, crate::event::Target::Component { .. }) {
            if let Some(decl) = shared.ctx.registry.key_decl(key) {
                crate::binding::check_value_kind(decl, key, value).map_err(|error| vec![violation_with("ezsdr.value", key, value, error.to_string())])?;
            }
        }
    }
    // 7. for a `TxBurst`, or any Action submitted with a generated waveform's bytes: … (KC-24 step 7)
    // RS-44b: bytes come only with a `TxBurst` whose waveform is generated.
    if carried.is_some() && !matches!(action, Action::TxBurst { waveform: WaveformRef::Generated { .. }, .. }) {
        return Err(vec![violation("ezsdr.input", "RS-44b: only a TxBurst whose waveform is generated carries bytes")]);
    }
    if let Action::TxBurst { target, waveform, at, requested_at, late_policy, .. } = &mut action {
        if origin == Origin::Module && *late_policy == crate::stream::LatePolicy::RejectAtPlan {
            return Err(vec![violation("ezsdr.late_policy", "KC-19: SC-27: RejectAtPlan needs a statically known target")]);
        }
        let (Some(Inst::Provider(_)), Some(node)) = (inst, node.as_ref()) else {
            return Err(vec![violation("ezsdr.target", format!("SC-23: {target} is not a Provider stream"))]);
        };
        let Some(record) = shared.running_clock(node) else {
            return Err(vec![violation("ezsdr.target", format!("SC-23: {target} has no running transmit SampleClock"))]);
        };
        match crate::stream::admit_burst_target(&shared.ctx.clocks, at.time_point, record.domain) {
            Ok(admitted) => {
                *requested_at = if untimed { None } else { admitted.requested_target.map(AbsoluteDeadline::new) };
                *at = AbsoluteDeadline::new(admitted.target);
            }
            Err(error) => {
                return Err(vec![violation("ezsdr.target", format!("SC-23b: {error}"))]);
            }
        }
        match waveform {
            // RS-44a: an input waveform is an input of this Run. KC-9 and KC-28 make that
            // true for the schedule and a Session before admission; nothing did for a
            // Module's burst, which reached its Provider naming bytes nobody holds (KE-2).
            WaveformRef::Input { artifact } => {
                let hash = &artifact.hash;
                match crate::module_api::InputStore::get(&*shared.store, hash) {
                    None => {
                        return Err(vec![violation("ezsdr.input", format!("RS-44a: {hash} is not an input of this Run"))]);
                    }
                    Some(bytes) if bytes.len() as u64 != artifact.size_bytes => {
                        return Err(vec![violation("ezsdr.input", format!("RS-44a: input {hash} holds {} bytes, and the burst declares {}", bytes.len(), artifact.size_bytes))]);
                    }
                    Some(_) => {}
                }
                // KC-24 step 7: a Module reads a declared input's bytes by hash, so its burst takes what the declarations state where it states nothing (RM-13 judges both).
                if origin == Origin::Module && (artifact.channels.is_none() || artifact.contract.is_none()) {
                    if let Some(declared) = shared.declared.get().and_then(|inputs| inputs.iter().find(|input| input.hash == artifact.hash)) {
                        artifact.channels = artifact.channels.or(declared.channels);
                        artifact.contract = artifact.contract.take().or_else(|| declared.contract.clone());
                    }
                }
            }
            // RS-44b: a generated waveform comes with its bytes and fits the in-flight bound; the Kernel writes its size and hash.
            WaveformRef::Generated { size_bytes, hash } => {
                let Some(carried) = &carried else {
                    return Err(vec![violation("ezsdr.input", "RS-44b: a generated waveform is submitted with its bytes")]);
                };
                let size = carried.waveform.len() as u64;
                let in_flight = shared.generated_in_flight.load(Ordering::SeqCst);
                let bound = shared.keep.limits.in_flight_bytes;
                if in_flight + size > bound {
                    return Err(vec![violation("ezsdr.generated", format!("RS-44b: {in_flight} bytes of generated waveforms are not yet taken by their Providers; {size} more exceed {bound}"))]);
                }
                *size_bytes = size;
                *hash = carried.hash.clone();
            }
        }
    }
    let (Some(inst), Some(fragment)) = (inst, fragment) else {
        return Err(vec![violation("ezsdr.target", "KC-24: an Action needs a target")]);
    };
    // 8–11. a Provider update from the Session or the schedule: the scalar rule
    // (SB-5), the matched Provider (KC-23), the coerce (KC-26) and the coerced
    // value's kind.
    let mut coercions = Vec::new();
    // What the Action itself asked, before step 10's coercion replaces its value (a registered check's `requested`, step 12).
    let asked: BTreeMap<Key, Value> = match &action {
        Action::UpdateParameter { key, value, .. } => BTreeMap::from([(key.clone(), value.clone())]),
        _ => BTreeMap::new(),
    };
    if let (Action::UpdateParameter { key, value, .. }, Inst::Provider(index)) = (&mut action, inst) {
        if origin != Origin::Module {
            coerce_provider(shared, index, &fragment, key, value, &mut coercions, configuration)?;
        }
    }
    // 12. `proposed` for an `UpdateParameter` is its key and value after step 10's
    // coercion, and every fragment an update addresses gets it — a Provider, a Sink
    // output or a component alike (KC-24 step 12; SB-30's third point). A Module's
    // update is not coerced but is still proposed.
    let mut proposed = BTreeMap::new();
    if let Action::UpdateParameter { key, value, .. } = &action {
        proposed.insert(fragment.clone(), BTreeMap::from([(key.clone(), value.clone())]));
    }
    // 13. the registered checks and the coercion policy (SB-30, SB-45).
    let admitted = shared.admitter().admit_asked(configuration, &proposed, &coercions, CheckStage::Runtime, Some(&asked))?;
    Ok(AdmittedAction { action, node, inst, fragment, coercions: admitted.coercions, warnings: admitted.warnings, untimed, origin, waveform: carried.map(|carried| carried.waveform) })
}

/// KC-24 steps 8–11 for an `UpdateParameter` to a Provider fragment from the
/// Session or schedule origin: the value is a scalar (SB-5), the `matched` Provider
/// exists (KC-23), `coerce` runs (KA-6, KC-26), and the value it applied fits the
/// declaration. Step 12's registered checks run afterwards, on the caller's side.
///
/// Rule: KC-24, KC-26, SB-5.
#[allow(clippy::too_many_arguments)]
fn coerce_provider(
    shared: &Shared,
    index: usize,
    fragment: &Ident,
    key: &Key,
    value: &mut Value,
    coercions: &mut Vec<Coercion>,
    configuration: &BTreeMap<Ident, BTreeMap<Key, Value>>,
) -> Result<(), Vec<Violation>> {
    let slot = &shared.providers[index];
    let current = configuration.get(fragment).cloned().unwrap_or_default();
    let mut constraints: BTreeMap<Key, Constraint> = current
        .iter()
        .filter_map(|(key, value)| {
            let value = value.as_scalar()?.clone();
            Some((key.clone(), Constraint::Eq { value }))
        })
        .collect();
    let requested_value = value.clone();
    // 8. A Provider parameter is offered to `coerce` as an `Eq` constraint, whose
    // value is a scalar (SB-5).
    let Some(requested) = value.as_scalar().cloned() else {
        return Err(vec![violation_with("ezsdr.value", key, &requested_value, format!("SB-5: {key} is a Provider parameter, whose value is a scalar"))]);
    };
    constraints.insert(key.clone(), Constraint::Eq { value: requested });
    // 9. the `matched` Provider the coerce below would use exists. Step 3 already
    // required it for this fragment — `resolve_target` maps a resource to
    // `matched[resource]` — and routing is installed once, so this is its guarantee,
    // not a refusal (3a's P2-4: no unkillable branch).
    let resource = shared.routing().and_then(|routing| routing.matched.get(fragment)).cloned().expect("KC-24 step 3 resolved this Provider target through routing.matched");
    let request = Requested { resource, constraints };
    let report = {
        let guard = lock(&slot.object);
        contain(|| guard.coerce(&request))
    };
    // 10. an error, a rejected constraint, or an applied value missing for the key
    // is refused (KA-6, KC-26).
    let report = match report {
        Ok(report) => report,
        Err(error) => {
            return Err(vec![coercion_violation(fragment, key, &requested_value, &error.message)]);
        }
    };
    if !report.rejected.is_empty() {
        return Err(report.rejected.iter().map(|rejected| coercion_violation(fragment, &rejected.key, &requested_value, &rejected.reason)).collect());
    }
    let Some(applied) = report.applied.get(key).cloned() else {
        return Err(vec![coercion_violation(fragment, key, &requested_value, &format!("its Provider applied no value for {key}"))]);
    };
    // The comparison is of kinds, not of `Scalar`'s numeric `PartialEq`: `Int(3)` and
    // `Num(3.0)` are the same number but not the same value (SB-6), and a Provider
    // that applied one where the other was requested has coerced.
    // SB-6a: on a coercible key, an applied `Num` within the tolerance of the asked one is the asked value, so it is no coercion; the applied value replaces the asked one either way, and a Provider that lists such a change is refused, as at `validate` (SB-44).
    let coercible = shared.ctx.registry.key_decl(key).is_some_and(|decl| decl.coercible);
    let reported = report.coercions.iter().find(|coercion| coercion.key == *key);
    if coercible && report.coercions.iter().any(|coercion| coercion.key == *key && coercion.is_no_change()) {
        return Err(vec![violation_with("ezsdr.coercion", key, &requested_value, format!("SB-44: {fragment} reports a coercion of {key} that is no change under SB-6a"))]);
    }
    let no_change = coercible && Coercion { key: key.clone(), requested: requested_value.clone(), applied: applied.clone(), reason: String::new() }.is_no_change();
    if !no_change && (applied != requested_value || applied.kind() != requested_value.kind()) {
        let reason = reported.map(|coercion| coercion.reason.clone()).unwrap_or_else(|| "RS-17: coerced by its Provider".to_owned());
        coercions.push(Coercion { key: key.clone(), requested: requested_value.clone(), applied: applied.clone(), reason });
    }
    *value = applied;
    // 11. the value the coerce applied fits the declaration of step 6 as well, or
    // the update is refused and never recorded in the configuration (KC-25): a
    // Provider that snapped an `Int` key to a float, say, would otherwise write a
    // value the declaration does not admit.
    if let Some(decl) = shared.ctx.registry.key_decl(key) {
        if !crate::spec::kind_accepts(decl.kind, value.kind()) {
            return Err(vec![violation_with("ezsdr.value", key, &requested_value, format!("SB-2: the coercion of {key} applied a value whose kind is not the declaration's"))]);
        }
    }
    Ok(())
}

/// Dispatches one admitted Action and returns its id with the instance and the
/// count KC-21a waits for. The caller holds the admission lock (KC-24a).
pub(super) fn dispatch(shared: &Shared, admitted: AdmittedAction) -> (ActionId, (Inst, u64)) {
    let id = ActionId(shared.next_action.fetch_add(1, Ordering::SeqCst));
    dispatch_with(shared, admitted, id)
}

/// `dispatch` with the id already taken: the start's batch takes its ids at admission (KC-24).
/// The Action's id is answerable (RS-34b) when the Session or the schedule dispatched it, and it
/// is recorded here, before the Action is pushed, so a Provider that answers at once finds it; an
/// id that was admitted and never dispatched is never recorded.
pub(super) fn dispatch_with(shared: &Shared, admitted: AdmittedAction, id: ActionId) -> (ActionId, (Inst, u64)) {
    if matches!(admitted.origin, Origin::Session | Origin::Schedule) {
        if let Some(bound) = shared.delivered.lock().bound.as_mut() {
            bound.register(id);
        }
    }
    // KC-25: the record is made with the push, under one hold of the configuration lock, so no refusal can precede it: a Provider may take and refuse the Action the moment it is queued.
    let update = match &admitted.action {
        Action::UpdateParameter { key, value, .. } => Some((admitted.fragment, key.clone(), value.clone())),
        _ => None,
    };
    // RS-44c: a generated burst is counted when it is dispatched, whether or not a Provider transmits it.
    if admitted.waveform.is_some() {
        shared.generated_admitted.fetch_add(1, Ordering::SeqCst);
    }
    let queue = shared.queue(admitted.inst);
    let dispatched = crate::module_api::Dispatched { id, action: admitted.action, node: admitted.node, untimed: admitted.untimed, waveform: admitted.waveform };
    let pushed = match update {
        None => queue.push(dispatched),
        Some((fragment, key, value)) => {
            #[cfg(feature = "testing")]
            let hook = shared.update_pushed_hook.lock().clone();
            let mut configuration = shared.configuration.lock();
            let pushed = queue.push(dispatched);
            #[cfg(feature = "testing")]
            if let Some(hook) = hook {
                hook(shared.configuration.is_held());
            }
            configuration.dispatched(id, admitted.inst, pushed, fragment, key, value, || queue.finished());
            pushed
        }
    };
    (id, (admitted.inst, pushed))
}

fn violation(check: &str, reason: impl Into<String>) -> Violation {
    Violation { check: crate::spec::Namespace::parse(check).expect("valid admission check"), key: None, requested: None, reason: reason.into() }
}

/// A refusal that names the key and transcribes the requested value.
fn violation_with(check: &str, key: &Key, requested: &Value, reason: impl Into<String>) -> Violation {
    Violation { check: crate::spec::Namespace::parse(check).expect("valid admission check"), key: Some(key.clone()), requested: Some(requested.clone()), reason: reason.into() }
}

fn coercion_violation(fragment: &Ident, key: &Key, requested: &Value, reason: &str) -> Violation {
    violation_with("ezsdr.coercion", key, requested, format!("RS-17: {fragment}: {reason}"))
}
