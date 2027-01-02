//! The bench steps of `plan/phase7/bench.md` (UR-34), on a USRP X310 or X300 whose slot A
//! holds the bench board, cabled in loopback (the `x3xx` profile; the layout is slot A's
//! board and any of its kind after it, `layout_of`).
//! Compiled only with the feature `uhd`, every test ignored, the device from
//! `EZSDR_UHD_ARGS` (GZ-8). Run each as `bench.md` says;
//! each prints what `bench-results.md` records.
#![cfg(feature = "uhd")]

mod common;

use std::io::Write;
use std::sync::Arc;
use std::time::{Duration as Wall, Instant};

use ezsdr_kernel::module_api::Authority;
use ezsdr_kernel::time::{ClockRegistry, TimePoint};
use ezsdr_radio_uhd::{Device, DeviceAuthority, Dir, Settings, UhdRadio};
use serde_json::Value as Json;

use common::n47s5::*;
use common::probe_device::wait_for_rx_start_and_sample;
use common::raw::*;
use common::tone::{PER_1MSPS, Verdict, classify_tone, continuation_in_loopback, dated_reading, median_freq, monitor_floor, monitor_reading, quiet_check, tone_verdict, window_power, window_power_at};
use common::*;

fn args() -> String {
    std::env::var("EZSDR_UHD_ARGS").expect("EZSDR_UHD_ARGS names the device, e.g. addr=192.168.40.2")
}

fn usrp() -> Arc<dyn Device> {
    usrp_at(&args())
}

fn usrp_at(args: &str) -> Arc<dyn Device> {
    // Inside a record run the handle is guarded: after the record's latch holds, no device is opened and no call reaches one.
    measurement::guard_open(|| ezsdr_radio_uhd::open(args).expect("the USRP opens"))
}

/// The second device of D1 and D2 (O5): read here only, and handed to the helpers as an argument string.
fn args1() -> String {
    std::env::var("EZSDR_UHD_ARGS1").expect("EZSDR_UHD_ARGS1 names the second device, e.g. addr=192.168.40.3")
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b1_probe() {
    let device = usrp();
    println!("B1 describe: {}", serde_json::to_string_pretty(&device.describe()).unwrap());
    assert_eq!(device.master_clock_rate(), 200_000_000, "B0.3: add master_clock_rate=200e6");
    // The layout's channels and front ends, as UR-5 checks them.
    let board = board_of(&*device);
    println!("B1 board: {}", board.name());
    let (rx, tx) = layout_of(&*device);
    for (dir, elements) in [(Dir::Rx, &rx), (Dir::Tx, &tx)] {
        let have = device.channels(dir).unwrap();
        let need = elements.as_array().map_or(0, Vec::len);
        let names: Vec<_> = (0..have).map(|chan| device.front_end(dir, chan)).collect();
        println!("B1 {dir:?}: {have} channels, front ends {names:?}");
        assert!(have >= need, "the layout needs {need} {dir:?} channels, the device has {have}");
        // UR-5's comparison on real hardware: the channels the layout names must be the
        // board the layout is of, not merely whatever `layout_of` read off the device.
        for name in names.iter().take(need) {
            assert!(name.as_ref().unwrap().starts_with(board.uhd_name()), "{name:?} is not a {} front end", board.uhd_name());
        }
    }
    println!("B1 ref_locked: {:?}", device.ref_locked());
    let mut last = device.time_now().unwrap();
    for _ in 0..3 {
        std::thread::sleep(Wall::from_millis(100));
        let now = device.time_now().unwrap();
        let advanced = now - last;
        println!("B1 time advanced {advanced} ticks in 100 ms");
        assert!((advanced - 20_000_000).abs() <= 200_000, "{advanced}");
        last = now;
    }
    // What a Session would inherit if nothing configured the transmitter (UR-25).
    for chan in 0..device.channels(Dir::Tx).unwrap() {
        println!("B1 tx {chan}: {:?}", device.apply(Dir::Tx, chan, &Settings::default()));
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b2_authority() {
    let device = usrp();
    let authority = DeviceAuthority::new(ezsdr_radio_uhd::Bundle::one(device.clone()), Arc::new(ClockRegistry::new()), &[ezsdr_radio_uhd::OneDevice::internal(&args())]).unwrap();
    let (time, root) = (authority.time(), authority.root());
    let mut late = Vec::new();
    for _ in 0..100 {
        let at = TimePoint::new(root, time.now(root).unwrap().ticks_in(root).unwrap() + 2_000_000);
        time.schedule(at, Box::new(|_| {})).unwrap();
        let begun = Instant::now();
        authority.next_wakeup().unwrap();
        late.push(begun.elapsed().as_micros() as i64 - 10_000);
    }
    late.sort();
    println!("B2 lateness µs: median {} max {}", late[50], late[99]);
    assert!(late[50] < 1_000 && late[99] < 25_000);
    let relations = authority.relations();
    println!("B2 relations: {}", serde_json::to_string_pretty(&relations).unwrap());
    assert_eq!(relations.len(), 2);
    let begun = Instant::now();
    let (ours, theirs) = (time.now(root).unwrap().ticks_in(root).unwrap(), device.time_now().unwrap());
    std::thread::sleep(Wall::from_secs(10));
    let drift = (time.now(root).unwrap().ticks_in(root).unwrap() - ours) - (device.time_now().unwrap() - theirs);
    println!("B2 anchor drift over {:?}: {drift} ticks", begun.elapsed());
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b3_receive_at_t0() {
    let manifest = rehearse_receive_at_t0(usrp());
    println!("B3 applied: {}", section(&manifest, "applied"));
    println!("B3 timing: {}", section(&manifest, "timing"));
    // UR-31: a Run on the real device records the device's fidelity, real on every aspect
    // (the exit review's UR-31 row, 2026-10-01).
    use ezsdr_kernel::module_api::{CoercionFidelity, EnvelopeFidelity, RfFidelity, TransportFidelity};
    let fidelity = &manifest.run.fidelity;
    println!("B3 fidelity: {fidelity:?}");
    assert_eq!(fidelity.timing, EnvelopeFidelity::Real);
    assert_eq!(fidelity.continuity, EnvelopeFidelity::Real);
    assert_eq!(fidelity.coercion, CoercionFidelity::Real);
    assert_eq!(fidelity.rf, RfFidelity::Real);
    assert_eq!(fidelity.transport, TransportFidelity::Real);
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b4_capture_at_a_sample_index() {
    let _ = rehearse_capture_at_a_sample_index(usrp());
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b5_overflow() {
    for stall in [300, 1_000, 2_000] {
        let result = std::panic::catch_unwind(|| rehearse_overflow(usrp(), Wall::from_millis(500), Wall::from_millis(stall)));
        match result {
            Ok(manifest) => {
                println!("B5 overflowed with a {stall} ms stall: {}", section(&manifest, "stats"));
                // The restart is at the latest G + w after the reader resumes (RM-17): G is the profile's `overflow_restart_gap_ns` (x3xx::timing()), w the stream's receive wait; at 10 Msps a sample is 100 ns.
                let map = &capture_of(&manifest, "rec").continuity[0];
                let drops: Vec<_> = map.gaps.iter().filter(|g| g.cause == ezsdr_kernel::stream::GapCause::LinkDrop {}).collect();
                println!(
                    "B5 {} gaps: {} link drops of {} samples in all, from sample {:?} to {:?}",
                    map.gaps.len(),
                    drops.len(),
                    drops.iter().map(|g| g.len).sum::<u64>(),
                    drops.first().map(|g| g.start.ticks_in(map.domain).unwrap()),
                    drops.last().map(|g| g.start.ticks_in(map.domain).unwrap() + g.len as i64)
                );
                for gap in map.gaps.iter().filter(|g| g.cause != ezsdr_kernel::stream::GapCause::LinkDrop {}) {
                    println!(
                        "B5 gap {:?} at receive sample {} for {} samples ({} ms at 10 Msps), lost {:?}",
                        gap.cause,
                        gap.start.ticks_in(map.domain).unwrap(),
                        gap.len,
                        gap.len as f64 / 1e4,
                        gap.lost
                    );
                }
                println!("B5 capture {} … {}, {} valid segment(s)", map.first.ticks_in(map.domain).unwrap(), map.end.ticks_in(map.domain).unwrap(), map.valid[0].len());
                println!("B5 timing {}", section(&manifest, "timing"));
                println!("B5 sample clocks: {:?}", manifest.clocks.sample_clocks);
                for event in events_of(&manifest, "radio.RX_OVERFLOW") {
                    println!("B5 RX_OVERFLOW: {:?}", ezsdr_radio::payloads::RxOverflowPayload::from_payload(&event.payload));
                }
                return;
            }
            Err(_) => println!("B5 no overflow with a {stall} ms stall; the socket buffer absorbed it"),
        }
    }
    panic!("B5: no stall overflowed; record net.core.rmem_max");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b6_txrx_and_repeat() {
    let (heard, looped) = rehearse_txrx_and_repeat(usrp(), false);
    println!("B6 bursts: {} / {}", section(&heard, "bursts"), section(&looped, "bursts"));
    verdict("B6 (#78): no TIME_ERROR and no TX_UNDERFLOW in the burst's Run or the repeat's", iii::faults_verdict(&[("burst", iii::run_faults(&heard), 0), ("repeat", iii::run_faults(&looped), 0)]));
    println!("B6 BurstAcks of the finite burst: {}", common::n74smoke::acks(&heard, 10_000, 1_000, 1e6));
}

/// #74 S3c, D8 (receive only; nothing is transmitted): the UHD Module's sc16 receive path on both boards (`EZSDR_UHD_ARGS` and `EZSDR_UHD_ARGS1`, both required) at 1 and 200 MS/s, 1 000 000 samples:
/// every component on the sc16 grid, none beyond D(-32768), not all zero, the capture at its requested index; no gap at 1 MS/s, only link drops at 200 MS/s (`sc16::drops_at`: D8, owner 2026-12-07).
/// One `N74 RECV` line per cell, then its VERDICT.
#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n74_s3_sc16_receive_grid() {
    // D8 needs both X300s: a missing board is refused before any open, not skipped.
    let names = ["EZSDR_UHD_ARGS", "EZSDR_UHD_ARGS1"];
    let boards: Vec<String> = names.map(|name| std::env::var(name).unwrap_or_else(|_| panic!("{name} names a board: the D8 receive smoke runs on both X300s"))).into();
    // Two different motherboards, checked before any cell: the same board named twice would pass four cells on one X300.
    let serials: Vec<String> = boards.iter().map(|board| usrp_at(board).serial().expect("the motherboard's serial")).collect();
    common::sc16::require_distinct_boards((names[0], &serials[0]), (names[1], &serials[1])).unwrap_or_else(|why| panic!("{why}"));
    for (board, serial) in boards.iter().zip(&serials) {
        for rate in [1e6, 200e6] {
            let (report, (gaps, dropped, first)) = common::sc16::rehearse_sc16_receive(usrp_at(board), rate, 1_000_000, common::sc16::drops_at(rate));
            println!(
                "N74 RECV board={board} serial={serial} rate={rate} n={} off_grid={} first_off={:?} max_abs={} nonzero={} gaps={gaps} dropped_samples={dropped} first={first}",
                report.n, report.off_grid, report.first_off, report.max_abs, report.nonzero
            );
            let claim = if gaps == 0 && first == 0 { "complete, at the requested index" } else { "link drops only, the samples that arrived" };
            verdict(&format!("N74 S3 receive on {board} (serial {serial}) at {} MS/s: sc16 values, {claim}", rate / 1e6), common::sc16::receive_verdict(&report));
        }
    }
}

/// #74 S2 (receive only; nothing is transmitted, so no attenuator question; one board, `EZSDR_UHD_ARGS`): one Run captures both views of the one receive stream, `rx0` (cf32) and `rx0_sc16` (sc16), at 1 and
/// 200 MS/s, 1 000 000 samples: every cf32 component is the bits of `code * SCALE` of the sc16 code at the same receive index, the captures are `8 n` and `4 n` bytes, their continuity maps are equal, some
/// code is nonzero, and each capture starts at its requested index with no overflow; no gap at 1 MS/s, only link drops at 200 MS/s, each view's own, compared where both views hold the sample (D8, owner
/// 2026-12-07). One `N74 S2 VIEWS` line per cell, then its VERDICT.
#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n74_s2_both_views() {
    for rate in [1e6, 200e6] {
        let report = common::sc16::rehearse_two_views(usrp(), rate, 1_000_000, common::sc16::drops_at(rate));
        println!(
            "N74 S2 VIEWS rate={rate} n={} compared={} mismatches={} first_mismatch={:?} size_ratio_ok={} continuity_equal={} nonzero={}",
            report.n, report.compared, report.mismatches, report.first_mismatch, report.size_ratio_ok, report.continuity_equal, report.nonzero
        );
        // At 200 MS/s the two outputs' captures do not overlap (bench 2026-12-07: the second starts after the first ends), so that cell is recorded, not judged (owner, 2026-12-07);
        // the views' equality is the 1 MS/s cell's and the 200 MS/s grid is `hw_n74_s3_sc16_receive_grid`'s.
        if rate > 1e6 {
            println!("N74 S2 at {} MS/s: recorded, not judged (the N74 S2 SPAN lines give each capture's span)", rate / 1e6);
            continue;
        }
        verdict(&format!("N74 S2 two views at {} MS/s: the sc16 view is the codes and the cf32 view their dequantization, one stream", rate / 1e6), common::sc16::two_view_verdict(&report));
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b7_session_loopback() {
    let manifest = rehearse_session_loopback(usrp(), false);
    println!("B7 time errors: {:?}", events_of(&manifest, "radio.TIME_ERROR"));
    verdict("B7 (#78): no TIME_ERROR and no TX_UNDERFLOW in the Session loopback", iii::faults_verdict(&[("loopback", iii::run_faults(&manifest), 0)]));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b8_leads() {
    // A measurement, not a pass/fail step: bursts at leads from their receipt, with the
    // device's late reports counted (the device lead, the delivery allowance).
    for lead_us in [10_000, 5_000, 3_000, 2_000, 1_500, 1_000, 500] {
        for line in b8_lead_trial(usrp(), lead_us) {
            println!("{line}");
        }
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b9_unplug() {
    // Manual: unplug the 10 GbE cable within the next 300 s, during a receive Run. The Run
    // is advanced a second at a time until it is no longer running; the host's UTC at that
    // point is printed, to set against the instant the host's NIC lost its carrier.
    let dir = TempDir::new();
    let device = usrp();
    let mut run = spec_run(&receive_spec(1, 1e6, bench_hz(&*device), None), &bench_profile(&*device, &dir, serde_json::json!({}), serde_json::json!({}), false), device, Default::default())
        .expecting(Expect::Policy("ezsdr.DEVICE_LOST"));
    println!("B9: unplug the cable now (receive Run; up to 300 s); started at UTC {:.3}", utc_now());
    let ended = until_not_running(&mut run, 300);
    let manifest = run.finish();
    println!("B9 receive: {ended}; termination {:?}", manifest.termination.reason);
    println!("B9 receive DEVICE_LOST: {:?}", events_of(&manifest, ezsdr_kernel::event::EventKind::DEVICE_LOST));
    println!("B9 receive DEVICE_LOST at UTC {}", lost_utc(&manifest));
    println!("B9 receive rejected: {}", section(&manifest, "rejected"));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b9_unplug_transmit_only() {
    // Manual: unplug the 10 GbE cable within the next 300 s, during a transmit-only Session
    // with nothing sent (bench.md B9's second case): only uhd-clock's and the idle time
    // reads touch the device (UR-29's 500 ms read).
    let dir = TempDir::new();
    let mut run = tx_only_session(usrp(), &dir).expecting(Expect::Policy("ezsdr.DEVICE_LOST"));
    println!("B9: unplug the cable now (transmit-only Session; up to 300 s); started at UTC {:.3}", utc_now());
    let ended = until_not_running(&mut run, 300);
    let manifest = run.finish();
    println!("B9 transmit only: {ended}; termination {:?}", manifest.termination.reason);
    println!("B9 transmit only DEVICE_LOST: {:?}", events_of(&manifest, ezsdr_kernel::event::EventKind::DEVICE_LOST));
    println!("B9 transmit only DEVICE_LOST at UTC {}", lost_utc(&manifest));
    println!("B9 transmit only rejected: {}", section(&manifest, "rejected"));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b9_unplug_and_reopen() {
    // Manual (Review S, NB-S2, TG-S2): unplug the cable during a receive Run; after its
    // DEVICE_LOST plug it back in. The test opens the device again in the same process —
    // `UhdDevice::open` first frees the kept device once it answers — runs B3's receive on
    // it, and then the process exits, which should not abort.
    let dir = TempDir::new();
    let device = usrp();
    let mut run = spec_run(&receive_spec(1, 1e6, bench_hz(&*device), None), &bench_profile(&*device, &dir, serde_json::json!({}), serde_json::json!({}), false), device, Default::default())
        .expecting(Expect::Policy("ezsdr.DEVICE_LOST"));
    println!("B9: unplug the cable now (receive Run; up to 300 s); started at UTC {:.3}", utc_now());
    let ended = until_not_running(&mut run, 300);
    let manifest = run.finish();
    println!("B9 reopen: {ended}; termination {:?}; DEVICE_LOST at UTC {}", manifest.termination.reason, lost_utc(&manifest));
    println!("B9 reopen: devices kept after the loss: {}", ezsdr_radio_uhd::uhd_kept_count());
    println!("B9: plug the cable back in now (waiting up to 300 s for the device); at UTC {:.3}", utc_now());
    let deadline = Instant::now() + Wall::from_secs(300);
    let device = loop {
        match ezsdr_radio_uhd::open(&args()) {
            Ok(device) if device.time_now().is_ok() => break device,
            _ if Instant::now() < deadline => std::thread::sleep(Wall::from_secs(2)),
            Ok(_) | Err(_) => panic!("the device did not come back within 300 s"),
        }
    };
    println!("B9 reopen: opened again at UTC {:.3}; devices kept now: {} (Review T, TG-T2: 1 before, 0 once the open's reclaim freed it)", utc_now(), ezsdr_radio_uhd::uhd_kept_count());
    let manifest = rehearse_receive_at_t0(device);
    println!("B9 reopen: B3 on the reopened device: termination {:?}", manifest.termination.reason);
    println!("B9 reopen: the process exits next, at UTC {:.3}", utc_now());
}

/// The UTC of the Manifest's first `DEVICE_LOST`, from the Run's root-to-UTC relation
/// (TM-18; the root's 200 MHz ticks, 5 ns each).
fn lost_utc(manifest: &ezsdr_kernel::manifest::Manifest) -> String {
    let Some(event) = events_of(manifest, ezsdr_kernel::event::EventKind::DEVICE_LOST).into_iter().next() else { return "-".to_owned() };
    let utc = ezsdr_kernel::id::ClockDomainId::UTC;
    match manifest.clocks.relations.iter().find(|r| r.source() == event.time.domain() && r.target() == utc) {
        Some(r) => format!(
            "{:.3}",
            (r.offset().ticks_in(r.offset().domain()).unwrap() + (event.time.ticks_in(event.time.domain()).unwrap() - r.measured_at().ticks_in(r.measured_at().domain()).unwrap()) * 5) as f64 / 1e9
        ),
        None => "- (no relation to UTC)".to_owned(),
    }
}

/// The host's UTC in seconds.
fn utc_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64()
}

/// Advances `run` a second at a time until it is no longer running or `limit_s` pass;
/// says which, with the host's UTC then.
fn until_not_running(run: &mut Run, limit_s: u64) -> String {
    let deadline = Instant::now() + Wall::from_secs(limit_s);
    while Instant::now() < deadline {
        let step = run.advance_to(after(run, ms(1_000)));
        if step.is_err() || !matches!(run.state(), ezsdr_kernel::run::RunState::Running {}) {
            return format!("not running at UTC {:.3} ({step:?}, {:?})", utc_now(), run.state());
        }
    }
    format!("still running after {limit_s} s, at UTC {:.3}", utc_now())
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b9_usrp2_probe() {
    let device = usrp();
    println!("B9 USRP2 describe: {}", serde_json::to_string_pretty(&device.describe()).unwrap());
    // A USRP2 is not an X3xx at all: its front ends name no board of this stage, so the
    // binding carries a UBX layout and UR-5 must refuse it for the master clock.
    let binding = serde_json::from_value(serde_json::json!({
        "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
        "profile": x3xx(),
        "selector": { "args": [args()], "rx": ["0:A:ubx:0"], "tx": ["0:A:ubx:0"] }
    }))
    .unwrap();
    let name = ezsdr_radio::x3xx::PROFILE;
    let refused = UhdRadio::from_binding(&binding, ezsdr_radio_uhd::Bundle::one(device)).err().expect("UR-5 refuses a USRP2");
    println!("B9 UR-5: {}", refused.message);
    assert!(refused.message.starts_with(&format!("UR-5: profile {name} needs a 200 MHz master clock")));
}

// ---------------------------------------------------------------- B8 below the Module
//
// bench.md B8's rows that the Module's own rules keep a Session from probing (UR-21
// refuses a burst closer than its 2 ms device lead; the restart lead and the in-flight
// window are constants): measured on the `Device` itself, as the
// Module would drive it. RF as bench.md says: the transmitter only inside
// `SAFE_TX_HZ` (centre frequency), at most 200 Msps (`SAFE_TX_MAX_RATE`; the cabled loopback is the safety, bench.md), 0 dB, amplitude ≤ 0.4,
// into the 30 dB loopback.

/// The device with its time set to zero on the internal reference.
fn raw() -> Arc<dyn Device> {
    let device = usrp();
    set_sources_with_pll_retries(&*device, "internal", "internal").unwrap();
    device.set_time_now(0).unwrap();
    std::thread::sleep(Wall::from_millis(100));
    device
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b8_raw_device_lead() {
    // The device lead: the least lead from `time_now()` at which a timed burst is played
    // and not reported late (below UR-21's 2 ms, which the Module never probes).
    let device = raw();
    raw_tx(&*device, 1e6, 1e9);
    while device.tx_async(0, Wall::from_millis(10)).unwrap().is_some() {}
    let wave = iq(&pn(100));
    let mut observations = Vec::new();
    for lead_us in [3_000i64, 2_000, 1_500, 1_000, 700, 500, 300, 200, 100, 50, 0] {
        let mut outcomes = Vec::new();
        let mut send_us = Vec::new();
        for _ in 0..8 {
            let now = device.time_now().unwrap();
            let at = now + lead_us * 200;
            let begun = Instant::now();
            device.tx_send(0, &[&wave], Some(at), true, true, Wall::from_millis(100)).unwrap();
            send_us.push(begun.elapsed().as_micros());
            let mut codes = Vec::new();
            let waited = Instant::now();
            while waited.elapsed() < Wall::from_millis(100) {
                match device.tx_async(0, Wall::from_millis(20)).unwrap() {
                    Some(report) => {
                        codes.push(format!("{:?}", report.code));
                        if matches!(report.code, ezsdr_radio_uhd::TxCode::BurstAck) {
                            break;
                        }
                    }
                    None if !codes.is_empty() => break,
                    None => {}
                }
            }
            outcomes.push(codes.join("+"));
            std::thread::sleep(Wall::from_millis(20));
        }
        let late = outcomes.iter().filter(|o| o.contains("TimeError")).count();
        println!("B8 device lead {lead_us} µs: {late}/8 late; send took {send_us:?} µs; outcomes {outcomes:?}");
        observations.push(serde_json::json!({ "lead_us": lead_us, "late": late, "send_us": send_us, "outcomes": outcomes }));
    }
    measurement::push_raw_observation("hw_b8_raw_device_lead", 88, serde_json::json!({ "leads": observations }));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b8_raw_restart_lead() {
    // The restart lead (UR-25; the profile's 10 ms is measured at 1 and 10 MS/s): this raw probe books 50 ms ahead. A stop, optionally a rate change (`cold`),
    // then a timed start `lead` ahead; is the start honoured at its tick, or late?
    let device = raw();
    raw_rx(&*device, 1e6, 1e9);
    let start = (device.time_now().unwrap() / 200 + 50_000) * 200;
    device.rx_start(0, start).unwrap();
    let _ = read(&*device, Wall::from_secs(2), None, |r| r.end(200).is_some_and(|e| e >= start + 100 * TICKS_PER_MS));
    let mut rate = 1e6;
    let mut observations = Vec::new();
    // `reopen` also makes a new receive streamer, as uhd-rx's `cold` switch does (UR-25).
    for (cold, reopen) in [(false, false), (true, false), (true, true)] {
        for lead_ms in [100i64, 50, 25, 10, 5, 2, 1] {
            let stopped = device.time_now().unwrap();
            device.rx_stop(0).unwrap();
            let mut apply_ms = 0.0;
            if cold {
                rate = if rate == 1e6 { 2e6 } else { 1e6 };
                let begun = Instant::now();
                device.apply(Dir::Rx, 0, &Settings { rate: Some(rate), ..Settings::default() }).unwrap();
                apply_ms = begun.elapsed().as_secs_f64() * 1e3;
            }
            if reopen {
                let _ = drain(&*device);
                let begun = Instant::now();
                device.rx_open(0, &[0]).unwrap();
                println!("B8 restart: rx_open took {:.3} ms", begun.elapsed().as_secs_f64() * 1e3);
            }
            let per = (200e6 / rate) as i64;
            let now = device.time_now().unwrap();
            let at = (now + lead_ms * TICKS_PER_MS) / per * per;
            device.rx_start(0, at).unwrap();
            // Blocks from before `now` are the old stream's tail (the stop takes ~0.4 ms).
            let got = read(&*device, Wall::from_secs(2), None, |r| r.blocks.iter().any(|(t, _)| *t >= now) || r.other.iter().any(|(_, o)| o.starts_with("LateCommand")));
            let first_new = got.blocks.iter().find(|(t, _)| *t >= now).map(|(t, _)| *t);
            println!(
                "B8 restart {} lead {lead_ms} ms: stop→start issued {:.3} ms (apply {apply_ms:.3} ms); first new block {first_new:?} for {at} ({}); {} old blocks drained; other {:?}",
                match (cold, reopen) {
                    (false, _) => "warm",
                    (true, false) => "cold (rate change)",
                    (true, true) => "cold (rate change, new streamer)",
                },
                (now - stopped) as f64 / TICKS_PER_MS as f64,
                first_new.map_or("none".to_owned(), |t| format!("{:+} ticks", t - at)),
                got.blocks.iter().filter(|(t, _)| *t < now).count(),
                got.other.iter().filter(|(_, o)| o != "Timeout").collect::<Vec<_>>()
            );
            observations.push(serde_json::json!({
                "cold": cold, "reopen": reopen, "lead_ms": lead_ms, "stopped": stopped,
                "now": now, "start_at": at, "first_new": first_new, "apply_ms": apply_ms,
                "blocks": got.blocks, "other": got.other.iter().filter(|(_, o)| o != "Timeout").collect::<Vec<_>>(),
            }));
            let _ = read(&*device, Wall::from_millis(200), None, |_| false);
        }
    }
    device.rx_stop(0).unwrap();
    let _ = drain(&*device);
    measurement::push_raw_observation("hw_b8_raw_restart_lead", 21, serde_json::json!({ "restarts": observations }));
}

/// Runs `body` on a thread of its own under a wall bound: when the bound passes, the process writes an `EZSDR-INFRA:` marker and aborts, because
/// a device call that never returns cannot be interrupted. `body` makes, uses and drops its device, so the bound covers opening, every call,
/// teardown, and the unwind of a failure; a panic in `body` is caught on its thread and rethrown here once `body`'s locals are dropped.
fn bounded(limit: Wall, what: &str, body: impl FnOnce() + Send + 'static) {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)));
    });
    match finished.recv_timeout(limit) {
        Ok(Ok(())) => {}
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(_) => {
            infra(&format!("{what} did not finish within {limit:?}: a device call never returned. Aborting."));
            std::process::abort();
        }
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_67_stop_before_origin() {
    // #67: may uhd-rx stop waiting for a distant origin once `Provider::stop` has begun (spec 22 VH-6 stops untimed only after the origin)?
    // That is safe only if the X310 takes an untimed stop of a streamer with a queued timed start before the origin, and a close does not
    // (UR-16, UR-33: the Module stops before it closes, and a streamer it opens is stopped before its first start). Receive only (no transmit, so
    // no attenuator is needed), 1 GHz, three rates, ten trials of each of four cells a rate, in turn. Each trial prints a TRACE line
    // (`iii::CancelTrial::trace`) and a VERDICT line (`iii::cancel_trial_verdict`); the finding a cell is expected to show is
    // `iii::expected_cancel` (the close FAILs, `close_then_stop_before_origin` is INFERRED to PASS until this runs), and a verdict that
    // contradicts it fails the test. The device's whole life (opening, the 120 trials, teardown, a failure's unwind) is bounded to 20 min: a
    // bound that passes writes `EZSDR-INFRA:` and aborts, and is read as a hang.
    const TRIALS: usize = 10;
    const CELLS: [iii::Cancel; 4] = [iii::Cancel::Control, iii::Cancel::StopBefore, iii::Cancel::CloseBefore, iii::Cancel::CloseThenStop];
    bounded(Wall::from_secs(1200), "hw_67_stop_before_origin", || {
        let device = raw();
        let mut cells: std::collections::BTreeMap<String, [usize; 3]> = Default::default();
        let mut unexpected = 0;
        for rate in [1e6, 10e6, 100e6] {
            raw_rx(&*device, rate, 1e9);
            for trial in 0..TRIALS {
                for cancel in CELLS {
                    let done = iii::cancel_trial(&*device, cancel, rate);
                    let (claim, outcome) = (format!("n67 {} {} MS/s trial {trial}", cancel.name(), rate / 1e6), iii::cancel_trial_verdict(&done));
                    println!("TRACE n67 {}", done.trace());
                    print_verdict(&claim, &outcome);
                    unexpected += usize::from(iii::cancel_unexpected(cancel, &outcome));
                    let counts = cells.entry(format!("{} {} MS/s", cancel.name(), rate / 1e6)).or_default();
                    counts[match outcome {
                        Verdict::Pass(_) => 0,
                        Verdict::Fail(_) => 1,
                        Verdict::Inconclusive(_) => 2,
                    }] += 1;
                }
            }
        }
        for (cell, [pass, fail, inconclusive]) in &cells {
            println!("N67 cell {cell}: {pass} PASS, {fail} FAIL, {inconclusive} INCONCLUSIVE of {TRIALS}");
        }
        assert_eq!(unexpected, 0, "n67: {unexpected} trial(s) contradict iii::expected_cancel; their VERDICT lines say how");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_168_start_behind_a_cancelled_one() {
    // #168 (RM-46), bench row 13: does a receive start sent while a cancelled one's instant is still ahead begin exactly where it should? Receive only (no attenuator is needed), 1 GHz, 1, 10 and 100 MS/s,
    // one and (with a board in slot B) two channels in one streamer, ten trials of each offset of `iii::BEHIND_OFFSETS_MS`: 300 trials, about 8 minutes a board (INFERRED). A trial of part (i) that does not pass fails
    // the test and blocks the release of v4.0; one of part (ii) only keeps KL-75, and is counted in the summary line.
    const TRIALS: usize = 10;
    bounded(Wall::from_secs(1200), "hw_168_start_behind_a_cancelled_one", || {
        let device = raw();
        let two = device.set_subdev_spec(Dir::Rx, "A:0 B:0").is_ok() && device.channels(Dir::Rx).unwrap() >= 2;
        if !two {
            println!("N168: no second receive channel: the two-channel cells are not run");
        }
        let mut failed = std::collections::BTreeMap::from([("(i)", 0), ("(ii)", 0)]);
        for channels in [&[0][..], &[0, 1][..]].into_iter().take(if two { 2 } else { 1 }) {
            for rate in [1e6, 10e6, 100e6] {
                device.close_streams();
                common::raw::raw_rx_on(&*device, channels, rate, 1e9);
                for trial in 0..TRIALS {
                    for (part, offset_ms) in iii::BEHIND_OFFSETS_MS {
                        let outcome = iii::behind_cancelled_verdict(&iii::behind_cancelled_trial(&*device, rate, offset_ms * common::raw::TICKS_PER_MS));
                        print_verdict(&format!("n168 {part} {} channel(s) {} MS/s {offset_ms} ms trial {trial}", channels.len(), rate / 1e6), &outcome);
                        *failed.get_mut(part).unwrap() += usize::from(!matches!(outcome, Verdict::Pass(_)));
                    }
                }
            }
        }
        println!("N168 part (i): {} trial(s) did not pass; part (ii): {} did not pass (0: ask the owner whether to lift KL-75)", failed["(i)"], failed["(ii)"]);
        assert_eq!(failed["(i)"], 0, "n168 part (i): repair before the release (their VERDICT lines say how)");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b8_raw_timed_tune_phase() {
    // The boards can do better than the declared `random` (RM-9, KL-32): after the LOs have been
    // elsewhere, is the loop's phase the same when both return by a timed tune, and random
    // when they return untimed? A 100 kHz tone, its phase a function of the device tick.
    let device = raw_uhd();
    raw_rx(&*device, 1e6, 1e9);
    raw_tx(&*device, 1e6, 1e9);
    let f_bb = 100e3;
    let tone_at = |tick: i64| {
        let phase = 2.0 * std::f64::consts::PI * f_bb * (tick as f64 / 200e6);
        [(0.4 * phase.cos()) as f32, (0.4 * phase.sin()) as f32]
    };
    let mut observations = Vec::new();
    // 1 GHz and a frequency no integer multiple of a reference lands on (fractional-N).
    for (f0, timed) in [(1e9, true), (1e9, false), (1_000_123_400.0, true), (1_000_123_400.0, false)] {
        assert!(SAFE_TX_HZ.contains(&(f0 + f_bb)));
        let mut phases = Vec::new();
        for cycle in 0..6 {
            // Scramble both LOs, then return to 1 GHz.
            for dir in [Dir::Tx, Dir::Rx] {
                device.apply(dir, 0, &Settings { freq: Some(999_700_000.0 + cycle as f64 * 50_000.0), ..Settings::default() }).unwrap();
            }
            let tune = (device.time_now().unwrap() / 200 + 40_000) * 200;
            for dir in [Dir::Tx, Dir::Rx] {
                device.tune_auto(dir, 0, f0, timed.then_some(tune)).unwrap();
            }
            let start = tune + 100 * TICKS_PER_MS;
            device.rx_start(0, start).unwrap();
            let burst: Vec<_> = (0..20_000).map(|i| ezsdr_radio_uhd::iq_from_cf32(tone_at(start + i * 200))).collect();
            let sent = device.tx_send(0, &[&burst], Some(start), true, true, Wall::from_millis(500)).unwrap();
            let got = read(&*device, Wall::from_secs(2), Some(200), |r| r.end(200).is_some_and(|e| e >= start + 25 * TICKS_PER_MS));
            device.rx_stop(0).unwrap();
            let _ = drain(&*device);
            let mut reports = Vec::new();
            while let Some(report) = device.tx_async(0, Wall::from_millis(10)).unwrap() {
                reports.push(format!("{:?}", report.code));
            }
            let rms = (got.samples.iter().map(|(_, s)| f64::from(s[0] * s[0] + s[1] * s[1])).sum::<f64>() / got.samples.len().max(1) as f64).sqrt();
            println!("B8 phase: sent {sent}; received {} samples from {:?}, rms {rms:.5}; tx reports {reports:?}; other {:?}", got.samples.len(), got.blocks.first(), got.other);
            // The middle 10 ms of the burst, against the tone at the same tick.
            let (mut re, mut im, mut n) = (0.0f64, 0.0f64, 0);
            for (tick, s) in got.samples.iter().filter(|(t, _)| *t >= start + 5 * TICKS_PER_MS && *t < start + 15 * TICKS_PER_MS) {
                let r = tone_at(*tick);
                re += f64::from(s[0] * r[0] + s[1] * r[1]);
                im += f64::from(s[1] * r[0] - s[0] * r[1]);
                n += 1;
            }
            let gain = re.hypot(im) / (n.max(1) as f64 * 0.16);
            let phase = im.atan2(re).to_degrees();
            phases.push(phase);
            println!("B8 phase {f0} Hz {} tune, cycle {cycle}: {n} samples, gain {gain:.4}, phase {phase:.1}°", if timed { "timed" } else { "untimed" });
        }
        let spread = phases.iter().map(|p| ((p - phases[0] + 540.0).rem_euclid(360.0) - 180.0).abs()).fold(0.0, f64::max);
        println!("B8 phase {f0} Hz {} tune: phases {phases:.1?}, largest difference from the first {spread:.1}°", if timed { "timed" } else { "untimed" });
        observations.push(serde_json::json!({ "frequency_hz": f0, "timed": timed, "phases_deg": phases, "spread_deg": spread }));
    }
    measurement::push_raw_observation("hw_b8_raw_timed_tune_phase", 24, serde_json::json!({ "cases": observations }));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b8_raw_in_flight_window() {
    // UR-23's in-flight window (10 ms, INFERRED): a continuous burst at 2 Msps paced to keep
    // at most `window` of samples ahead of the device's time; does the device underflow?
    let device = raw();
    raw_tx(&*device, 2e6, 1e9);
    while device.tx_async(0, Wall::from_millis(10)).unwrap().is_some() {}
    let wave = iq(&transmit_samples(1_000));
    let mut observations = Vec::new();
    for window_us in [10_000u64, 5_000, 3_000, 2_000, 1_000, 500, 250] {
        let now = device.time_now().unwrap();
        let host_now = Instant::now();
        let lead = 50 * TICKS_PER_MS;
        let start = now + lead;
        let host_start = host_now + Wall::from_nanos(lead as u64 * 5);
        let buffers = 4_000u64; // 2 s at 2 Msps, 0.5 ms a buffer
        let mut reports = Vec::new();
        for k in 0..buffers {
            // Buffer k plays from host_start + k · 0.5 ms; send it `window` before that.
            let due = host_start + Wall::from_micros(k * 500);
            let send_at = due.checked_sub(Wall::from_micros(window_us)).unwrap_or(host_now);
            while Instant::now() < send_at {
                std::hint::spin_loop();
            }
            let at = (k == 0).then_some(start);
            device.tx_send(0, &[&wave], at, k == 0, k + 1 == buffers, Wall::from_millis(100)).unwrap();
            while let Some(report) = device.tx_async(0, Wall::ZERO).unwrap() {
                reports.push(report);
            }
        }
        let waited = Instant::now();
        while waited.elapsed() < Wall::from_millis(200) {
            if let Some(report) = device.tx_async(0, Wall::from_millis(20)).unwrap() {
                reports.push(report);
            }
        }
        let count = |code: ezsdr_radio_uhd::TxCode| reports.iter().filter(|r| r.code == code).count();
        println!(
            "B8 in-flight window {window_us} µs: underflow {}, underflow in packet {}, time error {}, seq error {}, burst ack {}; first reports {:?}",
            count(ezsdr_radio_uhd::TxCode::Underflow),
            count(ezsdr_radio_uhd::TxCode::UnderflowInPacket),
            count(ezsdr_radio_uhd::TxCode::TimeError),
            count(ezsdr_radio_uhd::TxCode::SeqError) + count(ezsdr_radio_uhd::TxCode::SeqErrorInBurst),
            count(ezsdr_radio_uhd::TxCode::BurstAck),
            reports.iter().take(5).collect::<Vec<_>>()
        );
        observations.push(serde_json::json!({
            "window_us": window_us,
            "underflow": count(ezsdr_radio_uhd::TxCode::Underflow),
            "underflow_in_packet": count(ezsdr_radio_uhd::TxCode::UnderflowInPacket),
            "time_error": count(ezsdr_radio_uhd::TxCode::TimeError),
            "sequence_error": count(ezsdr_radio_uhd::TxCode::SeqError) + count(ezsdr_radio_uhd::TxCode::SeqErrorInBurst),
            "burst_ack": count(ezsdr_radio_uhd::TxCode::BurstAck),
            "first_reports": reports.iter().take(5).map(|r| format!("{r:?}")).collect::<Vec<_>>(),
        }));
    }
    measurement::push_raw_observation("hw_b8_raw_in_flight_window", 7, serde_json::json!({ "windows": observations }));
}

// Parked (note 47 stage 2): `hw_b8_cold_change_capture`, `hw_b8_cold_change_capture_low_rate` and
// `hw_b8_cold_change_timing_at_the_extremes` measured a receive rate change during a Run, which no longer exists.
// The restored receive start-lead group takes their place: `measurement::measure_rx_start_lead` and its
// `_with_tx` companion, run by `hw_n47_rx_start_lead_group` and by `hw_measurements_record`.

// ---------------------------------------------------------------- B8 through the Module

/// A Session that asked for transmit c0 only at connect: no receive stream is ever in the Run.
fn tx_only_session(device: Arc<dyn Device>, dir: &TempDir) -> Run {
    let envelope = bench_envelope(&*device);
    let profile = bench_profile(&*device, dir, serde_json::json!({}), envelope, true);
    let mut run = session_with(&profile, device, &tx_only(&profile));
    past_t0(&mut run, ms(1));
    past_tx_origin(&mut run);
    run
}

fn tx_session(device: Arc<dyn Device>, dir: &TempDir) -> Run {
    tx_session_at(device, dir, None)
}

/// A transmit Session whose transmit sample rate is asked at connect (`None`: the profile's own rate).
fn tx_session_at(device: Arc<dyn Device>, dir: &TempDir, rate: Option<f64>) -> Run {
    let envelope = bench_envelope_at(&*device, rate.unwrap_or(2e6).max(2e6));
    let profile = bench_profile(&*device, dir, serde_json::json!({}), envelope, true);
    n47s5::transmit_run(&profile, device, rate)
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b8_stop_end() {
    // bench.md B8: a repeat stopped by `Stop`; where its record ends and where the loop stops hearing it. T6 (stage 5): the loop's stop is
    // judged against the repeat's recorded end (the `bursts` row: its target and transmitted samples), not the caller's instant (S1), with
    // the loop delay measured in the trial (S5) and the edge found only with signal, then quiet windows (`n47s5::heard_until`). INCONCLUSIVE
    // when no edge or no delay is shown; a FAIL is reported and the test asserts (bench.md: a FAIL is the owner's, not a closed issue). The
    // submit-to-silence time and the in-flight window (UR-23) are printed, not judged.
    let in_flight = ns_ticks(ezsdr_radio::x3xx::timing().tx_in_flight_ns);
    let mut observations = Vec::new();
    let mut failures = Vec::new();
    for trial in 0..3 {
        let dir = TempDir::new();
        let stop_end = n47s5::stop_end_trial(tx_session(usrp(), &dir), dir);
        let manifest = &stop_end.manifest;
        let heard = heard_until(manifest);
        let recorded_end = n47s5::recorded_end(manifest);
        let (stop_root, s_root) = (stop_end.stop_root, stop_end.submit_root);
        let (tx_origin, tx_per) = stream_clock(manifest, "usrp/tx/s0");
        println!(
            "B8 stop end, trial {trial}: Stop submitted at root {s_root}, its instant {stop_root}; the loop heard the repeat until {heard:?} ({:?} ms from the Stop); bursts {}",
            heard.map(|heard| (heard - stop_root) as f64 / TICKS_PER_MS as f64),
            section(manifest, "bursts")
        );
        println!("B8 stop end, trial {trial}: {}", iii::stop_bound_text(recorded_end, stop_root, in_flight, (stop_root - s_root).max(0)));
        let claim = format!("T6 stop end, trial {trial} (UR-23, RM-16): the loop stops hearing the repeat at its recorded end, within {} ticks (S1, S5, S7)", n47s5::stop_end_tolerance(manifest));
        let outcome = n47s5::stop_end_outcome(&stop_end);
        print_verdict(&claim, &outcome);
        if matches!(outcome, Verdict::Fail(_)) {
            failures.push(claim);
        }
        observations.push(serde_json::json!({
            "trial": trial,
            "stop_tick": stop_root,
            "heard_until_tick": heard,
            "recorded_end_tick": recorded_end,
            "offset_ms": heard.map(|heard| (heard - stop_root) as f64 / TICKS_PER_MS as f64),
            "bursts": section(manifest, "bursts"),
            "tx_clocks": [(tx_origin, tx_per)],
        }));
    }
    measurement::push_raw_observation("hw_b8_stop_end", 3, serde_json::json!({ "trials": observations }));
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_ma1_phase_after_a_pre_start_tune() {
    // MA-1 (UR-24's Ceiling, KL-32): the receive frequency a Session asks for at connect is applied untimed, so the loopback's phase
    // has no timed tune's guarantee. `EZSDR_MA1_SESSIONS` Sessions (5 by default), each with its own device open; the spread of their
    // phases is the observation. The old probe's second way, a timed tune while the stream runs, has no Run-time form any more
    // (note 47 stage 2). A loopback measures the two LOs' relative phase only, so this says nothing of which one varies, and N
    // Sessions are an observation, not a proof of a guarantee. No value is made. RF as bench.md says: slot A, 0 dB (the envelope),
    // amplitude at most 0.5 (`transmit_samples`), the frequency inside SAFE_TX_HZ, into the 30 dB loopback (the attenuator is
    // confirmed by run-record.sh, which names slot A for a preflight test).
    let sessions: usize = std::env::var("EZSDR_MA1_SESSIONS").ok().map_or(5, |text| text.parse().expect("EZSDR_MA1_SESSIONS is a count"));
    assert!((2..=50).contains(&sessions), "2 to 50 Sessions");
    let wave = transmit_samples(1_000);
    let (bytes, _) = waveform_of(&wave);
    let mut phases = Vec::new();
    let mut inconclusive = Vec::new();
    for session in 0..sessions {
        match ma1_run(usrp(), &wave, &bytes) {
            Ok(phase) => {
                println!("MA-1 Session {session}: phase {phase:.1}°");
                phases.push(phase);
            }
            Err(reason) => {
                println!("MA-1 Session {session}: INCONCLUSIVE: {reason}");
                inconclusive.push(reason);
            }
        }
    }
    let spread = common::tone::circular_spread_deg(&phases);
    println!("MA-1: {} phases {phases:.1?}, largest difference {spread:?}°, {} INCONCLUSIVE", phases.len(), inconclusive.len());
    // Printed only: this probe is not one of the record's raw probes, so nothing collects an observation.
    println!(
        "MA-1 result: {}",
        serde_json::json!({
            "phases_deg": phases, "spread_deg": spread, "inconclusive": inconclusive, "sessions": sessions,
            "note": "a loopback measures the two LOs' relative phase; N Sessions are an observation, not a proof of a guarantee; fewer than two readings have no spread; no value is made",
        })
    );
}

// ---------------------------------------------------------------- design note 39: DDC/DUC timed commands
// The probes of plan/phase8/39-dsp-timed-commands.md §3; run as plan/phase7/bench.md says.

/// `raw`, as the concrete device: the probes also set the DDC/DUC shift alone (`tune_dsp`).
fn raw_uhd() -> Arc<ezsdr_radio_uhd::UhdDevice> {
    let device = Arc::new(ezsdr_radio_uhd::UhdDevice::open(&args()).expect("the USRP opens"));
    if d9_channel() > 0 {
        // Channel 1 is slot B: name both boards as the Module's own from_binding does, and check the
        // channel exists (a one-board device has none).
        for dir in [Dir::Rx, Dir::Tx] {
            device.set_subdev_spec(dir, "A:0 B:0").expect("the two boards, as channels 0 and 1");
            assert!(device.channels(dir).unwrap() > d9_channel(), "channel {} is not in the device's spec", d9_channel());
        }
    }
    set_sources_with_pll_retries(&*device, "internal", "internal").unwrap();
    device.set_time_now(0).unwrap();
    std::thread::sleep(Wall::from_millis(100));
    device
}

/// A 100 kHz tone at 1 Msps, amplitude 0.4.
fn tone_1msps(n: usize) -> Vec<ezsdr_radio_uhd::Iq> {
    (0..n)
        .map(|i| {
            let phase = 2.0 * std::f64::consts::PI * 100e3 * (i as f64 / 1e6);
            ezsdr_radio_uhd::iq_from_cf32([(0.4 * phase.cos()) as f32, (0.4 * phase.sin()) as f32])
        })
        .collect()
}

/// The received tone's frequency over windows of 25 samples at 1 Msps.
fn tone_freqs(samples: &[(i64, crate::common::Cf32)]) -> Vec<(i64, f64)> {
    samples
        .chunks_exact(25)
        .map(|w| {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for pair in w.windows(2) {
                let (a, b) = (pair[0].1, pair[1].1);
                re += f64::from(b[0] * a[0] + b[1] * a[1]);
                im += f64::from(b[1] * a[0] - b[0] * a[1]);
            }
            (w[0].0, im.atan2(re) / (2.0 * std::f64::consts::PI) * 1e6)
        })
        .collect()
}

/// One sample's frequency from the phase step to the next, for the first `n` samples from `from`.
fn first_steps(samples: &[(i64, crate::common::Cf32)], from: i64, n: usize) -> Vec<String> {
    samples
        .windows(2)
        .filter(|w| w[0].0 >= from)
        .take(n)
        .map(|w| {
            let (a, b) = (w[0].1, w[1].1);
            let step = f64::from(b[1] * a[0] - b[0] * a[1]).atan2(f64::from(b[0] * a[0] + b[1] * a[1]));
            format!("{:.0}", step / (2.0 * std::f64::consts::PI) * 1e6)
        })
        .collect()
}

/// The tick at which a tone first appears at or after `from`: the first of three consecutive
/// 25-sample windows whose coherence is over 0.5 and whose power is over 4 × `floor`, the reading
/// `classify_tone` gives a tone; `None` when there is no such run.
fn tone_start(samples: &[(i64, crate::common::Cf32)], from: i64, floor: f64) -> Option<i64> {
    let windows: Vec<(i64, bool)> = samples
        .chunks_exact(25)
        .filter(|w| w[24].0 - w[0].0 == 24 * 200 && w[0].0 >= from)
        .map(|w| {
            let (coherence, _) = common::tone::window_tone(w);
            let power = w.iter().map(|(_, s)| f64::from(s[0]).powi(2) + f64::from(s[1]).powi(2)).sum::<f64>() / 25.0;
            (w[0].0, coherence > 0.5 && power > 4.0 * floor)
        })
        .collect();
    windows.windows(3).find(|run| run.iter().all(|(_, tone)| *tone) && run[2].0 - run[0].0 == 50 * 200).map(|run| run[0].0)
}

fn flush_tx(device: &dyn Device) -> Vec<String> {
    let mut reports = Vec::new();
    while let Some(report) = device.tx_async(0, Wall::from_millis(10)).unwrap() {
        reports.push(format!("{:?}", report.code));
    }
    reports
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_d9_p1_ddc_entries_wait_for_samples() {
    // F2: timed DDC shifts given while nothing streams, then an untimed shift; when the
    // stream starts, which shift does the loopback tone show, from which sample? Three
    // entries at most, far below the 32 the FPGA holds.
    let device = raw_uhd();
    raw_rx(&*device, 1e6, 1e9);
    raw_tx(&*device, 1e6, 1e9);
    let chan = d9_channel();
    let tone = tone_1msps(40_000);
    for (case, untimed_after) in [("untimed before the entries' instants", false), ("untimed after the entries' instants", true)] {
        device.tune_dsp(Dir::Rx, chan, 0.0, None).unwrap();
        device.tune_dsp(Dir::Tx, chan, 0.0, None).unwrap();
        let now = device.time_now().unwrap();
        let given: Vec<f64> = [20e3, 40e3, 60e3].iter().enumerate().map(|(i, hz)| device.tune_dsp(Dir::Rx, chan, *hz, Some(now + (50 + i as i64) * TICKS_PER_MS)).unwrap()).collect();
        if untimed_after {
            while device.time_now().unwrap() < now + 60 * TICKS_PER_MS {
                std::thread::sleep(Wall::from_millis(1));
            }
        }
        let untimed = device.tune_dsp(Dir::Rx, chan, 0.0, None).unwrap();
        let start = (device.time_now().unwrap().max(now + 60 * TICKS_PER_MS) / 200 + 100_000) * 200;
        device.rx_start(0, start).unwrap();
        device.tx_send(0, &[&tone], Some(start), true, true, Wall::from_millis(500)).unwrap();
        let got = read(&*device, Wall::from_secs(2), Some(200), |r| r.end(200).is_some_and(|e| e >= start + 30 * TICKS_PER_MS));
        device.rx_stop(0).unwrap();
        let _ = drain(&*device);
        let reports = flush_tx(&*device);
        let freqs = tone_freqs(&got.samples);
        println!(
            "D9 P1 {case}: timed shifts given {given:?}, untimed {untimed}; tone first windows {:?}; median 5–30 ms {:?} Hz; first samples' steps {:?}; tx {reports:?}; other {:?}",
            freqs.iter().take(4).map(|(t, f)| format!("{:+.0} µs {f:.0}", (t - start) as f64 / 200.0)).collect::<Vec<_>>(),
            median_freq(&freqs, start + 5 * TICKS_PER_MS, start + 30 * TICKS_PER_MS),
            first_steps(&got.samples, start, 8),
            got.other,
        );
    }
    device.tune_dsp(Dir::Rx, chan, 0.0, None).unwrap();
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_d9_p2_duc_entry_after_its_samples() {
    // F3: a timed DUC shift at e, 20 ms into a 60 ms burst, given before the burst is sent
    // and given 3 ms before e after the samples covering e were sent: where does the
    // loopback tone move?
    let device = raw_uhd();
    raw_rx(&*device, 1e6, 1e9);
    raw_tx(&*device, 1e6, 1e9);
    assert!(SAFE_TX_HZ.contains(&(1e9 + 50e3 + 100e3)) && SAFE_TX_HZ.contains(&(1e9 - 50e3 + 100e3)));
    let chan = d9_channel();
    let tone = tone_1msps(60_000);
    for case in ["given before the burst", "given 3 ms before e, after its samples"] {
        device.tune_dsp(Dir::Rx, chan, 0.0, None).unwrap();
        device.tune_dsp(Dir::Tx, chan, 0.0, None).unwrap();
        let start = (device.time_now().unwrap() / 200 + 150_000) * 200;
        let e = start + 20 * TICKS_PER_MS;
        device.rx_start(0, start - 5 * TICKS_PER_MS).unwrap();
        let (head, tail) = tone.split_at(25_000);
        let mut log = Vec::new();
        if case.starts_with("given before") {
            log.push(format!("dsp {} at {}", device.tune_dsp(Dir::Tx, chan, 50e3, Some(e)).unwrap(), device.time_now().unwrap()));
        }
        let sent = device.tx_send(0, &[head], Some(start), true, false, Wall::from_secs(2)).unwrap();
        log.push(format!("head {sent} sent by {}", device.time_now().unwrap()));
        if !case.starts_with("given before") {
            while device.time_now().unwrap() < e - 3 * TICKS_PER_MS {
                std::thread::sleep(Wall::from_micros(200));
            }
            log.push(format!("dsp {} at {}", device.tune_dsp(Dir::Tx, chan, 50e3, Some(e)).unwrap(), device.time_now().unwrap()));
        }
        let sent = device.tx_send(0, &[tail], None, false, true, Wall::from_secs(2)).unwrap();
        log.push(format!("tail {sent} sent by {}", device.time_now().unwrap()));
        let got = read(&*device, Wall::from_secs(2), Some(200), |r| r.end(200).is_some_and(|end| end >= start + 60 * TICKS_PER_MS));
        device.rx_stop(0).unwrap();
        let _ = drain(&*device);
        let reports = flush_tx(&*device);
        let freqs = tone_freqs(&got.samples);
        let moves = freqs.iter().find(|(t, f)| *t >= start + TICKS_PER_MS && (f - 100e3).abs() > 10e3).map(|(t, _)| (t - e) as f64 / 200.0);
        println!(
            "D9 P2 {case}: e = start + 20 ms; the tone leaves 100 kHz at {moves:?} µs from e; median before e {:?}, after e + 5 ms {:?} Hz; {log:?}; tx {reports:?}",
            median_freq(&freqs, start + TICKS_PER_MS, e),
            median_freq(&freqs, e + 5 * TICKS_PER_MS, start + 60 * TICKS_PER_MS),
        );
    }
    device.tune_dsp(Dir::Tx, chan, 0.0, None).unwrap();
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_d9_p3_duc_entries_between_bursts() {
    // F4: a timed DUC shift in the gap between two bursts, then a timed shift in the next
    // gap followed at once by an untimed one: which shift does each burst carry?
    let device = raw_uhd();
    raw_rx(&*device, 1e6, 1e9);
    raw_tx(&*device, 1e6, 1e9);
    assert!(SAFE_TX_HZ.contains(&(1e9 + 80e3 + 100e3)) && SAFE_TX_HZ.contains(&(1e9 - 80e3 + 100e3)));
    let chan = d9_channel();
    device.tune_dsp(Dir::Rx, chan, 0.0, None).unwrap();
    device.tune_dsp(Dir::Tx, chan, 0.0, None).unwrap();
    let burst = tone_1msps(10_000);
    let s1 = (device.time_now().unwrap() / 200 + 150_000) * 200;
    let at = |ms: i64| s1 + ms * TICKS_PER_MS;
    device.rx_start(0, at(-5)).unwrap();
    let mut log = vec![format!("gap 1: dsp {}", device.tune_dsp(Dir::Tx, chan, 50e3, Some(at(20))).unwrap())];
    device.tx_send(0, &[&burst], Some(at(0)), true, true, Wall::from_secs(1)).unwrap();
    device.tx_send(0, &[&burst], Some(at(30)), true, true, Wall::from_secs(1)).unwrap();
    log.push(format!("gap 2 at {}: timed dsp {}", device.time_now().unwrap(), device.tune_dsp(Dir::Tx, chan, 80e3, Some(at(50))).unwrap()));
    log.push(format!("then untimed dsp {}", device.tune_dsp(Dir::Tx, chan, 0.0, None).unwrap()));
    device.tx_send(0, &[&burst], Some(at(60)), true, true, Wall::from_secs(1)).unwrap();
    let got = read(&*device, Wall::from_secs(2), Some(200), |r| r.end(200).is_some_and(|e| e >= at(75)));
    device.rx_stop(0).unwrap();
    let _ = drain(&*device);
    let reports = flush_tx(&*device);
    let freqs = tone_freqs(&got.samples);
    for (name, from) in [("burst 1 (0 ms)", 0), ("burst 2 (30 ms, after a timed +50 kHz at 20 ms)", 30), ("burst 3 (60 ms, after a timed +80 kHz at 50 ms then an untimed 0)", 60)] {
        println!(
            "D9 P3 {name}: first window {:?} Hz, median {:?} Hz, first samples' steps {:?}",
            freqs.iter().find(|(t, _)| *t >= at(from)).map(|(_, f)| f.round()),
            median_freq(&freqs, at(from) + TICKS_PER_MS, at(from + 10)),
            first_steps(&got.samples, at(from), 6),
        );
    }
    println!("D9 P3: {log:?}; tx {reports:?}; other {:?}", got.other);
    device.tune_dsp(Dir::Tx, chan, 0.0, None).unwrap();
}

// ---------------------------------------------------------------- design note 42: D9a probes P4–P7
// Output only, no assertion; the transmitter is used, so bench.md's attenuator is confirmed
// first (≥ 30 dB in the loopback). Each gives a timed DSP entry at most eight.

/// Reads until two timeouts in a row, keeping the samples (what a stopped stream still delivers).
fn read_tail(device: &dyn Device) -> Read {
    read(device, Wall::from_secs(3), Some(200), |r| r.other.len() >= 2 && r.other[r.other.len() - 2..].iter().all(|(_, o)| o == "Timeout"))
}

fn report_d9_p4(result: common::d9::P4Result) {
    let freqs = tone_freqs(&result.after.samples);
    let seen = classify_tone(&result.after.samples, result.again, result.again + 100 * TICKS_PER_MS, result.again + 5 * TICKS_PER_MS, 100e3);
    println!(
        "D9 P4 {}: e = start + 20 ms; unconsumed entry before the restart: {}; tone windows after the restart {} (noise power {:?}, threshold {:.1e}; the frequencies below mean something only where the tone is seen); stop called at {}, returned {} (e − stop call {:.0} µs); last sample before the restart at {:?} ({:?} µs from e); restart at {}: first windows {:?}; median 1–10 ms after {:?} Hz; first steps {:?}; first stream's median e − 7..e − 5 ms {:?} Hz; {:?}; tx {:?}",
        result.case.label(),
        result.last.is_some_and(|tick| tick < result.e) && result.stopped < result.e,
        seen.after,
        seen.floor,
        seen.threshold,
        result.stopping,
        result.stopped,
        (result.e - result.stopping) as f64 / 200.0,
        result.last,
        result.last.map(|tick| (tick - result.e) as f64 / 200.0),
        result.again,
        freqs.iter().take(3).map(|(tick, freq)| format!("{:+.0} µs {freq:.0}", (tick - result.again) as f64 / 200.0)).collect::<Vec<_>>(),
        median_freq(&freqs, result.again + TICKS_PER_MS, result.again + 10 * TICKS_PER_MS),
        first_steps(&result.after.samples, result.again, 6),
        median_freq(&tone_freqs(&result.before.samples), result.e - 7 * TICKS_PER_MS, result.e - 5 * TICKS_PER_MS),
        result.log,
        result.reports,
    );
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_d9_p4_ddc_entry_after_an_early_stop() {
    // R2: the A/C device sequence has no FakeDevice check since note 48 S2a-i-β; this raw probe is
    // its only check and keeps the RF-tone verdict. B remains hardware-only because it characterizes AUTO/AUTO tuning.
    let device = raw_uhd();
    let chan = d9_channel();
    common::d9::open_raw(&*device, chan);
    assert!(SAFE_TX_HZ.contains(&(1e9 + 50e3 + 100e3)) && SAFE_TX_HZ.contains(&(1e9 + 100e3)));
    let mut tune = |dir, channel, offset, at| device.tune_dsp(dir, channel, offset, at);
    let a = common::d9::p4_dsp_only(&*device, chan, &mut tune, common::d9::P4Case::DspOnly);
    report_d9_p4(a);

    let tone = tone_1msps(100_000);
    device.tune_dsp(Dir::Rx, chan, 0.0, None).unwrap();
    device.tune_dsp(Dir::Tx, chan, 0.0, None).unwrap();
    let baseline = device.tune_auto(Dir::Rx, chan, 1e9, None).unwrap();
    let mut log = vec![format!("baseline rf/dsp {baseline:?}")];
    let start = (device.time_now().unwrap() / 200 + 100_000) * 200;
    let e = start + 20 * TICKS_PER_MS;
    device.rx_start(0, start).unwrap();
    device.tx_send(0, &[&tone[..30_000]], Some(start), true, true, Wall::from_secs(2)).unwrap();
    let mut valid = false;
    for delta in [7.0, 37.0, 191.0, 1_001.0] {
        let before = device.time_now().unwrap();
        let (rf, dsp) = device.tune_auto(Dir::Rx, chan, 1e9 + delta, Some(e)).unwrap();
        log.push(format!("tune_auto +{delta} Hz: rf {rf} dsp {dsp} (call {before}..{})", device.time_now().unwrap()));
        if dsp != baseline.1 {
            valid = true;
            break;
        }
    }
    let got = read(&*device, Wall::from_secs(2), Some(200), |_| device.time_now().unwrap() >= e - 5 * TICKS_PER_MS);
    let stopping = device.time_now().unwrap();
    device.rx_stop(0).unwrap();
    let stopped = device.time_now().unwrap();
    let tail = read_tail(&*device);
    let last = tail.samples.last().or(got.samples.last()).map(|(t, _)| *t);
    let again = (device.time_now().unwrap() / 200 + 20_000) * 200;
    device.rx_start(0, again).unwrap();
    device.tx_send(0, &[&tone], Some(again), true, true, Wall::from_secs(2)).unwrap();
    let after = read(&*device, Wall::from_secs(2), Some(200), |r| r.end(200).is_some_and(|end| end >= again + 20 * TICKS_PER_MS));
    device.rx_stop(0).unwrap();
    let _ = drain(&*device);
    let reports = flush_tx(&*device);
    let freqs = tone_freqs(&after.samples);
    let unconsumed = last.is_some_and(|t| t < e) && stopped < e;
    let seen = classify_tone(&after.samples, again, again + 100 * TICKS_PER_MS, again + 5 * TICKS_PER_MS, 100e3);
    println!(
        "D9 P4 B: AUTO/AUTO{}: e = start + 20 ms; unconsumed entry before the restart: {unconsumed}; tone windows after the restart {} (noise power {:?}, threshold {:.1e}; the frequencies below mean something only where the tone is seen); stop called at {stopping}, returned {stopped} (e − stop call {:.0} µs); last sample before the restart at {last:?} ({:?} µs from e); restart at {again}: first windows {:?}; median 1–10 ms after {:?} Hz; first steps {:?}; first stream's median e − 7..e − 5 ms {:?} Hz; {log:?}; tx {reports:?}",
        if valid { "" } else { " — INCONCLUSIVE: the tune's DSP value did not change" },
        seen.after,
        seen.floor,
        seen.threshold,
        (e - stopping) as f64 / 200.0,
        last.map(|t| (t - e) as f64 / 200.0),
        freqs.iter().take(3).map(|(t, f)| format!("{:+.0} µs {f:.0}", (t - again) as f64 / 200.0)).collect::<Vec<_>>(),
        median_freq(&freqs, again + TICKS_PER_MS, again + 10 * TICKS_PER_MS),
        first_steps(&after.samples, again, 6),
        median_freq(&tone_freqs(&got.samples), e - 7 * TICKS_PER_MS, e - 5 * TICKS_PER_MS),
    );

    let c = common::d9::p4_dsp_only(&*device, chan, &mut tune, common::d9::P4Case::DspOnlyReopen);
    report_d9_p4(c);
    device.tune_dsp(Dir::Rx, chan, 0.0, None).unwrap();
    device.tune_dsp(Dir::Tx, chan, 0.0, None).unwrap();
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_d9_p5_a_stale_timed_header_after_a_reopen() {
    // F7: compare the stale-header case, its no-header control and the two-zero reset after reopen.
    let cases: Vec<_> = match std::env::var("EZSDR_D9_P5_CASE").as_deref() {
        Ok("timed") => vec![common::d9::P5Case::StaleHeader],
        Ok("untimed") => vec![common::d9::P5Case::NoStaleHeader],
        Ok("reopen") => vec![common::d9::P5Case::FlushAfterReopen],
        _ => vec![common::d9::P5Case::StaleHeader, common::d9::P5Case::NoStaleHeader, common::d9::P5Case::FlushAfterReopen],
    };
    assert!(SAFE_TX_HZ.contains(&(1e9 + 50e3 + 100e3)) && SAFE_TX_HZ.contains(&(1e9 - 50e3 + 100e3)));
    let device = raw_uhd();
    let chan = d9_channel();
    let mut tune = |dir, channel, hz, at| device.tune_dsp(dir, channel, hz, at);
    for result in common::d9::p5_stale_header(&*device, chan, &mut tune, &cases) {
        let report = classify_tone(&result.capture.samples, result.start, result.start + 60 * TICKS_PER_MS, result.e, 100e3);
        let established = result.old_header.map(|header| header >= result.e);
        let verdict = match established {
            Some(false) => "INCONCLUSIVE: the previous timed header's timestamp is before the new command's instant",
            _ if !report.usable() => "INCONCLUSIVE: no usable signal windows",
            Some(true) if !result.flush_reports.is_empty() => "stale header cleared by the acknowledged two-zero flush; the move should be at e, not before",
            Some(true) => "stale-header prerequisite established",
            None => "no timed header was left (the control case)",
        };
        println!(
            "D9 P5 first burst {}: previous timed header {:?}, new instant e = {} (header ≥ e: {established:?}) — {verdict}; DUC shift {}; flush tx {:?}; {}; tx {:?}",
            result.case.label(),
            result.old_header,
            result.e,
            result.dsp,
            result.flush_reports,
            tone_verdict(&report),
            result.reports
        );
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_d9_p6_every_chunk_timed() {
    assert!(SAFE_TX_HZ.contains(&(1e9 + 50e3 + 100e3)) && SAFE_TX_HZ.contains(&(1e9 - 50e3 + 100e3)));
    let device = raw_uhd();
    let chan = d9_channel();
    let mut tune = |dir, channel, hz, at| device.tune_dsp(dir, channel, hz, at);
    let (results, starvation) = common::d9::p6_every_chunk_timed(&*device, chan, &mut tune);
    for result in results {
        let report = classify_tone(&result.capture.samples, result.start, result.start + 60 * TICKS_PER_MS, result.e, 100e3);
        println!("D9 P6 {}: e = start + 20 ms; {}; DUC {}; tx {:?}", result.case, tone_verdict(&report), result.dsp, result.reports);
    }
    let loopback = continuation_in_loopback(&starvation.capture.samples, starvation.start, starvation.queued_end, starvation.queued_end)
        .map_or_else(|why| why, |n| format!("{n} samples over half the queued part's median |I| + |Q|"));
    println!(
        "D9 P6 starvation: queued end {}; timed continuation at {} sent at {}: {:?}; tx {:?}; continuation loopback: {loopback}; receive errors {:?}",
        starvation.queued_end, starvation.queued_end, starvation.resumed_at, starvation.send, starvation.reports, starvation.capture.other
    );
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_d9_p7_the_current_transmit_shape() {
    let device = raw_uhd();
    assert!(SAFE_TX_HZ.contains(&(1e9 + 50e3 + 100e3)) && SAFE_TX_HZ.contains(&(1e9 - 50e3 + 100e3)));
    let chan = d9_channel();
    let mut tune = |dir, channel, hz, at| device.tune_dsp(dir, channel, hz, at);
    let result = common::d9::p7_untimed_continuations(&*device, chan, &mut tune);
    let report = classify_tone(&result.capture.samples, result.start, result.start + 60 * TICKS_PER_MS, result.e, 100e3);
    println!("D9 P7 current shape: DUC {}; e = start + 20 ms; {}; tx {:?}", result.dsp, tone_verdict(&report), result.reports);
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_d70_one_sample_burst_then_timed_burst() {
    let device = raw_uhd();
    assert!(SAFE_TX_HZ.contains(&(1e9 + 100e3)));
    let chan = d9_channel();
    let mut tune = |dir, channel, hz, at| device.tune_dsp(dir, channel, hz, at);
    for result in common::d9::d70_one_sample_then_two(&*device, chan, &mut tune) {
        let floor = window_power(&result.capture.samples, result.rx_at + TICKS_PER_MS, result.rx_at + 8 * TICKS_PER_MS);
        let starts = floor.and_then(|floor| tone_start(&result.capture.samples, result.rx_at, floor)).map(|t| (t - result.start) as f64 / common::d9::SAMPLE_TICKS as f64);
        println!(
            "D70 {}: tone starts at {starts:?} µs from its timed start; priming tx {:?}; tx {:?}; receive errors {:?}",
            result.case,
            result.priming_reports,
            result.reports,
            result.capture.other.iter().filter(|(_, outcome)| outcome != "Timeout").collect::<Vec<_>>()
        );
    }
}

// ---------------------------------------------------------------- beyond bench.md: rates, delay, endurance

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_perf_rx_rates() {
    // The receive rate the bench sustains through the Module (Phase 8's PerformanceEnvelope):
    // 3 s at each rate, no capture written.
    for rate in [10e6, 20e6, 25e6, 40e6, 50e6, 100e6, 200e6] {
        println!("{}", perf_rx_rate_trial(usrp(), rate));
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b6_delay_by_rate() {
    // The transmit-to-receive delay at each rate the bench may emit at (≤ 2 Msps);
    // MockRadio's own loop delay is one number (45, MR-44).
    let wave = pn(1_000);
    let (bytes, waveform) = waveform_of(&wave);
    let mut observations = Vec::new();
    // Transmit starts at 1 MS/s on `x3xx` (KL-40): 400 and 500 kS/s are no longer transmit rates.
    for rate in [1e6, 2e6] {
        let dir = TempDir::new();
        let device = usrp();
        let mut spec = with_burst(with_tx(receive_spec(1, rate, bench_hz(&*device), None), rate), &waveform, false, "drop_and_flag", 10_000);
        spec["schedule"].as_array_mut().unwrap().push(serde_json::json!({
            "at": { "clock": "radio", "offset_ticks": 10_000 },
            "action": { "kind": "command", "target": serde_json::to_value(output("rec")).unwrap(),
                        "ns": "sink", "verb": "capture", "params": { "sink.capture_samples": 5_000 } }
        }));
        let inputs = std::collections::BTreeMap::from([(waveform.hash.clone(), bytes.clone())]);
        let doc = bench_profile(&*device, &dir, serde_json::json!({}), bench_envelope(&*device), false);
        let manifest = captured(spec_run(&spec, &doc, device, inputs));
        let samples = read_capture(&capture_of(&manifest, "rec"), 1).remove(0);
        diagnose(&format!("B6 {} ksps", rate / 1e3), &samples, &wave);
        let at = correlate(&samples, &wave);
        println!("B6 {} ksps: delay {at:?} samples = {:?} µs; TIME_ERROR {}", rate / 1e3, at.map(|a| a as f64 / rate * 1e6), events_of(&manifest, "radio.TIME_ERROR").len());
        observations.push(serde_json::json!({
            "rate_hz": rate,
            "correlation_delay_samples": at,
            "total_delay_us": at.map(|a| a as f64 / rate * 1e6),
            "time_error_count": events_of(&manifest, "radio.TIME_ERROR").len(),
        }));
    }
    measurement::push_raw_observation("hw_b6_delay_by_rate", 4, serde_json::json!({ "rates": observations }));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b9_long_receive() {
    // B9's other half without the unplug: a 120 s receive Run at 10 Msps raises no false
    // DEVICE_LOST (UR-29) and ends as the client ended it.
    let dir = TempDir::new();
    let device = usrp();
    let doc = bench_profile(&*device, &dir, serde_json::json!({}), serde_json::json!({}), false);
    let mut run = spec_run(&receive_spec(1, 10e6, bench_hz(&*device), None), &doc, device, Default::default());
    let horizon = after_ticks(&run, ms(122_000));
    let result = run.advance_to(horizon);
    let manifest = run.finish();
    let lost = events_of(&manifest, ezsdr_kernel::event::EventKind::DEVICE_LOST);
    println!(
        "B9 long receive: {result:?}; termination {:?}; DEVICE_LOST {lost:?}; overflows {}; stats {}",
        manifest.termination.reason,
        events_of(&manifest, "radio.RX_OVERFLOW").len(),
        section(&manifest, "stats")
    );
    assert!(lost.is_empty());
    assert!(matches!(manifest.termination.reason, ezsdr_kernel::run::Termination::Stopped { cause: ezsdr_kernel::run::StopCause::Client {} }));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b9_transmit_only_session() {
    // B9's transmit-only Session without the unplug: 60 s with the transmitter enabled and
    // nothing sent, the receiver off if the Session allows it; no false DEVICE_LOST.
    // EZSDR_B9_SECONDS sets the duration (60 by default). A smoke: it sends nothing.
    let seconds: i64 = std::env::var("EZSDR_B9_SECONDS").map_or(60, |text| text.parse().expect("EZSDR_B9_SECONDS names whole seconds"));
    let dir = TempDir::new();
    let mut run = tx_only_session(usrp(), &dir);
    wait(&mut run, ms(seconds * 1_000));
    let manifest = run.finish();
    let lost = events_of(&manifest, ezsdr_kernel::event::EventKind::DEVICE_LOST);
    println!(
        "B9 transmit only: termination {:?}; DEVICE_LOST {lost:?}; TX_UNDERFLOW {}; timing {}",
        manifest.termination.reason,
        events_of(&manifest, "radio.TX_UNDERFLOW").len(),
        section(&manifest, "timing")
    );
    assert!(lost.is_empty());
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b2_drift_60s() {
    // UR-8's INFERRED drift bound: the device against the host over 60 s, every 10 s.
    let device = usrp();
    let authority = DeviceAuthority::new(ezsdr_radio_uhd::Bundle::one(device.clone()), Arc::new(ClockRegistry::new()), &[ezsdr_radio_uhd::OneDevice::internal(&args())]).unwrap();
    let (time, root) = (authority.time(), authority.root());
    let begun = Instant::now();
    let (ours, theirs) = (time.now(root).unwrap().ticks_in(root).unwrap(), device.time_now().unwrap());
    for step in 1..=6 {
        std::thread::sleep(Wall::from_secs(10));
        let (a, b) = (time.now(root).unwrap().ticks_in(root).unwrap() - ours, device.time_now().unwrap() - theirs);
        println!("B2 drift after {:?}: host-derived {a} ticks, device {b} ticks, difference {} ticks ({:.2} ppm)", begun.elapsed(), a - b, (a - b) as f64 / b as f64 * 1e6);
        let _ = step;
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b8_raw_burst_gap() {
    // UR-23's back-to-back bursts: a burst ends with end-of-burst at tick T and the next
    // starts with a timed start-of-burst at T + gap samples. Which gap does the device take
    // without a late report (the preemption sweep that note 47 stage 5 removed saw late_at_device at gap 0)?
    // Stage 5: the first burst's length is a parameter (`raw_burst_gap_rows`); this call keeps its 1 000-sample burst.
    let device = raw();
    raw_tx_ready(&*device, 1e6);
    let mut observations = Vec::new();
    for gap in [0i64, 1, 2, 3, 5, 10, 20, 50, 100, 1_000] {
        let outcomes: Vec<String> = raw_burst_gap_rows(&*device, 1e6, 1_000, &[gap], 4)
            .iter()
            .map(|trial| {
                let mut codes = trial.codes.clone();
                codes.dedup();
                codes.join("+")
            })
            .collect();
        println!("B8 burst gap {gap} samples: {outcomes:?}");
        observations.push(serde_json::json!({ "gap_samples": gap, "outcomes": outcomes }));
    }
    measurement::push_raw_observation("hw_b8_raw_burst_gap", 40, serde_json::json!({ "gaps": observations }));
}

/// The transmit streamer at `rate` on the raw device, with the reports of earlier bursts drained, then the Module's open-time flush: four
/// untimed zeros with start and end of burst, acknowledged before any timed send (`core.rs` `tx_flush_locked`, reached from the streamer's
/// open, `open_tx_confirmed`; UR-22). The flush's acknowledgement is printed and counted in no pair.
fn raw_tx_ready(device: &dyn Device, rate: f64) {
    raw_tx(device, rate, 1e9);
    while device.tx_async(0, Wall::from_millis(10)).unwrap().is_some() {}
    let zeros: Vec<ezsdr_radio_uhd::Iq> = vec![ezsdr_radio_uhd::Iq::default(); 4];
    let accepted = device.tx_send(0, &[&zeros], None, true, true, Wall::from_millis(100)).unwrap();
    let codes = async_codes(device, Wall::from_millis(150));
    println!("T2 raw startup flush at {rate} S/s (the Module's, core.rs tx_flush_locked): accepted {accepted} of 4; acknowledgement {codes:?} (not counted in the pairs)");
}

/// The lead of a raw burst, as a time and not a sample count (100 ms, as the reproduction's `tx_repro.cpp`): the same at 1 and at 200 MS/s.
const RAW_LEAD_TICKS: i64 = 20_000_000;

/// The async reports of the raw device during `wait`, as their codes in order.
fn async_codes(device: &dyn Device, wait: Wall) -> Vec<String> {
    let mut codes = Vec::new();
    let waited = Instant::now();
    while waited.elapsed() < wait {
        if let Some(report) = device.tx_async(0, Wall::from_millis(20)).unwrap() {
            codes.push(format!("{:?}", report.code));
        }
    }
    codes
}

/// One raw trial (T2's raw side): a first burst of `samples` samples, sent as the Module sends a standalone head (one send with
/// start and end of burst, zero-padded to `MIN_FIRST_SEND` when shorter, `segment::plan_send`), and a 100-sample burst `gap` samples
/// after the first's device end (`padded`, the exclusive end). `codes` are the async reports in order, `accepted` the two sends' counts.
struct RawTrial {
    samples: usize,
    padded: usize,
    gap: i64,
    codes: Vec<String>,
    accepted: [usize; 2],
}

impl RawTrial {
    fn json(&self) -> Json {
        serde_json::json!({ "samples": self.samples, "transmitted": self.padded, "gap_from_device_end": self.gap, "accepted": self.accepted, "codes": self.codes })
    }
}

/// `trials` raw trials of each gap in `gaps` after a first burst of `samples` samples, at a streamer already set up at `rate`. Both
/// waveforms are `transmit_samples` (the bench's 0.5 magnitude bound, asserted there).
fn raw_burst_gap_rows(device: &dyn Device, rate: f64, samples: usize, gaps: &[i64], trials: usize) -> Vec<RawTrial> {
    let per = (MCR as f64 / rate).round() as i64;
    let padded = samples.max(ezsdr_radio_uhd::device::MIN_FIRST_SEND);
    let mut first = iq(&transmit_samples(samples));
    first.resize(padded, ezsdr_radio_uhd::Iq::default());
    let second = iq(&transmit_samples(100));
    let mut rows = Vec::new();
    for &gap in gaps {
        for _ in 0..trials {
            let t0 = (device.time_now().unwrap() + RAW_LEAD_TICKS) / per * per;
            let a = device.tx_send(0, &[&first], Some(t0), true, true, Wall::from_millis(100)).unwrap();
            let end = t0 + padded as i64 * per;
            let b = device.tx_send(0, &[&second], Some(end + gap * per), true, true, Wall::from_millis(100)).unwrap();
            let codes = async_codes(device, Wall::from_millis(150));
            rows.push(RawTrial { samples, padded, gap, codes, accepted: [a, b] });
        }
    }
    rows
}

/// T3 (b)'s raw case: a 1 000-sample burst at `t0` with start of burst and no end, closed by the Module's two explicit zeros at its
/// cursor `c` (end of burst, no tail: `tx.rs` `close_device_burst`, which sends two zeros at the cursor), then a 100-sample burst at
/// `c + offset` (`offset` 5 is the record's front after a no-tail close, `staging`: the closing send's exclusive end plus three, UR-22).
/// Returns `(offset, async codes)` per trial. The streamer must be open and ready (`raw_tx_ready`).
fn raw_close_rows(device: &dyn Device, rate: f64, offsets: &[i64], trials: usize) -> Vec<(i64, Vec<String>)> {
    let per = (MCR as f64 / rate).round() as i64;
    let first = iq(&transmit_samples(1_000));
    let second = iq(&transmit_samples(100));
    let zeros: Vec<ezsdr_radio_uhd::Iq> = vec![ezsdr_radio_uhd::Iq::default(); 2];
    let mut rows = Vec::new();
    for &offset in offsets {
        for _ in 0..trials {
            let t0 = (device.time_now().unwrap() + RAW_LEAD_TICKS) / per * per;
            let c = t0 + first.len() as i64 * per;
            device.tx_send(0, &[&first], Some(t0), true, false, Wall::from_millis(100)).unwrap();
            device.tx_send(0, &[&zeros], Some(c), false, true, Wall::from_millis(100)).unwrap();
            device.tx_send(0, &[&second], Some(c + offset * per), true, true, Wall::from_millis(100)).unwrap();
            rows.push((offset, async_codes(device, Wall::from_millis(150))));
        }
    }
    rows
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b8_burst_at_a_sent_burst_s_end() {
    // Review N, B3 on the bench: a burst booked at the end of one whose last buffer already
    // went out (8 ms before its end) continues its device burst and is played.
    for trial in 0..3 {
        let dir = TempDir::new();
        let mut run = tx_session(usrp(), &dir);
        wait(&mut run, ms(1));
        let a = tx_at(&run, ms(40));
        let (first, _) = waveform_of(&pn(30_000));
        assert!(admitted(&run.submit(verb("send", resource("radio/tx/s0"), Some(a), &[]), Some(&first)).unwrap()));
        let clock = run.sample_clocks().into_iter().rev().find(|r| r.stream().is_some_and(|s| s.to_string().ends_with("usrp/tx/s0")) && r.ended_at.is_none()).unwrap();
        let a_end = clock.origin.ticks_in(clock.root).unwrap() + (a.ticks_in(clock.domain).unwrap() + 30_000) * clock.root_ticks_per_tick.num() as i64;
        while run.now().ticks_in(clock.root).unwrap() < a_end - ms(8) {
            wait(&mut run, ms(1) / 4);
        }
        let b = TimePoint::new(a.domain(), a.ticks_in(clock.domain).unwrap() + 30_000);
        let (second, _) = waveform_of(&pn(1_000));
        let entry = run.submit(verb("send", resource("radio/tx/s0"), Some(b), &[]), Some(&second)).unwrap();
        wait(&mut run, ms(60));
        let manifest = run.finish();
        println!(
            "B8 burst at a sent burst's end, trial {trial}: {:?}; {} ms before A's end; TIME_ERROR {:?}; async {}; bursts {}",
            entry.outcome,
            (a_end - entry.time.ticks_in(entry.time.domain()).unwrap()) as f64 / TICKS_PER_MS as f64,
            events_of(&manifest, "radio.TIME_ERROR").iter().map(|e| e.payload.clone()).collect::<Vec<_>>(),
            section(&manifest, "async"),
            section(&manifest, "bursts")
        );
        verdict(&format!("B8 burst at a sent burst's end, trial {trial} (UR-23, #78): no TIME_ERROR and no TX_UNDERFLOW"), iii::faults_verdict(&[("burst", iii::run_faults(&manifest), 0)]));
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b8_raw_empty_eob_gap() {
    // Review O, O-B1 (INFERRED there): UHD sends an empty end-of-burst as one zero sample
    // (tx_streamer_impl.hpp:266–276). Does a burst A closed that way, as uhd-tx now closes
    // every burst a device lead before its end, push the next burst's gap-0 drop
    // (hw_b8_raw_burst_gap) one sample later? Against A closed with end-of-burst on its
    // last data buffer, as at bc0db98.
    let device = raw();
    raw_tx(&*device, 1e6, 1e9);
    while device.tx_async(0, Wall::from_millis(10)).unwrap().is_some() {}
    let (a, b) = (iq(&pn(1_000)), iq(&pn(100)));
    let mut observations = Vec::new();
    for empty_eob in [true, false] {
        for gap in [0i64, 1, 2, 3, 5] {
            let mut outcomes = Vec::new();
            for _ in 0..4 {
                let t0 = (device.time_now().unwrap() / 200 + 20_000) * 200;
                let end = t0 + 1_000 * 200;
                if empty_eob {
                    device.tx_send(0, &[&a], Some(t0), true, false, Wall::from_millis(100)).unwrap();
                    // As uhd-tx: the end-of-burst a device lead (2 ms) before the end.
                    while device.time_now().unwrap() < end - 2 * TICKS_PER_MS {
                        std::thread::sleep(Wall::from_micros(100));
                    }
                    let empty: Vec<ezsdr_radio_uhd::Iq> = Vec::new();
                    device.tx_send(0, &[&empty], None, false, true, Wall::from_millis(100)).unwrap();
                } else {
                    device.tx_send(0, &[&a], Some(t0), true, true, Wall::from_millis(100)).unwrap();
                }
                device.tx_send(0, &[&b], Some(end + gap * 200), true, true, Wall::from_millis(100)).unwrap();
                let mut codes = Vec::new();
                let waited = Instant::now();
                while waited.elapsed() < Wall::from_millis(150) {
                    if let Some(report) = device.tx_async(0, Wall::from_millis(20)).unwrap() {
                        codes.push(format!("{:?}", report.code));
                    }
                }
                codes.dedup();
                outcomes.push(codes.join("+"));
            }
            let late = outcomes.iter().filter(|o| o.contains("TimeError")).count();
            println!(
                "B8 A closed by {}, B at gap {gap} samples: {late}/4 late; {outcomes:?}",
                if empty_eob { "an empty end-of-burst 2 ms before its end" } else { "end-of-burst on its last data buffer" }
            );
            observations.push(serde_json::json!({ "empty_eob": empty_eob, "gap_samples": gap, "late": late, "outcomes": outcomes }));
        }
    }
    measurement::push_raw_observation("hw_b8_raw_empty_eob_gap", 40, serde_json::json!({ "gaps": observations }));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_b8_burst_one_sample_after_a_burst() {
    // Review O, O-B1 on the bench: a burst at a burst's end + 3 or + 4 samples, booked before the first's last buffer went out and after.
    // Step F (RM-15, `staging.rs` `front`, `HELD_TAIL_FRONT`): a booking at the end of a burst longer than 32 samples is held until its
    // front, end + 4, so end + 1 to end + 3 lie in the accepted region and the Provider refuses them at receipt: a `radio.COMMAND_REJECTED`
    // naming its Action (judged from that event, `n47s5::refusals_of`). End + 4 is played with no TIME_ERROR. The end sample itself is not
    // booked here.
    let mut failures = Vec::new();
    for (late_booking, offset) in [(false, 30_004), (true, 30_004), (false, 30_003), (true, 30_003)] {
        let dir = TempDir::new();
        let outcome = n47s5::one_sample_after_a_burst(tx_session(usrp(), &dir), offset, late_booking);
        record(
            &mut failures,
            &format!("B8 burst at end + {} samples, booked late {late_booking} (RM-15, step F): end + 3 refused at receipt, end + 4 plays, no TIME_ERROR, no TX_UNDERFLOW", offset - 30_000),
            outcome,
        );
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_s1_short_first_sends() {
    // UR-22 (S1) on the bench: a burst of 1, 2, 3 or 4 samples at 1 MS/s, then a 10 000-sample burst 10 000 samples later.
    // Every async report and the bursts are printed for the design note; each case's VERDICT is iii::short_first_send_verdict.
    let device = usrp();
    pin_slot_a(&*device);
    let mut failures = Vec::new();
    for samples in [1usize, 2, 3, 4] {
        let dir = TempDir::new();
        let run = tx_session(device.clone(), &dir);
        let outcome = e3::short_first_case(run, samples);
        print_verdict(&format!("S1 {samples}-sample first send (UR-22, #78)"), &outcome);
        if matches!(outcome, Verdict::Fail(_)) {
            failures.push(samples);
        }
    }
    assert!(failures.is_empty(), "S1 FAIL for first sends of {failures:?} samples");
}

// ----------------------------------------------------------- stage 3c-2b observations

const SIGNAL_THRESHOLD: f64 = 0.001;

fn ticks_for_wall(ticks: i64, master_clock_hz: u64) -> Wall {
    let ns = (u128::try_from(ticks.max(0)).unwrap() * 1_000_000_000).div_ceil(u128::from(master_clock_hz));
    Wall::from_nanos(u64::try_from(ns).unwrap_or(u64::MAX))
}

fn wait_until_host(deadline: Instant) {
    while Instant::now() < deadline {
        std::thread::sleep((deadline - Instant::now()).min(Wall::from_millis(1)));
    }
}

fn read_until_tick_without_clock(device: &dyn Device, end_tick: i64, ticks_per_sample: i64, limit: Wall) -> Read {
    let mut out = Read::default();
    let begun = Instant::now();
    while begun.elapsed() < limit && out.end(ticks_per_sample).is_none_or(|end| end < end_tick) {
        match device.rx_recv(0, 2_000, Wall::from_millis(100), false) {
            ezsdr_radio_uhd::RxRecv::Samples { first_tick, samples } => {
                out.blocks.push((first_tick, samples[0].len()));
                out.samples.extend(samples[0].iter().enumerate().map(|(i, sample)| (first_tick + i as i64 * ticks_per_sample, ezsdr_radio_uhd::cf32_from_iq(*sample))));
            }
            other => out.other.push((-1, format!("{other:?}"))),
        }
    }
    out
}

fn raw_report_rows(device: &dyn Device, limit: Wall) -> Vec<Json> {
    let begun = Instant::now();
    let mut quiet = 0;
    let mut rows = Vec::new();
    while begun.elapsed() < limit {
        match device.tx_async(0, Wall::from_millis(20)) {
            Ok(Some(report)) => {
                quiet = 0;
                rows.push(serde_json::json!({ "code": format!("{:?}", report.code), "tick": report.tick, "channel": report.channel }));
            }
            Ok(None) => {
                quiet += 1;
                if quiet >= 3 {
                    break;
                }
            }
            Err(error) => {
                rows.push(serde_json::json!({ "code": "tx_async_error", "error": error.message }));
                break;
            }
        }
    }
    rows
}

fn raw_send_row(device: &dyn Device, wave: &[ezsdr_radio_uhd::Iq], at: Option<i64>, sob: bool, eob: bool, trial_origin: Instant) -> Json {
    assert!(
        wave.iter().all(|sample| {
            let [re, im] = ezsdr_radio_uhd::cf32_from_iq(*sample);
            f64::from(re).hypot(f64::from(im)) <= 0.5
        }),
        "bench RF safety: TX amplitude exceeds 0.5"
    );
    let host_before_ns = u64::try_from(trial_origin.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let result = device.tx_send(0, &[wave], at, sob, eob, Wall::from_millis(100));
    let host_after_ns = u64::try_from(trial_origin.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let accepted = result.as_ref().ok().copied();
    serde_json::json!({
        "requested_samples": wave.len(), "accepted_samples": accepted,
        "difference_samples": accepted.map(|count| wave.len() as i64 - count as i64),
        "at_tick": at, "sob": sob, "eob": eob,
        "host_before_ns": host_before_ns, "host_after_ns": host_after_ns,
        "error": result.err().map(|error| error.message),
    })
}

fn correlation_json(result: observations::CorrelationOffset) -> Json {
    serde_json::json!({
        "status": format!("{:?}", result.status), "matched_tick": result.matched_tick,
        "sample_offset": result.sample_offset, "peak": result.peak,
        "second_peak": result.second_peak, "median": result.median,
    })
}

fn safe_pn_iq(n: usize) -> Vec<ezsdr_radio_uhd::Iq> {
    pn(n).into_iter().map(|(i, q)| ezsdr_radio_uhd::iq_from_cf32([i * 0.7, q * 0.7])).collect()
}

/// The cf32 view of device codes, the form the correlation reference takes.
fn cf32s(codes: &[ezsdr_radio_uhd::Iq]) -> Vec<crate::common::Cf32> {
    codes.iter().map(|code| ezsdr_radio_uhd::cf32_from_iq(*code)).collect()
}

fn restore_raw_probe(device: &dyn Device) -> Json {
    let mut errors = Vec::new();
    if let Err(error) = device.rx_stop(0) {
        errors.push(format!("rx_stop: {}", error.message));
    }
    let drain = drain_without_clock(device, Wall::from_millis(10), Wall::from_millis(300));
    device.rx_close(0);
    device.tx_close(0);
    let mut applied = Vec::new();
    for (dir, antenna) in [(Dir::Rx, "RX2"), (Dir::Tx, "TX/RX")] {
        for chan in 0..device.channels(dir).unwrap() {
            let settings = Settings { rate: Some(1e6), freq: Some(1e9), gain: Some(0.0), antenna: Some(antenna.to_owned()) };
            match device.apply(dir, chan, &settings) {
                Ok(readback) => {
                    applied.push(serde_json::json!({ "direction": dir.name(), "channel": chan, "rate": readback.rate, "freq": readback.freq, "gain": readback.gain, "antenna": readback.antenna }))
                }
                Err(error) => errors.push(format!("{} channel {chan}: {}", dir.name(), error.message)),
            }
        }
    }
    serde_json::json!({ "rx_stopped": true, "rx_drain": drain, "tx_streamer_closed": true, "applied": applied, "errors": errors })
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_h1_late_multi_packet_burst() {
    // H1 compares a single timed send with later untimed sends after its first packet is late.
    let device = raw();
    raw_rx(&*device, 1e6, 1e9);
    raw_tx(&*device, 1e6, 1e9);
    let wave = tone_1msps(20_000);
    assert!(
        wave.iter().all(|sample| {
            let [re, im] = ezsdr_radio_uhd::cf32_from_iq(*sample);
            f64::from(re).hypot(f64::from(im)) <= 0.5
        }),
        "bench RF safety"
    );
    let mut trials = Vec::new();
    for mode in ["all_timed", "timed_head_untimed_tail"] {
        for late_ms in [1i64, 5, 10] {
            for trial in 0..3 {
                let trial_origin = Instant::now();
                let host_before = Instant::now();
                let device_time_host_before_ns = u64::try_from(host_before.duration_since(trial_origin).as_nanos()).unwrap_or(u64::MAX);
                let d0 = device.time_now().unwrap();
                let host_after = Instant::now();
                let device_time_host_after_ns = u64::try_from(host_after.duration_since(trial_origin).as_nanos()).unwrap_or(u64::MAX);
                let rx_start = d0 + 20 * TICKS_PER_MS;
                let send_reference = d0 + 70 * TICKS_PER_MS;
                let tx_at = send_reference - late_ms * TICKS_PER_MS;
                let rx_start_before = u64::try_from(trial_origin.elapsed().as_nanos()).unwrap_or(u64::MAX);
                let rx_start_result = device.rx_start(0, rx_start);
                let rx_start_after = u64::try_from(trial_origin.elapsed().as_nanos()).unwrap_or(u64::MAX);
                wait_until_host(host_after + ticks_for_wall(send_reference - d0, device.master_clock_rate()));
                let send_host_ns = u64::try_from(trial_origin.elapsed().as_nanos()).unwrap_or(u64::MAX);
                let mut sends = Vec::new();
                if mode == "all_timed" {
                    sends.push(raw_send_row(&*device, &wave, Some(tx_at), true, true, trial_origin));
                } else {
                    sends.push(raw_send_row(&*device, &wave[..500], Some(tx_at), true, false, trial_origin));
                    let rest = &wave[500..];
                    let chunks: Vec<_> = rest.chunks(5_000).collect();
                    for (index, chunk) in chunks.iter().enumerate() {
                        sends.push(raw_send_row(&*device, chunk, None, false, index + 1 == chunks.len(), trial_origin));
                    }
                }
                let received = read_until_tick_without_clock(&*device, d0 + 110 * TICKS_PER_MS, 200, Wall::from_millis(500));
                let intervals = observations::heard_intervals(&received.samples, 200, SIGNAL_THRESHOLD, LOOPBACK_DELAY_SAMPLES);
                let reports = raw_report_rows(&*device, Wall::from_secs(1));
                device.rx_stop(0).unwrap_or_else(|error| println!("H1 rx_stop: {}", error.message));
                let drain = drain_without_clock(&*device, Wall::from_millis(10), Wall::from_millis(300));
                trials.push(serde_json::json!({
                    "mode": mode, "late_ms_from_pretrial_device_read_inferred": late_ms, "trial": trial,
                    "d0_tick": d0, "device_time_read_host_before_ns": device_time_host_before_ns,
                    "device_time_read_host_after_ns": device_time_host_after_ns,
                    "rx_start_tick": rx_start, "rx_start_host_before_ns": rx_start_before,
                    "rx_start_host_after_ns": rx_start_after, "rx_start_error": rx_start_result.err().map(|error| error.message),
                    "tx_reference_tick": send_reference, "requested_tx_tick": tx_at,
                    "send_host_ns_after_reference_wait": send_host_ns, "sends": sends,
                    "reports": reports, "report_counts": observations::count_report_codes(&reports),
                    "heard_intervals": intervals.iter().map(|interval| serde_json::json!({
                        "first_tick": interval.first_tick, "last_tick": interval.last_tick, "samples": interval.samples,
                    })).collect::<Vec<_>>(), "signal_amplitude_threshold": SIGNAL_THRESHOLD,
                    "received_blocks": received.blocks, "receive_other": received.other, "drain": drain,
                }));
            }
        }
    }
    let cleanup = restore_raw_probe(&*device);
    println!("H1 late multi-packet burst: {} trials", trials.len());
    measurement::push_raw_observation(
        "hw_h1_late_multi_packet_burst",
        18,
        serde_json::json!({
            "trials": trials, "loopback_delay_samples": LOOPBACK_DELAY_SAMPLES,
            "amplitude_threshold": SIGNAL_THRESHOLD, "cleanup": cleanup,
            "timing_note": "Each trial reads device time once; requested lateness is inferred from that read and the host wait, not re-read from the device.",
        }),
    );
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_mt3_c1_chunked_late_burst() {
    // Cell C1 (maintenance table 3; `common::mt3`, rehearsed on the FakeDevice by `mt3_c1_rehearsal_...`): the Module's chunk shape, every send timed with its
    // first sample's time (SOB on the first, EOB on the last), the first sample timed `mt3::LATE_MS` before the host's reference instant, so the first send is at
    // least that late (the verdict also needs the last chunk handed at least 1 ms before its own time). The X310 should drop the whole device burst: TimeErrors,
    // no BurstAck, nothing heard. Each trial first sends and hears an on-time control burst, so that silence in the late burst's interval means something
    // (INFERRED until this runs: the chunked shape, 10 MS/s, board #2, the tone detector's thresholds at 10 MS/s). Transmits on slot A only, at 1 GHz, 0 dB, a
    // 100 kHz tone, into the 30 dB loopback; the owner confirms the attenuator before every run (bench.md). INCONCLUSIVE fails the test as FAIL does: read
    // the `VERDICT` and `MT3 C1 trace` lines. The device's whole life is bounded to 15 min: a bound that passes writes `EZSDR-INFRA:` and aborts (a hang).
    bounded(Wall::from_secs(900), "hw_mt3_c1_chunked_late_burst", || {
        let device = raw();
        pin_slot_a(&*device);
        assert_eq!(d9_channel(), 0, "C1 transmits on slot A only (channel 0)");
        let failures: Vec<String> = mt3::C1_RATES.iter().filter_map(|&rate| mt3::report_cell(&*device, "C1", mt3::Shape::c1(rate), mt3::C1_TRIALS, false)).collect();
        assert!(failures.is_empty(), "C1: {failures:?}");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_mt3_c2_chunked_late_burst_high_rates() {
    // Cell C2 (maintenance table 3): C1's trial with a 20 ms burst, transmitted at 100 and 200 MS/s and received at 10 MS/s (the tone detector keeps C1's window and
    // threshold; `apply` reads both rates back, and a rate that is not the requested one makes the trial INCONCLUSIVE). Also prints every late report's tick, the gaps and the modal
    // gap (`MT3 C2 gaps`; an observation, never a verdict term). Slot A only, 1 GHz, 0 dB, a 100 kHz tone, into the 30 dB loopback; the owner confirms the attenuator before every
    // run, and board #2 is the same test there. INCONCLUSIVE fails the test as FAIL does. Bounded to 15 min: a bound that passes writes `EZSDR-INFRA:` and aborts (a hang).
    bounded(Wall::from_secs(900), "hw_mt3_c2_chunked_late_burst_high_rates", || {
        let device = raw();
        pin_slot_a(&*device);
        assert_eq!(d9_channel(), 0, "C2 transmits on slot A only (channel 0)");
        let failures: Vec<String> = mt3::C2_RATES.iter().filter_map(|&rate| mt3::report_cell(&*device, "C2", mt3::Shape::c2(rate, mt3::C2_RX_RATE), mt3::C1_TRIALS, true)).collect();
        assert!(failures.is_empty(), "C2: {failures:?}");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_mt3_c3_short_first_send() {
    // Cell C3 (maintenance table 3): C1's trial with a 20 ms burst whose late copy's first send is `mt3::C3_HEAD` (32) samples, UR-22's minimum first send, at 1 and 10 MS/s: does
    // the DUC's short first output packet change the drop? Also prints the late reports' gaps and the partial span against S x per (`MT3 C3 gaps`; the overhead the fake's
    // `2 x packets` pad stands for; an observation, never a verdict term). Slot A only, 1 GHz, 0 dB, a 100 kHz tone, into the 30 dB loopback; the owner confirms the attenuator
    // before every run. INCONCLUSIVE fails the test as FAIL does. Bounded to 15 min.
    bounded(Wall::from_secs(900), "hw_mt3_c3_short_first_send", || {
        let device = raw();
        pin_slot_a(&*device);
        assert_eq!(d9_channel(), 0, "C3 transmits on slot A only (channel 0)");
        let failures: Vec<String> = mt3::C3_RATES.iter().filter_map(|&rate| mt3::report_cell(&*device, "C3", mt3::Shape::c3(rate), mt3::C1_TRIALS, true)).collect();
        assert!(failures.is_empty(), "C3: {failures:?}");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_mt3_c4_cascade_boundary() {
    // Cell C4 (maintenance table 3, UR-33, Fable M3): does the X310 end a drain no later than the fake's limit? A is C1's late burst (20 ms, its first sample 1 ms late); `t0` is the tick of
    // its first TimeError (the radio's time check of A's first packet); B, one timed burst of one chunk, is handed at once and timed at `t0 + S x per + delta`. `delta` is swept over
    // a fixed grid (coarse -20, -10, 50, 100 us, fine 0 to 30 us in 1 us steps, the fake's own limit and 20 us past it), ten trials each, at 1 and 10 MS/s. A trial is valid only
    // if A's sends were handed at least 1 ms before the drain reached them and B 2 ms before its end (INFERRED margin). FAIL if B is dropped at or past the fake's limit plus the
    // comparison's uncertainty; the deltas below it are the device's own boundary (`MT3 C4 boundary`). Transmit only. Slot A only, 1 GHz, 0 dB, into the 30 dB loopback; the owner
    // confirms the attenuator before every run. INCONCLUSIVE fails the test as FAIL does. Bounded to 15 min.
    bounded(Wall::from_secs(900), "hw_mt3_c4_cascade_boundary", || {
        let device = raw();
        pin_slot_a(&*device);
        assert_eq!(d9_channel(), 0, "C4 transmits on slot A only (channel 0)");
        let failures: Vec<String> = common::mt3_cascade::C4_RATES
            .iter()
            .filter_map(|&rate| common::mt3_cascade::report_sweep(&*device, rate, &common::mt3_cascade::planned_grid(rate), common::mt3_cascade::C4_TRIALS).1)
            .collect();
        assert!(failures.is_empty(), "C4: {failures:?}");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_mt3_c5_two_channel_late_start() {
    // Cell C5 (maintenance table 3, Fable m1): can one channel of a two-channel burst play alone? One two-channel stream on slots A and B (receive on both), C1's trial: an on-time control, then a
    // burst of 20 ms at 1 MS/s whose first sample is timed at the host's reference instant plus a delta. The clear cell (1 ms before it) must drop on both channels (C1's verdict per channel); the
    // marginal grid (`mt3_two::DELTAS_US`, 0 to 1 500 us, ten trials each) must straddle the transition, which the host's control-call latency decides. A SPLIT (one channel played,
    // the other dropped) FAILS the test: it is a device fact for the contract review (RM-11), not a tool defect. INCONCLUSIVE (no transition, too few decided trials, a clear cell that is not PASS)
    // fails it too. TRANSMITS ON SLOT B TOO: it runs only through `two_channel_gate` (an OBX or UBX in both slots and `EZSDR_SLOT_B_ATTENUATOR_CONFIRMED=1`, set only after the owner confirmed slot B's
    // TX/RX -> attenuator -> RX2); otherwise it prints `MT3 C5 NOT RUNNABLE` and transmits nothing. Bounded to 15 min.
    bounded(Wall::from_secs(900), "hw_mt3_c5_two_channel_late_start", || {
        use common::bench1115::{SLOT_B_CONFIRMED, two_channel_gate};
        let device = raw();
        pin_slot_a(&*device);
        assert_eq!(d9_channel(), 0, "C5 opens both slots itself (channels 0 and 1): EZSDR_D9_CHANNEL stays unset");
        let front_ends: Vec<Option<String>> = (0..device.channels(Dir::Tx).unwrap().min(2)).map(|channel| device.front_end(Dir::Tx, channel).ok()).collect();
        let confirmed = std::env::var(SLOT_B_CONFIRMED).is_ok_and(|value| value == "1");
        let gate = two_channel_gate(&front_ends, confirmed).and_then(|()| if device.channels(Dir::Rx).unwrap() >= 2 { Ok(()) } else { Err("the receive side has fewer than two channels".to_owned()) });
        if let Err(reason) = gate {
            println!("MT3 C5 NOT RUNNABLE: {reason}");
            panic!("C5 is not runnable (INCONCLUSIVE, nothing was transmitted): {reason}");
        }
        let (_, reading) = common::mt3_two::report_c5(&*device, &common::mt3_two::DELTAS_US, common::mt3_two::C5_TRIALS);
        assert!(matches!(reading, Verdict::Pass(_)), "C5: {reading:?}");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_mt3_c6_held_tail_starves() {
    // Cell C6 (maintenance table 3, Fable M2): a 20 ms burst whose head (its first S - 1 samples, the Module's chunks, no EOB) is on time and whose close is the Module's (the held tail and
    // a zero, EOB, timed at the tail's instant, SOB false) handed once the device time is 1 ms past that instant, so the device runs dry first. Expected: an Underflow where the head ended,
    // then a TimeError, no BurstAck (R3/R4: INFERRED from the FPGA source until this runs). 1 and 10 MS/s, ten trials each. Transmit only (no receive). Slot A only, 1 GHz, 0 dB, into the
    // 30 dB loopback; the owner confirms the attenuator before every run. INCONCLUSIVE fails the test as FAIL does. Bounded to 15 min.
    bounded(Wall::from_secs(900), "hw_mt3_c6_held_tail_starves", || {
        let device = raw();
        pin_slot_a(&*device);
        assert_eq!(d9_channel(), 0, "C6 transmits on slot A only (channel 0)");
        let failures: Vec<String> = common::mt3_tail::C6_RATES.iter().filter_map(|&rate| common::mt3_tail::report_tail_cell(&*device, rate, common::mt3_tail::C6_TRIALS)).collect();
        assert!(failures.is_empty(), "C6: {failures:?}");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_h2_underflow_mid_burst() {
    // H2 starves an open burst, then resumes with untimed PN samples and records their alignment.
    let device = raw();
    raw_rx(&*device, 1e6, 1e9);
    raw_tx(&*device, 1e6, 1e9);
    let wave = safe_pn_iq(20_000);
    assert!(
        wave.iter().all(|sample| {
            let [re, im] = ezsdr_radio_uhd::cf32_from_iq(*sample);
            f64::from(re).hypot(f64::from(im)) <= 0.5
        }),
        "bench RF safety"
    );
    let head = &wave[..10_000];
    let tail = &wave[10_000..];
    let per_sample = 200;
    let mut observed_underflow = Vec::new();
    let mut no_underflow = Vec::new();
    for trial in 0..3 {
        let _ = drain_without_clock(&*device, Wall::from_millis(10), Wall::from_millis(300));
        let trial_origin = Instant::now();
        let host_before = Instant::now();
        let device_time_host_before_ns = u64::try_from(host_before.duration_since(trial_origin).as_nanos()).unwrap_or(u64::MAX);
        let d0 = device.time_now().unwrap();
        let host_after = Instant::now();
        let device_time_host_after_ns = u64::try_from(host_after.duration_since(trial_origin).as_nanos()).unwrap_or(u64::MAX);
        let rx_start = d0 + 60 * TICKS_PER_MS;
        let tx_start = d0 + 80 * TICKS_PER_MS;
        let tail_send_tick = tx_start + 20 * TICKS_PER_MS;
        let rx_started = device.rx_start(0, rx_start);
        let head_send = raw_send_row(&*device, head, Some(tx_start), true, false, trial_origin);
        wait_until_host(host_after + ticks_for_wall(tail_send_tick - d0, device.master_clock_rate()));
        let tail_send_host_ns = u64::try_from(trial_origin.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let tail_send = raw_send_row(&*device, tail, None, false, true, trial_origin);
        let received = read_until_tick_without_clock(&*device, d0 + 135 * TICKS_PER_MS, per_sample, Wall::from_millis(700));
        let reports = raw_report_rows(&*device, Wall::from_secs(1));
        let report_counts = observations::count_report_codes(&reports);
        let underflow = report_counts.contains_key("Underflow") || report_counts.contains_key("UnderflowInPacket");
        let expected_head = tx_start + LOOPBACK_DELAY_SAMPLES * per_sample;
        let expected_tail = tx_start + 10 * TICKS_PER_MS + LOOPBACK_DELAY_SAMPLES * per_sample;
        let head_match = observations::correlation_offset(&received.samples, &cf32s(&head[..1_024]), expected_head, per_sample, 20_000);
        let tail_match = observations::correlation_offset(&received.samples, &cf32s(&tail[..1_024]), expected_tail, per_sample, 30_000);
        let row = serde_json::json!({
            "trial": trial, "d0_tick": d0,
            "device_time_read_host_before_ns": device_time_host_before_ns,
            "device_time_read_host_after_ns": device_time_host_after_ns,
            "rx_start_tick": rx_start, "rx_start_error": rx_started.err().map(|error| error.message),
            "tx_start_tick": tx_start, "planned_head_end_tick": tx_start + 10 * TICKS_PER_MS,
            "starvation_after_head_end_ms": 10, "tail_send_inferred_tick": tail_send_tick,
            "tail_send_host_ns": tail_send_host_ns, "sends": [head_send, tail_send],
            "underflow_observed": underflow, "reports": reports, "report_counts": report_counts,
            "underflow_report_ticks": reports.iter().filter(|r| matches!(r["code"].as_str(), Some("Underflow" | "UnderflowInPacket"))).map(|r| r["tick"].clone()).collect::<Vec<_>>(),
            "head_correlation": correlation_json(head_match), "tail_correlation": correlation_json(tail_match),
            "tail_heard_tick_source_axis": tail_match.matched_tick.map(|tick| tick - LOOPBACK_DELAY_SAMPLES * per_sample),
            "tail_offset_samples": tail_match.sample_offset, "tail_heard": tail_match.status == observations::CorrelationStatus::Found,
            "loopback_delay_samples": LOOPBACK_DELAY_SAMPLES,
            "received_blocks": received.blocks, "receive_other": received.other,
        });
        if underflow {
            observed_underflow.push(row);
        } else {
            no_underflow.push(row);
        }
        device.rx_stop(0).unwrap_or_else(|error| println!("H2 rx_stop: {}", error.message));
        let _ = drain_without_clock(&*device, Wall::from_millis(10), Wall::from_millis(300));
    }
    let cleanup = restore_raw_probe(&*device);
    println!("H2 underflow mid-burst: underflow {}, no underflow {}", observed_underflow.len(), no_underflow.len());
    measurement::push_raw_observation(
        "hw_h2_underflow_mid_burst",
        3,
        serde_json::json!({
            "observed_underflow": observed_underflow, "no_underflow_observed": no_underflow,
            "starvation_ms": 10, "cleanup": cleanup,
            "correlation_note": "PN correlation uses a 1,024-sample prefix; ties and weak peaks are recorded as ambiguous or absent.",
        }),
    );
}

fn tx_send_rows_since(probe: &probe_device::ProbeDevice, count: usize) -> Vec<Json> {
    probe.rows().into_iter().filter(|row| row["call"] == "tx_send").skip(count).collect()
}

fn wait_for_tx_eob(probe: &probe_device::ProbeDevice, eob_count: usize, timeout: Wall) -> Option<Json> {
    let deadline = Instant::now() + timeout;
    loop {
        if probe.tx_eob_count() > eob_count {
            return probe.rows().into_iter().filter(|row| row["call"] == "tx_send" && row["eob"].as_bool() == Some(true)).nth(eob_count);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Wall::from_millis(1));
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_txp_b0_send_sizes() {
    // TXP B0 (diagnostic, about 5 s a rate): window/4 limits TX to 2,500 / 12,500 samples at 1 / 5 MS/s;
    // DEFAULT_BLOCK_LEN remains 2,000 for RX. Flushes are left out; closing sends (end of burst) are checked
    // against T2 (at least two samples) and are not counted as payload.
    assert_eq!(ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN, 2_000, "the RX block is still 2,000 samples");
    for (rate, chunk) in [(1e6, 2_500usize), (5e6, 12_500)] {
        let inner = usrp();
        let probe = Arc::new(probe_device::ProbeDevice::new(inner));
        let dir = TempDir::new();
        // Gain 0 dB and the rate are asked at connect (note 47 stage 2).
        let profile = bench_profile(&*probe, &dir, serde_json::json!({}), bench_envelope_at(&*probe, rate), true);
        let initial = with_initial(
            rx0_tx0(&profile),
            &[("radio.tx.c0.gain_db", ezsdr_kernel::spec::Scalar::try_from(0.0).unwrap()), ("radio.tx.s0.sample_rate_hz", ezsdr_kernel::spec::Scalar::try_from(rate).unwrap())],
        );
        let run = session_with(&profile, probe.clone(), &initial);
        let outcome = e3::repeat_sizes_case(run, &probe, rate, chunk);
        verdict(&format!("TXP B0 rate {rate} (#78): sizes as the window allows, closing sends of two samples or more, no TIME_ERROR and no TX_UNDERFLOW"), outcome);
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_h5_held_last_sample() {
    // Prebooked adjacent and positive-gap controls, then isolated bursts with no queued successor.
    let inner = usrp();
    let probe = Arc::new(probe_device::ProbeDevice::new(inner));
    let dir = TempDir::new();
    let mut run = tx_session(probe.clone(), &dir);
    let wave: Vec<_> = pn(100).into_iter().map(|(re, im)| (re * 0.7, im * 0.7)).collect();
    assert!(wave.iter().all(|(re, im)| f64::from(*re).hypot(f64::from(*im)) <= 0.5), "bench RF safety");
    let (bytes, _) = waveform_of(&wave);
    let mut cases = Vec::new();
    let mut case_ranges = Vec::new();
    for (name, gap_samples) in [("adjacent_control", 0i64), ("positive_gap", 3_000i64)] {
        let base = tx_at(&run, ms(1_000));
        let first_tick = base.ticks_in(base.domain()).unwrap();
        let interval = 100 + gap_samples;
        let end_tick = first_tick + 199 * interval + 100;
        let tx_send_baseline = probe.count("tx_send");
        case_ranges.push((base.domain(), first_tick, end_tick));
        let mut submits = Vec::new();
        for index in 0..200i64 {
            let at = TimePoint::new(base.domain(), base.ticks_in(base.domain()).unwrap() + index * interval);
            let host_before_ns = probe.host_ns();
            let entry = run.submit(verb("send", resource("radio/tx/s0"), Some(at), &[]), Some(&bytes)).unwrap();
            let host_after_ns = probe.host_ns();
            submits.push(serde_json::json!({
                "index": index, "requested_start": at, "entry_time": entry.time,
                "host_before_ns": host_before_ns, "host_after_ns": host_after_ns,
                "outcome": entry.outcome,
            }));
        }
        wait(&mut run, ms(2_000));
        cases.push(serde_json::json!({
            "name": name, "rate_hz": 1e6, "bursts_requested": 200, "samples_per_burst": 100,
            "gap_samples": gap_samples, "first_requested_start_tick": first_tick,
            "end_tick_exclusive": end_tick, "next_bursts_prebooked": true, "submit_entries": submits,
            "tx_send_records": tx_send_rows_since(&probe, tx_send_baseline),
        }));
    }

    let mut deadline_submits = Vec::new();
    let mut deadline_start_ticks = Vec::new();
    let tx_send_baseline = probe.count("tx_send");
    let mut termination_reason = "all_bursts_submitted";
    for index in 0..200i64 {
        let at = tx_at(&run, ms(15));
        let start_tick = at.ticks_in(at.domain()).unwrap();
        let previous_tick = deadline_start_ticks.last().copied();
        let tx_eob_baseline_for_burst = probe.tx_eob_count();
        let host_before_ns = probe.host_ns();
        let entry = run.submit(verb("send", resource("radio/tx/s0"), Some(at), &[]), Some(&bytes)).unwrap();
        let host_after_ns = probe.host_ns();
        deadline_start_ticks.push(start_tick);
        wait(&mut run, ms(17));
        let eob = wait_for_tx_eob(&probe, tx_eob_baseline_for_burst, Wall::from_secs(1));
        let accepted_eob = eob.as_ref().is_some_and(probe_device::successful_tx_eob);
        let closure_status = match eob.as_ref() {
            None => "not_observed",
            Some(_) if accepted_eob => "accepted",
            Some(_) => "incomplete",
        };
        deadline_submits.push(serde_json::json!({
            "index": index, "requested_start": at, "entry_time": entry.time,
            "host_before_ns": host_before_ns, "host_after_ns": host_after_ns, "outcome": entry.outcome,
            "requested_gap_after_previous_samples": previous_tick.map(|previous| start_tick - previous - 100),
            "accepted_eob_before_next_submit": accepted_eob, "closure_status": closure_status,
            "incomplete_closure": if closure_status == "incomplete" { eob.clone() } else { None }, "eob_record": eob,
        }));
        if deadline_submits.last().unwrap()["accepted_eob_before_next_submit"] != true {
            termination_reason = "accepted_eob_not_observed";
            break;
        }
    }
    let first_deadline_tick = deadline_start_ticks.first().copied().unwrap_or(0);
    let end_deadline_tick = deadline_start_ticks.last().copied().unwrap_or(first_deadline_tick) + 100;
    case_ranges.push((tx_at(&run, ms(15)).domain(), first_deadline_tick, end_deadline_tick));
    let incomplete_closures: Vec<_> = deadline_submits.iter().filter(|submit| submit["closure_status"] == "incomplete").cloned().collect();
    cases.push(serde_json::json!({
        "name": "positive_gap_deadline", "rate_hz": 1e6,
        "bursts_requested": 200, "bursts_submitted": deadline_submits.len(), "samples_per_burst": 100,
        "first_requested_start_tick": first_deadline_tick, "end_tick_exclusive": end_deadline_tick,
        "next_burst_submitted_only_after_prior_accepted_eob": true,
        "termination_reason": termination_reason, "incomplete_closures": incomplete_closures,
        "submit_entries": deadline_submits,
        "tx_send_records": tx_send_rows_since(&probe, tx_send_baseline),
    }));

    let manifest = run.finish();
    let burst_records = bursts(&manifest);
    for (case, (domain, first, end)) in cases.iter_mut().zip(case_ranges) {
        let records: Vec<_> = burst_records
            .iter()
            .filter(|record| record.requested_target.unwrap_or(record.target).ticks_in(domain).is_ok_and(|tick| (first..end).contains(&tick)))
            .map(|record| serde_json::to_value(record).unwrap())
            .collect();
        case["burst_record_count"] = serde_json::json!(records.len());
        case["burst_records"] = Json::Array(records);
    }
    let async_reports = section(&manifest, "async").clone();
    let events: Vec<_> = ["radio.TIME_ERROR", "radio.TX_UNDERFLOW"]
        .into_iter()
        .flat_map(|kind| events_of(&manifest, kind).into_iter().map(move |event| serde_json::json!({ "kind": kind, "time": event.time, "payload": event.payload })))
        .collect();
    let event_counts = serde_json::json!({
        "radio.TIME_ERROR": events.iter().filter(|event| event["kind"] == "radio.TIME_ERROR").count(),
        "radio.TX_UNDERFLOW": events.iter().filter(|event| event["kind"] == "radio.TX_UNDERFLOW").count(),
    });
    let cleanup = restore_raw_probe(&*probe);
    println!(
        "H5 held-last-sample observation: {} submits, {} burst records",
        cases.iter().map(|case| case["bursts_submitted"].as_u64().unwrap_or_else(|| case["bursts_requested"].as_u64().unwrap_or(0))).sum::<u64>(),
        section(&manifest, "bursts").as_array().map_or(0, Vec::len)
    );
    measurement::push_raw_observation(
        "hw_h5_held_last_sample",
        600,
        serde_json::json!({
            "cases": cases, "all_burst_records": section(&manifest, "bursts"),
            "termination": manifest.termination.clone(),
            "async": async_reports, "async_report_counts": observations::count_report_codes(&async_reports.as_array().cloned().unwrap_or_default()),
            "events": events, "event_counts": event_counts, "rejected": section(&manifest, "rejected"),
            "timing": section(&manifest, "timing"), "cleanup": cleanup,
            "note": "Observation from an unladen bench with TX recording instrumentation; recorder overhead was not measured, so this is not a measurement of the held-sample deadline (INFERRED).",
        }),
    );
    let faults = iii::faults_verdict(&[("held-sample run", iii::run_faults(&manifest), 0)]);
    let outcome = match faults {
        Verdict::Pass(_) if termination_reason != "all_bursts_submitted" => Verdict::Inconclusive(format!("the deadline run stopped early ({termination_reason}): it shows no closure")),
        other => other,
    };
    verdict("H5 held last sample (UR-22, #78): no TIME_ERROR and no TX_UNDERFLOW in the prebooked and deadline runs", outcome);
}

fn session_event_rows(manifest: &ezsdr_kernel::manifest::Manifest, kind: &str) -> Vec<Json> {
    events_of(manifest, kind).into_iter().map(|event| serde_json::json!({ "time": event.time, "payload": event.payload })).collect()
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_56_stop_between_starts() {
    // #56: a Stop of the receive stream that lands between a start's request e1 and its first segment e2. The stream is asked for
    // at 2 MS/s at connect; a first Stop, then `start_rx` (e1 is its request, e2 the origin of the segment it opens), then a second
    // Stop about 10 ms later (note 47 stage 2: the old probe changed the rate at Run time and stopped between that change's two starts).
    let mut trials = Vec::new();
    for trial in 0..3 {
        let inner = usrp();
        let probe = Arc::new(probe_device::ProbeDevice::new(inner));
        let dir = TempDir::new();
        let profile = bench_profile(&*probe, &dir, serde_json::json!({}), serde_json::json!({}), true);
        let initial = with_initial(rx0(&profile), &[("radio.rx.s0.sample_rate_hz", ezsdr_kernel::spec::Scalar::try_from(2e6).unwrap())]);
        let mut run = session_with(&profile, probe.clone(), &initial);
        past_t0(&mut run, ms(100));
        let first_stop = run.submit(ezsdr_kernel::session::SessionAction::Stop { target: Some(resource("radio/rx/s0")) }, None).unwrap();
        wait(&mut run, ms(20));
        let start_entry = run.submit(verb("start_rx", resource("radio/rx/s0"), None, &[]), None).unwrap();
        wait(&mut run, ms(10));
        let stop_host_before_ns = probe.host_ns();
        let stop_entry = run.submit(ezsdr_kernel::session::SessionAction::Stop { target: Some(resource("radio/rx/s0")) }, None).unwrap();
        let stop_host_after_ns = probe.host_ns();
        wait(&mut run, ms(120));
        let device_drain = probe.drain_without_reader(0, 2_000, Wall::from_millis(10), Wall::from_millis(100));
        let recovery_start_baseline = probe.count("rx_start");
        let recovery_entry = run.submit(verb("start_rx", resource("radio/rx/s0"), None, &[]), None).unwrap();
        let recovery_device_start_and_sample = wait_for_rx_start_and_sample(&probe, recovery_start_baseline, Wall::from_secs(2));
        let capture_entry = recovery_device_start_and_sample.as_ref().map(|_| {
            let capture_at = after_ticks(&run, ms(60));
            let entry = run.submit(verb("capture", output("rec"), Some(capture_at), &[("sink.capture_samples", ezsdr_kernel::spec::Value::from(20_000))]), None).unwrap();
            let horizon = after_ticks(&run, ms(3_000));
            let _ = run.wait_for(&[kind("sink.CAPTURE_WRITTEN")], 0, horizon);
            wait(&mut run, ms(100));
            entry
        });
        let manifest = run.finish();
        let timing = section(&manifest, "timing").as_array().cloned().unwrap_or_default();
        let e1 = start_entry.time.ticks_in(start_entry.time.domain()).ok();
        let recovery_tick = recovery_entry.time.ticks_in(recovery_entry.time.domain()).ok();
        let start_segment = timing
            .iter()
            .find(|row| row["what"] == "rx_segment" && e1.zip(recovery_tick).is_some_and(|(e, recovery)| row["origin"].as_i64().is_some_and(|origin| origin >= e && origin < recovery)))
            .cloned();
        let e2 = start_segment.as_ref().and_then(|row| row["origin"].as_i64());
        let stop_tick = stop_entry.time.ticks_in(stop_entry.time.domain()).ok();
        let nominal_placement = match (e1, e2, stop_tick) {
            (Some(e1), Some(e2), Some(stop)) if stop > e1 && stop < e2 => "between_e1_e2",
            (Some(e1), Some(_), Some(stop)) if stop <= e1 => "at_or_before_e1",
            (Some(_), Some(_), Some(_)) => "at_or_after_e2",
            _ => "not_classifiable_from_recorded_segment",
        };
        let device_rows = probe.rows();
        let rx_calls: Vec<_> = device_rows.iter().filter(|row| matches!(row["call"].as_str(), Some("rx_start" | "rx_stop" | "rx_recv" | "device_drain"))).cloned().collect();
        let restart = rx_calls.iter().find(|row| row["call"] == "rx_start" && row["at"].as_i64() == e2).cloned();
        let stop_rx_call = rx_calls.iter().find(|row| row["call"] == "rx_stop" && row["host_before_ns"].as_u64().is_some_and(|time| time >= stop_host_before_ns)).cloned();
        let device_order = match (&stop_rx_call, &restart) {
            (Some(stop), Some(start)) => match (stop["host_after_ns"].as_u64(), start["host_before_ns"].as_u64()) {
                (Some(stopped), Some(started)) if stopped <= started => "rx_stop_before_restart_rx_start",
                (Some(_), Some(_)) => "host_call_intervals_overlap",
                _ => "host_call_times_missing",
            },
            (None, Some(_)) => "rx_stop_after_stop_submit_not_observed",
            (Some(_), None) => "restart_rx_start_not_observed",
            (None, None) => "neither_call_observed",
        };
        let capture = manifest
            .artifacts
            .iter()
            .find(|(name, _)| name.as_str() == "rec")
            .and_then(|(_, artifacts)| artifacts.first())
            .map(|artifact| serde_json::json!({ "continuity": artifact.continuity, "uri": artifact.uri }));
        let cleanup = restore_raw_probe(&*probe);
        trials.push(serde_json::json!({
            "trial": trial, "first_stop": serde_json::to_value(&first_stop).unwrap(), "start_rx": serde_json::to_value(&start_entry).unwrap(),
            "e1_tick": e1, "e2_tick": e2, "stop_placement_nominal": nominal_placement,
            "stop_submit": serde_json::to_value(&stop_entry).unwrap(),
            "stop_host_before_ns": stop_host_before_ns, "stop_host_after_ns": stop_host_after_ns,
            "recovery_start_rx": serde_json::to_value(&recovery_entry).unwrap(),
            "recovery_device_start_and_sample": recovery_device_start_and_sample,
            "recovery_capture": capture_entry.as_ref().map(|entry| serde_json::to_value(entry).unwrap()),
            "device_call_order": {
                "first_rx_stop_after_stop_submit": stop_rx_call,
                "restart_rx_start": restart,
                "ordering": device_order,
            },
            "timing": timing.iter().filter(|row| matches!(row["what"].as_str(), Some("rx_stop_untimed" | "rx_segment" | "stop"))).cloned().collect::<Vec<_>>(),
            "device_rx_calls": rx_calls, "device_level_drain": device_drain,
            "capture_written": capture.is_some(), "capture": capture, "async": section(&manifest, "async"), "rejected": section(&manifest, "rejected"),
            "command_rejected_events": session_event_rows(&manifest, "radio.COMMAND_REJECTED"),
            "time_error_events": session_event_rows(&manifest, "radio.TIME_ERROR"),
            "cleanup": cleanup,
        }));
    }
    println!("#56 Stop between starts: {} trials", trials.len());
    measurement::push_raw_observation("hw_56_stop_between_starts", 3, serde_json::json!({ "trials": trials }));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_56_stop_lag() {
    let inner = usrp();
    let probe = Arc::new(probe_device::ProbeDevice::new(inner));
    let dir = TempDir::new();
    let mut run = session(&bench_profile(&*probe, &dir, serde_json::json!({}), serde_json::json!({}), true), probe.clone());
    past_t0(&mut run, ms(100));
    wait(&mut run, ms(60));
    let initial_receive = wait_for_rx_start_and_sample(&probe, 0, Wall::from_secs(2));
    let mut trials = Vec::new();
    let mut not_counted = Vec::new();
    if initial_receive.is_some() {
        for trial in 0..20 {
            let stop_baseline = probe.count("rx_stop");
            let host_before_ns = probe.host_ns();
            let entry = run.submit(ezsdr_kernel::session::SessionAction::Stop { target: Some(resource("radio/rx/s0")) }, None).unwrap();
            let host_after_ns = probe.host_ns();
            let deadline = Instant::now() + Wall::from_secs(1);
            while probe.count("rx_stop") == stop_baseline && Instant::now() < deadline {
                std::thread::sleep(Wall::from_millis(1));
            }
            let rows = probe.rows();
            let stop_call = rows.iter().filter(|row| row["call"] == "rx_stop").nth(stop_baseline).cloned();
            let call_before = stop_call.as_ref().and_then(|row| row["host_before_ns"].as_u64());
            let call_after = stop_call.as_ref().and_then(|row| row["host_after_ns"].as_u64());
            let enable_baseline = probe.count("rx_start");
            let recovery_host_before_ns = probe.host_ns();
            let enable = run.submit(verb("start_rx", resource("radio/rx/s0"), None, &[]), None).unwrap();
            let recovery = wait_for_rx_start_and_sample(&probe, enable_baseline, Wall::from_secs(2));
            let row = serde_json::json!({
                "trial": trial, "stop_submit": serde_json::to_value(&entry).unwrap(),
                "stop_submit_host_before_ns": host_before_ns, "stop_submit_host_after_ns": host_after_ns,
                "rx_stop_call": stop_call,
                "submit_to_rx_stop_start_ns": call_before.map(|call| if call >= host_after_ns { i64::try_from(call - host_after_ns).unwrap_or(i64::MAX) } else { -i64::try_from(host_after_ns - call).unwrap_or(i64::MAX) }),
                "submit_to_rx_stop_end_ns": call_after.map(|call| if call >= host_before_ns { i64::try_from(call - host_before_ns).unwrap_or(i64::MAX) } else { -i64::try_from(host_before_ns - call).unwrap_or(i64::MAX) }),
                "re_enable_start_rx": serde_json::to_value(&enable).unwrap(),
                "re_enable_submit_host_before_ns": recovery_host_before_ns,
                "recovery_device_start_and_sample": recovery,
            });
            if stop_call.is_some() && row["recovery_device_start_and_sample"].is_object() {
                trials.push(row);
            } else {
                not_counted.push(row);
            }
            if not_counted.last().is_some_and(|row| row["recovery_device_start_and_sample"].is_null()) {
                break;
            }
        }
    }
    let manifest = run.finish();
    let stop_timing = section(&manifest, "timing").as_array().unwrap().iter().filter(|row| row["what"] == "stop").cloned().collect::<Vec<_>>();
    let device_rx_calls: Vec<_> = probe.rows().into_iter().filter(|row| matches!(row["call"].as_str(), Some("rx_start" | "rx_stop" | "rx_recv"))).collect();
    let cleanup = restore_raw_probe(&*probe);
    println!("#56 Stop lag: {} counted Stops, {} not counted", trials.len(), not_counted.len());
    measurement::push_raw_observation(
        "hw_56_stop_lag",
        20,
        serde_json::json!({
            "initial_receive_start_and_sample": initial_receive,
            "trials": trials, "not_counted_trials": not_counted, "provider_stop_timing": stop_timing,
            "device_rx_calls": device_rx_calls,
            "session_log_stop_time_unit": "Run root ticks; rx_stop lag uses the shared host monotonic nanosecond clock.",
            "cleanup": cleanup,
        }),
    );
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_ur17_receive_call_duration() {
    let device = raw();
    let mut conditions = Vec::new();
    for rate in [390_625.0, 1e6, 10e6, 50e6] {
        for request_samples in [2_000usize, 65_536] {
            device.rx_close(0);
            raw_rx(&*device, rate, 1e9);
            let packet_samples = device.rx_packet_samples(0);
            let ticks_per_sample = (device.master_clock_rate() as f64 / rate).round() as i64;
            let now = device.time_now().unwrap();
            let start = (now + 10 * TICKS_PER_MS + ticks_per_sample - 1).div_euclid(ticks_per_sample) * ticks_per_sample;
            device.rx_start(0, start).unwrap();
            let timeout = Wall::from_secs(1);
            let expected_duration_ns = request_samples as f64 / rate * 1e9;
            let mut calls = Vec::new();
            let mut durations = Vec::new();
            let mut sample_counts = std::collections::BTreeMap::<usize, usize>::new();
            for index in 0..200 {
                let begun = Instant::now();
                let result = device.rx_recv(0, request_samples, timeout, false);
                let duration_ns = u64::try_from(begun.elapsed().as_nanos()).unwrap_or(u64::MAX);
                durations.push(duration_ns);
                let (kind, first_tick, last_tick, samples) = match result {
                    ezsdr_radio_uhd::RxRecv::Samples { first_tick, samples } => {
                        let count = samples.first().map_or(0, Vec::len);
                        let last = (count > 0).then_some(first_tick + (count as i64 - 1) * ticks_per_sample);
                        ("samples", Some(first_tick), last, count)
                    }
                    ezsdr_radio_uhd::RxRecv::Overflow { out_of_sequence } => (if out_of_sequence { "sequence_error" } else { "overflow" }, None, None, 0),
                    ezsdr_radio_uhd::RxRecv::LateCommand => ("late_command", None, None, 0),
                    ezsdr_radio_uhd::RxRecv::Alignment => ("alignment", None, None, 0),
                    ezsdr_radio_uhd::RxRecv::BadPacket => ("bad_packet", None, None, 0),
                    ezsdr_radio_uhd::RxRecv::Timeout => ("timeout", None, None, 0),
                    ezsdr_radio_uhd::RxRecv::Failed(_) => ("failed", None, None, 0),
                };
                let error = kind != "samples";
                *sample_counts.entry(samples).or_default() += 1;
                calls.push(serde_json::json!({
                    "index": index,
                    "class": if error { "error" } else if index == 0 { "beginning" } else { "steady" },
                    "rate_hz": rate, "packet_samples": packet_samples,
                    "request_samples": request_samples, "timeout_ns": timeout.as_nanos(),
                    "duration_ns": duration_ns, "expected_block_duration_ns": expected_duration_ns,
                    "duration_minus_block_ns": duration_ns as f64 - expected_duration_ns,
                    "result": kind, "first_tick": first_tick, "last_tick": last_tick,
                    "returned_samples": samples,
                }));
            }
            durations.sort_unstable();
            let summary = serde_json::json!({
                "min_ns": durations.first(), "median_ns": durations.get(durations.len() / 2), "max_ns": durations.last(),
                "returned_sample_count_distribution": sample_counts,
            });
            println!("UR-17 rate {rate} S/s request {request_samples}: {summary}");
            conditions.push(serde_json::json!({
                "rate_hz": rate, "request_samples": request_samples, "packet_samples": packet_samples,
                "calls": calls, "summary": summary,
            }));
            let _ = device.rx_stop(0);
            let _ = drain_without_clock(&*device, Wall::from_millis(10), Wall::from_millis(300));
        }
    }
    let raw_cleanup = restore_raw_probe(&*device);

    let inner = usrp();
    let probe = Arc::new(probe_device::ProbeDevice::new(inner));
    let dir = TempDir::new();
    let selector = serde_json::json!({ "block_len": 65_536 });
    // 50 MS/s is asked at connect; the cut is a Stop while the reader is paused, and `start_rx` makes the pending segment (note 47 stage 2).
    let profile = bench_profile(&*probe, &dir, selector, serde_json::json!({}), true);
    let initial = with_initial(rx0(&profile), &[("radio.rx.s0.sample_rate_hz", ezsdr_kernel::spec::Scalar::try_from(50e6).unwrap())]);
    let mut run = session_with(&profile, probe.clone(), &initial);
    past_t0(&mut run, ms(100));
    wait(&mut run, ms(300));
    probe.pause_reader();
    let before_count = probe.count("rx_recv");
    let pause_host_ns = probe.host_ns();
    let cut_entry = run.submit(ezsdr_kernel::session::SessionAction::Stop { target: Some(resource("radio/rx/s0")) }, None).unwrap();
    let restart_entry = run.submit(verb("start_rx", resource("radio/rx/s0"), None, &[]), None).unwrap();
    std::thread::sleep(Wall::from_millis(300));
    let resume_host_ns = probe.host_ns();
    probe.resume_reader();
    wait(&mut run, ms(300));
    let manifest = run.finish();
    let device_rows = probe.rows();
    let rx_rows: Vec<_> = device_rows.iter().filter(|row| row["call"] == "rx_recv").cloned().collect();
    let cut_observation = serde_json::json!({
        "warmup_rx_calls_at_50msps": before_count,
        "paused_host_ns": pause_host_ns, "resume_host_ns": resume_host_ns,
        "stop_submit": serde_json::to_value(&cut_entry).unwrap(), "start_rx_submit": serde_json::to_value(&restart_entry).unwrap(),
        "timing": section(&manifest, "timing").as_array().unwrap().iter()
            .filter(|row| matches!(row["what"].as_str(), Some("rx_segment" | "rx_stop_untimed"))).cloned().collect::<Vec<_>>(),
        "rx_calls_before": rx_rows.iter().take(before_count).rev().take(5).cloned().collect::<Vec<_>>(),
        "rx_calls_after": rx_rows.iter().skip(before_count).take(20).cloned().collect::<Vec<_>>(),
        "overflow_events": session_event_rows(&manifest, "radio.RX_OVERFLOW"),
        "async": section(&manifest, "async"), "rejected": section(&manifest, "rejected"),
    });
    let session_cleanup = restore_raw_probe(&*probe);
    println!("UR-17 receive-call duration: {} conditions, overrun-near-cut calls {}", conditions.len(), cut_observation["rx_calls_after"].as_array().map_or(0, Vec::len));
    measurement::push_raw_observation(
        "hw_ur17_receive_call_duration",
        1_600,
        serde_json::json!({
            "calls_per_rate_and_length": 200, "conditions": conditions,
            "overrun_near_cut": cut_observation,
            "raw_cleanup": raw_cleanup, "session_cleanup": session_cleanup,
        }),
    );
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_h4_load() {
    let guard = measurement::open_record_guard(|| ezsdr_radio_uhd::open(&args()).expect("the USRP opens"));
    if guard.channels(Dir::Rx).unwrap() == 0 || guard.channels(Dir::Tx).unwrap() == 0 {
        measurement::push_raw_observation(
            "hw_h4_load",
            1,
            serde_json::json!({
                "status": "skipped_no_rx_tx_pair", "rx_channels": guard.channels(Dir::Rx).unwrap(), "tx_channels": guard.channels(Dir::Tx).unwrap(),
            }),
        );
        return;
    }
    let device: Arc<dyn Device> = guard.clone();
    let probe = Arc::new(common::probe_device::ProbeDevice::new(device));
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| measurement::measure_h4_load(probe, measurement::H4_WINDOW_MS)));
    let open_streamers = guard.latch_if_streamers_open("hw_h4_load");
    let group = match outcome {
        Ok(Ok(group)) => group,
        Ok(Err(error)) => panic!("H4 load probe failed: {error}"),
        Err(payload) => std::panic::resume_unwind(payload),
    };
    let condition = group.conditions.into_iter().next().expect("H4 measurement describes its stream condition");
    let row = group.observations.into_iter().next().expect("H4 measurement returns its observation");
    let mut result = Json::Object(row.result.into_iter().collect());
    result["measurement_condition"] = serde_json::to_value(condition).expect("H4 condition serializes");
    result["open_streamers_after_run"] = serde_json::to_value(open_streamers).expect("streamer status serializes");
    measurement::push_raw_observation("hw_h4_load", row.trials, result);
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_measurements_record() {
    let metadata = measurement::process_metadata().expect("all EZSDR_MEASUREMENT_* values are valid before opening the USRP");
    let plan = measurement::MeasurementPlan::process_env().expect("measurement trial counts are valid before opening the USRP");
    measurement::clear_raw_observations();
    // The environment's selector (layout, link speed) is laid over every profile this record opens, raw probes included.
    set_selector_override(metadata.selector.clone());
    // One latch for the record: a failure that makes the handle unsafe to touch ends every later group and probe's device access.
    measurement::install_record_latch(Some(measurement::Latch::new()));
    // Each probe and group runs on its own: an error or a panic is that group's failure, its keys are
    // `unmeasured`, and the record is still written (stage 3c-2c).
    let mut groups = measurement::GroupRun::new(metadata.output.as_deref());
    let raw_probes: [(&str, fn()); 14] = [
        ("hw_b8_raw_device_lead", hw_b8_raw_device_lead),
        ("hw_b8_raw_restart_lead", hw_b8_raw_restart_lead),
        ("hw_b8_raw_in_flight_window", hw_b8_raw_in_flight_window),
        ("hw_b8_raw_burst_gap", hw_b8_raw_burst_gap),
        ("hw_b8_raw_empty_eob_gap", hw_b8_raw_empty_eob_gap),
        ("hw_b8_raw_timed_tune_phase", hw_b8_raw_timed_tune_phase),
        ("hw_b6_delay_by_rate", hw_b6_delay_by_rate),
        ("hw_b8_stop_end", hw_b8_stop_end),
        ("hw_h1_late_multi_packet_burst", hw_h1_late_multi_packet_burst),
        ("hw_h2_underflow_mid_burst", hw_h2_underflow_mid_burst),
        ("hw_h5_held_last_sample", hw_h5_held_last_sample),
        ("hw_56_stop_between_starts", hw_56_stop_between_starts),
        ("hw_56_stop_lag", hw_56_stop_lag),
        ("hw_ur17_receive_call_duration", hw_ur17_receive_call_duration),
    ];
    // The device is opened, described and identified first and closed again, so that no raw probe or group can stop the
    // record from being written; a failure here is recorded, and no record can be assembled.
    let setup = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let device: Arc<dyn Device> = measurement::open_record_guard(|| ezsdr_radio_uhd::open(&args()).expect("the USRP opens"));
        let dir = TempDir::new();
        let doc = bench_profile(&*device, &dir, serde_json::json!({}), bench_envelope(&*device), false);
        let binding = measurement::radio_binding(&doc).expect("the bench profile's radio binding");
        let description = measurement::description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN).expect("the bound X3xx layout");
        let identity = (device.describe(), device.serial().expect("the device's serial before the measurement groups"));
        (binding, description, identity)
    }));
    let (binding, description, (device_description, serial)) = match setup {
        Ok(setup) => setup,
        Err(payload) => {
            let error = measurement::GroupRun::panic_text(payload);
            groups.record_failure("device_setup", error.clone());
            panic!("the device could not be opened and identified, so no record can be assembled (diagnostics in the partial file): {error}");
        }
    };
    measurement::run_raw_probes(&mut groups, &raw_probes, measurement::raw_probes_applicable(metadata.selector.as_ref()));
    // H4 uses the selected profile's channel 0, not the raw probes' slot-A 1 GHz assumption.
    groups.probe("hw_h4_load", hw_h4_load);
    let expected: std::collections::BTreeSet<_> = raw_probes.iter().map(|(name, _)| (*name).to_owned()).chain(std::iter::once("hw_h4_load".to_owned())).collect();
    assert_eq!(groups.probes(), &expected, "every raw probe either ran or failed");

    // The groups run on a device opened again, unless a probe latched the record: then none is opened and every group is not run.
    let reopened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| measurement::open_record_guard(|| ezsdr_radio_uhd::open(&args()).expect("the USRP opens"))));
    let (stopped, restored) = match reopened {
        Ok(guard) => {
            // From here the device lives in a lease that leaks the handle instead of dropping it unless the
            // raw group marks the run clean, so a failure or a panic anywhere before that never tears it down.
            let mut lease = measurement::DeviceLease::new(guard.clone());
            for (name, measure, keys) in measurement::provider_groups() {
                let keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
                // After the latch holds the guard refuses every call, and later groups are not run.
                groups.run(name, &keys, || match measurement::record_latch_reason() {
                    Some(reason) => Err(format!("not run: the device handle is latched ({reason}); nothing is sent to it")),
                    None => measure(lease.device(), &plan),
                });
                guard.latch_if_streamers_open(name);
            }
            // Both throughput values are decided: the two limits are tried together once (a value that is `unmeasured` is not).
            let wire_bytes = u64::try_from(description.performance.wire_bytes_per_sample).expect("the profile's wire bytes per sample");
            groups.run_duplex_pair(&plan, wire_bytes, || lease.device());
            guard.latch_if_streamers_open("duplex_at_the_measured_limits");
            let (stopped, restored) = match measurement::record_latch_reason() {
                Some(reason) => {
                    let skipped = format!("not run: the device handle is latched ({reason}); nothing is sent to it, which may need a power cycle");
                    groups.run("raw_coercion", &measurement::raw_group_keys(&description), || Err(skipped.clone()));
                    (Some(skipped), None)
                }
                None => {
                    let outcome = measurement::run_raw_group_leased(&mut lease, &mut groups, &description, &plan);
                    guard.latch_if_streamers_open("raw_coercion");
                    outcome
                }
            };
            let reopen_keys = ["radio.perf.rx_bytes_per_s"].into_iter().map(str::to_owned).collect::<Vec<_>>();
            let reopened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lease.reopen(guard, || ezsdr_radio_uhd::open(&args()).expect("the USRP reopens"))));
            match reopened {
                Ok(Ok(reopened_guard)) => {
                    let mut reopened_lease = measurement::DeviceLease::new(reopened_guard.clone());
                    let reopened_plan = plan.reopened_plan();
                    let name = "reopened_rx_throughput";
                    let keys = ["radio.perf.rx_bytes_per_s".to_owned()];
                    groups.run_reopened(name, &keys, measurement::ReopenedMerge::Minimum, || match measurement::record_latch_reason() {
                        Some(reason) => Err(format!("not run: the device handle is latched ({reason}); nothing is sent to it")),
                        None => measurement::measure_reopened_rx_throughput(reopened_lease.device(), &reopened_plan),
                    });
                    reopened_guard.latch_if_streamers_open(name);
                    if measurement::record_latch_reason().is_none() && groups.failed().is_empty() {
                        reopened_lease.mark_clean();
                    }
                    drop(reopened_guard);
                    drop(reopened_lease);
                }
                Ok(Err(reason)) => groups.skip_reopened(&reopen_keys, &reason),
                Err(payload) => groups.fail_reopened("provider_reopen", &reopen_keys, measurement::GroupRun::panic_text(payload)),
            }
            (stopped, restored)
        }
        Err(payload) => {
            let reason = measurement::GroupRun::panic_text(payload);
            let skipped = format!("not run: the device was not opened again ({reason})");
            for (name, _, keys) in measurement::provider_groups() {
                let keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
                groups.run(name, &keys, || Err(skipped.clone()));
            }
            groups.run("raw_coercion", &measurement::raw_group_keys(&description), || Err(skipped.clone()));
            (Some(skipped), None)
        }
    };
    let failed = groups.failed().to_vec();
    let measured = groups.take();
    let record = measurement::build_record_with_identity(ezsdr_radio::measurement::Source::Hardware, &binding, device_description, serial, &metadata, measured, &description)
        .expect("a hardware measurement record");
    let path = metadata.output.as_deref().expect("the output path is mandatory");
    let violations = measurement::write_record_before_profile_assert(path, &record, &description).expect("a structurally valid measurement record is written before profile comparison");
    groups.remove_partial();
    assert!(failed.is_empty(), "groups failed (their keys are unmeasured in the written record): {failed:?}");
    assert!(stopped.is_none(), "the raw group stopped (its keys are unmeasured in the written record): {stopped:?}");
    assert!(restored.is_none(), "restoring the unstreamed bench settings after the raw group: {restored:?}");
    assert!(violations.is_empty(), "measurement record comparison: {violations:?}");
    println!("Wrote hardware measurement record to {}", path.display());
}

/// The start-lead group's value as a verdict: the measured smallest lead, or the reason no candidate passed.
fn start_lead_verdict(group: &measurement::MeasurementGroup) -> Verdict {
    use ezsdr_radio::measurement::{ValueRecord, Worst};
    match group.values.first() {
        Some(ValueRecord::Measured { worst: Worst::Number(ns), .. }) => n47::start_lead_value_verdict(Some(*ns), None),
        Some(ValueRecord::Measured { .. }) => n47::start_lead_value_verdict(None, Some("the value is not a number")),
        Some(ValueRecord::Unmeasured { reason, .. }) => n47::start_lead_value_verdict(None, Some(reason)),
        None => n47::start_lead_value_verdict(None, Some("the group supplied no value")),
    }
}

/// T3: the restored receive start-lead group on its own (note 47 stage 3's named follow-up before any profile
/// `rx_start_lead_ns` changes). `restart-same` keeps the values and `restart-retune` crosses the board's 1 GHz tuning
/// path on every restart; a stage fails on `radio.LATE_COMMAND` or `radio.START_LEAD_SHORT`, and each stage records
/// the smallest `lead_left_ns` seen.
#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47_rx_start_lead_group() {
    let device = usrp();
    pin_slot_a(&*device);
    let plan = measurement::MeasurementPlan::process_env().expect("measurement trial counts are valid before opening the USRP");
    let group = measurement::measure_rx_start_lead(device.clone(), &plan).expect("the receive start-lead group");
    println!("n47 start lead: values {:?}; observations {:?}", group.values, group.observations);
    verdict("n47 start lead: the smallest candidate lead leaves every stage's restart at its origin", start_lead_verdict(&group));
    let companion = measurement::measure_rx_start_lead_with_tx(device, &plan).expect("the receive start-lead group with a transmit stream");
    println!("n47 start lead with tx: observations {:?}", companion.observations);
}

fn tx200_lengths() -> Vec<usize> {
    match std::env::var("EZSDR_TX200_LENGTHS") {
        Ok(text) => text
            .split(',')
            .map(|part| {
                let samples = part.trim().parse::<usize>().unwrap_or_else(|error| panic!("EZSDR_TX200_LENGTHS must be comma-separated complex-sample counts, got {part:?}: {error}"));
                assert!(samples > 0, "EZSDR_TX200_LENGTHS must be positive, got {samples}");
                samples
            })
            .collect(),
        Err(std::env::VarError::NotPresent) => vec![1_000, 2_000, 20_000, 200_000],
        Err(error) => panic!("EZSDR_TX200_LENGTHS is not readable: {error}"),
    }
}

/// Whole seconds from the environment variable `name` (a positive count), `default` when it is unset.
fn env_seconds(name: &str, default: u64) -> u64 {
    let seconds = match std::env::var(name) {
        Ok(text) => text.trim().parse::<u64>().unwrap_or_else(|error| panic!("{name} must be whole seconds, got {text:?}: {error}")),
        Err(std::env::VarError::NotPresent) => default,
        Err(error) => panic!("{name} is not readable: {error}"),
    };
    assert!(seconds > 0, "{name} must be positive, got {seconds}");
    seconds
}

/// One line of a 200 MS/s stage: its class, each stream's samples and async failures, and the overflow, underflow, link drop
/// and NIC counter observations `iii::stage_trial` judges.
fn stage_line(result: &measurement::StageResult) -> String {
    let observation = &result.observation;
    let streams: Vec<Json> = observation["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| serde_json::json!({ "direction": row["direction"], "stream": row["stream"], "expected_samples": row["expected_samples"], "minimum_samples": row["minimum_samples"], "actual_samples": row["actual_samples"], "async_failures": row["async_failures"] }))
        .collect();
    format!(
        "class {:?}; streams {}; rx_overflow {}; tx_underflow_events {}; link_drops {}; nic {}; left_open {}",
        result.class,
        Json::Array(streams),
        observation["rx_overflow"],
        observation["tx_underflow_events"],
        observation["link_drops"],
        observation["nic_bytes"],
        result.left_open
    )
}

/// Runs one 200 MS/s stage through `run_stage` on the guarded handle and prints its line and VERDICT (`iii::stage_trial`). Returns
/// false when the handle must not run another trial: `run_stage` returned Err, the stage left a streamer open, or the guard's latch
/// holds (a control timeout or a device loss, `GuardedDevice::latched`). The device may be wedged then.
fn run_200_stage(guard: &Arc<measurement::GuardedDevice>, plan: &measurement::MeasurementPlan, claim: &str, stage: &measurement::Stage, wire_bytes: u64, failures: &mut Vec<String>) -> bool {
    let device: Arc<dyn Device> = guard.clone();
    let result = match measurement::run_stage(device, plan, stage, wire_bytes) {
        Ok(result) => result,
        Err(error) => {
            print_verdict(claim, &Verdict::Inconclusive(format!("run_stage returned an error: {error}; no later trial runs on this device: power-cycle the board and tell the owner")));
            failures.push(format!("{claim}: {error}"));
            return false;
        }
    };
    println!("{claim}: {}", stage_line(&result));
    let outcome = match iii::stage_trial(result.class, &result.observation) {
        Ok(()) => Verdict::Pass("class Success; accepted samples; no overflow, underflow or async failure; no link drop".to_owned()),
        Err(why) => Verdict::Fail(why),
    };
    print_verdict(claim, &outcome);
    if let Verdict::Fail(why) = &outcome {
        failures.push(format!("{claim}: {why}"));
    }
    if let Some(reason) = guard.latched() {
        println!("{claim}: the device handle is latched ({reason}); no later trial runs on this device: power-cycle the board and tell the owner");
        failures.push(format!("{claim}: the device handle is latched ({reason})"));
        return false;
    }
    if result.left_open {
        println!("{claim}: a streamer was left open; no later trial runs on this device: power-cycle the board and tell the owner");
        failures.push(format!("{claim}: a streamer was left open"));
        return false;
    }
    true
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_tx200_hot_path_probe() {
    // Diagnostic (stage TX200): does the length of the repeat waveform remove the 200 MS/s transmit underflow? Each trial runs through
    // the throughput group's own stage runner (`run_stage`: the same Spec and Run construction, the same waveform whose every magnitude
    // is within 0.5), so the only difference between the lengths is the plan's `tx_waveform_samples`. Slot A alone (`pin_to_slot_a`:
    // a CBX in slot B is never transmitted on), so the grouped and split shapes do not arise. Each trial's VERDICT is `iii::stage_trial`'s.
    let guard = measurement::open_record_guard(|| ezsdr_radio_uhd::open(&args()).expect("the USRP opens"));
    let device: Arc<dyn Device> = guard.clone();
    iii::pin_to_slot_a(&*device).expect("slot A alone is the transmit channel");
    let dir = TempDir::new();
    let doc = bench_profile(&*device, &dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
    let binding = measurement::radio_binding(&doc).expect("the bench profile's radio binding");
    let described = measurement::description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN).expect("the bound layout");
    let wire_bytes = u64::try_from(described.performance.wire_bytes_per_sample).expect("wire bytes per sample is positive");
    let stage = measurement::Stage { id: "tx200-single".to_owned(), family: "tx200", rx: Vec::new(), tx: vec![measurement::StreamPlan { channels: vec![0], rate_hz: 200_000_000 }] };
    let lengths = tx200_lengths();
    let mut plan = measurement::MeasurementPlan {
        throughput_seconds: env_seconds("EZSDR_TX200_SECONDS", 30),
        tx_throughput_rates_hz: vec![200_000_000],
        nics: iii::bench_nics(),
        ..measurement::MeasurementPlan::default()
    };
    println!("TX200 probe: slot A, lengths {lengths:?}, {} s a trial", plan.throughput_seconds);
    let mut failures = Vec::new();
    for length in &lengths {
        plan.tx_waveform_samples = *length;
        if !run_200_stage(&guard, &plan, &format!("TX200 len={length} shape=single rate=200000000"), &stage, wire_bytes, &mut failures) {
            break;
        }
    }
    assert!(failures.is_empty(), "TX200 trials that did not succeed: {failures:?}");
}

/// The 200 MS/s stages of `hw_iii_load_200msps`, from `EZSDR_LOAD200_STAGES` (`rx`, `tx`, `duplex`; all three by default). An unknown
/// name panics here, before the device opens.
fn load200_stages() -> Vec<&'static str> {
    match std::env::var("EZSDR_LOAD200_STAGES") {
        Ok(text) => text
            .split(',')
            .map(|part| match part.trim() {
                "rx" => "rx",
                "tx" => "tx",
                "duplex" => "duplex",
                other => panic!("EZSDR_LOAD200_STAGES names an unknown stage {other:?}: use rx, tx or duplex"),
            })
            .collect(),
        Err(std::env::VarError::NotPresent) => vec!["rx", "tx", "duplex"],
        Err(error) => panic!("EZSDR_LOAD200_STAGES is not readable: {error}"),
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_iii_load_200msps() {
    // T4: 200 MS/s through the Module under load, on slot A alone: one receive channel, one transmit channel, and both in one Run, each
    // for EZSDR_LOAD200_SECONDS (600) through `run_stage`, which writes no sample file (its sink.capture has no request). The transmit
    // waveform is TX200's 20 000 samples. The stages run in order, on a guarded handle (`open_record_guard`), and each one runs unless
    // an earlier one returned Err, left a streamer open, or latched the handle (a control timeout: `run_200_stage`). Every stage that
    // ran must succeed.
    let stages = load200_stages();
    let seconds = env_seconds("EZSDR_LOAD200_SECONDS", 600);
    let guard = measurement::open_record_guard(|| ezsdr_radio_uhd::open(&args()).expect("the USRP opens"));
    let device: Arc<dyn Device> = guard.clone();
    iii::pin_to_slot_a(&*device).expect("slot A alone is the receive and transmit channel");
    let dir = TempDir::new();
    let doc = bench_profile(&*device, &dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
    let binding = measurement::radio_binding(&doc).expect("the bench profile's radio binding");
    let described = measurement::description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN).expect("the bound layout");
    let wire_bytes = u64::try_from(described.performance.wire_bytes_per_sample).expect("wire bytes per sample is positive");
    let channel = |rate_hz: u64| measurement::StreamPlan { channels: vec![0], rate_hz };
    let rx = measurement::Stage { id: "load200-rx".to_owned(), family: "load200", rx: vec![channel(200_000_000)], tx: Vec::new() };
    let tx = measurement::Stage { id: "load200-tx".to_owned(), family: "load200", rx: Vec::new(), tx: vec![channel(200_000_000)] };
    let duplex = measurement::Stage { id: "load200-duplex".to_owned(), family: "load200", rx: vec![channel(200_000_000)], tx: vec![channel(200_000_000)] };
    let plan = measurement::MeasurementPlan { throughput_seconds: seconds, tx_waveform_samples: 20_000, nics: iii::bench_nics(), ..measurement::MeasurementPlan::default() };
    println!("T4 load probe: slot A, {seconds} s a stage, stages {stages:?}");
    let mut failures = Vec::new();
    for name in stages {
        let stage = match name {
            "rx" => &rx,
            "tx" => &tx,
            _ => &duplex,
        };
        if !run_200_stage(&guard, &plan, &format!("T4 {name} at 200 MS/s for {seconds} s"), stage, wire_bytes, &mut failures) {
            break;
        }
    }
    assert!(failures.is_empty(), "T4 stages that did not succeed: {failures:?}");
}

// ---------------------------------------------------------------- bench 2026-11-01: production-path tests (#70, #72, P4, L1)
//
// Each test prints one VERDICT line per claim. FAIL is evidence against the claim; a missing precondition is INCONCLUSIVE
// and names it. The transmitter is slot A's OBX or UBX, inside `SAFE_TX_HZ`, at amplitude 0.4 (bench.md's 0.5 bound).

/// Prints the verdict line of `claim` and fails the test on FAIL.
fn verdict(claim: &str, outcome: Verdict) {
    print_verdict(claim, &outcome);
    if let Verdict::Fail(detail) = outcome {
        panic!("{claim}: {detail}");
    }
}

/// Prints the verdict line of `claim` without failing: the caller decides when the test ends.
fn print_verdict(claim: &str, outcome: &Verdict) {
    let (word, detail) = match outcome {
        Verdict::Pass(detail) => ("PASS", detail),
        Verdict::Inconclusive(detail) => ("INCONCLUSIVE", detail),
        Verdict::Fail(detail) => ("FAIL", detail),
    };
    println!("VERDICT {claim}: {word}: {detail}");
}

/// The samples of a capture with their root ticks, `per` root ticks apart, from `first`.
fn ticked(samples: &[(f32, f32)], first: i64, per: i64) -> Vec<(i64, crate::common::Cf32)> {
    samples.iter().enumerate().map(|(i, (re, im))| (first + i as i64 * per, [*re, *im])).collect()
}

/// Every sample of a probe's device blocks with its root tick (200 ticks apart at 1 Msps).
fn device_samples(blocks: &[(i64, Vec<ezsdr_radio_uhd::Iq>)]) -> Vec<(i64, crate::common::Cf32)> {
    blocks.iter().flat_map(|(first, samples)| samples.iter().enumerate().map(move |(i, sample)| (first + i as i64 * 200, ezsdr_radio_uhd::cf32_from_iq(*sample)))).collect()
}

/// One trial of `hw_p70_…`: the tone's onset (root ticks, `None` when there is no tone) and the burst's booked instant.
struct OneSample {
    onset: Option<i64>,
    burst: i64,
    manifest: ezsdr_kernel::manifest::Manifest,
}

/// One trial of `hw_p70_…`: a Session sends `samples` samples at `a` (one sample, or the two-sample control), then a 10 000-sample
/// tone at `a` + 5 ms, booked with the first (`late` false) or after `a` was sent. The capture starts 30 ms before the tone.
fn one_sample_trial(device: Arc<dyn Device>, samples: usize, late: bool) -> OneSample {
    let dir = TempDir::new();
    let mut run = tx_session(device, &dir);
    let (first, _) = waveform_of(&[(0.4f32, 0.0f32); 4][..samples]);
    let (tone, _) = waveform_of(&tone_wave(1e6, 10_000, 100e3));
    let a = tx_at(&run, ms(40));
    // Booked after A was sent (at 41 ms), B must still be past the in-flight window and the device lead, as the removed preemption sweep's
    // 20 ms case is: 25 ms after A (B booked about 24 ms ahead). Booked with A, B stays 5 ms after it.
    let b = TimePoint::new(a.domain(), a.ticks_in(a.domain()).unwrap() + if late { 25_000 } else { 5_000 });
    let capture_at = after_ticks(&run, ms(10));
    assert!(admitted(&run.submit(verb("capture", output("rec"), Some(capture_at), &[("sink.capture_samples", ezsdr_kernel::spec::Value::from(80_000))]), None).unwrap()));
    assert!(admitted(&run.submit(verb("send", resource("radio/tx/s0"), Some(a), &[]), Some(&first)).unwrap()));
    if late {
        wait(&mut run, ms(41));
    }
    assert!(admitted(&run.submit(verb("send", resource("radio/tx/s0"), Some(b), &[]), Some(&tone)).unwrap()));
    let burst = transmit_root(&run, &b);
    let horizon = after_ticks(&run, ms(3_000));
    let _ = run.wait_for(&[kind("sink.CAPTURE_WRITTEN")], 0, horizon);
    let manifest = run.finish();
    let (origin, per) = rx_clock(&manifest);
    let artifact = capture_of(&manifest, "rec");
    let first_tick = origin + artifact.continuity[0].first.ticks_in(artifact.continuity[0].domain).unwrap() * per;
    let blocks = ticked(&read_capture(&artifact, 1).remove(0), first_tick, per);
    let onset = window_power(&blocks, first_tick, burst - ms(2)).and_then(|floor| tone_start(&blocks, burst - ms(5), floor));
    OneSample { onset, burst, manifest }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_p72_timed_tx_chunks_are_timed_and_flushed() {
    // #72 on the production path (D9b-1a): every send of a 60 ms device burst carries its time (T1), every closing send has at least
    // two samples, zero-length sends included (T2), and the flush is acknowledged (T3). Raw P6 runs on both boards separately.
    let device = usrp();
    let hz = pin_slot_a(&*device);
    let probe = Arc::new(probe_device::ProbeDevice::new(device));
    let (spec, inputs) = e3::timed_chunks_spec(hz);
    let dir = TempDir::new();
    let manifest = captured(spec_run(&spec, &bench_profile(&*probe, &dir, serde_json::json!({}), bench_envelope(&*probe), false), probe.clone(), inputs));
    let outcome = e3::timed_chunks_case(&probe, &manifest).verdict;
    verdict("#72 1a (T1, T2, T3 on the production path): every send is timed, closing sends have two samples, the flush is acknowledged", outcome);
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_p70_one_sample_burst_then_timed_burst() {
    // #70 on the production path (D9b-1a T2): a one-sample burst must leave the next timed burst's onset where a two-sample control
    // leaves it, for each booking order. The onset is compared, not the absolute time (the loopback adds about 44 samples).
    let device = usrp();
    pin_slot_a(&*device);
    for late in [false, true] {
        let order = if late { "the second booked after the first was sent" } else { "the second booked with the first" };
        let one = one_sample_trial(device.clone(), 1, late);
        let control = one_sample_trial(device.clone(), 4, late);
        for (case, trial) in [("one-sample", &one), ("four-sample control", &control)] {
            let (acked, refused) = e3::flush_evidence(&trial.manifest);
            println!(
                "#70 {case}, {order}: onset {:?} samples from the booked instant; continuity gaps {}; TIME_ERROR {}; TX_UNDERFLOW {}; flushes acknowledged {acked}, refused {refused:?}",
                trial.onset.map(|t| (t - trial.burst) as f64 / 200.0),
                capture_of(&trial.manifest, "rec").continuity[0].gaps.len(),
                events_of(&trial.manifest, "radio.TIME_ERROR").len(),
                events_of(&trial.manifest, "radio.TX_UNDERFLOW").len()
            );
        }
        let faults = iii::faults_verdict(&[("one-sample trial", iii::run_faults(&one.manifest), 0), ("four-sample control", iii::run_faults(&control.manifest), 0)]);
        let gaps = [&one.manifest, &control.manifest].iter().map(|m| capture_of(m, "rec").continuity[0].gaps.len()).sum::<usize>();
        let outcome = if !matches!(faults, Verdict::Pass(_)) {
            faults
        } else if gaps > 0 {
            Verdict::Inconclusive(format!("the receive timestamps have {gaps} continuity gap(s): the onset is not comparable"))
        } else {
            iii::onset_control_verdict(one.onset.map(|t| (t - one.burst) / 200), control.onset.map(|t| (t - control.burst) / 200), ONSET_TOLERANCE)
        };
        verdict(&format!("#70 (T2): a one-sample burst leaves the next timed burst's onset as a four-sample control's ({order})"), outcome);
    }
}

/// Drains the transmit reports that are already there, `None` when none.
fn drain_tx_reports(device: &dyn Device) -> Vec<ezsdr_radio_uhd::TxReport> {
    let mut reports = Vec::new();
    while let Some(report) = device.tx_async(0, Wall::from_millis(10)).expect("a transmit report") {
        reports.push(report);
    }
    reports
}

/// The two-zero-sample untimed flush of a new transmit streamer, and the reports its ACK and a first control leave.
fn flush_transmit(device: &dyn Device) -> Vec<ezsdr_radio_uhd::TxReport> {
    let zeros = [ezsdr_radio_uhd::Iq::default(); 2];
    device.tx_send(0, &[&zeros], None, true, true, Wall::from_millis(500)).expect("the flush is sent");
    let (ack, _) = wait_burst_ack(device, Wall::from_secs(2));
    assert!(ack.is_some(), "the transmit flush's burst ACK");
    drain_tx_reports(device)
}

/// A call's durations under its statistics, as the control-call observation keeps them.
fn stats_row(name: &str, durations: &[u64]) -> Json {
    let stats = n47::call_stats(durations).expect("nonempty durations");
    serde_json::json!({ "call": name, "min_ns": stats.min_ns, "median_ns": stats.median_ns, "p99_ns": stats.p99_ns, "max_ns": stats.max_ns, "durations_ns": durations })
}

/// Times `reps` calls, returning each call's wall-clock nanoseconds.
fn timed_calls(reps: usize, mut call: impl FnMut(usize)) -> Vec<u64> {
    (0..reps)
        .map(|index| {
            let begun = Instant::now();
            call(index);
            begun.elapsed().as_nanos() as u64
        })
        .collect()
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47_raw_control_call_durations() {
    // Note 47 T6: a control call's wall clock is its setter plus read-back/enqueue latency, not RF settling or timed
    // execution. Only a timed receive frequency change is timed: receive samples cover its instant. A timed transmit
    // change is not measured at all: a burst's untimed continuations do not drain the DUC (design note 39 §1 and raw
    // P7), so the timed commands would sit in the FIFO and could wedge the X300; queuing them is not a measurement
    // this probe may make. The antenna timing runs with both streams stopped and no transmit samples; the transmit
    // gain and rate timings run with no burst open.
    let device = raw_uhd();
    let hz = pin_slot_a(&*device);
    let chan = d9_channel();
    let mut rows = Vec::new();
    let reps = 50;
    let rx_small = timed_calls(reps, |index| {
        let freq = hz + if index % 2 == 0 { 1_000.0 } else { 2_000.0 };
        device.apply(Dir::Rx, chan, &Settings { freq: Some(freq), ..Settings::default() }).unwrap();
    });
    rows.push(stats_row("rx_apply_frequency_small_step", &rx_small));
    let rx_boundary = timed_calls(reps, |index| {
        let freq = if index % 2 == 0 { hz - 400e3 } else { hz + 400e3 };
        device.apply(Dir::Rx, chan, &Settings { freq: Some(freq), ..Settings::default() }).unwrap();
    });
    rows.push(stats_row("rx_apply_frequency_across_1_ghz", &rx_boundary));
    let tx_small = timed_calls(reps, |index| {
        let freq = hz + if index % 2 == 0 { 1_000.0 } else { 2_000.0 };
        device.apply(Dir::Tx, chan, &Settings { freq: Some(freq), ..Settings::default() }).unwrap();
    });
    rows.push(stats_row("tx_apply_frequency_small_step", &tx_small));
    let tx_boundary = timed_calls(reps, |index| {
        let freq = if index % 2 == 0 { hz - 400e3 } else { hz + 400e3 };
        assert!(SAFE_TX_HZ.contains(&freq), "bench RF safety: {freq} Hz is outside SAFE_TX_HZ");
        device.apply(Dir::Tx, chan, &Settings { freq: Some(freq), ..Settings::default() }).unwrap();
    });
    rows.push(stats_row("tx_apply_frequency_across_1_ghz", &tx_boundary));
    let rx_gain = timed_calls(reps, |index| {
        device.apply(Dir::Rx, chan, &Settings { gain: Some(if index % 2 == 0 { 0.0 } else { 1.0 }), ..Settings::default() }).unwrap();
    });
    rows.push(stats_row("rx_apply_gain", &rx_gain));
    // No burst is open and no samples flow: the transmit gain is the setter plus its read-back only.
    let tx_gain = timed_calls(reps, |index| {
        device.apply(Dir::Tx, chan, &Settings { gain: Some(if index % 2 == 0 { 0.0 } else { 1.0 }), ..Settings::default() }).unwrap();
    });
    // Back to the probes' initial state before anything else runs (the alternation may end at +1 dB).
    device.apply(Dir::Tx, chan, &Settings { gain: Some(0.0), ..Settings::default() }).unwrap();
    rows.push(stats_row("tx_apply_gain", &tx_gain));
    let antenna = timed_calls(reps, |index| {
        let antenna = if index % 2 == 0 { "TX/RX" } else { "RX2" };
        let applied = device.apply(Dir::Rx, chan, &Settings { antenna: Some(antenna.to_owned()), ..Settings::default() }).unwrap();
        assert_eq!(applied.antenna.as_deref(), Some(antenna), "the antenna's read-back");
    });
    device.apply(Dir::Rx, chan, &Settings { antenna: Some("RX2".to_owned()), ..Settings::default() }).unwrap();
    rows.push(stats_row("rx_apply_antenna", &antenna));
    let rates = timed_calls(reps, |index| {
        device.apply(Dir::Rx, chan, &Settings { rate: Some(if index % 2 == 0 { 2e6 } else { 1e6 }), ..Settings::default() }).unwrap();
    });
    device.apply(Dir::Rx, chan, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
    rows.push(stats_row("rx_apply_rate", &rates));
    let tx_rates = timed_calls(reps, |index| {
        device.apply(Dir::Tx, chan, &Settings { rate: Some(if index % 2 == 0 { 2e6 } else { 1e6 }), ..Settings::default() }).unwrap();
    });
    device.apply(Dir::Tx, chan, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
    rows.push(stats_row("tx_apply_rate", &tx_rates));
    let clocks = timed_calls(reps, |_| {
        device.time_now().unwrap();
    });
    rows.push(stats_row("time_now", &clocks));
    let opens = timed_calls(reps, |_| {
        device.rx_open(0, &[chan]).unwrap();
    });
    device.rx_close(0);
    rows.push(stats_row("rx_open", &opens));
    let tx_opens = timed_calls(reps, |_| {
        device.tx_open(0, &[chan]).unwrap();
    });
    device.tx_close(0);
    rows.push(stats_row("tx_open", &tx_opens));

    // A timed receive frequency change, with a receive stream covering the instant in the same direction.
    raw_rx(&*device, 1e6, hz);
    let start = align_to(device.time_now().unwrap() + 50 * TICKS_PER_MS, 200);
    device.rx_start(0, start).unwrap();
    let mut timed_rx = Vec::new();
    let mut lost = None;
    for index in 0..reps {
        let at = align_to(device.time_now().unwrap() + 100 * TICKS_PER_MS, 200);
        let begun = Instant::now();
        let result = device.tune_auto(Dir::Rx, chan, hz + if index % 2 == 0 { 1_000.0 } else { 2_000.0 }, Some(at)).map(|_| ());
        timed_rx.push(begun.elapsed().as_nanos() as u64);
        if let Err(error) = result {
            lost = Some(format!("the timed receive apply failed: {}", error.message));
            break;
        }
        let got = read(&*device, Wall::from_secs(2), None, |r| r.end(200).is_some_and(|end| end >= at + 5 * TICKS_PER_MS) || r.other.iter().any(|(_, other)| other.starts_with("LateCommand")));
        if got.other.iter().any(|(_, other)| other.starts_with("LateCommand")) {
            lost = Some(format!("the timed receive apply at {at} was late: coverage was lost"));
            break;
        }
        if got.end(200).is_none_or(|end| end < at + 5 * TICKS_PER_MS) {
            lost = Some(format!("the receive stream did not cover the timed apply at {at}: no samples past its instant"));
            break;
        }
    }
    device.rx_stop(0).ok();
    if let Some(reason) = lost {
        panic!(
            "n47 control calls: the timed receive apply lost coverage ({reason}); Power-cycle the device before the next test; this probe issues no further apply and does not reopen the receive stream."
        );
    }
    let _ = drain(&*device);
    rows.push(stats_row("rx_tune_auto_with_command_time", &timed_rx));
    raw_rx(&*device, 1e6, hz);
    println!(
        "n47 control calls: wall clock per call is setter + read-back/enqueue latency, except rx_tune_auto_with_command_time, which times UhdDevice::tune_auto with its command time (an instant ahead on the receive stream); none is RF settling or timed execution; a timed transmit change is not measured (note 39 §1: untimed continuations do not drain the DUC)"
    );
    for row in &rows {
        println!("n47 control calls {}: min {} median {} p99 {} max {} ns", row["call"], row["min_ns"], row["median_ns"], row["p99_ns"], row["max_ns"]);
    }
    measurement::push_raw_observation(
        "hw_n47_raw_control_call_durations",
        (rows.len() * reps) as u32,
        serde_json::json!({
            "note": "wall clock per call is the setter plus read-back/enqueue latency, except rx_tune_auto_with_command_time, which times UhdDevice::tune_auto with its command time; none is RF settling or timed execution",
            "calls": rows,
        }),
    );
}

/// One buffer stall: what the drain showed (an overflow, no overflow with samples spanning the stall, or a trial
/// that says nothing), the drained samples' first and end ticks, and the outcomes seen.
fn buffer_stall(device: &dyn Device, stall_ms: u64, stall_start: i64, per: i64) -> (n47::StallOutcome, Option<(i64, i64)>, Vec<String>) {
    std::thread::sleep(Wall::from_millis(stall_ms));
    let begun = Instant::now();
    let limit = Wall::from_millis(stall_ms.saturating_add(3_000));
    let mut overflow = false;
    let mut idle = 0;
    let mut first: Option<i64> = None;
    let mut end: Option<i64> = None;
    let mut outcomes = Vec::new();
    while begun.elapsed() < limit && idle < 3 {
        match device.rx_recv(0, 2_000, Wall::from_millis(100), false) {
            ezsdr_radio_uhd::RxRecv::Samples { first_tick, samples } => {
                idle = 0;
                first.get_or_insert(first_tick);
                end = Some(first_tick + samples.first().map_or(0, Vec::len) as i64 * per);
                outcomes.push(format!("samples {first_tick} {}", samples.first().map_or(0, Vec::len)));
            }
            ezsdr_radio_uhd::RxRecv::Overflow { out_of_sequence } => {
                idle = 0;
                overflow = true;
                outcomes.push(format!("overflow {out_of_sequence}"));
            }
            ezsdr_radio_uhd::RxRecv::Timeout => idle += 1,
            ezsdr_radio_uhd::RxRecv::LateCommand => outcomes.push("late_command".to_owned()),
            other => outcomes.push(format!("{other:?}")),
        }
    }
    let outcome = n47::stall_outcome(overflow, first, end, stall_start, stall_ms, TICKS_PER_MS, 5 * TICKS_PER_MS);
    (outcome, first.zip(end), outcomes)
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47_raw_rx_buffer_capacity() {
    // Note 47 T6: how long a receive reader may stall before the first overflow. Every trial proves its stream first
    // (the restart ran from its tick through 20 ms) and, when no overflow is reported, that the drain's samples span
    // the stall; a trial that proves neither is recorded incomplete and never used in the bisection. Samples are
    // counted and dropped, never kept.
    let device = raw();
    let hz = pin_slot_a(&*device);
    let rmem_max = std::fs::read_to_string("/proc/sys/net/core/rmem_max").unwrap_or_else(|_| "unknown".to_owned()).trim().to_owned();
    let rmem_default = std::fs::read_to_string("/proc/sys/net/core/rmem_default").unwrap_or_else(|_| "unknown".to_owned()).trim().to_owned();
    println!(
        "n47 buffer: net.core.rmem_max {rmem_max}, rmem_default {rmem_default}; device args {:?}; requested recv_buff_size: default (the args name none); actual socket size unknown (the Device trait does not read SO_RCVBUF; UHD's X300 default is about link_rate/50, 25 MB at 10 GbE, INFERRED from x300_eth_mgr.cpp:250-251)",
        args()
    );
    let mut observations = Vec::new();
    for rate in [1e6, 10e6, 50e6] {
        raw_rx(&*device, rate, hz);
        let per = (common::MCR as f64 / rate) as i64;
        let start = align_to(device.time_now().unwrap() + 50 * TICKS_PER_MS, per);
        device.rx_start(0, start).unwrap();
        let baseline = read(&*device, Wall::from_secs(3), None, |r| r.end(per).is_some_and(|end| end >= start + 20 * TICKS_PER_MS));
        if !n47::restart_streamed(&baseline.blocks, per, start, start + 20 * TICKS_PER_MS) {
            println!("n47 buffer {rate}: the baseline did not stream from its tick through 20 ms ({} blocks); this rate is not measured", baseline.blocks.len());
            device.rx_stop(0).ok();
            let _ = drain(&*device);
            observations.push(serde_json::json!({ "rate_hz": rate, "baseline": "failed", "blocks": baseline.blocks.len() }));
            continue;
        }
        let mut trials: Vec<(u64, bool)> = Vec::new();
        let mut rows = Vec::new();
        let stop = {
            let mut test = |stall_ms: u64| -> Option<bool> {
                device.rx_stop(0).ok();
                let _ = drain(&*device);
                let start = align_to(device.time_now().unwrap() + 50 * TICKS_PER_MS, per);
                device.rx_start(0, start).unwrap();
                let before = read(&*device, Wall::from_secs(2), None, |r| r.end(per).is_some_and(|end| end >= start + 20 * TICKS_PER_MS));
                if !n47::restart_streamed(&before.blocks, per, start, start + 20 * TICKS_PER_MS) {
                    rows.push(serde_json::json!({ "stall_ms": stall_ms, "incomplete": "the trial's restart did not stream from its tick through 20 ms", "blocks": before.blocks }));
                    return None;
                }
                let stall_start = before.end(per).unwrap_or(start);
                let (outcome, sample_span, outcomes) = buffer_stall(&*device, stall_ms, stall_start, per);
                match outcome {
                    n47::StallOutcome::Overflow => {
                        trials.push((stall_ms, true));
                        rows.push(
                            serde_json::json!({ "stall_ms": stall_ms, "overflow": true, "stall_start": stall_start, "samples": sample_span, "outcomes": outcomes.iter().take(20).collect::<Vec<_>>() }),
                        );
                        Some(true)
                    }
                    n47::StallOutcome::NoOverflow => {
                        trials.push((stall_ms, false));
                        rows.push(
                        serde_json::json!({ "stall_ms": stall_ms, "overflow": false, "stall_start": stall_start, "samples": sample_span, "outcomes": outcomes.iter().take(20).collect::<Vec<_>>() }),
                    );
                        Some(false)
                    }
                    n47::StallOutcome::Incomplete => {
                        rows.push(serde_json::json!({ "stall_ms": stall_ms, "incomplete": "the drain did not span the stall", "stall_start": stall_start, "samples": sample_span, "outcomes": outcomes.iter().take(20).collect::<Vec<_>>() }));
                        None
                    }
                }
            };
            let low = test(100);
            let mut stop = low.is_none();
            if low == Some(false) {
                let high = test(5_000);
                stop = high.is_none();
                if high == Some(true) {
                    let (mut ok, mut over) = (100u64, 5_000u64);
                    let mut steps = 0;
                    while over - ok > 1 && steps < 6 {
                        let mid = ok + (over - ok) / 2;
                        match test(mid) {
                            Some(true) => over = mid,
                            Some(false) => ok = mid,
                            None => {
                                stop = true;
                                break;
                            }
                        }
                        steps += 1;
                    }
                }
            }
            stop
        };
        device.rx_stop(0).ok();
        let _ = drain(&*device);
        let bracket = n47::overflow_bracket(&trials);
        if stop {
            println!("n47 buffer {rate}: a trial was incomplete; the bracket {bracket:?} uses only the complete trials {trials:?}");
        }
        println!("n47 buffer {rate}: baseline contiguous over 20 ms; bracket {bracket:?}; trials {trials:?}");
        observations.push(serde_json::json!({ "rate_hz": rate, "baseline": "contiguous", "bracket": format!("{bracket:?}"), "incomplete": stop, "trials": rows,
            "rmem_max": rmem_max, "rmem_default": rmem_default }));
        if rate == 50e6 {
            println!("n47 buffer 50 MS/s: the 2026-10-28 record sustains 800 MB/s at 200 MS/s (plan/phase8/bench-results.md:167); this baseline is the current board's check");
        }
    }
    measurement::push_raw_observation("hw_n47_raw_rx_buffer_capacity", 3, serde_json::json!({ "rates": observations }));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47_raw_tx_setting_after_a_burst_end() {
    // Note 47 T5: an untimed transmit setting m ms after the previous burst's end must leave that burst's tail intact;
    // the +5 ms gain trial changes 0 dB to +6 dB under the owner's attenuator confirmation (the owner allows the
    // transmit gain up to its maximum with the attenuator in the loopback, 2026-10-27). m = -5 ms is the
    // owner-approved disruptive control (EZSDR_N47_T5_CONTROL=1) and is never a production operation.
    let device = raw();
    let hz = pin_slot_a(&*device);
    let f2 = hz + 100e3;
    assert!(SAFE_TX_HZ.contains(&f2), "bench RF safety: {f2} Hz is outside SAFE_TX_HZ");
    raw_tx(&*device, 1e6, hz);
    flush_transmit(&*device);
    raw_rx(&*device, 1e6, hz);
    // The control burst measures the loopback's delay for this (1 MS/s, 1 MS/s) pair; B is judged against it.
    let control_at = align_to(device.time_now().unwrap() + 50 * TICKS_PER_MS, 200);
    device.rx_start(0, control_at - 20 * TICKS_PER_MS).unwrap();
    send_burst(&*device, &iq(&tone_wave(1e6, 5_000, 100e3)), Some(control_at));
    let (control_ack, _) = wait_burst_ack(&*device, Wall::from_secs(2));
    assert!(control_ack.is_some(), "the control burst's ACK");
    let control = read(&*device, Wall::from_secs(2), Some(200), |r| r.end(200).is_some_and(|end| end >= control_at + 10 * TICKS_PER_MS));
    device.rx_stop(0).unwrap();
    let _ = drain(&*device);
    let control_samples = control.samples;
    let control_onset =
        window_power(&control_samples, control_at - 20 * TICKS_PER_MS, control_at - 10 * TICKS_PER_MS).and_then(|floor| tone_start(&control_samples, control_at - 5 * TICKS_PER_MS, floor));
    let loop_delay = control_onset.map(|onset| onset - control_at);
    let group_start = Instant::now();
    let mut rows = Vec::new();
    let mut offsets: Vec<i64> = vec![0, 1, 5, 20];
    if std::env::var("EZSDR_N47_T5_CONTROL").ok().as_deref() == Some("1") {
        offsets.push(-5);
    }
    let mut trials: Vec<(i64, bool)> = offsets.into_iter().map(|m| (m, false)).collect();
    trials.push((5, true));
    for (m, gain_trial) in trials {
        if group_start.elapsed() > Wall::from_secs(120) {
            println!("n47 T5: the probe's time bound passed before m = {m} ms; stopping rather than queueing more settings");
            break;
        }
        // Restore the initial state between trials.
        device.apply(Dir::Tx, d9_channel(), &Settings { freq: Some(hz), gain: Some(0.0), ..Settings::default() }).unwrap();
        let a = align_to(device.time_now().unwrap() + 50 * TICKS_PER_MS, 200);
        device.rx_start(0, a - 20 * TICKS_PER_MS).unwrap();
        let wave_a = iq(&tone_wave(1e6, 100_000, 100e3));
        send_burst(&*device, &wave_a, Some(a));
        let e = a + wave_a.len() as i64 * 200;
        // The apply is issued before A's burst ACK is awaited: the −5 ms control must be able to go out before
        // A ends, and its ACK is collected afterwards like the others.
        let target = e + m * TICKS_PER_MS;
        let begun = Instant::now();
        while device.time_now().unwrap() < target && begun.elapsed() < Wall::from_secs(2) {
            std::thread::sleep(Wall::from_micros(100));
        }
        let issued = device.time_now().unwrap();
        let applied = if gain_trial {
            device.apply(Dir::Tx, d9_channel(), &Settings { gain: Some(6.0), ..Settings::default() }).unwrap()
        } else {
            device.apply(Dir::Tx, d9_channel(), &Settings { freq: Some(f2), ..Settings::default() }).unwrap()
        };
        let returned = device.time_now().unwrap();
        if gain_trial {
            assert!((applied.gain - 6.0).abs() < 1e-9, "the gain's read-back: {applied:?}");
        } else {
            assert!((applied.freq - f2).abs() < 1.0, "the frequency's read-back: {applied:?}");
        }
        let (a_ack, _) = wait_burst_ack(&*device, Wall::from_secs(3));
        let b = align_to((e + m * TICKS_PER_MS + 50 * TICKS_PER_MS).max(returned + 52 * TICKS_PER_MS), 200);
        let wave_b = iq(&tone_wave(1e6, 50_000, 100e3));
        send_burst(&*device, &wave_b, Some(b));
        let (b_ack, _) = wait_burst_ack(&*device, Wall::from_secs(3));
        let got = read(&*device, Wall::from_secs(3), Some(200), |r| r.end(200).is_some_and(|end| end >= b + wave_b.len() as i64 * 200 + 30 * TICKS_PER_MS));
        device.rx_stop(0).unwrap();
        let _ = drain(&*device);
        let samples = got.samples;
        // A's windows are placed at where A's end appears in the capture: the control burst measured the loopback's
        // delay for this (TX rate, RX rate) pair; without it the windows stay unshifted and the trial says so.
        let shift = loop_delay.unwrap_or(0);
        let at_e = e + shift;
        let move_at = classify_tone(&samples, a, at_e, at_e, 100e3).moves_at;
        let tail_tone = common::tone::first_ms_frequency(&samples, at_e - TICKS_PER_MS, 200);
        let steady = window_power(&samples, a + shift + 10 * TICKS_PER_MS, at_e - 10 * TICKS_PER_MS);
        let tail = window_power(&samples, at_e - TICKS_PER_MS, at_e);
        let b_expected = loop_delay.map(|delay| b + delay);
        let b_onset = window_power(&samples, b - 20 * TICKS_PER_MS, b - 10 * TICKS_PER_MS).and_then(|floor| tone_start(&samples, b - 5 * TICKS_PER_MS, floor));
        let b_tone = b_expected.and_then(|onset| common::tone::first_ms_frequency(&samples, onset, 200));
        let b_power = b_expected.and_then(|onset| common::tone::first_ms_tone(&samples, onset, 200)).map(|first| first.power);
        let expected_b = if gain_trial { 100e3 } else { 200e3 };
        let (min_ratio, max_ratio) = if gain_trial { (10f64.powf(-n47::TAIL_POWER_DB / 10.0), 10f64.powf(n47::TAIL_POWER_DB / 10.0)) } else { (0.5, 2.0) };
        // `moves_at` is relative to the capture-frame `at_e`; `+ e` puts it in A's transmit frame, as `tail_verdict` compares it with `e`.
        let move_at = move_at.map(|at| at + e);
        let outcome = match (steady, tail) {
            (Some(steady), Some(tail)) => n47::tail_verdict(
                m,
                e,
                200,
                issued,
                returned,
                a_ack,
                100e3,
                tail_tone,
                Some((tail, steady)),
                min_ratio,
                max_ratio,
                move_at,
                b_tone,
                expected_b,
                b_onset,
                b_expected,
                1_000,
                b_power,
                if gain_trial { 6.0 } else { 0.0 },
            ),
            _ => Verdict::Inconclusive("A's steady or tail power was not captured".to_owned()),
        };
        println!(
            "n47 T5 m = {m:+} ms{}: apply issued at device {issued} and returned at {returned} (e = {e}, margin {:+.3} ms); A ack {a_ack:?} ({:?} from e), B {b}.., B ack {b_ack:?}; loop delay {loop_delay:?} (A's windows at {at_e}); move {move_at:?}, tail {tail_tone:?}, power {tail:?}/{steady:?}, B tone {b_tone:?} power {b_power:?}",
            if gain_trial { " (gain +6 dB)" } else { "" },
            (issued - e) as f64 / TICKS_PER_MS as f64,
            a_ack.map(|ack| ack - e)
        );
        verdict(&format!("n47 T5 m = {m:+} ms{}: the untimed setting leaves A's tail intact and B at {}", if gain_trial { " (gain)" } else { "" }, if gain_trial { "f1" } else { "f2" }), outcome);
        rows.push(serde_json::json!({ "m_ms": m, "gain_trial": gain_trial, "a": a, "e": e, "at_e": at_e, "loop_delay": loop_delay, "b": b, "issued": issued, "returned": returned,
            "a_ack": a_ack, "b_ack": b_ack, "move_at": move_at, "tail_tone": tail_tone, "tail_power": tail, "steady_power": steady, "b_tone": b_tone, "applied": format!("{applied:?}") }));
    }
    // The probes' initial state: 0 dB transmit gain (the gain trial raised it).
    device.apply(Dir::Tx, d9_channel(), &Settings { gain: Some(0.0), ..Settings::default() }).unwrap();
    measurement::push_raw_observation("hw_n47_raw_tx_setting_after_a_burst_end", rows.len() as u32, serde_json::json!({ "trials": rows }));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47_raw_rx_rate_on_an_open_streamer() {
    // Note 47 T4: a rate change on a held-open receive streamer. The tone source runs at a fixed 1 MS/s and is
    // restarted for each trial, then stopped and its burst acknowledged before the next; only the receive rate
    // changes. The old stream's packets are drained to a quiet interval before the rate is applied, every block at
    // or after the planned start is checked against the device's own packet timestamps, and a failed drain leaves the
    // rate unchanged and the trial INCONCLUSIVE.
    let inner = raw();
    let probe = Arc::new(probe_device::ProbeDevice::new(inner));
    probe.keep_rx_blocks();
    let hz = pin_slot_a(&*probe);
    let tone = iq(&tone_wave(1e6, 1_000_000, 100e3));
    raw_tx(&*probe, 1e6, hz);
    raw_rx(&*probe, 1e6, hz);
    let mut observations = Vec::new();
    let mut reports = Vec::new();
    for rate in [1e6, 2e6, 10e6, 1e6] {
        probe.rx_stop(0).ok();
        let stale = drain(&*probe);
        let per = (common::MCR as f64 / rate) as i64;
        if !stale.quiet {
            let opens = probe.control_log().iter().filter(|call| **call == "rx_open").count();
            verdict(
                &format!("n47 raw rx rate {rate:.0}: the read-back, the tick spacing and the fixed tone at the new rate"),
                n47::rx_rate_verdict(rate, rate, 0, &[], per, None, 100e3, opens, false),
            );
            observations.push(serde_json::json!({
                "rate_hz": rate, "incomplete": "the old stream did not drain quietly; no rate was applied",
                "stale_blocks": stale.read.blocks.len(), "stale_other": stale.read.other.iter().filter(|(_, other)| other != "Timeout").collect::<Vec<_>>(),
            }));
            continue;
        }
        let applied = probe.apply(Dir::Rx, d9_channel(), &Settings { rate: Some(rate), ..Settings::default() }).unwrap();
        let planned = align_to(probe.time_now().unwrap() + 50 * TICKS_PER_MS, per);
        let source_at = align_to(probe.time_now().unwrap() + 20 * TICKS_PER_MS, 200);
        let got = std::thread::scope(|scope| {
            let source = scope.spawn(|| send_burst(&*probe, &tone, Some(source_at)));
            probe.rx_start(0, planned).unwrap();
            let got =
                read(&*probe, Wall::from_secs(2), Some(per), |r| r.end(per).is_some_and(|end| end >= planned + 20 * TICKS_PER_MS) || r.other.iter().any(|(_, other)| other.starts_with("LateCommand")));
            probe.rx_stop(0).unwrap();
            source.join().expect("the tone source's send");
            got
        });
        // The source is stopped by its own end of burst, and that end is acknowledged before the next trial.
        let (source_ack, source_reports) = wait_burst_ack(&*probe, Wall::from_secs(3));
        reports.extend(source_reports);
        let fresh: Vec<(i64, usize)> = got.blocks.iter().copied().filter(|(tick, _)| *tick >= planned).collect();
        let tone_hz = common::tone::first_ms_frequency(&got.samples, planned, per);
        let opens = probe.control_log().iter().filter(|call| **call == "rx_open").count();
        verdict(
            &format!("n47 raw rx rate {rate:.0}: the read-back, the tick spacing and the fixed tone at the new rate"),
            n47::rx_rate_verdict(rate, applied.rate, planned, &fresh, per, tone_hz, 100e3, opens, true),
        );
        observations.push(serde_json::json!({
            "rate_hz": rate, "applied_rate": applied.rate, "applied_freq": applied.freq, "planned": planned, "per": per,
            "blocks": &fresh, "tone_hz": tone_hz, "source_at": source_at, "source_ack": source_ack,
            "stale_blocks": stale.read.blocks.len(),
            "stale_other": stale.read.other.iter().filter(|(_, other)| other != "Timeout").collect::<Vec<_>>(),
            "other": got.other.iter().filter(|(_, other)| other != "Timeout").collect::<Vec<_>>(),
        }));
    }
    probe.rx_stop(0).ok();
    let _ = drain(&*probe);
    println!("n47 raw rx rate: the tone source's burst ACKs {reports:?}");
    measurement::push_raw_observation("hw_n47_raw_rx_rate_on_an_open_streamer", 4, serde_json::json!({ "changes": observations }));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47_raw_tx_rate_on_an_open_streamer() {
    // Note 47 T4: a transmit rate change on a held-open streamer. The receive stays at 1 MS/s; a control burst at each
    // transmit rate calibrates the loopback's delay, so B's onset is judged against it rather than against one sample.
    let inner = raw();
    let probe = Arc::new(probe_device::ProbeDevice::new(inner));
    let hz = pin_slot_a(&*probe);
    raw_tx(&*probe, 1e6, hz);
    let flush = flush_transmit(&*probe);
    raw_rx(&*probe, 1e6, hz);
    let mut reports = flush;
    let rx_start = align_to(probe.time_now().unwrap() + 50 * TICKS_PER_MS, 200);
    probe.rx_start(0, rx_start).unwrap();
    // 50 ms after the stream's start, so that the control's floor window (10 to 20 ms before it) lies inside the stream.
    let control_r1 = rx_start + 50 * TICKS_PER_MS;
    send_burst(&*probe, &iq(&tone_wave(1e6, 5_000, 100e3)), Some(control_r1));
    let (_, control_reports) = wait_burst_ack(&*probe, Wall::from_secs(2));
    reports.extend(control_reports);
    reports.extend(drain_tx_reports(&*probe));
    let a = align_to(probe.time_now().unwrap() + 50 * TICKS_PER_MS, 200);
    let wave_a = iq(&tone_wave(1e6, 100_000, 100e3));
    send_burst(&*probe, &wave_a, Some(a));
    let e = a + wave_a.len() as i64 * 200;
    let (a_ack, a_reports) = wait_burst_ack(&*probe, Wall::from_secs(5));
    reports.extend(a_reports);
    reports.extend(drain_tx_reports(&*probe));
    while probe.time_now().unwrap() <= e + 5 * TICKS_PER_MS {
        std::thread::sleep(Wall::from_micros(200));
    }
    let applied = probe.apply(Dir::Tx, d9_channel(), &Settings { rate: Some(2e6), ..Settings::default() }).unwrap();
    let control_r2 = align_to(probe.time_now().unwrap() + 50 * TICKS_PER_MS, 200);
    send_burst(&*probe, &iq(&tone_wave(2e6, 10_000, 100e3)), Some(control_r2));
    let (_, control_reports) = wait_burst_ack(&*probe, Wall::from_secs(2));
    reports.extend(control_reports);
    reports.extend(drain_tx_reports(&*probe));
    // B takes control_r2's window phase: `tone_start` quantizes both onsets alike, so the control's delay cancels (n47::same_window_phase).
    let b = n47::same_window_phase(align_to((e + 5 * TICKS_PER_MS + 50 * TICKS_PER_MS).max(probe.time_now().unwrap() + 52 * TICKS_PER_MS), 200), control_r2);
    let wave_b = iq(&tone_wave(2e6, 100_000, 100e3));
    send_burst(&*probe, &wave_b, Some(b));
    let (b_ack, b_reports) = wait_burst_ack(&*probe, Wall::from_secs(5));
    reports.extend(b_reports);
    reports.extend(drain_tx_reports(&*probe));
    // Counted after the last drain, so a late duplicate for A is still seen; a duplicate is a second ACK and the verdict fails.
    let a_acks = n47::burst_acks_in(&reports, a, e + 1);
    let b_acks = n47::burst_acks_in(&reports, b, b + wave_b.len() as i64 * 100 + 1);
    let got = read(&*probe, Wall::from_secs(3), Some(200), |r| r.end(200).is_some_and(|end| end >= b + wave_b.len() as i64 * 100 + 50 * TICKS_PER_MS));
    probe.rx_stop(0).ok();
    let samples = got.samples;
    let floor = window_power(&samples, control_r1 - 20 * TICKS_PER_MS, control_r1 - 10 * TICKS_PER_MS);
    let onset1 = floor.and_then(|floor| tone_start(&samples, control_r1 - 5 * TICKS_PER_MS, floor));
    let floor2 = window_power(&samples, control_r2 - 20 * TICKS_PER_MS, control_r2 - 10 * TICKS_PER_MS);
    let onset2 = floor2.and_then(|floor| tone_start(&samples, control_r2 - 5 * TICKS_PER_MS, floor));
    let delay2 = onset2.map(|two| two - control_r2);
    let b_expected = delay2.map(|delay| b + delay);
    let a_tail = common::tone::first_ms_frequency(&samples, e - TICKS_PER_MS, 200);
    let floor_b = window_power(&samples, b - 20 * TICKS_PER_MS, b - 10 * TICKS_PER_MS);
    let b_onset = floor_b.and_then(|floor| tone_start(&samples, b - 5 * TICKS_PER_MS, floor));
    // The frequency is read where the tone starts (the window tone_start found), not at the predicted onset: the window that
    // covers the prediction starts before the tone, so first_ms_tone finds it incoherent and reads no tone (INFERRED for B's rise).
    let b_tone = b_onset.and_then(|onset| common::tone::first_ms_frequency(&samples, onset, 200));
    let count = |code: ezsdr_radio_uhd::TxCode| reports.iter().filter(|report| report.code == code).count();
    let opened = probe.control_log().iter().filter(|call| **call == "tx_open").count();
    verdict(
        "n47 raw tx rate 1 to 2 MS/s: A's ACK at its end, B at its tick after the loop's delay, both tones at their hertz",
        n47::tx_rate_verdict(
            2e6,
            applied.rate,
            a_ack,
            e,
            200,
            a_tail,
            100e3,
            b_onset,
            b_expected,
            1_000,
            b_tone,
            100e3,
            a_acks,
            b_acks,
            count(ezsdr_radio_uhd::TxCode::TimeError),
            count(ezsdr_radio_uhd::TxCode::Underflow) + count(ezsdr_radio_uhd::TxCode::UnderflowInPacket),
            opened,
        ),
    );
    println!(
        "n47 raw tx rate: A {a}..{e}, ack {a_ack:?} ({:?} from e); control {control_r1}/{control_r2}, onsets {onset1:?}/{onset2:?}, loop delay {delay2:?}; B {b}.., onset {b_onset:?}, ack {b_ack:?} ({:?} from B's end); reports {reports:?}",
        a_ack.map(|ack| ack - e),
        b_ack.map(|ack| ack - (b + wave_b.len() as i64 * 100))
    );
    measurement::push_raw_observation(
        "hw_n47_raw_tx_rate_on_an_open_streamer",
        1,
        serde_json::json!({ "a": a, "e": e, "b": b, "a_ack": a_ack, "b_ack": b_ack, "control": [control_r1, control_r2], "onsets": [onset1, onset2],
            "delay": delay2, "a_tail": a_tail, "b_tone": b_tone, "applied_rate": applied.rate, "applied_freq": applied.freq, "reports": reports.len() }),
    );
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_iii_raw_rx_restart_fill() {
    // The receive restart's leading fill per rate (2026-11-05: about 13 exact-zero samples, then a rise, at 1 MS/s; INFERRED DDC
    // filter fill). The probe is `iii::restart_fill_probe`; each rate's verdict is iii::restart_rate_verdict, and FAIL only when a
    // first block is off its planned tick.
    let fills = iii::restart_fill_probe(Arc::new(probe_device::ProbeDevice::new(raw())), &iii::RESTART_RATES, iii::RESTARTS);
    let mut failures = Vec::new();
    let mut observations = Vec::new();
    for fill in fills {
        let outcome = iii::restart_rate_verdict(fill.rate, &fill.trials, iii::RESTART_TONE_HZ, n47::TONE_TOLERANCE_HZ);
        print_verdict(&format!("n47 raw rx restart fill at {:.0} S/s (T2, note 48)", fill.rate), &outcome);
        if matches!(outcome, Verdict::Fail(_)) {
            failures.push(fill.rate);
        }
        observations.push(fill.observed);
    }
    measurement::push_raw_observation("hw_iii_raw_rx_restart_fill", (iii::RESTART_RATES.len() * iii::RESTARTS) as u32, serde_json::json!({ "rates": observations }));
    assert!(failures.is_empty(), "restart FAIL at {failures:?} S/s");
}

/// T2: note 47 stage 3 on the production path. A receive stream runs at f1 with a 100 kHz tone repeated by the same
/// board's transmitter; a value submitted while it streams is refused with its Action id and the tone stays; a
/// stream-scoped `Stop`, two values and a timed `start_rx` then give a segment at f1 + 50 kHz whose first block is at
/// the planned origin and whose first millisecond holds the tone at 50 kHz. The antenna is not exercised (the loopback
/// is wired to one port). `radio.START_LEAD_SHORT` is counted, not a failure (KL-35: the profile lead is not re-measured).
#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47_rx_restart_with_new_values() {
    let device = usrp();
    let hz = pin_slot_a(&*device);
    let probe = Arc::new(probe_device::ProbeDevice::new(device));
    probe.keep_rx_blocks();
    let dir = TempDir::new();
    let profile = bench_profile(&*probe, &dir, serde_json::json!({}), bench_envelope(&*probe), true);
    let mut run = session_with(&profile, probe.clone(), &rx0_tx0(&profile));
    past_t0(&mut run, ms(10));
    past_tx_origin(&mut run);
    let (bytes, _) = waveform_of(&tone_wave(1e6, 60_000, 100e3));
    assert!(admitted(&run.submit(verb("start_repeat", resource("radio/tx/s0"), None, &[]), Some(&bytes)).unwrap()));
    wait(&mut run, ms(60));
    let first_origin = probe.rows().into_iter().find(|row| row["call"] == "rx_start").and_then(|row| row["at"].as_i64());
    let at_first = device_samples(&probe.rx_blocks());
    let first_tone = match first_origin {
        Some(origin) => n47::tone_hold_verdict(&at_first, origin + ms(10), origin + ms(50), 200, 100e3),
        None => Verdict::Inconclusive("no rx_start row records the first segment's origin".to_owned()),
    };
    verdict("n47 stage 3 (a): the first segment holds the 100 kHz tone", first_tone);

    // (b) a receive value while the stream runs: the Kernel admits it, the Provider refuses it with its id, and the
    // stream keeps its tone and its timestamps.
    let entry = run.submit(set("radio.rx.c0.frequency_hz", ezsdr_kernel::spec::Value::num(hz + 50e3).unwrap()), None).unwrap();
    let dispatched: Vec<u64> = match &entry.outcome {
        ezsdr_kernel::session::Outcome::Admitted { dispatched, .. } => dispatched.iter().map(|id| id.0).collect(),
        ezsdr_kernel::session::Outcome::Rejected { .. } => Vec::new(),
    };
    wait(&mut run, ms(30));
    let events = run.events(0);
    let refusals = events.iter().filter(|event| event.kind == kind("radio.COMMAND_REJECTED") && event.payload["action"].as_u64().is_some_and(|id| dispatched.contains(&id))).count();
    verdict("n47 stage 3 (b): a receive value while the stream runs is refused with its Action id", n47::streaming_value_verdict(admitted(&entry), refusals));
    let after_refusal = device_samples(&probe.rx_blocks());
    let after_tone = match after_refusal.last() {
        Some((tick, _)) => n47::tone_hold_verdict(&after_refusal, tick - ms(20), *tick, 200, 100e3),
        None => Verdict::Inconclusive("no block after the refused value".to_owned()),
    };
    verdict("n47 stage 3 (b): the refused value leaves the stream at f1 without a gap", after_tone);

    // (c) Stop only the receive stream; set the new values; a timed start; the new segment at f1 + 50 kHz.
    let stop = run.submit(ezsdr_kernel::session::SessionAction::Stop { target: Some(resource("radio/rx/s0")) }, None).unwrap();
    assert!(admitted(&stop), "the receive Stop: {:?}", stop.outcome);
    for (key, value) in [("radio.rx.c0.frequency_hz", hz + 50e3), ("radio.rx.c0.gain_db", 6.0)] {
        let entry = run.submit(set(key, ezsdr_kernel::spec::Value::num(value).unwrap()), None).unwrap();
        assert!(admitted(&entry), "{key} on the stopped stream: {:?}", entry.outcome);
    }
    // RM-25 moves a request that is earlier than the previous cut plus the lead, or the ready instant plus the lead, to a
    // later lattice instant (bench 2026-11-05: a request 50 ms after the stop moved by 5.88 ms). The request is therefore
    // 200 ms ahead and on the 1 MS/s lattice, so the booked origin should equal it; the origin the Module booked is read
    // from its registered SampleClock below, never from the request or the device call.
    let ahead = after_ticks(&run, ms(200));
    let requested_tick = align_to(ahead.ticks_in(ahead.domain()).expect("the request in root ticks"), 200);
    let requested = TimePoint::new(ahead.domain(), requested_tick);
    // A capture from the request shows the published first block there, and its continuity carries the Sink's
    // GAP_BEFORE when the block began later.
    let capture = verb("capture", output("rec"), Some(requested), &[("sink.capture_samples", ezsdr_kernel::spec::Value::from(10_000))]);
    assert!(admitted(&run.submit(capture, None).unwrap()), "the capture at the restart's origin");
    let rx_starts_before = probe.count("rx_start");
    let clocks_before = run.sample_clocks().len();
    let start = run.submit(verb("start_rx", resource("radio/rx/s0"), Some(requested), &[]), None).unwrap();
    assert!(admitted(&start), "the timed restart: {:?}", start.outcome);
    wait(&mut run, ms(280));
    // The Module registers the restart's SampleClock at its first block (UR-17); its origin is the booked instant.
    let clocks = run.sample_clocks();
    let booked = (clocks.len() > clocks_before)
        .then(|| {
            clocks.iter().rev().find(|clock| clock.stream().is_some_and(|s| s.to_string().ends_with("usrp/rx/s0")) && clock.ended_at.is_none()).and_then(|clock| clock.origin.ticks_in(clock.root).ok())
        })
        .flatten();
    println!("n47 stage 3 (c): requested {requested_tick}, booked origin {booked:?}");
    let planned_tick = booked.unwrap_or(requested_tick);
    // The quiet baseline is measured only after the transmit repeat is stopped, never from an interval in which the
    // receive was stopped (a stopped receive has no samples at all).
    let stop_repeat = run.submit(ezsdr_kernel::session::SessionAction::Stop { target: Some(resource("radio/tx/s0")) }, None).unwrap();
    assert!(admitted(&stop_repeat), "stopping the transmit repeat: {:?}", stop_repeat.outcome);
    wait(&mut run, ms(40));
    let manifest = run.finish();
    let blocks = device_samples(&probe.rx_blocks());
    let starts: Vec<Json> = probe.rows().into_iter().filter(|row| row["call"] == "rx_start").skip(rx_starts_before).collect();
    let origin = starts.first().and_then(|row| row["at"].as_i64());
    let first = n47::first_tick_at_or_after(&probe_block_lengths(&probe), planned_tick);
    let published = manifest.artifacts.iter().find(|(o, _)| o.as_str() == "rec").and_then(|(_, list)| list.first());
    let gap_before = published.and_then(|artifact| artifact.continuity.first()).is_some_and(|map| !map.gaps.is_empty());
    // RM-25 never books before the request, and this request is far enough ahead to be booked as asked: a booked origin
    // other than the request is a timed start that was not honoured (v3's onTime behaviour), whatever the device did.
    let booked_verdict = match booked {
        Some(tick) if tick == requested_tick => Verdict::Pass(format!("the booked origin is the request {requested_tick}")),
        Some(tick) => Verdict::Fail(format!("the booked origin {tick} is not the request {requested_tick}")),
        None => Verdict::Inconclusive("no SampleClock registered for the restart".to_owned()),
    };
    verdict("n47 stage 3 (c): the timed restart is booked at its request", booked_verdict);
    verdict("n47 stage 3 (c): the device start and the published first block are at the booked origin, without GAP_BEFORE", n47::restart_origin_verdict(booked, origin, first, gap_before));
    let floor = blocks.last().and_then(|(last, _)| window_power_at(&blocks, last - ms(11), last - ms(1), 200));
    let first_window = match floor {
        Some(floor) => {
            let (outcome, fill) = n47::restart_tone_verdict(&blocks, planned_tick, 200, floor, 50e3);
            println!("n47 stage 3 (c): restart fill {fill:?} (exact-zero samples, onset sample, from the booked origin)");
            outcome
        }
        None => Verdict::Inconclusive("no quiet window after the transmit repeat stopped: the noise floor is not measured".to_owned()),
    };
    verdict("n47 stage 3 (c): the new segment's first millisecond holds the tone at 50 kHz", first_window);
    let late = events_of(&manifest, "radio.LATE_COMMAND").len();
    verdict("n47 stage 3 (c): the restart is not reported late", n47::restart_late_verdict(late));
    let short = events_of(&manifest, "radio.START_LEAD_SHORT").len();
    println!("n47 stage 3 (c): radio.START_LEAD_SHORT counted {short} (reported, not a FAIL: the profile lead is not yet re-measured, KL-35)");
    match probe.rows().into_iter().find(|row| row["call"] == "rx_start").and_then(|row| row["at"].as_i64()) {
        Some(origin0) => {
            let blocks_at = probe_block_lengths(&probe);
            let before = blocks_at.iter().filter(|(tick, _)| *tick >= origin0 && *tick < planned_tick).copied().collect::<Vec<_>>();
            verdict("n47 stage 3 (b): the first segment has no gap across the refusal", n47::continuity_verdict(&before, 200, origin0, planned_tick));
        }
        None => verdict("n47 stage 3 (b): the first segment has no gap across the refusal", Verdict::Inconclusive("no rx_start row records the first segment's origin".to_owned())),
    }
    // (d) the read-back is the configure's: `Core::configure` records claimed/read_back/difference and the Manifest
    // exports them as `applied`. This is not a fresh measurement of the device after the Run.
    let applied = section(&manifest, "applied").as_array().cloned().unwrap_or_default();
    let read = |leaf: &str| applied.iter().rev().find(|row| row["key"].as_str().is_some_and(|key| key == format!("radio.rx.c0.{leaf}").as_str())).cloned();
    for (leaf, asked) in [("frequency_hz", hz + 50e3), ("gain_db", 6.0)] {
        let row = read(leaf);
        let verdict_name = format!("n47 stage 3 (d): the configure read back the new {leaf} (configure-time read-back, not a post-Run measurement)");
        match row {
            Some(row) => verdict(&verdict_name, n47::readback_verdict(asked, row["claimed"].as_f64(), row["read_back"].as_f64(), row["difference"].as_f64())),
            None => verdict(&verdict_name, n47::readback_verdict(asked, None, None, None)),
        }
    }
    println!("n47 stage 3: antenna not exercised (the loopback is wired to one port).");
}

/// The probe's kept device blocks as `(first tick, samples)`.
fn probe_block_lengths(probe: &probe_device::ProbeDevice) -> Vec<(i64, usize)> {
    probe.rx_blocks().iter().map(|(first, samples)| (*first, samples.len())).collect()
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_noise_floor_receive() {
    // The quiet check after the ssh drop (plan/phase8/tools/ssh-drop-tx.sh): nothing transmitted, 20 000 receive samples; fewer than
    // 1 % of the 25-sample windows may count as the drop's tone (`quiet_check`: the drop's shape above 4 LSB amplitude). This test's own usrp()
    // call is the reopen. It relies on the Session's default receive gain of 0 dB (`receive_spec` does not pin it; INFERRED).
    let device = usrp();
    let hz = pin_slot_a(&*device);
    let dir = TempDir::new();
    let manifest = captured(spec_run(&receive_spec(1, 1e6, hz, Some(20_000)), &bench_profile(&*device, &dir, serde_json::json!({}), serde_json::json!({}), false), device, Default::default()));
    let (origin, per) = rx_clock(&manifest);
    let artifact = capture_of(&manifest, "rec");
    let first = origin + artifact.continuity[0].first.ticks_in(artifact.continuity[0].domain).unwrap() * per;
    let blocks = ticked(&read_capture(&artifact, 1).remove(0), first, per);
    let check = quiet_check(&blocks);
    let text = format!("{} of {} windows have the drop's tone; largest tone-shaped window {:.1} LSB", check.tone, check.windows, check.largest_lsb);
    let outcome = if check.tone * 100 < check.windows { Verdict::Pass(text) } else { Verdict::Fail(text) };
    verdict("noise floor: a quiet receive holds no drop tone (under 1 % of windows)", outcome);
}

/// The drop's carrier (ssh-drop-driver.py: `frequency={0: 1e9}`), and the monitor's block and start stretch at 1 MS/s.
const DROP_CARRIER_HZ: f64 = 1e9;
const MONITOR_BLOCK_SAMPLES: usize = 200_000;
const MONITOR_START_SAMPLES: usize = 1_000_000;

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_rx_tone_monitor() {
    // The ssh drop's independent receiver (plan/phase8/tools/rx-monitor.sh): slot A receives at 1 MS/s, continuously, and every 200 ms
    // appends `<unix ms> <tone|quiet|unknown>` to EZSDR_MONITOR_OUT, flushed. Nothing is transmitted. The first second is the noise
    // floor: a sustained drop tone there refuses the start. EZSDR_MONITOR_HZ overrides the carrier; EZSDR_MONITOR_SECONDS (default 180)
    // sets the run. The loop ends at the deadline or when EZSDR_MONITOR_STOP (the stop file) exists, and then stops and closes the receive.
    let device = raw();
    pin_slot_a(&*device);
    let hz = std::env::var("EZSDR_MONITOR_HZ").map_or(DROP_CARRIER_HZ, |text| text.parse().expect("EZSDR_MONITOR_HZ is a frequency in hertz"));
    let out = std::env::var("EZSDR_MONITOR_OUT").expect("EZSDR_MONITOR_OUT names the state file");
    let stop = std::env::var("EZSDR_MONITOR_STOP").expect("EZSDR_MONITOR_STOP names the stop file");
    let mut file = std::fs::File::create(&out).unwrap_or_else(|error| panic!("{out}: {error}"));
    raw_rx(&*device, 1e6, hz);
    device.rx_start(0, align_to(device.time_now().unwrap() + 200 * TICKS_PER_MS, 200)).unwrap();
    let deadline = Instant::now() + Wall::from_secs(env_seconds("EZSDR_MONITOR_SECONDS", 180));
    let mut pending: Vec<common::tone::Slot> = Vec::new();
    let mut started = false;
    let mut noise = None;
    let mut written: std::io::Result<()> = Ok(());
    'run: while Instant::now() < deadline && !std::path::Path::new(&stop).exists() {
        match device.rx_recv(0, 10_000, Wall::from_millis(100), false) {
            ezsdr_radio_uhd::RxRecv::Samples { first_tick, samples } => {
                started = true;
                pending.extend(samples[0].iter().enumerate().map(|(i, s)| Some((first_tick + i as i64 * PER_1MSPS, ezsdr_radio_uhd::cf32_from_iq(*s)))));
            }
            // One gap marker per gap: a block that holds one reads `unknown`.
            _ if started && pending.last() != Some(&None) => pending.push(None),
            _ => {}
        }
        if noise.is_none() && pending.len() >= MONITOR_START_SAMPLES {
            let second: Vec<_> = pending.drain(..MONITOR_START_SAMPLES).collect();
            let floor = match monitor_floor(&second) {
                Ok(floor) => floor,
                Err(why) => {
                    device.rx_stop(0).unwrap();
                    device.rx_close(0);
                    panic!("the monitor does not start: {why}");
                }
            };
            println!("rx monitor: {hz} Hz, noise floor {floor:e}, writing {out}");
            noise = Some(floor);
        }
        let Some(floor) = noise else { continue };
        while pending.len() >= MONITOR_BLOCK_SAMPLES {
            let block: Vec<_> = pending.drain(..MONITOR_BLOCK_SAMPLES).collect();
            let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
            let last = block.last().copied().flatten().map(|(tick, _)| tick);
            let line = writeln!(file, "{at} {}", dated_reading(monitor_reading(&block, floor), last, device.time_now().unwrap())).and_then(|()| file.flush());
            if let Err(error) = line {
                written = Err(error);
                break 'run;
            }
        }
    }
    device.rx_stop(0).unwrap();
    device.rx_close(0);
    written.unwrap_or_else(|error| panic!("{out}: {error}"));
}

// ---------------------------------------------------------------- note 47 stage 5 (bench 2026-11-07)
//
// The record's values come from `ezsdr_radio::staging` (`iii::head_front`, `stop_sample`) and the profile's constants: a closed head of at
// most 32 transmitted samples fronts at its padded end plus `max(3, ceil(15 us x rate))` (RM-15, UR-22). The loop's delay is
// B6's 44 samples unless a trial calibrates it from the onset of its first repeat or burst (S5). Each VERDICT is a pure function in `iii.rs`.

/// Prints the verdict of `claim` and records a FAIL in `failures`.
fn record(failures: &mut Vec<String>, claim: &str, outcome: Verdict) {
    print_verdict(claim, &outcome);
    if matches!(outcome, Verdict::Fail(_)) {
        failures.push(claim.to_owned());
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47s5_front_after_a_short_burst() {
    // T2 (stage 5, UR-22, RM-15, S9): a booking at the record's front after a head of n samples plays on time, on the Module at the rates of
    // `n47s5::FRONT_RATES` (1 to 200 MS/s). The front is `iii::head_front` (the padded end plus `iii::gap_at(rate)`). S7: "on time" needs the tone's onset in the capture.
    let device = usrp();
    pin_slot_a(&*device);
    let mut failures = Vec::new();
    // All six rates on the bench profile: `bench_profile` sets `link_gbps: [10]`, so RM-32's limit (1e9 B/s) is above what 200 MS/s needs (8e8 B/s).
    for rate in n47s5::FRONT_RATES {
        for samples in [1usize, 2, 3, 4, 10, 32] {
            let dir = TempDir::new();
            let probe = Arc::new(probe_device::ProbeDevice::new(device.clone()));
            let trial = n47s5::front_trial(tx_session_at(probe.clone(), &dir, Some(rate)), samples, rate);
            let claim = format!("T2 front after a {samples}-sample head at {rate} S/s, booked at +{} samples (RM-15, UR-22)", iii::head_front(0, samples as i64, rate));
            record(&mut failures, &claim, n47s5::front_outcome(&trial));
            for send in n47s5::data_sends(&probe) {
                println!(
                    "{claim}: T2 send: at {}, samples {}, sob {}, eob {}, accepted {}, host_before_ns {}, host_after_ns {}",
                    send["at"], send["sample_counts"], send["sob"], send["eob"], send["result"], send["host_before_ns"], send["host_after_ns"]
                );
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47s5_a_long_close_at_100_and_200_msps() {
    // Step F, the margin check: a Session burst of 20 000 samples (the Module's first send is large, the device burst closes with its held tail)
    // and the next timed burst at the record's front, the payload end plus four. The bench's measured minimum after a long close at 200 MS/s is
    // exactly three samples, so this is the check of the margin the rule keeps. Judged on the BurstAcks and no late or underflow report.
    let device = usrp();
    pin_slot_a(&*device);
    let mut failures = Vec::new();
    for rate in [100e6, 200e6] {
        for trial in 0..4 {
            let dir = TempDir::new();
            let probe = Arc::new(probe_device::ProbeDevice::new(device.clone()));
            let outcome = n47s5::long_close_outcome(&n47s5::long_close_trial(tx_session_at(probe.clone(), &dir, Some(rate)), &probe, rate));
            record(&mut failures, &format!("long close at {rate} S/s, trial {trial}: the next burst at the payload end + 4 (RM-15, UR-22)"), outcome);
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47s5_raw_front_gaps() {
    // T2's raw side (an observation, no VERDICT beyond complete or incomplete): the device's own gaps after a first burst of n samples,
    // each sent as the Module sends it (padded to four for n ≤ 3), at each rate of `n47s5::FRONT_RATES`. The record's front is `g` samples past
    // the device's padded end (`iii::head_front` − padded length = `iii::gap_at(rate)`, unit-tested), so gap `g` is the front. The second burst
    // is 100 samples, one closed send: a short-B observation, which plays at gap 1 after any short head (VERIFIED 2026-11-09), so it does not
    // test the front. The long burst of `hw_n47s5_long_b_after_a_short_head_gap_below_and_at_the_front` does.
    let device = raw();
    let mut rows = Vec::new();
    for rate in n47s5::FRONT_RATES {
        raw_tx_ready(&*device, rate);
        let gap = iii::gap_at(rate);
        for samples in [1usize, 2, 3, 4, 10, 32] {
            for trial in raw_burst_gap_rows(&*device, rate, samples, &[0, 1, 3, gap - 1, gap], 4) {
                let acks = trial.codes.iter().filter(|code| code.as_str() == "BurstAck").count();
                let late = trial.codes.iter().filter(|code| code.as_str() == "TimeError").count();
                println!(
                    "T2 raw, {rate} S/s, {samples} samples (transmitted {}), gap {} from the device end: {} (late {late}); accepted {:?}; codes {:?}",
                    trial.padded,
                    trial.gap,
                    iii::gap_trial_outcome(acks),
                    trial.accepted,
                    trial.codes
                );
                let mut row = trial.json();
                row["rate_hz"] = serde_json::json!(rate);
                row["outcome"] = serde_json::json!(iii::gap_trial_outcome(acks));
                rows.push(row);
            }
        }
    }
    measurement::push_raw_observation("hw_n47s5_raw_front_gaps", 384, serde_json::json!({ "trials": rows }));
}

/// One T3 (f) trial on the USRP: its own probe and directory, kept until its verdict is read (`n47s5::held_tail_trial`).
fn held_tail(device: Arc<dyn Device>, c_offset: i64, after_join: Option<i64>) -> HeldTrial {
    let dir = TempDir::new();
    let probe = Arc::new(probe_device::ProbeDevice::new(device));
    let run = tx_session(probe.clone(), &dir);
    n47s5::held_tail_trial(run, probe, dir, c_offset, after_join)
}

/// One T3 (b) Session trial on the USRP.
fn stop_next(device: Arc<dyn Device>) -> StopTrial {
    let dir = TempDir::new();
    let probe = Arc::new(probe_device::ProbeDevice::new(device));
    let run = tx_session(probe.clone(), &dir);
    n47s5::stop_next_trial(run, probe, dir, None)
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47s5_held_tail_and_stop() {
    // T3 (stage 5, Q-4 (b), (f); R5-m5 (h)). (f): A's held tail closes at J(e); C at e+4 after J(e) is a separate device burst; C at e joins
    // A; C at e+1 after J(e) is refused at receipt by the Provider (its COMMAND_REJECTED names C). (b): the Session's next burst at the
    // record's first sample after a Stop, and the raw case of a burst closed by the Module's two zeros at cursor c, the next at c+5 (the front)
    // on time, c+3 and c+4 printed only, at each rate of `n47s5::FRONT_RATES`. (h): a 1–3-sample head at c−1, padded to c+3, its front at
    // c+3+g, and a booking at c+3+g, sent raw (the Session cannot place a Stop to the sample; the record's refusal below the front and
    // admission at it are unit-tested in `iii.rs`).
    let device = usrp();
    pin_slot_a(&*device);
    let mut failures = Vec::new();
    record(&mut failures, "T3 (f) C at e, booked before J(e): one device burst, no end-of-burst at e (the continuation)", n47s5::held_played_verdict(&held_tail(device.clone(), 0, None), 1));
    record(&mut failures, "T3 (f) C at e+4, booked after J(e): A's held tail closes at J(e); C is a separate device burst", n47s5::held_played_verdict(&held_tail(device.clone(), 4, Some(0)), 2));
    record(&mut failures, "T3 (f) C at e+1, booked after J(e): refused at receipt (RM-15); A plays alone", n47s5::held_refused_verdict(&held_tail(device.clone(), 1, Some(0))));
    let stop = stop_next(device.clone());
    let closes: Vec<Json> = n47s5::data_sends(&stop.probe).into_iter().filter(|row| row["eob"] == true).collect();
    println!("T3 (b) Session: the Stop at root {}; the next burst at root {}; the device's end-of-burst sends {closes:?}", stop.stop_root, stop.next_root);
    record(&mut failures, "Session: next burst at the record's stop sample (RM-16, the first sample after the Stop with the in-flight window)", n47s5::stop_next_verdict(&stop));
    record(&mut failures, "Session: the booking past the bound of any receipt within the margin plays (RM-16)", n47s5::stop_after_margin_verdict(&stop));
    for rate in n47s5::FRONT_RATES {
        raw_tx_ready(&*device, rate);
        let close_rows = raw_close_rows(&*device, rate, &[3, 4, 5], 4);
        for offset in [3i64, 4, 5] {
            let late: usize = close_rows.iter().filter(|(o, _)| *o == offset).map(|(_, codes)| codes.iter().filter(|code| code.as_str() == "TimeError").count()).sum();
            println!("T3 (b) raw, {rate} S/s, next burst at c+{offset} after a two-zero close: late {late} over {} trial(s)", close_rows.iter().filter(|(o, _)| *o == offset).count());
        }
        let close_json: Vec<Json> = close_rows.iter().map(|(offset, codes)| serde_json::json!({ "offset": offset, "codes": codes })).collect();
        measurement::push_raw_observation("hw_n47s5_held_tail_and_stop", 12, serde_json::json!({ "rate_hz": rate, "raw_close": close_json }));
        record(
            &mut failures,
            &format!(
                "T3 (b) raw, {rate} S/s: after a burst closed by the Module's two zeros at c, the next burst at c+5 is on time (c+3 and c+4 printed only; the record's front after a no-tail close)"
            ),
            iii::close_pair_verdict(&close_rows),
        );
        let gap = iii::gap_at(rate);
        let mut raw_trials = Vec::new();
        for samples in [1usize, 2, 3] {
            raw_trials.extend(raw_burst_gap_rows(&*device, rate, samples, &[gap], 4).into_iter().map(|trial| trial.codes));
        }
        record(
            &mut failures,
            &format!("T3 (h) R5-m5, {rate} S/s: a 1–3-sample head padded to c+3, and a booking at its front c+3+{gap}, raw (the device's geometry, RM-15)"),
            iii::raw_pair_verdict(&raw_trials),
        );
    }
    assert!(failures.is_empty(), "{failures:?}");
}

/// N-H1's trial: a closed head of `samples` (padded to four for 1 to 3), then a 10 000-sample burst `gap` samples after the head's padded end,
/// sent in the form of the reproduction's `sweep` case (a timed first send of 1 996 samples, timed sends of 1 996, and a timed close of the
/// last sample and a zero). Returns the async codes.
fn long_b_after_head(device: &dyn Device, rate: f64, samples: usize, gap: i64) -> Vec<String> {
    let per = (MCR as f64 / rate).round() as i64;
    let padded = samples.max(ezsdr_radio_uhd::device::MIN_FIRST_SEND);
    let mut head = iq(&transmit_samples(samples));
    head.resize(padded, ezsdr_radio_uhd::Iq::default());
    let body = iq(&transmit_samples(10_000));
    let (tone, last) = body.split_at(body.len() - 1);
    let t0 = (device.time_now().unwrap() + RAW_LEAD_TICKS) / per * per;
    device.tx_send(0, &[&head], Some(t0), true, true, Wall::from_millis(100)).unwrap();
    let b_start = t0 + (padded as i64 + gap) * per;
    let mut off = 0;
    while off < tone.len() {
        let k = 1_996.min(tone.len() - off);
        device.tx_send(0, &[&tone[off..off + k]], Some(b_start + off as i64 * per), off == 0, false, Wall::from_millis(100)).unwrap();
        off += k;
    }
    device.tx_send(0, &[&[last[0], ezsdr_radio_uhd::Iq::default()]], Some(b_start + tone.len() as i64 * per), false, true, Wall::from_millis(100)).unwrap();
    async_codes(device, Wall::from_millis(150))
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47s5_long_b_after_a_short_head_gap_below_and_at_the_front() {
    // N-H1 (B2, sequence 10, m5): the front after a closed head of 1, 4, 10 and 16 samples, judged on a long burst, at each rate of
    // `n47s5::FRONT_RATES`. The 100-sample closed burst of `hw_n47s5_raw_front_gaps` plays at gap 1 after any short head (VERIFIED 2026-11-09),
    // so only this one separates the rule. Gap `g` = `iii::gap_at(rate)` (the record's front) must give two acknowledgements and no late
    // report. Gap `g - 1` is printed: at 1 MS/s with a padded four-sample head the long burst was late at 9 (the table of design/18 UR-22).
    let device = raw();
    let mut failures = Vec::new();
    let mut rows = Vec::new();
    for rate in n47s5::FRONT_RATES {
        raw_tx_ready(&*device, rate);
        let front = iii::gap_at(rate);
        let mut at_front = Vec::new();
        for samples in [1usize, 4, 10, 16] {
            for gap in [front - 1, front] {
                for _ in 0..4 {
                    let codes = long_b_after_head(&*device, rate, samples, gap);
                    println!("N-H1 long B after a {samples}-sample head at {rate} S/s, gap {gap} from the padded end: codes {codes:?}");
                    if gap == front {
                        at_front.push(codes.clone());
                    }
                    rows.push(serde_json::json!({ "rate_hz": rate, "samples": samples, "gap": gap, "codes": codes }));
                }
            }
        }
        record(
            &mut failures,
            &format!("N-H1 long B at the front (gap {front}) at {rate} S/s after a head of 1, 4, 10 and 16 samples: two acknowledgements, no late or underflow report (RM-15, UR-22)"),
            iii::raw_pair_verdict(&at_front),
        );
    }
    measurement::push_raw_observation("hw_n47s5_long_b_after_a_short_head", 32, serde_json::json!({ "trials": rows }));
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47s5_repeat_switch() {
    // T4 (stage 5, Q-4 (d), (g)): the switch's boundary on the Module, untimed and timed. The tone is 100 kHz before the boundary and
    // 200 kHz after it, the power holds across it, and the device sends no end-of-burst or start-of-burst at it (S4, from the ProbeDevice).
    let device = usrp();
    pin_slot_a(&*device);
    let mut failures = Vec::new();
    for timed in [false, true] {
        let probe = Arc::new(probe_device::ProbeDevice::new(device.clone()));
        let dir = TempDir::new();
        let trial = n47s5::repeat_switch_trial(tx_session(probe.clone(), &dir), probe, timed);
        let claim = format!("T4 repeat switch, {} (RM-37, UR-38, stage 5)", if timed { "timed at a future instant" } else { "untimed" });
        record(&mut failures, &claim, n47s5::repeat_switch_verdict(&trial));
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n47s5_untimed() {
    // T5 (stage 5, RM-15 `place_untimed`): (1) an untimed repeat after a Stop is admitted and transmits; (2) an untimed burst booked while a
    // timed one plays is placed after it and plays on time (S7: the onset of its tone, against its applied target).
    let device = usrp();
    pin_slot_a(&*device);
    let mut failures = Vec::new();
    let dir = TempDir::new();
    record(&mut failures, "T5 (1) an untimed repeat after a Stop is admitted and transmits (RM-15, stage 5)", n47s5::untimed_repeat_outcome(tx_session(device.clone(), &dir)));
    let dir = TempDir::new();
    record(
        &mut failures,
        "T5 (2) an untimed burst booked while a timed one plays is placed after it and plays on time (RM-15, stage 5)",
        n47s5::untimed_burst_outcome(tx_session(device.clone(), &dir)),
    );
    assert!(failures.is_empty(), "{failures:?}");
}

/// Prints each claim's VERDICT line and fails when one is a FAIL: the sweeps' and probes' shared ending.
fn print_and_assert_no_fail(name: &str, verdicts: &[(String, Verdict)]) {
    for (claim, outcome) in verdicts {
        print_verdict(claim, outcome);
    }
    let failed = verdicts.iter().filter(|(_, outcome)| matches!(outcome, Verdict::Fail(_))).count();
    assert_eq!(failed, 0, "{name}: {failed} claim(s) FAILed; their VERDICT lines say why");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_rxzeros_sweep() {
    // Item 11, direction D: leading zeros after a receive restart by DDC half-band count. 35 cells (plan/phase8/bench.md, 2026-11-15), the tone source
    // transmits at gain 0, +10 and +20 dB (attenuator in the loopback; owner's confirmation first). Each trial prints an `RXZ trial` line with the first
    // 40 samples; each cell an `RXZ cell` line and a VERDICT; the decision rule (`bench1115::RXZ_RULE`) is printed first and last. The device's whole life
    // is bounded to 30 min (the sweep takes about 10).
    bounded(Wall::from_secs(1800), "hw_rxzeros_sweep", || {
        let device = raw();
        let runs = common::bench1115::zeros_sweep(&*device, &common::bench1115::zeros_cells());
        let verdicts = common::bench1115::zeros_report(&runs);
        drop(device);
        print_and_assert_no_fail("rxzeros", &verdicts);
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_rxzeros_pn() {
    // Are the zeros after a receive restart the filter's group delay (the signal on time, the zeros replacing samples) or a shift (the signal z samples
    // late)? A PN at gain 0 dB, sent at the receive rate from a timed tick and running through the trial, is located by cross-correlation in a continuous
    // capture (1 s settled) and in the samples after a restart's zeros; each trial prints an `RXZPN trial` line, each rate an `RXZPN cell` line and a VERDICT,
    // and the rule (`bench1115::PNZ_RULE`) is printed first and last. 8 rates x 11 trials (the first is a warm-up) of about 2 s each; bounded to 20 min.
    // Transmits (attenuator in the loopback; owner's confirmation first). A separate test, not a phase of `hw_rxzeros_sweep`: it can run alone, its transmit
    // rate follows the receive rate (the tone source of the sweep stays at 1 MS/s), and its FAIL means something else (no PN in the capture).
    bounded(Wall::from_secs(1200), "hw_rxzeros_pn", || {
        let device = raw();
        let runs = common::bench1115::pn_sweep(&*device, &common::bench1115::pn_cells());
        let verdicts = common::bench1115::pn_report(&runs);
        drop(device);
        print_and_assert_no_fail("rxzeros_pn", &verdicts);
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_75_t3_probes() {
    // #75 (options.md §2.4 and the Fable review): (a) a timed burst B after a reopen that skips T3, against a control that sends it, at 1 and 200 MS/s;
    // (b) an old burst's ACK on the new streamer; (c) the T3 ACK read 150 ms late. Transmits (zeros and 1 ms tones at gain 0, attenuator in the loopback).
    // A FAIL is a fact about the hardware, not a defect: the decision lines say what each result decides. Bounded to 15 min (about 5).
    bounded(Wall::from_secs(900), "hw_75_t3_probes", || {
        use common::bench1115::*;
        let device = raw();
        let skip = skip_probe(&*device, &SKIP_RATES, P75_TRIALS);
        let mut verdicts = skip_report(&skip);
        println!("{}", skip_decision(&skip, &SKIP_RATES, P75_TRIALS));
        let rest = routing_and_late_probe(&*device, &ROUTING_RATES, P75_TRIALS);
        for line in routing_decision(&rest, &ROUTING_RATES, P75_TRIALS) {
            println!("{line}");
        }
        verdicts.extend(rest);
        drop(device);
        print_and_assert_no_fail("n75", &verdicts);
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_75_open_flush_sweep() {
    // #75 (3): the open-time T3 at `arm` on a raw streamer, 1, 2 and 10 MS/s x one and two channels, ten trials a cell, with the open's and the flush's wall
    // time. A two-channel cell the board layout cannot run (it needs an OBX or UBX in both slots) is reported as not runnable. Transmits four zero
    // samples a trial (attenuator in the loopback). The two-channel cells also transmit on slot B, so they run only with `EZSDR_SLOT_B_ATTENUATOR_CONFIRMED=1`
    // (the owner confirmed slot B's attenuator after any board swap). Bounded to 15 min (about 2).
    bounded(Wall::from_secs(900), "hw_75_open_flush_sweep", || {
        use common::bench1115::*;
        let device = raw();
        let slot_b_confirmed = std::env::var(SLOT_B_CONFIRMED).is_ok_and(|value| value == "1");
        let verdicts = open_flush_sweep(&*device, &FLUSH_RATES, FLUSH_TRIALS, slot_b_confirmed);
        let waived = std::env::var(TWO_CHANNEL_WAIVER).is_ok_and(|value| value == "1");
        println!("{}", open_flush_decision(&verdicts, &FLUSH_RATES, FLUSH_TRIALS, waived));
        drop(device);
        print_and_assert_no_fail("open flush", &verdicts);
    });
}

/// The values of the named environment variables that are set.
fn env_values(names: &[&str]) -> std::collections::BTreeMap<String, String> {
    names.iter().filter_map(|name| std::env::var(name).ok().map(|value| ((*name).to_owned(), value))).collect()
}

/// The 2026-11-15 stage-4 tools open the device on a guarded handle with slot A alone as the layout (a CBX in slot B is never transmitted on), refusing
/// anything but a UBX or an OBX at 1 GHz, and return the handle and its guard.
fn slot_a_guarded() -> (Arc<measurement::GuardedDevice>, Arc<dyn Device>) {
    let guard = measurement::open_record_guard(|| ezsdr_radio_uhd::open(&args()).expect("the USRP opens"));
    let device: Arc<dyn Device> = guard.clone();
    iii::pin_to_slot_a(&*device).expect("slot A alone is the receive and transmit channel");
    pin_slot_a(&*device);
    (guard, device)
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_s2_throughput_repeats() {
    // S2 (stage 4, D1 and D2): one-channel throughput repeated through the record's own stage runner (`run_stage`): RX and TX at 100 and 200 MS/s, `EZSDR_S2_TRIALS` (10)
    // Runs of `EZSDR_S2_SECONDS` (60) each, and the duplex pairs RX 200 + TX 100 and RX 100 + TX 100, `EZSDR_S2_DUPLEX_TRIALS` (5) each; `EZSDR_S2_CELLS` runs some. A row per
    // trial and a decision line per cell (`s4bench`); a device failure is a row, not a failed test. Transmits on slot A at 1 GHz (attenuator in the loopback; owner's
    // confirmation first). The device's whole life is bounded.
    let env = env_values(&[&["EZSDR_S2_TRIALS", "EZSDR_S2_DUPLEX_TRIALS", "EZSDR_S2_SECONDS", "EZSDR_S2_CELLS"][..], &measurement::MeasurementPlan::ENV_NAMES[..]].concat());
    let count = |name: &str, default: u64| measurement::env_count(&env, name, default).unwrap_or_else(|error| panic!("{error}"));
    let seconds = count("EZSDR_S2_SECONDS", 60);
    let plan = measurement::MeasurementPlan { throughput_seconds: seconds, ..measurement::MeasurementPlan::from_env(&env).expect("the measurement plan's values are valid before opening the USRP") };
    let cells = common::s4bench::s2_select(
        common::s4bench::s2_cells(common::s4bench::S2_RATES, count("EZSDR_S2_TRIALS", 10) as usize, count("EZSDR_S2_DUPLEX_TRIALS", 5) as usize),
        env.get("EZSDR_S2_CELLS").map(String::as_str),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let limit = common::s4bench::s2_planned_seconds(&cells, seconds) * 5 / 4 + 900;
    println!("S2: slot A, {seconds} s a trial, waveform {} samples, cells {:?}, bound {limit} s", plan.tx_waveform_samples, cells.iter().map(|cell| (&cell.id, cell.trials)).collect::<Vec<_>>());
    bounded(Wall::from_secs(limit), "hw_s2_throughput_repeats", move || {
        let (guard, device) = slot_a_guarded();
        let dir = TempDir::new();
        let doc = bench_profile(&*device, &dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
        let binding = measurement::radio_binding(&doc).expect("the bench profile's radio binding");
        let described = measurement::description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN).expect("the bound layout");
        let wire_bytes = u64::try_from(described.performance.wire_bytes_per_sample).expect("wire bytes per sample is positive");
        let run = common::s4bench::s2_run(&cells, |stage| measurement::run_stage(device.clone(), &plan, stage, wire_bytes), || guard.latched());
        for line in common::s4bench::s2_decisions(&run, seconds) {
            println!("{line}");
        }
        drop(device);
        drop(guard);
        assert!(run.stopped.is_none(), "S2 stopped early: {:?}", run.stopped);
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_t200_record_stage() {
    // T200 (stage 4, D2 and KL-5): the record suite's 200 MS/s transmit stage (`measure_tx_throughput`: its Spec, its waveform, its judgement) alone, `EZSDR_T200_RUNS` (3) times
    // on one handle, with the record's plan (`EZSDR_MEASURE_THROUGHPUT_SECS` 60 s, `EZSDR_TX_WAVEFORM_SAMPLES` 1 000). Compare with `hw_tx200_hot_path_probe` at
    // EZSDR_TX200_SECONDS=300 and the bare-UHD script `plan/phase8/tools/t200-bare-uhd.sh`. Transmits on slot A at 1 GHz (attenuator in the loopback; owner's confirmation first).
    let env = env_values(&[&["EZSDR_T200_RUNS"][..], &measurement::MeasurementPlan::ENV_NAMES[..]].concat());
    let runs = measurement::env_count(&env, "EZSDR_T200_RUNS", 3).unwrap_or_else(|error| panic!("{error}")) as usize;
    let plan = measurement::MeasurementPlan::from_env(&env).expect("the measurement plan's values are valid before opening the USRP");
    let limit = runs as u64 * (plan.throughput_seconds + 60) + 900;
    println!("T200: slot A, {runs} runs of {} s, waveform {} samples, bound {limit} s", plan.throughput_seconds, plan.tx_waveform_samples);
    bounded(Wall::from_secs(limit), "hw_t200_record_stage", move || {
        let (guard, device) = slot_a_guarded();
        let plan = measurement::MeasurementPlan { tx_throughput_rates_hz: vec![common::s4bench::T200_RATE_HZ], ..plan };
        let (done, stopped) = common::s4bench::t200_runs(&device, &plan, runs, || guard.latched());
        println!("{}", common::s4bench::t200_decision(&done, runs, &plan, stopped.as_deref()));
        drop(device);
        drop(guard);
        assert!(stopped.is_none(), "T200 stopped early: {stopped:?}");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_s5_lead_rungs() {
    // S5 (stage 4, D3 and D4): the record's command-lead group at TX 1, 10 and 100 MS/s with rungs 3.5/4/4.5/5 ms, and its receive start-lead group at 10 and 100 MS/s
    // (`restart-same`, `restart-retune`) with rungs 3/4/5/7.5/10 ms, 100 trials a rung, then the receive group again on two channels: receive on slot A and slot B from the
    // device's own front ends, transmit on slot A only, nothing transmitted. Every value is the plan's: `EZSDR_MEASURE_*` names override them (`s4bench::s5_plan`). Transmits
    // on slot A at 1 GHz only in the command-lead pass (attenuator in the loopback; owner's confirmation first); the two-channel pass transmits nothing.
    let env = env_values(&measurement::MeasurementPlan::ENV_NAMES);
    let plan = common::s4bench::s5_plan(&env).expect("the S5 plan's values are valid before opening the USRP");
    let limit = common::s4bench::s5_planned_seconds(&plan) + 900;
    println!(
        "S5: command leads {:?} ns at TX {:?} Hz; start leads {:?} ns at RX {:?} Hz; {} trials a rung; bound {limit} s",
        plan.timed_command_leads_ns, plan.timed_command_tx_rates_hz, plan.rx_start_leads_ns, plan.rx_start_rates_hz, plan.step_trials
    );
    bounded(Wall::from_secs(limit), "hw_s5_lead_rungs", move || {
        let (guard, device) = slot_a_guarded();
        let stopped = common::s4bench::s5_passes(&device, &plan, &mut |line| println!("{line}"));
        let latched = guard.latched();
        drop(device);
        drop(guard);
        assert!(stopped.is_none() && latched.is_none(), "S5 stopped early: {stopped:?}, latch {latched:?}");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_s5_rx_start_lead() {
    // The receive start-lead pass of `hw_s5_lead_rungs` alone, at one channel: both conditions at each of `EZSDR_MEASURE_RX_START_RATES_HZ` (10 and 100 MS/s), rungs 3/4/5/7.5/10 ms,
    // 100 trials a rung, every value the plan's (`s4bench::s5_plan`). Receive only: it transmits nothing, so no attenuator is needed. The decision line reads every trial `Success`
    // at the 10 ms rung; a dropped probe row is an error (the probe's record is cleared per trial; a trial that did not start without a drop is `Incomplete` and shows in the decision line), and `lead_left_ns` should show no downward trend over a rung's trials.
    let env = env_values(&measurement::MeasurementPlan::ENV_NAMES);
    let plan = common::s4bench::s5_plan(&env).expect("the S5 plan's values are valid before opening the USRP");
    let limit = common::s4bench::s5_planned_seconds(&plan) + 900;
    println!("S5 rx start lead: start leads {:?} ns at RX {:?} Hz; {} trials a rung; bound {limit} s", plan.rx_start_leads_ns, plan.rx_start_rates_hz, plan.step_trials);
    bounded(Wall::from_secs(limit), "hw_s5_rx_start_lead", move || {
        let (guard, device) = slot_a_guarded();
        let (lines, error) = common::s4bench::s5_rx_start_lead(&device, &measurement::MeasurementPlan { rx_start_channels: 1, ..plan });
        lines.iter().for_each(|line| println!("{line}"));
        let latched = guard.latched();
        drop(device);
        drop(guard);
        assert!(error.is_none() && latched.is_none(), "S5 rx start lead stopped early: {error:?}, latch {latched:?}");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_s4_overflow_gap() {
    // S4 (stage 4, D5): the record's overflow Run (`overflow_trial`: a reader stall, then the restart) at 1/10/25/50/100/200 MS/s with the record's stall for each rate, `EZSDR_S4_TRIALS` (20)
    // each, then the stall-length sweep at `EZSDR_S4_STALL_RATE_HZ` (100 MS/s): `EZSDR_S4_STALLS_MS` (100,500,2000) ms. A row per trial with its restart-after-resume time (from the reader's
    // recorded resume instant, the `rx_stall` row) and the packet and block its Run recorded, a decision line per cell against the owner's stability criterion, then D5's bound (each trial against its
    // own cell's G + w, RM-17, from those two recorded values) and the stall figures. Receive only: no attenuator.
    // `EZSDR_S4_BLOCK_LEN` (absent: the Module's default) sets the receive block length of every Run; 65 536 at a low rate is the cell KL-15 names (all rate cells then run at
    // that block length, so read the 1 and 10 MS/s ones).
    // At most `OVERFLOW_CAPTURE_SAMPLES` = 1 sample is written; the gap is read from the published headers.
    let env = env_values(&[&["EZSDR_S4_TRIALS", "EZSDR_S4_STALL_RATE_HZ", "EZSDR_S4_STALLS_MS", "EZSDR_S4_BLOCK_LEN"][..], &measurement::MeasurementPlan::ENV_NAMES[..]].concat());
    let plan = measurement::MeasurementPlan::from_env(&env).expect("the measurement plan's values are valid before opening the USRP");
    let stalls = measurement::env_list(&env, "EZSDR_S4_STALLS_MS", &common::s4bench::S4_STALL_SWEEP_MS).unwrap_or_else(|error| panic!("{error}"));
    let sweep_rate = measurement::env_count(&env, "EZSDR_S4_STALL_RATE_HZ", common::s4bench::S4_STALL_SWEEP_RATE_HZ).unwrap_or_else(|error| panic!("{error}"));
    let block_len = common::s4bench::s4_block_len(&env).unwrap_or_else(|error| panic!("{error}"));
    let cells = common::s4bench::s4_cells(common::s4bench::s4_trials(&env).unwrap_or_else(|error| panic!("{error}")), sweep_rate, &stalls);
    let limit = common::s4bench::s4_planned_seconds(&cells, plan.overflow_after_ms) * 5 / 4 + 900;
    println!("S4: {} cells, {} ms before the stall, block_len {block_len:?}, bound {limit} s", cells.len(), plan.overflow_after_ms);
    bounded(Wall::from_secs(limit), "hw_s4_overflow_gap", move || {
        let (guard, device) = slot_a_guarded();
        if let Some(block_len) = block_len {
            set_selector_override(Some(common::s4bench::with_block_len(selector_override(), block_len)));
        }
        let run = common::s4bench::s4_run(&device, &cells, plan.overflow_after_ms, || guard.latched());
        for line in common::s4bench::s4_decisions(&run, sweep_rate) {
            println!("{line}");
        }
        drop(device);
        drop(guard);
        assert!(run.stopped.is_none(), "S4 stopped early: {:?}", run.stopped);
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_s9_restart_booked_after_an_overflow() {
    // S9 (stage 4b): a receive Stop and `start_rx` booked in a Session Run after an overflow, classified after the fact from the probe's
    // `rx_recv` rows. Receive only: no attenuator. The cells are `EZSDR_S9_TRIALS` (20) trials of each of `S9_RATE_STALLS_MS`'s two rates
    // (10 MS/s with a 2 000 ms stall, 100 MS/s with 500 ms), at the same values and retuned from the Session's initial 1 GHz to 999.5 MHz
    // (below the band edge of both boards), each targeting cell A (the booking made inside the restart gap, after the overflow result was read
    // and before the stream resumed; INCONCLUSIVE ("the stream had resumed before the booking") when it may have ended after the resume, when it
    // ended within a receive wait of UHD's own 50 ms restart ("booked within a receive wait of the device's own restart"), or when the trace holds
    // an overflow besides the stall's ("an overflow besides the stall's")) and cell B (the booking met the backlog the reader was returning; a
    // first block past index 0 needs a LATE_COMMAND, since a START_LEAD_SHORT start keeps its origin: RM-25). Read the `S9 decision` lines:
    // `exit 0` is not PASS. Cell B is reached by booking when the trace first shows a post-stall `samples` row, so `target B reached n of 20` can
    // be below 20: the booking can lose the race against the overflow result, which is a bench finding, not a failure. The device's drain (the
    // backlog) exists only on the USRP; the FakeDevice has no backlog and cannot show cell B. Run the whole test under H0 and under H4. The
    // probe's record holds 65 536 rows (`PROBE_ROW_LIMIT`); at 100 MS/s with the default block length one trial's trace is at most about 30 000
    // rows at `EZSDR_S9_AFTER_MS` 100 (INFERRED from the rate, the block length and the after + backlog + tail window), and a dropped row makes
    // the trial INCONCLUSIVE ("the probe dropped rows").
    let env = env_values(&["EZSDR_S9_TRIALS", "EZSDR_S9_AFTER_MS"]);
    let trials = measurement::env_count(&env, "EZSDR_S9_TRIALS", 20).unwrap_or_else(|error| panic!("{error}")) as usize;
    let after_ms = measurement::env_count(&env, "EZSDR_S9_AFTER_MS", 100).unwrap_or_else(|error| panic!("{error}"));
    let cells = common::s9bench::s9_cells(trials, &common::s9bench::S9_RATE_STALLS_MS, after_ms);
    let planned: u64 = cells.iter().map(|(plan, trials)| *trials as u64 * ((after_ms + plan.stall_ms + 3_000) / 1_000 + 5)).sum();
    let limit = planned * 5 / 4 + 900;
    println!("S9: {} cells, {} trials each, {} ms before the stall, bound {limit} s", cells.len(), trials, after_ms);
    bounded(Wall::from_secs(limit), "hw_s9_restart_booked_after_an_overflow", move || {
        let (guard, device) = slot_a_guarded();
        let run = common::s9bench::s9_run(&device, &cells, || guard.latched());
        for line in common::s9bench::s9_decisions(&run) {
            println!("{line}");
        }
        drop(device);
        drop(guard);
        assert!(run.stopped.is_none(), "S9 stopped early: {:?}", run.stopped);
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_txp_b3_concurrent() {
    // TXP's acceptance B3 (`plan/phase8/bench.md`): one Session Run on slot A with a transmit repeat at 100 MS/s (1 GHz, gain 0 dB, |x| <= 0.5) and a receive at 100 MS/s on
    // the same channel; every `EZSDR_B3_UPDATE_MS` (1 000) the receive is restarted the way a user changes it (RM-21: `Stop`, a value, `start_rx`; receive gain 0 -> 10 -> 0 dB and
    // frequency 1 GHz -> +0.5 MHz -> 1 GHz; nothing on the transmit side changes: a streaming receive refuses values and an open repeat takes none until Stop; the last restart is booked a full
    // step before the cycles end, so every stream interval is judged); about 1 s before
    // `EZSDR_B3_SECONDS` (30) ends the transmit is Stopped while its repeat is open, and its first end-of-burst at the device is the Stop's completion. `EZSDR_B3_TRIALS` (3) trials,
    // each on a fresh Run. Read the `B3 trial` lines (counts, the receive stops' `issued - at`, the Stop's times, uhd-tx's policy, uhd-rx's and uhd-control's run-queue waits) and
    // the one `VERDICT b3` line: PASS, FAIL and INCONCLUSIVE all exit 0; only a stopped run (a trial that did not complete, the device handle's latch) fails the test, as S2 does.
    // TX underflows are counted, never a failure. Needs `--cap-add=SYS_NICE --ulimit rtprio=99` for uhd-tx to be real-time. Transmits on slot A at 1 GHz (attenuator in the
    // loopback; owner's confirmation first). The device's whole life is bounded.
    let env = env_values(&[&common::txp_b3::B3_ENV_NAMES[..], &measurement::MeasurementPlan::ENV_NAMES[..]].concat());
    let plan = common::txp_b3::b3_plan(&env).unwrap_or_else(|error| panic!("{error}"));
    let limit = common::txp_b3::b3_planned_seconds(&plan) * 5 / 4 + 900;
    println!(
        "B3: slot A, {} trials of {} s at {} MS/s, a receive restart every {} ms, waveform {} samples, bound {limit} s",
        plan.trials,
        plan.seconds,
        plan.rate_hz / 1_000_000,
        plan.update_ms,
        plan.waveform_samples
    );
    bounded(Wall::from_secs(limit), "hw_txp_b3_concurrent", move || {
        let (guard, device) = slot_a_guarded();
        let run = common::txp_b3::b3_run(&device, &plan, || guard.latched(), &mut |line| println!("{line}"));
        drop(device);
        drop(guard);
        assert!(run.stopped.is_none(), "B3 stopped early: {:?}", run.stopped);
    });
}

// ---------------------------------------------------------------- C7 (bt2 B3): the repeat's resume after a dropped device burst

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_c7_late_start() {
    // Cell C7, late start (bt2 B3): the first send of a repeat's device burst reaches the device after the repeat's start, so the device drops the whole
    // burst, and the repeat resumes at R = the first lattice point at or after busy + m. It measures the repeat's decision on the bench: silence from the
    // start to R, the waveform phase-continuous on the lattice at R, and one resume row per drop (`plan/phase8/bench.md`'s C7 row). The margin is swept
    // 10 / 1 / 0.2 ms at 1 and 10 MS/s, 10 / 20 / 20 trials a cell. Slot A only (channel 0), 1 GHz, 0 dB, a QPSK PN of peak 0.495, its period 1 ms, into the
    // >= 30 dB loopback; the owner confirms the attenuator AND the PN before every run. INCONCLUSIVE fails the test as FAIL does; RETRIED and UNSETTLED do not.
    // Bounded to 15 min.
    bounded(Wall::from_secs(900), "hw_c7_late_start", || {
        let device = usrp();
        pin_slot_a(&*device);
        assert_eq!(d9_channel(), 0, "C7 transmits on slot A only (channel 0)");
        let board_label = match device.serial() {
            Ok(serial) => format!("{} {serial}", board_of(&*device).name()),
            Err(_) => board_of(&*device).name().to_owned(),
        };
        let failures = common::c7_cells::run_bench(
            device.clone(),
            &|dir| bench_profile(&*device, dir, serde_json::json!({ "record_rows_per_kind": 100_000 }), bench_envelope_at(&*device, common::c7_cells::RATES[1]), true),
            &board_label,
            common::c7::Mode::LateStart,
            common::c7::HW_PERIOD_US,
            false,
        );
        assert!(failures.is_empty(), "C7: {failures:?}");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_c7_starved() {
    // Cell C7, starved (bt2 B3): a send midway through a repeat's play is held 40 ms, so the device runs dry, and the repeat resumes at R = the first
    // lattice point at or after busy + m. It measures the repeat's decision on the bench: silence from the stall to R, the waveform phase-continuous on
    // the lattice at R, and one resume row per drop (`plan/phase8/bench.md`'s C7 row). The margin is swept 10 / 1 / 0.2 ms at 1 and 10 MS/s, 10 / 20 / 20
    // trials a cell. Slot A only (channel 0), 1 GHz, 0 dB, a QPSK PN of peak 0.495, its period 1 ms, into the >= 30 dB loopback; the owner confirms the
    // attenuator AND the PN before every run. INCONCLUSIVE fails the test as FAIL does; RETRIED and UNSETTLED do not. Bounded to 15 min.
    bounded(Wall::from_secs(900), "hw_c7_starved", || {
        let device = usrp();
        pin_slot_a(&*device);
        assert_eq!(d9_channel(), 0, "C7 transmits on slot A only (channel 0)");
        let board_label = match device.serial() {
            Ok(serial) => format!("{} {serial}", board_of(&*device).name()),
            Err(_) => board_of(&*device).name().to_owned(),
        };
        let failures = common::c7_cells::run_bench(
            device.clone(),
            &|dir| bench_profile(&*device, dir, serde_json::json!({ "record_rows_per_kind": 100_000 }), bench_envelope_at(&*device, common::c7_cells::RATES[1]), true),
            &board_label,
            common::c7::Mode::Starved,
            common::c7::HW_PERIOD_US,
            false,
        );
        assert!(failures.is_empty(), "C7: {failures:?}");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_c7_storm() {
    // Cell C7, the drop storm (bt2 B3, S8): 20 s of a Start held 12 ms every cycle at 1 MS/s, m = 10 ms default: the first send of every part reaches the device
    // after the part's resume point, so the device drops it and the repeat resumes again, for as long as the Run lasts. It measures the repeat's record bound on the
    // bench: the 600 ms capture window checks RF silence after the first drop; the per-kind record bound keeps 1 000 resume rows and counts the rest; events are a
    // subset of the kept rows and at most the resumes. Slot A only (channel 0), 1 GHz, 0 dB, a QPSK PN of peak 0.495, its period 1 ms, into the >= 30 dB loopback;
    // the owner confirms the attenuator AND the PN before running. The fake rehearsal runs the same `STORM_MS`. INCONCLUSIVE fails the test as FAIL does. Bounded to
    // 5 min.
    bounded(Wall::from_secs(300), "hw_c7_storm", || {
        let device = usrp();
        pin_slot_a(&*device);
        assert_eq!(d9_channel(), 0, "C7 transmits on slot A only (channel 0)");
        let board_label = match device.serial() {
            Ok(serial) => format!("{} {serial}", board_of(&*device).name()),
            Err(_) => board_of(&*device).name().to_owned(),
        };
        let failures =
            common::c7_cells::run_storm(device.clone(), &|dir| bench_profile(&*device, dir, serde_json::json!({}), bench_envelope(&*device), true), &board_label, common::c7::HW_PERIOD_US, false);
        assert!(failures.is_empty(), "C7 storm: {failures:?}");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_pps_arm_applies_at_the_next_edge() {
    // UR-34, A10: an X3xx armed with a distinctive fractional value at an observed edge holds
    // exactly it from the next edge on, while `time_now` runs on from it; `time_now` must not move before that edge (step 3 reads it inside the window and can fail on the clock). The helper observes
    // the edge itself and judges only reads and calls that fell inside their windows: a delay
    // that moved one across an edge repeats the attempt and ends INCONCLUSIVE, never FAIL (read
    // the VERDICT line). The verdict's clock is `started`, and `sleep_until` only ever sleeps forward.
    let device = usrp();
    let started = Instant::now();
    let now = move || started.elapsed();
    let sleep_until = |t: Wall| {
        let at = started.elapsed();
        if t > at {
            std::thread::sleep(t - at);
        }
    };
    match common::pps::pps_arm_applies_at_the_next_edge(&*device, &now, &sleep_until) {
        common::pps::Outcome::Pass => println!("A10 VERDICT: PASS: set_time_next_pps held exactly from the next PPS edge"),
        common::pps::Outcome::Fail(error) => panic!("A10 VERDICT: FAIL: {error}"),
        common::pps::Outcome::Inconclusive(reason) => panic!("A10 VERDICT: INCONCLUSIVE (a scheduling delay, not a FAIL): {reason}"),
    }
}

/// The two devices of D1 and the bundle test and their sources (`EZSDR_UHD_TOPOLOGY`): `chain` (the default: device 0 on its `internal` sources and device 1 on `external`, cabled from
/// device 0's outputs) or `distributor` (both `external`), with the label the lines carry.
fn two_device_list() -> (Vec<ezsdr_radio_uhd::OneDevice>, &'static str) {
    match std::env::var("EZSDR_UHD_TOPOLOGY").as_deref() {
        Ok("distributor") => (vec![ezsdr_radio_uhd::OneDevice::new(&args(), "external", "external"), ezsdr_radio_uhd::OneDevice::new(&args1(), "external", "external")], "topology=distributor"),
        _ => (vec![ezsdr_radio_uhd::OneDevice::new(&args(), "internal", "internal"), ezsdr_radio_uhd::OneDevice::new(&args1(), "external", "external")], "topology=chain"),
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_time_set_two_devices() {
    // UR-7a to UR-7e, UR-34, D1: two USRPs (`EZSDR_UHD_ARGS` is device 0, `EZSDR_UHD_ARGS1` device 1) on one 10 MHz and one PPS, their time set at one PPS edge by
    // `DeviceAuthority::new` itself on a `Bundle` of the two. `EZSDR_UHD_TOPOLOGY` is `chain` (the default) or `distributor`. Nothing transmits. The line printed ends in
    // `VERDICT d1 PASS|FAIL <reason>|INCONCLUSIVE <reason>`; the test fails unless it is PASS.
    let (list, label) = two_device_list();
    let bundle = Arc::new(ezsdr_radio_uhd::Bundle::new(vec![usrp(), usrp_at(&args1())]).expect("the two devices form one Bundle"));
    common::set_time::run(&bundle, &list, "d1", label, false).finish();
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_bundle_receive_two_devices() {
    // UR-2, UR-4, UR-5, UR-15, UR-34, TM-13: the two USRPs of D1 (`EZSDR_UHD_ARGS`, `EZSDR_UHD_ARGS1`, `EZSDR_UHD_TOPOLOGY`) are identified with `identify` before either is opened,
    // opened as the server opens them, and received on, one channel each, from one `start(T0)`; each stream's first block, in root ticks, must lie in `[T0, T0 + one sample - 1]`. Nothing
    // transmits: a `tx_open` on either device fails. One line per device and a last line `VERDICT bundle PASS|FAIL <reason>|INCONCLUSIVE <reason>`; the test fails unless it is PASS.
    let (list, label) = two_device_list();
    common::bundle::run(&list, &ezsdr_radio_uhd::find, &ezsdr_radio_uhd::open, label).finish();
}

/// TX2's trial from the environment: the owner's attenuator confirmation first, then the rate and the calibration (`common::bundle_tx::trial_from`); a refusal panics before any device opens.
fn tx2_trial(mode: common::bundle_tx::Mode) -> common::bundle_tx::Trial {
    common::bundle_tx::trial_from(mode, &|name| std::env::var(name).ok()).unwrap_or_else(|error| panic!("{error}"))
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_bundle_aligned_transmit_two_devices() {
    // UR-2, UR-4, UR-7, UR-22, SB-16, TX2 (plan 52 note, `bench/<date>-tx2`): the two USRPs of D1 (`EZSDR_UHD_ARGS` device 0, a UBX-160 v2 in slot A, `EZSDR_UHD_ARGS1` device 1, an OBX in slot A,
    // `EZSDR_UHD_TOPOLOGY`) in one Run over a `Bundle`: device 0 sends code A and device 1 code B at one instant `at`, then A alone, then B alone, and device 0 receives all of it through the
    // combiner on RX2. TRANSMITS: only with `EZSDR_TX2_ATTENUATOR_CONFIRMED=1`, set after the owner confirmed the pads in both TX paths and in front of RX2 (handoff §2). Also `EZSDR_TX2_RATE` (`1e6`,
    // the default, or `100e6`), `EZSDR_TX2_RX_GAIN_DB` (default 0) and, in root ticks from the reference runs of this topology and rate, `EZSDR_TX2_REF_A`, `EZSDR_TX2_REF_SPREAD`, `EZSDR_TX2_BRANCH` and
    // `EZSDR_TX2_U_CAL`: without them it does not start. Prints a `TX2 ...` line and a last line `VERDICT tx2 PASS|FAIL <reasons>|INCONCLUSIVE <reasons>`; the test fails unless it is PASS. One
    // process is one trial: a fresh open and time setting.
    let trial = tx2_trial(common::bundle_tx::Mode::Judge);
    let (list, label) = two_device_list();
    common::bundle_tx::run(&list, &ezsdr_radio_uhd::find, &ezsdr_radio_uhd::open, label, &trial, &|_| {}).finish();
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_bundle_transmit_reference_loop() {
    // TX2's reference runs: the same Bundle, open and Run as `hw_bundle_aligned_transmit_two_devices`, but only device 0 transmits, code A in two slots, and device 1's transmit channel is in no
    // stream. Its `TX2REF` line carries the loops (root ticks from each slot's request): their median over the runs is `EZSDR_TX2_REF_A` of this topology and rate and half their range
    // `EZSDR_TX2_REF_SPREAD`. TRANSMITS: only with `EZSDR_TX2_ATTENUATOR_CONFIRMED=1` (see the judge test). No calibration is read. The last line is `VERDICT tx2ref PASS|FAIL|INCONCLUSIVE ...`.
    let trial = tx2_trial(common::bundle_tx::Mode::Reference);
    let (list, label) = two_device_list();
    common::bundle_tx::run(&list, &ezsdr_radio_uhd::find, &ezsdr_radio_uhd::open, label, &trial, &|_| {}).finish();
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_time_set_one_device_with_an_external_pps() {
    // UR-7a, UR-7e, UR-34, D2: one USRP (`EZSDR_UHD_ARGS1`) alone in its `Bundle`, its PPS from device 0 (`EZSDR_UHD_ARGS`, opened first and left idle as the source: its REF and
    // PPS outputs are on while it is open), set at one edge as `external`/`external` (epoch PPS) and as `internal`/`external` (an unlocked oscillator, epoch Arbitrary). Each
    // variant prints a line ending in `VERDICT d2 ...` and the increments of up to three later latches (`incr`, informational: later latches are inexact). Nothing transmits.
    let source = usrp();
    // The source's state is printed first: a device-1 refusal with no PPS is then told from a source that never put a signal out (the outputs themselves are the owner's check, bench snippet).
    println!("D2 source args={} ref_locked={:?} describe={}", args(), source.ref_locked(), source.describe());
    let bundle = Arc::new(ezsdr_radio_uhd::Bundle::new(vec![usrp_at(&args1())]).expect("the device forms a Bundle"));
    let reports: Vec<_> = [("external", "external"), ("internal", "external")]
        .into_iter()
        .map(|(clock, time)| common::set_time::run(&bundle, &[ezsdr_radio_uhd::OneDevice::new(&args1(), clock, time)], "d2", &format!("variant={clock}_{time}"), true))
        .collect();
    for report in &reports {
        println!("{}", report.line);
    }
    assert!(reports.iter().all(|report| report.verdict == common::set_time::Verdict::Pass), "a variant did not pass: see the VERDICT lines");
}

fn n74_env_list(name: &str) -> Option<Vec<f64>> {
    std::env::var(name).ok().map(|text| text.split(',').map(|item| item.trim().parse().unwrap_or_else(|_| panic!("{name} is a comma-separated list of numbers"))).collect())
}

/// #74 S3c, D8's loopback level cell: the one measurement the S3 build and the pre-S3 build (this function and `common/n74smoke.rs` copied onto a branch cut from `main`; GZ-8 keeps it in hardware.rs) both run, so that the level reference
/// and the level under test come from identical code (`common::n74smoke`). TRANSMITS: it runs only with `EZSDR_N74_ATTENUATOR_CONFIRMED=1`, set after the owner confirmed the attenuators
/// are in the loopback (handoff §2). Conditions come from the environment: `EZSDR_UHD_ARGS` (device), `EZSDR_N74_LABEL` (build name in the lines, default `unlabelled`), `EZSDR_N74_TRIALS`
/// (default 10, at least 10), `EZSDR_N74_MODE` (`reference` on the pre-S3 build, `s3` on the S3 build; no default) and, in `s3` mode, `EZSDR_N74_REF_DB` (at least ten of the pre-S3 build's `rms_db`, comma separated,
/// from the `N74 LEVEL` lines of the same session; an `s3` run passes only on a level PASS) and optionally `EZSDR_N74_REF_DELAY`.
#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_n74_s3_tx_loopback_level() {
    use common::n74smoke::{LEVEL_AT, LEVEL_RATE, check_run, level_agrees, level_cell, run_passes, verdict_line};
    use common::tone::Verdict;
    assert_eq!(
        std::env::var("EZSDR_N74_ATTENUATOR_CONFIRMED").as_deref(),
        Ok("1"),
        "this test transmits: set EZSDR_N74_ATTENUATOR_CONFIRMED=1 only after the owner confirmed the attenuators are in the loopback"
    );
    let trials: usize = std::env::var("EZSDR_N74_TRIALS").map_or(10, |text| text.parse().expect("EZSDR_N74_TRIALS is a count"));
    let ref_db = n74_env_list("EZSDR_N74_REF_DB");
    let mode = check_run(std::env::var("EZSDR_N74_MODE").ok().as_deref(), trials, ref_db.as_ref().map(Vec::len)).unwrap_or_else(|why| panic!("{why}"));
    let board = std::env::var("EZSDR_UHD_ARGS").expect("EZSDR_UHD_ARGS names the device, e.g. addr=192.168.40.2");
    let label = std::env::var("EZSDR_N74_LABEL").unwrap_or_else(|_| "unlabelled".to_owned());
    let device = ezsdr_radio_uhd::open(&board).expect("the USRP opens");
    let mut levels = Vec::new();
    let (mut delays, mut acks_missing, mut faulty) = (Vec::new(), 0, 0);
    for trial in 0..trials {
        let row = level_cell(device.clone());
        println!(
            "N74 LEVEL build={label} board={board} rate={LEVEL_RATE} at={LEVEL_AT} trial={trial} rms_db={:.4} delay={} acks={} time_errors={} underflows={} async_faults={}",
            row.rms_db, row.delay, row.acks, row.faults.time_errors, row.faults.underflows, row.faults.async_faults
        );
        levels.push(row.rms_db);
        delays.push(row.delay);
        acks_missing += usize::from(row.acks == 0);
        faulty += usize::from(row.faults != common::iii::Faults { time_errors: 0, underflows: 0, async_faults: 0 });
    }
    let (lo, hi) = (levels.iter().copied().fold(f64::INFINITY, f64::min), levels.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    let mean = levels.iter().sum::<f64>() / levels.len() as f64;
    println!("N74 LEVEL SUMMARY build={label} board={board} trials={trials} mean_db={mean:.4} spread_db={:.4} delay_min={:?} delay_max={:?}", hi - lo, delays.iter().min(), delays.iter().max());
    let acked =
        if acks_missing == 0 { Verdict::Pass(format!("{trials} trials, each with its finite burst's BurstAck")) } else { Verdict::Fail(format!("{acks_missing} of {trials} trials had no BurstAck")) };
    println!("{}", verdict_line(&format!("N74 S3 {label} TX loopback: the finite burst's own ack"), &acked));
    let clean = if faulty == 0 { Verdict::Pass("no TIME_ERROR, TX_UNDERFLOW or device fault".to_owned()) } else { Verdict::Fail(format!("{faulty} of {trials} trials had a fault")) };
    println!("{}", verdict_line(&format!("N74 S3 {label} TX loopback: no fault"), &clean));
    let level = ref_db.map(|reference| {
        let level = level_agrees(&reference, &levels);
        println!("{}", verdict_line(&format!("N74 S3 {label} TX loopback: received level agrees with the pre-S3 build"), &level));
        level
    });
    let mut delay_failed = false;
    if let Some(reference) = n74_env_list("EZSDR_N74_REF_DELAY") {
        let agrees = delays.iter().all(|&delay| reference.contains(&(delay as f64)));
        let delay = if agrees {
            Verdict::Pass(format!("every delay is one of the pre-S3 build's {reference:?}"))
        } else {
            Verdict::Fail(format!("delays {delays:?} are not all among the pre-S3 build's {reference:?}"))
        };
        println!("{}", verdict_line(&format!("N74 S3 {label} TX loopback: the loop's delay agrees with the pre-S3 build"), &delay));
        delay_failed = matches!(delay, Verdict::Fail(_));
    }
    assert!(!delay_failed && run_passes(mode, &[&acked, &clean], level.as_ref()), "a verdict above FAILed, or an s3 run has no level PASS");
}

// ---------------------------------------------------------------- 8c-2a: the Replay block's smoke set (UR-2b, UR-3b; none transmits)
// Each check is `common::replay_smoke`'s, the function the FakeDevice rehearsals in `tests/fake.rs` call too.

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c_replay_open_info() {
    let info = replay_smoke::smoke_info(usrp().as_ref()).expect("the block's registers agree with the DRAM rules");
    println!("8c-2a replay info: {info:?}");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c_replay_open_stop() {
    let started = Instant::now();
    replay_smoke::smoke_open_stop(usrp().as_ref(), 100, &|| std::thread::sleep(Wall::from_millis(1))).expect("idle ports stay silent after the open's STOPs");
    println!("8c-2a replay open/stop: silent for {:?}", started.elapsed());
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c_replay_roles() {
    for roles in replay_smoke::role_tables() {
        let device = ezsdr_radio_uhd::UhdDevice::open(&args()).expect("the USRP opens");
        replay_smoke::smoke_roles(&device, &roles, 1e6, &|| device.replay_routes().map_err(|e| e.to_string())).expect("each port reaches its radio, the refusals, and the shared-graph calls");
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c_replay_rx_roundtrip() {
    let open = || Arc::new(ezsdr_radio_uhd::UhdDevice::open(&args()).expect("the USRP opens"));
    replay_smoke::smoke_rx_roundtrip(&open, &|device| device.replay_routes().map_err(|e| e.to_string())).expect("four packets recorded and read out at each decimation, and again after a STOP");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c_replay_free() {
    replay_smoke::smoke_free(&usrp, Some(&ezsdr_radio_uhd::uhd_replay_live_handles)).expect("a dropped device leaves no native Replay handle, and the block opens again");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c_replay_info_matches_the_vocabulary() {
    let info = usrp().replay_open(&replay_smoke::ONE_TX).expect("the block opens");
    replay_smoke::vocabulary_matches(&info).expect("the registers give the Vocabulary's plan");
}

// ---------------------------------------------------------------- 8c-2b-5: the Replay radio through the Module (UR-13, UR-21, UR-28)
// Each body is `common::replay_run`'s, the function the FakeDevice rehearsals in `tests/fake.rs` call too. The TX tests transmit into the 30 dB loopback: the owner confirms the attenuator before every run
// (bench.md): `hw_8c2b_repeat_stop_repeat`, `hw_8c2b_stop_bound_sweep`, `hw_8c2b_issue_lead`, `hw_8c2b_two_port_aligned` and `hw_8c2b_upload_only` are run only after it. `hw_8c2b_upload_only` books its repeat a minute past its issue edge and
// Stops it long before, but a driver stalled past the edge (the guard checks the predicted Stop once, before it waits) lets the Provider issue the play before the Stop, which the body reports only afterwards, so it is not a no-RF test.
// Only `hw_8c2b_arm_stop_free` books nothing. The follow-up booking of a Stop test (half a second ahead, Stopped at once; `stop_once` asserts it was never issued) is part of a TX test. The covered-window RF onset checks, the starvation
// stall and the dead-host test (a helper process stops the test's own) are the 8c-3 bench's (plan/phase8c/01-replay.md).

/// The allowance the bench bodies add to the earliest start of a booking for its submit's latency, in root ticks: INFERRED (no bench measured the receipt's delay: uhd-control's 1 ms poll, the owner's wake and the
/// Kernel's hand-over), 5 ms by default; `EZSDR_REPLAY_SUBMIT_LAG_MS` overrides it, and the bench record (`conditions.json`) states the value a session used. A value below the real latency gives a false failure
/// (a TIME_ERROR on a booking at the earliest start), a value above it only a later start.
fn submit_lag() -> i64 {
    let ms_value = std::env::var("EZSDR_REPLAY_SUBMIT_LAG_MS").ok().and_then(|v| v.parse::<i64>().ok()).unwrap_or(5);
    ms(ms_value)
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c2b_arm_stop_free() {
    on_replay_layout(|| replay_run::arm_stop_free(&usrp).expect("a Replay radio arms, idles and ends cleanly"));
}

/// The 8c-2b bodies on the layout `EZSDR_REPLAY_SELECTOR` names, if any (8c-3 stage 2: slot B alone, or both slots of an OBX + UBX device).
fn on_replay_layout(body: impl FnOnce()) {
    let named = match std::env::var(replay_run::LAYOUT_ENV) {
        Ok(text) => Some(text),
        Err(std::env::VarError::NotPresent) => None,
        Err(why) => panic!("{}: {why}", replay_run::LAYOUT_ENV),
    };
    replay_run::on_layout(named.as_deref(), body);
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c2b_upload_only() {
    // 16 Ki, 2 Mi and 64 Mi frames (64 KiB, 8 MiB and 256 MiB a port), one and two ports, after the owner's attenuator confirmation: each repeat is booked a minute past the earliest start the shared rule gives (the measured upload
    // on the profile's link, 1 GbE or 10 GbE, plus the issue lead), Stopped `upload_only_wait_ns` (up to about 6 s for the largest cell) after its declared upload, and the body fails if nothing guarantees the Stop comes first or if anything was issued.
    on_replay_layout(|| {
        for channels in [1, 2] {
            for len in [16 << 10, 2 << 20, 64 << 20] {
                replay_run::upload_only(&usrp, len, channels, replay_run::UPLOAD_ONLY_MARGIN_NS).unwrap_or_else(|why| panic!("{len} frames, {channels} port(s): {why}"));
            }
        }
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c2b_repeat_stop_repeat() {
    // A Stop after the start and one between the issue and the start, at the three rates of the 2026-12-08 bench; repeat 2 at the shared earliest start plus the submit's latency (`submit_lag`; from `at + W` for the pre-start Stop); the
    // one-sample-early negative is the rehearsal's. Every cell is run and printed, then one `VERDICT hw_8c2b_repeat_stop_repeat PASS|INCONCLUSIVE|FAIL` line: a failed cell fails the test; none failed but a cell inconclusive (the Stop was
    // applied at or after the start: retune `stop_after` inside the issue lead), or no cell passed (a skipped cell is counted, not passed), is INCONCLUSIVE, which also fails the test: it is not a pass.
    on_replay_layout(|| {
        let mut cells = replay_run::Cells::default();
        for rate in replay_run::REPEAT_STOP_REPEAT_RATES {
            for stop_after in [ms(20), -ms(3)] {
                cells.record_stopped(&format!("{rate} S/s, Stop {stop_after}"), replay_run::repeat_stop_repeat(&usrp, rate, submit_lag(), stop_after, 0));
            }
        }
        cells.finish("hw_8c2b_repeat_stop_repeat").expect("every cell is judged and passes");
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c2b_stop_bound_sweep() {
    on_replay_layout(|| replay_run::stop_bound_sweep(&usrp, &replay_run::sweep_cells(), 10).expect("every Stop is by max(s, at) + W"));
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c2b_issue_lead() {
    // The earliest start the shared rule gives, plus `submit_lag` (INFERRED, 5 ms by default) for the submit's own latency, is issued on time; a one-sample-early start is the rehearsal's negative, not the bench's.
    on_replay_layout(|| {
        for rate in replay_run::ISSUE_LEAD_RATES {
            for ports in [1, 2] {
                replay_run::issue_lead(&usrp, rate, ports, submit_lag(), 0).unwrap_or_else(|why| panic!("{rate} S/s, {ports} port(s): {why}"));
            }
        }
    });
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c2b_two_port_aligned() {
    on_replay_layout(|| replay_run::two_port_aligned(&usrp, 1e6).expect("both ports' repeats end by the Stop's bound"));
}

// ---------------------------------------------------------------- RX-4: the receive Replay through the Module (`common::rx_replay`)

/// Receive only, nothing is transmitted: D = 1, 200 and 2040 and two ports, one bounded segment each: the counts, the clock, `rx_readout_retries` 0 and no chunk later than MockRadio publishes it; then
/// the block's own measurements. Run with `--nocapture`; the `RXREPLAY` lines are the record.
#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c_rx_replay_module() {
    on_replay_layout(|| common::rx_replay::bench(&usrp).unwrap_or_else(|why| panic!("{why}")));
}

/// Transmits into the 30 dB loopback: the owner confirms the attenuator before every run (bench.md). A burst is at the same sample in a Replay receive and a host receive (by correlation).
#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c_rx_replay_marker() {
    on_replay_layout(|| {
        let mut failed = Vec::new();
        // `EZSDR_MARKER_MIN_DECIMATION=10` on 1 GbE: the host reference at D = 1 needs 800 MB/s (RM-32).
        let least: i64 = std::env::var("EZSDR_MARKER_MIN_DECIMATION").map_or(1, |text| text.parse().expect("a decimation"));
        let decimations: Vec<i64> = common::rx_replay::MARKER_DECIMATIONS.into_iter().filter(|d| *d >= least).collect();
        assert!(!decimations.is_empty(), "no decimation is {least} or more");
        for decimation in decimations {
            match common::rx_replay::marker(&usrp, decimation) {
                Ok(onsets) => println!("RXREPLAY marker D={decimation}: aligned, onset (Replay, host) at sample {onsets:?}"),
                Err(why) => failed.push(format!("D = {decimation}: {why}")),
            }
        }
        assert!(failed.is_empty(), "{failed:?}");
    });
}

// ---------------------------------------------------------------- the bench before v4.0 (plan/maintenance/45-bench-2027-01.md)

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_lo_lock_time() {
    // UR-42: how long each LO takes to lock after a tune, against the Module's 100 ms wait. Nothing is streamed; the transmit LOs move by 1-2 MHz at 1 GHz (a CBX, which tunes from 1.2 GHz: at 1.25 GHz). One `LOLOCK` line a channel; a record, not a verdict on the wait.
    let device = usrp();
    for dir in [Dir::Rx, Dir::Tx] {
        for chan in 0..device.channels(dir).unwrap() {
            let board = device.front_end(dir, chan).unwrap();
            let freqs: &[f64] = match dir {
                Dir::Rx => &[1.0e9, 5.8e9, 1.25e9, 5.0e9, 2.0e9, 3.5e9, 2.45e9],
                Dir::Tx if board.starts_with("CBX") => &[1249e6, 1251e6, 1250e6],
                Dir::Tx => &[999e6, 1001e6, 1000e6],
            };
            match common::v40::lo_lock_times(&*device, dir, chan, freqs, 20).unwrap_or_else(|why| panic!("{dir:?} {chan} {board}: {why}")) {
                None => println!("LOLOCK {dir:?} {chan} {board}: no lo_locked sensor"),
                Some(t) => {
                    let ((lock, lock_max), (read, read_max), (apply, apply_max)) =
                        (common::v40::median_max_us(&t.lock.iter().map(|(took, _)| *took).collect::<Vec<_>>()), common::v40::median_max_us(&t.read), common::v40::median_max_us(&t.apply));
                    let slowest = t.lock.iter().max_by_key(|(took, _)| *took).expect("a tune").1;
                    println!(
                        "LOLOCK {dir:?} {chan} {board}: slowest_hz={slowest} tunes={} at_once={} relost={} lock_us={lock}/{lock_max} read_us={read}/{read_max} apply_us={apply}/{apply_max} (median/max)",
                        t.lock.len(),
                        t.at_once,
                        t.relost
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_8c_replay_lost_reply() {
    // RM-44, UR-28b, UR-39. TRANSMITS at 1 GHz, 0 dB: after the owner's attenuator confirmation. Second part: no STOP reaches the port, so the Module keeps the handle; the next
    // open takes it back (`uhd_kept_count`), the ports report nothing for 100 ms, and RX2 hears no more than before the first repeat (a port that goes on for good; one lease has run out by then). That it can hear a repeat at all is `bench_v40.py stop`'s to show.
    on_replay_layout(|| {
        let before = common::v40::receive_power_db(&*usrp());
        common::v40::lost_reply(&usrp, false).expect("the port stops and the next repeat starts");
        common::v40::lost_reply(&usrp, true).expect("the radio is unusable");
        assert_eq!(ezsdr_radio_uhd::uhd_kept_count(), 1, "the handle with the unconfirmed port is kept");
        let device = usrp();
        assert_eq!(ezsdr_radio_uhd::uhd_kept_count(), 0, "the open took it back");
        let after = common::v40::receive_power_db(&*device);
        common::replay_smoke::smoke_open_stop(&*device, 100, &|| std::thread::sleep(Wall::from_millis(1))).expect("a reopened device's ports are silent");
        println!("LOSTREPLY receive power before {before:.1} dBFS, after the reopen {after:.1} dBFS");
        assert!(after < before + 3.0, "RX2 still hears something");
    });
    println!("VERDICT hw_8c_replay_lost_reply PASS");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_two_device_throughput() {
    // #130, RM-32: what one host moves with two devices at once (`EZSDR_UHD_ARGS`, `EZSDR_UHD_ARGS1`), a stream each. `EZSDR_THROUGHPUT_SECS` a cell (default 15). The receive cells transmit nothing. The transmit cell runs only with
    // `EZSDR_TX2_ATTENUATOR_CONFIRMED=1`: TRANSMITS at 1.25 GHz (a CBX tunes from 1.2 GHz), 0 dB, into the cabled combiner. Every cell runs and is printed; the test fails unless all pass.
    let secs: f64 = std::env::var("EZSDR_THROUGHPUT_SECS").map_or(15.0, |text| text.parse().expect("seconds"));
    let bundle = ezsdr_radio_uhd::Bundle::new(vec![usrp(), usrp_at(&args1())]).expect("the two devices form one Bundle");
    let mut cells = vec![(Dir::Rx, 100e6), (Dir::Rx, 200e6)];
    if std::env::var("EZSDR_TX2_ATTENUATOR_CONFIRMED").as_deref() == Ok("1") {
        cells.push((Dir::Tx, 100e6));
    } else {
        println!("THROUGHPUT Tx: skipped, no EZSDR_TX2_ATTENUATOR_CONFIRMED=1");
    }
    let mut failed = Vec::new();
    for (dir, rate) in cells {
        let verdict = common::v40::throughput(&bundle, dir, rate, 1.25e9, secs).and_then(|flows| {
            println!("{}", common::v40::throughput_line(dir, rate, secs, &flows));
            common::v40::verdict_throughput(&flows, dir, (rate * secs) as u64)
        });
        println!("VERDICT throughput {dir:?} {rate} {}", verdict.as_ref().map_or_else(|why| format!("FAIL {why}"), |()| "PASS".to_owned()));
        failed.extend(verdict.err());
    }
    assert!(failed.is_empty(), "{failed:?}");
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn hw_two_device_own_errors() {
    // UR-3: a failed call's text is its own handle's while another handle fails at the same time. An antenna no board has is refused by UHD and changes nothing. Nothing transmits.
    let devices = [usrp(), usrp_at(&args1())];
    std::thread::scope(|scope| {
        for (i, device) in devices.iter().enumerate() {
            scope.spawn(move || {
                let own = format!("NO_SUCH_{i}");
                for _ in 0..200 {
                    let error = device.apply(Dir::Rx, 0, &Settings { antenna: Some(own.clone()), ..Settings::default() }).unwrap_err();
                    assert!(!error.lost && error.message.contains(&own), "device {i}: {error:?}");
                }
            });
        }
    });
    println!("VERDICT own_errors PASS");
}
