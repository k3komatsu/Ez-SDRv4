//! The ExecutionPlan, its dependency order, PrepareReport and Island admission —
//! `03-spec-and-binding.md` SB-37…SB-46, `05-module-api.md` MA-22, MA-39…MA-41.

mod coercion;
mod compile;
mod graph;
mod islands;
mod links;
mod matching;
mod prepare;
mod validation;

pub(crate) use coercion::apply_coercion;
pub(crate) use validation::{Description, binding_description, not_registered, require_role};

// The compile pipeline is the Kernel's own: a runtime starts a Run, and the tests see its stages through the `testing` feature (OV-23).
#[cfg(feature = "testing")]
pub use {
    coercion::coercion_policy,
    compile::plan,
    graph::{arm_order, check_cycles},
    islands::{IslandContext, admit_islands},
    prepare::{PrepareError, check_effective_narrows, collect_prepare},
    validation::{CompileInputs, validate},
};
#[cfg(not(feature = "testing"))]
pub(crate) use {
    coercion::coercion_policy,
    compile::plan,
    islands::IslandContext,
    prepare::{PrepareError, collect_prepare},
    validation::{CompileInputs, validate},
};

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::hash::ContentHash;
use crate::module_api::{ExecutionClass, ModuleRef, Role};
use crate::spec::{Coercion, Ident, Key, SpecError, Value, Warning};
use crate::stream::DataLinkDecl;

/// What the runtime supplied under a slot's name (SB-22f): the only way a
/// runtime-supplied map is read, so nothing supplied under another name is (SB-22).
fn supplied<'m, V>(map: &'m BTreeMap<Ident, V>, name: &Ident, what: &str) -> Result<&'m V, SpecError> {
    map.get(name).ok_or_else(|| SpecError::Structural { reason: format!("SB-22f: no {what} for binding {name}") })
}

/// One unit of work handed to one Module at `prepare`, in dependency order (SB-39).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Fragment {
    /// The fragment's name (SB-1).
    pub id: Ident,
    /// Which exact Module version performs it: the one its binding resolves to (SB-22e, D78).
    pub instance: ModuleRef,
    /// In which role (MA-1).
    pub role: Role,
    /// What to do, by role (SB-39): a Provider fragment's `{ selector, requested }`, a
    /// Sink fragment's `OutputReq`, an Island fragment's `IslandDecl`, and an Authority
    /// fragment's `null` (SB-24).
    pub content: serde_json::Value,
}

/// What `plan(spec, binding)` produces (SB-39).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecutionPlan {
    /// The fragments, already in dependency order (SB-39).
    pub fragments: Vec<Fragment>,
    /// The DataLink declarations: the graph's links, then the output feeds, numbered
    /// on from them (SC-19, MA-27a, D75).
    pub links: Vec<DataLinkDecl>,
    /// The `ezsdr.arm_order` entries as written, `(before, after)`: each orders the whole
    /// instance of its first name before the whole instance of its second (SB-39).
    pub deps: Vec<(Ident, Ident)>,
    /// Which binding keeps time (SB-24).
    pub authority: Ident,
    /// Derived from the Authority's pacing; `ezsdr.time.class` is checked against it
    /// (MA-41, SB-39).
    pub class: ExecutionClass,
}

/// What one fragment's `prepare` returned (SB-41, MA-12). It names no fragment: the
/// Kernel files it under the fragment it invoked (SB-41).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareReport {
    /// The applied configuration. `effective` may narrow a declared capability and
    /// must not widen one (MA-12).
    #[serde(default)]
    pub effective: BTreeMap<Key, Value>,
    /// What the Provider changed; these must equal what `coerce` returned for the
    /// same request (MA-12, SB-44).
    #[serde(default)]
    pub coercions: Vec<Coercion>,
    /// Non-fatal notes (SB-41).
    #[serde(default)]
    pub warnings: Vec<Warning>,
    /// An Executor's own hash of each component it built, which the Manifest records
    /// when the Spec writes none (NX-3, KC-45).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub components: BTreeMap<Ident, ContentHash>,
}

impl PrepareReport {
    /// What was applied and what was changed, with no warning and no component hash (SB-41, MA-12).
    pub fn new(effective: BTreeMap<Key, Value>, coercions: Vec<Coercion>) -> Self {
        Self { effective, coercions, warnings: Vec::new(), components: BTreeMap::new() }
    }
}
