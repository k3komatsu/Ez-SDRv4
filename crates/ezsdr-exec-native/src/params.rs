//! A component's parameters as the Executor applies them (NX-11): each declared key has a default
//! and a timeline of updates; the key's declared update class says at which instant a lookup reads it.

use std::collections::BTreeMap;

use ezsdr_kernel::module_api::{ComponentDescriptor, ModuleError, UpdateClass};
use ezsdr_kernel::spec::{Ident, Value};
use ezsdr_kernel::time::{ClockRegistry, TimePoint};

use crate::instant::{Ordered, not_after};

/// One declared key: its class (`None` is fixed for the Run), its default and its updates. Updates are
/// never pruned (a Ceiling, KL-24).
pub(crate) struct Param {
    class: Option<UpdateClass>,
    default: Value,
    timeline: Ordered<Value>,
}

/// The parameters of one component, by key.
#[derive(Default)]
pub(crate) struct ParamTable(BTreeMap<String, Param>);

impl ParamTable {
    /// NX-11: a parameter declared `cold` or `hardware_timed` is refused, because this Executor
    /// applies neither (MA-24).
    pub(crate) fn new(descriptor: &ComponentDescriptor) -> Result<ParamTable, ModuleError> {
        let mut table = BTreeMap::new();
        for decl in &descriptor.params {
            if let Some(class @ (UpdateClass::Cold | UpdateClass::HardwareTimed)) = decl.update_class {
                let class = if class == UpdateClass::Cold { "cold" } else { "hardware_timed" };
                return Err(ModuleError::rejected(format!(
                    "NX-11: component {}'s parameter {} is declared {class}, and ezsdr.exec.native 1.0.0 applies block_boundary and atomic_realtime updates only",
                    descriptor.id, decl.key
                )));
            }
            table.insert(decl.key.as_str().to_owned(), Param { class: decl.update_class, default: decl.default.clone(), timeline: Ordered::default() });
        }
        Ok(ParamTable(table))
    }

    /// The parameter `key`; an undeclared key fails the step (NX-11).
    pub(crate) fn declared(&mut self, component: &Ident, key: &str) -> Result<&mut Param, ModuleError> {
        self.0.get_mut(key).ok_or_else(|| ModuleError::rejected(format!("NX-11: component {component} declares no parameter {key}")))
    }

    /// Records an update taking effect at `at`; an undeclared key fails the step (NX-11).
    pub(crate) fn update(&mut self, registry: &ClockRegistry, component: &Ident, key: &str, at: TimePoint, value: Value) -> Result<(), ModuleError> {
        self.declared(component, key)?.timeline.insert(registry, at, value)
    }
}

/// What a component reads its parameters through, for one `step` or `on_timer` call (NX-11).
pub struct Params<'a> {
    pub(crate) table: &'a ParamTable,
    pub(crate) registry: &'a ClockRegistry,
    pub(crate) until: TimePoint,
    pub(crate) component: &'a Ident,
}

impl<'a> Params<'a> {
    /// The value of `key`: for a `block_boundary` key, the one in effect at `t` (the first sample
    /// instant of the block being processed); for an `atomic_realtime` key, the one in effect at the
    /// call's `until`; a key with no class is fixed for the Run. An undeclared key, or a `t` in an
    /// unrelated clock domain, is an error (NX-11).
    pub fn value(&self, key: &str, t: TimePoint) -> Result<&'a Value, ModuleError> {
        let param = self.table.0.get(key).ok_or_else(|| ModuleError::rejected(format!("NX-11: component {} declares no parameter {key}", self.component)))?;
        let at = match param.class {
            None => return Ok(&param.default),
            Some(UpdateClass::BlockBoundary) => {
                // A `t` that cannot be ordered against the step's instant is an error even with an empty timeline.
                not_after(self.registry, t, self.until)?;
                t
            }
            Some(_) => self.until,
        };
        Ok(param.timeline.last_not_after(self.registry, at)?.unwrap_or(&param.default))
    }
}
