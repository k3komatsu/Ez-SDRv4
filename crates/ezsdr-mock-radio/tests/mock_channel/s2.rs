//! Plan 36 S2-2: the Mock passes `Receive::Grids`, so its receive goes through the band-limiting interpolation (spec 11 CH-15, spec 09 MR-27, MR-31).
//!
//! The reference is R-K of the plan: `radios::ref_received_kernel`, written from CH-15's formula with exact integer instants (1 MS/s both sides on the 1 GHz root).

use super::radios::{RefBurstRotating, clock_of, ref_received_kernel, ref_received_rotating};
use super::segments::{capture_of, loopback_rig_in};
use super::*;
use ezsdr_hostmem::quantize;

/// The `ideal` loopback of `radio` (`tx0 -> rx0`) with the coupling's `delay_ns`, and the pin `z` when `pin` (never stepped, so nothing is retired).
fn env(pin: bool, delay_ns: i64, extra: serde_json::Value) -> serde_json::Value {
    let mut couplings = vec![json!({ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0, "delay_ns": delay_ns })];
    if pin {
        couplings.push(json!({ "tx": "radio", "tx_channel": 0, "rx": "z", "rx_channel": 0, "gain_db": 0.0, "delay_ns": delay_ns }));
    }
    let mut environment = json!({ "sim.seed": 5, "sim.channel": { "couplings": couplings } });
    for (name, value) in extra.as_object().unwrap() {
        environment[name] = value.clone();
    }
    environment
}

/// `len` samples on the sc16 grid whose two parts differ and are not smooth.
fn wave(len: usize) -> Vec<(f32, f32)> {
    (0..len).map(|n| (d((((n * 37 + 11) % 400) as i16 - 200) * 40), d((((n * 53 + 5) % 300) as i16 - 150) * 50))).collect()
}

fn rows(radio: &Radio) -> Vec<serde_json::Value> {
    radio.section("windows").as_array().expect("windows is a list").clone()
}

fn row(coupling: usize, tx: &str, tx_channel: u16, rx_channel: u16, window_ticks: &str, kernel: &str) -> serde_json::Value {
    json!({ "coupling": coupling, "tx": tx, "tx_channel": tx_channel, "rx_channel": rx_channel, "window_ticks": window_ticks, "kernel": kernel })
}

/// The 1 MS/s `ideal` radio at frequencies `tx_hz` and `rx_hz`, started at tick 0, one block (2 000 samples) of it run with `samples` radiated from sample `start`.
fn run_ideal(delay_ns: i64, tx_hz: f64, samples: &[(f32, f32)], start: i64) -> (World, Radio) {
    let world = World::new(env(false, delay_ns, json!({})));
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.rx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(tx_hz).unwrap())),
        ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0).unwrap())),
    ];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    step(&world, &mut [&mut radio], 0);
    let waveform = world.waveform(samples);
    radio.push(burst(&radio, &world, waveform, start, false));
    step(&world, &mut [&mut radio], 0);
    step(&world, &mut [&mut radio], 1_999_001);
    assert_eq!(radio.section("rejected"), json!([]));
    (world, radio)
}

/// `ref_received_kernel` against what was received, per sample: the largest code difference, and how many samples the reference hears.
fn against_reference(world: &World, received: &[(i64, f32, f32)], delay_ns: i64, burst: &RefBurstRotating) -> (i32, usize) {
    let (tx_origin, rx_origin) = (i128::from(clock_of(world, "mock", "tx").0), i128::from(clock_of(world, "mock", "rx").0));
    let (mut worst, mut heard) = (0, 0);
    for &(k, re, im) in received {
        let want = ref_received_kernel(std::slice::from_ref(burst), k, 0, 0, delay_ns, (1.0, 0.0), 0, 0, tx_origin, rx_origin);
        let got = (quantize(re), quantize(im));
        match want {
            Some((want_re, want_im)) => {
                heard += 1;
                worst = worst.max((i32::from(got.0) - i32::from(want_re)).abs()).max((i32::from(got.1) - i32::from(want_im)).abs());
            }
            None => assert_eq!(got, (0, 0), "sample {k} is silent in the reference"),
        }
    }
    (worst, heard)
}

/// An `x3xx` self loopback, `tx_hz` into 1 MS/s, a repeating ramp from the first sample after the lead, run for twenty blocks (the bench's rig).
fn x3xx_loop(tx_hz: f64) -> (World, Radio, i64) {
    const T0: i64 = 2_000_000_000;
    let world = World::new(loopback(None));
    let constraints = [
        ("radio.tx.c0.stream", eq(Scalar::from(0))),
        ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(tx_hz).unwrap())),
        ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
        ("radio.tx.c0.gain_db", eq(Scalar::try_from(0.0).unwrap())),
        ("radio.rx.c0.gain_db", eq(Scalar::try_from(0.0).unwrap())),
        ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0).unwrap())),
        ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0).unwrap())),
    ];
    let mut radio = prepare(&world, Options { profile: "x3xx", constraints: &constraints, ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, T0))).unwrap();
    step(&world, &mut [&mut radio], T0);
    let at = ((T0 + 10_000_000) as i128 * tx_hz as i128 / 1_000_000_000) as i64;
    radio.push(burst(&radio, &world, world.waveform(&ramp(1_000)), at, false));
    step(&world, &mut [&mut radio], T0);
    assert_eq!(radio.section("rejected"), json!([]));
    step(&world, &mut [&mut radio], T0 + 10_000_000 + 20 * 2_000_000);
    (world, radio, at)
}

/// An x3xx loopback at one rate and one frequency is unchanged: the 45 transmit samples of path delay put sample `j` of the burst at receive sample `j + 45` of the same grid,
/// whose magnitude is the sample's (an x3xx's random LO phases turn the value, not its magnitude, as in `s4a`), and the window the radio declares is the full kernel's.
#[test]
fn s2_x1_an_x3xx_loopback_at_one_rate_is_unchanged() {
    let (world, radio, at) = x3xx_loop(1_000_000.0);
    let (tx_origin, tx_ratio) = clock_of(&world, "mock", "tx");
    let (rx_origin, rx_ratio) = clock_of(&world, "mock", "rx");
    assert_eq!((tx_ratio, rx_ratio), (Rational::new(1_000, 1).unwrap(), Rational::new(1_000, 1).unwrap()));
    assert_eq!((rx_origin - tx_origin) % 1_000, 0, "the grids line up");
    let shift = (rx_origin - tx_origin) / 1_000;
    let wave = ramp(1_000);
    let mut heard = 0;
    let capture = capture_of(&radio);
    // The bits of the S2-1 output (the hold): a same-rate path is a pass-through, so the Mock's kernel reads the same samples (the x3xx's LO phases are drawn from the seed, MR-34).
    assert_eq!(super::segments::hash_of(&capture), "sha256:c3122438948a23feae720e006791703702eb49293976b47a4e6fe06c37f48b7d");
    for &(k, re, im) in &capture[0] {
        let (re, im) = (f32::from_bits(re), f32::from_bits(im));
        let index = k + shift - 45 - at;
        let want = if (0..1_000).contains(&index) { wave[index as usize] } else { (0.0, 0.0) };
        let (got, want) = (f64::from(re).hypot(f64::from(im)), f64::from(want.0).hypot(f64::from(want.1)));
        assert!((got - want).abs() < f64::from(RX_MAGNITUDE_BOUND), "sample {k}: magnitude {got}, the clock puts {want} there");
        heard += usize::from((0..1_000).contains(&index));
    }
    assert_eq!(heard, 1_000, "the whole burst is heard");
    assert_eq!(rows(&radio), vec![row(0, "radio", 0, 0, "16000/1", "full")]);
}

/// A burst 0.3 of a rate off the receiver's frequency and a path delay that is not a whole sample goes through the kernel: the code equals R-K's within one code, and is
/// at least ten codes from the value a zero-order hold gives, which is what the old Mock heard.
#[test]
fn s2_x2_an_offset_inside_the_band_goes_through_the_kernel() {
    // 16 500 ns is half a sample past the full kernel's half window (16 000 ticks), so the path is `full` and its points are off the grid.
    let delay_ns = 16_500;
    let samples = wave(300);
    let (world, radio) = run_ideal(delay_ns, 1_000_300_000.0, &samples, 100);
    let burst = RefBurstRotating { start: 100, len: 300, samples, frequency_hz: 1_000_300_000 };
    let received = radio.received(0);
    let (worst, heard) = against_reference(&world, &received, delay_ns, &burst);
    assert!(heard >= 300, "the reference hears the burst ({heard} samples)");
    assert!(worst <= 1, "the radio is within one code of R-K, got {worst}");
    let (tx_origin, rx_origin) = (i128::from(clock_of(&world, "mock", "tx").0), i128::from(clock_of(&world, "mock", "rx").0));
    let (tx_ratio, rx_ratio) = (Rational::new(1_000, 1).unwrap(), Rational::new(1_000, 1).unwrap());
    let apart = received
        .iter()
        .filter_map(|&(k, re, im)| {
            let hold = ref_received_rotating(std::slice::from_ref(&burst), k, 0, 0, delay_ns, (1.0, 0.0), 0, 0, tx_origin, tx_ratio, rx_origin, rx_ratio)?;
            Some((i32::from(quantize(re)) - i32::from(hold.0)).abs().max((i32::from(quantize(im)) - i32::from(hold.1)).abs()))
        })
        .max()
        .unwrap();
    assert!(apart >= 10, "the kernel differs from the hold by {apart} codes");
    assert_eq!(rows(&radio), vec![row(0, "radio", 0, 0, "16000/1", "full")]);
}

/// A tone 0.8 of the rate above the receiver, which a hold folded to -0.2 of the rate at full amplitude (KL-17), is stopped: every code in the middle of a long burst is zero (over 90 dB down from a
/// tone of 16 384 codes), while the same tone on the receiver's frequency passes within 0.5 per mille. With a 10 MS/s transmitter into the 1 MS/s receiver and a budget of 4 500 ticks (`shrunk`) the
/// kernel is shorter, and a tone this far out is still 60 dB down (measured 70 dB) and an on-frequency tone flat to 0.01 dB. That is not the shrunk kernel's figure just outside the band (15 to 19 dB, ripple
/// 1 to 1.7 dB, KL-17): those are the S2-0 table's, which no Mock test measures.
#[test]
fn s2_x3_an_out_of_band_offset_is_stopped() {
    let delay_ns = 16_500;
    let tone = vec![(HALF, 0.0); 600];
    let level = |tx_hz: f64| {
        let (_, radio) = run_ideal(delay_ns, tx_hz, &tone, 100);
        // The burst is on the air from receive sample 117 to 716; the window is 16 samples either side.
        let middle: Vec<f64> = radio.received(0).into_iter().filter(|(k, _, _)| (150..680).contains(k)).map(|(_, re, im)| f64::from(re).hypot(f64::from(im))).collect();
        assert_eq!(middle.len(), 530);
        (middle.iter().copied().fold(0.0, f64::max), middle.iter().copied().fold(f64::MAX, f64::min), radio)
    };
    let (pass_max, pass_min, _) = level(1_000_000_000.0);
    assert!(pass_max <= f64::from(HALF) * 1.0005 && pass_min >= f64::from(HALF) * 0.9995, "the tone on frequency passes: {pass_min}..{pass_max}");
    let (stop_max, _, radio) = level(1_000_800_000.0);
    assert_eq!(stop_max, 0.0, "an out-of-band tone is below half a code (over 90 dB down)");
    assert_eq!(rows(&radio), vec![row(0, "radio", 0, 0, "16000/1", "full")]);

    // 10 MS/s into 1 MS/s, `delay_ns = 4 500`: shrunk. A burst of 6 000 transmit samples (600 receive samples).
    let level_shrunk = |tx_hz: f64| {
        let world = World::new(env(false, 4_500, json!({})));
        let constraints = [
            ("radio.tx.c0.stream", eq(Scalar::from(0))),
            ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(10_000_000.0).unwrap())),
            ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_000_000.0).unwrap())),
            ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(tx_hz).unwrap())),
            ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0).unwrap())),
        ];
        let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        step(&world, &mut [&mut radio], 0);
        radio.push(burst(&radio, &world, world.waveform(&vec![(HALF, 0.0); 6_000]), 1_000, false));
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 1_999_001);
        let middle: Vec<f64> = radio.received(0).into_iter().filter(|(k, _, _)| (150..680).contains(k)).map(|(_, re, im)| f64::from(re).hypot(f64::from(im))).collect();
        assert_eq!(rows(&radio), vec![row(0, "radio", 0, 0, "4500/1", "shrunk")]);
        assert_eq!(middle.len(), 530, "every receive sample of 150..680 is published");
        (middle.iter().copied().fold(0.0, f64::max), middle.iter().copied().fold(f64::MAX, f64::min))
    };
    let (shrunk_pass_max, shrunk_pass_min) = level_shrunk(1_000_000_000.0);
    let (shrunk_stop, _) = level_shrunk(1_000_800_000.0);
    let stopped_db = 20.0 * (f64::from(HALF) / shrunk_stop).log10();
    let ripple_db = 20.0 * (shrunk_pass_max / shrunk_pass_min).log10();
    // A tone far from the band (0.8 of the receive rate, 8 transmit-rate units of the kernel's cut-off) is stopped even by the short kernel; its transition band (KL-17: 15 to 19 dB) is wider.
    assert!(shrunk_pass_max <= f64::from(HALF) * 1.0005 && shrunk_pass_min >= f64::from(HALF) * 0.9995, "the shrunk pass is HALF: {shrunk_pass_min}..{shrunk_pass_max}");
    assert!(stopped_db >= 60.0 && ripple_db <= 0.01, "shrunk: stopped {stopped_db:.1} dB, ripple {ripple_db:.3} dB");
}

/// The `windows` section is `[]` until the first receive block is published, then holds one row per path, written once: the later blocks add nothing. A Mock with no
/// receive stream publishes nothing, so keeps `[]`; an x3xx 10 MS/s transmitter into a 1 MS/s receiver has a window of its 45 transmit samples. The section is the eleventh.
#[test]
fn s2_x4_windows_are_written_once() {
    // Arm and start are done by `run_ideal`'s rig; before the first step the section is empty.
    let world = World::new(env(false, 16_500, json!({})));
    let mut radio = prepare(&world, Options::default()).unwrap();
    assert_eq!(radio.section("windows"), json!([]), "empty at prepare");
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    assert_eq!(radio.section("windows"), json!([]), "and after arm and start");
    step(&world, &mut [&mut radio], 0);
    assert_eq!(radio.section("windows"), json!([]), "and before any block is published");
    step(&world, &mut [&mut radio], 1_999_001);
    let first = radio.section("windows");
    assert_eq!(first, json!([row(0, "radio", 0, 0, "16000/1", "full")]), "one row at the first publish");
    for block in 2..8 {
        step(&world, &mut [&mut radio], block * 2_000_000 - 999);
    }
    assert_eq!(radio.section("windows"), first, "later blocks write nothing");
    assert!(radio.mock.instance().sections.keys().any(|name| name.as_str() == "ezsdr.radio.mock.windows"));
    assert_eq!(radio.mock.instance().sections.len(), 11, "MR-27 has eleven sections");

    // No receive stream: the Mock never publishes a receive block, so the section stays empty (its coupling ends at a second radio).
    let environment = json!({ "sim.seed": 5, "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "z", "rx_channel": 0, "gain_db": 0.0, "delay_ns": 16_500 }] } });
    let world = World::new(environment);
    let mut tx_only = prepare(&world, Options { selector: &[("rx", Value::from(0_i64))], ..Options::default() }).unwrap();
    let mut z = prepare(&world, Options { fragment: "z", id: "dev_z", ..Options::default() }).unwrap();
    for radio in [&mut tx_only, &mut z] {
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    }
    step(&world, &mut [&mut tx_only, &mut z], 0);
    step(&world, &mut [&mut tx_only, &mut z], 3_999_001);
    assert_eq!(tx_only.section("windows"), json!([]));
    assert_eq!(z.section("windows"), json!([row(0, "radio", 0, 0, "16000/1", "full")]));

    // x3xx at 10 MS/s transmit, 1 MS/s receive: T_c = 100 ticks, 45 samples of path delay, so 4 500 < 16 000: shrunk.
    let (_, x3xx, _) = x3xx_loop(10_000_000.0);
    assert_eq!(rows(&x3xx), vec![row(0, "radio", 0, 0, "4500/1", "shrunk")]);
}

/// Ending the Run in the middle of a block, with a window that holds the last samples back, gives the last partial block the values a transmitter that is never retired gives (the pinned twin keeps
/// every segment): by a Stop Action at a tick inside the block, and by the Provider's orderly stop.
#[test]
fn s2_x5_a_run_that_ends_inside_a_block() {
    let run = |pin: bool, orderly: bool| {
        let (world, mut radio, _z) = loopback_rig_in(env(pin, 16_500, json!({})), pin);
        step(&world, &mut [&mut radio], 0);
        radio.push(burst(&radio, &world, world.waveform(&wave(600)), 2_100, false));
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 2_000_000);
        // The end lands in the middle of block 1, while the burst is on the air.
        if orderly {
            step(&world, &mut [&mut radio], 2_600_000);
            radio.mock.stop(ezsdr_kernel::module_api::StopMode::Orderly).unwrap();
        } else {
            radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
            step(&world, &mut [&mut radio], 2_600_000);
            step(&world, &mut [&mut radio], 6_000_001);
        }
        (capture_of(&radio), radio.mock.retained().segments)
    };
    for orderly in [false, true] {
        let (unpinned, kept) = run(false, orderly);
        let (pinned, pinned_kept) = run(true, orderly);
        // After an orderly stop no round follows, so nothing is retired in it.
        assert!(orderly || pinned_kept > kept, "the unpinned run retired the segment ({kept} against {pinned_kept})");
        assert_eq!(unpinned, pinned, "orderly {orderly}");
        let samples = &unpinned[0];
        assert_ne!(samples.len() % 2_000, 0, "orderly {orderly}: the run ends inside a block ({} samples)", samples.len());
        assert!(samples.iter().rev().take(200).any(|(_, re, im)| *re != 0 || *im != 0), "orderly {orderly}: the last partial block carries the signal");
    }
}

/// A receive restart (a Stop and a `start_rx`, which opens a new SampleClock with a new origin) and an overflow leave the window as it was and the values the pinned twin's.
#[test]
fn s2_x6_restart_and_overflow_keep_the_window_exact() {
    // 16 500 ns: a fractional delay (the kernel); 16 000 ns: whole samples (the pass-through).
    for delay_ns in [16_500, 16_000] {
        let run = |pin: bool| {
            let extra = json!({ "sim.faults": [{ "at_ns": 7_000_000, "fault": "rx_overflow", "target": "radio" }] });
            let (world, mut radio, _z) = loopback_rig_in(env(pin, delay_ns, extra), pin);
            step(&world, &mut [&mut radio], 0);
            radio.push(burst(&radio, &world, world.waveform(&ramp(1_000)), 100, true));
            step(&world, &mut [&mut radio], 0);
            step(&world, &mut [&mut radio], 2_000_001);
            let before = rows(&radio);
            radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
            step(&world, &mut [&mut radio], 2_500_000);
            radio.push(Action::Command {
                target: tgt("mock/rx/s0"),
                ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
                verb: Ident::parse("start_rx").unwrap(),
                params: BTreeMap::new(),
                at: None,
            });
            step(&world, &mut [&mut radio], 3_300_000);
            for block in 2..=8 {
                step(&world, &mut [&mut radio], block * 2_000_000 + 1_300_000);
            }
            let origins: Vec<i64> =
                world.clocks.sample_clock_records().iter().filter(|record| record.stream() == Some(&rid("mock/rx/s0"))).map(|record| record.origin.ticks_in(ROOT).unwrap()).collect();
            assert!(origins.len() >= 2 && origins.windows(2).all(|pair| pair[0] != pair[1]), "the restart opened a clock with a new origin: {origins:?}");
            assert_eq!(radio.section("faults").as_array().unwrap().iter().filter(|fault| fault["applied"] == json!(true)).count(), 1, "the overflow was applied");
            // After the restart, the samples of the new SampleClock are R-K's: the repeat is a burst per period, and `clock_of` reads the newest records.
            let (tx_origin, rx_origin) = (i128::from(clock_of(&world, "mock", "tx").0), i128::from(clock_of(&world, "mock", "rx").0));
            let periods: Vec<RefBurstRotating> = (0..40).map(|i| RefBurstRotating { start: 100 + 1_000 * i, len: 1_000, samples: ramp(1_000), frequency_hz: 1_000_000_000 }).collect();
            let (mut checked, mut worst) = (0, 0);
            let capture = capture_of(&radio);
            for &(k, re, im) in capture[0].iter().skip(capture[0].len().saturating_sub(4_000)) {
                let (re, im) = (f32::from_bits(re), f32::from_bits(im));
                if let Some((want_re, want_im)) = ref_received_kernel(&periods, k, 0, 0, delay_ns, (1.0, 0.0), 0, 0, tx_origin, rx_origin) {
                    checked += 1;
                    worst = worst.max((i32::from(quantize(re)) - i32::from(want_re)).abs()).max((i32::from(quantize(im)) - i32::from(want_im)).abs());
                }
            }
            assert!(checked >= 1_000 && worst <= 1, "the last samples of the new clock are R-K's within one code ({checked} checked, worst {worst})");
            (capture, rows(&radio), before)
        };
        let (unpinned, rows_after, rows_before) = run(false);
        let (pinned, _, _) = run(true);
        assert_eq!(unpinned, pinned);
        assert!(unpinned[0].iter().any(|(_, re, im)| *re != 0 || *im != 0));
        assert_eq!(rows_before, vec![row(0, "radio", 0, 0, "16000/1", "full")]);
        assert_eq!(rows_after, rows_before, "the window is the same on the new origin");
    }
}

/// Two receive channels of one radio and a second reading radio hear what they hear in either stepping order, and each radio's section lists its own paths.
#[test]
fn s2_x7_two_receive_channels_and_two_readers() {
    let run = |a_first: bool| {
        let environment = json!({ "sim.seed": 5, "sim.channel": { "couplings": [
            { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0, "delay_ns": 16_500 },
            { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 1, "gain_db": 0.0, "delay_ns": 17_250 },
            { "tx": "b", "tx_channel": 0, "rx": "a", "rx_channel": 0, "gain_db": 0.0, "delay_ns": 16_000 }
        ] } });
        let world = World::new(environment);
        let a_constraints = [("radio.tx.c0.stream", eq(Scalar::from(0)))];
        let b_constraints = [("radio.tx.c0.stream", eq(Scalar::from(0))), ("radio.rx.c1.stream", eq(Scalar::from(0)))];
        let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", constraints: &a_constraints, ..Options::default() }).unwrap();
        let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", constraints: &b_constraints, ..Options::default() }).unwrap();
        for radio in [&mut a, &mut b] {
            radio.mock.arm().unwrap();
            radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        }
        ordered(&world, &mut a, &mut b, 0, a_first);
        a.push(burst(&a, &world, world.waveform(&wave(300)), 100, false));
        b.push(burst(&b, &world, world.waveform(&wave(200)), 300, false));
        ordered(&world, &mut a, &mut b, 0, a_first);
        for block in 1..=3 {
            ordered(&world, &mut a, &mut b, block * 2_000_000 - 999, a_first);
        }
        (capture_of(&a), capture_of(&b), rows(&a), rows(&b))
    };
    let (a1, b1, rows_a, rows_b) = run(true);
    let (a2, b2, _, _) = run(false);
    assert_eq!((a1.clone(), b1.clone()), (a2, b2), "the stepping order does not matter");
    assert_eq!(b1[0].len(), b1[1].len(), "two receive channels of b");
    assert!(a1[0].iter().any(|(_, re, im)| *re != 0 || *im != 0) && b1[0].iter().any(|(_, re, im)| *re != 0 || *im != 0) && b1[1].iter().any(|(_, re, im)| *re != 0 || *im != 0));
    assert_eq!(rows_a, vec![row(2, "b", 0, 0, "16000/1", "full")]);
    assert_eq!(rows_b, vec![row(0, "a", 0, 0, "16000/1", "full"), row(1, "a", 0, 1, "16000/1", "full")]);
}

/// CH-9, CH-15 (brief 11b, 11c): the window ends at the budget, `W = B`. `a` transmits at 1 MS/s (1 000 ticks) or at 3 MS/s (333 1/3 ticks), `b` receives at 1.001 MS/s and the coupling's `delay_ns` is
/// 5 000, so the path is `shrunk` with `W = B = 5 000`. Round `V` is the one in which `b` publishes its first block (its sample 1 999). Before that round `a` is given a tune change, a burst at another
/// frequency whose first sample is the first label at or after `V`, and in the second scene a Stop; the same round steps `a` and `b` in either order, so `b`'s read of the window races a's admission. What
/// `b` hears is the same in either order, `a` reports no `TIME_ERROR` (the booking is on time) and no rejection but the Stop's own, and `b` hears the second burst unless the Stop cancelled it.
#[test]
fn ch_09_s2_a_window_at_the_budget_in_either_order() {
    for (scene, stop, mhz) in [("burst at the round", false, 1), ("burst and a Stop", true, 1), ("3 MS/s", false, 3)] {
        let run = |a_first: bool| {
            let environment = json!({ "sim.seed": 5, "sim.channel": { "couplings": [{ "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": 0.0, "delay_ns": 5_000 }] } });
            let world = World::new(environment);
            let a_constraints = [
                ("radio.tx.c0.stream", eq(Scalar::from(0))),
                ("radio.tx.s0.sample_rate_hz", eq(Scalar::try_from(mhz as f64 * 1_000_000.0).unwrap())),
                ("radio.tx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0).unwrap())),
            ];
            let b_constraints = [
                ("radio.tx.c0.stream", eq(Scalar::from(0))),
                ("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(1_001_000.0).unwrap())),
                ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0).unwrap())),
            ];
            let mut a = prepare(&world, Options { fragment: "a", id: "dev_a", constraints: &a_constraints, ..Options::default() }).unwrap();
            let mut b = prepare(&world, Options { fragment: "b", id: "dev_b", constraints: &b_constraints, ..Options::default() }).unwrap();
            for radio in [&mut a, &mut b] {
                radio.mock.arm().unwrap();
                radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
            }
            let to = |world: &World, a: &mut Radio, b: &mut Radio, until: i64| {
                while let Some(due) = world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()).filter(|due| *due <= until) {
                    ordered(world, a, b, due, a_first);
                }
            };
            ordered(&world, &mut a, &mut b, 0, a_first);
            a.push(burst(&a, &world, world.waveform(&wave(800)), 100, false));
            ordered(&world, &mut a, &mut b, 0, a_first);
            to(&world, &mut a, &mut b, 1_500_000);
            let v = world.auth.next_due().map(|due| due.ticks_in(ROOT).unwrap()).expect("b's first publish is due");
            assert!(v > 1_900_000, "the round is b's publish: {v}");
            // Booked before the round, so that the round's own step of `a` admits it and `b`'s read at V comes before or after that admission by the order alone.
            a.push(Action::UpdateParameter { target: tgt("dev_a"), key: key("radio.tx.c0.frequency_hz"), value: Value::num(1_000_100_000.0).unwrap(), class: UpdateClass::Cold, at: None });
            a.push(burst(&a, &world, world.waveform(&wave(300)), (v * mhz + 999) / 1_000, false));
            if stop {
                a.push(Action::Stop { target: Some(tgt("dev_a/tx/s0")) });
            }
            ordered(&world, &mut a, &mut b, v, a_first);
            to(&world, &mut a, &mut b, 6_000_000);
            let late = a.drain_events().iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).count();
            assert_eq!(late, 0, "{scene}: the booking is on time (a_first {a_first})");
            let rejected = a.section("rejected").as_array().unwrap().len();
            // A Stop in the booking's own round cancels the burst that has not begun (MR-25); without it both are admitted.
            assert_eq!(rejected, usize::from(stop), "{scene}: rejected rows");
            let rows = b.section("windows");
            (b.received(0), rows)
        };
        let (first, rows) = run(true);
        let (second, _) = run(false);
        assert_eq!(first, second, "{scene}: the order of the steps changes what b hears");
        assert_eq!(rows, json!([{ "coupling": 0, "tx": "a", "tx_channel": 0, "rx_channel": 0, "window_ticks": "5000/1", "kernel": "shrunk" }]), "{scene}");
        // The first burst is on the air over labels 100..900 only; what b hears after its sample 1 900 is the second burst's (labels from about 1 999), which the window of the round's own publish reaches.
        assert_eq!(first.iter().skip(1_900).take(500).any(|(_, re, im)| *re != 0.0 || *im != 0.0), !stop, "{scene}: b hears the burst that begins just after the round unless the Stop cancelled it");
        assert!(first.iter().skip(10).take(1_000).any(|(_, re, im)| *re != 0.0 || *im != 0.0), "{scene}: and the one before");
    }
}

/// CH-12, CH-15: with `ideal`, `delay_ns = 2 900` (so `W = B = 2 900`, not a whole transmit period, and no pass-through) a 3-sample marker sits at the end of each block that a window of the next block
/// still reads, followed by a tune and a gain change. A twin whose receiver Z is never stepped keeps everything: Y hears the same bit for bit, and X holds the marker after the round that publishes the
/// block before the one that reads it, and not after the one that reads it.
#[test]
fn ch_12_s2_a_marker_the_next_window_reads_is_kept() {
    let run = |pin: bool| {
        let (world, mut radio, _z) = loopback_rig_in(env(pin, 2_900, json!({})), pin);
        step(&world, &mut [&mut radio], 0);
        // Markers at labels 3 993..3 995 and 9 993..9 995 (the ends of blocks 1 and 4), the second after a tune and gain change.
        radio.push(burst(&radio, &world, world.waveform(&[(HALF, 0.0); 3]), 3_993, false));
        step(&world, &mut [&mut radio], 0);
        let (mut kept, mut changes) = (Vec::new(), Vec::new());
        for block in 1..=6_i64 {
            if block == 4 {
                radio.push(Action::UpdateParameter { target: tgt("mock"), key: key("radio.tx.c0.gain_db"), value: Value::num(-6.0).unwrap(), class: UpdateClass::Cold, at: None });
                radio.push(Action::UpdateParameter {
                    target: tgt("mock"),
                    key: key("radio.tx.c0.frequency_hz"),
                    value: Value::num(1_000_000_000.0 + 20_000.0).unwrap(),
                    class: UpdateClass::Cold,
                    at: None,
                });
                radio.push(burst(&radio, &world, world.waveform(&[(HALF, 0.0); 3]), 9_993, false));
            }
            step(&world, &mut [&mut radio], block * 2_000_000 - 999);
            let held = radio.mock.retained();
            kept.push(held.segments);
            changes.push(held.tx_changes);
        }
        let capture = capture_of(&radio);
        if !pin {
            // The reader's floor is its round's tick, 11 999 001; X keeps what it can still read: that less the coupling's delay (2 900) and the window's reach `W_p` = 2 900 (CH-12, CH-15).
            let floor = match world.medium.horizon(&Ident::parse("radio").unwrap(), 0) {
                ezsdr_sim::channel::Floor::From(at) => at.num.div_euclid(at.den),
                other => panic!("a floor was expected, not {other:?}"),
            };
            assert_eq!(floor, 11_999_001 - 2_900 - 2_900, "the horizon reaches W_p further back than the delay");
        }
        (capture, kept, changes)
    };
    let (unpinned, kept, changes) = run(false);
    let (pinned, pinned_kept, pinned_changes) = run(true);
    assert_eq!(unpinned, pinned, "Y hears the same with or without the pin");
    // Round `i` publishes block `i`: block 1 ends at the first marker and block 2 reads it; block 4 ends at the second, block 5 reads it.
    assert_eq!((kept[1], kept[4]), (1, 1), "a marker is held after the block that ends at it, which the next block's window reads: {kept:?}");
    assert_eq!((kept[2], kept[5]), (0, 0), "and gone after the block that read it: {kept:?}");
    assert!(pinned_kept.iter().all(|k| *k >= 1), "the twin kept it: {pinned_kept:?}");
    // The tune and gain change folds once the windows have passed it; the twin folds nothing.
    assert_eq!(changes[5], 0, "the timelines are folded once the windows have passed: {changes:?}");
    assert_eq!(pinned_changes[5], 4, "the twin holds every change: {pinned_changes:?}");
    let heard: Vec<usize> = unpinned[0].iter().filter(|(_, re, im)| *re != 0 || *im != 0).map(|(k, _, _)| *k as usize).collect();
    assert!(heard.iter().any(|k| (3_990..4_010).contains(k)) && heard.iter().any(|k| (9_990..10_010).contains(k)), "both markers are heard: {heard:?}");
    assert!(heard.iter().any(|k| *k >= 4_000 && *k < 4_010), "the next block's window reads the marker the block before ended");
    // Cold ring: a second reader `y` starts at block 2's first sample, which is the block that reads the first marker; its path's ring is built empty by its first read, so it reads the marker from the
    // live plan. X keeps the marker for it (y has promised nothing before it starts), and y hears what X's own receiver hears at the same ticks.
    let environment = json!({ "sim.seed": 5, "sim.channel": { "couplings": [
        { "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0, "delay_ns": 2_900 },
        { "tx": "radio", "tx_channel": 0, "rx": "y", "rx_channel": 0, "gain_db": 0.0, "delay_ns": 2_900 }
    ] } });
    let world = World::new(environment);
    let mut radio = prepare(&world, Options::default()).unwrap();
    let mut y = prepare(&world, Options { fragment: "y", id: "dev_y", ..Options::default() }).unwrap();
    radio.mock.arm().unwrap();
    y.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    y.mock.start(Some(TimePoint::new(ROOT, 4_000_000))).unwrap();
    step(&world, &mut [&mut radio, &mut y], 0);
    radio.push(burst(&radio, &world, world.waveform(&[(HALF, 0.0); 3]), 3_993, false));
    step(&world, &mut [&mut radio, &mut y], 0);
    for block in 1..=4_i64 {
        step(&world, &mut [&mut y, &mut radio], block * 2_000_000 - 999);
    }
    let (own, late) = (radio.received(0), y.received(0));
    assert!(late.len() >= 2_000, "y published a block");
    assert!(late.iter().take(20).any(|(_, re, im)| *re != 0.0 || *im != 0.0), "y's first samples hear the marker");
    for (k, re, im) in &late {
        let (_, own_re, own_im) = own[*k as usize + 4_000];
        assert_eq!((re.to_bits(), im.to_bits()), (own_re.to_bits(), own_im.to_bits()), "y's sample {k} is X's own at sample {}", *k + 4_000);
    }
}

/// CH-12, CH-15, CH-9 (m1): a receiver with an RF front end (`hears` at 0 and 4) restarts its receive stream (a new SampleClock origin) on a path with a window: the samples are bit-equal to a pin twin's,
/// the row is the same on the new origin, and the debug floor assertion of `hear` holds through the restart.
#[test]
fn s2_x6_a_front_end_receiver_restarts_on_a_path_with_a_window() {
    let run = |pin: bool| {
        let mut environment = super::front_end::self_loop("x6fe", json!({ "window": 4, "hears": [0, 4] }));
        environment["sim.channel"]["couplings"][0]["delay_ns"] = json!(16_500);
        if pin {
            environment["sim.channel"]["couplings"].as_array_mut().unwrap().push(json!({ "tx": "radio", "tx_channel": 0, "rx": "z", "rx_channel": 0, "gain_db": 0.0, "delay_ns": 16_500 }));
        }
        let world = World::new(environment);
        let mut radio = prepare(&world, Options { stages: super::front_end::fe_stages(), ..Options::default() }).unwrap();
        let mut z = pin.then(|| prepare(&world, Options { fragment: "z", id: "dev_z", stages: super::front_end::fe_stages(), ..Options::default() }).unwrap());
        radio.mock.arm().unwrap();
        radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        if let Some(z) = z.as_mut() {
            z.mock.arm().unwrap();
            z.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
        }
        step(&world, &mut [&mut radio], 0);
        radio.push(burst(&radio, &world, world.waveform(&ramp(1_000)), 100, true));
        step(&world, &mut [&mut radio], 0);
        step(&world, &mut [&mut radio], 2_000_001);
        let before = rows(&radio);
        radio.push(Action::Stop { target: Some(tgt("mock/rx/s0")) });
        step(&world, &mut [&mut radio], 2_500_000);
        radio.push(Action::Command {
            target: tgt("mock/rx/s0"),
            ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
            verb: Ident::parse("start_rx").unwrap(),
            params: BTreeMap::new(),
            at: None,
        });
        step(&world, &mut [&mut radio], 3_300_000);
        for block in 2..=6 {
            step(&world, &mut [&mut radio], block * 2_000_000 + 1_300_000);
        }
        let origins: Vec<i64> = world.clocks.sample_clock_records().iter().filter(|record| record.stream() == Some(&rid("mock/rx/s0"))).map(|record| record.origin.ticks_in(ROOT).unwrap()).collect();
        assert!(origins.len() >= 2 && origins.windows(2).all(|pair| pair[0] != pair[1]), "the restart opened a clock with a new origin: {origins:?}");
        (capture_of(&radio), rows(&radio), before)
    };
    let (unpinned, rows_after, rows_before) = run(false);
    let (pinned, _, _) = run(true);
    assert_eq!(unpinned, pinned, "the restarted receiver hears what the twin that keeps everything gives");
    assert!(unpinned[0].iter().rev().take(2_000).any(|(_, re, im)| *re != 0 || *im != 0), "the new clock's samples are not silent");
    assert_eq!(rows_before, vec![row(0, "radio", 0, 0, "16000/1", "full")]);
    assert_eq!(rows_after, rows_before);
}

/// An external transmitter of the largest value on a 1 MS/s grid; it counts the points it is asked for.
struct Max(Arc<AtomicU64>);

impl ezsdr_sim::channel::Transmitter for Max {
    fn radiated(&self, _channel: u16, _at: ezsdr_sim::channel::RootInstant, _back: u32) -> Option<ezsdr_sim::channel::Radiated> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Some(ezsdr_sim::channel::Radiated { re: f64::MAX, im: 0.0, frequency_hz: 1.0e9 })
    }

    fn grid(&self, _channel: u16) -> Option<ezsdr_sim::channel::TxGrid> {
        Some(ezsdr_sim::channel::TxGrid { origin: ezsdr_sim::channel::RootInstant { num: 0, den: 1 }, period: Rational::new(1_000, 1).unwrap(), delay_samples: 0 })
    }
}

/// MR-27, MR-45, CH-15: a band-limited sum that is not finite, on a path from an external transmitter (no front end), fails the Mock's receive once and marks the failure like a stage's: a Stop after it
/// does not evaluate the block again, ends the stream's segment and releases the floor (`Never`), and the `windows` rows written at the first evaluation stay. The receiver reads 2 MS/s from a 1 MS/s
/// `f64::MAX` transmitter, so every odd receive sample is half a transmit period away and its weighted partial sum overflows.
#[test]
fn s2_x8_a_non_finite_band_limited_sum_marks_the_failure_and_the_stop_does_not_evaluate_again() {
    let world = World::new(json!({ "sim.seed": 5, "sim.channel": { "couplings": [{ "tx": "ext", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0, "delay_ns": 2_000 }] } }));
    let constraints = [("radio.rx.s0.sample_rate_hz", eq(Scalar::try_from(2_000_000.0).unwrap())), ("radio.rx.c0.frequency_hz", eq(Scalar::try_from(1_000_000_000.0).unwrap()))];
    let mut radio = prepare(&world, Options { constraints: &constraints, ..Options::default() }).unwrap();
    let asked = Arc::new(AtomicU64::new(0));
    let spec = ezsdr_sim::channel::read(&world.environment).unwrap().unwrap();
    world
        .medium
        .join(&RunId::from_string("mock-channel".to_owned()), &Ident::parse("ext").unwrap(), &spec, 5, 1_000_000_000, Arc::new(Max(asked.clone())), ezsdr_sim::channel::Receive::ZeroOrderHold)
        .unwrap();
    radio.mock.arm().unwrap();
    radio.mock.start(Some(TimePoint::new(ROOT, 0))).unwrap();
    step(&world, &mut [&mut radio], 0);
    let error = try_step(&world, &mut radio, 2_000_000).unwrap_err();
    assert_eq!(error.message, "MR-45: sim.channel.couplings[0] (ext -> radio) gave a band-limited sum that is not finite at 2500/1 (CH-15)");
    // the rows were written by the evaluation that failed (MR-27)
    assert_eq!(rows(&radio), vec![row(0, "ext", 0, 0, "2000/1", "shrunk")]);
    let after_failure = asked.load(Ordering::Relaxed);
    assert!(after_failure > 0);
    let ext = Ident::parse("ext").unwrap();
    assert!(matches!(world.medium.horizon(&ext, 0), ezsdr_sim::channel::Floor::From(_)), "before the Stop the reader still promises only a floor");
    radio.mock.stop(ezsdr_kernel::module_api::StopMode::Orderly).expect("the Stop after the failure is clean");
    assert_eq!(asked.load(Ordering::Relaxed), after_failure, "the Stop does not evaluate the failed block again");
    assert_eq!(world.medium.horizon(&ext, 0), ezsdr_sim::channel::Floor::Never, "the stopped receiver released its floor, so `ext`'s horizon is Never");
    assert_eq!(radio.section("stats")["rx_stops_applied"], 1, "the Stop ended the receive segment");
    assert!(radio.received(0).is_empty(), "nothing of the failed block was published");
}
