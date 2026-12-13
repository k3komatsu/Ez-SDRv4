//! #147 (step A), the in-grammar differential: generated sequences of the transitions a Provider drives, inside the grammar of the Providers, run on today's record and the new one
//! side by side (`Shadow`, feature `old-record`: `cargo test -p ezsdr-radio --features old-record --test ended_differential`). `Shadow` compares every return value and the probe set after
//! every call and fails on any difference but the #147 class, where it stops comparing the old record (a raise: it covers a sample a halt's cap, a switch's reach or an ended
//! region does not); it also asserts the new record's invariants (`check`). On top, no ended region's front rises (matched by start).
//!
//! The grammar (design.md of the step, §8): halts whose `t` and bound do not decrease; an abandon of a repeat at a cursor past its start; a switch only on a repeat the generator has not
//! reached, with `issued`, `carried`, `advance`, `lose`, `settle_unresolved`, `cancel_switch` and `move_switch` on it; a drop, a close or a move only of a booking no halt, abandon or switch
//! has reached, with the booked length; `end_finite` only at the end of such a booking; untimed placements; `book`, `stop`, `limit`, `prune`.
#![cfg(feature = "old-record")]

use ezsdr_kernel::event::ActionId;
use ezsdr_radio::staging::{Carried, Overlap, Receipt, Shadow};

const ON_TIME: fn(i64) -> i64 = |_| i64::MAX;
const EXPIRED: fn(i64) -> i64 = |_| i64::MIN;

struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % below.max(1)
    }
}

#[derive(Clone, Copy)]
struct Booking {
    start: i64,
    len: Option<i64>,
    generated: Option<u64>,
    /// A halt, an abandon or a switch has reached it: no drop, close, move or abandon of it follows.
    reached: bool,
}

#[derive(Default, Debug)]
struct Coverage {
    halts: usize,
    abandons: usize,
    switches: usize,
    applied: usize,
    cancelled: usize,
    ended_regions: usize,
    drops: usize,
    moves: usize,
    closes: usize,
}

fn run(seed: u64, ops: usize, cover: &mut Coverage) -> (bool, usize) {
    let mut rng = Lcg(seed);
    let mut record = Shadow::unarmed();
    record.arm([15, 30, 3_000][rng.next(3) as usize]);
    if rng.next(3) == 0 {
        record.limit(1 + rng.next(4_000));
    }
    let window = [0, 10, 100][rng.next(3) as usize];
    let mut books: Vec<Booking> = Vec::new();
    let (mut now, mut last_t, mut last_stop, mut halts, mut next_id, mut pending): (i64, i64, i64, usize, u64, Option<u64>) = (0, 0, 0, 0, 1, None);
    let mut ended_before = record.ended_view();
    for _ in 0..ops {
        match rng.next(30) {
            0..=6 => {
                // Often past the last halt's bound (a booking received after a Stop), else anywhere ahead.
                let past_the_stop = if halts > 0 && rng.next(2) == 0 { (last_stop - now).max(0) } else { 0 };
                let start = now + past_the_stop + rng.next(60) as i64 * 25;
                let len = [1, 5, 20, 33, 70, 200][rng.next(6) as usize];
                let repeat = rng.next(9) == 0;
                let generated = (rng.next(2) == 0).then_some(8);
                let join_by: fn(i64) -> i64 = if rng.next(3) == 0 { EXPIRED } else { ON_TIME };
                let horizon = if rng.next(2) == 0 { i64::MIN } else { now + 40 };
                let at_end = books.iter().rev().find(|b| b.len.is_some() && !b.reached).and_then(|b| b.len.map(|l| b.start + l));
                let start = match at_end {
                    Some(end) if rng.next(3) == 0 && end >= now => end,
                    _ => start,
                };
                let len = (!repeat).then_some(len);
                // A repeat often starts now, so that a switch may be taken on it.
                let start = if repeat && rng.next(2) == 0 { now.max(if halts > 0 { last_stop } else { 0 }) } else { start };
                let receipt = Receipt { generated: len.and(generated), now_k: now };
                if record.accept(start, len, now, join_by, horizon, receipt).is_ok() {
                    books.push(Booking { start, len, generated: receipt.generated, reached: false });
                    record.book(len.map(|l| (start + l) * 200));
                }
            }
            7 => {
                now += rng.next(120) as i64;
                record.prune(now);
            }
            8 | 9 if rng.next(3) == 0 => {
                let t = now.max(last_t) + rng.next(40) as i64;
                let stop = t + 5 + window;
                let loss = rng.next(3) == 0;
                if loss {
                    record.halt_played(t, stop, t + rng.next(30) as i64);
                } else if rng.next(2) == 0 {
                    record.halt(t, stop);
                } else {
                    record.halt_played(t, stop, i64::MAX);
                }
                record.stop(stop * 200);
                (last_t, last_stop, halts) = (t, stop, halts + 1);
                cover.halts += 1;
                books.iter_mut().for_each(|b| b.reached = true);
                for s in record.take_settled() {
                    cover.applied += usize::from(s.outcome == ezsdr_radio::staging::SwitchOutcome::Applied);
                    cover.cancelled += usize::from(s.outcome == ezsdr_radio::staging::SwitchOutcome::Cancelled);
                }
                if record.pending_switch().is_none() {
                    pending = None;
                }
            }
            10 if halts > 0 => record.lose(last_t + rng.next(2_000) as i64),
            11 => {
                // The owner's abandon of a repeat at a cursor past its start (M1's cursor == start is a named regression).
                let Some(i) = books.iter().position(|b| b.len.is_none() && !b.reached) else { continue };
                let cursor = books[i].start.max(now) + 1 + rng.next(50) as i64;
                if halts > 0 && cursor + 5 < last_stop {
                    continue;
                }
                cover.abandons += 1;
                record.abandon(cursor, now.max(books[i].start), (cursor + 5) * 200);
                let stop = cursor + 5;
                books.iter_mut().filter(|b| b.start < stop).for_each(|b| b.reached = true);
                (last_t, last_stop) = (last_t.max(cursor), last_stop.max(stop));
                pending = None;
            }
            12 | 26 | 27 => {
                let Some(i) = books.iter().position(|b| b.len.is_none() && !b.reached) else { continue };
                if pending.is_some() || books[i].start > now {
                    continue;
                }
                let boundary = now + 5 + rng.next(200) as i64;
                let carried = [Carried::Unissued, Carried::InFlight, Carried::Sent, Carried::Sent, Carried::Unknown][rng.next(5) as usize];
                if record.switch(ActionId(next_id), boundary, now, true, carried).is_ok() {
                    cover.switches += 1;
                    pending = Some(next_id);
                    next_id += 1;
                    books[i].reached = true;
                }
            }
            13 => {
                if let Some(id) = pending {
                    record.issued(ActionId(id));
                }
            }
            14 => {
                if let Some(id) = pending {
                    record.carried(ActionId(id), [Carried::Sent, Carried::Unissued, Carried::Unknown][rng.next(3) as usize]);
                }
            }
            15 | 28 | 29 => {
                now += rng.next(150) as i64;
                record.advance(now);
                for s in record.take_settled() {
                    cover.applied += usize::from(s.outcome == ezsdr_radio::staging::SwitchOutcome::Applied);
                    cover.cancelled += usize::from(s.outcome == ezsdr_radio::staging::SwitchOutcome::Cancelled);
                }
                if record.pending_switch().is_none() {
                    pending = None;
                }
            }
            16 => {
                record.settle_unresolved();
                if record.pending_switch().is_none() {
                    pending = None;
                }
            }
            17 => {
                if record.cancel_switch() {
                    pending = None;
                }
            }
            18 => {
                if let Some(id) = pending {
                    record.move_switch(ActionId(id), now + 5 + rng.next(300) as i64);
                }
            }
            19 | 20 => {
                let live: Vec<usize> = (0..books.len()).filter(|&i| !books[i].reached).collect();
                let Some(&i) = live.get(rng.next(live.len() as u64) as usize) else { continue };
                let b = books[i];
                match rng.next(4) {
                    0 => {
                        record.drop_piece(b.start, b.len);
                        books.remove(i);
                        cover.drops += 1;
                    }
                    1 => {
                        if let Some(len) = b.len {
                            record.end_finite(b.start + len);
                        }
                    }
                    2 => {
                        if let Some(len) = b.len {
                            cover.closes += usize::from(record.close(b.start + len).is_some());
                        }
                    }
                    _ => {
                        let Some(len) = b.len else { continue };
                        let timed = rng.next(2) == 0;
                        let target = b.start + 1 + rng.next(800) as i64;
                        let moved = if timed { record.move_start(b.start, target, Some(len)).ok().map(|()| target) } else { record.move_untimed(b.start, target, Some(len)) };
                        match moved {
                            Some(new) => {
                                cover.moves += 1;
                                record.restore_piece(new, Some(len), b.generated);
                                books[i].start = new;
                            }
                            None => {
                                record.drop_piece(b.start, Some(len));
                                books.remove(i);
                            }
                        }
                    }
                }
            }
            21 => {
                // An untimed booking: placed by the record, then accepted where it says.
                let len = [5, 20, 70][rng.next(3) as usize];
                let horizon = if rng.next(2) == 0 { i64::MIN } else { now + 40 };
                if let Some(start) = record.place_untimed(now, now + 2, Some(len), now, ON_TIME, horizon) {
                    if record.accept(start, Some(len), now, ON_TIME, horizon, Receipt::input()).is_ok() {
                        books.push(Booking { start, len: Some(len), generated: None, reached: false });
                    }
                }
            }
            22 => {
                let _ = record.region_move(now + rng.next(300) as i64, Some(20), now, ON_TIME, i64::MIN);
            }
            23 => {
                let _ = (record.stageable(now * 200), record.until(), record.held_bytes(now));
                record.take_settled();
            }
            _ => {
                let _ = record.continuation_open(now + rng.next(300) as i64, now, ON_TIME);
            }
        }
        record.check();
        // An ended region only shrinks: matched by start, its front never rises.
        let ended_after = record.ended_view();
        for &(start, front) in &ended_before {
            if let Some(&(_, after)) = ended_after.iter().find(|&&(s, _)| s == start) {
                assert!(after <= front, "an ended region rose: start {start}, {front} -> {after}\n before {ended_before:?}\n after {ended_after:?}");
            }
        }
        cover.ended_regions = cover.ended_regions.max(ended_after.len());
        ended_before = ended_after;
    }
    (record.compared(), books.len())
}

#[test]
fn the_new_record_answers_as_today_s_on_generated_in_grammar_sequences() {
    let (mut stopped, mut booked, mut cover) = (0, 0, Coverage::default());
    for seed in 0..3_000 {
        let (compared, books) = run(seed, 50, &mut cover);
        stopped += usize::from(!compared);
        booked += books;
    }
    eprintln!("3000 sequences of 50 operations, {booked} bookings kept, {stopped} stopped at a #147-class raise or a switch a halt reached; {cover:?}");
    assert!(
        cover.halts > 1_500
            && cover.abandons > 100
            && cover.switches > 100
            && cover.applied > 20
            && cover.cancelled > 20
            && cover.ended_regions >= 6
            && cover.drops > 500
            && cover.moves > 200
            && cover.closes > 100,
        "coverage: {cover:?}"
    );
}

#[test]
fn an_overlap_error_is_a_booking_error_only() {
    // The generator's `accept` answers `Overlap` only; `Shadow` compares each answer, so the type is pinned here.
    let mut record = Shadow::unarmed();
    record.arm(15);
    assert_eq!(record.accept(0, Some(100), 0, ON_TIME, i64::MIN, Receipt::input()), Ok(()));
    assert_eq!(record.accept(50, Some(10), 0, ON_TIME, i64::MIN, Receipt::input()), Err(Overlap::Booking));
}

#[test]
fn the_shadow_stops_at_a_raise_and_fails_on_any_other_difference() {
    // M1 (Astra, Neon): the abandon of a repeat at its own start raises the older stopped repeat on today's record: the comparison stops there, and the new record's verdict stands.
    let mut record = Shadow::unarmed();
    record.arm(15);
    record.accept(0, None, 0, ON_TIME, i64::MIN, Receipt::input()).unwrap();
    record.halt(10, 100);
    record.accept(150, None, 0, ON_TIME, i64::MIN, Receipt::input()).unwrap();
    assert!(record.compared());
    record.abandon(150, 70, 155 * 200);
    assert!(!record.compared(), "today's record raised R1: the comparison stopped");
    assert_eq!(record.accept(100, Some(40), 0, ON_TIME, i64::MIN, Receipt::input()), Ok(()), "the new record's verdict");
}
