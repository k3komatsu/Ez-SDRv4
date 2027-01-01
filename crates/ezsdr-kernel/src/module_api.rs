//! Module API — `05-module-api.md` (rules `MA-n`).
//!
//! Three orthogonal axes: the **unit** (a Module: a crate or a process), the
//! **role** (Provider, Executor, Sink, Link, Authority) and the **deployment**
//! (in-process, the only one so far, so the descriptor names none). One Module may
//! hold several roles; a deployment is never a role (MA-1).
//!
//! The execution ABI is the Executor's: the Kernel defines no `work` or `process`
//! signature and never inspects `impl` beyond its identity (MA-21).

mod registry;
mod stepping;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::binding::Violation;
use crate::contract::{DataContractId, Port};
use crate::event::{Action, ActionId, EventSink, EventSource};
use crate::hash::ContentHash;
use crate::id::{ClockDomainId, IslandId, MemoryDomainId, ModuleId, ResourceId, RunId};
use crate::manifest::ArtifactRef;
use crate::plan::{Fragment, PrepareReport};
use crate::policy::EventKindDecl;
use crate::spec::{CapabilityValue, Coercion, Constraint, Ident, Key, KeyDecl, Namespace, Value, Warning};
use crate::stream::{BackPressure, DataLink, DataLinkDecl};
use crate::time::{ClockRelation, RelativeBudget, TimeAuthority, TimePoint};

#[cfg(feature = "testing")]
pub use stepping::{SteppedInstance, SteppedRef, step_until_quiescent};
#[cfg(not(feature = "testing"))]
pub(crate) use stepping::{SteppedInstance, SteppedRef, step_until_quiescent};

// ---------------------------------------------------------------- versions

/// A release-only version. Module and Vocabulary versions carry a minor and a patch;
/// documents do not, which is decision B7 of `03-spec-and-binding.md`.
///
/// Rule: MA-33, decision B7.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Version {
    /// Breaking changes.
    pub major: u32,
    /// Additive changes.
    pub minor: u32,
    /// Fixes.
    pub patch: u32,
}

impl Version {
    /// A version (MA-33).
    pub const fn new(major: u32, minor: u32, patch: u32) -> Version {
        Version { major, minor, patch }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The versions a document accepts, by the lowest one: `2.0.0` means 2.0.0 or later and below 3.0.0.
/// Below 1.0.0 the second number is fixed too: `0.1.0` means 0.1.0 or later and below 0.2.0 (MA-33).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct VersionReq(pub Version);

impl VersionReq {
    /// The caret rule: `^a.b.c` is satisfied by `x.y.z` when `a == x` and, for
    /// `a > 0`, `(y, z) >= (b, c)`; for `a == 0`, `y == b` and `z >= c`.
    ///
    /// Rule: MA-33.
    pub fn matches(self, v: Version) -> bool {
        let r = self.0;
        if r.major != v.major {
            return false;
        }
        if r.major > 0 { (v.minor, v.patch) >= (r.minor, r.patch) } else { v.minor == r.minor && v.patch >= r.patch }
    }
}

// ---------------------------------------------------------------- axes

/// The five roles. There is exactly one trait each and no shared lifecycle
/// supertrait: one trait forced onto radios and executors alike is what audit
/// Finding 22 rejects, and Link and Authority have no lifecycle at all.
///
/// Rule: MA-1, MA-2.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Implements a Resource Model.
    Provider,
    /// Implements a processing engine.
    Executor,
    /// Writes Artifacts.
    Sink,
    /// Implements a DataLink.
    Link,
    /// Implements the Time Authority.
    Authority,
}

impl Role {
    /// The stepping order's role rank: Provider before Executor before Sink (MA-30).
    pub fn step_rank(self) -> u8 {
        match self {
            Role::Provider => 0,
            Role::Executor => 1,
            Role::Sink => 2,
            Role::Link => 3,
            Role::Authority => 4,
        }
    }
}

// ---------------------------------------------------------------- class and fidelity

/// How a Time Authority paces its primary root; cross-checked against the derived
/// `ExecutionClass` by MA-41 (MA-29, TM-16a1).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum Pacing {
    /// Virtual time advances as fast as the model allows: the Simulation class.
    FreeRunning,
    /// Virtual time is paced against the wall clock: RealtimeEmulation, the class
    /// that exists to expose real deadlines (TM-16a1).
    WallPaced,
    /// A device timekeeper drives the Run: Hardware.
    Device,
}

/// What kind of Run this is, derived from the Authority's `Pacing` alone; a class that was
/// merely declared could lie. It says how the Run is paced, never how the RF is wired.
///
/// Rule: MA-41, RS-42. Vision §14.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionClass {
    /// Simulation Engine, free-running.
    Simulation,
    /// Simulation Engine, wall-paced.
    RealtimeEmulation,
    /// Device-paced. It says nothing about the wiring: a cable and an antenna read the same.
    Hardware,
}

impl ExecutionClass {
    /// MA-41's table.
    ///
    /// Rule: MA-41.
    pub fn derive(pacing: Pacing) -> ExecutionClass {
        match pacing {
            Pacing::FreeRunning => ExecutionClass::Simulation,
            Pacing::WallPaced => ExecutionClass::RealtimeEmulation,
            Pacing::Device => ExecutionClass::Hardware,
        }
    }

    /// `deterministic` may be claimed only for the Simulation class with a recorded
    /// seed; the other two are never deterministic (RS-42).
    pub fn may_claim_determinism(self) -> bool {
        self == ExecutionClass::Simulation
    }

    /// Hardware: the class whose Authority paces the Run by the device and
    /// whose Executors and Sinks the coordinator's one data thread steps (KC-2, KC-46).
    pub fn device_paced(self) -> bool {
        self == ExecutionClass::Hardware
    }
}

/// The value set MA-42 gives timing and continuity: `none < envelope <
/// hardware_quirk < real`. `real` is added to Vision §14's sets, which stop at
/// `hardware_quirk` and leave a Hardware Run with nothing to record although the
/// same section says every Run records the vector.
///
/// Rule: MA-42.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EnvelopeFidelity {
    /// Not modelled at all; an `ideal` Mock profile declares this (Vision §13).
    None,
    /// A declared envelope is enforced.
    Envelope,
    /// A specific hardware quirk is emulated.
    HardwareQuirk,
    /// The real device.
    Real,
}

/// `none < grid < real` (MA-42).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CoercionFidelity {
    /// Not modelled.
    None,
    /// A declared grid is applied.
    Grid,
    /// The real device.
    Real,
}

/// `none < impairment_model < real` (MA-42).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RfFidelity {
    /// Not modelled.
    None,
    /// An impairment model.
    ImpairmentModel,
    /// The real RF path.
    Real,
}

/// `none < model < real` (MA-42).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransportFidelity {
    /// Not modelled.
    None,
    /// A transport model.
    Model,
    /// The real transport.
    Real,
}

/// What a Run's models actually claim, per aspect. A Run's value per aspect is the
/// **weakest** over its bound Providers, so a Hardware Run with a best-effort
/// MockPeripheral records `timing: envelope`.
///
/// Rule: MA-42, RS-41. Vision §14.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Fidelity {
    /// How faithfully timing is modelled.
    pub timing: EnvelopeFidelity,
    /// How faithfully continuity and gaps are modelled.
    pub continuity: EnvelopeFidelity,
    /// How faithfully coercion is modelled.
    pub coercion: CoercionFidelity,
    /// How faithfully the RF path is modelled.
    pub rf: RfFidelity,
    /// How faithfully transport is modelled.
    pub transport: TransportFidelity,
}

impl Fidelity {
    /// Every aspect (MA-42).
    pub fn new(timing: EnvelopeFidelity, continuity: EnvelopeFidelity, coercion: CoercionFidelity, rf: RfFidelity, transport: TransportFidelity) -> Self {
        Self { timing, continuity, coercion, rf, transport }
    }

    /// Every aspect `none`, which is what an `ideal` Mock profile declares and what
    /// a Run with no Providers records (MA-42, RS-41).
    pub const NONE: Fidelity =
        Fidelity { timing: EnvelopeFidelity::None, continuity: EnvelopeFidelity::None, coercion: CoercionFidelity::None, rf: RfFidelity::None, transport: TransportFidelity::None };

    /// The weakest value per aspect, in that aspect's own order. A Run in which no
    /// Provider declares an aspect records `none` for it (MA-42, RS-41).
    pub fn weakest(declared: &[Fidelity]) -> Fidelity {
        declared.iter().fold(declared.first().copied().unwrap_or(Fidelity::NONE), |a, b| Fidelity {
            timing: a.timing.min(b.timing),
            continuity: a.continuity.min(b.continuity),
            coercion: a.coercion.min(b.coercion),
            rf: a.rf.min(b.rf),
            transport: a.transport.min(b.transport),
        })
    }
}

// ---------------------------------------------------------------- descriptors

/// How a parameter may be changed while a Run is live (Vision §27).
///
/// Rule: MA-24, RS-52.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum UpdateClass {
    /// The target stops the affected function, applies the value and, if the function was
    /// running, starts it again; a stream so restarted continues on a new SampleClock (UC-3,
    /// TM-13c). A Vocabulary may instead keep the value for the next start or refuse it (UC-3).
    Cold,
    /// Applied from the first block or sample boundary at or after the effective
    /// instant; no block mixes the old and new value (UC-4).
    BlockBoundary,
    /// Applied to every sample processed after the Action arrives, with no torn state
    /// (UC-5).
    AtomicRealtime,
    /// Applied by the device at exactly the effective instant, which must respect the
    /// device's command lead (UC-6).
    HardwareTimed,
}

/// One declared parameter of a component (MA-36).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParamDecl {
    /// Which parameter (SB-2).
    pub key: Key,
    /// Its schema, opaque to the Kernel (MA-36).
    pub schema: serde_json::Value,
    /// How it may be changed (MA-24, RS-52). `None` means **fixed for the Run**: no
    /// update is admitted for this key; a component's parameters are declared by the
    /// component that owns them (RS-52, MA-36).
    // Pre-freeze item 3 (owner, 2026-10-11): `None` is fixed for the Run, and the
    // absence is not a reason to consult a Vocabulary `KeyDecl` instead.
    #[serde(default)]
    pub update_class: Option<UpdateClass>,
    /// Its default value (MA-36).
    pub default: Value,
}

/// A component's timing declaration (MA-36).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentTiming {
    /// The processing budget. A descriptor never carries an `AbsoluteDeadline`:
    /// they are distinct types (TM-15) and distinct schema definitions (MA-37).
    pub budget: Option<RelativeBudget>,
}

/// What a component requires of its Executor. Requirements only: the placement
/// lives in the BindingProfile (MA-36, SB-25, re-review R21).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentRequires {
    /// The Executor kind, or `any`, which SB-1's `Namespace` grammar also spells (MA-36,
    /// MA-39).
    pub executor_kind: Namespace,
}

/// How a component's code is identified. The Kernel never inspects `impl` beyond
/// its identity (MA-21).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentImpl {
    /// The implementation kind; the Executor's `impl_kinds` must list it (MA-39).
    pub kind: Namespace,
    /// Its identity within that kind (MA-19b).
    pub id: String,
    /// Its content hash, which the Manifest records (RS-45, MA-37). Absent means the
    /// Executor's own, which its `prepare` reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<ContentHash>,
}

/// What a component declares about itself (MA-36). It may transform samples, emit
/// Actions (through `admit()`, MA-14a), or do both.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentDescriptor {
    /// The component's name inside its document (SB-1).
    pub id: Ident,
    /// Its ports (SC-1).
    pub ports: Vec<Port>,
    /// Its declared parameters (MA-24).
    #[serde(default)]
    pub params: Vec<ParamDecl>,
    /// Its timing declaration (MA-36).
    #[serde(default)]
    pub timing: ComponentTiming,
    /// What it requires of its Executor (MA-36).
    pub requires: ComponentRequires,
    /// How its code is identified (MA-21).
    #[serde(rename = "impl")]
    pub implementation: ComponentImpl,
}

impl ComponentDescriptor {
    /// Structural validation: unique port names, registered contract ids, update
    /// classes from the closed set. An `impl.hash` is optional (MA-19b).
    ///
    /// Rule: MA-37.
    pub fn validate(&self, contracts: &[DataContractId]) -> Result<(), ModuleError> {
        let reject = |message: String| ModuleError { kind: ModuleErrorKind::Rejected, message, detail: serde_json::Value::Null };
        let mut seen = BTreeSet::new();
        for p in &self.ports {
            if !seen.insert(&p.name) {
                return Err(reject(format!("MA-37: duplicate port name {:?}", p.name)));
            }
            if !contracts.contains(&p.contract) {
                return Err(reject(format!("MA-37: contract {} is not registered", p.contract)));
            }
        }
        // A parameter key declared twice in one component would leave whichever
        // `ParamDecl` a reader happens to find: the update class and the default would
        // silently be one of two (item 3). Two components may declare one key.
        let mut seen_params = BTreeSet::new();
        for p in &self.params {
            if !seen_params.insert(&p.key) {
                return Err(reject(format!("MA-37: duplicate parameter key {:?}", p.key)));
            }
        }
        // MA-37's "update classes from the closed set" is enforced by the type: `UpdateClass`
        // is a closed enum, and a written `ContentHash` only exists parsed, so both arrive as a
        // deserialisation refusal at the JSON boundary, which is where a non-Rust producer sends them.
        // A positive budget is `RelativeBudget`'s own rule (TM-15).
        Ok(())
    }
}

/// One node of a Provider's composite resource tree: a device with channels,
/// streams, a timekeeper, GPIO banks and sensors beneath it, each with its own
/// `ResourceId` and its own declared capabilities.
///
/// Rule: MA-10, SB-33.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    /// This node's address in the tree (SB-3).
    pub id: ResourceId,
    /// What kind of node it is; a Spec resource's `kind` must match (SB-34).
    pub kind: Namespace,
    /// What it declares it can do (SB-6).
    #[serde(default)]
    pub capabilities: BTreeMap<Key, CapabilityValue>,
    /// Its sub-resources (SB-33).
    #[serde(default)]
    pub children: Vec<Resource>,
    /// The Ports this node carries, for a node that is a stream endpoint. A Spec
    /// links a component to a bound resource through one of these, which is how
    /// Vision §7's `PHY component -> SampleStream -> Radio Port` is expressible;
    /// without them `PortRef.component` could name a resource but no contract
    /// could be checked against it (MA-10, SB-15, SC-1, SC-3).
    #[serde(default)]
    pub ports: Vec<crate::contract::Port>,
    /// The memory domains this node can produce or consume on its ports (MA-10,
    /// MA-39). A node with ports declares at least one; a portless node may omit it.
    #[serde(default)]
    pub memory_domains: Vec<MemoryDomainId>,
    /// Whether more than one Spec resource may bind to this node. Default `false`:
    /// a channel or a stream is exclusive, while Vision §8's GPIO banks "may share
    /// the timekeeper" of §39, so which is which is the Provider's declaration and
    /// never the Kernel's knowledge (MA-10, SB-34, OV-21).
    #[serde(default)]
    pub shareable: bool,
}

impl Resource {
    /// A node that declares nothing: no capability, child, Port or memory domain, and exclusive (MA-10).
    pub fn new(id: ResourceId, kind: Namespace) -> Self {
        Self { id, kind, capabilities: BTreeMap::new(), children: Vec::new(), ports: Vec::new(), memory_domains: Vec::new(), shareable: false }
    }

    /// This node and every node beneath it, depth first (SB-33, SB-34).
    pub fn walk(&self) -> Vec<&Resource> {
        self.walk_iter().collect()
    }

    /// Lazily walks this tree depth first without allocating a `Vec` per subtree.
    pub(crate) fn walk_iter(&self) -> impl Iterator<Item = &Resource> + '_ {
        let mut pending = vec![self];
        std::iter::from_fn(move || {
            let node = pending.pop()?;
            pending.extend(node.children.iter().rev());
            Some(node)
        })
    }
}

/// One bound Provider instance (MA-10).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderInstance {
    /// The instance's root resource id (SB-3).
    pub id: ResourceId,
    /// Which Module and version supplies it (MA-31).
    pub module: ModuleRef,
    /// The declared profile, when it has one (SB-22, Vision §33).
    pub profile: Option<ProfileRef>,
    /// The composite resource tree (MA-10, SB-33).
    pub tree: Resource,
    /// What this instance's models claim (MA-42).
    pub fidelity: Fidelity,
    /// Whether the coordinator steps it (MA-15, MA-30).
    pub driving: Driving,
    /// The least lead this instance needs from the coordinator's dispatch of a timed
    /// Action to that Action's instant, the time the instance takes to receive it
    /// included, in `host.monotonic`; absent means zero. A Provider that is not
    /// stepped states the delivery allowance this includes. The only envelope value
    /// the Kernel reads (MA-10, RS-19).
    #[serde(default)]
    pub min_command_lead: Option<crate::time::Duration>,
    /// Namespaced Manifest content (RS-38, RS-39).
    #[serde(default)]
    pub sections: BTreeMap<Namespace, serde_json::Value>,
}

impl ProviderInstance {
    /// The required members; `sections` is empty (MA-10).
    pub fn new(id: ResourceId, module: ModuleRef, profile: Option<ProfileRef>, tree: Resource, fidelity: Fidelity, driving: Driving, min_command_lead: Option<crate::time::Duration>) -> Self {
        Self { id, module, profile, tree, fidelity, driving, min_command_lead, sections: BTreeMap::new() }
    }
}

/// A Module by id and version (MA-31).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModuleRef {
    /// The Module (SB-1, MA-31).
    pub id: ModuleId,
    /// Its version (MA-33).
    pub version: Version,
}

/// A Module a document names: an id and, when written, the versions it accepts.
/// The Manifest's `modules` states the exact Module that ran.
///
/// Rule: SB-22e, MA-33.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModuleReq {
    /// The Module (SB-1, MA-31).
    pub id: ModuleId,
    /// The versions accepted; left out, the installed one is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<VersionReq>,
}

impl From<ModuleRef> for ModuleReq {
    fn from(module: ModuleRef) -> ModuleReq {
        ModuleReq { id: module.id, version: Some(VersionReq(module.version)) }
    }
}

/// The one of `same`, all of one name, whose version satisfies `version`; an omitted requirement is satisfied by any. The refusal
/// reads after the name of what asked: none satisfies it, or more than one does, and Ez-SDR never chooses.
fn one_of<T: Ord + Clone>(state: &str, asked: &str, version: Option<VersionReq>, mut same: Vec<&T>, at: impl Fn(&T) -> Version) -> Result<T, String> {
    same.sort();
    let fit: Vec<&T> = same.iter().copied().filter(|one| version.is_none_or(|req| req.matches(at(one)))).collect();
    if let [one] = fit[..] {
        return Ok(one.clone());
    }
    let needs = match version {
        Some(req) => format!("needs {asked} ^{}", req.0),
        None => format!("needs {asked}"),
    };
    let listed = |of: &[&T]| if of.is_empty() { "none".to_owned() } else { of.iter().map(|one| at(one).to_string()).collect::<Vec<_>>().join(", ") };
    Err(if fit.is_empty() { format!("{needs}; {state}: {}", listed(&same)) } else { format!("{needs}; more than one {state} version satisfies it: {}", listed(&fit)) })
}

impl ModuleReq {
    /// The one Module of `registered` that satisfies this requirement (SB-22e).
    pub fn resolve<'a>(&self, registered: impl IntoIterator<Item = &'a ModuleRef>) -> Result<ModuleRef, String> {
        one_of("registered", self.id.as_str(), self.version, registered.into_iter().filter(|m| m.id == self.id).collect(), |m| m.version)
    }

    /// [`resolve`](ModuleReq::resolve) for a Module's own factory, whose refusal of another Module says which one it is.
    pub fn resolve_own(&self, own: &ModuleRef) -> Result<ModuleRef, String> {
        if self.id != own.id {
            return Err(format!("needs {}; this Module is {} {}", self.id, own.id, own.version));
        }
        self.resolve([own])
    }
}

/// Whether `descriptor` is the exact Module version `module` names (SB-22, D78).
pub(crate) fn is_module(descriptor: &ModuleDescriptor, module: &ModuleRef) -> bool {
    descriptor.id == module.id && descriptor.version == module.version
}

/// A declared profile, by name and version. Vision §59 bumps a Mock profile's
/// version on measurement.
///
/// Rule: SB-22, MA-33 (decision B7).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileRef {
    /// The profile's name.
    pub name: String,
    /// Its version.
    pub version: Version,
}

/// A profile a binding names: a name and, when written, the versions it accepts.
/// The Manifest's `modules` states the exact profile that ran.
///
/// Rule: SB-22, MA-33.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileReq {
    /// The profile's name.
    pub name: String,
    /// The versions accepted; left out, the one the Module has is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<VersionReq>,
}

impl From<ProfileRef> for ProfileReq {
    fn from(profile: ProfileRef) -> ProfileReq {
        ProfileReq { name: profile.name, version: Some(VersionReq(profile.version)) }
    }
}

impl std::fmt::Display for ProfileReq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.version {
            Some(req) => write!(f, "{} ^{}", self.name, req.0),
            None => f.write_str(&self.name),
        }
    }
}

impl ProfileReq {
    /// The one profile of `offered` that satisfies this requirement, by [`ModuleReq::resolve`]'s rule (SB-22).
    pub fn resolve<'a>(&self, offered: impl IntoIterator<Item = &'a ProfileRef>) -> Result<ProfileRef, String> {
        let (same, others): (Vec<_>, Vec<_>) = offered.into_iter().partition(|p| p.name == self.name);
        if same.is_empty() && !others.is_empty() {
            return Err(format!("no profile is named {}; available: {}", self.name, others.iter().map(|p| format!("{} {}", p.name, p.version)).collect::<Vec<_>>().join(", ")));
        }
        one_of("available", &format!("profile {}", self.name), self.version, same, |p| p.version)
    }

    /// Whether `profile` is what this names (MA-33).
    pub fn admits(&self, profile: &ProfileRef) -> bool {
        self.name == profile.name && self.version.is_none_or(|req| req.matches(profile.version))
    }
}

/// Whether the coordinator steps this instance (MA-15, MA-30).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Driving {
    /// True for a model the coordinator drives; a hardware Provider never receives
    /// a `step` (MA-15).
    pub stepped: bool,
}

/// What a Provider was asked for; the input to `coerce` and the same input
/// `prepare` sees (SB-7, MA-11).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Requested {
    /// Which node of the tree (SB-34).
    pub resource: ResourceId,
    /// What was asked of it (SB-5).
    pub constraints: BTreeMap<Key, Constraint>,
}

/// A constraint the Provider refused outright (MA-11).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RejectedRequest {
    /// The key.
    pub key: Key,
    /// What was asked.
    pub requested: Constraint,
    /// Why, uninterpreted by the Kernel.
    pub reason: String,
}

/// What `coerce` returns. It is pure, deterministic and requires no hardware, which
/// is what makes `validate()` a true dry run (MA-11, Vision §52).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoerceReport {
    /// What the Provider would apply (SB-44).
    #[serde(default)]
    pub applied: BTreeMap<Key, Value>,
    /// What it would change, and why (SB-44).
    #[serde(default)]
    pub coercions: Vec<Coercion>,
    /// Non-fatal notes (SB-38).
    #[serde(default)]
    pub warnings: Vec<Warning>,
    /// What it refuses outright (MA-11).
    #[serde(default)]
    pub rejected: Vec<RejectedRequest>,
}

/// What an Executor declares. Admission reads `kind`, `memory_domains` and
/// `impl_kinds`, and `plan()` compares `module` with the binding; everything else is
/// opaque (MA-18, D82).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecutorDescriptor {
    /// The exact Module version this instance is; `plan()` refuses one that differs
    /// from the one its binding resolves to (SB-22, MA-38, D82).
    pub module: ModuleRef,
    /// The Executor kind a component's `requires.executor_kind` names (MA-39).
    pub kind: Namespace,
    /// The memory domains it can reach (MA-39).
    pub memory_domains: Vec<MemoryDomainId>,
    /// The implementation kinds it can load (MA-39).
    pub impl_kinds: Vec<Namespace>,
    /// Opaque to the Kernel (MA-18).
    #[serde(default)]
    pub capabilities: BTreeMap<Key, CapabilityValue>,
}

impl ExecutorDescriptor {
    /// The required members; `capabilities` is empty (MA-18).
    pub fn new(module: ModuleRef, kind: Namespace, memory_domains: Vec<MemoryDomainId>, impl_kinds: Vec<Namespace>) -> Self {
        Self { module, kind, memory_domains, impl_kinds, capabilities: BTreeMap::new() }
    }
}

/// What a Sink declares (MA-25).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SinkDescriptor {
    /// The exact Module version this instance is; `validate()` refuses one that
    /// differs from the one its binding resolves to (SB-22, MA-25, D82).
    pub module: ModuleRef,
    /// The Sink kind (MA-25).
    pub kind: Namespace,
    /// The memory domains it can read a block from; a feed whose producer is placed
    /// elsewhere, or in the same domain, needs a selected Link that `connects` that ordered pair (MA-25, MA-39, D81).
    pub memory_domains: Vec<MemoryDomainId>,
    /// The contracts it consumes (SC-3).
    pub contracts: Vec<DataContractId>,
    /// The artifact kinds it writes (RS-44).
    pub artifact_kinds: Vec<Namespace>,
}

impl SinkDescriptor {
    /// Every member (MA-25).
    pub fn new(module: ModuleRef, kind: Namespace, memory_domains: Vec<MemoryDomainId>, contracts: Vec<DataContractId>, artifact_kinds: Vec<Namespace>) -> Self {
        Self { module, kind, memory_domains, contracts, artifact_kinds }
    }
}

/// What a Link declares. `connects` is the input to the memory-domain reachability
/// check of MA-39, and `policies` to the selection check of SB-25; `cross_process:
/// true` is refused in v4.0 (MA-28). The Kernel never plans a transfer (SB-40).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkDescriptor {
    /// The exact Module version this descriptor is; registration files it under this
    /// `module`, so MA-27a's equality check covers the version (MA-28, D82).
    pub module: ModuleRef,
    /// The Link kind (MA-27).
    pub kind: Namespace,
    /// The ordered `(producer, consumer)` memory-domain pairs it carries; an equal pair is declared like any other (MA-39).
    pub connects: Vec<(MemoryDomainId, MemoryDomainId)>,
    /// The policies it implements (SC-19, MA-28).
    pub policies: Vec<BackPressure>,
    /// Whether it crosses a process boundary (MA-28).
    pub cross_process: bool,
}

impl LinkDescriptor {
    /// Every member (MA-28).
    pub fn new(module: ModuleRef, kind: Namespace, connects: Vec<(MemoryDomainId, MemoryDomainId)>, policies: Vec<BackPressure>, cross_process: bool) -> Self {
        Self { module, kind, connects, policies, cross_process }
    }
}

/// What an Authority declares (MA-29).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthorityDescriptor {
    /// The exact Module version this Authority is, which admission compares with the
    /// one its binding resolves to, so the plan and Manifest name the version that
    /// picked the ExecutionClass (SB-22f, D98).
    pub module: ModuleRef,
    /// The domains it advances: its primary root, `host.monotonic`, and for a
    /// simulation Authority every root it simulates. The `TimeAuthority` it provides
    /// governs the derived domains of each of those roots (TM-16a, MA-29).
    pub governs: Vec<ClockDomainId>,
    /// How it paces its primary root; MA-41 cross-checks it (MA-29).
    pub pacing: Pacing,
}

impl AuthorityDescriptor {
    /// Every member (MA-29).
    pub fn new(module: ModuleRef, governs: Vec<ClockDomainId>, pacing: Pacing) -> Self {
        Self { module, governs, pacing }
    }
}

/// What a Module ships (MA-31).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModuleDescriptor {
    /// The Module (SB-1, MA-31).
    pub id: ModuleId,
    /// Its version (MA-33).
    pub version: Version,
    /// The Kernel API it was built against; a differing major is refused (MA-32).
    pub kernel_api: Version,
    /// The roles it holds; they must match the factories it registers (MA-31).
    pub roles: Vec<Role>,
    /// The Vocabularies it speaks (MA-32, MA-34).
    #[serde(default)]
    pub vocabularies: Vec<VocabularyRequirement>,
    /// Its code's content hash, which the Manifest records (RS-45).
    pub impl_hash: Option<ContentHash>,
}

impl ModuleDescriptor {
    /// A Module built against this [`KERNEL_API`], with no `impl_hash` (MA-31, MA-32).
    pub fn new(module: ModuleRef, roles: Vec<Role>, vocabularies: Vec<VocabularyRequirement>) -> Self {
        Self { id: module.id, version: module.version, kernel_api: KERNEL_API, roles, vocabularies, impl_hash: None }
    }
}

/// A Vocabulary a Module declares, with its caret requirement (MA-32).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VocabularyRequirement {
    /// The Vocabulary's namespace, which is also its key prefix (MA-34).
    pub id: Namespace,
    /// What versions satisfy it (MA-33).
    pub req: VersionReq,
}

/// How a Vocabulary's Session verb compiles to Kernel Actions (RS-13a, RS-14).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerbDecl {
    /// The verb (RS-13a).
    pub verb: Ident,
    /// What it compiles to; the Kernel dispatches on this and interprets nothing
    /// else (RS-14).
    pub compiles_to: CompileRule,
}

impl VerbDecl {
    /// Every member (RS-13a).
    pub fn new(verb: Ident, compiles_to: CompileRule) -> Self {
        Self { verb, compiles_to }
    }
}

/// The compilations a Vocabulary may declare for its verbs (RS-14).
#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CompileRule {
    /// To a `TxBurst`, as `radio.start_repeat` does (RS-14, SC-26).
    TxBurst {
        /// Whether the waveform repeats (SC-26).
        repeat: bool,
        /// What the burst does when its lead is short (SC-27, RS-51). Declared here
        /// rather than defaulted in `compile`, because which of the two a verb means
        /// is the Vocabulary's decision and the Kernel learns no Vocabulary word
        /// (OV-21). A Vocabulary wanting both behaviours declares two verbs.
        late_policy: crate::stream::LatePolicy,
    },
    /// To a `Command` carrying the namespace and the verb (RS-14).
    Command {},
}

/// What the Kernel is obliged to enforce on a Vocabulary's behalf but never
/// interprets: its key declarations, its event kinds with their defaults, its
/// Session verbs and how each compiles, and its admission checks. Each of those
/// four is a place where an earlier draft had put Vocabulary content in the Kernel.
///
/// Rule: MA-35.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VocabularyDescriptor {
    /// The Vocabulary (MA-34).
    pub id: Namespace,
    /// Its version (MA-33).
    pub version: Version,
    /// The key prefix it owns (MA-34).
    pub prefix: Namespace,
    /// Its key declarations (SB-2).
    #[serde(default)]
    pub keys: Vec<KeyDecl>,
    /// Its event kinds with their defaults and severities (RS-27, RS-28).
    #[serde(default)]
    pub event_kinds: Vec<EventKindDecl>,
    /// Its Session verbs and how each compiles (RS-13a).
    #[serde(default)]
    pub verbs: Vec<VerbDecl>,
    /// The environment sections it checks (SB-29).
    #[serde(default)]
    pub checks: Vec<Namespace>,
}

impl VocabularyDescriptor {
    /// A Vocabulary whose `prefix` is its `id`, with no key and no verb. Silence about `checks` claims that no environment section is checked, and a Vocabulary that owns another prefix sets `prefix` (MA-34, MA-35).
    pub fn new(id: Namespace, version: Version, event_kinds: Vec<EventKindDecl>) -> Self {
        Self { prefix: id.clone(), id, version, keys: Vec::new(), event_kinds, verbs: Vec::new(), checks: Vec::new() }
    }
}

/// Where a component runs (SB-25).
// SB-25a, which put the Sink's Module in this struct, is withdrawn: an output is bound
// rather than placed (D17, D18). Kept out of the doc comment because that text is the
// schema's `description`, which changes only with a `SCHEMA_CHANGELOG.md` entry
// (OV-10, OV-12).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentPlacement {
    /// The component (SB-25).
    pub component: Ident,
    /// Which memory domain (MA-39).
    pub memory_domain: MemoryDomainId,
}

/// An Island declaration: an Executor instance, the components placed on it, and
/// its optional affinity and real-time policy. Where it lives and
/// the requirement that every component be placed exactly once are SB-9 and SB-25.
///
/// Rule: MA-38.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IslandDecl {
    /// The Island (MA-27).
    pub id: IslandId,
    /// The Executor instance that runs it (MA-38).
    pub executor: Ident,
    /// The components placed on it, each with its memory domain (MA-38).
    pub components: Vec<ComponentPlacement>,
    /// CPU affinity, when declared (MA-38).
    pub affinity: Option<Vec<u32>>,
    /// Real-time scheduling policy, when declared; MA-39 then requires a budget on
    /// every component (MA-38).
    pub rt_policy: Option<RtPolicy>,
}

/// A real-time scheduling policy (MA-38).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RtPolicy {
    /// The scheduler name, uninterpreted by the Kernel.
    pub sched: String,
    /// The priority within it.
    pub priority: i32,
}

// ---------------------------------------------------------------- errors and handles

/// The five error kinds a Module may report. A fault crosses the boundary only as a
/// `ModuleError`: no panic crosses a trait boundary, and a foreign exception is
/// translated to a status (Vision §35).
///
/// Rule: MA-9.
///
/// A minor that adds a kind states how it is routed; a consumer that does not know a kind treats it as an ordinary failure, and only `DeviceLost` reaches the
/// `DeviceLost` policy (OV-12c).
#[non_exhaustive]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum ModuleErrorKind {
    /// The request was well formed and refused.
    Rejected,
    /// The Module does not implement this at all (MA-9).
    Unsupported,
    /// The call did not finish inside `PrepareContext.host_budget` (MA-8).
    Timeout,
    /// The device is gone; spec 04's Policy maps this to `abort` (MA-9, RS-27).
    DeviceLost,
    /// Anything else.
    Internal,
}

/// How a fault crosses a Module boundary (MA-9).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModuleError {
    /// Which kind (MA-9).
    pub kind: ModuleErrorKind,
    /// What happened, uninterpreted by the Kernel.
    pub message: String,
    /// Structured detail, uninterpreted by the Kernel.
    pub detail: serde_json::Value,
}

impl ModuleError {
    /// A `Rejected` error naming the rule it failed (MA-40).
    pub fn rejected(message: impl Into<String>) -> ModuleError {
        ModuleError { kind: ModuleErrorKind::Rejected, message: message.into(), detail: serde_json::Value::Null }
    }
}

impl fmt::Display for ModuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for ModuleError {}

/// What one `step` did. `progressed` is true exactly when the instance consumed an
/// input, produced an output or pushed an Action (MA-20).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepOutcome {
    /// Whether anything moved (MA-20, MA-30).
    pub progressed: bool,
}

/// What a Sink's `stop` leaves: every artifact it finished and, beside them, why the stop
/// itself failed, if it did. A failure takes no finished artifact from the Manifest (MA-26).
#[must_use]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StopOutcome {
    /// The finished artifacts, `partial` ones included (RS-44).
    pub artifacts: Vec<ArtifactRef>,
    /// Why the stop failed (KC-41); absent when it did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<ModuleError>,
}

/// One attached end of a declared link, handed over at `prepare` (SC-19, MA-27).
/// Non-exhaustive, so an event queue's end, with its handle, can join it without
/// breaking a Module's match (MA-28).
#[non_exhaustive]
#[derive(Clone)]
pub enum Endpoint {
    /// The consuming end of a stream link.
    StreamIn(Arc<dyn DataLink>),
    /// The producing end of a stream link.
    StreamOut(Arc<dyn DataLink>),
}

/// A link end bound to one of the component's ports (MA-27). Non-exhaustive, so a
/// field can join it without breaking a Module.
#[non_exhaustive]
#[derive(Clone)]
pub struct AttachedPort {
    /// Which component or resource the port belongs to (MA-27, KA-15).
    pub component: Ident,
    /// Which port (SC-1).
    pub port: Ident,
    /// Its end of the link (MA-27).
    pub endpoint: Endpoint,
}

impl AttachedPort {
    /// A link end, as the Kernel attaches one; for a Module's own tests (MA-27).
    #[cfg(feature = "testing")]
    pub fn new(component: Ident, port: Ident, endpoint: Endpoint) -> AttachedPort {
        AttachedPort { component, port, endpoint }
    }
}

/// The bytes of a waveform a component generated, in the target stream's cf32 layout (RM-13),
/// behind a cheap `Clone` that shares them and their hash. Its representation is private, so
/// pooled storage can come later without a signature change. Equal by bytes (pointer first);
/// `Debug` prints the length only, never the bytes nor an address.
///
/// Rule: RS-44b, RS-44c, MA-14a.
#[derive(Clone)]
pub struct GeneratedWaveform(Arc<GeneratedBytes>);

struct GeneratedBytes {
    bytes: Arc<[u8]>,
    hash: std::sync::OnceLock<ContentHash>,
    #[cfg(feature = "testing")]
    computations: std::sync::atomic::AtomicU64,
}

impl GeneratedWaveform {
    /// A waveform of these bytes (RS-44b).
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> GeneratedWaveform {
        GeneratedWaveform(Arc::new(GeneratedBytes {
            bytes: bytes.into(),
            hash: std::sync::OnceLock::new(),
            #[cfg(feature = "testing")]
            computations: std::sync::atomic::AtomicU64::new(0),
        }))
    }

    /// The bytes (RS-44b).
    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.0.bytes
    }

    /// The length of the bytes (RS-44b).
    pub fn len(&self) -> usize {
        self.0.bytes.len()
    }

    /// Whether there are no bytes (RS-44b).
    pub fn is_empty(&self) -> bool {
        self.0.bytes.is_empty()
    }

    /// The hash of the bytes, computed at most once across every clone (RS-44c).
    pub fn hash(&self) -> &ContentHash {
        self.0.hash.get_or_init(|| {
            #[cfg(feature = "testing")]
            self.0.computations.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            ContentHash::of_bytes(&self.0.bytes)
        })
    }

    /// Whether both handles share one allocation (RS-44c).
    pub fn ptr_eq(&self, other: &GeneratedWaveform) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The reference to put in the `TxBurst`: its size, and no hash, which the Kernel writes (RS-44b).
    pub fn reference(&self) -> crate::event::WaveformRef {
        crate::event::WaveformRef::Generated { size_bytes: self.0.bytes.len() as u64, hash: None }
    }

    /// How many times the hash was computed, for a test of RS-44c's "at most once".
    #[cfg(feature = "testing")]
    pub fn hash_computations(&self) -> u64 {
        self.0.computations.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl PartialEq for GeneratedWaveform {
    fn eq(&self, other: &GeneratedWaveform) -> bool {
        self.ptr_eq(other) || self.0.bytes == other.0.bytes
    }
}

impl Eq for GeneratedWaveform {}

impl fmt::Debug for GeneratedWaveform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "GeneratedWaveform {{ len: {} }}", self.len())
    }
}

/// Where the Run's kept waveforms go (RS-44d): the runtime's keeper, which the Assembly carries. The Kernel
/// decides what is kept (dedup, the caps, the first failure) and hands each accepted waveform over with
/// `offer`; the keeper writes it as a complete file and answers on the [`KeptWaveform`]. `offer` is called
/// with no lock of the Kernel held and returns at once: it queues the waveform, as a thread's channel does.
///
/// Rule: RS-44d, KC-4.
pub trait WaveformKeeper: Send + Sync {
    /// Takes one waveform the Run keeps; the keeper answers it with `written` or `failed`, here or later, from any thread (RS-44d).
    fn offer(&self, kept: KeptWaveform);
}

/// One waveform the Kernel accepted for keeping, and the one way to answer for it (RS-44d). Dropping it with
/// neither answer is a failed write, so a keeper that loses it cannot leave the Run waiting.
///
/// Rule: RS-44d.
pub struct KeptWaveform {
    waveform: GeneratedWaveform,
    answers: Option<Arc<dyn KeepAnswers>>,
}

/// What the Kernel's keep record does with an answer (RS-44d); crate-private so only the Kernel's record answers.
pub(crate) trait KeepAnswers: Send + Sync {
    fn written(&self, hash: &ContentHash, uri: String) -> bool;
    fn failed(&self, hash: &ContentHash, reason: String);
}

impl KeptWaveform {
    pub(crate) fn new(waveform: GeneratedWaveform, answers: Arc<dyn KeepAnswers>) -> KeptWaveform {
        KeptWaveform { waveform, answers: Some(answers) }
    }

    /// The bytes to write, in the target stream's cf32 layout (RS-44d).
    pub fn bytes(&self) -> &[u8] {
        self.waveform.bytes()
    }

    /// The bytes' content hash (RS-44d).
    pub fn hash(&self) -> &ContentHash {
        self.waveform.hash()
    }

    /// Answers that the complete file is at `uri`. `false` means the Run's Manifest was already assembled without it: the keeper removes the file (RS-44d).
    pub fn written(mut self, uri: impl Into<String>) -> bool {
        self.answers.take().is_some_and(|answers| answers.written(self.waveform.hash(), uri.into()))
    }

    /// Answers that the file could not be written. The first failure of a Run stops its keeping (RS-44d).
    pub fn failed(mut self, reason: impl Into<String>) {
        if let Some(answers) = self.answers.take() {
            answers.failed(self.waveform.hash(), reason.into());
        }
    }
}

impl Drop for KeptWaveform {
    fn drop(&mut self) {
        if let Some(answers) = self.answers.take() {
            answers.failed(self.waveform.hash(), "the keeper dropped the waveform without an answer".to_owned());
        }
    }
}

impl fmt::Debug for KeptWaveform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeptWaveform {{ len: {} }}", self.waveform.len())
    }
}

/// One admitted Action as its Module receives it (MA-14). Non-exhaustive, so a field
/// can join it without breaking a Module.
#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Dispatched {
    /// The id the Kernel gave it at dispatch, which an event answering it carries
    /// (KC-24, MA-14).
    pub id: ActionId,
    /// The Action, with its authored target (KC-23).
    pub action: Action,
    /// The node a `{resource}` target was resolved to, which is what a Provider
    /// matches on; absent for any other target (KC-23).
    pub node: Option<ResourceId>,
    /// Whether the Kernel chose the Action's instant because its Session action had no
    /// `at` (RS-19). A Vocabulary decides what the mark means; a radio burst reads it in RM-15.
    pub untimed: bool,
    /// The bytes of a `TxBurst` whose waveform is `generated`, outside the document: a JSON
    /// round trip drops them (MA-14, RS-44b). `Some` exactly for such a burst.
    #[serde(skip)]
    #[schemars(skip)]
    pub waveform: Option<GeneratedWaveform>,
}

impl Dispatched {
    /// An Action as the Kernel dispatches one; for a Module's own tests (MA-14).
    #[cfg(feature = "testing")]
    pub fn new(id: ActionId, action: Action, node: Option<ResourceId>) -> Dispatched {
        Dispatched { id, action, node, untimed: false, waveform: None }
    }

    /// An untimed Action as the Kernel dispatches one (RS-19); for a Module's own tests (MA-14).
    #[cfg(feature = "testing")]
    pub fn new_untimed(id: ActionId, action: Action, node: Option<ResourceId>) -> Dispatched {
        Dispatched { id, action, node, untimed: true, waveform: None }
    }

    /// This dispatch carrying the bytes of its generated waveform, as the Kernel hands them (MA-14, RS-44b); for a Provider's own tests.
    #[cfg(feature = "testing")]
    pub fn with_waveform(mut self, waveform: GeneratedWaveform) -> Dispatched {
        self.waveform = Some(waveform);
        self
    }
}

/// Where a Module receives Actions. They arrive only after Kernel admission (MA-14).
pub trait ActionReceiver: Send + Sync {
    /// The next admitted Action for this Module, if any (MA-14).
    fn recv(&self) -> Option<Dispatched>;
}

/// Where a Module **emits** an Action: it is submitted to `admit()` rather than to
/// another Module.
///
/// Without a sender the inbound queue would have no producer: Vision §5 and §19
/// define the Action set as what a component emits into the real-time path, and §19's
/// worked example is a component that receives a decoded packet and schedules a
/// `TxBurst`, so the reactive half of the architecture would have no interface at
/// all. Routing through `admit()` keeps invariant 42 true for a component's Action
/// exactly as for a Session's.
///
/// Rule: MA-14a, MA-46.
pub trait ActionSubmitter: Send + Sync {
    /// Submits a proposed Action into `admit()` (RS-16). The admission result
    /// travels back, which is what makes the Plugin mapping of MA-46 a
    /// request-and-response stream.
    fn submit(&self, action: Action) -> Result<ActionId, Vec<Violation>>;

    /// Submits a `TxBurst` whose waveform is `generated`, with the bytes it names (RS-44b). The
    /// Kernel sets the waveform's `size_bytes` and `hash`; any other Action, and a burst whose bytes
    /// would pass the in-flight bound, is refused. The default refuses (`ezsdr.input`): a submitter
    /// that carries no generated waveform keeps it (MA-14a).
    fn submit_generated(&self, action: Action, waveform: GeneratedWaveform) -> Result<ActionId, Vec<Violation>> {
        let _ = (action, waveform);
        Err(vec![Violation {
            check: Namespace::parse("ezsdr.input").expect("a valid Kernel check"),
            key: None,
            requested: None,
            reason: "MA-14a: this submitter takes no generated waveform".to_owned(),
        }])
    }
}

/// Where a Module reads a Run input by its content hash: the bytes of every input the
/// Spec names (KC-9) and of every waveform a Session ingested (KC-28). A radio Provider
/// that transmits sample content reads a `TxBurst` waveform here, because the Action
/// carries only its `InputRef` (RS-44a, MA-5a).
///
/// Rule: RS-44a, MA-5a.
pub trait InputStore: Send + Sync {
    /// The bytes stored under `hash`, or `None` when the Run holds no such input
    /// (RS-44a).
    fn get(&self, hash: &ContentHash) -> Option<Arc<[u8]>>;
}

impl InputStore for BTreeMap<ContentHash, Arc<[u8]>> {
    fn get(&self, hash: &ContentHash) -> Option<Arc<[u8]>> {
        BTreeMap::get(self, hash).cloned()
    }
}

impl InputStore for std::sync::Mutex<BTreeMap<ContentHash, Arc<[u8]>>> {
    fn get(&self, hash: &ContentHash) -> Option<Arc<[u8]>> {
        self.lock().unwrap_or_else(|e| e.into_inner()).get(hash).cloned()
    }
}

/// What a Module is handed at `prepare`. Every handle is shared, so a Module may keep
/// it and use it from `prepare` through `cleanup` (MA-5a, MA-6, MA-46).
/// Non-exhaustive, so a field can join it without breaking a Module.
#[non_exhaustive]
pub struct PrepareContext {
    /// Which Run (RS-1).
    pub run: RunId,
    /// This instance's event source root: a Provider's root node, a Sink's output,
    /// an Executor's Island — the Island of the fragment `prepare` was called for.
    /// A Provider names its sub-nodes below it; no Module formats a source of its own,
    /// and `events` refuses one outside it (RS-31, KC-8; pre-freeze item 3).
    pub source: EventSource,
    /// Which class, derived and cross-checked (MA-41).
    pub class: ExecutionClass,
    /// The Run's single source of "now" (TM-16a).
    pub time: Arc<dyn TimeAuthority>,
    /// The node's clock registry, through which a Provider declares and registers its
    /// SampleClocks (TM-13a, KA-2).
    pub clocks: Arc<crate::time::ClockRegistry>,
    /// The Authority's relations of the primary root to `host.monotonic` and `utc`; none in the Simulation class (TM-18, MA-29).
    pub relations: Arc<[ClockRelation]>,
    /// Where to emit events: a view of the Run's collector bound to `source`, so
    /// `resolve` refuses a source outside this instance's root (RS-31, RS-33;
    /// pre-freeze item 3).
    pub events: Arc<dyn EventSink>,
    /// Where admitted Actions arrive (MA-14).
    pub actions: Arc<dyn ActionReceiver>,
    /// Where to emit an Action (MA-14a).
    pub actions_out: Arc<dyn ActionSubmitter>,
    /// The BindingProfile's `environment`, verbatim and read-only; a Module reads the
    /// sections its own Vocabularies define (MA-5a, SB-26).
    pub environment: Arc<BTreeMap<Namespace, serde_json::Value>>,
    /// The Run's inputs by content hash, read-only; a Session's later waveforms are
    /// added before the Action that names them is dispatched (RS-44a, MA-5a).
    pub inputs: Arc<dyn InputStore>,
    /// The link ends bound to this fragment's ports (MA-27).
    pub links: Vec<AttachedPort>,
    /// The component descriptors in this Executor's Island, keyed by component name (MA-19).
    pub components: BTreeMap<Ident, ComponentDescriptor>,
    /// The bound on `prepare` and `arm`; a Module that cannot finish returns
    /// `Timeout` (MA-8).
    pub host_budget: RelativeBudget,
}

impl PrepareContext {
    /// A context for a Module's own tests: run `test-run`, the Simulation class, no
    /// environment, inputs, links or components, and a five-second host budget. The
    /// fields stay assignable (MA-5).
    #[cfg(feature = "testing")]
    pub fn testing(
        source: EventSource,
        time: Arc<dyn TimeAuthority>,
        clocks: Arc<crate::time::ClockRegistry>,
        events: Arc<dyn EventSink>,
        actions: Arc<dyn ActionReceiver>,
        actions_out: Arc<dyn ActionSubmitter>,
    ) -> PrepareContext {
        PrepareContext {
            run: RunId::from_string("test-run".to_owned()),
            source,
            class: ExecutionClass::Simulation,
            time,
            clocks,
            relations: Arc::new([]),
            events,
            actions,
            actions_out,
            environment: Arc::new(BTreeMap::new()),
            inputs: Arc::new(BTreeMap::<ContentHash, Arc<[u8]>>::new()),
            links: Vec::new(),
            components: BTreeMap::new(),
            host_budget: RelativeBudget::new(crate::time::Duration::new(ClockDomainId::HOST_MONOTONIC, crate::coordinator::DEFAULT_HOST_BUDGET_NS)).expect("a positive budget"),
        }
    }
}

/// Why a Run is stopping, as it reaches a Module (MA-13, RS-9).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum StopMode {
    /// Deliver the declared tail (RS-9).
    Orderly,
    /// Do not (RS-9).
    Abort,
}

// ---------------------------------------------------------------- the five role traits

/// Implements a Resource Model.
///
/// Role traits are synchronous, object-safe and `Send`. No method is generic, none
/// returns `Self` or an opaque type, and no trait is `async`: an async trait would
/// not be object-safe without boxing and would pull an executor runtime into the
/// Kernel, which every Provider would then inherit.
///
/// Rule: MA-5, MA-10…MA-16.
pub trait Provider: Send {
    /// The composite resource tree, with capabilities declared per node, so that
    /// the matcher can bind at any node (MA-10).
    fn instance(&self) -> &ProviderInstance;
    /// Pure, deterministic and requiring no hardware: two calls with the same
    /// request return identical reports (MA-11).
    fn coerce(&self, request: &Requested) -> Result<CoerceReport, ModuleError>;
    /// Returns a report whose `coercions` equal what `coerce` returned for the same
    /// request. `effective` may narrow a declared capability and must not widen one
    /// (MA-12).
    fn prepare(&mut self, f: &Fragment, ctx: PrepareContext) -> Result<PrepareReport, ModuleError>;
    /// Reserves and synchronises, and radiates nothing (MA-13).
    fn arm(&mut self) -> Result<(), ModuleError>;
    /// Begins at that instant, or as soon as possible (MA-13).
    fn start(&mut self, at: Option<TimePoint>) -> Result<(), ModuleError>;
    /// Graceful under an orderly stop, delivering the declared tail; immediate
    /// under an abort (MA-13).
    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError>;
    /// Releases and restores baseline. Infallible and idempotent (MA-7, MA-13).
    fn cleanup(&mut self);
    /// A no-op by default; a Provider whose `driving.stepped` is true overrides it,
    /// and a hardware Provider never receives a `step` (MA-15).
    fn step(&mut self, _until: TimePoint) -> Result<StepOutcome, ModuleError> {
        Ok(StepOutcome { progressed: false })
    }
}

/// Implements a processing engine (MA-18…MA-24).
pub trait Executor: Send {
    /// What it can run (MA-18).
    fn descriptor(&self) -> &ExecutorDescriptor;
    /// Loads each component by its `impl` identity (MA-19).
    fn prepare(&mut self, island: &IslandDecl, ctx: PrepareContext) -> Result<PrepareReport, ModuleError>;
    /// Reserves (MA-7).
    fn arm(&mut self) -> Result<(), ModuleError>;
    /// Begins (MA-7).
    fn start(&mut self) -> Result<(), ModuleError>;
    /// Emits nothing after `until`, never blocks on input, never calls `wait_until`
    /// (TM-16d), returns within the host budget (KC-21a), and reports `progressed`
    /// true exactly when it consumed an input, produced an output or pushed an Action.
    /// In the stepped classes (Simulation) it also consumes every input and emits every
    /// output and event at or before `until`; in a device-paced class input it leaves
    /// stays in its link (MA-20). Required, because without it a deterministic Run is
    /// a wish. It takes no Island: one call steps every component of every Island the instance prepared that a `Stop` has not stopped (NX-14).
    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError>;
    /// Stops (MA-7).
    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError>;
    /// Releases. Infallible and idempotent (MA-7).
    fn cleanup(&mut self);
}

/// Writes Artifacts (MA-25, MA-26).
pub trait Sink: Send {
    /// What it writes (MA-25).
    fn descriptor(&self) -> &SinkDescriptor;
    /// Prepares (MA-25).
    fn prepare(&mut self, f: &Fragment, ctx: PrepareContext) -> Result<PrepareReport, ModuleError>;
    /// Reserves (MA-25).
    fn arm(&mut self) -> Result<(), ModuleError>;
    /// Begins (MA-25).
    fn start(&mut self) -> Result<(), ModuleError>;
    /// Drains. The coordinator calls it for every Sink: on its one logical thread in the
    /// Simulation class, on its data thread in the device-paced ones. A Sink that blocks here stalls
    /// the others (MA-25, MA-30, KC-46).
    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError>;
    /// Returns every artifact it finished, even on an abort, with `partial` set, and
    /// beside them the stop's own failure, if any (MA-26, RS-44).
    fn stop(&mut self, mode: StopMode) -> StopOutcome;
    /// Releases. Infallible and idempotent (MA-25).
    fn cleanup(&mut self);
}

/// Implements a DataLink. Links are created before the Providers, Executors and
/// Sinks are prepared, and dropped at cleanup; they have no lifecycle of their own.
///
/// Rule: MA-27, MA-28.
pub trait Link: Send + Sync {
    /// What it connects and with which policies (MA-28).
    fn descriptor(&self) -> &LinkDescriptor;
    /// Builds a link implementing the declared policy exactly (MA-27, SC-19).
    fn create(&self, decl: &DataLinkDecl) -> Result<Arc<dyn DataLink>, ModuleError>;
}

/// Implements the Time Authority. There is one instance per Run, named by the
/// BindingProfile (MA-29, SB-24).
pub trait Authority: Send + Sync {
    /// What it governs and how it paces (MA-29).
    fn descriptor(&self) -> &AuthorityDescriptor;
    /// The Run's `TimeAuthority` handle (TM-16a).
    fn time(&self) -> Arc<dyn TimeAuthority>;
    /// Advances the governed clocks to the earliest instant at which a scheduled
    /// callback is due, fires the callbacks due there in TM-16c order — including ones
    /// they schedule at that instant, up to TM-17b's cap per call — and returns the
    /// instant; with nothing scheduled it returns `None` and moves nothing (MA-29,
    /// MA-30, KA-11).
    fn next_wakeup(&self) -> Option<TimePoint>;
    /// TM-18: the measured relations of this Authority's primary root — to
    /// `host.monotonic` and to `utc` — or none when the root is virtual (a Simulation
    /// Authority, KA-16) (MA-29, KC-45).
    fn relations(&self) -> Vec<ClockRelation> {
        Vec::new()
    }
}

// ---------------------------------------------------------------- the stepping loop

/// The cap on stepping rounds at one instant. A zero-latency Event or Action cycle
/// hits it; the Simulation Engine of Phase 2 adds delivery latency on inter-Island
/// Action edges, and TM-17b gives the Authority the same cap for the same reason
/// (MA-30).
pub const STEP_ROUND_CAP: usize = 1_000;

// ---------------------------------------------------------------- the registry

/// Which roles a registration supplies factories for (MA-31).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Factories {
    /// A Provider factory is present.
    pub provider: bool,
    /// An Executor factory is present.
    pub executor: bool,
    /// A Sink factory is present.
    pub sink: bool,
    /// A Link factory is present.
    pub link: bool,
    /// An Authority factory is present.
    pub authority: bool,
}

/// The Kernel API version this crate implements; a Module whose `kernel_api.major`
/// differs is refused (MA-32).
pub const KERNEL_API: Version = Version::new(4, 0, 0);

/// The Modules and Vocabularies a runtime assembled.
///
/// Registration is explicit in the runtime's assembly code; there is no link-time
/// registration crate, whose order is opaque and whose failures are silent (MA-32).
#[derive(Default)]
pub struct ModuleRegistry {
    modules: BTreeMap<(ModuleId, Version), ModuleDescriptor>,
    vocabularies: BTreeMap<Namespace, VocabularyDescriptor>,
    link_descriptors: BTreeMap<ModuleRef, LinkDescriptor>,
}
