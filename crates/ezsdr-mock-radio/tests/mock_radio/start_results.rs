//! RM-44 on MockRadio stepped by hand: the question, every refusal, and when and with what a start is answered. Verdicts come from the events in order and the Mock's records.

use super::*;
use ezsdr_kernel::time::TimeAuthority;
use ezsdr_radio::payloads::StartOutcome;
use ezsdr_radio::payloads::StartOutcome::{NotStarted, Started};

#[path = "../../../ezsdr-radio/tests/start_judge/mod.rs"]
mod start_judge;
use start_judge::{Facts, answers, judge, refusals};

const QUESTION: &str = "radio.report_start";

fn hz(rate: f64) -> Scalar {
    match Value::num(rate).unwrap() {
        Value::Scalar(scalar) => scalar,
        other => panic!("{other:?}"),
    }
}

/// `action` with `question` as its `radio.report_start`.
fn with(mut action: Action, name: &str, value: Value) -> Action {
    match &mut action {
        Action::TxBurst { metadata, .. } => metadata.insert(key(name), value),
        Action::Command { params, .. } => params.insert(key(name), value),
        other => panic!("not a start: {other:?}"),
    };
    action
}

fn asking(action: Action) -> Action {
    with(action, QUESTION, Value::from(true))
}

/// A burst of `samples` at sample `at` of `domain`.
fn send(domain: ClockDomainId, at: i64, samples: usize) -> Action {
    tx_action(domain, at, samples, false, LatePolicy::SendAsapAndFlag)
}

fn repeat(domain: ClockDomainId, at: i64, samples: usize) -> Action {
    tx_action(domain, at, samples, true, LatePolicy::SendAsapAndFlag)
}

fn bounded(mut action: Action, samples: i64) -> Action {
    if let Action::Command { params, .. } = &mut action {
        params.insert(key("radio.rx.samples"), Value::from(samples));
    }
    action
}

fn stop(target: &str) -> Action {
    Action::Stop { target: Some(tgt(target)) }
}

/// J6: nothing asked is left open.
fn done(h: &Harness) {
    assert!(!h.mock.retained().starts_open, "a start is left open");
}

fn drained(h: &Harness) -> Vec<Event> {
    h.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0))
}

/// What a harness that receives on s0 and transmits on s0 is made of.
fn radio(profile: &str, more: &[(&str, Constraint)], overrides: &[(&str, Value)], env: &[(&str, serde_json::Value)], link: Option<(BackPressure, usize)>) -> (Harness, ClockDomainId) {
    let mut constraints = vec![("radio.tx.c0.stream", eq(Scalar::from(0)))];
    constraints.extend_from_slice(more);
    let mut h = Harness::new(profile, &constraints, overrides, env, link);
    h.arm_start(if profile == "x3xx" { 2_000_000_000 } else { 0 }).unwrap();
    let domain = tx_domain(&h);
    (h, domain)
}

fn linked(profile: &str) -> (Harness, ClockDomainId) {
    radio(profile, &[], &[], &[], Some((BackPressure::DropOldest, 1 << 20)))
}

/// A receive stream that is off: its T0 segment is stopped at `at`.
fn stopped_rx(h: &mut Harness, at: i64) {
    h.actions.push(stop("mock/rx/s0"));
    h.step(at).unwrap();
}

fn taken(asks: bool) -> Facts {
    Facts { asks, taken: true, ..Facts::default() }
}

#[test]
fn rm_44_the_question_is_a_bool() {
    let (mut h, tx) = linked("ideal");
    let values = [Some(Value::from(true)), Some(Value::from(false)), None, Some(Value::from(1i64)), Some(Value::from("true"))];
    for (n, value) in values.into_iter().enumerate() {
        let burst = send(tx, 100_000 * (n as i64 + 1), 16);
        h.actions.push(match value {
            Some(value) => with(burst, QUESTION, value),
            None => burst,
        });
    }
    // Beside a mark: the question is taken out before the mark is judged (RM-13, RM-14, RM-37).
    let mark = |action, mark: &str| with(action, "radio.tx.start", Value::from(mark));
    h.actions.push(asking(mark(repeat(tx, 700_000, 1_000), "on_time")));
    h.step(0).unwrap();
    h.step(800_000_000).unwrap();
    h.actions.push_untimed(with(mark(repeat(tx, 800_000, 1_000), "switch"), QUESTION, Value::from(false)));
    stopped_rx(&mut h, 800_000_000);
    h.actions.push(with(start_rx("mock/rx/s0", None), QUESTION, Value::from(1i64)));
    h.actions.push(with(bounded(start_rx("mock/rx/s0", None), 10), QUESTION, Value::from(false)));
    h.step(800_001_000).unwrap();
    h.step(2_000_000_000).unwrap();
    let events = drained(&h);
    // Ids in push order: the five sends are 1..=5, the repeat 6, the switch 7, the Stop 8, the two starts 9 and 10.
    let starts = (1..=10).map(|id| (ActionId(id), if id == 1 || id == 6 { taken(true) } else { Facts::default() })).collect();
    judge(&events, &starts, "rm_44_the_question_is_a_bool");
    assert_eq!(refusals(&events).keys().map(|id| id.0).collect::<Vec<_>>(), [4, 5, 9], "{:?}", events.iter().map(|e| (&e.kind, &e.payload)).collect::<Vec<_>>());
    for event in events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED) {
        assert!(event.payload["reason"].as_str().unwrap().starts_with("RM-44: radio.report_start must be a Bool"), "{event:?}");
    }
    done(&h);
}

/// One refused start: what comes before it, without asking, and the start.
struct Case {
    name: &'static str,
    h: Harness,
    before: Vec<Action>,
    start: Action,
    reason: &'static str,
}

fn refused(case: Case) {
    let Case { name, mut h, before, start, reason } = case;
    for action in before {
        h.actions.push(action);
        h.step(h.auth.now(ROOT).unwrap().ticks_in(ROOT).unwrap()).unwrap();
    }
    drained(&h);
    h.actions.push(asking(start));
    let now = h.auth.now(ROOT).unwrap().ticks_in(ROOT).unwrap();
    h.step(now).unwrap();
    let events = drained(&h);
    let id = ActionId(h.actions.given.load(Ordering::SeqCst));
    done(&h);
    judge(&events, &BTreeMap::from([(id, Facts { asks: true, refused: true, ..Facts::default() })]), name);
    let refusal = refusals(&events).get(&id).copied().unwrap_or_else(|| panic!("{name}: no refusal: {events:#?}"));
    let told = events[refusal].payload["reason"].as_str().unwrap();
    assert!(told.starts_with(reason), "{name}: {told}");
}

#[test]
fn rm_44_every_refusal_is_answered() {
    let case = |name, h, before, start, reason| refused(Case { name, h, before, start, reason });
    let ideal = || linked("ideal");
    let replay = || radio("x3xx", &[], &[("tx_replay", Value::Scalar(Scalar::Bool(true)))], &[], None);
    let t = 2_000_000;

    // The transmit arm.
    let mut h = Harness::new("ideal", &[], &[], &[], None);
    h.arm_start(0).unwrap();
    case("no transmit clock", h, vec![], send(ROOT, t, 16), "MR-16: no transmit channel");
    let (h, _) = ideal();
    case("another clock", h, vec![], send(ROOT, t, 16), "MR-16: target");
    let (h, tx) = ideal();
    let mut burst = send(tx, t, 16);
    if let Action::TxBurst { waveform, .. } = &mut burst {
        input_mut(waveform).channels = Some(2);
    }
    case("another channel count", h, vec![], burst, "RM-13: the input's channel count");
    let (h, tx) = ideal();
    let mut burst = send(tx, t, 16);
    if let Action::TxBurst { target, .. } = &mut burst {
        *target = tgt("mock/rx/s0");
    }
    case("a receive node", h, vec![], burst, "MR-16: target");
    let (h, tx) = ideal();
    case("unknown metadata", h, vec![], with(send(tx, t, 16), "test.tag", Value::from(true)), "MR-16: target");
    let (h, tx) = replay();
    case("a finite burst on Replay", h, vec![], send(tx, 2_010_000, 4_000), "MR-16: a Replay radio transmits a repeat only");
    let (h, tx) = ideal();
    let mut burst = send(tx, t, 16);
    if let Action::TxBurst { waveform, .. } = &mut burst {
        input_mut(waveform).size_bytes = (u64::from(u32::MAX) + 1) * 8;
    }
    case("more than a burst holds", h, vec![], burst, "MR-16: the waveform has more samples");
    let (h, tx) = replay();
    case("a repeat off the Replay alignment", h, vec![], repeat(tx, 2_010_000, 4_001), "MR-16: ");
    let (h, tx) = ideal();
    let mut burst = send(tx, t, 16);
    if let Action::TxBurst { waveform, .. } = &mut burst {
        input_mut(waveform).size_bytes = 8 * 17;
    }
    case("bytes that are not the size", h, vec![], burst, "RM-13: the waveform's bytes");
    let (h, tx) = ideal();
    case("a lead that overflows", h, vec![], tx_action(tx, i64::MIN, 2, false, LatePolicy::DropAndFlag), "MR-17: ");
    let (h, tx) = ideal();
    case("a start that does not fit", h, vec![], send(tx, 1 << 62, 2), "MR-16: the burst time overflows");
    let (h, tx) = linked("x3xx");
    case("before synchronization", h, vec![], send(tx, 0, 2), "MR-16: burst begins before synchronization");
    let (h, tx) = ideal();
    case("an overlap", h, vec![send(tx, t, 4_000)], send(tx, t + 1_999, 2), "MR-16: burst overlaps");
    let (h, tx) = ideal();
    case("a switch of nothing", h, vec![], with(repeat(tx, t, 1_000), "radio.tx.start", Value::from("switch")), "MR-16: a repeat switch needs");
    let (mut h, tx) = ideal();
    h.step(5_000_000).unwrap();
    case("a marked repeat that is late", h, vec![], with(repeat(tx, 1_000, 1_000), "radio.tx.start", Value::from("on_time")), "RM-14: ");
    let (mut h, tx) = linked("x3xx");
    h.step(2_000_000_000).unwrap();
    let before = vec![repeat(tx, 2_004_000, 2_000), stop("mock/tx/s0")];
    case("a marked repeat in the Stop's region", h, before, with(repeat(tx, 2_010_000, 2_000), "radio.tx.start", Value::from("on_time")), "RM-14: ");

    let mut h = Harness::new_with_options(
        "x3xx",
        &[("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(hz(200_000_000.0)))],
        &[("link_gbps", Value::List(vec![Scalar::from(10)])), ("tx_replay", Value::Scalar(Scalar::Bool(true)))],
        &[],
        None,
        ExecutionClass::Simulation,
        Rational::new(1_400_000_000, 1).unwrap(),
        0,
        "rx0",
    )
    .unwrap();
    h.arm_start(2_800_000_000).unwrap();
    let tx = tx_domain(&h);
    h.step(2_800_000_000).unwrap();
    h.step(i64::MAX - 7_000_000).unwrap();
    case("an upload that cannot end on the clock", h, vec![], tx_action(tx, i64::MAX / 7, 2, true, LatePolicy::DropAndFlag), "MR-16: the repeat");

    // The receive arm.
    let (h, _) = ideal();
    case("start_rx on a transmit node", h, vec![], start_rx("mock/tx/s0", None), "MR-29: Action `command`");
    let (h, _) = ideal();
    case("no samples to bound", h, vec![], bounded(start_rx("mock/rx/s0", None), 0), "MR-29: RM-12");
    let (h, _) = ideal();
    let mut start = start_rx("mock/rx/s0", None);
    if let Action::Command { at, .. } = &mut start {
        *at = Some(AbsoluteDeadline::new(TimePoint::new(ClockDomainId::local(99), 5)));
    }
    case("an instant on no clock", h, vec![], start, "MR-29: start_rx's instant");
    let (h, _) = ideal();
    case("a streaming stream", h, vec![], start_rx("mock/rx/s0", None), "MR-29: RM-21");
    let (h, _) = ideal();
    case("an instant the line cannot hold", h, vec![stop("mock/rx/s0")], bounded(start_rx("mock/rx/s0", Some(i64::MAX - 1)), 1 << 40), "RM-25: ");
}

#[test]
fn rm_44_a_start_that_reaches_a_lost_radio_is_refused() {
    let env = [("sim.faults", serde_json::json!([device_lost_at(1_000_000)]))];
    let (mut h, tx) = radio("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
    h.step(1_000_000).unwrap_err();
    // The last one did not ask: refused by name all the same.
    h.actions.push(asking(send(tx, 3_000, 16)));
    h.actions.push(asking(start_rx("mock/rx/s0", None)));
    h.actions.push(send(tx, 4_000, 16));
    h.actions.push(start_rx("mock/rx/s0", None));
    h.step(1_000_000).unwrap();
    // One left for `stop`.
    h.actions.push(asking(send(tx, 5_000, 16)));
    h.mock.stop(StopMode::Abort).unwrap();
    let events = drained(&h);
    let lost = Facts { asks: true, refused: true, ..Facts::default() };
    judge(&events, &BTreeMap::from([(ActionId(1), lost), (ActionId(2), lost), (ActionId(3), Facts::default()), (ActionId(4), Facts::default()), (ActionId(5), lost)]), "a lost radio");
    assert_eq!(refusals(&events).keys().map(|id| id.0).collect::<Vec<_>>(), [1, 2, 3, 4, 5], "{events:#?}");
    done(&h);

    // A receive start the loss took leaves nothing behind.
    let (mut h, _) = radio("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
    stopped_rx(&mut h, 0);
    h.actions.push(asking(start_rx("mock/rx/s0", Some(5_000_000))));
    h.step(0).unwrap();
    h.step(1_000_000).unwrap_err();
    h.step(1_000_000).unwrap();
    assert_eq!(told(&drained(&h), &[2]), [(StartOutcome::Uncertain, 1_000_000)]);
    done(&h);
}

/// Steps to `at`, the first sample's instant (no answer of `id` yet), then one tick on, where `id` is answered `started` for `at`.
fn started_at(h: &mut Harness, events: &mut Vec<Event>, id: u64, at: i64) {
    h.step(at).unwrap();
    events.extend(drained(h));
    assert!(!answers(events).contains_key(&ActionId(id)), "answered before the first sample: {events:#?}");
    h.step(at + 1).unwrap();
    events.extend(drained(h));
    let answer = answers(events)[&ActionId(id)];
    assert_eq!((answer.outcome, answer.at, events[answer.index].time), (Started, Some(at), TimePoint::new(ROOT, at + 1)), "{events:#?}");
}

#[test]
fn rm_44_started_at_the_first_sample() {
    // An idle stream.
    let (mut h, tx) = linked("ideal");
    let mut events = Vec::new();
    h.actions.push(asking(send(tx, 2_000, 16)));
    h.step(0).unwrap();
    started_at(&mut h, &mut events, 1, 2_000_000);
    done(&h);

    // A repeat behind a booked send, and a switch of it at the end of its 40 ms period.
    let (mut h, tx) = linked("ideal");
    let mut events = Vec::new();
    h.actions.push(send(tx, 1_000, 3_000));
    h.actions.push_untimed(asking(repeat(tx, 0, 40_000)));
    h.step(0).unwrap();
    // The send ends at sample 4 000, and a burst of more than 32 samples keeps 4 behind it (RM-15).
    let first = 4_004_000;
    started_at(&mut h, &mut events, 2, first);
    h.step(first + 1_000_000).unwrap();
    h.actions.push_untimed(asking(with(repeat(tx, 0, 1_000), "radio.tx.start", Value::from("switch"))));
    h.step(first + 1_000_000).unwrap();
    started_at(&mut h, &mut events, 3, first + 40_000_000);
    done(&h);

    // 1 kS/s: a sample is 1 ms.
    let (mut h, tx) = radio("ideal", &[("radio.tx.s0.sample_rate_hz", eq(hz(1_000.0)))], &[], &[], None);
    let mut events = Vec::new();
    h.actions.push(asking(send(tx, 7, 1)));
    h.step(0).unwrap();
    started_at(&mut h, &mut events, 1, 7_000_000);
    done(&h);

    // Replay transmit: the Mock opens its repeat at the first sample too.
    let (mut h, tx) = radio("x3xx", &[], &[("tx_replay", Value::Scalar(Scalar::Bool(true)))], &[], None);
    h.actions.push(asking(repeat(tx, 2_100_000, 4_000)));
    h.step(2_000_000_000).unwrap();
    started_at(&mut h, &mut Vec::new(), 1, 2_100_000_000);
    done(&h);

    // A step can end with the segment begun and no block out: it still holds its start.
    let (mut h, _) = linked("ideal");
    stopped_rx(&mut h, 1_000_000);
    h.actions.push(asking(start_rx("mock/rx/s0", Some(2_000_000))));
    h.step(1_000_000).unwrap();
    h.step(2_000_000).unwrap();
    assert!(answers(&drained(&h)).is_empty());
    h.step(10_000_000).unwrap();
    assert_eq!(answers(&drained(&h))[&ActionId(2)].outcome, Started);
    done(&h);
}

#[test]
fn rm_44_a_stop_before_the_first_sample() {
    let (mut h, tx) = linked("ideal");
    // Unread: the Stop is taken in the same step.
    h.actions.push(asking(send(tx, 500_000, 16)));
    h.actions.push(stop("mock/tx/s0"));
    h.step(0).unwrap();
    // Held: a step between them.
    h.actions.push(asking(send(tx, 600_000, 16)));
    h.step(1_000).unwrap();
    h.actions.push(stop("mock"));
    h.step(2_000).unwrap();
    // Receive, unread: an untimed start and a Stop of its stream, then of the device, in the same step.
    stopped_rx(&mut h, 3_000);
    h.actions.push(asking(start_rx("mock/rx/s0", None)));
    h.actions.push(stop("mock/rx/s0"));
    h.step(1_000_000).unwrap();
    h.actions.push(asking(start_rx("mock/rx/s0", None)));
    h.actions.push(stop("mock"));
    h.step(2_000_000).unwrap();
    // At its origin.
    h.actions.push(asking(start_rx("mock/rx/s0", Some(6_000_000))));
    h.step(2_001_000).unwrap();
    h.actions.push(stop("mock/rx/s0"));
    h.step(6_000_000).unwrap();
    // Left to `Provider::stop`.
    h.actions.push(asking(send(tx, 700_000, 16)));
    h.actions.push(asking(start_rx("mock/rx/s0", Some(900_000_000))));
    h.step(7_000_000).unwrap();
    h.mock.stop(StopMode::Orderly).unwrap();
    let events = drained(&h);
    let starts = [1, 3, 6, 8, 10, 12, 13].map(|id| (ActionId(id), Facts { asks: true, stopped: true, ..Facts::default() }));
    let answers = judge(&events, &starts.into_iter().collect(), "a stop before the first sample");
    // Each receive start is answered at the Stop that ends it, not at a later one.
    for (id, at) in [(6, 1_000_000), (8, 2_000_000), (10, 6_000_000)] {
        let time = events[answers[&ActionId(id)].index].time;
        assert_eq!(time.ticks_in(time.domain()).unwrap(), at, "Action {id}");
    }
    // RM-16: the end of the Run refuses the burst it cancelled; a Stop its caller sent refuses nothing.
    assert_eq!(refusals(&events).into_keys().collect::<Vec<_>>(), [ActionId(12)], "{events:#?}");
    assert!(h.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.bursts").unwrap()].as_array().unwrap().is_empty());
    let clocks = h.clocks.sample_clock_records();
    let t0 = clocks.iter().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).unwrap().domain;
    assert!(received(&h).iter().all(|header| header.first_sample_time.domain() == t0), "no restarted segment delivered");
    done(&h);

    // A fault at the origin loses the first samples and a Stop cuts inside that gap: the segment ends with no block (RM-17).
    for (fault, provider) in [("rx_overflow", false), ("rx_sequence_error", false), ("rx_overflow", true)] {
        // An untimed start at 100 ms begins the restart lead later, at the fault's tick.
        let env = [("sim.faults", serde_json::json!([{ "at_ns": 110_000_000, "fault": fault, "target": "radio" }]))];
        let (mut h, _) = radio("x3xx", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
        let t0 = 2_000_000_000;
        let origin = t0 + 110_000_000;
        stopped_rx(&mut h, t0);
        h.actions.push(asking(start_rx("mock/rx/s0", None)));
        h.step(t0 + 100_000_000).unwrap();
        h.step(origin).unwrap();
        if provider {
            // `Provider::stop` drops the settled segment, which the plan still keeps.
            h.step(origin + 100_000).unwrap();
            h.mock.stop(StopMode::Orderly).unwrap();
        } else {
            h.actions.push(stop("mock/rx/s0"));
            h.step(origin + 100_000).unwrap();
        }
        h.step(origin + 400_000_000).unwrap();
        let events = drained(&h);
        assert_eq!(fault_rows(&h, fault)[0].0, serde_json::json!(true), "{fault} applied");
        if provider {
            assert_eq!(told(&events, &[2])[0].1, origin + 100_000, "answered by `Provider::stop`, not by a later step");
        }
        judge(&events, &BTreeMap::from([(ActionId(2), Facts { asks: true, stopped: true, ..Facts::default() })]), fault);
        done(&h);
    }
}

/// The one answer of each of `ids`, as `(outcome, the instant it was sent)`.
fn told(events: &[Event], ids: &[u64]) -> Vec<(StartOutcome, i64)> {
    let answers = answers(events);
    ids.iter().map(|id| answers.get(&ActionId(*id)).map(|answer| (answer.outcome, events[answer.index].time.ticks_in(ROOT).unwrap())).unwrap_or_else(|| panic!("Action {id}: {events:#?}"))).collect()
}

#[test]
fn rm_44_a_burst_closed_before_its_first_sample_is_not_started() {
    // Open and unsent: a Stop, then `Provider::stop`, at the first sample's instant; and at a rate whose sample 10 is between two ticks.
    for (rate, at, sample, provider) in [(1.0e6, 2_000_000, 2_000, false), (1.0e6, 2_000_000, 2_000, true), (1_000.0, 7_000_000, 7, false), (3_000.0, 3_333_333, 10, false)] {
        let (mut h, tx) = radio("ideal", &[("radio.tx.s0.sample_rate_hz", eq(hz(rate)))], &[], &[], None);
        h.actions.push(asking(send(tx, sample, 16)));
        h.step(0).unwrap();
        h.step(at).unwrap();
        if provider {
            h.mock.stop(StopMode::Orderly).unwrap();
        } else {
            h.actions.push(stop("mock/tx/s0"));
            h.step(at).unwrap();
        }
        assert_eq!(told(&drained(&h), &[1]), [(NotStarted, at)], "{rate} S/s, Provider::stop {provider}");
        done(&h);
    }

    // One tick later the first sample is out, and the Stop takes nothing back.
    let (mut h, tx) = linked("ideal");
    h.actions.push(asking(send(tx, 2_000, 16)));
    h.step(0).unwrap();
    h.step(2_000_000).unwrap();
    h.actions.push(stop("mock/tx/s0"));
    h.step(2_000_001).unwrap();
    assert_eq!(told(&drained(&h), &[1]), [(Started, 2_000_001)]);
    done(&h);

    // A switch at the same instant replaces the repeat that just opened.
    let (mut h, tx) = linked("ideal");
    h.actions.push(asking(repeat(tx, 2_000, 1_000)));
    h.step(0).unwrap();
    h.step(2_000_000).unwrap();
    h.actions.push_untimed(asking(with(repeat(tx, 0, 500), "radio.tx.start", Value::from("switch"))));
    h.step(2_000_000).unwrap();
    h.step(2_000_001).unwrap();
    let events = drained(&h);
    assert!(refusals(&events).is_empty(), "{events:#?}");
    assert_eq!(told(&events, &[1, 2]), [(NotStarted, 2_000_000), (Started, 2_000_001)], "{events:#?}");
    done(&h);

    // x3xx: a Stop's in-flight window hands a burst over ahead of its first sample, and it is told then.
    let (mut h, tx) = linked("x3xx");
    h.actions.push(asking(send(tx, 2_005_000, 4_000)));
    h.step(2_000_000_000).unwrap();
    h.actions.push(stop("mock/tx/s0"));
    h.step(2_001_000_000).unwrap();
    assert_eq!(told(&drained(&h), &[1]), [(Started, 2_001_000_000)]);
    done(&h);

    // A start that did not ask wakes the Mock as before, at its first block's end; one that asked, also one tick after its first sample.
    for (asks, due) in [(false, 2_015_001), (true, 2_000_001)] {
        let (mut h, tx) = linked("ideal");
        stopped_rx(&mut h, 0);
        h.actions.push(if asks { asking(send(tx, 2_000, 16)) } else { send(tx, 2_000, 16) });
        h.step(0).unwrap();
        h.step(2_000_000).unwrap();
        assert_eq!(h.auth.next_due(), Some(TimePoint::new(ROOT, due)), "asks {asks}");
    }

    // A burst a Stop closed before its first sample leaves no wakeup behind.
    let due = |asks: bool| {
        let (mut h, tx) = linked("ideal");
        stopped_rx(&mut h, 0);
        h.actions.push(if asks { asking(send(tx, 2_000, 16)) } else { send(tx, 2_000, 16) });
        h.step(0).unwrap();
        h.step(2_000_000).unwrap();
        h.actions.push(stop("mock/tx/s0"));
        h.step(2_000_000).unwrap();
        h.auth.next_due()
    };
    assert_eq!(due(true), due(false));
}

#[test]
fn rm_44_a_switch_that_replaces_a_held_repeat_answers_it() {
    // The repeat is booked and not open: the switch replaces it at its start tick before anything opens it, or both are untimed and in one step.
    for (first_step, untimed) in [(true, false), (false, true)] {
        let (mut h, tx) = linked("ideal");
        let first = asking(repeat(tx, if untimed { 0 } else { 2_000 }, 1_000));
        if untimed {
            h.actions.push_untimed(first)
        } else {
            h.actions.push(first)
        }
        if first_step {
            h.step(0).unwrap();
        }
        h.actions.push_untimed(asking(with(repeat(tx, 0, 500), "radio.tx.start", Value::from("switch"))));
        let at = if first_step { 2_000_000 } else { 0 };
        h.step(at).unwrap();
        h.step(at + 3_000_000).unwrap();
        let events = drained(&h);
        assert!(refusals(&events).is_empty(), "{events:#?}");
        let told = told(&events, &[1, 2]);
        assert_eq!((told[0], told[1].0), ((NotStarted, at), Started), "first step {first_step}, untimed {untimed}: {events:#?}");
        done(&h);
    }
}

#[test]
fn rm_44_a_repeat_plays_up_to_a_switch_booked_at_its_first_sample() {
    let (mut h, tx) = linked("ideal");
    h.actions.push(asking(repeat(tx, 2_000, 1_000)));
    h.step(0).unwrap();
    h.actions.push(asking(with(repeat(tx, 5_000, 500), "radio.tx.start", Value::from("switch"))));
    h.step(2_000_000).unwrap();
    h.step(6_000_000).unwrap();
    let events = drained(&h);
    let told = told(&events, &[1, 2]);
    assert_eq!((told[0].0, told[1].0), (Started, Started), "{events:#?}");
    done(&h);
}

#[test]
fn rm_44_a_loss_that_falls_due_in_stop_is_no_loss_of_the_starts() {
    // `Provider::stop` applies the fault itself, so the Kernel tells no `DEVICE_LOST`.
    let env = [("sim.faults", serde_json::json!([device_lost_at(1_000_000)]))];
    let (mut h, tx) = radio("ideal", &[], &[], &env, Some((BackPressure::DropOldest, 64)));
    h.actions.push(asking(send(tx, 5_000, 16)));
    stopped_rx(&mut h, 0);
    h.actions.push(asking(start_rx("mock/rx/s0", Some(5_000_000))));
    h.step(0).unwrap();
    h.auth.advance_to(TimePoint::new(ROOT, 1_000_000)).unwrap();
    h.mock.stop(StopMode::Orderly).unwrap();
    let events = drained(&h);
    assert_eq!(told(&events, &[1, 3]), [(NotStarted, 1_000_000); 2], "{events:#?}");
    assert_eq!(h.auth.next_due(), None, "no step is left to run");
    done(&h);
}

#[test]
fn rm_44_a_moved_start_answers_once() {
    // On x3xx a start queued behind a finite segment begins a restart lead after its end; an earlier Stop moves it earlier (RM-25).
    let origin = |stopped: bool| {
        let (mut h, _) = linked("x3xx");
        let t0 = 2_000_000_000;
        stopped_rx(&mut h, t0);
        h.actions.push(bounded(start_rx("mock/rx/s0", None), 100_000));
        h.step(t0).unwrap();
        h.actions.push(asking(start_rx("mock/rx/s0", None)));
        h.step(t0).unwrap();
        if stopped {
            h.actions.push(stop("mock/rx/s0"));
            h.step(t0 + 12_000_000).unwrap();
        }
        h.step(t0 + 400_000_000).unwrap();
        let events = drained(&h);
        let asked = ActionId(3);
        judge(&events, &BTreeMap::from([(asked, taken(true))]), "a moved start");
        let at = answers(&events)[&asked].at.unwrap();
        let rows = h.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.segments").unwrap()].as_array().unwrap().clone();
        assert!(rows.iter().any(|row| row["direction"] == "rx" && row["origin"]["ticks"] == at), "{at}: {rows:#?}");
        done(&h);
        at
    };
    let (unmoved, moved) = (origin(false), origin(true));
    assert!(moved < unmoved, "{moved} < {unmoved}");
}

#[test]
fn rm_44_a_burst_its_policy_drops() {
    let (mut h, tx) = linked("ideal");
    h.step(5_000_000).unwrap();
    h.actions.push(asking(tx_action(tx, 1_000, 16, false, LatePolicy::DropAndFlag)));
    h.actions.push(asking(tx_action(tx, 1_000, 16, false, LatePolicy::RejectAtPlan)));
    h.actions.push(tx_action(tx, 1_000, 16, false, LatePolicy::DropAndFlag));
    h.step(5_000_000).unwrap();
    let events = drained(&h);
    let dropped = Facts { asks: true, refused: true, dropped: true, ..Facts::default() };
    judge(&events, &BTreeMap::from([(ActionId(1), dropped), (ActionId(2), dropped), (ActionId(3), Facts::default())]), "a dropped burst");
    let kinds: Vec<_> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(kinds, ["radio.TIME_ERROR", "radio.START_RESULT", "radio.TIME_ERROR", "radio.START_RESULT", "radio.TIME_ERROR"]);
    done(&h);
}

#[test]
fn rm_44_planned_and_discarded_starts() {
    let planned = |events: &[Event], id: u64, at: Option<i64>| {
        judge(events, &BTreeMap::from([(ActionId(id), Facts { asks: true, planned: true, empty: at.is_none(), ..Facts::default() })]), "planned");
        assert_eq!(answers(events)[&ActionId(id)].at, at, "{events:#?}");
    };
    // `samples`, then one behind that finite segment; each answered at its receipt for its segment's origin.
    let (mut h, _) = linked("ideal");
    stopped_rx(&mut h, 1_000_000);
    h.actions.push(asking(bounded(start_rx("mock/rx/s0", Some(2_000_000)), 1_000)));
    h.step(1_000_000).unwrap();
    planned(&drained(&h), 2, Some(2_000_000));
    h.actions.push(asking(bounded(start_rx("mock/rx/s0", None), 1_000)));
    h.step(1_000_000).unwrap();
    planned(&drained(&h), 3, Some(3_000_000));
    // A Stop that takes both out afterwards is no second answer.
    h.actions.push(stop("mock/rx/s0"));
    h.step(1_000_000).unwrap();
    assert!(answers(&drained(&h)).is_empty());
    done(&h);

    // Nothing reads the stream.
    let (mut h, _) = radio("ideal", &[], &[], &[], None);
    h.actions.push(asking(start_rx("mock/rx/s0", None)));
    h.step(1_000_000).unwrap();
    planned(&drained(&h), 1, None);
    done(&h);

    // The stream has no channel.
    let (mut h, _) = linked("ideal");
    h.actions.push(asking(start_rx("mock/rx/s1", None)));
    h.step(1_000_000).unwrap();
    planned(&drained(&h), 1, None);
    done(&h);

    // Receive Replay takes `samples` only.
    let overrides = [("rx_replay", Value::Scalar(Scalar::Bool(true)))];
    let (mut h, _) = radio("x3xx", &[], &overrides, &[], Some((BackPressure::DropOldest, 64)));
    let at = 2_100_000_000;
    h.actions.push(asking(bounded(start_rx("mock/rx/s0", Some(at)), 4_000)));
    h.step(2_000_000_000).unwrap();
    planned(&drained(&h), 1, Some(at));
    done(&h);

    // A full `block` link discards the first block, which starts the stream all the same.
    let (mut h, _) = radio("ideal", &[], &[], &[], Some((BackPressure::Block, 0)));
    stopped_rx(&mut h, 1_000_000);
    h.actions.push(asking(start_rx("mock/rx/s0", Some(2_000_000))));
    h.step(1_000_000).unwrap();
    assert!(answers(&drained(&h)).is_empty());
    h.step(10_000_000).unwrap();
    let events = drained(&h);
    judge(&events, &BTreeMap::from([(ActionId(2), taken(true))]), "a discarded block");
    assert_eq!(answers(&events)[&ActionId(2)].at, Some(2_000_000));
    assert!(received(&h).is_empty());
    done(&h);
}

#[test]
fn rm_44_the_answer_s_form() {
    // At 3 000 S/s sample 10 is 3 333 333 and a third root ticks: `at` is rounded up.
    let rate = eq(hz(3_000.0));
    let (mut h, tx) = radio("ideal", &[("radio.tx.s0.sample_rate_hz", rate)], &[], &[], None);
    h.actions.push(asking(send(tx, 10, 16)));
    h.step(0).unwrap();
    h.actions.push(asking(send(ROOT, 0, 16)));
    h.step(1_000_000).unwrap();
    h.step(4_000_000).unwrap();
    let events = drained(&h);
    let results: Vec<_> = events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::START_RESULT).collect();
    let [refused, started] = results[..] else { panic!("{events:#?}") };
    assert_eq!(refused.payload, serde_json::json!({ "action": 2, "outcome": "refused" }));
    let at = serde_json::to_value(TimePoint::new(ROOT, 3_333_334)).unwrap();
    assert_eq!(started.payload, serde_json::json!({ "action": 1, "outcome": "started", "at": at }));
    assert_eq!((&refused.source, refused.severity, refused.time), (&node_src("mock"), Severity::Info, TimePoint::new(ROOT, 1_000_000)));
    done(&h);
}

/// RM-14: the burst, not repeated, with the on-time mark, under `send`'s DropAndFlag.
fn marked_send(domain: ClockDomainId, at: i64, mark: &str) -> Action {
    with(tx_action(domain, at, 2_000, false, LatePolicy::DropAndFlag), mark, Value::from("on_time"))
}

/// RM-14: a marked `send` on time is sent whole; one sample late it is refused by name, with no `TIME_ERROR` and nothing sent, and `refused` if it asked.
#[test]
fn rm_14_a_late_send_with_the_mark_is_refused() {
    for asks in [false, true] {
        let (mut h, tx) = linked("x3xx");
        h.step(2_010_000_000).unwrap();
        drained(&h);
        // The first sample on time is the decision instant plus the device lead, 2 ms at 1 MS/s.
        let ask = |action| if asks { asking(action) } else { action };
        h.actions.push(ask(marked_send(tx, 2_011_999, "radio.tx.start")));
        h.step(2_010_000_000).unwrap();
        let late = drained(&h);
        let id = ActionId(1);
        let told = refusals(&late).get(&id).map(|&at| late[at].payload["reason"].as_str().unwrap().to_owned());
        assert_eq!(
            told.as_deref(),
            Some("RM-14: the transmission cannot start at its instant: the radio is 0.001 ms too late for it; give a later at, or none to start as soon as possible"),
            "{late:#?}"
        );
        assert!(late.iter().all(|event| event.kind.as_str() != ezsdr_radio::kinds::TIME_ERROR), "{late:#?}");
        judge(&late, &BTreeMap::from([(id, Facts { asks, refused: true, ..Facts::default() })]), "late");
        h.actions.push(ask(marked_send(tx, 2_012_000, "radio.tx.start")));
        h.step(2_010_000_000).unwrap();
        h.step(2_100_000_000).unwrap();
        let events = drained(&h);
        assert!(refusals(&events).is_empty(), "{events:#?}");
        judge(&events, &BTreeMap::from([(ActionId(2), if asks { taken(true) } else { Facts::default() })]), "on time");
        let sent: Vec<_> = bursts(&h).iter().map(|record| (record.target.ticks_in(tx).unwrap(), record.samples)).collect();
        assert_eq!(sent, [(2_012_000, 2_000)], "the refused one sent nothing");
        done(&h);
    }
}

/// RM-13: the mark is the sole metadata of a timed start, under its one name.
#[test]
fn rm_13_the_mark_stands_alone() {
    let (mut h, tx) = linked("x3xx");
    for (what, action, untimed) in [
        ("the old name", marked_send(tx, 2_010_000, "radio.repeat_operation"), false),
        ("a second key", with(marked_send(tx, 2_010_000, "radio.tx.start"), "radio.other", Value::from("x")), false),
        ("untimed", marked_send(tx, 2_010_000, "radio.tx.start"), true),
    ] {
        if untimed {
            h.actions.push_untimed(action);
        } else {
            h.actions.push(action);
        }
        h.step(2_000_000_000).unwrap();
        let (reasons, _) = verdicts(&mut h);
        assert!(reasons.len() == 1 && reasons[0].starts_with("MR-16: target, clock"), "{what}: {reasons:?}");
    }
}
