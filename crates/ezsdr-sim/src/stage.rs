//! The stage mouth of the simulation impairments: the `Stage` trait, the context a stage
//! is made with, and the built-in `gain_table` stage (CH-13, plan/maintenance/36-sim-impairments.md §7.1).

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
        let amplitude = 10f64.powf(db / 20.0);
        let angle = deg * std::f64::consts::PI / 180.0;
        self.factor = Iq { re: amplitude * angle.cos(), im: amplitude * angle.sin() };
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
