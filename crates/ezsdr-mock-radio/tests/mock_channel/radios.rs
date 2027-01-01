//! S1a-2: MockRadio applies measured delays, writes the `delays` Manifest section and refuses
//! at prepare and arm (MR-44).

use super::*;
use ezsdr_hostmem::{dequantize, quantize};
use ezsdr_kernel::time::TimeAuthority;
use ezsdr_sim::channel::TxGrid;

fn delay_row(direction: &str, channel: u16, rate_hz: u64, declared: i64, applied: i64, source: &str) -> serde_json::Value {
    json!({
        "direction": direction,
        "channel": channel,
        "rate_hz": rate_hz,
        "declared": declared,
        "applied": applied,
        "source": source,
    })
}

fn first_nonzero(received: &[(i64, f32, f32)]) -> i64 {
    received.iter().find(|(_, re, im)| *re != 0.0 || *im != 0.0).map(|(k, _, _)| *k).expect("a nonzero received sample")
}

fn delays_section(radio: &Radio) -> serde_json::Value {
    radio.mock.instance().sections.get(&Namespace::parse("ezsdr.radio.mock.delays").unwrap()).cloned().unwrap_or(serde_json::Value::Null)
}

fn x3xx_burst_sample(t0: i64, offset_ticks: i64, rate_hz: i64) -> i64 {
    ((t0 + offset_ticks) as i128 * i128::from(rate_hz) / 1_000_000_000) as i64
}

#[test]
fn s1a_d1_a_measured_loop_delay_moves_the_loopback() {
    let run = |override_delay: bool| {
        let mut environment = loopback(None);
        if override_delay {
            environment["sim.radios"] = json!({"radio": {"tx": {"0": {"loop_delay_samples": {"1000000": 44}}}}});
        }
        let world = World::new(environment);
        let constraints = [
            ("radio.tx.c0.stream", eq(Scalar::from(0))),
            ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
            ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
        ];
        let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        let t0 = 2_000_000_000;
        radio.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
        step(&world, &mut [&mut radio], t0);
        let waveform = world.waveform(&ramp(16));
        let at = x3xx_burst_sample(t0, 2_000_000, 1_000_000);
        radio.push(burst(&radio, &world, waveform, at, false));
        step(&world, &mut [&mut radio], t0);
        run_to(&world, &mut [&mut radio], t0 + 6_000_000);
        radio
    };
    let declared = run(false);
    let measured = run(true);
    let declared_first = first_nonzero(&declared.received(0));
    let measured_first = first_nonzero(&measured.received(0));
    assert_eq!(measured.mock.instance().tree, declared.mock.instance().tree, "the override changes what the simulation does, not what the radio declares");
    assert_eq!(measured_first, declared_first - 1, "a measured loop delay of 44 moves the first received sample one earlier than 45");
    assert_eq!(delays_section(&measured), json!([delay_row("rx", 0, 1_000_000, 0, 0, "declared"), delay_row("tx", 0, 1_000_000, 45, 44, "measured"),]));
    assert_eq!(measured.section("stats")["impairment_outside"], 0);
}

#[test]
fn s1a_d2_an_unmeasured_rate_falls_back_and_is_counted_once() {
    let mut environment = loopback(None);
    environment["sim.radios"] = json!({"radio": {"tx": {"0": {"loop_delay_samples": {"1000000": 44}}}}});
    let world = World::new(environment);
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
    ];
    let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    let t0 = 2_000_000_000;
    radio.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
    step(&world, &mut [&mut radio], t0);
    for offset in [2_000_000, 4_000_000, 6_000_000] {
        let waveform = world.waveform(&ramp(8));
        let at = x3xx_burst_sample(t0, offset, 2_000_000);
        radio.push(burst(&radio, &world, waveform, at, false));
    }
    step(&world, &mut [&mut radio], t0);
    run_to(&world, &mut [&mut radio], t0 + 12_000_000);
    let received = radio.received(0);
    let first = first_nonzero(&received);
    assert_eq!(first, 4_000 + 45, "the unmeasured 2 MS/s rate keeps the declared delay of 45 samples");
    assert_eq!(delays_section(&radio), json!([delay_row("rx", 0, 2_000_000, 0, 0, "declared"), delay_row("tx", 0, 2_000_000, 45, 45, "declared"),]));
    assert_eq!(radio.section("stats")["impairment_outside"], 1, "the fallback counts once at prepare, not per burst");
}

#[test]
fn s1a_d3_the_key_is_the_transmit_rate() {
    let mut environment = loopback(None);
    environment["sim.radios"] = json!({"radio": {"tx": {"0": {"loop_delay_samples": {"2000000": 36, "1000000": 44}}}}});
    let world = World::new(environment);
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
    ];
    let radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, ..Options::default() }).unwrap();
    assert_eq!(delays_section(&radio), json!([delay_row("rx", 0, 1_000_000, 0, 0, "declared"), delay_row("tx", 0, 2_000_000, 45, 36, "measured"),]));
    assert_eq!(radio.section("stats")["impairment_outside"], 0);
}

#[test]
fn s1a_w1_the_delays_reach_their_own_radio_and_channel() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [
            { "tx": "a", "tx_channel": 1, "rx": "a", "rx_channel": 1, "gain_db": 0.0 },
            { "tx": "b", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 },
        ] },
        "sim.radios": {
            "a": {
                "tx": { "1": { "tx_delay_samples": { "1000000": 37 } } },
                "rx": { "1": { "rx_delay_samples": { "1000000": 5 } } },
            },
            "b": {
                "tx": { "0": { "tx_delay_samples": { "1000000": 11 } } },
                "rx": { "0": { "rx_delay_samples": { "1000000": 3 } } },
            },
        }
    });
    let world = World::new(environment);
    let a_constraints =
        [("radio.tx.c0.stream", eq(Scalar::from(-1))), ("radio.tx.c1.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(-1))), ("radio.rx.c1.stream", eq(Scalar::from(0)))];
    let b_constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(0)))];
    let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", constraints: &a_constraints, ..Options::default() }).unwrap();
    let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", constraints: &b_constraints, ..Options::default() }).unwrap();
    assert_eq!(delays_section(&a), json!([delay_row("rx", 1, 1_000_000, 0, 5, "measured"), delay_row("tx", 1, 1_000_000, 0, 37, "measured"),]));
    assert_eq!(delays_section(&b), json!([delay_row("rx", 0, 1_000_000, 0, 3, "measured"), delay_row("tx", 0, 1_000_000, 0, 11, "measured"),]));
    for radio in [&mut a, &mut b] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut a, &mut b], 0);
    let waveform = world.waveform(&ramp(16));
    a.push(burst(&a, &world, waveform.clone(), 100, false));
    b.push(burst(&b, &world, waveform, 200, false));
    step(&world, &mut [&mut a, &mut b], 0);
    run_to(&world, &mut [&mut a, &mut b], 4_000_000);
    assert_eq!(first_nonzero(&a.received(0)), 100 + 37 + 5, "a's logical channel 1 at block position 0 keeps its own delay");
    assert_eq!(first_nonzero(&b.received(0)), 200 + 11 + 3, "b's logical channel 0 keeps its own delay");

    // Without sim.radios the same channels have declared rows.
    let plain_world = World::new(json!({ "sim.seed": 5, "sim.channel": { "couplings": [{ "tx": "a", "tx_channel": 1, "rx": "a", "rx_channel": 1, "gain_db": 0.0 }] } }));
    let plain = prepare(&plain_world, Options { fragment: "a", id: "dev_a", constraints: &a_constraints, ..Options::default() }).unwrap();
    assert_eq!(delays_section(&plain), json!([delay_row("rx", 1, 1_000_000, 0, 0, "declared"), delay_row("tx", 1, 1_000_000, 0, 0, "declared"),]));
    // A Mock that is not in channel mode has an empty delays section.
    let unchanneled_world = World::new(json!({}));
    let unchanneled = prepare(&unchanneled_world, Options { profile: "ideal", constraints: &b_constraints, ..Options::default() }).unwrap();
    assert_eq!(delays_section(&unchanneled), json!([]));

    // Two transmit streams at different rates: rows carry each stream's rate and both
    // fallbacks count once each.
    let mut two_stream_environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] },
        "sim.radios": { "radio": {
            "tx": {
                "0": { "tx_delay_samples": { "4000000": 36 } },
                "1": { "tx_delay_samples": { "4000000": 36 } },
            }
        } }
    });
    let two_stream_constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c1.stream", eq(Scalar::from(1))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
        ("radio.tx.s1.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
    ];
    let two_streams_world = World::new(two_stream_environment.clone());
    let two_streams = prepare(&two_streams_world, Options { profile: "ideal", constraints: &two_stream_constraints, ..Options::default() }).unwrap();
    assert_eq!(
        delays_section(&two_streams),
        json!([delay_row("rx", 0, 1_000_000, 0, 0, "declared"), delay_row("tx", 0, 1_000_000, 0, 0, "declared"), delay_row("tx", 1, 2_000_000, 0, 0, "declared"),])
    );
    assert_eq!(two_streams.section("stats")["impairment_outside"], 2, "one count per fallback row");
    two_stream_environment["sim.radios"] = json!({ "radio": { "tx": {
        "0": { "tx_delay_samples": { "1000000": 36 } },
        "1": { "tx_delay_samples": { "2000000": 36 } },
    } } });
    let measured_world = World::new(two_stream_environment);
    let measured = prepare(&measured_world, Options { profile: "ideal", constraints: &two_stream_constraints, ..Options::default() }).unwrap();
    assert_eq!(
        delays_section(&measured),
        json!([delay_row("rx", 0, 1_000_000, 0, 0, "declared"), delay_row("tx", 0, 1_000_000, 0, 36, "measured"), delay_row("tx", 1, 2_000_000, 0, 36, "measured"),])
    );
    assert_eq!(measured.section("stats")["impairment_outside"], 0);
}

struct RefBurst {
    start: i64,
    len: i64,
    samples: Vec<(f32, f32)>,
    gain_db: f64,
}

#[allow(clippy::too_many_arguments)]
fn ref_received(bursts: &[RefBurst], k: i64, n_tx: i64, n_rx: i64, tx_origin: i128, tx_ratio: Rational, rx_origin: i128, rx_ratio: Rational) -> (f32, f32) {
    let (rn, rd) = (i128::from(rx_ratio.num()), i128::from(rx_ratio.den()));
    let (tn, td) = (i128::from(tx_ratio.num()), i128::from(tx_ratio.den()));
    let a_num = rx_origin * rd + (i128::from(k) - i128::from(n_rx)) * rn;
    let j = ((a_num - tx_origin * rd) * td).div_euclid(rd * tn) - i128::from(n_tx);
    let Some(burst) = bursts.iter().find(|burst| j >= i128::from(burst.start) && j < i128::from(burst.start + burst.len)) else {
        return (0.0, 0.0);
    };
    let index = usize::try_from(j - i128::from(burst.start)).expect("a burst sample index");
    let (wr, wi) = burst.samples[index];
    let amplitude = 10f64.powf(burst.gain_db / 20.0);
    let re = (amplitude * f64::from(dequantize(quantize(wr)))) as f32;
    let im = (amplitude * f64::from(dequantize(quantize(wi)))) as f32;
    (dequantize(quantize(re)), dequantize(quantize(im)))
}

fn random_component(rng: &mut SimRng) -> f32 {
    let n = rng.below(2000) as i32 - 1000;
    (if n >= 0 { n as f32 + 1.0 } else { n as f32 }) / 1000.0
}

#[test]
fn s1a_d6_the_loopback_against_the_reference() {
    let rates = [0.0, -6.0, 3.0];
    let (mut n_rx_positive, mut delayed_over_gap) = (0, 0);
    for seed in 0..100_u64 {
        let mut rng = SimRng::new(seed, "s1a-d6");
        let n_tx = rng.below(301) as i64;
        let n_rx = rng.below(61) as i64;
        if n_rx > 0 {
            n_rx_positive += 1;
        }
        let burst_count = 1 + rng.below(6) as usize;
        let environment = json!({
            "sim.seed": 5,
            "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] },
            "sim.radios": { "radio": {
                "tx": { "0": { "tx_delay_samples": { "1000000": n_tx } } },
                "rx": { "0": { "rx_delay_samples": { "1000000": n_rx } } },
            } }
        });
        let world = World::new(environment);
        let mut radio = prepare(&world, Options::default()).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        step(&world, &mut [&mut radio], 0);
        let mut references = Vec::new();
        let mut start = 100 + rng.below(100) as i64;
        let mut gain_index = 0usize;
        let mut now = 0i64;
        for index in 0..burst_count {
            let len = 1 + rng.below(300) as i64;
            if index == 0 {
                let samples: Vec<(f32, f32)> = (0..len as usize).map(|_| (random_component(&mut rng), random_component(&mut rng))).collect();
                let waveform = world.waveform(&samples);
                radio.push(burst(&radio, &world, waveform, start, false));
                references.push(RefBurst { start, len, samples, gain_db: rates[gain_index] });
                step(&world, &mut [&mut radio], now);
            } else {
                let previous = &references[references.len() - 1];
                let previous_end = previous.start + previous.len;
                let gap = 40 + rng.below(40) as i64;
                start = previous_end + gap;
                if n_tx > gap {
                    delayed_over_gap += 1;
                }
                gain_index = (gain_index + 1 + rng.below(2) as usize) % 3;
                let gain = rates[gain_index];
                let samples: Vec<(f32, f32)> = (0..len as usize).map(|_| (random_component(&mut rng), random_component(&mut rng))).collect();
                let waveform = world.waveform(&samples);
                now = (previous_end + 1) * 1_000;
                radio.push(Action::UpdateParameter { target: tgt("mock"), key: key("radio.tx.c0.gain_db"), value: Value::num(gain).unwrap(), class: UpdateClass::Cold, at: None });
                radio.push(burst(&radio, &world, waveform, start, false));
                references.push(RefBurst { start, len, samples, gain_db: gain });
                step(&world, &mut [&mut radio], now);
            }
        }
        let last = references.last().unwrap();
        let last_end = last.start + last.len;
        let needed = last_end + n_tx + n_rx + 10;
        let blocks = (needed + 1_999) / 2_000;
        let final_tick = (blocks * 2_000 - 1) * 1_000 + 1;
        assert!(final_tick >= now, "seed {seed}: the final step is forward");
        step(&world, &mut [&mut radio], final_tick);
        let rejected = radio.section("rejected");
        assert!(rejected.as_array().unwrap().is_empty(), "seed {seed}: {rejected}");
        let received = radio.received(0);
        assert_eq!(received.len() as i64, blocks * 2_000, "seed {seed}: blocks received");
        let records = world.clocks.sample_clock_records();
        let tx_stream = rid(&format!("{}/tx/s0", radio.id));
        let rx_stream = rid(&format!("{}/rx/s0", radio.id));
        let tx_record = records.iter().find(|record| record.stream() == Some(&tx_stream)).expect("the transmit clock record");
        let rx_record = records.iter().find(|record| record.stream() == Some(&rx_stream)).expect("the receive clock record");
        let tx_origin = i128::from(tx_record.origin.ticks_in(ROOT).unwrap());
        let rx_origin = i128::from(rx_record.origin.ticks_in(ROOT).unwrap());
        let mut nonzeros = 0;
        for &(k, re, im) in &received {
            let (expected_re, expected_im) = ref_received(&references, k, n_tx, n_rx, tx_origin, tx_record.root_ticks_per_tick, rx_origin, rx_record.root_ticks_per_tick);
            assert_eq!(
                (re.to_bits(), im.to_bits()),
                (expected_re.to_bits(), expected_im.to_bits()),
                "seed {seed}: sample {k} with n_tx {n_tx}, n_rx {n_rx}, bursts {:#?}",
                references.iter().map(|b| (b.start, b.len, b.gain_db)).collect::<Vec<_>>()
            );
            if re != 0.0 || im != 0.0 {
                nonzeros += 1;
            }
        }
        assert!(nonzeros > 0, "seed {seed}: the signal is heard");
    }
    assert!(n_rx_positive >= 60, "n_rx > 0 in {n_rx_positive} seeds");
    assert!(delayed_over_gap >= 10, "n_tx longer than the burst gap {delayed_over_gap} times");
}

#[test]
fn s1a_d8_d9_prepare_refusals() {
    // sim.radios names this radio but the Run has no sim.channel.
    let world = World::new(json!({ "sim.radios": { "radio": {} } }));
    let refused = prepare(&world, Options::default()).err().expect("a radio needing sim.channel is refused");
    assert_eq!(refused.message, "MR-44: sim.radios.radio needs sim.channel, which this Run does not have");
    assert!(!world.medium.has_joined(&Ident::parse("radio").unwrap()));
    // Naming another radio is fine without sim.channel.
    let world = World::new(json!({ "sim.radios": { "other": {} } }));
    assert!(prepare(&world, Options::default()).is_ok());

    let refusal = |radios: serde_json::Value| {
        let mut environment = loopback(None);
        environment["sim.radios"] = radios;
        let world = World::new(environment);
        let result = prepare(&world, Options::default());
        (result.err().map(|error| error.message), world)
    };
    let (message, world) = refusal(json!({"radio": {"tx": {"2": {}}}}));
    assert_eq!(message.as_deref(), Some("MR-44: sim.radios.radio.tx.2: the layout has 2 transmit channels"));
    assert!(!world.medium.has_joined(&Ident::parse("radio").unwrap()));
    assert!(refusal(json!({"radio": {"tx": {"1": {}}}})).0.is_none());
    let (message, world) = refusal(json!({"radio": {"rx": {"2": {}}}}));
    assert_eq!(message.as_deref(), Some("MR-44: sim.radios.radio.rx.2: the layout has 2 receive channels"));
    assert!(!world.medium.has_joined(&Ident::parse("radio").unwrap()));
    assert!(refusal(json!({"radio": {"rx": {"1": {}}}})).0.is_none());
    let (message, world) = refusal(json!({"radio": {"rx": {"0": {"carrier": 0.0}}}}));
    assert_eq!(message.as_deref(), Some("MR-7: CH-13: sim.radios.radio.rx.0: unknown field `carrier`, expected one of `rx_delay_samples`, `frequency_shift_hz`, `stages`"));
    assert!(!world.medium.has_joined(&Ident::parse("radio").unwrap()));
}

#[test]
fn s1a_d10_a_name_that_did_not_join_is_refused_at_arm() {
    let mut environment = loopback(None);
    environment["sim.radios"] = json!({ "ghost": {} });
    let world = World::new(environment);
    let mut radio = prepare(&world, Options::default()).unwrap();
    assert_eq!(radio.mock.arm().unwrap_err().message, "MR-44: sim.radios names ghost, which did not join its medium");

    let mut environment = loopback(None);
    environment["sim.radios"] = json!({ "z": {}, "radio": {} });
    let world = World::new(environment);
    let mut radio = prepare(&world, Options::default()).unwrap();
    let _z = prepare(&world, Options { fragment: "z", id: "dev_z", ..Options::default() }).unwrap();
    radio.mock.arm().expect("every sim.radios name has joined the medium");
}

// ---------------------------------------------------------------------------------------------
// S1a-3: stages (MR-32, MR-35, MR-36, MR-44, SE-6)
// ---------------------------------------------------------------------------------------------

use ezsdr_kernel::module_api::StopMode;
use ezsdr_kernel::stream::{BlockFlags, Direction};
use ezsdr_sim::channel::RootInstant;
use ezsdr_sim::stage::{Begin, Iq, Make, Place, Stage, StageContext, StageImpl, Why};
use std::sync::OnceLock;

/// What the test stages write down, by the `log` tag of their parameters: one tag for each test (or one place in a test), so that tests running in parallel never share a log.
#[derive(Clone, Default)]
pub(super) struct Trace {
    makes: usize,
    places: Vec<(usize, Place)>,
    first_draws: Vec<(usize, u64)>,
    pub(super) begins: Vec<BeginRec>,
    pub(super) processed: Vec<(usize, usize)>,
    calls: usize,
}

#[derive(Clone, Debug)]
pub(super) struct BeginRec {
    pub(super) instance: usize,
    pub(super) why: Why,
    pub(super) at: RootInstant,
    pub(super) rate: Rational,
    pub(super) frequency_hz: f64,
    pub(super) gain_db: f64,
}

fn traces() -> &'static Mutex<BTreeMap<String, Trace>> {
    static TRACES: OnceLock<Mutex<BTreeMap<String, Trace>>> = OnceLock::new();
    TRACES.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub(super) fn trace(tag: &str) -> Trace {
    traces().lock().unwrap_or_else(|error| error.into_inner()).get(tag).cloned().unwrap_or_default()
}

fn with_trace<R>(tag: &str, write: impl FnOnce(&mut Trace) -> R) -> R {
    write(traces().lock().unwrap_or_else(|error| error.into_inner()).entry(tag.to_owned()).or_default())
}

fn tag_of(params: &serde_json::Value) -> Result<String, String> {
    params["log"].as_str().map(str::to_owned).ok_or_else(|| "log must be a string".to_owned())
}

/// Writes down every `make` (its place and its first random draw), `begin` and `process` length; the output is the input.
struct Recorder {
    tag: String,
    instance: usize,
}

fn make_recorder(params: &serde_json::Value, context: StageContext) -> Result<Box<dyn Stage>, String> {
    let tag = tag_of(params)?;
    let first = context.rng.clone().next_u64();
    let instance = with_trace(&tag, |trace| {
        let instance = trace.makes;
        trace.makes += 1;
        trace.places.push((instance, context.place.clone()));
        trace.first_draws.push((instance, first));
        instance
    });
    Ok(Box::new(Recorder { tag, instance }))
}

impl Stage for Recorder {
    fn begin(&mut self, begin: &Begin) {
        let record = BeginRec { instance: self.instance, why: begin.why, at: begin.at, rate: begin.rate, frequency_hz: begin.frequency_hz, gain_db: begin.gain_db };
        with_trace(&self.tag, |trace| trace.begins.push(record));
    }

    fn process(&mut self, samples: &mut [Iq]) {
        with_trace(&self.tag, |trace| trace.processed.push((self.instance, samples.len())));
    }
}

/// `y[n] = x[n] + 0.5 x[n − 1]`; it does not clear its state at `begin`, so a burst has no earlier burst's tail only when it is a new instance.
struct Memory1 {
    previous: Iq,
}

fn make_memory1(_: &serde_json::Value, _: StageContext) -> Result<Box<dyn Stage>, String> {
    Ok(Box::new(Memory1 { previous: Iq::default() }))
}

impl Stage for Memory1 {
    fn begin(&mut self, _: &Begin) {}

    fn process(&mut self, samples: &mut [Iq]) {
        for sample in samples {
            let current = *sample;
            *sample = Iq { re: current.re + 0.5 * self.previous.re, im: current.im + 0.5 * self.previous.im };
            self.previous = current;
        }
    }

    fn memory(&self) -> usize {
        1
    }
}

/// `y[n] = x[n] + x[n − 5]`, a memory of five samples.
struct Memory5 {
    history: Vec<Iq>,
}

fn make_memory5(_: &serde_json::Value, _: StageContext) -> Result<Box<dyn Stage>, String> {
    Ok(Box::new(Memory5 { history: vec![Iq::default(); 5] }))
}

impl Stage for Memory5 {
    fn begin(&mut self, _: &Begin) {}

    fn process(&mut self, samples: &mut [Iq]) {
        for sample in samples {
            let current = *sample;
            let old = self.history.remove(0);
            *sample = Iq { re: current.re + old.re, im: current.im + old.im };
            self.history.push(current);
        }
    }

    fn memory(&self) -> usize {
        5
    }
}

/// Adds the constant `c` to the real part.
struct Add {
    c: f64,
}

fn make_add(params: &serde_json::Value, _: StageContext) -> Result<Box<dyn Stage>, String> {
    Ok(Box::new(Add { c: params["c"].as_f64().ok_or("c must be a number")? }))
}

impl Stage for Add {
    fn begin(&mut self, _: &Begin) {}

    fn process(&mut self, samples: &mut [Iq]) {
        for sample in samples {
            sample.re += self.c;
        }
    }
}

/// On its `call`-th `process` call (counted in the log, over every instance) it writes a non-finite value at sample `at`, or panics.
struct Bad {
    tag: String,
    at: usize,
    what: String,
    call: usize,
    memory: usize,
}

fn make_bad(params: &serde_json::Value, _: StageContext) -> Result<Box<dyn Stage>, String> {
    let number = |name: &str| params[name].as_u64().map(|value| value as usize);
    Ok(Box::new(Bad {
        tag: tag_of(params)?,
        at: number("at").ok_or("at must be a number")?,
        what: params["what"].as_str().ok_or("what must be a string")?.to_owned(),
        call: number("call").ok_or("call must be a number")?,
        memory: number("memory").unwrap_or(0),
    }))
}

impl Stage for Bad {
    fn begin(&mut self, _: &Begin) {}

    fn process(&mut self, samples: &mut [Iq]) {
        let call = with_trace(&self.tag, |trace| {
            trace.calls += 1;
            trace.calls
        });
        if call != self.call {
            return;
        }
        let at = self.at.min(samples.len() - 1);
        match self.what.as_str() {
            "nan" => samples[at].re = f64::NAN,
            "inf" => samples[at].im = f64::INFINITY,
            _ => panic!("test.bad was asked to panic"),
        }
    }

    fn memory(&self) -> usize {
        self.memory
    }
}

fn make_refuse(_: &serde_json::Value, _: StageContext) -> Result<Box<dyn Stage>, String> {
    Err("a3 must be a number".to_owned())
}

pub(super) fn test_stages() -> Vec<StageImpl> {
    let entry = |id: &str, make| StageImpl::new(id, "test", Make::Stage(make));
    vec![
        entry("test.recorder", make_recorder),
        entry("test.memory1", make_memory1),
        entry("test.memory5", make_memory5),
        entry("test.add", make_add),
        entry("test.bad", make_bad),
        entry("test.refuse", make_refuse),
    ]
}

/// A one-point `gain_table` that gives the factor `db`, `deg` whatever the channel's frequency and gain are.
fn gain_stage(db: f64, deg: f64) -> serde_json::Value {
    json!({ "model": "gain_table", "lookup": "nearest", "points": [{ "frequency_hz": 1e9, "gain_db": 0.0, "db": db, "deg": deg }] })
}

pub(super) fn recorder(tag: &str) -> serde_json::Value {
    json!({ "model": "test.recorder", "version": "test", "log": tag })
}

fn add_stage(c: f64) -> serde_json::Value {
    json!({ "model": "test.add", "version": "test", "c": c })
}

fn bad_stage(tag: &str, at: usize, what: &str, call: usize, memory: usize) -> serde_json::Value {
    json!({ "model": "test.bad", "version": "test", "log": tag, "at": at, "what": what, "call": call, "memory": memory })
}

fn model_stage(model: &str) -> serde_json::Value {
    json!({ "model": model, "version": "test" })
}

/// An `ideal` loopback of the radio `radio` with these transmit and receive chains on its channel 0.
fn staged(tx: Vec<serde_json::Value>, rx: Vec<serde_json::Value>) -> serde_json::Value {
    let mut environment = loopback(None);
    environment["sim.seed"] = json!(5);
    environment["sim.radios"] = json!({ "radio": { "tx": { "0": { "stages": tx } }, "rx": { "0": { "stages": rx } } } });
    environment
}

/// The radio of `environment` armed and started at tick 0, after one round at 0.
fn stage_rig(environment: serde_json::Value) -> (World, Radio) {
    let world = World::new(environment);
    let mut radio = prepare(&world, Options { stages: test_stages(), ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    step(&world, &mut [&mut radio], 0);
    (world, radio)
}

pub(super) fn clock_of(world: &World, id: &str, direction: &str) -> (i64, Rational) {
    let stream = rid(&format!("{id}/{direction}/s0"));
    let records = world.clocks.sample_clock_records();
    let record = records.iter().rev().find(|record| record.stream() == Some(&stream)).expect("the stream's clock record");
    (record.origin.ticks_in(ROOT).unwrap(), record.root_ticks_per_tick)
}

pub(super) fn switch_burst(radio: &Radio, world: &World, waveform: InputRef, at: i64) -> Action {
    let mut action = burst(radio, world, waveform, at, true);
    if let Action::TxBurst { metadata, .. } = &mut action {
        metadata.insert(key("radio.tx.start"), Value::Scalar(Scalar::from("switch")));
    }
    action
}

/// One stage as the reference writes it: the factor of `gain_table` (the order of its product as brief §1 (A) 5), or `Add`.
#[derive(Clone, Copy)]
enum Op {
    Gain(f64, f64),
    Add(f64),
}

impl Op {
    fn json(self) -> serde_json::Value {
        match self {
            Op::Gain(db, deg) => gain_stage(db, deg),
            Op::Add(c) => add_stage(c),
        }
    }

    fn apply(self, (re, im): (f64, f64)) -> (f64, f64) {
        match self {
            Op::Gain(db, deg) => {
                let amplitude = 10f64.powf(db / 20.0);
                let angle = deg * std::f64::consts::PI / 180.0;
                let (g_re, g_im) = (amplitude * angle.cos(), amplitude * angle.sin());
                (re * g_re - im * g_im, re * g_im + im * g_re)
            }
            Op::Add(c) => (re + c, im),
        }
    }
}

fn chain(ops: &[Op], start: (f64, f64)) -> (f64, f64) {
    ops.iter().fold(start, |value, op| op.apply(value))
}

/// What the loopback receives for the transmitted sample `x` after the transmit chain (rounded to `f32`), the radiated gain `gain_db`, and the receive chain (MR-32, MR-35).
fn heard(x: (f32, f32), tx: &[Op], gain_db: f64, rx: &[Op]) -> (f32, f32) {
    let sent = chain(tx, (f64::from(x.0), f64::from(x.1)));
    let sent = (sent.0 as f32, sent.1 as f32);
    let amplitude = 10f64.powf(gain_db / 20.0);
    let at_antenna = (amplitude * f64::from(sent.0), amplitude * f64::from(sent.1));
    let received = chain(rx, at_antenna);
    (wire(received.0), wire(received.1))
}

/// Runs one burst of `samples` at sample 1 000 to the end of the sixth millisecond and returns what the radio received.
fn loopback_burst(world: &World, radio: &mut Radio, samples: &[(f32, f32)]) -> Vec<(i64, f32, f32)> {
    let waveform = world.waveform(samples);
    radio.push(burst(radio, world, waveform, 1_000, false));
    step(world, &mut [&mut *radio], 0);
    step(world, &mut [&mut *radio], 6_000_001);
    radio.received(0)
}

fn assert_heard(received: &[(i64, f32, f32)], samples: &[(f32, f32)], tx: &[Op], rx: &[Op], what: &str) {
    assert_eq!(received.len(), 6_000, "{what}");
    for (k, re, im) in received {
        let expected = if (1_000..1_000 + samples.len() as i64).contains(k) { heard(samples[(*k - 1_000) as usize], tx, 0.0, rx) } else { heard((0.0, 0.0), &[], 0.0, rx) };
        assert_eq!((re.to_bits(), im.to_bits()), (expected.0.to_bits(), expected.1.to_bits()), "{what}: sample {k}");
    }
}

#[test]
fn s1a_g1_g2_gain_tables_scale_the_loopback() {
    let samples = ramp(64);
    let cases: [(&str, Vec<Op>, Vec<Op>); 3] =
        [("transmit only", vec![Op::Gain(-6.0, 30.0)], vec![]), ("receive only", vec![], vec![Op::Gain(2.0, -170.0)]), ("both", vec![Op::Gain(-6.0, 30.0)], vec![Op::Gain(2.0, -170.0)])];
    for (what, tx, rx) in cases {
        let (world, mut radio) = stage_rig(staged(tx.iter().map(|op| op.json()).collect(), rx.iter().map(|op| op.json()).collect()));
        let received = loopback_burst(&world, &mut radio, &samples);
        assert_heard(&received, &samples, &tx, &rx, what);
        assert!(received.iter().any(|(_, re, im)| *re != 0.0 || *im != 0.0), "{what}: the burst is heard");
    }
    // The order of a chain matters: Add then gain differs from gain then Add, on each side.
    let a = [Op::Add(0.25), Op::Gain(-6.0, 30.0)];
    let b = [Op::Gain(-6.0, 30.0), Op::Add(0.25)];
    for side in ["transmit", "receive"] {
        let run = |ops: &[Op]| {
            let json: Vec<_> = ops.iter().map(|op| op.json()).collect();
            let (tx, rx): (Vec<_>, Vec<_>) = if side == "transmit" { (json, vec![]) } else { (vec![], json) };
            let (world, mut radio) = stage_rig(staged(tx, rx));
            loopback_burst(&world, &mut radio, &samples)
        };
        let (first, second) = (run(&a), run(&b));
        let (tx_a, rx_a, tx_b, rx_b): (&[Op], &[Op], &[Op], &[Op]) = if side == "transmit" { (&a, &[], &b, &[]) } else { (&[], &a, &[], &b) };
        assert_heard(&first, &samples, tx_a, rx_a, &format!("{side} Add then gain"));
        assert_heard(&second, &samples, tx_b, rx_b, &format!("{side} gain then Add"));
        assert_ne!(first, second, "{side}: the order of the stages changes the signal");
    }
}

#[test]
fn s1a_w1b_the_stages_reach_their_own_radio_and_channel() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [
            { "tx": "a", "tx_channel": 1, "rx": "a", "rx_channel": 1, "gain_db": 0.0 },
            { "tx": "b", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 },
        ] },
        "sim.radios": {
            "a": {
                "tx": { "1": { "tx_delay_samples": { "1000000": 37 }, "stages": [gain_stage(-6.0, 0.0), recorder("w1b-a-tx")] } },
                "rx": { "1": { "rx_delay_samples": { "1000000": 5 }, "stages": [gain_stage(0.0, 90.0), recorder("w1b-a-rx")] } },
            },
            "b": {
                "tx": { "0": { "tx_delay_samples": { "1000000": 11 }, "stages": [gain_stage(3.0, 0.0), recorder("w1b-b-tx")] } },
                "rx": { "0": { "rx_delay_samples": { "1000000": 3 }, "stages": [gain_stage(0.0, -90.0), recorder("w1b-b-rx")] } },
            },
        }
    });
    let world = World::new(environment);
    let a_constraints =
        [("radio.tx.c0.stream", eq(Scalar::from(-1))), ("radio.tx.c1.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(-1))), ("radio.rx.c1.stream", eq(Scalar::from(0)))];
    let b_constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(0)))];
    let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", constraints: &a_constraints, stages: test_stages(), ..Options::default() }).unwrap();
    let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", constraints: &b_constraints, stages: test_stages(), ..Options::default() }).unwrap();
    for radio in [&mut a, &mut b] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut a, &mut b], 0);
    let samples = ramp(16);
    let waveform = world.waveform(&samples);
    a.push(burst(&a, &world, waveform.clone(), 100, false));
    b.push(burst(&b, &world, waveform, 200, false));
    step(&world, &mut [&mut a, &mut b], 0);
    run_to(&world, &mut [&mut a, &mut b], 4_000_000);
    let received_a = a.received(0);
    let received_b = b.received(0);
    for (n, sample) in samples.iter().enumerate() {
        let at_a = received_a.iter().find(|(k, _, _)| *k == 100 + 37 + 5 + n as i64).unwrap();
        let want_a = heard(*sample, &[Op::Gain(-6.0, 0.0)], 0.0, &[Op::Gain(0.0, 90.0)]);
        assert_eq!((at_a.1.to_bits(), at_a.2.to_bits()), (want_a.0.to_bits(), want_a.1.to_bits()), "a, sample {n}: its own coefficients and delays");
        let at_b = received_b.iter().find(|(k, _, _)| *k == 200 + 11 + 3 + n as i64).unwrap();
        let want_b = heard(*sample, &[Op::Gain(3.0, 0.0)], 0.0, &[Op::Gain(0.0, -90.0)]);
        assert_eq!((at_b.1.to_bits(), at_b.2.to_bits()), (want_b.0.to_bits(), want_b.1.to_bits()), "b, sample {n}: its own coefficients and delays");
    }
    let place = |radio: &str, direction, channel| Place::new(Ident::parse(radio).unwrap(), direction, channel);
    // A transmit stage is made once at prepare (to refuse early) and once for the burst; every instance sits at its own place.
    for (tag, expected) in
        [("w1b-a-tx", place("a", Direction::Tx, 1)), ("w1b-a-rx", place("a", Direction::Rx, 1)), ("w1b-b-tx", place("b", Direction::Tx, 0)), ("w1b-b-rx", place("b", Direction::Rx, 0))]
    {
        let places = trace(tag).places;
        assert!(!places.is_empty() && places.iter().all(|(_, place)| *place == expected), "{tag}: {places:?}");
        assert!(!trace(tag).begins.is_empty(), "{tag}: its stage began");
    }
    // SE-6: a receive stage draws from `sim.stage/<radio>/rx/<c>/<i>`.
    assert_eq!(trace("w1b-a-rx").first_draws, [(0, SimRng::new(5, "sim.stage/a/rx/1/1").next_u64())]);
    assert_eq!(trace("w1b-b-rx").first_draws, [(0, SimRng::new(5, "sim.stage/b/rx/0/1").next_u64())]);
}

/// A `linear` table over the gains 0 and 20 dB (one frequency, 1 GHz, the `ideal` default) whose factor differs by gain: 0 dB gives −2 dB and 10°, 20 dB gives −6 dB and 50°.
fn counting_stage() -> serde_json::Value {
    json!({ "model": "gain_table", "lookup": "linear", "points": [
        { "frequency_hz": 1e9, "gain_db": 0.0, "db": -2.0, "deg": 10.0 },
        { "frequency_hz": 1e9, "gain_db": 20.0, "db": -6.0, "deg": 50.0 },
    ] })
}

fn update_tx_gain(gain: f64) -> Action {
    update_tx_gain_on(0, gain)
}

fn update_tx_gain_on(channel: usize, gain: f64) -> Action {
    Action::UpdateParameter { target: tgt("mock"), key: key(&format!("radio.tx.c{channel}.gain_db")), value: Value::num(gain).unwrap(), class: UpdateClass::Cold, at: None }
}

#[test]
fn s1a_g3_lookups_are_counted_once_per_burst_and_per_start() {
    // Transmit: the bursts at 10, 0 and 30 dB on a table over 0 and 20 dB are Interpolated, Exact and Outside; each burst takes the factor of its own gain (the end value outside).
    for lookup in ["linear", "nearest"] {
        let mut table = counting_stage();
        table["lookup"] = json!(lookup);
        let (world, mut radio) = stage_rig(staged(vec![table], vec![]));
        let samples = ramp(16);
        let factors = |gain: f64| -> (f64, f64) {
            match (lookup, gain as i64) {
                ("linear", 10) => (-4.0, 30.0),
                ("nearest", 10) => (-2.0, 10.0), // an equal distance takes the smaller grid value
                (_, 0) => (-2.0, 10.0),
                _ => (-6.0, 50.0),
            }
        };
        let mut now = 0;
        let mut starts = Vec::new();
        for (index, gain) in [10.0, 0.0, 30.0].into_iter().enumerate() {
            let start = 1_000 + 500 * index as i64;
            if index > 0 || gain != 0.0 {
                radio.push(update_tx_gain(gain));
            }
            let waveform = world.waveform(&samples);
            radio.push(burst(&radio, &world, waveform, start, false));
            starts.push((start, gain));
            step(&world, &mut [&mut radio], now);
            now = (start + 17) * 1_000;
        }
        step(&world, &mut [&mut radio], 6_000_001);
        let received = radio.received(0);
        for (start, gain) in starts {
            let (db, deg) = factors(gain);
            for (n, sample) in samples.iter().enumerate() {
                let (_, re, im) = received.iter().find(|(k, _, _)| *k == start + n as i64).unwrap();
                let want = heard(*sample, &[Op::Gain(db, deg)], gain, &[]);
                assert_eq!((re.to_bits(), im.to_bits()), (want.0.to_bits(), want.1.to_bits()), "{lookup}: gain {gain}, sample {n}");
            }
        }
        let stats = radio.section("stats");
        assert_eq!((stats["impairment_interpolated"].as_u64(), stats["impairment_outside"].as_u64()), (Some(1), Some(1)), "{lookup}: one burst between the grid values, one outside, one exact");
    }

    // Two channels in one burst count twice; a refused burst counts nothing; a Stop that cancels a booking leaves its count.
    let mut environment = loopback(None);
    environment["sim.radios"] = json!({ "radio": { "tx": { "0": { "stages": [counting_stage()] }, "1": { "stages": [counting_stage()] } } } });
    let world = World::new(environment);
    let both = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(0)))];
    let mut radio = prepare(&world, Options { constraints: &both, stages: test_stages(), ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    step(&world, &mut [&mut radio], 0);
    radio.push(update_tx_gain(10.0));
    radio.push(update_tx_gain_on(1, 10.0));
    let two_channels: Vec<(f32, f32)> = ramp(32);
    radio.push(burst(&radio, &world, world.waveform(&two_channels), 1_000, false));
    step(&world, &mut [&mut radio], 0);
    assert_eq!(radio.section("stats")["impairment_interpolated"], 2, "two channels of one burst count twice");
    // The same stream's gain is busy while the first burst is booked (RM-21), so the next booking at gain 10 overlaps the first and is refused.
    radio.push(burst(&radio, &world, world.waveform(&two_channels), 1_004, false));
    step(&world, &mut [&mut radio], 0);
    assert_eq!(radio.section("rejected").as_array().unwrap().len(), 1, "{}", radio.section("rejected"));
    assert_eq!(radio.section("stats")["impairment_interpolated"], 2, "a refused burst counts nothing");
    // A Stop that cancels a later booking does not take its count back.
    radio.push(burst(&radio, &world, world.waveform(&two_channels), 5_000, false));
    step(&world, &mut [&mut radio], 0);
    assert_eq!(radio.section("stats")["impairment_interpolated"], 4);
    radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    step(&world, &mut [&mut radio], 100_000);
    let cancelled = radio.section("rejected").as_array().unwrap().iter().filter(|row| row["reason"].as_str().is_some_and(|reason| reason.starts_with("MR-25"))).count();
    assert!(cancelled >= 1, "the Stop cancelled the booking: {}", radio.section("rejected"));
    assert_eq!(radio.section("stats")["impairment_interpolated"], 4, "a cancelled booking stays counted");
}

#[test]
fn s1a_g3_a_receive_start_counts_once_and_an_overflow_counts_nothing() {
    // x3xx at 1 MS/s: the receive gain 10 dB between the table's 0 and 20 dB is Interpolated at the start; blocks, an overflow's restart count nothing; a restart counts once more.
    const T0: i64 = 2_000_000_000;
    let mut environment = json!({
        "sim.seed": 3,
        "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] },
        "sim.faults": [{ "at_ns": 5_000_000, "fault": "rx_overflow", "target": "radio" }],
    });
    environment["sim.radios"] = json!({ "radio": { "rx": { "0": { "stages": [counting_stage()] } } } });
    let world = World::new(environment);
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
        ("radio.rx.c0.gain_db", eq(Scalar::try_from(10.0).unwrap())),
        ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1e9).unwrap())),
    ];
    let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, stages: test_stages(), ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, T0))).unwrap();
    step(&world, &mut [&mut radio], T0);
    step(&world, &mut [&mut radio], T0 + 8_000_000);
    assert_eq!(radio.section("stats")["impairment_interpolated"], 1, "several blocks, one start");
    step(&world, &mut [&mut radio], T0 + 300_000_000);
    assert!(radio.section("faults").as_array().unwrap().iter().any(|row| row["applied"] == true), "the overflow was applied: {}", radio.section("faults"));
    assert_eq!(radio.section("stats")["impairment_interpolated"], 1, "an overflow's restart is not a start");
    radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    radio.push(Action::Command { target: tgt("mock/rx/s0"), ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params: BTreeMap::new(), at: None });
    step(&world, &mut [&mut radio], T0 + 300_000_000);
    step(&world, &mut [&mut radio], T0 + 320_000_000);
    assert_eq!(radio.section("stats")["impairment_interpolated"], 2, "a restart is a start");
    assert_eq!(radio.section("stats")["impairment_outside"], 0);
}

#[test]
fn s1a_b1_each_burst_begins_fresh() {
    let (world, mut radio) = stage_rig(staged(vec![model_stage("test.memory1"), recorder("b1")], vec![]));
    let samples = ramp(8);
    for start in [1_000, 2_000, 3_000] {
        let waveform = world.waveform(&samples);
        radio.push(burst(&radio, &world, waveform, start, false));
    }
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 6_000_001);
    let received = radio.received(0);
    for start in [1_000, 2_000, 3_000] {
        for (n, sample) in samples.iter().enumerate() {
            // Memory1 has no tail of an earlier burst: sample 0 is x[0] alone.
            let y =
                if n == 0 { (f64::from(sample.0), f64::from(sample.1)) } else { (f64::from(sample.0) + 0.5 * f64::from(samples[n - 1].0), f64::from(sample.1) + 0.5 * f64::from(samples[n - 1].1)) };
            let want = (wire(f64::from(y.0 as f32)), wire(f64::from(y.1 as f32)));
            let (_, re, im) = received.iter().find(|(k, _, _)| *k == start + n as i64).unwrap();
            assert_eq!((re.to_bits(), im.to_bits()), (want.0.to_bits(), want.1.to_bits()), "burst {start}, sample {n}");
        }
    }
    let begins = trace("b1").begins;
    assert_eq!(begins.len(), 3, "one begin for each burst: {begins:?}");
    assert!(begins.iter().all(|begin| begin.why == Why::Burst));
    let mut instances: Vec<usize> = begins.iter().map(|begin| begin.instance).collect();
    instances.dedup();
    assert_eq!(instances.len(), 3, "a new instance for each burst: {begins:?}");
}

#[test]
fn s1a_b2_a_repeat_saves_the_steady_period() {
    // A repeat of L = 4 samples through a memory of 5: the saved period is the steady one, y[j] = x[j] + x[(j − 5) mod 4], from the first period on.
    let (world, mut radio) = stage_rig(staged(vec![model_stage("test.memory5"), recorder("b2")], vec![]));
    let samples = ramp(4);
    let waveform = world.waveform(&samples);
    radio.push(burst(&radio, &world, waveform, 1_000, true));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 4_000_001);
    let received = radio.received(0);
    for k in 1_000..1_040_i64 {
        let j = ((k - 1_000) % 4) as usize;
        let older = samples[(j + 4 - 5 % 4) % 4];
        let y = (f64::from(samples[j].0) + f64::from(older.0), f64::from(samples[j].1) + f64::from(older.1));
        let want = (wire(f64::from(y.0 as f32)), wire(f64::from(y.1 as f32)));
        let (_, re, im) = received.iter().find(|(at, _, _)| *at == k).unwrap();
        assert_eq!((re.to_bits(), im.to_bits()), (want.0.to_bits(), want.1.to_bits()), "sample {k}");
    }
    let calls: Vec<usize> = trace("b2").processed.iter().filter(|(instance, _)| *instance > 0).map(|(_, len)| *len).collect();
    assert_eq!(calls, [4, 4, 4], "P = ceil(5 / 4) + 1 = 3 periods of L = 4 are run");

    // A chain with no memory runs the period once.
    let (world, mut radio) = stage_rig(staged(vec![recorder("b2-once")], vec![]));
    let waveform = world.waveform(&samples);
    radio.push(burst(&radio, &world, waveform, 1_000, true));
    step(&world, &mut [&mut radio], 0);
    let calls: Vec<usize> = trace("b2-once").processed.iter().filter(|(instance, _)| *instance > 0).map(|(_, len)| *len).collect();
    assert_eq!(calls, [4], "M = 0 runs one period");
}

#[test]
fn s1a_b6_a_long_burst_is_processed_in_chunks_alike() {
    // 150 000 samples cross the chunk size (65 536) twice; the state crosses the chunk edges.
    let samples: Vec<(f32, f32)> = (0..150_000).map(|n| (d(((n % 997) as i16 - 400) * 5), d((((n * 7) % 991) as i16 - 300) * 5))).collect();
    let (world, mut radio) = stage_rig(staged(vec![model_stage("test.memory1")], vec![]));
    let waveform = world.waveform(&samples);
    radio.push(burst(&radio, &world, waveform, 1_000, false));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 152_001_000);
    let received = radio.received(0);
    for n in [0usize, 1, 65_535, 65_536, 65_537, 131_071, 131_072, 131_073, 149_999] {
        let y = if n == 0 {
            (f64::from(samples[0].0), f64::from(samples[0].1))
        } else {
            (f64::from(samples[n].0) + 0.5 * f64::from(samples[n - 1].0), f64::from(samples[n].1) + 0.5 * f64::from(samples[n - 1].1))
        };
        let want = (wire(f64::from(y.0 as f32)), wire(f64::from(y.1 as f32)));
        let (_, re, im) = received.iter().find(|(k, _, _)| *k == 1_000 + n as i64).unwrap();
        assert_eq!((re.to_bits(), im.to_bits()), (want.0.to_bits(), want.1.to_bits()), "sample {n} of one long array");
    }
}

#[test]
fn s1a_a_stage_make_refusal_is_mr_44_at_prepare() {
    let refused = |direction: &str| {
        let mut environment = loopback(None);
        environment["sim.radios"] = json!({ "radio": { direction: { "0": { "stages": [model_stage("test.refuse")] } } } });
        let world = World::new(environment);
        let result = prepare(&world, Options { stages: test_stages(), ..Options::default() });
        (result.err().map(|error| error.message), world)
    };
    for direction in ["tx", "rx"] {
        let (message, world) = refused(direction);
        assert_eq!(message.as_deref(), Some(format!("MR-44: sim.radios.radio.{direction}.0.stages[0] (test.refuse): a3 must be a number").as_str()));
        assert!(!world.medium.has_joined(&Ident::parse("radio").unwrap()), "{direction}: a refused prepare leaves the medium unjoined");
    }
}

#[test]
fn s1a_b3_a_reservation_begins_its_stages_with_its_own_values() {
    let (world, mut radio) = stage_rig(staged(vec![recorder("b3")], vec![]));
    let (origin, ratio) = clock_of(&world, "mock", "tx");
    let samples = ramp(16);
    // An empty stream's gain change is what the next burst takes: its stages begin with 20 dB, in the round that reserves it (the burst itself starts at tick 1 000 000).
    radio.push(update_tx_gain(20.0));
    radio.push(burst(&radio, &world, world.waveform(&samples), 1_000, false));
    step(&world, &mut [&mut radio], 0);
    let begins = trace("b3").begins;
    assert_eq!(begins.len(), 1, "the begin is written when the burst is reserved: {begins:?}");
    assert_eq!(begins[0].why, Why::Burst);
    assert_eq!(begins[0].at, RootInstant::of_sample(origin, ratio, 1_000), "the instant of the burst's first sample, not the clock's origin");
    assert_eq!((begins[0].frequency_hz, begins[0].gain_db), (1e9, 20.0));
    assert_eq!(begins[0].rate, Rational::new(1_000_000, 1).unwrap());

    // A burst that overlaps the booking is refused at the book, after its stage ran once: nothing is kept of it.
    radio.push(burst(&radio, &world, world.waveform(&samples), 1_004, false));
    step(&world, &mut [&mut radio], 0);
    assert_eq!(trace("b3").begins.len(), 2, "the refused burst's stage was called once");
    let rejected = radio.section("rejected");
    assert_eq!(rejected.as_array().unwrap().len(), 1, "{rejected}");
    assert!(rejected[0]["reason"].as_str().unwrap().starts_with("MR-16"), "{rejected}");
    assert_eq!(radio.mock.retained().segments, 1, "only the first burst has a segment");

    // A switch with no repeat playing is refused at the book as well; it too ran its stage once.
    radio.push(switch_burst(&radio, &world, world.waveform(&samples), 2_000));
    step(&world, &mut [&mut radio], 0);
    assert_eq!(trace("b3").begins.len(), 3);
    assert_eq!(radio.section("rejected").as_array().unwrap().len(), 2);
    assert_eq!(radio.section("rejected")[1]["reason"], "MR-16: a repeat switch needs a playing repeat and no pending switch");
    assert_eq!(radio.section("switches"), json!([]));
    assert_eq!(radio.mock.retained().segments, 1);
    assert_eq!(radio.section("stats")["impairment_outside"], 0);
}

#[test]
fn s1a_b3_a_switch_begins_a_new_instance_at_its_boundary() {
    let (world, mut radio) = stage_rig(staged(vec![recorder("b3-switch")], vec![]));
    let (origin, ratio) = clock_of(&world, "mock", "tx");
    let samples = ramp(16);
    radio.push(burst(&radio, &world, world.waveform(&samples), 1_000, true));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 3_000_000);
    radio.push(switch_burst(&radio, &world, world.waveform(&samples), 3_000));
    step(&world, &mut [&mut radio], 3_000_000);
    step(&world, &mut [&mut radio], 6_000_000);
    let row = radio.section("switches")[0].clone();
    let boundary = row["boundary"].as_i64().expect("the switch's boundary sample");
    let begins = trace("b3-switch").begins;
    assert_eq!(begins.len(), 2, "{begins:?}");
    assert_ne!(begins[0].instance, begins[1].instance, "the switch's burst is a new instance");
    assert_eq!(begins[1].at, RootInstant::of_sample(origin, ratio, boundary), "its begin is at the boundary's sample");
    assert_eq!((begins[0].why, begins[1].why), (Why::Burst, Why::Burst));
}

#[test]
fn s1a_b3_a_burst_stage_draws_from_its_own_origin_stream() {
    // SE-6: `sim.stage/<radio>/tx/<c>/<i>/<origin>`, origin the label of the burst's first sample; a burst refused between two bursts does not change the next one's draws.
    let draws = |tag: &str, refused_between: bool| {
        let (world, mut radio) = stage_rig(staged(vec![recorder(tag)], vec![]));
        let (origin, ratio) = clock_of(&world, "mock", "tx");
        let samples = ramp(16);
        radio.push(burst(&radio, &world, world.waveform(&samples), 1_000, false));
        if refused_between {
            radio.push(burst(&radio, &world, world.waveform(&samples), 1_004, false));
        }
        radio.push(burst(&radio, &world, world.waveform(&samples), 3_000, false));
        step(&world, &mut [&mut radio], 0);
        let trace = trace(tag);
        let draw_at = |label: i64| {
            let begin = trace.begins.iter().find(|begin| begin.at == RootInstant::of_sample(origin, ratio, label)).expect("a begin at the label");
            trace.first_draws.iter().find(|(instance, _)| *instance == begin.instance).expect("the instance's draw").1
        };
        (draw_at(1_000), draw_at(3_000), radio.section("rejected").as_array().unwrap().len())
    };
    let first = SimRng::new(5, "sim.stage/radio/tx/0/0/1000").next_u64();
    let second = SimRng::new(5, "sim.stage/radio/tx/0/0/3000").next_u64();
    assert_ne!(first, second);
    assert_eq!(draws("b3-rng-plain", false), (first, second, 0));
    assert_eq!(draws("b3-rng-refused", true), (first, second, 1), "an overlapped burst in between leaves the draws alone");
}

/// An x3xx radio at 1 MS/s (D = 200) with `tx` and `rx` as its chains and these faults (ns after the Run starts), started at `s4a::T0` and stepped to the first block's end.
fn x3_rig(tx: Vec<serde_json::Value>, rx: Vec<serde_json::Value>, faults: serde_json::Value, limit: Option<usize>) -> (World, Radio) {
    let (world, mut radio) = x3_unstepped(tx, rx, faults, limit);
    step(&world, &mut [&mut radio], s4a::T0);
    (world, radio)
}

/// The same rig armed and started, with no round run yet (the synchronization at 2 s is still ahead).
fn x3_unstepped(tx: Vec<serde_json::Value>, rx: Vec<serde_json::Value>, faults: serde_json::Value, limit: Option<usize>) -> (World, Radio) {
    let mut environment = json!({
        "sim.seed": 3,
        "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] },
        "sim.faults": faults,
    });
    environment["sim.radios"] = json!({ "radio": { "tx": { "0": { "stages": tx } }, "rx": { "0": { "stages": rx } } } });
    let world = World::new(environment);
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap())), s4a::rx_rate(200)];
    let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, selector: &s4a::ten_gbe(), stages: test_stages(), ..Options::default() }).unwrap();
    *radio.link.limit.lock().unwrap() = limit;
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, s4a::T0))).unwrap();
    (world, radio)
}

#[test]
fn s1a_b4_receive_begins_follow_the_blocks() {
    let t0 = s4a::T0;
    let whys = |tag: &str| trace(tag).begins.iter().map(|begin| begin.why).collect::<Vec<_>>();
    // A start, then an overflow's restart after the fault's gap (an Overrun at the block that carries the gap), or a sequence error (a Gap).
    for (tag, fault, expected) in [("b4-overrun", "rx_overflow", Why::Overrun), ("b4-gap", "rx_sequence_error", Why::Gap)] {
        let (world, mut radio) = x3_rig(vec![], vec![add_stage(0.25), recorder(tag)], json!([{ "at_ns": 5_000_000, "fault": fault, "target": "radio" }]), None);
        step(&world, &mut [&mut radio], t0 + s4a::gap_ns() + 40_000_000);
        let got = s4a::blocks(&radio, &world);
        let flag = if expected == Why::Overrun { BlockFlags::RESTARTED } else { BlockFlags::SEQ_DISCONTINUITY };
        let after = got.iter().find(|block| block.flags.bits() & flag.bits() != 0).expect("the block that carries the gap");
        let (origin, ratio) = clock_of(&world, "mock", "rx");
        let begins = trace(tag).begins;
        assert_eq!(whys(tag), [Why::Start, expected], "{tag}: {begins:?}");
        assert_eq!(begins[0].at, RootInstant::of_sample(origin, ratio, 0), "{tag}: a start begins at the first sample");
        assert_eq!(begins[1].at, RootInstant::of_sample(origin, ratio, after.first), "{tag}: the later begin is at the first sample of the block after the gap");
        assert_eq!(begins[1].rate, Rational::new(1_000_000, 1).unwrap());
        // MR-35: the head after an overrun's restart is exact zero whatever the stage adds; the signal after it carries the stage's offset.
        if expected == Why::Overrun {
            let head = 24;
            assert!(after.samples[..head].iter().all(|(re, im)| re.to_bits() == 0 && im.to_bits() == 0), "the head is zero");
            assert!(after.samples[head].0 > 0.2, "the stage's offset follows the head");
        }
        // Every sample the Mock computed reached the stage: the published ones and the discarded ones, never the gap's.
        let processed: usize = trace(tag).processed.iter().map(|(_, len)| len).sum();
        assert_eq!(processed as u64, radio.section("stats")["rx_samples"].as_u64().unwrap(), "{tag}: the stage saw each published sample once");
    }

    // An overflow and a sequence error in the same gap make one begin, the stronger.
    let (world, mut radio) = x3_rig(
        vec![],
        vec![recorder("b4-both")],
        json!([{ "at_ns": 5_000_000, "fault": "rx_overflow", "target": "radio" }, { "at_ns": 5_001_000, "fault": "rx_sequence_error", "target": "radio" }]),
        None,
    );
    step(&world, &mut [&mut radio], t0 + s4a::gap_ns() + 40_000_000);
    assert_eq!(whys("b4-both"), [Why::Start, Why::Overrun], "one begin for one gap, with the stronger reason");

    // A fault before the first block makes the Start only (a fault is not a second reason).
    let (world, mut radio) = x3_rig(vec![], vec![recorder("b4-early")], json!([{ "at_ns": 0, "fault": "rx_sequence_error", "target": "radio" }]), None);
    step(&world, &mut [&mut radio], t0 + 10_000_000);
    assert_eq!(whys("b4-early"), [Why::Start]);
    assert_eq!(radio.section("faults")[0]["applied"], true, "the fault was applied, and added no begin");

    // A sequence error and then an overflow in one gap: the stronger reason is kept, not the first.
    let (world, mut radio) = x3_rig(
        vec![],
        vec![recorder("b4-gap-over")],
        json!([{ "at_ns": 5_000_000, "fault": "rx_sequence_error", "target": "radio" }, { "at_ns": 5_001_000, "fault": "rx_overflow", "target": "radio" }]),
        None,
    );
    step(&world, &mut [&mut radio], t0 + s4a::gap_ns() + 40_000_000);
    assert_eq!(whys("b4-gap-over"), [Why::Start, Why::Overrun]);

    // A restart (Stop, then start_rx) is a Start, and counts as one.
    let (world, mut radio) = x3_rig(vec![], vec![recorder("b4-restart")], json!([]), None);
    step(&world, &mut [&mut radio], t0 + 6_000_000);
    radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    radio.push(s4a::update("radio.rx.c0.gain_db", 3.0));
    radio.push(s4a::start_rx(None));
    step(&world, &mut [&mut radio], t0 + 6_000_000);
    step(&world, &mut [&mut radio], t0 + 80_000_000);
    assert_eq!(whys("b4-restart"), [Why::Start, Why::Start]);
    let begins = trace("b4-restart").begins;
    assert_eq!(
        (begins[1].gain_db, begins[1].frequency_hz, begins[1].rate),
        (3.0, begins[0].frequency_hz, Rational::new(1_000_000, 1).unwrap()),
        "the restart begins with its retuned values: {begins:?}"
    );
    assert_ne!(begins[0].gain_db, 3.0);
    // One instance for the Run, drawing from the receive channel's own stream.
    assert!(begins.iter().all(|begin| begin.instance == 0), "{begins:?}");
    assert_eq!(trace("b4-restart").first_draws, [(0, SimRng::new(3, "sim.stage/radio/rx/0/0").next_u64())]);

    // A full link discards blocks: no begin, and the state goes on (the stage sees the discarded samples too).
    let (world, mut radio) = x3_rig(vec![], vec![add_stage(0.5), model_stage("test.memory1"), recorder("b4-discard")], json!([]), Some(1));
    step(&world, &mut [&mut radio], t0 + 9_000_000);
    *radio.link.limit.lock().unwrap() = None;
    step(&world, &mut [&mut radio], t0 + 12_000_000);
    assert_eq!(whys("b4-discard"), [Why::Start], "a discard is no begin");
    // The state went on through the discarded blocks: the first sample after them is x + 0.5 x, not the fresh x alone.
    let got = s4a::blocks(&radio, &world);
    let after = got.iter().find(|block| block.flags.bits() & BlockFlags::GAP_BEFORE.bits() != 0).expect("the block after the discards");
    assert!((after.samples[0].0 - 0.75).abs() < 1e-4, "memory carried over the discard: {:?}", after.samples[0]);
    let stats = radio.section("stats");
    let discarded = stats[ezsdr_radio::rx_link::DISCARDED_STAT].as_u64().expect("blocks were discarded");
    assert!(discarded > 0);
    let processed: usize = trace("b4-discard").processed.iter().map(|(_, len)| len).sum();
    assert_eq!(processed as u64, stats["rx_samples"].as_u64().unwrap() + discarded, "the stage saw the discarded samples as well");
}

fn failed_with(result: Result<ezsdr_kernel::module_api::StepOutcome, ModuleError>, text: &str) {
    match result {
        Err(error) => assert_eq!(error.message, text),
        Ok(outcome) => panic!("the step should have failed with {text:?}: {outcome:?}"),
    }
}

fn tx_text(index: usize, model: &str) -> String {
    format!("MR-44: sim.radios.radio.tx.0.stages[{index}] ({model}) gave a non-finite sample")
}

/// One burst at 1 000 on an ideal rig, stepped to the booking round.
fn book_and_step(world: &World, radio: &mut Radio, samples: &[(f32, f32)], repeat: bool) -> Result<ezsdr_kernel::module_api::StepOutcome, ModuleError> {
    radio.push(burst(radio, world, world.waveform(samples), 1_000, repeat));
    try_step(world, radio, 0)
}

#[test]
fn s1a_b5_a_non_finite_output_fails_the_step() {
    let samples = ramp(200);
    // (1) A NaN names the stage; nothing is booked (no segment, no burst record), and the latch stays: a TxBurst after it calls no stage, is refused, and receive publishes nothing more.
    let (world, mut radio) = stage_rig(staged(vec![bad_stage("b5-nan", 3, "nan", 1, 0)], vec![recorder("b5-nan-rx")]));
    try_step(&world, &mut radio, 2_500_000).unwrap();
    let published = trace("b5-nan-rx").processed.len();
    radio.push(burst(&radio, &world, world.waveform(&samples), 5_000, false));
    failed_with(try_step(&world, &mut radio, 2_500_000), &tx_text(0, "test.bad"));
    assert_eq!(radio.mock.retained().segments, 0, "a failed burst leaves no segment");
    assert_eq!(radio.section("bursts"), json!([]), "nor a burst record");
    radio.push(burst(&radio, &world, world.waveform(&samples), 5_000, false));
    try_step(&world, &mut radio, 2_600_000).expect("a later round does not fail again");
    assert_eq!(trace("b5-nan").calls, 1, "no stage is called after the failure");
    assert_eq!(radio.section("rejected")[0]["reason"], "MR-44: a stage or front end failed earlier in this Run; the radio takes no more Actions");
    assert_eq!(radio.mock.retained().segments, 0);
    try_step(&world, &mut radio, 4_500_000).unwrap();
    assert_eq!(trace("b5-nan-rx").processed.len(), published, "the latch is still set: nothing is published");

    // (2) The first stage that goes non-finite is named, not the last.
    let (world, mut radio) = stage_rig(staged(vec![bad_stage("b5-first", 0, "inf", 1, 0), add_stage(0.0)], vec![]));
    failed_with(book_and_step(&world, &mut radio, &samples, false), &tx_text(0, "test.bad"));

    // (3) Finite in f64 and infinite once cast to f32: two +400 dB tables make 1e40; the last stage is named.
    let (world, mut radio) = stage_rig(staged(vec![gain_stage(400.0, 0.0), gain_stage(400.0, 0.0)], vec![]));
    failed_with(book_and_step(&world, &mut radio, &samples, false), &tx_text(1, "gain_table"));

    // (4) A repeat's warm-up periods are checked too: L = 4, memory 5, so three periods run and the first is a warm-up.
    let four = ramp(4);
    let (world, mut radio) = stage_rig(staged(vec![bad_stage("b5-warm", 1, "nan", 1, 5)], vec![]));
    failed_with(book_and_step(&world, &mut radio, &four, true), &tx_text(0, "test.bad"));
    assert_eq!(trace("b5-warm").calls, 1);

    // (5) A switch that fails leaves the repeat as it was, and no switch row.
    let (world, mut radio) = stage_rig(staged(vec![bad_stage("b5-switch", 0, "nan", 2, 0)], vec![]));
    book_and_step(&world, &mut radio, &four, true).expect("the repeat's own call is the first");
    radio.push(switch_burst(&radio, &world, world.waveform(&four), 3_000));
    failed_with(try_step(&world, &mut radio, 0), &tx_text(0, "test.bad"));
    assert_eq!(radio.section("switches"), json!([]), "a failed switch is no switch");
    assert_eq!(radio.mock.retained().segments, 1, "the repeat's segment is as it was");
    assert_eq!(trace("b5-switch").calls, 2);

    // (6) After a transmit failure the Run can still be stopped (Ok), and no receive stage runs again.
    let (world, mut radio) = stage_rig(staged(vec![bad_stage("b5-stop", 0, "nan", 1, 0)], vec![recorder("b5-stop-rx")]));
    try_step(&world, &mut radio, 2_500_000).unwrap();
    let before = trace("b5-stop-rx").processed.len();
    assert!(before > 0, "the receive stage ran before the failure");
    radio.push(burst(&radio, &world, world.waveform(&samples), 5_000, false));
    failed_with(try_step(&world, &mut radio, 2_500_000), &tx_text(0, "test.bad"));
    // A block is due by now (its end is 4 ms): with the flag set the Stop's own `advance` publishes nothing, so the receive stage is not called.
    world.auth.advance_to(TimePoint::new(ROOT, 5_000_000)).unwrap();
    radio.mock.stop(StopMode::Abort).expect("a Stop after a failed step is Ok");
    assert_eq!(trace("b5-stop-rx").processed.len(), before, "the receive stage was not called after the failure");

    // (7) A burst before synchronization is refused first: its stage is not called, and the step is Ok.
    let (world, mut radio) = x3_unstepped(vec![bad_stage("b5-sync", 0, "nan", 1, 0)], vec![], json!([]), None);
    radio.push(burst(&radio, &world, world.waveform(&samples), 1_500_000, false));
    step(&world, &mut [&mut radio], 0);
    assert_eq!(trace("b5-sync").calls, 0);
    assert_eq!(radio.section("rejected")[0]["reason"], "MR-16: burst begins before synchronization");
}

fn rx_text(index: usize, model: &str) -> String {
    format!("MR-44: sim.radios.radio.rx.0.stages[{index}] ({model}) gave a non-finite sample")
}

/// The segment rows of the radio's receive stream (RM-43).
fn segment_rows(radio: &Radio) -> Vec<serde_json::Value> {
    radio.section("segments").as_array().cloned().unwrap_or_default().into_iter().filter(|row| row["direction"] == "rx").collect()
}

#[test]
fn s1a_b5b_a_failed_receive_never_calls_the_stage_again() {
    let t0 = s4a::T0;
    let block_ns = 2_000_000;
    // (1) The second block fails: the step fails, then Stop(Abort) is Ok, no stage is called again, and the segment row ends at the failed block's first sample.
    let (world, mut radio) = x3_rig(vec![], vec![bad_stage("b5b-1", 0, "nan", 2, 0), recorder("b5b-1-after")], json!([]), None);
    // A held transmit burst far ahead: the Abort cancels it (MR-25).
    radio.push(burst(&radio, &world, world.waveform(&ramp(16)), 2_050_000, false));
    failed_with(try_step(&world, &mut radio, t0 + 5 * block_ns), &rx_text(0, "test.bad"));
    assert_eq!(trace("b5b-1").calls, 2, "the second call failed");
    let published = trace("b5b-1-after").processed.len();
    radio.mock.stop(StopMode::Abort).expect("a Stop after a failed step is Ok");
    try_step(&world, &mut radio, t0 + 9 * block_ns).ok();
    assert_eq!(trace("b5b-1").calls, 2, "no stage is called after the failure");
    assert_eq!(trace("b5b-1-after").processed.len(), published);
    let first_failed = i64::from(2_000u32);
    let rows = segment_rows(&radio);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let (origin, ratio) = clock_of(&world, "mock", "rx");
    assert_eq!(rows[0]["ended_at"], serde_json::to_value(TimePoint::new(ROOT, origin + first_failed * 1_000)).unwrap(), "the row ends at the failed block's first sample (ratio {ratio:?}): {rows:?}");
    assert!(
        radio.section("rejected").as_array().unwrap().iter().any(|row| row["reason"].as_str().is_some_and(|reason| reason == ezsdr_radio::RUN_ENDED)),
        "the held transmit burst was cancelled by the Abort: {}",
        radio.section("rejected")
    );

    // (1') The first block fails: no segment row, and the clock record ends at its origin.
    let (world, mut radio) = x3_rig(vec![], vec![bad_stage("b5b-1p", 0, "nan", 1, 0)], json!([]), None);
    failed_with(try_step(&world, &mut radio, t0 + 5 * block_ns), &rx_text(0, "test.bad"));
    radio.mock.stop(StopMode::Abort).expect("Ok");
    assert!(segment_rows(&radio).is_empty(), "{:?}", segment_rows(&radio));
    let (origin, _) = clock_of(&world, "mock", "rx");
    let record = world.clocks.sample_clock_records().into_iter().rev().find(|record| record.stream() == Some(&rid("mock/rx/s0"))).expect("the receive clock was registered with the failed block");
    assert_eq!(record.ended_at.map(|end| end.ticks_in(ROOT).unwrap()), Some(origin), "its clock ends at its origin");

    // (2) The step fails; an orderly Stop after it is Ok, and the row ends at the Stop's cut.
    let (world, mut radio) = x3_rig(vec![], vec![bad_stage("b5b-2", 0, "nan", 2, 0)], json!([]), None);
    failed_with(try_step(&world, &mut radio, t0 + 5 * block_ns), &rx_text(0, "test.bad"));
    radio.mock.stop(StopMode::Orderly).expect("an orderly Stop after a failed step is Ok");
    let rows = segment_rows(&radio);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["ended_at"], serde_json::to_value(TimePoint::new(ROOT, t0 + 5 * block_ns)).unwrap(), "the Stop's cut: {rows:?}");
    assert_eq!(trace("b5b-2").calls, 2);

    // (5) After the failure nothing is queued: not a fault (relative to the Run's start, so at T0 + 50 ms, inside the restarted segment), not the planned start of the next segment.
    let (world, mut radio) = x3_rig(vec![], vec![bad_stage("b5b-5", 0, "nan", 2, 0)], json!([{ "at_ns": 50_000_000, "fault": "rx_overflow", "target": "radio" }]), None);
    try_step(&world, &mut radio, t0 + 3_000_000).unwrap();
    radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    radio.push(s4a::update("radio.rx.c0.gain_db", 3.0));
    radio.push(s4a::start_rx(Some(t0 + 40_000_000)));
    failed_with(try_step(&world, &mut radio, t0 + 3_000_000), &rx_text(0, "test.bad"));
    try_step(&world, &mut radio, t0 + 100_000_000).expect("a later round does nothing");
    radio.mock.stop(StopMode::Abort).expect("Ok");
    let rows = segment_rows(&radio);
    assert_eq!(rows.len(), 1, "no second segment began: {rows:?}");
    assert_eq!(rows[0]["ended_at"], serde_json::to_value(TimePoint::new(ROOT, t0 + 3_000_000)).unwrap(), "the line's cut, the planned Stop's: {rows:?}");
    let faults = radio.section("faults");
    assert_eq!((faults[0]["applied"].as_bool(), faults[0]["lost"].as_u64()), (Some(false), Some(0)), "{faults}");
    assert_eq!(radio.section("stats")["rx_stops_applied"], 1, "the planned Stop counts once");

    // (4) A stage that panics leaves the flag set: unwinding is caught by the caller, and no stage runs again.
    let (world, mut radio) = x3_rig(vec![], vec![bad_stage("b5b-4", 0, "panic", 1, 0)], json!([]), None);
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = try_step(&world, &mut radio, t0 + 5 * block_ns);
    }));
    assert!(unwound.is_err(), "the stage's panic unwinds");
    try_step(&world, &mut radio, t0 + 9 * block_ns).ok();
    assert_eq!(trace("b5b-4").calls, 1, "the stage is not called again after its panic");
}

/// What `failing_receiver_releases` leaves to look at.
struct Released {
    /// `Err` is a panic that unwound out of `stop`.
    result: std::thread::Result<Result<(), ModuleError>>,
    pinned: usize,
    after: usize,
    rows: Vec<serde_json::Value>,
    /// The second stream's stage calls before the Stop and after it (0, 0 when there is no second stream).
    other: (usize, usize),
}

/// `a` transmits a burst to `b`, whose receive stage `bad` fails; `b` is stopped at `stop_at`; `a` retires its segment only when `b` has released its claim on it.
/// With `two`, `b` has a second receive stream (channel 1) whose stage only records.
fn failing_receiver_releases(stop_at: i64, mode: StopMode, tag: &str, two: bool, what: &str) -> Released {
    let other_tag = format!("{tag}-other");
    let mut radios = json!({ "b": { "rx": { "0": { "stages": [bad_stage(tag, 0, what, 2, 0)] } } } });
    if two {
        radios["b"]["rx"]["1"] = json!({ "stages": [recorder(&other_tag)] });
    }
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 }] },
        "sim.radios": radios,
    });
    let world = World::new(environment);
    let a_constraints = [("radio.tx.c0.stream", eq(Scalar::from(0)))];
    let b_constraints = [("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(1)))];
    let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", constraints: &a_constraints, stages: test_stages(), ..Options::default() }).unwrap();
    let mut b = if two {
        prepare(&world, Options { fragment: "b", id: "dev_b", constraints: &b_constraints, rx1: true, stages: test_stages(), ..Options::default() }).unwrap()
    } else {
        prepare(&world, Options { fragment: "b", id: "dev_b", stages: test_stages(), ..Options::default() }).unwrap()
    };
    for radio in [&mut a, &mut b] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut a, &mut b], 0);
    let waveform = world.waveform(&ramp(500));
    a.push(burst(&a, &world, waveform, 3_000, false));
    step(&world, &mut [&mut a, &mut b], 0);
    step(&world, &mut [&mut a, &mut b], 3_000_000);
    let pinned = a.mock.retained().segments;
    let before = trace(&other_tag).processed.len();
    world.auth.advance_to(TimePoint::new(ROOT, stop_at)).unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.mock.stop(mode)));
    step(&world, &mut [&mut a], stop_at);
    let rows = b.section("segments").as_array().cloned().unwrap_or_default().into_iter().filter(|row| row["direction"] == "rx").collect();
    Released { result, pinned, after: a.mock.retained().segments, rows, other: (before, trace(&other_tag).processed.len()) }
}

#[test]
fn s1a_b5b_a_failing_stop_still_stops_and_releases() {
    let text = "MR-44: sim.radios.b.rx.0.stages[0] (test.bad) gave a non-finite sample";
    let cut = |at: i64| serde_json::to_value(TimePoint::new(ROOT, at)).unwrap();
    // (2, 3) The failure is in Stop's own tail (the block in progress, cut at the Stop): the Stop is carried out for both streams, the claim on a's segments is released, then the error comes back.
    let released = failing_receiver_releases(3_000_000, StopMode::Orderly, "b5b-3", true, "nan");
    assert_eq!(released.result.unwrap().unwrap_err().message, text);
    assert_eq!((released.pinned, released.after), (1, 0), "a held its segment for b, and gave it up when b was stopped");
    assert_eq!(released.rows.len(), 2, "{:?}", released.rows);
    assert!(released.rows.iter().all(|row| row["ended_at"] == cut(3_000_000)), "both streams end at the Stop's cut: {:?}", released.rows);
    assert_eq!(released.other.0, released.other.1, "the other stream's stage is not called during the Stop");
    assert!(released.other.0 > 0, "it was running before");
    // (6) The failure is in the due work Stop first does (the whole second block is due): the Stop is still carried out.
    let released = failing_receiver_releases(4_000_000, StopMode::Orderly, "b5b-6", false, "nan");
    assert_eq!(released.result.unwrap().unwrap_err().message, text);
    assert_eq!((released.pinned, released.after), (1, 0));
    assert_eq!(released.rows.len(), 1);
    assert_eq!(released.rows[0]["ended_at"], cut(4_000_000), "an orderly Stop's cut: {:?}", released.rows);
}

type Scene = (Vec<(i64, f32, f32)>, Vec<String>, serde_json::Value, serde_json::Value, serde_json::Value);

/// A fixed scene on an ideal loopback: a burst, an overlapping one (refused), a repeat and a switch, a sequence-error fault, then an orderly Stop; returns what the radio received, its events and its rows
/// (the refusals, the burst records, and the switches, segments, delays, block headers and the counters a stage does not move, together).
fn scene(environment: serde_json::Value) -> Scene {
    let (world, mut radio) = stage_rig(environment);
    let samples = ramp(200);
    let four = ramp(4);
    radio.push(burst(&radio, &world, world.waveform(&samples), 1_000, false));
    radio.push(burst(&radio, &world, world.waveform(&samples), 1_100, false));
    radio.push(burst(&radio, &world, world.waveform(&four), 2_000, true));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 2_500_000);
    radio.push(switch_burst(&radio, &world, world.waveform(&four), 3_000));
    step(&world, &mut [&mut radio], 2_500_000);
    step(&world, &mut [&mut radio], 6_000_001);
    world.auth.advance_to(TimePoint::new(ROOT, 6_500_000)).unwrap();
    radio.mock.stop(StopMode::Orderly).unwrap();
    step(&world, &mut [&mut radio], 6_500_000);
    let events = radio.drain_events().into_iter().map(|event| format!("{:?} {:?} {}", event.kind, event.time, event.payload)).collect();
    let got = s4a::blocks(&radio, &world);
    let headers: Vec<_> = got.iter().map(|block| (block.origin, block.first, block.flags.bits(), block.samples.len())).collect();
    let received = got.iter().flat_map(|block| block.samples.iter().enumerate().map(|(n, (re, im))| (block.first + n as i64, *re, *im))).collect();
    let mut stats = radio.section("stats");
    // What a stage legitimately changes: the saturations and the lookups it makes.
    for name in ["rx_clipped", "tx_clipped", "impairment_interpolated", "impairment_outside"] {
        stats.as_object_mut().unwrap().remove(name);
    }
    let others = json!([radio.section("switches"), radio.section("segments"), radio.section("delays"), headers, stats, radio.section("faults")]);
    (received, events, radio.section("rejected"), radio.section("bursts"), others)
}

#[test]
fn s1a_p1_an_empty_section_and_an_identity_table_change_nothing() {
    let plain = scene(loopback(None));
    let mut empty = loopback(None);
    empty["sim.radios"] = json!({});
    let mut radio_only = loopback(None);
    radio_only["sim.radios"] = json!({ "radio": {} });
    let identity = staged(vec![gain_stage(0.0, 0.0)], vec![gain_stage(0.0, 0.0)]);
    for (what, environment) in [("an empty section", empty), ("a radio with no chains", radio_only), ("identity tables", identity)] {
        let scenery = scene(environment);
        assert_eq!(scenery.0.len(), plain.0.len());
        for (a, b) in scenery.0.iter().zip(&plain.0) {
            assert_eq!((a.0, a.1.to_bits(), a.2.to_bits()), (b.0, b.1.to_bits(), b.2.to_bits()), "{what}: sample {}", a.0);
        }
        assert_eq!(&scenery.1, &plain.1, "{what}: events");
        assert_eq!((&scenery.2, &scenery.3, &scenery.4), (&plain.2, &plain.3, &plain.4), "{what}: rows");
    }
}

/// The scene's environment with measured delays (not the declared ones) and a sequence error, and these chains.
fn delayed(tx: Vec<serde_json::Value>, rx: Vec<serde_json::Value>) -> serde_json::Value {
    let mut environment = staged(tx, rx);
    environment["sim.radios"]["radio"]["tx"]["0"]["tx_delay_samples"] = json!({ "1000000": 7 });
    environment["sim.radios"]["radio"]["rx"]["0"]["rx_delay_samples"] = json!({ "1000000": 3 });
    environment["sim.faults"] = json!([{ "at_ns": 4_000_000, "fault": "rx_sequence_error", "target": "radio" }]);
    environment
}

#[test]
fn s1a_s59_admission_time_and_events_do_not_depend_on_the_model() {
    // The stages change what is received, never when an Action is admitted, refused or answered: refusals, events, burst records, switches, segments, delays, block headers, faults and the counters stay.
    let plain = scene(delayed(vec![], vec![]));
    let models = delayed(vec![model_stage("test.memory1"), gain_stage(-3.0, 20.0)], vec![model_stage("test.memory5"), add_stage(0.125)]);
    let staged_scene = scene(models);
    assert_ne!(staged_scene.0, plain.0, "the stages changed the signal");
    assert_eq!(staged_scene.1, plain.1, "events: kinds, times and payloads");
    assert_eq!((&staged_scene.2, &staged_scene.3, &staged_scene.4), (&plain.2, &plain.3, &plain.4), "refusals, burst records, switches, segments, delays, headers, stats and faults");
    assert!(plain.4[2].as_array().is_some_and(|rows| rows.iter().any(|row| row["applied"] == 7 || row["applied"] == 3)), "the measured delays were applied: {}", plain.4[2]);
    assert_eq!(plain.4[5][0]["applied"], true, "the fault was applied");
}

#[test]
fn s1a_b3_a_switch_boundary_that_overflows_is_refused_before_any_stage() {
    // 1 GS/s on a 1 GHz root: one root tick is one sample. A switch "at" the last representable sample is a time the clock holds, but its boundary on the repeat's grid is not.
    let constraints =
        [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(1e9).unwrap())), ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1e9).unwrap()))];
    let mut environment = staged(vec![recorder("b3-overflow"), gain_stage(400.0, 0.0), gain_stage(400.0, 0.0)], vec![]);
    environment["sim.seed"] = json!(5);
    let world = World::new(environment);
    let mut radio = prepare(&world, Options { constraints: &constraints, stages: test_stages(), ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    step(&world, &mut [&mut radio], 0);
    let four = ramp(4);
    radio.push(burst(&radio, &world, world.waveform(&four), 1_000_000, true));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 1_600_000);
    let begins = trace("b3-overflow").begins.len();
    radio.push(switch_burst(&radio, &world, world.waveform(&four), i64::MAX));
    try_step(&world, &mut radio, 1_600_000).expect("the overflow is a refusal of the Action, not a failed step");
    assert_eq!(trace("b3-overflow").begins.len(), begins, "no stage was made for the refused switch");
    let rejected = radio.section("rejected");
    assert_eq!(rejected[0]["reason"], "MR-16: the burst time overflows the transmit clock", "{rejected}");
    assert!(radio.drain_events().iter().any(|event| format!("{:?}", event.kind).contains("COMMAND_REJECTED")), "COMMAND_REJECTED was emitted");
    assert_eq!(radio.section("switches"), json!([]));
    assert_eq!(radio.mock.retained().segments, 1, "the old repeat is the only segment, and plays on");
    try_step(&world, &mut radio, 1_700_000).unwrap();
}

#[test]
fn s1a_b5b_a_panic_in_stops_own_work_still_stops_and_releases() {
    let cut = |at: i64| serde_json::to_value(TimePoint::new(ROOT, at)).unwrap();
    // The panic is raised again after the Stop is carried out (the tail of an orderly Stop, then the due work Stop does first): both streams end at the cut, a's claim is released.
    let released = failing_receiver_releases(3_000_000, StopMode::Orderly, "b5b-p3", true, "panic");
    assert!(released.result.is_err(), "the panic comes out of stop");
    assert_eq!((released.pinned, released.after), (1, 0));
    assert!(released.rows.len() == 2 && released.rows.iter().all(|row| row["ended_at"] == cut(3_000_000)), "{:?}", released.rows);
    assert_eq!(released.other.0, released.other.1, "the other stream's stage is not called during the Stop");
    let released = failing_receiver_releases(4_000_000, StopMode::Orderly, "b5b-p6", false, "panic");
    assert!(released.result.is_err());
    assert_eq!((released.pinned, released.after), (1, 0));
    assert_eq!(released.rows.len(), 1);
    assert_eq!(released.rows[0]["ended_at"], cut(4_000_000));
}

#[test]
fn s1a_b5b_a_failing_abort_cancels_what_is_held_and_ends_at_the_failed_block() {
    let t0 = s4a::T0;
    // (6) The due work Stop first does fails (the second block): Stop(Abort) still cancels the held transmit burst and ends the segment at that block's first sample, then returns the error.
    let (world, mut radio) = x3_rig(vec![], vec![bad_stage("b5b-abort", 0, "nan", 2, 0)], json!([]), None);
    try_step(&world, &mut radio, t0 + 3_000_000).unwrap();
    radio.push(burst(&radio, &world, world.waveform(&ramp(16)), 2_050_000, false));
    try_step(&world, &mut radio, t0 + 3_000_000).unwrap();
    world.auth.advance_to(TimePoint::new(ROOT, t0 + 5_000_000)).unwrap();
    assert_eq!(radio.mock.stop(StopMode::Abort).unwrap_err().message, rx_text(0, "test.bad"));
    let rows = segment_rows(&radio);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["ended_at"], serde_json::to_value(TimePoint::new(ROOT, t0 + 2_000_000)).unwrap(), "the failed block's first sample: {rows:?}");
    assert!(
        radio.section("rejected").as_array().unwrap().iter().any(|row| row["reason"].as_str().is_some_and(|reason| reason == ezsdr_radio::RUN_ENDED)),
        "the held transmit burst was cancelled: {}",
        radio.section("rejected")
    );
}

#[test]
fn s1a_b5b_a_transmit_action_after_a_receive_failure_calls_no_stage() {
    let t0 = s4a::T0;
    let (world, mut radio) = x3_rig(vec![recorder("b5b-tx")], vec![bad_stage("b5b-tx-rx", 0, "nan", 1, 0)], json!([]), None);
    failed_with(try_step(&world, &mut radio, t0 + 5_000_000), &rx_text(0, "test.bad"));
    radio.push(burst(&radio, &world, world.waveform(&ramp(16)), 2_050_000, false));
    try_step(&world, &mut radio, t0 + 5_000_000).expect("refused, not failed");
    assert_eq!(trace("b5b-tx").makes, 1, "only the prepare trial made a stage; none for the burst");
    assert_eq!(radio.section("rejected")[0]["reason"], "MR-44: a stage or front end failed earlier in this Run; the radio takes no more Actions");
    assert_eq!(radio.mock.retained().segments, 0);
}

#[test]
fn rm_44_after_a_failed_stage_a_planned_receive_start_is_not_started() {
    let t0 = s4a::T0;
    let (world, mut radio) = x3_rig(vec![bad_stage("rm44-failed", 0, "nan", 1, 0)], vec![], json!([]), None);
    radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    try_step(&world, &mut radio, t0 + 5_000_000).unwrap();
    let mut start = s4a::start_rx(Some(t0 + 20_000_000));
    let Action::Command { params, .. } = &mut start else { unreachable!() };
    params.insert(key("radio.report_start"), Value::Scalar(Scalar::Bool(true)));
    radio.push(start);
    try_step(&world, &mut radio, t0 + 10_000_000).unwrap();
    radio.drain_events();
    // The burst's stage fails before the step begins the segment, whose origin is past by then.
    radio.push(burst(&radio, &world, world.waveform(&ramp(16)), 2_050_000, false));
    failed_with(try_step(&world, &mut radio, t0 + 30_000_000), &tx_text(0, "test.bad"));
    let answered = |events: Vec<Event>| events.into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::START_RESULT).map(|event| event.payload["outcome"].clone()).collect::<Vec<_>>();
    assert_eq!(answered(radio.drain_events()), [json!("not_started")]);
    radio.mock.stop(StopMode::Orderly).unwrap();
    assert!(answered(radio.drain_events()).is_empty());
    assert!(!radio.mock.retained().starts_open);
}

#[test]
fn s1a_b5_a_middle_receive_stage_that_goes_non_finite_is_named() {
    let t0 = s4a::T0;
    let (world, mut radio) = x3_rig(vec![], vec![add_stage(0.0), bad_stage("b5-mid", 0, "inf", 1, 0), add_stage(0.0)], json!([]), None);
    failed_with(try_step(&world, &mut radio, t0 + 5_000_000), &rx_text(1, "test.bad"));
}

#[test]
fn s1a_b5_a_failed_first_receive_block_still_counts_its_lookups() {
    let t0 = s4a::T0;
    // The table's begin is Outside at the Start; the next stage fails in the same block: the lookup was made, so it is counted.
    let outside = json!({ "model": "gain_table", "lookup": "nearest", "points": [{ "frequency_hz": 5e8, "gain_db": 0.0, "db": 0.0, "deg": 0.0 }] });
    let (world, mut radio) = x3_rig(vec![], vec![outside, bad_stage("b5-count", 0, "nan", 1, 0)], json!([]), None);
    failed_with(try_step(&world, &mut radio, t0 + 5_000_000), &rx_text(1, "test.bad"));
    assert_eq!(radio.section("stats")["impairment_outside"], 1);
}

#[test]
fn s1a_b4_random_scenes_begin_as_the_block_headers_say() {
    // R4: faults and restarts at random; the begins are derived from the published blocks' headers alone: a segment's first block is a Start, a later block with RESTARTED an Overrun, with only SEQ_DISCONTINUITY a Gap.
    let t0 = s4a::T0;
    let (mut overruns, mut gaps, mut restarts, mut retuned, mut early) = (0, 0, 0, 0, 0);
    for seed in 0..60u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
        let mut draw = |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % n
        };
        let faults: Vec<serde_json::Value> = (1..=draw(5) + 2)
            .map(|_| json!({ "at_ns": if draw(4) == 0 { draw(2) } else { draw(300) } * 1_000_000, "fault": if draw(2) == 0 { "rx_overflow" } else { "rx_sequence_error" }, "target": "radio" }))
            .collect();
        early += usize::from(faults.iter().any(|fault| fault["at_ns"].as_u64().is_some_and(|at| at < 2_000_000)));
        let tag = format!("r4-{seed}");
        let (world, mut radio) = x3_rig(vec![], vec![recorder(&tag)], json!(faults), None);
        let mut gains: Vec<(i64, f64)> = Vec::new();
        let mut blocks = Vec::new();
        // 32 steps of 10 ms: the faults are drawn within 300 ms, and a band-limited loopback costs wall time with every simulated second (KL-19).
        for step_no in 1..=32i64 {
            let now = t0 + step_no * 10_000_000;
            if draw(16) == 0 {
                let gain = [3.0, 9.0, 6.0][draw(3) as usize];
                radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
                radio.push(s4a::update("radio.rx.c0.gain_db", gain));
                radio.push(s4a::start_rx(None));
                gains.push((now, gain));
            }
            step(&world, &mut [&mut radio], now);
            blocks.extend(s4a::blocks(&radio, &world));
        }
        let (mut expected, mut segment) = (Vec::new(), 0usize);
        let mut origin_seen = std::collections::BTreeSet::new();
        for block in &blocks {
            let why = if origin_seen.insert(block.origin) {
                Some(Why::Start)
            } else if block.flags.bits() & BlockFlags::RESTARTED.bits() != 0 {
                Some(Why::Overrun)
            } else if block.flags.bits() & BlockFlags::SEQ_DISCONTINUITY.bits() != 0 {
                Some(Why::Gap)
            } else {
                None
            };
            if let Some(why) = why {
                expected.push((why, block.origin, block.first));
            }
        }
        let begins = trace(&tag).begins;
        let got: Vec<Why> = begins.iter().map(|begin| begin.why).collect();
        let want: Vec<Why> = expected.iter().map(|(why, ..)| *why).collect();
        assert_eq!(got, want, "seed {seed}: begins follow the headers (faults {faults:?})");
        let ratio = Rational::new(1_000, 1).unwrap();
        for (begin, (_, origin, first)) in begins.iter().zip(&expected) {
            assert_eq!(begin.at, RootInstant::of_sample(*origin, ratio, *first), "seed {seed}: a begin is at its block's first sample");
        }
        for begin in &begins {
            match begin.why {
                Why::Start => {
                    segment += 1;
                    // The gain of the latest restart pushed at or before this segment's first sample.
                    let first_tick = (begin.at.num / begin.at.den) as i64;
                    if let Some((_, gain)) = gains.iter().rev().find(|(pushed, _)| *pushed <= first_tick) {
                        assert_eq!(begin.gain_db, *gain, "seed {seed}: a restart begins with its retuned gain");
                        retuned += 1;
                    }
                    if segment > 1 {
                        restarts += 1;
                    }
                }
                Why::Overrun => overruns += 1,
                Why::Gap => gaps += 1,
                _ => {}
            }
        }
    }
    assert!(
        overruns >= 15 && gaps >= 15 && restarts >= 30 && retuned >= 30 && early >= 5,
        "the scenes cover each kind: overruns {overruns}, gaps {gaps}, restarts {restarts}, retuned {retuned}, early {early}"
    );
}

#[test]
fn s1b_w9_a_shift_out_of_range_is_refused_at_prepare() {
    let mut environment = loopback(None);
    environment["sim.radios"] = json!({ "radio": { "tx": { "0": { "frequency_shift_hz": 2e11 } } } });
    let world = World::new(environment);
    let refused = prepare(&world, Options::default()).err().expect("a frequency shift out of range is refused at prepare");
    assert_eq!(refused.message, "MR-7: CH-13: sim.radios.radio.tx.0.frequency_shift_hz: 200000000000 is not in -1e11 ..= 1e11");
    assert!(!world.medium.has_joined(&Ident::parse("radio").unwrap()));

    let mut environment = loopback(None);
    environment["sim.radios"] = json!({ "radio": { "tx": { "0": { "frequency_shift_hz": 1e11 } } } });
    let world = World::new(environment);
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
    ];
    let radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, ..Options::default() }).expect("1e11 is inside the range and x3xx prepares");
    assert!(world.medium.has_joined(&Ident::parse("radio").unwrap()));
    drop(radio);
}

#[test]
fn s1b_w6_the_gate_takes_each_receivers_rate() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [
            { "tx": "a", "tx_channel": 0, "rx": "a", "rx_channel": 0, "gain_db": 0.0 },
            { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 },
        ] },
    });
    let world = World::new(environment);
    let a_constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
        ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(1_001_400_000.0).unwrap())),
        ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0).unwrap())),
    ];
    let b_constraints = [
        ("radio.rx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
        ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0).unwrap())),
    ];
    let mut a = prepare(&world, Options { fragment: "a", constraints: &a_constraints, ..Options::default() }).unwrap();
    let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", constraints: &b_constraints, ..Options::default() }).unwrap();
    for radio in [&mut a, &mut b] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut a, &mut b], 0);
    let wave = world.waveform(&vec![(0.5, 0.0); 50]);
    a.push(burst(&a, &world, wave.clone(), 1_000, false));
    step(&world, &mut [&mut a, &mut b], 0);
    step(&world, &mut [&mut a, &mut b], 1_100_000);
    a.push(s4a::update("radio.tx.c0.frequency_hz", 1_001_500_000.0));
    a.push(burst(&a, &world, wave.clone(), 1_200, false));
    step(&world, &mut [&mut a, &mut b], 1_100_000);
    step(&world, &mut [&mut a, &mut b], 1_300_000);
    a.push(s4a::update("radio.tx.c0.frequency_hz", 1_000_000_000.0));
    a.push(burst(&a, &world, wave, 1_400, false));
    step(&world, &mut [&mut a, &mut b], 1_300_000);
    step(&world, &mut [&mut a, &mut b], 4_000_001);
    let (a_received, b_received) = (a.received(0), b.received(0));
    let window = |received: &[(i64, f32, f32)], start: i64, len: i64| -> Vec<(f32, f32)> {
        (start..start + len)
            .map(|label| {
                let (_, re, im) = received.iter().find(|(k, _, _)| *k == label).unwrap_or_else(|| panic!("sample {label} was delivered"));
                (*re, *im)
            })
            .collect()
    };
    let silent = |samples: &[(f32, f32)]| -> bool { samples.iter().all(|(re, im)| *re == 0.0 && *im == 0.0) };
    let nonzero = |samples: &[(f32, f32)]| -> usize { samples.iter().filter(|(re, im)| *re != 0.0 || *im != 0.0).count() };
    // a receives at 1 MS/s (50 samples a burst); b receives at 2 MS/s (100 samples a burst).
    // +1.4 MHz: outside a's B = 1 MHz, inside b's B = 1.5 MHz.
    let a_14 = window(&a_received, 1_000, 50);
    let b_14 = window(&b_received, 2_000, 100);
    assert!(silent(&a_14), "+1.4 MHz: a's window is exact zeros for its 1 MHz band");
    assert_eq!(nonzero(&b_14), 100, "+1.4 MHz: b hears all 100 samples of its 2 MS/s window");
    // +1.5 MHz: on the edge of b's band; strict < makes both silent.
    let a_15 = window(&a_received, 1_200, 50);
    let b_15 = window(&b_received, 2_400, 100);
    assert!(silent(&a_15), "+1.5 MHz: a is silent");
    assert!(silent(&b_15), "+1.5 MHz: b is on its band edge and silent");
    // 0 Hz: both hear (positive control).
    let a_0 = window(&a_received, 1_400, 50);
    let b_0 = window(&b_received, 2_800, 100);
    assert_eq!(nonzero(&a_0), 50, "0 Hz: a hears its 50 samples");
    assert_eq!(nonzero(&b_0), 100, "0 Hz: b hears its 100 samples");
}

#[test]
fn s1b_w1_a_tuned_offset_keeps_turning_across_every_boundary() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] },
    });
    let world = World::new(environment);
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
        ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(1_000_001_013.0).unwrap())),
        ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0).unwrap())),
    ];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    step(&world, &mut [&mut radio], 0);
    let a_wave = world.waveform(&vec![(0.5, 0.0); 100]);
    let b_wave = world.waveform(&vec![(0.25, 0.0); 100]);
    let c_wave = world.waveform(&vec![(0.5, 0.0); 100]);
    radio.push(burst(&radio, &world, a_wave, 100, true));
    step(&world, &mut [&mut radio], 0);
    // Two wraps of the 100-sample repeat (boundaries at 200 and 300), switch at the next boundary 400.
    step(&world, &mut [&mut radio], 400_000);
    radio.push(switch_burst(&radio, &world, b_wave, 400));
    step(&world, &mut [&mut radio], 400_000);
    // One wrap of the switched repeat (boundary 500), then Stop the transmitter at 600: 100 silent samples.
    step(&world, &mut [&mut radio], 600_000);
    radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
    step(&world, &mut [&mut radio], 600_000);
    radio.push(burst(&radio, &world, c_wave.clone(), 700, false));
    step(&world, &mut [&mut radio], 600_000);
    // Stop the receiver, retune it to 1e9 + 300 and restart: delta becomes 713 Hz.
    step(&world, &mut [&mut radio], 900_000);
    radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    radio.push(s4a::update("radio.rx.c0.frequency_hz", 1_000_000_300.0));
    radio.push(s4a::start_rx(None));
    step(&world, &mut [&mut radio], 900_000);
    radio.push(burst(&radio, &world, c_wave, 1_100, false));
    step(&world, &mut [&mut radio], 900_000);
    step(&world, &mut [&mut radio], 6_000_001);
    let got = s4a::blocks(&radio, &world);
    let mut origins: Vec<i64> = got.iter().map(|block| block.origin).collect();
    origins.sort_unstable();
    origins.dedup();
    assert_eq!(origins.len(), 2, "two receive segment origins (before and after the restart): {origins:?}");
    assert!(origins[0] < origins[1], "the restart's origin is later: {origins:?}");
    // The reference takes the receive tick as the transmitter's point: that holds only while both
    // receive origins sit on the transmitter's 1000-tick grid, whose origin is 0.
    assert_eq!(clock_of(&world, "mock", "tx").0, 0, "the transmitter's origin");
    assert!(origins.iter().all(|origin| origin % 1_000 == 0), "receive origins on the transmitter's grid: {origins:?}");
    let (_, rx_ratio) = clock_of(&world, "mock", "rx");
    assert_eq!(rx_ratio, Rational::new(1000, 1).unwrap(), "both segments run at 1 MS/s");
    let mut received: Vec<(i64, i64, f32, f32)> = Vec::new();
    for block in &got {
        let delta: i64 = if block.origin == origins[0] { 1013 } else { 713 };
        for (index, (re, im)) in block.samples.iter().enumerate() {
            let k = block.first + index as i64;
            let tick = block.origin + 1_000 * k;
            received.push((tick, delta, *re, *im));
        }
    }
    received.sort_by_key(|(tick, ..)| *tick);
    let window = |start_tick: i64, len: i64| -> Vec<(i64, i64, f32, f32)> {
        let samples: Vec<_> = received.iter().copied().filter(|(tick, ..)| *tick >= start_tick && *tick < start_tick + 1_000 * len).collect();
        assert_eq!(samples.len(), len as usize, "the receive stream delivered {len} samples in [{start_tick}, {})", start_tick + 1_000 * len);
        samples
    };
    let first = window(100_000, 100);
    let first_nonzero = first.iter().find(|(_, _, re, im)| *re != 0.0 || *im != 0.0).map(|(tick, ..)| *tick);
    assert!(first_nonzero.is_some(), "the first burst's window [100, 200) has a nonzero sample");
    let code_of = |w: f64, delta: i64, tick: i64| -> (i16, i16) {
        let v = f64::from(dequantize(quantize(w as f32)));
        let psi = (i128::from(delta) * i128::from(tick)).rem_euclid(1_000_000_000) as f64 / 1_000_000_000.0;
        let (sin, cos) = (std::f64::consts::TAU * psi).sin_cos();
        (quantize((v * cos) as f32), quantize((v * sin) as f32))
    };
    for &(tick, delta, re, im) in &received {
        let m = tick.div_euclid(1_000);
        let amplitude = if (100..400).contains(&m) || (700..800).contains(&m) || (1_100..1_200).contains(&m) {
            0.5
        } else if (400..600).contains(&m) {
            0.25
        } else {
            assert_eq!((re.to_bits(), im.to_bits()), (0.0f32.to_bits(), 0.0f32.to_bits()), "silent sample at tick {tick}");
            continue;
        };
        let (want_re, want_im) = code_of(amplitude, delta, tick);
        let (got_re, got_im) = (quantize(re), quantize(im));
        assert!((i32::from(got_re) - i32::from(want_re)).abs() <= 1, "sample tick {tick}: real code {got_re} vs {want_re}");
        assert!((i32::from(got_im) - i32::from(want_im)).abs() <= 1, "sample tick {tick}: imaginary code {got_im} vs {want_im}");
    }
    for (start_tick, what) in [
        (100_000, "burst A first period"),
        (200_000, "burst A wrap 1"),
        (300_000, "burst A wrap 2"),
        (400_000, "burst B after switch"),
        (500_000, "burst B wrap"),
        (700_000, "burst C after Stop"),
        (1_100_000, "burst D after restart"),
    ] {
        let samples = window(start_tick, 100);
        let nonzero = samples.iter().filter(|(_, _, re, im)| *re != 0.0 || *im != 0.0).count();
        assert_eq!(nonzero, 100, "{what}: every sample of the 100-sample window is nonzero");
    }
    for (tick, amplitude, delta, what) in [
        (200_000i64, 0.5f64, 1013i64, "first wrap"),
        (300_000, 0.5, 1013, "second wrap"),
        (400_000, 0.25, 1013, "switch"),
        (500_000, 0.25, 1013, "switched wrap"),
        (700_000, 0.5, 1013, "burst after Stop"),
        (1_100_000, 0.5, 713, "burst after restart"),
    ] {
        let reference = code_of(amplitude, delta, tick);
        assert!(reference.0 != 0 || reference.1 != 0, "{what}: the first sample after the boundary is nonzero");
        let reset = code_of(amplitude, delta, 0);
        let difference = (i32::from(reference.0) - i32::from(reset.0)).abs().max((i32::from(reference.1) - i32::from(reset.1)).abs());
        assert!(difference > 2, "{what}: the reference at tick {tick} differs from a phase reset at the boundary by {difference} codes");
    }
}

// ---------------------------------------------------------------------------------------------
// S1b-2: frequency_shift_hz reaches the medium, the arm fixes every transmit grid (MR-9)
// ---------------------------------------------------------------------------------------------

/// The folded phase in degrees of a coupling's `phase_deg`, into `[−180, 180)` (CH-1).
fn folded_phase_degrees(deg: f64) -> f64 {
    (deg + 180.0).rem_euclid(360.0) - 180.0
}

/// Draws a transmit frequency offset: in-band in `[−400 000, 400 000]` (80 %) or out of the
/// 1 MHz two-radio band in `±[1 200 000, 1 300 000]` (20 %), so the shift differences leave it there too.
fn draw_frequency_offset(rng: &mut SimRng) -> i64 {
    if rng.below(100) < 80 {
        rng.below(800_001) as i64 - 400_000
    } else {
        let sign = if rng.below(2) == 0 { -1i64 } else { 1i64 };
        sign * (1_200_000 + rng.below(100_001) as i64)
    }
}

pub(super) struct RefBurstRotating {
    pub(super) start: i64,
    pub(super) len: i64,
    pub(super) samples: Vec<(f32, f32)>,
    pub(super) frequency_hz: i64,
}

/// R2: the code one received sample carries under CH-4's gate and rotation with the transmit and
/// receive shifts of CH-13, computed independently with exact integer phase arithmetic. `None`
/// is silence: no burst at `j` or outside the gate.
#[allow(clippy::too_many_arguments)]
pub(super) fn ref_received_rotating(
    bursts: &[RefBurstRotating],
    k: i64,
    n_tx: i64,
    n_rx: i64,
    delay_ns: i64,
    gain: (f64, f64),
    shift_tx: i128,
    shift_rx: i128,
    tx_origin: i128,
    tx_ratio: Rational,
    rx_origin: i128,
    rx_ratio: Rational,
) -> Option<(i16, i16)> {
    let (rn, rd) = (i128::from(rx_ratio.num()), i128::from(rx_ratio.den()));
    let (tn, td) = (i128::from(tx_ratio.num()), i128::from(tx_ratio.den()));
    // Root 1 GHz: one nanosecond of delay is one root tick, so D_p = delay_ns.
    let delay = i128::from(delay_ns);
    let a_num = rx_origin * rd + (i128::from(k) - i128::from(n_rx)) * rn;
    let x_num = a_num - delay * rd;
    let m = ((x_num - tx_origin * rd) * td).div_euclid(rd * tn);
    let j = m - i128::from(n_tx);
    let burst = bursts.iter().find(|burst| j >= i128::from(burst.start) && j < i128::from(burst.start + burst.len))?;
    // t_n = tx_origin + m · T + D_p; the 1 MS/s clock has a whole-tick period, so t_n is an integer.
    let t_num = tx_origin * td + m * tn + delay * td;
    assert_eq!(t_num % td, 0, "t_n is an integer number of root ticks on the 1 MS/s grid");
    let t_n = t_num / td;
    let f = i128::from(burst.frequency_hz) + shift_tx;
    let f_r = 1_000_000_000 + shift_rx;
    let delta = f - f_r;
    if delta.abs() >= 1_000_000 {
        return None;
    }
    let psi = (delta * t_n - f * delay).rem_euclid(1_000_000_000) as f64 / 1_000_000_000.0;
    let index = usize::try_from(j - i128::from(burst.start)).expect("a burst sample index");
    let (wr, wi) = burst.samples[index];
    let v = (f64::from(dequantize(quantize(wr))), f64::from(dequantize(quantize(wi))));
    let (sin, cos) = (std::f64::consts::TAU * psi).sin_cos();
    let y = (v.0 * cos - v.1 * sin, v.0 * sin + v.1 * cos);
    let (mut re, mut im) = (0.0, 0.0);
    re += gain.0 * y.0 - gain.1 * y.1;
    im += gain.0 * y.1 + gain.1 * y.0;
    Some((quantize(re as f32), quantize(im as f32)))
}

/// R2 for a path that is band-limited (CH-15), at 1 MS/s on both sides on a 1 GHz root (1 000 ticks a sample, so every instant here is a whole tick): the window is
/// `W = min(16 000, B)` with the budget `B = (n_tx + n_rx) · 1 000 + delay_ns`; the term of each point `m` of it (`|x − s_m| ≤ W`, `s_m = tx_origin + 1 000 · m`,
/// `x = a − delay`) that holds a burst's sample is `y · b · sinc(b·u) · e^{j2πc·u} · w(u / W_u) / S`, with `Δ = (f − f_r) / 10^6`, `b = 1 − |Δ|`, `c = Δ / 2`, `w` the Blackman window,
/// and `S` the sum of `sinc(u) · w(u / W_u)` over every integer point of the window, those before the first sample included. `y` is the sample turned by CH-4's exact phase.
/// `None` is silence: no point of the window holds a component inside the gate.
#[allow(clippy::too_many_arguments)]
pub(super) fn ref_received_kernel(
    bursts: &[RefBurstRotating],
    k: i64,
    n_tx: i64,
    n_rx: i64,
    delay_ns: i64,
    gain: (f64, f64),
    shift_tx: i128,
    shift_rx: i128,
    tx_origin: i128,
    rx_origin: i128,
) -> Option<(i16, i16)> {
    let sinc = |x: f64| if x == 0.0 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
    let blackman = |x: f64| if x.abs() > 1.0 { 0.0 } else { 0.42 + 0.5 * (std::f64::consts::PI * x).cos() + 0.08 * (std::f64::consts::TAU * x).cos() };
    let delay = i128::from(delay_ns);
    let w = (i128::from(n_tx + n_rx) * 1_000 + delay).min(16_000);
    let w_u = w as f64 / 1_000.0;
    let x = rx_origin + i128::from(k - n_rx) * 1_000 - delay;
    let (first, last) = ((x - w - tx_origin + 999).div_euclid(1_000), (x + w - tx_origin).div_euclid(1_000));
    let u_of = |m: i128| (x - (tx_origin + m * 1_000)) as f64 / 1_000.0;
    let s: f64 = (first..=last).map(|m| sinc(u_of(m)) * blackman(u_of(m) / w_u)).sum();
    let f_r = 1_000_000_000 + shift_rx;
    let (mut re, mut im, mut any) = (0.0, 0.0, false);
    for m in first.max(0)..=last {
        let j = m - i128::from(n_tx);
        let Some(burst) = bursts.iter().find(|burst| j >= i128::from(burst.start) && j < i128::from(burst.start + burst.len)) else { continue };
        let f = i128::from(burst.frequency_hz) + shift_tx;
        let delta = f - f_r;
        if delta.abs() >= 1_000_000 {
            continue;
        }
        let (big_delta, u) = (delta as f64 / 1e6, u_of(m));
        let (b, c) = (1.0 - big_delta.abs(), big_delta / 2.0);
        let t_n = tx_origin + m * 1_000 + delay;
        let psi = (delta * t_n - f * delay).rem_euclid(1_000_000_000) as f64 / 1_000_000_000.0;
        let (wr, wi) = burst.samples[usize::try_from(j - i128::from(burst.start)).expect("a burst sample index")];
        let v = (f64::from(dequantize(quantize(wr))), f64::from(dequantize(quantize(wi))));
        let (sin, cos) = (std::f64::consts::TAU * psi).sin_cos();
        let y = (v.0 * cos - v.1 * sin, v.0 * sin + v.1 * cos);
        let weight = b * sinc(b * u) * blackman(u / w_u) / s;
        let (ksin, kcos) = (std::f64::consts::TAU * c * u).sin_cos();
        let (kr, ki) = (weight * kcos, weight * ksin);
        re += y.0 * kr - y.1 * ki;
        im += y.0 * ki + y.1 * kr;
        any = true;
    }
    any.then(|| {
        let (out_re, out_im) = (gain.0 * re - gain.1 * im, gain.0 * im + gain.1 * re);
        (quantize(out_re as f32), quantize(out_im as f32))
    })
}

/// The angle between the first two samples of the longest run of consecutive nonzero samples,
/// asserting that the run is at least `required` samples long.
fn rotation_angle_of_longest_run(received: &[(i64, f32, f32)], required: usize, what: &str) -> f64 {
    let mut best: Vec<(i64, f32, f32)> = Vec::new();
    let mut run: Vec<(i64, f32, f32)> = Vec::new();
    for &(k, re, im) in received {
        let nonzero = re != 0.0 || im != 0.0;
        let contiguous = run.last().is_some_and(|(last, ..)| k == last + 1);
        if nonzero && contiguous {
            run.push((k, re, im));
        } else {
            if run.len() > best.len() {
                best = std::mem::take(&mut run);
            }
            run.clear();
            if nonzero {
                run.push((k, re, im));
            }
        }
    }
    if run.len() > best.len() {
        best = run;
    }
    assert!(best.len() >= required, "{what}: the longest consecutive run of nonzero samples has {} samples, fewer than {required}", best.len());
    let ((_, re0, im0), (_, re1, im1)) = (best[0], best[1]);
    let (re0, im0, re1, im1) = (f64::from(re0), f64::from(im0), f64::from(re1), f64::from(im1));
    (im1 * re0 - re1 * im0).atan2(re1 * re0 + im1 * im0)
}

#[test]
fn s1b_w2_the_loopback_against_the_rotating_reference() {
    let mut in_band_delta_nonzero_seeds = 0;
    let mut out_of_band_seeds = 0;
    let mut shift_tx_seeds = 0;
    let mut shift_rx_seeds = 0;
    let mut large_pair_seeds = 0;
    let mut large_pair_heard_seeds = 0;
    let mut large_pair_negative_seeds = 0;
    let mut fractional_delay_seeds = 0;
    let mut phase_seeds = 0;
    let mut delayed_over_gap = 0;
    for seed in 0..100_u64 {
        let mut rng = SimRng::new(seed, "s1b-w2");
        let n_tx = rng.below(301) as i64;
        let n_rx = rng.below(61) as i64;
        let delay_ns = rng.below(3001) as i64;
        let gain_db = if rng.below(2) == 0 { 0.0 } else { -6.0 };
        let phase_deg = [0.0, 37.5, -90.0, -359.75][rng.below(4) as usize];
        let (shift_tx, shift_rx, large_pair, sigma): (i128, i128, bool, Option<i64>) = match rng.below(100) {
            0..=39 => (0, 0, false, None),
            40..=79 => {
                let shift_tx = rng.below(100_001) as i64 - 50_000;
                let shift_rx = rng.below(100_001) as i64 - 50_000;
                (i128::from(shift_tx), i128::from(shift_rx), false, None)
            }
            _ => {
                let sigma = if rng.below(2) == 0 { -1i64 } else { 1i64 };
                let u = rng.below(50_001) as i64;
                (i128::from(sigma) * 100_000_000_000, i128::from(sigma) * i128::from(100_000_000_000 - u), true, Some(sigma))
            }
        };
        let burst_count = 1 + rng.below(6) as usize;
        let mut start = 100 + rng.below(100) as i64;
        let first_offset = draw_frequency_offset(&mut rng);
        let environment = json!({
            "sim.seed": 5,
            "sim.channel": { "couplings": [{
                "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0,
                "gain_db": gain_db, "delay_ns": delay_ns, "phase_deg": phase_deg
            }] },
            "sim.radios": { "radio": {
                "tx": { "0": { "tx_delay_samples": { "1000000": n_tx }, "frequency_shift_hz": i64::try_from(shift_tx).unwrap() } },
                "rx": { "0": { "rx_delay_samples": { "1000000": n_rx }, "frequency_shift_hz": i64::try_from(shift_rx).unwrap() } }
            } }
        });
        let world = World::new(environment);
        let constraints = [
            ("radio.tx.c0.stream", eq(Scalar::from(0))),
            ("radio.rx.c0.stream", eq(Scalar::from(0))),
            ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
            ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
            ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0 + first_offset as f64).unwrap())),
            ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0).unwrap())),
        ];
        let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        step(&world, &mut [&mut radio], 0);
        let mut references: Vec<RefBurstRotating> = Vec::new();
        let mut now = 0i64;
        for index in 0..burst_count {
            let len = 1 + rng.below(300) as i64;
            let offset = if index == 0 { first_offset } else { draw_frequency_offset(&mut rng) };
            if index > 0 {
                let previous = &references[references.len() - 1];
                let previous_end = previous.start + previous.len;
                let gap = 40 + rng.below(40) as i64;
                start = previous_end + gap;
                if n_tx > gap {
                    delayed_over_gap += 1;
                }
            }
            let samples: Vec<(f32, f32)> = (0..len as usize).map(|_| (random_component(&mut rng), random_component(&mut rng))).collect();
            let waveform = world.waveform(&samples);
            let frequency_hz = 1_000_000_000 + offset;
            if index == 0 {
                radio.push(burst(&radio, &world, waveform, start, false));
                step(&world, &mut [&mut radio], now);
            } else {
                let previous = &references[references.len() - 1];
                now = (previous.start + previous.len + 1) * 1_000;
                radio.push(Action::UpdateParameter { target: tgt("mock"), key: key("radio.tx.c0.frequency_hz"), value: Value::num(frequency_hz as f64).unwrap(), class: UpdateClass::Cold, at: None });
                radio.push(burst(&radio, &world, waveform, start, false));
                step(&world, &mut [&mut radio], now);
            }
            references.push(RefBurstRotating { start, len, samples, frequency_hz });
        }
        let last = references.last().unwrap();
        let last_end = last.start + last.len;
        let delay_samples = (delay_ns + 999) / 1_000;
        let needed = last_end + n_tx + n_rx + 10 + delay_samples + 1;
        let blocks = (needed + 1_999) / 2_000;
        let final_tick = (blocks * 2_000 - 1) * 1_000 + 1;
        assert!(final_tick >= now, "seed {seed}: the final step is forward");
        step(&world, &mut [&mut radio], final_tick);
        let rejected = radio.section("rejected");
        assert!(rejected.as_array().unwrap().is_empty(), "seed {seed}: {rejected}");
        let received = radio.received(0);
        assert_eq!(received.len() as i64, blocks * 2_000, "seed {seed}: blocks received");
        let (tx_origin, tx_ratio) = clock_of(&world, "mock", "tx");
        let (rx_origin, rx_ratio) = clock_of(&world, "mock", "rx");
        let amplitude = 10f64.powf(gain_db / 20.0);
        let angle = folded_phase_degrees(phase_deg) * std::f64::consts::PI / 180.0;
        let gain = (amplitude * angle.cos(), amplitude * angle.sin());
        let mut heard = 0i64;
        let mut mismatched = 0i64;
        for &(k, re, im) in &received {
            // A path whose budget is under one transmit sample holds (CH-4); any other is band-limited (CH-15).
            let reference = if (n_tx + n_rx) * 1_000 + delay_ns < 1_000 {
                ref_received_rotating(&references, k, n_tx, n_rx, delay_ns, gain, shift_tx, shift_rx, i128::from(tx_origin), tx_ratio, i128::from(rx_origin), rx_ratio)
            } else {
                ref_received_kernel(&references, k, n_tx, n_rx, delay_ns, gain, shift_tx, shift_rx, i128::from(tx_origin), i128::from(rx_origin))
            };
            match reference {
                Some((want_re, want_im)) => {
                    heard += 1;
                    let (got_re, got_im) = (quantize(re), quantize(im));
                    let off_re = (i32::from(got_re) - i32::from(want_re)).abs();
                    let off_im = (i32::from(got_im) - i32::from(want_im)).abs();
                    assert!(
                        off_re <= 1 && off_im <= 1,
                        "seed {seed}: sample {k} (n_tx {n_tx}, n_rx {n_rx}, delay_ns {delay_ns}, gain_db {gain_db}, phase_deg {phase_deg}, shift_tx {shift_tx}, shift_rx {shift_rx}, bursts {:?}) gave code ({got_re}, {got_im}), reference ({want_re}, {want_im})",
                        references.iter().map(|burst| (burst.start, burst.len, burst.frequency_hz)).collect::<Vec<_>>()
                    );
                    if got_re != want_re || got_im != want_im {
                        mismatched += 1;
                    }
                }
                None => assert_eq!((re.to_bits(), im.to_bits()), (0.0f32.to_bits(), 0.0f32.to_bits()), "seed {seed}: sample {k} is silent in the reference but the radio gave ({re}, {im})"),
            }
        }
        assert!(mismatched <= 1.max(heard / 100), "seed {seed}: {mismatched} differing codes among {heard} heard samples");
        let deltas: Vec<i128> = references.iter().map(|burst| i128::from(burst.frequency_hz) + shift_tx - (1_000_000_000 + shift_rx)).collect();
        let in_band_delta_nonzero = deltas.iter().any(|delta| *delta != 0 && delta.abs() < 1_000_000);
        if deltas.iter().any(|delta| delta.abs() < 1_000_000) {
            assert!(heard > 0, "seed {seed}: an in-band burst was heard ({deltas:?})");
        }
        if in_band_delta_nonzero {
            in_band_delta_nonzero_seeds += 1;
            if large_pair {
                large_pair_heard_seeds += 1;
            }
        }
        if deltas.iter().any(|delta| delta.abs() >= 1_000_000) {
            out_of_band_seeds += 1;
        }
        if shift_tx != 0 {
            shift_tx_seeds += 1;
        }
        if shift_rx != 0 {
            shift_rx_seeds += 1;
        }
        if large_pair {
            large_pair_seeds += 1;
            if sigma == Some(-1) {
                large_pair_negative_seeds += 1;
            }
        }
        if delay_ns % 1_000 != 0 {
            fractional_delay_seeds += 1;
        }
        if phase_deg != 0.0 {
            phase_seeds += 1;
        }
    }
    assert!(in_band_delta_nonzero_seeds >= 60, "seeds with an in-band Δ ≠ 0 burst heard: {in_band_delta_nonzero_seeds}");
    assert!(out_of_band_seeds >= 15, "seeds with an out-of-band burst: {out_of_band_seeds}");
    assert!(shift_tx_seeds >= 45, "seeds with a nonzero transmit shift: {shift_tx_seeds}");
    assert!(shift_rx_seeds >= 45, "seeds with a nonzero receive shift: {shift_rx_seeds}");
    assert!(large_pair_seeds >= 12, "seeds with the large shift pair: {large_pair_seeds}");
    assert!(large_pair_heard_seeds >= 8, "large-pair seeds with an in-band Δ ≠ 0 burst heard: {large_pair_heard_seeds}");
    assert!(large_pair_negative_seeds >= 4, "large-pair seeds with σ = −1: {large_pair_negative_seeds}");
    assert!(fractional_delay_seeds >= 80, "seeds with delay_ns not a multiple of 1000: {fractional_delay_seeds}");
    assert!(phase_seeds >= 50, "seeds with a nonzero phase_deg: {phase_seeds}");
    assert!(delayed_over_gap >= 10, "n_tx longer than the burst gap: {delayed_over_gap}");
}

#[test]
fn s1b_w3_the_shifts_reach_their_own_radio_and_channel() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [
            { "tx": "a", "tx_channel": 1, "rx": "a", "rx_channel": 1, "gain_db": 0.0 },
            { "tx": "b", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 },
        ] },
        "sim.radios": {
            "a": {
                "tx": { "0": { "frequency_shift_hz": 7000 }, "1": { "frequency_shift_hz": 2000 } },
                "rx": { "0": { "frequency_shift_hz": 9000 }, "1": { "frequency_shift_hz": -500 } },
            },
            "b": { "rx": { "0": { "frequency_shift_hz": 3000 } } },
        }
    });
    let world = World::new(environment);
    let a_constraints =
        [("radio.tx.c0.stream", eq(Scalar::from(-1))), ("radio.tx.c1.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(-1))), ("radio.rx.c1.stream", eq(Scalar::from(0)))];
    let b_constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(0)))];
    let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", constraints: &a_constraints, ..Options::default() }).unwrap();
    let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", constraints: &b_constraints, ..Options::default() }).unwrap();
    for radio in [&mut a, &mut b] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut a, &mut b], 0);
    let wave = world.waveform(&vec![(0.5, 0.0); 200]);
    a.push(burst(&a, &world, wave.clone(), 1_000, false));
    b.push(burst(&b, &world, wave, 1_000, false));
    step(&world, &mut [&mut a, &mut b], 0);
    run_to(&world, &mut [&mut a, &mut b], 4_000_000);
    for id in ["dev_a", "dev_b"] {
        for direction in ["tx", "rx"] {
            let (_, ratio) = clock_of(&world, id, direction);
            assert_eq!(ratio, Rational::new(1_000, 1).unwrap(), "{id}/{direction}: 1 MS/s at a 1 GHz root");
        }
    }
    let angle_a = rotation_angle_of_longest_run(&a.received(0), 100, "a's receive channel 1");
    assert!((angle_a - std::f64::consts::TAU * 2.5e-3).abs() < 5e-4, "a hears tx.1 +2000 and rx.1 -500 as a 2500 Hz offset: {angle_a}");
    let angle_b = rotation_angle_of_longest_run(&b.received(0), 100, "b's receive channel 0");
    assert!((angle_b - (-std::f64::consts::TAU * 3e-3)).abs() < 5e-4, "b hears tx.0 unshifted and rx.0 +3000 as a -3000 Hz offset: {angle_b}");
}

#[test]
fn s1b_w4_reported_frequencies_stay_tuned() {
    let mut environment = staged(vec![recorder("s1b-w4-tx")], vec![recorder("s1b-w4-rx")]);
    environment["sim.radios"]["radio"]["tx"]["0"]["frequency_shift_hz"] = json!(2000);
    environment["sim.radios"]["radio"]["rx"]["0"]["frequency_shift_hz"] = json!(-500);
    let (world, mut radio) = stage_rig(environment);
    let effective = &radio.report.effective;
    assert_eq!(effective.get(&key("radio.tx.c0.frequency_hz")), Some(&Value::num(1e9).unwrap()), "effective transmit frequency");
    assert_eq!(effective.get(&key("radio.rx.c0.frequency_hz")), Some(&Value::num(1e9).unwrap()), "effective receive frequency");
    let wave = world.waveform(&vec![(0.5, 0.0); 1_000]);
    radio.push(burst(&radio, &world, wave.clone(), 1_000, false));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 4_000_000);
    let first = radio.received(0);
    let angle1 = rotation_angle_of_longest_run(&first, 100, "the first receive segment");
    assert!((angle1 - std::f64::consts::TAU * 2.5e-3).abs() < 5e-4, "tx +2000 and rx -500 rotate the loopback by 2500 Hz: {angle1}");
    let rows = radio.section("segments");
    let rows = rows.as_array().cloned().unwrap_or_default();
    let tx_rows: Vec<_> = rows.iter().filter(|row| row["direction"] == "tx").collect();
    assert!(!tx_rows.is_empty(), "a transmit segment row");
    assert!(tx_rows.iter().all(|row| row.get("values").is_none()), "a transmit row has no values: {tx_rows:?}");
    let rx_rows: Vec<_> = rows.iter().filter(|row| row["direction"] == "rx").collect();
    assert_eq!(rx_rows.len(), 1, "one receive segment before the restart: {rx_rows:?}");
    assert_eq!(rx_rows[0]["values"]["c0"]["frequency_hz"].as_f64(), Some(1e9), "the segment's tuned receive frequency");
    let tx_begins = trace("s1b-w4-tx").begins;
    assert!(tx_begins.iter().any(|begin| begin.frequency_hz == 1e9), "a transmit Begin at the tuned frequency: {tx_begins:?}");
    let rx_begins_before = trace("s1b-w4-rx").begins;
    assert!(rx_begins_before.iter().any(|begin| begin.frequency_hz == 1e9), "a receive Begin at the tuned frequency: {rx_begins_before:?}");

    radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    radio.push(s4a::update("radio.rx.c0.frequency_hz", 1_000_001_000.0));
    radio.push(s4a::start_rx(None));
    step(&world, &mut [&mut radio], 4_000_000);
    radio.push(burst(&radio, &world, wave, 5_000, false));
    step(&world, &mut [&mut radio], 4_000_000);
    step(&world, &mut [&mut radio], 8_000_001);
    let second = radio.received(0);
    let angle2 = rotation_angle_of_longest_run(&second, 100, "the restarted receive segment");
    assert!((angle2 - std::f64::consts::TAU * 1.5e-3).abs() < 5e-4, "tx +2000 and rx (1e9 + 1000) - 500 rotate by 1500 Hz: {angle2}");
    let rows = radio.section("segments");
    let rows = rows.as_array().cloned().unwrap_or_default();
    let rx_rows: Vec<_> = rows.iter().filter(|row| row["direction"] == "rx").collect();
    assert_eq!(rx_rows.len(), 2, "two receive segment rows after the restart: {rx_rows:?}");
    assert_eq!(rx_rows[0]["values"]["c0"]["frequency_hz"].as_f64(), Some(1e9));
    assert_eq!(rx_rows[1]["values"]["c0"]["frequency_hz"].as_f64(), Some(1_000_001_000.0));
    let tx_begins = trace("s1b-w4-tx").begins;
    assert!(tx_begins.iter().any(|begin| begin.frequency_hz == 1e9), "a transmit Begin at the tuned frequency: {tx_begins:?}");
    assert!(tx_begins.iter().all(|begin| begin.frequency_hz == 1e9), "every transmit Begin stays tuned: {tx_begins:?}");
    let rx_begins = trace("s1b-w4-rx").begins;
    let new_rx_begins = &rx_begins[rx_begins_before.len()..];
    assert!(!new_rx_begins.is_empty(), "the restarted segment has a Begin: {rx_begins:?}");
    assert!(new_rx_begins.iter().all(|begin| begin.frequency_hz == 1_000_001_000.0), "the restarted Begin is at the new tuned frequency: {new_rx_begins:?}");
}

/// The transmit clock record `(origin, ratio)` of transmit stream `stream` of `id`.
fn tx_clock_of(world: &World, id: &str, stream: usize) -> (i64, Rational) {
    let node = rid(&format!("{id}/tx/s{stream}"));
    let records = world.clocks.sample_clock_records();
    let record = records.iter().rev().find(|record| record.stream() == Some(&node)).expect("the transmit stream's clock record");
    (record.origin.ticks_in(ROOT).unwrap(), record.root_ticks_per_tick)
}

/// A burst on transmit stream `stream` at sample `at` of that stream's clock.
fn tx_burst_on(radio: &Radio, world: &World, stream: usize, waveform: InputRef, at: i64) -> Action {
    let node = rid(&format!("{}/tx/s{stream}", radio.id));
    let domain = world.clocks.sample_clock_records().iter().rev().find(|record| record.stream() == Some(&node)).expect("the transmit stream's clock record").domain;
    Action::TxBurst {
        target: tgt(&format!("{}/tx/s{stream}", radio.id)),
        waveform: waveform.into(),
        repeat: false,
        at: AbsoluteDeadline::new(TimePoint::new(domain, at)),
        requested_at: None,
        late_policy: LatePolicy::SendAsapAndFlag,
        metadata: BTreeMap::new(),
    }
}

#[test]
fn s1b_w5_arm_fixes_each_transmit_grid() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [
            { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 },
            { "tx": "radio", "tx_channel": 1, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }
        ] },
        "sim.radios": { "radio": { "tx": {
            "0": { "tx_delay_samples": { "2000000": 37 } },
            "1": { "tx_delay_samples": { "1000000": 11 } },
        } } }
    });
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c1.stream", eq(Scalar::from(1))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())),
        ("radio.tx.s1.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
    ];
    let world = World::new(environment.clone());
    let mut radio = prepare(&world, Options { profile: "ideal", constraints: &constraints, ..Options::default() }).unwrap();
    assert_eq!(radio.mock.tx_grid(0), None, "before arm channel 0 has no grid");
    assert_eq!(radio.mock.tx_grid(1), None, "before arm channel 1 has no grid");
    world.auth.advance_to(TimePoint::new(ROOT, 17)).unwrap();
    radio.mock.arm().unwrap();
    let now = world.auth.now(ROOT).unwrap().ticks_in(ROOT).unwrap();
    assert_eq!(now, 17, "the arm instant is tick 17");
    let grid0 = radio.mock.tx_grid(0).expect("channel 0 has a grid right after arm, before any burst");
    let grid1 = radio.mock.tx_grid(1).expect("channel 1 has a grid right after arm, before any burst");
    assert_eq!(grid0, TxGrid { origin: RootInstant::tick(500), period: Rational::new(500, 1).unwrap(), delay_samples: 37 });
    assert_eq!(grid1, TxGrid { origin: RootInstant::tick(1_000), period: Rational::new(1_000, 1).unwrap(), delay_samples: 11 });
    assert_ne!(now, 500);
    assert_ne!(now, 1_000);
    assert_ne!(grid0.origin, grid1.origin, "the two streams' origins differ");
    assert_ne!(grid0.delay_samples, 0);
    assert_ne!(grid1.delay_samples, 0);
    assert_ne!(grid0.delay_samples, grid1.delay_samples, "the two channels' applied delays differ");
    let (origin0, ratio0) = clock_of(&world, "mock", "tx");
    let (origin1, ratio1) = tx_clock_of(&world, "mock", 1);
    assert_eq!((origin0, ratio0), (500, Rational::new(500, 1).unwrap()));
    assert_eq!((origin1, ratio1), (1_000, Rational::new(1_000, 1).unwrap()));
    assert_eq!(grid0, TxGrid { origin: RootInstant::tick(origin0), period: ratio0, delay_samples: 37 });
    assert_eq!(grid1, TxGrid { origin: RootInstant::tick(origin1), period: ratio1, delay_samples: 11 });
    radio.mock.start(Some(TimePoint::new(ROOT, 17))).unwrap();
    step(&world, &mut [&mut radio], 17);
    assert_eq!(radio.mock.retained().segments, 0, "no segment is held before a burst");
    let wave = world.waveform(&ramp(4));
    radio.push(tx_burst_on(&radio, &world, 0, wave.clone(), 10));
    radio.push(tx_burst_on(&radio, &world, 1, wave, 10));
    step(&world, &mut [&mut radio], 17);
    assert_eq!(radio.section("rejected"), json!([]), "both bursts were accepted");
    assert_eq!(radio.mock.retained().segments, 2, "both bursts reached admit: two segments are held");
    assert_eq!(radio.mock.tx_grid(0), Some(grid0), "channel 0's grid is unchanged by a burst");
    assert_eq!(radio.mock.tx_grid(1), Some(grid1), "channel 1's grid is unchanged by a burst");

    // Channel 1 in no stream has no grid after arm.
    let none_constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(-1))), ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap()))];
    let world = World::new(environment.clone());
    let mut radio = prepare(&world, Options { profile: "ideal", constraints: &none_constraints, ..Options::default() }).unwrap();
    world.auth.advance_to(TimePoint::new(ROOT, 17)).unwrap();
    radio.mock.arm().unwrap();
    assert!(radio.mock.tx_grid(0).is_some(), "channel 0 in stream 0 has a grid");
    assert_eq!(radio.mock.tx_grid(1), None, "channel 1 in no stream has no grid after arm");

    // A Mock without sim.channel never has a transmit grid, even after arm.
    let world = World::new(json!({}));
    let mut radio = prepare(&world, Options::default()).unwrap();
    radio.mock.arm().unwrap();
    assert_eq!(radio.mock.tx_grid(0), None, "a Mock without sim.channel has no transmit grid");
}

/// What the loopback must receive at gain 0 with no delay: `sent` from sample 1 000 (rounded to `f32` on the way), then `rx` over the whole continuous stream.
fn s3_expected(sent: &[Iq], rx: impl Fn(&mut [Iq])) -> Vec<(f32, f32)> {
    let mut stream = vec![Iq::ZERO; 6_000];
    for (slot, x) in stream[1_000..].iter_mut().zip(sent) {
        *slot = Iq { re: f64::from(x.re as f32), im: f64::from(x.im as f32) };
    }
    rx(&mut stream);
    stream.iter().map(|y| (wire(f64::from(y.re as f32)), wire(f64::from(y.im as f32)))).collect()
}

fn s3_points(model: &str, point: serde_json::Value) -> serde_json::Value {
    json!({ "model": model, "lookup": "linear", "points": [point] })
}

fn s3_fir_stage(rate_hz: f64, center: usize, taps: &[(f64, f64)]) -> serde_json::Value {
    let taps: Vec<[f64; 2]> = taps.iter().map(|(re, im)| [*re, *im]).collect();
    json!({ "model": "fir", "lookup": "nearest", "center": center, "points": [{ "rate_hz": rate_hz, "frequency_hz": 1e9, "taps": taps }] })
}

/// `y[n] = sum_i h[i] x[n + center - i]`, the index modulo the length with `repeat`.
fn s3_convolve(h: &[(f64, f64)], center: usize, repeat: bool, x: &[Iq]) -> Vec<Iq> {
    let length = x.len() as i64;
    (0..length)
        .map(|n| {
            let mut y = Iq::ZERO;
            for (i, (re, im)) in h.iter().enumerate() {
                let m = n + center as i64 - i as i64;
                let m = if repeat { m.rem_euclid(length) } else { m };
                if (0..length).contains(&m) {
                    y = y + Iq { re: *re, im: *im } * x[m as usize];
                }
            }
            y
        })
        .collect()
}

#[test]
fn s3_7_each_built_in_in_the_loopback() {
    let samples: Vec<(f32, f32)> = (0..64).map(|n| (d((n - 30) * 400), d((17 - n) * 300))).collect();
    let x: Vec<Iq> = samples.iter().map(|(re, im)| Iq { re: f64::from(*re), im: f64::from(*im) }).collect();
    let unit = |db: f64, deg: f64| {
        let (a, r) = (10f64.powf(db / 20.0), deg * std::f64::consts::PI / 180.0);
        Iq { re: a * r.cos(), im: a * r.sin() }
    };
    let imbalance = |x: &[Iq]| -> Vec<Iq> { x.iter().map(|x| unit(1.5, -10.0) * x.re + unit(-1.5, 10.0) * Iq { re: 0.0, im: x.im }).collect() };
    let taps = [(0.5, 0.125), (0.25, -0.25), (-0.125, 0.0)];
    let iq_stage = s3_points("iq_imbalance", json!({ "frequency_hz": 1e9, "amplitude_db": 3.0, "phase_deg": 20.0 }));
    let pa_rows = json!([[-40.0, 0.0, 0.0], [0.0, -6.0, 40.0]]);
    let pa = |x: &Iq| -> Iq {
        let u = (20.0 * x.re.hypot(x.im).log10()).max(-40.0);
        let t = (u + 40.0) / 40.0;
        *x * unit(-6.0 * t, 40.0 * t)
    };
    let alpha = 1.0 / ((1u64 << 20) as f64 / 200e6 * 1e6);
    let notch = |stream: &mut [Iq]| {
        let mut s = Iq::ZERO;
        for sample in stream {
            let out = *sample + s * -1.0;
            s = s + out * alpha;
            *sample = out;
        }
    };
    type Case<'a> = (&'a str, Vec<serde_json::Value>, Vec<serde_json::Value>, Vec<Iq>, Box<dyn Fn(&mut [Iq]) + 'a>);
    let none = || Box::new(|_: &mut [Iq]| {}) as Box<dyn Fn(&mut [Iq])>;
    let cases: Vec<Case> = vec![
        ("iq tx", vec![iq_stage.clone()], vec![], imbalance(&x), none()),
        ("iq rx", vec![], vec![iq_stage], x.clone(), Box::new(|stream| stream.copy_from_slice(&imbalance(stream)))),
        ("dc_offset", vec![s3_points("dc_offset", json!({ "frequency_hz": 1e9, "offset": [0.125, -0.0625] }))], vec![], x.iter().map(|x| *x + Iq { re: 0.125, im: -0.0625 }).collect(), none()),
        ("pa_table", vec![s3_points("pa_table", json!({ "frequency_hz": 1e9, "gain_db": 0.0, "rows": pa_rows }))], vec![], x.iter().map(&pa).collect(), none()),
        ("fir tx", vec![s3_fir_stage(1e6, 1, &taps)], vec![], s3_convolve(&taps, 1, false, &x), none()),
        ("fir rx", vec![], vec![s3_fir_stage(1e6, 0, &taps)], x.clone(), Box::new(|stream| stream.copy_from_slice(&s3_convolve(&taps, 0, false, stream)))),
        ("dc_notch", vec![], vec![json!({ "model": "dc_notch" })], x.clone(), Box::new(notch)),
    ];
    for (what, tx, rx, sent, reference) in cases {
        let (world, mut radio) = stage_rig(staged(tx, rx));
        let received = loopback_burst(&world, &mut radio, &samples);
        let want = s3_expected(&sent, reference);
        assert_eq!(received.len(), want.len(), "{what}");
        for ((k, re, im), want) in received.iter().zip(&want) {
            assert_eq!((re.to_bits(), im.to_bits()), (want.0.to_bits(), want.1.to_bits()), "{what}: sample {k}");
        }
        assert_ne!(want, s3_expected(&x, |_| {}), "{what}: the stage changes what is heard");
    }
}

#[test]
fn s3_8_a_fir_splits_the_chain_and_takes_the_whole_burst() {
    let taps: Vec<(f64, f64)> = (0..9).map(|i| (0.2 - 0.03 * i as f64, 0.01 * i as f64)).collect();
    let center = 4;
    // test.memory5 (x[n] + x[n-5]), the fir, test.memory1 (x[n] + 0.5 x[n-1]); a repeat is their periodic steady state.
    let reference = |x: &[Iq], repeat: bool| {
        let delayed = |x: &[Iq], by: usize, scale: f64| -> Vec<Iq> {
            let period = x.len();
            (0..period)
                .map(|n| {
                    if repeat {
                        x[n] + x[(n + period * by - by) % period] * scale
                    } else if n >= by {
                        x[n] + x[n - by] * scale
                    } else {
                        x[n]
                    }
                })
                .collect()
        };
        delayed(&s3_convolve(&taps, center, repeat, &delayed(x, 5, 1.0)), 1, 0.5)
    };
    for (length, repeat) in [(70_000, false), (70_000, true), (3, false), (3, true)] {
        let samples: Vec<(f32, f32)> = (0..length).map(|n| (d(((n % 97) as i16 - 40) * 90), d(((n * 7 % 89) as i16 - 44) * 90))).collect();
        let x: Vec<Iq> = samples.iter().map(|(re, im)| Iq { re: f64::from(*re), im: f64::from(*im) }).collect();
        let chain = vec![model_stage("test.memory5"), s3_fir_stage(1e6, center, &taps), model_stage("test.memory1")];
        let (world, mut radio) = stage_rig(staged(chain, vec![]));
        radio.push(burst(&radio, &world, world.waveform(&samples), 1_000, repeat));
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], (2 * length as i64 + 2_000) * 1_000);
        let received = radio.received(0);
        let want = reference(&x, repeat);
        let heard = if repeat { 2 * length } else { length };
        for n in 0..heard {
            let (k, re, im) = received[1_000 + n];
            assert_eq!(k, 1_000 + n as i64);
            let y = want[n % length];
            let want = (wire(f64::from(y.re as f32)), wire(f64::from(y.im as f32)));
            assert_eq!((re.to_bits(), im.to_bits()), (want.0.to_bits(), want.1.to_bits()), "length {length}, repeat {repeat}: sample {n}");
        }
    }

    // A non-finite sample is named by its index in the chain: a stage after the fir, the fir itself, and the cast back to f32 after a last fir.
    let samples = ramp(16);
    let huge = |size: f64| s3_fir_stage(1e6, 0, &[(size, 0.0), (size, 0.0)]);
    let cases = [
        (vec![model_stage("test.memory1"), huge(1.0), bad_stage("s3-after", 0, "nan", 1, 0)], 2, "test.bad"),
        (vec![model_stage("test.memory1"), huge(1.7e308), huge(1.7e308)], 2, "fir"),
        (vec![huge(1.7e308), huge(1.7e308), model_stage("test.memory1")], 1, "fir"),
        (vec![model_stage("test.memory1"), huge(1e60)], 1, "fir"),
    ];
    for (chain, index, model) in cases {
        let (world, mut radio) = stage_rig(staged(chain, vec![]));
        failed_with(book_and_step(&world, &mut radio, &samples, false), &tx_text(index, model));
    }
}

#[test]
fn s3_9_lookups_are_counted_once_per_burst_and_per_start() {
    const T0: i64 = 2_000_000_000;
    // Every table with points is Outside here: its one frequency is not the channel's. A fir of another rate is Outside, one of the stream's rate and frequency is Exact, dc_notch has nothing to look up.
    let iq = s3_points("iq_imbalance", json!({ "frequency_hz": 5e8, "amplitude_db": 0.0, "phase_deg": 0.0 }));
    let dc = s3_points("dc_offset", json!({ "frequency_hz": 5e8, "offset": [0.0, 0.0] }));
    let pa = s3_points("pa_table", json!({ "frequency_hz": 5e8, "gain_db": 0.0, "rows": [[-10.0, 0.0, 0.0], [0.0, 0.0, 0.0]] }));
    let other_rate = s3_fir_stage(2e6, 0, &[(1.0, 0.0)]);
    let exact = s3_fir_stage(1e6, 0, &[(1.0, 0.0)]);
    let mut environment = json!({
        "sim.seed": 3,
        "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] },
        "sim.faults": [{ "at_ns": 5_000_000, "fault": "rx_overflow", "target": "radio" }],
    });
    environment["sim.radios"] = json!({ "radio": {
        "tx": { "0": { "stages": [iq.clone(), dc, pa, other_rate.clone(), exact.clone()] } },
        "rx": { "0": { "stages": [iq, other_rate, exact, { "model": "dc_notch" }] } },
    } });
    let world = World::new(environment);
    let frequency = eq(Scalar::try_from(1e9).unwrap());
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap())),
        ("radio.tx.c0.frequency_hz", frequency.clone()),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1e6).unwrap())),
        ("radio.rx.c0.frequency_hz", frequency),
    ];
    let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, stages: test_stages(), ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, T0))).unwrap();
    let outside = |radio: &Radio| radio.section("stats")["impairment_outside"].as_u64().unwrap();
    step(&world, &mut [&mut radio], T0);
    step(&world, &mut [&mut radio], T0 + 8_000_000);
    assert_eq!(outside(&radio), 2, "one receive start: iq_imbalance and the fir without the rate");
    step(&world, &mut [&mut radio], T0 + 300_000_000);
    assert!(radio.section("faults").as_array().unwrap().iter().any(|row| row["applied"] == true), "the overflow was applied: {}", radio.section("faults"));
    assert_eq!(outside(&radio), 2, "an overflow counts nothing");
    radio.push(burst(&radio, &world, world.waveform(&ramp(32)), 400_000, false));
    step(&world, &mut [&mut radio], T0 + 300_000_000);
    assert_eq!(outside(&radio), 6, "one burst: iq_imbalance, dc_offset, pa_table and the fir without the rate: {}", radio.section("rejected"));
    radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    radio.push(Action::Command { target: tgt("mock/rx/s0"), ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params: BTreeMap::new(), at: None });
    step(&world, &mut [&mut radio], T0 + 300_000_000);
    step(&world, &mut [&mut radio], T0 + 320_000_000);
    assert_eq!(outside(&radio), 8, "a restart is a start");
    assert_eq!(radio.section("stats")["impairment_interpolated"], 0);
}

#[test]
fn s3_10_dc_notch_keeps_its_state_over_an_overflow_and_a_restart() {
    let t0 = s4a::T0;
    // A DC of 0.5 on the receive side, removed; by 100 ms nothing of it is left, unless a begin starts the notch again.
    let (world, mut radio) = x3_rig(vec![], vec![add_stage(0.5), json!({ "model": "dc_notch" })], json!([{ "at_ns": 100_000_000, "fault": "rx_overflow", "target": "radio" }]), None);
    step(&world, &mut [&mut radio], t0 + 50_000_000);
    let early = radio.received(0);
    assert!(early.iter().any(|(_, re, _)| *re > 0.4), "the DC arrives before the notch has tracked it");
    let seen = early.len();
    step(&world, &mut [&mut radio], t0 + 90_000_000);
    let settled = radio.received(0).len();
    step(&world, &mut [&mut radio], t0 + 300_000_000);
    assert!(radio.section("faults").as_array().unwrap().iter().any(|row| row["applied"] == true), "the overflow was applied: {}", radio.section("faults"));
    radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    radio.push(s4a::start_rx(None));
    step(&world, &mut [&mut radio], t0 + 300_000_000);
    step(&world, &mut [&mut radio], t0 + 320_000_000);
    let received = radio.received(0);
    assert!(seen > 0 && received.len() > settled + 10_000);
    for (k, re, im) in &received[settled..] {
        assert!(re.abs() < 1e-3 && im.abs() < 1e-3, "sample {k}: {re} {im}");
    }
}
