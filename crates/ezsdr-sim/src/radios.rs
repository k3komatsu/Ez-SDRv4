//! The `sim.radios` document, its admission check, the table lookup and the delay rules (CH-13).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::OnceLock;

use ezsdr_kernel::binding::{AdmissionCheck, CheckStage, Violation};
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::stream::Direction;
use ezsdr_kernel::time::Rational;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::stage::{Iq, Kind, StageImpl};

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
const FIR_FIELDS: &[&str] = &["model", "lookup", "source", "center", "points"];
const DC_NOTCH_FIELDS: &[&str] = &["model", "source"];
const MAX_TAPS: usize = 1024;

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
        let keys: Vec<(f64, f64)> = points.iter().map(|point| (key(point.frequency_hz.round()), key(point.gain_db))).collect();
        if let Some(index) = first_duplicate(&keys) {
            return Err(format!("points[{index}]: duplicates an earlier point (same rounded frequency_hz and gain_db)"));
        }
        let (frequencies, gains) = axes_of(&keys);
        if points.len() != frequencies.len() * gains.len() {
            return Err("points are not a rectangular grid over frequency_hz and gain_db".to_owned());
        }
        let grid = grid_of(&keys, &frequencies, &gains);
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

/// Points along one rounded-frequency axis, sorted (CH-13).
#[derive(Clone, PartialEq, Debug)]
struct Curve<V> {
    frequencies: Vec<f64>,
    values: Vec<V>,
}

impl<V: Clone> Curve<V> {
    /// `points` of (rounded frequency, value) with no repeated frequency.
    fn new(mut points: Vec<(f64, V)>) -> Curve<V> {
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (frequencies, values) = points.into_iter().unzip();
        Curve { frequencies, values }
    }

    fn at(&self, lookup: Lookup, frequency_hz: f64, mix: impl Fn(&V, &V, f64) -> V) -> (V, Class) {
        let query = frequency_hz.round();
        match lookup {
            Lookup::Nearest => {
                let (class, index) = nearest_index(&self.frequencies, query);
                (self.values[index].clone(), class)
            }
            Lookup::Linear => {
                let (class, lower, upper, t) = linear_axis(&self.frequencies, query);
                (mix(&self.values[lower], &self.values[upper], t), class)
            }
        }
    }
}

fn mix_iq(a: Iq, b: Iq, t: f64) -> Iq {
    Iq { re: interpolate(a.re, b.re, t), im: interpolate(a.im, b.im, t) }
}

/// The built-in `iq_imbalance` stage parameters (CH-13).
#[derive(Clone, PartialEq, Debug)]
pub struct IqImbalance {
    lookup: Lookup,
    /// (`amplitude_db`, `phase_deg`) by frequency.
    curve: Curve<(f64, f64)>,
}

impl IqImbalance {
    /// The amplitude imbalance in dB and the phase imbalance in degrees, in `[-180, 180)`: half of it is applied, so a turn more would flip the sign.
    pub(crate) fn at(&self, frequency_hz: f64) -> ((f64, f64), Class) {
        let ((db, deg), class) = self.curve.at(self.lookup, frequency_hz, |a, b, t| (interpolate(a.0, b.0, t), interpolate_deg(a.1, b.1, t)));
        ((db, fold_deg(deg)), class)
    }
}

/// The built-in `dc_offset` stage parameters (CH-13).
#[derive(Clone, PartialEq, Debug)]
pub struct DcOffset {
    lookup: Lookup,
    curve: Curve<Iq>,
}

impl DcOffset {
    pub(crate) fn at(&self, frequency_hz: f64) -> (Iq, Class) {
        self.curve.at(self.lookup, frequency_hz, |a, b, t| mix_iq(*a, *b, t))
    }
}

#[derive(Clone, PartialEq, Debug)]
struct PaPoint {
    frequency_hz: f64,
    gain_db: f64,
    /// `[in_dbfs, gain_db, phase_deg]`, `in_dbfs` strictly increasing.
    rows: Vec<[f64; 3]>,
}

impl PaPoint {
    /// This point's output for `x` at the channel's gain `gain_db`.
    fn out(&self, x: Iq, gain_db: f64) -> Iq {
        let u = 20.0 * x.re.hypot(x.im).log10() + (gain_db - self.gain_db);
        let rows = &self.rows;
        let upper = rows.partition_point(|row| row[0] <= u);
        let (db, deg) = if upper == 0 {
            (rows[0][1], rows[0][2])
        } else if upper == rows.len() {
            // Saturation: above the last row the output amplitude is held; from the direction alone, a huge sample cannot overflow.
            let [in_last, gain_last, phase_last] = rows[upper - 1];
            let (re, im) = complex_gain(in_last + gain_last - (gain_db - self.gain_db), phase_last);
            return x.unit() * Iq { re, im };
        } else {
            let (a, b) = (rows[upper - 1], rows[upper]);
            let t = interpolation_t(u, a[0], b[0]);
            (interpolate(a[1], b[1], t), interpolate_deg(a[2], b[2], t))
        };
        let (re, im) = complex_gain(db, deg);
        x * Iq { re, im }
    }
}

/// The points around one channel's frequency and gain in a `pa_table`, and the weights between them.
#[derive(Clone, Copy)]
pub(crate) struct PaCorners {
    /// (f0, g0), (f1, g0), (f0, g1), (f1, g1).
    points: [usize; 4],
    tf: f64,
    tg: f64,
}

/// The built-in `pa_table` stage parameters (CH-13).
#[derive(Clone, PartialEq, Debug)]
pub struct PaTable {
    lookup: Lookup,
    points: Vec<PaPoint>,
    frequencies: Vec<f64>,
    gains: Vec<f64>,
    grid: Vec<usize>,
}

impl PaTable {
    pub(crate) fn corners(&self, frequency_hz: f64, gain_db: f64) -> (PaCorners, Class) {
        let query = frequency_hz.round();
        let (frequency_class, f0, f1, tf, gain_class, g0, g1, tg) = match self.lookup {
            Lookup::Nearest => {
                let (frequency_class, f) = nearest_index(&self.frequencies, query);
                let (gain_class, g) = nearest_index(&self.gains, gain_db);
                (frequency_class, f, f, 0.0, gain_class, g, g, 0.0)
            }
            Lookup::Linear => {
                let (frequency_class, f0, f1, tf) = linear_axis(&self.frequencies, query);
                let (gain_class, g0, g1, tg) = linear_axis(&self.gains, gain_db);
                (frequency_class, f0, f1, tf, gain_class, g0, g1, tg)
            }
        };
        let at = |f: usize, g: usize| self.grid[f * self.gains.len() + g];
        (PaCorners { points: [at(f0, g0), at(f1, g0), at(f0, g1), at(f1, g1)], tf, tg }, combine(frequency_class, gain_class))
    }

    /// The bilinear sum of the corner points' outputs for `x`.
    pub(crate) fn out(&self, corners: PaCorners, x: Iq, gain_db: f64) -> Iq {
        let [a, b, c, d] = corners.points.map(|index| self.points[index].out(x, gain_db));
        mix_iq(mix_iq(a, b, corners.tf), mix_iq(c, d, corners.tf), corners.tg)
    }
}

/// The built-in `fir` stage parameters (CH-13).
#[derive(Clone, PartialEq, Debug)]
pub struct Fir {
    lookup: Lookup,
    center: usize,
    /// The taps by frequency, one axis for each rounded rate.
    rates: BTreeMap<u64, Curve<Vec<Iq>>>,
}

impl Fir {
    /// The index of the tap at delay zero (CH-13).
    pub fn center(&self) -> usize {
        self.center
    }

    /// The taps of `rate_key` at `frequency_hz`; `None` (and `Outside`) for a rate the table lacks.
    pub(crate) fn taps(&self, rate_key: u64, frequency_hz: f64) -> (Option<Vec<Iq>>, Class) {
        let Some(curve) = self.rates.get(&rate_key) else { return (None, Class::Outside) };
        let (taps, class) = curve.at(self.lookup, frequency_hz, |a, b, t| a.iter().zip(b).map(|(a, b)| mix_iq(*a, *b, t)).collect());
        (Some(taps), class)
    }

    /// Convolves a whole burst in place, `y[n] = sum_i h[i] x[n + center - i]`: outside a finite burst `x` is zero and the output keeps the input's length; with `repeat` the index is taken modulo it, the exact periodic
    /// steady state. A rate the table lacks leaves the samples as they are (CH-13).
    pub fn apply(&self, rate_key: u64, frequency_hz: f64, repeat: bool, samples: &mut [Iq]) {
        let (Some(taps), _) = self.taps(rate_key, frequency_hz) else { return };
        let x = samples.to_vec();
        let (length, center) = (x.len() as i64, self.center as i64);
        for (n, y) in samples.iter_mut().enumerate() {
            *y = taps
                .iter()
                .enumerate()
                .filter_map(|(i, h)| {
                    let m = n as i64 + center - i as i64;
                    let m = if repeat { m.rem_euclid(length) } else { m };
                    (0..length).contains(&m).then(|| *h * x[m as usize])
                })
                .sum();
        }
    }
}

/// One built-in stage's parameters, read and checked (CH-13).
#[derive(Clone, PartialEq, Debug)]
pub enum BuiltIn {
    /// `gain_table`.
    GainTable(GainTable),
    /// `iq_imbalance`.
    IqImbalance(IqImbalance),
    /// `dc_offset`, on transmit only.
    DcOffset(DcOffset),
    /// `pa_table`, on transmit only.
    PaTable(PaTable),
    /// `fir`.
    Fir(Fir),
    /// `dc_notch`, on receive only.
    DcNotch,
}

impl BuiltIn {
    /// The model id (CH-13).
    pub fn id(&self) -> &'static str {
        match self {
            BuiltIn::GainTable(_) => "gain_table",
            BuiltIn::IqImbalance(_) => "iq_imbalance",
            BuiltIn::DcOffset(_) => "dc_offset",
            BuiltIn::PaTable(_) => "pa_table",
            BuiltIn::Fir(_) => "fir",
            BuiltIn::DcNotch => "dc_notch",
        }
    }

    /// How a stream of `rate_key` Hz on a channel at `frequency_hz` and `gain_db` sits in the table; `dc_notch` has none and is `Exact` (CH-13, MR-44).
    pub fn class(&self, rate_key: u64, frequency_hz: f64, gain_db: f64) -> Class {
        match self {
            BuiltIn::GainTable(table) => lookup(table, frequency_hz, gain_db).1,
            BuiltIn::IqImbalance(table) => table.at(frequency_hz).1,
            BuiltIn::DcOffset(table) => table.at(frequency_hz).1,
            BuiltIn::PaTable(table) => table.corners(frequency_hz, gain_db).1,
            BuiltIn::Fir(table) => table.taps(rate_key, frequency_hz).1,
            BuiltIn::DcNotch => Class::Exact,
        }
    }
}

/// One stage entry of a channel: a built-in or a server-registered stage (CH-13).
#[derive(Clone, PartialEq, Debug)]
pub enum StageSpec {
    /// A built-in stage (CH-13).
    BuiltIn {
        /// The parsed parameters (CH-13).
        stage: BuiltIn,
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
        let closed = |model: &str, mut properties: JsonValue, required: &[&str]| {
            properties["model"] = serde_json::json!({"const": model, "type": "string"});
            properties["source"] = serde_json::json!({"type": "string"});
            serde_json::json!({"additionalProperties": false, "description": format!("The built-in {model} stage (CH-13)."), "properties": properties, "required": required, "type": "object"})
        };
        let table = |model: &str, fields: JsonValue, extra: JsonValue| {
            let point = serde_json::json!({"additionalProperties": false, "required": fields.as_object().map(|fields| fields.keys().collect::<Vec<_>>()), "properties": fields, "type": "object"});
            let mut properties = extra;
            properties["lookup"] = serde_json::json!(lookup);
            properties["points"] = serde_json::json!({"type": "array", "items": point, "minItems": 1});
            closed(model, properties, &["model", "lookup", "points"])
        };
        let number = serde_json::json!({"type": "number"});
        let db = serde_json::json!({"type": "number", "minimum": -400.0, "maximum": 400.0});
        let tuple = |items: Vec<&JsonValue>| serde_json::json!({"type": "array", "prefixItems": items, "minItems": items.len(), "maxItems": items.len()});
        let unit = serde_json::json!({"type": "number", "minimum": -1.0, "maximum": 1.0});
        let iq_imbalance = table("iq_imbalance", serde_json::json!({"frequency_hz": number, "amplitude_db": db, "phase_deg": number}), serde_json::json!({}));
        let dc_offset = table("dc_offset", serde_json::json!({"frequency_hz": number, "offset": tuple(vec![&unit, &unit])}), serde_json::json!({}));
        let rows = serde_json::json!({"type": "array", "items": tuple(vec![&db, &db, &number]), "minItems": 2});
        let pa_table = table("pa_table", serde_json::json!({"frequency_hz": number, "gain_db": db, "rows": rows}), serde_json::json!({}));
        let taps = serde_json::json!({"type": "array", "items": tuple(vec![&number, &number]), "minItems": 1, "maxItems": MAX_TAPS});
        let rate = serde_json::json!({"type": "number", "minimum": 0.5, "maximum": 1e12});
        let fir = table("fir", serde_json::json!({"rate_hz": rate, "frequency_hz": number, "taps": taps}), serde_json::json!({"center": {"type": "integer", "minimum": 0, "maximum": MAX_TAPS - 1}}));
        let dc_notch = closed("dc_notch", serde_json::json!({}), &["model"]);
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
                iq_imbalance,
                dc_offset,
                pa_table,
                fir,
                dc_notch,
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
            "stages" => channel.stages = parse_stages(&format!("{path}.stages"), field, table, Direction::Tx)?,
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
            "stages" => channel.stages = parse_stages(&format!("{path}.stages"), field, table, Direction::Rx)?,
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

fn parse_stages(path: &str, value: &JsonValue, table: &[StageImpl], direction: Direction) -> Result<Vec<StageSpec>, String> {
    let Some(items) = value.as_array() else {
        return Err(format!("CH-13: {path}: must be an array"));
    };
    items.iter().enumerate().map(|(index, item)| parse_stage(&format!("{path}[{index}]"), item, table, direction)).collect()
}

fn parse_stage(path: &str, value: &JsonValue, table: &[StageImpl], direction: Direction) -> Result<StageSpec, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    let Some(model_value) = object.get("model") else {
        return Err(format!("CH-13: {path}: model is required"));
    };
    let Some(model) = model_value.as_str() else {
        return Err(format!("CH-13: {path}: model must be a string"));
    };
    if matches!(model, "gain_table" | "iq_imbalance" | "dc_offset" | "pa_table" | "fir" | "dc_notch") {
        let stage = parse_built_in(path, model, value, direction)?;
        return Ok(StageSpec::BuiltIn { stage, value: value.clone() });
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

/// The one reader of a built-in's object, for the document and for its `make`; `model` is one of the six ids.
pub(crate) fn parse_built_in(path: &str, model: &str, value: &JsonValue, direction: Direction) -> Result<BuiltIn, String> {
    match (model, direction) {
        ("dc_notch", Direction::Tx) => return Err(format!("CH-13: {path}: model {model} is a receive stage; put it in a channel of rx")),
        ("dc_offset" | "pa_table", Direction::Rx) => return Err(format!("CH-13: {path}: model {model} is a transmit stage; put it in a channel of tx")),
        _ => {}
    }
    match model {
        "gain_table" => parse_gain_table(path, value).map(BuiltIn::GainTable),
        "iq_imbalance" => parse_iq_imbalance(path, value).map(BuiltIn::IqImbalance),
        "dc_offset" => parse_dc_offset(path, value).map(BuiltIn::DcOffset),
        "pa_table" => parse_pa_table(path, value).map(BuiltIn::PaTable),
        "fir" => parse_fir(path, value, direction).map(BuiltIn::Fir),
        _ => parse_dc_notch(path, value).map(|()| BuiltIn::DcNotch),
    }
}

fn parse_source(path: &str, value: &JsonValue) -> Result<String, String> {
    value.as_str().map(str::to_owned).ok_or_else(|| format!("CH-13: {path}.source: must be a string"))
}

/// What every built-in table has: `lookup`, `source`, `points` and, for `fir`, `center`.
struct Table<P> {
    lookup: Lookup,
    source: Option<String>,
    center: Option<i64>,
    points: Vec<P>,
}

fn parse_table<P>(path: &str, value: &JsonValue, fields: &[&str], point: fn(&str, &JsonValue) -> Result<P, String>) -> Result<Table<P>, String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    let mut lookup = None;
    let mut source = None;
    let mut center = None;
    let mut points = None;
    for (key, field) in object {
        match key.as_str() {
            "model" => {}
            "lookup" => lookup = Some(parse_lookup(path, field)?),
            "source" => source = Some(parse_source(path, field)?),
            "center" if fields.contains(&"center") => center = Some(field.as_i64().ok_or_else(|| format!("CH-13: {path}.center: must be an integer"))?),
            "points" => {
                let Some(items) = field.as_array() else {
                    return Err(format!("CH-13: {path}.points: must be an array"));
                };
                if items.is_empty() {
                    return Err(format!("CH-13: {path}.points: must not be empty"));
                }
                let mut parsed = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    parsed.push(point(&format!("{path}.points[{index}]"), item)?);
                }
                points = Some(parsed);
            }
            _ => return Err(unknown_field(path, key, fields)),
        }
    }
    let lookup = lookup.ok_or_else(|| format!("CH-13: {path}: lookup is required (\"nearest\" or \"linear\")"))?;
    let points = points.ok_or_else(|| format!("CH-13: {path}: points is required"))?;
    Ok(Table { lookup, source, center, points })
}

fn parse_gain_table(path: &str, value: &JsonValue) -> Result<GainTable, String> {
    let table = parse_table(path, value, GAIN_TABLE_FIELDS, parse_gain_point)?;
    // One validation path: `GainTable::new`; its text is put under this stage's path.
    GainTable::new(table.lookup, table.source, table.points).map_err(|text| if text.starts_with("points[") { format!("CH-13: {path}.{text}") } else { format!("CH-13: {path}.points: {text}") })
}

/// The values of a closed point object whose every field is required, in the order of `fields`.
fn point_fields<'v, const N: usize>(path: &str, value: &'v JsonValue, fields: [&str; N]) -> Result<[&'v JsonValue; N], String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    if let Some(key) = object.keys().find(|key| !fields.contains(&key.as_str())) {
        return Err(unknown_field(path, key, &fields));
    }
    let mut values = [value; N];
    for (slot, field) in values.iter_mut().zip(fields) {
        *slot = object.get(field).ok_or_else(|| format!("CH-13: {path}: {field} is required"))?;
    }
    Ok(values)
}

fn refuse_duplicate(path: &str, keys: &[(f64, f64)], axes: &str) -> Result<(), String> {
    match first_duplicate(keys) {
        Some(index) => Err(format!("CH-13: {path}.points[{index}]: duplicates an earlier point (same rounded {axes})")),
        None => Ok(()),
    }
}

/// A table whose only axis is the frequency.
fn curve<V: Clone>(path: &str, points: Vec<(f64, V)>) -> Result<Curve<V>, String> {
    refuse_duplicate(path, &points.iter().map(|point| (point.0, 0.0)).collect::<Vec<_>>(), "frequency_hz")?;
    Ok(Curve::new(points))
}

fn parse_frequency(path: &str, value: &JsonValue) -> Result<f64, String> {
    Ok(key(parse_number(path, "frequency_hz", value)?.round()))
}

fn parse_numbers<const N: usize>(path: &str, value: &JsonValue, shape: &str) -> Result<[f64; N], String> {
    let refused = || format!("CH-13: {path}: must be an array {shape} of {N} numbers");
    let items = value.as_array().filter(|items| items.len() == N).ok_or_else(refused)?;
    let mut numbers = [0.0; N];
    for (number, item) in numbers.iter_mut().zip(items) {
        *number = item.as_f64().ok_or_else(refused)?;
    }
    Ok(numbers)
}

fn in_range(path: &str, x: f64, least: i32, most: i32) -> Result<(), String> {
    if (f64::from(least)..=f64::from(most)).contains(&x) { Ok(()) } else { Err(format!("CH-13: {path}: {x} is not in {least} ..= {most}")) }
}

fn parse_iq_point(path: &str, value: &JsonValue) -> Result<(f64, (f64, f64)), String> {
    let [frequency, amplitude, phase] = point_fields(path, value, ["frequency_hz", "amplitude_db", "phase_deg"])?;
    Ok((parse_frequency(path, frequency)?, (parse_db(path, "amplitude_db", amplitude)?, parse_number(path, "phase_deg", phase)?)))
}

fn parse_iq_imbalance(path: &str, value: &JsonValue) -> Result<IqImbalance, String> {
    let table = parse_table(path, value, GAIN_TABLE_FIELDS, parse_iq_point)?;
    Ok(IqImbalance { lookup: table.lookup, curve: curve(path, table.points)? })
}

fn parse_dc_point(path: &str, value: &JsonValue) -> Result<(f64, Iq), String> {
    let [frequency, offset] = point_fields(path, value, ["frequency_hz", "offset"])?;
    let frequency = parse_frequency(path, frequency)?;
    let parts: [f64; 2] = parse_numbers(&format!("{path}.offset"), offset, "[re, im]")?;
    for (index, part) in parts.into_iter().enumerate() {
        in_range(&format!("{path}.offset[{index}]"), part, -1, 1)?;
    }
    Ok((frequency, Iq { re: parts[0], im: parts[1] }))
}

fn parse_dc_offset(path: &str, value: &JsonValue) -> Result<DcOffset, String> {
    let table = parse_table(path, value, GAIN_TABLE_FIELDS, parse_dc_point)?;
    Ok(DcOffset { lookup: table.lookup, curve: curve(path, table.points)? })
}

fn parse_pa_point(path: &str, value: &JsonValue) -> Result<PaPoint, String> {
    let [frequency, gain, rows] = point_fields(path, value, ["frequency_hz", "gain_db", "rows"])?;
    let frequency_hz = parse_frequency(path, frequency)?;
    let gain_db = key(parse_db(path, "gain_db", gain)?);
    let items = rows.as_array().filter(|items| items.len() >= 2).ok_or_else(|| format!("CH-13: {path}.rows: must be an array of 2 or more [in_dbfs, gain_db, phase_deg]"))?;
    let mut rows: Vec<[f64; 3]> = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let row_path = format!("{path}.rows[{index}]");
        let row: [f64; 3] = parse_numbers(&row_path, item, "[in_dbfs, gain_db, phase_deg]")?;
        for (column, db) in row.iter().enumerate().take(2) {
            in_range(&format!("{row_path}[{column}]"), *db, -400, 400)?;
        }
        if rows.last().is_some_and(|before| row[0] <= before[0]) {
            return Err(format!("CH-13: {row_path}: in_dbfs must be above the row before"));
        }
        rows.push([row[0], row[1], fold_deg(row[2])]);
    }
    Ok(PaPoint { frequency_hz, gain_db, rows })
}

fn parse_pa_table(path: &str, value: &JsonValue) -> Result<PaTable, String> {
    let table = parse_table(path, value, GAIN_TABLE_FIELDS, parse_pa_point)?;
    let points = table.points;
    let keys: Vec<(f64, f64)> = points.iter().map(|point| (point.frequency_hz, point.gain_db)).collect();
    refuse_duplicate(path, &keys, "frequency_hz and gain_db")?;
    let (frequencies, gains) = axes_of(&keys);
    if points.len() != frequencies.len() * gains.len() {
        return Err(format!("CH-13: {path}.points: points are not a rectangular grid over frequency_hz and gain_db"));
    }
    let grid = grid_of(&keys, &frequencies, &gains);
    Ok(PaTable { lookup: table.lookup, points, frequencies, gains, grid })
}

/// (rounded rate, rounded frequency, taps).
fn parse_fir_point(path: &str, value: &JsonValue) -> Result<(u64, f64, Vec<Iq>), String> {
    let [rate, frequency, taps] = point_fields(path, value, ["rate_hz", "frequency_hz", "taps"])?;
    let rate_hz = parse_number(path, "rate_hz", rate)?;
    if !(0.5..=1e12).contains(&rate_hz) {
        return Err(format!("CH-13: {path}.rate_hz: {rate_hz} is not in 0.5 ..= 1e12"));
    }
    let frequency_hz = parse_frequency(path, frequency)?;
    let items = taps.as_array().filter(|items| (1..=MAX_TAPS).contains(&items.len())).ok_or_else(|| format!("CH-13: {path}.taps: must be an array of 1 ..= 1024 [re, im]"))?;
    let mut parsed = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let [re, im]: [f64; 2] = parse_numbers(&format!("{path}.taps[{index}]"), item, "[re, im]")?;
        parsed.push(Iq { re, im });
    }
    Ok((rate_hz.round() as u64, frequency_hz, parsed))
}

fn parse_fir(path: &str, value: &JsonValue, direction: Direction) -> Result<Fir, String> {
    let table = parse_table(path, value, FIR_FIELDS, parse_fir_point)?;
    refuse_duplicate(path, &table.points.iter().map(|point| (point.0 as f64, point.1)).collect::<Vec<_>>(), "rate_hz and frequency_hz")?;
    let mut counts = BTreeMap::new();
    for (index, (rate, _, taps)) in table.points.iter().enumerate() {
        let count = *counts.entry(*rate).or_insert(taps.len());
        if count != taps.len() {
            return Err(format!("CH-13: {path}.points[{index}]: has {} taps, and an earlier point of rate_hz {rate} has {count}", taps.len()));
        }
    }
    let center = table.center.unwrap_or(0);
    if direction == Direction::Rx && center != 0 {
        return Err(format!("CH-13: {path}.center: a receive fir is causal: center must be 0"));
    }
    let least = counts.values().copied().min().unwrap_or(0);
    let center =
        usize::try_from(center).ok().filter(|center| *center < least).ok_or_else(|| format!("CH-13: {path}.center: {center} is not in 0 ..= {} (below the tap count of every point)", least - 1))?;
    let mut by_rate: BTreeMap<u64, Vec<(f64, Vec<Iq>)>> = BTreeMap::new();
    for (rate, frequency, taps) in table.points {
        by_rate.entry(rate).or_default().push((frequency, taps));
    }
    Ok(Fir { lookup: table.lookup, center, rates: by_rate.into_iter().map(|(rate, points)| (rate, Curve::new(points))).collect() })
}

fn parse_dc_notch(path: &str, value: &JsonValue) -> Result<(), String> {
    let Some(object) = value.as_object() else {
        return Err(format!("CH-13: {path}: must be an object"));
    };
    for (key, field) in object {
        match key.as_str() {
            "model" => {}
            "source" => {
                parse_source(path, field)?;
            }
            _ => return Err(unknown_field(path, key, DC_NOTCH_FIELDS)),
        }
    }
    Ok(())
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

/// The index of the first point that repeats an earlier one's pair of keys, in O(N log N).
fn first_duplicate(keys: &[(f64, f64)]) -> Option<usize> {
    let mut keyed: Vec<(f64, f64, usize)> = keys.iter().enumerate().map(|(index, keys)| (keys.0, keys.1, index)).collect();
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
    keyed.windows(2).filter(|pair| pair[0].0 == pair[1].0 && pair[0].1 == pair[1].1).map(|pair| pair[1].2).min()
}

fn axes_of(keys: &[(f64, f64)]) -> (Vec<f64>, Vec<f64>) {
    let sorted = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        values.dedup();
        values
    };
    (sorted(keys.iter().map(|keys| keys.0).collect()), sorted(keys.iter().map(|keys| keys.1).collect()))
}

/// For each pair of a rectangular grid's axis values (first-axis-major), the index of its point.
fn grid_of(keys: &[(f64, f64)], first: &[f64], second: &[f64]) -> Vec<usize> {
    let mut grid = vec![0; keys.len()];
    for (index, keys) in keys.iter().enumerate() {
        let f = first.partition_point(|value| *value < keys.0);
        let g = second.partition_point(|value| *value < keys.1);
        grid[f * second.len() + g] = index;
    }
    grid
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
    let difference = v1 - v0;
    if difference.is_finite() { v0 + t * difference } else { (1.0 - t) * v0 + t * v1 }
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
