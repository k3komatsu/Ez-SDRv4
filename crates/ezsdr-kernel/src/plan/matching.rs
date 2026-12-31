//! Matches resource requests against bound Provider capabilities (SB-6, SB-34).

use std::collections::{BTreeMap, BTreeSet};

use crate::binding::{AdmissionResult, PreviewedCoercion, Violation, satisfies, satisfies_applied};
use crate::id::ResourceId;
use crate::module_api::{Provider, Requested, Resource};
use crate::spec::{CapabilityValue, Constraint, Ident, Key, Namespace, RejectedConstraint, ResourceReq, Scalar, SpecError, Value};

use super::CompileInputs;

/// The node of the instance's tree this resource binds to.
///
/// SB-34: a node is bound by at most one Spec resource unless the Provider declares
/// it `shareable` (MA-10). Of the nodes whose `kind` matches and that are available
/// under that rule, one that satisfies every constraint directly is preferred, then
/// any — the fallback is what lets a coercible key reach the Provider's `coerce` and
/// a genuine rejection be reported against a real candidate. When every kind match
/// is taken the binding is **refused** with `NodeAlreadyBound` rather than resolved
/// by sharing: handing one physical channel to two intents with no diagnostic is the
/// failure D27 was raised about.
///
/// ponytail: greedy, no backtracking. A bipartite matching is the upgrade if a
/// profile ever needs one; a failed greedy pick is now at least a diagnostic.
pub(super) fn pick_node<'a>(tree: &'a Resource, name: &Ident, req: &ResourceReq, taken: &BTreeMap<ResourceId, Ident>) -> Result<&'a Resource, SpecError> {
    let candidates: Vec<&Resource> = tree.walk_iter().filter(|n| n.kind == req.kind).collect();
    let satisfies_all = |n: &Resource| req.requires.iter().all(|(k, c)| n.capabilities.get(k).is_some_and(|cap| satisfies(c, cap).unwrap_or(false)));
    let free = |n: &Resource| !taken.contains_key(&n.id);
    let pick = |f: &dyn Fn(&Resource) -> bool| candidates.iter().copied().find(|n| f(n));
    // A free node first, so sharing is what SB-34 *allows* and not what it chooses:
    // two resources take two lines when there are two, even if both are shareable.
    let order: [&dyn Fn(&Resource) -> bool; 4] = [&|n| free(n) && satisfies_all(n), &|n| free(n), &|n| n.shareable && satisfies_all(n), &|n| n.shareable];
    for f in order {
        if let Some(n) = pick(f) {
            return Ok(n);
        }
    }
    // Every kind match is taken and exclusive: name the first binder, so the author
    // sees which two intents collided rather than a bare "no instance".
    if let Some(n) = candidates.first() {
        let first = taken.get(&n.id).cloned().unwrap_or_else(|| name.clone());
        return Err(SpecError::NodeAlreadyBound { node: n.id.to_string(), first, second: name.clone() });
    }
    Err(SpecError::NoSingleInstance { name: name.clone(), constraint: format!("kind {}", req.kind) })
}

/// SB-2 and SB-6: a value the Provider reports is a value a key carries, so a
/// declared key must have its declaration's kind. `applied` decides whether a
/// coercible key is satisfied and a `Coercion` becomes `coercions_preview`, which
/// `prepare` trusts; unchecked, a wrong-kind value reached both (P2).
fn refuse_wrong_kind(name: &Ident, req: &ResourceReq, key: &Key, value: &Value, registry: &crate::module_api::ModuleRegistry, out: &mut AdmissionResult) -> bool {
    if let Some(error) = super::coercion::reported_kind_error(registry, key, value) {
        out.violations.push(Violation {
            check: Namespace::parse("ezsdr.coercion").expect("a valid literal"),
            key: Some(key.clone()),
            requested: super::coercion::exact_request(Some(req), key),
            reason: format!("SB-6: {name}'s Provider applied {error}: {value}"),
        });
        return true;
    }
    false
}

/// Why a constraint on a key that is not coercible fails: what the bound node declares for the key (SB-7).
fn unsatisfied(cap: &CapabilityValue) -> String {
    let json = |value: &Scalar| serde_json::json!(value).to_string();
    match cap {
        CapabilityValue::One { value } => format!("SB-7: the one value there is, {}, does not satisfy it", json(value)),
        CapabilityValue::AnyOf { values } => format!("SB-7: the values there are, {}, do not satisfy it", values.iter().map(json).collect::<Vec<_>>().join(", ")),
        CapabilityValue::Range { min, max } => format!("SB-7: the values there are, {}..{}, do not satisfy it", json(min), json(max)),
    }
}

/// Matches a resource's constraints against the bound node's capabilities, offering
/// a coercible key to the Provider's `coerce` when the declared capability does not
/// satisfy it directly (SB-6, SB-7).
pub(super) fn match_constraints(name: &Ident, req: &ResourceReq, node: &Resource, provider: &dyn Provider, inputs: &CompileInputs<'_>, out: &mut AdmissionResult) -> Result<(), SpecError> {
    // The coercible keys the declared capability did not satisfy directly, collected
    // so that `coerce` is called once with the whole request (SB-7, SB-44).
    let mut to_coerce: Vec<Key> = Vec::new();
    for (key, constraint) in &req.requires {
        // SB-2 and SB-6 were checked structurally (`check_keys`), so a non-`ext.` key
        // has its declaration; an `ext.` key has none by construction (MA-34).
        let decl = if key.is_extension() { None } else { inputs.registry.key_decl(key) };
        let cap = node.capabilities.get(key);
        let direct = match cap {
            Some(cap) => satisfies(constraint, cap).map_err(|e| match e {
                SpecError::KeyShape { expected, found, .. } => SpecError::KeyShape { key: key.to_string(), expected, found },
                other => other,
            })?,
            // SB-6: an absent capability satisfies nothing, `Present` included —
            // `Present` asks whether the *capability* is declared.
            None => false,
        };
        if direct {
            continue;
        }
        // SB-7: a key that is not coercible fails immediately, without calling
        // `coerce`. An `ext.` key has no declaration, so it is not coercible either:
        // an Extension has nothing that says a Provider may reinterpret its value.
        if !decl.is_some_and(|d| d.coercible) {
            out.rejected.push(RejectedConstraint {
                resource: name.clone(),
                key: key.clone(),
                constraint: constraint.clone(),
                reason: match cap {
                    Some(cap) => unsatisfied(cap),
                    None => "SB-7: no capability of this key is declared and the key is not coercible".to_owned(),
                },
            });
            continue;
        }
        to_coerce.push(key.clone());
    }

    // SB-7: **one** call per bound node, with the resource's whole `requires` map.
    // Calling once per key with a single-key request made SB-44's "the same request"
    // unsatisfiable, because a fragment carries the whole map and a Provider replays
    // `coerce` over all of it — so for a Provider whose keys interact (rate times
    // decimation) the two answers differ legitimately and the Kernel's own check at
    // `prepare` could only be approximate. With one call it is exact, by MA-11's
    // determinism. The matcher still asks only what a value becomes; it never decides
    // the grid.
    // SB-7 (KA-5): **exactly once** per bound node, unless a non-coercible key has
    // already failed — including when every key was satisfied directly, because a
    // Provider may refuse a combination whose every value it declares (Vision §13
    // rule 1's PerformanceEnvelope).
    if out.rejected.iter().any(|r| r.resource == *name) {
        return Ok(());
    }
    let report = provider.coerce(&Requested { resource: node.id.clone(), constraints: req.requires.clone() }).map_err(|e| SpecError::Structural { reason: e.message })?;
    // SB-2 and SB-6: see `refuse_wrong_kind`. The wrong-kind coercion is refused and
    // **not previewed**: `prepare` compares a report's `effective` to that preview.
    let mut wrong_kind: BTreeSet<Key> = BTreeSet::new();
    for (key, value) in &report.applied {
        if refuse_wrong_kind(name, req, key, value, inputs.registry, out) {
            wrong_kind.insert(key.clone());
        }
    }
    for c in &report.coercions {
        // One violation per key: a key in both lists was already refused above.
        if wrong_kind.contains(&c.key) {
            continue;
        }
        if refuse_wrong_kind(name, req, &c.key, &c.applied, inputs.registry, out) {
            wrong_kind.insert(c.key.clone());
        }
    }
    // A key refused here is not previewed either: one violation, and no policy reads its coercion.
    let mut untold: BTreeSet<Key> = BTreeSet::new();
    // SB-44, MA-12: a value applied that does not meet the request is a change, and only a coercion with that value lists it.
    for (key, value) in &report.applied {
        let Some(constraint) = req.requires.get(key) else { continue };
        let told = wrong_kind.contains(key) || report.rejected.iter().any(|r| r.key == *key) || report.coercions.iter().any(|c| c.key == *key && c.applied == *value);
        // SB-6a: the tolerance is a coercible key's alone.
        let tolerant = inputs.registry.key_decl(key).is_some_and(|d| d.coercible);
        let met = matches!(constraint, Constraint::Present {}) || value.as_scalar().is_some_and(|v| satisfies_applied(constraint, v, tolerant).unwrap_or(false));
        if !told && !met {
            untold.insert(key.clone());
            let requested = super::coercion::exact_request(Some(req), key);
            out.violations.push(Violation {
                check: Namespace::parse("ezsdr.coercion").expect("a valid literal"),
                key: Some(key.clone()),
                requested,
                reason: format!("SB-44: {name}'s Provider applies {value} for {key} and reports no coercion to that value"),
            });
        }
    }
    for key in to_coerce {
        if report.applied.contains_key(&key) {
            continue;
        }
        out.rejected.push(RejectedConstraint { resource: name.clone(), key: key.clone(), constraint: req.requires[&key].clone(), reason: "SB-7: the Provider could not coerce it".to_owned() });
    }
    // SB-7 (KA-5): the Provider's own refusals. One per key, replacing a reason
    // recorded above; a key the request does not name is a malformed report.
    for refused in &report.rejected {
        if !req.requires.contains_key(&refused.key) {
            out.violations.push(Violation {
                check: Namespace::parse("ezsdr.coercion").expect("a valid literal"),
                key: Some(refused.key.clone()),
                requested: None,
                reason: format!("SB-7: {name}'s Provider refuses {}, which its request does not name", refused.key),
            });
            continue;
        }
        out.rejected.retain(|r| !(r.resource == *name && r.key == refused.key));
        out.rejected.push(RejectedConstraint { resource: name.clone(), key: refused.key.clone(), constraint: req.requires[&refused.key].clone(), reason: refused.reason.clone() });
    }
    // SB-44: a `Coercion` for a key the request does not name is a malformed report at
    // this stage for the same reason D42 made it one at `prepare` — nothing was
    // requested, so nothing was coerced. D42 guarded `prepare` only, and the same
    // report reaching `validate` entered `coercions_preview` unchecked: the SB-45/46
    // policy loop then fired that key's default for a key nobody asked about, and the
    // Manifest recorded a substitution of a value nobody requested.
    let (strays, previewed): (Vec<_>, Vec<_>) = report.coercions.into_iter().partition(|c| !req.requires.contains_key(&c.key));
    for stray in &strays {
        out.violations.push(Violation {
            check: Namespace::parse("ezsdr.coercion").expect("a valid literal"),
            key: Some(stray.key.clone()),
            requested: None,
            reason: format!(
                "SB-44: {name}'s Provider reports a coercion of {} ({} to {}), which its request does \
                 not name",
                stray.key, stray.requested, stray.applied
            ),
        });
    }
    // SB-44: a coercion whose `requested` is not the Spec's request for its key is a false report; it is refused and, like a stray, **not recorded**.
    let mut false_request: BTreeSet<Key> = BTreeSet::new();
    for c in previewed.iter().filter(|c| !wrong_kind.contains(&c.key) && !untold.contains(&c.key)) {
        let asked = super::coercion::exact_request(Some(req), &c.key);
        let whose = format!("{name}'s Provider");
        // SB-44, SB-6a: a coercion that changes nothing is refused like a false one: not recorded.
        if let Some(violation) = super::coercion::false_request(asked.clone(), c, &whose).or_else(|| super::coercion::no_change(inputs.registry, asked, c, &whose)) {
            out.violations.push(violation);
            false_request.insert(c.key.clone());
        }
    }
    // A stray is refused above and **not recorded**: `coercions_preview` reaches the
    // Manifest through `AdmissionResult` (SB-38), and leaving it there both recorded a
    // substitution of a value nobody requested and fired that key's own policy default
    // — the two harms the refusal exists to prevent.
    out.coercions_preview.extend(
        previewed
            .into_iter()
            .filter(|coercion| !wrong_kind.contains(&coercion.key) && !false_request.contains(&coercion.key) && !untold.contains(&coercion.key))
            .map(|coercion| PreviewedCoercion { resource: name.clone(), coercion }),
    );
    out.warnings.extend(report.warnings);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sb_07_a_refused_constraint_names_what_is_declared() {
        let (one, two) = (Scalar::from("a"), Scalar::from("b"));
        assert_eq!(unsatisfied(&CapabilityValue::One { value: one.clone() }), "SB-7: the one value there is, \"a\", does not satisfy it");
        assert_eq!(unsatisfied(&CapabilityValue::AnyOf { values: vec![one, two] }), "SB-7: the values there are, \"a\", \"b\", do not satisfy it");
        assert_eq!(unsatisfied(&CapabilityValue::Range { min: Scalar::from(1i64), max: Scalar::from(4i64) }), "SB-7: the values there are, 1..4, do not satisfy it");
    }
}
