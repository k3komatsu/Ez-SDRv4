//! Example stages for `sim.radios` (CH-13, MR-44): `lab.memory_polynomial`, a transmit power amplifier with memory, and `lab.phase_noise`, a receive local oscillator with Wiener phase noise.
//! They are examples, not a promise of the Vocabulary: the ids and the parameters may change, and requests for an image or a spur are not taken. A stage of one's own goes in one's own crate,
//! into a server that calls `ezsdr_server::run_process` (as `ezsdr-example-server`'s `main` does), and is tried with `ezsdr_sim::stage::check` in one's own test.
//! `hash` is the author's label of the implementation: change it when the stage's output changes (KL-18).

use ezsdr_sim::SimRng;
use ezsdr_sim::channel::gaussian_pair;
use ezsdr_sim::stage::{Begin, Iq, Make, Stage, StageContext, StageImpl};
use serde_json::Value;

/// The most rows (orders) of `lab.memory_polynomial`'s `coefficients`.
const MAX_ORDERS: usize = 16;
/// The most columns (taps) of `lab.memory_polynomial`'s `coefficients`; a repeat of a waveform runs `⌈(M − 1) / L⌉ + 1` periods to warm the memory up, so M is bounded.
const MAX_TAPS: usize = 1024;
/// The largest `linewidth_hz` of `lab.phase_noise`.
const MAX_LINEWIDTH_HZ: f64 = 1.0e9;

/// The two example stages, `lab.memory_polynomial` and `lab.phase_noise`.
pub fn stages() -> Vec<StageImpl> {
    vec![
        StageImpl { id: "lab.memory_polynomial".to_owned(), hash: "lab.memory_polynomial 1".to_owned(), make: Make::Stage(make_memory_polynomial) },
        StageImpl { id: "lab.phase_noise".to_owned(), hash: "lab.phase_noise 1".to_owned(), make: Make::Stage(make_phase_noise) },
    ]
}

/// Refuses a key that is not `model`, `hash` or one of `known`.
fn only_keys(params: &Value, known: &[&str]) -> Result<(), String> {
    let object = params.as_object().ok_or("the stage's parameters must be an object")?;
    match object.keys().find(|key| !["model", "hash"].contains(&key.as_str()) && !known.contains(&key.as_str())) {
        Some(key) => Err(format!("unknown field `{key}`")),
        None => Ok(()),
    }
}

/// `y[n] = Σ_{k<K} Σ_{m<M} c[k][m] · x[n−m] · |x[n−m]|^k`: a transmit power amplifier with memory. Parameter `coefficients`: K rows (orders) of M `[re, im]` pairs (taps), no default.
/// Ceiling: the samples before a burst are zero, and a large coefficient or order can overflow to a non-finite sample, which stops the Run (MR-44).
struct MemoryPolynomial {
    /// `coefficients[k][m]`.
    coefficients: Vec<Vec<Iq>>,
    /// `window[m]` is `x[n−m]`.
    window: Vec<Iq>,
}

const COEFFICIENTS_SHAPE: &str = "coefficients must be 1 ..= 16 rows of 1 ..= 1024 [re, im] pairs, all rows the same length";

fn read_pair(value: &Value) -> Option<Iq> {
    let pair = value.as_array()?;
    match pair.as_slice() {
        [re, im] => Some(Iq { re: re.as_f64()?, im: im.as_f64()? }),
        _ => None,
    }
}

fn read_coefficients(value: &Value) -> Result<Vec<Vec<Iq>>, String> {
    let rows = value.as_array().filter(|rows| (1..=MAX_ORDERS).contains(&rows.len())).ok_or(COEFFICIENTS_SHAPE)?;
    let coefficients: Vec<Vec<Iq>> = rows
        .iter()
        .map(|row| row.as_array().filter(|row| (1..=MAX_TAPS).contains(&row.len())).and_then(|row| row.iter().map(read_pair).collect::<Option<Vec<Iq>>>()))
        .collect::<Option<_>>()
        .ok_or(COEFFICIENTS_SHAPE)?;
    if coefficients.iter().any(|row| row.len() != coefficients[0].len()) {
        return Err(COEFFICIENTS_SHAPE.to_owned());
    }
    Ok(coefficients)
}

fn make_memory_polynomial(params: &Value, _context: StageContext) -> Result<Box<dyn Stage>, String> {
    only_keys(params, &["coefficients"])?;
    let coefficients = read_coefficients(params.get("coefficients").ok_or("coefficients is required")?)?;
    let taps = coefficients[0].len();
    Ok(Box::new(MemoryPolynomial { coefficients, window: vec![Iq::ZERO; taps] }))
}

impl Stage for MemoryPolynomial {
    fn begin(&mut self, _begin: &Begin) {
        self.window.fill(Iq::ZERO);
    }

    fn process(&mut self, samples: &mut [Iq]) {
        for sample in samples {
            self.window.rotate_right(1);
            self.window[0] = *sample;
            let mut y = Iq::ZERO;
            for (m, x) in self.window.iter().enumerate() {
                let magnitude = x.re.hypot(x.im);
                for (k, row) in self.coefficients.iter().enumerate() {
                    y = y + row[m] * *x * magnitude.powi(k as i32);
                }
            }
            *sample = y;
        }
    }

    fn memory(&self) -> usize {
        self.window.len() - 1
    }
}

/// A receive local oscillator with Wiener phase noise: each sample the phase takes a step `σ·g`, `g` standard normal and `σ = sqrt(2π · linewidth_hz / rate)`, and the sample is turned by it.
/// Parameter `linewidth_hz` (0 ..= 1e9), no default. `begin` keeps the phase and the random stream, so a segment goes on where the last ended (CH-13).
/// Ceilings: samples the Mock lost (an overrun, a sequence error) and the time a stream is stopped do not advance the phase; on a transmit channel the phase repeats with a repeated waveform's period.
struct PhaseNoise {
    linewidth_hz: f64,
    sigma: f64,
    phase: f64,
    rng: SimRng,
}

fn make_phase_noise(params: &Value, context: StageContext) -> Result<Box<dyn Stage>, String> {
    only_keys(params, &["linewidth_hz"])?;
    let linewidth_hz =
        params.get("linewidth_hz").ok_or("linewidth_hz is required")?.as_f64().filter(|width| (0.0..=MAX_LINEWIDTH_HZ).contains(width)).ok_or("linewidth_hz must be a number in 0 ..= 1e9")?;
    Ok(Box::new(PhaseNoise { linewidth_hz, sigma: 0.0, phase: 0.0, rng: context.rng }))
}

impl Stage for PhaseNoise {
    fn begin(&mut self, begin: &Begin) {
        let rate = begin.rate.num() as f64 / begin.rate.den() as f64;
        self.sigma = (2.0 * std::f64::consts::PI * self.linewidth_hz / rate).sqrt();
    }

    fn process(&mut self, samples: &mut [Iq]) {
        for sample in samples {
            self.phase += self.sigma * gaussian_pair(&mut self.rng).0;
            *sample = *sample * Iq { re: self.phase.cos(), im: self.phase.sin() };
        }
    }
}
