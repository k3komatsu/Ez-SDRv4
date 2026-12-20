use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ezsdr_kernel::binding::{AdmissionCheck, CheckStage};
use ezsdr_kernel::id::RunId;
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::time::Rational;
use ezsdr_sim::SimRng;
use ezsdr_sim::channel::{self, ChannelCheck, ChannelSpec, Coupling, Floor, Medium, Radiated, RootInstant, RxGrid, Transmitter, TxGrid};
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
    fn radiated(&self, channel: u16, at: RootInstant) -> Option<Radiated> {
        self.asked.lock().unwrap().push((channel, at.num, at.den));
        let tick = at.sample_at_or_before(0, Rational::new(1, 1).unwrap());
        (tick >= 0).then(|| Radiated { re: tick as f64 + f64::from(channel), im: -(tick as f64), frequency_hz: self.frequency_hz })
    }

    fn grid(&self, _channel: u16) -> Option<TxGrid> {
        Some(unit_tx_grid())
    }
}

struct Silent;

impl Transmitter for Silent {
    fn radiated(&self, _channel: u16, _at: RootInstant) -> Option<Radiated> {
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
    fn radiated(&self, channel: u16, _at: RootInstant) -> Option<Radiated> {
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
    fn radiated(&self, channel: u16, at: RootInstant) -> Option<Radiated> {
        let (grid, frequency) = self.channels.get(usize::from(channel)).copied().expect("a channel");
        let Some(grid) = grid else {
            self.asked.lock().unwrap().push((channel, i128::MIN));
            return Some(Radiated { re: 1.0, im: 0.0, frequency_hz: frequency });
        };
        let numerator = (at.num * grid.origin.den - grid.origin.num * at.den) * i128::from(grid.period.den());
        let denominator = at.den * grid.origin.den * i128::from(grid.period.num());
        let m = numerator.div_euclid(denominator);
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
    let (re, im) = medium.field(&id("b"), 0, 1.0e9, receive, RootInstant::tick(1_000));
    let expected_re = 90.0 + 1_001.0 + 1_000.0;
    let expected_im = -90.0 - 1_000.0 - 1_000.0;
    assert!((re - expected_re).abs() < 1e-6, "{re} vs {expected_re}");
    assert!((im - expected_im).abs() < 1e-6, "{im} vs {expected_im}");
    assert!(c.asked.lock().unwrap().iter().any(|(ch, num, den)| *ch == 0 && *num == 1_000 && *den == 1));
    assert!(d.asked.lock().unwrap().iter().any(|(ch, num, den)| *ch == 0 && *num == 1_000 && *den == 1), "one f64 step off the receiver's frequency is asked, and heard");

    let (re1, im1) = medium.field(&id("b"), 1, 1.0e9, receive, RootInstant::tick(50));
    let six = 10f64.powf(6.0 / 20.0);
    assert_eq!((re1, im1), (six * 50.0, -six * 50.0), "f == f_r and no delay: bit for bit");

    let (re_tuned, im_tuned) = medium.field(&id("b"), 0, 2.0e9, receive, RootInstant::tick(1_000));
    assert_eq!((re_tuned, im_tuned), (1_000.0, -1_000.0), "tuned to 2 GHz only c is heard");

    let (before, before_im) = medium.field(&id("b"), 0, 1.0e9, receive, RootInstant::tick(50));
    assert!((before - (51.0 + 50.0)).abs() < 1e-6, "before: {before} vs {}", 51.0 + 50.0);
    assert!((before_im + 100.0).abs() < 1e-6, "before imaginary: {before_im}");
    assert_eq!(medium.field(&id("a"), 0, 1.0e9, receive, RootInstant::tick(5)), (0.0, 0.0));
}

#[test]
fn ch_04_a_delay_rounds_up_to_a_root_tick() {
    let spec = ChannelSpec { couplings: vec![coupling("a", 0, "a", 0, 0.0, 1)], noise_dbfs: BTreeMap::new() };
    let medium = Medium::new();
    let a = Ramp::new(1.0e9);
    medium.join(&run(), &id("a"), &spec, 0, 250_000_000, a.clone()).unwrap();
    let _ = medium.field(&id("a"), 0, 1.0e9, rx_grid(), RootInstant::tick(10));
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

    let (re, im) = medium.field(&id("b"), 0, 1.0e9, rx_grid(), RootInstant::tick(1_000));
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

    let (re, im) = medium.field(&id("b"), 0, 1.0e9, rx_grid(), RootInstant::tick(0));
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
        let out = medium.field(&id("rx"), 0, f_r, receive, RootInstant::tick(1_000_000));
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
        let out = medium.field(&id("rx"), 0, f_r, RxGrid { period, delay_samples: 0 }, a);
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
    let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(100));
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
    let out = medium.field(&id("rx"), 0, 1.0e9, RxGrid { period, delay_samples: 0 }, a);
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
    let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, a);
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
    let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, a);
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
        medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(0))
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
    let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(10));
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
        let out = medium.field(&id("rx"), 0, f_r, RxGrid { period: tr, delay_samples: 0 }, a);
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
        let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(100));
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
    let out = medium.field(&id("rx"), 0, f_r, RxGrid { period, delay_samples: 0 }, RootInstant::tick(1_000_500));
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
    let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(8_000_000_904));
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
    fn radiated(&self, _channel: u16, _at: RootInstant) -> Option<Radiated> {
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
    medium.field(&id("rx"), 0, f_r, RxGrid { period: rx_period, delay_samples: 0 }, at)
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
        let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(i64::try_from(d).unwrap() + 10));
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
                out.entry(*channel).or_default().push(medium.field(&id("b"), *channel, 1.0e9, rx_grid(), RootInstant::tick(0)));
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
    let _ = medium.field(&b, 0, 1.0e9, rx_grid(), RootInstant::tick(99));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "CH-12")]
fn ch_12_a_read_after_never_is_a_contract_violation() {
    let (medium, _, b, _) = path_medium();
    medium.release(&b, Floor::Never);
    let _ = medium.field(&b, 0, 1.0e9, rx_grid(), RootInstant::tick(1_000_000));
}

#[test]
fn ch_12_a_read_at_the_floor_and_a_read_with_no_floor_are_allowed() {
    let (medium, _, b, c) = path_medium();
    let _ = medium.field(&c, 0, 1.0e9, rx_grid(), RootInstant::tick(0));
    medium.release(&b, Floor::From(RootInstant::tick(100)));
    let _ = medium.field(&b, 0, 1.0e9, rx_grid(), RootInstant::tick(100));
    let _ = medium.field(&b, 0, 1.0e9, rx_grid(), at(201, 2));
}
