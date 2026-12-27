use ezsdr_kernel::spec::{Ident, Key, Scalar, Value};
use ezsdr_kernel::stream::Direction;
use ezsdr_radio::channels::{self, Description};
use ezsdr_radio::device::Grid;
use ezsdr_radio::measurement;
use ezsdr_radio::measurement::{GridValue, Load, Record, Source, StreamCondition, StreamRef, ValueRecord, Worst, compare};
use serde_json::{Value as JsonValue, json};

const FIXTURE: &str = include_str!("fixtures/measurement/records/valid.json");
const INVALID_COMPARISONS: &str = include_str!("fixtures/measurement/invalid-comparisons.json");

fn fixture_record() -> Record {
    serde_json::from_str(FIXTURE).expect("the checked-in measurement fixture is valid")
}

fn description(record: &Record) -> Description {
    let layout = channels::from_selector(&record.selector).expect("the fixture selector is valid");
    Description::new(&layout, 2_000)
}

fn key_of(value: &ValueRecord) -> &str {
    match value {
        ValueRecord::Measured { key, .. } | ValueRecord::Unmeasured { key, .. } => key.as_str(),
    }
}

fn set_worst(record: &mut Record, name: &str, worst: Worst) {
    let Some(ValueRecord::Measured { worst: value, .. }) = record.values.iter_mut().find(|value| key_of(value) == name) else {
        panic!("fixture has no measured value for {name}");
    };
    *value = worst;
}

fn assert_clear(record: &Record, description: &Description) {
    let violations = compare(record, description);
    assert!(violations.is_empty(), "{}", violations.iter().map(|v| format!("{}: {}", v.key, v.reason)).collect::<Vec<_>>().join("\n"));
}

fn assert_rejected(record: &Record, description: &Description, key: &str, reason: &str) {
    let violations = compare(record, description);
    assert!(violations.iter().any(|violation| violation.key == key && violation.reason.contains(reason)), "expected {key} / {reason:?}, got {violations:?}");
}

#[test]
fn rm_35_measurement_fixture_round_trips_and_accepts_unmeasured_values() {
    let record = fixture_record();
    let encoded = serde_json::to_value(&record).unwrap();
    assert_eq!(serde_json::from_value::<Record>(encoded).unwrap(), record);
    assert_eq!(record.load, Load::None);
    assert!(record.values.iter().any(|value| matches!(value, ValueRecord::Unmeasured { .. })));
    assert_clear(&record, &description(&record));
}

#[test]
fn rm_35_each_value_rule_accepts_equal_or_stricter_claims_and_rejects_looser_ones() {
    let mut record = fixture_record();
    let description = description(&record);

    let key = "radio.timing.startup_latency_ns";
    set_worst(&mut record, key, Worst::Number(2_000_000_000.0));
    assert_clear(&record, &description);
    set_worst(&mut record, key, Worst::Number(2_000_000_001.0));
    assert_rejected(&record, &description, key, "below measured");
    set_worst(&mut record, key, Worst::Number(1_999_999_999.0));
    assert_clear(&record, &description);

    let key = "radio.tx.repeat_max_samples";
    // A host radio declares 4_294_967_295 on both Providers: that measured is clear, one less is not, one more is.
    set_worst(&mut record, key, Worst::Number(4_294_967_295.0));
    assert_clear(&record, &description);
    set_worst(&mut record, key, Worst::Number(4_294_967_294.0));
    assert_rejected(&record, &description, key, "exceeds measured");
    set_worst(&mut record, key, Worst::Number(4_294_967_296.0));
    assert_clear(&record, &description);

    let key = "radio.rx.c0.frequency_hz";
    set_worst(&mut record, key, Worst::Grid(GridValue::Step { lo: 10_000_000.0, hi: 6_000_000_000.0, step: 1.0 }));
    assert_clear(&record, &description);
    set_worst(&mut record, key, Worst::Grid(GridValue::Step { lo: 10_000_000.0, hi: 6_000_000_000.0, step: 2.0 }));
    assert_rejected(&record, &description, key, "not a subset");
    set_worst(&mut record, key, Worst::Grid(GridValue::Step { lo: 9_999_999.0, hi: 6_000_000_001.0, step: 1.0 }));
    assert_clear(&record, &description);

    let key = "radio.rx.c0.antenna";
    set_worst(&mut record, key, Worst::Texts(vec!["RX2".to_owned(), "TX/RX".to_owned()]));
    assert_clear(&record, &description);
    set_worst(&mut record, key, Worst::Texts(vec!["RX2".to_owned()]));
    assert_rejected(&record, &description, key, "not a subset");
    set_worst(&mut record, key, Worst::Texts(vec!["RX2".to_owned(), "TX/RX".to_owned(), "A".to_owned()]));
    assert_clear(&record, &description);

    let key = "radio.tx.repeat_align_samples";
    // A host radio declares an alignment of 1: only a measured 1 is a divisor of it.
    set_worst(&mut record, key, Worst::Number(1.0));
    assert_clear(&record, &description);
    set_worst(&mut record, key, Worst::Number(2.0));
    assert_rejected(&record, &description, key, "not a positive multiple");
    set_worst(&mut record, key, Worst::Number(3.0));
    assert_rejected(&record, &description, key, "not a positive multiple");
    set_worst(&mut record, key, Worst::Number(1.0));

    let key = "radio.rx.c0.phase_behavior_on_retune";
    // RM-9: the profile declares `random`, so the rule is tried on a description that claims more.
    let mut claims = description.clone();
    claims.rx[0].phase_behavior_on_retune = "random_unless_timed_tune".to_owned();
    set_worst(&mut record, key, Worst::Text("random_unless_timed_tune".to_owned()));
    assert_clear(&record, &claims);
    set_worst(&mut record, key, Worst::Text("deterministic".to_owned()));
    assert_clear(&record, &claims);
    set_worst(&mut record, key, Worst::Text("random".to_owned()));
    assert_rejected(&record, &claims, key, "stronger");
    set_worst(&mut record, key, Worst::Text("random_unless_timed_tune".to_owned()));

    let key = "radio.full_duplex";
    let mut conservative = description.clone();
    conservative.full_duplex = false;
    assert_clear(&record, &conservative);
    set_worst(&mut record, key, Worst::Boolean(false));
    assert_rejected(&record, &description, key, "claims true");
    set_worst(&mut record, key, Worst::Boolean(true));

    let key = "radio.hardware_time";
    let mut conservative = description.clone();
    conservative.hardware_time = false;
    assert_clear(&record, &conservative);
    set_worst(&mut record, key, Worst::Boolean(false));
    assert_rejected(&record, &description, key, "claims true");
    set_worst(&mut record, key, Worst::Boolean(true));

    let key = "radio.perf.rx_bytes_per_s";
    set_worst(&mut record, key, Worst::Number(99_999_999.0));
    assert_rejected(&record, &description, key, "exceeds measured");
    set_worst(&mut record, key, Worst::Number(100_000_001.0));
    assert_clear(&record, &description);
    set_worst(&mut record, key, Worst::Number(100_000_000.0));

    let key = "radio.perf.wire_bytes_per_sample";
    set_worst(&mut record, key, Worst::Number(4.0));
    assert_clear(&record, &description);
    set_worst(&mut record, key, Worst::Number(5.0));
    assert_rejected(&record, &description, key, "differs from measured");
}

#[test]
fn rm_35_invalid_comparison_fixture_is_rejected_for_each_rule() {
    let record: Record = serde_json::from_str(INVALID_COMPARISONS).expect("the invalid comparison fixture is a valid record");
    let violations = compare(&record, &description(&record));
    for (key, reason) in [
        ("radio.full_duplex", "claims true"),
        ("radio.timing.startup_latency_ns", "below measured"),
        ("radio.tx.repeat_max_samples", "exceeds measured"),
        ("radio.rx.c0.frequency_hz", "not a subset"),
        ("radio.rx.c0.antenna", "not a subset"),
        ("radio.rx.s0.sample_rate_hz", "not a subset"),
        ("radio.tx.repeat_align_samples", "not a positive multiple"),
        ("radio.rx.c0.phase_behavior_on_retune", "unknown phase-behavior guarantee"),
        ("radio.perf.wire_bytes_per_sample", "differs from measured"),
    ] {
        assert!(violations.iter().any(|violation| violation.key == key && violation.reason.contains(reason)), "expected {key} / {reason:?}, got {violations:?}");
    }
}

#[test]
fn rm_35_a_removed_timing_key_is_an_unknown_capability_key() {
    let mut record = fixture_record();
    let description = description(&record);
    for key in ["radio.timing.command_queue_depth", "radio.timing.release_window_ns"] {
        record.values.push(ValueRecord::Measured { key: Key::parse(key).unwrap(), worst: Worst::Number(1.0), trials: 1, condition: "baseline".to_owned(), test: "fixture".to_owned() });
        assert_rejected(&record, &description, key, "unknown Radio Model capability key");
        record.values.pop();
    }
}

#[test]
fn rm_35_stream_rate_grid_containment_is_checked() {
    let mut record = fixture_record();
    let desc = description(&record);
    let key = Key::parse("radio.rx.s0.sample_rate_hz").unwrap();
    let profile_grid = measurement::profile_values(&desc).remove(&key).unwrap();
    let index = record.values.iter().position(|value| key_of(value) == key.as_str()).unwrap();
    record.values[index] = ValueRecord::Measured { key: key.clone(), worst: profile_grid.clone(), trials: 1, condition: "baseline".to_owned(), test: "fixture".to_owned() };
    assert_clear(&record, &desc);

    let Worst::Grid(GridValue::Values { mut values }) = profile_grid else {
        panic!("the X3xx stream rate profile is a finite Values grid");
    };
    let middle = values.len() / 2;
    values.remove(middle);
    set_worst(&mut record, key.as_str(), Worst::Grid(GridValue::Values { values }));
    assert_rejected(&record, &desc, key.as_str(), "not a subset");
}

#[test]
fn rm_35_step_and_values_grids_compare_by_all_members() {
    let mut record = fixture_record();
    let mut desc = description(&record);
    desc.rx[0].frequency = Grid::Step { lo: 1.0, hi: 5.0, step: 1.0 };
    let frequency = "radio.rx.c0.frequency_hz";
    set_worst(&mut record, frequency, Worst::Grid(GridValue::Values { values: vec![1.0, 3.0, 5.0] }));
    assert_rejected(&record, &desc, frequency, "not a subset");
    set_worst(&mut record, frequency, Worst::Grid(GridValue::Values { values: vec![1.0, 2.0, 3.0, 4.0, 5.0] }));
    assert_clear(&record, &desc);

    desc.rates = Grid::Values(vec![1_000_000.0, 3_000_000.0, 5_000_000.0]);
    let rate = Key::parse("radio.rx.s0.sample_rate_hz").unwrap();
    let index = record.values.iter().position(|value| key_of(value) == rate.as_str()).unwrap();
    record.values[index] = ValueRecord::Measured {
        key: rate.clone(),
        worst: Worst::Grid(GridValue::Step { lo: 1_000_000.0, hi: 5_000_000.0, step: 0.0 }),
        trials: 1,
        condition: "baseline".to_owned(),
        test: "fixture".to_owned(),
    };
    assert_clear(&record, &desc);
    set_worst(&mut record, rate.as_str(), Worst::Grid(GridValue::Step { lo: 1_000_000.0, hi: 5_000_000.0, step: 4_000_000.0 }));
    assert_rejected(&record, &desc, rate.as_str(), "not a subset");
}

#[test]
fn rm_35_a_measured_frequency_sweep_passes_or_fails_the_profile_grid_by_its_ends_and_step() {
    // The OBX's profile grid, 10 MHz to 8.4 GHz in 1 Hz steps, against what a stage 3c-2c sweep measures.
    let mut record = fixture_record();
    let mut desc = description(&record);
    desc.rx[0].frequency = Grid::Step { lo: 10_000_000.0, hi: 8_400_000_000.0, step: 1.0 };
    let (frequency, step) = ("radio.rx.c0.frequency_hz", "radio.rx.c0.frequency_step_hz");
    set_worst(&mut record, frequency, Worst::Grid(GridValue::Step { lo: 10_000_000.0, hi: 8_400_000_000.0, step: 1.0 }));
    set_worst(&mut record, step, Worst::Number(0.08));
    assert_clear(&record, &desc);

    set_worst(&mut record, frequency, Worst::Grid(GridValue::Step { lo: 10_000_000.0, hi: 6_000_000_000.0, step: 1.0 }));
    assert_rejected(&record, &desc, frequency, "not a subset");
    set_worst(&mut record, frequency, Worst::Grid(GridValue::Step { lo: 10_000_000.0, hi: 8_400_000_000.0, step: 2.0 }));
    assert_rejected(&record, &desc, frequency, "not a subset");
    set_worst(&mut record, frequency, Worst::Grid(GridValue::Step { lo: 10_000_000.0, hi: 8_400_000_000.0, step: 1.0 }));
    set_worst(&mut record, step, Worst::Number(2.0));
    assert_rejected(&record, &desc, step, "below measured");
}

#[test]
fn rm_35_singleton_step_grid_is_contained_without_a_step_ratio() {
    let mut record = fixture_record();
    let mut desc = description(&record);
    desc.rx[0].frequency = Grid::Step { lo: 6.0, hi: 6.0, step: 2.0 };
    let key = "radio.rx.c0.frequency_hz";
    set_worst(&mut record, key, Worst::Grid(GridValue::Step { lo: 0.0, hi: 6.0, step: 3.0 }));
    assert_clear(&record, &desc);

    set_worst(&mut record, key, Worst::Grid(GridValue::Step { lo: 0.0, hi: 5.0, step: 3.0 }));
    assert_rejected(&record, &desc, key, "not a subset");
}

#[test]
fn rm_35_integer_profile_grid_compares_values_integer_and_step_measurements() {
    let mut record = fixture_record();
    let mut desc = description(&record);
    desc.rx[0].frequency = Grid::Integer { lo: 0, hi: 6 };
    let key = "radio.rx.c0.frequency_hz";
    set_worst(&mut record, "radio.rx.c0.frequency_step_hz", Worst::Number(0.0));

    set_worst(&mut record, key, Worst::Grid(GridValue::Values { values: vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0] }));
    assert_clear(&record, &desc);
    set_worst(&mut record, key, Worst::Grid(GridValue::Values { values: vec![0.0, 2.0, 3.0, 4.0, 5.0, 6.0] }));
    assert_rejected(&record, &desc, key, "not a subset");

    set_worst(&mut record, key, Worst::Grid(GridValue::Integer { lo: 0, hi: 6 }));
    assert_clear(&record, &desc);
    set_worst(&mut record, key, Worst::Grid(GridValue::Integer { lo: 1, hi: 6 }));
    assert_rejected(&record, &desc, key, "not a subset");

    set_worst(&mut record, key, Worst::Grid(GridValue::Step { lo: 0.0, hi: 6.0, step: 1.0 }));
    assert_clear(&record, &desc);
    set_worst(&mut record, key, Worst::Grid(GridValue::Step { lo: 0.0, hi: 6.0, step: 2.0 }));
    assert_rejected(&record, &desc, key, "not a subset");
}

#[test]
fn rm_35_rejects_numeric_values_at_the_exact_f64_limit() {
    let mut record = fixture_record();
    let mut desc = description(&record);
    desc.repeat_max_samples = 9_007_199_254_740_993;
    let key = "radio.tx.repeat_max_samples";
    set_worst(&mut record, key, Worst::Number(9_007_199_254_740_992.0));
    assert_rejected(&record, &desc, key, "exact f64 limit");
}

#[test]
fn rm_35_integer_grid_containment_rejects_inexact_endpoints() {
    let mut record = fixture_record();
    let mut desc = description(&record);
    desc.rx[0].frequency = Grid::Integer { lo: 9_007_199_254_740_992, hi: 9_007_199_254_740_993 };
    let key = "radio.rx.c0.frequency_hz";
    set_worst(&mut record, key, Worst::Grid(GridValue::Step { lo: 9_007_199_254_740_992.0, hi: 9_007_199_254_740_992.0, step: 0.0 }));
    assert_rejected(&record, &desc, key, "not a subset");
}

#[test]
fn rm_35_values_must_cover_each_comparable_capability_once() {
    let mut record = fixture_record();
    let desc = description(&record);
    assert_clear(&record, &desc);

    let missing = "radio.tx.c0.gain_step_db";
    record.values.retain(|value| key_of(value) != missing);
    assert_rejected(&record, &desc, missing, "missing");

    let mut record = fixture_record();
    let duplicate = record.values.iter().find(|value| key_of(value) == "radio.full_duplex").unwrap().clone();
    record.values.push(duplicate);
    assert_rejected(&record, &description(&record), "radio.full_duplex", "more than once");

    let mut record = fixture_record();
    record.values.push(ValueRecord::Unmeasured { key: Key::parse("radio.perf.unknown").unwrap(), reason: "fixture".to_owned() });
    assert_rejected(&record, &description(&record), "radio.perf.unknown", "unknown");

    let mut record = fixture_record();
    record.values.push(ValueRecord::Unmeasured { key: Key::parse("radio.rx.c0.stream").unwrap(), reason: "fixture".to_owned() });
    assert_rejected(&record, &description(&record), "radio.rx.c0.stream", "not recorded");

    let mut record = fixture_record();
    record.values.push(ValueRecord::Unmeasured { key: Key::parse("radio.rx.block_len").unwrap(), reason: "fixture".to_owned() });
    assert_rejected(&record, &description(&record), "radio.rx.block_len", "not recorded");
}

#[test]
fn rm_35_schema_source_and_profile_are_checked() {
    let mut json: JsonValue = serde_json::from_str(FIXTURE).unwrap();
    json["schema"] = json!("ezsdr.radio.measurement.v2");
    assert!(serde_json::from_value::<Record>(json).is_err());

    let mut record = fixture_record();
    let desc = description(&record);
    record.source = Source::Fake;
    assert_rejected(&record, &desc, "source", "fake-device");

    let mut record = fixture_record();
    record.profile.name = "other".to_owned();
    assert_rejected(&record, &description(&record), "profile", "does not match");

    let mut record = fixture_record();
    record.profile.version.major += 1;
    assert_rejected(&record, &description(&record), "profile", "does not match");
}

#[test]
fn rm_35_accepts_observation_only_records_with_unmeasured_values() {
    let mut record = fixture_record();
    record.values = record
        .values
        .into_iter()
        .map(|value| match value {
            ValueRecord::Measured { key, .. } => ValueRecord::Unmeasured { key, reason: "not measured".to_owned() },
            value => value,
        })
        .collect();
    assert_clear(&record, &description(&record));
}

#[test]
fn rm_35_value_and_observation_metadata_is_validated() {
    let mut record = fixture_record();
    let Some(ValueRecord::Unmeasured { reason, .. }) = record.values.iter_mut().find(|value| matches!(value, ValueRecord::Unmeasured { .. })) else {
        panic!("fixture has an unmeasured value");
    };
    *reason = "  ".to_owned();
    assert_rejected(&record, &description(&record), "radio.rx.s0.sample_rate_hz", "needs a reason");

    let mut record = fixture_record();
    let Some(ValueRecord::Measured { trials, .. }) = record.values.iter_mut().find(|value| matches!(value, ValueRecord::Measured { .. })) else {
        panic!("fixture has a measured value");
    };
    *trials = 0;
    assert_rejected(&record, &description(&record), "radio.full_duplex", "at least one trial");

    let mut record = fixture_record();
    let Some(ValueRecord::Measured { test, .. }) = record.values.iter_mut().find(|value| matches!(value, ValueRecord::Measured { .. })) else {
        panic!("fixture has a measured value");
    };
    *test = String::new();
    assert_rejected(&record, &description(&record), "radio.full_duplex", "test name");

    let mut record = fixture_record();
    record.observations[0].name.clear();
    assert_rejected(&record, &description(&record), "observations", "needs a name");

    let mut record = fixture_record();
    record.observations[0].test.clear();
    assert_rejected(&record, &description(&record), "observations", "test and at least one trial");

    let mut record = fixture_record();
    record.observations[0].trials = 0;
    assert_rejected(&record, &description(&record), "observations", "at least one trial");
}

#[test]
fn rm_35_conditions_and_references_match_the_layout() {
    let record = fixture_record();
    let description = description(&record);

    let mut changed = record.clone();
    let duplicate = changed.conditions[0].clone();
    changed.conditions.push(duplicate);
    assert_rejected(&changed, &description, "conditions", "duplicate condition id");

    let mut changed = record.clone();
    changed.conditions[0].streams[0].stream = 1;
    assert_rejected(&changed, &description, "conditions.baseline.streams.1.Rx", "outside this direction");

    let mut changed = record.clone();
    changed.conditions[0].streams[0].channels = vec![1];
    assert_rejected(&changed, &description, "conditions.baseline.streams.0.Rx", "outside this direction's layout");

    let mut changed = record.clone();
    changed.conditions[0].streams[0].sample_rate_hz = 1_000_001.0;
    assert_rejected(&changed, &description, "conditions.baseline.streams.0.Rx", "not on the description's rate grid");

    let mut changed = record.clone();
    let duplicate = changed.conditions[0].streams[0].clone();
    changed.conditions[0].streams.push(duplicate);
    assert_rejected(&changed, &description, "conditions.baseline.streams.0.Rx", "declared more than once");

    let mut changed = record.clone();
    changed.conditions[0].streams[0].channels = vec![0, 0];
    let violations = compare(&changed, &description);
    assert!(violations.iter().any(|violation| violation.key == "conditions.baseline.streams.0.Rx" && violation.reason.contains("repeated in the stream")), "{violations:?}");
    assert!(!violations.iter().any(|violation| violation.reason.contains("more than one stream")), "a duplicate in one stream is not a cross-stream conflict: {violations:?}");

    let mut changed = record.clone();
    changed.conditions[0].concurrent.push(StreamRef { direction: Direction::Rx, stream: 1 });
    assert_rejected(&changed, &description, "conditions.concurrent", "not declared");

    let mut changed = record.clone();
    changed.conditions[0].concurrent.push(StreamRef { direction: Direction::Rx, stream: 0 });
    assert_rejected(&changed, &description, "conditions.concurrent", "listed more than once");

    let mut changed = record.clone();
    let Some(ValueRecord::Measured { condition, .. }) = changed.values.iter_mut().find(|value| key_of(value) == "radio.full_duplex") else {
        panic!("fixture has a measured full-duplex key");
    };
    *condition = "missing".to_owned();
    assert_rejected(&changed, &description, "radio.full_duplex", "not declared");

    let mut changed = record.clone();
    changed.observations[0].condition = Some("missing".to_owned());
    assert_rejected(&changed, &description, "observations", "not declared");
}

#[test]
fn rm_35_condition_validation_keeps_direction_in_stream_channel_and_concurrent_checks() {
    let mut record = fixture_record();
    record.selector.insert(Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("0:B:ubx:0")]));
    let description = description(&record);

    let mut changed = record.clone();
    changed.conditions[0].streams.push(StreamCondition { direction: Direction::Rx, stream: 2, channels: Vec::new(), sample_rate_hz: 1_000_000.0 });
    assert_rejected(&changed, &description, "conditions.baseline.streams.2.Rx", "outside this direction");

    let mut changed = record.clone();
    changed.conditions[0].streams.push(StreamCondition { direction: Direction::Rx, stream: 1, channels: vec![1], sample_rate_hz: 1_000_000.0 });
    for key in measurement::profile_values(&description).into_keys() {
        if measurement::rule(key.as_str()).is_some_and(|rule| rule != measurement::Rule::NotCompared) && !changed.values.iter().any(|value| key_of(value) == key.as_str()) {
            changed.values.push(ValueRecord::Unmeasured { key, reason: "not measured".to_owned() });
        }
    }
    assert_clear(&changed, &description);

    let mut changed = record.clone();
    changed.conditions[0].streams.push(StreamCondition { direction: Direction::Tx, stream: 1, channels: Vec::new(), sample_rate_hz: 1_000_000.0 });
    assert_rejected(&changed, &description, "conditions.baseline.streams.1.Tx", "outside this direction");

    let mut changed = record.clone();
    changed.conditions[0].streams[0].channels = vec![2];
    assert_rejected(&changed, &description, "conditions.baseline.streams.0.Rx", "outside this direction's layout");

    let mut changed = record.clone();
    changed.conditions[0].streams[1].channels = vec![1];
    assert_rejected(&changed, &description, "conditions.baseline.streams.0.Tx", "outside this direction's layout");

    let mut changed = record;
    changed.conditions[0].streams.retain(|stream| stream.direction == Direction::Rx);
    changed.conditions[0].concurrent = vec![StreamRef { direction: Direction::Tx, stream: 0 }];
    assert_rejected(&changed, &description, "conditions.concurrent", "not declared");
}

#[test]
fn rm_35_a_channel_cannot_belong_to_two_streams_in_one_direction() {
    let mut record = fixture_record();
    record.selector.insert(Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("0:B:ubx:0")]));
    record.conditions[0].streams.push(StreamCondition { direction: Direction::Rx, stream: 1, channels: vec![0], sample_rate_hz: 1_000_000.0 });
    let description = description(&record);
    assert_rejected(&record, &description, "conditions.baseline.streams.1.Rx", "more than one stream");
}

// The fixture's board is an HG image: one 1 GbE link, so the 1 GbE terms.
const REPLAY_ROWS: [(&str, f64); 5] = [
    ("radio.perf.tx_upload_bytes_per_s", 95_000_000.0),
    ("radio.perf.tx_upload_fixed_ns", 15_000_000.0),
    ("radio.perf.tx_prepare_ns", 2_000_000.0),
    ("radio.timing.tx_stop_held_samples", 74_752.0),
    ("radio.timing.tx_issue_lead_ns", 5_000_000.0),
];

/// The fixture record of a Replay radio: its selector turns `tx_replay` on and its values carry the five Replay rows.
fn replay_record() -> Record {
    let mut record = fixture_record();
    record.selector.insert(Ident::parse("tx_replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
    for (key, worst) in REPLAY_ROWS {
        record.values.push(ValueRecord::Measured { key: Key::parse(key).unwrap(), worst: Worst::Number(worst), trials: 1, condition: "baseline".to_owned(), test: "fixture".to_owned() });
    }
    record
}

#[test]
fn rm_35_a_replay_record_covers_the_replay_keys_exactly() {
    let record = replay_record();
    let replay = description(&record);
    assert!(replay.replay.is_some());
    assert_clear(&record, &replay);
    // A host description has no such keys: the five rows are extra.
    let mut host_record = record.clone();
    host_record.selector.remove(&Ident::parse("tx_replay").unwrap());
    let host = description(&host_record);
    for (key, _) in REPLAY_ROWS {
        assert_rejected(&record, &host, key, "not a capability");
    }
    // A Replay description needs the five rows: without them each is missing.
    let mut bare = replay_record();
    bare.values.retain(|value| !REPLAY_ROWS.iter().any(|(key, _)| key_of(value) == *key));
    for (key, _) in REPLAY_ROWS {
        assert_rejected(&bare, &replay, key, "missing");
    }
    // U is an upper bound; C, the preparation, N and the issue lead are lower bounds (declared value against the measured worst).
    let mut record = replay_record();
    for (key, worst, reason) in [
        ("radio.perf.tx_upload_bytes_per_s", 94_999_999.0, "exceeds measured"),
        ("radio.perf.tx_upload_fixed_ns", 15_000_001.0, "below measured"),
        ("radio.perf.tx_prepare_ns", 2_000_001.0, "below measured"),
        ("radio.timing.tx_stop_held_samples", 74_753.0, "below measured"),
        ("radio.timing.tx_issue_lead_ns", 5_000_001.0, "below measured"),
    ] {
        let nominal = REPLAY_ROWS.iter().find(|(k, _)| *k == key).unwrap().1;
        set_worst(&mut record, key, Worst::Number(worst));
        assert_rejected(&record, &replay, key, reason);
        // The other direction is clear: U measured above, the lower bounds measured below.
        set_worst(&mut record, key, Worst::Number(if key.contains("upload_bytes") { nominal + 1.0 } else { nominal - 1.0 }));
        assert_clear(&record, &replay);
        set_worst(&mut record, key, Worst::Number(nominal));
    }
}

#[test]
fn rm_35_a_replay_description_is_compared_with_its_own_share() {
    // One transmit channel: the share is 268_427_264 samples. A host radio declares 4_294_967_295 against the same record.
    let mut record = replay_record();
    set_worst(&mut record, "radio.tx.repeat_max_samples", Worst::Number(300_000_000.0));
    assert_clear(&record, &description(&record));
    let mut host_record = record.clone();
    host_record.selector.remove(&Ident::parse("tx_replay").unwrap());
    host_record.values.retain(|value| !REPLAY_ROWS.iter().any(|(key, _)| key_of(value) == *key));
    assert_rejected(&host_record, &description(&host_record), "radio.tx.repeat_max_samples", "exceeds measured");
    set_worst(&mut record, "radio.tx.repeat_max_samples", Worst::Number(268_427_263.0));
    assert_rejected(&record, &description(&record), "radio.tx.repeat_max_samples", "exceeds measured");
    set_worst(&mut record, "radio.tx.repeat_max_samples", Worst::Number(268_427_264.0));
    assert_clear(&record, &description(&record));
    // The alignment: a Replay radio's 2 is a multiple of a measured 2 and of 1, not of 3.
    for (measured, clear) in [(1.0, true), (2.0, true), (3.0, false)] {
        set_worst(&mut record, "radio.tx.repeat_align_samples", Worst::Number(measured));
        assert_eq!(compare(&record, &description(&record)).iter().all(|v| v.key != "radio.tx.repeat_align_samples"), clear, "measured {measured}");
    }
}

#[test]
fn rm_35_the_transmit_byte_rate_is_not_compared_and_a_row_for_it_is_refused() {
    // The profile's value is the admission bound; a sustained transmit below it (KL-5) passes, and the measured value is not a `values` row.
    let mut record = fixture_record();
    let mut desc = description(&record);
    desc.performance.rx_bytes_per_s = 80_000_000;
    desc.performance.tx_bytes_per_s = 800_000_000;
    set_worst(&mut record, "radio.perf.rx_bytes_per_s", Worst::Number(80_000_000.0));
    assert_clear(&record, &desc);
    assert!(measurement::profile_values(&desc).contains_key(&Key::parse("radio.perf.tx_bytes_per_s").unwrap()), "the profile still states the key");
    record.values.push(ValueRecord::Measured {
        key: Key::parse("radio.perf.tx_bytes_per_s").unwrap(),
        worst: Worst::Number(400_000_000.0),
        trials: 1,
        condition: "baseline".to_owned(),
        test: "fixture".to_owned(),
    });
    assert_rejected(&record, &desc, "radio.perf.tx_bytes_per_s", "not recorded in values");
}

#[test]
fn a_json_float_of_seventeen_digits_parses_to_the_double_it_was_written_from() {
    // Without serde_json's `float_roundtrip`, 14285714.285714285 (Python's `200e6 / 14`) reads one ulp low and misses the exact `Values` rate grid.
    let parsed: f64 = serde_json::from_str("14285714.285714285").unwrap();
    assert_eq!(parsed, 200e6 / 14.0);
    for (name, rates) in [("receive", ezsdr_radio::x3xx::rates(200_000_000)), ("transmit", ezsdr_radio::x3xx::tx_rates(200_000_000))] {
        let back: Vec<f64> = serde_json::from_str(&serde_json::to_string(&rates).unwrap()).unwrap();
        assert_eq!(back, rates, "the {name} rate grid survives its own JSON text");
    }
}

#[test]
fn rm_35_receive_replay_rules() {
    use ezsdr_radio::measurement::Rule;
    use std::collections::BTreeMap;
    // The four receive Replay keys and their comparison rules (RM-35).
    for (key, expected) in [
        ("radio.rx.record_max_samples", Rule::UpperBound),
        ("radio.rx.record_align_samples", Rule::Multiple),
        ("radio.perf.rx_readout_bytes_per_s", Rule::UpperBound),
        ("radio.perf.rx_readout_fixed_ns", Rule::LowerBound),
    ] {
        assert_eq!(measurement::rule(key), Some(expected), "{key}");
    }
    // A receive Replay radio's worst values are the terms in its envelope (RM-29, RM-40).
    let mut selector = BTreeMap::new();
    selector.insert(Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")]));
    selector.insert(Ident::parse("tx").unwrap(), Value::List(vec![]));
    selector.insert(Ident::parse("rx_replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
    selector.insert(Ident::parse("link_gbps").unwrap(), Value::List(vec![Scalar::from(10)]));
    let description = Description::new(&channels::from_selector(&selector).unwrap(), 2_000);
    let values = measurement::profile_values(&description);
    let envelope = serde_json::to_value(description.envelope()).unwrap();
    let rx = envelope["replay"]["rx"].as_object().expect("the envelope's replay.rx");
    for (key, field) in [
        ("radio.rx.record_max_samples", "record_max_samples"),
        ("radio.rx.record_align_samples", "record_align_samples"),
        ("radio.perf.rx_readout_bytes_per_s", "rx_readout_bytes_per_s"),
        ("radio.perf.rx_readout_fixed_ns", "rx_readout_fixed_ns"),
    ] {
        let Some(Worst::Number(worst)) = values.get(&Key::parse(key).unwrap()) else {
            panic!("{key}: no worst value");
        };
        assert_eq!(*worst, rx[field].as_f64().unwrap(), "{key}");
    }
    assert_eq!(rx.len(), 4, "the envelope carries the four receive terms");
}

#[test]
fn rm_35_rule_labels_match_the_declared_comparison_classes() {
    for (key, expected) in [
        ("radio.timing.min_timed_command_lead_ns", measurement::Rule::LowerBound),
        ("radio.timing.overflow_restart_gap_ns", measurement::Rule::LowerBound),
        ("radio.timing.rx_start_lead_ns", measurement::Rule::LowerBound),
        ("radio.timing.tx_in_flight_ns", measurement::Rule::LowerBound),
        ("radio.timing.startup_latency_ns", measurement::Rule::LowerBound),
        ("radio.rx.c0.frequency_hz", measurement::Rule::Subset),
        ("radio.rx.c1.frequency_step_hz", measurement::Rule::LowerBound),
        ("radio.tx.c1.gain_step_db", measurement::Rule::LowerBound),
        ("radio.tx.repeat_align_samples", measurement::Rule::Multiple),
        ("radio.tx.repeat_max_samples", measurement::Rule::UpperBound),
        ("radio.perf.tx_upload_bytes_per_s", measurement::Rule::UpperBound),
        ("radio.perf.tx_upload_fixed_ns", measurement::Rule::LowerBound),
        ("radio.perf.tx_prepare_ns", measurement::Rule::LowerBound),
        ("radio.timing.tx_stop_held_samples", measurement::Rule::LowerBound),
        ("radio.timing.tx_issue_lead_ns", measurement::Rule::LowerBound),
        ("radio.rx.c0.phase_behavior_on_retune", measurement::Rule::Guarantee),
        ("radio.full_duplex", measurement::Rule::TrueImplies),
        ("radio.hardware_time", measurement::Rule::TrueImplies),
        ("radio.perf.rx_bytes_per_s", measurement::Rule::UpperBound),
        ("radio.perf.tx_bytes_per_s", measurement::Rule::NotCompared),
        ("radio.perf.wire_bytes_per_sample", measurement::Rule::Equal),
        ("radio.tx.c0.stream", measurement::Rule::NotCompared),
        ("radio.rx.block_len", measurement::Rule::NotCompared),
        ("radio.rx.s1.sample_rate_hz", measurement::Rule::Subset),
    ] {
        assert_eq!(measurement::rule(key), Some(expected), "{key}");
    }
}

#[test]
fn measurement_profile_value_of_a_transmit_stream_is_the_restricted_grid() {
    // KL-40: the profile value of a transmit stream's rate is the transmit grid (1 MS/s up), the receive stream's the device grid, and a
    // comparison is profile ⊆ measured, so the transmit grid is covered by measuring it or the device grid, and a receive stream measured on the transmit grid alone is not covered (R3-5).
    let mut record = fixture_record();
    let desc = description(&record);
    let values = measurement::profile_values(&desc);
    let tx = Key::parse("radio.tx.s0.sample_rate_hz").unwrap();
    let rx = Key::parse("radio.rx.s0.sample_rate_hz").unwrap();
    let listed = |grid: &Grid| match grid {
        Grid::Values(values) => Worst::Grid(GridValue::Values { values: values.clone() }),
        other => panic!("an enumerable grid: {other:?}"),
    };
    assert_eq!(values[&tx], listed(&desc.tx_rates));
    assert_eq!(values[&rx], listed(&desc.rates));
    assert_ne!(values[&tx], values[&rx]);
    let index = record.values.iter().position(|value| key_of(value) == tx.as_str()).unwrap();
    record.values[index] = ValueRecord::Measured { key: tx.clone(), worst: Worst::Number(0.0), trials: 1, condition: "baseline".to_owned(), test: "fixture".to_owned() };
    let clear_of = |record: &Record, key: &Key| compare(record, &desc).iter().all(|violation| violation.key != key.as_str());
    // The check is profile ⊆ measured. Measuring exactly the transmit grid is clean; so is measuring the whole device grid (a superset).
    set_worst(
        &mut record,
        tx.as_str(),
        match listed(&desc.tx_rates) {
            Worst::Grid(grid) => Worst::Grid(grid),
            other => other,
        },
    );
    assert!(clear_of(&record, &tx), "the transmit grid measured exactly: {:?}", compare(&record, &desc));
    set_worst(&mut record, tx.as_str(), listed(&desc.rates));
    assert!(clear_of(&record, &tx), "the device grid measured covers the transmit grid");
    // What separates the two grids: a receive stream measured only on the transmit grid does not cover the receive profile (the device grid).
    let rx_index = record.values.iter().position(|value| key_of(value) == rx.as_str()).unwrap();
    record.values[rx_index] = ValueRecord::Measured { key: rx.clone(), worst: Worst::Number(0.0), trials: 1, condition: "baseline".to_owned(), test: "fixture".to_owned() };
    set_worst(&mut record, rx.as_str(), listed(&desc.tx_rates));
    assert_rejected(&record, &desc, rx.as_str(), "not a subset");
    // A condition that transmits at 0.5 MS/s is off the grid; one that receives at 0.5 MS/s is not.
    let mut condition = fixture_record();
    let transmit = condition.conditions[0].streams.iter().position(|stream| stream.direction == Direction::Tx).unwrap();
    condition.conditions[0].streams[transmit].sample_rate_hz = 500_000.0;
    assert_rejected(&condition, &desc, "conditions.baseline.streams.0.Tx", "rate grid");
    let mut condition = fixture_record();
    let receive = condition.conditions[0].streams.iter().position(|stream| stream.direction == Direction::Rx).unwrap();
    condition.conditions[0].streams[receive].sample_rate_hz = 500_000.0;
    assert!(compare(&condition, &desc).iter().all(|violation| !violation.reason.contains("rate grid")));
}
