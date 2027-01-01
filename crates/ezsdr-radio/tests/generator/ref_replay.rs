//! RX-2's reference model of a receive Replay Run (`RefReplay`, spec 07 RM-40, spec 09 MR-46): a small independent account of what a generated `ReplaySequence` does on a radio with
//! `rx_replay`, written from the rules rather than from the Mock's state machine. It shares only the reference line (`model::RefLine`, RX-1's) with the other layers and calls nothing of
//! `ezsdr_radio::replay`: the readout time, the window `w_r`, the queue of readouts, the readiness of the next segment, the guaranteed end after an overrun, the blocks and the
//! tails are written out here, on a 1 GHz root (one tick a nanosecond) at the rate of the terms. Instants are ticks after T0.

use std::collections::BTreeMap;

use super::model::{self, RefLine};
use super::{EndMode, Fault, Op, ReplaySequence, ReplayTerms};

/// One receive packet of the Replay's path, in samples (`spp`).
const SPP: i64 = 2_032;
/// The delivery allowance the radio adds to the window, in ticks.
const ALLOWANCE: i64 = 3_000_000;
/// The length of a block the record is cut into, in samples (`BLOCK_LEN`).
const BLOCK: i64 = 2_000;

/// When an event is stamped: in the primary root (the segment has no clock yet) or in the segment's own clock (a sample index).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum At {
    /// A root tick.
    Root(i64),
    /// A sample index of the segment's SampleClock.
    Sample(i64),
}

/// One block a readout delivers: the tick of the step that publishes it, its stream, first sample and length.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Block {
    /// The publishing instant.
    pub at: i64,
    /// The stream.
    pub stream: usize,
    /// The origin of the segment it belongs to.
    pub origin: i64,
    /// Its first sample.
    pub first: i64,
    /// Its length.
    pub len: i64,
}

/// One `RX_UNREAD` or `RX_OVERFLOW` the Run reports.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Tail {
    /// The stream whose node is the source.
    pub stream: usize,
    /// `RX_UNREAD` (true) or `RX_OVERFLOW` (false).
    pub unread: bool,
    /// Its instant.
    pub at: At,
    /// The origin of the segment whose clock a sample instant is in (none for an instant in the primary root).
    pub origin: Option<i64>,
    /// Its `lost`.
    pub lost: u64,
}

/// What the model counts of a Run, for the layer's coverage.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Counts {
    /// Segments that ended at their bound.
    pub by_bound: u64,
    /// Segments a `Stop`, the Run's end or a loss cut short.
    pub by_stop: u64,
    /// Readouts that started later than their segment was ready (they waited in the queue).
    pub waited: u64,
    /// Overruns that applied.
    pub overruns: u64,
    /// Segments an overrun at `k_f = n - 1` stopped.
    pub overrun_last: u64,
    /// Overruns that found a lower stream already stopped, and applied to a higher one.
    pub after_stopped: u64,
    /// Overruns that found a running segment already stopped (none lower than a running one).
    pub second: u64,
    /// Segments with `B = 0` and a cut above 0.
    pub empty: u64,
    /// `RX_UNREAD` reported while recording, while queued, while reading.
    pub unread_recording: u64,
    /// As above, a readout that had not started.
    pub unread_queued: u64,
    /// As above, a readout in progress.
    pub unread_reading: u64,
    /// Starts booked inside the sweep after the stream's last readout ended.
    pub in_sweep: u64,
    /// Whether some pair of consecutive readouts of the queue has its streams in descending order.
    pub reversed: bool,
    /// Whether a segment booked later is cut before one booked earlier (S25: the readouts keep the booking order, not the cut order).
    pub cut_reversed: bool,
    /// Whether an unlinked stream booked a start.
    pub unlinked: bool,
    /// Whether some stream booked three or more segments.
    pub three: bool,
    /// Whether the Run ended in an abort, a loss.
    pub aborted: bool,
    /// Whether the Run ended in a device loss.
    pub lossy: bool,
    /// Starts refused for want of `samples` (or an odd one).
    pub refused: u64,
    /// Starts refused because the stream was streaming.
    pub streaming: u64,
    /// `stop_rx`s refused because the segment had reached its scheduled end, and those that ended one: before its first sample, and after.
    pub ran_out: u64,
    /// As above, before its first sample.
    pub stopped_before: u64,
    /// As above, after its first sample.
    pub stopped_running: u64,
    /// Overruns at the instant a segment began (it records at `f`: `o <= f < c`, MR-21).
    pub begin_at_fault: u64,
    /// Overruns at the instant a segment was cut (it does not record at `f`).
    pub cut_at_fault: u64,
    /// `Stop`s that removed a booking from the queue (a cut at sample 0) with a later booking still waiting behind it (RM-40: the readout is freed, and starts no earlier than the `Stop`).
    pub freed: u64,
}

/// What a Run observably does.
#[derive(Clone, PartialEq, Debug)]
pub struct Expected {
    /// The blocks published, in the order they fall due.
    pub blocks: Vec<Block>,
    /// The events the Run reports.
    pub tails: Vec<Tail>,
    /// Each stream's segment rows: the origin and the end.
    pub rows: Vec<Vec<(i64, i64)>>,
    /// The fault rows: whether applied and the `lost`.
    pub faults: Vec<(bool, u64)>,
    /// The rows' `(stream, origin)` in booking order.
    pub booking_order: Vec<(usize, i64)>,
    /// `rx_record_samples`.
    pub record_samples: u64,
    /// `rx_unread_samples`.
    pub unread_samples: u64,
    /// The instant of the device loss the Run saw, if any.
    pub lost_at: Option<i64>,
    /// The counts.
    pub counts: Counts,
}

/// A stream's booked segment: its limit `n` and the sample an overrun stopped the record at.
#[derive(Clone, Copy, Debug)]
struct Seg {
    stream: usize,
    n: i64,
    kf: Option<i64>,
}

/// A segment as the queue of readouts holds it.
#[derive(Clone, Copy, Debug)]
struct Entry {
    by: u64,
    stream: usize,
    origin: i64,
    cut: i64,
    /// Whether the cut had taken effect: the record is settled and `b` is what it recorded.
    settled: bool,
    b: i64,
    ready: i64,
    dur: i64,
}

/// The readout of `bytes` bytes in ticks: the fixed cost and the bytes at the link's rate, rounded up.
fn readout(terms: &ReplayTerms, bytes: i64) -> i64 {
    let rate = i128::from(terms.readout.rx_readout_bytes_per_s);
    terms.readout.rx_readout_fixed_ns + ((i128::from(bytes) * 1_000_000_000 + rate - 1) / rate) as i64
}

/// The guaranteed end of a record an overrun stopped at sample `kf`: the last whole pair the device had written, less the one it was writing (RM-40).
fn after_overrun(kf: i64) -> i64 {
    let words = (kf + 1) / 2;
    if words == 0 { 0 } else { 2 * (words - 1) }
}

/// The faults of a sequence as the Mock is given them: sorted by instant, a device loss ending the Run appended first.
pub fn faults_of(sequence: &ReplaySequence) -> Vec<(i64, Fault)> {
    let mut faults = sequence.faults.clone();
    if sequence.end.1 == EndMode::Loss {
        faults.push((sequence.end.0, Fault::Loss));
    }
    faults.sort_by_key(|(at, _)| *at);
    faults
}

/// The state of a Run.
struct Run<'a> {
    terms: &'a ReplayTerms,
    channels: i64,
    linked: &'a [bool],
    lines: Vec<RefLine>,
    /// Each stream's `start_rx`s as sent, `None` for one the radio refused.
    starts: Vec<Vec<Option<u64>>>,
    segs: BTreeMap<u64, Seg>,
    seq: u64,
    counts: Counts,
    /// The blocks published so far, per segment the number of them, and whether its readout is done.
    sent: BTreeMap<u64, usize>,
    done: BTreeMap<u64, bool>,
    /// The ready instants booked so far, as `(the segment last on its stream's queue, the end its readout had then)`: a cut never moves that end later (the booked ready is an upper bound).
    booked: Vec<(u64, i64)>,
    /// The instant of the latest `Stop` booked: no readout that had not started by then starts before it (RM-40: a booking a `Stop` removes held the queue until then).
    floor: i64,
    /// The starts readouts had by the time of a `Stop`, kept: a readout that has started does not move.
    started: BTreeMap<u64, i64>,
    blocks: Vec<Block>,
    tails: Vec<Tail>,
}

impl Run<'_> {
    fn ratio(&self) -> ezsdr_kernel::time::Rational {
        self.terms.stream.config.ratio
    }

    fn at(&self, origin: i64, k: i64) -> i64 {
        model::instant(origin, self.ratio(), k)
    }

    /// The receive window `w_r`: one packet and the allowance (below the 100 ms cap).
    fn w(&self) -> i64 {
        SPP * self.at(0, 1) + ALLOWANCE
    }

    /// What a segment cut at `cut` records: the cut, less what an overrun cost.
    fn recorded(&self, by: u64, cut: i64) -> i64 {
        self.segs[&by].kf.map_or(cut, |kf| cut.min(after_overrun(kf)))
    }

    /// The queue of readouts as it stands at `t`: every booked segment of a linked stream with a cut, as its stream's plan gives it. A segment whose cut fell before `t` (`strict`) or at or before
    /// it has recorded what its overrun left; any other is counted at its whole cut.
    fn entries(&self, t: i64, strict: bool) -> Vec<Entry> {
        let mut entries = Vec::new();
        for (k, line) in self.lines.iter().enumerate() {
            for segment in line.plan() {
                let (Some(by), Some(cut)) = (segment.by, segment.cut) else { continue };
                if cut <= 0 || !self.segs.contains_key(&by) || !self.linked[k] {
                    continue;
                }
                let cut_at = self.at(segment.origin, cut);
                let settled = if strict { cut_at < t } else { cut_at <= t };
                let b = if settled { self.recorded(by, cut) } else { cut };
                entries.push(Entry {
                    by,
                    stream: k,
                    origin: segment.origin,
                    cut,
                    settled,
                    b,
                    ready: self.started.get(&by).copied().unwrap_or_else(|| (cut_at + 2 * self.w()).max(self.floor)),
                    dur: readout(self.terms, b * self.channels * 4),
                });
            }
        }
        entries.sort_by_key(|entry| entry.by);
        entries
    }

    /// The readouts one at a time in booking order: each starts when the one before ended and it is ready, and ends `dur` later. Returns `(start, end)` for each entry.
    fn schedule(entries: &[Entry]) -> Vec<(i64, i64)> {
        let mut end = i64::MIN;
        entries
            .iter()
            .map(|entry| {
                let start = end.max(entry.ready);
                end = start + entry.dur;
                (start, end)
            })
            .collect()
    }

    /// The instant a `start_rx` of stream `k` received at `t` is ready: `t`, or `w_r` after the stream's last readout on the queue ends.
    fn ready(&mut self, k: usize, t: i64) -> i64 {
        let entries = self.entries(t, true);
        let times = Self::schedule(&entries);
        let last = entries.iter().zip(times).filter(|(entry, _)| entry.stream == k).map(|(entry, (_, end))| (entry.by, end)).next_back();
        match last {
            Some((by, end)) => {
                self.booked.push((by, end));
                if end <= t && t < end + self.w() {
                    self.counts.in_sweep += 1;
                }
                t.max(end + self.w())
            }
            None => t,
        }
    }

    /// The readouts' blocks that fall due before `until` (at it too when `inclusive`), each published at its due instant under the queue the lines give now. A `Stop` that removes a segment frees
    /// the ones behind it, but `release` keeps every start that had begun and floors the others at the `Stop`, so no block comes out earlier or later than its own due instant. A finished readout
    /// reports its unrecorded tail.
    fn publish(&mut self, now: i64, until: i64, inclusive: bool) {
        let entries = self.entries(until, !inclusive);
        let times = Self::schedule(&entries);
        // The queue as the cuts so far make it never ends a booked readout later than it did at its booking.
        let now_entries = self.entries(now, false);
        let actual = Self::schedule(&now_entries);
        for &(by, end) in &self.booked {
            if let Some(i) = now_entries.iter().position(|entry| entry.by == by) {
                assert!(actual[i].1 <= end, "segment {by}: the readout ends at {} after the {end} it had when its successor was booked", actual[i].1);
            }
        }
        let in_range = |at: i64| at < until || inclusive && at == until;
        for (entry, &(start, end)) in entries.iter().zip(&times) {
            if !entry.settled {
                continue;
            }
            let list = blocks_of(entry.cut, entry.b);
            let mut sent = self.sent.get(&entry.by).copied().unwrap_or(0);
            while let Some(&(first, stop)) = list.get(sent) {
                let at = start + readout(self.terms, stop * self.channels * 4);
                if !in_range(at) {
                    break;
                }
                self.blocks.push(Block { at, stream: entry.stream, origin: entry.origin, first, len: stop - first });
                sent += 1;
            }
            self.sent.insert(entry.by, sent);
            // The readout ends with its last block, or `C_r` after its start when it has none.
            if sent == list.len() && !self.done.get(&entry.by).copied().unwrap_or(false) && in_range(end) {
                self.done.insert(entry.by, true);
                if entry.b < entry.cut {
                    let at = if entry.b > 0 { At::Sample(entry.b) } else { At::Root(self.at(entry.origin, 0)) };
                    self.tails.push(Tail { stream: entry.stream, unread: false, at, origin: (entry.b > 0).then_some(entry.origin), lost: (entry.cut - entry.b) as u64 });
                }
            }
        }
    }

    /// A `Stop` is received at `t`: what would have started by `t` has started, and nothing else starts before `t` (a booking the `Stop` removes held the queue up to `t`).
    fn release(&mut self, t: i64) {
        let entries = self.entries(t, false);
        for (entry, (start, _)) in entries.iter().zip(Self::schedule(&entries)) {
            if start <= t {
                self.started.entry(entry.by).or_insert(start);
            }
        }
        self.floor = self.floor.max(t);
    }

    fn book(&mut self, t: i64, ops: &[(u8, Op)]) {
        let streams = self.lines.len();
        let stops = ops.iter().any(|(_, op)| matches!(op, Op::Stop { .. } | Op::StopStart { .. }));
        if stops {
            self.release(t);
        }
        let before: Vec<u64> = if stops { self.entries(t, false).iter().map(|entry| entry.by).collect() } else { Vec::new() };
        for &(k, op) in ops {
            let k = k as usize;
            match op {
                Op::Stop { device } => {
                    for j in if device { 0..streams } else { k..k + 1 } {
                        self.lines[j].stop(self.seq, t, t, None);
                        self.seq += 1;
                    }
                }
                // RM-46: the one it names, a start the radio refused or never had being no reason to refuse; a stream that is not read records nothing.
                Op::StopStart { back } => {
                    let Some(by) = self.starts[k].iter().rev().nth(back as usize).copied().flatten() else { continue };
                    let was = self.lines[k].plan();
                    if !self.lines[k].stop_start(by, self.seq, t) {
                        self.counts.ran_out += u64::from(self.linked[k]);
                    } else if was != self.lines[k].plan() {
                        *(if was.iter().any(|segment| segment.by == Some(by) && segment.origin >= t) { &mut self.counts.stopped_before } else { &mut self.counts.stopped_running }) += 1;
                    }
                    self.seq += 1;
                }
                Op::StartRx { at, samples } => {
                    self.starts[k].push(None);
                    // The start's parameters: `samples` is required and a multiple of the record's alignment (2).
                    let Some(n) = samples.filter(|n| *n >= 1 && n % 2 == 0) else {
                        self.counts.refused += 1;
                        continue;
                    };
                    if self.lines[k].streaming() {
                        self.counts.streaming += 1;
                        continue;
                    }
                    let ready = if self.linked[k] { self.ready(k, t) } else { t };
                    let outcome = self.lines[k].start(self.seq, ready, t, at.map(|offset| t + offset), Some(n));
                    if outcome.booked {
                        *self.starts[k].last_mut().expect("sent") = Some(self.seq);
                        if self.linked[k] {
                            self.segs.insert(self.seq, Seg { stream: k, n, kf: None });
                        } else {
                            self.counts.unlinked = true;
                        }
                        self.seq += 1;
                    }
                }
                Op::Set { .. } => {}
            }
        }
        if stops {
            let after = self.entries(t, false);
            let gone = before.iter().copied().filter(|by| after.iter().all(|entry| entry.by != *by));
            self.counts.freed += u64::from(gone.into_iter().any(|gone| after.iter().any(|entry| entry.by > gone && before.contains(&entry.by) && !self.started.contains_key(&entry.by))));
        }
    }

    /// An overrun or a sequence error at `f`: an overrun stops the lowest-numbered stream still recording at `f`; nothing else is applied. Returns the fault row.
    fn fault(&mut self, f: i64, fault: Fault) -> (bool, u64) {
        if fault != Fault::Overrun {
            return (false, 0);
        }
        let mut target = None;
        let mut stopped = false;
        let running_at = |run: &Self, k: usize| run.linked[k].then(|| run.lines[k].active_at(f, u64::MAX)).flatten().filter(|segment| segment.origin <= f);
        let running = (0..self.lines.len()).filter(|&k| running_at(self, k).is_some()).count();
        for k in 0..self.lines.len() {
            let Some(running) = self.linked[k].then(|| self.lines[k].active_at(f, u64::MAX)).flatten().filter(|segment| segment.origin <= f) else { continue };
            let by = running.by.expect("a receive Replay segment is booked");
            if self.segs[&by].kf.is_some() {
                stopped = true;
            } else {
                target = Some((k, running.origin, by, stopped));
                break;
            }
        }
        // An overrun that finds only streams its own overrun already stopped.
        self.counts.second += u64::from(stopped && target.is_none());
        let Some((hit, origin, by, after_stopped)) = target else { return (false, 0) };
        // Only a lower-numbered stream cut at `f` than the one hit shows the order: it would have been the target had it not been cut first.
        self.counts.cut_at_fault +=
            u64::from((0..hit).any(|k| self.linked[k] && self.lines[k].active_at(f, 0).is_some_and(|segment| segment.origin <= f) && self.lines[k].active_at(f, u64::MAX).is_none()));
        self.counts.begin_at_fault += u64::from(origin == f && running > 1);
        let seg = self.segs.get_mut(&by).expect("booked");
        let kf = model::sample_at_or_after(origin, self.terms.stream.config.ratio, f).min(seg.n);
        seg.kf = Some(kf);
        let lost = (seg.n - after_overrun(kf)) as u64;
        self.counts.overruns += 1;
        self.counts.overrun_last += u64::from(kf == seg.n - 1);
        self.counts.after_stopped += u64::from(after_stopped);
        (true, lost)
    }
}

/// The blocks of a segment cut at `cut` that delivered `b` samples, as `(first, stop)`: the record's blocks are `BLOCK` long from sample 0 and end at the cut; the readout clips them to `b`.
fn blocks_of(cut: i64, b: i64) -> Vec<(i64, i64)> {
    let mut blocks = Vec::new();
    let mut first = 0;
    while first < cut {
        let stop = (first + BLOCK).min(cut);
        if stop.min(b) > first {
            blocks.push((first, stop.min(b)));
        }
        first = stop;
    }
    blocks
}

/// What `sequence` does on a receive Replay radio with `channels` channels in each stream. `step_at_end`: the Run's end instant is stepped before the Run is stopped (a block due then is
/// published); otherwise the Run is stopped at that instant before its step, and a block due then is unread. A loss ending the Run is always stepped.
pub fn expect(sequence: &ReplaySequence, terms: &ReplayTerms, channels: i64, step_at_end: bool) -> Expected {
    let streams = sequence.linked.len();
    let faults = faults_of(sequence);
    let t_end = sequence.end.0;
    let (abort, loss_end) = (sequence.end.1 != EndMode::Orderly, sequence.end.1 == EndMode::Loss);
    let stepped = step_at_end || loss_end;
    let mut run = Run {
        terms,
        channels,
        linked: &sequence.linked,
        lines: (0..streams).map(|_| RefLine::off(terms.stream)).collect(),
        starts: vec![Vec::new(); streams],
        segs: BTreeMap::new(),
        seq: faults.len() as u64,
        counts: Counts::default(),
        sent: BTreeMap::new(),
        done: BTreeMap::new(),
        booked: Vec::new(),
        floor: i64::MIN,
        started: BTreeMap::new(),
        blocks: Vec::new(),
        tails: Vec::new(),
    };
    let mut now = 0;
    // The first device loss the Run reaches: the actions at or after it are refused, and nothing after it happens.
    let loss = faults.iter().position(|&(at, fault)| fault == Fault::Loss && at <= t_end);
    let horizon = loss.map_or(t_end, |index| faults[index].0);
    let mut actions: Vec<(i64, Vec<(u8, Op)>)> = Vec::new();
    for (at, ops) in &sequence.rounds {
        if *at >= t_end || loss.is_some() && *at >= horizon {
            continue;
        }
        match actions.last_mut() {
            Some((last, merged)) if last == at => merged.extend(ops.iter().copied()),
            _ => actions.push((*at, ops.clone())),
        }
    }
    let mut fault_rows: Vec<Option<(bool, u64)>> = vec![None; faults.len()];
    let mut order: Vec<usize> = Vec::new();
    let (mut next_action, mut next_fault) = (0, 0);
    while next_action < actions.len() || next_fault < faults.len() && faults[next_fault].0 <= t_end {
        let fault_first = next_fault < faults.len() && faults[next_fault].0 <= t_end && (next_action >= actions.len() || faults[next_fault].0 < actions[next_action].0);
        if !fault_first {
            let (t, ops) = actions[next_action].clone();
            run.publish(now, t, false);
            now = t;
            run.book(t, &ops);
            next_action += 1;
            continue;
        }
        let (f, fault) = faults[next_fault];
        run.publish(now, f, false);
        now = f;
        let index = next_fault;
        next_fault += 1;
        order.push(index);
        if fault == Fault::Loss {
            fault_rows[index] = Some((true, 0));
            break;
        }
        fault_rows[index] = Some(run.fault(f, fault));
    }
    let lost_at = loss.map(|_| horizon).filter(|_| order.last().is_some_and(|&index| faults[index].1 == Fault::Loss));
    // The readouts as they stood at the end, with the cut of every segment as it was planned before the end took effect.
    let eval = lost_at.unwrap_or(t_end);
    // What is due by the end goes out: up to and at the instant when it is stepped (or a loss), before it otherwise.
    let inclusive = lost_at.is_some() || stepped;
    run.publish(now, eval, inclusive);
    let pre = run.entries(eval, !inclusive);
    let times = Run::schedule(&pre);
    for (entry, &(start, _)) in pre.iter().zip(&times) {
        run.counts.waited += u64::from(entry.settled && start > entry.ready);
    }
    let published: BTreeMap<u64, i64> = pre
        .iter()
        .filter(|entry| entry.settled)
        .map(|entry| (entry.by, run.sent.get(&entry.by).copied().unwrap_or(0).checked_sub(1).map_or(0, |last| blocks_of(entry.cut, entry.b)[last].1)))
        .collect();
    let finished = run.done.clone();
    let mut tails: Vec<Tail> = Vec::new();
    // The end: an abort cuts what still records at 0; an orderly stop and a loss cut it at the instant.
    let aborts = abort && lost_at.is_none();
    for line in &mut run.lines {
        line.end(run.seq, eval, eval, aborts, aborts.then_some(0));
    }
    let mut rows = vec![Vec::new(); streams];
    let (mut record_samples, mut unread_samples) = (0u64, 0u64);
    let mut posts: Vec<Entry> = Vec::new();
    for (k, line) in run.lines.iter().enumerate() {
        for segment in line.plan() {
            let (Some(by), Some(cut)) = (segment.by, segment.cut) else { continue };
            if cut <= 0 || !run.segs.contains_key(&by) || !run.linked[k] {
                continue;
            }
            let b = run.recorded(by, cut);
            rows[k].push((segment.origin, run.at(segment.origin, cut)));
            record_samples += b as u64;
            run.counts.by_bound += u64::from(cut == run.segs[&by].n);
            run.counts.by_stop += u64::from(cut < run.segs[&by].n);
            run.counts.empty += u64::from(b == 0);
            posts.push(Entry { by, stream: k, origin: segment.origin, cut, settled: true, b, ready: 0, dur: 0 });
        }
    }
    posts.sort_by_key(|entry| entry.by);
    run.counts.reversed = posts.windows(2).any(|pair| pair[0].stream > pair[1].stream);
    run.counts.cut_reversed = posts.iter().enumerate().any(|(i, a)| posts[i + 1..].iter().any(|b| run.at(b.origin, b.cut) < run.at(a.origin, a.cut)));
    let booking_order: Vec<(usize, i64)> = posts.iter().map(|post| (post.stream, post.origin)).collect();
    run.counts.three = (0..streams).any(|k| run.segs.values().filter(|seg| seg.stream == k).count() >= 3);
    run.counts.aborted = abort;
    run.counts.lossy = lost_at.is_some();
    if !abort && lost_at.is_none() {
        // An orderly end reports what each readout still owed, stream by stream, segment by segment.
        for k in 0..streams {
            for post in posts.iter().filter(|post| post.stream == k) {
                let pre_entry = pre.iter().find(|entry| entry.by == post.by);
                if pre_entry.is_some_and(|entry| entry.settled) && finished.get(&post.by).copied().unwrap_or(false) {
                    continue;
                }
                let sent = published.get(&post.by).copied().unwrap_or(0);
                if sent > 0 {
                    run.counts.unread_reading += u64::from(post.b > sent);
                } else if pre_entry.is_some_and(|entry| entry.settled) {
                    run.counts.unread_queued += u64::from(post.b > 0);
                } else {
                    run.counts.unread_recording += u64::from(post.b > 0);
                }
                let at = |sample: i64| if sent > 0 { At::Sample(sample) } else { At::Root(run.at(post.origin, sample)) };
                if post.b > sent {
                    tails.push(Tail { stream: k, unread: true, at: at(sent), origin: (sent > 0).then_some(post.origin), lost: (post.b - sent) as u64 });
                    unread_samples += (post.b - sent) as u64;
                }
                if post.b < post.cut {
                    tails.push(Tail { stream: k, unread: false, at: at(post.b), origin: (sent > 0).then_some(post.origin), lost: (post.cut - post.b) as u64 });
                }
            }
        }
    }
    // Faults the Run did not reach are recorded at its end, by instant.
    let mut fault_list: Vec<(bool, u64)> = order.iter().map(|&index| fault_rows[index].expect("a processed fault has a row")).collect();
    let mut pending: Vec<usize> = (0..faults.len()).filter(|index| !order.contains(index)).collect();
    pending.sort_by_key(|&index| faults[index].0);
    fault_list.extend(pending.into_iter().map(|_| (false, 0)));
    let (mut blocks, mut tails) = (std::mem::take(&mut run.blocks), std::mem::take(&mut run.tails).into_iter().chain(tails).collect::<Vec<_>>());
    blocks.sort();
    tails.sort();
    Expected { blocks, tails, rows, booking_order, faults: fault_list, record_samples, unread_samples, lost_at, counts: run.counts }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The model's own boundary values, written by hand: an overrun at `k_f` leaves `2 (ceil(k_f / 2) - 1)` samples (none for `k_f` = 0, 1, 2), the readout clips its blocks to what is left, and
    /// design 02 6.3's example (A = 100, B = 78, c = 1000) leaves head 100, nothing published, 900 unrecorded.
    #[test]
    fn the_models_boundary_values() {
        for (kf, left) in [(0, 0), (1, 0), (2, 0), (3, 2), (999, 998), (1_000, 998)] {
            assert_eq!(after_overrun(kf), left, "k_f = {kf}");
        }
        assert!(blocks_of(1_000, 0).is_empty(), "an empty readout has no block");
        assert_eq!(blocks_of(5_000, 4_001), [(0, 2_000), (2_000, 4_000), (4_000, 4_001)]);
        assert_eq!(blocks_of(1_000, 78), [(0, 78)]);
        // Head 100 (A), 78 left (B), c = 1000: nothing of the readout is published, 900 are unrecorded.
        let (a, b, c) = (100, 78, 1_000);
        assert!(blocks_of(c, b).iter().all(|&(_, stop)| stop <= b) && c - a.max(b) == 900);
    }
}
