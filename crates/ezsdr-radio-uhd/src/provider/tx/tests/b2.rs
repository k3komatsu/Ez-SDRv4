//! Note 55 step B2 (RM-41, #137): what the transmit owner and uhd-control do with the payload of a booking a halt will cancel, against the UHD owner on the single-threaded rig of E1. Device time moves only
//! through `at`; probes run on the test thread with no lock held. Units: one sample is 1 us (the rig's 1 MS/s), 200 root ticks; `MS` is a millisecond in root ticks.

use super::e1::{MS, at, book, notes, stop_receipt};
use super::*;
use crate::provider::control::ColdConfig;
use ezsdr_kernel::event::WaveformRef;
use ezsdr_kernel::module_api::GeneratedWaveform;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Weak};

/// The generated cf32 bytes of `samples` samples on one channel, and the reference a burst carries for them.
fn generated(samples: usize) -> (WaveformRef, GeneratedWaveform) {
    let bytes: Vec<u8> = (0..samples).flat_map(|i| [(0.25 + i as f32 / 1000.0).to_le_bytes(), 0f32.to_le_bytes()].concat()).collect();
    // The Run hashes its generated waveforms (RS-44c), and two bursts carry one hash: still no sharing.
    (WaveformRef::Generated { size_bytes: bytes.len() as u64, hash: Some(ContentHash::of_bytes(&bytes)) }, GeneratedWaveform::new(bytes))
}

/// Books a generated burst of `samples` samples at sample `k` (`untimed`: as the Kernel stamps one with no `at`).
#[allow(clippy::too_many_arguments)]
pub(super) fn book_generated(control: &mut Control, core: &Core, id: u64, clock: Clock, k: i64, samples: usize, untimed: bool, policy: LatePolicy) {
    let node = core.description.stream_node(&core.id, Dir::Tx, 0);
    let (waveform, carried) = generated(samples);
    let action = Action::TxBurst {
        target: crate::provider::test_support::target_of(&node),
        waveform,
        repeat: false,
        at: AbsoluteDeadline::new(TimePoint::new(clock.domain, k)),
        requested_at: None,
        late_policy: policy,
        metadata: BTreeMap::new(),
    };
    let dispatched = if untimed { Dispatched::new_untimed(ActionId(id), action, Some(node)) } else { Dispatched::new(ActionId(id), action, Some(node)) };
    control.book(dispatched.with_waveform(carried));
}

pub(super) fn record(core: &Core) -> ezsdr_radio::staging::Bookings {
    lock(&core.streams).stream(stream_key(Dir::Tx, 0)).book.record.clone()
}

/// What races the owner between its guard and the record's move or drop of the booking it dispatches.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Race {
    /// uhd-control's Stop of the stream.
    Stop,
    /// `Provider::stop`'s end of the streams.
    ProviderStop,
    /// The device is lost.
    Lost,
}

struct Raced {
    /// The owner made a `tx_send`.
    sent: bool,
    /// The record after the turn is the record the race left.
    record_unchanged: bool,
    /// The cancel notes the owner wrote after it read the list.
    notes: Vec<String>,
    /// A `TIME_ERROR` event the owner emitted.
    time_errors: Vec<String>,
    /// The first sample of the booking the owner still holds.
    held: Option<i64>,
}

/// A rig whose owner's next `step` is raced: `race` is injected in its first guarded section, after the owner decided nothing was unread. `record` is the record the race left.
struct Armed {
    core: Arc<Core>,
    device: Arc<FakeDevice>,
    events: Arc<EventCollector>,
    tx: Tx,
    clock: Clock,
    waves: Vec<ezsdr_kernel::manifest::InputRef>,
    control: Arc<Mutex<Option<Control>>>,
    record: Arc<Mutex<Option<ezsdr_radio::staging::Bookings>>>,
    _guard: crate::host::Driver,
}

fn arm_race(rig: SwitchRig, race: Race) -> Armed {
    let SwitchRig { core, device, time: _, events, control, tx, clock, waves, _guard } = rig;
    let control = Arc::new(Mutex::new(Some(control)));
    let record_after: Arc<Mutex<Option<ezsdr_radio::staging::Bookings>>> = Arc::new(Mutex::new(None));
    let fired = Arc::new(AtomicBool::new(false));
    let (hook_core, hook_control, hook_record) = (Arc::downgrade(&core), control.clone(), record_after.clone());
    crate::provider::test_support::probe(&core, "tx_step_guarded", move |_| {
        let Some(hook_core) = hook_core.upgrade() else { return };
        if fired.swap(true, Ordering::SeqCst) {
            return;
        }
        match race {
            Race::Stop => {
                let mut control = hook_control.lock().unwrap();
                control.as_mut().expect("the rig's control").book(Dispatched::new(
                    ActionId(9),
                    Action::Stop { target: Some(crate::provider::test_support::target_of(&hook_core.tx_id)) },
                    Some(hook_core.tx_id.clone()),
                ));
            }
            Race::ProviderStop => crate::provider::test_support::end_streams(&hook_core, hook_core.now(), false, false),
            Race::Lost => hook_core.device_lost(None, "the device was lost between the guard and the move"),
        }
        *hook_record.lock().unwrap() = Some(record(&hook_core));
    });
    Armed { core, device, events, tx, clock, waves, control, record: record_after, _guard }
}

/// One generated burst booked at `book_at`, held by the owner, whose next turn runs at `now_ticks`: the late policy (or untimed placement) moves or drops it at dispatch, and `race` is injected in the
/// turn's first guarded section. Returns what the turn left.
fn raced_dispatch(untimed: bool, policy: LatePolicy, book_at: i64, now_ticks: i64, race: Race) -> Raced {
    let mut rig = switch_rig(Vec::new());
    book_generated(&mut rig.control, &rig.core, 1, rig.clock, book_at, 40, untimed, policy);
    rig.tx.read_list();
    if race == Race::Lost {
        // A loss clears the transmit mark, so the owner's next turn configures the booking's values first and never reaches the dispatch (UR-36). A booking with no generation has none to configure: the model of a
        // loss that comes after the owner's values check (`values_turn`) and before its dispatch.
        rig.tx.with_held(|map| map.values_mut().for_each(|held| held.settings = Arc::new(ColdConfig::of(BTreeMap::new(), ActionId(1)))));
    }
    at(&rig, now_ticks);
    let mut armed = arm_race(rig, race);
    armed.tx.step();
    let _control = armed.control.lock().unwrap().take();
    let record_unchanged = armed.record.lock().unwrap().as_ref() == Some(&record(&armed.core));
    let held = armed.tx.held_first();
    if race != Race::Lost {
        armed.tx.read_list();
    }
    let time_errors = armed
        .events
        .drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0))
        .into_iter()
        .filter(|e| e.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR)
        .map(|e| e.payload["outcome"].as_str().unwrap_or_default().to_owned())
        .collect();
    Raced { sent: sent(&armed.device), record_unchanged, notes: notes(&armed.core), time_errors, held }
}

fn sent(device: &FakeDevice) -> bool {
    device.calls().iter().any(|call| call.starts_with("tx_send "))
}

/// The turn that races a halt leaves the booking for the halt to cancel: nothing was sent, the record is as the halt left it, and the owner reports the cancel (UR-26).
fn assert_halt_won(raced: &Raced, what: &str) {
    assert!(!raced.sent, "{what}: a booking the halt cancels is not sent");
    assert!(raced.record_unchanged, "{what}: the record is as the halt left it");
    assert_eq!(raced.notes.len(), 1, "{what}: one cancel note: {:?}", raced.notes);
    assert!(["UR-26: cancelled by Stop", ezsdr_radio::RUN_ENDED].contains(&raced.notes[0].as_str()), "{what}: {:?}", raced.notes);
    assert!(raced.time_errors.is_empty(), "{what}: no late-policy event for a cancelled booking: {:?}", raced.time_errors);
}

#[test]
fn ur_26_a_queued_halt_wins_over_a_timed_dispatch_move() {
    // H3, timed twin: SendAsapAndFlag at 5 ms is on time at receipt (device time 0) and late at dispatch (4.5 ms plus the 2 ms lead); the move is the record's `move_start`.
    for race in [Race::Stop, Race::ProviderStop] {
        let raced = raced_dispatch(false, LatePolicy::SendAsapAndFlag, 5_000, 4_500 * 200, race);
        assert_halt_won(&raced, &format!("{race:?}"));
    }
}

#[test]
fn ur_26_a_queued_halt_wins_over_an_untimed_dispatch_move() {
    // H3, untimed twin: an untimed head is late by SendAsap's judgement only; the move is the record's `move_untimed`.
    for race in [Race::Stop, Race::ProviderStop] {
        let raced = raced_dispatch(true, LatePolicy::SendAsapAndFlag, 5_000, 4_500 * 200, race);
        assert_halt_won(&raced, &format!("{race:?}"));
    }
}

#[test]
fn ur_26_a_queued_halt_wins_over_a_late_drop() {
    // The late policy's drop is the record's `drop_piece`; a halt queued before it takes the booking instead.
    for race in [Race::Stop, Race::ProviderStop] {
        let raced = raced_dispatch(false, LatePolicy::DropAndFlag, 5_000, 4_500 * 200, race);
        assert_halt_won(&raced, &format!("{race:?}"));
    }
}

#[test]
fn ur_26_a_loss_wins_over_a_dispatch_move_and_a_late_drop() {
    // A loss pushes no halt, but the record has already ended the bookings at the loss: the owner moves and drops nothing, and the booking stays held for the shutdown's cancel.
    for (untimed, policy, what) in [(false, LatePolicy::SendAsapAndFlag, "timed move"), (true, LatePolicy::SendAsapAndFlag, "untimed move"), (false, LatePolicy::DropAndFlag, "late drop")] {
        let raced = raced_dispatch(untimed, policy, 5_000, 4_500 * 200, Race::Lost);
        assert!(!raced.sent, "{what}: nothing is sent after the loss");
        assert!(raced.record_unchanged, "{what}: the record is as the loss left it");
        assert_eq!(raced.held, Some(5_000), "{what}: the booking stays held where it was booked");
        assert!(raced.time_errors.is_empty(), "{what}: {:?}", raced.time_errors);
    }
}

// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
// The input share (RM-41, UR-21): one decoded copy per (hash, stream).
// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------

/// The decoded copy booking `k` holds, as the owner holds it (read from the list first).
fn held_copy(rig: &SwitchRig, k: i64) -> Arc<Vec<Vec<Iq>>> {
    rig.tx.with_held(|map| map[&k].waveform().clone())
}

/// An independent `Weak` to the decoded copy the share holds for input `wave`.
fn weak_of(rig: &SwitchRig, wave: usize) -> Weak<Vec<Vec<Iq>>> {
    rig.control.copy_of(&rig.waves[wave].hash, 0).expect("the input was decoded")
}

fn alive<T>(weak: &Weak<T>) -> bool {
    weak.strong_count() > 0
}

#[test]
fn ur_21_two_bookings_of_one_input_on_a_stream_share_one_decoded_copy() {
    // S15a: the same input twice at disjoint starts is decoded once and held once; another input is a second decode.
    let mut rig = switch_rig(vec![ramp(1, 200), ramp(2, 200)]);
    book(&mut rig, 1, 0, 10_000);
    book(&mut rig, 2, 0, 20_000);
    assert_eq!(rig.control.decodes(), 1);
    book(&mut rig, 3, 1, 30_000);
    assert_eq!(rig.control.decodes(), 2);
    rig.tx.read_list();
    let (a, b, c) = (held_copy(&rig, 10_000), held_copy(&rig, 20_000), held_copy(&rig, 30_000));
    assert!(Arc::ptr_eq(&a, &b), "one input on one stream is one copy");
    assert!(!Arc::ptr_eq(&a, &c), "another input is another copy");
    assert_eq!(rig.control.live_decoded(0), 2);
}

#[test]
fn ur_21_decode_and_lookup_run_outside_the_transmit_lock() {
    // S15h: uhd-control reads the streams lock free at every lookup and every decode of the share (no other thread can hold it here, so a section that decoded under the guard would show).
    let mut rig = switch_rig(vec![ramp(1, 200)]);
    book(&mut rig, 1, 0, 10_000);
    book(&mut rig, 2, 0, 20_000);
    let probed = rig.control.share_lock_free().to_vec();
    assert_eq!(probed.len(), 3, "two lookups and one decode");
    assert!(probed.iter().all(|free| *free), "{probed:?}");
}

#[test]
fn ur_21_generated_bookings_with_one_hash_are_never_shared() {
    // S15i: a generated waveform's bytes are the booking's own, and RM-41 charges each; two with one hash are two copies.
    let mut rig = switch_rig(Vec::new());
    book_generated(&mut rig.control, &rig.core, 1, rig.clock, 10_000, 40, false, LatePolicy::DropAndFlag);
    book_generated(&mut rig.control, &rig.core, 2, rig.clock, 20_000, 40, false, LatePolicy::DropAndFlag);
    assert_eq!(rig.control.decodes(), 2);
    rig.tx.read_list();
    assert!(!Arc::ptr_eq(&held_copy(&rig, 10_000), &held_copy(&rig, 20_000)));
    assert_eq!(record(&rig.core).held_bytes(0), 2 * (40 * 8 + ezsdr_radio::staging::BOOKING_CHARGE), "both are charged");
}

#[test]
fn ur_21_the_same_input_on_two_streams_with_different_channel_counts_is_two_copies() {
    // S15d': the key carries the stream. Stream 0 has one channel and stream 1 two; the input has 4 frames of 16 bytes, read as 8 samples on one channel and 4 on each of two.
    let frames: Vec<[f32; 2]> = (0..8).map(|i| [0.1 * (i + 1) as f32, -0.1 * (i + 1) as f32]).collect();
    let (wave, bytes) = waveform_input_cf32("two_streams", &frames);
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
    let (core, _, _) = crate::provider::test_support::rig_on_description(device, Vec::new(), BTreeMap::from([(wave.hash.clone(), Arc::<[u8]>::from(bytes))]), two_tx_description());
    let (clock0, clock1) = (core.register_in(Dir::Tx, 0, 200, 0).unwrap(), core.register_in(Dir::Tx, 1, 200, 0).unwrap());
    let mut start = crate::provider::control::Start { t0: 0, rx: vec![None; core.description.stream_count(Dir::Rx)], tx: vec![None; 2] };
    start.tx[0] = Some((clock0, Channels::first(1)));
    start.tx[1] = Some((clock1, Channels::first(2)));
    let mut control = Control::new(core.clone(), Arc::new(NoActions), core.description.defaults(), vec![false], start);
    book_with(&mut control, &core, 1, 0, clock0, 10_000, &wave, false, LatePolicy::DropAndFlag, BTreeMap::new());
    book_with(&mut control, &core, 2, 1, clock1, 10_000, &wave, false, LatePolicy::DropAndFlag, BTreeMap::new());
    assert_eq!(control.decodes(), 2);
    let take = |stream: usize| match lock(&core.streams).stream_mut(stream_key(Dir::Tx, stream)).book.list.read() {
        Some(ezsdr_radio::staging::Read::Booking(held)) => held,
        _ => panic!("stream {stream} holds its booking"),
    };
    let (one, two) = (take(0), take(1));
    assert!(!Arc::ptr_eq(one.waveform(), two.waveform()), "no copy crosses a stream");
    assert_eq!((one.waveform().len(), one.waveform()[0].len()), (1, 8), "stream 0: one channel of 8 samples");
    assert_eq!((two.waveform().len(), two.waveform()[0].len(), two.waveform()[1].len()), (2, 4, 4), "stream 1: two channels of 4 samples");
    assert_eq!(two.waveform()[1][0], one.waveform()[0][1], "stream 1's second channel starts with the input's second sample");
}

#[test]
fn ur_21_a_cached_input_still_has_its_size_bytes_checked_and_a_non_finite_one_is_never_cached() {
    // S15f: the RM-13 check runs on every booking, a hit included; a refusal leaves no extra reference and decodes nothing.
    let nan = waveform_input_cf32("nan", &[[f32::NAN, 0.0]; 4]);
    let good = waveform_input("good", &ramp(1, 200));
    let mut rig = switch_rig_inputs(vec![good, nan], Vec::new(), 200, crate::profile::RESUME_MARGIN_NS, 1);
    book(&mut rig, 1, 0, 10_000);
    let weak = weak_of(&rig, 0);
    assert_eq!((rig.control.decodes(), weak.strong_count()), (1, 1));
    let mut wrong = rig.waves[0].clone();
    wrong.size_bytes += 8;
    book_with(&mut rig.control, &rig.core, 2, 0, rig.clock, 20_000, &wrong, false, LatePolicy::DropAndFlag, BTreeMap::new());
    let reasons: Vec<String> = rejected(&rig.events).iter().map(|e| e.payload["reason"].as_str().unwrap().to_owned()).collect();
    assert_eq!(reasons, ["RM-13: the waveform's bytes do not have its size_bytes"]);
    assert_eq!((rig.control.decodes(), weak.strong_count()), (1, 1), "the refused hit decoded nothing and holds nothing");
    for id in [3, 4] {
        book(&mut rig, id, 1, 30_000);
    }
    let reasons: Vec<String> = rejected(&rig.events).iter().map(|e| e.payload["reason"].as_str().unwrap().to_owned()).collect();
    assert_eq!(reasons, ["RM-13: a waveform sample is not finite"; 2], "refused each time");
    assert!(rig.control.copy_of(&rig.waves[1].hash, 0).is_none() && rig.control.decodes() == 1, "and never cached");
}

#[test]
fn ur_21_a_copy_lives_until_the_last_booking_that_holds_it_is_gone() {
    // S15b: A (10 000) and B (200 000, beyond the owner's hand-over horizon) share one copy. A plays and ends; B still holds it; when B ends it is gone. B's payload is whole on the device.
    let mut rig = switch_rig(vec![ramp(5, 200)]);
    book(&mut rig, 1, 0, 10_000);
    book(&mut rig, 2, 0, 200_000);
    let weak = weak_of(&rig, 0);
    run(&mut rig, 0, 12);
    assert!(rig.device.transmitted(rig.clock.instant(10_000), 200).iter().all(Option::is_some), "A played: {:?}", rig.device.calls());
    assert!(alive(&weak), "B still holds the copy A shared");
    run(&mut rig, 13, 205);
    assert_eq!(rig.device.transmitted(rig.clock.instant(200_000), 200), ramp(5, 200).into_iter().map(Some).collect::<Vec<_>>(), "B plays whole after A ended");
    assert!(!alive(&weak), "the last booking is gone, so is the copy");
    book(&mut rig, 3, 0, 40_000);
    assert_eq!(rig.control.decodes(), 2, "a booking after the last copy died decodes once more");
}

#[test]
fn ur_26_a_stop_the_owner_read_cancels_one_sharer_and_leaves_the_other_whole() {
    // S15c (2): A and B (one input) are held when a Stop is received and read; C, of the same input, is booked after the Stop but before the owner reads it, so it shares the copy A and B still hold. The owner
    // cancels A and B; C keeps the copy alive and plays right.
    let mut rig = switch_rig(vec![ramp(5, 200)]);
    book(&mut rig, 1, 0, 10_000);
    book(&mut rig, 2, 0, 20_000);
    rig.tx.read_list();
    let weak = weak_of(&rig, 0);
    stop_receipt(&mut rig);
    book(&mut rig, 3, 0, 40_000);
    assert_eq!(rig.control.decodes(), 1, "C shares the copy the cancelled bookings still hold");
    assert!(alive(&weak), "the halt is unread: the held bookings have not released it");
    rig.tx.read_list();
    assert_eq!(notes(&rig.core), ["UR-26: cancelled by Stop"; 2]);
    assert!(alive(&weak), "C holds it");
    run(&mut rig, 1, 60);
    assert_eq!(rig.device.transmitted(rig.clock.instant(40_000), 200), ramp(5, 200).into_iter().map(Some).collect::<Vec<_>>(), "C plays whole: {:?}", rig.device.calls());
    assert!(!alive(&weak));
}

/// The payload and snapshot `Weak`s of every booking the list has not read, taken before the event.
type Payload = (Weak<Vec<Vec<Iq>>>, Weak<ColdConfig>);

fn unread_weaks(core: &Core) -> Vec<Payload> {
    let mut streams = lock(&core.streams);
    streams.stream_mut(stream_key(Dir::Tx, 0)).book.list.unread_bookings().iter().map(|held| (held.samples.as_ref().map(Arc::downgrade).unwrap_or_default(), Arc::downgrade(&held.settings))).collect()
}

#[test]
fn ur_26_a_stop_releases_the_payloads_of_the_bookings_it_cancels_unread_and_the_owner_still_reports_them() {
    // H6 (g), S15c (3): G1 (wave 0) is unread when the Stop arrives, so its copy and snapshot are gone at the Stop's receipt; G2 booked after it is held until a second Stop is received. The owner then
    // reports three cancels and sends nothing; the payload `Weak`s were independent of everything the owner reads.
    let mut rig = switch_rig(vec![ramp(5, 200), ramp(6, 200)]);
    book(&mut rig, 1, 0, 10_000);
    book(&mut rig, 2, 0, 20_000);
    let first = unread_weaks(&rig.core);
    assert_eq!(first.len(), 2);
    assert!(first.iter().all(|(samples, settings)| alive(samples) && alive(settings)));
    stop_receipt(&mut rig);
    assert!(first.iter().all(|(samples, settings)| !alive(samples) && !alive(settings)), "released at the Stop's receipt, before the owner read anything");
    book(&mut rig, 3, 1, 30_000);
    let second = unread_weaks(&rig.core);
    assert_eq!(second.len(), 3, "the released bookings are still on the list for the owner to report");
    assert!(alive(&second[2].0) && !alive(&second[0].0));
    stop_receipt(&mut rig);
    assert!(!alive(&second[2].0), "a second Stop releases the booking between the Stops");
    rig.tx.read_list();
    assert_eq!(notes(&rig.core), ["UR-26: cancelled by Stop"; 3], "every cancelled booking is still reported");
    assert!(!sent(&rig.device));
    assert!(rejected(&rig.events).is_empty());
}

#[test]
fn ur_26_a_host_repeat_unread_at_a_stop_is_released_without_panic_in_the_tiling() {
    // H1: a repeat booked beyond the horizon and unread when the Stop arrives is released, and the owner's read of it (which tiles a held repeat) neither panics nor keeps a payload. The released state is
    // explicit: no waveform, an id the owner reports.
    let mut rig = switch_rig(vec![ramp(7, 200)]);
    book_with(&mut rig.control, &rig.core, 1, 0, rig.clock, 1 << 40, &rig.waves[0], true, LatePolicy::DropAndFlag, BTreeMap::new());
    stop_receipt(&mut rig);
    let mut held = match lock(&rig.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.read() {
        Some(ezsdr_radio::staging::Read::Booking(held)) => held,
        _ => panic!("the booking is the first entry"),
    };
    assert!(held.samples.is_none(), "released");
    assert_eq!(ezsdr_radio::staging::Booked::id(&held), Some(ActionId(1)), "the id the owner reports survives");
    held.tile_repeat();
    assert!(held.samples.is_none() && held.release().is_none(), "tiling a released repeat does nothing, and a second release has nothing to take");
    // And through the owner, from a fresh rig: the Stop cancels it with its note and nothing is sent.
    let mut rig = switch_rig(vec![ramp(7, 200)]);
    book_with(&mut rig.control, &rig.core, 1, 0, rig.clock, 1 << 40, &rig.waves[0], true, LatePolicy::DropAndFlag, BTreeMap::new());
    stop_receipt(&mut rig);
    rig.tx.read_list();
    assert_eq!(notes(&rig.core), ["UR-26: cancelled by Stop"]);
    assert!(!sent(&rig.device) && held_keys(&rig.tx).is_empty());
}

#[test]
fn ur_26_released_payloads_are_dropped_outside_the_streams_lock() {
    // H2b: the drop of what a halt released runs after the lock: the thread-local hook reads `try_lock` at each drop. A Stop, and the streams' end (`Provider::stop` and a loss's end both book it
    // under the same lock and release it through `release_streams`). A loss pushes no halt: nothing is released then, and the owner's shutdown drops what it holds (checked by the Weak dying).
    let seen = Rc::new(RefCell::new(Vec::new()));
    for end in ["Stop", "Streams::end"] {
        let mut rig = switch_rig(vec![ramp(5, 200)]);
        book(&mut rig, 1, 0, 10_000);
        book(&mut rig, 2, 0, 20_000);
        let (core, seen_here) = (rig.core.clone(), seen.clone());
        super::super::ON_RELEASED_DROP.with(|hook| *hook.borrow_mut() = Some(Box::new(move || seen_here.borrow_mut().push(core.streams.try_lock().is_ok()))));
        seen.borrow_mut().clear();
        if end == "Stop" {
            stop_receipt(&mut rig);
        } else {
            crate::provider::test_support::end_streams(&rig.core, rig.core.now(), false, false);
        }
        super::super::ON_RELEASED_DROP.with(|hook| *hook.borrow_mut() = None);
        assert_eq!(*seen.borrow(), [true, true], "{end}: both released payloads were dropped, each with the lock free");
    }
    let mut rig = switch_rig(vec![ramp(5, 200)]);
    book(&mut rig, 1, 0, 10_000);
    let weak = weak_of(&rig, 0);
    rig.core.device_lost(None, "a loss with a backlog");
    assert!(alive(&weak), "a loss pushes no halt: nothing is released before the owner's shutdown");
    let (_core, _events) = super::e1::shutdown(rig);
    assert!(!alive(&weak), "the owner's shutdown dropped it");
}

#[test]
fn ur_26_a_loss_during_the_backlog_releases_nothing_early_and_refuses_later_bookings() {
    // H6 (e): bookings unread when the device is lost keep their payloads until the owner's shutdown; a booking after the loss is refused.
    let mut rig = switch_rig(vec![ramp(5, 200), ramp(6, 200)]);
    book(&mut rig, 1, 0, 10_000);
    let unread = unread_weaks(&rig.core);
    rig.core.device_lost(None, "a loss with a backlog");
    assert!(alive(&unread[0].0) && alive(&unread[0].1));
    rejected(&rig.events);
    book(&mut rig, 2, 1, 30_000);
    assert_eq!(rejected(&rig.events).len(), 1, "the later booking is refused");
    assert!(alive(&unread[0].0));
    let (core, _events) = super::e1::shutdown(rig);
    assert!(!alive(&unread[0].0) && !alive(&unread[0].1), "the owner's shutdown drops them");
    assert_eq!(notes(&core).len(), 1, "and reports the one booking");
}

#[test]
fn ur_26_two_halts_release_the_bookings_before_each_and_spare_the_one_after() {
    // H6 (b): B1, Stop, B2, Stop, B3: each Stop releases what was received since the one before; B3 survives and is sent.
    let mut rig = switch_rig(vec![ramp(1, 200), ramp(2, 200), ramp(3, 200)]);
    book(&mut rig, 1, 0, 10_000);
    stop_receipt(&mut rig);
    book(&mut rig, 2, 1, 20_000);
    stop_receipt(&mut rig);
    book(&mut rig, 3, 2, 40_000);
    let weaks = unread_weaks(&rig.core);
    assert_eq!(weaks.iter().map(|(samples, _)| alive(samples)).collect::<Vec<_>>(), [false, false, true]);
    rig.tx.read_list();
    assert_eq!(notes(&rig.core), ["UR-26: cancelled by Stop"; 2]);
    run(&mut rig, 1, 60);
    assert_eq!(rig.device.transmitted(rig.clock.instant(40_000), 200), ramp(3, 200).into_iter().map(Some).collect::<Vec<_>>(), "B3 plays whole");
    assert!(!rig.device.transmitted(rig.clock.instant(0), 40_000).iter().any(Option::is_some), "B1 and B2 did not: {:?}", rig.device.calls());
}

#[test]
fn ur_26_a_refused_stop_releases_nothing() {
    // H6 (d): a Stop whose bound does not fit the clock is refused with its id and reaches no one: the unread booking keeps its payload and plays.
    let mut rig = switch_rig(vec![ramp(5, 200)]);
    book(&mut rig, 1, 0, 10_000);
    let unread = unread_weaks(&rig.core);
    let real = lock(&rig.core.streams).stream(stream_key(Dir::Tx, 0)).clock;
    lock(&rig.core.streams).stream_mut(stream_key(Dir::Tx, 0)).clock = Some(Clock { n: 1 << 61, ..rig.clock });
    stop_receipt(&mut rig);
    lock(&rig.core.streams).stream_mut(stream_key(Dir::Tx, 0)).clock = real;
    assert!(alive(&unread[0].0) && alive(&unread[0].1), "the refused Stop released nothing");
    run(&mut rig, 0, 15);
    assert_eq!(rig.device.transmitted(rig.clock.instant(10_000), 200), ramp(5, 200).into_iter().map(Some).collect::<Vec<_>>());
}

#[test]
fn ur_26_a_booking_the_owner_read_and_may_hand_over_is_sent_whole_when_a_stop_comes_after_the_guard() {
    // H6 (f), G0: A is held and on time at dispatch; the Stop arrives after the turn guard. The hand-over was planned before the Stop: A is sent whole and is not cancelled (a halt wins over a move,
    // not over a hand-over inside its bound).
    let mut rig = switch_rig(vec![ramp(5, 200)]);
    book(&mut rig, 1, 0, 5_000);
    rig.tx.read_list();
    at(&rig, 3 * MS);
    let mut armed = arm_race(rig, Race::Stop);
    armed.tx.step();
    assert!(sent(&armed.device), "A was handed to the device in the turn the Stop raced");
    drop(armed.control.lock().unwrap().take());
    armed.tx.read_list();
    assert!(notes(&armed.core).is_empty(), "A is not cancelled: {:?}", lock(&armed.core.rec).rejected);
    let _ = (&armed.clock, &armed.waves, &armed.events);
}

#[test]
fn ur_26_an_unread_switch_at_a_halt_is_cancelled_as_before_and_its_payload_is_released() {
    // H6 (a): a switch received and unread when the Stop arrives: the record cancels it (the `switches` row says so), the owner reports it with the Stop's note, and its payload is gone at the Stop's receipt.
    let mut rig = super::e1::playing();
    book_switch(&mut rig, 2, 3_000, 1);
    let unread = unread_weaks(&rig.core);
    assert!(unread.len() == 1 && alive(&unread[0].0));
    stop_receipt(&mut rig);
    assert!(!alive(&unread[0].0), "released at the Stop's receipt");
    rig.tx.read_list();
    assert_eq!(switch_row(&rig.core, 0)["outcome"], "cancelled");
    assert!(notes(&rig.core).contains(&"UR-26: cancelled by Stop".to_owned()));
}

#[test]
fn ur_21_a_booking_keeps_one_configuration_map_shared_with_the_others_until_a_value_is_set() {
    // H4 (UHD half): a thousand bookings with no value set between them hold one map, with the Staging's own reference: 1001.
    let mut rig = switch_rig(vec![vec![OLD; 1]]);
    for i in 0..1000 {
        book(&mut rig, i + 1, 0, 20_000 + 40 * i as i64);
    }
    assert!(rejected(&rig.events).is_empty(), "every booking was accepted");
    let mut streams = lock(&rig.core.streams);
    let list = &mut streams.stream_mut(stream_key(Dir::Tx, 0)).book.list;
    let helds: Vec<Held> = std::iter::from_fn(|| list.read()).filter_map(|read| if let ezsdr_radio::staging::Read::Booking(held) = read { Some(held) } else { None }).collect();
    drop(streams);
    assert_eq!(helds.len(), 1000);
    assert_eq!(Arc::strong_count(helds[0].settings.values()), 1001, "1000 bookings and the Staging: one map");
    assert!(helds.iter().all(|held| Arc::ptr_eq(held.settings.values(), helds[0].settings.values())));
}

// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
// Fix round: S15g, S15c's other halts, the configure's loss.
// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------

#[test]
fn ur_21_a_repeat_releases_the_shared_copy_when_it_tiles_and_the_finite_booking_keeps_its_samples() {
    // S15g (a): a finite booking and a repeat of one input share a copy at receipt; the owner's read tiles the repeat into a copy of its own and leaves the shared one as it was, so the finite burst's samples
    // are not corrupted.
    let mut rig = switch_rig(vec![ramp(5, 200)]);
    book(&mut rig, 1, 0, 10_000);
    book_with(&mut rig.control, &rig.core, 2, 0, rig.clock, 40_000, &rig.waves[0], true, LatePolicy::DropAndFlag, BTreeMap::new());
    assert_eq!(rig.control.decodes(), 1);
    let at_receipt: Vec<Arc<Vec<Vec<Iq>>>> = lock(&rig.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.unread_bookings().iter().map(|held| held.waveform().clone()).collect();
    assert!(Arc::ptr_eq(&at_receipt[0], &at_receipt[1]), "shared at receipt");
    rig.tx.read_list();
    let (finite, repeat) = (held_copy(&rig, 10_000), held_copy(&rig, 40_000));
    assert!(Arc::ptr_eq(&finite, &at_receipt[0]), "the finite booking keeps the shared copy");
    assert!(!Arc::ptr_eq(&repeat, &finite), "the repeat holds its own copy once it tiles");
    assert_eq!(*finite, vec![ramp(5, 200)], "the shared copy was not tiled in place");
    run(&mut rig, 0, 12);
    assert_eq!(rig.device.transmitted(rig.clock.instant(10_000), 200), ramp(5, 200).into_iter().map(Some).collect::<Vec<_>>(), "the finite burst transmitted right");
}

#[test]
fn ur_21_a_real_switch_releases_the_repeats_copy_and_shares_the_switch_target() {
    // S15g (b): repeat of A playing; a switch to B decodes B once (a later booking of B would share it) and, after the switch applies and A's repeat ends, A's tiled copy is dead. A finite booking of B cannot
    // be held beside a playing repeat (its endless region refuses it, RM-15), so B's sharing with a held booking is S15a's case.
    let mut rig = super::e1::playing();
    let tiled_a = rig.tx.open_booking(|held| Arc::downgrade(held.waveform())).expect("A's repeat is open");
    book_switch(&mut rig, 2, 3_000, 1);
    let shared_b = weak_of(&rig, 1);
    assert!(alive(&shared_b), "the switch holds B's copy");
    rig.tx.read_list();
    run(&mut rig, 4, 30);
    assert_eq!(switch_row(&rig.core, 0)["outcome"], "applied");
    assert!(!alive(&tiled_a), "A's tiled copy is gone with its repeat");
}

#[test]
fn ur_21_an_untiled_repeat_keeps_the_shared_copy() {
    // S15g (c): a repeat of `SEND_CAP_MAX` samples or more is not tiled: it keeps the shared `Arc`.
    let len = ezsdr_radio::segment::SEND_CAP_MAX as usize;
    let mut rig = switch_rig(vec![vec![OLD; len]]);
    book(&mut rig, 1, 0, 10_000);
    book_with(&mut rig.control, &rig.core, 2, 0, rig.clock, 60_000, &rig.waves[0], true, LatePolicy::DropAndFlag, BTreeMap::new());
    rig.tx.read_list();
    let finite = held_copy(&rig, 10_000);
    run(&mut rig, 0, 62);
    let open = rig.tx.open_booking(|held| held.waveform().clone()).expect("the repeat is open");
    assert!(Arc::ptr_eq(&open, &finite), "an untiled repeat holds the shared copy");
}

#[test]
fn ur_26_a_halt_drain_frees_every_sharer_it_cancels() {
    // S15c (7): two sharers held and read, a Stop received and read: both cancelled, the copy is gone, and a booking of the input after it decodes once more.
    let mut rig = switch_rig(vec![ramp(5, 200)]);
    book(&mut rig, 1, 0, 10_000);
    book(&mut rig, 2, 0, 20_000);
    rig.tx.read_list();
    let weak = weak_of(&rig, 0);
    stop_receipt(&mut rig);
    rig.tx.read_list();
    assert_eq!(notes(&rig.core), ["UR-26: cancelled by Stop"; 2]);
    assert!(!alive(&weak));
    book(&mut rig, 3, 0, 40_000);
    assert_eq!(rig.control.decodes(), 2);
}

#[test]
fn ur_26_provider_stop_cancels_one_sharer_and_the_one_handed_over_plays_whole() {
    // S15c (4): A is handed to the device before `Provider::stop`; B shares the copy and is cancelled by the end. A sends whole, B's note is `Provider::stop`, and the copy is gone once both are.
    let mut rig = switch_rig(vec![ramp(5, 200)]);
    book(&mut rig, 1, 0, 5_000);
    book(&mut rig, 2, 0, 400_000);
    let weak = weak_of(&rig, 0);
    run(&mut rig, 0, 3);
    let t = rig.core.now();
    crate::provider::test_support::end_streams(&rig.core, t, false, false);
    rig.tx.read_list();
    run(&mut rig, 4, 12);
    assert_eq!(notes(&rig.core), ["RM-16: the Run ended before the burst began"]);
    assert_eq!(rig.device.transmitted(rig.clock.instant(5_000), 200), ramp(5, 200).into_iter().map(Some).collect::<Vec<_>>(), "A plays whole");
    assert!(!alive(&weak));
}

#[test]
fn ur_26_the_runs_end_frees_the_copies_the_owner_still_holds() {
    // S15c (6): two sharers held when the owner shuts down: the copy dies with them.
    let mut rig = switch_rig(vec![ramp(5, 200)]);
    book(&mut rig, 1, 0, 10_000);
    book(&mut rig, 2, 0, 20_000);
    rig.tx.read_list();
    let weak = weak_of(&rig, 0);
    let (_core, _events) = super::e1::shutdown(rig);
    assert!(!alive(&weak));
}

#[test]
fn ur_21_a_configure_refused_after_a_loss_leaves_the_record_as_the_loss_made_it() {
    // The turns start at 11 ms: the loss has to land with the burst close enough that a drop of its piece would change the record.
    // `configure_turn` reads the loss in the section that completes the configure (RM-41): a loss published between the apply and its completion (the probe `tx_configure_before_mark`) pushes no halt, so
    // only `lost` keeps `complete_configure` from dropping the piece of a record the loss already ended.
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, faults: vec![FakeFault::TxApplyRefused(0, F2)], ..FakeConfig::default() }));
    let (core, time, events) = crate::provider::test_support::rig_on_inputs(device.clone(), Vec::new(), 2_000, BTreeMap::new());
    let _guard = clock_guard(&device.host());
    device_at(&core, &time, &device, 0);
    core.device.tx_open(0, &[0]).unwrap();
    device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), freq: Some(F1), ..Settings::default() }).unwrap();
    let clock = core.register(Dir::Tx, 200, 0).unwrap();
    let (_to_tx, cmds) = std::sync::mpsc::channel();
    let mut config = core.description.defaults();
    config.insert(crate::provider::core::key("radio.tx.c0.stream"), ezsdr_kernel::spec::Value::from(0));
    let mut start = crate::provider::control::Start { t0: clock.origin, rx: vec![None; core.description.stream_count(Dir::Rx)], tx: vec![None; core.description.stream_count(Dir::Tx)] };
    start.tx[0] = Some((clock, Channels::first(1)));
    let mut control = Control::new(core.clone(), Arc::new(NoActions), config, vec![false], start);
    let mut tx = Tx::new(core.clone(), 0, cmds, Some(clock), Channels::first(1));
    book_frequency(&mut control, &core, 1, F2);
    book_generated(&mut control, &core, 2, clock, 20_000, 4, false, LatePolicy::SendAsapAndFlag);
    let after_loss = Arc::new(Mutex::new(None));
    let (hook_core, seen) = (Arc::downgrade(&core), after_loss.clone());
    crate::provider::test_support::probe(&core, "tx_configure_before_mark", move |_| {
        let Some(core) = hook_core.upgrade() else { return };
        core.device_lost(None, "the device was lost while its configure was refused");
        *seen.lock().unwrap() = Some(record(&core));
    });
    turns(&core, &time, &device, &mut tx, 11, 15, 1);
    let after_loss = after_loss.lock().unwrap().take().expect("the loss was published in the configure");
    assert!(record(&core) == after_loss, "the refused configure left the record as the loss made it");
    // UR-26: the record stays with the loss; the refusal itself is still reported, with the burst's Action id.
    let refused: Vec<_> = events
        .drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0))
        .into_iter()
        .filter(|e| e.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED && e.payload["kind"] == "tx_burst")
        .map(|e| e.payload["action"].clone())
        .collect();
    assert_eq!(refused, [serde_json::json!(2)], "the refused burst is reported once");
}

/// D4a, UHD half (RM-41): `now_k` is the first sample at or after the receipt instant (`core.now()` here), and A's played part leaves the count. A is a 1 000-sample generated burst at sample
/// 20 000 (200 root ticks a sample); a probe is received around A's sample 20 500, one tick before, at and past it, and then at A's end.
#[test]
fn ur_21_rm_41_the_receipt_sample_is_rounded_up_and_a_played_part_leaves_the_count() {
    let tick = |sample: i64| 200 * sample;
    // (receipt tick, bound, probe accepted): A holds 8 * (21 000 - now_k) + 1 024 bytes.
    let cases = [
        (tick(20_500) + 1, 5020, true),
        (tick(20_500) + 1, 5016, false),
        (tick(20_500), 5025, true),
        (tick(20_500), 5024, false),
        (tick(20_500) - 1, 5025, true),
        (tick(20_500) - 1, 5024, false),
        (tick(21_000), 1, true),
    ];
    for (receipt, bound, accepted) in cases {
        let mut rig = switch_rig(Vec::new());
        lock(&rig.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.record.limit(bound);
        book_generated(&mut rig.control, &rig.core, 1, rig.clock, 20_000, 1_000, false, LatePolicy::DropAndFlag);
        assert_eq!(record(&rig.core).piece_count(), 1, "A is booked");
        at(&rig, receipt);
        book_generated(&mut rig.control, &rig.core, 2, rig.clock, 30_000, 10, false, LatePolicy::DropAndFlag);
        let refused: Vec<_> = lock(&rig.core.rec).rejected.iter().filter(|row| row["reason"].as_str().is_some_and(|reason| reason.starts_with("RM-41:"))).cloned().collect();
        assert_eq!(refused.is_empty(), accepted, "receipt {receipt}, bound {bound}: {refused:?}");
    }
}

fn rm_41_refusals(core: &Core) -> usize {
    lock(&core.rec).rejected.to_vec().iter().filter(|row| row["reason"].as_str().is_some_and(|reason| reason.starts_with("RM-41:"))).count()
}

/// B1 note 13 (RM-41): a generated burst the owner refuses late, at dispatch by the late policy, leaves the ledger: the stream's bound is a booking's charge, and the next booking is not refused for it.
#[test]
fn ur_21_rm_41_a_burst_dropped_late_at_dispatch_leaves_the_ledger() {
    let mut rig = switch_rig(Vec::new());
    lock(&rig.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.record.limit(8 * 40 + 1024);
    book_generated(&mut rig.control, &rig.core, 1, rig.clock, 5_000, 40, false, LatePolicy::DropAndFlag);
    assert_eq!(record(&rig.core).piece_count(), 1);
    rig.tx.read_list();
    at(&rig, 4_500 * 200);
    rig.tx.step();
    assert!(rig.tx.held_first().is_none(), "the owner dropped the booking");
    assert_eq!(record(&rig.core).piece_count(), 0, "its piece left the ledger");
    book_generated(&mut rig.control, &rig.core, 2, rig.clock, 20_000, 40, false, LatePolicy::DropAndFlag);
    assert_eq!((rm_41_refusals(&rig.core), record(&rig.core).piece_count()), (0, 1), "the next booking is judged on a stream that holds nothing");
}

/// Review B3 minor (Neon), Review B step-end (Astra m3): a planned burst (an input: a generated one is never `RejectAtPlan`, the Kernel refuses it) that arrives late (PlanViolation) leaves the overlap rule as a
/// dropped one does: a booking over its span is accepted by the record afterwards.
#[test]
fn ur_21_a_planned_burst_arriving_late_leaves_the_overlap_rule() {
    let mut rig = switch_rig(vec![ramp(5, 40)]);
    book_with(&mut rig.control, &rig.core, 1, 0, rig.clock, 5_000, &rig.waves[0], false, LatePolicy::RejectAtPlan, BTreeMap::new());
    let over = |rig: &SwitchRig| record(&rig.core).accept(5_020, Some(10), 0, |_| i64::MAX, i64::MIN, ezsdr_radio::staging::Receipt::input());
    assert!(over(&rig).is_err(), "the booking's span is in the overlap rule");
    rig.tx.read_list();
    at(&rig, 4_500 * 200);
    rig.tx.step();
    assert!(rig.tx.held_first().is_none(), "the owner refused the booking");
    assert!(over(&rig).is_ok(), "its span left the overlap rule");
}

/// B1 note 13 (RM-41): a generated burst the device refuses to configure leaves the ledger too.
#[test]
fn ur_21_rm_41_a_burst_whose_configure_is_refused_leaves_the_ledger() {
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, faults: vec![FakeFault::TxApplyRefused(0, F2)], ..FakeConfig::default() }));
    let (core, time, events) = crate::provider::test_support::rig_on_inputs(device.clone(), Vec::new(), 2_000, BTreeMap::new());
    let _guard = clock_guard(&device.host());
    device_at(&core, &time, &device, 0);
    core.device.tx_open(0, &[0]).unwrap();
    device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), freq: Some(F1), ..Settings::default() }).unwrap();
    let clock = core.register(Dir::Tx, 200, 0).unwrap();
    let (_to_tx, cmds) = std::sync::mpsc::channel();
    let mut config = core.description.defaults();
    config.insert(crate::provider::core::key("radio.tx.c0.stream"), ezsdr_kernel::spec::Value::from(0));
    let mut start = crate::provider::control::Start { t0: clock.origin, rx: vec![None; core.description.stream_count(Dir::Rx)], tx: vec![None; core.description.stream_count(Dir::Tx)] };
    start.tx[0] = Some((clock, Channels::first(1)));
    let mut control = Control::new(core.clone(), Arc::new(NoActions), config, vec![false], start);
    let mut tx = Tx::new(core.clone(), 0, cmds, Some(clock), Channels::first(1));
    lock(&core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.record.limit(8 * 4 + 1024);
    book_frequency(&mut control, &core, 1, F2);
    book_generated(&mut control, &core, 2, clock, 20_000, 4, false, LatePolicy::SendAsapAndFlag);
    assert_eq!(record(&core).piece_count(), 1);
    turns(&core, &time, &device, &mut tx, 1, 15, 1);
    assert_eq!(record(&core).piece_count(), 0, "the refused configure took the booking's piece out of the ledger");
    book_generated(&mut control, &core, 3, clock, 40_000, 4, false, LatePolicy::SendAsapAndFlag);
    assert_eq!((rm_41_refusals(&core), record(&core).piece_count()), (0, 1), "the next booking is judged on a stream that holds nothing");
    drop(events);
}

/// Review B step-end (Astra M1, Neon M1; RM-41): the owner moves several bookings a prune retired before it opens any, each past the booking before it, so each returns to `held`: every one is scheduled ahead
/// again and charged again at its new start, and a booking received then is refused for them. Astra's sequence at 1 MS/s: bound 2 * 1 824, A at 5 000 and B at 6 000 (100 samples each) read by the owner,
/// C at 30 000 received at 8 000 (the receipt prunes A and B), A moved at 8 000, B at 8 500, then D at 40 000.
#[test]
fn ur_21_rm_41_bookings_a_prune_retired_and_the_owner_moves_are_charged_again() {
    // The timed move is the record's `move_start`, the untimed one its `move_untimed`: both carry the booking's weight.
    for untimed in [false, true] {
        pruned_bookings_moved_and_charged_again(untimed);
    }
}

fn pruned_bookings_moved_and_charged_again(untimed: bool) {
    let mut rig = switch_rig(Vec::new());
    lock(&rig.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.record.limit(3 * (8 * 100 + 1024) - 1);
    for (id, k) in [(1, 5_000), (2, 6_000)] {
        book_generated(&mut rig.control, &rig.core, id, rig.clock, k, 100, untimed, LatePolicy::SendAsapAndFlag);
    }
    rig.tx.read_list();
    // No generation to configure: the owner's turns go straight to the dispatch.
    rig.tx.with_held(|map| map.values_mut().for_each(|held| held.settings = Arc::new(ColdConfig::of(BTreeMap::new(), ActionId(1)))));
    at(&rig, 8_000 * 200);
    book_generated(&mut rig.control, &rig.core, 3, rig.clock, 30_000, 100, untimed, LatePolicy::SendAsapAndFlag);
    assert_eq!((rm_41_refusals(&rig.core), record(&rig.core).piece_count()), (0, 1), "untimed {untimed}: the receipt pruned A and B; C is accepted");
    // The first turn at each instant only reads the clock; the second moves the head past the booking before it, which keeps it held.
    for t in [8_000, 8_000, 8_500] {
        at(&rig, t * 200);
        rig.tx.step();
    }
    assert_eq!(rig.tx.with_held(|map| map.keys().copied().collect::<Vec<_>>()), [10_000, 10_500, 30_000], "untimed {untimed}: A and B returned to the owner's list at their new starts");
    assert_eq!(record(&rig.core).piece_count(), 3, "untimed {untimed}: A, B and C are charged");
    book_generated(&mut rig.control, &rig.core, 4, rig.clock, 40_000, 100, untimed, LatePolicy::SendAsapAndFlag);
    assert_eq!(rm_41_refusals(&rig.core), 1, "untimed {untimed}: D is refused for the three bookings scheduled ahead");
}

#[test]
fn ur_21_the_input_share_sweeps_its_dead_entries_amortised() {
    // Review B step-end (Astra note): each of 40 distinct inputs is booked and then released by a Stop, so every entry is dead at the next miss. A sweep per miss would scan the map 40 times; the share sweeps
    // once the map has doubled since the last sweep, so a few times, and never holds more than twice the floor of dead entries.
    let waves: Vec<_> = (1..=40u8).map(|tag| ramp(tag, 8)).collect();
    let mut rig = switch_rig(waves);
    for i in 0..40 {
        book(&mut rig, i as u64 + 1, i, 10_000 * (i as i64 + 1));
        stop_receipt(&mut rig);
        assert!(rig.control.share_entries() <= 8, "dead entries are bounded: {}", rig.control.share_entries());
    }
    assert_eq!(rig.control.decodes(), 40, "every input was decoded");
    assert!((1..=8).contains(&rig.control.share_sweeps()), "swept {} times for 40 misses", rig.control.share_sweeps());
}
