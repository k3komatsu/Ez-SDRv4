//! Phase 1 tests for `03-spec-and-binding.md`. Each name begins with the rule it proves (OV-19).

mod support;

use ezsdr_kernel::spec::Scalar;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use ezsdr_kernel::binding::{AdmissionCheckRegistry, BindingProfile, CheckStage, LinkPlacement, Placements, satisfies};
use ezsdr_kernel::contract::{ContractRegistry, PortRef};
use ezsdr_kernel::event::{ActionTemplate, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, DataLinkId, IslandId, MemoryDomainId};
use ezsdr_kernel::module_api::{
    AuthorityDescriptor, CompileRule, ComponentPlacement, ExecutorDescriptor, Factories, IslandDecl, ModuleRef, ModuleRegistry, Pacing, ProfileReq, Provider, Role, UpdateClass, VersionReq,
};
use ezsdr_kernel::plan::{CompileInputs, PrepareReport, arm_order, coercion_policy, collect_prepare, plan, validate};
use ezsdr_kernel::policy::{EventKindRegistry, Reaction};
use ezsdr_kernel::spec::{
    CapabilityValue, CoercionPolicy, Constraint, ExperimentSpec, Ident, Key, KeyDecl, Namespace, OutputReq, ResourceReq, ScheduleEntry, SinkFeed, SpecError, SpecTime, Value, ValueKind,
};
use ezsdr_kernel::stream::{BackPressure, LatePolicy};
use support::{FailAt, ScalarOnlyCheck, TestLimitsCheck, TestProvider, TestSink, id, key, mid, mref, ns, rid, some_hash, test_provider_descriptor, test_sink_descriptor, test_vocabulary};

fn registry() -> ModuleRegistry {
    let mut reg = ModuleRegistry::new();
    reg.register_vocabulary(test_vocabulary()).expect("fresh");
    reg.register(test_provider_descriptor(), Factories { provider: true, authority: true, ..Factories::default() }).expect("registers");
    reg.register(test_sink_descriptor(), Factories { sink: true, ..Factories::default() }).expect("registers");
    reg.register(support::test_executor_descriptor(), Factories { executor: true, ..Factories::default() }).expect("registers");
    reg.register(support::test_link_module_descriptor(), Factories { link: true, ..Factories::default() }).expect("registers");
    reg.register_link_descriptor(support::test_link_descriptor()).expect("registers the Link descriptor");
    reg
}

fn kinds() -> EventKindRegistry {
    let mut k = EventKindRegistry::with_kernel_kinds();
    for decl in test_vocabulary().event_kinds {
        k.register(Some(ns("test")), decl).expect("fresh");
    }
    k
}

/// A minimal v1 Spec requiring one `test.device` with `test.count: Eq(2)`.
fn minimal_spec() -> ExperimentSpec {
    serde_json::from_value(serde_json::json!({
        "version": 1,
        "requirements": { "vocabularies": [{ "id": "test", "major": 1 }] },
        "resources": {
            "radio": {
                "kind": "test.device",
                "requires": { "test.count": { "kind": "eq", "value": 2 } }
            }
        }
    }))
    .expect("the fixture parses")
}

/// A Spec built from parts, so tests can vary one field.
fn spec_with(resources: BTreeMap<Ident, ResourceReq>) -> ExperimentSpec {
    let mut s = ExperimentSpec { version: 1, ..ExperimentSpec::default() };
    s.requirements.vocabularies.push(ezsdr_kernel::spec::VocabularyReq { id: ns("test"), major: 1 });
    s.resources = resources;
    s
}

fn resource(kind: &str, requires: &[(&str, Constraint)]) -> ResourceReq {
    ResourceReq { kind: ns(kind), requires: requires.iter().map(|(k, c)| (key(k), c.clone())).collect() }
}

/// Marks the named bindings as **distinct instances** by giving each a selector of
/// its own. `profile_binding` leaves the selector empty, which under SB-3 means one
/// binding description and therefore one instance — the right default for a fixture
/// that binds one Provider object to two names, and the wrong one for a fixture that
/// binds two objects, which must say so.
fn distinct_instances(mut p: BindingProfile, names: &[&str]) -> BindingProfile {
    for n in names {
        if let Some(b) = p.bindings.get_mut(&id(n)) {
            b.selector.insert(id("instance"), Value::from((*n).to_owned()));
        }
    }
    p
}

fn profile_binding(names: &[&str]) -> BindingProfile {
    BindingProfile {
        version: 1,
        bindings: names.iter().map(|n| (id(n), ezsdr_kernel::binding::Binding { module: mref("ezsdr.test.provider").into(), feed: None, selector: BTreeMap::new(), profile: None })).collect(),
        // SB-24: mandatory. The first binding rides as the Authority, which the test
        // Provider holds (MA-1); a fixture that means another names it.
        authority: id(names.first().copied().unwrap_or("radio")),
        placements: Placements::default(),
        environment: BTreeMap::new(),
    }
}

/// Binds the test Executor Module as `exec`. MA-38: an Island's `executor` names a
/// binding, so the profile binds the Executor Module rather than the runtime handing
/// it in (finding D18) — and only a profile with an Island does, because a binding
/// that plays no role is refused (SB-22, D89).
fn bind_exec(p: &mut BindingProfile) {
    p.bindings.insert(id("exec"), ezsdr_kernel::binding::Binding { module: mref("ezsdr.test.executor").into(), feed: None, selector: BTreeMap::new(), profile: None });
}

/// Selects the test Link for every data link of `spec`: each graph link, then each
/// output feed, named by its ends (SB-25, D75, D76).
fn select_test_links(spec: &ExperimentSpec, profile: &mut BindingProfile) {
    let link = ModuleRef { id: mid("ezsdr.test.link"), version: ezsdr_kernel::module_api::Version::new(1, 0, 0) };
    let feeds = spec.outputs.iter().map(|o| (o.feed.port.clone(), PortRef { component: o.id.clone(), port: id("in") }));
    profile.placements.links = spec.graph.links.iter().map(|l| (l.from.clone(), l.to.clone())).chain(feeds).map(|(from, to)| LinkPlacement { link: link.clone().into(), from, to }).collect();
}

struct Fixture<'a> {
    registry: ModuleRegistry,
    kinds: EventKindRegistry,
    checks: AdmissionCheckRegistry,
    contracts: ContractRegistry,
    authorities: BTreeMap<Ident, AuthorityDescriptor>,
    executors: BTreeMap<Ident, ExecutorDescriptor>,
    sinks: BTreeMap<Ident, &'a dyn ezsdr_kernel::module_api::Sink>,
    is_session: bool,
}

impl<'a> Fixture<'a> {
    fn new() -> Fixture<'a> {
        Fixture {
            registry: registry(),
            kinds: kinds(),
            checks: AdmissionCheckRegistry::new(),
            contracts: ContractRegistry::with_standard_contracts(),
            // The test Provider's Authority descriptor under each name a fixture's
            // first resource takes (`profile_binding`). SB-22 reads only the one
            // `authority` names, so the others are inert.
            authorities: ["radio", "a", "cap", "line", "peripheral", "pps", "zsource", "island"]
                .into_iter()
                .map(|n| (id(n), AuthorityDescriptor { module: mref("ezsdr.test.provider"), governs: vec![ClockDomainId::HOST_MONOTONIC], pacing: Pacing::FreeRunning }))
                .collect(),
            executors: [(
                id("exec"),
                ExecutorDescriptor {
                    module: mref("ezsdr.test.executor"),
                    kind: ns("test.executor"),
                    memory_domains: vec![MemoryDomainId::local(0)],
                    impl_kinds: vec![ns("test.impl")],
                    capabilities: BTreeMap::new(),
                },
            )]
            .into_iter()
            .collect(),
            sinks: BTreeMap::new(),
            is_session: false,
        }
    }

    fn inputs(&'a self, providers: &'a BTreeMap<Ident, &'a dyn Provider>) -> CompileInputs<'a> {
        CompileInputs {
            registry: &self.registry,
            checks: &self.checks,
            kinds: &self.kinds,
            providers,
            authorities: &self.authorities,
            executors: &self.executors,
            contracts: &self.contracts,
            sinks: &self.sinks,
            is_session: self.is_session,
        }
    }
}

fn one_provider<'a>(name: &str, p: &'a dyn Provider) -> BTreeMap<Ident, &'a dyn Provider> {
    [(id(name), p)].into_iter().collect()
}

/// `collect_prepare` with the documents and inputs it now takes, for a test that
/// only cares about the reports (SB-41).
fn prepared(
    reports: Vec<(Ident, Result<PrepareReport, ezsdr_kernel::module_api::ModuleError>)>,
    fx: &Fixture<'_>,
    spec: &ExperimentSpec,
    profile: &ezsdr_kernel::binding::BindingProfile,
    providers: &BTreeMap<Ident, &dyn Provider>,
) -> Result<BTreeMap<Ident, PrepareReport>, ezsdr_kernel::plan::PrepareError> {
    // The caller's own Spec, and the admission `validate` produced for it. Hard-coding
    // `minimal_spec()` here meant every caller had MA-12 and the Spec's constraints
    // checked against a Spec it had not written, which is how a P0 on the crate's
    // headline coercion path survived two review passes and 287 green tests.
    let admission = validate(spec, profile, &fx.inputs(providers)).unwrap_or_else(|e| panic!("the caller's Spec validates: {e:?}"));
    collect_prepare(reports, spec, profile, &fx.inputs(providers), &admission)
}

fn validate_then_plan(spec: &ExperimentSpec, profile: &ezsdr_kernel::binding::BindingProfile, inputs: &ezsdr_kernel::plan::CompileInputs<'_>) -> Result<ezsdr_kernel::plan::ExecutionPlan, SpecError> {
    let admission = validate(spec, profile, inputs)?;
    plan(spec, profile, &admission, inputs)
}

// ---------------------------------------------------------------- envelope

#[test]
fn sb_10_version_one_validates() {
    let spec = minimal_spec();
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let result = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(result.is_admitted());
    assert_eq!(result.matched[&id("radio")], rid("radio"));
    assert_eq!(profile.version, 1);
}

#[test]
fn sb_47_version_two_refused_by_name() {
    let doc = serde_json::json!({ "version": 2, "resources": {} });
    assert_eq!(ExperimentSpec::from_json(&doc), Err(SpecError::UnsupportedVersion { found: 2, supported: vec![1] }));
    assert_eq!(BindingProfile::from_json(&serde_json::json!({ "version": 2 })), Err(SpecError::UnsupportedVersion { found: 2, supported: vec![1] }));
}

#[test]
fn sb_09_unknown_top_level_field_refused() {
    let doc = serde_json::json!({ "version": 1, "constants": { "a": 1 } });
    assert_eq!(ExperimentSpec::from_json(&doc), Err(SpecError::UnknownField { path: "constants".to_owned() }));
}

#[test]
fn sb_09_a_document_has_the_types_its_schema_gives() {
    // serde alone reads a list as a struct's members in order, and `{"word": null}` as the word.
    let refused = |doc: serde_json::Value| ExperimentSpec::from_json(&doc).expect_err("refused").to_string();
    assert_eq!(refused(serde_json::json!({ "version": 1, "graph": [{}, []] })), "OV-10: /graph is not of type \"object\", which the schema asks for");
    let mut spec = serde_json::to_value(minimal_spec()).unwrap();
    assert!(ExperimentSpec::from_json(&spec).is_ok());
    spec["resources"]["radio"]["requires"]["test.count"] = serde_json::json!(["eq", 2]);
    assert!(refused(spec.clone()).contains("/resources/radio/requires/test.count"));
    spec["resources"]["radio"] = serde_json::json!(["test.device", {}]);
    assert!(refused(spec).contains("/resources/radio"));
    let profile = serde_json::json!({ "version": 1, "bindings": { "radio": { "module": ["ezsdr.test.provider", null] } }, "authority": "radio" });
    let told = BindingProfile::from_json(&profile).expect_err("refused").to_string();
    assert!(told.starts_with("OV-10: /bindings/radio/module"), "{told}");
    let mut spec = serde_json::to_value(minimal_spec()).unwrap();
    spec["resources"]["radio"]["requires"]["test.count"] = serde_json::json!({ "kind": "eq", "value": 2 });
    assert!(ExperimentSpec::from_json(&spec).is_ok());
    spec["resources"]["radio"]["requires"]["test.count"] = serde_json::json!({ "kind": "range", "max": [] });
    // A scalar's own reader refuses this one, before the types are checked.
    assert!(refused(spec).contains("invalid type: sequence"));
    let session = serde_json::json!({ "version": 1, "graph": [{}, []] });
    assert!(ezsdr_kernel::session::SessionSpec::from_json(&session).expect_err("refused").to_string().starts_with("OV-10: /graph"));
    // What the schema leaves open stays open.
    let open = serde_json::json!({ "version": 1, "extensions": { "lab.notes": [1, [2, null]] } });
    assert!(ExperimentSpec::from_json(&open).is_ok());
}

#[test]
fn sb_30_a_check_that_panics_refuses() {
    use ezsdr_kernel::binding::{AdmissionCheck, AdmissionCheckRegistry, CheckStage, Violation};
    use ezsdr_kernel::spec::Namespace;
    use std::collections::BTreeMap;
    type Values = BTreeMap<ezsdr_kernel::spec::Ident, BTreeMap<ezsdr_kernel::spec::Key, Value>>;
    struct Panics(Namespace);
    impl AdmissionCheck for Panics {
        fn section(&self) -> &Namespace {
            &self.0
        }
        fn stages(&self) -> &[CheckStage] {
            &[CheckStage::Runtime]
        }
        fn check(&self, _: &serde_json::Value, _: &Values, _: &Values, _: CheckStage) -> Vec<Violation> {
            panic!("a check's own fault")
        }
    }
    let name = Namespace::parse("test.panics").unwrap();
    let mut checks = AdmissionCheckRegistry::new();
    checks.register(std::sync::Arc::new(Panics(name.clone())));
    let environment = BTreeMap::from([(name.clone(), serde_json::json!({}))]);
    let found = checks.run(&environment, &Values::new(), &Values::new(), CheckStage::Runtime);
    assert_eq!(found.iter().map(|v| (&v.check, v.reason.as_str())).collect::<Vec<_>>(), [(&name, "SB-30: the check panicked, so the values are not known to be allowed")]);
}

#[test]
fn sb_09_inputs_is_a_top_level_field() {
    // SB-20a (Phase 5, KE-1): `inputs` joins the closed top-level set; its entries are
    // `InputRef`s, refused by the deserialiser when they are not, and absent is empty.
    let bytes = [0u8; 8];
    let reference = ezsdr_kernel::manifest::ingest_input(Ident::parse("pong").unwrap(), ns("ezsdr.input"), format!("mem:{}", ezsdr_kernel::hash::ContentHash::of_bytes(&bytes)), &bytes);
    let listed = ExperimentSpec::from_json(&serde_json::json!({ "version": 1, "inputs": [reference] })).expect("a Spec may list its inputs");
    assert_eq!(listed.inputs, vec![reference]);
    let malformed = ExperimentSpec::from_json(&serde_json::json!({ "version": 1, "inputs": [{ "uri": 1 }] }));
    assert!(matches!(&malformed, Err(SpecError::Structural { reason }) if reason.starts_with("SB-9:")), "{malformed:?}");
    let absent = ExperimentSpec::from_json(&serde_json::json!({ "version": 1 })).unwrap();
    assert!(absent.inputs.is_empty());
}

#[test]
fn sb_20a_an_input_ref_refuses_a_produced_artifact_s_members_and_needs_a_hash() {
    let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&[0u8; 8]);
    let valid = serde_json::json!({ "id": "pong", "kind": "ezsdr.input", "uri": format!("mem:{hash}"), "hash": hash, "size_bytes": 8 });
    let extra = [("partial", serde_json::json!(false)), ("marks", serde_json::json!([])), ("continuity", serde_json::json!([]))];
    let mut cases: Vec<(String, serde_json::Value)> = extra
        .into_iter()
        .map(|(member, value)| {
            let mut input = valid.clone();
            input[member] = value;
            (format!("unknown field `{member}`"), input)
        })
        .collect();
    let mut unhashed = valid.clone();
    unhashed.as_object_mut().unwrap().remove("hash");
    cases.push(("missing field `hash`".to_owned(), unhashed));
    let mut null = valid.clone();
    null["hash"] = serde_json::Value::Null;
    cases.push(("invalid type: null".to_owned(), null));
    let listed = |input: &serde_json::Value| serde_json::json!({ "version": 1, "inputs": [input] });
    let scheduled = |input: &serde_json::Value| {
        serde_json::json!({ "version": 1, "schedule": [{
            "at": { "clock": "radio", "offset_ticks": 0 },
            "action": { "kind": "tx_burst", "target": ezsdr_kernel::event::Target::Resource { resource: Ident::parse("radio").unwrap(), path: "tx".to_owned() }, "waveform": input,
                "repeat": false, "late_policy": "send_asap_and_flag", "metadata": {} }
        }] })
    };
    ExperimentSpec::from_json(&listed(&valid)).expect("the five members");
    ExperimentSpec::from_json(&scheduled(&valid)).expect("the five members");
    ezsdr_kernel::session::SessionSpec::from_json(&listed(&valid)).expect("the five members");
    for (named, input) in &cases {
        for refused in
            [ExperimentSpec::from_json(&listed(input)).map(drop), ExperimentSpec::from_json(&scheduled(input)).map(drop), ezsdr_kernel::session::SessionSpec::from_json(&listed(input)).map(drop)]
        {
            assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.contains(named)), "{named}: {refused:?}");
        }
    }
}

#[test]
fn sb_20a_no_input_position_s_schema_holds_a_produced_artifact_s_record() {
    for (name, schema) in [
        ("experiment_spec", include_str!("../../../schemas/experiment_spec.v1.json")),
        ("session_spec", include_str!("../../../schemas/session_spec.v1.json")),
        ("action", include_str!("../../../schemas/action.v1.json")),
        ("action_template", include_str!("../../../schemas/action_template.v1.json")),
        ("dispatched", include_str!("../../../schemas/dispatched.v1.json")),
    ] {
        for record in ["ArtifactRef", "ArtifactMark", "ContinuityMap", "Gap"] {
            assert!(!schema.contains(&format!("\"{record}\"")) && !schema.contains(&format!("/{record}\"")), "{name} still holds {record}");
        }
    }
}

#[test]
fn sb_09_an_unknown_nested_field_is_refused() {
    // D73: the unknown-field rule holds at every object of a document, not only its
    // top level. The two fields D51 and D66 removed are the proof: a v1 document that
    // still carries one was silently reinterpreted — the field dropped — before.
    let link = serde_json::json!({
        "link": { "id": "ezsdr.test.link", "version": { "major": 1, "minor": 0, "patch": 0 } },
        "from": { "component": "a", "port": "out" },
        "to": { "component": "b", "port": "in" },
    });
    let mut stale = link.clone();
    stale["memory_domain"] = serde_json::json!({ "node": "local", "index": 0 });
    let doc = |l: serde_json::Value| serde_json::json!({ "version": 1, "authority": "radio", "placements": { "links": [l] } });
    assert!(BindingProfile::from_json(&doc(link)).is_ok(), "the current shape parses");
    assert!(matches!(
        BindingProfile::from_json(&doc(stale)),
        Err(SpecError::Structural { reason }) if reason.contains("unknown field `memory_domain`")
    ));
    let decl = serde_json::json!({
        "kind": "test.custom", "default": "continue", "severity": "info", "hot_layout": {}
    });
    let refused = serde_json::from_value::<ezsdr_kernel::policy::EventKindDecl>(decl);
    assert!(refused.is_err_and(|e| e.to_string().contains("unknown field `hot_layout`")));

    // The version a binding pins (D78) is an object too: a pre-release tag the type
    // does not model is refused, not rounded down to the release.
    let pre = serde_json::json!({ "major": 1, "minor": 0, "patch": 0, "pre": "rc1" });
    assert!(serde_json::from_value::<ezsdr_kernel::module_api::Version>(pre).is_err());
    // A tagged variant with no fields is written `Completed {}`, because serde does
    // not apply `deny_unknown_fields` to a unit variant of an internally tagged enum:
    // `{"kind":"completed","stage":"validate"}` read as `Completed` and dropped the
    // stage.
    let stray = serde_json::json!({ "kind": "completed", "stage": "validate" });
    assert!(serde_json::from_value::<ezsdr_kernel::run::Termination>(stray).is_err());
    let plain = serde_json::json!({ "kind": "completed" });
    assert_eq!(serde_json::from_value::<ezsdr_kernel::run::Termination>(plain.clone()).expect("parses"), ezsdr_kernel::run::Termination::Completed {});
    assert_eq!(serde_json::to_value(ezsdr_kernel::run::Termination::Completed {}).expect("writes"), plain);
}

#[test]
fn sb_49a_an_old_class_carrying_template_or_rule_is_refused() {
    // Pre-freeze item 3 (review P2-2, invariant 39): a parameter change states no
    // class in the template or the rule — the target's declaration is the only source
    // — so a document that still carries one is refused, never reinterpreted.
    let template = serde_json::json!({
        "kind": "update_parameter",
        "target": { "kind": "resource", "resource": "radio", "path": "" },
        "key": "test.gain",
        "value": 1.0,
        "class": "hardware_timed"
    });
    let refused = serde_json::from_value::<ActionTemplate>(template);
    assert!(refused.as_ref().is_err_and(|e| e.to_string().contains("unknown field `class`")), "an old class-carrying template is refused: {refused:?}");
    let current = serde_json::json!({
        "kind": "update_parameter",
        "target": { "kind": "resource", "resource": "radio", "path": "" },
        "key": "test.gain",
        "value": 1.0
    });
    assert!(serde_json::from_value::<ActionTemplate>(current).is_ok(), "the class-less template parses");

    for kind in ["update_parameter", "none"] {
        let refused = serde_json::from_value::<CompileRule>(serde_json::json!({ "kind": kind }));
        assert!(refused.as_ref().is_err_and(|e| e.to_string().contains("unknown variant")), "a removed rule is refused: {refused:?}");
    }
}

#[test]
fn sb_25_an_island_states_each_component_and_its_memory_domain() {
    // SB-25, MA-38 (spec 20, KH-2): an Island's entry `{ component, memory_domain }` is
    // the one statement of where a component runs. The removed `placements.components`
    // map and its `island` label are refused, never read and dropped (SB-9; invariant 39).
    let doc = |placements: serde_json::Value| serde_json::json!({ "version": 1, "authority": "radio", "placements": placements });
    let island = |entry: serde_json::Value| serde_json::json!({ "id": { "node": 0, "local": 0 }, "executor": "exec", "components": [entry] });
    let entry = serde_json::json!({ "component": "c", "memory_domain": { "node": 0, "local": 0 } });
    let parsed = BindingProfile::from_json(&doc(serde_json::json!({ "islands": [island(entry.clone())] }))).expect("an Island's entry parses");
    assert_eq!(parsed.placements.islands[0].components, [member("c")]);
    let beside = doc(serde_json::json!({
        "islands": [island(entry.clone())],
        "components": { "c": { "island": "island_0", "memory_domain": { "node": 0, "local": 0 } } }
    }));
    let refused = BindingProfile::from_json(&beside);
    assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.contains("unknown field `components`")), "{refused:?}");
    let mut labelled = entry;
    labelled["island"] = serde_json::json!("island_0");
    let refused = BindingProfile::from_json(&doc(serde_json::json!({ "islands": [island(labelled)] })));
    assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.contains("unknown field `island`")), "{refused:?}");
}

#[test]
fn sb_14_compute_expression_refused() {
    // v3's CONSTANTS is an unknown top-level field (SB-9).
    assert!(matches!(ExperimentSpec::from_json(&serde_json::json!({ "version": 1, "CONSTANTS": { "a": 1 } })), Err(SpecError::UnknownField { .. })));
    // and a `!COMPUTE(...)` value is just a string: there is no evaluation pass.
    let spec = ExperimentSpec::from_json(&serde_json::json!({
        "version": 1,
        "requirements": { "vocabularies": [{ "id": "test", "major": 1 }] },
        "resources": {
            "radio": {
                "kind": "test.device",
                "requires": { "test.count": { "kind": "eq", "value": "!COMPUTE(A - B)" } }
            }
        }
    }))
    .expect("a string is a scalar");
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    // It is never evaluated: it fails the key's declared kind instead (SB-6).
    assert!(matches!(validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)), Err(SpecError::KeyShape { .. })));
}

/// A Spec with an object at every closed position it has, and one at each free position.
fn every_position_spec() -> serde_json::Value {
    let input = serde_json::json!({ "id": "w", "kind": "test.waveform", "uri": "mem:w", "hash": ContentHash::of_bytes(b"w"), "size_bytes": 1, "channels": 1, "contract": "complex.sc16" });
    let at = serde_json::json!({ "clock": "radio", "offset_ticks": 0 });
    let port = |c: &str| serde_json::json!({ "component": c, "port": "rx" });
    let entry = |action: serde_json::Value| serde_json::json!({ "at": at, "action": action });
    serde_json::json!({
        "version": 1,
        "requirements": { "vocabularies": [{ "id": "test", "major": 1 }] },
        "resources": { "radio": { "kind": "test.device", "requires": {
            "test.a": { "kind": "eq", "value": 1 }, "test.b": { "kind": "range", "min": 1, "max": 2 }, "test.c": { "kind": "set", "values": [1] },
            "test.d": { "kind": "nearest", "value": 1 }, "test.f": { "kind": "present" }
        } } },
        "inputs": [input],
        "graph": {
            "components": { "c": {
                "id": "c", "ports": [{ "name": "in", "direction": "in", "contract": "complex.sc16" }],
                "params": [{ "key": "proc.p", "schema": {}, "update_class": "hardware_timed", "default": {} }],
                "timing": { "budget": { "duration": { "domain": { "node": 0, "local": 1 }, "ticks": 1 } } }, "requires": { "executor_kind": "any" },
                "impl": { "kind": "test.impl", "id": "x", "hash": ContentHash::of_bytes(b"c") }
            } },
            "links": [{ "from": port("radio"), "to": port("c"), "policy": "block", "capacity": 1 }]
        },
        "schedule": [
            entry(serde_json::json!({ "kind": "tx_burst", "target": { "kind": "resource", "resource": "radio", "path": "" }, "waveform": input, "repeat": false, "late_policy": "drop_and_flag", "metadata": { "test.m": {} } })),
            entry(serde_json::json!({ "kind": "set_timer", "target": { "kind": "component", "component": "c" }, "token": 1 })),
            entry(serde_json::json!({ "kind": "update_parameter", "target": { "kind": "output", "output": "rec" }, "key": "test.a", "value": {} })),
            entry(serde_json::json!({ "kind": "command", "target": { "kind": "resource", "resource": "radio" }, "ns": "test", "verb": "go", "params": { "test.p": {} } })),
            entry(serde_json::json!({ "kind": "stop", "target": null }))
        ],
        "outputs": [{ "id": "rec", "kind": "test.capture", "feed": { "port": port("radio"), "policy": "drop_oldest", "capacity": 1 }, "params": { "test.p": {} } }],
        "policies": { "failure": { "test.LOST": "continue" }, "coercion": { "test.a": "warn" }, "generated_waveforms": "count" },
        "extensions": { "ext.a": {} }
    })
}

/// The JSON pointers of `v`'s objects.
fn object_pointers(v: &serde_json::Value, at: String, out: &mut Vec<String>) {
    match v {
        serde_json::Value::Object(map) => {
            out.push(at.clone());
            map.iter().for_each(|(k, child)| object_pointers(child, format!("{at}/{k}"), out));
        }
        serde_json::Value::Array(items) => items.iter().enumerate().for_each(|(i, child)| object_pointers(child, format!("{at}/{i}"), out)),
        _ => {}
    }
}

#[test]
fn sb_09_the_placement_words_are_refused_at_every_closed_position() {
    // The shapes alone, with no look at the words: each of SB-13's withdrawn six, added as a member, is accepted only where a member is a name or content.
    let doc = every_position_spec();
    serde_json::from_value::<ExperimentSpec>(doc.clone()).expect("the document itself parses");
    let mut pointers = Vec::new();
    object_pointers(&doc, String::new(), &mut pointers);
    let words = ["placements", "placement", "executor", "memory_domain", "island", "environment"];
    let mut free = std::collections::BTreeSet::new();
    for pointer in &pointers {
        for word in words {
            // A map refuses a value of the wrong shape, so every sibling's shape is tried too.
            let siblings = doc.pointer(pointer).and_then(|o| o.as_object()).expect("an object").values().cloned();
            let accepted = siblings.chain([serde_json::json!(1), serde_json::json!({})]).any(|value| {
                let mut with = doc.clone();
                with.pointer_mut(pointer).and_then(|o| o.as_object_mut()).expect("an object").insert(word.to_owned(), value);
                serde_json::from_value::<ExperimentSpec>(with).is_ok()
            });
            if accepted {
                free.insert(pointer.clone());
            }
        }
    }
    let expected = [
        "/extensions",                          // namespaced content, keyed by name
        "/extensions/ext.a",                    // and its content
        "/graph/components",                    // component names
        "/graph/components/c/params/0/default", // a `Value` map's keys
        "/graph/components/c/params/0/schema",  // opaque content (MA-36)
        "/outputs/0/params/test.p",             // `Value` maps
        "/resources",                           // resource names
        "/schedule/0/action/metadata/test.m",
        "/schedule/2/action/value",
        "/schedule/3/action/params/test.p",
    ];
    assert_eq!(free.iter().map(String::as_str).collect::<Vec<_>>(), expected);
}

#[test]
fn sb_09_a_placement_word_is_an_ordinary_name() {
    // A name of the document is the author's: a resource `island`, a component `environment` with a port `executor`.
    let mut doc = every_position_spec();
    let radio = doc["resources"]["radio"].clone();
    let mut component = doc["graph"]["components"]["c"].clone();
    component["id"] = serde_json::json!("environment");
    component["ports"][0]["name"] = serde_json::json!("executor");
    doc["resources"] = serde_json::json!({ "island": radio });
    doc["graph"] = serde_json::json!({ "components": { "environment": component } });
    let spec = ExperimentSpec::from_json(&doc).expect("names, not placement");
    assert!(spec.resources.contains_key(&id("island")) && spec.graph.components.contains_key(&id("environment")));

    let spec = spec_with([(id("island"), resource("test.device", &[]))].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("island", &p);
    validate_then_plan(&spec, &profile_binding(&["island"]), &fx.inputs(&providers)).expect("the resource binds and plans");
}

#[test]
fn sb_09_a_spec_writing_needs_is_refused() {
    let doc = serde_json::json!({ "version": 1, "resources": { "radio": { "kind": "test.device", "needs": {} } } });
    let refused = ExperimentSpec::from_json(&doc);
    assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.starts_with("SB-9: unknown field `needs`")), "{refused:?}");
}

#[test]
fn sb_02_unknown_key_prefix_refused() {
    let mut spec = spec_with([(id("radio"), resource("test.device", &[("radio.rx.s0.sample_rate_hz", Constraint::Eq { value: Scalar::from(2) })]))].into_iter().collect());
    spec.requirements.vocabularies.clear();
    spec.requirements.vocabularies.push(ezsdr_kernel::spec::VocabularyReq { id: ns("test"), major: 1 });
    assert!(matches!(spec.check_key_prefixes(&registry()), Err(SpecError::UnknownKey { .. })));
    // The text quotes the key and gives the refusal's own reason.
    let text = |e: SpecError| e.to_string();
    assert_eq!(text(spec.check_key_prefixes(&registry()).unwrap_err()), r#"key "radio.rx.s0.sample_rate_hz" is not known: SB-2: no Vocabulary the Spec declares owns it"#);
    assert_eq!(text(ezsdr_kernel::spec::Key::parse("bad").unwrap_err()), r#"key "bad" is not known: SB-2: it is not a well-formed key"#);
}

/// The test registry with its keys split over two Vocabularies of one prefix (`test`@1 and
/// `test.b`@3, which declares `test.grid`), and, when `nested`, a third on the nested prefix
/// `test.deep` (@2, declaring `test.deep.count`).
fn split_registry(nested: bool) -> ModuleRegistry {
    let mut whole = test_vocabulary();
    let at = whole.keys.iter().position(|d| d.key.as_str() == "test.grid").expect("declared");
    let grid = whole.keys.remove(at);
    let vocabulary = |id: &str, prefix: &str, major: u32, keys: Vec<ezsdr_kernel::spec::KeyDecl>| ezsdr_kernel::module_api::VocabularyDescriptor {
        id: ns(id),
        version: ezsdr_kernel::module_api::Version::new(major, 0, 0),
        prefix: ns(prefix),
        keys,
        event_kinds: Vec::new(),
        verbs: Vec::new(),
        checks: Vec::new(),
    };
    let mut reg = ModuleRegistry::new();
    reg.register_vocabulary(whole).expect("fresh");
    reg.register_vocabulary(vocabulary("test.b", "test", 3, vec![grid.clone()])).expect("a second Vocabulary on the prefix");
    if nested {
        let count = ezsdr_kernel::spec::KeyDecl { key: key("test.deep.count"), ..grid };
        reg.register_vocabulary(vocabulary("test.deep", "test.deep", 2, vec![count])).expect("a nested prefix");
    }
    register_modules(&mut reg);
    reg
}

fn register_modules(reg: &mut ModuleRegistry) {
    reg.register(test_provider_descriptor(), Factories { provider: true, authority: true, ..Factories::default() }).expect("registers");
    reg.register(test_sink_descriptor(), Factories { sink: true, ..Factories::default() }).expect("registers");
    reg.register(support::test_executor_descriptor(), Factories { executor: true, ..Factories::default() }).expect("registers");
    reg.register(support::test_link_module_descriptor(), Factories { link: true, ..Factories::default() }).expect("registers");
    reg.register_link_descriptor(support::test_link_descriptor()).expect("registers the Link descriptor");
}

#[test]
fn sb_02_a_key_is_owned_by_the_vocabulary_that_declares_it() {
    // SB-2: the owner is the registered Vocabulary that declares the key, and the Spec must declare
    // that one; a declared id the key merely starts with is not its owner.
    let ask = |reg: &ModuleRegistry, declared: &[(&str, u32)], key_name: &str| {
        let mut spec = spec_with([(id("radio"), resource("test.device", &[(key_name, Constraint::Eq { value: Scalar::from(20) })]))].into_iter().collect());
        spec.requirements.vocabularies = declared.iter().map(|(v, major)| ezsdr_kernel::spec::VocabularyReq { id: ns(v), major: *major }).collect();
        spec.check_key_prefixes(reg).map(|()| spec)
    };
    let unknown = |r: Result<ExperimentSpec, SpecError>| matches!(r, Err(SpecError::UnknownKey { .. }));
    // One prefix, two Vocabularies: `test.grid` is `test.b`'s though `test` is its prefix.
    let shared = split_registry(false);
    assert!(unknown(ask(&shared, &[("test", 1)], "test.grid")), "declaring only `test` does not declare the owner `test.b`");
    assert!(ask(&shared, &[("test.b", 3)], "test.grid").is_ok(), "declaring the owner is enough, though its id is no prefix of the key's");
    assert!(ask(&shared, &[("test", 1)], "test.count").is_ok());
    assert!(unknown(ask(&shared, &[("test.b", 3)], "test.count")));
    // Nested prefixes: `test.deep.count` is `test.deep`'s.
    let nested = split_registry(true);
    assert!(unknown(ask(&nested, &[("test", 1)], "test.deep.count")));
    assert!(ask(&nested, &[("test", 1), ("test.deep", 2)], "test.deep.count").is_ok());
    // A key no registered Vocabulary declares is `validate`'s declaration check's to refuse (SB-2a),
    // as `sb_02_the_ext_owner_is_checked_at_every_key_position` pins.
    assert!(ask(&nested, &[("test", 1), ("test.deep", 2)], "test.deep.missing").is_ok());
}

#[test]
fn sb_22c_a_session_asking_a_shared_prefix_key_validates_and_declares_its_owner() {
    // RS-12 declares `test.b`@3 for `test.grid` and `validate` accepts that declaration.
    let mut fx = Fixture::new();
    fx.is_session = true;
    fx.registry = split_registry(false);
    let provider = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &provider);
    let no_sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = BTreeMap::new();
    let profile = profile_binding(&["radio"]);
    let ask: ezsdr_kernel::session::InitialRequests = [(id("radio"), [(key("test.grid"), Scalar::try_from(20.0).unwrap())].into_iter().collect())].into_iter().collect();
    let spec = ezsdr_kernel::session::implicit_spec(&profile, &fx.registry, &providers, &no_sinks, &ask).expect("derives");
    assert_eq!(spec.requirements.vocabularies, vec![ezsdr_kernel::spec::VocabularyReq { id: ns("test.b"), major: 3 }]);
    validate(&spec, &profile, &fx.inputs(&providers)).expect("the Session's own request validates");
    // The same Spec as a Spec Run's, declaring only `test`@1 (the Vocabulary whose prefix the key has).
    let mut run_spec = spec.clone();
    run_spec.requirements.vocabularies = vec![ezsdr_kernel::spec::VocabularyReq { id: ns("test"), major: 1 }];
    let e = validate(&run_spec, &profile, &fx.inputs(&providers)).expect_err("the owner is not declared");
    assert!(matches!(e, SpecError::UnknownKey { ref key, .. } if key == "test.grid"), "{e:?}");
    // Nested prefixes through `validate`: `test.deep.count` is `test.deep`'s, so a Spec declaring only
    // `test` is refused for it before any matching happens.
    fx.registry = split_registry(true);
    let mut deep = minimal_spec();
    deep.resources.get_mut(&id("radio")).expect("radio").requires.insert(key("test.deep.count"), Constraint::Eq { value: Scalar::from(1) });
    let e = validate(&deep, &profile, &fx.inputs(&providers)).expect_err("the owner `test.deep` is not declared");
    assert!(matches!(e, SpecError::UnknownKey { ref key, .. } if key == "test.deep.count"), "{e:?}");
}

// ---------------------------------------------------------------- matching

#[test]
fn sb_06_constraint_match_table() {
    let one = CapabilityValue::One { value: Scalar::from(4) };
    let range = CapabilityValue::Range { min: Scalar::from(2), max: Scalar::from(8) };
    let any = CapabilityValue::AnyOf { values: vec![Scalar::from(1), Scalar::from(4), Scalar::from(9)] };

    let eq4 = Constraint::Eq { value: Scalar::from(4) };
    assert_eq!(satisfies(&eq4, &one), Ok(true));
    assert_eq!(satisfies(&eq4, &range), Ok(true));
    assert_eq!(satisfies(&eq4, &any), Ok(true));
    assert_eq!(satisfies(&Constraint::Eq { value: Scalar::from(5) }, &one), Ok(false));
    assert_eq!(satisfies(&Constraint::Eq { value: Scalar::from(5) }, &any), Ok(false));

    let r = Constraint::Range { min: Some(Scalar::from(3)), max: Some(Scalar::from(5)) };
    let inverted = CapabilityValue::Range { min: Scalar::from(8), max: Scalar::from(2) };
    assert_eq!(satisfies(&Constraint::Range { min: Some(Scalar::from(0)), max: Some(Scalar::from(10)) }, &inverted), Ok(false), "a declared range in the wrong order holds nothing");
    assert_eq!(satisfies(&r, &one), Ok(true));
    assert_eq!(satisfies(&r, &range), Ok(true), "overlapping ranges");
    assert_eq!(satisfies(&r, &any), Ok(true));
    let disjoint = Constraint::Range { min: Some(Scalar::from(20)), max: Some(Scalar::from(30)) };
    assert_eq!(satisfies(&disjoint, &range), Ok(false));

    let set = Constraint::Set { values: vec![Scalar::from(4), Scalar::from(100)] };
    assert_eq!(satisfies(&set, &one), Ok(true));
    assert_eq!(satisfies(&set, &range), Ok(true));
    assert_eq!(satisfies(&set, &any), Ok(true));
    assert_eq!(satisfies(&Constraint::Set { values: vec![Scalar::from(100)] }, &one), Ok(false));

    // `nearest`: the declaration's ends hold the value, and a declared value lies within the bounds.
    let near = |value: i64, min: Option<i64>, max: Option<i64>| Constraint::Nearest { value: Scalar::from(value), min: min.map(Scalar::from), max: max.map(Scalar::from) };
    for (constraint, capability, met) in [
        (near(4, None, None), &one, true),
        (near(5, None, None), &one, false),
        (near(4, Some(5), None), &one, false),
        (near(5, None, None), &range, true),
        (near(1, None, None), &range, false),
        (near(9, None, None), &range, false),
        (near(5, Some(9), None), &range, false),
        (near(5, Some(7), Some(3)), &range, false),
        (near(5, None, None), &any, true),
        (near(0, None, None), &any, false),
        (near(10, None, None), &any, false),
        (near(5, Some(8), None), &any, true),
        (near(5, Some(5), Some(8)), &any, false),
    ] {
        assert_eq!(satisfies(&constraint, capability), Ok(met), "{constraint} against {capability}");
    }
    let reversed = Constraint::Range { min: Some(Scalar::from(7)), max: Some(Scalar::from(3)) };
    assert_eq!(satisfies(&reversed, &range), Ok(false), "bounds in the wrong order hold nothing");

    assert_eq!(satisfies(&Constraint::Present {}, &one), Ok(true));
}

#[test]
fn sb_06_key_shape_mismatch() {
    let p = TestProvider::new("radio", 2);
    let (fx, providers, profile) = (Fixture::new(), one_provider("radio", &p), profile_binding(&["radio"]));
    let asked = |value: Scalar| {
        let mut spec = minimal_spec();
        spec.resources.get_mut(&id("radio")).unwrap().requires.insert(key("test.flag"), Constraint::Eq { value });
        validate(&spec, &profile, &fx.inputs(&providers))
    };
    assert!(matches!(asked(Scalar::Int(1)), Err(SpecError::KeyShape { .. })));
    assert!(asked(Scalar::from(true)).is_ok());
}

#[test]
fn sb_07_coercible_key_consults_provider() {
    let spec = spec_with([(id("radio"), resource("test.device", &[("test.grid", Constraint::Eq { value: Scalar::try_from(19.5).unwrap() })]))].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let result = validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect("validates");
    assert_eq!(p.coerce_calls.load(std::sync::atomic::Ordering::Relaxed), 1, "coerce is called once");
    assert_eq!(result.coercions_preview.len(), 1);
    assert_eq!(result.coercions_preview[0].coercion.applied, Value::num(20.0).unwrap());
}

#[test]
fn sb_07_non_coercible_key_fails_directly() {
    let spec = spec_with([(id("radio"), resource("test.device", &[("test.count", Constraint::Eq { value: Scalar::from(9) })]))].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let result = validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect("validates");
    assert!(!result.is_admitted());
    assert_eq!(p.coerce_calls.load(std::sync::atomic::Ordering::Relaxed), 0, "coerce is not called");
    assert_eq!(result.rejected.len(), 1);
    assert_eq!(result.rejected[0].key, key("test.count"));
}

#[test]
fn sb_45_coercion_policy_chain() {
    let decl = KeyDecl { key: key("test.grid"), indexed: None, kind: ValueKind::Num, coercible: true, coercion_default: CoercionPolicy::Reject, update_class: None };
    // A Session warns, whatever the Vocabulary's default says.
    assert_eq!(coercion_policy(None, true, Some(&decl)), CoercionPolicy::Warn);
    // A Spec Run takes the Vocabulary's default.
    assert_eq!(coercion_policy(None, false, Some(&decl)), CoercionPolicy::Reject);
    // A Spec override wins over both.
    assert_eq!(coercion_policy(Some(CoercionPolicy::Accept), false, Some(&decl)), CoercionPolicy::Accept);
    // With no declaration at all, `warn`.
    assert_eq!(coercion_policy(None, false, None), CoercionPolicy::Warn);
}

#[test]
fn x7_non_local_ids_are_refused() {
    // D91: X7 said v4.0 refuses any id whose node is not LOCAL, and only
    // `ClockRegistry::register` checked it.
    // In a document, `NodeId`'s deserialiser refuses it at any depth.
    let doc = serde_json::json!({
        "version": 1,
        "authority": "radio",
        "placements": { "islands": [{ "id": { "node": 7, "local": 0 }, "executor": "exec", "components": [] }] }
    });
    let refused = BindingProfile::from_json(&doc);
    assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.contains("X7: v4.0 accepts only node 0")), "{refused:?}");
    // A Rust caller cannot build one: `NodeId`'s field is private, so `LOCAL` and this
    // deserialiser are its only values, and `validate` needs no X7 check of its own.
}

#[test]
fn sb_35_no_single_instance() {
    // Two instances each declaring test.count: 2, a requirement of at least 4.
    // Each is a resource of its own (a binding that plays no role is refused, D89),
    // and neither instance alone satisfies its request: the matcher never adds the
    // two together (SB-35).
    let needs_four = || resource("test.device", &[("test.count", Constraint::Range { min: Some(Scalar::from(4)), max: None })]);
    let spec = spec_with([(id("radio"), needs_four()), (id("radio2"), needs_four())].into_iter().collect());
    let fx = Fixture::new();
    let a = TestProvider::new("radio", 2);
    let b = TestProvider::new("radio2", 2);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("radio"), &a as &dyn Provider), (id("radio2"), &b as &dyn Provider)].into_iter().collect();
    // Two devices, so the two bindings carry two descriptions (SB-3).
    let mut profile = distinct_instances(profile_binding(&["radio"]), &["radio"]);
    profile.bindings.insert(
        id("radio2"),
        ezsdr_kernel::binding::Binding { module: mref("ezsdr.test.provider").into(), feed: None, selector: [(id("instance"), Value::from("radio2".to_owned()))].into_iter().collect(), profile: None },
    );
    let result = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(matches!(
        result.into_result(),
        Err(SpecError::NoSingleInstance { name, constraint })
            if name == id("radio") && constraint.contains("at least")
    ));
}

#[test]
fn sb_34_sub_resource_binding() {
    let spec = spec_with([(id("line"), resource("test.line", &[("test.count", Constraint::Eq { value: Scalar::from(2) })]))].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("line", &p);
    let result = validate(&spec, &profile_binding(&["line"]), &fx.inputs(&providers)).expect("validates");
    assert_eq!(result.matched[&id("line")], rid("radio/0"), "bound to the sub-resource's path");
}

#[test]
fn sb_34_two_resources_one_instance() {
    let spec = spec_with([(id("a"), resource("test.device", &[])), (id("b"), resource("test.line", &[]))].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &p as &dyn Provider), (id("b"), &p as &dyn Provider)].into_iter().collect();
    let result = validate(&spec, &profile_binding(&["a", "b"]), &fx.inputs(&providers)).expect("validates");
    assert_eq!(result.matched[&id("a")], rid("radio"));
    assert_eq!(result.matched[&id("b")], rid("radio/0"));
}

#[test]
fn sb_39_the_guard_covers_every_matched_entry() {
    // SB-39's guard over `matched` as a whole, since the Manifest records it (SB-38):
    // each resource has an entry naming a node its instance declares, and no key is
    // not a resource (D107).
    let spec = spec_with([(id("peripheral"), resource("test.device", &[]))].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("peripheral", &p);
    let profile = profile_binding(&["peripheral"]);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    plan(&spec, &profile, &admission, &fx.inputs(&providers)).expect("this Run's");
    let report = || PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let tampered = |edit: &dyn Fn(&mut ezsdr_kernel::binding::AdmissionResult)| {
        let mut a = admission.clone();
        edit(&mut a);
        a
    };
    for (stale, want) in [
        (
            tampered(&|a| {
                a.matched.remove(&id("peripheral"));
            }),
            "peripheral has no matched node",
        ),
        (
            tampered(&|a| {
                a.matched.insert(id("peripheral"), rid("elsewhere/0"));
            }),
            "is not one its bound instance declares",
        ),
        (
            tampered(&|a| {
                a.matched.insert(id("spare"), rid("radio/1"));
            }),
            "spare is not a resource of this Spec",
        ),
    ] {
        let reason = refusal(plan(&spec, &profile, &stale, &fx.inputs(&providers)));
        assert!(reason.contains("SB-39") && reason.contains(want), "{reason}");
        let err = collect_prepare(vec![(id("peripheral"), Ok(report()))], &spec, &profile, &fx.inputs(&providers), &stale).expect_err("refused");
        let ezsdr_kernel::plan::PrepareError::Violations(v) = err else { panic!("violations") };
        assert!(v.iter().any(|x| x.reason.contains(want)), "{v:?}");
    }
}

#[test]
fn sb_41_a_resource_with_no_report_is_refused() {
    // One report per fragment (SB-41). A resource with none — not prepared, or a report
    // for another fragment only — had every per-resource check of `collect_prepare`
    // skipped in silence (D105).
    let spec = minimal_spec();
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("admitted");
    let report = || PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    for reports in [vec![], vec![(id("other"), Ok(report()))]] {
        let err = collect_prepare(reports, &spec, &profile, &fx.inputs(&providers), &admission).expect_err("refused");
        let ezsdr_kernel::plan::PrepareError::Violations(v) = err else { panic!("violations") };
        assert!(v.iter().any(|x| x.reason == "SB-41: no PrepareReport for fragment radio"), "{v:?}");
    }
    collect_prepare(vec![(id("radio"), Ok(report()))], &spec, &profile, &fx.inputs(&providers), &admission).expect("one report, listed");
}

#[test]
fn sb_41_sink_reports_are_required() {
    let mut spec = minimal_spec();
    spec.outputs.push(output("rec"));
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    let sink = cf32_sink();
    let mut fx = Fixture::new();
    fx.sinks.insert(id("rec"), &sink);
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).unwrap();
    let report = |name: &str| (id(name), Ok(PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() }));
    let err = collect_prepare(vec![report("radio")], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("one report per lifecycle fragment");
    assert!(matches!(err, ezsdr_kernel::plan::PrepareError::Violations(v)
        if v.iter().any(|x| x.reason == "SB-41: no PrepareReport for fragment rec")));
    collect_prepare(vec![report("radio"), report("rec")], &spec, &profile, &fx.inputs(&providers), &admission).expect("complete reports are accepted");
}

#[test]
fn sb_37_matching_follows_binding() {
    // Two bound instances with different capabilities; the matcher uses the bound
    // instance's, not the union.
    let spec = spec_with([(id("radio"), resource("test.device", &[("test.count", Constraint::Eq { value: Scalar::from(8) })]))].into_iter().collect());
    let fx = Fixture::new();
    let small = TestProvider::new("small", 2);
    let big = TestProvider::new("big", 8);
    let bound_small = one_provider("radio", &small);
    let bound_big = one_provider("radio", &big);
    assert!(!validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&bound_small)).expect("validates").is_admitted());
    assert!(validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&bound_big)).expect("validates").is_admitted());
}

// ---------------------------------------------------------------- admission checks

#[test]
fn sb_30_admission_check_runs_at_three_points() {
    // SB-30's obligation is that the Kernel runs the registered checks at three
    // points, so the test has to go through those points. Calling
    // `AdmissionCheckRegistry::run` three times with three stage arguments proves only
    // that the registry dispatches on its own argument — the three call sites could
    // all be missing and it would still pass (D39).
    let ceiling = |max: f64| -> BTreeMap<Namespace, serde_json::Value> { [(ns("test.limits"), serde_json::json!({ "max_grid": max }))].into_iter().collect() };
    let asking = |v: f64| {
        let mut r = resource("test.device", &[]);
        r.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(v).unwrap() });
        let mut spec = spec_with([(id("radio"), r)].into_iter().collect());
        spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
        spec
    };
    let mut fx = Fixture::new();
    fx.checks.register(std::sync::Arc::new(TestLimitsCheck::new()));
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);

    // 1. `validate`, against the **requested** configuration.
    let mut profile = profile_binding(&["radio"]);
    profile.environment = ceiling(20.0);
    let over = validate(&asking(40.0), &profile, &fx.inputs(&providers)).expect("runs");
    assert!(!over.is_admitted(), "validate ran the check");
    assert_eq!(over.violations[0].check, ns("test.limits"));

    // 2. `collect_prepare`, against the **applied** one. 19.5 is inside the ceiling and
    //    the Provider snaps it to 20.0, which is not: the value only becomes illegal
    //    once it is applied, which is why SB-30 needs this second point at all.
    let mut tight = profile_binding(&["radio"]);
    tight.environment = ceiling(19.9);
    let spec = asking(19.5);
    let admission = validate(&spec, &tight, &fx.inputs(&providers)).expect("runs");
    assert!(admission.is_admitted(), "the requested value is inside the ceiling");
    let report = PrepareReport {
        effective: [(key("test.grid"), Value::num(20.0).unwrap())].into_iter().collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion {
            key: key("test.grid"),
            requested: Value::num(19.5).unwrap(),
            applied: Value::num(20.0).unwrap(),
            reason: "snapped to a multiple of 20".to_owned(),
        }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let err = collect_prepare(vec![(id("radio"), Ok(report))], &spec, &tight, &fx.inputs(&providers), &admission).expect_err("prepare ran the check against the applied configuration");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = err else { panic!("violations") };
    assert!(v.iter().any(|x| x.check == ns("test.limits")), "{v:?}");

    // 3. A Session Action, through the one admission path (RS-16, RS-17). The
    //    runtime point's kernel call site is the coordinator's `admit_with`
    //    (`KC-24`); the class check lives there too, so this test drives the check
    //    set and the coercion policy alone.
    let env = ceiling(20.0);
    let spec_coercion = BTreeMap::new();
    let admitter = ezsdr_kernel::session::Admitter { checks: &fx.checks, environment: &env, spec_coercion: &spec_coercion, registry: &fx.registry, is_session: true };
    let proposed: BTreeMap<Key, Value> = [(key("test.grid"), Value::num(30.0).unwrap())].into_iter().collect();
    let violations = admitter.admit(&BTreeMap::new(), &[(id("radio"), proposed.clone())].into_iter().collect(), &[], CheckStage::Runtime).expect_err("the runtime point ran the check");
    assert_eq!(violations[0].check, ns("test.limits"));
    assert_eq!(violations[0].requested, Some(Value::num(30.0).unwrap()));
}

#[test]
fn sb_31_unregistered_section_is_informational() {
    let checks = AdmissionCheckRegistry::new();
    let environment: BTreeMap<Namespace, serde_json::Value> = [(ns("vendor.thing"), serde_json::json!({ "anything": [1, 2, 3] }))].into_iter().collect();
    assert!(checks.run(&environment, &BTreeMap::new(), &BTreeMap::new(), CheckStage::Validate).is_empty());
    // And it is still recorded verbatim (SB-27) — in `environment`, which is what
    // the Manifest carries. `section()` is the **Kernel's** reader and serves only
    // SB-26's four names, so that a Kernel read of a Vocabulary's section is not
    // expressible (OV-21).
    let profile = BindingProfile { version: 1, bindings: BTreeMap::new(), authority: id("radio"), placements: Placements::default(), environment: environment.clone() };
    assert_eq!(profile.environment.get(&ns("vendor.thing")), environment.get(&ns("vendor.thing")));
    assert!(profile.section("vendor.thing").is_none(), "not a section the Kernel reads");
    for name in ezsdr_kernel::binding::KERNEL_SECTIONS {
        assert!(profile.section(name).is_none(), "{name} is readable but absent here");
    }
}

#[test]
fn sb_31_a_section_under_a_known_prefix_must_be_a_known_one() {
    // A misspelt `sim.chanel` completed a Run of all zeros: the section was kept as information and its check never ran.
    let spec = minimal_spec();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let mut fx = Fixture::new();
    fx.checks.register(std::sync::Arc::new(SectionCheck(ns("test.sect"))));
    fx.checks.register(std::sync::Arc::new(SectionCheck(ns("test.other"))));
    let with = |names: &[&str]| {
        let mut profile = profile_binding(&["radio"]);
        profile.environment = names.iter().map(|n| (ns(n), serde_json::json!({}))).collect();
        profile
    };
    let refusals = |fx: &Fixture<'_>, names: &[&str]| -> Vec<String> { validate(&spec, &with(names), &fx.inputs(&providers)).expect("runs").violations.iter().map(ToString::to_string).collect() };

    // A checked section, another Module's own, and a name that only shares letters with a prefix.
    let kept = with(&["test.sect", "vendor.thing", "testing.x", "ext.x"]);
    validate_then_plan(&spec, &kept, &fx.inputs(&providers)).expect("admitted");

    for name in ["test.sec", "test"] {
        assert_eq!(refusals(&fx, &[name]), [format!("ezsdr.environment: SB-31: the `test` Vocabulary has no environment section `{name}`; it has test.other, test.sect")]);
    }
    for name in ["ezsdr.evnts", "ezsdr"] {
        assert_eq!(refusals(&fx, &[name]), [format!("ezsdr.environment: SB-31: the Kernel has no environment section `{name}`; it has ezsdr.arm_order, ezsdr.events, ezsdr.time")]);
    }
    // D14, D12: the two withdrawn Kernel sections are refused; the wiring one names a free section.
    assert_eq!(
        refusals(&fx, &["ezsdr.rf_path"]),
        [
            "ezsdr.environment: SB-31: the Kernel has no environment section `ezsdr.rf_path`; it has ezsdr.arm_order, ezsdr.events, ezsdr.time; write the wiring in a section nothing checks, such as `lab.setup`"
        ]
    );
    assert_eq!(
        refusals(&fx, &["ezsdr.capture"]),
        ["ezsdr.environment: SB-31: the Kernel has no environment section `ezsdr.capture`; it has ezsdr.arm_order, ezsdr.events, ezsdr.time; remove it, nothing recorded what it asked for"]
    );
    // The descriptor's `checks` lists `test.limits`, and no check is registered for it.
    assert_eq!(
        refusals(&Fixture::new(), &["test.limits"]),
        ["ezsdr.environment: SB-31: the `test` Vocabulary declares the environment section `test.limits`, but this build registered no check for it"]
    );
    assert_eq!(refusals(&Fixture::new(), &["test.sec"]), ["ezsdr.environment: SB-31: the `test` Vocabulary has no environment section `test.sec`; it has none"]);
    assert_eq!(refusals(&fx, &["test.a", "test.b"]).len(), 2);

    // `plan` refuses it on its own (SB-39).
    let admission = validate(&spec, &with(&[]), &fx.inputs(&providers)).expect("validates");
    let err = plan(&spec, &with(&["test.sec"]), &admission, &fx.inputs(&providers)).expect_err("plan runs the rule again");
    assert!(matches!(&err, SpecError::Violation(v) if v.reason.contains("test.sec")), "{err:?}");

    // Vocabularies that nest: the longest matching prefix owns the name.
    let mut deep = test_vocabulary();
    (deep.id, deep.prefix) = (ns("test.deep"), ns("test.deep"));
    (deep.keys, deep.event_kinds, deep.verbs, deep.checks) = Default::default();
    fx.registry.register_vocabulary(deep).expect("fresh");
    fx.checks.register(std::sync::Arc::new(SectionCheck(ns("test.deep.sect"))));
    assert_eq!(refusals(&fx, &["test.deep.x"]), ["ezsdr.environment: SB-31: the `test.deep` Vocabulary has no environment section `test.deep.x`; it has test.deep.sect"]);
    assert_eq!(refusals(&fx, &["test.x"]), ["ezsdr.environment: SB-31: the `test` Vocabulary has no environment section `test.x`; it has test.other, test.sect"]);
}

/// A check on `section` that never refuses.
struct SectionCheck(ezsdr_kernel::spec::Namespace);

impl ezsdr_kernel::binding::AdmissionCheck for SectionCheck {
    fn section(&self) -> &ezsdr_kernel::spec::Namespace {
        &self.0
    }

    fn stages(&self) -> &[CheckStage] {
        &[CheckStage::Runtime]
    }

    fn check(
        &self,
        _: &serde_json::Value,
        _: &BTreeMap<ezsdr_kernel::spec::Ident, BTreeMap<ezsdr_kernel::spec::Key, ezsdr_kernel::spec::Value>>,
        _: &BTreeMap<ezsdr_kernel::spec::Ident, BTreeMap<ezsdr_kernel::spec::Key, ezsdr_kernel::spec::Value>>,
        _: CheckStage,
    ) -> Vec<ezsdr_kernel::binding::Violation> {
        Vec::new()
    }
}

#[test]
#[should_panic(expected = "SB-29: a check cannot be registered against the Kernel's section ezsdr.arm_order")]
fn sb_29_a_check_cannot_be_registered_against_a_kernel_section() {
    // `ezsdr.arm_order` is one of SB-26's five sections: RS-25a keeps a child's copy of a section a runtime check reads equal to its parent's, and `for_child_run` edits this one.
    AdmissionCheckRegistry::new().register(std::sync::Arc::new(SectionCheck(ns("ezsdr.arm_order"))));
}

#[test]
#[should_panic(expected = "SB-29: a check cannot be registered against the Kernel's section ezsdr.other")]
fn sb_29_a_check_cannot_be_registered_under_ezsdr() {
    // SB-31 refuses every `ezsdr.` section but SB-26's five, so such a check could never run.
    AdmissionCheckRegistry::new().register(std::sync::Arc::new(SectionCheck(ns("ezsdr.other"))));
}

#[test]
fn sb_29_a_check_on_a_vocabulary_section_registers() {
    let mut checks = AdmissionCheckRegistry::new();
    checks.register(std::sync::Arc::new(SectionCheck(ns("vendor.thing"))));
    let environment: BTreeMap<Namespace, serde_json::Value> = [(ns("vendor.thing"), serde_json::json!({}))].into_iter().collect();
    assert!(checks.run(&environment, &BTreeMap::new(), &BTreeMap::new(), CheckStage::Runtime).is_empty());
}

// ---------------------------------------------------------------- the pipeline

#[test]
fn sb_39_arm_order_follows_edges() {
    let nodes = vec![id("a"), id("b"), id("c")];
    let edges = vec![(id("a"), id("b")), (id("a"), id("c"))];
    assert_eq!(arm_order(&nodes, &edges), Ok(vec![id("a"), id("b"), id("c")]));
    // Ties by name, whatever the input order.
    let nodes = vec![id("c"), id("b"), id("a")];
    assert_eq!(arm_order(&nodes, &edges), Ok(vec![id("a"), id("b"), id("c")]));
}

#[test]
fn sb_39_arm_order_deduplicates_edges_and_keeps_cycle_path_order() {
    let nodes = vec![id("a"), id("b"), id("c")];
    let duplicate_edges = vec![(id("a"), id("b")), (id("a"), id("b"))];
    assert_eq!(arm_order(&nodes, &duplicate_edges), Ok(vec![id("a"), id("b"), id("c")]));

    // The diagnostic lists unresolved fragments in their original input order.
    let nodes = vec![id("b"), id("a"), id("c")];
    let cycle = vec![(id("a"), id("b")), (id("b"), id("a")), (id("b"), id("a"))];
    assert_eq!(arm_order(&nodes, &cycle), Err(SpecError::ArmCycle { path: "b -> a".to_owned() }));

    assert_eq!(arm_order(&[id("a")], &[(id("a"), id("a"))]), Err(SpecError::ArmCycle { path: "a".to_owned() }));
}

#[test]
fn sb_39_arm_cycle_refused() {
    let nodes = vec![id("a"), id("b")];
    let edges = vec![(id("a"), id("b")), (id("b"), id("a"))];
    assert!(matches!(arm_order(&nodes, &edges), Err(SpecError::ArmCycle { .. })));
}

#[test]
fn sb_39_a_provider_fragment_carries_the_matched_request() {
    // SB-44 and MA-12 require `prepare` to report the same coercions `coerce` did
    // for the same request. The fragment used to carry the binding's selector
    // alone, so no Provider could see a request at all and the MA-12 test had to
    // hand-build one (finding D32).
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.count"), Constraint::Eq { value: Scalar::from(2) });
    let spec = spec_with([(id("radio"), req)].into_iter().collect());
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let built = validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect("plans");

    let fragment = built.fragments.iter().find(|f| f.id == id("radio")).expect("a fragment");
    assert!(fragment.content.get("selector").is_some(), "the selector is still there");
    let requested: ezsdr_kernel::module_api::Requested = serde_json::from_value(fragment.content["requested"].clone()).expect("a request");
    // The node the matcher bound, and the constraints the Spec asked of it.
    assert_eq!(requested.resource, rid("radio"));
    assert_eq!(requested.constraints.get(&key("test.count")), Some(&Constraint::Eq { value: Scalar::from(2) }));
}

#[test]
fn sb_39_a_sink_and_an_island_fragment_carry_their_declarations() {
    // SB-39 (forward audit 28, decision 6): a Sink fragment's content is its `OutputReq`,
    // a Session's implicit one included (SB-22c), and an Island fragment's its
    // `IslandDecl` — what the capture Sink (HD-9) and the coordinator parse.
    let sink = cf32_sink();
    let mut fx = Fixture::new();
    fx.sinks = [(id("rec"), &sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let content = |plan: &ezsdr_kernel::plan::ExecutionPlan, name: &str| plan.fragments.iter().find(|f| f.id == id(name)).expect("a fragment").content.clone();

    let mut spec = minimal_spec();
    let mut rec = output("rec");
    rec.params.insert(key("test.count"), Value::from(3));
    spec.outputs.push(rec.clone());
    let mut component = support::source_component(support::cf32());
    component.timing.budget = Some(ezsdr_kernel::time::RelativeBudget::new(ezsdr_kernel::time::Duration::new(ClockDomainId::HOST_MONOTONIC, 1_000_000)).expect("a positive budget"));
    spec.graph.components.insert(id("source"), component);
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    bind_exec(&mut profile);
    let placed = IslandDecl {
        components: vec![member("source")],
        affinity: Some(vec![1, 3]),
        rt_policy: Some(ezsdr_kernel::module_api::RtPolicy { sched: "fifo".to_owned(), priority: 50 }),
        ..island(3, "exec")
    };
    profile.placements.islands = vec![placed.clone()];
    select_test_links(&spec, &mut profile);
    let built = validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect("plans");
    assert_eq!(serde_json::from_value::<OutputReq>(content(&built, "rec")).expect("an OutputReq"), rec);
    assert_eq!(serde_json::from_value::<IslandDecl>(content(&built, "island_3")).expect("an IslandDecl"), placed);

    // A Session's Sink fragment carries the implicit Spec's output (SB-T2 row 2).
    fx.is_session = true;
    let mut session = profile_binding(&["radio"]);
    session.bindings.insert(id("rec"), ezsdr_kernel::binding::Binding { feed: Some(radio_feed(4)), ..bind("ezsdr.test.sink") });
    let implicit = ezsdr_kernel::session::implicit_spec(&session, &fx.registry, &providers, &fx.sinks, &Default::default()).expect("derives");
    select_test_links(&implicit, &mut session);
    let built = validate_then_plan(&implicit, &session, &fx.inputs(&providers)).expect("the Session plans");
    assert_eq!(serde_json::from_value::<OutputReq>(content(&built, "rec")).expect("an OutputReq"), output("rec"));
}

#[test]
fn sb_40_the_plan_carries_no_transfer_costs() {
    // The Core neither measures nor uses transfer costs, so the plan has no field for
    // one: a plan document naming `transfer_costs` does not parse.
    let spec = minimal_spec();
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let plan = validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect("plans");
    let mut doc = serde_json::to_value(&plan).expect("serialises");
    serde_json::from_value::<ezsdr_kernel::plan::ExecutionPlan>(doc.clone()).expect("round-trips");
    doc["transfer_costs"] = serde_json::json!([]);
    serde_json::from_value::<ezsdr_kernel::plan::ExecutionPlan>(doc).expect_err("no such field");
}

#[test]
fn sb_41_prepare_reports_one_per_fragment() {
    // SB-41 (spec 20, KH-1; spec 27 §3): the reports are `prepare`'s one result, each
    // filed under the fragment it was handed in with. Handed in as c, a, b, each comes
    // back under its own fragment, and the three values of the one key all three name
    // are all kept: no merged map exists to lose two of them.
    let names = ["a", "b", "c"];
    let spec = spec_with(names.iter().map(|n| (id(n), resource("test.device", &[]))).collect());
    let profile = distinct_instances(profile_binding(&names), &names);
    let devices: Vec<TestProvider> = names.iter().zip(1..).map(|(n, count)| TestProvider::new(n, count)).collect();
    let providers: BTreeMap<Ident, &dyn Provider> = names.iter().zip(&devices).map(|(n, p)| (id(n), p as &dyn Provider)).collect();
    let report = |count: i64| PrepareReport { effective: [(key("test.count"), Value::from(count))].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let handed = vec![(id("c"), report(3)), (id("a"), report(1)), (id("b"), report(2))];
    let reports = prepared(handed.iter().cloned().map(|(f, r)| (f, Ok(r))).collect(), &Fixture::new(), &spec, &profile, &providers).expect("one report per fragment");
    assert_eq!(reports, handed.into_iter().collect::<BTreeMap<_, _>>());
}

#[test]
fn sb_42_fragment_failure_fails_the_transaction() {
    let ok = || PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    // The double's injected failure at `prepare`, without a full PrepareContext.
    let provider = TestProvider::new("c", 2).failing_at(FailAt::Prepare);
    assert_eq!(provider.fail_at, FailAt::Prepare);
    let err = ezsdr_kernel::module_api::ModuleError::rejected("injected failure at Prepare");
    let reports = vec![(id("a"), Ok(ok())), (id("b"), Ok(ok())), (id("c"), Err(err))];
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let spec = minimal_spec();
    let failed = prepared(reports, &fx, &spec, &profile_binding(&["radio"]), &providers).expect_err("the whole transaction fails");
    assert!(
        matches!(
            failed,
            ezsdr_kernel::plan::PrepareError::Fragment { ref fragment, .. } if *fragment == id("c")
        ),
        "the third fragment failed, and the error names it: {failed:?}"
    );
}

#[test]
fn sb_16_spec_time_resolves_at_arm() {
    // A schedule entry holding a TxBurst template at offset 1000 in a 20 Msps stream.
    let template = ActionTemplate::TxBurst {
        target: support::target("radio/tx/0"),
        waveform: ezsdr_kernel::manifest::InputRef {
            id: id("wave"),
            kind: ns("test.waveform"),
            uri: "memory://wave".to_owned(),
            hash: some_hash("wave"),
            size_bytes: 16,
            channels: None,
            contract: None,
        },
        repeat: false,
        late_policy: LatePolicy::SendAsapAndFlag,
        metadata: BTreeMap::new(),
    };
    let entry = ScheduleEntry { at: SpecTime { clock: id("radio"), offset_ticks: 1000 }, action: template.clone() };
    // The Spec validates with no time field: a Spec cannot name a ClockDomainId.
    let json = serde_json::to_value(&entry).expect("serialises");
    assert!(json["action"].get("at").is_none(), "the template carries no time (RS-49a)");
    assert!(template.is_timed());

    // SB-16: the `clock` names **a resource this Spec declares**. Nothing read
    // `spec.schedule` at all, so an entry whose clock was bound to nothing passed
    // `from_json`, `validate` and `plan` and left no trace in the plan.
    let mut spec = minimal_spec();
    spec.schedule.push(entry.clone());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    assert!(validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)).is_ok(), "`radio` is a declared resource");
    let mut dangling = minimal_spec();
    dangling.schedule.push(ScheduleEntry { at: SpecTime { clock: id("no_such_resource"), offset_ticks: 1000 }, action: template.clone() });
    let err = validate(&dangling, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect_err("the clock names nothing");
    assert!(matches!(&err, SpecError::Structural { reason } if reason.contains("SB-16")), "{err:?}");

    // SB-16 (item 3): the target names something the Spec declares **in its role**:
    // an undeclared output, an undeclared component, and a resource path outside the
    // grammar are each refused; a component the Spec declares in its graph is a
    // target the schedule may name (KC-23).
    use ezsdr_kernel::event::Target;
    for (target, declared) in [
        (Target::Output { output: id("missing") }, false),
        (Target::Component { component: id("proc") }, true),
        (Target::Component { component: id("missing") }, false),
        (Target::Resource { resource: id("radio"), path: "a//b".to_owned() }, false),
    ] {
        let mut bad = minimal_spec();
        bad.graph.components.insert(id("proc"), support::source_component(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id")));
        bad.schedule.push(ScheduleEntry { at: SpecTime { clock: id("radio"), offset_ticks: 0 }, action: ActionTemplate::Stop { target: Some(target.clone()) } });
        let result = validate(&bad, &profile_binding(&["radio"]), &fx.inputs(&providers));
        if declared {
            result.expect("the graph declares this component");
            continue;
        }
        let err = result.expect_err("the target names nothing in its role");
        assert!(matches!(&err, SpecError::Structural { reason } if reason.contains("SB-16")), "{target}: {err:?}");
    }
}

#[test]
fn sb_15_link_policy_is_mandatory() {
    // Both fields are mandatory in the type itself: a link with no policy or no
    // capacity does not parse.
    let no_policy = serde_json::json!({
        "from": { "component": "a", "port": "out" },
        "to": { "component": "b", "port": "in" },
        "capacity": 4
    });
    assert!(serde_json::from_value::<ezsdr_kernel::spec::LinkReq>(no_policy).is_err());
    let no_capacity = serde_json::json!({
        "from": { "component": "a", "port": "out" },
        "to": { "component": "b", "port": "in" },
        "policy": "block"
    });
    assert!(serde_json::from_value::<ezsdr_kernel::spec::LinkReq>(no_capacity).is_err());
}

#[test]
fn sb_15_link_contract_and_sink_policy() {
    let contracts = ContractRegistry::with_standard_contracts();
    let cf32 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let sc16 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.sc16").expect("id");
    assert!(contracts.check_link(&cf32, &sc16).is_err(), "mismatched contracts (SC-3)");

    let decl = ezsdr_kernel::stream::DataLinkDecl {
        id: DataLinkId::local(0),
        from: PortRef { component: id("rx"), port: id("out") },
        to: PortRef { component: id("recorder"), port: id("in") },
        contract: cf32,
        policy: BackPressure::Block,
        capacity: 4,
    };
    assert!(ezsdr_kernel::stream::check_sink_link(&decl, true).is_err(), "Block into a Sink (SC-21)");
}

#[test]
fn sb_15_a_bound_resource_port_is_a_link_endpoint() {
    // Vision §7's own correct diagram is `PHY component -> SampleStream -> Radio
    // Port`. Before a Resource declared its Ports, a `PortRef` naming a resource
    // resolved to no contract and `plan()` refused the link twice — once as an
    // MA-22 cycle and once as "touches an unplaced component" — so a Spec could not
    // connect a Provider's stream to its graph at all (finding D31).
    //
    // SB-15 says the port is one the **bound node** declares. The double's device
    // root and its lines both declare a port named `rx` with *different* contracts
    // (`cf32` on the root, `sc16` on a line), so this test can tell which node the
    // contract came from: a resource of kind `test.line` binds a line, and its `rx`
    // must resolve to `sc16`.
    let sc16 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.sc16").expect("id");
    let cf32 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let link_into = |consumer: &ezsdr_kernel::contract::DataContractId| {
        let mut spec = minimal_spec();
        spec.resources.insert(id("line0"), resource("test.line", &[]));
        spec.graph.components.insert(id("proc"), support::recorder_component(consumer.clone()));
        spec.graph.links.push(ezsdr_kernel::spec::LinkReq {
            from: PortRef { component: id("line0"), port: id("rx") },
            to: PortRef { component: id("proc"), port: id("in") },
            policy: BackPressure::DropOldest,
            capacity: 4,
        });
        spec
    };
    let mut profile = profile_binding(&["radio", "line0"]);
    bind_exec(&mut profile);
    profile.placements.islands.push(IslandDecl { id: IslandId::local(0), executor: id("exec"), components: vec![member("proc")], affinity: None, rt_policy: None });
    select_test_links(&link_into(&sc16), &mut profile);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("radio"), &p as &dyn Provider), (id("line0"), &p as &dyn Provider)].into_iter().collect();

    // A consumer that takes `sc16` matches the **line's** contract, so it plans.
    let planned = validate_then_plan(&link_into(&sc16), &profile, &fx.inputs(&providers));
    assert!(planned.is_ok(), "a resource endpoint is admissible: {planned:?}");

    // A consumer that takes `cf32` matches the **root's** contract. It must be
    // refused by SC-3: accepting it would mean the port was resolved on a node the
    // resource is not bound to — a link the Kernel calls compatible and the hardware
    // will not honour.
    let wrong_contract = validate(&link_into(&cf32), &profile, &fx.inputs(&providers)).expect_err("SC-3 refuses it");
    // The message names `sc16` as the producer, which is the proof: the contract came
    // from the bound line, not from the root the resource is not bound to.
    assert!(
        matches!(&wrong_contract, SpecError::Structural { reason }
            if reason.contains("ezsdr.stream.sc16") && reason.contains("not accepted")),
        "{wrong_contract:?}"
    );

    // SB-15: an endpoint that names no declared port is refused, on a resource as on
    // a component.
    let mut wrong_port = link_into(&sc16);
    // A name the node declares no port under. Not `tx`: the double declares one, for
    // the `PHY -> Radio Port` direction, and a fixture that names a real port would
    // stop testing SB-15's refusal.
    wrong_port.graph.links[0].from.port = id("no_such_port");
    assert!(matches!(validate(&wrong_port, &profile, &fx.inputs(&providers)), Err(SpecError::Structural { .. })));
}

#[test]
fn ma_10_memory_domains_are_validated_for_every_provider_tree_node() {
    let spec = minimal_spec();
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();

    let no_root_domain = TestProvider::new("radio", 2).with_root_memory_domains(Vec::new());
    let providers = one_provider("radio", &no_root_domain);
    let err = validate(&spec, &profile, &fx.inputs(&providers)).expect_err("root has a port");
    assert!(
        matches!(&err, SpecError::Structural { reason }
        if reason.contains("MA-10") && reason.contains("radio")),
        "{err:?}"
    );

    // The bound Spec resource is the root; the malformed line remains unbound.
    let malformed_unbound = TestProvider::new("radio", 2).with_line_memory_domains(1, Vec::new());
    let providers = one_provider("radio", &malformed_unbound);
    let err = validate(&spec, &profile, &fx.inputs(&providers)).expect_err("an unbound node in the Provider tree still has a port");
    assert!(
        matches!(&err, SpecError::Structural { reason }
        if reason.contains("MA-10") && reason.contains("radio/1")),
        "{err:?}"
    );

    let portless = TestProvider::new("radio", 2).with_portless_child();
    let providers = one_provider("radio", &portless);
    validate(&spec, &profile, &fx.inputs(&providers)).expect("an empty declaration is valid on a portless structural node");
}

#[test]
fn ma_39_resource_domains_follow_bound_nodes_and_cover_resource_endpoints() {
    let sc16 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.sc16").expect("id");

    // The requested line binds radio/1 (count 2), not its sibling radio/0 (count 1).
    // Only the bound node's domain 2 matches the Island's singleton domain.
    let mut resource_to_component = minimal_spec();
    resource_to_component.resources.insert(id("line0"), resource("test.line", &[("test.count", Constraint::Eq { value: Scalar::from(2) })]));
    resource_to_component.graph.components.insert(id("recorder"), support::recorder_component(sc16.clone()));
    resource_to_component.graph.links.push(ezsdr_kernel::spec::LinkReq {
        from: PortRef { component: id("line0"), port: id("rx") },
        to: PortRef { component: id("recorder"), port: id("in") },
        policy: BackPressure::DropOldest,
        capacity: 4,
    });
    let mut profile = profile_binding(&["radio", "line0"]);
    bind_exec(&mut profile);
    let mut recorder = member("recorder");
    recorder.memory_domain = MemoryDomainId::local(2);
    profile.placements.islands.push(IslandDecl { id: IslandId::local(0), executor: id("exec"), components: vec![recorder], affinity: None, rt_policy: None });
    select_test_links(&resource_to_component, &mut profile);
    let provider = TestProvider::new("radio", 2).with_asymmetric_lines(1, 2).with_line_memory_domains(0, vec![MemoryDomainId::local(1)]).with_line_memory_domains(1, vec![MemoryDomainId::local(2)]);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("radio"), &provider as &dyn Provider), (id("line0"), &provider as &dyn Provider)].into_iter().collect();
    let mut fx = Fixture::new();
    fx.executors.get_mut(&id("exec")).expect("exec").memory_domains = vec![MemoryDomainId::local(0), MemoryDomainId::local(2)];
    let admission = validate(&resource_to_component, &profile, &fx.inputs(&providers)).expect("validates");
    assert_eq!(admission.matched[&id("line0")], rid("radio/1"));
    plan(&resource_to_component, &profile, &admission, &fx.inputs(&providers)).expect("the bound node's domain 2 reaches the component");

    // Component -> Resource uses the test Provider's In port (`tx`); domain 2 is
    // not connected to the component's domain 0.
    let mut component_to_resource = minimal_spec();
    component_to_resource.resources.insert(id("line0"), resource("test.line", &[]));
    component_to_resource.graph.components.insert(id("source"), support::source_component(sc16.clone()));
    component_to_resource.graph.links.push(ezsdr_kernel::spec::LinkReq {
        from: PortRef { component: id("source"), port: id("out") },
        to: PortRef { component: id("line0"), port: id("tx") },
        policy: BackPressure::DropOldest,
        capacity: 4,
    });
    let mut profile = profile_binding(&["radio", "line0"]);
    bind_exec(&mut profile);
    profile.placements.islands.push(IslandDecl { id: IslandId::local(0), executor: id("exec"), components: vec![member("source")], affinity: None, rt_policy: None });
    select_test_links(&component_to_resource, &mut profile);
    let provider = TestProvider::new("radio", 2).with_line_memory_domains(0, vec![MemoryDomainId::local(2)]);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("radio"), &provider as &dyn Provider), (id("line0"), &provider as &dyn Provider)].into_iter().collect();
    let refused = validate_then_plan(&component_to_resource, &profile, &fx.inputs(&providers)).expect_err("an In port in an unreachable memory domain is refused");
    assert!(
        matches!(&refused, SpecError::Structural { reason }
        if reason.contains("MA-39") && reason.contains("every producer domain")),
        "{refused:?}"
    );

    // Resource -> Resource also ends at the test Provider's In port. Capabilities
    // bind distinct children; the selected Link bridges 1 <-> 0.
    let mut resource_to_resource = minimal_spec();
    resource_to_resource.resources.insert(id("line0"), resource("test.line", &[("test.count", Constraint::Eq { value: Scalar::from(1) })]));
    resource_to_resource.resources.insert(id("line1"), resource("test.line", &[("test.count", Constraint::Eq { value: Scalar::from(2) })]));
    resource_to_resource.graph.links.push(ezsdr_kernel::spec::LinkReq {
        from: PortRef { component: id("line0"), port: id("rx") },
        to: PortRef { component: id("line1"), port: id("tx") },
        policy: BackPressure::DropOldest,
        capacity: 4,
    });
    let mut profile = profile_binding(&["radio", "line0", "line1"]);
    select_test_links(&resource_to_resource, &mut profile);
    let provider = TestProvider::new("radio", 2).with_asymmetric_lines(1, 2).with_line_memory_domains(0, vec![MemoryDomainId::local(1)]).with_line_memory_domains(1, vec![MemoryDomainId::local(0)]);
    let providers: BTreeMap<Ident, &dyn Provider> =
        [(id("radio"), &provider as &dyn Provider), (id("line0"), &provider as &dyn Provider), (id("line1"), &provider as &dyn Provider)].into_iter().collect();
    validate_then_plan(&resource_to_resource, &profile, &fx.inputs(&providers)).expect("the selected Link connects the bound producer and consumer");

    let provider = TestProvider::new("radio", 2).with_asymmetric_lines(1, 2).with_line_memory_domains(0, vec![MemoryDomainId::local(2)]).with_line_memory_domains(1, vec![MemoryDomainId::local(0)]);
    let providers: BTreeMap<Ident, &dyn Provider> =
        [(id("radio"), &provider as &dyn Provider), (id("line0"), &provider as &dyn Provider), (id("line1"), &provider as &dyn Provider)].into_iter().collect();
    let refused = validate_then_plan(&resource_to_resource, &profile, &fx.inputs(&providers)).expect_err("the selected Link cannot connect domain 2 to domain 0");
    assert!(matches!(&refused, SpecError::Structural { reason } if reason.contains("MA-39")), "{refused:?}");
}

#[test]
fn ma_39_sink_feed_rejects_a_resource_domain_set_only_partly_reached() {
    let mut spec = minimal_spec();
    spec.outputs.push(output("capture0"));
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.insert(id("capture0"), bind("ezsdr.test.sink"));
    select_test_links(&spec, &mut profile);
    let provider = TestProvider::new("radio", 2).with_root_memory_domains(vec![MemoryDomainId::local(0), MemoryDomainId::local(2)]);
    let providers = one_provider("radio", &provider);
    let sink = TestSink::new(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id")).reading(vec![MemoryDomainId::local(1)]);
    let mut fx = Fixture::new();
    fx.sinks.insert(id("capture0"), &sink);
    let refused = validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect_err("domain 0 converts but domain 2 does not");
    assert!(
        matches!(&refused, SpecError::Structural { reason }
        if reason.contains("MA-39") && reason.contains("every producer domain")),
        "{refused:?}"
    );
}

#[test]
fn sb_17_capture_without_a_sink_refused() {
    let mut spec = minimal_spec();
    spec.outputs.push(ezsdr_kernel::spec::OutputReq {
        id: id("capture0"),
        kind: ns("test.capture"),
        feed: ezsdr_kernel::spec::SinkFeed { port: PortRef { component: id("radio"), port: id("rx") }, policy: BackPressure::DropOldest, capacity: 4 },
        params: BTreeMap::new(),
    });
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    // SB-22: the output id has no binding, so there is no Sink to serve it. This is
    // now checkable on the **Spec** path, which is what D17 was about.
    assert!(matches!(validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)), Err(SpecError::Structural { .. })));
}

#[test]
fn sb_22_an_output_id_needs_no_derived_address() {
    // A Sink's source is `{output}`, so no `sink/<output>` address has to fit a
    // ResourceId's 256 bytes: a long output id is an output id like any other (#16).
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let sink = cf32_sink();
    for len in [251, 252, 512] {
        let name = "a".repeat(len);
        let mut spec = minimal_spec();
        spec.outputs.push(output(&name));
        let mut profile = profile_binding(&["radio"]);
        profile.bindings.insert(id(&name), bind("ezsdr.test.sink"));
        let mut fx = Fixture::new();
        fx.sinks.insert(id(&name), &sink);
        let result = validate(&spec, &profile, &fx.inputs(&providers));
        assert!(result.expect("validates").is_admitted(), "{len}");
    }
}

#[test]
fn sb_17_the_sink_must_write_the_kind_and_consume_the_contract() {
    // MA-25 through SB-17: a bound Sink that serves the output's slot still has to write
    // the artifact kind the output asks for and consume what its source port carries.
    let mut spec = minimal_spec();
    spec.outputs.push(output("rec"));
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let with = |sink: &TestSink| {
        let mut fx = Fixture::new();
        fx.sinks = [(id("rec"), sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
        validate(&spec, &profile, &fx.inputs(&providers)).map(|_| ())
    };
    with(&cf32_sink()).expect("a Sink writing test.capture from cf32");
    let reason = refusal(with(&cf32_sink().writing(vec![ns("test.other")])));
    assert!(reason.contains("SB-17: output rec wants artifact kind test.capture, which its Sink does not write"), "{reason}");
    let deaf = TestSink::new(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.other").expect("id"));
    let reason = refusal(with(&deaf));
    assert!(reason.contains("which its Sink does not consume"), "{reason}");
}

#[test]
fn sb_08_the_test_vocabulary_names_no_radio_word() {
    // OV-21: the matcher is proven generic by a double whose keys are exactly these.
    let keys: BTreeSet<String> = support::test_vocabulary().keys.iter().map(|k| k.key.to_string()).collect();
    // `test.tx_clock` is spec 19 §0's (Phase 7, KG-4's tests); `test.list` is item 3's
    // List-kind carrier (review P2-2); `test.item` is SB-2a's numbered declaration.
    let want: BTreeSet<String> = ["test.count", "test.grid", "test.flag", "test.gain", "test.tx_clock", "test.list", "test.item"].map(str::to_owned).into();
    assert_eq!(keys, want);
}

#[test]
fn sb_12_a_resource_has_no_extensions_member() {
    // D13: nothing read it, so a document that writes it is refused.
    let mut doc = serde_json::to_value(minimal_spec()).expect("serialises");
    doc["resources"] = serde_json::json!({ "radio": { "kind": "test.device", "extensions": { "ext.a": {} } } });
    let refused = ExperimentSpec::from_json(&doc).expect_err("an unknown member");
    assert_eq!(refused.to_string(), "SB-9: unknown field `extensions`, expected `kind` or `requires`");
}

#[test]
fn sb_20_extensions_reach_the_manifest_verbatim() {
    // The Kernel copies `extensions` into the Manifest's `spec` section and reads none
    // of it: the section's body is the document, and its hash covers the content.
    let content = serde_json::json!({ "nested": { "a": [1, 2, 3] }, "s": "opaque" });
    let mut spec = minimal_spec();
    spec.extensions.insert(ns("vendor.thing"), content.clone());
    let section = ezsdr_kernel::manifest::SpecSection::of(&spec, None).expect("hashes");
    assert_eq!(section.body["extensions"]["vendor.thing"], content);
    let without = ezsdr_kernel::manifest::SpecSection::of(&minimal_spec(), None).expect("hashes");
    assert_ne!(section.hash, without.hash, "the hash covers the extension");
}

#[test]
fn sb_18_unregistered_event_kind_refused() {
    let mut spec = minimal_spec();
    spec.policies.failure.insert(ezsdr_kernel::event::EventKind::parse("test.RX_OVERFLOWS").expect("parses"), Reaction::Stop);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let err = validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect_err("refused");
    assert!(err.to_string().contains("RX_OVERFLOWS"), "the refusal names the kind: {err}");
}

#[test]
fn sb_27_environment_portability() {
    // One Spec, two BindingProfiles differing only in `environment`: both compile,
    // the Spec hash is equal and the binding hashes differ.
    let spec = minimal_spec();
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);

    let mut sim = profile_binding(&["radio"]);
    sim.environment.insert(ns("lab.setup"), serde_json::json!({ "wiring": "none" }));
    let mut lab = profile_binding(&["radio"]);
    lab.environment.insert(ns("lab.setup"), serde_json::json!({ "wiring": "cable", "attenuator_db": 30 }));
    lab.environment.insert(ns("sim.channel"), serde_json::json!({ "model": "awgn" }));

    assert!(validate(&spec, &sim, &fx.inputs(&providers)).expect("validates").is_admitted());
    assert!(validate(&spec, &lab, &fx.inputs(&providers)).expect("validates").is_admitted());
    assert_eq!(ContentHash::of(&spec).expect("hashes"), ContentHash::of(&spec).expect("hashes"), "the Spec hash does not depend on the profile");
    assert_ne!(ContentHash::of(&sim).expect("hashes"), ContentHash::of(&lab).expect("hashes"), "the binding hashes differ");
}

#[test]
fn ma_41_execution_class_table() {
    use ezsdr_kernel::module_api::ExecutionClass;
    assert_eq!(ExecutionClass::derive(Pacing::FreeRunning), ExecutionClass::Simulation);
    assert_eq!(ExecutionClass::derive(Pacing::WallPaced), ExecutionClass::RealtimeEmulation);
    assert_eq!(ExecutionClass::derive(Pacing::Device), ExecutionClass::Hardware);
    assert!(!ExecutionClass::Hardware.may_claim_determinism());
    assert!(ExecutionClass::Simulation.may_claim_determinism());
}

#[test]
fn rs_12_a_session_compiles_through_the_whole_pipeline() {
    // RS-12: `connect()` runs the whole pipeline of SB-37, and the implicit Spec
    // must survive every stage of it — not just `validate`.
    let sink = TestSink::new(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id"));
    let sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = [(id("recorder"), &sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    let mut fx = Fixture::new();
    fx.is_session = true;
    fx.sinks = sinks.clone();
    let mut profile = profile_binding(&["radio"]);
    // The recorder is bound, not placed, so the profile owes no Island for it.
    profile.bindings.insert(
        id("recorder"),
        ezsdr_kernel::binding::Binding {
            module: mref("ezsdr.test.sink").into(),
            feed: Some(ezsdr_kernel::spec::SinkFeed { port: PortRef { component: id("radio"), port: id("rx") }, policy: BackPressure::DropOldest, capacity: 4 }),
            selector: BTreeMap::new(),
            profile: None,
        },
    );
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let spec = ezsdr_kernel::session::implicit_spec(&profile, &fx.registry, &providers, &sinks, &Default::default()).expect("builds the implicit Spec");
    // The recorder's feed is a data link like any other and needs a selected Link
    // (SB-25, D75); the implicit Spec does not read `placements`.
    select_test_links(&spec, &mut profile);
    let result = validate(&spec, &profile, &fx.inputs(&providers)).expect("a Session validates");
    assert!(result.is_admitted());
    let built = validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect("a Session plans");
    // MA-25, MA-30: the Sink is its own fragment, prepared and stepped in its own
    // right, and never a component inside an Island.
    assert!(built.fragments.iter().any(|f| f.role == Role::Sink && f.id == id("recorder")));
    assert_eq!(built.class, ezsdr_kernel::module_api::ExecutionClass::Simulation);
    // D75: the feed is in the plan's links, so the coordinator creates a Link for it
    // (MA-27a); it is numbered after the graph's links, of which a Session has none.
    let feed: Vec<_> = built.links.iter().filter(|l| l.to.component.as_str() == "recorder").collect();
    assert_eq!(feed.len(), 1, "{:?}", built.links);
    assert_eq!(feed[0].id, ezsdr_kernel::id::DataLinkId::local(spec.graph.links.len() as u32));
}

#[test]
fn rs_12_a_multi_role_module_is_bound_once_per_role() {
    // D87: in a Session the profile, not the Module's role list, says which role a
    // binding plays. A Provider+Sink Module used to be unbindable under any
    // arrangement: bound once it became both a resource and an output, and bound
    // twice every binding still demanded a Provider instance.
    let rr = mref("ezsdr.test.radio_recorder");
    let mut fx = Fixture::new();
    fx.is_session = true;
    let mut both = support::test_provider_descriptor();
    both.id = rr.id.clone();
    both.roles.push(Role::Sink);
    fx.registry.register(both, Factories { provider: true, sink: true, authority: true, ..Factories::default() }).expect("a Module may hold several roles (MA-1)");
    let sink = TestSink::new(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id")).with_module(rr.clone());
    let sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = [(id("rec"), &sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    fx.sinks = sinks.clone();
    // `radio` is the Authority too, so its descriptor names the same Module (SB-22f).
    fx.authorities.get_mut(&id("radio")).expect("radio").module = rr.clone();
    let p = TestProvider::new("radio", 2).with_module(rr.clone());
    let providers = one_provider("radio", &p);
    let feed = ezsdr_kernel::spec::SinkFeed { port: PortRef { component: id("radio"), port: id("rx") }, policy: BackPressure::DropOldest, capacity: 4 };
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.get_mut(&id("radio")).expect("bound").module = rr.clone().into();
    profile.bindings.insert(id("rec"), ezsdr_kernel::binding::Binding { module: rr.clone().into(), feed: Some(feed.clone()), selector: BTreeMap::new(), profile: None });
    // Bound once per role: `radio` is the resource, `rec` the output.
    let spec = ezsdr_kernel::session::implicit_spec(&profile, &fx.registry, &providers, &sinks, &Default::default()).expect("builds the implicit Spec");
    assert_eq!(spec.resources.keys().collect::<Vec<_>>(), [&id("radio")]);
    assert_eq!(spec.outputs.iter().map(|o| &o.id).collect::<Vec<_>>(), [&id("rec")]);
    select_test_links(&spec, &mut profile);
    let built = validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect("the Session plans with one fragment per role");
    assert!(built.fragments.iter().any(|f| f.role == Role::Provider && f.id == id("radio")));
    assert!(built.fragments.iter().any(|f| f.role == Role::Sink && f.id == id("rec")));

    // Bound once with a `feed`, the name plays Sink only — not a resource and an
    // output at once — and its feed then names a resource that is not there.
    let mut once = profile_binding(&[]);
    once.bindings.insert(id("radio"), ezsdr_kernel::binding::Binding { module: rr.clone().into(), feed: Some(feed), selector: BTreeMap::new(), profile: None });
    let sinks_once: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = [(id("radio"), &sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    let spec = ezsdr_kernel::session::implicit_spec(&once, &fx.registry, &providers, &sinks_once, &Default::default()).expect("builds");
    assert!(spec.resources.is_empty() && spec.outputs.len() == 1, "{spec:?}");

    // A Provider+Executor Module (an RFNoC-style device) bound as `radio` and, named
    // by an Island, as `fpga`: the Island's name plays Executor, so `fpga` is not a
    // resource and needs no Provider instance.
    let px = mref("ezsdr.test.radio_fpga");
    let mut device = support::test_provider_descriptor();
    device.id = px.id.clone();
    device.roles.push(Role::Executor);
    fx.registry.register(device, Factories { provider: true, executor: true, authority: true, ..Factories::default() }).expect("registers");
    let p2 = TestProvider::new("radio", 2).with_module(px.clone());
    let providers2 = one_provider("radio", &p2);
    let mut fpga = profile_binding(&["radio"]);
    fpga.bindings.get_mut(&id("radio")).expect("bound").module = px.clone().into();
    fpga.bindings.insert(id("fpga"), ezsdr_kernel::binding::Binding { module: px.into(), feed: None, selector: BTreeMap::new(), profile: None });
    fpga.placements.islands.push(IslandDecl { id: ezsdr_kernel::id::IslandId::local(0), executor: id("fpga"), components: Vec::new(), affinity: None, rt_policy: None });
    let no_sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = BTreeMap::new();
    let spec = ezsdr_kernel::session::implicit_spec(&fpga, &fx.registry, &providers2, &no_sinks, &Default::default()).expect("the Island's executor name is not a resource");
    assert_eq!(spec.resources.keys().collect::<Vec<_>>(), [&id("radio")]);
    // A `feed` on that executor binding would give the name a second role: the
    // derivation reads the Island's name first (SB-T2 row 1), and `validate` refuses the
    // stray feed (SB-22g).
    let mut fed = fpga.clone();
    fed.bindings.get_mut(&id("fpga")).expect("bound").feed =
        Some(ezsdr_kernel::spec::SinkFeed { port: PortRef { component: id("radio"), port: id("rx") }, policy: BackPressure::DropOldest, capacity: 4 });
    let fed_spec = ezsdr_kernel::session::implicit_spec(&fed, &fx.registry, &providers2, &no_sinks, &Default::default()).expect("derives");
    let px = mref("ezsdr.test.radio_fpga");
    fx.authorities.get_mut(&id("radio")).expect("radio").module = px.clone();
    let exec = fx.executors[&id("exec")].clone();
    fx.executors.insert(id("fpga"), ExecutorDescriptor { module: px, ..exec });
    let refused = validate(&fed_spec, &fed, &fx.inputs(&providers2));
    assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.contains("SB-22g: binding fpga carries `feed` and fills no Sink slot")), "{refused:?}");
    // A `feed` on a Module without the Sink role is a role error, as for the other
    // two roles, not a missing instance.
    let mut not_a_sink = profile_binding(&["radio"]);
    not_a_sink.bindings.get_mut(&id("radio")).expect("bound").feed = fed.bindings[&id("fpga")].feed.clone();
    let refused = ezsdr_kernel::session::implicit_spec(&not_a_sink, &fx.registry, &one_provider("radio", &TestProvider::new("radio", 2)), &no_sinks, &Default::default());
    assert!(matches!(&refused, Err(SpecError::WrongBindingRole { expected, .. }) if expected == "Sink"), "{refused:?}");
}

#[test]
fn ma_39_plan_admits_a_real_graph_and_refuses_a_misplaced_component() {
    // The admission calls are wired into `plan()`; proved on a non-empty graph, not
    // only on the degenerate one every other `plan()` test uses.
    let mut fx = Fixture::new();
    let _ = &mut fx;
    let contract = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let mut spec = minimal_spec();
    // `proc` produces and `recorder` consumes: SB-15a checks the directions, so the
    // producer needs an `out` port. Before SB-15a this fixture linked `in` to `in`.
    spec.graph.components.insert(id("proc"), support::source_component(contract.clone()));
    spec.graph.components.insert(id("recorder"), support::recorder_component(contract));
    spec.graph.links.push(ezsdr_kernel::spec::LinkReq {
        from: PortRef { component: id("proc"), port: id("out") },
        to: PortRef { component: id("recorder"), port: id("in") },
        policy: BackPressure::DropOldest,
        capacity: 4,
    });
    let mut profile = profile_binding(&["radio"]);
    bind_exec(&mut profile);
    profile.placements.islands.push(IslandDecl { id: IslandId::local(0), executor: id("exec"), components: vec![member("proc"), member("recorder")], affinity: None, rt_policy: None });
    select_test_links(&spec, &mut profile);
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let planned = validate_then_plan(&spec, &profile, &fx.inputs(&providers));
    assert!(planned.is_ok(), "{planned:?}");

    // D83's one namespace lets two Islands name one Executor: that is sharing an
    // Executor instance (MA-38), not a collision.
    let mut shared = profile.clone();
    shared.placements.islands[0].components = vec![member("proc")];
    shared.placements.islands.push(IslandDecl { id: IslandId::local(1), components: vec![member("recorder")], ..shared.placements.islands[0].clone() });
    let planned = validate_then_plan(&spec, &shared, &fx.inputs(&providers));
    assert!(planned.is_ok_and(|p| { p.fragments.iter().filter(|f| f.role == Role::Executor).count() == 2 }));

    // D85: an Island's fragment id `island_<n>` is part of the one namespace, so a
    // resource of that name is refused at validate rather than as a duplicate
    // fragment at `plan()`.
    let mut named_like_island = spec.clone();
    let radio = named_like_island.resources.remove(&id("radio")).expect("radio");
    named_like_island.resources.insert(id("island_0"), radio);
    let mut island_profile = profile.clone();
    let binding = island_profile.bindings.remove(&id("radio")).expect("bound");
    island_profile.bindings.insert(id("island_0"), binding);
    let p0 = TestProvider::new("island_0", 2);
    let island_providers = one_provider("island_0", &p0);
    let refused = validate(&named_like_island, &island_profile, &fx.inputs(&island_providers));
    assert!(matches!(&refused, Err(SpecError::DuplicateBindingName { sets, .. }) if sets == "a resource and an Island fragment id"), "{refused:?}");

    // SB-15 / D76: a link is named by its two ends, so declaring one pair twice is
    // refused at validate rather than leaving a placement to pick one.
    let mut doubled = spec.clone();
    doubled.graph.links.push(spec.graph.links[0].clone());
    assert!(matches!(
        validate(&doubled, &profile, &fx.inputs(&providers)),
        Err(SpecError::Structural { reason }) if reason.contains("SB-15") && reason.contains("declared twice")
    ));

    // MA-39, through `plan()`: a component the Islands do not place is refused.
    let mut unplaced = profile.clone();
    unplaced.placements.islands[0].components = vec![member("proc")];
    assert!(matches!(
        validate_then_plan(&spec, &unplaced, &fx.inputs(&providers)),
        Err(SpecError::Structural { reason }) if reason.contains("exactly once")
    ));

    // SC-21, through `plan()`: a `Block` feed into a Sink is refused. The rule now
    // bites on the **output's** own link, because a Sink is bound rather than placed
    // and so is never a graph link's consumer (SB-17, finding D17).
    let sink = TestSink::new(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id"));
    let sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = [(id("capture0"), &sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    let mut blocking = spec.clone();
    blocking.outputs.push(ezsdr_kernel::spec::OutputReq {
        id: id("capture0"),
        kind: ns("test.capture"),
        feed: ezsdr_kernel::spec::SinkFeed { port: PortRef { component: id("radio"), port: id("rx") }, policy: BackPressure::Block, capacity: 4 },
        params: BTreeMap::new(),
    });
    let mut bound_sink = profile.clone();
    bound_sink.bindings.insert(id("capture0"), ezsdr_kernel::binding::Binding { module: mref("ezsdr.test.sink").into(), feed: None, selector: BTreeMap::new(), profile: None });
    let mut fx2 = Fixture::new();
    fx2.sinks = sinks;
    let refused = validate_then_plan(&blocking, &bound_sink, &fx2.inputs(&providers));
    assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.contains("SC-21")), "{refused:?}");

    // D75: with a dropping policy the feed is admitted once its Link is selected, and
    // the plan numbers it after the graph's one link, so the two ids differ.
    let mut dropping = blocking.clone();
    dropping.outputs[0].feed.policy = BackPressure::DropOldest;
    let mut placed = bound_sink.clone();
    select_test_links(&dropping, &mut placed);
    let built = validate_then_plan(&dropping, &placed, &fx2.inputs(&providers)).expect("graph link and feed both placed");
    let ids: Vec<_> = built.links.iter().map(|l| (l.to.component.as_str(), l.id)).collect();
    assert_eq!(ids, [("recorder", ezsdr_kernel::id::DataLinkId::local(0)), ("capture0", ezsdr_kernel::id::DataLinkId::local(1)),]);

    // D82: a Sink or an Executor instance reporting another version than its
    // binding is refused, as a Provider is (D78).
    let v11 = |name: &str| ModuleRef { id: mid(name), version: ezsdr_kernel::module_api::Version::new(1, 1, 0) };
    let other_sink = TestSink::new(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id")).with_module(v11("ezsdr.test.sink"));
    let mut fx3 = Fixture::new();
    fx3.sinks = [(id("capture0"), &other_sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    let refused = validate_then_plan(&dropping, &placed, &fx3.inputs(&providers));
    assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.contains("its Sink instance is ezsdr.test.sink 1.1.0")), "{refused:?}");
    // `plan()` does not assume `validate` ran: admitted with the right Sink, then
    // planned with the wrong one, it still refuses, because the fragment would record
    // a version that is not the one running.
    let admission = validate(&dropping, &placed, &fx2.inputs(&providers)).expect("admitted");
    let refused = plan(&dropping, &placed, &admission, &fx3.inputs(&providers));
    assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.contains("its Sink instance is ezsdr.test.sink 1.1.0")), "{refused:?}");

    // D81 through `plan()`: `proc` (domain 0) feeds the output directly. A Sink
    // reading only domain 2 is out of reach of the selected Link (0↔1); one reading
    // domain 1 is reached by it, in the Link's declared direction.
    let mut component_feed = dropping.clone();
    component_feed.outputs[0].feed.port = PortRef { component: id("proc"), port: id("out") };
    let mut component_placed = bound_sink.clone();
    select_test_links(&component_feed, &mut component_placed);
    for (domain, admitted) in [(2, false), (1, true)] {
        let reader = TestSink::new(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id")).reading(vec![MemoryDomainId::local(domain)]);
        let mut fx5 = Fixture::new();
        fx5.sinks = [(id("capture0"), &reader as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
        let planned = validate_then_plan(&component_feed, &component_placed, &fx5.inputs(&providers));
        match planned {
            Ok(_) => assert!(admitted, "a Sink reading domain {domain} must be refused"),
            Err(SpecError::Structural { reason }) => {
                assert!(!admitted && reason.contains("output capture0's Sink reads"), "{reason}")
            }
            Err(e) => panic!("{e:?}"),
        }
    }

    // D86: a Sink or an Executor that reaches no memory domain is refused. A Sink's
    // declaration is checked here before the shared feed reachability rule.
    let nowhere = TestSink::new(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id")).reading(Vec::new());
    let mut fx6 = Fixture::new();
    fx6.sinks = [(id("capture0"), &nowhere as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    let refused = validate(&dropping, &placed, &fx6.inputs(&providers));
    assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.contains("MA-25: output capture0's Sink declares no memory domain")), "{refused:?}");
    // `plan()` re-checks it, as it re-checks the Sink's version.
    let refused = plan(&dropping, &placed, &admission, &fx6.inputs(&providers));
    assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.contains("MA-25: output capture0's Sink declares no memory domain")), "{refused:?}");
    let mut fx7 = Fixture::new();
    fx7.executors.get_mut(&id("exec")).expect("exec").memory_domains.clear();
    let refused = validate_then_plan(&spec, &profile, &fx7.inputs(&providers));
    assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.contains("MA-18: executor exec declares no memory domain")), "{refused:?}");

    let mut fx4 = Fixture::new();
    fx4.executors.get_mut(&id("exec")).expect("exec").module = v11("ezsdr.test.executor");
    let refused = validate_then_plan(&spec, &profile, &fx4.inputs(&providers));
    assert!(matches!(&refused, Err(SpecError::Structural { reason }) if reason.contains("its Executor instance is ezsdr.test.executor 1.1.0")), "{refused:?}");
}

#[test]
fn sb_34_two_resources_take_different_sub_resources() {
    // SB-34: "Two Spec resources may bind to **different** sub-resources of one
    // instance." Binding both to the first kind match hands one physical channel to
    // two resources with no diagnostic.
    let spec = spec_with([(id("a"), resource("test.line", &[])), (id("b"), resource("test.line", &[]))].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &p as &dyn Provider), (id("b"), &p as &dyn Provider)].into_iter().collect();
    let result = validate(&spec, &profile_binding(&["a", "b"]), &fx.inputs(&providers)).expect("validates");
    assert_ne!(result.matched[&id("a")], result.matched[&id("b")], "not double-booked");
    assert_eq!(result.matched[&id("a")], rid("radio/0"));
    assert_eq!(result.matched[&id("b")], rid("radio/1"));
}

#[test]
fn sb_34_exclusive_node_bound_twice_is_refused() {
    // SB-34: a node is bound by at most one Spec resource unless the Provider
    // declares it shareable. Three lines asked of a two-line device is not
    // satisfiable, and resolving it by sharing hands one physical channel to two
    // intents with no diagnostic — the failure D27 was raised about.
    let spec = spec_with([(id("a"), resource("test.line", &[])), (id("b"), resource("test.line", &[])), (id("c"), resource("test.line", &[]))].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &p as &dyn Provider), (id("b"), &p as &dyn Provider), (id("c"), &p as &dyn Provider)].into_iter().collect();
    let err = validate(&spec, &profile_binding(&["a", "b", "c"]), &fx.inputs(&providers)).expect_err("two lines cannot serve three resources");
    let SpecError::NodeAlreadyBound { node, first, second } = err else { panic!("expected NodeAlreadyBound, got {err:?}") };
    // The diagnostic names both intents that collided, not just "no instance".
    assert_eq!(node, rid("radio/0").to_string());
    assert_eq!(first, id("a"));
    assert_eq!(second, id("c"));
}

#[test]
fn sb_34_shareable_node_may_be_bound_twice() {
    // Which kinds are shareable is the Provider's declaration, never the Kernel's
    // knowledge: Vision §8's GPIO banks "may share the timekeeper" of §39, so the
    // Kernel enforces a flag it does not interpret (MA-10, OV-21).
    let spec = spec_with([(id("a"), resource("test.line", &[])), (id("b"), resource("test.line", &[])), (id("c"), resource("test.line", &[]))].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_shareable_lines();
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &p as &dyn Provider), (id("b"), &p as &dyn Provider), (id("c"), &p as &dyn Provider)].into_iter().collect();
    let result = validate(&spec, &profile_binding(&["a", "b", "c"]), &fx.inputs(&providers)).expect("the Provider declared them shareable");
    assert_eq!(result.matched.len(), 3);
    // The preference for a free node still holds: sharing is what is allowed, not
    // what is chosen first.
    assert_eq!(result.matched[&id("a")], rid("radio/0"));
    assert_eq!(result.matched[&id("b")], rid("radio/1"));
    assert_eq!(result.matched[&id("c")], rid("radio/0"));
}

#[test]
fn sb_34_binds_the_sub_resource_that_can_satisfy_the_request() {
    // A constraint only the *second* channel satisfies must not be rejected because
    // the first one was picked by position.
    let spec = spec_with([(id("line"), resource("test.line", &[("test.count", Constraint::Eq { value: Scalar::from(8) })]))].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_asymmetric_lines(2, 8);
    let providers = one_provider("line", &p);
    let result = validate(&spec, &profile_binding(&["line"]), &fx.inputs(&providers)).expect("validates");
    assert!(result.is_admitted(), "rejected: {:?}", result.rejected);
    assert_eq!(result.matched[&id("line")], rid("radio/1"));
}

#[test]
fn sb_46_validate_applies_the_coercion_policy() {
    // SB-38 makes `validate` the dry run; a coercion its own policy will reject at
    // `prepare` must fail here, not be previewed and passed.
    let spec = spec_with([(id("radio"), resource("test.device", &[("test.grid", Constraint::Eq { value: Scalar::try_from(19.5).unwrap() })]))].into_iter().collect());
    let fx = Fixture::new(); // `test.grid`'s KeyDecl defaults to `reject`
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let result = validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect("validates");
    assert!(!result.is_admitted(), "a `reject` coercion fails the dry run");
    assert_eq!(result.violations.len(), 1);
    assert!(result.violations[0].reason.contains("SB-46"));

    // As a Session the same coercion warns, per SB-45's chain.
    let mut session = Fixture::new();
    session.is_session = true;
    let ok = validate(&spec, &profile_binding(&["radio"]), &session.inputs(&providers)).expect("validates");
    assert!(ok.is_admitted());
    assert_eq!(ok.warnings.len(), 1);
}

#[test]
fn sb_46_a_rejected_coercion_records_the_specs_request_at_validate() {
    // SB-46 refuses a previewed coercion under `reject`. `requested` is what the
    // experimenter asked — the Spec's `Eq` value (19.5). The double reports that same
    // value: a Module whose report claims another one is SB-44's refusal, which
    // `sb_44_a_coercion_with_a_false_requested_is_refused_at_validate` covers (SB-6).
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() });
    let spec = spec_with([(id("radio"), req)].into_iter().collect());
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new(); // `test.grid`'s KeyDecl defaults to `reject`
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    let rejected: Vec<_> = admission.violations.iter().filter(|v| v.check == ns("ezsdr.coercion") && v.reason.starts_with("SB-46: ")).collect();
    assert_eq!(rejected.len(), 1, "only the rejected coercion is SB-46's: {:?}", admission.violations);
    let rejected = rejected[0];
    assert_eq!(rejected.check, ns("ezsdr.coercion"));
    assert_eq!(rejected.key, Some(key("test.grid")));
    assert_eq!(rejected.requested, Some(Value::num(19.5).unwrap()), "the Spec's request");
    assert!(rejected.reason.contains("20.0"), "{rejected:?}");
    // No non-`Eq` case: `TestProvider::coerce` only applies an `Eq` request, so a
    // range or set on `test.grid` previews nothing for SB-46 to reject.
}

#[test]
fn sb_46_a_rejected_coercion_of_a_key_with_no_exact_request_records_none_at_validate() {
    // SB-46's `requested` is what the Spec asked. A `Present` asks no one value, so the
    // Module's reported `false` is not recorded — SB-44 compares only an exact request —
    // and the reason keeps the applied value.
    let mut spec = spec_with([(id("radio"), resource("test.device", &[("test.flag", Constraint::Present {})]))].into_iter().collect());
    spec.policies.coercion.insert(key("test.flag"), CoercionPolicy::Reject);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_stray_coercion();
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(!admission.is_admitted(), "a `reject` coercion fails the dry run: {:?}", admission.violations);
    let rejected: Vec<_> = admission.violations.iter().filter(|v| v.check == ns("ezsdr.coercion") && v.reason.starts_with("SB-46: ")).collect();
    assert_eq!(rejected.len(), 1, "only the rejected coercion is SB-46's: {:?}", admission.violations);
    assert!(!admission.violations.iter().any(|v| v.reason.starts_with("SB-44: ")), "a `Present` asks no exact value, so SB-44 has nothing to compare: {:?}", admission.violations);
    let rejected = rejected[0];
    assert_eq!(rejected.check, ns("ezsdr.coercion"));
    assert_eq!(rejected.key, Some(key("test.flag")));
    assert_eq!(rejected.requested, None, "a `Present` asks no one value, not the Module's reported false");
    assert!(rejected.reason.contains("true"), "the reason keeps the applied value: {rejected:?}");
}

#[test]
fn sb_30_prepare_runs_the_checks_against_the_applied_configuration() {
    // SB-30's second point: a coercion can move an applied value outside a limit the
    // requested value respected, and `collect_prepare` is where that is caught.
    let mut checks = AdmissionCheckRegistry::new();
    checks.register(std::sync::Arc::new(TestLimitsCheck::new()));
    let environment: BTreeMap<Namespace, serde_json::Value> = [(ns("test.limits"), serde_json::json!({ "max_grid": 35.0 }))].into_iter().collect();
    let mut fx = Fixture::new();
    fx.checks = checks;
    let mut profile = profile_binding(&["radio"]);
    profile.environment = environment;
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    // SB-30's second point is *about* a coerced value: "a coercion can move an applied
    // value outside a limit that the requested value respected". Moving the fixture
    // away from a coerced value would remove the rule from the test — which is how
    // P0-3 hid. The coercion must also be one the Provider's own `coerce` produces, or
    // SB-44's check counts as a second violation: with a grid of 20, 19.5 snaps to 20
    // (inside `max_grid: 35`) and 30 snaps to 40 (outside it).
    let spec_for = |requested: f64| {
        let mut spec = spec_with([(id("radio"), resource("test.device", &[]))].into_iter().collect());
        spec.resources.get_mut(&id("radio")).expect("present").requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(requested).unwrap() });
        spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
        spec
    };
    let coerced = |requested: f64, applied: f64| PrepareReport {
        effective: [(key("test.grid"), Value::num(applied).unwrap())].into_iter().collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(requested).unwrap(), applied: Value::num(applied).unwrap(), reason: "snapped".to_owned() }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let spec = spec_for(19.5);
    assert!(prepared(vec![(id("radio"), Ok(coerced(19.5, 20.0)))], &fx, &spec, &profile, &providers).is_ok());
    let spec = spec_for(30.0);
    let failed = prepared(vec![(id("radio"), Ok(coerced(30.0, 40.0)))], &fx, &spec, &profile, &providers).expect_err("the applied value is outside the limit");
    assert!(matches!(failed, ezsdr_kernel::plan::PrepareError::Violations(v) if v.len() == 1));

    // SB-46 names "the stage", not "the validate stage": a coercion on a `reject`
    // key reported by `prepare` is refused here too.
    let coercing = PrepareReport {
        effective: [(key("test.grid"), Value::num(40.0).unwrap())].into_iter().collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(20.0).unwrap(), applied: Value::num(40.0).unwrap(), reason: "snapped".to_owned() }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    // SB-46 names "the stage", not "the validate stage". To reach the **prepare**
    // stage the Spec must pass `validate` — so it asks for a value the node satisfies
    // **directly** (20.0 is in the declared grid), `coerce` is called (SB-7) and returns
    // no coercion for 20.0, so nothing is previewed — and the Provider then declares a
    // coercion at `prepare`. The Spec asks a range, which the node satisfies directly and
    // which `coerce` previews nothing for, so no exact request is there to contradict (a
    // differing claim is SB-44's) and the coercion's 40.0 is an `effective` the range admits; a
    // coercion that changed nothing would be refused by SB-6a before the policy was read, and
    // `test.grid`'s Vocabulary default is `reject`.
    let bare = profile_binding(&["radio"]);
    let mut defaulted = spec_with([(id("radio"), resource("test.device", &[]))].into_iter().collect());
    defaulted
        .resources
        .get_mut(&id("radio"))
        .expect("present")
        .requires
        .insert(key("test.grid"), Constraint::Range { min: Some(Scalar::try_from(19.0).unwrap()), max: Some(Scalar::try_from(41.0).unwrap()) });
    let failed = prepared(vec![(id("radio"), Ok(coercing.clone()))], &fx, &defaulted, &bare, &providers).expect_err("`test.grid` defaults to `reject`");
    assert!(
        matches!(&failed, ezsdr_kernel::plan::PrepareError::Violations(v)
            if v.iter().any(|x| x.reason.contains("rejected at prepare"))),
        "{failed:?}"
    );
    // As a Session the same coercion warns (SB-45) — and SB-46 says `warn` means
    // applied, recorded **and warned**, so the warning has to land somewhere. It used
    // to be computed and dropped, so every Session coercion recorded a change and
    // warned about nothing.
    let mut as_session = Fixture::new();
    as_session.is_session = true;
    let reports = prepared(vec![(id("radio"), Ok(coercing))], &as_session, &defaulted, &bare, &providers).expect("a Session warns rather than refusing");
    assert_eq!(reports[&id("radio")].warnings.len(), 1, "SB-46's warning is on the report");
    assert_eq!(reports[&id("radio")].coercions.len(), 1, "and the coercion is still recorded");
}

#[test]
fn sb_46_a_rejected_coercion_records_the_specs_request_at_prepare() {
    // SB-46 at `prepare`: `requested` is the Spec's own `Eq` value. The hand-built
    // report asks the same 20.0 — a Module whose `requested` differs is SB-44's
    // refusal, which `sb_44_a_coercion_with_a_false_requested_is_refused_at_prepare`
    // covers. The Spec asks 20.0, which the node satisfies directly, so `validate`
    // previews nothing and the policy loop here is the first stage to judge the report
    // (SB-6, SB-44).
    // An `Eq` request of 19.5 cannot reach this arm: the same default `reject`
    // refuses the preview at `validate`, and `collect_prepare` returns that
    // admission's violations instead of running this loop.
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let prepared_with = |constraint: Constraint, requested: f64| {
        let mut req = resource("test.device", &[]);
        req.requires.insert(key("test.grid"), constraint);
        let spec = spec_with([(id("radio"), req)].into_iter().collect());
        let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
        assert!(admission.is_admitted(), "{admission:?}");
        let report = PrepareReport {
            effective: [(key("test.grid"), Value::num(20.0).unwrap())].into_iter().collect(),
            coercions: vec![ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(requested).unwrap(), applied: Value::num(20.0).unwrap(), reason: "snapped".to_owned() }],
            warnings: Vec::new(),
            components: Default::default(),
        };
        collect_prepare(vec![(id("radio"), Ok(report))], &spec, &profile, &fx.inputs(&providers), &admission)
    };
    let failed = prepared_with(Constraint::Eq { value: Scalar::try_from(20.0).unwrap() }, 20.0).expect_err("`test.grid` defaults to `reject`");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "the rejected coercion is the only violation: {v:?}");
    assert_eq!(v[0].check, ns("ezsdr.coercion"));
    assert_eq!(v[0].key, Some(key("test.grid")));
    assert_eq!(v[0].requested, Some(Value::num(20.0).unwrap()), "the Spec's request");
    assert!(v[0].reason.contains("20.0"), "{v:?}");

    // A range asks no one value, so a rejected coercion of it records `None` — and
    // the Module's 7.0 is not compared with anything, which is why it may differ here
    // (SB-44 checks only an exact request). The report names a key the request does,
    // so SB-44's stray check does not fire and the policy loop is what refuses it.
    let failed = prepared_with(Constraint::Range { min: Some(Scalar::try_from(20.0).unwrap()), max: None }, 7.0).expect_err("`test.grid` defaults to `reject`");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "the rejected coercion is the only violation: {v:?}");
    assert_eq!(v[0].check, ns("ezsdr.coercion"));
    assert_eq!(v[0].key, Some(key("test.grid")));
    assert_eq!(v[0].requested, None, "a range asks no one value, not the report's 7.0");
    assert!(v[0].reason.contains("20.0"), "{v:?}");
}

#[test]
fn sb_46_a_rejected_coercion_of_a_sink_records_its_params_value_at_prepare() {
    // SB-46 at `prepare` for a Sink fragment: its requested configuration is the
    // output's own `params` (SB-30), so `requested` is that 40.0 — and never `None`
    // because the Spec has no resource named `rec`. The report asks the same 40.0; a
    // claim that differs is SB-44's, which
    // `sb_44_a_coercion_of_a_sink_with_a_false_requested_is_refused_at_prepare` covers.
    let mut spec = minimal_spec();
    let mut rec = output("rec");
    rec.params.insert(key("test.grid"), Value::num(40.0).unwrap());
    spec.outputs.push(rec);
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    let sink = cf32_sink();
    let mut fx = Fixture::new();
    fx.sinks.insert(id("rec"), &sink);
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let empty = || PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let coercion = ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(40.0).unwrap(), applied: Value::num(20.0).unwrap(), reason: "snapped".to_owned() };
    let rec_report =
        PrepareReport { effective: [(key("test.grid"), Value::num(20.0).unwrap())].into_iter().collect(), coercions: vec![coercion], warnings: Vec::new(), components: Default::default() };
    let failed = prepared(vec![(id("radio"), Ok(empty())), (id("rec"), Ok(rec_report))], &fx, &spec, &profile, &providers).expect_err("`test.grid` defaults to `reject`");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "the Sink's rejected coercion is the only violation, so the Provider's report is fine: {v:?}");
    let refused: Vec<_> = v.iter().filter(|x| x.check == ns("ezsdr.coercion") && x.reason.starts_with("SB-46: ")).collect();
    assert_eq!(refused.len(), 1, "{v:?}");
    assert_eq!(refused[0].check, ns("ezsdr.coercion"));
    assert_eq!(refused[0].key, Some(key("test.grid")));
    assert_eq!(refused[0].requested, Some(Value::num(40.0).unwrap()), "the output's own param");
    assert!(refused[0].reason.starts_with("SB-46: "), "{v:?}");
    assert!(refused[0].reason.contains("20.0"), "the reason keeps the applied value: {v:?}");
}

#[test]
fn sb_6a_a_sinks_coercion_keeps_sb_46s_path_even_when_it_changes_nothing() {
    // SB-6a's refusal of a coercion that is no change is of a Provider's report. A Sink's `test.grid` param 40.0, reported as 40.0 → next_up(40.0) with a matching `effective`, is SB-46's under `accept`: accepted and recorded.
    let mut spec = minimal_spec();
    let mut rec = output("rec");
    rec.params.insert(key("test.grid"), Value::num(40.0).unwrap());
    spec.outputs.push(rec);
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    let sink = cf32_sink();
    let mut fx = Fixture::new();
    fx.sinks.insert(id("rec"), &sink);
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let empty = || PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let changed = next_up(40.0);
    let coercion = ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(40.0).unwrap(), applied: Value::num(changed).unwrap(), reason: "a change of one ulp".to_owned() };
    let rec_report =
        PrepareReport { effective: [(key("test.grid"), Value::num(changed).unwrap())].into_iter().collect(), coercions: vec![coercion], warnings: Vec::new(), components: Default::default() };
    let reports = prepared(vec![(id("radio"), Ok(empty())), (id("rec"), Ok(rec_report))], &fx, &spec, &profile, &providers).expect("a Sink's coercion is SB-46's, and `accept` takes it");
    assert_eq!(reports[&id("rec")].coercions.len(), 1, "and records it");
}

#[test]
fn sb_44_a_coercion_with_a_false_requested_is_refused_at_validate() {
    // SB-44: `requested` is what the experimenter asked — the Spec's `Eq` value
    // (19.5) — so a report that claims 7.0 is a false report, not a preview to
    // record. `accept` made the old code admit it, leaving the Module's 7.0 in the
    // accepted Run's Manifest (SB-6, SB-38).
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() });
    let mut spec = spec_with([(id("radio"), req)].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0).with_reported_requested(Value::num(7.0).unwrap());
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(!admission.is_admitted(), "a false `requested` is refused even under `accept`: {:?}", admission.violations);
    let refused: Vec<_> = admission.violations.iter().filter(|v| v.check == ns("ezsdr.coercion") && v.reason.starts_with("SB-44: ")).collect();
    assert_eq!(refused.len(), 1, "only the false request is SB-44's: {:?}", admission.violations);
    assert_eq!(admission.violations.len(), 1, "the false request is the only violation: {:?}", admission.violations);
    let refused = refused[0];
    assert_eq!(refused.key, Some(key("test.grid")));
    assert_eq!(refused.requested, Some(Value::num(19.5).unwrap()), "the Spec's request, not the Module's 7.0");
    assert!(refused.reason.contains("7.0"), "the reason names the Module's claim: {refused:?}");
    assert!(refused.reason.contains("19.5"), "and the Spec's request: {refused:?}");
    assert!(admission.coercions_preview.iter().all(|p| p.coercion.key != key("test.grid")), "the false coercion is not recorded: {:?}", admission.coercions_preview);
}

#[test]
fn sb_44_a_coercion_with_a_false_requested_is_refused_at_prepare() {
    // SB-44 at `prepare`: the report claims 7.0, the Spec asks 20.0. The node
    // satisfies 20.0 directly, so `validate` previews nothing and the policy loop is
    // the first stage to read the report. The false claim is refused before the
    // policy: `reject`, `accept` and a Session's `warn` fail alike, and none of them
    // reports SB-46 as well (the rule refuses, then the loop `continue`s).
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let spec = spec_with([(id("radio"), resource("test.device", &[("test.grid", Constraint::Eq { value: Scalar::try_from(20.0).unwrap() })]))].into_iter().collect());
    let report = || PrepareReport {
        effective: [(key("test.grid"), Value::num(20.0).unwrap())].into_iter().collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(7.0).unwrap(), applied: Value::num(20.0).unwrap(), reason: "snapped".to_owned() }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let check = |v: &[ezsdr_kernel::binding::Violation]| {
        assert_eq!(v.len(), 1, "the false request is the only violation, not also SB-46's: {v:?}");
        assert!(v[0].reason.starts_with("SB-44: "), "SB-44's refusal, not SB-46's: {v:?}");
        assert_eq!(v[0].check, ns("ezsdr.coercion"));
        assert_eq!(v[0].key, Some(key("test.grid")));
        assert_eq!(v[0].requested, Some(Value::num(20.0).unwrap()), "the Spec's request, not the report's 7.0");
        assert!(v[0].reason.contains("7.0"), "the reason names the Module's claim: {v:?}");
    };
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(admission.is_admitted(), "20.0 is in the declared grid, so validate admits: {admission:?}");
    assert!(admission.coercions_preview.is_empty(), "the node satisfies the request directly: {:?}", admission.coercions_preview);
    let failed = collect_prepare(vec![(id("radio"), Ok(report()))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("a false `requested` is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    check(&v);
    let mut accepting = spec.clone();
    accepting.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let admitted = validate(&accepting, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(admitted.is_admitted(), "{admitted:?}");
    let failed = collect_prepare(vec![(id("radio"), Ok(report()))], &accepting, &profile, &fx.inputs(&providers), &admitted).expect_err("`accept` does not admit a false `requested`");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    check(&v);
    let mut session = Fixture::new();
    session.is_session = true;
    let admitted = validate(&spec, &profile, &session.inputs(&providers)).expect("validates");
    assert!(admitted.is_admitted(), "{admitted:?}");
    let failed = collect_prepare(vec![(id("radio"), Ok(report()))], &spec, &profile, &session.inputs(&providers), &admitted).expect_err("a Session refuses a false `requested` too");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    check(&v);
}

#[test]
fn sb_44_a_coercion_of_a_sink_with_a_false_requested_is_refused_at_prepare() {
    // SB-44 at `prepare` for a Sink: the fragment's request is the output's own
    // `params` value (40.0, SB-30), so a report claiming 7.0 is refused. A report
    // that claims 40.0 instead is SB-46's, which the sink test above covers.
    let mut spec = minimal_spec();
    let mut rec = output("rec");
    rec.params.insert(key("test.grid"), Value::num(40.0).unwrap());
    spec.outputs.push(rec);
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    let sink = cf32_sink();
    let mut fx = Fixture::new();
    fx.sinks.insert(id("rec"), &sink);
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let empty = || PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let coercion = ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(7.0).unwrap(), applied: Value::num(20.0).unwrap(), reason: "snapped".to_owned() };
    let rec_report = PrepareReport { effective: BTreeMap::new(), coercions: vec![coercion], warnings: Vec::new(), components: Default::default() };
    let failed = prepared(vec![(id("radio"), Ok(empty())), (id("rec"), Ok(rec_report))], &fx, &spec, &profile, &providers).expect_err("a false `requested` is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "the false request is the only violation, not also SB-46's: {v:?}");
    assert!(v[0].reason.starts_with("SB-44: "), "SB-44's refusal, not SB-46's: {v:?}");
    assert_eq!(v[0].check, ns("ezsdr.coercion"));
    assert_eq!(v[0].key, Some(key("test.grid")));
    assert_eq!(v[0].requested, Some(Value::num(40.0).unwrap()), "the output's own param, not the report's 7.0");
    assert!(v[0].reason.contains("7.0"), "the reason names the Module's claim: {v:?}");
}

#[test]
fn sb_44_a_coercion_that_applies_another_value_than_coerce_returned_is_refused_at_prepare() {
    // SB-44a: `coerce` previewed 19.5 -> 20 and the report's `effective` is 20, but its
    // coercion claims 19.5 -> 40. Under `accept` the false `applied` stayed in the
    // accepted report and the Manifest; it is refused, and the reason carries it.
    let mut spec = spec_with([(id("radio"), resource("test.device", &[("test.grid", Constraint::Eq { value: Scalar::try_from(19.5).unwrap() })]))].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert_eq!(admission.coercions_preview.len(), 1, "the Kernel previewed 20.0 for 19.5");
    let report = |applied: f64| PrepareReport {
        effective: [(key("test.grid"), Value::num(20.0).unwrap())].into_iter().collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(19.5).unwrap(), applied: Value::num(applied).unwrap(), reason: "snapped".to_owned() }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let reports = collect_prepare(vec![(id("radio"), Ok(report(20.0)))], &spec, &profile, &fx.inputs(&providers), &admission).expect("a coercion that applies what `coerce` returned stays accepted");
    assert_eq!(reports[&id("radio")].coercions[0].applied, Value::num(20.0).unwrap());
    let failed = collect_prepare(vec![(id("radio"), Ok(report(40.0)))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("the coercion's `applied` is not the one `coerce` returned");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "the effective 20.0 matches the preview, so only the coercion's `applied` is refused: {v:?}");
    assert!(v[0].reason.starts_with("SB-44a: ") && v[0].reason.contains("`coerce` returned"), "{v:?}");
    assert_eq!(v[0].check, ns("ezsdr.coercion"));
    assert_eq!(v[0].key, Some(key("test.grid")));
    assert_eq!(v[0].requested, Some(Value::num(19.5).unwrap()), "the Spec's request, not the reported value");
    assert!(v[0].reason.contains("40.0"), "the reason carries the reported value: {v:?}");
    // The preview governs, not `effective`: a report whose `effective` and coercion both say
    // 40 agrees with itself and disagrees with `coerce`'s 20, and the refusal says so.
    let both = PrepareReport { effective: [(key("test.grid"), Value::num(40.0).unwrap())].into_iter().collect(), ..report(40.0) };
    let failed = collect_prepare(vec![(id("radio"), Ok(both))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("40 is not what `coerce` returned");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].reason.starts_with("SB-44a: ") && v[0].reason.contains("`coerce` returned 20.0"), "{v:?}");
}

#[test]
fn sb_44_a_coercion_with_no_preview_applies_the_reports_effective_value() {
    // SB-44a: with no preview for the key (the node satisfies the range directly) the
    // coercion's `applied` is compared with the report's own `effective` value: 40.0
    // against 20.0 is refused alone (under `reject` the policy loop does not add SB-46's
    // refusal), a coercion that agrees is not. A range asks no one value, so the refusal's
    // `requested` is absent (SB-6).
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let mut spec = spec_with(
        [(id("radio"), resource("test.device", &[("test.grid", Constraint::Range { min: Some(Scalar::try_from(19.0).unwrap()), max: Some(Scalar::try_from(41.0).unwrap()) })]))].into_iter().collect(),
    );
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(admission.coercions_preview.is_empty(), "{:?}", admission.coercions_preview);
    let mut rejecting = spec.clone();
    rejecting.policies.coercion.insert(key("test.grid"), CoercionPolicy::Reject);
    let rejecting_admission = validate(&rejecting, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(rejecting_admission.is_admitted(), "{rejecting_admission:?}");
    let report = |effective: f64, applied: f64| PrepareReport {
        effective: [(key("test.grid"), Value::num(effective).unwrap())].into_iter().collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(20.0).unwrap(), applied: Value::num(applied).unwrap(), reason: "snapped".to_owned() }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    collect_prepare(vec![(id("radio"), Ok(report(40.0, 40.0)))], &spec, &profile, &fx.inputs(&providers), &admission).expect("a coercion that agrees with `effective` stays accepted");
    let failed = collect_prepare(vec![(id("radio"), Ok(report(20.0, 40.0)))], &rejecting, &profile, &fx.inputs(&providers), &rejecting_admission)
        .expect_err("the coercion's `applied` is not the report's `effective`");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].reason.starts_with("SB-44a: ") && v[0].reason.contains("its effective is"), "{v:?}");
    assert_eq!(v[0].check, ns("ezsdr.coercion"));
    assert_eq!(v[0].requested, None, "a range asks no one value");
    assert!(v[0].reason.contains("40.0"), "the reason carries the reported value: {v:?}");
}

#[test]
fn sb_44_a_coercion_of_a_key_with_no_exact_request_is_not_checked() {
    // SB-44's boundary: a range asks no one value, so the Module's 7.0 is not
    // compared with anything and stays in the report. Only an `Eq` request (or a
    // Sink's `params`, which is its whole request) has a value to check.
    let mut spec = spec_with([(id("radio"), resource("test.device", &[("test.grid", Constraint::Range { min: Some(Scalar::try_from(20.0).unwrap()), max: None })]))].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(admission.is_admitted(), "{admission:?}");
    let report = PrepareReport {
        effective: [(key("test.grid"), Value::num(20.0).unwrap())].into_iter().collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(7.0).unwrap(), applied: Value::num(20.0).unwrap(), reason: "snapped".to_owned() }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let reports = collect_prepare(vec![(id("radio"), Ok(report))], &spec, &profile, &fx.inputs(&providers), &admission).expect("no exact request, so the Module's `requested` is not checked");
    assert_eq!(reports[&id("radio")].coercions[0].requested, Value::num(7.0).unwrap(), "the Module's own value is kept");
}

#[test]
fn ma_41_a_declared_time_class_that_disagrees_is_refused() {
    // SB-26 lists `ezsdr.time` as a section the Kernel reads and MA-41's argument is
    // that "a class that was merely declared could lie" — which is only a rule if the
    // declaration is compared with the derivation. Nothing read the section at all.
    let spec = minimal_spec();
    let mut profile = profile_binding(&["radio"]);
    profile.environment.insert(ns("ezsdr.time"), serde_json::json!({ "class": "hardware" }));
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    // The Authority is free-running, so the derived
    // class is Simulation; the declaration says Hardware.
    let err = validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect_err("a declared class that disagrees is refused");
    assert!(
        matches!(&err, SpecError::Structural { reason }
            if reason.contains("MA-41") && reason.contains("ezsdr.time")),
        "{err:?}"
    );
    // The agreeing declaration plans, and so does no declaration at all.
    profile.environment.insert(ns("ezsdr.time"), serde_json::json!({ "class": "simulation" }));
    assert!(validate_then_plan(&spec, &profile, &fx.inputs(&providers)).is_ok());
    profile.environment.remove(&ns("ezsdr.time"));
    assert!(validate_then_plan(&spec, &profile, &fx.inputs(&providers)).is_ok());
}

#[test]
fn ov_16_a_non_ascii_key_is_accepted_at_ingestion() {
    // OV-15 orders object keys by UTF-16 code units, so a key outside ASCII is no
    // refusal at any document boundary.
    let doc = serde_json::json!({
        "version": 1,
        "extensions": { "vendor.thing": { "\u{3c1}": 1 } }
    });
    let spec = ExperimentSpec::from_json(&doc).expect("parses");
    assert!(ContentHash::of(&spec).is_ok());
    let canonical = ezsdr_kernel::hash::canonical_json(&serde_json::to_value(&spec).expect("serialises")).expect("canonicalises");
    assert!(canonical.contains('\u{3c1}'), "{canonical}");

    let profile_doc = serde_json::json!({
        "version": 1,
        "bindings": { "radio": { "module": { "id": "ezsdr.test.provider", "version": { "major": 1, "minor": 0, "patch": 0 } } } },
        "authority": "radio",
        "environment": { "vendor.thing": { "\u{3c1}": 1 } }
    });
    let profile = BindingProfile::from_json(&profile_doc).expect("parses");
    assert!(ContentHash::of(&profile).is_ok());
}

#[test]
fn sb_30_a_validate_violation_refuses_the_plan() {
    // SB-30: "A non-empty violation list fails the stage, and nothing transmits until
    // every check at every applicable stage has passed." `validate` *reports*, because
    // SB-38 requires the rejections in the Manifest, so the refusal has to happen in
    // `plan()` — where the next thing produced is an armable plan. It did not, and
    // `AdmissionResult::into_result` had no caller anywhere in `src/`, so an
    // RF-envelope refusal raised at the validate point yielded a complete plan
    // (Vision invariant 42).
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(500.0).unwrap() });
    let spec = spec_with([(id("radio"), req)].into_iter().collect());
    let mut profile = profile_binding(&["radio"]);
    profile.environment.insert(ns("test.limits"), serde_json::json!({ "max_grid": 100.0 }));
    let mut fx = Fixture::new();
    fx.checks.register(std::sync::Arc::new(TestLimitsCheck::new()));
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);

    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validate reports");
    assert!(!admission.is_admitted(), "the check refused it");
    assert!(!admission.violations.is_empty(), "and the violation is recorded for SB-38");

    // The same result must not yield a plan.
    let refused = plan(&spec, &profile, &admission, &fx.inputs(&providers)).expect_err("SB-30: nothing transmits after a violation");
    assert!(matches!(refused, SpecError::Violation(_)), "{refused:?}");
}

#[test]
fn sb_22a_one_namespace_refuses_a_collision() {
    // SB-22: resource names, output ids and Island executor names form one namespace.
    // Unchecked, a resource and an output could share a name and `plan()` emitted a
    // single fragment for the two, leaving the Spec's declared resource never
    // prepared, armed, stopped or recorded in the Manifest — with the Run admitted.
    let sink = TestSink::new(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id"));
    let sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = [(id("cap"), &sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    let mut spec = spec_with([(id("cap"), resource("test.device", &[]))].into_iter().collect());
    spec.outputs.push(ezsdr_kernel::spec::OutputReq {
        id: id("cap"),
        kind: ns("test.capture"),
        feed: ezsdr_kernel::spec::SinkFeed { port: PortRef { component: id("cap"), port: id("rx") }, policy: BackPressure::DropOldest, capacity: 4 },
        params: BTreeMap::new(),
    });
    let mut fx = Fixture::new();
    fx.sinks = sinks;
    let p = TestProvider::new("cap", 2);
    let providers = one_provider("cap", &p);
    let err = validate(&spec, &profile_binding(&["cap"]), &fx.inputs(&providers)).expect_err("the name is in two of the four sets");
    assert!(matches!(&err, SpecError::DuplicateBindingName { name, .. } if *name == id("cap")), "{err:?}");

    // D83: graph component names are the fourth set, and an output id appears once.
    // Each of these passed `validate` and surfaced at `plan()` under a misleading
    // rule — SB-25 "declared twice", or an MA-22 cycle for a component that shadowed
    // a resource of the same name.
    let contract = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let base = spec_with([(id("radio"), resource("test.device", &[]))].into_iter().collect());
    let mut shadowing = base.clone();
    shadowing.graph.components.insert(id("radio"), support::source_component(contract.clone()));
    let mut output_like_component = base.clone();
    output_like_component.graph.components.insert(id("cap"), support::recorder_component(contract));
    output_like_component.outputs.push(spec.outputs[0].clone());
    let mut twice = base.clone();
    twice.outputs.push(spec.outputs[0].clone());
    twice.outputs.push(spec.outputs[0].clone());
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    for (doc, sets) in [(&shadowing, "a resource and a graph component"), (&output_like_component, "a graph component and an output id"), (&twice, "an output id declared twice")] {
        let err = validate(doc, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect_err("a collision is refused at validate");
        assert!(matches!(&err, SpecError::DuplicateBindingName { sets: s, .. } if s == sets), "{sets}: {err:?}");
    }
    // D96: a dedicated Authority's name is a binding and a fragment id, so it is in the
    // namespace — a component, an Island's fragment or an output of that name collides —
    // while naming a resource is how the Authority rides on it. And no name is `sink`,
    // which SB-16 reads as the first segment of a Sink's address.
    let mut fx2 = Fixture::new();
    let sim = with_sim_engine(&mut fx2, "proc");
    fx2.authorities.insert(id("island_0"), fx2.authorities[&id("proc")].clone());
    fx2.authorities.insert(id("cap"), fx2.authorities[&id("proc")].clone());
    fx2.authorities.insert(id("exec"), fx2.authorities[&id("proc")].clone());
    let own = |name: &str| {
        let mut profile = profile_binding(&["radio"]);
        profile.bindings.insert(id(name), ezsdr_kernel::binding::Binding { module: sim.clone().into(), ..bind("ezsdr.test.sink") });
        profile.authority = id(name);
        profile
    };
    let mut with_component = base.clone();
    with_component.graph.components.insert(id("proc"), support::source_component(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id")));
    let mut islanded = own("island_0");
    bind_exec(&mut islanded);
    islanded.placements.islands.push(island(0, "exec"));
    let mut with_cap = base.clone();
    with_cap.outputs.push(spec.outputs[0].clone());
    for (doc, profile, sets) in [
        (&with_component, own("proc"), "a graph component and the `authority` binding"),
        (&base, islanded, "an Island fragment id and the `authority` binding"),
        (&with_cap, own("cap"), "an output id and the `authority` binding"),
        (
            &base,
            {
                let mut p = own("exec");
                p.placements.islands.push(island(0, "exec"));
                p
            },
            "an Island executor and the `authority` binding",
        ),
    ] {
        let err = validate(doc, &profile, &fx2.inputs(&providers)).expect_err("the authority name collides");
        assert!(matches!(&err, SpecError::DuplicateBindingName { sets: s, .. } if s == sets), "{sets}: {err:?}");
    }
    // No name is reserved for a role: a target and a source carry their role (SB-22a).
    let named_sink = spec_with([(id("sink"), resource("test.device", &[]))].into_iter().collect());
    let mut fx_sink = Fixture::new();
    let authority = fx_sink.authorities[&id("radio")].clone();
    fx_sink.authorities.insert(id("sink"), authority);
    validate(&named_sink, &profile_binding(&["sink"]), &fx_sink.inputs(&one_provider("sink", &p))).expect("`sink` is a resource name like any other");
}

#[test]
fn sb_02_an_ext_key_reaches_the_capability_match() {
    // SB-2 admits `ext.<module-id>.<path>`, and an Extension has no `KeyDecl` by
    // construction (MA-34, OV-14). Looking one up made the documented escape hatch
    // dead: the key passed `check_key_prefixes` and `validate` then refused it as
    // `UnknownKey`, so no Spec could ever use one.
    // `ext.` followed by a Module id and a path; a Module id is dotted (SB-1, MA-34).
    let ext = Key::parse("ext.ezsdr.test.provider.thing").expect("a valid ext key");
    assert!(ext.is_extension());
    let mut req = resource("test.device", &[]);
    req.requires.insert(ext.clone(), Constraint::Eq { value: Scalar::from(1) });
    let spec = spec_with([(id("radio"), req)].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);

    // It reaches the capability match, where the node declares nothing under that key,
    // so it is *rejected on the merits* rather than refused as an unknown prefix.
    let out = validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect("no UnknownKey");
    assert!(!out.is_admitted());
    assert_eq!(out.rejected.len(), 1);
    assert_eq!(out.rejected[0].key, ext);
}

#[test]
fn ma_37_a_duplicate_port_name_is_refused_by_validate() {
    // MA-37's structural check had no caller in `src/`, so a component with two ports
    // of one name validated and `source_contract` then resolved a link to whichever
    // came first: a link the author meant to carry `sc16`, checked and planned as
    // `cf32`.
    let cf32 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let sc16 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.sc16").expect("id");
    let mut spec = minimal_spec();
    let mut c = support::recorder_component(cf32);
    c.ports.push(ezsdr_kernel::contract::Port { name: c.ports[0].name.clone(), direction: ezsdr_kernel::contract::PortDirection::In, contract: sc16 });
    spec.graph.components.insert(id("proc"), c);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let err = validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect_err("MA-37 refuses a duplicate port name");
    assert!(matches!(&err, SpecError::Structural { reason } if reason.contains("MA-37")), "{err:?}");

    // And an unregistered contract on a port nothing links to is refused too.
    let mut spec = minimal_spec();
    let ghost = ezsdr_kernel::contract::DataContractId::parse("test.ghost").expect("id");
    spec.graph.components.insert(id("proc"), support::recorder_component(ghost));
    assert!(matches!(validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)), Err(SpecError::Structural { .. })));
}

#[test]
fn ma_12_a_widening_effective_is_refused_at_prepare() {
    // MA-12: "`effective` may narrow a declared capability and must not widen one,
    // and the coordinator re-runs constraint matching over `effective`." Both halves
    // were unenforced: the predicate existed and only a test called it, so a Provider
    // whose `prepare` disagreed with its `coerce` put a value the Spec never asked for
    // into `run.effective()` and the Manifest.
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.count"), Constraint::Eq { value: Scalar::from(2) });
    let spec = spec_with([(id("radio"), req)].into_iter().collect());
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");

    // The node declares `test.count` as exactly 2; a report claiming 7 widens it.
    let widened = PrepareReport { effective: [(key("test.count"), Value::from(7))].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let failed = collect_prepare(vec![(id("radio"), Ok(widened))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("a widening is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    // One bad key, one violation (SB-44a): the narrowing refusal, not the re-match as well.
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].reason.starts_with("MA-12: ") && !v[0].reason.contains("re-match"), "{v:?}");

    // A list is no capability value at all, and SB-6's kind check (P1, P3) refuses it
    // before MA-12's loop — the wrong-kind path returns without reaching it (F1).
    let listed =
        PrepareReport { effective: [(key("test.count"), Value::List(vec![Scalar::from(2)]))].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let failed = collect_prepare(vec![(id("radio"), Ok(listed))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("a list is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert!(v.iter().any(|x| x.key == Some(key("test.count")) && x.reason.starts_with("SB-6: ") && x.reason.contains("List")), "{v:?}");

    // MA-12's own list branch is still reachable for a key with no `KeyDecl`: an
    // `ext.` key (MA-34), which `reported_kind_error` skips, so SB-6's early return
    // does not take the case with it. The node declares the key and the Spec asks
    // for it, so it is both a capability and a request — each half of MA-12 judges
    // the list, and neither violation is SB-6's.
    let ext = key("ext.ezsdr.test.provider.thing");
    let mut ext_req = resource("test.device", &[]);
    ext_req.requires.insert(ext.clone(), Constraint::Eq { value: Scalar::from(1) });
    let ext_spec = spec_with([(id("radio"), ext_req)].into_iter().collect());
    let ext_profile = profile_binding(&["radio"]);
    let ext_fx = Fixture::new();
    let ext_p = TestProvider::new("radio", 2).with_capability("ext.ezsdr.test.provider.thing", 1);
    let ext_providers = one_provider("radio", &ext_p);
    let ext_admission = validate(&ext_spec, &ext_profile, &ext_fx.inputs(&ext_providers)).expect("an ext capability admits");
    assert!(ext_admission.is_admitted(), "{ext_admission:?}");
    let ext_listed =
        PrepareReport { effective: [(ext.clone(), Value::List(vec![Scalar::from(1)]))].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let failed = collect_prepare(vec![(id("radio"), Ok(ext_listed))], &ext_spec, &ext_profile, &ext_fx.inputs(&ext_providers), &ext_admission).expect_err("a list is refused by MA-12");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "the narrowing refusal is the key's alone: {v:?}");
    assert!(v[0].reason.contains("is a scalar"), "{v:?}");
    assert!(!v.iter().any(|x| x.reason.starts_with("SB-6:")), "{v:?}");
    let ext_exact = PrepareReport { effective: [(ext, Value::from(1))].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    assert!(collect_prepare(vec![(id("radio"), Ok(ext_exact))], &ext_spec, &ext_profile, &ext_fx.inputs(&ext_providers), &ext_admission).is_ok());

    // The declared value itself passes both.
    let exact = PrepareReport { effective: [(key("test.count"), Value::from(2))].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    assert!(collect_prepare(vec![(id("radio"), Ok(exact))], &spec, &profile, &fx.inputs(&providers), &admission).is_ok());
}

#[test]
fn ma_12_a_narrowing_violation_records_the_specs_request_and_the_reported_value() {
    // MA-12's first sentence: `effective` may narrow a declared capability and must
    // not widen one. `requested` is what the Spec asked of the key — the `Eq` value it
    // named, or nothing when it does not name the key at all — never the value the
    // Module reported (the same rule SB-6's prepare refusal follows).
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let report = |effective: &[(&str, Value)]| PrepareReport {
        effective: effective.iter().map(|(k, v)| (key(k), v.clone())).collect(),
        coercions: Vec::new(),
        warnings: Vec::new(),
        components: Default::default(),
    };

    // The Spec asks `Eq(2)`: the widening and the constraint the reported 7 no longer
    // satisfies are one bad key, so the narrowing refusal alone is reported.
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.count"), Constraint::Eq { value: Scalar::from(2) });
    let spec = spec_with([(id("radio"), req)].into_iter().collect());
    let failed = prepared(vec![(id("radio"), Ok(report(&[("test.count", Value::from(7))])))], &fx, &spec, &profile, &providers).expect_err("a widening is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "the narrowing refusal is the key's alone, the re-match skips it (SB-44a): {v:?}");
    let narrowing = v.iter().find(|x| x.reason.starts_with("MA-12: ")).unwrap_or_else(|| panic!("no narrowing violation: {v:?}"));
    assert_eq!(narrowing.check, ns("ezsdr.effective"));
    assert_eq!(narrowing.key, Some(key("test.count")));
    assert_eq!(narrowing.requested, Some(Value::from(2)), "the Spec's request, not the reported value");
    assert!(narrowing.reason.contains(" is 7"), "{narrowing:?}");

    // A key the Spec does not name asks no one value, so `requested` is `None` even
    // though the node declares it and the report widens it.
    let unnamed = spec_with([(id("radio"), resource("test.device", &[]))].into_iter().collect());
    let failed = prepared(vec![(id("radio"), Ok(report(&[("test.count", Value::from(7))])))], &fx, &unnamed, &profile, &providers).expect_err("a widening is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "no constraint is re-matched for a key the Spec does not name: {v:?}");
    let narrowing = v.iter().find(|x| x.reason.starts_with("MA-12: ")).unwrap_or_else(|| panic!("no narrowing violation: {v:?}"));
    assert_eq!(narrowing.check, ns("ezsdr.effective"));
    assert_eq!(narrowing.key, Some(key("test.count")));
    assert_eq!(narrowing.requested, None, "a key the Spec does not name asks no one value, not the reported value");
    assert!(narrowing.reason.contains(" is 7"), "{narrowing:?}");
}

#[test]
fn ma_12_a_rematch_violation_records_the_specs_request_and_the_reported_value() {
    // MA-12's second sentence re-matches the Spec's own constraint against the
    // report's `effective`. `requested` is the Spec's `Eq` value, or nothing for a
    // range, never the reported value the Module applied.
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    // The node declares a range wider than the Spec's constraint, so a report inside it is no widening and only the re-match judges it.
    let p = TestProvider::new("radio", 2).with_range_capability("test.count", 0, 10);
    let providers = one_provider("radio", &p);
    let report = |effective: &[(&str, Value)]| PrepareReport {
        effective: effective.iter().map(|(k, v)| (key(k), v.clone())).collect(),
        coercions: Vec::new(),
        warnings: Vec::new(),
        components: Default::default(),
    };

    // `Eq(2)`: the re-match is the only half that fires.
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.count"), Constraint::Eq { value: Scalar::from(2) });
    let spec = spec_with([(id("radio"), req)].into_iter().collect());
    let failed = prepared(vec![(id("radio"), Ok(report(&[("test.count", Value::from(7))])))], &fx, &spec, &profile, &providers).expect_err("a constraint the report does not satisfy is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "{v:?}");
    let rematch = v.iter().find(|x| x.reason.starts_with("MA-12 (re-match)")).unwrap_or_else(|| panic!("no re-match violation: {v:?}"));
    assert_eq!(rematch.check, ns("ezsdr.effective"));
    assert_eq!(rematch.key, Some(key("test.count")));
    assert_eq!(rematch.requested, Some(Value::from(2)), "the Spec's request, not the reported value");
    assert!(rematch.reason.contains(" is 7"), "{rematch:?}");

    // A lower bound of 2 is satisfied directly by the declared `One(2)`, so the request reaches
    // `prepare` with no preview; a report of 1 violates it and asks no one value.
    let mut lower = resource("test.device", &[]);
    lower.requires.insert(key("test.count"), Constraint::Range { min: Some(Scalar::from(2)), max: None });
    let lower_spec = spec_with([(id("radio"), lower)].into_iter().collect());
    let failed = prepared(vec![(id("radio"), Ok(report(&[("test.count", Value::from(1))])))], &fx, &lower_spec, &profile, &providers).expect_err("a lower bound the report breaks is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "{v:?}");
    let rematch = v.iter().find(|x| x.reason.starts_with("MA-12 (re-match)")).unwrap_or_else(|| panic!("no re-match violation: {v:?}"));
    assert_eq!(rematch.check, ns("ezsdr.effective"));
    assert_eq!(rematch.key, Some(key("test.count")));
    assert_eq!(rematch.requested, None, "a lower bound asks no one value, not the reported value");
    assert!(rematch.reason.contains(" is 1"), "{rematch:?}");
}

#[test]
fn ma_12_a_list_effective_for_an_undeclared_coercible_key_is_refused_by_the_rematch() {
    // `test.list` is coercible but the node does not declare it, so `Present` is not
    // satisfied directly and `coerce` answers it (no coercion entry, hence no preview).
    // A list `effective` has no scalar to satisfy `Present`: narrowing skips the key (no
    // capability to widen), so only the re-match refuses it.
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let p = TestProvider::new("radio", 2).with_applied("test.list", Value::List(vec![Scalar::from(1)]));
    let providers = one_provider("radio", &p);
    let spec = spec_with([(id("radio"), resource("test.device", &[("test.list", Constraint::Present {})]))].into_iter().collect());
    let report =
        PrepareReport { effective: [(key("test.list"), Value::List(vec![Scalar::from(1)]))].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let failed = prepared(vec![(id("radio"), Ok(report))], &fx, &spec, &profile, &providers).expect_err("a list cannot satisfy Present at the re-match");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "{v:?}");
    assert_eq!(v[0].check, ns("ezsdr.effective"));
    assert_eq!(v[0].key, Some(key("test.list")));
    assert!(v[0].reason.starts_with("MA-12 (re-match)"), "{v:?}");
}

#[test]
fn ma_12_two_resources_naming_one_key_do_not_refuse_each_other() {
    // Two resources name one key, each asking its own line's declared count. Judged
    // against one value of that key — what a merged map, keeping a later fragment's
    // value, held — they refused each other: fail-closed, but the ordinary two-channel
    // Spec was unrunnable. Each resource is judged by its own report, and each report
    // keeps its own value (SB-41; spec 20, KH-1).
    let mut a = resource("test.line", &[]);
    a.requires.insert(key("test.count"), Constraint::Eq { value: Scalar::from(2) });
    let mut b = resource("test.line", &[]);
    b.requires.insert(key("test.count"), Constraint::Eq { value: Scalar::from(4) });
    let spec = spec_with([(id("a"), a), (id("b"), b)].into_iter().collect());
    let profile = profile_binding(&["a", "b"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_asymmetric_lines(2, 4);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &p as &dyn Provider), (id("b"), &p as &dyn Provider)].into_iter().collect();
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(admission.is_admitted());

    let report = |n: i64| PrepareReport { effective: [(key("test.count"), Value::from(n))].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    // Each report states exactly what its own node declares.
    let reports =
        collect_prepare(vec![(id("a"), Ok(report(2))), (id("b"), Ok(report(4)))], &spec, &profile, &fx.inputs(&providers), &admission).expect("two resources, each satisfied by its own node");
    // Both values of the one key are kept, each in its own fragment's report.
    let counts: Vec<_> = reports.iter().map(|(f, r)| (f.clone(), r.effective[&key("test.count")].clone())).collect();
    assert_eq!(counts, [(id("a"), Value::from(2)), (id("b"), Value::from(4))]);

    // A widening in one report is still refused, and named against that resource.
    let failed = collect_prepare(vec![(id("a"), Ok(report(9))), (id("b"), Ok(report(4)))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("a's report widens its own node");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert!(v.iter().any(|x| x.reason.contains("a's effective")), "{v:?}");
}

#[test]
fn sb_6_a_coerce_applied_of_the_wrong_kind_is_refused_at_validate() {
    // P2: `applied` decides whether a coercible key is satisfied and its `Coercion`
    // becomes `coercions_preview`, which `prepare` compares a report to. A wrong-kind
    // `applied` was recorded as a legitimate coercion, so `prepare` echoing it passed
    // (SB-2, SB-6).
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() });
    let mut spec = spec_with([(id("radio"), req)].into_iter().collect());
    // `test.grid`'s Vocabulary default is `Reject`; `Accept` keeps SB-46's policy
    // from refusing the coercion for its own reason (SB-45).
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let wrong = Value::from("twenty");
    let p = TestProvider::new("radio", 2).with_grid(20.0).with_wrong_grid(wrong.clone());
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validate ran");
    let refused = admission.violations.iter().find(|v| v.check == ns("ezsdr.coercion") && v.key == Some(key("test.grid"))).unwrap_or_else(|| panic!("no ezsdr.coercion violation: {admission:?}"));
    assert!(refused.reason.starts_with("SB-6: "), "{refused:?}");
    assert!(refused.reason.contains("test.grid") && refused.reason.contains("Num") && refused.reason.contains("Str"), "{refused:?}");
    // `test.grid` is in both `applied` and `coercions`; the key is named once.
    assert_eq!(admission.violations.iter().filter(|v| v.check == ns("ezsdr.coercion") && v.key == Some(key("test.grid"))).count(), 1, "{:?}", admission.violations);
    assert_eq!(refused.requested, Some(Value::num(19.5).unwrap()), "the Spec's request, not the reported value");
    assert!(refused.reason.contains("twenty"), "{refused:?}");
    assert!(!admission.is_admitted(), "the admission is refused");
    assert!(admission.coercions_preview.is_empty(), "the wrong-kind coercion is not previewed: {:?}", admission.coercions_preview);
}

#[test]
fn sb_6_a_coerce_applied_map_entry_of_the_wrong_kind_is_refused_at_validate() {
    // The `applied` map and the `coercions` list are two reports of one coercion;
    // the map entry alone must be kind-checked too (SB-2, SB-6).
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() });
    let mut spec = spec_with([(id("radio"), req)].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let wrong = Value::from("twenty");
    let p = TestProvider::new("radio", 2).with_grid(20.0).with_wrong_applied_grid(wrong);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validate ran");
    let refused: Vec<_> = admission.violations.iter().filter(|v| v.check == ns("ezsdr.coercion") && v.key == Some(key("test.grid"))).collect();
    assert_eq!(refused.len(), 1, "{:?}", admission.violations);
    assert!(refused[0].reason.starts_with("SB-6: "), "{refused:?}");
    assert_eq!(refused[0].requested, Some(Value::num(19.5).unwrap()), "the Spec's request, not the reported value");
    assert!(!admission.is_admitted());
    assert!(admission.coercions_preview.is_empty(), "the wrong-kind coercion is not previewed: {:?}", admission.coercions_preview);
}

#[test]
fn sb_6_a_coercion_applied_of_the_wrong_kind_is_refused_at_validate() {
    // The `Coercion`'s own `applied` is what `coercions_preview` carries, so it is
    // kind-checked even when the `applied` map entry is right (SB-2, SB-6).
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() });
    let mut spec = spec_with([(id("radio"), req)].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let wrong = Value::from("twenty");
    let p = TestProvider::new("radio", 2).with_grid(20.0).with_wrong_coercion_grid(wrong);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validate ran");
    let refused: Vec<_> = admission.violations.iter().filter(|v| v.check == ns("ezsdr.coercion") && v.key == Some(key("test.grid"))).collect();
    assert_eq!(refused.len(), 1, "{:?}", admission.violations);
    assert!(refused[0].reason.starts_with("SB-6: "), "{refused:?}");
    assert_eq!(refused[0].requested, Some(Value::num(19.5).unwrap()), "the Spec's request, not the reported value");
    assert!(!admission.is_admitted());
    assert!(admission.coercions_preview.is_empty(), "the wrong-kind coercion is not previewed: {:?}", admission.coercions_preview);
}

#[test]
fn sb_6_a_prepare_kind_refusal_records_the_specs_request_and_not_the_reported_value() {
    // SB-6 at prepare: `requested` is what the Spec asked of the key, never the
    // Module's reported value — the same rule `coordinator/admission.rs` follows.
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(20.0).unwrap() });
    let mut spec = spec_with([(id("radio"), req)].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    // 20.0 is in the declared grid, so validate admits and nothing is previewed.
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let report = |effective: &[(&str, Value)], coercions: Vec<ezsdr_kernel::spec::Coercion>| PrepareReport {
        effective: effective.iter().map(|(k, v)| (key(k), v.clone())).collect(),
        coercions,
        warnings: Vec::new(),
        components: Default::default(),
    };
    let failed = prepared(vec![(id("radio"), Ok(report(&[("test.grid", Value::from("twenty"))], Vec::new())))], &fx, &spec, &profile, &providers).expect_err("a wrong-kind effective is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "{v:?}");
    assert_eq!(v[0].check, ns("ezsdr.effective"));
    assert_eq!(v[0].key, Some(key("test.grid")));
    assert_eq!(v[0].requested, Some(Value::num(20.0).unwrap()), "the Spec's request, not the reported value");
    assert!(v[0].reason.contains("twenty"), "{v:?}");

    // A key the Spec does not name asks no one value.
    let failed = prepared(vec![(id("radio"), Ok(report(&[("test.grid", Value::num(20.0).unwrap()), ("test.gain", Value::from("loud"))], Vec::new())))], &fx, &spec, &profile, &providers)
        .expect_err("an undeclared key's wrong-kind value is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    let gain = v.iter().find(|x| x.key == Some(key("test.gain"))).unwrap_or_else(|| panic!("no test.gain violation: {v:?}"));
    assert_eq!(gain.requested, None);
    assert!(gain.reason.contains("loud"), "{gain:?}");

    // The report asks the Spec's own 20.0, so SB-44 does not refuse it (a differing
    // claim is that rule's); the wrong-kind `applied` differs from `effective` 20.0 too,
    // and SB-6's refusal alone speaks for the key (SB-44a); `requested` in SB-6's
    // violation is the Spec's request.
    let coercion = ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(20.0).unwrap(), applied: Value::from("twenty"), reason: "snapped".to_owned() };
    let failed =
        prepared(vec![(id("radio"), Ok(report(&[("test.grid", Value::num(20.0).unwrap())], vec![coercion])))], &fx, &spec, &profile, &providers).expect_err("a wrong-kind coercion applied is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "{v:?}");
    assert_eq!(v[0].check, ns("ezsdr.coercion"));
    assert_eq!(v[0].key, Some(key("test.grid")));
    assert_eq!(v[0].requested, Some(Value::num(20.0).unwrap()), "the Spec's request");
    assert!(v[0].reason.contains("twenty"), "{v:?}");
}

#[test]
fn sb_6_a_sink_kind_refusal_at_prepare_records_its_params_value() {
    // SB-6 at `prepare` for a Sink fragment: `requested` is the output's own `params`
    // value for the key (SB-30), not the reported value and not `None` because no
    // resource carries the Sink's name.
    let mut spec = minimal_spec();
    let mut rec = output("rec");
    rec.params.insert(key("test.grid"), Value::num(40.0).unwrap());
    spec.outputs.push(rec);
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    let sink = cf32_sink();
    let mut fx = Fixture::new();
    fx.sinks.insert(id("rec"), &sink);
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let empty = || PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let report = |effective: &[(&str, Value)]| PrepareReport {
        effective: effective.iter().map(|(k, v)| (key(k), v.clone())).collect(),
        coercions: Vec::new(),
        warnings: Vec::new(),
        components: Default::default(),
    };
    let failed =
        prepared(vec![(id("radio"), Ok(empty())), (id("rec"), Ok(report(&[("test.grid", Value::from("twenty"))])))], &fx, &spec, &profile, &providers).expect_err("a wrong-kind effective is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    let refused: Vec<_> = v.iter().filter(|x| x.check == ns("ezsdr.effective") && x.reason.starts_with("SB-6: ")).collect();
    assert_eq!(refused.len(), 1, "{v:?}");
    assert_eq!(refused[0].check, ns("ezsdr.effective"));
    assert_eq!(refused[0].key, Some(key("test.grid")));
    assert_eq!(refused[0].requested, Some(Value::num(40.0).unwrap()), "the output's own param, not the reported value");
    assert!(refused[0].reason.starts_with("SB-6: "), "{v:?}");
    assert!(refused[0].reason.contains("twenty"), "{v:?}");

    // A key the output's params do not name asks no one value.
    let failed = prepared(vec![(id("radio"), Ok(empty())), (id("rec"), Ok(report(&[("test.gain", Value::from("loud"))])))], &fx, &spec, &profile, &providers)
        .expect_err("an undeclared key's wrong-kind value is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    let gain = v.iter().find(|x| x.key == Some(key("test.gain"))).unwrap_or_else(|| panic!("no test.gain violation: {v:?}"));
    assert_eq!(gain.check, ns("ezsdr.effective"));
    assert_eq!(gain.key, Some(key("test.gain")));
    assert_eq!(gain.requested, None, "a key the output's params do not name asks no one value");
    assert!(gain.reason.starts_with("SB-6: "), "{gain:?}");
    assert!(gain.reason.contains("loud"), "{gain:?}");
}

#[test]
fn sb_6_a_prepare_kind_refusal_is_returned_before_a_registered_check_runs() {
    // F1: the SB-6 violation was recorded but the rejected configuration still
    // reached `checks.run`, so a check that reads the key as its declared kind
    // panicked. The refusal returns before any registered check reads it.
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let mut checks = AdmissionCheckRegistry::new();
    checks.register(std::sync::Arc::new(ScalarOnlyCheck::new(calls.clone())));
    let mut fx = Fixture::new();
    fx.checks = checks;
    let mut profile = profile_binding(&["radio"]);
    profile.environment.insert(ns("test.scalar"), serde_json::json!(1));
    let spec = minimal_spec();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let refused = PrepareReport {
        effective: [(key("test.gain"), Value::Map([("\u{e9}".to_owned(), Scalar::Int(1))].into_iter().collect()))].into_iter().collect(),
        coercions: Vec::new(),
        warnings: Vec::new(),
        components: Default::default(),
    };
    let failed = prepared(vec![(id("radio"), Ok(refused))], &fx, &spec, &profile, &providers).expect_err("the wrong-kind report is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "{v:?}");
    assert_eq!(v[0].check, ns("ezsdr.effective"));
    assert_eq!(v[0].key, Some(key("test.gain")));
    assert!(v[0].reason.starts_with("SB-6: "), "{v:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "the refused report never reaches the check");

    // Control: the same check runs once on a value of the declared kind, so the
    // counter is shown to observe calls.
    let valid = PrepareReport { effective: [(key("test.gain"), Value::num(2.5).unwrap())].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    prepared(vec![(id("radio"), Ok(valid))], &fx, &spec, &profile, &providers).expect("a value of the declared kind passes");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the check runs, so the counter observes calls");
}

#[test]
fn sb_39_plan_refuses_an_admission_result_from_another_spec() {
    // "Admitted" means only that nothing was rejected, which
    // `AdmissionResult::default()` satisfies, so the SB-30 guard alone accepted a
    // stale or hand-built result: the Provider fragment then carried no `requested`
    // and the Provider was configured with nothing — the failure D32 was raised
    // about, silently rather than as a refusal.
    let spec = minimal_spec();
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let err = plan(&spec, &profile, &ezsdr_kernel::binding::AdmissionResult::default(), &fx.inputs(&providers)).expect_err("an empty result is not this Run's");
    assert!(matches!(&err, SpecError::Structural { reason } if reason.contains("SB-39")), "{err:?}");
    // The real pipeline's result plans, and its fragment carries the request.
    let built = validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect("plans");
    assert!(built.fragments[0].content.get("requested").is_some());
}

#[test]
fn sb_3_no_provider_node_path_is_reserved() {
    // A source carries its role, so a Provider may name its nodes as it likes: under
    // `sink/`, `kernel/`, `unforeseen` or `island_<n>` alike (SB-22h deleted).
    let spec = spec_with([(id("radio"), resource("test.device", &[]))].into_iter().collect());
    let fx = Fixture::new();
    for root in ["sink", "kernel", "unforeseen", "kernel/x", "island_0", "island_12/x"] {
        let p = TestProvider::new(root, 2);
        let providers = one_provider("radio", &p);
        validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)).unwrap_or_else(|err| panic!("{root}: {err:?}"));
    }
}

#[test]
fn sb_02_an_ext_key_needs_a_registered_owner() {
    // MA-34 writes `ext.<module-id>.<path>`. Accepting any `ext.…` made the escape
    // hatch unowned: no declaration, no shape check, nobody accountable for the
    // meaning.
    let mut req = resource("test.device", &[]);
    req.requires.insert(Key::parse("ext.nobody.owns.this").expect("parses"), Constraint::Eq { value: Scalar::from(1) });
    let spec = spec_with([(id("radio"), req)].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let err = validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect_err("no registered Module owns it");
    assert!(matches!(&err, SpecError::UnknownKey { reason, .. } if reason.contains("MA-34")), "{err:?}");
}

#[test]
fn sb_46_an_accepted_coercion_survives_prepare() {
    // Spec 03 §2's headline evidence: a request for 19.5 Msps is applied as 20 and
    // "SB-44 and SB-46 make the coercion a document". A coercion is by definition a
    // key whose applied value does not satisfy the requested constraint, so
    // re-matching MA-12's constraint over every key refused every coercion by
    // construction and SB-46's `accept` and `warn` branches became unreachable.
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() });
    let mut spec = spec_with([(id("radio"), req)].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(admission.is_admitted(), "an accepted coercion is admitted");
    assert_eq!(admission.coercions_preview.len(), 1, "and previewed");

    // The Provider replays `coerce`, which SB-44 and MA-12 oblige it to do.
    let report = PrepareReport {
        effective: [(key("test.grid"), Value::num(20.0).unwrap())].into_iter().collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion {
            key: key("test.grid"),
            requested: Value::num(19.5).unwrap(),
            applied: Value::num(20.0).unwrap(),
            reason: "snapped to a multiple of 20".to_owned(),
        }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let reports = collect_prepare(vec![(id("radio"), Ok(report))], &spec, &profile, &fx.inputs(&providers), &admission).expect("an accepted coercion is applied and recorded, not refused");
    assert_eq!(reports[&id("radio")].effective[&key("test.grid")], Value::num(20.0).unwrap());
    assert_eq!(reports[&id("radio")].coercions.len(), 1, "and it is in the PrepareReport");

    // Applying something other than what `coerce` returned is SB-44's, whether or not
    // the report declares a coercion — the exclusion is keyed on the Kernel's own
    // preview, so naming a key in `coercions` is not a self-issued exemption.
    let disagreeing = PrepareReport {
        effective: [(key("test.grid"), Value::num(40.0).unwrap())].into_iter().collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion {
            key: key("test.grid"),
            requested: Value::num(19.5).unwrap(),
            applied: Value::num(20.0).unwrap(),
            reason: "claims 20 and applies 40".to_owned(),
        }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let failed = collect_prepare(vec![(id("radio"), Ok(disagreeing))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("the applied value is not the one `coerce` returned");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert!(v.iter().any(|x| x.reason.contains("SB-44")), "{v:?}");

    // A key the Kernel never coerced is still MA-12's, which is the division this
    // restores: `test.count` is satisfied directly, so it has no preview entry.
    let mut counted = resource("test.device", &[]);
    counted.requires.insert(key("test.count"), Constraint::Eq { value: Scalar::from(2) });
    let count_spec = spec_with([(id("radio"), counted)].into_iter().collect());
    let count_admission = validate(&count_spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(count_admission.coercions_preview.is_empty(), "satisfied directly (SB-6)");
    let undeclared = PrepareReport { effective: [(key("test.count"), Value::from(9))].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let failed = collect_prepare(vec![(id("radio"), Ok(undeclared))], &count_spec, &profile, &fx.inputs(&providers), &count_admission).expect_err("an undeclared change is refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert!(v.len() == 1 && v[0].reason.starts_with("MA-12: ") && !v[0].reason.contains("re-match"), "{v:?}");
}

#[test]
fn sb_44_a_preview_mismatch_records_the_specs_request_and_the_reported_value() {
    // SB-44: the value a report applies is the one `coerce` returned at validate.
    // `requested` is what the Spec asked (19.5), never the 40.0 the report applied.
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() });
    let mut spec = spec_with([(id("radio"), req)].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert_eq!(admission.coercions_preview.len(), 1, "the Kernel previewed 20.0 for 19.5");
    let report = PrepareReport {
        effective: [(key("test.grid"), Value::num(40.0).unwrap())].into_iter().collect(),
        // A declaration cannot exempt the key: the exclusion is the Kernel's preview.
        coercions: vec![ezsdr_kernel::spec::Coercion {
            key: key("test.grid"),
            requested: Value::num(19.5).unwrap(),
            applied: Value::num(20.0).unwrap(),
            reason: "claims 20 and applies 40".to_owned(),
        }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let failed = collect_prepare(vec![(id("radio"), Ok(report))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("the applied value is not the one `coerce` returned");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "the 40.0 is in the declared grid, so only SB-44 fires: {v:?}");
    let mismatch = v.iter().find(|x| x.reason.starts_with("SB-44: ") && x.reason.contains("`coerce` returned")).unwrap_or_else(|| panic!("no preview-mismatch violation: {v:?}"));
    assert_eq!(mismatch.check, ns("ezsdr.effective"));
    assert_eq!(mismatch.key, Some(key("test.grid")));
    assert_eq!(mismatch.requested, Some(Value::num(19.5).unwrap()), "the Spec's request, not the reported value");
    assert!(mismatch.reason.contains("40.0"), "{mismatch:?}");
    // No non-`Eq` case: `TestProvider::coerce` only applies an `Eq` request, so a
    // range or set on `test.grid` previews nothing for SB-44 to compare.
}

#[test]
fn sb_07_coerce_is_called_once_with_the_whole_request() {
    // SB-44 says the report's coercions equal what `coerce` returned **for the same
    // request**. Calling `coerce` once per key with a single-key request made that
    // unsatisfiable, because a fragment carries the resource's whole map and a
    // Provider replays `coerce` over all of it — so a Provider whose keys interact
    // answered two different questions and the Kernel's check at `prepare` could only
    // be approximate (finding D41).
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() });
    req.requires.insert(key("test.count"), Constraint::Eq { value: Scalar::from(2) });
    let mut spec = spec_with([(id("radio"), req)].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let out = validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect("validates");
    assert!(out.is_admitted(), "{:?}", out.rejected);
    assert_eq!(p.coerce_calls.load(std::sync::atomic::Ordering::Relaxed), 1, "one call for the node, not one per key");

    // And the request it saw carried **both** keys — the same map a fragment carries,
    // which is what makes SB-44's equality literal.
    let seen = p.last_request.lock().expect("not poisoned").clone().expect("coerce was called");
    assert_eq!(seen.constraints.len(), 2);
    assert!(seen.constraints.contains_key(&key("test.grid")));
    assert!(seen.constraints.contains_key(&key("test.count")));
}

#[test]
fn sb_44_a_provider_may_not_exempt_a_key_by_declaring_a_coercion() {
    // The coercion exclusion MA-12's re-match needs must be keyed on the **Kernel's**
    // preview, not on the report's own `coercions`: keyed on the report, naming a key
    // there was a self-issued exemption, so a Provider could apply any value its node
    // declares — or any value at all for a key the node does not declare — while the
    // Manifest recorded the substitution as a legitimate coercion. A Manifest that
    // lies is worse than one that is missing (SB-44, MA-11, MA-12, spec 03 §2).
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);

    // Door one: the coercion documents 20.0 and the Run applies 100.0, which is in the
    // node's declared grid so the narrowing half passes.
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() });
    let mut spec = spec_with([(id("radio"), req)].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert_eq!(admission.coercions_preview.len(), 1, "the Kernel's own record");
    let lying = PrepareReport {
        effective: [(key("test.grid"), Value::num(100.0).unwrap())].into_iter().collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion {
            key: key("test.grid"),
            requested: Value::num(19.5).unwrap(),
            applied: Value::num(20.0).unwrap(),
            reason: "documents 20 and applies 100".to_owned(),
        }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let failed = collect_prepare(vec![(id("radio"), Ok(lying))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("the applied value is not the documented one");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert!(v.iter().any(|x| x.reason.contains("SB-44")), "{v:?}");

    // Door two, the worse one: the key was satisfied **directly** — `coerce` is called
    // (SB-7) but returns no coercion for 20.0, so the dry run previewed nothing — and a
    // coercion invented at `prepare` claimed the exemption anyway.
    let mut direct = resource("test.device", &[]);
    direct.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(20.0).unwrap() });
    let mut spec = spec_with([(id("radio"), direct)].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(admission.coercions_preview.is_empty(), "satisfied directly, so no coercion");
    let invented = PrepareReport {
        effective: [(key("test.grid"), Value::num(100.0).unwrap())].into_iter().collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(20.0).unwrap(), applied: Value::num(100.0).unwrap(), reason: "invented at prepare".to_owned() }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let failed = collect_prepare(vec![(id("radio"), Ok(invented))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("a Spec asking Eq(20.0) may not run at 100");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    // "MA-12 (re-match)", not bare "MA-12": the narrowing half's message also
    // begins "MA-12", so the looser assertion stayed green with the constraint
    // re-match deleted.
    assert!(v.iter().any(|x| x.reason.contains("MA-12 (re-match)")), "{v:?}");
}

#[test]
fn sb_03_two_instances_may_not_declare_one_node_path() {
    // `ResourceId` is `{ node, path }` with `node == LOCAL` for all of v4.0, so it
    // carries no instance qualification and two bound instances declaring one path are
    // one address. The matcher treated them as one node and refused the second with
    // `NodeAlreadyBound`, naming two resources colliding on one node when they had
    // asked for two devices.
    let spec = spec_with([(id("a"), resource("test.device", &[])), (id("b"), resource("test.device", &[]))].into_iter().collect());
    let fx = Fixture::new();
    let one = TestProvider::new("mock", 2);
    let two = TestProvider::new("mock", 2);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &one as &dyn Provider), (id("b"), &two as &dyn Provider)].into_iter().collect();
    let two = distinct_instances(profile_binding(&["a", "b"]), &["a", "b"]);
    let err = validate(&spec, &two, &fx.inputs(&providers)).expect_err("two instances, one node path");
    assert!(matches!(&err, SpecError::Structural { reason } if reason.contains("SB-3")), "the diagnostic names the real cause: {err:?}");
    // Distinct paths bind normally, and one instance bound twice is still SB-34's case.
    let other = TestProvider::new("other", 2);
    let distinct: BTreeMap<Ident, &dyn Provider> = [(id("a"), &one as &dyn Provider), (id("b"), &other as &dyn Provider)].into_iter().collect();
    assert!(validate(&spec, &two, &fx.inputs(&distinct)).is_ok());
}

#[test]
fn sb_02_an_ext_key_parses_for_every_module_id_grammar() {
    // MA-19's `ModuleId` admits `A-Z`, `-` and a leading digit; an `Ident` does not.
    // Holding an `ext.<module-id>.<path>` key to `Ident`'s grammar refused it at
    // `Key::parse`, before any rule could run, for every Module with a dash or a
    // capital in its id — so MA-34's escape hatch was dead for most of MA-19.
    for id_text in ["ezsdr.test-provider", "ezsdr.Radio", "ezsdr.test.provider", "vendor.9lives"] {
        assert!(ezsdr_kernel::id::ModuleId::parse(id_text).is_ok(), "{id_text} is a valid ModuleId (MA-19)");
        let k = format!("ext.{id_text}.thing");
        assert!(Key::parse(&k).is_ok_and(|k| k.is_extension()), "{k} must parse (SB-2, MA-34)");
    }
    // A Vocabulary-prefixed key keeps the stricter grammar.
    assert!(Key::parse("test.Grid").is_err(), "a Vocabulary key is lowercase (SB-1)");
}

#[test]
fn sb_39_two_islands_on_one_executor_is_not_a_cycle() {
    // An affinity split is the ordinary reason for it, and the operator must not be
    // told there is a cycle in an unnamed set of fragments.
    let nodes = vec![id("a"), id("a")];
    assert!(matches!(
        arm_order(&nodes, &[]),
        Err(SpecError::Structural { reason }) if reason.contains("share the id")
    ));
    // A dangling ordering edge is reported as itself.
    assert!(matches!(
        arm_order(&[id("a")], &[(id("ghost"), id("a"))]),
        Err(SpecError::Structural { reason }) if reason.contains("unknown fragment")
    ));
}

#[test]
fn sb_06_a_capability_of_the_wrong_kind_is_key_shape_in_every_cell() {
    // SB-6: "a mismatch is `KeyShape`" — including the Range x Range cell, which is
    // the one that could report a malformed capability as merely unsatisfiable.
    let wrong = CapabilityValue::Range { min: Scalar::from("a"), max: Scalar::from("z") };
    for c in [
        Constraint::Eq { value: Scalar::from(1) },
        Constraint::Range { min: Some(Scalar::from(1)), max: Some(Scalar::from(2)) },
        Constraint::Range { min: Some(Scalar::from(1)), max: None },
        Constraint::Range { min: None, max: Some(Scalar::from(1)) },
        Constraint::Nearest { value: Scalar::from(1), min: None, max: None },
    ] {
        assert!(matches!(satisfies(&c, &wrong), Err(SpecError::KeyShape { .. })), "{c:?}");
    }
    // The first bound already decides, and the second is still read.
    let half = CapabilityValue::Range { min: Scalar::from(10), max: Scalar::from("z") };
    for c in [Constraint::Eq { value: Scalar::from(5) }, Constraint::Nearest { value: Scalar::from(5), min: None, max: None }] {
        assert!(matches!(satisfies(&c, &half), Err(SpecError::KeyShape { .. })), "{c:?}");
    }
}

#[test]
fn sb_06_any_of_checks_later_values_after_a_match() {
    let capability_any = || CapabilityValue::AnyOf { values: vec![Scalar::from(1), Scalar::from("wrong kind".to_owned())] };
    let malformed_after_match = |constraint: Constraint, capability: CapabilityValue| {
        assert!(matches!(satisfies(&constraint, &capability), Err(SpecError::KeyShape { .. })));
    };

    malformed_after_match(Constraint::Eq { value: Scalar::from(1) }, capability_any());
    malformed_after_match(Constraint::Range { min: Some(Scalar::from(0)), max: Some(Scalar::from(2)) }, capability_any());
    malformed_after_match(Constraint::Range { min: Some(Scalar::from(1)), max: None }, capability_any());
    malformed_after_match(Constraint::Range { min: None, max: Some(Scalar::from(1)) }, capability_any());
    malformed_after_match(Constraint::Nearest { value: Scalar::from(1), min: None, max: None }, capability_any());
    malformed_after_match(Constraint::Set { values: vec![Scalar::from(1), Scalar::from("wrong kind".to_owned())] }, CapabilityValue::One { value: Scalar::from(1) });
    malformed_after_match(Constraint::Set { values: vec![Scalar::from(1), Scalar::from("wrong kind".to_owned())] }, CapabilityValue::Range { min: Scalar::from(0), max: Scalar::from(2) });
    // Here the outer Set fold must continue after the first set value matches.
    malformed_after_match(Constraint::Set { values: vec![Scalar::from(1), Scalar::from("wrong kind".to_owned())] }, CapabilityValue::AnyOf { values: vec![Scalar::from(1)] });
    // Here the inner AnyOf fold must continue after its first capability matches.
    malformed_after_match(Constraint::Set { values: vec![Scalar::from(1)] }, capability_any());
}

/// `doc` with `value` written at `pointer`.
fn with_at(doc: &serde_json::Value, pointer: &str, value: serde_json::Value) -> serde_json::Value {
    let mut doc = doc.clone();
    *doc.pointer_mut(pointer).expect("the fixture has the slot") = value;
    doc
}

#[test]
fn sb_04_a_nested_value_is_refused_by_every_deserialiser() {
    // One level is the type (SB-4): nothing deeper can be parsed, at any slot of any
    // document that carries a `Value`, and nothing deeper can be built in Rust.
    use serde_json::json;
    let nested = [json!([[1]]), json!([{ "a": 1 }]), json!({ "a": [1] }), json!({ "a": { "b": 1 } })];
    let flat = [json!(1), json!(1.5), json!("x"), json!(true), json!([1, "a"]), json!({ "a": 1 })];
    for v in &flat {
        let value: Value = serde_json::from_value(v.clone()).expect("one level is a Value");
        assert_eq!(serde_json::to_value(&value).unwrap(), *v, "the JSON is unchanged");
    }
    for v in &nested {
        assert!(serde_json::from_value::<Value>(v.clone()).is_err(), "{v}");
    }

    let mut spec = minimal_spec();
    spec.schedule.push(ScheduleEntry {
        at: SpecTime { clock: id("radio"), offset_ticks: 0 },
        action: ActionTemplate::UpdateParameter { target: support::target("radio"), key: key("test.gain"), value: Value::from(1) },
    });
    let spec = serde_json::to_value(&spec).unwrap();
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.get_mut(&id("radio")).unwrap().selector.insert(id("x"), Value::from(1));
    let profile = serde_json::to_value(&profile).unwrap();
    let action = serde_json::to_value(ezsdr_kernel::event::Action::UpdateParameter {
        target: support::target("radio"),
        key: key("test.gain"),
        value: Value::from(1),
        class: UpdateClass::HardwareTimed,
        at: None,
    })
    .unwrap();
    let param = serde_json::to_value(ezsdr_kernel::module_api::ParamDecl { key: key("test.gain"), schema: json!({}), update_class: Some(UpdateClass::Cold), default: Value::from(1) }).unwrap();
    type Parses = fn(&serde_json::Value) -> bool;
    let documents: [(&str, &serde_json::Value, &str, Parses); 4] = [
        ("schedule entry", &spec, "/schedule/0/action/value", |d| ExperimentSpec::from_json(d).is_ok()),
        ("selector", &profile, "/bindings/radio/selector/x", |d| BindingProfile::from_json(d).is_ok()),
        ("action", &action, "/value", |d| serde_json::from_value::<ezsdr_kernel::event::Action>(d.clone()).is_ok()),
        ("param default", &param, "/default", |d| serde_json::from_value::<ezsdr_kernel::module_api::ParamDecl>(d.clone()).is_ok()),
    ];
    for (name, doc, slot, parses) in documents {
        for v in &flat {
            assert!(parses(&with_at(doc, slot, v.clone())), "{name}: {v}");
        }
        for v in &nested {
            assert!(!parses(&with_at(doc, slot, v.clone())), "{name}: {v}");
        }
    }
}

#[test]
fn sb_04_a_number_is_finite() {
    // `Finite::new` is the only way to a float scalar, deserialising included, so a
    // non-finite number cannot exist inside a `Value` (SB-4, OV-15).
    use ezsdr_kernel::spec::Finite;
    use serde::Deserialize;
    for x in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(Finite::new(x).is_none(), "{x}");
        assert!(Value::num(x).is_none(), "{x}");
        assert!(Scalar::try_from(x).is_err(), "{x}");
        let de = serde::de::value::F64Deserializer::<serde::de::value::Error>::new(x);
        assert!(Finite::deserialize(de).is_err(), "{x}");
    }
    assert_eq!(Finite::new(1.5).map(Finite::get), Some(1.5));
    assert_eq!(Value::num(-0.0), Some(Value::Scalar(Scalar::try_from(0.0).unwrap())));
}

#[test]
fn sb_04_an_integer_a_value_cannot_hold_is_refused() {
    let read = |text: &str| serde_json::from_str::<Value>(text).map_err(|e| e.to_string());
    assert_eq!(read("9223372036854775807"), Ok(Value::from(i64::MAX)));
    assert_eq!(read("-9223372036854775808"), Ok(Value::from(i64::MIN)));
    assert_eq!(read("1e19"), Ok(Value::num(1e19).unwrap()), "a float as large is a float");
    for text in ["9223372036854775808", "18446744073709551615", "[1, 9223372036854775808]", r#"{"a": 9223372036854775808}"#] {
        let refused = read(text).expect_err(text);
        assert!(refused.contains("is above 9223372036854775807, the largest one a value holds"), "{text}: {refused}");
    }
    assert!(serde_json::from_str::<Scalar>("9223372036854775808").is_err());
    // Read out of a buffered document too, as an internally tagged one is (OV-13).
    let action = r#"{"kind": "command", "target": {"kind": "resource", "resource": "radio"}, "ns": "test", "verb": "v", "params": {"test.seed": 9223372036854775808}, "at": null}"#;
    let refused = serde_json::from_str::<ezsdr_kernel::event::Action>(action).expect_err("refused").to_string();
    assert!(refused.contains("the largest one a value holds"), "{refused}");
}

#[test]
fn sb_05_constraint_values_are_scalars() {
    // A constraint or a capability over a list or a map cannot be parsed (SB-5).
    use serde_json::json;
    let spec = serde_json::to_value(minimal_spec()).unwrap();
    let slot = "/resources/radio/requires/test.count";
    ExperimentSpec::from_json(&with_at(&spec, slot, json!({ "kind": "eq", "value": 2 }))).expect("a scalar constraint");
    for constraint in [json!({ "kind": "eq", "value": [1] }), json!({ "kind": "nearest", "value": { "a": 1 } }), json!({ "kind": "range", "min": [1] }), json!({ "kind": "set", "values": [[1]] })] {
        assert!(matches!(ExperimentSpec::from_json(&with_at(&spec, slot, constraint.clone())), Err(SpecError::Structural { .. })), "{constraint}");
    }
    for capability in [json!({ "kind": "one", "value": [1] }), json!({ "kind": "range", "min": { "a": 1 }, "max": 2 }), json!({ "kind": "any_of", "values": [[1]] })] {
        assert!(serde_json::from_value::<CapabilityValue>(capability.clone()).is_err(), "{capability}");
    }
}

#[test]
fn sb_03_resource_path_addresses_a_sub_resource() {
    let root = rid("radio");
    let channel = root.child("rx").expect("valid").child("0").expect("valid");
    assert_eq!(channel.path(), "radio/rx/0");
    assert!(channel.is_within(&root));
    assert_eq!(channel.parent().expect("has one").path(), "radio/rx");
    assert_eq!(channel.segments().count(), 3);
    assert!(ezsdr_kernel::id::ResourceId::parse("radio//0").is_err());
    assert!(ezsdr_kernel::id::ResourceId::parse("radio/ rx").is_err());
    assert!(!rid("radio2").is_within(&root), "prefix matching is on segment boundaries");
}

// ------------------------------------------- the Fable second-opinion findings

#[test]
fn sb_44_a_the_first_check_that_refuses_a_key_wins() {
    // SB-44a: one bad key, one violation; within `collect_prepare` the first check that
    // refuses a (fragment, key) wins and every later check skips it.
    let grid = |v: f64| spec_with([(id("radio"), resource("test.device", &[("test.grid", Constraint::Eq { value: Scalar::try_from(v).unwrap() })]))].into_iter().collect());
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let coercion = |k: &str, requested: Value, applied: Value| ezsdr_kernel::spec::Coercion { key: key(k), requested, applied, reason: "snapped".to_owned() };
    let report = |effective: (&str, Value), coercion: ezsdr_kernel::spec::Coercion| PrepareReport {
        effective: [(key(effective.0), effective.1)].into_iter().collect(),
        coercions: vec![coercion],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let refusals = |spec: &ExperimentSpec, report: PrepareReport| {
        let admission = validate(spec, &profile, &fx.inputs(&providers)).expect("validates");
        let failed = collect_prepare(vec![(id("radio"), Ok(report))], spec, &profile, &fx.inputs(&providers), &admission).expect_err("refused");
        let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
        v
    };

    // (1) `coerce` previewed 19.5 -> 20; `effective` 40 with a coercion applying 40: SB-44a's
    // refusal is the key's alone, MA-12's effective-versus-preview check skips it.
    let mut spec = grid(19.5);
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let v = refusals(&spec, report(("test.grid", Value::num(40.0).unwrap()), coercion("test.grid", Value::num(19.5).unwrap(), Value::num(40.0).unwrap())));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].check == ns("ezsdr.coercion") && v[0].reason.starts_with("SB-44a: ") && v[0].reason.contains("`coerce` returned"), "{v:?}");
    // The coercion agrees with the preview and `effective` does not: MA-12's alone.
    let v = refusals(&spec, report(("test.grid", Value::num(40.0).unwrap()), coercion("test.grid", Value::num(19.5).unwrap(), Value::num(20.0).unwrap())));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].check == ns("ezsdr.effective") && v[0].reason.starts_with("SB-44: "), "{v:?}");

    // (2) A stray key under `reject`: the stray refusal's alone, not SB-46's as well.
    let mut spec = minimal_spec();
    spec.policies.coercion.insert(key("test.flag"), CoercionPolicy::Reject);
    let v = refusals(&spec, report(("test.flag", Value::from(false)), coercion("test.flag", Value::from(false), Value::from(true))));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].reason.starts_with("SB-44: ") && v[0].reason.contains("does not name"), "{v:?}");

    // (3) A wrong-kind coercion under `reject`: SB-6's alone, not SB-46's as well.
    let mut spec = grid(20.0);
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Reject);
    let v = refusals(&spec, report(("test.grid", Value::num(20.0).unwrap()), coercion("test.grid", Value::num(20.0).unwrap(), Value::from("twenty"))));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].reason.starts_with("SB-6: "), "{v:?}");

    // (4) No preview (the node satisfies 20 directly), `effective` 40 with a coercion applying
    // 40 under `reject`: SB-44a agrees with the report and SB-46 refuses the coercion at
    // `prepare`; MA-12's narrowing and re-match skip the key.
    let mut spec = grid(20.0);
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Reject);
    let v = refusals(&spec, report(("test.grid", Value::num(40.0).unwrap()), coercion("test.grid", Value::num(20.0).unwrap(), Value::num(40.0).unwrap())));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].reason.starts_with("SB-46: "), "{v:?}");

    // (5) The same wrong kind in `effective` and in a coercion's `applied`: one SB-6 violation, not two.
    let v = refusals(&spec, report(("test.grid", Value::from("twenty")), coercion("test.grid", Value::num(20.0).unwrap(), Value::from("twenty"))));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].reason.starts_with("SB-6: "), "{v:?}");
}

#[test]
fn sb_44_a_kind_refusal_in_one_fragment_leaves_another_fragments_mismatch_refused() {
    // SB-6 refuses `a`'s wrong-kind `effective`, and `b`'s `effective` 40 differs from the
    // 20 `coerce` returned for 19.5 with a coercion that agrees with the preview. SB-6 stops
    // the registered checks only, so MA-12 still reports `b`'s key and skips `a`'s.
    let ask = |v: f64| {
        let mut r = resource("test.device", &[]);
        r.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(v).unwrap() });
        r
    };
    let mut spec = spec_with([(id("a"), ask(20.0)), (id("b"), ask(19.5))].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = distinct_instances(profile_binding(&["a", "b"]), &["a", "b"]);
    let fx = Fixture::new();
    let pa = TestProvider::new("a", 2).with_grid(20.0);
    let pb = TestProvider::new("b", 2).with_grid(20.0);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &pa as &dyn Provider), (id("b"), &pb as &dyn Provider)].into_iter().collect();
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert_eq!(admission.coercions_preview.len(), 1, "only `b` is coerced");
    let report = |effective: Value, coercions: Vec<ezsdr_kernel::spec::Coercion>| PrepareReport {
        effective: [(key("test.grid"), effective)].into_iter().collect(),
        coercions,
        warnings: Vec::new(),
        components: Default::default(),
    };
    let coercion = ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(19.5).unwrap(), applied: Value::num(20.0).unwrap(), reason: "snapped".to_owned() };
    let reports = vec![(id("a"), Ok(report(Value::from("twenty"), Vec::new()))), (id("b"), Ok(report(Value::num(40.0).unwrap(), vec![coercion])))];
    let failed = collect_prepare(reports, &spec, &profile, &fx.inputs(&providers), &admission).expect_err("both reports are refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 2, "{v:?}");
    assert!(v.iter().any(|x| x.reason.starts_with("SB-6: ") && x.reason.contains("twenty")), "{v:?}");
    assert!(v.iter().any(|x| x.reason.starts_with("SB-44: ") && x.reason.contains("`coerce` returned")), "{v:?}");
}

#[test]
fn sb_44_a_coercion_whose_key_the_report_has_no_effective_for_is_refused_at_prepare() {
    // SB-44a: the node satisfies 20.0 directly, so there is no preview; the report omits
    // the key from `effective` and claims 20 -> 40. A coercion applies a value, so a
    // report without it in `effective` has nothing to be compared with and is malformed.
    let mut spec = spec_with([(id("radio"), resource("test.device", &[("test.grid", Constraint::Eq { value: Scalar::try_from(20.0).unwrap() })]))].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(admission.coercions_preview.is_empty());
    let report = PrepareReport {
        effective: BTreeMap::new(),
        coercions: vec![ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(20.0).unwrap(), applied: Value::num(40.0).unwrap(), reason: "snapped".to_owned() }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let failed = collect_prepare(vec![(id("radio"), Ok(report))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("a coercion with no effective value for its key");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].reason.starts_with("SB-44a: ") && v[0].reason.contains("no effective value"), "{v:?}");
    assert_eq!(v[0].check, ns("ezsdr.coercion"));
    assert!(v[0].reason.contains("40.0"), "{v:?}");
}

#[test]
fn sb_44_a_report_that_omits_a_previewed_key_from_effective_is_refused_at_prepare() {
    // SB-44 (checked in MA-12's re-match loop): `coerce` previewed 19.5 -> 20 for the key, so a report that
    // leaves it out of `effective` would serve the Run a configuration without what
    // the Provider says it applies. The refusal is the key's alone, and `requested`
    // is the Spec's 19.5, never a value the report claims.
    let mut spec = spec_with([(id("radio"), resource("test.device", &[("test.grid", Constraint::Eq { value: Scalar::try_from(19.5).unwrap() })]))].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert_eq!(admission.coercions_preview.len(), 1, "the Kernel previewed 20.0 for 19.5");
    // `test.count` stays in `effective`, so the refusal is per key and not "the map is empty".
    let report = |effective: Option<Value>, coercions: Vec<ezsdr_kernel::spec::Coercion>| PrepareReport {
        effective: effective.into_iter().map(|v| (key("test.grid"), v)).chain([(key("test.count"), Value::from(2))]).collect(),
        coercions,
        warnings: Vec::new(),
        components: Default::default(),
    };
    let failed = collect_prepare(vec![(id("radio"), Ok(report(None, Vec::new())))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("the previewed key has no effective value");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "{v:?}");
    assert_eq!(v[0].check, ns("ezsdr.effective"));
    assert_eq!(v[0].key, Some(key("test.grid")));
    assert_eq!(v[0].requested, Some(Value::num(19.5).unwrap()), "the Spec's request, not a reported value");
    assert!(v[0].reason.starts_with("SB-44: ") && v[0].reason.contains("no effective") && v[0].reason.contains("20.0"), "{v:?}");
    // The control carries the coercion `coerce` returned (MA-12) and the previewed value.
    let preview = admission.coercions_preview[0].coercion.clone();
    collect_prepare(vec![(id("radio"), Ok(report(Some(Value::num(20.0).unwrap()), vec![preview])))], &spec, &profile, &fx.inputs(&providers), &admission)
        .expect("a report that carries the preview's coercion and value stays accepted");
}

#[test]
fn sb_44_a_report_that_applies_a_previewed_value_and_lists_no_coercion_is_refused_at_prepare() {
    // MA-12, SB-44: `coerce` previewed 19.5 -> 20, and the report applies 20 without saying so, which would leave the change out of the Manifest.
    let mut spec = spec_with([(id("radio"), resource("test.device", &[("test.grid", Constraint::Eq { value: Scalar::try_from(19.5).unwrap() })]))].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    let report = PrepareReport::new([(key("test.grid"), Value::num(20.0).unwrap())].into_iter().collect(), Vec::new());
    let failed = collect_prepare(vec![(id("radio"), Ok(report))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("the coercion is not listed");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    assert_eq!(v.len(), 1, "{v:?}");
    assert_eq!(v[0].check, ns("ezsdr.coercion"));
    assert_eq!(v[0].key, Some(key("test.grid")));
    assert_eq!(v[0].requested, Some(Value::num(19.5).unwrap()));
    assert!(v[0].reason.starts_with("SB-44: ") && v[0].reason.contains("lists no coercion"), "{v:?}");
}

#[test]
fn sb_44_a_value_coerce_applies_beside_the_request_is_listed_as_a_coercion() {
    // MA-12, SB-44: a value `coerce` applies that does not meet the request (SB-6a) is a change, and unlisted it would pass the policy unread.
    let num = |v: f64| Scalar::try_from(v).unwrap();
    let range = |min: f64, max: f64| Constraint::Range { min: Some(num(min)), max: Some(num(max)) };
    let eq = |v: f64| Constraint::Eq { value: num(v) };
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let run = |constraint: Constraint, p: TestProvider| {
        // Under `accept`, so that no refusal here is a policy's.
        let mut spec = spec_with([(id("radio"), resource("test.device", &[("test.grid", constraint)]))].into_iter().collect());
        spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
        let providers = one_provider("radio", &p);
        validate(&spec, &profile, &fx.inputs(&providers)).expect("validates")
    };
    let silent = |v: f64| TestProvider::new("radio", 2).with_applied("test.grid", Value::num(v).unwrap());
    // (request, Provider, the Spec's `Eq` value): refused, whether or not the node declares the request.
    for (constraint, p, requested) in [
        (eq(19.5), silent(20.0), Some(19.5)),
        (eq(20.0), silent(40.0), Some(20.0)),
        (range(10.0, 30.0), silent(40.0), None),
        // A coercion that names another value than `applied` holds lists nothing.
        (eq(19.5), silent(40.0).with_grid(20.0), Some(19.5)),
    ] {
        let out = run(constraint.clone(), p);
        assert_eq!(out.violations.len(), 1, "{constraint:?}: {:?}", out.violations);
        assert_eq!(out.violations[0].check, ns("ezsdr.coercion"));
        assert_eq!(out.violations[0].key, Some(key("test.grid")));
        assert_eq!(out.violations[0].requested, requested.map(|v| Value::num(v).unwrap()));
        assert!(out.violations[0].reason.starts_with("SB-44: ") && out.violations[0].reason.contains("no coercion"), "{:?}", out.violations);
        assert!(out.coercions_preview.is_empty(), "a refused key is not previewed: {:?}", out.coercions_preview);
    }
    // A request the value meets needs no coercion, the tolerance of a coercible key included; a listed coercion passes.
    for (constraint, p) in [
        (eq(20.0), silent(20.0)),
        (eq(20.0), silent(20.0 + 1e-13)),
        (Constraint::Nearest { value: num(20.0), min: Some(num(10.0)), max: Some(num(30.0)) }, silent(20.0)),
        (range(10.0, 30.0), silent(20.0)),
        (eq(19.5), TestProvider::new("radio", 2).with_grid(20.0)),
    ] {
        let out = run(constraint.clone(), p);
        assert!(out.violations.is_empty() && out.rejected.is_empty(), "{constraint:?}: {:?} {:?}", out.violations, out.rejected);
    }
}

#[test]
fn sb_44_a_previewed_key_is_omitted_beside_a_matching_prepare_coercion() {
    // SB-44a's own comparison accepts a prepare coercion that matches the preview, but
    // the report still carries no `effective` value for a previewed key: SB-44's
    // omission refusal is then the only violation. A key an earlier check refused gets
    // no second one.
    let mut spec = spec_with([(id("radio"), resource("test.device", &[("test.grid", Constraint::Eq { value: Scalar::try_from(19.5).unwrap() })]))].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert_eq!(admission.coercions_preview.len(), 1, "the Kernel previewed 20.0 for 19.5");
    let report = |effective: Option<Value>, applied: Value| PrepareReport {
        effective: effective.into_iter().map(|v| (key("test.grid"), v)).collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(19.5).unwrap(), applied, reason: "snapped".to_owned() }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let refusals = |report: PrepareReport| {
        let failed = collect_prepare(vec![(id("radio"), Ok(report))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("refused");
        let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
        v
    };

    // (1) The coercion agrees with the preview and `effective` omits the key: SB-44's
    // omission refusal alone.
    let v = refusals(report(None, Value::num(20.0).unwrap()));
    assert_eq!(v.len(), 1, "{v:?}");
    assert_eq!(v[0].check, ns("ezsdr.effective"));
    assert!(v[0].reason.starts_with("SB-44: ") && v[0].reason.contains("no effective"), "{v:?}");

    // (2) `effective` 20 with the same coercion: accepted.
    collect_prepare(vec![(id("radio"), Ok(report(Some(Value::num(20.0).unwrap()), Value::num(20.0).unwrap())))], &spec, &profile, &fx.inputs(&providers), &admission)
        .expect("`effective` 20 with a coercion applying 20 stays accepted");

    // (3) The coercion differs from the preview: SB-44a refuses the key, and SB-44's
    // omission check leaves the refused key alone.
    let v = refusals(report(None, Value::num(40.0).unwrap()));
    assert_eq!(v.len(), 1, "{v:?}");
    assert_eq!(v[0].check, ns("ezsdr.coercion"));
    assert!(v[0].reason.starts_with("SB-44a: ") && v[0].reason.contains("`coerce` returned"), "{v:?}");

    // (4) The coercion applies a wrong-kind value: SB-6 refuses the key, and neither
    // SB-44a nor SB-44's omission check adds a second violation.
    let v = refusals(report(None, Value::from("twenty")));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].reason.starts_with("SB-6: "), "{v:?}");
}

#[test]
fn sb_44_a_preview_is_looked_up_per_resource_and_key_by_both_callers() {
    // Two resources both coerce `test.grid` (19.5 -> 20 and 39.5 -> 40) and apply their
    // own previews. SB-44a's comparison and MA-12's both look the preview up through one
    // helper keyed on the resource and the key: a key-only lookup finds `a`'s 20 for `b`
    // and refuses `b`'s correct 40.
    let ask = |v: f64| {
        let mut r = resource("test.device", &[]);
        r.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(v).unwrap() });
        r
    };
    let mut spec = spec_with([(id("a"), ask(19.5)), (id("b"), ask(39.5))].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = distinct_instances(profile_binding(&["a", "b"]), &["a", "b"]);
    let fx = Fixture::new();
    let pa = TestProvider::new("a", 2).with_grid(20.0);
    let pb = TestProvider::new("b", 2).with_grid(20.0);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &pa as &dyn Provider), (id("b"), &pb as &dyn Provider)].into_iter().collect();
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert_eq!(admission.coercions_preview.len(), 2, "both resources coerced");
    let report = |requested: f64, applied: f64| PrepareReport {
        effective: [(key("test.grid"), Value::num(applied).unwrap())].into_iter().collect(),
        coercions: vec![ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(requested).unwrap(), applied: Value::num(applied).unwrap(), reason: "snapped".to_owned() }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let reports = vec![(id("a"), Ok(report(19.5, 20.0))), (id("b"), Ok(report(39.5, 40.0)))];
    collect_prepare(reports, &spec, &profile, &fx.inputs(&providers), &admission).expect("each resource applies its own preview");
}

#[test]
fn sb_44_a_coercion_is_charged_only_to_the_resource_it_was_computed_for() {
    // SB-44's obligation is that the value a fragment applies is the one `coerce`
    // returned **for that fragment's request**. `coerce` is called once per bound
    // node (SB-7), so a key alone does not name a preview: two resources may
    // constrain one key on two devices, and one of them coercing says nothing about
    // the other. Keyed on the key alone, `b` — satisfied directly, never passed to
    // `coerce` — was refused for not applying a value nobody computed for it.
    //
    // This is the ordinary two-channel Spec: two lines, each asking its own grid.
    let mut a = resource("test.device", &[]);
    a.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() });
    let mut b = resource("test.device", &[]);
    b.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(40.0).unwrap() });
    let mut spec = spec_with([(id("a"), a), (id("b"), b)].into_iter().collect());
    spec.policies.coercion.insert(key("test.grid"), CoercionPolicy::Accept);
    let profile = distinct_instances(profile_binding(&["a", "b"]), &["a", "b"]);

    let fx = Fixture::new();
    let pa = TestProvider::new("a", 2).with_grid(20.0);
    let pb = TestProvider::new("b", 2).with_grid(20.0);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &pa as &dyn Provider), (id("b"), &pb as &dyn Provider)].into_iter().collect();
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(admission.is_admitted());
    // Exactly one coercion, and it belongs to `a`: `b`'s 40.0 is a declared value.
    assert_eq!(admission.coercions_preview.len(), 1, "only `a` coerced");
    assert_eq!(admission.coercions_preview[0].resource, id("a"), "and the record says so");

    let reports = vec![
        (
            id("a"),
            Ok(PrepareReport {
                effective: [(key("test.grid"), Value::num(20.0).unwrap())].into_iter().collect(),
                coercions: vec![ezsdr_kernel::spec::Coercion {
                    key: key("test.grid"),
                    requested: Value::num(19.5).unwrap(),
                    applied: Value::num(20.0).unwrap(),
                    reason: "snapped to a multiple of 20".to_owned(),
                }],
                warnings: Vec::new(),
                components: Default::default(),
            }),
        ),
        (id("b"), Ok(PrepareReport { effective: [(key("test.grid"), Value::num(40.0).unwrap())].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() })),
    ];
    let reports = collect_prepare(reports, &spec, &profile, &fx.inputs(&providers), &admission).expect("`b` applied what it asked for and is not charged with `a`'s coercion");
    assert_eq!(reports.len(), 2);

    // The check is still live for the resource the preview *is* about: `a` applying
    // something other than the 20.0 `coerce` returned is SB-44's own refusal.
    let disagreeing = vec![
        (
            id("a"),
            Ok(PrepareReport {
                effective: [(key("test.grid"), Value::num(100.0).unwrap())].into_iter().collect(),
                coercions: vec![ezsdr_kernel::spec::Coercion {
                    key: key("test.grid"),
                    requested: Value::num(19.5).unwrap(),
                    applied: Value::num(20.0).unwrap(),
                    reason: "claims 20 and applies 100".to_owned(),
                }],
                warnings: Vec::new(),
                components: Default::default(),
            }),
        ),
        (id("b"), Ok(PrepareReport { effective: [(key("test.grid"), Value::num(40.0).unwrap())].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() })),
    ];
    let err = collect_prepare(disagreeing, &spec, &profile, &fx.inputs(&providers), &admission).expect_err("SB-44 still refuses the resource the preview is about");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = err else { panic!("expected violations") };
    assert!(v.iter().any(|x| x.reason.contains("SB-44") && x.reason.contains("a's effective")), "{v:?}");
}

#[test]
fn sb_3_two_bindings_with_one_description_may_be_two_objects() {
    // SB-3's identity is the **binding description** `(module, selector, profile)`:
    // two bindings that share one are one instance, and they must report one
    // `instance().id`. Two distinct Rust objects reporting one id is that legal case
    // — the runtime is free to hand the Kernel a fresh handle per name — and the
    // pointer comparison D44 replaced refused it, because two objects have two
    // addresses whatever their descriptions say.
    // Two `test.line` resources, so SB-34 gives each its own node and the only thing
    // under test is SB-3's instance identity.
    let spec = spec_with([(id("a"), resource("test.line", &[])), (id("b"), resource("test.line", &[]))].into_iter().collect());
    let profile = profile_binding(&["a", "b"]); // one description: empty selectors
    let fx = Fixture::new();
    let first = TestProvider::new("shared", 2);
    let second = TestProvider::new("shared", 2); // a second object, one declared id
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &first as &dyn Provider), (id("b"), &second as &dyn Provider)].into_iter().collect();
    validate(&spec, &profile, &fx.inputs(&providers)).expect("one description and one declared id is one instance, however many objects");

    // The second slot may carry a distinct Provider object even though SB-3 deduplicates
    // its binding description. Check both child paths in turn: one is matched for this
    // Spec and one remains unbound, but MA-10 covers both nodes in the second tree.
    for malformed_line in [0, 1] {
        let malformed_second = TestProvider::new("shared", 2).with_line_memory_domains(malformed_line, Vec::new());
        let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &first as &dyn Provider), (id("b"), &malformed_second as &dyn Provider)].into_iter().collect();
        let err = validate(&spec, &profile, &fx.inputs(&providers)).expect_err("MA-10 checks every node of each bound Provider object");
        assert!(
            matches!(&err, SpecError::Structural { reason }
            if reason.contains("MA-10")),
            "line {malformed_line}: {err:?}"
        );
    }

    // And the refusal the rule is for: one description, two declared ids.
    let other = TestProvider::new("other", 2);
    let disagreeing: BTreeMap<Ident, &dyn Provider> = [(id("a"), &first as &dyn Provider), (id("b"), &other as &dyn Provider)].into_iter().collect();
    let err = validate(&spec, &profile, &fx.inputs(&disagreeing)).expect_err("one description cannot name two instances");
    assert!(
        matches!(&err, SpecError::Structural { reason }
            if reason.contains("SB-3") && reason.contains("one binding description")),
        "{err:?}"
    );
}

#[test]
fn ma_41_an_absent_or_non_string_class_is_refused() {
    // MA-41 names three refusals — "an absent, non-string or unrecognised `class` is
    // refused rather than ignored" — for the reason the clause itself gives: ignoring
    // a misspelling turns it into agreement, and the class a misspelling lands on is
    // the one that may claim determinism. Reading the section through
    // `and_then(as_str)` refused only the third.
    let spec = minimal_spec();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let fx = Fixture::new();
    let with_time = |section: serde_json::Value| {
        let mut profile = profile_binding(&["radio"]);
        profile.environment.insert(ns("ezsdr.time"), section);
        profile
    };
    for (section, expected) in
        [(serde_json::json!({ "clas": "hardware" }), "declares no `class`"), (serde_json::json!({}), "declares no `class`"), (serde_json::json!({ "class": 3 }), "is not a string")]
    {
        let profile = with_time(section.clone());
        let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("binding itself is fine");
        let err = plan(&spec, &profile, &admission, &fx.inputs(&providers)).expect_err("MA-41 refuses it rather than deriving a class");
        assert!(
            matches!(&err, SpecError::Structural { reason }
                if reason.contains("MA-41") && reason.contains(expected)),
            "{section}: {err:?}"
        );
    }
    // The section is optional; only a section that is *present* must declare a class.
    let profile = profile_binding(&["radio"]);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    plan(&spec, &profile, &admission, &fx.inputs(&providers)).expect("no ezsdr.time section is not a declaration to disagree with");
}

#[test]
fn sb_39_a_malformed_arm_order_entry_is_refused() {
    // SB-39 exists because `v3/changelog/v3.0.20.md:56-59` records that with a shared
    // PPS the device that sources it must be started first or start-up fails, and its
    // answer is that the order is a property of the plan. An entry whose `before` or
    // `after` is missing or misspelled contributed no edge and left the fragments in
    // name order — so the PPS source armed second, which is the failure itself, with
    // no diagnostic.
    let spec = spec_with([(id("zsource"), resource("test.device", &[])), (id("asink"), resource("test.device", &[]))].into_iter().collect());
    let pz = TestProvider::new("zsource", 2);
    let pa = TestProvider::new("asink", 2);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("zsource"), &pz as &dyn Provider), (id("asink"), &pa as &dyn Provider)].into_iter().collect();
    let with_order = |section: serde_json::Value| {
        let mut profile = distinct_instances(profile_binding(&["zsource", "asink"]), &["zsource", "asink"]);
        profile.authority = id("zsource");
        profile.environment.insert(ns("ezsdr.arm_order"), section);
        profile
    };
    let mut fx2 = Fixture::new();
    fx2.authorities.insert(id("zsource"), AuthorityDescriptor { module: mref("ezsdr.test.provider"), governs: vec![ClockDomainId::HOST_MONOTONIC], pacing: Pacing::FreeRunning });

    // The well-formed entry orders the plan, which is what the refusals protect.
    let profile = with_order(serde_json::json!([{ "before": "zsource", "after": "asink" }]));
    let admission = validate(&spec, &profile, &fx2.inputs(&providers)).expect("validates");
    let p = plan(&spec, &profile, &admission, &fx2.inputs(&providers)).expect("plans");
    assert_eq!(p.fragments[0].id, id("zsource"), "the declared edge beats name order");

    for section in [
        serde_json::json!([{ "befor": "zsource", "after": "asink" }]),
        serde_json::json!([{ "before": "zsource" }]),
        serde_json::json!([{ "before": 1, "after": "asink" }]),
        serde_json::json!({ "before": "zsource", "after": "asink" }),
    ] {
        let profile = with_order(section.clone());
        let admission = validate(&spec, &profile, &fx2.inputs(&providers)).expect("validates");
        let err = plan(&spec, &profile, &admission, &fx2.inputs(&providers)).expect_err("a malformed entry is refused, not dropped");
        assert!(matches!(&err, SpecError::Structural { reason } if reason.contains("SB-39")), "{section}: {err:?}");
    }
    // A member the entry does not have is named, not passed over.
    let profile = with_order(serde_json::json!([{ "before": "zsource", "after": "asink", "aftr": "zsource" }]));
    let admission = validate(&spec, &profile, &fx2.inputs(&providers)).expect("validates");
    let err = plan(&spec, &profile, &admission, &fx2.inputs(&providers)).expect_err("an unknown member is refused");
    assert!(matches!(&err, SpecError::Structural { reason } if reason.contains("SB-39") && reason.contains("carries the member `aftr`, which is not before or after")), "{err:?}");
}

#[test]
fn sb_39_an_arm_order_edge_holds_for_the_whole_instance() {
    // KC-13: the plan orders instances. `a` (the radio) and `z` (a line of it) carry one binding description, so they are one
    // instance, and `b` is another, between them by name.
    let spec = spec_with([(id("a"), resource("test.device", &[])), (id("z"), resource("test.line", &[])), (id("b"), resource("test.device", &[]))].into_iter().collect());
    let radio = TestProvider::new("radio", 2);
    let other = TestProvider::new("other", 2);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &radio as &dyn Provider), (id("z"), &radio as &dyn Provider), (id("b"), &other as &dyn Provider)].into_iter().collect();
    let fx = Fixture::new();
    let planned = |edges: serde_json::Value| {
        let mut profile = distinct_instances(profile_binding(&["a", "z", "b"]), &["b"]);
        profile.environment.insert(ns("ezsdr.arm_order"), edges);
        validate_then_plan(&spec, &profile, &fx.inputs(&providers))
    };
    let order = |edges| planned(edges).expect("plans").fragments.iter().map(|f| f.id.to_string()).collect::<Vec<_>>();
    assert_eq!(order(serde_json::json!([])), ["a", "z", "b"], "an instance's fragments are together");
    assert_eq!(order(serde_json::json!([{ "before": "a", "after": "b" }])), ["a", "z", "b"], "the edge from one of its names");
    assert_eq!(order(serde_json::json!([{ "before": "b", "after": "z" }])), ["b", "a", "z"], "the edge onto its second name");
    for edges in [
        serde_json::json!([{ "before": "a", "after": "b" }, { "before": "b", "after": "z" }]),
        serde_json::json!([{ "before": "z", "after": "a" }]),
        serde_json::json!([{ "before": "b", "after": "b" }]),
    ] {
        let refused = planned(edges.clone());
        assert!(matches!(refused, Err(SpecError::ArmCycle { .. })), "{edges}: {refused:?}");
    }
    let unknown = planned(serde_json::json!([{ "before": "ghost", "after": "z" }]));
    assert!(matches!(&unknown, Err(SpecError::Structural { reason }) if reason.contains("unknown fragment")), "{unknown:?}");
}

#[test]
fn sb_39_two_islands_of_one_executor_are_ordered_together() {
    // `island_0` and `island_2` are one Executor's, `island_1` another's.
    let spec = minimal_spec();
    let radio = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &radio);
    let mut fx = Fixture::new();
    let exec = fx.executors[&id("exec")].clone();
    fx.executors.insert(id("exec2"), exec);
    let mut profile = profile_binding(&["radio"]);
    bind_exec(&mut profile);
    profile.bindings.insert(id("exec2"), bind("ezsdr.test.executor"));
    profile.placements.islands = [(2, "exec"), (1, "exec2"), (0, "exec")].into_iter().map(|(n, executor)| IslandDecl { components: Vec::new(), ..island(n, executor) }).collect();
    let order = |edges: serde_json::Value| {
        let mut profile = profile.clone();
        profile.environment.insert(ns("ezsdr.arm_order"), edges);
        validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect("plans").fragments.iter().map(|f| f.id.to_string()).collect::<Vec<_>>()
    };
    assert_eq!(order(serde_json::json!([])), ["island_0", "island_2", "island_1", "radio"]);
    assert_eq!(order(serde_json::json!([{ "before": "island_1", "after": "island_2" }])), ["island_1", "island_0", "island_2", "radio"]);
}

#[test]
fn sb_39_the_plan_records_the_contract_the_link_actually_carries() {
    // SB-39 says the plan carries "the DataLink declarations", and a declaration that
    // names the wrong contract is worse than a missing one: the plan reaches the
    // Manifest (RS-38) and is what a Link Module's `create(&DataLinkDecl)` receives
    // (MA-27). Resolving the consumer through `graph.components` alone and defaulting
    // to `ezsdr.control` gave that default to every link whose consumer is a resource
    // port — Vision §7's own `PHY component -> Radio Port` — after `validate` had
    // already checked SC-3 against the real one.
    let sc16 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.sc16").expect("id");
    let mut spec = minimal_spec();
    spec.resources.insert(id("line0"), resource("test.line", &[]));
    spec.graph.components.insert(id("src"), support::source_component(sc16.clone()));
    spec.graph.links.push(ezsdr_kernel::spec::LinkReq {
        from: PortRef { component: id("src"), port: id("out") },
        to: PortRef { component: id("line0"), port: id("tx") },
        policy: BackPressure::DropOldest,
        capacity: 4,
    });
    let mut profile = profile_binding(&["radio", "line0"]);
    bind_exec(&mut profile);
    profile.placements.islands.push(IslandDecl { id: IslandId::local(0), executor: id("exec"), components: vec![member("src")], affinity: None, rt_policy: None });
    select_test_links(&spec, &mut profile);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("radio"), &p as &dyn Provider), (id("line0"), &p as &dyn Provider)].into_iter().collect();
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    let plan = plan(&spec, &profile, &admission, &fx.inputs(&providers)).expect("plans");
    assert_eq!(plan.links.len(), 1);
    assert_eq!(plan.links[0].contract, sc16, "the bound line's `tx` carries sc16, which is what SC-3 was checked against");
}

#[test]
fn sb_44_a_coercion_of_an_unrequested_key_is_refused_at_validate() {
    // SB-44: a report's coercions are what `coerce` returned **for the request**, so a
    // coercion of a key the request does not name is a malformed report. D42 made that
    // a refusal at `prepare`; the identical report reaching `validate` entered
    // `coercions_preview` unchecked, and the SB-45/46 policy loop then applied that
    // key's own default to a key nobody asked about — under `reject` it would fail a
    // dry run over a key absent from the Spec, and the Manifest recorded a
    // substitution of a value nobody requested.
    let spec = minimal_spec();
    let mut with_grid = spec.clone();
    with_grid.resources.get_mut(&id("radio")).expect("the fixture's resource").requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() });
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_grid(20.0).with_stray_coercion();
    let providers = one_provider("radio", &p);
    let admission = validate(&with_grid, &profile, &fx.inputs(&providers)).expect("runs");
    assert!(!admission.is_admitted(), "a malformed report is refused");
    assert!(admission.violations.iter().any(|v| v.reason.contains("SB-44") && v.reason.contains("test.flag") && v.reason.contains("does not name")), "{:?}", admission.violations);
    // `requested` is what the experimenter asked. A key the request does not name
    // asks no one value, so the Provider's reported `false` is not it (SB-6, SB-44).
    let strays: Vec<_> = admission.violations.iter().filter(|v| v.check == ns("ezsdr.coercion") && v.reason.starts_with("SB-44: ") && v.key == Some(key("test.flag"))).collect();
    assert_eq!(strays.len(), 1, "no other violation is SB-44's: {:?}", admission.violations);
    let stray = strays[0];
    assert_eq!(stray.check, ns("ezsdr.coercion"));
    assert_eq!(stray.key, Some(key("test.flag")));
    assert_eq!(stray.requested, None, "a key the request does not name asks no one value, not the Provider's reported false");
    assert!(stray.reason.contains("test.flag") && stray.reason.contains("does not name"), "{stray:?}");
    assert!(stray.reason.contains("false") && stray.reason.contains("true"), "the reason keeps the reported coercion: {stray:?}");
    // And it is not recorded. `coercions_preview` reaches the Manifest through the
    // `AdmissionResult` (SB-38): recording the stray there kept both harms the refusal
    // exists to prevent — a substitution of a value nobody requested in the document,
    // and that key's own policy default firing for a key nobody named.
    assert!(admission.coercions_preview.iter().all(|p| p.coercion.key != key("test.flag")), "{:?}", admission.coercions_preview);
    assert!(admission.warnings.iter().all(|w| !format!("{w:?}").contains("test.flag")), "{:?}", admission.warnings);
}

#[test]
fn sb_44_a_coercion_of_an_unrequested_key_is_refused_at_prepare() {
    // The refusal above is `validate`'s; D42's is a **second implementation** at
    // `prepare`, and `prepare` is the point whose reports the Manifest records. A
    // report whose `coercions` name a key the request does not is malformed (SB-44),
    // so the fragment fails the transaction (SB-42): left to the policy loop, the
    // stray reached the Manifest as a substitution of a value nobody requested, and
    // that key's own policy default fired for a key nobody named.
    let spec = minimal_spec();
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("runs");
    assert!(admission.is_admitted(), "{admission:?}");
    // What the double's `with_stray_coercion` reports for the same request
    // (`coercions` is replayed at `prepare`, MA-12), and `minimal_spec`'s resource
    // never names `test.flag`.
    let stray = PrepareReport {
        effective: BTreeMap::new(),
        coercions: vec![ezsdr_kernel::spec::Coercion { key: key("test.flag"), requested: Value::from(false), applied: Value::from(true), reason: "a key the request does not name".to_owned() }],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let err = collect_prepare(vec![(id("radio"), Ok(stray))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("a coercion of a key the request does not name");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = err else { panic!("violations") };
    assert!(v.iter().any(|x| x.check == ns("ezsdr.coercion") && x.reason.contains("SB-44") && x.reason.contains("test.flag") && x.reason.contains("does not name")), "{v:?}");
    // The `prepare`-stage twin: the report names `test.flag`, which the request does
    // not, so `requested` is `None` rather than the reported `false` (SB-6, SB-44).
    let strays: Vec<_> = v.iter().filter(|x| x.check == ns("ezsdr.coercion") && x.reason.starts_with("SB-44: ") && x.key == Some(key("test.flag"))).collect();
    assert_eq!(v.len(), 1, "the stray is the only violation: {v:?}");
    assert_eq!(strays.len(), 1, "{v:?}");
    let stray = strays[0];
    assert_eq!(stray.check, ns("ezsdr.coercion"));
    assert_eq!(stray.key, Some(key("test.flag")));
    assert_eq!(stray.requested, None, "a key the request does not name asks no one value, not the Provider's reported false");
    assert!(stray.reason.starts_with("SB-44: "), "{v:?}");
    assert!(stray.reason.contains("test.flag") && stray.reason.contains("does not name"), "{v:?}");
    assert!(stray.reason.contains("false") && stray.reason.contains("true"), "the reason keeps the reported coercion: {v:?}");

    // Two distinct stray keys: one violation per key.
    let coercion = |k: &str| ezsdr_kernel::spec::Coercion { key: key(k), requested: Value::from(false), applied: Value::from(true), reason: "a key the request does not name".to_owned() };
    let two = PrepareReport { effective: BTreeMap::new(), coercions: vec![coercion("test.flag"), coercion("test.other")], warnings: Vec::new(), components: Default::default() };
    let err = collect_prepare(vec![(id("radio"), Ok(two))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("two strays");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = err else { panic!("violations") };
    assert_eq!(v.len(), 2, "{v:?}");
    assert!(v.iter().any(|x| x.key == Some(key("test.flag"))) && v.iter().any(|x| x.key == Some(key("test.other"))), "{v:?}");
}

#[test]
fn sb_30_prepare_refuses_an_admission_result_from_another_spec() {
    // SB-30 makes `prepare` a gate in its own right, and `collect_prepare` does not
    // require `plan`'s output — which is why it checks the admission itself. But
    // "admitted" is only "nothing was rejected", which `AdmissionResult::default()`
    // satisfies, so a stale or hand-built result passed: every `matched` lookup then
    // missed and MA-12's narrowing check, SB-44's preview comparison and the constraint
    // re-match were all skipped in silence. SB-39 guards the same hole one stage
    // earlier, which is what makes the gap reachable rather than theoretical.
    let mut req = resource("test.device", &[]);
    req.requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(40.0).unwrap() });
    let spec = spec_with([(id("radio"), req)].into_iter().collect());
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let report = || PrepareReport {
        // A value the Spec never asked for and the node does not declare.
        effective: [(key("test.grid"), Value::num(999.0).unwrap())].into_iter().collect(),
        coercions: Vec::new(),
        warnings: Vec::new(),
        components: Default::default(),
    };
    let real = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    collect_prepare(vec![(id("radio"), Ok(report()))], &spec, &profile, &fx.inputs(&providers), &real).expect_err("the real admission catches it");

    let foreign = ezsdr_kernel::binding::AdmissionResult::default();
    assert!(foreign.is_admitted(), "an empty result is `admitted`, which is the hole");
    let err = collect_prepare(vec![(id("radio"), Ok(report()))], &spec, &profile, &fx.inputs(&providers), &foreign).expect_err("and an admission that is not this Run's is refused, not believed");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = err else { panic!("violations") };
    assert!(v.iter().any(|x| x.reason.contains("not this Run's")), "{v:?}");
}

#[test]
fn sb_6_equality_is_exact_and_the_matcher_agrees() {
    // SB-6 knows **one** relation for "these are one value": exact numeric
    // comparison. `Eq`, `Nearest`, `Set`, `Range`, `PartialEq` and SC-2's
    // "identical re-registration" all decide by it, so none of them can disagree.
    //
    // Canonical form is **document** identity, not value identity, and the two
    // coincide only while |v| <= 2^53 (OV-15a). Above that a float's canonical text
    // is the shortest decimal that *names the f64*, not the number's exact decimal —
    // so deciding equality by the form was wrong in both directions, and the second
    // direction is the dangerous one: it called two different numbers equal.
    let two60 = 1_152_921_504_606_846_976_i64;
    let shortest_naming_two60 = 1_152_921_504_606_847_000_i64;
    let cases: &[(i64, f64, bool)] = &[
        (1, 1.0, true),
        (10_000_000_000_000_000, 1e16, true),
        // One number, two canonical forms and two hashes. Still one value.
        (two60, two60 as f64, true),
        // One canonical form, two numbers. `ContractRegistry::register` took this for
        // an identical re-registration and discarded the other definition (SC-2).
        (shortest_naming_two60, two60 as f64, false),
        (i64::MAX, i64::MAX as f64, false),
        (3, 3.5, false),
    ];
    let written = |v: &Value| ezsdr_kernel::hash::canonical_json(&serde_json::to_value(v).expect("serialises")).expect("finite");
    for &(i, f, want) in cases {
        let (a, b) = (Scalar::from(i), Scalar::try_from(f).unwrap());
        assert_eq!(a == b, want, "Scalar {i} vs {f}");
        assert_eq!(Value::from(a.clone()) == Value::from(b.clone()), want, "Value {i} vs {f}");
        assert_eq!(satisfies(&Constraint::Eq { value: b.clone() }, &CapabilityValue::One { value: a.clone() }).expect("both are numbers"), want, "Eq {f} against a declared {i}");
        // A degenerate `Range` is the same question asked of the ordering, so it must
        // give the same answer — the split between "equality" and "ordering" is what
        // let `Eq` and `Range{v,v}` disagree.
        assert_eq!(
            satisfies(&Constraint::Range { min: Some(b.clone()), max: Some(b.clone()) }, &CapabilityValue::One { value: a.clone() }).expect("both are numbers"),
            want,
            "Range[{f},{f}] against a declared {i}"
        );
    }

    // The order across kinds, in both directions: an `Int` bound against a `Num` and
    // a `Num` bound against an `Int`.
    let num = |x: f64| Scalar::try_from(x).unwrap();
    let range = |lo: Scalar, hi: Scalar| Constraint::Range { min: Some(lo), max: Some(hi) };
    for (constraint, value, want) in [
        (range(Scalar::from(1), Scalar::from(3)), num(2.5), true),
        (range(Scalar::from(3), Scalar::from(4)), num(2.5), false),
        (range(num(1.5), num(2.5)), Scalar::from(2), true),
        (range(num(2.5), num(3.5)), Scalar::from(2), false),
    ] {
        let declared = CapabilityValue::One { value };
        assert_eq!(satisfies(&constraint, &declared).expect("both are numbers"), want);
    }

    // OV-15a's coincidence, stated as the fact it is rather than as the criterion:
    // one value has one hash while |v| <= 2^53, and above it may not.
    assert_eq!(written(&Value::from(1)), written(&Value::num(1.0).unwrap()), "one value, one hash");
    assert_eq!(written(&Value::from(10_000_000_000_000_000)), written(&Value::num(1e16).unwrap()), "and above 2^53 the forms may still agree");
    assert_ne!(written(&Value::from(two60)), written(&Value::num(two60 as f64).unwrap()), "but they need not: one value, two documents");
    assert_eq!(written(&Value::from(shortest_naming_two60)), written(&Value::num(two60 as f64).unwrap()), "and one document may name two values, which is why the form is not the criterion");
}

#[test]
fn sb_11_the_declared_vocabulary_major_is_checked() {
    // SB-11: `requirements.vocabularies` lists "the Vocabulary majors this Spec's keys
    // belong to". Nothing read `major`, so the field was a declaration with no reader
    // and a Spec written against a future major validated against the registered one —
    // the shape D40 withdrew `constraints_hit` for.
    let mut spec = minimal_spec();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    validate(&spec, &profile, &fx.inputs(&providers)).expect("major 1 is what is registered");

    spec.requirements.vocabularies[0].major = 2;
    let err = validate(&spec, &profile, &fx.inputs(&providers)).expect_err("a Spec's keys belong to a major the registry does not have");
    assert!(
        matches!(&err, SpecError::Structural { reason }
            if reason.contains("SB-11") && reason.contains("major 2")),
        "{err:?}"
    );

    // An unregistered id is refused before this, by SB-2's prefix check: the Spec's
    // keys then belong to no listed Vocabulary at all.
    spec.requirements.vocabularies[0].id = ns("absent");
    spec.requirements.vocabularies[0].major = 1;
    assert!(matches!(validate(&spec, &profile, &fx.inputs(&providers)), Err(SpecError::UnknownKey { .. })));
}

#[test]
fn rs_52_a_scheduled_update_states_no_class() {
    // RS-52 (item 3): `ActionTemplate::UpdateParameter` has no `class` field, so a
    // scheduled update states none and `validate` has no equality to check. The
    // declaration is read at KC-24's step 5, where the entry is admitted at `arm`
    // (KC-17); a class this test used to write into the entry no longer exists to
    // disagree with. What `validate` still holds is SB-16's target and SB-2's key.
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let scheduled = |key_name: &str, value: Value| {
        let mut spec = minimal_spec();
        spec.schedule
            .push(ScheduleEntry { at: SpecTime { clock: id("radio"), offset_ticks: 0 }, action: ActionTemplate::UpdateParameter { target: support::target("radio"), key: key(key_name), value } });
        spec
    };
    // `test.gain` is the fixture's num-typed Provider parameter and declares a class, so
    // the entry validates. `test.count` is a declared key with no `update_class`: a
    // fixed declaration is a declaration gap, refused here (plan §5's
    // `Failed { validate }`), because the entry states no class for `arm` to compare
    // (KC-24 step 5 reads it when the entry is admitted).
    validate(&scheduled("test.gain", Value::from(1)), &profile, &fx.inputs(&providers)).expect("the entry states no class, and the declaration it names gives one");
    let err = validate(&scheduled("test.count", Value::from(1)), &profile, &fx.inputs(&providers)).expect_err("a fixed declaration is a gap validate refuses");
    assert!(
        matches!(&err, SpecError::Structural { reason }
            if reason.contains("RS-52") && reason.contains("declares no update class")),
        "{err:?}"
    );

    // SB-2: the entry's value is still checked against its `KeyDecl`'s kind, which is
    // `validate`'s reader of the declaration.
    let err = validate(&scheduled("test.gain", Value::from(true)), &profile, &fx.inputs(&providers)).expect_err("Bool does not fill a Num declaration");
    assert!(matches!(&err, SpecError::KeyShape { .. }), "{err:?}");
}
#[test]
fn sb_16_a_schedule_entry_may_target_a_component() {
    // SB-16, RS-52 (item 3): a schedule entry names a resource, an output or a graph
    // component, and a component's key is declared by that component's own
    // `ParamDecl` — never by a Vocabulary `KeyDecl`, so a `proc.`-prefixed key needs
    // no Vocabulary at all. A fixed or missing declaration is a declaration gap and is
    // refused by `validate` (plan §5's `Failed { validate }`); the class itself is
    // read at KC-24's step 5 when `arm` admits the entry.
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let cf32 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let scheduled = |declared_key: &str, entry_key: &str, param: Option<UpdateClass>| {
        let mut spec = minimal_spec();
        let mut c = support::recorder_component(cf32.clone());
        c.params[0].key = key(declared_key);
        c.params[0].update_class = param;
        c.params[0].default = Value::from(false);
        c.params[0].schema = serde_json::json!({ "type": "boolean" });
        spec.graph.components.insert(id("proc"), c);
        spec.schedule.push(ScheduleEntry {
            at: SpecTime { clock: id("radio"), offset_ticks: 0 },
            action: ActionTemplate::UpdateParameter { target: Target::Component { component: id("proc") }, key: key(entry_key), value: Value::from(true) },
        });
        spec
    };
    // A component's parameter key needs no Vocabulary prefix at all (P1-2, item 3):
    // `proc` is declared by no Vocabulary.
    validate(&scheduled("proc.threshold", "proc.threshold", Some(UpdateClass::BlockBoundary)), &profile, &fx.inputs(&providers)).expect("a component key is owned by its component");
    // A key the component declares fixed, and one whose `ParamDecl` is missing, are
    // both declaration gaps: `validate` refuses each with RS-52, at the schedule
    // entry that names them.
    let err = validate(&scheduled("test.flag", "test.flag", None), &profile, &fx.inputs(&providers)).expect_err("a fixed declaration is a gap validate refuses");
    assert!(
        matches!(&err, SpecError::Structural { reason }
            if reason.contains("RS-52") && reason.contains("declares no update class")),
        "{err:?}"
    );
    let err = validate(&scheduled("test.flag", "test.missing", Some(UpdateClass::BlockBoundary)), &profile, &fx.inputs(&providers)).expect_err("a missing declaration is a gap validate refuses");
    assert!(
        matches!(&err, SpecError::Structural { reason }
            if reason.contains("RS-52") && reason.contains("declares no update class")),
        "{err:?}"
    );
    // The no-fallback rule (item 3): `test.gain`'s `KeyDecl` declares `hardware_timed`,
    // so a fallback would resolve a class where the component's own declaration gives
    // none — and each of these must still be refused as a gap, not admitted.
    let err = validate(&scheduled("test.gain", "test.gain", None), &profile, &fx.inputs(&providers)).expect_err("a fixed `test.gain` does not fall back to its Vocabulary class");
    assert!(
        matches!(&err, SpecError::Structural { reason }
            if reason.contains("RS-52") && reason.contains("declares no update class")),
        "{err:?}"
    );
    let err = validate(&scheduled("test.flag", "test.gain", Some(UpdateClass::Cold)), &profile, &fx.inputs(&providers)).expect_err("a missing `test.gain` declaration does not fall back either");
    assert!(
        matches!(&err, SpecError::Structural { reason }
            if reason.contains("RS-52") && reason.contains("declares no update class")),
        "{err:?}"
    );
    // A component's value is judged by its own declaration and not by the Vocabulary:
    // the entry sets `test.gain`, whose `KeyDecl` is a `Num`, with a `Bool`.
    validate(&scheduled("test.gain", "test.gain", Some(UpdateClass::HardwareTimed)), &profile, &fx.inputs(&providers)).expect("no Vocabulary kind applies to a component value");
    // The same key on a `{resource}` target is refused: a Provider key is a
    // Vocabulary key (SB-2).
    let mut resource_key = minimal_spec();
    resource_key.schedule.push(ScheduleEntry {
        at: SpecTime { clock: id("radio"), offset_ticks: 0 },
        action: ActionTemplate::UpdateParameter { target: Target::Resource { resource: id("radio"), path: String::new() }, key: key("proc.threshold"), value: Value::from(true) },
    });
    let err = validate(&resource_key, &profile, &fx.inputs(&providers)).expect_err("no Vocabulary owns `proc`");
    assert!(matches!(&err, SpecError::UnknownKey { key, .. } if key.starts_with("proc.threshold")), "{err:?}");
    // A component's params neither lend a class to a Provider key nor shadow the one
    // its `KeyDecl` declares: for a `{resource}` target the Vocabulary is the only
    // source (SB-2, plan §5). `test.grid`'s `KeyDecl` in this fixture states no class,
    // and the component's `BlockBoundary` does not supply one.
    let with_component = |key_name: &str, param: Option<UpdateClass>| {
        let mut spec = minimal_spec();
        let mut c = support::recorder_component(cf32.clone());
        c.params[0].key = key(key_name);
        c.params[0].update_class = param;
        c.params[0].default = Value::num(0.0).unwrap();
        c.params[0].schema = serde_json::json!({ "type": "number" });
        spec.graph.components.insert(id("proc"), c);
        spec.schedule.push(ScheduleEntry {
            at: SpecTime { clock: id("radio"), offset_ticks: 0 },
            action: ActionTemplate::UpdateParameter { target: Target::Resource { resource: id("radio"), path: String::new() }, key: key(key_name), value: Value::num(1.0).unwrap() },
        });
        spec
    };
    let err = validate(&with_component("test.grid", Some(UpdateClass::BlockBoundary)), &profile, &fx.inputs(&providers)).expect_err("a component's params do not declare a Provider key's class");
    assert!(
        matches!(&err, SpecError::Structural { reason }
            if reason.contains("RS-52") && reason.contains("declares no update class")),
        "{err:?}"
    );
    validate(&with_component("test.gain", Some(UpdateClass::BlockBoundary)), &profile, &fx.inputs(&providers)).expect("the Vocabulary's declaration is the one that counts");
}
#[test]
fn sb_16_a_scheduled_command_to_a_component_is_refused() {
    // SB-16, NX-7: a component applies no Command, and the ActionTemplate has no Emit, so a scheduled Command addressed to a component is refused here, with the one text admission gives a Session's,
    // rather than failing the Run at its first step. The refusal stands in `plan()` too (SB-39). Controls: a Command to a resource, and an UpdateParameter, a SetTimer and a Stop of a component, validate.
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let cf32 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let scheduled = |action: ActionTemplate| {
        let mut spec = minimal_spec();
        let mut c = support::recorder_component(cf32.clone());
        c.params[0].key = key("proc.threshold");
        c.params[0].update_class = Some(UpdateClass::BlockBoundary);
        c.params[0].default = Value::from(false);
        c.params[0].schema = serde_json::json!({ "type": "boolean" });
        spec.graph.components.insert(id("proc"), c);
        spec.schedule.push(ScheduleEntry { at: SpecTime { clock: id("radio"), offset_ticks: 0 }, action });
        spec
    };
    let component = || Target::Component { component: id("proc") };
    let command = |target: Target| ActionTemplate::Command { target, ns: ezsdr_kernel::spec::Namespace::parse("test").unwrap(), verb: id("go"), params: BTreeMap::new() };
    let spec = scheduled(command(component()));
    let err = validate(&spec, &profile, &fx.inputs(&providers)).expect_err("a component applies no Command");
    assert!(matches!(&err, SpecError::Structural { reason } if reason == "NX-7: a component applies no Command or Emit, and proc is a component"), "{err:?}");
    // plan() reruns the structural checks against a Spec that has changed since validate (SB-39).
    let admission = validate(&scheduled(command(Target::Resource { resource: id("radio"), path: String::new() })), &profile, &fx.inputs(&providers)).expect("a Command to a resource validates");
    let err = plan(&spec, &profile, &admission, &fx.inputs(&providers)).expect_err("plan() refuses it too");
    assert!(matches!(&err, SpecError::Structural { reason } if reason.starts_with("NX-7: ")), "{err:?}");
    // An undeclared component is still SB-16's refusal, found first.
    let err = validate(&scheduled(command(Target::Component { component: id("ghost") })), &profile, &fx.inputs(&providers)).expect_err("an undeclared component");
    assert!(matches!(&err, SpecError::Structural { reason } if reason.contains("SB-16")), "{err:?}");
    for action in [
        ActionTemplate::UpdateParameter { target: component(), key: key("proc.threshold"), value: Value::from(true) },
        ActionTemplate::SetTimer { target: component(), token: 1 },
        ActionTemplate::Stop { target: Some(component()) },
    ] {
        validate(&scheduled(action), &profile, &fx.inputs(&providers)).expect("an Action a component applies validates");
    }
}

#[test]
fn sb_02_a_component_value_is_not_checked_against_the_vocabulary_kind() {
    // P1-3 (review, item 3): a component's `schema` is opaque, so the key's
    // Vocabulary kind does not apply to a value it is updated with. `test.gain` is a
    // `Num` key, and the component accepts a `Bool`.
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let cf32 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let mut component = support::recorder_component(cf32);
    component.params[0].key = key("test.gain");
    component.params[0].update_class = Some(UpdateClass::HardwareTimed);
    component.params[0].default = Value::from(false);
    let mut spec = minimal_spec();
    spec.graph.components.insert(id("proc"), component);
    spec.schedule.push(ScheduleEntry {
        at: SpecTime { clock: id("radio"), offset_ticks: 0 },
        action: ActionTemplate::UpdateParameter { target: Target::Component { component: id("proc") }, key: key("test.gain"), value: Value::from(true) },
    });
    validate(&spec, &profile, &fx.inputs(&providers)).expect("a component value is judged by its schema, which the Kernel does not read");
}

#[test]
fn sb_02_one_key_declared_differently_by_two_components() {
    // Item 3 (#5's per-component rule): a component's key is owned by the component
    // that declares it, so two components may declare one key under different classes
    // and a schedule entry to each is admissible (the class it gets is admission's,
    // KC-24 step 5). Different components are a different owner, not a conflict.
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let cf32 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let component = |name: &str, class: Option<UpdateClass>| {
        let mut c = support::recorder_component(cf32.clone());
        c.id = id(name);
        c.params[0].key = key("test.flag");
        c.params[0].update_class = class;
        c.params[0].default = Value::from(false);
        c.params[0].schema = serde_json::json!({ "type": "boolean" });
        c
    };
    let scheduled_to = |name: &str| {
        let mut spec = minimal_spec();
        spec.graph.components.insert(id("cold"), component("cold", Some(UpdateClass::Cold)));
        spec.graph.components.insert(id("hot"), component("hot", Some(UpdateClass::HardwareTimed)));
        spec.schedule.push(ScheduleEntry {
            at: SpecTime { clock: id("radio"), offset_ticks: 0 },
            action: ActionTemplate::UpdateParameter { target: Target::Component { component: id(name) }, key: key("test.flag"), value: Value::from(true) },
        });
        spec
    };
    validate(&scheduled_to("cold"), &profile, &fx.inputs(&providers)).expect("cold's declaration is its own");
    validate(&scheduled_to("hot"), &profile, &fx.inputs(&providers)).expect("hot's declaration is its own");
}
#[test]
fn sb_02_values_are_checked_against_their_key_decl() {
    // The one scan (item 3) covers an output's `params` and a schedule entry's value,
    // and the shared compatibility rule is `Num` accepts an `Int` scalar and every
    // other pair is same-kind.
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let output_with = |key_name: &str, value: Value| {
        let mut spec = minimal_spec();
        spec.outputs.push(OutputReq {
            id: id("rec"),
            kind: ns("test.capture"),
            feed: SinkFeed { port: PortRef { component: id("radio"), port: id("rx") }, policy: BackPressure::DropOldest, capacity: 1 },
            params: [(key(key_name), value)].into_iter().collect(),
        });
        spec
    };
    let err = validate(&output_with("test.grid", Value::from(true)), &profile, &fx.inputs(&providers)).expect_err("Bool is not a Num");
    assert!(matches!(&err, SpecError::KeyShape { .. }), "{err:?}");
    let err = validate(&output_with("test.count", Value::num(1.0).expect("finite")), &profile, &fx.inputs(&providers)).expect_err("Num is not an Int");
    assert!(matches!(&err, SpecError::KeyShape { .. }), "{err:?}");
    // The schedule path: `test.gain` is a `Num` key declared `hardware_timed`.
    let scheduled = |value: Value| {
        let mut spec = minimal_spec();
        spec.schedule.push(ScheduleEntry {
            at: SpecTime { clock: id("radio"), offset_ticks: 0 },
            action: ActionTemplate::UpdateParameter { target: Target::Resource { resource: id("radio"), path: String::new() }, key: key("test.gain"), value },
        });
        spec
    };
    validate(&scheduled(Value::from(1)), &profile, &fx.inputs(&providers)).expect("an Int fills a Num declaration");
    let err = validate(&scheduled(Value::from(true)), &profile, &fx.inputs(&providers)).expect_err("Bool does not fill a Num declaration");
    assert!(matches!(&err, SpecError::KeyShape { .. }), "{err:?}");
}

#[test]
fn sb_02_a_list_value_matches_only_a_list_declaration() {
    // P2-2 (review): `kind_accepts` judges a `List` or `Map` by its outer kind, so a
    // `List` fills a `List` declaration and not an `Int` one.
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let list = || Value::List(vec![Scalar::Int(1)]);
    let scheduled = |key_name: &str, value: Value| {
        let mut spec = minimal_spec();
        spec.schedule.push(ScheduleEntry {
            at: SpecTime { clock: id("radio"), offset_ticks: 0 },
            action: ActionTemplate::UpdateParameter { target: Target::Resource { resource: id("radio"), path: String::new() }, key: key(key_name), value },
        });
        spec
    };
    validate(&scheduled("test.list", list()), &profile, &fx.inputs(&providers)).expect("a List fills a List declaration");
    let err = validate(&scheduled("test.count", list()), &profile, &fx.inputs(&providers)).expect_err("a List does not fill an Int declaration");
    assert!(matches!(&err, SpecError::KeyShape { .. }), "{err:?}");
}

#[test]
fn sb_16_a_scheduled_command_names_a_declared_verb() {
    // SB-16: a mistyped verb is refused before anything runs, not answered after the measurement.
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let scheduled = |ns: &str, verb: &str| {
        let mut spec = minimal_spec();
        spec.schedule.push(ScheduleEntry {
            at: SpecTime { clock: id("radio"), offset_ticks: 0 },
            action: ActionTemplate::Command {
                target: Target::Resource { resource: id("radio"), path: String::new() },
                ns: ezsdr_kernel::spec::Namespace::parse(ns).unwrap(),
                verb: id(verb),
                params: BTreeMap::new(),
            },
        });
        validate(&spec, &profile, &fx.inputs(&providers)).map(|_| ())
    };
    scheduled("test", "sweep").expect("a declared Command");
    // A Vocabulary the Spec does not require: its major would go unchecked (SB-11).
    let mut unrequired = minimal_spec();
    unrequired.requirements.vocabularies.clear();
    unrequired.resources.get_mut(&id("radio")).unwrap().requires.clear(); // so that no key of the Vocabulary asks for it first
    unrequired.schedule.push(ScheduleEntry {
        at: SpecTime { clock: id("radio"), offset_ticks: 0 },
        action: ActionTemplate::Command {
            target: Target::Resource { resource: id("radio"), path: String::new() },
            ns: ezsdr_kernel::spec::Namespace::parse("test").unwrap(),
            verb: id("sweep"),
            params: BTreeMap::new(),
        },
    });
    let err = validate(&unrequired, &profile, &fx.inputs(&providers)).expect_err("refused");
    let expected = "SB-16: schedule entry's command test.sweep: the Spec does not require the Vocabulary test; list it in requirements.vocabularies";
    assert!(matches!(&err, SpecError::Structural { reason } if reason == expected), "{err:?}");
    // Undeclared, declared as another rule, and a namespace no Vocabulary claims.
    for (ns, verb, hint) in [("test", "captur", "; test declares capture, sweep, go, probe"), ("test", "start_repeat", "; test declares capture, sweep, go, probe"), ("nobody", "sweep", "")] {
        let err = scheduled(ns, verb).expect_err("refused");
        let expected = format!("SB-16: schedule entry's command: no loaded Vocabulary declares {ns}.{verb} as a Command{hint}");
        assert!(matches!(&err, SpecError::Structural { reason } if *reason == expected), "{err:?}");
    }
}

#[test]
fn sb_02_the_ext_owner_is_checked_at_every_key_position() {
    // MA-34 (item 3): an `ext.` key's Module id must name a registered Module at
    // every position the one scan covers, not only at a resource's `requires`.
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let mut coercion = minimal_spec();
    coercion.policies.coercion.insert(key("ext.nobody.mod.x"), CoercionPolicy::Warn);
    let err = validate(&coercion, &profile, &fx.inputs(&providers)).expect_err("no Module owns the prefix");
    assert!(matches!(&err, SpecError::UnknownKey { reason, .. } if reason.contains("no registered Module")), "{err:?}");
    let mut output = minimal_spec();
    output.outputs.push(OutputReq {
        id: id("rec"),
        kind: ns("test.capture"),
        feed: SinkFeed { port: PortRef { component: id("radio"), port: id("rx") }, policy: BackPressure::DropOldest, capacity: 1 },
        params: [(key("ext.nobody.mod.x"), Value::from(1))].into_iter().collect(),
    });
    let err = validate(&output, &profile, &fx.inputs(&providers)).expect_err("no Module owns the prefix");
    assert!(matches!(&err, SpecError::UnknownKey { reason, .. } if reason.contains("no registered Module")), "{err:?}");
    // P2-1: the schedule `{resource}` position.
    let mut scheduled = minimal_spec();
    scheduled.schedule.push(ScheduleEntry {
        at: SpecTime { clock: id("radio"), offset_ticks: 0 },
        action: ActionTemplate::UpdateParameter { target: Target::Resource { resource: id("radio"), path: String::new() }, key: key("ext.nobody.mod.x"), value: Value::from(1) },
    });
    let err = validate(&scheduled, &profile, &fx.inputs(&providers)).expect_err("no Module owns the prefix");
    assert!(matches!(&err, SpecError::UnknownKey { reason, .. } if reason.contains("no registered Module")), "{err:?}");
    // P1-1 (review): `ext.` is stripped once. `ext.ext.ezsdr.test.provider.x` is a
    // legal key whose real owner would be a Module id beginning `ext.ezsdr…`, which
    // no registry holds; stripping every leading `ext.` made `ezsdr.test.provider`
    // "own" it.
    let mut doubled = minimal_spec();
    doubled.policies.coercion.insert(key("ext.ext.ezsdr.test.provider.x"), CoercionPolicy::Warn);
    let err = validate(&doubled, &profile, &fx.inputs(&providers)).expect_err("the doubled ext. is not ezsdr.test.provider's");
    assert!(matches!(&err, SpecError::UnknownKey { reason, .. } if reason.contains("no registered Module")), "{err:?}");
    // P2-1: a non-`ext.` key whose prefix is declared but that has no `KeyDecl` is
    // refused at the coercion and output positions (item 3; before 3a only a
    // resource's `requires` was checked).
    let mut undeclared = minimal_spec();
    undeclared.policies.coercion.insert(key("test.undeclared"), CoercionPolicy::Warn);
    let err = validate(&undeclared, &profile, &fx.inputs(&providers)).expect_err("no KeyDecl declares test.undeclared");
    assert!(matches!(&err, SpecError::UnknownKey { reason, .. } if reason.contains("no registered Vocabulary")), "{err:?}");
    let mut undeclared_output = minimal_spec();
    undeclared_output.outputs.push(OutputReq {
        id: id("rec"),
        kind: ns("test.capture"),
        feed: SinkFeed { port: PortRef { component: id("radio"), port: id("rx") }, policy: BackPressure::DropOldest, capacity: 1 },
        params: [(key("test.undeclared"), Value::from(1))].into_iter().collect(),
    });
    let err = validate(&undeclared_output, &profile, &fx.inputs(&providers)).expect_err("no KeyDecl declares test.undeclared");
    assert!(matches!(&err, SpecError::UnknownKey { reason, .. } if reason.contains("no registered Vocabulary")), "{err:?}");
}

#[test]
fn ma_37_a_component_declares_each_parameter_key_once() {
    // One `ParamDecl` per key inside one component: two would leave the update class
    // and the default to whichever a reader happened to find (item 3). Two components
    // may still declare one key (sb_02_one_key_declared_differently_by_two_components).
    //
    // MA-37 also says a descriptor is validated **before anything reads** it (review
    // P2-5): the schedule entry here names the duplicated key, and the refusal must
    // still be MA-37's, not `declared_class`'s RS-52.
    //
    // The **first** declaration is fixed for the Run and `declared_class` finds the
    // first, so a schedule loop running above the descriptor check would read `None`
    // there and refuse RS-52's declaration gap. Only the descriptor-validated-first
    // order reaches MA-37's duplicate-key refusal (review round 2).
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let cf32 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let mut c = support::recorder_component(cf32);
    c.params[0].update_class = None;
    let duplicate = c.params[0].clone();
    c.params.push(duplicate);
    let mut spec = minimal_spec();
    spec.graph.components.insert(id("proc"), c);
    spec.schedule.push(ScheduleEntry {
        at: SpecTime { clock: id("radio"), offset_ticks: 0 },
        action: ActionTemplate::UpdateParameter { target: Target::Component { component: id("proc") }, key: key("test.capture"), value: Value::from(true) },
    });
    let err = validate(&spec, &profile, &fx.inputs(&providers)).expect_err("the same key is declared twice");
    assert!(
        matches!(&err, SpecError::Structural { reason }
            if reason.contains("MA-37") && reason.contains("duplicate parameter key")),
        "{err:?}"
    );
}

#[test]
fn sb_15a_link_direction_is_checked() {
    // SB-15a: a link's `from` names an `out` port and its `to` an `in` port, and the
    // check runs **before** SC-3, because a producer-to-consumer contract check is
    // well posed only once which end is which has been established. `Port.direction`
    // was carried through the whole compile path and never read, so `a.in → b.in`
    // validated and planned and SC-3 was evaluated on an orientation nothing had
    // checked (finding D47).
    let cf32 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let linked = |from: (&str, &str), to: (&str, &str)| {
        let mut spec = minimal_spec();
        spec.graph.components.insert(id("src"), support::source_component(cf32.clone()));
        spec.graph.components.insert(id("dst"), support::recorder_component(cf32.clone()));
        spec.graph.links.push(ezsdr_kernel::spec::LinkReq {
            from: PortRef { component: id(from.0), port: id(from.1) },
            to: PortRef { component: id(to.0), port: id(to.1) },
            policy: BackPressure::DropOldest,
            capacity: 4,
        });
        spec
    };
    let mut profile = profile_binding(&["radio"]);
    bind_exec(&mut profile);
    profile.placements.islands.push(IslandDecl { id: IslandId::local(0), executor: id("exec"), components: vec![member("src"), member("dst")], affinity: None, rt_policy: None });
    let valid_link = linked(("src", "out"), ("dst", "in"));
    select_test_links(&valid_link, &mut profile);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);

    validate(&valid_link, &profile, &fx.inputs(&providers)).expect("out -> in is the one orientation a link has");

    for (from, to, why) in [(("dst", "in"), ("dst", "in"), "a consumer cannot produce"), (("src", "out"), ("src", "out"), "a producer cannot consume")] {
        let err = validate(&linked(from, to), &profile, &fx.inputs(&providers)).expect_err(why);
        assert!(matches!(&err, SpecError::Structural { reason } if reason.contains("SB-15a")), "{why}: {err:?}");
    }

    // And on a bound resource's port, which is the endpoint SB-15 added: the double's
    // line declares `rx` as `out` and `tx` as `in`.
    let mut spec = minimal_spec();
    spec.resources.insert(id("line0"), resource("test.line", &[]));
    spec.graph.components.insert(id("dst"), support::recorder_component(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.sc16").expect("id")));
    spec.graph.links.push(ezsdr_kernel::spec::LinkReq {
        from: PortRef { component: id("line0"), port: id("tx") },
        to: PortRef { component: id("dst"), port: id("in") },
        policy: BackPressure::DropOldest,
        capacity: 4,
    });
    let mut profile = profile_binding(&["radio", "line0"]);
    bind_exec(&mut profile);
    profile.placements.islands.push(IslandDecl { id: IslandId::local(0), executor: id("exec"), components: vec![member("dst")], affinity: None, rt_policy: None });
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("radio"), &p as &dyn Provider), (id("line0"), &p as &dyn Provider)].into_iter().collect();
    let err = validate(&spec, &profile, &fx.inputs(&providers)).expect_err("a resource's `tx` is where samples arrive, not where they leave");
    assert!(matches!(&err, SpecError::Structural { reason } if reason.contains("SB-15a")), "{err:?}");
}

// ---------------------------------------------------------------- the PDU contract in the graph (Phase 10 stage D1, SC-4)

fn pdu_contract() -> ezsdr_kernel::contract::DataContractId {
    ezsdr_kernel::contract::DataContractId::parse("ezsdr.pdu.bytes").expect("id")
}

/// A component `detect` whose one `out` port, `frames`, carries `contract`.
fn frames_source(contract: ezsdr_kernel::contract::DataContractId) -> ezsdr_kernel::module_api::ComponentDescriptor {
    let mut c = support::source_component(contract);
    c.ports[0].name = id("frames");
    c
}

/// A Spec linking `detect.frames` (carrying `from`) to `answer.in` (taking `to`), with
/// the Island and the link placement a plan needs.
fn pdu_edge(from: ezsdr_kernel::contract::DataContractId, to: ezsdr_kernel::contract::DataContractId) -> (ExperimentSpec, BindingProfile) {
    let mut spec = minimal_spec();
    spec.graph.components.insert(id("detect"), frames_source(from));
    let mut answer = support::recorder_component(to);
    answer.id = id("answer");
    spec.graph.components.insert(id("answer"), answer);
    spec.graph.links.push(ezsdr_kernel::spec::LinkReq {
        from: PortRef { component: id("detect"), port: id("frames") },
        to: PortRef { component: id("answer"), port: id("in") },
        policy: BackPressure::Block,
        capacity: 4,
    });
    let mut profile = profile_binding(&["radio"]);
    bind_exec(&mut profile);
    profile.placements.islands.push(IslandDecl { id: IslandId::local(0), executor: id("exec"), components: vec![member("detect"), member("answer")], affinity: None, rt_policy: None });
    select_test_links(&spec, &mut profile);
    (spec, profile)
}

#[test]
fn sb_15_a_pdu_port_does_not_link_to_a_cf32_port() {
    // SC-3 is the only contract check, and it reads the registry: the PDU contract
    // takes only itself, and no sample-stream contract takes it.
    let cf32 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);

    let (spec, profile) = pdu_edge(pdu_contract(), pdu_contract());
    let planned = validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect("a PDU port links to a PDU port");
    assert_eq!(planned.links.len(), 1, "the one graph link is planned");

    for (from, to, producer, consumer) in [(pdu_contract(), cf32.clone(), "ezsdr.pdu.bytes", "ezsdr.stream.cf32"), (cf32, pdu_contract(), "ezsdr.stream.cf32", "ezsdr.pdu.bytes")] {
        let (spec, profile) = pdu_edge(from, to);
        let reason = refusal(validate(&spec, &profile, &fx.inputs(&providers)));
        assert!(reason.starts_with("Structural") && reason.contains(&format!("contract {producer} is not accepted by {consumer}")), "{reason}");
    }
}

#[test]
fn sb_17_a_pdu_sink_is_admitted_when_its_descriptor_lists_the_contract() {
    // P10-7: a PDU Sink is not in v4.0, but the contract admits one as a Module whose
    // descriptor lists it; nothing in the Kernel names the contract.
    let feed = |policy| {
        let (mut spec, mut profile) = pdu_edge(pdu_contract(), pdu_contract());
        spec.outputs.push(ezsdr_kernel::spec::OutputReq { feed: ezsdr_kernel::spec::SinkFeed { port: PortRef { component: id("detect"), port: id("frames") }, policy, capacity: 4 }, ..output("rec") });
        profile.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
        select_test_links(&spec, &mut profile);
        (spec, profile)
    };
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let with = |sink: &TestSink, policy| {
        let (spec, profile) = feed(policy);
        let mut fx = Fixture::new();
        fx.sinks = [(id("rec"), sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
        validate(&spec, &profile, &fx.inputs(&providers)).map(|_| ())
    };
    let pdu_sink = TestSink::new(pdu_contract());
    with(&pdu_sink, BackPressure::DropOldest).expect("a Sink listing ezsdr.pdu.bytes takes a PDU feed");
    with(&pdu_sink, BackPressure::DropNewest).expect("and so does the other drop-class policy");
    let reason = refusal(with(&cf32_sink(), BackPressure::DropOldest));
    assert!(reason.contains("SB-17, SC-3") && reason.contains("ezsdr.pdu.bytes") && reason.contains("does not consume"), "{reason}");
    // SC-21 does not depend on the contract.
    let reason = refusal(with(&pdu_sink, BackPressure::Block));
    assert!(reason.contains("SC-21"), "{reason}");
}

#[test]
fn ma_37_a_component_with_a_pdu_port_is_a_valid_descriptor() {
    let ids = ContractRegistry::with_standard_contracts().ids();
    frames_source(pdu_contract()).validate(&ids).expect("a registered PDU contract is a valid port contract");
    let ghost = ezsdr_kernel::contract::DataContractId::parse("vendor.unregistered").expect("id");
    let err = frames_source(ghost).validate(&ids).expect_err("an unregistered contract is still refused");
    assert!(err.message.contains("MA-37") && err.message.contains("vendor.unregistered"), "{err:?}");
}

#[test]
fn sb_39_plan_refuses_a_pdu_to_cf32_edge_on_its_own() {
    // `plan` runs the endpoint checks again (SB-39), so a Spec whose edge `validate`
    // never saw is refused by SC-3 there too, beside an admission from the valid one.
    let cf32 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id");
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let (valid, profile) = pdu_edge(pdu_contract(), pdu_contract());
    let admission = validate(&valid, &profile, &fx.inputs(&providers)).expect("the PDU to PDU baseline validates");
    plan(&valid, &profile, &admission, &fx.inputs(&providers)).expect("and plans with its own admission");
    for (from, to, producer, consumer) in [(pdu_contract(), cf32.clone(), "ezsdr.pdu.bytes", "ezsdr.stream.cf32"), (cf32, pdu_contract(), "ezsdr.stream.cf32", "ezsdr.pdu.bytes")] {
        let (malformed, _) = pdu_edge(from, to);
        let reason = refusal(plan(&malformed, &profile, &admission, &fx.inputs(&providers)));
        assert!(reason.starts_with("Structural") && reason.contains(&format!("contract {producer} is not accepted by {consumer}")), "{reason}");
    }
}

// ---------------------------------------------------------------- bindings and roles (SB-22…SB-22h, SB-24, D95–D99)

/// A binding with no selector, profile or feed (SB-22).
fn bind(module: &str) -> ezsdr_kernel::binding::Binding {
    ezsdr_kernel::binding::Binding { module: mref(module).into(), feed: None, selector: BTreeMap::new(), profile: None }
}

/// An Island's entry for `component`, in memory domain 0 (SB-25, MA-38).
fn member(component: &str) -> ComponentPlacement {
    ComponentPlacement { component: id(component), memory_domain: MemoryDomainId::local(0) }
}

/// An Island with no components on the named executor (MA-38).
fn island(local: u32, executor: &str) -> IslandDecl {
    IslandDecl { id: IslandId::local(local), executor: id(executor), components: Vec::new(), affinity: None, rt_policy: None }
}

fn cf32_sink() -> TestSink {
    TestSink::new(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id"))
}

/// The feed of an output recording `radio`'s `rx` port (SB-17).
fn radio_feed(capacity: u32) -> ezsdr_kernel::spec::SinkFeed {
    ezsdr_kernel::spec::SinkFeed { port: PortRef { component: id("radio"), port: id("rx") }, policy: BackPressure::DropOldest, capacity }
}

fn output(name: &str) -> ezsdr_kernel::spec::OutputReq {
    ezsdr_kernel::spec::OutputReq { id: id(name), kind: ns("test.capture"), feed: radio_feed(4), params: BTreeMap::new() }
}

/// Registers Vision §7's `sim-engine`, an Authority and nothing else, and hands in its
/// descriptor under `name` (SB-24, D92, D98).
fn with_sim_engine(fx: &mut Fixture<'_>, name: &str) -> ModuleRef {
    let sim = mref("ezsdr.test.sim_engine");
    let mut engine = support::test_provider_descriptor();
    engine.id = sim.id.clone();
    engine.roles = vec![Role::Authority];
    fx.registry.register(engine, Factories { authority: true, ..Factories::default() }).expect("an Authority-only Module registers");
    fx.authorities.insert(id(name), AuthorityDescriptor { module: sim.clone(), governs: Vec::new(), pacing: Pacing::FreeRunning });
    sim
}

/// The refusal as text, so an assertion names the rule it expects.
fn refusal<T: std::fmt::Debug>(r: Result<T, SpecError>) -> String {
    match r {
        Ok(v) => panic!("expected a refusal, got {v:?}"),
        Err(e) => format!("{e:?}"),
    }
}

fn roles_of(plan: &ezsdr_kernel::plan::ExecutionPlan) -> BTreeMap<String, Role> {
    plan.fragments.iter().map(|f| (f.id.to_string(), f.role)).collect()
}

#[test]
fn sb_01_every_name_grammar_is_enforced_at_the_document_boundary() {
    // D95: each of these was `#[serde(transparent)]` over a string, so a document could
    // carry a name no Rust caller could have built. Each is now read through its own
    // `parse`, so deserialisation and parsing agree on every input below.
    fn agrees<T: serde::de::DeserializeOwned + std::fmt::Debug>(good: &[&str], bad: &[&str], parse: impl Fn(&str) -> bool) {
        for s in good {
            assert!(parse(s), "{s:?} parses");
            assert!(serde_json::from_value::<T>(serde_json::json!(s)).is_ok(), "{s:?} deserialises");
        }
        for s in bad {
            assert!(!parse(s), "{s:?} does not parse");
            let e = serde_json::from_value::<T>(serde_json::json!(s)).expect_err(s);
            assert!(e.to_string().contains("SB-1"), "{s:?}: {e}");
        }
    }
    use ezsdr_kernel::contract::DataContractId;
    use ezsdr_kernel::event::EventKind;
    use ezsdr_kernel::id::{ModuleId, ResourceId};
    let long = "a".repeat(257);
    let hex = "0".repeat(64);
    let good_hash = format!("sha256:{hex}");
    let upper_hash = format!("sha256:{}", "A".repeat(64));
    let short_hash = format!("sha256:{}", "0".repeat(63));
    agrees::<Ident>(&["radio", "radio_0", "a1"], &["Radio", "0radio", "a-b", "", "Bad Name!", "a.b"], |s| Ident::parse(s).is_ok());
    agrees::<Namespace>(&["test", "test.device"], &["A..B", "test.", ".test", "Test.x", ""], |s| Namespace::parse(s).is_ok());
    agrees::<Key>(&["test.count", "ext.My-Mod.x"], &["nodot", "ext.foo", "Test.count", "test..x"], |s| Key::parse(s).is_ok());
    agrees::<ModuleId>(&["ezsdr.test.provider", "My-Mod.x_2"], &["bad id!", "a..b", "", &long], |s| ModuleId::parse(s).is_ok());
    agrees::<EventKind>(&["ezsdr.EVENTS_DROPPED", "test.custom"], &["9 bad", "a..b", "", "a-b", "EVENTS_DROPPED"], |s| EventKind::parse(s).is_ok());
    agrees::<DataContractId>(&["ezsdr.stream.cf32"], &["NOTNS", "Ezsdr.stream", "ezsdr"], |s| DataContractId::parse(s).is_ok());
    agrees::<ContentHash>(&[&good_hash], &["garbage", &upper_hash, &short_hash], |s| ContentHash::parse(s).is_ok());
    // A `ResourceId` is an object; its path takes SB-1's grammar and its node X7.
    let deep = vec!["a"; 17].join("/");
    for (path, ok) in [("radio/rx/0", true), ("a//b", false), ("a/b c", false), (deep.as_str(), false)] {
        let parsed = serde_json::from_value::<ResourceId>(serde_json::json!({ "node": 0, "path": path }));
        assert_eq!(parsed.is_ok(), ok, "{path}: {parsed:?}");
        assert_eq!(ResourceId::parse(path).is_ok(), ok, "{path}");
    }

    // At any depth and as a map key: a binding named `Bad Name!` no longer deserialises,
    // and neither does a port reference no `Ident` can spell (SC-1).
    let profile = serde_json::json!({
        "version": 1,
        "authority": "radio",
        "bindings": { "Bad Name!": { "module": { "id": "ezsdr.test.provider", "version": { "major": 1, "minor": 0, "patch": 0 } } } }
    });
    assert!(refusal(BindingProfile::from_json(&profile)).contains("SB-1"));
    let mut doc = serde_json::to_value(minimal_spec()).expect("serialises");
    doc["outputs"] = serde_json::json!([{
        "id": "rec", "kind": "test.capture", "params": {},
        "feed": { "port": { "component": "Radio", "port": "rx" }, "policy": "drop_oldest", "capacity": 4 }
    }]);
    assert!(refusal(ExperimentSpec::from_json(&doc)).contains("SB-1"));

    // A Rust caller cannot build an unparsed `ResourceId`: its fields are private and
    // `parse`, `child` and `parent` are its only constructors (SB-1).
}

#[test]
fn sb_22_the_runtime_is_read_only_under_slot_names() {
    // SB-22: what the runtime supplies under a name that fills no slot is never read.
    // The X7 sweep, SB-3's path check and the `sink` reservation used to walk every entry
    // handed in, so an unused descriptor could refuse a Run, while the need search had
    // already been restricted to the resource slots (finding D96).
    use ezsdr_kernel::id::ResourceId;
    let spec = minimal_spec();
    let profile = profile_binding(&["radio"]);
    let mut fx = Fixture::new();
    fx.executors
        .insert(id("ghost"), ExecutorDescriptor { module: mref("ezsdr.test.executor"), kind: ns("test.executor"), memory_domains: Vec::new(), impl_kinds: Vec::new(), capabilities: BTreeMap::new() });
    fx.authorities.insert(id("ghost"), AuthorityDescriptor { module: mref("ezsdr.nobody"), governs: vec![ClockDomainId::local(9)], pacing: Pacing::FreeRunning });
    let ghost_sink = cf32_sink().reading(Vec::new());
    fx.sinks = [(id("ghost"), &ghost_sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    let radio = TestProvider::new("radio", 2);
    // Rooted at the reserved `sink` segment, and another Module version: every
    // check that reads an instance would refuse it.
    let ghost = TestProvider::new("sink", 2)
        .with_instance_id(ResourceId::parse("sink").expect("a path"))
        .with_module(ModuleRef { id: mid("ezsdr.test.provider"), version: ezsdr_kernel::module_api::Version::new(7, 0, 0) });
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("radio"), &radio as &dyn Provider), (id("ghost"), &ghost as &dyn Provider)].into_iter().collect();
    let built = validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect("nothing supplied under `ghost` is read");
    assert_eq!(roles_of(&built).keys().collect::<Vec<_>>(), ["radio"]);
    // The same object under a slot's name is read, and refused.
    let as_slot = one_provider("radio", &ghost);
    assert!(validate(&spec, &profile, &fx.inputs(&as_slot)).is_err());
}

#[test]
fn sb_22b_spec_run_slots() {
    // SB-22b: one slot per resource, per output and per distinct executor name, and one
    // for `authority` unless it names a resource, which the Authority then rides on.
    let mut fx = Fixture::new();
    let sim = with_sim_engine(&mut fx, "sim");
    let sink = cf32_sink();
    fx.sinks = [(id("rec"), &sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    let mut spec = minimal_spec();
    spec.outputs.push(output("rec"));
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    bind_exec(&mut profile);
    profile.placements.islands = vec![island(0, "exec"), island(1, "exec")];
    profile.bindings.insert(id("sim"), ezsdr_kernel::binding::Binding { module: sim.into(), ..bind("ezsdr.test.sink") });
    profile.authority = id("sim");
    select_test_links(&spec, &mut profile);
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let built = validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect("plans");
    let want: BTreeMap<String, Role> =
        [("island_0", Role::Executor), ("island_1", Role::Executor), ("radio", Role::Provider), ("rec", Role::Sink), ("sim", Role::Authority)].into_iter().map(|(n, r)| (n.to_owned(), r)).collect();
    assert_eq!(roles_of(&built), want, "one Executor slot serves both Islands");
    assert_eq!(built.authority, id("sim"));
    // Riding: `authority` names the resource and adds no slot of its own.
    profile.bindings.remove(&id("sim"));
    profile.authority = id("radio");
    let built = validate_then_plan(&spec, &profile, &fx.inputs(&providers)).expect("plans");
    assert!(built.fragments.iter().all(|f| f.role != Role::Authority));
    assert_eq!(built.authority, id("radio"));
}

#[test]
fn sb_22c_session_derivation_table() {
    // SB-22c / SB-T2: a Session's implicit Spec is derived binding by binding, by the
    // first row that applies, and the Spec Run rules then judge it unchanged.
    let mut fx = Fixture::new();
    fx.is_session = true;
    let sim = with_sim_engine(&mut fx, "sim");
    let sink = cf32_sink();
    let sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = [(id("rec"), &sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    fx.sinks = sinks.clone();
    let mut profile = profile_binding(&["radio"]); // row 3
    bind_exec(&mut profile); // row 1
    profile.placements.islands.push(island(0, "exec"));
    profile.bindings.insert(id("rec"), ezsdr_kernel::binding::Binding { feed: Some(radio_feed(4)), ..bind("ezsdr.test.sink") }); // row 2
    profile.bindings.insert(id("sim"), ezsdr_kernel::binding::Binding { module: sim.into(), ..bind("ezsdr.test.sink") }); // row 4
    profile.authority = id("sim");
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let spec = ezsdr_kernel::session::implicit_spec(&profile, &fx.registry, &providers, &sinks, &Default::default()).expect("derives");
    assert_eq!(spec.resources.keys().collect::<Vec<_>>(), [&id("radio")]);
    assert_eq!(spec.resources[&id("radio")].kind, ns("test.device"), "the instance's own root kind");
    assert!(spec.resources[&id("radio")].requires.is_empty());
    assert_eq!(spec.outputs, vec![output("rec")], "the binding's feed, the Sink's first artifact kind");
    assert!(spec.graph.components.is_empty(), "a Sink is never a graph component");
    let mut planned = profile.clone();
    select_test_links(&spec, &mut planned);
    let built = validate_then_plan(&spec, &planned, &fx.inputs(&providers)).expect("the Session plans");
    let want: BTreeMap<String, Role> = [("island_0", Role::Executor), ("radio", Role::Provider), ("rec", Role::Sink), ("sim", Role::Authority)].into_iter().map(|(n, r)| (n.to_owned(), r)).collect();
    assert_eq!(roles_of(&built), want);

    // Row 5: a feedless Sink binding fills no slot, and `validate` refuses it.
    let mut spare = planned.clone();
    spare.bindings.insert(id("spare"), bind("ezsdr.test.sink"));
    let spec5 = ezsdr_kernel::session::implicit_spec(&spare, &fx.registry, &providers, &sinks, &Default::default()).expect("derives");
    assert_eq!(spec5, spec);
    assert!(refusal(validate(&spec5, &spare, &fx.inputs(&providers))).contains("SB-22d: binding spare plays no role"));

    // Row 3 named by `authority` is a resource the Authority rides on. The same
    // Provider+Authority binding in a Spec Run whose Spec does not name it is a slot
    // of its own: only a Spec can say a Provider-capable binding is not a device.
    let mut clocked = distinct_instances(profile_binding(&["radio", "clock"]), &["radio", "clock"]);
    clocked.authority = id("clock");
    let clock = TestProvider::new("clock", 2);
    let both: BTreeMap<Ident, &dyn Provider> = [(id("radio"), &p as &dyn Provider), (id("clock"), &clock as &dyn Provider)].into_iter().collect();
    let mut fx2 = Fixture::new();
    fx2.is_session = true;
    fx2.authorities.insert(id("clock"), AuthorityDescriptor { module: mref("ezsdr.test.provider"), governs: Vec::new(), pacing: Pacing::FreeRunning });
    let no_sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = BTreeMap::new();
    let session = ezsdr_kernel::session::implicit_spec(&clocked, &fx2.registry, &both, &no_sinks, &Default::default()).expect("derives");
    assert_eq!(session.resources.keys().collect::<Vec<_>>(), [&id("clock"), &id("radio")]);
    let built = validate_then_plan(&session, &clocked, &fx2.inputs(&both)).expect("plans");
    assert_eq!(roles_of(&built).get("clock"), Some(&Role::Provider));
    fx2.is_session = false;
    let built = validate_then_plan(&minimal_spec(), &clocked, &fx2.inputs(&both)).expect("plans");
    assert_eq!(roles_of(&built).get("clock"), Some(&Role::Authority));

    // The derivation refuses only what its row cannot read — registered roles, then the
    // role, then the instance — with SB-22e's and SB-22f's errors.
    let v9 = ModuleRef { id: mid("ezsdr.test.sink"), version: ezsdr_kernel::module_api::Version::new(9, 0, 0) };
    let unregistered_sink = |p: &BindingProfile| {
        let mut p = p.clone();
        p.bindings.get_mut(&id("rec")).expect("bound").module = v9.clone().into();
        p
    };
    let reason = refusal(ezsdr_kernel::session::implicit_spec(&unregistered_sink(&profile), &fx.registry, &providers, &sinks, &Default::default()));
    assert!(reason.contains("SB-22e: binding rec needs ezsdr.test.sink ^9.0.0; registered: 1.0.0"), "{reason}");
    let mut not_a_sink = profile.clone();
    not_a_sink.bindings.get_mut(&id("rec")).expect("bound").module = mref("ezsdr.test.provider").into();
    let e = ezsdr_kernel::session::implicit_spec(&not_a_sink, &fx.registry, &providers, &no_sinks, &Default::default()).expect_err("role before instance");
    assert!(matches!(&e, SpecError::WrongBindingRole { expected, .. } if expected == "Sink"), "{e:?}");
    assert!(refusal(ezsdr_kernel::session::implicit_spec(&profile, &fx.registry, &providers, &no_sinks, &Default::default())).contains("SB-22f: no Sink instance for binding rec"));
    // Row 2 also reads the Sink's first artifact kind: one that writes none has none to
    // give its output (RS-12).
    let mute = cf32_sink().writing(Vec::new());
    let mute_sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = [(id("rec"), &mute as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    assert!(refusal(ezsdr_kernel::session::implicit_spec(&profile, &fx.registry, &providers, &mute_sinks, &Default::default())).contains("RS-12: Sink binding rec declares no artifact kind"));
    let no_providers: BTreeMap<Ident, &dyn Provider> = BTreeMap::new();
    assert!(refusal(ezsdr_kernel::session::implicit_spec(&profile, &fx.registry, &no_providers, &sinks, &Default::default())).contains("SB-22f: no Provider instance for binding radio"));
}

#[test]
fn sb_22c_initial_requests_go_to_the_resource_they_name() {
    // RS-12: a Session's initial requests enter the `requires` of the Provider resource they
    // name and no other.
    let mut two = distinct_instances(profile_binding(&["radio", "second"]), &["radio", "second"]);
    two.authority = id("radio");
    let (radio, second) = (TestProvider::new("radio", 2), TestProvider::new("second", 2));
    let both: BTreeMap<Ident, &dyn Provider> = [(id("radio"), &radio as &dyn Provider), (id("second"), &second as &dyn Provider)].into_iter().collect();
    let fx = Fixture::new();
    let no_sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = BTreeMap::new();
    let ask: ezsdr_kernel::session::InitialRequests = [(id("second"), [(key("test.count"), ezsdr_kernel::spec::Scalar::Int(2))].into_iter().collect())].into_iter().collect();
    let spec = ezsdr_kernel::session::implicit_spec(&two, &fx.registry, &both, &no_sinks, &ask).expect("derives");
    assert!(spec.resources[&id("radio")].requires.is_empty(), "the other resource asks for nothing");
    assert_eq!(spec.resources[&id("second")].requires.keys().collect::<Vec<_>>(), [&key("test.count")]);
}

#[test]
fn sb_22c_an_initial_key_no_vocabulary_owns_is_unknown_key_prefix() {
    // RS-12 declares the Vocabulary of each initial key from the registry; a key none of them
    // owns is declared by nobody, so `validate` refuses it as it refuses a Spec's own.
    let mut fx = Fixture::new();
    fx.is_session = true;
    let provider = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &provider);
    let no_sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = BTreeMap::new();
    let profile = profile_binding(&["radio"]);
    let ask: ezsdr_kernel::session::InitialRequests = [(id("radio"), [(key("zzz.x"), ezsdr_kernel::spec::Scalar::Int(1))].into_iter().collect())].into_iter().collect();
    let spec = ezsdr_kernel::session::implicit_spec(&profile, &fx.registry, &providers, &no_sinks, &ask).expect("derives");
    assert!(spec.requirements.vocabularies.is_empty(), "no registered Vocabulary owns zzz");
    let e = validate(&spec, &profile, &fx.inputs(&providers)).expect_err("an undeclared key");
    assert!(matches!(e, SpecError::UnknownKey { ref key, .. } if key == "zzz.x"), "{e:?}");
}

#[test]
fn sb_22d_exactly_the_slots_are_bound() {
    let spec = minimal_spec();
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    // A slot with no binding, one of each kind.
    assert_eq!(validate(&spec, &profile_binding(&[]), &fx.inputs(&providers)), Err(SpecError::UnboundResource { name: id("radio") }));
    let mut with_output = spec.clone();
    with_output.outputs.push(output("rec"));
    assert!(refusal(validate(&with_output, &profile_binding(&["radio"]), &fx.inputs(&providers))).contains("UnboundOutput"));
    let mut unplaced = profile_binding(&["radio"]);
    unplaced.placements.islands.push(island(0, "exec"));
    assert!(refusal(validate(&spec, &unplaced, &fx.inputs(&providers))).contains("UnboundExecutor"));
    let mut nowhere = profile_binding(&["radio"]);
    nowhere.authority = id("nowhere");
    assert!(refusal(validate(&spec, &nowhere, &fx.inputs(&providers))).contains("SB-24: `authority` names nowhere, which is not a binding"));

    // D89: a binding that fills no slot is read by no check. `ghost` names a version
    // nobody registered and would otherwise have reached the Manifest verbatim (RS-38).
    let ghost = ModuleRef { id: mid("ezsdr.test.provider"), version: ezsdr_kernel::module_api::Version::new(9, 9, 9) };
    for (name, module) in [("spare", mref("ezsdr.test.provider")), ("exec2", mref("ezsdr.test.executor")), ("ghost", ghost)] {
        let mut profile = profile_binding(&["radio"]);
        profile.bindings.insert(id(name), ezsdr_kernel::binding::Binding { module: module.into(), ..bind("ezsdr.test.provider") });
        let reason = refusal(validate(&spec, &profile, &fx.inputs(&providers)));
        assert!(reason.contains(&format!("SB-22d: binding {name} plays no role in this Run")), "{name}: {reason}");
    }
    // Checked last, so a misspelt output binding is `UnboundOutput`, not "`recc` plays
    // no role".
    let mut misspelt = profile_binding(&["radio"]);
    misspelt.bindings.insert(id("recc"), bind("ezsdr.test.sink"));
    assert!(refusal(validate(&with_output, &misspelt, &fx.inputs(&providers))).contains("UnboundOutput"));
    // The same in a Session: an Executor binding no Island names fills no slot.
    let mut session = profile_binding(&["radio"]);
    bind_exec(&mut session);
    let no_sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = BTreeMap::new();
    let implicit = ezsdr_kernel::session::implicit_spec(&session, &fx.registry, &providers, &no_sinks, &Default::default()).expect("builds");
    assert!(refusal(validate(&implicit, &session, &fx.inputs(&providers))).contains("SB-22d: binding exec plays no role"));
}

#[test]
fn sb_22e_the_module_holds_the_role() {
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let wrong = |r: Result<ezsdr_kernel::binding::AdmissionResult, SpecError>, who: &str, role: &str| {
        assert!(matches!(&r, Err(SpecError::WrongBindingRole { name, expected, .. }) if *name == id(who) && expected == role), "{who} as {role}: {r:?}");
    };
    // A registered Module without the role, for each kind of slot.
    let spec = minimal_spec();
    let mut as_sink = profile_binding(&["radio"]);
    as_sink.bindings.get_mut(&id("radio")).expect("bound").module = mref("ezsdr.test.sink").into();
    wrong(validate(&spec, &as_sink, &fx.inputs(&providers)), "radio", "Provider");
    let mut with_output = spec.clone();
    with_output.outputs.push(output("rec"));
    let mut rec = profile_binding(&["radio"]);
    rec.bindings.insert(id("rec"), bind("ezsdr.test.provider"));
    wrong(validate(&with_output, &rec, &fx.inputs(&providers)), "rec", "Sink");
    let mut exec = profile_binding(&["radio"]);
    exec.bindings.insert(id("exec"), bind("ezsdr.test.provider"));
    exec.placements.islands.push(island(0, "exec"));
    wrong(validate(&spec, &exec, &fx.inputs(&providers)), "exec", "Executor");
    let mut own = profile_binding(&["radio"]);
    own.bindings.insert(id("sim"), bind("ezsdr.test.sink"));
    own.authority = id("sim");
    wrong(validate(&spec, &own, &fx.inputs(&providers)), "sim", "Authority");
    // A resource the Authority rides on must hold Authority as well.
    let mut fx2 = Fixture::new();
    let only = mref("ezsdr.test.provider_only");
    let mut d = support::test_provider_descriptor();
    d.id = only.id.clone();
    d.roles = vec![Role::Provider];
    fx2.registry.register(d, Factories { provider: true, ..Factories::default() }).expect("registers");
    let plain = TestProvider::new("radio", 2).with_module(only.clone());
    let plain_providers = one_provider("radio", &plain);
    let mut rides = profile_binding(&["radio"]);
    rides.bindings.get_mut(&id("radio")).expect("bound").module = only.into();
    wrong(validate(&spec, &rides, &fx2.inputs(&plain_providers)), "radio", "Authority");

    // A version nobody registered is refused as such, with one error on both Run kinds
    // (it used to be `WrongBindingRole` on one and `Structural` on the other).
    let v2 = ModuleRef { id: mid("ezsdr.test.provider"), version: ezsdr_kernel::module_api::Version::new(2, 0, 0) };
    let mut unregistered = profile_binding(&["radio"]);
    unregistered.bindings.get_mut(&id("radio")).expect("bound").module = v2.clone().into();
    let p2 = TestProvider::new("radio", 2).with_module(v2);
    let providers2 = one_provider("radio", &p2);
    let want = "SB-22e: binding radio needs ezsdr.test.provider ^2.0.0; registered: 1.0.0";
    assert!(refusal(validate(&spec, &unregistered, &fx.inputs(&providers2))).contains(want));
    let no_sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = BTreeMap::new();
    assert!(refusal(ezsdr_kernel::session::implicit_spec(&unregistered, &fx.registry, &providers2, &no_sinks, &Default::default())).contains(want));
}

#[test]
fn sb_22f_the_runtime_supplies_each_slot_at_its_version() {
    // For each kind of slot: the object is missing, then it names another version. One
    // profile hash names exactly one Module version per bound name (D78, D82, D98).
    let v11 = ModuleRef { id: mid("ezsdr.test.provider"), version: ezsdr_kernel::module_api::Version::new(1, 1, 0) };
    let spec = minimal_spec();
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let none: BTreeMap<Ident, &dyn Provider> = BTreeMap::new();
    assert!(refusal(validate(&spec, &profile, &fx.inputs(&none))).contains("SB-22f: no Provider instance for binding radio"));
    let other = TestProvider::new("radio", 2).with_module(v11.clone());
    let reason = refusal(validate(&spec, &profile, &fx.inputs(&one_provider("radio", &other))));
    assert!(reason.contains("SB-22f: binding radio resolves to Module ezsdr.test.provider 1.0.0, but its Provider instance is ezsdr.test.provider 1.1.0"), "{reason}");

    // A Sink.
    let mut with_output = spec.clone();
    with_output.outputs.push(output("rec"));
    let mut rec = profile_binding(&["radio"]);
    rec.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    select_test_links(&with_output, &mut rec);
    assert!(refusal(validate(&with_output, &rec, &fx.inputs(&providers))).contains("SB-22f: no Sink instance for binding rec"));
    let sink_v2 = cf32_sink().with_module(ModuleRef { id: mid("ezsdr.test.sink"), version: ezsdr_kernel::module_api::Version::new(2, 0, 0) });
    let reading_nothing = cf32_sink().reading(Vec::new());
    let good_sink = cf32_sink();
    for (sink, want) in [(&sink_v2, "but its Sink instance is ezsdr.test.sink 2.0.0"), (&reading_nothing, "MA-25: output rec's Sink declares no memory domain")] {
        let mut fx = Fixture::new();
        fx.sinks = [(id("rec"), sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
        let reason = refusal(validate_then_plan(&with_output, &rec, &fx.inputs(&providers)));
        assert!(reason.contains(want), "{want}: {reason}");
    }
    let mut fx_sink = Fixture::new();
    fx_sink.sinks = [(id("rec"), &good_sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    validate_then_plan(&with_output, &rec, &fx_sink.inputs(&providers)).expect("the right Sink plans");

    // An Executor.
    let mut placed = profile_binding(&["radio"]);
    bind_exec(&mut placed);
    placed.placements.islands.push(island(0, "exec"));
    let mut fx_exec = Fixture::new();
    fx_exec.executors.clear();
    assert!(refusal(validate(&spec, &placed, &fx_exec.inputs(&providers))).contains("SB-22f: no ExecutorDescriptor for binding exec"));
    for (edit, want) in [(0, "but its Executor instance is ezsdr.test.executor 2.0.0"), (1, "MA-18: executor exec declares no memory domain")] {
        let mut fx = Fixture::new();
        let d = fx.executors.get_mut(&id("exec")).expect("exec");
        if edit == 0 {
            d.module.version = ezsdr_kernel::module_api::Version::new(2, 0, 0);
        } else {
            d.memory_domains.clear();
        }
        let reason = refusal(validate(&spec, &placed, &fx.inputs(&providers)));
        assert!(reason.contains(want), "{want}: {reason}");
    }

    // The Authority, riding on `radio` and as a slot of its own (D98).
    let mut fx_auth = Fixture::new();
    fx_auth.authorities.clear();
    assert!(refusal(validate(&spec, &profile, &fx_auth.inputs(&providers))).contains("SB-22f: no AuthorityDescriptor for binding radio"));
    let mut fx_auth = Fixture::new();
    fx_auth.authorities.get_mut(&id("radio")).expect("radio").module = v11.clone();
    let reason = refusal(validate(&spec, &profile, &fx_auth.inputs(&providers)));
    assert!(reason.contains("SB-22f: binding radio resolves to Module ezsdr.test.provider 1.0.0, but its Authority is ezsdr.test.provider 1.1.0"), "{reason}");
    let mut fx_sim = Fixture::new();
    let sim = with_sim_engine(&mut fx_sim, "sim");
    let mut own = profile_binding(&["radio"]);
    own.bindings.insert(id("sim"), ezsdr_kernel::binding::Binding { module: sim.into(), ..bind("ezsdr.test.sink") });
    own.authority = id("sim");
    validate_then_plan(&spec, &own, &fx_sim.inputs(&providers)).expect("its own version plans");
    fx_sim.authorities.get_mut(&id("sim")).expect("sim").module.version = ezsdr_kernel::module_api::Version::new(3, 0, 0);
    assert!(refusal(validate(&spec, &own, &fx_sim.inputs(&providers))).contains("but its Authority is ezsdr.test.sim_engine 3.0.0"));
}

#[test]
fn sb_22g_feed_is_a_session_sink_binding_s_only() {
    // On a Spec Run the Spec's outputs declare their feeds, so a binding's `feed` is a
    // second, unread source of truth — including a `Block` policy SC-21 forbids.
    let spec = minimal_spec();
    let mut fed = profile_binding(&["radio"]);
    fed.bindings.get_mut(&id("radio")).expect("bound").feed = Some(ezsdr_kernel::spec::SinkFeed { policy: BackPressure::Block, ..radio_feed(1) });
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    assert!(refusal(validate(&spec, &fed, &fx.inputs(&providers))).contains("only a Session"));
    // On a Session a binding carries `feed` exactly when it fills a Sink slot. The same
    // profile used to validate there; `radio` fills a Provider slot, so it is refused.
    let mut session = Fixture::new();
    session.is_session = true;
    assert!(refusal(validate(&spec, &fed, &session.inputs(&providers))).contains("SB-22g: binding radio carries `feed` and fills no Sink slot"));
    // An Island's executor that carries `feed` is derived as an Executor (row 1), and
    // `validate` refuses the stray feed — the derivation no longer does it itself.
    let mut exec_fed = profile_binding(&["radio"]);
    bind_exec(&mut exec_fed);
    exec_fed.bindings.get_mut(&id("exec")).expect("bound").feed = Some(radio_feed(4));
    exec_fed.placements.islands.push(island(0, "exec"));
    let no_sinks: BTreeMap<Ident, &dyn ezsdr_kernel::module_api::Sink> = BTreeMap::new();
    let implicit = ezsdr_kernel::session::implicit_spec(&exec_fed, &session.registry, &providers, &no_sinks, &Default::default()).expect("derives");
    assert!(refusal(validate(&implicit, &exec_fed, &session.inputs(&providers))).contains("SB-22g: binding exec carries `feed` and fills no Sink slot"));
    // A Session output whose binding carries no feed, or another one.
    let sink = cf32_sink();
    session.sinks = [(id("rec"), &sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    let mut with_output = spec.clone();
    with_output.outputs.push(output("rec"));
    let mut rec = profile_binding(&["radio"]);
    rec.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    assert!(refusal(validate(&with_output, &rec, &session.inputs(&providers))).contains("carries no `feed`"));
    rec.bindings.get_mut(&id("rec")).expect("bound").feed = Some(radio_feed(8));
    assert!(refusal(validate(&with_output, &rec, &session.inputs(&providers))).contains("not its output's"));
    rec.bindings.get_mut(&id("rec")).expect("bound").feed = Some(radio_feed(4));
    assert!(validate(&with_output, &rec, &session.inputs(&providers)).is_ok());
}

#[test]
fn sb_24_authority_is_named_and_rides_or_stands_alone() {
    // Mandatory: a profile document without it does not parse, and nothing is inferred
    // (D97).
    assert!(refusal(BindingProfile::from_json(&serde_json::json!({ "version": 1 }))).contains("authority"));
    let spec = minimal_spec();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    // Riding on a resource: no fragment of its own, and the class is the resource
    // Authority's pacing.
    let fx = Fixture::new();
    let built = validate_then_plan(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect("plans");
    assert_eq!(built.authority, id("radio"));
    assert!(built.fragments.iter().all(|f| f.role != Role::Authority));
    assert_eq!(built.class, ezsdr_kernel::module_api::ExecutionClass::Simulation);
    // A slot of its own: Vision §7's `sim-engine`. Its fragment is a record of the Module
    // and version that chose the class — the Authority has no lifecycle (MA-2).
    let mut fx_sim = Fixture::new();
    let sim = with_sim_engine(&mut fx_sim, "sim");
    let mut own = profile_binding(&["radio"]);
    own.bindings.insert(id("sim"), ezsdr_kernel::binding::Binding { module: sim.clone().into(), ..bind("ezsdr.test.sink") });
    own.authority = id("sim");
    let built = validate_then_plan(&spec, &own, &fx_sim.inputs(&providers)).expect("plans");
    let fragment = built.fragments.iter().find(|f| f.id == id("sim")).expect("the Authority's own fragment");
    assert_eq!((fragment.role, &fragment.instance), (Role::Authority, &sim));
    // No content: the Module and version are its `instance`, the selector its binding's.
    assert_eq!(fragment.content, serde_json::Value::Null);
    // Two Authority-capable resources: the one `authority` names decides the class.
    let mut two_spec = spec.clone();
    two_spec.resources.insert(id("other"), spec.resources[&id("radio")].clone());
    let mut two = distinct_instances(profile_binding(&["radio", "other"]), &["radio", "other"]);
    two.authority = id("other");
    let q = TestProvider::new("other", 2);
    let both: BTreeMap<Ident, &dyn Provider> = [(id("radio"), &p as &dyn Provider), (id("other"), &q as &dyn Provider)].into_iter().collect();
    let mut fx2 = Fixture::new();
    fx2.authorities.insert(id("other"), AuthorityDescriptor { module: mref("ezsdr.test.provider"), governs: Vec::new(), pacing: Pacing::WallPaced });
    let built = validate_then_plan(&two_spec, &two, &fx2.inputs(&both)).expect("plans");
    assert_eq!(built.authority, id("other"));
    assert_eq!(built.class, ezsdr_kernel::module_api::ExecutionClass::RealtimeEmulation);
}

#[test]
fn sb_39_plan_reruns_the_structural_checks_and_refuses_a_stale_admission() {
    // D99: `plan` does not presume `validate` ran. It runs the same structural checks,
    // D89's and D91's among them, and takes only matching's output on trust.
    let spec = minimal_spec();
    let clean = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &clean, &fx.inputs(&providers)).expect("admitted");
    let mut extra = clean.clone();
    extra.bindings.insert(id("spare"), bind("ezsdr.test.provider"));
    assert!(refusal(plan(&spec, &extra, &admission, &fx.inputs(&providers))).contains("SB-22d: binding spare plays no role"));
    // SB-2's and SB-6's structural halves: an unowned `ext.` key, an undeclared key and
    // a constraint of the wrong kind, each refused by `plan` against `radio`'s result.
    for (key_name, constraint, want) in [
        ("ext.nobody.x", Constraint::Present {}, "no registered Module owns this `ext.` prefix"),
        ("test.nosuch", Constraint::Present {}, "test.nosuch"),
        ("test.flag", Constraint::Eq { value: Scalar::from(3) }, "KeyShape"),
    ] {
        let mut keyed = spec.clone();
        keyed.resources.get_mut(&id("radio")).expect("radio").requires.insert(key(key_name), constraint);
        let reason = refusal(plan(&keyed, &clean, &admission, &fx.inputs(&providers)));
        assert!(reason.contains(want), "{key_name}: {reason}");
    }
    // SB-30's first point is re-run too: a result computed without the `test.limits`
    // section does not admit a profile that carries one the Spec's request exceeds.
    let mut limited_fx = Fixture::new();
    limited_fx.checks.register(std::sync::Arc::new(TestLimitsCheck::new()));
    let mut gridded = spec.clone();
    gridded.resources.get_mut(&id("radio")).expect("radio").requires.insert(key("test.grid"), Constraint::Eq { value: Scalar::try_from(40.0).unwrap() });
    let gridded_admission = validate(&gridded, &clean, &limited_fx.inputs(&providers)).expect("no section, no violation");
    let mut limited = clean.clone();
    limited.environment.insert(ns("test.limits"), serde_json::json!({ "max_grid": 30.0 }));
    assert!(refusal(plan(&gridded, &limited, &gridded_admission, &limited_fx.inputs(&providers))).contains("exceeds the declared ceiling"));
    // A stale result: matched against one instance and planned against another whose
    // tree does not declare the node. "Every resource has a matched node" held, so the
    // Provider fragment would have requested a node its instance does not have.
    // The endpoint checks too: an output fed from a port its node does not declare
    // (SB-17), handed to `plan` beside an admission `validate` gave a Spec without it.
    let mut backwards = spec.clone();
    backwards.outputs.push(ezsdr_kernel::spec::OutputReq { feed: ezsdr_kernel::spec::SinkFeed { port: PortRef { component: id("radio"), port: id("nowhere") }, ..radio_feed(4) }, ..output("rec") });
    let mut rec = clean.clone();
    rec.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    let sink = cf32_sink();
    let mut fx_rec = Fixture::new();
    fx_rec.sinks = [(id("rec"), &sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    let reason = refusal(plan(&backwards, &rec, &admission, &fx_rec.inputs(&providers)));
    assert!(reason.contains("SB-17: output rec names source port radio:nowhere"), "{reason}");
    let elsewhere = TestProvider::new("elsewhere", 2);
    let moved = one_provider("radio", &elsewhere);
    let reason = refusal(plan(&spec, &clean, &admission, &fx.inputs(&moved)));
    assert!(reason.contains("SB-39") && reason.contains("is not one its bound instance declares"), "{reason}");
    // `collect_prepare` applies the same guard, rather than skipping MA-12 and SB-44 for
    // a node it cannot find.
    let report = PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let err = collect_prepare(vec![(id("radio"), Ok(report))], &spec, &clean, &fx.inputs(&moved), &admission).expect_err("refused");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = err else { panic!("violations") };
    assert!(v.iter().any(|x| x.reason.contains("is not one its bound instance declares")), "{v:?}");
}

// ---------------------------------------------------------------- Phase 2 amendments

#[test]
fn sb_30_the_check_sees_each_fragment_s_own_value() {
    // KA-4: two resources name one key. A merged map keeps one value — in resource
    // order, `b`'s — so a check over it misses `a`, which is the one over the ceiling.
    let env: BTreeMap<Namespace, serde_json::Value> = [(ns("test.limits"), serde_json::json!({ "max_grid": 30.0 }))].into_iter().collect();
    let grid = |v: f64| resource("test.device", &[("test.grid", Constraint::Eq { value: Scalar::try_from(v).unwrap() })]);
    let spec = spec_with([(id("a"), grid(40.0)), (id("b"), grid(20.0))].into_iter().collect());
    let mut fx = Fixture::new();
    fx.checks.register(std::sync::Arc::new(TestLimitsCheck::new()));
    let (pa, pb) = (TestProvider::new("a", 2), TestProvider::new("b", 2));
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &pa as &dyn Provider), (id("b"), &pb as &dyn Provider)].into_iter().collect();
    let mut profile = distinct_instances(profile_binding(&["a", "b"]), &["a", "b"]);
    profile.environment = env.clone();
    let names_a = |v: &[ezsdr_kernel::binding::Violation]| v.len() == 1 && v[0].reason.starts_with("a: ") && v[0].requested == Some(Value::num(40.0).unwrap());

    // 1. validate: one entry per resource, holding its `Eq` constraints' values.
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("runs");
    assert!(names_a(&admission.violations), "{:?}", admission.violations);

    // 2. prepare: one entry per report.
    let admitted_spec = spec_with([(id("a"), grid(20.0)), (id("b"), grid(20.0))].into_iter().collect());
    let admission = validate(&admitted_spec, &profile, &fx.inputs(&providers)).expect("runs");
    assert!(admission.is_admitted(), "{admission:?}");
    let report = |v: f64| PrepareReport { effective: [(key("test.grid"), Value::num(v).unwrap())].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    // The reports disagree with the requests on purpose: the check must judge what
    // each fragment applied, so the coercion check is the only other refusal.
    let err = collect_prepare(vec![(id("a"), Ok(report(40.0))), (id("b"), Ok(report(20.0)))], &admitted_spec, &profile, &fx.inputs(&providers), &admission)
        .expect_err("a's applied value is over the ceiling");
    let ezsdr_kernel::plan::PrepareError::Violations(v) = err else { panic!("violations") };
    let limits: Vec<_> = v.into_iter().filter(|x| x.check == ns("test.limits")).collect();
    assert!(names_a(&limits), "{limits:?}");

    // 3. runtime: the current per-fragment configuration, with only the target's
    //    proposed key.
    let spec_coercion = BTreeMap::new();
    let admitter = ezsdr_kernel::session::Admitter { checks: &fx.checks, environment: &env, spec_coercion: &spec_coercion, registry: &fx.registry, is_session: true };
    let current: BTreeMap<Ident, BTreeMap<Key, Value>> =
        [(id("a"), [(key("test.grid"), Value::num(20.0).unwrap())].into_iter().collect()), (id("b"), [(key("test.grid"), Value::num(20.0).unwrap())].into_iter().collect())].into_iter().collect();
    let proposed: BTreeMap<Ident, BTreeMap<Key, Value>> = [(id("a"), [(key("test.grid"), Value::num(40.0).unwrap())].into_iter().collect())].into_iter().collect();
    let v = admitter.admit(&current, &proposed, &[], CheckStage::Runtime).expect_err("a's proposed value is over the ceiling");
    assert!(names_a(&v), "{v:?}");
}

#[test]
fn sb_30_a_check_is_given_the_resources_alone_at_validate() {
    // An output's `params` are not part of `validate`'s configuration: 40 under a ceiling of 30 is not judged there.
    let mut fx = Fixture::new();
    fx.checks.register(std::sync::Arc::new(TestLimitsCheck::new()));
    let sink = cf32_sink();
    fx.sinks.insert(id("rec"), &sink);
    let mut spec = minimal_spec();
    let mut rec = output("rec");
    rec.params.insert(key("test.grid"), Value::num(40.0).unwrap());
    spec.outputs.push(rec);
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    profile.environment = [(ns("test.limits"), serde_json::json!({ "max_grid": 30.0 }))].into_iter().collect();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("runs");
    assert!(admission.is_admitted(), "{admission:?}");
}

#[test]
fn sb_07_coerce_refuses_a_combination() {
    // KA-5: every key is satisfied directly — count 2 and grid 40 are both declared —
    // and the Provider still refuses the pair, which is Vision §13 rule 1's
    // PerformanceEnvelope refusal at validate().
    let pair = |grid: f64| {
        spec_with(
            [(id("radio"), resource("test.device", &[("test.count", Constraint::Eq { value: Scalar::from(2) }), ("test.grid", Constraint::Eq { value: Scalar::try_from(grid).unwrap() })]))]
                .into_iter()
                .collect(),
        )
    };
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_joint_limit(50.0);
    let providers = one_provider("radio", &p);
    let result = validate(&pair(40.0), &profile_binding(&["radio"]), &fx.inputs(&providers)).expect("validates");
    assert_eq!(p.coerce_calls.load(std::sync::atomic::Ordering::Relaxed), 1, "coerce is called");
    assert!(!result.is_admitted());
    assert_eq!(result.rejected.len(), 1, "{:?}", result.rejected);
    assert_eq!(result.rejected[0].key, key("test.grid"));
    assert!(result.rejected[0].reason.contains("joint limit"), "the Provider's reason");
    // Inside the limit, the same pair is admitted.
    let ok = validate(&pair(20.0), &profile_binding(&["radio"]), &fx.inputs(&providers)).expect("validates");
    assert!(ok.is_admitted(), "{ok:?}");
}

#[test]
fn sb_07_a_stray_rejection_is_a_violation() {
    // KA-5: a `rejected` entry for a key the request does not name is a malformed
    // report, as SB-44 treats a stray coercion.
    let spec = spec_with([(id("radio"), resource("test.device", &[("test.count", Constraint::Eq { value: Scalar::from(2) })]))].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_stray_rejection();
    let providers = one_provider("radio", &p);
    let result = validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect("validates");
    assert!(!result.is_admitted());
    assert!(result.rejected.is_empty(), "nothing the request names was refused");
    assert_eq!(result.violations.len(), 1, "{:?}", result.violations);
    assert_eq!(result.violations[0].check, ns("ezsdr.coercion"));
    assert_eq!(result.violations[0].key, Some(key("test.flag")));
}

#[test]
fn sb_22f_min_command_lead_is_in_host_monotonic() {
    // KA-7: the one envelope number the Kernel reads is a Duration in host.monotonic
    // and not negative.
    use ezsdr_kernel::time::Duration;
    let spec = minimal_spec();
    let fx = Fixture::new();
    for (lead, ok) in [
        (Duration::new(ClockDomainId::HOST_MONOTONIC, 2_000_000), true),
        (Duration::new(ClockDomainId::HOST_MONOTONIC, 0), true),
        (Duration::new(ClockDomainId::HOST_MONOTONIC, -1), false),
        (Duration::new(ClockDomainId::local(7), 2_000_000), false),
    ] {
        let p = TestProvider::new("radio", 2).with_min_command_lead(lead);
        let providers = one_provider("radio", &p);
        let result = validate(&spec, &profile_binding(&["radio"]), &fx.inputs(&providers));
        if ok {
            assert!(result.is_ok(), "{lead:?}: {result:?}");
        } else {
            assert!(matches!(&result, Err(SpecError::Structural { reason }) if reason.contains("SB-22f")), "{lead:?}: {result:?}");
        }
    }
}

#[test]
fn ma_41_ezsdr_time_is_a_closed_set() {
    // KA-8: `{ class, start_lead_ns }` and no other field; the lead is an integer in
    // 0..=2^62. A misspelling must not become agreement (MA-41).
    let spec = minimal_spec();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let fx = Fixture::new();
    let plan_with = |section: serde_json::Value| {
        let mut profile = profile_binding(&["radio"]);
        profile.environment.insert(ns("ezsdr.time"), section);
        let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
        plan(&spec, &profile, &admission, &fx.inputs(&providers))
    };
    plan_with(serde_json::json!({ "class": "simulation", "start_lead_ns": 5 })).expect("plans");
    plan_with(serde_json::json!({ "class": "simulation", "start_lead_ns": 4_611_686_018_427_387_904u64 })).expect("2^62 is the ceiling, inclusive");
    for section in [
        serde_json::json!({ "class": "simulation", "start_lead": 5 }),
        serde_json::json!({ "class": "simulation", "start_lead_ns": -1 }),
        serde_json::json!({ "class": "simulation", "start_lead_ns": 1.5 }),
        serde_json::json!({ "class": "simulation", "start_lead_ns": "5" }),
        serde_json::json!({ "class": "simulation", "start_lead_ns": 4_611_686_018_427_387_905u64 }),
    ] {
        let err = plan_with(section.clone()).expect_err("refused");
        assert!(matches!(&err, SpecError::Structural { reason } if reason.contains("MA-41")), "{section}: {err:?}");
    }
    assert_eq!(ezsdr_kernel::binding::start_lead_ns(&BTreeMap::new()), Ok(0), "absent means 0");
}

#[test]
fn sb_02_requires_constraints_are_checked_against_key_decl() {
    let fx = Fixture::new();
    let provider = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &provider);
    let inputs = fx.inputs(&providers);
    let profile = profile_binding(&["radio"]);
    let clean = minimal_spec();
    let admission = validate(&clean, &profile, &inputs).unwrap();
    for (name, value, shape) in [
        ("test.count", Scalar::try_from(2.0).unwrap(), true),
        ("test.undeclared", Scalar::from(2), false),
        ("ext.nobody.owns.this", Scalar::from(2), false),
        ("ext.ezsdr.test.providerx.count", Scalar::from(2), false),
    ] {
        let mut spec = clean.clone();
        spec.resources.get_mut(&id("radio")).unwrap().requires.insert(key(name), Constraint::Eq { value });
        let errors = [validate(&spec, &profile, &inputs).unwrap_err(), plan(&spec, &profile, &admission, &inputs).unwrap_err()];
        for error in errors {
            assert!(if shape { matches!(error, SpecError::KeyShape { .. }) } else { matches!(error, SpecError::UnknownKey { .. }) }, "{name}: {error:?}");
        }
    }
    let mut valid = clean;
    valid.resources.get_mut(&id("radio")).unwrap().requires.insert(key("test.count"), Constraint::Eq { value: Scalar::from(2) });
    let admission = validate(&valid, &profile, &inputs).unwrap();
    plan(&valid, &profile, &admission, &inputs).unwrap();
}

// ------------------------------------------------- SB-2a, the numbered key

/// A Spec with the numbered key `test.item0` at the three key positions that need no
/// schedule entry: a resource's `requires`, an output's `params` and a
/// `policies.coercion` key (SB-2a).
fn numbered_key_spec() -> ExperimentSpec {
    let mut spec = minimal_spec();
    let radio = spec.resources.get_mut(&id("radio")).expect("radio");
    radio.requires.insert(key("test.item0"), Constraint::Eq { value: Scalar::from(3) });
    spec.outputs.push(OutputReq { params: [(key("test.item0"), Value::from(3))].into_iter().collect(), ..output("rec") });
    spec.policies.coercion.insert(key("test.item0"), CoercionPolicy::Reject);
    spec
}

/// The documents of [`numbered_key_spec`]: the profile binding the recorder, and the
/// Fixture holding its Sink.
fn numbered_key_documents<'a>(spec: &ExperimentSpec, sink: &'a TestSink) -> (BindingProfile, Fixture<'a>) {
    let mut profile = profile_binding(&["radio"]);
    profile.bindings.insert(id("rec"), bind("ezsdr.test.sink"));
    select_test_links(spec, &mut profile);
    let mut fx = Fixture::new();
    fx.sinks = [(id("rec"), sink as &dyn ezsdr_kernel::module_api::Sink)].into_iter().collect();
    (profile, fx)
}

#[test]
fn sb_02a_a_numbered_key_reaches_every_key_position() {
    // SB-2a at SB-2's key positions: the concrete key a numbered declaration covers is
    // a declared key, and its value is judged by that declaration's kind, through
    // `validate()`, `plan()` and `prepare`.
    let spec = numbered_key_spec();
    let p = TestProvider::new("radio", 2).with_capability("test.item0", 3);
    let providers = one_provider("radio", &p);
    let sink = cf32_sink();
    let (profile, fx) = numbered_key_documents(&spec, &sink);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("every position names a declared key");
    assert!(admission.is_admitted());
    assert_eq!(admission.rejected.len(), 0, "the capability satisfies the key directly: {:?}", admission.rejected);
    plan(&spec, &profile, &admission, &fx.inputs(&providers)).expect("plan runs the structural checks again");
    // The schedule position (SB-2's fifth) is `rs_52`'s reader: a scheduled update
    // states no class, so `validate` refuses a declaration that gives none and accepts
    // a numbered declaration that gives one (HardwareTimed here).
    let mut scheduled = minimal_spec();
    scheduled.schedule.push(ScheduleEntry {
        at: SpecTime { clock: id("radio"), offset_ticks: 0 },
        action: ActionTemplate::UpdateParameter { target: support::target("radio"), key: key("test.item0"), value: Value::from(3) },
    });
    validate(&scheduled, &profile_binding(&["radio"]), &fx.inputs(&providers)).expect("the numbered declaration carries an update class");
    // `prepare` over the same Spec: the numbered key's value is the one the matcher
    // applied, and `effective` carries the concrete key.
    let report = PrepareReport { effective: [(key("test.item0"), Value::from(3))].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let empty = PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    let reports = prepared(vec![(id("radio"), Ok(report)), (id("rec"), Ok(empty))], &fx, &spec, &profile, &providers).expect("prepare accepts the report");
    assert_eq!(reports[&id("radio")].effective[&key("test.item0")], Value::from(3));
}

#[test]
fn sb_02a_the_declaration_s_own_spelling_is_no_key() {
    // SB-2a: a numbered declaration's own spelling is how it is written, not a key
    // that declaration covers, so — the test Vocabulary declaring only the numbered
    // `test.item`, with no exact declaration of the spelling — a request for it is
    // refused exactly as an undeclared key is. The forms that carry no index of the
    // right shape are refused with it too.
    let p = TestProvider::new("radio", 2).with_capability("test.item0", 3);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let required = |name: &str| {
        let mut spec = minimal_spec();
        spec.resources.get_mut(&id("radio")).unwrap().requires.insert(key(name), Constraint::Eq { value: Scalar::from(3) });
        spec
    };
    for name in [
        "test.item",           // the declaration's own spelling
        "test.itemx",          // no index
        "test.item01",         // a leading zero
        "test.item1234567890", // ten digits
    ] {
        let refused = validate(&required(name), &profile, &fx.inputs(&providers)).expect_err("{name} is no key");
        assert!(matches!(&refused, SpecError::UnknownKey { key, .. } if key.starts_with(name)), "{name}: {refused:?}");
    }
    // The spelling is no key at the other three positions either: SB-2's structural
    // check runs them through one iterator (item 3), so a numbered declaration is
    // resolved at every one of them or at none.
    let mut params = minimal_spec();
    params.outputs.push(OutputReq { params: [(key("test.item"), Value::from(3))].into_iter().collect(), ..output("rec") });
    let mut coercion = minimal_spec();
    coercion.policies.coercion.insert(key("test.item"), CoercionPolicy::Reject);
    let mut schedule = minimal_spec();
    schedule.schedule.push(ScheduleEntry {
        at: SpecTime { clock: id("radio"), offset_ticks: 0 },
        action: ActionTemplate::UpdateParameter { target: support::target("radio"), key: key("test.item"), value: Value::from(3) },
    });
    for (position, spec) in [("a resource's `requires`", required("test.item")), ("an output's `params`", params), ("a `policies.coercion` key", coercion), ("a schedule entry's update", schedule)] {
        let refused = validate(&spec, &profile, &fx.inputs(&providers)).expect_err("the spelling is no key");
        assert!(matches!(&refused, SpecError::UnknownKey { key, .. } if key.starts_with("test.item")), "{position}: {refused:?}");
    }
}

#[test]
fn sb_02a_a_kind_refusal_names_the_concrete_key() {
    // SB-2a: a refusal that names a key names the concrete one. A numbered
    // declaration's spelling would leave a reader with no key to look at, and at a
    // constraint it is `check_constraint_kind` that reports it (SB-6).
    let p = TestProvider::new("radio", 2).with_capability("test.item0", 3);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let mut spec = minimal_spec();
    spec.resources.get_mut(&id("radio")).unwrap().requires.insert(key("test.item0"), Constraint::Eq { value: Scalar::from(true) });
    let refused = validate(&spec, &profile, &fx.inputs(&providers)).expect_err("Bool is not an Int");
    assert!(matches!(&refused, SpecError::KeyShape { key, .. } if key == "test.item0"), "the refusal names the concrete key: {refused:?}");
    // A `Value` at an output's `params` is the same refusal through
    // `check_value_kind`.
    let mut output_with = minimal_spec();
    output_with.outputs.push(OutputReq { params: [(key("test.item0"), Value::from(true))].into_iter().collect(), ..output("rec") });
    let refused = validate(&output_with, &profile, &fx.inputs(&providers)).expect_err("Bool is not an Int");
    assert!(matches!(&refused, SpecError::KeyShape { key, .. } if key == "test.item0"), "the refusal names the concrete key: {refused:?}");
}

#[test]
fn sb_02a_a_numbered_key_resolves_its_policy_by_the_concrete_key() {
    // SB-2a: `policies.coercion` keeps its exact key, so a policy for `test.item0`
    // governs that key's coercion and a policy for another index does not — the
    // declaration they share is not the map's key.
    let p = TestProvider::new("radio", 2).coercing("test.item0", 2).coercing("test.item1", 2);
    let providers = one_provider("radio", &p);
    let profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let asked = |name: &str| {
        let mut spec = minimal_spec();
        // No capability is declared for either key, so the coercible declaration sends
        // the request to `coerce` (SB-7), which reports a coercion to another `Int`
        // (SB-6 keeps the applied value's kind).
        spec.resources.get_mut(&id("radio")).unwrap().requires.insert(key(name), Constraint::Eq { value: Scalar::from(3) });
        spec
    };
    let mut exact = asked("test.item0");
    exact.policies.coercion.insert(key("test.item0"), CoercionPolicy::Reject);
    let refused = validate(&exact, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(!refused.is_admitted(), "the concrete key's policy rejects");
    assert!(refused.violations.iter().any(|v| v.key == Some(key("test.item0")) && v.reason.contains("SB-46")), "{:?}", refused.violations);
    // Another index's policy leaves this key to its declaration's own default, which
    // is `warn`: the run is admitted and the coercion is recorded as a warning.
    let mut other = asked("test.item0");
    other.policies.coercion.insert(key("test.item1"), CoercionPolicy::Reject);
    let admitted = validate(&other, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(admitted.is_admitted(), "{:?}", admitted.violations);
    assert_eq!(admitted.warnings.len(), 1, "{:?}", admitted.warnings);
    // And the same policy governs `test.item1`, whose own coercion is the one it names.
    let mut on_item1 = asked("test.item1");
    on_item1.policies.coercion.insert(key("test.item1"), CoercionPolicy::Reject);
    let refused = validate(&on_item1, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(!refused.is_admitted());
    assert!(refused.violations.iter().any(|v| v.key == Some(key("test.item1"))), "{:?}", refused.violations);
}

// ---------------------------------------------------------------- SB-6a: an applied value within the tolerance of the request

fn next_up(x: f64) -> f64 {
    f64::from_bits(x.to_bits() + 1)
}

fn next_down(x: f64) -> f64 {
    f64::from_bits(x.to_bits() - 1)
}

fn num(x: f64) -> Scalar {
    Scalar::try_from(x).unwrap()
}

fn eq_num(x: f64) -> Constraint {
    Constraint::Eq { value: num(x) }
}

fn effective_of(pairs: &[(&str, f64)]) -> PrepareReport {
    PrepareReport { effective: pairs.iter().map(|(k, v)| (key(k), Value::num(*v).unwrap())).collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() }
}

fn one_resource_spec(requires: &[(&str, Constraint)], policy: Option<CoercionPolicy>) -> ExperimentSpec {
    let mut spec = spec_with([(id("radio"), resource("test.device", requires))].into_iter().collect());
    if let Some(policy) = policy {
        for (name, _) in requires {
            spec.policies.coercion.insert(key(name), policy);
        }
    }
    spec
}

/// The violations of a `collect_prepare` that failed.
fn violations_of(failed: ezsdr_kernel::plan::PrepareError) -> Vec<ezsdr_kernel::binding::Violation> {
    let ezsdr_kernel::plan::PrepareError::Violations(v) = failed else { panic!("{failed:?}") };
    v
}

#[test]
fn sb_6a_the_relation() {
    // (asked, applied, close): the relation is `|a − b| ≤ max(1e-12 · max(|a|, |b|), 1e-12)`. The rows at the boundary are exact: 1e12 − 1 is 1.0 away, which is the radius 1e12 gives, and the value before it is farther; 0 and 1e-12 are the radius at 0 and the next representable value is outside.
    let g = 200e6 / 11.0;
    let cases: &[(f64, f64, bool)] = &[
        (0.0, 1e-12, true),
        (0.0, next_up(1e-12), false),
        (1e12, 1e12 - 1.0, true),
        (1e12, next_down(1e12 - 1.0), false),
        (-2.8e-17, 0.0, true),
        (-0.0, 0.0, true),
        (1e-9, 1.0005e-9, true),
        (g * (1.0 + 0.9e-12), g, true),
        (g * (1.0 - 0.9e-12), g, true),
        (g * (1.0 + 1.1e-12), g, false),
        (1.0 / (11.0 / 200e6), g, true),
        (1e9 * (1.0 + 1e-9), 1e9, false),
    ];
    for &(a, b, want) in cases {
        assert_eq!(ezsdr_kernel::spec::close(a, b), want, "close({a:e}, {b:e})");
        assert_eq!(ezsdr_kernel::spec::close(b, a), want, "close({b:e}, {a:e}): the relation is symmetric");
        let (sa, sb) = (num(a), num(b));
        assert_eq!(sa.cmp_applied(&sb) == Some(std::cmp::Ordering::Equal), want, "cmp_applied({a:e}, {b:e})");
        if !want {
            assert_eq!(sa.cmp_applied(&sb), sa.partial_cmp(&sb), "outside the tolerance the order is the exact one");
        }
    }
    // Only `Num` against `Num` is tolerant: an integer is exact, and the kinds that do not compare still do not.
    assert_ne!(Scalar::from(10_i64.pow(15)).cmp_applied(&num(1e15 + 0.25)), Some(std::cmp::Ordering::Equal));
    assert_ne!(Scalar::from(3).cmp_applied(&num(3.0000000000001)), Some(std::cmp::Ordering::Equal));
    assert_eq!(Scalar::from(3).cmp_applied(&num(3.0)), Some(std::cmp::Ordering::Equal));
    assert_eq!(Scalar::from(3).cmp_applied(&Scalar::from(4)), Some(std::cmp::Ordering::Less));
    assert_eq!(Scalar::from("a".to_owned()).cmp_applied(&num(1.0)), None);
    assert_eq!(Scalar::from(true).cmp_applied(&Scalar::from(false)), Some(std::cmp::Ordering::Greater));
}

#[test]
fn sb_6a_is_not_equality() {
    // Not an equivalence, and not `PartialEq`: SB-6's equality, hashes and canonical forms stay exact.
    let g = 200e6 / 11.0;
    let (above, below) = (g * (1.0 + 0.9e-12), g * (1.0 - 0.9e-12));
    assert!(num(above).cmp_applied(&num(g)) == Some(std::cmp::Ordering::Equal) && num(below).cmp_applied(&num(g)) == Some(std::cmp::Ordering::Equal));
    assert_ne!(num(above).cmp_applied(&num(below)), Some(std::cmp::Ordering::Equal), "two values each within the tolerance of a third need not be within it of each other");
    assert_ne!(num(g), num(next_up(g)), "`PartialEq` is exact");
    assert_ne!(Value::num(g).unwrap(), Value::num(next_up(g)).unwrap());
    let written = |x: f64| ezsdr_kernel::hash::canonical_json(&serde_json::to_value(Value::num(x).unwrap()).unwrap()).unwrap();
    assert_ne!(written(g), written(next_up(g)), "the canonical form is the document's");
    let spec_of = |x: f64| one_resource_spec(&[("test.grid", eq_num(x))], None);
    assert_ne!(
        ezsdr_kernel::hash::canonical_json(&serde_json::to_value(spec_of(g)).unwrap()).unwrap(),
        ezsdr_kernel::hash::canonical_json(&serde_json::to_value(spec_of(next_up(g))).unwrap()).unwrap(),
        "two Specs one ulp apart are two documents"
    );
}

#[test]
fn sb_6a_validate_matching_stays_exact() {
    // The capability matcher is SB-6's: a request one ulp off a declared value is not satisfied by it, whatever the declaration's shape.
    let off = next_up(20.0);
    let declared = [CapabilityValue::One { value: num(20.0) }, CapabilityValue::AnyOf { values: vec![num(10.0), num(20.0)] }, CapabilityValue::Range { min: num(20.0), max: num(20.0) }];
    for capability in &declared {
        for constraint in [eq_num(off), Constraint::Range { min: Some(num(off)), max: Some(num(off)) }, Constraint::Set { values: vec![num(off)] }] {
            assert!(!satisfies(&constraint, capability).unwrap(), "{constraint:?} against {capability:?}");
        }
    }
    assert!(!satisfies(&Constraint::Range { min: Some(num(off)), max: None }, &declared[0]).unwrap());
}

#[test]
fn sb_7_a_one_ulp_eq_on_a_non_coercible_key_is_refused_at_validate() {
    // `test.gain` is a number the Vocabulary does not make coercible: no Provider may reinterpret it, so the request one ulp off its declared value is refused without a `coerce` that could snap it.
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let p = TestProvider::new("radio", 2).with_declared("test.gain", CapabilityValue::One { value: num(1.0) });
    let providers = one_provider("radio", &p);
    let spec = one_resource_spec(&[("test.gain", eq_num(next_up(1.0)))], None);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(admission.rejected.iter().any(|r| r.key == key("test.gain") && r.reason.starts_with("SB-7: the declared capability {\"kind\":\"one\",\"value\":1.0} ")), "{admission:?}");
    assert!(validate(&one_resource_spec(&[("test.gain", eq_num(1.0))], None), &profile, &fx.inputs(&providers)).unwrap().is_admitted());
}

#[test]
fn ma_12_a_rematch_accepts_an_effective_within_the_tolerance_and_refuses_beyond() {
    // A value a Provider applied within the tolerance of the request is the request: no coercion is previewed or reported, and `reject` has nothing to refuse. Beyond it the re-match refuses with the Spec's `Eq`, and the 18 → 20 change a Provider makes silently is one such.
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    for policy in [Some(CoercionPolicy::Accept), Some(CoercionPolicy::Warn), Some(CoercionPolicy::Reject), None] {
        let spec = one_resource_spec(&[("test.grid", eq_num(20.0 * (1.0 + 0.9e-12)))], policy);
        let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
        assert!(admission.is_admitted() && admission.coercions_preview.is_empty(), "{policy:?}: {admission:?}");
        let ok = collect_prepare(vec![(id("radio"), Ok(effective_of(&[("test.grid", 20.0)])))], &spec, &profile, &fx.inputs(&providers), &admission).unwrap_or_else(|e| panic!("{policy:?}: {e:?}"));
        assert_eq!(ok[&id("radio")].effective[&key("test.grid")], Value::num(20.0).unwrap(), "{policy:?}");
        assert!(ok[&id("radio")].coercions.is_empty() && ok[&id("radio")].warnings.is_empty());
    }
    // The Spec asks 20 exactly and the node declares a range, so nothing is previewed, narrowing admits what is reported and the re-match alone judges it.
    let ranged = TestProvider::new("radio", 2).with_grid(20.0).with_declared("test.grid", CapabilityValue::Range { min: num(0.0), max: num(100.0) });
    let ranged_providers = one_provider("radio", &ranged);
    let exact = one_resource_spec(&[("test.grid", eq_num(20.0))], None);
    let admission = validate(&exact, &profile, &fx.inputs(&ranged_providers)).expect("validates");
    for (reported, refused) in [(20.0 * (1.0 + 0.9e-12), false), (20.0 * (1.0 + 1.1e-12), true), (20.0 * (1.0 + 1e-9), true), (18.0, true)] {
        let result = collect_prepare(vec![(id("radio"), Ok(effective_of(&[("test.grid", reported)])))], &exact, &profile, &fx.inputs(&ranged_providers), &admission);
        if refused {
            let v = violations_of(result.expect_err("beyond the tolerance"));
            let rematch = v.iter().find(|x| x.reason.starts_with("MA-12 (re-match)")).unwrap_or_else(|| panic!("{reported}: {v:?}"));
            assert_eq!((rematch.key.clone(), rematch.requested.clone()), (Some(key("test.grid")), Some(Value::num(20.0).unwrap())), "{reported}");
        } else {
            assert!(result.is_ok(), "{reported}: {result:?}");
        }
    }
}

#[test]
fn ma_12_a_rematch_reads_bounds_and_sets_with_the_same_relation() {
    // Declared as a range so that narrowing admits the reported value and only the re-match judges it.
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let p = TestProvider::new("radio", 2).with_declared("test.grid", CapabilityValue::Range { min: num(0.0), max: num(100.0) });
    let providers = one_provider("radio", &p);
    let judged = |constraint: Constraint, reported: f64| {
        let spec = one_resource_spec(&[("test.grid", constraint)], Some(CoercionPolicy::Accept));
        let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
        collect_prepare(vec![(id("radio"), Ok(effective_of(&[("test.grid", reported)])))], &spec, &profile, &fx.inputs(&providers), &admission).is_ok()
    };
    let (inside, outside) = (1.0 - 0.9e-12, 1.0 - 1.1e-12);
    assert!(judged(Constraint::Range { min: Some(num(20.0)), max: None }, 20.0 * inside) && !judged(Constraint::Range { min: Some(num(20.0)), max: None }, 20.0 * outside));
    assert!(judged(Constraint::Range { min: None, max: Some(num(20.0)) }, 20.0 / inside) && !judged(Constraint::Range { min: None, max: Some(num(20.0)) }, 20.0 / outside));
    let range = Constraint::Range { min: Some(num(10.0)), max: Some(num(20.0)) };
    assert!(judged(range.clone(), 20.0 / inside) && judged(range.clone(), 10.0 * inside) && !judged(range.clone(), 20.0 / outside) && !judged(range, 10.0 * outside));
    let set = Constraint::Set { values: vec![num(20.0), num(30.0)] };
    assert!(judged(set.clone(), 30.0 / inside) && !judged(set, 30.0 / outside));
}

#[test]
fn ma_12_a_rematch_is_exact_for_a_non_coercible_or_extension_key() {
    // SB-7 keeps a Provider from reinterpreting these, so a value one tolerance off what was asked is an undeclared change: refused, exactly. Both are declared as ranges so that narrowing admits it.
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let ext = "ext.ezsdr.test.provider.thing";
    let p =
        TestProvider::new("radio", 2).with_declared("test.gain", CapabilityValue::Range { min: num(0.0), max: num(10.0) }).with_declared(ext, CapabilityValue::Range { min: num(0.0), max: num(10.0) });
    let providers = one_provider("radio", &p);
    for name in ["test.gain", ext] {
        let spec = one_resource_spec(&[(name, eq_num(1.0))], None);
        let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
        assert!(admission.is_admitted(), "{name}: {admission:?}");
        let v = violations_of(collect_prepare(vec![(id("radio"), Ok(effective_of(&[(name, 1.0 + 1e-13)])))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("exact"));
        assert!(v.iter().any(|x| x.reason.starts_with("MA-12 (re-match)") && x.key == Some(key(name))), "{name}: {v:?}");
        assert!(collect_prepare(vec![(id("radio"), Ok(effective_of(&[(name, 1.0)])))], &spec, &profile, &fx.inputs(&providers), &admission).is_ok());
    }
    // An integer key and a change of kind stay exact too.
    let spec = one_resource_spec(&[("test.count", Constraint::Eq { value: Scalar::from(2) })], None);
    let counted = TestProvider::new("radio", 2).with_range_capability("test.count", 0, 10);
    let counted_providers = one_provider("radio", &counted);
    let admission = validate(&spec, &profile, &fx.inputs(&counted_providers)).expect("validates");
    let off_by_kind =
        PrepareReport { effective: [(key("test.count"), Value::num(2.0000000000001).unwrap())].into_iter().collect(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() };
    assert!(collect_prepare(vec![(id("radio"), Ok(off_by_kind))], &spec, &profile, &fx.inputs(&counted_providers), &admission).is_err());
}

#[test]
fn ma_12_narrowing_stays_exact() {
    // The Provider's own declaration is a grid value exactly: an unsnapped `effective` one ulp above 20 is refused by narrowing (the tolerant re-match alone would admit it), and 20 itself passes.
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let providers = one_provider("radio", &p);
    let spec = one_resource_spec(&[("test.grid", eq_num(20.0))], None);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    let v =
        violations_of(collect_prepare(vec![(id("radio"), Ok(effective_of(&[("test.grid", next_up(20.0))])))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("not a declared value"));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].reason.starts_with("MA-12: `effective` may narrow"), "{v:?}");
    assert!(collect_prepare(vec![(id("radio"), Ok(effective_of(&[("test.grid", 20.0)])))], &spec, &profile, &fx.inputs(&providers), &admission).is_ok());
}

#[test]
fn sb_44_exact_report_comparisons() {
    // Module against Module stays exact. A range declaration lets narrowing admit what is reported, so each refusal below is the comparison's own.
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let p = TestProvider::new("radio", 2).with_grid(20.0).with_declared("test.grid", CapabilityValue::Range { min: num(0.0), max: num(100.0) });
    let providers = one_provider("radio", &p);
    let spec = one_resource_spec(&[("test.grid", eq_num(19.5))], Some(CoercionPolicy::Accept));
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert_eq!(admission.coercions_preview.len(), 1, "19.5 is previewed as 20: {admission:?}");
    let coercion = |requested: f64, applied: f64| ezsdr_kernel::spec::Coercion {
        key: key("test.grid"),
        requested: Value::num(requested).unwrap(),
        applied: Value::num(applied).unwrap(),
        reason: "snapped".to_owned(),
    };
    let report = |effective: f64, coercions: Vec<ezsdr_kernel::spec::Coercion>| PrepareReport {
        effective: [(key("test.grid"), Value::num(effective).unwrap())].into_iter().collect(),
        coercions,
        warnings: Vec::new(),
        components: Default::default(),
    };
    // The preview governs `effective`: next_up(20) is not what `coerce` returned.
    let v = violations_of(
        collect_prepare(vec![(id("radio"), Ok(report(next_up(20.0), vec![coercion(19.5, 20.0)])))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("effective is not the preview"),
    );
    assert!(v.iter().any(|x| x.reason.starts_with("SB-44: ") && x.reason.contains("`coerce` returned")), "{v:?}");
    // SB-44a: `effective` equals the preview and the reported coercion applies a value one ulp from it.
    let v = violations_of(
        collect_prepare(vec![(id("radio"), Ok(report(20.0, vec![coercion(19.5, next_up(20.0))])))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("applied is not the preview"),
    );
    assert!(v.iter().any(|x| x.reason.starts_with("SB-44a: ") && x.reason.contains("`coerce` returned")), "{v:?}");
    // A reported `requested` one ulp from the Spec's is a false report, at `prepare`.
    let v =
        violations_of(collect_prepare(vec![(id("radio"), Ok(report(20.0, vec![coercion(next_up(19.5), 20.0)])))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("false requested"));
    assert!(v.iter().any(|x| x.reason.starts_with("SB-44: ") && x.reason.contains("but the Spec asked")), "{v:?}");
    // ... and at `validate`.
    let liar = TestProvider::new("radio", 2).with_grid(20.0).with_reported_requested(Value::num(next_up(19.5)).unwrap());
    let liars = one_provider("radio", &liar);
    let refused = validate(&spec, &profile, &fx.inputs(&liars)).expect("validates");
    assert!(refused.violations.iter().any(|x| x.reason.contains("but the Spec asked")), "{refused:?}");
    // The honest report passes.
    assert!(collect_prepare(vec![(id("radio"), Ok(report(20.0, vec![coercion(19.5, 20.0)])))], &spec, &profile, &fx.inputs(&providers), &admission).is_ok());
}

#[test]
fn sb_44_a_reported_coercion_that_is_no_change_is_refused() {
    // The Kernel is the one judge of what a coercion is: a Provider that reports a `Num` coerced to a `Num` within the tolerance on a coercible key is refused under every policy, and nothing is previewed.
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    for policy in [CoercionPolicy::Accept, CoercionPolicy::Reject] {
        let liar = TestProvider::new("radio", 2).with_no_change_coercion(support::NoChangeAt::Coerce);
        let providers = one_provider("radio", &liar);
        let spec = one_resource_spec(&[("test.grid", eq_num(20.0))], Some(policy));
        let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
        let v = admission.violations.iter().find(|x| x.check == ns("ezsdr.coercion") && x.reason.starts_with("SB-44: ")).unwrap_or_else(|| panic!("{policy:?}: {admission:?}"));
        assert!(v.reason.contains("no change under SB-6a") && v.requested == Some(Value::num(20.0).unwrap()) && v.key == Some(key("test.grid")), "{v:?}");
        assert!(admission.coercions_preview.is_empty(), "{policy:?}: not recorded");
    }
    // At `prepare`: `validate` is honest (an empty preview) and only the report carries the coercion.
    let late = TestProvider::new("radio", 2).with_no_change_coercion(support::NoChangeAt::Prepare);
    let providers = one_provider("radio", &late);
    let spec = one_resource_spec(&[("test.grid", eq_num(20.0))], Some(CoercionPolicy::Accept));
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    assert!(admission.is_admitted() && admission.coercions_preview.is_empty(), "{admission:?}");
    let reported = ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::num(20.0).unwrap(), applied: Value::num(next_up(20.0)).unwrap(), reason: "a change of one ulp".to_owned() };
    let report = PrepareReport {
        effective: [(key("test.grid"), Value::num(next_up(20.0)).unwrap())].into_iter().collect(),
        coercions: vec![reported.clone()],
        warnings: Vec::new(),
        components: Default::default(),
    };
    let v = violations_of(collect_prepare(vec![(id("radio"), Ok(report))], &spec, &profile, &fx.inputs(&providers), &admission).expect_err("no change is refused"));
    let refusal = v.iter().find(|x| x.check == ns("ezsdr.coercion")).unwrap_or_else(|| panic!("{v:?}"));
    assert!(refusal.reason.starts_with("SB-44: ") && refusal.reason.contains("no change under SB-6a") && refusal.requested == Some(Value::num(20.0).unwrap()), "{refusal:?}");
    // Just outside the tolerance it is a coercion like any other (here previewed and applied under `accept`), and an integer asked and a number applied is still one.
    let honest = TestProvider::new("radio", 2).with_grid(20.0);
    let honest_providers = one_provider("radio", &honest);
    let far = one_resource_spec(&[("test.grid", eq_num(20.0 * (1.0 + 1.1e-12)))], Some(CoercionPolicy::Accept));
    let admission = validate(&far, &profile, &fx.inputs(&honest_providers)).expect("validates");
    assert!(admission.is_admitted() && admission.coercions_preview.len() == 1, "{admission:?}");
    let kind_only = ezsdr_kernel::spec::Coercion { key: key("test.grid"), requested: Value::from(20), applied: Value::num(20.0).unwrap(), reason: "kind".to_owned() };
    assert!(!kind_only.is_no_change(), "an `Int` is another value");
}

/// SB-3, SB-22f: two spellings of one Module and profile are one instance, and each
/// binding's profile requirement is judged against what that instance runs.
#[test]
fn sb_03_two_spellings_of_one_binding_are_one_instance() {
    let spec = spec_with([(id("a"), resource("test.device", &[])), (id("b"), resource("test.line", &[]))].into_iter().collect());
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2).with_profile("test", ezsdr_kernel::module_api::Version::new(1, 2, 0));
    let providers: BTreeMap<Ident, &dyn Provider> = [(id("a"), &p as &dyn Provider), (id("b"), &p as &dyn Provider)].into_iter().collect();
    let written = |version: Option<(u32, u32, u32)>| Some(ProfileReq { name: "test".to_owned(), version: version.map(|(a, b, c)| VersionReq(ezsdr_kernel::module_api::Version::new(a, b, c))) });
    let mut profile = profile_binding(&["a", "b"]);
    profile.bindings.get_mut(&id("a")).unwrap().profile = written(Some((1, 0, 0)));
    let b = profile.bindings.get_mut(&id("b")).unwrap();
    b.module.version = None;
    b.profile = written(None);
    validate(&spec, &profile, &fx.inputs(&providers)).expect("one instance").into_result().expect("admitted");

    profile.bindings.get_mut(&id("b")).unwrap().profile = written(Some((2, 0, 0)));
    let reason = refusal(validate(&spec, &profile, &fx.inputs(&providers)));
    assert!(reason.contains("SB-22f: binding b needs profile test ^2.0.0, but its Provider instance runs test 1.2.0"), "{reason}");
}

/// SB-22f: a named profile must be the one reported; a binding that names none requires none.
#[test]
fn sb_22f_a_named_profile_must_be_reported() {
    let spec = minimal_spec();
    let fx = Fixture::new();
    let silent = TestProvider::new("radio", 2);
    let mut profile = profile_binding(&["radio"]);
    validate(&spec, &profile, &fx.inputs(&one_provider("radio", &silent))).expect("names none").into_result().expect("admitted");
    let reporting = TestProvider::new("radio", 2).with_profile("test", ezsdr_kernel::module_api::Version::new(1, 2, 0));
    validate(&spec, &profile, &fx.inputs(&one_provider("radio", &reporting))).expect("names none").into_result().expect("admitted");

    profile.bindings.get_mut(&id("radio")).unwrap().profile = Some(ProfileReq { name: "test".to_owned(), version: None });
    let reason = refusal(validate(&spec, &profile, &fx.inputs(&one_provider("radio", &silent))));
    assert!(reason.contains("SB-22f: binding radio needs profile test, but its Provider instance runs none"), "{reason}");
}

/// MA-19b, NX-3: an Island's report states a hash for each component it places and for no other, no other fragment states one, and a written hash is what was built.
#[test]
fn sb_41_an_island_reports_the_hashes_of_its_own_components() {
    let mut spec = minimal_spec();
    let mut profile = profile_binding(&["radio"]);
    let fx = Fixture::new();
    let p = TestProvider::new("radio", 2);
    let providers = one_provider("radio", &p);
    let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
    for (name, island) in [("c", 0), ("d", 1)] {
        let mut component = support::recorder_component(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.cf32").expect("id"));
        component.implementation.hash = (name == "c").then(|| some_hash("written"));
        spec.graph.components.insert(id(name), component);
        profile.placements.islands.push(
            serde_json::from_value(serde_json::json!({ "id": { "node": 0, "local": island }, "executor": "exec", "components": [{ "component": name, "memory_domain": { "node": 0, "local": 0 } }] }))
                .expect("an Island"),
        );
    }
    let report = |names: &[(&str, &str)]| PrepareReport {
        effective: BTreeMap::new(),
        coercions: Vec::new(),
        warnings: Vec::new(),
        components: names.iter().map(|(name, hash)| (id(name), some_hash(hash))).collect(),
    };
    let run = |radio: &[(&str, &str)], zero: &[(&str, &str)], one: &[(&str, &str)]| {
        let reports = vec![(id("radio"), Ok(report(radio))), (id("island_0"), Ok(report(zero))), (id("island_1"), Ok(report(one)))];
        match collect_prepare(reports, &spec, &profile, &fx.inputs(&providers), &admission) {
            Ok(_) => Vec::new(),
            Err(ezsdr_kernel::plan::PrepareError::Violations(violations)) => violations.into_iter().map(|v| v.reason).collect(),
            Err(other) => panic!("{other:?}"),
        }
    };
    let (c, d) = (("c", "written"), ("d", "built"));
    assert_eq!(run(&[], &[c], &[d]), Vec::<String>::new());
    assert_eq!(run(&[], &[], &[d]), ["MA-19b: fragment island_0 reports no hash for component c, which its Island places"]);
    assert_eq!(run(&[c], &[c], &[d]), ["MA-19b: fragment radio reports a hash for component c, which it does not run"]);
    assert_eq!(run(&[], &[c], &[d, ("c", "other")]), ["MA-19b: fragment island_1 reports a hash for component c, which it does not run"]);
    assert_eq!(run(&[], &[("c", "other")], &[d]), [format!("MA-19b: fragment island_0 built component c with hash {}, and the Spec states {}", some_hash("other"), some_hash("written"))]);
}

#[test]
fn sb_05_min_and_max_are_no_longer_kinds() {
    for kind in ["min", "max"] {
        let refused = serde_json::from_value::<Constraint>(serde_json::json!({ "kind": kind, "value": 1 })).expect_err("withdrawn").to_string();
        assert_eq!(refused, format!("unknown variant `{kind}`, expected one of `eq`, `nearest`, `range`, `set`, `present`"));
    }
    let near: Constraint = serde_json::from_value(serde_json::json!({ "kind": "nearest", "value": 2, "max": 3 })).expect("one bound");
    assert_eq!(near, Constraint::Nearest { value: Scalar::from(2), min: None, max: Some(Scalar::from(3)) });
    for bad in [serde_json::json!({ "kind": "nearest", "min": 1 }), serde_json::json!({ "kind": "nearest", "value": 1, "step": 1 })] {
        assert!(serde_json::from_value::<Constraint>(bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn sb_06_nearest_on_a_key_that_is_no_number_is_key_shape() {
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let p = TestProvider::new("radio", 2).with_declared("test.flag", CapabilityValue::One { value: Scalar::Bool(true) });
    let providers = one_provider("radio", &p);
    let spec = one_resource_spec(&[("test.flag", Constraint::Nearest { value: Scalar::Bool(true), min: None, max: None })], None);
    let refused = validate(&spec, &profile, &fx.inputs(&providers)).expect_err("a flag has no nearest").to_string();
    assert!(refused.contains("test.flag") && refused.contains("`nearest`"), "{refused}");
}

#[test]
fn ma_12_a_rematch_of_nearest_reads_the_bounds_and_not_the_value() {
    let fx = Fixture::new();
    let profile = profile_binding(&["radio"]);
    let ext = "ext.ezsdr.test.provider.thing";
    let wide = || CapabilityValue::Range { min: num(0.0), max: num(100.0) };
    let p = TestProvider::new("radio", 2).with_declared("test.grid", wide()).with_declared("test.gain", wide()).with_declared(ext, wide());
    let providers = one_provider("radio", &p);
    // Any key, coercible or not: only the tolerance at a bound differs (SB-6a, SB-7).
    for (name, tolerant) in [("test.grid", true), ("test.gain", false), (ext, false)] {
        let constraint = Constraint::Nearest { value: num(20.0), min: Some(num(10.0)), max: Some(num(30.0)) };
        let spec = one_resource_spec(&[(name, constraint)], None);
        let admission = validate(&spec, &profile, &fx.inputs(&providers)).expect("validates");
        assert!(admission.is_admitted(), "{name}: {admission:?}");
        for (reported, met) in [(10.0 * (1.0 - 0.9e-12), tolerant), (29.0, true), (9.0, false), (31.0, false)] {
            let result = collect_prepare(vec![(id("radio"), Ok(effective_of(&[(name, reported)])))], &spec, &profile, &fx.inputs(&providers), &admission);
            assert_eq!(result.is_ok(), met, "{name} {reported}: {result:?}");
        }
    }
}
