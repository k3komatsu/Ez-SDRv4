//! The reference model of the shared receive timeline (RM-16, RM-21, RM-25, v2-2): a
//! small independent line for generated sequences, written from the rules rather than
//! from `timeline`'s state machine. Only the timeline's data types are shared. `cut`, `begin`
//! and `finish` stay close to the timeline's; the T3 fixed numbers and `rm_26` check the cut and
//! the origin, T1 checks the bound order independently.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use ezsdr_kernel::stream::Direction;
use ezsdr_kernel::time::Rational;
use ezsdr_radio::timeline::{Config, Item, Kind, Segment, Stream};

/// What a `start_rx` input did: its effective instant, and whether the line accepted it
/// (a start while streaming is refused and books no item).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StartOutcome {
    /// The effective instant the Provider would fix into the item.
    pub e: i64,
    /// Whether the line took the item; false for a start refused while streaming.
    pub booked: bool,
}

/// One planned segment as the model sees it: origin, cut, configuration, the command that
/// began it, its bound while in effect, and whether its own bound ended it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RefSegment {
    /// The root tick of sample 0.
    pub origin: i64,
    /// The first sample not delivered, if it ends.
    pub cut: Option<i64>,
    /// The configuration it runs.
    pub config: Config,
    /// The command that began it, if any.
    pub by: Option<u64>,
    /// The bound of the starting command while it is in effect.
    pub bound: Option<i64>,
    /// Whether its own bound ended it (rather than a `Stop`, `End` or loss).
    pub ended_by_bound: bool,
}

impl RefSegment {
    /// The plain timeline segment with the same data.
    pub fn segment(&self) -> Segment {
        Segment { origin: self.origin, cut: self.cut, config: self.config, by: self.by, bound: self.bound }
    }
}

/// `t`'s sample at or after `t`, never before sample 0 (MR-7, RM-16), in the model's own
/// rational arithmetic.
pub fn sample_at_or_after(origin: i64, ratio: Rational, t: i64) -> i64 {
    let (num, den) = parts(ratio);
    narrow(ceil_div((i128::from(t) - i128::from(origin)) * den, num).max(0))
}

/// The root tick of sample `k`, rounded up (MR-7), in the model's own arithmetic.
pub fn instant(origin: i64, ratio: Rational, k: i64) -> i64 {
    let (num, den) = parts(ratio);
    narrow(i128::from(origin) + ceil_div(i128::from(k) * num, den))
}

fn parts(ratio: Rational) -> (i128, i128) {
    (i128::from(ratio.num()), i128::from(ratio.den()))
}

fn ceil_div(a: i128, b: i128) -> i128 {
    a.div_euclid(b) + i128::from(a.rem_euclid(b) != 0)
}

fn narrow(value: i128) -> i64 {
    i64::try_from(value).expect("the reference model's instants fit")
}

#[derive(Clone, Copy)]
struct Run {
    segment: Segment,
    refused: bool,
}

struct State {
    out: Vec<RefSegment>,
    running: Option<Run>,
    previous: Option<(i64, Config)>,
    on: bool,
    ended: Option<i64>,
    over: bool,
    /// The instant of the stopped start the line ends on: no later start takes effect before it (RM-46).
    held: Option<i64>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Key {
    time: i64,
    priority: u8,
    id: u64,
    index: usize,
    bound: bool,
}

/// The reference model's line: its stream and the items booked so far, in booking order.
#[derive(Clone, Debug)]
pub struct RefLine {
    /// The stream's terms.
    pub stream: Stream,
    items: Vec<Item>,
    /// Whether the line is on at the Run's start with a T0 segment (`false`: a receive Replay line off at T0).
    initially_on: bool,
    /// RM-46: the origins `stop_start` has fixed, by start, and the starts that begin nothing. The line under test has neither: it fixes an origin by the start's ready instant and keeps a stopped one as a refused one.
    fixed: BTreeMap<u64, i64>,
    stopped: BTreeSet<u64>,
}

impl RefLine {
    /// A stream with no item booked.
    pub fn new(stream: Stream) -> RefLine {
        RefLine { stream, items: Vec::new(), initially_on: true, fixed: BTreeMap::new(), stopped: BTreeSet::new() }
    }

    /// A receive Replay stream with no item booked: off at T0, with no segment at T0 and no previous cut.
    pub fn off(stream: Stream) -> RefLine {
        RefLine { stream, items: Vec::new(), initially_on: false, fixed: BTreeMap::new(), stopped: BTreeSet::new() }
    }

    /// The items booked so far, in booking order.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The model's `command_instant` (RM-25, v2-2): `at` or `now`, never before the receive
    /// stream's start or the bound end of the segment the line ends on.
    pub fn command_instant(&self, at: Option<i64>, now: i64) -> i64 {
        let floor = if self.stream.direction == Direction::Rx { self.stream.origin.max(self.bound_end().unwrap_or(i64::MIN)) } else { i64::MIN };
        at.unwrap_or(now).max(now).max(floor)
    }

    /// Whether the line after all booked items is streaming (RM-21): on, holding a channel,
    /// and on a running segment with no bound.
    pub fn streaming(&self) -> bool {
        let state = self.sweep(&self.items);
        state.on && !self.stream.config.channels.is_empty() && state.running.as_ref().is_none_or(|run| run.segment.bound.is_none())
    }

    /// The instant the running segment's bound ends the line, when it ends on with a bound
    /// (a refused segment included), with nothing after the last item's effective time applied.
    /// Only the item's `e` is fixed at booking; the origin is recomputed by RM-25 (v2-2').
    pub fn bound_end(&self) -> Option<i64> {
        let state = self.sweep(&self.items);
        if state.held.is_some() {
            return state.held;
        }
        let run = state.running?;
        let bound = run.segment.bound?;
        Some(instant(run.segment.origin, run.segment.config.ratio, bound))
    }

    /// Books a `Stop` at `now`, knowing `delivered`.
    pub fn stop(&mut self, seq: u64, ready: i64, now: i64, delivered: Option<i64>) {
        self.items.push(Item { e: now, seq, ready, delivered, refused: false, kind: Kind::Stop });
    }

    /// Books an `End` (`Provider::stop` or a loss) at `now`.
    pub fn end(&mut self, seq: u64, ready: i64, now: i64, abort: bool, delivered: Option<i64>) {
        self.items.push(Item { e: now, seq, ready, delivered, refused: false, kind: Kind::End { abort } });
    }

    /// Books a `start_rx` at its receipt `now` with requested `at` and `bound`, or refuses
    /// it while streaming; returns its fixed effective instant and whether it was booked.
    pub fn start(&mut self, seq: u64, ready: i64, now: i64, at: Option<i64>, bound: Option<i64>) -> StartOutcome {
        let e = self.command_instant(at, now);
        if self.streaming() {
            return StartOutcome { e, booked: false };
        }
        self.items.push(Item { e, seq, ready, delivered: None, refused: false, kind: Kind::Start { bound } });
        StartOutcome { e, booked: true }
    }

    /// Marks item `seq` refused (a device configuration refusal); false when no such item is booked.
    pub fn refuse(&mut self, seq: u64) -> bool {
        let Some(item) = self.items.iter_mut().find(|item| item.seq == seq) else { return false };
        item.refused = true;
        true
    }

    /// RM-46: a `stop_rx` received at `now` as `seq` ends the segment of the start `start` alone: cut there when the start has taken effect, else never begun; its origin and the next one's stay. False when it ran to its bound.
    pub fn stop_start(&mut self, start: u64, seq: u64, now: i64) -> bool {
        let plan = self.plan();
        let Some(at) = plan.iter().position(|segment| segment.by == Some(start)) else { return true };
        if let Some(cut) = plan[at].cut {
            if !plan[at].ended_by_bound {
                return true;
            }
            if instant(plan[at].origin, plan[at].config.ratio, cut) <= now {
                return false;
            }
        }
        self.fixed.extend(plan[at..].iter().take(2).filter_map(|segment| Some((segment.by?, segment.origin))));
        if self.items.iter().any(|item| item.seq == start && item.e > now) {
            self.stopped.insert(start);
        } else {
            self.stop(seq, now, now, None);
        }
        true
    }

    fn sweep(&self, items: &[Item]) -> State {
        sweep(self, items)
    }

    /// The plan after every booked item, with a running bounded segment shown cut at its bound.
    pub fn plan(&self) -> Vec<RefSegment> {
        finish(self.sweep(&self.items), &self.stream, None)
    }

    /// What the items before `(t, seq)` have made by `t`: a running bounded segment is cut at
    /// its bound only when its bound's instant is at or before `t`.
    pub fn made(&self, origin: i64, config: Config, t: i64, seq: u64) -> Option<RefSegment> {
        let made: Vec<Item> = self.items.iter().filter(|item| (item.e, item.seq) < (t, seq)).copied().collect();
        finish(self.sweep(&made), &self.stream, Some(t)).into_iter().find(|segment| segment.origin == origin && segment.config == config)
    }

    /// The segments the items before `before` ended (what a prune at `before` hands back).
    pub fn handed(&self, before: i64) -> Vec<RefSegment> {
        let early: Vec<Item> = self.items.iter().filter(|item| item.e < before).copied().collect();
        self.sweep(&early).out
    }

    /// The running segment just before the item at `(t, seq)`, after every bound due at or
    /// before `t` has cut it: a refused segment is not a real running segment.
    pub fn active_at(&self, t: i64, seq: u64) -> Option<RefSegment> {
        let before: Vec<Item> = self.items.iter().filter(|item| (item.e, item.seq) < (t, seq)).copied().collect();
        let mut state = self.sweep(&before);
        if let Some(run) = state.running {
            if let Some(bound) = run.segment.bound {
                let at = instant(run.segment.origin, run.segment.config.ratio, bound);
                if at <= t {
                    let mut segment = run.segment;
                    segment.cut = Some(bound);
                    state.previous = Some((at, segment.config));
                    state.on = false;
                    if !run.refused {
                        state.out.push(RefSegment { origin: segment.origin, cut: segment.cut, config: segment.config, by: segment.by, bound: segment.bound, ended_by_bound: true });
                    }
                    state.running = None;
                }
            }
        }
        state.running.filter(|run| !run.refused).map(|run| RefSegment {
            origin: run.segment.origin,
            cut: None,
            config: run.segment.config,
            by: run.segment.by,
            bound: run.segment.bound,
            ended_by_bound: false,
        })
    }
}

fn sweep(line: &RefLine, items: &[Item]) -> State {
    let RefLine { stream, initially_on, .. } = *line;
    let stream = &stream;
    let config = stream.config;
    let running = (initially_on && !config.channels.is_empty()).then_some(Run { segment: Segment { origin: stream.origin, cut: None, config, by: None, bound: None }, refused: false });
    let mut state = State { out: Vec::new(), running, previous: None, on: initially_on, ended: None, over: false, held: None };
    let mut sorted: Vec<Item> = items.to_vec();
    sorted.sort_by_key(|item| (item.e, item.seq));
    let mut heap: BinaryHeap<Reverse<Key>> = BinaryHeap::new();
    for (index, item) in sorted.iter().enumerate() {
        heap.push(Reverse(Key { time: item.e, priority: 1, id: item.seq, index, bound: false }));
    }
    let receive = stream.direction == Direction::Rx;
    let mut left = sorted.len();
    while left > 0 {
        if state.over {
            break;
        }
        let Key { id, index, bound: is_bound, .. } = heap.pop().expect("items remain").0;
        if is_bound {
            let active = state.running.as_ref().is_some_and(|run| run.segment.bound.is_some() && run.segment.by == Some(id));
            if active {
                let run = state.running.take().expect("the active segment runs");
                let bound = run.segment.bound.expect("the active segment has a bound");
                let at = instant(run.segment.origin, run.segment.config.ratio, bound);
                let mut segment = run.segment;
                segment.cut = Some(bound);
                state.previous = Some((at, segment.config));
                state.on = false;
                if !run.refused {
                    state.out.push(RefSegment { origin: segment.origin, cut: segment.cut, config: segment.config, by: segment.by, bound: segment.bound, ended_by_bound: true });
                }
            }
            continue;
        }
        left -= 1;
        let item = sorted[index];
        if state.ended.is_some_and(|end| item.ready >= end) {
            continue;
        }
        // Every command that takes effect after a stopped start's own instant is behind it, or a `Stop` or an end.
        if receive {
            state.held = None;
        }
        match item.kind {
            Kind::End { abort } if receive => {
                let finite = state.running.as_ref().is_some_and(|run| run.segment.bound.is_some());
                cut(&mut state, stream, &item, abort);
                state.on &= !finite;
                state.over = true;
            }
            Kind::End { .. } => state.ended = state.ended.or(Some(item.e)),
            Kind::Stop if receive && state.on => {
                state.on = false;
                cut(&mut state, stream, &item, false);
            }
            Kind::Start { .. } if receive && !state.on && line.stopped.contains(&item.seq) => {
                let origin = line.fixed[&item.seq];
                (state.previous, state.held) = (Some((origin, config)), Some(origin));
            }
            Kind::Start { bound } if receive && !state.on => {
                state.on = true;
                if !config.channels.is_empty() {
                    let mut segment = begin(&state, stream, &item, config, bound);
                    segment.origin = line.fixed.get(&item.seq).copied().unwrap_or(segment.origin);
                    if let Some(bound) = bound {
                        let at = instant(segment.origin, segment.config.ratio, bound);
                        heap.push(Reverse(Key { time: at, priority: 0, id: item.seq, index: 0, bound: true }));
                    }
                    state.running = Some(Run { segment, refused: item.refused });
                }
            }
            Kind::Stop | Kind::StopStart(_) | Kind::Start { .. } => {}
        }
    }
    state
}

fn cut(state: &mut State, stream: &Stream, item: &Item, abort: bool) {
    let Some(run) = state.running.take() else { return };
    let refused = run.refused;
    let mut segment = run.segment;
    let cut = if refused {
        sample_at_or_after(segment.origin, segment.config.ratio, item.e)
    } else {
        match (abort, item.delivered) {
            (true, Some(delivered)) => delivered.max(0),
            (_, delivered) => sample_at_or_after(segment.origin, segment.config.ratio, item.e).max(delivered.unwrap_or(i64::MIN)),
        }
    };
    debug_assert!(segment.bound.is_none_or(|bound| cut <= bound), "a cut stays at or before the segment's bound");
    segment.bound = None;
    segment.cut = Some(cut);
    let at = instant(segment.origin, segment.config.ratio, cut);
    state.previous = Some((at, segment.config));
    if !refused && (cut > 0 || stream.direction != Direction::Rx) {
        state.out.push(RefSegment { origin: segment.origin, cut: segment.cut, config: segment.config, by: segment.by, bound: segment.bound, ended_by_bound: false });
    }
}

fn begin(state: &State, stream: &Stream, item: &Item, config: Config, bound: Option<i64>) -> Segment {
    let lead = i128::from(stream.lead);
    let mut earliest = i128::from(item.e);
    let mut ready = i128::from(item.ready);
    if let Some((cut, old)) = state.previous {
        let cut = i128::from(cut);
        earliest = earliest.max(cut + lead);
        let (num, den) = parts(old.ratio);
        let call = i128::from(stream.call).checked_mul(num).expect("the reference model's call fits");
        ready = ready.max(cut + ceil_div(call, den) + i128::from(stream.allowance));
    }
    earliest = earliest.max(ready + lead);
    let (num, _) = parts(config.ratio);
    let origin = narrow(ceil_div(earliest, num) * num);
    if let Some(bound) = bound {
        let _ = instant(origin, config.ratio, bound);
    }
    Segment { origin, cut: None, config, by: Some(item.seq), bound }
}

fn finish(mut state: State, stream: &Stream, horizon: Option<i64>) -> Vec<RefSegment> {
    if let (Some(run), Some(end)) = (state.running, state.ended) {
        if run.segment.origin >= end {
            state.running = Some(run);
            let item = Item { e: run.segment.origin, seq: 0, ready: run.segment.origin, delivered: None, refused: false, kind: Kind::Stop };
            cut(&mut state, stream, &item, false);
        }
    }
    if let Some(run) = state.running.take() {
        let mut segment = run.segment;
        let mut ended_by_bound = false;
        if let Some(bound) = segment.bound {
            let at = instant(segment.origin, segment.config.ratio, bound);
            if horizon.is_none_or(|t| at <= t) {
                segment.cut = Some(bound);
                ended_by_bound = true;
            }
        }
        if !run.refused {
            let ended = ended_by_bound && segment.bound.is_some() && segment.cut == segment.bound;
            state.out.push(RefSegment { origin: segment.origin, cut: segment.cut, config: segment.config, by: segment.by, bound: segment.bound, ended_by_bound: ended });
        }
    }
    state.out
}
