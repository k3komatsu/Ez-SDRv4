//! A Session's implicit Spec (RS-12, SB-22c).

use std::collections::{BTreeMap, BTreeSet};

use super::{InitialRequests, declare_vocabulary_of};
use crate::binding::BindingProfile;
use crate::module_api::{ModuleRegistry, Role};
use crate::spec::{Constraint, ExperimentSpec, Ident, ResourceReq, SpecError};

/// Builds a Session's implicit ExperimentSpec from the BindingProfile, one binding at
/// a time, by the first row of spec 03's table SB-T2 that applies (SB-22c):
///
/// 1. named by an Island's `executor` — its Executor; no Spec entry;
/// 2. carries `feed` — a Sink: one **output**, taking its artifact kind from the bound
///    Sink's first declared `artifact_kinds` and its `feed` from the binding;
/// 3. its Module holds Provider — one resource with empty `requires`, of the bound
///    instance's root kind;
/// 4. named by `authority` — the Authority's own slot; no Spec entry;
/// 5. anything else — no slot, which `validate` refuses (SB-22d).
///
/// The derivation refuses a binding only when its row lacks what the row reads, in
/// the order registered roles, then role, then instance, with SB-22e's or SB-22f's
/// error; every other refusal is `validate`'s, which runs over the result unchanged.
///
/// The Sink clause is not a convenience: RS-4 forbids adding a recorder while the
/// Run is `Running` and RS-14 refuses a capture with no recorder, so an implicit
/// Spec with no outputs would reject every capture in Vision §3's own example. It is
/// an output and not a graph component because a Sink is a Module role and not
/// Executor-loaded code (MA-25), and because only an output carries the link that
/// feeds it — the placed-component form had no field for that link, so a Session's
/// capture was connected to nothing.
///
/// Rule: RS-12, SB-22c.
pub fn implicit_spec(
    profile: &BindingProfile,
    registry: &ModuleRegistry,
    providers: &BTreeMap<Ident, &dyn crate::module_api::Provider>,
    sinks: &BTreeMap<Ident, &dyn crate::module_api::Sink>,
    initial: &InitialRequests,
) -> Result<ExperimentSpec, SpecError> {
    let mut spec = ExperimentSpec { version: 1, ..ExperimentSpec::default() };
    let island_executors: BTreeSet<&Ident> = profile.placements.islands.iter().map(|i| &i.executor).collect();
    let missing = |what: &str, name: &Ident| SpecError::Structural { reason: format!("SB-22f: no {what} for binding {name}") };
    for (name, binding) in &profile.bindings {
        // Row 1: an Island names it. A `feed` on it is SB-22g's to refuse.
        if island_executors.contains(name) {
            continue;
        }
        // Row 2: a Sink, whose output takes its `feed` from the binding and its
        // artifact kind from the bound Sink, because a Session states no preference.
        if let Some(feed) = &binding.feed {
            crate::plan::require_role(registry, name, &binding.module, Role::Sink)?;
            let sink = sinks.get(name).ok_or_else(|| missing("Sink instance", name))?;
            let kind = sink.descriptor().artifact_kinds.first().cloned().ok_or_else(|| SpecError::Structural { reason: format!("RS-12: Sink binding {name} declares no artifact kind") })?;
            spec.outputs.push(crate::spec::OutputReq { id: name.clone(), kind, feed: feed.clone(), params: BTreeMap::new() });
            continue;
        }
        // Rows 3 and 4 read the registered roles, which a version nobody registered
        // does not have: refused as SB-22e refuses it on a Spec Run.
        let resolved = registry.resolve(&binding.module).map_err(|why| crate::plan::not_registered(name, &why))?;
        let module = registry.modules().find(|m| crate::module_api::is_module(m, &resolved)).expect("the registry resolved it");
        // Row 3: a resource, of the bound instance's own root kind. Inventing a
        // Kernel kind here would give the matcher (SB-34) nothing to bind to, and
        // would put a Kernel-owned vocabulary word where RS-12 asks only for "one
        // resource per binding with empty `requires`" (finding D21).
        if module.roles.contains(&Role::Provider) {
            // KC-4: bindings of one description name one instance, whose one object is handed over under any of their names.
            let provider = match providers.get(name) {
                Some(provider) => provider,
                None => {
                    let own = crate::plan::binding_description(registry, binding)?;
                    let mut same = profile.bindings.iter().filter(|(_, other)| crate::plan::binding_description(registry, other).is_ok_and(|description| description == own));
                    same.find_map(|(other, _)| providers.get(other)).ok_or_else(|| missing("Provider instance", name))?
                }
            };
            let requires = initial.get(name).into_iter().flatten().map(|(key, value)| (key.clone(), Constraint::Eq { value: value.clone() })).collect();
            spec.resources.insert(name.clone(), ResourceReq { kind: provider.instance().tree.kind.clone(), requires });
        }
        // Rows 4 and 5 add nothing: the Authority's own slot comes from `authority`
        // (SB-22b), and a binding with no slot is `validate`'s to refuse (SB-22d).
    }
    // RS-12: an initial request names a Provider resource, and its key's Vocabulary is
    // declared at its registered major, so `validate` judges the request like any `requires`.
    for (name, requests) in initial {
        if !spec.resources.contains_key(name) {
            return Err(SpecError::Structural { reason: format!("RS-12: initial requests name {name}, which is no Provider resource") });
        }
        for key in requests.keys() {
            declare_vocabulary_of(&mut spec, registry, key);
        }
    }
    Ok(spec)
}
