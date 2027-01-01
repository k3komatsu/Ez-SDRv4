//! RX-2 2c: the receive Replay on the MockRadio (RM-40, MR-46). The model's numbers are computed here: `U_r` and `C_r` from the radio's envelope, the rest (spp 2 032, the delivery allowance 3 ms,
//! the start lead 10 ms, 1 MS/s on a 1 GHz root) as literals; the Mock's own arithmetic is not read.
use super::*;
use ezsdr_kernel::module_api::StopMode;
use ezsdr_radio::payloads::{RxOverflowCause, RxUnreadPayload};

#[path = "rx_replay/against_model.rs"]
mod against_model;

const L: i64 = 10_000_000;
const W: i64 = 2_032_000 + 3_000_000;

/// `C_r + ceil(bytes / U_r)` in ns, with the terms the radio declares in its envelope (read once from a radio of this kind, never written here).
fn rd(bytes: i64) -> i64 {
    static TERMS: std::sync::OnceLock<(i64, i64)> = std::sync::OnceLock::new();
    let (u, c) = *TERMS.get_or_init(|| {
        let h = rig(1, &[], None);
        let envelope = &h.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.envelope").unwrap()]["replay"]["rx"];
        (envelope["rx_readout_bytes_per_s"].as_i64().unwrap(), envelope["rx_readout_fixed_ns"].as_i64().unwrap())
    });
    c + (bytes * 1_000_000_000 + u - 1) / u
}

fn replay_layout<'a>(rx: &'a Value, selector: &'a [(&'a str, Value)], constraints: &'a [(&'a str, Constraint)], env: &'a [(&'a str, serde_json::Value)], ports: &'a [&'a str]) -> Layout<'a> {
    Layout { profile: "x3xx", id: "mock", rx: rx.clone(), tx: elements(&["0:A:ubx:0"]), selector, constraints, env, ports }
}

fn on() -> Value {
    Value::Scalar(Scalar::Bool(true))
}

/// One receive Replay radio with `streams` receive streams (s0 on port rx0, s1 on rx1), started at `T0`.
fn rig(streams: usize, extra: &[(&str, serde_json::Value)], link: Option<(BackPressure, usize)>) -> Harness {
    rig_with(streams, if streams == 1 { &["rx0"] } else { &["rx0", "rx1"] }, false, extra, link)
}

/// As [`rig`], with the ports that have a link, and (for one stream) both channels c0 and c1 in it.
fn rig_with(streams: usize, ports: &[&str], two_channels: bool, extra: &[(&str, serde_json::Value)], link: Option<(BackPressure, usize)>) -> Harness {
    rig_on(streams, ports, two_channels, extra, link, None, None)
}

/// As [`rig_with`], on a `link_gbps` GbE link when one is named (the layout's own default is 1 GbE), every stream at `rate` when one is (the default is 1 MS/s).
fn rig_on(streams: usize, ports: &[&str], two_channels: bool, extra: &[(&str, serde_json::Value)], link: Option<(BackPressure, usize)>, link_gbps: Option<i64>, rate: Option<f64>) -> Harness {
    let rx = if streams == 1 && !two_channels { elements(&["0:A:ubx:0"]) } else { elements(&["0:A:ubx:0", "0:B:ubx:0"]) };
    let gbps = link_gbps.map(|gbps| ("link_gbps", Value::List(vec![Scalar::from(gbps)])));
    let selector: Vec<(&str, Value)> = [("rx_replay", on()), ("rx_test_pattern", Value::from("ramp".to_owned()))].into_iter().chain(gbps).collect();
    let constraints = [("radio.rx.c1.stream", eq(Scalar::from(if two_channels { 0 } else { 1 })))];
    let rates = rate.iter().flat_map(|hz| ["radio.rx.s0.sample_rate_hz", "radio.rx.s1.sample_rate_hz"][..streams].iter().map(|name| (*name, eq(Scalar::try_from(*hz).unwrap()))));
    let constraints: Vec<(&str, Constraint)> = constraints.into_iter().filter(|_| streams > 1 || two_channels).chain(rates).collect();
    let layout = replay_layout(&rx, &selector, &constraints, extra, ports);
    PRIMARY_LINK.with(|cell| cell.set(link.unwrap_or((BackPressure::DropOldest, 1_000))));
    let mut h = built(layout);
    PRIMARY_LINK.with(|cell| cell.set((BackPressure::DropOldest, 64)));
    h.arm_start(T0).unwrap();
    h.step(T0).unwrap();
    h
}

fn start_n(target: &str, n: i64) -> Action {
    let mut params = BTreeMap::new();
    params.insert(key(ezsdr_radio::RX_SAMPLES), Value::from(n));
    Action::Command { target: tgt(target), ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params, at: None }
}

/// One step of the run: its root tick, its result, what it delivered (port, block) and the events it raised.
struct Log {
    tick: i64,
    result: Result<(), String>,
    /// The kind of the error the step returned.
    kind: Option<ezsdr_kernel::module_api::ModuleErrorKind>,
    blocks: Vec<(String, BlockRef)>,
    events: Vec<Event>,
}

fn step_log(h: &mut Harness, tick: i64) -> Log {
    let stepped = h.step(tick);
    let kind = stepped.as_ref().err().map(|error| error.kind);
    let result = stepped.map_err(|error| error.message);
    let mut blocks = Vec::new();
    for port in h.links.keys().cloned().collect::<Vec<_>>() {
        blocks.extend(h.blocks(&port).into_iter().map(|block| (port.clone(), block)));
    }
    Log { tick, result, kind, blocks, events: h.events() }
}

/// As [`run_due`] but without taking the blocks off the links (a `Block` link fills).
fn run_keep(h: &mut Harness, until: i64) {
    while let Some(due) = h.auth.next_due() {
        let tick = due.ticks_in(ROOT).unwrap();
        if tick > until {
            break;
        }
        h.step(tick).unwrap();
    }
    h.step(until).unwrap();
}

/// MA-30's loop: steps only at the due wakeups up to `until`, then once at `until`; every step recorded.
fn run_due(h: &mut Harness, until: i64) -> Vec<Log> {
    let mut logs = Vec::new();
    while let Some(due) = h.auth.next_due() {
        let tick = due.ticks_in(ROOT).unwrap();
        if tick > until || logs.last().is_some_and(|last: &Log| last.tick == tick) {
            break;
        }
        logs.push(step_log(h, tick));
        if logs.last().is_some_and(|log| log.result.is_err()) {
            return logs;
        }
    }
    if logs.last().is_none_or(|last| last.tick < until) {
        logs.push(step_log(h, until));
    }
    logs
}

/// `(step tick, first sample, len, lost)` of every block a port received.
fn pubs(logs: &[Log], port: &str) -> Vec<(i64, i64, u32, Option<u64>)> {
    logs.iter()
        .flat_map(|log| {
            log.blocks
                .iter()
                .filter(|(p, _)| p == port)
                .map(move |(_, b)| (log.tick, b.header().first_sample_time.ticks_in(b.header().first_sample_time.domain()).unwrap(), b.header().len, b.header().lost))
        })
        .collect()
}

fn events_of<'a>(logs: &'a [Log], kind: &str) -> Vec<(i64, &'a Event)> {
    logs.iter().flat_map(|log| log.events.iter().filter(move |event| event.kind.as_str() == kind).map(move |event| (log.tick, event))).collect()
}

/// The ramp's codes (MR-13): channel 0's `re` of sample `first + i` is `D(first + i as an i16)`.
fn assert_ramp(logs: &[Log], port: &str) {
    assert_ramp_n(logs, port, 1);
}

fn assert_ramp_n(logs: &[Log], port: &str, channels: usize) {
    for (_, block) in logs.iter().flat_map(|log| log.blocks.iter()).filter(|(p, _)| p == port) {
        let first = block.header().first_sample_time.ticks_in(block.header().first_sample_time.domain()).unwrap();
        for (channel, i) in (0..channels).flat_map(|channel| (0..block.header().len as usize).map(move |i| (channel, i))) {
            let (re, im) = block_sample(block, channel, i);
            let expected = ((first + i as i64) as u16 as i16) as f32 * SCALE;
            assert_eq!((re.to_bits(), im.to_bits()), (expected.to_bits(), ((512 * channel as i32) as i16 as f32 * SCALE).to_bits()), "sample {} of {port}, channel {channel}", first + i as i64);
        }
    }
}

fn rows(h: &Harness, stream: i64) -> Vec<serde_json::Value> {
    h.section("segments").into_iter().filter(|row| row["direction"] == "rx" && row["stream"] == stream).collect()
}

fn stat(h: &Harness, name: &str) -> serde_json::Value {
    h.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.stats").unwrap()][name].clone()
}

fn origin_of(row: &serde_json::Value) -> i64 {
    row["origin"]["ticks"].as_i64().unwrap()
}

fn ended_of(row: &serde_json::Value) -> i64 {
    row["ended_at"]["ticks"].as_i64().unwrap()
}

/// The first lattice instant (1 MS/s on the 1 GHz root, from `T0`) at or after `t`.
fn lat(t: i64) -> i64 {
    T0 + (t - T0 + 999) / 1_000 * 1_000
}

/// The fault Action at `k` samples after the first segment's origin (the first `start_rx` is at `B0`).
const B0: i64 = T0 + 1_000_000;
fn fault_at(kind: &str, k: i64) -> serde_json::Value {
    serde_json::json!({ "at_ns": B0 + L + k * 1_000 - T0, "fault": kind, "target": "radio" })
}
fn faults_env(list: Vec<serde_json::Value>) -> Vec<(&'static str, serde_json::Value)> {
    vec![("sim.faults", serde_json::Value::Array(list))]
}

fn fault_rows(h: &Harness) -> Vec<(serde_json::Value, serde_json::Value)> {
    h.section("faults").iter().map(|row| (row["applied"].clone(), row["lost"].clone())).collect()
}

/// The `(time, payload)` of a kind's events.
fn tails(logs: &[Log], kind: &str) -> Vec<(TimePoint, serde_json::Value)> {
    events_of(logs, kind).into_iter().map(|(_, event)| (event.time, event.payload.clone())).collect()
}

/// `(time, cause, lost)` of the `RX_OVERFLOW` events and `(time, lost)` of the `RX_UNREAD` events.
fn overflows_of(logs: &[Log]) -> Vec<(TimePoint, RxOverflowCause, u64)> {
    events_of(logs, ezsdr_radio::kinds::RX_OVERFLOW).into_iter().map(|(_, e)| (e.time, RxOverflowPayload::from_payload(&e.payload).unwrap())).map(|(t, p)| (t, p.cause, p.lost)).collect()
}
fn unreads_of(logs: &[Log]) -> Vec<(TimePoint, u64)> {
    events_of(logs, ezsdr_radio::kinds::RX_UNREAD).into_iter().map(|(_, e)| (e.time, serde_json::from_value::<RxUnreadPayload>(e.payload.clone()).unwrap().lost)).collect()
}

/// Books a `start_rx` of `n` samples on `target` and steps once at `at`.
fn book(h: &mut Harness, target: &str, n: i64, at: i64) {
    h.push(start_n(target, n));
    h.step(at).unwrap();
}

#[test]
fn mr_46_one_segment_is_recorded_then_read_out() {
    let mut h = rig(1, &[], None);
    h.push(start_n("mock/rx/s0", 5_000));
    h.step(T0 + 1_000_000).unwrap();
    let logs = run_due(&mut h, T0 + 400_000_000);
    let o = T0 + 1_000_000 + L;
    let c = o + 5_000_000;
    let e = c + 2 * W;
    let ends = [2_000, 4_000, 5_000];
    let got = pubs(&logs, "rx0");
    assert_eq!(got.iter().map(|b| (b.1, b.2)).collect::<Vec<_>>(), [(0, 2000), (2000, 2000), (4000, 1000)]);
    assert_eq!(got.iter().map(|b| b.0).collect::<Vec<_>>(), ends.iter().map(|end| e + rd(end * 4)).collect::<Vec<_>>());
    assert_ramp(&logs, "rx0");
    let clocks = h.clocks_of("mock/rx/s0");
    assert_eq!(clocks.len(), 1);
    assert_eq!((clocks[0].origin.ticks_in(ROOT).unwrap(), clocks[0].ended_at.map(|end| end.ticks_in(ROOT).unwrap())), (o, Some(c)));
    let r = rows(&h, 0);
    assert_eq!((r.len(), r[0]["ended_at"]["ticks"].as_i64()), (1, Some(c)));
    assert_eq!((stat(&h, "rx_record_samples"), stat(&h, "rx_samples"), stat(&h, "rx_blocks")), (serde_json::json!(5_000), serde_json::json!(5_000), serde_json::json!(3)));
    assert!(events_of(&logs, ezsdr_radio::kinds::RX_OVERFLOW).is_empty() && events_of(&logs, ezsdr_radio::kinds::RX_UNREAD).is_empty());
}

#[test]
fn mr_46_a_receive_replay_stream_starts_off() {
    let mut h = rig(1, &[], None);
    h.push(stop("mock/rx/s0"));
    let logs = run_due(&mut h, T0 + 1_000_000_000);
    assert!(logs.iter().all(|log| log.blocks.is_empty() && log.result.is_ok()));
    assert!(rows(&h, 0).is_empty() && h.clocks_of("mock/rx/s0").is_empty());
    h.mock.stop(StopMode::Orderly).unwrap();
    assert_eq!(stat(&h, "rx_stops_applied"), serde_json::json!(0));
    assert!(h.rejected().is_empty());
}

#[test]
fn mr_46_an_empty_readout_completes() {
    for kf in [0, 1, 2] {
        let mut h = rig(1, &faults_env(vec![fault_at("rx_overflow", kf)]), None);
        book(&mut h, "mock/rx/s0", 1_000, B0);
        let (o, c) = (B0 + L, B0 + L + 1_000_000);
        let end = c + 2 * W + rd(0);
        let logs = run_due(&mut h, end);
        assert!(pubs(&logs, "rx0").is_empty() && h.clocks_of("mock/rx/s0").is_empty(), "kf {kf}");
        let overflow = tails(&logs, ezsdr_radio::kinds::RX_OVERFLOW);
        assert_eq!(overflow.len(), 1, "kf {kf}");
        assert_eq!(overflow[0].0, TimePoint::new(ROOT, o));
        let payload = RxOverflowPayload::from_payload(&events_of(&logs, ezsdr_radio::kinds::RX_OVERFLOW)[0].1.payload).unwrap();
        assert_eq!((payload.lost, payload.cause), (1_000, RxOverflowCause::Overrun));
        assert_eq!(events_of(&logs, ezsdr_radio::kinds::RX_OVERFLOW)[0].0, end, "kf {kf}: the empty readout ends at cut + 2 w_r + C_r");
        assert_eq!(fault_rows(&h), [(serde_json::json!(true), serde_json::json!(1_000))]);
        book(&mut h, "mock/rx/s0", 1_000, end + 1);
        let _ = run_due(&mut h, end + 100_000_000);
        assert_eq!(origin_of(&rows(&h, 0)[1]), lat(end + W + L), "kf {kf}: the next segment's ready stands on the empty readout's end");
    }
}

#[test]
fn mr_46_start_rx_refusals_on_a_receive_replay_radio() {
    let mut h = rig(1, &[], None);
    let cases: [(BTreeMap<Key, Value>, &str); 3] = [
        (BTreeMap::new(), "MR-29: RM-12: start_rx on a receive Replay radio needs radio.rx.samples, the samples to record"),
        (BTreeMap::from([(key(ezsdr_radio::RX_SAMPLES), Value::from(1_001))]), "MR-29: RM-12: start_rx radio.rx.samples 1001 is not a multiple of 2 (radio.rx.record_align_samples)"),
        (
            BTreeMap::from([(key(ezsdr_radio::RX_SAMPLES), Value::from(268_427_266))]),
            "MR-29: RM-12: start_rx radio.rx.samples 268427266 is more than the 268427264 samples the device memory holds per channel of this stream (radio.rx.record_max_samples)",
        ),
    ];
    for (params, reason) in cases {
        let before = (h.auth.next_due(), rows(&h, 0).len());
        h.push(Action::Command { target: tgt("mock/rx/s0"), ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params, at: None });
        let log = step_log(&mut h, T0 + 1_000_000);
        let refused: Vec<_> = log.events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).collect();
        assert_eq!(refused.len(), 1, "{reason}");
        assert_eq!(refused[0].payload["reason"], reason);
        assert_eq!((h.auth.next_due(), rows(&h, 0).len()), before, "a refusal books nothing");
    }
}

/// Parity with what the radio declares (RX-2 2d): the limits the Mock enforces on `samples` are the envelope's, and its capabilities are the envelope's values, at one stream and at two (the
/// share per port halves).
#[test]
fn mr_46_the_limits_the_mock_enforces_are_the_envelopes() {
    for streams in [1usize, 2] {
        let probe = |samples: i64| -> usize {
            let mut h = rig(streams, &[], None);
            h.push(start_n("mock/rx/s0", samples));
            let log = step_log(&mut h, T0 + 1_000_000);
            log.events.iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).count()
        };
        let h = rig(streams, &[], None);
        let envelope = h.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.envelope").unwrap()]["replay"]["rx"].clone();
        let (max, align) = (envelope["record_max_samples"].as_i64().unwrap(), envelope["record_align_samples"].as_i64().unwrap());
        for (name, value) in [("radio.rx.record_max_samples", max), ("radio.rx.record_align_samples", align)] {
            let capability = &h.mock.instance().tree.capabilities[&key(name)];
            assert_eq!(*capability, ezsdr_kernel::spec::CapabilityValue::One { value: Scalar::from(value) }, "{name}: the capability is the envelope's value");
        }
        assert_eq!(max, if streams == 1 { 268_427_264 } else { 134_213_632 }, "the share of a port, halved by the second port");
        for (samples, refused) in [(max, 0), (max - align, 0), (align, 0), (max + align, 1), (max + 1, 1), (align + 1, 1), (1, 1), (0, 1)] {
            assert_eq!(probe(samples), refused, "{streams} stream(s), samples {samples}: the envelope allows 1..={max} in steps of {align}");
        }
    }
}

#[test]
fn mr_46_the_next_ready_survives_the_prune() {
    for late in [1, W - 1] {
        let mut h = rig(1, &[], None);
        book(&mut h, "mock/rx/s0", 1_000, B0);
        let end = B0 + L + 1_000_000 + 2 * W + rd(4_000);
        let _ = run_due(&mut h, end);
        book(&mut h, "mock/rx/s0", 1_000, end + late);
        let _ = run_due(&mut h, end + 200_000_000);
        assert_eq!(origin_of(&rows(&h, 0)[1]), lat(end + W + L), "late {late}");
    }
}

#[test]
fn mr_46_three_bookings_on_one_stream_queue_in_order() {
    let mut h = rig(1, &[], None);
    book(&mut h, "mock/rx/s0", 1_000, B0);
    book(&mut h, "mock/rx/s0", 1_000, B0 + 100_000);
    book(&mut h, "mock/rx/s0", 1_000, B0 + 200_000);
    let logs = run_due(&mut h, T0 + 900_000_000);
    let r = rows(&h, 0);
    assert_eq!(r.len(), 3);
    let a_end = B0 + L + 1_000_000 + 2 * W + rd(4_000);
    let o_b = lat(a_end + W + L);
    assert_eq!(origin_of(&r[1]), o_b);
    let b_end = o_b + 1_000_000 + 2 * W + rd(4_000);
    assert_eq!(origin_of(&r[2]), lat(b_end + W + L));
    assert_eq!(pubs(&logs, "rx0").len(), 3);
    assert_eq!(pubs(&logs, "rx0").iter().map(|b| b.0).collect::<Vec<_>>(), [a_end, b_end, lat(b_end + W + L) + 1_000_000 + 2 * W + rd(4_000)]);
}

#[test]
fn mr_46_a_start_inside_a_segment_waits_for_its_readout() {
    let mut h = rig(1, &[], None);
    book(&mut h, "mock/rx/s0", 5_000, B0);
    book(&mut h, "mock/rx/s0", 1_000, B0 + 2_000_000);
    let logs = run_due(&mut h, T0 + 900_000_000);
    let a_end = B0 + L + 5_000_000 + 2 * W + rd(20_000);
    assert_eq!(origin_of(&rows(&h, 0)[1]), lat(a_end + W + L));
    assert_ramp(&logs, "rx0");
    let got = pubs(&logs, "rx0");
    assert_eq!(got.iter().filter(|b| b.1 == 0).count(), 2, "B's first block is sample 0 of its own clock");
}

#[test]
fn mr_46_a_start_behind_a_cut_at_sample_zero_waits_for_the_sweep() {
    let mut h = rig(1, &[], None);
    book(&mut h, "mock/rx/s0", 5_000, B0);
    h.push(stop("mock/rx/s0"));
    h.step(B0 + 3_000_000).unwrap();
    book(&mut h, "mock/rx/s0", 1_000, B0 + 4_000_000);
    let _ = run_due(&mut h, T0 + 400_000_000);
    let r = rows(&h, 0);
    assert_eq!(r.len(), 1, "the first booking was cut at sample 0: no row: {r:?}");
    // The next segment starts one Replay packet, 3 ms and L after the cut of the one before (its origin, sample 0): the device's port is swept that long (RM-40), not the host's 2 000-sample call.
    assert_eq!(origin_of(&r[0]), lat(lat(B0 + L) + W + L));
}

#[test]
fn mr_46_a_start_behind_the_shortest_record_waits_for_its_readout() {
    // Behind a record that ran the sweep comes after the readout, as it always did: of 2 samples, at 1 MS/s and at the lowest rate (`p` root ticks a sample).
    for (rate, p) in [(None, 1_000), (Some(200e6 / 2_040.0), 10_200)] {
        let (w, up) = (2_032 * p + 3_000_000, |t: i64| (t + p - 1) / p * p);
        let mut h = rig_on(1, &["rx0"], false, &[], None, None, rate);
        book(&mut h, "mock/rx/s0", 2, B0);
        book(&mut h, "mock/rx/s0", 1_000, B0 + 1_000_000);
        let _ = run_due(&mut h, T0 + 900_000_000);
        let read = up(B0 + L) + 2 * p + 2 * w + rd(8);
        assert_eq!(rows(&h, 0).iter().map(origin_of).collect::<Vec<_>>(), [up(B0 + L), up(read + w + L)], "{p} ticks a sample");
    }
}

#[test]
fn mr_46_an_untimed_first_start_is_not_short() {
    let mut h = rig(1, &[], None);
    book(&mut h, "mock/rx/s0", 1_000, B0);
    let logs = run_due(&mut h, T0 + 100_000_000);
    assert!(events_of(&logs, ezsdr_radio::kinds::START_LEAD_SHORT).is_empty() && events_of(&logs, ezsdr_radio::kinds::LATE_COMMAND).is_empty());
    assert_eq!(origin_of(&rows(&h, 0)[0]), lat(B0 + L));
}

#[test]
fn mr_46_the_first_segment_uses_the_declared_clock() {
    let mut h = rig(1, &[], None);
    let declared = h.clocks.declared_sample_clocks().into_iter().find(|handle| handle.stream() == Some(&rid("mock/rx/s0"))).unwrap().id();
    book(&mut h, "mock/rx/s0", 1_000, B0);
    book(&mut h, "mock/rx/s0", 1_000, B0 + 100_000);
    let logs = run_due(&mut h, T0 + 400_000_000);
    let domains: Vec<_> = logs.iter().flat_map(|log| log.blocks.iter().map(|(_, b)| b.header().first_sample_time.domain())).collect();
    let records = h.clocks_of("mock/rx/s0");
    assert_eq!((domains.len(), records.len()), (2, 2));
    assert_eq!(domains[0], declared, "the first segment takes the clock `prepare` declared (KC-16)");
    assert_ne!(domains[0], domains[1]);
    assert_eq!(domains, records.iter().map(|record| record.domain).collect::<Vec<_>>());
}

#[test]
fn mr_46_stats_keys_only_on_a_receive_replay_radio() {
    let keys = |h: &Harness| h.mock.instance().sections[&Namespace::parse("ezsdr.radio.mock.stats").unwrap()].as_object().unwrap().keys().cloned().collect::<BTreeSet<_>>();
    let replay = rig(1, &[], None);
    let rx = elements(&["0:A:ubx:0"]);
    let host = built(Layout { profile: "x3xx", id: "mock", rx, tx: elements(&["0:A:ubx:0"]), selector: &[], constraints: &[], env: &[], ports: &["rx0"] });
    let (replay_keys, host_keys) = (keys(&replay), keys(&host));
    assert_eq!(host_keys.len(), 14, "{host_keys:?}");
    assert_eq!(replay_keys.difference(&host_keys).cloned().collect::<Vec<_>>(), ["rx_readout_retries", "rx_record_samples", "rx_unread_samples"]);
    assert!(host_keys.is_subset(&replay_keys));
    assert!(["rx_readout_retries", "rx_unread_samples", "rx_record_samples"].iter().all(|name| stat(&replay, name) == serde_json::json!(0)));
}

/// Which block tick of a one-channel segment of `n` samples at origin `o` the model gives (blocks of 2 000 samples): `E + readout(bytes through the block)`.
fn block_ticks(o: i64, n: i64, ch: i64) -> Vec<i64> {
    let e = o + n * 1_000 + 2 * W;
    let mut ends: Vec<i64> = (1..=n / 2_000).map(|j| j * 2_000).collect();
    if n % 2_000 != 0 {
        ends.push(n);
    }
    ends.into_iter().map(|end| e + rd(end * 4 * ch)).collect()
}

#[test]
fn mr_46_a_stop_moves_the_readout_but_not_the_booked_ready() {
    let mut h = rig(1, &[], None);
    let o_a = B0 + L;
    book(&mut h, "mock/rx/s0", 5_000, B0);
    book(&mut h, "mock/rx/s0", 1_000, B0 + 2_000_000);
    let _ = run_due(&mut h, o_a + 2_500_000);
    h.push(stop("mock/rx/s0"));
    h.step(o_a + 2_500_500).unwrap();
    let logs = run_due(&mut h, T0 + 900_000_000);
    let c_at = o_a + 2_501_000;
    let r = rows(&h, 0);
    assert_eq!(ended_of(&r[0]), c_at);
    let start = c_at + 2 * W;
    assert_eq!(pubs(&logs, "rx0").iter().map(|b| b.0).take(2).collect::<Vec<_>>(), [start + rd(8_000), start + rd(2_501 * 4)], "A's readout starts at the actual cut");
    let a_end_booked = o_a + 5_000_000 + 2 * W + rd(20_000);
    assert_eq!(origin_of(&r[1]), lat(a_end_booked + W + L), "B's ready was fixed when it was booked");
    assert!(start + rd(2_501 * 4) + W <= origin_of(&r[1]) - L);
}

#[test]
fn mr_46_a_stop_delivers_to_the_cut() {
    for (two, c) in [(false, 3_500), (false, 3_501), (false, 9_999), (true, 3_501)] {
        let mut h = rig_with(1, &["rx0"], two, &[], None);
        let ch = if two { 2 } else { 1 };
        let o = B0 + L;
        book(&mut h, "mock/rx/s0", 10_000, B0);
        let mut logs = run_due(&mut h, o + c * 1_000 - 600);
        h.push(stop("mock/rx/s0"));
        logs.extend(run_due(&mut h, o + c * 1_000 - 500));
        logs.extend(run_due(&mut h, T0 + 900_000_000));
        let r = rows(&h, 0);
        assert_eq!(ended_of(&r[0]), o + c * 1_000, "c {c} two {two}");
        let got = pubs(&logs, "rx0");
        assert_eq!(got.iter().map(|b| i64::from(b.2)).sum::<i64>(), c, "c {c} two {two}");
        assert_eq!(got.last().unwrap().0, o + c * 1_000 + 2 * W + rd(c * 4 * ch), "the readout's bytes are 4 per sample and channel");
        assert_ramp_n(&logs, "rx0", ch as usize);
        assert!(overflows_of(&logs).is_empty() && unreads_of(&logs).is_empty());
        assert_eq!(stat(&h, "rx_record_samples"), serde_json::json!(c));
    }
    // D = 2 040 (10 200 root ticks a sample, `w_r` 23.7264 ms, origin on the sample lattice): a Stop 600 ns before sample 3 501's instant cuts there too.
    let (p, c) = (10_200_i64, 3_501_i64);
    let rx = elements(&["0:A:ubx:0"]);
    let selector = [("rx_replay", on()), ("rx_test_pattern", Value::from("ramp".to_owned()))];
    let constraints = [("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(200_000_000.0 / 2_040.0).unwrap()))];
    let mut h = built(replay_layout(&rx, &selector, &constraints, &[], &["rx0"]));
    h.arm_start(T0).unwrap();
    h.step(T0).unwrap();
    book(&mut h, "mock/rx/s0", 10_000, B0);
    let o = (B0 + L + p - 1) / p * p;
    let mut logs = run_due(&mut h, o + c * p - 600);
    h.push(stop("mock/rx/s0"));
    logs.extend(run_due(&mut h, o + c * p - 500));
    logs.extend(run_due(&mut h, T0 + 900_000_000));
    assert_eq!(ended_of(&rows(&h, 0)[0]), o + c * p);
    let got = pubs(&logs, "rx0");
    assert_eq!(got.iter().map(|b| i64::from(b.2)).sum::<i64>(), c);
    assert_eq!(got.last().unwrap().0, o + c * p + 2 * (2_032 * p + 3_000_000) + rd(c * 4), "the readout starts 2 w_r after the cut");
    assert_ramp_n(&logs, "rx0", 1);
    assert_eq!(stat(&h, "rx_record_samples"), serde_json::json!(c));
}

#[test]
fn mr_46_readouts_are_one_at_a_time_in_booking_order() {
    for (first, second) in [(0usize, 1usize), (1, 0)] {
        let mut h = rig(2, &[], None);
        let (o, port) = (B0 + L, |k: usize| format!("rx{k}"));
        h.push(start_n(&format!("mock/rx/s{first}"), 3_000));
        h.push(start_n(&format!("mock/rx/s{second}"), 1_000));
        h.step(B0).unwrap();
        let x_end = o + 3_000_000 + 2 * W + rd(12_000) + rd(4_000);
        let logs = run_due(&mut h, x_end);
        let a_start = o + 3_000_000 + 2 * W;
        let a = block_ticks(o, 3_000, 1);
        assert_eq!(pubs(&logs, &port(first)).iter().map(|b| b.0).collect::<Vec<_>>(), a);
        let a_end = a[1];
        assert_eq!(a_end, a_start + rd(12_000));
        assert_eq!(pubs(&logs, &port(second)).iter().map(|b| b.0).collect::<Vec<_>>(), [a_end + rd(4_000)], "X starts where A ends (equal), though X was ready earlier");
        book(&mut h, &format!("mock/rx/s{second}"), 1_000, x_end + 1);
        let _ = run_due(&mut h, x_end + 300_000_000);
        assert_eq!(origin_of(&rows(&h, second as i64)[1]), lat(x_end + W + L));
    }
}

#[test]
fn mr_46_an_unlinked_stream_does_not_block_the_queue() {
    let run = |with_unlinked: bool| {
        let mut h = rig_with(2, &["rx0"], false, &[], None);
        if with_unlinked {
            h.push(start_n("mock/rx/s1", 100_000));
        }
        h.push(start_n("mock/rx/s0", 1_000));
        h.step(B0).unwrap();
        let logs = run_due(&mut h, T0 + 900_000_000);
        (pubs(&logs, "rx0"), rows(&h, 1).len(), h.section("segments").len())
    };
    let (control, _, _) = run(false);
    let (with, s1_rows, _) = run(true);
    assert_eq!(with, control, "the unlinked stream's booking is not in the queue");
    assert_eq!(s1_rows, 0, "an unlinked stream has no row");
}

/// Ends the Run in `mode` and returns what the end published (one log: its events and blocks, at the harness's now).
fn end_run(h: &mut Harness, mode: StopMode) -> Log {
    let result = h.mock.stop(mode).map_err(|error| error.message);
    let mut blocks = Vec::new();
    for port in h.links.keys().cloned().collect::<Vec<_>>() {
        blocks.extend(h.blocks(&port).into_iter().map(|block| (port.clone(), block)));
    }
    Log { tick: 0, result, kind: None, blocks, events: h.events() }
}

fn advance_auth(h: &Harness, tick: i64) {
    h.auth.advance_to(TimePoint::new(ROOT, tick)).unwrap();
}

#[test]
fn mr_46_abort_while_recording_leaves_nothing() {
    let mut h = rig(1, &[], None);
    book(&mut h, "mock/rx/s0", 5_000, B0);
    let logs = run_due(&mut h, B0 + L + 2_000_000);
    let end = end_run(&mut h, StopMode::Abort);
    assert!(logs.iter().chain([&end]).all(|log| log.blocks.is_empty() && log.events.is_empty()));
    assert!(rows(&h, 0).is_empty() && h.clocks_of("mock/rx/s0").is_empty());
    assert_eq!(stat(&h, "rx_record_samples"), serde_json::json!(0));
}

#[test]
fn mr_46_abort_while_reading_keeps_what_was_published() {
    let mut h = rig(1, &[], None);
    book(&mut h, "mock/rx/s0", 5_000, B0);
    let o = B0 + L;
    let t = block_ticks(o, 5_000, 1);
    let logs = run_due(&mut h, t[0]);
    assert_eq!(pubs(&logs, "rx0").len(), 1);
    let end = end_run(&mut h, StopMode::Abort);
    assert!(end.blocks.is_empty() && end.events.is_empty(), "the stop publishes nothing and reports no tail");
    let clocks = h.clocks_of("mock/rx/s0");
    assert_eq!(clocks[0].ended_at.map(|e| e.ticks_in(ROOT).unwrap()), Some(o + 5_000_000));
    assert_eq!(ended_of(&rows(&h, 0)[0]), o + 5_000_000);
}

#[test]
fn mr_46_an_overrun_stops_the_record() {
    let b_of = |kf: i64| 2 * ((kf + 1) / 2 - 1);
    for kf in [3, 501, 998, 999, 1_000] {
        let mut h = rig(1, &faults_env(vec![fault_at("rx_overflow", kf)]), None);
        book(&mut h, "mock/rx/s0", 1_000, B0);
        let o = B0 + L;
        let logs = run_due(&mut h, o + 1_000_000 + 2 * W + rd(4_000) + 1);
        let b = if kf == 1_000 { 1_000 } else { b_of(kf) };
        let got = pubs(&logs, "rx0");
        assert_eq!(got.iter().map(|x| i64::from(x.2)).sum::<i64>(), b, "kf {kf}");
        assert_eq!(got.iter().map(|x| x.1).next().unwrap_or(0), 0);
        if b > 0 {
            assert_eq!(got.last().unwrap().0, o + 1_000_000 + 2 * W + rd(b * 4), "kf {kf}");
        }
        assert_ramp(&logs, "rx0");
        if kf == 1_000 {
            assert!(overflows_of(&logs).is_empty(), "the fault at the limit hits nothing");
            assert_eq!(fault_rows(&h), [(serde_json::json!(false), serde_json::json!(0))]);
            continue;
        }
        let domain = h.clocks_of("mock/rx/s0")[0].domain;
        assert_eq!(overflows_of(&logs), [(TimePoint::new(domain, b), RxOverflowCause::Overrun, (1_000 - b) as u64)], "kf {kf}");
        assert_eq!(fault_rows(&h), [(serde_json::json!(true), serde_json::json!(1_000 - b))], "kf {kf}");
        assert_eq!(h.clocks_of("mock/rx/s0").len(), 1, "no restart after the overrun");
    }
}

#[test]
fn mr_46_a_sequence_error_does_not_apply() {
    let run = |env: Vec<(&'static str, serde_json::Value)>| {
        let mut h = rig(1, &env, None);
        book(&mut h, "mock/rx/s0", 5_000, B0);
        let logs = run_due(&mut h, T0 + 400_000_000);
        (pubs(&logs, "rx0"), overflows_of(&logs), unreads_of(&logs), fault_rows(&h))
    };
    let plain = run(Vec::new());
    let hit = run(faults_env(vec![fault_at("rx_sequence_error", 1_000)]));
    assert_eq!((&hit.0, &hit.1, &hit.2), (&plain.0, &plain.1, &plain.2));
    assert_eq!(hit.3, [(serde_json::json!(false), serde_json::json!(0))]);
}

#[test]
fn mr_46_device_lost_while_recording_and_while_reading() {
    let o = B0 + L;
    let t = block_ticks(o, 5_000, 1);
    for (at, blocks) in [(o + 2_000_000, 0usize), (o + 2_500_000, 0), (t[0] + 1, 1)] {
        let mut h = rig(1, &faults_env(vec![serde_json::json!({ "at_ns": at - T0, "fault": "device_lost", "target": "radio" })]), None);
        book(&mut h, "mock/rx/s0", 5_000, B0);
        let logs = run_due(&mut h, t[2] + 1);
        assert!(logs.last().unwrap().result.is_err(), "the step reports the loss");
        assert_eq!(pubs(&logs, "rx0").len(), blocks, "at {at}");
        let end = end_run(&mut h, StopMode::Abort);
        assert!(overflows_of(&logs).is_empty() && unreads_of(&logs).is_empty() && end.events.iter().all(|e| e.kind.as_str() != ezsdr_radio::kinds::RX_UNREAD));
        if blocks == 0 {
            assert_eq!(rows(&h, 0).first().map(ended_of), Some(at), "the row ends at the loss");
            assert_eq!(stat(&h, "rx_record_samples"), serde_json::json!((at - o) / 1_000), "what was recorded does not depend on the block length (MR-20)");
        }
    }
}

#[test]
fn mr_46_a_stop_after_an_overrun() {
    let faults = vec![fault_at("rx_overflow", 79), fault_at("rx_overflow", 200), fault_at("rx_sequence_error", 300)];
    let mut h = rig_with(1, &["rx0"], true, &faults_env(faults), None);
    let o = B0 + L;
    book(&mut h, "mock/rx/s0", 1_000, B0);
    let mut logs = run_due(&mut h, o + 400_000);
    h.push(stop("mock/rx/s0"));
    logs.extend(run_due(&mut h, o + 500_500));
    logs.extend(run_due(&mut h, T0 + 400_000_000));
    let domain = h.clocks_of("mock/rx/s0")[0].domain;
    assert_eq!(pubs(&logs, "rx0").iter().map(|b| i64::from(b.2)).sum::<i64>(), 78);
    assert_ramp_n(&logs, "rx0", 2);
    assert_eq!(fault_rows(&h), [(true.into(), 922.into()), (false.into(), 0.into()), (false.into(), 0.into())]);
    assert_eq!(overflows_of(&logs), [(TimePoint::new(domain, 78), RxOverflowCause::Overrun, 423)]);
}

#[test]
fn mr_46_a_fault_goes_to_the_lowest_stream_still_recording() {
    let faults = vec![fault_at("rx_overflow", 500), fault_at("rx_overflow", 1_000), fault_at("rx_overflow", 1_500)];
    let mut h = rig(2, &faults_env(faults), None);
    h.push(start_n("mock/rx/s0", 3_000));
    h.push(start_n("mock/rx/s1", 3_000));
    h.step(B0).unwrap();
    let logs = run_due(&mut h, T0 + 400_000_000);
    let sum = |port: &str| pubs(&logs, port).iter().map(|b| i64::from(b.2)).sum::<i64>();
    assert_eq!((sum("rx0"), sum("rx1")), (498, 998));
    assert_eq!(fault_rows(&h), [(true.into(), 2_502.into()), (true.into(), 2_002.into()), (false.into(), 0.into())]);
    let mut lost: Vec<_> = overflows_of(&logs).into_iter().map(|(t, _, lost)| (t.ticks_in(t.domain()).unwrap(), lost)).collect();
    lost.sort_unstable();
    assert_eq!(lost, [(498, 2_502), (998, 2_002)]);
}

/// A two-stream receive Replay radio at 10 GbE whose streams run at `rates` (samples per second), with the faults `extra` holds.
fn rig_rates(rates: [f64; 2], extra: &[(&str, serde_json::Value)]) -> Harness {
    let rx = elements(&["0:A:ubx:0", "0:B:ubx:0"]);
    let selector = [("rx_replay", on()), ("rx_test_pattern", Value::from("ramp".to_owned())), ("link_gbps", Value::List(vec![Scalar::from(10)]))];
    let constraints =
        [("radio.rx.c1.stream", eq(Scalar::from(1))), ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(rates[0]).unwrap())), ("radio.rx.s1.sample_rate_hz", eq(Scalar::try_from(rates[1]).unwrap()))];
    let mut h = built(replay_layout(&rx, &selector, &constraints, extra, &["rx0", "rx1"]));
    h.arm_start(T0).unwrap();
    h.step(T0).unwrap();
    h
}

/// The delivered lengths of a port's blocks.
fn lens(logs: &[Log], port: &str) -> Vec<u32> {
    pubs(logs, port).iter().map(|b| b.2).collect()
}

#[test]
fn mr_46_same_instant_a_cut_at_the_faults_instant_comes_before_the_fault() {
    // RM-25: s0's `Stop` received at `f` cuts it at `f` before the overrun at `f`, so the overrun lands on s1, which still records.
    let f = B0 + L + 1_000_000;
    let mut h = rig(2, &faults_env(vec![fault_at("rx_overflow", 1_000)]), None);
    h.push(start_n("mock/rx/s0", 3_000));
    h.push(start_n("mock/rx/s1", 3_000));
    h.step(B0).unwrap();
    let mut logs = run_due(&mut h, f - 1);
    h.push(stop("mock/rx/s0"));
    logs.push(step_log(&mut h, f));
    logs.extend(run_due(&mut h, T0 + 400_000_000));
    assert_eq!((lens(&logs, "rx0"), lens(&logs, "rx1")), (vec![1_000], vec![998]), "s0 keeps what it recorded to `f`, s1 stops at `k_f`");
    assert_eq!(fault_rows(&h), [(true.into(), 2_002.into())]);
    assert_eq!(overflows_of(&logs).into_iter().map(|(_, _, lost)| lost).collect::<Vec<_>>(), [2_002]);
}

#[test]
fn mr_46_same_instant_a_stop_in_a_later_round_does_not_revise_the_processed_fault() {
    // RM-25's limit: a `Stop` counts before the fault only when it was received by the time the fault is processed. Here the round at `f` processes the overrun (s0 is the lowest recording), and a second
    // round at the same `f` brings s0's `Stop`: the overrun stays s0's.
    let f = B0 + L + 1_000_000;
    let mut h = rig(2, &faults_env(vec![fault_at("rx_overflow", 1_000)]), None);
    h.push(start_n("mock/rx/s0", 3_000));
    h.push(start_n("mock/rx/s1", 3_000));
    h.step(B0).unwrap();
    let mut logs = run_due(&mut h, f - 1);
    logs.push(step_log(&mut h, f));
    h.push(stop("mock/rx/s0"));
    logs.push(step_log(&mut h, f));
    logs.extend(run_due(&mut h, T0 + 400_000_000));
    assert_eq!((lens(&logs, "rx0"), lens(&logs, "rx1")), (vec![998], vec![2_000, 1_000]), "s0 keeps what its overrun left, s1 records all");
    assert_eq!(fault_rows(&h), [(true.into(), 2_002.into())]);
    assert_eq!(overflows_of(&logs).into_iter().map(|(_, _, lost)| lost).collect::<Vec<_>>(), [2]);
}

#[test]
fn mr_46_same_instant_a_segment_beginning_at_the_fault_records() {
    // s1 records across `f`, where s0's segment begins: the overrun is s0's (the lowest stream recording), and s1's record is not cut at a fault that is not its own. s0 begins at `f` after a
    // start with no time (its item is earlier than `f`), and after a start timed at `f` (its item is at `f` and arrives after the fault).
    let f = B0 + L + 500_000;
    for timed in [false, true] {
        let mut h = rig(2, &faults_env(vec![fault_at("rx_overflow", 500)]), None);
        book(&mut h, "mock/rx/s1", 3_000, B0);
        let mut start = start_n("mock/rx/s0", 4_000);
        if let (true, Action::Command { at, .. }) = (timed, &mut start) {
            *at = Some(ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(ROOT, f)));
        }
        h.push(start);
        h.step(B0 + 500_000).unwrap();
        let logs = run_due(&mut h, T0 + 400_000_000);
        assert_eq!((lens(&logs, "rx0"), lens(&logs, "rx1")), (vec![], vec![2_000, 1_000]), "timed {timed}");
        assert_eq!(fault_rows(&h), [(true.into(), 4_000.into())], "timed {timed}");
        assert_eq!(origin_of(&rows(&h, 0)[0]), f, "timed {timed}: s0 begins at the fault's instant");
    }
}

#[test]
fn mr_46_same_instant_two_rates_a_segment_beginning_before_the_fault_records() {
    // s0 (2 MS/s) begins inside s1's (1 MS/s) last sample period before the fault, while s1 records across it: the overrun is s0's, and s1's record is not cut at a fault that is not its own. With
    // the pending-segment arm at `origin == f` (not `<=`) the fault is predicted for s1 before s0 begins, and s1 delivers [1_000, 2_000].
    let mut h = rig_rates([2e6, 1e6], &faults_env(vec![fault_at("rx_overflow", 1_000)]));
    book(&mut h, "mock/rx/s1", 3_000, B0);
    book(&mut h, "mock/rx/s0", 4_000, B0 + 999_500);
    let logs = run_due(&mut h, T0 + 400_000_000);
    assert_eq!((lens(&logs, "rx0"), lens(&logs, "rx1")), (vec![], vec![2_000, 1_000]));
    assert_eq!(fault_rows(&h), [(true.into(), 4_000.into())]);
}

/// RM-40, Astra's sequence: s0's start A is booked first at 100 ms (40 000 samples), s1's B (40 000 samples, origin 11 ms, cut 51 ms, ready 61.06 ms) behind it, so B waits for A. A `Stop` at 100 ms
/// removes A (a cut at sample 0, the start's instant is not after it): B can only proceed because A went, so it starts at 100 ms, not at its own ready in the past. Returns the rig stopped and stepped at 100 ms.
fn a_booking_vanishes() -> (Harness, Vec<Log>) {
    let mut h = rig(2, &[], None);
    let mut a = start_n("mock/rx/s0", 40_000);
    if let Action::Command { at, .. } = &mut a {
        *at = Some(ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(ROOT, T0 + 100_000_000)));
    }
    h.push(a);
    h.push(start_n("mock/rx/s1", 40_000));
    h.step(B0).unwrap();
    let mut logs = run_due(&mut h, T0 + 99_999_999);
    assert!(pubs(&logs, "rx1").is_empty(), "B waits behind A");
    h.push(stop("mock/rx/s0"));
    logs.push(step_log(&mut h, T0 + 100_000_000));
    (h, logs)
}

#[test]
fn mr_46_a_readout_freed_by_a_vanished_booking_starts_at_the_release() {
    let s = T0 + 100_000_000;
    let (mut h, mut logs) = a_booking_vanishes();
    logs.extend(run_due(&mut h, T0 + 110_000_000));
    // Hand-computed: B starts at the release (100 ms) and block j (2 000 samples, 8 000 bytes each) is due `readout(8 000 j)` after it.
    let want: Vec<i64> = (1..=20).map(|j| s + rd(8_000 * j)).collect();
    assert!(pubs(&logs, "rx1").is_empty(), "nothing is due before the first block at {}", want[0]);
    // The next start of s1 is ready `w_r` after B's readout ends, which is the release plus its whole `readout_ns`.
    book(&mut h, "mock/rx/s1", 2_000, T0 + 110_000_000);
    logs.extend(run_due(&mut h, T0 + 600_000_000));
    let got: Vec<i64> = pubs(&logs, "rx1").iter().take(20).map(|b| b.0).collect();
    assert_eq!((got.first(), got.last()), (want.first(), want.last()), "the first block and the last, at the release plus the readout of 160 000 bytes");
    assert_eq!(got, want, "B's 20 blocks");
    assert_eq!(origin_of(&rows(&h, 1)[1]), s + rd(160_000) + W + L, "the next segment's ready follows B's real end");
}

#[test]
fn mr_46_an_orderly_end_midway_through_a_freed_readout_reports_the_rest() {
    let s = T0 + 100_000_000;
    let (mut h, mut logs) = a_booking_vanishes();
    // Five blocks (10 000 samples) are due by `s + readout(40 000 bytes)`; the Run ends there.
    let until = s + rd(40_000);
    logs.extend(run_due(&mut h, until));
    assert_eq!(pubs(&logs, "rx1").len(), 5, "five blocks by then");
    let end = end_run(&mut h, StopMode::Orderly);
    let domain = h.clocks_of("mock/rx/s1")[0].domain;
    assert_eq!(unreads_of(std::slice::from_ref(&end)), [(TimePoint::new(domain, 10_000), 30_000)]);
}

#[test]
fn mr_46_a_readout_that_has_started_does_not_move_when_a_later_booking_is_released() {
    // B (s1, booked first) is ready at 61.06 ms and nothing holds it, so it has started when A (s0, booked after it, timed at 70 ms) is removed by a `Stop` at 70 ms. Its first block is not due until
    // after that; its blocks stay where its own start puts them.
    let mut h = rig(2, &[], None);
    h.push(start_n("mock/rx/s1", 40_000));
    let mut a = start_n("mock/rx/s0", 40_000);
    if let Action::Command { at, .. } = &mut a {
        *at = Some(ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(ROOT, T0 + 70_000_000)));
    }
    h.push(a);
    h.step(B0).unwrap();
    let mut logs = run_due(&mut h, T0 + 69_999_999);
    h.push(stop("mock/rx/s0"));
    logs.push(step_log(&mut h, T0 + 70_000_000));
    logs.extend(run_due(&mut h, T0 + 400_000_000));
    let want = block_ticks(B0 + L, 40_000, 1);
    assert_eq!(pubs(&logs, "rx1").iter().map(|b| b.0).collect::<Vec<_>>(), want, "B's blocks follow its own start");
    assert!(rows(&h, 0).iter().all(|row| ended_of(row) == origin_of(row)), "A was cut at sample 0");
}

#[test]
fn mr_46_one_step_spanning_a_cut_and_its_readout_start_is_not_moved_by_an_unrelated_stop() {
    // A (s0, booked first, 20 000 samples, cut 31 ms, readout from 41.06 ms) is still recording at 25 ms, when B (s1, 10 000 samples, cut 21 ms) has settled behind it. One step to 65 ms spans A's cut
    // and its readout, and a `Stop` of s1, whose segment ended at its bound, arrives in it and removes nothing. The blocks are those of the same run without the `Stop`.
    let run = |with_stop: bool| {
        let mut h = rig(2, &[], None);
        h.push(start_n("mock/rx/s0", 20_000));
        h.push(start_n("mock/rx/s1", 10_000));
        h.step(B0).unwrap();
        let mut logs = run_due(&mut h, T0 + 25_000_000);
        if with_stop {
            h.push(stop("mock/rx/s1"));
        }
        // A later start of s0 in the same step: its ready counts from A's end, which must be where A's readout really is.
        h.push(start_n("mock/rx/s0", 10_000));
        logs.push(step_log(&mut h, T0 + 65_000_000));
        logs.extend(run_due(&mut h, T0 + 400_000_000));
        (pubs(&logs, "rx0"), pubs(&logs, "rx1"))
    };
    let plain = run(false);
    assert_eq!(plain.0.len(), 15, "A's ten blocks and its next segment's five");
    assert_eq!(run(true), plain, "the unrelated Stop moves no readout");
}

#[test]
fn mr_46_an_orderly_end_reports_unread_in_the_radios_booking_order() {
    // s1's segment (4 000 samples) is booked before s0's (2 000): both are recorded and neither is read when the Run ends, and the events follow the booking order, not the stream numbers.
    let mut h = rig(2, &[], None);
    h.push(start_n("mock/rx/s1", 4_000));
    h.push(start_n("mock/rx/s0", 2_000));
    h.step(B0).unwrap();
    run_due(&mut h, B0 + L + 5_000_000);
    let end = end_run(&mut h, StopMode::Orderly);
    let lost: Vec<u64> = unreads_of(std::slice::from_ref(&end)).into_iter().map(|(_, lost)| lost).collect();
    assert_eq!(lost, [4_000, 2_000], "unsorted: s1's booking first");
}

#[test]
fn mr_46_run_end_while_recording_reports_unread() {
    let mut h = rig(1, &[], None);
    let o = B0 + L;
    book(&mut h, "mock/rx/s0", 5_000, B0);
    let logs = run_due(&mut h, o + 2_000_000);
    let end = end_run(&mut h, StopMode::Orderly);
    assert!(end.blocks.is_empty() && logs.iter().all(|l| l.blocks.is_empty()));
    assert_eq!(unreads_of(std::slice::from_ref(&end)), [(TimePoint::new(ROOT, o), 2_000)]);
    assert!(h.clocks_of("mock/rx/s0").is_empty());
    assert_eq!(ended_of(&rows(&h, 0)[0]), o + 2_000_000);
    assert_eq!(stat(&h, "rx_unread_samples"), serde_json::json!(2_000));
}

#[test]
fn mr_46_run_end_while_reading_reports_the_rest() {
    let o = B0 + L;
    let t = block_ticks(o, 5_000, 1);
    // (until, the now the Run ends at, blocks delivered by then): a block due before `now` and stepped; due at `now` and not stepped; due at `now` and stepped.
    for (until, now, delivered) in [(t[0], t[0] + 1_000, 1i64), (t[1] - 1, t[1], 1), (t[1], t[1], 2)] {
        let mut h = rig(1, &[], None);
        book(&mut h, "mock/rx/s0", 5_000, B0);
        let logs = run_due(&mut h, until);
        advance_auth(&h, now);
        let before = pubs(&logs, "rx0").len();
        let end = end_run(&mut h, StopMode::Orderly);
        assert_eq!((before, end.blocks.len()), (delivered as usize, 0), "the stop publishes no block");
        let domain = h.clocks_of("mock/rx/s0")[0].domain;
        let p = delivered * 2_000;
        assert_eq!(unreads_of(std::slice::from_ref(&end)), [(TimePoint::new(domain, p), (5_000 - p) as u64)], "until {until} now {now}");
        assert!(h.auth.next_due().is_none_or(|due| due.ticks_in(ROOT).unwrap() <= now));
        assert!(step_log(&mut h, now + 1_000).blocks.is_empty());
        assert!(h.auth.next_due().is_none(), "no wake for a readout after the Run's end");
        assert_eq!(h.clocks_of("mock/rx/s0")[0].ended_at.map(|e| e.ticks_in(ROOT).unwrap()), Some(o + 5_000_000));
    }
}

#[test]
fn mr_46_run_end_before_the_first_start() {
    let mut h = rig(1, &[], None);
    h.push(Action::Command {
        target: tgt("mock/rx/s0"),
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params: BTreeMap::from([(key(ezsdr_radio::RX_SAMPLES), Value::from(1_000))]),
        at: Some(AbsoluteDeadline::new(TimePoint::new(ROOT, T0 + 300_000_000))),
    });
    h.step(B0).unwrap();
    let end = end_run(&mut h, StopMode::Orderly);
    assert!(end.events.is_empty() && end.blocks.is_empty() && rows(&h, 0).is_empty());
}

#[test]
fn mr_46_run_end_while_queued() {
    let mut h = rig(2, &[], None);
    let o = B0 + L;
    h.push(start_n("mock/rx/s0", 5_000));
    h.push(start_n("mock/rx/s1", 1_000));
    h.step(B0).unwrap();
    let t = block_ticks(o, 5_000, 1);
    let logs = run_due(&mut h, t[0]);
    assert!(pubs(&logs, "rx1").is_empty());
    let end = end_run(&mut h, StopMode::Orderly);
    let mut unread = unreads_of(std::slice::from_ref(&end));
    unread.sort_by_key(|(t, _)| t.ticks_in(t.domain()).unwrap());
    let domain = h.clocks_of("mock/rx/s0")[0].domain;
    assert!(unread.contains(&(TimePoint::new(ROOT, o), 1_000)), "X waits in the queue and was recorded: {unread:?}");
    assert!(unread.contains(&(TimePoint::new(domain, 2_000), 3_000)), "{unread:?}");
    assert_eq!(unread.len(), 2);
}

#[test]
fn mr_46_run_end_after_an_overrun_reports_both() {
    let mut h = rig(1, &faults_env(vec![fault_at("rx_overflow", 500)]), None);
    let o = B0 + L;
    book(&mut h, "mock/rx/s0", 1_000, B0);
    let logs = run_due(&mut h, o + 1_000_000 + 2 * W + 1_000);
    assert!(pubs(&logs, "rx0").is_empty());
    let end = end_run(&mut h, StopMode::Orderly);
    assert_eq!(unreads_of(std::slice::from_ref(&end)), [(TimePoint::new(ROOT, o), 498)]);
    let tail = overflows_of(std::slice::from_ref(&end));
    assert_eq!(tail, [(TimePoint::new(ROOT, o + 498_000), RxOverflowCause::Overrun, 502)]);
}

#[test]
fn mr_46_run_end_after_the_readout_is_quiet() {
    let mut h = rig(1, &[], None);
    book(&mut h, "mock/rx/s0", 5_000, B0);
    let _ = run_due(&mut h, T0 + 400_000_000);
    let end = end_run(&mut h, StopMode::Orderly);
    assert!(end.events.is_empty() && end.blocks.is_empty());
    assert_eq!(stat(&h, "rx_unread_samples"), serde_json::json!(0));
}

#[test]
fn mr_46_the_end_is_read_from_the_stop_mode() {
    let o = B0 + L;
    let t = block_ticks(o, 5_000, 1);
    let x = t[0] + 50_000;
    let mut seen = Vec::new();
    for mode in ["orderly", "abort", "loss"] {
        let env = if mode == "loss" { faults_env(vec![serde_json::json!({ "at_ns": x - T0, "fault": "device_lost", "target": "radio" })]) } else { Vec::new() };
        let mut h = rig(1, &env, None);
        book(&mut h, "mock/rx/s0", 5_000, B0);
        let logs = run_due(&mut h, if mode == "loss" { x } else { x - 1 });
        assert_eq!(logs.last().unwrap().result.is_err(), mode == "loss");
        advance_auth(&h, x);
        let end = end_run(&mut h, if mode == "orderly" { StopMode::Orderly } else { StopMode::Abort });
        let tail = !unreads_of(std::slice::from_ref(&end)).is_empty();
        let clock = h.clocks_of("mock/rx/s0")[0].ended_at.map(|e| e.ticks_in(ROOT).unwrap());
        seen.push((tail, clock, ended_of(&rows(&h, 0)[0])));
    }
    assert_eq!(seen, [(true, Some(o + 5_000_000), o + 5_000_000), (false, Some(o + 5_000_000), o + 5_000_000), (false, Some(o + 5_000_000), o + 5_000_000)]);
}

#[test]
fn mr_46_a_refused_start_keeps_the_staged_values() {
    let mut h = rig(1, &[], None);
    h.push(set_value("radio.rx.c0.frequency_hz", 2.0e9));
    h.push(start_rx("mock/rx/s0", None));
    let refused = step_log(&mut h, B0);
    assert_eq!(events_of(std::slice::from_ref(&refused), ezsdr_radio::kinds::COMMAND_REJECTED).len(), 1);
    assert!(rows(&h, 0).is_empty());
    h.push(set_value("radio.rx.c0.frequency_hz", 1.5e9));
    h.step(B0 + 500).unwrap();
    book(&mut h, "mock/rx/s0", 1_000, B0 + 1_000);
    let _ = run_due(&mut h, T0 + 100_000_000);
    assert_eq!(rows(&h, 0)[0]["values"]["c0"]["frequency_hz"], 1.5e9);
}

#[test]
fn mr_46_a_full_block_link_discards_during_readout() {
    let o = B0 + L;
    let t = block_ticks(o, 5_000, 1);
    // (a) the link is full from block 0 on: the clock is registered at block 0, one LINK_BACKPRESSURE in the segment's clock, everything discarded.
    let mut h = rig(1, &[], Some((BackPressure::Block, 0)));
    book(&mut h, "mock/rx/s0", 5_000, B0);
    run_keep(&mut h, t[2]);
    let events = h.events();
    let domain = h.clocks_of("mock/rx/s0")[0].domain;
    let links = link_backpressures_of(&events);
    assert_eq!(links, [TimePoint::new(domain, 0)]);
    assert_eq!(stat(&h, "rx_link_discarded_samples"), serde_json::json!(5_000));
    assert!(h.blocks("rx0").is_empty());
    // (c) the Run ends orderly after block 0: P includes the discarded block.
    let mut h = rig(1, &[], Some((BackPressure::Block, 0)));
    book(&mut h, "mock/rx/s0", 5_000, B0);
    run_keep(&mut h, t[0]);
    let _ = h.events();
    let end = end_run(&mut h, StopMode::Orderly);
    let domain = h.clocks_of("mock/rx/s0")[0].domain;
    assert_eq!(unreads_of(std::slice::from_ref(&end)), [(TimePoint::new(domain, 2_000), 3_000)]);
    // (b) one block fits: block 1 is discarded, the link is emptied, and block 2 carries GAP_BEFORE and the lost samples.
    let mut h = rig(1, &[], Some((BackPressure::Block, 1)));
    book(&mut h, "mock/rx/s0", 5_000, B0);
    run_keep(&mut h, t[1]);
    assert_eq!(h.blocks("rx0").len(), 1);
    run_keep(&mut h, t[2]);
    let headers: Vec<_> = h.blocks("rx0").iter().map(|b| b.header().clone()).collect();
    assert_eq!(headers.len(), 1);
    assert_eq!((headers[0].lost, headers[0].flags.contains(BlockFlags::GAP_BEFORE)), (Some(2_000), true));
    assert_eq!(link_backpressures_of(&h.events()).len(), 1);
    assert_eq!(stat(&h, "rx_link_discarded_samples"), serde_json::json!(2_000));
}

fn link_backpressures_of(events: &[Event]) -> Vec<TimePoint> {
    events.iter().filter(|e| e.kind.as_str() == ezsdr_kernel::event::EventKind::LINK_BACKPRESSURE).map(|e| e.time).collect()
}

#[test]
fn mr_46_drop_class_links_count_their_own_drops() {
    let mut h = rig(1, &[], Some((BackPressure::DropOldest, 1)));
    book(&mut h, "mock/rx/s0", 5_000, B0);
    let t = block_ticks(B0 + L, 5_000, 1);
    run_keep(&mut h, t[2]);
    assert_eq!(h.links["rx0"].drops(), 2);
    assert_eq!(stat(&h, "rx_link_discarded_samples"), serde_json::json!(0));
}

#[test]
fn mr_46_one_step_spanning_a_cut_its_readout_and_the_next_origin_keeps_each_segment_its_own() {
    let mut h = rig(1, &[], None);
    book(&mut h, "mock/rx/s0", 1_000, B0);
    book(&mut h, "mock/rx/s0", 3_000, B0 + 100_000);
    let a_end = B0 + L + 1_000_000 + 2 * W + rd(4_000);
    let o_b = lat(a_end + W + L);
    // One step from before A's cut to after B's origin: A's cut, A's readout and B's begin all fall inside it.
    let log = step_log(&mut h, o_b + 500_000);
    assert!(log.result.is_ok(), "{:?}", log.result);
    let a = pubs(std::slice::from_ref(&log), "rx0");
    assert_eq!(a.iter().map(|b| (b.1, b.2)).collect::<Vec<_>>(), [(0, 1_000)], "A's block, whole, from A's own record");
    assert_ramp(std::slice::from_ref(&log), "rx0");
    let records = h.clocks_of("mock/rx/s0");
    assert_eq!(records.len(), 1, "B has begun and registers its clock with its first block");
    assert_eq!(log.blocks[0].1.header().first_sample_time.domain(), records[0].domain, "A's block is in A's clock");
    assert_eq!(records[0].ended_at.map(|e| e.ticks_in(ROOT).unwrap()), Some(B0 + L + 1_000_000));
}

#[test]
fn mr_46_one_step_spanning_a_cut_its_readout_and_a_device_loss_delivers_what_fell_due() {
    let a_end = B0 + L + 1_000_000 + 2 * W + rd(4_000);
    let loss = a_end + 5_000_000;
    let mut h = rig(1, &faults_env(vec![serde_json::json!({ "at_ns": loss - T0, "fault": "device_lost", "target": "radio" })]), None);
    book(&mut h, "mock/rx/s0", 1_000, B0);
    let log = step_log(&mut h, loss + 1_000);
    assert!(log.result.is_err(), "the step reports the loss");
    assert_eq!(pubs(std::slice::from_ref(&log), "rx0").iter().map(|b| (b.1, b.2)).collect::<Vec<_>>(), [(0, 1_000)], "the readout that fell due before the loss is out");
    assert!(unreads_of(std::slice::from_ref(&log)).is_empty());
}

#[test]
fn mr_46_jittered_blocks_are_the_hosts_blocks() {
    let lens = |replay: bool| {
        let selector = if replay { vec![("rx_replay", on()), ("block_len_jitter", on())] } else { vec![("block_len_jitter", on())] };
        let rx = elements(&["0:A:ubx:0"]);
        let mut h = built(replay_layout(&rx, &selector, &[], &[("sim.seed", serde_json::json!(7))], &["rx0"]));
        h.arm_start(T0).unwrap();
        h.step(T0).unwrap();
        let logs = if replay {
            book(&mut h, "mock/rx/s0", 20_000, B0);
            run_due(&mut h, T0 + 900_000_000)
        } else {
            run_due(&mut h, T0 + 20_000_000)
        };
        pubs(&logs, "rx0").iter().map(|b| i64::from(b.2)).collect::<Vec<_>>()
    };
    let (host, replay) = (lens(false), lens(true));
    let n = replay.len() - 1;
    assert!(replay.windows(2).any(|w| w[0] != w[1]), "the lengths are jittered: {replay:?}");
    assert_eq!(replay[..n], host[..n], "the same lengths as the host's seed gives, the last cut at the segment's end");
}

#[test]
fn mr_46_a_slow_rate_and_both_views() {
    // D = 2 040: 98 039.2 S/s, 10 200 root ticks a sample, `w_r` = 2 032 samples + 3 ms = 23.7264 ms (the lattice and the window are not whole milliseconds).
    let (p, n) = (10_200_i64, 4_000_i64);
    let rx = elements(&["0:A:ubx:0"]);
    let selector = [("rx_replay", on()), ("rx_test_pattern", Value::from("ramp".to_owned()))];
    let constraints = [("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(200_000_000.0 / 2_040.0).unwrap()))];
    let mut h = built(replay_layout(&rx, &selector, &constraints, &[], &["rx0", "rx0_sc16"]));
    h.arm_start(T0).unwrap();
    h.step(T0).unwrap();
    book(&mut h, "mock/rx/s0", n, B0);
    let o = (B0 + L + p - 1) / p * p; // the lattice counts from root tick 0 (the sample clock's origin)
    let e = o + n * p + 2 * (2_032 * p + 3_000_000);
    let logs = run_due(&mut h, e + rd(n * 4) + 1);
    for port in ["rx0", "rx0_sc16"] {
        let got = pubs(&logs, port);
        assert_eq!(got.iter().map(|b| (b.0, b.1, b.2)).collect::<Vec<_>>(), [(e + rd(8_000), 0, 2_000), (e + rd(16_000), 2_000, 2_000)], "{port}");
    }
    assert_ramp(&logs, "rx0");
    let (_, sc16) = logs.iter().flat_map(|log| log.blocks.iter()).find(|(port, _)| port == "rx0_sc16").unwrap();
    let bytes = sc16.host_bytes().unwrap();
    assert!((0..2_000usize).all(|i| i16::from_le_bytes([bytes[4 * i], bytes[4 * i + 1]]) == i as i16 && i16::from_le_bytes([bytes[4 * i + 2], bytes[4 * i + 3]]) == 0));
}

/// Opus/Neon re-check of 2c: the Run ends while A's readout is owed and B's origin has passed: `stop` publishes nothing, yet B begins (the device records it), and each segment keeps its own record,
/// clock and tail. Orderly reports A's unread and then B's; Abort reports nothing.
#[test]
fn mr_46_run_end_while_reading_with_the_next_origin_passed_keeps_each_segment_its_own() {
    let o_a = B0 + L;
    let a_end = o_a + 5_000_000 + 2 * W + rd(20_000);
    let o_b = lat(a_end + W + L);
    let t = block_ticks(o_a, 5_000, 1);
    // (the Run ends at, B's recorded samples): B is cut at its first sample's instant, and 500 samples after.
    for (now, b_recorded) in [(o_b + 1, 1u64), (o_b + 500_000, 500)] {
        for orderly in [true, false] {
            let mut h = rig(1, &[], None);
            book(&mut h, "mock/rx/s0", 5_000, B0);
            book(&mut h, "mock/rx/s0", 3_000, B0 + 100_000);
            let logs = run_due(&mut h, t[0] + 1_000);
            assert_eq!(pubs(&logs, "rx0").len(), 1, "A's first block is out");
            advance_auth(&h, now);
            let end = end_run(&mut h, if orderly { StopMode::Orderly } else { StopMode::Abort });
            assert!(end.result.is_ok(), "{:?}", end.result);
            assert!(end.blocks.is_empty(), "the stop publishes no block");
            let a_domain = h.clocks_of("mock/rx/s0")[0].domain;
            let unread = unreads_of(std::slice::from_ref(&end));
            if orderly {
                assert_eq!(unread, [(TimePoint::new(a_domain, 2_000), 3_000), (TimePoint::new(ROOT, o_b), b_recorded)], "now {now}");
            } else {
                assert!(unread.is_empty() && end.events.is_empty(), "an abort reports nothing");
            }
            assert_eq!(h.clocks_of("mock/rx/s0")[0].ended_at.map(|e| e.ticks_in(ROOT).unwrap()), Some(o_a + 5_000_000), "A's clock ends at A's cut");
        }
    }
}
