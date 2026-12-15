//! RM-15, RM-16, RM-37 (#147, step A): a halt ends the chains it keeps. After a Stop, `Provider::stop`, a loss, a Replay device end or the owner's repeat abandon, nothing a later
//! transition does raises what the halt left; the record's verdicts (a booking's acceptance, a placement, a move, a switch's outcome) are asserted through its public calls, never
//! through its structure. Sequences come from `design.md` of the step (P1, P2, M1, T1-T9), the frozen round-6 patch's tests and the Astra, Neon and Sol reviews.
//! A test that passes on `main` as well is a guard and says so.

use ezsdr_kernel::event::ActionId;
use ezsdr_radio::staging::{Bookings, Carried, MoveRefusal, Overlap, Receipt, SwitchOutcome, SwitchRefusal, Until};

const ON_TIME: fn(i64) -> i64 = |_| i64::MAX;
const UNHANDED: i64 = i64::MIN;
const W: u64 = 8;
const FITS: fn(i64, Option<i64>) -> Result<(), i128> = |_, _| Ok(());

fn armed() -> Bookings {
    let mut b = Bookings::unarmed();
    b.arm(15);
    b
}

fn armed_with(gap: i64) -> Bookings {
    let mut b = Bookings::unarmed();
    b.arm(gap);
    b
}

/// An input of `len` samples at `start`.
fn acc(b: &mut Bookings, start: i64, len: i64) -> Result<(), Overlap> {
    b.accept(start, Some(len), 0, ON_TIME, UNHANDED, Receipt::input())
}

fn rep(b: &mut Bookings, start: i64) {
    b.accept(start, None, 0, ON_TIME, UNHANDED, Receipt::input()).unwrap();
}

/// What accepting `len` samples at `start` would answer, the record unchanged.
fn at(b: &Bookings, start: i64, len: i64) -> Result<(), Overlap> {
    b.clone().accept(start, Some(len), 0, ON_TIME, UNHANDED, Receipt::input())
}

/// The cap a halt left: a booking at `cap` is accepted and one starting just before it is refused.
fn cap(b: &Bookings, cap: i64) {
    assert_eq!(at(b, cap, 10), Ok(()), "a booking at the cap {cap}");
    assert_eq!(at(b, cap - 1, 10), Err(Overlap::Booking), "a booking at {} meets the region the halt left", cap - 1);
}

fn place(b: &Bookings, from: i64) -> Option<i64> {
    b.place(from, Some(10), 0, ON_TIME, UNHANDED)
}

fn first_free(b: &Bookings, from: i64) -> Option<i64> {
    b.first_free(from, true, 0, ON_TIME, UNHANDED)
}

fn settled(b: &mut Bookings) -> Vec<(ActionId, SwitchOutcome)> {
    b.take_settled().into_iter().map(|s| (s.id, s.outcome)).collect()
}

fn sw(b: &mut Bookings, id: u64, boundary: i64, now: i64) -> Result<(), SwitchRefusal> {
    b.switch(ActionId(id), boundary, now, true, Carried::Sent)
}

/// A booking of `len` samples at `start` charged to the ledger (weight 8).
fn generated(b: &mut Bookings, start: i64, len: i64) {
    b.accept(start, Some(len), 0, ON_TIME, UNHANDED, Receipt { generated: Some(W), now_k: 0 }).unwrap();
}

// ---- The #147 class: a transition after a halt raises the region the halt left ----

#[test]
fn rm_15_p1_a_dropped_head_of_a_halted_chain_leaves_the_stop_s_cap() {
    // P1 (the issue's measure): the chain of 0/100, 100/100, 200/1000 halted at 50 with the bound 250. Fails on main: after the drop the first free start is 1204.
    let mut b = armed();
    acc(&mut b, 0, 100).unwrap();
    acc(&mut b, 100, 100).unwrap();
    acc(&mut b, 200, 1_000).unwrap();
    b.halt(50, 250);
    b.check();
    cap(&b, 250);
    assert_eq!(place(&b, 240), Some(250));
    assert_eq!(first_free(&b, 10), Some(250), "the region [0, 250) holds a sample inside it (held_until reads it)");
    b.drop_piece(0, Some(100));
    b.check();
    cap(&b, 250);
    assert_eq!(place(&b, 240), Some(250));
}

#[test]
fn rm_15_p2_a_finite_abandon_after_a_halt_leaves_the_stop_s_cap() {
    // P2: the same chain, halted, then the owner's finite abandon at 150. Fails on main (the front is 1204 again).
    let mut b = armed();
    acc(&mut b, 0, 100).unwrap();
    acc(&mut b, 100, 100).unwrap();
    acc(&mut b, 200, 1_000).unwrap();
    b.halt(50, 250);
    b.end_finite(150);
    b.check();
    cap(&b, 250);
    assert_eq!(place(&b, 240), Some(250));
}

#[test]
fn rm_15_a_drop_after_a_halt_leaves_no_front_past_the_cap_of_a_longer_chain() {
    // Opus C of the frozen patch: the survivor's front was the booked end plus 4. Fails on main.
    let mut b = armed();
    acc(&mut b, 0, 100).unwrap();
    acc(&mut b, 100, 100).unwrap();
    acc(&mut b, 200, 1_000).unwrap();
    b.halt(190, 250);
    b.drop_piece(0, Some(100));
    b.check();
    cap(&b, 250);
}

#[test]
fn rm_15_the_three_ways_a_front_was_raised_past_a_cap() {
    // Neon M1 of the frozen patch. (1) a lone long piece: passes on main (a guard); (2) three pieces all longer than 32 and (3) an abandon inside the Stop's padding fail on main.
    let mut one = armed();
    acc(&mut one, 0, 100).unwrap();
    acc(&mut one, 100, 100).unwrap();
    one.halt(50, 120);
    one.drop_piece(0, Some(100));
    one.check();
    cap(&one, 120);
    let mut two = armed();
    acc(&mut two, 0, 100).unwrap();
    acc(&mut two, 100, 50).unwrap();
    acc(&mut two, 150, 100).unwrap();
    two.halt(50, 200);
    two.drop_piece(0, Some(100));
    two.check();
    cap(&two, 200);
    let mut three = armed();
    acc(&mut three, 0, 100).unwrap();
    acc(&mut three, 100, 100).unwrap();
    three.halt(50, 102);
    three.end_finite(100);
    three.check();
    cap(&three, 102);
}

#[test]
fn rm_15_a_finite_abandon_after_a_read_stop_leaves_the_stop_s_cap() {
    // Opus B of the frozen patch; passes on main (a guard).
    let mut b = armed();
    acc(&mut b, 0, 100).unwrap();
    acc(&mut b, 100, 1_000).unwrap();
    b.halt(90, 120);
    b.end_finite(100);
    b.check();
    cap(&b, 120);
}

#[test]
fn rm_15_a_joined_short_tail_a_stop_left_whole_is_not_raised_by_an_abandon() {
    // Neon M2 of the frozen patch: the joined 10-sample tail ends before the Stop's bound. The chain's front is its own end plus 4 (10 214) whatever the bound (Neon plan minor: the cap
    // is 10 214 for each bound from 10 214 to 10 220). Fails on main: the abandon splits the chain and the tail's own front (a closed short head's) is past it.
    for stop in 10_214..=10_220 {
        let mut b = armed();
        acc(&mut b, 0, 10_200).unwrap();
        acc(&mut b, 10_200, 10).unwrap();
        b.halt(200, stop);
        b.end_finite(10_200);
        b.check();
        assert_eq!(at(&b, 10_214, 50), Ok(()), "stop {stop}");
        assert_eq!(at(&b, 10_213, 5), Err(Overlap::Booking), "stop {stop}");
    }
}

#[test]
fn rm_15_a_second_halt_over_a_stopped_short_tail_leaves_one_region_and_no_stop_region() {
    // Sol, Neon plan: 0/10200 with 10200/10 joined, halt(200, 10205), the abandon of the head (a no-op: nothing is live), a second halt. One ended region [0, 10205) and no Stop
    // region: 10205 is free and 10204 is not. Fails on main (the abandon raises the tail's front past the bound).
    let mut b = armed();
    acc(&mut b, 0, 10_200).unwrap();
    acc(&mut b, 10_200, 10).unwrap();
    b.halt(200, 10_205);
    b.end_finite(10_200);
    b.halt(205, 10_210);
    b.check();
    assert_eq!(at(&b, 10_205, 50), Ok(()));
    assert_eq!(at(&b, 10_209, 5), Ok(()), "no Stop region: the second halt cancelled nothing");
    assert_eq!(at(&b, 10_204, 5), Err(Overlap::Booking));
}

#[test]
fn rm_15_a_second_halt_keeps_a_long_head_cut_to_a_few_samples_long() {
    // Neon m1 of the frozen patch (a guard: main passes). The head booked at 100 samples and cut to 25 is not a short head; an earlier second bound lowers its front, and the ledger
    // follows the cut.
    let mut b = armed();
    generated(&mut b, 0, 100);
    b.halt(10, 25);
    b.halt_played(12, 17, 12);
    b.check();
    cap(&b, 17);
    assert_eq!(b.held_bytes(0), W * 17 + ezsdr_radio::staging::BOOKING_CHARGE);
    b.halt_played(11, 12, 11);
    b.check();
    cap(&b, 12);
    assert_eq!(b.held_bytes(0), W * 12 + ezsdr_radio::staging::BOOKING_CHARGE);
}

#[test]
fn rm_16_a_halted_short_head_keeps_its_own_front_through_a_later_halt() {
    // The head [100, 120) is a short head with a long piece behind once the booking before it is dropped; the first halt leaves it its own front, a second, earlier one keeps that
    // front (the floor). A guard: main passes.
    let mut b = armed();
    acc(&mut b, 0, 100).unwrap();
    acc(&mut b, 100, 20).unwrap();
    acc(&mut b, 120, 900).unwrap();
    b.drop_piece(0, Some(100));
    b.halt(110, 115);
    b.check();
    let own = first_free(&b, 100).expect("the short head's region ends");
    assert!(own > 115, "the short head keeps a front past the Stop's bound: {own}");
    b.halt_played(102, 107, 102);
    b.check();
    assert_eq!(first_free(&b, 100), Some(own), "kept by the second halt");
    assert_eq!(at(&b, own - 1, 5), Err(Overlap::Booking));
    assert_eq!(at(&b, own, 5), Ok(()));
}

#[test]
fn rm_16_a_second_halt_over_an_ended_region_never_raises_it() {
    // Neon M3a. 100/1000 halted at 110 with the bound 120, then a second halt at t = 100 with the bound 200: the region stays [100, 120). Fails on main (the second halt cancels the
    // chain into a Stop region [100, 200)).
    let mut b = armed();
    acc(&mut b, 100, 1_000).unwrap();
    b.halt(110, 120);
    b.halt(100, 200);
    b.check();
    assert_eq!(at(&b, 150, 10), Ok(()));
    assert_eq!(at(&b, 119, 5), Err(Overlap::Booking));
    assert_eq!(at(&b, 120, 5), Ok(()));
}

#[test]
fn rm_16_a_second_halt_over_an_ended_short_head_keeps_its_floor() {
    // Neon M3b: gap 3000, the short head 100/10 has the front 3110; the second halt at t = 100 does not take it below it. Fails on main (the second halt cancels it into [100, 105)).
    let mut b = armed_with(3_000);
    acc(&mut b, 100, 10).unwrap();
    b.halt(105, 120);
    b.halt(100, 105);
    b.check();
    assert_eq!(at(&b, 200, 10), Err(Overlap::Booking));
    assert_eq!(at(&b, 3_109, 10), Err(Overlap::Booking));
    assert_eq!(at(&b, 3_110, 10), Ok(()));
}

#[test]
fn rm_16_a_halt_ends_a_chain_that_joins_nothing_and_a_booking_at_its_end_is_a_chain_of_its_own() {
    // A halt clears the join: a booking at the chain's old end is not joined (a guard: main passes). A booking at the cap starts a head whose own start counts as a join point
    // (a booking at 75 continues it); the halted chain's old end is no join point.
    let mut b = armed();
    acc(&mut b, 0, 100).unwrap();
    b.halt(10, 25);
    assert!(!b.continuation_open(100, 0, ON_TIME), "the halted chain's end takes no join");
    assert_eq!(acc(&mut b, 25, 50), Ok(()));
    b.check();
    assert!(b.continuation_open(25, 0, ON_TIME), "the new head's own start counts");
    assert_eq!(at(&b, 24, 5), Err(Overlap::Booking));
}

#[test]
fn rm_16_what_an_ended_region_holds_until_prune_passes_its_front() {
    // A guard (passes on main). The ended region is read by the overlap check, by placement and by the hand-over rule, and leaves at a prune with its front.
    let mut b = armed();
    acc(&mut b, 0, 100).unwrap();
    b.halt(10, 25);
    assert_eq!(at(&b, 20, 10), Err(Overlap::Booking), "inside the region");
    acc(&mut b, 500, 10).unwrap();
    let placed = b.move_untimed(500, 10, Some(10), FITS).expect("placed");
    assert!(placed >= 25, "an untimed placement goes past the region's front: {placed}");
    let mut ahead = armed();
    acc(&mut ahead, 100, 100).unwrap();
    ahead.halt(110, 115);
    assert_eq!(ahead.accept(50, Some(1), 0, ON_TIME, 200, Receipt::input()), Err(Overlap::Handed), "a booking before an ended region the owner may have handed");
    let mut p = armed();
    acc(&mut p, 0, 100).unwrap();
    p.halt(10, 25);
    p.prune(24);
    assert_eq!(at(&p, 20, 5), Err(Overlap::Booking), "still held before its front");
    p.prune(25);
    p.check();
    assert_eq!(at(&p, 20, 5), Ok(()), "gone at its front");
}

#[test]
fn rm_15_an_ended_region_the_owner_may_have_handed_holds_a_placement_before_it() {
    // Neon m1 of the frozen patch (a guard: main passes): `first_free` treats a booking before an ended region the owner may have handed as held, as for a live chain.
    let mut b = armed();
    acc(&mut b, 100, 100).unwrap();
    b.halt(110, 115);
    assert!(b.first_free(50, true, 0, ON_TIME, 200).is_some_and(|f| f >= 115));
    assert_eq!(b.first_free(50, true, 0, ON_TIME, i64::MIN), Some(50), "no hand-over horizon: free");
}

#[test]
fn rm_15_the_stop_region_alone_is_not_a_chain_that_may_have_been_handed() {
    // Sol M3 (a guard: main passes; it kills a region helper that lets the Stop's hull act as a handed chain). 100/40 is cancelled by halt(90, 110) and leaves a Stop region only.
    // With a hand-over horizon past it, a disjoint booking before it is accepted and nothing before it is held.
    let mut b = armed();
    acc(&mut b, 100, 40).unwrap();
    b.halt(90, 110);
    assert_eq!(b.clone().accept(50, Some(1), 0, ON_TIME, 120, Receipt::input()), Ok(()));
    assert_eq!(b.first_free(50, true, 0, ON_TIME, 120), Some(50));
}

#[test]
fn rm_16_a_timed_move_meeting_an_ended_region_and_a_stop_region_stays_and_is_refused() {
    // A guard (passes on main). Neon plan M3: 0/100 [0,104) and 120/100, halted at 110 with the bound 150: the first is an ended region, the second is cancelled into the Stop region [110, 150).
    // A timed 20-sample booking at 95 meets the ended region, so it stays (region_move) and `accept` refuses it; one that meets only the Stop region moves past it.
    let mut b = armed();
    acc(&mut b, 0, 100).unwrap();
    acc(&mut b, 120, 100).unwrap();
    b.halt(110, 150);
    b.check();
    assert_eq!(b.region_move(95, Some(20), 0, ON_TIME, UNHANDED), Ok(95));
    assert_eq!(at(&b, 95, 20), Err(Overlap::Booking));
    assert_eq!(b.region_move(111, Some(5), 0, ON_TIME, UNHANDED), Ok(150), "only the Stop region: moved past it");
}

// ---- The reviews' sequences ----

#[test]
fn rm_15_an_abandon_of_a_new_repeat_leaves_an_older_stopped_repeat_s_cap() {
    // Astra M1: R1 ended at 100; a new repeat at 150 is abandoned at its own start (the UHD reaches it through a first send that takes nothing). Fails on main: F3 raises R1 to 155
    // and the free span [100, 144) is refused.
    let mut b = armed();
    rep(&mut b, 0);
    b.halt(10, 100);
    rep(&mut b, 150);
    b.abandon(150, 70, 155);
    b.check();
    assert_eq!(at(&b, 100, 40), Ok(()), "the free span between the two repeats");
    assert_eq!(at(&b, 99, 5), Err(Overlap::Booking), "R1 still holds up to 100");
    assert_eq!(at(&b, 150, 3), Err(Overlap::Booking), "the abandoned repeat's Stop region [150, 155)");
    assert_eq!(at(&b, 155, 3), Ok(()));
}

#[test]
fn rm_15_neon_m1_an_abandon_of_a_new_repeat_with_a_finite_booking_between() {
    // Neon M1: R1 ended at 120, a finite booking [200, 304), a repeat at 400 abandoned at its start. Fails on main.
    let mut b = armed();
    rep(&mut b, 0);
    b.halt(100, 120);
    acc(&mut b, 200, 100).unwrap();
    rep(&mut b, 400);
    b.abandon(400, 398, 405);
    b.check();
    assert_eq!(at(&b, 350, 10), Ok(()));
    assert_eq!(b.region_move(401, Some(10), 0, ON_TIME, UNHANDED), Ok(405));
    assert_eq!(at(&b, 119, 5), Err(Overlap::Booking));
    assert_eq!(at(&b, 303, 5), Err(Overlap::Booking), "the finite booking keeps its region");
}

#[test]
fn rm_37_t5_a_pending_switch_after_two_halts_restores_no_coverage() {
    // Astra M2: the second halt lowers R to 110; the switch applied later adds nothing, so only R's [0, 110) holds. Fails on main (it holds [100, 160)).
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 50).unwrap();
    b.halt(80, 160);
    b.halt(90, 110);
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    assert_eq!(at(&b, 110, 40), Ok(()));
    assert_eq!(at(&b, 109, 5), Err(Overlap::Booking));
    assert_eq!(first_free(&b, 100), Some(110));
}

#[test]
fn rm_37_t2_a_switch_whose_halt_bound_is_at_or_before_its_boundary_adds_nothing() {
    // Neon plan M2 (the empty drop): the least bound 95 is below the boundary 100; R is lowered to it and the switch adds nothing. Fails on main (it adds [100, 160)).
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 50).unwrap();
    b.halt(80, 160);
    b.halt(90, 95);
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    assert_eq!(first_free(&b, 100), Some(100));
    assert_eq!(at(&b, 95, 5), Ok(()));
    assert_eq!(at(&b, 94, 5), Err(Overlap::Booking));
    assert_eq!(at(&b, 100, 10), Ok(()));
}

#[test]
fn rm_37_t3_a_switch_whose_repeat_left_settles_cancelled_beside_an_older_finite_region() {
    // Sol M2, Neon plan M2: 0/40 is halted (an ended region [0, 30)), a repeat at 50 takes a switch and is dropped, then the boundary. Nothing is live to end: the switch settles
    // `Cancelled` and 100 stays free; the older finite region is not mistaken for the repeat. Fails on main (it applies over nothing and holds [100, MAX)).
    let mut b = armed();
    acc(&mut b, 0, 40).unwrap();
    b.halt(10, 30);
    rep(&mut b, 50);
    sw(&mut b, 1, 100, 50).unwrap();
    b.drop_piece(50, None);
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Cancelled)]);
    assert_eq!(first_free(&b, 100), Some(100));
    assert_eq!(at(&b, 100, 10), Ok(()));
    assert_eq!(at(&b, 29, 5), Err(Overlap::Booking), "the finite region keeps its cap");
    assert_eq!(at(&b, 30, 5), Ok(()));
}

#[test]
fn rm_37_t3_prime_a_halt_before_the_boundary_with_no_playing_repeat_settles_applied_and_adds_nothing() {
    // Neon plan M2, Opus m1 (O1; out of grammar, the playing repeat was dropped): a halt at 60 with the bound 150 before the boundary: the switch settles `Applied` (as on main) and adds no
    // region, so [100, 150) is free where main held it (design Revision 3); the finite region is untouched.
    let mut b = armed();
    acc(&mut b, 0, 40).unwrap();
    b.halt(10, 30);
    rep(&mut b, 50);
    sw(&mut b, 1, 100, 50).unwrap();
    b.drop_piece(50, None);
    b.halt(60, 150);
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    assert_eq!(b.view(), (vec![(0, 30)], None));
    assert_eq!(at(&b, 100, 50), Ok(()));
    assert_eq!(at(&b, 29, 5), Err(Overlap::Booking));
    assert_eq!(at(&b, 30, 5), Ok(()));
}

#[test]
fn rm_37_t4_a_switch_never_takes_a_finite_ended_region_for_the_repeat() {
    // Neon plan M2 (decreasing halts and a short head booked between): the reach after the halts is 80, below the boundary; the short head [80, 105) is untouched.
    // Fails on main (it adds [100, 160)).
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 0).unwrap();
    b.halt(10, 160);
    b.halt(20, 80);
    acc(&mut b, 80, 10).unwrap();
    b.halt(85, 120);
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    assert_eq!(at(&b, 104, 5), Err(Overlap::Booking), "the short head keeps its front");
    assert_eq!(at(&b, 105, 5), Ok(()));
    assert_eq!(at(&b, 79, 1), Err(Overlap::Booking), "R keeps its cap 80");
}

#[test]
fn rm_37_t1_a_halt_at_the_boundary_start_settles_applied_and_leaves_the_stop_s_region_alone() {
    // Neon plan M2 (T1, owner-accepted change of Revision 3): a repeat at 100, its sent switch at boundary 100 (the Mock's `ideal` profile), a halt at 100 with the bound 105. The repeat is
    // cancelled into the Stop region [100, 105); the switch applies and adds no region of its own, so a timed booking in it moves to 105 (main refused it).
    let mut b = armed();
    rep(&mut b, 100);
    sw(&mut b, 1, 100, 100).unwrap();
    b.halt(100, 105);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    assert_eq!(first_free(&b, 100), Some(105));
    assert_eq!(b.view(), (vec![], Some((100, 105))));
    assert_eq!(b.region_move(100, Some(10), 0, ON_TIME, UNHANDED), Ok(105), "the Stop region alone holds it: a timed booking moves past it");
    assert_eq!(at(&b, 105, 5), Ok(()));
}

#[test]
fn rm_37_t7_a_switch_at_its_repeat_s_own_start_leaves_one_repeat() {
    // Neon M2a: the switch at the boundary 100 of a repeat that starts at 100 replaces it whole. Fails on main (two chains at start 100: dropping the repeat leaves the other).
    let mut b = armed();
    rep(&mut b, 100);
    sw(&mut b, 1, 100, 100).unwrap();
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    assert_eq!(first_free(&b, 100), None);
    b.drop_piece(100, None);
    assert_eq!(first_free(&b, 100), Some(100), "one repeat only");
    b.check();
}

#[test]
fn rm_37_t8_a_halt_just_after_the_boundary_start_leaves_one_region_for_both_repeats() {
    // Neon plan M2 (a guard: main answers the same): the repeat at 100 is ended at 106 by a halt at 101; the applied switch's repeat starts at 100 too, and the region that starts
    // there stands for it. The switch adds nothing, so `check` (one start, one region) holds.
    let mut b = armed();
    rep(&mut b, 100);
    sw(&mut b, 1, 100, 100).unwrap();
    b.halt(101, 106);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    assert_eq!(at(&b, 105, 5), Err(Overlap::Booking));
    assert_eq!(at(&b, 106, 5), Ok(()));
}

#[test]
fn rm_37_t9_two_successive_switches_end_each_repeat_and_leave_the_last_live() {
    // Sol M2: R0 ends at 100, R1 at 200, and the last repeat is a live chain: dropping it frees 200. A guard: main answers the same.
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 50).unwrap();
    b.advance(100);
    sw(&mut b, 2, 200, 150).unwrap();
    b.advance(200);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied), (ActionId(2), SwitchOutcome::Applied)]);
    assert_eq!(at(&b, 99, 5), Err(Overlap::Booking));
    assert_eq!(at(&b, 100, 5), Err(Overlap::Booking));
    assert_eq!(at(&b, 199, 1), Err(Overlap::Booking));
    assert_eq!(first_free(&b, 0), None, "the live repeat holds the rest");
    b.drop_piece(200, None);
    assert_eq!(first_free(&b, 0), Some(200), "regions up to 200 remain");
}

#[test]
fn rm_37_a_repeat_booked_after_a_halt_stays_when_the_switch_applies() {
    // A guard (passes on main). Design: the old repeat is the live one that starts at or before the boundary; one booked after the halt starts past it and stays live.
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 50).unwrap();
    b.halt(80, 160);
    rep(&mut b, 200);
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    assert_eq!(first_free(&b, 160), Some(160));
    assert_eq!(first_free(&b, 200), None, "the repeat booked after the halt is live");
}

#[test]
fn rm_37_t6_a_saturated_halt_leaves_no_repeat_playing_after_the_switch() {
    // Neon M2b: the repeat a saturated halt ended stays an ended region [0, MAX) and the switch adds no live chain, so a second switch is refused. Main differs, so it is not probed.
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 0).unwrap();
    b.halt_played(50, i64::MAX, i64::MAX);
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    assert_eq!(sw(&mut b, 2, 200, 100), Err(SwitchRefusal::NoPlayingRepeat));
    assert_eq!(first_free(&b, 100), None);
}

#[test]
fn rm_15_a_saturated_halt_leaves_ended_regions_ended() {
    let mut b = armed();
    rep(&mut b, 0);
    b.halt(10, i64::MAX);
    b.check();
    assert_eq!(sw(&mut b, 1, 100, 10), Err(SwitchRefusal::NoPlayingRepeat), "no repeat is live");
    assert_eq!(at(&b, 5, 1), Err(Overlap::Booking));
    b.prune(i64::MAX - 1);
    assert_eq!(at(&b, 5, 1), Err(Overlap::Booking), "kept");
    b.halt(20, 50);
    assert_eq!(at(&b, 50, 5), Ok(()), "a later halt lowers it");
    assert_eq!(at(&b, 49, 5), Err(Overlap::Booking));
}

#[test]
fn rm_15_transitions_aimed_inside_an_ended_region_change_nothing() {
    // Principle 11: a drop, an abandon, a close or a move aimed at a booking a halt reached leaves the record as it was, the move at its interior start too. Fails on main.
    let mut b = armed();
    acc(&mut b, 0, 100).unwrap();
    b.halt(10, 25);
    let before = b.clone();
    b.drop_piece(0, Some(100));
    assert_eq!(b, before, "drop at the start");
    b.drop_piece(10, Some(5));
    assert_eq!(b, before, "drop inside");
    b.end_finite(24);
    assert_eq!(b, before, "abandon at 24");
    b.end_finite(10);
    assert_eq!(b, before, "abandon at 10");
    assert_eq!(b.close(100), None);
    assert_eq!(b.close(25), None);
    assert_eq!(b, before, "close");
    assert_eq!(b.move_start(0, 600, Some(100), FITS), Err(MoveRefusal::Overlap));
    assert_eq!(b.move_start(10, 600, Some(10), FITS), Err(MoveRefusal::Overlap), "an interior start");
    assert_eq!(b.move_untimed(10, 600, Some(10), FITS), Err(MoveRefusal::Overlap));
    assert_eq!(b, before, "moves");
    cap(&b, 25);
}

#[test]
fn rm_14_a_start_nothing_holds_is_moved_as_a_pruned_head_is() {
    // A joined piece past a cap is a start no region holds: it moves as a head a prune or a halt left (main refuses it as a non-head). Fails on main.
    let mut b = armed();
    acc(&mut b, 0, 100).unwrap();
    acc(&mut b, 100, 100).unwrap();
    b.halt(50, 60);
    assert_eq!(b.move_start(100, 300, Some(100), FITS), Ok(()));
    b.check();
    assert_eq!(at(&b, 299, 5), Err(Overlap::Booking), "the moved booking holds [300, 404)");
    assert_eq!(at(&b, 250, 10), Ok(()));
    assert_eq!(at(&b, 59, 5), Err(Overlap::Booking), "the cap 60 stays");
    assert_eq!(at(&b, 60, 5), Ok(()));
}

#[test]
fn rm_14_a_refused_move_restores_the_head_chain_at_its_place() {
    // Neon plan M3: the rollback restores the head's chain where it was, for a multi-piece chain (rewritten in place) and a single-piece one (removed and put back): the whole
    // record is equal, order included. A guard: main restores the whole list.
    let mut b = armed();
    acc(&mut b, 0, 50).unwrap();
    acc(&mut b, 50, 50).unwrap();
    acc(&mut b, 1_000, 50).unwrap();
    acc(&mut b, 1_050, 50).unwrap();
    acc(&mut b, 2_000, 100).unwrap();
    let before = b.clone();
    assert_eq!(b.move_start(1_000, 10, Some(50), FITS), Err(MoveRefusal::Overlap));
    assert_eq!(b, before, "the middle chain, of two pieces");
    assert_eq!(b.move_start(2_000, 10, Some(100), FITS), Err(MoveRefusal::Overlap));
    assert_eq!(b, before, "the last chain, of one piece");
}

#[test]
fn rm_15_end_finite_skips_a_repeat() {
    // Neon minor 3: the owner's finite abandon never splits a live repeat. Fails on main (the repeat ends at 50 and no switch is accepted).
    let mut b = armed();
    rep(&mut b, 0);
    let before = b.clone();
    b.end_finite(50);
    assert_eq!(b, before);
    assert_eq!(sw(&mut b, 1, 100, 10), Ok(()), "the repeat still plays");
    b.drop_piece(0, None);
    assert_eq!(first_free(&b, 0), Some(0));
}

#[test]
fn rm_15_a_finite_abandon_never_takes_an_ended_repeat_for_the_booking_it_ends() {
    // A guard (passes on main). N99-03 of the frozen patch: a repeat a halt stopped and one a switch ended are ended regions; an abandon of the finite booking behind them takes no join and finds only it.
    let mut b = armed();
    rep(&mut b, 0);
    b.halt(50, 70);
    acc(&mut b, 80, 220).unwrap();
    b.end_finite(300);
    assert_eq!(at(&b, 300, 10), Err(Overlap::Booking), "the abandoned booking takes no join");
    assert!(!b.continuation_open(300, 0, ON_TIME));
    let mut c = armed();
    rep(&mut c, 0);
    sw(&mut c, 1, 100, 50).unwrap();
    c.advance(100);
    c.halt(150, 155);
    acc(&mut c, 200, 100).unwrap();
    c.end_finite(300);
    c.check();
    assert_eq!(at(&c, 300, 10), Err(Overlap::Booking));
    assert!(!c.continuation_open(300, 0, ON_TIME));
}

#[test]
fn rm_16_an_abandon_below_a_later_ended_region_keeps_the_stream_busy_and_the_region_whole() {
    // A guard (passes on main). Neon M1 of the frozen patch (round 6) and Neon plan M3: `abandon` leaves the regions that start at or after its first free sample, their ledger pieces and the value rule.
    let mut b = armed();
    rep(&mut b, 0);
    b.book(None);
    b.halt(100, 200);
    b.stop(200);
    generated(&mut b, 300, 300);
    b.book(Some(600));
    b.halt(320, 350);
    b.stop(350);
    let held = b.held_bytes(0);
    assert!(held > 0);
    b.abandon(100, 100, 105);
    b.check();
    assert_eq!(b.stageable(105), Err(ezsdr_radio::staging::Refusal::TxBusy { until: Until::At(350) }));
    assert_eq!(at(&b, 300, 10), Err(Overlap::Booking), "the later region is whole");
    assert_eq!(at(&b, 349, 5), Err(Overlap::Booking));
    assert_eq!(at(&b, 350, 5), Ok(()));
    assert_eq!(b.held_bytes(0), held, "its piece stays");
    assert_eq!(at(&b, 105, 5), Ok(()), "the abandoned repeat's footprint ends at 105");
    assert_eq!(at(&b, 104, 5), Err(Overlap::Booking));
}

#[test]
fn rm_15_a_prune_drops_ended_regions_at_their_front_and_a_switch_s_ended_repeat_too() {
    // A guard (passes on main).
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 50).unwrap();
    b.advance(100);
    b.check();
    b.prune(99);
    assert_eq!(at(&b, 99, 1), Err(Overlap::Booking), "the ended repeat holds up to 100");
    b.prune(100);
    b.check();
    assert_eq!(first_free(&b, 100), None, "the live repeat holds everything from 100");
    assert_eq!(at(&b, 99, 1), Err(Overlap::Booking), "the new repeat's start is 100 and the new repeat meets any front past it");
    b.drop_piece(100, None);
    assert_eq!(first_free(&b, 0), Some(0), "the ended repeat is gone");
}

// ---- remove_head ----

#[test]
fn rm_15_a_drop_after_a_prune_keeps_the_pieces_the_prune_thinned() {
    // Neon plan M1: prune(60) thins the joined points to [100]; the head 0/50 is dropped with its booked length 50 and the piece [50, 100) stays. A guard: main restarts at 50.
    let mut b = armed();
    acc(&mut b, 0, 50).unwrap();
    acc(&mut b, 50, 50).unwrap();
    acc(&mut b, 100, 50).unwrap();
    b.prune(60);
    b.drop_piece(0, Some(50));
    b.check();
    assert_eq!(at(&b, 60, 5), Err(Overlap::Booking), "the piece [50, 100) is held");
    assert_eq!(at(&b, 10, 5), Ok(()), "the dropped head's region is free");
    // (#146 B1.8) the survivor [50, 150) keeps its point 100 and its front 154, and takes no join: both are free only if the point was lost with the head.
    assert_eq!(first_free(&b, 150), Some(154));
    assert_eq!(at(&b, 150, 50), Err(Overlap::Booking));
}

#[test]
fn rm_15_a_drop_with_a_length_past_the_first_join_point_removes_the_head_whole() {
    // Fable M2: the head is 0/50 with the next piece at 50; a drop that names the length 80 removes the head and keeps the piece [50, 100). Fails on main (the chain restarts at 80
    // and the piece is lost).
    let mut b = armed();
    acc(&mut b, 0, 50).unwrap();
    acc(&mut b, 50, 50).unwrap();
    acc(&mut b, 100, 50).unwrap();
    b.drop_piece(0, Some(80));
    b.check();
    assert_eq!(at(&b, 60, 5), Err(Overlap::Booking), "the piece [50, 100) is held");
    assert_eq!(at(&b, 10, 5), Ok(()));
}

// ---- RM-41's ledger stays apart from the chains ----

#[test]
fn rm_41_an_ended_region_s_front_never_moves_a_ledger_piece() {
    // A guard (passes on main). A generated short head [100, 110) halted below its own front (gap 3000): the region is [100, 3110), the ledger piece is cut at the bound (the two differ). The ledger reads
    // starts and ends alone, never an ended region.
    let mut b = armed_with(3_000);
    generated(&mut b, 100, 10);
    b.halt(105, 107);
    b.check();
    assert_eq!(at(&b, 3_109, 5), Err(Overlap::Booking), "the region reaches the head's own front");
    assert_eq!(b.held_bytes(0), W * 7 + ezsdr_radio::staging::BOOKING_CHARGE, "the piece is cut at the bound 107");
    b.halt_played(104, 106, 104);
    assert_eq!(b.held_bytes(0), W * 6 + ezsdr_radio::staging::BOOKING_CHARGE);
    assert_eq!(at(&b, 3_109, 5), Err(Overlap::Booking), "and the region keeps its floor");
}

#[test]
fn rm_37_t5b_a_later_halt_with_the_larger_bound_does_not_raise_what_the_first_left() {
    // The first halt's bound 110 lowers R; the second halt's 160 does not raise it. The switch applied later adds nothing: R's [0, 110) is the one region.
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 50).unwrap();
    b.halt(80, 110);
    b.halt(90, 160);
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    assert_eq!(b.view().0, [(0, 110)]);
    assert_eq!(first_free(&b, 100), Some(110));
}

#[test]
fn rm_15_a_halt_below_an_ended_region_s_start_removes_the_region() {
    // Out of grammar (a later halt's bound is below an earlier region's start): the lowered front would be empty, so the region leaves and its samples are free.
    let mut b = armed();
    rep(&mut b, 100);
    b.halt(110, 150);
    assert_eq!(b.view().0, [(100, 150)]);
    b.halt(10, 20);
    b.check();
    assert_eq!(b.view().0, []);
    assert_eq!(at(&b, 100, 10), Ok(()));
}

#[test]
fn rm_16_first_free_passes_an_ended_region_alone() {
    // A guard (passes on main). The one ended region [0, 95) a halt left holds every sample in it, and `first_free` leaves it at its front.
    let mut b = armed();
    rep(&mut b, 0);
    b.halt(50, 95);
    assert_eq!(b.view().0, [(0, 95)]);
    assert_eq!((first_free(&b, 0), first_free(&b, 30), first_free(&b, 94), first_free(&b, 95)), (Some(95), Some(95), Some(95), Some(95)));
}

#[test]
fn rm_15_a_second_halt_leaves_the_regions_the_first_left_a_switch_added_nothing_to() {
    // Astra M1 (A1, owner-accepted change of Revision 3): MockRadio calls `settle_unresolved` at every Stop and goes on booking. The Manifest write settles the sent switch under the first Stop and
    // adds no region: R keeps [0, 150), and a second Stop below the boundary changes nothing, so a timed booking at 100 stays there and is refused, as after one Stop (main moved it to 150).
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 10).unwrap();
    b.halt_played(50, 150, 145);
    b.settle_unresolved();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    assert_eq!(b.view(), (vec![(0, 150)], None));
    b.halt_played(50, 150, 145);
    b.check();
    assert_eq!(b.view(), (vec![(0, 150)], None));
    assert_eq!(b.region_move(100, Some(10), 0, ON_TIME, UNHANDED), Ok(100));
    assert_eq!(at(&b, 100, 10), Err(Overlap::Booking), "and the booking there is refused, as after one Stop");
}

#[test]
fn rm_15_neon_m1_a_second_stop_with_the_larger_bound_leaves_the_first_one_s_cap() {
    // Neon M1 (N1): the second Stop's bound 180 does not raise R's [0, 150) (it cancelled nothing live): 150 is free. Main held [80, 180) here (#147's class).
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 10).unwrap();
    b.halt_played(50, 150, 145);
    b.settle_unresolved();
    b.halt_played(80, 180, 145);
    b.check();
    assert_eq!(b.view(), (vec![(0, 150)], None));
    assert_eq!(first_free(&b, 100), Some(150));
    assert_eq!(at(&b, 150, 10), Ok(()));
}

#[test]
fn rm_15_neon_m1_twin_an_abandon_after_a_second_lower_halt_keeps_the_lower_cap() {
    // Neon M1's abandon twin (N1', out of grammar: a decreasing bound): R is lowered to 102 and the abandon of the repeat at 100 leaves it there; [102, 105) is free (main: F3 raised it).
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 10).unwrap();
    b.halt(50, 150);
    b.halt(60, 102);
    b.settle_unresolved();
    b.abandon(100, 50, 0);
    b.check();
    assert_eq!(b.view().0, [(0, 102)]);
    assert_eq!(at(&b, 102, 3), Ok(()));
}

#[test]
fn rm_37_neon_m4a_a_pruned_drop_under_a_halt_leaves_one_chain() {
    // Neon M4a (N4a, out of grammar: the playing repeat is dropped): the switch applies under a halt after a prune thinned the join point it would have started at. It adds no region, so
    // the head's drop restarts the chain at 100 and `check` holds (main: two chains at 100).
    let mut b = armed();
    rep(&mut b, 0);
    b.switch(ActionId(1), 100, 10, true, Carried::Unissued).unwrap();
    b.issued(ActionId(1));
    b.drop_piece(0, None);
    b.halt(60, 200);
    acc(&mut b, 65, 35).unwrap();
    acc(&mut b, 100, 40).unwrap();
    acc(&mut b, 140, 40).unwrap();
    b.prune(110);
    b.carried(ActionId(1), Carried::Unknown);
    b.drop_piece(65, Some(35));
    b.check();
    assert_eq!(settled(&mut b).len(), 1);
}

#[test]
fn rm_37_neon_m4b_a_later_halt_after_the_switch_leaves_a_chain_not_a_stop_region() {
    // Neon M4b (N4b, out of grammar): the switch adds nothing at 144, so the later halt (110, 200) cuts the chain [100, 144) only and the booking at 150 is accepted (main refused it).
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 10).unwrap();
    b.drop_piece(0, None);
    b.halt(60, 250);
    acc(&mut b, 65, 35).unwrap();
    acc(&mut b, 100, 40).unwrap();
    b.advance(100);
    b.halt(110, 200);
    b.check();
    assert_eq!(at(&b, 150, 10), Ok(()));
}

#[test]
fn rm_37_neon_m4c_a_switch_under_a_halt_adds_no_region_past_an_adjacent_chain() {
    // Neon M4c (N4c, out of grammar): the chain 100/40 keeps its [100, 144) and the switch adds [144, 250) no more (main held it).
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 10).unwrap();
    b.drop_piece(0, None);
    b.halt(60, 250);
    acc(&mut b, 100, 40).unwrap();
    b.advance(100);
    b.check();
    assert_eq!(b.view().0, [(100, 144)]);
    assert_eq!(at(&b, 144, 10), Ok(()));
}

#[test]
fn rm_37_t2b_a_live_repeat_booked_after_two_halts_is_not_the_halted_switch_s_predecessor() {
    // Astra M2, Neon M1: the switch has no reach left (95 <= 100); the repeat booked at 95 after the halts is live and stays, so nothing is free from 100 on. Fails on 80bb1078 (it was removed).
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 50).unwrap();
    b.halt(80, 160);
    b.halt(90, 95);
    rep(&mut b, 95);
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    assert_eq!(first_free(&b, 100), None);
    assert_eq!(first_free(&b, 95), None);
    assert_eq!(at(&b, 100, 10), Err(Overlap::Booking));
    // The live repeat is still one chain from 95: dropping it frees 95 (a switch that removed it would leave `[95, 100)` and a chain at 100 behind).
    b.drop_piece(95, None);
    b.check();
    assert_eq!(first_free(&b, 95), Some(95));
    assert_eq!(b.view().0, [(0, 95)]);
}

#[test]
fn rm_37_t2c_a_live_repeat_booked_at_the_boundary_after_two_halts_stays_live() {
    // Neon M1 (its sequence): halt(60,160), halt(70,80), then a repeat at 100 (free past 80); the switch at 100 applies with reach 80: nothing is added and the repeat stays live.
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 50).unwrap();
    b.halt(60, 160);
    b.halt(70, 80);
    rep(&mut b, 100);
    b.advance(100);
    b.check();
    assert_eq!(first_free(&b, 100), None);
    assert_eq!(sw(&mut b, 2, 200, 100), Ok(()), "the repeat at 100 plays: a switch takes it");
}

#[test]
fn rm_37_t3b_a_switch_whose_repeat_moved_past_its_boundary_settles_cancelled() {
    // I147-04's killer (Neon): no halt; the repeat the switch replaces was moved at dispatch to 150, past the boundary 100: it is not the switch's predecessor, so the switch settles cancelled
    // and the moved repeat stays live.
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 50).unwrap();
    b.move_start(0, 150, None, FITS).unwrap();
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Cancelled)]);
    assert_eq!(first_free(&b, 150), None);
    assert_eq!(first_free(&b, 100), Some(100));
}

#[test]
fn rm_37_t3p_a_switch_applied_under_a_halt_adds_no_region_at_a_join_point_of_a_chain() {
    // Astra (T3' extension; out of grammar): the repeat is dropped and a Stop (60, 150) leaves nothing, so a finite booking 65/35 and a booking 100/40 joined behind it are accepted; the switch
    // (boundary 100) then applies at the join point 100. It adds no region, so the chain that restarts at 100 when its head is dropped is the only region there (`check`: one start, one region).
    let mut b = armed();
    rep(&mut b, 0);
    sw(&mut b, 1, 100, 10).unwrap();
    b.drop_piece(0, None);
    b.halt(60, 150);
    acc(&mut b, 65, 35).unwrap();
    acc(&mut b, 100, 40).unwrap();
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)]);
    b.drop_piece(65, Some(35));
    b.check();
    assert_eq!(b.view().0, [(100, 144)]);
}

#[test]
fn rm_15_a_repeat_that_starts_at_the_last_sample_is_refused() {
    // Astra: a repeat at `i64::MAX` has an empty region (its front is its start), so it meets nothing and a second one would share its start. No Provider passes one (TM-8 refuses it at receipt); the
    // record refuses it too.
    let mut b = armed();
    assert_eq!(b.accept(i64::MAX, None, 0, ON_TIME, UNHANDED, Receipt::input()), Err(Overlap::Booking));
    assert_eq!(b.accept(i64::MAX, None, 0, ON_TIME, UNHANDED, Receipt::input()), Err(Overlap::Booking));
    b.check();
    assert_eq!(b.view().0, []);
}

#[test]
fn rm_15_neon_m3_no_caller_gives_a_repeat_the_empty_region_at_the_last_sample() {
    // Neon M3, Opus m7: `accept`, `move_start`, `move_untimed` and `place` all go through `predicted_front`, which refuses a repeat at `i64::MAX` (its region would be empty and share its start).
    let mut b = armed();
    rep(&mut b, 0);
    assert_eq!(b.move_start(0, i64::MAX, None, FITS), Err(MoveRefusal::Overlap));
    assert_eq!(b.move_untimed(0, i64::MAX, None, FITS), Err(MoveRefusal::Overlap));
    assert_eq!(b.place(i64::MAX, None, 0, ON_TIME, UNHANDED), None);
    b.check();
    assert_eq!(b.view().0, [(0, i64::MAX)], "the one repeat stays where it was");
}

#[test]
fn rm_37_neon_m1_a_switch_boundary_at_the_last_sample_is_refused_wherever_it_is_taken() {
    // Neon m1: a boundary at `i64::MAX` would start an empty repeat there (`check`: a chain is empty). `Record::switch` refuses it, `repeat_boundary` never gives it, and `move_switch` ignores it.
    let mut b = armed();
    rep(&mut b, 0);
    assert_eq!(b.switch(ActionId(1), i64::MAX, 0, true, Carried::Sent), Err(SwitchRefusal::TimeOverflow));
    assert_eq!(ezsdr_radio::staging::repeat_boundary(0, 1, i64::MAX), None);
    assert_eq!(ezsdr_radio::staging::repeat_boundary(0, 1, i64::MAX - 1), Some(i64::MAX - 1));
    sw(&mut b, 1, 100, 0).unwrap();
    b.move_switch(ActionId(1), i64::MAX);
    b.advance(100);
    b.check();
    assert_eq!(settled(&mut b), [(ActionId(1), SwitchOutcome::Applied)], "the switch kept its boundary 100");
    assert_eq!(b.view().0, [(0, 100), (100, i64::MAX)]);
}
