//! VH-8's first layer (spec 22): MockRadio against `ezsdr_radio::timeline` on generated
//! sequences. Step 1 gates only the classes where MockRadio already equals the timeline
//! and prints every other divergence, which lists today's issues mechanically; step 2
//! gates every class.

use ezsdr_kernel::spec::Scalar;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use ezsdr_kernel::binding::{AdmissionCheckRegistry, Binding, Violation};
use ezsdr_kernel::event::{Action, ActionId, EventCollector, EventSource, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, ModuleId, ResourceId, RunId};
use ezsdr_kernel::module_api::{ActionReceiver, ActionSubmitter, AttachedPort, Endpoint, ModuleErrorKind, ModuleRef, Pacing, PrepareContext, ProfileRef, Provider, Requested, Role, Version};
use ezsdr_kernel::plan::Fragment;
use ezsdr_kernel::policy::{EventKindRegistry, Policy};
use ezsdr_kernel::spec::{Constraint, Ident, Key, Namespace, Value};
use ezsdr_kernel::stream::{BackPressure, BlockFlags, BlockHeader, BlockRef, DataLink, Direction, DropCarry, PublishOutcome};
use ezsdr_kernel::time::{ClockDomain, ClockRegistry, Duration, EpochRef, ManualTimeAuthority, Rational, RelativeBudget, TimePoint};
use ezsdr_mock_radio::MockRadio;
use ezsdr_radio::timeline::{Channels, Config, Item, Kind, Line, Lines, Segment, Stream, StreamKey};
use generator::{Class, Entry, Event, Fault, Leaf, Op, Sequence, Staged, Terms};

#[path = "../../ezsdr-radio/tests/generator/mod.rs"]
mod generator;

const ROOT: ClockDomainId = ClockDomainId::local(7);
const T0: i64 = 2_000_000_000;
/// The Run is stepped to T0 + 1 s; a sequence's rounds, `at`s and faults fall within T0 + 0.4 s.
const HORIZON: i64 = T0 + 1_000_000_000;
const MS: i64 = 1_000_000;

/// Divergences from the timeline still printed, by profile and class; every other field
/// of every class is asserted.
const DIVERGENT: &[(&str, Class, &[&str])] = &[];

fn divergent(profile: &str, class: Class) -> &'static [&'static str] {
    DIVERGENT.iter().find(|(p, c, _)| *p == profile && *c == class).map_or(&[], |(_, _, fields)| fields)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum LayoutOp {
    Stop {
        device: bool,
        stream: Option<u32>,
    },
    StartRx {
        stream: u32,
        at: Option<i64>,
        /// `radio.rx.samples`: the finite segment's bound (RX-1).
        samples: Option<i64>,
    },
    /// A receive value of stream 0's channel 0 (RM-21).
    Set {
        leaf: Leaf,
        v: u8,
    },
}

#[derive(Clone, PartialEq, Debug)]
struct LayoutSequence {
    class: Class,
    rounds: Vec<(i64, Vec<LayoutOp>)>,
    faults: Vec<(i64, Fault)>,
    /// The generator's op index of each layout op, in order: a generated `Stop` or `start_rx` expands over both streams.
    source: Vec<usize>,
}

impl LayoutSequence {
    fn ops(&self) -> impl Iterator<Item = (i64, &LayoutOp)> {
        self.rounds.iter().flat_map(|(at, ops)| ops.iter().map(move |op| (*at, op)))
    }
}

fn direction_index(direction: Direction) -> usize {
    usize::from(direction == Direction::Tx)
}

/// Expands the generator's `Stop` and `start_rx` over both receive streams of the layout.
fn layout_sequence(sequence: &Sequence) -> LayoutSequence {
    let mut rounds = Vec::new();
    let mut source = Vec::new();
    let mut index = 0;
    for (at, ops) in &sequence.rounds {
        let mut layout_ops = Vec::new();
        for op in ops {
            let before = layout_ops.len();
            match *op {
                Op::StopStart { .. } => unreachable!("only receive Replay sequences draw it"),
                Op::Stop { device: true } => layout_ops.push(LayoutOp::Stop { device: true, stream: None }),
                Op::Stop { device: false } => {
                    for stream in 0..2 {
                        layout_ops.push(LayoutOp::Stop { device: false, stream: Some(stream) });
                    }
                }
                Op::StartRx { at, samples } => {
                    for stream in 0..2 {
                        layout_ops.push(LayoutOp::StartRx { stream, at, samples });
                    }
                }
                Op::Set { leaf, v } => layout_ops.push(LayoutOp::Set { leaf, v }),
            }
            source.extend(std::iter::repeat_n(index, layout_ops.len() - before));
            index += 1;
        }
        rounds.push((*at, layout_ops));
    }
    LayoutSequence { class: sequence.class, rounds, faults: sequence.faults.clone(), source }
}

/// Stream 0's `start_rx` takes its effective instant from the generator's reference model, which floors it at the end of a bound (RM-25, v2-2); stream 1 holds no channel, so nothing floors it.
fn layout_schedule(profile: &str, sequence: &LayoutSequence, generated: &Sequence) -> Vec<Entry> {
    let terms = terms(profile, Direction::Rx, Channels::first(0));
    let modelled = generated.schedule(&terms_of_stream_0(profile));
    let mut entries: Vec<_> = sequence
        .faults
        .iter()
        .enumerate()
        .map(|(index, (at, _))| {
            let e = terms.t0 + terms.ticks(*at);
            Entry { e, seq: index as u64, receipt: e, event: Event::Fault(index) }
        })
        .collect();
    // A `Stop` takes effect at its receipt, a `start_rx` at its `at` or its receipt.
    for (index, (round, op)) in sequence.ops().enumerate() {
        let receipt = terms.t0 + terms.ticks(round);
        let e = match op {
            LayoutOp::StartRx { stream: 0, .. } => modelled.iter().find(|entry| entry.event == Event::Op(sequence.source[index])).expect("every generated op is scheduled").e,
            LayoutOp::StartRx { at: Some(ns), .. } => receipt + terms.ticks(*ns),
            _ => receipt,
        };
        entries.push(Entry { e, seq: (sequence.faults.len() + index) as u64, receipt, event: Event::Op(index) });
    }
    entries.sort_by_key(|entry| (entry.e, entry.seq));
    entries
}

/// What layer 1 observes: per-stream SampleClocks, blocks with stream/clock/channel count,
/// refused Actions, fault rows, and non-loss errors.
type BlockRecord = (u32, usize, i64, u32, u16, BlockFlags, Option<u64>);

#[derive(PartialEq, Debug, Default)]
struct Record {
    rx_clocks: Vec<(u32, i64, Option<i64>)>,
    tx_clocks: Vec<(u32, i64, Option<i64>)>,
    blocks: Vec<BlockRecord>,
    rejected: usize,
    faults: Vec<(String, bool, u64)>,
    error: Option<String>,
    /// Receive stream 0's segments, each its origin and the `(frequency, gain)` of channel 0 it began with (RM-21).
    starts: Vec<(i64, (f64, f64))>,
    /// The Run's own `(frequency, gain)` of channel 0, read from the Mock's first receive row; not compared.
    initial: (f64, f64),
}

impl Record {
    /// Prints each differing field, a list from its first difference on.
    fn show(&self, observed: &Record) {
        fn from<T: std::fmt::Debug + PartialEq>(name: &str, a: &[T], b: &[T]) {
            if a != b {
                let first = a.iter().zip(b).position(|(a, b)| a != b).unwrap_or(a.len().min(b.len())).saturating_sub(1);
                eprintln!(
                    "{name} from {first} (lengths {}, {}):\n  expected {:?}\n  observed {:?}",
                    a.len(),
                    b.len(),
                    &a[first.min(a.len())..(first + 4).min(a.len())],
                    &b[first.min(b.len())..(first + 4).min(b.len())]
                );
            }
        }
        from("rx_clocks", &self.rx_clocks, &observed.rx_clocks);
        from("tx_clocks", &self.tx_clocks, &observed.tx_clocks);
        from("blocks", &self.blocks, &observed.blocks);
        from("faults", &self.faults, &observed.faults);
        from("starts", &self.starts, &observed.starts);
        eprintln!("rejected {} {}, error {:?} {:?}", self.rejected, observed.rejected, self.error, observed.error);
    }

    fn diverged(&self, other: &Record) -> Vec<&'static str> {
        [
            ("rx_clocks", self.rx_clocks == other.rx_clocks),
            ("tx_clocks", self.tx_clocks == other.tx_clocks),
            ("blocks", self.blocks == other.blocks),
            ("rejected", self.rejected == other.rejected),
            ("faults", self.faults == other.faults),
            ("starts", self.starts == other.starts),
            ("error", self.error == other.error),
        ]
        .into_iter()
        .filter(|(_, same)| !same)
        .map(|(field, _)| field)
        .collect()
    }
}

/// A profile's timeline terms; `x3xx` with VH-4's ready term (one receive call of
/// 2 000 samples and 3 ms of delivery allowance).
fn terms(profile: &str, direction: Direction, channels: Channels) -> Terms {
    let (lead, call, allowance) = if profile == "ideal" { (0, 0, 0) } else { (ezsdr_radio::x3xx::timing().rx_start_lead_ns, 2_000, 3 * MS) };
    // The transmit clock starts at `arm`, at 0 (RM-25); the receive clock at T0.
    let origin = if direction == Direction::Rx { T0 } else { 0 };
    let config = Config { channels, ratio: Rational::new(1_000_000_000, 1_000_000).unwrap() };
    Terms { t0: T0, root_hz: 1_000_000_000, stream: Stream { direction, origin, config, lead, call, allowance } }
}

/// RM-17's bound G + w in this file's root ticks (1 GHz, 1 MS/s): G = 140 000 000 and w = 4 996 000 (one 1 996-sample packet plus the 3 ms allowance), literals pinned by
/// `rm_17_the_restart_bound_is_the_gap_plus_the_receive_wait`; `ideal`'s profile has none.
fn restart_gap(profile: &str) -> i64 {
    if profile == "ideal" { 0 } else { 144_996_000 }
}

/// Stream 0 holds receive channel 0 (the layout's first member), so the reference model books and floors its receive segments.
fn terms_of_stream_0(profile: &str) -> Terms {
    terms(profile, Direction::Rx, Channels::first(1))
}

fn line_key(direction: Direction, stream: u32) -> StreamKey {
    (direction, stream)
}

fn initial_lines(profile: &str) -> Lines {
    let initial = [[Some(0), None], [Some(0), None]];
    let mut lines = Lines::new();
    for direction in [Direction::Rx, Direction::Tx] {
        for stream in 0..2 {
            let members = initial[direction_index(direction)];
            let channels = members.iter().enumerate().fold(Channels::first(0), |set, (channel, member)| if *member == Some(stream) { set.with(channel as u32) } else { set });
            lines.insert(line_key(direction, stream), Line::new(terms(profile, direction, channels).stream));
        }
    }
    lines
}

/// Per field, how many sequences show it and the first seed that does.
type Divergences = BTreeMap<&'static str, (usize, u64)>;

#[test]
fn rm_26_the_timeline_against_mockradio() {
    // `EZSDR_TIMELINE_SEED=<seed>` prints that sequence's two records side by side.
    let shown: Option<u64> = std::env::var("EZSDR_TIMELINE_SEED").ok().and_then(|seed| seed.parse().ok());
    let mut summary: BTreeMap<(&str, Class), (usize, Divergences)> = BTreeMap::new();
    let mut failed = Vec::new();
    // The second 300 seeds are the bounded sequences (RX-1): `start_rx` with `radio.rx.samples` on the Mock itself.
    let mut bounded_seen = [0usize; 3];
    for run_index in 0..1_300u64 {
        let (seed, is_bounded) = if run_index < 1_000 { (run_index, false) } else { (run_index - 1_000, true) };
        let profile = if seed % 2 == 0 { "ideal" } else { "x3xx" };
        let generated = if is_bounded { generator::bounded(seed) } else { generator::sequence(seed) };
        let sequence = layout_sequence(&generated);
        let observed = run(profile, &sequence);
        let (expected, shapes) = expect(profile, &sequence, &generated, observed.initial);
        if is_bounded {
            // Test plan §6.1: every origin and cut of the bounded sequence's plan falls before the rig's horizon, so a bound is never cut short by it.
            let rx_terms = terms_of_stream_0(profile);
            for segment in ezsdr_radio::timeline::plan(&rx_terms.stream, &generated.items(&rx_terms)).unwrap() {
                assert!(segment.origin < HORIZON && segment.cut.is_none_or(|cut| segment.instant(cut).unwrap() < HORIZON), "seed {seed}: {segment:?} reaches the horizon");
            }
            bounded_seen[0] += usize::from(shapes.ended_at_bound);
            bounded_seen[1] += usize::from(shapes.queued);
            bounded_seen[2] += usize::from(shapes.fault_inside);
        }
        let diverged = observed.diverged(&expected);
        if shown == Some(seed) {
            eprintln!("seed {seed}, {profile}: {sequence:?}");
            expected.show(&observed);
        }
        let printed = |field: &&str| divergent(profile, sequence.class).contains(field);
        let gated: Vec<_> = diverged.iter().filter(|field| !printed(field)).collect();
        if !gated.is_empty() {
            failed.push(format!("seed {seed}{}, {profile}, {:?}: {gated:?}", if is_bounded { " (bounded)" } else { "" }, sequence.class));
        }
        if is_bounded {
            continue;
        }
        let (count, fields) = summary.entry((profile, sequence.class)).or_default();
        *count += 1;
        for field in diverged {
            fields.entry(field).or_insert((0, seed)).0 += 1;
        }
    }
    // VH-8: today's divergences per class, each field with how many sequences show it and
    // the first seed that does; a listed field no sequence shows any more is named.
    for ((profile, class), (count, fields)) in &summary {
        let equal: Vec<_> = divergent(profile, *class).iter().filter(|field| !fields.contains_key(*field)).collect();
        eprintln!("layer 1, {profile}, {class:?}: {count} sequences; printed {fields:?}; listed but equal {equal:?}");
    }
    eprintln!("layer 1, bounded: ended at its bound, a segment after one that ended at its bound, a fault inside a finite segment: {bounded_seen:?}");
    for (count, least, what) in
        [(bounded_seen[0], 30, "a segment ended at its bound"), (bounded_seen[1], 10, "a segment after one that ended at its bound"), (bounded_seen[2], 10, "a fault inside a finite segment")]
    {
        assert!(count >= least, "the bounded sequences no longer show {what} in {least} runs: {count}");
    }
    assert!(failed.is_empty(), "{} sequences differ (EZSDR_TIMELINE_SEED=<seed> shows one), the first: {:#?}", failed.len(), &failed[..failed.len().min(20)]);
}

fn book(lines: &mut Lines, stream: StreamKey, entry: &Entry, kind: Kind) {
    lines
        .book(stream, Item { e: entry.e, seq: entry.seq, ready: entry.receipt, delivered: None, refused: false, kind })
        .unwrap_or_else(|error| panic!("timeline refused {stream:?} at {}: {error:?}", entry.e));
}

fn active_rx(lines: &Lines, entry: &Entry) -> Vec<(u32, Option<u64>)> {
    (0..2)
        .filter_map(|stream| {
            let line = lines.line(line_key(Direction::Rx, stream))?;
            line.plan.iter().find_map(|planned| {
                line.made(planned.origin, planned.config, entry.e, entry.seq)
                    .unwrap_or_else(|error| panic!("timeline fault query failed for {stream}: {error:?}"))
                    .filter(|segment| segment.cut.is_none() && segment.origin <= entry.e && !segment.config.channels.is_empty())
                    .map(|segment| (stream, segment.by))
            })
        })
        .collect()
}

fn book_operation(lines: &mut Lines, entry: &Entry, op: LayoutOp) {
    match op {
        LayoutOp::Stop { device: true, .. } => {
            for direction in [Direction::Rx, Direction::Tx] {
                for stream in 0..2 {
                    book(lines, line_key(direction, stream), entry, Kind::Stop);
                }
            }
        }
        LayoutOp::Stop { device: false, stream: Some(stream) } => book(lines, line_key(Direction::Rx, stream), entry, Kind::Stop),
        LayoutOp::Stop { device: false, stream: None } => unreachable!(),
        LayoutOp::StartRx { stream, samples, .. } => book(lines, line_key(Direction::Rx, stream), entry, Kind::Start { bound: samples }),
        // A value changes no line: staging is not the timeline (RM-21).
        LayoutOp::Set { .. } => {}
    }
}

/// The timeline's account of each layout stream, with applied rows, refusals, blocks and faults.
fn expect(profile: &str, sequence: &LayoutSequence, generated: &Sequence, initial: (f64, f64)) -> (Record, Shapes) {
    let schedule = layout_schedule(profile, sequence, generated);
    let mut lines = initial_lines(profile);
    let mut record = Record::default();
    let mut fault_rows = Vec::new();
    let loss_at = schedule.iter().find(|entry| matches!(entry.event, Event::Fault(index) if sequence.faults[index].1 == Fault::Loss)).map(|entry| entry.e);

    // RM-21 as the generator's oracle reads it: a `Set` or a `start_rx` while streaming is refused, a start takes the values staged before it.
    let rx_terms = terms_of_stream_0(profile);
    let receipts = generated.schedule(&rx_terms);
    let staged: Staged = generated.staged(&rx_terms, |index| receipts.iter().find(|e| e.event == Event::Op(index)).is_some_and(|e| loss_at.is_none_or(|loss| e.receipt < loss)));

    // Actions received before a loss have already booked their lines, even when their later
    // effective instant is cancelled by that loss. Actions received at or after it do not.
    let op_entries: Vec<_> = (0..sequence.ops().count()).map(|index| schedule.iter().find(|entry| entry.event == Event::Op(index)).copied().unwrap()).collect();
    for (index, (_, op)) in sequence.ops().enumerate() {
        let entry = op_entries[index];
        if loss_at.is_some_and(|loss| entry.receipt >= loss) {
            continue;
        }
        // A generated `start_rx` the oracle refuses is refused by stream 0, the stream holding channel 0, and books no line. Stream 1 holds no channel,
        // so it never streams: it accepts the start and carries nothing out (RM-21, UR-26), and its line takes the item as before.
        if matches!(op, LayoutOp::StartRx { stream: 0, .. }) && staged.refused_starts.contains(&sequence.source[index]) {
            record.rejected += 1;
            continue;
        }
        book_operation(&mut lines, &entry, *op);
    }

    let mut lost_device = false;
    for entry in &schedule {
        match entry.event {
            Event::Fault(fault_index) => {
                let kind = sequence.faults[fault_index].1;
                if lost_device {
                    fault_rows.push((entry.e, entry.seq, kind, false, None, Vec::new()));
                    continue;
                }
                let active = active_rx(&lines, entry);
                if kind == Fault::Loss {
                    fault_rows.push((entry.e, entry.seq, kind, true, None, active));
                    for direction in [Direction::Rx, Direction::Tx] {
                        for stream in 0..2 {
                            book(&mut lines, line_key(direction, stream), entry, Kind::End { abort: false });
                        }
                    }
                    lost_device = true;
                } else {
                    let selected = active.first().map(|(stream, _)| *stream);
                    fault_rows.push((entry.e, entry.seq, kind, selected.is_some(), selected, active));
                }
            }
            Event::Op(_) => {
                // An Action received at or after a loss is refused; one received before it booked, whenever it takes effect.
                if loss_at.is_some_and(|loss| entry.receipt >= loss) {
                    record.rejected += 1;
                    continue;
                }
            }
        }
    }

    record.rejected += staged.refused.len();
    let snapshots: BTreeMap<usize, generator::Snapshot> = staged.starts.iter().copied().collect();
    let gap = restart_gap(profile);
    let mut injected = BTreeMap::new();
    for stream in 0..2 {
        let segments = &lines.line(line_key(Direction::Rx, stream)).unwrap().plan;
        for segment in segments.iter().filter(|segment| !segment.config.channels.is_empty()) {
            let clock_index = record.rx_clocks.iter().filter(|(number, _, _)| *number == stream).count();
            let faults: Vec<_> = fault_rows
                .iter()
                .filter_map(|(at, seq, kind, applied, selected, active)| {
                    if *applied && active.contains(&(stream, segment.by)) { Some((*at, *seq, if *kind != Fault::Loss && *selected == Some(stream) { Some(*kind) } else { None })) } else { None }
                })
                .collect();
            let mut blocks = Vec::new();
            receive(stream, clock_index, segment, &faults, gap, &mut blocks, &mut injected);
            if !blocks.is_empty() {
                record.rx_clocks.extend(clocks(stream, std::slice::from_ref(segment)));
                record.blocks.extend(blocks);
            }
        }
    }
    // Stream 0's segments a start began, with the values that start took: the Run's own (`initial`, from the Mock's effective configuration)
    // for a leaf the oracle holds none for.
    for segment in &lines.line(line_key(Direction::Rx, 0)).unwrap().plan {
        let snapshot = segment.by.map_or((None, None), |by| snapshots.get(&sequence.source[(by as usize) - sequence.faults.len()]).copied().unwrap_or((None, None)));
        record.starts.push((segment.origin, (snapshot.0.map_or(initial.0, |v| Leaf::Frequency.value(v)), snapshot.1.map_or(initial.1, |v| Leaf::Gain.value(v)))));
    }
    for stream in 0..2 {
        let segments: Vec<_> = lines.line(line_key(Direction::Tx, stream)).unwrap().plan.iter().filter(|segment| !segment.config.channels.is_empty()).copied().collect();
        record.tx_clocks.extend(clocks(stream, &segments));
    }
    // What the sequence shows of the bound (RX-1), for the coverage asserts: stream 0's segments only, as it holds the channel.
    let plan0 = &lines.line(line_key(Direction::Rx, 0)).unwrap().plan;
    let shapes = Shapes {
        ended_at_bound: plan0.iter().any(|s| s.ends_at_bound() && record.rx_clocks.iter().any(|(stream, origin, _)| *stream == 0 && *origin == s.origin)),
        queued: plan0.windows(2).any(|pair| pair[0].ends_at_bound() && record.rx_clocks.iter().any(|(stream, origin, _)| *stream == 0 && *origin == pair[1].origin)),
        fault_inside: fault_rows.iter().any(|(_, _, kind, applied, selected, active)| {
            *kind != Fault::Loss && *applied && *selected == Some(0) && active.iter().any(|(stream, by)| *stream == 0 && plan0.iter().any(|s| s.by == *by && s.bound.is_some()))
        }),
    };
    record.faults = fault_rows
        .into_iter()
        .map(|(_, seq, kind, applied, _, _)| {
            let lost = if applied { injected.get(&seq).copied().unwrap_or(0) } else { 0 };
            (name(kind).to_owned(), applied, lost)
        })
        .collect();
    (record, shapes)
}

/// What a bounded sequence shows of the bound, in the timeline's account.
#[derive(Default)]
struct Shapes {
    /// A segment ended at its bound and ran.
    ended_at_bound: bool,
    /// A segment follows one that ended at its bound and ran.
    queued: bool,
    /// A fault hit a finite segment before its bound.
    fault_inside: bool,
}

/// MR-12's blocks of one receive segment up to the horizon, cut by its faults as MR-20,
/// MR-21 and MR-22 say; records each fault's `k_g − k_f` by its arrival order.
fn receive(stream: u32, clock: usize, segment: &Segment, faults: &[(i64, u64, Option<Fault>)], gap: i64, blocks: &mut Vec<BlockRecord>, injected: &mut BTreeMap<u64, u64>) {
    const BLOCK: i64 = 2_000;
    let k = |t: i64| segment.sample_at_or_after(t).unwrap();
    let end = segment.cut.unwrap_or(i64::MAX);
    // MR-14: a block is published once its last sample's exact instant is in the past.
    let (num, den) = (segment.config.ratio.num() as i64, segment.config.ratio.den() as i64);
    let published = |stop: i64| segment.origin + (stop - 1) * num / den < HORIZON;
    let mut faults = faults.iter().peekable();
    let (mut next, mut flags, mut lost) = (0, BlockFlags::NONE, None::<u64>);
    loop {
        let fault_k = faults.peek().map(|(f, _, _)| k(*f));
        let stop = (next + BLOCK).min(end).min(fault_k.unwrap_or(i64::MAX));
        if stop > next {
            if !published(stop) {
                return;
            }
            blocks.push((stream, clock, next, (stop - next) as u32, segment.config.channels.count() as u16, flags, lost));
            (next, flags, lost) = (stop, BlockFlags::NONE, None);
            continue;
        }
        let Some((f, seq, fault)) = faults.next() else { return };
        let kf = k(*f).max(next);
        let Some(fault) = fault else {
            next = kf;
            continue;
        };
        let kg = match fault {
            Fault::Overrun => k(f + gap).max(kf),
            Fault::Sequence => kf + BLOCK,
            Fault::Loss => return,
        };
        injected.insert(*seq, (kg - kf) as u64);
        if kg > kf {
            flags = flags | BlockFlags::GAP_BEFORE | if *fault == Fault::Overrun { BlockFlags::RESTARTED } else { BlockFlags::SEQ_DISCONTINUITY };
            lost = Some(lost.unwrap_or(0) + (kg - kf) as u64);
        }
        // The cursor is not clamped to the cut: a fault after a cut-short gap adds only the samples beyond the earlier restart (MR-21).
        next = kg;
    }
}

/// Each stream's SampleClocks as `(stream, origin, ended)`.
fn clocks(stream: u32, segments: &[Segment]) -> Vec<(u32, i64, Option<i64>)> {
    segments.iter().map(|s| (stream, s.origin, s.cut.map(|k| s.instant(k).unwrap()))).collect()
}

fn name(fault: Fault) -> &'static str {
    match fault {
        Fault::Overrun => "rx_overflow",
        Fault::Sequence => "rx_sequence_error",
        Fault::Loss => "device_lost",
    }
}

// ---------------------------------------------------------------- the Run

#[derive(Default)]
struct Queue(Mutex<VecDeque<Action>>);

impl ActionReceiver for Queue {
    fn recv(&self) -> Option<ezsdr_kernel::module_api::Dispatched> {
        self.0.lock().unwrap().pop_front().map(|action| {
            let node = node_of(&action);
            ezsdr_kernel::module_api::Dispatched::new(ActionId(1), action, node)
        })
    }
}

struct NoSubmitter;
impl ActionSubmitter for NoSubmitter {
    fn submit(&self, _action: Action) -> Result<ActionId, Vec<Violation>> {
        Ok(ActionId(1))
    }
}

/// Keeps every block's header and nothing else.
#[derive(Default)]
struct Headers(Mutex<Vec<BlockHeader>>);

impl DataLink for Headers {
    fn publish(&self, block: BlockRef) -> PublishOutcome {
        self.0.lock().unwrap().push(block.header().clone());
        PublishOutcome::Accepted
    }
    fn receive(&self) -> Option<(BlockRef, DropCarry)> {
        None
    }
    fn drops(&self) -> u64 {
        0
    }
    fn take_drop_carry(&self) -> DropCarry {
        DropCarry::default()
    }
    fn policy(&self) -> BackPressure {
        BackPressure::DropOldest
    }
}

fn key(name: &str) -> Key {
    Key::parse(name).unwrap()
}

fn rid(name: &str) -> ResourceId {
    ResourceId::parse(name).unwrap()
}

/// A resource target written as the node path the test resolves it to: the double plays
/// KC-23 with `matched` the identity, `<resource>[/<path>]` (spec 27).
fn tgt(path: &str) -> Target {
    let (resource, rest) = path.split_once('/').unwrap_or((path, ""));
    Target::Resource { resource: Ident::parse(resource).unwrap(), path: rest.to_owned() }
}

/// The node KC-23 resolves a test target to: the same path.
fn node_of(action: &Action) -> Option<ResourceId> {
    match action.target()? {
        Target::Resource { resource, path } if path.is_empty() => Some(ResourceId::parse(resource.as_str()).unwrap()),
        Target::Resource { resource, path } => Some(ResourceId::parse(&format!("{resource}/{path}")).unwrap()),
        _ => None,
    }
}

fn node_src(path: &str) -> EventSource {
    EventSource::Node { node: ResourceId::parse(path).unwrap() }
}

/// Runs the layout operations at their round instants, then steps to the horizon.
fn run(profile: &str, sequence: &LayoutSequence) -> Record {
    let module = ModuleRef { id: ModuleId::parse("ezsdr.radio.mock").unwrap(), version: Version::new(2, 0, 0) };
    let (version, rx, tx) = if profile == "x3xx" {
        (Version::new(0, 1, 0), Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("0:B:ubx:0")]), Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("0:B:ubx:0")]))
    } else {
        (Version::new(2, 0, 0), Value::from(2), Value::from(2))
    };
    let selector = BTreeMap::from([(Ident::parse("id").unwrap(), Value::from("mock".to_owned())), (Ident::parse("rx").unwrap(), rx), (Ident::parse("tx").unwrap(), tx)]);
    let binding = Binding { module: module.clone().into(), selector, profile: Some(ProfileRef { name: profile.to_owned(), version }.into()), feed: None };
    let mut mock = MockRadio::from_binding(&binding).unwrap();
    let clocks = Arc::new(ClockRegistry::new());
    clocks.register(ClockDomain::root(ROOT, Rational::new(1_000_000_000, 1).unwrap(), EpochRef::Arbitrary { set_by: "test".to_owned() })).unwrap();
    let auth = Arc::new(ManualTimeAuthority::new(clocks.clone(), ROOT, &[], Pacing::FreeRunning).unwrap());
    let mut kinds = EventKindRegistry::new();
    let mut registry = ezsdr_kernel::module_api::ModuleRegistry::new();
    let mut checks = AdmissionCheckRegistry::new();
    ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).unwrap();
    ezsdr_sim::register(&mut registry, &mut checks, &mut kinds).unwrap();
    let all = kinds.kinds();
    let pairs: Vec<_> = ["mock", "mock/rx/s0", "mock/rx/s1", "mock/tx/s0", "mock/tx/s1"].iter().flat_map(|s| all.iter().map(move |k| (node_src(s), k.clone()))).collect();
    let events = Arc::new(EventCollector::new(&pairs, &all, 4096, &Policy::default()).decoding(&kinds));
    let actions = Arc::new(Queue::default());
    let links = [Arc::new(Headers::default()), Arc::new(Headers::default())];
    let faults: Vec<_> = sequence.faults.iter().map(|(at, fault)| serde_json::json!({ "at_ns": at, "fault": name(*fault), "target": "radio" })).collect();
    let constraints = [("radio.rx.c0.stream", Scalar::from(0)), ("radio.tx.c0.stream", Scalar::from(0))].map(|(name, value)| (key(name), Constraint::Eq { value }));
    let ctx = {
        let mut ctx = PrepareContext::testing(EventSource::Node { node: rid("mock") }, auth.clone(), clocks.clone(), events, actions.clone(), Arc::new(NoSubmitter));
        ctx.run = RunId::from_string("timeline".to_owned());
        ctx.environment = Arc::new(BTreeMap::from([(Namespace::parse("sim.faults").unwrap(), serde_json::json!(faults))]));
        ctx.inputs = Arc::new(BTreeMap::<ContentHash, Arc<[u8]>>::new());
        ctx.links = (0..2).map(|stream| AttachedPort::new(Ident::parse("radio").unwrap(), Ident::parse(&format!("rx{stream}")).unwrap(), Endpoint::StreamOut(links[stream].clone()))).collect();
        ctx.host_budget = RelativeBudget::new(Duration::new(ClockDomainId::HOST_MONOTONIC, 5_000_000_000)).unwrap();
        ctx
    };
    let fragment = Fragment {
        id: Ident::parse("radio").unwrap(),
        instance: module,
        role: Role::Provider,
        content: serde_json::json!({ "selector": {}, "requested": Requested { resource: rid("mock"), constraints: constraints.into_iter().collect() } }),
    };
    let report = mock.prepare(&fragment, ctx).unwrap();
    mock.arm().unwrap();
    mock.start(Some(TimePoint::new(ROOT, T0))).unwrap();
    let mut error = None;
    let mut step = |mock: &mut MockRadio, tick: i64| {
        auth.advance_to(TimePoint::new(ROOT, tick)).unwrap();
        match mock.step(TimePoint::new(ROOT, tick)) {
            Err(e) if e.kind != ModuleErrorKind::DeviceLost => error = error.take().or(Some(e.message)),
            _ => {}
        }
    };
    for (round, ops) in &sequence.rounds {
        for op in ops {
            let mut queue = actions.0.lock().unwrap();
            queue.push_back(match *op {
                LayoutOp::Stop { device: true, .. } => Action::Stop { target: Some(tgt("mock")) },
                LayoutOp::Stop { device: false, stream: Some(stream) } => Action::Stop { target: Some(tgt(&format!("mock/rx/s{stream}"))) },
                LayoutOp::Stop { device: false, stream: None } => unreachable!(),
                LayoutOp::StartRx { stream, at, samples } => Action::Command {
                    target: tgt(&format!("mock/rx/s{stream}")),
                    ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
                    verb: Ident::parse("start_rx").unwrap(),
                    params: samples.map(|n| BTreeMap::from([(key(ezsdr_radio::RX_SAMPLES), Value::from(n))])).unwrap_or_default(),
                    at: at.map(|ns| ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(ROOT, T0 + round + ns))),
                },
                LayoutOp::Set { leaf, v } => Action::UpdateParameter {
                    target: tgt("mock"),
                    key: key(match leaf {
                        Leaf::Frequency => "radio.rx.c0.frequency_hz",
                        Leaf::Gain => "radio.rx.c0.gain_db",
                    }),
                    value: Value::num(leaf.value(v)).unwrap(),
                    class: ezsdr_kernel::module_api::UpdateClass::Cold,
                    at: None,
                },
            });
        }
        step(&mut mock, T0 + round);
    }
    step(&mut mock, HORIZON);
    let records = clocks.sample_clock_records();
    let section = |name: &str| mock.instance().sections[&Namespace::parse(&format!("ezsdr.radio.mock.{name}")).unwrap()].clone();
    let rows = |name: &str| section(name).as_array().unwrap().clone();
    let clocks_of = |direction: &str, stream: u32| -> Vec<(u32, i64, Option<i64>)> {
        let name = format!("mock/{direction}/s{stream}");
        records.iter().filter(|r| r.stream() == Some(&rid(&name))).map(|r| (stream, r.origin.ticks_in(ROOT).unwrap(), r.ended_at.map(|t| t.ticks_in(ROOT).unwrap()))).collect()
    };
    let mut rx_clocks = Vec::new();
    let mut tx_clocks = Vec::new();
    let mut blocks = Vec::new();
    for stream in 0..2 {
        let name = format!("mock/rx/s{stream}");
        let domains: Vec<_> = records.iter().filter(|r| r.stream() == Some(&rid(&name))).map(|r| r.domain).collect();
        rx_clocks.extend(clocks_of("rx", stream));
        blocks.extend(links[stream as usize].0.lock().unwrap().iter().map(|h| {
            let clock = domains.iter().position(|d| *d == h.first_sample_time.domain()).unwrap();
            (stream, clock, h.first_sample_time.ticks_in(h.first_sample_time.domain()).unwrap(), h.len, h.channels, h.flags, h.lost)
        }));
        tx_clocks.extend(clocks_of("tx", stream));
    }
    let rx_clocks_of_stream_0: Vec<i64> = records.iter().filter(|r| r.stream() == Some(&rid("mock/rx/s0"))).map(|r| r.origin.ticks_in(ROOT).unwrap()).collect();
    let values_of = |row: &serde_json::Value| (row["values"]["c0"]["frequency_hz"].as_f64().unwrap(), row["values"]["c0"]["gain_db"].as_f64().unwrap());
    let segment_rows: Vec<_> = rows("segments").into_iter().filter(|row| row["direction"] == "rx" && row["stream"] == 0).collect();
    let initial = |name: &str| -> f64 {
        match report.effective.get(&key(name)) {
            Some(Value::Scalar(Scalar::Num(number))) => number.get(),
            other => panic!("the Mock's effective configuration names no number for {name}: {other:?}"),
        }
    };
    Record {
        rx_clocks,
        tx_clocks,
        blocks,
        rejected: rows("rejected").len(),
        faults: rows("faults").iter().map(|r| (r["fault"].as_str().unwrap().to_owned(), r["applied"].as_bool().unwrap(), r["lost"].as_u64().unwrap())).collect(),
        error,
        starts: segment_rows
            .iter()
            .map(|row| (row["origin"]["ticks"].as_i64().unwrap(), values_of(row)))
            .filter(|(origin, _)| rx_clocks_of_stream_0.contains(origin))
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .collect(),
        initial: (initial("radio.rx.c0.frequency_hz"), initial("radio.rx.c0.gain_db")),
    }
}
