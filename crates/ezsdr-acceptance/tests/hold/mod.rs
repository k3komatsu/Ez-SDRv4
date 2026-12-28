//! What the FakeDevice's device-paced end-to-end tests share (`uhd_component_actions.rs`, `uhd_pdu.rs`): ending a Run at a transmit sample, a Run on the FakeDevice with the Executor of the test's choice, the
//! manual-clock hold (`run_holding`), and the readings of a Run's capture and Manifest (the receive SampleClock, each PING's onset, a burst's intent). Declared beside `observe` and `ping_pong`, which it uses.
#![allow(dead_code)]

use std::sync::Arc;

use crate::observe::{Entry, TRACE};
use crate::ping_pong::{Carrier, FAKE_LEVELS, assemble, bursts, completed, fake, finish, root_ticks, start};
use crate::support::artifact;
use ezsdr_acceptance::rig;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::stream::BurstRecord;
use serde_json::json;

/// Root ticks in one sample at the Run's 1 MS/s (the root is 200 MHz).
pub const ROOT_TICKS_PER_SAMPLE: i64 = 200;

/// Ends the Run at sample `end`: the scheduled `Stop` and the capture's length together (`carrier_at` ties both to one turnaround).
pub fn extend(c: &mut Carrier, end: i64) {
    c.spec["outputs"][0]["params"]["sink.capture_samples"] = json!(end - 2_000);
    for entry in c.spec["schedule"].as_array_mut().unwrap() {
        if entry["action"]["kind"] == "stop" && entry["action"].get("target").is_none() {
            entry["at"]["offset_ticks"] = json!(end);
        }
    }
}

/// A Run of the carrier on the FakeDevice, its Executor `executor`. Returns the Manifest.
pub fn run_with(c: &Carrier, executor: Box<dyn ezsdr_kernel::module_api::Executor>) -> Manifest {
    let mut assembly = assemble(c, vec![]);
    assembly.executors.insert(Ident::parse("exec").unwrap(), executor);
    let (manifest, _) = finish(start(c, assembly));
    completed(&manifest);
    manifest
}

/// [`run_with`], with the FakeDevice's clock held `after_t0` root ticks after T0 until an entry for which `released` is true is in the trace (or 10 s of real time pass): a helper registers as a participant of the
/// device's manual clock before the Run starts (UR-33, host.rs M1-M4), steps it until the Run has started, then sleeps on it to that instant, where the clock stops, and stays busy until the release. Nothing the device would publish after that instant exists until then, so a
/// test that needs an Action received before a later block is read can say so by construction, whatever the data thread's scheduling. Returns the Manifest, whether the release was seen while held, and the hold's instant as a root tick: the target the helper slept to, from which the clock stops at most one tick later (the Authority's `now` reads the device's count or one less). On an expiry the Run's completion is not asserted, so the caller reports the expiry (`EZSDR-INFRA:`), not the failed Run it may have caused.
pub fn run_holding(c: &Carrier, executor: Box<dyn ezsdr_kernel::module_api::Executor>, after_t0: i64, released: fn(&Entry) -> bool) -> (Manifest, bool, i64) {
    let device = fake();
    let host = device.host();
    let open: ezsdr_server::OpenDevice = Arc::new({
        let device = device.clone();
        move |_: &str| Ok(device.clone())
    });
    let mut assembly = ezsdr_server::assemble(&c.profile, c.inputs.clone(), vec![], Some(&open), None, None, Vec::new()).expect("a valid profile");
    assembly.executors.insert(Ident::parse("exec").unwrap(), executor);
    // The helper joins the manual clock before the Run starts and steps it in 1 ms slices, so the clock moves only as fast as the helper runs (host.rs M4). When the Run has started the test asks it to stop: the helper then
    // stands busy, the clock stands still, and the test reads the hold's distance from the clock's now with nothing moving between the reading and the helper's sleep.
    let (registered_tx, registered_rx) = std::sync::mpsc::channel::<()>();
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let (stopped_tx, stopped_rx) = std::sync::mpsc::channel::<()>();
    let (hold_tx, hold_rx) = std::sync::mpsc::channel::<i64>();
    let helper = std::thread::spawn(move || {
        let _driver = host.drive();
        registered_tx.send(()).expect("the test is waiting");
        while stop_rx.try_recv().is_err() {
            host.sleep(std::time::Duration::from_millis(1));
        }
        stopped_tx.send(()).expect("the test is waiting");
        let sleep_ns = hold_rx.recv().expect("the test sends the hold");
        host.sleep(std::time::Duration::from_nanos(u64::try_from(sleep_ns).expect("the hold lies in the future of the clock")));
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !TRACE.lock().unwrap().iter().any(released) {
            if std::time::Instant::now() > give_up {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_micros(100));
        }
        true
    });
    registered_rx.recv().expect("the helper registers");
    let run = start(c, assembly);
    stop_tx.send(()).expect("the helper is stepping");
    stopped_rx.recv().expect("the helper stops");
    // A root tick is 5 ns of the device's clock, which the manual clock drives one to one.
    let (t0, now) = (run.start_instant().expect("a start instant"), run.now());
    let root = t0.domain();
    let at = t0.ticks_in(root).unwrap() + after_t0;
    hold_tx.send((at - now.ticks_in(root).unwrap()) * 5).expect("the helper is waiting");
    let (manifest, _) = finish(run);
    let held = helper.join().expect("the clock helper did not panic");
    if held {
        completed(&manifest);
    }
    (manifest, held, at)
}

/// The receive sample clock's domain.
pub fn rx_domain(manifest: &Manifest) -> ClockDomainId {
    manifest.clocks.sample_clocks.iter().find(|record| record.stream().is_some_and(|s| s.path().ends_with("rx/s0"))).expect("the receive SampleClock").domain
}

/// Where each PING's received onset is: the rising edges of the capture over the responder's threshold (a PING is a run of power over `FAKE_LEVELS.threshold`; the PONG's power and the FakeDevice's idle ramp, at most 1.00006, stay under it).
pub fn onsets(manifest: &Manifest) -> Vec<i64> {
    let capture = artifact(manifest, "rec", 0);
    // A gap the capture link dropped blocks into (`link_dropped > 0`) is the loss the capture feed can cause (lost evidence); any other gap, a per-channel gap or a second continuity map is a Provider defect, an
    // ordinary assertion.
    if capture.continuity.iter().any(|map| map.gaps.iter().any(|gap| gap.link_dropped > 0)) {
        lost_capture(format!("the capture has a gap, so an offset in it is not a sample time: {:?}", capture.continuity));
    }
    assert!(
        capture.continuity.len() == 1 && capture.continuity[0].gaps.is_empty() && capture.continuity[0].channel_gaps.is_empty(),
        "the capture's continuity is not one gap-free map: {:?}",
        capture.continuity
    );
    let first = capture.continuity[0].first;
    let samples = rig::read_capture(capture, 1).remove(0);
    let loud = |k: usize| f64::from(samples[k].0).powi(2) + f64::from(samples[k].1).powi(2) > FAKE_LEVELS.threshold;
    (1..samples.len()).filter(|k| loud(*k) && !loud(k - 1)).map(|k| first.ticks_in(first.domain()).unwrap() + k as i64).collect()
}

/// The capture feed dropped blocks (`rx_feed`'s `drop_oldest` queue, when the data thread is descheduled while the device's clock advances): evidence is lost, which says nothing about the chain under test, so it
/// is infrastructure (`EZSDR-INFRA:`), never an ordinary assertion that a mutation run would count as a kill.
pub fn lost_capture(why: String) -> ! {
    let why = format!("the capture feed dropped blocks: {why}");
    crate::ping_pong::watchdog::infra::infra(&why);
    panic!("EZSDR-INFRA: {why}");
}

/// A burst's intent in root ticks: `requested_target` when admission moved it, else `target` (an exactly aligned on-time burst has `requested_target == None`).
pub fn asked(manifest: &Manifest, record: &BurstRecord) -> i128 {
    root_ticks(manifest, record.requested_target.unwrap_or(record.target))
}

pub fn of_length(manifest: &Manifest, samples: usize) -> Vec<BurstRecord> {
    bursts(manifest).into_iter().filter(|record| record.samples == samples as u64).collect()
}

pub fn trace() -> Vec<Entry> {
    TRACE.lock().unwrap().clone()
}
