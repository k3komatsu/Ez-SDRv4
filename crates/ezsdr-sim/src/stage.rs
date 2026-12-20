//! The stage mouth of the simulation impairments: the `Stage` trait, the context a stage
//! is made with, and the built-in `gain_table` stage (CH-13, plan/maintenance/36-sim-impairments.md §7.1).

use std::iter::Sum;
use std::ops::{Add, Mul};

use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::stream::Direction;
use ezsdr_kernel::time::Rational;
use serde_json::Value;

use crate::SimRng;
use crate::channel::RootInstant;
use crate::radios::{self, GainTable};

/// One complex sample a stage reads and writes (CH-13).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Iq {
    /// The in-phase component.
    pub re: f64,
    /// The quadrature component.
    pub im: f64,
}

/// 2^64, which lifts any subnormal f64 into the normal range exactly.
const SUBNORMAL_SCALE: f64 = 18_446_744_073_709_551_616.0;

impl Iq {
    /// The zero sample (CH-13).
    pub const ZERO: Iq = Iq { re: 0.0, im: 0.0 };

    /// The complex conjugate (CH-13).
    pub fn conj(self) -> Iq {
        Iq { re: self.re, im: -self.im }
    }

    /// The sample scaled to unit magnitude, or `ZERO` for a zero sample (CH-13).
    pub fn unit(self) -> Iq {
        let n = self.re.hypot(self.im);
        if n == 0.0 {
            return Iq::ZERO;
        }
        if n.is_subnormal() {
            // `hypot` of subnormal parts has lost its low bits: a power of two scales them exactly first.
            return Iq { re: self.re * SUBNORMAL_SCALE, im: self.im * SUBNORMAL_SCALE }.unit();
        }
        if n.is_infinite() && self.re.is_finite() && self.im.is_finite() {
            // A finite sample whose magnitude overflows f64: halving is exact and keeps the direction.
            return Iq { re: self.re * 0.5, im: self.im * 0.5 }.unit();
        }
        Iq { re: self.re / n, im: self.im / n }
    }
}

impl Add for Iq {
    type Output = Iq;

    fn add(self, other: Iq) -> Iq {
        Iq { re: self.re + other.re, im: self.im + other.im }
    }
}

impl Sum for Iq {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Iq::ZERO, |sum, sample| sum + sample)
    }
}

impl Mul for Iq {
    type Output = Iq;

    fn mul(self, other: Iq) -> Iq {
        Iq { re: self.re * other.re - self.im * other.im, im: self.re * other.im + self.im * other.re }
    }
}

impl Mul<f64> for Iq {
    type Output = Iq;

    fn mul(self, scale: f64) -> Iq {
        Iq { re: self.re * scale, im: self.im * scale }
    }
}

/// Why a stage begins a burst or a receive segment (CH-13).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    /// A transmit burst begins.
    Burst,
    /// A receive segment begins at a start or a restart.
    Start,
    /// A receive segment begins after an overrun.
    Overrun,
    /// A receive segment begins after a sequence error.
    Gap,
}

/// The instant and the channel values at which a stage begins (CH-13).
#[non_exhaustive]
#[derive(Clone, Copy, Debug)]
pub struct Begin {
    /// Why the stage begins.
    pub why: Why,
    /// The instant of the first sample.
    pub at: RootInstant,
    /// The sample rate in samples per second.
    pub rate: Rational,
    /// The channel frequency in hertz.
    pub frequency_hz: f64,
    /// The channel gain in dB.
    pub gain_db: f64,
}

impl Begin {
    /// Builds a begin record (CH-13).
    pub fn new(why: Why, at: RootInstant, rate: Rational, frequency_hz: f64, gain_db: f64) -> Begin {
        Begin { why, at, rate, frequency_hz, gain_db }
    }
}

/// Where a stage sits: one radio, direction and logical channel (CH-13).
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Place {
    /// The radio fragment.
    pub radio: Ident,
    /// The side of the radio.
    pub direction: Direction,
    /// The logical channel number.
    pub channel: u16,
}

impl Place {
    /// Builds a place (CH-13).
    pub fn new(radio: Ident, direction: Direction, channel: u16) -> Place {
        Place { radio, direction, channel }
    }
}

/// What a stage is made with: its place and its named random stream (CH-13).
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct StageContext {
    /// The radio, direction and channel the stage sits in.
    pub place: Place,
    /// The stage's deterministic random stream.
    pub rng: SimRng,
}

impl StageContext {
    /// Builds a stage context (CH-13).
    pub fn new(place: Place, rng: SimRng) -> StageContext {
        StageContext { place, rng }
    }
}

/// One stage in a channel's chain (plan/maintenance/36-sim-impairments.md §7.1).
pub trait Stage: Send {
    /// Begins a burst or a receive segment with the given channel values.
    fn begin(&mut self, begin: &Begin);
    /// Processes samples in place; the length does not change.
    fn process(&mut self, samples: &mut [Iq]);
    /// The number of samples of state the stage keeps across calls (default zero).
    fn memory(&self) -> usize {
        0
    }
}

/// How a registered stage is made from its environment object (plan/maintenance/36-sim-impairments.md §7.1).
#[non_exhaustive]
#[derive(Clone, Copy)]
pub enum Make {
    /// A stage built from its parameter object and context.
    #[allow(clippy::type_complexity)]
    Stage(fn(&Value, StageContext) -> Result<Box<dyn Stage>, String>),
}

/// One stage implementation a server or the Vocabulary offers (plan/maintenance/36-sim-impairments.md §7.1).
#[derive(Clone)]
pub struct StageImpl {
    /// The model id written in an environment's `model` key.
    pub id: String,
    /// The author's version label of the implementation.
    pub hash: String,
    /// How to make an instance of the stage.
    pub make: Make,
}

/// The built-in stages: `gain_table` (CH-13).
pub fn builtin() -> Vec<StageImpl> {
    vec![StageImpl { id: "gain_table".to_owned(), hash: "builtin".to_owned(), make: Make::Stage(make_gain_table) }]
}

/// The built-in stages followed by `extra`; a repeated id, a control character in an id or hash, and the hash `-` (the listing's mark of a built-in) are refused (CH-13).
pub fn table(extra: &[StageImpl]) -> Result<Vec<StageImpl>, String> {
    let mut table = builtin();
    table.extend(extra.iter().cloned());
    let mut seen = std::collections::BTreeSet::new();
    for implementation in &table {
        if implementation.id.chars().chain(implementation.hash.chars()).any(char::is_control) || implementation.hash == "-" {
            return Err(format!("stage {}: an id or hash must not contain a control character, and a hash must not be \"-\"", implementation.id.escape_debug()));
        }
        if !seen.insert(implementation.id.as_str()) {
            return Err(format!("two stage implementations are registered as {}", implementation.id));
        }
    }
    Ok(table)
}

const CHECK_SAMPLES: usize = 4096;

fn check_input() -> Vec<Iq> {
    let mut rng = SimRng::new(0, "sim.stage.check/input");
    let scale = 2.0 / (1_u64 << 53) as f64;
    (0..CHECK_SAMPLES)
        .map(|_| {
            let re = ((rng.next_u64() >> 11) as f64) * scale - 1.0;
            let im = ((rng.next_u64() >> 11) as f64) * scale - 1.0;
            Iq { re, im }
        })
        .collect()
}

fn make_stage(implementation: &StageImpl, params: &Value, context: &StageContext) -> Result<Box<dyn Stage>, String> {
    match implementation.make {
        Make::Stage(make) => make(params, context.clone()),
    }
}

fn first_difference(got: &[Iq], want: &[Iq]) -> Option<usize> {
    got.iter().zip(want).position(|(got, want)| got.re.to_bits() != want.re.to_bits() || got.im.to_bits() != want.im.to_bits())
}

fn check_mismatch(implementation: &StageImpl, instance: &str, sample: usize) -> String {
    format!("{}: instance {instance} sample {sample} differs from the whole-array output (chunking or shared state between instances changed it)", implementation.id)
}

/// Checks a stage implementation: it makes instances, processes 4096 samples whole and in alternating chunks of two instances, and refuses non-finite output, chunk-dependent output and state shared between instances (CH-13).
pub fn check(implementation: &StageImpl, params: &Value) -> Result<(), String> {
    let input = check_input();
    let begin =
        Begin::new(Why::Burst, RootInstant::of_sample(0, Rational::new(1000, 1).expect("1000/1 is a rational"), 0), Rational::new(1_000_000, 1).expect("1_000_000/1 is a rational"), 1.0e9, 0.0);
    let context = StageContext::new(Place::new(Ident::parse("check").expect("check is an Ident"), Direction::Tx, 0), SimRng::new(0, "sim.stage.check/stage"));

    let mut reference = input.clone();
    let mut whole = make_stage(implementation, params, &context)?;
    whole.begin(&begin);
    whole.process(&mut reference);
    for (n, sample) in reference.iter().enumerate() {
        if !sample.re.is_finite() || !sample.im.is_finite() {
            return Err(format!("{}: sample {n} is not finite", implementation.id));
        }
    }

    let mut b_out = input.clone();
    let mut c_out = input.clone();
    let mut b = make_stage(implementation, params, &context)?;
    let mut c = make_stage(implementation, params, &context)?;
    b.begin(&begin);
    c.begin(&begin);
    let mut chunks = SimRng::new(0, "sim.stage.check/chunks");
    let mut next_b = 0;
    let mut next_c = 0;
    while next_b < input.len() || next_c < input.len() {
        if next_b < input.len() {
            let len = (1 + chunks.below(257) as usize).min(input.len() - next_b);
            b.process(&mut b_out[next_b..next_b + len]);
            next_b += len;
        }
        if next_c < input.len() {
            let len = (1 + chunks.below(257) as usize).min(input.len() - next_c);
            c.process(&mut c_out[next_c..next_c + len]);
            next_c += len;
        }
    }
    if let Some(n) = first_difference(&b_out, &reference) {
        return Err(check_mismatch(implementation, "B", n));
    }
    if let Some(n) = first_difference(&c_out, &reference) {
        return Err(check_mismatch(implementation, "C", n));
    }
    Ok(())
}

fn make_gain_table(params: &Value, _context: StageContext) -> Result<Box<dyn Stage>, String> {
    let table = radios::gain_table_from_value(params)?;
    Ok(from_gain_table(std::sync::Arc::new(table)))
}

/// A `gain_table` stage over a table already read and checked, shared by every instance made from it (CH-13): the Mock builds one for each burst without parsing the table again.
pub fn from_gain_table(table: std::sync::Arc<GainTable>) -> Box<dyn Stage> {
    Box::new(GainTableStage { table, factor: Iq { re: 1.0, im: 0.0 } })
}

struct GainTableStage {
    table: std::sync::Arc<GainTable>,
    factor: Iq,
}

impl Stage for GainTableStage {
    fn begin(&mut self, begin: &Begin) {
        let ((db, deg), _) = radios::lookup(&self.table, begin.frequency_hz, begin.gain_db);
        let (re, im) = radios::complex_gain(db, deg);
        self.factor = Iq { re, im };
    }

    fn process(&mut self, samples: &mut [Iq]) {
        let g = self.factor;
        for sample in samples {
            let (re, im) = (sample.re, sample.im);
            sample.re = re * g.re - im * g.im;
            sample.im = re * g.im + im * g.re;
        }
    }
}
