//! U-3: the example stages `lab.memory_polynomial` and `lab.phase_noise` (CH-13, MR-44): values by hand, the declared memory, the refusals and the `check` of an author's own test.
//! C-4: the example front end `lab.iq_mixer` (CH-14, MR-44): its values by hand on a Medium with a transmitter of the test's own (E1 - E4), its refusals (E5) and its `check` (E6).

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use ezsdr_acceptance::{experiments, lab, rig};
use ezsdr_hostmem::{dequantize, quantize};
use ezsdr_kernel::id::RunId;
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::stream::Direction;
use ezsdr_kernel::time::Rational;
use ezsdr_sim::SimRng;
use ezsdr_sim::channel::{ChannelSpec, Coupling, Joined, Medium, Radiated, Receive, RootInstant, RxGrid, Transmitter, TxGrid};
use ezsdr_sim::frontend::{FrontEnd, FrontEndContext};
use ezsdr_sim::stage::{self, Begin, Iq, Make, Place, Stage, StageContext, StageImpl, Why};
use serde_json::{Value, json};
use support::{T0, artifact, finish_at, root, spec_run_with_stages};

fn implementation(id: &str) -> StageImpl {
    lab::stages().into_iter().find(|stage| stage.id == id).unwrap_or_else(|| panic!("the lab has no stage {id}"))
}

fn make(id: &str, params: &Value) -> Result<Box<dyn Stage>, String> {
    let Make::Stage(make) = implementation(id).make else { panic!("a stage is made by a function") };
    let context = StageContext::new(Place::new(Ident::parse("radio").unwrap(), Direction::Rx, 0), SimRng::new(7, "lab.test"));
    make(params, context)
}

fn begin(why: Why) -> Begin {
    Begin::new(why, RootInstant::of_sample(0, Rational::new(1000, 1).unwrap(), 0), Rational::new(1_000_000, 1).unwrap(), 1.0e9, 0.0)
}

fn polynomial(coefficients: Value) -> Value {
    json!({ "model": "lab.memory_polynomial", "version": "lab.memory_polynomial 1", "coefficients": coefficients })
}

fn phase_noise(linewidth_hz: Value) -> Value {
    json!({ "model": "lab.phase_noise", "version": "lab.phase_noise 1", "linewidth_hz": linewidth_hz })
}

fn run(params: &Value, id: &str, input: &[Iq]) -> Vec<Iq> {
    let mut stage = make(id, params).expect("the parameters are accepted");
    stage.begin(&begin(Why::Burst));
    let mut samples = input.to_vec();
    stage.process(&mut samples);
    samples
}

fn real(values: &[f64]) -> Vec<Iq> {
    values.iter().map(|&re| Iq { re, im: 0.0 }).collect()
}

fn near(got: &[Iq], want: &[(f64, f64)]) {
    assert_eq!(got.len(), want.len());
    for (n, (got, want)) in got.iter().zip(want).enumerate() {
        assert!((got.re - want.0).abs() < 1e-12 && (got.im - want.1).abs() < 1e-12, "sample {n}: got ({}, {}), want {want:?}", got.re, got.im);
    }
}

#[test]
fn lab_memory_polynomial_by_hand() {
    // K = 3 orders, M = 2 taps: c0 = [1, 0.5], c1 = 0, c2 = [-0.1, 0].
    let params = polynomial(json!([[[1, 0], [0.5, 0]], [[0, 0], [0, 0]], [[-0.1, 0], [0, 0]]]));
    // A unit impulse: y[0] = 1 − 0.1·1·1², y[1] = 0.5, y[2] = 0.
    near(&run(&params, "lab.memory_polynomial", &real(&[1.0, 0.0, 0.0])), &[(0.9, 0.0), (0.5, 0.0), (0.0, 0.0)]);
    // |x| = 2 tells `|x|^k` from `|x|^(k + 1)`: y[0] = 2 − 0.1·2·2² = 1.2, y[1] = 0.5·2 = 1.
    near(&run(&params, "lab.memory_polynomial", &real(&[2.0, 0.0, 0.0])), &[(1.2, 0.0), (1.0, 0.0), (0.0, 0.0)]);
    // A complex coefficient on a complex sample, order 0 and order 1 (|x| = 5): i·(3+4i) = −4+3i, then ·5.
    let complex = polynomial(json!([[[0, 1]], [[0, 1]]]));
    near(&run(&complex, "lab.memory_polynomial", &[Iq { re: 3.0, im: 4.0 }]), &[(-4.0 - 20.0, 3.0 + 15.0)]);
    // A delayed tap of a higher order takes the magnitude of the delayed sample: c2 at tap 1 is 0.25, so y[1] = 0.25·x[0]·|x[0]|² = 0.25·2·4 = 2, though x[1] is 0.
    let delayed = polynomial(json!([[[0, 0], [0, 0]], [[0, 0], [0, 0]], [[0, 0], [0.25, 0]]]));
    near(&run(&delayed, "lab.memory_polynomial", &real(&[2.0, 0.0, 0.0])), &[(0.0, 0.0), (2.0, 0.0), (0.0, 0.0)]);
    // (iv) A coefficient and an input whose product leaves f64: the sample is infinite (the Mock stops the Run on it, MR-44), never a clamped value.
    let huge = polynomial(json!([[[1e300, 0]]]));
    let out = run(&huge, "lab.memory_polynomial", &real(&[1e10]));
    assert!(out[0].re.is_infinite(), "{:?}", out[0]);
    // A new burst starts with an empty history: after `begin`, a zero sample hears nothing of the previous burst's impulse.
    let mut stage = make("lab.memory_polynomial", &params).expect("the parameters are accepted");
    stage.begin(&begin(Why::Burst));
    stage.process(&mut real(&[1.0]));
    stage.begin(&begin(Why::Burst));
    let mut after = real(&[0.0]);
    stage.process(&mut after);
    near(&after, &[(0.0, 0.0)]);
}

#[test]
fn lab_memory_polynomial_declares_its_memory() {
    // M = 4: only the last tap of order 0 is set, so an impulse comes out three samples late and not again.
    let params = polynomial(json!([[[0, 0], [0, 0], [0, 0], [0.25, 0]]]));
    let mut input = vec![0.0; 8];
    input[0] = 1.0;
    let out = run(&params, "lab.memory_polynomial", &real(&input));
    let nonzero: Vec<usize> = (0..out.len()).filter(|&n| out[n] != Iq::ZERO).collect();
    assert_eq!(nonzero, vec![3], "{out:?}");
    assert_eq!(out[3], Iq { re: 0.25, im: 0.0 });
    assert_eq!(make("lab.memory_polynomial", &params).unwrap().memory(), 3);
    assert_eq!(stage::check(&implementation("lab.memory_polynomial"), &params), Ok(()));
}

#[test]
fn lab_memory_polynomial_refuses_bad_parameters() {
    let shape = "coefficients must be 1 ..= 16 rows of 1 ..= 1024 [re, im] pairs, all rows the same length";
    let refused = |params: Value| make("lab.memory_polynomial", &params).err().expect("the parameters are refused");
    assert_eq!(refused(json!({ "model": "lab.memory_polynomial", "version": "lab.memory_polynomial 1" })), "coefficients is required");
    assert_eq!(refused(polynomial(json!([]))), shape);
    assert_eq!(refused(polynomial(json!([[]]))), shape);
    assert_eq!(refused(polynomial(json!([[[1, 0], [0, 0]], [[1, 0]]]))), shape, "rows of different lengths");
    assert_eq!(refused(polynomial(Value::Array(vec![json!([[1, 0]]); 17]))), shape, "K = 17");
    assert_eq!(refused(polynomial(json!([Value::Array(vec![json!([1, 0]); 1025])]))), shape, "M = 1025");
    assert_eq!(refused(polynomial(json!([[[1]]]))), shape, "a pair of one number");
    assert_eq!(refused(polynomial(json!([[["1", 0]]]))), shape, "a string in a pair");
    assert_eq!(refused(json!({ "model": "lab.memory_polynomial", "version": "lab.memory_polynomial 1", "coefficients": [[[1, 0]]], "order": 3 })), "unknown field `order`");
    let row = Value::Array(vec![json!([1, 0]); 1024]);
    assert!(make("lab.memory_polynomial", &polynomial(Value::Array(vec![row; 16]))).is_ok(), "K = 16 and M = 1024 are the limits");
}

#[test]
fn lab_phase_noise_keeps_its_phase_across_begins() {
    let params = phase_noise(json!(1.0e4));
    let input = vec![Iq { re: 1.0, im: 0.0 }; 200];
    let whole = run(&params, "lab.phase_noise", &input);
    for why in [Why::Start, Why::Overrun, Why::Gap] {
        let mut stage = make("lab.phase_noise", &params).unwrap();
        let (mut first, mut second) = (input[..100].to_vec(), input[100..].to_vec());
        stage.begin(&begin(why));
        stage.process(&mut first);
        stage.begin(&begin(why));
        stage.process(&mut second);
        let split: Vec<Iq> = first.into_iter().chain(second).collect();
        let bits = |samples: &[Iq]| samples.iter().map(|s| (s.re.to_bits(), s.im.to_bits())).collect::<Vec<_>>();
        assert_eq!(bits(&split), bits(&whole), "a begin for {why:?} moved the phase or the random stream");
    }
}

#[test]
fn lab_phase_noise_steps_by_its_linewidth() {
    // rate 1 MS/s, linewidth 1e4 Hz: the phase step has variance 2π·1e4/1e6.
    let out = run(&phase_noise(json!(1.0e4)), "lab.phase_noise", &vec![Iq { re: 1.0, im: 0.0 }; 20_000]);
    let steps: Vec<f64> = out.windows(2).map(|pair| (pair[1] * pair[0].conj()).im.atan2((pair[1] * pair[0].conj()).re)).collect();
    let mean = steps.iter().sum::<f64>() / steps.len() as f64;
    let variance = steps.iter().map(|step| (step - mean).powi(2)).sum::<f64>() / steps.len() as f64;
    let want = 2.0 * std::f64::consts::PI * 1.0e4 / 1.0e6;
    assert!((variance - want).abs() < 0.1 * want, "variance {variance}, want {want} ± 10 % (seed 7, stream lab.test)");
    // A linewidth of 0 turns nothing.
    let input: Vec<Iq> = (0..100).map(|n| Iq { re: n as f64 * 0.01, im: 1.0 - n as f64 * 0.02 }).collect();
    assert_eq!(run(&phase_noise(json!(0)), "lab.phase_noise", &input), input);
    for params in [phase_noise(json!(1.0e4)), phase_noise(json!(0)), phase_noise(json!(1.0e9))] {
        assert_eq!(stage::check(&implementation("lab.phase_noise"), &params), Ok(()), "{params}");
    }
    let refused = |linewidth: Value| make("lab.phase_noise", &phase_noise(linewidth)).err().expect("refused");
    let range = "linewidth_hz must be a number in 0 ..= 1e9";
    assert_eq!(refused(json!(-1)), range);
    assert_eq!(refused(json!(1.0e9 + 1.0)), range);
    assert_eq!(refused(json!("100")), range);
    assert_eq!(make("lab.phase_noise", &json!({ "model": "lab.phase_noise", "version": "lab.phase_noise 1" })).err().unwrap(), "linewidth_hz is required");
    assert_eq!(make("lab.phase_noise", &json!({ "model": "lab.phase_noise", "version": "lab.phase_noise 1", "linewidth_hz": 1, "seed": 1 })).err().unwrap(), "unknown field `seed`");
}

// ---- lab.iq_mixer (C-4) ----

const MIXER: &str = "lab.iq_mixer";
/// The root tick rate of a Run (CH-2) and a 1 MS/s grid on it: every channel and the receiver are on 1 000-tick periods, so the band gate is `|f_source - f_receiver| < 1 MHz`.
const ROOT_HZ: u64 = 1_000_000_000;
const F_LO: f64 = 1.0e9;
/// The IQ channel's own carrier: `F_IQ >= rate_tx + rate_rx` (2 MHz) keeps the body (`f_LO + F_IQ`), the image (`f_LO - F_IQ`) and the leak (`f_LO`) out of each other's band.
const F_IQ: f64 = 3.0e6;

fn mixer(params: Value) -> Value {
    let mut object = json!({ "model": MIXER, "version": "lab.iq_mixer 1" });
    object.as_object_mut().unwrap().extend(params.as_object().expect("parameters are an object").clone());
    object
}

fn make_mixer(params: &Value) -> Result<Box<dyn FrontEnd>, String> {
    let Make::FrontEnd(make) = implementation(MIXER).make else { panic!("a front end is made by a function") };
    make(params, &FrontEndContext::new(0, "radio", 2, 1))
}

/// What the test's transmitter radiates: channel 0 (the local oscillator) `lo` at every label, or nothing; channel 1 (the IQ channel) `iq(label)`. Both on the grid `1 000 · n` from tick 0, no delay.
struct Wave {
    lo: Option<Radiated>,
    iq: Box<dyn Fn(i64) -> Option<Radiated> + Send + Sync>,
}

impl Transmitter for Wave {
    fn radiated(&self, channel: u16, at: RootInstant, back: u32) -> Option<Radiated> {
        let label = at.sample_at_or_before(0, Rational::new(1_000, 1).unwrap()).checked_sub(i64::from(back))?;
        match channel {
            0 => self.lo.filter(|_| label >= 0),
            1 => (self.iq)(label),
            _ => None,
        }
    }

    fn grid(&self, channel: u16) -> Option<TxGrid> {
        (channel < 2).then(|| TxGrid { origin: RootInstant::tick(0), period: Rational::new(1_000, 1).unwrap(), delay_samples: 0 })
    }
}

/// Never radiates (a plain receiver's transmitter).
struct Quiet;

impl Transmitter for Quiet {
    fn radiated(&self, _: u16, _: RootInstant, _: u32) -> Option<Radiated> {
        None
    }

    fn grid(&self, _: u16) -> Option<TxGrid> {
        None
    }
}

/// The oscillator: its amplitude is 0.5, which the mixer must not use (only the phase and the frequency, `unit()`), so a mixer that kept it would be off by a factor of two.
fn lo_on() -> Option<Radiated> {
    Some(Radiated { re: 0.3, im: 0.4, frequency_hz: F_LO })
}

fn iq_at(frequency_hz: f64, samples: &'static [(i64, f64, f64)]) -> Box<dyn Fn(i64) -> Option<Radiated> + Send + Sync> {
    Box::new(move |label| samples.iter().find(|(at, _, _)| *at == label).map(|&(_, re, im)| Radiated { re, im, frequency_hz }))
}

fn rx_grid() -> RxGrid {
    RxGrid { period: Rational::new(1_000, 1).unwrap(), delay_samples: 0 }
}

fn instant(label: i64) -> RootInstant {
    RootInstant::tick(1_000 * label)
}

fn coupling(rx: &str, gain_db: f64, phase_deg: f64) -> Coupling {
    Coupling { tx: Ident::parse("radio").unwrap(), tx_channel: 1, rx: Ident::parse(rx).unwrap(), rx_channel: 0, gain_db, delay_ns: 0, phase_deg }
}

/// A Medium with the radio `radio` (the mixer made from `params`, the transmitter `wave`) coupled by its IQ channel to its own receive channel 0 and, when `plain`, to the receiver `rx` of no front end.
fn scene(params: &Value, wave: Wave, gain_db: f64, phase_deg: f64, plain: bool) -> Arc<Medium> {
    let front_end = make_mixer(params).expect("the parameters are accepted");
    let spec = ChannelSpec { couplings: vec![coupling(if plain { "rx" } else { "radio" }, gain_db, phase_deg)], noise_dbfs_at_0db_gain: BTreeMap::new() };
    let medium = Medium::new();
    let run = RunId::from_string("lab-run".to_owned());
    let joined = Joined { model: MIXER.to_owned(), window: front_end.window(), front_end: Arc::from(front_end), tx_channels: 2 };
    medium.join_with_front_end(&run, &Ident::parse("radio").unwrap(), &spec, 0, ROOT_HZ, Arc::new(wave), joined, Receive::ZeroOrderHold).unwrap();
    if plain {
        medium.join(&run, &Ident::parse("rx").unwrap(), &spec, 0, ROOT_HZ, Arc::new(Quiet), Receive::ZeroOrderHold).unwrap();
    }
    medium
}

// Complex numbers as (re, im), written out here so that the expected values do not use the code under test.
type C = (f64, f64);

fn mul(a: C, b: C) -> C {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

fn conj(a: C) -> C {
    (a.0, -a.1)
}

fn add(a: C, b: C) -> C {
    (a.0 + b.0, a.1 + b.1)
}

fn scale(a: C, k: f64) -> C {
    (a.0 * k, a.1 * k)
}

fn db(x: f64) -> f64 {
    10f64.powf(x / 20.0)
}

fn polar(db_amplitude: f64, deg: f64) -> C {
    let (amplitude, angle) = (db(db_amplitude), deg.to_radians());
    (amplitude * angle.cos(), amplitude * angle.sin())
}

/// `(mu, nu)` of a mixer with amplitude mismatch `imbalance_db` and phase mismatch `imbalance_deg`: `(1 ± a·e^{jφ}) / 2`.
fn mu_nu(imbalance_db: f64, imbalance_deg: f64) -> (C, C) {
    let skew = polar(imbalance_db, imbalance_deg);
    (((1.0 + skew.0) / 2.0, skew.1 / 2.0), ((1.0 - skew.0) / 2.0, -skew.1 / 2.0))
}

fn field(medium: &Medium, radio: &str, own_hz: f64, label: i64) -> C {
    medium.field(&Ident::parse(radio).unwrap(), 0, own_hz, rx_grid(), instant(label)).expect("the evaluation does not fail")
}

fn assert_near(got: C, want: C, what: &str) {
    assert!((got.0 - want.0).abs() < 1e-12 && (got.1 - want.1).abs() < 1e-12, "{what}: got {got:?}, want {want:?}");
}

/// E1: with `mu = 1` and `nu = 0` (no mismatch) and one tap, the receive channel hears `g² · G · x` when the oscillator runs, and nothing when it is off or the IQ channel is silent (the leak is absent).
#[test]
fn lab_iq_mixer_lo_off_and_on() {
    // g = -6 dB per pass (g² = -12 dB), G the coupling's -3 dB at 0 degrees; x = (0.25, -0.5) at label 4.
    let params = mixer(json!({ "lo_channel": 0, "iq_channel": 1, "gain_db": -6.0 }));
    let wave = |lo: Option<Radiated>| Wave { lo, iq: iq_at(F_IQ, &[(4, 0.25, -0.5)]) };
    let on = scene(&params, wave(lo_on()), -3.0, 0.0, false);
    let want = scale((0.25, -0.5), db(-6.0) * db(-6.0) * db(-3.0));
    assert_near(field(&on, "radio", F_IQ, 4), want, "the oscillator runs");
    assert!(want.0.abs() > 1e-3, "the expected value is not zero: {want:?}");
    assert_eq!(field(&on, "radio", F_IQ, 5), (0.0, 0.0), "the IQ channel is silent at label 5: no leak is configured");
    let off = scene(&params, wave(None), -3.0, 0.0, false);
    assert_eq!(field(&off, "radio", F_IQ, 4), (0.0, 0.0), "the oscillator is off: nothing is heard");
}

/// E1b: a mismatch of 1.5 dB and 20 degrees and a coupling of 30 degrees: `g² · (G·mu²·x + conj(G)·|nu|²·x)`, the sideband on the body and the image's conjugate heard back through the same mixer, for a complex x.
#[test]
fn lab_iq_mixer_with_imbalance() {
    let params = mixer(json!({ "lo_channel": 0, "iq_channel": 1, "gain_db": -6.0, "imbalance_db": 1.5, "imbalance_deg": 20.0 }));
    let x = (0.25, -0.5);
    let medium = scene(&params, Wave { lo: lo_on(), iq: iq_at(F_IQ, &[(4, 0.25, -0.5)]) }, -3.0, 30.0, false);
    let (mu, nu) = mu_nu(1.5, 20.0);
    let g = polar(-3.0, 30.0);
    let want = scale(add(mul(g, mul(mul(mu, mu), x)), mul(conj(g), scale(x, nu.0 * nu.0 + nu.1 * nu.1))), db(-6.0) * db(-6.0));
    let got = field(&medium, "radio", F_IQ, 4);
    assert_near(got, want, "the sideband and the image");
    // The two terms are told apart: without the image's term (a mixer of `nu = 0`) the value is another.
    let without = scale(mul(g, mul(mul(mu, mu), x)), db(-6.0) * db(-6.0));
    assert!((got.0 - without.0).abs() + (got.1 - without.1).abs() > 1e-3, "the image's term is not negligible: {got:?} against {without:?}");
}

/// E2: before the first IQ burst the oscillator's leak is heard at the oscillator's frequency: `g² · (G·mu·leak + conj(G)·nu·conj(leak))` on a receiver tuned to 0 Hz (`mu = 1, nu = 0` first, `g² · G · leak`).
#[test]
fn lab_iq_mixer_leaks_before_the_first_iq_burst() {
    let params = |extra: Value| {
        let mut object = json!({ "lo_channel": 0, "iq_channel": 1, "gain_db": -6.0, "lo_leak_dbc": -20.0 });
        object.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        mixer(object)
    };
    // The first IQ sample is at label 9; the receiver is asked at label 3.
    let wave = || Wave { lo: lo_on(), iq: iq_at(F_IQ, &[(9, 0.5, 0.0)]) };
    let plain = scene(&params(json!({})), wave(), -3.0, 0.0, false);
    assert_near(field(&plain, "radio", 0.0, 3), (db(-12.0) * db(-3.0) * 0.1, 0.0), "mu = 1, nu = 0");
    let skewed = scene(&params(json!({ "imbalance_db": 1.5, "imbalance_deg": 20.0 })), wave(), -3.0, 30.0, false);
    let (mu, nu) = mu_nu(1.5, 20.0);
    let g = polar(-3.0, 30.0);
    let leak = (0.1, 0.0);
    let want = scale(add(mul(g, mul(mu, leak)), mul(conj(g), mul(nu, conj(leak)))), db(-12.0));
    assert_near(field(&skewed, "radio", 0.0, 3), want, "the general form");
    // The oscillator off: no leak either.
    let off = scene(&params(json!({})), Wave { lo: None, iq: iq_at(F_IQ, &[(9, 0.5, 0.0)]) }, -3.0, 0.0, false);
    assert_eq!(field(&off, "radio", 0.0, 3), (0.0, 0.0));
}

/// E3a: before quantization, a plain receiver at `f_LO - F_IQ` hears the image `nu · conj(x) · l · G` and one at `f_LO + F_IQ` the body `mu · x · l · G` (`l` the oscillator's unit direction times `g`), so the image to body
/// power is `|nu/mu|²`; the three components (body, image, leak) are out of each other's band, `F_IQ` being above `rate_tx + rate_rx`.
#[test]
fn lab_iq_mixer_image_ratio_before_quantization() {
    let params = mixer(json!({ "lo_channel": 0, "iq_channel": 1, "gain_db": -2.0, "imbalance_db": 1.0, "imbalance_deg": 5.0, "lo_leak_dbc": -30.0 }));
    let x = (0.25, -0.5);
    let medium = scene(&params, Wave { lo: lo_on(), iq: iq_at(F_IQ, &[(4, 0.25, -0.5)]) }, 0.0, 0.0, true);
    let (mu, nu) = mu_nu(1.0, 5.0);
    let l = scale((0.6, 0.8), db(-2.0));
    let body = field(&medium, "rx", F_LO + F_IQ, 4);
    let image = field(&medium, "rx", F_LO - F_IQ, 4);
    assert_near(body, mul(mul(mu, x), l), "the body");
    assert_near(image, mul(mul(nu, conj(x)), l), "the image, conjugated");
    let power = |c: C| c.0 * c.0 + c.1 * c.1;
    let want = power(nu) / power(mu);
    assert!(want > 1e-4 && want < 1e-1, "a ratio that a wrong formula would miss: {want}");
    assert!(((power(image) / power(body)) / want - 1.0).abs() < 1e-9, "image to body {}, want {want}", power(image) / power(body));
    // The leak is a third component at the oscillator's own frequency.
    assert_near(field(&medium, "rx", F_LO, 2), mul(scale((1.0, 0.0), 10f64.powf(-30.0 / 20.0)), l), "the leak, with the IQ channel silent");
    // The oscillator off: the radiate of the IQ port puts out nothing at all, not the body, the image or the leak.
    let off = scene(&params, Wave { lo: None, iq: iq_at(F_IQ, &[(4, 0.25, -0.5)]) }, 0.0, 0.0, true);
    for (name, hz, label) in [("body", F_LO + F_IQ, 4), ("image", F_LO - F_IQ, 4), ("leak", F_LO, 2)] {
        assert_eq!(field(&off, "rx", hz, label), (0.0, 0.0), "the oscillator is off: no {name}");
    }
}

/// E4: a FIR of three taps: after the burst's last sample (label 12) the tail lasts two more samples and then is zero; a retune inside the window drops the samples of the older carrier.
#[test]
fn lab_iq_mixer_tail_after_eob() {
    let params = mixer(json!({ "lo_channel": 0, "iq_channel": 1, "taps": [[1, 0], [0.5, 0], [0.25, 0]] }));
    // x = 1, 2, 4 at labels 10, 11, 12.
    let medium = scene(&params, Wave { lo: lo_on(), iq: iq_at(F_IQ, &[(10, 1.0, 0.0), (11, 2.0, 0.0), (12, 4.0, 0.0)]) }, 0.0, 0.0, false);
    // l is the oscillator's unit direction, whose square-modulus is 1 (g = 1): the receiver hears the FIR output.
    let hears = |label: i64| field(&medium, "radio", F_IQ, label);
    assert_eq!(hears(9), (0.0, 0.0), "before the burst");
    assert_near(hears(10), (1.0, 0.0), "y10 = x10");
    assert_near(hears(11), (2.0 + 0.5 * 1.0, 0.0), "y11 = x11 + 0.5 x10");
    assert_near(hears(12), (4.0 + 0.5 * 2.0 + 0.25 * 1.0, 0.0), "y12");
    assert_near(hears(13), (0.5 * 4.0 + 0.25 * 2.0, 0.0), "the tail, first sample after the burst");
    assert_near(hears(14), (0.25 * 4.0, 0.0), "the tail, second sample after the burst");
    assert_eq!(hears(15), (0.0, 0.0), "the tail is two samples long: the window is two");
    // A retune at label 13 (x12 at F_IQ, x13 at 2 F_IQ): the FIR sums only the newest carrier's samples, so y13 = h0 x13, and the receiver is tuned to the new carrier.
    let retuned = Wave {
        lo: lo_on(),
        iq: Box::new(|label| match label {
            11 | 12 => Some(Radiated { re: 2.0, im: 0.0, frequency_hz: F_IQ }),
            13 => Some(Radiated { re: 8.0, im: 0.0, frequency_hz: 2.0 * F_IQ }),
            _ => None,
        }),
    };
    let medium = scene(&params, retuned, 0.0, 0.0, false);
    assert_near(field(&medium, "radio", 2.0 * F_IQ, 13), (8.0, 0.0), "the older carrier's samples are not summed");
    // With a mismatch the image is made of the newest sample alone: `nu * conj(x_k) * l` at each of the burst's labels (no FIR on it), and nothing after the burst's last sample, though the body's tail goes on.
    let params = mixer(json!({ "lo_channel": 0, "iq_channel": 1, "imbalance_db": 1.0, "imbalance_deg": 5.0, "taps": [[1, 0], [0.5, 0], [0.25, 0]] }));
    let xs: [(i64, f64, f64); 3] = [(10, 1.0, 0.5), (11, 2.0, -1.0), (12, 4.0, 0.25)];
    let medium = scene(&params, Wave { lo: lo_on(), iq: iq_at(F_IQ, &[(10, 1.0, 0.5), (11, 2.0, -1.0), (12, 4.0, 0.25)]) }, 0.0, 0.0, true);
    let (_, nu) = mu_nu(1.0, 5.0);
    for (label, re, im) in xs {
        assert_near(field(&medium, "rx", F_LO - F_IQ, label), mul(mul(nu, conj((re, im))), (0.6, 0.8)), "the image of the newest sample");
    }
    assert_eq!(field(&medium, "rx", F_LO - F_IQ, 13), (0.0, 0.0), "no image after the burst's last sample");
    assert!(field(&medium, "rx", F_LO + F_IQ, 13).0.abs() > 1e-3, "the body's tail goes on at label 13");
}

/// E5: `make` refuses what a mixer cannot be, with the parameter named: the channels (required, different, below the radio's two transmit channels), a dB outside ±400 or not a number, a tap of the wrong shape, no taps or too many, an unknown key.
/// 65 537 taps (window 65 536) are accepted by `make`; the reader's own 1 MiB limit on `sim.radios` is another, which 65 537 short taps stay under.
#[test]
fn lab_iq_mixer_refuses() {
    let base = || json!({ "lo_channel": 0, "iq_channel": 1 });
    let with = |key: &str, value: Value| {
        let mut object = base();
        object[key] = value;
        mixer(object)
    };
    let refused = |params: Value| make_mixer(&params).err().expect("the parameters are refused");
    assert!(make_mixer(&mixer(base())).is_ok(), "everything but the two channels has a default");
    assert_eq!(refused(mixer(json!({ "iq_channel": 1 }))), "lo_channel is required");
    assert_eq!(refused(mixer(json!({ "lo_channel": 0 }))), "iq_channel is required");
    assert_eq!(refused(mixer(json!({ "lo_channel": 1, "iq_channel": 1 }))), "lo_channel and iq_channel must be different channels");
    assert_eq!(refused(mixer(json!({ "lo_channel": 2, "iq_channel": 1 }))), "lo_channel 2 is not one of the radio's 2 transmit channels");
    assert_eq!(refused(mixer(json!({ "lo_channel": 0, "iq_channel": 2 }))), "iq_channel 2 is not one of the radio's 2 transmit channels");
    assert_eq!(refused(with("lo_channel", json!("0"))), "lo_channel must be a channel number");
    assert_eq!(refused(with("iq_channel", json!(-1))), "iq_channel must be a channel number");
    for key in ["gain_db", "imbalance_db", "lo_leak_dbc"] {
        for good in [json!(400.0), json!(-400), json!(0)] {
            assert!(make_mixer(&with(key, good.clone())).is_ok(), "{key} {good}");
        }
        for bad in [json!(400.0001), json!(-400.0001), json!(f64::NAN), json!("3"), json!(null)] {
            assert_eq!(refused(with(key, bad.clone())), format!("{key} must be a number in -400 ..= 400"), "{key} {bad}");
        }
    }
    assert_eq!(refused(with("imbalance_deg", json!("3"))), "imbalance_deg must be a finite number");
    assert!(make_mixer(&with("imbalance_deg", json!(-720.5))).is_ok(), "a phase in degrees has no bound but being finite");
    let taps = "taps must be 1 ..= 65537 [re, im] pairs of finite numbers";
    for bad in [json!([]), json!([1]), json!([[1]]), json!([[1, 0, 0]]), json!([["1", 0]]), json!("taps"), Value::Array(vec![json!([1, 0]); 65_538])] {
        assert_eq!(refused(with("taps", bad.clone())), taps, "{}", bad.to_string().chars().take(40).collect::<String>());
    }
    let longest = make_mixer(&with("taps", Value::Array(vec![json!([1, 0]); 65_537]))).expect("65 537 taps are accepted");
    assert_eq!(longest.window(), 65_536);
    assert_eq!(make_mixer(&with("taps", json!([[1, 0], [0, 0], [0, 0]]))).unwrap().window(), 2);
    assert_eq!(make_mixer(&mixer(base())).unwrap().window(), 0, "the default tap list is one tap");
    assert_eq!(refused(with("foo", json!(1))), "unknown field `foo`");
}

/// E6: `stage::check` passes the example mixer with a mismatch, a leak and a tail: the check's transmitter radiates on all four channels (it is made with four transmit channels, here 0 and 1 are the mixer's).
#[test]
fn lab_iq_mixer_passes_check() {
    let params = mixer(json!({ "lo_channel": 0, "iq_channel": 1, "gain_db": -3.0, "imbalance_db": 0.5, "imbalance_deg": 3.0, "lo_leak_dbc": -35.0, "taps": [[1.0, 0.0], [0.04, -0.01], [0.01, 0.0]] }));
    assert_eq!(stage::check(&implementation(MIXER), &params), Ok(()));
    assert_eq!(stage::check(&implementation(MIXER), &mixer(json!({ "lo_channel": 3, "iq_channel": 2 }))), Ok(()), "the check's radio has four transmit channels");
    let refused = stage::check(&implementation(MIXER), &mixer(json!({ "lo_channel": 0, "iq_channel": 1, "taps": [[1.0, 0.0]], "bogus": 1 })));
    assert_eq!(refused, Err("unknown field `bogus`".to_owned()), "a refusal of `make` comes back as it is");
}

/// What the radio's Mock puts on the wire of one component `x`: `D(Q(x))` (RM-13).
fn on_wire(x: f64) -> f64 {
    f64::from(dequantize(quantize(x as f32)))
}

/// A Spec Run on the `ideal` profile (no random local oscillator) of the radio `x` (the mixer of `params`: the oscillator repeated on stream 0 from sample 2 000, an IQ burst of 1 000 constant samples on stream 1 at sample 5 000, each channel
/// on its own stream at 1 MS/s, the IQ channel tuned to `F_IQ`) and the plain receiver `r` tuned to `rx_hz`, coupled from `x`'s IQ channel at 0 dB: the 20 000 samples `r` captured, as `(re, im)`.
fn mixer_capture(name: &str, params: &Value, rx_hz: f64) -> Vec<(f32, f32)> {
    let (lo_bytes, lo) = experiments::waveform_of(&vec![(0.6, 0.8); 1_000]);
    let (iq_bytes, mut iq) = experiments::waveform_of(&vec![(0.25, -0.5); 1_000]);
    iq.id = Ident::parse("iq_waveform").unwrap();
    let mut spec = experiments::link("x", "r", 1.0e6, &lo, 2_000, 20_000);
    let requires = spec["resources"]["x"]["requires"].as_object_mut().unwrap();
    requires.insert("radio.tx.c1.stream".to_owned(), json!({ "kind": "eq", "value": 1 }));
    requires.insert("radio.tx.s1.sample_rate_hz".to_owned(), json!({ "kind": "eq", "value": 1.0e6 }));
    requires.insert("radio.tx.c1.frequency_hz".to_owned(), json!({ "kind": "eq", "value": F_IQ }));
    spec["resources"]["r"]["requires"]["radio.rx.c0.frequency_hz"] = json!({ "kind": "eq", "value": rx_hz });
    let burst = |at: i64, path: &str, waveform: &Value, repeat: bool| json!({ "at": { "clock": "x", "offset_ticks": at }, "action": { "kind": "tx_burst", "target": { "kind": "resource", "resource": "x", "path": path }, "waveform": waveform, "repeat": repeat, "late_policy": "send_asap_and_flag", "metadata": {} } });
    spec["schedule"] = json!([burst(2_000, "tx/s0", &serde_json::to_value(&lo).unwrap(), true), burst(5_000, "tx/s1", &serde_json::to_value(&iq).unwrap(), false)]);
    let environment = json!({
        "sim.seed": 0,
        "sim.channel": { "couplings": [{ "tx": "x", "tx_channel": 1, "rx": "r", "rx_channel": 0, "gain_db": 0.0 }] },
        "sim.radios": { "x": { "frontend": params } },
    });
    let temp = rig::TempDir::new(name);
    let profile = rig::link_profile("ideal", "x", "r", false, &temp.0, environment);
    let run = spec_run_with_stages(&spec, &profile, BTreeMap::from([(lo.hash, lo_bytes), (iq.hash, iq_bytes)]), lab::stages());
    let clock = root(&run);
    let manifest = finish_at(run, clock, T0 + 30_000_000);
    assert!(!matches!(manifest.termination.reason, ezsdr_kernel::run::Termination::Failed { .. }), "{:?}", manifest.termination.reason);
    rig::read_capture(artifact(&manifest, "rec", 0), 1).remove(0)
}

/// E3b: the same scene on the Mock, with the plain receiver `r` tuned to the body (`f_LO + F_IQ`) and to the image (`f_LO - F_IQ`): the 1 000 samples of the burst, and no others, are what the formula gives after the wire's quantization,
/// `D(Q(f32(value)))` for each component, from the samples the transmitter put on the wire (`D(Q(x))` too).
#[test]
fn lab_iq_mixer_image_on_the_mock() {
    let params = json!({ "model": MIXER, "version": "lab.iq_mixer 1", "lo_channel": 0, "iq_channel": 1, "gain_db": -2.0, "imbalance_db": 1.0, "imbalance_deg": 5.0 });
    let (mu, nu) = mu_nu(1.0, 5.0);
    let x = (on_wire(0.25), on_wire(-0.5));
    let lo = (on_wire(0.6), on_wire(0.8));
    let l = scale(scale(lo, 1.0 / lo.0.hypot(lo.1)), db(-2.0));
    for (name, rx_hz, value) in [("body", F_LO + F_IQ, mul(mul(mu, x), l)), ("image", F_LO - F_IQ, mul(mul(nu, conj(x)), l))] {
        let samples = mixer_capture(&format!("c4-e3b-{name}"), &params, rx_hz);
        let want = (on_wire(value.0) as f32, on_wire(value.1) as f32);
        assert!(want.0.abs() > 1e-3 || want.1.abs() > 1e-3, "{name}: the expected value is not zero: {want:?}");
        let heard: Vec<(f32, f32)> = samples.iter().copied().filter(|sample| *sample != (0.0, 0.0)).collect();
        assert_eq!(heard.len(), 1_000, "{name}: the burst's 1 000 samples and nothing else (no leak is configured)");
        assert!(heard.iter().all(|sample| *sample == want), "{name}: want {want:?}, heard {:?}", heard.iter().find(|sample| **sample != want));
    }
}
