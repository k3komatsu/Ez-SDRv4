//! #144: a transmit segment is retired once no receiver can read it, and what any receiver hears does not change (spec 11 CH-12, spec 09 MR-32, MR-35).
//!
//! Each scenario is a driver that returns an [`Outcome`]; a test runs it with and without the **pin**: a receiver `z` joined to the medium, coupled from every transmit channel under
//! test and never stepped, whose floor stays `Unknown`, so nothing is retired from those channels. The pinned run is the in-process reference for what the receivers hear (CH-11:
//! same build, same platform); the noiseless `ideal` scenarios also carry a golden hash taken on the tree before the change.

use super::*;

/// Every received sample of every channel as `(sample, re bits, im bits)`.
type Capture = Vec<Vec<(i64, u32, u32)>>;

struct Outcome {
    capture: Vec<Capture>,
    sections: Vec<serde_json::Value>,
    /// The number of retained segments of the first radio after each round, and the round's tick.
    kept: Vec<usize>,
    ticks: Vec<i64>,
    /// The changes the first radio's transmit timelines and its receive timelines hold, after each round.
    changes: Vec<(usize, usize)>,
}

pub(super) fn capture_of(radio: &Radio) -> Capture {
    radio.received_all().into_iter().map(|channel| channel.into_iter().map(|(k, re, im)| (k, re.to_bits(), im.to_bits())).collect()).collect()
}

/// Every section of the instance, by name, as one JSON object.
fn sections_of(radio: &Radio) -> serde_json::Value {
    let map: serde_json::Map<String, serde_json::Value> = radio.mock.instance().sections.iter().map(|(name, value)| (name.to_string(), value.clone())).collect();
    serde_json::Value::Object(map)
}

pub(super) fn hash_of(capture: &Capture) -> String {
    let mut hasher = ezsdr_kernel::hash::ContentHasher::new();
    for (channel, samples) in capture.iter().enumerate() {
        for (k, re, im) in samples {
            for bytes in [(channel as u64).to_le_bytes().to_vec(), k.to_le_bytes().to_vec(), re.to_le_bytes().to_vec(), im.to_le_bytes().to_vec()] {
                hasher.update(&bytes);
            }
        }
    }
    hasher.finish().to_string()
}

fn tick_of(due: TimePoint) -> i64 {
    due.ticks_in(ROOT).unwrap()
}

/// The marker waveform of burst `k`: 16 samples whose amplitude depends on `k`, so a wrong or missing burst shows.
fn marker(k: usize) -> Vec<(f32, f32)> {
    (0..16).map(|n| (d(((k % 200) as i16 + 1) * 40 + n as i16), d(-(((k % 100) as i16 + 1) * 20) - n as i16))).collect()
}

fn loopback_with_pin(pin: bool, noise: Option<f64>) -> serde_json::Value {
    let mut couplings = vec![json!({ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 })];
    if pin {
        couplings.push(json!({ "tx": "radio", "tx_channel": 0, "rx": "z", "rx_channel": 0, "gain_db": 0.0 }));
    }
    let mut channel = json!({ "couplings": couplings });
    if let Some(noise) = noise {
        channel["noise_dbfs"] = json!({ "radio": noise });
    }
    json!({ "sim.seed": 5, "sim.channel": channel })
}

/// Overlays extra environment sections (S1a-2's drivers pass `sim.radios`) on a base document.
fn with_extra(mut environment: serde_json::Value, extra: &serde_json::Value) -> serde_json::Value {
    if let Some(extra) = extra.as_object() {
        for (name, value) in extra {
            environment[name] = value.clone();
        }
    }
    environment
}

/// A loopback radio `mock`, and the pin `z` when asked; both armed and started at tick 0.
fn loopback_rig(pin: bool, noise: Option<f64>) -> (World, Radio, Option<Radio>) {
    loopback_rig_in(loopback_with_pin(pin, noise), pin)
}

pub(super) fn loopback_rig_in(environment: serde_json::Value, pin: bool) -> (World, Radio, Option<Radio>) {
    let world = World::new(environment);
    let mut radio = prepare(&world, Options::default()).unwrap();
    let z = pin.then(|| prepare(&world, Options { fragment: "z", id: "dev_z", ..Options::default() }).unwrap());
    let mut z = z;
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    if let Some(z) = z.as_mut() {
        z.mock.arm().unwrap();
        z.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut radio], 0);
    (world, radio, z)
}

fn ideal_delays(fragment: &str, key: &str) -> serde_json::Value {
    json!({ "sim.radios": { fragment: {
        "tx": { "0": { "tx_delay_samples": { key: 37 } } },
        "rx": { "0": { "rx_delay_samples": { key: 5 } } }
    } } })
}

/// Rounds at every due wakeup up to `until`, and at each tick of `extra` (ascending) that comes first; `each` runs before each round with the round's tick and may push Actions.
fn rounds_at(world: &World, radio: &mut Radio, until: i64, extra: &[i64], mut each: impl FnMut(&World, &mut Radio, i64), log: &mut Log) {
    let (kept, round_ticks, changes) = (&mut log.0, &mut log.1, &mut log.2);
    let mut extra = extra.iter().copied().peekable();
    loop {
        let due = world.auth.next_due().map(tick_of).filter(|t| *t <= until);
        let t = match (due, extra.peek().copied()) {
            (Some(due), Some(forced)) if forced < due => extra.next().unwrap(),
            (Some(due), _) => due,
            (None, Some(forced)) if forced <= until => extra.next().unwrap(),
            _ => break,
        };
        each(world, radio, t);
        step(world, &mut [&mut *radio], t);
        kept.push(retained_segments(radio));
        round_ticks.push(t);
        let held = radio.mock.retained();
        changes.push((held.tx_changes, held.rx_changes));
    }
}

fn rounds(world: &World, radio: &mut Radio, until: i64, each: impl FnMut(&World, &mut Radio, i64), log: &mut Log) {
    rounds_at(world, radio, until, &[], each, log);
}

/// The kept counts and the ticks of the rounds.
#[derive(Default)]
struct Log(Vec<usize>, Vec<i64>, Vec<(usize, usize)>);

fn retained_segments(radio: &Radio) -> usize {
    radio.mock.retained().segments
}

fn finish(radio: &Radio, log: Log) -> Outcome {
    Outcome { capture: vec![capture_of(radio)], sections: vec![sections_of(radio)], kept: log.0, ticks: log.1, changes: log.2 }
}

/// S1: `n` bursts of 16 samples every 100 samples on a loopback, admitted six milliseconds ahead of their start, then two more blocks with no Action.
fn s1(environment: &serde_json::Value, pin: bool, noise: Option<f64>, n: usize) -> Outcome {
    s1_with(environment, pin, noise, n, None)
}

/// [`s1`] with the receive link a `Block` link that holds `limit` blocks and is never drained (RM-38): the receiver discards, `next` runs ahead of `undelivered`.
fn s1_with(environment: &serde_json::Value, pin: bool, noise: Option<f64>, n: usize, limit: Option<usize>) -> Outcome {
    let (world, mut radio, _z) = loopback_rig_in(with_extra(loopback_with_pin(pin, noise), environment), pin);
    *radio.link.limit.lock().unwrap() = limit;
    let start_tick = |k: usize| (2_000 + 100 * k as i64) * 1_000;
    let mut next = 0;
    let mut kept = Log::default();
    let last = start_tick(n - 1);
    rounds(
        &world,
        &mut radio,
        last + 12_000_000,
        |world, radio, t| {
            while next < n && start_tick(next) <= t + 6_000_000 {
                let waveform = world.waveform(&marker(next));
                radio.push(burst(radio, world, waveform, 2_000 + 100 * next as i64, false));
                next += 1;
            }
        },
        &mut kept,
    );
    assert_eq!(next, n);
    finish(&radio, kept)
}

/// S3: a 1 000-sample repeat, fifty blocks, a Stop, then ten more blocks with no Action.
fn s3(environment: &serde_json::Value, pin: bool) -> (Outcome, i64) {
    let (world, mut radio, _z) = loopback_rig_in(with_extra(loopback_with_pin(pin, None), environment), pin);
    let mut kept = Log::default();
    let stop_at = 100_000_000;
    let mut pushed = (false, false);
    rounds(
        &world,
        &mut radio,
        stop_at + 20_000_000,
        |world, radio, t| {
            if !pushed.0 {
                let waveform = world.waveform(&ramp(1_000));
                radio.push(burst(radio, world, waveform, 2_000, true));
                pushed.0 = true;
            }
            if !pushed.1 && t >= stop_at {
                radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
                pushed.1 = true;
            }
        },
        &mut kept,
    );
    (finish(&radio, kept), stop_at)
}

/// S4a: 300 short bursts, then three admitted finite bookings `B1` (2 000 samples), `B2` (500, just after `B1`) and `B3` (500, later), and a Stop `stop_off` samples after `B1` starts:
/// 1 500 cuts `B1` and withdraws `B2` and `B3`; 2 300 cuts `B2` and withdraws `B3`.
fn s4a(environment: &serde_json::Value, pin: bool, stop_off: i64) -> Outcome {
    let (world, mut radio, _z) = loopback_rig_in(with_extra(loopback_with_pin(pin, None), environment), pin);
    let mut kept = Log::default();
    let mut next = 0;
    let base = 2_000 + 100 * 300 + 4_000;
    let stop_tick = (base + stop_off) * 1_000;
    let mut book = false;
    rounds_at(
        &world,
        &mut radio,
        (base + 12_000) * 1_000,
        &[stop_tick],
        |world, radio, t| {
            while next < 300 && (2_000 + 100 * next as i64) * 1_000 <= t + 6_000_000 {
                let waveform = world.waveform(&marker(next));
                radio.push(burst(radio, world, waveform, 2_000 + 100 * next as i64, false));
                next += 1;
            }
            if !book && t >= (base - 8_000) * 1_000 {
                for (at, len, level) in [(base, 2_000usize, 0.5f32), (base + 2_100, 500, 0.25), (base + 5_000, 500, 0.125)] {
                    let waveform = world.waveform(&vec![(level, -level); len]);
                    radio.push(burst(radio, world, waveform, at, false));
                }
                book = true;
            }
            if t == stop_tick {
                radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
            }
        },
        &mut kept,
    );
    finish(&radio, kept)
}

const GOLDEN_S1: &str = "sha256:78e40d5846498dbc232da35637613d728ed84f59edafb6460eeb9c7a64cf018d";
const GOLDEN_S3: &str = "sha256:1d0f20a061bfb88bddec98c13730ad99f4eae3501e8f0799a87402c0c28527ea";
const GOLDEN_S4A1: &str = "sha256:a09a659f70dcc450119aacbc0c5046131baa7d0414b6dc70ed617c8187911e7b";
const GOLDEN_S4A2: &str = "sha256:fecc9009f7a8d795ed46f24be36c797e93a5e7fa6616d3b8c8214537bf5b76b6";

fn nonzero(capture: &Capture) -> usize {
    capture.iter().flatten().filter(|(_, re, im)| *re != 0 || *im != 0).count()
}

fn section_of(outcome: &Outcome, radio: usize, name: &str) -> serde_json::Value {
    outcome.sections[radio][format!("ezsdr.radio.mock.{name}")].clone()
}

/// The pin keeps what it can still be asked for: nothing is retired, so it holds every segment a cut did not withdraw.
fn assert_same_signal(unpinned: &Outcome, pinned: &Outcome) {
    assert_eq!(unpinned.capture, pinned.capture, "what the receivers hear does not depend on retiring");
    assert_eq!(unpinned.sections, pinned.sections, "nor do the records");
}

/// S1 (seq 1, 9): a loopback of 600 short bursts admitted progressively keeps a bounded set, the receiver hears what it heard before the change, and with no Action after the last burst
/// the set drains to nothing.
#[test]
fn i144_s1_many_short_bursts_loopback_keep_a_bounded_set() {
    let (unpinned, pinned) = (s1(&json!({}), false, None, 600), s1(&json!({}), true, None, 600));
    assert_eq!(hash_of(&unpinned.capture[0]), GOLDEN_S1, "the capture the tree before the change produced");
    assert_same_signal(&unpinned, &pinned);
    assert_eq!(nonzero(&unpinned.capture[0]), 600 * 16, "every burst is heard");
    assert_eq!(section_of(&unpinned, 0, "rejected").as_array().unwrap().len(), 0);
    // In reach: the bursts admitted six blocks-of-3-ms ahead (60), the block in progress (20) and its read lag (20), and some slack.
    let bound = (6_000 + 2 * 2_000) / 100 + 10;
    assert!(unpinned.kept.iter().all(|kept| *kept <= bound), "kept never exceeds {bound}: {:?}", unpinned.kept.iter().max());
    assert_eq!(*unpinned.kept.last().unwrap(), 0, "two blocks after the last burst, with no Action, nothing is kept");
    assert_eq!(*pinned.kept.last().unwrap(), 600, "the pin keeps every admitted segment");
    let noisy = (s1(&json!({}), false, Some(-60.0), 600), s1(&json!({}), true, Some(-60.0), 600));
    assert_same_signal(&noisy.0, &noisy.1);
    assert_eq!(*noisy.0.kept.last().unwrap(), 0);
}

/// S0: a receiver that joined and was started but has not been stepped pins every segment of the channels it hears; once it is stepped the set drains with no further Action.
#[test]
fn i144_s0_a_started_receiver_that_is_not_stepped_pins_and_then_releases() {
    let (world, mut radio, z) = loopback_rig(true, None);
    let mut z = z.unwrap();
    let mut log = Log::default();
    let mut next = 0;
    rounds(
        &world,
        &mut radio,
        40_000_000,
        |world, radio, t| {
            while next < 100 && (2_000 + 100 * next as i64) * 1_000 <= t + 6_000_000 {
                let waveform = world.waveform(&marker(next));
                radio.push(burst(radio, world, waveform, 2_000 + 100 * next as i64, false));
                next += 1;
            }
        },
        &mut log,
    );
    assert_eq!(next, 100);
    assert_eq!(*log.0.last().unwrap(), 100, "z has not published: nothing is retired");
    for t in [40_000_001, 40_000_002, 40_000_003] {
        step(&world, &mut [&mut radio, &mut z], t);
    }
    assert_eq!(retained_segments(&radio), 0, "z published, and the next round retires everything with no Action");
}

/// S2 (seq 2): on `x3xx` (transmit path delay 45 samples) with a 12 ms coupling delay, a burst whose device time ended long before is kept until the receiver has read where it arrives
/// (sample 15 045 of the receive clock), later admissions in between do not retire it, and it is heard sample for sample.
#[test]
fn i144_s2_a_coupling_delay_longer_than_a_block_keeps_the_burst_until_it_is_heard() {
    const T0: i64 = 2_000_000_000;
    let run = |pin: bool| {
        let mut couplings = vec![json!({ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0, "delay_ns": 12_000_000 })];
        if pin {
            couplings.push(json!({ "tx": "radio", "tx_channel": 0, "rx": "z", "rx_channel": 0, "gain_db": 0.0 }));
        }
        let world = World::new(json!({ "sim.seed": 5, "sim.channel": { "couplings": couplings } }));
        let mut radio = prepare(&world, Options { profile: "x3xx", ..Options::default() }).unwrap();
        let mut z = pin.then(|| prepare(&world, Options { profile: "x3xx", fragment: "z", id: "dev_z", ..Options::default() }).unwrap());
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, T0))).unwrap();
        if let Some(z) = z.as_mut() {
            z.mock.arm().unwrap();
            z.mock.start(Some(TimePoint::new(ROOT, T0))).unwrap();
        }
        step(&world, &mut [&mut radio], T0);
        let mut log = Log::default();
        let mut pushed = [false; 2];
        // The second burst is admitted while the first is still unread (its arrival is at about T0 + 15 ms).
        let starts = [2_000_000 + 8_000, 2_000_000 + 14_000];
        rounds(
            &world,
            &mut radio,
            T0 + 50_000_000,
            |world, radio, t| {
                for (i, start) in starts.iter().enumerate() {
                    let due = if i == 0 { T0 } else { T0 + 5_000_000 };
                    if !pushed[i] && t >= due {
                        let waveform = world.waveform(&marker(i));
                        radio.push(burst(radio, world, waveform, *start, false));
                        pushed[i] = true;
                    }
                }
            },
            &mut log,
        );
        finish(&radio, log)
    };
    let (unpinned, pinned) = (run(false), run(true));
    assert_same_signal(&unpinned, &pinned);
    let capture = &unpinned.capture[0][0];
    for (i, arrival) in [(0usize, 8_000 + 45 + 12_000), (1, 14_000 + 45 + 12_000)] {
        for (n, (re, im)) in marker(i).iter().enumerate() {
            let heard = capture.iter().find(|(k, _, _)| *k == arrival + n as i64).map(|(_, re, im)| (f32::from_bits(*re), f32::from_bits(*im))).unwrap();
            // An `x3xx` receive channel has a random LO phase: the magnitude is what the marker keeps.
            assert!((f32::hypot(heard.0, heard.1) - f32::hypot(*re, *im)).abs() < RX_MAGNITUDE_BOUND, "burst {i} sample {n}: {heard:?} vs {:?}", (re, im));
        }
    }
    let kept_at = |lo: i64, hi: i64| -> Vec<usize> { unpinned.ticks.iter().zip(&unpinned.kept).filter(|(t, _)| **t - T0 >= lo && **t - T0 < hi).map(|(_, k)| *k).collect() };
    assert!(kept_at(1_000_000, 20_000_000).iter().all(|k| *k >= 1), "the first burst is kept until its arrival is read: {:?}", kept_at(1_000_000, 20_000_000));
    assert!(kept_at(24_000_000, 27_000_000).iter().all(|k| *k == 1), "only the second is kept while it is in flight: {:?}", kept_at(24_000_000, 27_000_000));
    assert_eq!(*unpinned.kept.last().unwrap(), 0, "both are released once read, with no further Action");
    assert_eq!(*pinned.kept.last().unwrap(), 2);
}

/// S2b (seq 2): two couplings between the same pair, with delays of 0 and 6 ms: both echoes are heard, and the burst is kept until the longer path has been read.
#[test]
fn i144_s2b_two_couplings_on_one_pair_keep_the_burst_for_the_longer_path() {
    let run = |pin: bool| {
        let mut couplings = vec![
            json!({ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 }),
            json!({ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0, "delay_ns": 6_000_000 }),
        ];
        if pin {
            couplings.push(json!({ "tx": "a", "tx_channel": 0, "rx": "z", "rx_channel": 0, "gain_db": 0.0 }));
        }
        let world = World::new(json!({ "sim.seed": 5, "sim.channel": { "couplings": couplings } }));
        let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", ..Options::default() }).unwrap();
        let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", ..Options::default() }).unwrap();
        let z = pin.then(|| prepare(&world, Options { fragment: "z", id: "dev_z", ..Options::default() }).unwrap());
        let mut z = z;
        for radio in [Some(&mut a), Some(&mut b), z.as_mut()].into_iter().flatten() {
            radio.mock.arm().unwrap();
            radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        }
        step(&world, &mut [&mut a, &mut b], 0);
        let waveform = world.waveform(&marker(7));
        a.push(burst(&a, &world, waveform, 3_000, false));
        let (mut ticks, mut kept) = (Vec::new(), Vec::new());
        while let Some(due) = world.auth.next_due() {
            let t = tick_of(due);
            if t > 30_000_000 {
                break;
            }
            step(&world, &mut [&mut a, &mut b], t);
            ticks.push(t);
            kept.push(retained_segments(&a));
        }
        (capture_of(&b), kept, ticks)
    };
    let (unpinned, pinned) = (run(false), run(true));
    assert_eq!(unpinned.0, pinned.0);
    for echo in [3_000, 9_000] {
        for (n, (re, _)) in marker(7).iter().enumerate() {
            let heard = unpinned.0[0].iter().find(|(k, _, _)| *k == echo + n as i64).map(|(_, re, _)| f32::from_bits(*re)).unwrap();
            assert!((heard - re).abs() < RX_MAGNITUDE_BOUND, "echo {echo} sample {n}");
        }
    }
    let at = |lo: i64, hi: i64| -> Vec<usize> { unpinned.2.iter().zip(&unpinned.1).filter(|(t, _)| **t >= lo && **t < hi).map(|(_, k)| *k).collect() };
    assert!(at(4_000_000, 9_000_000).iter().all(|k| *k == 1), "kept for the 6 ms path: {:?}", at(4_000_000, 9_000_000));
    assert_eq!(*unpinned.1.last().unwrap(), 0);
}

/// S3 (seq 3): a repeat is kept while it radiates (fifty blocks), and goes once a Stop has cut it and the receiver has read past the cut, with no later Action.
#[test]
fn i144_s3_a_repeat_is_kept_while_it_radiates_and_goes_after_a_stop() {
    let ((unpinned, stop_at), (pinned, _)) = (s3(&json!({}), false), s3(&json!({}), true));
    assert_eq!(hash_of(&unpinned.capture[0]), GOLDEN_S3);
    assert_same_signal(&unpinned, &pinned);
    let during: Vec<usize> = unpinned.ticks.iter().zip(&unpinned.kept).filter(|(t, _)| **t >= 3_000_000 && **t < stop_at).map(|(_, k)| *k).collect();
    assert!(!during.is_empty() && during.iter().all(|k| *k == 1), "the repeat is kept while it radiates: {during:?}");
    assert_eq!(*unpinned.kept.last().unwrap(), 0, "after the Stop's cut is read, with no further Action");
    assert_eq!(*pinned.kept.last().unwrap(), 1);
    let bursts = section_of(&unpinned, 0, "bursts");
    assert_eq!(bursts.as_array().unwrap().len(), 1);
    assert_eq!(bursts[0]["end"], "stop");
}

/// S4a (seq 4): a Stop over admitted finite bookings: variant 1 cuts the open `B1` and withdraws `B2` and `B3`; variant 2 cuts `B2` and withdraws `B3`. Records, rejections and what is
/// heard are those of the control; after the cut nothing is kept.
#[test]
fn i144_s4a_a_stop_over_admitted_finite_bookings_on_both_sides_of_the_cut() {
    for (stop_off, golden, left) in [(1_500, GOLDEN_S4A1, 301), (2_300, GOLDEN_S4A2, 302)] {
        let (unpinned, pinned) = (s4a(&json!({}), false, stop_off), s4a(&json!({}), true, stop_off));
        assert_eq!(hash_of(&unpinned.capture[0]), golden, "stop at +{stop_off}");
        assert_same_signal(&unpinned, &pinned);
        assert_eq!(*unpinned.kept.last().unwrap(), 0, "stop at +{stop_off}");
        assert_eq!(*pinned.kept.last().unwrap(), left, "the control keeps what the cut did not withdraw");
        let rejected = section_of(&unpinned, 0, "rejected");
        assert_eq!(rejected.as_array().unwrap().len(), if stop_off == 1_500 { 2 } else { 1 });
        let bursts = section_of(&unpinned, 0, "bursts");
        assert_eq!(bursts.as_array().unwrap().iter().filter(|b| b["end"] == "stop").count(), 1, "one booking is cut by the Stop");
    }
}

/// S4b (seq 4): a Stop over an open repeat after the same preface: the repeat's last radiated sample is the cut, equal to the control's, and nothing is kept afterwards.
#[test]
fn i144_s4b_a_stop_that_cuts_an_open_repeat() {
    let run = |pin: bool| {
        let (world, mut radio, _z) = loopback_rig(pin, None);
        let mut log = Log::default();
        let mut next = 0;
        let stop_tick = 40_000_000;
        let mut repeat_pushed = false;
        rounds_at(
            &world,
            &mut radio,
            60_000_000,
            &[stop_tick],
            |world, radio, t| {
                while next < 300 && (2_000 + 100 * next as i64) * 1_000 <= t + 6_000_000 {
                    let waveform = world.waveform(&marker(next));
                    radio.push(burst(radio, world, waveform, 2_000 + 100 * next as i64, false));
                    next += 1;
                }
                if !repeat_pushed && t >= 30_000_000 {
                    let waveform = world.waveform(&ramp(1_000));
                    radio.push(burst(radio, world, waveform, 36_000, true));
                    repeat_pushed = true;
                }
                if t == stop_tick {
                    radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
                }
            },
            &mut log,
        );
        finish(&radio, log)
    };
    let (unpinned, pinned) = (run(false), run(true));
    assert_same_signal(&unpinned, &pinned);
    let bursts = section_of(&unpinned, 0, "bursts");
    let last = bursts.as_array().unwrap().last().unwrap();
    assert_eq!(last["end"], "stop", "{last}");
    assert_eq!(*unpinned.kept.last().unwrap(), 0);
    assert_eq!(*pinned.kept.last().unwrap(), 301);
}

// ---- two radios -------------------------------------------------------------------------------------------------------------------------------------------------------

struct Pair {
    world: World,
    a: Radio,
    b: Radio,
    _z: Option<Radio>,
    /// The kept counts of `a` and `b` and the tick, after each round.
    log: Vec<(i64, usize, usize)>,
}

/// `a` (device `dev_a`) and `b` (`dev_b`) coupled `a.0 → b.0`, plus the pin `z` coupled from `a.0` when `pin`; all armed and started at `t0`.
#[allow(clippy::too_many_arguments)]
fn pair(
    environment: &serde_json::Value,
    pin: bool,
    root_hz: u64,
    profile: &str,
    a_constraints: &[(&str, Constraint)],
    b_constraints: &[(&str, Constraint)],
    b_selector: &[(&str, Value)],
    t0: i64,
) -> Pair {
    let mut couplings = vec![json!({ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 })];
    if pin {
        couplings.push(json!({ "tx": "a", "tx_channel": 0, "rx": "z", "rx_channel": 0, "gain_db": 0.0 }));
    }
    let environment = with_extra(json!({ "sim.seed": 5, "sim.channel": { "couplings": couplings } }), environment);
    let world = World::with_root(environment, root_hz);
    let mut a = prepare(&world, Options { profile, fragment: "a", id: "dev_a", constraints: a_constraints, ..Options::default() }).unwrap();
    let rx1 = b_constraints.iter().any(|(name, _)| *name == "radio.rx.c1.stream");
    let mut b = prepare(&world, Options { profile, fragment: "b", id: "dev_b", constraints: b_constraints, selector: b_selector, rx1, ..Options::default() }).unwrap();
    let mut z = pin.then(|| prepare(&world, Options { profile, fragment: "z", id: "dev_z", ..Options::default() }).unwrap());
    for radio in [Some(&mut a), Some(&mut b), z.as_mut()].into_iter().flatten() {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
    }
    Pair { world, a, b, _z: z, log: Vec::new() }
}

fn default_constraints() -> [(&'static str, Constraint); 1] {
    [("radio.tx.c0.stream", eq(Scalar::from(0)))]
}

impl Pair {
    /// One round at `t`: the radios in the order asked, `b` left out while `only_a`; a lost device's error is the harness's (MA-30).
    fn round(&mut self, t: i64, a_first: bool, only_a: bool) {
        self.world.auth.advance_to(TimePoint::new(ROOT, t)).unwrap();
        let mut order: Vec<&mut Radio> = if a_first { vec![&mut self.a, &mut self.b] } else { vec![&mut self.b, &mut self.a] };
        if only_a {
            order.retain(|radio| radio.id == "dev_a");
        }
        for radio in order {
            if let Err(error) = radio.mock.step(TimePoint::new(ROOT, t)) {
                assert_eq!(error.kind, ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost, "{}", error.message);
            }
        }
        self.log.push((t, retained_segments(&self.a), retained_segments(&self.b)));
    }

    /// Rounds at every due wakeup (and at `extra` ticks) up to `until`; `each` runs before a round and may push Actions.
    fn run(&mut self, until: i64, extra: &[i64], a_first: bool, only_a_until: i64, mut each: impl FnMut(&mut Pair, i64)) {
        let mut extra = extra.iter().copied().peekable();
        loop {
            let due = self.world.auth.next_due().map(tick_of).filter(|t| *t <= until);
            let t = match (due, extra.peek().copied()) {
                (Some(due), Some(forced)) if forced < due => extra.next().unwrap(),
                (Some(due), _) => due,
                (None, Some(forced)) if forced <= until => extra.next().unwrap(),
                _ => break,
            };
            each(self, t);
            self.round(t, a_first, t <= only_a_until);
        }
    }

    fn outcome(&self) -> Outcome {
        Outcome {
            capture: vec![capture_of(&self.a), capture_of(&self.b)],
            sections: vec![sections_of(&self.a), sections_of(&self.b)],
            kept: self.log.iter().map(|(_, a, _)| *a).collect(),
            ticks: self.log.iter().map(|(t, _, _)| *t).collect(),
            changes: Vec::new(),
        }
    }

    /// Pushes `a`'s bursts `k = 0 … n` (16 samples every 100 from sample `base`) six milliseconds ahead of their start; `next` counts those pushed.
    fn feed(&mut self, t: i64, next: &mut usize, n: usize, base: i64) {
        while *next < n && (base + 100 * *next as i64) * 1_000 <= t + 6_000_000 {
            let waveform = self.world.waveform(&marker(*next));
            let action = burst(&self.a, &self.world, waveform, base + 100 * *next as i64, false);
            self.a.push(action);
            *next += 1;
        }
    }
}

fn start_rx(target: &str, at: i64) -> Action {
    Action::Command {
        target: tgt(target),
        ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_rx").unwrap(),
        params: BTreeMap::new(),
        at: Some(AbsoluteDeadline::new(TimePoint::new(ROOT, at))),
    }
}

/// S4c (seq 4, item 10): `Provider::stop(Orderly)` reaches the transmitter before the receiver: the receiver's orderly tail still hears the repeat to the stop.
#[test]
fn i144_s4c_an_orderly_stop_with_the_transmitter_first_leaves_the_receivers_tail_intact() {
    let run = |pin: bool| {
        let mut p = pair(&json!({}), pin, 1_000_000_000, "ideal", &default_constraints(), &default_constraints(), &[], 0);
        step(&p.world, &mut [&mut p.a, &mut p.b], 0);
        let waveform = p.world.waveform(&ramp(1_000));
        let action = burst(&p.a, &p.world, waveform, 2_000, true);
        p.a.push(action);
        p.run(30_000_000, &[], true, i64::MIN, |_, _| {});
        p.world.auth.advance_to(TimePoint::new(ROOT, 30_000_500)).unwrap();
        p.a.mock.stop(ezsdr_kernel::module_api::StopMode::Orderly).unwrap();
        p.b.mock.stop(ezsdr_kernel::module_api::StopMode::Orderly).unwrap();
        p.run(60_000_000, &[], true, i64::MIN, |_, _| {});
        p
    };
    let (unpinned, pinned) = (run(false), run(true));
    let (u, v) = (unpinned.outcome(), pinned.outcome());
    assert_eq!(u.capture, v.capture);
    assert_eq!(u.sections, v.sections);
    let last = u.capture[1][0].iter().rev().find(|(_, re, im)| *re != 0 || *im != 0).map(|(k, _, _)| *k).unwrap();
    assert!(last >= 30_000, "the tail reaches the stop: last heard sample {last}");
    assert_eq!(*u.kept.last().unwrap(), 0, "the transmitter's segment goes once the receiver has read it");
    assert_eq!(*v.kept.last().unwrap(), 1);
}

/// S5 (seq 5, items 3 and 10): `b`'s receive stream is stopped and idles while `a` keeps transmitting; the set stays bounded by what is in reach, a burst whose last sample is heard exactly at the
/// restart's first sample is still there, and the restart hears what the control hears. Variants: (i) a Stop after delivered blocks, (ii) a Stop at the origin before any sample, (iii) an
/// `rx_sequence_error` first, whose skip moves `next` past what the stream has delivered.
#[test]
fn i144_s5_a_receiver_that_stops_idles_and_restarts_reads_from_its_own_start() {
    for (name, stop, faults) in [
        ("(i) after delivered blocks", 20_000_000, serde_json::Value::Null),
        ("(ii) at the origin", 0, serde_json::Value::Null),
        ("(iii) after a sequence error", 20_000_000, json!([{ "at_ns": 10_000_000, "fault": "rx_sequence_error", "target": "b" }])),
    ] {
        let run = |pin: bool| {
            let mut p = coupled_to(pin, Options::default(), faults.clone());
            let restart = 102_015_000;
            let mut next = 0;
            let (mut stopped, mut restarted) = (false, false);
            p.run(140_000_000, &[stop, restart - 3_000_000], true, i64::MIN, |p, t| {
                p.feed(t, &mut next, 1_200, 2_000);
                if !stopped && t >= stop {
                    p.b.push(Action::Stop { target: Some(tgt("dev_b/rx/s0")) });
                    stopped = true;
                }
                if !restarted && t >= restart - 3_000_000 {
                    p.b.push(start_rx("dev_b/rx/s0", restart));
                    restarted = true;
                }
            });
            p
        };
        let (unpinned, pinned) = (run(false), run(true));
        let (u, v) = (unpinned.outcome(), pinned.outcome());
        assert_eq!(u.capture[1], v.capture[1], "{name}: what b hears, before the stop and after the restart");
        assert_eq!(u.sections[1], v.sections[1], "{name}");
        let idle: Vec<usize> = unpinned.log.iter().filter(|(t, _, _)| *t >= 30_000_000 && *t < 100_000_000).map(|(_, a, _)| *a).collect();
        assert!(!idle.is_empty() && idle.iter().all(|kept| *kept <= 75), "{name}: while b idles the set stays within what is in reach: max {:?}", idle.iter().max());
        assert!(*pinned.log.last().map(|(_, a, _)| a).unwrap() > 1_000, "{name}: the control keeps everything");
        let capture = &u.capture[1][0];
        // Burst k = 1000 starts at sample 102 000; its last sample 102 015 is the first sample the restarted stream reads.
        let restart_at = capture.iter().rposition(|(k, _, _)| *k == 0).unwrap();
        let first = capture[restart_at];
        assert!(first.1 != 0 || first.2 != 0, "{name}: the boundary burst's last sample is in the restarted stream's first sample");
        assert!(capture[restart_at..].iter().skip(1).any(|(_, re, im)| *re != 0 || *im != 0), "{name}: and later bursts are heard");
        if stop > 0 {
            assert!(capture[..restart_at].iter().any(|(_, re, im)| *re != 0 || *im != 0), "{name}: b heard bursts before the stop");
        }
    }
}

/// S6 (seq 6): two radios of different rates in either stepping order, a jittered receiver, and a receiver that is not stepped for forty rounds: `b` hears the control's signal whatever the
/// order, the sender keeps everything while `b` has published nothing, and drains once `b` catches up.
#[test]
fn i144_s6_two_radios_in_either_order_and_a_receiver_that_falls_behind() {
    let rates = |rate: f64| -> Vec<(&'static str, Constraint)> {
        vec![("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(rate).unwrap())), ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(rate).unwrap()))]
    };
    let run = |pin: bool, a_first: bool, only_a_until: i64| {
        let mut p = pair(&json!({}), pin, 1_000_000_000, "ideal", &rates(1_000_000.0), &rates(2_000_000.0), &[("block_len_jitter", Value::from(true))], 0);
        step(&p.world, &mut [&mut p.a, &mut p.b], 0);
        let mut next = 0;
        p.run(90_000_000, &[], a_first, only_a_until, |p, t| p.feed(t, &mut next, 500, 2_000));
        p
    };
    let reference = run(true, true, i64::MIN).outcome();
    for a_first in [true, false] {
        let o = run(false, a_first, i64::MIN).outcome();
        assert_eq!(o.capture[1], reference.capture[1], "a_first = {a_first}");
        assert_eq!(*o.kept.last().unwrap(), 0);
    }
    assert!(nonzero(&reference.capture[1]) > 0);
    let behind = run(false, true, 40_000_000);
    let held: Vec<usize> = behind.log.iter().filter(|(t, _, _)| *t > 10_000_000 && *t <= 40_000_000).map(|(_, a, _)| *a).collect();
    assert!(held.windows(2).all(|w| w[1] >= w[0]), "b published nothing, so a retires nothing: {held:?}");
    assert!(*held.last().unwrap() > 250, "{held:?}");
    let o = behind.outcome();
    assert_eq!(o.capture[1], reference.capture[1], "b hears everything it was behind on");
    assert_eq!(*o.kept.last().unwrap(), 0, "and a drains once b has caught up");
}

/// S7 (seq 7, item 5): a 201 MHz root gives `x3xx` at 1 MS/s a ratio of 201 root ticks a sample and at 2 MS/s 100½; pulses with chosen phase and length (always at least two receive samples
/// long) are heard exactly as the control hears them in both directions, and nothing is kept at the end.
#[test]
fn i144_s7_fractional_ratios_round_safely() {
    const T0: i64 = 2_010_000_000;
    for (tx_rate, rx_rate) in [(2_000_000.0, 1_000_000.0), (1_000_000.0, 2_000_000.0)] {
        let run = |pin: bool| {
            let a_constraints = [
                ("radio.tx.c0.stream", eq(Scalar::from(0))),
                ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(tx_rate).unwrap())),
                ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(tx_rate).unwrap())),
            ];
            let b_constraints = [
                ("radio.tx.c0.stream", eq(Scalar::from(0))),
                ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(rx_rate).unwrap())),
                ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(rx_rate).unwrap())),
            ];
            let mut p = pair(&json!({}), pin, 201_000_000, "x3xx", &a_constraints, &b_constraints, &[], T0);
            let ratios: Vec<_> = p.world.clocks.sample_clock_records().iter().map(|r| r.root_ticks_per_tick).collect();
            step(&p.world, &mut [&mut p.a, &mut p.b], T0);
            (p, ratios)
        };
        let (mut unpinned, ratios) = run(false);
        let (mut pinned, _) = run(true);
        let expect = |rate: f64| if rate == 1_000_000.0 { Rational::new(201, 1).unwrap() } else { Rational::new(201, 2).unwrap() };
        assert!(ratios.contains(&expect(tx_rate)) && ratios.contains(&expect(rx_rate)), "effective ratios {ratios:?}");
        // The transmit sample a tick is in: pulses start at a seeded-random sample of `a`'s clock, 8 to 11 of its samples long, about 200 samples apart.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut pulses = Vec::new();
        let tx_ratio = if tx_rate == 1_000_000.0 { 201.0 } else { 100.5 };
        let first = (T0 as f64 / tx_ratio).ceil() as i64 + 40_000;
        let mut sample = first;
        for _ in 0..60 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let len = 8 + ((seed >> 33) % 4) as usize;
            sample += 200 + ((seed >> 40) % 97) as i64;
            pulses.push((sample, len));
        }
        for p in [&mut unpinned, &mut pinned] {
            let until = (pulses.last().unwrap().0 as f64 * tx_ratio) as i64 + 30_000_000;
            let mut n = 0;
            p.run(until, &[], true, i64::MIN, |p, t| {
                while n < pulses.len() && (pulses[n].0 as f64 * tx_ratio) as i64 <= t + 8_000_000 {
                    let waveform = p.world.waveform(&vec![(0.25, -0.25); pulses[n].1]);
                    let action = burst(&p.a, &p.world, waveform, pulses[n].0, false);
                    p.a.push(action);
                    n += 1;
                }
            });
            assert_eq!(n, pulses.len());
        }
        let (u, v) = (unpinned.outcome(), pinned.outcome());
        assert_eq!(u.capture[1], v.capture[1]);
        assert_eq!(u.sections, v.sections);
        // Since S2 (CH-15) a pulse rings: the receiver's window holds up to 16 periods of the slower side either side, so one pulse is a run of nonzero codes with zeros inside it. A pulse is a nonzero code
        // after at least 48 zero codes, counted in receive samples: the pulses are at least 100 receive samples apart (200 transmit samples at 2 MS/s into 1 MS/s, 100 at 1 MS/s into 2 MS/s) and the
        // response is at most about 38 receive samples long, which leaves at least 62 quiet ones.
        let mut quiet = 48;
        let mut heard = 0;
        for (_, re, im) in &u.capture[1][0] {
            if *re == 0 && *im == 0 {
                quiet += 1;
            } else {
                heard += usize::from(quiet >= 48);
                quiet = 0;
            }
        }
        assert_eq!(heard, pulses.len(), "the control hears every pulse ({tx_rate} -> {rx_rate})");
        let last_kept = unpinned.log.last().map(|(_, a, _)| *a).unwrap();
        assert_eq!(last_kept, 0, "nothing is kept at the end ({tx_rate} -> {rx_rate})");
    }
}

/// S11 (item 10): on a `Block` link nobody drains, the receiver discards: `next` runs on while `undelivered` stays; the set still follows `next`, and the records are the control's.
#[test]
fn i144_s11_a_block_link_discard_does_not_stall_the_floor() {
    let (unpinned, pinned) = (s1_with(&json!({}), false, None, 300, Some(2)), s1_with(&json!({}), true, None, 300, Some(2)));
    assert_same_signal(&unpinned, &pinned);
    let stats = section_of(&unpinned, 0, "stats");
    assert!(stats["rx_link_discarded_samples"].as_u64().unwrap() > 10_000, "{stats}");
    assert_eq!(*unpinned.kept.last().unwrap(), 0);
    assert!(unpinned.kept.iter().all(|kept| *kept <= 110), "{:?}", unpinned.kept.iter().max());
    assert_eq!(*pinned.kept.last().unwrap(), 300);
}

/// S9 (seq 9): the same Run twice gives the same bytes, records and counts.
#[test]
fn i144_s9_a_run_twice_is_identical() {
    let (first, second) = (s1(&json!({}), false, Some(-60.0), 200), s1(&json!({}), false, Some(-60.0), 200));
    assert_eq!(first.capture, second.capture);
    assert_eq!(first.sections, second.sections);
    assert_eq!(first.kept, second.kept);
    assert_eq!(first.ticks, second.ticks);
}

fn pattern(k: usize) -> Vec<(f32, f32)> {
    (0..100).map(|n| (d(((k % 50) as i16 + 1) * 40 + (n % 7) as i16), d(-(((k % 30) as i16 + 1) * 20) - (n % 5) as i16))).collect()
}

/// S8a (item 2): a repeat followed by sixty switches, each at a wrap of its predecessor: switching alone, with no Stop and no loss, keeps the set at two at most, and the receiver hears the
/// control's signal.
#[test]
fn i144_s8a_a_switch_chain_is_bounded_before_any_stop() {
    let run = |pin: bool| {
        let (world, mut radio, _z) = loopback_rig(pin, None);
        let mut log = Log::default();
        let mut next = 0usize;
        rounds(
            &world,
            &mut radio,
            400_000_000,
            |world, radio, t| {
                // RM-16: one switch at a time, so the next is admitted once the previous one has been applied.
                if next <= 60 && (next == 0 || t >= (2_000 + 6_000 * (next as i64 - 1)) * 1_000 + 1_000_000) {
                    let waveform = world.waveform(&pattern(next));
                    radio.push(burst_on(radio, world, waveform, 2_000 + 6_000 * next as i64, next > 0));
                    next += 1;
                }
            },
            &mut log,
        );
        finish(&radio, log)
    };
    let (unpinned, pinned) = (run(false), run(true));
    assert_same_signal(&unpinned, &pinned);
    assert_eq!(section_of(&unpinned, 0, "rejected").as_array().unwrap().len(), 0, "{}", section_of(&unpinned, 0, "rejected")[0]);
    assert_eq!(section_of(&unpinned, 0, "switches").as_array().unwrap().len(), 60);
    assert!(unpinned.kept.iter().all(|kept| *kept <= 2), "{:?}", unpinned.kept.iter().max());
    assert_eq!(*pinned.kept.last().unwrap(), 61, "the control keeps every switch");
    assert_eq!(*unpinned.kept.last().unwrap(), 1, "the last repeat plays on");
}

// ---- the remaining planned witnesses ------------------------------------------------------------------------------------------------------------------------------

/// `b` holds two linked receive streams (`s0` on c0 at 1 MS/s, `s1` on c1 at 2 MS/s, jittered blocks); `a` sends 300 bursts to `b`'s c0. With `stop_s1`, `s1` is stopped at 20 ms and idles.
fn two_streams(pin: bool, stop_s1: bool, a_first: bool) -> Pair {
    let rate = |rate: f64| Scalar::try_from(rate).unwrap();
    let a_constraints = vec![("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(rate(1_000_000.0))), ("radio.rx.s0.sample_rate_hz", eq(rate(1_000_000.0)))];
    let b_constraints = vec![
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.c1.stream", eq(Scalar::from(1))),
        ("radio.rx.s0.sample_rate_hz", eq(rate(1_000_000.0))),
        ("radio.rx.s1.sample_rate_hz", eq(rate(2_000_000.0))),
    ];
    let mut p = pair(&json!({}), pin, 1_000_000_000, "ideal", &a_constraints, &b_constraints, &[("block_len_jitter", Value::from(true))], 0);
    step(&p.world, &mut [&mut p.a, &mut p.b], 0);
    let (mut next, mut stopped) = (0, false);
    p.run(80_000_000, &[20_000_000], a_first, i64::MIN, |p, t| {
        p.feed(t, &mut next, 300, 2_000);
        if stop_s1 && !stopped && t >= 20_000_000 {
            p.b.push(Action::Stop { target: Some(tgt("dev_b/rx/s1")) });
            stopped = true;
        }
    });
    p
}

/// S5c (seq 5, items 3 and 10) and S6's two-linked-streams variant: a receiver with two linked streams at different rates floors at the least of them; a stopped one reads from `until`, so
/// the set stays bounded while it idles; the signal is the control's in either order.
#[test]
fn i144_s5c_and_s6_two_linked_receive_streams_take_the_least_cursor() {
    for stop_s1 in [false, true] {
        let reference = two_streams(true, stop_s1, true).outcome();
        for a_first in [true, false] {
            let p = two_streams(false, stop_s1, a_first);
            let o = p.outcome();
            assert_eq!(o.capture[1], reference.capture[1], "stop_s1 {stop_s1}, a_first {a_first}");
            assert_eq!(o.sections[1], reference.sections[1]);
            assert!(nonzero(&o.capture[1]) > 0);
            assert!(o.kept.iter().all(|kept| *kept <= 110), "stop_s1 {stop_s1}: {:?}", o.kept.iter().max());
            assert_eq!(*o.kept.last().unwrap(), 0, "stop_s1 {stop_s1}");
        }
        assert_eq!(*reference.kept.last().unwrap(), 300, "the control keeps all");
    }
}

/// `a` (default options, `dev_a`) coupled to `b` (`dev_b` and the options given), plus the pin `z` when asked; all started at 0 and stepped once at 0.
fn coupled_to(pin: bool, b_options: Options<'_>, faults: serde_json::Value) -> Pair {
    let mut couplings = vec![json!({ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 })];
    if pin {
        couplings.push(json!({ "tx": "a", "tx_channel": 0, "rx": "z", "rx_channel": 0, "gain_db": 0.0 }));
    }
    let mut environment = json!({ "sim.seed": 5, "sim.channel": { "couplings": couplings } });
    if !faults.is_null() {
        environment["sim.faults"] = faults;
    }
    let world = World::new(environment);
    let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", ..Options::default() }).unwrap();
    let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", ..b_options }).unwrap();
    let mut z = pin.then(|| prepare(&world, Options { fragment: "z", id: "dev_z", ..Options::default() }).unwrap());
    for radio in [Some(&mut a), Some(&mut b), z.as_mut()].into_iter().flatten() {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut a, &mut b], 0);
    Pair { world, a, b, _z: z, log: Vec::new() }
}

/// S5b (review item 5): a channel-holding receive stream with no link has a clock but makes no promise. On a coupled receiver with one linked and one unlinked stream the set drains as the linked
/// one is read; when every stream of the receiver is unlinked it can never read, so its transmitter's uncut repeat is dropped (`Never`) and a finite burst with it.
#[test]
fn i144_s5b_an_unlinked_receive_stream_does_not_pin() {
    let run = |pin: bool| {
        let constraints = [("radio.rx.c1.stream", eq(Scalar::from(1)))];
        let mut p = coupled_to(pin, Options { constraints: &constraints, ..Options::default() }, serde_json::Value::Null);
        let mut next = 0;
        p.run(80_000_000, &[], true, i64::MIN, |p, t| p.feed(t, &mut next, 300, 2_000));
        p
    };
    let (unpinned, pinned) = (run(false), run(true));
    let (o, v) = (unpinned.outcome(), pinned.outcome());
    assert_eq!(o.capture[1], v.capture[1]);
    assert!(nonzero(&o.capture[1]) > 0);
    assert_eq!(unpinned.log.last().unwrap().1, 0);
    assert_eq!(pinned.log.last().unwrap().1, 300);
    // Every stream of `b` unlinked.
    let mut p = coupled_to(false, Options { unlinked: true, ..Options::default() }, serde_json::Value::Null);
    let waveform = p.world.waveform(&ramp(100));
    let action = burst(&p.a, &p.world, waveform, 2_000, true);
    p.a.push(action);
    p.run(30_000_000, &[], true, i64::MIN, |_, _| {});
    assert_eq!(p.log.last().unwrap().1, 0, "no linked stream can read, so the uncut repeat is dropped");
}

/// S8b (item 2): a Stop with a switch pending and one applied. The applied switch's samples and the predecessor's up to the cut are heard as in the control, the pending one is withdrawn and
/// not heard, and `switches` and `rejected` are the control's.
#[test]
fn i144_s8b_a_pending_switch_cancelled_by_a_stop_keeps_the_predecessor_signal() {
    let run = |pin: bool| {
        let (world, mut radio, _z) = loopback_rig(pin, None);
        let mut log = Log::default();
        let mut pushed = [false; 3];
        rounds_at(
            &world,
            &mut radio,
            60_000_000,
            &[9_000_000, 12_000_000],
            |world, radio, t| {
                // R0 at 2 000, the applied switch at 8 000, the pending one at 14 000 (after the Stop's cut at 12 000).
                if !pushed[0] {
                    let waveform = world.waveform(&pattern(0));
                    radio.push(burst_on(radio, world, waveform, 2_000, false));
                    pushed[0] = true;
                }
                if !pushed[1] && t >= 1_000_000 {
                    let waveform = world.waveform(&pattern(1));
                    radio.push(burst_on(radio, world, waveform, 8_000, true));
                    pushed[1] = true;
                }
                if !pushed[2] && t >= 9_000_000 {
                    let waveform = world.waveform(&pattern(2));
                    radio.push(burst_on(radio, world, waveform, 14_000, true));
                    pushed[2] = true;
                }
                if t == 12_000_000 {
                    radio.push(Action::Stop { target: Some(tgt("mock/tx/s0")) });
                }
            },
            &mut log,
        );
        finish(&radio, log)
    };
    let (unpinned, pinned) = (run(false), run(true));
    assert_same_signal(&unpinned, &pinned);
    let heard: Vec<i64> = unpinned.capture[0][0].iter().filter(|(_, re, im)| *re != 0 || *im != 0).map(|(k, _, _)| *k).collect();
    assert!(heard.iter().any(|k| (8_000..8_100).contains(k)), "the applied switch is heard");
    assert!(heard.iter().any(|k| (11_900..12_100).contains(k)), "the signal runs to the cut");
    assert!(heard.iter().all(|k| *k < 12_100), "nothing after the cut, the pending switch included: last {:?}", heard.last());
    assert_eq!(*unpinned.kept.last().unwrap(), 0);
}

/// S8c (item 2): `a` is lost at 20 ms while `b` hears it and `b` transmits to `a`. The loss releases `Never` for `a`, so `b`'s segments keep draining although `a` publishes nothing more;
/// both radios' signals and records are the control's (pinned from both transmitters).
#[test]
fn i144_s8c_a_device_loss_releases_never_and_the_survivor_keeps_draining() {
    let run = |pin: bool| {
        let mut couplings = vec![json!({ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 }), json!({ "tx": "b", "tx_channel": 0, "rx": "a", "rx_channel": 0, "gain_db": 0.0 })];
        if pin {
            couplings.push(json!({ "tx": "a", "tx_channel": 0, "rx": "z", "rx_channel": 0, "gain_db": 0.0 }));
            couplings.push(json!({ "tx": "b", "tx_channel": 0, "rx": "z", "rx_channel": 0, "gain_db": 0.0 }));
        }
        let world = World::new(json!({ "sim.seed": 5, "sim.channel": { "couplings": couplings },
            "sim.faults": [{ "at_ns": 20_000_000, "fault": "device_lost", "target": "a" }] }));
        let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", ..Options::default() }).unwrap();
        let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", ..Options::default() }).unwrap();
        let z = pin.then(|| prepare(&world, Options { fragment: "z", id: "dev_z", ..Options::default() }).unwrap());
        let mut z = z;
        for radio in [Some(&mut a), Some(&mut b), z.as_mut()].into_iter().flatten() {
            radio.mock.arm().unwrap();
            radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        }
        let mut p = Pair { world, a, b, _z: z, log: Vec::new() };
        step(&p.world, &mut [&mut p.a, &mut p.b], 0);
        let waveform = p.world.waveform(&ramp(1_000));
        let action = burst(&p.a, &p.world, waveform, 2_000, true);
        p.a.push(action);
        let mut next = 0;
        p.run(80_000_000, &[], true, i64::MIN, |p, t| {
            while next < 300 && (2_000 + 100 * next as i64) * 1_000 <= t + 6_000_000 {
                let waveform = p.world.waveform(&marker(next));
                let action = burst(&p.b, &p.world, waveform, 2_000 + 100 * next as i64, false);
                p.b.push(action);
                next += 1;
            }
        });
        p
    };
    let (unpinned, pinned) = (run(false), run(true));
    let (u, v) = (unpinned.outcome(), pinned.outcome());
    assert_eq!(u.capture, v.capture);
    assert_eq!(u.sections, v.sections);
    let after: Vec<usize> = unpinned.log.iter().filter(|(t, _, _)| *t > 30_000_000).map(|(_, _, b)| *b).collect();
    assert!(!after.is_empty() && after.iter().all(|kept| *kept <= 110), "b keeps draining after a's loss: {:?}", after.iter().max());
    assert_eq!(unpinned.log.last().unwrap().2, 0);
    assert!(pinned.log.last().unwrap().2 > 200, "the control keeps b's segments");
}

/// S8d (code review item 1): `a` transmits a short burst at 5 ms to `b` over a 20 ms path and is lost at 10 ms; `a` and `b` keep being stepped (the `continue` policy). `b` hears the delayed burst as
/// without the loss, and once `b` is past the tail `a`'s later steps still drop its segment and its timeline changes.
#[test]
fn i144_s8d_a_lost_transmitter_still_reclaims_once_the_receiver_is_past_its_tail() {
    let run = |lost: bool| {
        let faults = if lost { json!([{ "at_ns": 10_000_000, "fault": "device_lost", "target": "a" }]) } else { json!([]) };
        let world = World::new(json!({ "sim.seed": 5, "sim.channel": { "couplings": [
            { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0, "delay_ns": 20_000_000 } ] }, "sim.faults": faults }));
        let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", ..Options::default() }).unwrap();
        let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", ..Options::default() }).unwrap();
        for radio in [&mut a, &mut b] {
            radio.mock.arm().unwrap();
            radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        }
        let mut p = Pair { world, a, b, _z: None, log: Vec::new() };
        step(&p.world, &mut [&mut p.a, &mut p.b], 0);
        let waveform = p.world.waveform(&marker(0));
        let action = burst(&p.a, &p.world, waveform, 5_000, false);
        p.a.push(action);
        p.run(80_000_000, &[10_000_000, 20_000_000, 30_000_000, 40_000_000, 50_000_000, 60_000_000], true, i64::MIN, |_, _| {});
        p
    };
    let (kept, control) = (run(true), run(false));
    let (u, v) = (kept.outcome(), control.outcome());
    assert_eq!(u.capture[1], v.capture[1], "b hears the delayed burst sample for sample, as without the loss");
    assert!(nonzero(&u.capture[1]) > 0, "the delayed burst is heard");
    let held = kept.a.mock.retained();
    assert_eq!((held.segments, held.tx_changes), (0, 0), "a's transmit history is reclaimed after the loss: {held:?}");
}

/// S10: the same round with the receiver stepped before and after the transmitter's admission is S6's `a_first` loop (and S5c's): the capture is identical and the count series follows.
/// Nothing is added here.
#[test]
fn i144_s10_is_s6_in_both_orders() {
    let (first, second) = (two_streams(false, false, true).outcome(), two_streams(false, false, false).outcome());
    assert_eq!(first.capture[1], second.capture[1]);
    assert_eq!(first.sections[1], second.sections[1]);
}

// ---- the fix round ------------------------------------------------------------------------------------------------------------------------------------------------

/// S12 (review item 1): the transmitter `a` has no receive stream (`rx: 0`) and the receiver `b` no transmit stream (`tx: 0`). `b` still publishes its floor, so `a` retires; what `b` hears is the
/// control's.
#[test]
fn i144_s12_a_receive_only_radio_publishes_its_floor() {
    let run = |pin: bool| {
        let mut couplings = vec![json!({ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0 })];
        if pin {
            couplings.push(json!({ "tx": "a", "tx_channel": 0, "rx": "z", "rx_channel": 0, "gain_db": 0.0 }));
        }
        let world = World::new(json!({ "sim.seed": 5, "sim.channel": { "couplings": couplings } }));
        let a_only = [("rx", Value::from(0_i64)), ("tx", Value::from(1_i64))];
        let b_only = [("rx", Value::from(1_i64)), ("tx", Value::from(0_i64))];
        let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", selector: &a_only, ..Options::default() }).unwrap();
        let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", constraints: &[], selector: &b_only, ..Options::default() }).unwrap();
        let mut z = pin.then(|| prepare(&world, Options { fragment: "z", id: "dev_z", ..Options::default() }).unwrap());
        for radio in [Some(&mut a), Some(&mut b), z.as_mut()].into_iter().flatten() {
            radio.mock.arm().unwrap();
            radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        }
        let mut p = Pair { world, a, b, _z: z, log: Vec::new() };
        step(&p.world, &mut [&mut p.a, &mut p.b], 0);
        let mut next = 0;
        p.run(80_000_000, &[], true, i64::MIN, |p, t| p.feed(t, &mut next, 300, 2_000));
        p
    };
    let (unpinned, pinned) = (run(false), run(true));
    let (o, v) = (unpinned.outcome(), pinned.outcome());
    assert_eq!(o.capture[1], v.capture[1]);
    assert!(nonzero(&o.capture[1]) > 0, "b hears the bursts");
    assert!(unpinned.log.iter().all(|(_, a, _)| *a <= 110), "{:?}", unpinned.log.iter().map(|(_, a, _)| *a).max());
    assert_eq!(unpinned.log.last().unwrap().1, 0);
    assert_eq!(pinned.log.last().unwrap().1, 300);
}

/// The S13 scenario over the extra environment `environment`.
fn s13(pin: bool, environment: &serde_json::Value) -> Pair {
    const T0: i64 = 200_000_000_000;
    let rate = |hz: f64| Scalar::try_from(hz).unwrap();
    let a_constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(rate(999_999_997.0))), ("radio.rx.s0.sample_rate_hz", eq(rate(999_999_997.0)))];
    let b_constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.s0.sample_rate_hz", eq(rate(999_999_999.0))), ("radio.rx.s0.sample_rate_hz", eq(rate(999_999_999.0)))];
    let mut p = pair(environment, pin, 1_000_000_000, "ideal", &a_constraints, &b_constraints, &[], T0);
    step(&p.world, &mut [&mut p.a, &mut p.b], T0);
    let waveform = p.world.waveform(&marker(1));
    let action = burst(&p.a, &p.world, waveform, 100, false);
    p.a.push(action);
    p.run(T0 + 30_000, &[], true, i64::MIN, |_, _| {});
    p
}

/// S13 (review item 2): a 1 GHz root, `a` at 999 999 997 Hz and `b` at 999 999 999 Hz, started at 200 s: the floor and the sample lookups stay in range (no overflow in a debug build), the burst is
/// heard as in the control and goes once read.
#[test]
fn i144_s13_awkward_rates_late_in_the_run_do_not_overflow() {
    let (unpinned, pinned) = (s13(false, &json!({})), s13(true, &json!({})));
    let (o, v) = (unpinned.outcome(), pinned.outcome());
    assert_eq!(o.capture[1], v.capture[1]);
    assert!(nonzero(&o.capture[1]) > 0, "b hears the burst");
    assert_eq!(unpinned.log.last().unwrap().1, 0, "kept until read, then gone");
    assert_eq!(pinned.log.last().unwrap().1, 1);
}

/// S1a-2: the i144 scenes run with an applied delay of 37 + 5 samples; the control hears
/// the same signal and the kept set stays within the same bounds.
#[test]
fn s1a_d5_i144_scenes_with_an_applied_delay() {
    let environment = ideal_delays("radio", "1000000");
    let first_at = |outcome: &Outcome| outcome.capture[0][0].iter().find(|(_, re, im)| *re != 0 || *im != 0).map(|(k, _, _)| *k).expect("a heard sample");

    // s1
    let (unpinned, pinned) = (s1(&environment, false, None, 600), s1(&environment, true, None, 600));
    assert_same_signal(&unpinned, &pinned);
    let base = s1(&json!({}), false, None, 600);
    assert_eq!(first_at(&unpinned), first_at(&base) + 42, "the first heard sample moves by 37 + 5 samples");
    assert!(unpinned.kept.iter().all(|kept| *kept <= 110), "{:?}", unpinned.kept.iter().max());
    assert_eq!(*unpinned.kept.last().unwrap(), 0);
    assert_eq!(*pinned.kept.last().unwrap(), 600);

    // s3
    let ((unpinned, stop_at), (pinned, _)) = (s3(&environment, false), s3(&environment, true));
    assert_same_signal(&unpinned, &pinned);
    let during: Vec<usize> = unpinned.ticks.iter().zip(&unpinned.kept).filter(|(t, _)| **t >= 3_000_000 && **t < stop_at).map(|(_, k)| *k).collect();
    assert!(!during.is_empty() && during.iter().all(|k| *k == 1), "the repeat is kept while it radiates: {during:?}");
    assert_eq!(*unpinned.kept.last().unwrap(), 0);
    assert_eq!(*pinned.kept.last().unwrap(), 1);
    assert_eq!(section_of(&unpinned, 0, "bursts")[0]["end"], "stop");

    // s4a
    for (stop_off, left) in [(1_500, 301), (2_300, 302)] {
        let (unpinned, pinned) = (s4a(&environment, false, stop_off), s4a(&environment, true, stop_off));
        assert_same_signal(&unpinned, &pinned);
        assert_eq!(*unpinned.kept.last().unwrap(), 0, "stop at +{stop_off}");
        assert_eq!(*pinned.kept.last().unwrap(), left, "stop at +{stop_off}");
        assert_eq!(section_of(&unpinned, 0, "rejected").as_array().unwrap().len(), if stop_off == 1_500 { 2 } else { 1 });
        assert_eq!(section_of(&unpinned, 0, "bursts").as_array().unwrap().iter().filter(|b| b["end"] == "stop").count(), 1);
    }

    // t1
    let (unpinned, pinned) = (t1(&environment, false), t1(&environment, true));
    assert_same_signal(&unpinned, &pinned);
    assert_eq!(nonzero(&unpinned.capture[0]), 300 * 16, "{}", section_of(&unpinned, 0, "rejected"));
    assert_eq!(unpinned.changes.last().unwrap().0, 0, "after the last burst has been read, no change is held");
    let most = unpinned.changes.iter().map(|(tx, _)| *tx).max().unwrap();
    assert!(most <= 4, "at most what is in reach is held: {most}");
    assert_eq!(section_of(&unpinned, 0, "rejected").as_array().unwrap().len(), 0);
    assert_eq!(pinned.changes.last().unwrap().0, 2 * 600, "an Unknown horizon folds nothing");

    // s13 with each radio's own rate as the key
    let environment13 = json!({ "sim.radios": {
        "a": {
            "tx": { "0": { "tx_delay_samples": { "999999997": 37 } } },
            "rx": { "0": { "rx_delay_samples": { "999999997": 5 } } },
        },
        "b": {
            "tx": { "0": { "tx_delay_samples": { "999999999": 37 } } },
            "rx": { "0": { "rx_delay_samples": { "999999999": 5 } } },
        },
    } });
    let (unpinned, pinned) = (s13(false, &environment13), s13(true, &environment13));
    let (o, v) = (unpinned.outcome(), pinned.outcome());
    assert_eq!(o.capture, v.capture);
    assert_eq!(o.sections, v.sections);
    assert!(nonzero(&o.capture[1]) > 0, "b hears the burst");
    assert_eq!(unpinned.log.last().unwrap().1, 0, "kept until read, then gone");
    assert_eq!(
        section_of(&o, 0, "delays"),
        json!([
            { "direction": "rx", "channel": 0, "rate_hz": 999_999_997, "declared": 0, "applied": 5, "source": "measured" },
            { "direction": "tx", "channel": 0, "rate_hz": 999_999_997, "declared": 0, "applied": 37, "source": "measured" },
        ])
    );
    assert_eq!(
        section_of(&o, 1, "delays"),
        json!([
            { "direction": "rx", "channel": 0, "rate_hz": 999_999_999, "declared": 0, "applied": 5, "source": "measured" },
            { "direction": "tx", "channel": 0, "rate_hz": 999_999_999, "declared": 0, "applied": 37, "source": "measured" },
        ])
    );
}

/// S1a-2: each reader of a channel's path delay keeps what the applied delay still needs: retiring a
/// segment, folding a transmit timeline, and the receive floor's five samples.
#[test]
fn s1a_d5b_each_reader_keeps_what_the_applied_delay_still_needs() {
    let environment = ideal_delays("radio", "1000000");
    let rig = |environment: &serde_json::Value| {
        let (world, radio, _z) = loopback_rig_in(with_extra(loopback_with_pin(false, None), environment), false);
        (world, radio)
    };

    // (1) retirement: the burst ends at 1 980; at the round after block 0 the applied horizon
    // still reads sample 1 957, so the segment stays; with declared delays it is retired.
    let run_retire = |environment: &serde_json::Value| {
        let (world, mut radio) = rig(environment);
        let samples: Vec<(f32, f32)> = (0..30).map(|n| (d(100 + n as i16), d(-50))).collect();
        radio.push(burst(&radio, &world, world.waveform(&samples), 1_950, false));
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 1_999_001);
        let kept_after_first = radio.mock.retained().segments;
        step(&world, &mut [&mut radio], 3_999_001);
        let kept_after_second = radio.mock.retained().segments;
        (kept_after_first, kept_after_second, radio.received(0))
    };
    let (kept_after_first, kept_after_second, received) = run_retire(&environment);
    assert_eq!(kept_after_first, 1, "the applied transmit delay keeps the segment for the tail the next block reads");
    assert_eq!(kept_after_second, 0, "once read, the segment goes");
    let heard: Vec<i64> = received.iter().filter(|(_, re, im)| *re != 0.0 || *im != 0.0).map(|(k, _, _)| *k).collect();
    assert_eq!(heard, (1_992..=2_021).collect::<Vec<_>>(), "the 30-sample marker is heard 42 samples late");
    assert_eq!(received.iter().find(|(k, _, _)| *k == 2_022).map(|(_, re, im)| (*re, *im)), Some((0.0, 0.0)));
    assert_eq!(run_retire(&json!({})).0, 0, "with the declared delay the segment is already retired");

    // (2) fold: a gain change at sample 1 970 between two bursts; at the same round the applied
    // fold horizon is sample 1 957 and keeps the second burst's gain and frequency changes.
    let run_fold = |environment: &serde_json::Value| {
        let (world, mut radio) = rig(environment);
        radio.push(burst(&radio, &world, world.waveform(&[(HALF, 0.0); 10]), 100, false));
        step(&world, &mut [&mut radio], 0);
        radio.push(Action::UpdateParameter { target: tgt("mock"), key: key("radio.tx.c0.gain_db"), value: Value::num(6.0).unwrap(), class: UpdateClass::Cold, at: None });
        radio.push(burst(&radio, &world, world.waveform(&[(QUARTER, 0.0); 10]), 1_970, false));
        step(&world, &mut [&mut radio], 120_000);
        step(&world, &mut [&mut radio], 1_999_001);
        let rejected = radio.section("rejected");
        assert!(rejected.as_array().unwrap().is_empty(), "{rejected}");
        radio.mock.retained().tx_changes
    };
    assert_eq!(run_fold(&environment), 2, "the applied transmit delay keeps the changes at sample 1 970");
    assert_eq!(run_fold(&json!({})), 0, "with the declared delay the fold has already passed them");

    // (3) receive floor: a stopped receiver's floor is five samples lower with the applied
    // receive delay; since S2 the receive side's window (CH-15, CH-12) holds the segment 16 more
    // sample rounds (the full kernel's half window, 16 periods of 1 000 ticks, inside the budget
    // of 37 + 5 samples), so it stays for exactly 5 + 16 sample rounds past the declared retire.
    let run_floor = |environment: &serde_json::Value| {
        let (world, mut radio) = rig(environment);
        radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
        step(&world, &mut [&mut radio], 0);
        radio.push(burst(&radio, &world, world.waveform(&[(HALF, 0.0); 10]), 990, false));
        step(&world, &mut [&mut radio], 0);
        (0..24)
            .map(|round| {
                step(&world, &mut [&mut radio], 1_037_000 + 1_000 * round);
                radio.mock.retained().segments
            })
            .collect::<Vec<_>>()
    };
    let kept_for = |rounds: usize| (0..24).map(|round| usize::from(round < rounds)).collect::<Vec<_>>();
    assert_eq!(run_floor(&environment), kept_for(5 + 16), "the receive delay of five samples and the window of 16 keep the segment 21 sample rounds longer");
    let mut tx_only = environment.clone();
    tx_only["sim.radios"]["radio"]["rx"] = json!({});
    assert_eq!(run_floor(&tx_only), kept_for(16), "without the receive delay the floor retires it after the window alone");
}

const GOLDEN_T2B: &str = "sha256:8be0c2e7e55dfe6d60e8219463064486b3f8cbf5142230ac3b486907f7454307";
const GOLDEN_T2: &str = "sha256:529d53155e062fc77ed26a4a270031721876a511a51a82dee15a170c88333185";

// ---- sub-step B: the timelines ----------------------------------------------------------------------------------------------------------------------------------

/// [`loopback_rig`] on the given environment and constraints (the pin is part of the environment, when wanted).
fn rig_in(environment: serde_json::Value, pin: bool, profile: &str, constraints: &[(&str, Constraint)]) -> (World, Radio, Option<Radio>) {
    rig_at(environment, pin, profile, constraints, 0)
}

/// [`rig_in`] started at tick `t0` (an `x3xx` needs its start lead).
fn rig_at(environment: serde_json::Value, pin: bool, profile: &str, constraints: &[(&str, Constraint)], t0: i64) -> (World, Radio, Option<Radio>) {
    let world = World::new(environment);
    let mut radio = prepare(&world, Options { profile, constraints, ..Options::default() }).unwrap();
    let mut z = pin.then(|| prepare(&world, Options { profile, fragment: "z", id: "dev_z", ..Options::default() }).unwrap());
    for r in [Some(&mut radio), z.as_mut()].into_iter().flatten() {
        r.mock.arm().unwrap();
        r.mock.start(Some(TimePoint::new(ROOT, t0))).unwrap();
    }
    step(&world, &mut [&mut radio], t0);
    (world, radio, z)
}

fn coupling_json(tx_channel: u16, pin: bool) -> serde_json::Value {
    let mut couplings = vec![json!({ "tx": "radio", "tx_channel": tx_channel, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 })];
    if pin {
        couplings.push(json!({ "tx": "radio", "tx_channel": tx_channel, "rx": "z", "rx_channel": 0, "gain_db": 0.0 }));
    }
    json!({ "sim.seed": 5, "sim.channel": { "couplings": couplings } })
}

fn update(key_name: &str, value: f64) -> Action {
    Action::UpdateParameter { target: tgt("mock"), key: key(key_name), value: Value::num(value).unwrap(), class: UpdateClass::Cold, at: None }
}

const F: f64 = 1.0e9;

/// Burst `k` of the sequential series: 16 samples at sample `2 000 + 4 100 k`. RM-21 takes a staged value only once the last booked burst has ended, so the series stages and books burst `k` after
/// burst `k − 1` has ended and three milliseconds before its own start; `forced(k)` is the tick of a round that does it.
fn series_start(k: usize) -> i64 {
    2_000 + 4_100 * k as i64
}

fn series_forced(k: usize) -> i64 {
    if k == 0 { 0 } else { (series_start(k - 1) + 20) * 1_000 }
}

/// Stages the transmit gain and a frequency that alternates off the receiver's, and books burst `k`, when its round has come; returns whether it did.
fn series_burst(radio: &Radio, world: &World, k: usize, t: i64) -> bool {
    if t < series_forced(k) {
        return false;
    }
    radio.push(update("radio.tx.c0.gain_db", -((k % 6) as f64)));
    radio.push(update("radio.tx.c0.frequency_hz", F + (k % 2) as f64 * 1.0e6));
    let waveform = world.waveform(&marker(k));
    radio.push(burst(radio, world, waveform, series_start(k), false));
    true
}

fn f_constraints() -> [(&'static str, Constraint); 3] {
    [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(F).unwrap())), ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(F).unwrap()))]
}

fn t1(environment: &serde_json::Value, pin: bool) -> Outcome {
    let (world, mut radio, _z) = rig_in(with_extra(coupling_json(0, pin), environment), pin, "ideal", &f_constraints());
    let (mut next, mut log) = (0, Log::default());
    let forced: Vec<i64> = (0..600).map(series_forced).collect();
    rounds_at(
        &world,
        &mut radio,
        series_start(600) * 1_000 + 20_000_000,
        &forced,
        |world, radio, t| {
            if next < 600 && series_burst(radio, world, next, t) {
                next += 1;
            }
        },
        &mut log,
    );
    finish(&radio, log)
}

/// T1 (item 12): 600 bursts, each staged with its own gain and a frequency that alternates off the receiver's. The transmit timelines hold what is in reach of the readers and nothing more, and
/// what the receiver hears (the even bursts, each at its gain; the odd ones are silent) is the control's, which keeps every change (the pin's horizon is `Unknown`, so nothing folds).
#[test]
fn i144_t1_a_burst_heavy_run_keeps_the_tx_timelines_bounded() {
    let (unpinned, pinned) = (t1(&json!({}), false), t1(&json!({}), true));
    assert_same_signal(&unpinned, &pinned);
    assert_eq!(
        nonzero(&unpinned.capture[0]),
        300 * 16,
        "the even bursts are heard and the odd ones are not: {} {}",
        section_of(&unpinned, 0, "rejected").as_array().unwrap().len(),
        section_of(&unpinned, 0, "rejected").get(0).map_or(String::new(), |r| r.to_string())
    );
    assert_eq!(unpinned.changes.last().unwrap().0, 0, "after the last burst has been read, no change is held");
    let most = unpinned.changes.iter().map(|(tx, _)| *tx).max().unwrap();
    // Two changes a burst; the readers lag by one block, which is less than the 4.1 ms between two bursts.
    assert!(most <= 4, "at most what is in reach is held: {most}");
    assert_eq!(section_of(&unpinned, 0, "rejected").as_array().unwrap().len(), 0, "{}", section_of(&unpinned, 0, "rejected"));
    assert_eq!(pinned.changes.last().unwrap().0, 2 * 600, "an Unknown horizon folds nothing");
}

/// T1b: a transmit channel no coupling carries (`Never`) folds completely after every round, although bursts keep appending to it, and its segments go as well.
#[test]
fn i144_t1b_an_uncoupled_transmit_channel_folds_completely() {
    let (world, mut radio, _z) = rig_in(coupling_json(1, false), false, "ideal", &f_constraints());
    let (mut next, mut log) = (0, Log::default());
    let forced: Vec<i64> = (0..300).map(series_forced).collect();
    rounds_at(
        &world,
        &mut radio,
        series_start(300) * 1_000 + 20_000_000,
        &forced,
        |world, radio, t| {
            if next < 300 && series_burst(radio, world, next, t) {
                next += 1;
            }
        },
        &mut log,
    );
    let outcome = finish(&radio, log);
    assert_eq!(next, 300);
    assert!(outcome.changes.iter().all(|(tx, _)| *tx == 0), "nothing is held after any round: {:?}", outcome.changes.iter().map(|(tx, _)| *tx).max());
    assert_eq!(nonzero(&outcome.capture[0]), 0, "nothing reaches the receiver");
    assert_eq!(*outcome.kept.last().unwrap(), 0);
}

/// T3: while a receiver has promised nothing (the pin), nothing folds; once it has promised, the changes go with no further Action.
#[test]
fn i144_t3_a_fold_never_runs_on_an_unknown_horizon() {
    let (world, mut radio, z) = rig_in(coupling_json(0, true), true, "ideal", &f_constraints());
    let mut z = z.unwrap();
    let (mut next, mut log) = (0, Log::default());
    let forced: Vec<i64> = (0..100).map(series_forced).collect();
    let end = series_start(100) * 1_000 + 20_000_000;
    rounds_at(
        &world,
        &mut radio,
        end,
        &forced,
        |world, radio, t| {
            if next < 100 && series_burst(radio, world, next, t) {
                next += 1;
            }
        },
        &mut log,
    );
    assert_eq!(log.2.last().unwrap().0, 200, "100 bursts, two changes each, none folded");
    for t in [end + 1, end + 2, end + 3] {
        step(&world, &mut [&mut radio, &mut z], t);
    }
    assert_eq!(radio.mock.retained().tx_changes, 0);
}

/// One cycle of T2's choreography at `t_k`: the receive stream is stopped, restaged (gain, frequency) and restarted 3 ms later, and a burst at the new frequency lands in the new segment.
/// On `x3xx` the restart books its origin about 22 ms after the `start_rx` (the start leads, RM-20), so its burst comes 30 ms after `t_k` and the cycles are 50 ms apart.
fn rx_cycle(radio: &Radio, world: &World, k: usize, t_k: i64, x3xx: bool) {
    let freq = F + (k % 2) as f64 * 1.0e6;
    let gain = if x3xx { (k % 7) as f64 } else { -((k % 7) as f64) };
    radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
    radio.push(update("radio.rx.c0.gain_db", gain));
    radio.push(update("radio.rx.c0.frequency_hz", freq));
    radio.push(start_rx("mock/rx/s0", t_k + 3_000_000));
    radio.push(update("radio.tx.c0.frequency_hz", freq));
    let waveform = world.waveform(&marker(k));
    radio.push(burst(radio, world, waveform, (t_k + if x3xx { 30_000_000 } else { 5_000_000 }) / 1_000, false));
}

fn t2(profile: &str, cycles: usize) -> Outcome {
    // An `x3xx` starts two seconds in (its start lead); the cycles follow it.
    let (t0, gap): (i64, i64) = if profile == "ideal" { (0, 10_000_000) } else { (2_000_000_000, 50_000_000) };
    let constraints = if profile == "ideal" { f_constraints().to_vec() } else { vec![("radio.tx.c0.stream", eq(Scalar::from(0)))] };
    let (world, mut radio, _z) = rig_at(coupling_json(0, false), false, profile, &constraints, t0);
    let forced: Vec<i64> = (1..=cycles as i64).map(|k| t0 + k * gap).collect();
    let (mut next, mut log) = (1, Log::default());
    rounds_at(
        &world,
        &mut radio,
        t0 + (cycles as i64 + 2) * gap,
        &forced,
        |world, radio, t| {
            if next <= cycles && t >= t0 + next as i64 * gap {
                rx_cycle(radio, world, next, t0 + next as i64 * gap, profile != "ideal");
                next += 1;
            }
        },
        &mut log,
    );
    finish(&radio, log)
}

/// T2 (item 12, R20): `b` restarts its receive stream 200 times, each with a new gain and frequency. Its receive timelines fold at its stream's own cursor, so they hold a few changes at most,
/// and what it hears is what it heard before the fold existed (a hash of the capture made on the tree before this change).
#[test]
fn i144_t2_rx_timelines_fold_at_the_receivers_cursor() {
    let outcome = t2("ideal", 200);
    assert_eq!(hash_of(&outcome.capture[0]), GOLDEN_T2, "the capture of the tree at 144-A (6e9495ad), before any fold");
    assert_eq!(section_of(&outcome, 0, "rejected").as_array().unwrap().len(), 0, "{}", section_of(&outcome, 0, "rejected"));
    let most = outcome.changes.iter().map(|(_, rx)| *rx).max().unwrap();
    assert!(most <= 8, "what is in reach of the cursor is held, not the 400 changes a Run of 200 restarts appends: {most}");
    assert!(nonzero(&outcome.capture[0]) >= 190 * 16, "the bursts of the cycles are heard: {}", nonzero(&outcome.capture[0]));
}

/// T2b: the same choreography on `x3xx`, whose receive channels redraw their LO phase at each restart (MR-34): every restart takes effect (a segment per restart), the receive timelines grow
/// by the restart's changes and are folded back (a bound that 90 unfolded changes break), a second Run is the same (CH-11), and what is heard is the capture of the tree before any fold.
#[test]
fn i144_t2b_random_phase_channels_fold_and_reproduce() {
    let (first, second) = (t2("x3xx", 30), t2("x3xx", 30));
    assert_eq!(first.capture, second.capture);
    assert_eq!(first.sections, second.sections);
    let rx_segments = section_of(&first, 0, "segments").as_array().unwrap().iter().filter(|s| s["direction"] == "rx").count();
    assert_eq!(rx_segments, 31, "the first segment and one for each of the 30 restarts");
    assert_eq!(section_of(&first, 0, "rejected").as_array().unwrap().len(), 0, "{}", section_of(&first, 0, "rejected"));
    let most = first.changes.iter().map(|(_, rx)| *rx).max().unwrap();
    assert!(most <= 12, "{most}");
    assert!(nonzero(&first.capture[0]) == 30 * 16, "every burst of the restarts is heard: {}", nonzero(&first.capture[0]));
    assert_eq!(hash_of(&first.capture[0]), GOLDEN_T2B, "the capture of the tree at 144-A (6e9495ad), before any fold");
}
