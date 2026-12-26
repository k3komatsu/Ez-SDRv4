//! Phase 10 stage C′'s pure decision: the `COMPONENT_ACTION_REFUSED` payload (RS-32c, NX-6). No Run, no thread, no clock.

use std::collections::BTreeMap;

use ezsdr_kernel::binding::Violation;
use ezsdr_kernel::event::{Action, ComponentActionRefusedHotPayload, ComponentActionRefusedPayload, Event, EventSource, HOT_PAYLOAD_BYTES, Severity, Target};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::manifest::ingest_input;
use ezsdr_kernel::module_api::UpdateClass;
use ezsdr_kernel::run::StopCause;
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::time::{AbsoluteDeadline, TimePoint};

fn violation(check: &str) -> Violation {
    Violation { check: Namespace::parse(check).unwrap(), key: None, requested: None, reason: "why".to_owned() }
}

fn instant() -> TimePoint {
    TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)
}

/// One Action of each of RS-48's seven kinds, in the order of the payload's code table.
fn actions() -> Vec<Action> {
    let target = Target::Component { component: Ident::parse("c").unwrap() };
    let deadline = AbsoluteDeadline::new(instant());
    vec![
        Action::TxBurst {
            target: target.clone(),
            waveform: ingest_input(Ident::parse("w").unwrap(), Namespace::parse("ezsdr.input").unwrap(), "mem:w", &[0; 8]).into(),
            repeat: false,
            at: deadline,
            requested_at: None,
            late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
            metadata: BTreeMap::new(),
        },
        Action::SetTimer { target: target.clone(), at: deadline, token: 1 },
        Action::UpdateParameter { target: target.clone(), key: Key::parse("ext.test.x").unwrap(), value: Value::from(1), class: UpdateClass::AtomicRealtime, at: None },
        Action::Command { target: target.clone(), ns: ezsdr_kernel::spec::Namespace::parse("test").unwrap(), verb: Ident::parse("go").unwrap(), params: BTreeMap::new(), at: None },
        Action::Emit {
            target,
            event: Event {
                source: EventSource::Kernel {},
                time: instant(),
                severity: Severity::Info,
                kind: ezsdr_kernel::event::EventKind::parse("ext.test.e").unwrap(),
                payload: serde_json::json!({}),
            },
        },
        Action::Stop { target: None },
        Action::Abort { cause: StopCause::Client {} },
    ]
}

/// What the Executor emits for `action` refused with `violations`.
fn hot_form(action: &Action, violations: &[Violation]) -> [u8; HOT_PAYLOAD_BYTES] {
    ComponentActionRefusedPayload::hot_of(ComponentActionRefusedPayload::action_code(action), violations)
}

/// The payload a reader gets back from `hot`.
fn decoded(hot: &[u8]) -> ComponentActionRefusedPayload {
    ComponentActionRefusedPayload::from_hot(hot).unwrap()
}

#[test]
fn rs_32c_component_action_refused_payload_layout_is_pinned() {
    // Byte 0 is the Action's kind, per RS-48's seven: no two share a code and none is out of the table.
    for (code, action) in actions().iter().enumerate() {
        let hot = hot_form(action, &[violation("ezsdr.input")]);
        assert_eq!(hot.len(), HOT_PAYLOAD_BYTES, "RS-32's inline limit, in full");
        assert_eq!((hot[0] as usize, hot[1]), (code, 1), "{action:?}");
        assert_eq!(&hot[2..13], b"ezsdr.input");
        assert!(hot[13..].iter().all(|&b| b == 0), "NUL padding");
        // The serde encoding of the payload it stands for is what a reader makes of the record.
        let expected = ComponentActionRefusedPayload { action: code as u8, violations: 1, check: "ezsdr.input".to_owned() };
        assert_eq!(decoded(&hot), expected);
        assert_eq!(ComponentActionRefusedPayload::from_payload(&serde_json::to_value(&expected).unwrap()), Ok(expected));
    }
    // Byte 1 counts the violations and saturates at 255; only the first one's check is kept.
    let stop = Action::Stop { target: None };
    let many: Vec<_> = (0..300).map(|i| violation(if i == 0 { "ezsdr.first" } else { "ezsdr.later" })).collect();
    let saturated = decoded(&hot_form(&stop, &many));
    assert_eq!((saturated.violations, saturated.check.as_str()), (255, "ezsdr.first"));
    assert_eq!(decoded(&hot_form(&stop, &many[..255])).violations, 255);
    assert_eq!(decoded(&hot_form(&stop, &many[..254])).violations, 254);
    // No violation: the count is 0 and the check is empty.
    let none = decoded(&hot_form(&stop, &[]));
    assert_eq!((none.violations, none.check.as_str()), (0, ""));
    assert_eq!(none.to_hot(), hot_form(&stop, &[]));

    // A check longer than 30 bytes is cut at 30; one of exactly 30 is whole.
    let long = "ezsdr.".to_owned() + &"x".repeat(34);
    let cut = ComponentActionRefusedPayload { action: 5, violations: 1, check: long.clone() };
    assert_eq!(ComponentActionRefusedPayload::from_hot(&cut.to_hot()).unwrap().check, long[..30]);
    let exact = ComponentActionRefusedPayload { action: 5, violations: 1, check: long[..30].to_owned() };
    assert_eq!(ComponentActionRefusedPayload::from_hot(&exact.to_hot()).unwrap(), exact);
    // A character whose bytes straddle byte 30 is dropped whole, never split.
    let split = ComponentActionRefusedPayload { action: 5, violations: 1, check: "a".repeat(29) + "é" };
    assert_eq!(ComponentActionRefusedPayload::from_hot(&split.to_hot()).unwrap().check, "a".repeat(29));

    // Another length is refused; so is a check that is not UTF-8.
    let hot = none.to_hot();
    assert!(ComponentActionRefusedPayload::from_hot(&hot[..31]).is_err(), "31 bytes");
    assert!(ComponentActionRefusedPayload::from_hot(&[hot.as_slice(), &[0]].concat()).is_err(), "33 bytes");
    let mut bad = hot;
    bad[2] = 0xff;
    assert!(ComponentActionRefusedPayload::from_hot(&bad).is_err(), "not UTF-8");

    // The array the drain makes of a hot record, and the object a control-path event carries.
    let payload = decoded(&hot_form(&actions()[2], &[violation("ezsdr.update_class")]));
    let array = serde_json::Value::Array(payload.to_hot().iter().map(|b| serde_json::Value::from(*b)).collect());
    assert_eq!(ComponentActionRefusedPayload::from_payload(&array), Ok(payload.clone()));
    assert_eq!(serde_json::from_value::<ComponentActionRefusedHotPayload>(array).unwrap().0, payload.to_hot());
    assert!(serde_json::from_value::<ComponentActionRefusedHotPayload>(serde_json::json!([0, 1, 2])).is_err());
    assert_eq!(ComponentActionRefusedPayload::from_payload(&serde_json::to_value(&payload).unwrap()), Ok(payload));
    assert!(ComponentActionRefusedPayload::from_payload(&serde_json::json!([256])).is_err(), "a value above 255 is no byte");
    assert!(ComponentActionRefusedPayload::from_payload(&serde_json::json!({ "action": 256, "violations": 0, "check": "" })).is_err(), "nor is an object's");
    assert!(ComponentActionRefusedPayload::from_payload(&serde_json::json!("x")).is_err());
}
