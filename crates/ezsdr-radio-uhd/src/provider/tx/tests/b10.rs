//! B10-P (Phase 10 stage B): the Provider-receipt boundary a responder's PONG meets, on a controlled clock. `DropAndFlag` judges a timed burst at the
//! Provider's receipt (`control.rs`, RM-14): on time iff its target is at least the device lead (2 ms, `profile::DEVICE_LEAD_NS`) after the receipt's
//! instant, which is the device clock at receipt and not before the transmit clock's origin less the lead (`timeline::decided_at`). Device time moves only
//! through `device_at`, so the receipt is exactly the value a test set and nothing sleeps; the end-to-end Run (`ezsdr-acceptance`'s `uhd_reactor.rs`) cannot
//! control it (its device clock runs while its participants idle), so it books a turnaround well over the lead and one always inside it, and this file
//! pins the boundary itself, both sides. 1 MS/s: 200 root ticks and a microsecond a sample, so the lead is 2 000 samples.

use super::*;

/// A 40 sample PONG-shaped burst (`repeat` false, `DropAndFlag`) booked at sample `k` of a transmit clock whose origin is `origin` root ticks, received when the device clock reads
/// `receipt` root ticks. Returns whether it is held for dispatch, and the `TIME_ERROR` events its receipt emitted.
fn received_at(origin: i64, receipt: i64, k: i64) -> (bool, Vec<ezsdr_kernel::event::Event>, Clock) {
    let (wave, bytes) = waveform_input("b10", &[crate::device::iq_from_cf32([0.25, 0.0]); 40]);
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
    let inputs = BTreeMap::from([(wave.hash.clone().unwrap(), Arc::<[u8]>::from(bytes))]);
    let (core, time, events) = crate::provider::test_support::rig_on_inputs(device.clone(), Vec::new(), 2_000, inputs);
    let _guard = clock_guard(&device.host());
    device_at(&core, &time, &device, 0);
    core.device.tx_open(0, &[0]).unwrap();
    device.apply(Dir::Tx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
    let (mut control, cmds) = booking_control_at(&core, origin);
    let clock = tx_clock(&core);
    let mut tx = Tx::new(core.clone(), 0, cmds, Some(clock), Channels::first(1));
    device_at(&core, &time, &device, receipt);
    book_burst(&mut control, &core, 1, clock, k, &wave, false, LatePolicy::DropAndFlag);
    drain_tx(&mut tx);
    let booked = tx.with_held(|held| held.contains_key(&k));
    let errors = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR).collect();
    (booked, errors, clock)
}

#[test]
fn b10_a_drop_and_flag_burst_is_booked_at_exactly_the_device_lead_and_dropped_one_sample_before() {
    // Receipt 3 000 samples after zero, the clock's origin at zero: the instant the lead is counted from is the receipt's, so a target 2 000 samples on is on time and one sample earlier is
    // dropped, by a sample (1 000 ns), with the burst's own target in the event.
    let receipt = txp_ticks(3_000);
    let (booked, errors, _) = received_at(0, receipt, 5_000);
    assert!(booked && errors.is_empty(), "a target exactly the lead after receipt is on time: booked {booked}, {errors:?}");
    let (booked, errors, clock) = received_at(0, receipt, 4_999);
    assert!(!booked, "one sample inside the lead is not booked");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].payload["outcome"], "drop");
    assert_eq!(errors[0].payload["late_by_ns"], 1_000, "{errors:?}");
    assert_eq!(errors[0].payload["target"], serde_json::to_value(TimePoint::new(clock.domain, 4_999)).unwrap(), "the PONG's own target");
}

#[test]
fn b10_a_burst_before_the_clock_s_origin_is_judged_from_the_origin_less_the_lead() {
    // The origin half of `decided_at`: received when the device clock is far before the origin (20 000 samples ahead), the lead is counted from the origin less the lead, so a target at the origin
    // is on time and one sample before it is dropped by a sample. `ur_21_a_burst_before_its_clock_s_origin_is_late` pins a start 5 ms before the origin; this pins the boundary.
    let origin = txp_ticks(20_000);
    let (booked, errors, _) = received_at(origin, 0, 0);
    assert!(booked && errors.is_empty(), "a target at the origin is on time: booked {booked}, {errors:?}");
    let (booked, errors, _) = received_at(origin, 0, -1);
    assert!(!booked);
    assert_eq!((errors.len(), &errors[0].payload["outcome"], &errors[0].payload["late_by_ns"]), (1, &serde_json::json!("drop"), &serde_json::json!(1_000)), "{errors:?}");
}
