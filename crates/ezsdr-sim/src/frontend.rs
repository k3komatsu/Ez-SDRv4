//! The RF front end's context and stream draw (CH-14, SE-6, plan/maintenance/36-sim-impairments.md §8).

use crate::channel::{Entry, Evaluation, RootInstant};
use crate::stage::Iq;
use crate::{SPLITMIX_GAMMA, SimRng};

/// The context a radio's front end is made with: the key of its random stream and the
/// radio's channel counts (CH-14).
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct FrontEndContext {
    /// The initial state of the stream `sim.frontend/<radio>` (SE-6, CH-14).
    pub key: u64,
    /// The number of the radio's transmit channels (CH-14).
    pub tx_channels: u16,
    /// The number of the radio's receive channels (CH-14).
    pub rx_channels: u16,
}

impl FrontEndContext {
    /// Builds the context for `radio` of a Run seeded with `seed` (SE-6, CH-14).
    pub fn new(seed: u64, radio: &str, tx_channels: u16, rx_channels: u16) -> FrontEndContext {
        let rng = SimRng::new(seed, &format!("sim.frontend/{radio}"));
        FrontEndContext { key: rng.state, tx_channels, rx_channels }
    }
}

/// The `n`-th value, from zero, of the stream whose initial state is `key` (SE-6, CH-11):
/// the same bit as the `n + 1`-th `next_u64` of `SimRng::new(seed, "sim.frontend/<radio>")`.
pub fn draw(key: u64, n: u64) -> u64 {
    crate::mix(key.wrapping_add(n.wrapping_add(1).wrapping_mul(SPLITMIX_GAMMA)))
}

/// One component of what a front end radiates or a path carries: a complex baseband value and the real carrier frequency it sits on (the same content as a `Radiated`) (CH-14).
#[non_exhaustive]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Tone {
    /// The complex baseband value (CH-14).
    pub value: Iq,
    /// The carrier frequency in hertz (CH-14).
    pub frequency_hz: f64,
}

impl Tone {
    /// Builds a component (CH-14).
    pub fn new(value: Iq, frequency_hz: f64) -> Tone {
        Tone { value, frequency_hz }
    }
}

/// What a front end reads of its own radio's transmit channels (CH-14). It carries no error: a mistake is latched for the evaluation and ends the Run (MR-45), whatever the front end does with the return value.
pub struct Rf<'a> {
    pub(crate) entry: &'a Entry,
    pub(crate) evaluation: &'a Evaluation<'a>,
    pub(crate) at: RootInstant,
}

impl Rf<'_> {
    /// The instant this call is for, in root ticks: the grid point of the port being radiated, or the antenna instant of a receive (CH-14).
    pub fn at(&self) -> RootInstant {
        self.at
    }

    /// What transmit channel `c` radiated `k` samples of its own clock before the sample at `at()` (`0 <= k <= window()`), or `None` outside a burst (CH-8, CH-14). A channel at or above the radio's
    /// transmit channels, or a `k` above the window, fails the evaluation (MR-45) and gives `None`.
    pub fn tx(&self, c: u16, k: u32) -> Option<Tone> {
        let entry = self.entry;
        if c >= entry.tx_channels {
            self.evaluation.fail(entry, &format!("read tx({c}, {k}), beyond its {} transmit channels", entry.tx_channels));
            return None;
        }
        if k > entry.window {
            self.evaluation.fail(entry, &format!("read tx({c}, {k}), beyond its window {}", entry.window));
            return None;
        }
        entry.transmitter.radiated(c, self.at, k).map(|sample| Tone::new(Iq { re: sample.re, im: sample.im }, sample.frequency_hz))
    }
}

/// What a front end hears in front of one receive channel (CH-14).
pub struct Air<'a> {
    pub(crate) evaluation: &'a Evaluation<'a>,
}

impl Air<'_> {
    /// What a receiver tuned to `f` hertz hears on this receive channel `k` samples of its own clock before the antenna instant: the sum over the paths into it, before noise, with the band gate and the
    /// rotation the Medium applies (CH-4, CH-14). A `k` above the window, a `f` that is not finite, or an instant that does not fit fails the evaluation (MR-45) and gives zero.
    pub fn hear(&self, f: f64, k: u32) -> Iq {
        self.evaluation.hear(f, k)
    }
}

/// A radio's RF front end, between its transmit and receive channels and the Medium (CH-14, plan/maintenance/36-sim-impairments.md §8). An instance is made once per Run by its registered
/// [`Make::FrontEnd`](crate::stage::Make::FrontEnd) and is shared by every call, on any thread, so it needs interior mutability for any state; calls come in no fixed order and repeat.
///
/// A front end is a pure function of its arguments and of the values it reads through [`Rf`] and [`Air`]; those are values already settled when the call is made (CH-9). If it keeps a memo cache
/// it must: (1) store only values that depend on the arguments alone, (2) keep it in a `Mutex` (`RefCell` does not compile, a front end is `Sync`), (3) never hold its own lock across a call to
/// `tx` or `hear`, (4) bound its size, (5) key it by the operation (`radiate` or `receive`), the port or channel, the instant by value (never by `(num, den)`, which is not reduced) and, for
/// `receive`, the frequency, and (6) store nothing from an evaluation that read outside its window or channels (the second call would return without reading, and the mistake would vanish).
///
/// **Locks.** A loopback coupling nests `receive` -> `hear` -> `radiate` in the same instance, so `radiate` and `receive` run inside each other. A front end that holds its own `Mutex` while calling
/// `tx` or `hear` deadlocks silently (std's `Mutex` does not re-enter); no check can detect it. The Medium holds none of its locks and no transmitter's lock while it calls a front end.
///
/// [`stage::check`](crate::stage::check) tests the first condition (the order and repeats of evaluation do not change a value), that outputs are finite and that the window is kept, on a radio with
/// four transmit and four receive channels. That is a condition of the test, not a guarantee that the model suits a real radio's channel count: a model that needs exactly two channels, or five or more, cannot be checked.
pub trait FrontEnd: Send + Sync {
    /// How many samples back `tx` and `hear` may read, read once at prepare; at most 65 536 (CH-14).
    fn window(&self) -> u32 {
        0
    }

    /// Pushes what leaves `port` (a transmit channel of the radio) at `rf.at()`, a point of the port's grid, onto `out`, which is empty. The default passes the channel through (CH-14).
    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>) {
        out.extend(rf.tx(port, 0));
    }

    /// What receive channel `channel`, tuned to `own_frequency_hz`, sees at the antenna instant `rf.at()` before noise: the sum of the paths unless the front end changes it. The default passes the
    /// paths through (CH-14).
    fn receive(&self, channel: u16, own_frequency_hz: f64, rf: &Rf, air: &Air) -> Iq {
        let _ = (channel, rf);
        air.hear(own_frequency_hz, 0)
    }
}
