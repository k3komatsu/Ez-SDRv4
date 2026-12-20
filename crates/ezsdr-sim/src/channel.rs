//! The SimulationChannel (spec 11): the `sim.channel` section, its admission check, the
//! exact instants the channel works in, and the shared medium the simulated radios of
//! one Run transmit into and receive from.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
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
    /// Receiver noise power in dB relative to full scale, in `−400..=100`, per receiving
    /// fragment, added to every receive channel of that fragment (CH-1, CH-5).
    #[serde(default)]
    pub noise_dbfs: BTreeMap<Ident, f64>,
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
    pub gain_db: f64,
    /// The path's delay in nanoseconds, in `0..=2^62` (CH-1, CH-4).
    #[serde(default)]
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
    if let Some((rx, _)) = spec.noise_dbfs.iter().find(|(_, p)| !(-400.0..=100.0).contains(*p)) {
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
        let violation = |reason: String| Violation { check: channel_namespace().clone(), key: None, requested: None, reason };
        let environment = BTreeMap::from([(channel_namespace().clone(), section.clone())]);
        match read(&environment) {
            Err(reason) => vec![violation(format!("CH-2: {reason}"))],
            Ok(None) => vec![],
            Ok(Some(spec)) => named(&spec).into_iter().filter(|name| !effective.contains_key(name)).map(|name| violation(format!("CH-2: {name} names no fragment of this Run"))).collect(),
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
    names.extend(spec.noise_dbfs.keys().cloned());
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

struct Path {
    tx: Ident,
    tx_channel: u16,
    rx: Ident,
    rx_channel: u16,
    gain: (f64, f64),
    delay_ticks: i64,
}

type Source = (Arc<dyn Transmitter>, u16, (f64, f64), i64, Option<Arc<Entry>>);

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
    noise: BTreeMap<(Ident, u16), SimRng>,
    /// What each receiver has promised not to read below (CH-12); no entry is `Unknown`.
    floors: BTreeMap<Ident, Floor>,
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
    /// or a second join of one fragment, is refused (CH-6).
    pub fn join(&self, run: &RunId, fragment: &Ident, spec: &ChannelSpec, seed: u64, root_rate_hz: u64, transmitter: Arc<dyn Transmitter>) -> Result<(), String> {
        self.join_radio(run, fragment, spec, seed, root_rate_hz, transmitter, None)
    }

    /// [`join`](Self::join) for a radio with an RF front end: the radio's own transmit channels are read by the front end through `Rf`, and every field of a receiver it feeds, or that it is, passes
    /// through its `radiate` and `receive` (CH-6, CH-14).
    #[allow(clippy::too_many_arguments)]
    pub fn join_with_front_end(&self, run: &RunId, fragment: &Ident, spec: &ChannelSpec, seed: u64, root_rate_hz: u64, transmitter: Arc<dyn Transmitter>, front_end: Joined) -> Result<(), String> {
        self.join_radio(run, fragment, spec, seed, root_rate_hz, transmitter, Some(front_end))
    }

    #[allow(clippy::too_many_arguments)]
    fn join_radio(&self, run: &RunId, fragment: &Ident, spec: &ChannelSpec, seed: u64, root_rate_hz: u64, transmitter: Arc<dyn Transmitter>, front_end: Option<Joined>) -> Result<(), String> {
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
        let state = lock(&self.state);
        // A radio with a front end is read through every one of its ports, whichever channel is asked for (CH-12, CH-14).
        let front_end = state.front_ends.contains_key(tx);
        let mut least: Option<RootInstant> = None;
        for path in state.paths.iter().filter(|path| path.tx == *tx && (front_end || path.tx_channel == channel)) {
            match state.floors.get(&path.rx).copied().unwrap_or(Floor::Unknown) {
                Floor::Never => {}
                Floor::Unknown => return Floor::Unknown,
                Floor::From(floor) => {
                    let Some(num) = i128::from(path.delay_ticks).checked_mul(floor.den).and_then(|delay| floor.num.checked_sub(delay)) else { return Floor::Unknown };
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
    /// path's delay, counting a path only when the two bands overlap, plus one draw of
    /// the receiver's noise. A receiver calls it once per sample, in sample order
    /// (CH-4, CH-5, CH-9). A path from a radio with a front end carries what its `radiate`
    /// gives at the grid point, and a receiver with a front end sees what its `receive`
    /// returns in place of the sum. It returns the reason when the evaluation fails (CH-14).
    pub fn field(&self, rx: &Ident, channel: u16, frequency_hz: f64, grid: RxGrid, at: RootInstant) -> Result<(f64, f64), String> {
        let Gathered { sources, sigma, root_hz, own } = self.gather(rx, channel, at);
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
        if let Some(sigma) = sigma {
            let mut state = lock(&self.state);
            let seed = state.seed;
            let rng = state.noise.entry((rx.clone(), channel)).or_insert_with(|| SimRng::new(seed, &format!("sim.channel/{rx}/{channel}")));
            let (g1, g2) = gaussian_pair(rng);
            re += sigma * g1;
            im += sigma * g2;
        }
        Ok((re, im))
    }

    /// What one evaluation at `at` needs from the shared state, collected under the medium's lock, which is released before any transmitter or front end is called (CH-12, CH-14).
    fn gather(&self, rx: &Ident, channel: u16, at: RootInstant) -> Gathered {
        let state = lock(&self.state);
        // CH-12: a read below the receiver's promise, or after `Never`, would find samples a transmitter has been told it may drop.
        match state.floors.get(rx) {
            Some(Floor::Never) => debug_assert!(false, "CH-12: {rx} read channel {channel} after promising never to"),
            Some(Floor::From(floor)) => debug_assert!(at >= *floor, "CH-12: {rx} read channel {channel} below its released floor ({at:?} < {floor:?})"),
            _ => {}
        }
        let sources: Vec<Source> = state
            .paths
            .iter()
            .filter(|path| path.rx == *rx && path.rx_channel == channel)
            .filter_map(|path| state.transmitters.get(&path.tx).map(|tx| (tx.clone(), path.tx_channel, path.gain, path.delay_ticks, state.front_ends.get(&path.tx).cloned())))
            .collect();
        let sigma = state.spec.as_ref().and_then(|spec| spec.noise_dbfs.get(rx)).map(|dbfs| (10f64.powf(dbfs / 10.0) / 2.0).sqrt());
        let root_hz = state.root_rate_hz;
        Gathered { sources, sigma, root_hz, own: state.front_ends.get(rx).cloned() }
    }
}

/// What [`Medium::gather`] returns.
struct Gathered {
    sources: Vec<Source>,
    sigma: Option<f64>,
    root_hz: u64,
    /// The receiver's own front end, if it joined with one.
    own: Option<Arc<Entry>>,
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

    /// The sum over `sources` at antenna instant `at` for a receiver tuned to `frequency_hz` (CH-4): one component from a path without a front end, what `radiate` gives at the point for a path with one.
    fn sum(&self, sources: Vec<Source>, frequency_hz: f64, at: RootInstant, root_hz: u64) -> (f64, f64) {
        let grid = self.grid;
        let mut total = (0.0, 0.0);
        let rx_rate = rate(root_hz, grid.period);
        let mut out: Vec<Tone> = Vec::new();
        for (tx, tx_channel, gain, delay, front_end) in sources {
            let Some(tx_grid) = tx.grid(tx_channel) else {
                continue;
            };
            let Some(x) = checked_minus_ticks(at, delay) else {
                debug_assert!(false, "CH-4: {at:?} less a delay of {delay} ticks does not fit i128");
                continue;
            };
            let reach = Reach { tx_grid, gain, delay, frequency_hz, root_hz, rx_rate, at };
            let Some(entry) = front_end else {
                let Some(sample) = tx.radiated(tx_channel, x, 0) else {
                    continue;
                };
                add_component(&mut total, sample, &reach, || point_of(x, &tx_grid));
                continue;
            };
            // CH-14: the front end is called at the grid point `s_m` at or before `x`; before the grid's first point it radiates nothing.
            let Some(m) = point_of(x, &tx_grid) else {
                continue;
            };
            if m < 0 {
                continue;
            }
            let Some(s_m) = arrival_instant(m, tx_grid.origin, tx_grid.period, 0) else {
                debug_assert!(false, "CH-4: the instant of point {m} on grid {tx_grid:?} does not fit i128");
                continue;
            };
            out.clear();
            entry.front_end.radiate(tx_channel, &Rf { entry: &entry, evaluation: self, at: s_m }, &mut out);
            for tone in &out {
                if !(tone.value.re.is_finite() && tone.value.im.is_finite() && tone.frequency_hz.is_finite()) {
                    self.fail(&entry, &format!("gave a non-finite tone at port {tx_channel}"));
                    continue;
                }
                let finite = |t: &(f64, f64)| t.0.is_finite() && t.1.is_finite();
                let was_finite = finite(&total);
                add_component(&mut total, Radiated { re: tone.value.re, im: tone.value.im, frequency_hz: tone.frequency_hz }, &reach, || Some(m));
                // A finite tone can still overflow the sum (a huge value times the path gain); latched on the front end whose tone did it, right after it is added.
                if was_finite && !finite(&total) {
                    self.fail(&entry, &format!("gave a tone at port {tx_channel} that makes the received sum not finite"));
                }
            }
        }
        total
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

/// Adds one component of a path to `total`: it counts only when the two bands overlap, and is then rotated by the carrier offset at its arrival instant and by the path's delay, and scaled by the path's gain (CH-4). `point` finds the grid point the component left from, and is called only for a component that counts.
fn add_component(total: &mut (f64, f64), sample: Radiated, reach: &Reach, point: impl FnOnce() -> Option<i128>) {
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
        total.0 += gain.0 * y.0 - gain.1 * y.1;
        total.1 += gain.0 * y.1 + gain.1 * y.0;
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
