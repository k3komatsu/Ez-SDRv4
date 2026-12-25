//! The checks of an Action at admission (RS-17).

use std::collections::BTreeMap;

use crate::binding::{AdmissionCheckRegistry, CheckStage, Violation};
use crate::module_api::ModuleRegistry;
use crate::plan::{apply_coercion, coercion_policy};
use crate::spec::{Coercion, CoercionPolicy, Ident, Key, Namespace, SpecError, Value, Warning};

/// What `admit()` returns when it passes (RS-17).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Admitted {
    /// What was coerced (SB-44).
    pub coercions: Vec<Coercion>,
    /// Non-fatal notes (SB-46).
    pub warnings: Vec<Warning>,
}

/// The check set of RS-17 as admission uses it: the registered admission checks of
/// SB-30's third point and the coercion policy of SB-45, in that order.
///
/// Admission is its only caller outside tests, over one Action's key and value
/// (RS-16, RS-17): the coordinator builds the Run's one `Admitter` at the point of
/// admission. `validate()` and `prepare()` run the same registered checks and
/// coercion policy inside their own stage functions (SB-30) and construct no
/// `Admitter`. The parameter's declared update class is **not** here: it is
/// `ExperimentSpec::declared_class`, and the runtime refusal that reads it is KC-24's
/// step 5, which runs before this check set (pre-freeze item 3).
///
/// Rule: RS-16, RS-17.
pub struct Admitter<'a> {
    /// The registered checks (SB-29).
    pub checks: &'a AdmissionCheckRegistry,
    /// The profile's `environment`, whose sections the checks read (SB-26).
    pub environment: &'a BTreeMap<Namespace, serde_json::Value>,
    /// The Spec's `policies.coercion` overrides (SB-19).
    pub spec_coercion: &'a BTreeMap<Key, CoercionPolicy>,
    /// The registry, for each key's `KeyDecl` default (SB-45, MA-34).
    pub registry: &'a ModuleRegistry,
    /// Whether this is a Session, which warns rather than taking the Vocabulary's
    /// default (SB-45, re-review R16).
    pub is_session: bool,
}

impl Admitter<'_> {
    /// Runs the checks in RS-17's order. A non-empty violation list fails the
    /// stage, and nothing transmits until every check at every applicable stage has
    /// passed (SB-30, Vision invariant 42).
    ///
    /// Rule: RS-16, RS-17, SB-30, SB-45, SB-46.
    #[cfg(feature = "testing")]
    pub fn admit(
        &self,
        effective: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        coercions: &[Coercion],
        stage: CheckStage,
    ) -> Result<Admitted, Vec<Violation>> {
        self.admit_asked(effective, proposed, coercions, stage, None)
    }

    /// As [`admit`](Admitter::admit), for an Action whose own values are `asked` (KC-24 step 12): each registered check's violation then records as `requested` the Action's value for the key it names, and none for another key, whatever the check put there. `proposed` may hold the value after a Provider's coercion, which is not what the Action asked.
    ///
    /// Rule: KC-24, SB-30.
    pub fn admit_asked(
        &self,
        effective: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        coercions: &[Coercion],
        stage: CheckStage,
        asked: Option<&BTreeMap<Key, Value>>,
    ) -> Result<Admitted, Vec<Violation>> {
        // 1. the registered admission checks (SB-30)
        let mut violations = self.checks.run(self.environment, effective, proposed, stage);
        if let Some(asked) = asked {
            for violation in &mut violations {
                violation.requested = violation.key.as_ref().and_then(|key| asked.get(key)).cloned();
            }
        }
        if !violations.is_empty() {
            return Err(violations);
        }
        // 2. the coercion policy (SB-45, SB-46)
        let mut out = Admitted { coercions: coercions.to_vec(), warnings: Vec::new() };
        for c in coercions {
            let policy = coercion_policy(self.spec_coercion.get(&c.key).copied(), self.is_session, self.registry.key_decl(&c.key));
            match apply_coercion(policy, c) {
                Ok(None) => {}
                Ok(Some(w)) => out.warnings.push(w),
                Err(SpecError::CoercionRejected(c)) => {
                    return Err(vec![Violation {
                        check: Namespace::parse("ezsdr.coercion").expect("a valid literal"),
                        key: Some(c.key.clone()),
                        requested: Some(c.requested.clone()),
                        reason: format!("SB-46: coercion to {} rejected", c.applied),
                    }]);
                }
                Err(e) => {
                    return Err(vec![Violation {
                        check: Namespace::parse("ezsdr.coercion").expect("a valid literal"),
                        key: Some(c.key.clone()),
                        requested: Some(c.requested.clone()),
                        reason: e.to_string(),
                    }]);
                }
            }
        }
        Ok(out)
    }
}
