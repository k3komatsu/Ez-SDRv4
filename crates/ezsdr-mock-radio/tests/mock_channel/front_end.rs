//! C-3: a radio's RF front end in the Mock: prepare refusals, the window's retention, the failure mark and what a reader hears (MR-44, MR-45, CH-12, CH-14).

use super::*;
use ezsdr_kernel::module_api::StopMode;
use ezsdr_sim::channel::Floor;
use ezsdr_sim::frontend::{Air, FrontEnd, FrontEndContext, Rf, Tone};
use ezsdr_sim::stage::{Iq, Make, StageImpl};
use std::sync::OnceLock;

type Json = serde_json::Value;

/// What a probe front end was asked, by tag: the `radiate` calls per port and the `receive` calls per channel.
#[derive(Clone, Default)]
pub(super) struct Calls {
    pub(super) radiate: BTreeMap<u16, u64>,
    pub(super) receive: BTreeMap<u16, u64>,
}

fn all_calls() -> &'static Mutex<BTreeMap<String, Calls>> {
    static CALLS: OnceLock<Mutex<BTreeMap<String, Calls>>> = OnceLock::new();
    CALLS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub(super) fn calls(tag: &str) -> Calls {
    all_calls().lock().unwrap_or_else(|error| error.into_inner()).get(tag).cloned().unwrap_or_default()
}

fn count(tag: &str, write: impl FnOnce(&mut Calls)) {
    write(all_calls().lock().unwrap_or_else(|error| error.into_inner()).entry(tag.to_owned()).or_default());
}

/// A front end whose behaviour the test writes in its parameters: `own` passes the port's own channel (default true), `reads` are `[channel, k]` pairs of `rf.tx` added to what a port radiates,
/// `hears` are the `k` of `air.hear` a receive sums (default `[0]`), `rx_gain` scales the receive, `bad_read` is a `[channel, k]` read whose value `radiate` throws away, `fail_receive` is `[channel, n]`:
/// the `n`-th `receive` of that channel reads `tx(9, 0)` and throws the value away, `panic_receive` the same with a panic, `rotate` turns the receive by a phase drawn from the context's key.
struct Probe {
    tag: String,
    window: u32,
    own: bool,
    reads: Vec<(u16, u32)>,
    hears: Vec<u32>,
    rx_gain: f64,
    bad_read: Option<(u16, u32)>,
    fail_receive: Option<(u16, u64)>,
    panic_receive: Option<(u16, u64)>,
    panic_radiate: Option<(u16, u64)>,
    huge: bool,
    rotate: Option<u64>,
}

fn pairs(value: &Json) -> Vec<(u16, u32)> {
    value.as_array().map(|items| items.iter().map(|item| (item[0].as_u64().unwrap() as u16, item[1].as_u64().unwrap() as u32)).collect()).unwrap_or_default()
}

fn make_probe(params: &Json, context: &FrontEndContext) -> Result<Box<dyn FrontEnd>, String> {
    if let Some(text) = params["refuse"].as_str() {
        return Err(text.to_owned());
    }
    let pair = |name: &str| params[name].as_array().map(|item| (item[0].as_u64().unwrap() as u16, item[1].as_u64().unwrap()));
    Ok(Box::new(Probe {
        tag: params["tag"].as_str().unwrap_or("untagged").to_owned(),
        window: params["window"].as_u64().unwrap_or(0) as u32,
        own: params["own"].as_bool().unwrap_or(true),
        reads: pairs(&params["reads"]),
        hears: params["hears"].as_array().map_or_else(|| vec![0], |items| items.iter().map(|k| k.as_u64().unwrap() as u32).collect()),
        rx_gain: params["rx_gain"].as_f64().unwrap_or(1.0),
        bad_read: pairs(&params["bad_read"]).first().copied(),
        fail_receive: pair("fail_receive"),
        panic_receive: pair("panic_receive"),
        panic_radiate: pair("panic_radiate"),
        huge: params["huge"].as_bool().unwrap_or(false),
        rotate: params["rotate"].as_bool().unwrap_or(false).then_some(context.key),
    }))
}

impl FrontEnd for Probe {
    fn window(&self) -> u32 {
        self.window
    }

    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>) {
        let mut n = 0;
        count(&self.tag, |calls| {
            let entry = calls.radiate.entry(port).or_default();
            *entry += 1;
            n = *entry;
        });
        if self.panic_radiate == Some((port, n)) {
            panic!("the front end panics in radiate");
        }
        if self.own {
            out.extend(rf.tx(port, 0));
        }
        for (c, k) in &self.reads {
            out.extend(rf.tx(*c, *k));
        }
        if let (true, Some(own)) = (self.huge, rf.tx(port, 0)) {
            // two finite tones whose sum overflows an `f64` (CH-14)
            out.extend([Tone::new(Iq { re: 1.7e308, im: 0.0 }, own.frequency_hz), Tone::new(Iq { re: 1.7e308, im: 0.0 }, own.frequency_hz)]);
        }
        if let Some((c, k)) = self.bad_read {
            let _ = rf.tx(c, k);
        }
    }

    fn receive(&self, channel: u16, own_frequency_hz: f64, rf: &Rf, air: &Air) -> Iq {
        let n = {
            let mut n = 0;
            count(&self.tag, |calls| {
                let entry = calls.receive.entry(channel).or_default();
                *entry += 1;
                n = *entry;
            });
            n
        };
        if self.fail_receive == Some((channel, n)) {
            let _ = rf.tx(9, 0);
        }
        if self.panic_receive == Some((channel, n)) {
            panic!("the front end panics");
        }
        let mut sum = Iq::ZERO;
        for k in &self.hears {
            sum = sum + air.hear(own_frequency_hz, *k);
        }
        let mut sum = sum * self.rx_gain;
        if let Some(key) = self.rotate {
            let at = rf.at();
            let phase = (ezsdr_sim::draw(key, (at.num / at.den) as u64) % 1000) as f64 / 1000.0 * std::f64::consts::TAU;
            sum = Iq { re: sum.re * phase.cos() - sum.im * phase.sin(), im: sum.re * phase.sin() + sum.im * phase.cos() };
        }
        sum
    }
}

/// A front end that writes nothing: every method is the trait's default.
struct Identity;

impl FrontEnd for Identity {}

/// A front end that writes only `receive` (half of the paths' sum); `radiate` is the trait's default.
struct Half;

impl FrontEnd for Half {
    fn receive(&self, _channel: u16, own_frequency_hz: f64, _rf: &Rf, air: &Air) -> Iq {
        air.hear(own_frequency_hz, 0) * 0.5
    }
}

pub(super) fn fe_stages() -> Vec<StageImpl> {
    vec![
        StageImpl { id: "test.fe".to_owned(), hash: "test.fe 1".to_owned(), make: Make::FrontEnd(make_probe) },
        StageImpl { id: "test.default".to_owned(), hash: "test.default 1".to_owned(), make: Make::FrontEnd(|_, _| Ok(Box::new(Identity))) },
        StageImpl { id: "test.half".to_owned(), hash: "test.half 1".to_owned(), make: Make::FrontEnd(|_, _| Ok(Box::new(Half))) },
    ]
}

/// The `frontend` object of `sim.radios.<radio>` for a probe: the parameters `extra` writes, the model and the hash.
pub(super) fn fe(tag: &str, extra: Json) -> Json {
    let mut object = json!({ "model": "test.fe", "hash": "test.fe 1", "tag": tag });
    for (name, value) in extra.as_object().expect("parameters are an object") {
        object[name] = value.clone();
    }
    object
}

pub(super) fn coupling(tx: &str, tx_channel: u16, rx: &str, rx_channel: u16) -> Json {
    json!({ "tx": tx, "tx_channel": tx_channel, "rx": rx, "rx_channel": rx_channel, "gain_db": 0.0 })
}

fn rate(hz: f64) -> Scalar {
    Scalar::try_from(hz).unwrap()
}

/// A prepared, armed Mock of the Run `world`, started at tick 0.
fn start(world: &World, options: Options<'_>) -> Radio {
    let mut stages = fe_stages();
    stages.extend(options.stages.clone());
    let mut radio = prepare(world, Options { stages, ..options }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    radio
}

/// Transmit channels 0 and 1, each in its own stream at the rates asked; receive channel 0 at 1 MS/s.
fn two_streams(tx0_hz: f64, tx1_hz: f64) -> Vec<(&'static str, Constraint)> {
    vec![("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c1.stream", eq(Scalar::from(1))), ("radio.tx.s0.sample_rate_hz", eq(rate(tx0_hz))), ("radio.tx.s1.sample_rate_hz", eq(rate(tx1_hz)))]
}

/// The one-channel loopback of `radio` (`tx0 -> rx0`) with a probe front end.
pub(super) fn self_loop(tag: &str, extra: Json) -> Json {
    json!({ "sim.seed": 5, "sim.channel": { "couplings": [coupling("radio", 0, "radio", 0)] }, "sim.radios": { "radio": { "frontend": fe(tag, extra) } } })
}

/// The refusal a `prepare` gives.
fn refused(world: &World, options: Options<'_>) -> String {
    prepare(world, Options { stages: fe_stages(), ..options }).err().expect("prepare must be refused").message
}

/// MR-44, CH-14: in order, a coupling from a transmit channel in no stream, a `make` that refuses and a window above 65 536 are refused at prepare, each in its own words, and nothing joins.
#[test]
fn mr_44_front_end_prepare_refusals() {
    let radio = ezsdr_kernel::spec::Ident::parse("radio").unwrap();
    let environment = |couplings: Vec<Json>, extra: Json| json!({ "sim.channel": { "couplings": couplings }, "sim.radios": { "radio": { "frontend": fe("p1", extra) } } });
    // (a) transmit channel 1 is coupled but in no stream (the default Run has stream 0 only).
    let world = World::new(environment(vec![coupling("radio", 1, "radio", 0)], json!({})));
    assert_eq!(
        refused(&world, Options::default()),
        "MR-44: sim.radios.radio.frontend: transmit channel 1 is coupled to the medium (sim.channel.couplings) but is in no transmit stream; put it in a stream or write couplings without it"
    );
    assert!(!world.medium.has_joined(&radio), "a refused prepare joins nothing");
    // (b) `make` refuses.
    let world = World::new(environment(vec![coupling("radio", 0, "radio", 0)], json!({ "refuse": "unknown field `taps`" })));
    assert_eq!(refused(&world, Options::default()), "MR-44: sim.radios.radio.frontend (test.fe): unknown field `taps`");
    assert!(!world.medium.has_joined(&radio));
    // (c) the window is above the limit; 65 536 itself is accepted.
    let world = World::new(environment(vec![coupling("radio", 0, "radio", 0)], json!({ "window": 70_000 })));
    assert_eq!(refused(&world, Options::default()), "MR-44: sim.radios.radio.frontend: test.fe asks for window 70000, above 65536");
    assert!(!world.medium.has_joined(&radio));
    let world = World::new(environment(vec![coupling("radio", 0, "radio", 0)], json!({ "window": 65_536 })));
    assert!(prepare(&world, Options { stages: fe_stages(), ..Options::default() }).is_ok(), "a window of 65536 is accepted");
    assert!(world.medium.has_joined(&radio));
    // All three at once: the first of the order, (a).
    let world = World::new(environment(vec![coupling("radio", 1, "radio", 0)], json!({ "refuse": "x", "window": 70_000 })));
    assert!(refused(&world, Options::default()).contains("is in no transmit stream"));
}

/// Q-V5-3(1): a radio without a front end keeps today's silent port: a coupling from a transmit channel in no stream is accepted.
#[test]
fn mr_44_a_radio_without_a_front_end_keeps_its_silent_port() {
    let world = World::new(json!({ "sim.channel": { "couplings": [coupling("radio", 1, "radio", 0)] } }));
    assert!(prepare(&world, Options::default()).is_ok(), "a radio without a front end is not refused");
}

/// CH-14, MR-35: a front end that only receives (it writes no `radiate`: the trait's default passes the port through) gives the receive channel `g` times the paths' sum: the receive path through the front end.
#[test]
fn c_a_receive_only_front_end() {
    let samples = ramp(100);
    let received = |with_front_end: bool| {
        let mut environment = self_loop("b1", json!({}));
        environment["sim.radios"]["radio"]["frontend"] = json!({ "model": "test.half", "hash": "test.half 1" });
        if !with_front_end {
            environment.as_object_mut().unwrap().remove("sim.radios");
        }
        let world = World::new(environment);
        let mut radio = start(&world, Options::default());
        step(&world, &mut [&mut radio], 0);
        radio.push(burst(&radio, &world, world.waveform(&samples), 5_000, false));
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 9_000_000);
        radio.received(0)[5_000..5_100].to_vec()
    };
    let plain = received(false);
    let halved = received(true);
    for (n, ((_, re, im), (_, plain_re, plain_im))) in halved.iter().zip(&plain).enumerate() {
        assert_eq!((*plain_re, *plain_im), (samples[n].0, samples[n].1), "the path without a front end passes the burst");
        assert_eq!((*re, *im), (wire(0.5 * f64::from(samples[n].0)), wire(0.5 * f64::from(samples[n].1))), "sample {n}");
    }
}

/// SE-6, CH-14: the context's key is the radio's own stream, so the seed and the radio's name change what a front end draws.
#[test]
fn c_the_key_changes_the_front_end() {
    let samples = ramp(100);
    let received = |seed: u64, name: &str, front_end: bool| {
        let mut environment = json!({ "sim.seed": seed, "sim.channel": { "couplings": [coupling(name, 0, name, 0)] } });
        if front_end {
            environment["sim.radios"] = json!({ name: { "frontend": fe("s1", json!({ "rotate": true })) } });
        }
        let world = World::new(environment);
        let mut radio = start(&world, Options { fragment: name, ..Options::default() });
        step(&world, &mut [&mut radio], 0);
        radio.push(burst(&radio, &world, world.waveform(&samples), 5_000, false));
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 9_000_000);
        radio.received(0)[5_000..5_100].iter().map(|(_, re, im)| (re.to_bits(), im.to_bits())).collect::<Vec<_>>()
    };
    assert_ne!(received(1, "radio", true), received(2, "radio", true), "the seed changes the draw");
    assert_ne!(received(1, "a", true), received(1, "b", true), "the radio's name changes the draw");
    assert_eq!(received(1, "radio", false), received(2, "radio", false), "without a front end the seed changes nothing (no noise)");
}

/// X (`a`: a front end, no receive link) and a reader Y (`b`, 1 MS/s, started at `y_start`): X's transmit channel 0 is a stream at `lo_hz` (not coupled), channel 1 a stream at `port_hz` coupled to Y's
/// receive 0, and the probe at X reads `reads` and nothing of its own; the reads are what Y hears.
struct Rig {
    world: World,
    a: Radio,
    b: Radio,
}

fn lo_rig(lo_hz: f64, port_hz: f64, window: u32, reads: Json, y_start: i64) -> Rig {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [coupling("a", 1, "b", 0)] },
        "sim.radios": { "a": { "frontend": fe("lo", json!({ "window": window, "own": false, "reads": reads })) } }
    });
    let world = World::new(environment);
    let constraints = two_streams(lo_hz, port_hz);
    let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", constraints: &constraints, unlinked: true, stages: fe_stages(), ..Options::default() }).unwrap();
    let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", stages: fe_stages(), ..Options::default() }).unwrap();
    a.mock.arm().unwrap();
    b.mock.arm().unwrap();
    a.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    b.mock.start(Some(TimePoint::new(ROOT, y_start))).unwrap();
    Rig { world, a, b }
}

impl Rig {
    /// A round: Y first, so that the floor it releases is the one X retires by.
    fn round(&mut self, tick: i64) {
        step(&self.world, &mut [&mut self.b, &mut self.a], tick);
    }

    /// Rounds at every wakeup the Mock asked for up to `tick`, then one at `tick` itself.
    fn until(&mut self, tick: i64) {
        until(&self.world, &mut [&mut self.b, &mut self.a], tick);
    }

    fn horizon(&self, channel: u16) -> Floor {
        self.world.medium.horizon(&Ident::parse("a").unwrap(), channel)
    }
}

/// Rounds of `radios` at every wakeup asked for up to `tick`, then one at `tick` itself.
fn until(world: &World, radios: &mut [&mut Radio], tick: i64) {
    while let Some(due) = world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()).filter(|due| *due <= tick) {
        step(world, radios, due);
    }
    step(world, radios, tick);
}

fn tick_of_floor(floor: Floor) -> i128 {
    match floor {
        Floor::From(at) => at.num.div_euclid(at.den),
        other => panic!("a floor was expected, not {other:?}"),
    }
}

/// What Y hears at the antenna instant `a` of what the probe reads, `rf.tx(0, k)`, when channel 0 played `wave` from label `start` on a clock of `c` ticks a sample and the port that radiates is a
/// clock of `port` ticks a sample (both from origin 0, no delay): the port point at or before `a`, the label of that instant on channel 0's clock, less `k`.
fn hears(a: i64, port: i64, c: i64, k: i64, start: i64, wave: &[(f32, f32)]) -> (f32, f32) {
    let point = a.div_euclid(port) * port;
    let label = point.div_euclid(c) - k;
    if (start..start + wave.len() as i64).contains(&label) { wave[(label - start) as usize] } else { (0.0, 0.0) }
}

/// Y's received samples `range` against what it should hear, from the rig's start `y_start`.
fn assert_heard(rig: &Rig, y_start: i64, range: std::ops::Range<usize>, want: impl Fn(i64) -> (f32, f32), what: &str) {
    let got = rig.b.received(0);
    for n in range {
        let a = y_start + 1_000 * n as i64;
        assert_eq!((got[n].1, got[n].2), want(a), "{what}: sample {n} at tick {a}");
    }
}

fn update_gain(radio: &Radio, channel: u16, gain: f64) -> Action {
    Action::UpdateParameter { target: tgt(&radio.id), key: key(&format!("radio.tx.c{channel}.gain_db")), value: Value::num(gain).unwrap(), class: UpdateClass::Cold, at: None }
}

/// CH-12, CH-14 (brief 5.1): `radiate` runs at a port point up to one port period before the horizon, so a channel that is faster than the port keeps `ceil(T_max / T_c)` labels more than the window.
/// X's LO is a stream at 200 kS/s (5 000 ticks a sample) and its port a stream at 1 kS/s (1 000 000); Y starts at tick 500 000, so its floor falls between port points: the Mock's first wakeup that
/// emits Y's samples is 2 499 001 (horizon label 499). LO labels `[0, 450)` end at tick 2 250 000: retiring by the window alone (read label 499) drops the LO; with `e_c = 200` the read label is 299
/// and the LO stays for Y's next 2 000 samples, which hear label 400 (port point 2 000 000) before the LO ends.
#[test]
fn c_retention_keeps_one_port_period_more() {
    let y_start = 500_000;
    let mut rig = lo_rig(200_000.0, 1_000.0, 0, json!([[0, 0]]), y_start);
    rig.round(0);
    let samples = ramp(430); // labels [20, 450): ticks [100 000, 2 250 000)
    rig.a.push(burst(&rig.a, &rig.world, rig.world.waveform(&samples), 20, false));
    rig.round(0);
    rig.until(2_500_000);
    assert_eq!(tick_of_floor(rig.horizon(0)), 2_500_000, "Y's floor after the round at 2 500 000");
    assert_eq!(rig.a.mock.retained().segments, 1, "the read label 499 - e_c = 299 is below the LO's end label 450");
    rig.until(4_500_000);
    assert_eq!(tick_of_floor(rig.horizon(0)), 4_500_000);
    assert_eq!(rig.a.mock.retained().segments, 0, "label 899 - 200 = 699 is past the end");
    let want = |a: i64| hears(a, 1_000_000, 5_000, 0, 20, &samples);
    assert_heard(&rig, y_start, 500..3_500, want, "the LO at the port point");
    assert_eq!(hears(2_999_500, 1_000_000, 5_000, 0, 20, &samples), samples[380], "(hand) a tick before 3 000 000 is port point 2 000 000, label 400, burst sample 380");
}

/// MR-33, CH-14: the fold keeps the same one port period more: a gain change at label 460 is not folded at horizon label 499, so a read at label 400 still sees the gain before it.
#[test]
fn c_fold_keeps_one_port_period_more() {
    let y_start = 500_000;
    let mut rig = lo_rig(200_000.0, 1_000.0, 0, json!([[0, 0]]), y_start);
    rig.round(0);
    let first = ramp(425); // labels [20, 445): ticks up to 2 225 000
    rig.a.push(burst(&rig.a, &rig.world, rig.world.waveform(&first), 20, false));
    rig.round(0);
    rig.until(2_230_000);
    // The gain change comes with the second burst, at label 460 (tick 2 300 000), outside the first burst.
    let second = ramp(40);
    rig.a.push(update_gain(&rig.a, 0, 6.0));
    rig.a.push(burst(&rig.a, &rig.world, rig.world.waveform(&second), 460, false));
    rig.round(2_230_000);
    rig.until(2_500_000);
    assert_eq!(tick_of_floor(rig.horizon(0)), 2_500_000);
    assert_eq!(rig.a.section("rejected"), json!([]), "the tune was admitted");
    let held = rig.a.mock.retained();
    assert_eq!(held.segments, 2, "both bursts stay: label 499 - 200 = 299 is below both ends");
    assert_eq!(held.tx_changes, 2, "the gain and frequency changes at label 460 are above the fold point 299: kept");
    rig.until(4_500_000);
    // Label 400 at port point 2 000 000 is the first burst, before the change: its own gain (1.0), exactly.
    let want = |a: i64| hears(a, 1_000_000, 5_000, 0, 20, &first);
    assert_heard(&rig, y_start, 1_500..3_000, want, "the first burst at its own gain");
}

/// CH-12, CH-14: a burst that ends at the horizon's label less one stays while the window reaches it. Both rates are 100 kS/s (10 000 ticks a sample), W = 4, so the LO and port are on one grid and
/// `e_c = 1`. At horizon 2 499 001 (label 249) the read label is 249 - 5 = 244; the LO ends at label 248. Without W the read would be 248 and drop it.
#[test]
fn c_retire_keeps_a_burst_end_inside_the_window() {
    let y_start = 500_000;
    let mut rig = lo_rig(100_000.0, 100_000.0, 4, json!([[0, 4]]), y_start);
    rig.round(0);
    let samples = ramp(48); // labels [200, 248)
    rig.a.push(burst(&rig.a, &rig.world, rig.world.waveform(&samples), 200, false));
    rig.round(0);
    rig.until(2_500_000);
    assert_eq!(tick_of_floor(rig.horizon(0)), 2_500_000);
    assert_eq!(rig.a.mock.retained().segments, 1, "label 248 is above the read label 244");
    rig.until(4_500_000);
    // Y's second 2 000 samples read `rf.tx(0, 4)` at port points 250, 251 (labels 246, 247: the last two of the LO) and then 252 (label 248, past the end).
    let want = |a: i64| hears(a, 10_000, 10_000, 4, 200, &samples);
    assert_heard(&rig, y_start, 1_900..2_030, want, "rf.tx(0, 4) at the window's bottom");
    assert_eq!(hears(2_500_000, 10_000, 10_000, 4, 200, &samples), samples[46], "(hand) port point label 250, less 4, is burst sample 46");
    assert_eq!(hears(2_520_000, 10_000, 10_000, 4, 200, &samples), (0.0, 0.0), "(hand) label 248 is past the end");
}

/// MR-33, CH-14: the fold keeps the window too. Both rates 10 kS/s (100 000 ticks), W = 8, e_c = 1: at horizon label 25 the fold point is 25 - 9 = 16; the gain change at label 24 stays (without W the
/// fold point is 24 and absorbs it). Y's second 2 000 samples are at port points of labels 25 ... 44 and read label `m - 8` with `rf.tx(0, 8)`: label 17 is the first burst (labels `[10, 18)`) at its own
/// gain, labels 18 ... 23 are the gap, label 24 the second burst at +6 dB.
#[test]
fn c_fold_keeps_a_tune_change_inside_the_window() {
    let y_start = 500_000;
    let mut rig = lo_rig(10_000.0, 10_000.0, 8, json!([[0, 8]]), y_start);
    rig.round(0);
    let first = ramp(8);
    rig.a.push(burst(&rig.a, &rig.world, rig.world.waveform(&first), 10, false));
    rig.round(0);
    rig.until(2_000_000);
    let second = ramp(10);
    rig.a.push(update_gain(&rig.a, 0, 6.0));
    rig.a.push(burst(&rig.a, &rig.world, rig.world.waveform(&second), 24, false));
    rig.round(2_000_000);
    rig.until(2_500_000);
    assert_eq!(tick_of_floor(rig.horizon(0)), 2_500_000);
    assert_eq!(rig.a.section("rejected"), json!([]));
    assert_eq!(rig.a.mock.retained().tx_changes, 2, "the change at label 24 is above the fold point 16");
    rig.until(4_500_000);
    let got = rig.b.received(0);
    assert_eq!((got[2_000].1, got[2_000].2), first[7], "(hand) port point 25 reads label 17, the first burst's sample 7, at gain 0 dB");
    assert_eq!((got[2_100].1, got[2_100].2), (0.0, 0.0), "(hand) port point 26 reads label 18, between the bursts");
    let amplitude = 10f64.powf(6.0 / 20.0);
    assert_eq!(got[2_700].1, wire(amplitude * f64::from(second[0].0)), "(hand) port point 32 reads label 24, the second burst's first sample, at 6 dB");
}

/// CH-12, CH-14: a repeat is one period in memory whatever the age, so an LO left on is readable 300 rounds later with no extra memory.
#[test]
fn c_a_repeat_lo_stays_readable() {
    let y_start = 500_000;
    let mut rig = lo_rig(200_000.0, 1_000.0, 0, json!([[0, 0]]), y_start);
    rig.round(0);
    let samples = ramp(1_000);
    rig.a.push(burst(&rig.a, &rig.world, rig.world.waveform(&samples), 20, true));
    rig.round(0);
    let mut rounds = 0;
    for tick in (1..=300).map(|round| round * 2_000_000 + 500_000) {
        rig.until(tick);
        rounds += 1;
        if rounds > 3 {
            assert_eq!(rig.a.mock.retained().segments, 1, "round {rounds}: the repeat stays");
        }
    }
    let got = rig.b.received(0);
    assert!(got.len() >= 590_000, "{}", got.len());
    for n in [got.len() - 1, got.len() - 1_000, 300_500] {
        let a = y_start + 1_000 * n as i64;
        let m = a.div_euclid(1_000_000);
        assert_eq!((got[n].1, got[n].2), samples[((200 * m - 20) % 1_000) as usize], "sample {n}");
    }
}

/// MR-32: a run without a front end retires exactly as before: a loopback's first emission round (tick 1 999 001) has horizon label 1 999; a burst ending at that label is dropped (the read label is the
/// horizon's, nothing is kept below it), one ending a label later stays.
#[test]
fn c_no_front_end_retains_as_before() {
    let retained_at_first_emission = |first_label: i64| {
        let world = World::new(loopback(None));
        let mut radio = start(&world, Options::default());
        step(&world, &mut [&mut radio], 0);
        radio.push(burst(&radio, &world, world.waveform(&ramp(16)), first_label, false));
        step(&world, &mut [&mut radio], 0);
        until(&world, &mut [&mut radio], 1_999_001);
        assert_eq!(tick_of_floor(world.medium.horizon(&Ident::parse("radio").unwrap(), 0)), 1_999_001);
        radio.mock.retained().segments
    };
    assert_eq!(retained_at_first_emission(1_983), 0, "labels [1983, 1999): the read label 1999 is not below the end 1999");
    assert_eq!(retained_at_first_emission(1_984), 1, "labels [1984, 2000): the end 2000 is above the read label 1999");
}

/// A sender `v` with no front end and a reader `y` with one of window 8, each at 1 MS/s from tick 0; `v` transmits to `y`.
fn reader_rig(front_end: Json) -> (World, Radio, Radio) {
    let environment = json!({ "sim.seed": 5, "sim.channel": { "couplings": [coupling("v", 0, "y", 0)] }, "sim.radios": { "y": { "frontend": front_end } } });
    let world = World::new(environment);
    let mut v = prepare(&world, Options { fragment: "v", id: "dev_v", unlinked: true, stages: fe_stages(), ..Options::default() }).unwrap();
    let mut y = prepare(&world, Options { fragment: "y", id: "dev_y", stages: fe_stages(), ..Options::default() }).unwrap();
    for radio in [&mut v, &mut y] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    (world, v, y)
}

/// CH-12, MR-35: a reader's floor is its window lower: Y reads `hear(own, 8)`, eight receive samples back, so V keeps a burst that ended inside those eight samples. V's burst ends at label 1 996; at the
/// round after Y's first emission Y's floor label is 1 999 - 8 = 1 991 (at 2 000 000: 1 992), below the end, so V keeps it, and Y's next samples 1 988 ... 2 003 hear it eight samples late.
#[test]
fn c_the_floor_is_lowered_by_the_window() {
    let (world, mut v, mut y) = reader_rig(fe("r8", json!({ "window": 8, "hears": [8] })));
    let samples = ramp(16); // labels [1 980, 1 996)
    step(&world, &mut [&mut y, &mut v], 0);
    v.push(burst(&v, &world, world.waveform(&samples), 1_980, false));
    step(&world, &mut [&mut y, &mut v], 0);
    until(&world, &mut [&mut y, &mut v], 2_500_000);
    let horizon = tick_of_floor(world.medium.horizon(&Ident::parse("v").unwrap(), 0));
    assert_eq!(horizon, 1_992_000, "Y's next sample is 2 000 (tick 2 000 000), eight samples lower");
    assert_eq!(v.mock.retained().segments, 1, "label 1 992 is below the burst's end 1 996");
    until(&world, &mut [&mut y, &mut v], 4_500_000);
    let got = y.received(0);
    assert!(got.len() >= 2_100, "both blocks were published: {} samples", got.len());
    for (n, sample) in got.iter().enumerate().take(2_100) {
        let want = if (1_988..2_004).contains(&n) { samples[n - 1_988] } else { (0.0, 0.0) };
        assert_eq!((sample.1, sample.2), want, "sample {n}");
    }
}

/// What a self-looped radio at 1 MS/s transmit and 100 kS/s receive retains round by round, with a front end of window `w`: `(tick, horizon tick, segments)` for every round. A burst of 16 samples every
/// 100 labels from label 200 (but not the one at 18 900), and the `special` burst, which ends exactly at the first emission round's read label.
fn slow_receiver(window: u32, special: Option<i64>) -> Vec<(i64, i128, usize)> {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [coupling("radio", 0, "radio", 0)] },
        "sim.radios": { "radio": { "frontend": fe("r3", json!({ "window": window, "hears": [window, 0] })) } }
    });
    let world = World::new(environment);
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.s0.sample_rate_hz", eq(rate(100_000.0)))];
    let mut radio = start(&world, Options { constraints: &constraints, ..Options::default() });
    step(&world, &mut [&mut radio], 0);
    let samples = ramp(16);
    // The Mock books in time order.
    let mut starts: Vec<i64> = (0..200).filter(|i| special.is_none() || *i != 187).map(|i| 200 + 100 * i).chain(special).collect();
    starts.sort_unstable();
    for start in starts {
        radio.push(burst(&radio, &world, world.waveform(&samples), start, false));
    }
    step(&world, &mut [&mut radio], 0);
    assert_eq!(radio.section("rejected"), json!([]), "every burst was admitted");
    let mut log = Vec::new();
    while let Some(due) = world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()).filter(|due| *due <= 60_000_000) {
        step(&world, &mut [&mut radio], due);
        log.push((due, tick_of_floor(world.medium.horizon(&Ident::parse("radio").unwrap(), 0)), radio.mock.retained().segments));
    }
    log
}

/// CH-12, CH-14: a repeat of 2 000 labels that is switched fifty times (each new repeat replaces the one before at its start, which becomes that one's end), read by a slow receiver (100 kS/s, window 100):
/// at every round the retained segments are the live repeat and each replaced one whose end (the next switch's start) is above the read label `floor(h / 1000) - W - e_c`. A block of the reader (20 ms) spans
/// several switches (every 6 ms), so more than two are held at times, and the last round holds the live one and at most the one before.
#[test]
fn c_a_switched_repeat_is_retained_by_the_slow_readers_floor() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [coupling("radio", 0, "radio", 0)] },
        "sim.radios": { "radio": { "frontend": fe("r3s", json!({ "window": 100, "hears": [100, 0] })) } }
    });
    let world = World::new(environment);
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.s0.sample_rate_hz", eq(rate(100_000.0)))];
    let mut radio = start(&world, Options { constraints: &constraints, ..Options::default() });
    step(&world, &mut [&mut radio], 0);
    radio.push(burst(&radio, &world, world.waveform(&ramp(2_000)), 200, true));
    step(&world, &mut [&mut radio], 0);
    // A switch needs a playing repeat and none pending: each round, once the last one has been playing for 5 ms, the next starts a millisecond (1 000 labels) later.
    let (mut last, mut starts, mut requested) = (200i64, Vec::<i64>::new(), 0);
    let (mut most, mut final_segments, mut rounds) = (0, 0, 0);
    while let Some(due) = world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()).filter(|due| *due <= 400_000_000) {
        let label = due / 1_000;
        if requested < 50 && label > last + 5_000 {
            last = label + 1_000;
            requested += 1;
            radio.push(super::radios::switch_burst(&radio, &world, world.waveform(&ramp(1_998 + requested % 3)), last));
        }
        step(&world, &mut [&mut radio], due);
        // The Mock rounds a switch to the playing repeat's period; the book's `switches` rows hold the boundary it took, which is what ends the replaced repeat.
        starts = radio.section("switches").as_array().unwrap().iter().map(|row| row["boundary"].as_i64().unwrap()).collect();
        let segments = radio.mock.retained().segments;
        let read = match world.medium.horizon(&Ident::parse("radio").unwrap(), 0) {
            Floor::From(at) => Some(at.num.div_euclid(at.den).div_euclid(1_000) as i64 - 100 - 1),
            _ => None,
        };
        // The first repeat ends at the first switch's start; the live one never ends.
        let expected = 1 + starts.iter().filter(|start| read.is_none_or(|read| **start > read)).count();
        assert_eq!(segments, expected, "round {due}: read label {read:?}, switch starts {starts:?}");
        most = most.max(segments);
        final_segments = segments;
        rounds += 1;
    }
    assert_eq!(radio.section("rejected"), json!([]));
    assert_eq!(starts.len(), 50, "all fifty switches were made");
    assert!(rounds < 1_000, "{rounds} rounds");
    assert!(most >= 3, "a slow reader holds several replaced repeats at once: {most}");
    assert!(final_segments <= 2, "after the last switch at most the live repeat and the one before: {final_segments}");
}

/// CH-12, CH-14, Q-V5-4: what a fast sender keeps for a slow reader with a window is a function of time: every round's retained segments are the bursts whose end is above the read label
/// `floor(h / 1000) - W - e_c` (h the horizon the round published, labels of the 1 MS/s channel, `e_c = 1` for the one channel), and the same Run with W = 0 keeps fewer. A burst ending exactly at the
/// read label of a round is dropped (`read >= end`).
#[test]
fn c_retention_of_a_fast_transmitter_and_a_slow_receiver() {
    // Bursts [200 + 100 i, 216 + 100 i) and one at [18 883, 18 899): the round at tick 20 000 000 publishes floor 20 000 000 - 100 * 10 000 = 19 000 000 (W = 100), read label 19 000 - 101 = 18 899.
    let ends: Vec<i64> = (0..200).filter(|i| *i != 187).map(|i| 216 + 100 * i).chain([18_899]).collect();
    let with_window = slow_receiver(100, Some(18_883));
    assert!(with_window.len() >= 3, "{with_window:?}");
    let mut dropped_at_the_boundary = false;
    for (tick, horizon, segments) in &with_window {
        let read = horizon.div_euclid(1_000) as i64 - 100 - 1;
        let expected = ends.iter().filter(|end| **end > read).count();
        assert_eq!(*segments, expected, "round {tick}: horizon {horizon}, read label {read}");
        dropped_at_the_boundary |= ends.contains(&read);
    }
    assert!(dropped_at_the_boundary, "a burst ended exactly at a round's read label and was dropped");
    let first_emission = with_window.iter().find(|(_, horizon, _)| *horizon > 0).expect("a round with a floor");
    assert_eq!(first_emission.1, 18_990_001, "(hand) the next sample is 2 000 at tick 20 000 000, the round is at 19 990 001, less 100 samples of 10 000");
    assert_eq!(first_emission.2, 13, "(hand) read label 18 889: the bursts ending above it, i = 188 ... 199 and the one ending at 18 899");
    let boundary = with_window.iter().find(|(_, horizon, _)| *horizon == 19_000_000).expect("the round at 20 000 000");
    assert_eq!(boundary.2, 12, "(hand) read label 18 899: the burst ending at 18 899 is dropped, i = 188 ... 199 stay");
    let without_window = slow_receiver(0, Some(18_883));
    let kept = |log: &[(i64, i128, usize)]| log.iter().map(|(_, _, segments)| *segments).max().unwrap();
    for (tick, horizon, segments) in &without_window {
        let read = horizon.div_euclid(1_000) as i64 - 1;
        assert_eq!(*segments, ends.iter().filter(|end| **end > read).count(), "W = 0, round {tick}");
    }
    let at_first = |log: &[(i64, i128, usize)]| log.iter().find(|(_, horizon, _)| *horizon > 0).map(|(_, _, segments)| *segments).unwrap();
    assert!(at_first(&without_window) < at_first(&with_window), "the window keeps more: {} against {}", at_first(&without_window), at_first(&with_window));
    assert_eq!(kept(&without_window), 200, "(hand) the bursts are held until a round publishes a floor");
}

/// How the failed reader's Run is ended in `failing_reader`.
#[derive(Clone, Copy, Debug)]
enum Ending {
    /// Rounds go on, then a Stop(Abort); the Abort carries out the Stop and returns the due work's error.
    Abort,
    /// Rounds go on, then a Stop(Orderly).
    Orderly,
}

struct Failed {
    /// Y's `receive` calls on channel 0 after every step, then after the failure, then after the Stop.
    counts: Vec<u64>,
    /// The first error of a step or of the Stop.
    error: Option<String>,
    /// The error (if any) of Y's `step` at each round before the Stop.
    round_errors: Vec<Option<String>>,
    /// Y's `step` right before the Stop: `None` if not made or it panicked.
    late_step: Option<Result<(), String>>,
    /// Y's Stop: `None` if it panicked.
    stop: Option<Result<(), String>>,
    rows: Vec<Json>,
    horizon: Floor,
    rejected: Json,
    panicked: bool,
    /// The Stop itself panicked.
    stop_panicked: bool,
}

/// V (no front end) transmits to Y (a probe that fails as `how` says; Y's `receive` is called once a sample); both at 1 MS/s from tick 0. Rounds run at every due wakeup before `stop_at`, a gain Action is pushed at
/// Y after the failure, then Y is stopped.
fn failing_reader(tag: &str, how: Json, ending: Ending, rounds_end: i64, stop_at: i64, step_before_stop: bool) -> Failed {
    let mut y_params = json!({ "hears": [0] });
    for (name, value) in how.as_object().unwrap() {
        y_params[name] = value.clone();
    }
    let environment = json!({ "sim.seed": 5, "sim.channel": { "couplings": [coupling("v", 0, "y", 0)] }, "sim.radios": { "y": { "frontend": fe(tag, y_params) } } });
    let world = World::new(environment);
    let mut v = prepare(&world, Options { fragment: "v", id: "dev_v", unlinked: true, stages: fe_stages(), ..Options::default() }).unwrap();
    // Two receive streams, so that the second one's end row is seen too.
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(1)))];
    let mut y = prepare(&world, Options { fragment: "y", id: "dev_y", constraints: &constraints, rx1: true, stages: fe_stages(), ..Options::default() }).unwrap();
    for radio in [&mut v, &mut y] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut y, &mut v], 0);
    v.push(burst(&v, &world, world.waveform(&ramp(200)), 100, false));
    step(&world, &mut [&mut y, &mut v], 0);
    let count = || calls(tag).receive.get(&0).copied().unwrap_or(0);
    let mut counts = Vec::new();
    let mut error = None;
    let mut round_errors = Vec::new();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        while let Some(due) = world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()).filter(|due| *due < rounds_end) {
            world.auth.advance_to(TimePoint::new(ROOT, due)).unwrap();
            v.mock.step(TimePoint::new(ROOT, due)).expect("V does not fail");
            let round = y.mock.step(TimePoint::new(ROOT, due)).err().map(|e| e.message);
            round_errors.push(round.clone());
            if let Some(message) = round {
                error.get_or_insert(message);
            }
            counts.push(count());
        }
    }));
    counts.push(count());
    world.auth.advance_to(TimePoint::new(ROOT, stop_at)).unwrap();
    y.push(update_gain(&y, 0, 3.0));
    let mut late_step = None;
    if step_before_stop {
        // A panic of the late step is kept as an `Err`, so the assert below sees it.
        late_step = Some(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| y.mock.step(TimePoint::new(ROOT, stop_at)).map(|_| ()).map_err(|e| e.message)))
                .unwrap_or_else(|_| Err("the late step panicked".to_owned())),
        );
        if let Some(Err(message)) = &late_step {
            error.get_or_insert(message.clone());
        }
    }
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match ending {
        Ending::Abort => y.mock.stop(StopMode::Abort),
        Ending::Orderly => y.mock.stop(StopMode::Orderly),
    }));
    let stop_panicked = stopped.is_err();
    let stop = stopped.ok().map(|result| result.map_err(|e| e.message));
    if let Some(Err(message)) = &stop {
        error.get_or_insert(message.clone());
    }
    counts.push(count());
    let rows = y.section("segments").as_array().cloned().unwrap_or_default().into_iter().filter(|row| row["direction"] == "rx").collect();
    step(&world, &mut [&mut v], stop_at);
    Failed {
        counts,
        error,
        round_errors,
        late_step,
        stop,
        rows,
        horizon: world.medium.horizon(&Ident::parse("v").unwrap(), 0),
        rejected: y.section("rejected"),
        panicked: result.is_err(),
        stop_panicked,
    }
}

/// MR-45, MR-44: a successful receive stage on channel 0 and a failing front end on channel 1 of the same radio, both channels in ONE stream (one `'channels` loop, so a mark dropped after the stage would show): after the failure neither channel's user code runs again (the mark is not dropped after the stage).
#[test]
fn mr_45_a_failed_reader_with_a_stage_on_channel_zero_calls_nothing_again() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [coupling("v", 0, "y", 0), coupling("v", 0, "y", 1)] },
        "sim.radios": { "y": { "frontend": fe("f1e", json!({ "fail_receive": [1, 2500] })), "rx": { "0": { "stages": [super::radios::recorder("f1e-rx")] } } } }
    });
    let world = World::new(environment);
    let mut stages = fe_stages();
    stages.extend(super::radios::test_stages());
    let mut v = prepare(&world, Options { fragment: "v", id: "dev_v", unlinked: true, stages: stages.clone(), ..Options::default() }).unwrap();
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(0)))];
    let mut y = prepare(&world, Options { fragment: "y", id: "dev_y", constraints: &constraints, stages, ..Options::default() }).unwrap();
    for radio in [&mut v, &mut y] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut y, &mut v], 0);
    let mut errors = 0;
    let mut seen = None;
    while let Some(due) = world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()).filter(|due| *due < 9_000_000) {
        world.auth.advance_to(TimePoint::new(ROOT, due)).unwrap();
        v.mock.step(TimePoint::new(ROOT, due)).unwrap();
        errors += usize::from(y.mock.step(TimePoint::new(ROOT, due)).is_err());
        let now = (calls("f1e").receive.get(&0).copied(), calls("f1e").receive.get(&1).copied(), super::radios::trace("f1e-rx").processed.len());
        if errors == 1 && seen.is_none() {
            seen = Some(now);
        }
        assert!(seen.is_none() || seen == Some(now), "round {due}: nothing runs after the failure: {seen:?} then {now:?}");
    }
    y.mock.stop(StopMode::Abort).ok();
    assert_eq!(errors, 1);
    let (zero, one, stage_calls) = seen.unwrap();
    assert_eq!((zero, one), (Some(4_000), Some(2_500)), "(hand) channel 0 is read for the whole second block (4 000 calls) before channel 1 fails at its 2 500th");
    assert_eq!(super::radios::trace("f1e-rx").processed.len(), stage_calls, "the stage is not called after the failure");
}

/// MR-44 (the panic path, where no `Err` arm sets the mark): the same rig as the test above with a front end that PANICS in the 2 500-th `receive` of channel 1, after the stage of channel 0 succeeded in the same
/// publish. The mark that was set before the channels and kept after the stage stays set through the panic, so no later round calls user code of Y (the counts of the front end and of the stage stay).
#[test]
fn mr_45_a_panic_after_a_stage_on_channel_zero_calls_nothing_again() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [coupling("v", 0, "y", 0), coupling("v", 0, "y", 1)] },
        "sim.radios": { "y": { "frontend": fe("f1p", json!({ "panic_receive": [1, 2500] })), "rx": { "0": { "stages": [super::radios::recorder("f1p-rx")] } } } }
    });
    let world = World::new(environment);
    let mut stages = fe_stages();
    stages.extend(super::radios::test_stages());
    let mut v = prepare(&world, Options { fragment: "v", id: "dev_v", unlinked: true, stages: stages.clone(), ..Options::default() }).unwrap();
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(0)))];
    let mut y = prepare(&world, Options { fragment: "y", id: "dev_y", constraints: &constraints, stages, ..Options::default() }).unwrap();
    for radio in [&mut v, &mut y] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut y, &mut v], 0);
    let mut panics = 0;
    let mut seen = None;
    // The rounds are fixed, not the Authority's wakeups: a Y that panicked schedules none.
    for due in [1_999_001, 3_999_001, 5_999_001, 7_999_001] {
        world.auth.advance_to(TimePoint::new(ROOT, due)).unwrap();
        v.mock.step(TimePoint::new(ROOT, due)).unwrap();
        panics += usize::from(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| y.mock.step(TimePoint::new(ROOT, due)))).is_err());
        let now = (calls("f1p").receive.get(&0).copied(), calls("f1p").receive.get(&1).copied(), super::radios::trace("f1p-rx").processed.len());
        if panics == 1 && seen.is_none() {
            seen = Some(now);
        }
        assert!(seen.is_none() || seen == Some(now), "round {due}: nothing runs after the panic: {seen:?} then {now:?}");
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| y.mock.stop(StopMode::Abort)));
    assert_eq!(panics, 1);
    assert_eq!(seen.unwrap().1, Some(2_500), "(hand) channel 1 panics at its 2 500-th `receive`");
}

/// MR-44, MR-45 (the panic path): Y has no front end of its own and X's `radiate` PANICS in Y's field (its 2 500-th call). The mark is set before the channels for the medium's front end, not for Y's own window, so
/// it stays through the panic and Y calls no user code again (X's `radiate` count stays).
#[test]
fn mr_45_a_reader_without_a_front_end_latches_a_panic_too() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [coupling("x", 0, "y", 0)] },
        "sim.radios": { "x": { "frontend": fe("f2p", json!({ "panic_radiate": [0, 2500] })) } }
    });
    let world = World::new(environment);
    let mut x = prepare(&world, Options { fragment: "x", id: "dev_x", unlinked: true, stages: fe_stages(), ..Options::default() }).unwrap();
    let mut y = prepare(&world, Options { fragment: "y", id: "dev_y", stages: fe_stages(), ..Options::default() }).unwrap();
    for radio in [&mut x, &mut y] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut y, &mut x], 0);
    let mut panics = 0;
    let mut seen = None;
    for tick in [2_500_000, 4_500_000, 6_500_000, 8_500_000] {
        world.auth.advance_to(TimePoint::new(ROOT, tick)).unwrap();
        let _ = x.mock.step(TimePoint::new(ROOT, tick));
        panics += usize::from(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| y.mock.step(TimePoint::new(ROOT, tick)))).is_err());
        let radiated = calls("f2p").radiate.get(&0).copied().unwrap_or(0);
        if panics == 1 && seen.is_none() {
            seen = Some(radiated);
        }
        assert!(seen.is_none() || seen == Some(radiated), "round {tick}: Y calls no user code after the panic: {seen:?} then {radiated}");
    }
    assert_eq!(panics, 1);
    assert_eq!(seen, Some(2_500), "(hand) X's `radiate` panics at its 2 500-th call");
}

const FAILED_TEXT: &str = "MR-45: sim.radios.y.frontend (test.fe) read tx(9, 0), beyond its 2 transmit channels";

/// MR-45, MR-44: after Y's front end failed in block two (its 2 500-th `receive`) nothing calls user code of Y again, in whichever way the Run goes on: more rounds then Stop(Abort), then Stop(Orderly), a failure
/// in the Stop's own last publish, and a panic. Every case has published one block first, ends Y's receive segment, and the failed Y no longer holds V's segment (the horizon of V's path is `Never`).
#[test]
fn mr_45_a_failed_reader_never_calls_user_code_again() {
    // (name, how, ending, rounds end, stop at, receives when the rounds end, receives at the end, the Stop's own work fails or panics)
    let cases = [
        ("step-abort", json!({ "fail_receive": [0, 2500] }), Ending::Abort, 9_000_000, 9_000_000, 2_500, 2_500, false),
        ("step-orderly", json!({ "fail_receive": [0, 2500] }), Ending::Orderly, 9_000_000, 9_000_000, 2_500, 2_500, false),
        ("tail", json!({ "fail_receive": [0, 4001] }), Ending::Orderly, 4_000_500, 4_000_500, 4_000, 4_001, true),
        ("abort-due", json!({ "fail_receive": [0, 2500] }), Ending::Abort, 3_000_000, 4_100_000, 2_000, 2_500, true),
        ("panic-abort", json!({ "panic_receive": [0, 2500] }), Ending::Abort, 9_000_000, 9_000_000, 2_500, 2_500, false),
        ("panic-orderly", json!({ "panic_receive": [0, 2500] }), Ending::Orderly, 9_000_000, 9_000_000, 2_500, 2_500, false),
        ("panic-in-stop", json!({ "panic_receive": [0, 4001] }), Ending::Orderly, 4_000_500, 4_000_500, 4_000, 4_001, true),
    ];
    for (name, how, ending, rounds_end, stop_at, when_rounds_end, calls_made, in_stop) in cases {
        let failed = failing_reader(&format!("f1-{name}"), how, ending, rounds_end, stop_at, name != "abort-due");
        let after_failure = failed.counts[failed.counts.len() - 2];
        assert_eq!(after_failure, when_rounds_end, "{name}: the count when the rounds end");
        assert_eq!(*failed.counts.last().unwrap(), calls_made, "{name}: the Stop, the Action and every later step call no `receive`: {:?}", failed.counts);
        assert!(failed.counts.contains(&2_000), "{name}: one block was published first: {:?}", failed.counts);
        assert_eq!(failed.horizon, Floor::Never, "{name}: Y's claim on V's segment is gone");
        assert_eq!(failed.rows.len(), 2, "{name}: both of Y's receive streams have their end row: {:?}", failed.rows);
        assert!(failed.rows.iter().all(|row| row["ended_at"].is_object()), "{name}: the end rows name an instant: {:?}", failed.rows);
        let panics = name.starts_with("panic");
        assert_eq!(failed.panicked, panics && !in_stop, "{name}: the rounds' panic");
        assert_eq!(failed.stop_panicked, panics && in_stop, "{name}: the Stop's own panic, raised after `rx_finish`");
        if !panics {
            assert_eq!(failed.error.as_deref(), Some(FAILED_TEXT), "{name}");
        }
        // Each call's own result: the failure is reported once, by the call it happened in; every step and the Stop after it is `Ok`.
        let failures = |results: &mut dyn Iterator<Item = &Option<String>>| results.flatten().cloned().collect::<Vec<_>>();
        let (in_rounds, expected_rounds) = (failures(&mut failed.round_errors.iter()), if panics || in_stop { Vec::new() } else { vec![FAILED_TEXT.to_owned()] });
        assert_eq!(in_rounds, expected_rounds, "{name}: the rounds' errors");
        assert!(failed.late_step.as_ref().is_none_or(|result| result.is_ok()), "{name}: the step after the failure is `Ok`: {:?}", failed.late_step);
        let expected_stop = match (panics && in_stop, !panics && in_stop) {
            (true, _) => None,
            (_, true) => Some(Err(FAILED_TEXT.to_owned())),
            _ => Some(Ok(())),
        };
        assert_eq!(failed.stop, expected_stop, "{name}: the Stop's own result");
    }
}

/// MR-45, MR-44: Y has no front end and reads X's; X's `radiate` panics in the 4 001st call, which is inside the first publish of Y's orderly Stop (the tail, after 4 000 samples of two blocks). The panic reaches the Stop after Y's `rx_finish`
/// and `release`, and no later round calls X's `radiate` again for Y.
#[test]
fn mr_45_a_panic_of_the_senders_radiate_in_an_orderly_tail() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [coupling("x", 0, "y", 0)] },
        "sim.radios": { "x": { "frontend": fe("f1c", json!({ "panic_radiate": [0, 4001] })) } }
    });
    let world = World::new(environment);
    let mut x = prepare(&world, Options { fragment: "x", id: "dev_x", unlinked: true, stages: fe_stages(), ..Options::default() }).unwrap();
    let mut y = prepare(&world, Options { fragment: "y", id: "dev_y", stages: fe_stages(), ..Options::default() }).unwrap();
    for radio in [&mut x, &mut y] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut y, &mut x], 0);
    let radiated = || calls("f1c").radiate.get(&0).copied().unwrap_or(0);
    while let Some(due) = world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()).filter(|due| *due < 4_000_500) {
        world.auth.advance_to(TimePoint::new(ROOT, due)).unwrap();
        x.mock.step(TimePoint::new(ROOT, due)).unwrap();
        y.mock.step(TimePoint::new(ROOT, due)).expect("no failure before the tail");
    }
    assert_eq!(radiated(), 4_000, "(hand) two blocks of 2 000 samples, one `radiate` a sample");
    world.auth.advance_to(TimePoint::new(ROOT, 4_000_500)).unwrap();
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| y.mock.stop(StopMode::Orderly)));
    assert!(stopped.is_err(), "the panic of the other radio's `radiate` reaches the Stop of the reader");
    assert_eq!(radiated(), 4_001, "the tail called `radiate` once, and no more after it failed");
    let rows: Vec<Json> = y.section("segments").as_array().cloned().unwrap_or_default().into_iter().filter(|row| row["direction"] == "rx").collect();
    assert!(!rows.is_empty() && rows.iter().all(|row| row["ended_at"].is_object()), "Y's receive segments are ended: {rows:?}");
    assert_eq!(world.medium.horizon(&Ident::parse("x").unwrap(), 0), Floor::Never, "Y released its claim on X's transmit channel");
}

/// MR-45, CH-14: a finite tone whose sum with another overflows (before: a NaN that the reader's quantizer turned into a silent 0): Y has no front end and X's front end gave two tones at port 0 that make the sum not finite, which
/// fails Y's step with the owner's text naming X, and the failure is not a silence in a block that Y published.
#[test]
fn mr_45_a_tone_that_overflows_the_sum_fails_the_reader() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [coupling("x", 0, "y", 0)] },
        "sim.radios": { "x": { "frontend": fe("f2c", json!({ "huge": true })) } }
    });
    let world = World::new(environment);
    let mut x = prepare(&world, Options { fragment: "x", id: "dev_x", unlinked: true, stages: fe_stages(), ..Options::default() }).unwrap();
    let mut y = prepare(&world, Options { fragment: "y", id: "dev_y", stages: fe_stages(), ..Options::default() }).unwrap();
    for radio in [&mut x, &mut y] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut y, &mut x], 0);
    x.push(burst(&x, &world, world.waveform(&ramp(200)), 100, false));
    step(&world, &mut [&mut y, &mut x], 0);
    let mut first = None;
    for tick in [2_500_000, 4_500_000] {
        world.auth.advance_to(TimePoint::new(ROOT, tick)).unwrap();
        x.mock.step(TimePoint::new(ROOT, tick)).unwrap();
        let error = y.mock.step(TimePoint::new(ROOT, tick)).err().map(|e| e.message);
        match first {
            None => {
                assert_eq!(error.as_deref(), Some("MR-45: sim.radios.x.frontend (test.fe) gave a tone at port 0 that makes the received sum not finite"));
                first = Some(());
            }
            Some(()) => assert_eq!(error, None, "round {tick}: Y calls no user code after the failure"),
        }
    }
    assert!(first.is_some());
}

/// MR-44 (Q2): an Action after a front end failure is refused with the text that names stages and front ends alike.
#[test]
fn mr_45_actions_after_a_front_end_failure() {
    let failed = failing_reader("f3", json!({ "fail_receive": [0, 2500] }), Ending::Abort, 9_000_000, 9_000_000, true);
    let reasons: Vec<_> = failed.rejected.as_array().unwrap().iter().map(|row| row["reason"].as_str().unwrap().to_owned()).collect();
    assert!(reasons.iter().any(|reason| reason == "MR-44: a stage or front end failed earlier in this Run; the radio takes no more Actions"), "{reasons:?}");
}

/// MR-44: a Run with a front end and no failure keeps taking Actions: the mark is down once every channel has passed.
#[test]
fn mr_45_a_front_end_run_without_failure_takes_actions() {
    let world = World::new(self_loop("f1b", json!({})));
    let mut radio = start(&world, Options::default());
    step(&world, &mut [&mut radio], 0);
    until(&world, &mut [&mut radio], 2_500_000);
    assert!(calls("f1b").receive.get(&0).copied().unwrap_or(0) >= 2_000, "a block was published");
    radio.push(update_gain(&radio, 0, 3.0));
    step(&world, &mut [&mut radio], 2_500_000);
    assert_eq!(radio.section("rejected"), json!([]), "the Action is not refused");
}

/// MR-45, MR-44 (brief section 5): the mark stands for the radio that reads, not for the radio whose front end failed: Y has no front end of its own, X's `radiate` fails in Y's field and Y calls no user
/// code again (X's `radiate` count stays).
#[test]
fn mr_45_a_reader_without_a_front_end_latches_too() {
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [coupling("x", 0, "y", 0)] },
        "sim.radios": { "x": { "frontend": fe("f2", json!({ "bad_read": [[9, 0]] })) } }
    });
    let world = World::new(environment);
    let mut x = prepare(&world, Options { fragment: "x", id: "dev_x", unlinked: true, stages: fe_stages(), ..Options::default() }).unwrap();
    let mut y = prepare(&world, Options { fragment: "y", id: "dev_y", stages: fe_stages(), ..Options::default() }).unwrap();
    for radio in [&mut x, &mut y] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut y, &mut x], 0);
    let mut first = None;
    for tick in [2_500_000, 4_500_000, 6_500_000, 8_500_000] {
        world.auth.advance_to(TimePoint::new(ROOT, tick)).unwrap();
        let _ = x.mock.step(TimePoint::new(ROOT, tick));
        let error = y.mock.step(TimePoint::new(ROOT, tick)).err().map(|e| e.message);
        let radiated = calls("f2").radiate.get(&0).copied().unwrap_or(0);
        match first {
            None => {
                assert_eq!(error.as_deref(), Some("MR-45: sim.radios.x.frontend (test.fe) read tx(9, 0), beyond its 2 transmit channels"));
                first = Some(radiated);
            }
            Some(count) => assert_eq!((error, radiated), (None, count), "round {tick}: Y calls no user code after the failure"),
        }
    }
    assert!(first.unwrap() > 0);
}

/// CH-14 (Q-V5-1, carried from C-2's review m5): the default front end (every method the trait's own), is the radio without one, bit for bit, when the radio has transmit and receive
/// delays: the port's path delay and the receive's are the same in both.
#[test]
fn c_the_default_front_end_equals_no_front_end_with_delays() {
    let samples = ramp(100);
    let received = |front_end: bool, delays: bool| {
        let mut environment = self_loop("m5", json!({}));
        environment["sim.radios"]["radio"]["frontend"] = json!({ "model": "test.default", "hash": "test.default 1" });
        if !front_end {
            environment.as_object_mut().unwrap().remove("sim.radios");
        }
        if delays {
            let radio = environment["sim.radios"]["radio"].take();
            let mut radio = if radio.is_null() { json!({}) } else { radio };
            radio["tx"] = json!({ "0": { "tx_delay_samples": { "1000000": 37 } } });
            radio["rx"] = json!({ "0": { "rx_delay_samples": { "1000000": 5 } } });
            environment["sim.radios"] = json!({ "radio": radio });
        }
        let world = World::new(environment);
        let mut radio = start(&world, Options::default());
        step(&world, &mut [&mut radio], 0);
        radio.push(burst(&radio, &world, world.waveform(&samples), 5_000, false));
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 9_000_000);
        radio.received(0).iter().map(|(k, re, im)| (*k, re.to_bits(), im.to_bits())).collect::<Vec<_>>()
    };
    let plain = received(false, false);
    let delayed_plain = received(false, true);
    let delayed_front_end = received(true, true);
    assert_eq!(delayed_plain, delayed_front_end, "a default front end changes nothing, with delays");
    assert_ne!(plain, delayed_plain, "the delays do something: the rig is not vacuous");
    let first = |rows: &[(i64, u32, u32)]| rows.iter().find(|(_, re, im)| f32::from_bits(*re) != 0.0 || f32::from_bits(*im) != 0.0).map(|row| row.0).unwrap();
    assert_eq!(first(&delayed_plain) - first(&plain), 42, "(hand) 37 transmit and 5 receive samples");
}

/// The sample clock's domain of transmit stream `stream` of `radio`.
fn tx_domain_of(radio: &Radio, world: &World, stream: u32) -> ClockDomainId {
    world.clocks.sample_clock_records().iter().rev().find(|record| record.stream() == Some(&rid(&format!("{}/tx/s{stream}", radio.id)))).unwrap().domain
}

/// MR-45: a front end that fails in channel 0's receive names its radio and model, stops there (channel 0's later samples and channel 1 are not called) and the step returns the error once.
#[test]
fn mr_45_a_front_end_failure_names_its_radio_and_model() {
    let mut environment = self_loop("p3", json!({ "fail_receive": [0, 7] }));
    environment["sim.radios"]["radio"]["rx"] = json!({ "0": { "stages": [super::radios::recorder("p3-rx")] } });
    let world = World::new(environment);
    let constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(0)))];
    let mut radio = start(&world, Options { constraints: &constraints, stages: super::radios::test_stages(), ..Options::default() });
    try_step(&world, &mut radio, 0).unwrap();
    let error = try_step(&world, &mut radio, 2_500_000).expect_err("the front end failed in the first block");
    assert_eq!(error.message, "MR-45: sim.radios.radio.frontend (test.fe) read tx(9, 0), beyond its 2 transmit channels");
    let calls = calls("p3");
    assert_eq!(calls.receive.get(&0), Some(&7), "channel 0's `receive` is called up to the failed sample and no further");
    assert_eq!(calls.receive.get(&1), None, "channel 1 of the same stream is not reached (`break 'channels`)");
    assert_eq!(super::radios::trace("p3-rx").processed.len(), 0, "channel 0's stage did not run: the failure is in its field loop");
    try_step(&world, &mut radio, 4_500_000).expect("the failure is reported once");
    assert_eq!(super::front_end::calls("p3").receive.get(&0), Some(&7));
}

/// CH-9, CH-14: the order of two radios' steps in a round changes nothing a front end hears. X has two ports of different periods (4 000 and 5 000 ticks) coupled to Y, reads `rf.tx(c, 0)` and `rf.tx(c, 2)`,
/// Y hears `0` and `2`; a burst begins at a round's own tick (label 400, tick 1 600 000) and a Stop between rounds cuts it after three samples (the third starts before the Stop's tick 1 611 999, the fourth after).
/// The two radios also hear each other: B's port 0 is coupled to A's receive, and in the round of tick 3 999 001, in which both publish their second block, A's port 0 gets a burst (label 1 000, tick 4 000 000) and B's gets one
/// (label 4 000, tick 4 000 000), so a change of what is sent and a publish share a round in both directions. What each hears is compared bit for bit between the orders and against a hand computation that quantizes the sum on its own.
#[test]
fn ch_09_a_front_end_does_not_depend_on_the_stepping_order() {
    let run = |a_first: bool| {
        let environment = json!({
            "sim.seed": 5,
            "sim.channel": { "couplings": [coupling("a", 0, "b", 0), coupling("a", 1, "b", 0), coupling("b", 0, "a", 0)] },
            "sim.radios": {
                "a": { "frontend": fe("f4a", json!({ "window": 2, "reads": [[0, 2], [1, 2]] })) },
                "b": { "frontend": fe("f4b", json!({ "window": 2, "hears": [0, 2] })) }
            }
        });
        let world = World::new(environment);
        let constraints = two_streams(250_000.0, 200_000.0);
        let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", constraints: &constraints, stages: fe_stages(), ..Options::default() }).unwrap();
        let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", stages: fe_stages(), ..Options::default() }).unwrap();
        for radio in [&mut a, &mut b] {
            radio.mock.arm().unwrap();
            radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        }
        let wave0 = world.waveform(&ramp(40));
        let wave1 = world.waveform(&ramp(30));
        ordered(&world, &mut a, &mut b, 0, a_first);
        a.push(burst(&a, &world, wave0, 5, false));
        a.push(Action::TxBurst {
            target: tgt("dev_a/tx/s1"),
            waveform: wave1.into(),
            repeat: false,
            at: AbsoluteDeadline::new(TimePoint::new(tx_domain_of(&a, &world, 1), 4)),
            requested_at: None,
            late_policy: LatePolicy::SendAsapAndFlag,
            metadata: BTreeMap::new(),
        });
        ordered(&world, &mut a, &mut b, 0, a_first);
        let to = |world: &World, a: &mut Radio, b: &mut Radio, until: i64| {
            while let Some(due) = world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()).filter(|due| *due <= until) {
                ordered(world, a, b, due, a_first);
            }
        };
        to(&world, &mut a, &mut b, 1_600_000);
        // A burst whose first sample is this round's own tick (label 400 of 4 000 ticks), and a Stop that cuts it after three samples, between rounds.
        let late_label = 400;
        ordered(&world, &mut a, &mut b, 1_600_000, a_first);
        a.push(burst(&a, &world, world.waveform(&ramp(6)), late_label, false));
        ordered(&world, &mut a, &mut b, 1_600_000, a_first);
        to(&world, &mut a, &mut b, 1_611_998);
        a.push(Action::Stop { target: Some(tgt("dev_a/tx/s0")) });
        ordered(&world, &mut a, &mut b, 1_611_999, a_first);
        // The round in which both radios publish their second block (samples 2 000..4 000, the last at 3 999 000): both get a burst that starts at tick 4 000 000, pushed before that round.
        to(&world, &mut a, &mut b, 3_999_000);
        assert_eq!(world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()), Some(3_999_001), "(hand) the next round is the one that publishes both second blocks");
        a.push(burst(&a, &world, world.waveform(&ramp(20)), 1_000, false));
        b.push(burst(&b, &world, world.waveform(&ramp(25)), 4_000, false));
        to(&world, &mut a, &mut b, 6_000_000);
        (b.received(0), a.received(0), records(&a).len(), late_label)
    };
    let (first, a_first_heard, bursts_first, late_label) = run(true);
    let (second, a_second_heard, bursts_second, _) = run(false);
    assert_eq!(first, second, "the received samples do not depend on the stepping order");
    assert_eq!(a_first_heard, a_second_heard, "nor do A's");
    assert_eq!(bursts_first, bursts_second);
    assert!(first.iter().any(|(_, re, im)| *re != 0.0 || *im != 0.0), "the rig is not vacuous");
    // (hand) Y hears the antenna instants `a` and `a - 2 000` (its own period 1 000); at each, both ports' points `p` (4 000 and 5 000 ticks) radiate `tx(q, 0)` and `tx(0, 2)` and `tx(1, 2)`.
    let (wave0, wave1, late, wave_in_round) = (ramp(40), ramp(30), ramp(6), ramp(20));
    let periods = [4_000, 5_000];
    assert_eq!((first.len(), a_first_heard.len()), (6_000, 6_000), "three blocks of 2 000 samples each");
    let tx = |x: i64, port: usize, c: usize, k: i64| -> (f32, f32) {
        let (re, im) = if c == 0 {
            let (a, b, c) = (hears(x, periods[port], 4_000, k, 5, &wave0), hears(x, periods[port], 4_000, k, late_label, &late[..3]), hears(x, periods[port], 4_000, k, 1_000, &wave_in_round));
            (a.0 + b.0 + c.0, a.1 + b.1 + c.1)
        } else {
            hears(x, periods[port], 5_000, k, 4, &wave1)
        };
        (re, im)
    };
    let mut heard_something = 0;
    for (n, got) in first.iter().enumerate() {
        let a = 1_000 * n as i64;
        let (mut re, mut im) = (0.0, 0.0);
        for x in [a, a - 2_000] {
            for port in 0..2 {
                for (c, k) in [(port, 0), (0, 2), (1, 2)] {
                    let t = tx(x, port, c, k);
                    re += t.0;
                    im += t.1;
                }
            }
        }
        heard_something += usize::from(re != 0.0);
        // The hand sum of a few single-precision values (the ramps) is exact, so it is the received value to the bit, with no tolerance.
        assert_eq!((got.1, got.2), (re, im), "sample {n} at tick {a}: heard ({}, {}), by hand ({re}, {im})", got.1, got.2);
    }
    assert!(heard_something > 100, "the oracle is not vacuous");
    // A hears B's port 0 (period 1 000, B's channel 0 at 1 000) from label 4 000 on, the burst that began in the round that published A's second block: the first sample that can hear it is 4 000.
    let burst_b = ramp(25);
    for (n, got) in a_first_heard.iter().enumerate() {
        let want = hears(1_000 * n as i64, 1_000, 1_000, 0, 4_000, &burst_b);
        assert_eq!((got.1, got.2), want, "A's sample {n} at tick {}", 1_000 * n);
    }
    assert!(
        a_first_heard[4_000..4_025].iter().all(|(_, re, _)| *re != 0.0) && a_first_heard[..4_000].iter().all(|(_, re, im)| (*re, *im) == (0.0, 0.0)),
        "A hears B's burst from its first sample and nothing before"
    );
    assert!(first[1_600..1_640].iter().any(|(_, re, _)| *re != 0.0), "the burst that starts at a round's tick and is cut by the Stop is heard");
}

/// What a run of `twin_run` gives: Y's received samples, X's retained segments after every round and X's horizon of channel 1 at the end.
struct Twin {
    received: Vec<(i64, f32, f32)>,
    segments: Vec<usize>,
    tx_changes: Vec<usize>,
    /// How many bursts were booked in all.
    pushed: usize,
    horizon: Floor,
}

/// A schedule of bursts and gain changes made from `seed`, played on X's LO (channel 0, 10 kS/s) and port (channel 1) streams, read by Y with a window `window` front end. With `pin`, a receiver Z that is
/// never stepped couples to X's port: its horizon stays Unknown, so X retires and folds nothing, which is the twin the real run must hear the same as.
fn twin_run(seed: u64, window: u32, pin: bool) -> Twin {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move |bound: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % bound
    };
    let mut couplings = vec![coupling("a", 1, "b", 0)];
    if pin {
        couplings.push(coupling("a", 1, "z", 0));
    }
    // X reads the LO as far back as its whole window; Y has a window of its own and hears the port now and `window` receive samples ago.
    let reads = json!([[0, window], [0, 0]]);
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": couplings },
        "sim.radios": {
            "a": { "frontend": fe("r1", json!({ "window": window, "own": false, "reads": reads })) },
            "b": { "frontend": fe("r1y", json!({ "window": window, "hears": [window, 0] })) }
        }
    });
    let world = World::new(environment);
    // Two transmit periods: the LO's 100 000 ticks, the port's 200 000.
    let constraints = two_streams(10_000.0, 5_000.0);
    let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", constraints: &constraints, unlinked: true, stages: fe_stages(), ..Options::default() }).unwrap();
    let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", stages: fe_stages(), ..Options::default() }).unwrap();
    let z = pin.then(|| prepare(&world, Options { fragment: "z", id: "dev_z", stages: fe_stages(), ..Options::default() }).unwrap());
    let mut z = z;
    a.mock.arm().unwrap();
    b.mock.arm().unwrap();
    a.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    b.mock.start(Some(TimePoint::new(ROOT, 500_000))).unwrap();
    if let Some(z) = z.as_mut() {
        z.mock.arm().unwrap();
        z.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut b, &mut a], 0);
    let marker = |stream: u16, k: i16, len: i64| -> Vec<(f32, f32)> { (0..len).map(|n| (d(((stream as i16 + 1) * 100 + k * 7 + n as i16) % 900), d(-(k * 3 + n as i16 + 1)))).collect() };
    // The port's bursts are all booked at once, at random starts in time order with gaps.
    let (mut pushed, mut label, mut k) = (0usize, 10 + next(5) as i64, 0);
    while label < 70 {
        let len = 2 + next(5) as i64;
        a.push(Action::TxBurst {
            target: tgt("dev_a/tx/s1"),
            waveform: world.waveform(&marker(1, k, len)).into(),
            repeat: false,
            at: AbsoluteDeadline::new(TimePoint::new(tx_domain_of(&a, &world, 1), label)),
            requested_at: None,
            late_policy: LatePolicy::SendAsapAndFlag,
            metadata: BTreeMap::new(),
        });
        pushed += 1;
        label += len + 6 + next(8) as i64;
        k += 1;
    }
    step(&world, &mut [&mut b, &mut a], 0);
    // The LO's bursts come one at a time, at fixed ticks that both runs step at, each with a gain change before it (a change is accepted once the burst before has ended).
    let schedule: Vec<(i64, i64, f64)> = (0..6).map(|_| (2 + next(5) as i64, 8 + next(6) as i64, f64::from(next(12) as u32) - 6.0)).collect();
    // On every third seed the LO is a repeat of 20 labels that is switched five times, and `rf.tx(0, W)` reads across the switches (a switch is accepted once a repeat plays, hence the later first tick).
    let repeating = seed % 3 == 0;
    let forced: Vec<i64> = (0..if repeating { 5 } else { 6 }).map(|i| if repeating { 1_500_000 + 3_500_000 * i } else { 1_000_000 + 2_800_000 * i }).collect();
    if repeating {
        a.push(burst(&a, &world, world.waveform(&marker(0, 90 + (seed % 50) as i16, 20)), 12, true));
        pushed += 1;
        step(&world, &mut [&mut b, &mut a], 0);
    }
    let mut segments = Vec::new();
    let mut tx_changes = Vec::new();
    let mut at = 0usize;
    loop {
        let due = world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()).filter(|due| *due <= 17_000_000);
        let tick = match (due, forced.get(at).copied()) {
            (Some(due), Some(forced)) if forced <= due => forced,
            (Some(due), _) => due,
            (None, Some(forced)) => forced,
            (None, None) => break,
        };
        if forced.get(at) == Some(&tick) {
            let (len, gap, gain) = schedule[at];
            let start = tick / 100_000 + 2 + if repeating { gap % 4 } else { gap };
            if repeating {
                // A switch replaces the repeat: no new segment is retained beyond the one it ends.
                a.push(super::radios::switch_burst(&a, &world, world.waveform(&marker(0, (seed % 50) as i16 + at as i16, 20)), start));
                pushed += 1;
            } else {
                a.push(update_gain(&a, 0, gain));
                a.push(burst(&a, &world, world.waveform(&marker(0, at as i16, len)), start, false));
                pushed += 1;
            }
            at += 1;
        }
        step(&world, &mut [&mut b, &mut a], tick);
        segments.push(a.mock.retained().segments);
        tx_changes.push(a.mock.retained().tx_changes);
    }
    assert_eq!(a.section("rejected"), json!([]), "seed {seed}: every burst and gain change was admitted");
    Twin { received: b.received(0), segments, tx_changes, pushed, horizon: world.medium.horizon(&Ident::parse("a").unwrap(), 1) }
}

/// CH-12, CH-14: what retirement and folding drop, a front end of any window can do without: over 100 seeds and windows 0, 1, 3, 17 the reader hears exactly what it hears when a pin keeps everything, and the pin's
/// run really did keep everything while the real run retired.
#[test]
fn c_retention_matches_a_twin_that_keeps_everything() {
    let mut informative = 0;
    let mut folded = false;
    let mut schedules = std::collections::BTreeSet::new();
    for seed in 0..100u64 {
        let window = [0, 1, 3, 17][seed as usize % 4];
        let base = twin_run(seed, window, false);
        let twin = twin_run(seed, window, true);
        assert_eq!(twin.horizon, Floor::Unknown, "seed {seed}: the pin never publishes");
        assert_eq!(base.received.len(), twin.received.len(), "seed {seed}");
        for (n, (got, want)) in base.received.iter().zip(&twin.received).enumerate() {
            assert_eq!((got.0, got.1.to_bits(), got.2.to_bits()), (want.0, want.1.to_bits(), want.2.to_bits()), "seed {seed} window {window}: sample {n}");
        }
        assert!(twin.segments.windows(2).all(|pair| pair[0] <= pair[1]), "seed {seed}: the twin retires nothing");
        assert!(twin.tx_changes.windows(2).all(|pair| pair[0] <= pair[1]), "seed {seed}: the twin folds nothing");
        assert_eq!(*twin.segments.last().unwrap(), twin.pushed, "seed {seed}: the twin kept every burst");
        assert_eq!(base.pushed, twin.pushed, "seed {seed}");
        folded |= base.tx_changes.iter().zip(&twin.tx_changes).any(|(real, kept)| real < kept);
        if base.segments.iter().zip(&twin.segments).any(|(real, kept)| real < kept) && base.received.iter().any(|(_, re, im)| *re != 0.0 || *im != 0.0) {
            informative += 1;
        }
        schedules.insert(base.received.iter().map(|(_, re, im)| (re.to_bits(), im.to_bits())).collect::<Vec<_>>());
    }
    assert!(informative >= 50, "only {informative} of 100 seeds retired something while Y heard a marker");
    assert!(folded, "some seed folded a gain change that the twin kept");
    assert_eq!(schedules.len(), 100, "every seed makes a different schedule");
}

/// S2-2 (CH-15): X has a front end whose LO (channel 0, a stream at `lo_hz`) and port (channel 1, a stream at 1 MS/s) both carry 45 samples of transmit path delay, as an x3xx's do, so the budget
/// of X's port into Y is the least of the two, 45 LO periods, plus the coupling's 500 ns; Y is an `ideal` receiver at 1 MS/s. The probe reads the LO (`reads`), nothing of its own, and Y hears it at the port.
fn delayed_rig(lo_hz: f64, window: u32, reads: Json) -> Rig {
    let delays = |hz: f64| json!({ (hz as u64).to_string(): 45 });
    let environment = json!({
        "sim.seed": 5,
        "sim.channel": { "couplings": [{ "tx": "a", "tx_channel": 1, "rx": "b", "rx_channel": 0, "gain_db": 0.0, "delay_ns": 500 }] },
        "sim.radios": { "a": {
            "frontend": fe("delayed", json!({ "window": window, "own": false, "reads": reads })),
            "tx": { "0": { "tx_delay_samples": delays(lo_hz) }, "1": { "tx_delay_samples": delays(1_000_000.0) } }
        } }
    });
    let world = World::new(environment);
    let constraints = two_streams(lo_hz, 1_000_000.0);
    let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", constraints: &constraints, unlinked: true, stages: fe_stages(), ..Options::default() }).unwrap();
    let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", stages: fe_stages(), ..Options::default() }).unwrap();
    for radio in [&mut a, &mut b] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    Rig { world, a, b }
}

impl Rig {
    /// Rounds at every wakeup up to `tick` in the order `a_first` says.
    fn ordered_until(&mut self, tick: i64, a_first: bool) {
        while let Some(due) = self.world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()).filter(|due| *due <= tick) {
            ordered(&self.world, &mut self.a, &mut self.b, due, a_first);
        }
        ordered(&self.world, &mut self.a, &mut self.b, tick, a_first);
    }
}

/// CH-9, CH-15: a LO burst that begins at a round's own tick is read by Y's window in the same round or the next whichever radio steps first, so the order does not change what Y hears. The budget
/// is the least over X's transmit channels (CH-15), and `windows` says so: LO at 200 MS/s leaves 45 LO periods and the coupling's 500 ns (725 ticks, under one IQ period): a hold; at 10 MS/s 5 000 ticks: shrunk;
/// at the IQ's own rate 45 500 ticks, over the full 16 000: full.
#[test]
fn ch_09_s2_a_front_end_reads_only_settled_lo() {
    for (lo_hz, window, kernel) in [(200_000_000.0, "0/1", "zoh"), (10_000_000.0, "5000/1", "shrunk"), (1_000_000.0, "16000/1", "full")] {
        let run = |a_first: bool| {
            let mut rig = delayed_rig(lo_hz, 2, json!([[0, 0], [0, 2]]));
            rig.ordered_until(0, a_first);
            // The burst is booked for the first LO label at or after V = 3 999 001, the round in which Y publishes its second block, and the one round at V steps X and Y in the order under test.
            let v = 3_999_001;
            rig.ordered_until(v - 1, a_first);
            assert_eq!(rig.world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()), Some(v), "V is Y's publish round");
            let first = (v * lo_hz as i64 + 999_999_999) / 1_000_000_000;
            rig.a.push(burst(&rig.a, &rig.world, rig.world.waveform(&ramp(400)), first, false));
            ordered(&rig.world, &mut rig.a, &mut rig.b, v, a_first);
            rig.ordered_until(9_000_000, a_first);
            (rig.b.received(0), rows_of(&rig.b))
        };
        let (first, rows_first) = run(true);
        let (second, rows_second) = run(false);
        assert_eq!(first, second, "LO {lo_hz}: the order of the steps changes nothing Y hears");
        assert_eq!(rows_first, rows_second);
        assert_eq!(rows_first, vec![json!({ "coupling": 0, "tx": "a", "tx_channel": 1, "rx_channel": 0, "window_ticks": window, "kernel": kernel })], "LO {lo_hz}");
        assert!(first.iter().any(|(_, re, im)| *re != 0.0 || *im != 0.0), "LO {lo_hz}: Y hears the LO burst");
    }
}

fn rows_of(radio: &Radio) -> Vec<Json> {
    radio.section("windows").as_array().unwrap().clone()
}

/// CH-12, CH-14, CH-15: X's front end has a window of 4 (LO bursts are read at `tx(0, 0)` and `tx(0, 4)`, Y hears at `0` and `4`) and the port's path is `full` (16 000 ticks): the horizon keeps `W_p + W_fe + e_c`.
/// A twin whose receiver Z is never stepped retires nothing; Y hears the same bit for bit while the unpinned X retires, and the LO bursts end just before block boundaries so a window reaches them from the next block.
#[test]
fn ch_12_s2_a_front_end_at_its_full_window() {
    let run = |pin: bool| {
        let couplings = if pin { json!([coupling("a", 1, "b", 0), coupling("a", 1, "z", 0)]) } else { json!([coupling("a", 1, "b", 0)]) };
        let delays = json!({ "1000000": 45 });
        let environment = json!({
            "sim.seed": 5,
            "sim.channel": { "couplings": couplings },
            "sim.radios": { "a": {
                "frontend": fe("full", json!({ "window": 4, "own": false, "reads": [[0, 0], [0, 4]], "hears": [0] })),
                "tx": { "0": { "tx_delay_samples": delays.clone() }, "1": { "tx_delay_samples": delays } }
            }, "b": { "frontend": fe("fullb", json!({ "window": 4, "hears": [0, 4] })) } }
        });
        let world = World::new(environment);
        // The port is 100 kHz off Y's tune: no pass-through, the kernel's 33 points.
        let mut constraints = two_streams(1_000_000.0, 1_000_000.0);
        constraints.push(("radio.tx.c0.frequency_hz", eq(rate(1_000_100_000.0))));
        let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", constraints: &constraints, unlinked: true, stages: fe_stages(), ..Options::default() }).unwrap();
        let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", stages: fe_stages(), ..Options::default() }).unwrap();
        let mut z = pin.then(|| prepare(&world, Options { fragment: "z", id: "dev_z", stages: fe_stages(), ..Options::default() }).unwrap());
        for radio in [Some(&mut a), Some(&mut b), z.as_mut()].into_iter().flatten() {
            radio.mock.arm().unwrap();
            radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        }
        step(&world, &mut [&mut b, &mut a], 0);
        // Ten LO bursts of 20 samples that end 60 samples before a block boundary.
        for i in 1..=10_i64 {
            let label = 2_000 * i - 60 - 20;
            a.push(burst(&a, &world, world.waveform(&wave(20)), label, false));
        }
        step(&world, &mut [&mut b, &mut a], 0);
        // The round that publishes Y's first block (1 999 001): the burst of block 1 ends at label 1 940, 60 labels before the boundary, 15 000 ticks (the LO's 45 samples of path delay are on the air
        // after it) before Y's next sample, which still reads back `W_p` = 16 000 ticks, so X holds all ten bursts: the oldest retained label is the horizon's `W_p + W_fe + e_c` back (CH-12).
        until(&world, &mut [&mut b, &mut a], 1_999_001);
        if !pin {
            assert_eq!(a.mock.retained().segments, 10, "no burst is retired while Y's next block can still read it");
        }
        until(&world, &mut [&mut b, &mut a], 24_000_000);
        let kept = a.mock.retained().segments;
        if !pin {
            // X keeps what Y's next sample can still read: Y's floor (its next sample, 24 000 000, less its window of 4 samples) less the path's reach, which is `W_p` = 16 000 ticks (the full kernel;
            // the transmit delays are in the budget, not in the shift), CH-12.
            let floor = tick_of_floor(world.medium.horizon(&Ident::parse("a").unwrap(), 1));
            assert_eq!(floor, 24_000_000 - 4_000 - 16_000, "the horizon reaches W_p further back");
        }
        (b.received(0), kept)
    };
    let (unpinned, kept) = run(false);
    let (pinned, pinned_kept) = run(true);
    assert!(pinned_kept > kept, "the unpinned X retired what the twin kept ({kept} against {pinned_kept})");
    assert_eq!(unpinned, pinned, "Y hears the same with or without the pin");
    assert!(unpinned.iter().filter(|(_, re, im)| *re != 0.0 || *im != 0.0).count() >= 150, "Y hears the bursts");
}

/// `len` samples on the sc16 grid whose two parts differ.
fn wave(len: usize) -> Vec<(f32, f32)> {
    (0..len).map(|n| (d((((n * 37 + 11) % 400) as i16 - 200) * 40), d((((n * 53 + 5) % 300) as i16 - 150) * 50))).collect()
}
