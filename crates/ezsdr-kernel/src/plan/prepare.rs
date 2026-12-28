//! Validates Module prepare reports before the Run proceeds (SB-30, SB-41, SB-42).

use std::cmp::Ordering::{Equal, Less};
use std::collections::{BTreeMap, BTreeSet};

use crate::binding::{AdmissionResult, BindingProfile, CheckStage, Violation, island_fragment, satisfies, satisfies_applied};
use crate::module_api::ModuleError;
use crate::spec::{CapabilityValue, Constraint, ExperimentSpec, Ident, Key, Namespace, Scalar, Value};

use super::{CompileInputs, PrepareReport};

/// Why `prepare` failed (SB-30, SB-42).
#[derive(Clone, PartialEq, Debug)]
pub enum PrepareError {
    /// A fragment failed, which fails the whole transaction (SB-42).
    Fragment {
        /// Which fragment (SB-42).
        fragment: Ident,
        /// What the Module said (MA-9).
        error: ModuleError,
    },
    /// A registered admission check refused the **applied** configuration. Not
    /// redundant with `validate`: a coercion can move an applied value outside a
    /// limit that the requested value respected (SB-30).
    Violations(Vec<crate::binding::Violation>),
}

/// `effective` may narrow a declared capability and **must not** widen one; the
/// coordinator then re-runs constraint matching over `effective`, which is also
/// Vision §52's re-check of applied values.
///
/// Rule: MA-12, SB-30.
pub fn check_effective_narrows(declared: &CapabilityValue, effective: &CapabilityValue) -> Result<(), ModuleError> {
    let within = |value: &Scalar| satisfies(&Constraint::Eq { value: value.clone() }, declared).unwrap_or(false);
    let narrows = match effective {
        CapabilityValue::One { value } => within(value),
        CapabilityValue::AnyOf { values } => values.iter().all(within),
        CapabilityValue::Range { min, max } => {
            let order = min.partial_cmp(max);
            // Endpoints prove containment in another range, not in a discrete set.
            // Singletons and booleans have no untested interior values.
            // ponytail: other finite intervals (adjacent strings or floats) are
            // conservatively refused; exact enumeration if a caller needs them.
            within(min)
                && within(max)
                && matches!(order, Some(Less | Equal))
                && (matches!(declared, CapabilityValue::Range { .. }) || order == Some(Equal) || matches!((min, max), (Scalar::Bool(_), Scalar::Bool(_))))
        }
    };
    if narrows { Ok(()) } else { Err(ModuleError::rejected("MA-12: `effective` may narrow a declared capability and must not widen one".to_owned())) }
}

/// The coercion `coerce` returned for `key` on `resource` at `validate`: the Kernel's preview (SB-44a, MA-12). Scoped to the resource, since one key may be constrained on two devices.
fn preview_for<'a>(admission: &'a AdmissionResult, resource: &Ident, key: &Key) -> Option<&'a crate::spec::Coercion> {
    admission.coercions_preview.iter().find(|p| p.resource == *resource && p.coercion.key == *key).map(|p| &p.coercion)
}

/// `prepare(plan, ctx)` calls each fragment in plan order and collects one
/// `PrepareReport` per fragment, paired with the fragment it invoked; this returns them
/// keyed by that fragment, and builds no merged configuration from them. It runs every
/// registered admission check against the per-fragment configuration
/// `{ fragment: report.effective }` — SB-30's second point, which exists
/// because a coercion can move an applied value outside a limit the requested value
/// respected. Any fragment's failure fails the whole transaction, and the Run moves
/// to cleanup.
///
/// The checks are run here rather than by the caller so that SB-30's second point
/// cannot be forgotten.
///
/// Rule: SB-30, SB-41, SB-42 (spec 20, KH-1).
pub fn collect_prepare(
    reports: Vec<(Ident, Result<PrepareReport, ModuleError>)>,
    spec: &ExperimentSpec,
    profile: &BindingProfile,
    inputs: &CompileInputs<'_>,
    admission: &AdmissionResult,
) -> Result<BTreeMap<Ident, PrepareReport>, PrepareError> {
    let checks = inputs.checks;
    let environment = &profile.environment;
    let spec_coercion = &spec.policies.coercion;
    let registry = inputs.registry;
    let is_session = inputs.is_session;
    let providers = inputs.providers;
    // SB-30: `plan` is not the only gate, because `collect_prepare` does not require
    // `plan`'s output. A caller that skipped `plan` would run `prepare` against a
    // rejected admission and drop every `validate` violation on the floor.
    if !admission.is_admitted() {
        return Err(PrepareError::Violations(admission.violations.clone()));
    }
    // SB-39's guard, as `plan` applies it: without it a default, stale or foreign
    // result would make every per-resource lookup below miss, and MA-12's narrowing
    // check, SB-44's preview comparison and the constraint re-match would all be
    // skipped in silence while a report applied any value at all (D99).
    if let Err(reason) = super::validation::admission_is_this_runs(spec, inputs, admission) {
        return Err(PrepareError::Violations(vec![Violation { check: Namespace::parse("ezsdr.effective").expect("a valid literal"), key: None, requested: None, reason: format!("SB-39: {reason}") }]));
    }
    let mut ok = BTreeMap::new();
    for (fragment, r) in reports {
        match r {
            Ok(report) => {
                ok.insert(fragment, report);
            }
            Err(error) => return Err(PrepareError::Fragment { fragment, error }),
        }
    }
    // Authority fragments have no lifecycle (MA-2); every other fragment reports.
    let expected: BTreeSet<_> = spec.resources.keys().cloned().chain(spec.outputs.iter().map(|output| output.id.clone())).chain(profile.placements.islands.iter().map(island_fragment)).collect();
    let violations: Vec<Violation> = expected
        .iter()
        .filter(|fragment| !ok.contains_key(*fragment))
        .map(|missing| Violation {
            check: Namespace::parse("ezsdr.effective").expect("a valid literal"),
            key: None,
            requested: None,
            reason: format!("SB-41: no PrepareReport for fragment {missing}"),
        })
        .collect();
    if !violations.is_empty() {
        return Err(PrepareError::Violations(violations));
    }
    let mut violations = Vec::new();
    // SB-46 names "the stage", not "the validate stage": a Provider whose `prepare`
    // reports a coercion on a `reject` key must be refused here as well. SB-44 makes
    // the two agree only as a producer obligation, so the gap is reachable.
    // SB-46 in full: under `reject` the stage fails, under `warn` the coercion is
    // applied, recorded **and warned**, under `accept` applied and recorded. Testing
    // only `.is_err()` computed the warning and threw it away, so `warn` — which is
    // every key on the Session path (SB-45) — recorded the coercion and warned about
    // nothing. The warning goes on the fragment's own report, which already carries a
    // `warnings` field and is already in the schema.
    // MA-19b: an Island's report states a hash for each component of its placement and for no other, any other report states none, and a written hash is what was built (NX-3).
    for (fragment, r) in &ok {
        let island = profile.placements.islands.iter().find(|island| island_fragment(island) == *fragment);
        let placed: BTreeSet<&Ident> = island.into_iter().flat_map(|island| &island.components).map(|placement| &placement.component).collect();
        let mut refuse = |reason: String| violations.push(Violation { check: Namespace::parse("ezsdr.effective").expect("a valid literal"), key: None, requested: None, reason });
        for component in placed.iter().filter(|component| !r.components.contains_key(**component)) {
            refuse(format!("MA-19b: fragment {fragment} reports no hash for component {component}, which its Island places"));
        }
        for (component, built) in &r.components {
            if !placed.contains(component) {
                refuse(format!("MA-19b: fragment {fragment} reports a hash for component {component}, which it does not run"));
            } else if let Some(written) = spec.graph.components.get(component).and_then(|c| c.implementation.hash.as_ref()).filter(|written| *written != built) {
                refuse(format!("MA-19b: fragment {fragment} built component {component} with hash {built}, and the Spec states {written}"));
            }
        }
    }
    let mut kind_refused = false;
    // One bad key, one violation (SB-44a): the first check that refuses a (fragment, key) wins, and every later check skips that key.
    let mut refused: BTreeSet<(Ident, Key)> = BTreeSet::new();
    for (fragment, r) in &mut ok {
        // SB-2 and SB-6: a value a Module *reports* is a value a key carries, so a
        // declared key must have its declaration's kind. MA-12's loop below judges
        // only the keys the bound node declares and the request names, so an
        // Executor's or Sink's report, or a Provider's key that is neither, was
        // unchecked (P1, P3).
        let mut report_kind = |check: &str, key: &Key, value: &Value| {
            if let Some(error) = super::coercion::reported_kind_error(registry, key, value) {
                kind_refused = true;
                if !refused.insert((fragment.clone(), key.clone())) {
                    return;
                }
                violations.push(Violation {
                    check: Namespace::parse(check).expect("a valid literal"),
                    key: Some(key.clone()),
                    requested: super::coercion::fragment_request(spec, fragment, key),
                    reason: format!("SB-6: {fragment}'s report has {error}: {value}"),
                });
            }
        };
        for (key, value) in &r.effective {
            report_kind("ezsdr.effective", key, value);
        }
        for c in &r.coercions {
            report_kind("ezsdr.coercion", &c.key, &c.applied);
        }
        // SB-44: a `Coercion` whose key the fragment never requested is a **malformed
        // report** — nothing was requested, so nothing was coerced, and a Provider
        // choosing its own default is MA-12's narrowing case, which belongs in
        // `effective` alone. Left to the policy loop, the key's default fired for a
        // key nobody named, and the Manifest recorded a "coercion" of a value nobody
        // asked for (SB-42, SB-46).
        if let Some(req) = spec.resources.get(fragment) {
            for stray in r.coercions.iter().filter(|c| !req.requires.contains_key(&c.key)) {
                if !refused.insert((fragment.clone(), stray.key.clone())) {
                    continue;
                }
                violations.push(Violation {
                    check: Namespace::parse("ezsdr.coercion").expect("a valid literal"),
                    key: Some(stray.key.clone()),
                    requested: None,
                    reason: format!("SB-44: {} reports a coercion of {} ({} to {}), which its request does not name", fragment, stray.key, stray.requested, stray.applied),
                });
            }
        }
        let mut warned = Vec::new();
        for c in &r.coercions {
            let at = (fragment.clone(), c.key.clone());
            if refused.contains(&at) {
                continue;
            }
            // SB-44: a report whose `requested` is not the Spec's request for the key is refused before the policy reads it.
            if let Some(violation) = super::coercion::false_request(super::coercion::fragment_request(spec, fragment, &c.key), c, &fragment.to_string()) {
                violations.push(violation);
                refused.insert(at);
                continue;
            }
            // SB-44, SB-6a: a Provider's coercion that changes nothing is refused under every policy, as at `validate`; a Sink's keeps SB-46's path.
            if let Some(violation) =
                super::coercion::no_change(registry, super::coercion::fragment_request(spec, fragment, &c.key), c, &fragment.to_string()).filter(|_| spec.resources.contains_key(fragment))
            {
                refused.insert(at);
                violations.push(violation);
                continue;
            }
            // SB-44a: the value a reported coercion applies is the one `coerce` returned for the key at `validate`, or, for a key with no preview (a Sink's), the report's own `effective` value for it, which a coercion's report must carry.
            let effective = r.effective.get(&c.key);
            let wrong = match preview_for(admission, fragment, &c.key).map(|p| (&p.applied, "`coerce` returned")).or(effective.map(|v| (v, "its effective is"))) {
                Some((expected, source)) => (*expected != c.applied).then(|| format!("but {source} {expected} for it")),
                None => Some("but its report carries no effective value for it".to_owned()),
            };
            if let Some(wrong) = wrong {
                violations.push(Violation {
                    check: Namespace::parse("ezsdr.coercion").expect("a valid literal"),
                    key: Some(c.key.clone()),
                    requested: super::coercion::fragment_request(spec, fragment, &c.key),
                    reason: format!("SB-44a: {fragment} reports a coercion of {} that applies {}, {wrong}", c.key, c.applied),
                });
                refused.insert(at);
                continue;
            }
            let policy = super::coercion::coercion_policy(spec_coercion.get(&c.key).copied(), is_session, registry.key_decl(&c.key));
            match super::coercion::apply_coercion(policy, c) {
                Ok(None) => {}
                Ok(Some(w)) => warned.push(w),
                Err(_) => {
                    violations.push(Violation {
                        check: Namespace::parse("ezsdr.coercion").expect("a valid literal"),
                        key: Some(c.key.clone()),
                        requested: super::coercion::fragment_request(spec, fragment, &c.key),
                        reason: format!("SB-46: coercion to {} rejected at prepare", c.applied),
                    });
                    refused.insert(at);
                }
            }
        }
        r.warnings.extend(warned);
    }
    // SB-6: a report whose value is not of its key's kind is refused before a registered check reads it, which may take the value for the kind the declaration gives. MA-12 below still runs, and skips the refused keys.
    if !kind_refused {
        // SB-30's second point, per fragment (KA-4): each report's own `effective`.
        let per_fragment: BTreeMap<Ident, BTreeMap<crate::spec::Key, Value>> = ok.iter().map(|(fragment, r)| (fragment.clone(), r.effective.clone())).collect();
        violations.extend(checks.run(environment, &per_fragment, &BTreeMap::new(), CheckStage::Prepare));
    }

    // MA-12's second sentence, both halves. `effective` may **narrow** a declared
    // capability and must not widen one, and the Spec's own constraints are re-matched
    // against it — otherwise a Provider whose `prepare` disagrees with its `coerce`
    // puts a value the Spec never asked for into `run.effective()` and the Manifest,
    // and MA-12 is a rule with a predicate nobody calls (SB-30, SB-44).
    for (name, req) in &spec.resources {
        let Some(node_id) = admission.matched.get(name) else {
            continue;
        };
        let Some(provider) = providers.get(name) else {
            continue;
        };
        let instance = provider.instance();
        let Some(node) = instance.tree.walk_iter().find(|n| n.id == *node_id) else {
            continue;
        };
        // Each resource is judged by **its own** report: SB-41 builds no merged
        // configuration, so a key two fragments name keeps both values, and two
        // channels asking their own line's declared rate do not refuse each other
        // (spec 20, KH-1). A Provider fragment's id is the resource name.
        let report = ok.get(name).expect("SB-41 checked every lifecycle fragment's report");
        for (key, declared) in &node.capabilities {
            let Some(applied) = report.effective.get(key).filter(|_| !refused.contains(&(name.clone(), key.clone()))) else {
                continue;
            };
            let narrows = match applied.as_scalar() {
                Some(value) => check_effective_narrows(declared, &CapabilityValue::One { value: value.clone() }),
                None => Err(ModuleError::rejected("MA-12: a capability's `effective` value is a scalar".to_owned())),
            };
            if let Err(e) = narrows {
                violations.push(Violation {
                    check: Namespace::parse("ezsdr.effective").expect("a valid literal"),
                    key: Some(key.clone()),
                    requested: super::coercion::exact_request(Some(req), key),
                    reason: format!("{} ({name}'s effective {key} is {applied})", e.message),
                });
                refused.insert((name.clone(), key.clone()));
            }
        }
        for (key, constraint) in req.requires.iter().filter(|(key, _)| !refused.contains(&(name.clone(), (*key).clone()))) {
            // SB-46: a coercion the **Kernel** admitted at `validate` was already
            // judged by the policy loop above, and a coercion is by definition a key
            // whose applied value does not satisfy what was requested — so
            // re-matching it here would refuse every coercion by construction and
            // leave SB-46's `accept` and `warn` branches unreachable. MA-12 catches an
            // **undeclared** change; a declared one is SB-46's.
            //
            // The exclusion is keyed on `admission.coercions_preview`, which the
            // Kernel computed by calling `coerce` itself (MA-11), and **not** on the
            // report's own `coercions` list: keying it on the report made naming a key
            // there a self-issued exemption, so a Provider could put any value its
            // node declares — or any value at all, for a key the node does not declare
            // — into `effective` and the Manifest, while the Manifest recorded the
            // substitution as a legitimate coercion. What is checked instead is
            // SB-44's own obligation: the value applied is the one `coerce` returned.
            //
            // Scoped to **this resource**. A key alone does not identify a preview:
            // two resources may constrain one key on two devices, and `coerce` is
            // called per bound node (SB-7). Matching on the key alone charged `a`'s
            // coercion to `b`, so `b` — satisfied directly, never passed to `coerce` —
            // was refused for not applying a value nobody computed for it. That is the
            // ordinary two-channel Spec whenever one channel coerces.
            if let Some(preview) = preview_for(admission, name, key) {
                if let Some(applied) = report.effective.get(key) {
                    // MA-12, SB-44: a change the report applies and does not list would be missing from the Manifest.
                    if *applied == preview.applied && !report.coercions.iter().any(|c| c.key == *key) {
                        violations.push(Violation {
                            check: Namespace::parse("ezsdr.coercion").expect("a valid literal"),
                            key: Some(key.clone()),
                            requested: super::coercion::exact_request(Some(req), key),
                            reason: format!("SB-44: {name}'s report lists no coercion of {key}, and `coerce` returned {} for it at validate", preview.applied),
                        });
                    } else if *applied != preview.applied {
                        violations.push(Violation {
                            check: Namespace::parse("ezsdr.effective").expect("a valid literal"),
                            key: Some(key.clone()),
                            requested: super::coercion::exact_request(Some(req), key),
                            reason: format!(
                                "SB-44: {name}'s effective {key} is {applied}, and `coerce` \
                                 returned {} for it at validate",
                                preview.applied
                            ),
                        });
                    }
                } else {
                    // SB-44: an omitted value is the lie a different one is, since the configuration served to the Run would lack what the Provider claims to apply.
                    violations.push(Violation {
                        check: Namespace::parse("ezsdr.effective").expect("a valid literal"),
                        key: Some(key.clone()),
                        requested: super::coercion::exact_request(Some(req), key),
                        reason: format!("SB-44: {name}'s report has no effective {key}, and `coerce` returned {} for it at validate", preview.applied),
                    });
                }
                continue;
            }
            let Some(applied) = report.effective.get(key) else {
                continue;
            };
            // SB-6a: for a coercible key, an applied `Num` within the tolerance of the request is the request; a key SB-7 keeps from a Provider's reinterpretation is judged exactly.
            let tolerant = matches!(registry.key_decl(key), Some(decl) if decl.coercible);
            let satisfied = applied.as_scalar().is_some_and(|value| satisfies_applied(constraint, value, tolerant).unwrap_or(false));
            if !satisfied {
                violations.push(Violation {
                    check: Namespace::parse("ezsdr.effective").expect("a valid literal"),
                    key: Some(key.clone()),
                    requested: super::coercion::exact_request(Some(req), key),
                    reason: format!(
                        "MA-12 (re-match): {name}'s effective {key} is {applied}, which does not satisfy the \
                         Spec's constraint"
                    ),
                });
            }
        }
    }
    if violations.is_empty() { Ok(ok) } else { Err(PrepareError::Violations(violations)) }
}
