//! Unit tests of the booking record's cost and of its debug assertions (#146 B1): visits, never the clock. A bare `Record`, so the Providers' wiring is not in the way.

use super::visits::{self, Visits};
use super::*;

const ON_TIME: fn(i64) -> i64 = |_| i64::MAX;
const UNHANDED: i64 = i64::MIN;
const FITS: fn(i64, Option<i64>) -> Result<(), i128> = |_, _| Ok(());

fn armed(gap: i64) -> Record {
    let mut record = Record::unarmed();
    record.arm(gap);
    record
}

fn input(record: &mut Record, start: i64, len: i64) -> Result<(), Overlap> {
    record.accept(start, Some(len), 0, ON_TIME, UNHANDED, Receipt::input())
}

/// One chain of `pieces` 40-sample pieces from `base`.
fn chain(record: &mut Record, base: i64, pieces: i64) {
    for i in 0..pieces {
        input(record, base + 40 * i, 40).unwrap();
    }
}

fn delta(before: Visits, after: Visits) -> Visits {
    Visits {
        nodes: after.nodes - before.nodes,
        steps: after.steps - before.steps,
        overlap: after.overlap - before.overlap,
        points: after.points - before.points,
        own: after.own - before.own,
        folds: after.folds - before.folds,
        moves: after.moves - before.moves,
        reseq: after.reseq - before.reseq,
        seeks: after.seeks - before.seeks,
        skips: after.skips - before.skips,
        skips_capped: after.skips_capped - before.skips_capped,
        skips_refused: after.skips_refused - before.skips_refused,
    }
}

/// B1.5: `end_finite` at every second piece end of a long chain moves each point once; the long rest is never copied.
#[test]
fn end_finite_cascade_moves_each_point_once() {
    let mut totals = Vec::new();
    for pieces in [2_000, 20_000] {
        let mut record = armed(15);
        chain(&mut record, 0, pieces);
        visits::reset();
        let (mut total_points, mut max_points, mut max_folds) = (0, 0, 0);
        for k in 1..=1_000 {
            let before = visits::visits();
            record.end_finite(80 * k);
            let d = delta(before, visits::visits());
            assert!(d.points <= 4 + d.moves, "P = {pieces}, call {k}: {d:?}");
            assert!(d.folds <= 2, "P = {pieces}, call {k}: {d:?}");
            (total_points, max_points, max_folds) = (total_points + d.points, max_points.max(d.points), max_folds.max(d.folds));
        }
        let all = visits::visits();
        assert!(all.moves <= 1_000, "P = {pieces}: {all:?}");
        eprintln!("B1.5 P = {pieces}: {all:?}, largest call: points {max_points}, folds {max_folds}");
        totals.push(total_points);
    }
    assert!(totals[1] <= 2 * totals[0], "points across P: {totals:?}");
}

/// B1.5 (late split; Astra code-review M1, accepted as named in design 3.7): abandons at rising ends, the last one late in a P-piece chain, move each point to the front part at most once over the chain's life, whatever one call costs.
#[test]
fn a_late_abandon_moves_each_point_once_over_the_chain_s_life() {
    for pieces in [2_000i64, 20_000] {
        let mut record = armed(15);
        chain(&mut record, 0, pieces);
        visits::reset();
        let mut largest = 0;
        for e in [80, 160, 40 * 1_000, 40 * (pieces - 1)] {
            let before = visits::visits();
            record.end_finite(e);
            largest = largest.max(delta(before, visits::visits()).moves);
        }
        let all = visits::visits();
        eprintln!("B1.5 late P = {pieces}: {all:?}, largest call moves {largest}");
        assert!(all.moves <= pieces as u64, "P = {pieces}: {all:?}");
        assert!(largest >= pieces as u64 - 1_100, "the late call moves the points behind the thousandth piece: {largest}");
        record.check();
    }
}

/// B1.6 (W7): a late cascade (a refused move of the head, then its drop) touches few points and reads at most `ceil(gap / 33) + 1` pieces in each of the two calls, and the joining receipts
/// after it touch few points; every figure is the same at P = 2 000 and P = 20 000 (total and largest call). The W7 release-build probe is not a gate.
#[test]
fn a_late_cascade_reads_few_pieces() {
    for gap in [15, 3_000] {
        let bound = (gap + 32) / 33 + 1;
        // Per P: (cascade points, cascade folds, receipts points), each as (total, largest call).
        let mut figures = Vec::new();
        for pieces in [2_000, 20_000] {
            let mut record = armed(gap);
            chain(&mut record, 0, pieces);
            let (mut points, mut folds) = ((0, 0), (0, 0));
            for i in 0..1_000 {
                let head = 40 * i;
                // A move onto the chain's own next piece is refused; the drop then leaves the chain without its head, as at dispatch.
                let before = visits::visits();
                assert_eq!(record.move_start(head, head + 41, Some(40), FITS), Err(MoveRefusal::Overlap), "gap {gap}, P {pieces}, head {head}");
                let moved = delta(before, visits::visits());
                let before = visits::visits();
                record.drop_piece(head, Some(40));
                let dropped = delta(before, visits::visits());
                for (call, d) in [("move_start", moved), ("drop_piece", dropped)] {
                    assert!(d.folds <= bound as u64, "gap {gap}, P {pieces}, {call} {i}: {d:?} over {bound} pieces");
                    assert!(d.points <= 16, "gap {gap}, P {pieces}, {call} {i}: {d:?} touches more than 16 points");
                    assert!(d.moves == 0 && d.own == 0, "gap {gap}, P {pieces}, {call} {i}: {d:?} moves or reads own fronts");
                    points = (points.0 + d.points, points.1.max(d.points));
                    folds = (folds.0 + d.folds, folds.1.max(d.folds));
                }
            }
            eprintln!("B1.6 gap {gap}, P {pieces}: cascade points {points:?}, folds {folds:?} (total, largest call), bound {bound}");
            // The drops closed the first chain: a second, open one takes the joining receipts, `now_k` rising.
            let base = 40 * pieces + 1_000_000;
            chain(&mut record, base, pieces);
            let receipts = (0..1_000).fold((0, 0), |(total, most), r| {
                let now_k = base + 40 * r + 1;
                let before = visits::visits();
                record.prune(now_k);
                record.accept(base + 40 * (pieces + r), Some(40), now_k, ON_TIME, UNHANDED, Receipt::input()).unwrap();
                let d = delta(before, visits::visits());
                assert!(d.points <= 12, "gap {gap}, P {pieces}: a joining receipt touched {} points", d.points);
                assert!(d.folds == 0, "gap {gap}, P {pieces}: a joining receipt folded {} pieces", d.folds);
                (total + d.points, most.max(d.points))
            });
            eprintln!("B1.6 gap {gap}, P {pieces}: receipts points {receipts:?}");
            figures.push([points.0, points.1, folds.0, folds.1, receipts.0, receipts.1]);
        }
        for k in 0..6 {
            assert!(figures[1][k] <= 2 * figures[0][k].max(1), "gap {gap}: figure {k} grows with P: {figures:?}");
        }
    }
}

/// B1.7: a booking of no samples trips the assertion that every later step rests on, ahead of `predicted_front`'s own refusal (an unarmed record refuses a short head).
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "at least one sample")]
fn a_zero_length_booking_trips_the_check() {
    let mut record = Record::unarmed();
    let _ = record.accept(0, Some(0), 0, ON_TIME, UNHANDED, Receipt::input());
}

// ---- B3a: the record on the index (scaling, W1 to W8; the skip's three Record tests) ----

const MIN: i64 = i64::MIN;

fn log2(n: usize) -> u64 {
    u64::from(usize::BITS - n.leading_zeros())
}

/// A record on a seeded index (`reseed(1)`) unless `seeded` is false.
fn seeded(gap: i64, seeded: bool) -> Record {
    let mut record = armed(gap);
    if seeded {
        record.reseed(1);
    }
    record
}

/// The figures of one workload at one size: `(total, largest call)` of the node reads.
fn nodes_of(calls: impl FnOnce(&mut dyn FnMut(&mut dyn FnMut()))) -> (u64, u64) {
    let (mut total, mut worst) = (0, 0);
    calls(&mut |call| {
        let before = visits::visits().nodes;
        call();
        let d = visits::visits().nodes - before;
        total += d;
        worst = worst.max(d);
    });
    (total, worst)
}

fn grows_at_most_twice(what: &str, figures: &[(u64, u64)]) {
    eprintln!("{what}: {figures:?} (total, largest call) at n = 2 000, 20 000");
    assert!(figures[1].0 <= 2 * figures[0].0.max(1) && figures[1].1 <= 2 * figures[0].1.max(1), "{what} grows with n: {figures:?}");
}

/// W1: separate 40-sample chains 1 000 apart; a thousand receipts (a prune and a booking past the end) and a hundred late-head moves read O(log n) nodes each, whatever the size.
#[test]
fn w1_receipts_and_late_moves_read_log_n_nodes() {
    for seed in [true, false] {
        let mut figures = Vec::new();
        for n in [2_000i64, 20_000] {
            let mut record = seeded(15, seed);
            for i in 0..n {
                input(&mut record, 1_000 * i, 40).unwrap();
            }
            visits::reset();
            let receipts = nodes_of(|each| {
                for r in 0..1_000 {
                    each(&mut || {
                        let now_k = 1_000 * r + 500;
                        record.prune(now_k);
                        record.accept(1_000 * (n + r), Some(40), now_k, ON_TIME, UNHANDED, Receipt::input()).unwrap();
                    });
                }
            });
            let moves = nodes_of(|each| {
                for m in 0..100 {
                    let old = 1_000 * (n / 2 + m);
                    each(&mut || {
                        assert_eq!(record.move_untimed(old, old + 1, Some(40), FITS), Ok(old + 1));
                    });
                }
            });
            assert!(receipts.1 <= 40 * log2(n as usize) && moves.1 <= 40 * log2(n as usize), "n = {n}: receipts {receipts:?}, moves {moves:?}");
            figures.push((receipts.0 + moves.0, receipts.1.max(moves.1)));
        }
        // An unseeded index draws its shape anew, so its figures may differ by more than the size does; the O(log n) bound above holds for it as well.
        if seed {
            grows_at_most_twice("W1 seeded", &figures);
        }
    }
}

/// W4: `k` heads with one free sample between neighbours, a gap past them, then `n` chains: one untimed 100-sample burst from the front hops over each head; the walk's steps stay at a few per head, whatever the size.
fn w4_record(k: i64, n: i64) -> Record {
    let mut record = seeded(15, true);
    for i in 0..k {
        input(&mut record, 1_000 + 45 * i, 40).unwrap();
    }
    for j in 0..n {
        input(&mut record, 10_000_000 + 44 * j, 40).unwrap();
    }
    record
}

#[test]
fn w4_a_burst_over_isolated_heads_costs_a_few_visits_per_gap() {
    let mut figures = Vec::new();
    for n in [2_000i64, 20_000] {
        let record = w4_record(100, n);
        visits::reset();
        assert_eq!(record.place_untimed(999, 999, Some(100), 0, ON_TIME, UNHANDED), Some(1_000 + 45 * 99 + 44));
        let v = visits::visits();
        eprintln!("W4 k = 100, n = {n}: {v:?}");
        figures.push((v.steps + v.overlap + v.nodes, v.nodes));
    }
    grows_at_most_twice("W4 k = 100", &figures);
    let k = 20_000;
    let record = w4_record(k, k);
    visits::reset();
    assert_eq!(record.place_untimed(999, 999, Some(100), 0, ON_TIME, UNHANDED), Some(1_000 + 45 * (k - 1) + 44));
    let v = visits::visits();
    let per_gap = (v.steps + v.overlap + v.nodes) as f64 / k as f64;
    eprintln!("W4 k = n = {k}: {v:?}, {per_gap:.2} visits per gap");
    assert!(per_gap <= 8.0, "visits per gap: {per_gap}");
}

/// W4 (long burst; Astra code-review M2, named in design 3.7): heads one free sample apart (`1000 + 45i`, 40 samples) and a burst of 1 440 samples that meets 32 of them wherever it starts: the walk pays `STEPS` steps and one seek per `STEPS + 1` heads crossed, the same per head at 2 000 and at 20 000.
#[test]
fn w4_a_long_burst_over_short_gaps_costs_a_constant_per_crossed_head() {
    let mut per_head = Vec::new();
    for k in [2_000i64, 20_000] {
        let mut record = seeded(15, true);
        for i in 0..k {
            input(&mut record, 1_000 + 45 * i, 40).unwrap();
        }
        visits::reset();
        assert_eq!(record.place_untimed(999, 999, Some(1_440), 0, ON_TIME, UNHANDED), Some(1_000 + 45 * (k - 1) + 44));
        let v = visits::visits();
        let each = walked(v) as f64 / k as f64;
        eprintln!("W4 long burst k = {k}: {v:?}, {each:.2} visits per crossed head");
        assert!(each <= 8.0, "k = {k}: {each} visits per head");
        per_head.push(each);
    }
    assert!(per_head[1] <= 2.0 * per_head[0], "visits per head grow with k: {per_head:?}");
}

/// W8: `n` packed heads and one burst that spans them all: the overlap phase is `STEPS` steps and one seek, at `STEPS` 32 and 1.
#[test]
fn w8_a_burst_over_packed_heads_is_steps_and_a_seek() {
    for steps in [32usize, 1] {
        visits::set_steps(steps);
        let mut figures = Vec::new();
        for n in [2_000i64, 20_000] {
            let mut record = seeded(15, true);
            for i in 0..n {
                input(&mut record, 1_000 + 44 * i, 40).unwrap();
            }
            visits::reset();
            assert_eq!(record.place_untimed(999, 999, Some(44 * n + 100), 0, ON_TIME, UNHANDED), Some(1_000 + 44 * n));
            let v = visits::visits();
            eprintln!("W8 STEPS {steps}, n = {n}: {v:?}");
            assert!(v.overlap <= steps as u64 + 6 * log2(n as usize), "STEPS {steps}, n = {n}: overlap {}", v.overlap);
            assert!(v.seeks >= 1, "the phase seeks: {v:?}");
            figures.push((v.overlap + v.nodes, v.nodes));
        }
        grows_at_most_twice(&format!("W8 STEPS {steps}"), &figures);
        // The half-run burst: the overlap phase seeks to the middle of the run, and the walk then crosses the other half on the same cursor (a skip at `STEPS` 32).
        let mut figures = Vec::new();
        for n in [2_000i64, 20_000] {
            let mut record = seeded(15, true);
            for i in 0..n {
                input(&mut record, 1_000 + 44 * i, 40).unwrap();
            }
            visits::reset();
            assert_eq!(record.place_untimed(999, 999, Some(22 * n), 0, ON_TIME, UNHANDED), Some(1_000 + 44 * n));
            let v = visits::visits();
            eprintln!("W8 half STEPS {steps}, n = {n}: {v:?}");
            assert!(v.seeks >= 1 && v.skips >= 1, "STEPS {steps}, n = {n}: a seek, then a skip on the same walk: {v:?}");
            figures.push((walked(v), v.nodes));
        }
        grows_at_most_twice(&format!("W8 half-run STEPS {steps}"), &figures);
    }
    visits::set_steps(32);
}

/// W5: packed join chains; a hundred receipts, `first_free` and `place` calls with a horizon above `MIN` that read `join_by` for the hand-over: each reads O(log n) ends, whatever the cut of the deadline and the horizon.
#[test]
fn w5_a_receipt_reads_log_n_join_deadlines() {
    for cut_at in [0.25f64, 0.5, 0.9] {
        let mut figures = Vec::new();
        for n in [2_000i64, 20_000] {
            let mut record = seeded(15, true);
            for i in 0..n {
                input(&mut record, 44 * i, 40).unwrap();
            }
            let cut = 44 * ((n as f64 * cut_at) as i64);
            let reads = std::cell::Cell::new(0u64);
            let join_by = |e: i64| {
                reads.set(reads.get() + 1);
                if e >= cut { i64::MAX } else { i64::MIN }
            };
            let mut worst = 0;
            visits::reset();
            let total = nodes_of(|each| {
                for r in 0..100 {
                    each(&mut || {
                        let start = 22 + 44 * (r * n / 100);
                        let horizon = if r % 2 == 0 { i64::MAX } else { start + 44 * 10 };
                        reads.set(0);
                        let _ = record.accept(start, Some(40), 0, join_by, horizon, Receipt::input());
                        worst = worst.max(reads.get());
                        // The same read from the placements, whose horizon is not `MIN`: the hand-over term on the first hop.
                        reads.set(0);
                        let _ = record.first_free(start, true, 0, join_by, horizon);
                        worst = worst.max(reads.get());
                        reads.set(0);
                        let _ = record.place(start, Some(40), 0, join_by, horizon);
                        worst = worst.max(reads.get());
                    });
                }
            });
            eprintln!("W5 cut {cut_at}, n = {n}: nodes {total:?}, most join_by reads in a call {worst}");
            assert!(worst <= 8 * log2(n as usize), "n = {n}: {worst} join_by reads in one call");
            figures.push((total.0, total.1));
        }
        grows_at_most_twice(&format!("W5 cut {cut_at}"), &figures);
    }
}

/// W6: `n` chains; a Stop near the end ends them all (that one call is Theta(n)); a hundred more Stops, each at or after the last, read O(log n) nodes; an abandon below a record of later chains re-sequences nothing.
#[test]
fn w6_stops_after_the_first_read_log_n_nodes_and_an_abandon_reseqs_nothing() {
    let mut figures = Vec::new();
    for n in [2_000i64, 20_000] {
        let mut record = seeded(15, true);
        for i in 0..n {
            input(&mut record, 10_000 + 44 * i, 40).unwrap();
        }
        let end = 10_000 + 44 * n;
        record.halt(end, end + 10);
        visits::reset();
        let stops = nodes_of(|each| {
            for s in 1..=100 {
                each(&mut || record.halt(end + 20 * s, end + 20 * s + 10));
            }
        });
        assert!(stops.1 <= 4 * log2(n as usize), "n = {n}: a Stop read {} nodes", stops.1);
        figures.push(stops);
    }
    grows_at_most_twice("W6 stops", &figures);
    let mut figures = Vec::new();
    for n in [2_000i64, 20_000] {
        let mut record = seeded(15, true);
        input(&mut record, 0, 40).unwrap();
        for i in 0..n {
            input(&mut record, 10_000 + 44 * i, 40).unwrap();
        }
        visits::reset();
        record.abandon(100, 100, 105);
        let v = visits::visits();
        assert_eq!(v.reseq, 0, "n = {n}: later chains keep their numbers");
        figures.push((v.nodes, v.nodes));
    }
    grows_at_most_twice("W6 abandon", &figures);
}

/// W7: a halt past one long chain of P pieces reads no own fronts; with a short head it reads the pieces once, and not again at a second halt.
#[test]
fn w7_a_halt_reads_own_fronts_for_a_short_head_only() {
    let mut figures = Vec::new();
    for pieces in [2_000i64, 20_000] {
        let mut record = seeded(15, true);
        chain(&mut record, 0, pieces);
        visits::reset();
        record.halt(40 * pieces + 1, 40 * pieces + 11);
        let v = visits::visits();
        assert_eq!(v.own, 0, "a long head reads no own fronts: {v:?}");
        assert!(v.nodes <= 4 * log2(pieces as usize), "P = {pieces}: {v:?}");
        figures.push((v.nodes + v.points, v.nodes));
    }
    grows_at_most_twice("W7 long head", &figures);
    for pieces in [2_000i64, 20_000] {
        let mut record = seeded(15, true);
        input(&mut record, 0, 40).unwrap();
        input(&mut record, 40, 10).unwrap();
        for i in 0..pieces {
            input(&mut record, 50 + 40 * i, 40).unwrap();
        }
        record.drop_piece(0, Some(40));
        visits::reset();
        record.halt(50 + 40 * pieces + 1, 50 + 40 * pieces + 11);
        let first = visits::visits();
        assert!(first.own <= pieces as u64 + 1, "P = {pieces}: {first:?}");
        record.halt(50 + 40 * pieces + 30, 50 + 40 * pieces + 40);
        let second = visits::visits();
        assert_eq!(second.own, first.own, "the second halt reads no own fronts: {first:?} then {second:?}");
    }
}

/// W2 (from the end): packed join (40) and short (20) chains; a placement from the end, and a thousand-head cascade of untimed moves each landing past the run, read O(log n) nodes.
#[test]
fn w2_placements_from_the_end_and_a_move_cascade_read_log_n_nodes() {
    let mut figures = Vec::new();
    for n in [2_000i64, 20_000] {
        let mut record = seeded(15, true);
        let mut at = 1_000;
        let mut heads = Vec::new();
        for i in 0..n {
            let len = if i % 2 == 0 { 40 } else { 20 };
            input(&mut record, at, len).unwrap();
            heads.push((at, len));
            at = predicted_front(&PACKETS, Some(15), at, Some(len), false).unwrap();
        }
        visits::reset();
        let end = nodes_of(|each| each(&mut || assert_eq!(record.place_untimed(at, at, Some(40), 0, ON_TIME, UNHANDED), Some(at))));
        let cascade = nodes_of(|each| {
            for (i, &(old, len)) in heads.iter().take(1_000).enumerate() {
                each(&mut || {
                    assert_eq!(record.move_untimed(old, at + 100 * i as i64, Some(len), FITS), Ok(at + 100 * i as i64));
                });
            }
        });
        assert!(cascade.1 <= 40 * log2(n as usize), "n = {n}: a move read {} nodes", cascade.1);
        figures.push((end.0 + cascade.0, end.1.max(cascade.1)));
    }
    grows_at_most_twice("W2 from the end", &figures);
}

/// B3a.15 (B3b.1 c): the cap on a Record. A Stop `[158, 163)` cancels the booking at 160, and the overhang `3150` lies past it: the placement from 52 is 3194 at `STEPS` 1 and 32, and at 1 the skip is capped once.
#[test]
fn a_skip_stops_below_the_stop_region_on_a_record() {
    for steps in [1usize, 32] {
        visits::set_steps(steps);
        let mut record = seeded(3000, true);
        for (s, l) in [(100, 40), (140, 10), (160, 40), (3150, 40)] {
            input(&mut record, s, l).unwrap();
        }
        record.drop_piece(100, Some(40));
        for (s, l) in [(52, 40), (96, 40)] {
            input(&mut record, s, l).unwrap();
        }
        record.abandon(158, 158, 163);
        visits::reset();
        let at = record.first_free(52, true, 0, ON_TIME, MIN);
        let v = visits::visits();
        eprintln!("B3a.15 STEPS {steps}: {at:?} {v:?}");
        assert_eq!(at, Some(3194), "STEPS {steps}");
        if steps == 1 {
            assert_eq!(v.skips_capped, 1, "the skip is cut by the Stop: {v:?}");
        }
    }
    visits::set_steps(32);
}

/// B3a.16 (B3b.2): a skip never follows a landing past an overhung member: the answer is 3150 at `STEPS` 1 and 32.
#[test]
fn a_skip_never_follows_a_landing_past_an_overhung_member() {
    for steps in [1usize, 32] {
        visits::set_steps(steps);
        let mut record = seeded(3000, true);
        for (s, l) in [(16, 40), (56, 10), (100, 40), (140, 10), (3066, 40), (3110, 40)] {
            input(&mut record, s, l).unwrap();
        }
        record.drop_piece(16, Some(40));
        record.drop_piece(100, Some(40));
        assert_eq!(record.first_free(56, true, 0, ON_TIME, MIN), Some(3150), "STEPS {steps}");
    }
    visits::set_steps(32);
}

/// B3a.17 (B3b.3): no skip on the first hop: the answers of the first-hop tests at `STEPS` 1 and 32.
#[test]
fn the_first_hop_is_exact_at_every_steps() {
    for steps in [1usize, 32] {
        visits::set_steps(steps);
        let mut record = seeded(15, true);
        input(&mut record, 0, 40).unwrap();
        input(&mut record, 44, 40).unwrap();
        input(&mut record, 200, 40).unwrap();
        assert_eq!(record.first_free(0, true, 0, |_| MIN, 201), Some(244), "STEPS {steps}");
        let mut record = seeded(3000, true);
        for (s, l) in [(100, 40), (140, 10), (3100, 50)] {
            input(&mut record, s, l).unwrap();
        }
        record.drop_piece(100, Some(40));
        assert_eq!(record.first_free(140, true, 0, ON_TIME, MIN), Some(3150), "STEPS {steps}");
        let mut record = seeded(15, true);
        input(&mut record, 0, 40).unwrap();
        input(&mut record, 100, 40).unwrap();
        assert_eq!(record.first_free(0, true, 0, |_| MIN, 101), Some(144), "STEPS {steps}");
    }
    visits::set_steps(32);
}

/// W6 (receipts and the rest): `n` chains ended by one Stop near the end are Theta(n) ended regions; a thousand rounds of a receipt (a prune that drops the front-most ended region, and a booking), a placement near the zone's end and an untimed move of the new booking each read O(log n) nodes.
#[test]
fn w6_receipts_placements_and_moves_over_ended_regions_read_log_n_nodes() {
    let mut figures = Vec::new();
    for n in [2_000i64, 20_000] {
        let mut record = seeded(15, true);
        for i in 0..n {
            input(&mut record, 10_000 + 44 * i, 40).unwrap();
        }
        let end = 10_000 + 44 * n;
        record.halt(end, end + 10);
        visits::reset();
        let (mut worst, mut total) = (0u64, 0u64);
        let mut round = |call: &mut dyn FnMut()| {
            let before = visits::visits().nodes;
            call();
            let d = visits::visits().nodes - before;
            total += d;
            worst = worst.max(d);
        };
        for r in 0..1_000i64 {
            let now_k = 10_000 + 44 * r + 50;
            let new = end + 1_000 + 100 * r;
            round(&mut || {
                record.prune(now_k);
                record.accept(new, Some(40), now_k, ON_TIME, UNHANDED, Receipt::input()).unwrap();
            });
            round(&mut || assert!(record.place_untimed(end - 10, end - 10, Some(40), now_k, ON_TIME, MIN).is_some()));
            round(&mut || assert_eq!(record.move_untimed(new, new + 1, Some(40), FITS), Ok(new + 1)));
        }
        eprintln!("W6 receipts n = {n}: total {total}, largest call {worst}");
        assert!(worst <= 40 * log2(n as usize), "n = {n}: a call read {worst} nodes");
        figures.push((total, worst));
    }
    grows_at_most_twice("W6 receipts, placements, moves", &figures);
}

/// W6 (from the front) and B3b.1(a): a walk from the first key crosses `n` ended regions at `STEPS` 32 and 1: with no Stop region it ends where the last one fronts (capped at the halt's bound), and with a Stop that cancelled a booking (`halt(44n - 1, 44n + 10)`) it ends at the Stop's front, `44n + 10`; at most twice the visits from 2 000 to 20 000.
#[test]
fn w6_a_walk_from_the_front_crosses_ended_regions_into_a_stop() {
    for steps in [32usize, 1] {
        visits::set_steps(steps);
        for stop in [false, true] {
            let mut figures = Vec::new();
            for n in [2_000i64, 20_000] {
                let mut record = seeded(15, true);
                for i in 0..=n {
                    input(&mut record, 44 * i, 40).unwrap();
                }
                let want = if stop {
                    record.halt(44 * n - 1, 44 * n + 10);
                    44 * n + 10
                } else {
                    // The last chain ends at the Stop's bound: no booking is cancelled, so there is no Stop region.
                    record.halt(44 * n + 1, 44 * n + 20);
                    44 * n + 20
                };
                visits::reset();
                assert_eq!(record.first_free(0, false, 0, ON_TIME, MIN), Some(want), "stop {stop}, n = {n}");
                let v = visits::visits();
                eprintln!("W6 front STEPS {steps}, stop {stop}, n = {n}: {v:?}");
                figures.push((walked(v), v.nodes));
            }
            grows_at_most_twice(&format!("W6 from the front, STEPS {steps}, stop {stop}"), &figures);
        }
    }
    visits::set_steps(32);
}

/// A run of `n` packed heads (40 and 20 samples alternately, each at the first free sample after the one before) from 1 000, and the sample past it.
fn packed_run(n: i64, seed: bool) -> (Record, Vec<(i64, i64)>, i64) {
    let mut record = seeded(15, seed);
    let (mut at, mut heads) = (1_000, Vec::new());
    for i in 0..n {
        let len = if i % 2 == 0 { 40 } else { 20 };
        input(&mut record, at, len).unwrap();
        heads.push((at, len));
        at = predicted_front(&PACKETS, Some(15), at, Some(len), false).unwrap();
    }
    (record, heads, at)
}

/// The first sample at or after `k` that no region of `view` holds (a model of `first_free` with no joins and no handed term), one pass over the regions by start.
fn model_first_free(record: &Record, mut k: i64) -> i64 {
    let mut regions = record.view().0;
    regions.sort_unstable();
    for (start, front) in regions {
        if start > k {
            break;
        }
        k = k.max(front);
    }
    k
}

fn walked(v: Visits) -> u64 {
    v.steps + v.overlap + v.nodes
}

/// A seeded generator for the randomized record test.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % below.max(1)
    }
}

/// The first sample at or after `k` that no region holds, the Stop's region included (a model of `first_free` with no joins and no handed term).
fn model_free_with_stop(record: &Record, mut k: i64) -> i64 {
    let (mut regions, stop) = record.view();
    regions.extend(stop);
    regions.sort_unstable();
    for (start, front) in regions {
        if start > k {
            break;
        }
        k = k.max(front);
    }
    k
}

/// Seeded random sequences of the calls a Provider makes (receipts, bookings that join, halts, abandons, a drop, a move, a close, an abandon of a booking's end), run on a bare `Record`: after every call `Record::check()` (which runs the index's `check()`) holds, a `first_free` answer is the first sample the regions leave free, and a placement is a place a booking is accepted. No old record to compare with: the assertions are the record's own rules. The seed is in every message.
#[test]
fn a_randomized_record_keeps_its_invariants_and_answers_free_and_fitting_places() {
    for seed in 0..300u64 {
        let mut rng = Lcg(seed * 7919 + 1);
        let mut record = seeded([15, 3, 3_000][(seed % 3) as usize], seed % 2 == 0);
        let (mut now, mut books): (i64, Vec<(i64, i64)>) = (0, Vec::new());
        for step in 0..70 {
            let what = format!("seed {seed}, step {step}");
            match rng.next(14) {
                0..=4 => {
                    let start = match (rng.next(3), books.last()) {
                        (0, Some(&(s, l))) => s + l,
                        _ => now + rng.next(600) as i64,
                    };
                    let len = [5, 20, 40, 100][rng.next(4) as usize];
                    if record.accept(start, Some(len), now, ON_TIME, UNHANDED, Receipt::input()).is_ok() {
                        books.push((start, len));
                    }
                }
                5 => {
                    now += rng.next(200) as i64;
                    record.prune(now);
                }
                6 => {
                    let t = now + rng.next(300) as i64;
                    record.halt(t, t + 5 + rng.next(40) as i64);
                    books.clear();
                }
                7 => {
                    let c = now + rng.next(300) as i64;
                    record.abandon(c, now, c + 50);
                    books.clear();
                }
                8 => {
                    if let Some(&(s, l)) = books.last() {
                        record.end_finite(s + l);
                    }
                }
                9 => {
                    if let Some(&(s, l)) = books.last() {
                        record.close(s + l);
                    }
                }
                10 => {
                    if let Some((s, l)) = books.pop() {
                        record.drop_piece(s, Some(l));
                    }
                }
                11 => {
                    if let Some((s, l)) = books.pop() {
                        let to = now + rng.next(800) as i64;
                        let _ = record.move_untimed(s, to, Some(l), FITS);
                    }
                }
                12 => {
                    if let Some((s, l)) = books.pop() {
                        let _ = record.move_start(s, now + rng.next(800) as i64, Some(l), FITS);
                    }
                }
                _ => {}
            }
            record.check();
            for _ in 0..3 {
                let k = now + rng.next(900) as i64 - 50;
                assert_eq!(record.first_free(k, false, now, |_| MIN, MIN), Some(model_free_with_stop(&record, k)), "{what}: first_free({k}) over {:?}", record.view());
                let len = [5, 40, 100][rng.next(3) as usize];
                if let Some(at) = record.place(k, Some(len), now, |_| MIN, MIN) {
                    assert!(at >= k, "{what}: place({k}) = {at}");
                    assert_eq!(record.clone().accept(at, Some(len), now, |_| MIN, MIN, Receipt::input()), Ok(()), "{what}: place({k}, {len}) = {at} over {:?}", record.view());
                }
            }
        }
    }
}

/// W2 (from the front): a placement from the first head over a packed run costs at most 4 visits per member and, with the skip, no more than a few `STEPS` and `log n`; a thousand-head cascade of untimed moves from the front, each landing at the run's end (the run grows by the moved head), does the same each.
#[test]
fn w2_from_the_front_a_packed_run_costs_few_visits_per_member() {
    for steps in [32usize, 1] {
        visits::set_steps(steps);
        let mut figures = Vec::new();
        for n in [2_000i64, 20_000] {
            let (mut record, heads, mut at) = packed_run(n, true);
            let model = model_first_free(&record, 1_000);
            assert_eq!(model, at, "the model finds the run's end");
            visits::reset();
            assert_eq!(record.first_free(1_000, false, 0, ON_TIME, MIN), Some(at));
            let first = walked(visits::visits());
            visits::reset();
            assert_eq!(record.place_untimed(1_000, 1_000, Some(40), 0, ON_TIME, MIN), Some(at));
            let placed = walked(visits::visits());
            assert!(first <= 4 * n as u64 && placed <= 4 * n as u64, "STEPS {steps}, n = {n}: first_free {first}, place {placed} visits");
            // Far heads, each moved to the run's front: the placement hops over the whole run every time.
            let far = at + 1_000_000;
            for i in 0..1_000 {
                input(&mut record, far + 100 * i, 40).unwrap();
            }
            let (mut total, mut worst) = (0u64, 0u64);
            visits::reset();
            for i in 0..1_000 {
                let before = walked(visits::visits());
                let landed = record.move_untimed(far + 100 * i, 1_000, Some(40), FITS).expect("a move lands");
                let d = walked(visits::visits()) - before;
                assert_eq!(landed, at, "the move lands at the run's end");
                at = predicted_front(&PACKETS, Some(15), landed, Some(40), false).unwrap();
                total += d;
                worst = worst.max(d);
            }
            eprintln!("W2 front STEPS {steps}, n = {n}: first_free {first}, place {placed}; cascade total {total}, largest {worst} (heads {})", heads.len());
            assert!(worst <= 4 * n as u64, "STEPS {steps}, n = {n}: a move walked {worst} visits");
            figures.push((first + placed + total, first.max(placed).max(worst)));
        }
        grows_at_most_twice(&format!("W2 from the front, STEPS {steps}"), &figures);
    }
    visits::set_steps(32);
}

/// W3: W2 with the run broken mid-way, by a dropped head (a gap) or by an `end_finite` inside a head (the chain is split); the placement from the front stops where the model says, at about the same cost, at `STEPS` 32 and 1.
#[test]
fn w3_a_run_broken_mid_way_is_walked_to_the_break() {
    for steps in [32usize, 1] {
        visits::set_steps(steps);
        for (what, drop_it) in [("drop", true), ("end_finite", false)] {
            let mut figures = Vec::new();
            for n in [2_000i64, 20_000] {
                let (mut record, heads, _) = packed_run(n, true);
                let (s, l) = heads[(3 * n / 4) as usize];
                if drop_it {
                    record.drop_piece(s, Some(l));
                } else {
                    record.end_finite(s + 10);
                }
                let want = model_first_free(&record, 1_000);
                visits::reset();
                assert_eq!(record.first_free(1_000, false, 0, ON_TIME, MIN), Some(want), "W3 {what}, n = {n}");
                let v = visits::visits();
                eprintln!("W3 {what} STEPS {steps}, n = {n}: {v:?} -> {want}");
                if drop_it {
                    assert!(want < 1_000 + 44 * n, "the break is mid-run: {want}");
                }
                figures.push((walked(v), v.nodes));
            }
            grows_at_most_twice(&format!("W3 {what}, STEPS {steps}"), &figures);
        }
    }
    visits::set_steps(32);
}

/// W3 in the design's shape: a run of `n` 40-sample heads with a 10-sample piece joined behind the head at three quarters, whose head is then dropped: the piece survives, so the run has a one-head gap in front of it. `first_free` from the front stops at the gap and `place_untimed` of a 40-sample burst passes the survivor to the run's end, at `STEPS` 32 and 1 and at most twice the visits from 2 000 to 20 000.
#[test]
fn w3_a_head_with_a_joined_piece_dropped_mid_run() {
    for steps in [32usize, 1] {
        visits::set_steps(steps);
        let mut figures = Vec::new();
        for n in [2_000i64, 20_000] {
            let mut record = seeded(15, true);
            let (mut at, mut gap) = (1_000, 0);
            for i in 0..n {
                let head = at;
                input(&mut record, head, 40).unwrap_or_else(|e| panic!("head {i} at {head} (break at {}): {e:?} over {:?}", 3 * n / 4, record.view()));
                at = predicted_front(&PACKETS, Some(15), head, Some(40), false).unwrap();
                if i == 3 * n / 4 {
                    // The piece joins the head's chain, whose front moves past it; the next head starts there.
                    input(&mut record, head + 40, 10).unwrap();
                    record.drop_piece(head, Some(40));
                    at = record.full_view().chains.iter().find(|c| c.0 == head + 40).unwrap().3;
                    gap = head;
                }
            }
            assert_eq!(model_first_free(&record, 1_000), gap, "the break is the dropped head");
            visits::reset();
            assert_eq!(record.first_free(1_000, false, 0, ON_TIME, MIN), Some(gap));
            let first = walked(visits::visits());
            visits::reset();
            assert_eq!(record.place_untimed(1_000, 1_000, Some(40), 0, ON_TIME, UNHANDED), Some(at), "the burst does not fit before the survivor");
            let v = visits::visits();
            eprintln!("W3 piece STEPS {steps}, n = {n}: first_free {first}, place {v:?}");
            figures.push((first + walked(v), v.nodes));
        }
        grows_at_most_twice(&format!("W3 head with a piece, STEPS {steps}"), &figures);
    }
    visits::set_steps(32);
}

/// W9: a Stop `[100, 150)` below the landing keys and `n` heads: the placement from 1 000 skips (the Stop does not cap a skip it does not follow), at `STEPS` 32 and 1, and no more than at `STEPS` 1 across n.
#[test]
fn w9_a_stop_below_the_run_does_not_stop_the_skip() {
    for steps in [32usize, 1] {
        visits::set_steps(steps);
        let mut figures = Vec::new();
        for n in [2_000i64, 20_000] {
            let mut record = seeded(15, true);
            input(&mut record, 100, 40).unwrap();
            record.halt(100, 150);
            for i in 0..n {
                input(&mut record, 1_000 + 44 * i, 40).unwrap();
            }
            visits::reset();
            assert_eq!(record.place_untimed(1_000, 1_000, Some(40), 0, ON_TIME, MIN), Some(1_000 + 44 * n));
            let v = visits::visits();
            eprintln!("W9 STEPS {steps}, n = {n}: {v:?}");
            assert!(v.skips >= 1 || v.seeks >= 1, "STEPS {steps}, n = {n}: neither a skip nor a seek ran: {v:?}");
            if steps == 1 {
                assert!(v.skips >= 1, "n = {n}: the skip ran: {v:?}");
            }
            figures.push((walked(v), v.nodes));
        }
        grows_at_most_twice(&format!("W9 STEPS {steps}"), &figures);
    }
    visits::set_steps(32);
}

/// W10: the point lookups, each called once on `n` separate chains, read O(log n) nodes: `end_finite`, `close`, `continuation_open`, a switch and its `advance` (the repeat is the last entry), `move_start` and `region_move`. A lookup through `chains().iter().find(..)` reads Theta(n) and fails the bound.
#[test]
fn w10_point_lookups_read_log_n_nodes() {
    let mut per_n = Vec::new();
    for n in [2_000i64, 20_000] {
        let mut record = seeded(15, true);
        for i in 0..n {
            input(&mut record, 1_000 * i, 40).unwrap();
        }
        let repeat = 1_000 * n;
        record.accept(repeat, None, 0, ON_TIME, UNHANDED, Receipt::input()).unwrap();
        let mid = 1_000 * (n / 2);
        let mut counts = Vec::new();
        let mut count = |what: &'static str, call: &mut dyn FnMut()| {
            visits::reset();
            call();
            counts.push((what, visits::visits().nodes));
        };
        count("end_finite", &mut || record.end_finite(mid + 20));
        count("close", &mut || assert!(record.close(mid + 1_000 + 40).is_some()));
        count("continuation_open", &mut || assert!(record.continuation_open(mid + 2_000 + 40, 0, ON_TIME)));
        count("move_start", &mut || assert_eq!(record.move_start(mid + 3_000, mid + 3_001, Some(40), FITS), Ok(())));
        count("region_move", &mut || assert!(record.region_move(mid + 4_001, Some(10), 0, ON_TIME, MIN).is_ok()));
        count("switch+advance", &mut || {
            record.switch(ActionId(1), repeat + 500, repeat + 100, true, Carried::Sent).unwrap();
            record.advance(repeat + 500);
        });
        eprintln!("W10 n = {n}: {counts:?}");
        let bound = 30 * log2(n as usize);
        for (what, nodes) in &counts {
            assert!(*nodes <= bound, "n = {n}: {what} read {nodes} nodes (bound {bound})");
        }
        per_n.push(counts);
    }
    for (a, b) in per_n[0].iter().zip(&per_n[1]) {
        assert!(b.1 <= 2 * a.1.max(1), "{} grows with n: {} then {}", a.0, a.1, b.1);
    }
}

/// RM-14, UR-21: a dispatch move's clock gate runs before `predicted_front` and `meets`.
#[test]
fn rm_14_a_dispatch_move_that_overlaps_and_leaves_the_clock_reports_the_clock_range() {
    let mut record = armed(15);
    input(&mut record, 100, 40).unwrap();
    input(&mut record, 0, 40).unwrap();
    assert_eq!(record.move_start(0, 100, Some(40), |_, _| Err(999)), Err(MoveRefusal::ClockRange(999)), "the collision would be Overlap after predicted_front/meets");
    assert_eq!(record.move_start(0, i64::MAX - 5, Some(40), |_, _| Err(777)), Err(MoveRefusal::ClockRange(777)), "predicted_front overflows, but the gate runs first");
}

/// RM-14, UR-21: `Index::place` asks the fit gate on `from` before the walk and on each candidate before its front.
#[test]
fn rm_14_an_untimed_place_past_the_clock_does_not_report_overlap() {
    let mut blocked = armed(15);
    input(&mut blocked, 0, 100).unwrap();
    blocked.accept(1_000, None, 0, ON_TIME, UNHANDED, Receipt::input()).unwrap();
    assert_eq!(blocked.move_untimed(0, 1_000, Some(100), |_, _| Err(555)), Err(MoveRefusal::ClockRange(555)), "the gate on `from` runs before the walk finds no free start");

    let mut record = armed(15);
    input(&mut record, 0, 40).unwrap();
    let calls = std::cell::Cell::new(0usize);
    let fits = |start: i64, _: Option<i64>| {
        let call = calls.get();
        calls.set(call + 1);
        if call == 0 && start == i64::MAX - 5 { Ok(()) } else { Err(888) }
    };
    assert_eq!(record.move_untimed(0, i64::MAX - 5, Some(40), fits), Err(MoveRefusal::ClockRange(888)), "the candidate's gate runs before predicted_front");
    assert_eq!(calls.get(), 2, "the gate is asked on `from` and on the candidate");
}
