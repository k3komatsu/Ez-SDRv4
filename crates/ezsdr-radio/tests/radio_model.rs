use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use ezsdr_kernel::binding::{AdmissionCheckRegistry, CheckStage, Violation};
use ezsdr_kernel::event::{ActionId, EventKind, Severity};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::module_api::{CompileRule, ModuleRegistry, UpdateClass, Version};
use ezsdr_kernel::policy::{EventKindRegistry, Reaction};
use ezsdr_kernel::spec::{CoercionPolicy, Ident, Key, Namespace, Scalar, Value, ValueKind};
use ezsdr_kernel::stream::LatePolicy;
use ezsdr_kernel::time::TimePoint;
use ezsdr_radio::RecordLimits;
use ezsdr_radio::RfEnvelopeCheck;
use ezsdr_radio::channels::{self, Description};
use ezsdr_radio::payloads::{
    AlignmentErrorPayload, ClockLostPayload, ClockReference, CommandRejectedPayload, LateCommandPayload, RxOverflowCause, RxOverflowPayload, RxUnreadPayload, StartLeadShortPayload, StartOutcome,
    StartResultPayload, TimeErrorCause, TimeErrorOutcome, TimeErrorPayload, TxUnderflowCause, TxUnderflowOutcome, TxUnderflowPayload,
};
use ezsdr_radio::start_result::{AskedStarts, take_report_start};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value as JsonValue, json};

fn schemas_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/radio")
}

fn envelope_section(value: JsonValue) -> BTreeMap<Namespace, JsonValue> {
    BTreeMap::from([(Namespace::parse("radio.rf_envelope").unwrap(), value)])
}

fn radio_configuration(values: &[(&str, Value)]) -> BTreeMap<Ident, BTreeMap<Key, Value>> {
    BTreeMap::from([(Ident::parse("radio").unwrap(), values.iter().map(|(key, value)| (Key::parse(key).unwrap(), value.clone())).collect())])
}

fn run_check(section: JsonValue, effective: &BTreeMap<Ident, BTreeMap<Key, Value>>, proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>, stage: CheckStage) -> Vec<Violation> {
    let mut checks = AdmissionCheckRegistry::new();
    checks.register(Arc::new(RfEnvelopeCheck));
    checks.run(&envelope_section(section), effective, proposed, stage)
}

fn base_rf_envelope() -> JsonValue {
    json!({
        "allowed_bands": [{"lo_hz": 2_400_000_000.0, "hi_hz": 2_500_000_000.0}],
        "max_gain_db": 20.0,
        "tx_enabled": [true, false],
        "antenna_ports": ["TX/RX", "RX2"]
    })
}

fn tx_values(channels: usize, frequency_hz: f64, gain_db: f64) -> Vec<(&'static str, Value)> {
    let mut values = Vec::new();
    for (stream, frequency, gain, antenna) in [
        ("radio.tx.c0.stream", "radio.tx.c0.frequency_hz", "radio.tx.c0.gain_db", "radio.tx.c0.antenna"),
        ("radio.tx.c1.stream", "radio.tx.c1.frequency_hz", "radio.tx.c1.gain_db", "radio.tx.c1.antenna"),
    ]
    .into_iter()
    .take(channels)
    {
        values.extend([(stream, Value::from(0_i64)), (frequency, Value::num(frequency_hz).unwrap()), (gain, Value::num(gain_db).unwrap()), (antenna, Value::from("TX/RX".to_owned()))]);
    }
    // A rate of 0 radiates at the carrier only, so these cases judge the carrier; the width has its own cases (`rm_19_the_range_a_channel_radiates_is_judged`).
    values.push(("radio.tx.s0.sample_rate_hz", Value::num(0.0).unwrap()));
    values
}

fn value_json(value: &Option<Value>) -> JsonValue {
    serde_json::to_value(value).unwrap()
}

#[test]
fn rm_01_register_adds_the_descriptor_the_check_and_the_kinds() {
    let mut registry = ModuleRegistry::new();
    let mut checks = AdmissionCheckRegistry::new();
    let mut kinds = EventKindRegistry::new();
    ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).unwrap();

    let descriptor = registry.vocabulary(&Namespace::parse("radio").unwrap()).unwrap();
    assert_eq!(descriptor.id, Namespace::parse("radio").unwrap());
    assert_eq!(descriptor.version, Version::new(2, 0, 0));
    assert_eq!(descriptor.prefix, Namespace::parse("radio").unwrap());
    assert_eq!(descriptor.checks, [Namespace::parse("radio.rf_envelope").unwrap()]);

    let violations = checks.run(&envelope_section(json!({"allowed_bands": "not a list"})), &BTreeMap::new(), &BTreeMap::new(), CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].check, Namespace::parse("radio.rf_envelope").unwrap());
    assert!(violations[0].reason.starts_with("RM-19: "));
    assert!(violations[0].key.is_none());
    assert!(violations[0].requested.is_none());

    assert_eq!(kinds.kinds().len(), 11);
    for declaration in &descriptor.event_kinds {
        assert_eq!(kinds.get(&declaration.kind), Some(declaration));
    }
}

#[test]
fn rm_01_register_twice_is_refused() {
    let mut registry = ModuleRegistry::new();
    let mut checks = AdmissionCheckRegistry::new();
    let mut kinds = EventKindRegistry::new();
    ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).unwrap();
    assert!(ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).is_err());

    assert_eq!(registry.vocabulary(&Namespace::parse("radio").unwrap()).unwrap().keys.len(), 38);
    assert_eq!(kinds.kinds().len(), 11);
    assert_eq!(checks.run(&envelope_section(json!({"allowed_bands": "not a list"})), &BTreeMap::new(), &BTreeMap::new(), CheckStage::Validate,).len(), 1,);
}

#[test]
fn rm_04_the_key_table_is_exactly_the_declared_one() {
    let none = None;
    let cold = Some(UpdateClass::Cold);
    let reject = CoercionPolicy::Reject;
    let warn = CoercionPolicy::Warn;
    let num = ValueKind::Num;
    let int = ValueKind::Int;
    let str_ = ValueKind::Str;
    let bool_ = ValueKind::Bool;
    // A channel's frequency, gain and antenna are `cold` in both directions; every other key is classless (RM-27).
    let expected = [
        ("radio.full_duplex", bool_, false, reject, none),
        ("radio.hardware_time", bool_, false, reject, none),
        ("radio.tx.repeat_max_samples", int, false, reject, none),
        ("radio.tx.repeat_align_samples", int, false, reject, none),
        ("radio.rx.block_len", int, false, reject, none),
        ("radio.timing.min_timed_command_lead_ns", int, false, reject, none),
        ("radio.timing.startup_latency_ns", int, false, reject, none),
        ("radio.timing.overflow_restart_gap_ns", int, false, reject, none),
        ("radio.timing.rx_start_lead_ns", int, false, reject, none),
        ("radio.timing.tx_in_flight_ns", int, false, reject, none),
        ("radio.perf.rx_bytes_per_s", int, false, reject, none),
        ("radio.perf.tx_bytes_per_s", int, false, reject, none),
        ("radio.perf.wire_bytes_per_sample", int, false, reject, none),
        ("radio.perf.tx_upload_bytes_per_s", int, false, reject, none),
        ("radio.perf.tx_upload_fixed_ns", int, false, reject, none),
        ("radio.perf.tx_prepare_ns", int, false, reject, none),
        ("radio.timing.tx_stop_held_samples", int, false, reject, none),
        ("radio.timing.tx_issue_lead_ns", int, false, reject, none),
        ("radio.rx.record_max_samples", int, false, reject, none),
        ("radio.rx.record_align_samples", int, false, reject, none),
        ("radio.perf.rx_readout_bytes_per_s", int, false, reject, none),
        ("radio.perf.rx_readout_fixed_ns", int, false, reject, none),
        ("radio.rx.c.frequency_hz", num, true, reject, cold),
        ("radio.rx.c.gain_db", num, true, warn, cold),
        ("radio.rx.c.antenna", str_, false, reject, cold),
        ("radio.rx.c.stream", int, false, reject, none),
        ("radio.rx.c.frequency_step_hz", num, false, reject, none),
        ("radio.rx.c.gain_step_db", num, false, reject, none),
        ("radio.rx.c.phase_behavior_on_retune", str_, false, reject, none),
        ("radio.rx.s.sample_rate_hz", num, true, reject, none),
        ("radio.tx.c.frequency_hz", num, true, reject, cold),
        ("radio.tx.c.gain_db", num, true, warn, cold),
        ("radio.tx.c.antenna", str_, false, reject, cold),
        ("radio.tx.c.stream", int, false, reject, none),
        ("radio.tx.c.frequency_step_hz", num, false, reject, none),
        ("radio.tx.c.gain_step_db", num, false, reject, none),
        ("radio.tx.c.phase_behavior_on_retune", str_, false, reject, none),
        ("radio.tx.s.sample_rate_hz", num, true, reject, none),
    ];
    let declarations = ezsdr_radio::vocabulary().keys;
    assert_eq!(declarations.len(), expected.len());
    for (declaration, (key, kind, coercible, coercion_default, update_class)) in declarations.iter().zip(expected) {
        assert_eq!(declaration.key.as_str(), key);
        assert_eq!(declaration.kind, kind);
        assert_eq!(declaration.coercible, coercible);
        assert_eq!(declaration.coercion_default, coercion_default);
        assert_eq!(declaration.update_class, update_class);
    }
}

#[test]
fn rm_10_the_kinds_are_registered_under_radio_with_their_defaults() {
    let expected = [
        ("radio.RX_OVERFLOW", Severity::Warning, Reaction::MarkArtifact),
        ("radio.TX_UNDERFLOW", Severity::Warning, Reaction::MarkArtifact),
        ("radio.TX_DISCONTINUITY", Severity::Warning, Reaction::MarkArtifact),
        ("radio.TIME_ERROR", Severity::Error, Reaction::MarkArtifact),
        ("radio.LATE_COMMAND", Severity::Warning, Reaction::MarkArtifact),
        ("radio.ALIGNMENT_ERROR", Severity::Error, Reaction::MarkArtifact),
        ("radio.CLOCK_LOST", Severity::Fatal, Reaction::Abort),
        ("radio.COMMAND_REJECTED", Severity::Error, Reaction::MarkArtifact),
        ("radio.START_LEAD_SHORT", Severity::Warning, Reaction::Continue),
        ("radio.RX_UNREAD", Severity::Warning, Reaction::MarkArtifact),
        ("radio.START_RESULT", Severity::Info, Reaction::Continue),
    ];
    let declarations = ezsdr_radio::vocabulary().event_kinds;
    assert_eq!(declarations.len(), expected.len());
    for (declaration, (name, severity, default)) in declarations.iter().zip(expected) {
        assert_eq!(declaration.kind.as_str(), name);
        assert!(declaration.kind.as_str().starts_with("radio."));
        assert_eq!(declaration.severity, severity);
        assert_eq!(declaration.default, default);
    }

    let mut kinds = EventKindRegistry::new();
    let mut registry = ModuleRegistry::new();
    ezsdr_radio::register(&mut registry, &mut AdmissionCheckRegistry::new(), &mut kinds).unwrap();
    for (name, severity, default) in expected {
        let declaration = kinds.get(&EventKind::parse(name).unwrap()).unwrap();
        assert_eq!(declaration.severity, severity);
        assert_eq!(declaration.default, default);
    }
}

#[test]
fn rm_12_the_verbs_compile_as_declared() {
    let descriptor = ezsdr_radio::vocabulary();
    assert_eq!(descriptor.verbs.len(), 4);
    assert_eq!(descriptor.verbs[0].verb.as_str(), "start_repeat");
    assert!(matches!(descriptor.verbs[0].compiles_to, CompileRule::TxBurst { repeat: true, late_policy: LatePolicy::SendAsapAndFlag }));
    assert_eq!(descriptor.verbs[1].verb.as_str(), "send");
    assert!(matches!(descriptor.verbs[1].compiles_to, CompileRule::TxBurst { repeat: false, late_policy: LatePolicy::DropAndFlag }));
    // RM-12, RM-21: `start_rx` turns a receive stream on again after a `Stop`.
    assert_eq!(descriptor.verbs[2].verb.as_str(), "start_rx");
    assert_eq!(descriptor.verbs[2].compiles_to, CompileRule::Command {});
    assert_eq!(descriptor.verbs[3].verb.as_str(), "stop_rx");
    assert_eq!(descriptor.verbs[3].compiles_to, CompileRule::Command {});

    let mut registry = ModuleRegistry::new();
    registry.register_vocabulary(descriptor).unwrap();
    assert_eq!(registry.vocabulary(&Namespace::parse("radio").unwrap()).unwrap().verbs.len(), 4);
}

/// RM-46: `stop_rx` takes the Action id of a start, and neither an instant of its own nor another param.
#[test]
fn rm_46_what_a_stop_rx_takes() {
    let params =
        |entries: &[(&str, serde_json::Value)]| entries.iter().map(|(key, value)| (Key::parse(key).unwrap(), serde_json::from_value(value.clone()).unwrap())).collect::<BTreeMap<Key, Value>>();
    let action = (ezsdr_radio::RX_START_ACTION, json!(7));
    assert_eq!(ezsdr_radio::stop_rx_start(&params(std::slice::from_ref(&action)), false), Ok(ezsdr_kernel::event::ActionId(7)));
    assert!(ezsdr_radio::stop_rx_start(&params(std::slice::from_ref(&action)), true).unwrap_err().ends_with("without an `at` (RM-46)"));
    for wrong in [
        vec![],
        vec![(ezsdr_radio::RX_START_ACTION, json!(-1))],
        vec![(ezsdr_radio::RX_START_ACTION, json!(1.5))],
        vec![(ezsdr_radio::RX_SAMPLES, json!(7))],
        vec![action.clone(), (ezsdr_radio::RX_SAMPLES, json!(7))],
        vec![action, ("radio.tx.start", json!(7))], // behind it in the map's order, the one above before it
    ] {
        assert!(ezsdr_radio::stop_rx_start(&params(&wrong), false).unwrap_err().contains("takes one param, radio.rx.start_action"), "{wrong:?}");
    }
}

#[test]
fn rm_19_rf_envelope_cases() {
    let empty = BTreeMap::new();
    let valid = radio_configuration(&tx_values(1, 2_450_000_000.0, 10.0));
    assert!(run_check(base_rf_envelope(), &valid, &empty, CheckStage::Validate).is_empty());

    let out_of_band = radio_configuration(&tx_values(1, 2_600_000_000.0, 10.0));
    let violations = run_check(base_rf_envelope(), &out_of_band, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c0.frequency_hz");
    assert_eq!(value_json(&violations[0].requested), json!(2_600_000_000.0));
    assert!(violations[0].reason.starts_with("RM-19: radio: "));

    let high_gain = radio_configuration(&tx_values(1, 2_450_000_000.0, 25.0));
    let violations = run_check(base_rf_envelope(), &high_gain, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c0.gain_db");

    let two_channels = radio_configuration(&tx_values(2, 2_450_000_000.0, 10.0));
    let violations = run_check(base_rf_envelope(), &two_channels, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c1.stream");

    let mut globally_disabled_envelope = base_rf_envelope();
    globally_disabled_envelope["tx_enabled"] = json!(false);
    let violations = run_check(globally_disabled_envelope, &valid, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c0.stream");

    let mut short_channel_envelope = base_rf_envelope();
    short_channel_envelope["tx_enabled"] = json!([true]);
    let violations = run_check(short_channel_envelope, &two_channels, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c1.stream");

    let mut bad_tx_antenna = tx_values(1, 2_450_000_000.0, 10.0);
    bad_tx_antenna[3].1 = Value::from("J1".to_owned());
    let bad_tx_antenna = radio_configuration(&bad_tx_antenna);
    let violations = run_check(base_rf_envelope(), &bad_tx_antenna, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c0.antenna");

    let disabled_tx = radio_configuration(&[
        ("radio.tx.c0.stream", Value::from(-1_i64)),
        ("radio.tx.c0.frequency_hz", Value::num(2_600_000_000.0).unwrap()),
        ("radio.tx.c0.gain_db", Value::num(25.0).unwrap()),
        ("radio.tx.c0.antenna", Value::from("J1")),
    ]);
    assert!(!disabled_tx.values().next().unwrap().is_empty(), "this unstreamed channel has settings to skip");
    assert!(run_check(base_rf_envelope(), &disabled_tx, &empty, CheckStage::Validate).is_empty());

    let bad_rx_antenna = radio_configuration(&[("radio.rx.c0.stream", Value::from(0_i64)), ("radio.rx.c0.antenna", Value::from("J1".to_owned()))]);
    let violations = run_check(base_rf_envelope(), &bad_rx_antenna, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.rx.c0.antenna");

    let fragments = BTreeMap::from([
        (Ident::parse("good_radio").unwrap(), radio_configuration(&tx_values(1, 2_450_000_000.0, 10.0)).remove(&Ident::parse("radio").unwrap()).unwrap()),
        (Ident::parse("bad_radio").unwrap(), radio_configuration(&tx_values(1, 2_600_000_000.0, 10.0)).remove(&Ident::parse("radio").unwrap()).unwrap()),
    ]);
    let violations = run_check(base_rf_envelope(), &fragments, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c0.frequency_hz");
    assert!(violations[0].reason.starts_with("RM-19: bad_radio: "));
}

/// One transmit and one receive channel, both in stream 0, with every key the envelope can read. The rate of 0 leaves the carrier to judge.
fn whole_channels() -> Vec<(&'static str, Value)> {
    let mut values = tx_values(1, 2_450_000_000.0, 10.0);
    values.extend([("radio.rx.c0.stream", Value::from(0_i64)), ("radio.rx.c0.antenna", Value::from("RX2"))]);
    values
}

const ALL_STAGES: [CheckStage; 3] = [CheckStage::Validate, CheckStage::Prepare, CheckStage::Runtime];

#[test]
fn rm_19_a_key_the_envelope_limits_and_the_configuration_lacks_is_a_violation() {
    let empty = BTreeMap::new();
    let bare = json!({"allowed_bands": [{"lo_hz": 2_400_000_000.0, "hi_hz": 2_500_000_000.0}]});
    // (the key left out, whether `bare` limits it too, the reason); `base_rf_envelope` limits each of them.
    let cases = [
        ("radio.tx.c0.stream", true, "transmit channel 0: radio.tx.c0.stream is not in the configuration, so whether it is in use is unknown"),
        ("radio.tx.c0.frequency_hz", true, "transmit channel 0: radio.tx.c0.frequency_hz is not in the configuration, so the range it radiates is unknown"),
        ("radio.tx.c0.gain_db", false, "transmit channel 0: radio.tx.c0.gain_db is not in the configuration, so its gain is unknown"),
        ("radio.tx.c0.antenna", false, "transmit channel 0: radio.tx.c0.antenna is not in the configuration, so its antenna is unknown"),
        ("radio.rx.c0.stream", false, "receive channel 0: radio.rx.c0.stream is not in the configuration, so whether it is in use is unknown"),
        ("radio.rx.c0.antenna", false, "receive channel 0: radio.rx.c0.antenna is not in the configuration, so its antenna is unknown"),
    ];
    for stage in ALL_STAGES {
        assert!(run_check(base_rf_envelope(), &radio_configuration(&whole_channels()), &empty, stage).is_empty(), "{stage:?}");
        for (left_out, bare_limits, reason) in cases {
            let mut values = whole_channels();
            values.retain(|(key, _)| *key != left_out);
            for (envelope, limited) in [(base_rf_envelope(), true), (bare.clone(), bare_limits)] {
                let violations = run_check(envelope.clone(), &radio_configuration(&values), &empty, stage);
                // At `validate` an unwritten key waits for `prepare`.
                if stage == CheckStage::Validate || !limited {
                    assert!(violations.is_empty(), "{left_out} {stage:?} {envelope}: {violations:?}");
                    continue;
                }
                assert_eq!(violations.len(), 1, "{left_out} {stage:?} {envelope}: {violations:?}");
                assert_eq!(violations[0].key.as_ref().unwrap().as_str(), left_out);
                assert_eq!(violations[0].reason, format!("RM-19: radio: {reason}"));
                assert!(violations[0].requested.is_none(), "{violations:?}");
            }
            // The same channel in no stream is not judged.
            if !left_out.ends_with(".stream") {
                for (key, value) in &mut values {
                    if key.ends_with(".stream") {
                        *value = Value::from(-1_i64);
                    }
                }
                let violations = run_check(base_rf_envelope(), &radio_configuration(&values), &empty, stage);
                assert!(violations.is_empty(), "{left_out} {stage:?} idle: {violations:?}");
            }
        }
    }
}

#[test]
fn rm_19_a_stream_that_is_no_integer_is_a_violation_where_the_envelope_limits_the_channel() {
    let empty = BTreeMap::new();
    let bare = json!({"allowed_bands": [{"lo_hz": 2_400_000_000.0, "hi_hz": 2_500_000_000.0}]});
    for (broken, bare_limits, channel) in [("radio.tx.c0.stream", true, "transmit channel 0"), ("radio.rx.c0.stream", false, "receive channel 0")] {
        let mut values = whole_channels();
        for (key, value) in &mut values {
            if *key == broken {
                *value = Value::from("0");
            }
        }
        for stage in ALL_STAGES {
            for (envelope, limited) in [(base_rf_envelope(), true), (bare.clone(), bare_limits)] {
                let violations = run_check(envelope, &radio_configuration(&values), &empty, stage);
                if !limited {
                    assert!(violations.is_empty(), "{broken} {stage:?}: {violations:?}");
                    continue;
                }
                assert_eq!(violations.len(), 1, "{broken} {stage:?}: {violations:?}");
                assert_eq!(violations[0].key.as_ref().unwrap().as_str(), broken);
                assert_eq!(violations[0].reason, format!(r#"RM-19: radio: {channel}: {broken} is not an integer: "0""#));
                let asked = if stage == CheckStage::Validate { json!("0") } else { json!(null) };
                assert_eq!(value_json(&violations[0].requested), asked, "{broken} {stage:?}");
            }
        }
    }
}

#[test]
fn rm_19_a_malformed_section_is_one_violation() {
    let empty = BTreeMap::new();
    // `serde` alone reads the last two, a struct written as the list of its members, which the schema refuses (OV-10).
    for section in [
        json!({"allowed_bands": "x"}),
        json!({"allowed_bands": [{"lo_hz": 10.0, "hi_hz": 5.0}]}),
        json!({"allowed_bands": [], "unknown": true}),
        json!([[], null, null, null]),
        json!({"allowed_bands": [[0.0, 1.0e8]]}),
    ] {
        let violations = run_check(section, &empty, &empty, CheckStage::Prepare);
        assert_eq!(violations.len(), 1);
        assert!(violations[0].reason.starts_with("RM-19: "));
        assert!(violations[0].key.is_none());
        assert!(violations[0].requested.is_none());
    }
}

#[test]
fn rm_19_a_band_whose_ends_are_one_frequency_is_valid_and_inclusive() {
    // RM-19 refuses `lo_hz > hi_hz` only: one point is a band, and its own frequency is in it.
    let envelope = json!({"allowed_bands": [{"lo_hz": 2_450_000_000.0, "hi_hz": 2_450_000_000.0}], "max_gain_db": 20.0, "tx_enabled": true, "antenna_ports": ["TX/RX"]});
    let empty = BTreeMap::new();
    assert!(run_check(envelope.clone(), &radio_configuration(&tx_values(1, 2_450_000_000.0, 10.0)), &empty, CheckStage::Validate).is_empty());
    let violations = run_check(envelope, &radio_configuration(&tx_values(1, 2_450_000_001.0, 10.0)), &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c0.frequency_hz");
}

#[test]
fn rm_19_the_validate_stage_judges_a_limit_with_the_kernel_relation_and_the_others_exactly() {
    // SB-6a: at `validate` a written value within the tolerance of a limit is that limit, since `coerce` applies the grid value it names; `prepare` and `runtime` judge the applied value exactly, because on a continuous grid the applied value is the written one.
    let envelope = |lo: f64, hi: f64| json!({"allowed_bands": [{"lo_hz": lo, "hi_hz": hi}], "max_gain_db": 3.0, "tx_enabled": [true], "antenna_ports": ["TX/RX"]});
    let (gain, frequency) = (3.0 * 0.1 * 10.0, 0.1 * 3.0 * 1e9);
    assert!(gain > 3.0 && frequency > 3e8);
    let at_hi = radio_configuration(&tx_values(1, frequency, 1.0));
    let at_max = radio_configuration(&tx_values(1, 3.5e8, gain));
    let below_lo = radio_configuration(&tx_values(1, 3e8 * (1.0 - 1e-13), 1.0));
    let empty = BTreeMap::new();
    let judged = |section: JsonValue, configuration: &BTreeMap<Ident, BTreeMap<Key, Value>>, stage: CheckStage| {
        let (effective, proposed) = if stage == CheckStage::Runtime { (BTreeMap::new(), configuration) } else { (configuration.clone(), &empty) };
        run_check(section, &effective, proposed, stage).len()
    };
    for (section, configuration, name) in [(envelope(2e8, 3e8), &at_hi, "band top"), (envelope(2e8, 4e8), &at_max, "gain"), (envelope(3e8, 4e8), &below_lo, "band bottom")] {
        assert_eq!(judged(section.clone(), configuration, CheckStage::Validate), 0, "{name}: tolerant at validate");
        assert_eq!(judged(section.clone(), configuration, CheckStage::Prepare), 1, "{name}: exact at prepare");
        assert_eq!(judged(section, configuration, CheckStage::Runtime), 1, "{name}: exact at runtime");
    }
    // Beyond the tolerance it is refused at validate too.
    for (section, configuration) in
        [(envelope(2e8, 3e8), radio_configuration(&tx_values(1, 3e8 * (1.0 + 1e-9), 1.0))), (envelope(2e8, 4e8), radio_configuration(&tx_values(1, 3.5e8, 3.0 * (1.0 + 1e-9))))]
    {
        assert_eq!(judged(section, &configuration, CheckStage::Validate), 1);
    }
    // A band whose `lo_hz` is one ulp above its `hi_hz` is still reversed, at every stage.
    let reversed = envelope(f64::from_bits(3e8f64.to_bits() + 1), 3e8);
    for stage in [CheckStage::Validate, CheckStage::Prepare, CheckStage::Runtime] {
        let violations = run_check(reversed.clone(), &empty, &empty, stage);
        assert!(violations.len() == 1 && violations[0].reason.contains("lo_hz > hi_hz"), "{stage:?}: {violations:?}");
    }
}

#[test]
fn rm_19_the_proposed_value_is_judged() {
    let effective = radio_configuration(&tx_values(1, 2_450_000_000.0, 10.0));
    let proposed = radio_configuration(&[("radio.tx.c0.frequency_hz", Value::num(2_600_000_000.0).unwrap())]);
    let violations = run_check(base_rf_envelope(), &effective, &proposed, CheckStage::Runtime);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c0.frequency_hz");
    assert_eq!(value_json(&violations[0].requested), json!(2_600_000_000.0));
}

#[test]
fn rm_19_a_prepare_violation_records_no_requested_and_names_the_reported_value() {
    let empty = BTreeMap::new();
    let out_of_band = radio_configuration(&tx_values(1, 2_600_000_000.0, 10.0));

    // The stage is the whole difference: at `validate` the configuration is the Spec's
    // request, while at `prepare` the check sees only a Module's report and records none.
    let violations = run_check(base_rf_envelope(), &out_of_band, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c0.frequency_hz");
    assert_eq!(value_json(&violations[0].requested), json!(2_600_000_000.0));

    let violations = run_check(base_rf_envelope(), &out_of_band, &empty, CheckStage::Prepare);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c0.frequency_hz");
    assert!(violations[0].requested.is_none(), "{violations:?}");
    assert!(violations[0].reason.contains("transmit channel 0 at 2.6 GHz radiates from 2.6 to 2.6 GHz; allowed is 2.4 to 2.5 GHz: use a centre of at most 2.5 GHz"), "{}", violations[0].reason);

    let high_gain = radio_configuration(&tx_values(1, 2_450_000_000.0, 25.0));
    let violations = run_check(base_rf_envelope(), &high_gain, &empty, CheckStage::Prepare);
    assert_eq!(violations.len(), 1);
    assert!(violations[0].requested.is_none(), "{violations:?}");
    assert!(violations[0].reason.contains("gain 25 dB exceeds 20"), "{}", violations[0].reason);

    let mut bad_antenna = tx_values(1, 2_450_000_000.0, 10.0);
    bad_antenna[3].1 = Value::from("J1".to_owned());
    let violations = run_check(base_rf_envelope(), &radio_configuration(&bad_antenna), &empty, CheckStage::Prepare);
    assert_eq!(violations.len(), 1);
    assert!(violations[0].requested.is_none(), "{violations:?}");
    assert!(violations[0].reason.contains("antenna J1 is not allowed"), "{}", violations[0].reason);

    let mut string_frequency = tx_values(1, 2_450_000_000.0, 10.0);
    string_frequency[1].1 = Value::from("2.45 GHz");
    let string_frequency = radio_configuration(&string_frequency);
    let violations = run_check(base_rf_envelope(), &string_frequency, &empty, CheckStage::Prepare);
    assert_eq!(violations.len(), 1);
    assert!(violations[0].requested.is_none(), "{violations:?}");
    assert!(violations[0].reason.contains(r#""2.45 GHz""#), "{}", violations[0].reason);

    let mut string_gain = tx_values(1, 2_450_000_000.0, 10.0);
    string_gain[2].1 = Value::from("10 dB");
    let string_gain = radio_configuration(&string_gain);
    let violations = run_check(base_rf_envelope(), &string_gain, &empty, CheckStage::Prepare);
    assert_eq!(violations.len(), 1);
    assert!(violations[0].requested.is_none(), "{violations:?}");
    assert!(violations[0].reason.contains(r#""10 dB""#), "{}", violations[0].reason);

    let mut non_string_tx_antenna = tx_values(1, 2_450_000_000.0, 10.0);
    non_string_tx_antenna[3].1 = Value::from(0_i64);
    let non_string_tx_antenna = radio_configuration(&non_string_tx_antenna);
    let violations = run_check(base_rf_envelope(), &non_string_tx_antenna, &empty, CheckStage::Prepare);
    assert_eq!(violations.len(), 1);
    assert!(violations[0].requested.is_none(), "{violations:?}");
    assert!(violations[0].reason.contains("radio.tx antenna is not a string: 0"), "{}", violations[0].reason);

    let non_string_rx_antenna = radio_configuration(&[("radio.rx.c0.stream", Value::from(0_i64)), ("radio.rx.c0.antenna", Value::from(0_i64))]);
    let violations = run_check(base_rf_envelope(), &non_string_rx_antenna, &empty, CheckStage::Prepare);
    assert_eq!(violations.len(), 1);
    assert!(violations[0].requested.is_none(), "{violations:?}");
    assert!(violations[0].reason.contains("radio.rx antenna is not a string: 0"), "{}", violations[0].reason);

    let mut short_channel_envelope = base_rf_envelope();
    short_channel_envelope["tx_enabled"] = json!([true]);
    let violations = run_check(short_channel_envelope, &radio_configuration(&tx_values(2, 2_450_000_000.0, 10.0)), &empty, CheckStage::Prepare);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c1.stream");
    assert!(violations[0].requested.is_none(), "{violations:?}");
    assert!(violations[0].reason.contains("its stream is 0"), "{}", violations[0].reason);
}

#[test]
fn rm_19_a_validate_violation_records_the_specs_value() {
    let empty = BTreeMap::new();
    let out_of_band = radio_configuration(&tx_values(1, 2_600_000_000.0, 10.0));
    let high_gain = radio_configuration(&tx_values(1, 2_450_000_000.0, 25.0));
    let mut bad_antenna = tx_values(1, 2_450_000_000.0, 10.0);
    bad_antenna[3].1 = Value::from("J1".to_owned());
    let bad_antenna = radio_configuration(&bad_antenna);
    let string_frequency = radio_configuration(&[("radio.tx.c0.stream", Value::from(0_i64)), ("radio.tx.c0.frequency_hz", Value::from("2.45 GHz"))]);
    let mut two_channels = tx_values(2, 2_450_000_000.0, 10.0);
    two_channels[4].1 = Value::from(1_i64); // c1's stream
    let two_channels = radio_configuration(&two_channels);
    let mut short_channel_envelope = base_rf_envelope();
    short_channel_envelope["tx_enabled"] = json!([true]);
    let cases = [
        (out_of_band, base_rf_envelope(), "radio.tx.c0.frequency_hz", json!(2_600_000_000.0)),
        (high_gain, base_rf_envelope(), "radio.tx.c0.gain_db", json!(25.0)),
        (bad_antenna, base_rf_envelope(), "radio.tx.c0.antenna", json!("J1")),
        (string_frequency, base_rf_envelope(), "radio.tx.c0.frequency_hz", json!("2.45 GHz")),
        (two_channels, short_channel_envelope, "radio.tx.c1.stream", json!(1)),
    ];
    for (configuration, envelope, key, asked) in cases {
        let violations = run_check(envelope, &configuration, &empty, CheckStage::Validate);
        assert_eq!(violations.len(), 1, "{key}: {violations:?}");
        assert_eq!(violations[0].key.as_ref().unwrap().as_str(), key);
        assert_eq!(value_json(&violations[0].requested), asked, "{key}: {violations:?}");
    }
}

#[test]
fn rm_19_a_runtime_violation_records_only_what_the_action_asked() {
    let effective = radio_configuration(&tx_values(1, 2_450_000_000.0, 10.0));
    let proposed = radio_configuration(&[("radio.tx.c0.frequency_hz", Value::num(2_600_000_000.0).unwrap())]);
    let violations = run_check(base_rf_envelope(), &effective, &proposed, CheckStage::Runtime);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c0.frequency_hz");
    assert_eq!(value_json(&violations[0].requested), json!(2_600_000_000.0));

    // The Action asks for c0 only: c1 is judged on the applied configuration and records no request.
    let effective = radio_configuration(&tx_values(2, 2_600_000_000.0, 10.0));
    let proposed = radio_configuration(&[("radio.tx.c0.frequency_hz", Value::num(2_700_000_000.0).unwrap())]);
    let mut both_enabled = base_rf_envelope();
    both_enabled["tx_enabled"] = json!([true, true]);
    let violations = run_check(both_enabled, &effective, &proposed, CheckStage::Runtime);
    assert_eq!(violations.len(), 2, "{violations:?}");
    let c0 = violations.iter().find(|violation| violation.key.as_ref().unwrap().as_str() == "radio.tx.c0.frequency_hz").expect("c0's frequency is judged");
    let c1 = violations.iter().find(|violation| violation.key.as_ref().unwrap().as_str() == "radio.tx.c1.frequency_hz").expect("c1's frequency is judged");
    assert_eq!(value_json(&c0.requested), json!(2_700_000_000.0));
    assert!(c1.requested.is_none(), "{violations:?}");

    // The Action asks for c0's gain only: c1's enable violation comes from the applied configuration.
    let effective = radio_configuration(&tx_values(2, 2_450_000_000.0, 10.0));
    let proposed = radio_configuration(&[("radio.tx.c0.gain_db", Value::num(10.0).unwrap())]);
    let violations = run_check(base_rf_envelope(), &effective, &proposed, CheckStage::Runtime);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.c1.stream");
    assert!(violations[0].requested.is_none(), "{violations:?}");
}

#[test]
fn rm_20_a_timing_document_with_a_removed_key_is_refused() {
    let timing = json!({
        "min_timed_command_lead_ns": 5_000_000,
        "startup_latency_ns": 2_000_000_000i64,
        "overflow_restart_gap_ns": 50_000_000,
        "rx_start_lead_ns": 50_000_000,
        "tx_in_flight_ns": 10_000_000
    });
    serde_json::from_value::<ezsdr_radio::TimingEnvelope>(timing.clone()).expect("the five remaining members");
    for removed in ["command_queue_depth", "release_window_ns"] {
        let mut document = timing.clone();
        document[removed] = json!(16);
        assert!(serde_json::from_value::<ezsdr_radio::TimingEnvelope>(document).is_err(), "{removed} is refused");
    }
    let schema = &ezsdr_radio::document_schemas()["envelope"]["$defs"]["TimingEnvelope"];
    assert_eq!(schema["additionalProperties"], json!(false));
    for removed in ["command_queue_depth", "release_window_ns"] {
        assert!(schema["properties"].get(removed).is_none(), "{removed} is not in the schema");
    }
}

#[test]
fn rm_20_the_envelope_carries_replay_rx() {
    let description = |tx_replay: bool, rx_replay: bool| {
        let mut selector = BTreeMap::from([
            (Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")])),
            (Ident::parse("tx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")])),
            (Ident::parse("link_gbps").unwrap(), Value::List(vec![Scalar::from(10)])),
        ]);
        if tx_replay {
            selector.insert(Ident::parse("tx_replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
        }
        if rx_replay {
            selector.insert(Ident::parse("rx_replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
        }
        Description::new(&channels::from_selector(&selector).unwrap(), 2_000)
    };
    // Receive only: the envelope's replay has `rx` with the four terms and no `tx`.
    let receive = description(false, true);
    let expected = receive.rx_replay.expect("a receive Replay radio declares receive terms");
    let rx = serde_json::to_value(receive.envelope()).unwrap();
    let replay = &rx["replay"];
    assert!(replay.get("tx").is_none(), "{replay}");
    let terms = &replay["rx"];
    let fields: Vec<&str> = terms.as_object().expect("replay.rx is an object").keys().map(String::as_str).collect();
    assert_eq!(fields, ["record_align_samples", "record_max_samples", "rx_readout_bytes_per_s", "rx_readout_fixed_ns"], "{terms}");
    assert_eq!(terms["record_max_samples"], json!(expected.record_max_samples));
    assert_eq!(terms["record_align_samples"], json!(expected.record_align_samples));
    assert_eq!(terms["rx_readout_bytes_per_s"], json!(expected.rx_readout_bytes_per_s));
    assert_eq!(terms["rx_readout_fixed_ns"], json!(expected.rx_readout_fixed_ns));
    // Transmit only: `tx` and no `rx` (the host's shape is unchanged).
    let tx = serde_json::to_value(description(true, false).envelope()).unwrap();
    assert!(tx["replay"].get("rx").is_none() && tx["replay"]["tx"].is_object(), "{}", tx["replay"]);
    // Both: both members.
    let both = serde_json::to_value(description(true, true).envelope()).unwrap();
    assert!(both["replay"].get("tx").is_some() && both["replay"].get("rx").is_some(), "{}", both["replay"]);
    // Host: no replay member.
    assert!(serde_json::to_value(description(false, false).envelope()).unwrap().get("replay").is_none());
    // The ReplayTerms document refuses unknown fields.
    let mut document = serde_json::to_value(description(false, true).envelope()).unwrap()["replay"].clone();
    document.as_object_mut().unwrap().insert("extra".to_owned(), json!(true));
    assert!(serde_json::from_value::<ezsdr_radio::x3xx::ReplayTerms>(document).is_err(), "an unknown ReplayTerms field is refused");
    // The schema carries both optional members, the four receive terms, and refuses unknown ones.
    let schema = &ezsdr_radio::document_schemas()["envelope"]["$defs"]["ReplayTerms"];
    assert_eq!(schema["additionalProperties"], json!(false));
    assert!(schema["properties"].get("tx").is_some() && schema["properties"].get("rx").is_some(), "{schema}");
    let rx_schema = &ezsdr_radio::document_schemas()["envelope"]["$defs"]["ReplayRxTerms"];
    assert_eq!(rx_schema["additionalProperties"], json!(false));
    for field in ["record_max_samples", "record_align_samples", "rx_readout_bytes_per_s", "rx_readout_fixed_ns"] {
        assert!(rx_schema["properties"].get(field).is_some(), "{field}");
    }
    assert_eq!(rx_schema["required"].as_array().unwrap().len(), 4);
}

#[test]
fn rm_12_start_rx_on_a_receive_replay_radio() {
    let limits = RecordLimits { max_samples: 1_000, align_samples: 2 };
    let key = |name: &str| Key::parse(name).unwrap();
    let params = |pairs: &[(&str, Value)]| pairs.iter().map(|(name, value)| (key(name), value.clone())).collect::<BTreeMap<Key, Value>>();
    let missing = BTreeMap::new();
    assert_eq!(ezsdr_radio::start_rx_samples(&missing, Some(limits)), Err("RM-12: start_rx on a receive Replay radio needs radio.rx.samples, the samples to record".to_owned()));
    for bad in [Value::from(0), Value::from(-2), Value::from(true)] {
        assert_eq!(
            ezsdr_radio::start_rx_samples(&params(&[("radio.rx.samples", bad.clone())]), Some(limits)),
            Err("RM-12: start_rx radio.rx.samples must be an Int of at least 1".to_owned()),
            "{bad:?}"
        );
    }
    assert_eq!(ezsdr_radio::start_rx_samples(&params(&[("radio.rx.samples", Value::from(1_000_i64))]), Some(limits)), Ok(Some(1_000)));
    assert_eq!(
        ezsdr_radio::start_rx_samples(&params(&[("radio.rx.samples", Value::from(1_002_i64))]), Some(limits)),
        Err("RM-12: start_rx radio.rx.samples 1002 is more than the 1000 samples the device memory holds per channel of this stream (radio.rx.record_max_samples)".to_owned())
    );
    assert_eq!(
        ezsdr_radio::start_rx_samples(&params(&[("radio.rx.samples", Value::from(1_001_i64))]), Some(limits)),
        Err("RM-12: start_rx radio.rx.samples 1001 is more than the 1000 samples the device memory holds per channel of this stream (radio.rx.record_max_samples)".to_owned()),
        "the maximum is checked before the alignment"
    );
    assert_eq!(
        ezsdr_radio::start_rx_samples(&params(&[("radio.rx.samples", Value::from(3_i64))]), Some(limits)),
        Err("RM-12: start_rx radio.rx.samples 3 is not a multiple of 2 (radio.rx.record_align_samples)".to_owned())
    );
    assert_eq!(
        ezsdr_radio::start_rx_samples(&params(&[("radio.now", Value::from(0)), ("radio.rx.samples", Value::from(3_i64))]), Some(limits)),
        Err("RM-12: start_rx takes no param radio.now".to_owned()),
        "an unknown key is refused before the alignment"
    );
    assert_eq!(
        ezsdr_radio::start_rx_samples(&params(&[("radio.now", Value::from(0))]), Some(limits)),
        Err("RM-12: start_rx takes no param radio.now".to_owned()),
        "an unknown key is refused before the missing value"
    );
    // Without record limits the host path is RX-1's: no samples is allowed and there is no bound or alignment.
    assert_eq!(ezsdr_radio::start_rx_samples(&missing, None), Ok(None));
    assert_eq!(ezsdr_radio::start_rx_samples(&params(&[("radio.rx.samples", Value::from(3_i64))]), None), Ok(Some(3)));
}

#[test]
fn rm_10_rx_unread_kind() {
    assert_eq!(ezsdr_radio::kinds::RX_UNREAD, "radio.RX_UNREAD");
    let declarations = ezsdr_radio::vocabulary().event_kinds;
    let unread = declarations.iter().find(|declaration| declaration.kind.as_str() == "radio.RX_UNREAD").expect("radio.RX_UNREAD is declared");
    assert_eq!(unread.severity, Severity::Warning);
    assert_eq!(unread.default, Reaction::MarkArtifact);
    let payload = RxUnreadPayload { lost: 7 };
    assert_payload_round_trip(payload, json!({ "lost": 7 }));
    let schemas = ezsdr_radio::document_schemas();
    let schema = &schemas["rx_unread_payload"];
    assert!(schema["properties"].get("lost").is_some(), "{schema}");
    let committed = std::fs::read_to_string(schemas_dir().join("rx_unread_payload.v1.json")).expect("the committed schema");
    assert!(ezsdr_kernel::schema::drift(&committed, &ezsdr_kernel::schema::render(schema)).is_none());
}

#[test]
fn rm_20_schema_freeze() {
    let update = std::env::var("EZSDR_UPDATE_SCHEMAS").is_ok();
    let problems = ezsdr_kernel::schema::check_committed(&schemas_dir(), &ezsdr_radio::document_schemas(), update, ezsdr_kernel::schema::FROZEN);
    assert!(problems.is_empty(), "RM-20: schema freeze failed:\n{}", problems.join("\n"));
}

fn assert_payload_round_trip<T>(value: T, expected: JsonValue)
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let encoded = serde_json::to_value(&value).unwrap();
    assert_eq!(encoded, expected);
    assert_eq!(serde_json::from_value::<T>(encoded.clone()).unwrap(), value);
    let mut with_extra = encoded;
    with_extra.as_object_mut().unwrap().insert("extra".to_owned(), json!(true));
    assert!(serde_json::from_value::<T>(with_extra).is_err());
}

#[test]
fn rm_22_payloads_round_trip() {
    let target = TimePoint::new(ClockDomainId::local(2), 123);
    let target_json = serde_json::to_value(target).unwrap();
    assert_payload_round_trip(RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 3 }, json!({"cause": "overrun", "lost": 3}));
    assert_payload_round_trip(
        TimeErrorPayload { cause: TimeErrorCause::Late, outcome: TimeErrorOutcome::PlanViolation, late_by_ns: Some(7), target, resumes_at: None, starts_at: None },
        json!({
            "cause": "late",
            "outcome": "plan_violation",
            "late_by_ns": 7,
            "target": target_json
        }),
    );
    assert_payload_round_trip(
        LateCommandPayload { requested: target, applied: Some(TimePoint::new(ClockDomainId::local(2), 124)) },
        json!({
            "requested": target_json,
            "applied": {"domain": {"node": 0, "local": 2}, "ticks": 124}
        }),
    );
    assert_payload_round_trip(
        StartLeadShortPayload { requested: target, configured: TimePoint::new(ClockDomainId::local(2), 100), lead_left_ns: 4_000_000, min_lead_ns: 5_000_000 },
        json!({
            "requested": target_json,
            "configured": {"domain": {"node": 0, "local": 2}, "ticks": 100},
            "lead_left_ns": 4_000_000,
            "min_lead_ns": 5_000_000
        }),
    );
    assert_payload_round_trip(
        CommandRejectedPayload { action: Some(ezsdr_kernel::event::ActionId(7)), kind: "tx_burst".to_owned(), reason: "bad waveform".to_owned() },
        json!({"action": 7, "kind": "tx_burst", "reason": "bad waveform"}),
    );
    assert_payload_round_trip(CommandRejectedPayload { action: None, kind: "tx_burst".to_owned(), reason: "cancelled".to_owned() }, json!({"kind": "tx_burst", "reason": "cancelled"}));
    // VE-3 (radio 1.3.0).
    assert_payload_round_trip(TxUnderflowPayload { cause: TxUnderflowCause::Starved, outcome: TxUnderflowOutcome::Ended, resumes_at: None }, json!({"cause": "starved", "outcome": "ended"}));
    assert_payload_round_trip(TxUnderflowPayload { cause: TxUnderflowCause::Lost, outcome: TxUnderflowOutcome::Ended, resumes_at: None }, json!({"cause": "lost", "outcome": "ended"}));
    assert_payload_round_trip(AlignmentErrorPayload { lost: 12 }, json!({"lost": 12}));
    assert_payload_round_trip(ClockLostPayload { reference: ClockReference::Frequency }, json!({"reference": "frequency"}));
    assert_payload_round_trip(
        TimeErrorPayload { cause: TimeErrorCause::Late, outcome: TimeErrorOutcome::LateAtDevice, late_by_ns: Some(0), target, resumes_at: None, starts_at: None },
        json!({"cause": "late", "outcome": "late_at_device", "late_by_ns": 0, "target": target_json}),
    );
}

#[test]
fn rm_22_late_radiated_and_the_device_cause_are_snake_case() {
    // Replay (8c-1b): a late repeat the device radiated anyway is `late_radiated`; a DRAM underflow is `device`. The old values keep their spelling.
    let target = TimePoint::new(ClockDomainId::UTC, 5);
    assert_payload_round_trip(
        TimeErrorPayload { cause: TimeErrorCause::Late, outcome: TimeErrorOutcome::LateRadiated, late_by_ns: Some(2), target, resumes_at: None, starts_at: None },
        json!({"cause": "late", "outcome": "late_radiated", "late_by_ns": 2, "target": serde_json::to_value(target).unwrap()}),
    );
    assert_payload_round_trip(TxUnderflowPayload { cause: TxUnderflowCause::Device, outcome: TxUnderflowOutcome::Ended, resumes_at: None }, json!({"cause": "device", "outcome": "ended"}));
    for (outcome, text) in [(TimeErrorOutcome::SendAsap, "send_asap"), (TimeErrorOutcome::Drop, "drop"), (TimeErrorOutcome::LateAtDevice, "late_at_device"), (TimeErrorOutcome::Refused, "refused")] {
        assert_eq!(serde_json::to_value(outcome).unwrap(), json!(text));
    }
    assert_eq!(serde_json::to_value(TxUnderflowCause::Starved).unwrap(), json!("starved"));
}

#[test]
fn rm_22_resumes_at_round_trips() {
    // UR-22: `resumes_at` is optional on both payloads: written when a repeat resumes, absent (never `null`) when it ended, and a document without it parses.
    let target = TimePoint::new(ClockDomainId::UTC, 5);
    let at = TimePoint::new(ClockDomainId::UTC, 9);
    let at_json = serde_json::to_value(at).unwrap();
    assert_payload_round_trip(
        TxUnderflowPayload { cause: TxUnderflowCause::Starved, outcome: TxUnderflowOutcome::Resumes, resumes_at: Some(at) },
        json!({"cause": "starved", "outcome": "resumes", "resumes_at": at_json}),
    );
    assert_payload_round_trip(
        TimeErrorPayload { cause: TimeErrorCause::Late, outcome: TimeErrorOutcome::LateAtDevice, late_by_ns: Some(1), target, resumes_at: Some(at), starts_at: None },
        json!({"cause": "late", "outcome": "late_at_device", "late_by_ns": 1, "target": serde_json::to_value(target).unwrap(), "resumes_at": at_json}),
    );
    assert!(serde_json::to_value(TxUnderflowPayload { cause: TxUnderflowCause::Lost, outcome: TxUnderflowOutcome::Ended, resumes_at: None }).unwrap().get("resumes_at").is_none());
    assert!(serde_json::from_value::<TxUnderflowPayload>(json!({"cause": "starved", "resumes_at": null, "extra": 1})).is_err(), "unknown fields stay refused");
}

#[test]
fn rm_22_what_is_not_known_is_absent() {
    let target = TimePoint::new(ClockDomainId::UTC, 5);
    let target_json = serde_json::to_value(target).unwrap();
    assert_payload_round_trip(
        TimeErrorPayload { cause: TimeErrorCause::UnclosedBurst, outcome: TimeErrorOutcome::Refused, late_by_ns: None, target, resumes_at: None, starts_at: None },
        json!({"cause": "unclosed_burst", "outcome": "refused", "target": target_json}),
    );
    assert_payload_round_trip(
        TimeErrorPayload { cause: TimeErrorCause::Late, outcome: TimeErrorOutcome::SendAsap, late_by_ns: Some(1), target, resumes_at: None, starts_at: Some(target) },
        json!({"cause": "late", "outcome": "send_asap", "late_by_ns": 1, "target": target_json, "starts_at": target_json}),
    );
    assert_payload_round_trip(LateCommandPayload { requested: target, applied: None }, json!({"requested": target_json}));
    assert_payload_round_trip(TxUnderflowPayload { cause: TxUnderflowCause::Lost, outcome: TxUnderflowOutcome::Unknown, resumes_at: None }, json!({"cause": "lost", "outcome": "unknown"}));
    assert!(serde_json::from_value::<TxUnderflowPayload>(json!({"cause": "lost"})).is_err(), "the outcome is always told");
}

#[test]
fn rm_22_a_time_error_payload_names_no_action() {
    // The field was never set by a Provider (#128, U13): a document that carries `action` is refused, and the schema does not offer it.
    let target = serde_json::to_value(TimePoint::new(ClockDomainId::UTC, 5)).unwrap();
    let document = json!({"cause": "late", "outcome": "late_at_device", "late_by_ns": 1, "target": target});
    assert!(serde_json::from_value::<TimeErrorPayload>(document.clone()).is_ok(), "the document without it parses");
    let mut with_action = document;
    with_action.as_object_mut().unwrap().insert("action".to_owned(), json!(7));
    assert!(serde_json::from_value::<TimeErrorPayload>(with_action).is_err(), "`action` is an unknown field");
    assert!(ezsdr_radio::document_schemas()["time_error_payload"]["properties"].get("action").is_none(), "the schema has no `action` property");
}

#[test]
fn rm_22_late_at_device_is_snake_case() {
    assert_eq!(serde_json::to_value(TimeErrorOutcome::LateAtDevice).unwrap(), json!("late_at_device"));
}

#[test]
fn rm_24_the_hot_form_round_trips() {
    let overrun = RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 50_000 };
    // Pinned byte for byte: this layout is the contract a hardware Provider meets.
    assert_eq!(overrun.to_hot(), [0, 0x50, 0xc3, 0, 0, 0, 0, 0, 0]);
    for payload in [overrun, RxOverflowPayload { cause: RxOverflowCause::Sequence, lost: u64::MAX }, RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 0 }] {
        let bytes = payload.to_hot();
        assert_eq!(bytes.len(), 9);
        assert_eq!(RxOverflowPayload::from_hot(&bytes), Ok(payload));
    }
    let bytes = overrun.to_hot();
    assert!(RxOverflowPayload::from_hot(&bytes[..8]).unwrap_err().starts_with("RM-24"));
    for length in [10, 17] {
        let mut long = bytes.to_vec();
        long.resize(length, 0);
        assert!(RxOverflowPayload::from_hot(&long).unwrap_err().starts_with("RM-24"));
    }
    let mut bad_cause = bytes;
    bad_cause[0] = 2;
    assert!(RxOverflowPayload::from_hot(&bad_cause).unwrap_err().starts_with("RM-24"));
}

#[test]
fn rm_24_a_delivered_payload_is_the_object() {
    let payload = RxOverflowPayload { cause: RxOverflowCause::Sequence, lost: 2_000 };
    assert_eq!(RxOverflowPayload::from_payload(&serde_json::to_value(payload).unwrap()), Ok(payload));
    // Neither the hot bytes nor the object's members in order stand for it (RS-32d).
    let bytes = JsonValue::Array(payload.to_hot().iter().map(|byte| json!(byte)).collect());
    for refused in [bytes, json!(["sequence", 2_000]), json!("overrun"), json!({"cause": "overrun", "lost": 3, "restart_gap_ns": 50})] {
        assert!(RxOverflowPayload::from_payload(&refused).unwrap_err().starts_with("RM-24"), "{refused}");
    }
}

#[test]
fn rm_17_reported_losses_make_one_payload_for_the_block_jump() {
    use ezsdr_radio::payloads::rx_overflow_payload;

    assert_eq!(rx_overflow_payload(&[], Some(5)), None);
    assert_eq!(rx_overflow_payload(&[RxOverflowCause::Overrun], None), None);
    // RM-17: a loss of 0 produces no event.
    assert_eq!(rx_overflow_payload(&[RxOverflowCause::Overrun], Some(0)), None);
    assert_eq!(rx_overflow_payload(&[RxOverflowCause::Sequence], Some(0)), None);
    assert_eq!(rx_overflow_payload(&[RxOverflowCause::Sequence], Some(5)), Some(RxOverflowPayload { cause: RxOverflowCause::Sequence, lost: 5 }));
    assert_eq!(rx_overflow_payload(&[RxOverflowCause::Sequence, RxOverflowCause::Overrun, RxOverflowCause::Overrun], Some(12)), Some(RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 12 }),);
    assert_eq!(rx_overflow_payload(&[RxOverflowCause::Overrun, RxOverflowCause::Sequence], Some(12)), Some(RxOverflowPayload { cause: RxOverflowCause::Overrun, lost: 12 }),);
}

#[test]
fn rm_19_a_gain_exactly_at_the_limit_and_integer_values_are_admitted() {
    let empty = BTreeMap::new();
    let at_max = radio_configuration(&tx_values(1, 2_450_000_000.0, 20.0));
    for stage in [CheckStage::Validate, CheckStage::Prepare] {
        assert!(run_check(base_rf_envelope(), &at_max, &empty, stage).is_empty(), "{stage:?}");
    }
    assert!(run_check(base_rf_envelope(), &empty, &at_max, CheckStage::Runtime).is_empty(), "runtime");
    let mut integers = tx_values(1, 0.0, 0.0);
    integers[1].1 = Value::from(2_450_000_000_i64);
    integers[2].1 = Value::from(20_i64);
    assert!(run_check(base_rf_envelope(), &radio_configuration(&integers), &empty, CheckStage::Prepare).is_empty());
}

#[test]
fn rm_13_the_mark_stands_alone() {
    // RM-13: the on-time mark is for a repeat under `send_asap_and_flag` and a finite burst under `drop_and_flag`, and for nothing else.
    let mark = |name: &str| BTreeMap::from([(Key::parse(name).unwrap(), Value::from("on_time".to_owned()))]);
    let policies = [LatePolicy::SendAsapAndFlag, LatePolicy::DropAndFlag, LatePolicy::RejectAtPlan];
    let taken: Vec<_> = [true, false]
        .into_iter()
        .flat_map(|repeat| policies.map(|policy| (repeat, policy)))
        .filter(|&(repeat, policy)| ezsdr_radio::staging::is_on_time(repeat, policy, &mark("radio.tx.start")))
        .collect();
    assert_eq!(taken, [(true, LatePolicy::SendAsapAndFlag), (false, LatePolicy::DropAndFlag)]);
    for (repeat, policy) in taken {
        assert!(!ezsdr_radio::staging::is_on_time(repeat, policy, &mark("radio.repeat_operation")));
        let mut two = mark("radio.tx.start");
        two.extend(mark("radio.other"));
        assert!(!ezsdr_radio::staging::is_on_time(repeat, policy, &two));
    }
}

#[test]
fn rm_14_the_on_time_refusal_rounds_the_lateness_up_to_the_microsecond() {
    for (late_ns, ms) in [(1, "0.001"), (1_000, "0.001"), (1_001, "0.002"), (1_000_000, "1.000")] {
        assert!(ezsdr_radio::staging::on_time_refusal(late_ns).contains(&format!("the radio is {ms} ms too late")), "{late_ns}");
    }
}

/// One transmit channel in stream 0 at `frequency_hz`, at `rate_hz` when given.
fn radiating(frequency_hz: f64, rate_hz: Option<f64>) -> BTreeMap<Ident, BTreeMap<Key, Value>> {
    let mut values = vec![("radio.tx.c0.stream", Value::from(0_i64)), ("radio.tx.c0.frequency_hz", Value::num(frequency_hz).unwrap())];
    if let Some(rate) = rate_hz {
        values.push(("radio.tx.s0.sample_rate_hz", Value::num(rate).unwrap()));
    }
    radio_configuration(&values)
}

fn bands(ends: &[(f64, f64)]) -> JsonValue {
    json!({ "allowed_bands": ends.iter().map(|(lo, hi)| json!({"lo_hz": lo, "hi_hz": hi})).collect::<Vec<_>>() })
}

fn reasons(section: JsonValue, configuration: &BTreeMap<Ident, BTreeMap<Key, Value>>, stage: CheckStage) -> Vec<String> {
    let empty = BTreeMap::new();
    let (effective, proposed) = if stage == CheckStage::Runtime { (&empty, configuration) } else { (configuration, &empty) };
    run_check(section, effective, proposed, stage).into_iter().map(|violation| violation.reason).collect()
}

#[test]
fn rm_19_the_range_a_channel_radiates_is_judged() {
    let ism = || bands(&[(2.4e9, 2.48e9)]);
    for stage in [CheckStage::Validate, CheckStage::Prepare, CheckStage::Runtime] {
        // Exactly on each edge.
        assert!(reasons(ism(), &radiating(2.47e9, Some(20e6)), stage).is_empty(), "{stage:?}");
        assert!(reasons(ism(), &radiating(2.41e9, Some(20e6)), stage).is_empty(), "{stage:?}");
        // The upper end alone leaves the band; the carrier is inside it.
        assert_eq!(
            reasons(ism(), &radiating(2.48e9, Some(20e6)), stage),
            ["RM-19: radio: transmit channel 0 at 2.48 GHz and 20 MS/s radiates from 2.47 to 2.49 GHz; allowed is 2.4 to 2.48 GHz: use a centre of at most 2.47 GHz"],
            "{stage:?}"
        );
        assert_eq!(
            reasons(ism(), &radiating(2.4e9, Some(1e6)), stage),
            ["RM-19: radio: transmit channel 0 at 2.4 GHz and 1 MS/s radiates from 2.3995 to 2.4005 GHz; allowed is 2.4 to 2.48 GHz: use a centre of at least 2.4005 GHz"],
            "{stage:?}"
        );
        // Wider than every band: no centre is offered.
        assert_eq!(
            reasons(ism(), &radiating(2.44e9, Some(100e6)), stage),
            ["RM-19: radio: transmit channel 0 at 2.44 GHz and 100 MS/s radiates from 2.39 to 2.49 GHz; allowed is 2.4 to 2.48 GHz: no allowed band is 100 MHz wide: use a lower rate"],
            "{stage:?}"
        );
        // Two bands that touch or overlap count as one, in either order; a gap between them does not.
        for touching in [bands(&[(2.44e9, 2.48e9), (2.4e9, 2.44e9)]), bands(&[(2.4e9, 2.45e9), (2.43e9, 2.48e9)])] {
            assert!(reasons(touching, &radiating(2.44e9, Some(20e6)), stage).is_empty(), "{stage:?}");
        }
        assert_eq!(
            reasons(bands(&[(2.4e9, 2.439e9), (2.441e9, 2.48e9)]), &radiating(2.44e9, Some(20e6)), stage),
            ["RM-19: radio: transmit channel 0 at 2.44 GHz and 20 MS/s radiates from 2.43 to 2.45 GHz; allowed is 2.4 to 2.439 GHz and 2.441 to 2.48 GHz: use a centre of at most 2.429 GHz"],
            "{stage:?}"
        );
    }
    // Two channels of one stream take its one rate; the refusal names the channel that is out.
    let two = radio_configuration(&[
        ("radio.tx.c0.stream", Value::from(0_i64)),
        ("radio.tx.c0.frequency_hz", Value::num(2.44e9).unwrap()),
        ("radio.tx.c1.stream", Value::from(0_i64)),
        ("radio.tx.c1.frequency_hz", Value::num(2.475e9).unwrap()),
        ("radio.tx.s0.sample_rate_hz", Value::num(20e6).unwrap()),
    ]);
    let refused = reasons(ism(), &two, CheckStage::Prepare);
    assert!(refused.len() == 1 && refused[0].contains("transmit channel 1 at 2.475 GHz and 20 MS/s"), "{refused:?}");
}

#[test]
fn rm_19_a_rate_the_configuration_lacks_does_not_pass_silently() {
    // At `validate` the configuration holds only what the Spec wrote, so the carrier is judged and `prepare` judges the width; later a missing rate is refused.
    let ism = || bands(&[(2.4e9, 2.48e9)]);
    assert!(reasons(ism(), &radiating(2.48e9, None), CheckStage::Validate).is_empty());
    assert_eq!(reasons(ism(), &radiating(2.49e9, None), CheckStage::Validate).len(), 1);
    for stage in [CheckStage::Prepare, CheckStage::Runtime] {
        assert_eq!(
            reasons(ism(), &radiating(2.44e9, None), stage),
            ["RM-19: radio: transmit channel 0: radio.tx.s0.sample_rate_hz is not in the configuration, so the range it radiates is unknown"],
            "{stage:?}"
        );
    }
}

#[test]
fn rm_19_a_rate_that_is_no_rate_is_a_violation_of_its_own_key() {
    for rate in [Value::num(-10e9).unwrap(), Value::from("20e6".to_owned()), Value::from(true)] {
        let mut configuration = radiating(5e9, None);
        configuration.values_mut().for_each(|values| drop(values.insert(Key::parse("radio.tx.s0.sample_rate_hz").unwrap(), rate.clone())));
        for stage in [CheckStage::Validate, CheckStage::Prepare] {
            let violations = run_check(bands(&[(2.4e9, 2.48e9)]), &configuration, &BTreeMap::new(), stage);
            assert_eq!(violations.len(), 1, "{rate} {stage:?}: {violations:?}");
            assert_eq!(violations[0].key.as_ref().unwrap().as_str(), "radio.tx.s0.sample_rate_hz");
        }
    }
}

/// The frequency a refusal offers, in Hz.
fn offered(reason: &str) -> Option<f64> {
    let rest = reason.split_once("use a centre of at ")?.1;
    let mut words = rest.split_whitespace().skip(1);
    let value: f64 = words.next()?.parse().unwrap();
    Some(format!("{value}e{}", if words.next()?.starts_with("GHz") { 9 } else { 6 }).parse().unwrap())
}

#[test]
fn rm_19_the_offered_centre_fits_when_typed_back() {
    for (lo, hi) in [(2.4e9, 2.48e9), (999e6, 1001e6), (2_400_000_000.3, 2_480_000_000.7), (100e6, 400e6)] {
        for rate in [1e6, 2e6, 19.5e6, 200e6 / 3.0, 200e6 / 7.0, 200e6 / 9.0, 12.5e6] {
            if rate > hi - lo - 2.0 {
                continue;
            }
            for asked in [lo - 30e6, hi + 30e6] {
                let refused = reasons(bands(&[(lo, hi)]), &radiating(asked, Some(rate)), CheckStage::Prepare);
                let centre = offered(&refused[0]).unwrap_or_else(|| panic!("{refused:?}"));
                let again = reasons(bands(&[(lo, hi)]), &radiating(centre, Some(rate)), CheckStage::Prepare);
                assert!(again.is_empty(), "{lo} {hi} {rate}: {centre}: {again:?}");
                assert!(!refused[0].contains("or a lower rate"), "a carrier outside every band: {refused:?}");
            }
        }
    }
}

#[test]
fn rm_19_a_lower_rate_is_offered_only_where_one_helps() {
    let ism = || bands(&[(2.4e9, 2.48e9)]);
    let one = |frequency, rate| reasons(ism(), &radiating(frequency, Some(rate)), CheckStage::Prepare).remove(0);
    assert!(one(2.479e9, 20e6).ends_with("use a centre of at most 2.47 GHz or a lower rate"));
    assert!(one(2.48e9, 20e6).ends_with("use a centre of at most 2.47 GHz"), "on the edge no rate fits");
    assert!(one(2.44e9, 100e6).ends_with("no allowed band is 100 MHz wide: use a lower rate"));
    assert!(one(1e9, 100e6).ends_with("no allowed band is 100 MHz wide: use a lower rate and a centre inside a band"));
}

#[test]
fn rm_19_what_lies_below_0_hz_comes_out_above_it() {
    let base = || bands(&[(0.0, 30e6)]);
    for frequency in [0.0, 0.2e6, -0.2e6] {
        assert!(reasons(base(), &radiating(frequency, Some(1e6)), CheckStage::Prepare).is_empty(), "{frequency}");
    }
    assert!(reasons(base(), &radiating(0.0, Some(60e6)), CheckStage::Prepare).is_empty());
    assert!(reasons(base(), &radiating(0.0, Some(62e6)), CheckStage::Prepare)[0].contains("radiates from 0 to 31 MHz"));
    // The fold takes the larger side.
    assert!(reasons(base(), &radiating(-20e6, Some(62e6)), CheckStage::Prepare)[0].contains("radiates from 0 to 51 MHz"));
    // A range that only touches 0 Hz or lies wholly below it folds too.
    for frequency in [-0.5e6, -10e6] {
        assert!(reasons(base(), &radiating(frequency, Some(1e6)), CheckStage::Prepare).is_empty(), "{frequency}");
    }
    assert!(reasons(base(), &radiating(-50e6, Some(2e6)), CheckStage::Prepare)[0].contains("radiates from 49 to 51 MHz"));
    // 0 Hz is inside a band from 0, so a lower rate alone helps there.
    assert!(reasons(base(), &radiating(0.0, Some(62e6)), CheckStage::Prepare)[0].ends_with("no allowed band is 62 MHz wide: use a lower rate"));
    // What counts is where the carrier comes out.
    assert!(reasons(base(), &radiating(-10e6, Some(62e6)), CheckStage::Prepare)[0].ends_with("no allowed band is 62 MHz wide: use a lower rate"));
    // A band written from below 0 Hz is one from 0.
    assert!(reasons(bands(&[(-1e6, 30e6)]), &radiating(40e6, Some(60e6)), CheckStage::Prepare)[0].contains("use a centre of at most 0 MHz"));
}

#[test]
fn rm_19_bands_are_merged_exactly_in_any_order() {
    // Out of order, and one inside another.
    let nested = || bands(&[(2.44e9, 2.48e9), (2.4e9, 2.46e9), (2.41e9, 2.42e9)]);
    assert!(reasons(nested(), &radiating(2.44e9, Some(80e6)), CheckStage::Prepare).is_empty());
    let inside = || bands(&[(2.4e9, 2.48e9), (2.41e9, 2.42e9)]);
    assert!(reasons(inside(), &radiating(2.47e9, Some(20e6)), CheckStage::Prepare).is_empty());
    // A gap within the Kernel's tolerance is still a gap, at `validate` too.
    let gap = bands(&[(2.4e9, 2.44e9), (2.44e9 + 1e-3, 2.48e9)]);
    assert_eq!(reasons(gap, &radiating(2.44e9, Some(20e6)), CheckStage::Validate).len(), 1);
}

#[test]
fn rm_44_every_state_by_every_word() {
    use StartOutcome::{NotStarted, Planned, Refused, Started, Uncertain};
    #[derive(Clone, Copy, Debug)]
    enum Word {
        Book,
        Doubt,
        End,
        Begin,
        Plan,
        Lose,
        EndReceived,
    }
    const A: ActionId = ActionId(7);
    // The words that lead to each state; `None`: the Action never asked.
    let received: Option<&[Word]> = Some(&[]);
    let booked: Option<&[Word]> = Some(&[Word::Book]);
    let doubt: Option<&[Word]> = Some(&[Word::Book, Word::Doubt]);
    let unasked: Option<&[Word]> = None;
    fn say(starts: &mut AskedStarts, word: Word) -> Option<StartOutcome> {
        match word {
            Word::Book => starts.book(A),
            Word::Doubt => starts.doubt(A),
            Word::End => return starts.end(A),
            Word::Begin => return starts.begin(A),
            Word::Plan => return starts.plan(A),
            Word::EndReceived => return starts.end_received(A),
            Word::Lose => {
                let taken = starts.lose();
                assert!(taken.is_empty() || taken == [A], "{taken:?}");
                return taken.first().map(|_| Uncertain);
            }
        }
        None
    }
    // (state, word, its answer, what an `end` afterwards answers: that shows the state left).
    let cases = [
        (received, Word::Book, None, Some(NotStarted)),
        (received, Word::EndReceived, Some(Refused), None),
        (booked, Word::EndReceived, None, Some(NotStarted)),
        (doubt, Word::EndReceived, None, Some(Uncertain)),
        (unasked, Word::EndReceived, None, None),
        (received, Word::Doubt, None, Some(Refused)),
        (received, Word::End, Some(Refused), None),
        (received, Word::Begin, None, Some(Refused)),
        (received, Word::Plan, Some(Planned), None),
        (received, Word::Lose, None, Some(Refused)),
        (booked, Word::Book, None, Some(NotStarted)),
        (booked, Word::Doubt, None, Some(Uncertain)),
        (booked, Word::End, Some(NotStarted), None),
        (booked, Word::Begin, Some(Started), None),
        (booked, Word::Plan, None, Some(NotStarted)),
        (booked, Word::Lose, Some(Uncertain), None),
        (doubt, Word::Book, None, Some(Uncertain)),
        (doubt, Word::Doubt, None, Some(Uncertain)),
        (doubt, Word::End, Some(Uncertain), None),
        (doubt, Word::Begin, Some(Started), None),
        (doubt, Word::Plan, None, Some(Uncertain)),
        (doubt, Word::Lose, Some(Uncertain), None),
        (unasked, Word::Book, None, None),
        (unasked, Word::Doubt, None, None),
        (unasked, Word::End, None, None),
        (unasked, Word::Begin, None, None),
        (unasked, Word::Plan, None, None),
        (unasked, Word::Lose, None, None),
    ];
    for (row, (path, word, answer, left)) in cases.into_iter().enumerate() {
        let mut starts = AskedStarts::default();
        if let Some(path) = path {
            starts.ask(A);
            for &step in path {
                assert_eq!(say(&mut starts, step), None, "row {row}: the way to the state answers nothing");
            }
        }
        assert_eq!(say(&mut starts, word), answer, "row {row}: {word:?}");
        assert_eq!(starts.end(A), left, "row {row}: the state after {word:?}");
    }

    let [received, booked, doubt, unasked, answered] = [1, 2, 3, 4, 5].map(ActionId);
    let mut starts = AskedStarts::default();
    for action in [received, booked, doubt, answered] {
        starts.ask(action);
    }
    for action in [booked, doubt, unasked, answered] {
        starts.book(action);
    }
    starts.doubt(doubt);
    assert_eq!(starts.begin(answered), Some(Started));
    assert_eq!(starts.lose(), [booked, doubt]);
    assert_eq!(starts.lose(), []);
    assert_eq!([received, booked, doubt, unasked, answered].map(|action| starts.end(action)), [Some(Refused), None, None, None, None]);
}

#[test]
fn rm_44_the_question_is_a_bool() {
    let key = |name: &str| Key::parse(name).unwrap();
    let mark = (key("radio.tx.start"), Value::from("switch".to_owned()));
    let samples = (key("radio.rx.samples"), Value::from(10));
    for other in [None, Some(mark), Some(samples)] {
        for (question, expected) in [(Some(Value::from(true)), true), (Some(Value::from(false)), false), (None, false)] {
            let rest: BTreeMap<Key, Value> = other.iter().cloned().collect();
            let mut params = rest.clone();
            params.extend(question.map(|value| (key("radio.report_start"), value)));
            assert_eq!(take_report_start(&mut params), Ok(expected), "{params:?}");
            assert_eq!(params, rest, "only the question is taken out");
        }
    }
    let refusal = "RM-44: radio.report_start must be a Bool: write true to be told what became of the start, or false, or leave it out";
    for bad in [Value::from(1), Value::from("true".to_owned())] {
        let mut params = BTreeMap::from([(key("radio.report_start"), bad.clone())]);
        assert_eq!(take_report_start(&mut params), Err(refusal.to_owned()), "{bad:?}");
    }
}

#[test]
fn rm_44_the_answer_s_form() {
    let at = TimePoint::new(ClockDomainId::UTC, 9);
    let at_json = serde_json::to_value(at).unwrap();
    assert_payload_round_trip(StartResultPayload { action: ActionId(7), outcome: StartOutcome::Started, at: Some(at) }, json!({"action": 7, "outcome": "started", "at": at_json}));
    for (outcome, text) in [(StartOutcome::Planned, "planned"), (StartOutcome::Refused, "refused"), (StartOutcome::NotStarted, "not_started"), (StartOutcome::Uncertain, "uncertain")] {
        assert_payload_round_trip(StartResultPayload { action: ActionId(7), outcome, at: None }, json!({"action": 7, "outcome": text}));
    }
    let schema = &ezsdr_radio::document_schemas()["start_result_payload"];
    assert_eq!(schema["required"], json!(["action", "outcome"]), "{schema}");
}
