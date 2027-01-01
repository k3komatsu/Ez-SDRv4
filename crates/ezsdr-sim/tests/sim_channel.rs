use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ezsdr_kernel::binding::{AdmissionCheck, CheckStage};
use ezsdr_kernel::id::RunId;
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::time::Rational;
use ezsdr_sim::SimRng;
use ezsdr_sim::channel::{self, ChannelCheck, ChannelSpec, Coupling, Floor, Interpolation, Joined, Medium, Radiated, Receive, RootInstant, RxGrid, Transmitter, TxGrid};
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
        "noise_dbfs_at_0db_gain": { "b": -60.0 }
    })))
    .unwrap()
    .unwrap();
    assert_eq!(spec.couplings[0], coupling("a", 0, "b", 1, -6.0, 1000));
    assert_eq!(spec.couplings[1], coupling("b", 1, "b", 0, -40.0, 0));
    assert_eq!(spec.noise_dbfs_at_0db_gain[&id("b")], -60.0);
    assert!(channel::read(&env(json!({ "couplings": [], "noise_dbfs_at_0db_gain": {} }))).unwrap().is_some());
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
        json!({ "noise_dbfs_at_0db_gain": { "b": "loud" } }),
        json!({ "couplings": [["a", 0, "b", 0, 0.0, 0]] }),
        json!({ "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 400.5 }] }),
        json!({ "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": -400.5 }] }),
        json!({ "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0, "phase_deg": "x" }] }),
        json!({ "noise_dbfs_at_0db_gain": { "b": 100.5 } }),
        json!({ "noise_dbfs_at_0db_gain": { "b": -400.5 } }),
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
        "noise_dbfs_at_0db_gain": { "b": -50 }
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
        "noise_dbfs_at_0db_gain": { "z": -50 }
    });
    let violations = ChannelCheck.check(&unknown, &effective, &empty, CheckStage::Validate);
    let reasons: Vec<&str> = violations.iter().map(|v| v.reason.as_str()).collect();
    assert_eq!(
        reasons,
        [
            "CH-2: x names no resource of this Run; its resources are `a`, `b`",
            "CH-2: y names no resource of this Run; its resources are `a`, `b`",
            "CH-2: z names no resource of this Run; its resources are `a`, `b`",
        ]
    );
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
    assert_eq!(unordered_reasons, ["CH-2: y names no resource of this Run; its resources are `a`, `b`", "CH-2: z names no resource of this Run; its resources are `a`, `b`"]);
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
        noise_dbfs_at_0db_gain: BTreeMap::new(),
    };
    let medium = Medium::new();
    let a = Ramp::new(1.0e9);
    let c = Ramp::new(2.0e9);
    // the next f64 above 1 GHz: the transmitter's band overlaps the receiver's 1 MS/s band
    let d = Ramp::new(f64::from_bits(1.0e9_f64.to_bits() + 1));
    medium.join(&run(), &id("a"), &spec, 0, 1_000_000_000, a.clone(), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("b"), &spec, 0, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("c"), &spec, 0, 1_000_000_000, c.clone(), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("d"), &spec, 0, 1_000_000_000, d.clone(), Receive::ZeroOrderHold).unwrap();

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
    let spec = ChannelSpec { couplings: vec![coupling("a", 0, "a", 0, 0.0, 1)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    let a = Ramp::new(1.0e9);
    medium.join(&run(), &id("a"), &spec, 0, 250_000_000, a.clone(), Receive::ZeroOrderHold).unwrap();
    let _ = medium.field(&id("a"), 0, 1.0e9, rx_grid(), RootInstant::tick(10)).unwrap();
    assert_eq!(a.asked.lock().unwrap().as_slice(), &[(0, 9, 1)]);
}

#[test]
fn ch_04_b_two_couplings_with_the_same_ends_are_two_paths() {
    // CH-4: a two-tap channel costs nothing to allow, so both couplings count. A join
    // that keyed the paths by their ends, or skipped a duplicate, would read only one.
    let spec = ChannelSpec { couplings: vec![coupling("a", 0, "b", 0, -20.0, 100), coupling("a", 0, "b", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    let a = Ramp::new(1.0e9);
    medium.join(&run(), &id("a"), &spec, 0, 1_000_000_000, a.clone(), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("b"), &spec, 0, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();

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
    let spec = ChannelSpec { couplings: vec![coupling("a", 2, "b", 0, 0.0, 0), coupling("a", 0, "b", 0, 0.0, 0), coupling("a", 1, "b", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    let a = Fixed(vec![(1.0e16, 0.0), (1.0, 0.0), (-1.0e16, 0.0)]);
    medium.join(&run(), &id("a"), &spec, 0, 1_000_000_000, Arc::new(a), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("b"), &spec, 0, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();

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
        let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, 1_000_000_000, lattice.clone(), Receive::ZeroOrderHold).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
        let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, 1_000_000_000, lattice.clone(), Receive::ZeroOrderHold).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 6)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone(), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone(), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 1u64 << 40)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone(), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 1u64 << 52)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone(), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
        let spec = ChannelSpec { couplings: vec![c], noise_dbfs_at_0db_gain: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, 1_000_000_000, lattice.clone(), Receive::ZeroOrderHold).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 0), coupling("tx", 1, "rx", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, 1_000_000_000, lattice.clone(), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
        let spec = ChannelSpec { couplings: vec![c], noise_dbfs_at_0db_gain: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone(), Receive::ZeroOrderHold).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
        let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 1)], noise_dbfs_at_0db_gain: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone(), Receive::ZeroOrderHold).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 3)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone(), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 7_999_995_904)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone(), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, delay_ns)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, Arc::new(Constant { grid, frequency_hz: f }), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    // RF front end landed (CH-4, CH-8, CH-9). The constants were taken by running this
    // same body on the tree before C-1, and taken again when the noise came to follow the instant (CH-5). The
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
    let spec = ChannelSpec { couplings: vec![first, second, third], noise_dbfs_at_0db_gain: BTreeMap::from([(id("b"), -60.0)]) };
    let medium = Medium::new();
    medium.join(&run(), &id("a"), &spec, 0, r, Arc::new(Constant { grid, frequency_hz: 1.0e9 + 250_000.0 }), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("c"), &spec, 0, r, Arc::new(Constant { grid, frequency_hz: 1.0e9 - 125_000.0 }), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("b"), &spec, 0, r, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
    let mut got = Vec::new();
    for k in 0..64i64 {
        let (re, im) = medium.field(&id("b"), 0, 1.0e9, RxGrid { period: Rational::new(1_000, 1).unwrap(), delay_samples: 0 }, RootInstant::tick(k * 1_000)).unwrap();
        got.push((re.to_bits(), im.to_bits()));
    }
    let expected: Vec<(u64, u64)> = vec![
        (13826635232773710216, 13829190426502540933),
        (4604274682457527670, 13827275207891133898),
        (4602056891454093760, 4604916886525516291),
        (13828924770442523428, 4603898125889108201),
        (13826640650467586478, 13827385605407027726),
        (4605554925799330897, 13825928793671719280),
        (4604153847101445199, 4604917309838093735),
        (13827640122897602621, 4602567544781277601),
        (13826636269355867245, 13829182611125871493),
        (4604278502824707810, 13827261395227147554),
        (4602030306222821281, 4604914243045665982),
        (13828910747059066734, 4603898926343641430),
        (13826629575725885586, 13827388637556433572),
        (4605538237725561817, 13825954381245496287),
        (4604152576215297116, 4604920477888956519),
        (13827644732067505393, 4602575552282161273),
        (13826638519669528496, 13829187059931714570),
        (4604283251042876018, 13827277183136393378),
        (4602052922778646867, 4604914246293986367),
        (13828935829139822364, 4603901381658956831),
        (13826633862191172779, 13827367946735507643),
        (4605553622670578092, 13825945025388400377),
        (4604166530237788010, 4604916463150558082),
        (13827647365036022250, 4602568269867282556),
        (13826624303246656972, 13829181581932538138),
        (4604275572552909861, 13827265205609219664),
        (4602039838180645041, 4604903110096341079),
        (13828920992356609449, 4603892204003752353),
        (13826643816000544224, 13827381379497036843),
        (4605552902736407096, 13825928157549690805),
        (4604171168548930185, 4604909841466322063),
        (13827642354447703153, 4602576103421904171),
        (13826637522121236729, 13829189671892908590),
        (4604275479216073806, 13827286390535788237),
        (4602020414379405702, 4604911870708283667),
        (13828933041665001460, 4603901009642546794),
        (13826636488625224550, 13827388038179626467),
        (4605554081542242917, 13825959602113953471),
        (4604158187814444752, 4604910084914348996),
        (13827640237620334381, 4602570503713063213),
        (13826636350567831068, 13829199075453550576),
        (4604275213656397247, 13827270550466407984),
        (4602060321253546489, 4604914998512226674),
        (13828928281317991560, 4603899806882356375),
        (13826637683248442993, 13827383140228481404),
        (4605558728900451171, 13825936459526544585),
        (4604175113581933871, 4604914930589976882),
        (13827652284609443457, 4602569605403371469),
        (13826635526965053291, 13829187428225279862),
        (4604273692849319638, 13827272585888975261),
        (4602049386094320826, 4604910931160701791),
        (13828916703599890958, 4603899462938932909),
        (13826629497946051757, 13827389264077014568),
        (4605541972814228226, 13825941949350937675),
        (4604171137785255259, 4604912840822094103),
        (13827645697301836602, 4602570037900871286),
        (13826639847026358714, 13829185173353069920),
        (4604272216344322719, 13827278140363380707),
        (4602038949222919545, 4604911377645663797),
        (13828923247222396313, 4603897494870040593),
        (13826632700206783164, 13827392881354775601),
        (4605560491484620113, 13825951541023471206),
        (4604172155512524802, 4604911840151538024),
        (13827652529933178206, 4602577609885449985),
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
        let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, delay_ns)], noise_dbfs_at_0db_gain: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, r, lattice.clone(), Receive::ZeroOrderHold).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
        let out = medium.field(&id("rx"), 0, f, RxGrid { period, delay_samples: 0 }, RootInstant::tick(i64::try_from(d).unwrap() + 10)).unwrap();
        let want = rotate(lattice_value(10), psi);
        assert!((out.0 - want.0).abs() < 1e-9 && (out.1 - want.1).abs() < 1e-9, "R = {r}, f = {f:e}: got {out:?}, want {want:?} (ψ_ref {psi})");
        assert_eq!(lattice.asked(), vec![(0, 10)]);
    }
}

#[test]
fn ch_05_noise_has_its_power_its_seed_and_one_stream_per_receive_channel() {
    let spec = ChannelSpec { couplings: vec![], noise_dbfs_at_0db_gain: BTreeMap::from([(id("b"), -20.0)]) };
    let medium = |seed: u64| {
        let medium = Medium::new();
        medium.join(&run(), &id("b"), &spec, seed, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
        medium
    };
    let at = |m: &Medium, channel: u16, tick: i64| m.field(&id("b"), channel, 1.0e9, rx_grid(), RootInstant::tick(tick)).unwrap();
    let long: Vec<(f64, f64)> = {
        let m = medium(7);
        (0..100_000).map(|n| at(&m, 0, n * 1000)).collect()
    };
    let other: Vec<(f64, f64)> = {
        let m = medium(7);
        (0..100_000).map(|n| at(&m, 1, n * 1000)).collect()
    };
    let power: f64 = long.iter().map(|(re, im)| re * re + im * im).sum::<f64>() / 100_000.0;
    assert!((power - 0.01).abs() < 0.0005, "power {power}");
    let mean_re: f64 = long.iter().map(|(re, _)| re).sum::<f64>() / 100_000.0;
    assert!(mean_re.abs() < 0.002, "mean {mean_re}");
    let cross: f64 = long.iter().zip(&other).map(|(a, b)| a.0 * b.0 + a.1 * b.1).sum::<f64>() / 100_000.0;
    assert!(cross.abs() < 0.0002, "the two channels are correlated: {cross}");

    assert_ne!(at(&medium(7), 0, 0), at(&medium(8), 0, 0));

    // The noise is a function of the instant alone: order, repeats and what else was asked change nothing.
    let m = medium(7);
    assert_eq!(at(&m, 0, 90_000_000), long[90_000]);
    assert_eq!(at(&m, 1, 3000), other[3]);
    assert_eq!(at(&m, 0, 3000), long[3]);
    assert_eq!(at(&m, 0, 3000), long[3]);

    // CH-5: the pair at instant `t` is draws 2n and 2n + 1 (modulo 2^64) of the channel's stream, n = floor(t) in root ticks, a negative or fractional instant included.
    let sigma = (10f64.powf(-20.0 / 10.0) / 2.0).sqrt();
    // The stream's initial state (SE-6): the seed xor FNV-1a of its name.
    let key = 7 ^ "sim.channel/b/0".bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3));
    for (num, den, n) in [(0i128, 1i128, 0i64), (7001, 2, 3500), (-1, 2, -1), (-3000, 1, -3000), (3000, 1, 3000)] {
        let first = (n as u64).wrapping_mul(2);
        let [x1, x2] = [first, first.wrapping_add(1)].map(|i| ezsdr_sim::draw(key, i));
        let u1 = ((x1 >> 11) as f64 + 1.0) / (1u64 << 53) as f64;
        let u2 = (x2 >> 11) as f64 / (1u64 << 53) as f64;
        let r = (-2.0 * u1.ln()).sqrt();
        let angle = 2.0 * std::f64::consts::PI * u2;
        let got = m.field(&id("b"), 0, 1.0e9, rx_grid(), RootInstant { num, den }).unwrap();
        assert_eq!(got, (sigma * (r * angle.cos()), sigma * (r * angle.sin())), "{num}/{den}");
    }
}

#[test]
fn ch_01_the_old_noise_key_is_refused_naming_the_new_one() {
    let error = channel::read(&env(json!({ "noise_dbfs": { "b": -60.0 } }))).unwrap_err();
    assert_eq!(error, "CH-1: sim.channel.noise_dbfs is now noise_dbfs_at_0db_gain: the noise level at 0 dB receive gain, which the gain scales and the sample rate does not change");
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
    let spec = ChannelSpec { couplings: vec![coupling("a", 0, "b", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::from([(id("c"), -30.0)]) };
    let medium = Medium::new();
    assert!(medium.missing().is_empty());
    assert!(!medium.has_joined(&id("a")), "false before any join");
    medium.join(&run(), &id("a"), &spec, 1, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
    assert!(medium.has_joined(&id("a")) && !medium.has_joined(&id("b")));
    assert_eq!(medium.missing(), vec![id("b"), id("c")]);
    let refusals = [
        medium.join(&run(), &id("a"), &spec, 1, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold),
        medium.join(&RunId::from_string("other".to_owned()), &id("b"), &spec, 1, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold),
        medium.join(&run(), &id("b"), &ChannelSpec::default(), 1, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold),
        medium.join(&run(), &id("b"), &spec, 2, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold),
        medium.join(&run(), &id("b"), &spec, 1, 500_000_000, Arc::new(Silent), Receive::ZeroOrderHold),
    ];
    for refusal in refusals {
        assert!(refusal.unwrap_err().starts_with("CH-6: "));
    }
    medium.join(&run(), &id("b"), &spec, 1, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("c"), &spec, 1, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
    assert!(medium.missing().is_empty());
    assert!(Medium::new().join(&run(), &id("a"), &spec, 1, 0, Arc::new(Silent), Receive::ZeroOrderHold).unwrap_err().starts_with("CH-6: "));
    let far = ChannelSpec { couplings: vec![coupling("a", 0, "b", 0, 0.0, 1 << 62)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    assert_eq!(
        Medium::new().join(&run(), &id("a"), &far, 1, 2_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap_err(),
        "CH-6: a delay overflows the root",
        "2^62 ns at a 2 GHz root is 2^63 root ticks"
    );
    assert!(Medium::new().join(&run(), &id("a"), &far, 1, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).is_ok());

    // CH-6: "A refusal changes nothing." The same medium is reused after the refused
    // first join above, so a join that recorded the Run or the document before it
    // validated the paths would refuse the good join that follows as a later one.
    let reused = Medium::new();
    assert_eq!(reused.join(&run(), &id("a"), &far, 1, 2_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap_err(), "CH-6: a delay overflows the root");
    assert!(reused.missing().is_empty(), "a refused first join leaves the medium unjoined");
    reused.join(&run(), &id("a"), &spec, 1, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
        noise_dbfs_at_0db_gain: BTreeMap::new(),
    };
    let medium = Medium::new();
    for name in ["a", "b", "c"] {
        medium.join(&run(), &id(name), &spec, 0, 100_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("a", 0, "b", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    uncoupled.join(&run(), &id("a"), &spec, 0, 1_000_000_000, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "x", 0, 0.0, 0), coupling("x", 1, "x", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, tx, joined("test.fe", fe, window, 2), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![first, second, third], noise_dbfs_at_0db_gain: BTreeMap::from([(id("b"), -60.0)]) };
    let scene = |front_end: bool, paths: bool| {
        let spec = if paths { spec.clone() } else { ChannelSpec { couplings: vec![], noise_dbfs_at_0db_gain: spec.noise_dbfs_at_0db_gain.clone() } };
        let medium = Medium::new();
        let a = Lattice::new(vec![(Some(grid_of(30_000, 1_000, 1)), 1.0e9 + 250_000.0), (Some(grid_of(30_000, 1_000, 1)), 1.0e9 + 250_000.0)]);
        let c = Lattice::new(vec![(Some(grid_of(30_000, 1_000, 1)), 1.0e9 - 125_000.0)]);
        for (name, transmitter, channels) in [("a", a as Arc<dyn Transmitter>, 2), ("c", c, 1), ("b", Arc::new(Silent), 1)] {
            if front_end {
                medium.join_with_front_end(&run(), &id(name), &spec, 0, R, transmitter, joined("test.plain", Arc::new(PlainWindow1), 1, channels), Receive::ZeroOrderHold).unwrap();
            } else {
                medium.join(&run(), &id(name), &spec, 0, R, transmitter, Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![], noise_dbfs_at_0db_gain: BTreeMap::from([(id("y"), -50.0)]) };
    let run_with = |fe: Option<Arc<dyn FrontEnd>>| {
        let medium = Medium::new();
        match fe {
            Some(fe) => medium.join_with_front_end(&run(), &id("y"), &spec, 3, R, Arc::new(Silent), joined("test.fe", fe, 0, 1), Receive::ZeroOrderHold).unwrap(),
            None => medium.join(&run(), &id("y"), &spec, 3, R, Arc::new(Silent), Receive::ZeroOrderHold).unwrap(),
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
        let spec = ChannelSpec { couplings: vec![coupling("x", 1, "y", 0, 0.0, delay_ns)], noise_dbfs_at_0db_gain: BTreeMap::new() };
        let medium = Medium::new();
        let tx = Lattice::new(vec![(Some(grid_of(5, 1_000, 3)), 1.0e9), (Some(grid_of(5, 1_000, 3)), 1.0e9)]);
        medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, tx, joined("test.probe", probe.clone(), 0, 2), Receive::ZeroOrderHold).unwrap();
        medium.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "y", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    let tx = Lattice::new(vec![(Some(grid_of(0, 3, 1)), 1.0e9), (Some(grid_of(11, 7, 1)), 1.5e9)]);
    medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, tx, joined("test.reads", reads.clone(), 4, 2), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "y", 0, -3.0, 0), coupling("x", 1, "y", 0, 2.0, 40)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let plain = Medium::new();
    plain.join(&run(), &id("x"), &spec, 0, R, two_ports(), Receive::ZeroOrderHold).unwrap();
    plain.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
    for (f, k) in [(1.0e9, 0u32), (1.0e9, 1), (1.0e9 + 500.0, 5), (1.0e9 - 30_000.0, 5)] {
        let with_hear = Medium::new();
        with_hear.join(&run(), &id("x"), &spec, 0, R, two_ports(), Receive::ZeroOrderHold).unwrap();
        let front_end: Arc<dyn FrontEnd> = match k {
            0 => Fake::receiving(5, |_, _, _, air| air.hear(1.0e9, 0)),
            1 => Fake::receiving(5, |_, _, _, air| air.hear(1.0e9, 1)),
            _ if f > 1.0e9 => Fake::receiving(5, |_, _, _, air| air.hear(1.0e9 + 500.0, 5)),
            _ => Fake::receiving(5, |_, _, _, air| air.hear(1.0e9 - 30_000.0, 5)),
        };
        with_hear.join_with_front_end(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), joined("test.hear", front_end, 5, 1), Receive::ZeroOrderHold).unwrap();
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
    overflow.join(&run(), &id("x"), &spec, 0, R, two_ports(), Receive::ZeroOrderHold).unwrap();
    overflow.join_with_front_end(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), joined("test.hear", Fake::receiving(5, |_, _, _, air| air.hear(1.0e9, 3)), 5, 1), Receive::ZeroOrderHold).unwrap();
    // a - 3 periods of 1000/3 ticks is below i128::MIN here: the failure is true
    let error = overflow.field(&id("y"), 0, 1.0e9, rx3(), at(i128::MIN + 500, 1)).unwrap_err();
    assert_eq!(error, "sim.radios.y.frontend (test.hear) asked hear(1000000000, 3) at an instant that does not fit i128 root ticks (CH-4)");
    // and an instant whose result fits is not a failure because a product on the way is large: i128::MAX / 2 less nothing (k = 0), and less 3 periods of 1000/3
    for k in [0u32, 3] {
        let lone = Medium::new();
        let front_end: Arc<dyn FrontEnd> = if k == 0 { Fake::receiving(5, |_, _, _, air| air.hear(1.0e9, 0)) } else { Fake::receiving(5, |_, _, _, air| air.hear(1.0e9, 3)) };
        lone.join_with_front_end(&run(), &id("y"), &ChannelSpec::default(), 0, R, Arc::new(Silent), joined("test.hear", front_end, 5, 1), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "y", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    let sender = Fake::radiating(0, |_, rf, _| {
        let _ = rf.tx(9, 0);
    });
    let receiver = Fake::receiving(0, |_, f, _, air| {
        let _ = air.hear(f, 0);
        Iq::ZERO
    });
    medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, two_ports(), joined("test.sender", sender, 0, 2), Receive::ZeroOrderHold).unwrap();
    medium.join_with_front_end(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), joined("test.receiver", receiver, 0, 1), Receive::ZeroOrderHold).unwrap();
    assert_eq!(medium.field(&id("y"), 0, 1.0e9, rx3(), tick(1_000)), Err("sim.radios.x.frontend (test.sender) read tx(9, 0), beyond its 2 transmit channels".to_owned()));
}

/// H7b: a tone that is finite can still make the received sum overflow: the evaluation fails on the front end whose tone did it, at that port, whether the receiver has a front end or not, and a sum that stays finite is untouched.
#[test]
fn ch_14_a_tone_that_overflows_the_sum_fails_the_evaluation() {
    const P: &str = "sim.radios.x.frontend (test.fe) gave a tone at port ";
    const SUFFIX: &str = " that makes the received sum not finite";
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "y", 0, 0.0, 0), coupling("x", 1, "y", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let field = |radiate: RadiateFn, front_end_receiver: bool| {
        let medium = Medium::new();
        medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, two_ports(), joined("test.fe", Fake::radiating(0, radiate), 0, 2), Receive::ZeroOrderHold).unwrap();
        if front_end_receiver {
            medium.join_with_front_end(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), joined("test.rx", Arc::new(PlainWindow1), 1, 1), Receive::ZeroOrderHold).unwrap();
        } else {
            medium.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
        let spec = ChannelSpec { couplings: vec![coupling("x", 0, "x", 0, 0.0, 0), coupling("x", 1, "x", 0, 0.0, 0)], noise_dbfs_at_0db_gain: BTreeMap::new() };
        medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, two_ports(), joined("test.nest", nest.clone(), 0, 2), Receive::ZeroOrderHold).unwrap();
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
        let spec = ChannelSpec { couplings: vec![coupling("x", 1, "y", 0, 0.0, 7)], noise_dbfs_at_0db_gain: BTreeMap::new() };
        let medium = Medium::new();
        medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, two_ports(), joined("test.plain", Arc::new(Plain), 0, 2), Receive::ZeroOrderHold).unwrap();
        medium.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    let spec = ChannelSpec { couplings: vec![coupling("x", 1, "y", 0, 0.0, 7)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    plain.join(&run(), &x, &spec, 0, R, two_ports(), Receive::ZeroOrderHold).unwrap();
    plain.join(&run(), &y, &spec, 0, R, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    medium.join_with_front_end(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), joined("test.const", Arc::new(Constant025(calls.clone())), 0, 1), Receive::ZeroOrderHold).unwrap();
    assert_eq!(medium.field(&id("y"), 0, 1.0e9, rx3(), tick(1_000)), Ok((0.25, 0.0)));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(medium.has_front_end());
    let none = Medium::new();
    none.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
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
    StageImpl::new("test.model", "test.model 1", Make::FrontEnd(model_make))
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
        if self.mode == "needs_history" && rf.tx(port, self.window).is_none() {
            out.push(tone(f64::NAN, 0.0, 1.0e9));
        }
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
            "needs_history" => air.hear(f, self.window),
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
    // the instants lie far enough after the grids' start that a whole window is radiated behind every read, through the loopback too
    assert_eq!(check(json!({"mode": "needs_history", "window": 1000})), Ok(()));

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
    assert!(first.iter().all(|e| (f64::from_bits(e.3) - 1.0e9).abs() < 1.0e6), "both frequencies hear the check's carriers");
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

// ---- S2-1: the band-limiting kernel of a path (CH-15) ----
//
// R-K is the reference model: the window, the points and the kernel of the spec's formulas on exact rationals, written here and sharing no code with the crate.

/// The kernel's default (owner decision Q1, 2026-12-21): half-width in periods, Blackman.
const S2_H: i128 = 16;

fn gcd_i(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// An exact rational `n / d`, lowest terms, `d > 0`.
#[derive(Clone, Copy, Debug)]
struct Q(i128, i128);

fn q(n: i128, d: i128) -> Q {
    let g = gcd_i(n, d).max(1);
    let s = if d < 0 { -1 } else { 1 };
    Q(s * n / g, s * d / g)
}

impl Q {
    fn add(self, o: Q) -> Q {
        q(self.0 * o.1 + o.0 * self.1, self.1 * o.1)
    }
    fn sub(self, o: Q) -> Q {
        q(self.0 * o.1 - o.0 * self.1, self.1 * o.1)
    }
    fn mul(self, o: Q) -> Q {
        q(self.0 * o.0, self.1 * o.1)
    }
    fn div(self, o: Q) -> Q {
        q(self.0 * o.1, self.1 * o.0)
    }
    fn le(self, o: Q) -> bool {
        self.0 * o.1 <= o.0 * self.1
    }
    fn lt(self, o: Q) -> bool {
        self.0 * o.1 < o.0 * self.1
    }
    fn floor(self) -> i128 {
        self.0.div_euclid(self.1)
    }
    fn f(self) -> f64 {
        self.0 as f64 / self.1 as f64
    }
    fn abs(self) -> Q {
        Q(self.0.abs(), self.1)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum K {
    Zoh,
    Shrunk,
    Full,
}

/// One path as the reference sees it: the transmit grid `(origin, T_c)`, the receive grid `(T_r, D_rx)`, the delay in ticks, the least `D·T` over the ports that count, at a 1 GHz root.
#[derive(Clone, Copy)]
struct Pc {
    origin: Q,
    tc: Q,
    tr: Q,
    drx: i128,
    tau_p: i128,
    min_tau: Q,
}

const S2_ROOT: i128 = 1_000_000_000;

fn rk_window(p: &Pc) -> (Q, K) {
    let b = p.min_tau.add(q(p.tau_p, 1)).add(p.tr.mul(q(p.drx, 1)));
    let longer = if p.tc.le(p.tr) { p.tr } else { p.tc };
    let h = longer.mul(q(S2_H, 1));
    if b.lt(p.tc) {
        (q(0, 1), K::Zoh)
    } else if h.le(b) {
        (h, K::Full)
    } else {
        (b, K::Shrunk)
    }
}

/// `q` and every `n` (negative too) with `|x − s_n| ≤ w`, by scanning a range wider than the window.
fn rk_points(p: &Pc, a: Q, w: Q) -> (i128, Vec<i128>) {
    let x = a.sub(q(p.tau_p, 1));
    let qq = x.sub(p.origin).div(p.tc).floor();
    let reach = w.div(p.tc).floor() + 3;
    let points = (qq - reach..=qq + reach).filter(|&n| x.sub(p.origin.add(p.tc.mul(q(n, 1)))).abs().le(w)).collect();
    (qq, points)
}

fn s2_sinc(x: f64) -> f64 {
    if x == 0.0 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) }
}

fn s2_blackman(x: f64) -> f64 {
    let x = x.clamp(-1.0, 1.0);
    (0.42 + 0.5 * (std::f64::consts::PI * x).cos() + 0.08 * (2.0 * std::f64::consts::PI * x).cos()).max(0.0)
}

struct Ref {
    value: (f64, f64),
    /// The sum of the magnitudes of the terms, to scale a tolerance.
    scale: f64,
    kind: K,
    /// `N_p(a)`, the points that are read.
    read: Vec<i128>,
    /// Components that were on the receiver's frequency and grid (passed through).
    passed: usize,
    /// Whether any component was inside the gate.
    gated: bool,
}

type Comps<'a> = &'a dyn Fn(i128) -> Vec<(f64, f64, i128)>;

/// The field of one path at antenna instant `a` for a receiver on `f_r` hertz: `comps(n)` lists point `n`'s components `(re, im, hertz)`.
fn rk_field(p: &Pc, a: Q, f_r: i128, comps: Comps, gain: (f64, f64)) -> Ref {
    let (w, kind) = rk_window(p);
    let x = a.sub(q(p.tau_p, 1));
    let (qq, all) = rk_points(p, a, w);
    let d = x.sub(p.origin.add(p.tc.mul(q(qq, 1))));
    let (r, w_u) = (d.div(p.tc).f(), w.div(p.tc).f());
    let rho = p.tc.div(p.tr).f();
    let b0 = rho.min(1.0);
    let s: f64 = all
        .iter()
        .map(|&n| {
            let u = (qq - n) as f64 + r;
            b0 * s2_sinc(b0 * u) * s2_blackman(u / w_u)
        })
        .sum();
    let read: Vec<i128> = if kind == K::Zoh { vec![qq].into_iter().filter(|&n| n >= 0).collect() } else { all.iter().copied().filter(|&n| n >= 0).collect() };
    let mut out = Ref { value: (0.0, 0.0), scale: 0.0, kind, read: read.clone(), passed: 0, gated: false };
    for n in read {
        for (re, im, f) in comps(n) {
            let gate = ((f - f_r) as f64).abs() < 0.5 * (S2_ROOT as f64 / p.tc.f() + S2_ROOT as f64 / p.tr.f());
            if !gate {
                continue;
            }
            out.gated = true;
            // psi = ((f - f_r) t_n - f tau_p) / R, in cycles, exactly, then its fraction.
            let t_n = p.origin.add(p.tc.mul(q(n, 1))).add(q(p.tau_p, 1));
            let psi = t_n.mul(q(f - f_r, 1)).sub(q(f * p.tau_p, 1)).div(q(S2_ROOT, 1));
            let psi = psi.sub(q(psi.floor(), 1)).f();
            let (sin, cos) = (std::f64::consts::TAU * psi).sin_cos();
            let mut y = (re * cos - im * sin, re * sin + im * cos);
            let mut weight = 1.0;
            if kind != K::Zoh {
                if f == f_r && p.tc.sub(p.tr).0 == 0 && d.0 == 0 {
                    out.passed += 1;
                    if n != qq {
                        continue;
                    }
                } else {
                    let delta = (f - f_r) as f64 * p.tc.f() / S2_ROOT as f64;
                    let lo = (delta - 0.5).max(-rho / 2.0);
                    let hi = (delta + 0.5).min(rho / 2.0);
                    let (b, c) = ((hi - lo).max(0.0), (lo + hi) / 2.0);
                    if b == 0.0 {
                        continue;
                    }
                    let u = (qq - n) as f64 + r;
                    let g = b * s2_sinc(b * u) * s2_blackman(u / w_u) / s;
                    let (ks, kc) = (std::f64::consts::TAU * c * u).sin_cos();
                    y = (y.0 * g * kc - y.1 * g * ks, y.0 * g * ks + y.1 * g * kc);
                    weight = g.abs();
                }
            }
            out.value.0 += gain.0 * y.0 - gain.1 * y.1;
            out.value.1 += gain.0 * y.1 + gain.1 * y.0;
            out.scale += weight * re.hypot(im) * gain.0.hypot(gain.1);
        }
    }
    out
}

fn near_ref(got: (f64, f64), want: &Ref, what: &str) {
    let tol = 1e-12 * want.scale.max(1e-300);
    assert!(got.0.is_finite() && got.1.is_finite(), "{what}: got {got:?}");
    assert!((got.0 - want.value.0).abs() <= tol && (got.1 - want.value.1).abs() <= tol, "{what}: got {got:?}, want {:?} (tolerance {tol:e}, kind {:?}, points {:?})", want.value, want.kind, want.read);
}

fn s2_grid(origin: i64, tc: (u64, u64), dc: u64) -> TxGrid {
    TxGrid { origin: tick(origin), period: Rational::new(tc.0, tc.1).unwrap(), delay_samples: dc }
}

fn s2_rx(tr: (u64, u64), drx: u64) -> RxGrid {
    RxGrid { period: Rational::new(tr.0, tr.1).unwrap(), delay_samples: drx }
}

/// The antenna instant of receive sample `k` of a grid with period `tr` from tick 0.
fn s2_at(tr: (u64, u64), k: i64) -> RootInstant {
    RootInstant::of_sample(0, Rational::new(tr.0, tr.1).unwrap(), k)
}

fn s2_q(at: RootInstant) -> Q {
    q(at.num, at.den)
}

/// The reference's description of a path from the same numbers the Medium is given.
fn s2_pc(origin: i64, tc: (u64, u64), dc: u64, tr: (u64, u64), drx: u64, delay_ns: u64) -> Pc {
    Pc {
        origin: q(i128::from(origin), 1),
        tc: q(i128::from(tc.0), i128::from(tc.1)),
        tr: q(i128::from(tr.0), i128::from(tr.1)),
        drx: i128::from(drx),
        tau_p: i128::from(delay_ns),
        min_tau: q(i128::from(dc) * i128::from(tc.0), i128::from(tc.1)),
    }
}

/// Transmitter `tx` (one coupling to `rx:0` of `delay_ns`) and a silent receiver `rx` that declared `receive`.
fn s2_medium(tx: Arc<dyn Transmitter>, delay_ns: u64, receive: Receive) -> Arc<Medium> {
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, delay_ns)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, R, tx, Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, R, Arc::new(Silent), receive).unwrap();
    medium
}

/// A transmitter that records the instant of every `radiated` call and otherwise is its inner one.
struct Logged {
    inner: Arc<Lattice>,
    ats: Mutex<Vec<RootInstant>>,
}

impl Logged {
    fn new(inner: Arc<Lattice>) -> Arc<Logged> {
        Arc::new(Logged { inner, ats: Mutex::new(Vec::new()) })
    }
}

impl Transmitter for Logged {
    fn radiated(&self, channel: u16, at: RootInstant, back: u32) -> Option<Radiated> {
        self.ats.lock().unwrap().push(at);
        self.inner.radiated(channel, at, back)
    }

    fn grid(&self, channel: u16) -> Option<TxGrid> {
        self.inner.grid(channel)
    }
}

/// A transmitter whose point `m` is `exp(j 2 pi nu m)` on `f` hertz.
struct Osc {
    grid: TxGrid,
    f: f64,
    nu: f64,
}

impl Transmitter for Osc {
    fn radiated(&self, _channel: u16, at: RootInstant, _back: u32) -> Option<Radiated> {
        let m = at.sample_at_or_before(self.grid.origin.num as i64, self.grid.period);
        (m >= 0).then(|| {
            let (sin, cos) = (std::f64::consts::TAU * self.nu * m as f64).sin_cos();
            Radiated { re: cos, im: sin, frequency_hz: self.f }
        })
    }

    fn grid(&self, _channel: u16) -> Option<TxGrid> {
        Some(self.grid)
    }
}

/// Lattice components of point `n` for the reference: one component of channel 0.
fn lattice_comps(f: i128) -> impl Fn(i128) -> Vec<(f64, f64, i128)> {
    move |n| {
        let (re, im) = lattice_value(n);
        vec![(re, im, f)]
    }
}

const F_R: i128 = 1_000_000_000;

#[test]
fn s2_b1_the_receive_delay_alone_opens_the_window() {
    // D23: tau_c = 0, tau_p = 0 and a receive delay of one sample open a window of one period.
    let (tc, origin) = ((1000u64, 1u64), 0i64);
    let f = 1_000_250_000i128;
    let lattice = Lattice::new(vec![(Some(s2_grid(origin, tc, 0)), f as f64)]);
    let kernel = s2_medium(lattice.clone(), 0, Receive::Grids(vec![Some(s2_rx(tc, 1))]));
    let zoh = s2_medium(lattice.clone(), 0, Receive::ZeroOrderHold);
    let pc = s2_pc(origin, tc, 0, tc, 1, 0);
    let mut apart = 0;
    for k in 3..40 {
        let at = s2_at(tc, k);
        let got = kernel.field(&id("rx"), 0, F_R as f64, s2_rx(tc, 1), at).unwrap();
        let want = rk_field(&pc, s2_q(at), F_R, &lattice_comps(f), (1.0, 0.0));
        assert_eq!(want.kind, K::Shrunk, "the receive delay alone opens a window");
        near_ref(got, &want, &format!("sample {k}"));
        let twin = zoh.field(&id("rx"), 0, F_R as f64, s2_rx(tc, 1), at).unwrap();
        if (got.0 - twin.0).abs().max((got.1 - twin.1).abs()) >= 0.05 {
            apart += 1;
        }
    }
    assert!(apart >= 10, "the kernel differs from the zero-order hold by at least 0.05 at {apart} of 37 samples");
    let rows = kernel.windows(&id("rx"));
    assert_eq!((rows.len(), rows[0].kernel, rows[0].window_ticks), (1, Interpolation::Shrunk, RootInstant { num: 1000, den: 1 }));
}

#[test]
fn s2_b2_budgets_around_one_transmit_sample() {
    // (tau_p, T_c, D_c, the window as num/den, expected kernel)
    let cases = [
        (225, (1000, 1), 0, None, Interpolation::Zoh),
        (999, (1000, 1), 0, None, Interpolation::Zoh),
        (1000, (1000, 1), 0, Some((1000, 1)), Interpolation::Shrunk),
        (1001, (1000, 1), 0, Some((1001, 1)), Interpolation::Shrunk),
        // B = T_c exactly, in thirds of a tick: a whole-tick window would drop to the hold here (v1's cliff)
        (0, (1000, 3), 1, Some((1000, 3)), Interpolation::Shrunk),
        (333, (1000, 3), 0, None, Interpolation::Zoh),
    ];
    let f = 1_000_250_000i128;
    for (delay_ns, tc, dc, window, kernel) in cases {
        let lattice = Lattice::new(vec![(Some(s2_grid(0, tc, dc)), f as f64)]);
        let medium = s2_medium(lattice.clone(), delay_ns, Receive::Grids(vec![Some(s2_rx(tc, 0))]));
        let zoh = s2_medium(lattice.clone(), delay_ns, Receive::ZeroOrderHold);
        let rows = medium.windows(&id("rx"));
        let want = window.map_or(RootInstant::tick(0), |(num, den)| RootInstant { num, den });
        assert_eq!(rows.len(), 1, "tau_p {delay_ns}, T_c {tc:?}");
        assert_eq!((rows[0].kernel, rows[0].window_ticks), (kernel, want), "tau_p {delay_ns}, T_c {tc:?}");
        let pc = s2_pc(0, tc, dc, tc, 0, delay_ns);
        let mut apart = 0;
        for k in 30..60 {
            let at = s2_at(tc, k);
            let got = medium.field(&id("rx"), 0, F_R as f64, s2_rx(tc, 0), at).unwrap();
            let twin = zoh.field(&id("rx"), 0, F_R as f64, s2_rx(tc, 0), at).unwrap();
            if kernel == Interpolation::Zoh {
                assert_eq!((got.0.to_bits(), got.1.to_bits()), (twin.0.to_bits(), twin.1.to_bits()), "a hold is the hold: tau_p {delay_ns}, T_c {tc:?}, sample {k}");
            } else {
                near_ref(got, &rk_field(&pc, s2_q(at), F_R, &lattice_comps(f), (1.0, 0.0)), &format!("tau_p {delay_ns}, T_c {tc:?}, sample {k}"));
                apart += usize::from((got.0 - twin.0).abs().max((got.1 - twin.1).abs()) > 1e-3);
            }
        }
        assert!(kernel == Interpolation::Zoh || apart >= 10, "tau_p {delay_ns}, T_c {tc:?}: the kernel is not the hold ({apart} of 30 samples differ)");
    }
}

/// What the field is for a hold-only receiver, to be compared bit for bit with the tree before the kernel (golden values taken there).
fn s2_d1_bits() -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for (origin, tc, tr, delay_ns) in [(7i64, (1000u64, 1u64), (500u64, 1u64), 5_000u64), (3, (1000, 3), (1000, 1), 40_000), (0, (500, 1), (1000, 1), 1_000)] {
        let lattice = Lattice::new(vec![(Some(s2_grid(origin, tc, 0)), 1.0e9 + 250_000.0)]);
        let medium = s2_medium(lattice, delay_ns, Receive::ZeroOrderHold);
        for k in 40..52 {
            let v = medium.field(&id("rx"), 0, 1.0e9, s2_rx(tr, 0), s2_at(tr, k)).unwrap();
            out.push((v.0.to_bits(), v.1.to_bits()));
        }
        assert!(medium.windows(&id("rx")).is_empty(), "a hold-only receiver has no rows");
        medium.release(&id("rx"), Floor::From(tick(100_000)));
        assert_eq!(medium.horizon(&id("tx"), 0), Floor::From(tick(100_000 - delay_ns as i64)), "the horizon of a hold is the floor less the delay");
    }
    out
}

#[test]
fn s2_d1_a_zero_order_hold_receiver_keeps_its_bits() {
    // Taken on the tree before the kernel (2e89dfd6), where `join` had no `receive` argument.
    const GOLDEN: [(u64, u64); 36] = [
        (0xbff0ca6b323bccf5, 0x4011f47652dd2b07),
        (0xbfde9735859741c4, 0xc0000b02fa83b6eb),
        (0xbfde9735859741c4, 0xc0000b02fa83b6eb),
        (0x400821680437b270, 0xbff7788487c271d2),
        (0x400821680437b270, 0xbff7788487c271d2),
        (0x4003a59dd70f899c, 0x40101be686f5d6fa),
        (0x4003a59dd70f899c, 0x40101be686f5d6fa),
        (0xc01427190bcfd4bd, 0x400b8ef96a3dda49),
        (0xc01427190bcfd4bd, 0x400b8ef96a3dda49),
        (0xc011bc2a7eb6157d, 0xc018324b90a9d27f),
        (0xc011bc2a7eb6157d, 0xc018324b90a9d27f),
        (0x401c0532415cbab9, 0xbfdb12784325e926),
        (0x0000000000000000, 0x0000000000000000),
        (0x400d44f4def5bdb6, 0x3ff5d866c5287e66),
        (0xc013d95ea7334119, 0x400b46ff37aec41f),
        (0xc0101fe03641d65b, 0xbf51276ae43b3400),
        (0x400cc8aed92eca68, 0xc00e41cac53cb31c),
        (0x40119d45fd08cdda, 0xbff5cfd30fb660d0),
        (0xc001dea063f71296, 0x40109e4b2965510f),
        (0xc00f3ea0ab83a881, 0xc017529527e4aace),
        (0x3febd247bafd6b32, 0xc0121bb0f02c488e),
        (0x40111cb61c88cbc2, 0x4011dd8ded48cee7),
        (0x3fdfabe433c2e824, 0x40139916b6f3400d),
        (0xc0129a1be34fc341, 0xc008d10d6559e602),
        (0xc00c000000000001, 0xbffffffffffffffd),
        (0x4010000000000000, 0xbfe0000000000000),
        (0x4004000000000001, 0x4018000000000000),
        (0xbfeffffffffffffb, 0x4012000000000000),
        (0xbff8000000000002, 0xc007ffffffffffff),
        (0x4014000000000000, 0xc00c000000000000),
        (0x3fe0000000000004, 0x401c000000000000),
        (0xbfffffffffffffff, 0x4004000000000001),
        (0xc012000000000001, 0xc00ffffffffffffe),
        (0x4018000000000000, 0xbff8000000000000),
        (0x400c000000000000, 0x3feffffffffffffe),
        (0xc008000000000000, 0x3fe0000000000003),
    ];
    let bits = s2_d1_bits();
    assert_eq!(bits.len(), 36);
    assert_eq!(bits, GOLDEN, "the hold's bits are those of the tree before the kernel: {bits:x?}");
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "CH-15: rx read channel 0 with")]
fn s2_d2_a_declared_grid_must_match_the_field() {
    let lattice = Lattice::new(vec![(Some(s2_grid(0, (1000, 1), 0)), 1.0e9)]);
    let medium = s2_medium(lattice, 0, Receive::Grids(vec![Some(s2_rx((1000, 1), 0))]));
    let _ = medium.field(&id("rx"), 0, 1.0e9, s2_rx((500, 1), 0), s2_at((500, 1), 4));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "CH-15: rx read channel 1, which declared no grid")]
fn s2_d2_a_channel_that_declared_none_is_not_read() {
    let lattice = Lattice::new(vec![(Some(s2_grid(0, (1000, 1), 0)), 1.0e9)]);
    let medium = s2_medium(lattice, 0, Receive::Grids(vec![Some(s2_rx((1000, 1), 0)), None]));
    let _ = medium.field(&id("rx"), 1, 1.0e9, s2_rx((1000, 1), 0), s2_at((1000, 1), 4));
}

#[test]
fn s2_k1_the_field_against_the_reference() {
    let periods: [(u64, u64); 6] = [(1000, 1), (1000, 3), (1_000_000, 1001), (500, 1), (2000, 1), (400, 1)];
    let delays: [u64; 10] = [0, 225, 999, 1000, 1500, 2500, 7000, 16_000, 40_000, 120_000];
    let (mut full, mut shrunk, mut zoh, mut passed, mut silent, mut fractional, mut before) = (0, 0, 0, 0, 0, 0, 0);
    for seed in 0..2000u64 {
        let mut rng = SimRng::new(seed, "s2-k1");
        // a third of the cases share the rate, and half of those the frequency and the grid points
        let same_rate = rng.below(3) == 0;
        let aligned = same_rate && rng.below(2) == 0;
        let tc = if aligned { [(1000, 1), (1000, 3), (500, 1)][rng.below(3) as usize] } else { periods[rng.below(6) as usize] };
        let tr = if same_rate { tc } else { periods[rng.below(6) as usize] };
        let origin = if aligned || rng.below(3) == 0 { 0 } else { rng.below(20_000) as i64 };
        let delay_ns = if aligned { [1000, 2000, 5000, 16_000][rng.below(4) as usize] } else { delays[rng.below(10) as usize] };
        // most paths have no transmit or receive delay of their own
        let (dc, drx) = if aligned || rng.below(3) != 0 { (0, 0) } else { (rng.below(3), rng.below(2)) };
        let rate_sum = 1.0e9 * (tc.1 as f64 / tc.0 as f64 + tr.1 as f64 / tr.0 as f64) / 2.0;
        let offset: i128 = match rng.below(10) {
            _ if aligned && rng.below(4) != 0 => 0,
            0 | 1 => 0,
            2 | 3 => 1 + rng.below(1000) as i128,
            4..=6 => (rate_sum * 0.9 * (rng.below(2000) as f64 / 1000.0 - 1.0)) as i128,
            7 => (rate_sum * 0.9999) as i128 * if rng.below(2) == 0 { 1 } else { -1 },
            _ => (rate_sum * 1.2) as i128,
        };
        let f = F_R + offset;
        let k = rng.below(40) as i64;
        let at = s2_at(tr, k);
        let lattice = Lattice::new(vec![(Some(s2_grid(origin, tc, dc)), f as f64)]);
        let medium = s2_medium(lattice, delay_ns, Receive::Grids(vec![Some(s2_rx(tr, drx))]));
        let pc = s2_pc(origin, tc, dc, tr, drx, delay_ns);
        let want = rk_field(&pc, s2_q(at), F_R, &lattice_comps(f), (1.0, 0.0));
        let got = medium.field(&id("rx"), 0, F_R as f64, s2_rx(tr, drx), at).unwrap();
        near_ref(got, &want, &format!("seed {seed}"));
        match want.kind {
            K::Full => full += 1,
            K::Shrunk => shrunk += 1,
            K::Zoh => zoh += 1,
        }
        passed += usize::from(want.passed > 0);
        silent += usize::from(!want.gated);
        fractional += usize::from(tc.1 != 1);
        before += usize::from(s2_q(at).sub(q(i128::from(delay_ns), 1)).lt(pc.origin));
    }
    eprintln!("s2_k1 coverage: full {full}, shrunk {shrunk}, zoh {zoh}, passed {passed}, silent {silent}, fractional {fractional}, before the grid {before}");
    for (name, n, least) in
        [("full", full, 200), ("shrunk", shrunk, 200), ("zoh", zoh, 200), ("passed", passed, 200), ("silent", silent, 200), ("fractional", fractional, 100), ("before the grid", before, 100)]
    {
        assert!(n >= least, "{name}: {n} of 2000 cases, at least {least} wanted");
    }
}

#[test]
fn s2_k2_the_window_reads_exactly_its_points() {
    // (origin, T_c, T_r, delay_ns, D_c, D_rx, sample): a window that is a whole number of periods puts points exactly on x +- W.
    let cases = [
        (0, (1000, 1), (1000, 1), 2000, 0, 0, 3),
        (0, (1000, 1), (1000, 1), 2000, 0, 0, 2),
        (500, (1000, 1), (1000, 1), 2000, 0, 0, 5),
        (0, (1000, 3), (1000, 3), 2000, 0, 0, 20),
        (0, (1000, 3), (1000, 1), 1000, 0, 0, 7),
        (0, (1_000_000, 1001), (1_000_000, 1001), 5000, 2, 0, 30),
        (7, (500, 1), (1000, 1), 3333, 1, 1, 12),
        (0, (1000, 1), (1000, 1), 16_000, 0, 0, 40),
    ];
    for (origin, tc, tr, delay_ns, dc, drx, k) in cases {
        let f = F_R + 250_000;
        let lattice = Lattice::new(vec![(Some(s2_grid(origin, tc, dc)), f as f64)]);
        // a new Medium for the evaluation, so that no ring has a point already
        let medium = s2_medium(lattice.clone(), delay_ns, Receive::Grids(vec![Some(s2_rx(tr, drx))]));
        let at = s2_at(tr, k);
        let want = rk_field(&s2_pc(origin, tc, dc, tr, drx, delay_ns), s2_q(at), F_R, &lattice_comps(f), (1.0, 0.0));
        assert_ne!(want.kind, K::Zoh);
        medium.field(&id("rx"), 0, F_R as f64, s2_rx(tr, drx), at).unwrap();
        let mut asked: Vec<i128> = lattice.asked().into_iter().map(|(_, m)| m).collect();
        asked.sort_unstable();
        assert_eq!(asked, want.read, "origin {origin}, T_c {tc:?}, T_r {tr:?}, delay {delay_ns}, sample {k}");
    }
}

#[test]
fn s2_k3_a_tone_at_the_band_edge() {
    // the delay turns the carrier a whole number of cycles at +-450 kHz, so the two tones are conjugates
    let (tc, delay_ns) = ((1000u64, 1u64), 20_000u64);
    let run_at = |offset: i128, k: i64| {
        let grid = s2_grid(0, tc, 0);
        let medium = s2_medium(Arc::new(Constant { grid, frequency_hz: (F_R + offset) as f64 }), delay_ns, Receive::Grids(vec![Some(s2_rx(tc, 0))]));
        let got = medium.field(&id("rx"), 0, F_R as f64, s2_rx(tc, 0), s2_at(tc, k)).unwrap();
        let want = rk_field(&s2_pc(0, tc, 0, tc, 0, delay_ns), s2_q(s2_at(tc, k)), F_R, &|_| vec![(1.0, 0.0, F_R + offset)], (1.0, 0.0));
        near_ref(got, &want, &format!("offset {offset}, sample {k}"));
        got
    };
    for k in [30, 31, 57] {
        let (plus, minus) = (run_at(450_000, k), run_at(-450_000, k));
        assert!(magnitude(plus) > 1e-3, "the tone at the edge is heard: {plus:?}");
        assert!((plus.0 - minus.0).abs() < 1e-12 && (plus.1 + minus.1).abs() < 1e-12, "sample {k}: {plus:?} and {minus:?} are conjugates");
    }
}

#[test]
fn s2_k4_the_gate_edge_is_finite() {
    // T_c = 1000, T_r = 500: the gate is 1.5 MHz; one hertz inside it the two bands overlap by a millionth of a period
    let (tc, tr) = ((1000u64, 1u64), (500u64, 1u64));
    for offset in [1_499_999i128, -1_499_999] {
        let medium = s2_medium(Arc::new(Constant { grid: s2_grid(0, tc, 0), frequency_hz: (F_R + offset) as f64 }), 20_000, Receive::Grids(vec![Some(s2_rx(tr, 0))]));
        for k in 50..60 {
            let v = medium.field(&id("rx"), 0, F_R as f64, s2_rx(tr, 0), s2_at(tr, k)).unwrap();
            assert!(v.0.is_finite() && v.1.is_finite() && magnitude(v) < 1e-4, "offset {offset}, sample {k}: {v:?}");
        }
    }
}

/// `(1/N) sum_k y_k exp(-j 2 pi nu k)`: the amplitude of the tone at `nu` cycles per sample in `y`.
fn s2_correlate(y: &[(f64, f64)], nu: f64) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (k, v) in y.iter().enumerate() {
        let (s, c) = (-std::f64::consts::TAU * nu * k as f64).sin_cos();
        re += v.0 * c - v.1 * s;
        im += v.0 * s + v.1 * c;
    }
    re.hypot(im) / y.len() as f64
}

#[test]
fn s2_k5_an_offset_tone_lands_where_the_analysis_says() {
    // Same rate, full kernel (delay 20 samples), the receiver 300 kHz = 0.3 of the rate below the carrier. A baseband tone at 0.1 of the rate is heard at 0.4; one at 0.35 would be at 0.65,
    // which the receiver's band does not hold: a hold folds it to -0.35 at full amplitude, the kernel stops it.
    let (tc, delay_ns, n) = ((1000u64, 1u64), 20_000u64, 4096usize);
    let heard = |nu: f64, receive: Receive| -> Vec<(f64, f64)> {
        let grid = s2_grid(0, tc, 0);
        let medium = s2_medium(Arc::new(Osc { grid, f: (F_R + 300_000) as f64, nu }), delay_ns, receive);
        (100..100 + n as i64).map(|k| medium.field(&id("rx"), 0, F_R as f64, s2_rx(tc, 0), s2_at(tc, k)).unwrap()).collect()
    };
    let grids = || Receive::Grids(vec![Some(s2_rx(tc, 0))]);
    let wanted = heard(0.1, grids());
    let amplitude = s2_correlate(&wanted, 0.4);
    assert!((amplitude - 1.0).abs() <= 1.0e-3, "the passband tone's amplitude is {amplitude}");
    let leak = s2_correlate(&heard(0.35, grids()), -0.35);
    assert!(leak < 1.0e-3, "the stopband tone leaks {leak} (60 dB is 1e-3)");
    let folded = s2_correlate(&heard(0.35, Receive::ZeroOrderHold), -0.35);
    assert!(folded > 0.99, "a hold folds the tone in at full amplitude: {folded}");
}

// ---- S2-1: paths from a radio with a front end, and what a Medium keeps between reads ----

type RadiateBox = Box<dyn Fn(u16, &Rf, &mut Vec<Tone>) + Send + Sync>;
type ReceiveBox = Box<dyn Fn(u16, f64, &Rf, &Air) -> Iq + Send + Sync>;

/// A front end made of two closures that records every `radiate` call as `(port, rf.at())`.
struct Cfe {
    window: u32,
    radiate: RadiateBox,
    receive: Option<ReceiveBox>,
    calls: Mutex<Vec<(u16, RootInstant)>>,
}

impl Cfe {
    fn new(window: u32, radiate: impl Fn(u16, &Rf, &mut Vec<Tone>) + Send + Sync + 'static) -> Arc<Cfe> {
        Arc::new(Cfe { window, radiate: Box::new(radiate), receive: None, calls: Mutex::new(Vec::new()) })
    }

    fn with_receive(window: u32, radiate: impl Fn(u16, &Rf, &mut Vec<Tone>) + Send + Sync + 'static, receive: impl Fn(u16, f64, &Rf, &Air) -> Iq + Send + Sync + 'static) -> Arc<Cfe> {
        Arc::new(Cfe { window, radiate: Box::new(radiate), receive: Some(Box::new(receive)), calls: Mutex::new(Vec::new()) })
    }

    fn calls(&self) -> Vec<(u16, RootInstant)> {
        self.calls.lock().unwrap().clone()
    }
}

impl FrontEnd for Cfe {
    fn window(&self) -> u32 {
        self.window
    }

    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>) {
        self.calls.lock().unwrap().push((port, rf.at()));
        (self.radiate)(port, rf, out);
    }

    fn receive(&self, channel: u16, own_frequency_hz: f64, rf: &Rf, air: &Air) -> Iq {
        match &self.receive {
            Some(receive) => receive(channel, own_frequency_hz, rf, air),
            None => air.hear(own_frequency_hz, 0),
        }
    }
}

/// The point whose instant is `at`, for a grid of whole-tick period `period` from tick 0.
fn s2_n(at: RootInstant, period: i128) -> i128 {
    at.num.div_euclid(at.den * period)
}

/// A radio `x` with front end `fe` on ports of the grids `ports`, coupled from port 0 to receiver `y` (delay `delay_ns`), which declared `receive`.
fn s2_fe_medium(fe: Arc<dyn FrontEnd>, ports: &[TxGrid], delay_ns: u64, receive: Receive) -> Arc<Medium> {
    let window = fe.window();
    let tx = Lattice::new(ports.iter().map(|g| (Some(*g), F_R as f64)).collect());
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "y", 0, 0.0, delay_ns)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, tx, joined("test.fe", fe, window, ports.len() as u16), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), receive).unwrap();
    medium
}

fn s2_tone(re: f64, im: f64, f: i128) -> Tone {
    tone(re, im, f as f64)
}

/// A front end whose point `n` gives the components `comps(n)`.
fn s2_comps_fe(period: i128, comps: impl Fn(i128) -> Vec<(f64, f64, i128)> + Send + Sync + 'static) -> Arc<Cfe> {
    Cfe::new(0, move |_, rf, out| out.extend(comps(s2_n(rf.at(), period)).into_iter().map(|(re, im, f)| s2_tone(re, im, f))))
}

#[test]
fn s2_k6_the_sum_order_is_point_then_component() {
    let (tc, big) = ((1000u64, 1u64), 1.0e17);
    let grid = [s2_grid(0, tc, 0)];
    let at = s2_at(tc, 60);
    let value = |fe: Arc<Cfe>, delay_ns: u64| -> (u64, u64) {
        let v = s2_fe_medium(fe, &grid, delay_ns, Receive::Grids(vec![Some(s2_rx(tc, 0))])).field(&id("y"), 0, F_R as f64, s2_rx(tc, 0), at).unwrap();
        (v.0.to_bits(), v.1.to_bits())
    };
    let f = F_R;
    // (a) components in list order: at the point on x, [-X, +X, 1] adds up to 1, and any other order loses the 1
    let q_a = 58;
    let list = s2_comps_fe(1000, move |n| if n == q_a { vec![(-big, 0.0, f), (big, 0.0, f), (1.0, 0.0, f)] } else { vec![] });
    let only = s2_comps_fe(1000, move |n| if n == q_a { vec![(1.0, 0.0, f)] } else { vec![] });
    assert_eq!(value(list, 2000), value(only, 2000), "the components of a point are added in list order");
    // (b) points in ascending order, one half period off the grid so that the two points beside x weigh the same
    let q_b = 57;
    let at_x = |n: i128, extra: Vec<(f64, f64, i128)>| s2_comps_fe(1000, move |m| if m == n { extra.clone() } else { vec![] });
    let lone_q = value(at_x(q_b, vec![(big, 0.0, f)]), 2500);
    let lone_next = value(at_x(q_b + 1, vec![(big, 0.0, f)]), 2500);
    assert_eq!(lone_q, lone_next, "premise: the two points beside x weigh the same, to the bit");
    let ordered = s2_comps_fe(1000, move |n| match n - q_b {
        0 => vec![(big, 0.0, f)],
        1 => vec![(-big, 0.0, f), (1.0, 0.0, f)],
        _ => vec![],
    });
    let twin = at_x(q_b + 1, vec![(1.0, 0.0, f)]);
    assert_eq!(value(ordered, 2500), value(twin, 2500), "the points are added in ascending order");
}

#[test]
fn s2_k7_the_start_of_the_grid() {
    // (origin, delay_ns, T_r, antenna tick): x = a - delay is one period, one and a half periods and ten periods before the first point (W_u of 1, 2 and 10), and beyond a window that is all before it.
    let cases: [(i64, u64, (u64, u64), i64); 4] = [(10_000, 1000, (1000, 1), 10_000), (10_000, 2000, (500, 1), 10_500), (0, 10_000, (1000, 1), 0), (20_000, 2000, (1000, 1), 0)];
    for (origin, delay_ns, tr, a) in cases {
        let tc = (1000u64, 1u64);
        let f = F_R + 250_000;
        let logged = Logged::new(Lattice::new(vec![(Some(s2_grid(origin, tc, 0)), f as f64)]));
        let medium = s2_medium(logged.clone(), delay_ns, Receive::Grids(vec![Some(s2_rx(tr, 0))]));
        let at = tick(a);
        let got = medium.field(&id("rx"), 0, F_R as f64, s2_rx(tr, 0), at).unwrap();
        let want = rk_field(&s2_pc(origin, tc, 0, tr, 0, delay_ns), s2_q(at), F_R, &lattice_comps(f), (1.0, 0.0));
        near_ref(got, &want, &format!("origin {origin}, delay {delay_ns}, tick {a}"));
        for t in logged.ats.lock().unwrap().iter() {
            assert!(t.num >= i128::from(origin) * t.den, "a point before the grid's first one was read: {t:?}");
        }
        if want.read.is_empty() {
            assert_eq!(got, (0.0, 0.0), "an empty window radiates nothing");
            assert!(logged.ats.lock().unwrap().is_empty(), "an empty window reads nothing");
        }
    }
}

#[test]
fn s2_n1_a_kernel_sum_that_overflows_fails_the_evaluation() {
    struct Max(TxGrid);
    impl Transmitter for Max {
        fn radiated(&self, _channel: u16, _at: RootInstant, _back: u32) -> Option<Radiated> {
            Some(Radiated { re: f64::MAX, im: 0.0, frequency_hz: 1.0e9 })
        }
        fn grid(&self, _channel: u16) -> Option<TxGrid> {
            Some(self.0)
        }
    }
    let (tc, tr) = ((1000u64, 1u64), (500u64, 1u64));
    let grid = s2_grid(0, tc, 0);
    // x = 500 (r = 1/2), W = 2000: L_p = {-1, 0, 1, 2}, N_p = {0, 1, 2}
    let at = s2_at(tr, 5);
    let medium = s2_medium(Arc::new(Max(grid)), 2000, Receive::Grids(vec![Some(s2_rx(tr, 0))]));
    // premise: each term is finite and the partial sum is not (the weights are those of the spec)
    let pc = s2_pc(0, tc, 0, tr, 0, 2000);
    let (w, kind) = rk_window(&pc);
    let (qq, all) = rk_points(&pc, s2_q(at), w);
    assert_eq!((kind, qq, all.clone()), (K::Shrunk, 0, vec![-1, 0, 1, 2]));
    let s: f64 = all.iter().map(|&n| s2_sinc(0.5 - n as f64) * s2_blackman((0.5 - n as f64) / 2.0)).sum();
    let kappa = |n: i128| s2_sinc(0.5 - n as f64) * s2_blackman((0.5 - n as f64) / 2.0) / s;
    assert!((kappa(0) * f64::MAX).is_finite() && (kappa(1) * f64::MAX).is_finite() && (kappa(2) * f64::MAX).is_finite());
    assert!(!((kappa(0) + kappa(1)) * f64::MAX).is_finite(), "premise: the partial sum after point 1 is {} of f64::MAX", kappa(0) + kappa(1));
    let error = medium.field(&id("rx"), 0, 1.0e9, s2_rx(tr, 0), at).unwrap_err();
    assert!(error.starts_with("sim.channel.couplings[0] (tx -> rx) gave a band-limited sum that is not finite at ") && error.ends_with(" (CH-15)"), "{error}");
    // the hold's twin (B < T_c) is finite
    let zoh = s2_medium(Arc::new(Max(grid)), 500, Receive::Grids(vec![Some(s2_rx(tr, 0))]));
    assert_eq!(zoh.windows(&id("rx"))[0].kernel, Interpolation::Zoh);
    assert_eq!(zoh.field(&id("rx"), 0, 1.0e9, s2_rx(tr, 0), at), Ok((f64::MAX, 0.0)));
    // a path from a radio with a front end keeps its own sentence
    let fe = Cfe::new(0, |_, rf, out| out.push(tone(f64::MAX, 0.0, 1.0e9 + 0.0 * rf.at().num as f64)));
    let overflow = s2_fe_medium(fe, &[grid], 2000, Receive::Grids(vec![Some(s2_rx(tr, 0))]));
    assert_eq!(overflow.field(&id("y"), 0, 1.0e9, s2_rx(tr, 0), at), Err("sim.radios.x.frontend (test.fe) gave a tone at port 0 that makes the received sum not finite".to_owned()));
}

#[test]
fn ch_15_a_window_of_too_many_points_is_refused_before_a_point_is_read() {
    /// Panics when a point is read: a window that is refused reads none.
    struct Unread(TxGrid);
    impl Transmitter for Unread {
        fn radiated(&self, _channel: u16, _at: RootInstant, _back: u32) -> Option<Radiated> {
            panic!("a point was read")
        }
        fn grid(&self, _channel: u16) -> Option<TxGrid> {
            Some(self.0)
        }
    }
    // A transmit sample each 2 ticks and a receive sample each 2^21: W is the delay, and it holds `delay + 1` points at most.
    let (tc, tr) = ((2u64, 1u64), (1u64 << 21, 1u64));
    let grid = s2_grid(0, tc, 0);
    let receive = || Receive::Grids(vec![Some(s2_rx(tr, 0))]);
    let text = |tx: &str, rx: &str, points: u64| {
        Err(format!(
            "sim.channel.couplings[0] ({tx} -> {rx}) needs {points} transmit samples for each receive sample, above 1048576; lower the transmit rate, raise the receive rate or shorten the path's delay (CH-15)"
        ))
    };
    let ask = |delay: u64| s2_medium(Arc::new(Unread(grid)), delay, receive()).field(&id("rx"), 0, 1.0e9, s2_rx(tr, 0), s2_at(tr, 0));
    assert_eq!(ask(1 << 20), text("tx", "rx", 1_048_577));
    let widest = s2_medium(Lattice::new(vec![(Some(grid), 1.0e9)]), (1 << 20) - 1, receive());
    assert!(widest.field(&id("rx"), 0, 1.0e9, s2_rx(tr, 0), s2_at(tr, 0)).is_ok(), "1048576 points");
    // the same with a front end, which is not called
    let fe = Cfe::new(0, |_, _, _| panic!("the front end was called"));
    let medium = s2_fe_medium(fe, &[grid], 1 << 20, receive());
    assert_eq!(medium.field(&id("y"), 0, 1.0e9, s2_rx(tr, 0), s2_at(tr, 0)), text("x", "y", 1_048_577));
}

#[test]
fn s2_p1_pass_through_is_bit_for_bit() {
    let f = F_R;
    let run_with = |lattice: Arc<Lattice>, tr: (u64, u64), delay_ns: u64, receive: Receive, k: i64| medium_value(s2_medium(lattice, delay_ns, receive), tr, k);
    fn medium_value(medium: Arc<Medium>, tr: (u64, u64), k: i64) -> (f64, f64) {
        medium.field(&id("rx"), 0, F_R as f64, s2_rx(tr, 0), s2_at(tr, k)).unwrap()
    }
    // (a) same rate, same frequency, a delay of whole samples: every sample is the held sample, to the bit
    let tc = (1000u64, 1u64);
    let lattice = Lattice::new(vec![(Some(s2_grid(0, tc, 0)), f as f64)]);
    for k in 5..45 {
        let kernel = run_with(lattice.clone(), tc, 3000, Receive::Grids(vec![Some(s2_rx(tc, 0))]), k);
        let hold = run_with(lattice.clone(), tc, 3000, Receive::ZeroOrderHold, k);
        assert_eq!((kernel.0.to_bits(), kernel.1.to_bits()), (hold.0.to_bits(), hold.1.to_bits()), "sample {k}");
    }
    // (b) a delay of half a sample: not on the grid, so the kernel interpolates
    let medium = s2_medium(lattice.clone(), 3500, Receive::Grids(vec![Some(s2_rx(tc, 0))]));
    let pc = s2_pc(0, tc, 0, tc, 0, 3500);
    let mut apart = 0;
    for k in 5..45 {
        let got = medium_value(medium.clone(), tc, k);
        let want = rk_field(&pc, s2_q(s2_at(tc, k)), F_R, &lattice_comps(f), (1.0, 0.0));
        near_ref(got, &want, &format!("half a sample, {k}"));
        let hold = run_with(lattice.clone(), tc, 3500, Receive::ZeroOrderHold, k);
        apart += usize::from((got.0 - hold.0).abs() > 1e-3);
    }
    assert!(apart >= 30, "the half-sample path is interpolated ({apart} of 40 differ from the hold)");
    // (c) the transmit rate is twice the receive rate (decimation), the same frequency, the receive points on the transmit grid: the neighbours weigh about 0.32, and a rate that differs is not a pass-through
    let (tx_rate, rx_rate) = ((500u64, 1u64), (1000u64, 1u64));
    let lattice = Lattice::new(vec![(Some(s2_grid(0, tx_rate, 0)), f as f64)]);
    let medium = s2_medium(lattice.clone(), 4000, Receive::Grids(vec![Some(s2_rx(rx_rate, 0))]));
    let pc = s2_pc(0, tx_rate, 0, rx_rate, 0, 4000);
    let mut apart = 0;
    for k in 8..40 {
        let got = medium_value(medium.clone(), rx_rate, k);
        let want = rk_field(&pc, s2_q(s2_at(rx_rate, k)), F_R, &lattice_comps(f), (1.0, 0.0));
        assert_eq!(want.passed, 0);
        near_ref(got, &want, &format!("decimation, {k}"));
        let hold = run_with(lattice.clone(), rx_rate, 4000, Receive::ZeroOrderHold, k);
        apart += usize::from((got.0 - hold.0).abs() + (got.1 - hold.1).abs() > 0.1);
    }
    assert!(apart >= 25, "a rate that differs is not passed through ({apart} of 32 differ from the hold)");
}

#[test]
fn s2_p2_a_pass_through_tone_beside_a_kernel_tone() {
    let tc = (1000u64, 1u64);
    let (f, f_b) = (F_R, F_R + 250_000);
    let k = 60;
    let at = s2_at(tc, k);
    let q_x = s2_n(at.minus_ticks(2000), 1000);
    let comps = move |n: i128| vec![(if n == q_x { 1.0 } else { 1.0e6 }, 0.0, f), (0.5, 0.25, f_b)];
    let fe = s2_comps_fe(1000, comps);
    let medium = s2_fe_medium(fe, &[s2_grid(0, tc, 0)], 2000, Receive::Grids(vec![Some(s2_rx(tc, 0))]));
    let got = medium.field(&id("y"), 0, F_R as f64, s2_rx(tc, 0), at).unwrap();
    let want = rk_field(&s2_pc(0, tc, 0, tc, 0, 2000), s2_q(at), F_R, &comps, (1.0, 0.0));
    assert!(want.passed > 0, "premise: component A is a pass-through");
    near_ref(got, &want, "A passes, B is weighed");
    // A alone is the held sample, to the bit
    let only_a = |receive: Receive| {
        let fe = s2_comps_fe(1000, move |n| vec![(if n == q_x { 1.0 } else { 1.0e6 }, 0.0, f)]);
        let v = s2_fe_medium(fe, &[s2_grid(0, tc, 0)], 2000, receive).field(&id("y"), 0, F_R as f64, s2_rx(tc, 0), at).unwrap();
        (v.0.to_bits(), v.1.to_bits())
    };
    assert_eq!(only_a(Receive::Grids(vec![Some(s2_rx(tc, 0))])), only_a(Receive::ZeroOrderHold));
}

/// CH-14, CH-15: an on-frequency tone whose value is not finite at a point other than the one at or before `x` is still a front end's failure (MR-45): the pass-through shortcut does not hide it.
#[test]
fn s2_p4_a_non_finite_on_frequency_tone_beside_the_held_point_fails_the_evaluation() {
    let tc = (1000u64, 1u64);
    let at = s2_at(tc, 60);
    let q_x = s2_n(at.minus_ticks(2000), 1000);
    for bad in [q_x - 2, q_x + 2] {
        let fe = s2_comps_fe(1000, move |n| vec![(if n == bad { f64::NAN } else { 1.0 }, 0.0, F_R)]);
        let medium = s2_fe_medium(fe, &[s2_grid(0, tc, 0)], 2000, Receive::Grids(vec![Some(s2_rx(tc, 0))]));
        let got = medium.field(&id("y"), 0, F_R as f64, s2_rx(tc, 0), at);
        assert!(got.is_err_and(|reason| reason.contains("gave a non-finite tone")), "the NaN at point {bad} (held point {q_x}) fails the evaluation");
    }
}

/// CH-15: a ring reused from one sample to the next, with an off-frequency tone that enters and leaves an aligned window (so the shortcut is on, off, on), gives the reference's value at every sample.
#[test]
fn s2_p3_an_off_frequency_tone_entering_and_leaving_an_aligned_window() {
    let tc = (1000u64, 1u64);
    let (f, f_b) = (F_R, F_R + 250_000);
    // the on-frequency tone is everywhere; the other is at points 70..=75 and at 90
    let comps = move |n: i128| -> Vec<(f64, f64, i128)> {
        let mut list = vec![(1.0 + 0.01 * (n % 7) as f64, 0.5, f)];
        if (70..=75).contains(&n) || n == 90 {
            list.push((0.5, 0.25, f_b));
        }
        list
    };
    let medium = s2_fe_medium(s2_comps_fe(1000, comps), &[s2_grid(0, tc, 0)], 2000, Receive::Grids(vec![Some(s2_rx(tc, 0))]));
    let pc = s2_pc(0, tc, 0, tc, 0, 2000);
    for k in 60..100 {
        let at = s2_at(tc, k);
        let got = medium.field(&id("y"), 0, F_R as f64, s2_rx(tc, 0), at).unwrap();
        let want = rk_field(&pc, s2_q(at), F_R, &comps, (1.0, 0.0));
        near_ref(got, &want, &format!("sample {k}"));
    }
}

/// A comparison of a front end radio's field with the reference, for components `comps(n)` at port 0.
fn s2_fe_against_reference(comps: impl Fn(i128) -> Vec<(f64, f64, i128)> + Send + Sync + Clone + 'static, tc: (u64, u64), tr: (u64, u64), delay_ns: u64, samples: std::ops::Range<i64>, what: &str) {
    let period = i128::from(tc.0);
    let fe = s2_comps_fe(period, comps.clone());
    assert_eq!(tc.1, 1);
    let medium = s2_fe_medium(fe, &[s2_grid(0, tc, 0)], delay_ns, Receive::Grids(vec![Some(s2_rx(tr, 0))]));
    let pc = s2_pc(0, tc, 0, tr, 0, delay_ns);
    for k in samples {
        let at = s2_at(tr, k);
        let got = medium.field(&id("y"), 0, F_R as f64, s2_rx(tr, 0), at).unwrap();
        near_ref(got, &rk_field(&pc, s2_q(at), F_R, &comps, (1.0, 0.0)), &format!("{what}, sample {k}"));
    }
}

#[test]
fn s2_c1_component_counts_differ_by_point() {
    let comps = |n: i128| -> Vec<(f64, f64, i128)> {
        if n % 2 == 0 {
            vec![(1.0, 0.5, F_R + 100_000)]
        } else {
            // the second is outside the gate (+5 MHz), the third below the receiver
            vec![(0.5, -1.0, F_R + 250_000), (2.0, 1.0, F_R + 5_000_000), (-1.0, 0.25, F_R - 300_000)]
        }
    };
    s2_fe_against_reference(comps, (1000, 1), (1000, 1), 7000, 20..40, "counts by point");
}

#[test]
fn s2_c2_a_burst_boundary_inside_the_window() {
    let (f1, f2) = (F_R + 100_000, F_R - 200_000);
    // the first burst's last points, then the second burst: nothing before point 57 (a None), f1 up to 59, f2 from 60
    let comps = move |n: i128| -> Vec<(f64, f64, i128)> {
        match n {
            ..=56 => vec![],
            57..=59 => vec![(1.0 + (n % 3) as f64, -0.5, f1)],
            _ => vec![(0.25 * (n % 5) as f64 + 1.0, 0.75, f2)],
        }
    };
    s2_fe_against_reference(comps, (1000, 1), (1000, 1), 5000, 60..72, "a boundary at 60");
}

#[test]
fn s2_f1_no_read_reaches_the_round() {
    // CH-9: a read at antenna instant a < V takes only points whose label instant s_n - tau_c is < V, and reaches the right edge.
    let v = 1_001_000i128;
    // (a) a plain path, 1 MS/s into 10^6/1001: the transmit label is three samples ahead of the instant (D_c = 3)
    let (tc, tr) = ((1000u64, 1u64), (1_000_000u64, 1001u64));
    let logged = Logged::new(Lattice::new(vec![(Some(s2_grid(0, tc, 3)), 1.0e9)]));
    let medium = s2_medium(logged.clone(), 2000, Receive::Grids(vec![Some(s2_rx(tr, 0))]));
    let pc = s2_pc(0, tc, 3, tr, 0, 2000);
    let (mut last, mut last_at) = (None, None);
    for k in 995..=1002 {
        let at = s2_at(tr, k);
        assert!(at.num < v * at.den, "sample {k} is before the round");
        medium.field(&id("rx"), 0, 1.0e9, s2_rx(tr, 0), at).unwrap();
        last = Some(rk_field(&pc, s2_q(at), F_R, &lattice_comps(F_R), (1.0, 0.0)));
        last_at = Some(at);
    }
    let labels: Vec<Q> = logged.ats.lock().unwrap().iter().map(|at| s2_q(*at).sub(q(3000, 1))).collect();
    assert!(!labels.is_empty() && labels.iter().all(|label| label.lt(q(v, 1))), "a label reached the round: {:?}", labels.iter().map(|l| l.f()).fold(f64::MIN, f64::max));
    let right = *last.unwrap().read.last().unwrap();
    assert!(logged.ats.lock().unwrap().iter().map(|at| s2_n(*at, 1000)).max() == Some(right), "the window's last point {right} was the last read at {:?}", last_at);
    // (b) a radio with a front end: port 0 at 1 MS/s with a transmit delay of one sample, a second channel at 200 MS/s with 45 samples (225 ticks): the least is 225
    let ports = [s2_grid(0, (1000, 1), 1), s2_grid(0, (5, 1), 45)];
    let fe = Cfe::new(0, |port, rf, out| out.extend(rf.tx(port, 0)));
    let medium = s2_fe_medium(fe.clone(), &ports, 4000, Receive::Grids(vec![Some(s2_rx((1000, 1), 0))]));
    let pc = Pc { min_tau: q(225, 1), ..s2_pc(0, (1000, 1), 1, (1000, 1), 0, 4000) };
    for k in 990..=1000 {
        let at = s2_at((1000, 1), k);
        medium.field(&id("y"), 0, 1.0e9, s2_rx((1000, 1), 0), at).unwrap();
    }
    let at = s2_at((1000, 1), 1000);
    let want = rk_field(&pc, s2_q(at), F_R, &lattice_comps(F_R), (1.0, 0.0));
    let read: Vec<i128> = fe.calls().iter().map(|(_, at)| s2_n(*at, 1000)).collect();
    assert!(fe.calls().iter().all(|(_, at)| s2_q(*at).sub(q(225, 1)).lt(q(v, 1))), "a label reached the round");
    assert_eq!(read.iter().max(), want.read.last(), "the least delay of the radio's channels, 225, sets the window: the last point is the one at or before a + 225");
}

#[test]
fn s2_r1_the_horizon_less_the_window() {
    let floor = Floor::From(tick(10_000));
    let horizon_of = |fe: bool, tc: (u64, u64), dc: u64, delay_ns: u64, receive: Receive, prime: bool| -> Floor {
        let grid = s2_grid(0, tc, dc);
        let (medium, tx, rx) = if fe {
            (s2_fe_medium(Cfe::new(0, |port, rf, out| out.extend(rf.tx(port, 0))), &[grid], delay_ns, receive), "x", "y")
        } else {
            (s2_medium(Lattice::new(vec![(Some(grid), 1.0e9)]), delay_ns, receive), "tx", "rx")
        };
        if prime {
            medium.field(&id(rx), 0, 1.0e9, s2_rx(tc, 0), s2_at(tc, 20)).unwrap();
        }
        medium.release(&id(rx), floor);
        if fe {
            // the radio's own receive floor, far above the path's
            medium.release(&id(tx), Floor::From(tick(1_000_000)));
        }
        medium.horizon(&id(tx), 0)
    };
    let grids = |tc: (u64, u64)| Receive::Grids(vec![Some(s2_rx(tc, 0))]);
    // 1000/3: the window is the whole 1000/3, and 334 ticks go
    assert_eq!(horizon_of(false, (1000, 3), 1, 0, grids((1000, 3)), true), Floor::From(tick(10_000 - 334)));
    // 333 ticks of delay is less than a transmit sample (333 1/3): a hold, nothing but the delay goes
    assert_eq!(horizon_of(false, (1000, 3), 0, 333, grids((1000, 3)), true), Floor::From(tick(10_000 - 333)));
    // an integer window
    assert_eq!(horizon_of(false, (1000, 1), 0, 2500, grids((1000, 1)), true), Floor::From(tick(10_000 - 2500 - 2500)));
    // a receiver that holds
    assert_eq!(horizon_of(false, (1000, 1), 0, 2500, Receive::ZeroOrderHold, true), Floor::From(tick(10_000 - 2500)));
    // a radio with a front end
    assert_eq!(horizon_of(true, (1000, 1), 0, 2500, grids((1000, 1)), true), Floor::From(tick(10_000 - 2500 - 2500)));
    // the window does not fit: a floor over a denominator whose product with the delay and the window overflows
    let big = RootInstant { num: 1, den: i128::MAX / 4000 };
    let medium = s2_medium(Lattice::new(vec![(Some(s2_grid(0, (1000, 1), 0)), 1.0e9)]), 2500, grids((1000, 1)));
    medium.release(&id("rx"), Floor::From(big));
    assert_eq!(medium.horizon(&id("tx"), 0), Floor::Unknown);
    let hold = s2_medium(Lattice::new(vec![(Some(s2_grid(0, (1000, 1), 0)), 1.0e9)]), 2500, Receive::ZeroOrderHold);
    hold.release(&id("rx"), Floor::From(big));
    assert!(matches!(hold.horizon(&id("tx"), 0), Floor::From(_)), "the hold's delay alone fits");
}

#[test]
fn s2_r2_the_horizon_before_the_first_field() {
    let tc = (1000u64, 1u64);
    let medium = s2_medium(Lattice::new(vec![(Some(s2_grid(0, tc, 0)), 1.0e9)]), 2500, Receive::Grids(vec![Some(s2_rx(tc, 0))]));
    medium.release(&id("rx"), Floor::From(tick(10_000)));
    assert_eq!(medium.horizon(&id("tx"), 0), Floor::From(tick(10_000 - 2500 - 2500)), "no field was asked, and the window is subtracted");
}

/// A transmitter whose grid appears at `arm`.
struct Late {
    inner: Arc<Lattice>,
    armed: std::sync::atomic::AtomicBool,
}

impl Transmitter for Late {
    fn radiated(&self, channel: u16, at: RootInstant, back: u32) -> Option<Radiated> {
        self.armed.load(Ordering::SeqCst).then(|| self.inner.radiated(channel, at, back)).flatten()
    }

    fn grid(&self, channel: u16) -> Option<TxGrid> {
        self.armed.load(Ordering::SeqCst).then(|| self.inner.grid(channel)).flatten()
    }
}

#[test]
fn s2_r3_a_window_asked_before_arm_is_not_cached() {
    let tc = (1000u64, 1u64);
    let late = Arc::new(Late { inner: Lattice::new(vec![(Some(s2_grid(0, tc, 0)), 1.0e9)]), armed: std::sync::atomic::AtomicBool::new(false) });
    let medium = s2_medium(late.clone(), 2500, Receive::Grids(vec![Some(s2_rx(tc, 0))]));
    medium.release(&id("rx"), Floor::From(tick(10_000)));
    assert!(medium.windows(&id("rx")).is_empty(), "before arm there is no row");
    assert_eq!(medium.field(&id("rx"), 0, 1.0e9, s2_rx(tc, 0), s2_at(tc, 20)), Ok((0.0, 0.0)));
    assert_eq!(medium.horizon(&id("tx"), 0), Floor::From(tick(10_000 - 2500)), "an unarmed path reads nothing yet");
    late.armed.store(true, Ordering::SeqCst);
    let rows = medium.windows(&id("rx"));
    assert_eq!((rows.len(), rows[0].kernel, rows[0].window_ticks), (1, Interpolation::Shrunk, RootInstant { num: 2500, den: 1 }));
    assert_eq!(medium.horizon(&id("tx"), 0), Floor::From(tick(10_000 - 2500 - 2500)));
}

/// A window asked for before the receiver has joined is not cached: the receiver's declaration comes later (CH-15).
#[test]
fn s2_r3_a_window_asked_before_the_receiver_joined_is_not_cached() {
    let tc = (1000u64, 1u64);
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 2500)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, R, Lattice::new(vec![(Some(s2_grid(0, tc, 0)), 1.0e9)]), Receive::ZeroOrderHold).unwrap();
    assert!(medium.windows(&id("rx")).is_empty());
    let _ = medium.horizon(&id("tx"), 0);
    medium.join(&run(), &id("rx"), &spec, 0, R, Arc::new(Silent), Receive::Grids(vec![Some(s2_rx(tc, 0))])).unwrap();
    let rows = medium.windows(&id("rx"));
    assert_eq!((rows.len(), rows[0].kernel, rows[0].window_ticks), (1, Interpolation::Shrunk, RootInstant { num: 2500, den: 1 }));
    medium.release(&id("rx"), Floor::From(tick(10_000)));
    assert_eq!(medium.horizon(&id("tx"), 0), Floor::From(tick(10_000 - 2500 - 2500)));
    assert_ne!(medium.field(&id("rx"), 0, 1.0e9, s2_rx(tc, 0), s2_at(tc, 20)), Ok((0.0, 0.0)), "the kernel hears the path");
}

#[test]
fn s2_m1_reuse_matches_fresh_evaluations() {
    let (tc0, tc1) = ((1000u64, 1u64), (500u64, 1u64));
    let (f0, f1) = ((F_R + 100_000) as f64, (F_R - 200_000) as f64);
    let fresh_plain = || {
        let lattice = Lattice::new(vec![(Some(s2_grid(0, tc0, 0)), f0), (Some(s2_grid(0, tc1, 1)), f1)]);
        let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 3000), coupling("tx", 1, "rx", 1, -3.0, 9000)], noise_dbfs_at_0db_gain: BTreeMap::new() };
        let medium = Medium::new();
        medium.join(&run(), &id("tx"), &spec, 0, R, lattice, Receive::ZeroOrderHold).unwrap();
        medium.join(&run(), &id("rx"), &spec, 0, R, Arc::new(Silent), Receive::Grids(vec![Some(s2_rx(tc0, 0)), Some(s2_rx(tc1, 1))])).unwrap();
        medium
    };
    let reused = fresh_plain();
    let mut rng = SimRng::new(1, "s2-m1");
    for i in 0..500 {
        let (channel, k) = (rng.below(2) as u16, 20 + rng.below(40) as i64);
        let f = [F_R, F_R + 100_000, F_R - 150_000][rng.below(3) as usize] as f64;
        let (tr, drx) = if channel == 0 { (tc0, 0) } else { (tc1, 1) };
        let query = |medium: &Medium| medium.field(&id("rx"), channel, f, s2_rx(tr, drx), s2_at(tr, k)).unwrap();
        let (a, b) = (query(&reused), query(&fresh_plain()));
        assert_eq!((a.0.to_bits(), a.1.to_bits()), (b.0.to_bits(), b.1.to_bits()), "query {i}: channel {channel}, sample {k}, {f} Hz");
    }
    // the same with a front end that hears the path through hear(f, 0) and hear(f, 3)
    let ports = [s2_grid(0, tc0, 0), s2_grid(0, tc1, 1)];
    let fresh_fe = || {
        let fe = Cfe::with_receive(
            3,
            |port, rf, out| out.extend(rf.tx(port, 0)),
            |_, f, _, air| {
                let (a, b) = (air.hear(f, 0), air.hear(f + 100_000.0, 3));
                Iq { re: a.re + b.re, im: a.im + b.im }
            },
        );
        let tx = Lattice::new(ports.iter().map(|g| (Some(*g), f0)).collect());
        let spec = ChannelSpec { couplings: vec![coupling("x", 0, "x", 0, 0.0, 3000), coupling("x", 1, "x", 0, -3.0, 9000)], noise_dbfs_at_0db_gain: BTreeMap::new() };
        let medium = Medium::new();
        medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, tx, joined("test.fe", fe, 3, 2), Receive::Grids(vec![Some(s2_rx(tc0, 0))])).unwrap();
        medium
    };
    let reused = fresh_fe();
    for i in 0..300 {
        let k = 20 + rng.below(40) as i64;
        let f = [F_R, F_R + 100_000, F_R - 150_000][rng.below(3) as usize] as f64;
        let query = |medium: &Medium| medium.field(&id("x"), 0, f, s2_rx(tc0, 0), s2_at(tc0, k)).unwrap();
        let (a, b) = (query(&reused), query(&fresh_fe()));
        assert_eq!((a.0.to_bits(), a.1.to_bits()), (b.0.to_bits(), b.1.to_bits()), "front end query {i}: sample {k}, {f} Hz");
    }
}

#[test]
fn s2_m2_two_couplings_with_the_same_ends_keep_their_own_reuse() {
    let tc = (1000u64, 1u64);
    let f = F_R + 250_000;
    let lattice = Lattice::new(vec![(Some(s2_grid(0, tc, 0)), f as f64)]);
    // the delays are further apart than two full windows (2 x 16 000)
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, 2000), coupling("tx", 0, "rx", 0, -6.0, 100_000)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, R, lattice.clone(), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, R, Arc::new(Silent), Receive::Grids(vec![Some(s2_rx(tc, 0))])).unwrap();
    let gains = [radios_gain(0.0), radios_gain(-6.0)];
    for k in 200..300 {
        let at = s2_at(tc, k);
        let got = medium.field(&id("rx"), 0, F_R as f64, s2_rx(tc, 0), at).unwrap();
        let (first, second) =
            (rk_field(&s2_pc(0, tc, 0, tc, 0, 2000), s2_q(at), F_R, &lattice_comps(f), gains[0]), rk_field(&s2_pc(0, tc, 0, tc, 0, 100_000), s2_q(at), F_R, &lattice_comps(f), gains[1]));
        let want = Ref { value: (first.value.0 + second.value.0, first.value.1 + second.value.1), scale: first.scale + second.scale, ..first };
        near_ref(got, &want, &format!("sample {k}"));
    }
    let asked = lattice.asked().len();
    assert!(asked <= 2 * 33 + 2 * 100, "{asked} reads of 100 samples over two paths: each path keeps its own run of points");
    let rows = medium.windows(&id("rx"));
    assert_eq!(rows.iter().map(|r| r.coupling).collect::<Vec<_>>(), vec![0, 1]);
}

fn radios_gain(db: f64) -> (f64, f64) {
    (10f64.powf(db / 20.0), 0.0)
}

/// A front end with a memo of at most `cap` lists (the lists are those of `Lattice` at the point, on 1 GHz + 250 kHz), whose receive hears the same instant on two frequencies.
struct Memo {
    cap: usize,
    memo: Mutex<BTreeMap<(u16, RootInstant), Vec<Tone>>>,
    calls: AtomicU64,
    hits: AtomicU64,
    evictions: AtomicU64,
    ats: Mutex<Vec<RootInstant>>,
}

impl Memo {
    fn new(cap: usize) -> Arc<Memo> {
        Arc::new(Memo { cap, memo: Mutex::new(BTreeMap::new()), calls: AtomicU64::new(0), hits: AtomicU64::new(0), evictions: AtomicU64::new(0), ats: Mutex::new(Vec::new()) })
    }
}

impl FrontEnd for Memo {
    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.ats.lock().unwrap().push(rf.at());
        let key = (port, rf.at());
        if let Some(list) = self.memo.lock().unwrap().get(&key) {
            self.hits.fetch_add(1, Ordering::SeqCst);
            out.extend(list.iter().copied());
            return;
        }
        let (re, im) = lattice_value(s2_n(rf.at(), 1000));
        let list = vec![tone(re, im, 1.0e9 + 250_000.0)];
        out.extend(list.iter().copied());
        if self.cap > 0 {
            let mut memo = self.memo.lock().unwrap();
            if memo.len() >= self.cap {
                memo.pop_first();
                self.evictions.fetch_add(1, Ordering::SeqCst);
            }
            memo.insert(key, list);
        }
    }

    fn receive(&self, _channel: u16, f: f64, _rf: &Rf, air: &Air) -> Iq {
        let (a, b) = (air.hear(f, 0), air.hear(f + 30_000.0, 0));
        Iq { re: a.re + b.re, im: a.im + b.im }
    }
}

/// A radio `x` hearing its own port 0 (one coupling, delay 3000 ns, window 3000) through `fe`.
fn s2_loopback(fe: Arc<dyn FrontEnd>, tr: (u64, u64)) -> Arc<Medium> {
    let tc = (1000u64, 1u64);
    let tx = Lattice::new(vec![(Some(s2_grid(0, tc, 0)), 1.0e9)]);
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "x", 0, 0.0, 3000)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, tx, joined("test.memo", fe, 0, 1), Receive::Grids(vec![Some(s2_rx(tr, 0))])).unwrap();
    medium
}

#[test]
fn s2_m5_a_bounded_memo_cache_in_a_loopback() {
    let tc = (1000u64, 1u64);
    let (memo, plain) = (Memo::new(8), Memo::new(0));
    let (with, without) = (s2_loopback(memo.clone(), tc), s2_loopback(plain.clone(), tc));
    let pc = s2_pc(0, tc, 0, tc, 0, 3000);
    let mut order: Vec<i64> = (100..112).collect();
    order.extend([104, 105, 103, 108]);
    for (i, k) in order.into_iter().enumerate() {
        let before = memo.calls.load(Ordering::SeqCst);
        let at = s2_at(tc, k);
        let got = with.field(&id("x"), 0, F_R as f64, s2_rx(tc, 0), at).unwrap();
        let reference = without.field(&id("x"), 0, F_R as f64, s2_rx(tc, 0), at).unwrap();
        assert_eq!((got.0.to_bits(), got.1.to_bits()), (reference.0.to_bits(), reference.1.to_bits()), "step {i}, sample {k}: the memo changed a value");
        if i == 0 {
            let points = rk_field(&pc, s2_q(at), F_R, &lattice_comps(F_R + 250_000), (1.0, 0.0)).read.len() as u64;
            assert_eq!(memo.calls.load(Ordering::SeqCst) - before, points, "the first evaluation reads each point once, though receive heard the instant twice");
        }
    }
    assert!(memo.hits.load(Ordering::SeqCst) >= 1 && memo.evictions.load(Ordering::SeqCst) >= 1, "hits {}, evictions {}", memo.hits.load(Ordering::SeqCst), memo.evictions.load(Ordering::SeqCst));
}

#[test]
fn s2_m6_a_failed_point_fails_every_evaluation() {
    let tc = (1000u64, 1u64);
    let n_f = 60;
    let make = |order: [&str; 2]| -> Vec<Vec<bool>> {
        // port 0 of x reads outside its window at point 60 only
        let fe = Cfe::new(0, move |port, rf, out| {
            if s2_n(rf.at(), 1000) == n_f {
                let _ = rf.tx(port, 5);
            }
            out.extend(rf.tx(port, 0));
        });
        let tx = Lattice::new(vec![(Some(s2_grid(0, tc, 0)), 1.0e9 + 250_000.0)]);
        let spec = ChannelSpec { couplings: vec![coupling("x", 0, "y1", 0, 0.0, 3000), coupling("x", 0, "y2", 0, 0.0, 3000)], noise_dbfs_at_0db_gain: BTreeMap::new() };
        let medium = Medium::new();
        medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, tx, joined("test.fe", fe, 0, 1), Receive::ZeroOrderHold).unwrap();
        for name in ["y1", "y2"] {
            medium.join(&run(), &id(name), &spec, 0, R, Arc::new(Silent), Receive::Grids(vec![Some(s2_rx(tc, 0))])).unwrap();
        }
        let ks = [50i64, 60, 60, 62, 70, 61, 66, 67];
        let mut results = vec![Vec::new(), Vec::new()];
        for k in ks {
            for name in order {
                let r = medium.field(&id(name), 0, 1.0e9, s2_rx(tc, 0), s2_at(tc, k));
                results[usize::from(name == "y2")].push(r.is_ok());
            }
        }
        results
    };
    // the points 57..=63 of the window of sample k are read for k in 60..=66 (|x - s_60| <= 3000 with x = (k - 3) * 1000)
    let want: Vec<bool> = [50i64, 60, 60, 62, 70, 61, 66, 67].iter().map(|k| !(60..=66).contains(k)).collect();
    let (a, b) = (make(["y1", "y2"]), make(["y2", "y1"]));
    assert_eq!(a[0], want, "y1, read first");
    assert_eq!(a[1], want, "y2, read second");
    assert_eq!(b, a, "swapping the order of the readers changes nothing");
}

#[test]
fn s2_m7_the_ring_counts_and_bounds() {
    let (tc, tr) = ((1000u64, 1u64), (500u64, 1u64));
    let fe = Memo::new(0);
    let tx = Lattice::new(vec![(Some(s2_grid(0, tc, 0)), 1.0e9)]);
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "x", 0, 0.0, 3000)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, tx, joined("test.memo", fe.clone(), 0, 1), Receive::Grids(vec![Some(s2_rx(tr, 0))])).unwrap();
    let pc = s2_pc(0, tc, 0, tr, 0, 3000);
    let read = |k: i64| -> Vec<i128> { rk_field(&pc, s2_q(s2_at(tr, k)), F_R, &lattice_comps(F_R + 250_000), (1.0, 0.0)).read };
    let eval = |k: i64| -> u64 {
        let before = fe.calls.load(Ordering::SeqCst);
        medium.field(&id("x"), 0, F_R as f64, s2_rx(tr, 0), s2_at(tr, k)).unwrap();
        fe.calls.load(Ordering::SeqCst) - before
    };
    // the first evaluation reads each point of its window once (receive hears the instant twice)
    assert_eq!(eval(300), read(300).len() as u64);
    // each next sample reads the points that are new
    let new = |from: i64, to: i64| read(to).iter().filter(|n| !read(from).contains(n)).count() as u64;
    for k in 301..320 {
        assert_eq!(eval(k), new(k - 1, k), "sample {k}");
    }
    // the same instant again reads nothing
    assert_eq!(eval(319), 0);
    // a step back that keeps the first point and shortens the end reads nothing, and the values stay those of a fresh run
    let k = (320..340).find(|&k| read(k - 1).first() == read(k).first() && read(k - 1).last() < read(k).last()).expect("a sample whose window starts where the last one did");
    eval(k);
    assert_eq!(eval(k - 1), 0, "only the upper end came back");
    // and the value is the one a medium that never saw the other read gives
    let fresh = s2_loopback(Memo::new(0), tr);
    let want = fresh.field(&id("x"), 0, F_R as f64, s2_rx(tr, 0), s2_at(tr, k - 1)).unwrap();
    let got = medium.field(&id("x"), 0, F_R as f64, s2_rx(tr, 0), s2_at(tr, k - 1)).unwrap();
    assert_eq!((got.0.to_bits(), got.1.to_bits()), (want.0.to_bits(), want.1.to_bits()), "the shortened request reads only its own points");
    // a step back past the first point starts the run again
    assert_eq!(eval(k - 40), read(k - 40).len() as u64);
}

#[test]
fn s2_w1_windows_rows() {
    let tc = (1000u64, 1u64);
    let lattice = Lattice::new(vec![(Some(s2_grid(0, tc, 0)), 1.0e9), (None, 1.0e9)]);
    let couplings = vec![
        coupling("tx", 0, "rx", 0, 0.0, 16_000),
        coupling("tx", 0, "rx", 0, 0.0, 40_000),
        coupling("tx", 0, "rx", 0, 0.0, 2500),
        coupling("tx", 0, "rx", 0, 0.0, 100),
        coupling("tx", 1, "rx", 0, 0.0, 2500),
        coupling("tx", 0, "rx", 1, 0.0, 2500),
        coupling("tx", 0, "hold", 0, 0.0, 2500),
    ];
    let spec = ChannelSpec { couplings, noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, R, lattice, Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, R, Arc::new(Silent), Receive::Grids(vec![Some(s2_rx(tc, 0)), None])).unwrap();
    medium.join(&run(), &id("hold"), &spec, 0, R, Arc::new(Silent), Receive::ZeroOrderHold).unwrap();
    let rows: Vec<(usize, u16, u16, RootInstant, Interpolation)> = medium.windows(&id("rx")).into_iter().map(|r| (r.coupling, r.tx_channel, r.rx_channel, r.window_ticks, r.kernel)).collect();
    let t = |n: i128| RootInstant { num: n, den: 1 };
    assert_eq!(
        rows,
        vec![(0, 0, 0, t(16_000), Interpolation::Full), (1, 0, 0, t(16_000), Interpolation::Full), (2, 0, 0, t(2500), Interpolation::Shrunk), (3, 0, 0, t(0), Interpolation::Zoh)],
        "a port without a grid has no row, and neither has a channel that declared none"
    );
    assert_eq!(medium.windows(&id("hold")), vec![], "a receiver that holds has no row");
    // a radio with a front end: the least delay of its channels (225) sets the budget, not the port's (10 000)
    let ports = [s2_grid(0, tc, 10), s2_grid(0, (5, 1), 45)];
    let fe: Arc<dyn FrontEnd> = Cfe::new(0, |port, rf, out| out.extend(rf.tx(port, 0)));
    let tx = Lattice::new(ports.iter().map(|g| (Some(*g), 1.0e9)).collect());
    let spec = ChannelSpec { couplings: vec![coupling("x", 0, "y", 0, 0.0, 100), coupling("x", 0, "y", 0, 0.0, 1000)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join_with_front_end(&run(), &id("x"), &spec, 0, R, tx, joined("test.fe", fe, 0, 2), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("y"), &spec, 0, R, Arc::new(Silent), Receive::Grids(vec![Some(s2_rx(tc, 0))])).unwrap();
    let rows: Vec<(RootInstant, Interpolation)> = medium.windows(&id("y")).into_iter().map(|r| (r.window_ticks, r.kernel)).collect();
    assert_eq!(rows, vec![(t(0), Interpolation::Zoh), (t(1225), Interpolation::Shrunk)]);
}

/// `constant_field` for a receiver that declared `rx_period`: the band-limited path.
fn constant_kernel_field(grid: TxGrid, f: f64, f_r: f64, r: u64, rx_period: Rational, delay_ns: u64, at: RootInstant) -> (f64, f64) {
    let spec = ChannelSpec { couplings: vec![coupling("tx", 0, "rx", 0, 0.0, delay_ns)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    medium.join(&run(), &id("tx"), &spec, 0, r, Arc::new(Constant { grid, frequency_hz: f }), Receive::ZeroOrderHold).unwrap();
    medium.join(&run(), &id("rx"), &spec, 0, r, Arc::new(Silent), Receive::Grids(vec![Some(RxGrid { period: rx_period, delay_samples: 0 })])).unwrap();
    medium.field(&id("rx"), 0, f_r, RxGrid { period: rx_period, delay_samples: 0 }, at).unwrap()
}

#[test]
fn s2_ch_04_q_an_unreduced_instant_is_heard_like_its_reduced_twin_through_the_kernel() {
    let grid = TxGrid { origin: RootInstant::tick(-1_000_000), period: Rational::new(1, 1).unwrap(), delay_samples: 0 };
    let unit = Rational::new(1, 1).unwrap();
    // on the receiver's frequency (pass-through) and off it (the kernel's weight and rotation, an `x` that is not reduced)
    for f in [1.0e9, 1.3e9] {
        let twin = constant_kernel_field(grid, f, 1.0e9, 1_000_000_000, unit, 1_000, RootInstant::tick(1));
        let huge = constant_kernel_field(grid, f, 1.0e9, 1_000_000_000, unit, 1_000, RootInstant { num: 1i128 << 126, den: 1i128 << 126 });
        assert_eq!(huge, twin, "{f} Hz");
        assert_ne!(twin, (0.0, 0.0), "{f} Hz: the reference hears the path");
    }
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "less a delay")]
fn s2_ch_04_p_an_instant_less_a_delay_that_does_not_fit_is_a_contract_violation_through_the_kernel() {
    let grid = TxGrid { origin: RootInstant::tick(0), period: Rational::new(1, 1).unwrap(), delay_samples: 0 };
    let _ = constant_kernel_field(grid, 1.0e9, 1.0e9, 1_000_000_000, Rational::new(1, 1).unwrap(), 1_000, RootInstant { num: i128::MIN + 5, den: 1 });
}

/// CH-15: a window that cannot be computed (a CH-8 obligation broken: the delay times the period overflows `i128`) asserts in debug.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "CH-15: the window of coupling")]
fn s2_w2_a_window_that_does_not_fit_is_a_contract_violation() {
    let grid = TxGrid { origin: RootInstant::tick(0), period: Rational::new(u64::MAX, 1).unwrap(), delay_samples: u64::MAX };
    let medium = s2_medium(Lattice::new(vec![(Some(grid), 1.0e9)]), 1000, Receive::Grids(vec![Some(s2_rx((1000, 1), 0))]));
    let _ = medium.windows(&id("rx"));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "CH-4: the point")]
fn s2_ch_04_o_a_point_that_does_not_fit_is_a_contract_violation_through_the_kernel() {
    let period = Rational::new((1u64 << 32) + 1, 1u64 << 32).unwrap();
    let grid = TxGrid { origin: RootInstant { num: 1, den: 1i128 << 100 }, period, delay_samples: 0 };
    let _ = constant_kernel_field(grid, 1.1e9, 1.0e9, 1_000_000_000, Rational::new(1, 1).unwrap(), 1000, RootInstant { num: i128::MAX, den: 3 });
}
