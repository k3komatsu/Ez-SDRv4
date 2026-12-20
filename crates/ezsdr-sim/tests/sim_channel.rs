use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ezsdr_kernel::binding::{AdmissionCheck, CheckStage};
use ezsdr_kernel::id::RunId;
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::time::Rational;
use ezsdr_sim::SimRng;
use ezsdr_sim::channel::{self, ChannelCheck, ChannelSpec, Coupling, Floor, Joined, Medium, Radiated, RootInstant, RxGrid, Transmitter, TxGrid};
use ezsdr_sim::frontend::{Air, FrontEnd, FrontEndContext, Rf, Tone};
use ezsdr_sim::stage::{self, Iq, Make, StageImpl};
use serde_json::{Value as JsonValue, json};

fn env(value: JsonValue) -> BTreeMap<Namespace, JsonValue> {
    BTreeMap::from([(Namespace::parse("sim.channel").unwrap(), value)])
}

fn id(name: &str) -> Ident {
    Ident::parse(name).unwrap()
}

fn coupling(tx: &str, tx_channel: u16, rx: &str, rx_channel: u16, gain_db: f64, delay_ns: u64) -> Coupling {
    Coupling { tx: id(tx), tx_channel, rx: id(rx), rx_channel, gain_db, delay_ns, phase_deg: 0.0 }
}

fn rx_grid() -> RxGrid {
    RxGrid { period: Rational::new(1_000, 1).unwrap(), delay_samples: 0 }
}

fn unit_tx_grid() -> TxGrid {
    TxGrid { origin: RootInstant::tick(0), period: Rational::new(1, 1).unwrap(), delay_samples: 0 }
}

/// A transmitter whose channel `c` radiates `(t + c, −t)` at integer root tick `t` held
/// until the next tick, on 1 GHz, from tick 0 on; it records every instant it is asked.
struct Ramp {
    frequency_hz: f64,
    asked: Mutex<Vec<(u16, i128, i128)>>,
}

impl Ramp {
    fn new(frequency_hz: f64) -> Arc<Ramp> {
        Arc::new(Ramp { frequency_hz, asked: Mutex::new(Vec::new()) })
    }
}

impl Transmitter for Ramp {
    fn radiated(&self, channel: u16, at: RootInstant, back: u32) -> Option<Radiated> {
        self.asked.lock().unwrap().push((channel, at.num, at.den));
        let tick = at.sample_at_or_before(0, Rational::new(1, 1).unwrap()).checked_sub(i64::from(back))?;
        (tick >= 0).then(|| Radiated { re: tick as f64 + f64::from(channel), im: -(tick as f64), frequency_hz: self.frequency_hz })
    }

    fn grid(&self, _channel: u16) -> Option<TxGrid> {
        Some(unit_tx_grid())
    }
}

struct Silent;

impl Transmitter for Silent {
    fn radiated(&self, _channel: u16, _at: RootInstant, _back: u32) -> Option<Radiated> {
        None
    }

    fn grid(&self, _channel: u16) -> Option<TxGrid> {
        None
    }
}

/// A transmitter whose channel `c` radiates the fixed `(re, im)` of that channel on
/// 1 GHz, so a test can choose the magnitudes a sum adds up.
struct Fixed(Vec<(f64, f64)>);

impl Transmitter for Fixed {
    fn radiated(&self, channel: u16, _at: RootInstant, _back: u32) -> Option<Radiated> {
        let (re, im) = self.0.get(usize::from(channel)).copied()?;
        Some(Radiated { re, im, frequency_hz: 1.0e9 })
    }

    fn grid(&self, _channel: u16) -> Option<TxGrid> {
        Some(unit_tx_grid())
    }
}

/// A transmitter whose channel `c` has its own grid and frequency and radiates at point `m`
/// the exact value `(1 + m mod 7, −0.5 − m mod 5)`; it records every `radiated` call as
/// `(channel, m)` (R1, CH-4).
struct Lattice {
    channels: Vec<(Option<TxGrid>, f64)>,
    asked: Mutex<Vec<(u16, i128)>>,
}

impl Lattice {
    fn new(channels: Vec<(Option<TxGrid>, f64)>) -> Arc<Lattice> {
        Arc::new(Lattice { channels, asked: Mutex::new(Vec::new()) })
    }

    fn asked(&self) -> Vec<(u16, i128)> {
        self.asked.lock().unwrap().clone()
    }
}

impl Transmitter for Lattice {
    fn radiated(&self, channel: u16, at: RootInstant, back: u32) -> Option<Radiated> {
        let (grid, frequency) = self.channels.get(usize::from(channel)).copied().expect("a channel");
        let Some(grid) = grid else {
            self.asked.lock().unwrap().push((channel, i128::MIN));
            return Some(Radiated { re: 1.0, im: 0.0, frequency_hz: frequency });
        };
        let numerator = (at.num * grid.origin.den - grid.origin.num * at.den) * i128::from(grid.period.den());
        let denominator = at.den * grid.origin.den * i128::from(grid.period.num());
        let m = numerator.div_euclid(denominator) - i128::from(back);
        if m < 0 {
            return None;
        }
        self.asked.lock().unwrap().push((channel, m));
        let (re, im) = lattice_value(m);
        Some(Radiated { re, im, frequency_hz: frequency })
    }

    fn grid(&self, channel: u16) -> Option<TxGrid> {
        self.channels.get(usize::from(channel)).and_then(|(grid, _)| *grid)
    }
}

fn lattice_value(m: i128) -> (f64, f64) {
    (1.0 + (m % 7) as f64, -0.5 - (m % 5) as f64)
}

fn magnitude(v: (f64, f64)) -> f64 {
    v.0.hypot(v.1)
}

fn rotate(v: (f64, f64), cycles: f64) -> (f64, f64) {
    let (sin, cos) = (std::f64::consts::TAU * cycles).sin_cos();
    (v.0 * cos - v.1 * sin, v.0 * sin + v.1 * cos)
}

fn next_up(x: f64) -> f64 {
    if x >= 0.0 { f64::from_bits(x.to_bits() + 1) } else { f64::from_bits(x.to_bits() - 1) }
}

fn next_down(x: f64) -> f64 {
    if x >= 0.0 { f64::from_bits(x.to_bits() - 1) } else { f64::from_bits(x.to_bits() + 1) }
}

/// Exact `x mod m` for a finite, integer-valued f64 `x`, by doubling the mantissa.
fn f64_mod(x: f64, m: i128) -> i128 {
    assert!(x.is_finite() && x.fract() == 0.0, "f64_mod takes an integer-valued finite f64, not {x}");
    let bits = x.to_bits();
    let negative = bits >> 63 != 0;
    let exponent = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & ((1u64 << 52) - 1);
    let (mantissa, shift) = if exponent == 0 { (fraction, 1 - 1023 - 52) } else { (fraction | (1u64 << 52), exponent - 1023 - 52) };
    let mut value = (mantissa as i128) % m;
    if shift >= 0 {
        for _ in 0..shift {
            value = (value * 2) % m;
        }
    } else {
        // an integer-valued f64 has no set bit below 2^0, so the shift drops only zeros
        value = i128::from(mantissa.checked_shr((-shift) as u32).unwrap_or(0)) % m;
    }
    if negative { -value } else { value }
}

fn run() -> RunId {
    RunId::from_string("ch-run".to_owned())
}

#[test]
fn ch_01_reader() {
    assert_eq!(channel::read(&BTreeMap::new()).unwrap(), None);
    assert_eq!(channel::read(&env(json!({}))).unwrap(), Some(ChannelSpec::default()));
    let spec = channel::read(&env(json!({
        "couplings": [
            { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 1, "gain_db": -6.0, "delay_ns": 1000 },
            { "tx": "b", "tx_channel": 1, "rx": "b", "rx_channel": 0, "gain_db": -40 }
        ],
        "noise_dbfs": { "b": -60.0 }
    })))
    .unwrap()
    .unwrap();
    assert_eq!(spec.couplings[0], coupling("a", 0, "b", 1, -6.0, 1000));
    assert_eq!(spec.couplings[1], coupling("b", 1, "b", 0, -40.0, 0));
    assert_eq!(spec.noise_dbfs[&id("b")], -60.0);
    assert!(channel::read(&env(json!({ "couplings": [], "noise_dbfs": {} }))).unwrap().is_some());
    for bad in [
        json!([]),
        json!({ "couplings": [], "extra": 1 }),
        json!({ "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0 }] }),
        json!({ "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0, "spare": 1 }] }),
        json!({ "couplings": [{ "tx": "a", "tx_channel": -1, "rx": "b", "rx_channel": 0, "gain_db": 0 }] }),
        json!({ "couplings": [{ "tx": "a", "tx_channel": 70000, "rx": "b", "rx_channel": 0, "gain_db": 0 }] }),
        json!({ "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0, "delay_ns": -1 }] }),
        json!({ "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0, "delay_ns": (1u64 << 62) + 1 }] }),
        json!({ "couplings": [{ "tx": "A b", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0 }] }),
        json!({ "noise_dbfs": { "b": "loud" } }),
        json!({ "couplings": [["a", 0, "b", 0, 0.0, 0]] }),
        json!({ "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 400.5 }] }),
        json!({ "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": -400.5 }] }),
        json!({ "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0, "phase_deg": "x" }] }),
        json!({ "noise_dbfs": { "b": 100.5 } }),
        json!({ "noise_dbfs": { "b": -400.5 } }),
    ] {
        let result = channel::read(&env(bad.clone()));
        assert!(result.is_err(), "{bad} must be refused");
        assert!(result.unwrap_err().starts_with("CH-1: "));
    }
    let edge = channel::read(&env(json!({
        "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0, "delay_ns": 1u64 << 62 }]
    })))
    .unwrap()
    .unwrap();
    assert_eq!(edge.couplings[0].delay_ns, 1u64 << 62);

    // CH-1: phase_deg defaults to 0, reads fractional values and the inclusive +-360 ends.
    assert_eq!(spec.couplings[0].phase_deg, 0.0);
    assert_eq!(spec.couplings[1].phase_deg, 0.0);
    let phases = channel::read(&env(json!({
        "couplings": [
            { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0, "phase_deg": 12.5 },
            { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0, "phase_deg": 360 },
            { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0, "phase_deg": -360 }
        ]
    })))
    .unwrap()
    .unwrap();
    assert_eq!(phases.couplings[0].phase_deg, 12.5);
    assert_eq!(phases.couplings[1].phase_deg, 360.0);
    assert_eq!(phases.couplings[2].phase_deg, -360.0);
    let above = channel::read(&env(json!({
        "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0, "phase_deg": 360.00000000000006 }]
    })))
    .unwrap_err();
    assert_eq!(above, "CH-1: sim.channel.couplings[0].phase_deg: 360.00000000000006 is not in -360 ..= 360");
    let below = channel::read(&env(json!({
        "couplings": [
            { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0 },
            { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0, "phase_deg": -400 }
        ]
    })))
    .unwrap_err();
    assert_eq!(below, "CH-1: sim.channel.couplings[1].phase_deg: -400 is not in -360 ..= 360");
}

#[test]
fn ch_02_check() {
    let effective = BTreeMap::from([(id("a"), BTreeMap::<Key, Value>::new()), (id("b"), BTreeMap::<Key, Value>::new())]);
    let empty = BTreeMap::new();
    let valid = json!({
        "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0 }],
        "noise_dbfs": { "b": -50 }
    });
    assert!(ChannelCheck.check(&valid, &effective, &empty, CheckStage::Validate).is_empty());
    assert_eq!(ChannelCheck.stages(), &[CheckStage::Validate]);
    assert_eq!(ChannelCheck.section(), &Namespace::parse("sim.channel").unwrap());

    let unknown = json!({
        "couplings": [
            { "tx": "x", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0 },
            { "tx": "a", "tx_channel": 0, "rx": "y", "rx_channel": 0, "gain_db": 0 },
            { "tx": "x", "tx_channel": 1, "rx": "y", "rx_channel": 1, "gain_db": 0 }
        ],
        "noise_dbfs": { "z": -50 }
    });
    let violations = ChannelCheck.check(&unknown, &effective, &empty, CheckStage::Validate);
    let reasons: Vec<&str> = violations.iter().map(|v| v.reason.as_str()).collect();
    assert_eq!(reasons, ["CH-2: x names no fragment of this Run", "CH-2: y names no fragment of this Run", "CH-2: z names no fragment of this Run",]);
    assert!(violations.iter().all(|v| v.check == Namespace::parse("sim.channel").unwrap() && v.key.is_none()));

    let malformed = ChannelCheck.check(&json!({ "couplings": 3 }), &effective, &empty, CheckStage::Validate);
    assert_eq!(malformed.len(), 1);
    assert!(malformed[0].reason.starts_with("CH-2: CH-1: "));

    let bad_phase = json!({
        "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0, "phase_deg": 400 }]
    });
    let violations = ChannelCheck.check(&bad_phase, &effective, &empty, CheckStage::Validate);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].reason, "CH-2: CH-1: sim.channel.couplings[0].phase_deg: 400 is not in -360 ..= 360");

    // CH-2: the violations come in `Ident` order, not in the document's order. Here
    // the document names `z` before `y`, so document order and `Ident` order differ.
    let unordered = json!({
        "couplings": [
            { "tx": "z", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0 },
            { "tx": "a", "tx_channel": 0, "rx": "y", "rx_channel": 0, "gain_db": 0 }
        ]
    });
    let unordered_violations = ChannelCheck.check(&unordered, &effective, &empty, CheckStage::Validate);
    let unordered_reasons: Vec<&str> = unordered_violations.iter().map(|v| v.reason.as_str()).collect();
    assert_eq!(unordered_reasons, ["CH-2: y names no fragment of this Run", "CH-2: z names no fragment of this Run"]);
}

fn committed_channel_schema() -> JsonValue {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/sim/channel.v1.json");
    let text = std::fs::read_to_string(&path).expect("schemas/sim/channel.v1.json is readable");
    serde_json::from_str(&text).expect("the committed channel schema is JSON")
}

#[test]
fn ch_01_schema_pins_the_phase_range() {
    let schema = committed_channel_schema();
    let phase = &schema["$defs"]["Coupling"]["properties"]["phase_deg"];
    assert_eq!(phase["minimum"].as_f64(), Some(-360.0), "phase_deg minimum");
    assert_eq!(phase["maximum"].as_f64(), Some(360.0), "phase_deg maximum");
    assert_eq!(phase["default"].as_f64(), Some(0.0), "phase_deg default");
}

#[test]
fn ch_03_root_instants_are_exact() {
    let third = Rational::new(1_000, 3).unwrap();
    let k7 = RootInstant::of_sample(10, third, 7);
    assert_eq!((k7.num, k7.den), (10 * 3 + 7_000, 3));
    assert_eq!(k7.sample_at_or_before(10, third), 7);
    assert_eq!(k7.minus_ticks(1).sample_at_or_before(10, third), 6);
    assert_eq!(RootInstant::tick(9).sample_at_or_before(10, third), -1);
    assert_eq!(RootInstant::tick(10).sample_at_or_before(10, third), 0);
    assert_eq!(RootInstant::tick(343).sample_at_or_before(10, third), 0);
    assert_eq!(RootInstant::tick(344).sample_at_or_before(10, third), 1);
    assert!(k7.is_at_or_after(2343));
    assert!(!k7.is_at_or_after(2344));
    assert!(RootInstant::tick(5).is_at_or_after(5));
}

#[test]
fn ch_03_a_sample_at_or_before_saturates_with_the_sign_of_the_instant() {
    // CH-3: the quotient does not fit an i64, so it saturates to i64::MIN or i64::MAX
    // according to the sign of the instant, not to i64::MAX either way.
    let unit = Rational::new(1, 1).unwrap();
    let over = RootInstant { num: i128::from(i64::MAX) + 1, den: 1 };
    let under = RootInstant { num: i128::from(i64::MIN) - 1, den: 1 };
    assert_eq!(over.sample_at_or_before(0, unit), i64::MAX);
    assert_eq!(under.sample_at_or_before(0, unit), i64::MIN);
    // One tick inside the range the quotient is exact, which is what shows the
    // saturation is a fallback and not a clamp: a mutation that always answered
    // i64::MAX would return i64::MAX here instead.
    assert_eq!(RootInstant { num: i128::from(i64::MAX) - 1, den: 1 }.sample_at_or_before(0, unit), i64::MAX - 1);
    assert_eq!(RootInstant { num: i128::from(i64::MIN) + 1, den: 1 }.sample_at_or_before(0, unit), i64::MIN + 1);
}

#[test]
fn ch_04_the_field_sums_paths_with_gain_delay_and_the_frequency_gate() {
    let spec = ChannelSpec {
        couplings: vec![coupling("a", 0, "b", 0, -20.0, 100), coupling("a", 1, "b", 0, 0.0, 0), coupling("c", 0, "b", 0, 0.0, 0), coupling("a", 0, "b", 1, 6.0, 0), coupling("d", 0, "b", 0, 0.0, 0)],
        noise_dbfs: BTreeMap::new(),
    };
    let medium = Medium::new();
    let a = Ramp::new(1.0e9);
    let c = Ramp::new(2.0e9);
    // the next f64 above 1 GHz: the transmitter's band overlaps the receiver's 1 MS/s band
    let d = Ramp::new(f64::from_bits(1.0e9_f64.to_bits() + 1));
    medium.join(&run(), &id("a"), &spec, 0, 1_000_000_000, a.clone()).unwrap();
    medium.join(&run(), &id("b"), &spec, 0, 1_000_000_000, Arc::new(Silent)).unwrap();
    medium.join(&run(), &id("c"), &spec, 0, 1_000_000_000, c.clone()).unwrap();
    medium.join(&run(), &id("d"), &spec, 0, 1_000_000_000, d.clone()).unwrap();

    let receive = RxGrid { period: Rational::new(1_000, 1).unwrap(), delay_samples: 0 };
    let (re, im) = medium.field(&id("b"), 0, 1.0e9, receive, RootInstant::tick(1_000)).unwrap();
    let expected_re = 90.0 + 1_001.0 + 1_000.0;
    let expected_im = -90.0 - 1_000.0 - 1_000.0;
    assert!((re - expected_re).abs() < 1e-6, "{re} vs {expected_re}");
    assert!((im - expected_im).abs() < 1e-6, "{im} vs {expected_im}");
    assert!(c.asked.lock().unwrap().iter().any(|(ch, num, den)| *ch == 0 && *num == 1_000 && *den == 1));
    assert!(d.asked.lock().unwrap().iter().any(|(ch, num, den)| *ch == 0 && *num == 1_000 && *den == 1), "one f64 step off the receiver's frequency is asked, and heard");

    let (re1, im1) = medium.field(&id("b"), 1, 1.0e9, receive, RootInstant::tick(50)).unwrap();
    let six = 10f64.powf(6.0 / 20.0);
    assert_eq!((re1, im1), (six * 50.0, -six * 50.0), "f == f_r and no delay: bit for bit");

    let (re_tuned, im_tuned) = medium.field(&id("b"), 0, 2.0e9, receive, RootInstant::tick(1_000)).unwrap();
    assert_eq!((re_tuned, im_tuned), (1_000.0, -1_000.0), "tuned to 2 GHz only c is heard");

    let (before, before_im) = medium.field(&id("b"), 0, 1.0e9, receive, RootInstant::tick(50)).unwrap();
    assert!((before - (51.0 + 50.0)).abs() < 1e-6, "before: {before} vs {}", 51.0 + 50.0);
    assert!((before_im + 100.0).abs() < 1e-6, "before imaginary: {before_im}");
    assert_eq!(medium.field(&id("a"), 0, 1.0e9, receive, RootInstant::tick(5)).unwrap(), (0.0, 0.0));
}

#[test]
fn ch_04_a_delay_rounds_up_to_a_root_tick() {
    let spec = ChannelSpec { couplings: vec![coupling("a", 0, "a", 0, 0.0, 1)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    let a = Ramp::new(1.0e9);
    medium.join(&run(), &id("a"), &spec, 0, 250_000_000, a.clone()).unwrap();
    let _ = medium.field(&id("a"), 0, 1.0e9, rx_grid(), RootInstant::tick(10)).unwrap();
    assert_eq!(a.asked.lock().unwrap().as_slice(), &[(0, 9, 1)]);
}

#[test]
fn ch_04_b_two_couplings_with_the_same_ends_are_two_paths() {
    // CH-4: a two-tap channel costs nothing to allow, so both couplings count. A join
    // that keyed the paths by their ends, or skipped a duplicate, would read only one.
    let spec = ChannelSpec { couplings: vec![coupling("a", 0, "b", 0, -20.0, 100), coupling("a", 0, "b", 0, 0.0, 0)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    let a = Ramp::new(1.0e9);
    medium.join(&run(), &id("a"), &spec, 0, 1_000_000_000, a.clone()).unwrap();
    medium.join(&run(), &id("b"), &spec, 0, 1_000_000_000, Arc::new(Silent)).unwrap();

    let (re, im) = medium.field(&id("b"), 0, 1.0e9, rx_grid(), RootInstant::tick(1_000)).unwrap();
    let (expected_re, expected_im) = (0.1 * 900.0 + 1_000.0, 0.1 * -900.0 + -1_000.0);
    assert!((re - expected_re).abs() < 1e-9, "{re} vs {expected_re}");
    assert!((im - expected_im).abs() < 1e-9, "{im} vs {expected_im}");
}

#[test]
fn ch_04_c_the_field_sums_the_paths_in_document_order() {
    // CH-4: "The sum is taken in `f64`, in document order." That is not the same answer as
    // every other order. The couplings are written in the order tx channel 2, 0, 1, and
    // `Fixed` gives channel c the term TERMS[c] = [1e16, 1, −1e16], so:
    //   document order (2, 0, 1):  −1e16 + 1e16 + 1  =  1.0   (the large terms cancel first)
    //   sorted by ends  (0, 1, 2):   1e16 + 1 + −1e16  =  0.0   (the small term is absorbed)
    //   reverse         (1, 0, 2):   1 + 1e16 + −1e16  =  0.0
    // So the field is 1.0 exactly in document order and 0.0 in the other two, which kills a
    // join that iterated the paths in ends order or in reverse, and kills any reordering
    // that moves the small term behind a large one.
    let spec = ChannelSpec { couplings: vec![coupling("a", 2, "b", 0, 0.0, 0), coupling("a", 0, "b", 0, 0.0, 0), coupling("a", 1, "b", 0, 0.0, 0)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    let a = Fixed(vec![(1.0e16, 0.0), (1.0, 0.0), (-1.0e16, 0.0)]);
    medium.join(&run(), &id("a"), &spec, 0, 1_000_000_000, Arc::new(a)).unwrap();
    medium.join(&run(), &id("b"), &spec, 0, 1_000_000_000, Arc::new(Silent)).unwrap();

    let (re, im) = medium.field(&id("b"), 0, 1.0e9, rx_grid(), RootInstant::tick(0)).unwrap();
    assert_eq!((re, im), (1.0, 0.0), "document order: -1e16 + 1e16 + 1");
    // the two orders it must differ from, spelled out so a reader sees why 1.0 discriminates
    assert_eq!((1.0e16 + 1.0) + -1.0e16, 0.0, "ends order absorbs the small term");
    assert_eq!((1.0 + 1.0e16) + -1.0e16, 0.0, "reverse order absorbs the small term");
}

#[test]
fn ch_04_d_the_gate_is_the_overlap_of_the_two_bands() {
    let tx_grid = TxGrid { origin: RootInstant::tick(0), period: Rational::new(1_000, 1).unwrap(), delay_samples: 0 };
    let slow = RxGrid { period: Rational::new(1_000, 1).unwrap(), delay_samples: 0 };
    let fast = RxGrid { period: Rational::new(500, 1).unwrap(), delay_samples: 0 };
    let band = 1_500_000.0;
    let field_at = |f_r: f64, tx_frequency: f64, receive: RxGrid| -> ((f64, f64), Vec<(u16, i128)>) {
        let lattice = Lattice::new(vec![(Some(tx_grid), tx_frequency)]);
        let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 0)], noise_dbfs: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, 1_000_000_000, lattice.clone()).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, 1_000_000_000, Arc::new(Silent)).unwrap();
        let out = medium.field(&id("rx"), 0, f_r, receive, RootInstant::tick(1_000_000)).unwrap();
        (out, lattice.asked())
    };
    let v = lattice_value(1_000);
    let v_magnitude = magnitude(v);
    let f_r = 1.0e9_f64;
    let heard = |delta: f64, receive: RxGrid, what: &str| {
        let (out, asked) = field_at(f_r, f_r + delta, receive);
        let got = magnitude(out);
        assert!((got - v_magnitude).abs() <= 1e-12 * v_magnitude, "{what}: |out| {got} vs |v| {v_magnitude}");
        assert!(got > 0.0, "{what}: heard and non-zero");
        assert_eq!(asked, vec![(0, 1_000)], "{what}: asked at the point");
    };
    let silent = |delta: f64, receive: RxGrid, what: &str| {
        let (out, _) = field_at(f_r, f_r + delta, receive);
        assert_eq!(out, (0.0, 0.0), "{what}: silent");
    };
    // B = (1 MS/s + 2 MS/s) / 2 = 1.5 MHz for a 2 MS/s receiver.
    heard(1.4e6, fast, "delta +1.4 MHz, B 1.5 MHz");
    heard(-1.4e6, fast, "delta -1.4 MHz, B 1.5 MHz");
    for delta in [1.5e6, -1.5e6, 1.6e6] {
        silent(delta, fast, &format!("delta {delta:+} Hz at B 1.5 MHz"));
    }
    // A receiver at 1 MS/s has B = 1 MHz.
    heard(0.999e6, slow, "delta +0.999 MHz, B 1 MHz");
    silent(1.0e6, slow, "delta +1.0 MHz at B 1 MHz");
    // The edge in f64: one ULP inside is heard, the edge and one ULP outside are silent.
    for f_r in [1.0e9_f64, 1.01e11, -9.9e10] {
        let plus = f_r + band;
        let minus = f_r - band;
        for (frequency, what) in [(next_down(plus), "one ULP inside the upper edge"), (next_up(minus), "one ULP inside the lower edge")] {
            let (out, _) = field_at(f_r, frequency, fast);
            let got = magnitude(out);
            assert!((got - v_magnitude).abs() <= 1e-12 * v_magnitude, "f_r {f_r:e}: {what}: |out| {got} vs |v| {v_magnitude}");
            assert!(got > 0.0, "f_r {f_r:e}: {what}: heard and non-zero");
        }
        for (frequency, what) in [(plus, "the upper edge"), (next_up(plus), "one ULP above the upper edge"), (minus, "the lower edge"), (next_down(minus), "one ULP below the lower edge")] {
            let (out, _) = field_at(f_r, frequency, fast);
            assert_eq!(out, (0.0, 0.0), "f_r {f_r:e}: {what}: silent");
        }
    }
}

#[test]
fn ch_04_e_an_offset_rotates_at_the_point_instant() {
    let f_r = 1.0e9_f64;
    let delta = 250.0;
    let period = Rational::new(1_000, 1).unwrap();
    let field_at = |origin: RootInstant, a: RootInstant| -> ((f64, f64), Vec<(u16, i128)>) {
        let tx_grid = TxGrid { origin, period, delay_samples: 0 };
        let lattice = Lattice::new(vec![(Some(tx_grid), f_r + delta)]);
        let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 0)], noise_dbfs: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, 1_000_000_000, lattice.clone()).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, 1_000_000_000, Arc::new(Silent)).unwrap();
        let out = medium.field(&id("rx"), 0, f_r, RxGrid { period, delay_samples: 0 }, a).unwrap();
        (out, lattice.asked())
    };
    let near = |got: (f64, f64), want: (f64, f64), what: &str| {
        let tol = 1e-12 * magnitude(want);
        assert!((got.0 - want.0).abs() <= tol && (got.1 - want.1).abs() <= tol, "{what}: got {got:?}, want {want:?}");
    };
    let a = RootInstant::tick(1_000_500);
    // origin 0, a = 1 000 500: m = 1000, t_n = 10^6, ψ = 250·10^6 / 10^9 = 0.25 cycle = j.
    let (out, asked) = field_at(RootInstant::tick(0), a);
    near(out, rotate(lattice_value(1_000), 0.25), "origin 0, a = 1 000 500");
    assert_eq!(asked, vec![(0, 1_000)]);
    // origin 7/3, a = 1 000 500: ψ = 0.25 + 250·(7/3) / 10^9.
    let origin = RootInstant { num: 7, den: 3 };
    let (out, _) = field_at(origin, a);
    let psi = 250.0 * (7.0 / 3.0 + 1_000_000.0) / 1.0e9;
    near(out, rotate(lattice_value(1_000), psi), "origin 7/3, a = 1 000 500");
    // origin 7/3, a = 1 000 001: the point index is 999 (not 1000, which drops the origin).
    let a2 = RootInstant::tick(1_000_001);
    let m_with_origin = ((a2.num * origin.den - origin.num * a2.den) * i128::from(period.den())).div_euclid(a2.den * origin.den * i128::from(period.num()));
    let m_without_origin = a2.num.div_euclid(1_000);
    assert_eq!((m_with_origin, m_without_origin), (999, 1_000), "the origin moves the point index");
    let (out, asked) = field_at(origin, a2);
    assert_eq!(asked, vec![(0, 999)]);
    let psi = 250.0 * (7.0 / 3.0 + 999_000.0) / 1.0e9;
    assert!((psi - 0.249_750_583_f64).abs() < 2e-9, "ψ = {psi} ≈ 0.249 750 583");
    near(out, rotate(lattice_value(999), psi), "origin 7/3, a = 1 000 001");
}

#[test]
fn ch_04_f_a_delay_turns_the_carrier() {
    let r = 250_000_000u64;
    let f = 31.25e6_f64;
    let period = Rational::new(1, 1).unwrap();
    let lattice = Lattice::new(vec![(Some(TxGrid { origin: RootInstant::tick(0), period, delay_samples: 0 }), f)]);
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 6)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone()).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent)).unwrap();
    let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(100)).unwrap();
    let v = lattice_value(98);
    let want = rotate(v, 0.75);
    let tol = 1e-12 * magnitude(v);
    assert!((out.0 - want.0).abs() <= tol && (out.1 - want.1).abs() <= tol, "a delay of 6 ns at 250 MHz is 2 ticks and turns the carrier by −j: got {out:?}, want {want:?}");
    assert_eq!(lattice.asked(), vec![(0, 98)]);
}

#[test]
fn ch_04_g_long_times_and_long_delays_keep_their_phase() {
    let r = 1_000_000_000u64;
    // (i) f = 1e9 + 1e6 + 0.25, f_r = 1e9, period 100, origin 1, t_n = 10^15 + 1, ψ = 0.00100000025.
    let period = Rational::new(100, 1).unwrap();
    let f = 1.0e9 + 1.0e6 + 0.25;
    let lattice = Lattice::new(vec![(Some(TxGrid { origin: RootInstant::tick(1), period, delay_samples: 0 }), f)]);
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 0)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone()).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent)).unwrap();
    let a = RootInstant::tick(10i64.pow(15) + 51);
    let out = medium.field(&id("rx"), 0, 1.0e9, RxGrid { period, delay_samples: 0 }, a).unwrap();
    let psi_ref = {
        let num = 4_000_001i128 * 1_000_000_000_000_001i128;
        let den = 4 * i128::from(r);
        num.rem_euclid(den) as f64 / den as f64
    };
    assert!((psi_ref - 0.00100000025).abs() < 1e-12, "ψ_ref {psi_ref}");
    let v = lattice_value(10_000_000_000_000);
    let want = rotate(v, psi_ref);
    let tol = 1e-9 * magnitude(v);
    assert!((out.0 - want.0).abs() <= tol && (out.1 - want.1).abs() <= tol, "(i) long time: got {out:?}, want {want:?}");
    assert_eq!(lattice.asked(), vec![(0, 10_000_000_000_000)]);

    // (ii) f = f_r = 2.45e9 + 0.25, delay_ns = 2^40 (D_p = 2^40 ticks), period 1000, a = 2^40 + 5000, ψ = 0.922093056.
    let f = 2.45e9 + 0.25;
    let period = Rational::new(1_000, 1).unwrap();
    let lattice = Lattice::new(vec![(Some(TxGrid { origin: RootInstant::tick(0), period, delay_samples: 0 }), f)]);
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 1u64 << 40)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone()).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent)).unwrap();
    let a = RootInstant::tick((1i64 << 40) + 5_000);
    let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, a).unwrap();
    let psi_ref = {
        let num = -9_800_000_001i128 * (1i128 << 40);
        let den = 4 * i128::from(r);
        num.rem_euclid(den) as f64 / den as f64
    };
    assert!((psi_ref - 0.922093056).abs() < 1e-12, "ψ_ref {psi_ref}");
    let v = lattice_value(5);
    let want = rotate(v, psi_ref);
    let tol = 1e-9 * magnitude(v);
    assert!((out.0 - want.0).abs() <= tol && (out.1 - want.1).abs() <= tol, "(ii) long delay: got {out:?}, want {want:?}");
    assert_eq!(lattice.asked(), vec![(0, 5)]);

    // (iii) fractional Hz with a long delay: f = f_r = 1e9 + 0.25, delay_ns = 2^52, period 1000,
    // a = 2^52 + 5000, ψ = 0.093157376; outside the accuracy domain of brief §1 (B), still within 1e-8·|v|.
    let f = 1.0e9 + 0.25;
    let period = Rational::new(1_000, 1).unwrap();
    let lattice = Lattice::new(vec![(Some(TxGrid { origin: RootInstant::tick(0), period, delay_samples: 0 }), f)]);
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 1u64 << 52)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone()).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent)).unwrap();
    let a = RootInstant::tick((1i64 << 52) + 5_000);
    let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, a).unwrap();
    let psi_ref = {
        let num = -4_000_000_001i128 * (1i128 << 52);
        let den = 4 * i128::from(r);
        num.rem_euclid(den) as f64 / den as f64
    };
    assert!((psi_ref - 0.093157376).abs() < 1e-12, "ψ_ref {psi_ref}");
    let v = lattice_value(5);
    let want = rotate(v, psi_ref);
    let tol = 1e-8 * magnitude(v);
    assert!((out.0 - want.0).abs() <= tol && (out.1 - want.1).abs() <= tol, "(iii) fractional Hz and long delay: got {out:?}, want {want:?}");
    assert_eq!(lattice.asked(), vec![(0, 5)]);
}

#[test]
fn ch_04_h_phase_deg_turns_the_path() {
    let f = 1.0e9_f64;
    let period = Rational::new(1, 1).unwrap();
    let field_at = |phase_deg: f64, gain_db: f64| -> (f64, f64) {
        let lattice = Lattice::new(vec![(Some(TxGrid { origin: RootInstant::tick(0), period, delay_samples: 0 }), f)]);
        let mut c = coupling("tx", 0, "rx", 0, gain_db, 0);
        c.phase_deg = phase_deg;
        let spec = ChannelSpec { couplings: vec![c], noise_dbfs: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, 1_000_000_000, lattice.clone()).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, 1_000_000_000, Arc::new(Silent)).unwrap();
        medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(0)).unwrap()
    };
    let v = lattice_value(0);
    assert_eq!(v, (1.0, -0.5));
    let tol = 1e-12 * magnitude(v);
    let near = |got: (f64, f64), want: (f64, f64), what: &str| {
        assert!((got.0 - want.0).abs() <= tol && (got.1 - want.1).abs() <= tol, "{what}: got {got:?}, want {want:?}");
    };
    near(field_at(90.0, 0.0), rotate(v, 0.25), "phase_deg 90, 0 dB is j·v");
    let amplitude = 10f64.powf(-6.0 / 20.0);
    let angle = -45.0 * std::f64::consts::PI / 180.0;
    let g = (amplitude * angle.cos(), amplitude * angle.sin());
    let want = (g.0 * v.0 - g.1 * v.1, g.0 * v.1 + g.1 * v.0);
    near(field_at(-45.0, -6.0), want, "phase_deg -45, -6 dB");
    let zero = field_at(0.0, 0.0);
    assert_eq!(zero.0.to_bits(), (0.0 + v.0).to_bits(), "phase_deg 0: real bits");
    assert_eq!(zero.1.to_bits(), (0.0 + v.1).to_bits(), "phase_deg 0: imaginary bits");
    for phase in [360.0_f64, -360.0, -0.0] {
        let out = field_at(phase, 0.0);
        assert_eq!(out.0.to_bits(), zero.0.to_bits(), "phase_deg {phase}: real bits as 0");
        assert_eq!(out.1.to_bits(), zero.1.to_bits(), "phase_deg {phase}: imaginary bits as 0");
    }
}

#[test]
fn ch_04_i_a_channel_without_a_grid_is_not_heard() {
    let f = 1.0e9_f64;
    let period = Rational::new(1, 1).unwrap();
    let with = Some(TxGrid { origin: RootInstant::tick(0), period, delay_samples: 0 });
    let lattice = Lattice::new(vec![(with, f), (None, f)]);
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 0), coupling("tx", 1, "rx", 0, 0.0, 0)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, 1_000_000_000, lattice.clone()).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, 1_000_000_000, Arc::new(Silent)).unwrap();
    let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(10)).unwrap();
    let asked = lattice.asked();
    assert!(asked.iter().all(|(channel, _)| *channel == 0), "channel 1, which has no grid, is not heard: {asked:?}");
    assert_eq!(asked, vec![(0, 10)]);
    let v = lattice_value(10);
    assert_ne!(v, (0.0, 0.0));
    let tol = 1e-12 * magnitude(v);
    assert!((out.0 - v.0).abs() <= tol && (out.1 - v.1).abs() <= tol, "only channel 0's value is summed: got {out:?}, want {v:?}");
}

#[test]
fn ch_04_j_the_field_against_the_reference() {
    fn gcd(mut a: i128, mut b: i128) -> i128 {
        while b != 0 {
            let t = a % b;
            a = b;
            b = t;
        }
        a
    }
    let mut heard = 0;
    let mut silent = 0;
    let mut edge_cases = 0;
    let mut fold_heard = 0;
    let mut heard_delta = 0;
    let mut heard_delay = 0;
    let mut heard_phase = 0;
    let mut heard_negative = 0;
    let mut heard_delta_delay = 0;
    let mut od3 = 0;
    let mut ad_larger = 0;
    let mut kr_nonzero = 0;
    let mut r_other = 0;
    let mut p1a_count = 0;
    let mut p1b_count = 0;
    let mut p1_phase_nonzero = 0;
    for seed in 0..2000u64 {
        let mut rng = SimRng::new(seed, "s1b-r1");
        let r = [1_000_000_000u64, 250_000_000, 200_000_000][rng.below(3) as usize];
        let r128 = i128::from(r);
        let p1_roll = rng.below(25);
        let p1: Option<u8> = if p1_roll == 0 {
            Some(0)
        } else if p1_roll == 1 {
            Some(1)
        } else {
            None
        };
        let regime_roll = rng.below(100);
        // 0: zero; 1: inside the receiver's band; 2: the fold-in domain; 3: outside; 4: exactly on the edge.
        let regime = if p1.is_some() || regime_roll < 20 {
            0
        } else if regime_roll < 60 {
            1
        } else if regime_roll < 75 {
            2
        } else if regime_roll < 90 {
            3
        } else {
            4
        };
        let draw_period = |rng: &mut SimRng| -> Rational {
            let d = [1u64, 2, 3, 7][rng.below(4) as usize];
            let n = d + rng.below(5000 - d + 1);
            Rational::new(n, d).unwrap()
        };
        let (tc, tr): (Rational, Rational) = if regime == 4 {
            let special = [40u64, 50, 100, 125, 250, 500, 1000];
            let n1 = special[rng.below(7) as usize];
            let n2 = special[rng.below(7) as usize];
            (Rational::new(n1, 1).unwrap(), Rational::new(n2, 1).unwrap())
        } else if regime == 2 {
            let mut chosen = None;
            for _ in 0..64 {
                let c = draw_period(&mut rng);
                let t = draw_period(&mut rng);
                // rate_rx ≤ 4·rate_tx <=> T_c ≤ 4·T_r.
                if i128::from(c.num()) * i128::from(t.den()) <= 4 * i128::from(t.num()) * i128::from(c.den()) {
                    chosen = Some((c, t));
                    break;
                }
            }
            chosen.unwrap_or_else(|| (draw_period(&mut rng), Rational::new(5000, 1).unwrap()))
        } else {
            (draw_period(&mut rng), draw_period(&mut rng))
        };
        let (n1, d1, n2, d2) = (i128::from(tc.num()), i128::from(tc.den()), i128::from(tr.num()), i128::from(tr.den()));
        let b1024_num = 512 * r128 * (d1 * n2 + d2 * n1);
        let b1024_den = n1 * n2;
        let delta_f: i128 = match regime {
            0 => 0,
            1 => {
                let limit = (9 * 512 * r128 * d2) / (10 * n2);
                let magnitude = 1 + rng.below(limit as u64) as i128;
                if rng.below(2) == 0 { magnitude } else { -magnitude }
            }
            2 => {
                let low = (512 * r128 * d2 + n2 - 1) / n2;
                let high = (9 * b1024_num) / (10 * b1024_den);
                assert!(low <= high, "seed {seed}: empty fold-in interval [{low}, {high}]");
                let magnitude = low + rng.below((high - low + 1) as u64) as i128;
                if rng.below(2) == 0 { magnitude } else { -magnitude }
            }
            3 => {
                let low = (11 * b1024_num + 10 * b1024_den - 1) / (10 * b1024_den);
                let high = (3 * b1024_num) / b1024_den;
                let magnitude = low + rng.below((high - low + 1) as u64) as i128;
                if rng.below(2) == 0 { magnitude } else { -magnitude }
            }
            _ => {
                let numerator = 512 * r128 * (n1 + n2);
                assert_eq!(numerator % (n1 * n2), 0, "seed {seed}: the edge band of periods {n1}/{n2} is dyadic");
                let magnitude = numerator / (n1 * n2);
                if rng.below(2) == 0 { magnitude } else { -magnitude }
            }
        };
        let (i_r, k_r) = match p1 {
            Some(0) => {
                let magnitude = 1 + rng.below(1_200_000) as i128;
                let i_r = if rng.below(2) == 0 { magnitude } else { -magnitude } * 1_000_000;
                (i_r, 0u64)
            }
            Some(1) => {
                let i_r = if rng.below(4) == 0 { -1 - rng.below(120_000_000_000) as i128 } else { rng.below(1_200_000_000_001) as i128 };
                (i_r, 1 + rng.below(1023))
            }
            None => {
                let i_r = if rng.below(4) == 0 { -1 - rng.below(120_000_000_000) as i128 } else { rng.below(1_200_000_000_001) as i128 };
                (i_r, rng.below(1024))
            }
            _ => unreachable!("P1 is P1a or P1b"),
        };
        let (delay_ns, delay_ticks): (u64, i128) = match p1 {
            Some(0) => {
                let g = gcd(i_r.abs(), r128);
                let j = 1 + rng.below(3) as i128;
                let d = j * (r128 / g);
                assert_eq!(d * 1_000_000_000 % r128, 0, "seed {seed}: a P1a delay is exact in nanoseconds");
                ((d * 1_000_000_000 / r128) as u64, d)
            }
            Some(1) => (0, 0),
            _ => {
                let delay_ns = rng.below(1_000_001);
                let d = (i128::from(delay_ns) * r128 + 999_999_999) / 1_000_000_000;
                (delay_ns, d)
            }
        };
        let od = if rng.below(2) == 0 { 1i128 } else { 3 };
        let on = rng.below(1u64 << 40) as i128;
        let ad = if d2 > 1 && rng.below(2) == 0 { d2 } else { 1i128 };
        let lower = ((on + delay_ticks * od) * ad + od - 1) / od;
        let an = lower + rng.below(1 << 20) as i128 * ad;
        let a = RootInstant { num: an, den: ad };
        let origin = RootInstant { num: on, den: od };
        let x = RootInstant { num: an - delay_ticks * ad, den: ad };
        let m_ref = ((x.num * origin.den - origin.num * x.den) * i128::from(tc.den())).div_euclid(x.den * origin.den * i128::from(tc.num()));
        assert!(m_ref >= 0, "seed {seed}: x = a − D_p is at or after the origin");
        let td = origin.den * i128::from(tc.den());
        let tn = origin.num * i128::from(tc.den()) + m_ref * i128::from(tc.num()) * origin.den + delay_ticks * td;
        let f_r_tot = i_r * 1024 + i128::from(k_r);
        let f_tot = f_r_tot + delta_f;
        let f_r = f_r_tot as f64 / 1024.0;
        let f = f_tot as f64 / 1024.0;
        let gate = 2 * delta_f.abs() * n1 * n2 < 1024 * r128 * (d1 * n2 + d2 * n1);
        let phase_deg: f64 = if p1.is_some() {
            [0.0, 360.0, -360.0, -0.0][rng.below(4) as usize]
        } else if rng.below(100) < 40 {
            0.0
        } else {
            [90.0, -45.0, 30.5, 360.0, -360.0, -359.75, 180.0, -180.0][rng.below(8) as usize]
        };
        let gain_db = [0.0, -6.0, 20.0][rng.below(3) as usize];
        if regime == 4 {
            edge_cases += 1;
        }
        if od == 3 {
            od3 += 1;
        }
        if ad > 1 {
            ad_larger += 1;
        }
        if k_r != 0 {
            kr_nonzero += 1;
        }
        if r != 1_000_000_000 {
            r_other += 1;
        }
        let tx_grid = TxGrid { origin, period: tc, delay_samples: 0 };
        let lattice = Lattice::new(vec![(Some(tx_grid), f)]);
        let mut c = coupling("tx", 0, "rx", 0, gain_db, delay_ns);
        c.phase_deg = phase_deg;
        let spec = ChannelSpec { couplings: vec![c], noise_dbfs: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone()).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent)).unwrap();
        let out = medium.field(&id("rx"), 0, f_r, RxGrid { period: tr, delay_samples: 0 }, a).unwrap();
        assert_eq!(lattice.asked(), vec![(0, m_ref)], "seed {seed}: radiated once at x = a − D_p (a {a:?}, origin {origin:?}, T_c {tc:?}, D_p {delay_ticks})");
        let v = lattice_value(m_ref);
        if !gate {
            assert_eq!(
                out,
                (0.0, 0.0),
                "seed {seed}: a path outside the overlap is silent (f {f:e}, f_r {f_r:e}, rates {}/{} Hz, R {r})",
                r as f64 * d1 as f64 / n1 as f64,
                r as f64 * d2 as f64 / n2 as f64
            );
            silent += 1;
            continue;
        }
        heard += 1;
        if regime == 2 {
            fold_heard += 1;
        }
        if delta_f != 0 {
            heard_delta += 1;
        }
        if delay_ticks > 0 {
            heard_delay += 1;
        }
        if phase_deg != 0.0 {
            heard_phase += 1;
        }
        if i_r < 0 {
            heard_negative += 1;
        }
        if delta_f != 0 && delay_ticks > 0 {
            heard_delta_delay += 1;
        }
        if p1.is_some() {
            match p1 {
                Some(0) => p1a_count += 1,
                _ => p1b_count += 1,
            }
            if phase_deg.to_bits() != 0 {
                p1_phase_nonzero += 1;
            }
        }
        let amplitude = 10f64.powf(gain_db / 20.0);
        if p1.is_some() {
            assert_eq!(out.0.to_bits(), (0.0 + amplitude * v.0).to_bits(), "seed {seed}: P1 real bits (ΔF 0, delay {delay_ns} ns, phase {phase_deg}, gain {gain_db})");
            assert_eq!(out.1.to_bits(), (0.0 + amplitude * v.1).to_bits(), "seed {seed}: P1 imaginary bits (ΔF 0, delay {delay_ns} ns, phase {phase_deg}, gain {gain_db})");
        } else {
            let angle = phase_deg * std::f64::consts::PI / 180.0;
            let g = (amplitude * angle.cos(), amplitude * angle.sin());
            let n_val = delta_f * tn - f_tot * delay_ticks * td;
            let d_val = 1024 * td * r128;
            let psi_ref = n_val.rem_euclid(d_val) as f64 / d_val as f64;
            let y = rotate(v, psi_ref);
            let expected = (g.0 * y.0 - g.1 * y.1, g.0 * y.1 + g.1 * y.0);
            let tolerance = 1e-8 * amplitude * magnitude(v);
            let error = (out.0 - expected.0).hypot(out.1 - expected.1);
            assert!(
                error <= tolerance,
                "seed {seed}: |out − exp| = {error} > {tolerance} (f {f:e}, f_r {f_r:e}, ΔF {delta_f}/1024 Hz, R {r}, T_c {tc:?}, T_r {tr:?}, origin {origin:?}, a {a:?}, D_p {delay_ticks}, phase {phase_deg}, gain {gain_db}, ψ_ref {psi_ref}, v {v:?}, out {out:?}, exp {expected:?})"
            );
        }
    }
    assert!(heard >= 1000, "heard {heard}");
    assert!(silent >= 300, "silent {silent}");
    assert!(edge_cases >= 50, "edge cases {edge_cases}");
    assert!(fold_heard >= 150, "heard in the fold-in domain {fold_heard}");
    assert!(heard_delta >= 600, "heard with ΔF != 0 {heard_delta}");
    assert!(heard_delay >= 800, "heard with D_p > 0 {heard_delay}");
    assert!(heard_phase >= 400, "heard with θ != 0 {heard_phase}");
    assert!(heard_negative >= 200, "heard with negative f_r {heard_negative}");
    assert!(heard_delta_delay >= 300, "heard with ΔF != 0 and D_p > 0 {heard_delta_delay}");
    assert!(od3 >= 400, "od = 3 {od3}");
    assert!(ad_larger >= 300, "ad > 1 {ad_larger}");
    assert!(kr_nonzero >= 1000, "k_r != 0 {kr_nonzero}");
    assert!(r_other >= 800, "R != 1e9 {r_other}");
    assert!(p1a_count >= 30, "P1a {p1a_count}");
    assert!(p1b_count >= 30, "P1b {p1b_count}");
    assert!(p1_phase_nonzero >= 20, "P1 with phase_deg bits != 0 {p1_phase_nonzero}");
}

#[test]
fn ch_04_k_extreme_frequencies_stay_exact_and_finite() {
    // (i) f = f_r = ±1e40 with a 1 ns delay at a 1 GHz root: ψ = (−(f mod R)).rem_euclid(R)/R.
    for sign in [1.0_f64, -1.0_f64] {
        let f = sign * 1.0e40;
        let r = 1_000_000_000u64;
        let residue = f64_mod(f, i128::from(r));
        assert_eq!(residue, if sign > 0.0 { 666_890_752 } else { -666_890_752 }, "1e40 mod 1e9, exact");
        let psi_ref = (-residue).rem_euclid(i128::from(r)) as f64 / r as f64;
        assert!(psi_ref.min(1.0 - psi_ref) > 1e-3, "the residual phase is away from 0: {psi_ref}");
        let period = Rational::new(1, 1).unwrap();
        let lattice = Lattice::new(vec![(Some(TxGrid { origin: RootInstant::tick(0), period, delay_samples: 0 }), f)]);
        let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 1)], noise_dbfs: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone()).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent)).unwrap();
        let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(100)).unwrap();
        let v = lattice_value(99);
        let want = rotate(v, psi_ref);
        let tol = 1e-12 * magnitude(v);
        assert!((out.0 - want.0).abs() <= tol && (out.1 - want.1).abs() <= tol, "(i) f = {f:e}: got {out:?}, want {want:?} (ψ_ref {psi_ref})");
        assert_eq!(lattice.asked(), vec![(0, 99)]);
    }
    // (ii) f = −1e11 + 0.75, f_r = −1e11 − 1000.5 (Δ = 1001.25 Hz), period 1000, origin 0, D_p = 3.
    let period = Rational::new(1_000, 1).unwrap();
    let r = 1_000_000_000u64;
    let f = -1.0e11 + 0.75;
    let f_r = -1.0e11 - 1_000.5;
    let lattice = Lattice::new(vec![(Some(TxGrid { origin: RootInstant::tick(0), period, delay_samples: 0 }), f)]);
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 3)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone()).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent)).unwrap();
    let out = medium.field(&id("rx"), 0, f_r, RxGrid { period, delay_samples: 0 }, RootInstant::tick(1_000_500)).unwrap();
    let t_n = 1_000_003i128;
    let n = 4_005i128 * t_n + (400_000_000_000i128 - 3) * 3;
    let d = 4 * i128::from(r);
    let psi_ref = n.rem_euclid(d) as f64 / d as f64;
    let v = lattice_value(1_000);
    let want = rotate(v, psi_ref);
    let tol = 1e-9 * magnitude(v);
    assert!((out.0 - want.0).abs() <= tol && (out.1 - want.1).abs() <= tol, "(ii) negative frequency: got {out:?}, want {want:?}");
    assert_eq!(lattice.asked(), vec![(0, 1_000)]);
    // (iii) f = f_r = 244 140.625 Hz, delay_ns = 7 999 995 904: the true phase is 1 953 124 cycles
    // (zero), but the two f64 terms round apart by about 2^-50 cycle, so the output is not bit-identical.
    let f = 244_140.625_f64;
    let lattice = Lattice::new(vec![(Some(TxGrid { origin: RootInstant::tick(0), period, delay_samples: 0 }), f)]);
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 7_999_995_904)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone()).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent)).unwrap();
    let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(8_000_000_904)).unwrap();
    let v = lattice_value(5);
    let tol = 1e-12 * magnitude(v);
    assert!((out.0 - v.0).abs() <= tol && (out.1 - v.1).abs() <= tol, "(iii) fractional Hz with an integer-cycle delay: got {out:?}, want {v:?}");
}

/// A transmitter whose every channel radiates `(1, 0)` on `frequency_hz` at every instant, on the grid it is given.
struct Constant {
    grid: TxGrid,
    frequency_hz: f64,
}

impl Transmitter for Constant {
    fn radiated(&self, _channel: u16, _at: RootInstant, _back: u32) -> Option<Radiated> {
        Some(Radiated { re: 1.0, im: 0.0, frequency_hz: self.frequency_hz })
    }

    fn grid(&self, _channel: u16) -> Option<TxGrid> {
        Some(self.grid)
    }
}

fn constant_field(grid: TxGrid, f: f64, f_r: f64, r: u64, rx_period: Rational, delay_ns: u64, at: RootInstant) -> (f64, f64) {
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, delay_ns)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, Arc::new(Constant { grid, frequency_hz: f })).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent)).unwrap();
    medium.field(&id("rx"), 0, f_r, RxGrid { period: rx_period, delay_samples: 0 }, at).unwrap()
}

#[test]
fn ch_04_l_a_rational_grid_keeps_its_point_where_a_product_would_overflow() {
    // origin 1/2^33, period (2^32 + 1)/2^32, x = (2^63 + 1)/2^33: x − origin = 2^30 and m = ⌊2^62 / (2^32 + 1)⌋ = 2^30 − 1, but the unreduced numerator is 2^128.
    let (r, f, f_r) = (1_000_000_000u64, 1.1e9, 1.0e9);
    let period = Rational::new((1u64 << 32) + 1, 1u64 << 32).unwrap();
    let grid = TxGrid { origin: RootInstant { num: 1, den: 1i128 << 33 }, period, delay_samples: 0 };
    let at = RootInstant { num: (1i128 << 63) + 1, den: 1i128 << 33 };
    let m = (1i128 << 30) - 1;
    // t_n = 1/2^33 + m (2^32 + 1)/2^32 = (1 + 2 m (2^32 + 1)) / 2^33.
    let t_num = 1 + m * ((1i128 << 32) + 1) * 2;
    let psi = (i128::from(f as u64 - f_r as u64) * t_num).rem_euclid(i128::from(r) << 33) as f64 / ((i128::from(r) << 33) as f64);
    assert!((psi - 0.325).abs() < 0.01, "ψ_ref {psi}");
    let out = constant_field(grid, f, f_r, r, Rational::new(1, 1).unwrap(), 0, at);
    let want = rotate((1.0, 0.0), psi);
    assert!((out.0 - want.0).abs() < 1e-9 && (out.1 - want.1).abs() < 1e-9, "got {out:?}, want {want:?}");
    // The unreduced product a·b overflows unless gcd(b, c) runs after the reductions against the period's numerator and the denominator: x = (2^100 + 1)/2^63, origin 0, period (2^63 + 1)/2^63 give a = 2^100 + 1, b = c = 2^63, so a·b = 2^163 and m = ⌊(2^100 + 1)/(2^63 + 1)⌋.
    let (f, f_r) = (1.000001e9, 1.0e9);
    let period = Rational::new((1u64 << 63) + 1, 1u64 << 63).unwrap();
    let grid = TxGrid { origin: RootInstant::tick(0), period, delay_samples: 0 };
    let at = RootInstant { num: (1i128 << 100) + 1, den: 1i128 << 63 };
    let m = ((1i128 << 100) + 1) / ((1i128 << 63) + 1);
    // t_n = m (2^63 + 1)/2^63; ψ = Δ t_n / R with Δ = 1000 Hz.
    let t_num = m * ((1i128 << 63) + 1);
    let psi = (1000 * t_num).rem_euclid(i128::from(r) << 63) as f64 / ((i128::from(r) << 63) as f64);
    let out = constant_field(grid, f, f_r, r, Rational::new(1, 1).unwrap(), 0, at);
    let want = rotate((1.0, 0.0), psi);
    assert!((out.0 - want.0).abs() < 1e-9 && (out.1 - want.1).abs() < 1e-9, "got {out:?}, want {want:?}");
    // The difference and the common denominator need gcd(a, c) too. origin = 1/2^50, x = origin + K/s with s = 3^40, K = s + 2, period (b − 1)/b with b = 2^40 + 15: x − origin is a little over 1, so m = 1. x = X/(2^50 s) with X = s + 2^50 K, the difference over the common denominator is D/(2^50 s) with D = 2^50 K ≈ 2^113 and 2^50 divides both, so a·b ≈ 2^152 overflows unless a and c are reduced first. The same instant over three times the denominator gives the same point.
    let (f, f_r) = (1.5e9, 1.0e9);
    let (s, b) = (3i128.pow(40), (1i128 << 40) + 15);
    let k = s + 2;
    let x_num = s + (k << 50);
    let period = Rational::new(b as u64 - 1, b as u64).unwrap();
    let grid = TxGrid { origin: RootInstant { num: 1, den: 1i128 << 50 }, period, delay_samples: 0 };
    for at in [RootInstant { num: x_num, den: s << 50 }, RootInstant { num: 3 * x_num, den: 3 * (s << 50) }] {
        // t_n = 1/2^50 + (b − 1)/b, and ψ = 0.5 t_n at Δ = 5e8 Hz.
        let t_n = 1.0 / (1u64 << 50) as f64 + (b - 1) as f64 / b as f64;
        let out = constant_field(grid, f, f_r, r, Rational::new(1, 1).unwrap(), 0, at);
        let want = rotate((1.0, 0.0), 0.5 * t_n);
        assert!((out.0 - want.0).abs() < 1e-9 && (out.1 - want.1).abs() < 1e-9, "at {at:?}: got {out:?}, want {want:?}");
    }
}

/// CH-4: a point, an arrival instant or an instant less a delay that does not fit `i128` is a contract violation (CH-8 bounds a grid), caught by a debug assertion, never heard as point 0.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "CH-4: the point")]
fn ch_04_o_a_point_that_does_not_fit_is_a_contract_violation() {
    let period = Rational::new((1u64 << 32) + 1, 1u64 << 32).unwrap();
    let grid = TxGrid { origin: RootInstant { num: 1, den: 1i128 << 100 }, period, delay_samples: 0 };
    let _ = constant_field(grid, 1.1e9, 1.0e9, 1_000_000_000, Rational::new(1, 1).unwrap(), 0, RootInstant { num: i128::MAX, den: 3 });
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "less a delay")]
fn ch_04_p_an_instant_less_a_delay_that_does_not_fit_is_a_contract_violation() {
    let grid = TxGrid { origin: RootInstant::tick(0), period: Rational::new(1, 1).unwrap(), delay_samples: 0 };
    let _ = constant_field(grid, 1.0e9, 1.0e9, 1_000_000_000, Rational::new(1, 1).unwrap(), 1_000, RootInstant { num: i128::MIN + 5, den: 1 });
}

/// CH-4: an instant written over a huge denominator is the same instant: less a delay it is reduced first, so it is heard as its lowest-terms twin.
#[test]
fn ch_04_q_an_unreduced_instant_less_a_delay_is_heard_like_its_reduced_twin() {
    // tick 1 written as 2^126/2^126: unreduced, the 1000-tick delay times the denominator (about 2^136) overflows i128.
    let grid = TxGrid { origin: RootInstant::tick(-1_000_000), period: Rational::new(1, 1).unwrap(), delay_samples: 0 };
    let unit = Rational::new(1, 1).unwrap();
    let twin = constant_field(grid, 1.0e9, 1.0e9, 1_000_000_000, unit, 1_000, RootInstant::tick(1));
    let huge = constant_field(grid, 1.0e9, 1.0e9, 1_000_000_000, unit, 1_000, RootInstant { num: 1i128 << 126, den: 1i128 << 126 });
    assert_eq!(huge, twin, "2^126/2^126 less a 1000-tick delay is tick -999");
    assert_ne!(twin, (0.0, 0.0), "the reference hears the path");
}

#[test]
fn ch_04_m_known_points_of_a_rational_grid() {
    // origin 5/3, period 7/2: point m is at 5/3 + 7m/2, so point 4 is at 47/3. Δ = 3 MHz at a 1 GHz root rotates 0.003 cycle per root tick.
    let (r, f, f_r) = (1_000_000_000u64, 1.003e9, 1.0e9);
    let grid = TxGrid { origin: RootInstant { num: 5, den: 3 }, period: Rational::new(7, 2).unwrap(), delay_samples: 0 };
    let rx = Rational::new(1, 1).unwrap();
    for (at, t_n) in [(RootInstant { num: 47, den: 3 }, 47.0 / 3.0), (RootInstant { num: 469, den: 30 }, 73.0 / 6.0), (RootInstant { num: 471, den: 30 }, 47.0 / 3.0)] {
        let out = constant_field(grid, f, f_r, r, rx, 0, at);
        let want = rotate((1.0, 0.0), 0.003 * t_n);
        assert!((out.0 - want.0).abs() < 1e-9 && (out.1 - want.1).abs() < 1e-9, "at {at:?}: got {out:?}, want {want:?}");
    }
}

#[test]
fn ch_14_field_without_front_end_is_pinned() {
    // C-1 pin: an existing Run's field (no front end) is bit for bit what it was before the
    // RF front end landed (CH-4, CH-5, CH-8, CH-9). The constants were taken by running this
    // same body on the tree before C-1, where `field` returned the pair directly. The
    // instants include x < origin (the grid's point 0 is at tick 30 000, Constant radiates
    // before it too).
    let r = 1_000_000_000u64;
    let grid = TxGrid { origin: RootInstant::tick(30_000), period: Rational::new(1_000, 1).unwrap(), delay_samples: 0 };
    let mut first = coupling("a", 0, "b", 0, -6.0, 0);
    first.phase_deg = 30.0;
    let mut second = coupling("a", 1, "b", 0, 3.0, 7);
    second.phase_deg = -45.0;
    let mut third = coupling("c", 0, "b", 0, -20.0, 60_000);
    third.phase_deg = 90.0;
    let spec = ChannelSpec { couplings: vec![first, second, third], noise_dbfs: BTreeMap::from([(id("b"), -60.0)]) };
    let medium = Medium::new();
    medium.join(&run(), &id("a"), &spec, 0, r, Arc::new(Constant { grid, frequency_hz: 1.0e9 + 250_000.0 })).unwrap();
    medium.join(&run(), &id("c"), &spec, 0, r, Arc::new(Constant { grid, frequency_hz: 1.0e9 - 125_000.0 })).unwrap();
    medium.join(&run(), &id("b"), &spec, 0, r, Arc::new(Silent)).unwrap();
    let mut got = Vec::new();
    for k in 0..64i64 {
        let (re, im) = medium.field(&id("b"), 0, 1.0e9, RxGrid { period: Rational::new(1_000, 1).unwrap(), delay_samples: 0 }, RootInstant::tick(k * 1_000)).unwrap();
        got.push((re.to_bits(), im.to_bits()));
    }
    let expected: Vec<(u64, u64)> = vec![
        (13826635232773710216, 13829190426502540933),
        (4604275980824296045, 13827258640444364933),
        (4602053477205605584, 4604919028795018137),
        (13828923434224060362, 4603888251124603435),
        (13826625605751149721, 13827383473272489051),
        (4605542777041775200, 13825946147192165453),
        (4604154826853430737, 4604915978910433593),
        (13827645712817531633, 4602574984208502464),
        (13826634700166886302, 13829182036818604490),
        (4604280317818654375, 13827273424301685511),
        (4602060783517912780, 4604910667367786759),
        (13828924744881039236, 4603895033659198231),
        (13826626070690845234, 13827380116331187155),
        (4605546202508234977, 13825955011876564017),
        (4604158657472377382, 4604915422249081610),
        (13827646878367561627, 4602552662092649253),
        (13826623063978784720, 13829193976463070258),
        (4604277200404384895, 13827272218992059679),
        (4602042301726772124, 4604911558041554188),
        (13828926309338855023, 4603900786872671896),
        (13826640283864729201, 13827371936651000959),
        (4605565976215198198, 13825943221863405277),
        (4604158900287974865, 4604908299049733661),
        (13827648362306404340, 4602555749332819229),
        (13826638101248268196, 13829181706501299332),
        (4604277629013206821, 13827270819517703097),
        (4602052168658810182, 4604920317344145603),
        (13828924215952802941, 4603889988693013849),
        (13826635707295792245, 13827390547147536888),
        (4605541726055646095, 13825926303512096802),
        (4604169841602338148, 4604918811623203474),
        (13827635532927737256, 4602561409330270351),
        (13826628520635221999, 13829173845172049229),
        (4604279030058020310, 13827274285585040087),
        (4602050814290523301, 4604905448392784553),
        (13828917166166591096, 4603901674878462030),
        (13826626101221876684, 13827385718987172491),
        (4605554416954193089, 13825925702394949598),
        (4604172898620963145, 4604927146565260826),
        (13827638963249612215, 4602569051561732211),
        (13826628361177141542, 13829186823251442750),
        (4604275922053840848, 13827266493122864978),
        (4602032665687213510, 4604913685497637140),
        (13828922545700842884, 4603897508155766344),
        (13826639140808750766, 13827388348688327518),
        (4605551639577964125, 13825920953636974936),
        (4604163325065804156, 4604915436151658254),
        (13827649051870138138, 4602604150576287061),
        (13826629829562550429, 13829186335702075720),
        (4604281787152482896, 13827274030239897790),
        (4602049293336050564, 4604920801239652257),
        (13828930800443745143, 4603888574194289528),
        (13826637173121813691, 13827391841462462796),
        (4605551817817871865, 13825951144573943622),
        (4604162644465260844, 4604918439326612980),
        (13827651783927039838, 4602570772543744092),
        (13826635266711941369, 13829185358642823074),
        (4604274584034289627, 13827257942110966865),
        (4602046678397880071, 4604912795688062362),
        (13828932555878078252, 4603900617674821294),
        (13826628311590992330, 13827384336239123479),
        (4605551516495773671, 13825941836745842917),
        (4604173769749839056, 4604902753267265249),
        (13827647348606021200, 4602573059135066324),
    ];
    assert_eq!(got, expected);
}

#[test]
fn ch_04_n_the_integer_hertz_remainder_is_exact_for_every_root_rate() {
    // f = f_r, so ψ = −f · D_p / R: an integer-hertz remainder taken against an f64 R is wrong once R > 2^53.
    for (r, f, delay_ns) in [
        ((1u64 << 53) - 1, 9_007_199_254_740_992.0, 500_000_000u64),
        (1 << 53, 9_007_199_254_740_992.0, 500_000_000),
        ((1 << 53) + 1, 9_007_199_254_740_992.0, 500_000_000),
        ((1 << 53) + 3, 3.0e30, 1_000),
        ((1 << 60) + 7, -3.0e30, 1_000),
        (u64::MAX, 1.0e40, 1_000),
        // |f| < 2^52: the shift is negative and drops only zero bits
        ((1 << 53) + 1, 1.0e9, 1_000_000),
        ((1 << 53) + 1, -1.0e9, 1_000_000),
        (u64::MAX, 0.0, 1_000_000),
    ] {
        let d = (i128::from(delay_ns) * i128::from(r) + 999_999_999) / 1_000_000_000;
        // below 2^52 the exact integer is `f as i128`, with no shared unpacking
        let fm = if f64::abs(f) < 4.5e15 { f as i128 % i128::from(r) } else { f64_mod(f, i128::from(r)) };
        let psi = (-(fm * d)).rem_euclid(i128::from(r)) as f64 / r as f64;
        let period = Rational::new(1, 1).unwrap();
        let lattice = Lattice::new(vec![(Some(TxGrid { origin: RootInstant::tick(0), period, delay_samples: 0 }), f)]);
        let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, delay_ns)], noise_dbfs: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone()).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent)).unwrap();
        let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(i64::try_from(d).unwrap() + 10)).unwrap();
        let want = rotate(lattice_value(10), psi);
        assert!((out.0 - want.0).abs() < 1e-9 && (out.1 - want.1).abs() < 1e-9, "R = {r}, f = {f:e}: got {out:?}, want {want:?} (ψ_ref {psi})");
        assert_eq!(lattice.asked(), vec![(0, 10)]);
    }
}

#[test]
fn ch_05_noise_has_its_power_its_seed_and_one_stream_per_receive_channel() {
    let spec = ChannelSpec { couplings: vec![], noise_dbfs: BTreeMap::from([(id("b"), -20.0)]) };
    let draw = |seed: u64, channels: &[u16], count: usize| {
        let medium = Medium::new();
        medium.join(&run(), &id("b"), &spec, seed, 1_000_000_000, Arc::new(Silent)).unwrap();
        let mut out: BTreeMap<u16, Vec<(f64, f64)>> = BTreeMap::new();
        for _ in 0..count {
            for channel in channels {
                out.entry(*channel).or_default().push(medium.field(&id("b"), *channel, 1.0e9, rx_grid(), RootInstant::tick(0)).unwrap());
            }
        }
        out
    };
    let long = draw(7, &[0], 100_000);
    let power: f64 = long[&0].iter().map(|(re, im)| re * re + im * im).sum::<f64>() / 100_000.0;
    assert!((power - 0.01).abs() < 0.0005, "power {power}");
    let mean_re: f64 = long[&0].iter().map(|(re, _)| re).sum::<f64>() / 100_000.0;
    assert!(mean_re.abs() < 0.002, "mean {mean_re}");

    assert_eq!(draw(7, &[0], 50), draw(7, &[0], 50));
    assert_ne!(draw(7, &[0], 50)[&0], draw(8, &[0], 50)[&0]);
    assert_eq!(draw(7, &[0, 1], 50)[&0], draw(7, &[0], 50)[&0]);
    assert_ne!(draw(7, &[0, 1], 50)[&0], draw(7, &[0, 1], 50)[&1]);

    let mut rng = SimRng::new(7, "sim.channel/b/0");
    let (g1, g2) = channel::gaussian_pair(&mut rng);
    let sigma = (10f64.powf(-20.0 / 10.0) / 2.0).sqrt();
    assert_eq!(draw(7, &[0], 1)[&0][0], (sigma * g1, sigma * g2));
}

#[test]
fn ch_05_gaussian_pair_follows_its_formula() {
    let mut rng = SimRng::new(0, "");
    let mut copy = rng.clone();
    let (g1, g2) = channel::gaussian_pair(&mut rng);
    let x1 = copy.next_u64();
    let x2 = copy.next_u64();
    let u1 = ((x1 >> 11) as f64 + 1.0) / (1u64 << 53) as f64;
    let u2 = (x2 >> 11) as f64 / (1u64 << 53) as f64;
    let r = (-2.0 * u1.ln()).sqrt();
    assert_eq!(g1, r * (2.0 * std::f64::consts::PI * u2).cos());
    assert_eq!(g2, r * (2.0 * std::f64::consts::PI * u2).sin());
    assert_eq!(rng.next_u64(), copy.next_u64());
}

#[test]
fn ch_06_join_rules_and_missing_fragments() {
    let spec = ChannelSpec { couplings: vec![coupling("a", 0, "b", 0, 0.0, 0)], noise_dbfs: BTreeMap::from([(id("c"), -30.0)]) };
    let medium = Medium::new();
    assert!(medium.missing().is_empty());
    medium.join(&run(), &id("a"), &spec, 1, 1_000_000_000, Arc::new(Silent)).unwrap();
    assert_eq!(medium.missing(), vec![id("b"), id("c")]);
    let refusals = [
        medium.join(&run(), &id("a"), &spec, 1, 1_000_000_000, Arc::new(Silent)),
        medium.join(&RunId::from_string("other".to_owned()), &id("b"), &spec, 1, 1_000_000_000, Arc::new(Silent)),
        medium.join(&run(), &id("b"), &ChannelSpec::default(), 1, 1_000_000_000, Arc::new(Silent)),
        medium.join(&run(), &id("b"), &spec, 2, 1_000_000_000, Arc::new(Silent)),
        medium.join(&run(), &id("b"), &spec, 1, 500_000_000, Arc::new(Silent)),
    ];
    for refusal in refusals {
        assert!(refusal.unwrap_err().starts_with("CH-6: "));
    }
    medium.join(&run(), &id("b"), &spec, 1, 1_000_000_000, Arc::new(Silent)).unwrap();
    medium.join(&run(), &id("c"), &spec, 1, 1_000_000_000, Arc::new(Silent)).unwrap();
    assert!(medium.missing().is_empty());
    assert!(Medium::new().join(&run(), &id("a"), &spec, 1, 0, Arc::new(Silent)).unwrap_err().starts_with("CH-6: "));
    let far = ChannelSpec { couplings: vec![coupling("a", 0, "b", 0, 0.0, 1 << 62)], noise_dbfs: BTreeMap::new() };
    assert_eq!(Medium::new().join(&run(), &id("a"), &far, 1, 2_000_000_000, Arc::new(Silent)).unwrap_err(), "CH-6: a delay overflows the root", "2^62 ns at a 2 GHz root is 2^63 root ticks");
    assert!(Medium::new().join(&run(), &id("a"), &far, 1, 1_000_000_000, Arc::new(Silent)).is_ok());

    // CH-6: "A refusal changes nothing." The same medium is reused after the refused
    // first join above, so a join that recorded the Run or the document before it
    // validated the paths would refuse the good join that follows as a later one.
    let reused = Medium::new();
    assert_eq!(reused.join(&run(), &id("a"), &far, 1, 2_000_000_000, Arc::new(Silent)).unwrap_err(), "CH-6: a delay overflows the root");
    assert!(reused.missing().is_empty(), "a refused first join leaves the medium unjoined");
    reused.join(&run(), &id("a"), &spec, 1, 1_000_000_000, Arc::new(Silent)).unwrap();
    assert_eq!(reused.missing(), vec![id("b"), id("c")], "the refused document was not adopted");
}

fn at(num: i128, den: i128) -> RootInstant {
    RootInstant { num, den }
}

/// CH-3, CH-12: instants are compared by value, for any positive denominator, with no overflow: the order is total, and equal values are equal whatever their denominators.
#[test]
fn ch_12_root_instants_are_ordered_by_value_without_overflow() {
    use std::cmp::Ordering::{Equal, Greater, Less};
    let cases: [(RootInstant, RootInstant, std::cmp::Ordering); 12] = [
        (at(3, 2), at(2, 1), Less),
        (at(1, 2), at(2, 4), Equal),
        (at(-3, 2), at(-2, 1), Greater),
        (at(7030, 3), at(2343, 1), Greater),
        (at(i128::MIN, 1), at(0, i128::MAX), Less),
        (at(i128::MAX, i128::MAX), at(1, 1), Equal),
        (at(i128::MAX - 1, i128::MAX), at(1, 1), Less),
        (at(i128::MAX, 2), at(i128::MAX / 2, 1), Greater),
        (at(i128::MAX / 2, 1_000_000_000), at(1_000_000_000, 1_000_000_000), Greater),
        (at(i128::MIN, i128::MAX), at(i128::MIN, i128::MAX - 1), Greater),
        (at(0, 1), at(0, i128::MAX), Equal),
        (at(1, i128::MAX), at(1, i128::MAX - 1), Less),
    ];
    for (a, b, expected) in cases {
        assert_eq!(a.cmp(&b), expected, "{a:?} vs {b:?}");
        assert_eq!(b.cmp(&a), expected.reverse(), "{b:?} vs {a:?}");
        assert_eq!(a == b, expected == Equal, "equality is by value: {a:?} {b:?}");
        assert_eq!(a.partial_cmp(&b), Some(expected));
    }
    // Transitivity over a grid of values with different denominators: sorting agrees with the exact order of the numerators over a common denominator.
    let grid: Vec<(i128, i128)> = (1..=7).flat_map(|den| (-9..=9).map(move |num| (num, den))).collect();
    let mut sorted: Vec<RootInstant> = grid.iter().map(|(num, den)| at(*num, *den)).collect();
    sorted.sort();
    let lcm = 420i128;
    let scaled: Vec<i128> = sorted.iter().map(|instant| instant.num * (lcm / instant.den)).collect();
    assert!(scaled.windows(2).all(|pair| pair[0] <= pair[1]), "{scaled:?}");
}

fn path_medium() -> (Arc<Medium>, Ident, Ident, Ident) {
    // A 100 MHz root: 7 ns really rounds up to one root tick (CH-4), 60 ns is six.
    let spec = ChannelSpec {
        couplings: vec![coupling("a", 0, "b", 0, 0.0, 7), coupling("a", 0, "b", 0, 0.0, 60), coupling("a", 0, "c", 0, 0.0, 0), coupling("a", 1, "c", 0, 0.0, 0)],
        noise_dbfs: BTreeMap::new(),
    };
    let medium = Medium::new();
    for name in ["a", "b", "c"] {
        medium.join(&run(), &id(name), &spec, 0, 100_000_000, Arc::new(Silent)).unwrap();
    }
    (medium, id("a"), id("b"), id("c"))
}

/// CH-12: a transmit channel's horizon is, over every path that carries it, the receiver's floor less that path's delay (two paths between one pair both bind), `Unknown` until every receiver
/// has published, and `Never` when no path can read; a published floor never decreases and `Never` is final.
#[test]
fn ch_12_the_horizon_is_the_least_floor_minus_each_path_delay() {
    let (medium, a, b, c) = path_medium();
    let tick = RootInstant::tick;
    assert_eq!(medium.horizon(&a, 0), Floor::Unknown, "nothing published");
    medium.release(&b, Floor::From(tick(100)));
    assert_eq!(medium.horizon(&a, 0), Floor::Unknown, "c has not published");
    medium.release(&c, Floor::From(tick(150)));
    assert_eq!(medium.horizon(&a, 0), Floor::From(tick(94)), "b's 6-tick path binds, not its 1-tick path");
    assert_eq!(medium.horizon(&a, 1), Floor::From(tick(150)), "a.1 reaches c alone");
    medium.release(&c, Floor::From(tick(50)));
    assert_eq!(medium.horizon(&a, 1), Floor::From(tick(150)), "a lower floor does not lower what was published");
    medium.release(&b, Floor::From(tick(200)));
    assert_eq!(medium.horizon(&a, 0), Floor::From(tick(150)), "c now binds (its path has no delay)");
    medium.release(&b, Floor::From(tick(100)));
    medium.release(&b, Floor::From(RootInstant { num: 7030, den: 3 }));
    assert_eq!(medium.horizon(&a, 0), Floor::From(tick(150)));
    medium.release(&c, Floor::Never);
    assert_eq!(medium.horizon(&a, 0), Floor::From(RootInstant { num: 7030 - 18, den: 3 }), "a receiver that will never call is skipped");
    medium.release(&b, Floor::Never);
    assert_eq!(medium.horizon(&a, 0), Floor::Never, "every receiver skipped");
    medium.release(&b, Floor::From(tick(1_000_000)));
    assert_eq!(medium.horizon(&a, 0), Floor::Never, "Never is final");
    medium.release(&id("nobody"), Floor::From(tick(1)));
    let uncoupled = Medium::new();
    let spec = ChannelSpec { couplings: vec![coupling("a", 0, "b", 0, 0.0, 0)], noise_dbfs: BTreeMap::new() };
    uncoupled.join(&run(), &id("a"), &spec, 0, 1_000_000_000, Arc::new(Silent)).unwrap();
    assert_eq!(uncoupled.horizon(&id("a"), 3), Floor::Never, "no path carries a.3");
    assert_eq!(uncoupled.horizon(&id("a"), 0), Floor::Unknown, "b has not joined, so it has not published");
}

/// CH-12: a floor whose subtraction does not fit gives `Unknown` for that call, and a fractional floor is exact.
#[test]
fn ch_12_a_horizon_that_does_not_fit_is_unknown_and_a_fraction_is_exact() {
    let (medium, a, b, c) = path_medium();
    medium.release(&c, Floor::From(RootInstant::tick(0)));
    medium.release(&b, Floor::From(at(i128::MIN, 1)));
    assert_eq!(medium.horizon(&a, 0), Floor::Unknown, "i128::MIN less six ticks overflows");
    let (medium, a, b, c) = path_medium();
    medium.release(&c, Floor::From(at(1_000_000, 3)));
    let big = i128::MAX / 8;
    medium.release(&b, Floor::From(at(0, big)));
    assert_eq!(medium.horizon(&a, 0), Floor::From(at(-6 * big, big)), "0 less six ticks, over a very large denominator");
}

/// CH-12: a `field` call below a published floor, or after `Never`, is a contract violation; one at the floor is not.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "CH-12")]
fn ch_12_a_read_below_a_published_floor_is_a_contract_violation() {
    let (medium, _, b, _) = path_medium();
    medium.release(&b, Floor::From(RootInstant::tick(100)));
    let _ = medium.field(&b, 0, 1.0e9, rx_grid(), RootInstant::tick(99)).unwrap();
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "CH-12")]
fn ch_12_a_read_after_never_is_a_contract_violation() {
    let (medium, _, b, _) = path_medium();
    medium.release(&b, Floor::Never);
    let _ = medium.field(&b, 0, 1.0e9, rx_grid(), RootInstant::tick(1_000_000)).unwrap();
}

#[test]
fn ch_12_a_read_at_the_floor_and_a_read_with_no_floor_are_allowed() {
    let (medium, _, b, c) = path_medium();
    let _ = medium.field(&c, 0, 1.0e9, rx_grid(), RootInstant::tick(0)).unwrap();
    medium.release(&b, Floor::From(RootInstant::tick(100)));
    let _ = medium.field(&b, 0, 1.0e9, rx_grid(), RootInstant::tick(100)).unwrap();
    let _ = medium.field(&b, 0, 1.0e9, rx_grid(), at(201, 2)).unwrap();
}

// ---- C-2: the RF front end's road through the Medium (CH-14) ----

const R: u64 = 1_000_000_000;

fn tick(t: i64) -> RootInstant {
    RootInstant::tick(t)
}

fn grid_of(origin: i64, num: u64, den: u64) -> TxGrid {
    TxGrid { origin: tick(origin), period: Rational::new(num, den).unwrap(), delay_samples: 0 }
}

fn rx3() -> RxGrid {
    RxGrid { period: Rational::new(1_000, 3).unwrap(), delay_samples: 0 }
}

fn joined(model: &str, front_end: Arc<dyn FrontEnd>, window: u32, tx_channels: u16) -> Joined {
    Joined { model: model.to_owned(), front_end, window, tx_channels }
}

type RadiateFn = fn(u16, &Rf, &mut Vec<Tone>);
type ReceiveFn = fn(u16, f64, &Rf, &Air) -> Iq;

/// A front end made of two function pointers; the defaults pass everything through.
struct Fake {
    window: u32,
    radiate: RadiateFn,
    receive: ReceiveFn,
}

impl Fake {
    fn new(window: u32) -> Fake {
        Fake { window, radiate: |port, rf, out| out.extend(rf.tx(port, 0)), receive: |_, f, _, air| air.hear(f, 0) }
    }

    fn radiating(window: u32, radiate: RadiateFn) -> Arc<Fake> {
        Arc::new(Fake { radiate, ..Fake::new(window) })
    }

    fn receiving(window: u32, receive: ReceiveFn) -> Arc<Fake> {
        Arc::new(Fake { receive, ..Fake::new(window) })
    }
}

impl FrontEnd for Fake {
    fn window(&self) -> u32 {
        self.window
    }

    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>) {
        (self.radiate)(port, rf, out);
    }

    fn receive(&self, channel: u16, own_frequency_hz: f64, rf: &Rf, air: &Air) -> Iq {
        (self.receive)(channel, own_frequency_hz, rf, air)
    }
}

/// A front end that changes nothing and has the default window.
struct Plain;

impl FrontEnd for Plain {}

/// A front end that changes nothing, with a window of one sample (so that a default that reads one sample back would not fail the window).
struct PlainWindow1;

impl FrontEnd for PlainWindow1 {
    fn window(&self) -> u32 {
        1
    }
}

fn tone(re: f64, im: f64, f: f64) -> Tone {
    Tone::new(Iq { re, im }, f)
}

/// A transmitter of channels on the grids `(origin 0, 3 ticks)` and `(origin 0, 7 ticks)` (and a third of 5), all on 1 GHz, whose value at label `m` is `lattice_value(m)`.
fn two_ports() -> Arc<Lattice> {
    // A third channel exists in the transmitter but not in the radio's two transmit channels: a read of it is the front end's mistake, not the transmitter's.
    Lattice::new(vec![(Some(grid_of(0, 3, 1)), 1.0e9), (Some(grid_of(0, 7, 1)), 1.0e9), (Some(grid_of(0, 5, 1)), 1.0e9)])
}

/// One radio `x` with the front end `fe` that hears its own two transmit channels on receive channel 0 (a loopback): couplings x:0 -> x:0 and x:1 -> x:0.
fn loopback(fe: Arc<dyn FrontEnd>, window: u32, tx: Arc<dyn Transmitter>) -> Arc<Medium> {
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "x", 0, 0.0, 0), coupling("x", 1, "x", 0, 0.0, 0)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, tx, joined("test.fe", fe, window, 2)).unwrap();
    medium
}

/// H1b: a front end that is all defaults is no front end: the same 2 000 samples, noise on, bit for bit.
#[test]
fn ch_14_the_default_front_end_is_no_front_end() {
    let mut first = coupling("a", 0, "b", 0, -6.0, 0);
    first.phase_deg = 30.0;
    let mut second = coupling("a", 1, "b", 0, 3.0, 7);
    second.phase_deg = -45.0;
    let mut third = coupling("c", 0, "b", 0, -20.0, 60_000);
    third.phase_deg = 90.0;
    let spec = ChannelSpec { couplings: vec![first, second, third], noise_dbfs: BTreeMap::from([(id("b"), -60.0)]) };
    let scene = |front_end: bool, paths: bool| {
        let spec = if paths { spec.clone() } else { ChannelSpec { couplings: vec![], noise_dbfs: spec.noise_dbfs.clone() } };
        let medium = Medium::new();
        let a = Lattice::new(vec![(Some(grid_of(30_000, 1_000, 1)), 1.0e9 + 250_000.0), (Some(grid_of(30_000, 1_000, 1)), 1.0e9 + 250_000.0)]);
        let c = Lattice::new(vec![(Some(grid_of(30_000, 1_000, 1)), 1.0e9 - 125_000.0)]);
        for (name, transmitter, channels) in [("a", a as Arc<dyn Transmitter>, 2), ("c", c, 1), ("b", Arc::new(Silent), 1)] {
            if front_end {
                medium.join_with_front_end(&run(), &id(name), &spec, 0, R, transmitter, joined("test.plain", Arc::new(PlainWindow1), 1, channels)).unwrap();
            } else {
                medium.join(&run(), &id(name), &spec, 0, R, transmitter).unwrap();
            }
        }
        (0..2_000i64).map(|k| medium.field(&id("b"), 0, 1.0e9, rx3(), tick(k * 1_000)).unwrap()).map(|(re, im)| (re.to_bits(), im.to_bits())).collect::<Vec<_>>()
    };
    let (plain, defaults, noise_only) = (scene(false, true), scene(true, true), scene(false, false));
    assert!(plain.iter().zip(&noise_only).filter(|(with, without)| with != without).count() > 1_000, "the scene must carry signal, not only noise (the noise alone is non-zero everywhere)");
    assert_eq!(plain, defaults);
}

/// H1c: the noise is drawn once per sample, whatever a front end does with `hear`.
#[test]
fn ch_14_noise_is_drawn_once_per_sample() {
    let spec = ChannelSpec { couplings: vec![], noise_dbfs: BTreeMap::from([(id("y"), -50.0)]) };
    let run_with = |fe: Option<Arc<dyn FrontEnd>>| {
        let medium = Medium::new();
        match fe {
            Some(fe) => medium.join_with_front_end(&run(), &id("y"), &spec, 3, R, Arc::new(Silent), joined("test.fe", fe, 0, 1)).unwrap(),
            None => medium.join(&run(), &id("y"), &spec, 3, R, Arc::new(Silent)).unwrap(),
        }
        (0..2_000i64).map(|k| medium.field(&id("y"), 0, 1.0e9, rx3(), tick(k * 1_000)).unwrap()).map(|(re, im)| (re.to_bits(), im.to_bits())).collect::<Vec<_>>()
    };
    let reference = run_with(None);
    assert!(reference.iter().any(|(re, _)| f64::from_bits(*re) != 0.0), "the noise is on");
    let never = run_with(Some(Fake::receiving(0, |_, _, _, _| Iq::ZERO)));
    let twice = run_with(Some(Fake::receiving(0, |_, f, _, air| {
        let _ = air.hear(f, 0);
        let _ = air.hear(f, 0);
        Iq::ZERO
    })));
    assert_eq!(never, reference, "a front end that never hears");
    assert_eq!(twice, reference, "a front end that hears twice");
}

/// A front end that records where it is asked to radiate.
struct Probe {
    asked: Mutex<Vec<(u16, RootInstant)>>,
}

impl FrontEnd for Probe {
    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>) {
        self.asked.lock().unwrap().push((port, rf.at()));
        out.extend(rf.tx(port, 0));
    }
}

/// H2 (model 2): `radiate` is called at the port's grid point `s_m = o + m·T` at or before `x = a − δ`, in lowest terms, and not at all before the grid's first point.
#[test]
fn ch_14_radiate_is_called_at_the_port_point() {
    let scene = |delay_ns: u64| {
        let probe = Arc::new(Probe { asked: Mutex::new(Vec::new()) });
        let spec = ChannelSpec { couplings: vec![coupling("x", 1, "y", 0, 0.0, delay_ns)], noise_dbfs: BTreeMap::new() };
        let medium = Medium::new();
        let tx = Lattice::new(vec![(Some(grid_of(5, 1_000, 3)), 1.0e9), (Some(grid_of(5, 1_000, 3)), 1.0e9)]);
        medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, tx, joined("test.probe", probe.clone(), 0, 2)).unwrap();
        medium.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent)).unwrap();
        (medium, probe)
    };
    let (medium, probe) = scene(0);
    for a in [tick(1_234), tick(1_004), tick(1_005), at(3_016, 3), tick(4)] {
        medium.field(&id("y"), 0, 1.0e9, rx3(), a).unwrap();
    }
    // x = 1234: m = floor(1229 * 3 / 1000) = 3, s_m = 5 + 3 * 1000/3 = 1005. x = 1004: m = 2, s_m = 5 + 2000/3. x = 1005: m = 3 exactly. x = 3016/3: m = 3. x = 4 is before the origin: not called.
    assert_eq!(*probe.asked.lock().unwrap(), vec![(1, tick(1_005)), (1, at(2_015, 3)), (1, tick(1_005)), (1, tick(1_005))]);
    // A delay of 7 ticks: a = 1012 gives x = 1005 and a = 1011 gives x = 1004.
    let (medium, probe) = scene(7);
    for a in [tick(1_012), tick(1_011)] {
        medium.field(&id("y"), 0, 1.0e9, rx3(), a).unwrap();
    }
    assert_eq!(*probe.asked.lock().unwrap(), vec![(1, tick(1_005)), (1, at(2_015, 3))]);
}

/// A front end that reads every channel at the depths 0, 1 and 4 when port 0 radiates, and records what it reads.
struct Reads {
    seen: Mutex<Vec<(u16, u32, Option<Tone>)>>,
}

impl FrontEnd for Reads {
    fn window(&self) -> u32 {
        4
    }

    fn radiate(&self, port: u16, rf: &Rf, _out: &mut Vec<Tone>) {
        if port == 0 {
            for c in 0..2 {
                for k in [0, 1, 4] {
                    self.seen.lock().unwrap().push((c, k, rf.tx(c, k)));
                }
            }
        }
    }
}

/// H3 (model 2): `rf.tx(c, k)` is channel c's own label `floor((s_m - o_c) / T_c) - k`, which for two channels of different periods is not port 0's label.
#[test]
fn ch_14_rf_tx_reads_the_label_k_back() {
    let reads = Arc::new(Reads { seen: Mutex::new(Vec::new()) });
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "y", 0, 0.0, 0)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    let tx = Lattice::new(vec![(Some(grid_of(0, 3, 1)), 1.0e9), (Some(grid_of(11, 7, 1)), 1.5e9)]);
    medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, tx, joined("test.reads", reads.clone(), 4, 2)).unwrap();
    medium.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent)).unwrap();
    let expect = |c: u16, s: i64, k: u32| {
        let (origin, period, f) = if c == 0 { (0, 3, 1.0e9) } else { (11, 7, 1.5e9) };
        let label = (s - origin).div_euclid(period) - i64::from(k);
        (label >= 0).then(|| {
            let (re, im) = lattice_value(i128::from(label));
            tone(re, im, f)
        })
    };
    // a = 100: m = 33, s_m = 99; the channel 1 labels are floor(88 / 7) - k = 12 - k.
    medium.field(&id("y"), 0, 1.0e9, rx3(), tick(100)).unwrap();
    // a = 2: m = 0, s_m = 0; channel 1 is before its origin and channel 0 has a label 0 at k = 0 only.
    medium.field(&id("y"), 0, 1.0e9, rx3(), tick(2)).unwrap();
    let mut want = Vec::new();
    for s in [99, 0] {
        for c in 0..2u16 {
            for k in [0u32, 1, 4] {
                want.push((c, k, expect(c, s, k)));
            }
        }
    }
    assert_eq!(*reads.seen.lock().unwrap(), want);
    assert!(want.iter().filter(|(_, _, tone)| tone.is_some()).count() > 6 && want.iter().any(|(_, _, tone)| tone.is_none()));
    assert_eq!(want[3], (1, 0, Some(tone(lattice_value(12).0, lattice_value(12).1, 1.5e9))), "channel 1 at k = 0 is label 12 (hand computed)");
}

/// H4 (compile): `hear(f, k)` is the field of a plain receiver `k` receive periods earlier, bit for bit, at instants with denominators 3 and 7; an instant that does not fit is the CH-4 failure, not a zero.
#[test]
fn ch_14_hear_reads_k_receive_samples_back() {
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "y", 0, -3.0, 0), coupling("x", 1, "y", 0, 2.0, 40)], noise_dbfs: BTreeMap::new() };
    let plain = Medium::new();
    plain.join(&run(), &id("x"), &spec, 0, R, two_ports()).unwrap();
    plain.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent)).unwrap();
    for (f, k) in [(1.0e9, 0u32), (1.0e9, 1), (1.0e9 + 500.0, 5), (1.0e9 - 30_000.0, 5)] {
        let with_hear = Medium::new();
        with_hear.join(&run(), &id("x"), &spec, 0, R, two_ports()).unwrap();
        let front_end: Arc<dyn FrontEnd> = match k {
            0 => Fake::receiving(5, |_, _, _, air| air.hear(1.0e9, 0)),
            1 => Fake::receiving(5, |_, _, _, air| air.hear(1.0e9, 1)),
            _ if f > 1.0e9 => Fake::receiving(5, |_, _, _, air| air.hear(1.0e9 + 500.0, 5)),
            _ => Fake::receiving(5, |_, _, _, air| air.hear(1.0e9 - 30_000.0, 5)),
        };
        with_hear.join_with_front_end(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), joined("test.hear", front_end, 5, 1)).unwrap();
        for a in [at(100_003, 3), at(70_001, 7), tick(99_999)] {
            // a - k * 1000/3 over the common denominator 3 * a.den.
            let earlier = at(a.num * 3 - i128::from(k) * 1_000 * a.den, a.den * 3);
            let want = plain.field(&id("y"), 0, f, rx3(), earlier).unwrap();
            let got = with_hear.field(&id("y"), 0, 1.0e9, rx3(), a).unwrap();
            assert_eq!((got.0.to_bits(), got.1.to_bits()), (want.0.to_bits(), want.1.to_bits()), "f {f}, k {k}, a {a:?}");
            assert!(want.0 != 0.0 || want.1 != 0.0, "the scene must carry signal");
        }
    }
    let overflow = Medium::new();
    overflow.join(&run(), &id("x"), &spec, 0, R, two_ports()).unwrap();
    overflow.join_with_front_end(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), joined("test.hear", Fake::receiving(5, |_, _, _, air| air.hear(1.0e9, 3)), 5, 1)).unwrap();
    // a - 3 periods of 1000/3 ticks is below i128::MIN here: the failure is true
    let error = overflow.field(&id("y"), 0, 1.0e9, rx3(), at(i128::MIN + 500, 1)).unwrap_err();
    assert_eq!(error, "sim.radios.y.frontend (test.hear) asked hear(1000000000, 3) at an instant that does not fit i128 root ticks (CH-4)");
    // and an instant whose result fits is not a failure because a product on the way is large: i128::MAX / 2 less nothing (k = 0), and less 3 periods of 1000/3
    for k in [0u32, 3] {
        let lone = Medium::new();
        let front_end: Arc<dyn FrontEnd> = if k == 0 { Fake::receiving(5, |_, _, _, air| air.hear(1.0e9, 0)) } else { Fake::receiving(5, |_, _, _, air| air.hear(1.0e9, 3)) };
        lone.join_with_front_end(&run(), &id("y"), &ChannelSpec::default(), 0, R, Arc::new(Silent), joined("test.hear", front_end, 5, 1)).unwrap();
        assert_eq!(lone.field(&id("y"), 0, 1.0e9, rx3(), at(i128::MAX / 2, 1)), Ok((0.0, 0.0)), "k {k}");
    }
}

/// The default window of a front end is zero: one that does not say reads nothing back.
#[test]
fn ch_14_the_default_window_is_zero() {
    assert_eq!(Plain.window(), 0);
}

/// H4b (compile): `hear` below the receiver's released floor, inside the window, is a CH-12 contract violation (a debug assert), not a MR-45.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "CH-12")]
fn ch_14_hear_below_the_floor_is_a_contract_violation() {
    let medium = loopback(Fake::receiving(4, |_, f, _, air| air.hear(f, 3)), 4, two_ports());
    let a = at(100_003, 3);
    // a - 2 periods: above a - 3 periods, so hear(f, 3) reads below the floor while hear(f, 2) would not.
    medium.release(&id("x"), Floor::From(at(a.num * 3 - 2 * 1_000 * a.den, a.den * 3)));
    let _ = medium.field(&id("x"), 0, 1.0e9, rx3(), a);
}

/// A front end that counts the entries of `radiate` whose `out` was not empty and the calls of `radiate`, and receives by hearing twice.
#[derive(Default)]
struct Fills {
    dirty: AtomicU64,
    calls: AtomicU64,
}

impl FrontEnd for Fills {
    fn radiate(&self, _port: u16, _rf: &Rf, out: &mut Vec<Tone>) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !out.is_empty() {
            self.dirty.fetch_add(1, Ordering::SeqCst);
        }
        out.push(tone(1.0, 0.0, 1.0e9));
        out.push(tone(0.0, 1.0, 1.0e9));
    }

    fn receive(&self, _channel: u16, f: f64, _rf: &Rf, air: &Air) -> Iq {
        air.hear(f, 0) + air.hear(f, 0)
    }
}

/// H5: `out` is empty at every `radiate`: one evaluation with two paths and two `hear`s is four calls and none sees what the one before left.
#[test]
fn ch_14_out_is_empty_before_radiate() {
    let fills = Arc::new(Fills::default());
    let medium = loopback(fills.clone(), 0, two_ports());
    for k in 0..500i64 {
        medium.field(&id("x"), 0, 1.0e9, rx3(), tick(10_000 + k * 1_000)).unwrap();
    }
    assert_eq!(fills.dirty.load(Ordering::SeqCst), 0);
    assert_eq!(fills.calls.load(Ordering::SeqCst), 500 * 4);
}

/// H6: the failures of a front end, the order of its checks and the words of each (MR-45 gets them from `field`), however the front end treats the return value.
#[test]
fn ch_14_a_failure_is_latched_for_the_evaluation() {
    const P: &str = "sim.radios.x.frontend (test.fe) ";
    let a = at(100_003, 3);
    let run_with = |fe: Arc<Fake>| loopback(fe, 4, two_ports()).field(&id("x"), 0, 1.0e9, rx3(), a);
    let radiating = |radiate: RadiateFn| run_with(Fake::radiating(4, radiate));
    let receiving = |receive: ReceiveFn| run_with(Fake::receiving(4, receive));
    // the channels and the window
    assert_eq!(
        radiating(|_, rf, _| {
            let _ = rf.tx(2, 0);
        }),
        Err(format!("{P}read tx(2, 0), beyond its 2 transmit channels"))
    );
    assert!(
        radiating(|_, rf, _| {
            let _ = rf.tx(1, 4);
        })
        .is_ok(),
        "k = window is inside"
    );
    assert!(
        radiating(|_, rf, _| {
            let _ = rf.tx(1, 0);
        })
        .is_ok()
    );
    assert_eq!(
        radiating(|_, rf, _| {
            let _ = rf.tx(0, 5);
        }),
        Err(format!("{P}read tx(0, 5), beyond its window 4"))
    );
    assert!(receiving(|_, f, _, air| air.hear(f, 4)).is_ok(), "hear(f, window) is inside");
    assert_eq!(receiving(|_, f, _, air| air.hear(f, 5)), Err(format!("{P}asked hear(1000000000, 5), beyond its window 4")));
    // values that are not finite, in the band and far outside it, and a frequency that is not
    assert_eq!(radiating(|_, _, out| out.push(tone(f64::NAN, 0.0, 1.0e9))), Err(format!("{P}gave a non-finite tone at port 0")));
    assert_eq!(radiating(|_, _, out| out.push(tone(0.0, f64::INFINITY, 5.0e12))), Err(format!("{P}gave a non-finite tone at port 0")));
    assert_eq!(radiating(|_, _, out| out.push(tone(1.0, 0.0, f64::NAN))), Err(format!("{P}gave a non-finite tone at port 0")));
    assert_eq!(receiving(|_, _, _, air| air.hear(f64::NAN, 0)), Err(format!("{P}asked hear(NaN, 0)")));
    assert_eq!(receiving(|_, _, _, _| Iq { re: f64::NAN, im: 0.0 }), Err(format!("{P}gave a non-finite value on receive channel 0")));
    assert_eq!(receiving(|_, _, _, _| Iq { re: 0.0, im: f64::INFINITY }), Err(format!("{P}gave a non-finite value on receive channel 0")));
    // a value thrown away does not clear the mistake
    assert_eq!(
        radiating(|_, rf, _| {
            let _ = rf.tx(9, 0);
        }),
        Err(format!("{P}read tx(9, 0), beyond its 2 transmit channels"))
    );
    assert_eq!(
        receiving(|_, f, _, air| {
            let _ = air.hear(f, 5);
            Iq::ZERO
        }),
        Err(format!("{P}asked hear(1000000000, 5), beyond its window 4"))
    );
    // the first mistake wins
    assert_eq!(
        radiating(|_, rf, _| {
            let _ = rf.tx(2, 0);
            let _ = rf.tx(0, 5);
        }),
        Err(format!("{P}read tx(2, 0), beyond its 2 transmit channels"))
    );
    assert_eq!(
        receiving(|_, f, _, air| {
            let _ = air.hear(f, 5);
            Iq { re: f64::NAN, im: 0.0 }
        }),
        Err(format!("{P}asked hear(1000000000, 5), beyond its window 4"))
    );
    // hear(f, window + 1) is a MR-45 even at the floor of window samples back, where a CH-12 assert would otherwise fire
    let medium = loopback(Fake::receiving(4, |_, f, _, air| air.hear(f, 5)), 4, two_ports());
    medium.release(&id("x"), Floor::From(at(a.num * 3 - 4 * 1_000 * a.den, a.den * 3)));
    assert_eq!(medium.field(&id("x"), 0, 1.0e9, rx3(), a), Err(format!("{P}asked hear(1000000000, 5), beyond its window 4")));
}

/// H7: one latch serves the nested calls: a mistake of the sender's `radiate` inside the receiver's `hear` is the evaluation's mistake, though the receiver drops the value.
#[test]
fn ch_14_the_latch_is_shared_by_the_nested_calls() {
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "y", 0, 0.0, 0)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    let sender = Fake::radiating(0, |_, rf, _| {
        let _ = rf.tx(9, 0);
    });
    let receiver = Fake::receiving(0, |_, f, _, air| {
        let _ = air.hear(f, 0);
        Iq::ZERO
    });
    medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, two_ports(), joined("test.sender", sender, 0, 2)).unwrap();
    medium.join_with_front_end(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), joined("test.receiver", receiver, 0, 1)).unwrap();
    assert_eq!(medium.field(&id("y"), 0, 1.0e9, rx3(), tick(1_000)), Err("sim.radios.x.frontend (test.sender) read tx(9, 0), beyond its 2 transmit channels".to_owned()));
}

/// H7b: a tone that is finite can still make the received sum overflow: the evaluation fails on the front end whose tone did it, at that port, whether the receiver has a front end or not, and a sum that stays finite is untouched.
#[test]
fn ch_14_a_tone_that_overflows_the_sum_fails_the_evaluation() {
    const P: &str = "sim.radios.x.frontend (test.fe) gave a tone at port ";
    const SUFFIX: &str = " that makes the received sum not finite";
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "y", 0, 0.0, 0), coupling("x", 1, "y", 0, 0.0, 0)], noise_dbfs: BTreeMap::new() };
    let field = |radiate: RadiateFn, front_end_receiver: bool| {
        let medium = Medium::new();
        medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, two_ports(), joined("test.fe", Fake::radiating(0, radiate), 0, 2)).unwrap();
        if front_end_receiver {
            medium.join_with_front_end(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), joined("test.rx", Arc::new(PlainWindow1), 1, 1)).unwrap();
        } else {
            medium.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent)).unwrap();
        }
        medium.field(&id("y"), 0, 1.0e9, rx3(), tick(10_000))
    };
    let huge: RadiateFn = |_, _, out| {
        out.push(tone(1.7e308, 0.0, 1.0e9));
        out.push(tone(1.7e308, 0.0, 1.0e9));
    };
    // a receiver without a front end: the second tone of port 0 overflows the sum (before, a NaN that the Mock quantized to 0)
    assert_eq!(field(huge, false), Err(format!("{P}0{SUFFIX}")));
    // the port is the one whose tone did it: each port's tone fits alone, the second port's makes the sum overflow
    assert_eq!(field(|_, _, out| out.push(tone(1.7e308, 0.0, 1.0e9)), false), Err(format!("{P}1{SUFFIX}")));
    // a receiver with a front end gets the same failure (the value `receive` returns is checked as before)
    assert_eq!(field(huge, true), Err(format!("{P}0{SUFFIX}")));
    // a large sum that fits is a value, not a failure
    let (re, im) = field(|_, _, out| out.push(tone(0.5e308, 0.0, 1.0e9)), false).unwrap();
    assert!(re.is_finite() && im.is_finite() && re.abs() > 0.9e308, "{re} {im}");
    // a tone outside the band does not count, so it cannot overflow the sum
    assert_eq!(field(|_, _, out| out.push(tone(1.7e308, 0.0, 5.0e12)), false), Ok((0.0, 0.0)));
}

/// A self-loopback front end that calls back into the medium from inside `receive` and `radiate`, counts them and records what it reads.
struct Nest {
    medium: Arc<Medium>,
    receives: AtomicU64,
    radiates: AtomicU64,
    seen: Mutex<Vec<(u16, u16, Option<Tone>)>>,
}

impl FrontEnd for Nest {
    fn radiate(&self, port: u16, rf: &Rf, _out: &mut Vec<Tone>) {
        self.radiates.fetch_add(1, Ordering::SeqCst);
        assert!(self.medium.has_joined(&id("x")), "the medium answers inside radiate");
        for c in 0..2 {
            self.seen.lock().unwrap().push((port, c, rf.tx(c, 0)));
        }
    }

    fn receive(&self, _channel: u16, f: f64, _rf: &Rf, air: &Air) -> Iq {
        self.receives.fetch_add(1, Ordering::SeqCst);
        assert!(self.medium.has_joined(&id("x")), "the medium answers inside receive");
        air.hear(f, 0)
    }
}

/// H8: a loopback `receive -> hear -> radiate` in one instance returns (no lock of the medium is held while user code runs), `receive` runs once and `radiate` once per path, and what `radiate` reads is
/// the model-2 value at the port's grid point (not at `x`).
#[test]
fn ch_14_the_lock_is_not_held_in_user_code() {
    let (done, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let medium = Medium::new();
        let nest = Arc::new(Nest { medium: medium.clone(), receives: AtomicU64::new(0), radiates: AtomicU64::new(0), seen: Mutex::new(Vec::new()) });
        let spec = ChannelSpec { couplings: vec![coupling("x", 0, "x", 0, 0.0, 0), coupling("x", 1, "x", 0, 0.0, 0)], noise_dbfs: BTreeMap::new() };
        medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, two_ports(), joined("test.nest", nest.clone(), 0, 2)).unwrap();
        let field = medium.field(&id("x"), 0, 1.0e9, rx3(), tick(110));
        let _ = done.send((field, nest.receives.load(Ordering::SeqCst), nest.radiates.load(Ordering::SeqCst), nest.seen.lock().unwrap().clone()));
    });
    let (field, receives, radiates, seen) = receiver.recv_timeout(std::time::Duration::from_secs(5)).expect("the loopback returned: no lock was held across user code");
    assert!(field.is_ok());
    assert_eq!((receives, radiates), (1, 2));
    // a = 110: port 0 (T = 3) radiates at s = 108 and reads channel 0 at label 36 and channel 1 at floor(108 / 7) = 15; port 1 (T = 7) radiates at s = 105: labels 35 and 15.
    let value = |label: i128, f: f64| {
        let (re, im) = lattice_value(label);
        Some(tone(re, im, f))
    };
    assert_eq!(seen, vec![(0, 0, value(36, 1.0e9)), (0, 1, value(15, 1.0e9)), (1, 0, value(35, 1.0e9)), (1, 1, value(15, 1.0e9))]);
}

/// H9: the horizon of a radio with a front end is the least of every port's paths and its own receive floor, whichever channel is asked.
#[test]
fn ch_12_the_horizon_of_a_front_end_radio() {
    let scene = || {
        let spec = ChannelSpec { couplings: vec![coupling("x", 1, "y", 0, 0.0, 7)], noise_dbfs: BTreeMap::new() };
        let medium = Medium::new();
        medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, two_ports(), joined("test.plain", Arc::new(Plain), 0, 2)).unwrap();
        medium.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent)).unwrap();
        medium
    };
    let (x, y) = (id("x"), id("y"));
    // (iii) first, on a medium of its own (a floor only rises): the front end's radio has promised nothing.
    let medium = scene();
    medium.release(&y, Floor::From(tick(2_000)));
    assert_eq!(medium.horizon(&x, 0), Floor::Unknown);
    assert_eq!(medium.horizon(&x, 1), Floor::Unknown);
    // (i) its own floor is the least: both channels, though channel 0 has no coupling.
    let medium = scene();
    medium.release(&y, Floor::From(tick(2_000)));
    medium.release(&x, Floor::From(tick(500)));
    assert_eq!(medium.horizon(&x, 0), Floor::From(tick(500)));
    assert_eq!(medium.horizon(&x, 1), Floor::From(tick(500)));
    // (ii) its own floor above the receiver's less the path: the path binds.
    medium.release(&x, Floor::From(tick(5_000)));
    assert_eq!(medium.horizon(&x, 0), Floor::From(tick(1_993)));
    assert_eq!(medium.horizon(&x, 1), Floor::From(tick(1_993)));
    // (iv) the receiver and the radio itself will never read: nothing is kept for them; one of them still reading keeps the least.
    medium.release(&x, Floor::Never);
    assert_eq!(medium.horizon(&x, 0), Floor::From(tick(1_993)));
    medium.release(&y, Floor::Never);
    assert_eq!(medium.horizon(&x, 0), Floor::Never);
    assert_eq!(medium.horizon(&x, 1), Floor::Never);
    // a radio without a front end still counts its channel's paths only
    let plain = Medium::new();
    let spec = ChannelSpec { couplings: vec![coupling("x", 1, "y", 0, 0.0, 7)], noise_dbfs: BTreeMap::new() };
    plain.join(&run(), &x, &spec, 0, R, two_ports()).unwrap();
    plain.join(&run(), &y, &spec, 0, R, Arc::new(Silent)).unwrap();
    plain.release(&y, Floor::From(tick(2_000)));
    assert_eq!(plain.horizon(&x, 0), Floor::Never);
    assert_eq!(plain.horizon(&x, 1), Floor::From(tick(1_993)));
}

/// H12: a receiver with a front end is asked for its value even when no path reaches it.
#[test]
fn ch_14_receive_is_called_without_paths() {
    let calls = Arc::new(AtomicU64::new(0));
    struct Constant025(Arc<AtomicU64>);
    impl FrontEnd for Constant025 {
        fn receive(&self, _channel: u16, _f: f64, _rf: &Rf, _air: &Air) -> Iq {
            self.0.fetch_add(1, Ordering::SeqCst);
            Iq { re: 0.25, im: 0.0 }
        }
    }
    let spec = ChannelSpec::default();
    let medium = Medium::new();
    medium.join_with_front_end(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), joined("test.const", Arc::new(Constant025(calls.clone())), 0, 1)).unwrap();
    assert_eq!(medium.field(&id("y"), 0, 1.0e9, rx3(), tick(1_000)), Ok((0.25, 0.0)));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(medium.has_front_end());
    let none = Medium::new();
    none.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent)).unwrap();
    assert!(!none.has_front_end());
}

fn model_make(params: &JsonValue, _context: &FrontEndContext) -> Result<Box<dyn FrontEnd>, String> {
    let mode = params["mode"].as_str().unwrap_or("honest").to_owned();
    if mode == "make_error" {
        return Err("boom".to_owned());
    }
    let mut window = params["window"].as_u64().unwrap_or(4) as u32;
    if mode == "windows_differ" {
        // an impure `make`: the first instance has no window, the second the largest
        window = if WINDOWS_MADE.fetch_add(1, Ordering::SeqCst) % 2 == 0 { 0 } else { 65_536 };
    }
    Ok(Box::new(Model {
        mode,
        window,
        counter: AtomicU64::new(0),
        memo: Mutex::new(BTreeMap::new()),
        channel_memo: Mutex::new(BTreeMap::new()),
        instance: RECORD_INSTANCES.fetch_add(1, Ordering::SeqCst),
    }))
}

fn model_impl() -> StageImpl {
    StageImpl { id: "test.model".to_owned(), hash: "test.model 1".to_owned(), make: Make::FrontEnd(model_make) }
}

static RECORD_INSTANCES: AtomicU64 = AtomicU64::new(0);
static WINDOWS_MADE: AtomicU64 = AtomicU64::new(0);
type Event = (u64, &'static str, u16, i128, i128, u64);
static RECORDED: Mutex<Vec<Event>> = Mutex::new(Vec::new());

/// A front end whose faults are picked by `params.mode`; "honest" reads at every depth up to its window.
struct Model {
    mode: String,
    window: u32,
    counter: AtomicU64,
    memo: Mutex<BTreeMap<(i128, i128, u16), Iq>>,
    channel_memo: Mutex<BTreeMap<(i128, i128, u64), Iq>>,
    instance: u64,
}

impl FrontEnd for Model {
    fn window(&self) -> u32 {
        self.window
    }

    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>) {
        if self.mode == "record" {
            RECORDED.lock().unwrap().push((self.instance, "radiate", port, 0, 0, 0));
        }
        out.extend(rf.tx(port, 0));
        match self.mode.as_str() {
            "honest" => out.extend(rf.tx((port + 1) % 4, self.window)),
            "windows_differ" if self.window > 0 => out.extend(rf.tx(3, self.window)),
            "tx_beyond_window" => out.extend(rf.tx(0, self.window + 1)),
            "tx_beyond_channels" => out.extend(rf.tx(4, 0)),
            "nan_tone" | "silent_nan_tone" => out.push(tone(f64::NAN, 0.0, 1.0e9)),
            "silent_tx_beyond_channels" => out.extend(rf.tx(4, 0)),
            "silent_counting" => out.extend(rf.tx(port, 0).map(|t| Tone::new(t.value * (1.0 + self.counter.fetch_add(1, Ordering::SeqCst) as f64 * 1.0e-3), t.frequency_hz))),
            _ => {}
        }
    }

    fn receive(&self, channel: u16, f: f64, rf: &Rf, air: &Air) -> Iq {
        match self.mode.as_str() {
            "honest" => air.hear(f, 0) + air.hear(f, self.window) * 0.5 + rf.tx(0, self.window).map_or(Iq::ZERO, |t| t.value),
            "counting" => air.hear(f, 0) * (1.0 + self.counter.fetch_add(1, Ordering::SeqCst) as f64 * 1.0e-3),
            "memo_without_frequency" => {
                let key = (rf.at().num, rf.at().den, channel);
                if let Some(value) = self.memo.lock().unwrap().get(&key).copied() {
                    return value;
                }
                let value = air.hear(f, 0);
                self.memo.lock().unwrap().insert(key, value);
                value
            }
            "memo_without_channel" => {
                let key = (rf.at().num, rf.at().den, f.to_bits());
                if let Some(value) = self.channel_memo.lock().unwrap().get(&key).copied() {
                    return value;
                }
                let value = air.hear(f, 0);
                self.channel_memo.lock().unwrap().insert(key, value);
                value
            }
            // a model whose `receive` never hears: only a reader without a front end calls its `radiate`
            mode if mode.starts_with("silent_") => Iq::ZERO,
            "hear_beyond_window" => air.hear(f, self.window + 1),
            "receive_nan" => Iq { re: f64::NAN, im: 0.0 },
            "record" => {
                let event = |what| (self.instance, what, channel, rf.at().num, rf.at().den, f.to_bits());
                RECORDED.lock().unwrap().push(event("enter"));
                let value = air.hear(f, 0);
                RECORDED.lock().unwrap().push(event("exit"));
                value
            }
            _ => air.hear(f, 0),
        }
    }
}

/// H10: `check` of a front end: an honest one passes, hidden state, a memo that forgets the frequency, a read outside the window or the channels, a non-finite output and a window above 65 536 do not; the
/// check's own run is two instances in two different orders, two frequencies at one instant, and a loopback in which `receive` calls `hear` which calls `radiate`.
#[test]
fn stage_check_a_front_end() {
    const P: &str = "test.model: sim.radios.check.frontend (test.model) ";
    let check = |params: JsonValue| stage::check(&model_impl(), &params);
    assert_eq!(check(json!({"mode": "honest"})), Ok(()));
    assert_eq!(check(json!({"mode": "honest", "window": 0})), Ok(()));
    assert_eq!(check(json!({"mode": "honest", "window": 65_536})), Ok(()), "65536 is the largest window");
    assert_eq!(check(json!({"mode": "honest", "window": 65_537})), Err("test.model: asks for window 65537, above 65536".to_owned()));
    WINDOWS_MADE.store(0, Ordering::SeqCst);
    for mode in ["counting", "memo_without_frequency", "memo_without_channel", "windows_differ"] {
        let error = check(json!({"mode": mode})).expect_err(&format!("{mode} must be refused"));
        assert!(error.starts_with("test.model: the value at ") && error.ends_with(" Hz depends on the order of evaluation"), "{mode}: {error}");
        assert!(error.contains(" on receive channel "), "{error}");
    }
    assert_eq!(check(json!({"mode": "tx_beyond_window"})), Err(format!("{P}read tx(0, 5), beyond its window 4")));
    assert_eq!(check(json!({"mode": "tx_beyond_channels"})), Err(format!("{P}read tx(4, 0), beyond its 4 transmit channels")));
    let error = check(json!({"mode": "hear_beyond_window"})).unwrap_err();
    assert!(error.starts_with(&format!("{P}asked hear(")) && error.ends_with(", 5), beyond its window 4"), "{error}");
    assert_eq!(check(json!({"mode": "nan_tone"})), Err(format!("{P}gave a non-finite tone at port 0")));
    // C-1: the check's plain receiver hears all four ports, so a model whose `receive` never calls `hear` is still checked
    assert_eq!(check(json!({"mode": "silent_tx_beyond_channels"})), Err(format!("{P}read tx(4, 0), beyond its 4 transmit channels")));
    assert_eq!(check(json!({"mode": "silent_nan_tone"})), Err(format!("{P}gave a non-finite tone at port 0")));
    let error = check(json!({"mode": "silent_counting"})).unwrap_err();
    assert!(error.starts_with("test.model: the value at ") && error.contains(" on the plain radio's receive channel ") && error.ends_with(" Hz depends on the order of evaluation"), "{error}");
    let error = check(json!({"mode": "receive_nan"})).unwrap_err();
    assert!(error.starts_with(&format!("{P}gave a non-finite value on receive channel ")), "{error}");
    assert_eq!(check(json!({"mode": "make_error"})), Err("boom".to_owned()), "a refusal of `make` is returned as it is");

    // What the check itself did, from the events of a recording model.
    RECORDED.lock().unwrap().clear();
    assert_eq!(check(json!({"mode": "record"})), Ok(()));
    let events = RECORDED.lock().unwrap().clone();
    let mut instances: Vec<u64> = events.iter().map(|event| event.0).collect();
    instances.dedup();
    instances.sort_unstable();
    instances.dedup();
    assert_eq!(instances.len(), 2, "two instances were evaluated");
    let enters = |instance: u64| events.iter().filter(|event| event.0 == instance && event.1 == "enter").map(|event| (event.2, event.3, event.4, event.5)).collect::<Vec<_>>();
    let (first, second) = (enters(instances[0]), enters(instances[1]));
    assert_eq!((first.len(), second.len()), (1024, 1024), "256 instants, two receive channels, two frequencies");
    assert_ne!(first, second, "the two instances were asked in different orders");
    let mut sorted = (first.clone(), second.clone());
    sorted.0.sort_unstable_by_key(|e| (e.0, e.1, e.2, e.3));
    sorted.1.sort_unstable_by_key(|e| (e.0, e.1, e.2, e.3));
    assert_eq!(sorted.0, sorted.1, "the same inputs in both orders");
    let two_frequencies = first.iter().any(|a| first.iter().any(|b| (a.0, a.1, a.2) == (b.0, b.1, b.2) && a.3 != b.3));
    assert!(two_frequencies, "one instant was asked at two frequencies");
    let (mut depth, mut loopback) = (0, 0);
    for event in &events {
        match event.1 {
            "enter" => depth += 1,
            "exit" => depth -= 1,
            _ if depth > 0 => loopback += 1,
            _ => {}
        }
    }
    assert!(loopback > 0, "a `radiate` ran inside a `receive` (the loopback)");
}
