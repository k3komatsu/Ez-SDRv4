//! Phase 10 stage F3: the example embedding server (`ezsdr_acceptance::example_server`) runs the squelch as a Session component through the protocol: a Session's `session_spec` names the
//! component, its profile feeds the capture Sink from the component's port, and the burst a Session transmits reaches the capture across the squelch's omission (SC-13).

mod support;
#[path = "../../ezsdr-radio-uhd/tests/common/watchdog.rs"]
mod watchdog;

use std::collections::BTreeMap;

use ezsdr_acceptance::{example_server, rig, squelch};
use ezsdr_kernel::manifest::{ArtifactRef, Manifest};
use ezsdr_kernel::session::SessionAction;
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::stream::GapCause;
use ezsdr_kernel::time::{Duration, TimePoint};
use ezsdr_server::protocol::{ChannelRef, Reply, Request, ResourceInit, Response, StreamInit};
use ezsdr_server::{Handled, Server};
use serde_json::{Value as Json, json};
use std::io::{BufRead, Read, Write};
use support::{T0, output, resource};

/// The Session of `gated_session` (`sink_seam.rs`), with the squelch for the gate: the radio loops its transmit back, the squelch listens on `radio.rx0` and feeds `rec`.
/// What a test changes in the Session's documents: the threshold the component declares, and the radio port and contract its `rx` port takes.
struct Setup {
    threshold: Json,
    port: &'static str,
    contract: &'static str,
    faults: Json,
    profile: &'static str,
}

impl Setup {
    fn with(threshold: Json) -> Setup {
        Setup { threshold, port: "rx0", contract: "ezsdr.stream.cf32", faults: json!([]), profile: "ideal" }
    }
}

fn docs(temp: &rig::TempDir, setup: &Setup) -> (Json, Json) {
    let environment = json!({ "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] } });
    let mut profile = rig::session_profile(setup.profile, json!({ "id": "mock" }), &temp.0, environment);
    if setup.faults != json!([]) {
        profile["environment"]["sim.faults"] = setup.faults.clone();
    }
    let module = profile["placements"]["links"][0]["link"].clone();
    let end = |component: &str, port: &str| json!({ "component": component, "port": port });
    profile["bindings"]["exec"] = json!({ "module": { "id": "ezsdr.exec.native", "version": { "major": 1, "minor": 0, "patch": 0 } }, "selector": {} });
    profile["bindings"]["rec"]["feed"] = json!({ "port": end("sq", "out"), "policy": "drop_oldest", "capacity": 64 });
    profile["placements"] = json!({
        "links": [
            { "link": module, "from": end("radio", setup.port), "to": end("sq", "rx") },
            { "link": module, "from": end("sq", "out"), "to": end("rec", "in") }
        ],
        "islands": [{ "id": { "node": 0, "local": 0 }, "executor": "exec", "components": [{ "component": "sq", "memory_domain": { "node": 0, "local": 0 } }] }]
    });
    let port = |name: &str, direction: &str| json!({ "name": name, "direction": direction, "contract": "ezsdr.stream.cf32" });
    let component = json!({
        "id": "sq", "ports": [{ "name": "rx", "direction": "in", "contract": setup.contract }, port("out", "out")],
        "params": [{ "key": squelch::THRESHOLD, "schema": {}, "default": setup.threshold, "update_class": "block_boundary" }],
        "timing": {}, "requires": { "executor_kind": "ezsdr.exec.native" },
        "impl": { "kind": "ezsdr.impl.native", "id": squelch::IMPL_ID, "hash": squelch::impl_hash() }
    });
    let session_spec = json!({ "version": 1, "graph": { "components": { "sq": component }, "links": [
        { "from": end("radio", setup.port), "to": end("sq", "rx"), "policy": "drop_oldest", "capacity": 64 }
    ] } });
    (profile, session_spec)
}

struct Client {
    server: Server,
    root: ezsdr_kernel::id::ClockDomainId,
}

fn result(handled: Handled) -> Response {
    match handled.reply {
        Reply::Result(response) => response,
        Reply::Error(error) => panic!("{error:?}"),
    }
}

impl Client {
    fn connect(temp: &rig::TempDir, threshold: i64) -> Client {
        Client::with(temp, &Setup::with(json!(threshold)))
    }

    fn with(temp: &rig::TempDir, setup: &Setup) -> Client {
        let (profile, session_spec) = docs(temp, setup);
        Client::of(temp, profile, session_spec)
    }

    fn of(temp: &rig::TempDir, profile: Json, session_spec: Json) -> Client {
        let mut server = example_server::server(temp.0.join("runs"));
        result(server.handle(Request::Hello { protocol: 2 }, Vec::new()));
        let stream = || vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0)], ..StreamInit::default() }];
        let initial = Some(BTreeMap::from([("radio".to_owned(), ResourceInit { rx: stream(), tx: stream() })]));
        let request = Request::Connect { profile: Some(profile), initial, session_spec: Some(session_spec), inputs: Vec::new(), capture_memory_bytes: None };
        let Response::Connected { now, .. } = result(server.handle(request, Vec::new())) else { panic!("connected") };
        Client { server, root: now.domain() }
    }

    fn submit(&mut self, action: SessionAction, body: Vec<u8>) {
        let Response::Submitted { entry, .. } = result(self.server.handle(Request::Submit { action }, body)) else { panic!("submitted") };
        assert!(matches!(entry.outcome, ezsdr_kernel::session::Outcome::Admitted { .. }), "{entry:?}");
    }

    /// A burst of `n` samples of amplitude 0.5 sent at `microseconds` after T0.
    fn burst(&mut self, microseconds: i64, n: usize) {
        self.burst_of(microseconds, n, (0.5, 0.0));
    }

    /// A burst of `n` samples `(re, im)` sent at `microseconds` after T0.
    fn burst_of(&mut self, microseconds: i64, n: usize, (re, im): (f32, f32)) {
        let body: Vec<u8> = (0..n).flat_map(|_| re.to_le_bytes().into_iter().chain(im.to_le_bytes())).collect();
        let action = SessionAction::Vocabulary {
            ns: Namespace::parse("radio").unwrap(),
            verb: Ident::parse("send").unwrap(),
            target: resource("radio/tx/s0"),
            at: Some(TimePoint::new(self.root, T0 + microseconds * 1_000)),
            params: BTreeMap::new(),
        };
        self.submit(action, body);
    }

    fn capture(&mut self, n: i64) {
        let action = SessionAction::Vocabulary {
            ns: Namespace::parse("sink").unwrap(),
            verb: Ident::parse("capture").unwrap(),
            target: output("rec"),
            at: None,
            params: [(Key::parse("sink.capture_samples").unwrap(), Value::from(n))].into_iter().collect(),
        };
        self.submit(action, Vec::new());
    }

    fn set_threshold(&mut self, threshold: Json) {
        let action = SessionAction::SetParameter {
            target: ezsdr_kernel::event::Target::Component { component: Ident::parse("sq").unwrap() },
            key: Key::parse(squelch::THRESHOLD).unwrap(),
            value: serde_json::from_value(threshold).unwrap(),
            at: None,
        };
        self.submit(action, Vec::new());
    }

    fn advance_to(&mut self, microseconds: i64) {
        let to = Some(TimePoint::new(self.root, T0 + microseconds * 1_000));
        result(self.server.handle(Request::Advance { to, by: None }, Vec::new()));
    }

    fn finish(mut self) -> Manifest {
        let Response::Finished { manifest, .. } = result(self.server.handle(Request::Finish {}, Vec::new())) else { panic!("finished") };
        *manifest
    }
}

fn captures(manifest: &Manifest) -> Vec<&ArtifactRef> {
    manifest.artifacts.iter().find(|(o, _)| o.as_str() == "rec").map_or_else(Vec::new, |(_, list)| list.iter().collect())
}

/// (first sample tick, samples, [(gap start, len, lost, cause)]) of the one capture of `rec`.
type Summary = (i64, usize, Vec<(i64, u64, Option<u64>, GapCause)>);
fn summary(manifest: &Manifest) -> Summary {
    let artifacts = captures(manifest);
    assert_eq!(artifacts.len(), 1, "one capture: {artifacts:?}");
    let map = &artifacts[0].continuity[0];
    let gaps = map.gaps.iter().map(|g| (g.start.ticks_in(map.domain).unwrap(), g.len, g.lost, g.cause)).collect();
    (map.first.ticks_in(map.first.domain()).unwrap(), rig::read_capture(artifacts[0], 1)[0].len(), gaps)
}

/// The capture the burst at 4 500 µs makes: the quiet blocks before it are one omission of 4 000 samples (the Sink clips the head to the capture's instant), and the loud samples are where the burst is.
fn assert_burst_capture(manifest: &Manifest) {
    assert_burst_capture_at(manifest, 500);
}

fn assert_burst_capture_at(manifest: &Manifest, offset: usize) {
    let (first, len, gaps) = summary(manifest);
    assert_eq!((first, len, gaps), (0, 1_500, vec![(0, 4_000, Some(4_000), GapCause::Omitted {})]));
    let samples = &rig::read_capture(captures(manifest)[0], 1)[0];
    assert_eq!(samples.iter().position(|s| s.0 != 0.0), Some(offset), "the burst's first sample, in the block the squelch let through");
    assert!(samples[offset..offset + 400].iter().all(|s| (s.0 - 0.5).abs() < 1e-3) && samples[offset + 400..].iter().all(|s| s.0 == 0.0), "the 400 burst samples, and nothing else");
}

#[test]
fn f3_3_a_burst_through_the_squelch_reaches_the_capture_and_the_silence_before_it_is_an_omission() {
    // The squelch decides per block (2 000 samples): the blocks before the burst's are left out, so the capture asked for at sample 0 has one `Omitted` gap whose `lost` is what it left out.
    let temp = rig::TempDir::new("f3-3");
    let mut client = Client::connect(&temp, 0);
    client.capture(1_500);
    client.burst(4_500, 400);
    client.advance_to(12_000);
    assert_burst_capture(&client.finish());
}

/// A saved Session that writes no version and no hash runs, and its Manifest says what ran.
#[test]
fn kc_45_a_session_with_no_version_and_no_hash_records_the_exact_ones() {
    let temp = rig::TempDir::new("versionless");
    let (mut profile, mut session_spec) = docs(&temp, &Setup::with(json!(0)));
    for binding in profile["bindings"].as_object_mut().expect("bindings").values_mut() {
        for named in ["module", "profile"] {
            if let Some(named) = binding.get_mut(named) {
                named.as_object_mut().expect("an object").remove("version");
            }
        }
    }
    for placement in profile["placements"]["links"].as_array_mut().expect("links") {
        placement["link"].as_object_mut().expect("a link").remove("version");
    }
    session_spec["graph"]["components"]["sq"]["impl"].as_object_mut().expect("impl").remove("hash");
    let mut client = Client::of(&temp, profile, session_spec);
    client.capture(1_500);
    client.burst(4_500, 400);
    client.advance_to(12_000);
    let manifest = client.finish();
    assert_burst_capture(&manifest);
    let mut ran: Vec<String> =
        manifest.modules.iter().map(|m| format!("{} {}{}", m.module.id, m.module.version, m.profile.as_ref().map_or_else(String::new, |p| format!(" {} {}", p.name, p.version)))).collect();
    ran.sort();
    assert_eq!(ran, ["ezsdr.exec.native 1.0.0", "ezsdr.link.host 1.0.0", "ezsdr.radio.mock 2.0.0 ideal 2.0.0", "ezsdr.sim-engine 1.0.0", "ezsdr.sink.capture 1.2.0"]);
    assert_eq!(manifest.components.iter().map(|(id, hash)| (id.as_str(), hash.to_string())).collect::<Vec<_>>(), [("sq", squelch::impl_hash().to_string())]);
}

#[test]
fn f3_2_noise_only_gives_no_output() {
    let temp = rig::TempDir::new("f3-2-quiet");
    let mut client = Client::connect(&temp, 0);
    client.capture(100);
    client.advance_to(12_000);
    let manifest = client.finish();
    assert!(captures(&manifest).iter().all(|a| a.partial && rig::read_capture(a, 1)[0].is_empty()), "nothing came through: {:?}", captures(&manifest));
}

#[test]
fn f3_2_a_threshold_set_through_the_session_moves_the_interval_the_squelch_passes() {
    // Closed above the burst's power (0.25) and opened at 3 000 µs, before the burst's block: the same capture as the always-open squelch. The other way round, closed at 3 000 µs: nothing.
    let temp = rig::TempDir::new("f3-2-opens");
    let mut client = Client::connect(&temp, 1);
    client.capture(1_500);
    client.advance_to(3_000);
    client.set_threshold(json!(0));
    client.burst(4_500, 400);
    client.advance_to(12_000);
    assert_burst_capture(&client.finish());

    let temp = rig::TempDir::new("f3-2-closes");
    let mut client = Client::connect(&temp, 0);
    client.capture(1_500);
    client.advance_to(3_000);
    client.set_threshold(json!(1));
    client.burst(4_500, 400);
    client.advance_to(12_000);
    let manifest = client.finish();
    assert!(captures(&manifest).iter().all(|a| a.partial && rig::read_capture(a, 1)[0].is_empty()), "the burst was squelched: {:?}", captures(&manifest));
}

#[test]
fn f3_2_a_set_in_the_middle_of_a_block_takes_effect_at_the_next_block_boundary() {
    // The threshold is read at a block's first sample (UC-4): closed at 4 500 µs, inside the block [4000, 6000) that the burst at 4 600 is in, it does not squelch that block.
    let temp = rig::TempDir::new("f3-2-mid-block");
    let mut client = Client::connect(&temp, 0);
    client.capture(1_500);
    client.advance_to(4_500);
    client.set_threshold(json!(1));
    client.burst(4_600, 400);
    client.advance_to(12_000);
    assert_burst_capture_at(&client.finish(), 600);
}

#[test]
fn f3_2_the_quiet_between_two_bursts_is_an_interior_omission() {
    let temp = rig::TempDir::new("f3-2-interior");
    let mut client = Client::connect(&temp, 0);
    client.capture(4_000);
    client.burst(2_500, 400);
    client.burst(6_500, 400);
    client.advance_to(12_000);
    let manifest = client.finish();
    let omitted = |start, len| (start, len, Some(len), GapCause::Omitted {});
    assert_eq!(summary(&manifest), (0, 4_000, vec![omitted(0, 2_000), omitted(4_000, 2_000)]), "the capture's head and the quiet between the bursts' blocks, each one omission");
}

#[test]
fn f3_2_a_burst_across_a_block_boundary_passes_both_blocks_without_a_gap_between() {
    let temp = rig::TempDir::new("f3-2-across");
    let mut client = Client::connect(&temp, 0);
    client.capture(4_000);
    client.burst(3_800, 400);
    client.advance_to(12_000);
    let manifest = client.finish();
    assert_eq!(summary(&manifest), (0, 4_000, vec![(0, 2_000, Some(2_000), GapCause::Omitted {})]), "no gap between the two blocks the burst is in");
}

#[test]
fn f3_2_the_power_is_re_squared_plus_im_squared_against_a_fractional_threshold() {
    // 0 + 0.5i is power 0.25: above 0.2, below 0.3.
    for (threshold, passes) in [(0.2, true), (0.3, false)] {
        let temp = rig::TempDir::new("f3-2-power");
        let mut client = Client::with(&temp, &Setup::with(json!(threshold)));
        client.capture(1_500);
        client.burst_of(4_500, 400, (0.0, 0.5));
        client.advance_to(12_000);
        let manifest = client.finish();
        assert_eq!(captures(&manifest).iter().any(|a| !a.partial), passes, "threshold {threshold}");
    }
}

#[test]
fn f3_2_input_loss_reaches_the_output_as_loss_and_never_as_an_omission() {
    // The radio overflows at 1 ms (a RESTARTED block, SC-13): the quiet blocks after it are left out, and the first block that passes reports the gap as the loss it contains, not as an omission (SC-31).
    let temp = rig::TempDir::new("f3-2-loss");
    let mut setup = Setup::with(json!(0));
    setup.faults = json!([{ "at_ns": 1_000_000, "fault": "rx_overflow", "target": "radio" }]);
    setup.profile = "x3xx";
    let mut client = Client::with(&temp, &setup);
    client.capture(1_500);
    client.burst(160_000, 400);
    client.advance_to(170_000);
    let manifest = client.finish();
    assert_eq!(summary(&manifest), (0, 1_500, vec![(0, 159_996, Some(159_996), GapCause::OverflowRestart {})]));
}

#[test]
fn f3_2_an_input_that_is_not_cf32_is_refused_at_prepare() {
    let temp = rig::TempDir::new("f3-2-sc16");
    let (profile, session_spec) = docs(&temp, &Setup { port: "rx0_sc16", contract: "ezsdr.stream.sc16", ..Setup::with(json!(0)) });
    let mut server = example_server::server(temp.0.join("runs"));
    result(server.handle(Request::Hello { protocol: 2 }, Vec::new()));
    let request = Request::Connect { profile: Some(profile), initial: None, session_spec: Some(session_spec), inputs: Vec::new(), capture_memory_bytes: None };
    let Reply::Error(error) = server.handle(request, Vec::new()).reply else { panic!("the Run ended") };
    let Some(ezsdr_kernel::run::Termination::Failed { stage, reason, .. }) = error.termination else { panic!("{error:?}") };
    assert_eq!(stage, ezsdr_kernel::run::Stage::Prepare, "{reason}");
    assert!(reason.contains("squelch: port rx carries ezsdr.stream.sc16"), "{reason}");
}

/// The example binary on pipes: the replies it gives, read frame by frame.
struct Process {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl Process {
    fn spawn(runs: &std::path::Path, failstop_secs: &str) -> Process {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_ezsdr-example-server"))
            .arg("--runs-dir")
            .arg(runs)
            .env("EZSDR_SERVER_FAILSTOP_SECS", failstop_secs)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let (stdin, stdout) = (child.stdin.take(), std::io::BufReader::new(child.stdout.take().unwrap()));
        Process { child, stdin, stdout }
    }

    fn send(&mut self, request: Request) {
        use ezsdr_server::protocol::RequestFrame;
        let frame = serde_json::to_string(&RequestFrame { request, body_bytes: 0 }).unwrap();
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(format!("{frame}\n").as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    fn ask(&mut self, request: Request) -> Reply {
        use ezsdr_server::protocol::ReplyFrame;
        self.send(request);
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let frame: ReplyFrame = serde_json::from_str(&line).unwrap();
        let mut body = vec![0; frame.body_bytes as usize];
        self.stdout.read_exact(&mut body).unwrap();
        frame.reply
    }

    /// The exit status, polled until `bound`; the instant of the last poll that found the process alive comes with it.
    fn exit(&mut self, bound: std::time::Duration) -> (std::process::ExitStatus, std::time::Instant) {
        let started = std::time::Instant::now();
        let mut alive_until = started;
        loop {
            let polled = std::time::Instant::now();
            if let Some(status) = self.child.try_wait().unwrap() {
                return (status, alive_until);
            }
            alive_until = polled;
            if started.elapsed() > bound {
                watchdog::infra::infra("the server did not exit within the test's bound");
                self.child.kill().unwrap();
                let _ = self.child.wait();
                panic!("the server did not exit");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

#[test]
fn f3_6_the_example_binary_carries_its_implementations() {
    // A `session_spec` naming the squelch connects through the binary: `implementations()` reached `run_process` (the shipped server ends the same Run as NX-3, EA-10).
    watchdog::watch();
    let temp = rig::TempDir::new("f3-6-implementations");
    let (profile, session_spec) = docs(&temp, &Setup::with(json!(0)));
    let mut process = Process::spawn(&temp.0, "60");
    assert!(matches!(process.ask(Request::Hello { protocol: 2 }), Reply::Result(Response::Hello { .. })));
    let stream = || vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0)], ..StreamInit::default() }];
    let initial = Some(BTreeMap::from([("radio".to_owned(), ResourceInit { rx: stream(), tx: stream() })]));
    let connect = Request::Connect { profile: Some(profile), initial, session_spec: Some(session_spec), inputs: Vec::new(), capture_memory_bytes: None };
    assert!(matches!(process.ask(connect), Reply::Result(Response::Connected { .. })));
    drop(process.stdin.take());
    let (status, _) = process.exit(std::time::Duration::from_secs(30));
    assert!(status.success(), "{status:?}");
}

#[test]
fn f3_6_the_example_binary_has_the_failstop_of_the_shipped_one() {
    // EA-15, as `ea_15_the_binary_exits_with_status_3_after_the_failstop_delay_when_it_cannot_finish`: the 320 kB body of a `read` nobody consumes fills stdout, the server blocks in the write
    // and cannot see its input end; after the delay the backstop (the library's `run_process`, the same code as the shipped server's) ends it with status 3 through `_exit`.
    // Both binaries end with `_exit`: with the feature `uhd` this crate links libuhd, whose static destructors `exit` would run (EA-7).
    let source = include_str!("../src/bin/ezsdr-example-server.rs");
    assert!(source.contains("fn _exit(status: i32)") && !source.contains("process::exit"), "the example binary's fail-stop is `_exit`");
    watchdog::watch();
    let temp = rig::TempDir::new("f3-6");
    let mut process = Process::spawn(&temp.0, "2");
    assert!(matches!(process.ask(Request::Hello { protocol: 2 }), Reply::Result(Response::Hello { .. })));
    let initial =
        Some(BTreeMap::from([("radio".to_owned(), ResourceInit { rx: vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0)], ..StreamInit::default() }], tx: Vec::new() })]));
    let connect = Request::Connect { profile: None, initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None };
    let Reply::Result(Response::Connected { now, .. }) = process.ask(connect) else { panic!("connected") };
    let capture = SessionAction::Vocabulary {
        ns: Namespace::parse("sink").unwrap(),
        verb: Ident::parse("capture").unwrap(),
        target: output("rec"),
        at: None,
        params: [(Key::parse("sink.capture_samples").unwrap(), Value::from(40_000))].into_iter().collect(),
    };
    assert!(matches!(process.ask(Request::Submit { action: capture }), Reply::Result(Response::Submitted { .. })));
    let kinds = vec![ezsdr_kernel::event::EventKind::parse(ezsdr_sink::CAPTURE_WRITTEN).unwrap()];
    let within = Some(Duration::new(now.domain(), 1_000_000_000));
    let Reply::Result(Response::Waited { event: Some(event), .. }) = process.ask(Request::WaitFor { kinds, from: 0, within, until: None }) else { panic!("no capture") };
    let uri = event.payload["artifact"]["uri"].as_str().unwrap().to_owned();
    process.send(Request::Read { uri });
    let mut header = String::new();
    process.stdout.read_line(&mut header).unwrap();
    assert!(header.contains("\"read\""), "{header}");
    drop(process.stdin.take());
    // Each poll's instant is taken before its `try_wait`: the last poll that found the server alive proves it lived until at least then, so a backstop that fires at once finds no such poll.
    let ended = std::time::Instant::now();
    let (status, alive_until) = process.exit(std::time::Duration::from_secs(30));
    assert_eq!(status.code(), Some(3));
    let lived = alive_until.duration_since(ended);
    assert!(lived >= std::time::Duration::from_secs(1), "the backstop fired long before its 2 s delay: last seen alive {lived:?} after the input ended");
}

#[test]
fn ea_07_list_stages_prints_the_table() {
    // EA-7: the example binary lists the built-in stage, the two `lab` stages and the `lab` front end, line for line, and exits at once although its input stays open (U-S3, U-3).
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_ezsdr-example-server"))
        .arg("--list-stages")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().expect("stdin is piped");
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > std::time::Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("--list-stages did not exit while its stdin stayed open");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let (mut stdout, mut stderr) = (String::new(), String::new());
    child.stdout.take().unwrap().read_to_string(&mut stdout).unwrap();
    child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    assert_eq!(
        stdout,
        "gain_table\t-\tstage\niq_imbalance\t-\tstage\ndc_offset\t-\tstage\npa_table\t-\tstage\nfir\t-\tstage\ndc_notch\t-\tstage\nlab.memory_polynomial\tlab.memory_polynomial 1\tstage\nlab.phase_noise\tlab.phase_noise 1\tstage\nlab.iq_mixer\tlab.iq_mixer 1\tfrontend\n"
    );
    assert_eq!(stderr, "");
    assert!(status.success(), "{status:?}");
    drop(stdin);
}

#[test]
fn ea_10e_a_component_s_feed_is_left() {
    // EA-10e: a Session's recorder fed from a component's port keeps its capacity on a receive Replay radio, in `connected` and in the Manifest.
    let temp = rig::TempDir::new("ea-10e-component-feed");
    let mut setup = Setup::with(json!(0));
    setup.profile = "x3xx";
    let (mut profile, session_spec) = docs(&temp, &setup);
    profile["bindings"]["radio"]["selector"]["rx_replay"] = json!(true);
    profile["bindings"]["radio"]["selector"]["link_gbps"] = json!([10]);
    assert_eq!(profile["bindings"]["rec"]["feed"]["capacity"], json!(64));
    let mut server = example_server::server(temp.0.join("runs"));
    result(server.handle(Request::Hello { protocol: 2 }, Vec::new()));
    let stream = || vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0)], ..StreamInit::default() }];
    let initial = Some(BTreeMap::from([("radio".to_owned(), ResourceInit { rx: stream(), tx: stream() })]));
    let request = Request::Connect { profile: Some(profile), initial, session_spec: Some(session_spec), inputs: Vec::new(), capture_memory_bytes: None };
    let Response::Connected { profile: used, .. } = result(server.handle(request, Vec::new())) else { panic!("connected") };
    assert_eq!(used["bindings"]["rec"]["feed"]["capacity"], json!(64));
    let Response::Finished { manifest, .. } = result(server.handle(Request::Finish {}, Vec::new())) else { panic!("finished") };
    assert_eq!(manifest.binding.body["bindings"]["rec"]["feed"]["capacity"], json!(64));
}
