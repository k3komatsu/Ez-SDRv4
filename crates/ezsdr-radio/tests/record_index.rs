//! #146 B3a (T): the named answers of the record on the index, each the one the #147-A record gave (checked against it call by call before it was removed at landing).

use std::cell::RefCell;

use ezsdr_kernel::event::ActionId;
use ezsdr_radio::staging::{Bookings, Carried, Overlap, Receipt, SwitchRefusal};

const M: i64 = i64::MAX;
const ON_TIME: fn(i64) -> i64 = |_| i64::MAX;
const EXPIRED: fn(i64) -> i64 = |_| i64::MIN;
const FITS: fn(i64, Option<i64>) -> Result<(), i128> = |_, _| Ok(());

fn armed(gap: i64) -> Bookings {
    let mut b = Bookings::unarmed();
    b.arm(gap);
    b
}

/// `A(s, l)`.
fn a(b: &mut Bookings, s: i64, l: i64) {
    b.accept(s, Some(l), 0, ON_TIME, i64::MIN, Receipt::input()).unwrap();
}

/// `d(s)`.
fn d(b: &mut Bookings, s: i64) {
    b.drop_piece(s, Some(40));
}

fn halt(b: &mut Bookings, t: i64, stop: i64) {
    b.halt_played(t, stop, M);
}

fn chain_starts(b: &Bookings) -> Vec<i64> {
    b.full_view().chains.iter().map(|c| c.0).collect()
}

fn ended_starts(b: &Bookings) -> Vec<i64> {
    b.full_view().ended.iter().map(|e| e.0).collect()
}

fn with(gap: i64, steps: &[&dyn Fn(&mut Bookings)]) -> Bookings {
    let mut b = armed(gap);
    for step in steps {
        step(&mut b);
    }
    b
}

/// B3a.1: equality is by rank (arrival order), never by raw arrival numbers or the shape of the index.
#[test]
fn rm_15_two_histories_with_the_same_arrival_order_are_equal() {
    let one = with(15, &[&|b| a(b, 0, 40), &|b| a(b, 1000, 40)]);
    let other = with(15, &[&|b| a(b, 5000, 40), &|b| a(b, 0, 40), &|b| d(b, 5000), &|b| a(b, 1000, 40)]);
    assert_eq!(one, other);
    let one = with(15, &[&|b| a(b, 0, 40), &|b| a(b, 100, 40), &|b| d(b, 0)]);
    assert_eq!(one, with(15, &[&|b| a(b, 100, 40)]));
    let one = with(15, &[&|b| a(b, 100, 40), &|b| d(b, 100), &|b| a(b, 200, 40)]);
    assert_eq!(one, with(15, &[&|b| a(b, 200, 40)]));
    assert_ne!(with(15, &[&|b| a(b, 0, 40), &|b| a(b, 1000, 40)]), with(15, &[&|b| a(b, 1000, 40), &|b| a(b, 0, 40)]), "the arrival order is part of the record");
    // A moved head arrives again: it is the newest chain.
    let mut moved = with(15, &[&|b| a(b, 0, 40), &|b| a(b, 100, 40)]);
    moved.move_start(0, 200, Some(40), FITS).unwrap();
    assert_eq!(chain_starts(&moved), [100, 200]);
}

/// B3a.2: the repeat is a chain with no end, not whatever fronts at the last sample.
#[test]
fn rm_37_a_finite_chain_at_the_last_sample_is_not_the_repeat() {
    let mut b = armed(3);
    a(&mut b, M - 44, 40);
    assert_eq!(b.switch(ActionId(1), M - 1, M - 40, true, Carried::Sent), Err(SwitchRefusal::NoPlayingRepeat));
}

#[test]
fn rm_37_a_survivor_at_the_last_sample_leaves_the_repeat() {
    let mut b = armed(3000);
    a(&mut b, M - 3050, 40);
    a(&mut b, M - 3010, 10);
    b.accept(M - 1000, None, 0, ON_TIME, i64::MIN, Receipt::input()).unwrap();
    d(&mut b, M - 3050);
    assert_eq!(b.switch(ActionId(1), M - 500, M - 900, true, Carried::Sent), Ok(()));
    b.advance(M - 500);
    let (regions, _) = b.view();
    // The survivor keeps its overhang to the last sample; the repeat is cut at the boundary and the new repeat holds the rest.
    assert_eq!(regions, [(M - 3010, M), (M - 1000, M - 500), (M - 500, M)]);
}

/// B3a.3: the first hop keeps the handed chain.
#[test]
fn rm_16_the_first_hop_keeps_the_handed_chain() {
    let b = with(15, &[&|b| a(b, 0, 40), &|b| a(b, 100, 40)]);
    assert_eq!(b.first_free(0, true, 0, EXPIRED, 101), Some(144));
}

/// B3a.4: the hand-over horizon reads only ends below the last key.
#[test]
fn rm_16_the_hand_over_horizon_reads_only_ends_below_the_last_key() {
    let reads = RefCell::new(Vec::new());
    let read = |e: i64| {
        reads.borrow_mut().push(e);
        i64::MAX
    };
    let b = with(3, &[&|b| a(b, 10, 10), &|b| a(b, 100, 40), &|b| a(b, 200, 40)]);
    assert_eq!(b.first_free(150, true, 0, read, 300), Some(150));
    assert!(!reads.borrow().is_empty() && reads.borrow().iter().all(|&e| e == 140), "only the end at 140 is read: {:?}", reads.borrow());
    reads.borrow_mut().clear();
    let b = with(3, &[&|b| a(b, 10, 10), &|b| a(b, 200, 40)]);
    assert_eq!(b.first_free(150, true, 0, read, 300), Some(244));
    let mut b = b;
    assert_eq!(b.accept(150, Some(10), 0, read, 300, Receipt::input()), Err(Overlap::Handed));
    assert!(reads.borrow().is_empty(), "no end is read: {:?}", reads.borrow());
    // A horizon at or below the sample: nothing is handed past it, so no end is read either (the chain at 10 ends at 50, below the key at 100 the horizon names).
    let b = with(3, &[&|b| a(b, 10, 40), &|b| a(b, 100, 40)]);
    assert_eq!(b.first_free(150, true, 0, read, 120), Some(150));
    assert!(reads.borrow().is_empty(), "no end is read: {:?}", reads.borrow());
}

/// B3a.5: a hop lands on an on-time join end under an overhang.
#[test]
fn rm_16_a_hop_lands_on_an_on_time_join_end_under_an_overhang() {
    let b = with(3000, &[&|b| a(b, 100, 40), &|b| a(b, 140, 10), &|b| a(b, 3100, 50), &|b| d(b, 100)]);
    assert_eq!(b.first_free(140, true, 0, ON_TIME, i64::MIN), Some(3150));
}

/// B3a.6: a closed chain takes no continuation at its points.
#[test]
fn rm_16_a_closed_chain_takes_no_continuation_at_its_points() {
    let mut b = with(15, &[&|b| a(b, 0, 40), &|b| a(b, 40, 40)]);
    assert!(b.continuation_open(40, 0, ON_TIME));
    assert_eq!(b.close(80), Some(b.full_view().chains[0].3));
    assert!(!b.continuation_open(40, 0, ON_TIME));
    assert!(!b.continuation_open(80, 0, ON_TIME));
}

/// B3a.7: a sample inside a held tail moves to its front.
#[test]
fn rm_16_first_free_inside_a_held_tail_moves_to_its_front() {
    let b = with(15, &[&|b| a(b, 0, 40)]);
    assert_eq!(b.first_free(41, true, 0, ON_TIME, i64::MIN), Some(44));
}

/// B3a.8, B3a.9: after a pruned middle of an overhang, and a smaller gap after it, `first_free` is the scan over the regions at every start, start - 1 and front.
fn assert_scan(b: &Bookings) {
    let (regions, _) = b.view();
    let held = |k: i64| regions.iter().filter(|r| r.0 <= k && k < r.1).map(|r| r.1).max();
    let mut points: Vec<i64> = regions.iter().flat_map(|r| [r.0 - 1, r.0, r.1 - 1, r.1]).collect();
    points.sort_unstable();
    for k in points {
        let mut want = k;
        while let Some(front) = held(want) {
            want = front;
        }
        assert_eq!(b.first_free(k, false, 0, EXPIRED, i64::MIN), Some(want), "first_free({k}) over {regions:?}");
    }
}

/// The overhang of B3a.5 over three chains: the head at 100 is dropped after `A(300)`, `A(400)` and `A(3100)` were accepted behind it, so the piece at 140 fronts at 3150 and holds them all.
fn overhang_over_three_chains() -> Bookings {
    with(3000, &[&|b| a(b, 100, 40), &|b| a(b, 140, 10), &|b| a(b, 300, 40), &|b| a(b, 400, 40), &|b| a(b, 3100, 50), &|b| d(b, 100)])
}

#[test]
fn rm_16_a_nest_pruned_from_its_middle_answers_as_before() {
    let mut b = overhang_over_three_chains();
    assert_eq!(b.view().0, [(140, 3150), (300, 344), (400, 444), (3100, 3154)]);
    assert_scan(&b);
    assert_eq!([139, 140, 299, 344, 400, 3150].map(|k| b.first_free(k, false, 0, EXPIRED, i64::MIN)), [Some(139), Some(3154), Some(3154), Some(3154), Some(3154), Some(3154)]);
    // The prune drops the chain at 300 from the middle of the nest, then the one at 400; the overhang and the chain behind it stay.
    b.prune(350);
    assert_eq!(b.view().0, [(140, 3150), (400, 444), (3100, 3154)]);
    assert_scan(&b);
    assert_eq!([300, 344, 399, 400].map(|k| b.first_free(k, false, 0, EXPIRED, i64::MIN)), [Some(3154); 4]);
    b.prune(3120);
    assert_eq!(b.view().0, [(140, 3150), (3100, 3154)]);
    assert_scan(&b);
}

#[test]
fn rm_15_a_smaller_gap_after_an_overhang_keeps_the_overhang() {
    let mut b = overhang_over_three_chains();
    b.arm(15);
    assert_eq!(b.view().0, [(140, 3150), (300, 344), (400, 444), (3100, 3154)]);
    assert_scan(&b);
    // A placement before the overhang stays; one inside it goes past it, whatever the gap.
    assert_eq!([100, 140, 145, 299, 340, 3100, 3150].map(|f| b.place(f, Some(10), 0, EXPIRED, i64::MIN)), [Some(100), Some(3154), Some(3154), Some(3154), Some(3154), Some(3154), Some(3154)]);
    assert_eq!(
        [150, 200, 301, 3149, 3154, 3200].map(|s| b.clone().accept(s, Some(10), 0, EXPIRED, i64::MIN, Receipt::input())),
        [Err(Overlap::Booking), Err(Overlap::Booking), Err(Overlap::Booking), Err(Overlap::Booking), Ok(()), Ok(())]
    );
}

/// B3a.10: a transition aimed at an ended region's front is free: a head a prune dropped, whose start is the front of an ended region, moves.
#[test]
fn rm_15_a_transition_aimed_at_an_ended_region_s_front_is_free() {
    let mut b = armed(15);
    a(&mut b, 0, 100);
    halt(&mut b, 10, 20);
    let (start, front, _) = b.full_view().ended[0];
    assert_eq!(start, 0);
    // The head that started at the front was pruned: the sample the ended region's front names is not held.
    assert_eq!(b.move_start(front, 500, Some(40), FITS), Ok(()));
    assert_eq!(chain_starts(&b), [500]);
}

/// B3a.11: a join deadline that goes back trips the check (debug builds): the end at 40 reads open, the end at 140 closed above it.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "join deadline goes back")]
fn a_join_deadline_that_goes_back_trips_the_check() {
    let b = with(3000, &[&|b| a(b, 0, 40), &|b| a(b, 100, 40), &|b| a(b, 140, 10), &|b| a(b, 3100, 50), &|b| d(b, 100)]);
    b.first_free(140, true, 0, |e| if e == 40 { i64::MAX } else { i64::MIN }, 3101);
}

/// B3a.12: the ended regions a halt makes arrive in the chains' arrival order; the ended regions an abandon leaves behind come after the new ones.
#[test]
fn rm_16_an_abandon_puts_the_ended_regions_after_the_new_ones() {
    let mut b = with(15, &[&|b| a(b, 300, 40), &|b| a(b, 0, 40), &|b| halt(b, 320, 350)]);
    assert_eq!(ended_starts(&b), [300, 0]);
    b.abandon(100, 100, 105);
    assert_eq!(ended_starts(&b), [0, 300]);
    let mut b = with(15, &[&|b| a(b, 300, 40), &|b| halt(b, 320, 350), &|b| a(b, 0, 200)]);
    b.abandon(100, 100, 105);
    let ended: Vec<(i64, i64)> = b.full_view().ended.iter().map(|e| (e.0, e.1)).collect();
    assert_eq!(ended, [(0, 105), (300, 344)]);
}

/// B3a.13: a halt lists its ended regions after the earlier ones.
#[test]
fn rm_16_a_halt_lists_its_ended_regions_after_earlier_ones() {
    let mut b = armed(15);
    a(&mut b, 0, 100);
    b.accept(200, None, 0, ON_TIME, i64::MIN, Receipt::input()).unwrap();
    assert_eq!(b.switch(ActionId(1), 300, 200, true, Carried::Sent), Ok(()));
    b.advance(300);
    halt(&mut b, 500, 600);
    let ended: Vec<(i64, i64)> = b.full_view().ended.iter().map(|e| (e.0, e.1)).collect();
    assert_eq!(ended, [(200, 300), (0, 104), (300, 600)]);
}

/// B3a.14: a placement passes every region its burst meets: the overlap phase takes the largest front, not the first.
#[test]
fn rm_15_a_placement_passes_every_region_its_burst_meets() {
    let mut b = armed(70);
    a(&mut b, 100, 80);
    b.end_finite(110);
    a(&mut b, 500, 40);
    assert_eq!(b.place(50, Some(10), 0, ON_TIME, i64::MIN), Some(184));
}
