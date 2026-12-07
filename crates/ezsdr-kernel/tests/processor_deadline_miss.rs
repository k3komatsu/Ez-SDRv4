//! Phase 10 stage B's pure decisions: the `PROCESSOR_DEADLINE_MISS` payload (RS-32), the `component` event source and which view admits it (RS-31, RS-32), and which execution
//! classes are device-paced (KC-2). No Run, no thread, no clock.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ezsdr_kernel::event::{Event, EventCollector, EventKind, EventSource, ProcessorDeadlineMissHotPayload, ProcessorDeadlineMissPayload, Severity};
use ezsdr_kernel::id::{ClockDomainId, IslandId, ResourceId};
use ezsdr_kernel::module_api::ExecutionClass;
use ezsdr_kernel::policy::EventKindRegistry;
use ezsdr_kernel::run::RunError;
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::time::TimePoint;

fn ident(name: &str) -> Ident {
    Ident::parse(name).unwrap()
}

fn miss() -> EventKind {
    EventKind::parse(EventKind::PROCESSOR_DEADLINE_MISS).unwrap()
}

fn component(island: u32, name: &str) -> EventSource {
    EventSource::Component { island: IslandId::local(island), component: ident(name) }
}

fn at() -> TimePoint {
    TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)
}

// ---------------------------------------------------------------- the payload

#[test]
fn rs_32_the_deadline_miss_payload_is_sixteen_bytes_budget_first() {
    let payload = ProcessorDeadlineMissPayload { budget_ns: 0x0102_0304_0506_0708, elapsed_ns: 0x1112_1314_1516_1718 };
    let hot = payload.to_hot();
    assert_eq!(hot.len(), 16);
    assert!(hot.len() <= ezsdr_kernel::event::HOT_PAYLOAD_BYTES, "RS-32's inline limit");
    assert_eq!(&hot[..8], &payload.budget_ns.to_le_bytes(), "the budget first");
    assert_eq!(&hot[8..], &payload.elapsed_ns.to_le_bytes(), "then the elapsed time");
    assert_eq!(ProcessorDeadlineMissPayload::from_hot(&hot), Ok(payload));
    assert!(ProcessorDeadlineMissPayload::from_hot(&hot[..15]).is_err(), "15 bytes are refused");
    assert!(ProcessorDeadlineMissPayload::from_hot(&[hot.as_slice(), &[0]].concat()).is_err(), "17 bytes are refused");
    // The array the drain makes of a hot record, and the object a control-path event carries.
    let array = serde_json::Value::Array(hot.iter().map(|b| serde_json::Value::from(*b)).collect());
    assert_eq!(ProcessorDeadlineMissPayload::from_payload(&array), Ok(payload));
    // The array is the committed hot-form schema's shape: sixteen bytes, nothing else.
    assert_eq!(serde_json::from_value::<ProcessorDeadlineMissHotPayload>(array.clone()).unwrap().0, hot);
    assert!(serde_json::from_value::<ProcessorDeadlineMissHotPayload>(serde_json::json!([0, 1, 2])).is_err());
    assert_eq!(ProcessorDeadlineMissPayload::from_payload(&serde_json::to_value(payload).unwrap()), Ok(payload));
    assert!(ProcessorDeadlineMissPayload::from_payload(&serde_json::json!([256])).is_err(), "a value above 255 is no byte");
    assert!(ProcessorDeadlineMissPayload::from_payload(&serde_json::json!("x")).is_err());
}

// ---------------------------------------------------------------- the classes

#[test]
fn ma_41_execution_class_device_paced_table() {
    assert!(!ExecutionClass::Simulation.device_paced());
    assert!(!ExecutionClass::RealtimeEmulation.device_paced());
    assert!(ExecutionClass::HardwareInLoop.device_paced());
    assert!(ExecutionClass::Hardware.device_paced());
}

// ---------------------------------------------------------------- the source and its admission

fn collector() -> Arc<EventCollector> {
    let kinds = EventKindRegistry::with_kernel_kinds();
    let policy = kinds.compile(&BTreeMap::new()).unwrap();
    let pairs = [(component(0, "a"), miss()), (component(1, "a"), miss()), (component(0, "b"), miss())];
    Arc::new(EventCollector::new(&pairs, &[miss()], 16, &policy))
}

fn event(source: EventSource) -> Event {
    Event { source, time: at(), severity: Severity::Warning, kind: miss(), payload: serde_json::json!({}) }
}

fn refused(result: Result<(), RunError>, root: EventSource, source: EventSource) {
    assert_eq!(result, Err(RunError::EventSourceOutsideRoot { root, source }));
}

#[test]
fn rs_32_an_island_view_admits_only_its_own_placed_components() {
    let island = IslandId::local(0);
    let root = EventSource::Island { island };
    let view = collector().view_of_island(island, BTreeSet::from([ident("a")]));
    // The placed component: every path admits it.
    assert!(view.resolve(&component(0, "a"), &miss()).is_ok());
    assert_eq!(view.emit_control(event(component(0, "a"))), Ok(()));
    assert_eq!(view.emit_answer(ezsdr_kernel::event::ActionId(1), event(component(0, "a"))), Ok(()));
    // The Island itself is still its root.
    assert_eq!(view.emit_control(event(root.clone())), Ok(()));
    // Another Island's component of the same name, and a component this Island does not place.
    for source in [component(1, "a"), component(0, "b")] {
        refused(view.resolve(&source, &miss()).map(|_| ()), root.clone(), source.clone());
        refused(view.emit_control(event(source.clone())), root.clone(), source.clone());
        refused(view.emit_answer(ezsdr_kernel::event::ActionId(1), event(source.clone())), root.clone(), source);
    }
    // The Island's root still refuses what it did before.
    let node = EventSource::Node { node: ResourceId::parse("radio").unwrap() };
    refused(view.resolve(&node, &miss()).map(|_| ()), root.clone(), node);
    refused(view.resolve(&EventSource::Kernel {}, &miss()).map(|_| ()), root, EventSource::Kernel {});
}

#[test]
fn rs_32_only_an_island_view_has_a_component_to_admit() {
    let c = collector();
    // `view(Island)` has no member set, so it admits no component; neither does a view of another role.
    let island = EventSource::Island { island: IslandId::local(0) };
    refused(c.view(island.clone()).resolve(&component(0, "a"), &miss()).map(|_| ()), island.clone(), component(0, "a"));
    assert!(c.view(island.clone()).resolve(&island, &miss()).is_ok(), "the Island is its own root all the same");
    for root in [EventSource::Node { node: ResourceId::parse("radio").unwrap() }, EventSource::Output { output: ident("rec") }, EventSource::Kernel {}] {
        refused(c.view(root.clone()).resolve(&component(0, "a"), &miss()).map(|_| ()), root.clone(), component(0, "a"));
        refused(c.view(root.clone()).emit_control(event(component(0, "a"))), root, component(0, "a"));
    }
    // And an Island view refuses another role's source (a Sink's output).
    let view = c.view_of_island(IslandId::local(0), BTreeSet::from([ident("a")]));
    let output = EventSource::Output { output: ident("a") };
    refused(view.resolve(&output, &miss()).map(|_| ()), island, output);
}

#[test]
fn rs_31_a_component_source_serialises_tagged_and_refuses_unknown_fields() {
    let source = component(2, "c1");
    let json = serde_json::to_value(&source).unwrap();
    assert_eq!(json, serde_json::json!({ "kind": "component", "island": { "node": 0, "local": 2 }, "component": "c1" }));
    assert_eq!(serde_json::from_value::<EventSource>(json.clone()).unwrap(), source);
    let mut extra = json;
    extra["extra"] = serde_json::json!(1);
    assert!(serde_json::from_value::<EventSource>(extra).is_err());
    assert_eq!(source.to_string(), "component c1 of island 2");
}
