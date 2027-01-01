use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use ezsdr_kernel::binding::{AdmissionCheck, AdmissionCheckRegistry, CheckStage};
use ezsdr_kernel::module_api::ModuleRegistry;
use ezsdr_kernel::policy::EventKindRegistry;
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::stream::Direction;
use ezsdr_kernel::time::Rational;
use ezsdr_sim::SimRng;
use ezsdr_sim::channel::RootInstant;
use ezsdr_sim::frontend::{FrontEnd, FrontEndContext};
use ezsdr_sim::radios::{self, BuiltIn, Class, Delays, GainPoint, GainTable, Lookup, RadiosCheck, Source, StageSpec};
use ezsdr_sim::stage::{self, Begin, Iq, Make, Place, Stage, StageContext, StageImpl, Why};
use serde_json::{Value as JsonValue, json};

fn id(name: &str) -> Ident {
    Ident::parse(name).unwrap()
}

fn namespace(name: &str) -> Namespace {
    Namespace::parse(name).unwrap()
}

fn env(value: JsonValue) -> BTreeMap<Namespace, JsonValue> {
    BTreeMap::from([(namespace("sim.radios"), value)])
}

fn no_stage(_params: &JsonValue, _context: StageContext) -> Result<Box<dyn Stage>, String> {
    Err("unused".to_owned())
}

fn table_with_test_add() -> Vec<StageImpl> {
    let mut table = stage::builtin();
    table.push(StageImpl::new("test.add", "test.add 1", Make::Stage(no_stage)));
    table
}

fn read_doc(value: JsonValue) -> Result<Option<radios::RadiosSpec>, String> {
    radios::read(&env(value), &table_with_test_add())
}

fn committed_radios_schema() -> JsonValue {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/sim/radios.v1.json");
    let text = std::fs::read_to_string(&path).expect("schemas/sim/radios.v1.json is readable");
    serde_json::from_str(&text).expect("the committed radios schema is JSON")
}

fn sized_document(bytes: usize) -> JsonValue {
    let mut doc = json!({"radio": {"chain": [""]}});
    let base = serde_json::to_string(&doc).unwrap().len();
    let filler = "x".repeat(bytes - base);
    doc["radio"]["chain"][0] = json!(filler);
    assert_eq!(serde_json::to_string(&doc).unwrap().len(), bytes);
    doc
}

fn gain_table(lookup: Lookup, points: Vec<GainPoint>) -> GainTable {
    GainTable::new(lookup, None, points).expect("a valid test gain table")
}

fn point(frequency_hz: f64, gain_db: f64, db: f64, deg: f64) -> GainPoint {
    GainPoint { frequency_hz, gain_db, db, deg }
}

fn assert_lookup(got: ((f64, f64), Class), class: Class, db: f64, deg: f64, context: &str) {
    assert_eq!(got.1, class, "{context}: class");
    assert!((got.0.0 - db).abs() <= 1e-12, "{context}: db {} expected {db}", got.0.0);
    assert!((got.0.1 - deg).abs() <= 1e-12, "{context}: deg {} expected {deg}", got.0.1);
}

fn gain_stage_params(db: f64, deg: f64) -> JsonValue {
    json!({
        "model": "gain_table",
        "lookup": "linear",
        "source": "measured",
        "points": [{"frequency_hz": 1.0e9, "gain_db": 0.0, "db": db, "deg": deg}]
    })
}

fn make_gain_stage(params: &JsonValue) -> Box<dyn Stage> {
    let builtin = stage::builtin();
    let entry = builtin.iter().find(|entry| entry.id == "gain_table").expect("gain_table is built in");
    let make = match entry.make {
        Make::Stage(make) => make,
        _ => unreachable!("gain_table is a Stage"),
    };
    make(params, StageContext::new(Place::new(id("radio"), Direction::Tx, 0), SimRng::new(7, "gain_table-test"))).unwrap()
}

fn gain_table_impl() -> StageImpl {
    stage::builtin().into_iter().find(|entry| entry.id == "gain_table").expect("gain_table is built in")
}

struct Memory3 {
    history: [Iq; 3],
}

fn make_memory3(_: &JsonValue, _: StageContext) -> Result<Box<dyn Stage>, String> {
    Ok(Box::new(Memory3 { history: [Iq::ZERO; 3] }))
}

impl Stage for Memory3 {
    fn begin(&mut self, _: &Begin) {
        self.history = [Iq::ZERO; 3];
    }

    fn process(&mut self, samples: &mut [Iq]) {
        for sample in samples {
            let current = *sample;
            *sample = current + self.history[0] * 0.5 + self.history[1] * 0.25 + self.history[2] * 0.125;
            self.history = [current, self.history[0], self.history[1]];
        }
    }

    fn memory(&self) -> usize {
        3
    }
}

struct PerCallRandom {
    rng: SimRng,
}

fn make_per_call(_: &JsonValue, context: StageContext) -> Result<Box<dyn Stage>, String> {
    Ok(Box::new(PerCallRandom { rng: context.rng }))
}

impl Stage for PerCallRandom {
    fn begin(&mut self, _: &Begin) {}

    fn process(&mut self, samples: &mut [Iq]) {
        let scale = 1.0 + ((self.rng.next_u64() >> 11) as f64) / (1_u64 << 53) as f64;
        for sample in samples {
            sample.re *= scale;
            sample.im *= scale;
        }
    }
}

static SHARED_COUNTER: AtomicU64 = AtomicU64::new(0);

struct SharedCounter {
    first: bool,
}

fn make_shared_counter(_: &JsonValue, _: StageContext) -> Result<Box<dyn Stage>, String> {
    Ok(Box::new(SharedCounter { first: true }))
}

impl Stage for SharedCounter {
    fn begin(&mut self, _: &Begin) {
        SHARED_COUNTER.store(0, Ordering::Relaxed);
        self.first = true;
    }

    fn process(&mut self, samples: &mut [Iq]) {
        if self.first {
            self.first = false;
            let n = SHARED_COUNTER.fetch_add(1, Ordering::Relaxed);
            if let Some(sample) = samples.first_mut() {
                sample.re += n as f64;
            }
        }
    }
}

static INTERLEAVE_CALLS: AtomicU64 = AtomicU64::new(0);

/// A stage that changes its output only when another instance ran between two of its own calls.
struct SeesInterleaving {
    calls: u64,
    seen: u64,
}

fn make_sees_interleaving(_: &JsonValue, _: StageContext) -> Result<Box<dyn Stage>, String> {
    Ok(Box::new(SeesInterleaving { calls: 0, seen: 0 }))
}

impl Stage for SeesInterleaving {
    fn begin(&mut self, _: &Begin) {}

    fn process(&mut self, samples: &mut [Iq]) {
        if self.calls > 0 && INTERLEAVE_CALLS.load(Ordering::Relaxed) != self.seen {
            if let Some(sample) = samples.first_mut() {
                sample.re += 1.0;
            }
        }
        self.calls += 1;
        self.seen = INTERLEAVE_CALLS.fetch_add(1, Ordering::Relaxed) + 1;
    }
}

struct ThirdNan {
    processed: usize,
}

fn make_third_nan(_: &JsonValue, _: StageContext) -> Result<Box<dyn Stage>, String> {
    Ok(Box::new(ThirdNan { processed: 0 }))
}

impl Stage for ThirdNan {
    fn begin(&mut self, _: &Begin) {
        self.processed = 0;
    }

    fn process(&mut self, samples: &mut [Iq]) {
        for (offset, sample) in samples.iter_mut().enumerate() {
            if self.processed + offset == 2 {
                sample.re = f64::NAN;
            }
        }
        self.processed += samples.len();
    }
}

fn make_refusing(_: &JsonValue, _: StageContext) -> Result<Box<dyn Stage>, String> {
    Err("a3 must be a number".to_owned())
}

#[test]
fn ch_13_reader_accepts_the_documented_shape() {
    assert_eq!(radios::read(&BTreeMap::new(), &table_with_test_add()).unwrap(), None);
    assert_eq!(read_doc(json!({})).unwrap(), Some(radios::RadiosSpec::default()));

    let doc = json!({
        "a": {
            "chain": ["X310 347D545", "SMA 30 dB"],
            "tx": {
                "0": {
                    "loop_delay_samples": {"1000000": 44},
                    "stages": [
                        {
                            "model": "gain_table",
                            "lookup": "linear",
                            "source": "measured 2026-12-22",
                            "points": [
                                {"frequency_hz": 1.0e9, "gain_db": 0.0, "db": -6.0, "deg": 30.0},
                                {"frequency_hz": 1.0e9, "gain_db": 20.0, "db": -3.0, "deg": 10.0}
                            ]
                        },
                        {
                            "model": "gain_table",
                            "lookup": "nearest",
                            "points": [
                                {"frequency_hz": 1.0e9, "gain_db": 0.0, "db": 0.0, "deg": 0.0}
                            ]
                        }
                    ]
                }
            },
            "rx": {
                "0": {
                    "stages": [
                        {
                            "model": "gain_table",
                            "lookup": "linear",
                            "source": "rx measurement",
                            "points": [
                                {"frequency_hz": 1.0e9, "gain_db": 0.0, "db": 1.0, "deg": 0.0}
                            ]
                        }
                    ]
                }
            }
        },
        "b": {
            "chain": ["b"],
            "tx": {
                "0": {
                    "tx_delay_samples": {"1000000": 0, "2000000": 65535},
                    "stages": [{"model": "test.add", "version": "test.add 1", "c": [1, 2]}]
                }
            },
            "rx": {
                "0": {
                    "rx_delay_samples": {"1000000": 0},
                    "stages": [
                        {
                            "model": "gain_table",
                            "lookup": "nearest",
                            "points": [
                                {"frequency_hz": 1.0e9, "gain_db": -400.0, "db": -400.0, "deg": -540.5},
                                {"frequency_hz": 1.0e9, "gain_db": 400.0, "db": 400.0, "deg": 720.25}
                            ]
                        }
                    ]
                }
            }
        }
    });
    let spec = read_doc(doc.clone()).unwrap().unwrap();
    assert_eq!(spec.radios.len(), 2);
    let a = &spec.radios[&id("a")];
    assert_eq!(a.chain, ["X310 347D545", "SMA 30 dB"]);
    let a_tx = &a.tx[&0];
    assert_eq!(a_tx.loop_delay_samples.as_ref().unwrap().samples[&1_000_000], 44);
    assert!(a_tx.tx_delay_samples.is_none());
    assert_eq!(a_tx.stages.len(), 2);
    let StageSpec::BuiltIn { stage: BuiltIn::GainTable(first), value: first_value } = &a_tx.stages[0] else { panic!("stage 0 is gain_table") };
    assert_eq!(first.lookup(), Lookup::Linear);
    assert_eq!(first.source(), Some("measured 2026-12-22"));
    assert_eq!(first.points()[0], point(1.0e9, 0.0, -6.0, 30.0));
    assert_eq!(first.points()[1], point(1.0e9, 20.0, -3.0, 10.0));
    assert_eq!(first_value, &doc["a"]["tx"]["0"]["stages"][0]);
    let StageSpec::BuiltIn { stage: BuiltIn::GainTable(second), .. } = &a_tx.stages[1] else { panic!("stage 1 is gain_table") };
    assert_eq!(second.lookup(), Lookup::Nearest);
    assert_eq!(second.source(), None);
    let a_rx = &a.rx[&0];
    assert!(a_rx.rx_delay_samples.is_none());
    let StageSpec::BuiltIn { stage: BuiltIn::GainTable(rx_table), .. } = &a_rx.stages[0] else { panic!("rx stage is gain_table") };
    assert_eq!(rx_table.lookup(), Lookup::Linear);

    let b = &spec.radios[&id("b")];
    assert_eq!(b.chain, ["b"]);
    assert_eq!(b.rx[&0].rx_delay_samples.as_ref().unwrap().samples[&1_000_000], 0);
    let delays = b.tx[&0].tx_delay_samples.as_ref().unwrap();
    assert_eq!(delays.samples[&1_000_000], 0);
    assert_eq!(delays.samples[&2_000_000], 65_535);
    let StageSpec::Other { model, value } = &b.tx[&0].stages[0] else { panic!("test.add is another stage") };
    assert_eq!(model, "test.add");
    assert_eq!(value, &json!({"model": "test.add", "version": "test.add 1", "c": [1, 2]}));
    let StageSpec::BuiltIn { stage: BuiltIn::GainTable(edges_table), .. } = &b.rx[&0].stages[0] else { panic!("rx stage is gain_table") };
    let edges = edges_table.points();
    assert_eq!(edges[0], point(1.0e9, -400.0, -400.0, -540.5));
    assert_eq!(edges[1], point(1.0e9, 400.0, 400.0, 720.25));

    let exactly_one_mib = read_doc(sized_document(radios::MAX_DOCUMENT_BYTES)).unwrap().unwrap();
    assert_eq!(exactly_one_mib.radios[&id("radio")].chain[0].len(), radios::MAX_DOCUMENT_BYTES - serde_json::to_string(&json!({"radio": {"chain": [""]}})).unwrap().len());
}

/// A test-local JSON Schema evaluator for the keywords the committed radios schema uses; a keyword it does not know is a failure, never a pass (no validator crate is in the workspace).
fn schema_accepts(schema: &JsonValue, root: &JsonValue, doc: &JsonValue) -> bool {
    let object = schema.as_object().expect("a schema is an object");
    for key in object.keys() {
        assert!(
            [
                "$defs",
                "$schema",
                "title",
                "maxItems",
                "prefixItems",
                "description",
                "type",
                "properties",
                "required",
                "additionalProperties",
                "oneOf",
                "const",
                "not",
                "$ref",
                "items",
                "format",
                "default",
                "minimum",
                "maximum",
                "pattern",
                "minItems"
            ]
            .contains(&key.as_str()),
            "the test evaluator does not know the keyword {key}"
        );
    }
    if let Some(target) = object.get("$ref") {
        let name = target.as_str().and_then(|target| target.strip_prefix("#/$defs/")).expect("a local $ref");
        return schema_accepts(&root["$defs"][name], root, doc);
    }
    if let Some(expected) = object.get("const") {
        if doc != expected {
            return false;
        }
    }
    if let (Some(pattern), Some(text)) = (object.get("pattern"), doc.as_str()) {
        // No regex crate is in the workspace: each pattern of the schema is pinned by its text and evaluated by hand.
        let clean = !text.chars().any(char::is_control);
        let matches = match pattern.as_str().expect("a pattern is a string") {
            r"^[^.\u0000-\u001f\u007f-\u009f]+\.[^\u0000-\u001f\u007f-\u009f]+$" => clean && text.split_once('.').is_some_and(|(before, after)| !before.is_empty() && !after.is_empty()),
            r"^[^\u0000-\u001f\u007f-\u009f]*$" => clean,
            other => panic!("the test evaluator does not know the pattern {other}"),
        };
        if !matches {
            return false;
        }
    }
    if let (Some(least), Some(array)) = (object.get("minItems"), doc.as_array()) {
        if (array.len() as u64) < least.as_u64().expect("minItems is a count") {
            return false;
        }
    }
    if let (Some(most), Some(array)) = (object.get("maxItems"), doc.as_array()) {
        if (array.len() as u64) > most.as_u64().expect("maxItems is a count") {
            return false;
        }
    }
    if let (Some(prefix), Some(array)) = (object.get("prefixItems"), doc.as_array()) {
        if prefix.as_array().expect("prefixItems is an array").iter().zip(array).any(|(schema, item)| !schema_accepts(schema, root, item)) {
            return false;
        }
    }
    if let Some(negated) = object.get("not") {
        if schema_accepts(negated, root, doc) {
            return false;
        }
    }
    if let Some(branches) = object.get("oneOf") {
        let accepted = branches.as_array().expect("oneOf is an array").iter().filter(|branch| schema_accepts(branch, root, doc)).count();
        if accepted != 1 {
            return false;
        }
    }
    if let Some(types) = object.get("type") {
        let types: Vec<&str> = match types {
            JsonValue::String(t) => vec![t.as_str()],
            JsonValue::Array(all) => all.iter().map(|t| t.as_str().expect("a type name")).collect(),
            other => panic!("type {other}"),
        };
        let matches = |t: &str| match t {
            "object" => doc.is_object(),
            "array" => doc.is_array(),
            "string" => doc.is_string(),
            "boolean" => doc.is_boolean(),
            "null" => doc.is_null(),
            "integer" => doc.as_i64().is_some() || doc.as_u64().is_some(),
            "number" => doc.is_number(),
            other => panic!("the test evaluator does not know the type {other}"),
        };
        if !types.iter().any(|t| matches(t)) {
            return false;
        }
    }
    if let Some(bound) = object.get("minimum") {
        if let (Some(value), Some(bound)) = (doc.as_f64(), bound.as_f64()) {
            if value < bound {
                return false;
            }
        }
    }
    if let Some(bound) = object.get("maximum") {
        if let (Some(value), Some(bound)) = (doc.as_f64(), bound.as_f64()) {
            if value > bound {
                return false;
            }
        }
    }
    if let Some(map) = doc.as_object() {
        let required = object.get("required").and_then(|required| required.as_array()).into_iter().flatten();
        if required.into_iter().any(|key| !map.contains_key(key.as_str().expect("a required key"))) {
            return false;
        }
        let properties = object.get("properties").and_then(|properties| properties.as_object());
        for (key, value) in map {
            match properties.and_then(|properties| properties.get(key)) {
                Some(property) => {
                    if !schema_accepts(property, root, value) {
                        return false;
                    }
                }
                None => match object.get("additionalProperties") {
                    Some(JsonValue::Bool(false)) => return false,
                    Some(JsonValue::Bool(true)) | None => {}
                    Some(other) => {
                        if !schema_accepts(other, root, value) {
                            return false;
                        }
                    }
                },
            }
        }
    }
    if let Some(items) = object.get("items") {
        if let Some(array) = doc.as_array() {
            if array.iter().any(|item| !schema_accepts(items, root, item)) {
                return false;
            }
        }
    }
    true
}

#[test]
fn ch_13_stage_schema_discriminates_by_model() {
    let schema = committed_radios_schema();
    let stage = &schema["$defs"]["Stage"];
    let branches = stage["oneOf"].as_array().expect("Stage is a oneOf");
    assert_eq!(branches.len(), 7);
    let gain_table = branches.iter().find(|branch| branch["properties"]["model"]["const"] == "gain_table").expect("a gain_table branch");
    assert_eq!(gain_table["additionalProperties"], false);
    assert_eq!(gain_table["required"], json!(["model", "lookup", "points"]));
    let other = branches.iter().find(|branch| branch["properties"]["model"].get("pattern").is_some()).expect("a branch for models that are no built-in");
    assert_eq!(other["properties"]["model"]["type"], "string");
    assert_eq!(other["additionalProperties"], true);
    assert_eq!(other["required"], json!(["model", "version"]));
    assert_eq!(gain_table["properties"]["lookup"], json!({"$ref": "#/$defs/Lookup"}));
    let lookup = schema["$defs"]["Lookup"]["oneOf"].as_array().expect("Lookup is a oneOf");
    assert_eq!(lookup.iter().map(|branch| branch["const"].clone()).collect::<Vec<_>>(), vec![json!("nearest"), json!("linear")]);

    let accepts = |doc: &JsonValue| schema_accepts(stage, &schema, doc);
    let gain = json!({
        "model": "gain_table",
        "lookup": "nearest",
        "points": [{"frequency_hz": 1.0e9, "gain_db": 0.0, "db": 0.0, "deg": 0.0}]
    });
    assert!(accepts(&gain), "gain_table without a version is accepted");
    let mut gain_with_hash = gain.clone();
    gain_with_hash["version"] = json!("x");
    assert!(!accepts(&gain_with_hash), "gain_table takes no version");
    assert!(accepts(&json!({"model": "test.add", "version": "test.add 1"})), "an Other stage with its version is accepted");
    assert!(!accepts(&json!({"model": "test.add"})), "an Other stage without a version is refused");
    assert!(!accepts(&json!({"model": "test.add", "version": 1})), "an Other stage with a numeric version is refused");
}

/// CH-13: the open `model` and `version` of the schema are what `stage::table` registers, no stricter and no looser.
#[test]
fn ch_13_schema_open_branches_take_what_stage_table_registers() {
    let schema = serde_json::to_value(&ezsdr_sim::document_schemas()["radios"]).unwrap();
    let ids = ["lab.fir", "a.b.c", "a..", "lab. x", "fir", ".fir", "fir.", ".", "", "a\tb.c", "a.b\u{9f}"];
    let versions = ["1", "", "-", "--", "v 1", "a\nb"];
    for (id, version) in ids.iter().map(|id| (*id, "1")).chain(versions.iter().map(|version| ("lab.fir", *version))) {
        let registered = stage::table(&[StageImpl::new(id, version, Make::Stage(no_stage))]).is_ok();
        for name in ["Stage", "FrontEnd"] {
            let doc = json!({"model": id, "version": version});
            assert_eq!(schema_accepts(&schema["$defs"][name], &schema, &doc), registered, "{name}: {doc}");
        }
    }
    let empty = json!({"model": "gain_table", "lookup": "nearest", "points": []});
    assert!(!schema_accepts(&schema["$defs"]["Stage"], &schema, &empty), "a gain_table has a point");
}

/// CH-13: the schema takes what the reader takes: `frontend` is a `FrontEnd` object, not `null` (the reader refuses `null`).
#[test]
fn ch_13_schema_frontend_is_an_object_not_null() {
    let schema = committed_radios_schema();
    let property = &schema["$defs"]["Radio"]["properties"]["frontend"];
    assert_eq!(property["$ref"], "#/$defs/FrontEnd");
    assert!(property.get("anyOf").is_none(), "{property}");
    assert!(!schema.to_string().contains("\"null\""), "no field of this schema is nullable");
    assert!(!schema_accepts(&schema["$defs"]["FrontEnd"], &schema, &json!({"model": "gain_table", "version": "builtin"})), "a front end is never the built-in stage");
    assert_eq!(read_doc(json!({"radio": {"frontend": null}})).unwrap_err(), "CH-13: sim.radios.radio.frontend: must be an object");
}

#[test]
fn ch_13_schema_pins_key_patterns_and_db_ranges() {
    let schema = committed_radios_schema();
    let delays = &schema["$defs"]["Delays"];
    assert_eq!(delays["additionalProperties"], false);
    assert_eq!(delays["patternProperties"].as_object().expect("Delays has patternProperties").keys().map(String::as_str).collect::<Vec<_>>(), vec!["^[1-9][0-9]*$"]);
    for direction in ["tx", "rx"] {
        let patterns = schema["$defs"]["Radio"]["properties"][direction]["patternProperties"].as_object().expect("a channel map has patternProperties");
        assert_eq!(patterns.keys().map(String::as_str).collect::<Vec<_>>(), vec!["^(0|[1-9][0-9]*)$"], "{direction}");
    }
    let point = &schema["$defs"]["GainPoint"]["properties"];
    for field in ["db", "gain_db"] {
        assert_eq!(point[field]["minimum"].as_f64(), Some(-400.0), "{field} minimum");
        assert_eq!(point[field]["maximum"].as_f64(), Some(400.0), "{field} maximum");
    }
    for channel in ["TxChannel", "RxChannel"] {
        let shift = &schema["$defs"][channel]["properties"]["frequency_shift_hz"];
        assert_eq!(shift["minimum"].as_f64(), Some(-1e11), "{channel} frequency_shift_hz minimum");
        assert_eq!(shift["maximum"].as_f64(), Some(1e11), "{channel} frequency_shift_hz maximum");
    }
}

#[test]
fn ch_13_gain_table_new_refuses_an_invalid_grid() {
    let square = vec![point(0.0, 0.0, 0.0, 0.0), point(10.0, 0.0, 1.0, 1.0), point(0.0, 10.0, 2.0, 2.0), point(10.0, 10.0, 3.0, 3.0)];
    assert!(GainTable::new(Lookup::Linear, None, square).is_ok());
    assert!(GainTable::new(Lookup::Linear, None, vec![]).is_err());
    assert!(GainTable::new(Lookup::Linear, None, vec![point(0.0, 0.0, 0.0, 0.0), point(0.0, 0.0, 1.0, 1.0)]).is_err());
    assert!(GainTable::new(Lookup::Linear, None, vec![point(0.0, 0.0, 0.0, 0.0), point(10.0, 0.0, 1.0, 1.0), point(0.0, 10.0, 2.0, 2.0)]).is_err());
    assert!(GainTable::new(Lookup::Linear, None, vec![point(f64::NAN, 0.0, 0.0, 0.0)]).is_err());
    assert!(GainTable::new(Lookup::Linear, None, vec![point(0.0, 400.5, 0.0, 0.0)]).is_err());
    assert!(GainTable::new(Lookup::Linear, None, vec![point(0.0, -400.5, 0.0, 0.0)]).is_err());
    assert!(GainTable::new(Lookup::Linear, None, vec![point(0.0, 0.0, 400.5, 0.0)]).is_err());
    assert!(GainTable::new(Lookup::Linear, None, vec![point(0.0, 0.0, 0.0, 0.0), point(10.0, 0.0, -400.5, 0.0)]).is_err());
    assert!(GainTable::new(Lookup::Linear, None, vec![point(0.0, -400.0, 0.0, 0.0), point(0.0, 400.0, 400.0, 0.0)]).is_ok());
}

#[test]
fn ch_13_reader_reads_and_bounds_frequency_shift_hz() {
    let spec = read_doc(json!({
        "radio": {
            "tx": { "0": { "frequency_shift_hz": 1e11 } },
            "rx": { "1": { "frequency_shift_hz": -1e11 } }
        }
    }))
    .unwrap()
    .unwrap();
    assert_eq!(spec.radios[&id("radio")].tx[&0].frequency_shift_hz, 1e11);
    assert_eq!(spec.radios[&id("radio")].rx[&1].frequency_shift_hz, -1e11);
    let empty = read_doc(json!({ "radio": { "tx": { "0": {} }, "rx": { "0": {} } } })).unwrap().unwrap();
    assert_eq!(empty.radios[&id("radio")].tx[&0].frequency_shift_hz, 0.0);
    assert_eq!(empty.radios[&id("radio")].rx[&0].frequency_shift_hz, 0.0);
    let integer = read_doc(json!({ "radio": { "tx": { "0": { "frequency_shift_hz": 100_000_000_000u64 } } } })).unwrap().unwrap();
    assert_eq!(integer.radios[&id("radio")].tx[&0].frequency_shift_hz, 1e11);
    let up = f64::from_bits(1e11_f64.to_bits() + 1);
    let error = read_doc(json!({ "radio": { "tx": { "0": { "frequency_shift_hz": up } } } })).unwrap_err();
    assert_eq!(error, "CH-13: sim.radios.radio.tx.0.frequency_shift_hz: 100000000000.00002 is not in -1e11 ..= 1e11");
    let error = read_doc(json!({ "radio": { "rx": { "1": { "frequency_shift_hz": -up } } } })).unwrap_err();
    assert_eq!(error, "CH-13: sim.radios.radio.rx.1.frequency_shift_hz: -100000000000.00002 is not in -1e11 ..= 1e11");
    let error = read_doc(json!({ "radio": { "tx": { "0": { "frequency_shift_hz": 2e11 } } } })).unwrap_err();
    assert_eq!(error, "CH-13: sim.radios.radio.tx.0.frequency_shift_hz: 200000000000 is not in -1e11 ..= 1e11");
    for bad in [json!(f64::NAN), json!("1e3")] {
        let error = read_doc(json!({ "radio": { "tx": { "0": { "frequency_shift_hz": bad } } } })).unwrap_err();
        assert_eq!(error, "CH-13: sim.radios.radio.tx.0.frequency_shift_hz: must be a number", "for {bad}");
    }
}

#[test]
fn ch_13_reader_refuses() {
    let stage = |body: JsonValue| json!({"radio": {"tx": {"0": {"stages": [body]}}}});
    let gain_table = |lookup: &str, points: JsonValue| {
        json!({
            "model": "gain_table",
            "lookup": lookup,
            "points": points
        })
    };
    let one_point = || json!([{"frequency_hz": 1.0e9, "gain_db": 0.0, "db": 0.0, "deg": 0.0}]);
    let delay = |key: &str, value: JsonValue| json!({"radio": {"tx": {"0": {"loop_delay_samples": {key: value}}}}});
    let rate = |key: &str| format!("CH-13: sim.radios.radio.tx.0.loop_delay_samples.{key}: rate key must be a canonical positive integer in Hz");
    let delay_err = |key: &str, shown: &str| format!("CH-13: sim.radios.radio.tx.0.loop_delay_samples.{key}: {shown} is not in 0 ..= 65535");
    let channel_err = |key: &str| format!("CH-13: sim.radios.radio.tx.{key}: channel must be a canonical u16 (0 ..= 65535)");
    let unknown = |path: &str, field: &str, expected: &str| format!("CH-13: {path}: unknown field `{field}`, expected {expected}");

    let cases: Vec<(JsonValue, String)> = vec![
        (json!([]), "CH-13: sim.radios: must be an object".to_owned()),
        (json!({"radio": []}), "CH-13: sim.radios.radio: must be an object".to_owned()),
        (json!({"radio": {"tx": []}}), "CH-13: sim.radios.radio.tx: must be an object".to_owned()),
        (json!({"radio": {"tx": {"0": []}}}), "CH-13: sim.radios.radio.tx.0: must be an object".to_owned()),
        (json!({"radio": {"tx": {"0": {"stages": [[]]}}}}), "CH-13: sim.radios.radio.tx.0.stages[0]: must be an object".to_owned()),
        (stage(gain_table("linear", json!([[1.0e9, 0, -6, 30]]))), "CH-13: sim.radios.radio.tx.0.stages[0].points[0]: must be an object".to_owned()),
        (json!({"radio": {"chain": "X310"}}), "CH-13: sim.radios.radio.chain: must be an array of strings".to_owned()),
        (json!({"radio": {"tx": {"0": {"loop_delay_samples": []}}}}), "CH-13: sim.radios.radio.tx.0.loop_delay_samples: must be an object".to_owned()),
        (json!({"radio": {"tx": {"0": {"stages": {}}}}}), "CH-13: sim.radios.radio.tx.0.stages: must be an array".to_owned()),
        (json!({"A b": {}}), "CH-13: sim.radios.A b: radio name \"A b\" is not an Ident".to_owned()),
        (json!({"radio": {"frontend": {}}}), "CH-13: sim.radios.radio.frontend: model is required".to_owned()),
        (json!({"radio": {"frontend": []}}), "CH-13: sim.radios.radio.frontend: must be an object".to_owned()),
        (json!({"radio": {"frontend": {"model": 5}}}), "CH-13: sim.radios.radio.frontend: model must be a string".to_owned()),
        (json!({"radio": {"reference_ppm": 1.0}}), unknown("sim.radios.radio", "reference_ppm", "one of `chain`, `tx`, `rx`, `frontend`")),
        (json!({"radio": {"time_offset_ns": 1}}), unknown("sim.radios.radio", "time_offset_ns", "one of `chain`, `tx`, `rx`, `frontend`")),
        (
            json!({"radio": {"tx": {"0": {"frequency_offset_hz": 0.0}}}}),
            unknown("sim.radios.radio.tx.0", "frequency_offset_hz", "one of `loop_delay_samples`, `tx_delay_samples`, `frequency_shift_hz`, `stages`"),
        ),
        (json!({"radio": {"rx": {"0": {"carrier": 0.0}}}}), unknown("sim.radios.radio.rx.0", "carrier", "one of `rx_delay_samples`, `frequency_shift_hz`, `stages`")),
        (json!({"radio": {"rx": {"0": {"loop_delay_samples": {}}}}}), unknown("sim.radios.radio.rx.0", "loop_delay_samples", "one of `rx_delay_samples`, `frequency_shift_hz`, `stages`")),
        (json!({"radio": {"tx": {"x": {}}}}), channel_err("x")),
        (json!({"radio": {"tx": {"01": {}}}}), channel_err("01")),
        (json!({"radio": {"tx": {"-1": {}}}}), channel_err("-1")),
        (json!({"radio": {"tx": {"65536": {}}}}), channel_err("65536")),
        (delay("1e6", json!(44)), rate("1e6")),
        (delay("01000000", json!(44)), rate("01000000")),
        (delay("0", json!(44)), rate("0")),
        (delay("-5", json!(44)), rate("-5")),
        (delay("1000000", json!(-1)), delay_err("1000000", "-1")),
        (delay("1000000", json!(65_536)), delay_err("1000000", "65536")),
        (delay("1000000", json!(1.5)), delay_err("1000000", "1.5")),
        (delay("1000000", json!("3")), delay_err("1000000", "\"3\"")),
        (
            json!({"radio": {"tx": {"0": {"loop_delay_samples": {"1000000": 44}, "tx_delay_samples": {"1000000": 45}}}}}),
            "CH-13: sim.radios.radio.tx.0: loop_delay_samples and tx_delay_samples are exclusive".to_owned(),
        ),
        (stage(json!({"model": 1})), "CH-13: sim.radios.radio.tx.0.stages[0]: model must be a string".to_owned()),
        (stage(json!({"lookup": "linear", "points": one_point()})), "CH-13: sim.radios.radio.tx.0.stages[0]: model is required".to_owned()),
        (
            json!({"radio": {"tx": {"0": {"stages": [gain_table("linear", one_point()), json!({"model": "gain_table", "points": one_point()})]}}}}),
            "CH-13: sim.radios.radio.tx.0.stages[1]: lookup is required (\"nearest\" or \"linear\")".to_owned(),
        ),
        (stage(json!({"model": "gain_table", "lookup": "linear", "source": 1, "points": one_point()})), "CH-13: sim.radios.radio.tx.0.stages[0].source: must be a string".to_owned()),
        (stage(gain_table("cubic", one_point())), "CH-13: sim.radios.radio.tx.0.stages[0]: lookup \"cubic\" must be \"nearest\" or \"linear\"".to_owned()),
        (stage(json!({"model": "gain_table", "lookup": "linear"})), "CH-13: sim.radios.radio.tx.0.stages[0]: points is required".to_owned()),
        (stage(gain_table("linear", json!({}))), "CH-13: sim.radios.radio.tx.0.stages[0].points: must be an array".to_owned()),
        (stage(gain_table("linear", json!([]))), "CH-13: sim.radios.radio.tx.0.stages[0].points: must not be empty".to_owned()),
        (stage(gain_table("linear", json!([{"frequency_hz": 1.0e9, "gain_db": 0.0, "db": 0.0}]))), "CH-13: sim.radios.radio.tx.0.stages[0].points[0]: deg is required".to_owned()),
        (
            stage(gain_table("linear", json!([{"frequency_hz": "1e9", "gain_db": 0.0, "db": 0.0, "deg": 0.0}]))),
            "CH-13: sim.radios.radio.tx.0.stages[0].points[0].frequency_hz: must be a number".to_owned(),
        ),
        (
            stage(gain_table(
                "linear",
                json!([
                    {"frequency_hz": 1.0e9, "gain_db": 0.0, "db": 0.0, "deg": 0.0},
                    {"frequency_hz": 1.0e9, "gain_db": 0.0, "db": 1.0, "deg": 1.0}
                ]),
            )),
            "CH-13: sim.radios.radio.tx.0.stages[0].points[1]: duplicates an earlier point (same rounded frequency_hz and gain_db)".to_owned(),
        ),
        (
            stage(gain_table(
                "linear",
                json!([
                    {"frequency_hz": 0.0, "gain_db": 0.0, "db": 0.0, "deg": 0.0},
                    {"frequency_hz": -0.0, "gain_db": 0.0, "db": 1.0, "deg": 1.0}
                ]),
            )),
            "CH-13: sim.radios.radio.tx.0.stages[0].points[1]: duplicates an earlier point (same rounded frequency_hz and gain_db)".to_owned(),
        ),
        (
            stage(gain_table(
                "linear",
                json!([
                    {"frequency_hz": 1.0e9, "gain_db": 0.0, "db": 0.0, "deg": 0.0},
                    {"frequency_hz": 1.0e9 + 0.4, "gain_db": 0.0, "db": 1.0, "deg": 1.0}
                ]),
            )),
            "CH-13: sim.radios.radio.tx.0.stages[0].points[1]: duplicates an earlier point (same rounded frequency_hz and gain_db)".to_owned(),
        ),
        (
            stage(gain_table(
                "linear",
                json!([
                    {"frequency_hz": 0.0, "gain_db": 0.0, "db": 0.0, "deg": 0.0},
                    {"frequency_hz": 10.0, "gain_db": 0.0, "db": 1.0, "deg": 1.0},
                    {"frequency_hz": 0.0, "gain_db": 10.0, "db": 2.0, "deg": 2.0}
                ]),
            )),
            "CH-13: sim.radios.radio.tx.0.stages[0].points: points are not a rectangular grid over frequency_hz and gain_db".to_owned(),
        ),
        (
            stage(gain_table("linear", json!([{"frequency_hz": 0.0, "gain_db": 0.0, "db": 400.0001, "deg": 0.0}]))),
            "CH-13: sim.radios.radio.tx.0.stages[0].points[0].db: 400.0001 is not in -400 ..= 400".to_owned(),
        ),
        (
            stage(gain_table("linear", json!([{"frequency_hz": 0.0, "gain_db": 0.0, "db": -400.0001, "deg": 0.0}]))),
            "CH-13: sim.radios.radio.tx.0.stages[0].points[0].db: -400.0001 is not in -400 ..= 400".to_owned(),
        ),
        (
            stage(gain_table("linear", json!([{"frequency_hz": 0.0, "gain_db": 401, "db": 0.0, "deg": 0.0}]))),
            "CH-13: sim.radios.radio.tx.0.stages[0].points[0].gain_db: 401 is not in -400 ..= 400".to_owned(),
        ),
        (stage(json!({"model": "lab.cubic"})), "CH-13: sim.radios.radio.tx.0.stages[0]: model lab.cubic is not in this server (see the server's --list-stages)".to_owned()),
        (
            stage(json!({
                "model": "gain_table",
                "lookup": "linear",
                "points": one_point(),
                "version": "x"
            })),
            unknown("sim.radios.radio.tx.0.stages[0]", "version", "one of `model`, `lookup`, `source`, `points`"),
        ),
        (sized_document(radios::MAX_DOCUMENT_BYTES + 1), format!("CH-13: sim.radios: {} bytes exceeds 1 MiB ({} bytes)", radios::MAX_DOCUMENT_BYTES + 1, radios::MAX_DOCUMENT_BYTES)),
    ];
    for (doc, expected) in cases {
        let got = read_doc(doc.clone()).expect_err(&format!("document must be refused: {doc}"));
        assert_eq!(got, expected, "for {doc}");
    }
}

#[test]
fn ch_13_reader_checks_the_stage_hash() {
    let stage = |body: JsonValue| json!({"radio": {"tx": {"0": {"stages": [body]}}}});
    let path = "sim.radios.radio.tx.0.stages[0]";
    let value = json!({"model": "test.add", "version": "test.add 1", "c": [1, 2]});
    let spec = read_doc(stage(value.clone())).unwrap().unwrap();
    let StageSpec::Other { model, value: kept } = &spec.radios[&id("radio")].tx[&0].stages[0] else { panic!("test.add is another stage") };
    assert_eq!(model, "test.add");
    assert_eq!(kept, &value);
    let cases: Vec<(JsonValue, String)> = vec![
        (json!({"model": "test.add"}), format!("CH-13: {path}: version is required for model test.add (this server's is \"test.add 1\")")),
        (json!({"model": "test.add", "version": 1}), format!("CH-13: {path}: version must be a string")),
        (
            json!({"model": "test.add", "version": "test.add 0"}),
            format!("CH-13: {path}: model test.add has version \"test.add 1\" in this server, not \"test.add 0\" (see the server's --list-stages)"),
        ),
        (json!({"model": "lab.cubic"}), format!("CH-13: {path}: model lab.cubic is not in this server (see the server's --list-stages)")),
    ];
    for (body, expected) in cases {
        let got = read_doc(stage(body.clone())).expect_err(&format!("stage must be refused: {body}"));
        assert_eq!(got, expected, "for {body}");
    }
    let gain = json!({
        "model": "gain_table",
        "lookup": "nearest",
        "points": [{"frequency_hz": 1.0e9, "gain_db": 0.0, "db": 0.0, "deg": 0.0}],
        "version": "x"
    });
    let got = read_doc(stage(gain)).expect_err("gain_table takes no version");
    assert_eq!(got, format!("CH-13: {path}: unknown field `version`, expected one of `model`, `lookup`, `source`, `points`"));
}

fn no_front_end(_params: &JsonValue, _context: &FrontEndContext) -> Result<Box<dyn FrontEnd>, String> {
    Err("unused".to_owned())
}

/// A front end in a channel's stages is refused in the words of its kind, in the order id, kind, version: with or without a version, with a wrong version alike, and without the `--list-stages` hint
/// (a front end is on this server; the fix is where it is written).
#[test]
fn ch_13_reader_refuses_a_front_end_in_stages() {
    let mut table = table_with_test_add();
    table.push(StageImpl::new("test.fe", "test.fe 1", Make::FrontEnd(no_front_end)));
    for (side, path) in [("tx", "sim.radios.radio.tx.0.stages[0]"), ("rx", "sim.radios.radio.rx.0.stages[0]")] {
        for body in [json!({"model": "test.fe", "version": "test.fe 1"}), json!({"model": "test.fe"}), json!({"model": "test.fe", "version": "test.fe 0"}), json!({"model": "test.fe", "version": 5})] {
            let doc = json!({"radio": {side: {"0": {"stages": [body.clone()]}}}});
            let got = radios::read(&env(doc), &table).expect_err(&format!("{body} must be refused"));
            assert_eq!(got, format!("CH-13: {path}: model test.fe is a front end, not a stage; put it in sim.radios.radio.frontend"), "for {side} {body}");
            assert!(!got.contains("--list-stages"));
        }
    }
    // a model the table lacks keeps the old words, with the hint
    let doc = json!({"radio": {"tx": {"0": {"stages": [{"model": "test.nope"}]}}}});
    assert_eq!(radios::read(&env(doc), &table).unwrap_err(), "CH-13: sim.radios.radio.tx.0.stages[0]: model test.nope is not in this server (see the server's --list-stages)");
}

/// CH-14: `frontend` is a radio's one front end; the model's id, kind and version are read in the words of a stage, with the path `sim.radios.<radio>.frontend`, and the parameters are kept as written.
#[test]
fn ch_13_reader_reads_a_front_end() {
    let mut table = table_with_test_add();
    table.push(StageImpl::new("test.fe", "test.fe 1", Make::FrontEnd(no_front_end)));
    let value = json!({"model": "test.fe", "version": "test.fe 1", "c": [1, 2]});
    let spec = radios::read(&env(json!({"radio": {"frontend": value.clone()}})), &table).unwrap().unwrap();
    let front_end = spec.radios.values().next().unwrap().frontend.as_ref().expect("the front end is read");
    assert_eq!(front_end.model, "test.fe");
    assert_eq!(front_end.value, value);
    let path = "sim.radios.radio.frontend";
    for (body, want) in [
        (json!({"model": "test.fe"}), format!("CH-13: {path}: version is required for model test.fe (this server's is \"test.fe 1\")")),
        (json!({"model": "test.fe", "version": 1}), format!("CH-13: {path}: version must be a string")),
        (json!({"model": "test.fe", "version": "test.fe 0"}), format!("CH-13: {path}: model test.fe has version \"test.fe 1\" in this server, not \"test.fe 0\" (see the server's --list-stages)")),
        (json!({"model": "test.nope"}), format!("CH-13: {path}: model test.nope is not in this server (see the server's --list-stages)")),
    ] {
        assert_eq!(radios::read(&env(json!({"radio": {"frontend": body.clone()}})), &table).unwrap_err(), want, "for {body}");
    }
}

/// CH-14: a stage in `frontend` is refused in the words of its kind, in the order id, kind, version, and without the `--list-stages` hint.
#[test]
fn ch_13_reader_refuses_a_stage_in_frontend() {
    let table = table_with_test_add();
    let path = "sim.radios.radio.frontend";
    for body in [
        json!({"model": "test.add", "version": "test.add 1"}),
        json!({"model": "test.add"}),
        json!({"model": "test.add", "version": "test.add 0"}),
        json!({"model": "gain_table"}),
        json!({"model": "gain_table", "points": []}),
    ] {
        let model = body["model"].as_str().unwrap();
        let got = radios::read(&env(json!({"radio": {"frontend": body.clone()}})), &table).expect_err(&format!("{body} must be refused"));
        assert_eq!(got, format!("CH-13: {path}: model {model} is a stage, not a front end; put it in a channel's stages"), "for {body}");
        assert!(!got.contains("--list-stages"));
    }
}

#[test]
fn ch_13_check() {
    let effective = BTreeMap::from([(id("a"), BTreeMap::<Key, Value>::new()), (id("b"), BTreeMap::<Key, Value>::new())]);
    let empty = BTreeMap::new();
    let check = RadiosCheck::builtin();
    assert_eq!(check.section(), &namespace("sim.radios"));
    assert_eq!(check.stages(), &[CheckStage::Validate]);

    let valid = json!({
        "a": {"tx": {"0": {"loop_delay_samples": {"1000000": 44}, "stages": [gain_stage_params(-6.0, 30.0)]}}}
    });
    assert!(check.check(&valid, &effective, &empty, CheckStage::Validate).is_empty());

    let violations = check.check(&json!({"y": {}, "x": {}}), &effective, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 2);
    assert_eq!(violations[0].reason, "CH-13: x names no resource of this Run; its resources are `a`, `b`");
    assert_eq!(violations[1].reason, "CH-13: y names no resource of this Run; its resources are `a`, `b`");
    for violation in &violations {
        assert_eq!(violation.check, namespace("sim.radios"));
        assert_eq!(violation.key, None);
        assert_eq!(violation.requested, None);
    }

    let out_of_range = json!({"a": {"tx": {"0": {"frequency_shift_hz": 2e11}}}});
    let violations = check.check(&out_of_range, &effective, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].reason, "CH-13: sim.radios.a.tx.0.frequency_shift_hz: 200000000000 is not in -1e11 ..= 1e11");
    assert_eq!(violations[0].check, namespace("sim.radios"));

    let malformed = json!({"a": {"bogus": {}}});
    let expected_reason = radios::read(&env(malformed.clone()), &stage::builtin()).unwrap_err();
    let violations = check.check(&malformed, &effective, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].reason, expected_reason);
    assert!(violations[0].reason.starts_with("CH-13: sim.radios.a: unknown field"));
    let no_model = json!({"a": {"frontend": {}}});
    let violations = check.check(&no_model, &effective, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].reason, "CH-13: sim.radios.a.frontend: model is required");
}

#[test]
fn ch_13_lookup_by_hand() {
    // (1) One frequency axis, rounded to the 1 Hz grid before the comparison and interpolation.
    let table = gain_table(Lookup::Linear, vec![point(1.0e9, 0.0, 0.0, 0.0), point(1.0e9 + 10.0, 0.0, 10.0, 90.0)]);
    assert_lookup(radios::lookup(&table, 1_000_000_000.4, 0.0), Class::Exact, 0.0, 0.0, "(1) exact after rounding");
    assert_lookup(radios::lookup(&table, 1_000_000_000.6, 0.0), Class::Interpolated, 1.0, 9.0, "(1) t = 0.1");

    // (2) Two axes in the middle: bilinear, the frequency axis first (order matters for the angle).
    let table = gain_table(Lookup::Linear, vec![point(0.0, 0.0, 0.0, -170.0), point(10.0, 0.0, 10.0, -170.0), point(0.0, 20.0, 100.0, -60.0), point(10.0, 20.0, 120.0, 60.0)]);
    assert_lookup(radios::lookup(&table, 5.0, 10.0), Class::Interpolated, 57.5, -85.0, "(2) bilinear frequency first");

    // (3) One axis outside: Outside and the end value, no extrapolation.
    let table = gain_table(Lookup::Linear, vec![point(0.0, 0.0, 1.0, 10.0), point(10.0, 0.0, 3.0, 30.0)]);
    assert_lookup(radios::lookup(&table, 20.0, 0.0), Class::Outside, 3.0, 30.0, "(3) above the end");
    assert_lookup(radios::lookup(&table, -5.0, 0.0), Class::Outside, 1.0, 10.0, "(3) below the start");

    // (4) 170 and -170: the short arc through 180 (a long arc would be 0).
    let table = gain_table(Lookup::Linear, vec![point(0.0, 0.0, 0.0, 170.0), point(10.0, 0.0, 0.0, -170.0)]);
    let got = radios::lookup(&table, 5.0, 0.0);
    assert_eq!(got.1, Class::Interpolated);
    assert!((got.0.0).abs() <= 1e-12);
    assert!((got.0.1.abs() - 180.0).abs() <= 1e-12, "(4) deg {}", got.0.1);

    // (5) 0 and 180: exactly 180 degrees goes the -180 way.
    let table = gain_table(Lookup::Linear, vec![point(0.0, 0.0, 0.0, 0.0), point(10.0, 0.0, 0.0, 180.0)]);
    assert_lookup(radios::lookup(&table, 5.0, 0.0), Class::Interpolated, 0.0, -90.0, "(5) 180 degrees");

    // (6) -540 folds to -180 before the arc.
    let table = gain_table(Lookup::Linear, vec![point(0.0, 0.0, 0.0, 0.0), point(10.0, 0.0, 0.0, -540.0)]);
    assert_lookup(radios::lookup(&table, 5.0, 0.0), Class::Interpolated, 0.0, -90.0, "(6) -540 folded");

    // (7) A one-value axis is Exact only on its value and Outside elsewhere.
    let table = gain_table(Lookup::Linear, vec![point(1.0e9, 0.0, 5.0, 15.0)]);
    assert_lookup(radios::lookup(&table, 1.0e9, 0.0), Class::Exact, 5.0, 15.0, "(7) exact point");
    assert_lookup(radios::lookup(&table, 1.0e9 + 2.0, 0.0), Class::Outside, 5.0, 15.0, "(7) outside frequency");
    assert_lookup(radios::lookup(&table, 1.0e9, 5.0), Class::Outside, 5.0, 15.0, "(7) outside gain");
    let table = gain_table(Lookup::Linear, vec![point(1.0e9, 0.0, 1.0, 0.0), point(1.0e9, 20.0, 3.0, 0.0)]);
    assert_lookup(radios::lookup(&table, 1.0e9 + 1.0, 10.0), Class::Outside, 2.0, 0.0, "(7) one-value axis outside wins");

    // (8) nearest ties choose the smaller side.
    let table = gain_table(Lookup::Nearest, vec![point(0.0, 0.0, 1.0, 0.0), point(10.0, 0.0, 2.0, 0.0), point(0.0, 20.0, 3.0, 0.0), point(10.0, 20.0, 4.0, 0.0)]);
    assert_lookup(radios::lookup(&table, 5.0, 0.0), Class::Interpolated, 1.0, 0.0, "(8) frequency tie");
    assert_lookup(radios::lookup(&table, 5.0, 20.0), Class::Interpolated, 3.0, 0.0, "(8) frequency tie high");
    assert_lookup(radios::lookup(&table, 0.0, 10.0), Class::Interpolated, 1.0, 0.0, "(8) gain tie");

    // (9) A table spanning +-1e308 Hz keeps t finite by halving before the subtraction.
    let table = gain_table(Lookup::Linear, vec![point(-1.0e308, 0.0, -10.0, 0.0), point(1.0e308, 0.0, 10.0, 0.0)]);
    let got = radios::lookup(&table, 0.0, 0.0);
    assert_eq!(got.1, Class::Interpolated);
    assert!(got.0.0.is_finite() && got.0.1.is_finite(), "(9) finite: {got:?}");
    assert_lookup(got, Class::Interpolated, 0.0, 0.0, "(9) halved t");
    assert_lookup(radios::lookup(&table, 5.0e307, 0.0), Class::Interpolated, 5.0, 0.0, "(9) halved t = 3/4");
}

#[test]
fn ch_13_nearest_folds_the_phase_into_minus_180_to_180() {
    let table = gain_table(Lookup::Nearest, vec![point(1.0e9, 0.0, 1.0, 720.25)]);
    assert_lookup(radios::lookup(&table, 1.0e9, 0.0), Class::Exact, 1.0, 0.25, "nearest folds deg");
}

#[test]
fn ch_13_nearest_index_halves_before_subtracting() {
    let table = gain_table(Lookup::Nearest, vec![point(-1.5e308, 0.0, 1.0, 0.0), point(-1.0e308, 0.0, 2.0, 0.0)]);
    assert_lookup(radios::lookup(&table, 1.0e308, 0.0), Class::Outside, 2.0, 0.0, "nearest at an extreme frequency");
}

fn ref_fold(v: f64) -> f64 {
    (v + 180.0).rem_euclid(360.0) - 180.0
}

fn ref_axis(values: &[f64]) -> Vec<f64> {
    let mut out: Vec<f64> = values.to_vec();
    out.sort_by(|a, b| a.total_cmp(b));
    out.dedup_by(|a, b| *a == *b);
    out
}

fn ref_axis_class(values: &[f64], x: f64) -> Class {
    if values.contains(&x) {
        Class::Exact
    } else if x < values[0] || x > values[values.len() - 1] {
        Class::Outside
    } else {
        Class::Interpolated
    }
}

fn ref_nearest(values: &[f64], x: f64) -> (usize, bool) {
    let mut best = 0;
    let mut best_distance = f64::INFINITY;
    let mut ties = 0;
    for (index, value) in values.iter().enumerate() {
        let distance = (x - *value).abs();
        if distance < best_distance {
            best = index;
            best_distance = distance;
            ties = 1;
        } else if distance == best_distance {
            ties += 1;
            if *value < values[best] {
                best = index;
            }
        }
    }
    (best, ties > 1)
}

fn ref_linear(values: &[f64], x: f64) -> (Class, usize, usize, f64) {
    if values.len() == 1 {
        return if values[0] == x { (Class::Exact, 0, 0, 0.0) } else { (Class::Outside, 0, 0, 0.0) };
    }
    for (index, value) in values.iter().enumerate() {
        if *value == x {
            return (Class::Exact, index, index, 0.0);
        }
    }
    if x < values[0] {
        return (Class::Outside, 0, 0, 0.0);
    }
    if x > values[values.len() - 1] {
        return (Class::Outside, values.len() - 1, values.len() - 1, 0.0);
    }
    for pair in values.windows(2) {
        if pair[0] < x && x < pair[1] {
            let t = (x / 2.0 - pair[0] / 2.0) / (pair[1] / 2.0 - pair[0] / 2.0);
            let index = values.iter().position(|value| *value == pair[0]).unwrap();
            return (Class::Interpolated, index, index + 1, t);
        }
    }
    unreachable!("x lies between two grid values")
}

fn ref_combine(a: Class, b: Class) -> Class {
    if a == Class::Outside || b == Class::Outside {
        Class::Outside
    } else if a == Class::Interpolated || b == Class::Interpolated {
        Class::Interpolated
    } else {
        Class::Exact
    }
}

fn ref_interp(a: f64, b: f64, t: f64) -> f64 {
    a + t * (b - a)
}

fn ref_deg(a: f64, b: f64, t: f64, wraps: &mut bool) -> f64 {
    let a = ref_fold(a);
    let b = ref_fold(b);
    if (b - a).abs() > 180.0 {
        *wraps = true;
    }
    a + t * ref_fold(b - a)
}

fn ref_point(points: &[GainPoint], frequency_hz: f64, gain_db: f64) -> &GainPoint {
    points.iter().find(|point| point.frequency_hz.round() == frequency_hz && point.gain_db == gain_db).expect("grid point")
}

fn ref_lookup(points: &[GainPoint], lookup: Lookup, frequency_hz: f64, gain_db: f64) -> ((f64, f64), Class, bool) {
    let frequencies = ref_axis(&points.iter().map(|point| point.frequency_hz.round()).collect::<Vec<_>>());
    let gains = ref_axis(&points.iter().map(|point| point.gain_db).collect::<Vec<_>>());
    let x = frequency_hz.round();
    let mut wraps = false;
    match lookup {
        Lookup::Nearest => {
            let (fi, f_tie) = ref_nearest(&frequencies, x);
            let (gi, g_tie) = ref_nearest(&gains, gain_db);
            let point = ref_point(points, frequencies[fi], gains[gi]);
            let class = ref_combine(ref_axis_class(&frequencies, x), ref_axis_class(&gains, gain_db));
            ((point.db, point.deg), class, f_tie || g_tie)
        }
        Lookup::Linear => {
            let (f_class, f0, f1, tf) = ref_linear(&frequencies, x);
            let (g_class, g0, g1, tg) = ref_linear(&gains, gain_db);
            let p00 = ref_point(points, frequencies[f0], gains[g0]);
            let p10 = ref_point(points, frequencies[f1], gains[g0]);
            let p01 = ref_point(points, frequencies[f0], gains[g1]);
            let p11 = ref_point(points, frequencies[f1], gains[g1]);
            let db0 = ref_interp(p00.db, p10.db, tf);
            let db1 = ref_interp(p01.db, p11.db, tf);
            let db = ref_interp(db0, db1, tg);
            let deg0 = ref_deg(p00.deg, p10.deg, tf, &mut wraps);
            let deg1 = ref_deg(p01.deg, p11.deg, tf, &mut wraps);
            let deg = ref_deg(deg0, deg1, tg, &mut wraps);
            ((db, deg), ref_combine(f_class, g_class), wraps)
        }
    }
}

#[test]
fn ch_13_lookup_against_a_reference() {
    let mut ties = 0;
    let mut both_outside = 0;
    let mut one_outside = 0;
    let mut exact = 0;
    let mut wraps = 0;
    let mut single_axis = 0;
    let fractions = [-0.4, -0.1, 0.0, 0.1, 0.4];
    for seed in 0..1_000_u64 {
        let mut rng = SimRng::new(seed, "s1a-radios-reference");
        let frequency_count = 1 + rng.below(4) as usize;
        let frequency_start = rng.below((4 - frequency_count + 1) as u64) as usize;
        let frequency_bases: Vec<f64> = (0..frequency_count).map(|index| 1_000_000.0 + 20.0 * (frequency_start + index) as f64).collect();
        let frequencies: Vec<f64> = frequency_bases.iter().map(|base| base + fractions[rng.below(5) as usize]).collect();
        let gain_count = 1 + rng.below(3) as usize;
        let gain_start = rng.below((4 - gain_count + 1) as u64) as usize;
        let gains: Vec<f64> = (0..gain_count).map(|index| 10.0 * (gain_start + index) as f64).collect();
        let lookup = if rng.below(2) == 0 { Lookup::Nearest } else { Lookup::Linear };
        let mut points = Vec::new();
        for &frequency in &frequencies {
            for &gain in &gains {
                let db = -400.0 + rng.below(800_001) as f64 / 1_000.0;
                let magnitude = 150.0 + rng.below(31) as f64;
                let sign = if rng.below(2) == 0 { 1.0 } else { -1.0 };
                let turns = (rng.below(3) as f64 - 1.0) * 360.0;
                let deg = sign * magnitude + turns;
                points.push(point(frequency, gain, db, deg));
            }
        }
        let small = |rng: &mut SimRng| fractions[rng.below(5) as usize];
        let (query_frequency, query_gain) = match seed % 6 {
            0 => {
                let f = frequency_bases[rng.below(frequency_count as u64) as usize] + small(&mut rng);
                let g = gains[rng.below(gain_count as u64) as usize];
                (f, g)
            }
            1 => {
                let target = if frequency_count > 1 {
                    let index = rng.below((frequency_count - 1) as u64) as usize;
                    (frequency_bases[index] + frequency_bases[index + 1]) / 2.0
                } else {
                    frequency_bases[0]
                };
                let g = gains[rng.below(gain_count as u64) as usize];
                (target + small(&mut rng), g)
            }
            2 => {
                let f = frequency_bases[rng.below(frequency_count as u64) as usize] + small(&mut rng);
                let target = if gain_count > 1 {
                    let index = rng.below((gain_count - 1) as u64) as usize;
                    (gains[index] + gains[index + 1]) / 2.0
                } else {
                    gains[0]
                };
                (f, target)
            }
            3 => {
                let span = (frequency_bases[frequency_count - 1] - frequency_bases[0]) / 20.0;
                let index = rng.below(span as u64 + 1) as f64;
                let f = frequency_bases[0] + 20.0 * index + small(&mut rng);
                let low = gains[0];
                let high = gains[gain_count - 1];
                let g = low + rng.below(1_001) as f64 / 1_000.0 * (high - low);
                (f, g)
            }
            4 => {
                if rng.below(2) == 0 {
                    let low = frequency_bases[0];
                    let high = frequency_bases[frequency_count - 1];
                    let f = if rng.below(2) == 0 { low - 1.0 - rng.below(40) as f64 } else { high + 1.0 + rng.below(40) as f64 } + small(&mut rng);
                    let g = gains[rng.below(gain_count as u64) as usize];
                    (f, g)
                } else {
                    let f = frequency_bases[rng.below(frequency_count as u64) as usize] + small(&mut rng);
                    let low = gains[0];
                    let high = gains[gain_count - 1];
                    let g = if rng.below(2) == 0 { low - 1.0 - rng.below(40) as f64 } else { high + 1.0 + rng.below(40) as f64 };
                    (f, g)
                }
            }
            _ => {
                let low_f = frequency_bases[0];
                let high_f = frequency_bases[frequency_count - 1];
                let f = if rng.below(2) == 0 { low_f - 1.0 - rng.below(40) as f64 } else { high_f + 1.0 + rng.below(40) as f64 } + small(&mut rng);
                let low_g = gains[0];
                let high_g = gains[gain_count - 1];
                let g = if rng.below(2) == 0 { low_g - 1.0 - rng.below(40) as f64 } else { high_g + 1.0 + rng.below(40) as f64 };
                (f, g)
            }
        };
        let table = gain_table(lookup, points.clone());
        let got = radios::lookup(&table, query_frequency, query_gain);
        let (expected, class, wrapped) = ref_lookup(&points, lookup, query_frequency, query_gain);
        assert_eq!(got.1, class, "seed {seed}: class for ({query_frequency}, {query_gain}) in {table:?}");
        assert!((got.0.0 - expected.0).abs() <= 1e-12, "seed {seed}: db {} vs {} for ({query_frequency}, {query_gain})", got.0.0, expected.0);
        let degree_difference = ((got.0.1 - expected.1 + 180.0).rem_euclid(360.0) - 180.0).abs();
        assert!(degree_difference <= 1e-9, "seed {seed}: deg {} vs {} for ({query_frequency}, {query_gain})", got.0.1, expected.1);
        assert!(got.0.0.is_finite() && got.0.1.is_finite(), "seed {seed}: non-finite {got:?}");

        let frequencies_axis = ref_axis(&points.iter().map(|point| point.frequency_hz.round()).collect::<Vec<_>>());
        let gains_axis = ref_axis(&points.iter().map(|point| point.gain_db).collect::<Vec<_>>());
        let f_class = ref_axis_class(&frequencies_axis, query_frequency.round());
        let g_class = ref_axis_class(&gains_axis, query_gain);
        if class == Class::Exact {
            exact += 1;
        }
        if lookup == Lookup::Nearest {
            let (_, f_tie) = ref_nearest(&frequencies_axis, query_frequency.round());
            let (_, g_tie) = ref_nearest(&gains_axis, query_gain);
            if f_tie || g_tie {
                ties += 1;
            }
        }
        if wrapped {
            wraps += 1;
        }
        match (f_class, g_class) {
            (Class::Outside, Class::Outside) => both_outside += 1,
            (Class::Outside, _) | (_, Class::Outside) => one_outside += 1,
            _ => {}
        }
        if frequency_count == 1 || gain_count == 1 {
            single_axis += 1;
        }
    }
    assert!(ties >= 50, "ties {ties}");
    assert!(both_outside >= 50, "both outside {both_outside}");
    assert!(one_outside >= 50, "one outside {one_outside}");
    assert!(exact >= 50, "exact {exact}");
    assert!(wraps >= 50, "wraps {wraps}");
    assert!(single_axis >= 25, "single axis {single_axis}");
}

fn quantize(x: f32) -> i16 {
    (x * 32767.0).round_ties_even() as i16
}

#[test]
fn ch_13_a_gain_table_scales_by_its_factor() {
    let points = vec![point(1.0e9, 0.0, -6.0, 30.0), point(2.0e9, 0.0, 0.0, 90.0), point(1.0e9, 20.0, 3.0, -120.0), point(2.0e9, 20.0, -2.0, 170.0)];
    let corners = [
        json!({"frequency_hz": 1.0e9, "gain_db": 0.0, "db": -6.0, "deg": 30.0}),
        json!({"frequency_hz": 2.0e9, "gain_db": 0.0, "db": 0.0, "deg": 90.0}),
        json!({"frequency_hz": 1.0e9, "gain_db": 20.0, "db": 3.0, "deg": -120.0}),
        json!({"frequency_hz": 2.0e9, "gain_db": 20.0, "db": -2.0, "deg": 170.0}),
    ];
    let params = json!({"model": "gain_table", "lookup": "linear", "points": corners});
    let table = GainTable::new(Lookup::Linear, None, points).expect("a valid test table");
    let mut stage = make_gain_stage(&params);
    let begins = [
        Begin::new(Why::Burst, RootInstant::tick(0), Rational::new(1_000_000, 1).unwrap(), 1.0e9, 0.0),
        Begin::new(Why::Burst, RootInstant::tick(0), Rational::new(1_000_000, 1).unwrap(), 2.0e9, 0.0),
        Begin::new(Why::Burst, RootInstant::tick(0), Rational::new(1_000_000, 1).unwrap(), 1.0e9, 20.0),
        Begin::new(Why::Burst, RootInstant::tick(0), Rational::new(1_000_000, 1).unwrap(), 2.0e9, 20.0),
    ];
    let input = [Iq { re: 0.5, im: -0.25 }, Iq { re: 1.25, im: 0.75 }, Iq { re: -2.0, im: 3.5 }];
    let mut factors = Vec::new();
    for begin in &begins {
        stage.begin(begin);
        let mut output = input;
        stage.process(&mut output);
        let ((db, deg), _) = radios::lookup(&table, begin.frequency_hz, begin.gain_db);
        let amplitude = 10f64.powf(db / 20.0);
        let angle = deg * std::f64::consts::PI / 180.0;
        let g = (amplitude * angle.cos(), amplitude * angle.sin());
        for (sample, got) in input.iter().zip(&output) {
            let expected_re = sample.re * g.0 - sample.im * g.1;
            let expected_im = sample.re * g.1 + sample.im * g.0;
            assert_eq!(got.re.to_bits(), expected_re.to_bits(), "real part for {begin:?}");
            assert_eq!(got.im.to_bits(), expected_im.to_bits(), "imaginary part for {begin:?}");
        }
        factors.push(g);
    }
    for left in 0..factors.len() {
        for right in left + 1..factors.len() {
            assert_ne!(factors[left], factors[right], "begins {left} and {right} must give different factors");
        }
    }

    let mut identity = make_gain_stage(&gain_stage_params(0.0, 0.0));
    identity.begin(&begins[0]);
    let input = [Iq { re: -0.0, im: 0.5 }, Iq { re: -0.5, im: -0.0 }, Iq { re: 0.0, im: 0.0 }, Iq { re: 1.25, im: -2.5 }];
    let mut output = input;
    identity.process(&mut output);
    for (sample, got) in input.iter().zip(&output) {
        assert_eq!(got.re, sample.re, "identity real");
        assert_eq!(got.im, sample.im, "identity imaginary");
        assert_eq!(quantize(got.re as f32), quantize(sample.re as f32), "identity real wire code");
        assert_eq!(quantize(got.im as f32), quantize(sample.im as f32), "identity imaginary wire code");
    }
}

#[test]
fn ch_13_rate_key_and_delay_resolution() {
    let rate = |num, den| Rational::new(num, den).unwrap();
    assert_eq!(radios::rate_key(rate(1_000_000, 1)), 1_000_000);
    assert_eq!(radios::rate_key(rate(200_000_000, 3)), 66_666_667);
    assert_eq!(radios::rate_key(rate(5, 2)), 3);
    assert_eq!(radios::rate_key(rate(3, 2)), 2);
    let ratio = rate(1_000_000_000, 999_999_997);
    let nominal = rate(1_000_000_000, 1).checked_div(ratio).unwrap();
    assert_eq!(radios::rate_key(nominal), 999_999_997);

    let delays = Delays { samples: BTreeMap::from([(1_000_000, 44), (2_000_000, 36)]) };
    assert_eq!(radios::delay(None, 1_000_000, 45), (45, Source::Declared, false));
    assert_eq!(radios::delay(Some(&delays), 1_000_000, 45), (44, Source::Measured, false));
    assert_eq!(radios::delay(Some(&delays), 3_000_000, 45), (45, Source::Declared, true));
    assert_eq!(radios::delay(Some(&Delays::default()), 1_000_000, 45), (45, Source::Declared, true));
}

#[test]
fn ch_13_nearest_outside_the_axis_is_the_end_value_whatever_the_rounding() {
    // Gains 0 and 1e-16, a query at 10 dB: both halved distances round to 5.0 in f64, which a comparison of distances reads as a tie and answers with the lower end. The query is outside, so the answer is the upper end.
    let table = gain_table(Lookup::Nearest, vec![point(1e9, 0.0, 0.0, 0.0), point(1e9, 1e-16, -20.0, 0.0)]);
    assert_eq!(radios::lookup(&table, 1e9, 10.0), ((-20.0, 0.0), Class::Outside));
    assert_eq!(radios::lookup(&table, 1e9, -10.0), ((0.0, 0.0), Class::Outside));
    // Inside, only the two neighbours are compared; a tie takes the smaller value.
    let table = gain_table(Lookup::Nearest, vec![point(1e9, 0.0, 1.0, 0.0), point(1e9, 10.0, 2.0, 0.0), point(1e9, 20.0, 3.0, 0.0)]);
    assert_eq!(radios::lookup(&table, 1e9, 5.0).0.0, 1.0);
    assert_eq!(radios::lookup(&table, 1e9, 5.1).0.0, 2.0);
    assert_eq!(radios::lookup(&table, 1e9, 10.0), ((2.0, 0.0), Class::Exact));
}

#[test]
fn ch_13_linear_has_no_nan_on_a_subnormal_or_enormous_axis() {
    let gains = gain_table(Lookup::Linear, vec![point(1e9, -5e-324, 0.0, 0.0), point(1e9, 5e-324, 10.0, 0.0)]);
    let ((db, _), class) = radios::lookup(&gains, 1e9, 0.0);
    assert_eq!((db, class), (5.0, Class::Interpolated));
    let wide = gain_table(Lookup::Linear, vec![point(-1.7e308, 0.0, 0.0, 0.0), point(1.7e308, 0.0, 10.0, 0.0)]);
    let ((db, _), class) = radios::lookup(&wide, 0.0, 0.0);
    assert_eq!((db, class), (5.0, Class::Interpolated));
}

#[test]
#[should_panic(expected = "lookup takes finite inputs")]
fn ch_13_lookup_takes_finite_inputs() {
    let table = gain_table(Lookup::Nearest, vec![point(1e9, 0.0, 0.0, 0.0)]);
    radios::lookup(&table, f64::NAN, 0.0);
}

#[test]
fn ch_13_a_duplicate_is_found_whatever_the_zero_or_the_order() {
    // -0.0 and 0.0 are one gain; the later point is the one named, as with the earlier quadratic scan.
    let points = vec![point(1e9, 0.0, 0.0, 0.0), point(1e9, 1.0, 0.0, 0.0), point(2e9, -0.0, 0.0, 0.0), point(2e9, 1.0, 0.0, 0.0), point(1e9, -0.0, 5.0, 0.0)];
    assert_eq!(GainTable::new(Lookup::Linear, None, points).unwrap_err(), "points[4]: duplicates an earlier point (same rounded frequency_hz and gain_db)");
    // 16 000 points are checked at once, not in 128 million comparisons.
    let big: Vec<GainPoint> = (0..160).flat_map(|f| (0..100).map(move |g| point(f64::from(f) * 1e6, f64::from(g) - 50.0, 0.0, 0.0))).collect();
    let started = std::time::Instant::now();
    assert!(GainTable::new(Lookup::Nearest, None, big).is_ok());
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

#[test]
fn ch_13_nearest_compares_both_sides_alike_when_one_difference_overflows() {
    // 1e307 - (-1.79e308) overflows (the farther side, infinite) and 1.79e308 - 1e307 does not; a version that halved only the overflowing side compared 9.4e307 with 1.69e308 and picked the lower end.
    let table = gain_table(Lookup::Nearest, vec![point(-1.79e308, 0.0, 1.0, 0.0), point(1.79e308, 0.0, 2.0, 0.0)]);
    assert_eq!(radios::lookup(&table, 1e307, 0.0), ((2.0, 0.0), Class::Interpolated));
    assert_eq!(radios::lookup(&table, -1e307, 0.0), ((1.0, 0.0), Class::Interpolated));
}

#[test]
fn ch_13_iq_arithmetic_by_hand() {
    assert_eq!(Iq { re: 2.0, im: 3.0 } * 4.0, Iq { re: 8.0, im: 12.0 });
    assert_eq!(Iq { re: 1.0, im: 2.0 } * Iq { re: 3.0, im: 4.0 }, Iq { re: -5.0, im: 10.0 });
    assert_eq!(Iq { re: 1.0, im: 2.0 } * 2.0, Iq { re: 2.0, im: 4.0 });
    assert_eq!(Iq { re: 1.0, im: 2.0 } + Iq { re: 3.0, im: 4.0 }, Iq { re: 4.0, im: 6.0 });
    let empty: Iq = std::iter::empty::<Iq>().sum();
    assert_eq!(empty, Iq::ZERO);
    let samples = [Iq { re: 1.0, im: 2.0 }, Iq { re: 3.0, im: -4.0 }, Iq { re: -0.5, im: 0.25 }];
    let summed: Iq = samples.iter().copied().sum();
    assert_eq!(summed, samples[0] + samples[1] + samples[2]);
    assert_eq!(Iq { re: 1.0, im: 2.0 }.conj(), Iq { re: 1.0, im: -2.0 });
    assert_eq!(Iq { re: 3.0, im: 4.0 }.unit(), Iq { re: 0.6, im: 0.8 });
    assert_eq!(Iq::ZERO.unit(), Iq::ZERO);
    let signed = Iq { re: -0.0, im: 0.0 }.unit();
    assert_eq!((signed.re.to_bits(), signed.im.to_bits()), (0.0f64.to_bits(), 0.0f64.to_bits()), "unit(-0, 0) is ZERO, not the input");
    let edge = Iq { re: 1.5e308, im: -1.5e308 }.unit();
    assert!(edge.re.to_bits().abs_diff(diagonal_bits()) <= 1 && (-edge.im).to_bits().abs_diff(diagonal_bits()) <= 1, "unit(1.5e308, -1.5e308) keeps its direction: {edge:?}");
    assert_eq!(Iq { re: 5e-324, im: 0.0 }.unit(), Iq { re: 1.0, im: 0.0 });
    for (re, im) in [(5e-324, 5e-324), (-5e-324, 5e-324), (5e-324, -5e-324), (-5e-324, -5e-324), (2e-323, 1e-323)] {
        let unit = Iq { re, im }.unit();
        let length = unit.re.hypot(unit.im);
        assert!((length - 1.0).abs() < 1e-15, "unit({re:e}, {im:e}) has length {length}: {unit:?}");
    }
    assert!(Iq { re: 5e-324, im: -5e-324 }.unit().re.to_bits().abs_diff(diagonal_bits()) <= 1, "the smallest subnormal diagonal is 1/sqrt(2) to 1 ULP");
    let huge = Iq { re: 1e308, im: 1e308 }.unit();
    let diagonal = std::f64::consts::FRAC_1_SQRT_2;
    assert!(huge.re.is_finite() && huge.im.is_finite(), "unit(1e308, 1e308) must be finite: {huge:?}");
    assert!(huge.re.to_bits().abs_diff(diagonal.to_bits()) <= 1, "real {} is more than 1 ULP from {diagonal}", huge.re);
    assert!(huge.im.to_bits().abs_diff(diagonal.to_bits()) <= 1, "imag {} is more than 1 ULP from {diagonal}", huge.im);
}

#[test]
fn ch_13_the_stage_table_refuses_a_second_id() {
    let entry = |id: &str, hash: &str| StageImpl::new(id, hash, Make::Stage(no_stage));
    let a = entry("test.a", "test.a 1");
    let a_other = entry("test.a", "test.a 2");
    let b = entry("test.b", "test.b 1");
    assert_eq!(stage::table(&[a.clone(), a_other]).err().expect("a repeated id is refused"), "two stage implementations are registered as test.a");
    assert_eq!(stage::table(&[entry("gain_table", "shadow")]).err().expect("a repeated built-in id is refused"), "two stage implementations are registered as gain_table");
    for (id, hash) in [("test.\ta", "h"), ("test.a\n", "h"), ("test.a", "h\r"), ("test.a", "h\tx"), ("test.a", "-")] {
        let error = stage::table(&[entry(id, hash)]).err().expect("a control character or the version \"-\" is refused");
        assert_eq!(error, format!("stage {}: an id or version must not contain a control character, and a version must not be \"-\"", id.escape_debug()));
    }
    assert!(stage::table(&[entry("test.a", "--"), entry("test.b", "a-b")]).is_ok(), "a dash inside a version is fine");
    let table = stage::table(&[a, b]).unwrap();
    let ids: Vec<&str> = table.iter().map(|entry| entry.id.as_str()).collect();
    assert_eq!(ids, ["gain_table", "iq_imbalance", "dc_offset", "pa_table", "fir", "dc_notch", "test.a", "test.b"]);
    assert_eq!(table[0].version, "builtin");
    assert_eq!(table[6].version, "test.a 1");
    assert_eq!(table[7].version, "test.b 1");
}

fn diagonal_bits() -> u64 {
    std::f64::consts::FRAC_1_SQRT_2.to_bits()
}

#[test]
fn ch_13_radios_check_takes_the_server_table() {
    let doc = json!({"radio": {"tx": {"0": {"stages": [{"model": "test.add", "version": "test.add 1", "c": 1}]}}}});
    let environment = env(doc.clone());
    let effective = BTreeMap::from([(id("radio"), BTreeMap::<Key, Value>::new())]);
    let empty = BTreeMap::new();
    let table = stage::table(&[StageImpl::new("test.add", "test.add 1", Make::Stage(no_stage))]).unwrap();
    let check = RadiosCheck::new(table.clone());
    assert!(check.check(&doc, &effective, &empty, CheckStage::Validate).is_empty());
    let builtin = RadiosCheck::builtin().check(&doc, &effective, &empty, CheckStage::Validate);
    assert_eq!(builtin.len(), 1, "{builtin:?}");
    assert_eq!(builtin[0].reason, "CH-13: sim.radios.radio.tx.0.stages[0]: model test.add is not in this server (see the server's --list-stages)");

    let mut registry = ModuleRegistry::new();
    let mut checks = AdmissionCheckRegistry::new();
    let mut kinds = EventKindRegistry::new();
    ezsdr_sim::register_with_stages(&mut registry, &mut checks, &mut kinds, table).unwrap();
    let violations = checks.run(&environment, &effective, &empty, CheckStage::Validate);
    assert!(violations.is_empty(), "{violations:?}");
    let wrong = json!({"radio": {"tx": {"0": {"stages": [{"model": "test.add", "version": "test.add 0", "c": 1}]}}}});
    let violations = checks.run(&env(wrong), &effective, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(violations[0].reason.contains(r#"has version "test.add 1" in this server, not "test.add 0""#), "{violations:?}");
}

#[test]
fn ch_13_check_accepts_a_sound_stage() {
    assert_eq!(stage::check(&gain_table_impl(), &gain_stage_params(-6.0, 30.0)), Ok(()));
    let memory3 = StageImpl::new("test.memory3", "test.memory3 1", Make::Stage(make_memory3));
    let params = json!({"model": "test.memory3", "version": "test.memory3 1"});
    assert_eq!(stage::check(&memory3, &params), Ok(()));
    assert_eq!(make_gain_stage(&gain_stage_params(0.0, 0.0)).memory(), 0, "a stage that says nothing keeps no state");
}

static PROBE_MADE: AtomicU64 = AtomicU64::new(0);
static PROBE_CALLS: std::sync::Mutex<Vec<(u64, Vec<Iq>)>> = std::sync::Mutex::new(Vec::new());

/// An identity stage that records what `check` gives each of its instances.
struct Probe(u64);

fn make_probe(_: &JsonValue, _: StageContext) -> Result<Box<dyn Stage>, String> {
    Ok(Box::new(Probe(PROBE_MADE.fetch_add(1, Ordering::SeqCst))))
}

impl Stage for Probe {
    fn begin(&mut self, _: &Begin) {}

    fn process(&mut self, samples: &mut [Iq]) {
        PROBE_CALLS.lock().unwrap().push((self.0, samples.to_vec()));
    }
}

#[test]
fn ch_13_check_feeds_the_documented_input_and_chunks() {
    let probe = StageImpl::new("test.probe", "test.probe 1", Make::Stage(make_probe));
    assert_eq!(stage::check(&probe, &json!({"model": "test.probe", "version": "test.probe 1"})), Ok(()));
    let calls = PROBE_CALLS.lock().unwrap();

    // The reference: the whole array at once, 4096 samples with each component in [-1, 1).
    let input = &calls[0].1;
    assert_eq!(input.len(), 4096);
    for part in [input.iter().map(|s| s.re).collect::<Vec<_>>(), input.iter().map(|s| s.im).collect()] {
        assert!(part.iter().all(|v| (-1.0..1.0).contains(v)), "a component outside [-1, 1)");
        assert!(part.iter().any(|v| *v < -0.9) && part.iter().any(|v| *v > 0.9), "the range is not used");
    }

    // Then instances B (1) and C (2) in alternating chunks of 1..=257 samples from one stream.
    let mut rng = SimRng::new(0, "sim.stage.check/chunks");
    let (mut next, mut want) = ([0usize; 2], Vec::new());
    while next.iter().any(|&n| n < 4096) {
        for (i, n) in next.iter_mut().enumerate() {
            if *n < 4096 {
                let len = (1 + rng.below(257) as usize).min(4096 - *n);
                want.push((i as u64 + 1, len));
                *n += len;
            }
        }
    }
    let got: Vec<(u64, usize)> = calls[1..].iter().map(|(instance, samples)| (*instance, samples.len())).collect();
    assert_eq!(got, want);
}

#[test]
fn ch_13_check_refuses_what_breaks_determinism() {
    let per_call = StageImpl::new("test.per_call", "test.per_call 1", Make::Stage(make_per_call));
    let error = stage::check(&per_call, &json!({"model": "test.per_call", "version": "test.per_call 1"})).expect_err("per-call randomness must be refused");
    assert!(error.starts_with("test.per_call: instance B sample ") && error.contains("differs from the whole-array output"), "{error}");
    let shared = StageImpl::new("test.shared", "test.shared 1", Make::Stage(make_shared_counter));
    let error = stage::check(&shared, &json!({"model": "test.shared", "version": "test.shared 1"})).expect_err("shared state between instances must be refused");
    assert!(error.contains("instance C sample 0"), "{error}");
    let sees = StageImpl::new("test.sees", "test.sees 1", Make::Stage(make_sees_interleaving));
    let error = stage::check(&sees, &json!({"model": "test.sees", "version": "test.sees 1"})).expect_err("the check must run the two instances in alternating chunks");
    assert!(error.starts_with("test.sees: instance B sample "), "{error}");
    let nan = StageImpl::new("test.nan", "test.nan 1", Make::Stage(make_third_nan));
    let error = stage::check(&nan, &json!({"model": "test.nan", "version": "test.nan 1"})).expect_err("a non-finite sample must be refused");
    assert_eq!(error, "test.nan: sample 2 is not finite");
    let refuse = StageImpl::new("test.refuse", "test.refuse 1", Make::Stage(make_refusing));
    let error = stage::check(&refuse, &json!({"model": "test.refuse", "version": "test.refuse 1", "a3": "x"})).expect_err("a make refusal must be returned");
    assert_eq!(error, "a3 must be a number");
}

#[test]
fn ch_13_loop_delay_beside_rx_delay_is_refused() {
    let message = |radio: JsonValue| radios::read(&env(json!({ "a": radio })), &stage::builtin()).err();
    let delays = json!({"1000000": 1});
    assert_eq!(
        message(json!({"tx": {"0": {"loop_delay_samples": delays}}, "rx": {"1": {"rx_delay_samples": delays}}})),
        Some("CH-13: sim.radios.a: loop_delay_samples (tx.0) already holds the receive delay, so rx_delay_samples (rx.1) would add it twice; keep loop_delay_samples alone, or tx_delay_samples with rx_delay_samples".to_owned())
    );
    assert_eq!(message(json!({"tx": {"0": {"tx_delay_samples": delays}}, "rx": {"0": {"rx_delay_samples": delays}}})), None);
    assert_eq!(message(json!({"tx": {"0": {"loop_delay_samples": delays}}, "rx": {"0": {"frequency_shift_hz": 0}}})), None);
}

#[test]
fn ch_13_an_own_stage_id_needs_a_dot_and_the_old_hash_key_names_version() {
    let own = |id: &str| StageImpl::new(id, "v 1", Make::Stage(no_stage));
    assert_eq!(stage::table(&[own("cubic")]).err().unwrap(), "stage cubic: a server's own stage id needs a dot, as in lab.cubic, so that it cannot collide with a built-in");
    assert!(stage::table(&[own("lab.fir")]).is_ok());
    for id in [".", ".fir", "lab."] {
        assert!(stage::table(&[own(id)]).err().unwrap().starts_with(&format!("stage {id}: a server's own stage id needs a dot")), "{id}");
    }
    assert_eq!(stage::table(&[own("")]).err().unwrap(), "stage : a server's own stage id needs a dot, as in lab.fir, so that it cannot collide with a built-in");
    assert!(stage::table(&[own("fir\tx")]).err().unwrap().contains("control character"));
    let table = stage::table(&[own("lab.fir")]).unwrap();
    let message = |stage: JsonValue| radios::read(&env(json!({"a": {"tx": {"0": {"stages": [stage]}}}})), &table).err().unwrap();
    assert_eq!(message(json!({"model": "lab.fir", "hash": "v 1"})), "CH-13: sim.radios.a.tx.0.stages[0]: `hash` is now `version` (this server's is \"v 1\")");
}

fn s3_doc(side: &str, stage: JsonValue) -> JsonValue {
    json!({"radio": {side: {"0": {"stages": [stage]}}}})
}

fn s3_stage(params: &JsonValue, direction: Direction) -> Result<Box<dyn Stage>, String> {
    let entry = stage::builtin().into_iter().find(|entry| params["model"] == entry.id.as_str()).expect("a built-in");
    let Make::Stage(make) = entry.make else { unreachable!("a built-in is a stage") };
    make(params, StageContext::new(Place::new(id("radio"), direction, 0), SimRng::new(7, "s3")))
}

fn s3_begin(why: Why, rate: u64, frequency_hz: f64, gain_db: f64) -> Begin {
    Begin::new(why, RootInstant::tick(0), Rational::new(rate, 1).unwrap(), frequency_hz, gain_db)
}

/// The output of `params` on transmit after a burst begin at 1 MS/s, 1 GHz and gain 0.
fn s3_run(params: &JsonValue, direction: Direction, frequency_hz: f64, gain_db: f64, input: &[Iq]) -> Vec<Iq> {
    let mut stage = s3_stage(params, direction).unwrap();
    stage.begin(&s3_begin(Why::Burst, 1_000_000, frequency_hz, gain_db));
    let mut out = input.to_vec();
    stage.process(&mut out);
    out
}

fn s3_fir(params: &JsonValue) -> radios::Fir {
    let spec = read_doc(s3_doc("tx", params.clone())).unwrap().unwrap();
    let StageSpec::BuiltIn { stage: BuiltIn::Fir(fir), .. } = &spec.radios[&id("radio")].tx[&0].stages[0] else { panic!("a fir") };
    fir.clone()
}

fn iq(re: f64, im: f64) -> Iq {
    Iq { re, im }
}

fn assert_close(got: Iq, re: f64, im: f64, what: &str) {
    assert!((got.re - re).abs() < 1e-12 && (got.im - im).abs() < 1e-12, "{what}: {got:?} expected ({re}, {im})");
}

fn random_iq(rng: &mut SimRng, n: usize) -> Vec<Iq> {
    let mut draw = || (rng.below(2_000_001) as f64 - 1_000_000.0) / 1_000_000.0;
    (0..n).map(|_| iq(draw(), draw())).collect()
}

fn valid_points(model: &str) -> JsonValue {
    match model {
        "iq_imbalance" => json!({"frequency_hz": 1e9, "amplitude_db": 1.0, "phase_deg": 5.0}),
        "dc_offset" => json!({"frequency_hz": 1e9, "offset": [0.1, -0.2]}),
        "pa_table" => json!({"frequency_hz": 1e9, "gain_db": 0.0, "rows": [[-10.0, 0.0, 0.0], [0.0, -1.0, 5.0]]}),
        "fir" => json!({"rate_hz": 1e6, "frequency_hz": 1e9, "taps": [[1.0, 0.0], [0.5, 0.0]]}),
        _ => unreachable!("{model} has no points"),
    }
}

#[test]
fn ch_13_s3_1_the_reader_accepts_and_refuses() {
    let table = |model: &str, points: Vec<JsonValue>| json!({"model": model, "lookup": "linear", "source": "lab", "points": points});
    let one = |model: &str| table(model, vec![valid_points(model)]);
    let schema = committed_radios_schema();
    let schema_takes = |stage: &JsonValue| schema_accepts(&schema["$defs"]["Stage"], &schema, stage);
    let mut sides = Vec::new();
    for model in ["iq_imbalance", "fir"] {
        sides.extend([("tx", one(model)), ("rx", one(model))]);
    }
    sides.extend([("tx", one("dc_offset")), ("tx", one("pa_table")), ("rx", json!({"model": "dc_notch"})), ("rx", json!({"model": "dc_notch", "source": "lab"}))]);
    for (side, stage) in sides {
        let spec = read_doc(s3_doc(side, stage.clone())).unwrap_or_else(|error| panic!("{stage}: {error}")).unwrap();
        let radio = &spec.radios[&id("radio")];
        let stages = if side == "tx" { &radio.tx[&0].stages } else { &radio.rx[&0].stages };
        let StageSpec::BuiltIn { stage: built_in, value } = &stages[0] else { panic!("{stage} is a built-in") };
        assert_eq!((built_in.id(), value), (stage["model"].as_str().unwrap(), &stage));
        assert!(schema_takes(&stage), "the schema takes {stage}");
    }

    // Each refusal: the side, the stage, the text after its path, and whether the schema (which knows no side) states it.
    let with = |model: &str, field: &str, value: JsonValue| {
        let mut point = valid_points(model);
        point[field] = value;
        table(model, vec![point])
    };
    let without = |model: &str, field: &str| {
        let mut point = valid_points(model);
        point.as_object_mut().unwrap().remove(field);
        table(model, vec![point])
    };
    let top = |model: &str, field: &str, value: JsonValue| {
        let mut stage = one(model);
        stage[field] = value;
        stage
    };
    let two = |model: &str, field: &str, value: JsonValue| {
        let mut point = valid_points(model);
        point[field] = value;
        table(model, vec![valid_points(model), point])
    };
    let rows = |rows: JsonValue| with("pa_table", "rows", rows);
    let many = |n: usize| with("fir", "taps", json!(vec![[0.0, 0.0]; n]));
    let mut cases: Vec<(&str, JsonValue, &str, bool)> = vec![
        ("tx", json!({"model": "dc_notch"}), ": model dc_notch is a receive stage; put it in a channel of rx", false),
        ("rx", one("dc_offset"), ": model dc_offset is a transmit stage; put it in a channel of tx", false),
        ("rx", one("pa_table"), ": model pa_table is a transmit stage; put it in a channel of tx", false),
        ("tx", top("iq_imbalance", "version", json!("1")), ": unknown field `version`, expected one of `model`, `lookup`, `source`, `points`", true),
        ("tx", top("iq_imbalance", "center", json!(0)), ": unknown field `center`, expected one of `model`, `lookup`, `source`, `points`", true),
        ("tx", top("fir", "version", json!("1")), ": unknown field `version`, expected one of `model`, `lookup`, `source`, `center`, `points`", true),
        ("rx", json!({"model": "dc_notch", "lookup": "linear"}), ": unknown field `lookup`, expected `model` or `source`", true),
        ("rx", json!({"model": "dc_notch", "source": 1}), ".source: must be a string", true),
        ("tx", json!({"model": "dc_offset", "points": [valid_points("dc_offset")]}), ": lookup is required (\"nearest\" or \"linear\")", true),
        ("tx", json!({"model": "dc_offset", "lookup": "linear"}), ": points is required", true),
        ("tx", table("pa_table", vec![]), ".points: must not be empty", true),
        ("tx", with("iq_imbalance", "amplitude_db", json!(400.5)), ".points[0].amplitude_db: 400.5 is not in -400 ..= 400", true),
        ("tx", with("iq_imbalance", "amplitude_db", json!(-400.5)), ".points[0].amplitude_db: -400.5 is not in -400 ..= 400", true),
        ("tx", with("iq_imbalance", "phase_deg", json!("5")), ".points[0].phase_deg: must be a number", true),
        ("tx", with("iq_imbalance", "extra", json!(0)), ".points[0]: unknown field `extra`, expected one of `frequency_hz`, `amplitude_db`, `phase_deg`", true),
        ("tx", without("iq_imbalance", "phase_deg"), ".points[0]: phase_deg is required", true),
        ("tx", two("iq_imbalance", "frequency_hz", json!(1e9 + 0.4)), ".points[1]: duplicates an earlier point (same rounded frequency_hz)", false),
        ("tx", two("dc_offset", "frequency_hz", json!(1e9)), ".points[1]: duplicates an earlier point (same rounded frequency_hz)", false),
        ("tx", with("dc_offset", "offset", json!([0.0])), ".points[0].offset: must be an array [re, im] of 2 numbers", true),
        ("tx", with("dc_offset", "offset", json!([1.5, 0.0])), ".points[0].offset[0]: 1.5 is not in -1 ..= 1", true),
        ("tx", with("dc_offset", "offset", json!([0.0, -1.5])), ".points[0].offset[1]: -1.5 is not in -1 ..= 1", true),
        ("tx", with("pa_table", "gain_db", json!(401.0)), ".points[0].gain_db: 401 is not in -400 ..= 400", true),
        ("tx", rows(json!([[0.0, 0.0, 0.0]])), ".points[0].rows: must be an array of 2 or more [in_dbfs, gain_db, phase_deg]", true),
        ("tx", rows(json!([[0.0, 0.0], [1.0, 0.0, 0.0]])), ".points[0].rows[0]: must be an array [in_dbfs, gain_db, phase_deg] of 3 numbers", true),
        ("tx", rows(json!([[-401.0, 0.0, 0.0], [0.0, 0.0, 0.0]])), ".points[0].rows[0][0]: -401 is not in -400 ..= 400", true),
        ("tx", rows(json!([[-1.0, 0.0, 0.0], [0.0, 401.0, 0.0]])), ".points[0].rows[1][1]: 401 is not in -400 ..= 400", true),
        ("tx", rows(json!([[0.0, 0.0, 0.0], [0.0, 1.0, 0.0]])), ".points[0].rows[1]: in_dbfs must be above the row before", false),
        ("tx", two("pa_table", "gain_db", json!(0.0)), ".points[1]: duplicates an earlier point (same rounded frequency_hz and gain_db)", false),
        (
            "tx",
            table(
                "pa_table",
                vec![valid_points("pa_table"), {
                    let mut point = valid_points("pa_table");
                    point["frequency_hz"] = json!(2e9);
                    point["gain_db"] = json!(10.0);
                    point
                }],
            ),
            ".points: points are not a rectangular grid over frequency_hz and gain_db",
            false,
        ),
        ("tx", with("fir", "rate_hz", json!(2e12)), ".points[0].rate_hz: 2000000000000 is not in 0.5 ..= 1e12", true),
        ("tx", with("fir", "rate_hz", json!(0.4)), ".points[0].rate_hz: 0.4 is not in 0.5 ..= 1e12", true),
        ("tx", many(0), ".points[0].taps: must be an array of 1 ..= 1024 [re, im]", true),
        ("tx", many(1025), ".points[0].taps: must be an array of 1 ..= 1024 [re, im]", true),
        ("tx", with("fir", "taps", json!([[1.0]])), ".points[0].taps[0]: must be an array [re, im] of 2 numbers", true),
        ("tx", two("fir", "rate_hz", json!(1e6 + 0.4)), ".points[1]: duplicates an earlier point (same rounded rate_hz and frequency_hz)", false),
        (
            "tx",
            table("fir", vec![valid_points("fir"), json!({"rate_hz": 1e6, "frequency_hz": 2e9, "taps": [[1.0, 0.0]]})]),
            ".points[1]: has 1 taps, and an earlier point of rate_hz 1000000 has 2",
            false,
        ),
        ("tx", top("fir", "center", json!(2)), ".center: 2 is not in 0 ..= 1 (below the tap count of every point)", false),
        ("tx", top("fir", "center", json!(-1)), ".center: -1 is not in 0 ..= 1 (below the tap count of every point)", true),
        ("tx", top("fir", "center", json!(0.5)), ".center: must be an integer", true),
        ("rx", top("fir", "center", json!(1)), ".center: a receive fir is causal: center must be 0", false),
    ];
    // The center must be below every rate's count.
    let mut short = table("fir", vec![valid_points("fir"), json!({"rate_hz": 2e6, "frequency_hz": 1e9, "taps": [[1.0, 0.0]]})]);
    short["center"] = json!(1);
    cases.push(("tx", short, ".center: 1 is not in 0 ..= 0 (below the tap count of every point)", false));
    for (side, stage, text, in_schema) in cases {
        let got = read_doc(s3_doc(side, stage.clone())).expect_err(&format!("{stage} is refused"));
        assert_eq!(got, format!("CH-13: sim.radios.radio.{side}.0.stages[0]{text}"), "for {stage}");
        assert_eq!(schema_takes(&stage), !in_schema, "schema: {stage}");
    }
    assert!(read_doc(s3_doc("tx", many(1024))).is_ok() && schema_takes(&many(1024)));
    let mut centred = one("fir");
    centred["center"] = json!(1);
    assert!(read_doc(s3_doc("tx", centred.clone())).is_ok() && schema_takes(&centred));

    // `make` reads the same object with the side of its context.
    assert_eq!(s3_stage(&centred, Direction::Tx).err().unwrap(), "the radio applies a fir with a center over a whole burst");
    assert_eq!(s3_stage(&json!({"model": "dc_notch"}), Direction::Tx).err().unwrap(), "CH-13: dc_notch: model dc_notch is a receive stage; put it in a channel of rx");
    assert!(s3_stage(&json!({"model": "dc_notch"}), Direction::Rx).is_ok() && s3_stage(&one("fir"), Direction::Rx).is_ok());
}

#[test]
fn ch_13_s3_2_iq_imbalance() {
    let params = |lookup: &str, points: &[(f64, f64, f64)]| {
        let points: Vec<JsonValue> = points.iter().map(|(f, a, p)| json!({"frequency_hz": f, "amplitude_db": a, "phase_deg": p})).collect();
        json!({"model": "iq_imbalance", "lookup": lookup, "points": points})
    };
    let (amplitude, phase) = (2.0, 30.0);
    let (a, b, half) = (10f64.powf(amplitude / 40.0), 10f64.powf(-amplitude / 40.0), phase * std::f64::consts::PI / 360.0);
    let got = s3_run(&params("nearest", &[(1e9, amplitude, phase)]), Direction::Tx, 1e9, 0.0, &[iq(0.5, 0.25)]);
    assert_close(got[0], 0.5 * a * half.cos() - 0.25 * b * half.sin(), -0.5 * a * half.sin() + 0.25 * b * half.cos(), "by hand");

    // A tone at +f leaves an image at -f, |K2/K1| below it.
    let n = 64;
    let turn = |k: usize| 2.0 * std::f64::consts::PI * 5.0 * k as f64 / n as f64;
    let tone: Vec<Iq> = (0..n).map(|k| iq(turn(k).cos(), turn(k).sin())).collect();
    let out = s3_run(&params("linear", &[(1e9, amplitude, phase)]), Direction::Rx, 1e9, 0.0, &tone);
    let bin = |sign: f64| out.iter().enumerate().map(|(k, y)| *y * iq(turn(k).cos(), -sign * turn(k).sin())).sum::<Iq>();
    let (signal, image) = (bin(1.0), bin(-1.0));
    let (alpha, beta) = (iq(a * half.cos(), -a * half.sin()), iq(b * half.cos(), b * half.sin()));
    let (k1, k2) = ((alpha + beta) * 0.5, (alpha + beta * -1.0) * 0.5);
    assert!((image.re.hypot(image.im) / signal.re.hypot(signal.im) - k2.re.hypot(k2.im) / k1.re.hypot(k1.im)).abs() < 1e-12);

    let samples = random_iq(&mut SimRng::new(3, "iq"), 32);
    assert_eq!(s3_run(&params("linear", &[(1e9, 0.0, 0.0)]), Direction::Tx, 1e9, 0.0, &samples), samples, "0 dB and 0 degrees");
    // A whole turn is the same imbalance, not the opposite sign.
    let turned = s3_run(&params("nearest", &[(1e9, 0.0, 360.0)]), Direction::Tx, 1e9, 0.0, &[iq(0.5, 0.25)]);
    assert_close(turned[0], 0.5, 0.25, "360 degrees");
    // Linear: dB linearly, degrees by the short arc.
    let between = s3_run(&params("linear", &[(1e9, 0.0, 170.0), (1e9 + 10.0, 2.0, -170.0)]), Direction::Tx, 1e9 + 2.0, 0.0, &[iq(0.5, 0.25)]);
    let want = s3_run(&params("nearest", &[(1e9, 0.4, 174.0)]), Direction::Tx, 1e9, 0.0, &[iq(0.5, 0.25)]);
    assert_close(between[0], want[0].re, want[0].im, "short arc");
}

#[test]
fn ch_13_s3_3_dc_offset() {
    let params = json!({"model": "dc_offset", "lookup": "linear", "points": [{"frequency_hz": 1e9, "offset": [0.25, -0.5]}, {"frequency_hz": 1e9 + 8.0, "offset": [0.75, 0.5]}]});
    let input = [iq(0.125, 0.25), Iq::ZERO];
    assert_eq!(s3_run(&params, Direction::Tx, 1e9, 0.0, &input), [iq(0.375, -0.25), iq(0.25, -0.5)]);
    assert_eq!(s3_run(&params, Direction::Tx, 1e9 + 2.0, 0.0, &input), [iq(0.5, 0.0), iq(0.375, -0.25)], "each component by itself");
}

fn pa(lookup: &str, points: JsonValue) -> JsonValue {
    json!({"model": "pa_table", "lookup": lookup, "points": points})
}

/// One pa_table point as the specification says it, for a sample of amplitude above zero.
fn pa_reference(rows: &[[f64; 3]], point_gain: f64, gain: f64, x: Iq) -> Iq {
    let u = 10.0 * (x.re * x.re + x.im * x.im).log10() + gain - point_gain;
    let last = rows[rows.len() - 1];
    let (db, deg) = if u <= rows[0][0] {
        (rows[0][1], rows[0][2])
    } else if u >= last[0] {
        (last[1] + last[0] - u, last[2])
    } else {
        let upper = rows.iter().position(|row| row[0] > u).unwrap();
        let (a, b) = (rows[upper - 1], rows[upper]);
        let t = (u - a[0]) / (b[0] - a[0]);
        (a[1] * (1.0 - t) + b[1] * t, a[2] * (1.0 - t) + b[2] * t)
    };
    let amplitude = 10f64.powf(db / 20.0);
    let angle = deg.to_radians();
    x * iq(amplitude * angle.cos(), amplitude * angle.sin())
}

#[test]
fn ch_13_s3_4_pa_table() {
    let rows = [[-20.0, 0.0, 0.0], [-10.0, -1.0, 10.0], [0.0, -4.0, 30.0]];
    let one = pa("linear", json!([{"frequency_hz": 1e9, "gain_db": 10.0, "rows": rows}]));
    let run = |gain: f64, amplitude: f64| s3_run(&one, Direction::Tx, 1e9, gain, &[iq(amplitude, 0.0)])[0];
    let at = |dbfs: f64| 10f64.powf(dbfs / 20.0);
    let want = |amplitude: f64, db: f64, deg: f64| (amplitude * at(db) * deg.to_radians().cos(), amplitude * at(db) * deg.to_radians().sin());
    let check = |got: Iq, (re, im): (f64, f64), what: &str| assert_close(got, re, im, what);
    check(run(10.0, at(-15.0)), want(at(-15.0), -0.5, 5.0), "between rows");
    check(run(10.0, at(-40.0)), want(at(-40.0), 0.0, 0.0), "below the first row");
    check(run(15.0, at(-15.0)), want(at(-15.0), -1.0, 10.0), "5 dB more gain drives it 5 dB further");
    // Above the last row the output amplitude is the last row's.
    for input in [0.0, 6.0, 20.0] {
        let y = run(10.0, at(input));
        assert!((y.re.hypot(y.im) - at(-4.0)).abs() < 1e-12, "input {input} dBFS: {y:?}");
    }
    assert_eq!(run(10.0, 0.0), Iq::ZERO);
    // A finite sample whose magnitude overflows is held as well.
    let huge = s3_run(&one, Direction::Tx, 1e9, 10.0, &[iq(1.5e308, 1.5e308)])[0];
    assert!((huge.re.hypot(huge.im) - at(-4.0)).abs() < 1e-12, "{huge:?}");
    // The phase between rows goes by the short arc, and huge degrees do not overflow.
    let wrapped = pa("linear", json!([{"frequency_hz": 1e9, "gain_db": 0.0, "rows": [[-20.0, 0.0, 179.0], [0.0, 0.0, -179.0]]}]));
    check(s3_run(&wrapped, Direction::Tx, 1e9, 0.0, &[iq(at(-10.0), 0.0)])[0], want(at(-10.0), 0.0, 180.0), "short arc");
    let degrees = pa("linear", json!([{"frequency_hz": 1e9, "gain_db": 0.0, "rows": [[-20.0, 0.0, 1e308], [0.0, 0.0, -1e308]]}]));
    for input in [-30.0, -20.0, -10.0, 0.0] {
        let y = s3_run(&degrees, Direction::Tx, 1e9, 0.0, &[iq(at(input), 0.0)])[0];
        assert!((y.re.hypot(y.im) - at(input)).abs() < 1e-12, "input {input} dBFS: {y:?}");
    }
    assert_eq!(s3_run(&degrees, Direction::Tx, 1e9, 0.0, &[Iq::ZERO])[0], Iq::ZERO);

    // Four points with their own in_dbfs columns, against the weighted sum of the reference.
    let corners: [(f64, f64, [[f64; 3]; 3]); 4] = [
        (1e9, 0.0, rows),
        (1e9 + 10.0, 0.0, [[-30.0, 1.0, -5.0], [-12.0, 0.0, 0.0], [-2.0, -2.0, 15.0]]),
        (1e9, 20.0, [[-25.0, -1.0, 2.0], [-5.0, -3.0, 20.0], [3.0, -6.0, 45.0]]),
        (1e9 + 10.0, 20.0, [[-18.0, 0.5, 1.0], [-9.0, -2.0, 12.0], [-1.0, -5.0, 40.0]]),
    ];
    let points: Vec<JsonValue> = corners.iter().map(|(f, g, rows)| json!({"frequency_hz": f, "gain_db": g, "rows": rows})).collect();
    let samples = random_iq(&mut SimRng::new(4, "pa"), 200);
    let (tf, tg) = (0.3, 0.75);
    let got = s3_run(&pa("linear", json!(points)), Direction::Tx, 1e9 + 3.0, 15.0, &samples);
    let nearest = s3_run(&pa("nearest", json!(points)), Direction::Tx, 1e9 + 3.0, 15.0, &samples);
    for ((x, got), nearest) in samples.iter().zip(&got).zip(&nearest) {
        let want: Iq = corners.iter().zip([(1.0 - tf) * (1.0 - tg), tf * (1.0 - tg), (1.0 - tf) * tg, tf * tg]).map(|((_, g, rows), weight)| pa_reference(rows, *g, 15.0, *x) * weight).sum();
        assert_close(*got, want.re, want.im, "bilinear");
        let want = pa_reference(&corners[2].2, 20.0, 15.0, *x);
        assert_close(*nearest, want.re, want.im, "nearest");
    }
}

/// The direct form as the specification writes it.
fn convolve(h: &[Iq], center: usize, repeat: bool, x: &[Iq]) -> Vec<Iq> {
    let at = |m: i64| if repeat { x[m.rem_euclid(x.len() as i64) as usize] } else { usize::try_from(m).ok().and_then(|m| x.get(m)).copied().unwrap_or(Iq::ZERO) };
    (0..x.len() as i64).map(|n| (0..h.len()).map(|i| h[i] * at(n + center as i64 - i as i64)).sum()).collect()
}

fn fir_params(center: usize, points: &[(f64, f64, &[Iq])]) -> JsonValue {
    let points: Vec<JsonValue> = points.iter().map(|(rate, f, taps)| json!({"rate_hz": rate, "frequency_hz": f, "taps": taps.iter().map(|t| [t.re, t.im]).collect::<Vec<_>>()})).collect();
    json!({"model": "fir", "lookup": "linear", "center": center, "points": points})
}

#[test]
fn ch_13_s3_5_fir() {
    let mut rng = SimRng::new(5, "fir");
    for round in 0..200 {
        let (count, length) = (1 + rng.below(12) as usize, 1 + rng.below(20) as usize);
        let center = rng.below(count as u64) as usize;
        let taps = random_iq(&mut rng, count);
        let x = random_iq(&mut rng, length);
        let fir = s3_fir(&fir_params(center, &[(1e6, 1e9, &taps)]));
        for repeat in [false, true] {
            let mut got = x.clone();
            fir.apply(1_000_000, 1e9, repeat, &mut got);
            assert_eq!(got, convolve(&taps, center, repeat, &x), "round {round}: {count} taps, center {center}, length {length}, repeat {repeat}");
        }
    }

    // Receive streaming: any chunking gives the whole, and a begin clears the history.
    let taps = random_iq(&mut rng, 9);
    let x = random_iq(&mut rng, 300);
    let params = fir_params(0, &[(1e6, 1e9, &taps)]);
    let mut stage = s3_stage(&params, Direction::Rx).unwrap();
    for why in [Why::Start, Why::Overrun, Why::Gap] {
        stage.begin(&s3_begin(why, 1_000_000, 1e9, 0.0));
        assert_eq!(stage.memory(), 8);
        let mut got = x.clone();
        let mut done = 0;
        while done < got.len() {
            let end = (done + rng.below(12) as usize).min(got.len());
            stage.process(&mut got[done..end]);
            done = end;
        }
        assert_eq!(got, convolve(&taps, 0, false, &x), "{why:?}");
    }

    // A rate the table lacks passes the samples and is Outside.
    let spec = read_doc(s3_doc("rx", params)).unwrap().unwrap();
    let StageSpec::BuiltIn { stage: built_in, .. } = &spec.radios[&id("radio")].rx[&0].stages[0] else { panic!("a fir") };
    assert_eq!(built_in.class(1_000_000, 1e9, 0.0), Class::Exact);
    assert_eq!(built_in.class(1_000_001, 1e9, 0.0), Class::Outside);
    assert_eq!(built_in.class(1_000_000, 2e9, 0.0), Class::Outside);
    stage.begin(&s3_begin(Why::Start, 2_000_000, 1e9, 0.0));
    let mut got = x.clone();
    stage.process(&mut got);
    assert_eq!(got, x);
    let centred = s3_fir(&fir_params(1, &[(1e6, 1e9, &taps)]));
    centred.apply(2_000_000, 1e9, false, &mut got);
    assert_eq!(got, x);

    // Taps at both ends of f64 meet in the middle.
    let ends = s3_fir(&fir_params(0, &[(1e6, 1e9, &[iq(1e308, 0.0)]), (1e6, 1e9 + 2.0, &[iq(-1e308, 0.0)])]));
    let mut got = [iq(1.0, 0.0)];
    ends.apply(1_000_000, 1e9 + 1.0, false, &mut got);
    assert_eq!(got, [Iq::ZERO]);
    // Each rate has its own frequencies; the taps are interpolated by component, and `rate_hz` is rounded.
    let (low, high) = ([iq(1.0, 0.0), iq(0.0, 2.0)], [iq(3.0, -1.0), iq(0.0, 0.0)]);
    let two = s3_fir(&fir_params(0, &[(1e6 - 0.4, 1e9, &low), (1e6, 1e9 + 4.0, &high), (2e6, 5e9, &high)]));
    let x = random_iq(&mut rng, 16);
    let mut got = x.clone();
    two.apply(1_000_000, 1e9 + 1.0, false, &mut got);
    assert_eq!(got, convolve(&[iq(1.5, -0.25), iq(0.0, 1.5)], 0, false, &x));
}

#[test]
fn ch_13_s3_6_dc_notch() {
    let params = json!({"model": "dc_notch"});
    let alpha = |rate: f64| 1.0 / ((1u64 << 20) as f64 / 200e6 * rate);
    let mut stage = s3_stage(&params, Direction::Rx).unwrap();
    let mut n = 0;
    // One instance through every begin: a constant keeps decaying.
    for why in [Why::Start, Why::Overrun, Why::Gap, Why::Start] {
        stage.begin(&s3_begin(why, 1_000_000, 1e9, 0.0));
        let mut block = vec![iq(0.5, -0.25); 1000];
        stage.process(&mut block);
        for sample in block {
            let left = (1.0 - alpha(1e6)).powi(n);
            assert!((sample.re - 0.5 * left).abs() < 1e-9 && (sample.im + 0.25 * left).abs() < 1e-9, "{why:?}, sample {n}: {sample:?}");
            n += 1;
        }
    }
    // Another rate on the same instance keeps what was tracked and decays at its own pace.
    stage.begin(&s3_begin(Why::Start, 100_000, 1e9, 0.0));
    let mut block = vec![iq(0.5, -0.25); 1000];
    stage.process(&mut block);
    for (k, sample) in block.iter().enumerate() {
        let left = (1.0 - alpha(1e6)).powi(n) * (1.0 - alpha(1e5)).powi(k as i32);
        assert!((sample.re - 0.5 * left).abs() < 1e-9, "after the rate change, sample {k}: {sample:?}");
    }
    // A tone at a tenth of the rate keeps its level within 0.01 dB.
    let tone: Vec<Iq> = (0..10_000).map(|k| 2.0 * std::f64::consts::PI * 0.1 * k as f64).map(|a| iq(a.cos(), a.sin())).collect();
    for sample in s3_run(&params, Direction::Rx, 1e9, 0.0, &tone) {
        assert!((20.0 * sample.re.hypot(sample.im).log10()).abs() < 0.01, "{sample:?}");
    }
    // At a rate below 1/tau the step is clamped to 1: the second sample of a constant is gone.
    let mut slow = s3_stage(&params, Direction::Rx).unwrap();
    slow.begin(&s3_begin(Why::Start, 1, 1e9, 0.0));
    let mut block = [iq(1.0, 1.0); 3];
    slow.process(&mut block);
    assert_eq!(block, [iq(1.0, 1.0), Iq::ZERO, Iq::ZERO]);
}
