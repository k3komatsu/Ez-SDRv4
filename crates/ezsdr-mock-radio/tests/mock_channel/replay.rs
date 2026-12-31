//! MR-43, RM-13..RM-15, RM-40 (8c-1c, sitting 1): the Mock's Replay radio. A repeat's earliest start is the floor of its upload (the Stop term, the device link's
//! earlier uploads, its own upload and the lead); the refusals a Replay radio adds; one device link is one upload at a time.
//!
//! The root is 1 GHz (1 000 root ticks a sample at 1 MS/s) unless a test says otherwise, and every literal is hand-computed from the decided terms: a 36 000 B
//! upload on 10 GbE takes `10 000 000 + ceil(36 000 * 10^9 / 380 000 000) = 10 094 737` ns, the lead is `max(2 ms, 5 ms) = 5 ms`.

use super::*;
use ezsdr_kernel::event::Event;

const T0: i64 = 2_000_000_000;

struct Rig {
    world: World,
    radio: Radio,
    /// The root tick the Run starts at, and the transmit sample that instant is: a booking's `at` is counted in samples after it.
    t0: i64,
    s0: i64,
}

/// A started `x3xx` Mock on a loopback: `link` GbE, one transmit element when `one_tx`, Replay when `replay`, at root `root_hz`, with `extra` constraints.
fn rig_at(link: i64, one_tx: bool, replay: bool, extra: &[(&str, Constraint)], extra_selector: &[(&str, Value)], root_hz: u64) -> Rig {
    rig_from(link, one_tx, replay, extra, extra_selector, root_hz, T0, 2_000_000)
}

/// [`rig_at`] started at root tick `t0`, which is transmit sample `s0` of the stream's clock (the clock's origin is root tick 0).
#[allow(clippy::too_many_arguments)]
fn rig_from(link: i64, one_tx: bool, replay: bool, extra: &[(&str, Constraint)], extra_selector: &[(&str, Value)], root_hz: u64, t0: i64, s0: i64) -> Rig {
    let environment = json!({ "sim.seed": 1, "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] } });
    rig_in(environment, link, one_tx, replay, extra, extra_selector, root_hz, t0, s0)
}

/// [`rig_from`] in the environment `environment`.
#[allow(clippy::too_many_arguments)]
fn rig_in(environment: serde_json::Value, link: i64, one_tx: bool, replay: bool, extra: &[(&str, Constraint)], extra_selector: &[(&str, Value)], root_hz: u64, t0: i64, s0: i64) -> Rig {
    let world = World::with_root(environment, root_hz);
    let mut selector = vec![("link_gbps", Value::List(vec![Scalar::from(link)]))];
    if replay {
        selector.push(("tx_replay", Value::Scalar(Scalar::Bool(true))));
    }
    if one_tx {
        selector.push(("tx", Value::List(vec![Scalar::from("0:A:ubx:0")])));
    }
    selector.extend(extra_selector.iter().cloned());
    let mut constraints = vec![("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.gain_db", eq(Scalar::try_from(0.0).unwrap())), ("radio.rx.c0.gain_db", eq(Scalar::try_from(0.0).unwrap()))];
    constraints.extend(extra.iter().cloned());
    let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, selector: &selector, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
    step(&world, &mut [&mut radio], t0);
    Rig { world, radio, t0, s0 }
}

fn started(link: i64, one_tx: bool, replay: bool) -> Rig {
    rig_at(link, one_tx, replay, &[], &[], 1_000_000_000)
}

impl Rig {
    fn domain(&self, stream: usize) -> ClockDomainId {
        self.world.clocks.sample_clock_records().iter().rev().find(|record| record.stream() == Some(&rid(&format!("mock/tx/s{stream}")))).unwrap().domain
    }

    fn book_with(&self, stream: usize, waveform: InputRef, at: i64, repeat: bool, policy: LatePolicy) -> Action {
        Action::TxBurst {
            target: tgt(&format!("mock/tx/s{stream}")),
            waveform: waveform.into(),
            repeat,
            at: AbsoluteDeadline::new(TimePoint::new(self.domain(stream), self.s0 + at)),
            requested_at: None,
            late_policy: policy,
            metadata: BTreeMap::new(),
        }
    }

    /// Books a silent repeat of `len` samples (one channel) on `stream`.
    fn repeat(&self, stream: usize, len: usize, at: i64, policy: LatePolicy) {
        self.radio.push(self.book_with(stream, self.world.waveform(&vec![(0.0, 0.0); len]), at, true, policy));
    }

    fn step(&mut self, tick: i64) {
        step(&self.world, &mut [&mut self.radio], tick);
    }

    fn stop(&mut self, stream: usize, tick: i64) {
        self.radio.push(Action::Stop { target: Some(tgt(&format!("mock/tx/s{stream}"))) });
        self.step(tick);
    }

    fn events(&self) -> Vec<Event> {
        self.radio.drain_events()
    }

    fn records(&self) -> Vec<BurstRecord> {
        self.radio.section("bursts").as_array().unwrap().iter().cloned().map(|row| serde_json::from_value(row).unwrap()).collect()
    }

    /// Stops `stream` at `tick` and reads the burst records after the Stop's tail.
    fn finished(&mut self, stream: usize, tick: i64) -> Vec<BurstRecord> {
        self.stop(stream, tick);
        self.step(tick + 200_000_000);
        self.records()
    }
}

fn of_kind<'a>(events: &'a [Event], kind: &str) -> Vec<&'a Event> {
    events.iter().filter(|event| event.kind.as_str() == kind).collect()
}

fn time_errors(events: &[Event]) -> Vec<&Event> {
    of_kind(events, ezsdr_radio::kinds::TIME_ERROR)
}

fn refusals(events: &[Event]) -> Vec<&Event> {
    of_kind(events, ezsdr_radio::kinds::COMMAND_REJECTED)
}

/// The burst record target of the one repeat a case booked, read after a Stop at `tick`.
fn target_of(rig: &mut Rig, tick: i64) -> i64 {
    let records = rig.finished(0, tick);
    assert_eq!(records.len(), 1, "{records:?}");
    records[0].target.ticks_in(rig.domain(0)).unwrap() - rig.s0
}

// ---- S1, S2: the earliest start of a repeat (RM-14, RM-15, RM-40) ----

/// S1: a 1 000-sample repeat tiles to 9 000 samples (36 000 B, 4 B a sample): 10 GbE uploads it in 10 094 737 ns, the lead is 5 ms and the preparation is 2 ms, so the unrounded floor is
/// `decided + 17 094 737` and the transmit lattice (1 000 ticks) puts it at sample 17 095. On 1 GbE the upload is `15 000 000 + ceil(36 000 * 10^9 / 95 000 000)
/// = 15 378 948` ns and the floor `22 378 948`, sample 22 379.
#[test]
fn mr_17_s1_a_replay_repeat_at_its_earliest_start_is_on_time() {
    for (link, floor) in [(10, 17_095), (1, 22_379)] {
        for (at, late) in [(floor - 1, true), (floor, false), (floor + 1, false)] {
            let mut rig = started(link, true, true);
            rig.repeat(0, 1_000, at, LatePolicy::SendAsapAndFlag);
            rig.step(T0);
            let events = rig.events();
            let case = format!("{link} GbE at {at}");
            assert_eq!(time_errors(&events).len(), usize::from(late), "{case}: {events:?}");
            assert!(refusals(&events).is_empty(), "{case}");
            assert_eq!(target_of(&mut rig, T0 + 200_000_000), if late { floor } else { at }, "{case}: a late repeat moves to the floor, an on-time one keeps its target");
        }
    }
}

/// S2: a booking one sample before the floor is late by the shortfall against the unrounded floor, `17 094 737 - 17 094 000 = 737` ns: `SendAsap` moves it to the
/// floor with one `TIME_ERROR` naming the original target; `DropAndFlag` drops it with a `rejected` row; an untimed repeat starts at the floor and is not late.
#[test]
fn mr_17_s2_a_replay_repeat_before_its_earliest_start_moves_or_drops() {
    let mut rig = started(10, true, true);
    rig.repeat(0, 1_000, 17_094, LatePolicy::SendAsapAndFlag);
    rig.step(T0);
    let events = rig.events();
    let errors = time_errors(&events);
    assert_eq!(errors.len(), 1, "{events:?}");
    assert_eq!((errors[0].payload["outcome"].as_str(), errors[0].payload["late_by_ns"].as_i64()), (Some("send_asap"), Some(737)));
    assert_eq!(errors[0].payload["target"], json!(TimePoint::new(rig.domain(0), rig.s0 + 17_094)));
    let records = rig.finished(0, T0 + 200_000_000);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].requested_target, Some(TimePoint::new(rig.domain(0), rig.s0 + 17_094)), "the record keeps the target the caller asked for");
    assert_eq!(records[0].target.ticks_in(rig.domain(0)).unwrap() - rig.s0, 17_095);
    assert_eq!(errors[0].payload["starts_at"], json!(records[0].target), "the event told where it starts");

    let mut rig = rig_at(10, true, true, &[], &[], 1_000_000_000);
    rig.repeat(0, 1_000, 17_094, LatePolicy::DropAndFlag);
    rig.step(T0);
    let events = rig.events();
    assert_eq!(time_errors(&events).iter().map(|event| event.payload["outcome"].as_str().unwrap()).collect::<Vec<_>>(), ["drop"], "{events:?}");
    assert_eq!(rig.radio.section("rejected").as_array().unwrap().len(), 1);
    assert!(rig.finished(0, T0 + 200_000_000).is_empty(), "a dropped repeat is not transmitted");

    let mut rig = rig_at(10, true, true, &[], &[], 1_000_000_000);
    rig.radio.actions.1.store(true, Ordering::SeqCst);
    rig.repeat(0, 1_000, 0, LatePolicy::SendAsapAndFlag);
    rig.step(T0);
    assert!(time_errors(&rig.events()).is_empty(), "an untimed repeat is not late");
    assert_eq!(target_of(&mut rig, T0 + 200_000_000), 17_095, "an untimed repeat starts at the floor");
}

/// S1, two channels: one stream of two channels, 100 000 samples each, uploads 800 000 B over its two ports, `10 000 000 + ceil(800 000 * 10^9 / 380 000 000) =
/// 12 105 264` ns, floor `19 105 264`, sample 19 106; one channel uploads 400 000 B, `11 052 632`, floor `18 052 632`, sample 18 053.
#[test]
fn mr_17_s1_two_channels() {
    for (channels, floor) in [(2, 19_106), (1, 18_053)] {
        for (at, late) in [(floor - 1, true), (floor, false)] {
            let extra: Vec<(&str, Constraint)> = if channels == 2 { vec![("radio.tx.c1.stream", eq(Scalar::from(0)))] } else { Vec::new() };
            let mut rig = rig_at(10, false, true, &extra, &[], 1_000_000_000);
            let wave = rig.world.waveform(&vec![(0.0, 0.0); 100_000 * channels]);
            rig.radio.push(rig.book_with(0, wave, at, true, LatePolicy::DropAndFlag));
            rig.step(T0);
            assert_eq!(time_errors(&rig.events()).len(), usize::from(late), "{channels} channels at {at}");
        }
    }
}

/// F3: a 2-sample repeat is uploaded as its tiling, 8 192 samples = 32 768 B, `10 000 000 + ceil(32 768 * 10^9 / 380 000 000) = 10 086 232` ns, so at 200 MS/s
/// (5 ticks a sample) the floor `17 086 232` is sample 3 417 247; the raw 8 bytes would put it at 3 400 005, 17 242 samples earlier.
#[test]
fn mr_16_f3_a_two_sample_repeat_is_uploaded_as_its_tiling() {
    for (at, late) in [(3_417_246, true), (3_417_247, false)] {
        let mut rig = rig_from(10, true, true, &[("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(200e6).unwrap()))], &[], 1_000_000_000, T0, T0 / 5);
        rig.repeat(0, 2, at, LatePolicy::DropAndFlag);
        rig.step(T0);
        assert_eq!(time_errors(&rig.events()).len(), usize::from(late), "at {at}");
    }
}

/// RM-40, Opus 1a N1: the late decision reads the target's exact instant against the unrounded floor, rounded towards more lateness. At 100 MHz a 66.67 MS/s
/// stream is 1.5 ticks a sample; the 6-sample repeat tiles to 8 196 samples (32 784 B, upload 1 008 628 ticks), so its floor is 1 708 628 ticks (with the lead and the preparation),
/// between samples 1 139 085 (instant 1 708 627.5) and 1 139 086. Sample 1 139 085 is late by half a tick, reported as a whole tick (10 ns), not as 0 as a target rounded up to its
/// tick (`v_of`, tick 1 708 628) would say.
#[test]
fn mr_17_the_late_decision_reads_the_unrounded_floor() {
    let rate = Scalar::try_from(200e6 / 3.0).unwrap();
    let case = |at: i64| {
        // Root tick 3 000 000 000 is transmit sample 2 000 000 000 at 1.5 ticks a sample: the Run starts on the lattice.
        let mut rig = rig_from(10, true, true, &[("radio.tx.s0.sample_rate_hz", eq(rate.clone()))], &[], 100_000_000, 3_000_000_000, 2_000_000_000);
        rig.repeat(0, 6, at, LatePolicy::DropAndFlag);
        rig.step(rig.t0);
        rig.events()
    };
    let events = case(1_139_085);
    let errors = time_errors(&events);
    assert_eq!(errors.len(), 1, "{events:?}");
    assert_eq!((errors[0].payload["outcome"].as_str(), errors[0].payload["late_by_ns"].as_i64()), (Some("drop"), Some(10)));
    assert!(time_errors(&case(1_139_086)).is_empty());
}

// ---- S1 samples (Sol M6, Opus M3) ----

/// The waveform of `len` samples whose sample `i` is the sc16 grid value `d(i + 1)`: all distinct and non-zero, so the waveform index of a received sample is
/// `round(re / SCALE) - 1`.
fn counting(len: usize) -> Vec<(f32, f32)> {
    (0..len).map(|n| (d(n as i16 + 1), d(-(n as i16 + 1)))).collect()
}

/// S1, samples: the loopback of a Replay repeat is the waveform at index `(k - start) mod len`. `len = 3 000` puts the 2 000-sample block boundary inside a period,
/// so a Mock that restarts the waveform at each block boundary shows index 0 at the 2 000th sample where the waveform has index 2 000; `len = 1 000` keeps the wrap
/// index. The run's non-zero samples are one unbroken count through two block boundaries and two wraps, starting at index 0.
#[test]
fn mr_17_s1_samples_are_the_waveform() {
    for len in [3_000usize, 1_000] {
        let mut rig = started(10, true, true);
        let wave = rig.world.waveform(&counting(len));
        rig.radio.push(rig.book_with(0, wave, 17_100, true, LatePolicy::DropAndFlag));
        rig.step(T0);
        rig.step(T0 + 40_000_000);
        // The loopback turns the phase (`random`), so a sample is read by its magnitude: `|d(i + 1) (1 - i)| = (i + 1) * SCALE * sqrt 2`.
        let run: Vec<(i64, i64)> = rig
            .radio
            .received(0)
            .into_iter()
            .map(|(tick, re, im)| (tick, f64::from(re).hypot(f64::from(im))))
            .filter(|(_, magnitude)| *magnitude > 0.0)
            .map(|(tick, magnitude)| (tick, (magnitude / (f64::from(SCALE) * std::f64::consts::SQRT_2)).round() as i64 - 1))
            .collect();
        assert!(run.len() > 2 * len + 2_000, "len {len}: {} samples reach the receiver", run.len());
        assert_eq!(run[0].1, 0, "len {len}: the first radiated sample is the waveform's first");
        for pair in run.windows(2) {
            assert_eq!(pair[1].0, pair[0].0 + 1, "len {len}: the run is contiguous");
            assert_eq!(pair[1].1, (pair[0].1 + 1) % len as i64, "len {len}: sample {} follows index {}", pair[1].0, pair[0].1);
        }
    }
}

// ---- S3..S6: the refusals a Replay radio adds (RM-13) ----

fn reason(event: &Event) -> &str {
    event.payload["reason"].as_str().unwrap()
}

/// S3: an odd-length repeat is refused with the dispatched Action's id (the first, 1) and a reason naming the alignment 2; a host radio is not refused for alignment.
#[test]
fn mr_16_s3_an_odd_repeat_on_a_replay_radio_is_refused() {
    let mut rig = started(10, true, true);
    rig.repeat(0, 1_001, 20_000, LatePolicy::DropAndFlag);
    rig.step(T0);
    let events = rig.events();
    let refused = refusals(&events);
    assert_eq!(refused.len(), 1, "{events:?}");
    assert_eq!((refused[0].payload["action"].clone(), refused[0].payload["kind"].as_str()), (json!(1), Some("tx_burst")));
    assert!(reason(refused[0]).contains("multiple of RM-13's alignment of 2 samples"), "{}", reason(refused[0]));
    assert_eq!(rig.radio.section("rejected").as_array().unwrap().len(), 1, "the refusal is recorded");
    assert!(rig.records().is_empty(), "nothing is transmitted");
    // The next Action is served (RM-13).
    rig.repeat(0, 1_000, 20_000, LatePolicy::DropAndFlag);
    rig.step(T0);
    assert!(refusals(&rig.events()).is_empty());

    let mut host = rig_at(10, true, false, &[], &[], 1_000_000_000);
    host.repeat(0, 1_001, 20_000, LatePolicy::DropAndFlag);
    host.step(T0);
    assert!(refusals(&host.events()).is_empty(), "a host radio's alignment is 1");
}

/// A waveform reference of `samples` samples per channel whose bytes the Run does not hold: only the length gate can refuse it without them.
fn unheld(world: &World, samples: u64, channels: u64) -> InputRef {
    let mut reference = world.waveform(&[(0.0, 0.0), (0.0, 0.0)]);
    reference.size_bytes = samples * 8 * channels;
    reference
}

/// S4: a repeat over the share minus the zero region is refused by the length gate, before the bytes gate, with a reason naming the limit. One channel on a one-TX
/// layout: 268 427 264 samples; two transmit channels on the device: 134 213 632 each; a host radio takes 300 000 000.
#[test]
fn mr_16_s4_a_repeat_over_the_share_minus_the_zero_region_is_refused() {
    for (one_tx, channels, limit) in [(true, 1u64, 268_427_264u64), (false, 2, 134_213_632)] {
        let extra: Vec<(&str, Constraint)> = if channels == 2 { vec![("radio.tx.c1.stream", eq(Scalar::from(0)))] } else { Vec::new() };
        for (len, over) in [(limit + 2, true), (limit, false)] {
            let mut rig = rig_at(10, one_tx, true, &extra, &[], 1_000_000_000);
            let wave = unheld(&rig.world, len, channels);
            rig.radio.push(rig.book_with(0, wave, 20_000, true, LatePolicy::DropAndFlag));
            rig.step(T0);
            let events = rig.events();
            let refused = refusals(&events);
            assert_eq!(refused.len(), 1, "{len}: {events:?}");
            assert_eq!(refused[0].payload["action"], json!(1));
            assert_eq!(rig.radio.section("rejected").as_array().unwrap().len(), 1, "{len}: the refusal is recorded");
            rig.repeat(0, 1_000, 20_000, LatePolicy::DropAndFlag);
            rig.step(T0);
            assert!(refusals(&rig.events()).is_empty(), "{len}: the next Action is served");
            if over {
                assert!(reason(refused[0]).contains(&format!("over RM-13's limit of {limit} samples")), "{}", reason(refused[0]));
            } else {
                assert!(!reason(refused[0]).contains("limit"), "{len} passes the length gate and meets the bytes gate: {}", reason(refused[0]));
            }
        }
    }
    let mut host = rig_at(10, true, false, &[], &[], 1_000_000_000);
    let wave = unheld(&host.world, 300_000_000, 1);
    host.radio.push(host.book_with(0, wave, 20_000, true, LatePolicy::DropAndFlag));
    host.step(T0);
    assert!(!reason(refusals(&host.events())[0]).contains("limit"), "a host radio's limit is 2^32 - 1");
}

/// S5: a finite burst on a Replay radio is refused with its id before the length and bytes gates (its bytes are not held); a host radio books it.
#[test]
fn mr_16_s5_a_finite_burst_on_a_replay_radio_is_refused() {
    let mut rig = started(10, true, true);
    let wave = unheld(&rig.world, 100, 1);
    rig.radio.push(rig.book_with(0, wave, 20_000, false, LatePolicy::DropAndFlag));
    rig.step(T0);
    let events = rig.events();
    let refused = refusals(&events);
    assert_eq!(refused.len(), 1, "{events:?}");
    assert_eq!(refused[0].payload["action"], json!(1));
    assert!(reason(refused[0]).contains("transmits a repeat only") && reason(refused[0]).contains("Stop"), "{}", reason(refused[0]));
    assert_eq!(rig.radio.section("rejected").as_array().unwrap().len(), 1, "the refusal is recorded");
    rig.repeat(0, 1_000, 20_000, LatePolicy::DropAndFlag);
    rig.step(T0);
    assert!(refusals(&rig.events()).is_empty(), "the next Action is served");

    let mut host = rig_at(10, true, false, &[], &[], 1_000_000_000);
    host.radio.push(host.book_with(0, host.world.waveform(&vec![(0.0, 0.0); 100]), 20_000, false, LatePolicy::DropAndFlag));
    host.step(T0);
    assert!(refusals(&host.events()).is_empty());
}

/// S6: a repeat switch on a Replay radio is refused with the Replay reason (not "no repeat is playing") and its id, and the playing repeat is unchanged; a host radio
/// switches.
#[test]
fn mr_16_s6_a_switch_on_a_replay_radio_is_refused() {
    for replay in [true, false] {
        let mut rig = rig_at(10, true, replay, &[], &[], 1_000_000_000);
        rig.repeat(0, 1_000, 17_100, LatePolicy::DropAndFlag);
        rig.step(T0);
        rig.step(T0 + 2_000_000);
        let wave = rig.world.waveform(&vec![(0.5, 0.0); 1_000]);
        let odd = rig.world.waveform(&vec![(0.5, 0.0); 999]);
        let before = (rig.radio.section("bursts"), rig.radio.section("segments"));
        for wave in [wave, odd] {
            let mut switch = rig.book_with(0, wave, 40_000, true, LatePolicy::SendAsapAndFlag);
            if let Action::TxBurst { metadata, .. } = &mut switch {
                metadata.insert(key("radio.tx.start"), Value::Scalar(Scalar::from("switch")));
            }
            rig.radio.push(switch);
        }
        rig.step(T0 + 20_000_000);
        let events = rig.events();
        let refused = refusals(&events);
        if replay {
            // An odd-length switch is refused for being a switch, not for its alignment: the Replay check comes first.
            assert_eq!(refused.len(), 2, "{events:?}");
            for (refusal, action) in refused.iter().zip([2, 3]) {
                assert_eq!(refusal.payload["action"], json!(action));
                assert!(reason(refusal).contains("does not switch a repeat"), "{}", reason(refusal));
            }
            assert_eq!(rig.radio.section("switches").as_array().unwrap().len(), 0);
            assert_eq!((rig.radio.section("bursts"), rig.radio.section("segments")), before, "the playing repeat is unchanged");
            assert_eq!(rig.radio.section("rejected").as_array().unwrap().len(), 2, "both refusals are recorded");
            let records = rig.finished(0, T0 + 30_000_000);
            assert_eq!(records.len(), 1, "the first repeat plays on and finishes as one burst: {records:?}");
            assert_eq!(records[0].target.ticks_in(rig.domain(0)).unwrap() - rig.s0, 17_100);
        } else {
            assert_eq!(refused.len(), 1, "a host radio switches the first and refuses the second, one switch pending: {events:?}");
            assert_eq!(rig.radio.section("switches").as_array().unwrap().len(), 1);
        }
    }
}

/// MR-32, RM-13: on a Replay radio the repeat constraints are refused before MR-17's decision and before the waveform's bytes: a late burst of an odd length whose
/// bytes are not held is refused for its alignment (not for its bytes, not with a `TIME_ERROR`); one over the share for its limit; one of a legal length for its bytes.
#[test]
fn mr_32_a_replay_repeat_refusals_hold_their_place_in_handle_tx_burst() {
    let mut rig = started(10, true, true);
    for (samples, expected) in [(1_001u64, "alignment of 2 samples"), (268_427_266, "limit of 268427264 samples"), (1_000, "bytes do not have its size_bytes")] {
        let wave = unheld(&rig.world, samples, 1);
        rig.radio.push(rig.book_with(0, wave, 1, true, LatePolicy::DropAndFlag));
        rig.step(T0);
        let events = rig.events();
        assert!(time_errors(&events).is_empty(), "{samples}: the refusal precedes MR-17's decision: {events:?}");
        let refused = refusals(&events);
        assert_eq!(refused.len(), 1, "{samples}: {events:?}");
        assert!(reason(refused[0]).contains(expected), "{samples}: {}", reason(refused[0]));
    }
}

// ---- N6: the start after a Stop (RM-40) ----

/// A one-TX Replay radio whose repeat of 1 000 samples is on the air from sample 17 100 and is Stopped at `s = T0 + 20 ms` (sample 20 000). At 1 MS/s the Stop window is
/// `W = 10 ms + 74 752 samples = 84 752 000` ticks, so the Stop holds the stream until sample 104 752, and the next 36 000 B upload (10 094 737 ns), the 2 ms preparation and the 5 ms lead put
/// the floor at `104 752 000 + 17 094 737 = 121 846 737` ticks after the origin: sample 121 847 (a host radio's bound would give about 25 100).
fn stopped() -> Rig {
    stopped_at(T0 + 20_000_000)
}

/// [`stopped`] with the Stop at root tick `tick`, which need not be a sample's instant.
fn stopped_at(tick: i64) -> Rig {
    let mut rig = started(10, true, true);
    rig.repeat(0, 1_000, 17_100, LatePolicy::DropAndFlag);
    rig.step(T0);
    rig.step(T0 + 18_000_000);
    rig.stop(0, tick);
    rig.events();
    rig
}

/// 2b-4c (owner, 2026-12-10): a Stop 3 ms before the start of an issued repeat bounds the stream at `at + W` (sample 100 000 + 84 752 = 184 752), not `s + W`: the record ends at the
/// cut sample 184 752 (84 752 samples) and the next booking's floor, `184 752 000 + 17 094 737 = 201 846 737` ticks, is sample 201 847.
#[test]
fn mr_16_n6h_a_stop_between_issue_and_start_bounds_from_the_start() {
    for (at, late) in [(201_846, true), (201_847, false)] {
        let mut rig = started(10, true, true);
        rig.repeat(0, 1_000, 100_000, LatePolicy::DropAndFlag);
        rig.step(T0);
        rig.stop(0, T0 + 97_000_000);
        rig.events();
        rig.repeat(0, 1_000, at, LatePolicy::SendAsapAndFlag);
        rig.step(T0 + 97_000_000);
        let events = rig.events();
        assert_eq!(time_errors(&events).len(), usize::from(late), "at {at}: {events:?}");
        let records = rig.finished(0, T0 + 400_000_000);
        assert_eq!((records[0].samples, records.last().unwrap().target.ticks_in(rig.domain(0)).unwrap() - rig.s0), (84_752, 201_847), "at {at}: {records:?}");
    }
}

/// N6a: after a Stop that radiated, a repeat starts no earlier than the bound plus its upload plus its lead, not at the bound plus the upload (5 ms early).
#[test]
fn mr_16_n6a_a_repeat_after_a_stop_waits_for_the_bound_then_the_upload_then_the_lead() {
    for (at, late) in [(121_846, true), (121_847, false)] {
        let mut rig = stopped();
        rig.repeat(0, 1_000, at, LatePolicy::SendAsapAndFlag);
        rig.step(T0 + 20_000_000);
        let events = rig.events();
        assert_eq!(time_errors(&events).len(), usize::from(late), "at {at}: {events:?}");
        let records = rig.finished(0, T0 + 200_000_000);
        assert_eq!(records.last().unwrap().target.ticks_in(rig.domain(0)).unwrap() - rig.s0, 121_847, "at {at}");
    }
}

/// N6a, Neon M2: the Stop bound `s + W` enters the floor unrounded and the sum is rounded once (RM-40). A Stop at `s = T0 + 20 000 200` (between samples) has the bound
/// `s + 84 752 000` and the floor `s + 84 752 000 + 17 094 737 = T0 + 121 846 937`, sample 121 847; a bound rounded to the lattice first (`T0 + 104 753 000`) gives 121 848.
/// At 200e6/7 Hz (35 ticks a sample) `W = 12 616 320` ticks is 10 past a sample: a Stop on the lattice at sample 600 000 puts the floor at `21 000 000 + 12 616 320 +
/// 17 094 737 = 50 711 057` ticks after the start, sample 1 448 888 (a rounded bound gives 1 448 889).
#[test]
fn mr_16_n6a_the_stop_bound_enters_the_floor_unrounded() {
    for (at, late) in [(121_846, true), (121_847, false)] {
        let mut rig = stopped_at(T0 + 20_000_200);
        rig.repeat(0, 1_000, at, LatePolicy::DropAndFlag);
        rig.step(T0 + 20_000_200);
        assert_eq!(time_errors(&rig.events()).len(), usize::from(late), "off a sample, at {at}");
    }
    for (at, late) in [(1_448_887, true), (1_448_888, false)] {
        let t0 = 2_000_000_030;
        let rate = [("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(200e6 / 7.0).unwrap()))];
        let mut rig = rig_from(10, true, true, &rate, &[], 1_000_000_000, t0, 57_142_858);
        rig.repeat(0, 1_000, 488_600, LatePolicy::DropAndFlag);
        rig.step(t0);
        rig.step(t0 + 18_000_000);
        rig.stop(0, t0 + 21_000_000);
        rig.events();
        rig.repeat(0, 1_000, at, LatePolicy::DropAndFlag);
        rig.step(t0 + 21_000_000);
        assert_eq!(time_errors(&rig.events()).len(), usize::from(late), "200e6/7 Hz, at {at}");
    }
}

/// N6b: an `at` between the bound (sample 104 752) and the floor follows its late policy: `SendAsap` moves to the floor with a `TIME_ERROR`, `DropAndFlag` is dropped;
/// the floor applies to the late decision, not only to the placement.
#[test]
fn mr_16_n6b_an_at_between_the_bound_and_the_floor_follows_its_late_policy() {
    for (policy, outcome) in [(LatePolicy::SendAsapAndFlag, "send_asap"), (LatePolicy::DropAndFlag, "drop")] {
        let mut rig = stopped();
        rig.repeat(0, 1_000, 110_000, policy);
        rig.step(T0 + 20_000_000);
        let events = rig.events();
        let errors = time_errors(&events);
        assert_eq!(errors.len(), 1, "{outcome}: {events:?}");
        assert_eq!(errors[0].payload["outcome"], outcome);
        // 121 846 737 - 110 000 000 ticks late.
        assert_eq!(errors[0].payload["late_by_ns"], 11_846_737);
    }
}

/// N6c: a Stop that adds nothing adds nothing: one whose bound the next booking's decision has passed, and one that cancelled only an unissued booking.
#[test]
fn mr_16_n6c_a_cleared_stop_adds_nothing() {
    // The bound (sample 104 752) is behind a decision at 110 ms: the floor is `110 000 000 + 2 000 000 + 15 094 737`, sample 127 095.
    let mut rig = stopped();
    rig.step(T0 + 110_000_000);
    rig.repeat(0, 1_000, 127_094, LatePolicy::DropAndFlag);
    rig.step(T0 + 110_000_000);
    assert_eq!(time_errors(&rig.events()).len(), 1, "127 094 is one sample before the floor");
    rig.repeat(0, 1_000, 127_095, LatePolicy::DropAndFlag);
    rig.step(T0 + 110_000_000);
    assert!(time_errors(&rig.events()).is_empty(), "127 095 is the floor");

    // A repeat booked for 1 s and Stopped at 100 ms was never issued: the Stop holds nothing, and the cancelled booking's preparation end is its `ready`, 102 ms, which equals the rebooking's own `ready`, so the next floor is `102 000 000 + 15 094 737 = 117 094 737`, sample 117 095.
    let mut rig = started(10, true, true);
    rig.repeat(0, 1_000, 1_000_000, LatePolicy::DropAndFlag);
    rig.step(T0 + 100_000_000);
    rig.stop(0, T0 + 100_000_000);
    rig.events();
    for (at, late) in [(117_094, true), (117_095, false)] {
        rig.repeat(0, 1_000, at, LatePolicy::DropAndFlag);
        rig.step(T0 + 100_000_000);
        assert_eq!(time_errors(&rig.events()).len(), usize::from(late), "at {at}");
    }
}

// ---- O1: uploads on one device link are one at a time (RM-40) ----

/// 2 097 152 samples a stream, 8 MiB of device memory: on 1 GbE it uploads in `15 000 000 + ceil(8 388 608 * 10^9 / 95 000 000) = 103 301 137` ns.
const EIGHT_MIB: usize = 2_097_152;

fn two_streams() -> Rig {
    rig_at(1, false, true, &[("radio.tx.c1.stream", eq(Scalar::from(1)))], &[], 1_000_000_000)
}

/// O1: the first booking's upload starts at its preparation end, 2 ms, and ends at 105 301 137; the second booking's upload starts when the first's ends, so its floor is
/// `105 301 137 + 103 301 137 + 5 000 000 = 213 602 274` ticks, sample 213 603 (the first's floor is `2 000 000 + 103 301 137 + 5 000 000 = 110 301 137`, sample 110 302);
/// two bookings that each spent the whole link would both be at 110 302.
#[test]
fn mr_16_o1_uploads_on_one_device_link_are_serialized() {
    let mut rig = two_streams();
    rig.repeat(0, EIGHT_MIB, 600_000, LatePolicy::DropAndFlag);
    rig.repeat(1, EIGHT_MIB, 213_602, LatePolicy::DropAndFlag);
    rig.repeat(1, EIGHT_MIB, 213_603, LatePolicy::DropAndFlag);
    rig.step(T0);
    let events = rig.events();
    let errors = time_errors(&events);
    assert_eq!(errors.len(), 1, "only the second stream's booking one sample early is late: {events:?}");
    assert_eq!(errors[0].payload["late_by_ns"], 274, "{events:?}");
    // The first booking's own floor is not delayed.
    let mut rig = two_streams();
    rig.repeat(0, EIGHT_MIB, 110_301, LatePolicy::DropAndFlag);
    rig.step(T0);
    assert_eq!(time_errors(&rig.events()).len(), 1);
}

/// O1, Opus M1: a cancelled booking frees only its own share of the link. `s0` uploads until 105 301 137; `s1` is booked behind it and Stopped at 1 ms before its upload
/// is issued. Booked again at 2 ms for 150 ms, it is dropped: the link is busy with `s0` until 105 301 137, so its floor is `105 301 137 + 103 301 137 + 5 000 000`,
/// 213.6 ms (a link reset at the cancel would give `2 ms + 2 ms + 103.3 ms + 5 ms = 112.3 ms` and accept it). A booking the late policy dropped holds no link time: a third
/// booking for 150 ms with `SendAsap` moves to the same floor, 213 603, not to one behind the dropped one.
#[test]
fn mr_16_o1_a_cancelled_booking_frees_only_its_own_share_of_the_link() {
    let mut rig = two_streams();
    rig.repeat(0, EIGHT_MIB, 600_000, LatePolicy::DropAndFlag);
    rig.repeat(1, EIGHT_MIB, 600_000, LatePolicy::DropAndFlag);
    rig.step(T0);
    rig.stop(1, T0 + 1_000_000);
    rig.step(T0 + 2_000_000);
    rig.events();
    rig.repeat(1, EIGHT_MIB, 150_000, LatePolicy::DropAndFlag);
    rig.step(T0 + 2_000_000);
    let events = rig.events();
    assert_eq!(time_errors(&events).iter().map(|event| event.payload["outcome"].as_str().unwrap()).collect::<Vec<_>>(), ["drop"], "the link is busy with s0: {events:?}");
    rig.repeat(1, EIGHT_MIB, 150_000, LatePolicy::SendAsapAndFlag);
    rig.step(T0 + 2_000_000);
    let events = rig.events();
    let errors = time_errors(&events);
    assert_eq!(errors.len(), 1, "{events:?}");
    // The floor: the link is free at 105 301 137, plus 103 301 137 and 5 ms, less the 150 ms asked for.
    assert_eq!(errors[0].payload["late_by_ns"], 213_602_274 - 150_000_000, "the dropped booking held no link time: {events:?}");
    assert_eq!(rig.finished(1, T0 + 400_000_000).first().map(|record| record.target.ticks_in(rig.domain(1)).unwrap() - rig.s0), Some(213_603));
}

/// O1, Neon M1: cancelling the first booking while the second is live frees the first's share, less the chunk it may have on the wire (owner, 2026-12-11: one chunk's link time, 256 KiB at 95 MB/s =
/// 2 759 411 ns, no `C`): `s0` and `s1` upload one behind the other (`s1` until 208 602 274 ns); `s0` is Stopped at 1 ms, so `s1` is moved up to upload from `1 ms + 2 759 411`, ends at
/// `3 759 411 + 103 301 137 = 107 060 548` ns, and a booking of `s0` at 2 ms has the floor `107 060 548 + 103 301 137 + 5 000 000 = 215 361 685`, sample 215 362 (a link time frozen at `s1`'s booking
/// gives 316.9 ms and drops it at 250 ms). Cancelled after its upload ended, at 150 ms, `s1` stays at 105.3 ms: its end 208 602 274 gives the floor 316 903 411, sample 316 904 (a link given
/// back to `now` gives 363 603). Cancelled mid-upload, at 50 ms, `s1` starts at `50 ms + 2 759 411`: the floor is `156 060 548 + 103 301 137 + 5 000 000`, sample 264 362.
#[test]
fn mr_16_o1_cancelling_the_first_frees_its_share_while_the_second_is_live() {
    for (cancel_ms, floor) in [(1, 215_362), (50, 264_362), (150, 316_904)] {
        for (at, late) in [(floor - 1, true), (floor, false), (floor + 20_000, false)] {
            let mut rig = two_streams();
            rig.repeat(0, EIGHT_MIB, 600_000, LatePolicy::DropAndFlag);
            rig.repeat(1, EIGHT_MIB, 600_000, LatePolicy::DropAndFlag);
            rig.step(T0);
            rig.stop(0, T0 + cancel_ms * 1_000_000);
            rig.step(T0 + cancel_ms * 1_000_000 + 1_000_000);
            rig.events();
            rig.repeat(0, EIGHT_MIB, at, LatePolicy::DropAndFlag);
            rig.step(T0 + cancel_ms * 1_000_000 + 1_000_000);
            let events = rig.events();
            assert_eq!(time_errors(&events).len(), usize::from(late), "cancelled at {cancel_ms} ms, at {at}: {events:?}");
        }
    }
}

/// O1 (Neon M1 of the Sol fix round): a cancelled upload with nothing behind it still holds the link for the chunk it may have on the wire. The only upload, cancelled at 1 ms or 50 ms (started), leaves the link
/// free at `cancel + 2 759 411` ns: a booking decided at the cancel is ready 2 ms later, before the hold's end, so it has the floor `cancel + 2 759 411 + 103 301 137 + 5 000 000` (sample 112 061 and 161 061),
/// not its own preparation's `+ 2 ms` (111 302, 160 302).
#[test]
fn mr_16_o1_cancelling_the_only_upload_holds_the_link_for_one_chunk() {
    for (cancel_ms, floor) in [(1, 112_061), (50, 161_061)] {
        for (at, late) in [(floor - 1, true), (floor, false)] {
            let mut rig = two_streams();
            rig.repeat(0, EIGHT_MIB, 600_000, LatePolicy::DropAndFlag);
            rig.step(T0);
            rig.stop(0, T0 + cancel_ms * 1_000_000);
            rig.events();
            rig.repeat(0, EIGHT_MIB, at, LatePolicy::DropAndFlag);
            rig.step(T0 + cancel_ms * 1_000_000);
            let events = rig.events();
            assert_eq!(time_errors(&events).len(), usize::from(late), "cancelled at {cancel_ms} ms, at {at}: {events:?}");
        }
    }
}

/// O1 (second re-check, Neon minor 1): two cancels in a row, the second 1 ms after the first and before its hold (2 759 411 ns on 1 GbE) has run out, with nothing behind either: the link is free at the second
/// cancel plus its hold, `2 ms + 2 759 411`, so a booking decided at the second cancel (2 ms) is ready at 4 ms, before the hold's end, and has the floor `4 759 411 + 103 301 137 + 5 000 000`, sample 113 061
/// (112 302 if the second hold were lost: the link would be free at the first hold's end, 3 759 411 ns, before the booking is ready at 4 ms).
#[test]
fn mr_16_o1_two_cancels_in_a_row_keep_the_later_hold() {
    for (at, late) in [(113_060, true), (113_061, false)] {
        let mut rig = two_streams();
        rig.repeat(0, EIGHT_MIB, 600_000, LatePolicy::DropAndFlag);
        rig.repeat(1, EIGHT_MIB, 600_000, LatePolicy::DropAndFlag);
        rig.step(T0);
        rig.stop(0, T0 + 1_000_000);
        rig.stop(1, T0 + 2_000_000);
        rig.events();
        rig.repeat(0, EIGHT_MIB, at, LatePolicy::DropAndFlag);
        rig.step(T0 + 2_000_000);
        let events = rig.events();
        assert_eq!(time_errors(&events).len(), usize::from(late), "at {at}: {events:?}");
    }
}

/// O1: the uploads of two devices are independent: the second device's booking is at its own floor, `103 301 137 + 2 000 000 + 5 000 000 = 110 301 137`, sample 110 302.
#[test]
fn mr_16_o1_two_devices_have_their_own_links() {
    let tx = Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("1:A:ubx:0")]);
    let rx = Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("1:A:ubx:0")]);
    let links = Value::List(vec![Scalar::from(1), Scalar::from(1)]);
    let mut rig = rig_at(1, false, true, &[("radio.tx.c1.stream", eq(Scalar::from(1)))], &[("tx", tx), ("rx", rx), ("devices", Value::from(2)), ("link_gbps", links)], 1_000_000_000);
    rig.repeat(0, EIGHT_MIB, 600_000, LatePolicy::DropAndFlag);
    rig.repeat(1, EIGHT_MIB, 110_302, LatePolicy::DropAndFlag);
    rig.step(T0);
    let events = rig.events();
    assert!(time_errors(&events).is_empty() && refusals(&events).is_empty(), "{events:?}");
}

// ---- N5: a period over one second (RM-40) ----

/// N5: a 1 000 002-sample repeat (over one second at 1 MS/s) is accepted, with no lease, starvation or event but its start: it tiles to itself (4 000 008 B, upload
/// `10 000 000 + ceil(4 000 008 * 10^9 / 380 000 000) = 20 526 337` ns, floor `27 526 337`, sample 27 527), and after a Stop at 2.5 s its record's samples are whole
/// periods plus the rest.
#[test]
fn mr_16_n5_a_period_over_one_second_is_accepted_and_has_no_lease() {
    let mut rig = started(10, true, true);
    rig.repeat(0, 1_000_002, 27_527, LatePolicy::DropAndFlag);
    rig.step(T0);
    rig.step(T0 + 2_500_000_000);
    let events = rig.events();
    assert!(refusals(&events).is_empty() && time_errors(&events).is_empty(), "{events:?}");
    let records = rig.finished(0, T0 + 2_500_000_000);
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.target.ticks_in(rig.domain(0)).unwrap() - rig.s0, 27_527);
    assert_eq!(record.wraps, record.samples / 1_000_002);
    assert!(record.wraps >= 2, "{} wraps", record.wraps);
    let events = rig.events();
    assert!(events.iter().all(|event| event.severity != ezsdr_kernel::event::Severity::Error), "no lease, no underflow: {events:?}");
}

// ---- RM-32, MR-2, MR-3 ----

/// RM-32 (MR-6): a Replay radio admits two 200 MS/s transmit streams on 10 GbE, which one host link refuses; its receive direction is summed as before.
#[test]
fn mr_06_a_replay_radio_admits_two_200_msps_transmit_streams() {
    let binding = |replay: bool| {
        let mut selector = layout_support::mock_x3xx_selector("mock", &["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
        selector.insert(Ident::parse("link_gbps").unwrap(), Value::List(vec![Scalar::from(10)]));
        if replay {
            selector.insert(Ident::parse("tx_replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
        }
        Binding { module: module_ref().into(), selector, profile: Some(ProfileRef { name: "x3xx".to_owned(), version: Version::new(0, 1, 0) }.into()), feed: None }
    };
    let request = |constraints: &[(&str, Constraint)]| Requested { resource: rid("mock"), constraints: constraints.iter().map(|(name, constraint)| (key(name), constraint.clone())).collect() };
    let rate = || Scalar::try_from(200e6).unwrap();
    let tx =
        request(&[("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(1))), ("radio.tx.s0.sample_rate_hz", eq(rate())), ("radio.tx.s1.sample_rate_hz", eq(rate()))]);
    let rx =
        request(&[("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(1))), ("radio.rx.s0.sample_rate_hz", eq(rate())), ("radio.rx.s1.sample_rate_hz", eq(rate()))]);
    let replay = MockRadio::from_binding(&binding(true)).unwrap();
    let host = MockRadio::from_binding(&binding(false)).unwrap();
    assert!(replay.coerce(&tx).unwrap().rejected.is_empty(), "a Replay radio's transmit direction is not summed");
    assert!(host.coerce(&tx).unwrap().rejected.iter().any(|rejected| rejected.reason.starts_with("RM-32:")), "a host radio's is");
    for radio in [&replay, &host] {
        assert!(radio.coerce(&rx).unwrap().rejected.iter().any(|rejected| rejected.reason.starts_with("RM-32:")), "receive is summed on both");
    }
}

/// RX-2 (MR-2, MR-46): `rx_replay: true` makes a receive Replay radio on `x3xx` (the record bounds are declared); false and absent are the host radio, and `ideal` refuses the key.
#[test]
fn mr_46_rx_replay_is_accepted_on_x3xx_only() {
    let binding = |profile: &str, value: Option<Value>| {
        let mut selector = if profile == "x3xx" { layout_support::mock_x3xx_selector("mock", &["0:A:ubx:0"], &["0:A:ubx:0"]) } else { layout_support::ideal_selector("mock", 2, 2) };
        if let Some(value) = value {
            selector.insert(Ident::parse("rx_replay").unwrap(), value);
        }
        let version = if profile == "x3xx" { Version::new(0, 1, 0) } else { Version::new(2, 0, 0) };
        Binding { module: module_ref().into(), selector, profile: Some(ProfileRef { name: profile.to_owned(), version }.into()), feed: None }
    };
    let replay = MockRadio::from_binding(&binding("x3xx", Some(Value::Scalar(Scalar::Bool(true))))).expect("rx_replay is the receive Replay radio");
    assert!(replay.instance().tree.capabilities.contains_key(&key("radio.rx.record_max_samples")));
    for value in [None, Some(Value::Scalar(Scalar::Bool(false)))] {
        let radio = MockRadio::from_binding(&binding("x3xx", value)).expect("rx_replay off is the host radio");
        assert!(!radio.instance().tree.capabilities.contains_key(&key("radio.rx.record_max_samples")));
    }
    let message = MockRadio::from_binding(&binding("ideal", Some(Value::Scalar(Scalar::Bool(true))))).err().expect("ideal refuses rx_replay").message;
    assert!(message.starts_with("MR-2: unsupported selector key `rx_replay`; the keys are ") && message.matches("rx_replay").count() == 1, "{message}");
}

/// MR-2: `tx_replay` is a Bool on `x3xx`; a string is refused naming the key, and `ideal` refuses the key as unsupported. A Replay radio with no transmit channel is
/// accepted and has no Replay keys (RM-29).
#[test]
fn mr_02_the_replay_key_is_read_and_refused_where_it_does_not_apply() {
    let with = |profile: &str, replay: Value, tx: Option<&[&str]>| {
        let mut selector = if profile == "x3xx" { layout_support::mock_x3xx_selector("mock", &["0:A:ubx:0"], tx.unwrap_or(&["0:A:ubx:0"])) } else { layout_support::ideal_selector("mock", 2, 2) };
        selector.insert(Ident::parse("tx_replay").unwrap(), replay);
        let version = if profile == "x3xx" { Version::new(0, 1, 0) } else { Version::new(2, 0, 0) };
        Binding { module: module_ref().into(), selector, profile: Some(ProfileRef { name: profile.to_owned(), version }.into()), feed: None }
    };
    let capabilities = |radio: &MockRadio| radio.instance().tree.capabilities.contains_key(&key("radio.perf.tx_upload_bytes_per_s"));
    assert!(capabilities(&MockRadio::from_binding(&with("x3xx", Value::Scalar(Scalar::Bool(true)), None)).unwrap()));
    assert!(!capabilities(&MockRadio::from_binding(&with("x3xx", Value::Scalar(Scalar::Bool(false)), None)).unwrap()));
    let message = MockRadio::from_binding(&with("x3xx", Value::from("yes"), None)).err().expect("a string is refused").message;
    assert!(message.starts_with("MR-2:") && message.contains("tx_replay"), "{message}");
    let message = MockRadio::from_binding(&with("ideal", Value::Scalar(Scalar::Bool(true)), None)).err().expect("ideal refuses the key").message;
    assert!(message.contains("unsupported selector key `tx_replay`"), "{message}");
    // The old key `replay` is no longer a key: refused as any unknown key.
    let mut old = layout_support::mock_x3xx_selector("mock", &["0:A:ubx:0"], &["0:A:ubx:0"]);
    old.insert(Ident::parse("replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
    let binding = Binding { module: module_ref().into(), selector: old, profile: Some(ProfileRef { name: "x3xx".to_owned(), version: Version::new(0, 1, 0) }.into()), feed: None };
    let message = MockRadio::from_binding(&binding).err().expect("the old key is refused").message;
    assert!(message.contains("unsupported selector key `replay`"), "{message}");
    let none = MockRadio::from_binding(&with("x3xx", Value::Scalar(Scalar::Bool(true)), Some(&[]))).unwrap();
    assert!(!capabilities(&none), "no transmit channel, no Replay terms");
    // Two devices: the bundle's share is the least of the devices' (RM-13): device 0 has two transmit channels, device 1 one.
    let two = |tx: &[&str]| {
        let mut selector = layout_support::mock_x3xx_selector("mock", &["0:A:ubx:0", "1:A:ubx:0"], tx);
        selector.insert(Ident::parse("devices").unwrap(), Value::from(2));
        selector.insert(Ident::parse("tx_replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
        let binding = Binding { module: module_ref().into(), selector, profile: Some(ProfileRef { name: "x3xx".to_owned(), version: Version::new(0, 1, 0) }.into()), feed: None };
        MockRadio::from_binding(&binding).unwrap().instance().tree.capabilities[&key("radio.tx.repeat_max_samples")].clone()
    };
    let one = |value: i64| ezsdr_kernel::spec::CapabilityValue::One { value: Scalar::from(value) };
    assert_eq!(two(&["0:A:ubx:0", "0:B:ubx:0", "1:A:ubx:0"]), one(134_213_632));
    assert_eq!(two(&["0:A:ubx:0", "1:A:ubx:0"]), one(268_427_264));
    assert_eq!(none.instance().tree.capabilities[&key("radio.tx.repeat_max_samples")], ezsdr_kernel::spec::CapabilityValue::One { value: Scalar::from(i64::from(u32::MAX)) });
}

/// MR-3: a Replay radio declares the five terms and its share (one transmit channel on the device: 268 427 264 samples, alignment 2) in its capabilities and in the
/// envelope section's `replay` object; a host radio's envelope has none.
#[test]
fn mr_03_a_replay_radio_declares_its_terms_in_the_capabilities_and_the_envelope() {
    let radio = started(10, true, true).radio;
    let capabilities = &radio.mock.instance().tree.capabilities;
    let one = |value: i64| ezsdr_kernel::spec::CapabilityValue::One { value: Scalar::from(value) };
    for (name, value) in [
        ("radio.perf.tx_upload_bytes_per_s", 380_000_000),
        ("radio.perf.tx_upload_fixed_ns", 10_000_000),
        ("radio.perf.tx_prepare_ns", 2_000_000),
        ("radio.timing.tx_stop_held_samples", 74_752),
        ("radio.timing.tx_issue_lead_ns", 5_000_000),
        ("radio.tx.repeat_max_samples", 268_427_264),
        ("radio.tx.repeat_align_samples", 2),
    ] {
        assert_eq!(capabilities[&key(name)], one(value), "{name}");
    }
    // 1 GbE: the terms are the link's own (95 MB/s, 15 ms), the stop and issue terms are the same.
    let slow = started(1, true, true).radio;
    for (name, value) in [
        ("radio.perf.tx_upload_bytes_per_s", 95_000_000),
        ("radio.perf.tx_upload_fixed_ns", 15_000_000),
        ("radio.perf.tx_prepare_ns", 2_000_000),
        ("radio.timing.tx_stop_held_samples", 74_752),
        ("radio.timing.tx_issue_lead_ns", 5_000_000),
    ] {
        assert_eq!(slow.mock.instance().tree.capabilities[&key(name)], one(value), "1 GbE {name}");
    }
    assert_eq!(
        radio.section("envelope")["replay"],
        json!({ "tx": { "tx_upload_bytes_per_s": 380_000_000, "tx_upload_fixed_ns": 10_000_000, "tx_stop_held_samples": 74_752, "tx_issue_lead_ns": 5_000_000, "tx_prepare_ns": 2_000_000 } })
    );
    assert!(started(10, true, false).radio.section("envelope").get("replay").is_none());
}

// ---- Sitting 2: the Stop of a Replay stream (RM-16, RM-40), the start lead of a booking (RM-14), MR-32 ----

/// A silent-free waveform: `len` samples of constant magnitude, so a received non-zero sample is a radiated one.
fn tone(rig: &Rig, len: usize) -> InputRef {
    rig.world.waveform(&vec![(0.5, 0.0); len])
}

/// The number of received samples of channel 0 that are not zero: the samples the Mock radiated.
fn radiated(rig: &Rig) -> usize {
    rig.radio.received(0).iter().filter(|(_, re, im)| f64::from(*re).hypot(f64::from(*im)) > 0.0).count()
}

/// The radiated samples of channel 0, read once: how many, the first and the last sample index (`None` for none).
fn radiated_span(rig: &Rig) -> Option<(usize, i64, i64)> {
    let indices: Vec<i64> = rig.radio.received(0).iter().filter(|(_, re, im)| f64::from(*re).hypot(f64::from(*im)) > 0.0).map(|&(index, _, _)| index).collect();
    Some((indices.len(), *indices.first()?, *indices.last()?))
}

fn update_frequency(value: f64) -> Action {
    Action::UpdateParameter { target: tgt("mock"), key: key("radio.tx.c0.frequency_hz"), value: Value::num(value).unwrap(), class: UpdateClass::Cold, at: None }
}

fn refusals_of<'a>(events: &'a [Event], kind: &str) -> Vec<&'a Event> {
    refusals(events).into_iter().filter(|event| event.payload["kind"].as_str() == Some(kind)).collect()
}

/// RM-14, RM-40: a Replay booking's upload starts when it is received and prepared, so a repeat whose target is a lead after the booking is on time when that lead is at least the
/// preparation plus the upload plus the 5 ms issue lead (a repeat booked at the arm instant for a target `lead` later, as a Spec repeat at T0 is under a start lead). A 1 000-sample repeat on
/// 10 GbE needs `2 000 000 + 10 094 737 + 5 000 000 = 17 094 737` ns: a lead of 17 095 000 ns is on time and one of 17 094 000 is late by 737 ns; a lead of 0 is late by the whole
/// 17 094 737 ns, and its `DropAndFlag` policy drops it. The Spec-level case with a waveform whose upload exceeds an x3xx's 2 s start lead is KL-58.
#[test]
fn mr_17_s1_a_replay_repeat_booked_a_lead_ahead_is_on_time_by_that_lead_and_late_by_the_shortfall_otherwise() {
    for (lead_ns, late_by) in [(17_095_000i64, None), (17_094_000, Some(737i64)), (0, Some(17_094_737))] {
        let mut rig = started(10, true, true);
        // T0 is `lead_ns` after the booking: transmit sample `lead_ns / 1000` after the one at the booking.
        rig.repeat(0, 1_000, lead_ns / 1_000, LatePolicy::DropAndFlag);
        rig.step(T0);
        let events = rig.events();
        let errors = time_errors(&events);
        match late_by {
            None => assert!(errors.is_empty() && refusals(&events).is_empty(), "lead {lead_ns}: {events:?}"),
            Some(late_by) => {
                assert_eq!(errors.len(), 1, "lead {lead_ns}: {events:?}");
                assert_eq!((errors[0].payload["outcome"].as_str(), errors[0].payload["late_by_ns"].as_i64()), (Some("drop"), Some(late_by)), "lead {lead_ns}");
            }
        }
    }
    // The same with a policy that moves it: the start is the floor, not T0.
    let mut rig = started(10, true, true);
    rig.repeat(0, 1_000, 0, LatePolicy::SendAsapAndFlag);
    rig.step(T0);
    assert_eq!(time_errors(&rig.events()).len(), 1);
    assert_eq!(target_of(&mut rig, T0 + 100_000_000), 17_095);
}

/// RM-16, RM-40 (F5): a Stop inside the issue window (the repeat is issued 5 ms before its start) radiates from the repeat's start to the cut `s + W`, exclusive, with
/// no host `+5`: at 1 MS/s `W = 10 ms + 74 752 samples = 84 752 000` ns, so a Stop 3 ms before the start is bound from the start (2b-4c: `max(s, at) + W`) and leaves `W = 84 752` samples; the receiver hears
/// that many, and the record agrees.
#[test]
fn mr_25_f5_a_stop_in_the_issue_window_radiates_from_at_to_the_cut() {
    let mut rig = started(10, true, true);
    let wave = tone(&rig, 1_000);
    rig.radio.push(rig.book_with(0, wave, 100_000, true, LatePolicy::DropAndFlag));
    rig.step(T0);
    rig.events();
    rig.stop(0, T0 + 97_000_000);
    rig.step(T0 + 100_000_000 + 84_752_000 + 100_000_000);
    let records = rig.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].target.ticks_in(rig.domain(0)).unwrap() - rig.s0, 100_000);
    assert_eq!(records[0].samples, 84_752, "{records:?}");
    assert_eq!(records[0].end, BurstEnd::Stop);
    // The receiver counts samples from the Run's start and hears the loopback `delay` samples late: the first is the target and the last the sample before the cut,
    // each by the same delay.
    let (count, first, last) = radiated_span(&rig).expect("radiated");
    let delay = first - 100_000;
    assert!((0..100).contains(&delay), "delay {delay}");
    assert_eq!((count, last), (84_752, 100_000 + 84_752 - 1 + delay), "the sample at the cut is not radiated");
}

/// RM-16, RM-40 (N4, S7c): a held repeat is issued at its start less 5 ms; a Stop from that instant on radiates it, an earlier one cancels it with no radiation. The
/// edge is the issue lead alone: a Stop 20 samples before it cancels, one exactly at it and one 20 samples after radiate (the host's 32-sample held-repeat margin
/// does not apply). A repeat for 1 s cancelled by a Stop at 100 ms never radiates.
#[test]
fn mr_25_n4_the_issue_lead_decides_whether_a_stop_cancels() {
    let target = 100_000;
    // (the Stop's offset from the target in root ticks, radiates)
    for (offset, radiates) in [(-5_020_000i64, false), (-5_001_000, false), (-5_000_000, true), (-4_980_000, true), (-1_000_000, true)] {
        let mut rig = started(10, true, true);
        let wave = tone(&rig, 1_000);
        rig.radio.push(rig.book_with(0, wave, target, true, LatePolicy::DropAndFlag));
        rig.step(T0);
        rig.events();
        rig.stop(0, T0 + target * 1_000 + offset);
        rig.step(T0 + 400_000_000);
        let case = format!("Stop at the target {offset} ticks");
        assert_eq!(rig.records().len(), usize::from(radiates), "{case}");
        let radiated = radiated(&rig);
        assert_eq!(radiated > 0, radiates, "{case}: {radiated} samples radiated");
        assert!(refusals(&rig.events()).is_empty(), "{case}: a cancelled Stop refuses nothing");
    }
    // S7c: far from the issue edge.
    let mut rig = started(10, true, true);
    let wave = tone(&rig, 1_000);
    rig.radio.push(rig.book_with(0, wave, 1_000_000, true, LatePolicy::DropAndFlag));
    rig.step(T0);
    rig.stop(0, T0 + 100_000_000);
    rig.step(T0 + 1_300_000_000);
    assert!(rig.records().is_empty());
    assert_eq!(radiated(&rig), 0, "a repeat cancelled before it is issued never radiates");
}

/// RM-40 (S7a, S7b): a repeat for 1 s Stopped at 1 ms, during its preparation, is cancelled: nothing radiates through and past its target; the same waveform
/// booked at 2 ms pays its own preparation and upload (`2 ms + 2 ms + 15 094 737` ns, sample 19 095): a stale reservation of the cancelled upload or of its Stop would put it later.
#[test]
fn mr_25_s7a_a_stop_during_the_upload_cancels_and_a_rebooking_pays_its_own_upload() {
    let mut rig = started(10, true, true);
    let wave = tone(&rig, 1_000);
    rig.radio.push(rig.book_with(0, wave, 1_000_000, true, LatePolicy::DropAndFlag));
    rig.step(T0);
    rig.events();
    rig.stop(0, T0 + 1_000_000);
    let events = rig.events();
    assert!(refusals(&events).is_empty() && time_errors(&events).is_empty(), "the cancelled upload draws no refusal: {events:?}");
    assert_eq!(rig.radio.section("rejected").as_array().unwrap().len(), 1, "the cancellation is recorded as a rejected row");
    for (at, late) in [(19_094, true), (19_095, false)] {
        let wave = tone(&rig, 1_000);
        rig.radio.push(rig.book_with(0, wave, at, true, LatePolicy::DropAndFlag));
        rig.step(T0 + 2_000_000);
        let events = rig.events();
        assert_eq!(time_errors(&events).len(), usize::from(late), "at {at}: {events:?}");
        assert!(refusals(&events).is_empty(), "at {at}: {events:?}");
    }
    rig.step(T0 + 1_300_000_000);
    assert!(radiated(&rig) > 0, "the rebooked repeat radiates");
    let mut gone = started(10, true, true);
    let wave = tone(&gone, 1_000);
    gone.radio.push(gone.book_with(0, wave, 1_000_000, true, LatePolicy::DropAndFlag));
    gone.step(T0);
    gone.stop(0, T0 + 1_000_000);
    assert!(refusals(&gone.events()).is_empty());
    gone.step(T0 + 1_300_000_000);
    assert!(gone.records().is_empty());
    assert_eq!(radiated(&gone), 0, "the cancelled upload radiates nothing, at or after its target");
}

/// RM-21, RM-40: a Stop before issue leaves no region and no busy end. A repeat for 1.000 s is Stopped at 0.970 s, 25 ms before its issue: `UpdateParameter` of a
/// transmit value and a repeat at 0.990 s right after it are accepted (a region `[s, s + W)` of the cancelled booking, or a busy end, would refuse them), and
/// the repeat's floor, `0.970 s + 2 ms + 15 094 737 ns` (the preparation, upload and lead), has no Stop term, so 0.990 s is on time.
#[test]
fn mr_25_updateparameter_a_stop_before_issue_leaves_no_region_and_no_busy_end() {
    let mut rig = started(10, true, true);
    let wave = tone(&rig, 1_000);
    rig.radio.push(rig.book_with(0, wave, 1_000_000, true, LatePolicy::DropAndFlag));
    rig.step(T0);
    rig.events();
    rig.stop(0, T0 + 970_000_000);
    rig.events();
    rig.radio.push(update_frequency(2.4e9));
    let wave = tone(&rig, 1_000);
    rig.radio.push(rig.book_with(0, wave, 990_000, true, LatePolicy::DropAndFlag));
    rig.step(T0 + 970_000_000);
    let events = rig.events();
    assert!(refusals(&events).is_empty() && time_errors(&events).is_empty(), "{events:?}");
    assert_eq!(target_of(&mut rig, T0 + 1_100_000_000), 990_000);
}

/// RM-21, RM-40: after a Stop that radiated, a transmit value is refused until `s + W` and taken at it: one sample before the bound is refused, the bound accepted.
#[test]
fn mr_25_updateparameter_after_a_radiating_stop_waits_for_the_bound() {
    let mut rig = stopped();
    let bound = T0 + 20_000_000 + 84_752_000;
    rig.step(bound - 1_000);
    rig.events();
    rig.radio.push(update_frequency(2.4e9));
    rig.step(bound - 1_000);
    assert_eq!(refusals_of(&rig.events(), "update_parameter").len(), 1, "a value one sample before the bound is refused");
    rig.radio.push(update_frequency(2.5e9));
    rig.step(bound);
    assert!(refusals(&rig.events()).is_empty(), "the value at the bound is taken");
}

/// RM-21, RM-40: a transmit value is refused while a repeat is booked (before its start) and while it radiates (before a Stop), and taken once the Stop's bound has passed.
#[test]
fn mr_25_updateparameter_is_refused_while_a_repeat_is_booked_and_while_it_radiates() {
    let mut rig = started(10, true, true);
    let wave = tone(&rig, 1_000);
    rig.radio.push(rig.book_with(0, wave, 100_000, true, LatePolicy::DropAndFlag));
    rig.step(T0);
    rig.events();
    for (case, tick) in [("booked", T0 + 50_000_000), ("radiating", T0 + 150_000_000)] {
        rig.radio.push(update_frequency(2.4e9));
        rig.step(tick);
        let events = rig.events();
        assert_eq!(refusals_of(&events, "update_parameter").len(), 1, "{case}: {events:?}");
    }
    rig.stop(0, T0 + 160_000_000);
    rig.events();
    rig.radio.push(update_frequency(2.5e9));
    rig.step(T0 + 160_000_000 + 84_752_000);
    assert!(refusals(&rig.events()).is_empty(), "a value at the Stop's bound is taken");
}

/// A repeat booked at the Stop `at_ticks` root ticks after it (`period` ticks a sample): the number of `TIME_ERROR`s it draws.
fn probe(rig: &mut Rig, period: i64, at_ticks: i64) -> usize {
    let wave = tone(rig, 1_000);
    rig.radio.push(rig.book_with(0, wave, (40_000_000 + at_ticks) / period, true, LatePolicy::DropAndFlag));
    rig.step(T0 + 40_000_000);
    time_errors(&rig.events()).len()
}

/// RM-16, RM-40 (F2): the window follows the stream's rate, `W = 10 ms + 74 752 samples`: 84 752 000, 24 950 400, 17 475 200, 11 495 040 and 10 373 760 ns at 1, 5,
/// 10, 50 and 200 MS/s. A repeat at 30 ms, Stopped at 40 ms, radiates `(10 ms + W) / period` samples (the cut is exclusive and has no `+5`); a repeat booked at
/// the Stop with `at = s + W + 17 094 737 ns` (the preparation, upload and lead) is on time and one sample earlier is not (the host window, 10 ms, would accept both).
#[test]
fn mr_25_f2_the_replay_stop_window_follows_the_rate() {
    // (samples per microsecond, ticks a sample, W in ticks)
    for (mhz, period, window) in [(1i64, 1_000i64, 84_752_000i64), (5, 200, 24_950_400), (10, 100, 17_475_200), (50, 20, 11_495_040), (200, 5, 10_373_760)] {
        let rate = [("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(mhz as f64 * 1e6).unwrap()))];
        let s0 = T0 / period;
        // No channel: this test never reads the receive path, and the loopback of a 200 MS/s transmit over 340 ms costs minutes (KL-19; 3.8 s with the hold, 96 s with the kernel).
        let mut rig = rig_in(json!({ "sim.seed": 1 }), 10, true, true, &rate, &[], 1_000_000_000, T0, s0);
        let per_ms = mhz * 1_000;
        let wave = tone(&rig, 1_000);
        rig.radio.push(rig.book_with(0, wave, 30 * per_ms, true, LatePolicy::DropAndFlag));
        rig.step(T0);
        rig.step(T0 + 35_000_000);
        rig.events();
        rig.stop(0, T0 + 40_000_000);
        rig.events();
        // 17 094 737 ns (the preparation, upload and lead) after the bound, rounded up to the sample.
        let floor = window + 17_094_737;
        let floor_sample_ticks = (floor + period - 1) / period * period;
        assert_eq!(probe(&mut rig, period, floor_sample_ticks - period), 1, "{mhz} MS/s: one sample before the floor is late");
        assert_eq!(probe(&mut rig, period, floor_sample_ticks), 0, "{mhz} MS/s: the floor is on time");
        rig.step(T0 + 40_000_000 + floor_sample_ticks + 300_000_000);
        let samples = rig.records()[0].samples as i64;
        assert_eq!(samples, (10_000_000 + window) / period, "{mhz} MS/s: the payload is cut at s + W");
    }
}

/// RM-16, RM-40 (F2): each stream has its own window: on one Replay radio two repeating streams at 1 and 200 MS/s, in either order, are Stopped by one device Stop at
/// 40 ms and cut at `s + 84.752` ms (1 MS/s) and `s + 10.374` ms (200 MS/s): the 1 MS/s stream radiates `(10 ms + W) / 1 us = 94 752` samples and the other
/// `(10 ms + W) / 5 ns = 4 074 752`, whichever stream number each has. One window read for every stream (the first's) would give the 200 MS/s stream 94 752 x 200 samples.
#[test]
fn mr_25_f2_two_streams_each_get_their_own_window() {
    for (slow, fast) in [(0usize, 1usize), (1, 0)] {
        let mhz = |stream: usize| if stream == slow { 1.0 } else { 200.0 };
        let rates = [
            ("radio.tx.c1.stream", eq(Scalar::from(1))),
            ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(mhz(0) * 1e6).unwrap())),
            ("radio.tx.s1.sample_rate_hz", eq(Scalar::try_from(mhz(1) * 1e6).unwrap())),
        ];
        let mut rig = rig_at(10, false, true, &rates, &[], 1_000_000_000);
        for stream in [slow, fast] {
            // Samples counted from root 0: 1 000 / mhz ticks each, so T0 is sample `T0 / period` and 30 ms later `30 ms / period` more.
            let period = (1_000.0 / mhz(stream)) as i64;
            let wave = tone(&rig, 1_000);
            rig.radio.push(Action::TxBurst {
                target: tgt(&format!("mock/tx/s{stream}")),
                waveform: wave.into(),
                repeat: true,
                at: AbsoluteDeadline::new(TimePoint::new(rig.domain(stream), (T0 + 30_000_000) / period)),
                requested_at: None,
                late_policy: LatePolicy::DropAndFlag,
                metadata: BTreeMap::new(),
            });
        }
        rig.step(T0);
        rig.step(T0 + 35_000_000);
        rig.events();
        rig.radio.push(Action::Stop { target: None });
        rig.step(T0 + 40_000_000);
        rig.step(T0 + 40_000_000 + 300_000_000);
        let mut samples: Vec<u64> = rig.records().iter().map(|record| record.samples).collect();
        samples.sort_unstable();
        assert_eq!(samples, [94_752, 4_074_752], "stream {slow} is the 1 MS/s one");
    }
}

/// MR-32, RM-16 (F2): in channel mode the receiver hears the Replay repeat to the rate-scaled cut: at 5 MS/s a repeat at 30 ms Stopped at 40 ms radiates
/// `(10 ms + 24 950 400 ns) / 200 ns = 174 752` samples, and the sample at the cut is not radiated.
#[test]
fn mr_32_a_replay_repeat_radiates_through_the_rate_scaled_stop_window() {
    let rate = [("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(5e6).unwrap())), ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(5e6).unwrap()))];
    let mut rig = rig_from(10, true, true, &rate, &[], 1_000_000_000, T0, T0 / 200);
    let wave = tone(&rig, 1_000);
    rig.radio.push(rig.book_with(0, wave, 150_000, true, LatePolicy::DropAndFlag));
    rig.step(T0);
    rig.step(T0 + 35_000_000);
    rig.stop(0, T0 + 40_000_000);
    rig.step(T0 + 40_000_000 + 300_000_000);
    let (count, first, last) = radiated_span(&rig).expect("radiated");
    let delay = first - 150_000;
    assert!((0..100).contains(&delay), "delay {delay}");
    assert_eq!((count, last), (174_752, 40_000_000 / 200 + 124_752 - 1 + delay));
}

/// RM-21, RM-40, Neon M1: a Stop that comes while an earlier Stop's window is still radiating does not shorten it. After Stop #1 at `stop1` the stream radiates to
/// `busy_end`, the sample at or after `stop1 + W`; a second Stop at `stop2`, with or without an unissued repeat R2 booked for 500 ms in between for it to cancel,
/// leaves the stream busy: a transmit value at `stop2` and one just before `busy_end` are refused, and the one at `busy_end` is taken. A busy end reset to the
/// second Stop's instant would take the first.
fn second_stop_inside_the_window(with_r2: bool, stop1: i64, stop2: i64, busy_end: i64) {
    let mut rig = stopped_at(T0 + stop1);
    if with_r2 {
        let wave = tone(&rig, 1_000);
        rig.radio.push(rig.book_with(0, wave, 500_000, true, LatePolicy::DropAndFlag));
        rig.step(T0 + 25_000_000);
        let events = rig.events();
        assert!(refusals(&events).is_empty() && time_errors(&events).is_empty(), "{events:?}");
    }
    rig.stop(0, T0 + stop2);
    rig.events();
    for (tick, refused) in [(T0 + stop2, true), (T0 + busy_end - 1, true), (T0 + busy_end, false)] {
        rig.radio.push(update_frequency(2.4e9));
        rig.step(tick);
        let events = rig.events();
        assert_eq!(refusals_of(&events, "update_parameter").len(), usize::from(refused), "R2 {with_r2}, value at {}: {events:?}", tick - T0);
    }
}

#[test]
fn mr_25_a_second_stop_inside_the_window_keeps_the_busy_end() {
    second_stop_inside_the_window(false, 20_000_000, 30_000_000, 20_000_000 + 84_752_000);
}

#[test]
fn mr_25_a_second_stop_cancelling_an_unissued_repeat_inside_the_window_keeps_the_busy_end() {
    second_stop_inside_the_window(true, 20_000_000, 30_000_000, 20_000_000 + 84_752_000);
}

/// The same when `stop1 + W` is off the sample lattice (1 MS/s, 1 000 ticks a sample): Stop #1 at 20 000 500 ns radiates to the sample at or after `stop1 + W`
/// = 104 752 500, which is 104 753 000, and a second Stop at 104 752 700, between the two, still finds the stream busy.
#[test]
fn mr_25_a_second_stop_between_the_bound_and_the_cut_keeps_the_busy_end() {
    second_stop_inside_the_window(false, 20_000_500, 104_752_700, 104_753_000);
    second_stop_inside_the_window(true, 20_000_500, 104_752_700, 104_753_000);
}

/// A Replay (or host) rig with a `device_lost` at `at_ns` after T0, stepped to `until` over the loss (the step that applies it fails, KC-30).
fn lossy(replay: bool, at_ns: i64) -> Rig {
    let environment = json!({ "sim.seed": 1, "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] },
        "sim.faults": [{ "at_ns": at_ns, "fault": "device_lost", "target": "radio" }] });
    rig_in(environment, 10, true, replay, &[], &[], 1_000_000_000, T0, 2_000_000)
}

fn run_over_loss(rig: &mut Rig, until: i64) {
    while let Some(due) = rig.world.auth.next_due() {
        let tick = due.ticks_in(ROOT).unwrap();
        if tick > until {
            break;
        }
        rig.world.auth.advance_to(TimePoint::new(ROOT, tick)).unwrap();
        if let Err(error) = rig.radio.mock.step(TimePoint::new(ROOT, tick)) {
            assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost, "{}", error.message);
        }
    }
}

/// The records and `stats.tx_blocks` must agree after a loss: no record counts more blocks than samples, each block has a sample, and the stat is the records' sum.
fn assert_records_true(rig: &Rig, records: &[BurstRecord]) {
    for record in records {
        assert!(record.blocks <= record.samples && record.samples > 0, "a record with {} blocks for {} samples: {record:?}", record.blocks, record.samples);
    }
    let blocks: u64 = records.iter().map(|record| record.blocks).sum();
    assert_eq!(rig.radio.section("stats")["tx_blocks"].as_u64(), Some(blocks), "stats.tx_blocks is the records' blocks");
}

/// MR-20, MR-25, RM-40 (Sol S1): a loss inside a Replay Stop's window cuts the record as it cuts the signal. A repeat from 20 ms, Stopped at 30 ms (its planned cut
/// is 114.752 ms, 94 752 samples) and a `device_lost` at 50 ms: the signal stops at the loss, 30 000 samples after the repeat's start, and the finalized record says so,
/// not the planned 94 752, with its blocks (30 of 1 000 samples), `end` Stop and `stats.tx_blocks` to match.
#[test]
fn mr_20_a_loss_inside_the_stop_window_settles_the_record_to_the_loss() {
    let mut rig = lossy(true, 50_000_000);
    let wave = tone(&rig, 1_000);
    rig.radio.push(rig.book_with(0, wave, 20_000, true, LatePolicy::DropAndFlag));
    rig.step(T0);
    rig.step(T0 + 25_000_000);
    rig.stop(0, T0 + 30_000_000);
    run_over_loss(&mut rig, T0 + 300_000_000);
    let records = rig.records();
    assert_eq!(records.len(), 1, "{records:?}");
    let (count, ..) = radiated_span(&rig).expect("radiated");
    // The receiver stops at the loss too, so the last few samples of the loopback's delay are not heard.
    assert_eq!((records[0].samples, records[0].wraps, records[0].blocks, records[0].end), (30_000, 30, 30, BurstEnd::Stop), "{:?}", records[0]);
    assert!((29_900..=30_000).contains(&count), "the loopback hears the signal to the loss: {count}");
    assert_records_true(&rig, &records);
}

/// Sol S1, re-check A: a 100-sample repeat Stopped 1 ms before its start (inside the issue window, so it radiates to `19 ms + W`, 83 752 samples in 838 blocks at the Stop) and
/// a loss 50 samples after its start leaves 50 samples in one block, not 838.
#[test]
fn mr_20_a_loss_a_few_samples_into_a_short_repeat_leaves_one_block() {
    let mut rig = lossy(true, 20_050_000);
    let wave = tone(&rig, 100);
    rig.radio.push(rig.book_with(0, wave, 20_000, true, LatePolicy::DropAndFlag));
    rig.step(T0);
    rig.stop(0, T0 + 19_000_000);
    run_over_loss(&mut rig, T0 + 300_000_000);
    let records = rig.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!((records[0].samples, records[0].wraps, records[0].blocks, records[0].end), (50, 0, 1, BurstEnd::Stop), "{:?}", records[0]);
    assert_records_true(&rig, &records);
}

/// Sol S1, re-check B: a loss before the Stop's repeat has started leaves no record of it: a repeat from 20 ms, Stopped at 16 ms (it radiates from 20 ms) and a loss at 18 ms.
#[test]
fn mr_20_a_loss_before_the_stopped_repeat_starts_leaves_no_record() {
    let mut rig = lossy(true, 18_000_000);
    let wave = tone(&rig, 1_000);
    rig.radio.push(rig.book_with(0, wave, 20_000, true, LatePolicy::DropAndFlag));
    rig.step(T0);
    rig.stop(0, T0 + 16_000_000);
    run_over_loss(&mut rig, T0 + 300_000_000);
    let records = rig.records();
    assert!(records.is_empty(), "nothing radiated, so no record: {records:?}");
    assert_eq!(rig.radio.section("stats")["tx_blocks"].as_u64(), Some(0));
}

/// Sol S1, host path: a finite 18 000-sample burst from 20 ms, Stopped at 30 ms (the host's window lets it finish: `end` Eob, 18 000 samples) and a loss at 35 ms: the record is
/// cut at the loss, 15 000 samples, and ends by the loss (`Stop`, not `Eob`).
#[test]
fn mr_20_a_loss_after_a_host_stop_settles_the_finished_burst() {
    let mut rig = lossy(false, 35_000_000);
    let wave = tone(&rig, 18_000);
    rig.radio.push(rig.book_with(0, wave, 20_000, false, LatePolicy::DropAndFlag));
    rig.step(T0);
    rig.stop(0, T0 + 30_000_000);
    run_over_loss(&mut rig, T0 + 300_000_000);
    let records = rig.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!((records[0].samples, records[0].end), (15_000, BurstEnd::Stop), "{:?}", records[0]);
    assert_records_true(&rig, &records);
}

/// RM-21, RM-40, Sol S3: a second Stop inside a radiating Stop's window leaves the signal alone: a repeat from sample 17 100, Stopped at 20 ms and again at 30 ms, is heard to
/// the first Stop's cut, `20 ms + W`, as it would be with one Stop (`104 752 - 17 100 = 87 652` samples).
#[test]
fn mr_25_a_second_stop_inside_the_window_does_not_cut_the_signal() {
    for second in [false, true] {
        let mut rig = started(10, true, true);
        let wave = tone(&rig, 1_000);
        rig.radio.push(rig.book_with(0, wave, 17_100, true, LatePolicy::DropAndFlag));
        rig.step(T0);
        rig.step(T0 + 18_000_000);
        rig.stop(0, T0 + 20_000_000);
        if second {
            rig.stop(0, T0 + 30_000_000);
        }
        rig.step(T0 + 400_000_000);
        assert_eq!(radiated(&rig), 87_652, "second Stop {second}");
    }
}

/// MR-20, MR-42 (Sol S1, round 2): a loss between a Stop and a switch's boundary cancels the switch as it does with no Stop, though the Stop's cut was past the boundary.
/// A repeat from sample s = 2 000, a switch received at s + 2 000 (boundary s + 14 000), a Stop whose window edge is the boundary + 600 (`s + 4 600`), a `device_lost` at
/// `s + 7 000`: the new waveform never radiates, so its row ends `cancelled` and it has no record.
#[test]
fn mr_42_a_loss_between_a_stop_and_a_switch_boundary_cancels_the_switch() {
    let mut rig = lossy(false, 9_000_000);
    let (first, second) = (tone(&rig, 1_000), tone(&rig, 1_000));
    rig.radio.push(rig.book_with(0, first, 2_000, true, LatePolicy::DropAndFlag));
    rig.step(T0);
    rig.step(T0 + 4_000_000);
    let mut switch = rig.book_with(0, second, 4_000, true, LatePolicy::SendAsapAndFlag);
    if let Action::TxBurst { metadata, .. } = &mut switch {
        metadata.insert(key("radio.tx.start"), Value::Scalar(Scalar::from("switch")));
    }
    rig.radio.push(switch);
    rig.step(T0 + 4_000_000);
    rig.stop(0, T0 + 6_600_000);
    run_over_loss(&mut rig, T0 + 300_000_000);
    let rows = rig.radio.section("switches");
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["boundary"].as_i64(), Some(2_000_000 + 2_000 + 14_000), "{rows:?}");
    assert_eq!(rows[0]["outcome"], "cancelled", "the new waveform never radiated: {rows:?}");
    assert_eq!(rig.records().len(), 1, "the new waveform has no record: {:?}", rig.records());
    // RM-42: the Stop settled it `applied` and the loss re-settled it `cancelled`; the counters follow the row, one switch counted once.
    let stats = rig.radio.section("stats");
    let counted = |name: &str| stats[name].as_u64().unwrap_or(0);
    assert_eq!((counted("tx_switches_applied"), counted("tx_switches_cancelled"), counted("tx_switches_uncertain")), (0, 1, 0), "{stats}");
}

/// RM-42 (Astra m5): N = 1, so the second switch's row is left out. A first switch is applied at its boundary (row kept, `applied` 1); the second is received later, a Stop whose
/// cut is past its boundary applies it (`applied` 2), and a loss before the boundary cancels it: the counters follow, each switch counted once, at every point.
#[test]
fn mr_42_n1_an_omitted_switch_is_applied_at_a_stop_then_cancelled_by_a_loss() {
    let dt = 100_000_000;
    let environment = json!({ "sim.seed": 1, "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] },
        "sim.faults": [{ "at_ns": 9_000_000 + dt, "fault": "device_lost", "target": "radio" }] });
    let mut rig = rig_in(environment, 10, true, false, &[], &[("record_rows_per_kind", Value::Scalar(Scalar::from(1)))], 1_000_000_000, T0, 2_000_000);
    let (first, second, third) = (tone(&rig, 1_000), tone(&rig, 1_000), tone(&rig, 1_000));
    let switch_of = |rig: &Rig, wave: InputRef, at: i64| {
        let mut switch = rig.book_with(0, wave, at, true, LatePolicy::SendAsapAndFlag);
        if let Action::TxBurst { metadata, .. } = &mut switch {
            metadata.insert(key("radio.tx.start"), Value::Scalar(Scalar::from("switch")));
        }
        switch
    };
    let counted = |rig: &Rig| {
        let stats = rig.radio.section("stats");
        ["tx_switches_applied", "tx_switches_cancelled", "tx_switches_uncertain"].map(|name| stats[name].as_u64().unwrap_or(0))
    };
    assert_eq!(counted(&rig), [0, 0, 0], "every counter starts at 0");
    rig.radio.push(rig.book_with(0, first, 2_000, true, LatePolicy::DropAndFlag));
    rig.step(T0);
    rig.step(T0 + 4_000_000);
    rig.radio.push(switch_of(&rig, second, 4_000));
    rig.step(T0 + 4_000_000);
    rig.step(T0 + 50_000_000);
    assert_eq!(counted(&rig), [1, 0, 0], "the first switch applied at its boundary");
    rig.step(T0 + dt + 4_000_000);
    rig.radio.push(switch_of(&rig, third, 4_000 + dt / 1_000));
    rig.step(T0 + dt + 4_000_000);
    rig.stop(0, T0 + dt + 6_600_000);
    let rows = rig.radio.section("switches");
    assert_eq!(rows.as_array().unwrap().len(), 1, "the second switch's row is past N: {rows}");
    assert_eq!(counted(&rig), [2, 0, 0], "the Stop applied the omitted switch: {}", rig.radio.section("stats"));
    run_over_loss(&mut rig, T0 + 300_000_000);
    assert_eq!(rig.radio.section("record_bound")["omitted"]["switches"]["switch"], 1);
    assert_eq!(counted(&rig), [1, 1, 0], "the loss re-settled it cancelled, counted once: {}", rig.radio.section("stats"));
}

/// MR-20, MR-42 (Neon, round 3): a loss settles a switch through its own stream's record, never by a sample number another stream's record shares. s0 (2 MS/s) switches at
/// sample 4 032 000 (T0 + 16 ms) and radiates its new waveform; s1 (1 MS/s) has a burst booked at its own sample 4 032 000 (4.032 s), pre-emitted by a Stop at 4.025 s, and a
/// `device_lost` at 4.028 s leaves that burst unradiated. s0's switch stays `applied`.
#[test]
fn mr_42_a_loss_does_not_settle_another_stream_s_switch_that_shares_a_sample_number() {
    // No channel: the receive path is not read, and the loopback of a 2 MS/s transmit over a 4 s Run costs a minute (KL-19; 3.7 s with the hold, 66 s with the kernel).
    let environment = json!({ "sim.seed": 1,
        "sim.faults": [{ "at_ns": 2_028_000_000i64, "fault": "device_lost", "target": "radio" }] });
    let extra = [
        ("radio.tx.c1.stream", eq(Scalar::from(1))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
        ("radio.tx.s1.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
    ];
    let mut rig = rig_in(environment, 10, false, false, &extra, &[], 1_000_000_000, T0, 2_000_000);
    let (domain0, domain1) = (rig.domain(0), rig.domain(1));
    let burst = |stream: usize, wave: InputRef, domain: ClockDomainId, at: i64, repeat: bool, policy: LatePolicy, switch: bool| {
        let metadata = if switch { BTreeMap::from([(key("radio.tx.start"), Value::Scalar(Scalar::from("switch")))]) } else { BTreeMap::new() };
        Action::TxBurst {
            target: tgt(&format!("mock/tx/s{stream}")),
            waveform: wave.into(),
            repeat,
            at: AbsoluteDeadline::new(TimePoint::new(domain, at)),
            requested_at: None,
            late_policy: policy,
            metadata,
        }
    };
    let (first, second, other) = (tone(&rig, 1_000), tone(&rig, 1_000), tone(&rig, 1_000));
    rig.radio.push(burst(0, first, domain0, 4_004_000, true, LatePolicy::DropAndFlag, false));
    rig.step(T0);
    rig.step(T0 + 4_000_000);
    rig.radio.push(burst(0, second, domain0, 4_008_000, true, LatePolicy::SendAsapAndFlag, true));
    rig.radio.push(burst(1, other, domain1, 4_032_000, false, LatePolicy::DropAndFlag, false));
    rig.step(T0 + 4_000_000);
    rig.step(T0 + 20_000_000);
    rig.stop(1, T0 + 2_025_000_000);
    run_over_loss(&mut rig, T0 + 3_000_000_000);
    let switches = rig.radio.section("switches");
    let rows = switches.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["boundary"].as_i64(), Some(4_032_000), "{rows:?}");
    assert_eq!(rows[0]["outcome"], "applied", "s0 radiated its new waveform: {rows:?}");
    let records = rig.records();
    assert!(records.iter().all(|record| record.target.domain() != domain1), "s1's burst never radiated, so it has no record: {records:?}");
}

/// RM-14, RM-25, RM-40 (8c-2b-1 fix round, item 1): the transmit clock begins at the first lattice instant at or after the arm instant, and a booking is received after the arm,
/// so its receipt is at most one sample before the origin. Armed at root tick 500 on a 1 000-tick lattice the origin is 1 000; a repeat received at 600 is decided at its
/// receipt, which snaps to sample 0 (instant 1 000), so the floor is `1 000 + 17 094 737 = 17 095 737`, sample 17 095 of the clock (counted from the origin): on time there, late one sample earlier. (Whether the snap is
/// clamped at sample 0 changes nothing here: a receipt at or before `origin - 1 000`, which only a clamp could move, cannot follow the arm.)
#[test]
fn mr_17_a_repeat_received_in_the_sample_before_the_clock_s_origin_is_decided_at_its_receipt() {
    for (at, late) in [(17_094i64, true), (17_095, false)] {
        let environment = json!({ "sim.seed": 1, "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] } });
        let world = World::with_root(environment, 1_000_000_000);
        let selector = vec![("link_gbps", Value::List(vec![Scalar::from(10)])), ("tx_replay", Value::Scalar(Scalar::Bool(true))), ("tx", Value::List(vec![Scalar::from("0:A:ubx:0")]))];
        let constraints = vec![("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.gain_db", eq(Scalar::try_from(0.0).unwrap())), ("radio.rx.c0.gain_db", eq(Scalar::try_from(0.0).unwrap()))];
        let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, selector: &selector, ..Options::default() }).unwrap();
        step(&world, &mut [&mut radio], 500);
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, T0 + 500))).unwrap();
        let mut rig = Rig { world, radio, t0: T0, s0: 0 };
        rig.repeat(0, 1_000, at, LatePolicy::DropAndFlag);
        rig.step(600);
        let events = rig.events();
        assert_eq!(time_errors(&events).len(), usize::from(late), "at {at}: {events:?}");
        // an on-time repeat this early is refused for beginning before synchronisation, after the late decision; only the decision is under test
    }
}

/// #162 (Neon scenario 1): on 10 GbE, stream 0's booking A waits for a Stop bound (R0 at 20 ms Stopped at 30 ms: bound 114.752 ms), so A is ready at 116.752 ms; stream 1's B, booked at 31 ms, is queued behind A. A Stop at 115.5 ms
/// cancels A inside its preparation: the link is held to 116.752 ms (not `115.5 ms + 689 853`), B uploads to 126.846 737 ms, and C on stream 0 at 116 ms has the floor `126 846 737 + 15 094 737 = 141 941 474`, sample 141 942
/// (late by 474 at 141 941; without the hold the floor would be 141 379 327).
#[test]
fn mr_17_c6_a_cancel_inside_the_preparation_holds_the_link_to_its_end() {
    for (at, late) in [(141_941, true), (141_942, false)] {
        let mut rig = rig_at(10, false, true, &[("radio.tx.c1.stream", eq(Scalar::from(1)))], &[], 1_000_000_000);
        rig.repeat(0, 1_000, 20_000, LatePolicy::DropAndFlag);
        rig.step(T0);
        rig.stop(0, T0 + 30_000_000);
        rig.step(T0 + 31_000_000);
        rig.repeat(0, 1_000, 600_000, LatePolicy::DropAndFlag);
        rig.repeat(1, 1_000, 600_000, LatePolicy::DropAndFlag);
        rig.step(T0 + 31_000_000);
        rig.stop(0, T0 + 115_500_000);
        rig.step(T0 + 116_000_000);
        let events = rig.events();
        assert!(time_errors(&events).is_empty() && refusals(&events).is_empty(), "{events:?}");
        rig.repeat(0, 1_000, at, LatePolicy::DropAndFlag);
        rig.step(T0 + 116_000_000);
        let events = rig.events();
        let errors = time_errors(&events);
        assert_eq!(errors.len(), usize::from(late), "at {at}: {events:?}");
        if late {
            assert_eq!(errors[0].payload["late_by_ns"], 474, "{events:?}");
        }
    }
}

// ---------------------------------------------------------------- RX-2 2c: the receive Replay's codes are the host's (MR-35, MR-46)

fn recv_start(at: i64, samples: i64) -> Action {
    let params = BTreeMap::from([(key(ezsdr_radio::RX_SAMPLES), Value::from(samples))]);
    Action::Command {
        target: tgt("mock/rx/s0"),
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params,
        at: Some(AbsoluteDeadline::new(TimePoint::new(ROOT, at))),
    }
}

/// The blocks a radio published, by the sample clock they name in the order the clocks first appear, as `(sample index, re, im)` of channel 0.
fn by_segment(radio: &Radio) -> Vec<Vec<(i64, f32, f32)>> {
    type Samples = Vec<(i64, f32, f32)>;
    let mut segments: Vec<(ClockDomainId, Samples)> = Vec::new();
    while let Some((block, _)) = radio.link.receive() {
        let header = block.header().clone();
        let domain = header.first_sample_time.domain();
        let position = segments.iter().position(|(d, _)| *d == domain).unwrap_or_else(|| {
            segments.push((domain, Vec::new()));
            segments.len() - 1
        });
        let bytes = block.host_bytes().unwrap();
        let first = header.first_sample_time.ticks_in(domain).unwrap();
        for index in 0..header.len as usize {
            let (re, im) = ezsdr_hostmem::read_cf32(bytes, header.len as usize, 0, index);
            segments[position].1.push((first + index as i64, re, im));
        }
    }
    segments.into_iter().map(|(_, samples)| samples).collect()
}

/// A loopback of channel 0 with a ramp burst inside the recorded window, an rx chain of a recording stage and an adder, and its segment; returns the radio after
/// everything is delivered and the world.
fn code_run(replay: bool, tag: &str) -> (World, Radio) {
    let mut environment = json!({ "sim.seed": 3, "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] } });
    environment["sim.radios"] = json!({ "radio": { "rx": { "0": { "stages": [super::radios::recorder(tag), { "model": "test.add", "version": "test", "c": 0.25 }] } } } });
    let world = World::new(environment);
    let selector: Vec<(&str, Value)> = if replay { vec![("rx_replay", Value::Scalar(Scalar::Bool(true)))] } else { Vec::new() };
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(0)))];
    let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, selector: &selector, stages: super::radios::test_stages(), ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, T0))).unwrap();
    step(&world, &mut [&mut radio], T0);
    let waveform = world.waveform(&ramp(1_000));
    radio.push(burst(&radio, &world, waveform, T0 / 1_000 + 20_500, false));
    if !replay {
        radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    }
    step(&world, &mut [&mut radio], T0 + 1_000_000);
    radio.push(recv_start(T0 + 20_000_000, 4_000));
    step(&world, &mut [&mut radio], T0 + 2_000_000);
    run_to(&world, &mut [&mut radio], T0 + 900_000_000);
    (world, radio)
}

#[test]
fn mr_35_receive_replay_codes_match_the_host() {
    {
        let (tag_h, tag_r) = ("t34-host", "t34-replay");
        let (_, host) = code_run(false, tag_h);
        let (_, replay) = code_run(true, tag_r);
        let (h, r) = (by_segment(&host), by_segment(&replay));
        let (h, r) = (h.last().unwrap(), r.last().unwrap());
        assert_eq!(h.len(), 4_000);
        assert!(h.iter().any(|(_, re, _)| *re != 0.0), "the burst is heard");
        assert_eq!(r, h, "the same code at every sample index (the stage chain included)");
        assert_eq!(replay.section("stats")["rx_clipped"], host.section("stats")["rx_clipped"]);
        // The stage ran while recording: the same calls, over the same blocks, as the host's segment, and none more while reading out.
        let (th, tr) = (super::radios::trace(tag_h).processed, super::radios::trace(tag_r).processed);
        assert!(!tr.is_empty());
        assert_eq!(tr.iter().map(|(_, len)| len).sum::<usize>(), 4_000);
        assert!(th.iter().map(|(_, len)| len).sum::<usize>() >= 4_000);
    }
}

#[test]
fn mr_46_the_stage_calls_stop_at_the_cut() {
    // The recording calls the stage; the readout does not (MR-46).
    let tag = "t34-calls";
    let (world, mut radio) = {
        let mut environment = json!({ "sim.seed": 3, "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] } });
        environment["sim.radios"] = json!({ "radio": { "rx": { "0": { "stages": [super::radios::recorder(tag)] } } } });
        let world = World::new(environment);
        let selector = [("rx_replay", Value::Scalar(Scalar::Bool(true)))];
        let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(0)))];
        let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, selector: &selector, stages: super::radios::test_stages(), ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, T0))).unwrap();
        (world, radio)
    };
    step(&world, &mut [&mut radio], T0);
    radio.push(recv_start(T0 + 20_000_000, 4_000));
    step(&world, &mut [&mut radio], T0 + 2_000_000);
    run_to(&world, &mut [&mut radio], T0 + 24_100_000);
    let at_cut = super::radios::trace(tag).processed.len();
    assert!(at_cut > 0);
    assert!(by_segment(&radio).iter().all(|s| s.is_empty()), "nothing is delivered before the readout is due");
    run_to(&world, &mut [&mut radio], T0 + 900_000_000);
    assert_eq!(super::radios::trace(tag).processed.len(), at_cut, "the readout calls no stage");
}

#[test]
fn mr_46_a_stage_failure_while_recording_stops_the_readout_too() {
    for orderly in [true, false] {
        let tag = if orderly { "t34b-o" } else { "t34b-a" };
        let mut environment = json!({ "sim.seed": 3, "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] } });
        environment["sim.radios"] = json!({ "radio": { "rx": { "1": { "stages": [{ "model": "test.bad", "version": "test", "log": tag, "at": 0, "what": "nan", "call": 1, "memory": 0 }] } } } });
        let world = World::new(environment);
        let selector = [("rx_replay", Value::Scalar(Scalar::Bool(true)))];
        let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(1)))];
        let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, selector: &selector, stages: super::radios::test_stages(), rx1: true, ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, T0))).unwrap();
        step(&world, &mut [&mut radio], T0);
        // Stream 0 records 100 000 samples from T0 + 20 ms and reads out from 2 w_r after its cut (w_r = 2 032 samples + 3 ms); its first 2 000-sample block (8 000 bytes) is out C_r + 8 000 / U_r later.
        let terms = radio.section("envelope")["replay"]["rx"].clone();
        let (u_r, c_r) = (terms["rx_readout_bytes_per_s"].as_i64().unwrap(), terms["rx_readout_fixed_ns"].as_i64().unwrap());
        let first_block = T0 + 20_000_000 + 100_000_000 + 2 * (2_032_000 + 3_000_000) + c_r + (8_000 * 1_000_000_000 + u_r - 1) / u_r;
        radio.push(recv_start(T0 + 20_000_000, 100_000));
        step(&world, &mut [&mut radio], T0 + 2_000_000);
        // Stream 1 records from just after stream 0's first block, while stream 0's readout is being published.
        let mut b = recv_start(first_block + 2_000_000, 4_000);
        if let Action::Command { target, .. } = &mut b {
            *target = tgt("mock/rx/s1");
        }
        radio.push(b);
        step(&world, &mut [&mut radio], T0 + 3_000_000);
        let (mut delivered_before, mut failed_at) = (0, None);
        while let Some(due) = world.auth.next_due() {
            let tick = due.ticks_in(ROOT).unwrap();
            if tick > T0 + 400_000_000 {
                break;
            }
            match try_step(&world, &mut radio, tick) {
                Ok(_) => delivered_before = radio.link.queue.lock().unwrap().len(),
                Err(error) => {
                    assert!(error.message.starts_with("MR-44"), "{}", error.message);
                    failed_at = Some(tick);
                    break;
                }
            }
        }
        let failed_at = failed_at.expect("the stage fails in stream 1's first block");
        let domain = radio.link.queue.lock().unwrap().front().expect("stream 0 published").header().first_sample_time.domain();
        assert!(delivered_before > 0, "stream 0's readout had begun");
        assert!(failed_at >= first_block && failed_at < first_block + 5_000_000, "{failed_at}");
        let _ = try_step(&world, &mut radio, failed_at + 10_000_000);
        run_to(&world, &mut [&mut radio], T0 + 900_000_000);
        assert_eq!(radio.link.queue.lock().unwrap().len(), delivered_before, "no block is published after the failure");
        let result = radio.mock.stop(if orderly { ezsdr_kernel::module_api::StopMode::Orderly } else { ezsdr_kernel::module_api::StopMode::Abort });
        assert!(result.is_ok(), "MR-44: the failure was returned once, by the step");
        let unread: Vec<_> = radio.drain_events().into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::RX_UNREAD).collect();
        assert_eq!(unread.len(), usize::from(orderly), "orderly reports the unread, abort none");
        if let Some(event) = unread.first() {
            // Stream 0 recorded 100 000 samples and published `delivered_before` 2 000-sample blocks before the failure stopped the readout: P is the first sample no block carried.
            let p = 2_000 * delivered_before as i64;
            assert_eq!(event.payload["lost"].as_u64(), Some(100_000 - p as u64), "the samples not published");
            assert_eq!(event.time, TimePoint::new(domain, p), "at sample P in the segment's clock");
        }
    }
}

/// MR-35, MR-46: a stateful stage begins at each segment's first sample (one instance kept) and an RF front end is read while recording, and neither runs again during the readout.
#[test]
fn mr_46_a_stage_begins_per_segment_and_the_front_end_is_read_while_recording() {
    let (tag, fe_tag) = ("t34-begins", "t34-fe");
    let mut environment = json!({ "sim.seed": 3, "sim.channel": { "couplings": [super::front_end::coupling("radio", 0, "radio", 0)] } });
    environment["sim.radios"] = json!({ "radio": { "frontend": super::front_end::fe(fe_tag, json!({})), "rx": { "0": { "stages": [super::radios::recorder(tag)] } } } });
    let world = World::new(environment);
    let selector = [("rx_replay", Value::Scalar(Scalar::Bool(true)))];
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(0)))];
    let mut stages = super::front_end::fe_stages();
    stages.extend(super::radios::test_stages());
    let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, selector: &selector, stages, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, T0))).unwrap();
    step(&world, &mut [&mut radio], T0);
    radio.push(recv_start(T0 + 20_000_000, 4_000));
    step(&world, &mut [&mut radio], T0 + 2_000_000);
    radio.push(recv_start(T0 + 20_000_000, 4_000));
    step(&world, &mut [&mut radio], T0 + 3_000_000);
    // The two segments: A at 20 ms (cut 24 ms), B after A's readout and sweep. Run to just after B's cut.
    run_to(&world, &mut [&mut radio], T0 + 150_000_000);
    let begins = super::radios::trace(tag).begins;
    assert_eq!(begins.len(), 2, "one begin for each segment: {begins:?}");
    assert!(begins.iter().all(|begin| begin.why == ezsdr_sim::stage::Why::Start && begin.instance == begins[0].instance), "{begins:?}");
    let ratio = Rational::new(1_000, 1).unwrap();
    let origins: Vec<i64> = radio.section("segments").as_array().unwrap().iter().filter(|row| row["direction"] == "rx").map(|row| row["origin"]["ticks"].as_i64().unwrap()).collect();
    assert_eq!(origins.len(), 2);
    for (begin, origin) in begins.iter().zip(&origins) {
        assert_eq!(begin.at, ezsdr_sim::channel::RootInstant::of_sample(*origin, ratio, 0), "a begin's `at` is its segment row's origin");
    }
    let (processed, receives) = (super::radios::trace(tag).processed.len(), super::front_end::calls(fe_tag).receive.values().sum::<u64>());
    assert!(processed > 0 && receives > 0, "the front end was read while recording");
    run_to(&world, &mut [&mut radio], T0 + 900_000_000);
    assert_eq!((super::radios::trace(tag).processed.len(), super::front_end::calls(fe_tag).receive.values().sum::<u64>()), (processed, receives), "the readouts call neither");
    assert_eq!(by_segment(&radio).iter().map(Vec::len).collect::<Vec<_>>(), [4_000, 4_000]);
}

/// A loopback radio (rx stream 0, tx stream 0) whose rx chain is `stages`, `extra` added to the environment; host path or receive Replay.
fn chain_radio(replay: bool, d: u64, stages: Vec<serde_json::Value>, extra: serde_json::Value) -> (World, Radio) {
    let mut environment = json!({ "sim.seed": 3, "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] } });
    environment["sim.radios"] = json!({ "radio": { "rx": { "0": { "stages": stages } } } });
    for (name, value) in extra.as_object().unwrap() {
        environment[name] = value.clone();
    }
    let world = World::new(environment);
    let selector: Vec<(&str, Value)> = if replay { vec![("rx_replay", Value::Scalar(Scalar::Bool(true)))] } else { Vec::new() };
    let mut constraints = vec![("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(0)))];
    if d != 200 {
        constraints.push(("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(200_000_000.0 / d as f64).unwrap())));
    }
    let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, selector: &selector, stages: super::radios::test_stages(), ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, T0))).unwrap();
    step(&world, &mut [&mut radio], T0);
    (world, radio)
}

/// MR-46: after an overrun stops the record at `k_f` no code is computed any more: the stage is called for `[0, k_f)` only (the segment waits for its cut).
#[test]
fn mr_46_an_overrun_stops_the_code_at_k_f() {
    let origin_ns = {
        let (world, mut radio) = chain_radio(true, 200, vec![], json!({}));
        radio.push(recv_start(T0 + 20_000_000, 4_000));
        step(&world, &mut [&mut radio], T0 + 2_000_000);
        run_to(&world, &mut [&mut radio], T0 + 900_000_000);
        let segments = radio.section("segments");
        let row = segments.as_array().unwrap().iter().find(|row| row["direction"] == "rx").expect("the rx segment");
        row["origin"]["ticks"].as_i64().unwrap() - T0
    };
    for k_f in [1_000, 2_500] {
        let tag = format!("t40-{k_f}");
        let faults = json!({ "sim.faults": [{ "at_ns": origin_ns + k_f * 1_000, "fault": "rx_overflow", "target": "radio" }] });
        let (world, mut radio) = chain_radio(true, 200, vec![super::radios::recorder(&tag)], faults);
        radio.push(recv_start(T0 + 20_000_000, 4_000));
        step(&world, &mut [&mut radio], T0 + 2_000_000);
        run_to(&world, &mut [&mut radio], T0 + 900_000_000);
        assert_eq!(radio.section("faults").as_array().unwrap().len(), 1, "the overrun fired");
        let processed: usize = super::radios::trace(&tag).processed.iter().map(|(_, len)| len).sum();
        assert_eq!(processed as i64, k_f, "the stage saw the samples before the overrun and no more");
    }
}

/// MR-35, MR-46: a stage with memory over two segments gives the receive Replay path and the host path the same bits, and begins once per segment, at the segment's origin. The stage's state is
/// carried across the segments (`rx_code` keeps it), so B, which hears silence, shows A's tail: at D = 200 (`test.memory1`, a 24-sample head) the carry falls inside the zeroed head and only the bits
/// are compared; at the odd D = 125 (`test.memory5`, a 2-sample head) B's third to fifth samples are A's last inputs. B's origin differs between the paths (the host's is its `start_rx` instant, the
/// Replay's follows A's readout), so B is compared without its sample index.
#[test]
fn mr_35_a_stateful_stage_over_two_segments_is_the_hosts() {
    for (d, model) in [(200u64, "test.memory1"), (125, "test.memory5")] {
        let p = 5 * d as i64; // root ticks a sample
        let (at_a, at_b) = (T0 + 20_000_000, T0 + 36_000_000 + 4_000 * p);
        // A segment's origin is its booked instant (no lattice: the sample clock counts from there).
        let lattice = |at: i64| at;
        let end_a = lattice(at_a) + 4_000 * p;
        let run = |replay: bool, tag: &str| {
            let (world, mut radio) = chain_radio(replay, d, vec![super::radios::recorder(tag), json!({ "model": model, "version": "test" })], json!({}));
            let waveform = world.waveform(&ramp(4_000));
            // Three ms before A's cut, so it covers A's last samples and B hears silence.
            radio.push(burst(&radio, &world, waveform, (end_a - 3_000_000) / 1_000, false));
            let start = |at: i64| {
                let params = if replay { BTreeMap::from([(key(ezsdr_radio::RX_SAMPLES), Value::from(4_000))]) } else { BTreeMap::new() };
                Action::Command {
                    target: tgt("mock/rx/s0"),
                    ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
                    verb: Ident::parse("start_rx").unwrap(),
                    params,
                    at: Some(AbsoluteDeadline::new(TimePoint::new(ROOT, at))),
                }
            };
            let stop = || Action::Stop { target: Some(tgt("mock/rx/s0")) };
            if replay {
                radio.push(start(at_a));
                radio.push(start(at_b));
                step(&world, &mut [&mut radio], T0 + 2_000_000);
            } else {
                // The host path has no sample count: its segments are bracketed by Stops at the instants the Replay segments' 4 000 samples end (B's origin differs, B hears silence).
                radio.push(stop());
                step(&world, &mut [&mut radio], T0 + 1_000_000);
                radio.push(start(at_a));
                step(&world, &mut [&mut radio], T0 + 2_000_000);
                run_to(&world, &mut [&mut radio], end_a - 1);
                radio.push(stop());
                step(&world, &mut [&mut radio], end_a);
                radio.push(start(at_b));
                step(&world, &mut [&mut radio], at_b - 10_000_000);
                run_to(&world, &mut [&mut radio], lattice(at_b) + 4_000 * p - 1);
                radio.push(stop());
                step(&world, &mut [&mut radio], lattice(at_b) + 4_000 * p);
            }
            run_to(&world, &mut [&mut radio], T0 + 2_000_000_000);
            let origins: Vec<i64> = radio.section("segments").as_array().unwrap().iter().filter(|row| row["direction"] == "rx").map(|row| row["origin"]["ticks"].as_i64().unwrap()).collect();
            (by_segment(&radio), super::radios::trace(tag).begins, origins)
        };
        let (replay, replay_begins, replay_origins) = run(true, &format!("t34-m-replay-{d}"));
        assert_eq!(replay.len(), 2, "D {d}");
        assert_eq!(replay_begins.len(), 2, "one begin for each segment: {replay_begins:?}");
        assert!(replay_begins.iter().all(|begin| begin.instance == replay_begins[0].instance));
        let ratio = Rational::new(p as u64, 1).unwrap();
        for (begin, origin) in replay_begins.iter().zip(&replay_origins) {
            assert_eq!(begin.at, ezsdr_sim::channel::RootInstant::of_sample(*origin, ratio, 0), "a begin's `at` is its segment row's origin");
        }
        assert_eq!(replay_origins[0], at_a);
        assert!(replay[0].last().is_some_and(|(_, re, _)| *re != 0.0), "the burst covers A's end");
        let (host, host_begins, host_origins) = run(false, &format!("t34-m-host-{d}"));
        // The host stream also runs from the Run's start to the first Stop; its two booked segments are the last two.
        let host = host[host.len() - 2..].to_vec();
        assert_eq!(host_begins.len(), 3, "the host: one begin for the Run's own segment and one for each booked");
        for (begin, origin) in host_begins[1..].iter().zip(&host_origins[1..]) {
            assert_eq!(begin.at, ezsdr_sim::channel::RootInstant::of_sample(*origin, ratio, 0), "the host's begin `at` is its segment row's origin");
        }
        assert_eq!(replay[0], host[0], "D {d}: segment A is the same code at every sample index");
        let bits = |segments: &Vec<Vec<(i64, f32, f32)>>| segments[1].iter().map(|(_, re, im)| (re.to_bits(), im.to_bits())).collect::<Vec<_>>();
        assert_eq!(bits(&replay), bits(&host), "D {d}: B, the stage's state kept, bit for bit");
        if d == 125 {
            assert!(replay[1][2..5].iter().all(|(_, re, _)| *re != 0.0), "B's third to fifth samples carry A's last inputs past the 2-sample head: {:?}", &replay[1][..6]);
        }
    }
}
