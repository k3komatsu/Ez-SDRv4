//! RM-44 on uhd-control and uhd-rx: what becomes of a receive start that asked, and UR-29's 1 s rule. uhd-control books through `Control::book` and uhd-rx runs its own turns, on one thread;
//! a pause is a `Core::probe`, and every verdict is read from the events.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration as Wall;

use ezsdr_kernel::event::{Action, ActionId, Event, EventCollector, EventKind, EventSource, Severity};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::module_api::{ActionReceiver, Dispatched};
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::stream::{BackPressure, DataLink, LatePolicy, PublishOutcome};
use ezsdr_kernel::time::{AbsoluteDeadline, ManualTimeAuthority, TimePoint};
use ezsdr_radio::kinds;
use ezsdr_radio::payloads::StartOutcome;
use ezsdr_radio::timeline::Channels;

use super::control::{Control, Start};
use super::core::{Clock, Core, lock, stream_key};
use super::generator::Rng;
use super::rx::Rx;
use super::test_support::{self, LockSpy, ScriptedLink, target_of};
use crate::device::{Device, DeviceError, Dir, FakeConfig, FakeFault, RxRecv};

#[path = "../../../ezsdr-radio/tests/start_judge/mod.rs"]
pub(super) mod start_judge;
use start_judge::{Facts, judge};

/// Root ticks a millisecond and a sample (1 MS/s on 200 MHz).
const MS: i64 = 200_000;
const N: i64 = 200;

struct NoActions;
impl ActionReceiver for NoActions {
    fn recv(&self) -> Option<Dispatched> {
        None
    }
}

struct Rig {
    core: Arc<Core>,
    time: Arc<ManualTimeAuthority>,
    collector: Arc<EventCollector>,
    spy: Arc<LockSpy>,
    link: Arc<ScriptedLink>,
    control: Arc<Mutex<Control>>,
    rx: Rx,
    tx: Clock,
    seen: Vec<Event>,
    _clock: crate::host::Driver,
}

fn waveform() -> Vec<u8> {
    [0.25f32, 0.0].iter().cycle().take(8).flat_map(|v| v.to_le_bytes()).collect()
}

fn asks() -> (&'static str, Value) {
    ("radio.report_start", Value::from(true))
}

fn map(entries: &[(&str, Value)]) -> BTreeMap<Key, Value> {
    entries.iter().map(|(name, value)| (Key::parse(name).unwrap(), value.clone())).collect()
}

fn samples(origin: i64, k: i64, n: usize) -> RxRecv {
    RxRecv::Samples { first_tick: origin + k * N, samples: vec![vec![[0i16; 2]; n]] }
}

fn refusal() -> DeviceError {
    DeviceError::failed("scripted refusal")
}

fn once(core: &Arc<Core>, name: &'static str, f: impl FnOnce() + Send + 'static) -> Arc<AtomicBool> {
    let (reached, f) = (Arc::new(AtomicBool::new(false)), Mutex::new(Some(f)));
    let flag = reached.clone();
    test_support::probe(core, name, move |_| {
        let f = f.lock().unwrap().take();
        if let Some(f) = f {
            flag.store(true, Ordering::SeqCst);
            f();
        }
    });
    reached
}

impl Rig {
    /// Receive stream 0 and transmit stream 0, uhd-rx with no segment yet. The stream is on from the Run's start, so a test that begins with a `start_rx` stops it first (`off`).
    fn new(faults: Vec<FakeFault>) -> Rig {
        Rig::with_streams(faults, 1).0
    }

    /// With `streams` 2, receive channel 1 is stream 1, on from the start too; its uhd-rx is returned beside the rig.
    fn with_streams(faults: Vec<FakeFault>, streams: usize) -> (Rig, Option<Rx>) {
        let spy = Arc::new(LockSpy::new(FakeConfig { clock: crate::ClockMode::Manual, faults, ..FakeConfig::default() }));
        let link = Arc::new(ScriptedLink::new(BackPressure::Block, &[]));
        let bytes = waveform();
        let inputs = BTreeMap::from([(ezsdr_kernel::hash::ContentHash::of_bytes(&bytes), Arc::<[u8]>::from(bytes))]);
        let mut links: Vec<Vec<Arc<dyn DataLink>>> = vec![vec![link.clone()]];
        if streams == 2 {
            links.push(vec![Arc::new(ScriptedLink::new(BackPressure::Block, &[]))]);
        }
        let (core, time, collector) = test_support::rig_on_description_links(spy.clone(), links, inputs, test_support::default_description(2_000));
        spy.watch(&core);
        let clock = test_support::clock_guard(&spy.host());
        let tx = core.register(Dir::Tx, N, 0).unwrap();
        let mut config = core.description.defaults();
        config.insert(super::core::key("radio.rx.c0.stream"), Value::from(0));
        config.insert(super::core::key("radio.tx.c0.stream"), Value::from(0));
        let mut start = Start { t0: 0, rx: vec![Some((Channels::first(1), N))], tx: vec![Some((tx, Channels::first(1)))] };
        if streams == 2 {
            config.insert(super::core::key("radio.rx.c1.stream"), Value::from(1));
            start.rx.push(Some((Channels::first(0).with(1), N)));
        }
        let control = Arc::new(Mutex::new(Control::new(core.clone(), Arc::new(NoActions), config, vec![false], start)));
        let (to_rx, cmds) = std::sync::mpsc::channel();
        std::mem::forget(to_rx);
        let rx = Rx::new(core.clone(), 0, cmds, None, None);
        let second = (streams == 2).then(|| {
            let (to_rx, cmds) = std::sync::mpsc::channel();
            std::mem::forget(to_rx);
            Rx::new(core.clone(), 1, cmds, None, None)
        });
        (Rig { core, time, collector, spy, link, control, rx, tx, seen: Vec::new(), _clock: clock }, second)
    }

    fn off(faults: Vec<FakeFault>) -> Rig {
        let rig = Rig::new(faults);
        rig.stop(1_000);
        rig
    }

    fn control(&self) -> Booker {
        Booker { control: self.control.clone(), core: self.core.clone() }
    }

    fn start(&self, id: u64, params: &[(&str, Value)], at: Option<i64>) {
        self.control().start(id, params, at);
    }

    fn stop(&self, id: u64) {
        self.control().stop(id);
    }

    fn now(&self) -> i64 {
        self.core.now()
    }

    /// The Core's time, never backwards.
    fn at(&self, ticks: i64) {
        if ticks > self.now() {
            self.time.advance_to(self.core.at(ticks)).unwrap();
        }
    }

    /// Both clocks: the device's time and the host's.
    fn pass(&self, host: Wall) {
        self.at(self.now() + self.core.ticks(host.as_nanos() as i64));
        self.core.device.host().advance_for_test(host);
    }

    fn turn(&mut self) {
        self.rx.turn();
    }

    fn feed(&mut self, result: RxRecv) {
        self.rx.receive(result);
    }

    /// The origin of the segment the Action `id` began, as the plan has it.
    fn origin_of(&self, id: u64) -> i64 {
        let streams = lock(&self.core.streams);
        let key = stream_key(Dir::Rx, 0);
        let planned = streams.planned(key);
        planned.iter().find(|planned| planned.settings.as_ref().and_then(|settings| settings.action()) == Some(ActionId(id))).unwrap_or_else(|| panic!("Action {id} has no segment")).segment.origin
    }

    fn events(&mut self) -> &[Event] {
        self.seen.extend(self.collector.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)));
        &self.seen
    }

    fn of_kind(&mut self, kind: &str) -> Vec<Event> {
        self.events().iter().filter(|event| event.kind.as_str() == kind).cloned().collect()
    }

    fn reasons(&mut self) -> Vec<(u64, String)> {
        self.of_kind(kinds::COMMAND_REJECTED).iter().map(|event| (event.payload["action"].as_u64().unwrap_or(0), event.payload["reason"].as_str().unwrap().to_owned())).collect()
    }

    /// J1, J2, J4 and J6, and J3 for each `(id, at)` the script saw start.
    fn judge(&mut self, facts: &[(u64, Facts)], at: &[(u64, i64)], what: &str) {
        self.events();
        let facts: BTreeMap<ActionId, Facts> = facts.iter().map(|(id, facts)| (ActionId(*id), *facts)).collect();
        let answers = judge(&self.seen, &facts, what);
        for (id, at) in at {
            assert_eq!(answers[&ActionId(*id)].at, Some(*at), "{what}: Action {id}'s first sample");
        }
        assert!(lock(&self.core.streams).asked.is_empty(), "{what}: a start still waits");
    }

    /// The kinds of the loss, the refusals and the answers, in order, each with its outcome.
    fn story(&mut self) -> Vec<String> {
        self.events()
            .iter()
            .filter_map(|event| match event.kind.as_str() {
                EventKind::DEVICE_LOST => Some("lost".to_owned()),
                kinds::COMMAND_REJECTED => Some(format!("refusal:{}", event.payload["action"])),
                kinds::START_RESULT => Some(format!("{}:{}", event.payload["outcome"].as_str().unwrap(), event.payload["action"])),
                _ => None,
            })
            .collect()
    }
}

/// uhd-control alone, for a pause to book from.
#[derive(Clone)]
struct Booker {
    control: Arc<Mutex<Control>>,
    core: Arc<Core>,
}

impl Booker {
    fn book(&self, id: u64, action: Action, node: ezsdr_kernel::id::ResourceId) {
        self.control.lock().unwrap().book(Dispatched::new(ActionId(id), action, Some(node)));
    }

    fn start(&self, id: u64, params: &[(&str, Value)], at: Option<i64>) {
        let node = self.core.rx_id.clone();
        let at = at.map(|ticks| AbsoluteDeadline::new(self.core.at(ticks)));
        let action = Action::Command { target: target_of(&node), ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params: map(params), at };
        self.book(id, action, node);
    }

    fn stop(&self, id: u64) {
        let node = self.core.rx_id.clone();
        self.book(id, Action::Stop { target: Some(target_of(&node)) }, node);
    }

    fn gain(&self, id: u64, db: f64) {
        let node = self.core.id.clone();
        let key = Key::parse("radio.rx.c0.gain_db").unwrap();
        self.book(id, Action::UpdateParameter { target: target_of(&node), key, value: Value::num(db).unwrap(), class: ezsdr_kernel::module_api::UpdateClass::Cold, at: None }, node);
    }

    /// A `stop_rx` of `start` that asks, as Python's does.
    fn stop_one(&self, id: u64, start: u64) {
        let node = self.core.rx_id.clone();
        let params = map(&[(ezsdr_radio::RX_START_ACTION, Value::from(start as i64)), asks()]);
        self.book(id, Action::Command { target: target_of(&node), ns: Namespace::parse("radio").unwrap(), verb: Ident::parse(ezsdr_radio::STOP_RX).unwrap(), params, at: None }, node);
    }
}

fn tx_burst(rig: &Rig, id: u64, metadata: &[(&str, Value)]) {
    let bytes = waveform();
    let hash = ezsdr_kernel::hash::ContentHash::of_bytes(&bytes);
    let waveform = ezsdr_kernel::manifest::ingest_input(Ident::parse("waveform").unwrap(), Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
    let node = rig.core.tx_id.clone();
    let at = AbsoluteDeadline::new(TimePoint::new(rig.tx.domain, 1_000_000 + 1_000 * id as i64));
    let action = Action::TxBurst { target: target_of(&node), waveform: waveform.into(), repeat: false, at, requested_at: None, late_policy: LatePolicy::DropAndFlag, metadata: map(metadata) };
    rig.control().book(id, action, node);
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

/// Booked, asked: begun by uhd-rx and its first block delivered at sample `k`; returns the block's instant.
fn deliver_first(rig: &mut Rig, id: u64, k: i64) -> i64 {
    rig.turn();
    let origin = rig.origin_of(id);
    rig.at(origin + (k + 1_000) * N);
    rig.feed(samples(origin, k, 1_000));
    origin + k * N
}

fn silent_reads(core: &Core, reads: usize) -> FakeFault {
    let Some(Value::Scalar(ezsdr_kernel::spec::Scalar::Num(hz))) = core.description.defaults().get(&super::core::key("radio.rx.c0.frequency_hz")).cloned() else { panic!("a frequency") };
    FakeFault::LoUnlocked { dir: Dir::Rx, chan: 0, hz: hz.get(), reads }
}

/// The LO of receive channel 0 reports unlocked for `reads` reads after each apply.
fn slow_lo(reads: usize) -> FakeFault {
    silent_reads(&Rig::new(vec![]).core, reads)
}

#[test]
fn rm_44_the_question_is_a_bool() {
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[asks()], None);
    let at = deliver_first(&mut rig, 1, 0);
    rig.stop(2);
    rig.rx.try_end();
    for (id, value) in [(3, Some(Value::from(false))), (4, None)] {
        let params: Vec<(&str, Value)> = value.into_iter().map(|value| ("radio.report_start", value)).collect();
        rig.start(id, &params, None);
        deliver_first(&mut rig, id, 0);
        rig.stop(10 + id);
        rig.rx.try_end();
    }
    for (id, value) in [(5, Value::from(1)), (6, Value::from("true"))] {
        rig.start(id, &[("radio.report_start", value)], None);
    }
    assert_eq!(rig.reasons(), [5, 6].map(|id| (id, "RM-44: radio.report_start must be a Bool: write true to be told what became of the start, or false, or leave it out".to_owned())));
    rig.start(7, &[("radio.report_start", Value::from(false)), (ezsdr_radio::RX_SAMPLES, Value::from(100))], None);
    // Transmit: `false` is taken out, so the burst is booked; `true` is taken too, so the second key alone refuses the burst.
    tx_burst(&rig, 8, &[("radio.report_start", Value::from(false)), ("radio.tx.start", Value::from("on_time"))]);
    assert_eq!(rig.reasons().len(), 2, "`false` beside a mark is taken: {:?}", rig.reasons());
    tx_burst(&rig, 9, &[asks(), ("radio.tx.bogus", Value::from(1))]);
    tx_burst(&rig, 10, &[("radio.report_start", Value::from(1))]);
    assert_eq!(rig.reasons()[2..].iter().map(|(id, _)| *id).collect::<Vec<_>>(), [9, 10]);
    rig.judge(&[(1, taken()), (9, refused())], &[(1, at)], "the question");
}

#[test]
fn rm_44_every_refusal_is_answered() {
    let mut rig = Rig::off(vec![]);
    let start_rx = |rig: &Rig, id: u64, params: &[(&str, Value)], at: Option<AbsoluteDeadline>, node: ezsdr_kernel::id::ResourceId| {
        let action = Action::Command { target: target_of(&node), ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params: map(params), at };
        rig.control().book(id, action, node);
    };
    let rx = rig.core.rx_id.clone();
    start_rx(&rig, 1, &[asks(), (ezsdr_radio::RX_SAMPLES, Value::from(0))], None, rx.clone());
    start_rx(&rig, 2, &[asks(), ("radio.rx.bogus", Value::from(1))], None, rx.clone());
    start_rx(&rig, 3, &[asks()], Some(AbsoluteDeadline::new(TimePoint::new(ClockDomainId::HOST_MONOTONIC, i64::MAX))), rx.clone());
    // An instant the line cannot represent.
    start_rx(&rig, 4, &[asks()], Some(AbsoluteDeadline::new(rig.core.at(i64::MAX))), rx.clone());
    start_rx(&rig, 5, &[asks()], None, rig.core.id.clone());
    rig.start(6, &[], None);
    rig.start(7, &[asks()], None);
    tx_burst(&rig, 8, &[asks(), ("radio.tx.bogus", Value::from(1))]);
    rig.core.device_lost(Some(0), "scripted");
    rig.start(9, &[asks()], None);
    tx_burst(&rig, 10, &[asks()]);
    let reasons = rig.reasons();
    assert_eq!(reasons.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 7, 8, 9, 10], "{reasons:?}");
    for (at, why) in [(5, "UR-26: RM-21"), (7, "UR-29: the device is lost"), (8, "UR-29: the device is lost")] {
        assert!(reasons[at].1.starts_with(why), "{reasons:?}");
    }
    let facts: Vec<(u64, Facts)> = [1, 2, 3, 4, 5, 7, 8, 9, 10].map(|id| (id, refused())).to_vec();
    rig.judge(&facts, &[], "every refusal");
}

#[test]
fn rm_44_started_at_the_first_sample() {
    for (what, faults, k) in [("an idle stream", vec![], 0), ("a first block after a gap", vec![], 5), ("an LO that locks after 40 ms", vec![slow_lo(40)], 0)] {
        let slow = !faults.is_empty();
        let mut rig = Rig::off(faults);
        rig.start(1, &[asks()], None);
        let before = rig.core.device.host().now();
        rig.turn();
        assert_eq!(rig.core.device.host().now() - before >= Wall::from_millis(40), slow, "{what}: the LO wait");
        assert!(rig.of_kind(kinds::START_RESULT).is_empty(), "{what}: a plan is no fact");
        let origin = rig.origin_of(1);
        rig.at(origin + 2_000 * N);
        rig.feed(samples(origin, k, 1_000));
        rig.feed(samples(origin, k + 1_000, 1_000));
        rig.judge(&[(1, taken())], &[(1, origin + k * N)], what);
    }
}

#[test]
fn rm_44_a_stop_before_the_first_sample() {
    // Unread: the Stop before uhd-rx reads the plan.
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[asks()], None);
    rig.stop(2);
    rig.turn();
    assert_eq!(rig.spy.seen("rx_start"), 0, "nothing was started");
    rig.judge(&[(1, stopped())], &[], "unread");
    // While configuring, and while the LO is waited for.
    for (what, faults) in [("configuring", vec![]), ("waiting for the LO", vec![slow_lo(1_000)])] {
        let mut rig = Rig::off(faults);
        rig.start(1, &[asks()], None);
        let booker = rig.control();
        let reached = once(&rig.core, "apply", move || booker.stop(2));
        rig.turn();
        rig.turn();
        rig.turn();
        assert!(reached.load(Ordering::SeqCst), "{what}");
        assert!(rig.link.accepted().is_empty(), "{what}");
        rig.judge(&[(1, stopped())], &[], what);
    }
    // At the origin, and after it with nothing received yet.
    for (what, after) in [("at the origin", 0), ("before the first block", 3 * MS)] {
        let mut rig = Rig::off(vec![]);
        rig.start(1, &[asks()], None);
        rig.turn();
        let origin = rig.origin_of(1);
        rig.at(origin + after);
        rig.stop(2);
        rig.core.device.host().advance_for_test(Wall::from_millis(500));
        rig.at(origin + after + 500 * MS);
        rig.spy.script_rx_recv(|_| RxRecv::Timeout);
        rig.turn();
        rig.turn();
        assert!(rig.link.accepted().is_empty(), "{what}");
        rig.judge(&[(1, stopped())], &[], what);
    }
    // The first block lies wholly past the cut: it has no usable sample.
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[asks()], None);
    rig.turn();
    let origin = rig.origin_of(1);
    rig.at(origin + 3 * MS);
    rig.stop(2);
    rig.at(origin + 500 * MS);
    rig.feed(samples(origin, 100_000, 100));
    rig.turn();
    rig.turn();
    rig.judge(&[(1, stopped())], &[], "a block past the cut");
    // The Run's end, after which the plan keeps the segment uhd-rx is done with.
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[asks()], None);
    rig.turn();
    let origin = rig.origin_of(1);
    rig.at(origin + 3 * MS);
    lock(&rig.core.streams).end(&rig.core, rig.now(), false, false);
    rig.at(origin + 500 * MS);
    rig.feed(samples(origin, 100_000, 100));
    rig.turn();
    rig.turn();
    assert!(!lock(&rig.core.streams).planned(stream_key(Dir::Rx, 0)).is_empty(), "the segment is still in the plan");
    rig.judge(&[(1, stopped())], &[], "the Run's end");
}

#[test]
fn rm_44_a_stop_and_a_refused_configure() {
    for (what, past_origin) in [("the Stop takes the segment", false), ("the Stop cuts it", true)] {
        let mut rig = Rig::off(vec![]);
        rig.start(1, &[asks()], None);
        let (booker, time, core) = (rig.control(), rig.time.clone(), rig.core.clone());
        let origin = rig.origin_of(1);
        *rig.spy.rx_apply_error.lock().unwrap() = Some(refusal());
        let reached = once(&rig.core, "apply", move || {
            if past_origin {
                time.advance_to(core.at(origin + MS)).unwrap();
            }
            booker.stop(2);
        });
        rig.turn();
        rig.turn();
        assert!(reached.load(Ordering::SeqCst), "{what}");
        assert_eq!(rig.story(), ["refusal:1", "not_started:1"], "{what}");
        rig.judge(&[(1, stopped())], &[], what);
    }
}

/// A finite segment of 2 000 samples with an unbounded start booked behind it, then uhd-rx has received the finite one whole.
fn behind_a_finite_segment(rig: &mut Rig, params: &[(&str, Value)]) -> i64 {
    rig.start(1, &[(ezsdr_radio::RX_SAMPLES, Value::from(2_000))], None);
    rig.start(2, params, None);
    let first = rig.origin_of(1);
    let planned = rig.origin_of(2);
    rig.turn();
    rig.feed(samples(first, 0, 2_000));
    planned
}

#[test]
fn rm_25_a_start_a_stop_moved_during_its_lo_wait_begins_at_its_new_origin() {
    let mut rig = Rig::off(vec![slow_lo(10)]);
    let planned = behind_a_finite_segment(&mut rig, &[]);
    let booker = rig.control();
    let reached = once(&rig.core, "apply", move || booker.stop(3));
    rig.turn();
    assert!(reached.load(Ordering::SeqCst));
    let moved = rig.origin_of(2);
    assert!(moved < planned, "the Stop moved the start: {moved} {planned}");
    rig.turn();
    rig.at(moved + 2_000 * N);
    rig.feed(samples(moved, 0, 1_000));
    assert_eq!(rig.link.accepted(), [(0, 2_000), (0, 1_000)], "it begins at its new origin");
    assert!(rig.reasons().is_empty(), "{:?}", rig.reasons());
}

#[test]
fn rm_44_a_moved_start_answers_once() {
    for (what, faults) in [("before uhd-rx reads it", vec![]), ("while its LO settles", vec![slow_lo(10)])] {
        let settles = !faults.is_empty();
        let mut rig = Rig::off(faults);
        let planned = behind_a_finite_segment(&mut rig, &[asks()]);
        let reached = if settles {
            let booker = rig.control();
            once(&rig.core, "apply", move || booker.stop(3))
        } else {
            rig.stop(3);
            Arc::new(AtomicBool::new(true))
        };
        rig.turn();
        assert!(reached.load(Ordering::SeqCst), "{what}");
        let moved = rig.origin_of(2);
        assert!(moved < planned, "{what}: {moved} {planned}");
        rig.turn();
        rig.at(moved + 2_000 * N);
        rig.feed(samples(moved, 0, 1_000));
        rig.judge(&[(2, taken())], &[(2, moved)], what);
    }
}

#[test]
fn rm_44_a_loss_answers_every_open_start() {
    for begun in [false, true] {
        let mut rig = Rig::off(vec![]);
        rig.start(1, &[asks()], None);
        if begun {
            rig.turn();
        }
        rig.core.device_lost(Some(0), "scripted");
        rig.turn();
        rig.turn();
        assert_eq!(rig.story(), ["lost", "uncertain:1"], "begun {begun}");
        rig.judge(&[(1, Facts { lost: true, ..asked() })], &[], "a loss");
    }
    // A configure that is itself the loss takes nothing: the loss answers.
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[asks()], None);
    *rig.spy.rx_apply_error.lock().unwrap() = Some(DeviceError { lost: true, ..refusal() });
    rig.turn();
    assert_eq!(rig.story(), ["lost", "uncertain:1"], "a lost configure");
}

fn lose(core: &Arc<Core>) -> impl FnOnce() + Send + 'static {
    let core = core.clone();
    move || core.device_lost(Some(0), "scripted")
}

#[test]
fn ur_26_a_start_and_a_loss_in_every_order() {
    // (a) At a receipt's answer, and at a configure refusal's.
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[], None);
    let reached = once(&rig.core, "answer_unsent", lose(&rig.core));
    rig.start(2, &[asks()], None);
    assert!(reached.load(Ordering::SeqCst));
    assert_eq!(rig.story(), ["refusal:2", "lost", "refused:2"], "a receipt");
    rig.judge(&[(2, refused())], &[], "(a) a receipt");

    let mut rig = Rig::off(vec![]);
    rig.start(1, &[asks()], None);
    *rig.spy.rx_apply_error.lock().unwrap() = Some(refusal());
    let reached = once(&rig.core, "answer_unsent", lose(&rig.core));
    rig.turn();
    assert!(reached.load(Ordering::SeqCst));
    assert_eq!(rig.story(), ["lost", "refusal:1", "not_started:1"], "a refused configure");
    rig.judge(&[(1, asked())].map(|(id, f)| (id, Facts { stopped: true, ..f })), &[], "(a) a configure");

    // (b) A configure refused between the loss's section and `DEVICE_LOST`: the loss took the start, and its refusal is a row only.
    let rig = Rig::off(vec![]);
    rig.start(1, &[asks()], None);
    *rig.spy.rx_apply_error.lock().unwrap() = Some(refusal());
    let gate = rig.spy.stop_after("apply");
    let (done, finished) = std::sync::mpsc::channel();
    let (mut owner, core) = (rig.rx, rig.core.clone());
    let thread = std::thread::spawn(move || {
        owner.turn();
        done.send(()).unwrap();
    });
    gate.wait();
    let finished = Mutex::new(finished);
    let (gate, collector) = (Mutex::new(Some(gate)), rig.collector.clone());
    let before = Arc::new(Mutex::new(Vec::new()));
    let seen = before.clone();
    let reached = once(&core, "loss_untold", move || {
        gate.lock().unwrap().take().unwrap().release();
        finished.lock().unwrap().recv_timeout(Wall::from_secs(30)).expect("uhd-rx refused the configure");
        seen.lock().unwrap().extend(collector.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)));
    });
    core.device_lost(Some(0), "scripted");
    thread.join().unwrap();
    assert!(reached.load(Ordering::SeqCst));
    assert!(before.lock().unwrap().iter().all(|event| event.kind.as_str() != kinds::START_RESULT && event.kind.as_str() != kinds::COMMAND_REJECTED), "no answer yet: {before:?}");
    let mut events = before.lock().unwrap().clone();
    events.extend(rig.collector.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)));
    judge(&events, &BTreeMap::from([(ActionId(1), Facts { lost: true, ..asked() })]), "(b)");
    assert!(events.iter().all(|event| event.kind.as_str() != kinds::COMMAND_REJECTED), "no refusal event later: {events:?}");
    assert!(lock(&core.rec).rejected.iter().any(|row| row["reason"] == "scripted refusal"), "the refusal is a row");

    // (c) A loss at the answer of `started`, and of the sweep's `not_started`: one answer, no `uncertain`.
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[asks()], None);
    let reached = once(&rig.core, "answer_unsent", lose(&rig.core));
    let at = deliver_first(&mut rig, 1, 0);
    assert!(reached.load(Ordering::SeqCst));
    assert_eq!(rig.story(), ["lost", "started:1"], "started");
    rig.judge(&[(1, taken())], &[(1, at)], "(c) started");

    let mut rig = Rig::off(vec![]);
    rig.start(1, &[asks()], None);
    rig.stop(2);
    let reached = once(&rig.core, "answer_unsent", lose(&rig.core));
    rig.turn();
    assert!(reached.load(Ordering::SeqCst));
    assert_eq!(rig.story(), ["lost", "not_started:1"], "the sweep");
    rig.judge(&[(1, stopped())], &[], "(c) the sweep");

    // (d) The loss just before the booking's section.
    let mut rig = Rig::off(vec![]);
    let core = rig.core.clone();
    // The first lock is the question's, the next the booking's.
    let reached = Arc::new(AtomicBool::new(false));
    let flag = reached.clone();
    let loss = lose(&core);
    test_support::on_next_lock(&core.streams, {
        let core = core.clone();
        move || {
            test_support::on_next_lock(&core.streams, move || {
                flag.store(true, Ordering::SeqCst);
                loss();
            });
        }
    });
    rig.start(1, &[asks()], None);
    assert!(reached.load(Ordering::SeqCst));
    assert_eq!(rig.story(), ["lost", "refusal:1", "refused:1"], "(d)");
    assert!(lock(&rig.core.streams).line(stream_key(Dir::Rx, 0)).unwrap().items.iter().all(|item| !matches!(item.kind, ezsdr_radio::timeline::Kind::Start { .. })), "nothing booked");
    let reasons = |rig: &Rig| lock(&rig.core.rec).rejected.iter().map(|row| row["reason"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(reasons(&rig), ["UR-29: the device is lost"], "(d)");
    rig.judge(&[(1, refused())], &[], "(d)");

    // (d) A burst, the loss before each of its two sections.
    let booked = |rig: &Rig| lock(&rig.core.streams).stream(stream_key(Dir::Tx, 0)).book.list.held.len();
    // At 10 ms the loss leaves the transmit segment open, so only a look at the loss refuses; at the clock's origin the loss cuts it, and the first look alone names the loss.
    for at in [0, 10 * MS] {
        let rig = Rig::off(vec![]);
        rig.at(at);
        rig.core.device_lost(Some(0), "scripted");
        tx_burst(&rig, 1, &[]);
        assert_eq!(reasons(&rig), ["UR-29: the device is lost"], "the current segment, {at}");
        assert_eq!(booked(&rig), 0);
    }
    let rig = Rig::off(vec![]);
    rig.at(10 * MS);
    let reached = once(&rig.core, "tx_book_cut_checked", lose(&rig.core));
    tx_burst(&rig, 1, &[]);
    assert!(reached.load(Ordering::SeqCst));
    assert_eq!(reasons(&rig), ["UR-29: the device is lost"], "the booking");
    assert_eq!(booked(&rig), 0);
}

/// A running segment with no sample yet, the Core's time at its origin.
fn running() -> (Rig, i64) {
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[], None);
    rig.turn();
    let origin = rig.origin_of(1);
    rig.at(origin);
    (rig, origin)
}

#[test]
fn ur_29_a_second_without_a_usable_sample() {
    let step = Wall::from_millis(100);
    let stale = |origin: i64| samples(origin, -5_000, 100);
    type Unusable = fn(i64, usize) -> RxRecv;
    let kinds: [(&str, Unusable); 9] = [
        ("timeouts", |_, _| RxRecv::Timeout),
        ("overflows", |_, _| RxRecv::Overflow { out_of_sequence: false }),
        ("sequence errors", |_, _| RxRecv::Overflow { out_of_sequence: true }),
        ("bad packets", |_, _| RxRecv::BadPacket),
        ("alignment errors", |_, _| RxRecv::Alignment),
        ("late commands", |_, _| RxRecv::LateCommand),
        ("errors", |_, _| RxRecv::Failed(DeviceError::failed("scripted"))),
        ("samples from before the origin", |origin, _| samples(origin, -5_000, 100)),
        ("mixed", |origin, i| match i % 4 {
            0 => RxRecv::Timeout,
            1 => RxRecv::BadPacket,
            2 => RxRecv::Failed(DeviceError::failed("scripted")),
            _ => samples(origin, -5_000, 100),
        }),
    ];
    for (what, result) in kinds {
        let (mut rig, origin) = running();
        for i in 0..=10 {
            rig.feed(result(origin, i));
            assert!(!rig.core.is_lost(), "{what}: lost after {i} x 100 ms");
            rig.pass(step);
        }
        rig.feed(result(origin, 11));
        assert!(rig.core.is_lost(), "{what}: past 1 s");
    }
    // A block that repeats what was delivered is not usable.
    let (mut rig, origin) = running();
    rig.feed(samples(origin, 0, 100));
    for i in 0..=10 {
        rig.feed(samples(origin, 0, 100));
        assert!(!rig.core.is_lost(), "overlapping: {i}");
        rig.pass(step);
    }
    rig.feed(samples(origin, 0, 100));
    assert!(rig.core.is_lost(), "overlapping blocks");

    // Each clock alone at exactly 1 s.
    let (mut rig, origin) = running();
    rig.feed(RxRecv::Timeout);
    rig.core.device.host().advance_for_test(Wall::from_millis(1_500));
    rig.at(origin + 1_000 * MS);
    rig.feed(RxRecv::Timeout);
    assert!(!rig.core.is_lost(), "the origin is exactly 1 s past");
    rig.at(origin + 1_000 * MS + 1);
    rig.feed(RxRecv::Timeout);
    assert!(rig.core.is_lost(), "a tick past");
    let (mut rig, origin) = running();
    rig.at(origin + 1_000 * MS);
    rig.feed(RxRecv::Timeout);
    rig.core.device.host().advance_for_test(Wall::from_secs(1));
    rig.at(origin + 2_000 * MS);
    rig.feed(RxRecv::Timeout);
    assert!(!rig.core.is_lost(), "the silence is exactly 1 s");
    rig.core.device.host().advance_for_test(Wall::from_nanos(1));
    rig.feed(RxRecv::Timeout);
    assert!(rig.core.is_lost(), "1 ns past");

    // Not lost: a future origin, then a host that slept, then one unusable result.
    let mut rig = Rig::off(vec![]);
    let origin = 5_000 * MS;
    rig.start(1, &[], Some(origin));
    rig.turn();
    let origin = rig.origin_of(1).max(origin);
    for _ in 0..3 {
        rig.feed(RxRecv::Timeout);
        rig.pass(Wall::from_secs(1));
    }
    assert!(!rig.core.is_lost(), "a future origin");
    rig.core.device.host().advance_for_test(Wall::from_secs(2));
    rig.at(origin + 2_000 * MS);
    rig.feed(RxRecv::BadPacket);
    assert!(!rig.core.is_lost(), "a host that slept over a future origin");

    let (mut rig, origin) = running();
    rig.core.device.host().advance_for_test(Wall::from_secs(2));
    rig.at(origin + 2_000 * MS);
    rig.feed(stale(origin));
    assert!(!rig.core.is_lost(), "a host that slept, then one unusable result");

    // Not lost: a passed cut.
    let (mut rig, origin) = running();
    rig.at(origin + 10 * MS);
    rig.stop(2);
    for _ in 0..15 {
        rig.pass(step);
        rig.spy.script_rx_recv(|_| RxRecv::BadPacket);
        rig.turn();
    }
    assert!(!rig.core.is_lost(), "a passed cut");

    // A passed cut ends the segment whatever unusable thing the device goes on returning: the start booked behind it begins and is answered.
    for what in ["bad packets", "overflows", "samples before the origin"] {
        let (mut rig, origin) = running();
        rig.at(origin + 10 * MS);
        rig.stop(2);
        rig.start(3, &[asks()], Some(origin + 500 * MS));
        for _ in 0..15 {
            rig.pass(step);
            rig.spy.script_rx_recv(move |_| match what {
                "bad packets" => RxRecv::BadPacket,
                "overflows" => RxRecv::Overflow { out_of_sequence: false },
                _ => samples(origin, -1_000, 100),
            });
            rig.turn();
        }
        let next = rig.origin_of(3);
        rig.at(next);
        rig.feed(samples(next, 0, 100));
        assert!(rig.story().iter().any(|line| line.ends_with(":3")), "{what}: {:?}", rig.story());
        assert!(!rig.core.is_lost(), "{what}");
    }
    // Stale samples that are still coming in newer are a link behind: the segment's own may follow, so it is not ended.
    let (mut rig, origin) = running();
    rig.at(origin + 10 * MS);
    rig.stop(2);
    for k in 0..15 {
        rig.pass(step);
        rig.feed(samples(origin, -10_000 + k * 100, 100));
        rig.feed(RxRecv::BadPacket);
    }
    assert_eq!(lock(&rig.core.rec).stats.get("rx_stops_applied"), Some(&0), "a draining link");

    // Lost: a finite segment whose bound is still ahead is no passed cut.
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[(ezsdr_radio::RX_SAMPLES, Value::from(5_000_000))], None);
    rig.turn();
    let origin = rig.origin_of(1);
    rig.at(origin);
    rig.feed(RxRecv::BadPacket);
    rig.pass(Wall::from_millis(1_001));
    rig.feed(RxRecv::Timeout);
    assert!(rig.core.is_lost(), "a silent finite segment");

    // Not lost: a Stop booked while `rx_recv` runs over the end of the second, with no turn between it and the result.
    let (mut rig, _) = running();
    rig.feed(RxRecv::BadPacket);
    rig.pass(Wall::from_millis(950));
    rig.stop(2);
    rig.pass(Wall::from_millis(100));
    rig.feed(RxRecv::Timeout);
    assert!(!rig.core.is_lost(), "a cut booked during the call");

    // Not lost: a Stop and restart at 0.9 s, the successor's stale reports before its origin included.
    let (mut rig, _) = running();
    for _ in 0..10 {
        rig.feed(RxRecv::BadPacket);
        rig.pass(Wall::from_millis(90));
    }
    rig.stop(2);
    rig.rx.try_end();
    rig.start(3, &[], Some(rig.now() + 500 * MS));
    rig.turn();
    let origin = rig.origin_of(3);
    rig.feed(RxRecv::Overflow { out_of_sequence: false });
    rig.core.device.host().advance_for_test(Wall::from_secs(2));
    rig.at(origin);
    for _ in 0..10 {
        rig.feed(RxRecv::BadPacket);
        rig.pass(Wall::from_millis(90));
    }
    assert!(!rig.core.is_lost(), "a restart starts the second again");

    // Not lost: a block with a usable end, and blocks a full link discards.
    for (what, full) in [("a usable end", false), ("a full link", true)] {
        let (mut rig, origin) = running();
        if full {
            rig.link.answer(0, i64::MAX, PublishOutcome::Full);
        }
        rig.feed(samples(origin, 0, 1_000));
        for i in 1..6 {
            rig.feed(RxRecv::BadPacket);
            rig.pass(Wall::from_millis(900));
            rig.feed(samples(origin, i * 500, 1_000));
        }
        assert!(!rig.core.is_lost(), "{what}");
    }
}

#[test]
fn rm_44_planned_and_discarded_starts() {
    let bounded = || [asks(), (ezsdr_radio::RX_SAMPLES, Value::from(1_000))];
    let planned = |empty| Facts { planned: true, empty, ..asked() };
    // Planned at once, at the segment's origin, also behind a finite segment; a refusal that follows changes nothing.
    let mut rig = Rig::off(vec![]);
    rig.start(1, &bounded(), None);
    rig.start(2, &bounded(), None);
    let (first, second) = (rig.origin_of(1), rig.origin_of(2));
    assert_eq!(rig.story(), ["planned:1", "planned:2"]);
    *rig.spy.rx_apply_error.lock().unwrap() = Some(refusal());
    rig.turn();
    rig.judge(&[(1, planned(false)), (2, planned(false))], &[(1, first), (2, second)], "planned");
    assert_eq!(rig.story(), ["planned:1", "planned:2", "refusal:1"]);
    // Nothing reads the stream, and a stream with no channel: no instant.
    for (what, no_line) in [("nothing reads", true), ("no channel", false)] {
        let mut rig = Rig::off(vec![]);
        {
            let mut streams = lock(&rig.core.streams);
            let key = stream_key(Dir::Rx, 0);
            if no_line {
                streams.lines = ezsdr_radio::timeline::Lines::new();
            } else {
                let mut stream = streams.line(key).unwrap().stream;
                stream.config.channels = Channels::first(0);
                streams.lines.insert(key, ezsdr_radio::timeline::Line::new(stream));
            }
        }
        rig.start(1, &[asks()], None);
        rig.judge(&[(1, planned(true))], &[], what);
    }
    // A full link discards the first block: it started.
    let mut rig = Rig::off(vec![]);
    rig.link.answer(0, i64::MAX, PublishOutcome::Full);
    rig.start(1, &[asks()], None);
    let at = deliver_first(&mut rig, 1, 0);
    assert!(rig.link.accepted().is_empty() && !rig.link.refused().is_empty());
    rig.judge(&[(1, taken())], &[(1, at)], "discarded");
}

#[test]
fn rm_44_after_a_refused_receive_start() {
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[asks()], None);
    *rig.spy.rx_apply_error.lock().unwrap() = Some(refusal());
    rig.turn();
    rig.start(2, &[asks()], None);
    rig.stop(3);
    rig.start(4, &[asks()], None);
    let at = deliver_first(&mut rig, 4, 0);
    assert_eq!(rig.story(), ["refusal:1", "not_started:1", "refusal:2", "refused:2", "started:4"]);
    rig.judge(&[(1, stopped()), (2, refused()), (4, taken())], &[(4, at)], "a refused configure");

    // Rule 7: a refused restart after a missed start names the start, and the stream, still on, is lost after 1 s.
    for asking in [true, false] {
        let mut rig = Rig::off(vec![]);
        let question = if asking { vec![asks()] } else { Vec::new() };
        rig.start(1, &question, None);
        rig.turn();
        let origin = rig.origin_of(1);
        rig.at(origin);
        *rig.spy.rx_start_error.lock().unwrap() = Some(refusal());
        rig.feed(RxRecv::LateCommand);
        let refused = rig.of_kind(kinds::COMMAND_REJECTED);
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!((refused[0].payload["action"].as_u64(), refused[0].payload["kind"].as_str()), (Some(1), Some("command")), "{asking}");
        assert_eq!(rig.of_kind(kinds::START_RESULT).len(), usize::from(asking));
        if asking {
            rig.judge(&[(1, stopped())], &[], "a refused restart");
        }
        // The late command itself is the first result without a usable sample.
        rig.pass(Wall::from_secs(1));
        rig.feed(RxRecv::Timeout);
        assert!(!rig.core.is_lost(), "not yet");
        rig.pass(Wall::from_millis(1));
        rig.feed(RxRecv::Timeout);
        assert!(rig.core.is_lost(), "a stream that yields nothing");
    }
    // After `started`, no refusal follows: a row only.
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[asks()], None);
    let at = deliver_first(&mut rig, 1, 0);
    *rig.spy.rx_start_error.lock().unwrap() = Some(refusal());
    rig.feed(RxRecv::LateCommand);
    rig.judge(&[(1, taken())], &[(1, at)], "after started");
    assert!(rig.reasons().is_empty(), "{:?}", rig.reasons());
    assert!(lock(&rig.core.rec).rejected.iter().any(|row| row["reason"] == "scripted refusal"));
    // After samples of a start that did not ask, the refusal names nobody, as for the Run's own stream.
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[], None);
    deliver_first(&mut rig, 1, 0);
    *rig.spy.rx_start_error.lock().unwrap() = Some(refusal());
    rig.feed(RxRecv::LateCommand);
    let refused = rig.of_kind(kinds::COMMAND_REJECTED);
    assert_eq!(refused.iter().map(|event| (event.payload["action"].as_u64(), event.payload["kind"].as_str())).collect::<Vec<_>>(), [(None, Some("start"))]);
    // The same for a finite start that asked: it was answered `planned`.
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[asks(), (ezsdr_radio::RX_SAMPLES, Value::from(400_000))], None);
    deliver_first(&mut rig, 1, 0);
    *rig.spy.rx_start_error.lock().unwrap() = Some(refusal());
    rig.feed(RxRecv::LateCommand);
    let refused = rig.of_kind(kinds::COMMAND_REJECTED);
    assert_eq!(refused.iter().map(|event| (event.payload["action"].as_u64(), event.payload["kind"].as_str())).collect::<Vec<_>>(), [(None, Some("start"))]);
}

#[test]
fn rm_44_the_answer_s_form() {
    let (core, _device, time, events, _log, routes) = test_support::rig_with_links_tapped(vec![Arc::new(ScriptedLink::new(BackPressure::Block, &[]))]);
    time.advance_to(core.at(12_345)).unwrap();
    core.tell(None, ActionId(7), Some(StartOutcome::Started), Some(400_000));
    let events = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let [event] = events.as_slice() else { panic!("{events:?}") };
    assert_eq!((event.kind.as_str(), event.severity, event.time), (kinds::START_RESULT, Severity::Info, core.at(12_345)));
    assert_eq!(event.source, ezsdr_kernel::event::EventSource::Node { node: core.id.clone() });
    assert_eq!(event.payload, serde_json::json!({ "action": 7, "outcome": "started", "at": core.at(400_000) }));
    assert_eq!(*routes.lock().unwrap(), [(kinds::START_RESULT.to_owned(), Some(ActionId(7)))]);
}

#[test]
fn rm_44_a_start_that_nothing_holds_is_answered() {
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[asks()], None);
    // In uhd-rx's hand: no answer.
    rig.turn();
    for _ in 0..3 {
        rig.spy.script_rx_recv(|_| RxRecv::Timeout);
        rig.turn();
    }
    assert!(rig.of_kind(kinds::START_RESULT).is_empty());
    // Dropped from everything that holds it, without a word.
    rig.stop(2);
    rig.rx.try_end();
    rig.start(3, &[asks()], None);
    {
        let mut streams = lock(&rig.core.streams);
        let key = stream_key(Dir::Rx, 0);
        let mut line = streams.line(key).unwrap().clone();
        line.items.retain(|item| !matches!(item.kind, ezsdr_radio::timeline::Kind::Start { .. }));
        line.plan.clear();
        streams.lines.insert(key, line);
    }
    rig.turn();
    rig.turn();
    let answers: Vec<_> = rig.story().into_iter().filter(|line| line.ends_with(":3")).collect();
    assert_eq!(answers, ["not_started:3"]);
}

#[derive(Default, Debug)]
struct Seen {
    refused_at_receipt: usize,
    refused_by_configure: usize,
    refused_after_loss: usize,
    moved: usize,
    planned: usize,
    taken_by_loss: usize,
    started: usize,
    not_started: usize,
}

/// One episode of the random lane: what the script does decides what each start must be told. Returns whether the device was lost.
fn episode(rig: &mut Rig, rng: &mut Rng, id: &mut u64, facts: &mut Vec<(u64, Facts)>, at: &mut Vec<(u64, i64)>, seen: &mut Seen) -> bool {
    let asking = rng.below(4) != 0;
    let question: Vec<(&str, Value)> = if asking { vec![asks()] } else { Vec::new() };
    let mut next = || {
        *id += 1;
        *id
    };
    let fact = |f: Facts| Facts { asks: asking, ..f };
    let kind = rng.below(9);
    match kind {
        // Refused at receipt.
        0 => {
            let a = next();
            let mut params = question.clone();
            params.push((ezsdr_radio::RX_SAMPLES, Value::from(0)));
            rig.start(a, &params, None);
            facts.push((a, fact(refused())));
            seen.refused_at_receipt += 1;
        }
        // Planned, then received whole.
        1 => {
            let a = next();
            let mut params = question.clone();
            params.push((ezsdr_radio::RX_SAMPLES, Value::from(1_000)));
            rig.start(a, &params, None);
            facts.push((a, fact(Facts { planned: true, ..asked() })));
            let origin = rig.origin_of(a);
            at.extend(asking.then_some((a, origin)));
            rig.turn();
            rig.at(origin + 1_000 * N);
            rig.feed(samples(origin, 0, 1_000));
            seen.planned += 1;
        }
        // The device refuses the configure; a second start meets the halted stream.
        2 => {
            let a = next();
            rig.start(a, &question, None);
            *rig.spy.rx_apply_error.lock().unwrap() = Some(refusal());
            rig.turn();
            facts.push((a, fact(stopped())));
            seen.refused_by_configure += 1;
            if rng.below(2) == 0 {
                let b = next();
                rig.start(b, &question, None);
                facts.push((b, fact(refused())));
                seen.refused_at_receipt += 1;
            }
            rig.stop(next());
        }
        // A Stop before uhd-rx begins it, or after, before any block.
        3 | 4 => {
            let a = next();
            let later = rng.below(3) as i64 * MS;
            let instant = rig.now() + later;
            rig.start(a, &question, Some(instant));
            if kind == 4 {
                rig.turn();
            }
            // A `Stop` before a start's instant would not reach it (RM-21).
            rig.at(instant);
            rig.stop(next());
            rig.turn();
            facts.push((a, fact(stopped())));
            seen.not_started += 1;
        }
        // Delivered, after a gap or none.
        5 => {
            let a = next();
            rig.start(a, &question, None);
            let k = rng.below(3) as i64 * 500;
            let first = deliver_first(rig, a, k);
            facts.push((a, fact(taken())));
            at.extend(asking.then_some((a, first)));
            seen.started += 1;
            if rng.below(2) == 0 {
                let b = next();
                rig.start(b, &question, None);
                facts.push((b, fact(refused())));
                seen.refused_at_receipt += 1;
            }
            rig.stop(next());
            rig.rx.try_end();
        }
        // Behind a finite segment; a Stop moves it.
        6 => {
            let (finite, a) = (next(), next());
            rig.start(finite, &[(ezsdr_radio::RX_SAMPLES, Value::from(2_000))], None);
            rig.start(a, &question, None);
            let (first, planned) = (rig.origin_of(finite), rig.origin_of(a));
            rig.turn();
            rig.feed(samples(first, 0, 2_000));
            rig.stop(next());
            let moved = rig.origin_of(a);
            assert!(moved < planned);
            let begun = deliver_first(rig, a, 0);
            assert_eq!(begun, moved);
            facts.push((a, fact(taken())));
            at.extend(asking.then_some((a, moved)));
            seen.moved += 1;
            rig.stop(next());
            rig.rx.try_end();
        }
        // A loss, before uhd-rx begins the start or after; then a start.
        _ => {
            if rng.below(3) != 0 {
                return false;
            }
            let a = next();
            rig.start(a, &question, None);
            if kind == 8 {
                rig.turn();
            }
            rig.core.device_lost(Some(0), "scripted");
            rig.turn();
            facts.push((a, fact(Facts { lost: true, ..asked() })));
            seen.taken_by_loss += 1;
            let b = next();
            rig.start(b, &question, None);
            facts.push((b, fact(refused())));
            seen.refused_after_loss += 1;
            return true;
        }
    }
    rig.turn();
    false
}

#[test]
fn rm_44_random_receive_starts_on_uhd() {
    let mut seen = Seen::default();
    for seed in 0..300 {
        let mut rng = Rng(seed);
        let mut rig = Rig::off(vec![]);
        let (mut id, mut facts, mut at) = (0, Vec::new(), Vec::new());
        for _ in 0..6 {
            if episode(&mut rig, &mut rng, &mut id, &mut facts, &mut at, &mut seen) {
                break;
            }
        }
        rig.judge(&facts, &at, &format!("seed {seed}"));
    }
    let counts = [seen.refused_at_receipt, seen.refused_by_configure, seen.refused_after_loss, seen.moved, seen.planned, seen.taken_by_loss, seen.started, seen.not_started];
    assert!(counts.iter().all(|count| *count > 0), "{seen:?}");
}

#[test]
fn rm_44_a_refused_restart_is_the_segment_s_last() {
    let bounded = || (ezsdr_radio::RX_SAMPLES, Value::from(400_000));
    for (what, params) in [("asked", vec![asks()]), ("not asked", vec![]), ("finite", vec![asks(), bounded()])] {
        // What ends the segment after the refusal: a `Stop`, its bound, or a `Stop` booked after its bound; and what the device says then.
        for (by_bound, stopped_too, late) in [(false, true, true), (false, true, false), (true, false, true), (true, false, false), (true, true, true)] {
            if by_bound && what != "finite" {
                continue;
            }
            let case = format!("{what} {by_bound} {stopped_too} {late}");
            let mut rig = Rig::off(vec![]);
            rig.start(1, &params, None);
            rig.turn();
            let origin = rig.origin_of(1);
            rig.at(origin);
            *rig.spy.rx_start_error.lock().unwrap() = Some(refusal());
            rig.feed(RxRecv::LateCommand);
            assert_eq!(rig.reasons().len(), 1, "{case}");
            let first = rig.of_kind(kinds::LATE_COMMAND);
            assert_eq!(first.len(), 1, "{case}: {first:?}");
            assert_eq!(
                (&first[0].source, &first[0].payload),
                (&EventSource::Node { node: rig.core.stream_node(Dir::Rx, 0) }, &serde_json::json!({ "requested": rig.core.at(origin) })),
                "{case}: refused"
            );
            let order: Vec<_> = rig.events().iter().map(|event| event.kind.as_str().to_owned()).filter(|kind| [kinds::LATE_COMMAND, kinds::COMMAND_REJECTED].contains(&kind.as_str())).collect();
            assert_eq!(order, [kinds::LATE_COMMAND, kinds::COMMAND_REJECTED], "{case}: the missed start, then the refusal of its restart");
            let (told, calls, events) = (rig.story(), rig.spy.seen("rx_start"), first.len());
            rig.pass(Wall::from_millis(1));
            rig.feed(RxRecv::LateCommand);
            assert_eq!((rig.story(), rig.spy.seen("rx_start"), rig.of_kind(kinds::LATE_COMMAND).len()), (told, calls, events), "{case}: nothing restarts, so nothing says so");
            assert!(lock(&rig.core.rec).rejected.iter().any(|row| row["reason"] == "UR-17: a late command after a refused restart"), "{case}");
            if by_bound {
                // Past the bound; or just before it, where a restart would come after it.
                rig.pass(Wall::from_micros(if late && !stopped_too { 398_500 } else { 500_000 }));
            }
            if stopped_too {
                rig.stop(2);
            }
            if !by_bound {
                rig.pass(Wall::from_millis(500));
            }
            if late {
                rig.feed(RxRecv::LateCommand);
            } else {
                // The loop reads the plan before the call that times out.
                rig.turn();
                rig.feed(RxRecv::Timeout);
            }
            // One missed start is told once, also where a late command past the bound ends its segment.
            assert_eq!(rig.of_kind(kinds::LATE_COMMAND).len(), 1, "{case}");
            rig.start(3, &[asks()], None);
            let at = deliver_first(&mut rig, 3, 0);
            assert!(!rig.core.is_lost(), "{case}");
            assert_eq!(rig.story().last().unwrap(), "started:3", "{case}");
            let first = match what {
                "finite" => Facts { planned: true, ..asked() },
                "asked" => stopped(),
                _ => Facts::default(),
            };
            let first = Facts { asks: what != "not asked", ..first };
            rig.judge(&[(1, first), (3, taken())], &[(3, at)], &case);
        }
    }
}

#[test]
fn ur_17_a_restart_the_device_is_lost_in_tells_no_late_command() {
    for in_the_call in [true, false] {
        let mut rig = Rig::off(vec![]);
        rig.start(1, &[], None);
        rig.turn();
        let origin = rig.origin_of(1);
        rig.at(origin);
        if in_the_call {
            *rig.spy.rx_start_error.lock().unwrap() = Some(DeviceError { lost: true, ..DeviceError::failed("scripted loss") });
        } else {
            let core = rig.core.clone();
            once(&rig.core.clone(), "rx_start_before_gate", move || core.device_lost(Some(0), "test: lost before the restart's gate"));
        }
        rig.feed(RxRecv::LateCommand);
        assert!(rig.core.is_lost(), "{in_the_call}");
        assert!(rig.of_kind(kinds::LATE_COMMAND).is_empty(), "{in_the_call}: {:?}", rig.events());
    }
}

#[test]
fn rm_44_each_receive_stream_sweeps_its_own_starts() {
    let (mut rig, second) = Rig::with_streams(vec![], 2);
    let mut second = second.unwrap();
    let node = rig.core.stream_node(Dir::Rx, 1);
    let booker = rig.control();
    let start = |id: u64| {
        let action = Action::Command { target: target_of(&node), ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params: map(&[asks()]), at: None };
        booker.book(id, action, node.clone());
    };
    rig.stop(1_000);
    booker.book(1_001, Action::Stop { target: Some(target_of(&node)) }, node.clone());
    rig.start(1, &[asks()], None);
    start(2);
    booker.book(3, Action::Stop { target: Some(target_of(&node)) }, node.clone());
    second.turn();
    let at = deliver_first(&mut rig, 1, 0);
    second.turn();
    rig.judge(&[(1, taken()), (2, stopped())], &[(1, at)], "two streams");
}

/// Runs `f` before the `n`th taking of the streams' lock from here.
pub(super) fn before_lock(core: Arc<Core>, n: usize, f: Box<dyn FnOnce()>) {
    let streams = core.clone();
    test_support::on_next_lock(&streams.streams, move || if n == 0 { f() } else { before_lock(core, n - 1, f) });
}

#[test]
fn rm_44_a_loss_or_a_stop_before_every_lock() {
    for script in 0..5 {
        for stop in [false, true] {
            for n in 0.. {
                let what = format!("script {script} stop {stop} lock {n}");
                let mut rig = Rig::off(if script % 2 == 1 { vec![slow_lo(4)] } else { vec![] });
                let hit = Arc::new(AtomicBool::new(false));
                let (flag, core, booker) = (hit.clone(), rig.core.clone(), rig.control());
                let act: Box<dyn FnOnce()> = Box::new(move || {
                    flag.store(true, Ordering::SeqCst);
                    if stop { booker.stop(500) } else { core.device_lost(Some(0), "scripted") }
                });
                // A loss may fall on uhd-control's booking too; a Stop only on what follows it.
                let mut act = Some(act);
                if !stop {
                    before_lock(rig.core.clone(), n, act.take().unwrap());
                }
                match script {
                    2 | 3 => rig.start(9, &[(ezsdr_radio::RX_SAMPLES, Value::from(2_000))], None),
                    4 => *rig.spy.rx_apply_error.lock().unwrap() = Some(refusal()),
                    _ => {}
                }
                rig.start(1, &[asks()], None);
                if let Some(act) = act {
                    before_lock(rig.core.clone(), n, act);
                }
                let key = stream_key(Dir::Rx, 0);
                let next = |rig: &Rig| lock(&rig.core.streams).first_undelivered(key);
                for _ in 0..8 {
                    match next(&rig) {
                        Some((origin, _, k)) => {
                            rig.at(origin + (k + 2_000) * N);
                            rig.feed(samples(origin, k, 2_000));
                        }
                        None => rig.turn(),
                    }
                }
                if !hit.load(Ordering::SeqCst) {
                    break;
                }
                // Then Stops, and a new start, which is live unless the device is lost.
                for id in 600..603 {
                    rig.at(rig.now() + 100_000 * N);
                    rig.stop(id);
                    if next(&rig).is_some() {
                        rig.rx.try_end();
                    }
                    for _ in 0..3 {
                        if next(&rig).is_none() {
                            rig.turn();
                        }
                    }
                }
                *rig.spy.rx_apply_error.lock().unwrap() = None;
                rig.start(2, &[asks()], None);
                if !rig.core.is_lost() {
                    assert!(!rig.story().contains(&"refusal:2".to_owned()), "{what}");
                    deliver_first(&mut rig, 2, 0);
                }
                let story = rig.story();
                for id in [1, 2] {
                    let at = |line: &dyn Fn(&str) -> bool| story.iter().enumerate().filter(|(_, l)| l.ends_with(&format!(":{id}")) && line(l)).map(|(i, _)| i).collect::<Vec<_>>();
                    let (answers, refusals) = (at(&|l| !l.starts_with("refusal")), at(&|l| l.starts_with("refusal")));
                    assert_eq!(answers.len(), 1, "{what}: {story:?}");
                    assert!(refusals.len() <= 1 && refusals.iter().all(|r| *r < answers[0]), "{what}: {story:?}");
                    if story[answers[0]].starts_with("uncertain") {
                        assert!(refusals.is_empty() && story.iter().position(|l| l == "lost").is_some_and(|l| l < answers[0]), "{what}: {story:?}");
                    }
                }
                assert!(lock(&rig.core.streams).asked.is_empty(), "{what}");
            }
        }
    }
}

/// RM-46, UR-26: a start that has not begun is stopped and another booked at once, before every taking of the streams' lock from the booking on, whatever the owner has done for the first by
/// then: the first is never heard of, or had begun; the second receives from its own origin, behind the first's instant; nothing else is refused. With a finite segment before it, one that runs
/// or one the device refused (whose bound the plan keeps while uhd-rx already holds the next start), a plain `Stop` cuts that one in between: what was stopped keeps its instant all the same.
#[test]
fn rm_46_one_stopped_and_another_booked_before_every_lock() {
    let bounded: &[(&str, Value)] = &[asks(), (ezsdr_radio::RX_SAMPLES, Value::from(40_000))];
    let (mut cases, mut begun) = (0, 0);
    let mut failures = Vec::new();
    for slow in [false, true] {
        for behind in ["nothing", "one that runs", "one the device refused"] {
            for (what, before) in [("its instant", Some(0)), ("20 ms before it", Some(20 * MS)), ("no instant", None)] {
                for n in 0.. {
                    let case = format!("slow {slow}, behind {behind}, {what}, lock {n}");
                    let mut rig = Rig::off(if slow { vec![slow_lo(4)] } else { vec![] });
                    rig.turn();
                    rig.control().gain(601, 5.0);
                    if behind != "nothing" {
                        if behind == "one the device refused" {
                            *rig.spy.rx_apply_error.lock().unwrap() = Some(refusal());
                        }
                        rig.start(9, bounded, None);
                        rig.turn();
                        if behind == "one that runs" {
                            let origin = rig.origin_of(9);
                            rig.at(origin + 2_000 * N);
                            rig.feed(samples(origin, 0, 2_000));
                        }
                    }
                    rig.control().gain(602, 10.0);
                    rig.start(1, &[asks()], (behind == "nothing").then(|| rig.now() + 100 * MS));
                    let t = rig.origin_of(1);
                    let hit = Arc::new(AtomicBool::new(false));
                    let (flag, booker) = (hit.clone(), rig.control());
                    let act = move || {
                        flag.store(true, Ordering::SeqCst);
                        booker.stop_one(500, 1);
                        if behind != "nothing" {
                            booker.stop(501);
                        }
                        booker.gain(603, 20.0);
                        booker.start(2, &[asks()], before.map(|before| t - before));
                    };
                    before_lock(rig.core.clone(), n, Box::new(act));
                    let key = stream_key(Dir::Rx, 0);
                    let next = |rig: &Rig| lock(&rig.core.streams).first_undelivered(key);
                    let drive = |rig: &mut Rig, turns: usize| {
                        for _ in 0..turns {
                            match next(rig) {
                                Some((origin, _, k)) => {
                                    // A start issued after its instant (the owner slept through it): the device's first samples come later, behind a gap.
                                    let k = if rig.now() >= origin + (k + 2_000) * N { (rig.now() + 3 * MS - origin) / N } else { k };
                                    rig.at(origin + (k + 2_000) * N);
                                    if rig.rx.poll_for_test() && next(rig).is_some_and(|(now, ..)| now == origin) {
                                        rig.feed(samples(origin, k, 2_000));
                                    }
                                }
                                None => rig.turn(),
                            }
                        }
                    };
                    drive(&mut rig, if behind == "nothing" { 8 } else { 28 });
                    if !hit.load(Ordering::SeqCst) {
                        break;
                    }
                    drive(&mut rig, 14);
                    cases += 1;
                    let story = rig.story();
                    let of = |id: u64| story.iter().filter(|line| line.ends_with(&format!(":{id}"))).cloned().collect::<Vec<_>>();
                    begun += usize::from(of(1) == ["started:1"]);
                    let origin = lock(&rig.core.streams).first_undelivered(key).map(|(origin, ..)| origin);
                    let gain = rig.spy.log().iter().rfind(|call| call.starts_with("apply rx 0")).is_some_and(|call| call.contains("gain=20"));
                    let refused: Vec<u64> = rig.reasons().iter().map(|(id, _)| *id).filter(|id| *id != 9).collect();
                    let first = of(1) == ["not_started:1"] && origin.is_some_and(|origin| origin > t) || of(1) == ["started:1"];
                    if !first || of(2) != ["started:2"] || of(500) != ["planned:500"] || !gain || !refused.is_empty() {
                        failures.push(format!("{case}: {story:?}; refused {refused:?}; second origin {origin:?}, the first's {t}; its gain {gain}"));
                    }
                }
            }
        }
    }
    eprintln!("RM-46: {cases} interleavings; the first had begun in {begun}; {} failures", failures.len());
    for failure in failures.iter().take(12) {
        eprintln!("  {failure}");
    }
    assert!(failures.is_empty() && begun > 0);
}

/// RM-46, UR-26 (design review, 2027-01-01): the case of the above the plan alone cannot show. The device refused the finite start 9, whose bound still holds start 1 back in the plan, and uhd-rx, which holds no other, has
/// given start 1 to the device. A plain `Stop` cuts start 9. Start 1's instant stays, so start 2 is a segment of its own: start 1 is stopped on the device, start 2 configured with its own gain, each Action answered as itself.
#[test]
fn rm_46_a_stopped_start_keeps_its_instant_behind_a_refused_one() {
    let mut rig = Rig::off(vec![]);
    *rig.spy.rx_apply_error.lock().unwrap() = Some(refusal());
    rig.start(9, &[asks(), (ezsdr_radio::RX_SAMPLES, Value::from(40_000))], None);
    rig.turn();
    rig.control().gain(602, 10.0);
    rig.start(1, &[asks()], None);
    let first = rig.origin_of(1);
    rig.turn();
    assert!(rig.rx.poll_for_test(), "uhd-rx holds start 1");
    rig.control().stop_one(500, 1);
    rig.stop(501);
    rig.control().gain(603, 20.0);
    rig.start(2, &[asks()], None);
    let second = rig.origin_of(2);
    for _ in 0..3 {
        if rig.rx.poll_for_test() {
            break;
        }
        rig.turn();
    }
    rig.at(second + 1_000 * N);
    rig.feed(samples(second, 0, 1_000));
    let device: Vec<String> = rig.spy.log().into_iter().filter(|call| ["apply rx 0", "rx_start", "rx_stop"].iter().any(|name| call.starts_with(name))).collect();
    eprintln!("start 1 at {first}, start 2 at {second}; answers {:?}; device {device:#?}", rig.story());
    assert!(second > first, "start 2 begins behind start 1's instant");
    assert_eq!(rig.story(), ["planned:9", "refusal:9", "planned:500", "not_started:1", "started:2"]);
    assert!(device.iter().rfind(|call| call.starts_with("apply")).unwrap().contains("gain=20"), "start 2's own gain");
    rig.judge(&[(9, Facts { planned: true, ..asked() }), (500, Facts { planned: true, ..asked() }), (1, stopped()), (2, taken())], &[(500, first), (2, second)], "behind a refused start");
}

/// RM-46, UR-26: taken before a loss, a `stop_rx` leaves what a plain `Stop` leaves; behind one it is refused by the loss's name, where a `Stop` is dropped, and no start is answered again. It asks, and is answered once.
#[test]
fn rm_46_a_loss_before_and_after_it() {
    for begun in [false, true] {
        for lost_first in [false, true] {
            let told = [false, true].map(|one| {
                let mut rig = Rig::off(vec![]);
                rig.start(1, &[asks()], None);
                if begun {
                    deliver_first(&mut rig, 1, 0);
                }
                if lost_first {
                    rig.core.device_lost(Some(0), "scripted");
                }
                if one {
                    rig.control().stop_one(500, 1)
                } else {
                    rig.stop(500)
                }
                if !lost_first {
                    rig.core.device_lost(Some(0), "scripted");
                }
                rig.turn();
                rig.turn();
                let refused: Vec<(u64, String)> = if lost_first && one { vec![(500, "UR-29: the device is lost".to_owned())] } else { vec![] };
                assert_eq!(rig.reasons(), refused, "begun {begun}, lost first {lost_first}");
                let (own, others): (Vec<String>, Vec<String>) = rig.story().into_iter().partition(|line| line.ends_with(":500"));
                let answer: &[&str] = if !one {
                    &[]
                } else if lost_first {
                    &["refusal:500", "refused:500"]
                } else {
                    &["planned:500"]
                };
                assert_eq!(own, answer, "begun {begun}, lost first {lost_first}");
                others
            });
            let expected: &[&str] = if begun { &["started:1", "lost"] } else { &["lost", "uncertain:1"] };
            assert_eq!(told, [expected, expected], "begun {begun}, lost first {lost_first}");
        }
    }
}

/// RM-46, UR-26: a stop whose plan cannot be made, at the end of the time range with more than one tick a sample, is refused by name, and the Run goes on.
#[test]
fn rm_46_a_planning_error_refuses_the_stop_and_the_run_goes_on() {
    test_support::PACING.set(ezsdr_kernel::module_api::Pacing::Device);
    let mut rig = Rig::off(vec![]);
    rig.start(1, &[], None);
    rig.at(i64::MAX - 1);
    rig.control().stop_one(500, 1);
    rig.control().stop_one(501, 99);
    let reasons = rig.reasons();
    assert!(matches!(&reasons[..], [(500, why)] if why.starts_with("UR-26: RM-25: ")), "{reasons:?}");
    assert_eq!(rig.story(), ["refusal:500", "refused:500", "planned:501"]);
}

/// RM-46, UR-42 (code review, 2027-01-01): start 1's LO locks after the start's bound. A `stop_rx` of start 2 behind it, before that bound, once start 2 has taken effect or once it would have begun, leaves start 1 all it
/// gets without it: the device's calls up to its end, every event and its row. One of start 1, past its origin, ends the wait as a plain `Stop` does, which ends it after the bound too.
#[test]
fn rm_46_a_stop_rx_ends_the_lo_wait_of_its_own_start_alone() {
    let waiting = |samples: i64, after: i64, act: fn(&Booker)| {
        let mut rig = Rig::off(vec![slow_lo(40)]);
        rig.start(1, &[asks(), (ezsdr_radio::RX_SAMPLES, Value::from(samples))], None);
        rig.start(2, &[], None);
        let first = rig.origin_of(1);
        let (booker, time, core, spy) = (rig.control(), rig.time.clone(), rig.core.clone(), rig.spy.clone());
        let reached = once(&rig.core, "apply", move || {
            time.advance_to(core.at(first + after)).unwrap();
            spy.set_time(first + after);
            act(&booker);
        });
        // Start 1's own turns: the one that configures and starts it, and the one that reads its late start.
        rig.turn();
        rig.turn();
        assert!(reached.load(Ordering::SeqCst));
        let events: Vec<_> = rig.events().iter().filter(|event| event.payload["action"] != 500).map(|event| format!("{} {}", event.kind.as_str(), event.payload)).collect();
        let device = rig.spy.log();
        rig.turn();
        lock(&rig.core.streams).record(&rig.core);
        let rows = lock(&rig.core.rec).written().into_iter().find(|(name, _)| *name == "segments").map_or_else(Vec::new, |(_, rows)| rows.as_array().unwrap().clone());
        (device.contains(&format!("rx_start 0 {first}")), device, events, rows.into_iter().filter(|row| row["origin"]["ticks"] == first).collect::<Vec<_>>())
    };
    for (samples, after, act) in [(20_000, MS, (|booker| booker.stop_one(500, 1)) as fn(&Booker)), (20_000, MS, |booker| booker.stop(500)), (2_000, 5 * MS, |booker| booker.stop(500))] {
        let (started, device, events, _) = waiting(samples, after, act);
        assert!(!started, "the wait ended: {device:?}");
        assert!(!events.iter().any(|event| event.starts_with(kinds::COMMAND_REJECTED)), "{events:?}");
    }
    for after in [MS, 2 * MS, 30 * MS] {
        let alone = waiting(2_000, after, |_| {});
        assert!(alone.0 && alone.2.iter().any(|event| event.starts_with(kinds::LATE_COMMAND)) && alone.3.len() == 1, "{alone:?}");
        assert_eq!(waiting(2_000, after, |booker| booker.stop_one(500, 2)), alone, "start 2 stopped {after} ticks after start 1's origin");
    }
}
