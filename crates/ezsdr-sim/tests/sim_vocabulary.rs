use std::collections::BTreeMap;
use std::path::PathBuf;

use ezsdr_kernel::binding::AdmissionCheck;
use ezsdr_kernel::binding::{AdmissionCheckRegistry, CheckStage};
use ezsdr_kernel::module_api::{ModuleRegistry, Version};
use ezsdr_kernel::policy::EventKindRegistry;
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_sim::frontend::FrontEndContext;
use ezsdr_sim::{FaultKind, SimRng};
use serde_json::{Value as JsonValue, json};

fn section(key: &str, value: JsonValue) -> BTreeMap<Namespace, JsonValue> {
    BTreeMap::from([(Namespace::parse(key).unwrap(), value)])
}

fn schemas_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/sim")
}

#[test]
fn se_01_register_adds_the_descriptor_and_the_three_checks() {
    let mut registry = ModuleRegistry::new();
    let mut checks = AdmissionCheckRegistry::new();
    let mut kinds = EventKindRegistry::new();
    ezsdr_sim::register(&mut registry, &mut checks, &mut kinds).unwrap();

    let descriptor = registry.vocabulary(&Namespace::parse("sim").unwrap()).unwrap();
    assert_eq!(descriptor.id, Namespace::parse("sim").unwrap());
    assert_eq!(descriptor.version, Version::new(1, 1, 0));
    assert_eq!(descriptor.prefix, Namespace::parse("sim").unwrap());
    assert!(descriptor.keys.is_empty());
    assert!(descriptor.event_kinds.is_empty());
    assert!(descriptor.verbs.is_empty());
    assert_eq!(descriptor.checks, ["sim.seed", "sim.faults", "sim.channel", "sim.radios"].map(|s| Namespace::parse(s).unwrap()));

    let environment = BTreeMap::from([
        (Namespace::parse("sim.seed").unwrap(), json!("bad")),
        (Namespace::parse("sim.faults").unwrap(), json!({})),
        (Namespace::parse("sim.channel").unwrap(), json!([])),
        (Namespace::parse("sim.radios").unwrap(), json!([])),
    ]);
    let violations = checks.run(&environment, &BTreeMap::new(), &BTreeMap::new(), CheckStage::Validate);
    assert_eq!(violations.len(), 4);
    assert_eq!(violations[0].check, Namespace::parse("sim.seed").unwrap());
    assert_eq!(violations[1].check, Namespace::parse("sim.faults").unwrap());
    assert_eq!(violations[2].check, Namespace::parse("sim.channel").unwrap());
    assert_eq!(violations[3].check, Namespace::parse("sim.radios").unwrap());
    assert!(violations[..2].iter().all(|item| item.reason.starts_with("SE-5: ")));
    assert!(violations[2].reason.starts_with("CH-2: "));
    assert_eq!(violations[3].reason, "CH-13: sim.radios: must be an object");
}

#[test]
fn se_02_seed_reader() {
    assert_eq!(ezsdr_sim::seed(&BTreeMap::new()).unwrap(), 0);
    assert_eq!(ezsdr_sim::seed(&section("sim.seed", json!(42))).unwrap(), 42);
    assert_eq!(ezsdr_sim::seed(&section("sim.seed", json!(1_u64 << 53))).unwrap(), 1 << 53);
    for (value, reason) in [
        (json!((1_u64 << 53) + 1), "a larger JSON number is not read exactly by every JSON reader"),
        (json!(u64::MAX), "a larger JSON number is not read exactly by every JSON reader"),
        (json!(-1), "it is negative"),
        (json!(42.0), "write it as a whole number, without a decimal point, exponent or quotes"),
        (json!("1"), "write it as a whole number, without a decimal point, exponent or quotes"),
    ] {
        assert_eq!(ezsdr_sim::seed(&section("sim.seed", value.clone())).unwrap_err(), format!("SE-2: sim.seed must be an integer in 0..=2^53, not {value}: {reason}"));
    }
}

#[test]
fn se_03_faults_reader() {
    assert!(ezsdr_sim::faults(&BTreeMap::new()).unwrap().is_empty());
    let input = json!([
        {"at_ns": 0, "fault": "rx_overflow", "target": "radio"},
        {"at_ns": 5, "fault": "rx_sequence_error", "target": "radio"},
        {"at_ns": 10, "fault": "device_lost", "target": "radio"}
    ]);
    let entries = ezsdr_sim::faults(&section("sim.faults", input)).unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].fault, FaultKind::RxOverflow);
    assert_eq!(entries[1].fault, FaultKind::RxSequenceError);
    assert_eq!(entries[2].fault, FaultKind::DeviceLost);
    assert_eq!(entries[2].at_ns, 10);
    assert_eq!(entries[0].target, Ident::parse("radio").unwrap());
    assert_eq!(entries[0].at_ns, 0);

    for value in [
        json!([{"at_ns": 0, "fault": "unknown", "target": "radio"}]),
        json!([{"at_ns": 0, "fault": "cold_change_refused", "target": "radio"}]),
        json!([{"at_ns": 0, "fault": "rx_overflow", "target": "radio", "extra": true}]),
        json!([{"at_ns": -1, "fault": "rx_overflow", "target": "radio"}]),
        json!({"not": "an array"}),
        json!([{"at_ns": (1_u64 << 62) + 1, "fault": "rx_overflow", "target": "radio"}]),
    ] {
        assert!(ezsdr_sim::faults(&section("sim.faults", value)).is_err());
    }
    assert_eq!(ezsdr_sim::faults(&section("sim.faults", json!([{"at_ns": 1_u64 << 62, "fault": "rx_overflow", "target": "radio"}]))).unwrap()[0].at_ns, 1_u64 << 62);
}

#[test]
fn se_05_checks() {
    let radio = Ident::parse("radio").unwrap();
    let effective = BTreeMap::from([(radio.clone(), BTreeMap::<Key, Value>::new())]);
    let empty = BTreeMap::new();
    let valid = BTreeMap::from([(Namespace::parse("sim.seed").unwrap(), json!(42)), (Namespace::parse("sim.faults").unwrap(), json!([{"at_ns": 2, "fault": "rx_overflow", "target": "radio"}]))]);
    assert!(ezsdr_sim::SeedCheck.check(&valid[&Namespace::parse("sim.seed").unwrap()], &effective, &empty, CheckStage::Validate).is_empty());
    assert!(ezsdr_sim::FaultsCheck.check(&valid[&Namespace::parse("sim.faults").unwrap()], &effective, &empty, CheckStage::Validate).is_empty());

    let unknown = json!([{"at_ns": 2, "fault": "rx_overflow", "target": "nobody"}]);
    let violations = ezsdr_sim::FaultsCheck.check(&unknown, &effective, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert!(violations[0].reason.contains("nobody"));
    assert!(violations[0].reason.starts_with("SE-5: "));

    let malformed_seed = ezsdr_sim::SeedCheck.check(&json!("bad"), &effective, &empty, CheckStage::Validate);
    assert_eq!(malformed_seed.len(), 1);
    assert_eq!(malformed_seed[0].check, Namespace::parse("sim.seed").unwrap());
}

#[test]
fn se_06_splitmix_vectors() {
    let mut first = SimRng::new(0, "");
    assert_eq!(first.next_u64(), 0xc3817c016ba4ff30);
    assert_eq!(first.next_u64(), 0x100cdaacc0bc9316);
    assert_eq!(first.next_u64(), 0x54c3a569ecf61b1b);

    let mut second = SimRng::new(42, "mock/rx");
    assert_eq!(second.next_u64(), 0xf7aebfe5ed07745b);
    assert_eq!(second.next_u64(), 0x0c111bab322a67d5);
    assert_eq!(second.next_u64(), 0xd7ecc327e164609a);

    let mut bounded = SimRng::new(1, "bounded");
    for _ in 0..10_000 {
        assert!(bounded.below(10) < 10);
    }
    assert_eq!(bounded.below(0), 0);
}

#[test]
fn se_06_draw_is_the_n_th_value_of_its_stream() {
    for seed in [0u64, 0xDEADBEEF] {
        let mut keys = Vec::new();
        for radio in ["radio", "b"] {
            let context = FrontEndContext::new(seed, radio, 2, 2);
            assert_eq!((context.tx_channels, context.rx_channels), (2, 2));
            let mut rng = SimRng::new(seed, &format!("sim.frontend/{radio}"));
            let values: Vec<u64> = (0..1000).map(|_| rng.next_u64()).collect();
            for n in [0u64, 1, 2, 999] {
                assert_eq!(ezsdr_sim::draw(context.key, n), values[n as usize], "seed {seed}, radio {radio}, n {n}");
            }
            // n = u64::MAX is the 2^64-th value of the stream: n + 1 wraps to 0, leaving mix(key).
            assert_eq!(ezsdr_sim::draw(context.key, u64::MAX), ezsdr_sim::draw(context.key.wrapping_sub(0x9E3779B97F4A7C15), 0), "seed {seed}, radio {radio}, n = u64::MAX");
            keys.push(context.key);
        }
        assert_ne!(ezsdr_sim::draw(keys[0], 0), ezsdr_sim::draw(keys[1], 0), "seed {seed}: two radios have different streams");
    }
}

/// `check_committed`, with `radios` outside the freeze while `sim.radios` is provisional (OV-12, CH-13): an update may change its shape.
fn check_sim_schemas(dir: &std::path::Path, schemas: &BTreeMap<&'static str, JsonValue>, update: bool, frozen: bool) -> Vec<String> {
    let mut problems = ezsdr_kernel::schema::check_committed(dir, schemas, update, frozen);
    if update && frozen {
        std::fs::write(dir.join("radios.v1.json"), ezsdr_kernel::schema::render(&schemas["radios"])).expect("the schema directory is writable");
        problems.retain(|problem| !problem.starts_with("radios: "));
    }
    problems
}

#[test]
fn ov_12_only_sim_radios_changes_shape_after_the_freeze() {
    let dir = std::env::temp_dir().join(format!("ezsdr-sim-freeze-{}", std::process::id()));
    let of = |kind: &str| BTreeMap::from([("radios", json!({ "type": kind })), ("seed", json!({ "type": kind }))]);
    assert!(check_sim_schemas(&dir, &of("string"), true, true).is_empty());
    let problems = check_sim_schemas(&dir, &of("integer"), true, true);
    assert!(problems.len() == 1 && problems[0].starts_with("seed: not rewritten"), "{problems:?}");
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    assert!(read("radios.v1.json").contains("integer") && read("seed.v1.json").contains("string"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn se_12_schema_freeze() {
    let update = std::env::var("EZSDR_UPDATE_SCHEMAS").is_ok();
    let problems = check_sim_schemas(&schemas_dir(), &ezsdr_sim::document_schemas(), update, ezsdr_kernel::schema::FROZEN);
    assert!(problems.is_empty(), "SE-12: schema freeze failed:\n{}", problems.join("\n"));
}

#[test]
fn se_12_the_schemas_state_the_bounds_the_readers_enforce() {
    let schemas = ezsdr_sim::document_schemas();
    let coupling = &schemas["channel"]["$defs"]["Coupling"]["properties"];
    let noise = &schemas["channel"]["properties"]["noise_dbfs_at_0db_gain"]["additionalProperties"];
    for (member, got, min, max) in
        [("gain_db", &coupling["gain_db"], json!(-400.0), json!(400.0)), ("delay_ns", &coupling["delay_ns"], json!(0), json!(1_u64 << 62)), ("noise", noise, json!(-400.0), json!(100.0))]
    {
        assert_eq!((&got["minimum"], &got["maximum"]), (&min, &max), "{member}");
    }
    assert_eq!(schemas["fault_entry"]["properties"]["at_ns"]["maximum"], json!(1_u64 << 62));
}

/// An entry written as an array is one serde would read and no check that looks for `target` would.
#[test]
fn se_03_a_fault_written_as_an_array_is_refused() {
    let error = ezsdr_sim::faults(&section("sim.faults", json!([[1000, "rx_overflow", "radio"]]))).unwrap_err();
    assert_eq!(error, "SE-3: each sim.faults entry must be a JSON object");
}
