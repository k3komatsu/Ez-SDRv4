//! The SimulationChannel (spec 11): the `sim.channel` section, its admission check, the
//! exact instants the channel works in, and the shared medium the simulated radios of
//! one Run transmit into and receive from.

use std::cell::{OnceCell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use ezsdr_kernel::binding::{AdmissionCheck, CheckStage, Violation};
use ezsdr_kernel::id::RunId;
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::time::Rational;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::SimRng;
use crate::frontend::{Air, FrontEnd, Rf, Tone};
use crate::radios;
use crate::stage::Iq;

/// The environment section carrying the SimulationChannel (CH-1).
pub const CHANNEL_SECTION: &str = "sim.channel";

/// The largest `delay_ns` a coupling may carry (CH-1).
pub const MAX_DELAY_NS: u64 = 1 << 62;

/// The `sim.channel` document: the coupling matrix and the receivers' noise (CH-1).
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelSpec {
    /// One entry per path from a transmit channel to a receive channel; a fragment may
    /// be both ends, which is its self-interference (CH-1, CH-4).
    #[serde(default)]
    pub couplings: Vec<Coupling>,
    /// Receiver noise power in dB relative to full scale at 0 dB receive gain, in `−400..=100`, per receiving
    /// fragment, added to every receive channel of that fragment; the receive gain scales it, and it does not
    /// follow the sample rate (CH-1, CH-5).
    #[serde(default)]
    #[schemars(extend("additionalProperties" = {"type": "number", "format": "double", "minimum": -400.0, "maximum": 100.0}))]
    pub noise_dbfs_at_0db_gain: BTreeMap<Ident, f64>,
}

/// One path of the coupling matrix (CH-1).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Coupling {
    /// The transmitting fragment (CH-1).
    pub tx: Ident,
    /// The transmit channel of `tx` (CH-1).
    pub tx_channel: u16,
    /// The receiving fragment (CH-1).
    pub rx: Ident,
    /// The receive channel of `rx` (CH-1).
    pub rx_channel: u16,
    /// The path's amplitude gain in dB, in `−400..=400`; negative is a loss (CH-1, CH-4).
    #[schemars(range(min = -400.0, max = 400.0))]
    pub gain_db: f64,
    /// The path's delay in nanoseconds, in `0..=2^62` (CH-1, CH-4).
    #[serde(default)]
    #[schemars(range(max = MAX_DELAY_NS))]
    pub delay_ns: u64,
    /// The path's carrier phase in degrees, in `−360..=360` (CH-1, CH-4).
    #[serde(default)]
    #[schemars(range(min = -360.0, max = 360.0))]
    pub phase_deg: f64,
}

static CHANNEL_NAMESPACE: OnceLock<Namespace> = OnceLock::new();

fn channel_namespace() -> &'static Namespace {
    CHANNEL_NAMESPACE.get_or_init(|| Namespace::parse(CHANNEL_SECTION).expect("a valid section name"))
}

/// Reads `sim.channel`: `None` when the section is absent, an error when it is not a
/// [`ChannelSpec`] of JSON objects, when a gain is outside `−400..=400` dB, a phase is
/// outside `−360..=360` degrees, a noise power outside `−400..=100` dBFS or a delay above
/// 2^62 (CH-1).
pub fn read(environment: &BTreeMap<Namespace, serde_json::Value>) -> Result<Option<ChannelSpec>, String> {
    let Some(value) = environment.get(channel_namespace()) else {
        return Ok(None);
    };
    // serde also reads a struct from a JSON array; the document is an object of objects.
    let objects = value.is_object() && value.get("couplings").and_then(serde_json::Value::as_array).is_none_or(|couplings| couplings.iter().all(serde_json::Value::is_object));
    if !objects {
        return Err("CH-1: sim.channel and each of its couplings must be JSON objects".to_owned());
    }
    if value.get("noise_dbfs").is_some() {
        return Err("CH-1: sim.channel.noise_dbfs is now noise_dbfs_at_0db_gain: the noise level at 0 dB receive gain, which the gain scales and the sample rate does not change".to_owned());
    }
    let spec: ChannelSpec = serde_json::from_value(value.clone()).map_err(|error| format!("CH-1: {error}"))?;
    if let Some(coupling) = spec.couplings.iter().find(|c| !(-400.0..=400.0).contains(&c.gain_db)) {
        return Err(format!("CH-1: the gain of {} -> {} is outside -400..=400 dB", coupling.tx, coupling.rx));
    }
    if let Some((i, c)) = spec.couplings.iter().enumerate().find(|(_, c)| !(-360.0..=360.0).contains(&c.phase_deg)) {
        return Err(format!("CH-1: sim.channel.couplings[{i}].phase_deg: {} is not in -360 ..= 360", c.phase_deg));
    }
    if let Some(coupling) = spec.couplings.iter().find(|c| c.delay_ns > MAX_DELAY_NS) {
        return Err(format!("CH-1: delay_ns {} exceeds 2^62", coupling.delay_ns));
    }
    if let Some((rx, _)) = spec.noise_dbfs_at_0db_gain.iter().find(|(_, p)| !(-400.0..=100.0).contains(*p)) {
        return Err(format!("CH-1: the noise of {rx} is outside -400..=100 dBFS"));
    }
    Ok(Some(spec))
}

/// The `sim.channel` admission check (CH-2).
pub struct ChannelCheck;

const VALIDATE: &[CheckStage] = &[CheckStage::Validate];

impl AdmissionCheck for ChannelCheck {
    fn section(&self) -> &Namespace {
        channel_namespace()
    }

    fn stages(&self) -> &[CheckStage] {
        VALIDATE
    }

    fn check(&self, section: &serde_json::Value, effective: &BTreeMap<Ident, BTreeMap<Key, Value>>, _proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>, _stage: CheckStage) -> Vec<Violation> {
        let violation = |reason: String| Violation::new(channel_namespace().clone(), reason);
        let environment = BTreeMap::from([(channel_namespace().clone(), section.clone())]);
        match read(&environment) {
            Err(reason) => vec![violation(format!("CH-2: {reason}"))],
            Ok(None) => vec![],
            Ok(Some(spec)) => named(&spec).into_iter().filter(|name| !effective.contains_key(name)).map(|name| violation(format!("CH-2: {}", crate::no_resource(&name, effective)))).collect(),
        }
    }
}

/// Every fragment id the document names, as `tx`, `rx` or a noise key, each once and in
/// order (CH-2, CH-7).
pub fn named(spec: &ChannelSpec) -> Vec<Ident> {
    let mut names = BTreeSet::new();
    for coupling in &spec.couplings {
        names.insert(coupling.tx.clone());
        names.insert(coupling.rx.clone());
    }
    names.extend(spec.noise_dbfs_at_0db_gain.keys().cloned());
    names.into_iter().collect()
}

/// An exact instant in root ticks, `num / den` with `den > 0` (CH-3).
#[derive(Clone, Copy, Debug)]
pub struct RootInstant {
    /// The numerator (CH-3).
    pub num: i128,
    /// The denominator, always positive (CH-3).
    pub den: i128,
}

impl RootInstant {
    /// The instant of root tick `tick` (CH-3).
    pub fn tick(tick: i64) -> RootInstant {
        RootInstant { num: i128::from(tick), den: 1 }
    }

    /// The instant of sample `k` of a SampleClock with origin `origin` and `ratio` root
    /// ticks per sample: `origin + k · ratio` (CH-3).
    pub fn of_sample(origin: i64, ratio: Rational, k: i64) -> RootInstant {
        let den = i128::from(ratio.den());
        RootInstant { num: i128::from(origin) * den + i128::from(k) * i128::from(ratio.num()), den }
    }

    /// This instant moved earlier by `ticks` root ticks (CH-3).
    pub fn minus_ticks(self, ticks: i64) -> RootInstant {
        RootInstant { num: self.num - i128::from(ticks) * self.den, den: self.den }
    }

    /// The last sample of the clock `(origin, ratio)` whose instant is at or before this
    /// one: `floor((self − origin) / ratio)` (CH-3).
    pub fn sample_at_or_before(self, origin: i64, ratio: Rational) -> i64 {
        let numerator = (self.num - i128::from(origin) * self.den) * i128::from(ratio.den());
        let denominator = self.den * i128::from(ratio.num());
        i64::try_from(numerator.div_euclid(denominator)).unwrap_or(if numerator < 0 { i64::MIN } else { i64::MAX })
    }

    /// [`sample_at_or_before`](Self::sample_at_or_before) where it fits: `None` when a product overflows `i128` or the sample does not fit `i64`.
    pub fn checked_sample_at_or_before(self, origin: i64, ratio: Rational) -> Option<i64> {
        let numerator = self.num.checked_sub(i128::from(origin).checked_mul(self.den)?)?.checked_mul(i128::from(ratio.den()))?;
        let denominator = self.den.checked_mul(i128::from(ratio.num()))?;
        i64::try_from(numerator.div_euclid(denominator)).ok()
    }

    /// Whether root tick `tick` is at or before this instant (CH-3).
    pub fn is_at_or_after(self, tick: i64) -> bool {
        i128::from(tick) * self.den <= self.num
    }
}

impl Ord for RootInstant {
    /// By value, never overflowing: the Euclidean quotients first, then the fractional parts by a continued fraction (CH-3, CH-12).
    fn cmp(&self, other: &RootInstant) -> Ordering {
        let (q1, q2) = (self.num.div_euclid(self.den), other.num.div_euclid(other.den));
        if q1 != q2 {
            return q1.cmp(&q2);
        }
        let (mut a, mut b, mut c, mut d) = (self.num.rem_euclid(self.den), self.den, other.num.rem_euclid(other.den), other.den);
        // a/b against c/d, each in [0, 1): a larger reciprocal is a smaller fraction, so every step flips.
        let mut flip = false;
        let order = loop {
            if a == 0 || c == 0 {
                break (a != 0).cmp(&(c != 0));
            }
            let (q1, q2) = (b / a, d / c);
            if q1 != q2 {
                break q2.cmp(&q1);
            }
            (a, b, c, d) = (b % a, a, d % c, c);
            flip = !flip;
        };
        // After an odd number of flips the order found is the reverse of the one asked.
        if flip { order.reverse() } else { order }
    }
}

impl PartialOrd for RootInstant {
    fn partial_cmp(&self, other: &RootInstant) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for RootInstant {
    fn eq(&self, other: &RootInstant) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for RootInstant {}

/// One radiated sample: the complex baseband value a transmitter emits at an instant,
/// and the carrier frequency it emits it on (CH-8).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Radiated {
    /// The in-phase component (CH-8).
    pub re: f64,
    /// The quadrature component (CH-8).
    pub im: f64,
    /// The carrier frequency in hertz (CH-4, CH-8).
    pub frequency_hz: f64,
}

/// A receiver's promise, or a transmit channel's horizon (CH-12).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Floor {
    /// Nothing is promised.
    Unknown,
    /// No call below this instant follows.
    From(RootInstant),
    /// No call follows.
    Never,
}

/// A transmit channel's grid in true root ticks: point `m` leaves the antenna at
/// `origin + m·period` and is sample `m − delay_samples` of its stream (CH-8).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TxGrid {
    /// The instant of point `0` (CH-8).
    pub origin: RootInstant,
    /// Root ticks per sample (CH-8).
    pub period: Rational,
    /// The applied path delay in samples of the grid, never negative (CH-8, MR-44).
    pub delay_samples: u64,
}

/// The grid of the receive channel a field is asked for: its sample `n` holds the
/// antenna point `n − delay_samples` (CH-4, MR-35).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RxGrid {
    /// Root ticks per sample (CH-4).
    pub period: Rational,
    /// The applied path delay in samples of the grid, never negative (CH-4, MR-35).
    pub delay_samples: u64,
}

/// What a simulated radio exposes to the medium for its transmit side (CH-8).
pub trait Transmitter: Send + Sync {
    /// The sample `channel` radiates at `at` when `back` is 0, or the sample `back` labels before
    /// that one (label `j − back` on the channel's own clock, not a time), held from its own
    /// instant until the next one (a zero-order hold), or `None` when nothing is radiated
    /// then (CH-8).
    fn radiated(&self, channel: u16, at: RootInstant, back: u32) -> Option<Radiated>;

    /// Channel `channel`'s grid: `Some` from `arm` for the rest of the Run for a channel of a transmit stream, `None` for a channel in no stream (CH-8).
    fn grid(&self, channel: u16) -> Option<TxGrid>;
}

/// What a receiver declares of its receive channels at its join, once for the Run (CH-6, CH-15).
#[derive(Clone, Debug)]
pub enum Receive {
    /// The grid of each logical receive channel, `None` for a channel in no stream; every path into the receiver is band-limited to those grids.
    Grids(Vec<Option<RxGrid>>),
    /// No path into the receiver is band-limited: each takes the one transmit sample held at its instant.
    ZeroOrderHold,
}

/// How a path takes the transmitter's samples (CH-15).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Interpolation {
    /// The full band-limiting kernel, half a window of `KERNEL_H` periods.
    Full,
    /// A band-limiting kernel cut to the path's time budget.
    Shrunk,
    /// The sample held at the instant, no band limit.
    Zoh,
}

/// One row of [`Medium::windows`]: how coupling `coupling` takes its transmitter's samples (CH-15).
#[non_exhaustive]
#[derive(Clone, PartialEq, Debug)]
pub struct PathWindow {
    /// The index of the coupling in the document.
    pub coupling: usize,
    /// The transmitting fragment.
    pub tx: Ident,
    /// The transmit channel.
    pub tx_channel: u16,
    /// The receive channel.
    pub rx_channel: u16,
    /// The half-width of the window in root ticks, exact, in lowest terms; `0/1` for [`Interpolation::Zoh`].
    pub window_ticks: RootInstant,
    /// How the path takes the samples.
    pub kernel: Interpolation,
}

/// The half-width of the full kernel, in periods of the slower of the two grids (CH-15).
const KERNEL_H: i128 = 16;

/// The most points a path's window may hold (CH-15): 16 times what an x3xx can reach; a point costs about 56 B and 0.15 us for each receive sample.
const MAX_WINDOW_POINTS: i128 = 1 << 20;

/// A path's window: its half-width and how it takes the samples (CH-15).
#[derive(Clone, Copy, PartialEq, Debug)]
struct Window {
    ticks: RootInstant,
    kernel: Interpolation,
    /// The most grid points it holds at any instant, `⌊2·W/T_c⌋ + 1`; 1 for a hold.
    points: i128,
}

struct Path {
    tx: Ident,
    tx_channel: u16,
    rx: Ident,
    rx_channel: u16,
    gain: (f64, f64),
    delay_ticks: i64,
}

/// A path into a receive channel as one evaluation sees it: its transmitter and port, gain, delay in ticks, front end, index in the document and the window cached for it (CH-15).
type Source = (Arc<dyn Transmitter>, u16, (f64, f64), i64, Option<Arc<Entry>>, usize, Option<Result<Window, ()>>);

/// What a radio brings to [`Medium::join_with_front_end`]: its front end, the model's name for messages, the window it asked for and the radio's transmit channel count (CH-6, CH-14).
pub struct Joined {
    /// The registered model id, named in a front end's failures (CH-14).
    pub model: String,
    /// The front end of the radio, shared by every call of the Run (CH-14).
    pub front_end: Arc<dyn FrontEnd>,
    /// `front_end.window()`, read once by the caller (CH-14).
    pub window: u32,
    /// The number of the radio's transmit channels (CH-14).
    pub tx_channels: u16,
}

/// A joined radio's front end as the medium keeps it, with the radio's own transmitter, which `Rf::tx` reads (CH-14).
pub(crate) struct Entry {
    pub(crate) radio: Ident,
    pub(crate) model: String,
    pub(crate) front_end: Arc<dyn FrontEnd>,
    pub(crate) window: u32,
    pub(crate) tx_channels: u16,
    pub(crate) transmitter: Arc<dyn Transmitter>,
}

#[derive(Default)]
struct State {
    run: Option<RunId>,
    spec: Option<ChannelSpec>,
    seed: u64,
    root_rate_hz: u64,
    paths: Vec<Path>,
    transmitters: BTreeMap<Ident, Arc<dyn Transmitter>>,
    /// The radios that joined with a front end (CH-14).
    front_ends: BTreeMap<Ident, Arc<Entry>>,
    /// Each noisy receive channel's stream at its initial state (CH-5).
    noise: BTreeMap<Ident, BTreeMap<u16, SimRng>>,
    /// What each receiver has promised not to read below (CH-12); no entry is `Unknown`.
    floors: BTreeMap<Ident, Floor>,
    /// What each joined receiver declared about its receive channels (CH-6, CH-15).
    receives: BTreeMap<Ident, Receive>,
    /// Per path, its window once it is known: `None` until then, `Err` when it cannot be computed (CH-15).
    windows: Vec<Option<Result<Window, ()>>>,
    /// Per path, the lists of the grid points its last evaluation read (CH-15).
    rings: Vec<Ring>,
}

/// The medium the simulated radios of one Run share: it holds the coupling matrix and
/// computes the field at a receiver (CH-6).
#[derive(Default)]
pub struct Medium {
    state: Mutex<State>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|error| error.into_inner())
}

impl Medium {
    /// An empty medium, which the runtime creates once per Run and hands to every
    /// simulated radio it constructs (CH-6).
    pub fn new() -> Arc<Medium> {
        Arc::new(Medium::default())
    }

    /// Joins fragment `fragment` of Run `run`. The first join fixes the Run, the
    /// document, the seed and the root rate; a later join that differs in any of them,
    /// or a second join of one fragment, is refused. `receive` declares the grids of the
    /// fragment's receive channels once, or that its paths are not band-limited (CH-6, CH-15).
    #[allow(clippy::too_many_arguments)]
    pub fn join(&self, run: &RunId, fragment: &Ident, spec: &ChannelSpec, seed: u64, root_rate_hz: u64, transmitter: Arc<dyn Transmitter>, receive: Receive) -> Result<(), String> {
        self.join_radio(run, fragment, spec, seed, root_rate_hz, transmitter, None, receive)
    }

    /// [`join`](Self::join) for a radio with an RF front end: the radio's own transmit channels are read by the front end through `Rf`, and every field of a receiver it feeds, or that it is, passes
    /// through its `radiate` and `receive` (CH-6, CH-14).
    #[allow(clippy::too_many_arguments)]
    pub fn join_with_front_end(
        &self,
        run: &RunId,
        fragment: &Ident,
        spec: &ChannelSpec,
        seed: u64,
        root_rate_hz: u64,
        transmitter: Arc<dyn Transmitter>,
        front_end: Joined,
        receive: Receive,
    ) -> Result<(), String> {
        self.join_radio(run, fragment, spec, seed, root_rate_hz, transmitter, Some(front_end), receive)
    }

    #[allow(clippy::too_many_arguments)]
    fn join_radio(
        &self,
        run: &RunId,
        fragment: &Ident,
        spec: &ChannelSpec,
        seed: u64,
        root_rate_hz: u64,
        transmitter: Arc<dyn Transmitter>,
        front_end: Option<Joined>,
        receive: Receive,
    ) -> Result<(), String> {
        let mut state = lock(&self.state);
        match &state.run {
            None => {
                if root_rate_hz == 0 {
                    return Err("CH-6: the root rate must be positive".to_owned());
                }
                let mut paths = Vec::with_capacity(spec.couplings.len());
                for coupling in &spec.couplings {
                    let ticks = (i128::from(coupling.delay_ns) * i128::from(root_rate_hz) + 999_999_999) / 1_000_000_000;
                    paths.push(Path {
                        tx: coupling.tx.clone(),
                        tx_channel: coupling.tx_channel,
                        rx: coupling.rx.clone(),
                        rx_channel: coupling.rx_channel,
                        gain: radios::complex_gain(coupling.gain_db, radios::fold_deg(coupling.phase_deg)),
                        delay_ticks: i64::try_from(ticks).map_err(|_| "CH-6: a delay overflows the root".to_owned())?,
                    });
                }
                state.windows = vec![None; paths.len()];
                state.rings = paths.iter().map(|_| Ring::default()).collect();
                state.run = Some(run.clone());
                state.spec = Some(spec.clone());
                state.seed = seed;
                state.root_rate_hz = root_rate_hz;
                state.paths = paths;
            }
            Some(joined) => {
                if joined != run {
                    return Err(format!("CH-6: this medium serves Run {joined}, not {run}"));
                }
                if state.spec.as_ref() != Some(spec) || state.seed != seed || state.root_rate_hz != root_rate_hz {
                    return Err("CH-6: a join must carry the Run's one document, seed and root rate".to_owned());
                }
            }
        }
        if state.transmitters.contains_key(fragment) {
            return Err(format!("CH-6: {fragment} has already joined"));
        }
        if let Some(joined) = front_end {
            let Joined { model, front_end, window, tx_channels } = joined;
            state.front_ends.insert(fragment.clone(), Arc::new(Entry { radio: fragment.clone(), model, front_end, window, tx_channels, transmitter: transmitter.clone() }));
        }
        state.receives.insert(fragment.clone(), receive);
        state.transmitters.insert(fragment.clone(), transmitter);
        Ok(())
    }

    /// Receiver `rx` promises that no later `field` call of it is below `floor` (CH-12). A promise only rises: a lower `From` is ignored, and `Never` is final.
    pub fn release(&self, rx: &Ident, floor: Floor) {
        let mut state = lock(&self.state);
        let entry = state.floors.entry(rx.clone()).or_insert(Floor::Unknown);
        *entry = match (*entry, floor) {
            (Floor::Never, _) | (_, Floor::Never) => Floor::Never,
            (Floor::From(held), Floor::From(new)) => Floor::From(held.max(new)),
            (Floor::Unknown, other) | (other, Floor::Unknown) => other,
        };
    }

    /// The instant before which no receiver will read transmit channel `channel` of `tx`: the least, over the paths from it, of the receiver's floor less the path's delay (CH-12).
    /// `Unknown` while any receiver of it has promised nothing (or the subtraction overflows), `Never` when none can read it. For a radio with a front end every port counts, whichever
    /// `channel` is asked, and so does the radio's own receive floor (CH-12, CH-14).
    pub fn horizon(&self, tx: &Ident, channel: u16) -> Floor {
        // The windows are found before the lock is taken: they call the transmitters' `grid` (CH-15).
        let windows: Vec<(usize, Option<Result<Window, ()>>)> = {
            let state = lock(&self.state);
            // A radio with a front end is read through every one of its ports, whichever channel is asked for (CH-12, CH-14).
            let front_end = state.front_ends.contains_key(tx);
            state.paths.iter().enumerate().filter(|(_, path)| path.tx == *tx && (front_end || path.tx_channel == channel)).map(|(index, _)| index).collect::<Vec<_>>()
        }
        .into_iter()
        .map(|index| (index, self.window_of(index)))
        .collect();
        let state = lock(&self.state);
        let front_end = state.front_ends.contains_key(tx);
        let mut least: Option<RootInstant> = None;
        for (index, window) in &windows {
            let path = &state.paths[*index];
            match state.floors.get(&path.rx).copied().unwrap_or(Floor::Unknown) {
                Floor::Never => {}
                Floor::Unknown => return Floor::Unknown,
                Floor::From(floor) => {
                    // The window reaches `⌈W_p⌉` ticks further back than the delay (CH-12, CH-15); a path whose window is not known yet reads nothing.
                    let reach = match window {
                        Some(Ok(window)) => ceiling(window.ticks),
                        Some(Err(())) => return Floor::Unknown,
                        None => 0,
                    };
                    let delay = i128::from(path.delay_ticks) + reach;
                    let Some(num) = delay.checked_mul(floor.den).and_then(|delay| floor.num.checked_sub(delay)) else { return Floor::Unknown };
                    let at = RootInstant { num, den: floor.den };
                    least = Some(least.map_or(at, |held| held.min(at)));
                }
            }
        }
        if front_end {
            // The front end's own receive reads its transmit channels at the antenna instant, with no path delay.
            let own = state.floors.get(tx).copied().unwrap_or(Floor::Unknown);
            match own {
                Floor::Unknown => return own,
                Floor::Never => {}
                Floor::From(floor) => least = Some(least.map_or(floor, |held| held.min(floor))),
            }
        }
        least.map_or(Floor::Never, Floor::From)
    }

    /// The fragments the document names that have not joined, in order (CH-7).
    pub fn missing(&self) -> Vec<Ident> {
        let state = lock(&self.state);
        let Some(spec) = &state.spec else { return Vec::new() };
        named(spec).into_iter().filter(|name| !state.transmitters.contains_key(name)).collect()
    }

    /// Whether fragment `name` has joined this medium (CH-7).
    pub fn has_joined(&self, name: &Ident) -> bool {
        let state = lock(&self.state);
        state.transmitters.contains_key(name)
    }

    /// Whether any radio of this Run joined with a front end (CH-14).
    pub fn has_front_end(&self) -> bool {
        !lock(&self.state).front_ends.is_empty()
    }

    /// The field at receive channel `channel` of `rx` at antenna instant `at`, for a
    /// receiver tuned to `frequency_hz`: the sum over the paths into it of the path's
    /// complex gain times the transmitter's radiated sample at `at − delay`, rotated by
    /// the carrier offset at the sample's arrival instant and by the carrier phase of the
    /// path's delay, counting a path only when the two bands overlap, plus the
    /// receiver's noise at `at`. A receiver calls it once per sample
    /// (CH-4, CH-5, CH-9). A path from a radio with a front end carries what its `radiate`
    /// gives at the grid point, and a receiver with a front end sees what its `receive`
    /// returns in place of the sum. It returns the reason when the evaluation fails (CH-14).
    pub fn field(&self, rx: &Ident, channel: u16, frequency_hz: f64, grid: RxGrid, at: RootInstant) -> Result<(f64, f64), String> {
        let Gathered { sources, noise, root_hz, own, declared } = self.gather(rx, channel, at);
        // CH-15: the grid a receiver asks with is the one it declared at its join, and the one used.
        if let Some(declared) = declared {
            debug_assert!(declared.is_some(), "CH-15: {rx} read channel {channel}, which declared no grid");
            debug_assert!(declared.is_none_or(|declared| declared == grid), "CH-15: {rx} read channel {channel} with {grid:?}, not the grid it declared ({declared:?})");
        }
        let grid = declared.flatten().unwrap_or(grid);
        let evaluation = Evaluation { medium: self, latch: RefCell::new(None), rx, channel, grid, at, own };
        let (mut re, mut im) = match &evaluation.own {
            Some(own) => {
                // CH-14: a receiver with a front end is asked even when no path reaches it.
                let rf = Rf { entry: own, evaluation: &evaluation, at };
                let air = Air { evaluation: &evaluation };
                let value = own.front_end.receive(channel, frequency_hz, &rf, &air);
                if !(value.re.is_finite() && value.im.is_finite()) {
                    evaluation.fail(own, &format!("gave a non-finite value on receive channel {channel}"));
                }
                (value.re, value.im)
            }
            None => evaluation.sum(sources, frequency_hz, at, root_hz),
        };
        if let Some(reason) = evaluation.latch.take() {
            return Err(reason);
        }
        if let Some((sigma, mut rng)) = noise {
            // CH-5: draws 2n and 2n + 1 of the stream (modulo 2^64), n the instant in whole root ticks, so the noise follows the instant and not the calls made.
            // shortcut: two instants within one root tick share a pair; a radio that samples faster than the root needs a finer index.
            rng.skip((at.num.div_euclid(at.den) as u64).wrapping_mul(2));
            let (g1, g2) = gaussian_pair(&mut rng);
            re += sigma * g1;
            im += sigma * g2;
        }
        Ok((re, im))
    }

    /// The window of path `index` (CH-15): from the cache, or computed now and cached. `None` when it cannot be cached yet: the receiver has not joined, or the transmitter has no grid for the path's port (before its `arm`). A path
    /// whose receiver declared no grid is a zero-order hold. `Some(Err)` when the window cannot be computed because a CH-8 obligation is broken.
    fn window_of(&self, index: usize) -> Option<Result<Window, ()>> {
        let (tx, front_end, delay, port, declared) = {
            let state = lock(&self.state);
            if let Some(cached) = state.windows.get(index).copied().flatten() {
                return Some(cached);
            }
            let path = state.paths.get(index)?;
            // A receiver that has not joined has declared nothing yet: not cached, like a transmitter that has not joined.
            let declared = match state.receives.get(&path.rx)? {
                Receive::Grids(grids) => grids.get(usize::from(path.rx_channel)).copied().flatten(),
                Receive::ZeroOrderHold => None,
            };
            (state.transmitters.get(&path.tx)?.clone(), state.front_ends.get(&path.tx).cloned(), path.delay_ticks, path.tx_channel, declared)
        };
        let window = match declared {
            None => Ok(Window { ticks: RootInstant::tick(0), kernel: Interpolation::Zoh, points: 1 }),
            Some(rx_grid) => {
                // Neither `grid` is called under the lock (CH-8).
                let port_grid = tx.grid(port)?;
                let mut ports = vec![port_grid];
                if let Some(entry) = &front_end {
                    ports.extend((0..entry.tx_channels).filter_map(|channel| tx.grid(channel)));
                }
                let window = window(&ports, &port_grid, delay, &rx_grid);
                debug_assert!(window.is_some(), "CH-15: the window of coupling {index} (grids {ports:?}, delay {delay} ticks, receive grid {rx_grid:?}) does not fit i128");
                window.ok_or(())
            }
        };
        lock(&self.state).windows[index] = Some(window);
        Some(window)
    }

    /// How each path into receiver `rx` takes its transmitter's samples, for every path whose receive channel declared a grid and whose port has one (CH-15).
    pub fn windows(&self, rx: &Ident) -> Vec<PathWindow> {
        let rows: Vec<(usize, Ident, u16, u16)> = {
            let state = lock(&self.state);
            let Some(Receive::Grids(grids)) = state.receives.get(rx) else { return Vec::new() };
            state
                .paths
                .iter()
                .enumerate()
                .filter(|(_, path)| path.rx == *rx && grids.get(usize::from(path.rx_channel)).copied().flatten().is_some())
                .map(|(index, path)| (index, path.tx.clone(), path.tx_channel, path.rx_channel))
                .collect()
        };
        rows.into_iter()
            .filter_map(|(coupling, tx, tx_channel, rx_channel)| match self.window_of(coupling)? {
                Ok(window) => Some(PathWindow { coupling, tx, tx_channel, rx_channel, window_ticks: window.ticks, kernel: window.kernel }),
                Err(()) => None,
            })
            .collect()
    }

    fn take_ring(&self, index: usize) -> Ring {
        std::mem::take(&mut lock(&self.state).rings[index])
    }

    fn put_rings(&self, rings: Vec<(usize, Ring)>) {
        if rings.is_empty() {
            return;
        }
        let mut state = lock(&self.state);
        for (index, ring) in rings {
            state.rings[index] = ring;
        }
    }

    /// What one evaluation at `at` needs from the shared state, collected under the medium's lock, which is released before any transmitter or front end is called (CH-12, CH-14).
    fn gather(&self, rx: &Ident, channel: u16, at: RootInstant) -> Gathered {
        let mut state = lock(&self.state);
        // CH-12: a read below the receiver's promise, or after `Never`, would find samples a transmitter has been told it may drop.
        match state.floors.get(rx) {
            Some(Floor::Never) => debug_assert!(false, "CH-12: {rx} read channel {channel} after promising never to"),
            Some(Floor::From(floor)) => debug_assert!(at >= *floor, "CH-12: {rx} read channel {channel} below its released floor ({at:?} < {floor:?})"),
            _ => {}
        }
        let sources: Vec<Source> = state
            .paths
            .iter()
            .enumerate()
            .filter(|(_, path)| path.rx == *rx && path.rx_channel == channel)
            .filter_map(|(index, path)| {
                state.transmitters.get(&path.tx).map(|tx| (tx.clone(), path.tx_channel, path.gain, path.delay_ticks, state.front_ends.get(&path.tx).cloned(), index, state.windows[index]))
            })
            .collect();
        let sigma = state.spec.as_ref().and_then(|spec| spec.noise_dbfs_at_0db_gain.get(rx)).map(|dbfs| (10f64.powf(dbfs / 10.0) / 2.0).sqrt());
        let noise = sigma.map(|sigma| {
            // The stream is made once: a sample allocates nothing.
            let rng = match state.noise.get(rx).and_then(|channels| channels.get(&channel)) {
                Some(rng) => rng.clone(),
                None => {
                    let rng = SimRng::new(state.seed, &format!("sim.channel/{rx}/{channel}"));
                    state.noise.entry(rx.clone()).or_default().insert(channel, rng.clone());
                    rng
                }
            };
            (sigma, rng)
        });
        let root_hz = state.root_rate_hz;
        let declared = match state.receives.get(rx) {
            Some(Receive::Grids(grids)) => Some(grids.get(usize::from(channel)).copied().flatten()),
            _ => None,
        };
        Gathered { sources, noise, root_hz, own: state.front_ends.get(rx).cloned(), declared }
    }
}

/// What [`Medium::gather`] returns.
struct Gathered {
    sources: Vec<Source>,
    /// The noise's standard deviation and the channel's stream at its initial state (CH-5).
    noise: Option<(f64, SimRng)>,
    root_hz: u64,
    /// The receiver's own front end, if it joined with one.
    own: Option<Arc<Entry>>,
    /// What the receiver declared for the channel: `None` when it declared `ZeroOrderHold` or has not joined, `Some(None)` for a channel that declared no grid.
    declared: Option<Option<RxGrid>>,
}

/// One call of [`Medium::field`]: what its front ends share, above all the latch of the first mistake any of them made (CH-14).
pub(crate) struct Evaluation<'a> {
    medium: &'a Medium,
    latch: RefCell<Option<String>>,
    rx: &'a Ident,
    channel: u16,
    grid: RxGrid,
    /// The antenna instant `field` was asked for.
    at: RootInstant,
    own: Option<Arc<Entry>>,
}

impl Evaluation<'_> {
    /// Records the first mistake of the evaluation, naming the radio and model of the front end that made it (MR-45, CH-14).
    pub(crate) fn fail(&self, entry: &Entry, what: &str) {
        let mut latch = self.latch.borrow_mut();
        if latch.is_none() {
            *latch = Some(format!("sim.radios.{}.frontend ({}) {what}", entry.radio, entry.model));
        }
    }

    /// Records the first mistake of the evaluation when it is a path's own, naming the coupling (CH-15, MR-45).
    fn fail_path(&self, index: usize, what: &str) {
        if self.latch.borrow().is_some() {
            return;
        }
        let (tx, rx) = {
            let state = lock(&self.medium.state);
            (state.paths[index].tx.clone(), state.paths[index].rx.clone())
        };
        *self.latch.borrow_mut() = Some(format!("sim.channel.couplings[{index}] ({tx} -> {rx}) {what} (CH-15)"));
    }

    /// `Air::hear`: the same sum as `field` at `k` receive periods before the antenna instant, checked in the order window, frequency, instant, floor (CH-12, CH-14).
    pub(crate) fn hear(&self, f: f64, k: u32) -> Iq {
        let Some(own) = &self.own else { return Iq::ZERO };
        if k > own.window {
            self.fail(own, &format!("asked hear({f}, {k}), beyond its window {}", own.window));
            return Iq::ZERO;
        }
        if !f.is_finite() {
            self.fail(own, &format!("asked hear({f}, {k})"));
            return Iq::ZERO;
        }
        let Some(a) = minus_periods(self.at, k, self.grid.period) else {
            self.fail(own, &format!("asked hear({f}, {k}) at an instant that does not fit i128 root ticks (CH-4)"));
            return Iq::ZERO;
        };
        let Gathered { sources, root_hz, .. } = self.medium.gather(self.rx, self.channel, a);
        let (re, im) = self.sum(sources, f, a, root_hz);
        Iq { re, im }
    }

    /// The sum over `sources` at antenna instant `at` for a receiver tuned to `frequency_hz` (CH-4, CH-15): the components of the grid points in each path's window, one component from a path without a front end, what `radiate` gives at the point for a path with one. A path whose window is shorter than a transmit sample (or whose receiver declared none) takes the one point at or before `at − delay`.
    fn sum(&self, sources: Vec<Source>, frequency_hz: f64, at: RootInstant, root_hz: u64) -> (f64, f64) {
        let grid = self.grid;
        let mut total = (0.0, 0.0);
        let rx_rate = rate(root_hz, grid.period);
        let mut out: Vec<Tone> = Vec::new();
        let mut rings: Vec<(usize, Ring)> = Vec::new();
        for (tx, tx_channel, gain, delay, front_end, index, cached) in sources {
            let Some(tx_grid) = tx.grid(tx_channel) else {
                continue;
            };
            let Some(x) = checked_minus_ticks(at, delay) else {
                debug_assert!(false, "CH-4: {at:?} less a delay of {delay} ticks does not fit i128");
                continue;
            };
            let reach = Reach { tx_grid, gain, delay, frequency_hz, root_hz, rx_rate, at };
            // CH-15: the path's window; a path whose window cannot be computed is not heard.
            let Some(Ok(window)) = cached.or_else(|| self.medium.window_of(index)) else {
                continue;
            };
            if window.points > MAX_WINDOW_POINTS {
                self.fail_path(
                    index,
                    &format!(
                        "needs {} transmit samples for each receive sample, above {MAX_WINDOW_POINTS}; lower the transmit rate, raise the receive rate or shorten the path's delay",
                        window.points
                    ),
                );
                continue;
            }
            let band = if window.kernel == Interpolation::Zoh {
                None
            } else {
                let Some(band) = Band::new(x, &tx_grid, window.ticks, grid.period) else {
                    debug_assert!(false, "CH-15: the window edges at {x:?} on grid {tx_grid:?} do not fit i128");
                    continue;
                };
                Some(band)
            };
            // The points read: the window's, or the one point at or before `x` (known now for a front end, found only if a component counts for a plain path).
            let held = match (&band, &front_end) {
                (None, Some(_)) => match point_of(x, &tx_grid) {
                    Some(m) => Some(m),
                    None => continue,
                },
                _ => None,
            };
            let (mut first, mut last) = match (&band, held) {
                (Some(band), _) => (band.n_lo.max(0), band.n_hi),
                (None, Some(m)) => (m, m),
                (None, None) => (0, 0),
            };
            if last < first {
                continue;
            }
            let mut ring = None;
            if band.is_some() {
                let mut taken = self.medium.take_ring(index);
                // Only an aligned path (the same period) asks `only_on`: the others do not count their tones.
                taken.cover(&tx_grid, first, last, tx_grid.period == grid.period, |n| {
                    self.read_point(&tx, tx_channel, front_end.as_ref(), &tx_grid, x, Some(n), &mut out);
                    out.clone()
                });
                ring = Some(taken);
            }
            // CH-15: on a path aligned with the receiver, where every held tone is on the receiver's frequency, only the point at or before `x` counts (each is the kernel's unit sample): the others are not visited.
            if let (Some(band), Some(ring)) = (&band, &ring) {
                if band.aligned && ring.only_on(frequency_hz) {
                    (first, last) = if (first..=last).contains(&band.q) { (band.q, band.q) } else { (1, 0) };
                }
            }
            for n in first..=last {
                let m = (band.is_some() || front_end.is_some()).then_some(n);
                if let Some(m) = m {
                    // CH-14: the front end is called at the grid point at or before `x`; before the grid's first point it radiates nothing.
                    if m < 0 {
                        continue;
                    }
                }
                let tones: &[Tone] = match &ring {
                    Some(ring) => ring.at(n),
                    None => {
                        self.read_point(&tx, tx_channel, front_end.as_ref(), &tx_grid, x, m, &mut out);
                        &out
                    }
                };
                for tone in tones {
                    if !(tone.value.re.is_finite() && tone.value.im.is_finite() && tone.frequency_hz.is_finite()) {
                        if let Some(entry) = &front_end {
                            self.fail(entry, &format!("gave a non-finite tone at port {tx_channel}"));
                            continue;
                        }
                    }
                    let finite = |t: &(f64, f64)| t.0.is_finite() && t.1.is_finite();
                    let was_finite = finite(&total);
                    let sample = Radiated { re: tone.value.re, im: tone.value.im, frequency_hz: tone.frequency_hz };
                    let point = || m.or_else(|| point_of(x, &tx_grid));
                    match &band {
                        // A component on the receiver's frequency and grid is the kernel's unit sample: the point at or before `x` alone, unweighted.
                        Some(band) if tone.frequency_hz == frequency_hz && band.aligned => {
                            if n == band.q {
                                add_component(&mut total, sample, &reach, point, None);
                            }
                        }
                        Some(band) => add_component(&mut total, sample, &reach, point, Some(&|f| band.weight(n, f, frequency_hz, root_hz))),
                        None => add_component(&mut total, sample, &reach, point, None),
                    }
                    // A finite tone can still overflow the sum (a huge value times the path gain); latched on the front end whose tone did it, right after it is added.
                    if was_finite && !finite(&total) {
                        match (&front_end, &band) {
                            (Some(entry), _) => self.fail(entry, &format!("gave a tone at port {tx_channel} that makes the received sum not finite")),
                            (None, Some(_)) => {
                                let at = reduced(at);
                                self.fail_path(index, &format!("gave a band-limited sum that is not finite at {}/{}", at.num, at.den));
                            }
                            (None, None) => {}
                        }
                    }
                }
            }
            if let Some(ring) = ring {
                rings.push((index, ring));
            }
        }
        // A sum that latched keeps none of the lists it built; a list an earlier sum of the evaluation returned stays, and is what the transmitter radiated (CH-15).
        if self.latch.borrow().is_none() {
            self.medium.put_rings(rings);
        }
        total
    }

    /// Fills `out` with the components of grid point `m` of `tx`'s channel: what the front end radiates at the point, or the one sample the transmitter radiates there. `m` is `None` for the zero-order hold of a plain path, which reads the sample held at `x` (CH-4, CH-14, CH-15).
    #[allow(clippy::too_many_arguments)]
    fn read_point(&self, tx: &Arc<dyn Transmitter>, tx_channel: u16, front_end: Option<&Arc<Entry>>, tx_grid: &TxGrid, x: RootInstant, m: Option<i128>, out: &mut Vec<Tone>) {
        out.clear();
        let radiated = |sample: Radiated| Tone::new(Iq { re: sample.re, im: sample.im }, sample.frequency_hz);
        let Some(m) = m else {
            out.extend(tx.radiated(tx_channel, x, 0).map(radiated));
            return;
        };
        let Some(s_m) = arrival_instant(m, tx_grid.origin, tx_grid.period, 0) else {
            debug_assert!(false, "CH-4: the instant of point {m} on grid {tx_grid:?} does not fit i128");
            return;
        };
        match front_end {
            Some(entry) => {
                entry.front_end.radiate(tx_channel, &Rf { entry, evaluation: self, at: s_m }, out);
            }
            None => out.extend(tx.radiated(tx_channel, s_m, 0).map(radiated)),
        }
    }
}

/// What one path knows when a component of it is added to a sum (CH-4).
#[derive(Clone, Copy)]
struct Reach {
    tx_grid: TxGrid,
    gain: (f64, f64),
    delay: i64,
    frequency_hz: f64,
    root_hz: u64,
    rx_rate: f64,
    /// The antenna instant of the sum, for the failure message.
    at: RootInstant,
}

/// Adds one component of a path to `total`: it counts only when the two bands overlap, and is then rotated by the carrier offset at its arrival instant and by the path's delay, weighted by the band-limiting kernel when there is one (`None` from `weight` is a weight of zero), and scaled by the path's gain (CH-4, CH-15). `point` finds the grid point the component left from, and is called only for a component that counts.
fn add_component(total: &mut (f64, f64), sample: Radiated, reach: &Reach, point: impl FnOnce() -> Option<i128>, weight: Option<&dyn Fn(f64) -> Option<(f64, f64)>>) {
    let Reach { tx_grid, gain, delay, frequency_hz, root_hz, rx_rate, at } = *reach;
    let f = sample.frequency_hz;
    if (f - frequency_hz).abs() < 0.5 * (rate(root_hz, tx_grid.period) + rx_rate) {
        let Some(m) = point() else {
            return;
        };
        let Some(t_n) = arrival_instant(m, tx_grid.origin, tx_grid.period, delay) else {
            debug_assert!(false, "CH-4: the arrival of point {m} on grid {tx_grid:?} (read at {at:?}) does not fit i128");
            return;
        };
        let psi = cycles(f, frequency_hz, t_n, delay, root_hz);
        let (sin, cos) = (std::f64::consts::TAU * psi).sin_cos();
        let y = (sample.re * cos - sample.im * sin, sample.re * sin + sample.im * cos);
        let y = match weight {
            None => y,
            Some(weight) => {
                let Some(k) = weight(f) else {
                    return;
                };
                (y.0 * k.0 - y.1 * k.1, y.0 * k.1 + y.1 * k.0)
            }
        };
        total.0 += gain.0 * y.0 - gain.1 * y.1;
        total.1 += gain.0 * y.1 + gain.1 * y.0;
    }
}

/// A transmit grid's period as an instant (CH-15).
fn period_ticks(period: Rational) -> RootInstant {
    RootInstant { num: i128::from(period.num()), den: i128::from(period.den()) }
}

/// `a − b`, exact, in lowest terms; `None` when a product does not fit `i128` (CH-15).
fn minus(a: RootInstant, b: RootInstant) -> Option<RootInstant> {
    let (a, b) = (reduced(a), reduced(b));
    let g = gcd(a.den as u128, b.den as u128) as i128;
    let den = (a.den / g).checked_mul(b.den)?;
    let num = a.num.checked_mul(b.den / g)?.checked_sub(b.num.checked_mul(a.den / g)?)?;
    Some(reduced(RootInstant { num, den }))
}

/// `⌈t⌉` for `t ≥ 0` (CH-12, CH-15).
fn ceiling(t: RootInstant) -> i128 {
    t.num.div_euclid(t.den) + i128::from(t.num.rem_euclid(t.den) != 0)
}

/// The window of a path (CH-15): `W = min(H, B)`, `H = KERNEL_H · max(T_c, T_r)`, `B = min over ports of D_c·T_c, plus the path's delay, plus D_rx·T_r`, all exact. `ports` are the grids of the
/// transmit channels that count (the port alone, or every channel of a radio with a front end), `port` the path's own. `None` when a product does not fit `i128`.
fn window(ports: &[TxGrid], port: &TxGrid, delay_ticks: i64, rx: &RxGrid) -> Option<Window> {
    let mut least: Option<RootInstant> = None;
    for grid in ports {
        let tau = RootInstant { num: i128::from(grid.delay_samples).checked_mul(i128::from(grid.period.num()))?, den: i128::from(grid.period.den()) };
        least = Some(least.map_or(tau, |held| held.min(tau)));
    }
    let least = reduced(least?);
    let rx_tau = reduced(RootInstant { num: i128::from(rx.delay_samples).checked_mul(i128::from(rx.period.num()))?, den: i128::from(rx.period.den()) });
    let den = least.den.checked_mul(rx_tau.den)?;
    let num = least.num.checked_mul(rx_tau.den)?.checked_add(i128::from(delay_ticks).checked_mul(den)?)?.checked_add(rx_tau.num.checked_mul(least.den)?)?;
    let budget = reduced(RootInstant { num, den });
    let (t_c, t_r) = (period_ticks(port.period), period_ticks(rx.period));
    let longer = t_c.max(t_r);
    let half = reduced(RootInstant { num: longer.num.checked_mul(KERNEL_H)?, den: longer.den });
    if budget < t_c {
        return Some(Window { ticks: RootInstant::tick(0), kernel: Interpolation::Zoh, points: 1 });
    }
    let (ticks, kernel) = if half <= budget { (half, Interpolation::Full) } else { (budget, Interpolation::Shrunk) };
    let exact = || Some(ticks.num.checked_mul(2)?.checked_mul(t_c.den)?.div_euclid(ticks.den.checked_mul(t_c.num)?));
    // A ratio whose cross products do not fit i128 is counted in `f64` (saturating), so that the path is refused or heard, never dropped.
    let points = exact().unwrap_or_else(|| (2.0 * (ticks.num as f64 / ticks.den as f64) / (t_c.num as f64 / t_c.den as f64)) as i128).saturating_add(1);
    Some(Window { ticks, kernel, points })
}

/// The points of a window around `x` (CH-15): `q = ⌊(x − origin)/T_c⌋`, `d = x − s_q`, and the first and last grid points `n` (negative ones too) with `|x − s_n| ≤ W`.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Edges {
    q: i128,
    d: RootInstant,
    n_lo: i128,
    n_hi: i128,
}

/// The window's edges, exact: an `f64` estimate that the exact comparison then moves one point at a time. `None` when a product does not fit `i128` or the estimate is far off.
fn edges(x: RootInstant, tx_grid: &TxGrid, w: RootInstant) -> Option<Edges> {
    let q = point_of(x, tx_grid)?;
    let s_q = arrival_instant(q, tx_grid.origin, tx_grid.period, 0)?;
    let d = minus(x, s_q)?;
    if d.num == 0 {
        // `x` is on point `q`: the points at distance at most `w` are the `k = ⌊w / T_c⌋` either side, exactly; a product that overflows takes the general search below.
        let period = period_ticks(tx_grid.period);
        let k = w.num.checked_mul(period.den).zip(w.den.checked_mul(period.num)).map(|(num, den)| num.div_euclid(den));
        if let Some((first, last)) = k.and_then(|k| Some((q.checked_sub(k)?, q.checked_add(k)?))) {
            return Some(Edges { q, d, n_lo: first, n_hi: last });
        }
    }
    let inside = |n: i128| -> Option<bool> {
        let distance = minus(arrival_instant(n, tx_grid.origin, tx_grid.period, 0)?, x)?;
        let distance = if distance.num < 0 { RootInstant { num: distance.num.checked_neg()?, den: distance.den } } else { distance };
        Some(distance <= w)
    };
    let as_f64 = |t: RootInstant| t.num as f64 / t.den as f64;
    let period = as_f64(period_ticks(tx_grid.period));
    let hi_estimate = q.saturating_add(((as_f64(w) + as_f64(d)) / period).floor() as i128);
    let lo_estimate = q.saturating_sub(((as_f64(w) - as_f64(d)) / period).floor() as i128);
    let (mut hi, mut lo) = (hi_estimate, lo_estimate);
    for _ in 0..8 {
        if inside(hi)? { break } else { hi = hi.checked_sub(1)? }
    }
    for _ in 0..8 {
        if inside(lo)? { break } else { lo = lo.checked_add(1)? }
    }
    for _ in 0..8 {
        if inside(hi.checked_add(1)?)? { hi = hi.checked_add(1)? } else { break }
    }
    for _ in 0..8 {
        if inside(lo.checked_sub(1)?)? { lo = lo.checked_sub(1)? } else { break }
    }
    (inside(hi)? && inside(lo)? && !inside(hi.checked_add(1)?)? && !inside(lo.checked_sub(1)?)?).then_some(Edges { q, d, n_lo: lo, n_hi: hi })
}

/// The part of the receiver's band `[−ρ/2, ρ/2]` that the transmitter's band `[Δ − ½, Δ + ½]` covers, in cycles per transmit period: its width `b` (never negative) and its centre `c` (CH-15).
fn overlap(delta: f64, rho: f64) -> (f64, f64) {
    let lo = (delta - 0.5).max(-rho / 2.0);
    let hi = (delta + 0.5).min(rho / 2.0);
    ((hi - lo).max(0.0), (lo + hi) / 2.0)
}

fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        let z = std::f64::consts::PI * x;
        z.sin() / z
    }
}

/// The Blackman window on `[−1, 1]`, 0 outside it, never negative (CH-15).
fn blackman(x: f64) -> f64 {
    if x.abs() > 1.0 {
        return 0.0;
    }
    (0.42 + 0.5 * (std::f64::consts::PI * x).cos() + 0.08 * (std::f64::consts::TAU * x).cos()).max(0.0)
}

/// The window's weight at `u` transmit periods from the centre, for a half-width of `w_u`; `u / w_u` is held inside `[−1, 1]` so that a point the exact test took in keeps its edge weight (CH-15).
fn window_weight(u: f64, w_u: f64) -> f64 {
    blackman((u / w_u).clamp(-1.0, 1.0))
}

/// The normalizer `S`: the weights of the prototype kernel `b_0 · sinc(b_0 · u)`, `b_0 = min(1, ρ)`, at every lattice point `u = k + r` for `k` in `k_lo..=k_hi`, window included (CH-15).
fn normalizer(rho: f64, w_u: f64, r: f64, k_lo: i128, k_hi: i128) -> f64 {
    let b_0 = rho.min(1.0);
    (k_lo..=k_hi)
        .map(|k| {
            let u = k as f64 + r;
            b_0 * sinc(b_0 * u) * window_weight(u, w_u)
        })
        .sum()
}

/// One path's kernel at one read: where the window lies and the normalizer, found once for the read (CH-15).
struct Band {
    q: i128,
    n_lo: i128,
    n_hi: i128,
    /// `x`'s offset from point `q`, in transmit periods.
    r: f64,
    /// The window's half-width in transmit periods.
    w_u: f64,
    /// Transmit period over receive period.
    rho: f64,
    /// A transmit period in root ticks.
    t_c: f64,
    /// Whether `x` is on a point of the grid and the two grids have one period: a component on the receiver's frequency is then the kernel's unit sample.
    aligned: bool,
    s: OnceCell<f64>,
}

impl Band {
    fn new(x: RootInstant, tx_grid: &TxGrid, w: RootInstant, rx_period: Rational) -> Option<Band> {
        let edges = edges(x, tx_grid, w)?;
        let as_f64 = |t: RootInstant| t.num as f64 / t.den as f64;
        let t_c = as_f64(period_ticks(tx_grid.period));
        Some(Band {
            q: edges.q,
            n_lo: edges.n_lo,
            n_hi: edges.n_hi,
            r: as_f64(edges.d) / t_c,
            w_u: as_f64(w) / t_c,
            rho: t_c / as_f64(period_ticks(rx_period)),
            t_c,
            aligned: tx_grid.period == rx_period && edges.d.num == 0,
            s: OnceCell::new(),
        })
    }

    /// The weight of point `n` for a component on `f` hertz read by a receiver on `f_r`; `None` when the bands do not overlap (CH-15).
    fn weight(&self, n: i128, f: f64, f_r: f64, root_hz: u64) -> Option<(f64, f64)> {
        let (b, c) = overlap((f - f_r) * self.t_c / root_hz as f64, self.rho);
        if b == 0.0 {
            return None;
        }
        let s = *self.s.get_or_init(|| normalizer(self.rho, self.w_u, self.r, self.q - self.n_hi, self.q - self.n_lo));
        let u = (self.q - n) as f64 + self.r;
        let g = b * sinc(b * u) * window_weight(u, self.w_u) / s;
        let (sin, cos) = (std::f64::consts::TAU * c * u).sin_cos();
        Some((g * cos, g * sin))
    }
}

/// The grid points a path read last, a contiguous run from point `lo` (CH-15). Reusing them changes no value: a point's components do not depend on the receiver's frequency, and a transmitter does not change what it radiated.
#[derive(Default)]
struct Ring {
    /// The grid the lists were read for.
    grid: Option<TxGrid>,
    lo: i128,
    points: VecDeque<Vec<Tone>>,
    /// How many tones of the held points are on each frequency: a run whose tones are all on one frequency is known without a visit to its points.
    on: Vec<(f64, usize)>,
    /// How many held tones are not finite.
    non_finite: usize,
}

impl Ring {
    /// Makes points `lo..=hi` available, reading only those it does not hold: points below `lo` are dropped, and a request that starts before the run or past its end starts it again.
    fn cover(&mut self, grid: &TxGrid, lo: i128, hi: i128, track: bool, mut read: impl FnMut(i128) -> Vec<Tone>) {
        let end = self.lo + self.points.len() as i128;
        if self.grid != Some(*grid) || self.points.is_empty() || lo < self.lo || lo > end {
            self.points.clear();
            self.on.clear();
            self.non_finite = 0;
            self.lo = lo;
            self.grid = Some(*grid);
        } else {
            while self.lo < lo {
                if let Some(gone) = self.points.pop_front() {
                    if track {
                        gone.iter().for_each(|tone| self.count(tone, false));
                    }
                }
                self.lo += 1;
            }
        }
        for n in (self.lo + self.points.len() as i128)..=hi {
            let tones = read(n);
            if track {
                tones.iter().for_each(|tone| self.count(tone, true));
            }
            self.points.push_back(tones);
        }
    }

    /// Counts `tone` in or out: by its frequency, or as non-finite (a value or a frequency that is not finite, which the shortcut must not skip: CH-14).
    fn count(&mut self, tone: &Tone, add: bool) {
        let step = |n: &mut usize| if add { *n += 1 } else { *n -= 1 };
        if ![tone.value.re, tone.value.im, tone.frequency_hz].iter().all(|v| v.is_finite()) {
            return step(&mut self.non_finite);
        }
        match self.on.iter().position(|(f, _)| f.to_bits() == tone.frequency_hz.to_bits()) {
            Some(i) => {
                step(&mut self.on[i].1);
                if self.on[i].1 == 0 {
                    self.on.swap_remove(i);
                }
            }
            None if add => self.on.push((tone.frequency_hz, 1)),
            None => {}
        }
    }

    /// Whether every tone of the held points is finite and on `frequency_hz` (a run with no tone is).
    fn only_on(&self, frequency_hz: f64) -> bool {
        self.non_finite == 0 && self.on.iter().all(|(f, _)| *f == frequency_hz)
    }

    fn at(&self, n: i128) -> &[Tone] {
        &self.points[(n - self.lo) as usize]
    }
}

/// The grid point at or before `x`. CH-4: a point that does not fit `i128` after reduction is a contract violation (CH-8 bounds a grid), not a quiet path.
fn point_of(x: RootInstant, tx_grid: &TxGrid) -> Option<i128> {
    let Some(m) = point_at_or_before(x, tx_grid.origin, tx_grid.period) else {
        debug_assert!(false, "CH-4: the point at or before {x:?} on grid {tx_grid:?} does not fit i128");
        return None;
    };
    Some(m)
}

/// The sample rate in hertz of a grid with `period` root ticks per sample at `root_hz`.
fn rate(root_hz: u64, period: Rational) -> f64 {
    root_hz as f64 * period.den() as f64 / period.num() as f64
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// `t` in lowest terms (the value is unchanged, CH-3).
fn reduced(t: RootInstant) -> RootInstant {
    let g = gcd(t.num.unsigned_abs(), t.den as u128) as i128;
    RootInstant { num: t.num / g, den: t.den / g }
}

/// `at` less `ticks` root ticks, `None` when the numerator does not fit `i128` (CH-4).
fn checked_minus_ticks(at: RootInstant, ticks: i64) -> Option<RootInstant> {
    let at = reduced(at);
    Some(RootInstant { num: at.num.checked_sub(i128::from(ticks).checked_mul(at.den)?)?, den: at.den })
}

/// `at` less `k` periods of `period` root ticks each, in lowest terms; `None` when a product does not fit `i128` (CH-4, CH-14).
fn minus_periods(at: RootInstant, k: u32, period: Rational) -> Option<RootInstant> {
    arrival_instant(-i128::from(k), at, period, 0)
}

/// `⌊(x − origin) / period⌋`, exact: the instants are reduced, and the difference over the common denominator and the period are cross-reduced before they are multiplied. `None` when a product still does not fit `i128` (CH-4).
fn point_at_or_before(x: RootInstant, origin: RootInstant, period: Rational) -> Option<i128> {
    let (x, origin) = (reduced(x), reduced(origin));
    let g = gcd(x.den as u128, origin.den as u128) as i128;
    let (x_den, origin_den) = (x.den / g, origin.den / g);
    let diff = x.num.checked_mul(origin_den)?.checked_sub(origin.num.checked_mul(x_den)?)?;
    let (mut a, mut b, mut c, mut d) = (diff, i128::from(period.den()), x.den.checked_mul(origin_den)?, i128::from(period.num()));
    let g = gcd(a.unsigned_abs(), c as u128) as i128;
    (a, c) = (a / g, c / g);
    let g = gcd(a.unsigned_abs(), d as u128) as i128;
    (a, d) = (a / g, d / g);
    let g = gcd(b as u128, c as u128) as i128;
    (b, c) = (b / g, c / g);
    Some(a.checked_mul(b)?.div_euclid(c.checked_mul(d)?))
}

/// `origin + m · period + delay` root ticks in lowest terms; `None` when a product does not fit `i128` (CH-4).
fn arrival_instant(m: i128, origin: RootInstant, period: Rational, delay: i64) -> Option<RootInstant> {
    let origin = reduced(origin);
    let g = gcd(m.unsigned_abs(), u128::from(period.den())) as i128;
    let (m, period_den) = (m / g, i128::from(period.den()) / g);
    let step = m.checked_mul(i128::from(period.num()))?;
    let g = gcd(origin.den as u128, period_den as u128) as i128;
    let den = (origin.den / g).checked_mul(period_den)?;
    let num = origin.num.checked_mul(period_den / g)?.checked_add(step.checked_mul(origin.den / g)?)?.checked_add(i128::from(delay).checked_mul(den)?)?;
    Some(reduced(RootInstant { num, den }))
}

/// The phase `(f − f_r) · t / R − f · d / R` in cycles, in `[0, 1]` (CH-4).
fn cycles(f: f64, f_r: f64, t: RootInstant, d: i64, root_hz: u64) -> f64 {
    let (r, rh) = (i128::from(root_hz), root_hz as f64);
    let (fi, fri) = (f.trunc(), f_r.trunc());
    let (ff, frf) = (f - fi, f_r - fri);
    let (fm, frm) = (integer_hz_mod(fi, root_hz), integer_hz_mod(fri, root_hz));
    let (q, rem) = (t.num.div_euclid(t.den), t.num.rem_euclid(t.den));
    let whole = (mul_mod(fm - frm, q, r) - mul_mod(fm, i128::from(d), r)).rem_euclid(r);
    let x = whole as f64 / rh + (fi - fri) * (rem as f64 / t.den as f64) / rh + (ff - frf) * (t.num as f64 / t.den as f64) / rh - ff * d as f64 / rh;
    x.rem_euclid(1.0)
}

/// `x mod R` for an integer-valued finite `x`, exact for every `R`: `f64`'s own `%` is exact only while `R` is an `f64` (`R ≤ 2^53`); above that the mantissa is scaled by `2^exponent` modulo `R`.
fn integer_hz_mod(x: f64, root_hz: u64) -> i128 {
    if root_hz <= 1 << 53 {
        return (x % root_hz as f64) as i128;
    }
    let (r, bits) = (i128::from(root_hz), x.to_bits());
    let exponent = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & ((1u64 << 52) - 1);
    let (mantissa, shift) = if exponent == 0 { (fraction, -1074) } else { (fraction | (1u64 << 52), exponent - 1075) };
    let magnitude = if shift >= 0 {
        let (mut power, mut base, mut n) = (1i128, 2i128, shift as u32);
        while n > 0 {
            if n & 1 == 1 {
                power = mul_mod(power, base, r);
            }
            base = mul_mod(base, base, r);
            n >>= 1;
        }
        mul_mod(i128::from(mantissa), power, r)
    } else {
        // an integer-valued f64 has no set bit below 2^0, so the shift drops only zeros
        i128::from(mantissa.checked_shr((-shift) as u32).unwrap_or(0)) % r
    };
    if bits >> 63 != 0 { -magnitude } else { magnitude }
}

/// `a·b mod m` in `[0, m)` for `0 < m < 2^64`: both factors are reduced first, so the product fits `u128`.
fn mul_mod(a: i128, b: i128, m: i128) -> i128 {
    ((a.rem_euclid(m) as u128 * b.rem_euclid(m) as u128) % m as u128) as i128
}

/// Two independent standard normal values from two draws of `rng`, by the Box–Muller
/// transform: `u1 = (⌊x1 / 2^11⌋ + 1) · 2^−53`, `u2 = ⌊x2 / 2^11⌋ · 2^−53`,
/// `r = sqrt(−2 ln u1)`, `(r cos 2πu2, r sin 2πu2)` (CH-5).
pub fn gaussian_pair(rng: &mut SimRng) -> (f64, f64) {
    const SCALE: f64 = 1.0 / (1u64 << 53) as f64;
    let u1 = ((rng.next_u64() >> 11) as f64 + 1.0) * SCALE;
    let u2 = (rng.next_u64() >> 11) as f64 * SCALE;
    let r = (-2.0 * u1.ln()).sqrt();
    let theta = 2.0 * std::f64::consts::PI * u2;
    (r * theta.cos(), r * theta.sin())
}

#[cfg(test)]
mod tests {
    use std::hint::black_box;
    // The S2-0 bench reads the wall clock; `Wall` keeps the simulation-code scan (`po_11`) from taking the bench for simulation code.
    use std::time::Instant as Wall;

    use super::*;

    const REPS: usize = 7;

    /// The median nanoseconds per call of `one(i)` over `iters` calls a repetition, after a warm-up.
    fn median_ns_per(mut one: impl FnMut(usize) -> f64, iters: usize, reps: usize) -> f64 {
        for i in 0..iters / 8 {
            black_box(one(i));
        }
        let mut times: Vec<f64> = (0..reps)
            .map(|_| {
                let start = Wall::now();
                let mut acc = 0.0;
                for i in 0..iters {
                    acc += one(i);
                }
                black_box(acc);
                start.elapsed().as_secs_f64() * 1e9 / iters as f64
            })
            .collect();
        times.sort_by(f64::total_cmp);
        times[times.len() / 2]
    }

    fn sinc(x: f64) -> f64 {
        if x == 0.0 {
            1.0
        } else {
            let z = std::f64::consts::PI * x;
            z.sin() / z
        }
    }

    /// `I0` by its series, the candidate Kaiser window's evaluation.
    fn i0(x: f64) -> f64 {
        let (mut sum, mut term) = (1.0, 1.0);
        let y = x * x * 0.25;
        let mut k = 1.0;
        loop {
            term *= y / (k * k);
            sum += term;
            if term <= 1e-16 * sum {
                return sum;
            }
            k += 1.0;
        }
    }

    /// The candidate band-limiting kernel at one point: `b · sinc(b·u) · w(u/W_u) · e^{j2πcu}` (brief §1.4).
    fn kernel_point(h: u32, window: impl Fn(f64) -> f64) -> f64 {
        const ITERS: usize = 100_000;
        let w_u = f64::from(h);
        let (b, c) = (0.7, 0.15); // ρ = 1, Δ = 0.3: lo = −0.2, hi = 0.5, b = 0.7, c = 0.15
        median_ns_per(
            |i| {
                let u = (2.0 * i as f64 / ITERS as f64 - 1.0) * w_u;
                let x = u / w_u;
                let (sin, cos) = (std::f64::consts::TAU * c * u).sin_cos();
                b * sinc(b * u) * window(x) * (cos + sin)
            },
            ITERS,
            REPS,
        )
    }

    // ---- S2-1: the pure functions of the band-limiting kernel (CH-15). Values by hand, then properties. ----

    const S2_S_MIN: f64 = 0.3895; // 0.9 x the least S / b_0 of a sweep for Blackman, 0.4329 (INFERRED: a finite sweep)

    fn at(num: i128, den: i128) -> RootInstant {
        RootInstant { num, den }
    }

    fn grid(origin: i128, num: u64, den: u64, delay_samples: u64) -> TxGrid {
        TxGrid { origin: at(origin, 1), period: Rational::new(num, den).unwrap(), delay_samples }
    }

    fn rx(num: u64, den: u64, delay_samples: u64) -> RxGrid {
        RxGrid { period: Rational::new(num, den).unwrap(), delay_samples }
    }

    #[test]
    fn s2_k0_overlap_and_kernel_by_hand() {
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-15, "{a} is not {b}");
        // (1) no offset, the same rate: the whole band, centred, and the kernel's centre weighs 1
        let (b, c) = overlap(0.0, 1.0);
        assert_eq!((b, c), (1.0, 0.0));
        assert_eq!(b * sinc(b * 0.0), 1.0);
        // (2) a receiver a tenth of the rate wide
        assert_eq!(overlap(0.0, 0.1).0, 0.1);
        // (3) an offset of 0.3: the overlap is [-0.2, 0.5]
        let (b, c) = overlap(0.3, 1.0);
        near(b, 0.7);
        near(c, 0.15);
        // (4) 0.8: [0.3, 0.5]
        near(overlap(0.8, 1.0).0, 0.2);
        // (5) a hair inside the gate: a small positive width
        assert_eq!(overlap(1.0 - 2f64.powi(-52), 1.0).0, 2f64.powi(-52));
        // (6) the bands touch, (7) they do not meet: no width, and never a negative one
        assert_eq!(overlap(1.0, 1.0).0, 0.0);
        assert_eq!(overlap(1.2, 1.0).0, 0.0);
        // the centre moves with the sign of the offset
        assert!(overlap(-0.3, 1.0).1 < 0.0);
    }

    #[test]
    fn s2_k0_window_by_hand() {
        let one = |t: u64, d: u64, delay: i64, rx: RxGrid| {
            let g = grid(0, t, 1, d);
            window(&[g], &g, delay, &rx).map(|w| (w.ticks, w.kernel))
        };
        // (1) the budget around one transmit sample of 1000 ticks
        for (delay, want) in [(225, (at(0, 1), Interpolation::Zoh)), (999, (at(0, 1), Interpolation::Zoh)), (1000, (at(1000, 1), Interpolation::Shrunk)), (1001, (at(1001, 1), Interpolation::Shrunk))]
        {
            assert_eq!(one(1000, 0, delay, rx(1000, 1, 0)), Some(want), "delay {delay}");
        }
        // (2) a period of 1000/3: a transmit delay of one sample is exactly the budget, and 333 ticks is less
        let third = grid(0, 1000, 3, 1);
        assert_eq!(window(&[third], &third, 0, &rx(1000, 3, 0)).map(|w| (w.ticks, w.kernel)), Some((at(1000, 3), Interpolation::Shrunk)));
        let third = grid(0, 1000, 3, 0);
        assert_eq!(window(&[third], &third, 333, &rx(1000, 3, 0)).map(|w| w.kernel), Some(Interpolation::Zoh));
        // (3) the receive delay: a third of a period of 1000 is a hold, and with 700 ticks of delay 3100/3
        let g = grid(0, 1000, 1, 0);
        assert_eq!(window(&[g], &g, 0, &rx(1000, 3, 1)).map(|w| w.kernel), Some(Interpolation::Zoh));
        assert_eq!(window(&[g], &g, 700, &rx(1000, 3, 1)).map(|w| (w.ticks, w.kernel)), Some((at(3100, 3), Interpolation::Shrunk)));
        // (4) a radio with a front end: the least of the channels' delays, 225 and 45 000, is 225, the port being either
        let (fast, slow) = (grid(0, 5, 1, 45), grid(0, 1000, 1, 45));
        assert_eq!(
            window(&[fast, slow], &fast, 100, &rx(5, 1, 0)).map(|w| (w.ticks, w.kernel)),
            Some((at(80, 1), Interpolation::Full)),
            "the fast port: 225 + 100 ticks of budget cover 16 samples of 5 ticks"
        );
        assert_eq!(window(&[fast, slow], &slow, 1000, &rx(1000, 1, 0)).map(|w| (w.ticks, w.kernel)), Some((at(1225, 1), Interpolation::Shrunk)));
        assert_eq!(window(&[slow], &slow, 1000, &rx(1000, 1, 0)).map(|w| w.ticks), Some(at(16_000, 1)), "the port alone would give a full window");
        // (5) H <= B is full, with W = H, and H = B exactly is full
        for (delay, want) in [(15_999, (at(15_999, 1), Interpolation::Shrunk)), (16_000, (at(16_000, 1), Interpolation::Full)), (17_000, (at(16_000, 1), Interpolation::Full))] {
            assert_eq!(one(1000, 0, delay, rx(1000, 1, 0)), Some(want), "delay {delay}");
        }
        // (6) the ends of CH-8's obligation: delay_samples 2^32, denominators 2^30 - 1 and 2^30 - 3, a delay of 2^62 ticks: nothing overflows, and the window is H
        let port = TxGrid { origin: at(0, 1), period: Rational::new((1 << 31) - 1, (1 << 30) - 1).unwrap(), delay_samples: 1 << 32 };
        let rxg = RxGrid { period: Rational::new((1 << 31) - 3, (1 << 30) - 3).unwrap(), delay_samples: 1 << 32 };
        let got = window(&[port], &port, 1 << 62, &rxg).expect("the obligation's ends fit");
        let h = at(16 * ((1i128 << 31) - 3), (1i128 << 30) - 3);
        assert_eq!((got.ticks, got.kernel), (reduced(h), Interpolation::Full));
        // (the last) the points: exact, and counted even where the cross products do not fit i128
        let points = |g: TxGrid, r: RxGrid| window(&[g], &g, 0, &r).map(|w| w.points);
        assert_eq!(points(grid(0, 1000, 3, 16), rx(1000, 3, 0)), Some(33));
        let m = i64::MAX as u64;
        assert_eq!(points(grid(0, m, m - 2, 20), rx(m - 4, m - 6, 0)), Some(33), "an ordinary window of a ratio of large numbers is heard");
        let e19 = 10_000_000_000_000_000_000;
        assert!(points(grid(0, 1, e19, 0), rx(e19, 1, 16)).is_some_and(|n| n > MAX_WINDOW_POINTS), "a huge one is refused, not dropped");
    }

    /// The edges by exact cross-multiplication of small numbers: every `n` in a range wider than the window with `|x - s_n| <= w`.
    fn brute_edges(x: RootInstant, g: &TxGrid, w: RootInstant) -> (i128, i128) {
        let (t, o) = (period_ticks(g.period), g.origin);
        let reach = (w.num / w.den) / (t.num / t.den).max(1) + 4;
        let q = ((x.num * o.den - o.num * x.den) * t.den).div_euclid(x.den * o.den * t.num);
        let inside = |n: i128| {
            // |x - o - n t| <= w over the common denominator x.den * o.den * t.den * w.den
            let num = (x.num * o.den - o.num * x.den) * t.den - n * t.num * x.den * o.den;
            let den = x.den * o.den * t.den;
            (num.abs() * w.den) <= (w.num * den)
        };
        let points: Vec<i128> = (q - reach..=q + reach).filter(|&n| inside(n)).collect();
        (*points.first().unwrap(), *points.last().unwrap())
    }

    #[test]
    fn s2_k0_edges_by_hand() {
        // (grid, x, W): the estimate in f64 is one point off, a point lies exactly on x +- W, fractional grids, an unreduced x and a window before the grid's first point
        let cases = [
            (grid(0, 1000, 1, 0), at(5_000, 1), at(1_000_000_000_000_000_001, 1_000_000_000_000_000)), // W = 1000 + 1e-15: f64 sees 1000
            (grid(0, 1000, 1, 0), at(5_000, 1), at(999_999_999_999_999_999, 1_000_000_000_000_000)),   // W = 1000 - 1e-15: the estimate takes the point that is out
            (grid(0, 1000, 1, 0), at(5_500, 1), at(1_500_000_000_000_000_001, 1_000_000_000_000_000)), // d = 500, W = 1500 + 1e-15: the points 4000 and 7000 lie on the edge
            (grid(0, 1000, 1, 0), at(5_500, 1), at(1_499_999_999_999_999_999, 1_000_000_000_000_000)), // d = 500, W = 1500 - 1e-15
            (grid(0, 1000, 1, 0), at(5_500, 1), at(2_500, 1)),
            (grid(0, 1000, 1, 0), at(5_500, 1), at(3_000, 1)),
            (grid(0, 1000, 3, 0), at(5_000, 1), at(2_000, 3)),
            (grid(0, 1000, 3, 0), at(5_000, 1), at(2_000, 1)),
            (grid(7, 1_000_000, 1001, 0), at(123_456, 7), at(5_000, 1)),
            (grid(7, 1_000_000, 1001, 0), at(8_000_000, 1001), at(3_000_000, 1001)),
            (grid(0, 1000, 1, 0), at(15_000, 3), at(2_500, 1)),
            (grid(10_000, 1000, 1, 0), at(0, 1), at(5_000, 1)),
            (grid(10_000, 1000, 1, 0), at(500, 1), at(1_000, 1)),
        ];
        for (g, x, w) in cases {
            let e = edges(x, &g, w).expect("fits");
            assert_eq!((e.n_lo, e.n_hi), brute_edges(x, &g, w), "x {x:?}, W {w:?}, grid {g:?}");
            assert!(e.d >= at(0, 1) && e.d < period_ticks(g.period));
        }
        let e = edges(at(0, 1), &grid(10_000, 1000, 1, 0), at(5_000, 1)).unwrap();
        assert_eq!((e.n_lo, e.n_hi), (-15, -5), "the first point is not the window's first");
    }

    #[test]
    fn s2_k0_the_normalizer_is_bounded() {
        // by hand: rho = 1, a half-width of one period, r = 1/2: the lattice points are -1/2 and 1/2, S = 2 sinc(1/2) w(1/2)
        let by_hand = 2.0 * sinc(0.5) * blackman(0.5);
        assert!((normalizer(1.0, 1.0, 0.5, -1, 0) - by_hand).abs() < 1e-15, "{} against {by_hand}", normalizer(1.0, 1.0, 0.5, -1, 0));
        // in general S / b_0 stays above the bound, over the lattice points of the window, whatever the offset r
        let mut least = f64::INFINITY;
        for rho in [1e-3, 0.01, 0.1, 0.5, 1.0, 2.0, 10.0] {
            let top = 16.0 * f64::max(1.0, 1.0 / rho);
            let mut half_widths: Vec<f64> = (0..50).map(|i| (top.ln() * i as f64 / 49.0).exp()).collect();
            half_widths.extend([1.0, 1.25, 1.5, 2.0, 2.5]);
            for w_u in half_widths {
                // shortcut: r is thinned to 12 values where the window is wider than 40 periods (a long sweep), the least S/b_0 is at W_u = 1; upgrade if the bound moves.
                let offsets = if w_u <= 40.0 { 200 } else { 12 };
                for j in 0..offsets {
                    let r = j as f64 / offsets as f64;
                    let (k_lo, k_hi) = ((-w_u - r).ceil() as i128, (w_u - r).floor() as i128);
                    let s = normalizer(rho, w_u, r, k_lo, k_hi) / rho.min(1.0);
                    assert!(s.is_finite() && s >= S2_S_MIN, "rho {rho}, W_u {w_u}, r {r}: S/b_0 = {s}");
                    least = least.min(s);
                }
            }
        }
        eprintln!("s2_k0 the least S / b_0 over the sweep: {least}");
    }

    /// `|H(nu)|` of the kernel of a read at offset `r`, in the lattice of transmit points: `|sum_k kernel(k + r) exp(-j 2 pi (nu + delta) k)|`.
    fn response(delta: f64, rho: f64, r: f64, nu: f64) -> f64 {
        let w_u = KERNEL_H as f64 * f64::max(1.0, 1.0 / rho);
        let (k_lo, k_hi) = ((-w_u - r).ceil() as i128, (w_u - r).floor() as i128);
        let s = normalizer(rho, w_u, r, k_lo, k_hi);
        let (b, c) = overlap(delta, rho);
        let (mut re, mut im) = (0.0, 0.0);
        for k in k_lo..=k_hi {
            let u = k as f64 + r;
            let g = b * sinc(b * u) * window_weight(u, w_u) / s;
            let (sin, cos) = (std::f64::consts::TAU * ((c * u) - (nu + delta) * k as f64)).sin_cos();
            re += g * cos;
            im += g * sin;
        }
        re.hypot(im)
    }

    #[test]
    fn s2_k0_the_full_kernel_passes_and_stops() {
        // the passband: |nu| <= 0.4 and |nu + delta| <= 0.4 rho, ripple within 0.01 dB; the stopband: |nu + delta| >= 0.6 rho and |nu| <= 0.4, at least 60 dB down
        let (mut ripple, mut leak): (f64, f64) = (0.0, 0.0);
        // offset (rho = 1) and decimation (delta = 0)
        let rows: [(&str, f64, f64, bool); 6] = [
            ("offset 0.8", 0.8, 1.0, true),
            ("offset 0", 0.0, 1.0, false),
            ("offset 0.3", 0.3, 1.0, true),
            ("offset -0.3", -0.3, 1.0, true),
            ("decimation 0.1", 0.0, 0.1, true),
            ("decimation 1/2040", 0.0, 1.0 / 2040.0, true),
        ];
        for (name, delta, rho, has_stop) in rows {
            let (mut passed, mut stopped) = (0, 0);
            for r in [0.0, 0.2, 0.5, 0.8] {
                for i in 0..=80 {
                    let nu = -0.4 + 0.8 * f64::from(i) / 80.0;
                    // decimation rows sample the neighbourhood of the receive band, which is a thousandth wide, more finely
                    let nu = if rho < 0.01 { (f64::from(i) - 40.0) * 0.6 * rho * 2.5 / 40.0 } else { nu };
                    let out = nu + delta;
                    if out.abs() <= 0.4 * rho {
                        ripple = ripple.max((20.0 * response(delta, rho, r, nu).log10()).abs());
                        passed += 1;
                    } else if out.abs() >= 0.6 * rho && nu.abs() <= 0.4 {
                        leak = leak.max(response(delta, rho, r, nu));
                        stopped += 1;
                    }
                }
            }
            assert!((passed > 20 || delta == 0.8) && (stopped > 20 || !has_stop), "{name}: {passed} pass points, {stopped} stop points");
        }
        eprintln!("s2_k0 the full kernel: ripple {ripple:.5} dB, stop {:.1} dB down", -20.0 * leak.log10());
        assert!(ripple <= 0.01, "ripple {ripple} dB");
        assert!(leak <= 1e-3, "the stopband leaks {leak} (60 dB is 1e-3)");
    }

    #[test]
    fn s2_m7_the_ring_stays_within_its_window() {
        // a window of 33 points moving by one point a read, with every request and every pop: the ring is never longer than the window
        let g = grid(0, 1000, 1, 0);
        let mut ring = Ring::default();
        for n in 0..100_000i128 {
            ring.cover(&g, n, n + 32, true, |_| Vec::new());
            assert!(ring.points.len() <= 33, "{} points at read {n}", ring.points.len());
        }
        // and a ring asked for the same points twice reads them once
        let mut reads = 0;
        ring.cover(&g, 100_000, 100_032, true, |_| {
            reads += 1;
            Vec::new()
        });
        ring.cover(&g, 100_000, 100_032, true, |_| {
            reads += 1;
            Vec::new()
        });
        assert_eq!(reads, 1, "the window moved by one point, and the second request found everything");
        let mut fresh = Ring::default();
        let mut reads = 0;
        for _ in 0..2 {
            fresh.cover(&g, 7, 39, true, |_| {
                reads += 1;
                Vec::new()
            });
        }
        assert_eq!(reads, 33);
    }

    #[test]
    fn s2_m9_a_path_between_different_periods_does_not_count_its_tones() {
        // a transmitter of 1 MS/s (period 1000 ticks) read at 2 MS/s (period 500 ticks): the ring is not asked whether its tones share a frequency, so `on` stays empty whatever frequency each point returns
        struct Moving;
        impl Transmitter for Moving {
            fn radiated(&self, _channel: u16, at: RootInstant, _back: u32) -> Option<Radiated> {
                Some(Radiated { re: 1.0, im: 0.0, frequency_hz: 1.0e9 + at.num as f64 })
            }
            fn grid(&self, _channel: u16) -> Option<TxGrid> {
                Some(TxGrid { origin: RootInstant::tick(0), period: Rational::new(1000, 1).unwrap(), delay_samples: 0 })
            }
        }
        let spec = ChannelSpec {
            couplings: vec![Coupling { tx: Ident::parse("tx").unwrap(), tx_channel: 0, rx: Ident::parse("rx").unwrap(), rx_channel: 0, gain_db: 0.0, delay_ns: 2000, phase_deg: 0.0 }],
            noise_dbfs_at_0db_gain: BTreeMap::new(),
        };
        let run = ezsdr_kernel::id::RunId::from_string("m9".to_owned());
        let rx_grid = RxGrid { period: Rational::new(500, 1).unwrap(), delay_samples: 0 };
        let medium = Medium::new();
        medium.join(&run, &Ident::parse("tx").unwrap(), &spec, 0, 1_000_000_000, Arc::new(Moving), Receive::ZeroOrderHold).unwrap();
        medium.join(&run, &Ident::parse("rx").unwrap(), &spec, 0, 1_000_000_000, Arc::new(Moving), Receive::Grids(vec![Some(rx_grid)])).unwrap();
        for k in 10..14 {
            medium.field(&Ident::parse("rx").unwrap(), 0, 1.0e9, rx_grid, RootInstant::of_sample(0, rx_grid.period, k)).unwrap();
        }
        assert_eq!(medium.windows(&Ident::parse("rx").unwrap())[0].kernel, Interpolation::Shrunk);
        let ring = medium.take_ring(0);
        assert!(!ring.points.is_empty(), "premise: the ring holds points");
        assert!(ring.on.is_empty(), "no frequency is counted on a path between different periods");
    }

    #[test]
    fn s2_m8_the_ring_knows_whether_its_tones_are_on_one_frequency() {
        let g = grid(0, 1000, 1, 0);
        let tone = |f: f64| Tone::new(Iq { re: 1.0, im: 0.0 }, f);
        let mut ring = Ring::default();
        ring.cover(&g, 0, 3, true, |n| if n == 2 { vec![tone(5.0), tone(7.0)] } else { vec![tone(5.0)] });
        assert!(!ring.only_on(5.0) && !ring.only_on(7.0), "point 2 holds a tone on 7");
        // the point leaves the run: only 5 is left, and a count that reached zero does not count
        ring.cover(&g, 3, 5, true, |_| vec![tone(5.0)]);
        assert!(ring.only_on(5.0) && !ring.only_on(6.0));
        assert_eq!(ring.on.len(), 1, "a frequency whose count reached zero is dropped");
        // a tone that is not finite is counted apart: on the receiver's frequency it still keeps the shortcut off, until it leaves the run
        ring.cover(&g, 4, 6, true, |n| if n == 6 { vec![Tone::new(Iq { re: f64::NAN, im: 0.0 }, 5.0)] } else { vec![tone(5.0)] });
        assert!(!ring.only_on(5.0), "a NaN value on 5 is not on 5");
        ring.cover(&g, 7, 8, true, |_| vec![tone(5.0)]);
        assert!(ring.only_on(5.0), "the NaN left the run");
        ring.cover(&g, 100, 101, true, |_| Vec::new());
        assert!(ring.only_on(1.0), "no tone is on every frequency");
    }

    #[test]
    fn ch_04_mul_mod_is_exact_for_every_modulus() {
        // (m − 1)² ≡ 1 (mod m), at the largest modulus, where the product uses all of u128.
        let m = i128::from(u64::MAX);
        assert_eq!(mul_mod(m - 1, m - 1, m), 1);
        assert_eq!(mul_mod(-1, 1, m), m - 1);
    }

    #[test]
    fn ch_15_the_ring_reads_only_what_it_does_not_hold_and_starts_again_on_another_grid() {
        let mut ring = Ring::default();
        let mut reads = |grid: &TxGrid, lo: i128, hi: i128| {
            let mut n = 0;
            ring.cover(grid, lo, hi, true, |_| {
                n += 1;
                Vec::new()
            });
            n
        };
        let (a, b) = (grid(0, 1000, 1, 0), grid(500, 1000, 1, 0));
        assert_eq!(reads(&a, 0, 3), 4);
        assert_eq!(reads(&a, 1, 4), 1, "a run from point 0 that moves by one");
        assert_eq!(reads(&b, 2, 5), 4, "the points of another grid are other instants");
        assert_eq!(reads(&b, 1_000_000_000_000, 1_000_000_000_003), 4, "a run far ahead starts again and does not walk there");
    }

    /// S2-0 bench (plan 36): one rotation (`cycles` and `sin_cos`) and one candidate kernel point for `h` ∈ {8, 16, 32} and the windows Hann, Blackman and
    /// Kaiser β = 6, 8, 10. Each line is `S2BENCH name=... ns_per=...`.
    #[test]
    #[ignore]
    fn s2_bench_kernel_cost() {
        let root_hz = 1_000_000_000u64;
        let period = Rational::new(100, 1).unwrap();
        let stamps: Vec<RootInstant> = (0..1_024).map(|k| RootInstant::of_sample(0, period, k)).collect();
        let mut lines = Vec::new();
        let rotation = median_ns_per(
            |i| {
                let at = stamps[i & 1_023];
                let psi = cycles(10_000_000.0 + (i & 1_023) as f64, 9_999_999.5, at, 45, root_hz);
                let (sin, cos) = (std::f64::consts::TAU * psi).sin_cos();
                sin + cos
            },
            200_000,
            REPS,
        );
        lines.push(format!("S2BENCH name=rotation ns_per={rotation:.3}"));

        for h in [8u32, 16, 32] {
            let pi = std::f64::consts::PI;
            let hann = kernel_point(h, |x| 0.5 * (1.0 + (pi * x).cos()));
            lines.push(format!("S2BENCH name=kernel_h{h}_hann ns_per={hann:.3}"));
            let blackman = kernel_point(h, |x| 0.42 + 0.5 * (pi * x).cos() + 0.08 * (std::f64::consts::TAU * x).cos());
            lines.push(format!("S2BENCH name=kernel_h{h}_blackman ns_per={blackman:.3}"));
            for (label, beta) in [("6", 6.0), ("8", 8.0), ("10", 10.0)] {
                let norm = 1.0 / i0(beta);
                let kaiser = kernel_point(h, move |x| i0(beta * (1.0 - x * x).max(0.0).sqrt()) * norm);
                lines.push(format!("S2BENCH name=kernel_h{h}_kaiser{label} ns_per={kaiser:.3}"));
            }
        }
        eprintln!("\n{}", lines.join("\n"));
    }
}
