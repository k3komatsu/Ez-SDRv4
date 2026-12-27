//! Spec 14's tests (design/14-native-executor.md §6): the Executor driven directly,
//! with the harness of `common` (a manual Time Authority, a queue, a recording submitter) and
//! its scripted `Reader` component.

mod common;

use std::sync::Arc;

use common::{Harness, ROOT, SCRIPT, island, link_end, log, reader, refusal, script_step};
use ezsdr_exec_native::{NativeExecutor, Out, descriptor, executor_descriptor};
use ezsdr_kernel::event::{Action, ComponentActionRefusedPayload, EventHandle, EventKind, EventSink, EventSource, Severity, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{IslandId, MemoryDomainId};
use ezsdr_kernel::module_api::{ComponentDescriptor, ExecutionClass, Executor, Factories, GeneratedWaveform, ModuleRegistry, StepOutcome, StopMode};
use ezsdr_kernel::run::{RunError, StopCause};
use ezsdr_kernel::spec::{Ident, Namespace};
use ezsdr_kernel::time::TimePoint;

fn id(name: &str) -> Ident {
    Ident::parse(name).unwrap()
}

fn at(ticks: i64) -> TimePoint {
    TimePoint::new(ROOT, ticks)
}

fn component(name: &str) -> ComponentDescriptor {
    common::component(name, Vec::new())
}

fn stop_action(target: &str) -> Action {
    let (resource, path) = target.split_once('/').unwrap_or((target, ""));
    Action::Stop { target: Some(Target::Resource { resource: id(resource), path: path.to_owned() }) }
}

fn prepared(h: &Harness, components: &[&str]) -> NativeExecutor {
    common::prepared(h, ExecutionClass::Simulation, components, &[])
}

// ------------------------------------------------------------ the tests

#[test]
fn nx_01_descriptor_registers() {
    let mut registry = ModuleRegistry::new();
    registry.register(descriptor(), Factories { executor: true, ..Factories::default() }).unwrap();
    let module = descriptor();
    assert_eq!(module.id.as_str(), "ezsdr.exec.native");
    assert_eq!(module.version.to_string(), "1.0.0");
    assert!(module.vocabularies.is_empty());
    assert_eq!(module.impl_hash, Some(ContentHash::of_bytes(b"ezsdr.exec.native 1.0.0")));
    let declared = executor_descriptor();
    assert_eq!(declared.module.id, module.id);
    assert_eq!(declared.module.version, module.version);
    assert_eq!(declared.kind.as_str(), "ezsdr.exec.native");
    assert_eq!(declared.memory_domains, vec![MemoryDomainId::local(0)]);
    assert_eq!(declared.impl_kinds, vec![Namespace::parse("ezsdr.impl.native").unwrap()]);
    assert!(declared.capabilities.is_empty());
    assert_eq!(NativeExecutor::new(Vec::new()).unwrap().descriptor(), &declared);
}

#[test]
fn nx_03_a_component_is_loaded_by_its_impl_identity() {
    let h = Harness::new();
    let refused = |descriptor: ComponentDescriptor| {
        let mut executor = NativeExecutor::new(vec![reader()]).unwrap();
        let error = executor.prepare(&island(0, &["c"]), h.ctx_links(0, ExecutionClass::Simulation, Vec::new(), &[descriptor])).unwrap_err();
        assert!(error.message.starts_with("NX-3: component c "), "{}", error.message);
        error.message
    };
    let mut unknown = component("c");
    unknown.implementation.id = "test.other".to_owned();
    assert!(refused(unknown).contains("test.other"));
    let mut wrong_hash = component("c");
    wrong_hash.implementation.hash = Some(ContentHash::of_bytes(b"test.scripted 2.0.0"));
    assert!(refused(wrong_hash).contains("hash"));
    let mut wrong_kind = component("c");
    wrong_kind.implementation.kind = Namespace::parse("ezsdr.impl.wasm").unwrap();
    assert!(refused(wrong_kind).contains("ezsdr.impl.wasm"));
    assert!(log().is_empty(), "nothing is built for a refused identity: {:?}", log());

    let duplicate = NativeExecutor::new(vec![reader(), reader()]).err().expect("two implementations with one id");
    assert!(duplicate.message.starts_with("NX-3: two implementations"), "{}", duplicate.message);

    let _ = prepared(&h, &["c"]);
    assert_eq!(log(), vec!["prepare:c:links=c.rx:source=island 100"]);

    // An absent hash loads the Executor's own, which the report states.
    let h = Harness::new();
    let mut unhashed = component("c");
    let own = unhashed.implementation.hash.take().expect("the helper writes one");
    let report = NativeExecutor::new(vec![reader()]).unwrap().prepare(&island(0, &["c"]), h.ctx_links(0, ExecutionClass::Simulation, Vec::new(), &[unhashed])).expect("loads");
    assert_eq!(report.components.into_iter().map(|(id, hash)| (id.to_string(), hash)).collect::<Vec<_>>(), [("c".to_owned(), own)]);
    log();

    // NX-3: the components loaded before a refused one are kept, so `stop` and
    // `cleanup` reach them (NX-4, MA-7).
    let h = Harness::new();
    let mut executor = NativeExecutor::new(vec![reader()]).unwrap();
    let mut unknown_d = component("d");
    unknown_d.implementation.id = "test.other".to_owned();
    let error = executor.prepare(&island(0, &["c", "d"]), h.ctx_links(0, ExecutionClass::Simulation, Vec::new(), &[component("c"), unknown_d])).unwrap_err();
    assert!(error.message.starts_with("NX-3: component d "), "{}", error.message);
    executor.stop(StopMode::Orderly).expect("the kept component stops");
    executor.cleanup();
    assert_eq!(log(), vec!["prepare:c:links=:source=island 100", "stop:c:Orderly", "cleanup:c",]);
}

#[test]
fn nx_04_prepare_cases() {
    let h = Harness::new();
    let mut executor = NativeExecutor::new(vec![reader()]).unwrap();
    // The classes it accepts and refuses are budget.rs's (NX-4).
    let foreign = executor.prepare(&island(0, &["a"]), h.ctx_links(0, ExecutionClass::Simulation, vec![link_end("z")], &[component("a")])).unwrap_err();
    assert!(foreign.message.contains("z, which is not in this Island"), "{}", foreign.message);
    assert!(log().is_empty());

    // Two Islands on one Executor: each component sees only its own link ends and its
    // own Island's source; the Kernel files each report under the Island it invoked.
    let mut executor = NativeExecutor::new(vec![reader()]).unwrap();
    let first = executor.prepare(&island(3, &["a", "b"]), h.ctx_links(3, ExecutionClass::Simulation, vec![link_end("a"), link_end("b"), link_end("b")], &[component("a"), component("b")])).unwrap();
    executor.prepare(&island(4, &["c"]), h.ctx_links(4, ExecutionClass::Simulation, vec![link_end("c")], &[component("c")])).unwrap();
    assert!(first.effective.is_empty() && first.coercions.is_empty() && first.warnings.is_empty());
    assert_eq!(log(), vec!["prepare:a:links=a.rx:source=island 103", "prepare:b:links=b.rx,b.rx:source=island 103", "prepare:c:links=c.rx:source=island 104",]);

    let twice = executor.prepare(&island(5, &["a"]), h.ctx_links(5, ExecutionClass::Simulation, Vec::new(), &[component("a")])).unwrap_err();
    assert!(twice.message.contains("component a is placed twice"), "{}", twice.message);

    // A component whose `prepare` fails fails the Island's, and is still cleaned up
    // (MA-7: every instance that reached `prepare`).
    let h = Harness::new();
    SCRIPT.with(|s| s.borrow_mut().failing_prepare.push("f".to_owned()));
    let mut executor = NativeExecutor::new(vec![reader()]).unwrap();
    let failed = executor.prepare(&island(0, &["f"]), h.ctx_links(0, ExecutionClass::Simulation, Vec::new(), &[component("f")])).unwrap_err();
    assert_eq!(failed.message, "test: f fails its prepare");
    executor.cleanup();
    assert_eq!(log(), vec!["prepare:f:links=:source=island 100", "cleanup:f"]);
}

#[test]
fn nx_05_components_step_in_id_order_and_their_actions_follow_each_step() {
    let h = Harness::new();
    // `b` first in the Island and in the scripts; `a` still steps first.
    let mut executor = prepared(&h, &["b", "a"]);
    script_step("a", vec![stop_action("radio_a/tx")], false);
    script_step("b", vec![stop_action("radio_b/tx")], false);
    let first = executor.step(at(10)).unwrap();
    assert!(first.progressed, "a pushed Action alone is progress (MA-20)");
    let steps: Vec<_> = log().into_iter().filter(|l| l.starts_with("step:") || l.starts_with("submit:")).collect();
    assert_eq!(steps, vec!["step:a@10", "submit:resource radio_a/tx", "step:b@10", "submit:resource radio_b/tx"]);

    let second = executor.step(at(20)).unwrap();
    assert!(!second.progressed, "nothing consumed, nothing pushed");
    script_step("a", Vec::new(), true);
    assert!(executor.step(at(30)).unwrap().progressed, "a component's own progress is reported");
}

fn update_action(target: &str) -> Action {
    common::update(target, "x", 1, ezsdr_kernel::module_api::UpdateClass::AtomicRealtime, None)
}

#[test]
fn nx_06_a_refusal_is_dropped_counted_and_reported() {
    let h = Harness::with_rows(&[(0, "a")]);
    let mut executor = prepared(&h, &["a"]);
    // One refusal per check the Run answers a component with, a mix, and a refusal that names no check: each Action is dropped, the step is Ok, and exactly one event reports it.
    let waveform = GeneratedWaveform::new(vec![0_u8; 8]);
    let burst = generated_burst("t/G", &waveform);
    let cases: Vec<(Action, Vec<ezsdr_kernel::binding::Violation>, u8, &str)> = vec![
        (stop_action("nowhere"), vec![refusal("ezsdr.target", "KC-23: nowhere names no resource")], 5, "ezsdr.target"),
        (update_action("a"), vec![refusal("ezsdr.input", "RS-44a: not an input")], 2, "ezsdr.input"),
        (burst.clone(), vec![refusal("ezsdr.generated", "RS-44b: the in-flight bound")], 0, "ezsdr.generated"),
        (stop_action("radio/tx"), vec![refusal("ezsdr.update_class", "RS-52")], 5, "ezsdr.update_class"),
        (stop_action("radio/tx"), vec![refusal("ezsdr.dispatch", "RS-6: dispatch is frozen")], 5, "ezsdr.dispatch"),
        (update_action("a"), vec![refusal("ezsdr.run_state", "RS-18: not running")], 2, "ezsdr.run_state"),
        (stop_action("radio/tx"), vec![refusal("ezsdr.dispatch", "RS-6: dispatch is frozen"), refusal("ezsdr.input", "RS-44a: not an input")], 5, "ezsdr.dispatch"),
        (stop_action("radio/tx"), Vec::new(), 5, ""),
    ];
    for (i, (action, violations, _, _)) in cases.iter().enumerate() {
        h.answer(Err(violations.clone()));
        // The `ezsdr.generated` case goes through `push_generated`, as a component pushes bytes.
        let generated = (*action == burst).then(|| waveform.clone());
        common::script_mixed_step("a", vec![(action.clone(), generated)]);
        let outcome = executor.step(at(10 * (i as i64 + 1))).unwrap_or_else(|e| panic!("case {i}: {}", e.message));
        assert!(outcome.progressed, "case {i}: a pushed Action is progress, refused or not (NX-5)");
    }
    let events = h.refusals();
    assert_eq!(events.len(), cases.len(), "one event per refused Action: {events:?}");
    for (i, (event, (_, violations, code, check))) in events.iter().zip(&cases).enumerate() {
        assert_eq!(event.source, EventSource::Component { island: IslandId::local(100), component: id("a") }, "case {i}: the component's own source, not the Island's");
        assert_eq!((event.time, event.severity), (at(10 * (i as i64 + 1)), Severity::Warning), "case {i}: stamped with the step's `until`");
        let payload = ComponentActionRefusedPayload::from_payload(&event.payload).unwrap();
        assert_eq!((payload.action, payload.violations as usize, payload.check.as_str()), (*code, violations.len(), *check), "case {i}");
    }
    assert_eq!(h.refused_count(0, "a"), Some(cases.len() as u64), "counted on the component's own row");
}

/// A `TxBurst` of `waveform`'s bytes on the resource `target`, as a component builds one for `push_generated`.
fn generated_burst(target: &str, waveform: &GeneratedWaveform) -> Action {
    let (resource, path) = target.split_once('/').unwrap_or((target, ""));
    Action::TxBurst {
        target: Target::Resource { resource: id(resource), path: path.to_owned() },
        waveform: waveform.reference(),
        repeat: false,
        at: common::dl(at(1_000)),
        requested_at: None,
        late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
        metadata: Default::default(),
    }
}

fn submissions() -> Vec<String> {
    log().into_iter().filter(|l| l.starts_with("submit")).collect()
}

#[test]
fn nx_06_pushes_are_submitted_after_the_turn_in_push_order_through_the_right_entry() {
    // `on_timer` pushes [push(A), push_generated(B, w1), push(C)] and the same turn's `step` [push_generated(D, w1), push(E)]: the whole turn runs first, then the five are submitted in push order, a plain one
    // through `submit` and a generated one through `submit_generated` with the waveform it was pushed with.
    let h = Harness::new();
    let mut executor = prepared(&h, &["a"]);
    let w1 = GeneratedWaveform::new(vec![1_u8; 16]);
    h.actions.push(common::set_timer("a", at(250), 1));
    executor.step(at(100)).unwrap();
    common::script_mixed_timer("a", vec![(stop_action("t/A"), None), (generated_burst("t/B", &w1), Some(w1.clone())), (stop_action("t/C"), None)]);
    common::script_mixed_step("a", vec![(generated_burst("t/D", &w1), Some(w1.clone())), (stop_action("t/E"), None)]);
    h.time.advance_to(at(250)).unwrap();
    executor.step(at(250)).unwrap();
    let turn: Vec<_> = log().into_iter().filter(|l| l.starts_with("on_timer") || l.starts_with("step:a@250") || l.starts_with("submit")).collect();
    assert_eq!(
        turn,
        ["on_timer:a:1", "step:a@250", "submit:resource t/A", "submit_generated:resource t/B", "submit:resource t/C", "submit_generated:resource t/D", "submit:resource t/E"],
        "the turn first, then the pushes in order, each through its own entry"
    );
    let received = h.out.generated.lock().unwrap();
    assert_eq!(received.len(), 2);
    assert!(received.iter().all(|w| w.ptr_eq(&w1)), "the waveform arrives as the very one that was pushed");
    // `Out` behaves as the `Vec<Action>` it replaced: len, is_empty, iter, extend.
    let mut out = Out::new();
    assert!(out.is_empty());
    out.extend([stop_action("t/F")]);
    out.push(stop_action("t/G"));
    out.push_generated(generated_burst("t/H", &w1), &w1);
    assert_eq!((out.len(), out.is_empty()), (3, false));
    assert_eq!(out.iter().map(|a| a.target().unwrap().to_string()).collect::<Vec<_>>(), ["resource t/F", "resource t/G", "resource t/H"]);
}

#[test]
fn nx_06_a_refused_generated_burst_is_reported_on_the_components_row_and_the_turn_goes_on() {
    let h = Harness::with_rows(&[(0, "a")]);
    let mut executor = prepared(&h, &["a"]);
    let w = GeneratedWaveform::new(vec![0_u8; 8]);
    h.answer(Err(vec![refusal("ezsdr.generated", "RS-44b: the in-flight bound")]));
    common::script_mixed_step("a", vec![(generated_burst("t/B", &w), Some(w.clone())), (stop_action("t/C"), None)]);
    let outcome = executor.step(at(10)).unwrap();
    assert!(outcome.progressed);
    assert_eq!(submissions(), ["submit_generated:resource t/B", "submit:resource t/C"], "the next push of the turn is still submitted");
    let events = h.refusals();
    assert_eq!(events.len(), 1, "{events:?}");
    let payload = ComponentActionRefusedPayload::from_payload(&events[0].payload).unwrap();
    assert_eq!((payload.action, payload.check.as_str()), (ComponentActionRefusedPayload::action_code(&generated_burst("t/B", &w)), "ezsdr.generated"));
    assert_eq!(h.refused_count(0, "a"), Some(1));
}

#[test]
fn nx_06_the_rest_of_the_turn_and_the_next_components_still_run() {
    let h = Harness::with_rows(&[(0, "a"), (0, "b")]);
    let mut executor = prepared(&h, &["a", "b"]);
    for answer in [Err(vec![refusal("ezsdr.input", "no")]), Ok(ezsdr_kernel::event::ActionId(1)), Err(vec![refusal("ezsdr.input", "no")]), Ok(ezsdr_kernel::event::ActionId(1))] {
        h.answer(answer);
    }
    script_step("a", vec![stop_action("t/a1"), stop_action("t/a2"), stop_action("t/a3")], false);
    script_step("b", vec![stop_action("t/b1")], false);
    executor.step(at(10)).unwrap();
    let submitted: Vec<_> = log().into_iter().filter(|l| l.starts_with("submit:")).collect();
    assert_eq!(submitted, vec!["submit:resource t/a1", "submit:resource t/a2", "submit:resource t/a3", "submit:resource t/b1"], "a refusal ends neither the turn nor the step");
    assert!(log().iter().any(|l| l == "step:b@10"), "b's turn ran");
    assert_eq!((h.refused_count(0, "a"), h.refused_count(0, "b")), (Some(2), Some(0)));
    assert_eq!(h.refusals().len(), 2, "a1 and a3 only");
}

#[test]
fn nx_06_an_emit_the_sink_refuses_fails_the_step_with_internal() {
    let h = Harness::with_rows(&[(0, "a")]);
    let mut executor = NativeExecutor::new(vec![reader()]).unwrap();
    let mut ctx = h.ctx(0, ExecutionClass::Simulation, &[component("a")]);
    ctx.events = Arc::new(RefusingSink(ctx.events.clone()));
    executor.prepare(&island(0, &["a"]), ctx).unwrap();
    // An accepted Action reports nothing, so the sink is not asked.
    script_step("a", vec![stop_action("radio/tx")], false);
    executor.step(at(10)).unwrap();
    // A refusal the sink cannot take is the Executor's own fault, not the Run's answer (KC-30).
    h.answer(Err(vec![refusal("ezsdr.input", "no")]));
    script_step("a", vec![stop_action("radio/tx")], false);
    let error = executor.step(at(20)).unwrap_err();
    assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::Internal);
    assert!(error.message.starts_with("NX-6:") && error.message.contains("component a"), "{}", error.message);
}

/// Resolves a handle, and refuses every hot-path emission as a view that lost its collector would.
struct RefusingSink(Arc<dyn EventSink>);

impl EventSink for RefusingSink {
    fn resolve(&self, source: &EventSource, kind: &EventKind) -> Result<EventHandle, RunError> {
        self.0.resolve(source, kind)
    }
    fn emit(&self, _handle: EventHandle, _time: TimePoint, _severity: Severity, _payload: &[u8]) -> Result<(), RunError> {
        Err(RunError::ForeignEventHandle)
    }
    fn emit_control(&self, event: ezsdr_kernel::event::Event) -> Result<(), RunError> {
        self.0.emit_control(event)
    }
    fn emit_answer(&self, action: ezsdr_kernel::event::ActionId, event: ezsdr_kernel::event::Event) -> Result<(), RunError> {
        self.0.emit_answer(action, event)
    }

    fn emit_refusal(&self, action: ezsdr_kernel::event::ActionId, event: ezsdr_kernel::event::Event) -> Result<(), RunError> {
        self.0.emit_refusal(action, event)
    }
}

#[test]
fn nx_06_a_prepare_without_an_island_source_is_refused() {
    let h = Harness::with_rows(&[(0, "a")]);
    let mut ctx = h.ctx(0, ExecutionClass::Simulation, &[component("a")]);
    ctx.source = EventSource::Kernel {};
    let refused = NativeExecutor::new(vec![reader()]).unwrap().prepare(&island(0, &["a"]), ctx).unwrap_err();
    assert_eq!(refused.kind, ezsdr_kernel::module_api::ModuleErrorKind::Rejected);
    assert!(refused.message.starts_with("NX-6:") && refused.message.contains("component a"), "{}", refused.message);
    // An Island's source prepares, and each component has its own row to report on (RS-33): a refusal of `b` is not counted on `a`'s.
    let h = Harness::with_rows(&[(0, "a"), (0, "b")]);
    let mut executor = prepared(&h, &["a", "b"]);
    h.answer(Err(vec![refusal("ezsdr.input", "no")]));
    script_step("b", vec![stop_action("radio/tx")], false);
    executor.step(at(10)).unwrap();
    assert_eq!((h.refused_count(0, "a"), h.refused_count(0, "b")), (Some(0), Some(1)));
}

#[test]
fn nx_05_a_refused_action_is_progress_as_an_admitted_one_is() {
    let h = Harness::with_rows(&[(0, "a")]);
    let mut executor = prepared(&h, &["a"]);
    h.answer(Err(vec![refusal("ezsdr.input", "no")]));
    script_step("a", vec![stop_action("radio/tx")], false);
    assert!(executor.step(at(10)).unwrap().progressed, "a refused push");
    script_step("a", vec![stop_action("radio/tx")], false);
    assert!(executor.step(at(20)).unwrap().progressed, "an admitted push");
    assert!(!executor.step(at(30)).unwrap().progressed, "no push");
}

#[test]
fn nx_06_one_executor_on_two_islands_emits_through_each_islands_own_view() {
    let h = Harness::with_rows(&[(0, "a"), (1, "b")]);
    let mut executor = NativeExecutor::new(vec![reader()]).unwrap();
    for (local, name) in [(0, "a"), (1, "b")] {
        executor.prepare(&island(local, &[name]), h.ctx(local, ExecutionClass::Simulation, &[component(name)])).unwrap();
    }
    h.answer(Err(vec![refusal("ezsdr.input", "no")]));
    h.answer(Err(vec![refusal("ezsdr.target", "no")]));
    script_step("a", vec![stop_action("radio/tx")], false);
    script_step("b", vec![stop_action("radio/tx")], false);
    executor.step(at(10)).expect("each refusal goes out through the view of the Island that prepared its component");
    let sources: Vec<_> = h.refusals().into_iter().map(|e| e.source).collect();
    assert_eq!(sources, vec![EventSource::Component { island: IslandId::local(100), component: id("a") }, EventSource::Component { island: IslandId::local(101), component: id("b") }]);
    assert_eq!((h.refused_count(0, "a"), h.refused_count(1, "b")), (Some(1), Some(1)));
}

#[test]
fn nx_08_stop_reaches_every_component_and_cleanup_is_idempotent() {
    let h = Harness::new();
    let mut executor = prepared(&h, &["a", "b"]);
    SCRIPT.with(|s| s.borrow_mut().failing_stop.push("a".to_owned()));
    let error = executor.stop(StopMode::Orderly).unwrap_err();
    assert_eq!(error.message, "test: a fails its stop");
    assert_eq!((Arc::strong_count(&h.out), Arc::strong_count(&h.actions)), (2, 2), "the Executor keeps both queues");
    executor.cleanup();
    executor.cleanup();
    // Every kept handle is dropped (MA-5a, MA-7): the queues are the harness's alone, and an
    // Action that arrives now reaches nothing (Review F, P2-7).
    assert_eq!((Arc::strong_count(&h.out), Arc::strong_count(&h.actions)), (1, 1));
    h.actions.push(stop_action("a"));
    assert!(executor.step(at(10)).unwrap() == StepOutcome { progressed: false });
    let ending: Vec<_> = log().into_iter().filter(|l| !l.starts_with("prepare:")).collect();
    assert_eq!(ending, vec!["stop:a:Orderly", "stop:b:Orderly", "cleanup:a", "cleanup:b"]);
    let _ = StopCause::Client {};
}
