//! Phase 10 stage F1 through a real Session: the capture requests a Session queues take the end of the capture before them (HD-10), `sink.cancel` (HD-11), and the Run stays deterministic (RS-42).

mod support;

use ezsdr_acceptance::rig;
use ezsdr_exec_native::NativeExecutor;
use ezsdr_kernel::coordinator::RunHandle;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::session::{Outcome, SessionAction};
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::time::TimePoint;
use serde_json::json;
use support::{T0, artifact, end_session, loopback_run, output, resource, root};

fn session(temp: &rig::TempDir) -> RunHandle {
    let environment = json!({ "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] } });
    let profile = rig::session_profile("ideal", json!({ "id": "mock" }), &temp.0, environment);
    loopback_run(temp, &profile)
}

/// An untimed `capture` of `n` samples (no `at`: the Kernel chooses the instant, RS-19); the id of the request.
fn capture(run: &mut RunHandle, n: i64) -> u64 {
    let entry = run
        .submit(
            SessionAction::Vocabulary {
                ns: Namespace::parse("sink").unwrap(),
                verb: Ident::parse("capture").unwrap(),
                target: output("rec"),
                at: None,
                params: [(Key::parse("sink.capture_samples").unwrap(), Value::from(n))].into_iter().collect(),
            },
            None,
        )
        .unwrap();
    dispatched(&entry.outcome)
}

fn cancel(run: &mut RunHandle, request: u64) {
    let entry = run
        .submit(
            SessionAction::Vocabulary {
                ns: Namespace::parse("sink").unwrap(),
                verb: Ident::parse("cancel").unwrap(),
                target: output("rec"),
                at: None,
                params: [(Key::parse("sink.request").unwrap(), Value::from(request as i64))].into_iter().collect(),
            },
            None,
        )
        .unwrap();
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{entry:?}");
}

fn dispatched(outcome: &Outcome) -> u64 {
    match outcome {
        Outcome::Admitted { dispatched, .. } => dispatched[0].0,
        other => panic!("not admitted: {other:?}"),
    }
}

fn at(run: &mut RunHandle, microseconds: i64) {
    let clock = root(run);
    run.advance_to(TimePoint::new(clock, T0 + microseconds * 1_000)).unwrap();
}

/// (first sample tick, samples, whether partial) of each capture of `rec`.
fn captures(manifest: &Manifest) -> Vec<(i64, usize, bool)> {
    let count = manifest.artifacts.iter().find(|(o, _)| o.as_str() == "rec").map_or(0, |(_, list)| list.len());
    (0..count)
        .map(|n| {
            let a = artifact(manifest, "rec", n);
            let map = &a.continuity[0];
            (map.first.ticks_in(map.first.domain()).unwrap(), rig::read_capture(a, 1)[0].len(), a.partial)
        })
        .collect()
}

fn finish(run: RunHandle) -> Manifest {
    let clock = root(&run);
    end_session(run, clock, T0 + 8_000_000)
}

#[test]
fn f1_0_a_session_capture_on_an_empty_queue_starts_at_its_admission_instant() {
    // Characterization, taken before the change: an untimed Session request reaches the Sink with `at` = the instant it was admitted at (RS-19), so a capture
    // submitted at sample 1 000 starts there although the first block begins at 0. It stays so: a single `capture()` is unchanged (owner Q2).
    let temp = rig::TempDir::new("f1-0");
    let mut run = session(&temp);
    at(&mut run, 1_000);
    capture(&mut run, 100);
    assert_eq!(captures(&finish(run)), [(1_000, 100, false)]);
}

#[test]
fn f1_1b_a_queued_untimed_request_continues_from_the_end_of_the_one_before_it() {
    // R1 (300 samples from sample 1 000) ends at 1 300 inside the first block; R2 was admitted at sample 1 500, before that block was delivered. Its `at` is the later
    // instant, and without the seam it would skip samples 1 300..1 500, which exist, and report one contiguous capture.
    let temp = rig::TempDir::new("f1-1b");
    let mut run = session(&temp);
    at(&mut run, 1_000);
    capture(&mut run, 300);
    at(&mut run, 1_500);
    capture(&mut run, 100);
    assert_eq!(captures(&finish(run)), [(1_000, 300, false), (1_300, 100, false)]);
}

/// R1 asks for `n1` samples at sample 1 000, R2 for 100 at 1 200, and R1 is cancelled at `cancel_at` microseconds; what the Run produced.
fn cancelled_run(n1: i64, cancel_at: i64, pause_ms: u64) -> (Manifest, Vec<(i64, usize, bool)>) {
    let temp = rig::TempDir::new("f1-17");
    let mut run = session(&temp);
    at(&mut run, 1_000);
    let first = capture(&mut run, n1);
    at(&mut run, 1_200);
    capture(&mut run, 100);
    at(&mut run, cancel_at);
    std::thread::sleep(std::time::Duration::from_millis(pause_ms)); // host time must not enter the Run (RS-42)
    cancel(&mut run, first);
    let manifest = finish(run);
    let seen = captures(&manifest);
    (manifest, seen)
}

#[test]
fn f1_17_a_cancel_at_a_run_instant_is_deterministic_and_leaves_its_partial_and_the_successor() {
    let ((a, seen_a), (b, seen_b)) = (cancelled_run(5_000, 2_500, 0), cancelled_run(5_000, 2_500, 30));
    // The binding names each run's own capture directory, so it is left out; everything else must be equal.
    let project = |manifest: &Manifest| {
        let mut projection = rig::determinism_projection(manifest);
        projection.as_object_mut().unwrap().remove("binding");
        projection
    };
    assert_eq!(project(&a), project(&b), "RS-42: the same script gives the same Run whatever the host does");
    // R1 had 1 000 samples (1 000..2 000) when the cancel came at 2 500; R2 continues from there.
    assert_eq!(seen_a, [(1_000, 1_000, true), (2_000, 100, false)]);
    assert_eq!(seen_a, seen_b);
    let (later, seen_later) = cancelled_run(5_000, 4_500, 0);
    assert_eq!(seen_later, [(1_000, 3_000, true), (4_000, 100, false)], "a cancel at another instant changes what was captured, not only the log's time");
    assert_ne!(project(&a), project(&later));
}

#[test]
fn f1_18_the_cancel_is_in_the_action_log_and_an_unstarted_request_is_answered_as_rejected() {
    let temp = rig::TempDir::new("f1-18");
    let mut run = session(&temp);
    at(&mut run, 1_000);
    let first = capture(&mut run, 300);
    at(&mut run, 1_100);
    cancel(&mut run, first); // R1 has not started: no block has been delivered
    let manifest = finish(run);
    assert!(captures(&manifest).is_empty());
    let verbs: Vec<String> = manifest
        .action_log
        .iter()
        .filter_map(|e| match &e.action {
            SessionAction::Vocabulary { verb, .. } => Some(verb.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(verbs, ["capture", "cancel"]);
    let rejected: Vec<_> = manifest.events.delivered.iter().filter(|event| event.kind.as_str() == "sink.REQUEST_REJECTED").collect();
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert_eq!(rejected[0].payload["action"], first);
    assert_eq!(rejected[0].severity, ezsdr_kernel::event::Severity::Warning);
}

fn cancel_to(run: &mut RunHandle, target: ezsdr_kernel::event::Target, request: i64) -> Outcome {
    let params = [(Key::parse("sink.request").unwrap(), Value::from(request))].into_iter().collect();
    run.submit(SessionAction::Vocabulary { ns: Namespace::parse("sink").unwrap(), verb: Ident::parse("cancel").unwrap(), target, at: None, params }, None).unwrap().outcome
}

#[test]
fn f1_20_a_cancel_is_a_command_and_each_target_is_judged_where_it_always_was() {
    // `cancel` compiles to a Command (HD-6): a component or an output no Sink serves is refused at admission (ezsdr.target, NX-7, KC-23); a resource is the Kernel's to
    // admit and its Provider's to refuse, as for any Command it does not know (MR-29); the Sink's own output admits it, and the Sink answers a request it does not hold.
    let temp = rig::TempDir::new("f1-20");
    let mut run = session(&temp);
    at(&mut run, 1_000);
    let component = cancel_to(&mut run, ezsdr_kernel::event::Target::Component { component: Ident::parse("c1").unwrap() }, 1);
    let unknown = cancel_to(&mut run, output("nothing"), 1);
    let resource_target = cancel_to(&mut run, resource("radio"), 1);
    let own = cancel_to(&mut run, output("rec"), 1);
    let refused_for_target = |outcome: &Outcome| matches!(outcome, Outcome::Rejected { violations } if violations.iter().any(|v| v.check.as_str() == "ezsdr.target"));
    assert!(refused_for_target(&component), "{component:?}");
    assert!(refused_for_target(&unknown), "{unknown:?}");
    assert!(matches!(resource_target, Outcome::Admitted { .. }), "the Kernel admits a Command for a resource: {resource_target:?}");
    assert!(matches!(own, Outcome::Admitted { .. }), "{own:?}");
    let manifest = finish(run);
    let kinds: Vec<&str> = manifest.events.delivered.iter().map(|e| e.kind.as_str()).collect();
    assert!(kinds.contains(&"sink.REQUEST_REJECTED"), "the Sink answered the request it did not hold: {kinds:?}");
}

#[test]
fn f1_18b_a_session_cancel_with_an_at_is_refused_by_the_sink_on_its_own_id() {
    // HD-11: the cancel takes effect when the Sink receives it; one that asks for an instant is answered with REQUEST_REJECTED (HD-14) and the request stays queued.
    let temp = rig::TempDir::new("f1-18b");
    let mut run = session(&temp);
    at(&mut run, 1_000);
    let first = capture(&mut run, 300);
    let clock = root(&run);
    let params = [(Key::parse("sink.request").unwrap(), Value::from(first as i64))].into_iter().collect();
    let entry = run
        .submit(
            SessionAction::Vocabulary { ns: Namespace::parse("sink").unwrap(), verb: Ident::parse("cancel").unwrap(), target: output("rec"), at: Some(TimePoint::new(clock, T0 + 1_500_000)), params },
            None,
        )
        .unwrap();
    let cancel_id = dispatched(&entry.outcome);
    at(&mut run, 2_000);
    let manifest = finish(run);
    let rejected: Vec<_> = manifest.events.delivered.iter().filter(|e| e.kind.as_str() == "sink.REQUEST_REJECTED").collect();
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert_eq!(rejected[0].payload["action"], cancel_id);
    assert_eq!(captures(&manifest), [(1_000, 300, false)], "the request was not cancelled");
}

/// A Session whose capture is fed through a gate component closed for input samples `[closed_from, closed_to)`: the capture's feed carries an `OMITTED` gap (SC-13a).
fn gated_session(temp: &rig::TempDir, closed_from: i64, closed_to: i64) -> RunHandle {
    use ezsdr_acceptance::stream_clock;
    let environment = json!({});
    let mut profile = rig::session_profile("ideal", json!({ "id": "mock" }), &temp.0, environment);
    let module = profile["placements"]["links"][0]["link"].clone();
    let end = |component: &str, port: &str| json!({ "component": component, "port": port });
    profile["bindings"]["exec"] = json!({ "module": { "id": "ezsdr.exec.native", "version": { "major": 1, "minor": 0, "patch": 0 } }, "selector": {} });
    profile["bindings"]["rec"]["feed"] = json!({ "port": end("gate", "out"), "policy": "drop_oldest", "capacity": 64 });
    profile["placements"] = json!({
        "links": [
            { "link": module, "from": end("radio", "rx0"), "to": end("gate", "rx") },
            { "link": module, "from": end("gate", "out"), "to": end("rec", "in") }
        ],
        "islands": [{ "id": { "node": 0, "local": 0 }, "executor": "exec", "components": [{ "component": "gate", "memory_domain": { "node": 0, "local": 0 } }] }]
    });
    let port = |name: &str, direction: &str| json!({ "name": name, "direction": direction, "contract": "ezsdr.stream.cf32" });
    let gate = stream_clock::gate();
    let params = [(stream_clock::params::CLOSED_FROM, closed_from), (stream_clock::params::CLOSED_TO, closed_to)];
    let mut component = json!({
        "id": "gate", "kind": "reactor", "ports": [port("rx", "in"), port("out", "out")],
        "params": params.iter().map(|(key, value)| json!({ "key": key, "schema": {}, "default": value })).collect::<Vec<_>>(),
        "timing": {}, "requires": { "executor_kind": "ezsdr.exec.native" },
        "impl": { "kind": "ezsdr.impl.native", "id": gate.id, "hash": gate.hash }
    });
    component["ports"] = json!([port("rx", "in"), port("out", "out")]);
    let session_spec = json!({ "version": 1, "graph": { "components": { "gate": component }, "links": [
        { "from": end("radio", "rx0"), "to": end("gate", "rx"), "policy": "drop_oldest", "capacity": 64 }
    ] } });
    let mut assembly = rig::assemble(&profile, Default::default());
    assembly.executors.insert(Ident::parse("exec").unwrap(), Box::new(NativeExecutor::new(vec![gate]).unwrap()));
    let initial = support::rx0(&assembly);
    ezsdr_kernel::coordinator::connect_session_spec(&profile, &initial, Some(&session_spec), assembly, ezsdr_kernel::run::Lease::attached()).expect("the Session connects")
}

#[test]
fn f1_0b_a_single_session_capture_behind_a_closed_gate_is_the_same_as_before_the_seam() {
    // Characterization of the Session path with an `OMITTED` leading gap in the feed: a single `capture(n)` has no seam, so S1 changes nothing for it. The gate is closed for input samples [1 500, 2 500);
    // the capture is admitted at sample 2 000, inside the closed window, so its first delivered block carries the leading gap, which HD-10 clips to the capture's instant.
    let temp = rig::TempDir::new("f1-0b");
    let mut run = gated_session(&temp, 1_500, 2_500);
    assert!(matches!(run.state(), ezsdr_kernel::run::RunState::Running {}), "{:?}", run.state());
    at(&mut run, 2_000);
    capture(&mut run, 300);
    let manifest = finish(run);
    let a = artifact(&manifest, "rec", 0);
    let summary: Vec<_> = a
        .continuity
        .iter()
        .map(|m| (m.first.ticks_in(m.first.domain()).unwrap(), m.gaps.iter().map(|g| (g.start.ticks_in(m.domain).unwrap(), g.len, g.lost, g.link_dropped)).collect::<Vec<_>>()))
        .collect();
    assert_eq!(
        (rig::read_capture(a, 1)[0].len(), a.partial, summary),
        (300, false, vec![(2_000, vec![(2_000, 500, Some(500), 0)])]),
        "the leading gap [2 000, 2 500) is kept from the capture's instant, as before the seam"
    );
}
