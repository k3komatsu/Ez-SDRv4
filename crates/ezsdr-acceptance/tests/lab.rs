//! U-3: the example stages `lab.memory_polynomial` and `lab.phase_noise` (CH-13, MR-44): values by hand, the declared memory, the refusals and the `check` of an author's own test.

use ezsdr_acceptance::lab;
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::stream::Direction;
use ezsdr_kernel::time::Rational;
use ezsdr_sim::SimRng;
use ezsdr_sim::channel::RootInstant;
use ezsdr_sim::stage::{self, Begin, Iq, Make, Place, Stage, StageContext, StageImpl, Why};
use serde_json::{Value, json};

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
    json!({ "model": "lab.memory_polynomial", "hash": "lab.memory_polynomial 1", "coefficients": coefficients })
}

fn phase_noise(linewidth_hz: Value) -> Value {
    json!({ "model": "lab.phase_noise", "hash": "lab.phase_noise 1", "linewidth_hz": linewidth_hz })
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
    assert_eq!(refused(json!({ "model": "lab.memory_polynomial", "hash": "lab.memory_polynomial 1" })), "coefficients is required");
    assert_eq!(refused(polynomial(json!([]))), shape);
    assert_eq!(refused(polynomial(json!([[]]))), shape);
    assert_eq!(refused(polynomial(json!([[[1, 0], [0, 0]], [[1, 0]]]))), shape, "rows of different lengths");
    assert_eq!(refused(polynomial(Value::Array(vec![json!([[1, 0]]); 17]))), shape, "K = 17");
    assert_eq!(refused(polynomial(json!([Value::Array(vec![json!([1, 0]); 1025])]))), shape, "M = 1025");
    assert_eq!(refused(polynomial(json!([[[1]]]))), shape, "a pair of one number");
    assert_eq!(refused(polynomial(json!([[["1", 0]]]))), shape, "a string in a pair");
    assert_eq!(refused(json!({ "model": "lab.memory_polynomial", "hash": "lab.memory_polynomial 1", "coefficients": [[[1, 0]]], "order": 3 })), "unknown field `order`");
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
    assert_eq!(make("lab.phase_noise", &json!({ "model": "lab.phase_noise", "hash": "lab.phase_noise 1" })).err().unwrap(), "linewidth_hz is required");
    assert_eq!(make("lab.phase_noise", &json!({ "model": "lab.phase_noise", "hash": "lab.phase_noise 1", "linewidth_hz": 1, "seed": 1 })).err().unwrap(), "unknown field `seed`");
}
