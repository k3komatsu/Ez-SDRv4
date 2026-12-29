//! RM-44 on uhd-tx: what becomes of a transmit start that asked. uhd-control books through `Control::book` and the owner runs its own turns, on one thread, on `control_rig`'s fake; a pause is
//! a `Core::probe` or a send hook, and every verdict is read from the events. One sample is 1 us, 200 root ticks.

use super::e1::{MS, at};
use super::e2b::{control_rig, control_rig_with};
use super::*;
use crate::provider::generator::Rng;
use crate::provider::starts_tests::start_judge::{Facts, judge};
use crate::provider::test_support::{ApplyFails, on_next_lock, probe, target_of};
use ezsdr_kernel::event::{Event, EventKind, Severity};
use ezsdr_kernel::spec::{Key, Scalar, Value};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

const UNDERFLOWED: &str = "UR-22: the device burst underflowed; burst not resumed";
const REOPEN: &str = "UR-22: cancelled because the TX streamer could not be reopened";
const CANCELLED: &str = "UR-22: the repeat switch was cancelled with the repeat it replaces";

type Meta = BTreeMap<Key, Value>;

fn meta(entries: &[(&str, Value)]) -> Meta {
    entries.iter().map(|(name, value)| (Key::parse(name).unwrap(), value.clone())).collect()
}

fn asks() -> (&'static str, Value) {
    ("radio.report_start", Value::from(true))
}

fn mark(name: &str) -> (&'static str, Value) {
    ("radio.tx.start", Value::Scalar(Scalar::from(name)))
}

struct Tx44 {
    rig: SwitchRig,
    seen: Vec<Event>,
    ms: i64,
}

impl std::ops::Deref for Tx44 {
    type Target = SwitchRig;
    fn deref(&self) -> &SwitchRig {
        &self.rig
    }
}

impl std::ops::DerefMut for Tx44 {
    fn deref_mut(&mut self) -> &mut SwitchRig {
        &mut self.rig
    }
}

/// Wave 0 is 2 000 samples, wave 1 one sample, wave 2 200.
fn waves() -> Vec<Vec<Iq>> {
    vec![vec![OLD; 2_000], vec![NEW; 1], vec![NEW; 200]]
}

impl Tx44 {
    fn new(faults: Vec<FakeFault>) -> Tx44 {
        Tx44::on(control_rig(waves(), faults))
    }

    fn on(rig: SwitchRig) -> Tx44 {
        Tx44 { rig, seen: Vec::new(), ms: 0 }
    }

    #[allow(clippy::too_many_arguments)]
    fn burst(&mut self, id: u64, k: i64, wave: usize, repeat: bool, policy: LatePolicy, metadata: Meta) {
        let SwitchRig { control, core, clock, waves, .. } = &mut self.rig;
        book_with(control, core, id, 0, *clock, k, &waves[wave], repeat, policy, metadata);
    }

    /// A finite `send` of wave `wave` at `k` that asks.
    fn send_at(&mut self, id: u64, k: i64, wave: usize) {
        self.burst(id, k, wave, false, LatePolicy::DropAndFlag, meta(&[asks()]));
    }

    fn switch(&mut self, id: u64, k: i64, wave: usize, asking: bool) {
        let mut metadata = meta(&[mark("switch")]);
        if asking {
            metadata.extend(meta(&[asks()]));
        }
        self.burst(id, k, wave, true, LatePolicy::SendAsapAndFlag, metadata);
    }

    fn stop(&mut self, id: u64) {
        let SwitchRig { control, core, .. } = &mut self.rig;
        control.book(Dispatched::new(ActionId(id), Action::Stop { target: Some(target_of(&core.tx_id)) }, Some(core.tx_id.clone())));
    }

    /// The owner's turns, a millisecond of device time apart, up to `until` ms.
    fn run(&mut self, until: i64) {
        let (from, to) = (self.ms, until.max(self.ms));
        let SwitchRig { core, time, device, tx, .. } = &mut self.rig;
        turns(core, time, device, tx, from, to, 1);
        self.ms = to;
    }

    fn events(&mut self) -> &[Event] {
        let now = TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0);
        let new = self.rig.events.drain(now);
        self.seen.extend(new);
        &self.seen
    }

    /// The loss, the refusals and the answers, in order.
    fn story(&mut self) -> Vec<String> {
        self.events()
            .iter()
            .filter_map(|event| match event.kind.as_str() {
                EventKind::DEVICE_LOST => Some("lost".to_owned()),
                ezsdr_radio::kinds::COMMAND_REJECTED => Some(format!("refusal:{}", event.payload["action"])),
                ezsdr_radio::kinds::START_RESULT => Some(format!("{}:{}", event.payload["outcome"].as_str().unwrap(), event.payload["action"])),
                _ => None,
            })
            .collect()
    }

    fn reasons(&mut self) -> Vec<(u64, String)> {
        self.events()
            .iter()
            .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED)
            .map(|event| (event.payload["action"].as_u64().unwrap_or(0), event.payload["reason"].as_str().unwrap().to_owned()))
            .collect()
    }

    fn time_errors(&mut self) -> usize {
        self.events().iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).count()
    }

    /// The judge, the `at` of each `started` (a sample of the transmit clock), and an empty map (J6).
    fn judge(&mut self, facts: &[(u64, Facts)], starts: &[(u64, i64)], what: &str) {
        self.events();
        let facts: BTreeMap<ActionId, Facts> = facts.iter().map(|&(id, fact)| (ActionId(id), fact)).collect();
        let answers = judge(&self.seen, &facts, what);
        for &(id, k) in starts {
            assert_eq!(answers[&ActionId(id)].at, Some(self.rig.clock.instant(k)), "{what}: Action {id}'s first sample");
        }
        assert!(lock(&self.rig.core.streams).asked.is_empty(), "{what}: a start still waits");
    }

    /// The sends that carry samples, without the open-time flushes.
    fn sends(&self) -> Vec<String> {
        self.rig.device.calls().into_iter().filter(|call| call.starts_with("tx_send ") && !call.contains("at=- ")).collect()
    }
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

// ------------------------------------------------------------------------------------------------------------ 1, 2: the question

#[test]
fn rm_44_the_question_is_a_bool() {
    let mut rig = Tx44::new(Vec::new());
    rig.send_at(1, 20_000, 2);
    rig.burst(2, 30_000, 2, false, LatePolicy::DropAndFlag, meta(&[("radio.report_start", Value::from(false)), mark("on_time")]));
    rig.burst(3, 40_000, 2, false, LatePolicy::DropAndFlag, Meta::new());
    for (id, value) in [(4, Value::from(1)), (5, Value::from("true"))] {
        rig.burst(id, 50_000 + id as i64 * 1_000, 2, false, LatePolicy::DropAndFlag, meta(&[("radio.report_start", value)]));
    }
    rig.run(60);
    assert_eq!(rig.reasons().iter().map(|(id, _)| *id).collect::<Vec<_>>(), [4, 5], "`false` and no question are taken");
    assert_eq!(rig.sends().iter().filter(|send| send.contains("sob=true")).count(), 3, "{:?}", rig.sends());
    rig.judge(&[(1, taken())], &[(1, 20_000)], "the question");
}

#[test]
fn rm_44_every_refusal_is_answered() {
    let mut rig = Tx44::new(Vec::new());
    at(&rig, MS);
    rig.send_at(1, 100_000, 0);
    // Overlap, two marks, the switch with nothing playing, past the clock, and after the loss.
    rig.send_at(2, 101_000, 2);
    rig.burst(3, 200_000, 2, false, LatePolicy::DropAndFlag, meta(&[asks(), mark("on_time"), ("radio.tx.bogus", Value::from(1))]));
    rig.switch(4, 200_000, 2, true);
    rig.send_at(5, i64::MAX / 100, 2);
    rig.burst(6, 500, 2, false, LatePolicy::DropAndFlag, meta(&[asks(), mark("on_time")]));
    rig.core.device_lost(Some(0), "scripted");
    rig.send_at(7, 300_000, 2);
    rig.ms = 1;
    rig.run(2);
    assert_eq!(rig.reasons().iter().map(|(id, _)| *id).collect::<Vec<_>>(), [2, 3, 4, 5, 6, 7]);
    let mut facts: Vec<(u64, Facts)> = [2, 3, 4, 5, 6, 7].map(|id| (id, refused())).to_vec();
    facts.push((1, Facts { lost: true, ..asked() }));
    rig.judge(&facts, &[], "every refusal");
}

// ------------------------------------------------------------------------------------------------------------ 3, 6: started

#[test]
fn rm_44_started_at_the_first_sample() {
    // An idle stream, then a repeat behind it, asked before either is sent.
    let mut rig = Tx44::new(Vec::new());
    rig.send_at(1, 20_000, 0);
    rig.burst(2, 30_000, 2, true, LatePolicy::DropAndFlag, meta(&[asks()]));
    rig.run(1);
    assert_eq!(rig.story(), [] as [&str; 0], "booked is no fact");
    rig.run(50);
    rig.judge(&[(1, taken()), (2, taken())], &[(1, 20_000), (2, 30_000)], "idle");
    let event = rig.events().iter().find(|event| event.kind.as_str() == ezsdr_radio::kinds::START_RESULT).unwrap().clone();
    assert_eq!((&event.source, event.severity), (&ezsdr_kernel::event::EventSource::Node { node: rig.core.id.clone() }, Severity::Info), "{event:?}");

    // A switch of a 40 ms period starts at its boundary.
    let mut rig = Tx44::on(control_rig(vec![vec![OLD; 40_000], vec![NEW; 1_000]], Vec::new()));
    rig.burst(1, 2_000, 0, true, LatePolicy::DropAndFlag, Meta::new());
    rig.run(3);
    rig.switch(2, 3_000, 1, true);
    rig.run(10);
    assert_eq!(rig.story(), [] as [&str; 0], "the boundary is not sent yet");
    rig.run(60);
    rig.judge(&[(2, taken())], &[(2, 42_000)], "a switch");

    // An LO that locks after 40 ms.
    let mut rig = Tx44::new(vec![FakeFault::LoUnlocked { dir: Dir::Tx, chan: 0, hz: F2, reads: 40 }]);
    {
        let SwitchRig { control, core, .. } = &mut rig.rig;
        book_frequency(control, core, 9, F2);
    }
    rig.send_at(1, 200_000, 2);
    let before = rig.core.device.host().now();
    rig.run(1);
    assert!(rig.core.device.host().now() - before >= Wall::from_millis(40), "the LO wait");
    assert_eq!(rig.story(), [] as [&str; 0], "configured is not started");
    rig.run(210);
    rig.judge(&[(1, taken())], &[(1, 200_000)], "after the LO");
}

#[test]
fn rm_44_a_moved_start_answers_once() {
    // The host is late for a repeat: it moves and starts later.
    let mut rig = Tx44::new(Vec::new());
    rig.burst(1, 20_000, 2, true, LatePolicy::SendAsapAndFlag, meta(&[asks()]));
    at(&rig, 50 * MS);
    rig.ms = 50;
    rig.run(70);
    let first = rig.sends()[0].clone();
    let tick: i64 = first.split("at=").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
    let k = (tick - rig.clock.origin) / rig.clock.n;
    assert!(k > 50_000, "{first}");
    assert_eq!(rig.time_errors(), 1);
    rig.judge(&[(1, taken())], &[(1, k)], "moved at dispatch");

    // A switch the underflow's gap moves: it resumes the repeat at R.
    let (mut rig, resumed) = paused_switch(Vec::new());
    rig.run(resumed / 1_000 + 20);
    assert_eq!(rig.story(), ["started:1", "started:2"]);
    rig.judge(&[(1, taken()), (2, taken())], &[(1, 2_000), (2, resumed)], "moved by the gap");
}

/// A repeat (1) and a switch (2), both asking, the switch joined at 15 000 and found expired: the repeat resumes and the switch is open, unsent, at `R`, which is returned.
fn paused_switch(faults: Vec<FakeFault>) -> (Tx44, i64) {
    paused_switch_with(faults, |_| {})
}

/// As `paused_switch`, with `before` run when the switch is joined and the repeat has not yet resumed.
fn paused_switch_with(faults: Vec<FakeFault>, before: impl FnOnce(&Tx44)) -> (Tx44, i64) {
    let mut rig = Tx44::on(control_rig(vec![vec![OLD; 1_000], vec![NEW; 300]], faults));
    rig.burst(1, 2_000, 0, true, LatePolicy::DropAndFlag, meta(&[asks()]));
    rig.run(3);
    rig.switch(2, 3_000, 1, true);
    drain_tx(&mut rig.tx);
    rig.tx.with_book(|book| book.open.as_mut().expect("the repeat is handed").next = 15_000);
    assert!(rig.tx.step(), "the held switch joins the open burst at its boundary");
    before(&rig);
    at(&rig, rig.clock.instant(15_001));
    assert!(rig.tx.step(), "expired: the repeat resumes");
    let resumed = rig.tx.open_next().expect("paused until R");
    rig.ms = 16;
    (rig, resumed)
}

// ------------------------------------------------------------------------------------------------------------ 4, 5: Stop

#[test]
fn rm_44_a_stop_before_the_first_sample() {
    for what in ["unread", "held", "open and unsent", "configuring", "waiting for the LO"] {
        let faults = if what == "waiting for the LO" { vec![FakeFault::LoUnlocked { dir: Dir::Tx, chan: 0, hz: F2, reads: usize::MAX }] } else { Vec::new() };
        let mut rig = Tx44::new(faults);
        if matches!(what, "configuring" | "waiting for the LO") {
            let SwitchRig { control, core, .. } = &mut rig.rig;
            book_frequency(control, core, 8, F2);
        }
        rig.send_at(1, 20_000, 0);
        let reached = match what {
            "configuring" | "waiting for the LO" => {
                let core = rig.core.clone();
                Some(once(&rig.core, if what == "configuring" { "tx_configure_before_mark" } else { "apply" }, move || {
                    let mut streams = lock(&core.streams);
                    let now = core.now();
                    streams.stream_mut(stream_key(Dir::Tx, 0)).stop_at(now, core.tx_in_flight(), false);
                    streams.stream_mut(stream_key(Dir::Tx, 0)).book.list.halt(ezsdr_radio::CancelReason::Stop);
                    core.release_streams(streams);
                }))
            }
            _ => {
                if what != "unread" {
                    drain_tx(&mut rig.tx);
                }
                if what == "open and unsent" {
                    let held = rig.tx.take_held(20_000).expect("held");
                    rig.tx.with_book(|book| book.take(held, 20_000));
                }
                rig.stop(2);
                None
            }
        };
        rig.run(40);
        assert!(reached.is_none_or(|reached| reached.load(Ordering::SeqCst)), "{what}");
        assert_eq!(rig.sends(), [] as [String; 0], "{what}");
        assert_eq!(rig.story(), ["not_started:1"], "{what}");
        rig.judge(&[(1, stopped())], &[], what);
    }
}

#[test]
fn rm_44_a_stop_and_a_refused_configure() {
    for stop in [false, true] {
        let mut rig = Tx44::on(control_rig_with(waves(), Vec::new(), |device| -> Arc<dyn Device> { Arc::new(ApplyFails::new(device, Dir::Tx, Some(0))) }));
        {
            let SwitchRig { control, core, .. } = &mut rig.rig;
            book_frequency(control, core, 8, F2);
        }
        rig.send_at(1, 20_000, 0);
        let core = rig.core.clone();
        let reached = once(&rig.core, "tx_configure_before_mark", move || {
            if stop {
                lock(&core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.halt(ezsdr_radio::CancelReason::Stop);
            }
        });
        rig.run(30);
        assert!(reached.load(Ordering::SeqCst));
        assert_eq!(rig.story(), ["refusal:1", "not_started:1"], "stop {stop}");
        rig.judge(&[(1, asked())].map(|(id, f)| (id, Facts { stopped: stop, ..f })), &[], "a refused configure");
    }
}

// ------------------------------------------------------------------------------------------------------------ 7, 9: late

#[test]
fn rm_14_a_late_send_with_the_mark_is_refused_and_answered() {
    let mut rig = Tx44::new(Vec::new());
    at(&rig, 20 * MS);
    rig.burst(1, 100, 2, false, LatePolicy::DropAndFlag, meta(&[asks(), mark("on_time")]));
    assert_eq!(rig.story(), ["refusal:1", "refused:1"], "at receipt");
    rig.burst(2, 30_000, 2, false, LatePolicy::DropAndFlag, meta(&[asks(), mark("on_time")]));
    drain_tx(&mut rig.tx);
    at(&rig, 40 * MS);
    rig.ms = 40;
    rig.run(41);
    assert_eq!(rig.story()[2..], ["refusal:2", "not_started:2"], "at dispatch");
    assert_eq!((rig.time_errors(), rig.sends().len()), (0, 0));
    rig.judge(&[(1, refused()), (2, asked())], &[], "marked");

    // A Stop queued while the owner decides tells that end: no refusal.
    let mut rig = Tx44::new(Vec::new());
    rig.burst(1, 30_000, 2, false, LatePolicy::DropAndFlag, meta(&[asks(), mark("on_time")]));
    drain_tx(&mut rig.tx);
    at(&rig, 40 * MS);
    rig.ms = 40;
    let core = rig.core.clone();
    let reached = once(&rig.core, "tx_step_guarded", move || lock(&core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.halt(ezsdr_radio::CancelReason::Stop));
    rig.run(41);
    assert!(reached.load(Ordering::SeqCst));
    assert_eq!(rig.story(), ["not_started:1"], "{:?}", rig.reasons());
    rig.judge(&[(1, stopped())], &[], "marked, behind a Stop");
}

#[test]
fn rm_44_a_burst_its_policy_drops() {
    let mut rig = Tx44::new(Vec::new());
    at(&rig, 20 * MS);
    rig.send_at(1, 100, 2);
    rig.send_at(2, 30_000, 2);
    drain_tx(&mut rig.tx);
    at(&rig, 40 * MS);
    rig.ms = 40;
    rig.run(41);
    assert_eq!(rig.story(), ["refused:1", "not_started:2"]);
    assert_eq!((rig.time_errors(), rig.sends().len()), (2, 0));
    rig.judge(&[(1, Facts { refused: true, dropped: true, ..asked() }), (2, Facts { dropped: true, ..asked() })], &[], "dropped");
}

// ------------------------------------------------------------------------------------------------------------ 10: the first send

#[test]
fn rm_44_the_first_send_decides() {
    let cases: [(&str, Vec<FakeFault>, &[&str], Facts); 5] = [
        ("taken whole", vec![], &["started:1"], taken()),
        ("taken in part", vec![FakeFault::ShortSend(0)], &["started:1"], taken()),
        ("not taken", vec![FakeFault::StalledSend(0)], &["refusal:1", "not_started:1"], asked()),
        ("failed", vec![FakeFault::FailSend(0)], &["refusal:1", "uncertain:1"], failed()),
        ("a later send fails", vec![FakeFault::FailSend(1)], &["started:1", "refusal:null"], taken()),
    ];
    for (what, faults, story, facts) in cases {
        let mut rig = Tx44::on(control_rig(vec![vec![OLD; 20_000]], faults.clone()));
        rig.send_at(1, 20_000, 0);
        rig.run(60);
        assert_eq!(rig.story(), story, "{what}: {:?}", rig.sends());
        rig.judge(&[(1, facts)], &if story[0].starts_with("started") { vec![(1, 20_000)] } else { vec![] }, what);
        // The same send that did not ask: refused by name where nothing of it is certain, and no answer.
        let mut rig = Tx44::on(control_rig(vec![vec![OLD; 20_000]], faults));
        rig.burst(1, 20_000, 0, false, LatePolicy::DropAndFlag, Meta::new());
        rig.run(60);
        let unasked: Vec<&str> = story.iter().filter(|line| line.starts_with("refusal")).copied().collect();
        assert_eq!(rig.story(), unasked, "{what}, not asked");
    }
    // The send's error is the loss: the loss answers.
    let mut rig = Tx44::new(vec![FakeFault::Lost(Wall::from_millis(25))]);
    rig.send_at(1, 30_000, 0);
    let (device, time, core) = (rig.device.clone(), rig.time.clone(), rig.core.clone());
    rig.device.on_next_send(move || {
        time.advance_to(core.at(30 * MS)).expect("the Core's clock reaches the loss");
        device.set_time(30 * MS);
    });
    for ms in 0..30 {
        rig.run(ms);
        if rig.core.is_lost() {
            break;
        }
    }
    assert_eq!(rig.story(), ["lost", "uncertain:1"], "{:?}", rig.sends());
    rig.judge(&[(1, Facts { lost: true, ..asked() })], &[], "the send is the loss");

    // A repeat that resumes answers no second time.
    let mut rig = Tx44::new(Vec::new());
    rig.burst(1, 2_000, 0, true, LatePolicy::DropAndFlag, meta(&[asks()]));
    rig.run(3);
    let tick = rig.clock.instant(3_000);
    rig.tx.report(TxReport { code: TxCode::Underflow, tick: Some(tick), channel: 0 });
    rig.run(30);
    assert_eq!(rig.story(), ["started:1"]);
    rig.judge(&[(1, taken())], &[(1, 2_000)], "resumed");
}

// ------------------------------------------------------------------------------------------------------------ 11: joined

/// Runs until A's samples are handed but its last, which is held for a burst that may follow.
fn hand_a(rig: &mut Tx44) {
    assert!(try_hand_a(rig), "A is not handed: {:?}", rig.sends());
}

fn try_hand_a(rig: &mut Tx44) -> bool {
    (0..30).any(|ms| {
        rig.run(ms);
        rig.sends().iter().any(|send| send.contains("n=999 "))
    })
}

/// A (not asking, 2 000 samples at 20 000) and B behind it at 22 000, which asks.
fn joined(faults: Vec<FakeFault>, b: usize) -> Tx44 {
    let mut rig = Tx44::new(faults);
    rig.burst(1, 20_000, 0, false, LatePolicy::DropAndFlag, Meta::new());
    hand_a(&mut rig);
    rig.send_at(2, 22_000, b);
    rig.run(40);
    rig
}

/// The ordinal, among the sends, of the one that carries A's held sample alone ahead of B.
fn tail_send() -> usize {
    let mut rig = joined(Vec::new(), 2);
    let sends = rig.sends();
    let story = rig.story();
    assert_eq!(story, ["started:2"], "{:?} {sends:?}", rig.reasons());
    rig.judge(&[(2, taken())], &[(2, 22_000)], "joined");
    sends.iter().position(|send| send.contains(" n=1 ")).unwrap_or_else(|| panic!("{sends:?}"))
}

#[test]
fn rm_44_a_joined_burst_answers_for_itself() {
    let tail = tail_send();
    // One sample, told as it is joined.
    let mut rig = joined(Vec::new(), 1);
    rig.judge(&[(2, taken())], &[(2, 22_000)], "one sample");
    // A loss before the close may follow it (RM-44).
    let mut rig = Tx44::new(Vec::new());
    rig.burst(1, 20_000, 0, false, LatePolicy::DropAndFlag, Meta::new());
    hand_a(&mut rig);
    rig.send_at(2, 22_000, 1);
    let core = rig.core.clone();
    probe(&rig.core, "answer_unsent", move |_| core.device_lost(Some(0), "scripted"));
    rig.run(40);
    assert_eq!(rig.story(), ["lost", "started:2"]);
    for (what, fault, story, facts) in [
        ("A's tail fails", FakeFault::FailSend(tail), ["refusal:2", "not_started:2"], asked()),
        ("A's tail stalls", FakeFault::StalledSend(tail), ["refusal:2", "not_started:2"], asked()),
        ("B's own send fails", FakeFault::FailSend(tail + 1), ["refusal:2", "uncertain:2"], failed()),
        ("B's own send stalls", FakeFault::StalledSend(tail + 1), ["refusal:2", "not_started:2"], asked()),
    ] {
        let mut rig = joined(vec![fault], 2);
        let answered: Vec<String> = rig.story().into_iter().filter(|line| line.ends_with(":2")).collect();
        assert_eq!(answered, story, "{what}: {:?}", rig.sends());
        rig.judge(&[(2, facts)], &[], what);
    }
}

// ------------------------------------------------------------------------------------------------------------ 12: ends with another

#[test]
fn rm_44_bookings_that_end_with_another() {
    // A reopen that fails: the open booking of which nothing was sent, the held one, and one read after the clock ended.
    let mut rig = Tx44::new(vec![FakeFault::TxOpenFails(1)]);
    rig.send_at(1, 100_000, 0);
    rig.send_at(2, 200_000, 2);
    drain_tx(&mut rig.tx);
    let held = rig.tx.take_held(100_000).expect("held");
    rig.tx.with_book(|book| book.take(held, 100_000));
    rig.tx.chain().mark_reopen_needed();
    assert!(rig.tx.pass());
    assert!(rig.tx.clock.is_none());
    rig.send_at(3, 300_000, 2);
    drain_tx(&mut rig.tx);
    assert_eq!(rig.story(), ["refusal:1", "not_started:1", "refusal:2", "not_started:2", "refusal:null", "refusal:3", "not_started:3"], "{:?}", rig.reasons());
}

/// B at A's end, taken as the open booking with nothing sent: the state between `join_open` and B's first send.
fn joined_unsent(metadata: Meta) -> Tx44 {
    let mut rig = Tx44::new(Vec::new());
    rig.burst(1, 20_000, 0, false, LatePolicy::DropAndFlag, Meta::new());
    hand_a(&mut rig);
    rig.burst(2, 22_000, 2, false, LatePolicy::DropAndFlag, metadata);
    drain_tx(&mut rig.tx);
    let held = rig.tx.take_held(22_000).expect("B is held");
    rig.tx.with_book(|book| book.take(held, 22_000));
    rig
}

#[test]
fn rm_44_a_booking_of_which_nothing_was_sent_is_refused_or_judged_alone() {
    // The device burst underflows: B, joined and unsent, is refused by name.
    let mut rig = joined_unsent(meta(&[asks()]));
    rig.tx.report(TxReport { code: TxCode::SeqError, tick: None, channel: 0 });
    drain_tx(&mut rig.tx);
    assert_eq!(rig.reasons(), [(2, UNDERFLOWED.to_owned())]);
    assert_eq!(rig.story(), ["refusal:2", "not_started:2"]);
    // A queued Stop tells that end itself.
    let mut rig = joined_unsent(meta(&[asks()]));
    rig.stop(9);
    rig.tx.report(TxReport { code: TxCode::SeqError, tick: None, channel: 0 });
    drain_tx(&mut rig.tx);
    assert_eq!(rig.story(), ["not_started:2"]);
    // The timeline expires: B goes back to the held ones and is judged alone, by its mark or its policy.
    for marked in [false, true] {
        let mut metadata = meta(&[asks()]);
        if marked {
            metadata.extend(meta(&[mark("on_time")]));
        }
        let mut rig = joined_unsent(metadata);
        at(&rig, 40 * MS);
        rig.ms = 40;
        rig.run(42);
        let story: &[&str] = if marked { &["refusal:2", "not_started:2"] } else { &["not_started:2"] };
        assert_eq!(rig.story(), story, "marked {marked}: {:?}", rig.reasons());
        assert_eq!(rig.time_errors(), usize::from(!marked), "marked {marked}");
        rig.judge(&[(2, Facts { dropped: true, ..asked() })], &[], "expired");
    }
}

#[test]
fn rm_44_a_cancelled_switch_and_a_late_verdict_that_fails_are_named() {
    // A switch whose payload is unread when the repeat it replaces is abandoned.
    let mut rig = Tx44::on(control_rig(vec![vec![OLD; 1_000], vec![NEW; 1_000]], Vec::new()));
    rig.burst(1, 2_000, 0, true, LatePolicy::DropAndFlag, meta(&[asks()]));
    rig.run(3);
    rig.switch(2, 3_000, 1, true);
    rig.tx.report(TxReport { code: TxCode::SeqError, tick: None, channel: 0 });
    drain_tx(&mut rig.tx);
    assert_eq!(rig.story(), ["started:1", "refusal:2", "not_started:2"]);
    assert_eq!(rig.reasons(), [(2, CANCELLED.to_owned())]);
    // A switch open and unsent is refused once, as cancelled.
    let (mut rig, _) = paused_switch(Vec::new());
    rig.tx.report(TxReport { code: TxCode::SeqError, tick: None, channel: 0 });
    drain_tx(&mut rig.tx);
    assert_eq!(rig.story(), ["started:1", "refusal:2", "not_started:2"]);
    assert_eq!(rig.reasons(), [(2, CANCELLED.to_owned())]);
    // The dispatch's late verdict cannot be made: the refusal names the Action.
    let mut rig = Tx44::new(Vec::new());
    rig.send_at(1, 20_000, 2);
    drain_tx(&mut rig.tx);
    let clock = rig.tx.clock.expect("a clock");
    rig.tx.clock = Some(Clock { domain: ClockDomainId { node: clock.domain.node, local: 999 }, ..clock });
    rig.run(20);
    assert_eq!(rig.story(), ["refusal:1", "not_started:1"], "{:?}", rig.reasons());
}

/// From now on, whether the streams lock was free at each drop of a booking's payload on this thread.
fn freed(core: &Arc<Core>) -> std::rc::Rc<std::cell::RefCell<Vec<bool>>> {
    let seen: std::rc::Rc<std::cell::RefCell<Vec<bool>>> = Default::default();
    let (core, record) = (core.clone(), seen.clone());
    super::super::ON_RELEASED_DROP.with(|hook| *hook.borrow_mut() = Some(Box::new(move || record.borrow_mut().push(core.streams.try_lock().is_ok()))));
    seen
}

#[test]
fn rm_44_a_displaced_or_cancelled_booking_is_freed_outside_the_streams_lock() {
    // The switch the gap passed replaces the paused repeat: the repeat's booking goes.
    let mut rig = Tx44::on(control_rig(vec![vec![OLD; 1_000], vec![NEW; 300]], Vec::new()));
    rig.burst(1, 2_000, 0, true, LatePolicy::DropAndFlag, Meta::new());
    rig.run(3);
    rig.switch(2, 3_000, 1, true);
    drain_tx(&mut rig.tx);
    let seen = freed(&rig.core);
    let tick = rig.clock.instant(2_500);
    rig.tx.report(TxReport { code: TxCode::Underflow, tick: Some(tick), channel: 0 });
    rig.run(10);
    assert_eq!(*seen.borrow(), [true], "a replaced repeat: {:?}", rig.reasons());
    // A switch cancelled with its repeat, its payload unread or held.
    for held in [false, true] {
        let mut rig = Tx44::on(control_rig(vec![vec![OLD; 1_000], vec![NEW; 1_000]], Vec::new()));
        rig.burst(1, 2_000, 0, true, LatePolicy::DropAndFlag, Meta::new());
        rig.run(3);
        rig.switch(2, 3_000_000, 1, true);
        if held {
            drain_tx(&mut rig.tx);
        }
        let seen = freed(&rig.core);
        rig.tx.report(TxReport { code: TxCode::SeqError, tick: None, channel: 0 });
        drain_tx(&mut rig.tx);
        assert_eq!(rig.reasons(), [(2, CANCELLED.to_owned())], "held {held}");
        assert_eq!(*seen.borrow(), [true], "a cancelled switch, held {held}");
    }
    super::super::ON_RELEASED_DROP.with(|hook| *hook.borrow_mut() = None);
}

#[test]
fn rm_44_a_begun_repeat_of_a_failed_reopen_is_a_note() {
    // The repeat has begun: the reopen that fails while it is paused ends it with a nameless refusal, whether or not it was told `started`.
    for asking in [true, false] {
        let mut rig = Tx44::new(vec![FakeFault::TxOpenFails(1)]);
        rig.burst(1, 2_000, 0, true, LatePolicy::DropAndFlag, if asking { meta(&[asks()]) } else { Meta::new() });
        rig.run(3);
        let tick = rig.clock.instant(3_000);
        rig.tx.report(TxReport { code: TxCode::Underflow, tick: Some(tick), channel: 0 });
        rig.tx.chain().mark_reopen_needed();
        assert!(rig.tx.pass());
        assert!(rig.tx.clock.is_none());
        let reasons = rig.reasons();
        assert!(reasons.contains(&(0, REOPEN.to_owned())) && reasons.iter().all(|(by, _)| *by == 0), "asking {asking}: {reasons:?}");
    }
}

#[test]
fn rm_44_a_switch_its_own_first_send_refuses_is_refused_once() {
    // Paused until R, the switch is open with nothing sent, so the abandon its own send brings also cancels it.
    let (mut rig, resumed) = paused_switch(Vec::new());
    rig.run(resumed / 1_000 + 20);
    let tick = format!("at={} ", rig.clock.instant(resumed));
    let ordinal = rig.sends().iter().position(|send| send.contains(&tick)).unwrap_or_else(|| panic!("{:?}", rig.sends()));
    for (fault, answer, facts) in [(FakeFault::StalledSend(ordinal), "not_started:2", asked()), (FakeFault::FailSend(ordinal), "uncertain:2", failed())] {
        let (mut rig, resumed) = paused_switch(vec![fault.clone()]);
        rig.run(resumed / 1_000 + 20);
        let own: Vec<String> = rig.story().into_iter().filter(|line| line.ends_with(":2")).collect();
        assert_eq!(own, ["refusal:2", answer], "{fault:?}: {:?}", rig.reasons());
        if matches!(fault, FakeFault::StalledSend(_)) {
            assert!(lock(&rig.core.rec).rejected.iter().any(|row| row["reason"] == CANCELLED), "the cancellation is the Manifest's row");
        }
        rig.judge(&[(1, taken()), (2, facts)], &[(1, 2_000)], "a switch's own send");
    }
}

// ------------------------------------------------------------------------------------------------------------ 13, 16: the loss

#[test]
fn rm_44_a_loss_answers_every_open_start() {
    let mut rig = Tx44::new(Vec::new());
    rig.burst(1, 2_000, 0, true, LatePolicy::DropAndFlag, meta(&[asks()]));
    rig.run(3);
    rig.switch(2, 30_000, 2, true);
    drain_tx(&mut rig.tx);
    rig.core.device_lost(Some(0), "scripted");
    rig.run(40);
    assert_eq!(rig.story(), ["started:1", "lost", "uncertain:2"]);
    rig.judge(&[(1, taken()), (2, Facts { lost: true, ..asked() })], &[(1, 2_000)], "a repeat and its switch");
    let mut rig = Tx44::new(Vec::new());
    rig.send_at(1, 100_000, 2);
    drain_tx(&mut rig.tx);
    rig.core.device_lost(Some(0), "scripted");
    rig.run(1);
    rig.tx.shutdown();
    assert_eq!(rig.story(), ["lost", "uncertain:1"], "held, also past the shutdown");
}

#[test]
fn ur_26_a_start_and_a_loss_in_every_order() {
    // (a) The loss between a refusal's section and its sending: the refusal and its own answer, once, after DEVICE_LOST.
    let tail = tail_send();
    for what in ["a configure", "a reopen", "a dispatch", "a first send", "a failed first send", "a tail"] {
        let mut rig = match what {
            "a configure" => Tx44::on(control_rig_with(waves(), Vec::new(), |device| -> Arc<dyn Device> { Arc::new(ApplyFails::new(device, Dir::Tx, Some(0))) })),
            "a reopen" => Tx44::new(vec![FakeFault::TxOpenFails(1)]),
            "a first send" => Tx44::new(vec![FakeFault::StalledSend(0)]),
            "a failed first send" => Tx44::new(vec![FakeFault::FailSend(0)]),
            "a tail" => Tx44::new(vec![FakeFault::FailSend(tail)]),
            _ => Tx44::new(Vec::new()),
        };
        let reached = once(&rig.core, "answer_unsent", lose(&rig.core));
        let id = if what == "a tail" { 2 } else { 1 };
        match what {
            "a configure" => {
                let SwitchRig { control, core, .. } = &mut rig.rig;
                book_frequency(control, core, 8, F2);
                rig.send_at(1, 20_000, 2);
                rig.run(30);
            }
            "a reopen" => {
                rig.send_at(1, 100_000, 2);
                drain_tx(&mut rig.tx);
                rig.tx.chain().mark_reopen_needed();
                assert!(rig.tx.pass());
            }
            "a dispatch" => {
                rig.burst(1, 20_000, 2, false, LatePolicy::DropAndFlag, meta(&[asks(), mark("on_time")]));
                drain_tx(&mut rig.tx);
                at(&rig, 40 * MS);
                rig.ms = 40;
                rig.run(41);
            }
            "a first send" | "a failed first send" => {
                rig.send_at(1, 20_000, 2);
                rig.run(30);
            }
            _ => {
                rig.burst(1, 20_000, 0, false, LatePolicy::DropAndFlag, Meta::new());
                hand_a(&mut rig);
                rig.send_at(2, 22_000, 2);
                rig.run(40);
            }
        }
        assert!(reached.load(Ordering::SeqCst), "{what}");
        let story: Vec<String> = rig.story().into_iter().filter(|line| line == "lost" || line.ends_with(&format!(":{id}"))).collect();
        let answer = if what == "a failed first send" { "uncertain" } else { "not_started" };
        assert_eq!(story, ["lost".to_owned(), format!("refusal:{id}"), format!("{answer}:{id}")], "{what}: {:?}", rig.reasons());
    }

    // (b) The loss has taken the start and is not told yet: a cancellation answers nothing, and a refusal then is a row and no event.
    for what in ["a cancellation", "a refused configure"] {
        let mut rig = match what {
            "a refused configure" => Tx44::on(control_rig_with(waves(), Vec::new(), |device| -> Arc<dyn Device> { Arc::new(ApplyFails::new(device, Dir::Tx, Some(0))) })),
            _ => Tx44::new(Vec::new()),
        };
        let (untold, reached) = std::sync::mpsc::channel();
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        once(&rig.core, "loss_untold", move || {
            untold.send(()).unwrap();
            gate.lock().unwrap().recv().unwrap();
        });
        let lost = rig.core.clone();
        let mut thread = None;
        if what == "a cancellation" {
            rig.send_at(1, 20_000, 2);
            drain_tx(&mut rig.tx);
            rig.stop(2);
            thread = Some(std::thread::spawn(move || lost.device_lost(Some(0), "scripted")));
            reached.recv().unwrap();
            drain_tx(&mut rig.tx);
        } else {
            let SwitchRig { control, core, .. } = &mut rig.rig;
            book_frequency(control, core, 8, F2);
            rig.send_at(1, 20_000, 2);
            let lose = Arc::new(Mutex::new(Some((lost, reached))));
            let spawned = Arc::new(Mutex::new(None));
            let slot = spawned.clone();
            once(&rig.core, "tx_configure_before_mark", move || {
                let (lost, reached) = lose.lock().unwrap().take().unwrap();
                *slot.lock().unwrap() = Some(std::thread::spawn(move || lost.device_lost(Some(0), "scripted")));
                reached.recv().unwrap();
            });
            rig.run(2);
            thread = spawned.lock().unwrap().take().or(thread);
        }
        let story = rig.story();
        assert!(story.iter().all(|line| !line.ends_with(":1")), "{what}, no answer yet: {story:?}");
        release.send(()).unwrap();
        thread.unwrap_or_else(|| panic!("{what}: the pause was not reached")).join().unwrap();
        let own: Vec<String> = rig.story().into_iter().filter(|line| line == "lost" || line.ends_with(":1")).collect();
        assert_eq!(own, ["lost", "uncertain:1"], "{what}: {:?}", rig.reasons());
        if what == "a refused configure" {
            assert!(lock(&rig.core.rec).rejected.iter().any(|row| row["kind"] == "tx_burst"), "the refusal is the Manifest's row");
        }
    }

    // (c) The loss before the send's completion settles: uncertain, and no refusal.
    for fault in [None, Some(FakeFault::FailSend(0)), Some(FakeFault::StalledSend(0))] {
        let mut rig = Tx44::new(fault.clone().into_iter().collect());
        rig.send_at(1, 20_000, 2);
        rig.device.on_next_send(lose(&rig.core));
        rig.run(30);
        assert_eq!(rig.story(), ["lost", "uncertain:1"], "{fault:?}");
    }
    // At the answer of `started`, and of the sweep's `not_started`: one answer, no `uncertain`.
    for stopped in [false, true] {
        let mut rig = Tx44::new(Vec::new());
        rig.send_at(1, 20_000, 2);
        if stopped {
            drain_tx(&mut rig.tx);
            rig.stop(2);
        }
        let reached = once(&rig.core, "answer_unsent", lose(&rig.core));
        rig.run(30);
        assert!(reached.load(Ordering::SeqCst));
        assert_eq!(rig.story(), ["lost".to_owned(), if stopped { "not_started:1".to_owned() } else { "started:1".to_owned() }], "stopped {stopped}");
    }
}

// ------------------------------------------------------------------------------------------------------------ 25

#[test]
fn rm_44_a_start_that_nothing_holds_is_answered() {
    let mut rig = Tx44::new(Vec::new());
    rig.send_at(1, 20_000, 2);
    drain_tx(&mut rig.tx);
    // In the owner's hand it is still alive.
    let held = rig.tx.take_held(20_000).expect("held");
    drain_tx(&mut rig.tx);
    assert_eq!(rig.story(), [] as [&str; 0]);
    // Dropped by an exit nobody thought of. Its answer is sent after the section.
    let core = rig.core.clone();
    let sent = once(&rig.core, "answer_unsent", move || assert!(core.streams.try_lock().is_ok(), "an answer under the streams lock"));
    drop(held);
    assert_eq!(rig.story(), [] as [&str; 0], "no answer where it is dropped");
    drain_tx(&mut rig.tx);
    drain_tx(&mut rig.tx);
    assert_eq!(rig.story(), ["not_started:1"]);
    assert!(sent.load(Ordering::SeqCst));
    assert!(lock(&rig.core.streams).asked.is_empty());
}

#[test]
fn ur_26_a_burst_booked_after_the_run_stopped_is_refused() {
    for ask in [true, false] {
        let mut rig = Tx44::new(Vec::new());
        at(&rig, MS);
        rig.ms = 1;
        rig.device.trace_sends(100);
        // `Provider::stop`'s section between uhd-control's look at the cut and its booking: past the origin the clock's segment is not cut.
        let core = rig.core.clone();
        let reached = once(&rig.core, "tx_book_cut_checked", move || {
            let mut streams = lock(&core.streams);
            let now = core.now();
            streams.stop = Some((now, ezsdr_kernel::module_api::StopMode::Orderly));
            streams.end(&core, now, false, false);
            core.release_streams(streams);
        });
        rig.burst(1, 20_000, 2, false, LatePolicy::DropAndFlag, meta(&ask.then(asks).into_iter().collect::<Vec<_>>()));
        assert!(reached.load(Ordering::SeqCst));
        // uhd-tx's turns until its own `Shutdown` comes.
        rig.run(40);
        assert_eq!(rig.device.sends().len(), 0, "asks {ask}: nothing is sent after the stop");
        let refused: &[&str] = if ask { &["refusal:1", "refused:1"] } else { &["refusal:1"] };
        assert_eq!(rig.story(), refused, "asks {ask}");
        assert_eq!(rig.reasons(), [(1, "UR-26: the Run is being stopped".to_owned())]);
        rig.tx.shutdown();
        assert_eq!((rig.story(), rig.device.sends().len()), (refused.iter().map(|&line| line.to_owned()).collect::<Vec<_>>(), 0), "asks {ask}");
    }
}

// ------------------------------------------------------------------------------------------------------------ every lock

/// Runs `f` before the `n`th taking of the streams' lock from here.
fn before_lock(core: Arc<Core>, n: usize, f: Box<dyn FnOnce()>) {
    let streams = core.clone();
    on_next_lock(&streams.streams, move || if n == 0 { f() } else { before_lock(core, n - 1, f) });
}

#[test]
fn rm_44_a_loss_or_a_stop_before_every_lock() {
    let tail = tail_send();
    for script in ["plain", "joined", "switch", "repeat", "expiry", "a reopen that fails", "a tail that fails"] {
        // `quiet`: the script's last start does not ask.
        for (stop, quiet) in [(false, false), (true, false), (false, true), (true, true)] {
            for n in 0.. {
                let what = format!("{script}, stop {stop}, quiet {quiet}, lock {n}");
                let mut rig = Tx44::new(match script {
                    "a reopen that fails" => vec![FakeFault::TxOpenFails(1)],
                    "a tail that fails" => vec![FakeFault::FailSend(tail)],
                    _ => Vec::new(),
                });
                let last = |on: bool| if on && !quiet { meta(&[asks()]) } else { Meta::new() };
                let hit = Arc::new(AtomicBool::new(false));
                let (flag, core) = (hit.clone(), rig.core.clone());
                before_lock(
                    rig.core.clone(),
                    n,
                    Box::new(move || {
                        flag.store(true, Ordering::SeqCst);
                        if !stop {
                            return core.device_lost(Some(0), "scripted");
                        }
                        let mut streams = lock(&core.streams);
                        let now = core.now();
                        streams.stream_mut(stream_key(Dir::Tx, 0)).stop_at(now, core.tx_in_flight(), false);
                        streams.stream_mut(stream_key(Dir::Tx, 0)).book.list.halt(ezsdr_radio::CancelReason::Stop);
                        core.release_streams(streams);
                    }),
                );
                let mut ids = vec![1];
                match script {
                    "plain" => rig.burst(1, 20_000, 2, false, LatePolicy::DropAndFlag, last(true)),
                    "repeat" => rig.burst(1, 20_000, 2, true, LatePolicy::DropAndFlag, last(true)),
                    "switch" => {
                        rig.burst(1, 2_000, 0, true, LatePolicy::DropAndFlag, meta(&[asks()]));
                        rig.run(3);
                        ids.push(2);
                        rig.switch(2, 3_000, 2, !quiet);
                    }
                    "joined" | "a tail that fails" => {
                        rig.send_at(1, 20_000, 0);
                        // A Stop or a loss here may come before A is handed.
                        try_hand_a(&mut rig);
                        ids.push(2);
                        rig.burst(2, 22_000, 2, false, LatePolicy::DropAndFlag, last(true));
                    }
                    "a reopen that fails" => {
                        rig.send_at(1, 100_000, 2);
                        ids.push(2);
                        rig.burst(2, 200_000, 2, false, LatePolicy::DropAndFlag, last(true));
                        drain_tx(&mut rig.tx);
                        rig.tx.chain().mark_reopen_needed();
                        rig.tx.pass();
                    }
                    _ => {
                        rig.send_at(1, 20_000, 0);
                        ids.push(2);
                        rig.burst(2, 40_000, 2, false, LatePolicy::DropAndFlag, last(true));
                        rig.run(18);
                        at(&rig, 30 * MS);
                        rig.ms = 30;
                    }
                }
                rig.run(60);
                on_next_lock(&Mutex::new(()), || {});
                drain_tx(&mut rig.tx);
                let story = rig.story();
                if !hit.load(Ordering::SeqCst) {
                    let quiet_id = ids.last().copied().filter(|_| quiet);
                    for &id in ids.iter().filter(|&&id| Some(id) != quiet_id) {
                        let expected = match script {
                            "a reopen that fails" => format!("refusal:{id}"),
                            "a tail that fails" if id == 2 => format!("refusal:{id}"),
                            _ => format!("started:{id}"),
                        };
                        assert!(story.contains(&expected), "{what}, undisturbed: {story:?}");
                    }
                    break;
                }
                for &id in &ids {
                    let at = |line: &dyn Fn(&str) -> bool| story.iter().enumerate().filter(|(_, l)| l.ends_with(&format!(":{id}")) && line(l)).map(|(i, _)| i).collect::<Vec<_>>();
                    let (answers, refusals) = (at(&|l| !l.starts_with("refusal")), at(&|l| l.starts_with("refusal")));
                    // A start the script never booked, because the Stop or the loss came first, is refused at receipt.
                    let asked = !(quiet && ids.last() == Some(&id));
                    assert_eq!(answers.len(), usize::from(asked), "{what}: {story:?}");
                    assert!(refusals.len() <= 1 && answers.iter().all(|a| refusals.iter().all(|r| r < a)), "{what}: {story:?}");
                    if asked && story[answers[0]].starts_with("uncertain") {
                        assert!(refusals.is_empty() && story.iter().position(|l| l == "lost").is_some_and(|l| l < answers[0]), "{what}: {story:?}");
                    }
                }
                assert!(lock(&rig.core.streams).asked.is_empty(), "{what}: {story:?}");
            }
        }
    }
}

// ------------------------------------------------------------------------------------------------------------ the random lane

const EPISODES: [&str; 18] = [
    "refused at receipt",
    "dropped at receipt",
    "dropped at dispatch",
    "marked, late at dispatch",
    "taken whole",
    "taken in part",
    "not taken",
    "failed",
    "joined",
    "joined, the tail fails",
    "joined, its own send fails",
    "a cancelled switch",
    "a failed reopen",
    "after a loss",
    "stopped before the send",
    "a Stop at a pause",
    "a loss at the send",
    "a loss before the send",
];

#[test]
fn rm_44_random_starts_on_uhd_tx() {
    let tail = tail_send();
    let mut rng = Rng(44);
    let mut seen = BTreeMap::<&str, usize>::new();
    for episode in 0..600 {
        let kind = EPISODES[rng.below(EPISODES.len() as u64) as usize];
        let asking = rng.below(4) != 0;
        let k = 20_000 + rng.below(40) as i64 * 1_000;
        let question = || if asking { meta(&[asks()]) } else { Meta::new() };
        let faults = match kind {
            "taken in part" => vec![FakeFault::ShortSend(0)],
            "not taken" => vec![FakeFault::StalledSend(0)],
            "failed" => vec![FakeFault::FailSend(0)],
            "joined, the tail fails" => vec![FakeFault::FailSend(tail)],
            "joined, its own send fails" => vec![FakeFault::FailSend(tail + 1)],
            "a failed reopen" => vec![FakeFault::TxOpenFails(1)],
            _ => Vec::new(),
        };
        let what = format!("episode {episode}: {kind}, asking {asking}, at {k}");
        let mut rig = Tx44::new(faults);
        let (mut id, mut at_sample) = (1, None);
        let until = k / 1_000 + 20;
        let facts = match kind {
            "refused at receipt" => {
                let mut metadata = question();
                metadata.extend(meta(&[("radio.tx.bogus", Value::from(1))]));
                rig.burst(1, k, 2, false, LatePolicy::DropAndFlag, metadata);
                refused()
            }
            "dropped at receipt" => {
                at(&rig, 10 * MS);
                rig.ms = 10;
                rig.burst(1, 100, 2, false, LatePolicy::DropAndFlag, question());
                Facts { refused: true, dropped: true, ..asked() }
            }
            "dropped at dispatch" | "marked, late at dispatch" => {
                let mut metadata = question();
                if kind.starts_with("marked") {
                    metadata.extend(meta(&[mark("on_time")]));
                }
                rig.burst(1, k, 2, false, LatePolicy::DropAndFlag, metadata);
                drain_tx(&mut rig.tx);
                rig.ms = until;
                at(&rig, until * MS);
                Facts { dropped: true, ..asked() }
            }
            "taken whole" | "taken in part" => {
                rig.burst(1, k, 0, false, LatePolicy::DropAndFlag, question());
                at_sample = Some(k);
                taken()
            }
            "not taken" => {
                rig.burst(1, k, 0, false, LatePolicy::DropAndFlag, question());
                asked()
            }
            "failed" => {
                rig.burst(1, k, 0, false, LatePolicy::DropAndFlag, question());
                failed()
            }
            "joined" | "joined, the tail fails" | "joined, its own send fails" => {
                rig.burst(1, 20_000, 0, false, LatePolicy::DropAndFlag, Meta::new());
                hand_a(&mut rig);
                id = 2;
                rig.burst(2, 22_000, 2, false, LatePolicy::DropAndFlag, question());
                match kind {
                    "joined" => {
                        at_sample = Some(22_000);
                        taken()
                    }
                    "joined, the tail fails" => asked(),
                    _ => failed(),
                }
            }
            "a cancelled switch" => {
                rig.burst(1, 2_000, 0, true, LatePolicy::DropAndFlag, Meta::new());
                rig.run(3);
                id = 2;
                rig.switch(2, k, 2, asking);
                rig.tx.report(TxReport { code: TxCode::SeqError, tick: None, channel: 0 });
                asked()
            }
            "a failed reopen" => {
                rig.burst(1, 100_000 + k, 2, false, LatePolicy::DropAndFlag, question());
                drain_tx(&mut rig.tx);
                rig.tx.chain().mark_reopen_needed();
                assert!(rig.tx.pass(), "{what}");
                asked()
            }
            "after a loss" => {
                rig.core.device_lost(Some(0), "scripted");
                rig.burst(1, k, 2, false, LatePolicy::DropAndFlag, question());
                refused()
            }
            "stopped before the send" => {
                rig.burst(1, k, 2, rng.below(2) == 0, LatePolicy::DropAndFlag, question());
                if rng.below(2) == 0 {
                    drain_tx(&mut rig.tx);
                }
                rig.stop(9);
                stopped()
            }
            "a Stop at a pause" => {
                rig.burst(1, k, 2, false, LatePolicy::DropAndFlag, question());
                let core = rig.core.clone();
                once(&rig.core, "tx_step_guarded", move || {
                    let mut streams = lock(&core.streams);
                    streams.stream_mut(stream_key(Dir::Tx, 0)).book.list.halt(ezsdr_radio::CancelReason::Stop);
                });
                stopped()
            }
            "a loss at the send" => {
                rig.burst(1, k, 2, false, LatePolicy::DropAndFlag, question());
                once(&rig.core, "tx_send_planned", lose(&rig.core));
                Facts { lost: true, ..asked() }
            }
            _ => {
                rig.burst(1, k, 2, false, LatePolicy::DropAndFlag, question());
                once(&rig.core, "tx_step_guarded", lose(&rig.core));
                Facts { lost: true, ..asked() }
            }
        };
        rig.run(until);
        drain_tx(&mut rig.tx);
        let facts = Facts { asks: asking, ..facts };
        rig.judge(&[(id, facts)], &at_sample.filter(|_| asking).map(|k| (id, k)).into_iter().collect::<Vec<_>>(), &what);
        // A refusal by name, asked or not, wherever nothing but a Stop, a loss or the burst's own policy did not end it.
        let named = rig.reasons().iter().any(|(by, _)| *by == id);
        let expected = !matches!(
            kind,
            "dropped at receipt"
                | "dropped at dispatch"
                | "taken whole"
                | "taken in part"
                | "joined"
                | "stopped before the send"
                | "a Stop at a pause"
                | "a loss at the send"
                | "a loss before the send"
        );
        assert_eq!(named, expected, "{what}: {:?}", rig.reasons());
        *seen.entry(kind).or_default() += 1;
    }
    for kind in EPISODES {
        assert!(seen.get(kind).is_some_and(|&n| n > 0), "{kind} never ran: {seen:?}");
    }
}
