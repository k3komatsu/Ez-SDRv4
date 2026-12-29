//! RM-44 on the Replay owner: what becomes of a repeat that asked, and UR-28b's telling of a user's `Stop` that a port does not confirm. uhd-control books through `Control::book` and
//! the owners run their own turns, on one thread, on the rig above; a pause is a `Core::probe` or `on_next_lock`, and every verdict is read from the events.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use super::*;
use crate::device::{TxCode, TxReport};
use crate::provider::generator::Rng;
use crate::provider::starts_tests::start_judge::{Facts, judge};
use crate::provider::test_support::{line_held, on_next_lock, probe};

/// A booking of `len` samples on stream `k` at sample `start`: its policy, whether it asks, and whether it carries the on-time mark.
#[derive(Clone, Copy)]
struct Burst {
    len: usize,
    start: i64,
    policy: LatePolicy,
    asks: bool,
    on_time: bool,
    repeat: bool,
}

impl Burst {
    fn at(start: i64) -> Burst {
        Burst { len: LEN, start, policy: LatePolicy::DropAndFlag, asks: true, on_time: false, repeat: true }
    }
}

fn book(o: &Own, id: u64, burst: Burst) {
    let mut dispatched = o.dispatch(id, 0, burst.len, burst.start, burst.policy);
    if let Action::TxBurst { metadata, repeat, .. } = &mut dispatched.action {
        *repeat = burst.repeat;
        if burst.asks {
            metadata.insert(Key::parse("radio.report_start").unwrap(), Value::from(true));
        }
        if burst.on_time {
            metadata.insert(Key::parse("radio.tx.start").unwrap(), Value::from("on_time"));
        }
    }
    o.control.lock().unwrap().book(dispatched);
}

/// The events so far.
fn seen(o: &Own) -> Vec<Event> {
    o.events(kinds::START_RESULT);
    o.seen.borrow().clone()
}

/// The loss, the refusals and the answers, in order. A refusal that names no Action is told by its kind.
fn story(o: &Own) -> Vec<String> {
    seen(o)
        .iter()
        .filter_map(|event| match event.kind.as_str() {
            ezsdr_kernel::event::EventKind::DEVICE_LOST => Some("lost".to_owned()),
            kinds::COMMAND_REJECTED if event.payload["action"].is_null() => Some(format!("refusal:{}", event.payload["kind"].as_str().unwrap())),
            kinds::COMMAND_REJECTED => Some(format!("refusal:{}", event.payload["action"])),
            kinds::START_RESULT => Some(format!("{}:{}", event.payload["outcome"].as_str().unwrap(), event.payload["action"])),
            _ => None,
        })
        .collect()
}

fn answered_at(o: &Own) -> Option<i64> {
    seen(o).iter().find(|event| event.kind.as_str() == kinds::START_RESULT).and_then(|event| event.payload.get("at").cloned()).map(|at| {
        let at: TimePoint = serde_json::from_value(at).unwrap();
        at.ticks_in(o.core.root).unwrap()
    })
}

fn lose(core: &Arc<Core>) -> impl FnOnce() + Send + 'static {
    let core = core.clone();
    move || core.device_lost(Some(0), "scripted")
}

fn once(core: &Arc<Core>, name: &'static str, f: impl FnOnce() + Send + 'static) -> Arc<AtomicBool> {
    let (reached, f) = (Arc::new(AtomicBool::new(false)), Mutex::new(Some(f)));
    let flag = reached.clone();
    probe(core, name, move |_| {
        let f = f.lock().unwrap().take();
        if let Some(f) = f {
            flag.store(true, Ordering::SeqCst);
            f();
        }
    });
    reached
}

/// Runs `f` at the `n`th `name` probe from here (0: the next) that this thread reaches holding no lock: a drain reads the time under its block's lock, where only another thread could publish.
fn at_probe(core: &Arc<Core>, name: &'static str, n: usize, f: impl FnOnce() + Send + 'static) -> Arc<AtomicBool> {
    let (reached, f, count) = (Arc::new(AtomicBool::new(false)), Mutex::new(Some(f)), AtomicUsize::new(0));
    let flag = reached.clone();
    probe(core, name, move |_| {
        if line_held() == 0 && count.fetch_add(1, Ordering::SeqCst) == n {
            if let Some(f) = f.lock().unwrap().take() {
                flag.store(true, Ordering::SeqCst);
                f();
            }
        }
    });
    reached
}

/// The owners' turns for `ms` milliseconds of device time.
fn run(o: &mut Own, ms: i64) {
    let until = o.dev() + ms * MS;
    o.drive(until);
}

/// The turns up to just past the issue edge of sample `start`.
fn past_edge(o: &mut Own, start: i64) {
    let (_, due) = edge(o, 0, start);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
}

/// The turns, a millisecond apart, until the stream is idle or lost.
fn settle(o: &mut Own) {
    let until = o.dev() + 300 * MS;
    while o.dev() < until && !matches!(o.phase(0), Phase::Idle | Phase::Lost) {
        o.pass_all();
        o.advance_ns(1_000_000);
    }
    o.pass_all();
}

fn check(o: &Own, facts: &[(u64, Facts)], what: &str) {
    let facts: BTreeMap<ActionId, Facts> = facts.iter().map(|&(id, fact)| (ActionId(id), fact)).collect();
    judge(&seen(o), &facts, what);
    // A test that leaves a repeat playing does it on purpose (UR-33d).
    let _ = o.fake.take_replay_unconfirmed();
    assert!(lock(&o.core.streams).asked.is_empty(), "{what}: a start still waits");
}

fn asked() -> Facts {
    Facts { asks: true, ..Facts::default() }
}
fn refused() -> Facts {
    Facts { refused: true, ..asked() }
}
fn taken() -> Facts {
    Facts { taken: true, ..asked() }
}
fn stopped() -> Facts {
    Facts { stopped: true, ..asked() }
}
fn failed() -> Facts {
    Facts { failed: true, ..asked() }
}

#[test]
fn rm_44_started_at_the_first_sample() {
    // Told after both rounds, at the instant of the first sample, on every port.
    for ports in [1, 2] {
        let mut o = own(small(380_000_000), &[ports], &[LEN]);
        let at = ahead(&o, 0, 30);
        book(&o, 1, Burst::at(at));
        let (start, due) = edge(&o, 0, at);
        o.drive(due - 1);
        assert_eq!(story(&o), [] as [&str; 0], "{ports} ports: uploaded and held, not started");
        past_edge(&mut o, at);
        assert_eq!(story(&o), ["started:1"], "{ports} ports");
        assert_eq!(answered_at(&o), Some(start), "{ports} ports");
        check(&o, &[(1, taken())], "started");
        o.stop(2, 0);
        settle(&mut o);
        assert_eq!(story(&o), ["started:1"], "{ports} ports: a confirmed Stop tells nothing");
    }
}

#[test]
fn rm_44_a_partly_issued_repeat() {
    // Two ports: the plays are the heads of ports 0 and 1, then their first continuations. No answer until every play was taken, or the settle of the ports that took one has ended.
    // Side by side: each rig that lost its device takes a while to go.
    std::thread::scope(|scope| {
        for (refused_play, reached) in (0..4).flat_map(|play| [(play, false), (play, true)]) {
            scope.spawn(move || {
                // Refused before the call reached the device, or failed in it: then the command may be queued.
                let what = format!("play {refused_play} failed, reached {reached}");
                let nothing_taken = refused_play == 0 && !reached;
                // Undisturbed, and with a loss at each device call from the claim on.
                for lost_at in std::iter::once(None).chain((0..).map(Some)) {
                    let mut o = own(small(380_000_000), &[2], &[LEN]);
                    if reached {
                        o.spy.fail_after("replay_play", refused_play);
                    } else {
                        o.spy.fail_unreached_after("replay_play", refused_play);
                    }
                    let at = ahead(&o, 0, 30);
                    book(&o, 1, Burst::at(at));
                    let (_, due) = edge(&o, 0, at);
                    o.drive(due - 1);
                    let early = Arc::new(AtomicBool::new(false));
                    let hit = match lost_at {
                        Some(n) => at_probe(&o.core, "replay_call_checked", n, lose(&o.core)),
                        None => {
                            let (core, early) = (o.core.clone(), early.clone());
                            probe(&o.core, "replay_call_checked", move |_| {
                                if !lock(&core.streams).asked.asked(ActionId(1)) {
                                    early.store(true, Ordering::SeqCst);
                                }
                            });
                            Arc::default()
                        }
                    };
                    o.drive(due + o.core.ticks(2 * IDLE_NS));
                    let mut settled = 0;
                    while o.phase(0) == Phase::Settling {
                        assert_eq!(story(&o), [] as [&str; 0], "{what}: answered before the settle ended");
                        o.pass_all();
                        o.advance_ns(1_000_000);
                        settled += 1;
                        assert!(settled < 300, "{what}");
                    }
                    o.pass_all();
                    let Some(n) = lost_at else {
                        let answer = if nothing_taken { "not_started:1" } else { "uncertain:1" };
                        assert_eq!(story(&o), ["refusal:1", answer], "{what}");
                        assert!(!early.load(Ordering::SeqCst), "{what}: answered while a play was still to be made");
                        check(&o, &[(1, if nothing_taken { asked() } else { failed() })], &what);
                        let _ = o.fake.take_replay_unconfirmed();
                        continue;
                    };
                    let _ = o.fake.take_replay_unconfirmed();
                    if !hit.load(Ordering::SeqCst) {
                        assert!(n > refused_play, "{what}: {n} calls");
                        break;
                    }
                    settle(&mut o);
                    // A loss before the refusal was taken takes the start; after it, the refusal and its own answer.
                    let told = story(&o);
                    if told.contains(&"refusal:1".to_owned()) {
                        let answer = if nothing_taken { "not_started:1" } else { "uncertain:1" };
                        assert_eq!(told.iter().filter(|line| line.ends_with(":1")).collect::<Vec<_>>(), ["refusal:1", answer], "{what}, loss at call {n}: {told:?}");
                        assert!(lock(&o.core.streams).asked.is_empty(), "{what}: {told:?}");
                    } else {
                        assert_eq!(told, ["lost", "uncertain:1"], "{what}, loss at call {n}");
                        check(&o, &[(1, Facts { lost: true, ..asked() })], &what);
                    }
                }
            });
        }
    });
    // A play may also be refused by a full queue, or not made for a time read that fails: the same answers.
    for slot in 0..4 {
        let arm = own(small(380_000_000), &[2], &[LEN]).spy.count("replay_play");
        let mut o = own(fault_config(vec![FakeFault::ReplayOpFailed(arm + slot)]), &[2], &[LEN]);
        let at = ahead(&o, 0, 30);
        book(&o, 1, Burst::at(at));
        past_edge(&mut o, at);
        settle(&mut o);
        let answer = if slot == 0 { "not_started:1" } else { "uncertain:1" };
        assert_eq!(story(&o), ["refusal:1", answer], "queue full at play {slot}: {:?}", reasons(&o));
        assert_eq!(reasons(&o), [super::super::tx::text::issue_queue_full(slot % 2)]);
        let _ = o.fake.take_replay_unconfirmed();
    }
    // Which time read is which is not fixed: every one from the claim on is failed in turn, and those that end the issue are judged.
    let mut unread = Vec::new();
    for n in 0..16 {
        let mut o = own(small(380_000_000), &[2], &[LEN]);
        let at = ahead(&o, 0, 30);
        book(&o, 1, Burst::at(at));
        let (_, due) = edge(&o, 0, at);
        o.drive(due - 1);
        o.spy.fail_after("time_now", n);
        o.drive(due + o.core.ticks(2 * IDLE_NS));
        settle(&mut o);
        if reasons(&o).iter().any(|reason| reason.contains("time could not be read")) {
            let answer = if o.lease_plays().is_empty() { "not_started:1" } else { "uncertain:1" };
            assert_eq!(story(&o), ["refusal:1", answer], "time read {n}: {:?}", reasons(&o));
            unread.push(answer);
        }
        let _ = o.fake.take_replay_unconfirmed();
    }
    assert!(unread.contains(&"not_started:1") && unread.contains(&"uncertain:1"), "{unread:?}");
    // A loss before each lock of the streams from the settle on, `finish_settle`'s among them.
    // Side by side: each rig that lost its device takes a while to go.
    std::thread::scope(|scope| {
        for refused_play in 1..4 {
            scope.spawn(move || {
                for n in 0.. {
                    let what = format!("play {refused_play} refused, a loss at lock {n} of the settle");
                    let mut o = own(small(380_000_000), &[2], &[LEN]);
                    o.spy.fail_unreached_after("replay_play", refused_play);
                    let at = ahead(&o, 0, 30);
                    book(&o, 1, Burst::at(at));
                    past_edge(&mut o, at);
                    assert_eq!(o.phase(0), Phase::Settling, "{what}");
                    let hit = Arc::new(AtomicBool::new(false));
                    let (flag, lose) = (hit.clone(), lose(&o.core));
                    before_lock(
                        o.core.clone(),
                        n,
                        Box::new(move || {
                            flag.store(true, Ordering::SeqCst);
                            lose();
                        }),
                    );
                    // Turns 10 ms apart: a lock of a turn that only waits is like the last.
                    for _ in 0..20 {
                        o.pass_all();
                        o.advance_ns(10_000_000);
                    }
                    assert!(matches!(o.phase(0), Phase::Idle | Phase::Lost), "{what}");
                    on_next_lock(&Mutex::new(()), || {});
                    let _ = o.fake.take_replay_unconfirmed();
                    if !hit.load(Ordering::SeqCst) {
                        assert!(n > 0, "{what}: the settle takes no lock");
                        break;
                    }
                    let told = story(&o);
                    if told.contains(&"refusal:1".to_owned()) {
                        assert_eq!(told.iter().filter(|line| line.ends_with(":1")).collect::<Vec<_>>(), ["refusal:1", "uncertain:1"], "{what}: {told:?}");
                    } else {
                        assert_eq!(told, ["lost", "uncertain:1"], "{what}");
                    }
                    assert!(lock(&o.core.streams).asked.is_empty(), "{what}: {told:?}");
                }
            });
        }
    });
}

/// A 100 000-sample repeat that asked, at its earliest start, whose upload at 8 MB/s runs past its issue edge: late at the claim. `held` before the claim: the booking in the list, for a test to alter.
fn late(policy: LatePolicy, on_time: bool, alter: impl FnOnce(&mut Own)) -> (Own, i64) {
    let mut o = own(small(8_000_000), &[1], &[100_000]);
    let start = o.floor(0, 100_000).floor.k;
    book(&o, 1, Burst { len: 100_000, policy, on_time, ..Burst::at(start) });
    o.owners[0].read_list();
    alter(&mut o);
    run(&mut o, 250);
    (o, start)
}

fn time_errors(o: &Own) -> Vec<String> {
    o.events(kinds::TIME_ERROR).iter().map(|event| event.payload["outcome"].as_str().unwrap().to_owned()).collect()
}

fn reasons(o: &Own) -> Vec<String> {
    seen(o).iter().filter(|event| event.kind.as_str() == kinds::COMMAND_REJECTED).map(|event| event.payload["reason"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn rm_44_replay_ends() {
    use super::super::tx::text;
    // Late and moved: `TIME_ERROR`, `started` at the new start; a marked repeat whole periods on.
    for on_time in [false, true] {
        let (o, start) = late(LatePolicy::SendAsapAndFlag, on_time, |_| {});
        assert_eq!((story(&o), time_errors(&o)), (vec!["started:1".to_owned()], vec!["send_asap".to_owned()]), "on time {on_time}");
        let at = answered_at(&o).unwrap();
        assert_eq!(Some(at), replay_rows(&o, "issue")[0]["at"].as_i64(), "on time {on_time}");
        let moved = at - o.clocks[0].instant(start);
        assert!(moved > 0 && (!on_time || moved % (100_000 * o.clocks[0].n) == 0), "on time {on_time}: moved {moved}");
        check(&o, &[(1, taken())], "late and moved");
    }
    // Its own policy drops it: `TIME_ERROR`, no refusal.
    for (policy, outcome) in [(LatePolicy::DropAndFlag, "drop"), (LatePolicy::RejectAtPlan, "plan_violation")] {
        let (o, _) = late(policy, false, |_| {});
        assert_eq!((story(&o), time_errors(&o)), (vec!["not_started:1".to_owned()], vec![outcome.to_owned()]), "{policy:?}");
        check(&o, &[(1, Facts { dropped: true, ..asked() })], "dropped");
    }
    // It was to move and cannot, or nobody knows how late it is: refused by name.
    type Alter = fn(&mut Own);
    type Case = (&'static str, bool, Alter, Option<String>, &'static [&'static str]);
    let cases: [Case; 3] = [
        (
            "cannot move",
            true,
            |o| {
                let target = TimePoint::new(o.core.root, 0);
                lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.held.values_mut().for_each(|held| held.target = target);
            },
            Some(text::MOVE_CLOCK_RANGE.to_owned()),
            &["refused"],
        ),
        (
            "move refused",
            false,
            |o| {
                let now = o.core.now();
                let in_flight = o.core.tx_in_flight();
                lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).stop_at(now + 200 * MS, in_flight, false);
            },
            Some(text::MOVE_OVERLAPS.to_owned()),
            &["refused"],
        ),
        (
            "lateness unknown",
            false,
            |o| {
                lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.held.values_mut().for_each(|held| held.k = -20_000_000_000_000_000);
            },
            None,
            &[],
        ),
    ];
    for (what, on_time, alter, reason, errors) in cases {
        let (o, _) = late(LatePolicy::SendAsapAndFlag, on_time, alter);
        assert_eq!(story(&o), ["refusal:1", "not_started:1"], "{what}: {:?}", o.rejected_rows());
        if let Some(reason) = reason {
            assert_eq!(reasons(&o), [reason], "{what}");
        }
        assert_eq!(time_errors(&o), errors, "{what}");
        assert_eq!((o.phase(0), o.lease_plays().len()), (Phase::Idle, 0), "{what}");
        check(&o, &[(1, asked())], what);
    }
    // No floor at all: the device's time is past what the lead can be added to.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 30);
    book(&o, 1, Burst::at(at));
    let (_, due) = edge(&o, 0, at);
    o.drive(due - 1);
    o.spy.freeze_time_at(i64::MAX - 1);
    o.owners[0].pass();
    o.spy.freeze_time_at(i64::MIN);
    settle(&mut o);
    assert_eq!(story(&o), ["refusal:1", "not_started:1"], "{:?}", o.rejected_rows());
    assert_eq!((reasons(&o), time_errors(&o), o.lease_plays().len()), (vec![text::LATENESS_UNKNOWN.to_owned()], Vec::new(), 0));
    check(&o, &[(1, asked())], "no floor");
    // The upload, the values and a port that does not confirm refuse it before anything is handed over.
    for what in ["upload failed", "values refused", "unusable at the upload", "unusable at the issue"] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        if what == "upload failed" {
            o.spy.fail_unreached_after("replay_send", 0);
        }
        if what == "values refused" {
            let action = Action::UpdateParameter {
                target: target_of(&o.core.id),
                key: Key::parse("radio.tx.c0.frequency_hz").unwrap(),
                value: Value::num(2.3e9).unwrap(),
                class: ezsdr_kernel::module_api::UpdateClass::Cold,
                at: None,
            };
            o.control.lock().unwrap().book(ezsdr_kernel::module_api::Dispatched::new(ActionId(10), action, Some(o.core.id.clone())));
            o.spy.fail_after("apply", 0);
        }
        let at = ahead(&o, 0, 30);
        book(&o, 1, Burst::at(at));
        if what == "unusable at the upload" {
            with_unusable_port(&o);
        }
        if what == "unusable at the issue" {
            let (_, due) = edge(&o, 0, at);
            o.drive(due - 1);
            with_unusable_port(&o);
        }
        past_edge(&mut o, at);
        assert_eq!(story(&o), ["refusal:1", "not_started:1"], "{what}: {:?}", o.rejected_rows());
        assert_eq!(o.lease_plays().len(), 0, "{what}");
        check(&o, &[(1, asked())], what);
    }
    // A `Stop` before the issue: `not_started`, nothing handed over.
    for passes in [0, 1, 200] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        book(&o, 1, Burst::at(ahead(&o, 0, 30)));
        for _ in 0..passes {
            o.pass_all();
            o.advance_ns(100_000);
        }
        o.stop(2, 0);
        run(&mut o, 40);
        assert_eq!((story(&o), o.lease_plays().len()), (vec!["not_started:1".to_owned()], 0), "after {passes} passes");
        check(&o, &[(1, stopped())], "a Stop before the issue");
    }
    // A `Stop` 4 ms before an issued start: `started`, and after the settle no port is left playing.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 30);
    book(&o, 1, Burst::at(at));
    let (start, _) = edge(&o, 0, at);
    o.drive(start - 4 * MS);
    o.stop(2, 0);
    settle(&mut o);
    run(&mut o, 100);
    assert_eq!(story(&o), ["started:1"]);
    assert!(!o.fake.replay_playing(0));
    let emitted = |o: &Own| (0..).take_while(|&k| o.fake.replay_emitted(0, k).is_some()).count();
    let radiated = emitted(&o);
    run(&mut o, 100);
    assert_eq!(emitted(&o), radiated, "silent from the Stop's bound on");
}

#[test]
fn ur_28b_a_play_whose_answer_failed_is_possibly_queued() {
    // Two ports: the plays are the heads of ports 0 and 1, their first continuations, then the refills. The call fails; the device queued it or did not.
    let settled = |o: &mut Own, what: &str| {
        settle(o);
        assert_eq!(o.phase(0), Phase::Idle, "{what}");
        run(o, 100);
        assert!((0..2).all(|port| !o.fake.replay_playing(port)), "{what}: a port is left playing");
    };
    for queued in [true, false] {
        for slot in 0..6 {
            let what = format!("play {slot}, queued {queued}");
            let arm = own(small(380_000_000), &[2], &[LEN]).spy.count("replay_play");
            let faults = if queued { vec![FakeFault::ReplayPlayUnanswered(arm + slot)] } else { vec![] };
            let mut o = own(fault_config(faults), &[2], &[LEN]);
            if !queued {
                o.spy.fail_after("replay_play", slot);
            }
            let at = ahead(&o, 0, 30);
            book(&o, 1, Burst::at(at));
            past_edge(&mut o, at);
            if slot >= 4 {
                // The refills: handed over once the command before the last has ended.
                let due = accepted(&o, 0)[0].end;
                o.advance_to(due);
                o.pass_all();
                assert_eq!(o.phase(0), Phase::Settling, "{what}");
            }
            let port = slot % 2;
            assert!(stops_of(&o, port) >= 1, "{what}: the port was not stopped");
            settled(&mut o, &what);
            let told: Vec<String> = story(&o);
            if slot < 4 {
                assert_eq!(told, ["refusal:1", "uncertain:1"], "{what}: {:?}", reasons(&o));
            } else {
                assert_eq!(told, ["started:1"], "{what}: {:?}", reasons(&o));
            }
            // Where the port holds nothing its STOP may answer nothing: unusable then, never open.
            assert!(o.owners[0].ports().iter().all(|rec| matches!(rec.state, PortState::Idle | PortState::Unusable)), "{what}");
            assert!(!queued || o.owners[0].ports()[port].state == PortState::Idle, "{what}: a queued command is confirmed by its STOP");
            let _ = o.fake.take_replay_unconfirmed();
        }
    }
    // `Provider::stop` takes the booking's closing state while the failing call is in it: its rows count the command in flight, once, and the owner still stops the port and ends.
    for queued in [true, false] {
        for slot in 0..4 {
            let what = format!("play {slot}, queued {queued}, closed meanwhile");
            let arm = own(small(380_000_000), &[2], &[LEN]).spy.count("replay_play");
            let faults = if queued { vec![FakeFault::ReplayPlayUnanswered(arm + slot)] } else { vec![] };
            let mut o = own(fault_config(faults), &[2], &[LEN]);
            if !queued {
                o.spy.fail_after("replay_play", slot);
            }
            let core = o.core.clone();
            o.spy.on_call_after("replay_play", slot, move || {
                close(&core, 0, 0, By::Stop { lost: false, halted: false });
            });
            let at = ahead(&o, 0, 30);
            book(&o, 1, Burst::at(at));
            past_edge(&mut o, at);
            let written = replay_rows(&o, "end");
            assert_eq!(written.iter().filter(|row| row["radiated"] == true).count(), (slot + 1).min(2), "{what}: {written:?}");
            settled(&mut o, &what);
            assert!(stops_of(&o, slot % 2) >= 1, "{what}");
            assert_eq!(replay_rows(&o, "end"), written, "{what}: written once");
            let _ = o.fake.take_replay_unconfirmed();
        }
    }
    // A call refused before the device is reached proves that nothing was taken.
    let mut o = own(small(380_000_000), &[2], &[LEN]);
    o.spy.fail_unreached_after("replay_play", 0);
    let at = ahead(&o, 0, 30);
    book(&o, 1, Burst::at(at));
    past_edge(&mut o, at);
    assert_eq!((story(&o), o.lines("replay_stop").len()), (vec!["refusal:1".to_owned(), "not_started:1".to_owned()], 0), "{:?}", reasons(&o));
}

#[test]
fn ur_28b_a_failed_play_leaves_its_return_unknown() {
    // The refill's call stalled over the chain's dry edge, may have queued its command after it, and failed: the UNDERFLOW of that edge shows no end of the new command. The port ends where its STOP does.
    let arm = own(small(380_000_000), &[1], &[LEN]).spy.count("replay_play");
    let mut o = own(fault_config(vec![FakeFault::ReplayPlayUnanswered(arm + 2)]), &[1], &[LEN]);
    let at = ahead(&o, 0, 30);
    book(&o, 1, Burst::at(at));
    past_edge(&mut o, at);
    let (due, dry) = (accepted(&o, 0)[0].end, accepted(&o, 0)[1].end);
    let late = dry + 100;
    o.advance_to(due);
    let core = o.core.clone();
    o.spy.on_call("replay_play", move || {
        core.device.host().advance_for_test(Duration::from_nanos(core.ns(dry - due + 1_000) as u64));
        // The command before had begun a little late, so it ran dry a little after the instant the refill was due to begin.
        let mut block = lock(core.replay_block(0));
        let drain = block.drains() + 1;
        block.inject(0, TxReport { code: TxCode::Underflow, tick: Some(late), channel: 0 }, drain);
    });
    o.pass_all();
    assert_eq!((o.phase(0), stops_of(&o, 0)), (Phase::Settling, 1));
    settle(&mut o);
    let end = replay_rows(&o, "end");
    assert!(end.len() == 1 && end[0]["end_kind"] == "observed" && end[0]["end_tick"].as_i64() > Some(late), "{end:?}");
    assert_eq!(o.owners[0].ports()[0].state, PortState::Idle);
    assert!(!o.fake.replay_playing(0), "a port is left playing");
    let _ = o.fake.take_replay_unconfirmed();
}

/// The sentence a `Stop` that port `port` did not confirm is told with.
fn unconfirmed(o: &Own) -> Vec<(serde_json::Value, String)> {
    seen(o)
        .iter()
        .filter(|event| event.kind.as_str() == kinds::COMMAND_REJECTED && event.payload["kind"] == "stop")
        .map(|event| (event.payload["action"].clone(), event.payload["reason"].as_str().unwrap().to_owned()))
        .collect()
}

#[test]
fn ur_39_an_unconfirmed_stop_is_told() {
    use super::super::tx::text;
    let told = |reason: String| vec![(serde_json::Value::Null, reason)];
    // What the port showed of an end decides the sentence: nothing, and it may still transmit; its UNDERFLOW, and only the close failed.
    for (what, silent) in [("the close's ack never comes", true), ("the close is refused", true), ("the STOP fails", false)] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        issued(&mut o, 0, 1);
        match what {
            "the close's ack never comes" => o.spy.withhold_acks(),
            "the close is refused" => o.spy.fail_after("replay_play", 0),
            _ => o.spy.fail_always("replay_stop"),
        }
        o.stop(2, 0);
        o.pass_all();
        assert_eq!(unconfirmed(&o), [], "{what}: not before the deadline");
        settle(&mut o);
        let said = told(if silent { text::stop_unclosed(0) } else { text::stop_unconfirmed(0) });
        assert_eq!(unconfirmed(&o), said, "{what}");
        o.stop(3, 0);
        run(&mut o, 5);
        assert_eq!(unconfirmed(&o), said, "{what}: once for a stream");
        let _ = o.fake.take_replay_unconfirmed();
    }
    // Two ports: one that gave no sign of an end is the one told, though the other also failed to close.
    let mut o = own(small(380_000_000), &[2], &[LEN]);
    issued(&mut o, 0, 1);
    o.spy.withhold_acks();
    let spy = o.spy.clone();
    o.spy.on_call_after("replay_stop", 1, move || spy.fail_always("replay_stop"));
    o.stop(2, 0);
    settle(&mut o);
    assert_eq!(unconfirmed(&o), told(text::stop_unconfirmed(1)));
    let _ = o.fake.take_replay_unconfirmed();
    // `Provider::stop`, and each settlement that no `Stop` asked for, tell none; a user's `Stop` read while one of those settles, or after it failed, is told.
    for cause in ["Provider::stop", "starved", "a partial issue", "device", "late radiated"] {
        for stop in ["none", "while it settles", "after it failed"] {
            if cause == "Provider::stop" && stop != "none" {
                continue;
            }
            let what = format!("{cause}, a Stop {stop}");
            let mut o = match cause {
                "device" => own(fault_config(vec![FakeFault::ReplayDramUnderflow(0, Duration::from_millis(50))]), &[1], &[LEN]),
                "late radiated" => {
                    let lead = own(small(380_000_000), &[1], &[LEN]);
                    own(late_config(lead.lead() + lead.core.ticks(600_000)), &[1], &[LEN])
                }
                _ => own(small(380_000_000), &[2], &[LEN]),
            };
            o.spy.withhold_acks();
            match cause {
                "a partial issue" => {
                    o.spy.fail_unreached_after("replay_play", 1);
                    let at = ahead(&o, 0, 30);
                    book(&o, 1, Burst::at(at));
                    past_edge(&mut o, at);
                }
                "device" => {
                    let start = issued_floor(&mut o, LEN);
                    o.advance_to(start + o.core.ticks(60_000_000));
                    o.pass_all();
                }
                "late radiated" => {
                    issued_floor(&mut o, LEN);
                    let e = o.fake.replay_log().into_iter().find_map(|ev| if let ReplayEvent::Play { no_eob: true, dequeue, .. } = ev { Some(dequeue) } else { None }).expect("the head");
                    o.advance_to(e);
                    o.pass_all();
                }
                _ => {
                    issued(&mut o, 0, 1);
                    if cause == "starved" {
                        o.spy.fail_after("replay_play", 0);
                        while o.phase(0) != Phase::Settling {
                            o.pass_all();
                            o.advance_ns(1_000_000);
                        }
                    } else {
                        lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.halt(ezsdr_radio::CancelReason::ProviderStop);
                        o.pass_all();
                    }
                }
            }
            assert_eq!(o.phase(0), Phase::Settling, "{what}: {:?}", o.names());
            if stop == "while it settles" {
                o.stop(2, 0);
            }
            settle(&mut o);
            assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable, "{what}");
            if stop == "after it failed" {
                assert_eq!(unconfirmed(&o), [], "{what}");
                o.stop(2, 0);
                run(&mut o, 5);
            }
            assert_eq!(unconfirmed(&o), if stop == "none" { Vec::new() } else { told(text::stop_unclosed(0)) }, "{what}: {:?}", o.rejected_rows());
            let _ = o.fake.take_replay_unconfirmed();
        }
    }
    // A confirmed `Stop` is not owed to a later settlement that fails for another reason.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued(&mut o, 0, 1);
    o.stop(2, 0);
    settle(&mut o);
    assert_eq!(o.owners[0].ports()[0].state, PortState::Idle);
    issued(&mut o, 0, 3);
    o.spy.withhold_acks();
    o.spy.fail_after("replay_play", 0);
    while o.phase(0) != Phase::Settling {
        o.pass_all();
        o.advance_ns(1_000_000);
    }
    settle(&mut o);
    assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable);
    assert_eq!(unconfirmed(&o), [], "{:?}", o.rejected_rows());
    let _ = o.fake.take_replay_unconfirmed();
    // A port that its upload left unusable is not one a `Stop` did not confirm.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.spy.fail_after("replay_send", 0);
    book(&o, 1, Burst::at(ahead(&o, 0, 30)));
    run(&mut o, 2);
    assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable);
    o.stop(2, 0);
    run(&mut o, 5);
    assert_eq!(unconfirmed(&o), []);
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn ur_26_a_start_and_a_loss_in_every_order() {
    // (a) The loss between a refusal's section and its sending: the refusal and its own answer, once, after DEVICE_LOST.
    for what in ["values refused", "an upload refused"] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        if what == "an upload refused" {
            o.spy.fail_unreached_after("replay_send", 0);
        }
        if what == "values refused" {
            let action = Action::UpdateParameter {
                target: target_of(&o.core.id),
                key: Key::parse("radio.tx.c0.frequency_hz").unwrap(),
                value: Value::num(2.3e9).unwrap(),
                class: ezsdr_kernel::module_api::UpdateClass::Cold,
                at: None,
            };
            o.control.lock().unwrap().book(ezsdr_kernel::module_api::Dispatched::new(ActionId(10), action, Some(o.core.id.clone())));
            o.spy.fail_after("apply", 0);
        }
        book(&o, 1, Burst::at(ahead(&o, 0, 30)));
        let reached = once(&o.core, "answer_unsent", lose(&o.core));
        run(&mut o, 5);
        assert!(reached.load(Ordering::SeqCst), "{what}");
        assert_eq!(story(&o), ["lost", "refusal:1", "not_started:1"], "{what}");
    }
    // (c) The loss between a `started`, or a sweep's `not_started`, and its sending: that one answer, no `uncertain`.
    for answer in ["started:1", "not_started:1"] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let at = ahead(&o, 0, 30);
        book(&o, 1, Burst::at(at));
        if answer == "not_started:1" {
            o.pass_all();
            o.stop(2, 0);
        }
        let reached = once(&o.core, "answer_unsent", lose(&o.core));
        past_edge(&mut o, at);
        o.pass_all();
        assert!(reached.load(Ordering::SeqCst), "{answer}");
        assert_eq!(story(&o), ["lost", answer]);
        let _ = o.fake.take_replay_unconfirmed();
    }
    // (c) The loss as the Run's end refuses a booking, held or begun: that refusal and its answer, no `uncertain`.
    for begun in [false, true] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let at = ahead(&o, 0, 30);
        book(&o, 1, Burst::at(at));
        if begun {
            o.pass_all();
        }
        lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.halt(ezsdr_radio::CancelReason::ProviderStop);
        let reached = once(&o.core, "answer_unsent", lose(&o.core));
        o.owners.remove(0).shutdown();
        assert!(reached.load(Ordering::SeqCst), "begun {begun}");
        assert_eq!(story(&o), ["lost", "refusal:1", "not_started:1"], "begun {begun}");
        let _ = o.fake.take_replay_unconfirmed();
    }
    // (c) The loss found by the restart of what the Run's end gives up: the same.
    let mut o = own(small(1_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    book(&o, 1, Burst::at(at));
    o.pass_all();
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Uploading);
    o.spy.lose_after("replay_record_restart", 0);
    lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.halt(ezsdr_radio::CancelReason::ProviderStop);
    o.pass_all();
    assert_eq!((o.phase(0), o.spy.count("replay_record_restart")), (Phase::Lost, 1));
    assert_eq!(story(&o), ["refusal:1", "not_started:1", "lost"]);
    let _ = o.fake.take_replay_unconfirmed();
    // (d) The loss just before the booking section: refused by name, nothing booked.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 30);
    let core = o.core.clone();
    on_next_lock(&o.core.streams, move || core.device_lost(Some(0), "scripted"));
    book(&o, 1, Burst::at(at));
    run(&mut o, 5);
    let told = story(&o);
    assert_eq!(told.iter().filter(|line| *line != "lost").collect::<Vec<_>>(), ["refusal:1", "refused:1"], "{told:?}");
    assert!(!lock(&o.core.streams).replay.holds(0));
    check(&o, &[(1, refused())], "(d)");
}

#[test]
fn rm_44_a_start_that_nothing_holds_is_answered() {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    book(&o, 1, Burst::at(ahead(&o, 0, 30)));
    o.owners[0].read_list();
    // In the owner's hand it is still alive.
    let held = lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.held.pop_first().expect("held").1;
    o.owners[0].read_list();
    assert_eq!(story(&o), [] as [&str; 0]);
    // Dropped by an exit nobody thought of. Its answer is sent after the section.
    let core = o.core.clone();
    let sent = once(&o.core, "answer_unsent", move || assert!(core.streams.try_lock().is_ok(), "an answer under the streams lock"));
    drop(held);
    assert_eq!(story(&o), [] as [&str; 0], "no answer where it is dropped");
    o.owners[0].read_list();
    o.owners[0].read_list();
    assert_eq!(story(&o), ["not_started:1"]);
    assert!(sent.load(Ordering::SeqCst));
    assert!(lock(&o.core.streams).asked.is_empty());
    // The booking the owner uploads is alive in no list.
    let mut o = own(small(8_000_000), &[1], &[100_000]);
    book(&o, 1, Burst { len: 100_000, ..Burst::at(ahead(&o, 0, 200)) });
    o.pass_all();
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Uploading);
    assert_eq!(story(&o), [] as [&str; 0]);
}

#[test]
fn ur_26_a_burst_booked_after_the_run_stopped_is_refused() {
    for ask in [true, false] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let core = o.core.clone();
        let reached = once(&o.core, "tx_book_cut_checked", move || {
            let mut streams = lock(&core.streams);
            let now = core.now();
            streams.stop = Some((now, ezsdr_kernel::module_api::StopMode::Orderly));
            streams.end(&core, now, false, false);
            core.release_streams(streams);
        });
        let at = ahead(&o, 0, 30);
        book(&o, 1, Burst { asks: ask, ..Burst::at(at) });
        assert!(reached.load(Ordering::SeqCst));
        // The owner's turns, past the issue edge, until its own `Shutdown` comes.
        past_edge(&mut o, at);
        assert_eq!(o.lease_plays().len(), 0, "asks {ask}: nothing is played after the stop");
        let refused: &[&str] = if ask { &["refusal:1", "refused:1"] } else { &["refusal:1"] };
        assert_eq!(story(&o), refused, "asks {ask}");
        assert_eq!(reasons(&o), ["UR-26: the Run is being stopped"]);
        o.owners.remove(0).shutdown();
        assert_eq!(story(&o), refused, "asks {ask}");
    }
}

// ------------------------------------------------------------------------------------------------------------ every lock

/// Runs `f` before the `n`th taking of the streams' lock from here.
fn before_lock(core: Arc<Core>, n: usize, f: Box<dyn FnOnce()>) {
    on_streams_lock_n(&core, n + 1, f);
}

#[test]
fn rm_44_a_loss_or_a_stop_before_every_lock() {
    // A thread a script: the hooks are the thread's own.
    std::thread::scope(|scope| {
        for script in ["plain", "a head refused", "a continuation refused", "a Stop unconfirmed", "an upload that fails"] {
            std::thread::Builder::new().name(script.to_owned()).spawn_scoped(scope, move || every_lock(script)).unwrap();
        }
    });
}

/// Books `action` now, or, inside uhd-control's own booking (its mutex held by this thread), at the next lock of the streams outside it.
fn stop_outside_control(core: Arc<Core>, control: Arc<Mutex<Control>>, action: ezsdr_kernel::module_api::Dispatched) {
    if let Ok(mut control) = control.try_lock() {
        return control.book(action);
    }
    let streams = core.clone();
    on_next_lock(&streams.streams, move || stop_outside_control(core, control, action));
}

fn every_lock(script: &str) {
    for (stop, asks) in [(false, true), (true, true), (false, false), (true, false)] {
        for n in 0.. {
            let what = format!("{script}, stop {stop}, asks {asks}, lock {n}");
            let mut o = own(small(380_000_000), &[1], &[LEN]);
            match script {
                "an upload that fails" => o.spy.fail_unreached_after("replay_send", 0),
                "a head refused" => o.spy.fail_unreached_after("replay_play", 0),
                "a continuation refused" => o.spy.fail_unreached_after("replay_play", 1),
                "a Stop unconfirmed" => o.spy.withhold_acks(),
                _ => {}
            }
            let at = ahead(&o, 0, 30);
            let hit = Arc::new(AtomicBool::new(false));
            let (flag, core, control, action) = (hit.clone(), o.core.clone(), o.control.clone(), o.stop_action(8, 0));
            let act: Box<dyn FnOnce()> = Box::new(move || {
                flag.store(true, Ordering::SeqCst);
                if stop { stop_outside_control(core, control, action) } else { core.device_lost(Some(0), "scripted") }
            });
            // A loss may fall on uhd-control's booking too; a Stop only on what follows it.
            let mut act = Some(act);
            if !stop {
                before_lock(o.core.clone(), n, act.take().unwrap());
            }
            book(&o, 1, Burst { asks, ..Burst::at(at) });
            if let Some(act) = act {
                before_lock(o.core.clone(), n, act);
            }
            // Only the turns that do something: the upload's, the issue edge's and the settle's. A lock of an idle turn is like the last.
            for _ in 0..4 {
                o.pass_all();
                o.advance_ns(1_000_000);
            }
            let (_, due) = edge(&o, 0, at);
            o.advance_to(due.max(o.dev()));
            o.pass_all();
            o.pass_all();
            // The Stop that ends the script.
            o.stop(9, 0);
            let until = o.dev() + 300 * MS;
            while o.dev() < until && !matches!(o.phase(0), Phase::Idle | Phase::Lost) {
                o.pass_all();
                o.advance_ns(10_000_000);
            }
            o.pass_all();
            on_next_lock(&Mutex::new(()), || {});
            let reached = hit.load(Ordering::SeqCst);
            let told = story(&o);
            let of = |f: &dyn Fn(&str) -> bool| told.iter().enumerate().filter(|(_, line)| line.ends_with(":1") && f(line)).map(|(i, _)| i).collect::<Vec<_>>();
            let (answers, refusals) = (of(&|line| !line.starts_with("refusal")), of(&|line| line.starts_with("refusal")));
            assert_eq!(answers.len(), usize::from(asks), "{what}: {told:?}");
            assert!(refusals.len() <= 1 && answers.iter().all(|a| refusals.iter().all(|r| r < a)), "{what}: {told:?}");
            assert!(told.iter().filter(|line| *line == "refusal:stop").count() <= 1, "{what}: {told:?}");
            assert!(lock(&o.core.streams).asked.is_empty(), "{what}: {told:?}");
            let _ = o.fake.take_replay_unconfirmed();
            if !reached {
                if asks {
                    let answer = match script {
                        "plain" | "a Stop unconfirmed" => "started:1",
                        "a continuation refused" => "uncertain:1",
                        _ => "not_started:1",
                    };
                    assert!(told.contains(&answer.to_owned()), "{what}, undisturbed: {told:?}");
                }
                assert_eq!(told.contains(&"refusal:stop".to_owned()), script == "a Stop unconfirmed", "{what}, undisturbed: {told:?}");
                break;
            }
        }
    }
}

// ------------------------------------------------------------------------------------------------------------ the random lane

const EPISODES: [&str; 16] = [
    "refused at receipt",
    "dropped at receipt",
    "taken",
    "taken, moved",
    "dropped at the claim",
    "a head refused",
    "another head refused",
    "a continuation refused",
    "an upload that fails",
    "a port unusable",
    "stopped before the issue",
    "stopped after the start",
    "a late acknowledgement",
    "a loss while settling",
    "a loss before the issue",
    "after a loss",
];

#[test]
fn rm_44_random_starts_on_replay() {
    let mut rng = Rng(44);
    let mut seen_kinds = BTreeMap::<&str, usize>::new();
    let mut outcomes = BTreeMap::<String, usize>::new();
    for episode in 0..160 {
        let kind = EPISODES[rng.below(EPISODES.len() as u64) as usize];
        let asks = rng.below(4) != 0;
        let ms = 30 + rng.below(20) as i64;
        let what = format!("episode {episode}: {kind}, asks {asks}, {ms} ms ahead");
        let slow = matches!(kind, "taken, moved" | "dropped at the claim");
        let len = if slow { 100_000 } else { LEN };
        let mut o = own(small(if slow { 8_000_000 } else { 380_000_000 }), &[2], &[len]);
        let start = if slow { o.floor(0, len).floor.k } else { ahead(&o, 0, ms) };
        let burst = Burst { len, asks, ..Burst::at(start) };
        let mut issued_at_its_start = false;
        let facts = match kind {
            "refused at receipt" => {
                book(&o, 1, Burst { repeat: false, ..burst });
                refused()
            }
            "dropped at receipt" => {
                book(&o, 1, Burst { start: 0, ..burst });
                Facts { dropped: true, ..refused() }
            }
            "taken" => {
                book(&o, 1, burst);
                issued_at_its_start = true;
                taken()
            }
            "taken, moved" => {
                book(&o, 1, Burst { policy: LatePolicy::SendAsapAndFlag, ..burst });
                taken()
            }
            "dropped at the claim" => {
                book(&o, 1, burst);
                Facts { dropped: true, ..asked() }
            }
            "a head refused" => {
                o.spy.fail_unreached_after("replay_play", 0);
                book(&o, 1, burst);
                asked()
            }
            "another head refused" | "a continuation refused" => {
                o.spy.fail_unreached_after("replay_play", if kind.starts_with("another") { 1 } else { 2 + rng.below(2) as usize });
                book(&o, 1, burst);
                failed()
            }
            "an upload that fails" => {
                o.spy.fail_unreached_after("replay_send", 0);
                book(&o, 1, burst);
                asked()
            }
            "a port unusable" => {
                book(&o, 1, burst);
                with_unusable_port(&o);
                asked()
            }
            "stopped before the issue" => {
                book(&o, 1, burst);
                for _ in 0..rng.below(100) {
                    o.pass_all();
                    o.advance_ns(100_000);
                }
                o.stop(9, 0);
                stopped()
            }
            "stopped after the start" | "a late acknowledgement" => {
                if kind.starts_with("a late") {
                    o.spy.withhold_acks();
                }
                book(&o, 1, burst);
                past_edge(&mut o, start);
                o.stop(9, 0);
                taken()
            }
            "a loss while settling" => {
                o.spy.fail_unreached_after("replay_play", 1);
                book(&o, 1, burst);
                past_edge(&mut o, start);
                assert_eq!(o.phase(0), Phase::Settling, "{what}");
                o.core.device_lost(Some(0), "scripted");
                Facts { lost: true, ..asked() }
            }
            "a loss before the issue" => {
                book(&o, 1, burst);
                for _ in 0..rng.below(100) {
                    o.pass_all();
                    o.advance_ns(100_000);
                }
                o.core.device_lost(Some(0), "scripted");
                Facts { lost: true, ..asked() }
            }
            _ => {
                o.core.device_lost(Some(0), "scripted");
                book(&o, 1, burst);
                refused()
            }
        };
        run(&mut o, 130);
        settle(&mut o);
        check(&o, &[(1, Facts { asks, ..facts })], &what);
        if issued_at_its_start && asks {
            assert_eq!(answered_at(&o), Some(o.clocks[0].instant(start)), "{what}");
        }
        assert_eq!(unconfirmed(&o).len(), usize::from(kind == "a late acknowledgement"), "{what}");
        *seen_kinds.entry(kind).or_default() += 1;
        for line in story(&o).iter().filter(|line| line.ends_with(":1") && !line.starts_with("refusal")) {
            *outcomes.entry(line.clone()).or_default() += 1;
        }
        let _ = o.fake.take_replay_unconfirmed();
    }
    assert_eq!(seen_kinds.len(), EPISODES.len(), "{seen_kinds:?}");
    for outcome in ["refused:1", "started:1", "not_started:1", "uncertain:1"] {
        assert!(outcomes.get(outcome).copied().unwrap_or(0) > 0, "{outcomes:?}");
    }
}
