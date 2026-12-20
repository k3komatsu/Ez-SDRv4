//! Example stages for `sim.radios` (CH-13, MR-44): `lab.memory_polynomial`, a transmit power amplifier with memory, and `lab.phase_noise`, a receive local oscillator with Wiener phase noise; and an example
//! front end (CH-14, MR-45), `lab.iq_mixer`, an external IQ mixer driven by one channel's local oscillator.
//! They are examples, not a promise of the Vocabulary: the ids and the parameters may change, and more models may be added. A stage of one's own goes in one's own crate,
//! into a server that calls `ezsdr_server::run_process` (as `ezsdr-example-server`'s `main` does), and is tried with `ezsdr_sim::stage::check` in one's own test.
//! `hash` is the author's label of the implementation: change it when the stage's output changes (KL-18).

use ezsdr_sim::SimRng;
use ezsdr_sim::channel::gaussian_pair;
use ezsdr_sim::frontend::{Air, FrontEnd, FrontEndContext, Rf, Tone};
use ezsdr_sim::stage::{Begin, Iq, Make, Stage, StageContext, StageImpl};
use serde_json::Value;

/// The most rows (orders) of `lab.memory_polynomial`'s `coefficients`.
const MAX_ORDERS: usize = 16;
/// The most columns (taps) of `lab.memory_polynomial`'s `coefficients`; a repeat of a waveform runs `⌈(M − 1) / L⌉ + 1` periods to warm the memory up, so M is bounded.
const MAX_TAPS: usize = 1024;
/// The largest `linewidth_hz` of `lab.phase_noise`.
const MAX_LINEWIDTH_HZ: f64 = 1.0e9;

/// The most taps of `lab.iq_mixer`'s `taps` (the window is one less, and CH-14 allows 65 536).
const MAX_MIXER_TAPS: usize = 65_537;
/// The largest magnitude of `lab.iq_mixer`'s `gain_db`, `imbalance_db` and `lo_leak_dbc` (the bound of a coupling's `gain_db`, CH-1).
const MAX_DB: f64 = 400.0;

/// The example stages `lab.memory_polynomial` and `lab.phase_noise`, and the example front end `lab.iq_mixer`.
pub fn stages() -> Vec<StageImpl> {
    vec![
        StageImpl { id: "lab.memory_polynomial".to_owned(), hash: "lab.memory_polynomial 1".to_owned(), make: Make::Stage(make_memory_polynomial) },
        StageImpl { id: "lab.phase_noise".to_owned(), hash: "lab.phase_noise 1".to_owned(), make: Make::Stage(make_phase_noise) },
        StageImpl { id: "lab.iq_mixer".to_owned(), hash: "lab.iq_mixer 1".to_owned(), make: Make::FrontEnd(make_iq_mixer) },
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

/// An external IQ mixer (an example, not a promise): while the local oscillator's channel `lo_channel` radiates, the channel `iq_channel` is carried up to the oscillator's frequency plus its own.
/// A mismatch of the I and Q branches makes an image at the oscillator's frequency minus the IQ channel's; the oscillator's leakage is a component at its frequency even while the IQ channel is silent; a
/// causal FIR (`taps`, on the IQ channel's clock, baseband equivalent) filters the carried sideband and not the image. The receive side is the same mixer used as a demodulator on the same oscillator.
/// Only the oscillator's phase and frequency are used (its sample is taken as a unit phasor), not its amplitude.
/// Only port `iq_channel` radiates: give `sim.channel.couplings` for it (for example TX1 to RX0 for `iq_channel` 1); a coupling from `lo_channel` carries nothing. `sim.channel: {}` has no couplings, and the standard server Profile's one is an explicit TX0 to RX0 at 0 dB.
/// Parameters: `lo_channel` and `iq_channel` (required, different, below the radio's transmit channels), `gain_db` (conversion gain at each pass through the mixer, default 0), `imbalance_db` and
/// `imbalance_deg` (the amplitude and phase mismatch, default 0: no image), `lo_leak_dbc` (the leakage in dB relative to the oscillator's carrier, absent: none), `taps` (1 ..= 65 537 `[re, im]` pairs, default `[[1, 0]]`).
/// With `a = 10^(imbalance_db/20)` and `φ = imbalance_deg`, `mu = (1 + a·e^{jφ})/2` and `nu = (1 − a·e^{jφ})/2`: the carried sideband has weight `mu` and the image `nu·conj(x)`; the image ratio is `|nu/mu|²`. The sign
/// convention of the mismatch is not checked against a real mixer (KL-6). Ceilings: the oscillator is taken as constant over the window; the FIR sums only the samples on the newest sample's carrier, so a retune
/// inside the window drops the older ones; the receive demodulator's DC (the leakage heard by its own radio) is not removed as a real X300's DC correction removes it.
struct IqMixer {
    lo: u16,
    iq: u16,
    g: f64,
    mu: Iq,
    nu: Iq,
    leak: Iq,
    taps: Vec<Iq>,
}

fn read_channel(object: &Value, key: &str, tx_channels: u16) -> Result<u16, String> {
    let channel = object.get(key).ok_or(format!("{key} is required"))?.as_u64().and_then(|channel| u16::try_from(channel).ok()).ok_or(format!("{key} must be a channel number"))?;
    if channel >= tx_channels {
        return Err(format!("{key} {channel} is not one of the radio's {tx_channels} transmit channels"));
    }
    Ok(channel)
}

/// `key` as a finite number in ±400, or `None` when absent.
fn read_db(object: &Value, key: &str) -> Result<Option<f64>, String> {
    let Some(value) = object.get(key) else { return Ok(None) };
    value.as_f64().filter(|db| db.abs() <= MAX_DB).map(Some).ok_or(format!("{key} must be a number in -400 ..= 400"))
}

fn make_iq_mixer(params: &Value, context: &FrontEndContext) -> Result<Box<dyn FrontEnd>, String> {
    only_keys(params, &["lo_channel", "iq_channel", "gain_db", "imbalance_db", "imbalance_deg", "lo_leak_dbc", "taps"])?;
    let lo = read_channel(params, "lo_channel", context.tx_channels)?;
    let iq = read_channel(params, "iq_channel", context.tx_channels)?;
    if lo == iq {
        return Err("lo_channel and iq_channel must be different channels".to_owned());
    }
    let g = 10f64.powf(read_db(params, "gain_db")?.unwrap_or(0.0) / 20.0);
    let ratio = 10f64.powf(read_db(params, "imbalance_db")?.unwrap_or(0.0) / 20.0);
    let angle = match params.get("imbalance_deg") {
        None => 0.0,
        Some(degrees) => degrees.as_f64().ok_or("imbalance_deg must be a finite number")?.to_radians(),
    };
    let leak = read_db(params, "lo_leak_dbc")?.map_or(Iq::ZERO, |dbc| Iq { re: 10f64.powf(dbc / 20.0), im: 0.0 });
    let taps = match params.get("taps") {
        None => vec![Iq { re: 1.0, im: 0.0 }],
        Some(taps) => taps
            .as_array()
            .filter(|taps| (1..=MAX_MIXER_TAPS).contains(&taps.len()))
            .and_then(|taps| taps.iter().map(read_pair).collect::<Option<Vec<Iq>>>())
            .ok_or("taps must be 1 ..= 65537 [re, im] pairs of finite numbers")?,
    };
    let skew = Iq { re: ratio * angle.cos(), im: ratio * angle.sin() };
    let mu = Iq { re: (1.0 + skew.re) / 2.0, im: skew.im / 2.0 };
    let nu = Iq { re: (1.0 - skew.re) / 2.0, im: -skew.im / 2.0 };
    Ok(Box::new(IqMixer { lo, iq, g, mu, nu, leak, taps }))
}

impl FrontEnd for IqMixer {
    fn window(&self) -> u32 {
        self.taps.len() as u32 - 1
    }

    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>) {
        if port != self.iq {
            return;
        }
        let Some(lo) = rf.tx(self.lo, 0) else { return };
        let l = lo.value.unit() * self.g;
        out.push(Tone::new(self.leak * l, lo.frequency_hz));
        let (mut carrier, mut y, mut newest) = (None, Iq::ZERO, None);
        for (k, h) in self.taps.iter().enumerate() {
            let Some(t) = rf.tx(self.iq, k as u32) else { continue };
            if k == 0 {
                newest = Some(t.value);
            }
            if *carrier.get_or_insert(t.frequency_hz) == t.frequency_hz {
                y = y + *h * t.value;
            }
        }
        let Some(carrier) = carrier else { return };
        out.push(Tone::new(self.mu * y * l, lo.frequency_hz + carrier));
        if let Some(x) = newest {
            out.push(Tone::new(self.nu * x.conj() * l, lo.frequency_hz - carrier));
        }
    }

    fn receive(&self, _channel: u16, own_frequency_hz: f64, rf: &Rf, air: &Air) -> Iq {
        let Some(lo) = rf.tx(self.lo, 0) else { return Iq::ZERO };
        let l = lo.value.unit() * self.g;
        self.mu * l.conj() * air.hear(lo.frequency_hz + own_frequency_hz, 0) + self.nu * l * air.hear(lo.frequency_hz - own_frequency_hz, 0).conj()
    }
}
