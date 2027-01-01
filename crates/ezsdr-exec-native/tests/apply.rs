//! Stage C's tests of how the Executor applies Actions to its components (NX-5, NX-7, NX-8, NX-11):
//! parameter timelines and their classes, ordering, stop, refusals. Every harness test runs in the
//! Simulation and in the Hardware class; the two verdicts must agree.

mod common;

use std::collections::BTreeMap;

use common::*;
use ezsdr_exec_native::NativeExecutor;
use ezsdr_kernel::event::{Action, ComponentActionRefusedPayload, Event, EventKind, EventSource, Severity, Target};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::module_api::{ExecutionClass, Executor, StopMode, UpdateClass};
use ezsdr_kernel::time::TimePoint;

const BB: Option<UpdateClass> = Some(UpdateClass::BlockBoundary);
const AR: Option<UpdateClass> = Some(UpdateClass::AtomicRealtime);

fn steps(executor: &mut NativeExecutor, untils: &[i64]) {
    for &u in untils {
        executor.step(at(u)).unwrap();
    }
}

// ------------------------------------------------------------ C1, C2, C3, C4: lookups

#[test]
fn nx_11_block_boundary_is_looked_up_at_the_blocks_first_sample() {
    for class in CLASSES {
        let h = Harness::new();
        let mut executor = prepared(&h, class, &["c"], &[("k", BB)]);
        h.actions.push(update("c", "k", 1, UpdateClass::BlockBoundary, Some(at(1000))));
        reads("c", &[("k", at(999)), ("k", at(1000)), ("k", at(1001)), ("k", TimePoint::new(SAMPLES, 0)), ("k", TimePoint::new(SAMPLES, 1)), ("k", TimePoint::new(SHIFTED, 0))]);
        steps(&mut executor, &[5000]);
        // `until` is long after the effective instant: the lookup is at the block's first sample.
        assert_eq!(take_values(), vec![0, 1, 1, 0, 1, 0], "{class:?}");
    }
}

#[test]
fn nx_11_atomic_realtime_applies_from_the_first_step_with_until_at_or_after_the_effective_instant() {
    for class in CLASSES {
        let h = Harness::new();
        let mut executor = prepared(&h, class, &["c"], &[("a", AR), ("b", BB)]);
        h.actions.push(update("c", "a", 1, UpdateClass::AtomicRealtime, Some(at(1000))));
        h.actions.push(update("c", "b", 1, UpdateClass::BlockBoundary, Some(at(1000))));
        // Both are asked at an old block's instant: `a` ignores it, `b` reads it.
        reads("c", &[("a", at(100)), ("b", at(100))]);
        let mut seen = Vec::new();
        for until in [500, 999, 1000, 1500] {
            steps(&mut executor, &[until]);
            seen.push(take_values());
        }
        assert_eq!(seen, vec![vec![0, 0], vec![0, 0], vec![1, 0], vec![1, 0]], "{class:?}");

        // With no instant an atomic update is in effect at the very step that read it.
        let h = Harness::new();
        let mut executor = prepared(&h, class, &["c"], &[("a", AR)]);
        reads("c", &[("a", at(0))]);
        steps(&mut executor, &[600]);
        h.actions.push(update("c", "a", 5, UpdateClass::AtomicRealtime, None));
        steps(&mut executor, &[700]);
        assert_eq!(take_values(), vec![0, 5], "{class:?}");
    }
}

#[test]
fn nx_11_same_instant_last_arrival_is_in_effect_and_instants_order_the_rest() {
    let lookups: Vec<_> = [99, 100, 199, 200, 299, 300, 10_000].iter().map(|&t| ("k", at(t))).collect();
    let expected = vec![0, 1, 1, 4, 4, 3, 3];
    for class in CLASSES {
        let h = Harness::new();
        let mut executor = prepared(&h, class, &["c"], &[("k", BB)]);
        reads("c", &lookups);
        for (value, when) in [(2, 300), (1, 100), (3, 300), (4, 200)] {
            h.actions.push(update("c", "k", value, UpdateClass::BlockBoundary, Some(at(when))));
        }
        steps(&mut executor, &[10]);
        assert_eq!(take_values(), expected, "{class:?}: one step");

        // The same updates across two steps: the later-instant ones first.
        let h = Harness::new();
        let mut executor = prepared(&h, class, &["c"], &[("k", BB)]);
        reads("c", &lookups);
        h.actions.push(update("c", "k", 2, UpdateClass::BlockBoundary, Some(at(300))));
        h.actions.push(update("c", "k", 3, UpdateClass::BlockBoundary, Some(at(300))));
        steps(&mut executor, &[10]);
        take_values();
        h.actions.push(update("c", "k", 1, UpdateClass::BlockBoundary, Some(at(100))));
        h.actions.push(update("c", "k", 4, UpdateClass::BlockBoundary, Some(at(200))));
        steps(&mut executor, &[20]);
        assert_eq!(take_values(), expected, "{class:?}: two steps");
    }
}

#[test]
fn nx_11_a_late_update_is_in_effect_from_its_own_instant_and_no_earlier_lookup_changes() {
    for class in CLASSES {
        let h = Harness::new();
        let mut executor = prepared(&h, class, &["c"], &[("k", BB), ("a", AR)]);
        reads("c", &[("k", at(300)), ("k", at(50))]);
        steps(&mut executor, &[500]);
        assert_eq!(take_values(), vec![0, 0]);
        // Received at until = 600, effective at 100: a lookup at 300 now sees it (reading R1).
        h.actions.push(update("c", "k", 1, UpdateClass::BlockBoundary, Some(at(100))));
        h.actions.push(update("c", "a", 1, UpdateClass::AtomicRealtime, Some(at(100))));
        reads("c", &[("k", at(50)), ("k", at(100)), ("k", at(300)), ("k", at(700)), ("a", at(0))]);
        steps(&mut executor, &[600]);
        assert_eq!(take_values(), vec![0, 1, 1, 1, 1], "{class:?}");
        // No instant: effective at the receiving step's `until`.
        h.actions.push(update("c", "k", 2, UpdateClass::BlockBoundary, None));
        reads("c", &[("k", at(799)), ("k", at(800))]);
        steps(&mut executor, &[800]);
        assert_eq!(take_values(), vec![1, 2], "{class:?}");
    }
}

#[test]
fn nx_11_an_instant_in_an_unrelated_domain_fails_the_step() {
    let h = Harness::new();
    let mut executor = prepared(&h, ExecutionClass::Simulation, &["c"], &[("k", BB)]);
    let other = TimePoint::new(ROOT2, 5);
    for (action, kind) in [(update("c", "k", 1, UpdateClass::BlockBoundary, Some(other)), "UpdateParameter"), (set_timer("c", other, 1), "SetTimer")] {
        h.actions.push(action);
        let error = executor.step(at(10)).unwrap_err();
        // The rule, the domain, and the Action that carried the instant.
        assert!(error.message.starts_with("NX-11:") && error.message.contains(&ROOT2.to_string()) && error.message.contains(&format!("{kind} for component c")), "{}", error.message);
    }
    // A lookup instant in the unrelated domain is an error for a block_boundary key; a fixed or an
    // atomic_realtime key ignores `t` (NX-11), so it is not asked about its domain.
    let h = Harness::new();
    let mut executor = prepared(&h, ExecutionClass::Simulation, &["c"], &[("k", BB), ("a", AR), ("f", None)]);
    reads("c", &[("k", other), ("a", other), ("f", other)]);
    executor.step(at(20)).unwrap();
    let got = take_reads();
    assert!(got[0].3.as_ref().unwrap_err().starts_with("NX-11:"), "{got:?}");
    assert_eq!((got[1].3.clone(), got[2].3.clone()), (Ok(0), Ok(0)), "{got:?}");
}

#[test]
fn nx_11_two_islands_on_one_executor_have_one_timeline_per_component() {
    let h = Harness::new();
    let mut executor = NativeExecutor::new(vec![reader()]).unwrap();
    for (n, name) in [(0, "c"), (1, "d")] {
        executor.prepare(&island(n, &[name]), h.ctx(n, ExecutionClass::Simulation, &[component(name, vec![param("k", BB)])])).unwrap();
    }
    reads("c", &[("k", at(100))]);
    reads("d", &[("k", at(100))]);
    h.actions.push(update("c", "k", 1, UpdateClass::BlockBoundary, Some(at(0))));
    h.actions.push(update("d", "k", 2, UpdateClass::BlockBoundary, Some(at(0))));
    steps(&mut executor, &[10]);
    // `c` before `d` (id order): each sees only its own.
    assert_eq!(take_values(), vec![1, 2]);
}

#[test]
fn nx_11_params_value_of_an_undeclared_key_and_of_a_fixed_key() {
    for class in CLASSES {
        let h = Harness::new();
        let mut executor = prepared(&h, class, &["c"], &[("fixed", None)]);
        reads("c", &[("fixed", at(0)), ("fixed", at(1_000_000)), ("nope", at(0))]);
        steps(&mut executor, &[10]);
        let got = take_reads();
        assert_eq!((got[0].3.clone(), got[1].3.clone()), (Ok(0), Ok(0)), "a fixed key is its default at any instant");
        let message = got[2].3.clone().unwrap_err();
        assert!(message.starts_with("NX-11:") && message.contains("component c") && message.contains("nope"), "{message}");
        // An update for an undeclared key fails the step naming it. (An update of a fixed key cannot arrive: admission refuses it, RS-52.)
        h.actions.push(update("c", "nope", 1, UpdateClass::BlockBoundary, None));
        let error = executor.step(at(20)).unwrap_err();
        assert!(error.message.starts_with("NX-11:") && error.message.contains("nope"), "{}", error.message);
    }
}

// ------------------------------------------------------------ C5: the prepare refusal

#[test]
fn nx_11_a_cold_or_hardware_timed_parameter_is_refused_at_prepare() {
    for (class, word) in [(UpdateClass::Cold, "cold"), (UpdateClass::HardwareTimed, "hardware_timed")] {
        for exec_class in [ExecutionClass::Simulation, ExecutionClass::Hardware] {
            let h = Harness::new();
            let mut executor = NativeExecutor::new(vec![reader()]).unwrap();
            let error = executor.prepare(&island(0, &["c"]), h.ctx(0, exec_class, &[component("c", vec![param("k", Some(class))])])).unwrap_err();
            assert!(error.message.starts_with("NX-11: component c's parameter ext.test.k") && error.message.contains(word), "{}", error.message);
            assert_eq!(SCRIPT.with(|s| s.borrow().made), 0, "refused before the component is built");
            assert!(log().is_empty(), "{:?}", log());
        }
    }
    // The two classes it applies, and no class, prepare.
    for params in [vec![param("k", BB)], vec![param("k", AR)], vec![param("k", None)]] {
        let h = Harness::new();
        let mut executor = NativeExecutor::new(vec![reader()]).unwrap();
        executor.prepare(&island(0, &["c"]), h.ctx(0, ExecutionClass::Simulation, &[component("c", params)])).unwrap();
        assert_eq!(SCRIPT.with(|s| s.borrow().made), 1);
    }
    // The components loaded before a refused one stay, and `stop` and `cleanup` reach them (NX-3, MA-7).
    let h = Harness::new();
    let mut executor = NativeExecutor::new(vec![reader()]).unwrap();
    let error = executor.prepare(&island(0, &["c", "d"]), h.ctx(0, ExecutionClass::Simulation, &[component("c", vec![]), component("d", vec![param("k", Some(UpdateClass::Cold))])])).unwrap_err();
    assert!(error.message.starts_with("NX-11: component d's parameter ext.test.k"), "{}", error.message);
    assert_eq!(SCRIPT.with(|s| s.borrow().made), 1);
    executor.stop(StopMode::Orderly).unwrap();
    executor.cleanup();
    assert_eq!(log(), vec!["prepare:c:links=c.rx:source=island 100".to_owned(), "stop:c:Orderly".to_owned(), "cleanup:c".to_owned()]);
}

// ------------------------------------------------------------ C7: Stop

#[test]
fn nx_11_a_value_the_component_does_not_accept_is_refused_and_the_one_before_stays() {
    for class in CLASSES {
        let h = Harness::with_rows(&[(0, "a")]);
        let mut executor = prepared(&h, class, &["a"], &[("even", BB), ("k", BB)]);
        h.actions.push(update("a", "even", 4, UpdateClass::BlockBoundary, None));
        h.actions.push(update("a", "even", 5, UpdateClass::BlockBoundary, Some(at(10))));
        h.actions.push(update("a", "k", 5, UpdateClass::BlockBoundary, None));
        reads("a", &[("even", at(10)), ("k", at(10))]);
        executor.step(at(10)).unwrap();
        assert_eq!(take_values(), [4, 5], "{class:?}: the refused value is never read, and a key the component does not judge takes any");
        let refusals = h.refusals();
        let bodies: Vec<_> = refusals.iter().map(|e| ComponentActionRefusedPayload::from_payload(&e.payload).unwrap()).map(|p| (p.action, p.violations, p.check)).collect();
        assert_eq!(bodies, [(2, 1, "ezsdr.parameter_value".to_owned())], "{class:?}");
        assert!(refusals.iter().all(|e| e.severity == Severity::Warning && e.time == at(10)), "{refusals:?}");
        assert_eq!(h.refused_count(0, "a"), Some(1), "{class:?}");
        // A key the component does not declare fails the step, whatever it would say of the value.
        let h = Harness::with_rows(&[(0, "a")]);
        let mut executor = prepared(&h, class, &["a"], &[("k", BB)]);
        h.actions.push(update("a", "even", 5, UpdateClass::BlockBoundary, None));
        assert!(executor.step(at(10)).unwrap_err().message.starts_with("NX-11: component a declares no parameter"), "{class:?}");
        assert!(h.refusals().is_empty(), "{class:?}");
    }
}

#[test]
fn nx_08_a_stop_action_stops_the_component_once_and_it_is_never_stepped_again() {
    let h = Harness::new();
    let mut executor = prepared(&h, ExecutionClass::Simulation, &["a", "b"], &[("k", BB)]);
    // A timer pending far ahead has booked a wake; the Stop cancels it (NX-8).
    h.actions.push(set_timer("a", at(500), 1));
    assert!(executor.step(at(50)).unwrap().progressed);
    assert_eq!(h.time.next_due(), Some(at(500)));

    h.actions.push(stop_component("a"));
    assert!(executor.step(at(100)).unwrap().progressed);
    assert_eq!(h.time.next_due(), None, "the stopped component's wake is cancelled");
    let l = log();
    assert!(l.contains(&"stop:a:Orderly".to_owned()) && !l.contains(&"step:a@100".to_owned()) && l.contains(&"step:b@100".to_owned()), "{l:?}");

    // Later Actions for the stopped component are refused with an event, book no wake and fail nothing.
    h.actions.push(update("a", "k", 1, UpdateClass::BlockBoundary, None));
    h.actions.push(set_timer("a", at(150), 2));
    h.actions.push(stop_component("a"));
    executor.step(at(200)).unwrap();
    assert_eq!(h.time.next_due(), None, "an Action for a stopped component booked nothing");
    assert_eq!(log().iter().filter(|l| *l == "stop:a:Orderly").count(), 1);

    // Past the old instant: no wake is left to fire, and nothing reaches the stopped component, while `b` keeps being stepped.
    assert_eq!(h.time.advance_to(at(500)).unwrap(), 0, "no callback is left");
    steps(&mut executor, &[500, 600]);
    let l = log();
    assert!(!l.iter().any(|x| x.starts_with("on_timer:a") || x == "step:a@500" || x == "step:a@600"), "{l:?}");
    assert!(l.contains(&"step:b@600".to_owned()));

    executor.stop(StopMode::Orderly).unwrap();
    assert_eq!(log().iter().filter(|l| l.starts_with("stop:")).collect::<Vec<_>>(), vec!["stop:a:Orderly", "stop:b:Orderly"]);
    executor.cleanup();
    executor.cleanup();
    assert_eq!(log().iter().filter(|l| l.starts_with("cleanup:")).collect::<Vec<_>>(), vec!["cleanup:a", "cleanup:b"]);
}

#[test]
fn nx_08_an_update_or_a_timer_for_a_stopped_component_is_refused_and_a_second_stop_is_silent() {
    for class in CLASSES {
        let h = Harness::with_rows(&[(0, "a")]);
        let mut executor = prepared(&h, class, &["a"], &[("k", BB)]);
        h.actions.push(stop_component("a"));
        executor.step(at(10)).unwrap();
        h.actions.push(update("a", "k", 1, UpdateClass::BlockBoundary, None));
        h.actions.push(set_timer("a", at(150), 2));
        h.actions.push(stop_component("a"));
        executor.step(at(20)).unwrap();
        let refusals = h.refusals();
        let bodies: Vec<_> = refusals.iter().map(|e| ComponentActionRefusedPayload::from_payload(&e.payload).unwrap()).map(|p| (p.action, p.violations, p.check)).collect();
        assert_eq!(bodies, [(2, 1, "ezsdr.component_stopped".to_owned()), (1, 1, "ezsdr.component_stopped".to_owned())], "{class:?}");
        assert!(refusals.iter().all(|e| e.severity == Severity::Warning && e.time == at(20)), "{refusals:?}");
        assert_eq!(h.refused_count(0, "a"), Some(2), "{class:?}");
        assert_eq!(h.time.next_due(), None, "a refused timer books nothing");
    }
}

#[test]
fn nx_08_a_stop_that_fails_is_a_step_error_and_the_component_is_still_stopped_once() {
    let h = Harness::new();
    let mut executor = prepared(&h, ExecutionClass::Simulation, &["a"], &[]);
    SCRIPT.with(|s| s.borrow_mut().failing_stop.push("a".to_owned()));
    h.actions.push(stop_component("a"));
    assert_eq!(executor.step(at(10)).unwrap_err().message, "test: a fails its stop");
    // Stopped despite the error: not stepped, and `Executor::stop` does not call it again.
    executor.step(at(20)).unwrap();
    executor.stop(StopMode::Orderly).unwrap();
    assert_eq!(log().iter().filter(|l| l.starts_with("stop:a")).count(), 1);
    assert!(!log().contains(&"step:a@20".to_owned()));
}

#[test]
fn nx_08_cleanup_twice_leaves_no_applied_state() {
    let h = Harness::new();
    let mut executor = prepared(&h, ExecutionClass::Simulation, &["a"], &[("k", BB)]);
    h.actions.push(set_timer("a", at(500), 1));
    executor.step(at(10)).unwrap();
    executor.cleanup();
    executor.cleanup();
    // After cleanup a queued timer books nothing and nothing fires.
    h.actions.push(set_timer("a", at(900), 2));
    h.time.advance_to(at(500)).unwrap();
    executor.step(at(900)).unwrap();
    assert_eq!(h.time.next_due(), None);
    assert!(!log().iter().any(|l| l.starts_with("on_timer")));
}

#[test]
fn nx_08_stop_and_cleanup_each_cancel_the_wakes_of_pending_timers() {
    // A component the Run still holds when the Executor stops, or is cleaned up, leaves no wake behind
    // and no timer that fires later.
    for end in ["stop", "cleanup"] {
        let h = Harness::new();
        let mut executor = prepared(&h, ExecutionClass::Simulation, &["a", "b"], &[]);
        h.actions.push(set_timer("a", at(500), 1));
        h.actions.push(set_timer("b", at(700), 2));
        executor.step(at(10)).unwrap();
        assert_eq!(h.time.next_due(), Some(at(500)));
        if end == "stop" {
            executor.stop(StopMode::Orderly).unwrap();
        } else {
            executor.cleanup();
        }
        assert_eq!(h.time.next_due(), None, "{end}: both wakes are cancelled");
        assert_eq!(h.time.advance_to(at(800)).unwrap(), 0, "{end}");
        executor.step(at(800)).unwrap();
        assert!(!log().iter().any(|l| l.starts_with("on_timer")), "{end}: {:?}", log());
    }
}

// ------------------------------------------------------------ C8: what is refused

fn command(target: Target) -> Action {
    Action::Command { target, ns: ezsdr_kernel::spec::Namespace::parse("test").unwrap(), verb: id("go"), params: BTreeMap::new(), at: None }
}

fn emit(target: Target) -> Action {
    Action::Emit {
        target,
        event: Event {
            source: EventSource::Kernel {},
            time: TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0),
            severity: Severity::Info,
            kind: EventKind::parse("test.custom").unwrap(),
            payload: serde_json::Value::Null,
        },
    }
}

#[test]
fn nx_07_a_command_or_an_emit_for_a_component_fails_the_step() {
    for class in CLASSES {
        let h = Harness::new();
        let mut executor = prepared(&h, class, &["a"], &[("k", BB)]);
        let target = || Target::Component { component: id("a") };
        // An Action queued before the refused one is applied; the refused one fails the step.
        reads("a", &[("k", at(100))]);
        h.actions.push(update("a", "k", 7, UpdateClass::BlockBoundary, Some(at(0))));
        h.actions.push(command(target()));
        let error = executor.step(at(10)).unwrap_err();
        assert_eq!(error.message, "NX-7: ezsdr.exec.native 1.0.0 applies no Command for component a");
        assert!(!log().iter().any(|l| l.starts_with("step:")), "no component is stepped: {:?}", log());
        h.actions.push(emit(target()));
        assert_eq!(executor.step(at(20)).unwrap_err().message, "NX-7: ezsdr.exec.native 1.0.0 applies no Emit for component a");
        executor.step(at(30)).unwrap();
        assert_eq!(take_values(), vec![7], "the update queued before the refusal was applied");

        // A Command for a stopped component fails too: the kind is checked first.
        h.actions.push(stop_component("a"));
        executor.step(at(40)).unwrap();
        h.actions.push(command(target()));
        assert!(executor.step(at(50)).unwrap_err().message.starts_with("NX-7:"));
    }
}

#[test]
fn nx_07_an_action_that_names_no_component_of_this_executor_fails_the_step() {
    let h = Harness::new();
    let mut executor = prepared(&h, ExecutionClass::Simulation, &["a"], &[]);
    for (action, needle) in [
        (Action::Stop { target: None }, "the Run"),
        (stop_resource("radio"), "resource radio"),
        (set_timer("zz", at(5), 1), "component zz"),
        (update("zz", "k", 1, UpdateClass::BlockBoundary, None), "component zz"),
    ] {
        h.actions.push(action);
        let error = executor.step(at(10)).unwrap_err();
        assert!(error.message.starts_with("NX-7:") && error.message.contains(needle), "{}", error.message);
    }
}

fn stop_resource(name: &str) -> Action {
    Action::Stop { target: Some(Target::Resource { resource: id(name), path: String::new() }) }
}

// ------------------------------------------------------------ C9 and the drain

#[test]
fn nx_07_every_queued_action_is_applied_in_one_step() {
    let h = Harness::new();
    let mut executor = prepared(&h, ExecutionClass::Simulation, &["a"], &[("k", BB)]);
    for value in 1..=3 {
        h.actions.push(update("a", "k", value, UpdateClass::BlockBoundary, Some(at(0))));
    }
    h.actions.push(set_timer("a", at(50), 1));
    reads("a", &[("k", at(10))]);
    executor.step(at(10)).unwrap();
    assert_eq!(h.actions.len(), 0, "the whole queue is drained in one step");
    assert_eq!(take_values(), vec![3]);
    assert_eq!(h.time.next_due(), Some(at(50)));
}

#[test]
fn nx_07_actions_are_applied_before_any_component_is_stepped_in_the_same_step() {
    let h = Harness::new();
    let mut executor = prepared(&h, ExecutionClass::Simulation, &["a", "b"], &[("k", BB)]);
    h.actions.push(update("b", "k", 9, UpdateClass::BlockBoundary, Some(at(10))));
    h.actions.push(stop_component("a"));
    reads("b", &[("k", at(10))]);
    executor.step(at(10)).unwrap();
    let l = log();
    let stop = l.iter().position(|x| x == "stop:a:Orderly").unwrap();
    let step = l.iter().position(|x| x == "step:b@10").unwrap();
    assert!(stop < step, "{l:?}");
    assert_eq!(take_values(), vec![9], "the first lookup of the step already sees the update");
}

#[test]
fn nx_07_an_action_is_applied_before_the_next_recv() {
    // MA-14b: `recv` acknowledges the Actions taken before it, so each check runs at the start of a
    // `recv` call and asserts the Executor applied the previous Action before making it. Each Action
    // has an effect of its own to see: the last one moves the earliest wake.
    let h = Harness::new();
    let mut executor = prepared(&h, ExecutionClass::Simulation, &["a", "d"], &[("k", BB)]);
    let (t1, t2, t3) = (h.time.clone(), h.time.clone(), h.time.clone());
    {
        let mut checks = h.actions.checks.lock().unwrap();
        checks.push_back(Box::new(|| assert!(log().iter().all(|l| l != "stop:d:Orderly"), "nothing is applied before the first recv")));
        checks.push_back(Box::new(move || assert_eq!(t1.next_due(), Some(at(50)), "the first SetTimer is applied before the second recv")));
        checks.push_back(Box::new(|| assert!(log().contains(&"stop:d:Orderly".to_owned()), "the Stop is applied before the third recv")));
        checks.push_back(Box::new(move || assert_eq!(t2.next_due(), Some(at(50)), "an Action that changes nothing visible leaves the wake alone")));
        checks.push_back(Box::new(move || assert_eq!(t3.next_due(), Some(at(40)), "the last SetTimer is applied before the receive that finds the queue empty")));
    }
    for action in [set_timer("a", at(50), 1), stop_component("d"), update("a", "k", 1, UpdateClass::BlockBoundary, None), set_timer("a", at(40), 2)] {
        h.actions.push(action);
    }
    executor.step(at(10)).unwrap();
    assert!(h.actions.checks.lock().unwrap().is_empty(), "every check ran");

    // An update is applied before the next `recv` too: one that cannot be applied fails the step before
    // any later Action is taken.
    let h = Harness::new();
    let mut executor = prepared(&h, ExecutionClass::Simulation, &["a"], &[("k", BB)]);
    h.actions.push(update("a", "nope", 1, UpdateClass::BlockBoundary, None));
    h.actions.push(set_timer("a", at(50), 1));
    assert!(executor.step(at(10)).unwrap_err().message.starts_with("NX-11:"));
    assert_eq!(log().iter().filter(|l| *l == "recv").count(), 1, "the second Action was not taken");
    assert_eq!(h.actions.len(), 1);
}

#[test]
fn nx_05_applying_an_action_is_progress_and_a_mutual_update_never_quiesces() {
    // (a) A step that only applies an Action reports progress; the next one does not.
    let h = Harness::new();
    let mut executor = prepared(&h, ExecutionClass::Simulation, &["a", "b"], &[("x", AR)]);
    h.actions.push(update("a", "x", 1, UpdateClass::AtomicRealtime, None));
    assert!(executor.step(at(10)).unwrap().progressed, "applying an Action is progress (MA-20)");
    assert!(!executor.step(at(10)).unwrap().progressed);

    // (b) Two components that each answer a change of their own `x` with a change of the other's, deriving
    // the new value from the one they observe: the relay below feeds what they submit back into the queue,
    // as the Kernel does. Every step reports progress, far past the Kernel's round cap (the Kernel ends such
    // a Run, not the Executor), and each update is in effect in the step that receives it: step k applies
    // the value k, so a component that saw it one step late would break the sequence.
    let h = Harness::new();
    let mut executor = prepared(&h, ExecutionClass::Simulation, &["a", "b"], &[("x", AR)]);
    SCRIPT.with(|s| {
        s.borrow_mut().relays.insert("a".to_owned(), "b".to_owned());
        s.borrow_mut().relays.insert("b".to_owned(), "a".to_owned());
    });
    h.actions.push(update("a", "x", 1, UpdateClass::AtomicRealtime, None));
    for (relayed, round) in (0..1_100).enumerate() {
        assert!(executor.step(at(10)).unwrap().progressed, "round {round}");
        let submitted = h.out.submitted.lock().unwrap().clone();
        assert_eq!(submitted.len(), relayed + 1, "exactly one answer per step: round {round}");
        let Action::UpdateParameter { value, target, .. } = &submitted[relayed] else { panic!("an update") };
        assert_eq!((int(value), target.to_string()), (round + 2, format!("component {}", if round % 2 == 0 { "b" } else { "a" })), "round {round}");
        h.actions.push(submitted[relayed].clone());
    }
    reads("a", &[("x", at(0))]);
    reads("b", &[("x", at(0))]);
    executor.step(at(10)).unwrap();
    assert_eq!(take_values(), vec![1_101, 1_100]);
}
