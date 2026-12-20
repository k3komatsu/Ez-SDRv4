//! Stage C's tests of `SetTimer` (NX-12): when a timer is due, where the Simulation books its wake, and
//! which call carries which instant.

mod common;

use common::*;
use ezsdr_exec_native::NativeExecutor;
use ezsdr_kernel::module_api::{ExecutionClass, Executor};
use ezsdr_kernel::time::TimePoint;

fn timer_calls() -> Vec<(u64, i64, i64)> {
    timers().into_iter().map(|(_, token, a, u)| (token, a.ticks_in(a.domain()).unwrap(), u.ticks_in(u.domain()).unwrap())).collect()
}

fn prepared_two(h: &Harness, class: ExecutionClass) -> NativeExecutor {
    prepared(h, class, &["a", "b"], &[])
}

#[test]
fn nx_12_simulation_books_a_wake_at_the_timer_instant_and_fires_at_it() {
    let h = Harness::new();
    let mut executor = prepared_two(&h, ExecutionClass::Simulation);
    h.actions.push(set_timer("a", at(250), 7));
    executor.step(at(100)).unwrap();
    assert_eq!(h.time.next_due(), Some(at(250)));
    executor.step(at(100)).unwrap();
    assert!(timers().is_empty());
    h.time.advance_to(at(249)).unwrap();
    executor.step(at(249)).unwrap();
    assert!(timers().is_empty(), "249 is before 250");
    h.time.advance_to(at(250)).unwrap();
    executor.step(at(250)).unwrap();
    assert_eq!(timer_calls(), vec![(7, 250, 250)]);
    let l = log();
    let timer = l.iter().position(|x| x == "on_timer:a:7").unwrap();
    assert!(timer < l.iter().position(|x| x == "step:a@250").unwrap(), "the due timer runs before the same turn's step: {l:?}");
    executor.step(at(251)).unwrap();
    assert_eq!(timer_calls().len(), 1, "a timer fires once");
}

#[test]
fn nx_12_a_device_paced_timer_fires_on_the_first_pass_with_until_equal_to_at() {
    for class in [ExecutionClass::HardwareInLoop, ExecutionClass::Hardware] {
        let h = Harness::new();
        let mut executor = prepared_two(&h, class);
        h.actions.push(set_timer("a", at(250), 1));
        executor.step(at(100)).unwrap();
        assert_eq!(h.time.next_due(), None, "a device-paced class books no wake: the next pass comes anyway");
        for until in [249, 250, 260] {
            executor.step(at(until)).unwrap();
        }
        assert_eq!(timer_calls(), vec![(1, 250, 250)], "{class:?}: the pass at exactly `at` fires it, once");
    }
}

#[test]
fn nx_12_a_device_paced_timer_fires_on_the_first_pass_after_a_jump_over_at() {
    for class in [ExecutionClass::HardwareInLoop, ExecutionClass::Hardware] {
        let h = Harness::new();
        let mut executor = prepared_two(&h, class);
        h.actions.push(set_timer("a", at(250), 1));
        executor.step(at(100)).unwrap();
        for until in [249, 260, 270] {
            executor.step(at(until)).unwrap();
        }
        assert_eq!(timer_calls(), vec![(1, 250, 260)], "{class:?}: the authored `at`, the pass that jumped over it");
    }
}

#[test]
fn nx_12_timers_at_one_instant_fire_in_arrival_order_and_a_past_timer_fires_in_the_step_that_reads_it() {
    for class in CLASSES {
        let h = Harness::new();
        let mut executor = prepared_two(&h, class);
        for (when, token) in [(250, 1), (250, 2), (200, 3)] {
            h.actions.push(set_timer("a", at(when), token));
        }
        executor.step(at(100)).unwrap();
        executor.step(at(300)).unwrap();
        assert_eq!(timer_calls().iter().map(|c| c.0).collect::<Vec<_>>(), vec![3, 1, 2], "{class:?}");

        // A timer whose instant is already past fires in the step that reads it and books no wake.
        let h = Harness::new();
        let mut executor = prepared_two(&h, class);
        h.actions.push(set_timer("a", at(100), 9));
        executor.step(at(300)).unwrap();
        assert_eq!(timer_calls(), vec![(9, 100, 300)], "{class:?}");
        assert_eq!(h.time.next_due(), None);
    }
}

#[test]
fn nx_12_an_instant_between_root_ticks_wakes_at_the_next_root_tick() {
    let h = Harness::new();
    let mut executor = prepared_two(&h, ExecutionClass::Simulation);
    h.actions.push(set_timer("a", TimePoint::new(THIRDS, 1), 1));
    executor.step(at(100)).unwrap();
    assert_eq!(h.time.next_due(), Some(at(334)), "333.33 ns wakes at 334");
    h.time.advance_to(at(333)).unwrap();
    executor.step(at(333)).unwrap();
    assert!(timers().is_empty(), "333 is before 333.33");
    h.time.advance_to(at(334)).unwrap();
    executor.step(at(334)).unwrap();
    let calls = timers();
    assert_eq!((calls.len(), calls[0].2, calls[0].3), (1, TimePoint::new(THIRDS, 1), at(334)), "the authored instant, the step that fired it");

    let h = Harness::new();
    let mut executor = prepared_two(&h, ExecutionClass::Simulation);
    h.actions.push(set_timer("a", TimePoint::new(SAMPLES, 3), 1));
    executor.step(at(100)).unwrap();
    assert_eq!(h.time.next_due(), Some(at(3000)), "an exact conversion wakes at the tick itself");
}

#[test]
fn nx_12_a_timer_just_beyond_the_last_root_tick_is_refused_not_wrapped() {
    // A domain whose tick is 3/2 root ticks: its tick 6148914691236517205 is the root instant i64::MAX + 1/2, between the last root tick and a tick that does not exist. The wake would be at floor + 1.
    let h = Harness::new();
    let halves = ezsdr_kernel::id::ClockDomainId::local(12);
    h.clocks.register(ezsdr_kernel::time::ClockDomain::derived(halves, ROOT, ezsdr_kernel::time::Rational::new(3, 2).unwrap(), 0)).unwrap();
    let mut executor = prepared_two(&h, ExecutionClass::Simulation);
    h.actions.push(set_timer("a", TimePoint::new(halves, 6_148_914_691_236_517_205), 1));
    let error = executor.step(at(100)).unwrap_err();
    assert!(error.message.starts_with("NX-12:") && error.message.contains("beyond the last tick"), "{}", error.message);
    assert_eq!(h.time.next_due(), None, "no wake was booked");
}

#[test]
fn nx_12_a_timer_fires_once_and_only_to_its_component() {
    for class in CLASSES {
        let h = Harness::new();
        let mut executor = prepared_two(&h, class);
        h.actions.push(set_timer("a", at(50), 1));
        executor.step(at(60)).unwrap();
        executor.step(at(70)).unwrap();
        assert_eq!(log().iter().filter(|l| l.starts_with("on_timer")).collect::<Vec<_>>(), vec!["on_timer:a:1"], "{class:?}");
    }
}

#[test]
fn nx_12_timers_with_equal_tokens_both_fire() {
    let h = Harness::new();
    let mut executor = prepared_two(&h, ExecutionClass::HardwareInLoop);
    h.actions.push(set_timer("a", at(50), 5));
    h.actions.push(set_timer("a", at(60), 5));
    executor.step(at(70)).unwrap();
    assert_eq!(timer_calls(), vec![(5, 50, 70), (5, 60, 70)]);
}

#[test]
fn nx_12_the_actions_a_timer_pushes_are_submitted_after_the_components_whole_turn() {
    let h = Harness::new();
    let mut executor = prepared_two(&h, ExecutionClass::HardwareInLoop);
    h.actions.push(set_timer("a", at(50), 1));
    script_timer("a", vec![stop_resource_action("radio")]);
    script_step("a", vec![stop_resource_action("other")], false);
    let progressed = executor.step(at(60)).unwrap().progressed;
    assert!(progressed);
    let l: Vec<_> = log().into_iter().filter(|l| l.starts_with("on_timer") || l.starts_with("step:a") || l.starts_with("submit")).collect();
    assert_eq!(l, vec!["on_timer:a:1", "step:a@60", "submit:resource radio", "submit:resource other"]);
}

fn stop_resource_action(name: &str) -> ezsdr_kernel::event::Action {
    ezsdr_kernel::event::Action::Stop { target: Some(ezsdr_kernel::event::Target::Resource { resource: id(name), path: String::new() }) }
}

#[test]
fn nx_12_a_timer_and_an_update_on_a_span_clock_are_due_by_their_root_instants() {
    // X ends at root 20 000; Y begins at 50 000; both place their start by estimate (TM-13d). A timer at Y:10 and an update at Y:10 are due at root 50 500, and a timer at X:1 000, an
    // instant beyond X's end, at root 51 000: an instant is due by its origin and ratio, not by whether its clock is still running.
    let estimate = ezsdr_kernel::time::ClockEstimate { uncertainty_ticks: Some(5), drift_uncertainty_ppb: None };
    for class in [ExecutionClass::Simulation, ExecutionClass::HardwareInLoop, ExecutionClass::Hardware] {
        let h = Harness::new();
        let stream = ezsdr_kernel::id::ResourceId::parse("radio/rx").unwrap();
        let ratio = || ezsdr_kernel::time::Rational::new(50, 1).unwrap();
        let x_handle = h.clocks.declare_sample_clock(stream.clone(), ROOT, ratio()).unwrap();
        let x = h.clocks.register_estimated_sample_clock(&x_handle, 1_000, estimate).unwrap();
        h.clocks.end(x, at(20_000)).unwrap();
        let y_handle = h.clocks.declare_sample_clock(stream, ROOT, ratio()).unwrap();
        let y = h.clocks.register_estimated_sample_clock(&y_handle, 50_000, estimate).unwrap();
        assert_eq!(h.clocks.sample_clock_record(x).and_then(|r| r.ended_at), Some(at(20_000)), "{class:?} premise: X ended");
        let mut executor = prepared(&h, class, &["c"], &[("a", Some(ezsdr_kernel::module_api::UpdateClass::AtomicRealtime))]);
        h.actions.push(set_timer("c", TimePoint::new(y, 10), 1));
        h.actions.push(set_timer("c", TimePoint::new(x, 1_000), 2));
        h.actions.push(update("c", "a", 1, ezsdr_kernel::module_api::UpdateClass::AtomicRealtime, Some(TimePoint::new(y, 10))));
        let mut fired = Vec::new();
        for until in [100, 50_499, 50_500, 51_000] {
            reads("c", &[("a", at(until))]);
            if class == ExecutionClass::Simulation {
                h.time.advance_to(at(until)).unwrap();
            }
            executor.step(at(until)).unwrap();
            if until == 100 && class == ExecutionClass::Simulation {
                assert_eq!(h.time.next_due(), Some(at(50_500)), "Simulation: the earliest wake is the root instant of Y:10");
            }
            fired.push(timers().len());
        }
        assert_eq!(fired, vec![0, 0, 1, 2], "{class:?}: the timers fire at the passes reaching 50 500 and 51 000");
        assert_eq!(timer_calls(), vec![(1, 10, 50_500), (2, 1_000, 51_000)], "{class:?}");
        assert_eq!(take_values(), vec![0, 0, 1, 1], "{class:?}: the update is in effect from 50 500");
    }
}
