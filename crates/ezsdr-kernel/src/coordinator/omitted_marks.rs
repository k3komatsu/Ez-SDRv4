//! What is kept of the `mark_artifact` events the delivery bound omits, and the marks they leave (RS-30, KC-42).
//! Pure: the caller converts instants to the primary root.

use std::collections::{BTreeMap, BTreeSet};

use crate::event::EventKind;
use crate::id::ClockDomainId;
use crate::manifest::ArtifactMark;
use crate::time::{Rational, TimePoint};

/// The buckets one (kind, clock domain) pair holds at most (RS-30).
const CAP: usize = 65_536;
/// The kinds the policy table does not hold that keep their own name (RS-30).
const UNFORESEEN_KINDS: usize = 64;

/// An instant on the primary root: the floored tick and what the floor left.
pub(super) type At = (i64, Option<Rational>);
/// An artifact's span `[start, end)` on the primary root; `None` takes every mark (KC-42).
pub(super) type Span = Option<(i64, i64)>;
/// Convertible instants first, by converted instant, then by domain and tick.
type Order = (bool, Option<At>, ClockDomainId, i64);

/// KC-42's one test: whether a mark at `time`, `at` on the primary root (`None`: not convertible), applies to an artifact of `span`.
/// `closing` is a partial artifact's own exclusive end, the first sample it wanted and did not get, which it takes too: compared as an instant of its own clock, so no neighbour is taken with it.
pub(super) fn applies(span: Span, closing: Option<TimePoint>, time: TimePoint, at: Option<At>) -> bool {
    closing == Some(time)
        || match (span, at) {
            (Some((start, end)), Some((tick, _))) => start <= tick && tick < end,
            _ => true,
        }
}

/// The first and last tick seen in a bucket, and how many instants fell in it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Bucket {
    first: i64,
    last: i64,
    count: u64,
}

/// `ticks >> shift` in offset binary, so that order is kept and at `shift` 64 every tick has key 0.
fn key(tick: i64, shift: u32) -> u64 {
    ((tick as u64) ^ (1 << 63)).checked_shr(shift).unwrap_or(0)
}

#[derive(Default, PartialEq, Eq, Debug)]
struct Buckets {
    shift: u32,
    map: BTreeMap<u64, Bucket>,
}

impl Buckets {
    fn add(&mut self, b: Bucket) {
        let held = self.map.entry(key(b.first, self.shift)).or_insert(Bucket { count: 0, ..b });
        *held = Bucket { first: held.first.min(b.first), last: held.last.max(b.last), count: held.count + b.count };
    }

    fn insert(&mut self, tick: i64, cap: usize) {
        self.add(Bucket { first: tick, last: tick, count: 1 });
        if self.map.len() <= cap {
            return;
        }
        let (Some(first), Some(last)) = (self.map.values().next().map(|b| b.first), self.map.values().next_back().map(|b| b.last)) else { return };
        // At most half the cap afterwards (at least one bucket), so a rebuild is rare.
        let most = (cap / 2).max(1) as u64;
        let mut shift = self.shift + 1;
        while shift < 64 && key(last, shift) - key(first, shift) >= most {
            shift += 1;
        }
        self.shift = shift;
        for b in std::mem::take(&mut self.map).into_values() {
            self.add(b);
        }
    }
}

/// One end of a bucket, converted to the primary root.
#[derive(Clone, Copy)]
struct End {
    order: Order,
    at: Option<At>,
    time: TimePoint,
}

struct Converted {
    first: End,
    last: End,
    count: u64,
}

/// One pair's clock and its buckets: the convertible ones in order, and the others.
type Split = (ClockDomainId, Vec<Converted>, Vec<Converted>);

/// The omitted `mark_artifact` instants of one Run.
pub(super) struct OmittedMarks {
    cap: usize,
    pairs: BTreeMap<(EventKind, ClockDomainId), Buckets>,
    unforeseen: BTreeSet<EventKind>,
}

impl Default for OmittedMarks {
    fn default() -> OmittedMarks {
        OmittedMarks::new(CAP)
    }
}

impl OmittedMarks {
    pub(super) fn new(cap: usize) -> OmittedMarks {
        OmittedMarks { cap, pairs: BTreeMap::new(), unforeseen: BTreeSet::new() }
    }

    /// One omitted event whose reaction is `mark_artifact`; `foreseen` says the policy table holds its kind.
    pub(super) fn insert(&mut self, kind: &EventKind, foreseen: bool, time: TimePoint) {
        let mut kind = kind.clone();
        if !foreseen && kind.as_str() != EventKind::UNFORESEEN && !self.unforeseen.contains(&kind) {
            if self.unforeseen.len() < UNFORESEEN_KINDS {
                self.unforeseen.insert(kind.clone());
            } else {
                kind = EventKind::unforeseen();
            }
        }
        let Ok(tick) = time.ticks_in(time.domain()) else { return }; // own domain: each domain has its own buckets
        self.pairs.entry((kind, time.domain())).or_default().insert(tick, self.cap);
    }

    /// Adds to each artifact, after the delivered marks, what the omitted events of each kind leave on it (RS-30).
    pub(super) fn mark<'a>(&self, convert: impl Fn(TimePoint) -> Option<At>, artifacts: impl Iterator<Item = ((Span, Option<TimePoint>), &'a mut Vec<ArtifactMark>)>) {
        let end = |domain: ClockDomainId, tick: i64| {
            let time = TimePoint::new(domain, tick);
            let at = convert(time);
            End { order: (at.is_none(), at, domain, tick), at, time }
        };
        // Per kind and pair: the buckets in order, and apart those with an end that cannot be converted.
        let mut kinds: BTreeMap<&EventKind, Vec<Split>> = BTreeMap::new();
        for ((kind, domain), buckets) in &self.pairs {
            let converted = buckets.map.values().map(|b| {
                let first = end(*domain, b.first);
                // One instant is converted once: a clock registered in between would answer twice.
                let last = if b.first == b.last { first } else { end(*domain, b.last) };
                Converted { first, last, count: b.count }
            });
            let (ordered, apart): (Vec<Converted>, Vec<Converted>) = converted.partition(|b| b.first.at.is_some() && b.last.at.is_some());
            // The buckets with neither end convertible apply to every artifact: one entry holds them all.
            let (never, mut mixed): (Vec<Converted>, Vec<Converted>) = apart.into_iter().partition(|b| b.first.at.is_none() && b.last.at.is_none());
            mixed.extend(never.into_iter().reduce(|held, b| Converted { count: held.count + b.count, last: b.last, ..held }));
            kinds.entry(kind).or_default().push((*domain, ordered, mixed));
        }
        // An artifact without a span takes every mark: found once, not per artifact.
        let whole: Vec<(u64, Option<TimePoint>)> = kinds.values().map(|pairs| left_on(None, None, pairs)).collect();
        for ((span, closing), marks) in artifacts {
            for ((kind, pairs), whole) in kinds.iter().zip(&whole) {
                let (sum, named) = if span.is_none() { *whole } else { left_on(span, closing, pairs) };
                if sum == 0 {
                    continue;
                }
                let mut listed = 0;
                if !marks.iter().any(|mark| mark.kind == **kind) {
                    if let Some(time) = named {
                        marks.push(ArtifactMark { kind: (*kind).clone(), time, more: false });
                        listed = 1;
                    }
                }
                if sum > listed {
                    if let Some(mark) = marks.iter_mut().rev().find(|mark| mark.kind == **kind) {
                        mark.more = true;
                    }
                }
            }
        }
    }
}

/// How many omitted events of one kind certainly fell in `span`, and the instant to name: the earliest bucket end inside, or else the start of the latest bucket around it.
fn left_on(span: Span, closing: Option<TimePoint>, pairs: &[Split]) -> (u64, Option<TimePoint>) {
    let mut sum = 0;
    let mut earliest: Option<&End> = None;
    let mut before: Option<&End> = None;
    for (_, ordered, apart) in pairs {
        let overlapping = match span {
            None => &ordered[..],
            Some((start, end)) => {
                let from = ordered.partition_point(|b| b.last.at.is_some_and(|at| at.0 < start));
                let to = ordered.partition_point(|b| b.first.at.is_some_and(|at| at.0 < end));
                // The bucket that begins at the closing instant itself is the next one.
                let to = to + usize::from(ordered.get(to).is_some_and(|b| closing == Some(b.first.time)));
                ordered.get(from..to).unwrap_or(&[])
            }
        };
        for b in overlapping.iter().chain(apart) {
            let (first, last) = (applies(span, closing, b.first.time, b.first.at), applies(span, closing, b.last.time, b.last.at));
            for e in [(first, &b.first), (last, &b.last)].into_iter().filter_map(|(applies, e)| applies.then_some(e)) {
                if earliest.is_none_or(|held| e.order < held.order) {
                    earliest = Some(e);
                }
            }
            sum += match (first, last) {
                (true, true) => b.count,
                (true, false) | (false, true) => b.count - 1,
                (false, false) => match (span, b.first.at, b.last.at) {
                    // The bucket spans the whole artifact: none of the inner ones is certain.
                    (Some((start, end)), Some(first), Some(last)) if start < end && first.0 < start && end <= last.0 && b.count > 2 => {
                        if before.is_none_or(|held| b.first.order > held.order) {
                            before = Some(&b.first);
                        }
                        b.count - 2
                    }
                    _ => 0,
                },
            };
        }
    }
    (sum, earliest.or(before).map(|end| end.time))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pure module never looks a domain up.
    fn domain(n: u64) -> ClockDomainId {
        ClockDomainId::local(100 + n as u32)
    }

    fn kind(name: &str) -> EventKind {
        EventKind::parse(name).expect("a kind")
    }

    fn store(cap: usize, times: &[TimePoint]) -> OmittedMarks {
        let mut store = OmittedMarks::new(cap);
        for time in times {
            store.insert(&kind("test.a"), true, *time);
        }
        store
    }

    /// Domain 0: primary ticks. Domain 1: thirds of one. Domain 2: unconvertible. Domain 3: unconvertible past 20.
    fn convert(time: TimePoint) -> Option<At> {
        let tick = time.ticks_in(time.domain()).expect("its own domain"); // own domain: the fake conversion is chosen by it
        match time.domain() {
            d if d == domain(0) => Some((tick, None)),
            d if d == domain(1) => Some((tick.div_euclid(3), (tick.rem_euclid(3) != 0).then(|| Rational::new(tick.rem_euclid(3) as u64, 3).expect("a remainder")))),
            d if d == domain(3) && tick <= 20 => Some((tick, None)),
            d if d == domain(2) || d == domain(3) => None,
            _ => Some((tick, None)),
        }
    }

    fn marked(store: &OmittedMarks, span: Span, delivered: &[ArtifactMark]) -> Vec<ArtifactMark> {
        let mut marks = delivered.to_vec();
        store.mark(convert, std::iter::once(((span, None), &mut marks)));
        marks
    }

    /// The reference: every instant kept.
    fn reference(times: &[TimePoint], span: Span) -> Option<(TimePoint, bool)> {
        let mut inside: Vec<TimePoint> = times.iter().copied().filter(|time| applies(span, None, *time, convert(*time))).collect();
        inside.sort_by_key(|time| (convert(*time).is_none(), convert(*time), time.domain(), time.ticks_in(time.domain()).unwrap())); // own domain: the order is by domain, then tick
        inside.first().map(|first| (*first, inside.len() > 1))
    }

    fn seen(marks: &[ArtifactMark]) -> Option<(TimePoint, bool)> {
        assert!(marks.len() <= 1, "{marks:?}");
        marks.first().map(|mark| (mark.time, mark.more))
    }

    /// A small deterministic generator.
    fn next(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    fn history(state: &mut u64, domains: u64, len: u64) -> Vec<TimePoint> {
        (0..len).map(|_| TimePoint::new(domain(next(state) % domains), (next(state) % 40) as i64 - 8)).collect()
    }

    fn spans() -> impl Iterator<Item = Span> {
        std::iter::once(None).chain((-10..14).flat_map(|start| (start..start + 14).map(move |end| Some((start, end)))))
    }

    #[test]
    fn rs_30_below_the_cap_the_marks_equal_the_reference() {
        let mut state = 7;
        for case in 0..200 {
            let times = history(&mut state, 4, case % 12);
            let store = store(64, &times);
            for span in spans() {
                assert_eq!(seen(&marked(&store, span, &[])), reference(&times, span), "{times:?} {span:?}");
                // With a delivered mark of the kind: no new one, `more` exactly when one is left out.
                let delivered = ArtifactMark { kind: kind("test.a"), time: TimePoint::new(domain(0), 99), more: false };
                let marks = marked(&store, span, std::slice::from_ref(&delivered));
                assert_eq!(marks, [ArtifactMark { more: reference(&times, span).is_some(), ..delivered }], "{times:?} {span:?}");
            }
        }
    }

    #[test]
    fn rs_30_above_the_cap_nothing_is_lost_and_an_excess_needs_a_wide_bucket() {
        let mut state = 11;
        for case in 0..600 {
            let cap = 1 + (case % 4) as usize;
            let times = history(&mut state, 4, 3 + case % 14);
            let store = store(cap, &times);
            for span in spans() {
                let (got, want) = (seen(&marked(&store, span, &[])), reference(&times, span));
                let wide = store.pairs.iter().any(|((_, d), buckets)| {
                    buckets.map.values().any(|b| {
                        let ends = [b.first, b.last].map(|tick| convert(TimePoint::new(*d, tick)));
                        let edge_inside = |(s, e): (i64, i64)| s < e && ends.iter().all(Option::is_some) && [s, e].iter().any(|edge| ends[0].unwrap().0 < *edge && *edge <= ends[1].unwrap().0);
                        b.count >= 3 && (ends[0].is_some() != ends[1].is_some() || span.is_some_and(edge_inside))
                    })
                });
                let delivered = ArtifactMark { kind: kind("test.a"), time: TimePoint::new(domain(0), 99), more: false };
                let listed = marked(&store, span, std::slice::from_ref(&delivered));
                assert_eq!(listed, [ArtifactMark { more: got.is_some(), ..delivered }], "{times:?} cap {cap} {span:?}");
                if !wide {
                    assert_eq!(got, want, "exact without a wide bucket: {times:?} cap {cap} {span:?}");
                }
                if let Some((time, more)) = got {
                    assert!(times.contains(&time), "a real event: {time:?} of {times:?}");
                    // An end inside the artifact is named before one around it.
                    let end_inside = store
                        .pairs
                        .iter()
                        .any(|((_, d), buckets)| buckets.map.values().any(|b| [b.first, b.last].iter().any(|tick| applies(span, None, TimePoint::new(*d, *tick), convert(TimePoint::new(*d, *tick))))));
                    assert!(!end_inside || applies(span, None, time, convert(time)), "named {time:?} outside: {times:?} cap {cap} {span:?}");
                    assert!(want.is_some() || wide, "a mark beyond the reference: {times:?} cap {cap} {span:?}");
                    assert!(!more || want.is_some_and(|w| w.1) || wide, "a `more` beyond the reference: {times:?} cap {cap} {span:?}");
                }
                if let Some((_, more)) = want {
                    assert!(got.is_some_and(|g| g.1 || !more), "lost: {times:?} cap {cap} {span:?} got {got:?}");
                }
            }
        }
    }

    #[test]
    fn rs_30_two_histories_past_a_cap_of_two() {
        let at = |tick| TimePoint::new(domain(0), tick);
        let captures = [(3, 4), (4, 10), (7, 11), (1, 6)];
        let got = |history: [i64; 4]| {
            let store = store(2, &history.map(at));
            captures.map(|span| seen(&marked(&store, Some(span), &[])).map(|(time, more)| (time.ticks_in(domain(0)).unwrap(), more)))
        };
        assert_eq!(got([0, 3, 6, 10]), [Some((0, false)), Some((6, true)), Some((10, false)), Some((0, false))]);
        assert_eq!(got([0, 4, 8, 10]), [Some((0, true)), Some((0, true)), Some((10, true)), Some((0, true))]);
    }

    #[test]
    fn rs_30_a_bucket_with_one_end_in_counts_one_less_and_of_two_straddling_ones_the_latest_is_named() {
        let at = |d, tick| TimePoint::new(domain(d), tick);
        // {0, 6}, two instants, one of them inside: one mark, nothing more.
        assert_eq!(seen(&marked(&store(1, &[at(0, 0), at(0, 6)]), Some((4, 10)), &[])), Some((at(0, 6), false)));
        // Two clocks, each a bucket of three around the capture: the mark names the later start.
        let two = store(2, &[at(0, 0), at(0, 3), at(0, 6), at(4, 1), at(4, 3), at(4, 7)]);
        assert_eq!(seen(&marked(&two, Some((2, 5)), &[])), Some((at(4, 1), true)));
    }

    #[test]
    fn rs_30_instants_that_convert_to_one_tick_and_a_repeated_one() {
        // Thirds 4 and 5 both floor to primary tick 1; 4 has the smaller remainder.
        let two = [TimePoint::new(domain(1), 5), TimePoint::new(domain(1), 4)];
        let repeated = [TimePoint::new(domain(0), 3); 3];
        for cap in [8, 1] {
            assert_eq!(seen(&marked(&store(cap, &two), Some((1, 2)), &[])), Some((two[1], true)), "cap {cap}");
            assert_eq!(seen(&marked(&store(cap, &repeated), Some((3, 4)), &[])), Some((repeated[0], true)), "cap {cap}");
            assert_eq!(seen(&marked(&store(cap, &repeated), Some((4, 9)), &[])), None, "cap {cap}");
        }
    }

    #[test]
    fn rs_30_an_instant_on_start_is_in_and_one_on_end_out_and_an_empty_span_takes_none() {
        let store = store(8, &[TimePoint::new(domain(0), 5)]);
        let has = |span| !marked(&store, Some(span), &[]).is_empty();
        assert_eq!([has((5, 6)), has((4, 5)), has((5, 5))], [true, false, false]);
        let wide = self::store(1, &[0, 5, 10].map(|t| TimePoint::new(domain(0), t)));
        assert_eq!(marked(&wide, Some((5, 5)), &[]), [], "an empty span inside a bucket");
    }

    #[test]
    fn rs_30_the_order_of_arrival_does_not_matter_and_the_ends_of_i64_fit() {
        let ticks = [i64::MIN, -2, -1, 0, 1, i64::MAX];
        for cap in [1, 2, 4] {
            let mut sorted = Buckets::default();
            ticks.iter().for_each(|t| sorted.insert(*t, cap));
            assert!(sorted.map.len() <= cap, "cap {cap}: {sorted:?}");
            assert_eq!(sorted.map.values().map(|b| b.count).sum::<u64>(), 6);
            for turn in 1..6 {
                let mut turned = Buckets::default();
                let mut order = ticks;
                order.rotate_left(turn);
                order.iter().rev().for_each(|t| turned.insert(*t, cap));
                if turned.shift == sorted.shift {
                    assert_eq!(turned, sorted, "cap {cap} turn {turn}");
                }
            }
        }
        // A cap of two keeps two buckets across 0: the halves of the range.
        let mut halves = Buckets::default();
        [i64::MIN, -2, -1, 0].iter().for_each(|t| halves.insert(*t, 2));
        assert_eq!((halves.shift, halves.map.len()), (63, 2));
    }

    #[test]
    fn rs_30_a_rebuild_leaves_at_most_half_the_cap() {
        let mut buckets = Buckets::default();
        (0..9).for_each(|t| buckets.insert(t, 8));
        assert_eq!((buckets.shift, buckets.map.len()), (2, 3), "{buckets:?}");
    }

    #[test]
    fn rs_30_past_sixty_four_unforeseen_kinds_the_rest_share_one_name() {
        let mut store = OmittedMarks::new(8);
        let at = TimePoint::new(domain(0), 1);
        // The shared name itself, which a hot-path kind nobody registered arrives under, takes no place either.
        store.insert(&EventKind::unforeseen(), false, at);
        for i in 0..66 {
            store.insert(&kind(&format!("vendor.k{i}")), false, at);
        }
        // A kind that already has its name keeps it; a foreseen kind takes no place.
        store.insert(&kind("vendor.k0"), false, at);
        store.insert(&kind("test.a"), true, at);
        let marks = marked(&store, None, &[]);
        let more: Vec<&str> = marks.iter().filter(|mark| mark.more).map(|mark| mark.kind.as_str()).collect();
        assert_eq!(marks.len(), 66, "64 own names, the shared one and the foreseen one");
        assert_eq!(more, [EventKind::UNFORESEEN, "vendor.k0"]);
    }

    #[test]
    fn kc_42_a_partial_artifact_takes_its_own_clock_s_instant_at_its_end() {
        // Domain 0 is primary ticks: a span [0, 5) of a partial artifact of clock 0 takes its own 5, not another clock's 5 and not its own 6.
        let at = |clock, tick| TimePoint::new(domain(clock), tick);
        let left = |cap, span, closing, times: &[TimePoint]| {
            let mut marks = Vec::new();
            store(cap, times).mark(convert, std::iter::once(((Some(span), closing), &mut marks)));
            seen(&marks)
        };
        let got = |closing: Option<u64>, clock: u64, tick: i64| left(8, (0, 5), closing.map(|clock| at(clock, 5)), &[at(clock, tick)]).is_some();
        assert_eq!([got(Some(0), 0, 5), got(None, 0, 5), got(Some(0), 4, 5), got(Some(0), 0, 6), got(Some(0), 4, 4)], [true, false, false, false, true]);
        assert!(!applies(Some((0, 5)), Some(at(0, 5)), at(4, 5), Some((5, None))), "the same tick of another clock, a delivered mark");
        // The end of the range has a next bucket too, and on a clock finer than the primary root only the instant itself is taken: thirds 4 and 5 share primary tick 1 with 3.
        assert_eq!(left(8, (0, i64::MAX), Some(at(0, i64::MAX)), &[at(0, i64::MAX)]), Some((at(0, i64::MAX), false)));
        assert_eq!(left(8, (0, 1), Some(at(1, 3)), &[at(1, 3), at(1, 4), at(1, 5)]), Some((at(1, 3), false)));
        // In a bucket with later ones it is not lost.
        assert_eq!(left(1, (0, 5), Some(at(0, 5)), &[at(0, 5), at(0, 6), at(0, 7)]), Some((at(0, 5), true)));
    }

    #[test]
    fn rs_30_more_is_on_the_last_entry_of_the_kind_and_the_json_omits_it_when_false() {
        let store = store(8, &[TimePoint::new(domain(0), 1)]);
        let delivered = |tick| ArtifactMark { kind: kind("test.a"), time: TimePoint::new(domain(0), tick), more: false };
        let other = ArtifactMark { kind: kind("test.b"), ..delivered(0) };
        let marks = marked(&store, None, &[delivered(9), delivered(2), other]);
        assert_eq!(marks.iter().map(|mark| mark.more).collect::<Vec<_>>(), [false, true, false]);
        assert!(serde_json::to_value(&marks[0]).unwrap().get("more").is_none());
        assert_eq!(serde_json::to_value(&marks[1]).unwrap()["more"], true);
    }
}
