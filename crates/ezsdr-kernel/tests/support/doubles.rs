//! The test-double Provider, the recording TestExecutor and the fake host clock
//! (OV-20, OV-21, MA-44, MA-45). Never compiled into `src/`.

#![allow(dead_code)]

use ezsdr_kernel::spec::Scalar;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ezsdr_kernel::binding::{AdmissionCheck, CheckStage, Violation};
use ezsdr_kernel::contract::{DataContractId, Port, PortDirection};
use ezsdr_kernel::event::{Action, ActionId, EventKind, EventSource, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, MemoryDomainId, ModuleId, ResourceId};
use ezsdr_kernel::manifest::ArtifactRef;
use ezsdr_kernel::module_api::{
    ActionReceiver, ActionSubmitter, CoerceReport, CompileRule, ComponentDescriptor, ComponentImpl, ComponentKind, ComponentRequires, ComponentTiming, Dispatched, Driving, Executor,
    ExecutorDescriptor, Fidelity, IslandDecl, LinkDescriptor, ModuleDescriptor, ModuleError, ModuleErrorKind, ModuleRef, ParamDecl, PrepareContext, Provider, ProviderInstance, RejectedRequest,
    Requested, Resource, Role, Sink, SinkDescriptor, StepOutcome, StopMode, StopOutcome, UpdateClass, VerbDecl, Version, VocabularyDescriptor,
};
use ezsdr_kernel::plan::{Fragment, PrepareReport};
use ezsdr_kernel::policy::{EventKindDecl, Reaction};
use ezsdr_kernel::run::{CleanupMode, CleanupOps, CleanupStep, HostClock};
use ezsdr_kernel::spec::{CapabilityValue, Coercion, CoercionPolicy, Constraint, Ident, Key, KeyDecl, Namespace, Value, ValueKind, Warning};
use ezsdr_kernel::time::TimePoint;

/// Parses an [`Ident`] from a literal known to be well formed.
pub fn id(s: &str) -> Ident {
    Ident::parse(s).expect("a well-formed Ident literal")
}

/// Parses a [`Namespace`] from a literal known to be well formed.
/// A resource target written `<resource>[/<path>]` (KC-23).
pub fn target(s: &str) -> Target {
    let (resource, path) = s.split_once('/').unwrap_or((s, ""));
    Target::Resource { resource: id(resource), path: path.to_owned() }
}

/// A Provider node's event source (KC-8).
pub fn node_source(s: &str) -> EventSource {
    EventSource::Node { node: ResourceId::parse(s).expect("valid node path") }
}

pub fn ns(s: &str) -> Namespace {
    Namespace::parse(s).expect("a well-formed Namespace literal")
}

/// Parses a [`Key`] from a literal known to be well formed.
pub fn key(s: &str) -> Key {
    Key::parse(s).expect("a well-formed Key literal")
}

/// Parses a [`ResourceId`] from a literal known to be well formed.
pub fn rid(s: &str) -> ResourceId {
    ResourceId::parse(s).expect("a well-formed resource path literal")
}

/// Parses a [`ModuleId`] from a literal known to be well formed.
pub fn mid(s: &str) -> ModuleId {
    ModuleId::parse(s).expect("a well-formed ModuleId literal")
}

/// The exact version every test Module registers, as a binding pins it (SB-22, D78).
pub fn mref(s: &str) -> ModuleRef {
    ModuleRef { id: mid(s), version: Version::new(1, 0, 0) }
}

/// A placeholder content hash for descriptors that need one (MA-37).
pub fn some_hash(seed: &str) -> ContentHash {
    ContentHash::of_bytes(seed.as_bytes())
}

// ---------------------------------------------------------------- the test Vocabulary

/// The `test` Vocabulary of MA-44 and OV-21: `test.count`, `test.grid` (coercible)
/// and `test.flag`. It uses no radio word, which is how the matcher is proven
/// generic.
pub fn test_vocabulary() -> VocabularyDescriptor {
    VocabularyDescriptor {
        id: ns("test"),
        version: Version::new(1, 0, 0),
        prefix: ns("test"),
        keys: vec![
            KeyDecl { key: key("test.count"), indexed: None, kind: ValueKind::Int, coercible: false, coercion_default: CoercionPolicy::Reject, update_class: None },
            KeyDecl { key: key("test.grid"), indexed: None, kind: ValueKind::Num, coercible: true, coercion_default: CoercionPolicy::Reject, update_class: None },
            KeyDecl { key: key("test.flag"), indexed: None, kind: ValueKind::Bool, coercible: false, coercion_default: CoercionPolicy::Warn, update_class: None },
            // A Provider parameter that *is* changeable during a Run, which is what
            // SB-2's `update_class` exists for: the Vocabulary declares the class,
            // because a Provider's parameters are Vocabulary keys and never a
            // component's `params` (Vision §27's TX gain; finding D33).
            KeyDecl {
                key: key("test.gain"),
                indexed: None,
                kind: ValueKind::Num,
                coercible: false,
                coercion_default: CoercionPolicy::Reject,
                update_class: Some(ezsdr_kernel::module_api::UpdateClass::HardwareTimed),
            },
            // What `ThreadedProvider` reads to register a transmit SampleClock at run
            // time, as a radio Provider does on a `cold` change (spec 19 §0, KG-4).
            KeyDecl {
                key: key("test.tx_clock"),
                indexed: None,
                kind: ValueKind::Int,
                coercible: false,
                coercion_default: CoercionPolicy::Reject,
                update_class: Some(ezsdr_kernel::module_api::UpdateClass::Cold),
            },
            // A key with a numbered segment: `test.item` declares `test.item0`,
            // `test.item12` and so on, and not the spelling itself (SB-2a; design 33
            // D2). Coercible, with a non-default policy, so a coercion of a concrete
            // key shows which policy a lookup by the concrete key resolves.
            KeyDecl {
                key: key("test.item"),
                indexed: Some(1),
                kind: ValueKind::Int,
                coercible: true,
                coercion_default: CoercionPolicy::Warn,
                update_class: Some(ezsdr_kernel::module_api::UpdateClass::HardwareTimed),
            },
            // A `List` declaration, so `kind_accepts`' outer-kind rule for List/Map
            // has a carrier (item 3; review P2-2). Changeable, so a schedule entry can
            // carry a value for it.
            KeyDecl {
                key: key("test.list"),
                indexed: None,
                kind: ValueKind::List,
                coercible: true,
                coercion_default: CoercionPolicy::Reject,
                update_class: Some(ezsdr_kernel::module_api::UpdateClass::HardwareTimed),
            },
        ],
        event_kinds: vec![
            EventKindDecl { kind: EventKind::parse("test.custom").expect("a valid kind"), default: Reaction::Continue, severity: ezsdr_kernel::event::Severity::Info },
            // What `ThreadedProvider` emits from its own thread (spec 19 §0).
            EventKindDecl { kind: EventKind::parse("test.MARK").expect("a valid kind"), default: Reaction::Continue, severity: ezsdr_kernel::event::Severity::Info },
        ],
        verbs: vec![
            VerbDecl { verb: id("capture"), compiles_to: CompileRule::UpdateParameter { key: key("test.capture") } },
            VerbDecl { verb: id("start_repeat"), compiles_to: CompileRule::TxBurst { repeat: true, late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag } },
            VerbDecl { verb: id("sweep"), compiles_to: CompileRule::Command {} },
        ],
        checks: vec![ns("test.limits")],
    }
}

/// The `test.limits` admission check: refuses a `test.grid` above its ceiling. It
/// is the generic stand-in for Vision §52's RF safety envelope (SB-29, decision B5).
pub struct TestLimitsCheck {
    section: Namespace,
    stages: Vec<CheckStage>,
    /// Makes each violation's `requested` a `Value` map whose key is not ASCII.
    non_ascii_requested: bool,
}

impl Default for TestLimitsCheck {
    fn default() -> Self {
        TestLimitsCheck::new()
    }
}

impl TestLimitsCheck {
    /// A check that runs at all three points of SB-30.
    pub fn new() -> TestLimitsCheck {
        TestLimitsCheck { section: ns("test.limits"), stages: vec![CheckStage::Validate, CheckStage::Prepare, CheckStage::Runtime], non_ascii_requested: false }
    }

    /// Makes each violation's `requested` a `Value` map whose key is not ASCII, so a
    /// registered check's violation can carry one into the sealed Manifest (SB-29).
    pub fn with_non_ascii_requested(mut self) -> TestLimitsCheck {
        self.non_ascii_requested = true;
        self
    }
}

impl AdmissionCheck for TestLimitsCheck {
    fn section(&self) -> &Namespace {
        &self.section
    }

    fn stages(&self) -> &[CheckStage] {
        &self.stages
    }

    fn check(&self, section: &serde_json::Value, effective: &BTreeMap<Ident, BTreeMap<Key, Value>>, proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>, _stage: CheckStage) -> Vec<Violation> {
        let ceiling = section.get("max_grid").and_then(|v| v.as_f64()).unwrap_or(f64::INFINITY);
        let gate = section.get("gate").and_then(|v| v.as_str()).and_then(|s| Key::parse(s).ok());
        // SB-30 (KA-4): each fragment's configuration overlaid with what is proposed
        // for that fragment.
        let mut names: std::collections::BTreeSet<&Ident> = effective.keys().collect();
        names.extend(proposed.keys());
        let mut out = Vec::new();
        for name in names {
            let mut merged = effective.get(name).cloned().unwrap_or_default();
            if let Some(p) = proposed.get(name) {
                merged.extend(p.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
            if gate.as_ref().is_some_and(|gate| !matches!(merged.get(gate), Some(Value::Scalar(Scalar::Bool(true))))) {
                continue;
            }
            for (k, v) in merged.iter().filter(|(k, _)| k.as_str() == "test.grid") {
                let n = match v {
                    Value::Scalar(Scalar::Num(n)) => n.get(),
                    Value::Scalar(Scalar::Int(i)) => *i as f64,
                    _ => continue,
                };
                if n > ceiling {
                    let requested = if self.non_ascii_requested { Value::Map([("radio.ü".to_owned(), Scalar::Int(1))].into_iter().collect()) } else { v.clone() };
                    out.push(Violation { check: ns("test.limits"), key: Some(k.clone()), requested: Some(requested), reason: format!("{name}: test.grid {n} exceeds the declared ceiling {ceiling}") });
                }
            }
        }
        out
    }
}

/// A Prepare-stage check that reads every fragment's `test.gain` as a scalar (SB-6,
/// F1): a value of another kind panics, so a refused report reaching a registered
/// check is observable as a panic rather than as the SB-6 violation.
pub struct ScalarOnlyCheck {
    section: Namespace,
    stages: Vec<CheckStage>,
    calls: Arc<AtomicUsize>,
}

impl ScalarOnlyCheck {
    /// A check that counts its own calls (SB-30).
    pub fn new(calls: Arc<AtomicUsize>) -> ScalarOnlyCheck {
        ScalarOnlyCheck { section: ns("test.scalar"), stages: vec![CheckStage::Prepare], calls }
    }
}

impl AdmissionCheck for ScalarOnlyCheck {
    fn section(&self) -> &Namespace {
        &self.section
    }

    fn stages(&self) -> &[CheckStage] {
        &self.stages
    }

    fn check(&self, _section: &serde_json::Value, effective: &BTreeMap<Ident, BTreeMap<Key, Value>>, _proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>, _stage: CheckStage) -> Vec<Violation> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        for values in effective.values() {
            if let Some(value) = values.get(&key("test.gain")) {
                value.as_scalar().expect("a scalar");
            }
        }
        Vec::new()
    }
}

// ---------------------------------------------------------------- the Provider double

/// Which lifecycle phase the double should fail at (MA-44).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FailAt {
    /// Never fail.
    Never,
    /// Fail in `prepare`.
    Prepare,
    /// Fail in `arm`.
    Arm,
    /// Fail in `start`.
    Start,
    /// Fail in `stop`.
    Stop,
}

/// Where a double reports a coercion that changes nothing (SB-44, SB-6a): the value asked and the next representable one after it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NoChangeAt {
    /// Never.
    Never,
    /// In `coerce`, so `validate`, `prepare` and a runtime update all see it.
    Coerce,
    /// As `Coerce`, after another coercion of the same key (a real one, to 40).
    CoerceAfterAnother,
    /// In `prepare`'s report only, after an honest `coerce`.
    Prepare,
}

/// The Phase 1 test-double Provider (MA-44, OV-21).
///
/// It uses no radio word. It has no time model, no blocks and no envelope: that
/// boundary is exactly where Phase 2's MockRadio begins.
pub struct TestProvider {
    instance: ProviderInstance,
    /// What the `test.grid` key snaps to; `None` means it does not coerce.
    pub grid: Option<f64>,
    /// Whether `coerce` reports a coercion of a key the request does not name (SB-44).
    pub stray_coercion: bool,
    /// Which phase to fail at (MA-44).
    pub fail_at: FailAt,
    /// The recorded call log (MA-44).
    pub log: Mutex<Vec<String>>,
    /// How many times `coerce` was called (MA-11).
    pub coerce_calls: Arc<AtomicU64>,
    /// The last request `coerce` was handed, so a test can assert SB-7's "one call
    /// with the whole map" rather than only the call count (SB-7, SB-44).
    pub last_request: Mutex<Option<Requested>>,
    /// The Actions the coordinator dispatched to it (MA-14).
    pub actions: Mutex<Vec<Action>>,
    /// Makes `prepare` report something `coerce` did not, so that MA-12's equality
    /// has a negative case.
    pub prepare_disagrees: bool,
    /// Refuses a request whose `test.count · test.grid` exceeds this, with a `rejected`
    /// entry on `test.grid`: a joint limit no single key breaks (SB-7, KA-5).
    pub joint_limit: Option<f64>,
    /// Makes `coerce` reject `test.flag`, which no fixture requests: a malformed
    /// report (SB-7, KA-5).
    pub stray_rejection: bool,
    /// Makes `coerce` panic for the coordinator's containment test (KC-30).
    pub panic_in_coerce: bool,
    /// Makes `cleanup` panic for the coordinator's containment test (KC-30).
    pub panic_in_cleanup: bool,
    /// Removes this key from `coerce`'s applied map without rejecting it (KC-26).
    pub omit_applied: Option<Key>,
    /// Keys whose `Eq` value `coerce` snaps to a multiple of the given step, keeping
    /// the value an `Int` (SB-7, SB-44): SB-6 fixes the applied kind.
    pub snaps: Vec<(Key, i64)>,
    /// Additional values inserted into `prepare`'s effective report (KC-27).
    pub effective: BTreeMap<Key, Value>,
    /// A wrong-kind value `coerce` reports for `test.grid`'s entry in `applied` (SB-6).
    pub wrong_applied_grid: Option<Value>,
    /// A wrong-kind value `coerce` reports for `test.grid`'s coercion in `coercions` (SB-6).
    pub wrong_coercion_grid: Option<Value>,
    /// A value `coerce` reports as the `requested` of `test.grid`'s coercion, so a
    /// test can tell the Spec's request from the Module's report (SB-6, SB-46).
    pub reported_requested: Option<Value>,
    /// Values `coerce` adds to `applied` whatever the request asks, with no coercion entry (MA-12's re-match).
    pub extra_applied: BTreeMap<Key, Value>,
    /// Reports a coercion of `test.grid` that changes nothing (SB-44, SB-6a).
    pub no_change_at: NoChangeAt,
}

impl TestProvider {
    /// A device with two `test.line` sub-resources and the declared capabilities
    /// (MA-44, SB-33).
    pub fn new(path: &str, count: i64) -> TestProvider {
        let root = rid(path);
        let line = |root: &ResourceId, n: u32| Resource {
            id: root.child(&n.to_string()).expect("a valid child path"),
            kind: ns("test.line"),
            capabilities: [(key("test.count"), CapabilityValue::One { value: Scalar::from(count) })].into_iter().collect(),
            children: Vec::new(),
            memory_domains: vec![MemoryDomainId::local(0)],
            // A line is one physical channel: exclusive, like SB-34's default.
            shareable: false,
            // A stream endpoint declares its Ports, so a Spec can link this node to
            // a component (MA-10, SB-15). A **line** carries `sc16` while the device
            // root below carries `cf32` under the same port name, so a test can tell
            // whether SB-15 resolved the port on the bound node or on some other.
            ports: vec![
                Port { name: id("rx"), direction: PortDirection::Out, contract: DataContractId::parse("ezsdr.stream.sc16").expect("a valid literal") },
                // The TX end of Vision §7's `PHY Processor -> Radio Port`: a link
                // whose **consumer** is a resource port, which is the case the plan's
                // `links` resolved to a default contract rather than to this one.
                Port { name: id("tx"), direction: PortDirection::In, contract: DataContractId::parse("ezsdr.stream.sc16").expect("a valid literal") },
            ],
        };
        TestProvider {
            instance: ProviderInstance {
                id: root.clone(),
                module: ModuleRef { id: mid("ezsdr.test.provider"), version: Version::new(1, 0, 0) },
                profile: None,
                tree: Resource {
                    id: root.clone(),
                    kind: ns("test.device"),
                    capabilities: [
                        (key("test.count"), CapabilityValue::One { value: Scalar::from(count) }),
                        // A grid is a discrete set: a declared continuous range
                        // could not express "multiples of 20", so SB-7's coercion
                        // path would never be reached.
                        (key("test.grid"), CapabilityValue::AnyOf { values: vec![Scalar::try_from(20.0).unwrap(), Scalar::try_from(40.0).unwrap(), Scalar::try_from(100.0).unwrap()] }),
                        (key("test.flag"), CapabilityValue::AnyOf { values: vec![Scalar::from(true), Scalar::from(false)] }),
                    ]
                    .into_iter()
                    .collect(),
                    children: vec![line(&root, 0), line(&root, 1)],
                    shareable: false,
                    // The device-level stream endpoint, which a Session's implicit
                    // Spec binds because RS-12 takes the instance's root kind.
                    ports: vec![Port { name: id("rx"), direction: PortDirection::Out, contract: DataContractId::parse("ezsdr.stream.cf32").expect("a valid literal") }],
                    memory_domains: vec![MemoryDomainId::local(0)],
                },
                fidelity: Fidelity::NONE,
                driving: Driving { stepped: false },
                arm_after: Vec::new(),
                min_command_lead: None,
                sections: BTreeMap::new(),
            },
            grid: None,
            stray_coercion: false,
            fail_at: FailAt::Never,
            log: Mutex::new(Vec::new()),
            coerce_calls: Arc::new(AtomicU64::new(0)),
            last_request: Mutex::new(None),
            actions: Mutex::new(Vec::new()),
            prepare_disagrees: false,
            joint_limit: None,
            stray_rejection: false,
            panic_in_coerce: false,
            panic_in_cleanup: false,
            omit_applied: None,
            snaps: Vec::new(),
            effective: BTreeMap::new(),
            wrong_applied_grid: None,
            wrong_coercion_grid: None,
            reported_requested: None,
            extra_applied: BTreeMap::new(),
            no_change_at: NoChangeAt::Never,
        }
    }

    /// Declares both `test.line` sub-resources shareable, so that more than one
    /// Spec resource may bind to one of them (MA-10, SB-34).
    pub fn with_shareable_lines(mut self) -> TestProvider {
        for line in &mut self.instance.tree.children {
            line.shareable = true;
        }
        self
    }

    pub fn with_root_memory_domains(mut self, domains: Vec<MemoryDomainId>) -> TestProvider {
        self.instance.tree.memory_domains = domains;
        self
    }

    pub fn with_line_memory_domains(mut self, index: usize, domains: Vec<MemoryDomainId>) -> TestProvider {
        self.instance.tree.children[index].memory_domains = domains;
        self
    }

    pub fn with_portless_child(mut self) -> TestProvider {
        let id = self.instance.tree.id.child("structural").expect("a valid child id");
        self.instance.tree.children.push(Resource {
            id,
            kind: ns("test.structural"),
            capabilities: BTreeMap::new(),
            children: Vec::new(),
            ports: Vec::new(),
            memory_domains: Vec::new(),
            shareable: false,
        });
        self
    }

    /// Declares `name` as the integer range `min..=max` on the device root and both `test.line` sub-resources.
    pub fn with_range_capability(mut self, name: &str, min: i64, max: i64) -> TestProvider {
        let capability = CapabilityValue::Range { min: Scalar::from(min), max: Scalar::from(max) };
        self.instance.tree.capabilities.insert(key(name), capability.clone());
        for line in &mut self.instance.tree.children {
            line.capabilities.insert(key(name), capability.clone());
        }
        self
    }

    /// Makes the double report, `at` the given stage, a coercion of `test.grid` from the value asked to the next representable one (SB-44, SB-6a).
    pub fn with_no_change_coercion(mut self, at: NoChangeAt) -> TestProvider {
        self.no_change_at = at;
        self
    }

    /// Declares `name` as `capability` (any kind) on the device root and both `test.line` sub-resources, for a key whose declaration is a number range or a set (SB-6a).
    pub fn with_declared(mut self, name: &str, capability: CapabilityValue) -> TestProvider {
        self.instance.tree.capabilities.insert(key(name), capability.clone());
        for line in &mut self.instance.tree.children {
            line.capabilities.insert(key(name), capability.clone());
        }
        self
    }

    /// Declares one more integer capability under `name`, on the device root and both
    /// `test.line` sub-resources, so a key a fixture named — a numbered one such as
    /// `test.item0` (SB-2a) — is matched at either level.
    pub fn with_capability(mut self, name: &str, value: i64) -> TestProvider {
        let capability = CapabilityValue::One { value: Scalar::from(value) };
        self.instance.tree.capabilities.insert(key(name), capability.clone());
        for line in &mut self.instance.tree.children {
            line.capabilities.insert(key(name), capability.clone());
        }
        self
    }

    /// Makes `coerce` report a coercion of `key_name`, snapping an `Int` to another
    /// `Int` (SB-7, SB-44): the applied value keeps its declared kind (SB-6). The
    /// reason names the step, so a test can tell two coercions apart.
    pub fn coercing(mut self, key_name: &str, step: i64) -> TestProvider {
        self.snaps.push((key(key_name), step));
        self
    }

    /// Gives the two `test.line` sub-resources different `test.count` values, so
    /// that a request only the second can satisfy has a second to find (SB-34).
    pub fn with_asymmetric_lines(mut self, first: i64, second: i64) -> TestProvider {
        for (i, child) in self.instance.tree.children.iter_mut().enumerate() {
            let n = if i == 0 { first } else { second };
            child.capabilities.insert(key("test.count"), CapabilityValue::One { value: Scalar::from(n) });
        }
        self
    }

    /// Makes `coerce` report a coercion of `test.flag`, which no fixture requests:
    /// SB-44's malformed report, from the `validate` side (MA-44, SB-44).
    pub fn with_stray_coercion(mut self) -> TestProvider {
        self.stray_coercion = true;
        self
    }

    /// Declares `test.grid` on both `test.line` sub-resources, as the device root does,
    /// so that a Spec's `needs` can constrain it (SB-30, KA-4).
    pub fn with_line_grid(mut self) -> TestProvider {
        for line in &mut self.instance.tree.children {
            line.capabilities.insert(key("test.grid"), CapabilityValue::AnyOf { values: vec![Scalar::try_from(20.0).unwrap(), Scalar::try_from(40.0).unwrap(), Scalar::try_from(100.0).unwrap()] });
        }
        self
    }

    /// Refuses a request whose `test.count · test.grid` exceeds `limit` (SB-7, KA-5).
    pub fn with_joint_limit(mut self, limit: f64) -> TestProvider {
        self.joint_limit = Some(limit);
        self
    }

    /// Makes `coerce` reject a key the request does not name (SB-7, KA-5).
    pub fn with_stray_rejection(mut self) -> TestProvider {
        self.stray_rejection = true;
        self
    }

    /// Makes the instance use the stepping interface (MA-15).
    pub fn stepped(mut self) -> TestProvider {
        self.instance.driving.stepped = true;
        self
    }

    /// Makes `coerce` report `key_name` as applied to `value`, with no coercion entry.
    pub fn with_applied(mut self, key_name: &str, value: Value) -> TestProvider {
        self.extra_applied.insert(key(key_name), value);
        self
    }

    /// Adds a value to the effective configuration returned by `prepare` (KC-27).
    pub fn with_effective(mut self, key_name: &str, value: Value) -> TestProvider {
        self.effective.insert(key(key_name), value);
        self
    }

    /// Makes `coerce` report `test.grid`'s applied value, and the coercion that
    /// snapped it, as `value`: a report carrying the wrong kind (SB-6).
    pub fn with_wrong_grid(mut self, value: Value) -> TestProvider {
        self.wrong_applied_grid = Some(value.clone());
        self.wrong_coercion_grid = Some(value);
        self
    }

    /// Makes `coerce` report `test.grid`'s entry in `applied` as `value`, leaving
    /// the coercion's own `applied` as it was (SB-6).
    pub fn with_wrong_applied_grid(mut self, value: Value) -> TestProvider {
        self.wrong_applied_grid = Some(value);
        self
    }

    /// Makes `coerce` report the `applied` of `test.grid`'s coercion as `value`,
    /// leaving the `applied` map entry as it was (SB-6).
    pub fn with_wrong_coercion_grid(mut self, value: Value) -> TestProvider {
        self.wrong_coercion_grid = Some(value);
        self
    }

    /// Makes `coerce` report the `requested` of `test.grid`'s coercion as `value`,
    /// leaving the applied value as it was (SB-6, SB-46).
    pub fn with_reported_requested(mut self, value: Value) -> TestProvider {
        self.reported_requested = Some(value);
        self
    }

    /// Adds a namespaced section to the Provider's instance (KC-45).
    pub fn with_section(mut self, namespace: &str, value: serde_json::Value) -> TestProvider {
        self.instance.sections.insert(ns(namespace), value);
        self
    }

    /// Makes `coerce` panic so the coordinator can prove it contains Module faults (KC-30).
    pub fn panicking_in_coerce(mut self) -> TestProvider {
        self.panic_in_coerce = true;
        self
    }

    /// Makes `cleanup` panic so the coordinator can prove it contains Module faults
    /// (KC-30).
    pub fn panicking_cleanup(mut self) -> TestProvider {
        self.panic_in_cleanup = true;
        self
    }

    /// Omits a key from `applied` without a rejection (KC-26).
    pub fn omitting_from_applied(mut self, key_name: &str) -> TestProvider {
        self.omit_applied = Some(key(key_name));
        self
    }

    /// Declares the least command lead the instance needs (MA-10, KA-7).
    pub fn with_min_command_lead(mut self, lead: ezsdr_kernel::time::Duration) -> TestProvider {
        self.instance.min_command_lead = Some(lead);
        self
    }

    /// Makes `test.grid` snap to a multiple of `step` (MA-44, SB-7). An `Int` request
    /// snaps too, to a `Num`: the same number in another kind, which is how a test
    /// reaches a **kind-only** coercion (review P2-2).
    pub fn with_grid(mut self, step: f64) -> TestProvider {
        self.grid = Some(step);
        self
    }

    /// Declares a fidelity other than all-`none` (MA-42).
    pub fn with_fidelity(mut self, fidelity: Fidelity) -> TestProvider {
        self.instance.fidelity = fidelity;
        self
    }

    /// Changes the declared fidelity in place, as a Provider settling it in `prepare`
    /// does (MA-10 as KB-2 amends it).
    pub fn set_fidelity(&mut self, fidelity: Fidelity) {
        self.instance.fidelity = fidelity;
    }

    /// Reports another instance id than its root's (X7, D91).
    pub fn with_instance_id(mut self, id: ResourceId) -> TestProvider {
        self.instance.id = id;
        self
    }

    /// Gives line `index` another id, so a test can hand in a tree node no document
    /// could carry (X7, SB-1, SB-22f).
    pub fn with_line_id(mut self, index: usize, id: ResourceId) -> TestProvider {
        self.instance.tree.children[index].id = id;
        self
    }

    /// Reports the profile it runs (SB-22f).
    pub fn with_profile(mut self, name: &str, version: Version) -> TestProvider {
        self.instance.profile = Some(ezsdr_kernel::module_api::ProfileRef { name: name.to_owned(), version });
        self
    }

    /// Reports itself as another Module version than the one registered (SB-22, D78).
    pub fn with_module(mut self, module: ModuleRef) -> TestProvider {
        self.instance.module = module;
        self
    }

    /// Fails at the named phase (MA-44).
    pub fn failing_at(mut self, phase: FailAt) -> TestProvider {
        self.fail_at = phase;
        self
    }

    /// Declares that this instance must be armed after `other` (SB-39).
    pub fn arm_after(mut self, other: ResourceId) -> TestProvider {
        self.instance.arm_after.push(other);
        self
    }

    fn record(&self, what: &str) {
        self.log.lock().expect("lock").push(what.to_owned());
    }

    pub fn fail_if(&self, phase: FailAt) -> Result<(), ModuleError> {
        if self.fail_at == phase {
            return Err(ModuleError { kind: ModuleErrorKind::Rejected, message: format!("injected failure at {phase:?}"), detail: serde_json::Value::Null });
        }
        Ok(())
    }

    /// The recorded call log (MA-44).
    pub fn calls(&self) -> Vec<String> {
        self.log.lock().expect("lock").clone()
    }

    /// The Actions that reached it; they arrive only after Kernel admission (MA-14).
    pub fn drain_actions(&self) -> Vec<Action> {
        std::mem::take(&mut *self.actions.lock().expect("lock"))
    }

    /// Hands the double an admitted Action, as the coordinator would (MA-14).
    pub fn deliver(&self, action: Action) {
        self.actions.lock().expect("lock").push(action);
    }
}

impl TestProvider {
    /// SB-6a: for each `Eq` request of `test.grid`, applies the next representable value and reports it as a coercion.
    fn report_no_change(request: &Requested, report: &mut CoerceReport, after_another: bool) {
        if let Some(Constraint::Eq { value: Scalar::Num(v) }) = request.constraints.get(&key("test.grid")) {
            if after_another {
                report.coercions.push(Coercion { key: key("test.grid"), requested: Value::num(v.get()).unwrap(), applied: Value::num(40.0).unwrap(), reason: "a real change".to_owned() });
            }
            let changed = f64::from_bits(v.get().to_bits() + 1);
            report.applied.insert(key("test.grid"), Value::num(changed).unwrap());
            report.coercions.push(Coercion { key: key("test.grid"), requested: Value::num(v.get()).unwrap(), applied: Value::num(changed).unwrap(), reason: "a change of one ulp".to_owned() });
        }
    }
}

impl Provider for TestProvider {
    fn instance(&self) -> &ProviderInstance {
        &self.instance
    }

    fn coerce(&self, request: &Requested) -> Result<CoerceReport, ModuleError> {
        self.coerce_calls.fetch_add(1, Ordering::Relaxed);
        *self.last_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(request.clone());
        if self.panic_in_coerce {
            panic!("test: panic in coerce");
        }
        let mut report = CoerceReport::default();
        if self.stray_coercion {
            report.coercions.push(Coercion { key: key("test.flag"), requested: Value::from(false), applied: Value::from(true), reason: "a key the request does not name".to_owned() });
        }
        for (k, c) in &request.constraints {
            let Constraint::Eq { value: v } = c else {
                continue;
            };
            if k.as_str() == "test.grid" {
                if let Some(step) = self.grid {
                    // An `Int` snaps as the `Num` that names the same number, which the
                    // double records as a coercion: another kind is another value (SB-6).
                    let (x, kind_only) = match v {
                        Scalar::Num(x) => (x.get(), false),
                        Scalar::Int(i) => (*i as f64, true),
                        _ => {
                            report.applied.insert(k.clone(), v.clone().into());
                            continue;
                        }
                    };
                    let snapped = (x / step).round() * step;
                    report.applied.insert(k.clone(), Value::num(snapped).unwrap());
                    if kind_only || !ezsdr_kernel::spec::close(x, snapped) {
                        report.coercions.push(Coercion { key: k.clone(), requested: v.clone().into(), applied: Value::num(snapped).unwrap(), reason: format!("snapped to a multiple of {step}") });
                    }
                    continue;
                }
            }
            if let Some(step) = self.snaps.iter().find(|(name, _)| name == k).map(|(_, step)| *step) {
                // A key declared `Int` stays an `Int` (SB-6), so the coercion is a new
                // number of the same kind.
                if let Scalar::Int(i) = v {
                    let snapped = (i + step / 2).div_euclid(step) * step;
                    report.applied.insert(k.clone(), Value::from(snapped));
                    if snapped != *i {
                        report.coercions.push(Coercion { key: k.clone(), requested: v.clone().into(), applied: Value::from(snapped), reason: format!("snapped to a multiple of {step}") });
                    }
                    continue;
                }
            }
            report.applied.insert(k.clone(), v.clone().into());
        }
        if let Some(limit) = self.joint_limit {
            let number = |k: &str| match report.applied.get(&key(k)) {
                Some(Value::Scalar(Scalar::Num(x))) => Some(x.get()),
                Some(Value::Scalar(Scalar::Int(i))) => Some(*i as f64),
                _ => None,
            };
            if let (Some(count), Some(grid)) = (number("test.count"), number("test.grid")) {
                if count * grid > limit {
                    report.applied.remove(&key("test.grid"));
                    report.rejected.push(RejectedRequest { key: key("test.grid"), requested: request.constraints[&key("test.grid")].clone(), reason: format!("the joint limit {limit} is exceeded") });
                }
            }
        }
        if self.stray_rejection {
            report.rejected.push(RejectedRequest { key: key("test.flag"), requested: Constraint::Present {}, reason: "a key the request does not name".to_owned() });
        }
        report.applied.extend(self.extra_applied.iter().map(|(k, v)| (k.clone(), v.clone())));
        if let Some(key) = &self.omit_applied {
            report.applied.remove(key);
        }
        if let Some(value) = &self.wrong_applied_grid {
            report.applied.insert(key("test.grid"), value.clone());
        }
        if let Some(value) = &self.wrong_coercion_grid {
            for c in report.coercions.iter_mut().filter(|c| c.key == key("test.grid")) {
                c.applied = value.clone();
            }
        }
        if let Some(value) = &self.reported_requested {
            for c in report.coercions.iter_mut().filter(|c| c.key == key("test.grid")) {
                c.requested = value.clone();
            }
        }
        if matches!(self.no_change_at, NoChangeAt::Coerce | NoChangeAt::CoerceAfterAnother) {
            Self::report_no_change(request, &mut report, self.no_change_at == NoChangeAt::CoerceAfterAnother);
        }
        Ok(report)
    }

    fn prepare(&mut self, f: &Fragment, _ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        self.record("prepare");
        self.fail_if(FailAt::Prepare)?;
        // MA-12: the report's coercions equal what `coerce` returned for the same
        // request, which a Provider honours by replaying it rather than by
        // recomputing something similar.
        // SB-39: a Provider fragment's content is `{ selector, requested }`. The
        // request is what the matcher resolved; a Provider that had only the
        // selector could not honour MA-12 at all.
        let mut report = CoerceReport::default();
        if let Ok(request) = serde_json::from_value::<Requested>(f.content["requested"].clone()) {
            report = self.coerce(&request)?;
            if self.no_change_at == NoChangeAt::Prepare {
                Self::report_no_change(&request, &mut report, false);
            }
        }
        let coercions = if self.prepare_disagrees { Vec::new() } else { report.coercions };
        let mut effective = report.applied;
        effective.extend(self.effective.iter().map(|(k, v)| (k.clone(), v.clone())));
        Ok(PrepareReport { effective, coercions, warnings: Vec::<Warning>::new(), components: Default::default() })
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        self.record("arm");
        self.fail_if(FailAt::Arm)
    }

    fn start(&mut self, _at: Option<TimePoint>) -> Result<(), ModuleError> {
        self.record("start");
        self.fail_if(FailAt::Start)
    }

    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        self.record(&format!("stop:{mode:?}"));
        self.fail_if(FailAt::Stop)
    }

    fn cleanup(&mut self) {
        self.record("cleanup");
        if self.panic_in_cleanup {
            panic!("test: panic in cleanup");
        }
    }
}

/// The `ModuleDescriptor` the double ships (MA-31).
pub fn test_provider_descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        id: mid("ezsdr.test.provider"),
        version: Version::new(1, 0, 0),
        kernel_api: Version::new(4, 0, 0),
        // MA-1: a Module may hold several roles. This double is the Run's Authority in
        // every fixture that plans, and SB-24 reads the role off the descriptor of the
        // Module the profile binds, as MA-25 does for a Sink.
        roles: vec![Role::Provider, Role::Authority],
        vocabularies: vec![ezsdr_kernel::module_api::VocabularyRequirement { id: ns("test"), req: ezsdr_kernel::module_api::VersionReq(Version::new(1, 0, 0)) }],
        impl_hash: Some(some_hash("ezsdr.test.provider")),
    }
}

// ---------------------------------------------------------------- the Executor double

/// The recording TestExecutor of MA-45: about twenty lines, performing no
/// processing. Without it MA-19, MA-20, MA-30 and MA-39 have no runtime test until
/// Phase 2.
pub struct TestExecutor {
    descriptor: ExecutorDescriptor,
    /// The per-Island descriptors received at prepare (MA-19).
    pub prepared_components: Mutex<Vec<BTreeMap<Ident, ComponentDescriptor>>>,
    /// How many `step` calls it has seen, and at which instants (MA-30).
    pub steps: Mutex<Vec<TimePoint>>,
    /// How many further steps report `progressed` (MA-20, MA-30).
    pub progress_budget: Mutex<usize>,
}

impl TestExecutor {
    /// An Executor over the given memory domain (MA-18).
    pub fn new(domain: MemoryDomainId) -> TestExecutor {
        TestExecutor {
            descriptor: ExecutorDescriptor {
                module: mref("ezsdr.test.executor"),
                kind: ns("test.executor"),
                memory_domains: vec![domain],
                impl_kinds: vec![ns("test.impl")],
                capabilities: BTreeMap::new(),
            },
            prepared_components: Mutex::new(Vec::new()),
            steps: Mutex::new(Vec::new()),
            progress_budget: Mutex::new(0),
        }
    }

    /// Reports `progressed` for the next `n` steps, then quiesces (MA-30).
    pub fn progressing_for(self, n: usize) -> TestExecutor {
        *self.progress_budget.lock().expect("lock") = n;
        self
    }
}

/// What a test Executor reports building (MA-19b): each placed component, with its written hash or one made from its name.
pub fn built(ctx: &PrepareContext) -> BTreeMap<Ident, ContentHash> {
    ctx.components.iter().map(|(name, c)| (name.clone(), c.implementation.hash.clone().unwrap_or_else(|| ContentHash::of_bytes(name.as_str().as_bytes())))).collect()
}

impl Executor for TestExecutor {
    fn descriptor(&self) -> &ExecutorDescriptor {
        &self.descriptor
    }

    fn prepare(&mut self, _island: &IslandDecl, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        let components = built(&ctx);
        self.prepared_components.lock().expect("lock").push(ctx.components);
        Ok(PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components })
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }

    fn start(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }

    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        self.steps.lock().expect("lock").push(until);
        let mut budget = self.progress_budget.lock().expect("lock");
        let progressed = *budget > 0;
        *budget = budget.saturating_sub(1);
        Ok(StepOutcome { progressed })
    }

    fn stop(&mut self, _mode: StopMode) -> Result<(), ModuleError> {
        Ok(())
    }

    fn cleanup(&mut self) {}
}

// ---------------------------------------------------------------- the Sink double

/// A Sink double that keeps one artifact open, so MA-26 and RS-44 have something to
/// mark partial.
pub struct TestSink {
    descriptor: SinkDescriptor,
    /// The artifact it is writing (RS-44).
    pub artifact: ArtifactRef,
    /// Whether it was stopped under an abort (MA-26).
    pub aborted: Mutex<bool>,
}

impl TestSink {
    /// Reports itself as another Module version than the one registered (SB-22, D82).
    pub fn with_module(mut self, module: ModuleRef) -> TestSink {
        self.descriptor.module = module;
        self
    }

    /// Reads blocks from `domains` only (MA-25, D81).
    pub fn reading(mut self, domains: Vec<MemoryDomainId>) -> TestSink {
        self.descriptor.memory_domains = domains;
        self
    }

    /// Declares the artifact kinds it writes (MA-25, RS-12).
    pub fn writing(mut self, kinds: Vec<Namespace>) -> TestSink {
        self.descriptor.artifact_kinds = kinds;
        self
    }

    /// A recorder writing one artifact (MA-25).
    pub fn new(contract: DataContractId) -> TestSink {
        TestSink {
            descriptor: SinkDescriptor {
                module: mref("ezsdr.test.sink"),
                kind: ns("test.recorder"),
                memory_domains: vec![MemoryDomainId::local(0)],
                contracts: vec![contract],
                artifact_kinds: vec![ns("test.capture")],
            },
            artifact: ArtifactRef {
                id: id("capture0"),
                kind: ns("test.capture"),
                uri: "memory://capture0".to_owned(),
                hash: Some(some_hash("capture0")),
                size_bytes: 0,
                partial: false,
                marks: Vec::new(),
                continuity: Vec::new(),
                contract: None,
            },
            aborted: Mutex::new(false),
        }
    }
}

impl Sink for TestSink {
    fn descriptor(&self) -> &SinkDescriptor {
        &self.descriptor
    }

    fn prepare(&mut self, _f: &Fragment, _ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        Ok(PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() })
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }

    fn start(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }

    fn step(&mut self, _until: TimePoint) -> Result<StepOutcome, ModuleError> {
        Ok(StepOutcome { progressed: false })
    }

    fn stop(&mut self, mode: StopMode) -> StopOutcome {
        // MA-26: the refs come back even on an abort, with `partial` set.
        let mut a = self.artifact.clone();
        if mode == StopMode::Abort {
            *self.aborted.lock().expect("lock") = true;
            a.partial = true;
        }
        self.artifact = a.clone();
        StopOutcome { artifacts: vec![a], failure: None }
    }

    fn cleanup(&mut self) {}
}

/// The Sink Module's descriptor, whose `Sink` role is what a Sink binding's `module`
/// resolves to when RS-12 builds a Session's implicit Spec (SB-22).
pub fn test_sink_descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        id: mid("ezsdr.test.sink"),
        version: Version::new(1, 0, 0),
        kernel_api: Version::new(4, 0, 0),
        roles: vec![Role::Sink],
        vocabularies: Vec::new(),
        impl_hash: Some(some_hash("ezsdr.test.sink")),
    }
}

/// The Module that supplies the Executor instance an Island names (MA-38).
pub fn test_executor_descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        id: mid("ezsdr.test.executor"),
        version: Version::new(1, 0, 0),
        kernel_api: Version::new(4, 0, 0),
        roles: vec![Role::Executor],
        vocabularies: vec![ezsdr_kernel::module_api::VocabularyRequirement { id: ns("test"), req: ezsdr_kernel::module_api::VersionReq(Version::new(1, 0, 0)) }],
        impl_hash: Some(some_hash("ezsdr.test.executor")),
    }
}

/// The Link Module descriptor used by plan fixtures (MA-28).
pub fn test_link_module_descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        id: mid("ezsdr.test.link"),
        version: Version::new(1, 0, 0),
        kernel_api: Version::new(4, 0, 0),
        roles: vec![Role::Link],
        vocabularies: Vec::new(),
        impl_hash: Some(some_hash("ezsdr.test.link")),
    }
}

/// A Link descriptor supporting every Phase 1 back-pressure policy (MA-28).
pub fn test_link_descriptor() -> LinkDescriptor {
    LinkDescriptor {
        module: mref("ezsdr.test.link"),
        kind: ns("test.link"),
        connects: vec![(MemoryDomainId::local(0), MemoryDomainId::local(1)), (MemoryDomainId::local(1), MemoryDomainId::local(0))],
        policies: vec![ezsdr_kernel::stream::BackPressure::Block, ezsdr_kernel::stream::BackPressure::DropOldest, ezsdr_kernel::stream::BackPressure::DropNewest],
        cross_process: false,
    }
}

/// The `ComponentDescriptor` the Sink Module supplies for its recorder (RS-12).
pub fn recorder_component(contract: DataContractId) -> ComponentDescriptor {
    ComponentDescriptor {
        id: id("recorder"),
        kind: ComponentKind::Processor,
        ports: vec![Port { name: id("in"), direction: PortDirection::In, contract }],
        params: vec![ParamDecl { key: key("test.capture"), schema: serde_json::json!({ "type": "boolean" }), update_class: Some(UpdateClass::BlockBoundary), default: Value::from(false) }],
        timing: ComponentTiming::default(),
        requires: ComponentRequires { executor_kind: ns("any") },
        implementation: ComponentImpl { kind: ns("test.impl"), id: "recorder".to_owned(), hash: Some(some_hash("recorder")) },
    }
}

/// A component with one `out` port, for a link whose **consumer** is a resource port
/// — Vision §7's `PHY Processor -> Radio Port`, the TX direction.
pub fn source_component(contract: DataContractId) -> ComponentDescriptor {
    let mut c = recorder_component(contract.clone());
    c.id = id("source");
    c.ports = vec![Port { name: id("out"), direction: PortDirection::Out, contract }];
    c.implementation.id = "source".to_owned();
    c
}

// ---------------------------------------------------------------- the host clock

/// A host clock the tests advance by hand (RS-22, decision R4).
#[derive(Default)]
pub struct FakeHostClock {
    millis: AtomicU64,
}

impl FakeHostClock {
    /// A clock at zero (RS-22).
    pub fn new() -> FakeHostClock {
        FakeHostClock::default()
    }

    /// Moves the clock forward (RS-22).
    pub fn advance(&self, millis: u64) {
        self.millis.fetch_add(millis, Ordering::Relaxed);
    }
}

impl HostClock for FakeHostClock {
    fn monotonic_millis(&self) -> u64 {
        self.millis.load(Ordering::Relaxed)
    }

    fn utc_nanos(&self) -> i64 {
        1_700_000_000_000_000_000i64 + self.millis.load(Ordering::Relaxed) as i64 * 1_000_000
    }
}

// ---------------------------------------------------------------- Action handles

/// An inbound Action queue for a Module (MA-14).
#[derive(Default)]
pub struct QueueReceiver {
    queue: Mutex<Vec<Action>>,
    next: AtomicU64,
}

impl QueueReceiver {
    /// An empty queue (MA-14).
    pub fn new() -> QueueReceiver {
        QueueReceiver::default()
    }

    /// Delivers an admitted Action (MA-14).
    pub fn push(&self, a: Action) {
        self.queue.lock().expect("lock").push(a);
    }

    /// Everything queued so far (MA-14).
    pub fn drain(&self) -> Vec<Action> {
        std::mem::take(&mut *self.queue.lock().expect("lock"))
    }
}

impl ActionReceiver for QueueReceiver {
    fn recv(&self) -> Option<Dispatched> {
        let mut q = self.queue.lock().expect("lock");
        if q.is_empty() {
            None
        } else {
            let id = ActionId(self.next.fetch_add(1, Ordering::SeqCst) + 1);
            Some(Dispatched::new(id, q.remove(0), None))
        }
    }
}

/// A submitter that runs an injected admission rule and, on success, delivers to a
/// queue (MA-14a, RS-16).
pub struct TestSubmitter {
    /// Where an admitted Action lands (MA-14).
    pub delivered: Mutex<Vec<Action>>,
    /// Actions this submitter refuses; the closure-free stand-in for `admit()`.
    pub ceiling: Option<f64>,
    next: AtomicU64,
}

impl TestSubmitter {
    /// A submitter admitting everything (MA-14a).
    pub fn new() -> TestSubmitter {
        TestSubmitter { delivered: Mutex::new(Vec::new()), ceiling: None, next: AtomicU64::new(0) }
    }

    /// A submitter refusing a `TxBurst` whose `test.limits` metadata exceeds the
    /// ceiling (MA-14a, RS-16).
    pub fn with_ceiling(mut self, ceiling: f64) -> TestSubmitter {
        self.ceiling = Some(ceiling);
        self
    }
}

impl Default for TestSubmitter {
    fn default() -> Self {
        TestSubmitter::new()
    }
}

impl ActionSubmitter for TestSubmitter {
    fn submit(&self, action: Action) -> Result<ActionId, Vec<Violation>> {
        if let (Some(ceiling), Action::TxBurst { metadata, .. }) = (self.ceiling, &action) {
            let asked = metadata.get(&key("test.grid")).and_then(|v| match v {
                Value::Scalar(Scalar::Num(n)) => Some(n.get()),
                Value::Scalar(Scalar::Int(i)) => Some(*i as f64),
                _ => None,
            });
            if asked.is_some_and(|n| n > ceiling) {
                return Err(vec![Violation {
                    check: ns("test.limits"),
                    key: Some(key("test.grid")),
                    requested: metadata.get(&key("test.grid")).cloned(),
                    reason: format!("RS-16: {asked:?} exceeds the ceiling {ceiling}"),
                }]);
            }
        }
        self.delivered.lock().expect("lock").push(action);
        Ok(ActionId(self.next.fetch_add(1, Ordering::Relaxed)))
    }
}

// ---------------------------------------------------------------- cleanup double

/// Records the cleanup sequence, with an injectable failure and an injectable wedge
/// (RS-6, RS-8a).
pub struct RecordingCleanup {
    /// Every `(step, fragment, mode)` in the order it was attempted (RS-6).
    pub log: Mutex<Vec<(CleanupStep, Option<Ident>, CleanupMode)>>,
    /// A step that returns an error (RS-6).
    pub fail: Option<CleanupStep>,
    /// A step that never returns (RS-8a).
    pub wedge: Option<CleanupStep>,
    /// The per-step deadline in milliseconds (RS-8a).
    pub deadline_ms: u64,
}

impl RecordingCleanup {
    /// A cleanup that records and always succeeds (RS-6).
    pub fn new() -> RecordingCleanup {
        RecordingCleanup { log: Mutex::new(Vec::new()), fail: None, wedge: None, deadline_ms: 200 }
    }

    /// Makes `step` return an error (RS-6).
    pub fn failing_at(mut self, step: CleanupStep) -> RecordingCleanup {
        self.fail = Some(step);
        self
    }

    /// Makes `step` never return (RS-8a).
    pub fn wedged_at(mut self, step: CleanupStep) -> RecordingCleanup {
        self.wedge = Some(step);
        self
    }

    /// The steps attempted, in order (RS-6).
    pub fn steps(&self) -> Vec<CleanupStep> {
        self.log.lock().expect("lock").iter().map(|(s, _, _)| *s).collect()
    }

    /// The `(step, fragment)` pairs attempted, in order (RS-8).
    pub fn entries(&self) -> Vec<(CleanupStep, Option<Ident>, CleanupMode)> {
        self.log.lock().expect("lock").clone()
    }
}

impl Default for RecordingCleanup {
    fn default() -> Self {
        RecordingCleanup::new()
    }
}

impl CleanupOps for RecordingCleanup {
    fn perform(&self, step: CleanupStep, fragment: Option<&Ident>, mode: CleanupMode) -> Result<(), ModuleError> {
        self.log.lock().expect("lock").push((step, fragment.cloned(), mode));
        if self.wedge == Some(step) {
            // RS-8a: a step that never returns must not stop the sequence.
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
        if self.fail == Some(step) {
            return Err(ModuleError::rejected(format!("injected failure at {step:?}")));
        }
        Ok(())
    }

    fn deadline_millis(&self, _step: CleanupStep, _fragment: Option<&Ident>) -> u64 {
        self.deadline_ms
    }
}

/// The `host.monotonic` domain, which every Run governs (TM-16a).
pub const HOST: ClockDomainId = ClockDomainId::HOST_MONOTONIC;
