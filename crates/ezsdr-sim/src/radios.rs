//! The `sim.radios` document, its admission check, the table lookup and the delay rules (CH-13).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::OnceLock;

use ezsdr_kernel::binding::{AdmissionCheck, CheckStage, Violation};
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::time::Rational;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::stage::{Kind, StageImpl};

/// The environment section carrying the simulation impairments (CH-13).
pub const RADIOS_SECTION: &str = "sim.radios";

/// The largest compact size of the `sim.radios` document, in bytes (CH-13).
pub const MAX_DOCUMENT_BYTES: usize = 1 << 20;

const MAX_DELAY_SAMPLES: i64 = 65_535;

const RADIO_FIELDS: &[&str] = &["chain", "tx", "rx", "frontend"];
const TX_CHANNEL_FIELDS: &[&str] = &["loop_delay_samples", "tx_delay_samples", "frequency_shift_hz", "stages"];
const RX_CHANNEL_FIELDS: &[&str] = &["rx_delay_samples", "frequency_shift_hz", "stages"];
const GAIN_TABLE_FIELDS: &[&str] = &["model", "lookup", "source", "points"];
const GAIN_POINT_FIELDS: &[&str] = &["frequency_hz", "gain_db", "db", "deg"];

/// A server's own stage id as `stage::table` takes it: a dot between two non-empty parts, no control character (CH-13).
const MODEL_PATTERN: &str = r"^[^.\u0000-\u001f\u007f-\u009f]+\.[^\u0000-\u001f\u007f-\u009f]+$";
/// A version label as `stage::table` takes it: no control character; `-` is refused beside it (CH-13).
const VERSION_PATTERN: &str = r"^[^\u0000-\u001f\u007f-\u009f]*$";

static RADIOS_NAMESPACE: OnceLock<Namespace> = OnceLock::new();

fn radios_namespace() -> &'static Namespace {
    RADIOS_NAMESPACE.get_or_init(|| Namespace::parse(RADIOS_SECTION).expect("a valid section name"))
}

/// Schema-only key pattern for canonical logical channel numbers (CH-13).
struct ChannelKey;

impl JsonSchema for ChannelKey {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "ChannelKey".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        Schema::try_from(serde_json::json!({"pattern": "^(0|[1-9][0-9]*)$", "type": "string"})).expect("a key schema is a JSON object")
    }
}

/// Schema-only key pattern for canonical positive rate keys in hertz (CH-13).
struct RateKey;

impl JsonSchema for RateKey {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "RateKey".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        Schema::try_from(serde_json::json!({"pattern": "^[1-9][0-9]*$", "type": "string"})).expect("a key schema is a JSON object")
    }
}

/// The `sim.radios` document: per-radio stages and measured delays (CH-13).
///
/// Provisional in v4.0: until the tool that measures these values has landed, a `sim` minor may change this shape or its numbers; an old shape is then refused with the new one named, never read differently.
#[derive(Clone, PartialEq, Debug, Default, JsonSchema)]
#[serde(transparent)]
pub struct RadiosSpec {
    /// One entry per radio fragment named by the document (CH-13).
    pub radios: BTreeMap<Ident, Radio>,
}

/// One radio's recorded chain and channel impairments (CH-13).
#[derive(Clone, PartialEq, Debug, Default, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Radio {
    /// Free-text description of the measured RF chain (CH-13).
    #[serde(default)]
    pub chain: Vec<String>,
    /// Transmit channel impairments by logical channel (CH-13).
    #[serde(default)]
    #[schemars(with = "BTreeMap<ChannelKey, TxChannel>")]
    pub tx: BTreeMap<u16, TxChannel>,
    /// Receive channel impairments by logical channel (CH-13).
    #[serde(default)]
    #[schemars(with = "BTreeMap<ChannelKey, RxChannel>")]
    pub rx: BTreeMap<u16, RxChannel>,
    /// The radio's RF front end, a server-registered model (CH-13, CH-14).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "FrontEndSpec")]
    pub frontend: Option<FrontEndSpec>,
}

/// A radio's RF front end as the document wrote it: the model id and the original parameters, passed unchanged to `make` (CH-13, CH-14).
#[derive(Clone, PartialEq, Debug)]
pub struct FrontEndSpec {
    /// The model id written in the document (CH-13).
    pub model: String,
    /// The original JSON object, passed unchanged to `make` (CH-13).
    pub value: JsonValue,
}

impl JsonSchema for FrontEndSpec {
    fn schema_name() -> Cow<'static, str> {
        "FrontEnd".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        let schema = serde_json::json!({
            "additionalProperties": true,
            "description": "A server-registered RF front end and its parameters (CH-13, CH-14).",
            "properties": {
                "model": {"pattern": MODEL_PATTERN, "type": "string"},
                "version": {"not": {"const": "-"}, "pattern": VERSION_PATTERN, "type": "string"}
            },
            "required": ["model", "version"],
            "type": "object"
        });
        Schema::try_from(schema).expect("a front end schema is a JSON object")
    }
}

/// One transmit channel's delays and stage chain (CH-13).
#[derive(Clone, PartialEq, Debug, Default, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TxChannel {
    /// Measured loop-back delay in samples per canonical rate in Hz (CH-13).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Delays")]
    pub loop_delay_samples: Option<Delays>,
    /// Measured transmit delay in samples per canonical rate in Hz (CH-13).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Delays")]
    pub tx_delay_samples: Option<Delays>,
    /// The frequency offset of this channel's carrier in hertz, in `-1e11..=1e11` (CH-13).
    #[serde(default)]
    #[schemars(range(min = -1e11, max = 1e11))]
    pub frequency_shift_hz: f64,
    /// Stages applied to each burst in order (CH-13).
    #[serde(default)]
    pub stages: Vec<StageSpec>,
}

/// One receive channel's delay and stage chain (CH-13).
#[derive(Clone, PartialEq, Debug, Default, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RxChannel {
    /// Measured receive delay in samples per canonical rate in Hz (CH-13).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Delays")]
    pub rx_delay_samples: Option<Delays>,
    /// The frequency offset of this channel's carrier in hertz, in `-1e11..=1e11` (CH-13).
    #[serde(default)]
    #[schemars(range(min = -1e11, max = 1e11))]
    pub frequency_shift_hz: f64,
    /// Stages applied in order (CH-13).
    #[serde(default)]
    pub stages: Vec<StageSpec>,
}

/// Delays in samples by canonical positive rate in Hz (CH-13).
#[derive(Clone, PartialEq, Eq, Debug, Default, JsonSchema)]
#[serde(transparent)]
pub struct Delays {
    /// One entry per canonical rate in Hz, each in `0..=65535` (CH-13).
    #[schemars(with = "BTreeMap<RateKey, u16>")]
    pub samples: BTreeMap<u64, u16>,
}

/// The lookup rule of a measured table along each axis (CH-13).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Lookup {
    /// Nearest grid value per axis; a tie chooses the smaller value (CH-13).
    Nearest,
    /// Linear interpolation per axis, held at the end value outside (CH-13).
    Linear,
}

/// One measured point of a `gain_table` (CH-13).
#[derive(Clone, PartialEq, Debug, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GainPoint {
    /// Measurement frequency in hertz, on the 1 Hz grid (CH-13).
    pub frequency_hz: f64,
    /// The radio's gain setting in dB this point was measured at, in `-400..=400`: the key looked up with the channel's gain, not a gain that is applied (CH-13).
    #[schemars(range(min = -400.0, max = 400.0))]
    pub gain_db: f64,
    /// The correction in dB added on top of the radio's gain, in `-400..=400`; 0 changes nothing (CH-13).
    #[schemars(range(min = -400.0, max = 400.0))]
    pub db: f64,
    /// Applied phase in degrees (CH-13).
    pub deg: f64,
}

/// The built-in `gain_table` stage parameters (CH-13).
#[derive(Clone, PartialEq, Debug)]
pub struct GainTable {
    lookup: Lookup,
    source: Option<String>,
    points: Vec<GainPoint>,
    /// The sorted distinct rounded frequencies and gains of the grid, and for each pair (frequency-major) the index of its point; built once by [`GainTable::new`].
    frequencies: Vec<f64>,
    gains: Vec<f64>,
    grid: Vec<usize>,
}

impl GainTable {
    /// Builds a table from its lookup rule, optional source and measured points; refuses an
    /// empty, non-finite, out-of-range, duplicate or non-rectangular grid (CH-13).
    pub fn new(lookup: Lookup, source: Option<String>, points: Vec<GainPoint>) -> Result<GainTable, String> {
        if points.is_empty() {
            return Err("points must not be empty".to_owned());
        }
        if points.iter().any(|point| ![point.frequency_hz, point.gain_db, point.db, point.deg].iter().all(|value| value.is_finite())) {
            return Err("points must be finite numbers".to_owned());
        }
        if points.iter().any(|point| !(-400.0..=400.0).contains(&point.gain_db) || !(-400.0..=400.0).contains(&point.db)) {
            return Err("points must have gain_db and db in -400 ..= 400".to_owned());
        }
        if let Some(index) = first_duplicate(&points) {
            return Err(format!("points[{index}]: duplicates an earlier point (same rounded frequency_hz and gain_db)"));
        }
        let (frequencies, gains) = axes_of(&points);
        if points.len() != frequencies.len() * gains.len() {
            return Err("points are not a rectangular grid over frequency_hz and gain_db".to_owned());
        }
        let mut grid = vec![0; points.len()];
        for (index, point) in points.iter().enumerate() {
            let f = frequencies.partition_point(|value| *value < key(point.frequency_hz.round()));
            let g = gains.partition_point(|value| *value < key(point.gain_db));
            grid[f * gains.len() + g] = index;
        }
        Ok(GainTable { lookup, source, points, frequencies, gains, grid })
    }

    /// The lookup rule on both axes (CH-13).
    pub fn lookup(&self) -> Lookup {
        self.lookup
    }

    /// The optional note of where the table came from (CH-13).
    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    /// The measured points on the rectangular grid (CH-13).
    pub fn points(&self) -> &[GainPoint] {
        &self.points
    }
}

/// One stage entry of a channel: the built-in table or a server-registered stage (CH-13).
#[derive(Clone, PartialEq, Debug)]
pub enum StageSpec {
    /// The built-in `gain_table` stage (CH-13).
    GainTable {
        /// The parsed table (CH-13).
        table: GainTable,
        /// The original JSON object, passed unchanged to `make` (CH-13).
        value: JsonValue,
    },
    /// A server-registered stage and its original parameters (CH-13).
    Other {
        /// The model id written in the document (CH-13).
        model: String,
        /// The original JSON object, passed unchanged to `make` (CH-13).
        value: JsonValue,
    },
}

impl JsonSchema for StageSpec {
    fn schema_name() -> Cow<'static, str> {
        "Stage".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let lookup = generator.subschema_for::<Lookup>();
        let point = generator.subschema_for::<GainPoint>();
        let schema = serde_json::json!({
            "description": "One stage of a channel's chain (CH-13).",
            "oneOf": [
                {
                    "additionalProperties": false,
                    "description": "The built-in gain_table stage (CH-13).",
                    "properties": {
                        "lookup": lookup,
                        "model": {"const": "gain_table", "type": "string"},
                        "points": {
                            "items": point,
                            "minItems": 1,
                            "type": "array"
                        },
                        "source": {"type": "string"}
                    },
                    "required": ["model", "lookup", "points"],
                    "type": "object"
                },
                {
                    "additionalProperties": true,
                    "description": "A server-registered stage and its parameters (CH-13).",
                    "properties": {
                        "model": {"pattern": MODEL_PATTERN, "type": "string"},
                        "version": {"not": {"const": "-"}, "pattern": VERSION_PATTERN, "type": "string"}
                    },
                    "required": ["model", "version"],
                    "type": "object"
                }
            ]
        });
        Schema::try_from(schema).expect("a stage schema is a JSON object")
    }
}

/// How a lookup point sits relative to a measured table (CH-13).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    /// Every axis hits a grid value exactly.
    Exact,
    /// At least one axis lies between grid values and none lies outside.
    Interpolated,
    /// At least one axis lies outside the grid; the end value is used.
    Outside,
}

/// Where a delay value came from (CH-13).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// A measurement at the stream's rate.
    Measured,
    /// The channel's declared value.
    Declared,
}

/// Reads `sim.radios`: `None` when the section is absent, an error beginning `"CH-13: "`
/// carrying the section path when the document is malformed or out of range (CH-13).
pub fn read(environment: &BTreeMap<Namespace, JsonValue>, table: &[StageImpl]) -> Result<Option<RadiosSpec>, String> {
    let Some(value) = environment.get(radios_namespace()) else {
        return Ok(None);
    };
    let bytes = serde_json::to_string(value).expect("a JSON value serialises").len();
    if bytes > MAX_DOCUMENT_BYTES {
        return Err(format!("CH-13: sim.radios: {bytes} bytes exceeds 1 MiB ({MAX_DOCUMENT_BYTES} bytes)"));
    }
    let Some(object) = value.as_object() else {
        return Err("CH-13: sim.radios: must be an object".to_owned());
    };
    let mut radios = BTreeMap::new();
    for (name, radio) in object {
        let ident = Ident::parse(name).map_err(|_| format!("CH-13: sim.radios.{name}: radio name {name:?} is not an Ident"))?;
        radios.insert(ident, parse_radio(name, radio, table)?);
    }
    Ok(Some(RadiosSpec { radios }))
}

fn unknown_field(path: &str, key: &str, expected: &[&str]) -> String {
    let fields = match expected {
        [only] => format!("`{only}`"),
        [first, second] => format!("`{first}` or `{second}`"),
        fields => format!("one of {}", fields.iter().map(|field| format!("`{field}`")).collect::<Vec<_>>().join(", ")),
    };
    format!("CH-13: {path}: unknown field `{key}`, expected {fields}")
}

fn parse_radio(name: &str, value: &JsonValue, table: &[StageImpl]) -> Result<Radio, String> {
    let path = format!("sim.radios.{name}");
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    let mut radio = Radio::default();
    for (key, field) in object {
        match key.as_str() {
            "chain" => radio.chain = parse_chain(&format!("{path}.chain"), field)?,
            "tx" => radio.tx = parse_tx(&format!("{path}.tx"), field, table)?,
            "rx" => radio.rx = parse_rx(&format!("{path}.rx"), field, table)?,
            "frontend" => radio.frontend = Some(parse_frontend(&format!("{path}.frontend"), field, table)?),
            _ => return Err(unknown_field(&path, key, RADIO_FIELDS)),
        }
    }
    let loop_tx = radio.tx.iter().find(|(_, channel)| channel.loop_delay_samples.is_some());
    let delayed_rx = radio.rx.iter().find(|(_, channel)| channel.rx_delay_samples.is_some());
    if let (Some((tx, _)), Some((rx, _))) = (loop_tx, delayed_rx) {
        return Err(format!(
            "CH-13: {path}: loop_delay_samples (tx.{tx}) already holds the receive delay, so rx_delay_samples (rx.{rx}) would add it twice; keep loop_delay_samples alone, or tx_delay_samples with rx_delay_samples"
        ));
    }
    Ok(radio)
}

fn parse_chain(path: &str, value: &JsonValue) -> Result<Vec<String>, String> {
    let Some(items) = value.as_array() else {
        return Err(format!("CH-13: {path}: must be an array of strings"));
    };
    items.iter().enumerate().map(|(index, item)| item.as_str().map(str::to_owned).ok_or_else(|| format!("CH-13: {path}[{index}]: must be a string"))).collect()
}

fn parse_tx(path: &str, value: &JsonValue, table: &[StageImpl]) -> Result<BTreeMap<u16, TxChannel>, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    let mut channels = BTreeMap::new();
    for (key, channel) in object {
        let number = parse_channel_key(key).ok_or_else(|| format!("CH-13: {path}.{key}: channel must be a canonical u16 (0 ..= 65535)"))?;
        channels.insert(number, parse_tx_channel(&format!("{path}.{key}"), channel, table)?);
    }
    Ok(channels)
}

fn parse_rx(path: &str, value: &JsonValue, table: &[StageImpl]) -> Result<BTreeMap<u16, RxChannel>, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    let mut channels = BTreeMap::new();
    for (key, channel) in object {
        let number = parse_channel_key(key).ok_or_else(|| format!("CH-13: {path}.{key}: channel must be a canonical u16 (0 ..= 65535)"))?;
        channels.insert(number, parse_rx_channel(&format!("{path}.{key}"), channel, table)?);
    }
    Ok(channels)
}

fn parse_channel_key(key: &str) -> Option<u16> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    key.parse::<u16>().ok()
}

fn parse_tx_channel(path: &str, value: &JsonValue, table: &[StageImpl]) -> Result<TxChannel, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    let mut channel = TxChannel::default();
    for (key, field) in object {
        match key.as_str() {
            "loop_delay_samples" => channel.loop_delay_samples = Some(parse_delays(&format!("{path}.loop_delay_samples"), field)?),
            "tx_delay_samples" => channel.tx_delay_samples = Some(parse_delays(&format!("{path}.tx_delay_samples"), field)?),
            "frequency_shift_hz" => channel.frequency_shift_hz = parse_frequency_shift(path, "frequency_shift_hz", field)?,
            "stages" => channel.stages = parse_stages(&format!("{path}.stages"), field, table)?,
            _ => return Err(unknown_field(path, key, TX_CHANNEL_FIELDS)),
        }
    }
    if channel.loop_delay_samples.is_some() && channel.tx_delay_samples.is_some() {
        return Err(format!("CH-13: {path}: loop_delay_samples and tx_delay_samples are exclusive"));
    }
    Ok(channel)
}

fn parse_rx_channel(path: &str, value: &JsonValue, table: &[StageImpl]) -> Result<RxChannel, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    let mut channel = RxChannel::default();
    for (key, field) in object {
        match key.as_str() {
            "rx_delay_samples" => channel.rx_delay_samples = Some(parse_delays(&format!("{path}.rx_delay_samples"), field)?),
            "frequency_shift_hz" => channel.frequency_shift_hz = parse_frequency_shift(path, "frequency_shift_hz", field)?,
            "stages" => channel.stages = parse_stages(&format!("{path}.stages"), field, table)?,
            _ => return Err(unknown_field(path, key, RX_CHANNEL_FIELDS)),
        }
    }
    Ok(channel)
}

fn parse_delays(path: &str, value: &JsonValue) -> Result<Delays, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    let mut samples = BTreeMap::new();
    for (key, field) in object {
        let Some(rate) = parse_rate_key(key) else {
            return Err(format!("CH-13: {path}.{key}: rate key must be a canonical positive integer in Hz"));
        };
        match field.as_i64() {
            Some(n) if (0..=MAX_DELAY_SAMPLES).contains(&n) => {
                samples.insert(rate, n as u16);
            }
            _ => return Err(format!("CH-13: {path}.{key}: {field} is not in 0 ..= 65535")),
        }
    }
    Ok(Delays { samples })
}

fn parse_rate_key(key: &str) -> Option<u64> {
    if key.is_empty() || key.starts_with('0') || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    key.parse::<u64>().ok()
}

fn parse_stages(path: &str, value: &JsonValue, table: &[StageImpl]) -> Result<Vec<StageSpec>, String> {
    let Some(items) = value.as_array() else {
        return Err(format!("CH-13: {path}: must be an array"));
    };
    items.iter().enumerate().map(|(index, item)| parse_stage(&format!("{path}[{index}]"), item, table)).collect()
}

fn parse_stage(path: &str, value: &JsonValue, table: &[StageImpl]) -> Result<StageSpec, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    let Some(model_value) = object.get("model") else {
        return Err(format!("CH-13: {path}: model is required"));
    };
    let Some(model) = model_value.as_str() else {
        return Err(format!("CH-13: {path}: model must be a string"));
    };
    if model == "gain_table" {
        let table = parse_gain_table(path, value)?;
        return Ok(StageSpec::GainTable { table, value: value.clone() });
    }
    implementation_of(path, object, model, table, Kind::Stage)?;
    Ok(StageSpec::Other { model: model.to_owned(), value: value.clone() })
}

fn parse_frontend(path: &str, value: &JsonValue, table: &[StageImpl]) -> Result<FrontEndSpec, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    let Some(model_value) = object.get("model") else {
        return Err(format!("CH-13: {path}: model is required"));
    };
    let Some(model) = model_value.as_str() else {
        return Err(format!("CH-13: {path}: model must be a string"));
    };
    implementation_of(path, object, model, table, Kind::FrontEnd)?;
    Ok(FrontEndSpec { model: model.to_owned(), value: value.clone() })
}

/// The registered implementation a `model` names, checked in the order id, kind, version: an id the table lacks, a kind that is not the one this place takes, a missing or different version (CH-13).
fn implementation_of<'t>(path: &str, object: &serde_json::Map<String, JsonValue>, model: &str, table: &'t [StageImpl], kind: Kind) -> Result<&'t StageImpl, String> {
    let Some(implementation) = table.iter().find(|implementation| implementation.id == model) else {
        return Err(format!("CH-13: {path}: model {model} is not in this server (see the server's --list-stages)"));
    };
    match (kind, implementation.make.kind()) {
        (Kind::Stage, Kind::FrontEnd) => {
            let radio = path.strip_prefix("sim.radios.").and_then(|rest| rest.split('.').next()).unwrap_or_default();
            return Err(format!("CH-13: {path}: model {model} is a front end, not a stage; put it in sim.radios.{radio}.frontend"));
        }
        (Kind::FrontEnd, Kind::Stage) => return Err(format!("CH-13: {path}: model {model} is a stage, not a front end; put it in a channel's stages")),
        _ => {}
    }
    let Some(version_value) = object.get("version") else {
        if object.contains_key("hash") {
            return Err(format!("CH-13: {path}: `hash` is now `version` (this server's is \"{}\")", implementation.version));
        }
        return Err(format!("CH-13: {path}: version is required for model {model} (this server's is \"{}\")", implementation.version));
    };
    let Some(version) = version_value.as_str() else {
        return Err(format!("CH-13: {path}: version must be a string"));
    };
    if version != implementation.version {
        return Err(format!("CH-13: {path}: model {model} has version \"{}\" in this server, not \"{version}\" (see the server's --list-stages)", implementation.version));
    }
    Ok(implementation)
}

pub(crate) fn gain_table_from_value(value: &JsonValue) -> Result<GainTable, String> {
    parse_gain_table("gain_table", value)
}

fn parse_gain_table(path: &str, value: &JsonValue) -> Result<GainTable, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    let mut lookup = None;
    let mut source = None;
    let mut points = None;
    for (key, field) in object {
        match key.as_str() {
            "model" => {}
            "lookup" => lookup = Some(parse_lookup(path, field)?),
            "source" => {
                let Some(text) = field.as_str() else {
                    return Err(format!("CH-13: {path}.source: must be a string"));
                };
                source = Some(text.to_owned());
            }
            "points" => {
                let Some(items) = field.as_array() else {
                    return Err(format!("CH-13: {path}.points: must be an array"));
                };
                if items.is_empty() {
                    return Err(format!("CH-13: {path}.points: must not be empty"));
                }
                let mut parsed = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    parsed.push(parse_gain_point(&format!("{path}.points[{index}]"), item)?);
                }
                points = Some(parsed);
            }
            _ => return Err(unknown_field(path, key, GAIN_TABLE_FIELDS)),
        }
    }
    let lookup = lookup.ok_or_else(|| format!("CH-13: {path}: lookup is required (\"nearest\" or \"linear\")"))?;
    let points = points.ok_or_else(|| format!("CH-13: {path}: points is required"))?;
    // One validation path: `GainTable::new`; its text is put under this stage's path.
    GainTable::new(lookup, source, points).map_err(|text| if text.starts_with("points[") { format!("CH-13: {path}.{text}") } else { format!("CH-13: {path}.points: {text}") })
}

fn parse_lookup(path: &str, value: &JsonValue) -> Result<Lookup, String> {
    match value.as_str() {
        Some("nearest") => Ok(Lookup::Nearest),
        Some("linear") => Ok(Lookup::Linear),
        _ => Err(format!("CH-13: {path}: lookup {value} must be \"nearest\" or \"linear\"")),
    }
}

fn parse_gain_point(path: &str, value: &JsonValue) -> Result<GainPoint, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    let mut frequency_hz = None;
    let mut gain_db = None;
    let mut db = None;
    let mut deg = None;
    for (key, field) in object {
        match key.as_str() {
            "frequency_hz" => frequency_hz = Some(parse_number(path, "frequency_hz", field)?),
            "gain_db" => gain_db = Some(parse_db(path, "gain_db", field)?),
            "db" => db = Some(parse_db(path, "db", field)?),
            "deg" => deg = Some(parse_number(path, "deg", field)?),
            _ => return Err(unknown_field(path, key, GAIN_POINT_FIELDS)),
        }
    }
    let frequency_hz = frequency_hz.ok_or_else(|| format!("CH-13: {path}: frequency_hz is required"))?;
    let gain_db = gain_db.ok_or_else(|| format!("CH-13: {path}: gain_db is required"))?;
    let db = db.ok_or_else(|| format!("CH-13: {path}: db is required"))?;
    let deg = deg.ok_or_else(|| format!("CH-13: {path}: deg is required"))?;
    Ok(GainPoint { frequency_hz, gain_db, db, deg })
}

fn parse_number(path: &str, field: &str, value: &JsonValue) -> Result<f64, String> {
    value.as_f64().ok_or_else(|| format!("CH-13: {path}.{field}: must be a number"))
}

fn parse_db(path: &str, field: &str, value: &JsonValue) -> Result<f64, String> {
    let x = parse_number(path, field, value)?;
    if !(-400.0..=400.0).contains(&x) {
        return Err(format!("CH-13: {path}.{field}: {x} is not in -400 ..= 400"));
    }
    Ok(x)
}

fn parse_frequency_shift(path: &str, field: &str, value: &JsonValue) -> Result<f64, String> {
    let x = parse_number(path, field, value)?;
    if (-1e11..=1e11).contains(&x) { Ok(x) } else { Err(format!("CH-13: {path}.{field}: {x} is not in -1e11 ..= 1e11")) }
}

/// `-0.0` and `0.0` are one value in a table's keys.
fn key(x: f64) -> f64 {
    x + 0.0
}

/// The index of the first point that repeats an earlier one's rounded frequency and gain, in O(N log N).
fn first_duplicate(points: &[GainPoint]) -> Option<usize> {
    let mut keyed: Vec<(f64, f64, usize)> = points.iter().enumerate().map(|(index, point)| (key(point.frequency_hz.round()), key(point.gain_db), index)).collect();
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
    keyed.windows(2).filter(|pair| pair[0].0 == pair[1].0 && pair[0].1 == pair[1].1).map(|pair| pair[1].2).min()
}

fn axes_of(points: &[GainPoint]) -> (Vec<f64>, Vec<f64>) {
    let sorted = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        values.dedup();
        values
    };
    (sorted(points.iter().map(|point| key(point.frequency_hz.round())).collect()), sorted(points.iter().map(|point| key(point.gain_db)).collect()))
}

/// The `sim.radios` admission check (CH-13).
pub struct RadiosCheck {
    table: Vec<StageImpl>,
}

impl RadiosCheck {
    /// A check that holds `table` (CH-13).
    pub fn new(table: Vec<StageImpl>) -> RadiosCheck {
        RadiosCheck { table }
    }

    /// A check that knows the built-in stages only (CH-13).
    pub fn builtin() -> RadiosCheck {
        RadiosCheck::new(crate::stage::builtin())
    }
}

const VALIDATE: &[CheckStage] = &[CheckStage::Validate];

impl AdmissionCheck for RadiosCheck {
    fn section(&self) -> &Namespace {
        radios_namespace()
    }

    fn stages(&self) -> &[CheckStage] {
        VALIDATE
    }

    fn check(&self, section: &JsonValue, effective: &BTreeMap<Ident, BTreeMap<Key, Value>>, _proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>, _stage: CheckStage) -> Vec<Violation> {
        let environment = BTreeMap::from([(radios_namespace().clone(), section.clone())]);
        match read(&environment, &self.table) {
            Err(reason) => vec![Violation::new(radios_namespace().clone(), reason)],
            Ok(None) => vec![],
            Ok(Some(spec)) => spec
                .radios
                .keys()
                .filter(|name| !effective.contains_key(*name))
                .map(|name| Violation::new(radios_namespace().clone(), format!("CH-13: {}", crate::no_resource(name, effective))))
                .collect(),
        }
    }
}

fn point_at(table: &GainTable, frequency_index: usize, gain_index: usize) -> &GainPoint {
    &table.points[table.grid[frequency_index * table.gains.len() + gain_index]]
}

/// Where `x` lies on a sorted axis: its class and the two indexes that bracket it (the same index twice for an exact, outside or single-valued axis).
fn bracket(values: &[f64], x: f64) -> (Class, usize, usize) {
    let last = values.len() - 1;
    if x < values[0] {
        return (Class::Outside, 0, 0);
    }
    if x > values[last] {
        return (Class::Outside, last, last);
    }
    let upper = values.partition_point(|value| *value < x);
    if values[upper] == x { (Class::Exact, upper, upper) } else { (Class::Interpolated, upper - 1, upper) }
}

fn nearest_index(values: &[f64], x: f64) -> (Class, usize) {
    let (class, lower, upper) = bracket(values, x);
    if class != Class::Interpolated {
        return (class, lower);
    }
    // Only the two neighbours inside the axis are compared; a tie takes the smaller value.
    // A difference that overflows is infinite, and it is the farther side (both cannot overflow: they sum to at most twice the largest finite value), so the comparison holds.
    let (below, above) = (x - values[lower], values[upper] - x);
    (class, if above < below { upper } else { lower })
}

fn linear_axis(values: &[f64], x: f64) -> (Class, usize, usize, f64) {
    let (class, lower, upper) = bracket(values, x);
    let t = if class == Class::Interpolated { interpolation_t(x, values[lower], values[upper]) } else { 0.0 };
    (class, lower, upper, t)
}

fn interpolation_t(x: f64, x0: f64, x1: f64) -> f64 {
    let difference = x1 - x0;
    if difference.is_finite() { (x - x0) / difference } else { (x / 2.0 - x0 / 2.0) / (x1 / 2.0 - x0 / 2.0) }
}

fn interpolate(v0: f64, v1: f64, t: f64) -> f64 {
    v0 + t * (v1 - v0)
}

/// The complex gain of `db` decibels of amplitude and `deg` degrees, one formula for a coupling (CH-4) and a `gain_table` stage (CH-13).
pub(crate) fn complex_gain(db: f64, deg: f64) -> (f64, f64) {
    let amplitude = 10f64.powf(db / 20.0);
    let angle = deg * std::f64::consts::PI / 180.0;
    (amplitude * angle.cos(), amplitude * angle.sin())
}

pub(crate) fn fold_deg(v: f64) -> f64 {
    (v + 180.0).rem_euclid(360.0) - 180.0
}

fn interpolate_deg(v0: f64, v1: f64, t: f64) -> f64 {
    let v0 = fold_deg(v0);
    let v1 = fold_deg(v1);
    let d = fold_deg(v1 - v0);
    v0 + t * d
}

fn combine(first: Class, second: Class) -> Class {
    if first == Class::Outside || second == Class::Outside {
        Class::Outside
    } else if first == Class::Interpolated || second == Class::Interpolated {
        Class::Interpolated
    } else {
        Class::Exact
    }
}

/// Looks up `(frequency_hz, gain_db)` in `table`, returning `((db, deg), class)` (CH-13).
/// Both inputs must be finite (the Mock passes channel values, which are).
///
/// # Panics
/// When either input is NaN or infinite.
pub fn lookup(table: &GainTable, frequency_hz: f64, gain_db: f64) -> ((f64, f64), Class) {
    assert!(frequency_hz.is_finite() && gain_db.is_finite(), "lookup takes finite inputs, not {frequency_hz} and {gain_db}");
    let query_frequency = frequency_hz.round();
    let (frequencies, gains) = (&table.frequencies, &table.gains);
    match table.lookup {
        Lookup::Nearest => {
            let (frequency_class, frequency_index) = nearest_index(frequencies, query_frequency);
            let (gain_class, gain_index) = nearest_index(gains, gain_db);
            let point = point_at(table, frequency_index, gain_index);
            ((point.db, fold_deg(point.deg)), combine(frequency_class, gain_class))
        }
        Lookup::Linear => {
            let (frequency_class, f0, f1, tf) = linear_axis(frequencies, query_frequency);
            let (gain_class, g0, g1, tg) = linear_axis(gains, gain_db);
            let row0 = (point_at(table, f0, g0), point_at(table, f1, g0));
            let row1 = (point_at(table, f0, g1), point_at(table, f1, g1));
            let db0 = interpolate(row0.0.db, row0.1.db, tf);
            let db1 = interpolate(row1.0.db, row1.1.db, tf);
            let db = interpolate(db0, db1, tg);
            let deg0 = interpolate_deg(row0.0.deg, row0.1.deg, tf);
            let deg1 = interpolate_deg(row1.0.deg, row1.1.deg, tf);
            let deg = interpolate_deg(deg0, deg1, tg);
            ((db, deg), combine(frequency_class, gain_class))
        }
    }
}

/// Rounds a rate to the nearest whole hertz, half up (CH-13).
pub fn rate_key(rate: Rational) -> u64 {
    let (num, den) = (u128::from(rate.num()), u128::from(rate.den()));
    ((num + den / 2) / den) as u64
}

/// Resolves a channel's delay from its table at `key` (CH-13).
pub fn delay(table: Option<&Delays>, key: u64, declared: i64) -> (i64, Source, bool) {
    match table {
        None => (declared, Source::Declared, false),
        Some(delays) => match delays.samples.get(&key) {
            Some(&samples) => (i64::from(samples), Source::Measured, false),
            None => (declared, Source::Declared, true),
        },
    }
}
