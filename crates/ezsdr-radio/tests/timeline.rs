//! RM-25: `ezsdr_radio::timeline`, RM-16, RM-21 and RM-25 computed once (spec 22, VH-7),
//! and its invariants over VH-8's generated sequences.

mod generator;

use std::collections::BTreeMap;

use ezsdr_kernel::id::ResourceId;
use ezsdr_kernel::stream::Direction;
use ezsdr_kernel::time::Rational;
use ezsdr_radio::replay::{Readout, guaranteed_end, overrun_words, readout_ns, readout_schedule, rx_ready};
use ezsdr_radio::timeline::{Channels, Config, Item, Kind, Line, Lines, Segment, Stream, command_instant, decided_at, lattice, plan};
use ezsdr_radio::{Addressed, addressed, stream_target};
use generator::{CLASSES, Terms};

/// Root ticks per millisecond on the 1 GHz root.
const MS: i64 = 1_000_000;

fn config(channels: u16, rate: u64) -> Config {
    Config { channels: Channels::first(u32::from(channels)), ratio: Rational::new(1_000_000_000, rate).unwrap() }
}

/// The set of the given channel numbers.
fn channels(numbers: &[u32]) -> Channels {
    numbers.iter().fold(Channels::first(0), |set, number| set.with(*number))
}

/// A configuration of `numbers` at `rate` samples per second.
fn set_config(numbers: &[u32], rate: u64) -> Config {
    Config { channels: channels(numbers), ratio: Rational::new(1_000_000_000, rate).unwrap() }
}

/// A stream at 1 MS/s from 0 with a 50 ms lead and no receive call (Appendix C's terms).
fn stream(direction: Direction, channels: u16) -> Stream {
    Stream { direction, origin: 0, config: config(channels, 1_000_000), lead: 50 * MS, call: 0, allowance: 0 }
}

/// A receive stream of `numbers` at `rate`, from 0, with a 50 ms lead and no call.
fn rx_stream(numbers: &[u32], rate: u64) -> Stream {
    Stream { direction: Direction::Rx, origin: 0, config: set_config(numbers, rate), lead: 50 * MS, call: 0, allowance: 0 }
}

fn item(e: i64, seq: u64, ready: i64, kind: Kind) -> Item {
    Item { e, seq, ready, delivered: None, refused: false, kind }
}

fn refused(item: Item) -> Item {
    Item { refused: true, ..item }
}

fn delivered(sample: i64, item: Item) -> Item {
    Item { delivered: Some(sample), ..item }
}

fn segments(stream: &Stream, items: &[Item]) -> Vec<(i64, Option<i64>)> {
    plan(stream, items).unwrap().iter().map(|s| (s.origin, s.cut.map(|k| s.instant(k).unwrap()))).collect()
}

/// A line's planned segments as `(origin, cut instant)`.
fn planned(line: &Line) -> Vec<(i64, Option<i64>)> {
    line.plan.iter().map(|segment| (segment.origin, segment.cut.map(|k| segment.instant(k).unwrap()))).collect()
}

/// What a pruned line plans as one that keeps every item: the segments its prunes handed back, followed by its plan (#145).
fn planned_with(history: &[Segment], line: &Line) -> Vec<(i64, Option<i64>)> {
    history.iter().chain(&line.plan).map(|segment| (segment.origin, segment.cut.map(|k| segment.instant(k).unwrap()))).collect()
}

/// The line booked with the items that take effect by `t`: what the public plan and `streaming()`
/// say at `t` (RM-25).
fn prefix(stream: &Stream, items: &[Item], t: i64) -> Line {
    let mut line = Line::new(*stream);
    for item in items.iter().filter(|item| item.e <= t) {
        line.book(*item).unwrap();
    }
    line
}

#[test]
fn rm_26_a_receive_stream_takes_the_receive_start_lead_and_a_transmit_line_has_none() {
    // RM-4, RM-25: a receive stream's new segment uses `radio.timing.rx_start_lead_ns`; a
    // transmit stream has no start lead (note 47 stage 4).
    let timing = ezsdr_radio::TimingEnvelope { min_timed_command_lead_ns: 0, startup_latency_ns: 0, overflow_restart_gap_ns: 0, rx_start_lead_ns: 50 * MS, tx_in_flight_ns: 0 };
    assert_eq!(ezsdr_radio::timeline::start_lead_ns(&timing), 50 * MS);

    // A `start_rx` after a `Stop` starts its lead after that cut, at 1 MS/s.
    let direction = Direction::Rx;
    let stream = Stream { direction, origin: 0, config: config(1, 1_000_000), lead: ezsdr_radio::timeline::start_lead_ns(&timing), call: 0, allowance: 0 };
    assert_eq!(segments(&stream, &[item(1_000 * MS, 0, 1_000 * MS, Kind::Stop), item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None })]), [(0, Some(1_000 * MS)), (1_050 * MS, None)]);
}

#[test]
fn rm_15_later_bound_combines_the_current_and_handed_front() {
    use ezsdr_radio::timeline::later_bound;

    assert_eq!(later_bound(10, None), 10);
    assert_eq!(later_bound(10, Some(9)), 10);
    assert_eq!(later_bound(10, Some(10)), 10);
    assert_eq!(later_bound(10, Some(11)), 11);
}

#[test]
fn rm_25_a_receive_successor_adds_one_call_and_allowance_before_lead() {
    let cut = 10 * MS;
    for (lead, expected) in [(3 * MS, cut + 26 * MS), (50 * MS, cut + 73 * MS)] {
        let stream = Stream { lead, call: 20_000, allowance: 3 * MS, ..rx_stream(&[0], 1_000_000) };
        assert_eq!(segments(&stream, &[item(cut, 1, cut, Kind::Stop), item(cut, 2, cut, Kind::Start { bound: None })]), [(0, Some(cut)), (expected, None)], "lead {lead}");
    }
}

#[test]
fn rm_25_a_receive_origin_with_a_fractional_call_rounds_once_to_the_grid() {
    // Three MS/s: one sample is 1000/3 ns, so the call term is ceil(1000/3) = 334 ns, and the
    // lattice step is 1000 ns. The origin is ceil(16 000 334 / 1000) * 1000 = 16 001 000; a
    // dropped call term, a dropped allowance, a dropped lead and a floor each give another value.
    let cut = 10 * MS;
    let stream = Stream { lead: 3 * MS, call: 1, allowance: 3 * MS, ..rx_stream(&[0], 3_000_000) };
    assert_eq!(segments(&stream, &[item(cut, 1, cut, Kind::Stop), item(cut, 2, cut, Kind::Start { bound: None })]), [(0, Some(cut)), (16_001_000, None)]);
}

#[test]
fn rm_15_late_front_applies_each_late_policy() {
    use ezsdr_kernel::id::ClockDomainId;
    use ezsdr_kernel::stream::{LateOutcome, LatePolicy};
    use ezsdr_kernel::time::Duration;
    use ezsdr_radio::timeline::late_policy_front_outcome;

    let late_by = Duration::new(ClockDomainId::HOST_MONOTONIC, 2);
    assert_eq!(late_policy_front_outcome(LatePolicy::RejectAtPlan, 9, 10, Some(11), |_| Ok::<_, ()>(late_by)).unwrap(), Some(LateOutcome::PlanViolation { late_by }));
    assert_eq!(
        late_policy_front_outcome(LatePolicy::SendAsapAndFlag, 9, 10, Some(11), |ticks| if ticks == 2 { Ok(late_by) } else { Err(()) }).unwrap(),
        Some(LateOutcome::SendAsap { late_by }),
        "late by the target to the front"
    );
    assert_eq!(late_policy_front_outcome(LatePolicy::SendAsapAndFlag, 9, 10, Some(11), |_| Ok::<_, ()>(late_by)).unwrap(), Some(LateOutcome::SendAsap { late_by }));
    assert_eq!(late_policy_front_outcome(LatePolicy::DropAndFlag, 9, 10, Some(11), |_| Ok::<_, ()>(late_by)).unwrap(), Some(LateOutcome::Drop { late_by }));
    assert_eq!(late_policy_front_outcome(LatePolicy::DropAndFlag, 11, 10, Some(11), |_| Ok::<_, ()>(late_by)).unwrap(), None, "equality with the front is on time");
    assert_eq!(late_policy_front_outcome(LatePolicy::DropAndFlag, 9, 11, Some(10), |_| Ok::<_, ()>(late_by)).unwrap(), None, "a front at or before the ordinary bound adds no lateness");
    assert_eq!(late_policy_front_outcome(LatePolicy::DropAndFlag, 9, 10, Some(10), |_| Ok::<_, ()>(late_by)).unwrap(), None, "a front at the ordinary bound adds no lateness");
}

#[test]
fn rm_21_a_channel_set_holds_each_channel_number_once() {
    let set = channels(&[0, 3, 63]);
    assert_eq!(set.count(), 3);
    assert_eq!(set.iter().collect::<Vec<_>>(), [0, 3, 63]);
    for (channel, held) in [(0, true), (1, false), (3, true), (62, false), (63, true), (64, false)] {
        assert_eq!(set.contains(channel), held, "channel {channel}");
    }
    assert_eq!(set.with(3), set, "a channel is held at most once");
    assert_ne!(set, channels(&[0, 3, 62]), "as many channels, another set");
}

#[test]
fn rm_25_the_lattice_instant_is_the_first_multiple_of_the_numerator_at_or_after() {
    // 400 kS/s on 1 GHz is 2 500 ticks a sample; 3 MS/s is 1 000/3, its lattice 1 000.
    for (rate, t, expected) in [(400_000, 0, 0), (400_000, 1, 2_500), (400_000, 2_500, 2_500), (400_000, 2_501, 5_000), (400_000, -1, 0), (3_000_000, 1, 1_000)] {
        assert_eq!(lattice(t, config(1, rate).ratio).unwrap(), expected, "{t} at {rate}");
    }
}

#[test]
fn rm_14_a_burst_is_decided_no_earlier_than_the_lead_before_its_clock_s_origin() {
    assert_eq!(decided_at(100, 50, 10), 100);
    assert_eq!(decided_at(0, 50, 10), 40);
    assert_eq!(decided_at(0, i64::MIN, 10), 0);
}

#[test]
fn rm_25_a_planned_segment_is_found_by_origin_and_configuration_and_names_its_command() {
    let rx = stream(Direction::Rx, 1);
    let mut line = Line::new(rx);
    line.book(item(1_000 * MS, 5, 1_000 * MS, Kind::Stop)).unwrap();
    // RM-25: `made(t, seq)` is what the items before `(t, seq)` made: not the item at it.
    let cut = |seq| line.made(0, rx.config, 1_000 * MS, seq).unwrap().unwrap().cut;
    assert_eq!((cut(5), cut(6)), (None, Some(1_000_000)));
    line.book(item(1_000 * MS, 7, 1_000 * MS, Kind::Start { bound: None })).unwrap();
    assert_eq!(line.segment(1_050 * MS, rx.config).map(|segment| segment.by), Some(Some(7)));
    assert_eq!(line.segment(7 * MS, rx.config), None);
    assert!(line.names(7), "the restart began with command 7");
    assert!(!line.names(5), "the Stop began no segment");
}

#[test]
fn rm_29_an_instance_s_lines_are_held_and_booked_per_stream() {
    let (rx0, tx0, rx1) = ((Direction::Rx, 0), (Direction::Tx, 0), (Direction::Rx, 1));
    let rx = Line::new(stream(Direction::Rx, 1));
    let tx = Line::new(stream(Direction::Tx, 1));
    let second = Line::new(stream(Direction::Rx, 2));
    let mut lines = Lines::new();
    assert_eq!(lines.line(rx0), None);
    lines.insert(rx0, second.clone());
    lines.insert(tx0, tx.clone());
    lines.insert(rx1, second.clone());
    lines.insert(rx0, rx.clone());
    assert_eq!((lines.line(rx0), lines.line(tx0), lines.line(rx1)), (Some(&rx), Some(&tx), Some(&second)), "a later insert replaces that stream's line only");

    assert_eq!(lines.book(rx1, item(1_000 * MS, 0, 1_000 * MS, Kind::Stop)), Ok(1_000 * MS));
    assert_eq!(lines.book(rx1, item(2_000 * MS, 1, 2_000 * MS, Kind::Start { bound: None })), Ok(2_000 * MS));
    assert_eq!((lines.line(rx0), lines.line(tx0)), (Some(&rx), Some(&tx)), "booked on rx1 alone");
    assert_eq!(lines.refuse(rx1, 9), Ok(false), "no such command");
    assert_eq!(lines.refuse(rx1, 1), Ok(true));
    assert_eq!(lines.line(rx1).unwrap().plan.len(), 1, "the refused segment is in no plan");
    let handed = lines.prune_stream(rx1, 1_500 * MS);
    assert_eq!(handed.iter().map(|segment| (segment.origin, segment.cut)).collect::<Vec<_>>(), [(0, Some(1_000_000))]);
}

#[test]
fn rm_26_the_timeline_cases() {
    let rx = stream(Direction::Rx, 1);
    let tx = stream(Direction::Tx, 1);
    let case = |name: &str, stream: &Stream, items: &[Item], expected: &[(i64, Option<i64>)]| {
        assert_eq!(segments(stream, items), expected, "{name}");
    };
    // Appendix C's cases that survive the removal of Run-time changes, at 1 MS/s on a 1 GHz root
    // with a 50 ms lead.
    case("a second Stop keeps the first end (VG-1)", &rx, &[item(1_000 * MS, 0, 1_000 * MS, Kind::Stop), item(2_000 * MS, 1, 2_000 * MS, Kind::Stop)], &[(0, Some(1_000 * MS))]);
    case(
        "a start that arrived first, at 2 s, restarts after a Stop at 1 s",
        &rx,
        &[item(2_000 * MS, 0, 500 * MS, Kind::Start { bound: None }), item(1_000 * MS, 1, 1_000 * MS, Kind::Stop)],
        &[(0, Some(1_000 * MS)), (2_000 * MS, None)],
    );
    case(
        "stop(); start() restarts a lead after the cut",
        &rx,
        &[item(1_000 * MS, 0, 1_000 * MS, Kind::Stop), item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None })],
        &[(0, Some(1_000 * MS)), (1_050 * MS, None)],
    );
    case("start(); stop() does not restart", &rx, &[item(1_000 * MS, 0, 1_000 * MS, Kind::Start { bound: None }), item(1_000 * MS, 1, 1_000 * MS, Kind::Stop)], &[(0, Some(1_000 * MS))]);
    case("an off-lattice Stop rounds up (#33)", &rx, &[item(1_000 * MS + 1, 0, 1_000 * MS + 1, Kind::Stop)], &[(0, Some(1_000 * MS + 1_000))]);

    // RM-16, RM-25: a cut is never before sample 0. A Stop that reaches a restart before it begins
    // cuts it at its origin with no sample: the segment is left out, and the next start's lead
    // follows that origin (1 050 ms), not the Stop's instant.
    case("a Stop at the Run's start leaves a receive stream no segment", &rx, &[item(0, 0, 0, Kind::Stop)], &[]);
    case(
        "a Stop before a restart begins leaves it out, and the next start follows its origin",
        &rx,
        &[
            item(1_000 * MS, 0, 1_000 * MS, Kind::Stop),
            item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None }),
            item(1_020 * MS, 2, 1_020 * MS, Kind::Stop),
            item(1_030 * MS, 3, 1_030 * MS, Kind::Start { bound: None }),
        ],
        &[(0, Some(1_000 * MS)), (1_100 * MS, None)],
    );

    // A rate no whole number of root ticks: 3 MS/s is 1 000/3 ticks a sample, its lattice
    // 1 000 ticks (RM-25).
    let third = Stream { config: config(1, 3_000_000), lead: 0, ..rx };
    case("a cut on a fractional rate is its sample's instant, rounded up", &third, &[item(500, 0, 500, Kind::Stop)], &[(0, Some(667))]);
    // The cut is a sample index: the sample at 334 ticks is sample 2 (666.7), not sample 1,
    // whose instant rounds up to 334; read back from 667, it would be sample 3.
    let cut = plan(&third, &[item(334, 0, 334, Kind::Stop)]).unwrap()[0].cut;
    assert_eq!(cut, Some(2), "a fractional cut is its sample's index");
    case("a restart on a fractional rate starts on its lattice", &third, &[item(500, 0, 500, Kind::Stop), item(500, 1, 500, Kind::Start { bound: None })], &[(0, Some(667)), (1_000, None)]);

    // VH-4's ready term: one receive call at the old rate (2 000 samples at 400 kS/s, 5 ms)
    // and 3 ms after the cut, then the lead.
    let x310 = Stream { config: config(1, 400_000), call: 2_000, allowance: 3 * MS, ..rx };
    case(
        "a receive restart waits the call in progress at its cut",
        &x310,
        &[item(1_000 * MS, 0, 500 * MS, Kind::Stop), item(1_000 * MS, 1, 500 * MS, Kind::Start { bound: None })],
        &[(0, Some(1_000 * MS)), (1_058 * MS, None)],
    );

    // The transmit side: a Stop ends bursts, not the clock.
    case("a transmit Stop ends no clock", &tx, &[item(1_000 * MS, 0, 1_000 * MS, Kind::Stop)], &[(0, None)]);
    // m10 (N47S4-36): a transmit End ends its clock at the origin whether or not it aborts.
    case("a transmit abort before the origin ends the clock at it", &Stream { origin: 1_000 * MS, ..tx }, &[item(500 * MS, 0, 500 * MS, Kind::End { abort: true })], &[(1_000 * MS, Some(1_000 * MS))]);

    // VH-2, RM-25: a refused `start_rx` starts nothing and halts the stream until a Stop and the next start (a Provider refuses a start on a halted stream).
    case(
        "a refused start_rx starts nothing; a Stop and the next start_rx do",
        &rx,
        &[
            item(1_000 * MS, 0, 1_000 * MS, Kind::Stop),
            refused(item(2_000 * MS, 1, 2_000 * MS, Kind::Start { bound: None })),
            item(3_000 * MS, 2, 3_000 * MS, Kind::Stop),
            item(3_000 * MS, 3, 3_000 * MS, Kind::Start { bound: None }),
        ],
        &[(0, Some(1_000 * MS)), (3_050 * MS, None)],
    );
    case("a start_rx on a running stream does nothing", &rx, &[item(1_500 * MS, 0, 1_500 * MS, Kind::Start { bound: None })], &[(0, None)]);
    case(
        "a refused start_rx leaves the stream halted",
        &rx,
        &[item(1_000 * MS, 0, 1_000 * MS, Kind::Stop), refused(item(2_000 * MS, 1, 2_000 * MS, Kind::Start { bound: None }))],
        &[(0, Some(1_000 * MS))],
    );

    // RM-16: every cut is at or after the first sample not yet delivered; an abort's is it.
    case("a Stop's cut is floored at what was delivered", &rx, &[delivered(1_002_000, item(1_000 * MS, 0, 1_000 * MS, Kind::Stop))], &[(0, Some(1_002 * MS))]);
    case("an abort cuts at the first sample not yet delivered", &rx, &[delivered(700_000, item(1_000 * MS, 0, 1_000 * MS, Kind::End { abort: true }))], &[(0, Some(700 * MS))]);
    case(
        "an abort that knows nothing delivered cuts at its instant",
        &rx,
        &[item(1_000 * MS, 0, 1_000 * MS, Kind::End { abort: true }), item(1_500 * MS, 1, 1_500 * MS, Kind::Start { bound: None })],
        &[(0, Some(1_000 * MS))],
    );

    // VH-2: a loss ends the receive stream at the loss and a running transmit stream's bursts,
    // not its clock; a transmit clock that begins after the loss ends at its origin.
    case("a loss ends the receive stream at the loss", &rx, &[item(800 * MS, 0, 0, Kind::End { abort: false }), item(1_500 * MS, 1, 1_500 * MS, Kind::Start { bound: None })], &[(0, Some(800 * MS))]);
    case("a loss ends a running transmit stream's bursts, not its clock", &tx, &[item(1_000 * MS, 0, 0, Kind::End { abort: false })], &[(0, None)]);
    let late_clock = Stream { origin: 2_000 * MS, ..tx };
    case("a loss before a transmit clock's origin ends it at its origin", &late_clock, &[item(1_000 * MS, 0, 0, Kind::End { abort: false })], &[(2_000 * MS, Some(2_000 * MS))]);

    // Each segment names the command that began it; the first, none.
    let restarted = plan(&rx, &[item(1_000 * MS, 0, 1_000 * MS, Kind::Stop), item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None })]).unwrap();
    assert_eq!(restarted.iter().map(|segment| segment.by).collect::<Vec<_>>(), [None, Some(1)]);
}

/// VH-8 on the timeline alone, `start_rx` and refusals included: on every generated
/// sequence, both directions' plans, at 1 and 3 MS/s, keep RM-16's and RM-25's invariants and do not depend on
/// the order the items are given in.
#[test]
fn rm_26_generated_sequences_keep_the_timeline_invariants() {
    let (mut seen, mut fractional) = (std::collections::BTreeSet::new(), 0);
    for seed in 0..1_000 {
        let sequence = generator::sequence(seed);
        seen.insert(sequence.class);
        for (direction, rate) in [(Direction::Rx, 1_000_000), (Direction::Tx, 1_000_000), (Direction::Rx, 3_000_000), (Direction::Tx, 3_000_000)] {
            let stream = Stream { origin: 2_000 * MS, call: 2_000, allowance: 3 * MS, config: config(1, rate), ..stream(direction, 1) };
            let terms = Terms { t0: 2_000 * MS, root_hz: 1_000_000_000, stream };
            let mut items = sequence.items(&terms);
            // Every fifth start refused at its instant (VH-2).
            for item in items.iter_mut().filter(|item| item.seq % 5 == 4) {
                item.refused = true;
            }
            let planned = plan(&stream, &items).unwrap();
            items.reverse();
            assert_eq!(plan(&stream, &items).unwrap(), planned, "seed {seed}: the plan depends on the items' order");
            check(&stream, &planned, seed, true);
            fractional += planned.iter().filter(|segment| segment.config.ratio.den() > 1).count();
        }
    }
    assert_eq!(seen.into_iter().collect::<Vec<_>>(), CLASSES, "every class is generated");
    assert!(fractional > 0, "a generated segment runs at a fractional ratio");
}

/// #63: a line that prunes the items before each booking's receipt plans every generated
/// sequence as one that keeps them all, after every booking and every refusal.
#[test]
fn rm_26_a_pruned_line_plans_as_one_that_keeps_every_item() {
    let mut pruned_any = 0;
    let mut handed_any = 0;
    for seed in 0..1_000 {
        let sequence = generator::sequence(seed);
        for direction in [Direction::Rx, Direction::Tx] {
            let stream = Stream { origin: 2_000 * MS, call: 2_000, allowance: 3 * MS, ..stream(direction, 1) };
            let terms = Terms { t0: 2_000 * MS, root_hz: 1_000_000_000, stream };
            let mut items = sequence.items(&terms);
            // As a Provider books them: in the order received.
            items.sort_by_key(|item| (item.ready, item.seq));
            let (mut full, mut pruned) = (Line::new(stream), Line::new(stream));
            let (mut history, mut boundary) = (Vec::new(), i64::MIN);
            for (index, item) in items.iter().copied().enumerate() {
                // RM-25: a prune is legal at an instant no item still to be booked takes effect before. Three prunes before each booking: at the
                // last boundary (nothing new), at this one, and again at it (an empty hand-back: consecutive prunes).
                let next = items[index..].iter().map(|item| item.e).min().expect("this item");
                let before = pruned.items.len();
                for at in [boundary, next, next] {
                    history.extend(pruned.prune(at));
                }
                boundary = next;
                pruned_any += before - pruned.items.len();
                // Before the next booking replans the line: the prune alone left the plan it handed back from.
                assert_eq!(planned_with(&history, &pruned), planned(&full), "seed {seed}, {direction:?}, prune before item {}", item.seq);
                full.book(item).unwrap();
                pruned.book(item).unwrap();
                // Every fifth change or start refused once booked (VH-2).
                if item.seq % 5 == 4 && matches!(item.kind, Kind::Start { .. }) {
                    assert!(full.refuse(item.seq).unwrap() && pruned.refuse(item.seq).unwrap());
                }
                let at = format!("seed {seed}, {direction:?}, after item {}", item.seq);
                assert_eq!(planned_with(&history, &pruned), planned(&full), "{at}");
                // The identities, not only the instants: what was handed back is the plan's own prefix, ended, and the model's.
                assert_eq!(history[..], full.plan[..history.len()], "{at}");
                assert_eq!(history.iter().map(|segment| segment.by).collect::<Vec<_>>(), expected_handed(&full, boundary), "{at}");
                assert!(history.iter().all(|segment| segment.cut.is_some()), "{at}: the running segment is never handed back");
                assert!(pruned.plan.len() <= pruned.items.len() + 1, "{at}: the line holds outstanding work");
                // `made` is asked only for a segment not handed back, at or after the boundary (RM-25).
                for segment in &pruned.plan {
                    for t in [boundary, boundary.saturating_add(7 * MS)] {
                        assert_eq!(pruned.made(segment.origin, segment.config, t, u64::MAX).unwrap(), full.made(segment.origin, segment.config, t, u64::MAX).unwrap(), "{at}, made at {t}");
                    }
                }
            }
            handed_any += history.len();
        }
    }
    assert!(pruned_any > 0 && handed_any > 0, "some item is pruned and some segment handed back");
}

/// RM-25, #145: the segments the items before `before` ended, by the command that began each (the stream's first segment has none), from `replay`'s
/// rules written apart from `Line`: a receive stream is on until a `Stop` ends the running segment; a `Start` while off begins one; an `End` ends the
/// running segment, and nothing after it takes effect; a transmit line hands back nothing (`replay` only marks its end, a transmit clock is cut by the
/// plan, not by a prune). A segment cut with no sample, or begun by a refused start, is in no plan, so it is not handed back.
fn expected_handed(full: &Line, before: i64) -> Vec<Option<u64>> {
    if full.stream.direction != Direction::Rx {
        return Vec::new();
    }
    let mut order: Vec<Item> = full.items.iter().copied().filter(|item| item.e < before).collect();
    order.sort_by_key(|item| (item.e, item.seq));
    let mut running = (!full.stream.config.channels.is_empty()).then_some((None, false));
    let (mut on, mut over, mut ended) = (true, false, Vec::new());
    for item in order {
        if over {
            break;
        }
        match item.kind {
            Kind::End { .. } => {
                ended.extend(running.take());
                over = true;
            }
            Kind::Stop | Kind::StopStart(_) if on => {
                on = false;
                ended.extend(running.take());
            }
            Kind::Start { .. } if !on => {
                on = true;
                running = (!full.stream.config.channels.is_empty()).then_some((Some(item.seq), item.refused));
            }
            Kind::Stop | Kind::StopStart(_) | Kind::Start { .. } => {}
        }
    }
    // Segments cut with no sample are absent from the unpruned plan, whose cut ones carry the ids.
    ended.into_iter().filter(|(by, refused)| !refused && full.plan.iter().any(|segment| segment.by == *by && segment.cut.is_some())).map(|(by, _)| by).collect()
}

/// #63: an item that takes effect at the prune instant is kept, so that one booked later at
/// that instant, received earlier, still takes effect before it: a start received first and
/// booked after a `Stop` at the same instant does not restart the stream.
#[test]
fn rm_26_a_line_pruned_at_an_item_s_instant_keeps_it() {
    let rx = stream(Direction::Rx, 1);
    let (mut full, mut pruned) = (Line::new(rx), Line::new(rx));
    let stop = item(1_000 * MS, 1, 500 * MS, Kind::Stop);
    let start = item(1_000 * MS, 0, 1_000 * MS, Kind::Start { bound: None });
    full.book(stop).unwrap();
    pruned.book(stop).unwrap();
    assert!(pruned.prune(1_000 * MS).is_empty(), "nothing took effect before the prune instant");
    full.book(start).unwrap();
    pruned.book(start).unwrap();
    assert_eq!(pruned.plan, full.plan);
    assert_eq!(full.plan.len(), 1, "no restart: {:?}", full.plan);
}

/// RM-25: a booking whose plan cannot be represented leaves the line as it was.
#[test]
fn rm_26_a_refused_booking_leaves_the_line() {
    let mut line = Line::new(stream(Direction::Rx, 1));
    line.book(item(1_000 * MS, 1, 1_000 * MS, Kind::Stop)).unwrap();
    let before = line.clone();
    assert!(line.book(item(i64::MAX - 1, 2, 1_000 * MS, Kind::Start { bound: None })).is_err());
    assert_eq!(line, before);
}

/// #63, #145: over a long Run the items and the segments a line keeps stay few, whatever it has booked; what it handed back is the Run's history.
#[test]
fn rm_26_a_pruned_line_keeps_few_items() {
    let mut line = Line::new(stream(Direction::Rx, 1));
    let mut history: Vec<Segment> = Vec::new();
    for n in 0..10_000_i64 {
        let now = n * 300 * MS;
        history.extend(line.prune(now));
        line.book(item(now + 100 * MS, 2 * n as u64, now, Kind::Stop)).unwrap();
        line.book(item(now + 100 * MS, 2 * n as u64 + 1, now, Kind::Start { bound: None })).unwrap();
        assert!(line.items.len() <= 2, "{} items after {n} bookings", line.items.len());
        assert!(line.plan.len() <= 2, "{} segments after {n} bookings", line.plan.len());
    }
    history.extend(line.prune(i64::MAX));
    assert_eq!(history.len(), 10_000, "every segment but the running one was handed back");
    assert!(history.windows(2).all(|pair| pair[0].origin < pair[1].origin), "in origin order");
    assert_eq!(line.plan.len(), 1, "the running segment stays: {:?}", line.plan);
    assert!(line.plan[0].cut.is_none());
}

/// RM-12, RM-13, RM-16: the one place a stream node's id is read: `<device>/rx/s<k>` and
/// `<device>/tx/s<k>` name stream `k` of that direction, and nothing else does.
#[test]
fn rm_12_a_stream_node_names_its_direction_and_number() {
    let device = ResourceId::parse("radio").unwrap();
    let at = |path: &str| ResourceId::parse(path).unwrap();
    assert_eq!(stream_target(&device, &at("radio/rx/s0")), Some((Direction::Rx, 0)));
    assert_eq!(stream_target(&device, &at("radio/tx/s12")), Some((Direction::Tx, 12)));
    assert_eq!(stream_target(&device, &at("radio/rx/s999999999")), Some((Direction::Rx, 999_999_999)));
    for rejected in ["radio/rx", "radio/tx", "radio/rx/s", "radio/rx/s01", "radio/rx/s0x", "radio/rx/c0", "radio/rx/s1234567890", "radio/s0", "radio/rx/s0/deeper", "radio/other/s0"] {
        assert_eq!(stream_target(&device, &at(rejected)), None, "{rejected}");
    }
    assert_eq!(stream_target(&at("other"), &at("radio/rx/s0")), None, "another device");
    assert_eq!(stream_target(&at("radio/rx"), &at("radio/rx/s0")), None, "the stream node is no device");
}

/// RM-12, RM-29: a resolved node is the instance, one of its streams, or another node; a stream number the instance does not have is another node, the last one it has is a stream.
#[test]
fn rm_29_addressed_names_the_instance_its_streams_or_another_node() {
    let device = ResourceId::parse("radio").unwrap();
    let at = |path: &str| ResourceId::parse(path).unwrap();
    // Two receive streams and none to transmit.
    let streams = |direction: Direction| if direction == Direction::Rx { 2 } else { 0 };
    assert_eq!(addressed(&device, Some(&device), streams), Addressed::Instance);
    assert_eq!(addressed(&device, None, streams), Addressed::Other);
    assert_eq!(addressed(&device, Some(&at("radio/rx/s0")), streams), Addressed::Stream { direction: Direction::Rx, k: 0 });
    assert_eq!(addressed(&device, Some(&at("radio/rx/s1")), streams), Addressed::Stream { direction: Direction::Rx, k: 1 });
    assert_eq!(addressed(&device, Some(&at("radio/rx/s2")), streams), Addressed::Other, "the instance has streams 0 and 1");
    assert_eq!(addressed(&device, Some(&at("radio/tx/s0")), streams), Addressed::Other, "no transmit stream at all");
    assert_eq!(addressed(&device, Some(&at("radio/gpio")), streams), Addressed::Other);
    assert_eq!(addressed(&device, Some(&at("other")), streams), Addressed::Other);
}

fn check(stream: &Stream, planned: &[Segment], seed: u64, initially_on: bool) {
    let receive = stream.direction == Direction::Rx;
    if !initially_on {
        assert!(planned.iter().all(|segment| segment.by.is_some()), "seed {seed}: an off line plans a segment no start began: {planned:?}");
    }
    for (index, segment) in planned.iter().enumerate() {
        let at = format!("seed {seed}, {:?} segment {index}: {planned:?}", stream.direction);
        // RM-25: on the lattice, the first at the stream's origin.
        if index > 0 || segment.origin != stream.origin {
            assert_eq!(segment.origin % segment.config.ratio.num() as i64, 0, "{at}");
        }
        assert!(!segment.config.channels.is_empty(), "{at}");
        match segment.cut {
            None => assert_eq!(index, planned.len() - 1, "only the last segment runs on: {at}"),
            Some(cut) => {
                // RM-16: never before the origin; a receive clock has a sample.
                assert!(cut >= 0 && (!receive || cut > 0), "{at}");
            }
        }
        if let Some(bound) = segment.bound {
            assert_eq!(segment.cut, Some(bound), "{at}: a planned bounded segment is shown cut at its bound");
        }
        if let Some(previous) = index.checked_sub(1).map(|i| planned[i]) {
            // RM-25's start rule, against the last cut kept.
            let cut = previous.cut.expect("a cut before the next segment");
            let mut earliest = previous.instant(cut).unwrap() + stream.lead;
            if receive {
                let call = Segment { origin: 0, cut: None, config: previous.config, by: None, bound: None }.instant(stream.call).unwrap();
                earliest += call + stream.allowance;
            }
            assert!(segment.origin >= earliest, "{at}");
        }
    }
}

#[test]
fn mr_29_a_receive_link_floors_a_command_at_its_t0() {
    // MR-29 (RM-25): a `start_rx` takes effect at its `at`, or at its receipt when that is
    // later, and a receive link never before T0. Both here lie before T0; a transmit link
    // has no such floor.
    let t0 = 10 * MS;
    let receive = Line::new(Stream { origin: t0, ..stream(Direction::Rx, 1) });
    assert_eq!(ezsdr_radio::timeline::command_instant(Some(&receive), Some(t0 - 2 * MS), t0 - 3 * MS), t0);
    let transmit = Line::new(Stream { origin: t0, ..stream(Direction::Tx, 1) });
    assert_eq!(ezsdr_radio::timeline::command_instant(Some(&transmit), Some(t0 - 2 * MS), t0 - 3 * MS), t0 - 2 * MS, "a transmit link takes `max(at, now)`");
}

/// RM-25 (design 43): the plan of a receive stream whose `start_rx` is refused when the stale
/// delivered index of an item says nothing of the segment the refusal left out: a virtual segment
/// is cut at the item's instant, whatever `delivered` holds.
#[test]
fn rm_25_a_virtual_segment_ignores_a_stale_delivered_index() {
    let rx = rx_stream(&[0, 1], 1_000_000);
    let stopped = item(500 * MS, 0, 500 * MS, Kind::Stop);
    let refused_start = refused(item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None }));
    for stale in [None, Some(700_000), Some(2_000_000)] {
        // An aborting End: it stops the stream for good, so no Start after it begins a segment.
        let end = Item { delivered: stale, ..item(1_500 * MS, 3, 1_500 * MS, Kind::End { abort: true }) };
        let mut line = Line::new(rx);
        for booked in [stopped, refused_start, end] {
            line.book(booked).unwrap();
        }
        let before = planned(&line);
        assert_eq!(before, [(0, Some(500 * MS))], "{stale:?}: the refused segment is no segment of the plan");
        line.book(item(1_600 * MS, 4, 1_600 * MS, Kind::Start { bound: None })).unwrap();
        assert_eq!(planned(&line), before, "{stale:?}: an End stops the stream for good");

        // A Stop: the stream begins again a lead after the Stop's cut.
        let stop = Item { delivered: stale, ..item(1_500 * MS, 3, 1_500 * MS, Kind::Stop) };
        let mut line = Line::new(rx);
        for booked in [stopped, refused_start, stop, item(1_600 * MS, 4, 1_600 * MS, Kind::Start { bound: None })] {
            line.book(booked).unwrap();
        }
        assert_eq!(planned(&line), [(0, Some(500 * MS)), (1_650 * MS, None)], "{stale:?}");
    }
}

/// The items in the order they take effect (RM-25).
fn in_order(items: &[Item]) -> Vec<Item> {
    let mut order = items.to_vec();
    order.sort_by_key(|item| (item.e, item.seq));
    order
}

/// Whether the next item to take effect after the item `seq` is a `start_rx`: it resumes a
/// stream the refusal of `seq` halted and does nothing to one it did not (the one way a refusal
/// changes a later segment besides the refused one). Any other item ends the question.
fn start_follows(items: &[Item], seq: u64) -> bool {
    let order = in_order(items);
    let at = order.iter().position(|item| item.seq == seq).expect("the item is booked");
    order.get(at + 1).is_some_and(|item| matches!(item.kind, Kind::Start { .. }))
}

/// The streams the generated refusal tests run: the 50 ms lead of the others, and a 5 ms one,
/// so that a refusal overlaps a lead.
fn refusal_streams(direction: Direction) -> [Stream; 2] {
    let base = Stream { origin: 2_000 * MS, call: 2_000, allowance: 3 * MS, ..stream(direction, 1) };
    [base, Stream { lead: 5 * MS, ..base }]
}

/// N6 (note 48 S2b-ii, G5): the halt rule through the public plan and `streaming()`. A refused
/// `start_rx` leaves the stream streaming and plans no segment for itself; a later Stop stops it,
/// and the next `start_rx` starts it again.
#[test]
fn halt_rule_is_streaming_and_refusal_exclusion() {
    let rx = stream(Direction::Rx, 1);
    let mut line = Line::new(rx);
    line.book(item(1_000 * MS, 0, 1_000 * MS, Kind::Stop)).unwrap();
    line.book(refused(item(2_000 * MS, 1, 2_000 * MS, Kind::Start { bound: None }))).unwrap();
    assert!(line.streaming(), "a refused start leaves the stream on");
    assert_eq!(planned(&line), [(0, Some(1_000 * MS))], "the refused segment is in no plan");
    line.book(item(3_000 * MS, 2, 3_000 * MS, Kind::Stop)).unwrap();
    assert!(!line.streaming(), "a Stop after the refusal stops the stream");
    line.book(item(3_000 * MS, 3, 3_000 * MS, Kind::Start { bound: None })).unwrap();
    assert!(line.streaming(), "the next start_rx starts it");
    assert_eq!(planned(&line), [(0, Some(1_000 * MS)), (3_050 * MS, None)]);
}

/// RM-25 (design 43), O-eq: on a generated sequence, refusing one `start_rx` changes
/// no segment that a later item begins (origin and cut), and leaves the refused one out of the
/// plan; the refusal booked with the item and recorded after it plan the same. A `start_rx`
/// that follows the refused item before any change resumes the halted stream, which is the one
/// segment a refusal does add, so those sequences are not compared.
#[test]
fn rm_25_a_refusal_does_not_move_a_later_origin() {
    let (mut compared, mut skipped) = (0, 0);
    for seed in 0..1_000 {
        let sequence = generator::sequence(seed);
        for stream in refusal_streams(Direction::Rx) {
            let terms = Terms { t0: 2_000 * MS, root_hz: 1_000_000_000, stream };
            let mut items = sequence.items(&terms);
            items.sort_by_key(|item| (item.ready, item.seq));
            let candidates: Vec<u64> = items.iter().filter(|item| matches!(item.kind, Kind::Start { .. })).map(|item| item.seq).collect();
            if candidates.is_empty() {
                continue;
            }
            let k = candidates[seed as usize % candidates.len()];
            if start_follows(&items, k) {
                skipped += 1;
                continue;
            }
            let plain = plan(&stream, &items).unwrap();
            let marked: Vec<Item> = items.iter().map(|item| Item { refused: item.refused || item.seq == k, ..*item }).collect();
            let booked = plan(&stream, &marked).unwrap();
            // The refused one is not in the plan, and every other segment is where it was.
            assert!(booked.iter().all(|segment| segment.by != Some(k)), "seed {seed}: the refused segment is planned: {booked:?}");
            let others: Vec<Segment> = plain.iter().filter(|segment| segment.by != Some(k)).copied().collect();
            assert_eq!(booked, others, "seed {seed}: refusing {k} moves a later segment");
            check(&stream, &booked, seed, true);
            // Recorded after the booking, the refusal plans the same, and at every instant the plan
            // and `streaming()` agree.
            let (mut full, mut after) = (Line::new(stream), Line::new(stream));
            let mut direct = Line::new(stream);
            for item in &items {
                full.book(*item).unwrap();
                after.book(*item).unwrap();
                direct.book(Item { refused: item.seq == k, ..*item }).unwrap();
            }
            assert!(after.refuse(k).unwrap());
            assert_eq!(after.plan, direct.plan, "seed {seed}: a refusal recorded after the booking plans differently");
            for item in &in_order(&items) {
                let (after_t, direct_t) = (prefix(&stream, &after.items, item.e), prefix(&stream, &direct.items, item.e));
                assert_eq!(planned(&after_t), planned(&direct_t), "seed {seed}, t {}", item.e);
                assert_eq!(after_t.streaming(), direct_t.streaming(), "seed {seed}, t {}", item.e);
            }
            compared += 1;
        }
    }
    assert!(compared > 500, "{compared} compared, {skipped} skipped");
}

/// RM-25 (design 43): a refused `start_rx` is no segment of the plan, however the line learned of
/// the refusal.
#[test]
fn rm_25_a_refused_receive_segment_is_not_in_the_plan() {
    let rx = stream(Direction::Rx, 1);
    for items in [
        vec![item(1_000 * MS, 0, 1_000 * MS, Kind::Stop), refused(item(2_000 * MS, 1, 2_000 * MS, Kind::Start { bound: None }))],
        vec![item(500 * MS, 0, 500 * MS, Kind::Stop), refused(item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None })), item(2_000 * MS, 2, 2_000 * MS, Kind::Start { bound: None })],
        // The refused segment is cut by a later Stop (its cut falls after its origin) and the next start follows.
        vec![
            item(500 * MS, 0, 500 * MS, Kind::Stop),
            refused(item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None })),
            item(3_000 * MS, 2, 3_000 * MS, Kind::Stop),
            item(4_000 * MS, 3, 4_000 * MS, Kind::Start { bound: None }),
        ],
    ] {
        let booked = {
            let mut line = Line::new(rx);
            for item in &items {
                line.book(*item).unwrap();
            }
            line
        };
        let after = {
            let mut line = Line::new(rx);
            for item in &items {
                line.book(Item { refused: false, ..*item }).unwrap();
            }
            for item in items.iter().filter(|item| item.refused) {
                assert!(line.refuse(item.seq).unwrap());
            }
            line
        };
        for line in [&booked, &after] {
            for item in items.iter().filter(|item| item.refused) {
                assert!(line.plan.iter().all(|segment| segment.by != Some(item.seq)), "{:?}", line.plan);
            }
            assert!(line.plan.iter().all(|segment| segment.cut != Some(0)), "{:?}", line.plan);
        }
        assert_eq!(booked.plan, after.plan);
        for item in &items {
            let (booked_t, after_t) = (prefix(&rx, &booked.items, item.e), prefix(&rx, &after.items, item.e));
            assert_eq!(planned(&booked_t), planned(&after_t), "at {}", item.e);
            assert_eq!(booked_t.streaming(), after_t.streaming(), "at {}", item.e);
        }
    }
}

/// RM-25 (design 43), the exact values: a `Stop`, a refused `start_rx`, the next `start_rx`, and
/// the rest of the refusal's overlaps. Lead 50 ms, no receive call.
#[test]
fn rm_25_a_refused_segment_runs_for_planning_until_the_next_start_cuts_it() {
    let rx = stream(Direction::Rx, 1);
    let stop = item(500 * MS, 0, 500 * MS, Kind::Stop);
    let case = |name: &str, items: &[Item], expected: &[(i64, Option<i64>)]| {
        let mut line = Line::new(rx);
        for item in items {
            line.book(*item).unwrap();
        }
        assert_eq!(planned(&line), expected, "{name}");
        assert_eq!(segments(&rx, items), expected, "{name}");
        line
    };
    // A Stop cuts the refused virtual segment at its own instant (cut 2 000 ms), and the start after
    // it begins a lead later.
    let items =
        [stop, refused(item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None })), item(2_000 * MS, 2, 2_000 * MS, Kind::Stop), item(2_000 * MS, 3, 2_000 * MS, Kind::Start { bound: None })];
    case("Stop, S1 refused, Stop, S2", &items, &[(0, Some(500 * MS)), (2_050 * MS, None)]);
    // The refusal holds until S2 takes effect: by 1 999 ms the plan has the stop's segment alone.
    assert_eq!(planned(&prefix(&rx, &items, 1_999 * MS)), [(0, Some(500 * MS))], "halted until S2 takes effect");
    assert!(prefix(&rx, &items, 1_999 * MS).streaming(), "a refused start leaves the stream on");
    assert_eq!(planned(&prefix(&rx, &items, 2_000 * MS)), [(0, Some(500 * MS)), (2_050 * MS, None)], "S2 begins the segment a lead later");
    case(
        "S2 inside S1's lead",
        &[stop, refused(item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None })), item(1_010 * MS, 2, 1_010 * MS, Kind::Stop), item(1_010 * MS, 3, 1_010 * MS, Kind::Start { bound: None })],
        &[(0, Some(500 * MS)), (1_100 * MS, None)],
    );
    case(
        "two refusals",
        &[
            stop,
            refused(item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None })),
            item(2_000 * MS, 2, 2_000 * MS, Kind::Stop),
            refused(item(2_000 * MS, 3, 2_000 * MS, Kind::Start { bound: None })),
            item(3_000 * MS, 4, 3_000 * MS, Kind::Stop),
            item(3_000 * MS, 5, 3_000 * MS, Kind::Start { bound: None }),
        ],
        &[(0, Some(500 * MS)), (3_050 * MS, None)],
    );
    case(
        "S2 at S1's instant",
        &[stop, refused(item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None })), item(1_000 * MS, 2, 1_000 * MS, Kind::Stop), item(1_000 * MS, 3, 1_000 * MS, Kind::Start { bound: None })],
        &[(0, Some(500 * MS)), (1_100 * MS, None)],
    );
}

/// RM-25 (design 43), a Stop and `start_rx` after a refusal: the refused segment is cut where the
/// Stop is, and the new one begins a lead (and, with a receive call, the call) after that cut.
#[test]
fn rm_25_a_start_after_a_refusal_begins_from_the_refused_segment_s_cut() {
    let rx = stream(Direction::Rx, 1);
    let stop = item(500 * MS, 0, 500 * MS, Kind::Stop);
    let case = |stream: &Stream, items: &[Item], expected: &[(i64, Option<i64>)]| {
        assert_eq!(segments(stream, items), expected);
        let mut line = Line::new(*stream);
        for item in items {
            line.book(*item).unwrap();
        }
        assert_eq!(planned(&line), expected);
    };
    let refused_start = refused(item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None }));
    let after = |first: &[Item], e: i64| [first, &[item(e, 2, e, Kind::Stop), item(e, 3, e, Kind::Start { bound: None })]].concat();
    case(&rx, &after(&[stop, refused_start], 1_500 * MS), &[(0, Some(500 * MS)), (1_550 * MS, None)]);
    // A Stop before the refused segment's origin cuts it with no sample, at that origin.
    case(&rx, &after(&[stop, refused_start], 1_010 * MS), &[(0, Some(500 * MS)), (1_100 * MS, None)]);
    // A refused start_rx is cut by the next Stop.
    case(&rx, &after(&[item(1_000 * MS, 0, 1_000 * MS, Kind::Stop), refused(item(2_000 * MS, 1, 2_000 * MS, Kind::Start { bound: None }))], 2_500 * MS), &[(0, Some(1_000 * MS)), (2_550 * MS, None)]);
    // With a receive call of 2 000 samples (2 ms) and 3 ms: the refused segment is cut at 1 500, and
    // the call it had in progress is 2 ms and the allowance 3: the new segment begins at 1 555 ms.
    let call = Stream { call: 2_000, allowance: 3 * MS, ..rx };
    case(&call, &after(&[stop, refused_start], 1_500 * MS), &[(0, Some(500 * MS)), (1_555 * MS, None)]);
}

/// RM-25 (design 43): a booking at `b` adds no coverage before `b` plus its stream's start lead,
/// whether or not some of the items are refused: it begins no segment that early and moves no
/// origin earlier. The boundaries tested are every origin and cut instant of the plan before and
/// after, and the ones around `b` and `b + lead`.
#[test]
fn rm_25_a_booking_adds_no_coverage_before_its_start_lead() {
    // RM-36: a segment covers `t` from its origin and, if cut, until the instant of its cut sample.
    let covers = |plan: &[Segment], channel: u32, t: i64| {
        plan.iter().any(|segment| segment.config.channels.contains(channel) && segment.origin <= t && segment.cut.is_none_or(|cut| segment.instant(cut).is_ok_and(|end| end > t)))
    };
    let mut booked_total = 0;
    for seed in 0..400 {
        let sequence = generator::sequence(seed);
        let from = Stream { origin: 2_000 * MS, call: 2_000, allowance: 3 * MS, ..rx_stream(&[0, 1], 1_000_000) };
        let terms = Terms { t0: 2_000 * MS, root_hz: 1_000_000_000, stream: from };
        let mut items = sequence.items(&terms);
        items.sort_by_key(|item| (item.ready, item.seq));
        let mut line = Line::new(from);
        for booked in &items {
            let b = booked.ready;
            let before = line.clone();
            line.book(Item { refused: booked.seq % 5 == 4, ..*booked }).unwrap();
            booked_total += 1;
            let mut boundaries: Vec<i64> = Vec::new();
            for line in [&before, &line] {
                for segment in &line.plan {
                    boundaries.push(segment.origin);
                    if let Some(cut) = segment.cut {
                        boundaries.push(segment.instant(cut).unwrap());
                    }
                }
            }
            let mut instants: Vec<i64> = boundaries.iter().flat_map(|x| [x - 1, *x, x + 1]).collect();
            instants.extend([b - 1, b, b + from.lead - 1]);
            for t in instants.into_iter().filter(|t| *t < b + from.lead) {
                for channel in 0..3 {
                    assert!(
                        !covers(&line.plan, channel, t) || covers(&before.plan, channel, t),
                        "seed {seed}: booking {booked:?} at {b} added coverage of channel {channel} at {t}: {:?} -> {:?}",
                        before.plan,
                        line.plan,
                    );
                }
            }
        }
    }
    assert!(booked_total > 1_000, "{booked_total} bookings");
}

/// RM-16, RM-25 (design 43): a real segment keeps its delivered floor; a virtual one has none.
#[test]
fn rm_16_a_real_segment_keeps_its_delivered_floor() {
    let rx = stream(Direction::Rx, 1);
    // A restart runs from 1 050 ms; an abort at 1 500 ms that knows 600 000 samples delivered
    // cuts there, not at 450 000; a Stop's cut is floored at what was delivered.
    let run = |end: Item| segments(&rx, &[item(1_000 * MS, 0, 500 * MS, Kind::Stop), item(1_000 * MS, 1, 500 * MS, Kind::Start { bound: None }), end]);
    assert_eq!(run(delivered(600_000, item(1_500 * MS, 2, 1_500 * MS, Kind::End { abort: true }))), [(0, Some(1_000 * MS)), (1_050 * MS, Some(1_650 * MS))]);
    assert_eq!(run(delivered(600_000, item(1_500 * MS, 2, 1_500 * MS, Kind::Stop))), [(0, Some(1_000 * MS)), (1_050 * MS, Some(1_650 * MS))]);
    assert_eq!(run(delivered(100_000, item(1_500 * MS, 2, 1_500 * MS, Kind::Stop))), [(0, Some(1_000 * MS)), (1_050 * MS, Some(1_500 * MS))]);
}

/// RM-43, RM-25 (#150): a receive segment cut at its sample 0 is not in the plan, and a prune past it
/// hands back no segment; a transmit segment cut at its origin is kept.
#[test]
fn rm_43_a_receive_segment_cut_at_sample_0_is_never_handed_back() {
    let rx = stream(Direction::Rx, 1);
    for end in [item(0, 0, 0, Kind::Stop), delivered(0, item(1_000 * MS, 0, 1_000 * MS, Kind::End { abort: true }))] {
        let mut line = Line::new(rx);
        line.book(end).unwrap();
        assert!(line.plan.is_empty(), "{end:?}: a receive segment cut at sample 0 is not planned: {:?}", line.plan);
        let handed = line.prune(2_000 * MS);
        assert!(handed.is_empty(), "{end:?}: a prune hands back no zero-sample receive segment: {handed:?}");
        assert!(line.plan.is_empty(), "{end:?}: {:?}", line.plan);
    }
    let tx = stream(Direction::Tx, 1);
    let mut line = Line::new(tx);
    line.book(item(0, 0, 0, Kind::End { abort: false })).unwrap();
    assert_eq!(planned(&line), [(0, Some(0))], "a transmit segment cut at its origin is kept");
    let _ = line.prune(1_000 * MS);
    assert_eq!(planned(&line), [(0, Some(0))], "and survives the prune");
}

/// RM-25 (design 43): a pruned line plans and halts as one that keeps every item, with the refused
/// segment pending (before its origin) or running (after it) at the prune.
#[test]
fn rm_25_a_pruned_line_with_a_refused_segment_plans_as_one_that_keeps_every_item() {
    for prune_at in [1_020 * MS, 1_200 * MS] {
        for step in 0..3 {
            let mut full = Line::new(rx_stream(&[0, 1], 1_000_000));
            full.book(item(500 * MS, 0, 500 * MS, Kind::Stop)).unwrap();
            full.book(refused(item(1_000 * MS, 1, 1_000 * MS, Kind::Start { bound: None }))).unwrap();
            let mut pruned = full.clone();
            let mut history = pruned.prune(prune_at);
            assert!(pruned.items.is_empty(), "the refused item is folded away at {prune_at}");
            let next = match step {
                0 => item(1_500 * MS, 2, 1_500 * MS, Kind::Stop),
                1 => item(1_500 * MS, 2, 1_500 * MS, Kind::Start { bound: None }),
                _ => item(1_500 * MS, 2, 1_500 * MS, Kind::Stop),
            };
            for line in [&mut full, &mut pruned] {
                line.book(next).unwrap();
                if step == 2 {
                    line.book(item(1_600 * MS, 3, 1_600 * MS, Kind::Start { bound: None })).unwrap();
                }
            }
            // The pruned line, booked by `t`: the items before the prune, the prune, then the rest.
            let pruned_by = |t: i64| -> (Vec<Segment>, Line) {
                let (early, late): (Vec<Item>, Vec<Item>) = full.items.iter().partition(|item| item.e < prune_at);
                let mut line = Line::new(rx_stream(&[0, 1], 1_000_000));
                for item in early.iter().filter(|item| item.e <= t) {
                    line.book(*item).unwrap();
                }
                let handed = line.prune(prune_at);
                for item in late.iter().filter(|item| item.e <= t) {
                    line.book(*item).unwrap();
                }
                (handed, line)
            };
            for t in [1_000 * MS, 1_050 * MS, 1_400 * MS, 1_500 * MS, 1_700 * MS, 2_000 * MS] {
                let full_t = prefix(&rx_stream(&[0, 1], 1_000_000), &full.items, t);
                let (handed_t, pruned_t) = pruned_by(t);
                assert_eq!(planned_with(&handed_t, &pruned_t), planned(&full_t), "prune {prune_at}, step {step}, t {t}");
                assert_eq!(pruned_t.streaming(), full_t.streaming(), "prune {prune_at}, step {step}, t {t}");
            }
            assert_eq!(planned_with(&history, &pruned), planned(&full), "prune {prune_at}, step {step}");
            history.extend(pruned.prune(prune_at));
            assert!(history.iter().all(|segment| segment.cut.is_some()), "only ended segments are handed back: {history:?}");
        }
    }
}

// ---------------------------------------------------------------- note 47 stage 3

#[test]
fn rm_21_streaming_is_the_final_state_of_the_replayed_line() {
    // RM-21: a receive stream is streaming when its line, replayed in the order its commands take effect, ends on: a booked `start_rx` makes
    // it so at its effective instant, and a `Stop` booked later that takes effect before that instant does not cancel it.
    let stream = rx_stream(&[0], 1_000_000);
    let line_of = |items: &[Item]| {
        let mut line = Line::new(stream);
        for item in items {
            line.book(*item).unwrap();
        }
        line
    };
    let stop = |e, seq| item(e, seq, e, Kind::Stop);
    let start = |e, seq, ready| item(e, seq, ready, Kind::Start { bound: None });
    assert!(Line::new(stream).streaming(), "the Run starts streaming");
    assert!(!line_of(&[stop(100 * MS, 1)]).streaming());
    assert!(line_of(&[stop(100 * MS, 1), start(100 * MS, 2, 100 * MS)]).streaming());
    // A `Stop` booked after a start that takes effect later does not cancel it.
    assert!(line_of(&[stop(100 * MS, 1), start(1_100 * MS, 2, 100 * MS), stop(200 * MS, 3)]).streaming());
    // A `Stop` that takes effect after the start does.
    assert!(!line_of(&[stop(100 * MS, 1), start(1_100 * MS, 2, 100 * MS), stop(1_200 * MS, 3)]).streaming());
    // A start the device refused leaves the stream streaming (RM-25's halt).
    assert!(line_of(&[stop(100 * MS, 1), refused(start(100 * MS, 2, 100 * MS))]).streaming());
    // A stream that holds no channel streams nothing: a start of it is accepted and carried out by no one.
    assert!(!Line::new(rx_stream(&[], 1_000_000)).streaming());
    // A pruned line answers as one that keeps every item.
    let items = [stop(100 * MS, 1), start(1_100 * MS, 2, 100 * MS), stop(200 * MS, 3)];
    let mut pruned = line_of(&items);
    pruned.prune(150 * MS);
    assert_eq!(pruned.streaming(), line_of(&items).streaming());
}

#[test]
fn rm_25_lead_left_reports_a_configure_that_left_less_than_the_declared_lead() {
    use ezsdr_radio::timeline::lead_left;
    let min_lead = 5 * MS;
    let origin = 100 * MS;
    // The boundary: exactly the declared lead is whole.
    assert_eq!(lead_left(origin, origin - min_lead, min_lead), None);
    assert_eq!(lead_left(origin, origin - min_lead + 1, min_lead), Some(min_lead - 1));
    assert_eq!(lead_left(origin, origin - 1, min_lead), Some(1));
    // At or after the origin the start is already missed, and the device's own late report owns it.
    assert_eq!(lead_left(origin, origin, min_lead), None);
    assert_eq!(lead_left(origin, origin + 7 * MS, min_lead), None);
    assert_eq!(lead_left(origin, 0, min_lead), None);
    // A configure that ended 25 ms before the origin leaves the declared 5 ms lead whole, whatever the 50 ms start lead: the threshold is
    // the declared command lead, not the start lead.
    assert_eq!(lead_left(origin, origin - 25 * MS, min_lead), None);
}

/// The terms the generated sequences' oracle is read with: the instants only (`Terms::ticks`).
fn oracle_terms() -> Terms {
    Terms { t0: 2_000 * MS, root_hz: 1_000_000_000, stream: Stream { origin: 2_000 * MS, call: 2_000, allowance: 3 * MS, ..stream(Direction::Rx, 1) } }
}

#[test]
fn rm_26_every_class_generates_its_operations() {
    // No class generates empty sequences, and the value class generates both outcomes of a `Set` and the orders that tell the oracle's rule from an
    // arrival-order flag (RM-21).
    use generator::{Class, Op};
    let terms = oracle_terms();
    let mut counts: std::collections::BTreeMap<Class, usize> = std::collections::BTreeMap::new();
    let (mut accepted, mut refused, mut snapshots, mut overwritten, mut later_stop, mut future_start_then_stop) = (0, 0, 0, 0, 0, 0);
    let (mut starts_refused, mut earlier_after_booked_ahead) = (0, 0);
    for seed in 0..1_000 {
        let sequence = generator::sequence(seed);
        assert!(sequence.ops().count() > 0 || !sequence.faults.is_empty(), "seed {seed}: an empty sequence");
        *counts.entry(sequence.class).or_default() += 1;
        let staged = sequence.staged(&terms, |_| true);
        let ops: Vec<&Op> = sequence.ops().map(|(_, op)| op).collect();
        let sets = ops.iter().filter(|op| matches!(op, Op::Set { .. })).count();
        refused += staged.refused.len();
        starts_refused += staged.refused_starts.len();
        accepted += sets - staged.refused.len();
        snapshots += staged.starts.iter().filter(|(_, snapshot)| *snapshot != (None, None)).count();
        let accepted_frequencies = ops.iter().enumerate().filter(|(i, op)| matches!(op, Op::Set { leaf: generator::Leaf::Frequency, .. }) && !staged.refused.contains(i)).count();
        overwritten += usize::from(accepted_frequencies >= 2 && staged.starts.iter().any(|(_, snapshot)| snapshot.0.is_some()));
        // A `Set` accepted after a second `Stop` that follows a `Stop`.
        later_stop +=
            usize::from(ops.iter().enumerate().any(|(i, op)| matches!(op, Op::Set { .. }) && !staged.refused.contains(&i) && ops[..i].iter().filter(|o| matches!(o, Op::Stop { .. })).count() >= 2));
        // The orders an arrival-order flag gets wrong: a `Stop` booked after a `start_rx` that takes effect later.
        let schedule = sequence.schedule(&terms);
        let effective = |index: usize| schedule.iter().find(|entry| entry.event == generator::Event::Op(index)).map(|entry| (entry.e, entry.seq)).unwrap();
        // A refused `start_rx` that would have taken effect before a start accepted earlier and not begun yet: the line would have kept the first.
        earlier_after_booked_ahead += usize::from(staged.refused_starts.iter().any(|b| staged.starts.iter().any(|(a, _)| a < b && effective(*a).0 > effective(*b).0)));
        future_start_then_stop +=
            usize::from((0..ops.len()).any(|a| matches!(ops[a], Op::StartRx { .. }) && (a + 1..ops.len()).any(|b| matches!(ops[b], Op::Stop { .. }) && effective(b) < effective(a))));
    }
    for class in CLASSES {
        assert!(counts.get(&class).copied().unwrap_or(0) >= 100, "{class:?}: {counts:?}");
    }
    assert!(accepted >= 100 && refused >= 100, "accepted {accepted}, refused {refused}");
    assert!(snapshots >= 50, "starts that take a value other than the Run's: {snapshots}");
    assert!(starts_refused >= 100, "start_rx commands the stream refuses as streaming: {starts_refused}");
    assert!(earlier_after_booked_ahead >= 20, "a refused start that would have begun before an accepted, not yet begun one: {earlier_after_booked_ahead}");
    assert!(overwritten >= 20 && later_stop >= 20, "two values before one start: {overwritten}, a value after a second Stop: {later_stop}");
    assert!(future_start_then_stop >= 50, "a `Stop` takes effect before an earlier-booked start: {future_start_then_stop}");
}

#[test]
fn rm_26_the_staging_oracle_agrees_with_staging() {
    // The oracle (generator, written apart) and the pure types (`Staging` over `Line::streaming`) decide each `Set` of 1 000 sequences alike and
    // give each start the same values.
    use ezsdr_kernel::spec::{Key, Value};
    use ezsdr_radio::staging::Staging;
    use generator::{Leaf, Op};
    let terms = oracle_terms();
    let key = |name: &str| Key::parse(name).unwrap();
    let mut disagreements = Vec::new();
    for seed in 0..1_000 {
        let sequence = generator::sequence(seed);
        let oracle = sequence.staged(&terms, |_| true);
        let schedule = sequence.schedule(&terms);
        let ops: Vec<&Op> = sequence.ops().map(|(_, op)| op).collect();
        let config =
            [(key("radio.rx.c0.stream"), Value::from(0)), (key("radio.rx.c0.frequency_hz"), Value::num(1.0e9).unwrap()), (key("radio.rx.c0.gain_db"), Value::num(0.0).unwrap())].into_iter().collect();
        let mut staging = Staging::new(config, &ezsdr_radio::channels::Description::new(&ezsdr_radio::channels::Layout::Ideal { rx: 1, tx: 0 }, 1_000));
        let mut line = Line::new(terms.stream);
        let (mut refused, mut starts, mut refused_starts) = (Vec::new(), Vec::new(), Vec::new());
        for (index, op) in ops.iter().enumerate() {
            let entry = schedule.iter().find(|entry| entry.event == generator::Event::Op(index)).unwrap();
            match op {
                Op::StopStart { .. } => unreachable!("only receive Replay sequences draw it"),
                Op::Stop { .. } => {
                    line.book(item(entry.e, entry.seq, entry.receipt, Kind::Stop)).unwrap();
                }
                Op::StartRx { .. } => {
                    // RM-21: the shared decision refuses a start on a stream that is streaming, and the line is not changed by it.
                    let Ok(snapshot) = staging.start(0, line.streaming()) else {
                        refused_starts.push(index);
                        continue;
                    };
                    line.book(item(entry.e, entry.seq, entry.receipt, Kind::Start { bound: None })).unwrap();
                    let value = |name: &str, initial: f64, leaf: Leaf| -> Option<u8> {
                        let held = match snapshot[&key(name)] {
                            Value::Scalar(ezsdr_kernel::spec::Scalar::Num(value)) => value.get(),
                            ref other => panic!("{other:?}"),
                        };
                        (held != initial).then(|| (0..8u8).find(|v| leaf.value(*v) == held).expect("a generated value"))
                    };
                    // `v = 0` of a gain is the Run's own value, which the oracle calls "the value 0": compare through the number.
                    starts.push((index, (value("radio.rx.c0.frequency_hz", 1.0e9, Leaf::Frequency), value("radio.rx.c0.gain_db", 0.0, Leaf::Gain))));
                    continue;
                }
                Op::Set { leaf, v } => {
                    let name = match leaf {
                        Leaf::Frequency => "radio.rx.c0.frequency_hz",
                        Leaf::Gain => "radio.rx.c0.gain_db",
                    };
                    if staging.set(&key(name), Value::num(leaf.value(*v)).unwrap(), false, 0, |_| line.streaming(), |_| None).is_err() {
                        refused.push(index);
                    }
                }
            }
        }
        // The Run's own frequency is 1 GHz, the value 0 of `Leaf::Frequency`, and its gain 0 dB, the value 0 of `Leaf::Gain`: both read as `None`.
        let normal = |snapshot: generator::Snapshot| (snapshot.0.filter(|v| *v != 0), snapshot.1.filter(|v| *v != 0));
        let oracle_starts: Vec<_> = oracle.starts.iter().map(|(index, snapshot)| (*index, normal(*snapshot))).collect();
        if oracle.refused != refused || oracle.refused_starts != refused_starts || oracle_starts != starts {
            disagreements.push(format!("seed {seed}: oracle {oracle:?}, staging refused {refused:?} refused starts {refused_starts:?} starts {starts:?}"));
        }
    }
    assert!(disagreements.is_empty(), "{} sequences differ, the first: {:#?}", disagreements.len(), &disagreements[..disagreements.len().min(5)]);
}

// ---------------------------------------------------------------- RX-1 sub-step 1a

/// The x3xx receive stream's terms at `rate`, T0 = 0 on the 1 GHz root: 10 ms start lead,
/// one 2 000-sample receive call and the 3 ms delivery allowance.
fn x3xx_stream(rate: u64) -> Stream {
    let timing = ezsdr_radio::x3xx::timing();
    Stream { direction: Direction::Rx, origin: 0, config: config(1, rate), lead: timing.rx_start_lead_ns, call: 2_000, allowance: ezsdr_radio::x3xx::DELIVERY_ALLOWANCE_NS }
}

/// The x3xx terms on the 1 GHz root at T0 = 2 s for `rate`.
fn x3xx_terms(rate: u64) -> Terms {
    let t0 = 2_000 * MS;
    let mut stream = x3xx_stream(rate);
    stream.origin = t0;
    Terms { t0, root_hz: 1_000_000_000, stream }
}

type PlanRow = (i64, Option<i64>, Option<i64>, Option<u64>, bool);

#[test]
fn rx1_the_timeline_cases() {
    use ezsdr_kernel::time::TimeError;
    use ezsdr_radio::timeline::command_instant;

    let stream = x3xx_stream(1_000_000);
    let start = |e, seq, ready, bound| item(e, seq, ready, Kind::Start { bound });
    let plan_of = |line: &Line| -> Vec<PlanRow> { line.plan.iter().map(|s| (s.origin, s.cut, s.bound, s.by, s.ends_at_bound())).collect() };
    let book = |line: &mut Line, item: Item| {
        line.book(item).unwrap();
    };

    // S5: Stop at 10 ms, A = start(n = 100 000) at 10 ms, B at 30 ms with at = 40 ms.
    let mut s5 = Line::new(stream);
    book(&mut s5, item(10 * MS, 0, 10 * MS, Kind::Stop));
    book(&mut s5, start(10 * MS, 1, 10 * MS, Some(100_000)));
    assert_eq!(plan_of(&s5), [(0, Some(10_000), None, None, false), (25 * MS, Some(100_000), Some(100_000), Some(1), true)]);
    assert!(!s5.streaming(), "a bounded segment is not streaming");
    assert_eq!(s5.bound_end(), Some(125 * MS));
    assert_eq!(command_instant(Some(&s5), Some(40 * MS), 30 * MS), 125 * MS);
    let e_b = command_instant(Some(&s5), Some(40 * MS), 30 * MS);
    book(&mut s5, start(e_b, 2, 30 * MS, None));
    assert_eq!(plan_of(&s5), [(0, Some(10_000), None, None, false), (25 * MS, Some(100_000), Some(100_000), Some(1), true), (140 * MS, None, None, Some(2), false)]);
    assert!(s5.streaming());
    assert_eq!(s5.bound_end(), None);

    // S5b': the Stop at 50 ms (booked after B) cuts A at 25 000, clears its bound, and
    // leaves B's fixed e at 125 ms; its origin follows RM-25 and lands on 125 ms.
    let mut s5b_prime = s5.clone();
    book(&mut s5b_prime, item(50 * MS, 3, 50 * MS, Kind::Stop));
    assert_eq!(s5b_prime.items.iter().find(|item| item.seq == 2).unwrap().e, 125 * MS);
    assert_eq!(plan_of(&s5b_prime)[1], (25 * MS, Some(25_000), None, Some(1), false));
    assert_eq!(s5b_prime.plan[2].origin, 125 * MS);
    assert_eq!(s5b_prime.plan.len(), 3);
    let mut s5b_late = s5.clone();
    book(&mut s5b_late, item(115 * MS, 3, 115 * MS, Kind::Stop));
    assert_eq!(s5b_late.plan[2].origin, 130 * MS);
    // Ideal terms: L = call = allowance = 0 gives A = [10 ms, 110 ms), B's e = origin = 110 ms before and after the Stop.
    let ideal = Stream { direction: Direction::Rx, origin: 0, config: config(1, 1_000_000), lead: 0, call: 0, allowance: 0 };
    let mut ideal_line = Line::new(ideal);
    book(&mut ideal_line, item(10 * MS, 0, 10 * MS, Kind::Stop));
    book(&mut ideal_line, start(10 * MS, 1, 10 * MS, Some(100_000)));
    assert_eq!(ideal_line.plan[1].origin, 10 * MS);
    assert_eq!(ideal_line.plan[1].cut, Some(100_000));
    let e_ideal = command_instant(Some(&ideal_line), Some(40 * MS), 30 * MS);
    assert_eq!(e_ideal, 110 * MS);
    book(&mut ideal_line, start(e_ideal, 2, 30 * MS, None));
    assert_eq!(ideal_line.plan[2].origin, 110 * MS);
    let mut ideal_stop = ideal_line.clone();
    book(&mut ideal_stop, item(50 * MS, 3, 50 * MS, Kind::Stop));
    assert_eq!(ideal_stop.plan[2].origin, 110 * MS, "S5b' with an ideal stream");

    // S5b: A = start(n = 1 000 000) at 10 ms, Stop at 200 ms, B at 300 ms, Stop at 1 200 ms.
    let mut s5b = Line::new(stream);
    book(&mut s5b, item(10 * MS, 0, 10 * MS, Kind::Stop));
    book(&mut s5b, start(10 * MS, 1, 10 * MS, Some(1_000_000)));
    book(&mut s5b, item(200 * MS, 2, 200 * MS, Kind::Stop));
    assert_eq!(s5b.bound_end(), None);
    let e_s5b = command_instant(Some(&s5b), None, 300 * MS);
    assert_eq!(e_s5b, 300 * MS);
    book(&mut s5b, start(e_s5b, 3, 300 * MS, None));
    assert_eq!(plan_of(&s5b), [(0, Some(10_000), None, None, false), (25 * MS, Some(175_000), None, Some(1), false), (310 * MS, None, None, Some(3), false)]);
    book(&mut s5b, item(1_200 * MS, 4, 1_200 * MS, Kind::Stop));
    assert_eq!(s5b.plan[2].cut, Some(890_000));
    assert_eq!(s5b.plan[2].origin, 310 * MS);

    // Neon B1: a Stop in (instant(n - 1), instant(n)) rounding to sample 2 ends A by Stop,
    // while a Stop at instant(2) comes after the bound and does nothing.
    let mut rounding = Line::new(stream);
    book(&mut rounding, item(10 * MS, 0, 10 * MS, Kind::Stop));
    book(&mut rounding, start(10 * MS, 1, 10 * MS, Some(2)));
    let origin = rounding.plan[1].origin;
    assert_eq!(origin, 25 * MS);
    let bound_instant = rounding.plan[1].instant(2).unwrap();
    assert_eq!(bound_instant, origin + 2_000);
    let mut rounded = rounding.clone();
    book(&mut rounded, item(origin + 1_500, 2, origin + 1_500, Kind::Stop));
    assert_eq!(rounded.plan[1].cut, Some(2));
    assert_eq!(rounded.plan[1].bound, None);
    assert!(!rounded.plan[1].ends_at_bound());
    let mut exact_stop = rounding.clone();
    book(&mut exact_stop, item(bound_instant, 2, bound_instant, Kind::Stop));
    assert_eq!(exact_stop.plan[1].cut, Some(2));
    assert_eq!(exact_stop.plan[1].bound, Some(2));
    assert!(exact_stop.plan[1].ends_at_bound());
    let mut at_bound_start = rounding.clone();
    let e_bound_start = command_instant(Some(&rounding), Some(bound_instant), bound_instant);
    assert_eq!(e_bound_start, bound_instant);
    book(&mut at_bound_start, start(e_bound_start, 2, bound_instant, None));
    assert_eq!(at_bound_start.plan[2].origin, bound_instant + 15 * MS);
    assert_eq!(at_bound_start.plan[1].bound, Some(2));
    assert!(at_bound_start.plan[1].ends_at_bound());

    // S5d and M2: the initial segment is streaming; an unbounded segment after a Stop is streaming.
    assert!(Line::new(stream).streaming(), "S5d: T0's segment streams");
    let mut m2 = Line::new(stream);
    book(&mut m2, item(10 * MS, 0, 10 * MS, Kind::Stop));
    book(&mut m2, start(10 * MS, 1, 10 * MS, None));
    assert!(m2.streaming(), "M2: an unbounded segment after a Stop streams");

    // S17: n = 1, 2, 4 999 end at sample n.
    for n in [1, 2, 4_999] {
        let mut line = Line::new(stream);
        book(&mut line, item(10 * MS, 0, 10 * MS, Kind::Stop));
        book(&mut line, start(10 * MS, 1, 10 * MS, Some(n)));
        let segment = line.plan[1];
        assert_eq!(segment.cut, Some(n), "n {n}");
        assert_eq!(segment.bound, Some(n), "n {n}");
        assert!(segment.ends_at_bound(), "n {n}");
        assert_eq!(segment.cut.map(|cut| segment.instant(cut).unwrap()), Some(segment.instant(n).unwrap()));
    }

    // M3: a finite C behind finite B has e = the instant of B's bound.
    let mut m3 = Line::new(stream);
    book(&mut m3, item(10 * MS, 0, 10 * MS, Kind::Stop));
    book(&mut m3, start(10 * MS, 1, 10 * MS, Some(100)));
    let a_bound = m3.plan[1].instant(100).unwrap();
    let e_b = command_instant(Some(&m3), None, 20 * MS);
    assert_eq!(e_b, a_bound);
    book(&mut m3, start(e_b, 2, 20 * MS, Some(200)));
    let b_bound = m3.plan[2].instant(200).unwrap();
    let e_c = command_instant(Some(&m3), None, 30 * MS);
    assert_eq!(e_c, b_bound);
    book(&mut m3, start(e_c, 3, 30 * MS, Some(300)));
    assert_eq!(m3.plan.iter().map(|s| s.by).collect::<Vec<_>>(), [None, Some(1), Some(2), Some(3)]);
    assert_eq!(m3.plan.iter().map(|s| s.bound).collect::<Vec<_>>(), [None, Some(100), Some(200), Some(300)]);
    assert!(m3.plan[1].origin < m3.plan[2].origin && m3.plan[2].origin < m3.plan[3].origin);

    // M4: a refused finite A halts as a virtual segment to its own bound: not streaming, plan excludes it.
    let mut m4 = Line::new(stream);
    book(&mut m4, item(10 * MS, 0, 10 * MS, Kind::Stop));
    book(&mut m4, start(15 * MS, 1, 15 * MS, Some(20_000)));
    assert_eq!(m4.plan[1].origin, 25 * MS);
    assert_eq!(m4.plan[1].instant(20_000).unwrap(), 45 * MS);
    assert!(m4.refuse(1).unwrap());
    assert!(!m4.streaming());
    assert_eq!(m4.bound_end(), Some(45 * MS));
    assert_eq!(m4.plan.iter().map(|s| s.by).collect::<Vec<_>>(), [None]);
    let e_m4_b = command_instant(Some(&m4), None, 30 * MS);
    assert_eq!(e_m4_b, 45 * MS);
    book(&mut m4, start(e_m4_b, 2, 30 * MS, None));
    assert_eq!(plan_of(&m4), [(0, Some(10_000), None, None, false), (60 * MS, None, None, Some(2), false)]);

    // End: at bound + 1 ms it changes nothing; before the bound it cuts the segment and clears the bound.
    let mut end_base = Line::new(stream);
    book(&mut end_base, item(10 * MS, 0, 10 * MS, Kind::Stop));
    book(&mut end_base, start(10 * MS, 1, 10 * MS, Some(100_000)));
    let mut end_after = end_base.clone();
    book(&mut end_after, item(126 * MS, 2, 126 * MS, Kind::End { abort: false }));
    assert_eq!(end_after.plan[1].cut, Some(100_000));
    assert_eq!(end_after.plan[1].bound, Some(100_000));
    assert!(end_after.plan[1].ends_at_bound());
    assert_eq!(end_after.plan.len(), 2);
    let mut end_before = end_base.clone();
    book(&mut end_before, item(100 * MS, 2, 100 * MS, Kind::End { abort: true }));
    assert_eq!(end_before.plan[1].cut, Some(75_000));
    assert_eq!(end_before.plan[1].bound, None);
    assert!(!end_before.plan[1].ends_at_bound());
    // RM-21: the end that cut the finite segment does not make the stream streaming (it was not before the end, nor after the bound).
    assert!(!end_base.streaming() && !end_before.streaming() && !end_after.streaming());
    let mut end_unbounded = Line::new(stream);
    book(&mut end_unbounded, item(10 * MS, 0, 10 * MS, Kind::Stop));
    book(&mut end_unbounded, start(10 * MS, 1, 10 * MS, None));
    assert!(end_unbounded.streaming(), "an unbounded segment streams");
    book(&mut end_unbounded, item(100 * MS, 2, 100 * MS, Kind::End { abort: true }));
    assert!(end_unbounded.streaming(), "and the end does not change that");

    // X1: a bound that cannot fit (i64::MAX) refuses the booking and leaves the line as it was.
    let mut x1 = Line::new(stream);
    book(&mut x1, item(10 * MS, 0, 10 * MS, Kind::Stop));
    let before = x1.clone();
    assert_eq!(x1.book(start(20 * MS, 1, 20 * MS, Some(i64::MAX))), Err(TimeError::Overflow));
    assert_eq!(x1, before);
    assert_eq!(x1.streaming(), before.streaming());

    // R1: at 3 MS/s, instant(1) and instant(2) round up to +334 and +667 ticks from the origin.
    let third = x3xx_stream(3_000_000);
    let mut fractional = Line::new(third);
    book(&mut fractional, item(10 * MS, 0, 10 * MS, Kind::Stop));
    book(&mut fractional, start(10 * MS, 1, 10 * MS, Some(2)));
    let segment = fractional.plan.iter().find(|s| s.by == Some(1)).unwrap();
    assert_eq!(segment.instant(1).unwrap(), segment.origin + 334);
    assert_eq!(segment.instant(2).unwrap(), segment.origin + 667);
    assert_eq!(segment.cut, Some(2));
    assert!(segment.ends_at_bound());
}

#[test]
fn rx1_bounded_sequences_end_before_the_horizon() {
    let terms = x3xx_terms(1_000_000);
    let horizon = terms.t0 + 900 * MS;
    let mut bounds = 0;
    for seed in 0..2_000 {
        let sequence = generator::bounded(seed);
        let mut line = generator::model::RefLine::new(terms.stream);
        for (index, (round, op)) in sequence.ops().enumerate() {
            let receipt = terms.t0 + terms.ticks(round);
            let seq = (sequence.faults.len() + index) as u64;
            match *op {
                generator::Op::StopStart { .. } => unreachable!("only receive Replay sequences draw it"),
                generator::Op::Stop { .. } => line.stop(seq, receipt, receipt, None),
                generator::Op::StartRx { at, samples } => {
                    let at = at.map(|ns| receipt + terms.ticks(ns));
                    line.start(seq, receipt, receipt, at, samples);
                }
                generator::Op::Set { .. } => {}
            }
        }
        for segment in line.plan() {
            assert!(segment.origin < horizon, "seed {seed}: origin {} not before {horizon}", segment.origin);
            if let Some(bound) = segment.bound {
                let instant = generator::model::instant(segment.origin, segment.config.ratio, bound);
                assert!(instant < horizon, "seed {seed}: bound instant {instant} not before {horizon}");
                bounds += 1;
            }
        }
    }
    assert!(bounds > 0, "bounded sequences carry bounds");
}

#[test]
fn rx1_sequence_is_unchanged_by_bounds() {
    fn mix(state: &mut u64, value: i64) {
        for byte in value.to_le_bytes() {
            *state ^= u64::from(byte);
            *state = state.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    let terms = oracle_terms();
    for (direction, expected, expected_count) in [(Direction::Rx, 0xdc04_6095_8c0b_5a93_u64, 13_079_i64), (Direction::Tx, 0x674e_a355_8c59_8518_u64, 8_535_i64)] {
        let mut stream = terms.stream;
        stream.direction = direction;
        let terms = generator::Terms { stream, ..terms };
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut count = 0i64;
        for seed in 0..1_000u64 {
            let sequence = generator::sequence(seed);
            for entry in sequence.schedule(&terms) {
                mix(&mut hash, entry.e);
                mix(&mut hash, entry.seq as i64);
                mix(&mut hash, entry.receipt);
                match entry.event {
                    generator::Event::Op(index) => {
                        mix(&mut hash, 0);
                        mix(&mut hash, index as i64);
                    }
                    generator::Event::Fault(index) => {
                        mix(&mut hash, 1);
                        mix(&mut hash, index as i64);
                    }
                }
                count += 1;
            }
            for item in sequence.items(&terms) {
                mix(&mut hash, item.e);
                mix(&mut hash, item.seq as i64);
                mix(&mut hash, item.ready);
                let (kind, abort) = match item.kind {
                    Kind::Stop => (0, 0),
                    Kind::StopStart(_) => unreachable!("sequence(seed) never stops one start"),
                    Kind::Start { bound } => {
                        assert_eq!(bound, None, "sequence(seed) never bounds a start");
                        (1, 0)
                    }
                    Kind::End { abort: false } => (2, 0),
                    Kind::End { abort: true } => (3, 1),
                };
                mix(&mut hash, kind);
                mix(&mut hash, abort);
                count += 1;
            }
        }
        assert_eq!(hash, expected, "{direction:?}: sequence(seed) 0..1000's schedule and items changed");
        assert_eq!(count, expected_count, "{direction:?}");
    }
}

#[test]
fn rx1_a_pruned_bounded_line_plans_as_one_that_keeps_every_item() {
    let mut pruned_any = 0;
    let mut handed_any = 0;
    let mut bound_ended = 0;
    for seed in 0..1_000 {
        let sequence = generator::bounded(seed);
        for direction in [Direction::Rx, Direction::Tx] {
            let stream = Stream { origin: 2_000 * MS, call: 2_000, allowance: 3 * MS, ..stream(direction, 1) };
            let terms = Terms { t0: 2_000 * MS, root_hz: 1_000_000_000, stream };
            let items = sequence.items(&terms);
            let model = bounded_test_model(&sequence, &terms);
            let (mut full, mut pruned) = (Line::new(stream), Line::new(stream));
            let (mut history, mut boundary) = (Vec::new(), i64::MIN);
            let mut ordered = items.clone();
            ordered.sort_by_key(|item| (item.ready, item.seq));
            for (index, item) in ordered.iter().copied().enumerate() {
                let next = ordered[index..].iter().map(|item| item.e).min().expect("this item");
                let before = pruned.items.len();
                for at in [boundary, next, next] {
                    history.extend(pruned.prune(at));
                }
                boundary = next;
                pruned_any += before - pruned.items.len();
                assert_eq!(planned_with(&history, &pruned), planned(&full), "seed {seed}, {direction:?}, prune before item {}", item.seq);
                full.book(item).unwrap();
                pruned.book(item).unwrap();
                if item.seq % 5 == 4 && matches!(item.kind, Kind::Start { .. }) {
                    assert!(full.refuse(item.seq).unwrap() && pruned.refuse(item.seq).unwrap());
                }
                let at = format!("seed {seed}, {direction:?}, after item {}", item.seq);
                assert_eq!(planned_with(&history, &pruned), planned(&full), "{at}");
                assert_eq!(history[..], full.plan[..history.len()], "{at}");
                let expected: Vec<Option<u64>> = model.handed(boundary).iter().map(|segment| segment.by).collect();
                assert_eq!(history.iter().map(|segment| segment.by).collect::<Vec<_>>(), expected, "{at}");
                assert!(history.iter().all(|segment| segment.cut.is_some()), "{at}: the running segment is never handed back");
                assert!(pruned.plan.len() <= pruned.items.len() + 1, "{at}: the line holds outstanding work");
                for segment in &pruned.plan {
                    for t in [boundary, boundary.saturating_add(7 * MS)] {
                        assert_eq!(pruned.made(segment.origin, segment.config, t, u64::MAX).unwrap(), full.made(segment.origin, segment.config, t, u64::MAX).unwrap(), "{at}, made at {t}");
                    }
                }
            }
            handed_any += history.len();
            bound_ended += history.iter().filter(|segment| segment.ends_at_bound()).count();
        }
    }
    assert!(pruned_any > 0 && handed_any > 0 && bound_ended > 0, "some item is pruned, and some segment that ended at its bound is handed back");
}

/// The reference model over the bounded sequence's operations as `sequence.items` books them,
/// with the test's fixed `seq % 5 == 4` refusals; for a transmit stream there are no segments.
fn bounded_test_model(sequence: &generator::Sequence, terms: &Terms) -> generator::model::RefLine {
    let mut line = generator::model::RefLine::new(terms.stream);
    if terms.stream.direction != Direction::Rx {
        return line;
    }
    let loss = sequence.faults.iter().enumerate().filter(|(_, (_, fault))| *fault == generator::Fault::Loss).map(|(index, (at, _))| (index, terms.t0 + terms.ticks(*at))).min_by_key(|(_, at)| *at);
    for (index, (round, op)) in sequence.ops().enumerate() {
        let receipt = terms.t0 + terms.ticks(round);
        if loss.is_some_and(|(_, at)| receipt >= at) {
            continue;
        }
        let seq = (sequence.faults.len() + index) as u64;
        match *op {
            generator::Op::StopStart { .. } => unreachable!("only receive Replay sequences draw it"),
            generator::Op::Stop { .. } => line.stop(seq, receipt, receipt, None),
            generator::Op::StartRx { at, samples } => {
                let at = at.map(|ns| receipt + terms.ticks(ns));
                let outcome = line.start(seq, receipt, receipt, at, samples);
                if outcome.booked && seq % 5 == 4 {
                    assert!(line.refuse(seq));
                }
            }
            generator::Op::Set { .. } => {}
        }
    }
    if let Some((index, at)) = loss {
        line.end(index as u64, at, at, false, None);
    }
    line
}

#[test]
fn rx1_the_staging_oracle_agrees_with_staging_when_bounded() {
    use ezsdr_kernel::spec::{Key, Value};
    use ezsdr_radio::staging::Staging;
    use generator::{Leaf, Op};
    let terms = oracle_terms();
    let key = |name: &str| Key::parse(name).unwrap();
    let config: std::collections::BTreeMap<Key, Value> =
        [(key("radio.rx.c0.stream"), Value::from(0)), (key("radio.rx.c0.frequency_hz"), Value::num(1.0e9).unwrap()), (key("radio.rx.c0.gain_db"), Value::num(0.0).unwrap())].into_iter().collect();
    let mut disagreements = Vec::new();
    for seed in 0..1_000 {
        let sequence = generator::bounded(seed);
        let oracle = sequence.staged(&terms, |_| true);
        let schedule = sequence.schedule(&terms);
        let ops: Vec<&Op> = sequence.ops().map(|(_, op)| op).collect();
        let mut staging = Staging::new(config.clone(), &ezsdr_radio::channels::Description::new(&ezsdr_radio::channels::Layout::Ideal { rx: 1, tx: 0 }, 1_000));
        let mut line = Line::new(terms.stream);
        let (mut refused, mut starts, mut refused_starts) = (Vec::new(), Vec::new(), Vec::new());
        for (index, op) in ops.iter().enumerate() {
            let entry = schedule.iter().find(|entry| entry.event == generator::Event::Op(index)).unwrap();
            match op {
                Op::StopStart { .. } => unreachable!("only receive Replay sequences draw it"),
                Op::Stop { .. } => {
                    line.book(item(entry.e, entry.seq, entry.receipt, Kind::Stop)).unwrap();
                }
                Op::StartRx { samples, .. } => {
                    let Ok(snapshot) = staging.start(0, line.streaming()) else {
                        refused_starts.push(index);
                        continue;
                    };
                    line.book(item(entry.e, entry.seq, entry.receipt, Kind::Start { bound: *samples })).unwrap();
                    let value = |name: &str, initial: f64, leaf: Leaf| -> Option<u8> {
                        let held = match snapshot[&key(name)] {
                            Value::Scalar(ezsdr_kernel::spec::Scalar::Num(value)) => value.get(),
                            ref other => panic!("{other:?}"),
                        };
                        (held != initial).then(|| (0..8u8).find(|v| leaf.value(*v) == held).expect("a generated value"))
                    };
                    starts.push((index, (value("radio.rx.c0.frequency_hz", 1.0e9, Leaf::Frequency), value("radio.rx.c0.gain_db", 0.0, Leaf::Gain))));
                }
                Op::Set { leaf, v } => {
                    let name = match leaf {
                        Leaf::Frequency => "radio.rx.c0.frequency_hz",
                        Leaf::Gain => "radio.rx.c0.gain_db",
                    };
                    if staging.set(&key(name), Value::num(leaf.value(*v)).unwrap(), false, 0, |_| line.streaming(), |_| None).is_err() {
                        refused.push(index);
                    }
                }
            }
        }
        let normal = |snapshot: generator::Snapshot| (snapshot.0.filter(|v| *v != 0), snapshot.1.filter(|v| *v != 0));
        let oracle_starts: Vec<_> = oracle.starts.iter().map(|(index, snapshot)| (*index, normal(*snapshot))).collect();
        if oracle.refused != refused || oracle.refused_starts != refused_starts || oracle_starts != starts {
            disagreements.push(format!("seed {seed}: oracle {oracle:?}, staging refused {refused:?} refused starts {refused_starts:?} starts {starts:?}"));
        }
    }
    assert!(disagreements.is_empty(), "{} bounded sequences differ, the first: {:#?}", disagreements.len(), &disagreements[..disagreements.len().min(5)]);

    // S5c: a cold value set during a finite segment is accepted; it belongs to the queued B,
    // not to A's already-booked configuration.
    let mut line = Line::new(terms.stream);
    line.book(item(10 * MS, 0, 10 * MS, Kind::Stop)).unwrap();
    line.book(item(10 * MS, 1, 10 * MS, Kind::Start { bound: Some(100_000) })).unwrap();
    assert!(!line.streaming(), "S5c: a finite segment is not streaming");
    let mut staging = Staging::new(config, &ezsdr_radio::channels::Description::new(&ezsdr_radio::channels::Layout::Ideal { rx: 1, tx: 0 }, 1_000));
    let frequency = key("radio.rx.c0.frequency_hz");
    staging.set(&frequency, Value::num(1.5e9).unwrap(), false, 0, |_| line.streaming(), |_| None).expect("S5c: a cold value during a finite segment is accepted");
    let snapshot = staging.start(0, line.streaming()).expect("S5c: B is accepted behind A");
    assert_eq!(snapshot[&frequency], Value::num(1.5e9).unwrap(), "S5c: B takes the value set during A");
}

#[derive(Default, Debug)]
struct Rx1Coverage {
    bound_ended: usize,
    start_at_bound: usize,
    stop_before_bound: usize,
    refused_finite: usize,
    queued_behind_virtual: usize,
    end_after_bound: usize,
    abort_delivered: usize,
    stop_delivered_over: usize,
    equal_e: usize,
    fractional_bound: usize,
}

#[derive(Clone, Copy)]
enum BookingEvent {
    Stop { now: i64 },
    End { now: i64, abort: bool },
    Start { now: i64, at: Option<i64>, bound: Option<i64> },
}

impl BookingEvent {
    fn now(self) -> i64 {
        match self {
            BookingEvent::Stop { now } | BookingEvent::End { now, .. } | BookingEvent::Start { now, .. } => now,
        }
    }
}

fn rx1_draw_delivered(rng: &mut generator::Rng, model: &generator::model::RefLine, e: i64, seq: u64) -> Option<(i64, i64)> {
    if rng.below(3) != 0 {
        return None;
    }
    let active = model.active_at(e, seq)?;
    let sample_at = generator::model::sample_at_or_after(active.origin, active.config.ratio, e);
    let high = active.bound.map_or(sample_at + 3_000, |bound| (sample_at + 3_000).min(bound)).max(0);
    Some((rng.below(high as u64 + 1) as i64, sample_at))
}

fn rx1_check_agreement(line: &Line, model: &generator::model::RefLine, at: &str, seed: u64, rng: &mut generator::Rng, initially_on: bool) {
    assert_eq!(line.streaming(), model.streaming(), "{at}: streaming");
    assert_eq!(line.bound_end(), model.bound_end(), "{at}: bound_end");
    let model_plan = model.plan();
    let expected: Vec<Segment> = model_plan.iter().map(|segment| segment.segment()).collect();
    assert_eq!(line.plan, expected, "{at}: plan");
    let ended: Vec<bool> = line.plan.iter().map(|segment| segment.ends_at_bound()).collect();
    assert_eq!(ended, model_plan.iter().map(|segment| segment.ended_by_bound).collect::<Vec<_>>(), "{at}: ends_at_bound");
    // RM-16: a cut is never past its item's bound (the plan clears `bound` after a Stop, so
    // compare each item's own bound with the cut it made).
    for item in &line.items {
        if let Kind::Start { bound: Some(bound) } = item.kind {
            for segment in line.plan.iter().filter(|segment| segment.by == Some(item.seq)) {
                if let Some(cut) = segment.cut {
                    assert!(cut <= bound, "{at}: item {} bound {bound}, cut {cut}", item.seq);
                }
            }
        }
    }
    check(&line.stream, &line.plan, seed, initially_on);
    for segment in &model_plan {
        let mut times = Vec::new();
        if let Some(bound) = segment.bound {
            let instant = generator::model::instant(segment.origin, segment.config.ratio, bound);
            times.extend([instant - 1, instant, instant + 1]);
        }
        let span = segment.bound.map_or(100 * MS, |bound| (generator::model::instant(segment.origin, segment.config.ratio, bound) - segment.origin).abs().max(MS));
        for _ in 0..3 {
            let offset = rng.below(span as u64 * 2 + 1) as i64 - span;
            times.push(segment.origin + offset);
        }
        for t in times {
            let got = line.made(segment.origin, segment.config, t, u64::MAX).unwrap();
            let want = model.made(segment.origin, segment.config, t, u64::MAX);
            match (got, want) {
                (None, None) => {}
                (Some(got), Some(want)) => {
                    assert_eq!(got, want.segment(), "{at}: made at {t}");
                    assert_eq!(got.ends_at_bound(), want.ended_by_bound, "{at}: made ends_at_bound at {t}");
                }
                (got, want) => panic!("{at}: made at {t} differs: {got:?} vs {want:?}"),
            }
        }
    }
}

fn rx1_case(terms: &Terms, sequence: &generator::Sequence, rng: &mut generator::Rng, bounded: bool, cov: &mut Rx1Coverage, seed: u64) {
    let stream = terms.stream;
    let mut model = generator::model::RefLine::new(stream);
    let mut line = Line::new(stream);
    let mut next_seq = 0u64;
    let abort_case = rng.below(4) == 0;
    let loss = sequence.faults.iter().enumerate().filter(|(_, (_, fault))| *fault == generator::Fault::Loss).map(|(index, (at, _))| (index, terms.t0 + terms.ticks(*at))).min_by_key(|(_, at)| *at);
    let mut events = Vec::new();
    let mut last_receipt = terms.t0;
    for (round, op) in sequence.ops() {
        let receipt = terms.t0 + terms.ticks(round);
        last_receipt = last_receipt.max(receipt);
        if loss.is_some_and(|(_, at)| receipt >= at) {
            continue;
        }
        match op {
            generator::Op::StopStart { .. } => unreachable!("only receive Replay sequences draw it"),
            generator::Op::Stop { .. } => events.push(BookingEvent::Stop { now: receipt }),
            generator::Op::StartRx { at, samples } => {
                events.push(BookingEvent::Start { now: receipt, at: at.map(|ns| receipt + terms.ticks(ns)), bound: *samples });
            }
            generator::Op::Set { .. } => {}
        }
    }
    if let Some((_, at)) = loss {
        events.push(BookingEvent::End { now: at, abort: false });
    }
    if abort_case {
        let now = last_receipt.max(events.iter().map(|event| event.now()).max().unwrap_or(terms.t0)) + 100 * rng.below(100_000) as i64;
        events.push(BookingEvent::End { now, abort: true });
    }
    let mut pending: Vec<(usize, u64)> = Vec::new();
    let mut done = 0usize;
    rx1_check_agreement(&line, &model, &format!("seed {seed} initial"), seed, rng, true);
    for event in events {
        let event_now = event.now();
        match event {
            BookingEvent::Stop { now } => {
                let seq = next_seq;
                let equal_e = model.items().iter().any(|item| item.e == now);
                let active_before = if bounded { model.active_at(now, seq) } else { None };
                let delivered = rx1_draw_delivered(rng, &model, now, seq);
                if bounded {
                    if equal_e {
                        cov.equal_e += 1;
                    }
                    if active_before.is_some_and(|segment| segment.bound.is_some()) {
                        cov.stop_before_bound += 1;
                    }
                    if let Some((delivered, sample_at)) = delivered {
                        if delivered > sample_at {
                            cov.stop_delivered_over += 1;
                        }
                    }
                }
                let delivered = delivered.map(|(delivered, _)| delivered);
                model.stop(seq, now, now, delivered);
                line.book(Item { e: now, seq, ready: now, delivered, refused: false, kind: Kind::Stop }).unwrap();
                next_seq += 1;
            }
            BookingEvent::End { now, abort } => {
                let seq = next_seq;
                let equal_e = model.items().iter().any(|item| item.e == now);
                let delivered = rx1_draw_delivered(rng, &model, now, seq);
                if bounded {
                    if equal_e {
                        cov.equal_e += 1;
                    }
                    if model.bound_end().is_some_and(|bound| now >= bound) {
                        cov.end_after_bound += 1;
                    }
                    if abort && delivered.is_some() {
                        cov.abort_delivered += 1;
                    }
                }
                let delivered = delivered.map(|(delivered, _)| delivered);
                model.end(seq, now, now, abort, delivered);
                line.book(Item { e: now, seq, ready: now, delivered, refused: false, kind: Kind::End { abort } }).unwrap();
                next_seq += 1;
            }
            BookingEvent::Start { now, at, bound } => {
                let pre_plan = if bounded { Some(model.plan()) } else { None };
                let pre_bound = if bounded { model.bound_end() } else { None };
                let timeline_e = ezsdr_radio::timeline::command_instant(Some(&line), at, now);
                let expected_e = model.command_instant(at, now);
                assert_eq!(timeline_e, expected_e, "seed {seed}: command_instant");
                let outcome = model.start(next_seq, now, now, at, bound);
                assert_eq!(outcome.e, expected_e, "seed {seed}: model start e");
                if outcome.booked {
                    let seq = next_seq;
                    let equal_e = line.items.iter().any(|item| item.e == outcome.e);
                    let item = Item { e: outcome.e, seq, ready: now, delivered: None, refused: false, kind: Kind::Start { bound } };
                    line.book(item).unwrap();
                    if bounded {
                        if equal_e {
                            cov.equal_e += 1;
                        }
                        if pre_bound == Some(outcome.e) {
                            cov.start_at_bound += 1;
                            let real = pre_plan.unwrap().last().is_some_and(|segment| {
                                segment.bound.is_some() && segment.cut == segment.bound && generator::model::instant(segment.origin, segment.config.ratio, segment.bound.expect("bound")) == outcome.e
                            });
                            if !real {
                                cov.queued_behind_virtual += 1;
                            }
                        }
                        if let Some(bound) = bound {
                            let ratio = line.stream.config.ratio;
                            if (i128::from(bound) * i128::from(ratio.num())).rem_euclid(i128::from(ratio.den())) != 0 && terms.root_hz == 1_000_000_000 && stream.config.ratio.den() > 1 {
                                cov.fractional_bound += 1;
                            }
                        }
                    }
                    if rng.below(5) == 0 {
                        let delay = 1 + rng.below(3) as usize;
                        pending.push((done + delay, seq));
                    }
                    next_seq += 1;
                }
            }
        }
        done += 1;
        rx1_check_agreement(&line, &model, &format!("seed {seed} after booking at {event_now}"), seed, rng, true);
        let mut index = 0;
        while index < pending.len() {
            if pending[index].0 <= done {
                let (_, seq) = pending.remove(index);
                let finite = line.items.iter().find(|item| item.seq == seq).is_some_and(|item| matches!(item.kind, Kind::Start { bound: Some(_) }));
                assert!(model.refuse(seq), "seed {seed}: model has refused item {seq}");
                assert!(line.refuse(seq).unwrap(), "seed {seed}: line has refused item {seq}");
                if bounded && finite {
                    cov.refused_finite += 1;
                }
                rx1_check_agreement(&line, &model, &format!("seed {seed} after refuse {seq}"), seed, rng, true);
            } else {
                index += 1;
            }
        }
    }
    pending.sort_by_key(|(target, _)| *target);
    for (_, seq) in pending {
        let finite = line.items.iter().find(|item| item.seq == seq).is_some_and(|item| matches!(item.kind, Kind::Start { bound: Some(_) }));
        assert!(model.refuse(seq), "seed {seed}: model has refused item {seq}");
        assert!(line.refuse(seq).unwrap(), "seed {seed}: line has refused item {seq}");
        if bounded && finite {
            cov.refused_finite += 1;
        }
        rx1_check_agreement(&line, &model, &format!("seed {seed} after final refuse {seq}"), seed, rng, true);
    }
    if bounded {
        cov.bound_ended += model.plan().iter().filter(|segment| segment.ended_by_bound).count();
    }
}

#[test]
fn rx1_the_timeline_against_the_reference_model() {
    let mut cov = Rx1Coverage::default();
    for base in [oracle_terms(), x3xx_terms(1_000_000)] {
        for rate in [1_000_000u64, 3_000_000] {
            let terms = Terms {
                t0: base.t0,
                root_hz: base.root_hz,
                stream: Stream { config: Config { channels: base.stream.config.channels, ratio: Rational::new(1_000_000_000, rate).unwrap() }, ..base.stream },
            };
            for seed in 0..2_000u64 {
                for bounded in [false, true] {
                    let sequence = if bounded { generator::bounded(seed) } else { generator::sequence(seed) };
                    let mut rng = generator::Rng(seed ^ 0xB0_0E);
                    rx1_case(&terms, &sequence, &mut rng, bounded, &mut cov, seed);
                }
            }
        }
    }
    eprintln!("RX1 coverage: {cov:?}");
    assert!(cov.bound_ended >= 50, "segments ended at bound: {cov:?}");
    assert!(cov.start_at_bound >= 20, "starts at a bound instant: {cov:?}");
    assert!(cov.stop_before_bound >= 20, "Stops before a bound: {cov:?}");
    assert!(cov.refused_finite >= 10, "refused finite starts: {cov:?}");
    assert!(cov.queued_behind_virtual >= 10, "starts queued behind a virtual bound: {cov:?}");
    assert!(cov.end_after_bound >= 5, "Ends after a bound: {cov:?}");
    assert!(cov.abort_delivered >= 20, "aborts with delivered: {cov:?}");
    assert!(cov.stop_delivered_over >= 20, "Stops with delivered past sample_at(e): {cov:?}");
    assert!(cov.equal_e >= 50, "equal-e item pairs: {cov:?}");
    assert!(cov.fractional_bound >= 10, "fractional bounds rounding up: {cov:?}");
}

// ---------------------------------------------------------------- RX-2 2b: Line::off and the Replay timeline sequence

#[test]
fn rm_21_an_off_line_has_no_segment_before_its_first_start() {
    let stream = rx_stream(&[0], 1_000_000);
    let off = Line::off(stream);
    assert!(!off.streaming(), "an off line is not streaming");
    assert_eq!(off.bound_end(), None, "an off line has no bound end");
    assert_eq!(off.segment(stream.origin, stream.config), None, "an off line has no segment at T0");
    assert!(off.plan.is_empty(), "an off line plans no segment before its first start");
    // the contrast: Line::new has the T0 segment, so only the initial state differs
    let on = Line::new(stream);
    assert_eq!(on.segment(stream.origin, stream.config).map(|segment| segment.by), Some(None));
    assert!(on.streaming());
    // the first start's origin is lattice(max(at, now + L, ready + L)): no previous cut or call term (even if the stream names a call)
    let with_call = Stream { call: 2_000, allowance: 3 * MS, ..rx_stream(&[0], 1_000_000) };
    let mut line = Line::off(with_call);
    line.book(item(MS, 1, 0, Kind::Start { bound: Some(10_000) })).unwrap();
    assert_eq!(line.plan.len(), 1);
    assert_eq!(line.plan[0].origin, 50 * MS, "origin = ready + 50 ms lead, with no T0 cut's call/allowance");
    // a timed start after now and ready + lead lands on the lattice at or after at
    let mut timed = Line::off(with_call);
    timed.book(item(80 * MS, 1, 20 * MS, Kind::Start { bound: Some(10_000) })).unwrap();
    assert_eq!(timed.plan[0].origin, 80 * MS);
    // ready + lead is the floor when at and now are earlier
    let mut ready_floor = Line::off(with_call);
    ready_floor.book(item(MS, 1, 20 * MS, Kind::Start { bound: Some(10_000) })).unwrap();
    assert_eq!(ready_floor.plan[0].origin, 70 * MS);
    // command_instant's floor is still stream.origin (T0)
    let t0 = 2_000 * MS;
    let later = Stream { origin: t0, ..stream };
    let off_later = Line::off(later);
    assert_eq!(ezsdr_radio::timeline::command_instant(Some(&off_later), Some(0), 0), t0);
    assert_eq!(Line::new(later).segment(t0, later.config).map(|segment| segment.by), Some(None));
}

#[test]
fn rm_21_an_off_line_after_an_end_stays_off() {
    let stream = rx_stream(&[0], 1_000_000);
    // an End with no start before it leaves the off line off
    let mut empty = Line::off(stream);
    empty.book(item(10 * MS, 1, 10 * MS, Kind::End { abort: false })).unwrap();
    assert!(!empty.streaming(), "an End on an off line leaves it off");
    assert!(empty.plan.is_empty());
    // a finite segment ended by an End before its bound leaves the line off too (RX-1 E8's rule on an off line)
    let mut finite = Line::off(stream);
    finite.book(item(10 * MS, 1, 10 * MS, Kind::Start { bound: Some(100_000) })).unwrap();
    assert!(!finite.streaming(), "a finite segment is not streaming");
    let origin = finite.plan[0].origin;
    finite.book(item(origin + 20 * MS, 2, origin + 20 * MS, Kind::End { abort: false })).unwrap();
    assert!(!finite.streaming(), "the End that cuts a finite segment leaves the line off");
    assert_eq!(finite.plan.len(), 1);
    let cut = finite.plan[0].cut.expect("an End cuts the segment");
    assert!(cut > 0 && cut < 100_000);
    assert_eq!(finite.plan[0].bound, None, "the End clears the bound");
    // an aborting End leaves it off, and nothing after the End takes effect
    let mut aborted = Line::off(stream);
    aborted.book(item(10 * MS, 1, 10 * MS, Kind::Start { bound: Some(100_000) })).unwrap();
    let origin = aborted.plan[0].origin;
    aborted.book(item(origin + 10 * MS, 2, origin + 10 * MS, Kind::End { abort: true })).unwrap();
    assert!(!aborted.streaming(), "an aborting End leaves the line off");
    let before = aborted.plan.clone();
    aborted.book(item(origin + 50 * MS, 3, origin + 50 * MS, Kind::Start { bound: Some(10) })).unwrap();
    assert_eq!(aborted.plan, before, "nothing after the Run's End takes effect");
}

#[derive(Default, Debug)]
struct ReplayCoverage {
    stop_before_first_start: usize,
    second_start_after_cut: usize,
    stop_while_recording: usize,
    end_cutting_running: usize,
    two_stream_seeds: usize,
    prunes: usize,
    refusals: usize,
    loss_faults: usize,
    overruns: usize,
    kf_zero: usize,
    kf_last: usize,
    mid_overrun: usize,
    empty_readouts: usize,
    end_during_record: usize,
    end_during_readout: usize,
    second_overrun: usize,
    two_streams_hit: usize,
    stopped_then_recording: usize,
    bound_cuts: usize,
    stop_cuts: usize,
}

#[derive(Clone, Copy)]
struct ReplayCoverSegment {
    stream: usize,
    order: u64,
    origin: i64,
    cut: i64,
    samples: u64,
    cut_at: i64,
    recorded_to: Option<u64>,
}

/// The end of the last readout of `stream`'s queued segments at `base`'s terms.
fn replay_planned_last_end(lines: &[Line], starts: &BTreeMap<u64, (usize, u64)>, base: &generator::ReplayTerms, stream: usize) -> Option<i64> {
    let mut readouts = Vec::new();
    for line in lines {
        for segment in &line.plan {
            let Some(by) = segment.by else { continue };
            if !starts.contains_key(&by) {
                continue;
            }
            let Some(c) = segment.cut else { continue };
            if c <= 0 {
                continue;
            }
            let cut_at = segment.instant(c).unwrap();
            let bytes = (c as u64).saturating_mul(4); // one channel
            let dur = base.ticks(readout_ns(&base.readout, bytes));
            readouts.push(Readout { order: by, ready: cut_at.saturating_add(2 * base.w_r), dur });
        }
    }
    let rows = readout_schedule(None, &readouts);
    rows.iter().rev().find(|(order, _, _)| starts.get(order).is_some_and(|&(owner, _)| owner == stream)).map(|&(_, _, end)| end)
}

/// Draws a ready instant above the receipt about 30 % of the time.
fn replay_stress_ready(rng: &mut generator::Rng, receipt: i64) -> i64 {
    if rng.below(100) < 30 { receipt + 1 + rng.below(20_000_000) as i64 } else { receipt }
}

/// Prunes a copy of `line` at three sorted boundaries and checks that the handed segments followed by the plan are
/// the full plan.
fn replay_check_prune(line: &Line, cov: &mut ReplayCoverage) {
    let full = planned(line);
    let mut boundaries: Vec<i64> = line.items.iter().map(|item| item.e).collect();
    boundaries.sort_unstable();
    let mut pruned = line.clone();
    let mut history = Vec::new();
    let picks = if boundaries.is_empty() { vec![0] } else { vec![boundaries[0], boundaries[boundaries.len() / 2], boundaries[boundaries.len() - 1].saturating_add(1)] };
    for before in picks {
        history.extend(pruned.prune(before));
        assert_eq!(planned_with(&history, &pruned), full, "prune before {before} changed the plan");
        cov.prunes += 1;
    }
}

/// The clean 1 MS/s pass: bookings use the Provider's `rx_ready` from the readout schedule, so the model's windows are
/// the generator's windows; it also counts the placement coverage.
fn replay_clean_case(seed: u64, sequence: &generator::ReplaySequence, cov: &mut ReplayCoverage, rng: &mut generator::Rng) {
    use generator::model::RefLine;
    use generator::{EndMode, Fault, Op};

    let base = generator::ReplayTerms::x3xx();
    let t0 = 2_000 * MS;
    let stream = Stream { origin: t0, ..base.stream };
    let streams = sequence.linked.len();
    let mut lines: Vec<Line> = (0..streams).map(|_| Line::off(stream)).collect();
    let mut models: Vec<RefLine> = (0..streams).map(|_| RefLine::off(stream)).collect();
    let mut starts: BTreeMap<u64, (usize, u64)> = BTreeMap::new();
    let mut seen_start = vec![false; streams];
    for (index, &(at, fault)) in sequence.faults.iter().enumerate() {
        if fault == Fault::Loss {
            let receipt = t0 + base.ticks(at);
            cov.loss_faults += 1;
            for k in 0..streams {
                models[k].end(index as u64, receipt, receipt, false, None);
                lines[k].book(item(receipt, index as u64, receipt, Kind::End { abort: false })).unwrap();
                rx1_check_agreement(&lines[k], &models[k], &format!("seed {seed} loss {index}"), seed, rng, false);
            }
        }
    }
    let mut next_seq = sequence.faults.len() as u64;
    for (round, ops) in &sequence.rounds {
        let receipt = t0 + base.ticks(*round);
        for &(stream_of, op) in ops {
            let k = stream_of as usize;
            if !sequence.linked[k] {
                continue;
            }
            match op {
                Op::StopStart { .. } => unreachable!("only receive Replay sequences draw it"),
                Op::Stop { .. } => {
                    let seq = next_seq;
                    next_seq += 1;
                    if !seen_start[k] {
                        cov.stop_before_first_start += 1;
                    }
                    if models[k].plan().iter().any(|seg| {
                        seg.cut.is_some_and(|c| {
                            let cut_at = generator::model::instant(seg.origin, seg.config.ratio, c);
                            seg.origin <= receipt && receipt < cut_at
                        })
                    }) {
                        cov.stop_while_recording += 1;
                    }
                    models[k].stop(seq, receipt, receipt, None);
                    lines[k].book(item(receipt, seq, receipt, Kind::Stop)).unwrap();
                    rx1_check_agreement(&lines[k], &models[k], &format!("seed {seed} stop {seq}"), seed, rng, false);
                }
                Op::StartRx { at: offset, samples } => {
                    let Some(samples) = samples else { continue };
                    if samples < 2 || samples % 2 != 0 {
                        continue;
                    }
                    let last_end = replay_planned_last_end(&lines, &starts, &base, k);
                    let ready = rx_ready(receipt, last_end, base.w_r);
                    let at = offset.map(|ns| receipt + base.ticks(ns));
                    let seq = next_seq;
                    let e = ezsdr_radio::timeline::command_instant(Some(&lines[k]), at, receipt);
                    let outcome = models[k].start(seq, ready, receipt, at, Some(samples));
                    assert_eq!(outcome.e, e, "seed {seed}: start {seq} effective instant");
                    if outcome.booked {
                        lines[k].book(Item { e, seq, ready, delivered: None, refused: false, kind: Kind::Start { bound: Some(samples) } }).unwrap();
                        starts.insert(seq, (k, samples as u64));
                        seen_start[k] = true;
                        next_seq += 1;
                        if let Some(new) = lines[k].plan.iter().find(|seg| seg.by == Some(seq)) {
                            let cut_before = lines[k].plan.iter().filter(|seg| seg.by != Some(seq)).any(|seg| seg.cut.and_then(|c| seg.instant(c).ok()).is_some_and(|cut_at| cut_at <= new.origin));
                            if cut_before {
                                cov.second_start_after_cut += 1;
                            }
                        }
                        rx1_check_agreement(&lines[k], &models[k], &format!("seed {seed} start {seq}"), seed, rng, false);
                    }
                }
                Op::Set { .. } => unreachable!("replay draws only start_rx and Stop"),
            }
        }
    }
    let natural: Vec<Vec<generator::model::RefSegment>> = models.iter().map(|m| m.plan()).collect();
    let end_at = t0 + base.ticks(sequence.end.0);
    let abort = sequence.end.1 == EndMode::Abort;
    if natural.iter().flatten().any(|seg| {
        seg.cut.is_some_and(|c| {
            let cut_at = generator::model::instant(seg.origin, seg.config.ratio, c);
            seg.origin <= end_at && end_at < cut_at
        })
    }) {
        cov.end_cutting_running += 1;
    }
    for k in 0..streams {
        let seq = next_seq;
        next_seq += 1;
        models[k].end(seq, end_at, end_at, abort, None);
        lines[k].book(item(end_at, seq, end_at, Kind::End { abort })).unwrap();
        rx1_check_agreement(&lines[k], &models[k], &format!("seed {seed} end {seq}"), seed, rng, false);
    }
    for line in &lines {
        replay_check_prune(line, cov);
    }
    // Coverage of the generator's placement against the clean model's natural segments.
    let ratio = stream.config.ratio;
    let align = base.readout.record_align_samples.max(1);
    let mut segs: Vec<ReplayCoverSegment> = Vec::new();
    for (k, plan) in natural.iter().enumerate() {
        for seg in plan {
            let Some(by) = seg.by else { continue };
            let Some(&(owner, samples)) = starts.get(&by) else { continue };
            assert_eq!(owner, k, "seed {seed}: segment by {by} belongs to stream {owner}, not {k}");
            let Some(c) = seg.cut else { continue };
            if c <= 0 {
                continue;
            }
            let cut_at = generator::model::instant(seg.origin, seg.config.ratio, c);
            if seg.ended_by_bound {
                cov.bound_cuts += 1;
            } else {
                cov.stop_cuts += 1;
            }
            segs.push(ReplayCoverSegment { stream: k, order: by, origin: seg.origin, cut: c, samples, cut_at, recorded_to: None });
        }
    }
    for seg in &segs {
        let seconds: usize = sequence
            .faults
            .iter()
            .filter(|&&(at, fault)| {
                fault == Fault::Overrun && {
                    let t = t0 + base.ticks(at);
                    seg.origin <= t && t < seg.cut_at
                }
            })
            .count();
        if seconds >= 2 {
            cov.second_overrun += 1;
        }
    }
    let mut stream_hit = vec![false; streams];
    for &(at, fault) in &sequence.faults {
        if fault != Fault::Overrun {
            continue;
        }
        let t = t0 + base.ticks(at);
        let mut target = None;
        for k in 0..streams {
            if let Some(index) = segs.iter().position(|seg| seg.stream == k && seg.origin <= t && t < seg.cut_at) {
                if segs[index].recorded_to.is_none() {
                    target = Some(index);
                    break;
                }
            }
        }
        if let Some(index) = target {
            let k_f = generator::model::sample_at_or_after(segs[index].origin, ratio, t).max(0) as u64;
            cov.overruns += 1;
            if k_f == 0 {
                cov.kf_zero += 1;
            } else if k_f + 1 == segs[index].samples {
                cov.kf_last += 1;
            } else if k_f < segs[index].samples.saturating_sub(1) {
                cov.mid_overrun += 1;
            }
            if (0..segs[index].stream).any(|i| segs.iter().any(|lower| lower.stream == i && lower.origin <= t && t < lower.cut_at && lower.recorded_to.is_some())) {
                cov.stopped_then_recording += 1;
            }
            segs[index].recorded_to = Some(k_f);
            stream_hit[segs[index].stream] = true;
        }
    }
    if streams == 2 && stream_hit[0] && stream_hit[1] {
        cov.two_streams_hit += 1;
    }
    let mut readouts = Vec::new();
    for seg in &mut segs {
        let delivered = if let Some(k_f) = seg.recorded_to { (seg.cut as u64).min(guaranteed_end(0, overrun_words(0, k_f, align), seg.samples, true, align)) } else { seg.cut as u64 };
        if delivered == 0 {
            cov.empty_readouts += 1;
        }
        let bytes = delivered.saturating_mul(4);
        let dur = base.ticks(readout_ns(&base.readout, bytes));
        readouts.push(Readout { order: seg.order, ready: seg.cut_at.saturating_add(2 * base.w_r), dur });
    }
    if segs.iter().any(|seg| seg.origin <= end_at && end_at < seg.cut_at) {
        cov.end_during_record += 1;
    }
    let rows = readout_schedule(None, &readouts);
    if rows.iter().any(|&(_, start, end)| start <= end_at && end_at < end) {
        cov.end_during_readout += 1;
    }
}

/// The timeline-agreement stress pass at `rate`: `ready` is drawn above the receipt about 30 % of the time, starts are
/// refused sometimes, and every line is checked and pruned.
fn replay_stress_case(seed: u64, sequence: &generator::ReplaySequence, rate: u64, cov: &mut ReplayCoverage, rng: &mut generator::Rng) {
    use generator::model::RefLine;
    use generator::{EndMode, Fault, Op};

    let base = generator::ReplayTerms::x3xx();
    let t0 = 2_000 * MS;
    let stream = Stream { direction: Direction::Rx, origin: t0, config: config(1, rate), lead: base.stream.lead, call: 0, allowance: 0 };
    let streams = sequence.linked.len();
    let mut lines: Vec<Line> = (0..streams).map(|_| Line::off(stream)).collect();
    let mut models: Vec<RefLine> = (0..streams).map(|_| RefLine::off(stream)).collect();
    let mut seen_start = vec![false; streams];
    for (index, &(at, fault)) in sequence.faults.iter().enumerate() {
        if fault == Fault::Loss {
            let receipt = t0 + base.ticks(at);
            for k in 0..streams {
                models[k].end(index as u64, receipt, receipt, false, None);
                lines[k].book(item(receipt, index as u64, receipt, Kind::End { abort: false })).unwrap();
                rx1_check_agreement(&lines[k], &models[k], &format!("seed {seed} rate {rate} loss {index}"), seed, rng, false);
            }
        }
    }
    let mut next_seq = sequence.faults.len() as u64;
    for (round, ops) in &sequence.rounds {
        let receipt = t0 + base.ticks(*round);
        for &(stream_of, op) in ops {
            let k = stream_of as usize;
            if !sequence.linked[k] {
                continue;
            }
            match op {
                Op::StopStart { .. } => unreachable!("only receive Replay sequences draw it"),
                Op::Stop { .. } => {
                    let seq = next_seq;
                    next_seq += 1;
                    if !seen_start[k] {
                        cov.stop_before_first_start += 1;
                    }
                    if models[k].plan().iter().any(|seg| {
                        seg.cut.is_some_and(|c| {
                            let cut_at = generator::model::instant(seg.origin, seg.config.ratio, c);
                            seg.origin <= receipt && receipt < cut_at
                        })
                    }) {
                        cov.stop_while_recording += 1;
                    }
                    let ready = replay_stress_ready(rng, receipt);
                    models[k].stop(seq, ready, receipt, None);
                    lines[k].book(Item { e: receipt, seq, ready, delivered: None, refused: false, kind: Kind::Stop }).unwrap();
                    rx1_check_agreement(&lines[k], &models[k], &format!("seed {seed} rate {rate} stop {seq}"), seed, rng, false);
                }
                Op::StartRx { at: offset, samples } => {
                    let Some(samples) = samples else { continue };
                    if samples < 2 || samples % 2 != 0 {
                        continue;
                    }
                    let ready = replay_stress_ready(rng, receipt);
                    let at = offset.map(|ns| receipt + base.ticks(ns));
                    let seq = next_seq;
                    let e = ezsdr_radio::timeline::command_instant(Some(&lines[k]), at, receipt);
                    let outcome = models[k].start(seq, ready, receipt, at, Some(samples));
                    assert_eq!(outcome.e, e, "seed {seed} rate {rate}: start {seq} effective instant");
                    if outcome.booked {
                        lines[k].book(Item { e, seq, ready, delivered: None, refused: false, kind: Kind::Start { bound: Some(samples) } }).unwrap();
                        seen_start[k] = true;
                        next_seq += 1;
                        if let Some(new) = lines[k].plan.iter().find(|seg| seg.by == Some(seq)) {
                            let cut_before = lines[k].plan.iter().filter(|seg| seg.by != Some(seq)).any(|seg| seg.cut.and_then(|c| seg.instant(c).ok()).is_some_and(|cut_at| cut_at <= new.origin));
                            if cut_before {
                                cov.second_start_after_cut += 1;
                            }
                        }
                        if rng.below(5) == 0 {
                            assert!(lines[k].refuse(seq).unwrap(), "seed {seed} rate {rate}: line has start {seq} to refuse");
                            assert!(models[k].refuse(seq), "seed {seed} rate {rate}: model has start {seq} to refuse");
                            cov.refusals += 1;
                        }
                        rx1_check_agreement(&lines[k], &models[k], &format!("seed {seed} rate {rate} start {seq}"), seed, rng, false);
                    }
                }
                Op::Set { .. } => unreachable!("replay draws only start_rx and Stop"),
            }
        }
    }
    let natural: Vec<Vec<generator::model::RefSegment>> = models.iter().map(|m| m.plan()).collect();
    let end_at = t0 + base.ticks(sequence.end.0);
    let abort = sequence.end.1 == EndMode::Abort;
    if natural.iter().flatten().any(|seg| {
        seg.cut.is_some_and(|c| {
            let cut_at = generator::model::instant(seg.origin, seg.config.ratio, c);
            seg.origin <= end_at && end_at < cut_at
        })
    }) {
        cov.end_cutting_running += 1;
    }
    for k in 0..streams {
        let seq = next_seq;
        next_seq += 1;
        let ready = replay_stress_ready(rng, end_at);
        models[k].end(seq, ready, end_at, abort, None);
        lines[k].book(Item { e: end_at, seq, ready, delivered: None, refused: false, kind: Kind::End { abort } }).unwrap();
        rx1_check_agreement(&lines[k], &models[k], &format!("seed {seed} rate {rate} end {seq}"), seed, rng, false);
    }
    for line in &lines {
        replay_check_prune(line, cov);
    }
}

#[test]
fn rm_26_the_timeline_against_the_model() {
    let mut cov = ReplayCoverage::default();
    for seed in 0..500u64 {
        let sequence = generator::replay(seed);
        let streams = sequence.linked.len();
        assert!(streams == 1 || streams == 2, "seed {seed}: {streams} streams");
        if streams == 2 {
            cov.two_stream_seeds += 1;
        }
        let mut rng = generator::Rng(seed ^ 0xB0_10);
        replay_clean_case(seed, &sequence, &mut cov, &mut rng);
        for rate in [1_000_000u64, 3_000_000] {
            let mut stress = generator::Rng(seed ^ 0xB0_11 ^ rate);
            replay_stress_case(seed, &sequence, rate, &mut cov, &mut stress);
        }
    }
    eprintln!("RX-2 replay coverage: {cov:?}");
    assert!(cov.stop_before_first_start >= 10, "Stops before an off line's first start: {cov:?}");
    assert!(cov.second_start_after_cut >= 10, "second starts after a cut: {cov:?}");
    assert!(cov.stop_while_recording >= 10, "Stops while recording: {cov:?}");
    assert!(cov.end_cutting_running >= 10, "Ends cutting a running segment: {cov:?}");
    assert!(cov.two_stream_seeds >= 10, "two-stream seeds: {cov:?}");
    assert!(cov.prunes >= 10, "prunes: {cov:?}");
    assert!(cov.refusals >= 10, "refusals: {cov:?}");
    assert!(cov.loss_faults >= 1, "Loss faults: {cov:?}");
    assert!(cov.overruns >= 30, "applied overruns: {cov:?}");
    assert!(cov.kf_zero >= 5, "overruns at k_f = 0: {cov:?}");
    assert!(cov.kf_last >= 3, "overruns at k_f = n - 1: {cov:?}");
    assert!(cov.mid_overrun >= 50, "mid-record overruns: {cov:?}");
    assert!(cov.empty_readouts >= 5, "empty readouts: {cov:?}");
    assert!(cov.end_during_record >= 25, "Ends during a record: {cov:?}");
    assert!(cov.end_during_readout >= 25, "Ends during a readout: {cov:?}");
    assert!(cov.second_overrun >= 5, "second overruns in one segment: {cov:?}");
    assert!(cov.two_streams_hit >= 5, "two streams both hit: {cov:?}");
    assert!(cov.stopped_then_recording >= 5, "faults on a recording stream after a stopped one: {cov:?}");
    assert!(cov.bound_cuts >= 100, "segments cut by their bound: {cov:?}");
    assert!(cov.stop_cuts >= 40, "segments cut by a Stop: {cov:?}");
}

#[test]
fn rm_25_late_start_is_an_origin_past_the_first_lattice_instant_of_the_asked_one() {
    let ratio = Rational::new(1_000, 3).unwrap();
    let late = ezsdr_radio::timeline::late_start;
    assert_eq!(late(Some(1_500), 2_000, ratio), None, "the first lattice instant at or after it");
    assert_eq!(late(Some(2_000), 2_000, ratio), None, "exactly on the lattice");
    assert_eq!(late(Some(2_000), 3_000, ratio), Some(2_000));
    assert_eq!(late(Some(-5_000), 0, ratio), Some(-5_000), "an instant in the past");
    assert_eq!(late(None, 9_000, ratio), None, "an untimed start is never late");
}

/// RM-46: a 1 MS/s line of bounded starts of 10 ms, each untimed, with 1 ms between two segments; `stop_start` is called at the given instants.
#[test]
fn rm_46_one_start_is_ended_alone() {
    let stream = Stream { direction: Direction::Rx, origin: 0, config: config(1, 1_000_000), lead: MS, call: 0, allowance: 0 };
    let start = |line: &mut Line, seq: u64, at: Option<i64>, now: i64, bound: Option<i64>| {
        line.book(item(command_instant(Some(line), at, now), seq, now, Kind::Start { bound })).unwrap();
    };
    let stop = |line: &mut Line, seq: u64, now: i64, start: u64| line.stop_start(start, item(now, seq, now, Kind::Stop)).unwrap();
    let mut queue = Line::off(stream);
    for seq in 1..=3 {
        start(&mut queue, seq, None, 0, Some(10_000));
    }
    assert_eq!(planned(&queue), [(MS, Some(11 * MS)), (12 * MS, Some(22 * MS)), (23 * MS, Some(33 * MS))]);

    // Not begun: nothing of it is left, and the one behind it stays. A second stop changes nothing.
    let mut line = queue.clone();
    assert!(stop(&mut line, 4, 5 * MS, 2));
    assert_eq!(planned(&line), [(MS, Some(11 * MS)), (23 * MS, Some(33 * MS))]);
    let once = line.clone();
    assert!(stop(&mut line, 5, 6 * MS, 2) && line == once);
    // Running: cut at the stop, and the one behind it stays, where a `Stop` would move it up. A second stop, or one after a `Stop`, changes nothing.
    let mut line = queue.clone();
    assert!(stop(&mut line, 4, 15 * MS, 2));
    assert_eq!(planned(&line), [(MS, Some(11 * MS)), (12 * MS, Some(15 * MS)), (23 * MS, Some(33 * MS))]);
    let once = line.clone();
    assert!(stop(&mut line, 5, 16 * MS, 2) && line == once);
    // At its own end it has run to it.
    let mut line = queue.clone();
    assert!(!stop(&mut line, 4, 22 * MS, 2) && line == queue);

    // The last one, not begun: a start at its instant, before it or with none begins 1 ms after that instant; a later one at its own.
    for (at, origin) in [(Some(23 * MS), 24 * MS), (Some(7 * MS), 24 * MS), (None, 24 * MS), (Some(40 * MS), 40 * MS)] {
        let mut line = queue.clone();
        assert!(stop(&mut line, 4, 5 * MS, 3));
        start(&mut line, 5, at, 6 * MS, Some(1_000));
        assert_eq!(planned(&line)[2..], [(origin, Some(origin + MS))], "{at:?}");
    }
    // Behind one the device refused, which a `Stop` then ends: a start is held behind the stopped one's instant still, not the place that `Stop` would move it to.
    let mut line = Line::off(stream);
    for seq in 1..=2 {
        start(&mut line, seq, None, 0, Some(10_000));
    }
    assert!(line.refuse(1).unwrap() && stop(&mut line, 3, 5 * MS, 2));
    line.book(item(6 * MS, 4, 6 * MS, Kind::Stop)).unwrap();
    start(&mut line, 5, None, 6 * MS, Some(1_000));
    assert_eq!(planned(&line), [(13 * MS, Some(14 * MS))]);
    // A start with no bound is the line's last: once it is stopped, before it begins or while it runs, another is taken.
    for (now, left) in [(5 * MS, vec![]), (45 * MS, vec![(40 * MS, Some(45 * MS))])] {
        let mut line = Line::off(stream);
        start(&mut line, 1, Some(40 * MS), 0, None);
        assert!(line.streaming());
        assert!(stop(&mut line, 2, now, 1) && !line.streaming());
        assert_eq!(planned(&line), left);
    }
}

/// RM-46: a plan that cannot be made leaves the line as it was, and the start can still be ended. It takes more than one sample a tick, which no Provider offers, and a receipt of 2^61 ticks or more.
#[test]
fn rm_46_a_planning_error_changes_nothing() {
    let quarter = Config { channels: Channels::first(1), ratio: Rational::new(1, 4).unwrap() };
    let mut line = Line::off(Stream { direction: Direction::Rx, origin: 0, config: quarter, lead: 0, call: 0, allowance: 0 });
    line.book(item(8, 1, 8, Kind::Start { bound: None })).unwrap();
    let was = line.clone();
    let late = 1 << 62;
    assert!(line.stop_start(1, item(late, 2, late, Kind::Stop)).is_err() && line == was);
    assert!(line.stop_start(1, item(18, 3, 18, Kind::Stop)).unwrap());
    assert_eq!((line.plan[0].origin, line.plan[0].cut), (8, Some(40)));
}

/// RM-46 over random lines: after every command the line says what the reference model says (the plan, whether it streams, where its bound ends), pruned or not; and, apart from the model, `stop_start` leaves every other
/// segment as it is, for good: no later `Stop` moves the instant of the one stopped nor of the one behind, and a start booked behind a stopped one begins behind its instant.
#[test]
fn rm_46_random_lines() {
    let (mut before_it, mut running, mut ran_out, mut silent, mut behind, mut rebooked, mut refused, mut moved) = (0, 0, 0, 0, 0, 0, 0, 0);
    for seed in 1..=20_000u64 {
        let mut rng = generator::Rng(seed);
        let mut pick = |n: usize| rng.below(n as u64) as usize;
        let ratio = [Rational::new(200, 1), Rational::new(1, 1), Rational::new(3, 2), Rational::new(1016, 1)][pick(4)].unwrap();
        let lead = [0, 2 * MS][pick(2)];
        let (call, allowance) = [(0, 0), (2_000, 600_000)][pick(2)];
        let stream = Stream { direction: Direction::Rx, origin: 0, config: Config { channels: Channels::first(1), ratio }, lead, call, allowance };
        let (mut line, mut model) = if pick(2) == 0 { (Line::new(stream), generator::model::RefLine::new(stream)) } else { (Line::off(stream), generator::model::RefLine::off(stream)) };
        let (mut now, mut seq) = (0, 0);
        // The starts booked, the segments the prunes have handed back, and the instant of the last prune.
        let (mut starts, mut gone, mut pruned): (Vec<u64>, Vec<Segment>, i64) = (Vec::new(), Vec::new(), i64::MIN);
        // The instants of the starts stopped before they began, and the origins fixed behind them.
        let (mut held, mut kept): (Vec<i64>, Vec<(u64, i64)>) = (Vec::new(), Vec::new());
        for _ in 0..pick(25) + 3 {
            now += [0, 1, 1_000, 400_000, 2_500_000, 6_000_000][pick(6)];
            seq += 1;
            let was = line.plan.clone();
            match pick(10) {
                0..=4 if !line.streaming() => {
                    let at = [None, held.last().copied(), Some(now + pick(12_000_000) as i64)][pick(3)];
                    let bound = (pick(8) != 0).then(|| 1 + pick(20_000) as i64);
                    line.book(item(command_instant(Some(&line), at, now), seq, now, Kind::Start { bound })).unwrap();
                    assert!(model.start(seq, now, now, at, bound).booked, "seed {seed}");
                    let origin = line.plan.last().filter(|segment| segment.by == Some(seq)).unwrap().origin;
                    assert!(held.iter().all(|last| origin >= last + lead), "seed {seed}: a start behind a stopped one begins the lead behind its instant");
                    rebooked += i32::from(!held.is_empty());
                    starts.push(seq);
                }
                5 => {
                    line.book(item(now, seq, now, Kind::Stop)).unwrap();
                    model.stop(seq, now, now, None);
                    moved += i32::from(line.plan.iter().any(|segment| was.iter().any(|old| old.by == segment.by && old.origin > segment.origin)));
                    assert!(kept.iter().all(|(by, origin)| line.plan.iter().all(|segment| segment.by != Some(*by) || segment.origin == *origin)), "seed {seed}: no `Stop` moves the one behind");
                }
                6..=8 if !starts.is_empty() => {
                    let target = starts[pick(starts.len())];
                    // By the model's own prefix: the line's is under test.
                    let handed = model.handed(pruned).iter().any(|segment| segment.by == Some(target));
                    let ended = line.stop_start(target, item(now, seq, now, Kind::Stop)).unwrap();
                    let at = was.iter().position(|segment| segment.by == Some(target));
                    // A pruned line no longer knows how a segment it handed back ended: its Provider does.
                    assert_eq!(ended, model.stop_start(target, seq, now) || handed, "seed {seed}: whether anything was left to end");
                    let others = |plan: &[Segment]| plan.iter().filter(|segment| segment.by != Some(target)).copied().collect::<Vec<_>>();
                    assert_eq!(others(&line.plan), others(&was), "seed {seed}: every other segment stays");
                    let left = line.plan.iter().find(|segment| segment.by == Some(target));
                    if let Some((at, old)) = at.map(|at| (at, was[at])).filter(|(_, old)| left != Some(old)) {
                        *(if left.is_some() { &mut running } else { &mut before_it }) += 1;
                        behind += i32::from(at + 1 < was.len());
                        held.extend(left.is_none().then_some(old.origin));
                        kept.extend(was.get(at + 1).and_then(|next| Some((next.by?, next.origin))));
                    } else {
                        *(if ended { &mut silent } else { &mut ran_out }) += 1;
                    }
                }
                9 if pick(3) == 0 => {
                    // The device refuses the next segment to begin, as its owner would.
                    let next = line.plan.iter().find(|s| s.origin > now).and_then(|s| s.by).filter(|by| line.items.iter().any(|item| item.seq == *by));
                    if let Some(by) = next {
                        assert!(line.refuse(by).unwrap() && model.refuse(by), "seed {seed}");
                        refused += 1;
                    }
                }
                _ => {
                    gone.extend(line.prune(now));
                    pruned = now;
                    let handed: Vec<Segment> = model.handed(now).iter().map(|segment| segment.segment()).collect();
                    assert_eq!(gone, handed, "seed {seed}: what the prunes hand back");
                }
            }
            let expected: Vec<Segment> = model.plan().iter().map(|segment| segment.segment()).collect();
            assert_eq!([&gone[..], &line.plan].concat(), expected, "seed {seed}: what was handed back and the plan");
            assert_eq!((line.streaming(), line.bound_end()), (model.streaming(), model.bound_end()), "seed {seed}");
        }
    }
    eprintln!(
        "RM-46: stopped before it began {before_it}, while it ran {running}, after its end {ran_out}, again {silent}, with a segment behind {behind}, a start behind a stopped one {rebooked}, refused {refused}, moved by a `Stop` {moved}"
    );
    assert!([before_it, running, ran_out, silent, behind, rebooked, refused, moved].iter().all(|n| *n > 500), "each case is met");
}
