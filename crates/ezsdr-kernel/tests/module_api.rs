//! Phase 1 tests for `05-module-api.md`. Each name begins with the rule it proves (OV-19).

mod support;

use ezsdr_kernel::spec::Scalar;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ezsdr_kernel::binding::Placements;
use ezsdr_kernel::contract::{DataContractId, Port, PortDirection, PortRef};
use ezsdr_kernel::event::{Action, ActionId, EventCollector, EventKind};
use ezsdr_kernel::id::{ClockDomainId, DataLinkId, IslandId, MemoryDomainId};
use ezsdr_kernel::manifest::{ArtifactRef, InputRef};
use ezsdr_kernel::module_api::{
    ActionSubmitter, Authority, ComponentDescriptor, ComponentImpl, ComponentPlacement, ComponentRequires, ComponentTiming, Dispatched, Executor, ExecutorDescriptor, Factories, GeneratedWaveform,
    IslandDecl, Link, LinkDescriptor, ModuleDescriptor, ModuleError, ModuleRef, ModuleRegistry, ModuleReq, ParamDecl, PrepareContext, Provider, Requested, Resource, Role, RtPolicy, Sink,
    SinkDescriptor, StepOutcome, SteppedInstance, SteppedRef, StopMode, StopOutcome, UpdateClass, Version, VersionReq, step_until_quiescent,
};
use ezsdr_kernel::plan::{IslandContext, PrepareReport, admit_islands, check_cycles, check_effective_narrows};
use ezsdr_kernel::policy::EventKindRegistry;
use ezsdr_kernel::spec::{CapabilityValue, CoercionPolicy, Constraint, Ident, KeyDecl, Value, ValueKind};
use ezsdr_kernel::stream::{BackPressure, DataLinkDecl, LatePolicy};
use ezsdr_kernel::time::{AbsoluteDeadline, ClockDomain, ClockRegistry, Duration, EpochRef, ManualTimeAuthority, Rational, RelativeBudget, TimePoint};
use support::{
    FailAt, QueueReceiver, TestExecutor, TestProvider, TestSink, TestSubmitter, id, key, mid, mref, ns, rid, some_hash, test_link_descriptor, test_link_module_descriptor, test_provider_descriptor,
    test_sink_descriptor, test_vocabulary,
};

fn cf32() -> DataContractId {
    DataContractId::parse("ezsdr.stream.cf32").expect("id")
}

// ---------------------------------------------------------------- shape rules

#[test]
fn ma_05_traits_are_object_safe_and_send() {
    // Each of the five compiles as a trait object; the first three are `Send`, and
    // Link and Authority are `Send + Sync` because they have no lifecycle.
    fn assert_send<T: Send + ?Sized>() {}
    fn assert_send_sync<T: Send + Sync + ?Sized>() {}
    assert_send::<dyn Provider>();
    assert_send::<dyn Executor>();
    assert_send::<dyn Sink>();
    assert_send_sync::<dyn Link>();
    assert_send_sync::<dyn Authority>();
    let _: Box<dyn Provider> = Box::new(TestProvider::new("radio", 2));
    let _: Box<dyn Executor> = Box::new(TestExecutor::new(MemoryDomainId::local(0)));
    let _: Box<dyn Sink> = Box::new(TestSink::new(cf32()));
}

#[test]
fn ma_06_signature_types_are_documents() {
    // Every parameter and return document type is serialisable with a schema, which
    // is what lets a Plugin host implement any role later by message passing.
    fn assert_document<T>()
    where
        T: serde::Serialize + serde::de::DeserializeOwned + schemars::JsonSchema,
    {
    }
    assert_document::<ezsdr_kernel::module_api::ProviderInstance>();
    assert_document::<ezsdr_kernel::module_api::CoerceReport>();
    assert_document::<Requested>();
    assert_document::<PrepareReport>();
    assert_document::<ezsdr_kernel::plan::Fragment>();
    assert_document::<ComponentDescriptor>();
    assert_document::<IslandDecl>();
    assert_document::<ModuleError>();
    assert_document::<ArtifactRef>();
    assert_document::<Action>();
    assert_document::<ezsdr_kernel::event::Event>();
    assert_document::<ezsdr_kernel::module_api::ExecutionClass>();
    assert_document::<ezsdr_kernel::module_api::Fidelity>();
    assert_document::<ezsdr_kernel::run::StopCause>();
}

// ---------------------------------------------------------------- the registry

/// A **Provider-only** descriptor. The shared double declares Authority as well
/// (MA-1), and MA-31 then requires an Authority factory — which would make every
/// refusal in `ma_32_registry_refusals` fire on the wrong role.
fn descriptor() -> ModuleDescriptor {
    let mut d = test_provider_descriptor();
    d.roles = vec![Role::Provider];
    d
}

#[test]
fn ma_32_registry_refusals() {
    // A missing Vocabulary.
    let mut reg = ModuleRegistry::new();
    let err = reg.register(descriptor(), Factories { provider: true, ..Factories::default() }).expect_err("the `test` Vocabulary is not registered");
    assert!(err.message.contains("vocabulary test"), "{err}");

    // An incompatible one.
    let mut reg = ModuleRegistry::new();
    let mut v = test_vocabulary();
    v.version = Version::new(2, 0, 0);
    reg.register_vocabulary(v).expect("fresh");
    let err = reg.register(descriptor(), Factories { provider: true, ..Factories::default() }).expect_err("2.0.0 does not satisfy ^1.0.0");
    assert!(err.message.contains("does not satisfy"), "{err}");

    // A kernel_api major mismatch.
    let mut reg = ModuleRegistry::new();
    reg.register_vocabulary(test_vocabulary()).expect("fresh");
    let mut d = descriptor();
    d.kernel_api = Version::new(5, 0, 0);
    let err = reg.register(d, Factories { provider: true, ..Factories::default() }).expect_err("major mismatch");
    assert!(err.message.contains("kernel_api major"), "{err}");

    // No deployment is declared: a descriptor naming one does not parse (MA-32).
    let mut named = serde_json::to_value(descriptor()).expect("serialises");
    serde_json::from_value::<ModuleDescriptor>(named.clone()).expect("the descriptor parses");
    named["deployment"] = serde_json::json!({ "kind": "plugin" });
    serde_json::from_value::<ModuleDescriptor>(named).expect_err("no deployment field");

    // A role with no factory, and a factory with no role.
    let err = reg.register(descriptor(), Factories::default()).expect_err("Provider has no factory");
    assert!(err.message.contains("has no factory"), "{err}");
    let err = reg.register(descriptor(), Factories { provider: true, sink: true, ..Factories::default() }).expect_err("the Sink factory has no declared role");
    assert!(err.message.contains("has no declared role"), "{err}");

    // A duplicate `(id, version)`.
    reg.register(descriptor(), Factories { provider: true, ..Factories::default() }).expect("first registration");
    let err = reg.register(descriptor(), Factories { provider: true, ..Factories::default() }).expect_err("duplicate");
    assert!(err.message.contains("already registered"), "{err}");
}

#[test]
fn ma_28_link_registration_refuses_cross_process_in_v4() {
    let module = mid("ezsdr.test.link");
    let module_v1 = ModuleRef { id: module.clone(), version: Version::new(1, 0, 0) };
    let mut reg = ModuleRegistry::new();
    assert!(reg.register_link_descriptor(test_link_descriptor()).expect_err("a Link descriptor needs its registered Module").message.contains("not a registered Link Module"));

    reg.register(test_link_module_descriptor(), Factories { link: true, ..Factories::default() }).expect("registered Link role");
    let mut cross_process = test_link_descriptor();
    cross_process.cross_process = true;
    assert!(reg.register_link_descriptor(cross_process).expect_err("cross-process links are unsupported in v4").message.contains("cross_process links are unsupported"));

    reg.register_link_descriptor(test_link_descriptor()).expect("local Link descriptor registers");
    assert!(reg.link_descriptor(&module_v1).is_some());
    assert!(reg.register_link_descriptor(test_link_descriptor()).expect_err("one descriptor per Module version").message.contains("already has a registered Link descriptor"));

    // Two versions of one Module id retain their own descriptors and policies.
    let mut v2 = test_link_module_descriptor();
    v2.version = Version::new(2, 0, 0);
    reg.register(v2, Factories { link: true, ..Factories::default() }).expect("a different Module version can be registered");
    let module_v2 = ModuleRef { id: module, version: Version::new(2, 0, 0) };
    let mut descriptor_v2 = test_link_descriptor();
    descriptor_v2.module = module_v2.clone();
    descriptor_v2.policies = vec![BackPressure::DropNewest];
    reg.register_link_descriptor(descriptor_v2).expect("the second Module version has its own descriptor");
    assert!(reg.link_descriptor(&module_v1).unwrap().policies.contains(&BackPressure::Block));
    assert_eq!(reg.link_descriptor(&module_v2).unwrap().policies, vec![BackPressure::DropNewest]);
}

#[test]
fn ma_33_caret_table() {
    let req = |a, b, c| VersionReq(Version::new(a, b, c));
    let v = Version::new;
    // Above 1.0: the major must match and `(minor, patch)` must be at least.
    assert!(req(1, 2, 3).matches(v(1, 2, 3)));
    assert!(req(1, 2, 3).matches(v(1, 3, 0)));
    assert!(req(1, 2, 3).matches(v(1, 2, 4)));
    assert!(!req(1, 2, 3).matches(v(1, 2, 2)));
    assert!(!req(1, 2, 3).matches(v(2, 0, 0)));
    assert!(!req(1, 2, 3).matches(v(0, 9, 9)));
    // Below 1.0: the minor must match exactly and the patch must be at least.
    assert!(req(0, 3, 1).matches(v(0, 3, 1)));
    assert!(req(0, 3, 1).matches(v(0, 3, 9)));
    assert!(!req(0, 3, 1).matches(v(0, 4, 0)));
    assert!(!req(0, 3, 1).matches(v(0, 3, 0)));
    // The rule reads the same at `0.0.x`: the minor agrees and the patch is at least.
    assert!(req(0, 0, 3).matches(v(0, 0, 4)));
}

#[test]
fn ma_34_key_prefix_refused() {
    let mut reg = ModuleRegistry::new();
    reg.register_vocabulary(test_vocabulary()).expect("fresh");
    assert!(reg.key_decl(&key("test.count")).is_some());
    // The refusal is the caller's now (item 3): the registry answers `None`, and
    // `validate()` names it as `UnknownKey` with the key.
    assert!(reg.key_decl(&key("radio.rx.channels")).is_none());
}

#[test]
fn ma_34_registration_refuses_a_declaration_outside_its_prefix() {
    // MA-34: every key a Vocabulary declares is under its own prefix, so a
    // declaration another prefix owns is refused at registration rather than
    // registered and then never resolved by `key_decl`'s prefix filter. The exact
    // and the numbered form alike, and the key's own owner can then declare it.
    let refused = |v| ModuleRegistry::new().register_vocabulary(v).expect_err("a declaration outside the prefix").message;
    let exact = refused(vocabulary_of("test", "test", vec![declaration("other.item", None)]));
    assert!(exact.starts_with("MA-34:") && exact.contains("other.item") && exact.contains("prefix test"), "{exact}");
    let numbered = refused(vocabulary_of("test", "test", vec![declaration("other.item", Some(1))]));
    assert!(numbered.starts_with("MA-34:") && numbered.contains("other.item") && numbered.contains("prefix test"), "{numbered}");
    // The refused declaration leaves nothing behind in the registry that refused it,
    // so the Vocabulary that owns `other.item0` still registers it there.
    let mut reg = ModuleRegistry::new();
    reg.register_vocabulary(vocabulary_of("test", "test", vec![declaration("other.item", Some(1))])).expect_err("a declaration outside the prefix");
    reg.register_vocabulary(vocabulary_of("other", "other", vec![declaration("other.item0", None)])).expect("the prefix owns the key");
    assert_eq!(reg.key_decl(&key("other.item0")).expect("declared").indexed, None);
}

// ------------------------------------------------- SB-2a, the numbered declaration

/// One declaration, numbered at `indexed` (SB-2a).
fn declaration(name: &str, indexed: Option<u8>) -> KeyDecl {
    KeyDecl { key: key(name), indexed, kind: ValueKind::Int, coercible: false, coercion_default: CoercionPolicy::Reject, update_class: None }
}

/// A Vocabulary carrying exactly `keys`, under `prefix` (MA-35). The rest is the
/// shared double's, so a case here differs from `test_vocabulary()` in its keys alone.
fn vocabulary_of(id: &str, prefix: &str, keys: Vec<KeyDecl>) -> ezsdr_kernel::module_api::VocabularyDescriptor {
    let mut v = test_vocabulary();
    v.id = ns(id);
    v.prefix = ns(prefix);
    v.keys = keys;
    v
}

#[test]
fn sb_02a_a_numbered_declaration_declares_the_indexed_keys() {
    // SB-2a: `test.item` with a numbered second segment declares every `test.itemN`
    // with `N` a decimal index, and not the declaration's own spelling, which the
    // declaration does not cover.
    let mut reg = ModuleRegistry::new();
    reg.register_vocabulary(test_vocabulary()).expect("fresh");
    for name in ["test.item0", "test.item12", "test.item999999999"] {
        let found = reg.key_decl(&key(name)).unwrap_or_else(|| panic!("{name} is declared"));
        assert_eq!(found.key, key("test.item"), "{name}");
        assert_eq!(found.indexed, Some(1), "{name}");
    }
    for name in [
        "test.item",           // the declaration's own spelling
        "test.itemx",          // no index at all
        "test.item01",         // a leading zero
        "test.item1234567890", // ten digits
        "test.item1x",         // an index and then a letter
        "test.items",          // another word
    ] {
        assert!(reg.key_decl(&key(name)).is_none(), "{name} is no declared key");
    }
    // An exact declaration is unchanged beside a numbered one; one Vocabulary may hold
    // both.
    assert_eq!(reg.key_decl(&key("test.count")).expect("declared").indexed, None);
}

#[test]
fn sb_02a_a_numbered_declaration_matches_only_its_own_fixed_segments() {
    // SB-2a: a numbered declaration fixes every segment but its numbered one, so a
    // key whose fixed segment differs, or whose segment count differs, is no key it
    // covers. The numbered segment is in the middle, where both other positions are
    // fixed.
    let mut reg = ModuleRegistry::new();
    reg.register_vocabulary(vocabulary_of("test", "test", vec![declaration("test.c.frequency", Some(1))])).expect("one declaration");
    assert!(reg.key_decl(&key("test.c0.frequency")).is_some());
    assert!(reg.key_decl(&key("test.c12.frequency")).is_some());
    for name in [
        "test.c0.gain",        // the last fixed segment differs
        "test.c0",             // fewer segments
        "test.c0.frequency.x", // more segments
    ] {
        assert!(reg.key_decl(&key(name)).is_none(), "{name} is no key it covers");
    }
}

#[test]
fn sb_02a_a_numbered_and_an_exact_declaration_of_one_spelling_coexist() {
    // SB-2a: a numbered declaration covers the keys its numbered segment indexes and
    // never its own spelling, so an exact declaration of that spelling beside it
    // covers no common key and both register. The kinds tell them apart, and each
    // lookup returns its own declaration.
    let mut numbered = declaration("test.c.x", Some(1));
    numbered.kind = ValueKind::Bool;
    let mut reg = ModuleRegistry::new();
    reg.register_vocabulary(vocabulary_of("test", "test", vec![declaration("test.c.x", None), numbered])).expect("the spelling itself is no key the numbered declaration covers");
    let exact = reg.key_decl(&key("test.c.x")).expect("the exact spelling");
    assert_eq!(exact.indexed, None, "the exact declaration answers for it");
    assert_eq!(exact.kind, ValueKind::Int);
    let indexed = reg.key_decl(&key("test.c0.x")).expect("test.cN.x");
    assert_eq!(indexed.indexed, Some(1));
    assert_eq!(indexed.kind, ValueKind::Bool, "the numbered one answers");
}

#[test]
fn sb_02a_a_declaration_without_index_is_an_exact_key() {
    // SB-2a: `indexed` is optional, and a document that leaves it out declares its
    // spelling alone — which is how every Vocabulary accepted before the numbered form
    // reads, so its absence must mean "exact", not a refusal.
    let document = serde_json::json!({
        "key": "test.count", "kind": "int", "coercible": false, "coercion_default": "reject",
    });
    let decl: KeyDecl = serde_json::from_value(document).expect("indexed is optional");
    assert_eq!(decl.indexed, None);
    assert_eq!(decl.key, key("test.count"));
    // And it behaves as an exact declaration: its spelling is declared, an indexed
    // form of it is not.
    let mut reg = ModuleRegistry::new();
    reg.register_vocabulary(vocabulary_of("test", "test", vec![decl])).expect("fresh");
    assert!(reg.key_decl(&key("test.count")).is_some());
    assert!(reg.key_decl(&key("test.count0")).is_none());
}

#[test]
fn sb_02a_registration_refuses_a_numbered_segment_out_of_range_or_outside_the_path() {
    // SB-2a: the numbered position lies within the key's own segments, past the
    // Vocabulary prefix's, and the segment it numbers is a word of `[a-z]+`. Each
    // refusal names the declaration.
    let refused = |v| ModuleRegistry::new().register_vocabulary(v).expect_err("refused").message;
    // Past the last segment: `test.item` has two, so 2 is off the end.
    let past = refused(vocabulary_of("test", "test", vec![declaration("test.item", Some(2))]));
    assert!(past.contains("SB-2a") && past.contains("test.item"), "{past}");
    // On the prefix's own segment: prefix `test` owns segment 0, prefix `ezsdr.test`
    // owns 0 and 1.
    let on_prefix = refused(vocabulary_of("test", "test", vec![declaration("test.item", Some(0))]));
    assert!(on_prefix.contains("SB-2a") && on_prefix.contains("prefix"), "{on_prefix}");
    let deep_prefix = refused(vocabulary_of("a.vendor", "ezsdr.test", vec![declaration("ezsdr.test.item", Some(1))]));
    assert!(deep_prefix.contains("SB-2a") && deep_prefix.contains("prefix"), "{deep_prefix}");
    // A numbered segment that is not a word of `[a-z]+`.
    let not_a_word = refused(vocabulary_of("test", "test", vec![declaration("test.item0", Some(1))]));
    assert!(not_a_word.contains("SB-2a") && not_a_word.contains("[a-z]+"), "{not_a_word}");
    // The position and the grammar are checked before the overlap scan, so a
    // declaration that is both ill-positioned and would overlap another is refused
    // for its own position, whatever order the two are written in: the pair below
    // covers `test.item1` twice, and the third declaration would `test.item0` name.
    let both = refused(vocabulary_of("test", "test", vec![declaration("test.item", Some(1)), declaration("test.item", Some(1)), declaration("test.item0", Some(1))]));
    assert!(both.contains("[a-z]+") && !both.contains("cover one concrete key"), "the declaration's own position is refused first: {both}");
}

#[test]
fn sb_02a_registration_refuses_two_declarations_that_cover_one_key() {
    // SB-2a: one concrete key has exactly one declaration — within one Vocabulary or
    // across two — and a refusal names both declarations.
    let message = |keys: Vec<KeyDecl>| ModuleRegistry::new().register_vocabulary(vocabulary_of("test", "test", keys)).expect_err("refused").message;
    // Two identical exact declarations are one key declared twice.
    let twice = message(vec![declaration("test.count", None), declaration("test.count", None)]);
    assert!(twice.contains("SB-2a") && twice.contains("test.count"), "{twice}");
    // An exact declaration of a key a numbered one covers, in one Vocabulary.
    let spelled = message(vec![declaration("test.item0", None), declaration("test.item", Some(1))]);
    assert!(spelled.contains("test.item0") && spelled.contains("numbered segment 1"), "{spelled}");
    // Two numbered declarations of one word and position.
    let both = message(vec![declaration("test.item", Some(1)), declaration("test.item", Some(1))]);
    assert!(both.contains("test.item") && both.contains("numbered segment 1"), "{both}");
    // Numbered positions that differ still cover one key when each segment the other
    // numbers is an index of its word: `test.c.x5` numbered at 1 declares
    // `test.c1.x5`, which `test.c1.x` numbered at 2 declares too.
    let crossed = message(vec![declaration("test.c.x5", Some(1)), declaration("test.c1.x", Some(2))]);
    assert!(crossed.contains("SB-2a") && crossed.contains("test.c.x5") && crossed.contains("test.c1.x"), "{crossed}");
    // Across two Vocabularies, in either registration order and for both a numbered
    // and an exact overlap.
    for (first, second) in [
        (declaration("test.item", Some(1)), declaration("test.item0", None)),
        (declaration("test.item0", None), declaration("test.item", Some(1))),
        (declaration("test.item", Some(1)), declaration("test.item", Some(1))),
    ] {
        let mut reg = ModuleRegistry::new();
        reg.register_vocabulary(vocabulary_of("test", "test", vec![first])).expect("fresh");
        let across = reg.register_vocabulary(vocabulary_of("second", "test", vec![second])).expect_err("the registered Vocabulary already covers the key").message;
        assert!(across.contains("SB-2a") && across.contains("second") && across.contains("test"), "{across}");
    }
}

#[test]
fn sb_02a_registration_accepts_declarations_that_cover_no_common_key() {
    // SB-2a: two declarations of one length overlap only where every position agrees,
    // so another word, another length, or a numbered position whose word the other
    // segment does not follow an index with are all admitted.
    let mut reg = ModuleRegistry::new();
    reg.register_vocabulary(vocabulary_of(
        "test",
        "test",
        vec![
            declaration("test.item", Some(1)),   // test.itemN
            declaration("test.row", Some(1)),    // test.rowN
            declaration("test.item.x", Some(2)), // test.item.xN, three segments
            declaration("test.other", None),     // one exact key
        ],
    ))
    .expect("no two of these cover one key");
    assert!(reg.key_decl(&key("test.item0")).is_some());
    assert!(reg.key_decl(&key("test.row7")).is_some());
    assert!(reg.key_decl(&key("test.item.x0")).is_some());
    assert!(reg.key_decl(&key("test.other")).is_some());
    reg.register_vocabulary(vocabulary_of("second", "test", vec![declaration("test.deep.row", Some(2))])).expect("test.deep.rowN is no key the first Vocabulary covers");
    // One spelling numbered at two positions: `test.item.c` at 1 declares
    // `test.itemN.c` and at 2 declares `test.item.cN`, and no key is both.
    let mut split = ModuleRegistry::new();
    split
        .register_vocabulary(vocabulary_of("split", "test", vec![declaration("test.item.c", Some(1)), declaration("test.item.c", Some(2))]))
        .expect("the numbered positions differ, so no key is covered twice");
    assert!(split.key_decl(&key("test.item0.c")).is_some());
    assert!(split.key_decl(&key("test.item.c0")).is_some());
    assert!(split.key_decl(&key("test.item.c")).is_none());
}

#[test]
fn ma_35_vocabulary_carries_its_own_content() {
    let mut reg = ModuleRegistry::new();
    reg.register_vocabulary(test_vocabulary()).expect("fresh");
    let v = reg.vocabulary(&ns("test")).expect("registered");
    // 1. Its KeyDecls, which the Kernel enforces and never interprets (SB-2).
    assert!(v.keys.iter().any(|k| k.key == key("test.grid") && k.coercible));
    // 2. Its event kinds with their defaults and severities (RS-27, RS-28).
    let mut kinds = EventKindRegistry::with_kernel_kinds();
    for decl in v.event_kinds.clone() {
        kinds.register(Some(ns("test")), decl).expect("fresh");
    }
    assert!(kinds.get(&EventKind::parse("test.custom").expect("parses")).is_some());
    // A kind outside its owner's namespace is refused (RS-27, RS-39).
    let stray = ezsdr_kernel::policy::EventKindDecl {
        kind: EventKind::parse("vendor.other").expect("parses"),
        default: ezsdr_kernel::policy::Reaction::Continue,
        severity: ezsdr_kernel::event::Severity::Info,
    };
    assert!(kinds.register(Some(ns("test")), stray).is_err());
    // 3. Its Session verbs and how each compiles (RS-13a).
    assert!(reg.verb(&ns("test"), &id("capture")).is_some());
    assert!(reg.verb(&ns("test"), &id("nonexistent")).is_none());
    // 4. Its admission checks (SB-29).
    assert_eq!(v.checks, vec![ns("test.limits")]);
}

// ---------------------------------------------------------------- Provider behaviour

struct Harness {
    clocks: Arc<ClockRegistry>,
    authority: Arc<ManualTimeAuthority>,
    events: Arc<EventCollector>,
    actions: Arc<QueueReceiver>,
    submitter: Arc<TestSubmitter>,
}

impl Harness {
    fn new(submitter: TestSubmitter) -> Harness {
        let registry = Arc::new(ClockRegistry::new());
        let root = registry.allocate_id().unwrap();
        registry.register(ClockDomain::root(root, Rational::new(200_000_000, 1).expect("rate"), EpochRef::Arbitrary { set_by: "test".to_owned() })).expect("root");
        let authority = ManualTimeAuthority::new(registry.clone(), root, &[], ezsdr_kernel::module_api::Pacing::FreeRunning).expect("authority");
        let kinds = EventKindRegistry::with_kernel_kinds();
        let policy = kinds.compile(&BTreeMap::new()).expect("compiles");
        let events = EventCollector::new(&[], &policy.table.keys().cloned().collect::<Vec<_>>(), 16, &policy);
        Harness { clocks: registry, authority: Arc::new(authority), events: Arc::new(events), actions: Arc::new(QueueReceiver::new()), submitter: Arc::new(submitter) }
    }

    fn ctx(&self) -> PrepareContext {
        let mut ctx = PrepareContext::testing(support::node_source("radio"), self.authority.clone(), self.clocks.clone(), self.events.clone(), self.actions.clone(), self.submitter.clone());
        ctx.host_budget = RelativeBudget::new(Duration::new(ClockDomainId::HOST_MONOTONIC, 1_000_000)).expect("host.monotonic");
        ctx
    }
}

#[test]
fn ma_19_executor_receives_the_descriptors_for_its_island() {
    let descriptors: BTreeMap<Ident, ComponentDescriptor> = [(id("a"), component("a")), (id("b"), component("b"))].into_iter().collect();
    let island = island(&["a", "b"], "exec");
    let h = Harness::new(TestSubmitter::new());
    let mut ctx = h.ctx();
    ctx.components = descriptors.clone();
    let mut executor = TestExecutor::new(MemoryDomainId::local(0));

    executor.prepare(&island, ctx).expect("prepare receives the typed descriptors");
    assert_eq!(executor.prepared_components.lock().expect("lock").as_slice(), &[descriptors]);
}

#[test]
fn ma_11_coerce_is_pure() {
    let p = TestProvider::new("radio", 2).with_grid(20.0);
    let request = Requested { resource: rid("radio"), constraints: [(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() })].into_iter().collect() };
    let a = p.coerce(&request).expect("pure");
    let b = p.coerce(&request).expect("pure");
    assert_eq!(a, b, "two calls with the same request return identical reports");
    assert_eq!(a.applied[&key("test.grid")], Value::num(20.0).unwrap());
}

#[test]
fn ma_12_prepare_matches_coerce() {
    let mut p = TestProvider::new("radio", 2).with_grid(20.0);
    let request = Requested { resource: rid("radio"), constraints: [(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() })].into_iter().collect() };
    let from_coerce = p.coerce(&request).expect("coerces");
    assert_eq!(from_coerce.coercions.len(), 1, "the request does coerce");
    let h = Harness::new(TestSubmitter::new());
    let fragment = ezsdr_kernel::plan::Fragment {
        id: id("radio"),
        instance: mref("ezsdr.test.provider"),
        role: Role::Provider,
        // The real shape `plan()` emits (SB-39): the selector and the matched
        // request side by side, not the request alone.
        content: serde_json::json!({
            "selector": {},
            "requested": serde_json::to_value(&request).expect("serialises"),
        }),
    };
    let report = p.prepare(&fragment, h.ctx()).expect("prepares");
    // MA-12/SB-44's whole content is the equality: a dry run and a real run must
    // agree, so the report's coercions ARE what `coerce` returned.
    assert_eq!(report.coercions, from_coerce.coercions);
    assert_eq!(report.effective, from_coerce.applied);
}

#[test]
fn ma_12_prepare_that_disagrees_with_coerce_is_visible() {
    // The double replays `coerce`; a Provider that did not would produce a report
    // the equality above catches. Proved by making the double lie once, on a
    // fragment it does read.
    let mut p = TestProvider::new("radio", 2).with_grid(20.0);
    let request = Requested { resource: rid("radio"), constraints: [(key("test.grid"), Constraint::Eq { value: Scalar::try_from(19.5).unwrap() })].into_iter().collect() };
    let from_coerce = p.coerce(&request).expect("coerces");
    let h = Harness::new(TestSubmitter::new());
    let fragment = ezsdr_kernel::plan::Fragment { id: id("radio"), instance: mref("ezsdr.test.provider"), role: Role::Provider, content: serde_json::json!({ "selector": {}, "requested": request }) };
    let honest = p.prepare(&fragment, h.ctx()).expect("prepares");
    assert_eq!(honest.coercions, from_coerce.coercions, "with the switch off the double agrees");
    p.prepare_disagrees = true;
    let report = p.prepare(&fragment, h.ctx()).expect("prepares");
    assert_ne!(report.coercions, from_coerce.coercions, "MA-12 would catch this Provider");
}

#[test]
fn ma_12_discrete_capabilities_do_not_cover_a_ranges_interior() {
    let declared = CapabilityValue::AnyOf { values: vec![Scalar::from(1), Scalar::from(3)] };
    let widened = CapabilityValue::Range { min: Scalar::from(1), max: Scalar::from(3) };
    let interior = Constraint::Eq { value: Scalar::from(2) };
    assert!(!ezsdr_kernel::binding::satisfies(&interior, &declared).unwrap());
    assert!(ezsdr_kernel::binding::satisfies(&interior, &widened).unwrap());
    assert!(check_effective_narrows(&declared, &widened).is_err());

    // Int bounds still permit fractional Num values under SB-6.
    let adjacent = CapabilityValue::AnyOf { values: vec![Scalar::from(1), Scalar::from(2)] };
    let range = CapabilityValue::Range { min: Scalar::from(1), max: Scalar::from(2) };
    assert!(check_effective_narrows(&adjacent, &range).is_err());

    let singleton = CapabilityValue::Range { min: Scalar::from(3), max: Scalar::try_from(3.0).unwrap() };
    assert!(check_effective_narrows(&declared, &singleton).is_ok());
    assert!(check_effective_narrows(&CapabilityValue::One { value: Scalar::try_from(3.0).unwrap() }, &singleton).is_ok());

    let booleans = CapabilityValue::AnyOf { values: vec![Scalar::from(false), Scalar::from(true)] };
    let both = CapabilityValue::Range { min: Scalar::from(false), max: Scalar::from(true) };
    assert!(check_effective_narrows(&booleans, &both).is_ok());
    assert!(check_effective_narrows(&CapabilityValue::One { value: Scalar::from(false) }, &both).is_err());
    let reversed = CapabilityValue::Range { min: Scalar::from(3), max: Scalar::from(1) };
    let ordered = CapabilityValue::Range { min: Scalar::from(1), max: Scalar::from(3) };
    assert!(check_effective_narrows(&ordered, &reversed).is_err());
}

#[test]
fn ma_12_narrowing_triggers_readmission() {
    let declared = CapabilityValue::Range { min: Scalar::from(1), max: Scalar::from(8) };
    // Narrowing is allowed.
    let narrowed = CapabilityValue::Range { min: Scalar::from(2), max: Scalar::from(4) };
    assert!(check_effective_narrows(&declared, &narrowed).is_ok());
    // Widening is refused.
    let widened = CapabilityValue::Range { min: Scalar::from(1), max: Scalar::from(16) };
    assert!(check_effective_narrows(&declared, &widened).is_err());
    // Re-admission over the narrowed `effective` fails the Spec's own constraint.
    let asked = Constraint::Eq { value: Scalar::from(8) };
    assert_eq!(ezsdr_kernel::binding::satisfies(&asked, &declared), Ok(true));
    assert_eq!(ezsdr_kernel::binding::satisfies(&asked, &narrowed), Ok(false));
}

#[test]
fn ma_07_lifecycle_order_and_cleanup() {
    for phase in [FailAt::Prepare, FailAt::Arm, FailAt::Start] {
        let mut p = TestProvider::new("radio", 2).failing_at(phase);
        let h = Harness::new(TestSubmitter::new());
        let fragment = ezsdr_kernel::plan::Fragment { id: id("radio"), instance: mref("ezsdr.test.provider"), role: Role::Provider, content: serde_json::Value::Null };
        let mut failed = false;
        failed |= p.prepare(&fragment, h.ctx()).is_err();
        if !failed {
            failed |= p.arm().is_err();
        }
        if !failed {
            failed |= p.start(None).is_err();
        }
        assert!(failed, "the injected failure at {phase:?} surfaced");
        // `stop` is always attempted before `cleanup`, on an abort as well (MA-7).
        let _ = p.stop(StopMode::Abort);
        p.cleanup();
        let calls = p.calls();
        assert_eq!(calls.last().map(String::as_str), Some("cleanup"));
        assert!(calls.contains(&"stop:Abort".to_owned()), "stop precedes cleanup: {calls:?}");
        // `cleanup` is idempotent (MA-7).
        p.cleanup();
        assert_eq!(p.calls().iter().filter(|c| *c == "cleanup").count(), 2);
    }
}

#[test]
fn ma_15_provider_step_default_is_idle() {
    let mut p = TestProvider::new("radio", 2);
    assert!(!p.instance().driving.stepped, "a hardware-style double is not stepped");
    assert_eq!(p.step(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)), Ok(StepOutcome { progressed: false }), "the default body is a no-op; no override is needed");
}

#[test]
fn ma_10_sub_resource_binding() {
    let p = TestProvider::new("radio", 2);
    let nodes = p.instance().tree.walk();
    assert_eq!(nodes.len(), 3, "a two-level tree of a device with two sub-resources");
    assert_eq!(nodes.iter().map(|node| node.id.path()).collect::<Vec<_>>(), ["radio", "radio/0", "radio/1"], "the iterator preserves depth-first pre-order");
    let line = nodes.iter().find(|n| n.kind == ns("test.line")).expect("present");
    assert_eq!(line.id, rid("radio/0"), "a sub-resource carries its own ResourceId");
    assert!(line.id.is_within(&p.instance().id));
}

#[test]
fn ma_10_resource_walk_is_depth_first_preorder() {
    let resource = |path: &str, children| Resource { id: rid(path), kind: ns("test.node"), capabilities: BTreeMap::new(), children, ports: Vec::new(), memory_domains: Vec::new(), shareable: false };
    let tree = resource("root", vec![resource("root/a", vec![resource("root/a/x", Vec::new())]), resource("root/b", Vec::new())]);
    assert_eq!(tree.walk().iter().map(|node| node.id.path()).collect::<Vec<_>>(), ["root", "root/a", "root/a/x", "root/b"]);
}

#[test]
fn ma_10_resource_memory_domains_default_to_empty() {
    let mut document = serde_json::to_value(TestProvider::new("root", 1).instance().tree.clone()).expect("serializable");
    document.as_object_mut().expect("Resource is an object").remove("memory_domains");
    let resource: Resource = serde_json::from_value(document).expect("memory_domains is optional");
    assert!(resource.memory_domains.is_empty());
}

#[test]
fn ma_14_actions_arrive_only_after_admission() {
    // An Action rejected by an admission check never reaches the Module.
    let submitter = TestSubmitter::new().with_ceiling(20.0);
    let rejected = Action::TxBurst {
        target: support::target("radio/tx/0"),
        waveform: InputRef { id: id("wave"), kind: ns("test.waveform"), uri: "memory://wave".to_owned(), hash: some_hash("wave"), size_bytes: 8, channels: None, contract: None }.into(),
        repeat: false,
        at: AbsoluteDeadline::new(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 10)),
        requested_at: None,
        late_policy: LatePolicy::SendAsapAndFlag,
        metadata: [(key("test.grid"), Value::num(40.0).unwrap())].into_iter().collect(),
    };
    assert!(submitter.submit(rejected).is_err());
    // The submitter this test *did* submit to is the carrier: the rejected Action did
    // not reach its queue. (A fresh Provider double's queue stood here too, which
    // nothing had written to and which therefore asserted nothing.)
    assert!(submitter.delivered.lock().expect("lock").is_empty(), "the queue stays empty");
}

#[test]
fn ma_14_a_generated_burst_arrives_with_its_bytes_and_a_json_round_trip_drops_them() {
    let waveform = GeneratedWaveform::new(vec![7u8; 16]);
    let action = Action::TxBurst {
        target: support::target("radio/tx/0"),
        waveform: waveform.reference(),
        repeat: false,
        at: AbsoluteDeadline::new(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 10)),
        requested_at: None,
        late_policy: LatePolicy::SendAsapAndFlag,
        metadata: BTreeMap::new(),
    };
    let dispatched = Dispatched::new(ActionId(1), action, None).with_waveform(waveform.clone());
    assert_eq!(dispatched.waveform.as_ref().map(|w| w.bytes().as_ref()), Some(&[7u8; 16][..]));
    let mut json = serde_json::to_value(&dispatched).expect("serializable");
    assert!(json.get("waveform").is_none(), "the bytes are outside the document: {json}");
    let back: Dispatched = serde_json::from_value(json.clone()).expect("round trip");
    assert!(back.waveform.is_none());
    json["waveform"] = serde_json::json!([7, 7]);
    assert!(serde_json::from_value::<Dispatched>(json).is_err(), "an unknown `waveform` key is refused");
    let schema = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../schemas/dispatched.v1.json")).expect("the schema is committed");
    let schema: serde_json::Value = serde_json::from_str(&schema).expect("the schema is JSON");
    assert!(schema["properties"].get("waveform").is_none(), "the committed Dispatched schema has no waveform property of its own");
    let nested = &schema["$defs"]["Action"]["oneOf"]
        .as_array()
        .expect("the Action schema is a oneOf")
        .iter()
        .find_map(|variant| variant["properties"].get("waveform"))
        .expect("the TxBurst's waveform property")["$ref"];
    assert_eq!(nested, "#/$defs/WaveformRef", "the Action's waveform is the reference, the bytes are not in any document");
    // Two allocations of the same bytes: equal, and Debug names the length, not the bytes.
    let again = Dispatched::new(ActionId(1), dispatched.action.clone(), None).with_waveform(GeneratedWaveform::new(vec![7u8; 16]));
    assert_eq!(dispatched, again);
    assert_eq!(format!("{dispatched:?}"), format!("{again:?}"));
    assert!(format!("{dispatched:?}").contains("GeneratedWaveform { len: 16 }"), "{dispatched:?}");
    assert_ne!(dispatched, Dispatched::new(ActionId(1), dispatched.action.clone(), None).with_waveform(GeneratedWaveform::new(vec![8u8; 16])));
    assert_eq!(format!("{waveform:?}"), "GeneratedWaveform { len: 16 }");
    assert_eq!(waveform, GeneratedWaveform::new(vec![7u8; 16]), "equal by bytes");
    assert_ne!(waveform, GeneratedWaveform::new(vec![8u8; 16]));
}

#[test]
fn ma_14a_a_component_emits_through_admit() {
    let submitter = TestSubmitter::new().with_ceiling(20.0);
    let burst = |grid: f64| Action::TxBurst {
        target: support::target("radio/tx/0"),
        waveform: InputRef { id: id("wave"), kind: ns("test.waveform"), uri: "memory://wave".to_owned(), hash: some_hash("wave"), size_bytes: 8, channels: None, contract: None }.into(),
        repeat: false,
        at: AbsoluteDeadline::new(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 10)),
        requested_at: None,
        late_policy: LatePolicy::SendAsapAndFlag,
        metadata: [(key("test.grid"), Value::num(grid).unwrap())].into_iter().collect(),
    };
    // Inside the envelope: admitted and dispatched.
    assert!(submitter.submit(burst(10.0)).is_ok());
    assert_eq!(submitter.delivered.lock().expect("lock").len(), 1);
    // Outside it: rejected before reaching the Provider.
    let violations = submitter.submit(burst(40.0)).expect_err("outside the envelope");
    assert_eq!(violations[0].check, ns("test.limits"));
    assert_eq!(submitter.delivered.lock().expect("lock").len(), 1, "nothing further was dispatched");
}

#[test]
fn ma_26_sink_returns_partial_on_abort() {
    let mut sink = TestSink::new(cf32());
    let StopOutcome { artifacts: refs, failure } = sink.stop(StopMode::Abort);
    assert_eq!(failure, None);
    assert!(refs[0].partial);
    assert!(*sink.aborted.lock().expect("lock"));
}

// ---------------------------------------------------------------- descriptors

fn component(name: &str) -> ComponentDescriptor {
    ComponentDescriptor {
        id: id(name),
        ports: vec![Port { name: id("in"), direction: PortDirection::In, contract: cf32() }, Port { name: id("out"), direction: PortDirection::Out, contract: cf32() }],
        params: vec![ParamDecl { key: key("test.flag"), schema: serde_json::json!({ "type": "boolean" }), update_class: Some(UpdateClass::BlockBoundary), default: Value::from(false) }],
        timing: ComponentTiming::default(),
        requires: ComponentRequires { executor_kind: ns("any") },
        implementation: ComponentImpl { kind: ns("test.impl"), id: name.to_owned(), hash: Some(some_hash(name)) },
    }
}

#[test]
fn ma_37_descriptor_structural_validation() {
    let contracts = vec![cf32()];
    assert!(component("a").validate(&contracts).is_ok());

    let mut dup = component("a");
    dup.ports[1].name = id("in");
    assert!(dup.validate(&contracts).is_err(), "duplicate port name");

    let mut unknown = component("a");
    unknown.ports[0].contract = DataContractId::parse("vendor.unregistered").expect("id");
    assert!(unknown.validate(&contracts).is_err(), "unregistered contract");

    // A positive budget is `RelativeBudget`'s own rule (TM-15), so a descriptor
    // cannot carry another one; a zero budget in a document is refused there.
    let mut zero = serde_json::to_value(component("a")).expect("serialises");
    zero["timing"]["budget"] = serde_json::json!({
        "duration": { "domain": ClockDomainId::HOST_MONOTONIC, "ticks": 0 }
    });
    assert!(serde_json::from_value::<ComponentDescriptor>(zero).is_err());

    // A descriptor never carries an AbsoluteDeadline: they are distinct types, and
    // the budget field will not hold one.
    let json = serde_json::to_value(component("a")).expect("serialises");
    assert!(json["timing"].get("budget").is_some());
}

#[test]
fn ma_37_a_non_host_budget_is_refused_at_the_document_boundary() {
    let mut descriptor = serde_json::to_value(component("a")).expect("descriptor");
    descriptor["timing"]["budget"] = serde_json::json!({
        "duration": { "domain": { "node": 0, "local": 0 }, "ticks": 1_000 }
    });
    assert!(serde_json::from_value::<ComponentDescriptor>(descriptor.clone()).is_err());
    let spec = serde_json::json!({
        "version": 1, "graph": { "components": { "a": descriptor } }
    });
    assert!(ezsdr_kernel::spec::ExperimentSpec::from_json(&spec).is_err());
}

#[test]
fn ma_36_a_descriptor_that_writes_kind_is_refused_as_an_unknown_field() {
    let mut json = serde_json::to_value(component("a")).expect("descriptor");
    assert!(json.get("kind").is_none());
    json["kind"] = serde_json::json!("processor");
    let refused = serde_json::from_value::<ComponentDescriptor>(json).expect_err("`kind` is no member");
    assert!(refused.to_string().contains("unknown field `kind`"), "{refused}");
}

// ---------------------------------------------------------------- island admission

/// An Island on `executor` whose entries put each of `components` in memory domain 0.
fn island(components: &[&str], executor: &str) -> IslandDecl {
    IslandDecl { id: IslandId::local(0), executor: id(executor), components: components.iter().map(|c| on(c, 0)).collect(), affinity: None, rt_policy: None }
}

/// An Island's entry: `component` in memory domain `domain` (SB-25, MA-38).
fn on(component: &str, domain: u32) -> ComponentPlacement {
    ComponentPlacement { component: id(component), memory_domain: MemoryDomainId::local(domain) }
}

#[test]
fn ma_39_island_admission() {
    let components: BTreeMap<Ident, ComponentDescriptor> = [(id("a"), component("a")), (id("b"), component("b"))].into_iter().collect();
    let executors: BTreeMap<Ident, ExecutorDescriptor> = [(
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
    .collect();
    let link_id = ModuleRef { id: mid("ezsdr.test.link"), version: Version::new(1, 0, 0) };
    let links = [(link_id.clone(), test_link_descriptor())].into_iter().collect();
    let link_placements = vec![place(&link_id, ("a", "out"), ("b", "in"))];
    let graph_links = vec![(PortRef { component: id("a"), port: id("out") }, PortRef { component: id("b"), port: id("in") }, BackPressure::Block)];
    let islands = vec![island(&["a", "b"], "exec")];
    let no_resources: BTreeMap<Ident, Vec<MemoryDomainId>> = BTreeMap::new();
    let rec_sink: BTreeMap<Ident, SinkDescriptor> = [(id("rec"), sink_in(0))].into_iter().collect();
    let ctx = IslandContext {
        islands: &islands,
        components: &components,
        executors: &executors,
        links: &links,
        link_placements: &link_placements,
        graph_links: &graph_links,
        feed_links: &[],
        sinks: &rec_sink,
        resource_domains: &no_resources,
    };
    assert!(admit_islands(&ctx).is_ok());

    // SB-25 / D76: coverage is exact and by endpoints.
    let bad = IslandContext { link_placements: &[], ..ctx_clone(&ctx) };
    assert!(admit_islands(&bad).expect_err("every graph link needs a placement").message.contains("data link a.out -> b.in has no link placement"));
    let stale = vec![place(&link_id, ("a", "out"), ("b", "in")), place(&link_id, ("b", "out"), ("a", "in"))];
    let bad = IslandContext { link_placements: &stale, ..ctx_clone(&ctx) };
    assert!(admit_islands(&bad).expect_err("a placement for no link is refused").message.contains("b.out -> a.in names no graph link or output feed"));
    let twice = vec![place(&link_id, ("a", "out"), ("b", "in")), place(&link_id, ("a", "out"), ("b", "in"))];
    let bad = IslandContext { link_placements: &twice, ..ctx_clone(&ctx) };
    assert!(admit_islands(&bad).expect_err("a pair placed twice is ambiguous").message.contains("appears more than once"));
    // An output feed needs a placement like a graph link (D75)...
    let feeds = vec![(PortRef { component: id("b"), port: id("out") }, PortRef { component: id("rec"), port: id("in") }, BackPressure::Block)];
    let bad = IslandContext { feed_links: &feeds, ..ctx_clone(&ctx) };
    assert!(admit_islands(&bad).expect_err("an unplaced feed is refused").message.contains("data link b.out -> rec.in has no link placement"));
    // ...and with one it is admitted.
    let with_feed = vec![place(&link_id, ("a", "out"), ("b", "in")), place(&link_id, ("b", "out"), ("rec", "in"))];
    admit_islands(&IslandContext { feed_links: &feeds, link_placements: &with_feed, ..ctx_clone(&ctx) }).expect("a placed feed is admitted");

    // A feed's consumer role is a bound Sink, not a placed component. This direct
    // caller has a valid component/domain at `a` but no Sink instance for output `a`.
    let component_feed = vec![(PortRef { component: id("b"), port: id("out") }, PortRef { component: id("a"), port: id("in") }, BackPressure::Block)];
    let component_feed_placements = vec![place(&link_id, ("a", "out"), ("b", "in")), place(&link_id, ("b", "out"), ("a", "in"))];
    let err =
        admit_islands(&IslandContext { feed_links: &component_feed, link_placements: &component_feed_placements, ..ctx_clone(&ctx) }).expect_err("a feed consumer without a bound Sink is refused");
    assert!(err.message.contains("SB-22f") && err.message.contains("output a"), "{err}");

    // A feed whose ends coincide with a graph link — an output named like a graph
    // component, fed from the same port — is two data links no placement can tell
    // apart, so admission refuses it rather than letting one placement serve both.
    let colliding = vec![(PortRef { component: id("a"), port: id("out") }, PortRef { component: id("b"), port: id("in") }, BackPressure::Block)];
    let bad = IslandContext { feed_links: &colliding, ..ctx_clone(&ctx) };
    assert!(admit_islands(&bad).expect_err("a feed coinciding with a graph link is refused").message.contains("a.out -> b.in is declared twice"));

    // 1. A component placed twice.
    let twice = vec![island(&["a", "b"], "exec"), island(&["a"], "exec")];
    let bad = IslandContext { islands: &twice, ..ctx_clone(&ctx) };
    let err = admit_islands(&bad).expect_err("placed twice");
    assert!(err.message.contains("exactly once"), "{err}");

    // An Island naming an Executor with no descriptor. `plan()` refuses it earlier
    // (SB-22f), and a direct caller of `admit_islands` is refused here (MA-38).
    let orphan = vec![island(&["a", "b"], "nowhere")];
    let bad = IslandContext { islands: &orphan, ..ctx_clone(&ctx) };
    let err = admit_islands(&bad).expect_err("an unknown executor");
    assert!(err.message.contains("names unknown executor nowhere"), "{err}");

    // 2. An executor kind the component does not want.
    let mut picky = components.clone();
    picky.get_mut(&id("a")).expect("present").requires.executor_kind = ns("test.gpu");
    let bad = IslandContext { components: &picky, ..ctx_clone(&ctx) };
    let err = admit_islands(&bad).expect_err("wrong executor kind");
    assert!(err.message.contains("executor kind"), "{err}");

    // 3. An impl kind the Executor cannot load.
    let mut alien = components.clone();
    alien.get_mut(&id("a")).expect("present").implementation.kind = ns("vendor.wasm");
    let bad = IslandContext { components: &alien, ..ctx_clone(&ctx) };
    assert!(admit_islands(&bad).expect_err("unknown impl kind").message.contains("impl_kinds"));

    // 4. A memory domain the Executor cannot reach, on `a`'s Island entry.
    let far = vec![IslandDecl { components: vec![on("a", 9), on("b", 0)], ..island(&[], "exec") }];
    let bad = IslandContext { islands: &far, ..ctx_clone(&ctx) };
    assert!(admit_islands(&bad).expect_err("unreachable domain").message.contains("memory_domains"));

    // 5. An rt_policy with a component that declares no budget.
    let rt = vec![IslandDecl { rt_policy: Some(RtPolicy { sched: "fifo".to_owned(), priority: 50 }), ..island(&["a", "b"], "exec") }];
    let bad = IslandContext { islands: &rt, ..ctx_clone(&ctx) };
    assert!(admit_islands(&bad).expect_err("no budget").message.contains("budget"));
}

fn ctx_clone<'a>(ctx: &IslandContext<'a>) -> IslandContext<'a> {
    IslandContext {
        islands: ctx.islands,
        components: ctx.components,
        executors: ctx.executors,
        links: ctx.links,
        link_placements: ctx.link_placements,
        graph_links: ctx.graph_links,
        feed_links: ctx.feed_links,
        sinks: ctx.sinks,
        resource_domains: ctx.resource_domains,
    }
}

/// A bound Sink's descriptor that reads only `domain` (MA-25, D81).
fn sink_in(domain: u32) -> SinkDescriptor {
    SinkDescriptor { module: mref("ezsdr.test.sink"), kind: ns("test.recorder"), memory_domains: vec![MemoryDomainId::local(domain)], contracts: Vec::new(), artifact_kinds: Vec::new() }
}

fn sink_reads(domains: &[u32]) -> SinkDescriptor {
    SinkDescriptor { memory_domains: domains.iter().copied().map(MemoryDomainId::local).collect(), ..sink_in(0) }
}

fn resource_link_result(case: &str, producer_domains: &[u32], consumer_domains: &[u32], connects: &[(u32, u32)]) -> Result<(), ModuleError> {
    let names = match case {
        "resource_component" => ("radio", "a"),
        "component_resource" => ("a", "radio"),
        "resource_resource" => ("radio", "radio2"),
        "resource_sink" => ("radio", "rec"),
        _ => unreachable!(),
    };
    let component_domain = match case {
        "resource_component" => consumer_domains[0],
        "component_resource" => producer_domains[0],
        _ => 0,
    };
    let components = [(id("a"), component("a"))].into_iter().collect();
    let executor = ExecutorDescriptor {
        module: mref("ezsdr.test.executor"),
        kind: ns("test.executor"),
        memory_domains: (0..=3).map(MemoryDomainId::local).collect(),
        impl_kinds: vec![ns("test.impl")],
        capabilities: BTreeMap::new(),
    };
    let executors = [(id("exec"), executor)].into_iter().collect();
    let mut island = island(&["a"], "exec");
    island.components[0].memory_domain = MemoryDomainId::local(component_domain);
    let islands = vec![island];
    let mut resource_domains = BTreeMap::new();
    match case {
        "resource_component" => {
            resource_domains.insert(id("radio"), producer_domains.iter().copied().map(MemoryDomainId::local).collect());
        }
        "component_resource" => {
            resource_domains.insert(id("radio"), consumer_domains.iter().copied().map(MemoryDomainId::local).collect());
        }
        "resource_resource" => {
            resource_domains.insert(id("radio"), producer_domains.iter().copied().map(MemoryDomainId::local).collect());
            resource_domains.insert(id("radio2"), consumer_domains.iter().copied().map(MemoryDomainId::local).collect());
        }
        "resource_sink" => {
            resource_domains.insert(id("radio"), producer_domains.iter().copied().map(MemoryDomainId::local).collect());
        }
        _ => unreachable!(),
    }
    let sinks = if case == "resource_sink" { [(id("rec"), sink_reads(consumer_domains))].into_iter().collect() } else { BTreeMap::new() };
    let from = PortRef { component: id(names.0), port: id("out") };
    let to = PortRef { component: id(names.1), port: id("in") };
    let is_feed = case == "resource_sink";
    let graph_links = if is_feed { Vec::new() } else { vec![(from.clone(), to.clone(), BackPressure::Block)] };
    let feed_links = if is_feed { vec![(from.clone(), to.clone(), BackPressure::DropOldest)] } else { Vec::new() };
    let link_id = mref("ezsdr.test.link");
    let links = [(
        link_id.clone(),
        LinkDescriptor {
            module: link_id.clone(),
            kind: ns("test.link"),
            connects: connects.iter().map(|(a, b)| (MemoryDomainId::local(*a), MemoryDomainId::local(*b))).collect(),
            policies: vec![BackPressure::Block, BackPressure::DropOldest],
            cross_process: false,
        },
    )]
    .into_iter()
    .collect();
    let placements = vec![place(&link_id, (names.0, "out"), (names.1, "in"))];
    admit_islands(&IslandContext {
        islands: &islands,
        components: &components,
        executors: &executors,
        links: &links,
        link_placements: &placements,
        graph_links: &graph_links,
        feed_links: &feed_links,
        sinks: &sinks,
        resource_domains: &resource_domains,
    })
}

#[test]
fn ma_39_resource_endpoint_domain_sets_use_one_rule() {
    for case in ["resource_component", "component_resource", "resource_resource", "resource_sink"] {
        assert!(resource_link_result(case, &[1], &[1], &[(1, 1)]).is_ok(), "{case}: same domain");
        assert!(resource_link_result(case, &[1], &[2], &[(1, 2)]).is_ok(), "{case}: selected Link");
        assert!(resource_link_result(case, &[1], &[2], &[]).is_err(), "{case}: impossible");
        if matches!(case, "component_resource" | "resource_resource" | "resource_sink") {
            assert!(resource_link_result(case, &[1], &[2, 3], &[(1, 3)]).is_ok(), "{case}: a later consumer is reachable");
            assert!(resource_link_result(case, &[1], &[1, 2], &[(1, 1)]).is_ok(), "{case}: an equal consumer satisfies the producer");
        }
        if case != "component_resource" {
            assert!(resource_link_result(case, &[0, 1], &[2], &[(0, 2)]).is_err(), "{case}: every producer domain must connect");
            let consumers = if case == "resource_component" { &[2][..] } else { &[2, 3][..] };
            let connects = if case == "resource_component" { &[(0, 2), (1, 2)][..] } else { &[(0, 2), (1, 3)][..] };
            assert!(resource_link_result(case, &[0, 1], consumers, connects).is_ok(), "{case}: every producer reaches some consumer");
        }
    }
}

#[test]
fn ma_39_a_link_carries_only_the_ordered_pairs_it_declares() {
    for case in ["resource_component", "component_resource", "resource_resource", "resource_sink"] {
        // Domain 0 is host memory, domain 1 a device's.
        let reversed = resource_link_result(case, &[1], &[0], &[(0, 1)]).expect_err("a one-way Link refuses the reverse");
        assert!(reversed.message.ends_with("pairs [(local:mem#1, local:mem#0)]; it declares [(local:mem#0, local:mem#1)]"), "{case}: {reversed}");
        assert!(resource_link_result(case, &[1], &[1], &[(0, 0)]).is_err(), "{case}: a host-to-host Link refuses device to device");
        assert!(resource_link_result(case, &[1], &[1], &[]).is_err(), "{case}: equal domains pass no unasked");
        for (from, to) in [(0, 1), (1, 0)] {
            assert!(resource_link_result(case, &[from], &[to], &[(0, 1), (1, 0)]).is_ok(), "{case}: both declared admit {from} to {to}");
        }
    }
}

/// A placement selecting `link` for the data link `from -> to` (SB-25, D76).
fn place(link: &ModuleRef, from: (&str, &str), to: (&str, &str)) -> (PortRef, PortRef, ModuleRef) {
    (PortRef { component: id(from.0), port: id(from.1) }, PortRef { component: id(to.0), port: id(to.1) }, link.clone())
}

#[test]
fn ma_22_cycle_rules() {
    let nodes = vec![id("a"), id("b")];
    // A cycle of graph links is rejected.
    let cycle = vec![(id("a"), id("b")), (id("b"), id("a"))];
    assert!(check_cycles(&nodes, &cycle).is_err());

    // A chain is accepted.
    let chain = vec![(id("a"), id("b"))];
    assert!(check_cycles(&nodes, &chain).is_ok());
}

#[test]
fn ma_25_sink_role_is_read_from_the_binding() {
    // MA-25: the Kernel reads the Sink role from the `ModuleDescriptor` of the
    // Module the profile **binds** to the output — on a Spec Run and a Session
    // alike. It used to come from a placement's `module`, which SB-25a left unset
    // on a Spec Run, so SC-21 was unenforceable on the publication path (D17).
    let mut reg = ModuleRegistry::new();
    reg.register_vocabulary(test_vocabulary()).expect("fresh");
    reg.register(test_sink_descriptor(), Factories { sink: true, ..Factories::default() }).expect("registers");
    reg.register(test_provider_descriptor(), Factories { provider: true, authority: true, ..Factories::default() }).expect("registers");

    let holds_sink = |m: &ezsdr_kernel::id::ModuleId| reg.modules().any(|d| d.id == *m && d.roles.contains(&Role::Sink));
    assert!(holds_sink(&mid("ezsdr.test.sink")));
    assert!(!holds_sink(&mid("ezsdr.test.provider")), "a Provider is not a Sink");

    // SC-21: a `Block` link into a Sink is refused, and the predicate is now
    // available on both paths because it reads a binding rather than a placement.
    let decl = DataLinkDecl {
        id: DataLinkId::local(0),
        from: PortRef { component: id("radio"), port: id("rx") },
        to: PortRef { component: id("capture0"), port: id("in") },
        contract: cf32(),
        policy: BackPressure::Block,
        capacity: 4,
    };
    assert!(ezsdr_kernel::stream::check_sink_link(&decl, true).is_err());
    let _ = Placements::default();
}

// ---------------------------------------------------------------- the stepping loop

/// One double that holds three roles at once, which is exactly what MA-1 permits,
/// so that the stepping order can be observed across roles with one shared log.
struct StepLogger {
    name: String,
    log: Arc<Mutex<Vec<String>>>,
    budget: Mutex<usize>,
    instance: ezsdr_kernel::module_api::ProviderInstance,
    executor: ExecutorDescriptor,
    sink: ezsdr_kernel::module_api::SinkDescriptor,
}

impl StepLogger {
    fn new(name: &str, log: Arc<Mutex<Vec<String>>>, budget: usize) -> StepLogger {
        StepLogger {
            name: name.to_owned(),
            log,
            budget: Mutex::new(budget),
            instance: TestProvider::new("x", 1).instance().clone(),
            executor: TestExecutor::new(MemoryDomainId::local(0)).descriptor().clone(),
            sink: TestSink::new(cf32()).descriptor().clone(),
        }
    }

    fn tick(&self, role: &str) -> StepOutcome {
        self.log.lock().expect("lock").push(format!("{role}:{}", self.name));
        let mut b = self.budget.lock().expect("lock");
        let progressed = *b > 0;
        *b = b.saturating_sub(1);
        StepOutcome { progressed }
    }
}

impl Provider for StepLogger {
    fn instance(&self) -> &ezsdr_kernel::module_api::ProviderInstance {
        &self.instance
    }
    fn coerce(&self, _r: &Requested) -> Result<ezsdr_kernel::module_api::CoerceReport, ModuleError> {
        Ok(Default::default())
    }
    fn prepare(&mut self, _f: &ezsdr_kernel::plan::Fragment, _c: PrepareContext) -> Result<PrepareReport, ModuleError> {
        unreachable!("the stepping test does not prepare")
    }
    fn arm(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
    fn start(&mut self, _at: Option<TimePoint>) -> Result<(), ModuleError> {
        Ok(())
    }
    fn stop(&mut self, _m: StopMode) -> Result<(), ModuleError> {
        Ok(())
    }
    fn cleanup(&mut self) {}
    fn step(&mut self, _until: TimePoint) -> Result<StepOutcome, ModuleError> {
        Ok(self.tick("provider"))
    }
}

impl Executor for StepLogger {
    fn descriptor(&self) -> &ExecutorDescriptor {
        &self.executor
    }
    fn prepare(&mut self, _i: &IslandDecl, _c: PrepareContext) -> Result<PrepareReport, ModuleError> {
        unreachable!("the stepping test does not prepare")
    }
    fn arm(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
    fn start(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
    fn step(&mut self, _until: TimePoint) -> Result<StepOutcome, ModuleError> {
        Ok(self.tick("executor"))
    }
    fn stop(&mut self, _m: StopMode) -> Result<(), ModuleError> {
        Ok(())
    }
    fn cleanup(&mut self) {}
}

impl Sink for StepLogger {
    fn descriptor(&self) -> &ezsdr_kernel::module_api::SinkDescriptor {
        &self.sink
    }
    fn prepare(&mut self, _f: &ezsdr_kernel::plan::Fragment, _c: PrepareContext) -> Result<PrepareReport, ModuleError> {
        unreachable!("the stepping test does not prepare")
    }
    fn arm(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
    fn start(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
    fn step(&mut self, _until: TimePoint) -> Result<StepOutcome, ModuleError> {
        Ok(self.tick("sink"))
    }
    fn stop(&mut self, _m: StopMode) -> StopOutcome {
        StopOutcome { artifacts: Vec::new(), failure: None }
    }
    fn cleanup(&mut self) {}
}

#[test]
fn ma_30_stepping_order_and_quiescence() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut sink = StepLogger::new("a", log.clone(), 1);
    let mut executor = StepLogger::new("b", log.clone(), 0);
    let mut provider = StepLogger::new("c", log.clone(), 0);
    // Registered in reverse role order.
    let mut instances = vec![
        SteppedInstance { id: id("a"), inner: SteppedRef::Sink(&mut sink) },
        SteppedInstance { id: id("b"), inner: SteppedRef::Executor(&mut executor) },
        SteppedInstance { id: id("c"), inner: SteppedRef::Provider(&mut provider) },
    ];
    let until = TimePoint::new(ClockDomainId::HOST_MONOTONIC, 100);
    let events = collector();
    let rounds = step_until_quiescent(&mut instances, until, &events).expect("quiesces");
    let seen = log.lock().expect("lock").clone();
    assert_eq!(&seen[..3], &["provider:c".to_owned(), "executor:b".to_owned(), "sink:a".to_owned()], "role rank, then instance id; not registration order");
    assert_eq!(rounds, 2, "one round made progress, the next quiesced");
}

/// A Provider whose first step fails as a lost device would (KD-1).
struct FailsOnce {
    log: Arc<Mutex<Vec<String>>>,
    name: String,
    inner: StepLogger,
}

impl Provider for FailsOnce {
    fn instance(&self) -> &ezsdr_kernel::module_api::ProviderInstance {
        self.inner.instance()
    }
    fn coerce(&self, r: &Requested) -> Result<ezsdr_kernel::module_api::CoerceReport, ModuleError> {
        Provider::coerce(&self.inner, r)
    }
    fn prepare(&mut self, _f: &ezsdr_kernel::plan::Fragment, _c: PrepareContext) -> Result<PrepareReport, ModuleError> {
        unreachable!("the stepping test does not prepare")
    }
    fn arm(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
    fn start(&mut self, _at: Option<TimePoint>) -> Result<(), ModuleError> {
        Ok(())
    }
    fn stop(&mut self, _m: StopMode) -> Result<(), ModuleError> {
        Ok(())
    }
    fn cleanup(&mut self) {}
    fn step(&mut self, _until: TimePoint) -> Result<StepOutcome, ModuleError> {
        self.log.lock().expect("lock").push(format!("failing:{}", self.name));
        Err(ModuleError { kind: ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost, message: format!("{} lost its device", self.name), detail: serde_json::Value::Null })
    }
}

#[test]
fn ma_30_a_step_error_finishes_the_round() {
    // KD-1: the steps the healthy instances get must not depend on where the
    // failing one sorts, and must equal what they get with no failure at all.
    let run = |failing: Option<&str>| {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut busy = StepLogger::new("m", log.clone(), 2);
        let mut sink = StepLogger::new("s", log.clone(), 0);
        let mut failer = failing.map(|name| FailsOnce { log: log.clone(), name: name.to_owned(), inner: StepLogger::new(name, log.clone(), 0) });
        let mut instances = vec![SteppedInstance { id: id("m"), inner: SteppedRef::Provider(&mut busy) }, SteppedInstance { id: id("s"), inner: SteppedRef::Sink(&mut sink) }];
        if let (Some(name), Some(failer)) = (failing, failer.as_mut()) {
            instances.push(SteppedInstance { id: id(name), inner: SteppedRef::Provider(failer) });
        }
        let until = TimePoint::new(ClockDomainId::HOST_MONOTONIC, 100);
        let events = collector();
        let result = step_until_quiescent(&mut instances, until, &events);
        let seen = log.lock().expect("lock").clone();
        let count = |entry: &str| seen.iter().filter(|e| e.as_str() == entry).count();
        (result, count("provider:m"), count("sink:s"), seen.iter().filter(|e| e.starts_with("failing:")).count())
    };
    let (clean, busy_clean, sink_clean, _) = run(None);
    assert_eq!(clean.expect("quiesces"), 3, "two progressing rounds, then a quiet one");
    for name in ["a", "z"] {
        let (result, busy, sink, failures) = run(Some(name));
        let error = result.expect_err("the failure is returned");
        assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
        assert_eq!(error.message, format!("{name} lost its device"));
        assert_eq!(failures, 1, "a failed instance is not stepped again at this instant");
        assert_eq!((busy, sink), (busy_clean, sink_clean), "failing instance named {name}");
    }
}

#[test]
fn ma_30_a_second_failure_does_not_replace_the_first() {
    // KD-1: the coordinator acts on the first error in stepping order.
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut first = FailsOnce { log: log.clone(), name: "a".to_owned(), inner: StepLogger::new("a", log.clone(), 0) };
    let mut second = FailsOnce { log: log.clone(), name: "b".to_owned(), inner: StepLogger::new("b", log.clone(), 0) };
    let mut instances = vec![SteppedInstance { id: id("b"), inner: SteppedRef::Provider(&mut second) }, SteppedInstance { id: id("a"), inner: SteppedRef::Provider(&mut first) }];
    let until = TimePoint::new(ClockDomainId::HOST_MONOTONIC, 100);
    let events = collector();
    let error = step_until_quiescent(&mut instances, until, &events).expect_err("both fail");
    assert_eq!(error.message, "a lost its device");
    assert_eq!(log.lock().expect("lock").len(), 2, "each failing instance is stepped once");
}

#[test]
fn ma_30_a_failure_beats_the_step_livelock_cap() {
    // KD-1 with a peer that never quiesces: the round runs to the cap, and the
    // failure — not the Kernel's own STEP_LIVELOCK — is what the coordinator acts on,
    // as it was when the loop returned at the first error.
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut failer = FailsOnce { log: log.clone(), name: "a".to_owned(), inner: StepLogger::new("a", log.clone(), 0) };
    let mut forever = StepLogger::new("s", log.clone(), usize::MAX);
    let mut instances = vec![SteppedInstance { id: id("a"), inner: SteppedRef::Provider(&mut failer) }, SteppedInstance { id: id("s"), inner: SteppedRef::Sink(&mut forever) }];
    let until = TimePoint::new(ClockDomainId::HOST_MONOTONIC, 100);
    let events = collector();
    let error = step_until_quiescent(&mut instances, until, &events).expect_err("the failure is returned");
    assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost);
    assert!(events.drain(until).iter().all(|e| e.kind.as_str() != EventKind::STEP_LIVELOCK), "no STEP_LIVELOCK is emitted over a failure");
}

#[test]
fn ma_30_stepping_livelock_cap() {
    let log = Arc::new(Mutex::new(Vec::new()));
    // Two components that keep rescheduling each other at one instant.
    let mut a = StepLogger::new("a", log.clone(), usize::MAX);
    let mut b = StepLogger::new("b", log.clone(), usize::MAX);
    let mut instances = vec![SteppedInstance { id: id("a"), inner: SteppedRef::Executor(&mut a) }, SteppedInstance { id: id("b"), inner: SteppedRef::Executor(&mut b) }];
    let until = TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0);
    let events = collector();
    let err = step_until_quiescent(&mut instances, until, &events).expect_err("STEP_LIVELOCK, not a hang");
    assert!(err.message.contains("stepping rounds"), "{err}");
    assert_eq!(err.detail["event_kind"], serde_json::json!(EventKind::STEP_LIVELOCK));

    // RS-27 registers STEP_LIVELOCK as a kind the Kernel emits from its own
    // stepping loop, so it must be delivered, and the Policy aborts on it when it is
    // (KC-31; RS-36's flag is for dropped bodies only: design-notes §21).
    let drained = events.drain(until);
    let livelock = drained.iter().find(|e| e.kind.as_str() == EventKind::STEP_LIVELOCK).expect("delivered");
    // One payload for every STEP_LIVELOCK, the coordinator's included (KC-22, MA-30).
    assert_eq!(livelock.payload, serde_json::json!({ "rounds": ezsdr_kernel::module_api::STEP_ROUND_CAP }));
    let policy = EventKindRegistry::with_kernel_kinds().compile(&BTreeMap::new()).expect("compiles");
    assert_eq!(
        policy.reaction_for_event(&EventKind::parse(EventKind::STEP_LIVELOCK).unwrap(), ezsdr_kernel::event::Severity::Fatal),
        ezsdr_kernel::policy::Reaction::Abort,
        "RS-28 gives it `abort` at `fatal`"
    );
}

/// An event collector over the Kernel's own kinds, for the stepping loop (RS-27).
fn collector() -> EventCollector {
    let kinds = EventKindRegistry::with_kernel_kinds();
    let policy = kinds.compile(&BTreeMap::new()).expect("compiles");
    EventCollector::new(&[], &policy.table.keys().cloned().collect::<Vec<_>>(), 16, &policy)
}

#[test]
fn ma_42_fidelity_is_the_weakest() {
    use ezsdr_kernel::module_api::{CoercionFidelity, EnvelopeFidelity, Fidelity, RfFidelity, TransportFidelity};
    // MA-42: "A Run's value per aspect is the weakest over its bound Providers, in
    // that aspect's own order" — per aspect, so a Provider that is stronger on one
    // axis does not lift a Run that is weaker on another.
    let quirky = Fidelity {
        timing: EnvelopeFidelity::HardwareQuirk,
        continuity: EnvelopeFidelity::HardwareQuirk,
        coercion: CoercionFidelity::Grid,
        rf: RfFidelity::ImpairmentModel,
        transport: TransportFidelity::Model,
    };
    let enveloped =
        Fidelity { timing: EnvelopeFidelity::Envelope, continuity: EnvelopeFidelity::Envelope, coercion: CoercionFidelity::Grid, rf: RfFidelity::None, transport: TransportFidelity::Model };
    let run = Fidelity::weakest(&[quirky, enveloped]);
    assert_eq!(run.timing, EnvelopeFidelity::Envelope);
    assert_eq!(run.continuity, EnvelopeFidelity::Envelope);
    assert_eq!(run.coercion, CoercionFidelity::Grid, "equal on this axis, so unchanged");
    assert_eq!(run.rf, RfFidelity::None, "weakest per aspect, not per Provider");
    assert_eq!(run.transport, TransportFidelity::Model);

    // MA-42's own reason for adding `real` to Vision §14's sets: a Hardware Run has
    // to have something to record, and a Hardware Run with one best-effort Mock
    // peripheral records that peripheral's weaker value — `timing: envelope`.
    let real = Fidelity { timing: EnvelopeFidelity::Real, continuity: EnvelopeFidelity::Real, coercion: CoercionFidelity::Real, rf: RfFidelity::Real, transport: TransportFidelity::Real };
    assert_eq!(Fidelity::weakest(&[real]), real, "a Hardware Run records `real` where declared");
    assert_eq!(Fidelity::weakest(&[real, enveloped]).timing, EnvelopeFidelity::Envelope);
    // RS-41: a Run with no bound Providers records the all-`none` vector, not `real`.
    assert_eq!(Fidelity::weakest(&[]), Fidelity::NONE);
}

#[test]
fn ma_39_a_cross_domain_link_inside_one_island_needs_a_registered_link() {
    // MA-39's reachability check, and the only place `LinkDescriptor.connects`
    // (MA-27, MA-28) is read: two components in **one** Island but in two memory
    // domains are admitted only when a registered Link joins the pair. Every fixture
    // that reached this check placed both components in the same domain, so the
    // branch was unreached — the code existed and nothing ran it (exit-review GAP).
    let components: BTreeMap<Ident, ComponentDescriptor> = [(id("a"), component("a")), (id("b"), component("b"))].into_iter().collect();
    let executors: BTreeMap<Ident, ExecutorDescriptor> = [(
        id("exec"),
        ExecutorDescriptor {
            module: mref("ezsdr.test.executor"),
            kind: ns("test.executor"),
            memory_domains: vec![MemoryDomainId::local(0), MemoryDomainId::local(1)],
            impl_kinds: vec![ns("test.impl")],
            capabilities: BTreeMap::new(),
        },
    )]
    .into_iter()
    .collect();
    let graph_links = vec![(PortRef { component: id("a"), port: id("out") }, PortRef { component: id("b"), port: id("in") }, BackPressure::Block)];
    // `b` sits in memory domain 1, `a` in 0, as their Island's entries state.
    let islands = vec![IslandDecl { components: vec![on("a", 0), on("b", 1)], ..island(&[], "exec") }];
    let no_resources: BTreeMap<Ident, Vec<MemoryDomainId>> = BTreeMap::new();

    let selected = ModuleRef { id: mid("ezsdr.test.link"), version: Version::new(1, 0, 0) };
    let other_version = ModuleRef { id: selected.id.clone(), version: Version::new(2, 0, 0) };
    let link_placements = vec![place(&selected, ("a", "out"), ("b", "in"))];
    let descriptor = |connects| LinkDescriptor { module: mref("ezsdr.test.link"), kind: ns("test.link"), connects, policies: vec![BackPressure::Block], cross_process: false };
    // No registered Link: the selected Module version is unknown and the Island is refused.
    let none: BTreeMap<_, LinkDescriptor> = BTreeMap::new();
    let no_sinks: BTreeMap<Ident, SinkDescriptor> = BTreeMap::new();
    let ctx = IslandContext {
        islands: &islands,
        components: &components,
        executors: &executors,
        links: &none,
        link_placements: &link_placements,
        graph_links: &graph_links,
        feed_links: &[],
        sinks: &no_sinks,
        resource_domains: &no_resources,
    };
    let err = admit_islands(&ctx).expect_err("two domains, no Link");
    assert!(err.message.contains("no registered Link descriptor"), "{err}");

    // A Link that declares the pair (producer domain 0, consumer domain 1) admits it; the reverse pair does not.
    let forward = [(selected.clone(), descriptor(vec![(MemoryDomainId::local(0), MemoryDomainId::local(1))]))].into_iter().collect();
    admit_islands(&IslandContext { links: &forward, ..ctx_clone(&ctx) }).expect("a registered Link joins the two domains");
    let backward = [(selected.clone(), descriptor(vec![(MemoryDomainId::local(1), MemoryDomainId::local(0))]))].into_iter().collect();
    let err = admit_islands(&IslandContext { links: &backward, ..ctx_clone(&ctx) }).expect_err("the reverse pair");
    assert!(err.message.contains("pairs [(local:mem#0, local:mem#1)]; it declares [(local:mem#1, local:mem#0)]"), "{err}");

    // Another version of the same Module id joining the pair cannot satisfy this
    // placement: the profile's selected Module version is the one whose descriptor
    // must connect it.
    let elsewhere =
        [(selected.clone(), descriptor(vec![(MemoryDomainId::local(1), MemoryDomainId::local(2))])), (other_version, descriptor(vec![(MemoryDomainId::local(0), MemoryDomainId::local(1))]))]
            .into_iter()
            .collect();
    let ctx = IslandContext { links: &elsewhere, ..ctx_clone(&ctx) };
    let err = admit_islands(&ctx).expect_err("unselected Link is irrelevant");
    assert!(err.message.contains("selected Link Module ezsdr.test.link 1.0.0 does not connect"), "{err}");

    // The selected Link must implement the graph link's policy (SB-25, MA-28): one
    // that joins the pair but offers only `DropNewest` cannot carry a `Block` link.
    let joins = vec![(MemoryDomainId::local(0), MemoryDomainId::local(1))];
    let wrong_policy = [(selected.clone(), LinkDescriptor { policies: vec![BackPressure::DropNewest], ..descriptor(joins.clone()) })].into_iter().collect();
    let ctx_wrong = IslandContext { links: &wrong_policy, ..ctx_clone(&ctx) };
    let err = admit_islands(&ctx_wrong).expect_err("Link lacks the link's policy");
    assert!(err.message.contains("does not implement policy Block"), "{err}");

    // A cross-process Link is refused at admission as well as at registration
    // (MA-28, D63): a descriptor map built without the registry cannot smuggle one in.
    let cross = [(selected.clone(), LinkDescriptor { cross_process: true, ..descriptor(joins) })].into_iter().collect();
    let ctx_cross = IslandContext { links: &cross, ..ctx_clone(&ctx) };
    let err = admit_islands(&ctx_cross).expect_err("cross_process is unsupported in v4.0");
    assert!(err.message.contains("cross_process capability is unsupported"), "{err}");

    // D77: the same holds when the two ends are in different Islands. Splitting the
    // pair across two Islands used to skip the `connects` check entirely.
    let split = vec![IslandDecl { components: vec![on("a", 0)], ..island(&[], "exec") }, IslandDecl { id: IslandId::local(1), components: vec![on("b", 1)], ..island(&[], "exec") }];
    let unjoined = [(selected.clone(), descriptor(vec![(MemoryDomainId::local(1), MemoryDomainId::local(2))]))].into_iter().collect();
    let ctx_split = IslandContext { islands: &split, links: &unjoined, ..ctx_clone(&ctx) };
    let err = admit_islands(&ctx_split).expect_err("cross-Island link between unjoined domains");
    assert!(err.message.contains("does not connect them"), "{err}");
    let joined = [(selected.clone(), descriptor(vec![(MemoryDomainId::local(0), MemoryDomainId::local(1))]))].into_iter().collect();
    admit_islands(&IslandContext { islands: &split, links: &joined, ..ctx_clone(&ctx) }).expect("a Link joining the two domains admits the cross-Island link");

    // D81: an output feed is checked the same way, its consumer's domains being the
    // bound Sink's. `b` (domain 1) feeds a Sink that reads only domain 0.
    let feeds = vec![(PortRef { component: id("b"), port: id("out") }, PortRef { component: id("rec"), port: id("in") }, BackPressure::DropOldest)];
    let with_feed = vec![place(&selected, ("a", "out"), ("b", "in")), place(&selected, ("b", "out"), ("rec", "in"))];
    let host_sink: BTreeMap<Ident, SinkDescriptor> = [(id("rec"), sink_in(0))].into_iter().collect();
    let both = |connects| {
        let mut d = descriptor(connects);
        d.policies.push(BackPressure::DropOldest);
        [(selected.clone(), d)].into_iter().collect::<BTreeMap<_, _>>()
    };
    // `a` (domain 0) to `b` (domain 1), then `b`'s feed to the Sink.
    let joined = both(vec![(MemoryDomainId::local(0), MemoryDomainId::local(1)), (MemoryDomainId::local(1), MemoryDomainId::local(0))]);
    let feed_ctx = |links, sinks| IslandContext { links, link_placements: &with_feed, feed_links: &feeds, sinks, ..ctx_clone(&ctx) };
    admit_islands(&feed_ctx(&joined, &host_sink)).expect("the Link carries domain 1 to the Sink's domain 0");
    let gpu_sink: BTreeMap<Ident, SinkDescriptor> = [(id("rec"), sink_in(2))].into_iter().collect();
    let err = admit_islands(&feed_ctx(&joined, &gpu_sink)).expect_err("no selected Link joins domain 1 to a Sink reading domain 2");
    assert!(err.message.contains("output rec's Sink reads"), "{err}");
    let same: BTreeMap<Ident, SinkDescriptor> = [(id("rec"), sink_in(1))].into_iter().collect();
    // A shared domain is a pair like any other: (1, 1) must be declared.
    admit_islands(&feed_ctx(&joined, &same)).expect_err("equal domains are not asked for free");
    let with_same = both(vec![(MemoryDomainId::local(0), MemoryDomainId::local(1)), (MemoryDomainId::local(1), MemoryDomainId::local(1))]);
    admit_islands(&feed_ctx(&with_same, &same)).expect("(1, 1) is declared");
}

/// SB-22e, MA-33: exactly one registered version satisfies a requirement, or it is refused.
#[test]
fn sb_22e_exactly_one_registered_version_satisfies_a_requirement() {
    let v = |text: &str| {
        let mut n = text.split('.').map(|n| n.parse().unwrap());
        Version::new(n.next().unwrap(), n.next().unwrap(), n.next().unwrap())
    };
    let name = mid("ezsdr.test.provider");
    let registry = |versions: &[&str]| {
        let mut reg = ModuleRegistry::new();
        reg.register_vocabulary(test_vocabulary()).expect("vocabulary");
        for version in versions {
            let mut d = descriptor();
            d.version = v(version);
            reg.register(d, Factories { provider: true, ..Factories::default() }).expect("registers");
        }
        reg
    };
    let many = "; more than one registered version satisfies it: ";
    for (registered, written, want) in [
        (&["1.2.3"][..], None, Ok("1.2.3")),
        (&["1.2.3"], Some("1.2.3"), Ok("1.2.3")),
        (&["1.2.3"], Some("1.2.0"), Ok("1.2.3")),
        (&["1.2.3"], Some("1.1.9"), Ok("1.2.3")),
        (&["1.2.3"], Some("1.2.4"), Err("needs ezsdr.test.provider ^1.2.4; registered: 1.2.3".to_owned())),
        (&["1.2.3"], Some("1.3.0"), Err("needs ezsdr.test.provider ^1.3.0; registered: 1.2.3".to_owned())),
        (&["1.2.3"], Some("2.0.0"), Err("needs ezsdr.test.provider ^2.0.0; registered: 1.2.3".to_owned())),
        (&["1.2.3"], Some("0.9.0"), Err("needs ezsdr.test.provider ^0.9.0; registered: 1.2.3".to_owned())),
        (&["0.3.1"], Some("0.3.0"), Ok("0.3.1")),
        (&["0.3.1"], Some("0.2.0"), Err("needs ezsdr.test.provider ^0.2.0; registered: 0.3.1".to_owned())),
        (&["1.2.0", "1.0.0"], None, Err(format!("needs ezsdr.test.provider{many}1.0.0, 1.2.0"))),
        (&["1.0.0", "1.2.0"], Some("1.0.0"), Err(format!("needs ezsdr.test.provider ^1.0.0{many}1.0.0, 1.2.0"))),
        (&["1.0.0", "1.2.0"], Some("1.1.0"), Ok("1.2.0")),
        (&["1.2.0", "2.0.0"], Some("2.0.0"), Ok("2.0.0")),
        (&[], None, Err("needs ezsdr.test.provider; registered: none".to_owned())),
    ] {
        let requirement = ModuleReq { id: name.clone(), version: written.map(|w| VersionReq(v(w))) };
        let want = want.map(|version| ModuleRef { id: name.clone(), version: v(version) });
        assert_eq!(registry(registered).resolve(&requirement), want, "{registered:?} {written:?}");
    }
}

/// SB-22, SB-22e: a profile is chosen by the Module rule, and a Module's own factory says which Module it is.
#[test]
fn sb_22_a_profile_requirement_resolves_like_a_module_one() {
    use ezsdr_kernel::module_api::{ModuleRef, ModuleReq, ProfileRef, ProfileReq};
    let offered = [("x", 1, 0), ("x", 1, 1), ("y", 2, 0)].map(|(name, major, minor)| ProfileRef { name: name.to_owned(), version: Version::new(major, minor, 0) });
    let ask = |name: &str, version: Option<Version>| ProfileReq { name: name.to_owned(), version: version.map(VersionReq) }.resolve(&offered);
    assert_eq!(ask("x", Some(Version::new(1, 1, 0))), Ok(offered[1].clone()));
    assert_eq!(ask("y", None), Ok(offered[2].clone()));
    assert_eq!(ask("x", None), Err("needs profile x; more than one available version satisfies it: 1.0.0, 1.1.0".to_owned()));
    assert_eq!(ask("x", Some(Version::new(2, 0, 0))), Err("needs profile x ^2.0.0; available: 1.0.0, 1.1.0".to_owned()));
    assert_eq!(ask("z", Some(Version::new(2, 0, 0))), Err("no profile is named z; available: x 1.0.0, x 1.1.0, y 2.0.0".to_owned()));

    let own = ModuleRef { id: ezsdr_kernel::id::ModuleId::parse("ezsdr.one").unwrap(), version: Version::new(1, 2, 0) };
    assert_eq!(ModuleReq::from(own.clone()).resolve_own(&own), Ok(own.clone()));
    let other = ModuleReq { id: ezsdr_kernel::id::ModuleId::parse("ezsdr.two").unwrap(), version: None };
    assert_eq!(other.resolve_own(&own), Err("needs ezsdr.two; this Module is ezsdr.one 1.2.0".to_owned()));
}

#[test]
fn ma_10_a_constructor_keeps_what_it_is_given() {
    // What a constructor takes is not left to a default: a lost lead reads as "needs none" (MA-10), a lost continuity as a capture with no record of its gaps (RS-44).
    let lead = Duration::new(ClockDomainId::HOST_MONOTONIC, 7);
    // The two aspects of one type, apart, so that a swap shows.
    use ezsdr_kernel::module_api::{CoercionFidelity, EnvelopeFidelity, Fidelity, RfFidelity, TransportFidelity};
    let fidelity = Fidelity::new(EnvelopeFidelity::Real, EnvelopeFidelity::Envelope, CoercionFidelity::Grid, RfFidelity::None, TransportFidelity::Model);
    assert_eq!((fidelity.timing, fidelity.continuity), (EnvelopeFidelity::Real, EnvelopeFidelity::Envelope));
    let driving = ezsdr_kernel::module_api::Driving { stepped: true };
    let instance = ezsdr_kernel::module_api::ProviderInstance::new(rid("radio"), mref("test.provider"), None, Resource::new(rid("radio"), ns("test.device")), fidelity, driving, Some(lead));
    assert_eq!(instance.min_command_lead, Some(lead));
    let at = TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0);
    let map = ezsdr_kernel::stream::ContinuityMap { domain: ClockDomainId::HOST_MONOTONIC, channels: 1, valid: vec![Vec::new()], gaps: Vec::new(), channel_gaps: Vec::new(), first: at, end: at };
    let artifact = ArtifactRef::new(id("a"), ns("test.artifact"), "mem:a".to_owned(), 0, false, vec![map.clone()]);
    assert_eq!(artifact.continuity, [map]);
}
