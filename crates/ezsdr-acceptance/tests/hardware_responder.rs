//! B10 (plan/phase10/00-overview.md P10-4): the Phase 5 responder on the native Executor answering a PING on an X310 in loopback, the Run of
//! `uhd_responder.rs` on a real device. Compiled only with the feature `uhd`, every test ignored, the device from `EZSDR_UHD_ARGS` (GZ-8). It lives in
//! this crate and not in radio-uhd's `hardware.rs` because it needs the native Executor, which radio-uhd's tests cannot depend on.
//! Nothing is transmitted without the owner's confirmation of the attenuators (handoff §2). The verdict is `ping_pong::measure`, the function the default
//! suite rehearses on a FakeDevice with a loopback delay and on synthetic captures at the tolerance's boundary; the item is in `plan/phase10/` (B10).
#![cfg(feature = "uhd")]

mod ping_pong;
mod support;

use std::sync::Arc;

use ezsdr_acceptance::{responder, rig};
use ezsdr_kernel::event::EventKind;
use ping_pong::*;
use serde_json::json;

/// The PING and PONG amplitudes (the PONG 17 dB under the PING, so that it is not answered), and how much worse than the attenuator the loop is: the bench's TX/RX -> 30 dB -> RX2 measured
/// 33.7-36.3 dB at 1 GHz with 0 dB gains (`plan/phase7/bench-results.md`: 92, 118, 315, 515), so the prior is the attenuation plus 5 dB, and the responder's threshold sits 8.5 dB under the PING it
/// predicts: about 8 dB of margin each way (PING over the threshold, the PONG under it). The verdict does not rely on the prior: it measures the PING and the noise in the same capture.
const BENCH_PING: f32 = 0.7;
const BENCH_PONG: f32 = 0.1;
const LOOP_EXCESS_DB: f64 = 5.0;
const THRESHOLD_UNDER_PING: f64 = 0.14;

fn number<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).map_or(default, |value| value.parse().unwrap_or_else(|_| panic!("{name} is not a number: {value}")))
}

#[test]
#[ignore = "needs a USRP: see plan/phase7/bench.md"]
fn uhd_b10_the_responder_answers_a_ping_on_the_loopback() {
    // The B1 Run on an X310 (TX/RX -> attenuator -> RX2), `EZSDR_B10_TRIALS` times (default 10) at the turnaround `EZSDR_B10_TURNAROUND_US` (default the clean one, 20 000 us). At the clean turnaround
    // every trial must be answered on time and quiet; at any other the trial records on time or moved (`send_asap_and_flag`), the timing error and the counters, and asserts nothing about lateness.
    // A level problem is `INCONCLUSIVE` at once, before any timing is judged.
    let confirmed = std::env::var("EZSDR_B10_ATTENUATOR_CONFIRMED").is_ok_and(|value| value == "1");
    assert!(confirmed, "B10 is not runnable (nothing was transmitted): the owner has not confirmed the attenuators in the loopback (EZSDR_B10_ATTENUATOR_CONFIRMED=1)");
    let attenuation_db: f64 = std::env::var("EZSDR_B10_ATTENUATION_DB").expect("EZSDR_B10_ATTENUATION_DB names the loopback's attenuation in dB").parse().expect("a number of dB");
    let turnaround_ns = number("EZSDR_B10_TURNAROUND_US", TURNAROUND_NS / 1000) * 1000;
    let trials: u32 = number("EZSDR_B10_TRIALS", 10);
    let clean = turnaround_ns == TURNAROUND_NS;
    let args = std::env::var("EZSDR_UHD_ARGS").expect("EZSDR_UHD_ARGS names the device, e.g. addr=192.168.40.2");
    let device = ezsdr_radio_uhd::open(&args).expect("the USRP opens");
    let board = ezsdr_radio::x3xx::Board::of_front_end(&device.front_end(ezsdr_radio_uhd::Dir::Rx, 0).expect("slot A's receive front end")).expect("a known board").name();
    let predicted_ping = f64::from(BENCH_PING).powi(2) * 10f64.powf(-(attenuation_db + LOOP_EXCESS_DB) / 10.0);
    let levels = Levels { ping: BENCH_PING, pong: BENCH_PONG, threshold: THRESHOLD_UNDER_PING * predicted_ping, phase: 0.0 };

    for trial in 1..=trials {
        let temp = rig::TempDir::new("uhd-b10-bench");
        let mut c = carrier_at(&temp, "send_asap_and_flag", turnaround_ns, levels);
        c.profile["bindings"]["radio"]["selector"] = json!({ "args": [args], "id": "usrp", "rx": [format!("0:A:{board}:0")], "tx": [format!("0:A:{board}:0")] });
        let requires = c.spec["resources"]["radio"]["requires"].as_object_mut().unwrap();
        requires.insert("radio.rx.c0.antenna".to_owned(), json!({ "kind": "eq", "value": "RX2" }));
        requires.insert("radio.tx.c0.gain_db".to_owned(), json!({ "kind": "eq", "value": 0.0 }));
        let open_device = device.clone();
        let open: ezsdr_server::OpenDevice = Arc::new(move |_: &str| Ok(open_device.clone()));
        let assembly = ezsdr_server::assemble(&c.profile, c.inputs.clone(), vec![responder::implementation()], Some(&open), None, None, Vec::new()).expect("a valid profile");
        let (manifest, _) = finish(start(&c, assembly));
        let counters: Vec<String> = manifest.events.counters.iter().filter(|row| row.count > 0).map(|row| format!("{}={}", row.kind.as_str(), row.count)).collect();
        println!("B10 trial={trial} turnaround_us={} termination={:?} counters=[{}]", turnaround_ns / 1000, manifest.termination.reason, counters.join(","));
        completed(&manifest);

        let reading = match measure(&manifest, turnaround_ns, levels, false) {
            Ok(reading) => reading,
            Err(inconclusive) => {
                println!("B10 trial={trial} verdict={inconclusive}");
                panic!("{inconclusive}");
            }
        };
        // The booking's own arithmetic, apart from the RF tolerance: the PONG was asked for at exactly the received onset plus the turnaround (whatever the late policy then did with it).
        assert_pong_asked_at_the_expected_instant(&manifest, turnaround_ns, levels.threshold);
        let records = bursts(&manifest);
        let on_time = records[1].requested_target.is_none() && records[1].late_by.is_none();
        println!(
            "B10 trial={trial} loopback_delay_samples={} noise_power={:e} ping_rx_power={:e} pong_rx_power={:e} pong_energy_onset_index={} pong_target_index={} timing_error_samples={} booking={}",
            reading.delay,
            reading.noise,
            reading.ping_power,
            reading.pong_power,
            reading.pong_onset,
            reading.pong_target,
            reading.timing_error(),
            if on_time { "on_time" } else { "moved" }
        );
        if clean {
            assert!(on_time, "the PONG was booked on time, not moved: {records:?}");
            assert!(reading.on_target(), "the PONG's energy began {} samples from its target plus the loopback delay (tolerance {PONG_TOLERANCE_SAMPLES}): {reading:?}", reading.timing_error());
            let quiet = ["radio.LATE_COMMAND", "radio.TIME_ERROR", "radio.START_LEAD_SHORT", EventKind::COMPONENT_DEADLINE_MISS];
            let noisy: Vec<_> = manifest.events.counters.iter().filter(|row| row.count > 0 && quiet.contains(&row.kind.as_str())).collect();
            assert!(noisy.is_empty(), "{noisy:?}");
        }
    }
}
