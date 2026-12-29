//! #153 (design note rev 3): dispatch moves refuse a burst whose moved end leaves the transmit
//! clock, the dispatch guard keeps Drop/PlanViolation, and an abandon past the last representable
//! tick saturates. The dispatch rigs book on time under the rig's clock at a positive origin
//! (3 ms), then swap both the stream's and the owner's clock to the boundary clock the test needs,
//! as b2.rs does, and swap back before the next burst plays.

use super::e1::{MS, at, rig_at};
use super::*;
use ezsdr_radio::staging::DeviceEnd;

/// Swaps the stream's registered clock and the owner's clock to `clock`, together.
fn set_clock(core: &Core, tx: &mut Tx, clock: Clock) -> Option<Clock> {
    let old = lock(&core.streams).stream_mut(stream_key(Dir::Tx, 0)).clock.replace(clock);
    tx.clock = Some(clock);
    old
}

fn host_events(rig: &SwitchRig) -> Vec<ezsdr_kernel::event::Event> {
    rig.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0))
}

/// The `tx_burst` rows this reason wrote.
fn rows_with_reason(core: &Core, reason: &str) -> usize {
    lock(&core.rec).rejected.iter().filter(|row| row["kind"] == "tx_burst" && row["reason"].as_str() == Some(reason)).count()
}

fn stageable_before_booked_end(rig: &SwitchRig, end_sample: i64) {
    let end = rig.clock.instant(end_sample);
    let streams = lock(&rig.core.streams);
    let record = &streams.stream(stream_key(Dir::Tx, 0)).book.record;
    assert!(record.stageable(end - 1).is_err(), "the refused burst's booked end still counts for values before {}", end - 1);
    assert!(record.stageable(end).is_ok(), "at its booked end the value rule is free");
}

fn no_sends(rig: &SwitchRig, what: &str) {
    assert!(!rig.device.calls().iter().any(|call| call.starts_with("tx_send ")), "{what}: a send was made: {:?}", rig.device.calls());
}

fn plays_after_swap_back(rig: &mut SwitchRig, from_ms: i64, waves: &[usize], what: &str) {
    set_clock(&rig.core, &mut rig.tx, rig.clock);
    let before = sends(&rig.device).len();
    let rejected = lock(&rig.core.rec).rejected.len();
    for (n, &wave) in waves.iter().enumerate() {
        book_burst(&mut rig.control, &rig.core, 10 + n as u64, rig.clock, 0, &rig.waves[wave], false, LatePolicy::DropAndFlag);
    }
    drain_tx(&mut rig.tx);
    assert_eq!(lock(&rig.core.rec).rejected.len(), rejected, "{what}: the next booking was accepted");
    run(rig, from_ms, from_ms + 4);
    assert!(sends(&rig.device).len() > before, "{what}: the next burst plays: {:?}", rig.device.calls());
}

#[test]
fn ur_21_an_untimed_dispatch_move_whose_end_leaves_the_clock_is_refused() {
    // Rig clock (3 ms origin, 200 ticks a sample): burst 0..7 booked on time. Swapped to n = 2^60
    // with now = 0: window_cut = ceil(2_000_000 / 2^60) = 1, start 0 < 1 dispatches, bound 1, moved end 8,
    // T(8) = 8 * 2^60 = 2^63 = 9223372036854775808, one past i64::MAX. Untimed: COMMAND_REJECTED only.
    let mut rig = rig_at(3 * MS, vec![ramp(5, 7), ramp(6, 200)]);
    book_untimed(&mut rig.control, &rig.core, 1, rig.clock, 0, &rig.waves[0], false, LatePolicy::DropAndFlag);
    assert!(lock(&rig.core.rec).rejected.is_empty(), "booked on time: {:?}", lock(&rig.core.rec).rejected);
    drain_tx(&mut rig.tx);
    assert_eq!(held_keys(&rig.tx), [0]);
    let _ = host_events(&rig);
    set_clock(&rig.core, &mut rig.tx, Clock { origin: 0, n: 1 << 60, ..rig.clock });
    assert!(rig.tx.step());
    let events = host_events(&rig);
    let reason = "UR-21: the burst time overflows the transmit clock: the moved end is root tick 9223372036854775808";
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "an untimed refusal has no TIME_ERROR: {events:?}");
    let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(rejected.len(), 1, "{events:?}");
    assert_eq!(rejected[0].payload["action"], 1);
    assert_eq!(rejected[0].payload["reason"], reason);
    assert_eq!(rows_with_reason(&rig.core, reason), 1, "{:?}", lock(&rig.core.rec).rejected);
    assert!(held_keys(&rig.tx).is_empty(), "the refused head is gone: {:?}", held_keys(&rig.tx));
    stageable_before_booked_end(&rig, 7);
    no_sends(&rig, "untimed refusal");
    assert_eq!(rows_with_reason(&rig.core, reason), 1);
    plays_after_swap_back(&mut rig, 0, &[1], "untimed refusal");
    assert_eq!(rows_with_reason(&rig.core, reason), 1, "the next booking was accepted");
}

#[test]
fn ur_21_a_timed_dispatch_move_whose_end_leaves_the_clock_is_refused() {
    // Same arithmetic as the untimed case, under SendAsapAndFlag: TIME_ERROR { refused } and COMMAND_REJECTED.
    let mut rig = rig_at(3 * MS, vec![ramp(5, 7), ramp(6, 200)]);
    book_burst(&mut rig.control, &rig.core, 1, rig.clock, 0, &rig.waves[0], false, LatePolicy::SendAsapAndFlag);
    assert!(lock(&rig.core.rec).rejected.is_empty(), "booked on time: {:?}", lock(&rig.core.rec).rejected);
    drain_tx(&mut rig.tx);
    assert_eq!(held_keys(&rig.tx), [0]);
    let _ = host_events(&rig);
    set_clock(&rig.core, &mut rig.tx, Clock { origin: 0, n: 1 << 60, ..rig.clock });
    assert!(rig.tx.step());
    let events = host_events(&rig);
    let reason = "UR-21: the burst time overflows the transmit clock: the moved end is root tick 9223372036854775808";
    let errors: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
    assert_eq!(errors.len(), 1, "{events:?}");
    assert_eq!(errors[0].payload["outcome"], "refused", "{events:?}");
    let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(rejected.len(), 1, "{events:?}");
    assert_eq!(rejected[0].payload["action"], 1);
    assert_eq!(rejected[0].payload["reason"], reason);
    assert_eq!(rows_with_reason(&rig.core, reason), 1, "{:?}", lock(&rig.core.rec).rejected);
    assert!(held_keys(&rig.tx).is_empty(), "the refused head is gone: {:?}", held_keys(&rig.tx));
    stageable_before_booked_end(&rig, 7);
    no_sends(&rig, "timed refusal");
    plays_after_swap_back(&mut rig, 0, &[1], "timed refusal");
}

#[test]
fn ur_21_a_dispatch_move_to_the_last_representable_end_is_kept() {
    // Length 6 moved 0 -> 1 ends at sample 7, T(7) = 7 * 2^60 = 8070450532247928832 <= i64::MAX;
    // T(8) is out. The move is kept (held at 1) and the burst plays after the clock is swapped back.
    let mut rig = rig_at(3 * MS, vec![ramp(5, 6)]);
    book_untimed(&mut rig.control, &rig.core, 1, rig.clock, 0, &rig.waves[0], false, LatePolicy::DropAndFlag);
    drain_tx(&mut rig.tx);
    let _ = host_events(&rig);
    set_clock(&rig.core, &mut rig.tx, Clock { origin: 0, n: 1 << 60, ..rig.clock });
    assert!(rig.tx.step());
    assert_eq!(held_keys(&rig.tx), [1], "the move to 1 is kept: {:?}", held_keys(&rig.tx));
    assert!(host_events(&rig).is_empty(), "no TIME_ERROR and no refusal for an untimed move");
    assert!(lock(&rig.core.rec).rejected.is_empty(), "{:?}", lock(&rig.core.rec).rejected);
    set_clock(&rig.core, &mut rig.tx, rig.clock);
    run(&mut rig, 0, 4);
    assert!(!sends(&rig.device).is_empty(), "the moved burst plays after the clock is swapped back: {:?}", rig.device.calls());
}

#[test]
fn ur_21_a_dispatch_move_past_a_joined_piece_whose_end_leaves_the_clock_is_refused() {
    // On the rig clock n = 32768 (200e6 / 32768 S/s, origin 0): H (33 samples) at 13 is untimed and on
    // time (13 * 32768 = 425 984 >= the 400 000-tick device lead); P (40) at 46 joins it (join deadline
    // 46 * 32768 - 400 000 - 600 000 = 507 328 > 0). Swapped to origin = -13 * 2^57, n = 2^57, now = 0:
    // decided = 0, decision sample 13, current = ceil((0 + 400 000 + 13 * 2^57) / 2^57) = 14, window_cut = 14,
    // so H at 13 dispatches and moves to bound 14. The walk passes P (key 46, front 46 + 40 + 4 = 90)
    // first: bound 14 fronts at 14 + 33 + 4 = 51, which meets P's 90, so the next candidate is 90 whose
    // 33-sample end is 123, T(123) = (123 - 13) * 2^57 = 110 * 2^57, over i64::MAX. P stays held and plays
    // after the clock is swapped back.
    let mut rig = switch_rig_on(vec![ramp(5, 33), ramp(6, 40)], Vec::new(), 32_768);
    book_untimed(&mut rig.control, &rig.core, 1, rig.clock, 13, &rig.waves[0], false, LatePolicy::DropAndFlag);
    book_burst(&mut rig.control, &rig.core, 2, rig.clock, 46, &rig.waves[1], false, LatePolicy::DropAndFlag);
    assert!(lock(&rig.core.rec).rejected.is_empty(), "H and P book: {:?}", lock(&rig.core.rec).rejected);
    drain_tx(&mut rig.tx);
    assert_eq!(held_keys(&rig.tx), [13, 46]);
    let _ = host_events(&rig);
    let n = 1_i64 << 57;
    set_clock(&rig.core, &mut rig.tx, Clock { origin: -13 * n, n, ..rig.clock });
    assert!(rig.tx.step());
    let tick = 110_i128 << 57;
    let reason = format!("UR-21: the burst time overflows the transmit clock: the moved end is root tick {tick}");
    let events = host_events(&rig);
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "untimed: {events:?}");
    let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(rejected.len(), 1, "{events:?}");
    assert_eq!(rejected[0].payload["action"], 1);
    assert_eq!(rejected[0].payload["reason"], reason.as_str());
    assert_eq!(held_keys(&rig.tx), [46], "the joined piece remains held: {:?}", held_keys(&rig.tx));
    assert_eq!(rows_with_reason(&rig.core, &reason), 1, "{:?}", lock(&rig.core.rec).rejected);
    no_sends(&rig, "joined refusal");
    set_clock(&rig.core, &mut rig.tx, rig.clock);
    run(&mut rig, 0, 4);
    assert!(!sends(&rig.device).is_empty(), "P plays after the refusal: {:?}", rig.device.calls());
}

#[test]
fn rm_14_burst_fits_clock_cases() {
    let (_core, _device, _time, _events, clock, _tx, _guard) = txp_rig(None, 2_000);
    let clock = Clock { origin: 0, n: 1 << 60, ..clock };
    assert_eq!(super::super::clock_fits(clock, 0, Some(7)), Ok(()), "7 * 2^60 fits, the last representable end");
    assert_eq!(super::super::clock_fits(clock, 0, Some(8)), Err(1_i128 << 63), "8 * 2^60 = 2^63 is out");
    assert_eq!(super::super::clock_fits(clock, 1, Some(7)), Err(1_i128 << 63), "the moved end 8 is out");
    assert_eq!(super::super::clock_fits(clock, i64::MAX, Some(1)), Err((i128::from(i64::MAX) + 1) * i128::from(1_i64 << 60)), "start + len overflow is out and names the i128 end tick");
    assert_eq!(super::super::clock_fits(clock, 7, None), Ok(()), "a repeat checks its start only");
    assert_eq!(super::super::clock_fits(clock, 8, None), Err(1_i128 << 63), "a repeat's out start names its own tick");
}

/// Books a one-sample burst at 0 under the rig clock (3 ms origin), swaps to `n = i64::MAX` with now = 1:
/// decided = 1, decision sample 1, T(1) = i64::MAX; T(1) + lead overflows. In i128 the bound is
/// ceil((MAX + 400_000) / MAX) = 2, the moved end is 3, T(3) = 3 * MAX = 27670116110564327421.
fn guard_rig(untimed: bool, policy: LatePolicy) -> SwitchRig {
    let mut rig = rig_at(3 * MS, vec![ramp(5, 1), ramp(6, 200)]);
    if untimed {
        book_untimed(&mut rig.control, &rig.core, 1, rig.clock, 0, &rig.waves[0], false, policy);
    } else {
        book_burst(&mut rig.control, &rig.core, 1, rig.clock, 0, &rig.waves[0], false, policy);
    }
    assert!(lock(&rig.core.rec).rejected.is_empty(), "booked on time: {:?}", lock(&rig.core.rec).rejected);
    drain_tx(&mut rig.tx);
    assert_eq!(held_keys(&rig.tx), [0]);
    let _ = rig.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    set_clock(&rig.core, &mut rig.tx, Clock { origin: 0, n: i64::MAX, ..rig.clock });
    at(&rig, 1);
    rig
}

#[test]
fn ur_21_dispatch_start_refuses_a_burst_whose_dispatch_bound_leaves_the_clock() {
    let mut rig = guard_rig(false, LatePolicy::SendAsapAndFlag);
    assert!(rig.tx.step());
    let events = host_events(&rig);
    let tick = 3_i128 * i128::from(i64::MAX);
    let reason = format!("UR-21: the burst time overflows the transmit clock: the moved end is root tick {tick}");
    let errors: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
    assert_eq!(errors.len(), 1, "{events:?}");
    assert_eq!(errors[0].payload["outcome"], "refused");
    let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(rejected.len(), 1, "{events:?}");
    assert_eq!(rejected[0].payload["action"], 1);
    assert_eq!(rejected[0].payload["reason"], reason.as_str());
    assert_eq!(rows_with_reason(&rig.core, &reason), 1, "{:?}", lock(&rig.core.rec).rejected);
    assert!(held_keys(&rig.tx).is_empty(), "{:?}", held_keys(&rig.tx));
    stageable_before_booked_end(&rig, 1);
    no_sends(&rig, "guard refusal");
    plays_after_swap_back(&mut rig, 1, &[1], "guard refusal");
}

#[test]
fn ur_21_dispatch_start_refuses_an_untimed_burst_whose_dispatch_bound_leaves_the_clock() {
    let mut rig = guard_rig(true, LatePolicy::DropAndFlag);
    assert!(rig.tx.step());
    let events = host_events(&rig);
    let tick = 3_i128 * i128::from(i64::MAX);
    let reason = format!("UR-21: the burst time overflows the transmit clock: the moved end is root tick {tick}");
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "untimed: {events:?}");
    let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(rejected.len(), 1, "{events:?}");
    assert_eq!(rejected[0].payload["action"], 1);
    assert_eq!(rejected[0].payload["reason"], reason.as_str());
    assert_eq!(rows_with_reason(&rig.core, &reason), 1, "{:?}", lock(&rig.core.rec).rejected);
    assert!(held_keys(&rig.tx).is_empty());
    no_sends(&rig, "untimed guard refusal");
    plays_after_swap_back(&mut rig, 1, &[1], "untimed guard refusal");
}

#[test]
fn ur_21_a_dispatch_start_whose_decision_sample_tick_leaves_the_clock_is_refused() {
    // The decision sample's index fits (1) but its root tick does not: origin 2, n = i64::MAX, now = 3.
    // decided = 3, decision sample 1, T(1) = 2 + MAX is out of range; the refusal is the clock-range one.
    // The head's target is far before the decision sample so start_outcome's policy decision overflows on it.
    let (core, device, time, events, clock, mut tx, _guard) = txp_rig(None, 2_000);
    let mut burst = txp_burst(&clock, 0, 1, false, LatePolicy::DropAndFlag);
    burst.k = -(1_i64 << 60);
    burst.untimed = true;
    txp_give(&mut tx, burst);
    set_clock(&core, &mut tx, Clock { origin: 2, n: i64::MAX, ..clock });
    device_at(&core, &time, &device, 3);
    assert!(tx.step());
    let events = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let tick = 2_i128 + 3_i128 * i128::from(i64::MAX);
    let reason = format!("UR-21: the burst time overflows the transmit clock: the moved end is root tick {tick}");
    let rejected: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
    assert_eq!(rejected.len(), 1, "{events:?}");
    assert_eq!(rejected[0].payload["reason"], reason.as_str(), "{events:?}");
    assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "untimed: {events:?}");
    assert!(held_keys(&tx).is_empty(), "{:?}", held_keys(&tx));
    assert!(!device.calls().iter().any(|call| call.starts_with("tx_send ")), "no send: {:?}", device.calls());
}

#[test]
fn ur_21_a_decision_sample_outside_the_clock_tells_no_lateness() {
    // The same rig with a timed head: the policy decides, and nobody computed by how much the head is late (RM-11). An on-time burst is refused by the clock's range, in no milliseconds.
    for (policy, on_time, outcome) in [
        (LatePolicy::SendAsapAndFlag, false, Some("refused")),
        (LatePolicy::DropAndFlag, false, Some("drop")),
        (LatePolicy::RejectAtPlan, false, Some("plan_violation")),
        (LatePolicy::DropAndFlag, true, None),
    ] {
        let (core, device, time, events, clock, mut tx, _guard) = txp_rig(None, 2_000);
        let mut burst = txp_burst(&clock, 0, 1, false, policy);
        burst.k = -(1_i64 << 60);
        burst.on_time = on_time;
        txp_give(&mut tx, burst);
        set_clock(&core, &mut tx, Clock { origin: 2, n: i64::MAX, ..clock });
        device_at(&core, &time, &device, 3);
        assert!(tx.step());
        let events = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        let told: Vec<_> =
            events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).map(|event| (event.payload["outcome"].as_str(), event.payload.get("late_by_ns"))).collect();
        assert_eq!(told, outcome.map(|outcome| (Some(outcome), None)).into_iter().collect::<Vec<_>>(), "{policy:?} {on_time}: {events:?}");
        if on_time {
            let reasons: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).map(|event| event.payload["reason"].as_str().unwrap()).collect();
            assert!(matches!(reasons[..], [reason] if reason.starts_with("UR-21: the burst time overflows the transmit clock")), "{reasons:?}");
        }
    }
}

#[test]
fn ur_21_a_dispatch_bound_that_leaves_the_clock_keeps_drop_and_plan_violation_outcomes() {
    for (policy, outcome, note) in
        [(LatePolicy::DropAndFlag, "drop", "UR-21: the late policy dropped the burst"), (LatePolicy::RejectAtPlan, "plan_violation", "UR-21: the planned burst arrived late")]
    {
        let mut rig = guard_rig(false, policy);
        assert!(rig.tx.step(), "{policy:?}");
        let events = host_events(&rig);
        let errors: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
        assert_eq!(errors.len(), 1, "{policy:?}: {events:?}");
        assert_eq!(errors[0].payload["outcome"], outcome, "{policy:?}: {events:?}");
        assert!(events.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::COMMAND_REJECTED), "{policy:?}: no COMMAND_REJECTED: {events:?}");
        assert!(lock(&rig.core.rec).rejected.iter().any(|row| row["kind"] == "tx_burst" && row["reason"] == note), "{policy:?}: {:?}", lock(&rig.core.rec).rejected);
        assert!(held_keys(&rig.tx).is_empty(), "{policy:?}");
        no_sends(&rig, "late policy drop");
    }
}

#[test]
fn rm_15_a_short_send_on_a_burst_ending_at_the_last_tick_abandons_without_panic() {
    // A 4-sample burst is sent whole on the rig clock (1 MS/s, 200 ticks a sample). With cursor 3 002:
    // e = cursor + 4 = 3 006, origin = i64::MAX - e * 200 = i64::MAX - 601 200, n = 200:
    // T(e) = MAX (last representable), T(cursor + 5) = T(3 007) = MAX + 200 overflows.
    let (core, device, _time, _events, clock, mut tx, _guard) = txp_rig(None, 2_000);
    txp_book(&mut tx, &core, clock, txp_burst(&clock, 3_000, 4, false, LatePolicy::DropAndFlag));
    assert!(tx.step(), "the short burst is sent on the rig clock");
    assert!(!sends(&device).is_empty(), "one send: {:?}", device.calls());
    let sends_before = sends(&device).len();
    let cursor = 3_002;
    let e = cursor + 4;
    let boundary = Clock { origin: i64::MAX - e * 200, n: 200, ..clock };
    assert_eq!(boundary.instant(e), i64::MAX);
    assert!(boundary.try_instant(e + 1).is_none());
    set_clock(&core, &mut tx, boundary);
    assert!(tx.abandon(false, Some(cursor), false));
    assert_eq!(sends(&device).len(), sends_before, "the abandon at the last tick made no send: {:?}", device.calls());
    // The bound reaches only the repeat arm of TxBook::abandon; a finite abandon ignores it, so the saturation is not observable here.
}

#[test]
fn ur_22_a_gap_turn_with_a_device_front_past_the_clock_abandons_the_repeat() {
    // The device front is the chain's front field, set here by the test's `advance_front` (the field
    // `DeviceSend.front` writes through `DeviceChain::send`). Clock origin 1, n = 1: T(i64::MAX) = MAX + 1
    // is out of range, so no resume point fits: the paused repeat is abandoned with the note, no panic.
    let (core, device, _time, _events, clock, mut tx, _guard) = txp_rig(None, 2_000);
    let boundary = Clock { origin: 1, n: 1, ..clock };
    set_clock(&core, &mut tx, boundary);
    tx.chain().advance_front(boundary.domain, i64::MAX);
    let burst = txp_burst(&boundary, 2_000, 100, true, LatePolicy::DropAndFlag);
    tx.poke_open(burst, 2_000, false);
    tx.with_book(|book| book.pause(DeviceEnd::Keep, (2_000, 100)));
    assert!(tx.gap_turn(boundary, 0, 2_000));
    assert!(tx.open_next().is_none(), "the repeat is abandoned");
    let note = "UR-22: the resume point does not fit the clock; burst not resumed";
    assert!(lock(&core.rec).rejected.iter().any(|row| row["kind"] == "tx_burst" && row["reason"] == note), "{:?}", lock(&core.rec).rejected);
    assert_eq!(sends(&device), Vec::new(), "no send: {:?}", device.calls());
}

#[test]
fn ur_22_a_repeat_resume_with_a_device_front_past_the_clock_ends_the_repeat() {
    // The device front is set as in the gap-turn test: i64::MAX sample on clock origin 1, n = 1, whose tick
    // is out of range. resume_repeat returns None (no resume point fits), no panic; the caller abandons.
    let (core, _device, _time, _events, clock, mut tx, _guard) = txp_rig(None, 2_000);
    let boundary = Clock { origin: 1, n: 1, ..clock };
    set_clock(&core, &mut tx, boundary);
    tx.chain().advance_front(boundary.domain, i64::MAX);
    let burst = txp_burst(&boundary, 2_000, 100, true, LatePolicy::DropAndFlag);
    tx.poke_open(burst, 2_000, false);
    assert_eq!(tx.resume_repeat(boundary, "underflow"), None);
    assert!(tx.open_booking(|_| ()).is_some(), "the paused booking is left to its caller");
}
