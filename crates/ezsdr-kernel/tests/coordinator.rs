mod support;

use ezsdr_kernel::spec::Scalar;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ezsdr_kernel::binding::BindingProfile;
use ezsdr_kernel::coordinator::{Assembly, connect, connect_session_spec, start_probe, start_spec_run};
use ezsdr_kernel::event::{Action, ActionId, CounterRow, Event, EventKind, EventSource, Severity, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::manifest::{Manifest, RunKind};
use ezsdr_kernel::module_api::{ActionSubmitter, Pacing, UpdateClass};
use ezsdr_kernel::run::{CleanupMode, RunState, Stage, StopCause, Termination};
use ezsdr_kernel::session::{Outcome, SessionAction};
use ezsdr_kernel::spec::{ExperimentSpec, Ident, Key, SpecError, Value};
use ezsdr_kernel::time::{ClockDomain, ClockRegistry, Duration, EpochRef, ManualTimeAuthority, Rational, TimePoint};
use support::start_window::{
    Call, CallKind, ClockLog, Held, Hooks, LogEvent, OpenOnDrop, StartTrace, WatchedAuthority, WatchedClock, far_future_stop, gate, infra, open, seen_for, start_on_worker, sweep, wait, with_seen,
};
use support::{
    BookOn, Emission, FakeHostClock, FinishChecked, Probe, ProbeExecutor, RecordingSink, ScalarOnlyCheck, SimAuthority, SteppedProvider, TestLimitsCheck, TestLinkModule, TestProvider, WakeBooker,
    mref, ns, run_checks, run_kinds, run_registry, run_registry_classed, run_registry_non_namespace_provider, with_events_bound,
};

#[allow(dead_code)]
struct Rig {
    clocks: Arc<ClockRegistry>,
    root: ClockDomainId,
    manual: Arc<ManualTimeAuthority>,
    host: Arc<FakeHostClock>,
    assembly: Assembly,
}

fn rig(pacing: Pacing) -> Rig {
    let clocks = Arc::new(ClockRegistry::new());
    let (authority, root) = SimAuthority::new(&clocks, mref("ezsdr.test.provider"), pacing);
    let manual = authority.manual();
    let host = Arc::new(FakeHostClock::new());
    let mut assembly = Assembly::new(Box::new(authority), clocks.clone());
    assembly.registry = run_registry();
    assembly.checks = run_checks(false);
    assembly.kinds = run_kinds();
    assembly.host_clock = host.clone();
    Rig { clocks, root, manual, host, assembly }
}

fn rig_with_faulting_time(fault: impl FnOnce(SimAuthority) -> SimAuthority) -> Rig {
    let mut rig = rig(Pacing::FreeRunning);
    let (authority, root) = SimAuthority::new(&rig.clocks, mref("ezsdr.test.provider"), Pacing::FreeRunning);
    rig.root = root;
    rig.manual = authority.manual();
    rig.assembly.authority = Box::new(fault(authority));
    rig
}

fn spec_one() -> serde_json::Value {
    serde_json::json!({
        "version": 1,
        "requirements": { "vocabularies": [{ "id": "test", "major": 1 }] },
        "resources": {
            "radio": {
                "kind": "test.device",
                "requires": { "test.count": { "kind": "eq", "value": 2 } }
            }
        }
    })
}

fn profile_one() -> serde_json::Value {
    serde_json::json!({
        "version": 1,
        "bindings": {
            "radio": { "module": { "id": "ezsdr.test.provider", "version": { "major": 1, "minor": 0, "patch": 0 } } }
        },
        "authority": "radio"
    })
}

fn with_provider(mut assembly: Assembly, name: &str, path: &str) -> Assembly {
    assembly.providers.insert(Ident::parse(name).expect("fixture name"), Box::new(TestProvider::new(path, 2)));
    assembly
}

/// The reason of a Run that ended `Failed` (KC-7).
fn failure(manifest: &ezsdr_kernel::manifest::Manifest) -> &str {
    match &manifest.termination.reason {
        Termination::Failed { reason, .. } => {
            // #164: a user reads this, so no Rust struct and no escaped quote.
            assert!(!["Violation {", "RejectedConstraint {", "Scalar(", "Finite(", "\\\""].iter().any(|debug| reason.contains(debug)), "a Debug-formatted reason: {reason}");
            reason
        }
        other => panic!("the Run did not fail: {other:?}"),
    }
}

fn distinct_resource_docs(names: &[&str]) -> (serde_json::Value, serde_json::Value) {
    let resources: serde_json::Map<String, serde_json::Value> =
        names.iter().map(|name| ((*name).to_owned(), serde_json::json!({ "kind": "test.device", "requires": { "test.count": { "kind": "eq", "value": 2 } } }))).collect();
    let bindings: serde_json::Map<String, serde_json::Value> = names
        .iter()
        .map(|name| {
            (
                (*name).to_owned(),
                serde_json::json!({
                    "module": { "id": "ezsdr.test.provider", "version": { "major": 1, "minor": 0, "patch": 0 } },
                    "selector": { "slot": name }
                }),
            )
        })
        .collect();
    (
        serde_json::json!({
            "version": 1,
            "requirements": { "vocabularies": [{ "id": "test", "major": 1 }] },
            "resources": resources
        }),
        serde_json::json!({ "version": 1, "bindings": bindings, "authority": names[0] }),
    )
}

fn output_docs() -> (serde_json::Value, serde_json::Value) {
    let spec = serde_json::json!({
        "version": 1,
        "requirements": { "vocabularies": [{ "id": "test", "major": 1 }] },
        "resources": { "radio": { "kind": "test.device", "requires": { "test.count": { "kind": "eq", "value": 2 } } } },
        "outputs": [{
            "id": "rec", "kind": "test.capture", "params": {},
            "feed": { "port": { "component": "radio", "port": "rx" }, "policy": "drop_oldest", "capacity": 4 }
        }]
    });
    let profile = serde_json::json!({
        "version": 1,
        "bindings": {
            "radio": { "module": { "id": "ezsdr.test.provider", "version": { "major": 1, "minor": 0, "patch": 0 } } },
            "rec": { "module": { "id": "ezsdr.test.sink", "version": { "major": 1, "minor": 0, "patch": 0 } } }
        },
        "authority": "radio",
        "placements": { "links": [{
            "link": { "id": "ezsdr.test.link", "version": { "major": 1, "minor": 0, "patch": 0 } },
            "from": { "component": "radio", "port": "rx" },
            "to": { "component": "rec", "port": "in" }
        }] }
    });
    (spec, profile)
}

fn output_assembly(probe: &Probe, every: Option<i64>, descriptor: Option<ezsdr_kernel::module_api::LinkDescriptor>) -> Assembly {
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    let mut provider = SteppedProvider::new("p", TestProvider::new("radio", 2), probe);
    if let Some(interval) = every {
        provider = provider.publishing_every(interval);
    }
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", probe)));
    let link = descriptor.map_or_else(|| TestLinkModule::new(probe), |descriptor| TestLinkModule::new(probe).with_descriptor(descriptor));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(link));
    assembly
}

fn add_schedule(spec: &mut serde_json::Value, clock: &str, offset: i64, action: serde_json::Value) {
    spec["schedule"] = serde_json::json!([{
        "at": { "clock": clock, "offset_ticks": offset },
        "action": action
    }]);
}

fn tx_template(target: &str, waveform: &ezsdr_kernel::manifest::InputRef, late: &str) -> serde_json::Value {
    serde_json::json!({
        "kind": "tx_burst",
        "target": serde_json::to_value(support::target(target)).unwrap(),
        "waveform": waveform,
        "repeat": false,
        "late_policy": late,
        "metadata": {}
    })
}

fn input_ref() -> (Vec<u8>, ezsdr_kernel::manifest::InputRef) {
    let bytes = vec![0u8; 80];
    let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
    let reference = ezsdr_kernel::manifest::ingest_input(Ident::parse("waveform").unwrap(), ns("ezsdr.input"), format!("mem:{hash}"), &bytes);
    (bytes, reference)
}

fn executor_docs() -> (serde_json::Value, serde_json::Value) {
    let mut spec = spec_one();
    let mut component = support::recorder_component(support::cf32());
    component.id = Ident::parse("c1").unwrap();
    component.implementation.id = "c1".to_owned();
    spec["graph"] = serde_json::json!({ "components": { "c1": component } });
    let mut profile = profile_one();
    profile["bindings"]["exec"] = serde_json::json!({
        "module": { "id": "ezsdr.test.executor", "version": { "major": 1, "minor": 0, "patch": 0 } }
    });
    profile["placements"] = serde_json::json!({
        "islands": [{ "id": { "node": 0, "local": 0 }, "executor": "exec",
                      "components": [{ "component": "c1", "memory_domain": { "node": 0, "local": 0 } }] }]
    });
    (spec, profile)
}

fn session_with_provider(provider: Box<dyn ezsdr_kernel::module_api::Provider>) -> ezsdr_kernel::coordinator::RunHandle {
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), provider);
    connect(&profile_one(), &Default::default(), assembly).expect("valid Session entry")
}

/// A Session whose radio is `provider`, asking `requests` of it at `connect` (RS-12).
fn session_asking(provider: TestProvider, requests: &[(&str, Scalar)]) -> Result<ezsdr_kernel::coordinator::RunHandle, ezsdr_kernel::spec::SpecError> {
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));
    let initial = [(Ident::parse("radio").unwrap(), requests.iter().map(|(name, value)| (Key::parse(name).unwrap(), value.clone())).collect())].into_iter().collect();
    connect(&profile_one(), &initial, assembly)
}

#[test]
fn rs_12_initial_requests_reach_the_provider_through_connect() {
    // The implicit Spec's `requires` goes through the whole pipeline: the Provider is asked in
    // validation and again in prepare, and the configuration the Session starts with holds the value.
    let provider = TestProvider::new("radio", 2);
    let calls = provider.coerce_calls.clone();
    let run = session_asking(provider, &[("test.count", Scalar::Int(2))]).expect("a request the capability satisfies connects");
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()].get(&Key::parse("test.count").unwrap()), Some(&Value::from(2)));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2, "the Provider is asked once in validation and once in prepare, both with the request (SB-39, SB-41)");
    let plain = session_asking(TestProvider::new("radio", 2), &[]).expect("connects");
    assert!(!plain.effective()[&Ident::parse("radio").unwrap()].contains_key(&Key::parse("test.count").unwrap()), "no request, no value");
    let (with, without) = (run.finish_checked().spec, plain.finish_checked().spec);
    assert_ne!(with.hash, without.hash, "the Manifest's Spec is the one that carries the request");
    assert_eq!(with.body["resources"]["radio"]["requires"]["test.count"], serde_json::json!({ "kind": "eq", "value": 2 }));
    assert_eq!(with.body["requirements"]["vocabularies"], serde_json::json!([{ "id": "test", "major": 1 }]));
}

#[test]
fn rs_12_an_initial_request_is_judged_like_a_spec_requires() {
    // Validation refuses what no capability satisfies and the Provider cannot coerce (SB-6,
    // SB-7), and a coercible value follows a Session's policy, `warn` (SB-45): applied, with the
    // coercion and a warning, where a Spec Run's `reject` would refuse it.
    let refused = session_asking(TestProvider::new("radio", 2), &[("test.count", Scalar::Int(3))]).expect("a refused Session is a failed Run, not an Err");
    assert!(matches!(refused.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, .. } }), "{:?}", refused.state());
    let _ = refused.finish_checked();
    let provider = TestProvider::new("radio", 2).with_grid(20.0);
    let calls = provider.coerce_calls.clone();
    let run = session_asking(provider, &[("test.grid", Scalar::Num(ezsdr_kernel::spec::Finite::new(19.0).unwrap()))]).expect("connects");
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()][&Key::parse("test.grid").unwrap()], Value::num(20.0).unwrap(), "the coerced value is what the Session starts with");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2, "once in validation and once in prepare");
    let manifest = run.finish_checked();
    let report = &manifest.prepare.reports[&Ident::parse("radio").unwrap()];
    assert!(report.coercions.iter().any(|c| c.key == Key::parse("test.grid").unwrap() && c.requested == Value::num(19.0).unwrap() && c.applied == Value::num(20.0).unwrap()), "{:?}", report.coercions);
}

#[test]
fn ma_07_an_instance_with_two_fragments_is_prepared_twice_and_armed_once() {
    let (spec, profile) = pair_docs();
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("a").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("dev", 2), &probe)));
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    let _ = run.finish_checked();
    assert_eq!(probe.with_prefix("p:"), vec!["p:prepare:a", "p:prepare:b", "p:arm", "p:start:0", "p:step:0", "p:now:0", "p:stop:Orderly", "p:cleanup",]);
}

#[test]
fn kc_10_link_descriptor_must_equal_the_registered_one() {
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let mut descriptor = support::test_link_descriptor();
    descriptor.kind = ns("test.other");
    let run = start_spec_run(&spec, &profile, output_assembly(&probe, None, Some(descriptor))).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Plan, .. } }));
    assert!(failure(&run.finish_checked()).starts_with("KC-10: MA-27a"));
}

#[test]
fn kc_10_both_ends_are_attached() {
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let mut run = start_spec_run(&spec, &profile, output_assembly(&probe, Some(100), None)).expect("entry creates a Run");
    run.advance_to(ezsdr_kernel::time::TimePoint::new(run.now().domain(), 250)).expect("advances");
    let manifest = run.finish_checked();
    assert!(probe.lines().iter().any(|line| line == "p:links:radio.rx:out"));
    assert!(probe.lines().iter().any(|line| line == "rec:links:rec.in:in"));
    assert!(probe.lines().iter().any(|line| line == "rec:block:100"));
    assert!(probe.lines().iter().any(|line| line == "rec:block:200"));
    assert_eq!(manifest.links[0].drops, Some(0));
}

/// A radio and three components on two Islands.
fn three_components() -> (serde_json::Value, serde_json::Value) {
    let mut components = serde_json::Map::new();
    for name in ["c1", "c2", "c3"] {
        let mut component = support::recorder_component(support::cf32());
        component.id = Ident::parse(name).unwrap();
        component.implementation.id = name.to_owned();
        components.insert(name.to_owned(), serde_json::to_value(component).unwrap());
    }
    let spec = serde_json::json!({
        "version": 1,
        "requirements": { "vocabularies": [{ "id": "test", "major": 1 }] },
        "resources": { "radio": { "kind": "test.device", "requires": { "test.count": { "kind": "eq", "value": 2 } } } },
        "graph": { "components": components }
    });
    let profile = serde_json::json!({
        "version": 1,
        "bindings": {
            "radio": { "module": { "id": "ezsdr.test.provider", "version": { "major": 1, "minor": 0, "patch": 0 } } },
            "exec": { "module": { "id": "ezsdr.test.executor", "version": { "major": 1, "minor": 0, "patch": 0 } } }
        },
        "authority": "radio",
        "placements": {
            "islands": [
                { "id": { "node": 0, "local": 0 }, "executor": "exec", "components": [
                    { "component": "c1", "memory_domain": { "node": 0, "local": 0 } },
                    { "component": "c2", "memory_domain": { "node": 0, "local": 0 } }
                ] },
                { "id": { "node": 0, "local": 1 }, "executor": "exec", "components": [
                    { "component": "c3", "memory_domain": { "node": 0, "local": 0 } }
                ] }
            ]
        }
    });
    (spec, profile)
}

#[test]
fn kc_11_an_island_gets_exactly_its_components() {
    let (spec, profile) = three_components();
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly = with_provider(assembly, "radio", "radio");
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe)));
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    let _ = run.finish_checked();
    assert!(probe.lines().iter().any(|line| line == "x:prepare:island_0:c1,c2"));
    assert!(probe.lines().iter().any(|line| line == "x:prepare:island_1:c3"));
}

#[test]
fn kc_12_a_prepare_failure_stops_the_loop_and_cleans_up_what_was_prepared() {
    let (spec, profile) = distinct_resource_docs(&["a", "b", "c"]);
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    for name in ["a", "b", "c"] {
        let mut inner = TestProvider::new(name, 2);
        if name == "b" {
            inner = inner.failing_at(support::FailAt::Prepare);
        }
        assembly.providers.insert(Ident::parse(name).unwrap(), Box::new(SteppedProvider::new(name, inner, &probe)));
    }
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    assert!(
        matches!(
            run.state(),
            RunState::CleanedUp {
                termination: Termination::Failed { stage: Stage::Prepare, ref reason }
            } if reason.starts_with("KC-12: fragment b: ")
        ),
        "{:?}",
        run.state()
    );
    let _ = run.finish_checked();
    let lines = probe.lines();
    assert!(!lines.iter().any(|line| line.starts_with("c:prepare:")));
    assert!(!lines.iter().any(|line| line == "c:stop:Abort" || line == "c:cleanup"));
    assert!(lines.iter().any(|line| line == "a:stop:Abort"));
    assert!(lines.iter().any(|line| line == "b:stop:Abort"));
    assert!(lines.iter().any(|line| line == "a:cleanup"));
    assert!(lines.iter().any(|line| line == "b:cleanup"));
}

#[test]
fn sb_4_a_provider_effective_map_with_a_non_ascii_key_is_recorded_and_the_manifest_reads_back() {
    // `test.zeta` is a key the node does not declare, so MA-12's narrowing check skips
    // it and the value reaches the Manifest's prepare report as a Provider reported it.
    let spec = spec_one();
    let profile = profile_one();
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    let non_ascii = Value::Map([("radio.\u{fc}".to_owned(), Scalar::Int(1))].into_iter().collect());
    assembly
        .providers
        .insert(Ident::parse("radio").expect("fixture name"), Box::new(SteppedProvider::new("radio", TestProvider::new("radio", 2).with_effective("test.zeta", non_ascii.clone()), &probe)));
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let manifest = run.finish_checked();
    assert!(manifest.hash.is_some());
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
    let report = &manifest.prepare.reports[&Ident::parse("radio").expect("fragment")];
    assert_eq!(report.effective[&Key::parse("test.zeta").expect("key")], non_ascii);
}

#[test]
fn sb_6_a_provider_effective_of_the_wrong_kind_for_an_undeclared_capability_is_refused_at_prepare() {
    // P1: `test.gain` has a `KeyDecl` (`Num`) but is in neither the bound node's
    // `capabilities` nor the resource's `requires`, so MA-12's narrowing and its
    // constraint re-match both skip it. A value a Provider *reports* is still a
    // value a key carries (SB-2, SB-6).
    let spec = spec_one();
    let profile = profile_one();
    let wrong = Value::from("loud");
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").expect("fixture name"), Box::new(TestProvider::new("radio", 2).with_effective("test.gain", wrong.clone())));
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Prepare, .. } }), "{:?}", run.state());
    assert!(run.effective().values().all(|effective| effective.get(&Key::parse("test.gain").unwrap()) != Some(&wrong)), "the wrong-kind value is not applied: {:?}", run.effective());
    let manifest = run.finish_checked();
    let reason = failure(&manifest);
    assert!(reason.contains("SB-6:") && reason.contains("test.gain") && reason.contains("Num") && reason.contains("Str"), "{reason}");
    assert!(reason.starts_with("KC-12: ") && reason.contains(": test.gain: SB-6: ") && reason.ends_with(": \"loud\""), "the value as the document writes it: {reason}");
    assert!(manifest.prepare.reports.values().all(|report| report.effective.get(&Key::parse("test.gain").unwrap()) != Some(&wrong)), "{:?}", manifest.prepare.reports);
}

#[test]
fn sb_6_an_executor_prepare_effective_of_the_wrong_kind_is_refused() {
    // P3: the loop that judges `effective` runs only over `spec.resources` with a
    // Provider, so every Executor's and Sink's report passed unchecked. `test.flag`
    // is `Bool` and `test.item0` is `Int` (`test.item`'s numbered declaration); the
    // latter's `Warn` default keeps SB-46's policy quiet, so only SB-6 refuses them.
    let (spec, profile) = executor_docs();
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly = with_provider(assembly, "radio", "radio");
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(ProbeExecutor::new("x", &probe).with_effective("test.flag", Value::from("not a bool")).with_coercion("test.item0", Value::from(3), Value::from("three"))),
    );
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Prepare, .. } }), "{:?}", run.state());
    let manifest = run.finish_checked();
    let reason = failure(&manifest);
    assert!(reason.contains("SB-6:") && reason.contains("test.flag") && reason.contains("test.item0"), "{reason}");
    assert!(reason.contains("Bool") && reason.contains("Int"), "{reason}");
    assert!(reason.contains("not a bool"), "{reason}");
    assert!(manifest.prepare.reports.is_empty(), "a failed prepare files no report: {:?}", manifest.prepare.reports);
}

#[test]
fn sb_6_a_wrong_kind_report_ends_the_run_with_the_sb_6_violation_not_a_check_panic() {
    // F1 at the Run level: the wrong-kind value was refused with a violation, but
    // `checks.run` still saw it and the check that reads `test.gain` as a scalar
    // panicked, so the Run ended KC-30 instead of naming SB-6.
    let spec = spec_one();
    let mut profile = profile_one();
    profile["environment"] = serde_json::json!({ "test.scalar": 1 });
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.checks.register(Arc::new(ScalarOnlyCheck::new(calls.clone())));
    let wrong = Value::Map([("\u{e9}".to_owned(), Scalar::Int(1))].into_iter().collect());
    assembly.providers.insert(Ident::parse("radio").expect("fixture name"), Box::new(TestProvider::new("radio", 2).with_effective("test.gain", wrong)));
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Prepare, .. } }), "{:?}", run.state());
    let manifest = run.finish_checked();
    let reason = failure(&manifest);
    assert!(reason.contains("SB-6:") && reason.contains("test.gain"), "{reason}");
    assert!(!reason.contains("panick"), "the check never read the refused report: {reason}");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0, "the refused report never reaches the check");
}

#[test]
fn sb_41_the_reports_follow_plan_order() {
    // SB-41, KC-12 (spec 20, KH-1): the fragments are prepared in dependency order — `b`
    // before `a` here, against Ident order — which the plan records; the reports are
    // filed under the fragment invoked (spec 27 §3).
    let (spec, mut profile) = distinct_resource_docs(&["a", "b"]);
    profile["environment"] = serde_json::json!({ "ezsdr.arm_order": [{ "before": "b", "after": "a" }] });
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    for name in ["a", "b"] {
        assembly = with_provider(assembly, name, name);
    }
    let manifest = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run").finish_checked();
    let order: Vec<_> = manifest.plan.as_ref().expect("planned").fragments.iter().map(|fragment| fragment.id.as_str()).filter(|id| ["a", "b"].contains(id)).collect();
    assert_eq!(order, ["b", "a"]);
    let keys: Vec<_> = manifest.prepare.reports.keys().map(Ident::as_str).collect();
    assert_eq!(keys, ["a", "b"]);
}

#[test]
fn kc_13_arm_and_start_follow_instance_order_cleanup_reverses_it() {
    let (spec, mut profile) = distinct_resource_docs(&["a", "b", "c"]);
    profile["environment"]["ezsdr.arm_order"] = serde_json::json!([{ "before": "a", "after": "b" }]);
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    for name in ["a", "b", "c"] {
        let inner = TestProvider::new(name, 2);
        assembly.providers.insert(Ident::parse(name).unwrap(), Box::new(SteppedProvider::new(name, inner, &probe)));
    }
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    let _ = run.finish_checked();
    let lines = probe.lines();
    let arms: Vec<_> = lines.iter().filter(|line| line.ends_with(":arm")).map(String::as_str).collect();
    let cleanups: Vec<_> = lines.iter().filter(|line| line.ends_with(":cleanup")).map(String::as_str).collect();
    assert_eq!(arms, ["a:arm", "b:arm", "c:arm"]);
    assert_eq!(cleanups, ["c:cleanup", "b:cleanup", "a:cleanup"]);
}

#[test]
fn rs_08_an_instance_of_two_names_stops_and_cleans_up_in_the_reverse_of_its_arming() {
    // `a` and `z` are one instance, `b` another between them by name (SB-39): with an edge or without, stop and cleanup
    // are the exact inverse of arming.
    for edges in [serde_json::json!([{ "before": "a", "after": "b" }]), serde_json::json!([])] {
        let (mut spec, mut profile) = distinct_resource_docs(&["a", "b", "z"]);
        spec["resources"]["z"] = serde_json::json!({ "kind": "test.line" });
        profile["bindings"]["z"]["selector"] = profile["bindings"]["a"]["selector"].clone();
        profile["environment"]["ezsdr.arm_order"] = edges.clone();
        let probe = Probe::new();
        let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
        for name in ["a", "b"] {
            let inner = TestProvider::new(name, 2);
            assembly.providers.insert(Ident::parse(name).unwrap(), Box::new(SteppedProvider::new(name, inner, &probe)));
        }
        let manifest = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run").finish_checked();
        let planned: Vec<_> = manifest.plan.as_ref().unwrap_or_else(|| panic!("{}", failure(&manifest))).fragments.iter().map(|fragment| fragment.id.as_str()).collect();
        assert_eq!(planned, ["a", "z", "b"], "{edges}");
        let lines = probe.lines();
        let order = |what: &str| lines.iter().filter_map(|line| line.strip_suffix(what)).map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(order(":arm"), ["a", "b"], "{edges}");
        assert_eq!(order(":stop:Orderly"), ["b", "a"], "{edges}");
        assert_eq!(order(":cleanup"), ["b", "a"], "{edges}");
    }
}

#[test]
fn rs_08_cleanup_reverses_a_dependency_chain() {
    // `a` after `c`, `b` after `a`: neither the names' order nor its reverse.
    let (spec, mut profile) = distinct_resource_docs(&["a", "b", "c"]);
    profile["environment"]["ezsdr.arm_order"] = serde_json::json!([{ "before": "c", "after": "a" }, { "before": "a", "after": "b" }]);
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    for name in ["a", "b", "c"] {
        let inner = TestProvider::new(name, 2);
        assembly.providers.insert(Ident::parse(name).unwrap(), Box::new(SteppedProvider::new(name, inner, &probe)));
    }
    let _ = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run").finish_checked();
    let lines = probe.lines();
    let order = |what: &str| lines.iter().filter_map(|line| line.strip_suffix(what)).map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(order(":arm"), ["c", "a", "b"]);
    assert_eq!(order(":stop:Orderly"), ["b", "a", "c"]);
    assert_eq!(order(":cleanup"), ["b", "a", "c"]);
}

#[test]
fn kc_15_t0_is_arm_end_plus_the_lead() {
    let spec = spec_one();
    let mut profile = profile_one();
    profile["environment"] = serde_json::json!({
        "ezsdr.time": { "class": "simulation", "start_lead_ns": 2000000 }
    });
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    assert_eq!(run.start_instant(), Some(ezsdr_kernel::time::TimePoint::new(run.now().domain(), 2_000_000)));
    assert!(probe.lines().iter().any(|line| line == "p:start:2000000"));
    let _ = run.finish_checked();
}

#[test]
fn kc_09_an_input_must_be_supplied_and_match_its_hash() {
    fn scheduled(ref_: &ezsdr_kernel::manifest::InputRef) -> serde_json::Value {
        let mut spec = spec_one();
        let target = serde_json::to_value(support::target("radio/tx")).unwrap();
        spec["schedule"] = serde_json::json!([{
            "at": { "clock": "radio", "offset_ticks": 0 },
            "action": { "kind": "tx_burst", "target": target, "waveform": ref_,
                "repeat": false, "late_policy": "send_asap_and_flag", "metadata": {} }
        }]);
        spec
    }
    let bytes = vec![0u8; 80];
    let valid = ezsdr_kernel::manifest::ingest_input(Ident::parse("waveform").unwrap(), ns("ezsdr.input"), format!("mem:{}", ezsdr_kernel::hash::ContentHash::of_bytes(&bytes)), &bytes);
    let run_case = |reference: ezsdr_kernel::manifest::InputRef, stored: Option<Vec<u8>>| {
        let mut assembly = with_provider(rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly, "radio", "radio");
        if let Some(stored) = stored {
            assembly.inputs.insert(reference.hash.clone(), stored);
        }
        start_spec_run(&scheduled(&reference), &profile_one(), assembly).expect("entry creates a Run")
    };
    let missing = run_case(valid.clone(), None);
    assert!(matches!(missing.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Plan, .. } }));
    assert!(failure(&missing.finish_checked()).starts_with("KC-9: "));

    let bad_bytes = run_case(valid.clone(), Some(vec![1u8; 80]));
    assert!(failure(&bad_bytes.finish_checked()).starts_with("KC-9: "));

    let mut bad_size_ref = valid.clone();
    bad_size_ref.size_bytes = 81;
    let bad_size = run_case(bad_size_ref, Some(bytes.clone()));
    assert!(failure(&bad_size.finish_checked()).starts_with("KC-9: "));

    let mut bad_uri_ref = valid.clone();
    bad_uri_ref.uri = "http://x".to_owned();
    let bad_uri = run_case(bad_uri_ref, Some(bytes.clone()));
    assert!(failure(&bad_uri.finish_checked()).starts_with("KC-9: "));

    let good = run_case(valid.clone(), Some(bytes));
    let manifest = good.finish_checked();
    assert!(!matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Plan, .. }));
    assert!(manifest.inputs.contains(&valid));
}

#[test]
fn kc_14_an_arm_failure_is_failed_arm() {
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2).failing_at(support::FailAt::Arm), &probe)));
    let run = start_spec_run(&spec_one(), &profile_one(), assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Arm, .. } }));
    let manifest = run.finish_checked();
    assert!(manifest.termination.undelivered.is_empty(), "RS-16: a Run that failed at arm admitted no batch; {:?}", manifest.termination.undelivered);
    assert!(probe.lines().iter().any(|line| line == "p:stop:Abort"));
    assert!(probe.lines().iter().any(|line| line == "p:cleanup"));
}

#[test]
fn kc_18_a_start_failure_is_failed_arm() {
    // #103: an admitted batch is not dispatched when an instance fails to start, and
    // `Running` is never recorded. The Provider's own `start` fails, so this is not an
    // earlier refusal.
    let mut spec = spec_one();
    add_schedule(
        &mut spec,
        "radio",
        0,
        serde_json::json!({
            "kind": "update_parameter",
            "target": serde_json::to_value(support::target("radio")).unwrap(),
            "key": "test.gain",
            "value": 3.0
        }),
    );
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly
        .providers
        .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2).failing_at(support::FailAt::Start), &probe).declaring("radio/rx", 1, 1)));
    let run = start_spec_run(&spec, &profile_one(), assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Arm, .. } }));
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()].get(&Key::parse("test.gain").unwrap()), None);
    assert!(probe.lines().iter().any(|line| line.starts_with("p:start:")), "{:?}", probe.lines());
    assert!(!probe.lines().iter().any(|line| line.starts_with("p:action:") || line.starts_with("p:update:")), "{:?}", probe.lines());
    let manifest = run.finish_checked();
    assert!(failure(&manifest).starts_with("KC-30: radio: "), "{}", failure(&manifest));
    assert!(!manifest.run.transitions.iter().any(|row| matches!(row.state, RunState::Running {})));
    assert_eq!(manifest.termination.undelivered, vec![ActionId(1)], "KC-18, RS-16: the admitted batch is not recorded as undelivered");
}

#[test]
fn ma_05a_a_module_keeps_its_handles_after_prepare() {
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).emitting("test.custom", ezsdr_kernel::event::Severity::Info, 50).with_wakeups(&[50])),
    );
    let mut run = start_spec_run(&spec_one(), &profile_one(), assembly).expect("entry creates a Run");
    let root = run.now().domain();
    run.advance_to(ezsdr_kernel::time::TimePoint::new(root, 60)).expect("advances");
    let manifest = run.finish_checked();
    assert!(
        manifest.events.delivered.iter().any(|event| { event.kind == ezsdr_kernel::event::EventKind::parse("test.custom").unwrap() && event.time == ezsdr_kernel::time::TimePoint::new(root, 50) })
    );
    assert!(manifest.termination.undelivered.is_empty(), "RS-16: a Run with no schedule lists nothing; {:?}", manifest.termination.undelivered);
    assert!(probe.lines().iter().any(|line| line == "p:step:50"));
    assert!(probe.lines().iter().any(|line| line == "p:now:50"));
}

#[test]
fn kc_16_a_spec_time_resolves_on_the_target_stream() {
    let mut spec = spec_one();
    let (bytes, reference) = input_ref();
    add_schedule(&mut spec, "radio", 10, tx_template("radio/tx", &reference, "send_asap_and_flag"));
    let probe = Probe::new();
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let provider = SteppedProvider::new("p", TestProvider::new("dev", 2), &probe).declaring("dev/rx", 50, 1).declaring("dev/tx", 20, 1).registering_at_arm("dev/tx");
    let mut assembly = rig.assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));
    assembly.inputs.insert(reference.hash.clone(), bytes);
    let mut run = start_spec_run(&spec, &profile_one(), assembly).expect("entry creates a Run");
    let _ = run.run_until_end(ezsdr_kernel::time::TimePoint::new(rig.root, 1_000));
    let manifest = run.finish_checked();
    assert!(probe.lines().iter().any(|line| line == "p:burst_at:10"));
    assert!(!matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Arm, .. }));
}

#[test]
fn kc_16_a_spec_time_names_its_sample_when_the_ratio_is_no_whole_number() {
    // SB-16 rounds the root instant down and SC-23a advances it to the next sample: together they give back the sample the Spec
    // named. Rounding up twice gave the next one. 5/4 is a 1024 MS/s stream on a 1280 MHz root, 3125/384 a 122.88 MS/s one on 1 GHz.
    for (num, den) in [(5, 4), (3125, 384), (1000, 3)] {
        for offset in [0, 1, 2, 3, 7, 1_001] {
            let mut spec = spec_one();
            let (bytes, reference) = input_ref();
            add_schedule(&mut spec, "radio", offset, tx_template("radio/tx", &reference, "send_asap_and_flag"));
            let probe = Probe::new();
            let rig = rig(Pacing::FreeRunning);
            let provider = SteppedProvider::new("p", TestProvider::new("dev", 2), &probe).declaring("dev/tx", num, den).registering_at_arm("dev/tx");
            let mut assembly = rig.assembly;
            assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));
            assembly.inputs.insert(reference.hash.clone(), bytes);
            let mut run = start_spec_run(&spec, &profile_one(), assembly).expect("entry creates a Run");
            let _ = run.run_until_end(ezsdr_kernel::time::TimePoint::new(rig.root, 1_000_000));
            let _ = run.finish_checked();
            let booked: Vec<String> = probe.lines().into_iter().filter(|line| line.starts_with("p:burst_at:")).collect();
            assert_eq!(booked, [format!("p:burst_at:{offset}")], "ratio {num}/{den}");
        }
    }
}

/// The estimate the twin tests register by (TM-13d).
fn estimate() -> ezsdr_kernel::time::ClockEstimate {
    ezsdr_kernel::time::ClockEstimate { uncertainty_ticks: Some(7), drift_uncertainty_ppb: None }
}

/// The estimate a transmit twin registers by: no bound known, `{}` (TM-13d); admission must not depend on a bound.
fn tx_estimate() -> ezsdr_kernel::time::ClockEstimate {
    ezsdr_kernel::time::ClockEstimate::default()
}

/// The latest record of `stream`, found by its path.
fn record_of(clocks: &ClockRegistry, stream: &str) -> ezsdr_kernel::time::SampleClockRecord {
    let stream = ezsdr_kernel::id::ResourceId::parse(stream).unwrap();
    clocks.sample_clock_records().into_iter().rev().find(|record| record.stream() == Some(&stream)).expect("the stream has a record")
}

/// A Spec Run whose `dev/tx` clock (50 root ticks per sample, registered at arm 5 000 after now, by estimate or plainly) a schedule entry at offset 1 000 targets: the lines the Provider
/// recorded about what it was handed, the registry, the root and T0.
fn estimated_schedule_run(estimate: Option<ezsdr_kernel::time::ClockEstimate>) -> (Vec<String>, Arc<ClockRegistry>, ClockDomainId, Option<i64>) {
    let mut spec = spec_one();
    let (bytes, reference) = input_ref();
    add_schedule(&mut spec, "radio", 1_000, tx_template("radio/tx", &reference, "send_asap_and_flag"));
    let probe = Probe::new();
    let rig = rig(Pacing::FreeRunning);
    let mut provider = SteppedProvider::new("p", TestProvider::new("dev", 2), &probe).declaring("dev/tx", 50, 1).with_arm_origin_after(5_000);
    provider = match estimate {
        Some(estimate) => provider.registering_estimated_at_arm("dev/tx", estimate),
        None => provider.registering_at_arm("dev/tx"),
    };
    let (clocks, root) = (rig.clocks.clone(), rig.root);
    let mut assembly = rig.assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));
    assembly.inputs.insert(reference.hash.clone(), bytes);
    let mut run = start_spec_run(&spec, &profile_one(), assembly).expect("entry creates a Run");
    let t0 = run.start_instant().map(|t| t.ticks_in(root).unwrap());
    let _ = run.run_until_end(TimePoint::new(root, 100_000));
    let _ = run.finish_checked();
    let lines = probe.lines().into_iter().filter(|line| line.starts_with("p:action:TxBurst") || line.starts_with("p:burst_") || line.starts_with("burst_domain:")).collect();
    (lines, clocks, root, t0)
}

#[test]
fn kc_16_a_schedule_entry_on_an_estimated_clock_resolves_on_the_primary_root() {
    // (a) The entry is 1 000 samples after T0 = 0, on a clock whose origin is 5 000: sample 900 of that clock, 50 000 root ticks after T0 (KC-16).
    let (lines, clocks, root, t0) = estimated_schedule_run(Some(tx_estimate()));
    let tx = record_of(&clocks, "dev/tx");
    assert_eq!(t0, Some(0), "(a) premise: T0 is 0");
    assert_eq!(tx.estimate, Some(tx_estimate()), "(a) premise: the clock is an estimate with no bound");
    assert_eq!(tx.origin, TimePoint::new(root, 5_000), "(a) premise: the clock begins after T0");
    let arrived: Vec<_> = lines.iter().filter(|line| line.starts_with("p:action:TxBurst:dev/tx@")).collect();
    assert_eq!(arrived.len(), 1, "(a) one burst reaches the Provider: {lines:?}");
    let until: i64 = arrived[0].rsplit('@').next().unwrap().parse().unwrap();
    assert!(until < 50_000, "(a) a timed entry is dispatched at start, before its instant: {until}");
    assert!(lines.contains(&format!("burst_domain:p:{}", tx.domain)), "(a) the burst's time is on the transmit clock: {lines:?}");
    assert!(lines.contains(&"p:burst_at:900".to_owned()), "(a) sample 900 of the clock: {lines:?}");
    assert!(lines.contains(&"p:burst_untimed:false".to_owned()) && lines.contains(&"p:burst_requested:false".to_owned()), "(a) {lines:?}");
    let back = clocks.conversion(tx.domain, root).unwrap().try_exact(TimePoint::new(tx.domain, 900));
    assert_eq!(back.map(|t| t.ticks_in(root).unwrap()).ok(), Some(50_000), "(a) the instant on the root is T0 + 1 000 * 50");
    let (twin, ..) = estimated_schedule_run(None);
    assert_eq!(lines, twin, "(a) the plain twin is handed the same");
    // (b) A stop 1 000 samples after T0, with the clock registered at start 5 000 after T0: the Run ends at the root's 50 000, which is sample 900 of the clock.
    for estimate in [Some(estimate()), None] {
        let mut spec = spec_one();
        add_schedule(&mut spec, "radio", 1_000, serde_json::json!({ "kind": "stop", "target": null }));
        let rig = rig(Pacing::FreeRunning);
        let (clocks, root) = (rig.clocks.clone(), rig.root);
        let mut provider = SteppedProvider::new("p", TestProvider::new("dev", 2), &Probe::new()).declaring("dev/rx", 50, 1);
        provider = match estimate {
            Some(estimate) => provider.registering_estimated_at_start("dev/rx", 5_000, estimate),
            None => provider.registering_at_start("dev/rx", 5_000),
        };
        let mut assembly = rig.assembly;
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));
        let mut run = start_spec_run(&spec, &profile_one(), assembly).expect("entry creates a Run");
        let _ = run.run_until_end(TimePoint::new(root, 100_000));
        let manifest = run.finish_checked();
        let rx = record_of(&clocks, "dev/rx");
        assert_eq!(rx.estimate, estimate, "(b) premise: {estimate:?}");
        assert_eq!(rx.origin, TimePoint::new(root, 5_000), "(b) premise: the origin is T0 + 5 000");
        let at = manifest.termination.at;
        assert_eq!(at.map(|at| at.ticks_in(root).unwrap()), Some(50_000), "(b) {estimate:?}");
        let sample = at.and_then(|at| clocks.conversion(root, rx.domain).ok()?.try_exact(at).ok()).map(|t| t.ticks_in(rx.domain).unwrap());
        assert_eq!(sample, Some(900), "(b) {estimate:?}");
    }
}

/// A Session on `radio`, whose Provider (lead 2 000 000) registers `radio/<stream>` (`ratio` root ticks per sample) at arm, 5 000 000 after now, by estimate or plainly.
struct SessionRun {
    run: ezsdr_kernel::coordinator::RunHandle,
    clocks: Arc<ClockRegistry>,
    root: ClockDomainId,
    manual: Arc<ManualTimeAuthority>,
    probe: Probe,
}

fn session_on_clock(stream: &str, ratio: u64, estimate: Option<ezsdr_kernel::time::ClockEstimate>, docs: Option<serde_json::Value>) -> SessionRun {
    let probe = Probe::new();
    let Rig { clocks, root, manual, mut assembly, .. } = rig(Pacing::FreeRunning);
    let path = format!("radio/{stream}");
    let mut provider = SteppedProvider::new("p", TestProvider::new("radio", 2).with_min_command_lead(Duration::new(ClockDomainId::HOST_MONOTONIC, 2_000_000)), &probe)
        .declaring(&path, ratio, 1)
        .with_arm_origin_after(5_000_000);
    provider = match estimate {
        Some(estimate) => provider.registering_estimated_at_arm(&path, estimate),
        None => provider.registering_at_arm(&path),
    };
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));
    assembly.registry = run_registry_classed();
    let profile = match docs {
        Some(profile) => {
            assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe)));
            assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
            profile
        }
        None => profile_one(),
    };
    let run = connect(&profile, &Default::default(), assembly).expect("valid Session entry");
    SessionRun { run, clocks, root, manual, probe }
}

/// The instant the Kernel chose for an admitted verb (RS-19): `Ok(None)` for an `at` that was kept, `Err` for a refusal. No coercion and no warning stands for it.
fn admitted_at(outcome: &Outcome) -> Result<Option<i64>, String> {
    match outcome {
        Outcome::Admitted { at, coercions, warnings, .. } => {
            assert!(coercions.is_empty() && warnings.is_empty(), "{outcome:?}");
            Ok(at.map(|at| at.ticks_in(at.domain()).unwrap()))
        }
        other => Err(format!("{other:?}")),
    }
}

fn verb(run: &mut ezsdr_kernel::coordinator::RunHandle, verb: &str, target: Target, at: Option<TimePoint>, bytes: Option<&[u8]>) -> Outcome {
    let params = if verb == "capture" { BTreeMap::from([(Key::parse("test.capture").unwrap(), Value::from(true))]) } else { BTreeMap::new() };
    run.submit(SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse(verb).unwrap(), target, at, params }, bytes).unwrap().outcome
}

/// One `start_repeat` to a 64-root-tick transmit clock (origin 5 000 000) at `at`: what it was admitted as, and the lines the Provider recorded about the burst.
fn burst_case(estimate: Option<ezsdr_kernel::time::ClockEstimate>, at: Option<i64>) -> (Result<Option<i64>, String>, Vec<String>, ClockDomainId) {
    let mut s = session_on_clock("tx", 64, estimate, None);
    let at = at.map(|ticks| TimePoint::new(s.root, ticks));
    let outcome = verb(&mut s.run, "start_repeat", support::target("radio/tx"), at, Some(&[0u8; 80]));
    let _ = s.run.finish_checked();
    let lines = s
        .probe
        .lines()
        .into_iter()
        .filter(|line| line.starts_with("p:burst_at:") || line.starts_with("p:burst_untimed:") || line.starts_with("p:burst_requested:") || line.starts_with("burst_domain:"))
        .collect();
    let tx = record_of(&s.clocks, "radio/tx");
    assert_eq!(tx.estimate, estimate, "premise: the transmit clock is recorded as registered");
    (admitted_at(&outcome), lines, tx.domain)
}

#[test]
fn kc_24_a_burst_with_and_without_at_lands_on_an_estimated_transmit_clock() {
    // The clock begins at 5 000 000 and ticks every 64 root ticks; the lead is 2 000 000. A timed burst is never refused for being before now + lead (admission asks only the Module's
    // RejectAtPlan, KC-24 step 7), nor for a negative index.
    // (at, the outcome's `at` on the transmit clock, index, untimed, requested)
    type Case = (&'static str, Option<i64>, Option<i64>, i64, bool, bool);
    let cases: [Case; 7] = [
        ("(a) no at", None, Some(0), 0, true, false),
        ("(b) on a tick", Some(5_000_640), None, 10, false, false),
        ("(c) between ticks", Some(5_000_643), None, 11, false, true),
        ("(d) before the origin", Some(4_999_936), None, -1, false, false),
        ("(e) before now + lead, inexact", Some(1_999_999), None, -46_875, false, true),
        ("(f) exactly now + lead", Some(2_000_000), None, -46_875, false, false),
        ("(g) after now + lead, inexact", Some(2_000_001), None, -46_874, false, true),
    ];
    for (name, at, coerced, index, untimed, requested) in cases {
        let mut seen = Vec::new();
        for estimate in [Some(tx_estimate()), None] {
            let (outcome, lines, tx) = burst_case(estimate, at);
            let expect = vec![format!("p:burst_at:{index}"), format!("p:burst_untimed:{untimed}"), format!("p:burst_requested:{requested}")];
            let mut got: Vec<String> = lines.iter().filter(|line| !line.starts_with("burst_domain:")).cloned().collect();
            got.sort();
            let mut want = expect.clone();
            want.sort();
            assert_eq!(outcome, Ok(coerced), "{name} {estimate:?}: admitted as");
            assert_eq!(got, want, "{name} {estimate:?}: what the Provider was handed");
            assert!(lines.contains(&format!("burst_domain:p:{tx}")), "{name} {estimate:?}: the burst is on the transmit clock {lines:?}");
            seen.push(lines);
        }
        assert_eq!(seen[0], seen[1], "{name}: the estimate and its plain twin see the same lines");
    }
}

/// A Session `radio/rx` clock (50 per sample, origin 5 000 000), ended at root 6 000 000 and replaced by a declared one registered at 7 000 000 (by estimate when `estimate` is `Some`).
fn replace_rx(s: &SessionRun, estimate: Option<ezsdr_kernel::time::ClockEstimate>, origin: i64) -> ClockDomainId {
    let rx = record_of(&s.clocks, "radio/rx");
    s.clocks.end(rx.domain, TimePoint::new(s.root, 6_000_000)).expect("the clock ends");
    let handle = s.clocks.declare_sample_clock(ezsdr_kernel::id::ResourceId::parse("radio/rx").unwrap(), s.root, Rational::new(50, 1).unwrap()).expect("a second clock of the stream");
    match estimate {
        Some(estimate) => s.clocks.register_estimated_sample_clock(&handle, origin, estimate),
        None => s.clocks.register_sample_clock(&handle, origin),
    }
    .expect("registered")
}

#[test]
fn rs_19_an_action_without_at_waits_for_the_latest_span_origin() {
    for estimate in [Some(estimate()), None] {
        let mut s = session_on_clock("rx", 50, estimate, None);
        let before = verb(&mut s.run, "sweep", support::target("radio/rx"), None, None);
        assert_eq!(admitted_at(&before), Ok(Some(5_000_000)), "{estimate:?}: while the first clock runs");
        replace_rx(&s, estimate, 7_000_000);
        assert_eq!(record_of(&s.clocks, "radio/rx").origin, TimePoint::new(s.root, 7_000_000), "{estimate:?}: premise: the latest record is the second");
        let after = verb(&mut s.run, "sweep", support::target("radio/rx"), None, None);
        assert_eq!(admitted_at(&after), Ok(Some(7_000_000)), "{estimate:?}: after the second clock is registered: max(now + lead, origin)");
        let _ = s.run.finish_checked();
    }
}

#[test]
fn rs_19_a_restart_window_without_a_running_clock() {
    for estimate in [Some(estimate()), None] {
        let (_, mut profile) = output_docs();
        profile["bindings"]["rec"]["feed"] = serde_json::json!({ "port": { "component": "radio", "port": "rx" }, "policy": "drop_oldest", "capacity": 4 });
        let mut s = session_on_clock("rx", 50, estimate, Some(profile));
        let first = verb(&mut s.run, "sweep", support::target("radio/rx"), None, None);
        assert_eq!(admitted_at(&first), Ok(Some(5_000_000)), "{estimate:?} (1): the origin term is in force");
        // The Provider ended the first clock and declared the next, which is not registered yet.
        let rx = record_of(&s.clocks, "radio/rx");
        s.clocks.end(rx.domain, TimePoint::new(s.root, 6_000_000)).expect("the clock ends");
        s.clocks.declare_sample_clock(rx.stream().unwrap().clone(), s.root, Rational::new(50, 1).unwrap()).expect("a second clock of the stream");
        s.manual.advance_to(TimePoint::new(s.root, 6_500_000)).unwrap();
        let running = s.clocks.sample_clock_records().iter().filter(|r| r.stream() == rx.stream() && r.ended_at.is_none()).count();
        assert_eq!(running, 0, "{estimate:?} premise: the registry holds no running clock of the stream");
        let sweep = verb(&mut s.run, "sweep", support::target("radio/rx"), None, None);
        assert_eq!(admitted_at(&sweep), Ok(Some(8_500_000)), "{estimate:?} (3): now + lead, with no origin term");
        let capture = verb(&mut s.run, "capture", Target::Output { output: Ident::parse("rec").unwrap() }, None, None);
        assert_eq!(admitted_at(&capture), Ok(Some(6_500_000)), "{estimate:?} (4): an Output's target is now");
        let _ = s.run.finish_checked();
        let lines = s.probe.lines();
        assert!(lines.iter().any(|line| line == "rec:action:output rec"), "{estimate:?} (4): the capture reaches the Output: {lines:?}");
        assert!(!lines.iter().any(|line| line.starts_with("p:action:UpdateParameter")), "{estimate:?} (4): and not the Provider: {lines:?}");
    }
}

/// X: a `radio/rx` clock (50 per sample, origin 0, registered at arm, by estimate or plainly) the test ends at root 1 000; Y: the same stream's next clock, registered at 1 500. Their ids.
fn end_x_register_y(clocks: &ClockRegistry, root: ClockDomainId, estimate: Option<ezsdr_kernel::time::ClockEstimate>) -> (ClockDomainId, ClockDomainId) {
    let x = record_of(clocks, "radio/rx");
    clocks.end(x.domain, TimePoint::new(root, 1_000)).expect("X ends");
    let handle = clocks.declare_sample_clock(x.stream().unwrap().clone(), root, Rational::new(50, 1).unwrap()).expect("a second clock of the stream");
    let y = match estimate {
        Some(estimate) => clocks.register_estimated_sample_clock(&handle, 1_500, estimate),
        None => clocks.register_sample_clock(&handle, 1_500),
    }
    .expect("Y registers");
    (x.domain, y)
}

fn two_span_provider(probe: &Probe, estimate: Option<ezsdr_kernel::time::ClockEstimate>) -> SteppedProvider {
    let provider = SteppedProvider::new("p", TestProvider::new("radio", 2), probe).declaring("radio/rx", 50, 1);
    match estimate {
        Some(estimate) => provider.registering_estimated_at_arm("radio/rx", estimate),
        None => provider.registering_at_arm("radio/rx"),
    }
}

#[test]
fn rs_30_a_mark_in_a_later_span_marks_only_the_capture_that_holds_it() {
    // With N = 1 the second event is omitted: B says `more`, and C gets its one mark all the same.
    for (estimate, n) in [(Some(estimate()), 1_000), (None, 1_000), (Some(estimate()), 1), (None, 1)] {
        let (mut spec, profile) = output_docs();
        spec["policies"] = serde_json::json!({ "failure": { "test.custom": "mark_artifact" } });
        let probe = Probe::new();
        let rig = rig(Pacing::FreeRunning);
        let (clocks, root) = (rig.clocks.clone(), rig.root);
        let mut assembly = rig.assembly;
        let marks = vec![Emission::new("test.custom", ezsdr_kernel::event::Severity::Warning).at_time(1_000), Emission::new("test.custom", ezsdr_kernel::event::Severity::Warning).at_time(1_600)];
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(two_span_provider(&probe, estimate).with_wakeups(&[1_600]).emitting_sequence(1_600, marks)));
        // Clock 0 is X, clock 1 is Y, in the order the registry declared them.
        assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).returning_clock_maps(&[&[(0, 0, 20)], &[(0, 10, 20), (1, 0, 10)], &[(1, 0, 10)]])));
        assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
        let mut run = start_spec_run(&spec, &support::with_events_bound(profile, n), assembly).unwrap();
        let (x, y) = end_x_register_y(&clocks, root, estimate);
        assert_eq!((record_of(&clocks, "radio/rx").domain, clocks.sample_clock_record(x).map(|r| r.ended_at.is_some())), (y, Some(true)), "{estimate:?} premise: X ended, Y is the latest");
        let _ = run.advance_to(TimePoint::new(root, 1_600));
        let manifest = run.finish_checked();
        let artifacts = &manifest.artifacts[&Ident::parse("rec").unwrap()];
        assert_eq!(artifacts.len(), 3, "{estimate:?}: {artifacts:?}");
        let marks_of = |index: usize| -> Vec<i64> {
            let mut ticks: Vec<i64> = artifacts[index].marks.iter().map(|mark| mark.time.ticks_in(root).unwrap()).collect();
            ticks.sort();
            ticks
        };
        assert_eq!(marks_of(0), Vec::<i64>::new(), "{estimate:?} A: X's end is exclusive");
        assert_eq!(marks_of(1), if n == 1 { vec![1_000] } else { vec![1_000, 1_600] }, "{estimate:?} B: it holds both");
        assert_eq!(artifacts[1].marks.iter().map(|mark| mark.more).collect::<Vec<_>>(), if n == 1 { vec![true] } else { vec![false, false] }, "{estimate:?} B");
        assert!(!artifacts[2].marks[0].more, "{estimate:?} C holds one");
        assert_eq!(marks_of(2), vec![1_600], "{estimate:?} C: Y only");
    }
}

#[test]
fn kc_29_advance_to_an_instant_of_a_span_clock() {
    for estimate in [Some(estimate()), None] {
        let probe = Probe::new();
        let rig = rig(Pacing::FreeRunning);
        let (clocks, root) = (rig.clocks.clone(), rig.root);
        let mut assembly = rig.assembly;
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(two_span_provider(&probe, estimate)));
        let mut run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
        let (x, y) = end_x_register_y(&clocks, root, estimate);
        let into_y = run.advance_to(TimePoint::new(y, 10));
        assert!(matches!(into_y, Ok(())), "{estimate:?}: an instant of the second clock: {into_y:?}");
        assert_eq!(run.now(), TimePoint::new(root, 2_000), "{estimate:?}: Y:10 is root 2 000");
        let past_x = run.advance_to(TimePoint::new(x, 50));
        assert!(matches!(past_x, Ok(())), "{estimate:?}: an instant of X beyond its end: {past_x:?}");
        assert_eq!(run.now(), TimePoint::new(root, 2_500), "{estimate:?}: X:50 is root 2 500");
        let _ = run.finish_checked();
    }
}

/// A port owner naming `radio`'s out port `name` (TM-13a): the clock a component declares.
fn radio_port(name: &str) -> ezsdr_kernel::contract::PortRef {
    ezsdr_kernel::contract::PortRef { component: Ident::parse("radio").unwrap(), port: Ident::parse(name).unwrap() }
}

#[test]
fn kc_16_a_spec_time_ignores_component_clocks() {
    // A schedule entry with no exact target reaches the "all stream clocks agree" branch.
    let run_case = |streams: &[(&str, u64)], port_ratio: u64| {
        let mut spec = spec_one();
        add_schedule(&mut spec, "radio", 1, serde_json::json!({ "kind": "stop", "target": null }));
        let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
        rig.clocks.declare_port_clock(radio_port("out"), rig.root, ezsdr_kernel::time::Rational::new(port_ratio, 1).unwrap()).expect("a port clock is declared");
        let mut provider = SteppedProvider::new("p", TestProvider::new("dev", 2), &Probe::new());
        for (stream, ratio) in streams {
            provider = provider.declaring(stream, *ratio, 1);
        }
        let mut assembly = rig.assembly;
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));
        let mut run = start_spec_run(&spec, &profile_one(), assembly).expect("entry creates a Run");
        let _ = run.run_until_end(ezsdr_kernel::time::TimePoint::new(rig.root, 1_000));
        let manifest = run.finish_checked();
        match &manifest.termination.reason {
            Termination::Failed { stage: Stage::Arm, reason } => Err(reason.clone()),
            _ => Ok(manifest.termination.at.map(|at| at.ticks_in(rig.root).unwrap())),
        }
    };
    // The stream's ratio decides (offset 1 is 50 root ticks after T0 = 0); a port clock of another ratio neither makes it ambiguous nor moves it.
    assert_eq!(run_case(&[("dev/rx", 50)], 20), Ok(Some(50)));
    // A resource that has only a port clock has no stream clock.
    let why = run_case(&[], 20).expect_err("the entry is refused at arm");
    assert!(why.starts_with("KC-16: entry 0: radio has no stream clock"), "{why}");
}

#[test]
fn kc_16_an_ambiguous_spec_time_is_refused() {
    let mut spec = spec_one();
    add_schedule(&mut spec, "radio", 1, serde_json::json!({ "kind": "stop", "target": null }));
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let mut assembly = rig.assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("dev", 2), &Probe::new()).declaring("dev/rx", 50, 1).declaring("dev/tx", 20, 1)));
    let run = start_spec_run(&spec, &profile_one(), assembly).expect("entry creates a Run");
    let manifest = run.finish_checked();
    assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Arm, .. }));
    assert!(failure(&manifest).starts_with("KC-16: entry 0: ambiguous"));
}

#[test]
fn kc_16_off_root_negative_and_overflowing_times_are_refused() {
    let run_case = |offset: i64, ratio: u64, other_root: bool| {
        let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
        let mut assembly = rig.assembly;
        let sample_root = if other_root {
            let other = rig.clocks.allocate_id().unwrap();
            rig.clocks
                .register(ezsdr_kernel::time::ClockDomain::root(
                    other,
                    ezsdr_kernel::time::Rational::new(1_000_000_000, 1).unwrap(),
                    ezsdr_kernel::time::EpochRef::Arbitrary { set_by: "test.other".to_owned() },
                ))
                .unwrap();
            other
        } else {
            rig.root
        };
        let root_ticks = if other_root { 1 } else { ratio };
        assembly.providers.insert(
            Ident::parse("radio").unwrap(),
            Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &Probe::new()).declaring_on("radio/rx", sample_root, root_ticks, 1).registering_at_arm("radio/rx")),
        );
        let mut spec = spec_one();
        add_schedule(&mut spec, "radio", offset, serde_json::json!({ "kind": "stop", "target": null }));
        let run = start_spec_run(&spec, &profile_one(), assembly).unwrap();
        let manifest = run.finish_checked();
        (manifest, rig.root)
    };
    let (off_root, _) = run_case(1, 1, true);
    assert!(failure(&off_root).contains("not on the primary root"));
    let (negative, _) = run_case(-1, 1, false);
    assert!(failure(&negative).contains("negative offset"));
    let (overflow, _) = run_case(i64::MAX, 2, false);
    assert!(failure(&overflow).contains("overflow"));
}

#[test]
fn kc_17_a_scheduled_stop_ends_the_run_at_its_instant() {
    let mut spec = spec_one();
    add_schedule(&mut spec, "radio", 100, serde_json::json!({ "kind": "stop", "target": null }));
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let mut assembly = rig.assembly;
    assembly
        .providers
        .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &Probe::new()).declaring("radio/rx", 10, 1).registering_at_arm("radio/rx")));
    let mut run = start_spec_run(&spec, &profile_one(), assembly).unwrap();
    let _ = run.run_until_end(ezsdr_kernel::time::TimePoint::new(rig.root, 2_000));
    let manifest = run.finish_checked();
    assert_eq!(manifest.termination.reason, Termination::Completed {});
    assert_eq!(manifest.termination.at, Some(ezsdr_kernel::time::TimePoint::new(rig.root, 1_000)));
}

#[test]
fn kc_19_a_reject_at_plan_burst_with_a_short_lead_is_refused() {
    let mut spec = spec_one();
    let (bytes, reference) = input_ref();
    add_schedule(&mut spec, "radio", 1_000_000, tx_template("radio/tx", &reference, "reject_at_plan"));
    let probe = Probe::new();
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let mut assembly = rig.assembly;
    assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(
            SteppedProvider::new("p", TestProvider::new("radio", 2).with_min_command_lead(ezsdr_kernel::time::Duration::new(ClockDomainId::HOST_MONOTONIC, 5_000_000)), &probe)
                .declaring("radio/tx", 1, 1)
                .registering_at_arm("radio/tx"),
        ),
    );
    assembly.inputs.insert(reference.hash.clone(), bytes);
    let run = start_spec_run(&spec, &profile_one(), assembly).unwrap();
    let manifest = run.finish_checked();
    assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Arm, .. }));
    assert!(failure(&manifest).starts_with("KC-19: SC-27"));
}

#[test]
fn kc_20_virtual_time_advances_only_through_next_wakeup() {
    let probe = Probe::new();
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let mut assembly = rig.assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).with_wakeups(&[10, 20, 30])));
    let mut run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
    let _ = run.run_until_end(ezsdr_kernel::time::TimePoint::new(rig.root, 1_000));
    let _ = run.finish_checked();
    assert_eq!(probe.with_prefix("p:step:"), vec!["p:step:0", "p:step:10", "p:step:20", "p:step:30"]);
}

#[test]
fn kc_22_a_same_instant_wakeup_loop_is_step_livelock() {
    let probe = Probe::new();
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let mut assembly = rig.assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).rescheduling_forever()));
    let mut run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
    let _ = run.run_until_end(ezsdr_kernel::time::TimePoint::new(rig.root, 10));
    let manifest = run.finish_checked();
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: ezsdr_kernel::run::StopCause::Policy { .. } }));
    assert!(manifest.events.delivered.iter().any(|event| event.kind.as_str() == "ezsdr.STEP_LIVELOCK"
        && event.source == EventSource::Kernel {}
        && event.payload == serde_json::json!({ "rounds": ezsdr_kernel::module_api::STEP_ROUND_CAP })));
    assert!(manifest.run.transitions.iter().any(|t| matches!(t.state, RunState::Stopping { mode: ezsdr_kernel::run::CleanupMode::Abort })));
}

#[test]
fn kc_22_a_downgraded_livelock_still_ends_the_run() {
    let mut spec = spec_one();
    spec["policies"] = serde_json::json!({ "failure": { "ezsdr.STEP_LIVELOCK": "continue" } });
    let probe = Probe::new();
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let mut assembly = rig.assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).rescheduling_forever()));
    let mut run = start_spec_run(&spec, &profile_one(), assembly).unwrap();
    let _ = run.run_until_end(ezsdr_kernel::time::TimePoint::new(rig.root, 10));
    let manifest = run.finish_checked();
    assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Run, .. }));
    assert!(failure(&manifest).starts_with("KC-22"));
    assert!(manifest.run.transitions.iter().any(|t| matches!(t.state, RunState::Stopping { mode: ezsdr_kernel::run::CleanupMode::Abort })));
}

#[test]
fn kc_23_targets_are_rewritten_through_matched() {
    let (mut spec, _) = distinct_resource_docs(&["radio"]);
    spec["resources"]["radio"]["kind"] = serde_json::json!("test.line");
    let profile = serde_json::json!({
        "version": 1,
        "bindings": { "radio": { "module": { "id": "ezsdr.test.provider", "version": { "major": 1, "minor": 0, "patch": 0 } } } },
        "authority": "radio"
    });
    spec["schedule"] = serde_json::json!([{
        "at": { "clock": "radio", "offset_ticks": 0 },
        "action": { "kind": "update_parameter", "target": serde_json::to_value(support::target("radio/x")).unwrap(),
            "key": "test.gain", "value": 3.0, }
    }]);
    let probe = Probe::new();
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let mut assembly = rig.assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("dev", 2), &probe).declaring("dev/0/rx", 1, 1)));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    let manifest = run.finish_checked();
    assert!(
        probe.lines().iter().any(|line| line == "p:action:UpdateParameter:dev/0/x@0"),
        "probe={:?}, termination={:?}, sections={:?}",
        probe.lines(),
        manifest.termination.reason,
        manifest.sections
    );
}

#[test]
fn kc_39_orderly_cleanup_drains_the_tail() {
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).with_tail(2)));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    let _ = run.finish_checked();
    let lines = probe.lines();
    let block10 = lines.iter().position(|line| line == "rec:block:10").unwrap();
    let block20 = lines.iter().position(|line| line == "rec:block:20").unwrap();
    let stop = lines.iter().position(|line| line == "rec:stop:Orderly").unwrap();
    assert!(block10 < stop && block20 < stop);
}

#[test]
fn kc_39_abort_cleanup_does_not_drain() {
    let (spec, profile) = distinct_resource_docs(&["p", "q"]);
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("p").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("p", 2), &probe).with_wakeups(&[10])));
    assembly.providers.insert(Ident::parse("q").unwrap(), Box::new(SteppedProvider::new("q", TestProvider::new("q", 2), &probe).step_error_at(0)));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    let _ = run.finish_checked();
    let lines = probe.lines();
    let stop = lines.iter().position(|line| line.ends_with(":stop:Abort")).unwrap();
    assert!(!lines.iter().skip(stop + 1).any(|line| line.starts_with("p:step:") || line.starts_with("q:step:")));
    assert!(lines.iter().any(|line| line == "p:stop:Abort"));
}

#[test]
fn kc_29_advance_to_refuses_an_unrelated_time() {
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let mut assembly = rig.assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2)));
    let mut run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
    let other = rig.clocks.allocate_id().unwrap();
    rig.clocks
        .register(ezsdr_kernel::time::ClockDomain::root(
            other,
            ezsdr_kernel::time::Rational::new(1_000_000_000, 1).unwrap(),
            ezsdr_kernel::time::EpochRef::Arbitrary { set_by: "test.other".to_owned() },
        ))
        .unwrap();
    assert!(matches!(run.advance_to(ezsdr_kernel::time::TimePoint::new(other, 5)), Err(ezsdr_kernel::coordinator::RunHandleError::NotOnPrimaryRoot { .. })));
    let _ = run.finish_checked();
}

#[test]
fn kc_01_a_parse_failure_is_no_run() {
    let mut doc = spec_one();
    doc["version"] = serde_json::json!(2);
    let result = start_spec_run(&doc, &profile_one(), rig(Pacing::FreeRunning).assembly);
    assert!(matches!(result, Err(SpecError::UnsupportedVersion { found: 2, .. })));
}

#[test]
fn kc_07_a_validate_refusal_reads_as_a_sentence() {
    // #164: a failed constraint and a check's refusal, in words a user can read: what was asked, of which key, and why.
    let reason_of = |key: &str, constraint: serde_json::Value| {
        let mut spec = spec_one();
        spec["resources"]["radio"]["requires"][key] = constraint;
        let mut profile = profile_one();
        profile["environment"] = serde_json::json!({ "test.limits": { "max_grid": 30 } });
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.checks = run_checks(true);
        let run = start_spec_run(&spec, &profile, with_provider(assembly, "radio", "radio")).expect("entry creates a Run");
        failure(&run.finish_checked()).to_owned()
    };
    let rejected = reason_of("test.count", serde_json::json!({ "kind": "range", "min": 9 }));
    assert!(rejected.starts_with("KC-7: not admitted: radio test.count (at least 9): SB-7: "), "{rejected}");
    let violated = reason_of("test.grid", serde_json::json!({ "kind": "eq", "value": 40.0 }));
    assert!(violated.starts_with("KC-7: not admitted: test.limits: test.grid = 40.0: "), "{violated}");
}

#[test]
fn kc_01_a_validate_failure_still_writes_a_manifest() {
    let mut spec = spec_one();
    spec["resources"]["other"] = serde_json::json!({ "kind": "test.device" });
    let run = start_spec_run(&spec, &profile_one(), with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio")).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, .. } }));
    let manifest = run.finish_checked();
    assert!(manifest.hash.is_some());
    assert!(manifest.plan.is_none());
    assert_eq!(
        manifest.run.transitions.iter().map(|row| row.state.clone()).collect::<Vec<_>>(),
        vec![RunState::Created {}, RunState::Stopping { mode: ezsdr_kernel::run::CleanupMode::Abort }, RunState::CleanedUp { termination: manifest.termination.reason.clone() },]
    );
    assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Validate, .. }));
}

#[test]
fn kc_01_a_validate_failure_records_its_reason() {
    let mut spec = spec_one();
    spec["resources"]["other"] = serde_json::json!({ "kind": "test.device" });
    let run = start_spec_run(&spec, &profile_one(), with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio")).expect("entry creates a Run");
    let manifest = run.finish_checked();
    assert!(!failure(&manifest).is_empty());
    // No plan was built, so the class is unknown and absent, not a made-up one (KC-45).
    assert_eq!(manifest.run.execution_class, None);
    assert!(!manifest.run.deterministic);
    assert_eq!(manifest.run.transitions[0].at, None);
    assert!(manifest.run.transitions.iter().skip(1).all(|r| r.at.is_some()));
    assert!(manifest.run.transitions.iter().all(|r| r.host_utc_nanos > 0));
}

#[test]
fn kc_02_a_wall_paced_authority_is_refused() {
    let mut profile = profile_one();
    profile["environment"] = serde_json::json!({
        "ezsdr.time": { "class": "realtime_emulation" }
    });
    let run = start_spec_run(&spec_one(), &profile, with_provider(rig(Pacing::WallPaced).assembly, "radio", "radio")).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Plan, .. } }));
    let manifest = run.finish_checked();
    assert!(failure(&manifest).starts_with("KC-2: RealtimeEmulation"));
    assert_eq!(manifest.run.execution_class, Some(ezsdr_kernel::module_api::ExecutionClass::RealtimeEmulation));
    assert!(manifest.plan.is_some());
}

fn pair_docs() -> (serde_json::Value, serde_json::Value) {
    let resource = serde_json::json!({
        "kind": "test.line",
        "requires": { "test.count": { "kind": "eq", "value": 2 } }
    });
    let spec = serde_json::json!({
        "version": 1,
        "requirements": { "vocabularies": [{ "id": "test", "major": 1 }] },
        "resources": { "a": resource, "b": resource }
    });
    let binding = serde_json::json!({
        "module": { "id": "ezsdr.test.provider", "version": { "major": 1, "minor": 0, "patch": 0 } }
    });
    let profile = serde_json::json!({
        "version": 1,
        "bindings": { "a": binding, "b": binding },
        "authority": "a"
    });
    (spec, profile)
}

#[test]
fn kc_04_two_objects_for_one_description_are_refused() {
    let (spec, profile) = pair_docs();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly = with_provider(assembly, "a", "dev");
    assembly = with_provider(assembly, "b", "dev");
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, .. } }));
    assert!(failure(&run.finish_checked()).starts_with("KC-4: "));
}

#[test]
fn kc_04_one_object_serves_both_names() {
    let (spec, mut profile) = pair_docs();
    // The second time, the two bindings spell the one Module differently (SB-3).
    for _ in 0..2 {
        let run = start_spec_run(&spec, &profile, with_provider(rig(Pacing::FreeRunning).assembly, "a", "dev")).expect("entry creates a Run");
        assert!(matches!(run.state(), RunState::Running {}));
        assert!(matches!(run.finish_checked().termination.reason, Termination::Stopped { cause: ezsdr_kernel::run::StopCause::Client {} }));
        profile["bindings"]["b"]["module"].as_object_mut().expect("a module").remove("version");
    }
}

/// SB-3, KC-4: `connect` derives its Spec from the group's one object, whichever of the group's names it is handed under (pre-freeze A36).
#[test]
fn kc_04_a_session_takes_one_object_for_two_bindings_of_one_description() {
    let mut profile = profile_one();
    profile["bindings"]["radio2"] = profile["bindings"]["radio"].clone();
    // SB-34: two resources on one node need a shareable one.
    let session = |name: &str, profile: &serde_json::Value| {
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.providers.insert(Ident::parse(name).unwrap(), Box::new(TestProvider::new("dev", 2).with_shareable_root()));
        connect(profile, &Default::default(), assembly)
    };
    for name in ["radio", "radio2"] {
        let run = session(name, &profile).expect("one object serves both names");
        assert!(matches!(run.state(), RunState::Running {}), "{name}: {:?}", run.state());
        let manifest = run.finish_checked();
        assert_eq!(manifest.spec.body["resources"].as_object().unwrap().len(), 2, "both bindings are resources");
    }
    // Another description is another instance, which still needs its own object.
    profile["bindings"]["radio2"]["selector"] = serde_json::json!({ "slot": "b" });
    let refused = session("radio", &profile);
    assert!(refused.err().expect("no object for radio2").to_string().contains("SB-22f: no Provider instance for binding radio2"));
}

/// SB-3, SB-6, RS-25a: two spellings of one selector value name one instance (pre-freeze A37).
#[test]
fn rs_25a_a_child_may_spell_a_selector_number_the_other_way() {
    // (the parent's selector, the child's, whether they name one instance)
    let cases = [
        (r#"{ "n": 1 }"#, r#"{ "n": 1.0 }"#, true),
        (r#"{ "n": 0 }"#, r#"{ "n": -0.0 }"#, true),
        (r#"{ "n": [1.0, 2] }"#, r#"{ "n": [1, 2.0] }"#, true),
        (r#"{ "n": { "k": 3.0 } }"#, r#"{ "n": { "k": 3 } }"#, true),
        (r#"{ "n": 1 }"#, r#"{ "n": 1.5 }"#, false),
        (r#"{ "n": 1 }"#, r#"{ "n": "1" }"#, false),
        // Above 2^53 the comparison stays exact (SB-6).
        (r#"{ "n": 9007199254740992 }"#, r#"{ "n": 9007199254740992.0 }"#, true),
        (r#"{ "n": 9007199254740993 }"#, r#"{ "n": 9007199254740992.0 }"#, false),
        (r#"{ "n": 1152921504606846976 }"#, r#"{ "n": 1152921504606846976.0 }"#, true),
        (r#"{ "n": 9223372036854775807 }"#, r#"{ "n": 9223372036854775808.0 }"#, false),
    ];
    for (parents, childs, one) in cases {
        let with = |selector: &str| {
            let mut profile = profile_one();
            profile["bindings"]["radio"]["selector"] = serde_json::from_str(selector).unwrap();
            profile
        };
        let mut run = connect(&with(parents), &Default::default(), child_assembly()).expect("valid Session entry");
        let (entry, _) = run.run_child(&spec_one(), &with(childs), child_assembly(), &mut drive_to(100)).unwrap();
        assert_eq!(matches!(entry.outcome, Outcome::Admitted { .. }), one, "{parents} and {childs}: {:?}", entry.outcome);
        assert!(one || format!("{:?}", entry.outcome).contains("RS-25a: radio binds an instance its parent does not"), "{parents} and {childs}: {:?}", entry.outcome);
        let _ = run.finish_checked();
    }
}

/// KC-4 groups by the same description, so `1` and `1.0` take one object.
#[test]
fn kc_04_two_spellings_of_a_selector_number_are_one_group() {
    let (spec, mut profile) = pair_docs();
    profile["bindings"]["a"]["selector"] = serde_json::json!({ "n": 1 });
    profile["bindings"]["b"]["selector"] = serde_json::json!({ "n": 1.0 });
    let run = start_spec_run(&spec, &profile, with_provider(rig(Pacing::FreeRunning).assembly, "a", "dev")).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let _ = run.finish_checked();
}

#[test]
fn kc_04_an_object_under_no_resource_is_refused() {
    let mut assembly = with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio");
    assembly = with_provider(assembly, "nobody", "nobody");
    let run = start_spec_run(&spec_one(), &profile_one(), assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, .. } }));
    assert!(failure(&run.finish_checked()).contains("nobody"));
}

#[test]
fn kc_45_the_documents_are_recorded_as_parsed() {
    let spec = spec_one();
    let profile = profile_one();
    let run = start_spec_run(&spec, &profile, with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio")).expect("entry creates a Run");
    let manifest = run.finish_checked();
    let parsed_spec = ExperimentSpec::from_json(&spec).unwrap();
    let parsed_profile = BindingProfile::from_json(&profile).unwrap();
    assert_eq!(manifest.spec.body, serde_json::to_value(&parsed_spec).unwrap());
    assert_eq!(manifest.binding.body, serde_json::to_value(&parsed_profile).unwrap());
    assert_eq!(manifest.spec.hash, ContentHash::of_value(&manifest.spec.body).unwrap());
    assert_eq!(manifest.binding.hash, ContentHash::of_value(&manifest.binding.body).unwrap());
    assert_eq!(manifest.run.kind, RunKind::Spec);
}

#[test]
fn rs_45_hash_equal_for_equal_inputs() {
    // One document spelled twice — its defaults omitted, then written out in another
    // key order with whitespace — is one Spec and one profile, with one hash each.
    let spelled_spec = serde_json::from_str(
        r#"{ "extensions": {}, "graph": { "components": {}, "links": [] },
             "schedule": [], "outputs": [], "inputs": [], "version": 1,
             "policies": { "failure": {}, "coercion": {} },
             "requirements": { "vocabularies": [{ "id": "test", "major": 1 }] },
             "resources": { "radio": { "kind": "test.device",
                 "requires": { "test.count": { "kind": "eq", "value": 2 } } } } }"#,
    )
    .unwrap();
    let spelled_profile = serde_json::from_str(
        r#"{ "environment": {}, "version": 1, "authority": "radio",
             "bindings": { "radio": { "selector": {},
                 "module": { "id": "ezsdr.test.provider",
                             "version": { "major": 1, "minor": 0, "patch": 0 } } } } }"#,
    )
    .unwrap();
    let manifest = |spec: &serde_json::Value, profile: &serde_json::Value| {
        start_spec_run(spec, profile, with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio")).expect("entry creates a Run").finish_checked()
    };
    let terse = manifest(&spec_one(), &profile_one());
    let spelled = manifest(&spelled_spec, &spelled_profile);
    assert_ne!(spelled_spec, spec_one(), "the fixture spells what the other omits");
    assert_ne!(spelled_profile, profile_one(), "the fixture spells what the other omits");
    assert_eq!((&terse.spec.hash, &terse.spec.body), (&spelled.spec.hash, &spelled.spec.body));
    assert_eq!((&terse.binding.hash, &terse.binding.body), (&spelled.binding.hash, &spelled.binding.body));
    // A Session records its profile the same way (`connect`).
    for profile in [profile_one(), spelled_profile] {
        let session = connect(&profile, &Default::default(), with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio")).expect("valid Session entry").finish_checked();
        assert_eq!((&session.binding.hash, &session.binding.body), (&terse.binding.hash, &terse.binding.body));
    }
}

#[test]
fn rs_38_spec_source_is_recorded_outside_the_spec_hash() {
    // The caller's source hash is recorded as given and changes neither the Spec's
    // hash nor its body: two builders that produce one Spec give one Spec hash.
    let source = ContentHash::of_value(&serde_json::json!("builder.py")).unwrap();
    let manifest = |spec_source: Option<ContentHash>| {
        let mut assembly = with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio");
        assembly.spec_source = spec_source;
        start_spec_run(&spec_one(), &profile_one(), assembly).expect("entry creates a Run").finish_checked()
    };
    let with = manifest(Some(source.clone()));
    let without = manifest(None);
    assert_eq!(with.spec.source, Some(source.clone()));
    assert_eq!(without.spec.source, None);
    assert_eq!((&with.spec.hash, &with.spec.body), (&without.spec.hash, &without.spec.body));
    assert_eq!(with.spec.hash, ContentHash::of_value(&with.spec.body).unwrap());
    // A Session records the caller's value too, as opaque provenance.
    let mut assembly = with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio");
    assembly.spec_source = Some(source.clone());
    let mut session = connect(&profile_one(), &Default::default(), assembly).unwrap();
    session.disconnect();
    assert_eq!(session.finish_checked().spec.source, Some(source));
}

#[test]
fn kc_17_scheduled_updates_are_admitted_cumulatively() {
    let probe = Probe::new();
    let fixture = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let mut spec = spec_one();
    spec["resources"]["radio"]["requires"]["test.grid"] = serde_json::json!({ "kind": "eq", "value": 20.0 });
    spec["resources"]["radio"]["requires"]["test.flag"] = serde_json::json!({ "kind": "eq", "value": false });
    let radio = serde_json::to_value(support::target("radio")).unwrap();
    let first = serde_json::json!({
        "at": { "clock": "radio", "offset_ticks": 10 }, "action": {
            "kind": "update_parameter", "target": radio, "key": "test.grid", "value": 40.0,
        }
    });
    spec["schedule"] = serde_json::json!([
        first,
        { "at": { "clock": "radio", "offset_ticks": 20 }, "action": {
            "kind": "update_parameter", "target": radio, "key": "test.flag", "value": true,
        } }
    ]);
    let mut profile = profile_one();
    profile["environment"] = serde_json::json!({
        "test.limits": { "max_grid": 30, "gate": "test.flag" }
    });
    let mut assembly = fixture.assembly;
    assembly.registry = run_registry_classed();
    assembly.checks = run_checks(true);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 1, 1)));
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Arm, .. } }));
    assert_eq!(
        run.effective()[&Ident::parse("radio").unwrap()][&Key::parse("test.grid").unwrap()],
        Value::num(20.0).unwrap(),
        "the requires value the prepare report seeds, not the scheduled 40.0 which was never published"
    );
    let reason = failure(&run.finish_checked()).to_owned();
    assert!(reason.starts_with("KC-17: entry 1"));
    assert!(reason.contains("test.limits"));

    let mut only_first = spec_one();
    only_first["resources"]["radio"]["requires"]["test.grid"] = serde_json::json!({ "kind": "eq", "value": 20.0 });
    only_first["resources"]["radio"]["requires"]["test.flag"] = serde_json::json!({ "kind": "eq", "value": false });
    only_first["schedule"] = serde_json::json!([first.clone()]);
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.checks = run_checks(true);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 1, 1)));
    let run = start_spec_run(&only_first, &profile, assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::Running {}));
    let _ = run.finish_checked();
}

#[test]
fn kc_24_a_burst_needs_a_transmit_sample_clock() {
    let probe = Probe::new();
    let mut run = session_with_provider(Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    let entry = run
        .submit(SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse("start_repeat").unwrap(), target: support::target("radio/tx"), at: None, params: BTreeMap::new() }, Some(&[0u8; 80]))
        .expect("well-formed Action is logged");
    assert!(matches!(entry.outcome, Outcome::Rejected { ref violations }
        if violations.iter().any(|v| v.reason.starts_with("SC-23: ") && v.reason.ends_with("has no running transmit SampleClock"))));
    let _ = run.finish_checked();
}

#[test]
fn kc_24_a_module_reject_at_plan_burst_is_refused() {
    let (spec, profile) = executor_docs();
    let probe = Probe::new();
    let (_, waveform) = input_ref();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(ProbeExecutor::new("x", &probe).submitting(Action::TxBurst {
            target: support::target("radio/tx"),
            waveform: waveform.into(),
            repeat: false,
            at: ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(rig(ezsdr_kernel::module_api::Pacing::FreeRunning).root, 1)),
            requested_at: None,
            late_policy: ezsdr_kernel::stream::LatePolicy::RejectAtPlan,
            metadata: BTreeMap::new(),
        })),
    );
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    let _ = run.finish_checked();
    assert!(probe.lines().iter().any(|line| line.starts_with("x:submit:err:ezsdr.late_policy:KC-19")));
}

#[test]
fn kc_24_a_module_action_during_cleanup_is_refused() {
    let (spec, profile) = executor_docs();
    let probe = Probe::new();
    let primary = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).root;
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).with_tail(1)));
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(
            ProbeExecutor::new("x", &probe)
                .submitting_at(10, Action::SetTimer { target: support::target("radio"), at: ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(primary, 20)), token: 1 }),
        ),
    );
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    let _ = run.finish_checked();
    assert!(probe.lines().iter().any(|line| line.starts_with("x:submit:err:ezsdr.dispatch:RS-6")));
}

#[test]
fn kc_24_a_module_stop_without_target_is_refused() {
    let (spec, profile) = executor_docs();
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting(Action::Stop { target: None })));
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::Running {}));
    let _ = run.finish_checked();
    assert!(probe.lines().iter().any(|line| line == "x:submit:err:ezsdr.target:KC-24: a Module ends a Run only with Abort"));
}

#[test]
fn kc_24_a_burst_to_a_non_provider_target_is_refused() {
    let (_spec, mut profile) = output_docs();
    profile["bindings"]["rec"]["feed"] = serde_json::json!({
        "port": { "component": "radio", "port": "rx" },
        "policy": "drop_oldest", "capacity": 4
    });
    let probe = Probe::new();
    let assembly = output_assembly(&probe, None, None);
    let mut run = connect(&profile, &Default::default(), assembly).expect("Session profile is valid");
    if !matches!(run.state(), RunState::Running {}) {
        let manifest = run.finish_checked();
        panic!("Session failed during connect: {:?}", failure(&manifest));
    }
    let entry = run
        .submit(
            SessionAction::Vocabulary {
                ns: ns("test"),
                verb: Ident::parse("start_repeat").unwrap(),
                target: Target::Output { output: Ident::parse("rec").unwrap() },
                at: None,
                params: BTreeMap::new(),
            },
            Some(&[0u8; 80]),
        )
        .expect("well-formed Action is logged");
    assert!(
        matches!(entry.outcome, Outcome::Rejected { ref violations }
        if violations.iter().any(|v| v.reason.starts_with("SC-23: output rec is not a Provider stream"))),
        "{entry:?}"
    );
    let _ = run.finish_checked();
}

#[test]
fn kc_24_a_burst_time_on_an_unrelated_root_is_refused() {
    let probe = Probe::new();
    let mut rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let other = rig.clocks.allocate_id().unwrap();
    rig.clocks.register(ClockDomain::root(other, Rational::new(1_000_000_000, 1).unwrap(), EpochRef::Arbitrary { set_by: "other".to_owned() })).unwrap();
    rig.assembly
        .providers
        .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    let mut run = connect(&profile_one(), &Default::default(), rig.assembly).unwrap();
    let entry = run
        .submit(
            SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse("start_repeat").unwrap(), target: support::target("radio/tx"), at: Some(TimePoint::new(other, 5)), params: BTreeMap::new() },
            Some(&[0u8; 80]),
        )
        .unwrap();
    assert!(matches!(entry.outcome, Outcome::Rejected { ref violations }
        if violations.iter().any(|v| v.reason.starts_with("SC-23b"))));
    let _ = run.finish_checked();
}

#[test]
fn kc_24_a_module_abort_ends_the_run() {
    let (spec, profile) = executor_docs();
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(
            ProbeExecutor::new("x", &probe)
                .submitting(Action::Abort { message: "test".to_owned() })
                // Admitted before the coordinator freezes dispatch, so it takes an id too.
                .then_submitting(Action::UpdateParameter {
                    target: support::target("radio"),
                    key: Key::parse("test.gain").unwrap(),
                    value: Value::num(3.0).unwrap(),
                    class: ezsdr_kernel::module_api::UpdateClass::HardwareTimed,
                    at: None,
                }),
        ),
    );
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp {
        termination: Termination::Stopped { cause: StopCause::Abort { message: cause } }
    } if cause == "test"));
    let termination = run.finish_checked().termination;
    assert!(termination.cleanup_failures.is_empty());
    // KC-24: the Abort takes an id of its own from the Run's counter, which the
    // Action dispatched after it does not reuse.
    let returned: Vec<u64> = probe.lines().into_iter().filter_map(|line| line.strip_prefix("x:submit:ok:").map(|id| id.parse().unwrap())).collect();
    assert!(matches!(returned[..], [abort, update] if abort > 0 && abort != update), "{:?}", probe.lines());
}

#[test]
fn rs_16_an_executor_action_the_freeze_discards_is_undelivered() {
    // F24's window for an Executor: a Command to a component, queued for an Executor
    // that never takes it, then an Abort; RS-6 step 1 discards the Command from the
    // Executor's queue and names it in `undelivered` (RS-16).
    let (spec, profile) = executor_docs();
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(
            ProbeExecutor::new("x", &probe)
                .deaf()
                .submitting(Action::Command {
                    target: Target::Component { component: Ident::parse("c1").unwrap() },
                    ns: ezsdr_kernel::spec::Namespace::parse("test").unwrap(),
                    verb: Ident::parse("probe").unwrap(),
                    params: BTreeMap::new(),
                    at: None,
                })
                .then_submitting(Action::Abort { message: "test".to_owned() }),
        ),
    );
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    let termination = run.finish_checked().termination;
    let returned: Vec<u64> = probe.lines().into_iter().filter_map(|line| line.strip_prefix("x:submit:ok:").map(|id| id.parse().unwrap())).collect();
    assert_eq!(returned.len(), 2, "{:?}", probe.lines());
    assert_eq!(termination.undelivered.iter().map(|id| id.0).collect::<Vec<_>>(), returned[..1]);
    assert!(!probe.lines().iter().any(|line| line.starts_with("x:action:")));
}

#[test]
fn kc_23_an_unknown_target_is_refused() {
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    let entry = run.submit(SessionAction::SetParameter { target: support::target("nothing"), key: Key::parse("test.gain").unwrap(), value: Value::num(1.0).unwrap(), at: None }, None).unwrap();
    assert!(matches!(entry.outcome, Outcome::Rejected { ref violations }
        if violations.iter().any(|v| v.check == ns("ezsdr.target") && v.reason.starts_with("KC-23: "))));
    let _ = run.finish_checked();
}

#[test]
fn kc_24_the_target_is_resolved_before_the_update_class() {
    // KC-24 (review P1-1): a class-pending request keeps its Pending form through
    // steps 1–4 and is completed at step 5, so a step-3 refusal stands even when the
    // request also has a declaration gap. Two Session inputs:
    // (a) an undeclared `{component: nothing}` target: refused as `ezsdr.target`, and
    //     the declaration the target cannot give is not even looked for — an
    //     implementation that completed the request first would refuse
    //     `ezsdr.update_class` instead;
    // (b) the resolvable `radio` target with `test.count`, a declared key with no
    //     `update_class`: refused as step 5's `ezsdr.update_class` — completing it
    //     before the earlier steps is only observable where `declared_class` gives
    //     nothing, which is this gap.
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    let entry = run
        .submit(
            SessionAction::SetParameter { target: Target::Component { component: Ident::parse("nothing").unwrap() }, key: Key::parse("test.count").unwrap(), value: Value::from(1), at: None },
            None,
        )
        .unwrap();
    assert!(
        matches!(entry.outcome, Outcome::Rejected { ref violations }
            if violations.iter().any(|v| v.check == ns("ezsdr.target"))
                && violations.iter().all(|v| v.check != ns("ezsdr.update_class"))),
        "an undeclared target is refused by step 3: {entry:?}"
    );
    let gap = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.count").unwrap(), value: Value::from(1), at: None }, None).unwrap();
    assert!(
        matches!(gap.outcome, Outcome::Rejected { ref violations }
            if violations.iter().any(|v| v.check == ns("ezsdr.update_class")
                && v.reason.contains("declares no update class"))),
        "the declaration gap is refused at step 5: {gap:?}"
    );
    let _ = run.finish_checked();
}

#[test]
fn kc_21_an_action_is_seen_at_its_admission_instant() {
    let probe = Probe::new();
    let mut run = session_with_provider(Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    let root = run.now().domain();
    run.advance_to(TimePoint::new(root, 500)).unwrap();
    let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: Value::num(1.0).unwrap(), at: None }, None).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }));
    assert!(probe.lines().iter().any(|line| line == "p:action:UpdateParameter:radio@500"));
    let _ = run.finish_checked();
}

#[test]
fn kc_25_an_admitted_update_changes_the_configuration() {
    let probe = Probe::new();
    let slot: support::SinkSlot = Default::default();
    let mut run = session_with_provider(Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).exposing_sink(slot.clone())));
    let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: Value::num(3.0).unwrap(), at: None }, None).unwrap();
    // Item 3: one `SetParameter` compiles to exactly one request, so the entry
    // dispatches once; a compile that produced two requests would make this two.
    assert!(matches!(entry.outcome, Outcome::Admitted { dispatched, .. } if dispatched.len() == 1));
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()][&Key::parse("test.gain").unwrap()], Value::num(3.0).unwrap());
    assert!(probe.lines().iter().any(|line| line == "p:update:test.gain=3.0"));
    // The Provider called `recv()` again, so the value counts as taken: a late refusal is only an event.
    let Outcome::Admitted { dispatched, .. } =
        &run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: Value::num(4.0).unwrap(), at: None }, None).unwrap().outcome
    else {
        panic!()
    };
    refuse_through(&slot, dispatched[0]);
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()][&Key::parse("test.gain").unwrap()], Value::num(4.0).unwrap());
    let _ = run.finish_checked();
}

#[test]
fn kc_28_a_set_parameter_s_time_must_be_on_a_clock_of_the_run() {
    let probe = Probe::new();
    let rig = rig(Pacing::FreeRunning);
    let clocks = rig.assembly.clocks.clone();
    let other = clocks.allocate_id().unwrap();
    clocks.register(ezsdr_kernel::time::ClockDomain::root(other, ezsdr_kernel::time::Rational::new(1_000, 1).unwrap(), ezsdr_kernel::time::EpochRef::Arbitrary { set_by: "test".to_owned() })).unwrap();
    let never = clocks.allocate_id().unwrap();
    let mut assembly = rig.assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 5, 4).registering_at_arm("radio/tx")));
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let stream = record_of(&clocks, "radio/tx").domain;
    let set = |run: &mut ezsdr_kernel::coordinator::RunHandle, value: f64, clock| {
        let at = Some(ezsdr_kernel::time::TimePoint::new(clock, 1_000));
        run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: Value::num(value).unwrap(), at }, None).unwrap()
    };
    for (clock, what) in [(other, "another root"), (never, "a clock nobody registered")] {
        let entry = set(&mut run, 9.0, clock);
        assert!(
            matches!(&entry.outcome, Outcome::Rejected { violations } if violations.len() == 1 && violations[0].check.as_str() == "ezsdr.time" && violations[0].reason.contains("KC-28")),
            "{what}: {entry:?}"
        );
        assert!(matches!(run.state(), RunState::Running {}), "{what}");
    }
    assert!(!probe.lines().iter().any(|line| line == "p:update:test.gain=9.0"), "nothing was dispatched: {:?}", probe.lines());
    for (clock, value) in [(rig.root, 1.0), (stream, 2.0)] {
        assert!(matches!(set(&mut run, value, clock).outcome, Outcome::Admitted { ref coercions, .. } if coercions.is_empty()));
        assert!(probe.lines().iter().any(|line| line == &format!("p:update:test.gain={value:?}")));
    }
    let _ = run.finish_checked();
}

#[test]
fn rs_17_a_session_rate_change_is_coerced_by_its_provider() {
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2).with_grid(20.0), &probe)));
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.grid").unwrap(), value: Value::num(19.5).unwrap(), at: None }, None).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { ref coercions, .. }
        if coercions.iter().any(|c| c.requested == Value::num(19.5).unwrap() && c.applied == Value::num(20.0).unwrap())));
    assert!(probe.lines().iter().any(|line| line == "p:update:test.grid=20.0"));
    let _ = run.finish_checked();
}

#[test]
fn rs_17_a_kind_only_coercion_is_recorded() {
    // KC-24 steps 10–11 (review P2-2): `Scalar`'s `PartialEq` is numeric, so
    // `Int(3) == Num(3.0)`. The double's grid makes `coerce` apply `Num(3.0)` for the
    // requested `Int(3)` — the same number in another kind — and the comparison must
    // notice it by kind. With equality alone the coercion is invisible: nothing is
    // recorded and the configuration keeps the requested `Int(3)`.
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2).with_grid(0.001)));
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.grid").unwrap(), value: Value::from(3), at: None }, None).unwrap();
    assert!(
        matches!(entry.outcome, Outcome::Admitted { ref coercions, .. }
        if coercions.iter().any(|c| c.key == Key::parse("test.grid").unwrap()
            && c.requested == Value::from(3)
            && c.applied == Value::num(3.0).unwrap())),
        "the kind-only coercion is recorded: {entry:?}"
    );
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()][&Key::parse("test.grid").unwrap()], Value::num(3.0).unwrap(), "the coerced value is what the configuration holds");
    let _ = run.finish_checked();
}

#[test]
fn sb_46_a_scheduled_coercion_is_in_the_manifest() {
    // #166: the Spec keeps what was asked, so without this record nothing in the Kernel's documents says another value was applied.
    let radio = serde_json::to_value(support::target("radio")).unwrap();
    let entry = |ticks: i64, value: f64| serde_json::json!({ "at": { "clock": "radio", "offset_ticks": ticks }, "action": { "kind": "update_parameter", "target": radio, "key": "test.grid", "value": value } });
    let manifest_of = |policy: &str, schedule: serde_json::Value| {
        let mut spec = spec_one();
        spec["policies"] = serde_json::json!({ "coercion": { "test.grid": policy } });
        spec["schedule"] = schedule;
        let probe = Probe::new();
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.registry = run_registry_classed();
        assembly.checks = run_checks(true);
        let mut profile = profile_one();
        profile["environment"] = serde_json::json!({ "test.limits": { "max_grid": 100 } });
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2).with_grid(20.0), &probe).declaring("radio/rx", 1, 1)));
        let run = start_spec_run(&spec, &profile, assembly).unwrap();
        (run.finish_checked(), probe.lines())
    };
    // Entries 0 and 2 are off the grid, 0 at the later instant; 1 is on it.
    let schedule = serde_json::json!([entry(30, 39.0), entry(10, 40.0), entry(20, 19.5)]);
    for (policy, warned) in [("warn", 1), ("accept", 0)] {
        let (manifest, lines) = manifest_of(policy, schedule.clone());
        assert!(!matches!(manifest.termination.reason, Termination::Failed { .. }), "{:?}", manifest.termination.reason);
        assert!(lines.iter().any(|line| line == "p:update:test.grid=20.0"), "the Provider was sent the grid value: {lines:?}");
        let recorded: Vec<_> =
            manifest.schedule.iter().map(|record| (record.entry, record.coercions[0].key.as_str(), record.coercions[0].requested.clone(), record.coercions[0].applied.clone())).collect();
        let num = |x: f64| Value::num(x).unwrap();
        assert_eq!(recorded, [(0, "test.grid", num(39.0), num(40.0)), (2, "test.grid", num(19.5), num(20.0))], "{policy}: by entry, the one on the grid left out");
        assert!(manifest.schedule.iter().all(|record| record.coercions.len() == 1 && record.warnings.len() == warned), "{policy}: {:?}", manifest.schedule);
        let document = serde_json::to_value(&manifest).unwrap();
        assert_eq!(serde_json::from_value::<ezsdr_kernel::manifest::Manifest>(document).unwrap(), manifest);
    }
    let (manifest, _) = manifest_of("warn", serde_json::json!([entry(10, 40.0)]));
    assert!(serde_json::to_value(&manifest).unwrap().get("schedule").is_none(), "nothing coerced, no field: the document is what it was");
    // A batch refused as a whole applied nothing: the first entry's coercion is not recorded.
    let (manifest, _) = manifest_of("warn", serde_json::json!([entry(10, 19.5), entry(20, 120.0)]));
    assert!(failure(&manifest).starts_with("KC-17: entry 1: "), "{}", failure(&manifest));
    assert!(manifest.schedule.is_empty(), "{:?}", manifest.schedule);
}

#[test]
fn rs_17_a_scheduled_rate_change_under_reject_is_refused() {
    let mut spec = spec_one();
    let radio = serde_json::to_value(support::target("radio")).unwrap();
    spec["schedule"] = serde_json::json!([{
        "at": { "clock": "radio", "offset_ticks": 0 }, "action": {
            "kind": "update_parameter", "target": radio, "key": "test.grid", "value": 19.5,
        }
    }]);
    let probe = Probe::new();
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let mut assembly = rig.assembly;
    assembly.registry = run_registry_classed();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2).with_grid(20.0), &probe).declaring("radio/rx", 1, 1)));
    let run = start_spec_run(&spec, &profile_one(), assembly).unwrap();
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Arm, .. } }));
    assert!(failure(&run.finish_checked()).contains("SB-46"));
}

/// A Session on `test.grid` snapping to multiples of 20 (SB-6a's tests of KC-24 step 10).
fn grid_session(provider: TestProvider, probe: &Probe) -> ezsdr_kernel::coordinator::RunHandle {
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", provider, probe)));
    connect(&profile_one(), &Default::default(), assembly).unwrap()
}

fn set_parameter(run: &mut ezsdr_kernel::coordinator::RunHandle, name: &str, value: f64) -> ezsdr_kernel::session::LogEntry {
    run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse(name).unwrap(), value: Value::num(value).unwrap(), at: None }, None).unwrap()
}

#[test]
fn kc_24_a_session_update_within_the_tolerance_is_no_coercion() {
    // SB-6a: 20·(1 + 0.9e-12) is the grid value 20. The Provider's `coerce` answers 20 and reports nothing, so the Kernel records no coercion and no warning; the Provider is sent 20, the configuration holds 20 to the bit, and the log keeps what was asked.
    let probe = Probe::new();
    let mut run = grid_session(TestProvider::new("radio", 2).with_grid(20.0), &probe);
    let asked = 20.0 * (1.0 + 0.9e-12);
    assert_ne!(asked, 20.0);
    let entry = set_parameter(&mut run, "test.grid", asked);
    assert!(matches!(entry.outcome, Outcome::Admitted { ref coercions, ref warnings, ref dispatched, at: None } if coercions.is_empty() && warnings.is_empty() && dispatched.len() == 1), "{entry:?}");
    assert_eq!(
        entry.action,
        SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.grid").unwrap(), value: Value::num(asked).unwrap(), at: None },
        "the log keeps the asked value"
    );
    assert!(probe.lines().iter().any(|line| line == "p:update:test.grid=20.0"), "{:?}", probe.lines());
    let held = &run.effective()[&Ident::parse("radio").unwrap()][&Key::parse("test.grid").unwrap()];
    assert_eq!(held, &Value::num(20.0).unwrap());
    assert!(matches!(held, Value::Scalar(Scalar::Num(x)) if x.get().to_bits() == 20.0f64.to_bits()));
    let _ = run.finish_checked();
}

#[test]
fn kc_24_a_session_update_beyond_the_tolerance_is_a_coercion() {
    // 20·(1 + 1e-9) is not the grid value: one coercion and, under a Session's `warn`, its warning. A key SB-7 keeps from reinterpretation is judged exactly: `test.gain` asked 1.0 and answered one part in 1e13 more is a coercion too.
    let probe = Probe::new();
    let mut run = grid_session(TestProvider::new("radio", 2).with_grid(20.0).with_applied("test.gain", Value::num(1.0 + 1e-13).unwrap()), &probe);
    let asked = 20.0 * (1.0 + 1e-9);
    let entry = set_parameter(&mut run, "test.grid", asked);
    assert!(
        matches!(entry.outcome, Outcome::Admitted { ref coercions, ref warnings, .. } if coercions.len() == 1 && coercions[0].requested == Value::num(asked).unwrap() && coercions[0].applied == Value::num(20.0).unwrap() && warnings.len() == 1),
        "{entry:?}"
    );
    let entry = set_parameter(&mut run, "test.gain", 1.0);
    assert!(
        matches!(entry.outcome, Outcome::Admitted { ref coercions, ref warnings, .. } if coercions.len() == 1 && coercions[0].key == Key::parse("test.gain").unwrap() && warnings.len() == 1),
        "{entry:?}"
    );
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()][&Key::parse("test.gain").unwrap()], Value::num(1.0 + 1e-13).unwrap(), "the applied value replaces the asked one");
    let _ = run.finish_checked();
}

#[test]
fn kc_24_a_provider_that_reports_a_coercion_of_no_change_is_refused_at_runtime() {
    // SB-44, SB-6a: the Kernel is the one judge of what a coercion is, at a runtime update as at `validate`: the report is refused and nothing is dispatched.
    let probe = Probe::new();
    let mut run = grid_session(TestProvider::new("radio", 2).with_no_change_coercion(support::NoChangeAt::Coerce), &probe);
    let entry = set_parameter(&mut run, "test.grid", 20.0);
    assert!(
        matches!(entry.outcome, Outcome::Rejected { ref violations } if violations.iter().any(|v| v.check == ns("ezsdr.coercion") && v.reason.starts_with("SB-44: ") && v.reason.contains("no change under SB-6a"))),
        "{entry:?}"
    );
    assert!(!probe.lines().iter().any(|line| line.starts_with("p:update:")), "{:?}", probe.lines());
    let _ = run.finish_checked();
}

#[test]
fn kc_24_a_no_change_coercion_after_a_real_one_is_refused_at_runtime() {
    // Every coercion a Provider reports for the key is judged: a real change listed first does not hide a report that changes nothing.
    let probe = Probe::new();
    let mut run = grid_session(TestProvider::new("radio", 2).with_no_change_coercion(support::NoChangeAt::CoerceAfterAnother), &probe);
    let entry = set_parameter(&mut run, "test.grid", 20.0);
    assert!(matches!(entry.outcome, Outcome::Rejected { ref violations } if violations.iter().any(|v| v.check == ns("ezsdr.coercion") && v.reason.contains("no change under SB-6a"))), "{entry:?}");
    assert!(!probe.lines().iter().any(|line| line.starts_with("p:update:")), "{:?}", probe.lines());
    let _ = run.finish_checked();
}

#[test]
fn kc_24_a_registered_check_judges_the_grid_value_and_records_the_asked_one() {
    // SB-6a: step 12's `proposed` is the applied grid value (20), and the violation's `requested` is the Action's own value, not the grid value. With the ceiling just under 20 the check refuses, so the payload it saw is in its reason.
    let mut profile = profile_one();
    profile["environment"] = serde_json::json!({ "test.limits": { "max_grid": 19.9 } });
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.checks = run_checks(true);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2).with_grid(20.0)));
    let mut run = connect(&profile, &Default::default(), assembly).expect("valid Session entry");
    let asked = 20.0 * (1.0 + 0.9e-12);
    let entry = set_parameter(&mut run, "test.grid", asked);
    let Outcome::Rejected { violations } = &entry.outcome else { panic!("the grid value is over the ceiling: {:?}", entry.outcome) };
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].requested, Some(Value::num(asked).unwrap()), "the Action's value, not the grid value");
    assert!(violations[0].reason.contains("test.grid 20 exceeds the declared ceiling 19.9"), "the check judged the grid value: {:?}", violations[0]);
    let _ = run.finish_checked();
}

#[test]
fn kc_24_a_scheduled_update_within_the_tolerance_is_admitted_under_reject() {
    // The schedule's `UpdateParameter` takes the same path under the key's default `reject`: 20·(1 + 0.9e-12) is the grid value and is admitted; 20·(1 + 1e-9) is a coercion and `reject` refuses it.
    let run_with = |value: f64| {
        let mut spec = spec_one();
        let radio = serde_json::to_value(support::target("radio")).unwrap();
        spec["schedule"] = serde_json::json!([{ "at": { "clock": "radio", "offset_ticks": 0 }, "action": { "kind": "update_parameter", "target": radio, "key": "test.grid", "value": value } }]);
        let probe = Probe::new();
        let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
        assembly.registry = run_registry_classed();
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2).with_grid(20.0), &probe).declaring("radio/rx", 1, 1)));
        start_spec_run(&spec, &profile_one(), assembly).unwrap()
    };
    let run = run_with(20.0 * (1.0 + 0.9e-12));
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let _ = run.finish_checked();
    let run = run_with(20.0 * (1.0 + 1e-9));
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Arm, .. } }));
    assert!(failure(&run.finish_checked()).contains("SB-46"));
}

#[test]
fn rs_17_a_session_change_beyond_a_joint_limit_is_refused() {
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2).with_joint_limit(50.0).with_effective("test.count", Value::from(2))));
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.grid").unwrap(), value: Value::num(40.0).unwrap(), at: None }, None).unwrap();
    assert!(matches!(entry.outcome, Outcome::Rejected { ref violations }
        if violations.iter().any(|v| v.check == ns("ezsdr.coercion") && v.key == Some(Key::parse("test.grid").unwrap()))));
    let _ = run.finish_checked();
}

#[test]
fn kc_26_a_provider_that_applies_nothing_is_refused() {
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2).omitting_from_applied("test.gain")));
    let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: Value::num(1.0).unwrap(), at: None }, None).unwrap();
    assert!(matches!(entry.outcome, Outcome::Rejected { ref violations }
        if violations.iter().any(|v| v.check == ns("ezsdr.coercion")
            && v.key == Some(Key::parse("test.gain").unwrap())
            && v.requested == Some(Value::num(1.0).unwrap())
            && v.reason.contains("applied no value for test.gain"))));
    let _ = run.finish_checked();
}

#[test]
fn sb_05_a_provider_parameter_update_is_a_scalar() {
    // A Provider parameter's change is offered to `coerce` as an `Eq` constraint,
    // whose value is a scalar (SB-5): a list is refused before `coerce`, never
    // dropped or coerced into one. The key is `test.list`, whose `KeyDecl` is a
    // `List`, so KC-24's step 6 passes it and step 8 is the refusal the test names:
    // for a key whose declaration is scalar, step 6 refuses it first.
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.list").unwrap(), value: Value::List(vec![Scalar::from(1)]), at: None }, None).unwrap();
    assert!(
        matches!(entry.outcome, Outcome::Rejected { ref violations }
        if violations.iter().any(|v| v.check == ns("ezsdr.value")
            && v.key == Some(Key::parse("test.list").unwrap())
            && v.reason.contains("SB-5"))),
        "{:?}",
        entry.outcome
    );
    let _ = run.finish_checked();
}

#[test]
fn kc_28_a_session_value_with_a_non_ascii_key_is_logged_and_the_manifest_reads_back() {
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    let bad_value = Value::Map(BTreeMap::from([("nonascii-\u{e9}".to_owned(), Scalar::from(true))]));
    let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: bad_value.clone(), at: None }, None).unwrap();
    assert_eq!(entry.seq, 0);
    assert!(matches!(entry.outcome, Outcome::Rejected { .. }), "{:?}", entry.outcome);
    assert!(!format!("{:?}", entry.outcome).contains("ASCII"), "the value-kind rule is the refusal: {:?}", entry.outcome);
    let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: Value::num(1.0).unwrap(), at: None }, None).unwrap();
    assert_eq!(entry.seq, 1);
    let manifest = run.finish_checked();
    assert_eq!(manifest.action_log.len(), 2);
    let SessionAction::SetParameter { value, .. } = &manifest.action_log[0].action else { panic!("the logged action is the SetParameter") };
    assert_eq!(value, &bad_value);
    assert!(manifest.hash.is_some());
    assert!(manifest.inputs.is_empty());
}

#[test]
fn kc_28_a_waveform_is_an_input_before_admission() {
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let bytes = vec![0u8; 800];
    let entry = run
        .submit(SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse("start_repeat").unwrap(), target: support::target("radio/tx"), at: None, params: BTreeMap::new() }, Some(&bytes))
        .unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }));
    let manifest = run.finish_checked();
    assert_eq!(manifest.inputs.len(), 1);
    assert_eq!(manifest.inputs[0].size_bytes, 800);
    assert!(manifest.inputs[0].uri.starts_with("mem:sha256:"));
    assert!(probe.lines().iter().any(|line| line.starts_with("p:action:TxBurst:radio/tx@")));
}

#[test]
fn kc_28_an_untimed_burst_is_admitted_at_now_plus_lead() {
    let probe = Probe::new();
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let clocks = rig.clocks.clone();
    let mut assembly = rig.assembly;
    assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(
            SteppedProvider::new("p", TestProvider::new("radio", 2).with_min_command_lead(Duration::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 2_000_000)), &probe)
                .declaring("radio/tx", 1, 1)
                .registering_at_arm("radio/tx"),
        ),
    );
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let entry = run
        .submit(SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse("start_repeat").unwrap(), target: support::target("radio/tx"), at: None, params: BTreeMap::new() }, Some(&[0u8; 80]))
        .unwrap();
    assert_chosen(&entry.outcome, record_of(&clocks, "radio/tx").domain, 2_000_000);
    assert!(probe.lines().iter().any(|line| line == "p:burst_at:2000000"));
    let _ = run.finish_checked();
}

/// The outcome holds `ticks` on `domain` as the instant the Kernel chose, and no coercion or warning stands for it (RS-19).
fn assert_chosen(outcome: &Outcome, domain: ClockDomainId, ticks: i64) {
    assert!(
        matches!(outcome, Outcome::Admitted { at, coercions, warnings, .. } if *at == Some(TimePoint::new(domain, ticks)) && coercions.is_empty() && warnings.is_empty()),
        "{domain} {ticks}: {outcome:?}"
    );
}

#[test]
fn rs_19_an_untimed_session_action_is_dispatched_untimed() {
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let entry = run
        .submit(SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse("start_repeat").unwrap(), target: support::target("radio/tx"), at: None, params: BTreeMap::new() }, Some(&[0u8; 80]))
        .unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }));
    let _ = run.finish_checked();
    assert!(probe.lines().iter().any(|line| line == "p:burst_untimed:true"));
}

#[test]
fn rs_19_an_untimed_session_action_has_no_requested_instant() {
    // RM-15 (sequence 8, M2): the Kernel chose an untimed burst's instant, so an instant off the transmit grid is not a request.
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(
            SteppedProvider::new("p", TestProvider::new("radio", 2).with_min_command_lead(Duration::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 2_000_001)), &probe)
                .declaring("radio/tx", 1_000, 1)
                .registering_at_arm("radio/tx"),
        ),
    );
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let entry = run
        .submit(SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse("start_repeat").unwrap(), target: support::target("radio/tx"), at: None, params: BTreeMap::new() }, Some(&[0u8; 80]))
        .unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }));
    let _ = run.finish_checked();
    assert!(probe.lines().iter().any(|line| line == "p:burst_untimed:true"), "{:?}", probe.lines());
    assert!(probe.lines().iter().any(|line| line == "p:burst_requested:false"), "{:?}", probe.lines());
}

#[test]
fn rs_19_a_timed_session_action_is_not_untimed() {
    let probe = Probe::new();
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let root = rig.root;
    let mut assembly = rig.assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let entry = run
        .submit(
            SessionAction::Vocabulary {
                ns: ns("test"),
                verb: Ident::parse("start_repeat").unwrap(),
                target: support::target("radio/tx"),
                at: Some(TimePoint::new(root, 5_000_000)),
                params: BTreeMap::new(),
            },
            Some(&[0u8; 80]),
        )
        .unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { at: None, .. }), "{:?}", entry.outcome);
    assert!(!serde_json::to_value(&entry.outcome).unwrap().as_object().unwrap().contains_key("at"));
    let _ = run.finish_checked();
    assert!(probe.lines().iter().any(|line| line == "p:burst_untimed:false"));
}

#[test]
fn kc_28_an_untimed_verb_to_a_resource_waits_for_the_provider_lead() {
    // #54: a verb compiles to the target it names, so a `Command` naming a
    // resource is admitted no earlier than its Provider's lead, as `SetParameter` is.
    let probe = Probe::new();
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let root = rig.root;
    let mut assembly = rig.assembly;
    assembly.registry = run_registry_classed();
    assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2).with_min_command_lead(Duration::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 2_000_000)), &probe)),
    );
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let entry = run
        .submit(
            SessionAction::Vocabulary {
                ns: ns("test"),
                verb: Ident::parse("capture").unwrap(),
                target: support::target("radio"),
                at: None,
                params: [(Key::parse("test.capture").unwrap(), Value::Scalar(Scalar::Bool(true)))].into_iter().collect(),
            },
            None,
        )
        .unwrap();
    assert_chosen(&entry.outcome, root, 2_000_000);
    let _ = run.finish_checked();
}

#[test]
fn kc_28_an_untimed_burst_is_not_admitted_before_its_clock_s_origin() {
    // RS-19: the target stream's clock begins at T0 + 5 ms, after now + the 2 ms lead,
    // so "as soon as possible" is that origin, its tick 0, and the outcome's `at` records it.
    untimed_burst_lands_at_its_clock_s_origin(Some(2_000_000));
}

#[test]
fn kc_24_step_7_a_component_clock_is_not_a_tx_target() {
    let burst = |run: &mut ezsdr_kernel::coordinator::RunHandle| {
        run.submit(SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse("start_repeat").unwrap(), target: support::target("radio/tx"), at: None, params: BTreeMap::new() }, Some(&[0u8; 80]))
            .unwrap()
    };
    let port_clock = |rig_clocks: &ezsdr_kernel::time::ClockRegistry, root, origin| {
        let handle = rig_clocks.declare_port_clock(radio_port("tx"), root, ezsdr_kernel::time::Rational::new(1, 1).unwrap()).expect("declared");
        rig_clocks.register_sample_clock(&handle, origin).expect("registered");
    };
    // (a) only a port clock whose idents spell the stream's path: the burst has no transmit clock.
    let rig_a = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let (clocks, root) = (rig_a.clocks.clone(), rig_a.root);
    let mut assembly = rig_a.assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2)));
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    port_clock(&clocks, root, 1_000);
    let entry = burst(&mut run);
    assert!(
        matches!(entry.outcome, Outcome::Rejected { ref violations } if violations.iter().any(|v| v.reason.starts_with("SC-23: ") && v.reason.ends_with("has no running transmit SampleClock"))),
        "{entry:?}"
    );
    let _ = run.finish_checked();
    // (b) the Provider's clock (origin 5 000 000) first, a later port clock (origin 50 000 000, not ended): RS-19's
    // "not before the origin" reads the Provider's clock.
    let rig_b = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let (clocks, root) = (rig_b.clocks.clone(), rig_b.root);
    let mut assembly = rig_b.assembly;
    assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &Probe::new()).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx").with_arm_origin_after(5_000_000)),
    );
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    port_clock(&clocks, root, 50_000_000);
    let entry = burst(&mut run);
    // The chosen instant is the Provider clock's origin: its tick 0, not the port clock's.
    assert_chosen(&entry.outcome, clocks.sample_clock_records().iter().find(|record| record.origin == TimePoint::new(root, 5_000_000)).expect("the Provider's clock").domain, 0);
    let _ = run.finish_checked();
}

#[test]
fn kc_28_an_untimed_burst_waits_for_its_clock_s_origin_without_a_provider_lead() {
    // RS-19: the origin applies to a Provider that declares no min_command_lead too.
    untimed_burst_lands_at_its_clock_s_origin(None);
}

fn untimed_burst_lands_at_its_clock_s_origin(lead_ns: Option<i64>) {
    let probe = Probe::new();
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let clocks = rig.clocks.clone();
    let mut assembly = rig.assembly;
    let mut provider = TestProvider::new("radio", 2);
    if let Some(lead_ns) = lead_ns {
        provider = provider.with_min_command_lead(Duration::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, lead_ns));
    }
    assembly
        .providers
        .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", provider, &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx").with_arm_origin_after(5_000_000)));
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let entry = run
        .submit(SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse("start_repeat").unwrap(), target: support::target("radio/tx"), at: None, params: BTreeMap::new() }, Some(&[0u8; 80]))
        .unwrap();
    assert_chosen(&entry.outcome, record_of(&clocks, "radio/tx").domain, 0);
    assert!(probe.lines().iter().any(|line| line == "p:burst_at:0"), "{:?}", probe.lines());
    let _ = run.finish_checked();
}

#[test]
fn kc_36_attached_disconnect_ends_the_run() {
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    run.disconnect();
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Stopped { cause: StopCause::ClientDisconnect {} } }));
    let manifest = run.finish_checked();
    assert!(manifest.run.transitions.iter().any(|t| matches!(t.state, RunState::Stopping { mode: CleanupMode::Orderly })), "{:?}", manifest.run.transitions);
}

#[test]
fn kc_37_run_child_is_refused() {
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    let entry = run.submit(SessionAction::RunChild { spec_hash: ContentHash::of_bytes(b"child spec"), binding_hash: ContentHash::of_bytes(b"child profile") }, None).unwrap();
    assert!(matches!(entry.outcome, Outcome::Rejected { ref violations }
        if violations.iter().any(|v| v.check == ns("ezsdr.run_child"))));
    let _ = run.finish_checked();
}

#[test]
fn kc_28_a_refused_entry_settles_an_end_requested_before_it() {
    // KC-28 step 6 follows a refused entry too: the client has gone, so the next call cleans up, whatever it asked.
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    run.disconnect_signal()();
    let unknown = SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.nothing").unwrap(), value: Value::from(1), at: None };
    let entry = run.submit(unknown, None).unwrap();
    assert!(matches!(entry.outcome, Outcome::Rejected { .. }), "{:?}", entry.outcome);
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Stopped { cause: StopCause::ClientDisconnect {} } }), "{:?}", run.state());
    let _ = run.finish_checked();
}

#[test]
fn kc_28_a_refused_entry_is_followed_by_a_round() {
    let probe = Probe::new();
    let mut run = session_with_provider(Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    let steps = || probe.lines().iter().filter(|line| line.starts_with("p:step")).count();
    let before = steps();
    let unknown = SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.nothing").unwrap(), value: Value::from(1), at: None };
    assert!(matches!(run.submit(unknown, None).unwrap().outcome, Outcome::Rejected { .. }));
    assert!(steps() > before, "{:?}", probe.lines());
    let _ = run.finish_checked();
}

#[test]
fn kc_29_a_refused_child_settles_an_end_requested_before_it() {
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    run.disconnect_signal()();
    let (entry, child) = run.run_child(&serde_json::json!({ "version": 1, "resources": 3 }), &profile_one(), rig(Pacing::FreeRunning).assembly, &mut |_| {}).unwrap();
    assert!(child.is_none() && matches!(entry.outcome, Outcome::Rejected { .. }), "{:?}", entry.outcome);
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Stopped { cause: StopCause::ClientDisconnect {} } }), "{:?}", run.state());
    let _ = run.finish_checked();
}

#[test]
fn kc_28_stop_run_ends_the_session() {
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    let entry = run.submit(SessionAction::Stop { target: None }, None).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }));
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Stopped { cause: StopCause::Client {} } }));
    let _ = run.finish_checked();
}

#[test]
fn kc_30_a_panicking_module_fails_the_run_not_the_process() {
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).panicking_in_step()));
    let run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Run, .. } }));
    let manifest = run.finish_checked();
    assert!(failure(&manifest).starts_with("KC-30: radio: a Module panicked"));
    assert!(manifest.hash.is_some());
}

#[test]
fn kc_30_a_panic_in_coerce_fails_validate() {
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2).panicking_in_coerce()));
    let run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, .. } }));
    let manifest = run.finish_checked();
    assert!(failure(&manifest).starts_with("KC-30: a Module panicked during validate"));
    assert!(manifest.termination.cleanup_failures.is_empty());
}

#[test]
fn kc_30_device_lost_is_the_kernel_event_and_aborts() {
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).device_lost_at(0)));
    let run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
    let manifest = run.finish_checked();
    let kind = ezsdr_kernel::event::EventKind::parse("ezsdr.DEVICE_LOST").unwrap();
    let source = support::node_source("radio");
    assert!(manifest.events.delivered.iter().any(|event| event.kind == kind && event.source == source && event.severity == ezsdr_kernel::event::Severity::Fatal));
    assert!(manifest.events.counters.iter().any(|row| row.source == source && row.kind == kind && row.count == 1));
    assert!(matches!(manifest.termination.reason, Termination::Stopped {
        cause: StopCause::Policy { event: event_kind }
    } if event_kind == kind));
    assert!(manifest.run.transitions.iter().any(|row| matches!(row.state, RunState::Stopping { mode: ezsdr_kernel::run::CleanupMode::Abort })));
}

#[test]
fn kc_31_mark_artifact_marks_only_artifacts_open_then() {
    let (mut spec, profile) = output_docs();
    spec["policies"] = serde_json::json!({ "failure": { "test.custom": "mark_artifact" } });
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).emitting("test.custom", ezsdr_kernel::event::Severity::Warning, 150).with_wakeups(&[150])),
    );
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).returning_spans(&[(100, 200), (300, 400)])));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let mut run = start_spec_run(&spec, &profile, assembly).unwrap();
    run.advance_to(TimePoint::new(run.now().domain(), 160)).unwrap();
    let manifest = run.finish_checked();
    let kind = ezsdr_kernel::event::EventKind::parse("test.custom").unwrap();
    let rec_artifacts = &manifest.artifacts[&Ident::parse("rec").unwrap()];
    assert_eq!(rec_artifacts[0].id, Ident::parse("rec_0").unwrap());
    assert_eq!(rec_artifacts[0].marks.len(), 1);
    assert_eq!(rec_artifacts[0].marks[0].kind, kind);
    let t = rec_artifacts[0].marks[0].time;
    assert_eq!(t.ticks_in(t.domain()).unwrap(), 150);
    assert!(rec_artifacts[1].marks.is_empty());
}

#[test]
fn kc_30_a_panic_after_a_device_lost_in_one_round_fails_the_run() {
    // #65 (note 25): a DeviceLost first in the round's fault list does not hide a later
    // panic. The Policy lets the lost device continue, so only the panic ends the Run.
    let (mut spec, profile) = output_docs();
    spec["policies"] = serde_json::json!({ "failure": { "ezsdr.DEVICE_LOST": "continue" } });
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).device_lost_at(0)));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).panicking_step_at(0)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Run, .. }));
    let reason = failure(&manifest);
    assert!(reason.starts_with("KC-30: rec: a Module panicked"), "{reason}");
    let lost = ezsdr_kernel::event::EventKind::parse("ezsdr.DEVICE_LOST").unwrap();
    let radio = support::node_source("radio");
    assert!(manifest.events.delivered.iter().any(|e| e.kind == lost && e.source == radio));
}

#[test]
fn kc_32_a_policy_reaction_a_failure_overrode_is_recorded_in_also() {
    // Review of #65: the Policy stops on the lost device, but a panic in the same round
    // ends the Run Failed first (KC-32 keeps the first end); the overridden reaction
    // is recorded beside it, once, not dropped.
    let (mut spec, profile) = output_docs();
    spec["policies"] = serde_json::json!({ "failure": { "ezsdr.DEVICE_LOST": "stop" } });
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).device_lost_at(0)));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).panicking_step_at(0)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Run, .. }));
    assert_eq!(
        manifest.termination.also,
        vec![Termination::Stopped { cause: StopCause::Policy { event: ezsdr_kernel::event::EventKind::parse(ezsdr_kernel::event::EventKind::DEVICE_LOST).unwrap() } }]
    );
}

#[test]
fn kc_32_a_repeated_reaction_is_recorded_once() {
    // The Run fails first; its Provider then emits the same `stop` kind again from
    // `stop`. Each overridden reaction is recorded once, not once per event (KC-32).
    let (mut spec, profile) = output_docs();
    spec["policies"] = serde_json::json!({ "failure": { "test.custom": "stop" } });
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(
            SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)
                .emitting("test.custom", ezsdr_kernel::event::Severity::Warning, 0)
                .emitting_in_stop("test.custom", ezsdr_kernel::event::Severity::Warning),
        ),
    );
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).panicking_step_at(0)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    let custom = ezsdr_kernel::event::EventKind::parse("test.custom").unwrap();
    assert_eq!(manifest.events.delivered.iter().filter(|e| e.kind == custom).count(), 2);
    assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Run, .. }));
    assert_eq!(manifest.termination.also, vec![Termination::Stopped { cause: StopCause::Policy { event: custom } }]);
}

#[test]
fn kc_32_a_later_failure_is_recorded_in_also() {
    // Two instances fail in one round: the first fixes the Termination with its
    // reason, the second is recorded in `also` with its own (KC-30, KC-32).
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).panicking_in_step()));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).panicking_step_at(0)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert!(failure(&manifest).starts_with("KC-30: radio: "), "{}", failure(&manifest));
    let [Termination::Failed { stage: Stage::Run, reason }] = manifest.termination.also.as_slice() else {
        panic!("one later failure: {:?}", manifest.termination.also);
    };
    assert!(reason.starts_with("KC-30: rec: a Module panicked"), "{reason}");
}

#[test]
fn kc_30_a_next_wakeup_panic_in_the_cleanup_drain_is_recorded() {
    // F25 (a): the orderly cleanup drain records an Authority panic in `next_wakeup` as
    // `run_loop` does, rather than reading it as "no wakeup"; the Run's first end
    // stands, and the failure escalates cleanup, so the Sink stops in abort mode
    // (KC-32, RS-6 step 3, RS-10).
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let mut assembly = rig_with_faulting_time(SimAuthority::panicking_next_wakeup).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert_eq!(manifest.termination.also, vec![Termination::Failed { stage: Stage::Run, reason: "KC-30: authority panicked during next_wakeup".to_owned() }]);
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line == "rec:stop:Abort"), "{lines:?}");
}

#[test]
fn kc_30_a_simulation_authority_waking_on_another_root_fails_the_run_naming_ma_29() {
    // MA-29, KC-30: in the Simulation class `next_wakeup` returns an instant on the primary root. One on another root fails the Run `Failed { run }` with that reason, in the loop (`advance_to`) and in the
    // cleanup drain, not later with the Executor's NX-11 "cannot be ordered" error.
    let other = ClockDomainId::local(4_000);
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let mut assembly = rig_with_faulting_time(|authority| authority.waking_on(other)).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let mut run = start_spec_run(&spec, &profile, assembly).unwrap();
    let domain = run.now().domain();
    let error = run.advance_to(TimePoint::new(domain, 10)).expect_err("the loop must end the Run");
    let ezsdr_kernel::coordinator::RunHandleError::Ended { termination: Termination::Failed { stage: Stage::Run, reason } } = error else {
        panic!("advance_to must report Ended with a failed Run: {error:?}");
    };
    assert!(reason.starts_with("KC-30: MA-29:") && reason.contains(&other.to_string()), "{reason}");
    assert!(!probe.lines().iter().any(|line| line.contains("cannot be ordered")), "{:?}", probe.lines());
    let manifest = run.finish_checked();
    assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Run, .. }), "{:?}", manifest.termination);
}

#[test]
fn kc_30_a_next_wakeup_panic_in_the_run_loop_fails_the_run() {
    // KC-30: a panic in the Authority's `next_wakeup` in KC-20's loop ends the Run
    // `Failed { run }` in abort mode — it neither escapes `advance_to` nor reads as
    // "no wakeup" and completes the Run. The cleanup drain's own panic is
    // `kc_30_a_next_wakeup_panic_in_the_cleanup_drain_is_recorded`.
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let mut assembly = rig_with_faulting_time(SimAuthority::panicking_next_wakeup).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let mut run = start_spec_run(&spec, &profile, assembly).unwrap();
    let domain = run.now().domain();
    let error = run.advance_to(TimePoint::new(domain, 10)).expect_err("the loop must end the Run");
    let ezsdr_kernel::coordinator::RunHandleError::Ended { termination } = error else {
        panic!("advance_to must report Ended: {error:?}");
    };
    assert_eq!(termination, Termination::Failed { stage: Stage::Run, reason: "KC-30: authority panicked during next_wakeup".to_owned() });
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line == "rec:stop:Abort"), "{lines:?}");
    let manifest = run.finish_checked();
    assert!(manifest.hash.is_some());
}

#[test]
fn kc_30_a_panic_in_cleanup_is_a_cleanup_failure() {
    // KC-30: a panic in a Module's `cleanup` (which returns nothing) is that step's
    // `CleanupFailure` with the reason "a Module panicked", and the Manifest is still
    // sealed.
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2).panicking_cleanup()));
    let manifest = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap().finish_checked();
    assert!(
        manifest.termination.cleanup_failures.iter().any(|failure| {
            failure.step == ezsdr_kernel::run::CleanupStep::RestoreBaseline
                && failure.fragment.as_ref() == Some(&Ident::parse("radio").unwrap())
                && failure.reason == "a Module panicked"
                && !failure.timed_out
        }),
        "{:?}",
        manifest.termination.cleanup_failures
    );
    assert!(manifest.hash.is_some());
}

/// #66 (note 25): a warning a Provider emits from `stop` is still queued when cleanup
/// reaches step 5 — no round drains after it — and must still mark the artifact open
/// at its instant (RS-30, KC-42).
fn mark_emitted_while_stopping(abort: bool) -> ezsdr_kernel::manifest::Manifest {
    let (mut spec, profile) = output_docs();
    spec["policies"] = serde_json::json!({ "failure": { "test.custom": "mark_artifact" } });
    let probe = Probe::new();
    let mut provider = SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).emitting_in_stop("test.custom", ezsdr_kernel::event::Severity::Warning).with_wakeups(&[150]);
    if abort {
        provider = provider.device_lost_at(150);
    }
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).returning_spans(&[(100, 200), (300, 400)])));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let mut run = start_spec_run(&spec, &profile, assembly).unwrap();
    let _ = run.advance_to(TimePoint::new(run.now().domain(), 160));
    let manifest = run.finish_checked();
    let stopping = manifest.run.transitions.iter().find_map(|row| match row.state {
        RunState::Stopping { mode } => Some(mode),
        _ => None,
    });
    let mode = if abort { ezsdr_kernel::run::CleanupMode::Abort } else { ezsdr_kernel::run::CleanupMode::Orderly };
    assert_eq!(stopping, Some(mode));
    manifest
}

fn assert_marked_at(manifest: &ezsdr_kernel::manifest::Manifest, ticks: i64) {
    let kind = ezsdr_kernel::event::EventKind::parse("test.custom").unwrap();
    let rec_artifacts = &manifest.artifacts[&Ident::parse("rec").unwrap()];
    assert_eq!(rec_artifacts[0].marks.len(), 1, "{:?}", manifest.artifacts);
    assert_eq!(rec_artifacts[0].marks[0].kind, kind);
    let t = rec_artifacts[0].marks[0].time;
    assert_eq!(t.ticks_in(t.domain()).unwrap(), ticks);
    assert!(rec_artifacts[1].marks.is_empty());
}

#[test]
fn kc_42_a_mark_delivered_during_an_orderly_cleanup_reaches_the_artifact() {
    assert_marked_at(&mark_emitted_while_stopping(false), 160);
}

#[test]
fn kc_42_a_mark_delivered_during_an_abort_cleanup_reaches_the_artifact() {
    assert_marked_at(&mark_emitted_while_stopping(true), 150);
}

#[test]
fn kc_42_a_span_in_its_own_clock_bounds_the_marks() {
    // KC-42: an artifact's span is its first `ContinuityMap`'s `first` converted to
    // the primary root and floored, to its last map's `end` converted and rounded up,
    // and a mark applies in `[first, end)`; with no map, or a span or a mark whose own
    // conversion fails, every mark applies. The clock `radio/rx` declares divides the
    // root at 1 root tick per 3 sample ticks, so sample 91 floors to root 30, sample 88
    // rounds up to root 30 and sample 91 rounds up to root 31.
    let (mut spec, mut profile) = output_docs();
    spec["policies"] = serde_json::json!({ "failure": { "test.custom": "mark_artifact" } });
    // A second stepped Provider, whose mark is timed in another root: its own
    // conversion to the primary root fails (KC-42).
    spec["resources"]["aux"] = spec["resources"]["radio"].clone();
    profile["bindings"]["aux"] = profile["bindings"]["radio"].clone();
    profile["bindings"]["radio"]["selector"] = serde_json::json!({ "instance": "radio" });
    profile["bindings"]["aux"]["selector"] = serde_json::json!({ "instance": "aux" });
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(
            SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)
                .declaring("radio/rx", 1, 3)
                .declaring("radio/tx", 2, 1)
                .registering_at_arm("radio/rx")
                .emitting("test.custom", ezsdr_kernel::event::Severity::Warning, 30)
                .with_wakeups(&[30]),
        ),
    );
    assembly.providers.insert(
        Ident::parse("aux").unwrap(),
        Box::new(
            SteppedProvider::new("aux", TestProvider::new("aux", 2), &probe).emitting_in_domain("test.custom", ezsdr_kernel::event::Severity::Warning, 29, ClockDomainId::UTC).with_wakeups(&[29]),
        ),
    );
    assembly.sinks.insert(
        Ident::parse("rec").unwrap(),
        Box::new(RecordingSink::new("rec", &probe).returning_clock_spans(&[
            // `first` is sample 91, floored to root 30: the root mark at 30 is inside.
            (0, &[(91, 120)]),
            // `end` is sample 88, rounded up to root 30, which is exclusive.
            (0, &[(60, 88)]),
            // `end` is sample 91, rounded up to root 31: the root mark at 30 is inside.
            (0, &[(60, 91)]),
            // Two maps: the span runs from the first's `first` (root 15) to the last's
            // `end` (root 54).
            (0, &[(45, 50), (150, 160)]),
            // Sample clock 1, which the registry never registered: the span's
            // conversion fails, so every mark applies.
            (1, &[(0, 0)]),
            // No map at all: every mark applies.
            (0, &[]),
        ])),
    );
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let mut run = start_spec_run(&spec, &profile, assembly).unwrap();
    let domain = run.now().domain();
    let _ = run.advance_to(TimePoint::new(domain, 30));
    let manifest = run.finish_checked();
    let kind = ezsdr_kernel::event::EventKind::parse("test.custom").unwrap();
    let artifacts = &manifest.artifacts[&Ident::parse("rec").unwrap()];
    assert_eq!(artifacts.len(), 6, "{artifacts:?}");
    let marks_of = |index: usize| {
        let mut marks: Vec<(ClockDomainId, i64)> = artifacts[index]
            .marks
            .iter()
            .map(|mark| {
                assert_eq!(mark.kind, kind);
                let domain = mark.time.domain();
                (domain, mark.time.ticks_in(domain).unwrap())
            })
            .collect();
        marks.sort();
        marks
    };
    let utc = (ClockDomainId::UTC, 29);
    let mut both = vec![utc, (domain, 30)];
    both.sort();
    for index in [0, 2, 3, 4, 5] {
        assert_eq!(marks_of(index), both, "artifact {index}");
    }
    assert_eq!(marks_of(1), vec![utc], "artifact 1: the span's end is exclusive");
}

#[test]
fn rs_36_a_dropped_stopping_body_ends_the_run() {
    // Review U, TG-U1: the ring filled by one step, then a hot-path `DEVICE_LOST` whose
    // body is dropped. Only the escalation flag can end the Run (RS-36, KC-31).
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(
            SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)
                .emitting("ezsdr.DEVICE_LOST", ezsdr_kernel::event::Severity::Fatal, 150)
                .flooding(ezsdr_kernel::coordinator::EVENT_RING_DEPTH)
                .with_wakeups(&[150]),
        ),
    );
    let mut run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
    let root = run.now().domain();
    let _ = run.advance_to(TimePoint::new(root, 160));
    let manifest = run.finish_checked();
    let kind = ezsdr_kernel::event::EventKind::parse("ezsdr.DEVICE_LOST").unwrap();
    let source = support::node_source("radio");
    assert!(!manifest.events.delivered.iter().any(|event| event.kind == kind));
    // RS-35: the meta-event is stamped at the drain after the round at 150, on the
    // primary root, with the Kernel as its source.
    assert!(
        manifest.events.delivered.iter().any(|event| event.kind.as_str() == "ezsdr.EVENTS_DROPPED"
            && event.payload == serde_json::json!({ "kind": "ezsdr.DEVICE_LOST", "count": 1 })
            && event.time == TimePoint::new(root, 150)
            && event.source == EventSource::Kernel {}),
        "{:?}",
        manifest.events.delivered
    );
    assert!(manifest.events.counters.iter().any(|row| row.source == source && row.kind == kind && row.count == 1));
    assert!(matches!(&manifest.termination.reason, Termination::Stopped {
        cause: StopCause::Policy { event: event_kind }
    } if *event_kind == kind));
    assert!(manifest.run.transitions.iter().any(|row| matches!(row.state, RunState::Stopping { mode: ezsdr_kernel::run::CleanupMode::Abort })));
    // RS-34a: the 4096 `test.custom` bodies exceed N = 1 000; the row says so, and the identity holds for every row.
    assert_eq!(tally(counter(&manifest, &source, "test.custom")), (4096, 0, 3096));
    assert_eq!(tally(counter(&manifest, &source, "ezsdr.DEVICE_LOST")), (1, 1, 0), "the dropped body is told by `dropped`, not `omitted`");
    assert_eq!(bodies(&manifest, EventKind::EVENTS_OMITTED).len(), 1);
    support::assert_row_identity(&manifest);
}

#[test]
fn kc_32_an_abort_during_orderly_escalates_and_is_recorded() {
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).with_tail(1).device_lost_at(10)));
    let run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
    let manifest = run.finish_checked();
    assert!(manifest.run.transitions.iter().any(|row| matches!(row.state, RunState::Stopping { mode: ezsdr_kernel::run::CleanupMode::Orderly })));
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }));
    assert_eq!(
        manifest.termination.also,
        vec![Termination::Stopped { cause: StopCause::Policy { event: ezsdr_kernel::event::EventKind::parse(ezsdr_kernel::event::EventKind::DEVICE_LOST).unwrap() } }]
    );
    assert!(probe.lines().iter().any(|line| line == "p:cleanup"));
}

#[test]
fn kc_32_a_module_abort_during_an_orderly_cleanup_escalates_and_is_recorded() {
    // The client stops the Run; an Executor then submits `Abort` from its orderly
    // `stop`. The abort escalates the cleanup and is recorded in `also` (KC-32, RS-10).
    let (spec, profile) = executor_docs();
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).aborting_in_orderly_stop("late")));
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert_eq!(manifest.termination.also, vec![Termination::Stopped { cause: StopCause::Abort { message: "late".to_owned() } }]);
}

#[test]
fn kc_32_a_reaction_equal_to_the_first_end_is_not_recorded() {
    // The Policy's `stop` reaction ends the Run; the Provider emits the same kind again
    // from `stop`. A request equal to the Termination says nothing new (KC-32).
    let (mut spec, profile) = output_docs();
    spec["policies"] = serde_json::json!({ "failure": { "test.custom": "stop" } });
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(
            SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)
                .emitting("test.custom", ezsdr_kernel::event::Severity::Warning, 0)
                .emitting_in_stop("test.custom", ezsdr_kernel::event::Severity::Warning),
        ),
    );
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    let custom = ezsdr_kernel::event::EventKind::parse("test.custom").unwrap();
    assert_eq!(manifest.events.delivered.iter().filter(|e| e.kind == custom).count(), 2);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: custom } });
    assert!(manifest.termination.also.is_empty(), "{:?}", manifest.termination.also);
}

#[test]
fn kc_39_every_instance_is_stopped_before_it_is_cleaned_up() {
    let (mut spec, mut profile) = output_docs();
    let mut component = support::recorder_component(support::cf32());
    component.id = Ident::parse("c1").unwrap();
    component.implementation.id = "c1".to_owned();
    spec["graph"] = serde_json::json!({ "components": { "c1": component } });
    profile["bindings"]["exec"] = serde_json::json!({
        "module": { "id": "ezsdr.test.executor", "version": { "major": 1, "minor": 0, "patch": 0 } }
    });
    profile["placements"]["islands"] = serde_json::json!([
        { "id": { "node": 0, "local": 0 }, "executor": "exec",
          "components": [{ "component": "c1", "memory_domain": { "node": 0, "local": 0 } }] }
    ]);
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe)));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    let manifest = run.finish_checked();
    let lines = probe.lines();
    for name in ["p", "x", "rec"] {
        let stop = lines.iter().position(|line| line.starts_with(&format!("{name}:stop:"))).unwrap();
        let cleanup = lines.iter().position(|line| line == &format!("{name}:cleanup")).unwrap();
        assert!(stop < cleanup, "{name}: stop index {stop}, cleanup index {cleanup}");
    }
    assert!(manifest.artifacts.values().flatten().any(|artifact| artifact.id == Ident::parse("rec_0").unwrap()));
}

#[test]
fn kc_41_a_failing_sink_stop_is_a_cleanup_failure() {
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).failing_stop()));
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert!(
        manifest
            .termination
            .cleanup_failures
            .iter()
            .any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::DrainAndStopConsumers && failure.fragment.as_ref() == Some(&Ident::parse("rec").unwrap()))
    );
    // MA-26: the artifacts the Sink had finished stay in the Manifest beside the failure.
    let kept: Vec<&str> = manifest.artifacts[&Ident::parse("rec").unwrap()].iter().map(|artifact| artifact.id.as_str()).collect();
    assert_eq!(kept, ["rec_0"]);
}

#[test]
fn kc_44_a_wedged_step_does_not_prevent_the_manifest() {
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).wedged_in_stop()));
    let run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
    let started = std::time::Instant::now();
    let manifest = run.finish_checked();
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    assert!(manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::StopProviders && failure.timed_out));
    assert!(manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::WriteManifest && failure.reason.starts_with("KC-44")));
    assert!(manifest.hash.is_some());
}

#[test]
fn kc_44_a_wedged_provider_stop_does_not_block_other_cleanup() {
    let (mut spec, mut profile) = output_docs();
    let aux_resource = spec["resources"]["radio"].clone();
    spec["resources"]["aux"] = aux_resource;
    let aux_binding = profile["bindings"]["radio"].clone();
    profile["bindings"]["aux"] = aux_binding;
    profile["bindings"]["radio"]["selector"] = serde_json::json!({ "instance": "radio" });
    profile["bindings"]["aux"]["selector"] = serde_json::json!({ "instance": "aux" });

    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    let wedged = TestProvider::new("radio", 2).with_profile("test", ezsdr_kernel::module_api::Version::new(1, 2, 0));
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("wedged", wedged, &probe).wedged_in_stop()));
    assembly.providers.insert(Ident::parse("aux").unwrap(), Box::new(SteppedProvider::new("healthy", TestProvider::new("aux", 2), &probe).with_wakeups(&[1])));

    let started = std::time::Instant::now();
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert!(started.elapsed() < std::time::Duration::from_millis(ezsdr_kernel::run::DEFAULT_CLEANUP_DEADLINE_MS * 2));

    let lines = probe.lines();
    assert!(
        lines.iter().any(|line| line == "rec:stop:Orderly"),
        "{lines:?}; failure: {:?}; termination: {:?}; failures: {:?}",
        failure(&manifest),
        manifest.termination.reason,
        manifest.termination.cleanup_failures,
    );
    let healthy_step = lines.iter().position(|line| line == "healthy:step:1").expect("the drain must step the healthy Provider");
    let sink_stop = lines.iter().position(|line| line == "rec:stop:Orderly").expect("the Sink must stop after the drain");
    assert!(healthy_step < sink_stop, "{lines:?}");
    assert!(lines.iter().any(|line| line == "healthy:cleanup"), "{lines:?}");
    assert!(lines.iter().any(|line| line == "rec:cleanup"), "{lines:?}");
    assert!(manifest.artifacts.values().flatten().any(|artifact| artifact.id == Ident::parse("rec_0").unwrap()));
    // KC-45: the wedged instance is held, and its profile is the one admission read.
    let ran: Vec<_> = manifest.modules.iter().filter_map(|entry| entry.profile.as_ref()).map(|profile| (profile.name.as_str(), profile.version.to_string())).collect();
    assert_eq!(ran, [("test", "1.2.0".to_owned())]);
    assert!(
        manifest
            .termination
            .cleanup_failures
            .iter()
            .any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::StopProviders && failure.fragment.as_ref() == Some(&Ident::parse("radio").unwrap()) && failure.timed_out)
    );
    assert!(
        manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::RestoreBaseline
            && failure.fragment.as_ref() == Some(&Ident::parse("radio").unwrap())
            && failure.reason.starts_with("KC-39:"))
    );
}

#[test]
fn kc_45_manifest_fields() {
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let fidelity = ezsdr_kernel::module_api::Fidelity { timing: ezsdr_kernel::module_api::EnvelopeFidelity::Envelope, ..ezsdr_kernel::module_api::Fidelity::NONE };
    let mut assembly = output_assembly(&probe, Some(100), None);
    assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(
            SteppedProvider::new("p", TestProvider::new("radio", 2).with_fidelity(fidelity).with_section("ezsdr.test.provider.details", serde_json::json!({"samples": 1})), &probe)
                .publishing_every(100),
        ),
    );
    let mut run = start_spec_run(&spec, &profile, assembly).unwrap();
    let id = run.id();
    run.advance_to(TimePoint::new(run.now().domain(), 350)).unwrap();
    let manifest = run.finish_checked();
    assert_eq!(manifest.run.kind, ezsdr_kernel::manifest::RunKind::Spec);
    assert!(manifest.run.parent.is_none());
    assert_eq!(manifest.run.id, id);
    assert_eq!(manifest.run.execution_class, Some(ezsdr_kernel::module_api::ExecutionClass::Simulation));
    assert!(manifest.run.deterministic);
    assert_eq!(manifest.run.fidelity.timing, ezsdr_kernel::module_api::EnvelopeFidelity::Envelope);
    assert!(
        manifest
            .events
            .counters
            .iter()
            .any(|row| row.source == EventSource::Output { output: Ident::parse("rec").unwrap() } && row.kind == ezsdr_kernel::event::EventKind::parse("ezsdr.DEVICE_LOST").unwrap() && row.count == 0)
    );
    assert!(manifest.events.counters.iter().any(|row| row.source == EventSource::Kernel {} && row.kind == ezsdr_kernel::event::EventKind::parse("ezsdr.STEP_LIVELOCK").unwrap() && row.count == 0));
    assert!(manifest.policy.is_some() && manifest.plan.is_some());
    assert_eq!(manifest.prepare.reports.len(), 2);
    for module in ["ezsdr.test.provider", "ezsdr.test.sink", "ezsdr.test.link"] {
        assert!(manifest.modules.iter().any(|entry| entry.module.id.as_str() == module && entry.impl_hash.is_some()));
    }
    assert_eq!(manifest.vocabularies[&ns("test")], ezsdr_kernel::module_api::Version::new(1, 0, 0));
    // One typed record per created link, naming its `plan.links` entry, which holds
    // its endpoints; the Kernel writes no `ezsdr.*` section of its own (KC-45).
    let plan = manifest.plan.as_ref().unwrap();
    assert_eq!(manifest.links, vec![ezsdr_kernel::manifest::LinkRecord { link: plan.links[0].id, drops: Some(0) }]);
    assert_eq!(serde_json::to_value(&plan.links[0].from).unwrap(), serde_json::json!({"component": "radio", "port": "rx"}));
    assert!(manifest.sections.iter().all(|section| !section.name.as_str().starts_with("ezsdr.") || section.name.as_str().starts_with("ezsdr.test.")), "{:?}", manifest.sections);
    assert!(serde_json::to_value(&manifest).unwrap().get("lease").is_none(), "no Lease in a Manifest");
    assert_eq!(manifest.section(&support::node_source("radio"), "ezsdr.test.provider.details").unwrap()["samples"], 1);
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }));
}

/// A Spec Run with two links: the graph link `radio.rx -> c1.in` (capacity 1, placement first) and the feed `radio.rx -> rec.in`, and the Executor `exec` hosting `c1` (SC-20).
fn two_link_docs() -> (serde_json::Value, serde_json::Value) {
    let (mut spec, mut profile) = output_docs();
    let mut component = support::recorder_component(support::cf32());
    component.id = Ident::parse("c1").unwrap();
    component.implementation.id = "c1".to_owned();
    spec["graph"] = serde_json::json!({
        "components": { "c1": component },
        "links": [{
            "from": { "component": "radio", "port": "rx" },
            "to": { "component": "c1", "port": "in" },
            "policy": "drop_oldest", "capacity": 1
        }]
    });
    profile["bindings"]["exec"] = serde_json::json!({
        "module": { "id": "ezsdr.test.executor", "version": { "major": 1, "minor": 0, "patch": 0 } }
    });
    profile["placements"]["islands"] = serde_json::json!([
        { "id": { "node": 0, "local": 0 }, "executor": "exec",
          "components": [{ "component": "c1", "memory_domain": { "node": 0, "local": 0 } }] }
    ]);
    // `create_links` finds a placement by its two ends, so the graph link needs its own
    // ahead of the feed's.
    profile["placements"]["links"].as_array_mut().unwrap().insert(
        0,
        serde_json::json!({
            "link": { "id": "ezsdr.test.link", "version": { "major": 1, "minor": 0, "patch": 0 } },
            "from": { "component": "radio", "port": "rx" },
            "to": { "component": "c1", "port": "in" }
        }),
    );
    (spec, profile)
}

/// The K rig (KC-8, RM-38, SC-20a): two Providers in one Run. `left`'s `rx` port carries a
/// `Block` StreamOut link to `c1` beside the drop-class feed to `rec`; `right` carries its own
/// drop-class feed to `rec2`, so both Providers have a StreamOut link and only `left`'s is
/// `Block`. A Provider's own one-`Block`-link rule (RM-38) is the Provider's, not the Kernel's:
/// the double Provider accepts every link.
fn block_link_docs() -> (serde_json::Value, serde_json::Value) {
    let (mut spec, mut profile) = distinct_resource_docs(&["left", "right"]);
    let mut component = support::recorder_component(support::cf32());
    component.id = Ident::parse("c1").unwrap();
    component.implementation.id = "c1".to_owned();
    spec["outputs"] = serde_json::json!([
        {
            "id": "rec", "kind": "test.capture", "params": {},
            "feed": { "port": { "component": "left", "port": "rx" }, "policy": "drop_oldest", "capacity": 4 }
        },
        {
            "id": "rec2", "kind": "test.capture", "params": {},
            "feed": { "port": { "component": "right", "port": "rx" }, "policy": "drop_oldest", "capacity": 4 }
        }
    ]);
    spec["graph"] = serde_json::json!({
        "components": { "c1": component },
        "links": [{
            "from": { "component": "left", "port": "rx" },
            "to": { "component": "c1", "port": "in" },
            "policy": "block", "capacity": 1
        }]
    });
    profile["bindings"]["rec"] = serde_json::json!({
        "module": { "id": "ezsdr.test.sink", "version": { "major": 1, "minor": 0, "patch": 0 } }
    });
    profile["bindings"]["rec2"] = serde_json::json!({
        "module": { "id": "ezsdr.test.sink", "version": { "major": 1, "minor": 0, "patch": 0 } }
    });
    profile["bindings"]["exec"] = serde_json::json!({
        "module": { "id": "ezsdr.test.executor", "version": { "major": 1, "minor": 0, "patch": 0 } }
    });
    profile["placements"] = serde_json::json!({
        "links": [
            {
                "link": { "id": "ezsdr.test.link", "version": { "major": 1, "minor": 0, "patch": 0 } },
                "from": { "component": "left", "port": "rx" },
                "to": { "component": "c1", "port": "in" }
            },
            {
                "link": { "id": "ezsdr.test.link", "version": { "major": 1, "minor": 0, "patch": 0 } },
                "from": { "component": "left", "port": "rx" },
                "to": { "component": "rec", "port": "in" }
            },
            {
                "link": { "id": "ezsdr.test.link", "version": { "major": 1, "minor": 0, "patch": 0 } },
                "from": { "component": "right", "port": "rx" },
                "to": { "component": "rec2", "port": "in" }
            }
        ],
        "islands": [
            { "id": { "node": 0, "local": 0 }, "executor": "exec",
              "components": [{ "component": "c1", "memory_domain": { "node": 0, "local": 0 } }] }
        ]
    });
    (spec, profile)
}

/// Both Providers of [`block_link_docs`], and what `left` emits at tick 150 from its child node.
fn block_link_assembly(probe: &Probe) -> Assembly {
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(
        Ident::parse("left").unwrap(),
        Box::new(
            SteppedProvider::new("left", TestProvider::new("left", 2), probe)
                .emitting_at("0", ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE, ezsdr_kernel::event::Severity::Warning, 150)
                .with_wakeups(&[150]),
        ),
    );
    assembly.providers.insert(Ident::parse("right").unwrap(), Box::new(SteppedProvider::new("right", TestProvider::new("right", 2), probe)));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", probe)));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", probe)));
    assembly.sinks.insert(Ident::parse("rec2").unwrap(), Box::new(RecordingSink::new("rec2", probe)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(probe)));
    assembly
}

fn link_backpressure_row(manifest: &ezsdr_kernel::manifest::Manifest, node: &str) -> Option<u64> {
    let kind = ezsdr_kernel::event::EventKind::parse(ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).unwrap();
    manifest.events.counters.iter().find(|row| row.source == support::node_source(node) && row.kind == kind).map(|row| row.count)
}

#[test]
fn kc_08_a_provider_with_a_block_link_has_a_link_backpressure_row_at_every_node() {
    // KC-8, RS-27, RM-38: a Provider whose attached StreamOut link is `Block` emits
    // `ezsdr.LINK_BACKPRESSURE` from its stream's node, so every node of its tree has the pair
    // and the count lands in that row — not in RS-33's `unforeseen` fallback.
    let (spec, profile) = block_link_docs();
    let probe = Probe::new();
    let mut run = start_spec_run(&spec, &profile, block_link_assembly(&probe)).unwrap();
    let _ = run.advance_to(TimePoint::new(run.now().domain(), 160));
    let manifest = run.finish_checked();
    assert_eq!(link_backpressure_row(&manifest, "left/0"), Some(1), "the child node's planned row counts the event");
    for node in ["left", "left/1"] {
        assert_eq!(link_backpressure_row(&manifest, node), Some(0), "{node}: every node of the tree has the row");
    }
    assert!(
        manifest.events.counters.iter().filter(|row| row.source == EventSource::Unforeseen {}).all(|row| row.count == 0),
        "the event is planned, so no unforeseen row counts it: {:?}",
        manifest.events.counters.iter().filter(|row| row.source == EventSource::Unforeseen {}).collect::<Vec<_>>()
    );
}

#[test]
fn kc_08_a_provider_without_a_block_link_has_no_link_backpressure_row() {
    // KC-8 (RM-38's narrow registration): the same Run's `right` Provider has a drop-class
    // StreamOut link of its own and no `Block` one, so no node of its tree has the pair — a
    // registration that took "any Provider with a StreamOut whenever any `Block` exists" would
    // give it one, and a zero row there would count an emission the Kernel never planned. With
    // only drop-class links, no `Node` source has the row at all (the Kernel's own planned row
    // aside).
    let kind = ezsdr_kernel::event::EventKind::parse(ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).unwrap();
    let (spec, profile) = block_link_docs();
    let probe = Probe::new();
    let mut run = start_spec_run(&spec, &profile, block_link_assembly(&probe)).unwrap();
    let _ = run.advance_to(TimePoint::new(run.now().domain(), 160));
    let manifest = run.finish_checked();
    assert!(probe.lines().iter().any(|line| line == "link:create:right.rx->rec2.in"), "`right` has a StreamOut link of its own to leave unregistered: {:?}", probe.lines());
    for node in ["right", "right/0", "right/1"] {
        assert_eq!(link_backpressure_row(&manifest, node), None, "{node}: no row without a `Block` link");
    }
    // The left Provider's rows exist in the same Run, so the comparison is of the registration,
    // not of a table the Kernel never built.
    assert_eq!(link_backpressure_row(&manifest, "left/0"), Some(1));

    // Only drop-class links: no `Node` source has the row.
    let (spec, profile) = two_link_docs();
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe)));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    let manifest = run.finish_checked();
    let node_rows: Vec<_> = manifest.events.counters.iter().filter(|row| row.kind == kind && matches!(row.source, EventSource::Node { .. })).collect();
    assert!(node_rows.is_empty(), "no `Node` source holds an unplanned pair: {node_rows:?}");
}

#[test]
fn kc_08_a_link_whose_policy_panics_is_not_called_by_the_registration() {
    // KC-8, KC-30: the registration reads the policy from the validated link declaration, never
    // from `DataLink::policy()`, which is a Module call outside the registration's panic
    // containment. The Run starts, registers the `Block`-declared link's row and ends normally;
    // a registration that asked the Link would unwind the test here instead.
    let (spec, profile) = block_link_docs();
    let probe = Probe::new();
    let mut assembly = block_link_assembly(&probe);
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe).panicking_policy()));
    let mut run = start_spec_run(&spec, &profile, assembly).expect("the Run starts without unwinding");
    let _ = run.advance_to(TimePoint::new(run.now().domain(), 160));
    let manifest = run.finish_checked();
    assert!(probe.lines().iter().any(|line| line == "link:create:left.rx->c1.in"), "the `Block` link was created by the panicking Link: {:?}", probe.lines());
    assert!(!probe.lines().iter().any(|line| line.starts_with("link:policy")), "the registration never asked the Link for its policy: {:?}", probe.lines());
    assert_eq!(link_backpressure_row(&manifest, "left/0"), Some(1), "the declaration's `block` decides the row: the event reaches its planned row");
    for node in ["left", "left/1"] {
        assert_eq!(link_backpressure_row(&manifest, node), Some(0), "{node}: every node of the tree has the row");
    }
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }), "no stage failed: {:?}", manifest.termination.reason);
    assert!(manifest.termination.cleanup_failures.is_empty(), "no KC-30 failure was recorded: {:?}", manifest.termination.cleanup_failures);
}

#[test]
fn kc_08_a_provider_s_link_backpressure_follows_the_policy_table() {
    // RS-27, RS-28: the Spec's `failure` table reaches a Provider-emitted
    // `ezsdr.LINK_BACKPRESSURE` like any other kind; `stop` ends the Run orderly
    // (`Stopped { Policy { .. } }`), and a control-path body is not dropped.
    let (mut spec, profile) = block_link_docs();
    spec["policies"] = serde_json::json!({ "failure": { "ezsdr.LINK_BACKPRESSURE": "stop" } });
    let probe = Probe::new();
    let mut run = start_spec_run(&spec, &profile, block_link_assembly(&probe)).unwrap();
    let _ = run.advance_to(TimePoint::new(run.now().domain(), 160));
    let manifest = run.finish_checked();
    let kind = ezsdr_kernel::event::EventKind::parse(ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).unwrap();
    assert!(
        manifest.events.delivered.iter().any(|event| event.kind == kind && event.source == support::node_source("left/0")),
        "the control-path body reaches the Run: {:?}",
        manifest.events.delivered
    );
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { ref event } } if *event == kind), "{:?}", manifest.termination.reason);
    assert!(manifest.run.transitions.iter().any(|row| matches!(row.state, RunState::Stopping { mode: CleanupMode::Orderly })), "a policy stop is orderly: {:?}", manifest.run.transitions);
}

#[test]
fn kc_08_a_link_backpressure_event_marks_the_open_artifact() {
    // RS-27, RS-30: with no override, the default reaction (continue + mark artifact) reaches a
    // Provider-emitted event: an artifact open at the event's instant records the mark, and one
    // whose span does not cover it records none.
    let (spec, profile) = block_link_docs();
    let probe = Probe::new();
    let mut assembly = block_link_assembly(&probe);
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).returning_spans(&[(100, 200), (300, 400)])));
    let mut run = start_spec_run(&spec, &profile, assembly).unwrap();
    let _ = run.advance_to(TimePoint::new(run.now().domain(), 160));
    let manifest = run.finish_checked();
    let kind = ezsdr_kernel::event::EventKind::parse(ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).unwrap();
    let artifacts = &manifest.artifacts[&Ident::parse("rec").unwrap()];
    assert_eq!(artifacts.len(), 2, "{artifacts:?}");
    assert_eq!(artifacts[0].marks.len(), 1, "the span (100, 200) is open at the event's instant: {:?}", artifacts[0].marks);
    assert_eq!(artifacts[0].marks[0].kind, kind);
    let at = artifacts[0].marks[0].time;
    assert_eq!(at.ticks_in(at.domain()).unwrap(), 150, "the mark is at the event's time");
    assert!(artifacts[1].marks.is_empty(), "the span (300, 400) is not open then");
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }), "the default reaction does not stop the Run");
}

#[test]
fn ka_18_nonzero_link_drops_reach_the_manifest() {
    // SC-20: the Manifest's `links` is `shared.links` and step 6's `link_drops` zipped by
    // index, so a record must carry **its own** link's count. One link cannot tell that
    // apart from a record that always reads the first: the Plan here has two, and only
    // the Island's drops.
    // The feed keeps `output_docs`'s capacity of 4, so only the Island's link drops.
    let (spec, profile) = two_link_docs();
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe).seeding_one_drop_into("c1")));
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    let manifest = run.finish_checked();
    let plan = manifest.plan.as_ref().expect("the plan reached the Manifest").links.clone();
    assert_eq!(plan.len(), 2);
    assert_eq!(manifest.links.len(), 2);
    for (i, record) in manifest.links.iter().enumerate() {
        assert_eq!(record.link, plan[i].id, "record {i} names its own plan link");
    }
    assert_eq!(manifest.links[0].drops, Some(1));
    assert_eq!(manifest.links[1].drops, Some(0));
}

#[test]
fn kc_45_sample_clocks_and_domains_are_recorded() {
    let rig = rig(ezsdr_kernel::module_api::Pacing::FreeRunning);
    let clocks = rig.clocks.clone();
    let mut assembly = rig.assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("dev", 2), &Probe::new()).declaring("dev/rx", 10, 1).registering_at_arm("dev/rx")));
    let manifest = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap().finish_checked();
    assert_eq!(manifest.clocks.sample_clocks.len(), 1);
    assert_eq!(manifest.clocks.sample_clocks[0].stream(), Some(&ezsdr_kernel::id::ResourceId::parse("dev/rx").unwrap()));
    assert_eq!(manifest.clocks.domains, clocks.domains());
    assert!(manifest.clocks.relations.is_empty());
}

#[test]
fn kc_45_a_provider_section_outside_its_namespace_is_a_cleanup_failure() {
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2).with_section("other.ns", serde_json::json!({}))));
    let manifest = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap().finish_checked();
    assert!(manifest.sections.iter().all(|section| section.name.as_str() != "other.ns"));
    assert!(manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::WriteManifest && failure.reason.starts_with("KC-44")));
}

#[test]
fn kc_24_a_module_update_is_not_coerced_by_the_kernel() {
    let (spec, profile) = executor_docs();
    let probe = Probe::new();
    let provider = TestProvider::new("radio", 2);
    let coerce_calls = provider.coerce_calls.clone();
    let coerce_calls_at_submit = Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));
    let action = Action::UpdateParameter {
        target: support::target("radio"),
        key: Key::parse("test.gain").unwrap(),
        value: Value::num(3.0).unwrap(),
        class: ezsdr_kernel::module_api::UpdateClass::HardwareTimed,
        at: None,
    };
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", provider, &probe)));
    assembly
        .executors
        .insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting(action).snapshot_coercions_before_submit(coerce_calls.clone(), coerce_calls_at_submit.clone())));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    let manifest = run.finish_checked();
    assert!(probe.lines().iter().any(|line| line.starts_with("x:submit:ok:")));
    let coerce_calls_at_submit = coerce_calls_at_submit.load(std::sync::atomic::Ordering::SeqCst);
    assert_ne!(coerce_calls_at_submit, u64::MAX);
    assert_eq!(coerce_calls.load(std::sync::atomic::Ordering::SeqCst), coerce_calls_at_submit, "the Module-origin Action must not invoke Provider::coerce",);
    assert!(probe.lines().iter().any(|line| line.starts_with("p:action:UpdateParameter:radio@")));
    assert!(manifest.termination.cleanup_failures.is_empty());
}

#[test]
fn kc_24_a_module_update_must_state_its_providers_declared_class() {
    for component_shadow in [false, true] {
        let (mut spec, profile) = executor_docs();
        if component_shadow {
            spec["graph"]["components"]["c1"]["params"] = serde_json::json!([{
                "key": "test.gain", "schema": {"type": "number"},
                "update_class": "cold", "default": 0.0
            }]);
        }
        let probe = Probe::new();
        let action = Action::UpdateParameter {
            target: support::target("radio"),
            key: Key::parse("test.gain").unwrap(),
            value: Value::num(3.0).unwrap(),
            class: ezsdr_kernel::module_api::UpdateClass::Cold,
            at: None,
        };
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
        assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting(action)));
        let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
        assert!(probe.lines().iter().any(|line| line.starts_with("x:submit:err:ezsdr.update_class:RS-52: update states") && line.contains("which declares")));
        assert!(!probe.lines().iter().any(|line| line.starts_with("p:action:UpdateParameter:")));
        assert!(manifest.termination.cleanup_failures.is_empty());
    }
}

#[test]
fn kc_30_a_panicking_link_descriptor_fails_plan_without_unwinding() {
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe).panicking_descriptor()));
    let run = start_spec_run(&spec, &profile, assembly).expect("entry returns a Run");
    let manifest = run.finish_checked();
    assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Plan, .. }));
    assert!(failure(&manifest).starts_with("KC-30: a Module panicked during plan"));
}

#[test]
fn kc_08_an_executor_event_from_a_second_island_has_its_own_counter() {
    let (mut spec, mut profile) = executor_docs();
    let mut second = spec["graph"]["components"]["c1"].clone();
    second["id"] = serde_json::json!("c2");
    second["impl"]["id"] = serde_json::json!("c2");
    spec["graph"]["components"]["c2"] = second;
    profile["placements"]["islands"].as_array_mut().unwrap().push(serde_json::json!({
        "id": { "node": 0, "local": 1 }, "executor": "exec",
        "components": [{ "component": "c2", "memory_domain": { "node": 0, "local": 0 } }]
    }));
    let island_1 = EventSource::Island { island: ezsdr_kernel::id::IslandId { node: ezsdr_kernel::id::NodeId::LOCAL, local: 1 } };
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly = with_provider(assembly, "radio", "radio");
    assembly
        .executors
        .insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).emitting_from(island_1.clone(), "test.custom", ezsdr_kernel::event::Severity::Info).checking_event_views()));
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert!(
        manifest.events.counters.iter().any(|row| row.source == island_1 && row.kind.as_str() == "test.custom" && row.count == 1),
        "counters: {:?}; delivered: {:?}",
        manifest.events.counters,
        manifest.events.delivered
    );
    assert!(!manifest.events.counters.iter().any(|row| row.source == EventSource::Unforeseen {} && row.kind.as_str() == "test.custom" && row.count > 0));
    // Item 3 (Sol review P1-1): the two fragments of one Executor were prepared with
    // one view each, and those views refuse each other's handle — the previous view
    // takes its own, neither takes the other's.
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line == "events_cross:x:own=true:previous_refuses_current=true:current_refuses_previous=true"), "{lines:?}");
}

#[test]
fn kc_45_a_rejected_admission_is_kept_in_the_manifest() {
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 1)));
    let manifest = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap().finish_checked();
    assert!(!manifest.admission.is_admitted());
    assert!(!manifest.admission.rejected.is_empty());
}

#[test]
fn kc_24_a_prepare_abort_stops_before_arm_and_start() {
    let probe = Probe::new();
    let (spec, profile) = output_docs();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).aborting_in_prepare("prepare requested abort")));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    assert!(matches!(run.state(), RunState::CleanedUp {
        termination: Termination::Stopped { cause: StopCause::Abort { message: ref cause } }
    } if cause == "prepare requested abort"));
    let lines = probe.lines();
    assert!(!lines.iter().any(|line| line == "rec:prepare:rec"));
    assert!(!lines.iter().any(|line| line == "p:arm" || line.starts_with("p:start")));
}

#[test]
fn ka_13_an_invalid_provider_namespace_without_sections_is_not_a_failure() {
    let mut profile = profile_one();
    profile["bindings"]["radio"]["module"]["id"] = serde_json::json!("TestProvider");
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_non_namespace_provider();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2).with_module(mref("TestProvider"))));
    let manifest = start_spec_run(&spec_one(), &profile, assembly).unwrap().finish_checked();
    assert!(!manifest.termination.cleanup_failures.iter().any(|failure| failure.reason.contains("Module id TestProvider is not a Namespace")));
}

#[test]
fn rs_39_a_section_from_an_instance_whose_id_is_not_a_namespace_is_a_cleanup_failure() {
    // The other branch of RS-39 for such an instance: no sections is no failure
    // (`ka_13_…`), but a section it hands in is refused — the writer has no namespace to
    // be under — and recorded as a cleanup failure, so a reader of the Manifest sees
    // that the Module's section is missing rather than assuming it wrote nothing.
    let mut profile = profile_one();
    profile["bindings"]["radio"]["module"]["id"] = serde_json::json!("TestProvider");
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_non_namespace_provider();
    assembly
        .providers
        .insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2).with_module(mref("TestProvider")).with_section("test.provider.details", serde_json::json!({ "samples": 1 }))));
    let manifest = start_spec_run(&spec_one(), &profile, assembly).unwrap().finish_checked();
    assert!(manifest.sections.is_empty(), "{:?}", manifest.sections);
    assert!(manifest.termination.cleanup_failures.iter().any(|failure| failure.reason.contains("Module id TestProvider is not a Namespace")), "{:?}", manifest.termination.cleanup_failures);
}

#[test]
fn ka_18_a_failed_link_drop_snapshot_is_unknown_not_zero() {
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe).panicking_drops()));
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert_eq!(manifest.links[0].drops, None);
    assert!(manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::FlushEvents));
}

#[test]
fn ka_12_an_abandoned_drain_does_not_stop_a_sink_after_cleanup() {
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let mut assembly = output_assembly(&probe, None, None);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).with_wakeups(&[1]).blocking_step_at(1, gate.clone())));
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert!(manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::DrainAndStopConsumers && failure.timed_out));
    assert!(manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::RestoreBaseline && failure.reason.starts_with("KC-39:")));
    let lines = probe.lines();
    assert!(!lines.iter().any(|line| line == "rec:stop:Orderly"));
    assert!(!lines.iter().any(|line| line == "rec:cleanup"));

    let (released, changed) = &*gate;
    *released.lock().unwrap_or_else(|e| e.into_inner()) = true;
    changed.notify_all();
    assert!(probe.wait_for("p:released_step:1", std::time::Duration::from_secs(2)));
    assert!(!probe.wait_for_count("rec:stop:Orderly", 1, std::time::Duration::from_secs(1),));
    assert!(!probe.wait_for_count("rec:cleanup", 1, std::time::Duration::from_secs(1),));
    let lines = probe.lines();
    assert!(!lines.iter().any(|line| line == "rec:stop:Orderly"), "the abandoned drain owner must not stop the Sink after cleanup: {lines:?}");
    assert!(!lines.iter().any(|line| line == "rec:cleanup"), "the abandoned drain owner must not clean up the Sink after the Manifest: {lines:?}");
}

#[test]
fn ka_12_an_abandoned_wakeup_drain_stops_the_sink_before_cleanup() {
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let mut rig = rig(Pacing::FreeRunning);
    let (authority, root) = SimAuthority::new(&rig.clocks, mref("ezsdr.test.provider"), Pacing::FreeRunning);
    rig.root = root;
    rig.manual = authority.manual();
    rig.assembly.authority = Box::new(authority.blocking_next_wakeup(gate.clone(), TimePoint::new(root, 1), &probe));
    rig.assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).with_wakeups(&[1])));
    rig.assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).failing_stop()));
    rig.assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));

    let manifest = start_spec_run(&spec, &profile, rig.assembly).unwrap().finish_checked();
    assert!(manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::DrainAndStopConsumers && failure.timed_out));
    // KC-41: the stop of step 4 fails, and the Manifest has both its failure and what the Sink had finished.
    assert!(manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::RestoreBaseline && failure.reason.contains("test: sink stop failed")));
    assert_eq!(manifest.artifacts[&Ident::parse("rec").unwrap()].len(), 1);
    let lines = probe.lines();
    let stop = lines.iter().position(|line| line == "rec:stop:Orderly").unwrap_or_else(|| panic!("fallback drain_and_stop_consumers was skipped: {lines:?}"));
    let cleanup = lines.iter().position(|line| line == "rec:cleanup").unwrap_or_else(|| panic!("Sink cleanup was skipped: {lines:?}"));
    assert!(stop < cleanup, "fallback drain_and_stop_consumers must precede cleanup: {lines:?}");
    assert_eq!(lines.iter().filter(|line| *line == "rec:stop:Orderly").count(), 1);

    let (released, changed) = &*gate;
    *released.lock().unwrap_or_else(|e| e.into_inner()) = true;
    changed.notify_all();
    assert!(probe.wait_for("a:next_wakeup_returned:1", std::time::Duration::from_secs(2)));
    assert!(!probe.wait_for("p:step:1", std::time::Duration::from_secs(1)), "the abandoned drain owner must not step a Module after cleanup");
    assert!(!probe.wait_for_count("rec:stop:Orderly", 2, std::time::Duration::from_secs(1),), "the abandoned drain owner must not stop the Sink twice");
    let lines = probe.lines();
    assert_eq!(lines.iter().filter(|line| *line == "rec:stop:Orderly").count(), 1, "the abandoned drain owner must not stop the Sink after cleanup: {lines:?}");
    assert_eq!(lines.iter().filter(|line| *line == "rec:cleanup").count(), 1, "the abandoned drain owner must not clean up the Sink twice: {lines:?}");
    assert!(!lines.iter().any(|line| line == "p:step:1"), "the abandoned drain owner must not step a Module after cleanup: {lines:?}");
}

#[test]
fn kc_30_a_panicking_time_now_fails_validate_without_unwinding() {
    let rig = rig_with_faulting_time(SimAuthority::panicking_now);
    let assembly = with_provider(rig.assembly, "radio", "radio");
    let run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, .. } }));
    let manifest = run.finish_checked();
    let reason = failure(&manifest);
    assert!(reason.starts_with("KC-30: a Module panicked during now()"), "{reason}");
}

#[test]
fn kc_30_a_panicking_time_now_during_arm_does_not_start_modules() {
    let mut rig = rig(Pacing::FreeRunning);
    let (authority, root) = SimAuthority::new(&rig.clocks, mref("ezsdr.test.provider"), Pacing::FreeRunning);
    rig.root = root;
    rig.manual = authority.manual();
    rig.assembly.authority = Box::new(authority.panicking_now_on_call(6));

    let probe = Probe::new();
    rig.assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    let run = start_spec_run(&spec_one(), &profile_one(), rig.assembly).unwrap();
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Arm, .. } }));
    let manifest = run.finish_checked();
    assert!(failure(&manifest).starts_with("KC-30: a Module panicked during now()"));
    assert!(probe.lines().iter().any(|line| line == "p:arm"));
    assert!(!probe.lines().iter().any(|line| line.starts_with("p:start:")));
}

#[test]
fn kc_30_a_panicking_time_schedule_fails_arm_without_unwinding() {
    let mut spec = spec_one();
    add_schedule(&mut spec, "radio", 100, serde_json::json!({ "kind": "stop", "target": null }));
    let rig = rig_with_faulting_time(SimAuthority::panicking_schedule);
    let mut assembly = rig.assembly;
    assembly
        .providers
        .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &Probe::new()).declaring("radio/rx", 10, 1).registering_at_arm("radio/rx")));
    let run = start_spec_run(&spec, &profile_one(), assembly).unwrap();
    let manifest = run.finish_checked();
    assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Arm, .. }));
    assert!(failure(&manifest).starts_with("KC-30: a Module panicked during arm: Authority schedule()",));
}

#[test]
fn kc_30_a_panicking_time_cancel_is_a_cleanup_failure() {
    // KC-30: a panicking cancel is a cleanup failure. F25 (b): the double's first
    // cancel succeeds and every later one panics. With two handles one panic is
    // reported; with three, the handle after a panicking one is still tried.
    let freeze_failures = |handles: i64| {
        let mut spec = spec_one();
        add_schedule(&mut spec, "radio", 100, serde_json::json!({ "kind": "stop", "target": null }));
        for i in 1..handles {
            let mut item = spec["schedule"][0].clone();
            item["at"]["offset_ticks"] = serde_json::json!(100 * (i + 1));
            spec["schedule"].as_array_mut().unwrap().push(item);
        }
        let rig = rig_with_faulting_time(SimAuthority::panicking_cancel);
        let mut assembly = rig.assembly;
        assembly
            .providers
            .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &Probe::new()).declaring("radio/rx", 10, 1).registering_at_arm("radio/rx")));
        let manifest = start_spec_run(&spec, &profile_one(), assembly).unwrap().finish_checked();
        manifest.termination.cleanup_failures.into_iter().filter(|failure| failure.step == ezsdr_kernel::run::CleanupStep::FreezeDispatch).map(|failure| failure.reason).collect::<Vec<_>>()
    };
    for (handles, counted) in [(2, "1 of 2"), (3, "2 of 3")] {
        assert_eq!(freeze_failures(handles), [format!("KC-30: a Module panicked during cleanup: Authority cancel(), {counted} handles")]);
    }
}

// ---------------------------------------------------------------- Phase 3 amendments (KB)

#[test]
fn kb_01_a_provider_reads_a_spec_input_by_hash() {
    let mut spec = spec_one();
    let (bytes, reference) = input_ref();
    add_schedule(&mut spec, "radio", 10, tx_template("radio/tx", &reference, "send_asap_and_flag"));
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    let size = bytes.len();
    assembly.inputs.insert(reference.hash.clone(), bytes);
    let run = start_spec_run(&spec, &profile_one(), assembly).unwrap();
    let manifest = run.finish_checked();
    assert_eq!(manifest.inputs.len(), 1);
    assert_eq!(probe.with_prefix("p:burst_input:"), vec![format!("p:burst_input:{size}")]);
}

#[test]
fn kb_01_a_provider_reads_a_session_waveform_by_hash() {
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let bytes: Vec<u8> = (0..800u32).map(|i| (i % 251) as u8).collect();
    let entry = run
        .submit(SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse("start_repeat").unwrap(), target: support::target("radio/tx"), at: None, params: BTreeMap::new() }, Some(&bytes))
        .unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }));
    let _ = run.finish_checked();
    assert_eq!(probe.with_prefix("p:burst_input:"), vec!["p:burst_input:800".to_owned()]);
}

#[test]
fn kb_01_b_the_store_keeps_no_unverified_entry() {
    // an `Assembly.inputs` entry no schedule entry references is not kept (KC-9), so a Session
    // waveform whose hash it was filed under is stored as submitted, not as the stale 3 bytes
    let probe = Probe::new();
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    let bytes: Vec<u8> = (0..800u32).map(|i| (i % 251) as u8).collect();
    assembly.inputs.insert(ezsdr_kernel::hash::ContentHash::of_bytes(&bytes), vec![1, 2, 3]);
    let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
    let entry = run
        .submit(SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse("start_repeat").unwrap(), target: support::target("radio/tx"), at: None, params: BTreeMap::new() }, Some(&bytes))
        .unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }));
    let _ = run.finish_checked();
    assert_eq!(probe.with_prefix("p:burst_input:"), vec!["p:burst_input:800".to_owned()]);
}

#[test]
fn kb_02_the_manifest_records_the_fidelity_settled_in_prepare() {
    let probe = Probe::new();
    let settled = ezsdr_kernel::module_api::Fidelity { rf: ezsdr_kernel::module_api::RfFidelity::ImpairmentModel, ..ezsdr_kernel::module_api::Fidelity::NONE };
    let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).settling_fidelity(settled)));
    let run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
    let manifest = run.finish_checked();
    assert_eq!(manifest.run.fidelity, settled);
}

/// A Sink whose `step` always reports progress, so a round can never quiesce.
struct ForeverSink {
    probe: Probe,
    descriptor: ezsdr_kernel::module_api::SinkDescriptor,
    steps: Arc<std::sync::atomic::AtomicUsize>,
}

impl ezsdr_kernel::module_api::Sink for ForeverSink {
    fn descriptor(&self) -> &ezsdr_kernel::module_api::SinkDescriptor {
        &self.descriptor
    }
    fn prepare(&mut self, _f: &ezsdr_kernel::plan::Fragment, _c: ezsdr_kernel::module_api::PrepareContext) -> Result<ezsdr_kernel::plan::PrepareReport, ezsdr_kernel::module_api::ModuleError> {
        Ok(ezsdr_kernel::plan::PrepareReport { effective: BTreeMap::new(), coercions: Vec::new(), warnings: Vec::new(), components: Default::default() })
    }
    fn arm(&mut self) -> Result<(), ezsdr_kernel::module_api::ModuleError> {
        Ok(())
    }
    fn start(&mut self) -> Result<(), ezsdr_kernel::module_api::ModuleError> {
        Ok(())
    }
    fn step(&mut self, _until: TimePoint) -> Result<ezsdr_kernel::module_api::StepOutcome, ezsdr_kernel::module_api::ModuleError> {
        self.steps.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(ezsdr_kernel::module_api::StepOutcome { progressed: true })
    }
    fn stop(&mut self, _m: ezsdr_kernel::module_api::StopMode) -> ezsdr_kernel::module_api::StopOutcome {
        self.probe.record("forever:stop");
        ezsdr_kernel::module_api::StopOutcome { artifacts: Vec::new(), failure: None }
    }
    fn cleanup(&mut self) {}
}

/// KD-1 with the STEP_ROUND_CAP: a Provider that reports `device_lost` in the same
/// round as a Sink that can never quiesce. The Run must stop on DEVICE_LOST, not on
/// the Kernel's own STEP_LIVELOCK (Phase 4 review P1-1; found by the SpaceBunny
/// second opinion, whose probe this is).
#[test]
fn kd_01_a_device_lost_is_not_reported_as_a_step_livelock() {
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    let steps = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(ForeverSink { probe: probe.clone(), descriptor: RecordingSink::new("rec", &probe).descriptor.clone(), steps: steps.clone() }));
    let mut provider = SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).with_wakeups(&[1]);
    provider.device_lost_at = Some(0);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));

    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert_eq!(
        manifest.termination.reason,
        Termination::Stopped { cause: StopCause::Policy { event: ezsdr_kernel::event::EventKind::parse(ezsdr_kernel::event::EventKind::DEVICE_LOST).expect("kind") } },
        "a device_lost must not be reported as the Kernel's own STEP_LIVELOCK"
    );
    assert!(manifest.events.delivered.iter().all(|e| e.kind.as_str() != ezsdr_kernel::event::EventKind::STEP_LIVELOCK));
}

/// KD-1 steps the instances after a failure, so a second failure in one round is now
/// found. The first decides the termination; every `DeviceLost` of the round is
/// still reported as `DEVICE_LOST` (Phase 4 Review D, P1-1).
#[test]
fn kd_01_every_lost_device_of_a_round_is_reported_and_the_first_failure_decides() {
    let run = |p_lost: bool, q_lost: bool| {
        let (spec, profile) = distinct_resource_docs(&["p", "q"]);
        let probe = Probe::new();
        let mut assembly = rig(ezsdr_kernel::module_api::Pacing::FreeRunning).assembly;
        let provider = |name: &str, lost: bool| {
            let double = SteppedProvider::new(name, TestProvider::new(name, 2), &probe).with_wakeups(&[1]);
            if lost { double.device_lost_at(0) } else { double.step_error_at(0) }
        };
        assembly.providers.insert(Ident::parse("p").unwrap(), Box::new(provider("p", p_lost)));
        assembly.providers.insert(Ident::parse("q").unwrap(), Box::new(provider("q", q_lost)));
        start_spec_run(&spec, &profile, assembly).unwrap().finish_checked()
    };
    let lost_sources = |manifest: &ezsdr_kernel::manifest::Manifest| -> Vec<String> {
        manifest.events.delivered.iter().filter(|e| e.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).map(|e| e.source.to_string()).collect()
    };

    // `p` sorts first and returns an ordinary error: the Run fails on it, and `q`'s
    // lost device, found in the same round, is still delivered.
    let failed = run(false, true);
    assert!(matches!(failed.termination.reason, Termination::Failed { stage: Stage::Run, .. }));
    assert!(failure(&failed).starts_with("KC-30: p: "), "{}", failure(&failed));
    assert_eq!(lost_sources(&failed).len(), 1);

    // Both lose their device: the Run stops on DEVICE_LOST and both are reported.
    let both = run(true, true);
    assert_eq!(both.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: ezsdr_kernel::event::EventKind::parse(ezsdr_kernel::event::EventKind::DEVICE_LOST).unwrap() } });
    let mut sources = lost_sources(&both);
    sources.dedup();
    assert_eq!(sources.len(), 2, "one DEVICE_LOST per device: {sources:?}");

    // Both fail with an ordinary error: each requests the end, and the first, `p`'s,
    // fixes it (KC-30 handles each failure; KC-32 keeps the first end; #65).
    let errors = run(false, false);
    assert!(matches!(errors.termination.reason, Termination::Failed { stage: Stage::Run, .. }));
    assert!(failure(&errors).starts_with("KC-30: p: "), "{}", failure(&errors));
}

// ---------------------------------------------------------------- Phase 5 amendments (KE)

fn burst_at(root: ClockDomainId, burst: ezsdr_kernel::manifest::InputRef) -> Action {
    Action::TxBurst {
        target: support::target("radio/tx"),
        waveform: burst.into(),
        repeat: false,
        at: ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(root, 10)),
        requested_at: None,
        late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
        metadata: BTreeMap::new(),
    }
}

/// A Spec Run whose test Executor submits one `TxBurst` of `burst` to `radio/tx` on its
/// first step, with `listed` as the Spec's `inputs` and `stored` in `Assembly.inputs`.
fn ke_run(listed: &[ezsdr_kernel::manifest::InputRef], burst: ezsdr_kernel::manifest::InputRef, stored: Option<Vec<u8>>) -> (Probe, ezsdr_kernel::manifest::Manifest) {
    let (mut spec, profile) = executor_docs();
    spec["inputs"] = serde_json::to_value(listed).unwrap();
    let probe = Probe::new();
    let root = rig(Pacing::FreeRunning).root;
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    if let Some(bytes) = stored {
        assembly.inputs.insert(burst.hash.clone(), bytes);
    }
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting(burst_at(root, burst))));
    let manifest = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run").finish_checked();
    (probe, manifest)
}

#[test]
fn ke_01_a_declared_input_is_stored_and_recorded() {
    // SB-20a: an input no schedule entry carries is verified and stored, so a Module reads
    // its bytes and names it in a burst; before KE-1 KC-9 dropped it (Phase 5 §2, hole 1).
    let (bytes, reference) = input_ref();
    let (probe, manifest) = ke_run(std::slice::from_ref(&reference), reference.clone(), Some(bytes));
    assert!(probe.lines().iter().any(|line| line.starts_with("x:submit:ok:")), "{:?}", probe.lines());
    assert_eq!(probe.with_prefix("p:burst_input:"), vec!["p:burst_input:80".to_owned()]);
    assert_eq!(manifest.inputs, vec![reference]);
}

#[test]
fn kc_09_the_record_states_a_channel_count_only_where_every_use_states_it() {
    let (bytes, one) = input_ref();
    let counted = |id: &str, channels| ezsdr_kernel::manifest::InputRef { id: Ident::parse(id).unwrap(), channels, ..one.clone() };
    for (second, third, recorded) in [(Some(1), Some(1), Some(1)), (Some(2), Some(1), None), (None, Some(1), None)] {
        let listed = [counted("a", Some(1)), counted("b", second), counted("c", third)];
        let (_, manifest) = ke_run(&listed, listed[0].clone(), Some(bytes.clone()));
        assert_eq!(manifest.inputs, vec![counted("a", recorded)], "{second:?}");
        assert_eq!(manifest.spec.body["inputs"], serde_json::to_value(&listed).unwrap(), "the Spec's own references stay as written");
    }
    // Bytes sent with an Action state none, so the record of a declared input of the same bytes states none either.
    let body = vec![2u8; 80];
    let declared = ezsdr_kernel::manifest::InputRef { channels: Some(1), ..named_input("mono", &body) };
    let (mut run, probe) = tx_session_declaring(std::slice::from_ref(&declared), &[("mono", body.clone())], &[]);
    assert_eq!(transmit(&mut run, &probe, &body), "mono");
    let manifest = run.finish_checked();
    assert_eq!(manifest.inputs, vec![ezsdr_kernel::manifest::InputRef { channels: None, ..declared.clone() }]);
    assert_eq!(manifest.spec.body["inputs"], serde_json::to_value([declared]).unwrap());
}

#[test]
fn kc_09_the_record_states_a_contract_only_where_every_use_states_it() {
    let (bytes, one) = input_ref();
    let cf32 = Some(support::cf32());
    let sc16 = Some(ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.sc16").unwrap());
    let stated = |id: &str, contract: &Option<ezsdr_kernel::contract::DataContractId>| ezsdr_kernel::manifest::InputRef { id: Ident::parse(id).unwrap(), contract: contract.clone(), ..one.clone() };
    for (second, third, recorded) in [(&cf32, &cf32, &cf32), (&sc16, &cf32, &None), (&None, &cf32, &None)] {
        let listed = [stated("a", &cf32), stated("b", second), stated("c", third)];
        let (_, manifest) = ke_run(&listed, listed[0].clone(), Some(bytes.clone()));
        assert_eq!(manifest.inputs, vec![stated("a", recorded)], "{second:?}");
    }
    // Bytes sent with an Action state none.
    let body = vec![2u8; 80];
    let declared = ezsdr_kernel::manifest::InputRef { contract: cf32.clone(), ..named_input("mono", &body) };
    let (mut run, probe) = tx_session_declaring(std::slice::from_ref(&declared), &[("mono", body.clone())], &[]);
    assert_eq!(transmit(&mut run, &probe, &body), "mono");
    assert_eq!(run.finish_checked().inputs, vec![ezsdr_kernel::manifest::InputRef { contract: None, ..declared }]);
}

#[test]
fn ke_01_a_declared_input_is_verified_as_a_scheduled_one_is() {
    let (bytes, valid) = input_ref();
    let plan_failure = |listed: ezsdr_kernel::manifest::InputRef, stored: Option<Vec<u8>>| {
        let (_, manifest) = ke_run(std::slice::from_ref(&listed), listed.clone(), stored);
        assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Plan, .. }));
        failure(&manifest).to_owned()
    };
    let absent = plan_failure(valid.clone(), None);
    assert!(absent.starts_with("KC-9: input 0: no bytes were supplied"), "{absent}");
    let changed = plan_failure(valid.clone(), Some(vec![1u8; 80]));
    assert!(changed.starts_with("KC-9: input 0: bytes do not match"), "{changed}");
    let mut too_large = valid.clone();
    too_large.size_bytes = 81;
    let size = plan_failure(too_large, Some(bytes.clone()));
    assert!(size.starts_with("KC-9: input 0: size is 80"), "{size}");
    let mut none = valid.clone();
    none.channels = Some(0);
    let zero = plan_failure(none, Some(bytes.clone()));
    assert!(zero.starts_with("KC-9: input 0: channels is 0"), "{zero}");
    let mut http = valid.clone();
    http.uri = "http://x".to_owned();
    let uri = plan_failure(http, Some(bytes.clone()));
    assert!(uri.starts_with("KC-9: input 0: uri must begin"), "{uri}");
    // Two listed inputs under one name and two hashes: refused.
    let other_bytes = vec![1u8; 80];
    let mut namesake = valid.clone();
    namesake.hash = ContentHash::of_bytes(&other_bytes);
    namesake.uri = format!("mem:{}", namesake.hash);
    let twice = {
        let (mut spec, profile) = executor_docs();
        spec["inputs"] = serde_json::json!([valid, namesake]);
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2)));
        assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &Probe::new())));
        assembly.inputs.insert(valid.hash.clone(), bytes.clone());
        assembly.inputs.insert(namesake.hash.clone(), other_bytes);
        start_spec_run(&spec, &profile, assembly).unwrap().finish_checked()
    };
    assert!(matches!(twice.termination.reason, Termination::Failed { stage: Stage::Plan, .. }));
    let reason = failure(&twice);
    assert!(reason.starts_with("KC-9: input 0: another input is also called waveform"), "{reason}");
    // A listed input and a scheduled waveform of one name and two hashes: the same refusal
    // (Review G, G-3: the rule compares every input, listed or scheduled).
    let listed_and_scheduled = {
        let mut spec = spec_one();
        spec["inputs"] = serde_json::json!([valid]);
        let target = serde_json::to_value(support::target("radio/tx")).unwrap();
        spec["schedule"] = serde_json::json!([{
            "at": { "clock": "radio", "offset_ticks": 0 },
            "action": { "kind": "tx_burst", "target": target, "waveform": namesake,
                "repeat": false, "late_policy": "send_asap_and_flag", "metadata": {} }
        }]);
        let mut assembly = with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio");
        assembly.inputs.insert(valid.hash.clone(), bytes.clone());
        assembly.inputs.insert(namesake.hash.clone(), vec![1u8; 80]);
        start_spec_run(&spec, &profile_one(), assembly).unwrap().finish_checked()
    };
    assert!(matches!(listed_and_scheduled.termination.reason, Termination::Failed { stage: Stage::Plan, .. }));
    let reason = failure(&listed_and_scheduled);
    assert!(reason.starts_with("KC-9: input 0: another input is also called waveform"), "{reason}");

    // Listed and scheduled: one input, recorded once, listed first.
    let mut spec = spec_one();
    spec["inputs"] = serde_json::json!([valid]);
    let target = serde_json::to_value(support::target("radio/tx")).unwrap();
    spec["schedule"] = serde_json::json!([{
        "at": { "clock": "radio", "offset_ticks": 0 },
        "action": { "kind": "tx_burst", "target": target, "waveform": valid,
            "repeat": false, "late_policy": "send_asap_and_flag", "metadata": {} }
    }]);
    let mut assembly = with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio");
    assembly.inputs.insert(valid.hash.clone(), bytes);
    let manifest = start_spec_run(&spec, &profile_one(), assembly).unwrap().finish_checked();
    assert!(!matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Plan, .. }));
    assert_eq!(manifest.inputs, vec![valid]);
}

#[test]
fn ke_02_a_module_burst_must_name_a_run_input() {
    // RS-44a at admission, for a Module's burst: before KE-2 it reached the Provider
    // naming bytes nobody held (Phase 5 §2, hole 2).
    let (bytes, reference) = input_ref();
    let (probe, manifest) = ke_run(&[], reference.clone(), Some(bytes.clone()));
    let refused = format!("x:submit:err:ezsdr.input:RS-44a: {} is not an input of this Run", reference.hash);
    assert!(probe.lines().contains(&refused), "{:?}", probe.lines());
    assert!(probe.with_prefix("p:burst_input:").is_empty(), "the Provider must not receive it");
    assert!(manifest.inputs.is_empty());

    // Either way round: a burst declaring more bytes than the input holds, or fewer
    // (Review F, P2-4).
    for declared in [81, 79] {
        let mut wrong_size = reference.clone();
        wrong_size.size_bytes = declared;
        let (probe, _) = ke_run(std::slice::from_ref(&reference), wrong_size, Some(bytes.clone()));
        let refused = format!("x:submit:err:ezsdr.input:RS-44a: input {} holds 80 bytes, and the burst declares {declared}", reference.hash);
        assert!(probe.lines().contains(&refused), "{:?}", probe.lines());
        assert!(probe.with_prefix("p:burst_input:").is_empty());
    }
}

/// A Module reads a declared input's bytes by hash, so the reference it submits states neither member (pre-freeze D18).
#[test]
fn kc_24_a_module_burst_states_what_its_declared_input_states() {
    let (bytes, bare) = input_ref();
    let sc16 = ezsdr_kernel::contract::DataContractId::parse("ezsdr.stream.sc16").unwrap();
    let stating = |id: &str, channels, contract: &Option<ezsdr_kernel::contract::DataContractId>| ezsdr_kernel::manifest::InputRef {
        id: Ident::parse(id).unwrap(),
        channels,
        contract: contract.clone(),
        ..bare.clone()
    };
    let cf32 = Some(support::cf32());
    let sc16 = Some(sc16);
    let cases = [
        // (the declarations, what the burst states itself, what the Provider receives)
        (vec![stating("a", Some(1), &sc16)], (None, &None), "1:ezsdr.stream.sc16"),
        // Two declarations of one hash: each member is taken only where both state it.
        (vec![stating("a", Some(1), &cf32), stating("b", Some(2), &cf32)], (None, &None), "none:ezsdr.stream.cf32"),
        (vec![stating("a", Some(1), &cf32), stating("b", Some(1), &sc16)], (None, &None), "1:none"),
        (vec![stating("a", Some(1), &cf32), stating("b", None, &None)], (None, &None), "none:none"),
        // What the burst states itself stays.
        (vec![stating("a", Some(1), &cf32)], (Some(2), &sc16), "2:ezsdr.stream.sc16"),
        (vec![stating("a", Some(1), &cf32)], (Some(2), &None), "2:ezsdr.stream.cf32"),
        (vec![stating("a", Some(1), &cf32)], (None, &sc16), "1:ezsdr.stream.sc16"),
    ];
    for (listed, (channels, contract), received) in cases {
        let (probe, manifest) = ke_run(&listed, stating("burst", channels, contract), Some(bytes.clone()));
        assert_eq!(probe.with_prefix("stated:p:"), vec![format!("stated:p:{received}")], "{listed:?}");
        assert_eq!(manifest.spec.body["inputs"], serde_json::to_value(&listed).unwrap(), "the Spec's own references stay as written");
    }
}

/// A child Run's component takes the child's declarations (RS-25a: a child is a Run like any other).
#[test]
fn kc_24_a_child_run_s_module_burst_takes_the_child_s_declarations() {
    let (bytes, bare) = input_ref();
    let (mut spec, profile) = executor_docs();
    spec["inputs"] = serde_json::to_value([ezsdr_kernel::manifest::InputRef { channels: Some(1), ..bare.clone() }]).unwrap();
    let probe = Probe::new();
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    let root = rig(Pacing::FreeRunning).root;
    assembly.providers.insert(radio_id(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting(burst_at(root, bare.clone()))));
    assembly.inputs.insert(bare.hash.clone(), bytes);
    let (entry, _) = run.run_child(&spec, &profile, assembly, &mut drive_to(100)).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
    assert_eq!(probe.with_prefix("stated:p:"), vec!["stated:p:1:none".to_owned()]);
    let _ = run.finish_checked();
}

/// A Session's own burst states what it did: bytes sent with an Action state neither (RS-44a).
#[test]
fn kc_24_a_session_burst_takes_nothing_from_a_declared_input() {
    let body = vec![2u8; 80];
    let declared = ezsdr_kernel::manifest::InputRef { channels: Some(1), contract: Some(support::cf32()), ..named_input("mono", &body) };
    let (mut run, probe) = tx_session_declaring(std::slice::from_ref(&declared), &[("mono", body.clone())], &[]);
    assert_eq!(transmit(&mut run, &probe, &body), "mono");
    assert_eq!(probe.with_prefix("stated:p:"), vec!["stated:p:none:none".to_owned()]);
    let _ = run.finish_checked();
}

// ---------------------------------------------------------------- Phase 6: KF-1…KF-3

fn emitting_session(at: Option<i64>, wakeups: &[i64]) -> ezsdr_kernel::coordinator::RunHandle {
    let probe = Probe::new();
    let mut provider = SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).with_wakeups(wakeups);
    if let Some(at) = at {
        provider = provider.emitting("test.custom", ezsdr_kernel::event::Severity::Info, at);
    }
    session_with_provider(Box::new(provider))
}

fn custom() -> ezsdr_kernel::event::EventKind {
    ezsdr_kernel::event::EventKind::parse("test.custom").unwrap()
}

#[test]
fn kf_01_the_delivered_events_are_readable_during_the_run() {
    let mut run = emitting_session(Some(50), &[50]);
    let root = run.now().domain();
    assert!(run.events(0).is_empty());
    run.advance_to(TimePoint::new(root, 60)).unwrap();
    let events = run.events(0);
    let index = events.iter().position(|event| event.kind == custom()).expect("the event is readable before the Run ends");
    assert_eq!(events[index].time, TimePoint::new(root, 50));
    assert_eq!(run.events(index), events[index..].to_vec(), "`from` skips the earlier events");
    assert!(run.events(events.len()).is_empty());
    assert!(run.events(99).is_empty());
    let stop = run.submit(SessionAction::Stop { target: None }, None).unwrap();
    assert!(matches!(stop.outcome, Outcome::Admitted { .. }));
    assert!(matches!(run.state(), RunState::CleanedUp { .. }));
    let after = run.events(0);
    assert_eq!(after[index], events[index], "an index names one event for the whole Run");
    let manifest = run.finish_checked();
    assert_eq!(manifest.events.delivered, after, "the events a client read are the Manifest's");
}

#[test]
fn kf_02_wait_for_returns_at_the_round_that_delivered() {
    let mut run = emitting_session(Some(5_000), &[3_000, 5_000]);
    let root = run.now().domain();
    let found = run.wait_for(&[custom()], 0, TimePoint::new(root, 10_000)).unwrap();
    let index = found.expect("the event arrived before the horizon");
    assert_eq!(run.events(index)[0].kind, custom());
    assert_eq!(run.now().ticks_in(root).unwrap(), 5_000, "the Run stands at the round that delivered the event");
    let _ = run.finish_checked();

    // A kind that never comes: the emitted `test.custom` does not match.
    let mut run = emitting_session(Some(5_000), &[3_000, 5_000]);
    let lost = ezsdr_kernel::event::EventKind::parse(ezsdr_kernel::event::EventKind::DEVICE_LOST).unwrap();
    assert_eq!(run.wait_for(&[lost], 0, TimePoint::new(root, 10_000)).unwrap(), None);
    assert_eq!(run.now().ticks_in(root).unwrap(), 10_000);
    let _ = run.finish_checked();
}

#[test]
fn kf_02_wait_for_stands_at_its_horizon() {
    let mut run = emitting_session(None, &[3_000]);
    let root = run.now().domain();
    assert_eq!(run.wait_for(&[custom()], 0, TimePoint::new(root, 7_000)).unwrap(), None);
    assert_eq!(run.now().ticks_in(root).unwrap(), 7_000, "no match: the Run stands at the horizon");
    assert!(matches!(run.state(), RunState::Running {}));
    let _ = run.finish_checked();
}

#[test]
fn kf_02_wait_for_finds_an_event_already_delivered() {
    let mut run = emitting_session(Some(50), &[50]);
    let root = run.now().domain();
    run.advance_to(TimePoint::new(root, 60)).unwrap();
    let index = run.events(0).iter().position(|event| event.kind == custom()).unwrap();
    assert_eq!(run.wait_for(&[custom()], index, TimePoint::new(root, 1_000)).unwrap(), Some(index));
    assert_eq!(run.now().ticks_in(root).unwrap(), 60, "an event already delivered runs no round");
    assert_eq!(run.wait_for(&[custom()], index + 1, TimePoint::new(root, 1_000)).unwrap(), None);
    assert_eq!(run.now().ticks_in(root).unwrap(), 1_000);
    let _ = run.finish_checked();
}

/// A child's Assembly: one TestProvider under `radio` and its own Authority.
fn child_assembly() -> Assembly {
    with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio")
}

fn drive_to(ticks: i64) -> impl FnMut(&mut ezsdr_kernel::coordinator::RunHandle) {
    move |child| {
        let root = child.now().domain();
        let _ = child.run_until_end(TimePoint::new(root, ticks));
    }
}

#[test]
fn kf_03_a_child_run_is_admitted_logged_run_and_recorded() {
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    let parent = run.id();
    let before = run.now();
    let mut drove = false;
    let mut drive = |child: &mut ezsdr_kernel::coordinator::RunHandle| {
        drove = true;
        assert_eq!(child.kind(), RunKind::Spec);
        drive_to(100)(child);
    };
    let (entry, child) = run.run_child(&spec_one(), &profile_one(), child_assembly(), &mut drive).unwrap();
    assert!(drove, "the caller drives the child");
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
    let child = child.expect("an admitted child returns its Manifest");
    support::assert_reads_back(&child);
    // The entry names the documents by the hashes the child's Manifest records (RS-45).
    assert_eq!(entry.action, SessionAction::RunChild { spec_hash: child.spec.hash.clone(), binding_hash: child.binding.hash.clone() });
    assert_eq!(child.run.parent, Some(parent.clone()));
    assert_eq!(child.run.kind, RunKind::Spec);
    assert!(child.hash.is_some());
    assert_eq!(run.now(), before, "the parent's time stands still while its child runs");
    let manifest = run.finish_checked();
    assert_eq!(manifest.run.parent, None);
    assert_eq!(manifest.action_log[0], entry);
    assert_eq!(serde_json::to_value(&manifest.run.children).unwrap(), serde_json::json!([{ "seq": entry.seq, "run": child.run.id, "manifest": child.hash }]));
}

#[test]
fn kf_03_rs_25a_refusals() {
    // The parent's profile carries the checked section `test.limits` and an unchecked one.
    let mut parent_profile = profile_one();
    parent_profile["environment"] = serde_json::json!({ "test.limits": { "max": 10 }, "vendor.note": "a", "test.plan": 1, "test.prep": 1 });
    let checks = || {
        let mut checks = run_checks(true);
        checks.register(Arc::new(PlanOnlyCheck(ns("test.plan"), ezsdr_kernel::binding::CheckStage::Validate)));
        checks.register(Arc::new(PlanOnlyCheck(ns("test.prep"), ezsdr_kernel::binding::CheckStage::Prepare)));
        checks
    };
    let session = || {
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.checks = checks();
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2)));
        connect(&parent_profile, &Default::default(), assembly).expect("valid Session entry")
    };
    let mut other_selector = parent_profile.clone();
    other_selector["bindings"]["radio"]["selector"] = serde_json::json!({ "slot": "elsewhere" });
    let mut other_authority = parent_profile.clone();
    other_authority["bindings"]["clock"] = serde_json::json!({
        "module": { "id": "ezsdr.test.provider", "version": { "major": 1, "minor": 0, "patch": 0 } },
        "selector": { "slot": "clock" }
    });
    other_authority["authority"] = serde_json::json!("clock");
    let mut dropped = parent_profile.clone();
    dropped["environment"].as_object_mut().unwrap().remove("test.limits");
    let mut changed = parent_profile.clone();
    changed["environment"]["test.limits"] = serde_json::json!({ "max": 11 });
    let mut unchecked = parent_profile.clone();
    unchecked["environment"]["vendor.note"] = serde_json::json!("b");
    // A section only a validate-stage check reads — `sim.channel`, `sim.seed`, `sim.faults`
    // in the real Vocabularies — may differ: §54's sweep over a simulated channel, and §58
    // #14's environment variation (Phase 6 Review H, P0-1).
    let mut planned = parent_profile.clone();
    planned["environment"]["test.plan"] = serde_json::json!(2);
    let mut prepared = parent_profile.clone();
    prepared["environment"]["test.prep"] = serde_json::json!(2);
    let cases = [
        (spec_one(), other_selector, Some("RS-25a: radio binds an instance its parent does not")),
        (spec_one(), other_authority, Some("RS-25a: the Authority")),
        (spec_one(), dropped, Some("RS-25a: section test.limits")),
        (spec_one(), changed, Some("RS-25a: section test.limits")),
        (serde_json::json!({ "version": 1, "resources": 3 }), parent_profile.clone(), Some("RS-25a: the child's Spec")),
        (spec_one(), serde_json::json!({ "version": 1, "bindings": 3 }), Some("RS-25a: the child's profile")),
        (spec_one(), unchecked, None),
        (spec_one(), planned, None),
        (spec_one(), prepared, None),
    ];
    for (spec, profile, refusal) in cases {
        let mut run = session();
        // The child's Assembly registers no check: the parent's judge it (Review H, P1-2).
        let (entry, child) = run.run_child(&spec, &profile, child_assembly(), &mut drive_to(100)).unwrap();
        let manifest = run.finish_checked();
        assert_eq!(manifest.action_log, vec![entry.clone()], "the entry is logged either way");
        match refusal {
            Some(reason) => {
                let Outcome::Rejected { violations } = &entry.outcome else { panic!("admitted: {reason}") };
                assert_eq!(violations.len(), 1);
                assert_eq!(violations[0].check, ns("ezsdr.run_child"));
                assert!(violations[0].reason.starts_with(reason), "{} does not start with {reason}", violations[0].reason);
                assert!(child.is_none());
                assert!(manifest.run.children.is_empty());
                // A document is named by its parsed hash, or by the hash of what was sent
                // when it does not parse (RS-45).
                let spec_hash = match ExperimentSpec::from_json(&spec) {
                    Ok(parsed) => ContentHash::of(&parsed),
                    Err(_) => ContentHash::of_value(&spec),
                };
                let binding_hash = match BindingProfile::from_json(&profile) {
                    Ok(parsed) => ContentHash::of(&parsed),
                    Err(_) => ContentHash::of_value(&profile),
                };
                assert_eq!(entry.action, SessionAction::RunChild { spec_hash: spec_hash.unwrap(), binding_hash: binding_hash.unwrap() });
            }
            None => {
                assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
                support::assert_reads_back(child.as_ref().expect("an admitted child returns its Manifest"));
            }
        }
    }
}

#[test]
fn kf_03_run_child_is_a_session_verb() {
    let mut spec_run = start_spec_run(&spec_one(), &profile_one(), child_assembly()).unwrap();
    assert!(matches!(spec_run.run_child(&spec_one(), &profile_one(), child_assembly(), &mut drive_to(100)), Err(ezsdr_kernel::coordinator::RunHandleError::NotSession)));
    let _ = spec_run.finish_checked();

    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    let entry = run.submit(SessionAction::RunChild { spec_hash: ContentHash::of_value(&spec_one()).unwrap(), binding_hash: ContentHash::of_value(&profile_one()).unwrap() }, None).unwrap();
    let Outcome::Rejected { violations } = entry.outcome else { panic!("submit created a child") };
    assert_eq!(violations[0].check, ns("ezsdr.run_child"));
    assert_eq!(violations[0].reason, "RS-25a: a child Run is created with `run_child`, which carries its documents and Modules");
    run.submit(SessionAction::Stop { target: None }, None).unwrap();
    assert!(matches!(run.run_child(&spec_one(), &profile_one(), child_assembly(), &mut drive_to(100)), Err(ezsdr_kernel::coordinator::RunHandleError::Ended { .. })));
    let _ = run.finish_checked();
}

#[test]
fn kc_28_submit_on_a_spec_run_is_not_session() {
    // KC-28's kind check, on the `submit` side: a Spec Run takes no Session Action.
    // Without it the Action was admitted, dispatched and logged like any other and the
    // Run was silently disturbed — the client's Session verbs are `connect`'s, and
    // `run_child` refuses a Spec Run the same way (kf_03).
    let mut spec_run = start_spec_run(&spec_one(), &profile_one(), child_assembly()).unwrap();
    assert_eq!(spec_run.kind(), RunKind::Spec);
    assert!(matches!(spec_run.submit(SessionAction::Stop { target: None }, None), Err(ezsdr_kernel::coordinator::RunHandleError::NotSession)));
    let manifest = spec_run.finish_checked();
    assert!(manifest.action_log.is_empty(), "the Action took no sequence number and reached no Module: {:?}", manifest.action_log);
}

/// A check that runs at one stage before the runtime, like the `sim` Vocabulary's.
struct PlanOnlyCheck(ezsdr_kernel::spec::Namespace, ezsdr_kernel::binding::CheckStage);

impl ezsdr_kernel::binding::AdmissionCheck for PlanOnlyCheck {
    fn section(&self) -> &ezsdr_kernel::spec::Namespace {
        &self.0
    }
    fn stages(&self) -> &[ezsdr_kernel::binding::CheckStage] {
        std::slice::from_ref(&self.1)
    }
    fn check(
        &self,
        _section: &serde_json::Value,
        _effective: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        _proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        _stage: ezsdr_kernel::binding::CheckStage,
    ) -> Vec<ezsdr_kernel::binding::Violation> {
        Vec::new()
    }
}

/// A Session of two stepped Providers `a` and `b` emitting `test.custom` at `at_a` and `at_b`.
fn two_emitters(at_a: i64, at_b: i64, probe: &Probe) -> ezsdr_kernel::coordinator::RunHandle {
    let (_, profile) = distinct_resource_docs(&["a", "b"]);
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    for (name, at) in [("a", at_a), ("b", at_b)] {
        let provider = SteppedProvider::new(name, TestProvider::new(name, 2), probe).with_wakeups(&[at_a, at_b, 9_000]).emitting("test.custom", ezsdr_kernel::event::Severity::Info, at);
        assembly.providers.insert(Ident::parse(name).unwrap(), Box::new(provider));
    }
    connect(&profile, &Default::default(), assembly).expect("valid Session entry")
}

#[test]
fn kf_02_wait_for_returns_the_first_match_and_withdraws_its_horizon() {
    let probe = Probe::new();
    let mut run = two_emitters(3_000, 5_000, &probe);
    let root = run.now().domain();
    let index = run.wait_for(&[custom()], 0, TimePoint::new(root, 8_000)).unwrap().expect("a match");
    assert_eq!(run.events(index)[0].time, TimePoint::new(root, 3_000), "the first match, not a later one");
    assert_eq!(run.now().ticks_in(root).unwrap(), 3_000);
    let second = run.wait_for(&[custom()], index + 1, TimePoint::new(root, 8_000)).unwrap().expect("the second match");
    assert_eq!(run.events(second)[0].time, TimePoint::new(root, 5_000));
    // The early returns withdrew their no-op at 8 000: no round runs there later
    // (Phase 6 Review H, P1-3).
    run.advance_to(TimePoint::new(root, 10_000)).unwrap();
    let steps = probe.lines();
    assert!(steps.iter().any(|line| line == "a:step:9000"));
    assert!(!steps.iter().any(|line| line.ends_with(":step:8000")), "{steps:?}");
    // With both delivered, a wait from index 0 answers the first of them.
    assert_eq!(run.wait_for(&[custom()], 0, TimePoint::new(root, 20_000)).unwrap(), Some(index));
    let _ = run.finish_checked();
}

#[test]
fn kf_02_wait_for_with_no_kinds_is_advance_to() {
    let mut run = emitting_session(Some(50), &[50]);
    let root = run.now().domain();
    assert_eq!(run.wait_for(&[], 0, TimePoint::new(root, 7_000)).unwrap(), None);
    assert_eq!(run.now().ticks_in(root).unwrap(), 7_000);
    let _ = run.finish_checked();
}

#[test]
fn kf_02_wait_for_answers_ended_first() {
    // KC-29's prologue comes before the already-delivered answer (Phase 6 Review H, P0-5).
    let mut run = emitting_session(Some(50), &[50]);
    let root = run.now().domain();
    run.advance_to(TimePoint::new(root, 60)).unwrap();
    run.submit(SessionAction::Stop { target: None }, None).unwrap();
    assert!(matches!(run.wait_for(&[custom()], 0, TimePoint::new(root, 1_000)), Err(ezsdr_kernel::coordinator::RunHandleError::Ended { .. })));
    let _ = run.finish_checked();
}

#[test]
fn kf_03_children_are_recorded_in_order() {
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.count").unwrap(), value: Value::from(2), at: None }, None).unwrap();
    let (first, one) = run.run_child(&spec_one(), &profile_one(), child_assembly(), &mut drive_to(100)).unwrap();
    let (second, two) = run.run_child(&spec_one(), &profile_one(), child_assembly(), &mut drive_to(100)).unwrap();
    support::assert_reads_back(one.as_ref().expect("an admitted child returns its Manifest"));
    support::assert_reads_back(two.as_ref().expect("an admitted child returns its Manifest"));
    assert_eq!((first.seq, second.seq), (1, 2));
    let manifest = run.finish_checked();
    assert_eq!(
        serde_json::to_value(&manifest.run.children).unwrap(),
        serde_json::json!([
            { "seq": 1, "run": one.as_ref().unwrap().run.id, "manifest": one.unwrap().hash },
            { "seq": 2, "run": two.as_ref().unwrap().run.id, "manifest": two.unwrap().hash }
        ])
    );
}

#[test]
fn kf_03_a_child_records_the_parents_host_clock() {
    // The child's Assembly carries a clock of its own; its transitions read the parent's (Phase 6 Review H, P1-2).
    let mut rig = rig(Pacing::FreeRunning);
    rig.host.advance(5_000);
    rig.assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2)));
    let mut run = connect(&profile_one(), &Default::default(), rig.assembly).unwrap();
    let mut child_assembly = child_assembly();
    child_assembly.host_clock = Arc::new(FakeHostClock::new());
    let (_, child) = run.run_child(&spec_one(), &profile_one(), child_assembly, &mut drive_to(100)).unwrap();
    let parents = run.finish_checked().run.transitions[0].host_utc_nanos;
    let child = child.unwrap();
    assert!(child.run.transitions.iter().all(|t| t.host_utc_nanos == parents), "{:?}", child.run.transitions);
}

#[test]
fn rs_38_a_manifest_records_the_build_its_runtime_gave_and_a_child_the_parents() {
    // RS-38: `run.build` is what the Assembly gave, absent without one; a child records the parent's, whatever its own Assembly holds.
    let build = ezsdr_kernel::manifest::BuildInfo { program: "test-program".to_owned(), version: "1.2.3".to_owned(), revision: Some("0".repeat(40)), modified: Some(true) };
    for given in [Some(build), None] {
        let mut assembly = child_assembly();
        assembly.build = given.clone();
        let mut run = connect(&profile_one(), &Default::default(), assembly).unwrap();
        let mut own = child_assembly();
        own.build = Some(ezsdr_kernel::manifest::BuildInfo { program: "child-program".to_owned(), version: "9".to_owned(), revision: None, modified: None });
        let (_, child) = run.run_child(&spec_one(), &profile_one(), own, &mut drive_to(100)).unwrap();
        assert_eq!(child.expect("admitted").run.build, given);
        let manifest = run.finish_checked();
        assert_eq!(manifest.run.build, given);
        assert_eq!(serde_json::to_value(&manifest).unwrap()["run"].get("build").is_some(), given.is_some(), "absent, not null");
    }
}

#[test]
fn kf_03_the_parents_checks_judge_the_child() {
    // A child whose Assembly registers no check is still judged by the parent's, under
    // the section it had to copy (Phase 6 Review H, P1-2).
    let mut profile = profile_one();
    profile["environment"] = serde_json::json!({ "test.limits": { "max_grid": 1.0 } });
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.checks = run_checks(true);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2)));
    let mut run = connect(&profile, &Default::default(), assembly).unwrap();
    let mut child_assembly = rig(Pacing::FreeRunning).assembly;
    child_assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2).with_effective("test.grid", Value::num(5.0).unwrap())));
    let (entry, child) = run.run_child(&spec_one(), &profile, child_assembly, &mut drive_to(100)).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }));
    let child = child.unwrap();
    support::assert_reads_back(&child);
    assert!(matches!(child.termination.reason, Termination::Failed { .. }), "{:?}", child.termination.reason);
    assert!(failure(&child).contains("exceeds the declared ceiling"), "{}", failure(&child));
    let _ = run.finish_checked();
}

#[test]
fn sb_29_a_registered_checks_violation_requested_with_a_non_ascii_map_key_is_recorded_and_the_manifest_reads_back() {
    // SB-9a is withdrawn: a `Value` map key is any string (SB-4), so a registered check's
    // `Violation.requested` carrying a non-ASCII key reaches the admission result and the
    // Manifest, and the refused Run's Manifest still seals and reads back.
    let mut spec = spec_one();
    spec["resources"]["radio"]["requires"]["test.grid"] = serde_json::json!({ "kind": "eq", "value": 20.0 });
    let mut profile = profile_one();
    profile["environment"] = serde_json::json!({ "test.limits": { "max_grid": 1.0 } });
    let mut assembly = with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio");
    assembly.checks.register(Arc::new(TestLimitsCheck::new().with_non_ascii_requested()));
    let run = start_spec_run(&spec, &profile, assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, .. } }), "{:?}", run.state());
    let manifest = run.finish_checked();
    assert_eq!(manifest.admission.violations.len(), 1, "the check's refusal still happens: {:?}", manifest.admission.violations);
    let violation = &manifest.admission.violations[0];
    assert_eq!(violation.check, ns("test.limits"));
    assert_eq!(violation.requested, Some(Value::Map([("radio.ü".to_owned(), Scalar::Int(1))].into_iter().collect())), "the offending value is recorded, non-ASCII key and all: {violation:?}");
    assert!(manifest.hash.is_some(), "the refused Run's Manifest seals: {:?}", manifest.termination.cleanup_failures);
}

/// A Sink whose report carries `test.count` = its number, so that two reports differ.
struct CountingPrepareSink(RecordingSink, i64);
impl ezsdr_kernel::module_api::Sink for CountingPrepareSink {
    fn descriptor(&self) -> &ezsdr_kernel::module_api::SinkDescriptor {
        self.0.descriptor()
    }
    fn prepare(&mut self, f: &ezsdr_kernel::plan::Fragment, ctx: ezsdr_kernel::module_api::PrepareContext) -> Result<ezsdr_kernel::plan::PrepareReport, ezsdr_kernel::module_api::ModuleError> {
        let mut report = self.0.prepare(f, ctx)?;
        report.effective.insert(Key::parse("test.count").unwrap(), Value::from(self.1));
        Ok(report)
    }
    fn arm(&mut self) -> Result<(), ezsdr_kernel::module_api::ModuleError> {
        self.0.arm()
    }
    fn start(&mut self) -> Result<(), ezsdr_kernel::module_api::ModuleError> {
        self.0.start()
    }
    fn step(&mut self, t: TimePoint) -> Result<ezsdr_kernel::module_api::StepOutcome, ezsdr_kernel::module_api::ModuleError> {
        self.0.step(t)
    }
    fn stop(&mut self, m: ezsdr_kernel::module_api::StopMode) -> ezsdr_kernel::module_api::StopOutcome {
        self.0.stop(m)
    }
    fn cleanup(&mut self) {
        self.0.cleanup();
    }
}

#[test]
fn sb_41_a_report_is_filed_under_the_fragment_invoked() {
    // A report names no fragment: the Kernel files it under the one it invoked, so two
    // Sinks' reports cannot be swapped or claimed (spec 27 §3; #17).
    let (mut spec, mut profile) = output_docs();
    let mut second_output = spec["outputs"][0].clone();
    second_output["id"] = serde_json::json!("rec2");
    spec["outputs"].as_array_mut().unwrap().push(second_output);
    profile["bindings"]["rec2"] = profile["bindings"]["rec"].clone();
    let mut second_link = profile["placements"]["links"][0].clone();
    second_link["to"]["component"] = serde_json::json!("rec2");
    profile["placements"]["links"].as_array_mut().unwrap().push(second_link);
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    for (name, count, spans) in [("rec", 1, &[(100, 200)][..]), ("rec2", 2, &[(100, 200), (300, 400)][..])] {
        assembly.sinks.insert(Ident::parse(name).unwrap(), Box::new(CountingPrepareSink(RecordingSink::new(name, &probe).returning_spans(spans), count)));
    }
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    let count = |fragment: &str| manifest.prepare.reports[&Ident::parse(fragment).unwrap()].effective.get(&Key::parse("test.count").unwrap()).cloned();
    assert_eq!(count("rec"), Some(Value::from(1)));
    assert_eq!(count("rec2"), Some(Value::from(2)));
    // RS-38: each artifact is listed under the output whose Sink returned it.
    let listed: Vec<(String, Vec<String>)> = manifest.artifacts.iter().map(|(output, refs)| (output.to_string(), refs.iter().map(|a| a.id.to_string()).collect())).collect();
    assert_eq!(listed, [("rec".to_owned(), vec!["rec_0".to_owned()]), ("rec2".to_owned(), vec!["rec2_0".to_owned(), "rec2_1".to_owned()]),]);
}

fn component_class_docs() -> (serde_json::Value, serde_json::Value) {
    let (mut spec, mut profile) = executor_docs();
    spec["graph"]["components"]["c1"]["params"] = serde_json::json!([{
        "key": "test.gain", "schema": {"type": "number"}, "update_class": "cold", "default": 0.0
    }]);
    let mut c2 = spec["graph"]["components"]["c1"].clone();
    c2["id"] = serde_json::json!("c2");
    c2["params"][0]["update_class"] = serde_json::json!("hardware_timed");
    spec["graph"]["components"]["c2"] = c2;
    // P1-4 (review): a component that declares `test.gain` fixed for the Run
    // (`update_class` null), and one that does not declare the key at all.
    let mut fixed = spec["graph"]["components"]["c1"].clone();
    fixed["id"] = serde_json::json!("fixed");
    fixed["params"][0]["update_class"] = serde_json::Value::Null;
    spec["graph"]["components"]["fixed"] = fixed;
    let mut undeclared = spec["graph"]["components"]["c1"].clone();
    undeclared["id"] = serde_json::json!("undeclared");
    undeclared["params"] = serde_json::json!([]);
    spec["graph"]["components"]["undeclared"] = undeclared;
    let entries: Vec<serde_json::Value> = ["c1", "c2", "fixed", "undeclared"]
        .into_iter()
        .map(|name| {
            let mut entry = profile["placements"]["islands"][0]["components"][0].clone();
            entry["component"] = serde_json::json!(name);
            entry
        })
        .collect();
    profile["placements"]["islands"][0]["components"] = serde_json::Value::Array(entries);
    (spec, profile)
}

#[test]
fn kc_24_component_update_classes_belong_to_the_target() {
    use ezsdr_kernel::module_api::UpdateClass::{Cold, HardwareTimed};
    for (target, class, accepted) in [
        ("c1", HardwareTimed, false),
        ("c1", Cold, true),
        ("c2", Cold, false),
        ("c2", HardwareTimed, true),
        // P1-4 (review): a fixed declaration and a missing one are both refused, and
        // neither falls back to `test.gain`'s `KeyDecl` (`hardware_timed`), which
        // would admit a `hardware_timed` update.
        ("fixed", HardwareTimed, false),
        ("undeclared", HardwareTimed, false),
    ] {
        let (spec, profile) = component_class_docs();
        let probe = Probe::new();
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
        assembly.executors.insert(
            Ident::parse("exec").unwrap(),
            Box::new(ProbeExecutor::new("x", &probe).submitting(Action::UpdateParameter {
                target: Target::Component { component: Ident::parse(target).unwrap() },
                key: Key::parse("test.gain").unwrap(),
                value: Value::num(3.0).unwrap(),
                class,
                at: None,
            })),
        );
        let run = start_spec_run(&spec, &profile, assembly).unwrap();
        assert!(matches!(run.state(), RunState::Running {}));
        let lines = probe.lines();
        assert_eq!(lines.iter().any(|line| line.starts_with("x:submit:ok:")), accepted, "{lines:?}");
        if !accepted {
            assert!(lines.iter().any(|line| line.starts_with("x:submit:err:ezsdr.update_class:RS-52")));
            // The refused Action is not dispatched to anyone.
            assert!(!lines.iter().any(|line| line.starts_with("x:action:")), "{lines:?}");
        }
        assert!(run.finish_checked().termination.cleanup_failures.is_empty());
    }
}

#[test]
fn kc_17_a_scheduled_update_to_a_component_reaches_its_executor() {
    // P2-3 (review): a timed schedule update to a placed component passes validate's
    // target classification, KC-24's class check and arm's dispatch, and reaches the
    // Executor that owns the component. The entry states no class (item 3): the
    // component's own `ParamDecl` is read at admission.
    let (mut spec, profile) = component_class_docs();
    add_schedule(
        &mut spec,
        "radio",
        10,
        serde_json::json!({
            "kind": "update_parameter",
            "target": { "kind": "component", "component": "c1" },
            "key": "test.gain",
            "value": 3.0
        }),
    );
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 1, 1)));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe)));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    assert!(matches!(run.state(), RunState::Running {}));
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line.starts_with("x:action:component c1")), "{lines:?}");
    assert!(run.finish_checked().termination.cleanup_failures.is_empty());
}

#[test]
fn kc_24_a_component_value_takes_no_vocabulary_kind_check() {
    // KC-24 step 6 (review P1-2): a component parameter has an opaque schema, so a
    // value whose kind differs from the same-named Vocabulary key's is still the
    // component's to judge. `c1` declares `test.gain` (`cold`) and the Vocabulary
    // declares that key `Num`; a `Bool` update reaches the Executor through a Module
    // submission and through a scheduled entry, and is refused in neither.
    let (spec, profile) = component_class_docs();
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(ProbeExecutor::new("x", &probe).submitting(Action::UpdateParameter {
            target: Target::Component { component: Ident::parse("c1").unwrap() },
            key: Key::parse("test.gain").unwrap(),
            value: Value::from(true),
            class: ezsdr_kernel::module_api::UpdateClass::Cold,
            at: None,
        })),
    );
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line.starts_with("x:submit:ok:")), "{lines:?}");
    assert!(!lines.iter().any(|line| line.contains("ezsdr.value")), "no Vocabulary kind check applies to a component value: {lines:?}");
    let _ = run.finish_checked();

    // The scheduled origin: the same value, its class from the component's ParamDecl.
    let (mut spec, profile) = component_class_docs();
    add_schedule(
        &mut spec,
        "radio",
        10,
        serde_json::json!({
            "kind": "update_parameter",
            "target": { "kind": "component", "component": "c1" },
            "key": "test.gain",
            "value": true
        }),
    );
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 1, 1)));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe)));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    assert!(matches!(run.state(), RunState::Running {}));
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line.starts_with("x:action:component c1")), "{lines:?}");
    assert!(!lines.iter().any(|line| line.contains("ezsdr.value")), "no Vocabulary kind check applies to a scheduled component value: {lines:?}");
    let _ = run.finish_checked();
}

#[test]
fn rs_36_a_dropped_stop_must_not_mask_a_dropped_abort() {
    let probe = Probe::new();
    let (mut spec, profile) = distinct_resource_docs(&["left", "right"]);
    spec["policies"] = serde_json::json!({ "failure": { "ezsdr.LINK_BACKPRESSURE": "stop" } });
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    for (name, kind, severity) in [("left", "ezsdr.LINK_BACKPRESSURE", ezsdr_kernel::event::Severity::Warning), ("right", "ezsdr.STEP_LIVELOCK", ezsdr_kernel::event::Severity::Fatal)] {
        assembly.providers.insert(
            Ident::parse(name).unwrap(),
            Box::new(SteppedProvider::new(name, TestProvider::new(name, 2), &probe).emitting(kind, severity, 150).flooding(ezsdr_kernel::coordinator::EVENT_RING_DEPTH).with_wakeups(&[150])),
        );
    }
    let mut run = start_spec_run(&spec, &profile, assembly).unwrap();
    let _ = run.advance_to(TimePoint::new(run.now().domain(), 160));
    let manifest = run.finish_checked();
    eprintln!("transitions: {:?}; termination: {:?}", manifest.run.transitions, manifest.termination);
    for kind in ["ezsdr.LINK_BACKPRESSURE", "ezsdr.STEP_LIVELOCK"] {
        assert!(manifest.events.delivered.iter().any(|e| e.kind.as_str() == "ezsdr.EVENTS_DROPPED" && e.payload["kind"] == kind));
    }
    assert!(
        manifest.run.transitions.iter().any(|row| matches!(row.state, RunState::Stopping { mode: ezsdr_kernel::run::CleanupMode::Abort })),
        "a fatal STEP_LIVELOCK dropped behind a Stop must still abort"
    );
}

#[test]
fn rs_36_a_dropped_stop_body_stops_the_run_orderly() {
    // RS-36's `stop` half, on its own: `ezsdr.LINK_BACKPRESSURE` overridden to `stop`,
    // its body dropped by the full ring, and no other kind. Only the escalation flag
    // can end this Run, and it must end it **orderly** — the sibling test above keeps
    // the fatal kind, whose flag is the one that wins (KC-31, RS-26).
    let probe = Probe::new();
    let (mut spec, profile) = distinct_resource_docs(&["left"]);
    spec["policies"] = serde_json::json!({ "failure": { "ezsdr.LINK_BACKPRESSURE": "stop" } });
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(
        Ident::parse("left").unwrap(),
        Box::new(
            SteppedProvider::new("left", TestProvider::new("left", 2), &probe)
                .emitting("ezsdr.LINK_BACKPRESSURE", ezsdr_kernel::event::Severity::Warning, 150)
                .flooding(ezsdr_kernel::coordinator::EVENT_RING_DEPTH)
                .with_wakeups(&[150]),
        ),
    );
    let mut run = start_spec_run(&spec, &profile, assembly).unwrap();
    let root = run.now().domain();
    let _ = run.advance_to(TimePoint::new(root, 160));
    let manifest = run.finish_checked();
    let kind = ezsdr_kernel::event::EventKind::parse("ezsdr.LINK_BACKPRESSURE").unwrap();
    assert!(!manifest.events.delivered.iter().any(|event| event.kind == kind), "the body was dropped, so no test can react to it: {:?}", manifest.events.delivered);
    assert!(
        manifest.events.delivered.iter().any(|event| event.kind.as_str() == "ezsdr.EVENTS_DROPPED"
            && event.payload == serde_json::json!({ "kind": "ezsdr.LINK_BACKPRESSURE", "count": 1 })
            && event.source == EventSource::Kernel {}),
        "{:?}",
        manifest.events.delivered
    );
    assert!(matches!(manifest.termination.reason, Termination::Stopped {
        cause: StopCause::Policy { event: event_kind }
    } if event_kind == kind));
    assert!(
        manifest.run.transitions.iter().any(|row| matches!(row.state, RunState::Stopping { mode: ezsdr_kernel::run::CleanupMode::Orderly })),
        "a dropped body of a stop-reacting kind ends the Run orderly: {:?}",
        manifest.run.transitions
    );
}

/// A resource `radio`, two outputs `rec` and `rec2`, and a component `c1` on `exec`.
fn role_docs() -> (serde_json::Value, serde_json::Value) {
    let (mut spec, mut profile) = output_docs();
    let (executor_spec, executor_profile) = executor_docs();
    let mut second = spec["outputs"][0].clone();
    second["id"] = serde_json::json!("rec2");
    spec["outputs"].as_array_mut().unwrap().push(second);
    spec["graph"] = executor_spec["graph"].clone();
    profile["bindings"]["rec2"] = profile["bindings"]["rec"].clone();
    profile["bindings"]["exec"] = executor_profile["bindings"]["exec"].clone();
    profile["placements"]["islands"] = executor_profile["placements"]["islands"].clone();
    let mut second_link = profile["placements"]["links"][0].clone();
    second_link["to"]["component"] = serde_json::json!("rec2");
    profile["placements"]["links"].as_array_mut().unwrap().push(second_link);
    (spec, profile)
}

/// Runs `role_docs` with an Executor that submits a `Command` to `target`.
fn command_to(target: Target) -> Vec<String> {
    let (spec, profile) = role_docs();
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.sinks.insert(Ident::parse("rec2").unwrap(), Box::new(RecordingSink::new("rec2", &probe)));
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(ProbeExecutor::new("x", &probe).submitting(Action::Command {
            target,
            ns: ezsdr_kernel::spec::Namespace::parse("test").unwrap(),
            verb: Ident::parse("probe").unwrap(),
            params: BTreeMap::new(),
            at: None,
        })),
    );
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    assert!(run.finish_checked().termination.cleanup_failures.is_empty());
    probe.lines()
}

#[test]
fn kc_08_each_instance_is_given_its_source_root() {
    // A Provider's node, a Sink's output, an Executor's Island (KC-8); each Sink its
    // own output, though both are one Module.
    let lines = command_to(Target::Output { output: Ident::parse("rec").unwrap() });
    let mut sources = lines.iter().filter(|line| line.starts_with("source:")).collect::<Vec<_>>();
    sources.sort();
    assert_eq!(sources, ["source:p:node radio", "source:rec2:output rec2", "source:rec:output rec", "source:x:island 0"]);
}

#[test]
fn kc_08_each_instance_s_event_view_is_rooted_through_the_coordinator() {
    // KC-8, MA-5 (item 3; Sol review P1-1): every role's `ctx.events` is a root-bound
    // **view**, not the collector. Through a real Run each instance's view accepts its
    // own root and refuses another instance's source, `kernel` and `unforeseen`;
    // reverting `pipeline.rs`'s `collector.view(source)` to the collector turns every
    // one of these lines false, so the coordinator's own wiring is what is pinned.
    let (spec, profile) = role_docs();
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).checking_event_view()));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).checking_event_view()));
    assembly.sinks.insert(Ident::parse("rec2").unwrap(), Box::new(RecordingSink::new("rec2", &probe).checking_event_view()));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).checking_event_views()));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    assert!(run.finish_checked().termination.cleanup_failures.is_empty());
    let lines = probe.lines();
    for name in ["p", "rec", "rec2", "x"] {
        let line = format!("events:{name}:own=true:other=true:kernel=true:unforeseen=true");
        assert!(lines.iter().any(|observed| observed == &line), "{name}'s view is not rooted through the coordinator: {lines:?}");
    }
}

#[test]
fn kc_45_two_instances_writing_one_section_name_both_keep_it() {
    // Decision 2: a section is filed under its writer's source, so one name written by
    // two instances of one Module is two sections, not an overwrite.
    let (spec, profile) = distinct_resource_docs(&["a", "b"]);
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    for (name, samples) in [("a", 1), ("b", 2)] {
        assembly.providers.insert(Ident::parse(name).unwrap(), Box::new(TestProvider::new(name, 2).with_section("ezsdr.test.provider.details", serde_json::json!({ "samples": samples }))));
    }
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert_eq!(manifest.sections.len(), 2, "{:?}", manifest.sections);
    for (name, samples) in [("a", 1), ("b", 2)] {
        let content = manifest.section(&support::node_source(name), "ezsdr.test.provider.details");
        assert_eq!(content, Some(&serde_json::json!({ "samples": samples })), "{name}");
    }
}

#[test]
fn rs_14_a_capture_reaches_the_output_it_names_with_two_sinks_bound() {
    // #54: the verb compiles to the target it names; the Kernel chooses no recorder, so
    // with two bound a capture to `{output: rec2}` reaches `rec2` and only it.
    let (_, mut profile) = output_docs();
    for name in ["rec", "rec2"] {
        profile["bindings"][name] = serde_json::json!({
            "module": { "id": "ezsdr.test.sink", "version": { "major": 1, "minor": 0, "patch": 0 } },
            "feed": { "port": { "component": "radio", "port": "rx" }, "policy": "drop_oldest", "capacity": 4 }
        });
    }
    let mut second_link = profile["placements"]["links"][0].clone();
    second_link["to"]["component"] = serde_json::json!("rec2");
    profile["placements"]["links"].as_array_mut().unwrap().push(second_link);
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.registry = run_registry_classed();
    assembly.sinks.insert(Ident::parse("rec2").unwrap(), Box::new(RecordingSink::new("rec2", &probe)));
    let mut run = connect(&profile, &Default::default(), assembly).expect("Session profile is valid");
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let entry = run
        .submit(
            SessionAction::Vocabulary {
                ns: ns("test"),
                verb: Ident::parse("capture").unwrap(),
                target: Target::Output { output: Ident::parse("rec2").unwrap() },
                at: None,
                params: BTreeMap::from([(Key::parse("test.capture").unwrap(), Value::from(true))]),
            },
            None,
        )
        .unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{entry:?}");
    let _ = run.finish_checked();
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line == "rec2:action:output rec2"), "{lines:?}");
    assert!(!lines.iter().any(|line| line.starts_with("rec:action:") || line.starts_with("p:action:")), "{lines:?}");
}

#[test]
fn kc_24_a_module_actions_target_is_resolved_before_its_update_class() {
    // KC-24: step 3 (the target) precedes step 5 (the update class), so one Module
    // Action that breaks both is refused as a target.
    let (spec, profile) = executor_docs();
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(ProbeExecutor::new("x", &probe).submitting(Action::UpdateParameter {
            target: support::target("nothing"),
            key: Key::parse("test.gain").unwrap(),
            value: Value::from(1),
            // Not `test.gain`'s declared class, so step 5 has a refusal to raise if it
            // ever runs before step 3.
            class: UpdateClass::Cold,
            at: None,
        })),
    );
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    assert!(!run.effective()[&Ident::parse("radio").unwrap()].contains_key(&Key::parse("test.gain").unwrap()));
    let manifest = run.finish_checked();
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line.starts_with("x:submit:err:ezsdr.target:KC-23:")), "{lines:?}");
    assert!(!lines.iter().any(|line| line.contains("ezsdr.update_class")), "step 5 is never reached: {lines:?}");
    assert!(!lines.iter().any(|line| line.starts_with("p:action:")), "{lines:?}");
    assert!(manifest.termination.cleanup_failures.is_empty());
}

/// An `Emit` as a Module submits one (KC-24).
fn emit_action(payload: serde_json::Value) -> Action {
    Action::Emit {
        target: support::target("radio"),
        event: ezsdr_kernel::event::Event {
            source: support::node_source("radio"),
            time: TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0),
            severity: ezsdr_kernel::event::Severity::Info,
            kind: ezsdr_kernel::event::EventKind::parse("test.custom").expect("a test kind"),
            payload,
        },
    }
}

#[test]
fn kc_24_a_module_emit_is_dispatched_to_its_target() {
    // Item 3 does not change `Emit`'s route: admission, then dispatch to the target
    // Module — never a direct collector emission, and no delivered path of its own.
    // The target here is the Provider double, which takes the Action and records it.
    let (spec, profile) = executor_docs();
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting(emit_action(serde_json::json!({ "\u{540d}\u{524d}": "\u{65e5}\u{672c}\u{8a9e}" })))));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line.starts_with("p:action:Emit:radio@")), "{lines:?}");
    assert!(run.finish_checked().termination.cleanup_failures.is_empty());
}

#[test]
fn kc_24_a_module_update_is_checked_with_its_proposed_value() {
    // KC-24 step 12 (review P0-1): every `UpdateParameter` reaches the registered
    // checks with `proposed = { fragment: { key: value } }` — a Module's update
    // included, which step 10 does not coerce. `test.limits` judges `test.grid` only
    // where `test.flag` is true, and the update below is refused exactly because the
    // check sees the proposed 25 through the gate the configuration holds. With
    // `proposed` empty the check has nothing to judge and the update is admitted,
    // which is the safety regression this test pins.
    let (spec, mut profile) = executor_docs();
    profile["environment"] = serde_json::json!({ "test.limits": { "max_grid": 20.0, "gate": "test.flag" } });
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.checks = run_checks(true);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2).with_effective("test.flag", Value::from(true)), &probe)));
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(ProbeExecutor::new("x", &probe).submitting(Action::UpdateParameter {
            target: support::target("radio"),
            key: Key::parse("test.grid").unwrap(),
            value: Value::num(25.0).unwrap(),
            class: ezsdr_kernel::module_api::UpdateClass::Cold,
            at: None,
        })),
    );
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line.starts_with("x:submit:err:test.limits:")), "the check sees the proposed value: {lines:?}");
    assert!(!lines.iter().any(|line| line.starts_with("p:action:")), "{lines:?}");
    let manifest = run.finish_checked();
    assert!(manifest.termination.cleanup_failures.is_empty());
}

/// A check that refuses the proposed `test.grid = 25.0` and nothing else. It is the
/// direct witness of KC-24 step 12's `proposed` (review P0-1): a value no
/// configuration holds, so only an update that carries it can reach its refusal.
struct RefuseProposedGrid(ezsdr_kernel::spec::Namespace);

impl RefuseProposedGrid {
    fn new() -> RefuseProposedGrid {
        RefuseProposedGrid(ns("test.proposed"))
    }
}

impl ezsdr_kernel::binding::AdmissionCheck for RefuseProposedGrid {
    fn section(&self) -> &ezsdr_kernel::spec::Namespace {
        &self.0
    }
    fn stages(&self) -> &[ezsdr_kernel::binding::CheckStage] {
        &[ezsdr_kernel::binding::CheckStage::Runtime]
    }
    fn check(
        &self,
        _section: &serde_json::Value,
        _effective: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        _stage: ezsdr_kernel::binding::CheckStage,
    ) -> Vec<ezsdr_kernel::binding::Violation> {
        proposed
            .iter()
            .filter_map(|(fragment, values)| {
                let grid = values.get(&Key::parse("test.grid").unwrap())?;
                (*grid == Value::num(25.0).unwrap()).then(|| ezsdr_kernel::binding::Violation {
                    check: ns("test.proposed"),
                    key: Some(Key::parse("test.grid").unwrap()),
                    requested: Some(grid.clone()),
                    reason: format!("{fragment}: test.grid 25.0 is refused"),
                })
            })
            .collect()
    }
}

#[test]
fn kc_24_a_check_refuses_a_non_provider_update_with_its_proposed_value() {
    // The same step 12 for a non-Provider fragment (review P0-1): an update to a
    // component reaches the registered checks with its proposed value too. The value
    // is one no configuration holds, so only a check that receives `proposed` can
    // refuse it, and the component declares `test.grid` so the class check passes.
    let (mut spec, mut profile) = executor_docs();
    spec["graph"]["components"]["c1"]["params"] = serde_json::json!([
        { "key": "test.grid", "schema": {"type": "number"}, "update_class": "cold", "default": 2.0 }
    ]);
    profile["environment"] = serde_json::json!({ "test.proposed": {} });
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.checks.register(std::sync::Arc::new(RefuseProposedGrid::new()));
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(ProbeExecutor::new("x", &probe).submitting(Action::UpdateParameter {
            target: Target::Component { component: Ident::parse("c1").unwrap() },
            key: Key::parse("test.grid").unwrap(),
            value: Value::num(25.0).unwrap(),
            class: ezsdr_kernel::module_api::UpdateClass::Cold,
            at: None,
        })),
    );
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line.starts_with("x:submit:err:test.proposed:")), "the check sees the proposed value on a component fragment: {lines:?}");
    assert!(!lines.iter().any(|line| line.starts_with("x:action:")), "{lines:?}");
    let manifest = run.finish_checked();
    assert!(manifest.termination.cleanup_failures.is_empty());
}

/// A check that refuses `test.grid` with a violation naming another key, `test.count`:
/// the Kernel records the Action's own value for the key the violation names, and the
/// Action asked nothing of `test.count` (KC-24 step 12).
struct RefuseOtherKey(ezsdr_kernel::spec::Namespace);

impl RefuseOtherKey {
    fn new() -> RefuseOtherKey {
        RefuseOtherKey(ns("test.other"))
    }
}

impl ezsdr_kernel::binding::AdmissionCheck for RefuseOtherKey {
    fn section(&self) -> &ezsdr_kernel::spec::Namespace {
        &self.0
    }
    fn stages(&self) -> &[ezsdr_kernel::binding::CheckStage] {
        &[ezsdr_kernel::binding::CheckStage::Runtime]
    }
    fn check(
        &self,
        _section: &serde_json::Value,
        _effective: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        _stage: ezsdr_kernel::binding::CheckStage,
    ) -> Vec<ezsdr_kernel::binding::Violation> {
        proposed
            .values()
            .any(|values| values.contains_key(&Key::parse("test.grid").unwrap()))
            .then(|| ezsdr_kernel::binding::Violation {
                check: ns("test.other"),
                key: Some(Key::parse("test.count").unwrap()),
                requested: Some(Value::num(1.0).unwrap()),
                reason: "test.other: test.count is refused".to_owned(),
            })
            .into_iter()
            .collect()
    }
}

#[test]
fn kc_24_a_registered_check_s_violation_records_what_the_action_asked() {
    // KC-24 step 12: a registered check sees `proposed` after step 10's coercion, so
    // `test.limits` judges the snapped 20.0 — but the violation's `requested` is what the
    // Action asked (19.5), not the value the check saw. A violation of another key records
    // none: the Action asked nothing of it.
    let mut profile = profile_one();
    profile["environment"] = serde_json::json!({ "test.limits": { "max_grid": 19.9 } });
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.checks = run_checks(true);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2).with_grid(20.0)));
    let mut run = connect(&profile, &Default::default(), assembly).expect("valid Session entry");
    let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.grid").unwrap(), value: Value::num(19.5).unwrap(), at: None }, None).unwrap();
    let Outcome::Rejected { violations } = &entry.outcome else { panic!("the coerced value is outside the ceiling: {:?}", entry.outcome) };
    assert_eq!(violations.len(), 1, "the ceiling is the only refusal: {violations:?}");
    let violation = &violations[0];
    assert_eq!(violation.check, ns("test.limits"));
    assert_eq!(violation.key, Some(Key::parse("test.grid").unwrap()));
    assert_eq!(violation.requested, Some(Value::num(19.5).unwrap()), "the Action's value, not the coerced 20.0");
    assert!(violation.reason.contains("test.grid 20 exceeds the declared ceiling 19.9"), "the check judged the coerced value: {violation:?}");
    let _ = run.finish_checked();

    let mut profile = profile_one();
    profile["environment"] = serde_json::json!({ "test.other": {} });
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.checks = run_checks(false);
    assembly.checks.register(Arc::new(RefuseOtherKey::new()));
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2)));
    let mut run = connect(&profile, &Default::default(), assembly).expect("valid Session entry");
    let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.grid").unwrap(), value: Value::num(25.0).unwrap(), at: None }, None).unwrap();
    let Outcome::Rejected { violations } = &entry.outcome else { panic!("the check refuses the update: {:?}", entry.outcome) };
    assert_eq!(violations.len(), 1, "the check's refusal is the only one: {violations:?}");
    assert_eq!(violations[0].check, ns("test.other"));
    assert_eq!(violations[0].key, Some(Key::parse("test.count").unwrap()));
    assert_eq!(violations[0].requested, None, "the Action asked nothing of test.count");
    let _ = run.finish_checked();
}

/// A Provider double whose `coerce` applies `test.gain` as a `List` — a value outside
/// that `Num` declaration — and every other request as itself. It is how a test
/// reaches KC-24's step 11, the one refusal a conforming Provider would not produce,
/// and step 11 applies to the Session and schedule origins only: a Module's Action is
/// not coerced at all (KC-24 step 8's guard,
/// `kc_24_a_module_update_is_not_coerced_by_the_kernel`). Its instance is stepped, so
/// the coordinator holds no slot for it and no thread is involved.
struct KindWrongProvider {
    inner: TestProvider,
    /// The stream whose SampleClock this Provider declares at `prepare`, so a
    /// schedule entry can resolve its `SpecTime` against this instance (SB-16).
    declare_clock: Option<String>,
}

impl KindWrongProvider {
    fn new(inner: TestProvider) -> KindWrongProvider {
        KindWrongProvider { inner, declare_clock: None }
    }

    fn declaring(mut self, stream: &str) -> KindWrongProvider {
        self.declare_clock = Some(stream.to_owned());
        self
    }
}

impl ezsdr_kernel::module_api::Provider for KindWrongProvider {
    fn instance(&self) -> &ezsdr_kernel::module_api::ProviderInstance {
        self.inner.instance()
    }

    fn coerce(&self, request: &ezsdr_kernel::module_api::Requested) -> Result<ezsdr_kernel::module_api::CoerceReport, ezsdr_kernel::module_api::ModuleError> {
        use ezsdr_kernel::spec::{Coercion, Constraint, Scalar};
        let mut report = ezsdr_kernel::module_api::CoerceReport::default();
        for (key, constraint) in &request.constraints {
            let Constraint::Eq { value } = constraint else {
                continue;
            };
            let value = Value::Scalar(value.clone());
            if key.as_str() == "test.gain" || key.as_str() == "test.capture" {
                // A `List` where the declaration is a `Num`: step 11's refusal.
                let applied = Value::List(vec![Scalar::from(3)]);
                report.applied.insert(key.clone(), applied.clone());
                report.coercions.push(Coercion { key: key.clone(), requested: value, applied, reason: "wrapped the number in a list".to_owned() });
            } else {
                report.applied.insert(key.clone(), value);
            }
        }
        Ok(report)
    }

    fn prepare(&mut self, f: &ezsdr_kernel::plan::Fragment, ctx: ezsdr_kernel::module_api::PrepareContext) -> Result<ezsdr_kernel::plan::PrepareReport, ezsdr_kernel::module_api::ModuleError> {
        if let Some(stream) = &self.declare_clock {
            let stream_id = ezsdr_kernel::id::ResourceId::parse(stream).map_err(|e| ezsdr_kernel::module_api::ModuleError::rejected(format!("test: {e}")))?;
            let ratio = ezsdr_kernel::time::Rational::new(1_000_000_000, 1).map_err(|e| ezsdr_kernel::module_api::ModuleError::rejected(format!("test: {e}")))?;
            ctx.clocks.declare_sample_clock(stream_id, ctx.time.primary_root(), ratio).map_err(|e| ezsdr_kernel::module_api::ModuleError::rejected(format!("test: {e}")))?;
        }
        ezsdr_kernel::module_api::Provider::prepare(&mut self.inner, f, ctx)
    }

    fn arm(&mut self) -> Result<(), ezsdr_kernel::module_api::ModuleError> {
        Ok(())
    }

    fn start(&mut self, _at: Option<TimePoint>) -> Result<(), ezsdr_kernel::module_api::ModuleError> {
        Ok(())
    }

    fn stop(&mut self, _mode: ezsdr_kernel::module_api::StopMode) -> Result<(), ezsdr_kernel::module_api::ModuleError> {
        Ok(())
    }

    fn cleanup(&mut self) {}
}

#[test]
fn sb_02a_a_session_update_reads_a_numbered_declaration_s_class() {
    // SB-2a at KC-24: a Session's `SetParameter` names a concrete key, so step 5 reads
    // its update class from the numbered declaration that covers it, and step 6's
    // kind refusal names that same concrete key. The declaration's own spelling is no
    // key at all, exactly as another undeclared key is none.
    let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
    let set = |key_name: &str, value: Value| SessionAction::SetParameter { target: support::target("radio"), key: Key::parse(key_name).unwrap(), value, at: None };
    // `test.item` declares `hardware_timed` (SB-2a's numbered declaration), so an Int
    // value is admitted and recorded under the concrete key (KC-25).
    let admitted = run.submit(set("test.item0", Value::from(3)), None).unwrap();
    assert!(matches!(admitted.outcome, Outcome::Admitted { .. }), "{admitted:?}");
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()].get(&Key::parse("test.item0").unwrap()), Some(&Value::from(3)), "the admitted update is recorded under the concrete key");
    // The spelling `test.item` has no declaration to give a class.
    let spelled = run.submit(set("test.item", Value::from(3)), None).unwrap();
    assert!(
        matches!(spelled.outcome, Outcome::Rejected { ref violations }
            if violations.iter().any(|v| v.check == ns("ezsdr.update_class")
                && v.reason.contains("declares no update class"))),
        "the declaration's own spelling names no declaration: {spelled:?}"
    );
    // A `Bool` into the numbered `Int` declaration is step 6's refusal, and the words
    // it hands back name the key the caller wrote.
    let wrong_kind = run.submit(set("test.item1", Value::from(true)), None).unwrap();
    assert!(
        matches!(wrong_kind.outcome, Outcome::Rejected { ref violations }
            if violations.iter().any(|v| v.check == ns("ezsdr.value")
                && v.key == Some(Key::parse("test.item1").unwrap())
                && v.reason.contains("test.item1")
                && v.reason.contains("wanted Int"))),
        "step 6 names the concrete key: {wrong_kind:?}"
    );
    let _ = run.finish_checked();
}

#[test]
fn kc_24_an_admission_refusal_leaves_no_configuration_and_no_action_id() {
    // Pre-freeze item 3: a coerced value that fails step 11 is refused; the refused
    // update never reaches the configuration (KC-25), and a refused Action consumes no
    // id, so the ActionIds an admitted neighbour receives (KC-24's dispatch paragraph)
    // are the ones the refusals did not take.
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(KindWrongProvider::new(TestProvider::new("radio", 2).stepped())));
    let mut run = connect(&profile_one(), &Default::default(), assembly).expect("valid Session entry");
    let set = |key_name: &str, value: Value| SessionAction::SetParameter { target: support::target("radio"), key: Key::parse(key_name).unwrap(), value, at: None };

    let refused = run.submit(set("test.gain", Value::num(3.0).unwrap()), None).unwrap();
    assert!(
        matches!(refused.outcome, Outcome::Rejected { ref violations }
            if violations.iter().any(|v| v.check == ns("ezsdr.value")
                && v.key == Some(Key::parse("test.gain").unwrap())
                && v.requested == Some(Value::num(3.0).unwrap())
                && v.reason.contains("SB-2"))),
        "step 11 refusals name the key and transcribe the request: {refused:?}"
    );
    assert_eq!(refused.seq, 0, "a refused Action is still logged (RS-15)");

    // A key whose declaration fixes it — `test.count`'s `KeyDecl` states no class — is
    // step 5's declaration gap, refused at admission too and consuming no ActionId.
    let fixed = run.submit(set("test.count", Value::from(1)), None).unwrap();
    assert!(
        matches!(fixed.outcome, Outcome::Rejected { ref violations }
            if violations.iter().any(|v| v.check == ns("ezsdr.update_class")
                && v.key == Some(Key::parse("test.count").unwrap())
                && v.reason.contains("declares no update class"))),
        "step 5 refuses a fixed declaration: {fixed:?}"
    );
    assert_eq!(fixed.seq, 1);

    // A value of the wrong kind for its declaration is step 6, before the Provider's
    // `coerce`: a `Bool` into `test.gain`'s `Num` is refused as `ezsdr.value` with the
    // declaration's own words, not as whatever a coercion would have made of it.
    let wrong_kind = run.submit(set("test.gain", Value::from(true)), None).unwrap();
    assert!(
        matches!(wrong_kind.outcome, Outcome::Rejected { ref violations }
            if violations.iter().any(|v| v.check == ns("ezsdr.value")
                && v.key == Some(Key::parse("test.gain").unwrap())
                && v.reason.contains("wanted Num")
                && v.reason.contains("found Bool"))),
        "step 6 checks the requested value against its KeyDecl: {wrong_kind:?}"
    );
    assert_eq!(wrong_kind.seq, 2);

    // A valid neighbour is admitted, and its ActionId is 1: the refusals before it
    // consumed none.
    let admitted = run.submit(set("test.flag", Value::from(true)), None).unwrap();
    assert!(
        matches!(admitted.outcome, Outcome::Admitted { ref dispatched, .. }
            if dispatched == &[ezsdr_kernel::event::ActionId(1)]),
        "the refusals consumed no ActionId: {admitted:?}"
    );
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()].get(&Key::parse("test.flag").unwrap()), Some(&Value::from(true)), "the admitted update is recorded (KC-25)");

    // And the refused key once more: the configuration holds no value for it, so the
    // refusal did not write one on its way out.
    let refused_again = run.submit(set("test.gain", Value::num(3.0).unwrap()), None).unwrap();
    assert!(matches!(refused_again.outcome, Outcome::Rejected { .. }), "{refused_again:?}");
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()].get(&Key::parse("test.gain").unwrap()), None, "KC-25: the refused update is not applied");
    let manifest = run.finish_checked();
    assert_eq!(manifest.action_log.len(), 5);
    assert!(manifest.termination.cleanup_failures.is_empty());
}

#[test]
fn kc_24_a_update_is_refused_by_the_same_check_at_a_session_and_at_arm() {
    // Pre-freeze item 3: the same invalid update is refused by the same KC-24 check
    // whatever its origin. KC-28's front matter and KC-17's schedule resolution stand
    // outside the order, so the Session reports a `Rejected` entry and the schedule
    // reports `Failed { arm }` — but the refusal itself, the key it names and the
    // value it transcribes are one rule's.
    let set = |key_name: &str, value: Value| SessionAction::SetParameter { target: support::target("radio"), key: Key::parse(key_name).unwrap(), value, at: None };
    let submitted = {
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.registry = run_registry_classed();
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(KindWrongProvider::new(TestProvider::new("radio", 2).stepped())));
        let mut run = connect(&profile_one(), &Default::default(), assembly).expect("valid Session entry");
        // A valid value first, so the refusal below has a configuration to leave
        // alone rather than an absent key to agree with (KC-25).
        let good = run.submit(set("test.flag", Value::from(true)), None).unwrap();
        assert!(matches!(good.outcome, Outcome::Admitted { .. }), "{good:?}");
        let entry = run.submit(set("test.gain", Value::num(3.0).unwrap()), None).unwrap();
        assert_eq!(entry.seq, 1);
        assert_eq!(run.effective()[&Ident::parse("radio").unwrap()].get(&Key::parse("test.gain").unwrap()), None, "the refused update did not write the configuration (KC-25)");
        let _ = run.finish_checked();
        match entry.outcome {
            Outcome::Rejected { violations } => violations,
            other => panic!("a coerced value outside its declaration is refused: {other:?}"),
        }
    };

    let mut spec = spec_one();
    spec["schedule"] = serde_json::json!([{
        "at": { "clock": "radio", "offset_ticks": 0 },
        "action": {
            "kind": "update_parameter",
            "target": serde_json::to_value(support::target("radio")).unwrap(),
            "key": "test.gain",
            "value": 3.0
        }
    }]);
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(KindWrongProvider::new(TestProvider::new("radio", 2).stepped()).declaring("radio")));
    let run = start_spec_run(&spec, &profile_one(), assembly).expect("entry creates a Run");
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()].get(&Key::parse("test.gain").unwrap()), None, "a refused scheduled update is not recorded (KC-25)");
    let reason = failure(&run.finish_checked()).to_owned();
    assert!(reason.starts_with("KC-17: entry 0: ezsdr.value: test.gain"), "{reason}");
    assert!(reason.contains("SB-2"), "{reason}");

    let submitted = &submitted[0];
    assert_eq!(submitted.check, ns("ezsdr.value"), "{submitted:?}");
    assert_eq!(submitted.key, Some(Key::parse("test.gain").unwrap()));
    assert_eq!(submitted.requested, Some(Value::num(3.0).unwrap()));
    assert!(submitted.reason.contains("SB-2"), "{submitted:?}");
}

#[test]
fn kc_23_a_target_reaches_the_instance_of_its_role() {
    let resource = |name: &str| Target::Resource { resource: Ident::parse(name).unwrap(), path: String::new() };
    let output = |name: &str| Target::Output { output: Ident::parse(name).unwrap() };
    let component = |name: &str| Target::Component { component: Ident::parse(name).unwrap() };
    let received = |lines: &[String], prefix: &str| lines.iter().filter(|line| line.starts_with(prefix)).count();
    // Each role reaches its own instance, and only that one; with two Sinks bound,
    // `{output: rec2}` reaches `rec2` (#54).
    for (target, receiver) in
        [(resource("radio"), "p:action:Command:"), (output("rec2"), "rec2:action:output rec2"), (output("rec"), "rec:action:output rec"), (component("c1"), "x:action:component c1")]
    {
        let lines = command_to(target.clone());
        let all = ["p:action:", "rec:action:", "rec2:action:", "x:action:"].iter().map(|prefix| received(&lines, prefix)).sum::<usize>();
        assert_eq!((received(&lines, receiver), all), (1, 1), "{target}: {lines:?}");
    }
    // A name the Spec declares in another role, or not at all, is refused.
    for target in [output("radio"), component("radio"), resource("rec"), component("rec"), resource("c1"), output("c1"), output("exec"), resource("missing"), output("missing"), component("missing")] {
        let lines = command_to(target.clone());
        assert!(lines.iter().any(|line| line.starts_with("x:submit:err:ezsdr.target:KC-23:")), "{target}: {lines:?}");
        assert!(!lines.iter().any(|line| line.contains(":action:")), "{target}: {lines:?}");
    }
}

#[test]
fn kc_24_a_module_command_of_an_undeclared_verb_is_refused() {
    let (spec, profile) = role_docs();
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.sinks.insert(Ident::parse("rec2").unwrap(), Box::new(RecordingSink::new("rec2", &probe)));
    let command = Action::Command { target: Target::Output { output: Ident::parse("rec").unwrap() }, ns: ns("test"), verb: Ident::parse("captur").unwrap(), params: BTreeMap::new(), at: None };
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting(command)));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    assert!(run.finish_checked().termination.cleanup_failures.is_empty());
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line.starts_with("x:submit:err:ezsdr.vocabulary:KC-24: no loaded Vocabulary declares test.captur as a Command")), "{lines:?}");
    assert!(!lines.iter().any(|line| line.contains(":action:")), "{lines:?}");
}

#[test]
fn kc_24_a_module_update_of_an_operation_s_key_is_shown_the_command() {
    let (spec, profile) = role_docs();
    let probe = Probe::new();
    let mut assembly = output_assembly(&probe, None, None);
    assembly.sinks.insert(Ident::parse("rec2").unwrap(), Box::new(RecordingSink::new("rec2", &probe)));
    let update = Action::UpdateParameter {
        target: Target::Output { output: Ident::parse("rec").unwrap() },
        key: Key::parse("test.count").unwrap(),
        value: Value::from(1),
        class: UpdateClass::HardwareTimed,
        at: None,
    };
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting(update)));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    assert!(run.finish_checked().termination.cleanup_failures.is_empty());
    let lines = probe.lines();
    let expected = r#"x:submit:err:ezsdr.update_class:RS-52: test.count declares no update class; an operation asks for it: {"kind": "command", "target": ..., "ns": "test", "verb": ..., "params": {"test.count": ...}}, its verb one of capture, sweep, go, probe"#;
    assert!(lines.iter().any(|line| line.starts_with(expected)), "{lines:?}");
}

#[test]
fn kc_24_a_module_action_with_a_non_ascii_map_key_is_admitted_and_the_manifest_reads_back() {
    let value = Value::Map(BTreeMap::from([("日本語".to_owned(), Scalar::from(1))]));
    let target = support::target("radio");
    let key = Key::parse("test.gain").unwrap();
    let (bytes, waveform) = input_ref();
    let root = rig(Pacing::FreeRunning).root;
    let actions = [
        Action::UpdateParameter { target: target.clone(), key: key.clone(), value: value.clone(), class: UpdateClass::HardwareTimed, at: None },
        Action::Command {
            target: target.clone(),
            ns: ezsdr_kernel::spec::Namespace::parse("test").unwrap(),
            verb: Ident::parse("probe").unwrap(),
            params: BTreeMap::from([(key.clone(), value.clone())]),
            at: None,
        },
        Action::TxBurst {
            target: support::target("radio/tx"),
            waveform: waveform.clone().into(),
            repeat: false,
            at: ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(root, 10)),
            requested_at: None,
            late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
            metadata: BTreeMap::from([(key.clone(), value.clone())]),
        },
    ];
    for (action, dispatched) in actions.into_iter().zip([None, Some("p:action:Command:"), Some("p:action:TxBurst:")]) {
        let (mut spec, profile) = executor_docs();
        spec["inputs"] = serde_json::to_value([&waveform]).unwrap();
        let probe = Probe::new();
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.inputs.insert(waveform.hash.clone(), bytes.clone());
        assembly
            .providers
            .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
        assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting(action)));
        let run = start_spec_run(&spec, &profile, assembly).unwrap();
        let lines = probe.lines();
        match dispatched {
            Some(prefix) => assert!(lines.iter().any(|line| line.starts_with(prefix)), "{lines:?}"),
            None => {
                // The map is the wrong kind for the float key `test.gain`, so the
                // value-kind rule refuses it; ASCII is not a rule any more.
                let refusal = lines.iter().find(|line| line.starts_with("x:submit:err:ezsdr.value:")).unwrap_or_else(|| panic!("no value-kind refusal: {lines:?}"));
                assert!(!refusal.to_lowercase().contains("ascii"), "{refusal}");
                assert!(!lines.iter().any(|line| line.starts_with("p:action:UpdateParameter")), "a refused update is not dispatched: {lines:?}");
            }
        }
        let manifest = run.finish_checked();
        assert!(manifest.hash.is_some());
        assert!(manifest.termination.cleanup_failures.is_empty());
    }
}

#[test]
fn kc_24a_start_a_simulation_first_step_follows_the_batch() {
    // #103: the start's batch is dispatched under the admission lock, before the
    // first round; a submission from that round is admitted after it (KC-24a).
    let (mut spec, mut profile) = executor_docs();
    add_schedule(
        &mut spec,
        "radio",
        0,
        serde_json::json!({
            "kind": "update_parameter",
            "target": serde_json::to_value(support::target("radio")).unwrap(),
            "key": "test.gain",
            "value": 1.0
        }),
    );
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    let log = with_seen(&mut assembly, &mut profile);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 1, 1)));
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(ProbeExecutor::new("x", &probe).submitting(Action::UpdateParameter {
            target: support::target("radio"),
            key: Key::parse("test.gain").unwrap(),
            value: Value::num(2.0).unwrap(),
            class: UpdateClass::HardwareTimed,
            at: None,
        })),
    );
    let trace = StartTrace::default();
    let recorded = trace.clone();
    let started = start_on_worker(
        &probe,
        move |point, probe| {
            let reading = probe.read().expect("the Run is alive");
            recorded.push(point, reading);
            if point == start_probe::Point::Released {
                assert!(!reading.admission_held, "KC-24a: the admission lock is still held when the start releases it; the round would relock it");
            }
        },
        move || start_spec_run(&spec, &profile, assembly),
    );
    let run = started.finish();
    trace.assert_extent(&[
        start_probe::Point::Entered,
        start_probe::Point::BeforePublish,
        start_probe::Point::BeforeDispatch,
        start_probe::Point::Dispatching { next: 0 },
        start_probe::Point::Released,
    ]);
    assert!(probe.lines().iter().any(|line| line == "x:submit:ok:2"), "{:?}", probe.lines());
    assert_eq!(seen_for(&log, &Value::num(2.0).unwrap()), vec![Some(Value::num(1.0).unwrap())], "{:?}", probe.lines());
    assert_eq!(run.effective()[&Ident::parse("radio").unwrap()][&Key::parse("test.gain").unwrap()], Value::num(2.0).unwrap());
    assert!(matches!(run.state(), RunState::Running {}));
    assert!(run.finish_checked().termination.cleanup_failures.is_empty());
}

#[test]
fn kc_24a_start_reads_the_transition_clocks_outside_the_lock() {
    // KC-24a: every supplied call the start makes is made with neither the admission
    // lock nor the machine lock held, so no Module waits on a lock a callback needs.
    // The Running transition's pair is pinned: the Authority's now() first, then the
    // host clock's UTC, both before the admission lock.
    // Deschedule: only the start worker makes the recorded calls; the test thread
    // waits for it to return (10 s backstop), so a late worker delays the assertions
    // but cannot flip them.
    let probe = Probe::new();
    let mut rig = rig(Pacing::FreeRunning);
    let (authority, root) = SimAuthority::new(&rig.clocks, mref("ezsdr.test.provider"), Pacing::FreeRunning);
    rig.root = root;
    rig.manual = authority.manual();
    let log = ClockLog::default();
    let clock = WatchedClock::new(rig.host.clone(), log.clone());
    rig.assembly.authority = Box::new(WatchedAuthority::new(Box::new(authority), log.clone()));
    rig.assembly.host_clock = Arc::new(clock);
    rig.assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    let primary = rig.root;
    let trace = StartTrace::default();
    let recorded = trace.clone();
    let hook_log = log.clone();
    let started = start_on_worker(
        &probe,
        move |point, probe| {
            let reading = probe.read().expect("the Run is alive");
            recorded.push(point, reading);
            hook_log.push_point(point);
        },
        move || start_spec_run(&spec_one(), &profile_one(), rig.assembly),
    );
    let run = started.finish();
    // Everything the log holds now is the start's; cleanup's own calls (T7's subject) come later.
    let events = log.events();
    for call in log.calls() {
        assert!(
            !call.held.admission && !call.held.machine,
            "KC-24a: {:?} on {:?} ran under a coordinator lock (admission {}, machine {}); events: {events:?}",
            call.kind,
            call.thread,
            call.held.admission,
            call.held.machine
        );
    }
    let bp = events.iter().position(|event| matches!(event, LogEvent::Point(start_probe::Point::BeforePublish))).expect("the start reached BeforePublish");
    assert!(bp >= 2, "KC-24a: no clock reads were logged before BeforePublish; events: {events:?}");
    let now_sample = match &events[bp - 2] {
        LogEvent::Call(Call { kind: CallKind::Now, sample: Some(sample), .. }) => *sample,
        other => panic!("KC-24a: the event before the UTC read is {other:?}, not the Authority's now"),
    };
    let utc_sample = match &events[bp - 1] {
        LogEvent::Call(Call { kind: CallKind::Utc, sample: Some(sample), .. }) => *sample,
        other => panic!("KC-24a: the event before the publication is {other:?}, not the host clock's UTC read"),
    };
    let manifest = run.finish_checked();
    let row = manifest.run.transitions.iter().find(|row| matches!(row.state, RunState::Running {})).expect("the Run recorded Running");
    assert_eq!(row.host_utc_nanos, utc_sample, "the recorded UTC is not the sampled one; events: {events:?}");
    let at = row.at.expect("Running carries its runtime instant");
    assert_eq!(at.ticks_in(primary).expect("on the primary root"), now_sample, "the recorded instant is not the sampled one; events: {events:?}");
}

#[test]
fn kc_24a_cleanup_reads_the_stopping_and_cleaned_up_clocks_outside_the_machine_lock() {
    // KC-24a, KC-43: every transition's two reads are sampled before a lock is taken
    // and published with them, so neither the Authority's now() nor the host clock's
    // UTC runs under the machine lock. Every read of the two clocks in the run is
    // checked, and every transition after Created is pinned to its two samples.
    // Deschedule: one control thread runs the start and the cleanup in a Simulation
    // Run, and the log is read after `finish` returned; nothing can interleave.
    let probe = Probe::new();
    let mut rig = rig(Pacing::FreeRunning);
    let (authority, root) = SimAuthority::new(&rig.clocks, mref("ezsdr.test.provider"), Pacing::FreeRunning);
    rig.root = root;
    rig.manual = authority.manual();
    let log = ClockLog::default();
    let clock = WatchedClock::new(rig.host.clone(), log.clone());
    rig.assembly.authority = Box::new(WatchedAuthority::new(Box::new(authority), log.clone()));
    rig.assembly.host_clock = Arc::new(clock);
    rig.assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    let primary = rig.root;
    let run = start_spec_run(&spec_one(), &profile_one(), rig.assembly).expect("the fixture Run starts");
    let manifest = run.finish_checked();
    let calls = log.calls();
    let transitions = &manifest.run.transitions;
    assert!(matches!(transitions.first().map(|row| &row.state), Some(RunState::Created {})), "the first transition is not Created: {transitions:?}");
    assert!(transitions.iter().any(|row| matches!(row.state, RunState::Running {})), "the Run recorded no Running transition: {transitions:?}");
    assert!(transitions.iter().any(|row| matches!(row.state, RunState::Stopping { .. })), "the Run recorded no Stopping transition: {transitions:?}");
    assert!(transitions.iter().any(|row| matches!(row.state, RunState::CleanedUp { .. })), "the Run recorded no CleanedUp transition: {transitions:?}");
    let utc: Vec<&Call> = calls.iter().filter(|call| call.kind == CallKind::Utc).collect();
    assert_eq!(utc.len(), transitions.len(), "KC-43: the UTC reads are not one per transition; calls: {calls:?}");
    for (call, row) in utc.iter().zip(transitions) {
        assert_eq!(call.sample, Some(row.host_utc_nanos), "KC-43: the {:?} transition's UTC is not the sampled one; calls: {calls:?}", row.state);
    }
    // KC-24a: neither clock is read under the admission lock or the machine lock
    // anywhere in the run. This is checked before the pairs below, because a read
    // taken before its partner (N111-8's and N111-10's shape) leaves the pairs
    // intact whenever an earlier call of the same thread precedes the UTC read.
    for call in calls.iter().filter(|call| matches!(call.kind, CallKind::Now | CallKind::Utc)) {
        assert!(
            !call.held.machine && !call.held.admission,
            "KC-24a: {:?} on {:?} ran under a coordinator lock (admission {}, machine {}); calls: {calls:?}",
            call.kind,
            call.thread,
            call.held.admission,
            call.held.machine
        );
    }
    for row in transitions.iter().skip(1) {
        let position = calls.iter().position(|call| call.kind == CallKind::Utc && call.sample == Some(row.host_utc_nanos)).expect("the transition has its UTC read");
        let utc_call = &calls[position];
        assert!(
            !utc_call.held.machine && !utc_call.held.admission,
            "KC-24a: the {:?} transition's UTC read ran under a coordinator lock (admission {}, machine {}): {utc_call:?}; calls: {calls:?}",
            row.state,
            utc_call.held.admission,
            utc_call.held.machine
        );
        let now_call = calls[..position]
            .iter()
            .rev()
            .find(|call| call.thread == utc_call.thread)
            .unwrap_or_else(|| panic!("KC-43: the {:?} transition's UTC read has no earlier call on its thread; calls: {calls:?}", row.state));
        assert_eq!(now_call.kind, CallKind::Now, "KC-43: the call before the {:?} transition's UTC read is {now_call:?}, not the Authority's now; calls: {calls:?}", row.state);
        let at = row.at.expect("a transition after Created carries its runtime instant");
        assert_eq!(now_call.sample, Some(at.ticks_in(primary).expect("on the primary root")), "KC-43: the {:?} transition's instant is not the sampled one; calls: {calls:?}", row.state);
        assert!(
            !now_call.held.machine && !now_call.held.admission,
            "KC-24a: the {:?} transition's now read ran under a coordinator lock (admission {}, machine {}): {now_call:?}; calls: {calls:?}",
            row.state,
            now_call.held.admission,
            now_call.held.machine
        );
    }
    let cleaned_up = transitions.iter().find(|row| matches!(row.state, RunState::CleanedUp { .. })).expect("the Run recorded CleanedUp");
    assert_eq!(manifest.termination.at, cleaned_up.at, "KC-43: the termination's instant is not the CleanedUp transition's");
    assert_eq!(manifest.termination.host_utc_nanos, cleaned_up.host_utc_nanos, "KC-43: the termination's UTC is not the CleanedUp transition's");
}

#[test]
fn kc_24a_freeze_runs_cancels_outside_the_admission_lock() {
    // #111: RS-6 step 1 sets `frozen` and empties the queues under the admission
    // lock, drops it, and only then takes and cancels the handles -- all under the
    // freeze gate, which no Module's thread takes.
    // Deschedule: the start worker only builds the Run before `finish_checked()`; if it
    // is descheduled the test waits for it (10 s backstop) and reads the same values.
    // The freeze itself runs on the cleanup thread inside `finish_checked()` on this
    // thread, the one that waits there, so nothing the test does can interleave with
    // its points.
    let mut spec = spec_one();
    add_schedule(&mut spec, "radio", 1_000_000_000_000, serde_json::json!({ "kind": "stop", "target": null }));
    let mut second = spec["schedule"][0].clone();
    second["at"]["offset_ticks"] = serde_json::json!(2_000_000_000_000i64);
    spec["schedule"].as_array_mut().expect("the fixture schedule is an array").push(second);

    let probe = Probe::new();
    let mut rig = rig(Pacing::FreeRunning);
    let (authority, root) = SimAuthority::new(&rig.clocks, mref("ezsdr.test.provider"), Pacing::FreeRunning);
    rig.root = root;
    rig.manual = authority.manual();
    let log = ClockLog::default();
    let clock = WatchedClock::new(rig.host.clone(), log.clone());
    rig.assembly.authority = Box::new(WatchedAuthority::new(Box::new(authority), log.clone()));
    rig.assembly.host_clock = Arc::new(clock);
    rig.assembly
        .providers
        .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 10, 1).registering_at_arm("radio/rx")));
    let freezes = Arc::new(Mutex::new(Vec::<(start_probe::FreezePoint, start_probe::FreezeReading)>::new()));
    let recorded = freezes.clone();
    let started = start_on_worker(
        &probe,
        move |point, probe| {
            if point == start_probe::Point::Entered {
                let recorded = recorded.clone();
                probe.on_freeze(move |point, reading| recorded.lock().unwrap_or_else(|e| e.into_inner()).push((point, reading)));
            }
        },
        move || start_spec_run(&spec, &profile_one(), rig.assembly),
    );
    let run = started.finish();
    let manifest = run.finish_checked();

    // The two far-future stop entries are the two latest schedules; their handles are
    // what the freeze cancels.
    let calls = log.calls();
    let mut latest: Vec<Call> = calls.iter().filter(|call| call.kind == CallKind::Schedule).cloned().collect();
    latest.sort_by_key(|call| std::cmp::Reverse(call.sample));
    assert!(latest.len() >= 2, "RS-6 step 1: the two stop entries were not scheduled; calls: {calls:?}");
    let handles: Vec<_> = latest[..2].iter().map(|call| call.handle.expect("the schedule returned its handle")).collect();

    let cancels: Vec<&Call> = calls.iter().filter(|call| call.kind == CallKind::Cancel).collect();
    assert_eq!(cancels.len(), 2, "RS-6 step 1 cancels each held handle exactly once; calls: {calls:?}");
    for handle in &handles {
        let count = cancels.iter().filter(|call| call.handle == Some(*handle)).count();
        assert_eq!(count, 1, "RS-6 step 1 does not cancel {handle:?} exactly once; calls: {calls:?}");
    }
    for call in &cancels {
        assert_eq!(call.returned, Some(true), "RS-6 step 1: the cancel did not return; calls: {calls:?}");
        assert!(!call.held.admission, "KC-24a: the cancel ran under the admission lock; calls: {calls:?}");
        assert!(!call.held.machine, "KC-24a: the cancel ran under the machine lock; calls: {calls:?}");
        assert!(call.held.freeze, "KC-24a: the cancel ran outside the freeze gate; calls: {calls:?}");
    }

    let readings = freezes.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let points: Vec<start_probe::FreezePoint> = readings.iter().map(|(point, _)| *point).collect();
    assert_eq!(
        points,
        [start_probe::FreezePoint::Serialise, start_probe::FreezePoint::Serialised, start_probe::FreezePoint::BeforeDrop, start_probe::FreezePoint::Done,],
        "one performance of RS-6 step 1 reaches each point once, in order: {readings:?}"
    );
    let thread = readings[0].1.thread;
    assert!(readings.iter().all(|(_, reading)| reading.thread == thread), "RS-6 step 1's points are on one thread: {readings:?}");
    let at = |point| readings.iter().find(|(reached, _)| *reached == point).expect("the point was recorded").1;
    let serialise = at(start_probe::FreezePoint::Serialise);
    assert!(!serialise.held.freeze, "KC-24a: the freeze gate was already held at Serialise: {serialise:?}");
    let serialised = at(start_probe::FreezePoint::Serialised);
    assert!(serialised.held.freeze && !serialised.held.admission, "KC-24a: Serialised is not between the gate and the admission lock: {serialised:?}");
    let before_drop = at(start_probe::FreezePoint::BeforeDrop);
    assert!(before_drop.held.freeze && before_drop.held.admission && before_drop.dispatch_frozen, "KC-24a: BeforeDrop is not under both locks with dispatch frozen: {before_drop:?}");
    let done = at(start_probe::FreezePoint::Done);
    assert!(done.held.freeze && !done.held.admission && done.dispatch_frozen, "KC-24a: Done is not under the gate alone with dispatch frozen: {done:?}");

    assert!(manifest.termination.cleanup_failures.is_empty(), "the cleanup recorded failures: {:?}", manifest.termination.cleanup_failures);
    assert!(manifest.termination.undelivered.is_empty(), "RS-16: the freeze discarded Actions: {:?}", manifest.termination.undelivered);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }, "RS-10: the first end request fixes the reason");
}

#[test]
fn kc_24a_an_abort_in_the_unlocked_cleanup_window_escalates_the_remaining_steps() {
    // KC-24a, RS-10, KC-39: the Stopping entry samples its clocks before the machine
    // lock, so an Abort submitted in that window reaches the end while the cleanup's
    // steps run: they escalate, and the Stopping mode stays the orderly one the
    // cleanup began with.
    // Deschedule: W_f parks in the Stopping sample until the test has submitted the
    // Abort and opened `release`, so the Abort always lands in that window; a test
    // thread descheduled after it sees the parked line leaves W_f parked and changes
    // nothing, and W_f descheduled before now() makes the 10 s wait an infra failure.
    let (spec, profile) = executor_docs();
    let probe = Probe::new();
    let rig = rig(Pacing::FreeRunning);
    let worker = Arc::new(Mutex::new(None::<std::thread::ThreadId>));
    let taken = Arc::new(AtomicBool::new(false));
    let release = gate();
    let on_now = {
        let probe = probe.clone();
        let worker = worker.clone();
        let taken = taken.clone();
        let release = release.clone();
        move |call: &Call| {
            let Some(worker) = *worker.lock().unwrap_or_else(|e| e.into_inner()) else {
                return;
            };
            if call.thread != worker || taken.swap(true, Ordering::SeqCst) {
                return;
            }
            probe.record("finish:now:parked");
            wait(&release);
        }
    };
    let mut assembly = rig.assembly;
    assembly.authority = Box::new(WatchedAuthority::new(assembly.authority, ClockLog::default()).with_hooks(Hooks { on_now: Some(Arc::new(on_now)), ..Hooks::default() }));
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    let slot: Arc<Mutex<Option<Arc<dyn ActionSubmitter>>>> = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let run = start_spec_run(&spec, &profile, assembly).expect("the fixture Run starts");
    let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = {
        let worker = worker.clone();
        std::thread::spawn(move || {
            *worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::thread::current().id());
            let _ = tx.send(run.finish());
        })
    };
    assert!(probe.wait_for("finish:now:parked", std::time::Duration::from_secs(10)), "{}", infra("W_f did not reach the Stopping sample within 10 s"));
    let id = submitter.submit(Action::Abort { message: "test".to_owned() });
    assert!(id.is_ok(), "KC-24: an Abort is accepted in the cleanup window: {id:?}");
    open(&release);
    let manifest = match rx.recv_timeout(std::time::Duration::from_secs(10)) {
        Ok(manifest) => manifest,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            handle.join().expect("W_f does not panic");
            panic!("W_f returned no Manifest");
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("{}", infra("W_f did not return a Manifest within 10 s")),
    };
    handle.join().expect("W_f does not panic");
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }, "RS-10: the first end request fixes the reason");
    assert_eq!(manifest.termination.also, vec![Termination::Stopped { cause: StopCause::Abort { message: "test".to_owned() } }], "RS-10: the Abort is not recorded beside the first request");
    let stopping = manifest.run.transitions.iter().find(|row| matches!(row.state, RunState::Stopping { .. })).expect("the Run recorded Stopping");
    assert!(matches!(stopping.state, RunState::Stopping { mode: CleanupMode::Orderly }), "KC-43: the Stopping transition records {stopping:?}, not the orderly mode read before the Abort");
    assert_eq!(probe.with_prefix("p:stop"), vec!["p:stop:Abort".to_owned()], "KC-39: the Provider was not stopped with the escalated mode; lines: {:?}", probe.lines());
    assert!(manifest.termination.cleanup_failures.is_empty(), "the cleanup recorded failures: {:?}", manifest.termination.cleanup_failures);
}

#[test]
fn kc_24a_freeze_a_provider_holding_what_cancel_needs_while_it_submits_does_not_deadlock() {
    // #111: RS-6 step 1 drops the admission lock before it cancels, so a Module thread
    // that holds a lock the Authority's cancel waits for and then submits meets no lock
    // the freeze holds: its submission is refused at RS-6 and the cancel completes.
    // Additional killer for N111-1, whose row names T1.
    // Deschedule: W is gated by the cancel itself (the gate opens only inside the hook)
    // and M is held until W releases it, so no descheduling flips the order. If W is
    // descheduled after the gate opens, the cancel waits for M with a bounded try_lock
    // loop and fails as infra at 10 s, never with an unbounded lock.
    let (mut spec, profile) = executor_docs();
    add_schedule(&mut spec, "radio", 1_000_000_000_000, serde_json::json!({ "kind": "stop", "target": null }));
    let probe = Probe::new();
    let mut rig = rig(Pacing::FreeRunning);
    let (authority, root) = SimAuthority::new(&rig.clocks, mref("ezsdr.test.provider"), Pacing::FreeRunning);
    rig.root = root;
    rig.manual = authority.manual();
    let log = ClockLog::default();
    let cancel_gate = gate();
    let _release = OpenOnDrop(cancel_gate.clone());
    let held_by_w = Arc::new(Mutex::new(()));
    let timed_out = Arc::new(AtomicBool::new(false));
    let on_cancel = {
        let probe = probe.clone();
        let gate = cancel_gate.clone();
        let held_by_w = held_by_w.clone();
        let timed_out = timed_out.clone();
        move |call: &Call| {
            probe.record(format!("cancel:entered:admission={}:machine={}:freeze={}", call.held.admission, call.held.machine, call.held.freeze));
            open(&gate);
            if call.held.admission {
                // The mutant's freeze still holds the lock: return without M, so the kill
                // is the held assertion below and never a deadlock.
                return;
            }
            let begun = std::time::Instant::now();
            loop {
                match held_by_w.try_lock() {
                    Ok(guard) => {
                        drop(guard);
                        probe.record("cancel:done");
                        return;
                    }
                    Err(std::sync::TryLockError::Poisoned(guard)) => {
                        drop(guard.into_inner());
                        probe.record("cancel:done");
                        return;
                    }
                    Err(std::sync::TryLockError::WouldBlock) => {
                        if begun.elapsed() >= std::time::Duration::from_secs(10) {
                            timed_out.store(true, Ordering::SeqCst);
                            probe.record("cancel:timeout");
                            return;
                        }
                        std::thread::yield_now();
                    }
                }
            }
        }
    };
    rig.assembly.authority = Box::new(WatchedAuthority::new(Box::new(authority), log.clone()).with_hooks(Hooks { on_cancel: Some(Arc::new(on_cancel)), ..Hooks::default() }));
    rig.assembly
        .providers
        .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 10, 1).registering_at_arm("radio/rx")));
    let slot: Arc<Mutex<Option<Arc<dyn ActionSubmitter>>>> = Arc::new(Mutex::new(None));
    rig.assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let run = start_spec_run(&spec, &profile, rig.assembly).expect("the fixture Run starts");
    let start = run.start_instant().expect("the Run was armed").ticks_in(rig.root).expect("the start is on the primary root");
    let (handle, _instant) = far_future_stop(&log.calls(), start);
    let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
    let action = Action::UpdateParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: Value::num(2.0).unwrap(), class: UpdateClass::HardwareTimed, at: None };
    let id = submitter.submit(action.clone()).expect("KC-24: the submission is admitted while the Run is Running");
    // W takes M (what the Authority's cancel needs), submits through the Run's own
    // submitter, then records its release while it still holds M.
    let worker = {
        let probe = probe.clone();
        let gate = cancel_gate.clone();
        let held_by_w = held_by_w.clone();
        std::thread::spawn(move || {
            let guard = held_by_w.lock().unwrap_or_else(|e| e.into_inner());
            probe.record("w:holds_m");
            wait(&gate);
            let line = match submitter.submit(action) {
                Ok(id) => format!("w:submit:Ok({id:?})"),
                Err(violations) => format!("w:submit:Err({}:{})", violations[0].check.as_str(), violations[0].reason),
            };
            probe.record(line);
            probe.record("w:releasing_m");
            drop(guard);
        })
    };
    assert!(probe.wait_for("w:holds_m", std::time::Duration::from_secs(10)), "{}", infra("W did not take M within 10 s"));
    let (manifest_tx, manifest_rx) = std::sync::mpsc::channel();
    let finisher = std::thread::spawn(move || {
        let _ = manifest_tx.send(run.finish());
    });
    let manifest = match manifest_rx.recv_timeout(std::time::Duration::from_secs(10)) {
        Ok(manifest) => manifest,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            finisher.join().expect("W_f does not panic");
            panic!("W_f returned no Manifest");
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("{}", infra("W_f did not return a Manifest within 10 s")),
    };
    finisher.join().expect("W_f does not panic");
    worker.join().expect("W does not panic");
    assert!(!timed_out.load(Ordering::SeqCst), "{}", infra("the cancel waited more than 10 s for M"));
    let calls = log.calls();
    let cancels: Vec<&Call> = calls.iter().filter(|call| call.kind == CallKind::Cancel && call.handle == Some(handle)).collect();
    assert_eq!(cancels.len(), 1, "RS-6 step 1 cancels H once; calls: {calls:?}");
    assert!(!cancels[0].held.admission, "KC-24a: the freeze's cancel ran under the admission lock; calls: {calls:?}");
    assert!(cancels[0].held.freeze, "KC-24a: the freeze's cancel ran outside the freeze gate; calls: {calls:?}");
    assert_eq!(cancels[0].returned, Some(true), "RS-6 step 1: the cancel did not return; calls: {calls:?}");
    let lines = probe.lines();
    let submitted = lines.iter().find(|line| line.starts_with("w:submit:")).expect("W's submission returned");
    assert!(submitted.starts_with("w:submit:Err(ezsdr.dispatch:RS-6: dispatch is frozen)"), "KC-24a: the submission during the freeze was not refused at RS-6; lines: {lines:?}");
    assert_eq!(manifest.termination.undelivered, vec![id], "RS-16: the freeze discards exactly the Action the first submission was given; lines: {lines:?}");
    assert!(manifest.termination.cleanup_failures.is_empty(), "the cleanup recorded failures: {:?}", manifest.termination.cleanup_failures);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }, "RS-10: the first end request fixes the reason");
    let at = |line: &str| lines.iter().position(|observed| observed == line).unwrap_or_else(|| panic!("the line {line} is missing; lines: {lines:?}"));
    let entered = lines.iter().position(|line| line.starts_with("cancel:entered")).expect("the cancel entered");
    assert!(
        at("w:holds_m") < entered
            && entered < at("w:submit:Err(ezsdr.dispatch:RS-6: dispatch is frozen)")
            && at("w:submit:Err(ezsdr.dispatch:RS-6: dispatch is frozen)") < at("w:releasing_m")
            && at("w:releasing_m") < at("cancel:done"),
        "KC-24a: the freeze's cancel and W's submission did not interleave in the observed order; lines: {lines:?}"
    );
}

#[test]
fn kc_24a_freeze_a_handle_fired_before_its_cancel_is_not_a_failure() {
    // KC-30, RS-6 step 1: a handle whose callback fired before the freeze cancels it
    // makes `cancel` return false, which is not a failure. The cancel hook fires H's
    // callback itself, so the count and the outcome are deterministic.
    // Deschedule: the start and `finish_checked` run on this thread, and the hook runs
    // on the freeze's step thread inside the latter; nothing interleaves with the count.
    let mut spec = spec_one();
    add_schedule(&mut spec, "radio", 1_000_000_000_000, serde_json::json!({ "kind": "stop", "target": null }));
    let probe = Probe::new();
    let mut rig = rig(Pacing::FreeRunning);
    let (authority, root) = SimAuthority::new(&rig.clocks, mref("ezsdr.test.provider"), Pacing::FreeRunning);
    rig.root = root;
    rig.manual = authority.manual();
    let log = ClockLog::default();
    let instant = Arc::new(std::sync::atomic::AtomicI64::new(i64::MIN));
    let fired = Arc::new(Mutex::new(None::<Result<usize, String>>));
    let first = Arc::new(AtomicBool::new(false));
    let on_cancel = {
        let manual = rig.manual.clone();
        let fired = fired.clone();
        let instant = instant.clone();
        let first = first.clone();
        move |_call: &Call| {
            if first.swap(true, Ordering::SeqCst) {
                return;
            }
            let at = instant.load(Ordering::SeqCst);
            let result = manual.advance_to(TimePoint::new(root, at)).map_err(|error| format!("{error:?}"));
            *fired.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
        }
    };
    rig.assembly.authority = Box::new(WatchedAuthority::new(Box::new(authority), log.clone()).with_hooks(Hooks { on_cancel: Some(Arc::new(on_cancel)), ..Hooks::default() }));
    rig.assembly
        .providers
        .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 10, 1).registering_at_arm("radio/rx")));
    let run = start_spec_run(&spec, &profile_one(), rig.assembly).expect("the fixture Run starts");
    let start = run.start_instant().expect("the Run was armed").ticks_in(rig.root).expect("the start is on the primary root");
    let calls = log.calls();
    assert_eq!(calls.iter().filter(|call| call.kind == CallKind::Schedule).count(), 1, "the fixture schedules one handle; calls: {calls:?}");
    let (handle, ticks) = far_future_stop(&calls, start);
    instant.store(ticks, Ordering::SeqCst);
    let manifest = run.finish_checked();
    let fired = fired.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(fired, Some(Ok(1)), "KC-30: the Authority did not fire the handle's one callback before the freeze's cancel; calls: {:?}", log.calls());
    let calls = log.calls();
    let cancel = calls.iter().find(|call| call.kind == CallKind::Cancel && call.handle == Some(handle)).expect("RS-6 step 1 cancels the handle");
    assert_eq!(cancel.returned, Some(false), "KC-30: cancelling a handle that already fired did not return false; calls: {calls:?}");
    assert!(manifest.termination.cleanup_failures.is_empty(), "KC-30: a handle fired before its cancel is a cleanup failure: {:?}", manifest.termination.cleanup_failures);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }, "RS-10: the first end request fixes the reason");
    assert!(manifest.termination.also.is_empty(), "RS-10: no other request is recorded; {:?}", manifest.termination.also);
    assert!(manifest.termination.undelivered.is_empty(), "RS-16: the fixture queued no Action; {:?}", manifest.termination.undelivered);
}

/// T11/T12's fixture: `executor_docs()` with a timed `test.gain = 1.0` entry at offset 0
/// and H, the far-future untimed `stop`, and the Executor's first step submitting
/// `test.gain = 2.0` once the Run is Running (the same shared submitter the test thread
/// uses afterwards).
fn sweep_simulation_docs() -> (serde_json::Value, serde_json::Value) {
    let (mut spec, profile) = executor_docs();
    spec["schedule"] = serde_json::json!([
        {
            "at": { "clock": "radio", "offset_ticks": 0 },
            "action": { "kind": "update_parameter", "target": serde_json::to_value(support::target("radio")).unwrap(), "key": "test.gain", "value": 1.0 }
        },
        { "at": { "clock": "radio", "offset_ticks": 1_000_000_000_000i64 }, "action": { "kind": "stop", "target": null } }
    ]);
    (spec, profile)
}

/// The Module update the Executor submits in its first step (T11, T12).
fn sweep_module_update() -> Action {
    Action::UpdateParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: Value::num(2.0).unwrap(), class: UpdateClass::HardwareTimed, at: None }
}

#[test]
fn kc_24a_sweep_an_orderly_run_makes_no_supplied_call_under_a_lock() {
    // KC-24a (#111, #119): over the whole log of an orderly Simulation Run -- a timed
    // Action dispatched in the start batch, a Module Action submitted while Running, and
    // `finish` -- no supplied call (now, UTC, schedule, cancel, wait_until,
    // next_wakeup, relations) is made under the admission or the machine lock; H is
    // scheduled in the Armed window and cancelled once in the Stopping window.
    // Deschedule: a Simulation Run's whole control path (the start's round, the test
    // thread's submission and `finish_checked`) runs on this thread, and no other thread
    // makes a watched call, so a descheduled thread only delays the log's last entry.
    let (spec, profile) = sweep_simulation_docs();
    let probe = Probe::new();
    let mut rig = rig(Pacing::FreeRunning);
    let log = ClockLog::default();
    let clock = WatchedClock::new(rig.host.clone(), log.clone());
    rig.assembly.authority = Box::new(WatchedAuthority::new(rig.assembly.authority, log.clone()));
    rig.assembly.host_clock = Arc::new(clock);
    // The Module's update is refused (value 2.0), so the sweep also covers `emit_refusal`.
    rig.assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 10, 1).registering_at_arm("radio/rx").refusing(&[Value::num(2.0).unwrap()])),
    );
    let slot: Arc<Mutex<Option<Arc<dyn ActionSubmitter>>>> = Arc::new(Mutex::new(None));
    // #135: the Executor also books three wakes through the coordinator's hold and cancels the second, so the sweep sees the wrapper's `schedule` and `cancel` too.
    let booker = WakeBooker::new("x", &probe, BookOn::FirstStep, &[1_000, 2_000, 3_000]).cancelling(1);
    let booked = booker.handle_cell();
    rig.assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone()).submitting(sweep_module_update()).booking(booker)));
    let run = start_spec_run(&spec, &profile, rig.assembly).expect("the fixture Run starts");
    let start = run.start_instant().expect("the Run was armed").ticks_in(rig.root).expect("the start is on the primary root");
    let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
    let id = submitter.submit(sweep_module_update()).expect("KC-24: a Module update is admitted while the Run is Running");
    // The clock advances, so the Stopping and CleanedUp transitions' Now samples are not all 0.
    rig.manual.advance_to(TimePoint::new(rig.root, 500)).expect("the manual clock advances");
    let manifest = run.finish_checked();
    let calls = log.calls();
    let phases = sweep(&calls, &manifest.run.transitions, rig.root);
    let (handle, _instant) = far_future_stop(&calls, start);
    let (scheduled, _) = calls.iter().enumerate().find(|(_, call)| call.kind == CallKind::Schedule && call.handle == Some(handle)).expect("KC-20: H was scheduled");
    assert!(phases.armed.contains(&scheduled), "KC-20: H's Schedule is not in the Armed window; phases: {phases:?}; calls: {calls:?}");
    let cancels: Vec<(usize, &Call)> = calls.iter().enumerate().filter(|(_, call)| call.kind == CallKind::Cancel && call.handle == Some(handle)).collect();
    assert_eq!(cancels.len(), 1, "RS-6 step 1: H is cancelled exactly once; calls: {calls:?}");
    assert!(phases.stopping.contains(&cancels[0].0), "KC-24a: the Cancel of H is not in the Stopping window; phases: {phases:?}; calls: {calls:?}");
    // The wrapper's own calls run under no lock at all, the freeze's exemption being the coordinator's (#135): the consumer's cancel carries none, and the two kept wakes are cancelled under the gate.
    let wakes = booked.lock().unwrap().clone();
    assert_eq!(wakes.len(), 3, "the Executor booked three wakes; calls: {calls:?}");
    let cancels_of = |handle| calls.iter().filter(|call| call.kind == CallKind::Cancel && call.handle == Some(handle)).collect::<Vec<_>>();
    assert!(
        wakes.iter().all(|wake| calls.iter().any(|call| call.kind == CallKind::Schedule && call.handle == Some(*wake) && call.held == Held::default())),
        "a consumer's schedule ran under a lock; calls: {calls:?}"
    );
    assert_eq!(cancels_of(wakes[1]).len(), 1, "the consumer's cancel is the only one; calls: {calls:?}");
    assert_eq!(cancels_of(wakes[1])[0].held, Held::default(), "the consumer's own cancel ran under a lock; calls: {calls:?}");
    for kept in [wakes[0], wakes[2]] {
        assert!(cancels_of(kept).iter().any(|call| call.held == Held { freeze: true, ..Held::default() }), "step 1 cancels a kept wake under the freeze gate; calls: {calls:?}");
    }
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line == "p:update:test.gain=1.0"), "the timed Action did not reach the Provider; lines: {lines:?}");
    assert!(lines.iter().any(|line| line == "x:submit:ok:2"), "the Executor's Module update was not admitted; lines: {lines:?}");
    assert_eq!(id.0, 3, "the test thread's Module update did not take the next id; lines: {lines:?}");
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }, "RS-10: the orderly finish fixes the reason");
}

#[test]
fn kc_24a_sweep_an_abort_run_makes_no_supplied_call_under_a_lock() {
    // KC-24a (#111, #119): the same sweep for a Run ended by a Module `Action::Abort`
    // submitted while Running (no `finish` request first): the Stopping transition keeps
    // the abort mode and the Termination the Abort's cause.
    // Deschedule: as T11, every control-path step runs on this thread.
    let (spec, profile) = sweep_simulation_docs();
    let probe = Probe::new();
    let mut rig = rig(Pacing::FreeRunning);
    let log = ClockLog::default();
    let clock = WatchedClock::new(rig.host.clone(), log.clone());
    rig.assembly.authority = Box::new(WatchedAuthority::new(rig.assembly.authority, log.clone()));
    rig.assembly.host_clock = Arc::new(clock);
    rig.assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 10, 1).registering_at_arm("radio/rx").refusing(&[Value::num(2.0).unwrap()])),
    );
    let slot: Arc<Mutex<Option<Arc<dyn ActionSubmitter>>>> = Arc::new(Mutex::new(None));
    rig.assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone()).submitting(sweep_module_update())));
    let run = start_spec_run(&spec, &profile, rig.assembly).expect("the fixture Run starts");
    let start = run.start_instant().expect("the Run was armed").ticks_in(rig.root).expect("the start is on the primary root");
    let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
    submitter.submit(Action::Abort { message: "sweep".to_owned() }).expect("KC-24: an Abort is accepted while Running");
    // The clock advances, so the Stopping and CleanedUp transitions' Now samples are not all 0.
    rig.manual.advance_to(TimePoint::new(rig.root, 500)).expect("the manual clock advances");
    let manifest = run.finish_checked();
    let calls = log.calls();
    let phases = sweep(&calls, &manifest.run.transitions, rig.root);
    let (handle, _instant) = far_future_stop(&calls, start);
    let (scheduled, _) = calls.iter().enumerate().find(|(_, call)| call.kind == CallKind::Schedule && call.handle == Some(handle)).expect("KC-20: H was scheduled");
    assert!(phases.armed.contains(&scheduled), "KC-20: H's Schedule is not in the Armed window; phases: {phases:?}; calls: {calls:?}");
    let cancels: Vec<(usize, &Call)> = calls.iter().enumerate().filter(|(_, call)| call.kind == CallKind::Cancel && call.handle == Some(handle)).collect();
    assert_eq!(cancels.len(), 1, "RS-6 step 1: H is cancelled exactly once; calls: {calls:?}");
    assert!(phases.stopping.contains(&cancels[0].0), "KC-24a: the Cancel of H is not in the Stopping window; phases: {phases:?}; calls: {calls:?}");
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line == "p:update:test.gain=1.0"), "the timed Action did not reach the Provider; lines: {lines:?}");
    assert!(lines.iter().any(|line| line == "x:submit:ok:2"), "the Executor's Module update was not admitted; lines: {lines:?}");
    let stopping = manifest.run.transitions.iter().find(|row| matches!(row.state, RunState::Stopping { .. })).expect("the Run recorded Stopping");
    assert_eq!(stopping.state, RunState::Stopping { mode: CleanupMode::Abort }, "KC-43: the Stopping transition does not carry the abort mode: {stopping:?}");
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Abort { message: "sweep".to_owned() } }, "RS-10: the Abort's cause is not the reason");
    assert!(manifest.termination.also.is_empty(), "RS-10: the finish's own request is dropped; {:?}", manifest.termination.also);
}

#[test]
fn kc_24a_start_a_submission_from_start_is_refused_not_blocked() {
    // #103: `start_instances` runs before the admission lock, so a submission from
    // an instance's `start` is refused at KC-24 step 2 instead of waiting for it.
    let (spec, mut profile) = executor_docs();
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    let log = with_seen(&mut assembly, &mut profile);
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
    let slot: Arc<Mutex<Option<start_probe::Probe>>> = Arc::new(Mutex::new(None));
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(ProbeExecutor::new("x", &probe).submitting_from_start(
            Action::UpdateParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: Value::num(2.0).unwrap(), class: UpdateClass::HardwareTimed, at: None },
            slot.clone(),
        )),
    );
    let trace = StartTrace::default();
    let recorded = trace.clone();
    let hook_slot = slot.clone();
    let started = start_on_worker(
        &probe,
        move |point, probe| {
            let reading = probe.read().expect("the Run is alive");
            recorded.push(point, reading);
            if point == start_probe::Point::Entered {
                *hook_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(probe.clone());
            }
        },
        move || start_spec_run(&spec, &profile, assembly),
    );
    let run = started.finish();
    assert!(probe.lines().iter().any(|line| line == "x:start:held=false"), "{:?}", probe.lines());
    assert!(probe.lines().iter().any(|line| line.starts_with("x:start:err:ezsdr.run_state:RS-18")), "{:?}", probe.lines());
    assert!(!probe.lines().iter().any(|line| line.starts_with("x:start:ok:")), "{:?}", probe.lines());
    assert!(matches!(run.state(), RunState::Running {}));
    assert!(seen_for(&log, &Value::num(2.0).unwrap()).is_empty());
    assert!(!run.effective()[&Ident::parse("radio").unwrap()].contains_key(&Key::parse("test.gain").unwrap()));
    trace.assert_extent(&[start_probe::Point::Entered, start_probe::Point::BeforePublish, start_probe::Point::BeforeDispatch]);
    let _ = run.finish_checked();
}

#[test]
fn kc_24a_start_an_end_after_admission_records_the_batch_as_undelivered() {
    // #110 (S1): the batch's ids are taken when the whole schedule is admitted; an end
    // that arrives before the dispatch (here an Abort from the hook right after
    // admission) leaves the batch undelivered, named by those ids.
    let (mut spec, profile) = executor_docs();
    add_schedule(
        &mut spec,
        "radio",
        0,
        serde_json::json!({
            "kind": "update_parameter",
            "target": serde_json::to_value(support::target("radio")).unwrap(),
            "key": "test.gain",
            "value": 7.0
        }),
    );
    spec["schedule"].as_array_mut().expect("the fixture schedule is an array").push(serde_json::json!({
        "at": { "clock": "radio", "offset_ticks": 1_000_000_000_000i64 },
        "action": { "kind": "stop", "target": null }
    }));

    let probe = Probe::new();
    let mut rig = rig(Pacing::FreeRunning);
    let (authority, root) = SimAuthority::new(&rig.clocks, mref("ezsdr.test.provider"), Pacing::FreeRunning);
    rig.root = root;
    rig.manual = authority.manual();
    let log = ClockLog::default();
    let clock = WatchedClock::new(rig.host.clone(), log.clone());
    rig.assembly.authority = Box::new(WatchedAuthority::new(Box::new(authority), log.clone()));
    rig.assembly.host_clock = Arc::new(clock);
    rig.assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 10, 1)));
    let slot: Arc<Mutex<Option<Arc<dyn ActionSubmitter>>>> = Arc::new(Mutex::new(None));
    rig.assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let trace = StartTrace::default();
    let recorded = trace.clone();
    let hook_slot = slot.clone();
    let abort_id: Arc<Mutex<Option<ActionId>>> = Arc::new(Mutex::new(None));
    let hook_id = abort_id.clone();
    let started = start_on_worker(
        &probe,
        move |point, probe| {
            let reading = probe.read().expect("the Run is alive");
            recorded.push(point, reading);
            if point == start_probe::Point::Admitted {
                let submitter = hook_slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
                let id = submitter.submit(Action::Abort { message: "test".to_owned() });
                *hook_id.lock().unwrap_or_else(|e| e.into_inner()) = Some(id.expect("KC-24: an Abort is accepted"));
            }
        },
        move || start_spec_run(&spec, &profile, rig.assembly),
    );
    let run = started.finish();
    let start = run.start_instant().expect("the Run was armed").ticks_in(rig.root).expect("the start is on the primary root");
    let manifest = run.finish_checked();
    assert_eq!(manifest.termination.undelivered, vec![ActionId(1)], "KC-18, RS-16: the admitted batch is not recorded as undelivered");
    assert_eq!(abort_id.lock().unwrap_or_else(|e| e.into_inner()).take(), Some(ActionId(2)), "KC-24: the Abort did not draw the id after the batch's, so the batch took none at admission");
    let lines = probe.lines();
    assert!(!lines.iter().any(|line| line.starts_with("p:action:") || line.starts_with("p:update:") || line.starts_with("p:start:")), "nothing of the batch reached the Provider; lines: {lines:?}");
    trace.assert_extent(&[start_probe::Point::Entered, start_probe::Point::Admitted]);
    assert!(!trace.points().iter().any(|(point, _)| *point == start_probe::Point::BeforePublish), "the Run published Running after the end; trace: {:?}", trace.points());
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Abort { message: "test".to_owned() } }, "RS-10: the Abort's cause is not the reason");
    let calls = log.calls();
    let (handle, _) = far_future_stop(&calls, start);
    let cancels: Vec<&Call> = calls.iter().filter(|call| call.kind == CallKind::Cancel && call.handle == Some(handle)).collect();
    assert_eq!(cancels.len(), 1, "RS-6 step 1: H is cancelled exactly once; calls: {calls:?}");
    assert_eq!(cancels[0].returned, Some(true), "RS-6 step 1: the cancel did not return; calls: {calls:?}");
    assert!(cancels[0].held.freeze, "KC-24a: the cancel ran outside the freeze gate; calls: {calls:?}");
    assert!(
        !cancels[0].held.admission && !cancels[0].held.machine && !cancels[0].held.state,
        "KC-24a: the cancel ran under the admission, machine or a state lock (start_batch among them); calls: {calls:?}"
    );
}

#[test]
fn kc_24a_start_an_end_before_the_check_dispatches_nothing() {
    // #103: the end check after the publication returns before the batch's dispatch.
    let (mut spec, profile) = executor_docs();
    add_schedule(
        &mut spec,
        "radio",
        0,
        serde_json::json!({
            "kind": "update_parameter",
            "target": serde_json::to_value(support::target("radio")).unwrap(),
            "key": "test.gain",
            "value": 7.0
        }),
    );
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 1, 1)));
    let slot: Arc<Mutex<Option<Arc<dyn ActionSubmitter>>>> = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let trace = StartTrace::default();
    let recorded = trace.clone();
    let hook_slot = slot.clone();
    let abort_id: Arc<Mutex<Option<ActionId>>> = Arc::new(Mutex::new(None));
    let hook_id = abort_id.clone();
    let started = start_on_worker(
        &probe,
        move |point, probe| {
            let reading = probe.read().expect("the Run is alive");
            recorded.push(point, reading);
            if point == start_probe::Point::BeforePublish {
                let submitter = hook_slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
                let id = submitter.submit(Action::Abort { message: "test".to_owned() });
                *hook_id.lock().unwrap_or_else(|e| e.into_inner()) = Some(id.expect("KC-24: an Abort is accepted"));
            }
        },
        move || start_spec_run(&spec, &profile, assembly),
    );
    let run = started.finish();
    assert!(!run.effective()[&Ident::parse("radio").unwrap()].contains_key(&Key::parse("test.gain").unwrap()));
    assert_eq!(run.state(), RunState::CleanedUp { termination: Termination::Stopped { cause: StopCause::Abort { message: "test".to_owned() } } });
    assert_eq!(run.finish_checked().termination.undelivered, vec![ActionId(1)], "KC-18, RS-16: the admitted batch is not recorded as undelivered");
    assert_eq!(abort_id.lock().unwrap_or_else(|e| e.into_inner()).take(), Some(ActionId(2)), "KC-24: the Abort did not draw the id after the batch's, so the batch took none at admission");
    trace.assert_extent(&[start_probe::Point::Entered, start_probe::Point::BeforePublish]);
    assert!(!trace.points().iter().any(|(point, _)| *point == start_probe::Point::BeforeDispatch), "{:?}", trace.points());
}

#[test]
fn kc_24a_start_an_end_after_admission_of_an_empty_batch_records_nothing() {
    // #110 (S8): a schedule with no timed entry admits an empty batch, takes no id, and an end before the dispatch has nothing to record.
    let (spec, profile) = executor_docs();
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 1, 1)));
    let slot: Arc<Mutex<Option<Arc<dyn ActionSubmitter>>>> = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let abort_id: Arc<Mutex<Option<ActionId>>> = Arc::new(Mutex::new(None));
    let hook_id = abort_id.clone();
    let started = start_on_worker(
        &probe,
        move |point, _probe| {
            if point == start_probe::Point::Admitted {
                let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
                *hook_id.lock().unwrap_or_else(|e| e.into_inner()) = Some(submitter.submit(Action::Abort { message: "test".to_owned() }).expect("KC-24: an Abort is accepted"));
            }
        },
        move || start_spec_run(&spec, &profile, assembly),
    );
    let manifest = started.finish().finish_checked();
    assert_eq!(abort_id.lock().unwrap_or_else(|e| e.into_inner()).take(), Some(ActionId(1)), "an empty batch takes no id");
    assert!(manifest.termination.undelivered.is_empty(), "RS-16: an empty batch lists nothing; {:?}", manifest.termination.undelivered);
}

#[test]
fn kc_24a_start_an_end_during_start_records_the_batch_as_undelivered() {
    // #110 (S2b): `start_instances` sees the Abort an Executor's `start` submits, before
    // the admission lock; the batch was already admitted, so this end leaves it
    // undelivered and the Abort draws the id after it.
    let (mut spec, profile) = executor_docs();
    add_schedule(
        &mut spec,
        "radio",
        0,
        serde_json::json!({
            "kind": "update_parameter",
            "target": serde_json::to_value(support::target("radio")).unwrap(),
            "key": "test.gain",
            "value": 7.0
        }),
    );
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 1, 1)));
    let slot: Arc<Mutex<Option<start_probe::Probe>>> = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting_from_start(Action::Abort { message: "test".to_owned() }, slot.clone())));
    let trace = StartTrace::default();
    let recorded = trace.clone();
    let hook_slot = slot.clone();
    let started = start_on_worker(
        &probe,
        move |point, probe| {
            let reading = probe.read().expect("the Run is alive");
            recorded.push(point, reading);
            if point == start_probe::Point::Entered {
                *hook_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(probe.clone());
            }
        },
        move || start_spec_run(&spec, &profile, assembly),
    );
    let run = started.finish();
    let manifest = run.finish_checked();
    assert_eq!(manifest.termination.undelivered, vec![ActionId(1)], "KC-18, RS-16: the admitted batch is not recorded as undelivered");
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line == "x:start:ok:2"), "KC-24: the Abort from `start` did not draw the id after the batch's; lines: {lines:?}");
    assert!(!manifest.run.transitions.iter().any(|row| matches!(row.state, RunState::Running {})), "the Run recorded Running after the end; {:?}", manifest.run.transitions);
}

#[test]
fn kc_24a_start_an_end_after_admission_records_every_entry_in_admission_order() {
    // #110 (S4): the batch's ids are taken together in KC-17 order once every entry is
    // admitted, so the entry at offset 1000 (schedule index 1) holds id 1 even though
    // the schedule lists it second. The first Run ends at admission (both undelivered);
    // the second dispatches both, and their ids travel to the Provider.
    let (mut spec, profile) = executor_docs();
    let radio = serde_json::to_value(support::target("radio")).unwrap();
    spec["schedule"] = serde_json::json!([
        { "at": { "clock": "radio", "offset_ticks": 2000 }, "action": { "kind": "update_parameter", "target": radio.clone(), "key": "test.gain", "value": 7.0 } },
        { "at": { "clock": "radio", "offset_ticks": 1000 }, "action": { "kind": "update_parameter", "target": radio, "key": "test.gain", "value": 9.0 } }
    ]);

    let probe = Probe::new();
    let mut watched = rig(Pacing::FreeRunning);
    let (authority, root) = SimAuthority::new(&watched.clocks, mref("ezsdr.test.provider"), Pacing::FreeRunning);
    watched.root = root;
    watched.manual = authority.manual();
    watched.assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 1, 1)));
    let slot: Arc<Mutex<Option<Arc<dyn ActionSubmitter>>>> = Arc::new(Mutex::new(None));
    watched.assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let hook_slot = slot.clone();
    let (ended_spec, ended_profile) = (spec.clone(), profile.clone());
    let started = start_on_worker(
        &probe,
        move |point, _probe| {
            if point == start_probe::Point::Admitted {
                let submitter = hook_slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
                submitter.submit(Action::Abort { message: "test".to_owned() }).expect("KC-24: an Abort is accepted");
            }
        },
        move || start_spec_run(&ended_spec, &ended_profile, watched.assembly),
    );
    let manifest = started.finish().finish_checked();
    assert_eq!(manifest.termination.undelivered, vec![ActionId(1), ActionId(2)], "KC-18, RS-16: both admitted entries are not recorded as undelivered");

    // The second Run dispatches the same two entries; the ids are the batch's, in
    // admission order, not the schedule's.
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 1, 1)));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe)));
    let run = start_spec_run(&spec, &profile, assembly).expect("the fixture Run starts");
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line == "id:p:1:update:test.gain=9.0"), "the entry at offset 1000 does not carry id 1; lines: {lines:?}");
    assert!(lines.iter().any(|line| line == "id:p:2:update:test.gain=7.0"), "the entry at offset 2000 does not carry id 2; lines: {lines:?}");
    let manifest = run.finish_checked();
    assert!(manifest.termination.undelivered.is_empty(), "RS-16: a dispatched batch is not undelivered; {:?}", manifest.termination.undelivered);
}

#[test]
fn kc_24a_start_a_delivered_batch_is_not_undelivered() {
    // #110 (S5): the dispatch empties the batch's record, so an Action the Provider took
    // is not listed as undelivered, and its id travels with it.
    let (mut spec, profile) = executor_docs();
    add_schedule(
        &mut spec,
        "radio",
        0,
        serde_json::json!({
            "kind": "update_parameter",
            "target": serde_json::to_value(support::target("radio")).unwrap(),
            "key": "test.gain",
            "value": 7.0
        }),
    );
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 1, 1)));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe)));
    let run = start_spec_run(&spec, &profile, assembly).expect("the fixture Run starts");
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let lines = probe.lines();
    assert!(lines.iter().any(|line| line == "id:p:1:update:test.gain=7.0"), "the delivered Action does not carry the batch's id 1; lines: {lines:?}");
    let manifest = run.finish_checked();
    assert!(manifest.termination.undelivered.is_empty(), "KC-18, RS-16: a delivered batch is not undelivered; {:?}", manifest.termination.undelivered);
}

#[test]
fn kc_17_a_refused_entry_leaves_no_batch_ids() {
    // #110 (S7, N110-3): entry 1 is refused at admission under the `reject` policy
    // (`test.grid` has no value 19.5), so the Run fails at `arm` and takes no id for the
    // batch; the Abort the test submits from the freeze's cancel -- after the failure,
    // through the Executor's shared submitter -- draws the first id.
    let (mut spec, profile) = executor_docs();
    let radio = serde_json::to_value(support::target("radio")).unwrap();
    spec["schedule"] = serde_json::json!([
        { "at": { "clock": "radio", "offset_ticks": 0 }, "action": { "kind": "update_parameter", "target": radio.clone(), "key": "test.gain", "value": 7.0 } },
        { "at": { "clock": "radio", "offset_ticks": 0 }, "action": { "kind": "update_parameter", "target": radio, "key": "test.grid", "value": 19.5 } },
        { "at": { "clock": "radio", "offset_ticks": 1_000_000_000_000i64 }, "action": { "kind": "stop", "target": null } }
    ]);
    let probe = Probe::new();
    let mut rig = rig(Pacing::FreeRunning);
    rig.assembly.registry = run_registry_classed();
    let (authority, root) = SimAuthority::new(&rig.clocks, mref("ezsdr.test.provider"), Pacing::FreeRunning);
    rig.root = root;
    rig.manual = authority.manual();
    rig.assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2).with_grid(20.0), &probe).declaring("radio/rx", 1, 1)));
    let slot: Arc<Mutex<Option<Arc<dyn ActionSubmitter>>>> = Arc::new(Mutex::new(None));
    rig.assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let ids: Arc<Mutex<Vec<ActionId>>> = Arc::new(Mutex::new(Vec::new()));
    let hook_ids = ids.clone();
    let hook_slot = slot.clone();
    let on_cancel: Arc<dyn Fn(&Call) + Send + Sync> = Arc::new(move |_call: &Call| {
        let submitter = hook_slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
        let id = submitter.submit(Action::Abort { message: "refused".to_owned() }).expect("KC-24: an Abort is accepted");
        hook_ids.lock().unwrap_or_else(|e| e.into_inner()).push(id);
    });
    rig.assembly.authority = Box::new(WatchedAuthority::new(Box::new(authority), ClockLog::default()).with_hooks(Hooks { on_cancel: Some(on_cancel), ..Hooks::default() }));
    let run = start_spec_run(&spec, &profile, rig.assembly).expect("entry creates a Run");
    assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Arm, .. } }), "{:?}", run.state());
    let manifest = run.finish_checked();
    let reason = failure(&manifest);
    assert!(reason.contains("entry 1") && reason.contains("SB-46"), "the arm failure is not entry 1's coercion refusal: {reason}");
    assert!(manifest.termination.undelivered.is_empty(), "RS-16: a refused batch consumes no id and lists nothing; {:?}", manifest.termination.undelivered);
    let lines = probe.lines();
    assert!(!lines.iter().any(|line| line.starts_with("p:action:") || line.starts_with("p:update:")), "nothing was dispatched; lines: {lines:?}");
    assert_eq!(ids.lock().unwrap_or_else(|e| e.into_inner()).clone(), vec![ActionId(1)], "F4: the refused batch took ids of its own");
}

#[test]
fn kc_24a_sweep_a_simulation_device_lost_stamps_its_event_under_no_lock() {
    // KC-24a (#120 review): a Simulation Provider's `DeviceLost` is stamped by the Authority's `now()`
    // after the round's fault vector was taken out, so the fault vector's mutex is not held across it:
    // every call of the Run, `now()` of the `DEVICE_LOST` stamp included, ran with no lock held.
    // Deschedule: the whole Run runs on this thread, so no preemption reorders the log.
    let (mut spec, profile) = output_docs();
    spec["schedule"] = serde_json::json!([{ "at": { "clock": "radio", "offset_ticks": 1_000_000_000_000i64 }, "action": { "kind": "stop", "target": null } }]);
    spec["policies"] = serde_json::json!({ "failure": { "ezsdr.DEVICE_LOST": "continue" } });
    let probe = Probe::new();
    let log = ClockLog::default();
    let mut rig = rig(Pacing::FreeRunning);
    rig.assembly.authority = Box::new(WatchedAuthority::new(rig.assembly.authority, log.clone()));
    rig.assembly.host_clock = Arc::new(WatchedClock::new(rig.host.clone(), log.clone()));
    rig.assembly.providers.insert(
        Ident::parse("radio").unwrap(),
        Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 10, 1).registering_at_arm("radio/rx").device_lost_at(0)),
    );
    rig.assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe)));
    rig.assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let run = start_spec_run(&spec, &profile, rig.assembly).expect("the fixture Run starts");
    rig.manual.advance_to(TimePoint::new(rig.root, 500)).expect("the manual clock advances");
    let manifest = run.finish_checked();
    let lost = ezsdr_kernel::event::EventKind::parse("ezsdr.DEVICE_LOST").unwrap();
    assert!(manifest.events.delivered.iter().any(|event| event.kind == lost), "the fixture never lost its device, so the sweep says nothing about the stamp");
    let calls = log.calls();
    sweep(&calls, &manifest.run.transitions, rig.root);
}

/// The field types of `struct Shared` that are not locks of the coordinator's own. `Arc<super::keep::KeepRecord>` is the keep record, a leaf mutex with a condition variable of its own that no recording guard can wait on (KC-24a, RS-44d).
const NON_LOCK_FIELDS: [&str; 12] = [
    "Context",
    "Vec<ProviderSlot>",
    "Vec<SinkSlot>",
    "Vec<ExecutorSlot>",
    "Arc<dyn Authority>",
    "Arc<dyn TimeAuthority>",
    "ClockDomainId",
    "Atomic",
    "OnceLock<",
    "Arc<AtomicU64>",
    "Arc<super::keep::KeepRecord>",
    "Option<Arc<dyn crate::module_api::WaveformKeeper>>",
];
/// The fields that stay a raw `Mutex`: a Module's thread takes `store` without the coordinator, and a test installs `freeze_hook`.
const RAW_MUTEX_FIELDS: [&str; 2] = ["store", "freeze_hook"];

/// The fields of `struct Shared` whose type is neither `Locked<..>`, a named non-lock type nor an excluded field.
fn unrecorded_fields(text: &str) -> Vec<String> {
    let body = text.split("pub(super) struct Shared {").nth(1).and_then(|rest| rest.split("\n}\n").next()).expect("the source has `struct Shared`");
    body.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//") && !line.starts_with("#["))
        .filter_map(|line| {
            let (name, ty) = line.trim_start_matches("pub(super) ").split_once(':')?;
            let ty = ty.trim();
            let holds_lock = ["Mutex<", "RwLock<", "Condvar"].iter().any(|lock| ty.contains(lock));
            let known = ty.starts_with("Locked<") || ty.starts_with("Arc<Locked<") || (NON_LOCK_FIELDS.iter().any(|prefix| ty.starts_with(prefix)) && !holds_lock) || RAW_MUTEX_FIELDS.contains(&name);
            (!known).then(|| name.to_owned())
        })
        .collect()
}

#[test]
fn kc_24a_every_shared_lock_is_a_recording_lock() {
    // KC-24a: every field of `struct Shared` is a `Locked<T>` (so the sweep sees its guard), a named non-lock type, or one of the two raw mutexes. A mutex behind a type alias, an `RwLock` or any other new type is unknown and fails. Out of scope: the slot locks (`ProviderSlot` and the like, a Module's own) and `Queue.state`, which live outside `Shared`; the round's fault vector lives there too and is checked below.
    let text = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/coordinator/state.rs")).unwrap();
    let unknown = unrecorded_fields(&text);
    assert!(unknown.is_empty(), "KC-24a: a field of `Shared` that is not a `Locked<T>` or a named non-lock type: {unknown:?}");
    for name in RAW_MUTEX_FIELDS {
        let declared = text.lines().any(|line| line.trim_start().starts_with(&format!("pub(super) {name}: ")) && line.contains("Mutex<"));
        assert!(declared, "the exclusion list names {name}, which is no longer a raw mutex field of `Shared`");
    }
    for (from, to) in [("pub(super) links: Locked<", "pub(super) links: Mutex<"), ("pub(super) links: Locked<Vec<(DataLinkDecl, Arc<dyn crate::stream::DataLink>)>>", "pub(super) links: LinkTable")] {
        let mutated = text.replace(from, to);
        assert_ne!(mutated, text, "the self-check's replacement matched");
        assert!(unrecorded_fields(&mutated).contains(&"links".to_owned()), "the scan misses `{to}`");
    }
    let stepping = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/coordinator/stepping.rs")).unwrap();
    assert!(stepping.contains("struct Fault(Locked<"), "KC-24a: the round's fault vector is a raw mutex, so a supplied call under it is not seen");
    let hidden = text.replace("pub(super) routing: OnceLock<Routing>", "pub(super) routing: OnceLock<Mutex<Routing>>");
    assert_ne!(hidden, text, "the self-check's replacement matched");
    assert!(unrecorded_fields(&hidden).contains(&"routing".to_owned()), "the scan accepts a lock inside an allowed type");
}

#[test]
fn kc_24a_sweep_a_run_with_a_link_makes_no_supplied_call_under_a_lock() {
    // KC-24a (#121): a Simulation Run with a Sink and a link, finished: RS-6 step 6's
    // `drops()` is a supplied call, made in the Stopping window and, like every other,
    // with no lock of the coordinator's held; the Manifest reads the count it returned.
    // Deschedule: the whole Run runs on this thread (the Sink's and the Provider's calls
    // too), so no thread's preemption reorders the log.
    let (mut spec, profile) = output_docs();
    // H, the far-future untimed stop (KC-20), so the Run schedules and cancels like T11's.
    spec["schedule"] = serde_json::json!([{ "at": { "clock": "radio", "offset_ticks": 1_000_000_000_000i64 }, "action": { "kind": "stop", "target": null } }]);
    let probe = Probe::new();
    let log = ClockLog::default();
    let mut rig = rig(Pacing::FreeRunning);
    rig.assembly.authority = Box::new(WatchedAuthority::new(rig.assembly.authority, log.clone()));
    rig.assembly.host_clock = Arc::new(WatchedClock::new(rig.host.clone(), log.clone()));
    rig.assembly
        .providers
        .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 10, 1).registering_at_arm("radio/rx")));
    rig.assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe)));
    rig.assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe).logging_drops(&log)));
    let run = start_spec_run(&spec, &profile, rig.assembly).expect("the fixture Run starts");
    rig.manual.advance_to(TimePoint::new(rig.root, 500)).expect("the manual clock advances");
    let manifest = run.finish_checked();
    let calls = log.calls();
    let phases = sweep(&calls, &manifest.run.transitions, rig.root);
    let drops: Vec<(usize, &Call)> = calls.iter().enumerate().filter(|(_, call)| call.kind == CallKind::Drops).collect();
    assert_eq!(drops.len(), 1, "RS-6 step 6: one link, one drops() call; calls: {calls:?}");
    assert!(phases.stopping.contains(&drops[0].0), "RS-6 step 6: the drops() call is not in the Stopping window; phases: {phases:?}; calls: {calls:?}");
    assert_eq!(drops[0].1.held, support::start_window::Held::default(), "KC-24a: drops() ran under a lock; calls: {calls:?}");
    assert_eq!(manifest.links.len(), 1, "{:?}", manifest.links);
    assert_eq!(manifest.links[0].drops, Some(0), "SC-20: the Manifest lost the count step 6 read");
    assert!(manifest.termination.cleanup_failures.is_empty(), "the cleanup recorded failures: {:?}", manifest.termination.cleanup_failures);
}

/// What `run_with_wedged_drops` returns once the Manifest has arrived. `_release` opens the wedge when it drops.
struct WedgedDrops {
    manifest: ezsdr_kernel::manifest::Manifest,
    probe: Probe,
    log: ClockLog,
    before_release: Arc<std::sync::atomic::AtomicUsize>,
    /// The abandoned `drops()` had not returned when the Manifest arrived.
    still_parked: bool,
    _release: OpenOnDrop,
}

/// Two links, the second's `drops()` wedged in RS-6 step 6 after the first returned a seeded 1: finishes the Run on a thread and waits for its Manifest. With `early_release`, the wedge opens on the `CleanedUp` transition's `Now`, after the timeout was recorded and before the Manifest is assembled; without it, it stays parked until the Manifest has arrived.
fn run_with_wedged_drops(early_release: bool) -> WedgedDrops {
    let (spec, profile) = two_link_docs();
    let probe = Probe::new();
    let log = ClockLog::default();
    let wedge = gate();
    let _release = OpenOnDrop(wedge.clone());
    let run_probe: Arc<Mutex<Option<start_probe::Probe>>> = Arc::new(Mutex::new(None));
    let before_release = Arc::new(std::sync::atomic::AtomicUsize::new(usize::MAX));
    let on_now = {
        let (probe, log, wedge, run_probe, before_release) = (probe.clone(), log.clone(), wedge.clone(), run_probe.clone(), before_release.clone());
        let released = AtomicBool::new(false);
        move |_call: &Call| {
            if log.calls().iter().filter(|call| call.kind == CallKind::Drops).count() < 2 || released.swap(true, Ordering::SeqCst) {
                return;
            }
            let reading = || run_probe.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(start_probe::Probe::read).map(|reading| reading.link_drops_len);
            before_release.store(reading().unwrap_or(usize::MAX - 1), Ordering::SeqCst);
            open(&wedge);
            let begun = std::time::Instant::now();
            while reading() != Some(2) && begun.elapsed() < std::time::Duration::from_secs(10) {
                std::thread::yield_now();
            }
            probe.record(if reading() == Some(2) { "hook:late_write_done" } else { "hook:late_write_timeout" });
        }
    };
    let mut assembly = output_assembly(&probe, None, None);
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe).seeding_one_drop_into("c1").wedging_drops_of(1, &wedge, &log)));
    let on_now: Option<support::start_window::CallHook> = early_release.then(|| Arc::new(on_now) as support::start_window::CallHook);
    assembly.authority = Box::new(WatchedAuthority::new(assembly.authority, log.clone()).with_hooks(Hooks { on_now, ..Hooks::default() }));
    assembly.host_clock = Arc::new(WatchedClock::new(Arc::new(FakeHostClock::new()), log.clone()));
    let slot = run_probe.clone();
    let started = start_on_worker(
        &probe,
        move |point, p| {
            if point == start_probe::Point::Entered {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.clone());
            }
        },
        move || start_spec_run(&spec, &profile, assembly),
    );
    let run = started.finish();
    let (tx, rx) = std::sync::mpsc::channel();
    let finisher = std::thread::spawn(move || {
        let _ = tx.send(run.finish());
    });
    let manifest = match rx.recv_timeout(std::time::Duration::from_secs(30)) {
        Ok(manifest) => manifest,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            finisher.join().expect("the finisher does not panic");
            panic!("the finisher returned no Manifest");
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("{}", infra("the Manifest did not arrive within 30 s")),
    };
    let still_parked = !probe.lines().iter().any(|line| line == "link:drops:returned:1");
    finisher.join().expect("the finisher does not panic");
    WedgedDrops { manifest, probe, log, before_release, still_parked, _release }
}

#[test]
fn kc_24a_cleanup_calls_drops_with_no_lock_and_a_wedged_drops_does_not_hang_the_manifest() {
    // KC-24a, KC-44, KC-45 (#121): the second of two links' `drops()` wedges in RS-6 step 6
    // after the first returned a seeded 1. (1) Both `drops()` entries logged no lock held;
    // (2) while it is wedged and RS-8a has abandoned the step, `link_drops` holds nothing
    // (the snapshot is all or none); the abandoned call is then released on the
    // `CleanedUp` transition's `Now` -- after the timeout was recorded, before the
    // Manifest is assembled -- and writes its complete snapshot; (3) the Manifest arrives
    // with the `FlushEvents` timeout recorded and (4) every link's `drops` null, the late
    // snapshot refused.
    // Deschedule: the hook runs on the cleanup thread at the `CleanedUp` sample, which
    // follows the abandonment whatever the worker's schedule: it keys on the logged
    // `drops()` entries, not on the worker's later probe line, and every wait in it is a
    // condition; the test thread only waits for the Manifest.
    let WedgedDrops { manifest, probe, log, before_release, .. } = run_with_wedged_drops(true);
    assert!(probe.wait_for("hook:late_write_done", std::time::Duration::from_secs(10)), "{}; lines: {:?}", infra("the release hook did not see the late snapshot written"), probe.lines());
    assert!(probe.wait_for("link:drops:returned:1", std::time::Duration::from_secs(10)), "{}", infra("the abandoned drops() did not return within 10 s"));
    let calls = log.calls();
    let drops: Vec<(usize, &Call)> = calls.iter().enumerate().filter(|(_, call)| call.kind == CallKind::Drops).collect();
    assert_eq!(drops.len(), 2, "RS-6 step 6: two links, two drops() calls; calls: {calls:?}");
    for (_, call) in &drops {
        assert_eq!(call.held, support::start_window::Held::default(), "KC-24a: drops() ran under a lock; calls: {calls:?}");
    }
    // The hook opened the gate at the first `Now` after the second entry: the CleanedUp transition's, the last `Utc`'s predecessor on its thread.
    let released_at = calls.iter().enumerate().skip(drops[1].0).find(|(_, call)| call.kind == CallKind::Now).map(|(index, _)| index).expect("a Now follows the wedged drops() entry");
    assert_eq!(calls.iter().rposition(|call| call.kind == CallKind::Utc), Some(released_at + 1), "the release was not at the CleanedUp sample; calls: {calls:?}");
    assert_eq!(before_release.load(Ordering::SeqCst), 0, "RS-6 step 6: a partial snapshot was stored while the second drops() was wedged");
    let flush: Vec<_> = manifest.termination.cleanup_failures.iter().filter(|failure| failure.step == ezsdr_kernel::run::CleanupStep::FlushEvents).collect();
    assert!(flush.len() == 1 && flush[0].timed_out, "RS-8a: step 6 was not recorded as abandoned: {:?}", manifest.termination.cleanup_failures);
    assert_eq!(manifest.links.iter().map(|link| link.drops).collect::<Vec<_>>(), [None, None], "KC-45: an abandoned step 6's late snapshot reached the Manifest");
    assert!(manifest.hash.is_some());
}

#[test]
fn kc_24a_a_wedged_drops_parked_until_the_manifest_arrives_does_not_hold_it_up() {
    // KC-24a, KC-45 (#121): the second link's `drops()` stays wedged for the whole of RS-6
    // step 6, RS-8a's abandonment of it and the Manifest's assembly. The Manifest arrives with
    // the `FlushEvents` timeout recorded and every `drops` null while the abandoned call has
    // not returned: assembly waits on no lock and no signal the wedged call holds; the call
    // is released only afterwards, and the sealed Manifest is not changed by its late return.
    // Deschedule: the wedge opens only after the Manifest arrived (the helper's order), and
    // the only timing is the 30 s infra backstop.
    let WedgedDrops { manifest, probe, log, still_parked, _release, .. } = run_with_wedged_drops(false);
    assert!(still_parked, "the abandoned drops() returned before the Manifest arrived, so the Manifest did not arrive while it was parked; lines: {:?}", probe.lines());
    let flush: Vec<_> = manifest.termination.cleanup_failures.iter().filter(|failure| failure.step == ezsdr_kernel::run::CleanupStep::FlushEvents).collect();
    assert!(flush.len() == 1 && flush[0].timed_out, "RS-8a: step 6 was not recorded as abandoned: {:?}", manifest.termination.cleanup_failures);
    assert_eq!(manifest.links.iter().map(|link| link.drops).collect::<Vec<_>>(), [None, None], "KC-45: a Manifest sealed while step 6's call was parked carries a count");
    assert!(manifest.hash.is_some());
    drop(_release);
    assert!(probe.wait_for("link:drops:returned:1", std::time::Duration::from_secs(10)), "{}", infra("the abandoned drops() did not return within 10 s"));
    let calls = log.calls();
    assert_eq!(calls.iter().filter(|call| call.kind == CallKind::Drops).count(), 2, "RS-6 step 6: two links, two drops() calls; calls: {calls:?}");
}

// ---------------------------------------------------------------- #128: the delivery bound (RS-34a, RS-34b)

fn radio_id() -> Ident {
    Ident::parse("radio").unwrap()
}

/// A Spec Run whose `radio` is `provider`, N = `n`, the Spec's failure policy `failure` (null for none), run past tick 160 and finished.
fn bounded_spec_run(n: u64, failure: serde_json::Value, provider: SteppedProvider) -> Manifest {
    let mut spec = spec_one();
    if !failure.is_null() {
        spec["policies"] = serde_json::json!({ "failure": failure });
    }
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(provider));
    let mut run = start_spec_run(&spec, &support::with_events_bound(profile_one(), n), assembly).unwrap();
    let root = run.now().domain();
    let _ = run.advance_to(TimePoint::new(root, 160));
    run.finish_checked()
}

/// A Provider that emits `emissions` through `emit_control` in its step at tick 150.
fn emitter(emissions: Vec<Emission>) -> SteppedProvider {
    SteppedProvider::new("p", TestProvider::new("radio", 2), &Probe::new()).emitting_sequence(150, emissions).with_wakeups(&[150])
}

/// `test.custom` at info, numbered `i`, stamped `100 + i`.
fn nth_custom(i: i64) -> Emission {
    Emission::new("test.custom", Severity::Info).at_time(100 + i).with_payload(serde_json::json!({ "i": i }))
}

/// The delivered bodies of `kind`, whatever the bound left out: the tests that use this are the bound's own (a flood past N) and read the counter row beside it.
fn bodies<'a>(manifest: &'a Manifest, kind: &str) -> Vec<&'a Event> {
    manifest.events.delivered.iter().filter(|event| event.kind.as_str() == kind).collect()
}

fn numbered(events: &[&Event]) -> Vec<Option<i64>> {
    events.iter().map(|event| event.payload["i"].as_i64()).collect()
}

fn counter<'a>(manifest: &'a Manifest, source: &EventSource, kind: &str) -> &'a CounterRow {
    manifest.events.counters.iter().find(|row| &row.source == source && row.kind.as_str() == kind).unwrap_or_else(|| panic!("no counter row ({source:?}, {kind})"))
}

fn tally(row: &CounterRow) -> (u64, u64, u64) {
    (row.count, row.dropped, row.omitted)
}

fn fallback_row(manifest: &Manifest) -> &CounterRow {
    counter(manifest, &EventSource::Unforeseen {}, EventKind::UNFORESEEN)
}

fn notice_for(source: serde_json::Value, kind: &str) -> serde_json::Value {
    serde_json::json!({ "source": source, "kind": kind })
}

fn kernel_row(manifest: &Manifest, kind: &str) -> (u64, u64, u64) {
    tally(counter(manifest, &EventSource::Kernel {}, kind))
}

fn root_of(manifest: &Manifest) -> ClockDomainId {
    manifest.run.transitions.last().and_then(|row| row.at).expect("the Run was timed").domain()
}

fn policy_cause(kind: &str) -> Termination {
    Termination::Stopped { cause: StopCause::Policy { event: EventKind::parse(kind).unwrap() } }
}

fn stopped_in(manifest: &Manifest, mode: CleanupMode) -> bool {
    manifest.run.transitions.iter().any(|row| row.state == RunState::Stopping { mode })
}

#[test]
fn rs_34a_a_row_past_n_delivers_n_then_the_notice() {
    // S1: N = 3 and five `(radio, test.custom)` bodies. Three are delivered; the notice stands where the
    // fourth would have, stamped with its time; the row counts all five and tells the two omitted.
    let manifest = bounded_spec_run(3, serde_json::Value::Null, emitter((1..=5).map(nth_custom).collect()));
    let radio = support::node_source("radio");
    let seen: Vec<&Event> = manifest.events.delivered.iter().filter(|event| matches!(event.kind.as_str(), "test.custom" | EventKind::EVENTS_OMITTED)).collect();
    assert_eq!(seen.iter().map(|event| event.kind.as_str()).collect::<Vec<_>>(), ["test.custom", "test.custom", "test.custom", EventKind::EVENTS_OMITTED]);
    assert_eq!(numbered(&seen[..3]), [Some(1), Some(2), Some(3)]);
    let notice = seen[3];
    assert_eq!((&notice.source, notice.severity), (&EventSource::Kernel {}, Severity::Warning));
    assert_eq!(notice.payload, notice_for(serde_json::to_value(&radio).unwrap(), "test.custom"));
    assert_eq!(notice.time, TimePoint::new(root_of(&manifest), 104), "the notice carries the time of the body it stands for");
    assert_eq!(manifest.events.delivered.len(), 4);
    assert_eq!(tally(counter(&manifest, &radio, "test.custom")), (5, 0, 2));
    assert_eq!(kernel_row(&manifest, EventKind::EVENTS_OMITTED), (1, 0, 0));
    assert_eq!(manifest.events.delivered_per_source_kind, Some(3));
    support::assert_row_identity(&manifest);
}

#[test]
fn rs_34a_other_rows_are_unaffected_by_a_flood() {
    // S2: a flood of `(radio, test.custom)` leaves the first `(radio/0, test.custom)` and the first `(radio, test.MARK)` delivered.
    let mut emissions: Vec<Emission> = (1..=10).map(nth_custom).collect();
    emissions.push(Emission::new("test.custom", Severity::Info).at_node("0").with_payload(serde_json::json!({ "i": 100 })));
    emissions.push(Emission::new("test.MARK", Severity::Info));
    let manifest = bounded_spec_run(3, serde_json::Value::Null, emitter(emissions));
    let customs = bodies(&manifest, "test.custom");
    assert_eq!(customs.iter().filter(|event| event.source == support::node_source("radio")).count(), 3);
    assert_eq!(customs.iter().filter(|event| event.source == support::node_source("radio/0")).count(), 1, "the other node's row is its own budget");
    assert_eq!(bodies(&manifest, "test.MARK").len(), 1, "the other kind's row is its own budget");
    let notices = bodies(&manifest, EventKind::EVENTS_OMITTED);
    assert_eq!(notices.len(), 1, "one notice, for the one row that overflowed");
    assert_eq!(notices[0].payload, notice_for(serde_json::to_value(support::node_source("radio")).unwrap(), "test.custom"));
    support::assert_row_identity(&manifest);
}

/// Unregistered kinds from the Provider's own root land on RS-33's fallback row, severity deciding the reaction.
fn vendor(kind: &str, severity: Severity) -> Emission {
    Emission::new(kind, severity)
}

fn infos_then_fatal(infos: usize) -> Vec<Emission> {
    let mut emissions: Vec<Emission> = (0..infos).map(|i| vendor("vendor.info", Severity::Info).with_payload(serde_json::json!({ "i": i }))).collect();
    emissions.push(vendor("vendor.fatal", Severity::Fatal));
    emissions
}

#[test]
fn rs_34b_the_fatal_after_n_infos_ends_the_run_and_is_delivered() {
    // S6: the fallback row holds N infos; the fatal that follows sets the end, so it is delivered and is the cause. It is not an omission.
    let manifest = bounded_spec_run(3, serde_json::Value::Null, emitter(infos_then_fatal(3)));
    assert_eq!(manifest.termination.reason, policy_cause("vendor.fatal"));
    assert!(stopped_in(&manifest, CleanupMode::Abort));
    assert_eq!(bodies(&manifest, "vendor.fatal").len(), 1, "the body that ends the Run is delivered");
    assert!(bodies(&manifest, EventKind::EVENTS_OMITTED).is_empty(), "a body that ends the Run is not an omission");
    assert_eq!(tally(fallback_row(&manifest)), (4, 0, 0));
    support::assert_row_identity(&manifest);
}

#[test]
fn rs_34b_the_fatal_after_n_plus_two_infos() {
    // S6: two infos are omitted first; one notice, naming the fallback row and not the kind, stands at the fourth; the fatal is still the cause and delivered.
    let manifest = bounded_spec_run(3, serde_json::Value::Null, emitter(infos_then_fatal(5)));
    assert_eq!(manifest.termination.reason, policy_cause("vendor.fatal"));
    let notices = bodies(&manifest, EventKind::EVENTS_OMITTED);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].payload, notice_for(serde_json::json!({ "kind": "unforeseen" }), EventKind::UNFORESEEN), "the notice names the row, which is the fallback's");
    assert_eq!(bodies(&manifest, "vendor.fatal").len(), 1);
    assert_eq!(numbered(&bodies(&manifest, "vendor.info")), [Some(0), Some(1), Some(2)]);
    assert_eq!(tally(fallback_row(&manifest)), (6, 0, 2));
    support::assert_row_identity(&manifest);
}

#[test]
fn rs_34b_the_fatal_wins_when_the_notice_is_mapped_to_stop() {
    // S6, S8: the fatal is the first body to ask for the end, so it is the cause although the notice is mapped to `stop`; nothing was omitted, so there is no notice.
    let manifest = bounded_spec_run(3, serde_json::json!({ "ezsdr.EVENTS_OMITTED": "stop" }), emitter(infos_then_fatal(3)));
    assert_eq!(manifest.termination.reason, policy_cause("vendor.fatal"));
    assert!(bodies(&manifest, EventKind::EVENTS_OMITTED).is_empty());
    assert!(manifest.termination.also.is_empty(), "{:?}", manifest.termination.also);
}

#[test]
fn rs_34b_the_cause_takes_a_free_slot_and_cleanup_traffic_is_then_bounded() {
    // S6, U14: with N = 1 the fatal is the row's first body, takes its slot, and ends the Run; the infos the Provider emits while it stops are then omitted.
    let stop_traffic = (0..2).map(|i| (None, vendor("vendor.info", Severity::Info).with_payload(serde_json::json!({ "i": i })))).collect();
    let manifest = bounded_spec_run(1, serde_json::Value::Null, emitter(vec![vendor("vendor.fatal", Severity::Fatal)]).emitting_in_stop_sequence(stop_traffic));
    assert_eq!(manifest.termination.reason, policy_cause("vendor.fatal"));
    assert_eq!(bodies(&manifest, "vendor.fatal").len(), 1);
    assert!(bodies(&manifest, "vendor.info").is_empty(), "the cleanup bodies were omitted: {:?}", manifest.events.delivered);
    assert_eq!(bodies(&manifest, EventKind::EVENTS_OMITTED).len(), 1, "one notice for the row");
    assert_eq!(tally(fallback_row(&manifest)), (3, 0, 2));
    support::assert_row_identity(&manifest);
}

/// One drain, in order: a registered `test.MARK` the Spec maps to `stop` (delivered, sets an orderly end), N infos
/// filling the fallback row, then a fatal, which is past N and not the end's setter, so it is omitted.
fn omitted_fatal_after_a_stop(failure: serde_json::Value) -> Manifest {
    let mut emissions = vec![Emission::new("test.MARK", Severity::Info)];
    emissions.extend(infos_then_fatal(3));
    let mut policy = serde_json::json!({ "test.MARK": "stop" });
    policy.as_object_mut().unwrap().extend(failure.as_object().cloned().unwrap_or_default());
    bounded_spec_run(3, policy, emitter(emissions))
}

#[test]
fn kc_31_an_omitted_event_still_reacts() {
    // S7: the omitted fatal escalates the end the earlier `stop` set, and is recorded in `also`, although its body is not in the list.
    let manifest = omitted_fatal_after_a_stop(serde_json::Value::Null);
    assert_eq!(manifest.termination.reason, policy_cause("test.MARK"));
    assert!(stopped_in(&manifest, CleanupMode::Abort), "an omitted fatal still escalates orderly to abort: {:?}", manifest.run.transitions);
    assert_eq!(manifest.termination.also, [policy_cause("vendor.fatal")]);
    assert!(bodies(&manifest, "vendor.fatal").is_empty());
    assert_eq!(bodies(&manifest, EventKind::EVENTS_OMITTED).len(), 1);
    support::assert_row_identity(&manifest);
}

#[test]
fn kc_32_the_notice_reacts_before_the_omitted_body_it_stands_for() {
    // S8, rule B: with the notice mapped to `stop` too, `also` lists the notice's reaction first, then the omitted fatal's.
    let manifest = omitted_fatal_after_a_stop(serde_json::json!({ "ezsdr.EVENTS_OMITTED": "stop" }));
    assert_eq!(manifest.termination.reason, policy_cause("test.MARK"), "an earlier delivered event set the end");
    assert_eq!(manifest.termination.also, [policy_cause(EventKind::EVENTS_OMITTED), policy_cause("vendor.fatal")]);
    assert!(stopped_in(&manifest, CleanupMode::Abort));
    assert_eq!(bodies(&manifest, EventKind::EVENTS_OMITTED).len(), 1);
    assert!(bodies(&manifest, "vendor.fatal").is_empty());
}

#[test]
fn kc_32_the_notice_reacts_and_is_the_cause_when_it_ends_the_run() {
    // S8: nothing else ends the Run; the notice, mapped to `stop`, is delivered, reacts, and is the cause. Bodies 4 and 5 are omitted.
    let manifest = bounded_spec_run(3, serde_json::json!({ "ezsdr.EVENTS_OMITTED": "stop" }), emitter((1..=5).map(nth_custom).collect()));
    assert_eq!(manifest.termination.reason, policy_cause(EventKind::EVENTS_OMITTED));
    assert!(stopped_in(&manifest, CleanupMode::Orderly) && !stopped_in(&manifest, CleanupMode::Abort));
    assert_eq!(bodies(&manifest, EventKind::EVENTS_OMITTED).len(), 1);
    assert_eq!(numbered(&bodies(&manifest, "test.custom")), [Some(1), Some(2), Some(3)]);
    support::assert_row_identity(&manifest);
}

/// A Spec Run with N = `n`: the Provider emits `errors` at tick 150 and the Sink returns one artifact per span, or one with no map.
fn run_marking(n: u64, failure: serde_json::Value, errors: Vec<Emission>, spans: &[(i64, i64)]) -> Manifest {
    let (mut spec, profile) = output_docs();
    if !failure.is_null() {
        spec["policies"] = serde_json::json!({ "failure": failure });
    }
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).emitting_sequence(150, errors).with_wakeups(&[150])));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).returning_spans(spans)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let mut run = start_spec_run(&spec, &support::with_events_bound(profile, n), assembly).unwrap();
    let root = run.now().domain();
    run.advance_to(TimePoint::new(root, 160)).unwrap();
    run.finish_checked()
}

/// Each artifact's marks as `(kind, ticks, more)`, in the list's order.
fn marks_of(manifest: &Manifest) -> Vec<Vec<(String, i64, bool)>> {
    let marks =
        |artifact: &ezsdr_kernel::manifest::ArtifactRef| artifact.marks.iter().map(|mark| (mark.kind.as_str().to_owned(), mark.time.ticks_in(mark.time.domain()).unwrap(), mark.more)).collect();
    manifest.artifacts[&Ident::parse("rec").unwrap()].iter().map(marks).collect()
}

fn errors_at(ticks: &[i64]) -> Vec<Emission> {
    ticks.iter().map(|tick| vendor("vendor.err", Severity::Error).at_time(*tick)).collect()
}

fn err(tick: i64, more: bool) -> (String, i64, bool) {
    ("vendor.err".to_owned(), tick, more)
}

#[test]
fn kc_31_an_omitted_mark_artifact_still_marks() {
    // RS-30: N delivered marks and no `more`; one body more, `more` on the last.
    let manifest = run_marking(2, serde_json::Value::Null, errors_at(&[101, 102]), &[(100, 200)]);
    assert_eq!(marks_of(&manifest), [[err(101, false), err(102, false)]]);
    let manifest = run_marking(2, serde_json::Value::Null, errors_at(&[101, 102, 103]), &[(100, 200)]);
    assert_eq!(marks_of(&manifest), [[err(101, false), err(102, true)]]);
    assert_eq!(tally(fallback_row(&manifest)), (3, 0, 1));
}

#[test]
fn rs_30_an_artifact_wholly_past_the_bound_still_gets_one_mark_of_each_kind() {
    let manifest = run_marking(2, serde_json::Value::Null, errors_at(&[101, 102, 310, 511, 510]), &[(100, 200), (300, 400), (500, 600), (700, 800)]);
    assert_eq!(marks_of(&manifest), [vec![err(101, false), err(102, false)], vec![err(310, false)], vec![err(510, true)], vec![]]);
    // An artifact with no map takes every mark, the omitted ones too.
    let manifest = run_marking(2, serde_json::Value::Null, errors_at(&[101, 102, 310]), &[]);
    assert_eq!(marks_of(&manifest), [[err(101, false), err(102, true)]]);
}

#[test]
fn rs_30_an_omitted_event_of_another_reaction_leaves_nothing() {
    let manifest = run_marking(1, serde_json::json!({ "test.custom": "continue" }), (1..=3).map(nth_custom).collect(), &[(100, 200)]);
    assert_eq!(marks_of(&manifest), [[]]);
    assert_eq!(tally(counter(&manifest, &support::node_source("radio"), "test.custom")), (3, 0, 2));
}

#[test]
fn rs_30_omitted_kinds_nobody_registered_past_sixty_four_share_one_mark() {
    // N = 1 on the shared fallback row: `vendor.k0` is delivered, k1..k66 omitted; k1..k64 keep their names.
    let errors = (0..67).map(|i| vendor(&format!("vendor.k{i}"), Severity::Error).at_time(101)).collect();
    let marks = marks_of(&run_marking(1, serde_json::Value::Null, errors, &[(100, 200)])).remove(0);
    assert_eq!(marks.len(), 66, "{marks:?}");
    let shared: Vec<_> = marks.iter().filter(|mark| mark.2 || mark.0 == "vendor.k65").collect();
    assert_eq!(shared, [&(EventKind::UNFORESEEN.to_owned(), 101, true)]);
}

#[test]
fn rs_30_one_more_on_the_last_entry_after_a_second_source_and_a_spared_answer() {
    // N = 1: the radio's second body is omitted; a second source of the same kind and then the scheduled Action's answer are delivered after it.
    let (mut spec, profile) = output_docs();
    spec["policies"] = serde_json::json!({ "failure": { "test.custom": "mark_artifact" } });
    add_schedule(&mut spec, "radio", 200, serde_json::json!({ "kind": "update_parameter", "target": serde_json::to_value(support::target("radio")).unwrap(), "key": "test.gain", "value": 7.0 }));
    let emissions = vec![nth_custom(1), nth_custom(2), nth_custom(3).at_node("other")];
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(first_round_provider(emissions).answering(&[("test.custom", Severity::Info)]).declaring("radio/rx", 1, 1)));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).returning_spans(&[])));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let mut run = start_spec_run(&spec, &support::with_events_bound(profile, 1), assembly).unwrap();
    let root = run.now().domain();
    run.advance_to(TimePoint::new(root, 250)).unwrap();
    let manifest = run.finish_checked();
    assert_eq!(answers_to(&manifest, "test.custom", ActionId(1)), 1, "{:?}", manifest.events.delivered);
    let more: Vec<bool> = manifest.artifacts[&Ident::parse("rec").unwrap()][0].marks.iter().filter(|mark| mark.kind.as_str() == "test.custom").map(|mark| mark.more).collect();
    assert_eq!(more, [false, false, true], "{:?}", manifest.events.delivered);
}

#[test]
fn rs_30_a_body_omitted_at_the_cut_is_counted_once() {
    // N = 1: step 6 parks at the cut and is abandoned, and the assembly's cut delivers one body and omits one (that the resumed step 6 adds nothing is `rs_35_an_abandoned_step_6_resumed_after_the_assembly_s_cut_applies_no_reaction`).
    let park = gate();
    let _release = OpenOnDrop(park.clone());
    let manifest = finish_with_emission_at_the_cut(1, Some(park), |sink, source, root| {
        for tick in [160, 310] {
            let event = Event { source: source.clone(), time: TimePoint::new(root, tick), severity: Severity::Warning, kind: EventKind::parse("test.custom").unwrap(), payload: serde_json::json!({}) };
            sink.emit_control(event).expect("the view emits");
        }
    });
    let custom = |tick| ("test.custom".to_owned(), tick, false);
    let mut marks = marks_of(&manifest);
    marks.iter_mut().for_each(|list| list.retain(|mark| mark.0 == "test.custom"));
    assert_eq!(marks, [[custom(160)], [custom(310)]]);
}

#[test]
fn rs_30_a_sink_that_returns_after_the_artifacts_are_taken_leaves_none_unmarked() {
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let held = gate();
    let _release = OpenOnDrop(held.clone());
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).emitting_sequence(150, errors_at(&[101, 102])).with_wakeups(&[150])));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).returning_spans(&[(100, 200)]).wedging_stop(held.clone())));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let returned = Arc::new(AtomicBool::new(false));
    let hook = {
        let (held, returned) = (held.clone(), returned.clone());
        move |probe: &start_probe::Probe| {
            let (held, returned, run) = (held.clone(), returned.clone(), probe.clone());
            probe.on_marked(move || {
                open(&held);
                let begun = std::time::Instant::now();
                while run.read().is_some_and(|reading| reading.artifacts_len == 0) && begun.elapsed() < std::time::Duration::from_secs(10) {
                    std::thread::yield_now();
                }
                returned.store(run.read().is_some_and(|reading| reading.artifacts_len == 1), Ordering::SeqCst);
            });
        }
    };
    let started = start_on_worker(
        &probe,
        move |point, p| {
            if point == start_probe::Point::Entered {
                hook(p);
            }
        },
        move || start_spec_run(&spec, &support::with_events_bound(profile, 1), assembly),
    );
    let mut run = started.finish();
    let root = run.now().domain();
    run.advance_to(TimePoint::new(root, 160)).unwrap();
    let manifest = run.finish_checked();
    assert!(returned.load(Ordering::SeqCst), "the Sink returned while the assembly was between taking and writing");
    let written = manifest.artifacts.values().flatten();
    assert!(written.clone().all(|artifact| !artifact.marks.is_empty()), "{:?}", written.collect::<Vec<_>>());
}

#[test]
fn kc_29a_an_omitted_event_takes_no_index() {
    // S9: five `test.custom` and then a `test.MARK`, N = 3: `events(from)` and the Manifest list the same five, the MARK at index 4.
    let mut emissions: Vec<Emission> = (1..=5).map(nth_custom).collect();
    emissions.push(Emission::new("test.MARK", Severity::Info));
    let mut spec = spec_one();
    spec["policies"] = serde_json::json!({});
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(emitter(emissions)));
    let mut run = start_spec_run(&spec, &support::with_events_bound(profile_one(), 3), assembly).unwrap();
    let root = run.now().domain();
    run.advance_to(TimePoint::new(root, 160)).unwrap();
    let kinds = |events: &[Event]| events.iter().map(|event| event.kind.as_str().to_owned()).collect::<Vec<_>>();
    assert_eq!(kinds(&run.events(0)), ["test.custom", "test.custom", "test.custom", EventKind::EVENTS_OMITTED, "test.MARK"]);
    assert_eq!(kinds(&run.events(4)), ["test.MARK"]);
    let manifest = run.finish_checked();
    assert_eq!(manifest.events.delivered.len(), 5);
}

#[test]
fn kc_29a_the_event_count_is_the_delivered_length() {
    // S9, R7c, W4: five `test.custom` and a `test.MARK` at N = 3 deliver five entries and omit two bodies. The count is the delivered length (the index the next delivered event takes), and
    // `events_with_end` returns the suffix with that end from one read; `from` past the end gives no events and the end, not `from`.
    let mut emissions: Vec<Emission> = (1..=5).map(nth_custom).collect();
    emissions.push(Emission::new("test.MARK", Severity::Info));
    let mut spec = spec_one();
    spec["policies"] = serde_json::json!({});
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(emitter(emissions)));
    let mut run = start_spec_run(&spec, &support::with_events_bound(profile_one(), 3), assembly).unwrap();
    let root = run.now().domain();
    run.advance_to(TimePoint::new(root, 160)).unwrap();
    assert_eq!(run.event_count(), 5, "delivered bodies and the notice; the two omitted bodies take no index");
    for from in [0, 2, 5, 12] {
        let (suffix, end) = run.events_with_end(from);
        assert_eq!((suffix, end), (run.events(from), 5), "from {from}");
    }
    assert_eq!(run.events(run.event_count() - 1)[0].kind.as_str(), "test.MARK", "the last index is the MARK's");
    let _ = run.finish_checked();
}

#[test]
fn kc_29b_wait_for_does_not_return_on_an_omitted_event() {
    // S9: `wait_for` finds the three delivered bodies and then nothing; the notice is found by asking for its kind.
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(emitter((1..=5).map(nth_custom).collect())));
    let mut run = start_spec_run(&spec_one(), &support::with_events_bound(profile_one(), 3), assembly).unwrap();
    let root = run.now().domain();
    run.advance_to(TimePoint::new(root, 160)).unwrap();
    let horizon = TimePoint::new(root, 400);
    let custom_kind = [EventKind::parse("test.custom").unwrap()];
    assert_eq!(run.wait_for(&custom_kind, 0, horizon).unwrap(), Some(0));
    assert_eq!(run.wait_for(&custom_kind, 1, horizon).unwrap(), Some(1));
    assert_eq!(run.wait_for(&custom_kind, 2, horizon).unwrap(), Some(2));
    assert_eq!(run.wait_for(&custom_kind, 3, horizon).unwrap(), None, "an omitted body is not in the list");
    let both = [EventKind::parse("test.custom").unwrap(), EventKind::parse(EventKind::EVENTS_OMITTED).unwrap()];
    assert_eq!(run.wait_for(&both, 3, TimePoint::new(root, 500)).unwrap(), Some(3));
    let _ = run.finish_checked();
}

#[test]
fn rs_32_a_run_without_a_collector_has_no_bound_and_empty_counters() {
    // X6: a Run that fails at validate never created its collector, so it records no counters and no N (one that failed at prepare has N: `rs_34a_the_bound_in_effect_is_recorded`).
    let rig_faulty = rig_with_faulting_time(SimAuthority::panicking_now);
    let assembly = with_provider(rig_faulty.assembly, "radio", "radio");
    let manifest = start_spec_run(&spec_one(), &support::with_events_bound(profile_one(), 7), assembly).unwrap().finish_checked();
    assert!(manifest.events.counters.is_empty() && manifest.events.delivered.is_empty());
    assert_eq!(manifest.events.delivered_per_source_kind, None);
}

/// The ids of the Provider-bound Actions `entry` dispatched.
fn dispatched_ids(entry: &ezsdr_kernel::session::LogEntry) -> Vec<ActionId> {
    match &entry.outcome {
        Outcome::Admitted { dispatched, .. } => dispatched.clone(),
        other => panic!("the Action was not admitted: {other:?}"),
    }
}

/// How many bodies of `kind` carry `action` as their payload's `action` (what `SteppedProvider::answering` writes).
fn answers_to(manifest: &Manifest, kind: &str, action: ActionId) -> usize {
    bodies(manifest, kind).iter().filter(|event| event.payload["action"] == action.0).count()
}

fn set_gain(run: &mut ezsdr_kernel::coordinator::RunHandle) -> ActionId {
    let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: Value::num(1.0).unwrap(), at: None }, None).unwrap();
    dispatched_ids(&entry)[0]
}

/// A Session whose Provider emits `emissions` in the first round and then answers each Action it takes as `provider` says, N = `n`.
fn answering_session(n: u64, provider: SteppedProvider) -> ezsdr_kernel::coordinator::RunHandle {
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(provider));
    connect(&support::with_events_bound(profile_one(), n), &Default::default(), assembly).expect("a valid Session entry")
}

fn first_round_provider(emissions: Vec<Emission>) -> SteppedProvider {
    SteppedProvider::new("p", TestProvider::new("radio", 2), &Probe::new()).emitting_sequence(0, emissions)
}

#[test]
fn rs_34b_a_session_actions_answer_past_n_is_delivered_and_a_second_is_bounded() {
    // S3: the row is full after two of five bodies; the Session Action's answer is still delivered, and the second answer of the same (Action, kind) is bounded like any body.
    let mut run = answering_session(2, first_round_provider((1..=5).map(nth_custom).collect()).answering(&[("test.custom", Severity::Info), ("test.custom", Severity::Info)]));
    let id = set_gain(&mut run);
    let manifest = run.finish_checked();
    assert_eq!(answers_to(&manifest, "test.custom", id), 1, "the first answer is delivered, the second is not: {:?}", manifest.events.delivered);
    assert_eq!(tally(counter(&manifest, &support::node_source("radio"), "test.custom")), (7, 0, 4));
    support::assert_row_identity(&manifest);
}

#[test]
fn rs_34b_a_timed_startup_actions_answer_past_n_is_delivered() {
    // S3: the Action is a timed entry of the Spec's schedule, dispatched in the start batch.
    let (mut spec, _) = output_docs();
    spec.as_object_mut().unwrap().remove("outputs");
    add_schedule(&mut spec, "radio", 0, serde_json::json!({ "kind": "update_parameter", "target": serde_json::to_value(support::target("radio")).unwrap(), "key": "test.gain", "value": 7.0 }));
    let provider = first_round_provider((1..=5).map(nth_custom).collect()).answering(&[("test.custom", Severity::Info)]).declaring("radio/rx", 1, 1);
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(provider));
    let manifest = start_spec_run(&spec, &support::with_events_bound(profile_one(), 2), assembly).unwrap().finish_checked();
    assert_eq!(answers_to(&manifest, "test.custom", ActionId(1)), 1, "{:?}", manifest.events.delivered);
    assert_eq!(tally(counter(&manifest, &support::node_source("radio"), "test.custom")), (6, 0, 3));
    support::assert_row_identity(&manifest);
}

#[test]
fn rs_34b_a_later_scheduled_stops_answer_past_n_is_delivered() {
    // S3: the Action is a targeted `Stop` of the schedule's agenda, dispatched at run time.
    let (mut spec, _) = output_docs();
    spec.as_object_mut().unwrap().remove("outputs");
    add_schedule(&mut spec, "radio", 200, serde_json::json!({ "kind": "stop", "target": serde_json::to_value(support::target("radio")).unwrap() }));
    let provider = first_round_provider((1..=5).map(nth_custom).collect()).answering(&[("test.custom", Severity::Info)]).declaring("radio/rx", 1, 1);
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(provider));
    let mut run = start_spec_run(&spec, &support::with_events_bound(profile_one(), 2), assembly).unwrap();
    let root = run.now().domain();
    run.advance_to(TimePoint::new(root, 250)).unwrap();
    let manifest = run.finish_checked();
    assert_eq!(answers_to(&manifest, "test.custom", ActionId(1)), 1, "{:?}", manifest.events.delivered);
    support::assert_row_identity(&manifest);
}

#[test]
fn rs_34b_a_module_submitted_actions_answer_past_n_is_omitted() {
    // S3: an Executor submits the Action, so its id is not the Session's or the schedule's: its answer is bounded like any body.
    let (spec, mut profile) = executor_docs();
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    let provider = SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).emitting_sequence(0, (1..=5).map(nth_custom).collect()).answering(&[("test.custom", Severity::Info)]);
    assembly.providers.insert(radio_id(), Box::new(provider));
    let update = Action::UpdateParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: Value::num(3.0).unwrap(), class: UpdateClass::HardwareTimed, at: None };
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting(update)));
    profile = support::with_events_bound(profile, 2);
    let manifest = start_spec_run(&spec, &profile, assembly).unwrap().finish_checked();
    assert!(probe.lines().iter().any(|line| line.starts_with("x:submit:ok:")), "{:?}", probe.lines());
    assert_eq!(bodies(&manifest, "test.custom").iter().filter(|event| event.payload.get("action").is_some()).count(), 0, "a Module's Action is not answerable: {:?}", manifest.events.delivered);
    assert_eq!(tally(counter(&manifest, &support::node_source("radio"), "test.custom")), (6, 0, 4));
    assert!(manifest.action_log.is_empty(), "RS-16: a Module's Action has an id and no log entry");
    support::assert_row_identity(&manifest);
}

#[test]
fn rs_34b_an_answer_naming_an_unknown_id_is_bounded() {
    // S3: an id no dispatch recorded is bounded, whatever it claims to answer.
    let mut run = answering_session(2, first_round_provider((1..=5).map(nth_custom).collect()).answering(&[("test.custom", Severity::Info)]).answering_as(ActionId(9999)));
    let id = set_gain(&mut run);
    assert_ne!(id, ActionId(9999));
    let manifest = run.finish_checked();
    assert_eq!(answers_to(&manifest, "test.custom", ActionId(9999)), 0, "{:?}", manifest.events.delivered);
    assert_eq!(tally(counter(&manifest, &support::node_source("radio"), "test.custom")), (6, 0, 4));
}

#[test]
fn rs_34b_the_key_is_the_kind_index_not_the_kind_string() {
    // S3: two unregistered kinds resolve to the same index of the fallback row, so one Action's answers under `vendor.a` and `vendor.b` share one slot.
    let fill = (1..=5).map(|i| vendor("vendor.fill", Severity::Info).with_payload(serde_json::json!({ "i": i }))).collect();
    let mut run = answering_session(2, first_round_provider(fill).answering(&[("vendor.a", Severity::Info), ("vendor.b", Severity::Info)]));
    let id = set_gain(&mut run);
    let manifest = run.finish_checked();
    assert_eq!(answers_to(&manifest, "vendor.a", id) + answers_to(&manifest, "vendor.b", id), 1, "{:?}", manifest.events.delivered);
    assert_eq!(answers_to(&manifest, "vendor.a", id), 1, "the first answer is the one kept");
    support::assert_row_identity(&manifest);
}

#[test]
fn rs_34b_two_registered_kinds_on_one_full_row_each_get_their_answer() {
    // S3: from an unplanned node `radio/zzz`, `test.custom` and `test.MARK` both land on the fallback row with their own kind indices; one Action's answers under each are both delivered.
    let fill = (1..=5).map(|i| Emission::new("test.custom", Severity::Info).at_node("zzz").with_payload(serde_json::json!({ "i": i }))).collect();
    let mut run = answering_session(2, first_round_provider(fill).answering_from("zzz").answering(&[("test.custom", Severity::Info), ("test.MARK", Severity::Info)]));
    let id = set_gain(&mut run);
    let manifest = run.finish_checked();
    assert_eq!((answers_to(&manifest, "test.custom", id), answers_to(&manifest, "test.MARK", id)), (1, 1), "{:?}", manifest.events.delivered);
    assert_eq!(tally(fallback_row(&manifest)), (7, 0, 3));
    support::assert_row_identity(&manifest);
}

#[test]
fn rs_34b_an_id_admitted_but_never_dispatched_is_not_answerable() {
    // S3, R3f: an Abort after the start batch took its ids and before it dispatched leaves id 1 undelivered; the Provider's stop then answers it on a row already full, and the answer is bounded.
    let (mut spec, profile) = executor_docs();
    add_schedule(&mut spec, "radio", 0, serde_json::json!({ "kind": "update_parameter", "target": serde_json::to_value(support::target("radio")).unwrap(), "key": "test.gain", "value": 7.0 }));
    spec["schedule"].as_array_mut().unwrap().push(serde_json::json!({ "at": { "clock": "radio", "offset_ticks": 1_000_000_000_000i64 }, "action": { "kind": "stop", "target": null } }));
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    let fill = (0..3)
        .map(|i| (None, vendor("vendor.fill", Severity::Info).with_payload(serde_json::json!({ "i": i }))))
        .chain([(Some(ActionId(1)), vendor("vendor.fill", Severity::Info).with_payload(serde_json::json!({ "answer": 1 })))])
        .collect();
    assembly.providers.insert(radio_id(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 10, 1).emitting_in_stop_sequence(fill)));
    let slot: Arc<Mutex<Option<Arc<dyn ActionSubmitter>>>> = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let started = start_on_worker(
        &probe,
        move |point, _| {
            if point == start_probe::Point::Admitted {
                let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
                submitter.submit(Action::Abort { message: "test".to_owned() }).expect("KC-24: an Abort is accepted");
            }
        },
        move || start_spec_run(&spec, &support::with_events_bound(profile, 2), assembly),
    );
    let manifest = started.finish().finish_checked();
    assert_eq!(manifest.termination.undelivered, vec![ActionId(1)]);
    assert_eq!(bodies(&manifest, "vendor.fill").iter().filter(|event| event.payload.get("answer").is_some()).count(), 0, "{:?}", manifest.events.delivered);
    assert_eq!(tally(fallback_row(&manifest)), (4, 0, 2));
    support::assert_row_identity(&manifest);
}

fn profile_with_events_section(section: serde_json::Value) -> serde_json::Value {
    let mut profile = profile_one();
    profile["environment"]["ezsdr.events"] = section;
    profile
}

#[test]
fn rs_34a_a_bad_ezsdr_events_is_refused_before_prepare() {
    // S12: a refusal at Stage::Plan is a failed Run: its Manifest has an empty `prepare` and no N, and no Provider's `prepare` was called.
    let key = "delivered_per_source_kind";
    let bad = [
        serde_json::json!({ key: 0 }),
        serde_json::json!({ key: -1 }),
        serde_json::json!({ key: 100001 }),
        serde_json::json!({ key: 1.5 }),
        serde_json::json!({ key: "1000" }),
        serde_json::json!({ key: true }),
        serde_json::json!({ key: null }),
        serde_json::json!({}),
        serde_json::json!({ "delivered_per_source": 5 }),
        serde_json::json!({ key: 5, "extra": 1 }),
        serde_json::json!(5),
    ];
    for section in bad {
        let probe = Probe::new();
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.providers.insert(radio_id(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe)));
        let run = start_spec_run(&spec_one(), &profile_with_events_section(section.clone()), assembly).unwrap();
        assert!(matches!(run.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Plan, .. } }), "{section}: {:?}", run.state());
        let manifest = run.finish_checked();
        assert!(failure(&manifest).contains("RS-34a"), "{section}: {}", failure(&manifest));
        assert!(manifest.prepare.reports.is_empty(), "{section}");
        assert!(!manifest.run.transitions.iter().any(|row| row.state == RunState::Planned {}), "{section}: the refusal came after plan, not in it");
        assert!(!probe.lines().iter().any(|line| line.starts_with("p:prepare:")), "{section}: a Provider was prepared: {:?}", probe.lines());
        assert_eq!(manifest.events.delivered_per_source_kind, None, "{section}");
    }
}

#[test]
fn rs_34a_the_bound_in_effect_is_recorded() {
    // S12: the default, a profile's N, and a Run that failed at prepare (its collector existed) all record N; the section's absence records 1 000, not the key.
    let probe = Probe::new();
    let run_with = |profile: serde_json::Value, provider: TestProvider| {
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.providers.insert(radio_id(), Box::new(SteppedProvider::new("p", provider, &probe)));
        start_spec_run(&spec_one(), &profile, assembly).unwrap().finish_checked()
    };
    assert_eq!(run_with(profile_one(), TestProvider::new("radio", 2)).events.delivered_per_source_kind, Some(1000));
    assert_eq!(run_with(support::with_events_bound(profile_one(), 7), TestProvider::new("radio", 2)).events.delivered_per_source_kind, Some(7));
    let failed = run_with(support::with_events_bound(profile_one(), 7), TestProvider::new("radio", 2).failing_at(support::FailAt::Prepare));
    assert!(matches!(failed.termination.reason, Termination::Failed { stage: Stage::Prepare, .. }), "{:?}", failed.termination.reason);
    assert_eq!(failed.events.delivered_per_source_kind, Some(7));
}

#[test]
fn rs_34a_a_valid_bound_is_not_recorded_by_a_run_that_fails_after_plan_before_the_collector() {
    // S12: KC-9's refusal of a missing input comes after `plan` and before the collector exists, so N is not recorded though it was valid.
    let mut spec = spec_one();
    let (_, waveform) = input_ref();
    spec["schedule"] = serde_json::json!([{ "at": { "clock": "radio", "offset_ticks": 0 }, "action": tx_template("radio/tx", &waveform, "send_asap_and_flag") }]);
    let assembly = with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio");
    let manifest = start_spec_run(&spec, &support::with_events_bound(profile_one(), 7), assembly).unwrap().finish_checked();
    assert!(failure(&manifest).starts_with("KC-9: "), "{}", failure(&manifest));
    assert_eq!(manifest.events.delivered_per_source_kind, None);
    assert!(manifest.events.counters.is_empty());
}

#[test]
fn rs_34a_the_default_bound_is_one_thousand() {
    // S12: with no section, 1 001 bodies of one row deliver 1 000 and omit one.
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(emitter((0..1001).map(nth_custom).collect())));
    let mut run = start_spec_run(&spec_one(), &profile_one(), assembly).unwrap();
    let root = run.now().domain();
    run.advance_to(TimePoint::new(root, 160)).unwrap();
    let manifest = run.finish_checked();
    assert_eq!(tally(counter(&manifest, &support::node_source("radio"), "test.custom")), (1001, 0, 1));
    assert_eq!(bodies(&manifest, "test.custom").len(), 1000);
}

#[test]
fn kc_8_the_events_omitted_row_is_planned() {
    // X4: every Run's table holds `(kernel, EVENTS_OMITTED)` and the kind is registered, so a Spec can remap its reaction.
    let manifest = bounded_spec_run(3, serde_json::json!({ "ezsdr.EVENTS_OMITTED": "mark_artifact" }), emitter(Vec::new()));
    assert!(!matches!(manifest.termination.reason, Termination::Failed { .. }), "{:?}", manifest.termination.reason);
    assert_eq!(kernel_row(&manifest, EventKind::EVENTS_OMITTED), (0, 0, 0));
    assert_eq!(manifest.policy.as_ref().expect("the policy is recorded").reaction_for(&EventKind::parse(EventKind::EVENTS_OMITTED).unwrap()), ezsdr_kernel::policy::Reaction::MarkArtifact);
}

#[test]
fn rs_33_a_fallback_event_is_counted_whole_and_credited_to_the_fallback_row() {
    // S10, R18: one hot and one control body of an unplanned in-root pair mint the fallback row. The hot body is rebuilt with the fallback row's source and kind, the control body keeps its envelope; both are credited to the fallback row, and the pair has no row of its own.
    let manifest =
        bounded_spec_run(3, serde_json::Value::Null, emitter(vec![vendor("vendor.a", Severity::Info).hot(), vendor("vendor.a", Severity::Info).with_payload(serde_json::json!({ "control": true }))]));
    let radio = support::node_source("radio");
    assert!(!manifest.events.counters.iter().any(|row| row.source == radio && row.kind.as_str() == "vendor.a"), "the unplanned pair minted a row");
    let hot = manifest.events.delivered.iter().find(|event| event.source == EventSource::Unforeseen {}).expect("the hot body keeps the fallback row's source");
    assert_eq!(hot.kind.as_str(), EventKind::UNFORESEEN);
    let control = manifest.events.delivered.iter().find(|event| event.kind.as_str() == "vendor.a").expect("the control body keeps its kind");
    assert_eq!(control.source, radio);
    assert_eq!(tally(fallback_row(&manifest)), (2, 0, 0));
    support::assert_row_identity(&manifest);
}

#[test]
fn rs_35_the_dropped_events_row_is_itself_bounded() {
    let probe = Probe::new();
    let (mut spec, profile) = distinct_resource_docs(&["left", "right"]);
    spec["policies"] = serde_json::json!({ "failure": { "ezsdr.LINK_BACKPRESSURE": "stop" } });
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    for (name, kind, severity) in [("left", "ezsdr.LINK_BACKPRESSURE", Severity::Warning), ("right", "ezsdr.STEP_LIVELOCK", Severity::Fatal)] {
        assembly.providers.insert(
            Ident::parse(name).unwrap(),
            Box::new(SteppedProvider::new(name, TestProvider::new(name, 2), &probe).emitting(kind, severity, 150).flooding(ezsdr_kernel::coordinator::EVENT_RING_DEPTH).with_wakeups(&[150])),
        );
    }
    let mut run = start_spec_run(&spec, &support::with_events_bound(profile, 1), assembly).unwrap();
    let _ = run.advance_to(TimePoint::new(run.now().domain(), 160));
    let manifest = run.finish_checked();
    // S10: the abort kind's dropped body is still the primary cause, so the bound did not change RS-36.
    assert_eq!(manifest.termination.reason, policy_cause("ezsdr.STEP_LIVELOCK"));
    assert!(stopped_in(&manifest, CleanupMode::Abort));
    assert!(bodies(&manifest, "ezsdr.STEP_LIVELOCK").is_empty(), "its body was dropped by the ring");
    // The shared ring holds `left`'s 4096 bodies, so `right`'s bodies and both emitting events are dropped; the drain reports three kinds, and the `EVENTS_DROPPED` row, bounded at N = 1, delivers one of them.
    assert_eq!(kernel_row(&manifest, EventKind::EVENTS_DROPPED), (3, 0, 2));
    let notices = bodies(&manifest, EventKind::EVENTS_OMITTED);
    assert_eq!(notices.len(), 2, "one notice for `left`'s row and one for the `EVENTS_DROPPED` row");
    assert!(notices.iter().any(|event| event.payload == notice_for(serde_json::json!({ "kind": "kernel" }), EventKind::EVENTS_DROPPED)));
    let mut customs: Vec<(u64, u64, u64)> = manifest.events.counters.iter().filter(|row| row.kind.as_str() == "test.custom" && row.count > 0).map(tally).collect();
    customs.sort_unstable();
    assert_eq!(customs, [(4096, 0, 4095), (4096, 4096, 0)], "one Provider's flood was kept and bounded, the other's was dropped whole");
    support::assert_row_identity(&manifest);
}

/// A Spec Run (`spec_one`, N = `n`) whose `radio` is `provider`, started with `install` called on the Run's probe at `Entered`, advanced past tick 160.
fn run_with_probe_hook(n: u64, provider: SteppedProvider, install: impl FnOnce(&start_probe::Probe) + Send + 'static) -> ezsdr_kernel::coordinator::RunHandle {
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(provider));
    let mut install = Some(install);
    let started = start_on_worker(
        &probe,
        move |point, p| {
            if point == start_probe::Point::Entered {
                (install.take().expect("Entered is reached once"))(p);
            }
        },
        move || start_spec_run(&spec_one(), &support::with_events_bound(profile_one(), n), assembly),
    );
    let mut run = started.finish();
    let root = run.now().domain();
    let _ = run.advance_to(TimePoint::new(root, 160));
    run
}

/// N fallback-row bodies in the first round, and a sink slot the cut hook emits through.
fn fill_and_expose(n: usize) -> (SteppedProvider, support::SinkSlot) {
    let slot: support::SinkSlot = Arc::new(Mutex::new(None));
    let fill = (0..n).map(|i| vendor("vendor.fill", Severity::Info).with_payload(serde_json::json!({ "i": i }))).collect();
    (emitter(fill).exposing_sink(slot.clone()), slot)
}

/// One more fallback-row body, stamped 777, emitted through the Provider's own view.
fn emit_marker(slot: &support::SinkSlot) {
    let (sink, root) = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Provider was prepared");
    let time = TimePoint::new(ClockDomainId::HOST_MONOTONIC, 777);
    sink.emit_control(Event { source: root, time, severity: Severity::Info, kind: EventKind::parse("vendor.fill").unwrap(), payload: serde_json::json!({ "marker": 1 }) }).expect("the view emits");
}

fn marker_notices(manifest: &Manifest) -> usize {
    bodies(manifest, EventKind::EVENTS_OMITTED).iter().filter(|event| event.time.ticks_in(ClockDomainId::HOST_MONOTONIC) == Ok(777)).count()
}

#[test]
fn rs_35_a_body_emitted_before_the_cut_is_in_the_snapshot() {
    // S11, R9a: the row is at N when the cut hook emits one more body, so the cut's own drain makes the row's first omission and its notice; the counters the cut reads must include both.
    let (provider, slot) = fill_and_expose(3);
    let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let run = run_with_probe_hook(3, provider, move |p| {
        p.on_cut(move || {
            if !fired.swap(true, Ordering::SeqCst) {
                emit_marker(&slot);
            }
        })
    });
    let manifest = run.finish_checked();
    assert_eq!(marker_notices(&manifest), 1, "the marker was the row's first omission, so the cut's drain delivered its notice: {:?}", manifest.events.delivered);
    assert_eq!(tally(fallback_row(&manifest)), (4, 0, 1), "the cut read the counters after its own drain");
    assert_eq!(kernel_row(&manifest, EventKind::EVENTS_OMITTED), (1, 0, 0));
    support::assert_row_identity(&manifest);
}

#[test]
fn rs_35_an_abandoned_cut_leaves_an_exact_manifest_through_the_assembly_s_cut() {
    // S11, R9b: step 6 parks at the cut hook with the marker emitted; RS-8a abandons it; assembly makes the cut itself, so the marker's notice is delivered and counted. (That a released cut after the cut does nothing is pinned by N128-69 and N128-73, not here: a sealed bound omits everything, so a list-length poll could not tell.)
    let (provider, slot) = fill_and_expose(3);
    let gate_parked = gate();
    let parked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hook_gate = gate_parked.clone();
    let run = run_with_probe_hook(3, provider, move |p| {
        p.on_cut(move || {
            if !parked.swap(true, Ordering::SeqCst) {
                emit_marker(&slot);
                wait(&hook_gate);
            }
        })
    });
    let _release = OpenOnDrop(gate_parked.clone());
    let manifest = run.finish_checked();
    let abandoned: Vec<_> = manifest.termination.cleanup_failures.iter().filter(|failure| failure.step == ezsdr_kernel::run::CleanupStep::FlushEvents && failure.timed_out).collect();
    assert_eq!(abandoned.len(), 1, "RS-8a abandoned step 6: {:?}", manifest.termination.cleanup_failures);
    assert_eq!(marker_notices(&manifest), 1, "assembly's cut drained the marker: {:?}", manifest.events.delivered);
    assert_eq!(tally(fallback_row(&manifest)), (4, 0, 1));
    support::assert_row_identity(&manifest);
}

/// A Run (N = 3) whose step 6 is parked in the Authority's `now()` at the cut, advanced past tick 160. RS-8a abandons that step after its deadline; the control thread's CleanedUp read goes through, and a read after it parks too and is reported in `extra`.
struct ParkedStepSix {
    run: Option<ezsdr_kernel::coordinator::RunHandle>,
    probe: start_probe::Probe,
    step_gate: support::start_window::Gate,
    extra: Arc<AtomicBool>,
    /// The Run as step 6 reads it on its own thread right after its cut returned, once it is released; the thread still holds the Run then.
    after: Arc<Mutex<Option<start_probe::Reading>>>,
    _release: (OpenOnDrop, OpenOnDrop),
}

fn run_with_step_6_parked(provider: SteppedProvider) -> ParkedStepSix {
    let (step_gate, extra_gate) = (gate(), gate());
    let release = (OpenOnDrop(step_gate.clone()), OpenOnDrop(extra_gate.clone()));
    let (cuts, armed, extra) = (Arc::new(std::sync::atomic::AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let blocked: Arc<Mutex<Option<std::thread::ThreadId>>> = Arc::new(Mutex::new(None));
    let later_reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let after: Arc<Mutex<Option<start_probe::Reading>>> = Arc::new(Mutex::new(None));
    let (done_after, done_blocked) = (after.clone(), blocked.clone());
    let on_now = {
        let (armed, extra, step_gate) = (armed.clone(), extra.clone(), step_gate.clone());
        move |call: &Call| {
            if armed.swap(false, Ordering::SeqCst) {
                *blocked.lock().unwrap_or_else(|e| e.into_inner()) = Some(call.thread);
                wait(&step_gate);
                return;
            }
            let step_6_thread = *blocked.lock().unwrap_or_else(|e| e.into_inner());
            // The first read by another thread is the CleanedUp transition's; a second is the assembly's cut reading the clock again.
            if step_6_thread.is_some_and(|thread| thread != call.thread) && later_reads.fetch_add(1, Ordering::SeqCst) >= 1 {
                extra.store(true, Ordering::SeqCst);
                wait(&extra_gate);
            }
        }
    };
    let slot: Arc<Mutex<Option<start_probe::Probe>>> = Arc::new(Mutex::new(None));
    let hook_slot = slot.clone();
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(provider));
    assembly.authority = Box::new(WatchedAuthority::new(assembly.authority, ClockLog::default()).with_hooks(Hooks { on_now: Some(Arc::new(on_now)), ..Hooks::default() }));
    let mut install = Some(move |p: &start_probe::Probe| {
        *hook_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.clone());
        let done_probe = p.clone();
        p.on_cut_done(move || {
            if *done_blocked.lock().unwrap_or_else(|e| e.into_inner()) == Some(std::thread::current().id()) {
                *done_after.lock().unwrap_or_else(|e| e.into_inner()) = done_probe.read();
            }
        });
        p.on_cut(move || {
            if cuts.fetch_add(1, Ordering::SeqCst) == 0 {
                armed.store(true, Ordering::SeqCst);
            }
        })
    });
    let started = start_on_worker(
        &probe,
        move |point, p| {
            if point == start_probe::Point::Entered {
                (install.take().expect("Entered is reached once"))(p);
            }
        },
        move || start_spec_run(&spec_one(), &support::with_events_bound(profile_one(), 3), assembly),
    );
    let mut run = started.finish();
    let root = run.now().domain();
    let _ = run.advance_to(TimePoint::new(root, 160));
    let probe = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the hook saw the probe");
    ParkedStepSix { run: Some(run), probe, step_gate, extra, after, _release: release }
}

impl ParkedStepSix {
    /// Finishes the Run on a worker; if the assembly's cut reads the clock again, `finish` never returns, and this fails at once.
    fn finish(&mut self) -> Manifest {
        let run = self.run.take().expect("finished once");
        let extra = self.extra.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _ = tx.send(run.finish_checked());
        });
        let begun = std::time::Instant::now();
        let manifest = loop {
            match rx.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(manifest) => break manifest,
                Err(_) if extra.load(Ordering::SeqCst) => panic!("RS-8a: the assembly's cut read the clock after step 6 was abandoned, so `finish` does not return"),
                Err(_) => assert!(begun.elapsed() < std::time::Duration::from_secs(60), "{}", infra("the Run did not finish within 60 s")),
            }
        };
        worker.join().expect("the worker does not panic");
        manifest
    }
}

#[test]
fn rs_8a_the_assembly_s_cut_reads_no_clock_after_step_6_was_abandoned() {
    // M1 (Sol's code review): step 6 blocks in the Authority's `now()` at the cut and RS-8a abandons it; the control thread's CleanedUp read succeeds; the next `now()` would block. The assembly's cut uses the instant the CleanedUp transition sampled, so it makes no read of its own and `finish` still returns the Manifest that records the timeout.
    let (provider, _slot) = fill_and_expose(3);
    let mut parked = run_with_step_6_parked(provider);
    let manifest = parked.finish();
    assert!(!parked.extra.load(Ordering::SeqCst), "the assembly's cut read the clock");
    let abandoned: Vec<_> = manifest.termination.cleanup_failures.iter().filter(|failure| failure.step == ezsdr_kernel::run::CleanupStep::FlushEvents && failure.timed_out).collect();
    assert_eq!(abandoned.len(), 1, "RS-8a abandoned step 6: {:?}", manifest.termination.cleanup_failures);
    support::assert_row_identity(&manifest);
}

#[test]
fn rs_35_an_abandoned_step_6_resumed_after_the_assembly_s_cut_applies_no_reaction() {
    // m1 (Sol's code review): step 6 passed its first sealed check and is parked in `now()`; the assembly makes the cut; a fatal body is then queued and step 6 resumes. Its own check under the `delivered` lock finds the bound sealed, so it drains nothing: the body stays queued and its reaction is not recorded in `also`, and the cut's counters are not overwritten.
    let (provider, slot) = fill_and_expose(0);
    let mut parked = run_with_step_6_parked(provider);
    let manifest = parked.finish();
    assert!(manifest.termination.also.is_empty(), "{:?}", manifest.termination.also);
    let probe = parked.probe.clone();
    let before = probe.read().expect("the abandoned step 6 still holds the Run");
    let (sink, source) = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Provider was prepared");
    let late = Event { source, time: TimePoint::new(ClockDomainId::HOST_MONOTONIC, 777), severity: Severity::Fatal, kind: EventKind::parse("vendor.late").unwrap(), payload: serde_json::json!({}) };
    sink.emit_control(late).expect("the view emits");
    open(&parked.step_gate);
    let begun = std::time::Instant::now();
    let after = loop {
        if let Some(after) = *parked.after.lock().unwrap_or_else(|e| e.into_inner()) {
            break after;
        }
        assert!(begun.elapsed() < std::time::Duration::from_secs(10), "{}", infra("the abandoned step 6 did not return from its cut within 10 s"));
        std::thread::yield_now();
    };
    assert!(after.drains_completed > before.drains_completed, "step 6's cut attempt returned");
    assert_eq!(after.also_len, 0, "a reaction of a body drained after the cut was recorded");
    assert_eq!(after.queued, before.queued + 1, "the body queued after the cut stays queued: the resumed step 6 drained it");
    assert_eq!(after.delivered_len, before.delivered_len);
}

/// A Spec Run whose artifact `rec` spans ticks 100..200 (and a second 300..400) and whose `test.custom` marks the artifact; the cut hook emits one such body stamped 160 in the primary root, after step 5 and before the cut drains it, and parks on `park` when given (RS-8a then abandons step 6 and the assembly makes the cut).
fn finish_with_a_mark_at_the_cut(park: Option<support::start_window::Gate>) -> Manifest {
    finish_with_emission_at_the_cut(1_000, park, |sink, source, root| {
        let event = Event { source, time: TimePoint::new(root, 160), severity: Severity::Warning, kind: EventKind::parse("test.custom").unwrap(), payload: serde_json::json!({}) };
        sink.emit_control(event).expect("the view emits");
    })
}

/// [`finish_with_a_mark_at_the_cut`] with `emit` as what the cut hook emits through the Provider's view (its source, and the primary root).
fn finish_with_emission_at_the_cut(
    n: u64,
    park: Option<support::start_window::Gate>,
    emit: impl Fn(Arc<dyn ezsdr_kernel::event::EventSink>, EventSource, ClockDomainId) + Send + Sync + 'static,
) -> Manifest {
    let (mut spec, profile) = output_docs();
    spec["policies"] = serde_json::json!({ "failure": { "test.custom": "mark_artifact" } });
    let probe = Probe::new();
    let slot: support::SinkSlot = Arc::new(Mutex::new(None));
    let mut rig = rig(Pacing::FreeRunning);
    let root = rig.root;
    rig.assembly.providers.insert(radio_id(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).exposing_sink(slot.clone()).with_wakeups(&[150])));
    rig.assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe).returning_spans(&[(100, 200), (300, 400)])));
    rig.assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    let assembly = rig.assembly;
    let fired = Arc::new(AtomicBool::new(false));
    let hook = move |p: &start_probe::Probe| {
        p.on_cut(move || {
            if fired.swap(true, Ordering::SeqCst) {
                return;
            }
            let (sink, source) = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Provider was prepared");
            emit(sink, source, root);
            if let Some(park) = &park {
                wait(park);
            }
        })
    };
    let mut hook = Some(hook);
    let started = start_on_worker(
        &probe,
        move |point, p| {
            if point == start_probe::Point::Entered {
                (hook.take().expect("Entered is reached once"))(p);
            }
        },
        move || start_spec_run(&spec, &support::with_events_bound(profile, n), assembly),
    );
    let mut run = started.finish();
    let _ = run.advance_to(TimePoint::new(root, 160));
    run.finish_checked()
}

fn assert_marked_only_the_first_artifact(manifest: &Manifest) {
    let artifacts = &manifest.artifacts[&Ident::parse("rec").unwrap()];
    assert_eq!(artifacts.len(), 2, "{artifacts:?}");
    assert_eq!(artifacts[0].marks.len(), 1, "RS-30: the in-span mark delivered by the cut reaches the artifact: {artifacts:?}");
    assert_eq!(artifacts[0].marks[0].kind.as_str(), "test.custom");
    assert!(artifacts[1].marks.is_empty(), "the second artifact's span is 300..400: {artifacts:?}");
    assert_eq!(bodies(manifest, "test.custom").len(), 1, "the body was delivered");
    support::assert_row_identity(manifest);
}

#[test]
fn rs_30_the_cut_s_own_events_dropped_marks_the_artifact_open_at_its_instant() {
    // The cut drains a ring the hook overfilled, so the cut itself delivers an `EVENTS_DROPPED` (reaction `mark_artifact`, RS-28) stamped with its instant, 160: the artifact spanning 100..200 holds that mark, the one spanning 300..400 does not.
    let manifest = finish_with_emission_at_the_cut(1_000, None, |sink, source, _| {
        let noise = sink.resolve(&source, &EventKind::parse("test.custom").unwrap()).expect("resolves");
        for _ in 0..=ezsdr_kernel::coordinator::EVENT_RING_DEPTH {
            sink.emit(noise, TimePoint::new(ClockDomainId::HOST_MONOTONIC, 777), Severity::Info, &[]).expect("emits");
        }
    });
    let artifacts = &manifest.artifacts[&Ident::parse("rec").unwrap()];
    let dropped = |artifact: &ezsdr_kernel::manifest::ArtifactRef| artifact.marks.iter().filter(|mark| mark.kind.as_str() == EventKind::EVENTS_DROPPED).count();
    assert_eq!((dropped(&artifacts[0]), dropped(&artifacts[1])), (1, 0), "{artifacts:?}");
    assert_eq!(bodies(&manifest, EventKind::EVENTS_DROPPED).len(), 1, "the cut delivered one drop report");
}

#[test]
fn rs_30_a_mark_delivered_by_the_cut_reaches_the_artifact() {
    // M2: a body emitted after step 5 recorded the marks is delivered by step 6's cut and marks the artifact open at its instant.
    assert_marked_only_the_first_artifact(&finish_with_a_mark_at_the_cut(None));
}

#[test]
fn rs_30_a_mark_delivered_by_the_assembly_s_cut_reaches_the_artifact() {
    // M2: step 6 parks at the cut and is abandoned (RS-8a); the assembly's cut delivers the body, and its mark reaches the artifact all the same.
    let park = gate();
    let _release = OpenOnDrop(park.clone());
    let manifest = finish_with_a_mark_at_the_cut(Some(park));
    assert!(
        manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::FlushEvents && failure.timed_out),
        "{:?}",
        manifest.termination.cleanup_failures
    );
    assert_marked_only_the_first_artifact(&manifest);
}

#[test]
fn rs_35_a_drain_after_the_cut_appends_nothing_and_the_manifest_equals_the_snapshot() {
    // S11, R9c: a Provider step RS-8a abandoned in step 3 is released at the CleanedUp transition's clock read, after the cut and before assembly. It emits five fatal bodies and its round's trailing drain runs; the sealed list takes none and no reaction of theirs is applied, so neither the list, the Manifest nor `also` moves.
    let (spec, profile) = output_docs();
    let probe = Probe::new();
    let log = ClockLog::default();
    let gate = gate();
    let _release = OpenOnDrop(gate.clone());
    let run_probe: Arc<Mutex<Option<start_probe::Probe>>> = Arc::new(Mutex::new(None));
    let seen: Arc<Mutex<Option<(start_probe::Reading, start_probe::Reading)>>> = Arc::new(Mutex::new(None));
    let on_now = {
        let (probe, log, gate, run_probe, seen) = (probe.clone(), log.clone(), gate.clone(), run_probe.clone(), seen.clone());
        let released = AtomicBool::new(false);
        move |_call: &Call| {
            if log.calls().iter().filter(|call| call.kind == CallKind::Drops).count() < 1 || released.swap(true, Ordering::SeqCst) {
                return;
            }
            let reading = || run_probe.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(start_probe::Probe::read).expect("the Run is held by this thread");
            let before = reading();
            open(&gate);
            let begun = std::time::Instant::now();
            while reading().drains_completed <= before.drains_completed && begun.elapsed() < std::time::Duration::from_secs(10) {
                std::thread::yield_now();
            }
            let after = reading();
            *seen.lock().unwrap_or_else(|e| e.into_inner()) = Some((before, after));
            probe.record("hook:late_drain_done");
        }
    };
    let mut assembly = output_assembly(&probe, None, None);
    let blocked = SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).with_wakeups(&[1]).blocking_step_at(1, gate.clone()).emitting_after_release("vendor.late", Severity::Fatal, 5);
    assembly.providers.insert(radio_id(), Box::new(blocked));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe).logging_drops(&log)));
    assembly.authority = Box::new(WatchedAuthority::new(assembly.authority, log.clone()).with_hooks(Hooks { on_now: Some(Arc::new(on_now)), ..Hooks::default() }));
    assembly.host_clock = Arc::new(WatchedClock::new(Arc::new(FakeHostClock::new()), log.clone()));
    let slot = run_probe.clone();
    let started = start_on_worker(
        &probe,
        move |point, p| {
            if point == start_probe::Point::Entered {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.clone());
            }
        },
        move || start_spec_run(&spec, &support::with_events_bound(profile, 3), assembly),
    );
    let manifest = started.finish().finish_checked();
    assert!(
        manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::DrainAndStopConsumers && failure.timed_out),
        "{:?}",
        manifest.termination.cleanup_failures
    );
    assert!(probe.lines().iter().any(|line| line == "hook:late_drain_done"), "{:?}", probe.lines());
    let (before, after) = seen.lock().unwrap_or_else(|e| e.into_inner()).expect("the hook ran");
    let drained = after.drains_completed > before.drains_completed;
    assert!(drained, "{}", infra("the abandoned step's drain did not complete within 10 s"));
    assert_eq!(after.delivered_len, before.delivered_len, "a drain after the cut appended to the list");
    assert_eq!(after.queued, before.queued + 5, "the five bodies emitted after the cut stay queued: a drain after the cut takes nothing off the queue");
    assert!(probe.lines().iter().any(|line| line == "p:released_step:1"), "{:?}", probe.lines());
    assert!(bodies(&manifest, "vendor.late").is_empty(), "the late bodies reached the Manifest: {:?}", manifest.events.delivered);
    assert_eq!(fallback_row(&manifest).count, 0, "the counters are the cut's, not the late bodies'");
    assert!(manifest.termination.also.is_empty(), "a reaction of a body drained after the cut was applied: {:?}", manifest.termination.also);
    support::assert_row_identity(&manifest);
}

#[test]
fn kc_32_a_disconnect_that_wins_the_end_keeps_the_order_of_also() {
    // S8, R6c: the drain is parked at its clock read with an over-budget fatal pending when the disconnect signal sets the end; the drain then finds the end taken, so the notice (mapped to `stop`) and the omitted fatal are recorded in `also` in that order, and the fatal's escalation aborts. An eager `request` before the notice would list the fatal first.
    let probe = Probe::new();
    let log = ClockLog::default();
    let gate = gate();
    let _release = OpenOnDrop(gate.clone());
    let on_now = {
        let (probe, gate) = (probe.clone(), gate.clone());
        let parked = AtomicBool::new(false);
        move |_call: &Call| {
            if probe.lines().iter().any(|line| line == "p:emitted_sequence") && !parked.swap(true, Ordering::SeqCst) {
                probe.record("hook:parked");
                wait(&gate);
            }
        }
    };
    let mut spec = spec_one();
    spec["policies"] = serde_json::json!({ "failure": { "ezsdr.EVENTS_OMITTED": "stop" } });
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(radio_id(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).emitting_sequence(150, infos_then_fatal(3)).with_wakeups(&[150])));
    assembly.authority = Box::new(WatchedAuthority::new(assembly.authority, log.clone()).with_hooks(Hooks { on_now: Some(Arc::new(on_now)), ..Hooks::default() }));
    let mut run = start_spec_run(&spec, &support::with_events_bound(profile_one(), 3), assembly).unwrap();
    let signal = run.disconnect_signal();
    let root = run.now().domain();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _ = run.advance_to(TimePoint::new(root, 160));
        let _ = tx.send(run.finish_checked());
    });
    assert!(probe.wait_for("hook:parked", std::time::Duration::from_secs(10)), "{}", infra("the drain never reached its clock read within 10 s"));
    signal();
    open(&gate);
    let manifest = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap_or_else(|_| panic!("{}", infra("the Run did not finish within 30 s")));
    worker.join().expect("the worker does not panic");
    assert!(!matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { .. } }), "the disconnect set the end first: {:?}", manifest.termination.reason);
    assert_eq!(manifest.termination.also, [policy_cause(EventKind::EVENTS_OMITTED), policy_cause("vendor.fatal")]);
    assert!(stopped_in(&manifest, CleanupMode::Abort));
    assert!(bodies(&manifest, "vendor.fatal").is_empty(), "the fatal did not end the Run, so it was omitted");
    support::assert_row_identity(&manifest);
}

#[test]
fn kc_46_the_drain_reports_the_bodies_it_appended() {
    // R16a: five bodies at N = 3 append three and the notice (four); a drain of five more, all omitted, appends none. KC-46 wakes a waiter on what the drain returns, so an omitted body must not count.
    let slot: Arc<Mutex<Option<start_probe::Probe>>> = Arc::new(Mutex::new(None));
    let hook_slot = slot.clone();
    let provider = emitter((1..=5).map(nth_custom).collect()).emitting_sequence(250, (6..=10).map(nth_custom).collect()).with_wakeups(&[250]);
    let mut run = run_with_probe_hook(3, provider, move |p| *hook_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.clone()));
    let probe = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the hook saw the probe");
    let first = probe.read().expect("the Run is live");
    assert_eq!(first.appended, 4, "three delivered and the notice: {first:?}");
    let root = run.now().domain();
    run.advance_to(TimePoint::new(root, 260)).unwrap();
    let second = probe.read().expect("the Run is live");
    assert!(second.drains_completed > first.drains_completed, "the second batch was drained: {second:?}");
    assert_eq!(second.appended, 4, "an omit-only drain appends nothing: {second:?}");
    let manifest = run.finish_checked();
    assert_eq!(tally(counter(&manifest, &support::node_source("radio"), "test.custom")), (10, 0, 7));
}

#[test]
fn rs_36_a_dropped_stopping_body_at_the_cut_still_reaches_the_termination() {
    // S11, R9d: the ring is full when the cut hook emits a dropped `DEVICE_LOST` on the hot path, so only the cut's own reading of the escalation flag can record it: the cut drains the ring, reads the flag with the drained bodies, and no later drain exists.
    let (provider, slot) = fill_and_expose(0);
    let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let run = run_with_probe_hook(3, provider, move |p| {
        p.on_cut(move || {
            if fired.swap(true, Ordering::SeqCst) {
                return;
            }
            let (sink, root) = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Provider was prepared");
            let time = TimePoint::new(ClockDomainId::HOST_MONOTONIC, 777);
            let noise = sink.resolve(&root, &EventKind::parse("test.custom").unwrap()).expect("resolves");
            for _ in 0..ezsdr_kernel::coordinator::EVENT_RING_DEPTH {
                sink.emit(noise, time, Severity::Info, &[]).expect("emits");
            }
            let lost = sink.resolve(&root, &EventKind::parse(EventKind::DEVICE_LOST).unwrap()).expect("resolves");
            sink.emit(lost, time, Severity::Fatal, &[]).expect("a full ring drops the body and reports Ok");
        })
    });
    let manifest = run.finish_checked();
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert_eq!(manifest.termination.also, [policy_cause(EventKind::DEVICE_LOST)]);
    assert!(bodies(&manifest, EventKind::DEVICE_LOST).is_empty(), "the body was dropped by the full ring");
    assert_eq!(tally(counter(&manifest, &support::node_source("radio"), EventKind::DEVICE_LOST)), (1, 1, 0));
    support::assert_row_identity(&manifest);
}

// ---- #135: the coordinator holds every consumer wake of a Simulation Run (KC-46a, RS-6 steps 1 and 3) ----

/// `(state, at)` of each transition of a Run, `at` in primary-root ticks: where the Run's time stood at each.
fn transition_ticks(manifest: &Manifest) -> Vec<(String, Option<i64>)> {
    manifest
        .run
        .transitions
        .iter()
        .map(|row| (format!("{:?}", row.state).split(|c: char| !c.is_alphanumeric()).next().unwrap().to_owned(), row.at.map(|at| at.ticks_in(at.domain()).unwrap())))
        .collect()
}

/// A Run being started with the pieces a consumer-wake test reads: the Run, the coordinator's probe, the Authority's call log, the manual clock and the primary root.
struct Started {
    run: ezsdr_kernel::coordinator::RunHandle,
    probe: start_probe::Probe,
    log: ClockLog,
    manual: Arc<ManualTimeAuthority>,
    root: ClockDomainId,
}

fn started_with(spec: &serde_json::Value, profile: &serde_json::Value, rig: Rig, hooks: Hooks) -> Started {
    let (mut assembly, manual, root) = (rig.assembly, rig.manual, rig.root);
    let log = ClockLog::default();
    assembly.authority = Box::new(WatchedAuthority::new(assembly.authority, log.clone()).with_hooks(hooks));
    let cell: std::rc::Rc<std::cell::RefCell<Option<start_probe::Probe>>> = Default::default();
    let hook_cell = cell.clone();
    let _installed = start_probe::install(move |point, probe| {
        if point == start_probe::Point::Entered {
            *hook_cell.borrow_mut() = Some(probe.clone());
        }
    });
    let run = start_spec_run(spec, profile, assembly).expect("the fixture Run starts");
    let probe = cell.borrow().clone().expect("the start's hook saw the Run");
    Started { run, probe, log, manual, root }
}

/// A Run of a Provider that publishes `tail` blocks after its `stop` (wakes booked through the raw handle) and a Sink `rec` with `booker`, started.
fn consumer_wake_start(probe: &Probe, booker: Option<WakeBooker>, tail: u32, hooks: Hooks) -> Started {
    let (spec, profile) = output_docs();
    let mut rig = rig(Pacing::FreeRunning);
    rig.assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), probe).with_tail(tail)));
    let mut sink = RecordingSink::new("rec", probe);
    if let Some(booker) = booker {
        sink = sink.booking(booker);
    }
    rig.assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(sink));
    rig.assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(probe)));
    started_with(&spec, &profile, rig, hooks)
}

/// [`consumer_wake_start`], finished at once (orderly).
fn consumer_wake_run(probe: &Probe, booker: Option<WakeBooker>, tail: u32, hooks: Hooks) -> (Manifest, ClockLog) {
    let started = consumer_wake_start(probe, booker, tail, hooks);
    (started.run.finish_checked(), started.log)
}

/// An Executor `x` with `booker` on a Provider-less Run of `executor_docs`, started; `abort` makes it submit an `Abort` in the same step.
fn executor_wake_start(probe: &Probe, booker: WakeBooker, abort: bool) -> Started {
    let (spec, profile) = executor_docs();
    let mut rig = rig(Pacing::FreeRunning);
    rig.assembly = with_provider(rig.assembly, "radio", "radio");
    let mut executor = ProbeExecutor::new("x", probe).booking(booker);
    if abort {
        executor = executor.submitting(Action::Abort { message: "test".to_owned() });
    }
    rig.assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(executor));
    started_with(&spec, &profile, rig, Hooks::default())
}

/// The primary-root instants at which a consumer named `name` was stepped, from the probe.
fn steps_of(probe: &Probe, name: &str) -> Vec<i64> {
    probe.with_prefix(&format!("{name}:step:")).iter().map(|line| line.rsplit(':').next().unwrap().parse().unwrap()).collect()
}

#[test]
fn rs_06_step_3_a_sinks_pending_wake_does_not_move_run_time() {
    // #135: a Sink books a wake 10 s ahead in its first step; the Run is finished at once. RS-6 step 1 cancels the wake, so step 3's drain has nothing to advance to and the Run ends where the same
    // Run without the booking ends. Without the hold the drain advances to the wake, steps the Sink there, and `CleanedUp` is stamped 10 s later.
    let twin_probe = Probe::new();
    let (twin, _) = consumer_wake_run(&twin_probe, None, 0, Hooks::default());
    let probe = Probe::new();
    let (manifest, _) = consumer_wake_run(&probe, Some(WakeBooker::new("rec", &probe, BookOn::FirstStep, &[10_000_000_000])), 0, Hooks::default());
    assert_eq!(probe.with_prefix("rec:booked:").len(), 1, "the Sink booked its wake: {:?}", probe.lines());
    assert_eq!(transition_ticks(&manifest), transition_ticks(&twin), "the booking moved the Run's time");
    let stop = twin.termination.at.map(|at| at.ticks_in(at.domain()).unwrap()).unwrap_or(0);
    assert!(steps_of(&probe, "rec").iter().all(|tick| *tick <= stop), "the Sink was stepped after the stop: {:?}", probe.lines());
    assert!(probe.with_prefix("rec:wake_fired:").is_empty(), "the Sink's callback ran: {:?}", probe.lines());
    assert_eq!(manifest.termination.at, twin.termination.at);
}

#[test]
fn rs_06_step_3_an_executors_pending_wake_does_not_move_run_time() {
    // #135, as for a Sink: an Executor's wake (the native Executor's timer) is a consumer's.
    let twin = {
        let (spec, profile) = executor_docs();
        let mut assembly = with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio");
        assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &Probe::new())));
        start_spec_run(&spec, &profile, assembly).expect("the fixture Run starts").finish_checked()
    };
    let probe = Probe::new();
    let manifest = executor_wake_start(&probe, WakeBooker::new("x", &probe, BookOn::FirstStep, &[10_000_000_000]), false).run.finish_checked();
    assert_eq!(probe.with_prefix("x:booked:").len(), 1, "the Executor booked its wake: {:?}", probe.lines());
    assert_eq!(transition_ticks(&manifest), transition_ticks(&twin), "the booking moved the Run's time");
    assert!(probe.with_prefix("x:wake_fired:").is_empty(), "the Executor's callback ran: {:?}", probe.lines());
    assert!(steps_of(&probe, "x").iter().all(|tick| *tick == 0), "the Executor was stepped after the stop: {:?}", probe.lines());
}

#[test]
fn rs_06_step_3_a_providers_tail_wakes_are_kept_beside_a_consumers_pending_wake() {
    // #135, MA-13: the Provider books its tail wakes through the raw handle, at `stop` and in each tail step, after step 1 (kc_39's fixture). Both tail blocks reach the Sink before its stop, the Run ends at
    // the last tail instant and not at the Sink's 10 s wake, and no Provider wake is cancelled: the hold is the consumers'.
    let probe = Probe::new();
    let booker = WakeBooker::new("rec", &probe, BookOn::FirstStep, &[10_000_000_000]);
    let booked = booker.handle_cell();
    let (manifest, log) = consumer_wake_run(&probe, Some(booker), 2, Hooks::default());
    let lines = probe.lines();
    let position = |what: &str| lines.iter().position(|line| line == what).unwrap_or_else(|| panic!("{what} is not in {lines:?}"));
    assert!(position("rec:block:10") < position("rec:stop:Orderly") && position("rec:block:20") < position("rec:stop:Orderly"), "{lines:?}");
    let cleaned_up = transition_ticks(&manifest).into_iter().find(|(state, _)| state == "CleanedUp").and_then(|(_, at)| at);
    assert_eq!(cleaned_up, Some(20), "the Run ends at the Provider's last tail instant: {:?}", transition_ticks(&manifest));
    let calls = log.calls();
    let sink_wake = booked.lock().unwrap()[0];
    let provider_tail: Vec<_> = calls.iter().filter(|call| call.kind == CallKind::Schedule && matches!(call.sample, Some(10 | 20))).map(|call| call.handle.expect("accepted")).collect();
    assert_eq!(provider_tail.len(), 2, "the Provider scheduled its two tail wakes: {calls:?}");
    assert!(calls.iter().any(|call| call.kind == CallKind::Cancel && call.handle == Some(sink_wake)), "the Sink's wake was cancelled at step 1: {calls:?}");
    assert!(!calls.iter().any(|call| call.kind == CallKind::Cancel && call.handle.is_some_and(|handle| provider_tail.contains(&handle))), "a Provider's tail wake was cancelled: {calls:?}");
}

#[test]
fn rs_06_step_3_a_wake_a_consumer_books_while_draining_is_cancelled_at_once() {
    // #135: the Sink books its 10 s wake on the first block it receives, a tail block, in step 3's drain, after step 1 closed the list. The booking is cancelled at once, on the Sink's own thread and
    // under no lock, so the drain never reaches it: the Run ends at the last tail instant, no failure is recorded, and the Sink's callback never runs.
    let probe = Probe::new();
    let booker = WakeBooker::new("rec", &probe, BookOn::FirstBlock, &[10_000_000_000]);
    let booked = booker.handle_cell();
    let (manifest, log) = consumer_wake_run(&probe, Some(booker), 2, Hooks::default());
    let sink_wake = booked.lock().unwrap().first().copied().unwrap_or_else(|| panic!("the Sink booked nothing: {:?}", probe.lines()));
    let calls = log.calls();
    let scheduled = calls.iter().position(|call| call.kind == CallKind::Schedule && call.handle == Some(sink_wake)).expect("the booking reached the Authority");
    let cancel = calls.iter().position(|call| call.kind == CallKind::Cancel && call.handle == Some(sink_wake)).unwrap_or_else(|| panic!("the late booking was not cancelled: {calls:?}"));
    assert!(cancel > scheduled && calls[cancel].thread == calls[scheduled].thread, "the cancel follows the booking on its thread: {calls:?}");
    assert_eq!(calls[cancel].held, Held::default(), "KC-24a: the wrapper's cancel ran under a lock: {calls:?}");
    let cleaned_up = transition_ticks(&manifest).into_iter().find(|(state, _)| state == "CleanedUp").and_then(|(_, at)| at);
    assert_eq!(cleaned_up, Some(20), "{:?}", transition_ticks(&manifest));
    assert!(steps_of(&probe, "rec").iter().all(|tick| *tick <= 20), "the Sink was stepped past the last tail instant: {:?}", probe.lines());
    assert!(probe.with_prefix("rec:wake_fired:").is_empty(), "the late booking's callback ran: {:?}", probe.lines());
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
}

#[test]
fn rs_06_step_3_a_consumer_wake_that_fires_after_step_1_runs_no_callback() {
    // #135, KC-24b: a booking made after step 1 whose wake the Authority fires before the wrapper can cancel it (an in-flight booking; the hook fires it inside `schedule`) does not run its consumer's
    // callback: the Sink books on its first drain block, after the list closed, and `wake_fired` never appears. Run time stays at the last tail instant because the hook's own wake is cancelled.
    let probe = Probe::new();
    let booker = WakeBooker::new("rec", &probe, BookOn::FirstBlock, &[10_000_000_000]);
    let booked = booker.handle_cell();
    let (manifest, log) = consumer_wake_run(&probe, Some(booker), 2, Hooks { fire_at_once: true, ..Hooks::default() });
    let wake = booked.lock().unwrap().first().copied().unwrap_or_else(|| panic!("the Sink booked nothing: {:?}", probe.lines()));
    assert!(log.calls().iter().any(|call| call.kind == CallKind::Cancel && call.handle == Some(wake)), "the booking was cancelled at once: {:?}", log.calls());
    assert!(probe.with_prefix("rec:wake_fired:").is_empty(), "a consumer callback ran after step 1: {:?}", probe.lines());
    let cleaned_up = transition_ticks(&manifest).into_iter().find(|(state, _)| state == "CleanedUp").and_then(|(_, at)| at);
    assert_eq!(cleaned_up, Some(20), "{:?}", transition_ticks(&manifest));
}

#[test]
fn rs_06_step_3_an_abandoned_step_1_leaves_no_consumer_wake_to_move_run_time() {
    // #135, KC-24b: the Authority's `cancel` of the Sink's 10 s wake is parked, so RS-8a abandons step 1 with that wake still pending in the Authority (its list entry was taken and the list is closed).
    // Step 3's drain then makes one round at the current instant and does not advance to the wake: `CleanedUp` stays at the stop's instant, and the callback does not run.
    let probe = Probe::new();
    let booker = WakeBooker::new("rec", &probe, BookOn::FirstStep, &[10_000_000_000]);
    let booked = booker.handle_cell();
    let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let (parked, hook_gate, hook_booked) = (Arc::new(AtomicBool::new(false)), gate.clone(), booked.clone());
    let hook_parked = parked.clone();
    let on_cancel: support::start_window::CallHook = Arc::new(move |call| {
        if call.handle.is_some() && hook_booked.lock().unwrap().first().copied() == call.handle {
            hook_parked.store(true, Ordering::SeqCst);
            let (released, changed) = &*hook_gate;
            let mut released = released.lock().unwrap_or_else(|e| e.into_inner());
            while !*released {
                released = changed.wait(released).unwrap_or_else(|e| e.into_inner());
            }
        }
    });
    let started = consumer_wake_start(&probe, Some(booker), 0, Hooks { on_cancel: Some(on_cancel), ..Hooks::default() });
    let manifest = started.run.finish_checked();
    assert!(parked.load(Ordering::SeqCst), "the Authority's cancel of the Sink's wake was never reached: {:?}", started.log.calls());
    assert!(
        manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::FreezeDispatch && failure.timed_out),
        "{:?}",
        manifest.termination.cleanup_failures
    );
    let ticks = transition_ticks(&manifest);
    let at = |state: &str| ticks.iter().find(|(name, _)| name == state).and_then(|(_, at)| *at);
    assert_eq!(at("CleanedUp"), at("Stopping"), "the drain advanced to the Sink's wake: {ticks:?}");
    assert!(probe.with_prefix("rec:wake_fired:").is_empty(), "the Sink's callback ran: {:?}", probe.lines());
    let (released, changed) = &*gate;
    *released.lock().unwrap_or_else(|e| e.into_inner()) = true;
    changed.notify_all();
}

#[test]
fn rs_06_step_3_a_cancel_that_panics_leaves_no_consumer_wake_to_move_run_time() {
    // #135, KC-24b: the Authority's `cancel` of the Sink's 10 s wake panics before it removes it, so the wake is still pending in the Authority when step 1 ends with a recorded failure. Step 3's drain makes
    // one round at the current instant and does not advance to the wake: `CleanedUp` stays at the stop's instant.
    let probe = Probe::new();
    let booker = WakeBooker::new("rec", &probe, BookOn::FirstStep, &[10_000_000_000]);
    let booked = booker.handle_cell();
    let on_cancel: support::start_window::CallHook = Arc::new(move |call| {
        if call.handle.is_some() && booked.lock().unwrap().first().copied() == call.handle {
            panic!("the Authority's cancel panics");
        }
    });
    let started = consumer_wake_start(&probe, Some(booker), 0, Hooks { on_cancel: Some(on_cancel), ..Hooks::default() });
    let manifest = started.run.finish_checked();
    assert!(
        manifest.termination.cleanup_failures.iter().any(|failure| failure.step == ezsdr_kernel::run::CleanupStep::FreezeDispatch && !failure.timed_out),
        "{:?}",
        manifest.termination.cleanup_failures
    );
    let ticks = transition_ticks(&manifest);
    let at = |state: &str| ticks.iter().find(|(name, _)| name == state).and_then(|(_, at)| *at);
    assert_eq!(at("CleanedUp"), at("Stopping"), "the drain advanced to the Sink's wake: {ticks:?}");
    assert!(probe.with_prefix("rec:wake_fired:").is_empty(), "the Sink's callback ran: {:?}", probe.lines());
}

#[test]
fn rs_06_step_1_a_consumer_wake_that_fires_between_the_freeze_and_the_close_runs_no_callback() {
    // #135, KC-24b: step 1 is paused after dispatch is frozen and before the wake list closes (the freeze hook at `BeforeDrop`, on the step's own thread); the manual clock then passes the Sink's wake. The callback does
    // not run: it is inert from the freeze, not from the close.
    let probe = Probe::new();
    let started = consumer_wake_start(&probe, Some(WakeBooker::new("rec", &probe, BookOn::FirstStep, &[10])), 0, Hooks::default());
    assert_eq!(started.probe.read().expect("the Run is alive").wake_handles, 1);
    let (manual, root) = (started.manual.clone(), started.root);
    started.probe.on_freeze(move |point, reading| {
        if point == start_probe::FreezePoint::BeforeDrop {
            assert!(reading.dispatch_frozen, "the hook is meant to run after the freeze");
            manual.advance_to(TimePoint::new(root, 100)).expect("the manual clock passes the wake");
        }
    });
    let _ = started.run.finish_checked();
    assert!(probe.with_prefix("rec:wake_fired:").is_empty(), "a consumer callback ran between the freeze and the close: {:?}", probe.lines());
}

#[test]
fn kc_46a_a_consumers_cancelled_wake_leaves_the_list() {
    // #135: a Sink books three wakes and cancels the second. The list holds the two others (the coordinator's probe reads it); at step 1 the two are cancelled under the freeze gate and the cancelled
    // one is not cancelled again, because its entry left the list with the consumer's own cancel.
    let probe = Probe::new();
    let booker = WakeBooker::new("rec", &probe, BookOn::FirstStep, &[100, 200, 300]).cancelling(1);
    let booked = booker.handle_cell();
    let started = consumer_wake_start(&probe, Some(booker), 0, Hooks::default());
    assert_eq!(started.probe.read().expect("the Run is alive").wake_handles, 2, "{:?}", probe.lines());
    let (log, run) = (started.log, started.run);
    let _ = run.finish_checked();
    let handles = booked.lock().unwrap().clone();
    let calls = log.calls();
    let cancels = |handle| calls.iter().filter(|call| call.kind == CallKind::Cancel && call.handle == Some(handle)).collect::<Vec<_>>();
    assert_eq!(cancels(handles[1]).len(), 1, "the consumer's own cancel is the only one: {calls:?}");
    for kept in [handles[0], handles[2]] {
        assert!(cancels(kept).iter().any(|call| call.held == Held { freeze: true, ..Held::default() }), "step 1 cancelled the kept wake under the freeze gate: {calls:?}");
    }
}

#[test]
fn kc_46a_the_list_holds_exactly_the_pending_consumer_wakes() {
    // #135: an Executor books 100 wakes and the clock passes them all with no further booking. The list holds 100 and then none: a fired wake removes its own entry, so nothing waits for a later booking.
    let probe = Probe::new();
    let deltas: Vec<i64> = (1..=100).collect();
    let started = executor_wake_start(&probe, WakeBooker::new("x", &probe, BookOn::FirstStep, &deltas), false);
    assert_eq!(started.probe.read().expect("the Run is alive").wake_handles, 100);
    started.manual.advance_to(TimePoint::new(started.root, 1_000)).expect("the manual clock advances");
    assert_eq!(probe.with_prefix("x:wake_fired:").len(), 100);
    assert_eq!(started.probe.read().expect("the Run is alive").wake_handles, 0, "fired wakes stayed in the list");
    let _ = started.run.finish_checked();
}

#[test]
fn kc_46a_a_callback_may_book_and_cancel_from_inside_itself() {
    // #135, MA-29: the first wake's callback books one more wake and cancels the third, from inside the callback. No lock is held while a consumer's callback runs, so there is no deadlock; the
    // booked wake fires, the cancelled one does not, and the list ends empty.
    let probe = Probe::new();
    let started = executor_wake_start(&probe, WakeBooker::new("x", &probe, BookOn::FirstStep, &[10, 20, 30]).reentrant(), false);
    assert_eq!(started.probe.read().expect("the Run is alive").wake_handles, 3);
    started.manual.advance_to(TimePoint::new(started.root, 100)).expect("the manual clock advances");
    let fired = probe.with_prefix("x:wake_fired:");
    assert_eq!(fired, vec!["x:wake_fired:10", "x:wake_fired:20"], "{:?}", probe.lines());
    assert_eq!(probe.with_prefix("x:rebooked:"), vec!["x:rebooked:15"]);
    assert_eq!(started.probe.read().expect("the Run is alive").wake_handles, 0);
    let _ = started.run.finish_checked();
}

#[test]
fn kc_46a_a_wake_that_fires_before_schedule_returns_leaves_no_entry() {
    // #135, TM-16c: an Authority may fire a callback before `schedule` returns. The consumer's callback runs once and the wake is not left in the list.
    let probe = Probe::new();
    let started = consumer_wake_start(&probe, Some(WakeBooker::new("rec", &probe, BookOn::FirstStep, &[10])), 0, Hooks { fire_at_once: true, ..Hooks::default() });
    assert_eq!(probe.with_prefix("rec:wake_fired:"), vec!["rec:wake_fired:10"], "{:?}", probe.lines());
    assert_eq!(started.probe.read().expect("the Run is alive").wake_handles, 0, "a wake that had fired was kept");
    let _ = started.run.finish_checked();
}

#[test]
fn rs_06_step_1_an_orderly_end_and_an_abort_end_each_cancel_a_consumers_wake() {
    // #135: a pending 10 s wake of an Executor is cancelled by RS-6 step 1 in both modes, by the coordinator, under the freeze gate (a consumer's own cancel holds no lock), and its callback never runs.
    for abort in [false, true] {
        let probe = Probe::new();
        let booker = WakeBooker::new("x", &probe, BookOn::FirstStep, &[10_000_000_000]);
        let booked = booker.handle_cell();
        let started = executor_wake_start(&probe, booker, abort);
        let (log, run) = (started.log, started.run);
        let manifest = run.finish_checked();
        let wake = booked.lock().unwrap().first().copied().expect("the Executor booked its wake");
        let calls = log.calls();
        assert!(
            calls.iter().any(|call| call.kind == CallKind::Cancel && call.handle == Some(wake) && call.held == Held { freeze: true, ..Held::default() }),
            "abort={abort}: step 1 did not cancel the wake: {calls:?}"
        );
        assert!(probe.with_prefix("x:wake_fired:").is_empty(), "abort={abort}: {:?}", probe.lines());
        assert!(steps_of(&probe, "x").iter().all(|tick| *tick == 0), "abort={abort}: {:?}", probe.lines());
        assert_eq!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Abort { .. } }), abort, "{:?}", manifest.termination.reason);
    }
}

#[test]
fn kc_46a_a_consumer_wake_before_the_end_fires_and_a_refusal_passes_through() {
    // #135: the wrapper does not change what a wake does before the end: the callback runs once at its instant, and the Authority's refusal of a booking in the past comes back to the consumer unchanged
    // and leaves nothing in the list.
    let probe = Probe::new();
    let started = consumer_wake_start(&probe, Some(WakeBooker::new("rec", &probe, BookOn::FirstStep, &[10, -1])), 0, Hooks::default());
    assert_eq!(probe.with_prefix("rec:booked:"), vec!["rec:booked:10"], "{:?}", probe.lines());
    let refused = probe.with_prefix("rec:book_err:-1:");
    assert_eq!(refused.len(), 1, "{:?}", probe.lines());
    assert!(refused[0].contains("precedes now"), "the Authority's own error: {refused:?}");
    assert_eq!(started.probe.read().expect("the Run is alive").wake_handles, 1);
    started.manual.advance_to(TimePoint::new(started.root, 50)).expect("the manual clock advances");
    assert_eq!(probe.with_prefix("rec:wake_fired:"), vec!["rec:wake_fired:10"]);
    assert_eq!(started.probe.read().expect("the Run is alive").wake_handles, 0);
    let _ = started.run.finish_checked();
}

// ---------------------------------------------------------------- Phase 10 stage C′: session_spec (RS-12)

/// A Session profile with a Provider, a fed Sink and no Island (T1's layout).
fn fed_profile() -> serde_json::Value {
    let (_, mut profile) = output_docs();
    profile["bindings"]["rec"]["feed"] = serde_json::json!({ "port": { "component": "radio", "port": "rx" }, "policy": "drop_oldest", "capacity": 4 });
    profile
}

/// A Session profile with a Provider, a fed Sink and one Island on `exec` placing `c1` (the graph comes from the `session_spec`, RS-12).
fn island_profile() -> serde_json::Value {
    let mut profile = fed_profile();
    let (_, executor) = executor_docs();
    profile["bindings"]["exec"] = executor["bindings"]["exec"].clone();
    profile["placements"]["islands"] = executor["placements"]["islands"].clone();
    profile
}

fn island_assembly(probe: &Probe) -> Assembly {
    let mut assembly = output_assembly(probe, None, None);
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", probe)));
    assembly
}

fn c1_graph() -> serde_json::Value {
    executor_docs().0["graph"].clone()
}

/// An input of `bytes` under `id`, as a `session_spec` declares it (SB-20a).
fn named_input(id: &str, bytes: &[u8]) -> ezsdr_kernel::manifest::InputRef {
    ezsdr_kernel::manifest::ingest_input(Ident::parse(id).unwrap(), ns("ezsdr.input"), format!("mem:{}", ContentHash::of_bytes(bytes)), bytes)
}

fn initial_count() -> ezsdr_kernel::session::InitialRequests {
    [(Ident::parse("radio").unwrap(), [(Key::parse("test.count").unwrap(), Scalar::Int(2))].into_iter().collect())].into_iter().collect()
}

/// The Manifest of a Session on `profile` with `fragment` as its `session_spec`, ended at once.
fn session_manifest(profile: &serde_json::Value, initial: &ezsdr_kernel::session::InitialRequests, fragment: Option<&serde_json::Value>, assembly: Assembly) -> Manifest {
    connect_session_spec(profile, initial, fragment, assembly).expect("the session_spec parses").finish_checked()
}

fn parse_error(fragment: &serde_json::Value) -> SpecError {
    let probe = Probe::new();
    connect_session_spec(&fed_profile(), &Default::default(), Some(fragment), output_assembly(&probe, None, None)).err().expect("a refused session_spec is no Run")
}

// T1: the goldens were captured from HEAD (75131d34) through `connect`, before `session_spec` existed; taken again when `ResourceReq.needs` (pre-freeze A9) and `ResourceReq.extensions` (D13) left the Spec.
const GOLDEN_PLAIN_HASH: &str = "sha256:8f6ba1dd3d6d33837f0c842ca8e8dac778d25130175ee06ad2ba5f264dbbb4a5";
const GOLDEN_PLAIN_BODY: &str = r#"{"extensions":{},"graph":{"components":{},"links":[]},"inputs":[],"outputs":[{"feed":{"capacity":4,"policy":"drop_oldest","port":{"component":"radio","port":"rx"}},"id":"rec","kind":"test.capture","params":{}}],"policies":{"coercion":{},"failure":{},"generated_waveforms":"count"},"requirements":{"vocabularies":[]},"resources":{"radio":{"kind":"test.device","requires":{}}},"schedule":[],"version":1}"#;
const GOLDEN_INITIAL_HASH: &str = "sha256:70d7f4841e782096ee8146846cc13c9b6af91ba47660343c776344061eb15157";
const GOLDEN_INITIAL_BODY: &str = r#"{"extensions":{},"graph":{"components":{},"links":[]},"inputs":[],"outputs":[{"feed":{"capacity":4,"policy":"drop_oldest","port":{"component":"radio","port":"rx"}},"id":"rec","kind":"test.capture","params":{}}],"policies":{"coercion":{},"failure":{},"generated_waveforms":"count"},"requirements":{"vocabularies":[{"id":"test","major":1}]},"resources":{"radio":{"kind":"test.device","requires":{"test.count":{"kind":"eq","value":2}}}},"schedule":[],"version":1}"#;

#[test]
fn rs_12_a_session_without_session_spec_hashes_as_it_did() {
    let empty = serde_json::json!({ "version": 1, "graph": { "components": {}, "links": [] }, "inputs": [], "policies": {}, "extensions": {} });
    for (initial, hash, body) in [(Default::default(), GOLDEN_PLAIN_HASH, GOLDEN_PLAIN_BODY), (initial_count(), GOLDEN_INITIAL_HASH, GOLDEN_INITIAL_BODY)] {
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        let probe = Probe::new();
        let mut manifests = vec![("connect", connect(&fed_profile(), &initial, output_assembly(&probe, None, None)).unwrap().finish_checked())];
        for form in [None, Some(serde_json::json!({ "version": 1 })), Some(empty.clone())] {
            manifests.push(("entry point", session_manifest(&fed_profile(), &initial, form.as_ref(), output_assembly(&probe, None, None))));
        }
        for (what, manifest) in manifests {
            assert_eq!(manifest.spec.hash.as_str(), hash, "{what}");
            assert_eq!(manifest.spec.body, body, "{what}");
        }
    }
}

/// The fragment of T2 and T3: component `c1` fed by a graph link from `radio.rx`, one input, a failure policy and an extension (RS-12).
fn full_fragment(bytes: &[u8]) -> serde_json::Value {
    serde_json::json!({
        "version": 1,
        "graph": {
            "components": c1_graph()["components"],
            "links": [{ "from": { "component": "radio", "port": "rx" }, "to": { "component": "c1", "port": "in" }, "policy": "drop_oldest", "capacity": 1 }]
        },
        "inputs": [named_input("waveform", bytes)],
        "policies": { "failure": { "ezsdr.DEVICE_LOST": "continue" } },
        "extensions": { "ext.session": { "n": 1 } }
    })
}

/// `island_profile` with the link placement `full_fragment`'s graph link needs (SB-25).
fn linked_island_profile() -> serde_json::Value {
    let mut profile = island_profile();
    profile["placements"]["links"].as_array_mut().unwrap().insert(
        0,
        serde_json::json!({
            "link": { "id": "ezsdr.test.link", "version": { "major": 1, "minor": 0, "patch": 0 } },
            "from": { "component": "radio", "port": "rx" },
            "to": { "component": "c1", "port": "in" }
        }),
    );
    profile
}

/// A Session on the linked Island profile with `fragment`, ended at once; the Executor's probe lines come with it.
fn island_session(fragment: &serde_json::Value, bytes: &[u8]) -> (Manifest, Vec<String>) {
    let probe = Probe::new();
    let mut assembly = island_assembly(&probe);
    assembly.inputs.insert(ContentHash::of_bytes(bytes), bytes.to_vec());
    let manifest = session_manifest(&linked_island_profile(), &Default::default(), Some(fragment), assembly);
    (manifest, probe.lines())
}

/// `full_fragment` with one member changed at a time, each with the bytes its input needs.
fn member_variants(bytes: &[u8]) -> Vec<(&'static str, serde_json::Value, Vec<u8>)> {
    let base = full_fragment(bytes);
    let vary = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut fragment = base.clone();
        edit(&mut fragment);
        fragment
    };
    let other = vec![1u8; 80];
    vec![
        ("a component's default", vary(&|f| f["graph"]["components"]["c1"]["params"][0]["default"] = serde_json::json!(true)), bytes.to_vec()),
        ("a graph link", vary(&|f| f["graph"]["links"][0]["capacity"] = serde_json::json!(2)), bytes.to_vec()),
        ("an input", vary(&|f| f["inputs"] = serde_json::json!([named_input("waveform", &other)])), other.clone()),
        ("a policy", vary(&|f| f["policies"]["failure"]["ezsdr.DEVICE_LOST"] = serde_json::json!("stop")), bytes.to_vec()),
        ("an extension", vary(&|f| f["extensions"]["ext.session"]["n"] = serde_json::json!(2)), bytes.to_vec()),
    ]
}

/// The Spec the merge must produce for a fragment: the derived resource and output, and each member as stated.
fn expected_spec(fragment: &serde_json::Value) -> ExperimentSpec {
    ExperimentSpec::from_json(&serde_json::json!({
        "version": 1,
        "resources": { "radio": { "kind": "test.device" } },
        "outputs": [{ "id": "rec", "kind": "test.capture", "params": {}, "feed": { "port": { "component": "radio", "port": "rx" }, "policy": "drop_oldest", "capacity": 4 } }],
        "graph": fragment["graph"], "inputs": fragment["inputs"], "policies": fragment["policies"], "extensions": fragment["extensions"]
    }))
    .unwrap()
}

#[test]
fn rs_12_each_session_spec_member_enters_the_spec_and_its_hash() {
    let bytes = vec![0u8; 80];
    let hash_of = |fragment: &serde_json::Value, bytes: &[u8]| {
        let (manifest, _) = island_session(fragment, bytes);
        assert!(matches!(manifest.termination.reason, Termination::Stopped { .. }), "{:?}", manifest.termination.reason);
        manifest.spec.hash
    };
    let base = full_fragment(&bytes);
    let first = hash_of(&base, &bytes);
    assert_eq!(first, hash_of(&base, &bytes), "the same fragment hashes alike");
    assert_ne!(first.as_str(), GOLDEN_PLAIN_HASH);
    let changed: Vec<_> = member_variants(&bytes).into_iter().map(|(what, fragment, body)| (what, hash_of(&fragment, &body))).collect();
    for (what, hash) in &changed {
        assert_ne!(*hash, first, "changing only {what} changes the hash");
    }
    let mut all: Vec<_> = changed.iter().map(|(_, hash)| hash.clone()).chain([first]).collect();
    all.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    all.dedup();
    assert_eq!(all.len(), 6, "each member moves the hash its own way");
}

#[test]
fn rs_12_connect_hashes_the_session_spec_into_the_manifest() {
    let bytes = vec![0u8; 80];
    let base = full_fragment(&bytes);
    let (manifest, lines) = island_session(&base, &bytes);
    assert_eq!(manifest.run.kind, RunKind::Session);
    assert!(lines.iter().any(|line| line == "x:prepare:island_0:c1"), "the component is placed and prepared: {lines:?}");
    // For the base and for each member changed alone: the whole recorded body is the merged Spec, every member (the graph's link included), and its hash is the hash of that body.
    let every = std::iter::once(("the base fragment", base, bytes.clone())).chain(member_variants(&bytes));
    for (what, fragment, body) in every {
        let (manifest, _) = island_session(&fragment, &body);
        let expected = expected_spec(&fragment);
        assert_eq!(manifest.spec.body, serde_json::to_value(&expected).unwrap(), "{what}");
        assert_eq!(manifest.spec.hash, ContentHash::of(&expected).unwrap(), "{what}");
        assert_eq!(manifest.spec.body["graph"]["links"].as_array().map(Vec::len), Some(1), "{what}: the graph's link is in the recorded Spec");
    }
}

#[test]
fn sb_9_a_session_spec_member_outside_the_four_is_refused() {
    let with = |member: &str, value: serde_json::Value| {
        let mut fragment = serde_json::json!({ "version": 1 });
        fragment[member] = value;
        fragment
    };
    for member in ["resources", "schedule", "outputs", "requirements", "bogus", "environment", "placements"] {
        assert_eq!(parse_error(&with(member, serde_json::json!({}))), SpecError::UnknownField { path: member.to_owned() }, "{member}");
    }
    assert_eq!(parse_error(&serde_json::json!({ "graph": {} })), SpecError::UnknownField { path: "version".to_owned() }, "no version");
    assert!(matches!(parse_error(&serde_json::json!({ "version": 2 })), SpecError::UnsupportedVersion { found: 2, supported } if supported == [1]));
    let mut graph = c1_graph();
    graph["components"]["c1"]["island"] = serde_json::json!({ "node": 0, "local": 0 });
    assert!(matches!(parse_error(&with("graph", graph)), SpecError::Structural { reason } if reason.starts_with("SB-9: unknown field `island`")));
    let mut graph = c1_graph();
    graph["environment"] = serde_json::json!({});
    assert!(matches!(parse_error(&with("graph", graph)), SpecError::Structural { reason } if reason.starts_with("SB-9: unknown field `environment`")));
}

#[test]
fn sb_22a_a_graph_component_named_like_a_binding_fails_validate() {
    // The Island profile binds `radio` (a resource), `rec` (an output) and `exec` (an Island's executor); each name, given to the graph's component, collides.
    for name in ["radio", "rec", "exec"] {
        let mut graph = c1_graph();
        let mut component = graph["components"]["c1"].clone();
        component["id"] = serde_json::json!(name);
        graph = serde_json::json!({ "components": { name: component } });
        let mut profile = island_profile();
        profile["placements"]["islands"][0]["components"][0]["component"] = serde_json::json!(name);
        let probe = Probe::new();
        let manifest = session_manifest(&profile, &Default::default(), Some(&serde_json::json!({ "version": 1, "graph": graph })), island_assembly(&probe));
        assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Validate, .. }), "{name}: {:?}", manifest.termination.reason);
        let reason = failure(&manifest);
        assert!(reason.contains("SB-22a") && reason.contains(name), "{name}: {reason}");
    }
}

#[test]
fn ma_39_an_island_and_its_component_come_from_two_documents() {
    let fragment = serde_json::json!({ "version": 1, "graph": c1_graph() });
    let plan_failure = |profile: &serde_json::Value, fragment: Option<&serde_json::Value>, with_executor: bool| {
        let probe = Probe::new();
        let assembly = if with_executor { island_assembly(&probe) } else { output_assembly(&probe, None, None) };
        let manifest = session_manifest(profile, &Default::default(), fragment, assembly);
        (manifest.termination.reason.clone(), manifest)
    };
    // The Island in the profile, no session_spec: the graph has no component for it. The profile has no link placement for `c1`, so SB-25 does not come first.
    let (reason, _) = plan_failure(&island_profile(), None, true);
    assert!(matches!(&reason, Termination::Failed { stage: Stage::Plan, reason } if reason.contains("MA-39") && reason.contains("places unknown component c1")), "{reason:?}");
    // The component in the session_spec, no Island: an Executor bound and named by no Island is refused first (KC-4 / SB-22d), so the control drops the binding too.
    let mut profile = island_profile();
    profile["placements"]["islands"] = serde_json::json!([]);
    profile["bindings"].as_object_mut().unwrap().remove("exec");
    let (reason, _) = plan_failure(&profile, Some(&fragment), false);
    assert!(matches!(&reason, Termination::Failed { stage: Stage::Plan, reason } if reason.contains("MA-39: component c1 is placed 0 times, not exactly once")), "{reason:?}");
    // Kept as a named control: the `exec` binding left with no Island is the validate refusal, not MA-39.
    let mut profile = island_profile();
    profile["placements"]["islands"] = serde_json::json!([]);
    let (reason, _) = plan_failure(&profile, Some(&fragment), true);
    assert!(matches!(&reason, Termination::Failed { stage: Stage::Validate, .. }), "{reason:?}");
    // Both documents: the component is placed and the Run goes on.
    let (reason, manifest) = plan_failure(&island_profile(), Some(&fragment), true);
    assert!(matches!(reason, Termination::Stopped { .. }), "{:?}", manifest.termination.reason);
}

#[test]
fn sb_22c_a_coercion_policy_key_declares_its_vocabulary() {
    let test_one = serde_json::json!([{ "id": "test", "major": 1 }]);
    let vocabularies = |initial: &ezsdr_kernel::session::InitialRequests, coercion: serde_json::Value| {
        let probe = Probe::new();
        let manifest = session_manifest(&fed_profile(), initial, Some(&serde_json::json!({ "version": 1, "policies": { "coercion": coercion } })), output_assembly(&probe, None, None));
        manifest.spec.body["requirements"]["vocabularies"].clone()
    };
    assert_eq!(vocabularies(&Default::default(), serde_json::json!({ "test.count": "warn" })), test_one, "declared at its registered major");
    assert_eq!(vocabularies(&Default::default(), serde_json::json!({ "test.count": "warn", "test.grid": "accept" })), test_one, "two keys of one Vocabulary: once");
    assert_eq!(vocabularies(&initial_count(), serde_json::json!({ "test.grid": "accept" })), test_one, "an initial request and an override of one Vocabulary: one entry");
    assert_eq!(vocabularies(&Default::default(), serde_json::json!({ "nobody.key": "warn" })), serde_json::json!([]), "a key no Vocabulary owns declares nothing");
    let probe = Probe::new();
    let manifest =
        session_manifest(&fed_profile(), &Default::default(), Some(&serde_json::json!({ "version": 1, "policies": { "coercion": { "nobody.key": "warn" } } })), output_assembly(&probe, None, None));
    assert!(matches!(manifest.termination.reason, Termination::Failed { stage: Stage::Validate, .. }), "validate answers UnknownKey: {:?}", manifest.termination.reason);
    assert!(failure(&manifest).contains("no Vocabulary the Spec declares owns it"), "{}", failure(&manifest));
}

#[test]
fn sb_45_a_session_spec_reject_beats_the_session_default_warn() {
    // `test.grid` is coercible; a Session's default is `warn` (applied and recorded), and a `reject` in the session_spec overrides it (SB-19, SB-45).
    let grid = [(Ident::parse("radio").unwrap(), [(Key::parse("test.grid").unwrap(), Scalar::Num(ezsdr_kernel::spec::Finite::new(19.0).unwrap()))].into_iter().collect())].into_iter().collect();
    let run = |fragment: serde_json::Value| {
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2).with_grid(20.0)));
        connect_session_spec(&profile_one(), &grid, Some(&fragment), assembly).unwrap()
    };
    let warned = run(serde_json::json!({ "version": 1 }));
    assert!(matches!(warned.state(), RunState::Running {}), "{:?}", warned.state());
    let _ = warned.finish_checked();
    let rejected = run(serde_json::json!({ "version": 1, "policies": { "coercion": { "test.grid": "reject" } } }));
    assert!(matches!(rejected.state(), RunState::CleanedUp { termination: Termination::Failed { stage: Stage::Validate, .. } }), "{:?}", rejected.state());
    let _ = rejected.finish_checked();
}

#[test]
fn rs_26_a_session_spec_policy_is_in_the_spec_and_the_hash() {
    let probe = Probe::new();
    let hash = |fragment: serde_json::Value| session_manifest(&fed_profile(), &Default::default(), Some(&fragment), output_assembly(&probe, None, None));
    let stop = hash(serde_json::json!({ "version": 1, "policies": { "failure": { "ezsdr.DEVICE_LOST": "stop" } } }));
    assert_eq!(stop.spec.body["policies"]["failure"], serde_json::json!({ "ezsdr.DEVICE_LOST": "stop" }));
    let go_on = hash(serde_json::json!({ "version": 1, "policies": { "failure": { "ezsdr.DEVICE_LOST": "continue" } } }));
    assert_ne!(stop.spec.hash, go_on.spec.hash, "changing only the policy changes the hash");
    let unknown = hash(serde_json::json!({ "version": 1, "policies": { "failure": { "ezsdr.NO_SUCH_KIND": "stop" } } }));
    assert!(matches!(unknown.termination.reason, Termination::Failed { stage: Stage::Validate, .. }), "SB-18: {:?}", unknown.termination.reason);
}

#[test]
fn sb_20a_a_session_declares_its_inputs() {
    let bytes = vec![7u8; 80];
    let run = |inputs: Vec<ezsdr_kernel::manifest::InputRef>, supplied: Vec<Vec<u8>>| {
        let probe = Probe::new();
        let mut assembly = output_assembly(&probe, None, None);
        for body in supplied {
            assembly.inputs.insert(ContentHash::of_bytes(&body), body);
        }
        session_manifest(&fed_profile(), &Default::default(), Some(&serde_json::json!({ "version": 1, "inputs": inputs })), assembly)
    };
    let declared = named_input("waveform", &bytes);
    // Bytes for the declared input and for another body the Spec does not declare: only the declared one is the Run's.
    let manifest = run(vec![declared.clone()], vec![bytes.clone(), vec![9u8; 40]]);
    assert!(matches!(manifest.termination.reason, Termination::Stopped { .. }), "{:?}", manifest.termination.reason);
    assert_eq!(manifest.inputs, vec![declared.clone()]);
    let missing = run(vec![declared.clone()], vec![]);
    assert!(matches!(&missing.termination.reason, Termination::Failed { stage: Stage::Plan, reason } if reason.contains("KC-9: input 0: no bytes were supplied")), "{:?}", missing.termination.reason);
    let mut wrong_size = declared.clone();
    wrong_size.size_bytes = 40;
    let refused = run(vec![wrong_size], vec![bytes.clone()]);
    assert!(
        matches!(&refused.termination.reason, Termination::Failed { stage: Stage::Plan, reason } if reason.contains("size is 80, but the InputRef declares 40")),
        "{:?}",
        refused.termination.reason
    );
    let other = vec![8u8; 80];
    let doubled = run(vec![declared, named_input("waveform", &other)], vec![bytes, other]);
    assert!(matches!(&doubled.termination.reason, Termination::Failed { stage: Stage::Plan, reason } if reason.contains("another input is also called waveform")), "{:?}", doubled.termination.reason);
}

/// A Session whose Provider has a transmit stream `radio/tx`, declaring `inputs` and holding their bytes (T10).
/// `stale` is `(body, bytes)`: wrong `bytes` the assembly holds under the hash of a `body` the Spec does not declare.
fn tx_session(inputs: &[(&str, Vec<u8>)], stale: &[(&[u8], Vec<u8>)]) -> (ezsdr_kernel::coordinator::RunHandle, Probe) {
    let declared: Vec<_> = inputs.iter().map(|(id, bytes)| named_input(id, bytes)).collect();
    tx_session_declaring(&declared, inputs, stale)
}

fn tx_session_declaring(declared: &[ezsdr_kernel::manifest::InputRef], inputs: &[(&str, Vec<u8>)], stale: &[(&[u8], Vec<u8>)]) -> (ezsdr_kernel::coordinator::RunHandle, Probe) {
    let probe = Probe::new();
    let mut rig = rig(Pacing::FreeRunning);
    rig.assembly
        .providers
        .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/tx", 1, 1).registering_at_arm("radio/tx")));
    for (_, bytes) in inputs {
        rig.assembly.inputs.insert(ContentHash::of_bytes(bytes), bytes.clone());
    }
    for (body, wrong) in stale {
        rig.assembly.inputs.insert(ContentHash::of_bytes(body), wrong.clone());
    }
    let run = connect_session_spec(&profile_one(), &Default::default(), Some(&serde_json::json!({ "version": 1, "inputs": declared })), rig.assembly).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    (run, probe)
}

/// Submits `bytes` as a transmit and returns the id of the waveform reference the Provider was handed (read from its probe: the Action it took, not the Kernel's log).
fn transmit(run: &mut ezsdr_kernel::coordinator::RunHandle, probe: &Probe, bytes: &[u8]) -> String {
    let action = SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse("start_repeat").unwrap(), target: support::target("radio/tx"), at: None, params: BTreeMap::new() };
    let entry = run.submit(action, Some(bytes)).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "the transmit was not admitted: {entry:?}");
    probe.lines().iter().rev().find_map(|line| line.strip_prefix("waveform:p:")).expect("the Provider took the burst").to_owned()
}

#[test]
fn sb_20a_a_session_s_input_store_keeps_only_the_declared_bytes() {
    // The assembly holds 3 wrong bytes under the hash of a body the Spec does not declare; KC-9's `retain` drops them, so the later ingest of that body is the Provider's 80 bytes.
    let body = vec![4u8; 80];
    let (mut run, probe) = tx_session(&[("waveform", vec![2u8; 80])], &[(&body, vec![1, 2, 3])]);
    transmit(&mut run, &probe, &body);
    assert_eq!(probe.with_prefix("p:burst_input:"), vec!["p:burst_input:80".to_owned()], "an undeclared entry kept in the store would be read as 3 bytes");
    run.finish_checked();
}

#[test]
fn rs_44a_a_session_ingest_never_takes_a_declared_input_s_id() {
    let (a, b) = (vec![2u8; 80], vec![3u8; 80]);
    let (mut run, probe) = tx_session(&[("input_2", a.clone()), ("input_3", b)], &[]);
    let fresh = transmit(&mut run, &probe, &[4u8; 80]);
    assert_eq!(fresh, "input_4", "neither declared id, whatever the held count says: a one-skip allocator gives input_3");
    assert_eq!(transmit(&mut run, &probe, &a), "input_2", "bytes the Run already holds are its own reference");
    assert_eq!(transmit(&mut run, &probe, &[5u8; 80]), "input_5", "the next ingest skips the earlier ingest as well");
    let manifest = run.finish_checked();
    let ids: Vec<_> = manifest.inputs.iter().map(|input| input.id.as_str().to_owned()).collect();
    let mut unique = ids.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), ids.len(), "{ids:?}");
    assert_eq!(manifest.inputs.iter().find(|input| input.id.as_str() == "input_2").map(|input| input.hash.clone()), Some(ContentHash::of_bytes(&a)));
}

#[test]
fn rs_15_an_entry_names_the_waveform_that_came_with_it() {
    let (a, b, c) = ([4u8; 80], [5u8; 80], [6u8; 80]);
    let (mut run, probe) = tx_session(&[], &[]);
    for bytes in [&a, &b, &a] {
        transmit(&mut run, &probe, bytes);
    }
    let unknown = SessionAction::Vocabulary { ns: ns("test"), verb: Ident::parse("no_such_verb").unwrap(), target: support::target("radio/tx"), at: None, params: BTreeMap::new() };
    let refused = run.submit(unknown, Some(&c)).unwrap();
    let Outcome::Rejected { violations } = &refused.outcome else { panic!("an unknown verb is refused: {refused:?}") };
    assert_eq!(violations[0].check, ns("ezsdr.vocabulary"));
    run.submit(SessionAction::Stop { target: Some(support::target("radio/tx")) }, None).unwrap();
    let manifest = run.finish_checked();
    let hash = |bytes: &[u8]| Some(ContentHash::of_bytes(bytes));
    let logged: Vec<_> = manifest.action_log.iter().map(|entry| entry.waveform.clone()).collect();
    assert_eq!(logged, [hash(&a), hash(&b), hash(&a), hash(&c), None], "a repeated body is named each time, and so is a refused Action's");
    let inputs: Vec<_> = manifest.inputs.iter().map(|input| Some(input.hash.clone())).collect();
    assert_eq!(inputs, [hash(&a), hash(&b), hash(&c)], "each logged hash names one input");
    let stop = serde_json::to_value(&manifest.action_log[4]).unwrap();
    assert!(stop.get("waveform").is_none(), "no field without a waveform: {stop}");
}

#[test]
fn rs_44a_a_declared_id_hash_dedup_dropped_stays_reserved() {
    // One body under two ids: KC-9 keeps `foo` in the Run's inputs, and the sealed Spec still names it `input_1`.
    let a = vec![2u8; 80];
    let (mut run, probe) = tx_session(&[("foo", a.clone()), ("input_1", a.clone())], &[]);
    let fresh = transmit(&mut run, &probe, &[6u8; 80]);
    assert_ne!(fresh, "input_1", "the id the Spec gives A is still A's");
    assert_ne!(fresh, "foo");
    let manifest = run.finish_checked();
    let declared: Vec<_> = manifest.spec.body["inputs"].as_array().unwrap().iter().map(|input| (input["id"].as_str().unwrap().to_owned(), input["hash"].as_str().unwrap().to_owned())).collect();
    assert!(declared.contains(&("input_1".to_owned(), ContentHash::of_bytes(&a).to_string())), "{declared:?}");
    let ingested = manifest.inputs.iter().find(|input| input.id.as_str() == fresh).expect("the ingest is in the Manifest's inputs");
    assert_eq!(ingested.hash, ContentHash::of_bytes(&[6u8; 80]));
    assert!(manifest.inputs.iter().all(|input| input.id.as_str() != "input_1"), "dedup keeps one entry per hash");
}

#[test]
fn rs_12_connect_is_the_session_spec_entry_point_with_none() {
    let section = |manifest: &Manifest| {
        (
            manifest.spec.clone(),
            manifest.binding.clone(),
            serde_json::to_value(&manifest.prepare).unwrap(),
            manifest.events.counters.iter().map(|row| (row.source.clone(), row.kind.clone())).collect::<Vec<_>>(),
        )
    };
    let run_with = |entry_point: bool| {
        let probe = Probe::new();
        let assembly = output_assembly(&probe, None, None);
        let mut run = if entry_point { connect_session_spec(&fed_profile(), &initial_count(), None, assembly).unwrap() } else { connect(&fed_profile(), &initial_count(), assembly).unwrap() };
        let entry = run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse("test.gain").unwrap(), value: Value::num(1.0).unwrap(), at: None }, None).unwrap();
        assert_eq!(entry.seq, 0);
        assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{entry:?}");
        let id = run.id();
        let manifest = run.finish_checked();
        assert_eq!(manifest.run.kind, RunKind::Session);
        assert_eq!(manifest.action_log.len(), 1, "the client Action is logged");
        (id, manifest)
    };
    let ((id_a, a), (id_b, b)) = (run_with(false), run_with(true));
    assert_ne!(id_a, id_b, "two Runs");
    assert_eq!(section(&a), section(&b), "the named sections agree: spec, binding, prepare, counter kinds");
}

#[test]
fn rs_12_the_none_pair_with_a_placed_component_fails_alike() {
    // The Island is in the profile and the graph is nowhere: `connect` and the entry point's `None` fail the same way. The profile has no link placement for `c1`, so MA-39 is reached.
    let probe = Probe::new();
    let a = connect(&island_profile(), &Default::default(), island_assembly(&probe)).unwrap().finish_checked();
    let b = connect_session_spec(&island_profile(), &Default::default(), None, island_assembly(&probe)).unwrap().finish_checked();
    assert!(matches!(&a.termination.reason, Termination::Failed { stage: Stage::Plan, reason } if reason.contains("MA-39: island")), "{:?}", a.termination.reason);
    assert_eq!(a.termination.reason, b.termination.reason);
    assert_eq!((a.spec, a.binding), (b.spec, b.binding));
}

/// RS-25a, SB-3: each side's bindings resolve in its own registry.
#[test]
fn rs_25a_a_child_is_judged_by_what_its_own_registry_resolves() {
    use ezsdr_kernel::module_api::{Factories, ModuleRef, ModuleRegistry, Version};
    let registry = |versions: &[Version]| {
        let mut registry = ModuleRegistry::new();
        registry.register_vocabulary(support::test_vocabulary()).expect("fresh");
        for version in versions {
            let mut descriptor = support::test_provider_descriptor();
            descriptor.version = *version;
            registry.register(descriptor, Factories { provider: true, authority: true, ..Factories::default() }).expect("a Provider version");
        }
        registry
    };
    let mut unversioned = profile_one();
    unversioned["bindings"]["radio"]["module"].as_object_mut().unwrap().remove("version");
    let (old, new) = (Version::new(1, 0, 0), Version::new(2, 0, 0));
    let cases = [
        (profile_one(), vec![old], old, None),
        (unversioned.clone(), vec![new], new, Some("RS-25a: radio binds an instance its parent does not")),
        (unversioned.clone(), vec![old, new], old, Some("RS-25a: the child's profile: SB-22e: binding radio needs ezsdr.test.provider; more than one registered version satisfies it: 1.0.0, 2.0.0")),
    ];
    for (child_profile, registered, reported, refusal) in cases {
        let mut run = session_with_provider(Box::new(TestProvider::new("radio", 2)));
        let mut assembly = child_assembly();
        assembly.registry = registry(&registered);
        let module = ModuleRef { id: support::test_provider_descriptor().id, version: reported };
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(TestProvider::new("radio", 2).with_module(module)));
        let (entry, _) = run.run_child(&spec_one(), &child_profile, assembly, &mut drive_to(100)).unwrap();
        let _ = run.finish_checked();
        match (refusal, entry.outcome) {
            (None, Outcome::Admitted { .. }) => {}
            (Some(reason), Outcome::Rejected { violations }) => assert_eq!(violations[0].reason, reason),
            (_, outcome) => panic!("{outcome:?}"),
        }
    }
    // Different requirements that resolve to one version are one instance.
    let mut run = connect(&unversioned, &Default::default(), with_provider(rig(Pacing::FreeRunning).assembly, "radio", "radio")).expect("a Session");
    let (entry, _) = run.run_child(&spec_one(), &profile_one(), child_assembly(), &mut drive_to(100)).unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
    let _ = run.finish_checked();
}

/// KC-45, MA-19b: `components` holds what Executors reported, also before a later fragment failed, and nothing a document wrote.
#[test]
fn kc_45_components_are_what_was_reported() {
    let (spec, profile) = three_components();
    let run = |spec: &serde_json::Value, provider: TestProvider| {
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));
        assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &Probe::new())));
        start_spec_run(spec, &profile, assembly).expect("entry creates a Run").finish_checked()
    };
    let names = |manifest: &Manifest| manifest.components.keys().map(ToString::to_string).collect::<Vec<_>>();
    let later = run(&spec, TestProvider::new("radio", 2).failing_at(support::FailAt::Prepare));
    assert!(failure(&later).starts_with("KC-12: fragment radio"), "{}", failure(&later));
    assert_eq!(names(&later), ["c1", "c2", "c3"]);
    let mut never = spec.clone();
    never["resources"]["radio"]["requires"]["test.count"]["value"] = serde_json::json!(3);
    assert!(never["graph"]["components"]["c1"]["impl"]["hash"].is_string(), "the Spec writes a hash");
    assert_eq!(names(&run(&never, TestProvider::new("radio", 2))), Vec::<String>::new());
}

// ---------------------------------------------------------------- a refused update leaves the configuration (KC-27)

/// Refuses `id` through an exposed `ctx.events`, as its Module would.
fn refuse_through(slot: &support::SinkSlot, id: ActionId) {
    let (events, source) = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("prepared");
    let event = Event {
        source,
        time: TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0),
        severity: Severity::Info,
        kind: EventKind::parse("test.custom").unwrap(),
        payload: serde_json::json!({ "action": id.0 }),
    };
    events.emit_refusal(id, event).expect("test: a refusal is emitted");
}

/// A radio that can be asked for `test.gain` at connect.
fn gain_radio() -> TestProvider {
    let gain = |x| Scalar::Num(ezsdr_kernel::spec::Finite::new(x).unwrap());
    TestProvider::new("radio", 2).with_declared("test.gain", ezsdr_kernel::spec::CapabilityValue::Range { min: gain(0.0), max: gain(100.0) })
}

fn num(x: f64) -> Value {
    Value::num(x).unwrap()
}

fn radio_value(run: &ezsdr_kernel::coordinator::RunHandle, key: &str) -> Option<Value> {
    run.effective()[&Ident::parse("radio").unwrap()].get(&Key::parse(key).unwrap()).cloned()
}

fn set(run: &mut ezsdr_kernel::coordinator::RunHandle, key: &str, value: f64) -> Outcome {
    run.submit(SessionAction::SetParameter { target: support::target("radio"), key: Key::parse(key).unwrap(), value: num(value), at: None }, None).unwrap().outcome
}

fn update(key: &str, value: f64, class: UpdateClass) -> Action {
    Action::UpdateParameter { target: support::target("radio"), key: Key::parse(key).unwrap(), value: num(value), class, at: None }
}

fn gain_requested(gain: f64) -> ezsdr_kernel::session::InitialRequests {
    [(Ident::parse("radio").unwrap(), [(Key::parse("test.gain").unwrap(), Scalar::Num(ezsdr_kernel::spec::Finite::new(gain).unwrap()))].into_iter().collect())].into_iter().collect()
}

#[test]
fn kc_27_a_refused_update_leaves_the_configuration() {
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", gain_radio(), &probe).refusing(&[num(3.0)])));
    let mut run = connect(&profile_one(), &gain_requested(1.0), assembly).unwrap();
    assert_eq!(radio_value(&run, "test.gain"), Some(num(1.0)), "premise: v0");
    let outcome = set(&mut run, "test.gain", 3.0);
    assert!(matches!(outcome, Outcome::Admitted { .. }), "the Kernel admitted it: {outcome:?}");
    assert_eq!(radio_value(&run, "test.gain"), Some(num(1.0)));
    let _ = run.finish_checked();
}

#[test]
fn kc_27_a_refused_first_value_leaves_no_key() {
    let probe = Probe::new();
    let mut run = session_with_provider(Box::new(SteppedProvider::new("p", gain_radio(), &probe).refusing(&[num(3.0)])));
    assert_eq!(radio_value(&run, "test.gain"), None, "premise: no value");
    set(&mut run, "test.gain", 3.0);
    assert_eq!(radio_value(&run, "test.gain"), None);
    let _ = run.finish_checked();
}

#[test]
fn kc_27_two_updates_in_flight() {
    // A schedule books two updates of one key and one of another at T0, one batch.
    let entry = |key: &str, value: f64| {
        serde_json::json!({ "at": { "clock": "radio", "offset_ticks": 0 },
            "action": { "kind": "update_parameter", "target": serde_json::to_value(support::target("radio")).unwrap(), "key": key, "value": value } })
    };
    let cases: [(&[f64], f64); 4] = [(&[2.0], 3.0), (&[3.0], 2.0), (&[2.0, 3.0], 1.0), (&[], 3.0)];
    for (refused, want) in cases {
        let mut spec = spec_one();
        spec["resources"]["radio"]["requires"]["test.gain"] = serde_json::json!({ "kind": "eq", "value": 1.0 });
        spec["schedule"] = serde_json::json!([entry("test.gain", 2.0), entry("test.gain", 3.0), entry("test.grid", 4.0)]);
        let probe = Probe::new();
        let mut assembly = rig(Pacing::FreeRunning).assembly;
        assembly.registry = run_registry_classed();
        let refused: Vec<Value> = refused.iter().map(|x| num(*x)).collect();
        assembly
            .providers
            .insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", gain_radio(), &probe).declaring("radio/rx", 10, 1).registering_at_arm("radio/rx").refusing(&refused)));
        let run = start_spec_run(&spec, &profile_one(), assembly).expect("the fixture Run starts");
        assert_eq!((radio_value(&run, "test.gain"), radio_value(&run, "test.grid")), (Some(num(want)), Some(num(4.0))), "refused {refused:?}: {:?} {:?}", run.state(), probe.lines());
        let _ = run.finish_checked();
    }
}

/// A Session with a fed Sink and an Island on `exec`: a Module's updates reach a Provider that may hold one unfinished, which a Session's call would wait for.
fn held_session(probe: &Probe, provider: SteppedProvider, executor: ProbeExecutor, sink_slot: &support::SinkSlot, mut assembly: Assembly) -> ezsdr_kernel::coordinator::RunHandle {
    let mut sink = RecordingSink::new("rec", probe);
    sink.exposed = Some(sink_slot.clone());
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(sink));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(probe)));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(executor));
    connect_session_spec(&island_profile(), &gain_requested(1.0), Some(&serde_json::json!({ "version": 1, "graph": c1_graph() })), assembly).expect("the session_spec parses")
}

fn step_on(run: &mut ezsdr_kernel::coordinator::RunHandle, root: ClockDomainId, ticks: i64) {
    run.advance_to(TimePoint::new(root, ticks)).expect("advances");
}

/// The id the Executor's submission was given.
fn submitted_id(probe: &Probe) -> ActionId {
    ActionId(probe.lines().iter().find_map(|line| line.strip_prefix("x:submit:ok:").and_then(|n| n.parse().ok())).expect("the Module update was admitted"))
}

#[test]
fn kc_27_a_refusal_by_another_instance_changes_nothing() {
    let probe = Probe::new();
    let Rig { root, assembly, .. } = rig(Pacing::FreeRunning);
    let hold = gate();
    let slot: support::SinkSlot = Default::default();
    let provider = SteppedProvider::new("p", gain_radio(), &probe).holding(num(2.0), hold.clone());
    let executor = ProbeExecutor::new("x", &probe).submitting(update("test.gain", 2.0, UpdateClass::HardwareTimed));
    let mut run = held_session(&probe, provider, executor, &slot, assembly);
    step_on(&mut run, root, 10);
    assert_eq!(radio_value(&run, "test.gain"), Some(num(2.0)), "premise: the update is shown while the Provider holds it");
    refuse_through(&slot, submitted_id(&probe));
    assert_eq!(radio_value(&run, "test.gain"), Some(num(2.0)), "a Sink is not the update's target");
    // Left held: the update is never finished, stays shown, and the Run ends normally.
    step_on(&mut run, root, 20);
    assert!(run.events(0).iter().any(|event| event.kind.as_str() == "test.custom"), "its event is delivered all the same: {:?}", run.events(0));
    assert_eq!(radio_value(&run, "test.gain"), Some(num(2.0)));
    let manifest = run.finish_checked();
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
}

/// Refuses `test.gain` of 10 or more together with `test.grid` of 10 or more, and records the effective `test.gain` it was shown with each proposal.
struct Tie(ezsdr_kernel::spec::Namespace, Arc<Mutex<Vec<Option<Value>>>>);

impl ezsdr_kernel::binding::AdmissionCheck for Tie {
    fn section(&self) -> &ezsdr_kernel::spec::Namespace {
        &self.0
    }
    fn stages(&self) -> &[ezsdr_kernel::binding::CheckStage] {
        &[ezsdr_kernel::binding::CheckStage::Runtime]
    }
    fn check(
        &self,
        _section: &serde_json::Value,
        effective: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        _stage: ezsdr_kernel::binding::CheckStage,
    ) -> Vec<ezsdr_kernel::binding::Violation> {
        let of = |map: &BTreeMap<Ident, BTreeMap<Key, Value>>, key: &str| map.values().find_map(|values| values.get(&Key::parse(key).unwrap()).cloned());
        let large = |value: Option<Value>| matches!(value, Some(Value::Scalar(Scalar::Num(x))) if x.get() >= 10.0);
        let held = of(effective, "test.gain");
        self.1.lock().unwrap().push(held.clone());
        (of(proposed, "test.grid").is_some() && large(of(proposed, "test.grid")) && large(held))
            .then(|| ezsdr_kernel::binding::Violation { check: ns("test.tie"), key: None, requested: None, reason: "test.tie: gain and grid".to_owned() })
            .into_iter()
            .collect()
    }
}

type Seen = Arc<Mutex<Vec<Option<Value>>>>;

/// A Run's parts with `Tie` registered, its root and what `Tie` was shown.
fn tied() -> (ClockDomainId, Assembly, Seen) {
    let Rig { root, mut assembly, .. } = rig(Pacing::FreeRunning);
    let seen: Seen = Default::default();
    assembly.registry = run_registry_classed();
    assembly.checks.register(Arc::new(Tie(ns("test.tie"), seen.clone())));
    (root, assembly, seen)
}

#[test]
fn kc_27_a_later_check_judges_the_value_shown() {
    for refused in [true, false] {
        let (_, mut assembly, seen) = tied();
        let mut profile = profile_one();
        profile["environment"] = serde_json::json!({ "test.tie": {} });
        let probe = Probe::new();
        let provider = SteppedProvider::new("p", gain_radio(), &probe);
        assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(if refused { provider.refusing(&[num(12.0)]) } else { provider }));
        let mut run = connect(&profile, &gain_requested(1.0), assembly).unwrap();
        set(&mut run, "test.gain", 12.0);
        // Taken or refused, and nothing dispatched since.
        let outcome = set(&mut run, "test.grid", 12.0);
        assert_eq!(matches!(outcome, Outcome::Admitted { .. }), refused, "refused {refused}: {outcome:?}");
        assert_eq!(seen.lock().unwrap().last().unwrap(), &Some(num(if refused { 1.0 } else { 12.0 })), "what the check was offered");
        let _ = run.finish_checked();
    }
    // The same value sent by a Module is judged through another copy of the configuration.
    let (root, mut assembly, seen) = tied();
    let probe = Probe::new();
    let mut island = island_profile();
    island["environment"] = serde_json::json!({ "test.tie": {} });
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", gain_radio(), &probe)));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).submitting_at(100, update("test.grid", 12.0, UpdateClass::Cold))));
    let mut run = connect_session_spec(&island, &gain_requested(1.0), Some(&serde_json::json!({ "version": 1, "graph": c1_graph() })), assembly).unwrap();
    set(&mut run, "test.gain", 12.0);
    step_on(&mut run, root, 200);
    assert!(probe.lines().iter().any(|line| line.starts_with("x:submit:err:test.tie")), "{:?}", probe.lines());
    assert_eq!(seen.lock().unwrap().last().unwrap(), &Some(num(12.0)));
    let _ = run.finish_checked();
}

#[test]
fn kc_27_a_session_value_is_judged_with_an_update_in_flight() {
    let (root, mut assembly, seen) = tied();
    let probe = Probe::new();
    let hold = gate();
    let provider = SteppedProvider::new("p", gain_radio(), &probe).holding(num(12.0), hold.clone()).refusing(&[num(12.0)]);
    let executor = ProbeExecutor::new("x", &probe).submitting(update("test.gain", 12.0, UpdateClass::HardwareTimed));
    let mut island = island_profile();
    island["environment"] = serde_json::json!({ "test.tie": {} });
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(provider));
    assembly.sinks.insert(Ident::parse("rec").unwrap(), Box::new(RecordingSink::new("rec", &probe)));
    assembly.links.insert(mref("ezsdr.test.link"), Box::new(TestLinkModule::new(&probe)));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(executor));
    let mut run = connect_session_spec(&island, &gain_requested(1.0), Some(&serde_json::json!({ "version": 1, "graph": c1_graph() })), assembly).unwrap();
    step_on(&mut run, root, 10);
    // The Ceiling: judged with the value still in flight.
    let outcome = set(&mut run, "test.grid", 12.0);
    assert!(matches!(outcome, Outcome::Rejected { .. }), "{outcome:?}");
    assert_eq!(seen.lock().unwrap().last().unwrap(), &Some(num(12.0)));
    open(&hold);
    step_on(&mut run, root, 20);
    assert!(run.events(0).iter().any(|event| event.kind.as_str() == "test.custom"), "the refusal was made");
    let outcome = set(&mut run, "test.grid", 12.0);
    assert!(matches!(outcome, Outcome::Admitted { .. }), "{outcome:?}");
    assert_eq!(seen.lock().unwrap().last().unwrap(), &Some(num(1.0)));
    let _ = run.finish_checked();
}

#[test]
fn kc_25_a_refusal_cannot_precede_its_record() {
    let probe = Probe::new();
    let hook: Arc<Mutex<Option<start_probe::Probe>>> = Default::default();
    let found = hook.clone();
    let installed = start_probe::install(move |_, probe| *found.lock().unwrap() = Some(probe.clone()));
    let mut run = session_with_provider(Box::new(SteppedProvider::new("p", gain_radio(), &probe)));
    drop(installed);
    let held: Arc<Mutex<Vec<bool>>> = Default::default();
    let record = held.clone();
    hook.lock().unwrap().clone().expect("a start point was reached").on_update_pushed(move |held| record.lock().unwrap().push(held));
    set(&mut run, "test.gain", 3.0);
    assert_eq!(*held.lock().unwrap(), [true], "the configuration lock is held from the push to the record");
    let _ = run.finish_checked();
}

#[test]
fn kc_27_a_refusal_whose_event_is_cut_still_restores() {
    // A Module's id is not answerable (RS-34b), so at a bound of 1 the second refusal's event is omitted.
    let (spec, profile) = executor_docs();
    let mut spec = spec;
    spec["resources"]["radio"]["requires"]["test.gain"] = serde_json::json!({ "kind": "eq", "value": 1.0 });
    let profile = with_events_bound(profile, 1);
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", gain_radio(), &probe).refusing(&[num(2.0), num(3.0)])));
    assembly.executors.insert(
        Ident::parse("exec").unwrap(),
        Box::new(ProbeExecutor::new("x", &probe).submitting(update("test.gain", 2.0, UpdateClass::HardwareTimed)).then_submitting(update("test.gain", 3.0, UpdateClass::HardwareTimed))),
    );
    let run = start_spec_run(&spec, &profile, assembly).expect("the fixture Run starts");
    assert_eq!(radio_value(&run, "test.gain"), Some(num(1.0)), "{:?}", probe.lines());
    let manifest = run.finish_checked();
    let row = manifest.events.counters.iter().find(|row| row.kind.as_str() == "test.custom" && row.count == 2).expect("both refusals were counted");
    assert_eq!(row.omitted, 1, "premise: one body was cut; {row:?}");
}

#[test]
fn kc_17_the_schedules_actions_are_1_to_m_before_a_components() {
    // KC-17: the start batch takes the Run's first ids, one per timed entry, and no Module's Action is admitted before `Running`; the untimed `Stop` takes none
    // of them. A client can so tell the schedule's refusals from a component's by id alone (design/16 EA-16b).
    let (mut spec, profile) = executor_docs();
    let radio = serde_json::to_value(support::target("radio")).unwrap();
    spec["schedule"] = serde_json::json!([
        { "at": { "clock": "radio", "offset_ticks": 1_000_000_000_000i64 }, "action": { "kind": "stop", "target": null } },
        { "at": { "clock": "radio", "offset_ticks": 20 }, "action": { "kind": "update_parameter", "target": radio.clone(), "key": "test.gain", "value": 7.0 } },
        { "at": { "clock": "radio", "offset_ticks": 10 }, "action": { "kind": "update_parameter", "target": radio, "key": "test.gain", "value": 8.0 } }
    ]);
    let probe = Probe::new();
    let mut assembly = rig(Pacing::FreeRunning).assembly;
    assembly.registry = run_registry_classed();
    assembly.providers.insert(Ident::parse("radio").unwrap(), Box::new(SteppedProvider::new("p", TestProvider::new("radio", 2), &probe).declaring("radio/rx", 1, 1)));
    let slot: Arc<Mutex<Option<Arc<dyn ActionSubmitter>>>> = Arc::new(Mutex::new(None));
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(ProbeExecutor::new("x", &probe).sharing_submitter(slot.clone())));
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    let submitter = slot.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("the Executor was prepared");
    let id = submitter.submit(Action::Abort { message: "after".to_owned() }).expect("an Abort is accepted");
    assert_eq!(id, ActionId(3), "two timed entries took ids 1 and 2");
    let _ = run.finish_checked();
}
