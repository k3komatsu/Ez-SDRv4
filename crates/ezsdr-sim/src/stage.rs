//! The stage mouth of the simulation impairments: the `Stage` trait, the context a stage
//! is made with, and the built-in stages (CH-13, plan/maintenance/36-sim-impairments.md §7.1).

use std::iter::Sum;
use std::ops::{Add, Mul};

use ezsdr_kernel::id::RunId;
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::stream::Direction;
use ezsdr_kernel::time::Rational;
use serde_json::Value;

use crate::SimRng;
use crate::channel::{ChannelSpec, Coupling, Joined, Medium, Radiated, Receive, RootInstant, RxGrid, Transmitter, TxGrid};
use crate::frontend::{FrontEnd, FrontEndContext};
use crate::radios::{self, BuiltIn};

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
#[non_exhaustive]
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
///
/// An instance's random stream is named by where and when it begins: a random transmit stage repeats one realisation on every pass of a `repeat` burst.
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
    /// An RF front end built from its parameter object and context (CH-14).
    #[allow(clippy::type_complexity)]
    FrontEnd(fn(&Value, &FrontEndContext) -> Result<Box<dyn FrontEnd>, String>),
}

/// What a registered implementation is: a channel's stage or a radio's RF front end (CH-13, CH-14).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Kind {
    /// A stage, which sits in a channel's `stages`.
    Stage,
    /// An RF front end, which sits in a radio's `frontend`.
    FrontEnd,
}

impl Kind {
    /// The word the `--list-stages` listing writes (EA-7).
    pub fn name(self) -> &'static str {
        match self {
            Kind::Stage => "stage",
            Kind::FrontEnd => "frontend",
        }
    }
}

impl Make {
    /// Which kind of implementation this makes (CH-13).
    pub fn kind(&self) -> Kind {
        match self {
            Make::Stage(_) => Kind::Stage,
            Make::FrontEnd(_) => Kind::FrontEnd,
        }
    }
}

/// One stage implementation a server or the Vocabulary offers (plan/maintenance/36-sim-impairments.md §7.1).
#[derive(Clone)]
#[non_exhaustive]
pub struct StageImpl {
    /// The model id written in an environment's `model` key.
    pub id: String,
    /// The author's version label of the implementation.
    pub version: String,
    /// How to make an instance of the stage.
    pub make: Make,
}

impl StageImpl {
    /// An implementation under model id `id`; an own id needs a dot, which [`table`] checks (CH-13).
    pub fn new(id: impl Into<String>, version: impl Into<String>, make: Make) -> StageImpl {
        StageImpl { id: id.into(), version: version.into(), make }
    }
}

/// The built-in stages, `gain_table`, `iq_imbalance`, `dc_offset`, `pa_table`, `fir` and `dc_notch` (CH-13).
pub fn builtin() -> Vec<StageImpl> {
    let entry = |id: &str, make| StageImpl::new(id, "builtin", Make::Stage(make));
    vec![
        entry("gain_table", |params, context| make_built_in("gain_table", params, context)),
        entry("iq_imbalance", |params, context| make_built_in("iq_imbalance", params, context)),
        entry("dc_offset", |params, context| make_built_in("dc_offset", params, context)),
        entry("pa_table", |params, context| make_built_in("pa_table", params, context)),
        entry("fir", |params, context| make_built_in("fir", params, context)),
        entry("dc_notch", |params, context| make_built_in("dc_notch", params, context)),
    ]
}

/// The built-in stages followed by `extra`; a control character in an id or version, the version `-` (the listing's mark of a built-in), an `extra` id without a dot between two non-empty parts and a repeated id are refused (CH-13).
pub fn table(extra: &[StageImpl]) -> Result<Vec<StageImpl>, String> {
    let mut table = builtin();
    let built_ins = table.len();
    table.extend(extra.iter().cloned());
    let mut seen = std::collections::BTreeSet::new();
    for (index, implementation) in table.iter().enumerate() {
        let id = implementation.id.escape_debug();
        if implementation.id.chars().chain(implementation.version.chars()).any(char::is_control) || implementation.version == "-" {
            return Err(format!("stage {id}: an id or version must not contain a control character, and a version must not be \"-\""));
        }
        let dotted = implementation.id.split_once('.').is_some_and(|(before, after)| !before.is_empty() && !after.is_empty());
        if index >= built_ins && !dotted && !table[..built_ins].iter().any(|built_in| built_in.id == implementation.id) {
            let example = if implementation.id.is_empty() || implementation.id.contains('.') { "lab.fir".to_owned() } else { format!("lab.{id}") };
            return Err(format!("stage {id}: a server's own stage id needs a dot, as in {example}, so that it cannot collide with a built-in"));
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
        Make::FrontEnd(_) => Err(format!("{}: a front end is not a stage", implementation.id)),
    }
}

fn first_difference(got: &[Iq], want: &[Iq]) -> Option<usize> {
    got.iter().zip(want).position(|(got, want)| got.re.to_bits() != want.re.to_bits() || got.im.to_bits() != want.im.to_bits())
}

fn check_mismatch(implementation: &StageImpl, instance: &str, sample: usize) -> String {
    format!("{}: instance {instance} sample {sample} differs from the whole-array output (chunking or shared state between instances changed it)", implementation.id)
}

/// Checks a stage implementation: it makes instances, processes 4096 samples whole and in alternating chunks of two instances, and refuses non-finite output, chunk-dependent output and state shared between instances (CH-13).
/// An RF front end is checked by `check_front_end` instead: two instances, evaluated in two orders in a loopback Medium of four transmit and four receive channels (CH-14).
pub fn check(implementation: &StageImpl, params: &Value) -> Result<(), String> {
    if let Make::FrontEnd(make) = implementation.make {
        return check_front_end(implementation, make, params);
    }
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

type MakeFrontEnd = fn(&Value, &FrontEndContext) -> Result<Box<dyn FrontEnd>, String>;

/// The largest window a front end may ask for (CH-14, MR-44).
pub const MAX_FRONT_END_WINDOW: u32 = 65_536;

const CHECK_PORTS: [(u64, u64); 4] = [(1, 1), (3, 1), (7, 1), (1000, 3)];
const CHECK_RX_FREQUENCIES: [f64; 2] = [1.0e9, 1.0e9 + 12_345.0];

/// The fake transmitter of the check: four channels on different periods and frequencies, each radiating from tick 0 a non-zero value that depends on its label alone (CH-14).
struct CheckTransmitter;

impl Transmitter for CheckTransmitter {
    fn radiated(&self, channel: u16, at: RootInstant, back: u32) -> Option<Radiated> {
        let (num, den) = *CHECK_PORTS.get(usize::from(channel))?;
        let label = at.checked_sample_at_or_before(0, Rational::new(num, den).ok()?)?.checked_sub(i64::from(back))?;
        let value = crate::draw(0xC4EC_0000 + u64::from(channel), u64::try_from(label).ok()?);
        let unit = |bits: u64| 0.5 + (bits & 0xFF_FFFF) as f64 / (1u64 << 25) as f64;
        Some(Radiated { re: unit(value), im: -unit(value >> 24), frequency_hz: 1.0e9 + 1000.0 * f64::from(channel) })
    }

    fn grid(&self, channel: u16) -> Option<TxGrid> {
        let (num, den) = *CHECK_PORTS.get(usize::from(channel))?;
        Some(TxGrid { origin: RootInstant::tick(0), period: Rational::new(num, den).ok()?, delay_samples: 0 })
    }
}

fn check_order(len: usize, stream: &str) -> Vec<usize> {
    let mut rng = SimRng::new(0, stream);
    let mut order: Vec<usize> = (0..len).collect();
    for i in (1..len).rev() {
        order.swap(i, rng.below(i as u64 + 1) as usize);
    }
    order
}

/// Checks a front end (CH-14): two instances, each in its own loopback Medium (the radio `check`, four transmit and four receive channels, every transmit channel coupled to every receive channel at 0 dB and no delay, each path with its own phase so that receive channels differ), are asked
/// for the field at 256 instants on receive channels 0 and 1 at two frequencies each, in two different orders; a second radio without a front end hears each of the four transmit channels on its own receive channel and is asked at the same instants (so `radiate` is called for every port even by a model whose `receive` never calls `hear`); a value that differs by a bit between the orders, a failed evaluation (a read outside the window or channels, a value
/// that is not finite) and a window above 65 536 are refused. The four channels are a condition of this test, not a promise that the model suits a radio with other channel counts.
fn check_front_end(implementation: &StageImpl, make: MakeFrontEnd, params: &Value) -> Result<(), String> {
    let id = &implementation.id;
    let context = FrontEndContext::new(0, "check", 4, 4);
    let instances = [make(params, &context)?, make(params, &context)?];
    let spec = ChannelSpec {
        couplings: (0..4u16)
            .flat_map(|tx| {
                (0..4u16).map(move |rx| Coupling { tx: check_ident(), tx_channel: tx, rx: check_ident(), rx_channel: rx, gain_db: 0.0, delay_ns: 0, phase_deg: f64::from(4 * tx + rx) * 7.0 })
            })
            .collect(),
        noise_dbfs_at_0db_gain: Default::default(),
    };
    let mut spec = spec;
    spec.couplings.extend((0..4u16).map(|port| Coupling { tx: check_ident(), tx_channel: port, rx: plain_ident(), rx_channel: port, gain_db: 0.0, delay_ns: 0, phase_deg: f64::from(port) * 11.0 }));
    let root_hz = crate::VIRTUAL_TICK_RATE_HZ;
    let mut windows = Vec::new();
    for instance in &instances {
        let window = instance.window();
        if window > MAX_FRONT_END_WINDOW {
            return Err(format!("{id}: asks for window {window}, above {MAX_FRONT_END_WINDOW}"));
        }
        windows.push(window);
    }
    let base = i128::from(windows.iter().max().copied().unwrap_or(0) + 4) * 1000;
    let mut instants = SimRng::new(0, "sim.stage.check/instants");
    // (instant, whether it is the plain radio that reads, receive channel, frequency)
    let inputs: Vec<(RootInstant, bool, u16, f64)> = (0..256)
        .flat_map(|_| {
            let at = RootInstant { num: 3 * base + i128::from(instants.below(3_000_000)), den: 3 };
            (0..2u16).map(|channel| (false, channel)).chain((0..4u16).map(|channel| (true, channel))).flat_map(move |(plain, channel)| CHECK_RX_FREQUENCIES.map(move |f| (at, plain, channel, f)))
        })
        .collect();
    let grid = RxGrid { period: Rational::new(1000, 3).expect("1000/3 is a rational"), delay_samples: 0 };
    let mut outputs: Vec<Vec<(u64, u64)>> = Vec::new();
    for (n, instance) in instances.into_iter().enumerate() {
        let medium = Medium::new();
        let joined = Joined { model: id.clone(), front_end: instance.into(), window: windows[n], tx_channels: 4 };
        medium
            .join_with_front_end(&RunId::from_string("check".to_owned()), &check_ident(), &spec, 0, root_hz, std::sync::Arc::new(CheckTransmitter), joined, Receive::ZeroOrderHold)
            .map_err(|error| format!("{id}: {error}"))?;
        medium
            .join(&RunId::from_string("check".to_owned()), &plain_ident(), &spec, 0, root_hz, std::sync::Arc::new(CheckTransmitter), Receive::ZeroOrderHold)
            .map_err(|error| format!("{id}: {error}"))?;
        let mut bits = vec![(0, 0); inputs.len()];
        for i in check_order(inputs.len(), if n == 0 { "sim.stage.check/order-a" } else { "sim.stage.check/order-b" }) {
            let (at, plain, channel, f) = inputs[i];
            let (re, im) = medium.field(&if plain { plain_ident() } else { check_ident() }, channel, f, grid, at).map_err(|reason| format!("{id}: {reason}"))?;
            bits[i] = (re.to_bits(), im.to_bits());
        }
        outputs.push(bits);
    }
    if let Some(i) = (0..inputs.len()).find(|&i| outputs[0][i] != outputs[1][i]) {
        let (at, plain, channel, f) = inputs[i];
        let who = if plain { "the plain radio's " } else { "" };
        return Err(format!("{id}: the value at {}/{} on {who}receive channel {channel} at {f} Hz depends on the order of evaluation", at.num, at.den));
    }
    Ok(())
}

fn plain_ident() -> Ident {
    Ident::parse("plain").expect("plain is an Ident")
}

fn check_ident() -> Ident {
    Ident::parse("check").expect("check is an Ident")
}

/// The time constant of `dc_notch` in seconds: the X3xx's `2^20` samples at 200 MHz.
const DC_NOTCH_TAU_S: f64 = (1u64 << 20) as f64 / 200e6;

fn make_built_in(model: &str, params: &Value, context: StageContext) -> Result<Box<dyn Stage>, String> {
    let built_in = radios::parse_built_in(model, model, params, context.place.direction)?;
    if matches!(&built_in, BuiltIn::Fir(fir) if fir.center() > 0) {
        return Err("the radio applies a fir with a center over a whole burst".to_owned());
    }
    Ok(from_built_in(std::sync::Arc::new(built_in)))
}

/// A built-in stage over parameters already read and checked, shared by every instance made from it (CH-13): the Mock builds one for each burst without parsing the table again.
///
/// A `Stage` is causal, so a `fir` with a center above 0 panics in `process`: [`radios::Fir::apply`] takes a whole burst.
pub fn from_built_in(built_in: std::sync::Arc<BuiltIn>) -> Box<dyn Stage> {
    Box::new(BuiltInStage { built_in, applied: Applied::Nothing, dc: Iq::ZERO })
}

struct BuiltInStage {
    built_in: std::sync::Arc<BuiltIn>,
    applied: Applied,
    /// What `dc_notch` has tracked; no `begin` clears it, as the device's integrator runs on.
    dc: Iq,
}

/// What the latest `begin` set the stage to do.
enum Applied {
    Nothing,
    Factor(Iq),
    Imbalance { re: Iq, im: Iq },
    Offset(Iq),
    Pa { corners: radios::PaCorners, gain_db: f64 },
    Fir { taps: Vec<Iq>, history: Vec<Iq> },
    Notch { alpha: f64 },
}

impl Stage for BuiltInStage {
    fn begin(&mut self, begin: &Begin) {
        self.applied = match &*self.built_in {
            BuiltIn::GainTable(table) => {
                let ((db, deg), _) = radios::lookup(table, begin.frequency_hz, begin.gain_db);
                let (re, im) = radios::complex_gain(db, deg);
                Applied::Factor(Iq { re, im })
            }
            BuiltIn::IqImbalance(table) => {
                let ((db, deg), _) = table.at(begin.frequency_hz);
                let (re, im) = radios::complex_gain(db / 2.0, -deg / 2.0);
                let (q_re, q_im) = radios::complex_gain(-db / 2.0, deg / 2.0);
                // The imaginary part's factor is j times the second gain.
                Applied::Imbalance { re: Iq { re, im }, im: Iq { re: -q_im, im: q_re } }
            }
            BuiltIn::DcOffset(table) => Applied::Offset(table.at(begin.frequency_hz).0),
            BuiltIn::PaTable(table) => Applied::Pa { corners: table.corners(begin.frequency_hz, begin.gain_db).0, gain_db: begin.gain_db },
            BuiltIn::Fir(fir) => match fir.taps(radios::rate_key(begin.rate), begin.frequency_hz).0 {
                Some(taps) => Applied::Fir { history: vec![Iq::ZERO; taps.len() - 1], taps },
                None => Applied::Nothing,
            },
            BuiltIn::DcNotch => {
                let rate = begin.rate.num() as f64 / begin.rate.den() as f64;
                Applied::Notch { alpha: (1.0 / (DC_NOTCH_TAU_S * rate)).min(1.0) }
            }
        };
    }

    fn process(&mut self, samples: &mut [Iq]) {
        match &mut self.applied {
            Applied::Nothing => {}
            Applied::Factor(factor) => samples.iter_mut().for_each(|sample| *sample = *sample * *factor),
            Applied::Imbalance { re, im } => samples.iter_mut().for_each(|sample| *sample = *re * sample.re + *im * sample.im),
            Applied::Offset(offset) => samples.iter_mut().for_each(|sample| *sample = *sample + *offset),
            Applied::Pa { corners, gain_db } => {
                let BuiltIn::PaTable(table) = &*self.built_in else { unreachable!("a pa_table begin set this") };
                samples.iter_mut().for_each(|sample| *sample = table.out(*corners, *sample, *gain_db));
            }
            Applied::Fir { taps, history } => {
                let BuiltIn::Fir(fir) = &*self.built_in else { unreachable!("a fir begin set this") };
                assert_eq!(fir.center(), 0, "a Stage is causal: a fir with a center takes a whole burst (Fir::apply)");
                let kept = history.len();
                history.extend_from_slice(samples);
                for (n, sample) in samples.iter_mut().enumerate() {
                    *sample = taps.iter().enumerate().map(|(i, h)| *h * history[kept + n - i]).sum();
                }
                history.drain(..history.len() - kept);
            }
            Applied::Notch { alpha } => {
                for sample in samples {
                    let out = *sample + self.dc * -1.0;
                    self.dc = self.dc + out * *alpha;
                    *sample = out;
                }
            }
        }
    }

    fn memory(&self) -> usize {
        match &self.applied {
            Applied::Fir { history, .. } => history.len(),
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ch_14_the_check_transmitter_radiates_full_scale_values_that_follow_the_label() {
        for (channel, (num, den)) in CHECK_PORTS.into_iter().enumerate() {
            let period = Rational::new(num, den).unwrap();
            let (mut re, mut im) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
            for k in 0..64 {
                let value = CheckTransmitter.radiated(channel as u16, RootInstant::of_sample(0, period, k), 0).unwrap();
                for part in [value.re, value.im] {
                    assert!(part != 0.0 && part.abs() <= 1.0, "channel {channel}, label {k}: {part}");
                }
                re.insert(value.re.to_bits());
                im.insert(value.im.to_bits());
            }
            assert!(re.len() > 60 && im.len() > 60, "channel {channel}: {} real and {} imaginary values in 64 labels", re.len(), im.len());
        }
    }
}
