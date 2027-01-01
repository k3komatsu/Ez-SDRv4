//! VH-8's seeded sequences (spec 22): stops, `start_rx`, faults and a loss, with ties and with
//! effective instants out of arrival order. The timeline's own tests and both
//! Providers' comparisons read the same sequences: this file is included by path, so that
//! no crate takes another as a dev-dependency (PO-8) and none ships it.
#![allow(dead_code)]

use std::collections::BTreeMap;

use ezsdr_kernel::stream::Direction;
use ezsdr_kernel::time::Rational;
use ezsdr_radio::replay::{Readout, guaranteed_end, overrun_words, plan_dram, readout_ns, readout_schedule, rx_ready, rx_window_ticks};
use ezsdr_radio::timeline::{Channels, Config, Item, Kind, Stream};
use ezsdr_radio::x3xx::{self, ReplayRxTerms};

pub mod model;
pub mod ref_replay;

/// The most a sequence exercises: a sequence holds its own class's operation or fault and
/// may hold any earlier class's. The order is how far today's Providers stray from the
/// timeline.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Class {
    /// `Stop` of the receive stream or of the device.
    Stop,
    /// `start_rx`.
    StartRx,
    /// A receive value (frequency or gain) set on stream 0's channel 0, accepted on a stopped stream and refused on a streaming one (RM-21).
    Value,
    /// Overruns and sequence errors, and half the time a device loss.
    Fault,
    /// A device loss, always.
    Loss,
}

/// Every class, in order.
pub const CLASSES: [Class; 5] = [Class::Stop, Class::StartRx, Class::Value, Class::Fault, Class::Loss];

/// One Action of a round.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Op {
    /// A `Stop` of `<device>/rx`, or of `<device>`.
    Stop {
        /// The device rather than its receive stream.
        device: bool,
    },
    /// `start_rx`, at the round's instant or, with `Some(ns)`, `ns` nanoseconds after it: its effective instant then differs from its arrival order
    /// (a `Stop` after it does not cancel it).
    StartRx {
        /// The `at` offset after the round's instant, a multiple of 100 ns.
        at: Option<i64>,
        /// `radio.rx.samples`: the finite segment's bound; `None` for no bound. Only `bounded` sets it.
        samples: Option<i64>,
    },
    /// `stop_rx` of the start_rx the stream was sent `back` starts ago, 0 the last (RM-46). Only `replay_stopping_one` draws it.
    StopStart {
        /// How many of the stream's starts were sent after the one it names.
        back: u8,
    },
    /// An `UpdateParameter` of receive channel 0's `leaf`, with value `v` (RM-21).
    Set {
        /// Which key.
        leaf: Leaf,
        /// The value's number.
        v: u8,
    },
}

/// The receive channel keys the generator sets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Leaf {
    /// `radio.rx.c0.frequency_hz`: `1e9 + 1e6 * v` Hz.
    Frequency,
    /// `radio.rx.c0.gain_db`: `v` dB.
    Gain,
}

impl Leaf {
    /// The value `v` stands for.
    pub fn value(self, v: u8) -> f64 {
        match self {
            Leaf::Frequency => 1.0e9 + 1.0e6 * f64::from(v),
            Leaf::Gain => f64::from(v),
        }
    }
}

/// What a start took, as the oracle computes it: the last accepted value of each leaf, none while a leaf is at the Run's own value.
pub type Snapshot = (Option<u8>, Option<u8>);

/// The oracle's account of a sequence's values (RM-21), written apart from `Staging` and `Line::streaming`.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Staged {
    /// The op indices of the refused `Set`s.
    pub refused: Vec<usize>,
    /// The op indices of the refused `start_rx`s: the stream was streaming (RM-21).
    pub refused_starts: Vec<usize>,
    /// The op index of each booked `start_rx` and the values it took.
    pub starts: Vec<(usize, Snapshot)>,
}

/// One scheduled fault (`sim.faults`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fault {
    /// `rx_overflow`.
    Overrun,
    /// `rx_sequence_error`.
    Sequence,
    /// `device_lost`.
    Loss,
}

/// One sequence; every instant is nanoseconds after T0, a multiple of 100 ns.
#[derive(Clone, PartialEq, Debug)]
pub struct Sequence {
    /// Its class.
    pub class: Class,
    /// The rounds in arrival order, each its instant and its Actions.
    pub rounds: Vec<(i64, Vec<Op>)>,
    /// The faults, each its instant.
    pub faults: Vec<(i64, Fault)>,
}

/// What may happen in a sequence.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// The Action at this index of the flattened rounds.
    Op(usize),
    /// The fault at this index.
    Fault(usize),
}

/// One operation or fault with its effective instant and arrival order (RM-25's order).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry {
    /// The effective instant, in root ticks.
    pub e: i64,
    /// The arrival order: the faults first, then the Actions as sent.
    pub seq: u64,
    /// When the Provider receives it, in root ticks; T0 plus its offset for a fault.
    pub receipt: i64,
    /// Which.
    pub event: Event,
}

/// How a Provider runs a sequence on one of its streams.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Terms {
    /// T0 in root ticks.
    pub t0: i64,
    /// Root ticks per second, a multiple of 10 MHz.
    pub root_hz: u64,
    /// The stream and its Provider's terms.
    pub stream: Stream,
}

impl Terms {
    /// Root ticks for `ns` nanoseconds.
    pub fn ticks(&self, ns: i64) -> i64 {
        (i128::from(ns) * i128::from(self.root_hz) / 1_000_000_000) as i64
    }
}

/// The receive Replay terms a generated sequence is timed against: on the 1 GHz root at T0, a one-channel
/// receive stream with x3xx's start lead and one Replay packet as its call, the receive window `w_r` and the 10 GbE readout terms.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ReplayTerms {
    /// T0 in root ticks.
    pub t0: i64,
    /// Root ticks per second.
    pub root_hz: u64,
    /// The receive stream's terms.
    pub stream: Stream,
    /// The receive window `w_r` in root ticks.
    pub w_r: i64,
    /// The readout link's terms (`U_r`, `C_r` and the record alignment).
    pub readout: ReplayRxTerms,
}

impl ReplayTerms {
    /// x3xx's receive Replay terms at 1 MS/s, one channel, 10 GbE, on the 1 GHz root at T0.
    pub fn x3xx() -> ReplayTerms {
        ReplayTerms::at(1_000)
    }

    /// The same at `sample` root ticks a sample.
    pub fn at(sample: u64) -> ReplayTerms {
        let dram = plan_dram(x3xx::REPLAY_DRAM_BYTES, x3xx::REPLAY_WORD_BYTES, 0, 1, x3xx::REPLAY_PORTS).expect("one receive channel fits the replay block");
        let stream = Stream {
            direction: Direction::Rx,
            origin: 0,
            config: Config { channels: Channels::first(1), ratio: Rational::new(sample, 1).expect("ratio") },
            lead: x3xx::timing().rx_start_lead_ns,
            call: 2_032,
            allowance: 3_000_000,
        };
        let w_r = rx_window_ticks(2_032, stream.config.ratio, x3xx::DELIVERY_ALLOWANCE_NS, x3xx::RX_WAIT_MAX_NS);
        ReplayTerms { t0: 0, root_hz: 1_000_000_000, stream, w_r, readout: x3xx::replay_rx_terms(10, &dram) }
    }

    /// Root ticks for `ns` nanoseconds.
    pub fn ticks(&self, ns: i64) -> i64 {
        (i128::from(ns) * i128::from(self.root_hz) / 1_000_000_000) as i64
    }
}

impl Sequence {
    /// The Actions in arrival order, each with its round's instant.
    pub fn ops(&self) -> impl Iterator<Item = (i64, &Op)> {
        self.rounds.iter().flat_map(|(at, ops)| ops.iter().map(move |op| (*at, op)))
    }

    /// Every operation and fault, sorted by effective instant and arrival. A `Stop` takes
    /// effect at its receipt; a `start_rx` at its `at`, or its receipt, never before a bound
    /// end the line's model has fixed (RM-12, RM-25). A bounded receive sequence is read from
    /// the reference model; an unbounded one keeps the direct calculation.
    pub fn schedule(&self, terms: &Terms) -> Vec<Entry> {
        if self.has_bounds() && terms.stream.direction == Direction::Rx {
            return self.bounded_model(terms).0;
        }
        self.direct_schedule(terms)
    }

    fn direct_schedule(&self, terms: &Terms) -> Vec<Entry> {
        let mut entries: Vec<Entry> = self
            .faults
            .iter()
            .enumerate()
            .map(|(index, (at, _))| {
                let e = terms.t0 + terms.ticks(*at);
                Entry { e, seq: index as u64, receipt: e, event: Event::Fault(index) }
            })
            .collect();
        for (index, (round, op)) in self.ops().enumerate() {
            let receipt = terms.t0 + terms.ticks(round);
            // A `Stop` takes effect at its receipt and a `start_rx` at its `at`, or its receipt (RM-12, RM-25).
            let e = match op {
                Op::StartRx { at: Some(ns), .. } => receipt + terms.ticks(*ns),
                _ => receipt,
            };
            entries.push(Entry { e, seq: (self.faults.len() + index) as u64, receipt, event: Event::Op(index) });
        }
        entries.sort_by_key(|entry| (entry.e, entry.seq));
        entries
    }

    fn has_bounds(&self) -> bool {
        self.ops().any(|(_, op)| matches!(op, Op::StartRx { samples: Some(_), .. }))
    }

    /// The model's schedule of the bounded receive sequence's operations, and its line after
    /// booking every operation in arrival order (a streaming `start_rx` refused, not booked).
    fn bounded_model(&self, terms: &Terms) -> (Vec<Entry>, model::RefLine) {
        let mut line = model::RefLine::new(terms.stream);
        let ops: Vec<(i64, &Op)> = self.ops().collect();
        let mut effective = Vec::with_capacity(ops.len());
        for (index, (round, op)) in ops.iter().enumerate() {
            let receipt = terms.t0 + terms.ticks(*round);
            let seq = (self.faults.len() + index) as u64;
            let e = match op {
                Op::Stop { .. } => {
                    line.stop(seq, receipt, receipt, None);
                    receipt
                }
                Op::StartRx { at, samples } => {
                    let at = at.map(|ns| receipt + terms.ticks(ns));
                    line.start(seq, receipt, receipt, at, *samples).e
                }
                Op::Set { .. } => receipt,
                Op::StopStart { .. } => unreachable!("only receive Replay sequences draw it"),
            };
            effective.push(e);
        }
        let mut entries: Vec<Entry> = self
            .faults
            .iter()
            .enumerate()
            .map(|(index, (at, _))| {
                let e = terms.t0 + terms.ticks(*at);
                Entry { e, seq: index as u64, receipt: e, event: Event::Fault(index) }
            })
            .collect();
        for (index, ((round, _), e)) in ops.into_iter().zip(effective).enumerate() {
            let receipt = terms.t0 + terms.ticks(round);
            entries.push(Entry { e, seq: (self.faults.len() + index) as u64, receipt, event: Event::Op(index) });
        }
        entries.sort_by_key(|entry| (entry.e, entry.seq));
        (entries, line)
    }

    /// The timeline's items for `terms.stream`: each ready at its receipt. A `start_rx` the stream refused as streaming (the oracle's
    /// `Staged::refused_starts`) is no item: the line is unchanged by it. A bounded receive sequence adds each start's `bound` from the model.
    pub fn items(&self, terms: &Terms) -> Vec<Item> {
        if self.has_bounds() && terms.stream.direction == Direction::Rx {
            let (_, line) = self.bounded_model(terms);
            let mut items = line.items().to_vec();
            for (index, (at, fault)) in self.faults.iter().enumerate() {
                if *fault == Fault::Loss {
                    let e = terms.t0 + terms.ticks(*at);
                    items.push(Item { e, seq: index as u64, ready: e, delivered: None, refused: false, kind: Kind::End { abort: false } });
                }
            }
            items.sort_by_key(|item| (item.e, item.seq));
            return items;
        }
        let receive = terms.stream.direction == Direction::Rx;
        let refused = if receive { self.staged(terms, |_| true).refused_starts } else { Vec::new() };
        let ops: Vec<&Op> = self.ops().map(|(_, op)| op).collect();
        let mut items = Vec::new();
        for entry in self.schedule(terms) {
            let kind = match entry.event {
                Event::Fault(index) if self.faults[index].1 == Fault::Loss => Kind::End { abort: false },
                Event::Fault(_) => continue,
                Event::Op(index) => match *ops[index] {
                    Op::Stop { .. } if receive => Kind::Stop,
                    Op::StartRx { .. } if receive && !refused.contains(&index) => Kind::Start { bound: None },
                    _ => continue,
                },
            };
            items.push(Item { e: entry.e, seq: entry.seq, ready: entry.receipt, delivered: None, refused: false, kind });
        }
        items
    }
}

impl Sequence {
    /// RM-21's staging as the oracle reads it, in arrival order: a `Set` is refused when the stream is streaming, which is the final state of the
    /// commands booked before it replayed in the order they take effect (a `Stop` turns it off, a `start_rx` on, each at its effective
    /// instant, ties by arrival); an accepted one replaces the leaf's value; a `start_rx` is refused on the same condition and otherwise takes
    /// the values at its booking, and a refused one is no command. `booked(index)` says whether the Provider took op `index` (none after a loss).
    /// A bounded receive sequence asks the reference model instead; unbounded ones keep the direct replay.
    pub fn staged(&self, terms: &Terms, booked: impl Fn(usize) -> bool) -> Staged {
        if self.has_bounds() && terms.stream.direction == Direction::Rx {
            let mut line = model::RefLine::new(terms.stream);
            let mut out = Staged::default();
            let mut current: Snapshot = (None, None);
            for (index, (round, op)) in self.ops().enumerate() {
                if !booked(index) {
                    continue;
                }
                let receipt = terms.t0 + terms.ticks(round);
                let seq = (self.faults.len() + index) as u64;
                match *op {
                    Op::Stop { .. } => line.stop(seq, receipt, receipt, None),
                    Op::Set { leaf, v } => {
                        if line.streaming() {
                            out.refused.push(index);
                        } else {
                            match leaf {
                                Leaf::Frequency => current.0 = Some(v),
                                Leaf::Gain => current.1 = Some(v),
                            }
                        }
                    }
                    Op::StartRx { at, samples } => {
                        let at = at.map(|ns| receipt + terms.ticks(ns));
                        if line.start(seq, receipt, receipt, at, samples).booked {
                            out.starts.push((index, current));
                        } else {
                            out.refused_starts.push(index);
                        }
                    }
                    Op::StopStart { .. } => unreachable!("only receive Replay sequences draw it"),
                }
            }
            return out;
        }
        let schedule = self.schedule(terms);
        let effective = |index: usize| schedule.iter().find(|entry| entry.event == Event::Op(index)).map(|entry| (entry.e, entry.seq)).expect("every op is scheduled");
        let ops: Vec<&Op> = self.ops().map(|(_, op)| op).collect();
        let mut out = Staged::default();
        let mut current: Snapshot = (None, None);
        for (index, op) in ops.iter().enumerate() {
            if !booked(index) {
                continue;
            }
            // Streaming: the commands booked so far, in the order they take effect, ending on.
            let mut earlier: Vec<usize> = (0..index).filter(|i| booked(*i) && !out.refused_starts.contains(i) && matches!(ops[*i], Op::Stop { .. } | Op::StartRx { .. })).collect();
            earlier.sort_by_key(|i| effective(*i));
            let mut on = true;
            for i in earlier {
                match ops[i] {
                    Op::Stop { .. } => on = false,
                    _ => on = true,
                }
            }
            match op {
                Op::Set { .. } if on => out.refused.push(index),
                Op::Set { leaf: Leaf::Frequency, v } => current.0 = Some(*v),
                Op::Set { leaf: Leaf::Gain, v } => current.1 = Some(*v),
                Op::StartRx { .. } if on => out.refused_starts.push(index),
                Op::StartRx { .. } => out.starts.push((index, current)),
                Op::Stop { .. } | Op::StopStart { .. } => {}
            }
        }
        out
    }
}

/// SplitMix64: small, seeded and the same on every platform.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % n
    }

    /// An instant up to 200 ms after T0, a multiple of 100 ns.
    fn instant(&mut self) -> i64 {
        100 * self.below(2_000_001) as i64
    }
}

/// The sequence for `seed`: two to five rounds of one to three Actions, rounds sometimes at one
/// instant, and fault instants drawn from four shared instants half the time, so that ties
/// between Actions, rounds and faults are common.
pub fn sequence(seed: u64) -> Sequence {
    let mut rng = Rng(seed);
    let class = CLASSES[rng.below(CLASSES.len() as u64) as usize];
    let shared: Vec<i64> = (0..4).map(|_| rng.instant()).collect();
    let op = |rng: &mut Rng, kind: Class| match kind {
        Class::Stop => Op::Stop { device: rng.below(4) == 0 },
        Class::Value => Op::Set { leaf: if rng.below(2) == 0 { Leaf::Frequency } else { Leaf::Gain }, v: rng.below(8) as u8 },
        _ => Op::StartRx {
            at: match rng.below(3) {
                0 => None,
                1 => Some(100 * rng.below(100_000) as i64),
                _ => Some(1_000_000 * (1 + rng.below(120)) as i64),
            },
            samples: None,
        },
    };
    // The Action kinds the class may hold; faults are drawn apart.
    let kinds: Vec<Class> = [Class::Stop, Class::StartRx, Class::Value].into_iter().filter(|kind| *kind <= class).collect();
    let mut instant = 0;
    let mut rounds: Vec<(i64, Vec<Op>)> = Vec::new();
    for _ in 0..2 + rng.below(4) {
        instant += match rng.below(3) {
            0 => 0,
            1 => 100 * rng.below(100) as i64,
            _ => 100_000 * rng.below(800) as i64,
        };
        let ops = (0..1 + rng.below(3))
            .map(|_| {
                let kind = kinds[rng.below(kinds.len() as u64) as usize];
                op(&mut rng, kind)
            })
            .collect();
        rounds.push((instant, ops));
    }
    if kinds.contains(&class) {
        let round = rng.below(rounds.len() as u64) as usize;
        let own = op(&mut rng, class);
        rounds[round].1.push(own);
    }
    let mut faults = Vec::new();
    if class >= Class::Fault {
        for _ in 0..u64::from(class == Class::Fault) + rng.below(2) {
            let fault = if rng.below(2) == 0 { Fault::Overrun } else { Fault::Sequence };
            let at = if rng.below(2) == 0 { shared[rng.below(4) as usize] } else { rng.instant() };
            faults.push((at, fault));
        }
    }
    // The Loss class always holds a loss; the Fault class half the time, so a loss with faults still pending after it is generated (#77).
    if class == Class::Loss || (class == Class::Fault && rng.below(2) == 0) {
        let at = if rng.below(2) == 0 { shared[rng.below(4) as usize] } else { rng.instant() };
        faults.push((at, Fault::Loss));
    }
    Sequence { class, rounds, faults }
}

/// The bounded sequence for `seed`: `sequence(seed)`'s sequence with `samples` attached to
/// about half its `start_rx`s by a separate draw (`seed ^ 0xB0_0D`), from 1, 2, odd values
/// 3..9 999, 10 000 and 50 000. The sum of a sequence's samples stays at most 100 000 (100 ms
/// at 1 MS/s), so every bound instant is before T0 + 0.9 s on x3xx's terms (T6). Then, from the same draw
/// (after every `samples`), every overrun and sequence error moves inside a finite segment the model plans on x3xx's terms
/// (a fault anywhere in 200 ms seldom meets one), and half of the sequences without a fault gain an overrun (rarely a sequence error) there.
pub fn bounded(seed: u64) -> Sequence {
    let mut sequence = sequence(seed);
    let mut rng = Rng(seed ^ 0xB0_0D);
    let mut sum = 0i64;
    for (_, ops) in &mut sequence.rounds {
        for op in ops {
            let Op::StartRx { samples, .. } = op else { continue };
            if rng.below(2) != 0 {
                continue;
            }
            let value = match rng.below(8) {
                0 => 1,
                1 => 2,
                2..=5 => 3 + 2 * rng.below(4_999) as i64,
                6 => 10_000,
                _ => 50_000,
            };
            if sum + value <= 100_000 {
                *samples = Some(value);
                sum += value;
            }
        }
    }
    // The finite segments x3xx's terms give the sequence (1 MS/s, L 10 ms, call 2 000, allowance 3 ms): a Provider with other terms or a larger call starts them later.
    let terms = Terms {
        t0: 0,
        root_hz: 1_000_000_000,
        stream: Stream {
            direction: Direction::Rx,
            origin: 0,
            config: Config { channels: Channels::first(1), ratio: Rational::new(1_000_000_000, 1_000_000).unwrap() },
            lead: 10_000_000,
            call: 2_000,
            allowance: 3_000_000,
        },
    };
    let windows: Vec<(i64, i64)> = sequence.bounded_model(&terms).1.plan().iter().filter_map(|s| s.bound.map(|bound| (s.origin, model::instant(s.origin, s.config.ratio, bound)))).collect();
    if !windows.is_empty() {
        if sequence.class < Class::Fault && rng.below(2) == 0 {
            sequence.faults.push((0, if rng.below(4) == 0 { Fault::Sequence } else { Fault::Overrun }));
            sequence.class = Class::Fault;
        }
        for (at, fault) in &mut sequence.faults {
            if *fault != Fault::Loss {
                let (origin, end) = windows[rng.below(windows.len() as u64) as usize];
                *at = origin + 100 * rng.below(((end - origin) / 100).max(1) as u64) as i64;
            }
        }
    }
    sequence
}

/// How a receive Replay Run ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EndMode {
    /// The Run ends in order.
    Orderly,
    /// The Run aborts.
    Abort,
    /// The Run is lost.
    Loss,
}

/// One receive Replay sequence: rounds of commands with their stream number, faults without a stream, the Run's end and the streams' links.
#[derive(Clone, PartialEq, Debug)]
pub struct ReplaySequence {
    /// The rounds in arrival order, each its instant and its `(stream, op)`.
    pub rounds: Vec<(i64, Vec<(u8, Op)>)>,
    /// The faults, each its instant and kind (`ReplaySequence`'s faults name no stream).
    pub faults: Vec<(i64, Fault)>,
    /// The Run's end: its instant and mode.
    pub end: (i64, EndMode),
    /// Whether each stream has a link (a stream without one is not read out, MR-39).
    pub linked: Vec<bool>,
}

/// The largest even `samples` the receive Replay generator draws.
pub const MAX_SMALL: i64 = 4_000;

/// One finite receive Replay segment in the generator's own timeline and readout plan (nanoseconds after T0).
#[derive(Clone, Copy, Debug)]
struct ReplaySegment {
    stream: u8,
    order: u64,
    origin: i64,
    cut: i64,
    samples: u64,
    cut_at: i64,
    recorded_to: Option<u64>,
    delivered: u64,
    readout_start: i64,
    readout_end: i64,
}

/// The readout schedule of the segments the lines plan now: booking order, `cut + 2 * w_r`, and the readout
/// time of each segment's delivered bytes (one channel, four bytes a sample).
fn replay_readout_rows(lines: &[model::RefLine], starts: &BTreeMap<u64, (usize, u64)>, terms: &ReplayTerms, delivered: Option<&BTreeMap<u64, u64>>) -> Vec<(u64, i64, i64)> {
    let mut readouts = Vec::new();
    for line in lines {
        for segment in line.plan() {
            let Some(by) = segment.by else { continue };
            let Some(c) = segment.cut else { continue };
            if c <= 0 || !starts.contains_key(&by) {
                continue;
            }
            let cut_at = model::instant(segment.origin, segment.config.ratio, c);
            let samples = delivered.and_then(|map| map.get(&by).copied()).unwrap_or(c as u64);
            let bytes = samples.saturating_mul(4);
            let dur = terms.ticks(readout_ns(&terms.readout, bytes));
            readouts.push(Readout { order: by, ready: cut_at.saturating_add(2 * terms.w_r), dur });
        }
    }
    readout_schedule(None, &readouts)
}

/// The end of the last readout of `stream`'s queued segments on `rows`, if any.
fn replay_last_end(rows: &[(u64, i64, i64)], starts: &BTreeMap<u64, (usize, u64)>, stream: usize) -> Option<i64> {
    rows.iter().rev().find(|&&(order, _, _)| starts.get(&order).is_some_and(|&(owner, _)| owner == stream)).map(|&(_, _, end)| end)
}

/// Books the rounds on the reference lines at `terms`'s receive Replay stream and returns the segments they plan, with
/// their fault-free readout schedule filled in.
fn replay_layout(rounds: &[(i64, Vec<(u8, Op)>)], linked: &[bool], terms: &ReplayTerms) -> Vec<ReplaySegment> {
    let stages = linked.len();
    let mut lines: Vec<model::RefLine> = (0..stages).map(|_| model::RefLine::off(terms.stream)).collect();
    let mut starts: BTreeMap<u64, (usize, u64)> = BTreeMap::new();
    let mut next_seq = 0u64;
    for (at, ops) in rounds {
        let receipt = terms.t0 + terms.ticks(*at);
        for &(stream, op) in ops {
            let k = stream as usize;
            // A device `Stop` stops every linked stream (RM-21); a stream's own stops that stream alone.
            if let Op::Stop { device: true } = op {
                for j in (0..stages).filter(|&j| linked[j]) {
                    lines[j].stop(next_seq, receipt, receipt, None);
                    next_seq += 1;
                }
                continue;
            }
            if !linked.get(k).copied().unwrap_or(false) {
                continue;
            }
            match op {
                Op::Stop { .. } => {
                    lines[k].stop(next_seq, receipt, receipt, None);
                    next_seq += 1;
                }
                Op::StartRx { at: offset, samples } => {
                    let Some(samples) = samples else { continue };
                    if samples < 2 || samples % 2 != 0 {
                        continue;
                    }
                    let rows = replay_readout_rows(&lines, &starts, terms, None);
                    let last_end = replay_last_end(&rows, &starts, k);
                    let ready = rx_ready(receipt, last_end, terms.w_r);
                    let at = offset.map(|ns| receipt + terms.ticks(ns));
                    if lines[k].start(next_seq, ready, receipt, at, Some(samples)).booked {
                        starts.insert(next_seq, (k, samples as u64));
                        next_seq += 1;
                    }
                }
                Op::StopStart { .. } | Op::Set { .. } => {}
            }
        }
    }
    let ratio = terms.stream.config.ratio;
    let mut segments: Vec<ReplaySegment> = Vec::new();
    for line in &lines {
        for segment in line.plan() {
            let Some(by) = segment.by else { continue };
            let Some(&(stream, samples)) = starts.get(&by) else { continue };
            let Some(cut) = segment.cut else { continue };
            if cut <= 0 {
                continue;
            }
            let cut_at = model::instant(segment.origin, ratio, cut);
            segments.push(ReplaySegment { stream: stream as u8, order: by, origin: segment.origin, cut, samples, cut_at, recorded_to: None, delivered: cut as u64, readout_start: 0, readout_end: 0 });
        }
    }
    let readouts: Vec<Readout> = segments
        .iter()
        .map(|w| {
            let bytes = w.delivered.saturating_mul(4);
            Readout { order: w.order, ready: w.cut_at.saturating_add(2 * terms.w_r), dur: terms.ticks(readout_ns(&terms.readout, bytes)) }
        })
        .collect();
    let schedule: BTreeMap<u64, (i64, i64)> = readout_schedule(None, &readouts).into_iter().map(|(order, start, end)| (order, (start, end))).collect();
    for w in &mut segments {
        if let Some(&(start, end)) = schedule.get(&w.order) {
            w.readout_start = start;
            w.readout_end = end;
        }
    }
    segments
}

/// A valid even-sampled start at the receipt (the two-stream overlap pair's one side).
fn replay_start_pair(rng: &mut Rng) -> Op {
    let samples = 2 * (1 + rng.below((MAX_SMALL / 2) as u64) as i64);
    Op::StartRx { at: None, samples: Some(samples) }
}

/// The receive Replay sequence for `seed`: 1 or 2 streams, rounds of `start_rx` and `Stop` with stream numbers, faults inside
/// the real recording windows, a Run end inside a recording, queued, readout or quiet window, and one stream sometimes without a
/// link. Its own salt, so RX-1's `sequence` and `bounded` draws stay unchanged.
pub fn replay(seed: u64) -> ReplaySequence {
    replay_at(seed, &ReplayTerms::x3xx())
}

/// The same with its windows at the rate of `terms`.
pub fn replay_at(seed: u64, terms: &ReplayTerms) -> ReplaySequence {
    let mut rng = Rng(seed ^ 0xB0_0F);
    let streams = if rng.below(100) < 40 { 2usize } else { 1 };
    // Rounds of start_rx ops; Stop slots are inserted into real windows after the start layout is known.
    let mut start_rounds: Vec<(i64, Vec<Op>)> = Vec::new();
    let mut pending_stops = 0usize;
    let mut at = 0i64;
    for round_index in 0..2 + rng.below(4) {
        at += match rng.below(4) {
            0 => 0,
            1 => 100 * rng.below(500) as i64,
            2 => 1_000_000 * rng.below(5) as i64,
            _ => 1_000_000 * rng.below(10) as i64,
        };
        let ops_count = if streams == 2 && round_index == 0 { 2 + rng.below(2) } else { 1 + rng.below(3) };
        let mut ops = Vec::new();
        for slot in 0..ops_count {
            if streams == 2 && round_index == 0 && slot < 2 {
                ops.push(replay_start_pair(&mut rng));
            } else if rng.below(100) < 20 {
                pending_stops += 1;
            } else {
                ops.push(replay_start(&mut rng));
            }
        }
        if !ops.is_empty() {
            start_rounds.push((at, ops));
        }
    }
    let total: usize = start_rounds.iter().map(|(_, ops)| ops.len()).sum();
    let reverse = streams == 2 && rng.below(100) < 30;
    let mut linked = vec![true; streams];
    if rng.below(100) < 10 {
        let k = rng.below(streams as u64) as usize;
        linked[k] = false;
    }
    let mut stream_of = Vec::with_capacity(total);
    if streams == 1 {
        stream_of.resize(total, 0u8);
    } else {
        let offset = if reverse { 1u8 } else { rng.below(2) as u8 };
        for i in 0..total {
            let mut stream = (offset + (i % 2) as u8) % 2;
            if i >= 2 && rng.below(4) == 0 {
                stream = rng.below(2) as u8;
            }
            stream_of.push(stream);
        }
    }
    let mut index = 0;
    let mut rounds: Vec<(i64, Vec<(u8, Op)>)> = Vec::with_capacity(start_rounds.len() + pending_stops);
    for (at, ops) in start_rounds {
        let mut assigned = Vec::with_capacity(ops.len());
        for op in ops {
            assigned.push((stream_of[index], op));
            index += 1;
        }
        rounds.push((at, assigned));
    }
    let ratio = terms.stream.config.ratio;
    let align = terms.readout.record_align_samples.max(1);
    let step = model::instant(0, ratio, 1).max(1);
    let mut segments = replay_layout(&rounds, &linked, terms);
    let linked_streams: Vec<u8> = (0..streams as u8).filter(|&k| linked[k as usize]).collect();
    for _ in 0..pending_stops {
        let s = if linked_streams.is_empty() { rng.below(streams as u64) as u8 } else { linked_streams[rng.below(linked_streams.len() as u64) as usize] };
        let stop = Op::Stop { device: rng.below(4) == 0 };
        let category = rng.below(100);
        if category < 30 || segments.is_empty() {
            // A Stop before the stream's first start (off from T0).
            let pos = rounds.iter().position(|(round_at, _)| *round_at >= 0).unwrap_or(0);
            rounds.insert(pos, (0, vec![(s, stop)]));
        } else if category < 70 {
            // A Stop while recording: inside a real recording window.
            let w = &segments[rng.below(segments.len() as u64) as usize];
            let k = if w.cut > 1 { 1 + rng.below((w.cut - 1) as u64) as i64 } else { 0 };
            let t = model::instant(w.origin, ratio, k);
            let pos = rounds.iter().position(|(round_at, _)| *round_at >= t).unwrap_or(rounds.len());
            rounds.insert(pos, (t, vec![(s, stop)]));
        } else {
            // A Stop while the segment is being read out.
            let w = &segments[rng.below(segments.len() as u64) as usize];
            let span = (w.readout_end - w.readout_start).max(1) as u64;
            let t = w.readout_start + rng.below(span) as i64;
            let pos = rounds.iter().position(|(round_at, _)| *round_at >= t).unwrap_or(rounds.len());
            rounds.insert(pos, (t, vec![(s, stop)]));
        }
        segments = replay_layout(&rounds, &linked, terms);
    }
    // A start received just after a readout ended, in the sweep `w_r` that follows it (RM-40): on the stream that readout belonged to.
    if !segments.is_empty() && rng.below(100) < 35 {
        let w = segments[rng.below(segments.len() as u64) as usize];
        let t = w.readout_end + rng.below(2 * terms.w_r as u64) as i64;
        let pos = rounds.iter().position(|(round_at, _)| *round_at >= t).unwrap_or(rounds.len());
        rounds.insert(pos, (t, vec![(w.stream, replay_start(&mut rng))]));
        segments = replay_layout(&rounds, &linked, terms);
    }
    let mut faults: Vec<(i64, Fault)> = Vec::new();
    // A two-stream pair: s1 is recording while s0 (stopped by its first overrun) still waits for its cut.
    let pair = if streams == 2 && rng.below(100) < 5 {
        let s0: Vec<usize> = segments.iter().enumerate().filter_map(|(i, w)| (w.stream == 0).then_some(i)).collect();
        let s1: Vec<usize> = segments.iter().enumerate().filter_map(|(i, w)| (w.stream == 1).then_some(i)).collect();
        let mut pairs = Vec::new();
        for &i0 in &s0 {
            for &i1 in &s1 {
                let (w0, w1) = (&segments[i0], &segments[i1]);
                let first = w0.origin;
                let second = w1.origin.max(first.saturating_add(step));
                if w1.origin < w0.cut_at && first < second && second < w1.cut_at && second < w0.cut_at {
                    pairs.push((i0, i1, first, second));
                }
            }
        }
        if pairs.is_empty() { None } else { Some(pairs[rng.below(pairs.len() as u64) as usize]) }
    } else {
        None
    };
    for (index, w) in segments.iter().enumerate() {
        let cut = w.cut as u64;
        if cut == 0 {
            continue;
        }
        let k_at = |k: u64| model::instant(w.origin, ratio, k as i64);
        let reserved = pair.is_some_and(|(i0, i1, _, _)| index == i0 || index == i1);
        let draw = rng.below(100);
        if !reserved {
            if draw < 1 {
                faults.push((k_at(0), Fault::Overrun));
            } else if draw < 2 {
                faults.push((k_at(1.min(cut - 1)), Fault::Overrun));
            } else if draw < 3 {
                faults.push((k_at((w.samples - 1).min(cut - 1)), Fault::Overrun));
            } else if draw < 13 {
                faults.push((k_at(rng.below(cut)), Fault::Overrun));
            }
            if rng.below(100) < 3 {
                faults.push((k_at(rng.below(cut)), Fault::Overrun));
            }
        } else {
            let _ = rng.below(100);
        }
        if rng.below(100) < 5 {
            faults.push((k_at(rng.below(cut)), Fault::Sequence));
        }
        // An overrun at the instant the segment begins or is cut: it records at its origin and not at its cut (`o <= f < c`, MR-21).
        // A segment a `Stop` cut, on two streams, is the case where the other stream can take the fault.
        let chance = if streams == 2 && (w.cut as u64) < w.samples { 35 } else { 8 };
        if rng.below(100) < chance {
            faults.push((if rng.below(2) == 0 { w.cut_at } else { w.origin }, Fault::Overrun));
        }
    }
    if rng.below(100) < 2 && pair.is_none() && !segments.is_empty() {
        let w = &segments[rng.below(segments.len() as u64) as usize];
        let k = rng.below(w.cut.max(1) as u64);
        faults.push((model::instant(w.origin, ratio, k as i64), Fault::Loss));
    }
    if let Some((_, _, first, second)) = pair {
        faults.push((first, Fault::Overrun));
        faults.push((second, Fault::Overrun));
    }
    faults.sort_by_key(|(at, _)| *at);
    // Apply the overruns to the segments as the model does: the lowest-numbered recording stream that has not stopped records.
    for &(at, fault) in &faults {
        if fault != Fault::Overrun {
            continue;
        }
        let mut target = None;
        for k in 0..streams {
            let active = segments.iter().position(|w| w.stream as usize == k && w.origin <= at && at < w.cut_at);
            if let Some(index) = active {
                if segments[index].recorded_to.is_none() {
                    target = Some(index);
                    break;
                }
            }
        }
        if let Some(index) = target {
            let k_f = model::sample_at_or_after(segments[index].origin, ratio, at).max(0) as u64;
            segments[index].recorded_to = Some(k_f);
        }
    }
    for w in &mut segments {
        w.delivered = if let Some(k_f) = w.recorded_to { (w.cut as u64).min(guaranteed_end(0, overrun_words(0, k_f, align), w.samples, true, align)) } else { w.cut as u64 };
    }
    let readouts: Vec<Readout> = segments
        .iter()
        .map(|w| {
            let bytes = w.delivered.saturating_mul(4);
            Readout { order: w.order, ready: w.cut_at.saturating_add(2 * terms.w_r), dur: terms.ticks(readout_ns(&terms.readout, bytes)) }
        })
        .collect();
    let schedule: BTreeMap<u64, (i64, i64)> = readout_schedule(None, &readouts).into_iter().map(|(order, start, end)| (order, (start, end))).collect();
    for w in &mut segments {
        if let Some(&(start, end)) = schedule.get(&w.order) {
            w.readout_start = start;
            w.readout_end = end;
        }
    }
    let end_mode = match rng.below(100) {
        0..=69 => EndMode::Orderly,
        70..=89 => EndMode::Abort,
        _ => EndMode::Loss,
    };
    let last_round = rounds.last().map_or(terms.t0, |(at, _)| terms.t0 + terms.ticks(*at));
    let last_window = segments.iter().map(|w| w.readout_end.max(w.cut_at)).max().unwrap_or(last_round).max(last_round);
    let end_at = match rng.below(4) {
        0 if !segments.is_empty() => {
            let w = &segments[rng.below(segments.len() as u64) as usize];
            let k = rng.below(w.cut.max(1) as u64);
            model::instant(w.origin, ratio, k as i64)
        }
        1 if !segments.is_empty() => {
            let w = &segments[rng.below(segments.len() as u64) as usize];
            // Half of the readouts of more than one block are ended between their blocks, or at the first block's due instant.
            let first_due = w.readout_start + terms.ticks(readout_ns(&terms.readout, 2_000 * 4));
            let first = if w.delivered > 2_000 && rng.below(100) < 50 { Some(first_due) } else { None };
            match first {
                Some(due) if rng.below(100) < 20 => due,
                Some(due) => due + rng.below((w.readout_end - due).max(1) as u64) as i64,
                None => w.readout_start + rng.below((w.readout_end - w.readout_start).max(1) as u64) as i64,
            }
        }
        2 if !segments.is_empty() => {
            let w = &segments[rng.below(segments.len() as u64) as usize];
            let span = (w.readout_start - w.cut_at).max(1) as u64;
            w.cut_at + rng.below(span) as i64
        }
        _ => last_window.saturating_add(rng.below(200_000_000) as i64),
    };
    ReplaySequence { rounds, faults, end: (end_at, end_mode), linked }
}

/// `replay_at(seed, terms)`'s sequence with half of its one-stream `Stop`s made a `stop_rx` of one of the stream's last three starts, and a `stop_rx` put behind half of its starts: at the start's receipt, in the 4 000 samples from
/// where it would begin by itself, or within 100 ms; so before it begins, while it records, in its readout or after that. Its own salt: the sequences of `replay_at` stay.
pub fn replay_stopping_one(seed: u64, terms: &ReplayTerms) -> ReplaySequence {
    let mut sequence = replay_at(seed, terms);
    let mut rng = Rng(seed ^ 0xB0_46);
    let (lead, tenth) = (terms.stream.lead, model::instant(0, terms.stream.config.ratio, 1) / 10);
    let mut later: Vec<(i64, u8)> = Vec::new();
    for (at, ops) in &mut sequence.rounds {
        for (stream, op) in ops.iter_mut() {
            match *op {
                Op::Stop { device: false } if rng.below(2) == 0 => *op = Op::StopStart { back: rng.below(3) as u8 },
                Op::StartRx { at: ahead, .. } if rng.below(2) == 0 => {
                    let begins = lead.max(ahead.unwrap_or(0));
                    later.push((*at + [0, begins + tenth * rng.below(40_000) as i64, 100_000 * rng.below(1_000) as i64][rng.below(3) as usize], *stream));
                }
                _ => {}
            }
        }
    }
    for (at, stream) in later {
        let pos = sequence.rounds.iter().position(|(round, _)| *round > at).unwrap_or(sequence.rounds.len());
        sequence.rounds.insert(pos, (at, vec![(stream, Op::StopStart { back: 0 })]));
    }
    sequence
}

fn replay_start(rng: &mut Rng) -> Op {
    let samples = match rng.below(100) {
        0..=4 => None,
        5..=7 => Some(1 + 2 * rng.below(((MAX_SMALL - 1) / 2 + 1) as u64) as i64),
        _ => Some(2 + 2 * rng.below((MAX_SMALL / 2) as u64) as i64),
    };
    let at = match rng.below(5) {
        0 => None,
        1 => Some(-100 * (1 + rng.below(100)) as i64),
        2 => Some(100 * rng.below(50_000) as i64),
        3 => Some(1_000_000 * (1 + rng.below(50)) as i64),
        _ => Some(1_000_000 * (50 + rng.below(150)) as i64),
    };
    Op::StartRx { at, samples }
}
