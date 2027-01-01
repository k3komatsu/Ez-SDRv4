//! RM-44 on MockRadio in a real Kernel Run whose Policy goes on after `DEVICE_LOST`: nobody steps the Provider by hand. Verdicts come from the events in order and the Manifest's rows.

mod support;

#[path = "../../ezsdr-radio-uhd/tests/common/infra.rs"]
mod infra;

#[path = "../../ezsdr-radio-uhd/tests/common/run.rs"]
mod run;

#[path = "../../ezsdr-radio/tests/start_judge/mod.rs"]
mod start_judge;

use std::collections::{BTreeMap, BTreeSet};

use ezsdr_acceptance::{experiments, rig};
use ezsdr_kernel::event::{ActionId, Event, EventKind};
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::session::{Outcome, SessionAction};
use ezsdr_kernel::spec::{Ident, Key, Namespace, Scalar, Value};
use ezsdr_kernel::time::TimePoint;
use ezsdr_radio::payloads::StartOutcome;
use infra::{creation_limit, infra, rig_delay};
use run::{Declared, Expect, Run};
use serde_json::{Value as Json, json};
use start_judge::{Facts, judge, refusals};
use support::{asking, resource};

const US: i64 = 1_000;
const MS: i64 = 1_000_000;

fn goes_on() -> Json {
    json!({ "failure": { EventKind::DEVICE_LOST: "continue" } })
}

fn faults(lost_at: Option<i64>, rx_faults: &[(i64, &str)]) -> Json {
    let lost = lost_at.map(|at| (at, "device_lost"));
    let faults: Vec<Json> = rx_faults.iter().copied().chain(lost).map(|(at, fault)| json!({ "at_ns": at, "fault": fault, "target": "radio" })).collect();
    json!({ "sim.faults": faults, "ezsdr.time": { "class": "simulation", "start_lead_ns": 0 } })
}

/// A Session at 1 MS/s on a 1 GHz root, receiving and transmitting on c0, the device lost at `lost_at`. Instants are ticks from T0.
struct Session {
    run: Run,
    t0: i64,
    now: i64,
    _temp: rig::TempDir,
}

impl Session {
    fn new(lost_at: Option<i64>) -> Session {
        Session::with("ideal", lost_at, &[], true)
    }

    /// On profile `rig`, with the receive faults of `rx_faults`; `goes` says whether the Policy goes on after a loss.
    fn with(rig_name: &str, lost_at: Option<i64>, rx_faults: &[(i64, &str)], goes: bool) -> Session {
        let temp = rig::TempDir::new("rm-44-mock");
        let mut environment = faults(lost_at, rx_faults);
        if rig_name == "x3xx" {
            // No start precedes the profile's synchronisation (MR-11).
            environment["ezsdr.time"]["start_lead_ns"] = json!(2_000 * MS);
        }
        let profile = rig::session_profile(rig_name, json!({ "id": "mock" }), &temp.0, environment);
        let rate = match Value::num(1.0e6).unwrap() {
            Value::Scalar(scalar) => scalar,
            other => panic!("{other:?}"),
        };
        let initial =
            asking("radio", &[("radio.rx.c0.stream", Scalar::Int(0)), ("radio.tx.c0.stream", Scalar::Int(0)), ("radio.rx.s0.sample_rate_hz", rate.clone()), ("radio.tx.s0.sample_rate_hz", rate)]);
        let spec = if goes { json!({ "version": 1, "policies": goes_on() }) } else { json!({ "version": 1 }) };
        let run = Run::connect_under(&profile, &initial, &spec, rig::assemble(&profile, BTreeMap::new()), Declared::default()).expect("the Session connects");
        let t0 = run.start_instant().expect("a start instant");
        let t0 = t0.ticks_in(t0.domain()).unwrap();
        Session { run, t0, now: 0, _temp: temp }
    }

    /// The verb `verb` on `radio/<path>`, at root tick `at`, with `params`; its Action.
    fn verb(&mut self, verb: &str, path: &str, at: Option<i64>, params: &[(&str, Value)], waveform: usize) -> ActionId {
        let at = at.map(|at| TimePoint::new(self.run.now().domain(), self.t0 + at));
        let params = params.iter().map(|(name, value)| (Key::parse(name).unwrap(), value.clone())).collect();
        let action = SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse(verb).unwrap(), target: resource(path), at, params };
        let bytes = vec![0u8; waveform * 8];
        let entry = self.run.submit(action, (waveform > 0).then_some(&bytes[..])).expect("the Session takes the verb");
        let Outcome::Admitted { dispatched, .. } = entry.outcome else { panic!("{verb}: {:?}", entry.outcome) };
        dispatched[0]
    }

    fn stop(&mut self, path: &str) {
        self.run.submit(SessionAction::Stop { target: Some(resource(path)) }, None).expect("the Session takes the Stop");
    }

    fn pass(&mut self, ticks: i64) {
        self.now += ticks;
        self.run.advance_to(TimePoint::new(self.run.now().domain(), self.t0 + self.now)).expect("the Run goes on");
    }

    fn end(self) -> Manifest {
        self.run.finish()
    }
}

fn ask() -> (&'static str, Value) {
    ("radio.report_start", Value::from(true))
}

fn switch() -> (&'static str, Value) {
    ("radio.tx.start", Value::from("switch"))
}

fn samples(n: i64) -> (&'static str, Value) {
    ("radio.rx.samples", Value::from(n))
}

fn event_tick(event: &Event) -> i64 {
    event.time.ticks_in(event.time.domain()).unwrap()
}

#[test]
fn mr_20_a_loss_answers_every_open_start() {
    // A receive start and, in one Run a burst, in the other a switch: all booked and none begun when the device is lost.
    for switched in [false, true] {
        let mut s = Session::new(Some(100 * MS));
        s.stop("radio/rx/s0");
        s.pass(MS);
        let receive = s.verb("start_rx", "radio/rx/s0", Some(200 * MS), &[ask()], 0);
        let transmit = if switched {
            s.verb("start_repeat", "radio/tx/s0", None, &[], 1_000);
            s.pass(MS);
            s.verb("start_repeat", "radio/tx/s0", Some(500 * MS), &[ask(), switch()], 500)
        } else {
            s.verb("send", "radio/tx/s0", Some(300 * MS), &[ask()], 1_000)
        };
        s.pass(400 * MS);
        let manifest = s.end();
        let events = &manifest.events.delivered;
        let lost = Facts { asks: true, lost: true, ..Facts::default() };
        let answers = judge(events, &BTreeMap::from([(receive, lost), (transmit, lost)]), "a loss with open starts");
        assert!(refusals(events).is_empty(), "{events:#?}");
        let at = events.iter().position(|event| event.kind.as_str() == EventKind::DEVICE_LOST).expect("DEVICE_LOST");
        for answer in answers.values() {
            assert_eq!(event_tick(&events[answer.index]), 100 * MS, "at the loss's instant: {events:#?}");
        }
        assert!(events[at + 1..].iter().all(|event| event.kind.as_str() == ezsdr_radio::kinds::START_RESULT), "nothing but the answers follows the loss: {events:#?}");
    }

    // Under the default Policy the loss ends the Run: the Provider's `stop` answers, after `DEVICE_LOST` all the same.
    let mut s = Session::with("ideal", Some(100 * MS), &[], false);
    s.run = s.run.expecting(Expect::Policy(EventKind::DEVICE_LOST));
    let transmit = s.verb("send", "radio/tx/s0", Some(300 * MS), &[ask()], 1_000);
    let ended = s.run.advance_to(TimePoint::new(s.run.now().domain(), s.t0 + 400 * MS));
    let manifest = s.end();
    let events = &manifest.events.delivered;
    assert_eq!(judge(events, &BTreeMap::from([(transmit, Facts { asks: true, lost: true, ..Facts::default() })]), "a loss that ends the Run").len(), 1, "{ended:?} {events:#?}");
}

#[test]
fn mr_20_a_start_in_and_after_the_losing_step() {
    let refused = Facts { asks: true, refused: true, ..Facts::default() };
    let (refusal, answer) = (ezsdr_radio::kinds::COMMAND_REJECTED, ezsdr_radio::kinds::START_RESULT);
    let told =
        |events: &[Event]| -> Vec<String> { events.iter().map(|event| event.kind.as_str()).filter(|kind| [refusal, answer, EventKind::DEVICE_LOST].contains(kind)).map(str::to_owned).collect() };
    let starts = |events: &[Event]| -> BTreeMap<ActionId, Facts> { refusals(events).into_keys().map(|id| (id, refused)).collect() };

    // In it: a Spec's schedule is dispatched at T0 (KC-18), so a loss at T0 is applied in the step that takes the burst. `refused` comes before the loss, for the burst was never booked.
    let temp = rig::TempDir::new("rm-44-losing-step");
    let (bytes, waveform) = experiments::waveform(1_000);
    let mut spec = experiments::transmit(1.0e6, &waveform, false, "drop_and_flag", 1_000, None);
    spec["policies"] = goes_on();
    spec["schedule"][0]["action"]["metadata"] = json!({ "radio.report_start": true });
    let profile = rig::spec_profile("ideal", json!({ "id": "mock" }), &temp.0, faults(Some(0), &[]));
    let mut run = Run::start_spec(&spec, &profile, rig::assemble(&profile, BTreeMap::from([(waveform.hash.clone(), bytes)])), Declared::default()).expect("Spec Run starts");
    let clock = run.now().domain();
    run.advance_to(TimePoint::new(clock, 10 * MS)).expect("the Run goes on");
    let manifest = run.finish();
    let events = &manifest.events.delivered;
    assert_eq!(judge(events, &starts(events), "in the losing step").len(), 1, "{events:#?}");
    assert_eq!(told(events), [refusal, answer, EventKind::DEVICE_LOST], "{events:#?}");

    // After it, also a `stop_rx` that asks (RM-46).
    let mut s = Session::new(Some(MS));
    s.pass(2 * MS);
    s.verb("send", "radio/tx/s0", None, &[ask()], 1_000);
    s.verb("start_rx", "radio/rx/s0", None, &[ask()], 0);
    s.verb("stop_rx", "radio/rx/s0", None, &[ask(), (ezsdr_radio::RX_START_ACTION, Value::from(1i64))], 0);
    s.pass(2 * MS);
    let manifest = s.end();
    let events = &manifest.events.delivered;
    assert_eq!(judge(events, &starts(events), "after the losing step").len(), 3, "{events:#?}");
    assert_eq!(told(events), [EventKind::DEVICE_LOST, refusal, answer, refusal, answer, refusal, answer], "{events:#?}");
}

#[test]
fn mr_20_a_switch_at_the_loss() {
    // A repeat of 1 000 samples from T0's neighbourhood and a switch timed at 50 ms; the first Run, without a loss, says where the boundary is.
    let run = |lost_at: Option<i64>| {
        let mut s = Session::new(lost_at);
        s.verb("start_repeat", "radio/tx/s0", None, &[], 1_000);
        s.pass(MS);
        let switched = s.verb("start_repeat", "radio/tx/s0", Some(50 * MS), &[ask(), switch()], 500);
        s.pass(100 * MS);
        let manifest = s.end();
        let events = manifest.events.delivered.clone();
        let answer = start_judge::answers(&events)[&switched];
        let rejected_at_the_loss = serde_json::to_string(&manifest).unwrap().contains(r#""reason":"MR-20: device lost""#);
        (switched, events, answer, rejected_at_the_loss)
    };
    let (_, _, unlost, _) = run(None);
    let boundary = unlost.at.expect("the switch starts");
    for (lost_at, taken) in [(boundary - US, false), (boundary, false), (boundary + 1, true), (boundary + US, true)] {
        let (switched, events, _, rejected) = run(Some(lost_at));
        // A switch with nothing sent at the loss goes to `rejected`; one tick after its first sample it is already `started`.
        assert_eq!(rejected, !taken, "a loss at {lost_at}, the boundary at {boundary}");
        let facts = Facts { asks: true, taken, lost: !taken, ..Facts::default() };
        judge(&events, &BTreeMap::from([(switched, facts)]), &format!("a loss at {lost_at}, the boundary at {boundary}"));
    }
}

// ---- the random lane ----

/// A rig of the lane: its profile, the instants from a receipt to the earliest first sample of a receive start, and the transmit in-flight window.
struct Rig {
    name: &'static str,
    /// From the submission of an untimed burst on an idle stream to its first sample.
    tx_lead: i64,
    rx_lead: i64,
    window: i64,
}

const RIGS: [Rig; 2] = [Rig { name: "ideal", tx_lead: 0, rx_lead: 0, window: 0 }, Rig { name: "x3xx", tx_lead: 5 * MS, rx_lead: 10 * MS, window: 10 * MS }];

/// Longer than any lead, window or burst of the lane: what is this long past is gone.
const QUIET: i64 = 50 * MS;

/// What the script keeps of one start.
#[derive(Clone, Copy)]
struct Start {
    asks: bool,
    /// The instant of its submission.
    submitted: i64,
    /// Whether it is refused, where the script can tell.
    refused: Option<bool>,
    kind: Kind,
}

#[derive(Clone, Copy)]
enum Kind {
    /// A burst, told apart in the `bursts` rows by its length; `dropped` when it is late with `drop_and_flag`.
    Tx { len: u32, at: Option<i64>, dropped: bool, repeat: bool, switch: bool, busy: i64 },
    /// A receive start: the instant it takes effect, the origin its segment takes, whether it is finite, and, for one whose first samples a fault takes, whether it is stopped after the gap.
    Rx { effective: i64, origin: i64, finite: bool, gap: Option<bool> },
}

#[derive(Default)]
struct Seen {
    outcomes: [u32; 5],
    moved: u32,
    switch_before: u32,
    switch_after: u32,
    rolled_back: u32,
    gaps: [u32; 2],
    predicted: [u32; 2],
    /// Accepted bursts whose start the script tells, and those it does not.
    bursts: [u32; 2],
    /// Asked bursts for which the script takes either of two answers.
    either: u32,
}

fn lane(seed: u64, rig: &Rig, seen: &mut Seen) {
    let mut state = seed;
    let mut rnd = move |n: u64| {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % n
    };
    let x3xx = rig.window > 0;
    let lost_at = (seed % 4 != 0).then(|| 300 * MS + rnd(300) as i64 * MS);
    // On x3xx one fault takes the first samples of a start; the other falls after that gap has closed, as the script does not model a gap a second fault stretches.
    let gap_fault = x3xx.then(|| (110 * MS, if rnd(2) == 0 { "rx_overflow" } else { "rx_sequence_error" }));
    let other = (300 * MS + rnd(400) as i64 * MS, if rnd(2) == 0 { "rx_overflow" } else { "rx_sequence_error" });
    let faults: Vec<(i64, &str)> = gap_fault.into_iter().chain([other]).collect();
    let mut s = Session::with(rig.name, lost_at, &faults, true);
    let mut starts: BTreeMap<ActionId, Start> = BTreeMap::new();
    // The instants of the transmit and of the receive Stops.
    let (mut tx_stops, mut rx_stops) = (Vec::new(), Vec::new());
    let mut len = 4_096u32;
    // The receive stream as the script left it: the instant the endless `start_rx` that keeps it on takes effect, the same and the end of the last finite one, and the instant of the last Stop of it.
    let (mut on, mut finite_segment, mut rx_quiet_from): (Option<i64>, Option<(i64, i64)>, i64) = (Some(0), None, 0);
    // The transmit stream: the latest instant a burst can still be busy at (never, for a repeat), and whether a repeat that was taken for sure has had no Stop.
    let (mut tx_busy, mut repeating) = (i64::MIN / 2, false);
    s.pass(5 * MS);
    if let Some((fault, _)) = gap_fault {
        // An untimed start whose origin is the fault's instant, stopped inside the gap or after it.
        let after = rnd(2) == 0;
        s.stop("radio/rx/s0");
        rx_stops.push(s.now);
        s.pass(fault - rig.rx_lead - s.now);
        let id = s.verb("start_rx", "radio/rx/s0", None, &[ask()], 0);
        starts.insert(id, Start { asks: true, submitted: s.now, refused: Some(false), kind: Kind::Rx { effective: s.now, origin: fault, finite: false, gap: Some(after) } });
        s.pass(fault + if after { 400 * MS } else { MS / 10 } - s.now);
        s.stop("radio/rx/s0");
        rx_stops.push(s.now);
        (on, rx_quiet_from) = (None, s.now);
        s.pass(MS - MS / 10);
    }
    // A burst handed over in a Stop's window and rolled back by the loss before its first sample.
    let mut roll_back = lost_at.filter(|_| x3xx);
    for _ in 0..50 {
        let asks = rnd(4) != 0;
        let mut params = if asks { vec![ask()] } else { Vec::new() };
        let now = s.now;
        let lost_now = lost_at.is_some_and(|lost| lost <= now);
        if let Some(lost) = roll_back.filter(|&lost| lost - now <= 30 * MS && lost - now > 9 * MS) {
            roll_back = None;
            s.stop("radio/tx/s0");
            tx_stops.push(now);
            s.pass(lost - 8 * MS - now);
            len += 16;
            let at = lost + MS;
            let id = s.verb("send", "radio/tx/s0", Some(at), &[ask()], len as usize);
            starts.insert(id, Start { asks: true, submitted: s.now, refused: None, kind: Kind::Tx { len, at: Some(at), dropped: false, repeat: false, switch: false, busy: s.now } });
            s.pass(MS);
            s.stop("radio/tx/s0");
            tx_stops.push(s.now);
            (tx_busy, repeating) = (s.now, false);
            s.pass(MS);
            continue;
        }
        match rnd(10) {
            choice @ 0..=4 => {
                len += 16;
                let (repeat, is_switch) = (choice > 1, choice == 4);
                if is_switch {
                    params.push(switch());
                }
                // Now, soon, far (never begun unless the Run lasts), or in the past. `x3xx` needs 5 ms of lead.
                let at = match rnd(6) {
                    0 | 1 => None,
                    2 => Some(now + rig.window + (1 + rnd(20) as i64) * MS),
                    3 => Some(now + 200 * MS),
                    4 => Some(now + 10_000 * MS),
                    _ => Some(now - 3 * MS),
                };
                let dropped = !repeat && at.is_some_and(|at| at < now);
                let idle = tx_busy < now - QUIET;
                let refused = if lost_now || (repeating && repeat && !is_switch) {
                    Some(true)
                } else if idle && !is_switch && !dropped && at.is_none_or(|at| at >= now) {
                    Some(false)
                } else {
                    None
                };
                let id = s.verb(if repeat { "start_repeat" } else { "send" }, "radio/tx/s0", at, &params, len as usize);
                starts.insert(id, Start { asks, submitted: now, refused, kind: Kind::Tx { len, at, dropped, repeat, switch: is_switch, busy: tx_busy } });
                repeating |= repeat && !is_switch && refused == Some(false);
                if !dropped && refused != Some(true) {
                    // A repeat that may have been taken never ends by itself.
                    tx_busy = tx_busy.max(if repeat { i64::MAX } else { at.unwrap_or(now).max(now) });
                }
            }
            5 | 6 => {
                // On `x3xx` a start close behind a cut begins later than the script can say.
                let cut_end = finite_segment.map_or(0, |(_, end)| end).max(rx_quiet_from);
                if x3xx && on.is_none() && cut_end + QUIET > now {
                    s.pass(MS);
                    continue;
                }
                let finite = rnd(2) == 0;
                if finite {
                    params.push(samples(2_000));
                }
                let at = (rnd(2) == 0).then(|| now + (1 + rnd(30) as i64) * MS);
                let effective = at.unwrap_or(now).max(finite_segment.map_or(0, |(_, end)| end));
                let origin = effective.max(now + rig.rx_lead);
                let id = s.verb("start_rx", "radio/rx/s0", at, &params, 0);
                let refused = lost_now || on.is_some();
                starts.insert(id, Start { asks, submitted: now, refused: Some(refused), kind: Kind::Rx { effective, origin, finite, gap: None } });
                if !refused {
                    if finite {
                        finite_segment = Some((effective, origin + 2_000 * US));
                    } else {
                        on = Some(effective);
                    }
                    // Sometimes stopped in the same step, which cuts an untimed start before its first sample.
                    if at.is_none() && rnd(3) == 0 {
                        s.stop("radio/rx/s0");
                        rx_stops.push(now);
                        rx_quiet_from = now;
                        on = on.filter(|&effective| effective > now);
                        finite_segment = finite_segment.filter(|&(effective, _)| effective > now);
                    }
                }
            }
            choice @ 7..=8 => {
                let device = choice == 8 && rnd(3) == 0;
                let (rx, tx) = (choice == 7 || device, choice == 8);
                s.stop(if device {
                    "radio"
                } else if tx {
                    "radio/tx/s0"
                } else {
                    "radio/rx/s0"
                });
                if tx {
                    tx_stops.push(now);
                    (tx_busy, repeating) = (now, false);
                }
                if rx {
                    rx_stops.push(now);
                    rx_quiet_from = now;
                    on = on.filter(|&effective| effective > now);
                    finite_segment = finite_segment.filter(|&(effective, _)| effective > now);
                }
            }
            _ => {}
        }
        s.pass((1 + rnd(20) as i64) * MS);
    }
    s.pass(400 * MS);
    let (end, t0) = (s.now, s.t0);
    let manifest = s.end();
    let events = &manifest.events.delivered;
    let mut refusals = refusals(events);
    // What the Run's end cancelled (RM-16) was accepted at its receipt.
    refusals.retain(|_, index| events[*index].payload["reason"] != ezsdr_radio::RUN_ENDED);
    let answers = start_judge::answers(events);
    let bursts = support::section(&manifest, "mock", "ezsdr.radio.mock.bursts").as_array().unwrap();
    let rows = support::section(&manifest, "mock", "ezsdr.radio.mock.segments").as_array().unwrap();
    // The transmit clock's origin is the root's, 1 000 ticks a sample.
    let burst_at = |len: u32| bursts.iter().find(|row| row["waveform_len"] == json!(len)).map(|row| row["target"]["ticks"].as_i64().unwrap() * US - t0);
    let origins: BTreeSet<i64> = rows.iter().filter(|row| row["direction"] == "rx").map(|row| row["origin"]["ticks"].as_i64().unwrap() - t0).collect();
    let mut facts = BTreeMap::new();
    for (&id, start) in &starts {
        let refused = start.refused.unwrap_or_else(|| refusals.contains_key(&id));
        if start.refused.is_some() {
            assert_eq!(refusals.contains_key(&id), refused, "{} seed {seed}: Action {}: refused", rig.name, id.0);
            seen.predicted[usize::from(refused)] += 1;
        }
        let mut fact = Facts { asks: start.asks, refused, ..Facts::default() };
        let told = answers.get(&id).and_then(|answer| answer.at).map(|at| at - t0);
        match start.kind {
            Kind::Tx { len, at, dropped, repeat, switch, busy } => {
                fact.refused |= dropped;
                fact.dropped = dropped;
                // The first sample's instant, where the script knows it and that the start was taken: a burst on an idle stream.
                let first = (start.refused == Some(false)).then(|| at.unwrap_or(start.submitted + rig.tx_lead));
                // A repeat with an accepted switch from before its first sample may or may not be replaced unsent: the script does not model the boundary.
                let taken_switch = |by: ActionId, other: &Start| by > id && matches!(other.kind, Kind::Tx { switch: true, .. }) && !refusals.contains_key(&by);
                let switched = repeat && !refused && starts.iter().any(|(&by, other)| taken_switch(by, other) && first.is_none_or(|first| other.submitted <= first));
                let known = first.filter(|_| !switched);
                fact.stopped = switched
                    || tx_stops.iter().any(|&stop| stop >= start.submitted && known.is_none_or(|first| stop <= first))
                    || known.or(at).is_some_and(|first| first >= end)
                    || (known.is_none() && busy >= end);
                let began = burst_at(len);
                // The first Stop after a burst's submission hands it over if it starts inside the in-flight window; a loss before that start rolls it back, and it has no row (§3 J3).
                let stop = tx_stops.iter().copied().find(|&stop| stop >= start.submitted);
                let rolled_back =
                    !refused && !switch && began.is_none() && first.or(at).zip(lost_at).zip(stop).is_some_and(|((at, lost), stop)| stop <= at && at < stop + rig.window && stop < lost && lost <= at);
                seen.rolled_back += u32::from(rolled_back && start.asks);
                // A loss counts only up to the first sample, and only where no Stop came before it.
                let lost = lost_at.filter(|&lost| lost < end && first.is_none_or(|first| lost <= first));
                fact.taken = match known {
                    // A Stop whose window holds the first sample hands it over, unless the loss came before that Stop.
                    Some(first) => match stop.filter(|&stop| stop <= first && first < stop + rig.window) {
                        Some(stop) => lost_at.is_none_or(|lost| lost > stop),
                        None => !fact.stopped && lost.is_none() && first < end,
                    },
                    None => began.is_some() || rolled_back,
                };
                fact.lost = !fact.taken && !refused && lost.is_some_and(|lost| !tx_stops.iter().any(|&stop| stop >= start.submitted && stop < lost));
                // With no row the script cannot always tell: a switch before the loss before the first sample may have replaced it; and a burst whose first sample it does not know, handed over in a Stop's window, may or may not have begun before the loss.
                let untold = began.is_none() && known.is_none() && !refused;
                let handed = untold && !rolled_back && stop.zip(lost_at).is_some_and(|(stop, lost)| stop < lost && lost < stop + rig.window);
                let replaced = untold && switched && lost.is_some_and(|lost| !tx_stops.iter().any(|&stop| stop >= start.submitted && stop < lost));
                if handed || replaced {
                    let outcome = answers.get(&id).map(|answer| answer.outcome);
                    fact.taken = (handed || rolled_back) && outcome == Some(StartOutcome::Started);
                    fact.lost &= !replaced;
                    fact.lost |= replaced && outcome == Some(StartOutcome::Uncertain);
                    seen.either += u32::from(start.asks);
                }
                if !refused {
                    seen.bursts[usize::from(known.is_none())] += 1;
                    assert!(!fact.taken || began.is_some() || rolled_back || handed, "{} seed {seed}: Action {}: no `bursts` row for a burst that starts", rig.name, id.0);
                }
                if let Some(told) = told.filter(|_| rolled_back || known.is_some()) {
                    assert_eq!(Some(told), first.or(at), "{} seed {seed}: Action {}: `at` is the instant the script knows", rig.name, id.0);
                }
                if let (Some(began), Some(told)) = (began, told) {
                    assert_eq!(told, began, "{} seed {seed}: Action {}: `at` is the burst's first sample", rig.name, id.0);
                    seen.moved += u32::from(at.is_some_and(|at| at != told));
                }
                if switch && !fact.refused {
                    seen.switch_before += u32::from(fact.taken && lost_at.is_some());
                    seen.switch_after += u32::from(fact.lost);
                }
            }
            Kind::Rx { effective, origin, finite, gap } => {
                fact.planned = finite && !refused;
                // A fault at the origin of a segment already in effect takes the first samples: `x3xx`'s restart gap and receive wait (144 996 samples at 1 MS/s), or a block of 2 000.
                let hit = faults.iter().find(|fault| fault.0 == origin && effective < origin);
                let first = origin + hit.map_or(0, |fault| if fault.1 == "rx_overflow" { 144_996 * US } else { 2 * MS });
                // A Stop from the instant the start takes effect to its first sample leaves it none (RM-21, RM-25).
                let cut = rx_stops.iter().any(|&stop| stop >= start.submitted && stop >= effective && stop <= first);
                let lost = lost_at.is_some_and(|lost| lost <= first);
                fact.stopped = cut || first >= end;
                fact.taken = !finite && !cut && !lost && first < end;
                fact.lost = !fact.taken && !fact.stopped && !refused && lost;
                if let Some(after) = gap {
                    seen.gaps[usize::from(after)] += 1;
                }
                if let Some(told) = told {
                    // A finite segment is only planned, at its origin; a started one is told at its first sample, after any gap.
                    assert_eq!(told, if finite { origin } else { first }, "{} seed {seed}: Action {}", rig.name, id.0);
                    let started = answers.get(&id).is_some_and(|answer| answer.outcome == StartOutcome::Started);
                    assert!(!started || hit.is_some() || origins.contains(&told), "{} seed {seed}: Action {}: no segment at {told}: {origins:?}", rig.name, id.0);
                }
            }
        }
        facts.insert(id, fact);
    }
    let answers = judge(events, &facts, &format!("{} seed {seed}", rig.name));
    for answer in answers.values() {
        let index = [StartOutcome::Started, StartOutcome::Planned, StartOutcome::Refused, StartOutcome::NotStarted, StartOutcome::Uncertain].iter().position(|o| *o == answer.outcome).unwrap();
        seen.outcomes[index] += 1;
    }
}

#[test]
fn rm_44_random_starts_on_mock_radio() {
    let (mut before, mut after) = (0, 0);
    for rig in &RIGS {
        let mut seen = Seen::default();
        for seed in 0..40 {
            println!("{} seed {seed}", rig.name);
            lane(seed, rig, &mut seen);
        }
        let Seen { outcomes, moved, switch_before, switch_after, rolled_back, gaps, predicted, bursts, either } = seen;
        let counts = format!(
            "{}: outcomes {outcomes:?}, moved {moved}, switches before {switch_before} and after {switch_after} a loss, rolled back {rolled_back}, gaps {gaps:?}, predicted {predicted:?}, bursts told and untold {bursts:?}, either answer {either}",
            rig.name
        );
        println!("{counts}");
        assert!(outcomes.iter().all(|&n| n > 0) && moved > 0 && predicted.iter().all(|&n| n > 0) && bursts[0] > 0, "{counts}");
        assert!(rig.window == 0 || (rolled_back > 0 && gaps.iter().all(|&n| n > 0)), "{counts}");
        (before, after) = (before + switch_before, after + switch_after);
    }
    assert!(before > 0 && after > 0, "switches {before} before and {after} after a loss");
}
