//! RM-21, RM-27 computed once (note 47, stage 3): which receive value a Provider accepts, and
//! the configuration a `start_rx` takes. Pure, like [`crate::timeline`]: MockRadio and the UHD
//! Module each hold one and only wire it (event emission, snapshot storage), so the rule is
//! written once and the differential harness (VH) proves the wiring.
//!
//! "Streaming" is not kept here. It is the stream's line after replay ([`crate::timeline::Line::streaming`]),
//! which each Provider passes in as a closure, so the fact has one representation.

use crate::channels::RxView;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use crate::channels::Description;

use ezsdr_kernel::event::{ActionId, WaveformRef};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::spec::{Key, Scalar, Value};
use ezsdr_kernel::stream::LatePolicy;
use ezsdr_kernel::time::TimePoint;

use crate::segment::{CLOSE_SAMPLES, checked_close_front, close_front, may_have_handed, predicted_front};
use crate::x3xx::PACKETS;
use crate::{CancelReason, Concrete, concrete};

#[cfg(test)]
mod tests;

/// Test-only counters of what the record touches (#146 B1): the cost tests of the plan read them, never the clock. Per thread, so parallel tests do not mix. `STEPS` is the walk's bound of B3, kept
/// here with the counters it is tested against.
#[cfg(test)]
#[doc(hidden)]
pub mod visits {
    use std::cell::Cell;

    /// What one thread has touched since [`reset`].
    #[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
    pub struct Visits {
        /// Index node reads (B2 on).
        pub nodes: u64,
        /// Walk steps (B3 on).
        pub steps: u64,
        /// The overlap phase's steps and seek nodes (B3 on).
        pub overlap: u64,
        /// Every element the joined-point deque touches, the fold's reads excepted.
        pub points: u64,
        /// Pieces `own_fronts` reads.
        pub own: u64,
        /// Pieces the fold of `left_without_head` reads.
        pub folds: u64,
        /// Points `end_finite` moves to the front part.
        pub moves: u64,
        /// Entries an abandon re-sequences after its halt (B3 on).
        pub reseq: u64,
        /// Walk seeks: a range max and two lookups in place of folding keys one by one.
        pub seeks: u64,
        /// Skips taken over an adjacent stretch.
        pub skips: u64,
        /// Skips whose stretch was cut by the Stop's start.
        pub skips_capped: u64,
        /// Skips refused because the Stop holds the landing key.
        pub skips_refused: u64,
    }

    thread_local! {
        static COUNTS: Cell<Visits> = const { Cell::new(Visits { nodes: 0, steps: 0, overlap: 0, points: 0, own: 0, folds: 0, moves: 0, reseq: 0, seeks: 0, skips: 0, skips_capped: 0, skips_refused: 0 }) };
        static STEPS: Cell<usize> = const { Cell::new(32) };
    }

    /// The counters of this thread.
    pub fn visits() -> Visits {
        COUNTS.with(Cell::get)
    }

    /// Zeroes the counters of this thread.
    pub fn reset() {
        COUNTS.with(|c| c.set(Visits::default()));
    }

    pub(super) fn add(f: impl FnOnce(&mut Visits)) {
        COUNTS.with(|c| {
            let mut v = c.get();
            f(&mut v);
            c.set(v);
        });
    }

    /// The walk's bound on steps per advance (B3); 32 unless a test sets it.
    pub fn steps() -> usize {
        STEPS.with(Cell::get)
    }

    /// Sets [`steps`] for this thread.
    pub fn set_steps(steps: usize) {
        STEPS.with(|c| c.set(steps));
    }
}

/// Counts `$n` visits to `$field` in test builds; nothing otherwise.
macro_rules! visit {
    ($field:ident, $n:expr) => {
        #[cfg(test)]
        crate::staging::visits::add(|v| v.$field += ($n) as u64);
    };
}

/// The index of the booking record (#146): an augmented treap keyed by start that holds the chains and the ended regions.
mod index;
use index::{Entry, Index, Query, Region};

/// The booking record Providers hold.
pub type Bookings = Record;

/// Why a receive value is not staged (RM-21). Each cause has its own text.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The update carries an instant: a staged value takes effect at the next start, never at an instant.
    Instant,
    /// The key is not a receive channel's frequency, gain or antenna.
    NotStaged,
    /// The channel is in no stream: nothing would ever use the value.
    NoStream(&'static str, u32),
    /// The channel's own stream is streaming.
    Streaming {
        /// The channel's number.
        channel: u32,
        /// Its stream.
        stream: u32,
    },
    /// A `start_rx` for a stream that is streaming: a booked start not yet begun counts, and its effective instant is never revised (its origin follows RM-25 from the line as it is).
    StartWhileStreaming(u32),
    /// A transmit stream that its bookings or a repeat keep busy (see [`Bookings`]).
    TxBusy {
        /// Until when the stream is busy.
        until: Until,
    },
    /// The radio's description does not take the value as it is (a coercion would change it, which none could report), or it breaks RM-31; the text names key, value and why.
    NotDescribed(String),
}

impl Refusal {
    /// The reason, without a rule prefix: the rule and the cause (RM-21).
    pub fn reason(&self) -> String {
        match self {
            Refusal::Instant => "RM-21: a staged value takes effect at the next start, never at an instant".to_owned(),
            Refusal::NotStaged => "RM-21: only a channel's frequency, gain or antenna is staged".to_owned(),
            Refusal::NoStream(direction, channel) => format!("RM-21: {direction} channel {channel} is in no stream, so no start would use the value"),
            Refusal::Streaming { channel, stream } => format!("RM-21: receive channel {channel}'s stream {stream} is streaming; send Stop first, then the value, then start_rx"),
            Refusal::StartWhileStreaming(stream) => format!("RM-21: stream {stream} has a start without radio.rx.samples running or booked; send Stop at or after that start's origin, then start_rx"),
            Refusal::TxBusy { until: Until::At(end) } => format!("RM-21: the transmit stream is busy until tick {end}; a value is taken once its last booked burst has ended"),
            Refusal::TxBusy { until: Until::Open } => "RM-21: the transmit stream is repeating; send Stop, then the value once the in-flight window has passed".to_owned(),
            Refusal::NotDescribed(why) => format!("RM-21: {why}"),
        }
    }
}

/// When a transmit stream stays busy (RM-21): at an exclusive end in root ticks, or with no end
/// until a `Stop` cuts a repeat.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Until {
    /// The exclusive end, in root ticks.
    At(i64),
    /// A repeat that no `Stop` has cut yet.
    Open,
}

/// Why a booking is refused at receipt (RM-15): its region meets one already accepted, or it starts before one the
/// owner may already have handed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overlap {
    /// Its region meets an accepted booking's region, or the Stop's region (RM-16).
    Booking,
    /// It starts before an accepted chain that may already be handed to the device (see [`Bookings::accept`]).
    Handed,
    /// RM-41: the stream's scheduled, not yet played generated bytes (`held`, in [`BOOKING_CHARGE`]-inclusive bytes) are already at or past the bound.
    Booked {
        /// The scheduled generated bytes (with each booking's [`BOOKING_CHARGE`]) the stream holds.
        held: u64,
        /// The bound.
        bound: u64,
    },
}

impl Overlap {
    /// RM-41's refusal text, written once for both Providers (the rule id leads it). `None` for RM-15's two refusals, which each Provider words with its own rule id.
    pub fn booked_reason(self) -> Option<String> {
        match self {
            Overlap::Booked { held, bound } => {
                Some(format!("RM-41: the stream already holds {held} bytes of generated bookings not yet played (each charged its cf32 bytes plus 1 KiB); the bound is {bound}"))
            }
            Overlap::Booking | Overlap::Handed => None,
        }
    }
}

/// Why a dispatch-time move of a booking is refused (RM-14): its moved region meets an accepted
/// booking's, it is not a chain head, or the transmit clock cannot hold the moved end (UR-21).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MoveRefusal {
    /// The moved region meets an accepted booking's region or the Stop's region (RM-15).
    Overlap,
    /// The transmit clock cannot hold the moved start and end; the payload is the moved end's root tick (UR-21).
    ClockRange(i128),
}

/// RM-41: the fixed charge of one generated booking, on top of its cf32 bytes, in bytes. A stream holds at most about `tx_booked_bytes / BOOKING_CHARGE` bookings.
pub const BOOKING_CHARGE: u64 = 1024;

/// RM-21: a value received at `receipt` is staged only when the stream's last booked end `until` is at or before it.
fn stageable(until: Option<Until>, receipt: i64) -> Result<(), Refusal> {
    match until {
        None => Ok(()),
        Some(Until::At(end)) if end <= receipt => Ok(()),
        Some(until) => Err(Refusal::TxBusy { until }),
    }
}

/// What a Provider tells [`Bookings::accept`] about the booking it received (RM-41): whether it is a generated waveform (its weight is then `8 * channels`, the cf32 bytes of a
/// sample) and the receipt's sample `now_k`, which clamps what has been played. An input or a repeat is never counted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Receipt {
    /// Bytes of one sample of the generated waveform (`8 * channels`); `None` for an input.
    pub generated: Option<u64>,
    /// The first sample at or after the receipt instant.
    pub now_k: i64,
}

impl Receipt {
    /// An input: never counted, so no receipt sample matters.
    pub const fn input() -> Receipt {
        Receipt { generated: None, now_k: 0 }
    }
}

/// RM-13, RM-41: the weight of one sample of `waveform` on a stream of `channels` channels when it is a generated waveform, else `None`. The one decision both Providers call.
pub fn generated_weight(waveform: &WaveformRef, channels: u64) -> Option<u64> {
    // A later variant that carries host bytes has to choose its RM-41 charge here before a Provider opts in to it (OV-12a).
    matches!(waveform, WaveformRef::Generated { .. }).then_some(channels.saturating_mul(8))
}

/// One generated finite booking in the RM-41 ledger: its samples `[start, end)` and the bytes of one sample.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Piece {
    start: i64,
    end: i64,
    w: u64,
}

impl Piece {
    /// What the piece charges before any of it is played: its cf32 bytes plus [`BOOKING_CHARGE`].
    fn full(&self) -> u128 {
        self.w as u128 * (self.end - self.start) as u128 + BOOKING_CHARGE as u128
    }

    /// What it charges at the receipt sample `now_k`: its cf32 bytes from the later of its start and `now_k` up to its end, plus [`BOOKING_CHARGE`]; nothing when no sample is left.
    fn charge(&self, now_k: i64) -> u128 {
        let lo = self.start.max(now_k);
        if self.end > lo { self.w as u128 * (self.end - lo) as u128 + BOOKING_CHARGE as u128 } else { 0 }
    }
}

// The close constants are defined with the front arithmetic they come from (note 49 E3b).
pub use crate::segment::{CLOSE_GAP, HELD_TAIL_FRONT, STOP_FRONT};

/// RM-15: the samples past a closed short device burst's padded end that the next device burst keeps: `max(3, ceil(15 µs × rate))`, the
/// stream's sample rate being `root_hz × ticks_den / ticks_num` (`ticks_num / ticks_den` root ticks per sample). Integer arithmetic.
pub fn closed_short_gap(root_hz: u64, ticks_num: u64, ticks_den: u64) -> i64 {
    let (num, den) = (u128::from(root_hz) * u128::from(ticks_den) * 15, u128::from(ticks_num.max(1)) * 1_000_000);
    i64::try_from(num.div_ceil(den)).unwrap_or(i64::MAX).max(CLOSE_GAP)
}

/// The deque of join points, in a module of its own so that its storage is reached only through the methods that count what they touch: no copy or scan of it escapes the visit counters.
mod points {
    use std::collections::VecDeque;

    /// The join points of a chain in order, a deque so that the front pops (a prune, a head that leaves) and the back pushes (a join) cost one element each. Every method that touches elements counts
    /// them in `visits().points`, a clone and a scan included, so that no copy escapes the cost tests; `Points::fold_read` counts apart, in `folds`.
    #[derive(PartialEq, Eq)]
    pub(super) struct Points(VecDeque<i64>);

    impl Points {
        pub(super) fn new() -> Points {
            Points(VecDeque::new())
        }

        pub(super) fn len(&self) -> usize {
            self.0.len()
        }

        pub(super) fn is_empty(&self) -> bool {
            self.0.is_empty()
        }

        pub(super) fn first(&self) -> Option<i64> {
            visit!(points, 1);
            self.0.front().copied()
        }

        pub(super) fn last(&self) -> Option<i64> {
            visit!(points, 1);
            self.0.back().copied()
        }

        pub(super) fn push_back(&mut self, j: i64) {
            visit!(points, 1);
            self.0.push_back(j);
        }

        pub(super) fn push_front(&mut self, j: i64) {
            visit!(points, 1);
            self.0.push_front(j);
        }

        pub(super) fn pop_front(&mut self) -> Option<i64> {
            visit!(points, 1);
            self.0.pop_front()
        }

        /// Whether `e` is a point: a binary search, one element per probe (the points increase).
        pub(super) fn contains(&self, e: i64) -> bool {
            let (mut lo, mut hi) = (0, self.0.len());
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                visit!(points, 1);
                match self.0[mid].cmp(&e) {
                    std::cmp::Ordering::Equal => return true,
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                }
            }
            false
        }

        /// Moves the points below `e` to the back of `to`, in order, from this deque's front. Each is counted as a move, not as a touched element; the peek that ends the loop is one.
        pub(super) fn move_below(&mut self, e: i64, to: &mut Points) {
            while let Some(&j) = self.0.front().filter(|&&j| j < e) {
                self.0.pop_front();
                to.0.push_back(j);
                visit!(moves, 1);
            }
            visit!(points, 1);
        }

        /// The points as a `Vec`, in order.
        pub(super) fn to_vec(&self) -> Vec<i64> {
            visit!(points, self.0.len());
            self.0.iter().copied().collect()
        }

        /// The `i`-th point, read by the fold of `Chain::left_without_head`.
        pub(super) fn fold_read(&self, i: usize) -> i64 {
            visit!(folds, 1);
            self.0[i]
        }

        /// The elements `own_fronts` reads, counted there as `own`.
        pub(super) fn uncounted(&self) -> impl DoubleEndedIterator<Item = i64> + '_ {
            self.0.iter().copied()
        }
    }

    impl Clone for Points {
        fn clone(&self) -> Points {
            visit!(points, self.0.len());
            Points(self.0.clone())
        }
    }

    impl std::fmt::Debug for Points {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_list().entries(self.0.iter()).finish()
        }
    }
}

use points::Points;

/// One accepted booking's span on the stream's sample clock, and what may continue it (RM-15).
#[derive(Clone, PartialEq, Eq, Debug)]
struct Chain {
    /// The head's first sample.
    start: i64,
    /// The last piece's exclusive end; `i64::MAX` for a repeat.
    end: i64,
    /// The first samples of the joined pieces, in order: each is a join point the owner must not close at (RM-16). Empty
    /// for a head alone.
    joined: Points,
    /// Exclusive: no other booking may start in `[start, front)`. A chain is one no halt has reached, so its front is never capped: a finite chain's is at least `end` plus
    /// [`HELD_TAIL_FRONT`] and a repeat's is `i64::MAX`.
    front: i64,
    /// A booking at exactly `end` continues the chain.
    join: bool,
}

/// How to put a chain back after [`Record::remove_head`] (a refused move): the chain itself when the head was all of it, else the fields the removal rewrote and the points it popped.
enum Undo {
    Whole { seq: u64, chain: Chain },
    InPlace { seq: u64, moved: i64, start: i64, front: i64, join: bool, popped: Vec<i64> },
}

/// What a halt (a Stop, `Provider::stop`, a loss, a Replay device end, the owner's repeat abandon) kept of a chain (RM-15, RM-16, #147): the region `[start, front)` and nothing else. It has
/// no end, no join point and no join, so no transition that reads a booking's structure can reach it, and nothing after the halt extends it: it only shrinks, at a later halt (never below
/// `floor`) or a prune.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Ended {
    start: i64,
    /// Exclusive: no other booking may start in `[start, front)`; always above `start`.
    front: i64,
    /// The front below which no later halt cuts it: a short head a halt may have handed keeps its own front (RM-16); `i64::MIN` for any other.
    floor: i64,
}

impl Chain {
    /// The last piece's first sample: the head's, or the newest joined piece's.
    fn last(&self) -> i64 {
        self.joined.last().unwrap_or(self.start)
    }

    /// The head's exclusive end: the first joined piece's start, or the head's own end when no piece is joined.
    fn head_end(&self) -> i64 {
        self.joined.first().unwrap_or(self.end)
    }

    /// A head of at most 32 samples before its first joined piece (RM-15). A repeat is never one (its end is `i64::MAX`). Pieces
    /// joined behind it do not lengthen it: the owner may have sent it as one closed device burst.
    fn short_head(&self) -> bool {
        self.head_end().checked_sub(self.start).is_some_and(|len| len <= PACKETS.min_open_first_send)
    }

    /// The front a short head's region keeps at a Stop (RM-16): each piece of at most 32 samples that starts below `handed` fronts at its
    /// own standalone front, and a longer piece behind the head, which the owner never sends, does not extend it.
    fn own_fronts(&self, handed: i64, gap: Option<i64>) -> i64 {
        visit!(own, self.joined.len() + 1);
        let starts = std::iter::once(self.start).chain(self.joined.uncounted());
        let ends = self.joined.uncounted().chain(std::iter::once(self.end));
        starts
            .zip(ends)
            .filter(|&(s, e)| s < handed && e.checked_sub(s).is_some_and(|len| len <= PACKETS.min_open_first_send))
            .filter_map(|(s, e)| predicted_front(&PACKETS, gap, s, Some(e - s), false))
            .max()
            .unwrap_or(i64::MIN)
    }

    /// A standalone short head: one closed device burst (RM-15), with no piece joined behind it.
    fn closed_short(&self) -> bool {
        self.joined.is_empty() && self.short_head()
    }

    /// The largest front any piece of the chain would have standing alone ([`predicted_front`] with no join), read from the last piece backwards, or `None` when no piece has a representable one. It
    /// stops at the first of two things, each of which leaves every earlier piece with a front at or below what is already found:
    /// 1. a piece of at most 32 samples with a representable front: its padded end `s + max(len, 4)` is past the padded end of every earlier piece (the pieces are disjoint and at least one sample long),
    ///    and past the held-tail front `end + 4` of every earlier long one;
    /// 2. a piece with `end + B <= best`, in `i128` so that the sum cannot wrap, where `B = gap + min_first_send - 1` (4 when unarmed, for a long piece's held tail) is the most any piece's front can lie
    ///    past its end: every earlier piece ends before this one starts.
    ///
    /// So it reads at most `ceil(gap / 33) + 1` long pieces, and near `i64::MAX` also the short pieces whose front overflows. Exact on any partition of the pieces. Unarmed (`gap` `None`) no short
    /// piece has a front, so stop 1 never fires and a run of short pieces is read whole: the bound is for an armed record, which is what a Provider holds when it books.
    fn fold_front(&self, gap: Option<i64>) -> Option<i64> {
        let held = i128::from(HELD_TAIL_FRONT);
        let bound = gap.map_or(held, |g| (i128::from(g) + i128::from(PACKETS.min_first_send) - 1).max(held));
        let mut best: Option<i64> = None;
        let mut end = self.end;
        for i in (0..=self.joined.len()).rev() {
            if best.is_some_and(|b| i128::from(end) + bound <= i128::from(b)) {
                break;
            }
            let start = if i == 0 { self.start } else { self.joined.fold_read(i - 1) };
            visit!(folds, usize::from(i == 0));
            if let Some(front) = predicted_front(&PACKETS, gap, start, Some(end - start), false) {
                best = Some(best.map_or(front, |b| b.max(front)));
                if end - start <= PACKETS.min_open_first_send {
                    break;
                }
            }
            end = start;
        }
        best
    }

    /// The chain once its head has left (a refused configure, a drop at dispatch, an abandon): `start` is the first piece's. A surviving head of at
    /// most 32 samples with no piece behind it is one closed device burst, so no later booking joins it (S2, UR-23); pieces left behind keep their
    /// regions: the front stays, and each piece's own front is kept as well.
    fn left_without_head(&mut self, gap: Option<i64>) {
        if self.closed_short() {
            self.join = false;
            self.front = predicted_front(&PACKETS, gap, self.start, Some(self.end - self.start), false).unwrap_or(self.front);
        } else if !self.joined.is_empty() {
            self.join = false;
            self.front = self.front.max(self.fold_front(gap).unwrap_or(i64::MIN));
        }
    }
}

/// `join_by` is non-decreasing in the end, so a call that reads it at several ends never reads one closed (`now > join_by(e)`) above one read open (design §3.3, #146): the descent for the first open
/// join end relies on it. In debug builds each call of the record wraps its `join_by` here and asserts it.
struct Monotone<'a> {
    now: i64,
    join_by: &'a dyn Fn(i64) -> i64,
    /// The largest end read closed and the smallest read open.
    seen: std::cell::Cell<(Option<i64>, Option<i64>)>,
}

impl<'a> Monotone<'a> {
    fn new(now: i64, join_by: &'a dyn Fn(i64) -> i64) -> Monotone<'a> {
        Monotone { now, join_by, seen: std::cell::Cell::new((None, None)) }
    }

    fn call(&self, e: i64) -> i64 {
        let deadline = (self.join_by)(e);
        #[cfg(debug_assertions)]
        {
            let (closed, open) = self.seen.get();
            let seen = if self.now <= deadline { (closed, Some(open.map_or(e, |o| o.min(e)))) } else { (Some(closed.map_or(e, |c| c.max(e))), open) };
            debug_assert!(seen.0.zip(seen.1).is_none_or(|(c, o)| c < o), "a join deadline goes back: an end read closed lies above one read open ({seen:?})");
            self.seen.set(seen);
        }
        deadline
    }
}

/// What became of the send that carries the sample at a pending switch's boundary, the first of its own booking (RM-37, UR-38).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Carried {
    /// The send has not been issued, or the device took none of it.
    Unissued,
    /// The send is in flight: its result is not known yet.
    InFlight,
    /// The device took the sample at the boundary: the whole send, or a short one of at least one sample.
    Sent,
    /// The send ended in an exception: whether the device took any of it is unknown.
    Unknown,
}

/// The first Stop or loss that came while a switch's boundary send was in flight, or before device time reached a sent switch's boundary:
/// the sample it took effect at (device time then), the sample a booking may start at after it, and the first sample the device did not
/// play (`i64::MAX` for a Stop, the loss sample for a loss). A later one keeps `stop` and takes the earlier `played`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Halted {
    at: i64,
    stop: i64,
    played: i64,
}

/// A repeat switch accepted and not yet settled (RM-37, note 47 §1.2): the Action that asked for it and the sample at which the new
/// waveform starts, chosen and taken at receipt; nothing moves it later.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Switch {
    /// The Action that asked for the switch.
    pub id: ActionId,
    /// The first sample of the new waveform, on the stream's clock.
    pub boundary: i64,
    carried: Carried,
    halted: Option<Halted>,
}

/// A switch the record settled (RM-37): its outcome. The Provider writes it into the switch's row in one place ([`write_settled`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Settled {
    /// The Action that asked for the switch.
    pub id: ActionId,
    /// How it was settled.
    pub outcome: SwitchOutcome,
    /// The boundary it was settled at: its new waveform's first sample.
    pub boundary: i64,
}

/// How a switch was settled: applied at its boundary, cancelled before the sample at it was sent, or uncertain.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SwitchOutcome {
    /// The sample at the boundary was sent and device time passed it (or a Stop leaves what was handed): the old repeat ended there and
    /// the new one began.
    Applied,
    /// A Stop, a loss or the abandon of the repeat it replaces came before the sample at the boundary was sent, so the new waveform never started.
    Cancelled,
    /// The send that carries the sample at the boundary ended in an exception: whether the device took any of it is unknown.
    Uncertain,
}

impl SwitchOutcome {
    /// The outcome's name in the `switches` section.
    pub fn label(self) -> &'static str {
        match self {
            SwitchOutcome::Applied => "applied",
            SwitchOutcome::Cancelled => "cancelled",
            SwitchOutcome::Uncertain => "uncertain",
        }
    }
}

/// Why a switch is refused at receipt (RM-37, UR-38).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SwitchRefusal {
    /// No repeat plays on the stream: none was booked, it is finite, stopped or not yet started in device time.
    NoPlayingRepeat,
    /// Another switch is pending.
    PendingSwitch,
    /// UR-38: the repeat it replaces has not started on the device (its owner has issued none of it). Never on a Provider whose repeats
    /// start at acceptance ([`Started::AtAcceptance`]).
    NotStarted,
    /// Its boundary does not fit the clock's `i64` samples: its `at` is too near the end of the range for the grid to reach it.
    TimeOverflow,
}

/// A switch accepted at receipt (RM-37): its boundary, and the sample it asked for when the receipt pushed it past the boundary that
/// sample alone gives (a timed switch only, #86): the burst record's requested target.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SwitchAccepted {
    /// The new waveform's first sample.
    pub boundary: i64,
    /// The switch's `at`, when the receipt pushed the boundary past `repeat_boundary` of it.
    pub requested_target: Option<i64>,
}

/// RM-37, UR-38: when the repeat a switch replaces counts as started, a property of the Provider. MockRadio's repeats sound from their
/// start in device time, so the record alone decides (`AtAcceptance`); UHD's sound from the first send its owner issues (`AtFirstIssue`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Started {
    /// The repeat is started once accepted (the record's `start <= now` still applies).
    AtAcceptance,
    /// The repeat is started once the executor issues its first send.
    AtFirstIssue,
}

/// What the book reads of a booking: the Action that booked it, and whether it is a repeat switch's new waveform.
pub trait Booked {
    /// The Action that booked it.
    fn id(&self) -> Option<ActionId>;
    /// It is a repeat switch's new waveform (RM-37).
    fn is_switch(&self) -> bool;
}

/// One row of a Provider's `switches` section (RM-37): a repeat switch and how it was settled.
#[derive(serde::Serialize)]
pub struct SwitchRecord {
    /// The id the switch was dispatched with.
    pub action_id: ActionId,
    /// The id of the repeat it replaces.
    pub predecessor: ActionId,
    /// The receipt's instant.
    pub selected_at: TimePoint,
    /// The period of the repeat it replaces.
    pub old_period: i64,
    /// The period of the new waveform.
    pub new_period: i64,
    /// The boundary chosen at receipt, on the stream's clock (RM-37), or the one a repeat's gap moved it to (UR-22) once the switch settles.
    pub boundary: i64,
    /// `pending` until the record settles it: [`SwitchOutcome::label`].
    pub outcome: &'static str,
}

/// One receipt on a transmit stream's list, not yet read by the executor.
enum Arrival<P> {
    Booking(P),
    Halt(CancelReason, Option<i64>),
}

/// What the executor reads next from a [`TxList`].
pub enum Read<P> {
    /// An accepted booking: the executor holds it in [`TxList::held`], or refuses it.
    Booking(P),
    /// A `Stop`, `Provider::stop` or a loss: `cancelled` is what `held` held when the halt was read, taken whole.
    Halt {
        /// Why the bookings are cancelled.
        reason: CancelReason,
        /// The bookings read before the halt and not yet taken, by first sample.
        cancelled: BTreeMap<i64, P>,
        /// The bound the receipt carries (a Replay Stop's `max(s, at) + W`), as the receipt wrote it: a later receipt never changes it.
        bound: Option<i64>,
    },
}

/// The accepted bookings and halts of one transmit stream in receipt order (RM-15, RM-16), beside
/// [`Bookings`] and under the same lock. Receipt appends in the critical section that decides; the
/// executor reads one entry at a time, so a halt cancels exactly the bookings read before it and a booking
/// received after it survives.
pub struct TxList<P> {
    unread: VecDeque<Arrival<P>>,
    /// Bookings the executor has read and not yet taken, by first sample. Only the executor writes it.
    pub held: BTreeMap<i64, P>,
}

// By hand: a derive would require `P: Default`.
impl<P> Default for TxList<P> {
    fn default() -> Self {
        TxList { unread: VecDeque::new(), held: BTreeMap::new() }
    }
}

impl<P> TxList<P> {
    /// Receipt: an accepted booking, in the critical section that accepted it.
    pub fn book(&mut self, booking: P) {
        self.unread.push_back(Arrival::Booking(booking));
    }

    /// Receipt: a halt, in the critical section that decided it. It releases nothing ([`TxList::halt_bounded`]).
    pub fn halt(&mut self, reason: CancelReason) {
        self.unread.push_back(Arrival::Halt(reason, None));
    }

    /// Receipt: a halt that carries the bound its own decision wrote. The bookings no executor has read yet are cancelled by this halt whatever happens, so each is offered to `release`
    /// (RM-41, UR-26): what it gives up is returned, for the caller to drop after it leaves the lock. The walk goes back to the previous halt and no further: a booking before it was offered
    /// by that halt, so the work of a halt is the bookings received since the one before it.
    pub fn halt_bounded<R>(&mut self, reason: CancelReason, bound: Option<i64>, mut release: impl FnMut(&mut P) -> Option<R>) -> Vec<R> {
        let mut released = Vec::new();
        for arrival in self.unread.iter_mut().rev() {
            match arrival {
                Arrival::Halt(..) => break,
                Arrival::Booking(booking) => released.extend(release(booking)),
            }
        }
        self.unread.push_back(Arrival::Halt(reason, bound));
        released
    }

    /// The executor: the oldest receipt it has not read.
    pub fn read(&mut self) -> Option<Read<P>> {
        Some(match self.unread.pop_front()? {
            Arrival::Booking(booking) => Read::Booking(booking),
            Arrival::Halt(reason, bound) => Read::Halt { reason, cancelled: std::mem::take(&mut self.held), bound },
        })
    }

    /// The bookings no executor has read yet, oldest first (a test reads what a halt released).
    #[doc(hidden)]
    pub fn unread_bookings(&self) -> Vec<&P> {
        self.unread.iter().filter_map(|arrival| if let Arrival::Booking(booking) = arrival { Some(booking) } else { None }).collect()
    }

    /// Whether a halt waits to be read.
    pub fn halted(&self) -> bool {
        self.unread.iter().any(|arrival| matches!(arrival, Arrival::Halt(..)))
    }

    /// Whether a receipt waits to be read.
    pub fn unread(&self) -> bool {
        !self.unread.is_empty()
    }
}

/// The repeat a switch replaces: the Action that booked it, the sample its waveform repeats from, its period, and whether it has
/// started ([`Started`]) (RM-37, UR-38).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Playing {
    /// The Action that booked the repeat.
    pub id: ActionId,
    /// The sample its waveform repeats from.
    pub origin: i64,
    /// Its period in samples.
    pub period: i64,
    /// It has started on the device: a switch on it is accepted.
    pub started: bool,
}

/// The booking the executor is transmitting (UR-21, UR-22, MR-15): the booking, the first sample it has not yet issued, and whether its
/// first send is still to come.
pub struct Open<P> {
    /// The booking.
    pub booking: P,
    /// The first sample not yet issued.
    pub next: i64,
    /// No send of the booking has completed.
    pub first: bool,
    /// The booking waits to resume after its device burst was dropped (UR-22); `next` is then the resume point.
    pub paused: Option<Paused>,
}

/// A repeat that waits to resume (UR-22): the first sample the device has nothing past, the plan the drop announced and the lattice it resumes on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Paused {
    /// The handed cursor `H`: the first sample the device has nothing past, which an end of the repeat cuts at.
    pub handed: i64,
    /// The sample the repeat was to resume at: the plan the drop's event announced. The part's start differing from it (a missed resume point) is told
    /// once, when the part is sent (UR-22).
    pub planned: i64,
    /// The lattice `(origin, period)` the resume point, a missed one and a switch's boundary the gap passed are taken on: the replaced repeat's.
    pub lattice: (i64, i64),
}

impl<P> Open<P> {
    /// A booking open at `next`.
    pub fn new(booking: P, next: i64, first: bool) -> Open<P> {
        Open { booking, next, first, paused: None }
    }
}

/// The identity of one operation issued on a [`TxBook`]; its completion names it. No two issues of one book share an id.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct OpId(u64);

/// The one operation in flight on a transmit stream: a device call the executor makes with no lock held, and then completes.
#[derive(Clone, Copy)]
enum TxOp {
    Send(TxSend),
    Configure { k: i64, len: Option<i64> },
    Reopen,
}

impl TxOp {
    fn name(self) -> &'static str {
        match self {
            TxOp::Send(_) => "Send",
            TxOp::Configure { .. } => "Configure",
            TxOp::Reopen => "Reopen",
        }
    }
}

/// A [`TxBook`]'s operation slot: the id counter and the operation in flight.
#[derive(Default)]
pub struct Ops {
    next: u64,
    inflight: Option<(OpId, TxOp)>,
}

/// One planned send of the open booking (UR-22, UR-23), from its next sample: `count` samples of the booking, `device_count` the samples the
/// device is given for them (less a held tail, plus padding), and whether it ends the booking.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TxSend {
    /// The booking's samples the send issues.
    pub count: i64,
    /// The samples handed to the device.
    pub device_count: i64,
    /// The send is the booking's last.
    pub ends: bool,
}

/// What the device did with an issued send.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// It took this many of the send's device samples (all of them, or fewer when it came up short).
    Accepted(i64),
    /// The send failed: whether the device took any of it is unknown.
    Failed,
    /// The held tail the send continues from failed or came up short, so the send itself was not made.
    TailShort,
}

impl Carried {
    /// What a send of `device_count` samples that ended with `outcome` carried of its first sample.
    pub fn of(outcome: Outcome, device_count: i64) -> Carried {
        match outcome {
            Outcome::Accepted(accepted) if accepted >= 1 || accepted == device_count => Carried::Sent,
            Outcome::Accepted(_) | Outcome::TailShort => Carried::Unissued,
            Outcome::Failed => Carried::Unknown,
        }
    }
}

/// How a transmit streamer's reopen ended (UR-22, RM-25).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reopen {
    /// The streamer was replaced. `front` is the acknowledged T3 flush's front, a closed short burst's (UR-22, UR-33).
    Reopened {
        /// The first sample a next device burst may start at, with its clock domain.
        front: Option<(ClockDomainId, i64)>,
    },
    /// The reopen failed with the device not lost and no `Provider::stop`: the stream's clock ends.
    Failed,
    /// A loss or `Provider::stop` ended the recovery.
    Interrupted {
        /// The device is lost (otherwise `Provider::stop` ended it).
        lost: bool,
    },
}

/// What the executor does after a send completed (UR-22).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Settle {
    /// The send went out whole.
    Sent,
    /// The booking is abandoned at `cursor`, the first sample the device has nothing past.
    Abandon {
        /// The abandon's cursor.
        cursor: i64,
    },
}

/// A Stop's reach on the record (RM-16): the root tick bound of the value rule, and the Stop region's first and end samples (none when
/// the stream's clock cannot place the first sample).
pub type StopReach = (i64, Option<(i64, i64)>);

/// Test-only (#147): the accepted regions `(start, front)` and the Stop's region, as [`Record::view`] returns them.
#[doc(hidden)]
pub type Regions = (Vec<(i64, i64)>, Option<(i64, i64)>);

/// Test-only (#146 B0): one chain as [`View`] shows it: `(start, end, joined, front, join)`; a repeat ends at `i64::MAX`.
#[doc(hidden)]
pub type ChainView = (i64, i64, Vec<i64>, i64, bool);

/// Test-only (#146 B0): a switch as [`View`] shows it: `(id, boundary, carried, halted as (at, stop, played))`.
#[doc(hidden)]
pub type SwitchView = (ActionId, i64, Carried, Option<(i64, i64, i64)>);

/// Test-only (#146 B0): the whole structure a record keeps, in the order it keeps it ([`Record::full_view`]). Compared exactly, so an index that loses arrival order is seen.
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub gap: Option<i64>,
    pub until: Option<Until>,
    pub bound: Option<u64>,
    /// The chains in arrival order.
    pub chains: Vec<ChainView>,
    /// The ended regions `(start, front, floor)` in the order the record keeps them.
    pub ended: Vec<(i64, i64, i64)>,
    pub region: Option<(i64, i64)>,
    pub pending: Option<SwitchView>,
    pub early: Option<SwitchView>,
    pub settled: Vec<Settled>,
    /// The ledger's pieces `(start, end, w)` by start.
    pub pieces: Vec<(i64, i64, u64)>,
    pub total: u128,
}

/// The device burst the executor has open on a transmit stream (UR-22, UR-23). `T` is the payload of its held tail, which only a Provider that
/// drives the device (the UHD Module) holds.
#[derive(Clone, Copy, Debug)]
// Keep the fixed-capacity tail inline; boxing it would allocate on the TX path.
#[allow(clippy::large_enum_variant)]
pub enum DeviceBurst<T> {
    /// No device burst is open.
    Closed,
    /// One is open.
    Open {
        /// The root tick of the device burst's first sample, its start-of-burst send's instant.
        first: i64,
        /// The first sample the device has nothing past.
        next: i64,
        /// The held last sample: a continuation sends it first.
        tail: Option<T>,
    },
}

/// Whether an uncertain end-of-burst close waits for the executor's reopen and flush (UR-22).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Recovery {
    /// Nothing waits.
    #[default]
    Clean,
    /// The streamer is to be replaced before anything else is sent.
    ReopenNeeded,
}

/// What a send that went out whole does to the device burst (UR-22), planned with the send and applied by [`TxBook::complete`]: it ends the device
/// burst, starts one or continues the open one, holds its tail, and an ending one moves the front.
#[derive(Clone, Copy, Debug)]
pub struct DeviceSend<T> {
    /// The send starts the device burst.
    pub sob: bool,
    /// The send ends the device burst.
    pub eob: bool,
    /// The root tick of the send's first sample: the device burst's, when the send starts it.
    pub first: i64,
    /// The first sample the device has nothing past once the send is whole.
    pub next: i64,
    /// The held last sample the next send continues from.
    pub tail: Option<T>,
    /// An ending send's front.
    pub front: Option<(ClockDomainId, i64)>,
}

/// What becomes of the device burst when the executor ends the open booking ([`TxBook::end_open`]) (UR-22, UR-23).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeviceEnd {
    /// The device burst stays as it is.
    Keep,
    /// A held booking continues the device burst at `next`: its held tail stays.
    Continue {
        /// The held booking's first sample.
        next: i64,
    },
    /// The device burst ends and nothing was sent to end it.
    Closed,
    /// The device burst ends with a two-sample close the device took whole: the next device burst may start at `front`.
    Sent {
        /// The close's clock domain.
        domain: ClockDomainId,
        /// The first sample a next device burst may start at.
        front: i64,
    },
    /// The device burst ends with a close the device did not take whole: the streamer is to be reopened.
    Uncertain,
    /// The device is lost.
    Lost,
}

/// What the executor knows of the device (note 49 E3b): its open device burst, the first sample the next device burst may start at (the actual
/// safe front) and its recovery. Only the executor writes it, through the transitions below; a receipt is judged by the record and never reads it.
#[derive(Clone, Copy, Debug)]
pub struct DeviceChain<T> {
    burst: DeviceBurst<T>,
    front: Option<(ClockDomainId, i64)>,
    recovery: Recovery,
}

impl<T> Default for DeviceChain<T> {
    fn default() -> Self {
        DeviceChain { burst: DeviceBurst::Closed, front: None, recovery: Recovery::Clean }
    }
}

impl<T> DeviceChain<T> {
    /// The first sample the open device burst has nothing past.
    pub fn next(&self) -> Option<i64> {
        match self.burst {
            DeviceBurst::Closed => None,
            DeviceBurst::Open { next, .. } => Some(next),
        }
    }

    /// The open device burst's root tick of its first sample.
    pub fn first(&self) -> Option<i64> {
        match self.burst {
            DeviceBurst::Closed => None,
            DeviceBurst::Open { first, .. } => Some(first),
        }
    }

    /// Whether the open device burst has nothing past `sample`.
    pub fn continues_at(&self, sample: i64) -> bool {
        self.next() == Some(sample)
    }

    /// Whether a device burst is open.
    pub fn burst_is_open(&self) -> bool {
        matches!(self.burst, DeviceBurst::Open { .. })
    }

    /// Whether an underflow report reaches the open device burst: one is open, and `tick` is none or not before the burst's first sample
    /// (an earlier tick is the device burst before's, #93).
    pub fn underflowed(&self, tick: Option<i64>) -> bool {
        match self.burst {
            DeviceBurst::Closed => false,
            DeviceBurst::Open { first, .. } => tick.is_none_or(|tick| tick >= first),
        }
    }

    /// The first sample a next device burst may start at, with its clock domain.
    pub fn front(&self) -> Option<(ClockDomainId, i64)> {
        self.front
    }

    /// The recovery state.
    pub fn recovery(&self) -> Recovery {
        self.recovery
    }

    /// Whether the streamer is to be reopened before anything else is sent.
    pub fn needs_reopen(&self) -> bool {
        self.recovery == Recovery::ReopenNeeded
    }

    /// A send starts a device burst that stays open. Panics while one is open.
    pub fn open_device_burst(&mut self, first: i64, next: i64, tail: Option<T>) {
        assert!(matches!(self.burst, DeviceBurst::Closed));
        self.burst = DeviceBurst::Open { first, next, tail };
    }

    /// A send continues the open device burst. Panics when none is open.
    pub fn continue_device_burst(&mut self, next: i64, tail: Option<T>) {
        let DeviceBurst::Open { first, .. } = self.burst else { panic!("a device burst is open") };
        self.burst = DeviceBurst::Open { first, next, tail };
    }

    /// The device burst ends.
    pub fn close_device_burst(&mut self) {
        self.burst = DeviceBurst::Closed;
    }

    /// The front moves up to `sample` within `domain`; a front of another domain is replaced.
    pub fn advance_front(&mut self, domain: ClockDomainId, sample: i64) {
        let sample = self.front.filter(|(old_domain, _)| *old_domain == domain).map_or(sample, |(_, old)| old.max(sample));
        self.front = Some((domain, sample));
    }

    /// A send that went out whole.
    pub fn send(&mut self, send: DeviceSend<T>) {
        if send.eob {
            self.close_device_burst();
        } else if send.sob {
            self.open_device_burst(send.first, send.next, send.tail);
        } else {
            self.continue_device_burst(send.next, send.tail);
        }
        if let Some((domain, front)) = send.front {
            self.advance_front(domain, front);
        }
    }

    /// The executor ends the open booking with `end`.
    pub fn end(&mut self, end: DeviceEnd)
    where
        T: Copy,
    {
        match end {
            DeviceEnd::Keep => {}
            DeviceEnd::Continue { next } => self.continue_device_burst(next, self.tail()),
            DeviceEnd::Closed => self.close_device_burst(),
            DeviceEnd::Sent { domain, front } => {
                self.close_device_burst();
                self.advance_front(domain, front);
            }
            DeviceEnd::Uncertain => {
                self.close_device_burst();
                self.mark_reopen_needed();
            }
            DeviceEnd::Lost => self.lose(),
        }
    }

    /// An uncertain end-of-burst close waits for a reopen.
    pub fn mark_reopen_needed(&mut self) {
        self.recovery = Recovery::ReopenNeeded;
    }

    /// The reopen replaced the streamer; the device burst stays as it was.
    pub fn reopen_succeeded(&mut self) {
        self.recovery = Recovery::Clean;
    }

    /// The reopen failed: the stream's clock ends and the device burst with it.
    pub fn reopen_failed(&mut self) {
        self.burst = DeviceBurst::Closed;
        self.recovery = Recovery::Clean;
    }

    /// `Provider::stop` ends pending reopen work.
    pub fn provider_stop(&mut self) {
        self.recovery = Recovery::Clean;
    }

    /// The device is lost: nothing is open and nothing waits.
    pub fn lose(&mut self) {
        self.burst = DeviceBurst::Closed;
        self.recovery = Recovery::Clean;
    }
}

impl<T: Copy> DeviceChain<T> {
    /// The held tail of the open device burst.
    pub fn tail(&self) -> Option<T> {
        match self.burst {
            DeviceBurst::Closed => None,
            DeviceBurst::Open { tail, .. } => tail,
        }
    }
}

/// One transmit stream's book: the record that judges receipts, the receipt list the executor reads, and the repeat a switch replaces
/// (`playing`), under one lock. A Provider's write to any of the three goes through a transition here; receipt-side reads and the
/// judging calls reach `record` directly until the later steps of note 49 stage E2a move them in.
pub struct TxBook<P, T = ()> {
    /// The bookings and Stops (RM-15, RM-16, RM-21).
    pub record: Bookings,
    /// The receipts, in receipt order.
    pub list: TxList<P>,
    /// RM-37: the repeat booked last, or the switch accepted last.
    pub playing: Option<Playing>,
    /// The booking the executor is transmitting. The executor writes it only through `take`, `untake`, `issue`, `complete` and `end_open`.
    pub open: Option<Open<P>>,
    /// The one operation in flight (a send of the open booking, a configure of a held one, or a reopen), issued and completed by id.
    pub ops: Ops,
    /// When the Provider's repeats count as started (UR-38).
    pub started_rule: Started,
    /// The Provider's own bound, in root ticks, on when the device finishes all it was handed (UR-22): kept by [`TxBook::note_sent`], it outlives the
    /// executor that wrote it.
    pub busy: i64,
    /// The device burst the executor has open, its safe front and its recovery. The executor writes it only with the operation that changes it,
    /// in that operation's own section: [`TxBook::complete`] (a whole send), [`TxBook::end_open`] (an end, a close's result) and
    /// [`TxBook::complete_reopen`]; the few writes with no booking operation (a loss, `Provider::stop`) go through [`DeviceChain`]'s transitions.
    /// The MockRadio, whose device check is its own model (MR-24), never writes it.
    pub device: DeviceChain<T>,
}

impl<P: Booked, T: Copy> TxBook<P, T> {
    /// An empty book of a Provider whose repeats start by `started_rule`.
    pub fn new(started_rule: Started) -> TxBook<P, T> {
        TxBook { record: Bookings::unarmed(), list: TxList::default(), playing: None, open: None, ops: Ops::default(), started_rule, busy: 0, device: DeviceChain::default() }
    }

    /// UR-22: the device took a send whole. `busy` moves to the later of its old value, `returned` (the instant the send returned) and `first` (the
    /// send's first sample; none for an untimed one), plus the send's `ticks`.
    pub fn note_sent(&mut self, returned: i64, first: Option<i64>, ticks: i64) {
        self.busy = self.busy.max(returned).max(first.unwrap_or(i64::MIN)).saturating_add(ticks);
    }

    /// The first sample the device has nothing past: the open booking's next sample (a paused one's handed cursor, not its resume point), or the
    /// open device burst's.
    pub fn cursor(&self) -> Option<i64> {
        self.open.as_ref().map(|open| open.paused.map_or(open.next, |paused| paused.handed)).or_else(|| self.device.next())
    }

    /// UR-22, UR-23: the repeat switch held at the open device burst's cursor. Between a switch's join and its open no booking is open, and this switch is
    /// the replaced repeat's successor.
    pub fn switch_at_cursor(&self) -> Option<&P> {
        self.device.next().and_then(|cursor| self.list.held.get(&cursor)).filter(|held| held.is_switch())
    }

    /// UR-22: the open repeat's device burst was dropped. `end` is what the executor's close made of the device burst; the booking stays open,
    /// paused at its handed cursor. It resumes only at [`TxBook::resume_at`].
    pub fn pause(&mut self, end: DeviceEnd, lattice: (i64, i64)) {
        assert!(self.ops.inflight.is_none(), "an open booking is paused with an operation in flight");
        self.device.end(end);
        let open = self.open.as_mut().expect("a booking is open");
        open.paused = Some(Paused { handed: open.next, planned: open.next, lattice });
    }

    /// UR-22: the paused booking resumes at the sample `at`, its next. Its first whole send there ends the pause.
    pub fn resume_at(&mut self, at: i64) {
        let open = self.open.as_mut().expect("a booking is open");
        let paused = open.paused.as_mut().expect("the booking is paused");
        paused.planned = at;
        open.next = at;
    }

    /// UR-22: the paused repeat's resume point is missed and moves to `at`, which no plan follows: the part's start is told once (`Paused::planned`).
    pub fn move_resume_point(&mut self, at: i64) {
        let open = self.open.as_mut().expect("a booking is open");
        assert!(open.paused.is_some(), "the booking is paused");
        open.next = at;
    }

    /// UR-22: a repeat switch the gap passed replaces the repeat at its resume point: its new waveform's first send is the part's, still to come.
    /// The switch's boundary moves with the resume point ([`TxBook::move_switch`]).
    /// Returns the booking it replaces, to be dropped outside any lock: its payload may be large.
    #[must_use]
    pub fn replace_paused(&mut self, booking: P) -> P {
        assert!(self.ops.inflight.is_none(), "a paused booking is replaced with an operation in flight");
        let open = self.open.as_mut().expect("a booking is open");
        let paused = open.paused.expect("the booking is paused");
        let replacement = Open { booking, next: open.next, first: true, paused: Some(paused) };
        std::mem::replace(open, replacement).booking
    }

    /// UR-22: the pending switch `id` moves to the boundary `to`, past the gap of the repeat it replaces: its new waveform's lattice starts there.
    pub fn move_switch(&mut self, id: ActionId, to: i64) {
        self.record.move_switch(id, to);
        if let Some(playing) = self.playing.as_mut().filter(|playing| playing.id == id) {
            playing.origin = to;
        }
    }

    /// The executor opens `booking` at its first sample `next`.
    pub fn take(&mut self, booking: P, next: i64) {
        debug_assert!(self.open.is_none(), "a booking is already open");
        assert!(self.ops.inflight.is_none(), "a booking is taken with an operation in flight");
        self.open = Some(Open::new(booking, next, true));
    }

    /// The executor gives an open booking with nothing sent back to the held bookings, at its first sample.
    pub fn untake(&mut self) {
        let open = self.open.take().expect("a booking is open");
        debug_assert!(open.first && self.ops.inflight.is_none(), "only a booking with nothing sent goes back");
        self.list.held.insert(open.next, open.booking);
    }

    /// The executor ends the open booking with no send outcome: the record is unchanged (RM-16: nothing handed is recalled). `end` is what
    /// becomes of the device burst, applied here with the booking's end: the executor's close has no section of its own for it.
    pub fn end_open(&mut self, end: DeviceEnd) -> Option<P> {
        assert!(self.ops.inflight.is_none(), "an open booking is ended with an operation in flight");
        self.device.end(end);
        self.open.take().map(|open| open.booking)
    }

    /// Puts `op` in flight and returns its id; one operation is in flight at a time.
    fn start(&mut self, op: TxOp) -> OpId {
        if let Some((_, flying)) = self.ops.inflight {
            panic!("an operation is in flight: a {} in flight is issued again", flying.name().to_lowercase());
        }
        let id = OpId(self.ops.next);
        self.ops.next += 1;
        self.ops.inflight = Some((id, op));
        id
    }

    /// Takes the operation `id` out of flight, asserting before it changes anything that it is the one in flight and that `pick` accepts its kind
    /// (`wanted`).
    fn finish<R>(&mut self, id: OpId, wanted: &str, pick: impl FnOnce(TxOp) -> Option<R>) -> R {
        let (flying, op) = self.ops.inflight.unwrap_or_else(|| panic!("no operation in flight: no {} in flight to complete", wanted.to_lowercase()));
        assert!(flying == id, "not the operation in flight");
        let picked = pick(op).unwrap_or_else(|| panic!("not a {wanted} in flight"));
        self.ops.inflight = None;
        picked
    }

    /// The executor issues `send` of the open booking; one operation is in flight at a time. The playing repeat's first issue starts it (UR-38);
    /// the first send of a pending switch's own booking is the one that carries the sample at its boundary (RM-37, [`Bookings::issued`]).
    pub fn issue(&mut self, send: TxSend) -> OpId {
        let booking = self.open.as_ref().expect("a booking is open").booking.id();
        let op = self.start(TxOp::Send(send));
        if let Some(playing) = self.playing.as_mut().filter(|playing| booking == Some(playing.id)) {
            playing.started = true;
        }
        if let Some(id) = booking {
            self.record.issued(id);
        }
        op
    }

    /// The device's `outcome` of the send `id`: a whole send advances the open booking (and its last ends it) and applies `device`, its effect on
    /// the device burst (none on a Provider that does not drive the chain); any other outcome abandons the booking at the cursor UR-22 gives
    /// (what the device took of a short send, all of a failed one, nothing past a failed tail) and leaves the device burst to the abandon.
    pub fn complete(&mut self, id: OpId, outcome: Outcome, device: Option<DeviceSend<T>>) -> Settle {
        let send = self.finish(id, "Send", |op| if let TxOp::Send(send) = op { Some(send) } else { None });
        if let Some(booking) = self.open.as_ref().expect("a booking is open").booking.id() {
            self.record.carried(booking, Carried::of(outcome, send.device_count));
        }
        let open = self.open.as_mut().expect("a booking is open");
        let handed = match outcome {
            Outcome::Accepted(accepted) if accepted == send.device_count => {
                open.next += send.count;
                open.first = false;
                open.paused = None;
                if send.ends {
                    self.open = None;
                }
                if let Some(send) = device {
                    self.device.send(send);
                }
                return Settle::Sent;
            }
            Outcome::Accepted(accepted) => accepted,
            Outcome::Failed => send.device_count,
            Outcome::TailShort => 0,
        };
        Settle::Abandon { cursor: open.next.saturating_add(handed) }
    }

    /// The executor starts the configure of the held booking at `k` (`len` its record length, [`Bookings::drop_piece`]); it stays held.
    /// No payload is issued until [`TxBook::complete_configure`].
    pub fn issue_configure(&mut self, k: i64, len: Option<i64>) -> OpId {
        assert!(self.list.held.contains_key(&k), "the booking to configure is held");
        self.start(TxOp::Configure { k, len })
    }

    /// The device's result of the configure `id`. A refusal (`configured` false) takes the booking out of the held ones and its region out of
    /// the record, which its value-rule end outlives (RM-15, C6), unless a halt is queued or the device is `lost`; the executor reports it.
    pub fn complete_configure(&mut self, id: OpId, configured: bool, lost: bool) -> Option<P> {
        let (k, len) = self.finish(id, "Configure", |op| if let TxOp::Configure { k, len } = op { Some((k, len)) } else { None });
        if configured {
            return None;
        }
        let held = self.list.held.remove(&k).expect("the configured booking is held");
        // A halt wins (RM-16, RM-41): with a Stop queued or the device lost (`lost`, read by the Provider in this section) the record is the halt's already, so the refusal leaves it alone. A drop
        // here would take whatever chain or piece stands at `k` now, and a booking received after the halt may own it.
        if !lost && !self.list.halted() {
            self.record.drop_piece(k, len);
        }
        Some(held)
    }

    /// The executor starts the reopen of the transmit streamer.
    pub fn issue_reopen(&mut self) -> OpId {
        self.start(TxOp::Reopen)
    }

    /// How the reopen `id` ended, and what it does to the device burst: a reopened streamer clears the recovery and moves the front to the
    /// flush's, an interrupted one clears it (a loss also ends the device burst). A failure changes the booking side too (RM-25): the open
    /// booking ends, whatever it has sent, and is returned for the executor to report; the stream's clock ends, and with it the pending
    /// switch and the device burst. The held bookings stay for the executor to take.
    pub fn complete_reopen(&mut self, id: OpId, outcome: Reopen) -> Option<P> {
        self.finish(id, "Reopen", |op| matches!(op, TxOp::Reopen).then_some(()));
        match outcome {
            Reopen::Reopened { front } => {
                if let Some((domain, front)) = front {
                    self.device.advance_front(domain, front);
                }
                self.device.reopen_succeeded();
                None
            }
            Reopen::Interrupted { lost: true } => {
                self.device.lose();
                None
            }
            Reopen::Interrupted { lost: false } => {
                self.device.provider_stop();
                None
            }
            Reopen::Failed => {
                let open = self.open.take().map(|open| open.booking);
                self.record.cancel_switch();
                self.device.reopen_failed();
                open
            }
        }
    }

    /// The executor reads the list's oldest receipt: a halt cancels what [`TxBook::cancel_all`] takes.
    pub fn read(&mut self) -> Option<Read<P>> {
        Some(match self.list.read()? {
            Read::Halt { reason, mut cancelled, bound } => {
                cancelled.append(&mut self.cancel_all());
                Read::Halt { reason, cancelled, bound }
            }
            booking => booking,
        })
    }

    /// RM-16 (#85): what a halt cancels: the held bookings, and the open one when it has issued nothing (`first`); one that has keeps
    /// what it handed, which nothing recalls.
    pub fn cancel_all(&mut self) -> BTreeMap<i64, P> {
        debug_assert!(self.ops.inflight.is_none(), "a halt is read with no operation in flight");
        let mut cancelled = std::mem::take(&mut self.list.held);
        if let Some(open) = self.open.take_if(|open| open.first) {
            cancelled.insert(open.next, open.booking);
        }
        cancelled
    }

    /// Receipt: an accepted booking enters the record (`end` is its exclusive end in root ticks, `None` for a repeat) and the list.
    pub fn book(&mut self, booking: P, end: Option<i64>) {
        self.record.book(end);
        self.list.book(booking);
    }

    /// Receipt: a `repeat` booking `id` at `origin` with `period` becomes the playing repeat, started by the Provider's rule.
    pub fn play(&mut self, repeat: bool, id: ActionId, origin: i64, period: i64) {
        if repeat {
            self.playing = Some(Playing { id, origin, period, started: self.started_rule == Started::AtAcceptance });
        }
    }

    /// RM-37: the boundary a switch received now takes: the first sample of the playing repeat's grid at or after both its `at_k` and
    /// `bound_k`, the receipt plus the in-flight window and the device lead. Refused when no repeat plays, or when the boundary does not
    /// fit the clock ([`SwitchRefusal::TimeOverflow`]).
    pub fn switch_boundary(&self, at_k: i64, bound_k: i64) -> Result<i64, SwitchRefusal> {
        let playing = self.playing.ok_or(SwitchRefusal::NoPlayingRepeat)?;
        repeat_boundary(playing.origin, playing.period, bound_k.max(at_k)).ok_or(SwitchRefusal::TimeOverflow)
    }

    /// RM-37, UR-38: receipt of the switch `id` to a waveform of `period` samples, at `at_k` (`untimed`: the Kernel's instant), received at
    /// the sample `now_k` with the bound `bound_k` ([`TxBook::switch_boundary`]). Accepted, it is taken at its boundary: pending in the
    /// record until device time reaches it, and the playing repeat from now on. Refused (nothing changes) when no repeat plays, a switch
    /// is pending, the repeat it replaces has not started, or its boundary does not fit the clock. A timed switch the bound pushed past the boundary of `at_k` alone records
    /// `at_k` as its requested target (#86).
    pub fn receive_switch(&mut self, id: ActionId, period: i64, at_k: i64, bound_k: i64, untimed: bool, now_k: i64) -> Result<SwitchAccepted, SwitchRefusal> {
        let playing = self.playing.ok_or(SwitchRefusal::NoPlayingRepeat)?;
        let boundary = self.switch_boundary(at_k, bound_k)?;
        let carried = if self.started_rule == Started::AtAcceptance { Carried::Sent } else { Carried::Unissued };
        self.record.switch(id, boundary, now_k, playing.started, carried)?;
        self.play(true, id, boundary, period);
        let requested_target = (!untimed && Some(boundary) != repeat_boundary(playing.origin, playing.period, at_k)).then_some(at_k);
        Ok(SwitchAccepted { boundary, requested_target })
    }

    /// RM-16: a Stop's reach on the record.
    pub fn stop(&mut self, reach: StopReach) {
        self.stop_played(reach, i64::MAX);
    }

    /// RM-16, RM-37: a halt's reach on the record, `played` the first sample the device did not play: `i64::MAX` for a Stop, which leaves
    /// what was handed, the loss sample for a loss, the Mock's payload cut for its Stop ([`Bookings::halt_played`]).
    pub fn stop_played(&mut self, (bound, region): StopReach, played: i64) {
        self.record.stop(bound);
        if let Some((at, stop)) = region {
            self.record.halt_played(at, stop, played);
        }
    }

    /// UR-22, RM-37: the owner abandons the open booking `id` at the handed cursor `cursor_k`, device time being the sample `now_k`
    /// ([`Bookings::abandon`], `bound` the root tick of `cursor_k + STOP_FRONT`). A `repeat` reaches the record through [`Bookings::abandon`]; a finite booking
    /// keeps its whole region and ends its chain's join there ([`Bookings::end_finite`] at `finite_end`, the end of the abandoned booking; RM-41's piece of it ends at the close front of `cursor_k`, since nothing past it is sent), unless a halt waits in
    /// the list: a Stop or `Provider::stop` the record already holds ended every chain it had (RM-16), and so did a device's loss (published before the
    /// Provider can abandon), so the abandon finds no chain to end then. The playing repeat
    /// stops being one only when it is the abandoned booking or a switch the abandon settled; each switch it cancelled goes through
    /// [`TxBook::cancel_switch`]. Returns the switches whose payload was removed, each of which the Provider reports.
    /// The bookings removed come with them, to be dropped outside any lock.
    pub fn abandon(&mut self, repeat: bool, id: Option<ActionId>, cursor_k: i64, now_k: i64, bound: i64, finite_end: Option<i64>) -> (Vec<ActionId>, Vec<P>) {
        if !repeat {
            if let Some(e) = finite_end.filter(|_| !self.list.halted()) {
                self.record.end_finite(e);
                self.record.clip_piece(e, close_front(cursor_k, CLOSE_SAMPLES, CLOSE_GAP));
            }
            return (Vec::new(), Vec::new());
        }
        let settled = self.record.abandon(cursor_k, now_k, bound);
        let waiting = self.record.pending_switch();
        if self.playing.is_some_and(|playing| Some(playing.id) == id || settled.iter().any(|s| s.id == playing.id) || waiting == Some(playing.id)) {
            self.playing = None;
        }
        let mut removed = Vec::new();
        let cancelled = settled.iter().filter(|s| s.outcome == SwitchOutcome::Cancelled && self.cancel_switch(s.id, &mut removed)).map(|s| s.id).collect();
        (cancelled, removed)
    }

    /// RM-37, UR-22 (A1): the book's side of the cancellation of the switch `id`, which the record has settled cancelled
    /// ([`Bookings::abandon`]): it stops being the playing repeat, and its payload leaves the held bookings and the unread receipts, so its
    /// new waveform is never sent. [`TxBook::abandon`] finds the switch in the record's settled switches, which the Provider drains (`take_settled`)
    /// at each transmit turn and when it writes its sections. Returns whether a payload was removed, which the Provider reports with one note.
    /// What is removed goes to `removed`, to be dropped outside any lock.
    pub fn cancel_switch(&mut self, id: ActionId, removed: &mut Vec<P>) -> bool {
        if self.playing.is_some_and(|playing| playing.id == id) {
            self.playing = None;
        }
        let ours = |booking: &P| booking.is_switch() && booking.id() == Some(id);
        // A switch the gap of a repeat made the open booking, with none of it sent (UR-22), is cancelled with it: the owner's abandon ends the open booking.
        let open = self.open.as_ref().is_some_and(|open| open.first && open.paused.is_some() && ours(&open.booking));
        let before = removed.len();
        let held: Vec<i64> = self.list.held.iter().filter(|(_, booking)| ours(booking)).map(|(k, _)| *k).collect();
        removed.extend(held.iter().filter_map(|k| self.list.held.remove(k)));
        for arrival in std::mem::take(&mut self.list.unread) {
            match arrival {
                Arrival::Booking(booking) if ours(&booking) => removed.push(booking),
                other => self.list.unread.push_back(other),
            }
        }
        open || removed.len() > before
    }

    /// RM-37: the record applies a pending switch once device time `now_k` reaches its boundary.
    pub fn advance(&mut self, now_k: i64) {
        self.record.advance(now_k);
    }

    /// RM-15 (C6): a booking refused at its dispatch or configure leaves the overlap rule.
    pub fn drop_piece(&mut self, start: i64, len: Option<i64>) {
        self.record.drop_piece(start, len);
    }

    /// UR-23: the owner's close at sample `e`. `None` while a booking can still join; otherwise the closed chain's front.
    pub fn close_unjoined(&mut self, e: i64, now: i64, join_by: impl Fn(i64) -> i64) -> Option<Option<i64>> {
        (!self.record.continuation_open(e, now, join_by)).then(|| self.record.close(e))
    }

    /// RM-14: an untimed head, booked by `id`, moves at dispatch to the first free sample at or after `from`; the playing repeat's grid
    /// moves with it (#88). `generated` is the booking's sample weight when it is a generated one (RM-41): a piece a prune retired is charged again at the new start.
    /// `fits(start, len)` gates the moved end against the transmit clock (UR-21); any refusal drops the piece and its region leaves the overlap rule.
    pub fn move_untimed(
        &mut self,
        id: Option<ActionId>,
        old: i64,
        from: i64,
        len: Option<i64>,
        generated: Option<u64>,
        fits: impl Fn(i64, Option<i64>) -> Result<(), i128>,
    ) -> Result<i64, MoveRefusal> {
        let moved = self.record.move_untimed(old, from, len, fits);
        match moved {
            Ok(start) => {
                self.record.restore_piece(start, len, generated);
                self.moved(id, start);
            }
            Err(_) => self.record.drop_piece(old, len),
        }
        moved
    }

    /// RM-14: a SendAsap head, booked by `id`, moves at dispatch to `new`, and the playing repeat's grid with it (#88); a refused move
    /// drops the piece and its region leaves the overlap rule. `generated` as in [`TxBook::move_untimed`]; `fits` as there.
    pub fn move_start(&mut self, id: Option<ActionId>, old: i64, new: i64, len: Option<i64>, generated: Option<u64>, fits: impl Fn(i64, Option<i64>) -> Result<(), i128>) -> Result<(), MoveRefusal> {
        let moved = self.record.move_start(old, new, len, fits);
        match moved {
            Ok(()) => {
                self.record.restore_piece(new, len, generated);
                self.moved(id, new);
            }
            Err(_) => self.record.drop_piece(old, len),
        }
        moved
    }

    /// #88: a repeat moved at dispatch repeats from its new start, so a later switch takes its boundary on that grid.
    fn moved(&mut self, id: Option<ActionId>, start: i64) {
        if let Some(playing) = self.playing.as_mut().filter(|playing| id == Some(playing.id)) {
            playing.origin = start;
        }
    }
}

/// The transmit bookings of one stream (RM-15, RM-16, RM-21), written once here; each Provider
/// keeps one per transmit stream. Two representations of the same accepted bookings: `until`
/// is the value rule in root ticks (today's `Busy`, unchanged), and the chains, the ended regions and the stop
/// region are the overlap rule in sample indices.
///
/// A halt ends the chains it keeps (#147): each leaves `chains` and becomes an [`Ended`] region, so the structure transitions (a join, a drop, a move, an abandon, a switch) read
/// `chains` only and cannot raise what a halt left, and the region readers read chains and ended regions (and the Stop's region by its own two readers).
///
/// `join_by` (every function that takes one) is non-decreasing in the sample, as both Providers' forms are; the record reads it at single samples only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The samples a closed short head's front keeps past its padded end ([`closed_short_gap`]); none until the stream's clock is known
    /// ([`Bookings::arm`]): an unarmed record refuses a finite short head rather than book it with no guard.
    gap: Option<i64>,
    until: Option<Until>,
    /// The chains and the ended regions, by start (#146): one index answers every question the record asks of them.
    idx: Index,
    region: Option<(i64, i64)>,
    /// RM-41: the bound on [`Bookings::held_bytes`] a generated finite booking is refused at; none until the Provider sets it ([`Bookings::limit`]).
    bound: Option<u64>,
    /// RM-41's ledger: the generated finite bookings that still have a chargeable sample, by start. It never reads a chain: a booking adds its piece, a halt, an abandon, a drop, a
    /// refused or moved booking and a prune change it by starts and ends alone.
    pieces: BTreeMap<i64, Piece>,
    /// The sum of every kept piece's [`Piece::full`]: what [`Bookings::held_bytes`] starts from, so a receipt reads only the pieces that have started.
    total: u128,
    pending: Option<Switch>,
    /// The switch [`Bookings::settle_unresolved`] applied that a Stop was holding: a later loss before its boundary revisits it ([`Bookings::halt_at`]).
    early: Option<Switch>,
    settled: Vec<Settled>,
}

impl Record {
    /// A record whose stream's rate is not known yet: it refuses a short head until [`Bookings::arm`]. The value for a stream that books nothing.
    pub fn unarmed() -> Record {
        Record { gap: None, until: None, idx: Index::new(), region: None, bound: None, pieces: BTreeMap::new(), total: 0, pending: None, early: None, settled: Vec::new() }
    }

    /// Test-only: the index's priority stream starts from `seed`, so a test's visit counts repeat (the record must be empty).
    #[cfg(test)]
    #[doc(hidden)]
    pub fn reseed(&mut self, seed: u64) {
        self.idx.reseed(seed);
    }

    /// RM-41: the bound on the scheduled generated bytes ([`Bookings::held_bytes`]) at or past which a generated finite booking is refused. A record with none refuses nothing.
    pub fn limit(&mut self, bound: u64) {
        self.bound = Some(bound);
    }

    /// RM-41: the generated bytes of the accepted bookings not yet played at the receipt sample `now_k`: each piece charges its cf32 bytes from the later of its start and `now_k` up
    /// to its end, plus [`BOOKING_CHARGE`] while it has such a sample. The work is the pieces that started before `now_k` (one after the receipt's [`Bookings::prune`]).
    #[doc(hidden)]
    pub fn held_bytes(&self, now_k: i64) -> u64 {
        let started = self.started(now_k).map(|piece| piece.full() - piece.charge(now_k)).sum::<u128>();
        u64::try_from(self.total.saturating_sub(started)).unwrap_or(u64::MAX)
    }

    /// The pieces the ledger still keeps.
    #[doc(hidden)]
    pub fn piece_count(&self) -> usize {
        self.pieces.len()
    }

    /// The pieces [`Bookings::held_bytes`] reads one by one at `now_k`.
    #[doc(hidden)]
    pub fn partial_pieces(&self, now_k: i64) -> usize {
        self.started(now_k).count()
    }

    /// The pieces with a sample before `now_k`: the ones [`Bookings::held_bytes`] reads one by one.
    fn started(&self, now_k: i64) -> impl Iterator<Item = &Piece> {
        self.pieces.range(..now_k).map(|(_, piece)| piece)
    }

    /// A new chain, under a fresh arrival number.
    fn insert_chain(&mut self, chain: Chain) {
        let seq = self.idx.fresh_seq();
        self.idx.insert(seq, Region::Chain(chain));
    }

    fn add_piece(&mut self, piece: Piece) {
        self.total = self.total.saturating_add(piece.full());
        // Pieces are disjoint (each lies inside a chain's footprint or a Stop's region), so no start is held twice; a duplicate would leave its share in `total` for good.
        let replaced = self.pieces.insert(piece.start, piece);
        debug_assert!(replaced.is_none(), "a piece is already held at {}", piece.start);
    }

    /// RM-41: the owner abandons the finite booking that ends at `e` and sends nothing past `stop`, its close front: the piece that holds the booking's last sample ends there if it ends
    /// later. Pieces joined behind it are other bookings and stay.
    fn clip_piece(&mut self, e: i64, stop: i64) {
        if let Some(piece) = self.pieces.range(..e).next_back().map(|(_, piece)| *piece).filter(|piece| piece.start < stop && piece.end > stop) {
            self.end_piece(piece, stop);
        }
    }

    /// RM-41: a booking the owner moved at dispatch to `start`, whose piece a prune retired before the move (the move adds nothing back, and a halt never leaves a booking to move), is charged again
    /// there at its whole length: it is scheduled ahead again. A booking whose piece moved with it, an input and a repeat change nothing.
    pub fn restore_piece(&mut self, start: i64, len: Option<i64>, generated: Option<u64>) {
        if let (Some(w), Some(len), false) = (generated, len, self.pieces.contains_key(&start)) {
            self.add_piece(Piece { start, end: start + len, w });
        }
    }

    fn take_piece(&mut self, start: i64) -> Option<Piece> {
        let piece = self.pieces.remove(&start)?;
        self.total = self.total.saturating_sub(piece.full());
        Some(piece)
    }

    /// RM-41: a halt or an abandon whose first free sample is `stop` cancels the pieces that start in `[stop, until)` and ends the one that spans `stop` there. `until` is the first
    /// start of a booking the cut leaves alone (an abandon keeps the chains from `stop` on that it did not cancel); a Stop passes `i64::MAX`.
    fn cut_pieces(&mut self, stop: i64, until: i64) {
        let cancelled: Vec<i64> = self.pieces.range(stop..until).map(|(start, _)| *start).collect();
        for start in cancelled {
            self.take_piece(start);
        }
        if let Some(piece) = self.pieces.range(..stop).next_back().map(|(_, piece)| *piece).filter(|piece| piece.end > stop) {
            self.end_piece(piece, stop);
        }
    }

    /// Ends `piece` at `stop`.
    fn end_piece(&mut self, piece: Piece, stop: i64) {
        self.take_piece(piece.start);
        self.add_piece(Piece { end: stop, ..piece });
    }

    /// Sets the samples a closed short head's front keeps past its padded end, [`closed_short_gap`] of the stream's clock. The rate is fixed
    /// for a Run (RM-27), so this is called where the stream's clock is registered; a later call replaces the gap.
    pub fn arm(&mut self, gap: i64) {
        debug_assert!(gap >= CLOSE_GAP, "every Provider arms at least the close gap");
        self.gap = Some(gap);
        self.early = None;
    }

    /// A booking accepted, after any booking-time move: its exclusive end in root ticks, or `None`
    /// for a repeat. The later end counts, and an open repeat stays open.
    pub fn book(&mut self, end: Option<i64>) {
        self.until = match (self.until, end) {
            (Some(Until::Open), _) | (_, None) => Some(Until::Open),
            (Some(Until::At(old)), Some(end)) => Some(Until::At(old.max(end))),
            (None, Some(end)) => Some(Until::At(end)),
        };
    }

    /// A `Stop`, a loss or `Provider::stop` taking effect, with `bound` its [`stop_bound`] in root
    /// ticks (RM-16): the stream is busy until `bound` at the latest, and no later than a booked end
    /// already there. An idle stream stays idle.
    pub fn stop(&mut self, bound: i64) {
        self.until = match self.until {
            None => None,
            Some(Until::Open) => Some(Until::At(bound)),
            Some(Until::At(end)) => Some(Until::At(end.min(bound))),
        };
    }

    /// RM-21: a value received at `receipt` is staged only when the stream is not busy, that is
    /// when its last booked end is at or before the receipt.
    pub fn stageable(&self, receipt: i64) -> Result<(), Refusal> {
        stageable(self.until, receipt)
    }

    /// RM-21: the last booked end of the stream (the value rule), the part of the record [`Staging::set`] reads.
    pub fn until(&self) -> Option<Until> {
        self.until
    }

    /// RM-15 (the receipt rule): a booking of `len` samples at `start` (`None` for a repeat),
    /// received at root tick `now`. `join_by(e)` is the root tick by which a booking at `e` must be
    /// received to continue a chain that ends at `e`. A booking whose region meets an accepted one
    /// is refused, so the one received second loses; a contiguous booking in time joins its chain.
    /// `horizon` is [`handover_horizon`] at `now`: a booking that starts before an accepted chain
    /// the owner may already have handed is refused too. The caller has run
    /// [`Bookings::prune`] at this receipt: a switch due by `now` is applied by then, and `accept` reads only the chains and the region.
    pub fn accept(&mut self, start: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64, receipt: Receipt) -> Result<(), Overlap> {
        debug_assert!(len.is_none_or(|len| len >= 1), "a booking has at least one sample: the fold's stop and the index rest on it");
        let monotone = Monotone::new(now, &join_by);
        let join_by = |e: i64| monotone.call(e);
        let join = self.joinable(start, len, now, &join_by);
        let front = predicted_front(&PACKETS, self.gap, start, len, join.is_some()).ok_or(Overlap::Booking)?;
        let early = self.handed_early(start, now, horizon, &join_by);
        if self.meets(start, front, join) {
            return Err(Overlap::Booking);
        }
        if early {
            return Err(Overlap::Handed);
        }
        // RM-41, after RM-15's verdicts: a generated finite booking is refused when the stream already holds the bound. A repeat and an input are never counted.
        let piece = len.zip(receipt.generated).map(|(len, w)| Piece { start, end: start + len, w });
        if let (Some(bound), Some(_)) = (self.bound, piece) {
            let held = self.held_bytes(receipt.now_k);
            if held >= bound {
                return Err(Overlap::Booked { held, bound });
            }
        }
        let end = len.map_or(i64::MAX, |len| start + len);
        match join {
            Some(key) => {
                self.idx.update(key, |e| {
                    if let Region::Chain(chain) = &mut e.region {
                        chain.end = end;
                        chain.front = front;
                        chain.joined.push_back(start);
                    }
                });
            }
            None => self.insert_chain(Chain { start, end, joined: Points::new(), front, join: len.is_some_and(|len| len > PACKETS.min_open_first_send) }),
        }
        if let Some(piece) = piece {
            self.add_piece(piece);
        }
        Ok(())
    }

    /// RM-16 (the owner's close, UR-23): whether a booking can still continue the chain at sample `e`, read at root tick `now`:
    /// a piece joined at `e` is accepted and not yet sent (the head's own start counts while no piece is joined), or a chain with
    /// `join` ends at `e` and `now` is at or before `join_by(e)`. By I1 the chain that holds `e` as a point or ends at it is the one just below it.
    pub fn continuation_open(&self, e: i64, now: i64, join_by: impl Fn(i64) -> i64) -> bool {
        let monotone = Monotone::new(now, &join_by);
        let join_by = |e: i64| monotone.call(e);
        let head = matches!(self.idx.get(e).map(|x| &x.region), Some(Region::Chain(c)) if c.join && c.joined.is_empty());
        head || matches!(self.idx.pred(e).map(|x| &x.region), Some(Region::Chain(c)) if c.join && (c.joined.contains(e) || (c.end == e && now <= join_by(e))))
    }

    /// RM-15, UR-22: the owner abandons the finite booking that ends at `e`. The chain that holds its last sample `e - 1` takes no join from now on and keeps
    /// the abandoned piece's footprint (KL-39); the pieces joined behind it, accepted before the abandon was known, are a chain of their own from `e`, by the
    /// rule for a head that leaves ([`Chain::left_without_head`]). The chain is found by the samples it holds below its front, not by a join point (a receipt's
    /// [`Bookings::prune`] drops those) or its end: by I1 it is the chain just below `e`. A repeat is never split, and a booking a halt reached is an ended region, which has no chain to end: no such chain, and the
    /// record is unchanged.
    pub fn end_finite(&mut self, e: i64) {
        let gap = self.gap;
        let Some(key) = self.idx.pred(e).filter(|x| matches!(&x.region, Region::Chain(c) if e <= c.end && c.end < i64::MAX)).map(|x| x.region.start()) else { return };
        let mut rest = None;
        self.idx.update(key, |entry| {
            let Region::Chain(c) = &mut entry.region else { return };
            debug_assert!(e < c.front, "a chain's front is past the end of every booking it holds");
            let joinable = std::mem::replace(&mut c.join, false);
            if c.end == e {
                return;
            }
            // The points below `e` stay with the chain, the ones behind it go to `rest`: the front part is the one that moves, popped from the deque's front, so a cascade of abandons down a long chain
            // moves each point once and never the long rest. That holds for abandons at rising `e`, which is how the Providers abandon; at falling `e` (wild sequences only) the same front part moves again, O(P) per call.
            let mut kept = Points::new();
            c.joined.move_below(e, &mut kept);
            if c.joined.first() == Some(e) {
                c.joined.pop_front();
            }
            let behind = std::mem::replace(&mut c.joined, kept);
            let abandoned = c.last();
            let mut tail = Chain { start: e, end: c.end, joined: behind, front: c.front, join: joinable };
            c.end = e;
            c.front = predicted_front(&PACKETS, gap, abandoned, Some(e - abandoned), abandoned != c.start).unwrap_or(c.front);
            tail.left_without_head(gap);
            rest = Some(tail);
        });
        if let Some(rest) = rest {
            self.insert_chain(rest);
        }
    }

    /// RM-16 (the owner's close at `e`): the chain that ends at `e` with `join` no longer takes a booking, so one received later is refused by [`Bookings::accept`]. Returns its front.
    pub fn close(&mut self, e: i64) -> Option<i64> {
        let key = self.idx.pred(e).filter(|x| matches!(&x.region, Region::Chain(c) if c.join && c.end == e)).map(|x| x.region.start())?;
        self.idx.update(key, |entry| {
            let Region::Chain(chain) = &mut entry.region else { unreachable!() };
            chain.join = false;
            chain.front
        })
    }

    /// RM-15, RM-16: the first sample at or after `k` that no accepted region holds, except a join
    /// point: a booking at the end of a chain with `join` may continue it if received at `now`,
    /// that is `now <= join_by(k)`. Only a booking with a length (`joins`) can continue a chain.
    /// A sample before a chain the owner may already have handed (see [`Bookings::accept`]) is not
    /// free either, so the scan moves past that chain. `None` when an open repeat holds every sample from there on.
    pub fn first_free(&self, k: i64, joins: bool, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64) -> Option<i64> {
        let monotone = Monotone::new(now, &join_by);
        let join_by = |e: i64| monotone.call(e);
        self.idx.first_free(k, &Query { stop: self.region, joins, now, join_by: &join_by, horizon, gap: self.gap })
    }

    /// RM-15 (note 47 stage 5, §2): the first sample at or after `from` at which a booking of `len` fits: [`Bookings::first_free`], then
    /// its full front tested against the accepted regions (a joined end excepted), jumping past each region the front meets, until none
    /// is met. The one placement rule. `None` only when an open repeat holds the rest of the stream or the front does not fit the clock.
    pub fn place(&self, from: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64) -> Option<i64> {
        self.place_fits(from, len, now, join_by, horizon, &|_, _| Ok(())).ok()
    }

    /// [`Bookings::place`] with the transmit clock's fit gate (RM-14, UR-21): `fits(start, len)` is
    /// asked on `from` before the walk and on each candidate before its front is computed; `Err(tick)`
    /// is the clock-range refusal naming the moved end's root tick.
    fn place_fits(&self, from: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64, fits: &dyn Fn(i64, Option<i64>) -> Result<(), i128>) -> Result<i64, MoveRefusal> {
        let monotone = Monotone::new(now, &join_by);
        let join_by = |e: i64| monotone.call(e);
        self.idx.place(from, len, &Query { stop: self.region, joins: len.is_some(), now, join_by: &join_by, horizon, gap: self.gap }, fits)
    }

    /// RM-15 (note 47 stage 5, §2): where an untimed booking received at `now` starts: from `max(at, ordinary)`, where `at` is the
    /// Kernel's instant and `ordinary` the earliest sample the device can take at receipt, placed by [`Bookings::place`]. The one
    /// untimed decision for both Providers, which book it with [`Bookings::accept`] after their own checks; the late policy is not
    /// consulted. `None` only when an open repeat holds the rest of the stream or the front does not fit the clock.
    pub fn place_untimed(&self, at: i64, ordinary: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64) -> Option<i64> {
        self.place(at.max(ordinary), len, now, join_by, horizon)
    }

    /// RM-16 (F36, note 47 stage 5, §2): a timed booking at `at` whose region meets only the Stop region moves to the first sample
    /// [`Bookings::place`] finds past it. One that meets an accepted chain stays at `at`, so [`Bookings::accept`] refuses it. `Err`
    /// when no sample is free.
    pub fn region_move(&self, at: i64, len: Option<i64>, now: i64, join_by: impl Fn(i64) -> i64, horizon: i64) -> Result<i64, Overlap> {
        let monotone = Monotone::new(now, &join_by);
        let join_by = |e: i64| monotone.call(e);
        let join = self.joinable(at, len, now, &join_by);
        let front = predicted_front(&PACKETS, self.gap, at, len, join.is_some()).ok_or(Overlap::Booking)?;
        if self.chain_front(at, front, join).is_some() || self.region_met(at, front).is_none() {
            return Ok(at);
        }
        self.place(at, len, now, join_by, horizon).ok_or(Overlap::Booking)
    }

    /// RM-15, RM-16 (note 47 stage 5, §2): moves the chain head `old` for an untimed burst at dispatch, to the first sample
    /// [`Bookings::place`] finds from `from`. The head's own span is removed before placing, so it does not block itself, and no
    /// hand-over horizon or join applies (the owner hands in start order, and nothing is received at dispatch). A joined piece that
    /// is not a head is refused (D24), and `fits` gates the clock (RM-14, UR-21). Returns the new start, or the refusal with the record
    /// unchanged.
    pub fn move_untimed(&mut self, old: i64, from: i64, len: Option<i64>, fits: impl Fn(i64, Option<i64>) -> Result<(), i128>) -> Result<i64, MoveRefusal> {
        self.move_head(old, len, |bookings| bookings.place_fits(from, len, i64::MAX, |_| i64::MIN, i64::MIN, &fits))
    }

    /// Advances the record to the receipt's sample `now_k` (RM-13's switch, note 47 m3), then drops the
    /// chains, the ended regions and the region whose fronts are at or before `now_k`, the first sample at or
    /// after the receipt. A booking received from then on starts at or after `now_k` (an on-time
    /// start is at least the lead after its receipt, a late one moves to the ordinary bound), and
    /// its join deadline has passed for any chain that ends before `now_k`, so none of them blocks it.
    /// Every receipt calls it first, so a booking never sees a sent switch that its boundary has passed. Only a region keyed below `now_k` can front at or before it: the keys at or above it
    /// stay as they are, out of the way (split off, then appended again).
    pub fn prune(&mut self, now_k: i64) {
        self.advance(now_k);
        let right = self.idx.split_off(now_k);
        for key in self.idx.ended_above(i64::MIN) {
            if self.idx.get(key).is_some_and(|e| e.region.front() <= now_k) {
                self.idx.remove(key);
            }
        }
        for key in self.idx.chain_keys(None, None) {
            let front = self.idx.get(key).map_or(i64::MAX, |e| e.region.front());
            if front <= now_k {
                self.idx.remove(key);
            } else {
                // A join point the device has passed can no longer be continued; the newest stays, since `last` reads it. The points the device has passed, the newest kept: popped from the front while more than one remains.
                self.idx.update(key, |e| {
                    if let Region::Chain(c) = &mut e.region {
                        while c.joined.len() > 1 && c.joined.first().is_some_and(|j| j <= now_k) {
                            c.joined.pop_front();
                        }
                    }
                });
            }
        }
        self.idx.append(right);
        // RM-41: a piece whose last sample has played charges nothing any more: it leaves from the front, so a rolling join keeps only what is chargeable.
        while let Some(at) = self.pieces.first_key_value().filter(|(_, piece)| piece.end <= now_k).map(|(at, _)| *at) {
            self.take_piece(at);
        }
        if self.region.is_some_and(|(_, front)| front <= now_k) {
            self.region = None;
        }
    }

    /// RM-16 (a Stop taking effect at the sample `t`, with `stop` the first sample a booking may
    /// start at after it): every chain that starts before `t` ends (#147) and leaves an [`Ended`] region whose front is capped at `stop`, unless it is a short head
    /// (at most 32 samples before its first joined piece), which is capped at `stop` or its pieces' own
    /// fronts ([`Chain::own_fronts`]), whichever is later, and keeps that front as its floor; bookings starting at or after `t` are cancelled. Every ended region an
    /// earlier halt left takes `min(front, max(stop, floor))` too, whatever its start: a halt shortens a region, never raises it and never cuts a short head below its floor. A cancelled booking may already
    /// be handed, so a Stop that cancels one starting before `stop` adds the region `[t, stop)` (hulled
    /// with an earlier region), and a cancelled short head that starts below the handed cursor's bound
    /// (`stop - STOP_FRONT`) reaches the own fronts of its short pieces that start below that bound. A Stop that cancels nothing adds no region. A booking starting at or after
    /// `stop` was never handed (the handed cursor is at most `stop - STOP_FRONT`), so it adds nothing.
    pub fn halt(&mut self, t: i64, stop: i64) {
        self.halt_played(t, stop, i64::MAX);
    }

    /// [`Bookings::halt`] of a halt that played the samples before `played` only (a loss: its sample; the Mock's Stop: its payload cut). A
    /// pending switch is settled by what became of its boundary send ([`Bookings::settle_halted`]); while that send is in flight the halt
    /// waits for its result ([`Bookings::carried`]).
    pub fn halt_played(&mut self, t: i64, stop: i64, played: i64) {
        self.halt_at(t, t, stop, played);
        self.cut_pieces(stop, i64::MAX);
    }

    /// [`Bookings::halt_played`] of a halt whose chain cut `t` is not device time `at`, the sample the halt took effect at (the owner's abandon:
    /// it cuts at its cursor, which is past device time): a pending switch waits for device time to reach its boundary by `at`.
    fn halt_at(&mut self, t: i64, at: i64, stop: i64, played: i64) {
        self.revisit_early(played);
        let pending = self.pending.take();
        // The handed cursor is at most `handed` (RM-16): a cancelled short head that starts below it may have been handed
        // as one send, so the region reaches the own fronts of its short pieces below it (`own_fronts`), not only `stop`.
        let handed = stop - STOP_FRONT;
        let gap = self.gap;
        // The chains keyed in `[t, stop)` are cancelled; `own_fronts` is read for the short heads among them only.
        let cut = self
            .idx
            .chain_keys(t.checked_sub(1), Some(stop))
            .into_iter()
            .filter_map(|key| match self.idx.get(key).map(|e| &e.region) {
                Some(Region::Chain(c)) => Some(if c.start < handed && c.short_head() { c.own_fronts(handed, gap).max(stop) } else { stop }),
                _ => None,
            })
            .max();
        // An ended region an earlier halt left takes `min(front, max(stop, floor))`, whatever its start: only one fronting above `stop` can change.
        for key in self.idx.ended_above(stop) {
            let empty = self.idx.update(key, |e| {
                if let Region::Ended(x) = &mut e.region {
                    x.front = x.front.min(stop.max(x.floor));
                }
                e.region.front() <= e.region.start()
            });
            if empty == Some(true) {
                self.idx.remove(key);
            }
        }
        // Every chain leaves in arrival order: one that starts before `t` as an ended region with a fresh arrival number, the others cancelled.
        let mut chains: Vec<Entry> = self.idx.chain_keys(None, None).into_iter().filter_map(|key| self.idx.remove(key)).collect();
        chains.sort_by_key(|e| e.seq);
        for entry in chains {
            let Region::Chain(c) = entry.region else { continue };
            if c.start >= t {
                continue;
            }
            // A kept short head was handed as one send, which a Stop does not recall: it keeps its own front, not a longer piece's.
            let short = c.short_head();
            let own = if short { c.own_fronts(handed, gap) } else { i64::MIN };
            let front = c.front.min(if short { stop.max(own) } else { stop });
            if front > c.start {
                let seq = self.idx.fresh_seq();
                self.idx.insert(seq, Region::Ended(Ended { start: c.start, front, floor: if short { own.min(front) } else { i64::MIN } }));
            }
        }
        if let Some(switch) = pending {
            let halted = switch.halted.map_or(Halted { at, stop, played }, |first| Halted { at: first.at.max(at), stop: first.stop, played: first.played.min(played) });
            self.pending = Some(Switch { halted: Some(halted), ..switch });
            self.settle_halt();
        }
        if let Some(front) = cut {
            self.region = Some(match self.region {
                Some((start, region_front)) => (start.min(t), region_front.max(front)),
                None => (t, front),
            });
        }
    }

    /// RM-37 (the repeat switch): accepts, for the action `id`, a switch whose new waveform starts at `boundary`, received at the
    /// sample `now_k`: pending until device time reaches the boundary. Refused, and nothing is pending, unless a repeat is playing (its
    /// chain has no end and no front yet, and it started at or before `now_k`), no other switch is pending, and that repeat has
    /// `started` (UR-38). The caller chooses `boundary` ([`TxBook::switch_boundary`]).
    pub fn switch(&mut self, id: ActionId, boundary: i64, now_k: i64, started: bool, carried: Carried) -> Result<(), SwitchRefusal> {
        self.advance(now_k);
        if boundary == i64::MAX {
            return Err(SwitchRefusal::TimeOverflow);
        }
        if !self.idx.rightmost().is_some_and(|e| matches!(&e.region, Region::Chain(c) if c.end == i64::MAX && c.front == i64::MAX && c.start <= now_k)) {
            return Err(SwitchRefusal::NoPlayingRepeat);
        }
        if self.pending.is_some() {
            return Err(SwitchRefusal::PendingSwitch);
        }
        if !started {
            return Err(SwitchRefusal::NotStarted);
        }
        self.pending = Some(Switch { id, boundary, carried, halted: None });
        Ok(())
    }

    /// RM-37: the executor issued a send of the booking `id`. When the booking is the pending switch's and none of it was issued, the send carries the
    /// sample at its boundary and is in flight.
    pub fn issued(&mut self, id: ActionId) {
        if let Some(switch) = self.pending.as_mut().filter(|switch| switch.id == id && switch.carried == Carried::Unissued) {
            switch.carried = Carried::InFlight;
        }
    }

    /// RM-37: the send of the booking `id` that was in flight as its boundary send came back with `carried` (`Sent`, `Unissued` for none taken,
    /// `Unknown` for an exception); a send of any other booking, or a later send of the switch's, changes nothing. A Stop or loss that came while
    /// it was in flight settles the pending switch now.
    pub fn carried(&mut self, id: ActionId, carried: Carried) {
        let Some(switch) = self.pending.filter(|switch| switch.id == id && switch.carried == Carried::InFlight) else { return };
        self.pending = Some(Switch { carried, ..switch });
        self.settle_halt();
    }

    /// RM-37: a loss at the sample `played` after a halt already ended the streams: a switch still waiting on that halt keeps the earlier of
    /// the two samples (the earliest loss decides what was played), and is cancelled now when the sample at its boundary was not played.
    pub fn lose(&mut self, played: i64) {
        self.revisit_early(played);
        if let Some(halted) = self.pending.as_mut().and_then(|switch| switch.halted.as_mut()) {
            halted.played = halted.played.min(played);
            self.settle_halt();
        }
    }

    /// RM-37: a loss that played less than the sample at an applied switch's boundary settles it as it would a switch the loss found pending: the one rule of
    /// both entry points of a loss ([`Bookings::halt_played`], [`Bookings::lose`]).
    fn revisit_early(&mut self, played: i64) {
        if let Some(early) = self.early.take_if(|early| early.boundary >= played) {
            self.settle_halted(early, Carried::Sent, i64::MAX, played);
        }
    }

    /// UR-22: the pending switch `id` takes the boundary `to`, past the gap of the repeat it replaces.
    pub fn move_switch(&mut self, id: ActionId, to: i64) {
        // The grid never gives the last sample ([`repeat_boundary`]); a move there is ignored, since it would leave an empty repeat at the boundary.
        if let Some(switch) = self.pending.as_mut().filter(|switch| switch.id == id && to < i64::MAX) {
            switch.boundary = to;
        }
    }

    /// The Action of the switch that is still pending, if any.
    pub fn pending_switch(&self) -> Option<ActionId> {
        self.pending.map(|switch| switch.id)
    }

    /// RM-37: the Provider writes its Manifest: a boundary send still in flight has no owner left to report its result, so the switch settles
    /// as one whose send ended in an exception ([`Bookings::carried`]): uncertain. A sent switch that a Stop is holding until device time reaches
    /// its boundary is applied: nothing says the device did not play it. (One that a halt's bound at or before the boundary cancelled is not pending.)
    pub fn settle_unresolved(&mut self) {
        let Some(switch) = self.pending.take_if(|switch| switch.carried == Carried::InFlight || (switch.carried == Carried::Sent && switch.halted.is_some())) else { return };
        match switch.halted {
            Some(_) if switch.carried == Carried::Sent => {
                self.early = Some(switch);
                self.apply(switch, SwitchOutcome::Applied)
            }
            _ => self.settled.push(Settled { id: switch.id, outcome: SwitchOutcome::Uncertain, boundary: switch.boundary }),
        }
    }

    /// RM-37: settles the pending switch that a halt reached ([`Bookings::halt_played`]), unless it still waits: for the result of its boundary
    /// send, or, a sent switch whose boundary the halt's bound is past and whose sample was played, for device time to reach the boundary
    /// ([`Bookings::advance`]), a loss at or before it ([`Bookings::lose`]) or the Manifest write ([`Bookings::settle_unresolved`]).
    fn settle_halt(&mut self) {
        let Some((switch, halted)) = self.pending.and_then(|switch| Some((switch, switch.halted?))) else { return };
        let waits = switch.boundary < halted.stop
            && match switch.carried {
                Carried::InFlight => true,
                Carried::Sent => halted.at < switch.boundary && switch.boundary < halted.played,
                _ => false,
            };
        if !waits {
            self.pending = None;
            self.settle_halted(switch, switch.carried, halted.stop, halted.played);
        }
    }

    /// RM-37: settles `switch` at a Stop or loss with the bound `stop` (the first sample a booking may start at after it) that played the
    /// samples before `played`, by what became of its boundary send `carried` (the Stop's reach is on the chains already). A bound at or before
    /// the boundary cancels it; otherwise it is applied (the samples handed are not recalled, RM-16; the new repeat adds no region: the halt's
    /// ended region of the repeat it replaces, or the Stop region, holds them), when the device took the sample at the boundary and played it, uncertain when the send ended in an exception, and
    /// cancelled when the sample was not taken or not played.
    fn settle_halted(&mut self, switch: Switch, carried: Carried, stop: i64, played: i64) {
        let outcome = match carried {
            _ if switch.boundary >= stop => SwitchOutcome::Cancelled,
            Carried::Unknown => SwitchOutcome::Uncertain,
            Carried::Sent if switch.boundary < played => SwitchOutcome::Applied,
            _ => SwitchOutcome::Cancelled,
        };
        if outcome == SwitchOutcome::Cancelled {
            self.settled.push(Settled { id: switch.id, outcome, boundary: switch.boundary });
        } else {
            self.apply(switch, outcome);
        }
    }

    /// RM-37: a Provider's loss or F8 recovery that ends the repeat cancels the pending switch. Returns whether one was pending.
    pub fn cancel_switch(&mut self) -> bool {
        match self.pending.take() {
            Some(switch) => {
                self.settled.push(Settled { id: switch.id, outcome: SwitchOutcome::Cancelled, boundary: switch.boundary });
                true
            }
            None => false,
        }
    }

    /// RM-15, RM-16, RM-37 (UR-22): the owner abandons a repeat at the handed cursor `cursor_k`, the first sample the device has nothing
    /// past; `bound` is `cursor_k + STOP_FRONT` in root ticks. The abandoned repeat and the switch replacing it are reached, and a booking
    /// received after a Stop is not (#80):
    /// - a pending switch whose boundary is at or after the cursor never starts and is cancelled (an applied one cannot be: it applied
    ///   only once its boundary send was taken, so the cursor is past its boundary). A pending one before the cursor is settled by what
    ///   became of its boundary send, cut at `cursor_k + STOP_FRONT` (`s`), as a Stop there would settle it ([`Bookings::halt`]);
    /// - a chain starting in `[cursor_k, s)` goes, with the region a Stop at the cursor leaves ([`Bookings::halt`]); the repeat chain
    ///   starting before the cursor ends there with the footprint `[start, s)` (RM-15, the halt's cap), and a region an earlier halt left is
    ///   shortened to `s` or kept, never extended (#147);
    /// - a chain or an ended region starting at or after `s` (a booking received after a Stop) is kept as it is, and the value rule is capped at `bound` only
    ///   when none is.
    ///
    /// The one switch the record can hold replaces the abandoned repeat: a switch is accepted only on the repeat that plays and has
    /// started on the device (UR-38), so no switch waits on a later repeat behind the abandoned one, and none is reached by mistake.
    ///
    /// The abandon is a halt at device time `now_k`, not at the cursor, which the chains are cut at: a sent switch whose boundary device time
    /// has not reached waits like one a Stop holds ([`Bookings::halt_played`]), and is not among the switches returned.
    ///
    /// Returns the switches it settled, as settled.
    pub fn abandon(&mut self, cursor_k: i64, now_k: i64, bound: i64) -> Vec<Settled> {
        let stop = close_front(cursor_k, CLOSE_SAMPLES, CLOSE_GAP);
        let mut settled = Vec::new();
        if let Some(switch) = self.pending {
            settled.push(switch.id);
            if switch.boundary >= cursor_k {
                self.cancel_switch();
            }
        }
        // The halt reads only what starts before `stop`: the rest is split off, kept as it is, and put back after the halt.
        let mut later = self.idx.split_off(stop);
        self.halt_at(cursor_k, now_k, stop, i64::MAX);
        let first_later = later.first().map(|e| e.region.start());
        self.cut_pieces(stop, first_later.unwrap_or(i64::MAX));
        if first_later.is_none() {
            self.stop(bound);
        }
        // The later ended regions come after the halt's, in their prior order: they take fresh arrival numbers.
        let mut ended: Vec<Entry> = later.ended_above(i64::MIN).into_iter().filter_map(|key| later.remove(key)).collect();
        ended.sort_by_key(|e| e.seq);
        for entry in ended {
            visit!(reseq, 1);
            later.insert(self.idx.fresh_seq(), entry.region);
        }
        self.idx.append(later);
        self.settled.iter().filter(|s| settled.contains(&s.id)).copied().collect()
    }

    /// RM-37: at the sample `now_k`, applies a pending switch whose boundary send the device took and whose boundary has been reached (the
    /// old repeat ends there and the new one begins). One whose send is not issued, in flight or in doubt waits for the Stop, loss or abandon
    /// that settles it. [`Bookings::prune`] and [`Bookings::switch`] run it first; [`Bookings::halt`] settles a pending switch itself.
    pub fn advance(&mut self, now_k: i64) {
        // Device time at the boundary: no loss can come before it any more.
        self.early = self.early.filter(|early| early.boundary > now_k);
        if let Some(switch) = self.pending.filter(|s| s.carried == Carried::Sent && s.boundary <= now_k) {
            self.pending = None;
            self.apply(switch, SwitchOutcome::Applied);
        }
    }

    /// The switches settled since the last call, in the order they were settled. The Provider writes them to its record.
    pub fn take_settled(&mut self) -> Vec<Settled> {
        std::mem::take(&mut self.settled)
    }

    /// RM-37: the old repeat ends at the switch's boundary `b` and the new one begins there. Only a switch no halt reached changes the chains (#147): the live repeat chain that starts at or
    /// before `b` leaves them and, when it starts before `b`, becomes the ended region `[start, b)`; the new repeat is a live chain at `b`; when no repeat was live (it was dropped or moved)
    /// the switch settles cancelled and nothing is added. A switch a halt reached settles its outcome only: the halt already holds what the device can play from `b` (the repeat's ended region
    /// or the Stop region), and a live repeat is one booked after the halt and is not touched. The repeat is the rightmost entry (I1: nothing is keyed inside its payload).
    fn apply(&mut self, switch: Switch, outcome: SwitchOutcome) {
        let b = switch.boundary;
        let mut outcome = outcome;
        if switch.halted.is_none() {
            let old = self.idx.rightmost().filter(|e| matches!(&e.region, Region::Chain(c) if c.end == i64::MAX && c.start <= b)).map(|e| e.region.start());
            match old.and_then(|key| self.idx.remove(key)) {
                None => outcome = SwitchOutcome::Cancelled,
                Some(repeat) => {
                    if repeat.region.start() < b {
                        let seq = self.idx.fresh_seq();
                        self.idx.insert(seq, Region::Ended(Ended { start: repeat.region.start(), front: b, floor: i64::MIN }));
                    }
                    self.insert_chain(Chain { start: b, end: i64::MAX, joined: Points::new(), front: i64::MAX, join: false });
                }
            }
        }
        self.settled.push(Settled { id: switch.id, outcome, boundary: b });
    }

    /// RM-14, UR-23: a chain head that host lateness moves at dispatch, from `old` to `new` with its length `len` (`None` for a
    /// repeat). The moved region is tested against every other chain, the Stop region and the head's joined pieces (M4), and
    /// leaves `old`; `fits` checks the transmit clock before the region is judged (RM-14, UR-21). A refused move leaves the chains as
    /// they were (the caller then calls [`Bookings::drop_piece`]) and takes the booking's piece out of RM-41's ledger. A head that
    /// [`Bookings::prune`] has already dropped is tested and inserted the same way. A joined piece that is
    /// not a chain's head is not moved here: the record does not reframe its chain (host lateness, RM-16).
    pub fn move_start(&mut self, old: i64, new: i64, len: Option<i64>, fits: impl Fn(i64, Option<i64>) -> Result<(), i128>) -> Result<(), MoveRefusal> {
        // The hand-over horizon of `accept` does not apply: the owner hands in start order, so no chain after the moved head was handed before it.
        self.move_head(old, len, |bookings| {
            fits(new, len).map_err(MoveRefusal::ClockRange)?;
            let front = predicted_front(&PACKETS, bookings.gap, new, len, false).ok_or(MoveRefusal::Overlap)?;
            (!bookings.meets(new, front, None)).then_some(new).ok_or(MoveRefusal::Overlap)
        })
        .map(|_| ())
    }

    /// RM-14, RM-15, D24: takes the chain head `old` out of the record and puts it back at the start that `place` returns, with its
    /// length and join point: the one rewrite both dispatch moves share. `place` sees the record without the head, and `Err` refuses
    /// the move, which leaves the chains unchanged and takes the booking's piece out of RM-41's ledger (the Provider rejects it). A joined piece that is not a head cannot move, so it is refused.
    fn move_head(&mut self, old: i64, len: Option<i64>, place: impl FnOnce(&Record) -> Result<i64, MoveRefusal>) -> Result<i64, MoveRefusal> {
        let head = self.idx.get(old).and_then(|e| if let Region::Chain(c) = &e.region { Some(c) } else { None });
        if head.is_none() && (self.idx.pred(old).is_some_and(|e| matches!(&e.region, Region::Chain(c) if old <= c.last())) || self.idx.max_ended_front(old).is_some_and(|front| front > old)) {
            // The Provider rejects the booking: it leaves the ledger.
            self.take_piece(old);
            return Err(MoveRefusal::Overlap);
        }
        // The rollback restores the head's chain only: `remove_head` rewrites it in place or removes it, and says how to undo either.
        // RM-15: the head alone moves and starts a device burst of its own, so its length alone says whether it takes a join there, whatever became of its old chain.
        let join = len.is_some_and(|len| len > PACKETS.min_open_first_send);
        let undo = head.is_some().then(|| self.remove_head(old, len));
        let gap = self.gap;
        let placed = place(self).and_then(|start| predicted_front(&PACKETS, gap, start, len, false).map(|front| (start, front)).ok_or(MoveRefusal::Overlap));
        let (start, region_front) = match placed {
            Ok(placed) => placed,
            Err(refusal) => {
                if let Some(undo) = undo {
                    self.undo(undo);
                }
                self.take_piece(old);
                return Err(refusal);
            }
        };
        self.insert_chain(Chain { start, end: len.map_or(i64::MAX, |len| start + len), joined: Points::new(), front: region_front, join });
        // RM-41: the piece moves with its booking at the length the ledger holds (a halt-clipped piece stays clipped); a piece the ledger no longer holds (a prune took it; a halt never leaves a booking to move) is added back by [`Bookings::restore_piece`], which the Provider's [`TxBook`] move calls.
        if let Some(piece) = self.take_piece(old) {
            self.add_piece(Piece { end: start + (piece.end - piece.start), start, ..piece });
        }
        Ok(start)
    }

    /// RM-15 (C6): a booking refused at dispatch leaves the overlap rule: its head's region goes, its joined pieces keep
    /// theirs, and its end stays in the value rule (`book` was not undone). RM-41: its piece leaves the ledger too, a joined piece that is not a head included.
    pub fn drop_piece(&mut self, start: i64, len: Option<i64>) {
        if self.idx.get(start).is_some_and(|e| e.region.is_chain()) {
            self.remove_head(start, len);
        }
        self.take_piece(start);
    }

    /// The chain headed at `old`, without its head of length `len`: its joined pieces keep their span from the first piece on. A
    /// surviving head of at most 32 samples with no piece behind it is one closed device burst (RM-15), so no later booking joins it
    /// (S2, UR-23). Pieces left behind keep their regions: the front stays, and each piece's own front is kept as well. Its start changes, so it leaves the index and comes back under the same arrival number.
    fn remove_head(&mut self, old: i64, len: Option<i64>) -> Undo {
        let gap = self.gap;
        let entry = self.idx.remove(old).expect("a chain is headed at `old`");
        let Region::Chain(mut c) = entry.region else { unreachable!("a chain is headed at `old`") };
        match len {
            Some(len) if c.last() != old => {
                let (start, front, join) = (c.start, c.front, c.join);
                // The head's booked end, or the first join point the record still holds if that is sooner (a prune thinned the points; a length past them is wrong).
                c.start = old.saturating_add(len).min(c.head_end());
                let mut popped = Vec::new();
                while let Some(j) = c.joined.first().filter(|&j| j <= c.start) {
                    c.joined.pop_front();
                    popped.push(j);
                }
                c.left_without_head(gap);
                let moved = c.start;
                self.idx.insert(entry.seq, Region::Chain(c));
                Undo::InPlace { seq: entry.seq, moved, start, front, join, popped }
            }
            _ => Undo::Whole { seq: entry.seq, chain: c },
        }
    }

    /// Puts back what [`Record::remove_head`] took: the whole chain, or the head's start, front, join and the points it popped, under its arrival number.
    fn undo(&mut self, undo: Undo) {
        match undo {
            Undo::Whole { seq, chain } => self.idx.insert(seq, Region::Chain(chain)),
            Undo::InPlace { seq, moved, start, front, join, popped } => {
                let Some(Entry { region: Region::Chain(mut c), .. }) = self.idx.remove(moved) else { unreachable!("the rewritten chain is at its new start") };
                (c.start, c.front, c.join) = (start, front, join);
                for j in popped.into_iter().rev() {
                    c.joined.push_front(j);
                }
                self.idx.insert(seq, Region::Chain(c));
            }
        }
    }

    /// RM-15, RM-16: whether `[start, front)` meets an accepted chain other than the one keyed `skip`, or the Stop's region. The receipt rule
    /// ([`Bookings::accept`]) and a dispatch-time move ([`Bookings::move_start`]) both judge a region by it.
    fn meets(&self, start: i64, front: i64, skip: Option<i64>) -> bool {
        self.met_front(start, front, skip).is_some()
    }

    /// The largest front of the accepted regions that `[start, front)` meets (the regions other than the chain keyed `skip`, and the Stop's region), if any.
    fn met_front(&self, start: i64, front: i64, skip: Option<i64>) -> Option<i64> {
        self.chain_front(start, front, skip).into_iter().chain(self.region_met(start, front)).max()
    }

    /// The largest front of the accepted regions other than the one keyed `skip` that `[start, front)` meets, if any: the largest front over the keys below `front`, when it is above `start`.
    fn chain_front(&self, start: i64, front: i64, skip: Option<i64>) -> Option<i64> {
        self.idx.max_front(None, Some(front), skip).filter(|&f| f > start)
    }

    /// The front of the Stop's region, if `[start, front)` meets it.
    fn region_met(&self, start: i64, front: i64) -> Option<i64> {
        self.region.filter(|&(s, f)| s < front && start < f).map(|(_, f)| f)
    }

    /// The chain that a booking of `len` at `start`, received at `now`, continues: one with `join` that ends at `start`, while
    /// `now <= join_by(start)` (RM-16); by I1 it is the chain just below `start`. Only a booking with a length can continue a chain. Returns its key.
    fn joinable(&self, start: i64, len: Option<i64>, now: i64, join_by: &impl Fn(i64) -> i64) -> Option<i64> {
        len?;
        match self.idx.pred(start).map(|e| &e.region) {
            Some(Region::Chain(c)) if c.join && c.end == start && now <= join_by(start) => Some(c.start),
            _ => None,
        }
    }

    /// RM-15 (note 47 stage 5 §1.3): whether a booking at `start` is refused for starting before a chain or ended region the owner may already have handed to the device (note 47 stage 5 §1.3):
    /// the nearest region keyed after `start` decides, since a farther one is handed only if it is. It must lie below `horizon`, and no joinable chain that ends at or before it may still be open to a join (`now <= join_by(end)`): the owner holds
    /// that device burst until its join deadline (`tx.rs`, `continuation_open`). Only chains keyed below it can end at or before it: the first open join end among them is read.
    fn handed_early(&self, start: i64, now: i64, horizon: i64, join_by: &impl Fn(i64) -> i64) -> bool {
        self.idx.succ(start).is_some_and(|e| {
            let b = e.region.start();
            may_have_handed(b, horizon, || self.idx.first_open_join(Some(b), &|end| now <= join_by(end)).is_some_and(|j| j <= b))
        })
    }

    /// Test-only (#147): the accepted regions `(start, front)`, chains and ended regions, sorted, and the Stop's region.
    #[doc(hidden)]
    pub fn view(&self) -> Regions {
        (self.idx.entries().iter().map(|e| (e.region.start(), e.region.front())).collect(), self.region)
    }

    /// Test-only (#147): the ended regions `(start, front)`, sorted: the harnesses assert that none of them ever rises.
    #[doc(hidden)]
    pub fn ended_view(&self) -> Vec<(i64, i64)> {
        let mut ended: Vec<(i64, i64)> = self.idx.ended().iter().map(|e| (e.start, e.front)).collect();
        ended.sort_unstable();
        ended
    }

    /// Test-only (#147): the end of every chain that takes a join, for the probes of `continuation_open`.
    #[doc(hidden)]
    pub fn chain_ends(&self) -> Vec<i64> {
        self.idx.chains().iter().map(|c| c.end).filter(|&e| e < i64::MAX).collect()
    }

    /// Test-only (#147): asserts the record's invariants. The index asserts its own (starts unique across chains and ended regions, I1: no key inside a chain's payload, J4: a chain with `join` holds no key in
    /// `(start, front)`, and the close gap of a join chain); no chain is capped (a finite chain's front is past its end by at least the close gap, a repeat's is `i64::MAX`); a chain and an ended region are
    /// not empty and an ended region's floor is not above its front.
    #[doc(hidden)]
    pub fn check(&self) {
        self.idx.check();
        for c in self.idx.chains() {
            assert!(if c.end == i64::MAX { c.front == i64::MAX } else { c.front >= c.end.saturating_add(CLOSE_GAP) }, "a chain is capped: {c:?} in {self:?}");
            assert!(c.start < c.front, "a chain is empty: {c:?} in {self:?}");
        }
        for e in self.idx.ended() {
            assert!(e.start < e.front && e.floor <= e.front, "an ended region is empty or below its floor: {e:?} in {self:?}");
        }
    }

    /// Test-only (#146 B0): the whole structure the record keeps, as [`View`]: chains in arrival order, ended regions in order, the Stop's region, the pending and early
    /// switch, the settled list in order and the ledger. Two records that agree on it answer every call alike; step B's index must produce it from the index.
    #[doc(hidden)]
    pub fn full_view(&self) -> View {
        let switch = |s: &Switch| (s.id, s.boundary, s.carried, s.halted.map(|h| (h.at, h.stop, h.played)));
        View {
            gap: self.gap,
            until: self.until,
            bound: self.bound,
            chains: self.idx.chains().iter().map(|c| (c.start, c.end, c.joined.to_vec(), c.front, c.join)).collect(),
            ended: self.idx.ended().iter().map(|e| (e.start, e.front, e.floor)).collect(),
            region: self.region,
            pending: self.pending.as_ref().map(switch),
            early: self.early.as_ref().map(switch),
            settled: self.settled.clone(),
            pieces: self.pieces.values().map(|p| (p.start, p.end, p.w)).collect(),
            total: self.total,
        }
    }
}

/// RM-15: the first sample a booking received at decision instant `decided` may start at without
/// being late (note 47 stage 5, §0): one sample past the decision, plus the device lead.
/// `at_or_after` and `instant` are the stream's clock, which each Provider passes in.
pub fn ordinary_k(decided: i64, lead: i64, at_or_after: impl Fn(i64) -> i64, instant: impl Fn(i64) -> i64) -> i64 {
    at_or_after(instant(at_or_after(decided)).saturating_add(lead))
}

/// RM-16: the first sample a booking may start at after a `Stop` at `at` (note 47 stage 5, §0):
/// the first sample at or after `at + in_flight`, plus [`STOP_FRONT`]. The window `in_flight` is the
/// profile's; `at_or_after` is the stream's clock, which each Provider passes in.
pub fn stop_sample(at: i64, in_flight: i64, at_or_after: impl Fn(i64) -> i64) -> i64 {
    close_front(at_or_after(at.saturating_add(in_flight)), CLOSE_SAMPLES, CLOSE_GAP)
}

/// RM-16: the root tick a `Stop` at `at` bounds a transmit stream by: [`stop_sample`] in root ticks.
pub fn stop_bound(at: i64, in_flight: i64, at_or_after: impl Fn(i64) -> i64, instant: impl Fn(i64) -> i64) -> i64 {
    instant(stop_sample(at, in_flight, at_or_after))
}

/// RM-16: whether a `Stop` at `at` has a bound the stream's clock holds: the horizon `at + in_flight`, the sample at or after it plus
/// [`STOP_FRONT`] and that sample's root tick, and the sample at or after `at`, each checked (`None` is an overflow). A Stop that has no
/// bound is refused at receipt on both Providers; [`stop_bound`] and [`stop_sample`] are its saturating twins for what is already received.
pub fn stop_fits(at: i64, in_flight: i64, at_or_after: impl Fn(i64) -> Option<i64>, instant: impl Fn(i64) -> Option<i64>) -> bool {
    at.checked_add(in_flight).and_then(&at_or_after).and_then(|k| checked_close_front(k, CLOSE_SAMPLES, CLOSE_GAP)).and_then(instant).is_some() && at_or_after(at).is_some()
}

/// RM-15 (note 47 stage 5 §1.3): the first sample a receipt at root tick `now` cannot yet be sure the owner has not handed: the
/// owner hands only below `at_or_after(now + in_flight)` (this function, in `Tx::step`), so a booking that starts below it may be on the device.
pub fn handover_horizon(now: i64, in_flight: i64, at_or_after: impl Fn(i64) -> i64) -> i64 {
    at_or_after(now.saturating_add(in_flight))
}

/// RM-37: writes each settled switch's outcome into its row of the `switches` section. Both Providers call it, so the row has one writer.
/// `newest_kept` is the id of the newest switch whose row was kept (RM-42): a switch past it has no row, and no row is searched for it.
pub fn write_settled(rows: &mut [serde_json::Value], settled: impl IntoIterator<Item = Settled>, newest_kept: Option<ActionId>) {
    for settled in settled {
        if newest_kept.is_none_or(|kept| settled.id > kept) {
            continue;
        }
        let id = serde_json::to_value(settled.id).expect("an action id");
        if let Some(row) = rows.iter_mut().rev().find(|row| row["action_id"] == id) {
            row["outcome"] = serde_json::json!(settled.outcome.label());
            // A boundary the gap of a repeat moved (UR-22) is the one the switch settled at.
            row["boundary"] = serde_json::json!(settled.boundary);
        }
    }
}

/// The first `origin + j·period` at or after `bound`, `j ≥ 0`: a repeat switch's boundary (note 47
/// stage 5, §0), with `bound` the first sample the switch may take effect at. `None` when the result does not fit an `i64` (or `period`
/// is not positive): no boundary, never a wrapped one.
pub fn repeat_boundary(origin: i64, period: i64, bound: i64) -> Option<i64> {
    if period <= 0 {
        return None;
    }
    let (origin, period) = (i128::from(origin), i128::from(period));
    let wait = (i128::from(bound) - origin).max(0);
    // The last sample is no boundary: the new repeat's region from there would be empty.
    i64::try_from(origin + (wait + period - 1) / period * period).ok().filter(|&boundary| boundary < i64::MAX)
}

/// RM-13: whether a burst is a repeat switch: a repeat under `send_asap_and_flag` whose metadata is exactly the mark `radio.tx.start = "switch"`.
pub fn is_switch(repeat: bool, late_policy: LatePolicy, metadata: &BTreeMap<Key, Value>) -> bool {
    repeat && late_policy == LatePolicy::SendAsapAndFlag && is_mark(metadata, "switch")
}

/// RM-14: whether a burst's metadata is the mark `radio.tx.start = "on_time"` of a repeat under `send_asap_and_flag` or of a finite burst under `drop_and_flag`: one that is refused when it
/// cannot start at its instant (a repeat found late only at dispatch starts at a later period counted from it). A Provider takes it on a timed burst only.
pub fn is_on_time(repeat: bool, late_policy: LatePolicy, metadata: &BTreeMap<Key, Value>) -> bool {
    late_policy == if repeat { LatePolicy::SendAsapAndFlag } else { LatePolicy::DropAndFlag } && is_mark(metadata, "on_time")
}

fn is_mark(metadata: &BTreeMap<Key, Value>, mark: &str) -> bool {
    metadata.len() == 1 && metadata.get(&Key::parse("radio.tx.start").expect("a declared metadata key")) == Some(&Value::Scalar(Scalar::from(mark)))
}

/// RM-14: the refusal of an on-time transmission its radio would start `late_by_ns` after its instant.
pub fn on_time_refusal(late_by_ns: i64) -> String {
    let us = late_by_ns.max(1).unsigned_abs().div_ceil(1_000);
    format!("RM-14: the transmission cannot start at its instant: the radio is {}.{:03} ms too late for it; give a later at, or none to start as soon as possible", us / 1_000, us % 1_000)
}

/// RM-13: the refusal of a `TxBurst` whose input states a contract other than cf32, or another channel count than the `channels` transmit stream `k` holds. Both Providers call it at receipt, before the size check.
pub fn input_statement_refusal(waveform: &WaveformRef, k: usize, channels: u64) -> Option<String> {
    let WaveformRef::Input { artifact } = waveform else { return None };
    let cf32 = RxView::Cf32.contract();
    if let Some(stated) = artifact.contract.as_ref().filter(|&stated| *stated != cf32) {
        let advice = if *stated == RxView::Sc16.contract() { ": convert it with waveform(samples(data, artifact))" } else { "" };
        return Some(format!("RM-13: the input's contract is {stated} and a transmit stream takes {cf32}{advice}"));
    }
    let stated = artifact.channels?;
    (u64::from(stated) != channels).then(|| format!("RM-13: the input's channel count is {stated} and transmit stream s{k}'s is {channels}"))
}

/// RM-13: the refusal of a `TxBurst` whose waveform bytes (`bytes`: the Run's input under the burst's hash, or the bytes a generated waveform carries) are absent, do not have `size_bytes` or hold a non-finite component. Both Providers call it at receipt, in every mode.
pub fn waveform_bytes_refusal(bytes: Option<&[u8]>, size_bytes: u64) -> Option<&'static str> {
    let Some(bytes) = bytes else { return Some("RM-13: the burst's waveform has no bytes") };
    if bytes.len() as u64 != size_bytes {
        return Some("RM-13: the waveform's bytes do not have its size_bytes");
    }
    let finite = bytes.chunks_exact(4).all(|word| f32::from_le_bytes(word.try_into().expect("four bytes")).is_finite());
    (!finite).then_some("RM-13: a waveform sample is not finite")
}

/// The values of record: the Run's configuration, changed by the values a stopped receive stream
/// or an idle transmit stream accepted (RM-21). A `start_rx` or a burst takes a copy of them at
/// its booking.
#[derive(Clone, Debug)]
pub struct Staging {
    /// Behind an `Arc` and copied on write in [`Staging::set`]: a snapshot is a reference to it, so the bookings of a stream that no value was set between share one map (RM-41's per-booking charge assumes no copy of it).
    values: Arc<BTreeMap<Key, Value>>,
    /// The radio's description: what a staged value is checked against (RM-21).
    description: Arc<Description>,
    /// Per transmit stream, the number of values it has accepted (RM-21): a burst's snapshot
    /// carries it, and the device's configuration is told by it (UR-36).
    tx_generation: BTreeMap<u32, u64>,
}

impl Staging {
    /// The values at the Run's start.
    pub fn new(configuration: BTreeMap<Key, Value>, description: &Description) -> Staging {
        Staging { values: Arc::new(configuration), description: Arc::new(description.clone()), tx_generation: BTreeMap::new() }
    }

    /// RM-21: stages `value` for `key` when it is a receive channel's frequency, gain or antenna,
    /// or a transmit channel's frequency, gain or antenna, carries no instant, and the channel is
    /// in a stream that takes it: a receive stream that is not streaming (`streaming(k)`, asked
    /// for the channel's own stream only), or a transmit stream whose [`Bookings`] allows it at
    /// `receipt` (`busy(k)` is the stream's [`Bookings::until`], read where the record lives, so no record is copied). A later value for the same key replaces an earlier one; an accepted transmit
    /// value bumps its stream's generation.
    /// A value the description does not take as it is, or an antenna that breaks RM-31, is refused and nothing changes.
    pub fn set(&mut self, key: &Key, value: Value, has_at: bool, receipt: i64, streaming: impl Fn(u32) -> bool, busy: impl Fn(u32) -> Option<Until>) -> Result<(), Refusal> {
        let Some(Concrete::Channel { rx, number, leaf: leaf @ ("frequency_hz" | "gain_db" | "antenna") }) = concrete(key) else {
            return Err(Refusal::NotStaged);
        };
        if has_at {
            return Err(Refusal::Instant);
        }
        let stream_key = Key::parse(&crate::keys::channel(if rx { "rx" } else { "tx" }, number, "stream")).expect("a declared radio key");
        let stream = match self.values.get(&stream_key).and_then(Value::as_scalar) {
            Some(ezsdr_kernel::spec::Scalar::Int(stream)) if *stream >= 0 => *stream as u32,
            _ => return Err(Refusal::NoStream(if rx { "receive" } else { "transmit" }, number)),
        };
        if rx && streaming(stream) {
            return Err(Refusal::Streaming { channel: number, stream });
        }
        if !rx {
            stageable(busy(stream), receipt)?;
        }
        let value = self.description.takes(&self.values, key, rx, number, leaf, &value).map_err(Refusal::NotDescribed)?;
        if !rx {
            *self.tx_generation.entry(stream).or_insert(0) += 1;
        }
        Arc::make_mut(&mut self.values).insert(key.clone(), value);
        Ok(())
    }

    /// RM-21: a `start_rx` of `stream` booked now. Refused when the stream is streaming (its
    /// line, replayed, ends on a segment with no bound: a booked start not yet begun counts), else the configuration its
    /// segment begins with.
    pub fn start(&self, stream: u32, streaming: bool) -> Result<Arc<BTreeMap<Key, Value>>, Refusal> {
        if streaming { Err(Refusal::StartWhileStreaming(stream)) } else { Ok(self.snapshot()) }
    }

    /// The configuration a `start_rx` booked now begins with (RM-21): a reference to the map as it is now, so a later value (which copies the map on write) does not change it.
    pub fn snapshot(&self) -> Arc<BTreeMap<Key, Value>> {
        Arc::clone(&self.values)
    }

    /// The configuration a transmit burst of `stream` booked now begins with, and the stream's
    /// generation at that time (RM-21, UR-36): a reference, so a later value does not change it ([`Staging::snapshot`]).
    pub fn tx_snapshot(&self, stream: u32) -> (u64, Arc<BTreeMap<Key, Value>>) {
        (self.tx_generation.get(&stream).copied().unwrap_or(0), self.snapshot())
    }
}
