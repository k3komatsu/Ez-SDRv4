//! The top-level Spec Run (#122, spec 16 EA-14): `run` replaces `connect`, answers with its Manifest and leaves only `read`; what its documents and the layout answer is
//! refused before a directory is made or a device opens, and a refused `connect` or `run` ends the server (#132).

use super::*;
use ezsdr_kernel::manifest::RunKind;
use ezsdr_server::test_support::{Watch, watched_server};
use std::sync::Weak;

/// An opener's record: how often it was called, and the last device it made.
pub(super) struct Opens {
    count: Arc<AtomicU64>,
    device: Arc<Mutex<Weak<FakeDevice>>>,
}

impl Opens {
    fn new() -> Opens {
        Opens { count: Arc::default(), device: Arc::new(Mutex::new(Weak::new())) }
    }

    pub(super) fn count(&self) -> u64 {
        self.count.load(Ordering::SeqCst)
    }
}

/// A Config whose opener counts its calls and keeps a `Weak` to each device it makes (the pattern of `ea_07_the_device_is_released_when_the_session_ends`); `faults` are the device's.
fn tracked_with(dir: &Path, faults: fn() -> Vec<ezsdr_radio_uhd::FakeFault>) -> (Config, Opens) {
    let opens = Opens::new();
    let (count, made) = (opens.count.clone(), opens.device.clone());
    let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| {
        count.fetch_add(1, Ordering::SeqCst);
        let device = Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, faults: faults(), ..FakeConfig::default() }));
        *made.lock().unwrap() = Arc::downgrade(&device);
        Ok(device as Arc<dyn Device>)
    });
    (Config { open_device: Some(open), ..config(dir) }, opens)
}

pub(super) fn tracked(dir: &Path) -> (Config, Opens) {
    tracked_with(dir, Vec::new)
}

/// A Config whose opener counts its calls and refuses every one: a mutant that reaches the open gets a counted refusal, not a hang.
fn refusing(dir: &Path) -> (Config, Opens) {
    let opens = Opens::new();
    let count = opens.count.clone();
    let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| {
        count.fetch_add(1, Ordering::SeqCst);
        Err(ezsdr_radio_uhd::DeviceError::failed("Failed to claim device (refused by the test's opener)"))
    });
    (Config { open_device: Some(open), ..config(dir) }, opens)
}

/// A writer that, at the first byte of each reply frame, records whether the device the opener made last has been released.
struct Observing {
    device: Arc<Mutex<Weak<FakeDevice>>>,
    released: Vec<bool>,
    bytes: Vec<u8>,
    at_start: bool,
}

impl Observing {
    fn new(opens: &Opens) -> Observing {
        Observing { device: opens.device.clone(), released: Vec::new(), bytes: Vec::new(), at_start: true }
    }

    fn frames(&self) -> Vec<(ReplyFrame, Vec<u8>)> {
        let mut reader = BufReader::new(Cursor::new(self.bytes.clone()));
        std::iter::from_fn(|| reply_from(&mut reader)).collect()
    }
}

impl Write for Observing {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.at_start {
            self.released.push(self.device.lock().unwrap().upgrade().is_none());
        }
        self.at_start = buf.ends_with(b"\n");
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// `receive_spec` fed from the cf32 view, which the UHD profile places, plus the frequency its envelope allows.
fn fake_receive(n: i64) -> serde_json::Value {
    let mut spec = receive_spec(n);
    spec["outputs"][0]["feed"]["port"]["port"] = json!("rx0");
    spec["resources"]["radio"]["requires"]["radio.rx.c0.frequency_hz"] = json!({ "kind": "eq", "value": 1.0e9 });
    spec
}

/// A Spec Run's profile on the UHD radio: no `feed` (SB-22g).
fn fake_profile(dir: &Path) -> serde_json::Value {
    ezsdr_server::without_feeds(&uhd_profile(dir))
}

/// A saved Spec Run's profile that writes no version, or an older compatible one, runs, and
/// the Manifest says what ran (SB-22e, MA-33, KC-45).
#[test]
fn sb_22e_a_run_takes_a_profile_with_no_version_or_an_older_one() {
    let temp = TempDir::new("versions");
    let written = ezsdr_server::without_feeds(&ezsdr_server::default_profile(&temp.0.join("cap").to_string_lossy()));
    for older in [None, Some(json!({ "major": 1, "minor": 0, "patch": 0 }))] {
        let mut profile = written.clone();
        for binding in profile["bindings"].as_object_mut().unwrap().values_mut() {
            for named in ["module", "profile"] {
                if let Some(named) = binding.get_mut(named) {
                    named.as_object_mut().unwrap().remove("version");
                }
            }
        }
        if let Some(older) = older {
            profile["bindings"]["rec"]["module"]["version"] = older;
        }
        profile["placements"] = json!({ "links": [{ "link": { "id": "ezsdr.link.host" }, "from": { "component": "radio", "port": "rx0_sc16" }, "to": { "component": "rec", "port": "in" } }] });
        let mut server = greeted(&temp.0);
        let (manifest, _) = spec_ran(run(&mut server, receive_spec(1_000), Some(profile), Some(10_000_000)));
        assert_eq!(manifest.termination.reason, stopped_by_the_client(), "{:?}", manifest.termination);
        let mut ran: Vec<String> =
            manifest.modules.iter().map(|m| format!("{} {}{}", m.module.id, m.module.version, m.profile.as_ref().map_or_else(String::new, |p| format!(" {} {}", p.name, p.version)))).collect();
        ran.sort();
        assert_eq!(ran, ["ezsdr.link.host 1.0.0", "ezsdr.radio.mock 2.0.0 x3xx 0.1.0", "ezsdr.sim-engine 1.0.0", "ezsdr.sink.capture 1.2.0"]);
        assert_eq!(manifest.plan.as_ref().unwrap().fragments.iter().find(|f| f.id.as_str() == "rec").unwrap().instance.version.to_string(), "1.2.0");
    }
}

fn stopping_at(mut spec: serde_json::Value, offset_ticks: i64) -> serde_json::Value {
    spec["schedule"] = json!([{ "at": { "clock": "radio", "offset_ticks": offset_ticks }, "action": { "kind": "stop" } }]);
    spec
}

fn run(server: &mut Server, spec: serde_json::Value, profile: Option<serde_json::Value>, duration_ns: Option<u64>) -> Handled {
    handle(server, Request::Run { spec, profile, inputs: Vec::new(), duration_ns }, Vec::new())
}

fn spec_ran(handled: Handled) -> (Manifest, Option<String>) {
    let Response::SpecRan { manifest, path } = ok(handled) else { panic!("a spec_ran reply") };
    (*manifest, path)
}

fn recorded(manifest: &Manifest) -> &ezsdr_kernel::manifest::ArtifactRef {
    manifest.artifacts.values().flatten().find(|artifact| artifact.id.as_str() == "rec").expect("the recorder's artifact")
}

fn frame(request: serde_json::Value) -> String {
    format!("{}\n", json!({ "request": request }))
}

fn run_frame(spec: &serde_json::Value, profile: Option<&serde_json::Value>, duration_ns: Option<u64>) -> String {
    frame(json!({ "op": "run", "spec": spec, "profile": profile, "duration_ns": duration_ns }))
}

fn stopped_by_the_client() -> Termination {
    Termination::Stopped { cause: StopCause::Client {} }
}

fn client_disconnect() -> Termination {
    Termination::Stopped { cause: StopCause::ClientDisconnect {} }
}

/// That no directory or Run was made: nothing of the server's is under `runs`.
fn assert_nothing_made(server: &Server, runs: &Path) {
    assert!(server.dir().is_none(), "a Session directory was made");
    assert!(!runs.exists() || std::fs::read_dir(runs).unwrap().next().is_none(), "the runs directory is not empty");
}

#[test]
fn ea_14_a_top_level_spec_run_on_the_default_profile() {
    let temp = TempDir::new("spec-run");
    let mut server = greeted(&temp.0);
    let handled = run(&mut server, receive_spec(1_000), None, Some(10_000_000));
    assert!(!handled.exit);
    let (manifest, path) = spec_ran(handled);
    assert_eq!((manifest.run.kind, manifest.run.parent.is_none()), (RunKind::Spec, true));
    assert_eq!(manifest.termination.reason, stopped_by_the_client());
    for binding in manifest.binding.body["bindings"].as_object().unwrap().values() {
        assert!(binding.get("feed").is_none(), "a Spec Run's default profile has no feed: {binding}");
    }
    let path = path.expect("the Manifest was written");
    assert_eq!(Path::new(&path), server.dir().unwrap().join("manifest.json"));
    let written: Manifest = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(&written).unwrap(), serde_json::to_value(&manifest).unwrap());
    // After the reply only `read` is served, and it serves the capture.
    assert_eq!(read(&mut server, &recorded(&manifest).uri).len(), 4_000);
}

#[test]
fn ea_14_the_binary_serves_a_spec_run_and_exits_0_at_the_end_of_its_input() {
    let temp = TempDir::new("binary-run");
    let mut child =
        std::process::Command::new(env!("CARGO_BIN_EXE_ezsdr-server")).arg("--runs-dir").arg(&temp.0).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |request: &str| {
        stdin.write_all(request.as_bytes()).unwrap();
        stdin.flush().unwrap();
        reply_from(&mut stdout).expect("a reply")
    };
    assert!(matches!(ask(HELLO).0.reply, Reply::Result(Response::Hello { protocol: 2, .. })));
    let Reply::Result(Response::SpecRan { manifest, path: Some(_) }) = ask(&run_frame(&receive_spec(1_000), None, Some(10_000_000))).0.reply else { panic!("spec_ran") };
    let (frame, body) = ask(&self::frame(json!({ "op": "read", "uri": recorded(&manifest).uri })));
    assert!(matches!(frame.reply, Reply::Result(Response::Read { size: 4_000 })) && body.len() == 4_000);
    // No `finish` is sent: the end of the input ends the process, and it exits 0.
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn ea_14_the_device_is_released_before_a_spec_run_s_reply() {
    let temp = TempDir::new("run-released");
    let (cfg, opens) = tracked(&temp.0);
    let mut observing = Observing::new(&opens);
    let input = format!("{HELLO}{}", run_frame(&fake_receive(1_000), Some(&fake_profile(&temp.0)), Some(100_000_000)));
    assert_eq!(serve(Cursor::new(input.into_bytes()), &mut observing, cfg).unwrap(), Exit::EndOfInput);
    let frames = observing.frames();
    let Reply::Result(Response::SpecRan { manifest, .. }) = &frames[1].0.reply else { panic!("a spec_ran reply, not a refusal: {:?}", frames[1].0.reply) };
    assert_eq!(manifest.termination.reason, stopped_by_the_client());
    assert_eq!((frames.len(), opens.count()), (2, 1));
    assert_eq!(observing.released, [true, true], "the device was still held when the reply began");
}

#[test]
fn ea_14_one_spec_on_the_fake_device_is_hardware_in_loop_with_the_mock_s_spec_hash() {
    let temp = TempDir::new("run-uhd");
    let mut spec = fake_receive(0);
    spec["outputs"][0]["params"] = json!({});
    spec["schedule"] = json!([{
        "at": { "clock": "radio", "offset_ticks": 50_000 },
        "action": { "kind": "update_parameter", "target": { "kind": "output", "output": "rec" }, "key": "sink.capture_samples", "value": 10_000 }
    }]);
    let mut mock = greeted(&temp.0.join("mock"));
    let (mock, _) = spec_ran(run(&mut mock, spec.clone(), None, Some(100_000_000)));
    let (cfg, opens) = tracked(&temp.0);
    let mut server = Server::new(cfg);
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let (uhd, _) = spec_ran(run(&mut server, spec, Some(fake_profile(&temp.0)), Some(100_000_000)));
    assert_eq!(opens.count(), 1);
    assert_eq!((&mock.spec.hash, &mock.spec.body), (&uhd.spec.hash, &uhd.spec.body), "the same Spec document; only the profile changed");
    assert_eq!(uhd.run.execution_class, Some(ezsdr_kernel::module_api::ExecutionClass::HardwareInLoop));
    assert_eq!(uhd.termination.reason, stopped_by_the_client());
    assert!(uhd.modules.iter().any(|module| module.module.id.as_str() == "ezsdr.radio.uhd"), "{:?}", uhd.modules);
    let captures = &uhd.artifacts[&Ident::parse("rec").unwrap()];
    assert_eq!(captures.len(), 1, "exactly the scheduled capture, not one at T0");
    let map = &captures[0].continuity[0];
    assert_eq!((map.first.ticks_in(map.first.domain()).unwrap(), map.end.ticks_in(map.end.domain()).unwrap()), (50_000, 60_000));
    assert!(mock.modules.iter().any(|module| module.module.id.as_str() == "ezsdr.radio.mock"), "{:?}", mock.modules);
}

#[test]
fn ea_14_a_scheduled_stop_ends_a_device_paced_spec_run_as_completed() {
    let temp = TempDir::new("run-stop");
    let (cfg, _) = tracked(&temp.0);
    let mut server = Server::new(cfg);
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let (manifest, _) = spec_ran(run(&mut server, stopping_at(fake_receive(1_000), 5_000), Some(fake_profile(&temp.0)), None));
    assert_eq!(manifest.termination.reason, Termination::Completed {});
    assert_eq!(recorded(&manifest).size_bytes, 8_000, "the Run ran to its Stop");
}

#[test]
fn ea_04_a_run_replaces_connect_and_ends_every_other_request_but_read() {
    let temp = TempDir::new("run-order");
    // (a) A Session first: `run` is an order error and the Session goes on.
    let (mut server, _) = connected(&temp.0.join("a"));
    let refused = run(&mut server, receive_spec(10), None, Some(1_000_000));
    assert!(!refused.exit);
    assert_eq!(err(refused).kind, ErrorKind::Protocol);
    finish(&mut server);
    // (b) A Run first: everything but `read` is an order error that does not end the server.
    let mut server = greeted(&temp.0.join("b"));
    let (manifest, _) = spec_ran(run(&mut server, receive_spec(1_000), None, Some(10_000_000)));
    let requests = [
        Request::Connect { profile: None, lease: None, initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None },
        Request::Run { spec: receive_spec(10), profile: None, inputs: Vec::new(), duration_ns: Some(1_000_000) },
        Request::Submit { action: SessionAction::Stop { target: None } },
        Request::Advance { to: None, by: None },
        Request::WaitFor { kinds: Vec::new(), from: 0, within: None, until: None },
        Request::Events { from: 0 },
        Request::Status {},
        Request::RunChild { spec: receive_spec(10), profile: None, inputs: Vec::new(), duration_ns: Some(1_000_000) },
        Request::Finish {},
        Request::Hello { protocol: 2 },
    ];
    for request in requests {
        let name = format!("{request:?}");
        let handled = handle(&mut server, request, Vec::new());
        assert!(!handled.exit, "{name}");
        assert_eq!(err(handled).kind, ErrorKind::Protocol, "{name}");
    }
    assert_eq!(read(&mut server, &recorded(&manifest).uri).len(), 4_000);
    // (c) A Session, then a `run` whose sizes disagree with its body: the order is checked first, so the mismatch is the non-terminal order error and the Session is untouched.
    let (mut server, _) = connected(&temp.0.join("c"));
    let Response::Status { run: session, .. } = ok(handle(&mut server, Request::Status {}, Vec::new())) else { panic!() };
    let bad = handle(&mut server, Request::Run { spec: receive_spec(10), profile: None, inputs: vec![5], duration_ns: Some(1_000_000) }, Vec::new());
    assert!(!bad.exit);
    assert_eq!(err(bad).kind, ErrorKind::Protocol);
    let Response::Status { run: after, .. } = ok(handle(&mut server, Request::Status {}, Vec::new())) else { panic!() };
    assert_eq!(after, session);
    finish(&mut server);
    // (d) The same mismatch on an idle connection is an attempt that failed: the server ends.
    let bad = frame(json!({ "op": "run", "spec": receive_spec(10), "inputs": [5], "duration_ns": 1_000_000 }));
    let (frames, exit) = serve_bytes(&temp.0.join("d"), format!("{HELLO}{bad}{}", frame(json!({ "op": "status" }))).into_bytes());
    assert_eq!((exit, frames.len()), (Exit::Replied, 2));
    assert_eq!(error_of(&frames[1].0).kind, ErrorKind::Protocol);
}

#[test]
fn ea_05_a_run_frame_that_does_not_decode_costs_only_itself() {
    let temp = TempDir::new("run-undecodable");
    let (cfg, opens) = tracked(&temp.0);
    let mut output = Vec::new();
    let input = format!("{HELLO}{}{}", frame(json!({ "op": "run", "inputs": "x" })), run_frame(&receive_spec(1_000), None, Some(10_000_000)));
    assert_eq!(serve(Cursor::new(input.into_bytes()), &mut output, cfg).unwrap(), Exit::EndOfInput);
    let frames: Vec<_> = {
        let mut reader = BufReader::new(Cursor::new(output));
        std::iter::from_fn(|| reply_from(&mut reader)).collect()
    };
    assert_eq!(error_of(&frames[1].0).kind, ErrorKind::Protocol);
    assert!(error_of(&frames[1].0).message.starts_with("EA-2: not a request frame"));
    assert!(matches!(frames[2].0.reply, Reply::Result(Response::SpecRan { .. })), "the next run is served");
    // A `run` before `hello` ends the handshake and starts nothing.
    let (frames, exit) = serve_bytes(&temp.0, run_frame(&receive_spec(1_000), None, Some(10_000_000)).into_bytes());
    assert_eq!((exit, frames.len()), (Exit::Replied, 1));
    assert_eq!(opens.count(), 0);
}

#[test]
fn ea_13_an_idle_read_is_not_found_and_the_run_still_starts() {
    let temp = TempDir::new("idle-read");
    let mut server = greeted(&temp.0);
    let handled = handle(&mut server, Request::Read { uri: "file:///anything".to_owned() }, Vec::new());
    assert!(!handled.exit);
    assert_eq!(err(handled).kind, ErrorKind::NotFound);
    spec_ran(run(&mut server, receive_spec(1_000), None, Some(10_000_000)));
}

/// Profiles that only their documents refuse (UR-5, EA-7, HD-8): an empty `block_len`, and a Module nothing provides or a Sink with a bad selector, bound after the radio (their names sort after `radio`), which `assemble` used to reach only once the radio's device was open. A `run` takes the first two before its directory is made; a Sink's refusal comes from `assemble`, after it.
fn document_only_refusals(profile: &serde_json::Value) -> Vec<(&'static str, serde_json::Value)> {
    let mut empty_block = profile.clone();
    empty_block["bindings"]["radio"]["selector"]["block_len"] = json!(0);
    let mut stranger = profile.clone();
    stranger["bindings"]["zzz"] = json!({ "module": { "id": "ezsdr.nothing", "version": { "major": 1, "minor": 0, "patch": 0 } }, "selector": {} });
    // A Sink that is also bound after the radio: its refusal needs no device either, so it must not wait for the radio's open (`assemble` builds the UHD binding last).
    let mut sink = profile.clone();
    sink["bindings"]["rec"]["selector"] = json!({ "dir": 5 });
    vec![("a block_len of 0", empty_block), ("a Module nothing provides", stranger), ("a Sink with a bad selector", sink)]
}

#[test]
fn ea_14_a_run_that_cannot_exist_is_refused_before_the_device_opens_and_ends_the_server() {
    let temp = TempDir::new("run-refusals");
    let unparsable = temp.0.join("default.json");
    std::fs::write(&unparsable, "not json").unwrap();
    let mut typo = fake_profile(&temp.0);
    typo["bindings"]["radio"]["selector"]["recrod_rows_per_kind"] = json!(5);
    let mut refused = document_only_refusals(&fake_profile(&temp.0)).into_iter().map(|(_, profile)| profile);
    let (empty_block, stranger) = (refused.next().unwrap(), refused.next().unwrap());
    // (spec, profile, duration, inputs, body, a configured default profile, the kind)
    type Case = (&'static str, serde_json::Value, Option<serde_json::Value>, Option<u64>, Vec<u64>, Option<PathBuf>, ErrorKind);
    let cases: Vec<Case> = vec![
        ("a Spec that is not one", json!({}), Some(fake_profile(&temp.0)), Some(1_000_000), Vec::new(), None, ErrorKind::Refused),
        ("a Spec of another version", json!({ "version": 99 }), Some(fake_profile(&temp.0)), Some(1_000_000), Vec::new(), None, ErrorKind::Refused),
        ("a profile that is not one", fake_receive(10), Some(json!({ "version": 1 })), Some(1_000_000), Vec::new(), None, ErrorKind::Refused),
        ("a selector key no Module reads", fake_receive(10), Some(typo), Some(1_000_000), Vec::new(), None, ErrorKind::Refused),
        ("a profile that carries a feed", fake_receive(10), Some(uhd_profile(&temp.0)), Some(1_000_000), Vec::new(), None, ErrorKind::Refused),
        ("a block_len of 0", fake_receive(10), Some(empty_block), Some(1_000_000), Vec::new(), None, ErrorKind::Refused),
        ("a Module nothing provides, bound after the radio", fake_receive(10), Some(stranger), Some(1_000_000), Vec::new(), None, ErrorKind::Refused),
        ("a configured default that does not parse", fake_receive(10), None, Some(1_000_000), Vec::new(), Some(unparsable), ErrorKind::Refused),
        ("no duration and no Stop", fake_receive(10), Some(fake_profile(&temp.0)), None, Vec::new(), None, ErrorKind::Refused),
        (
            "a Stop that names a target is no end",
            {
                let mut spec = fake_receive(10);
                spec["schedule"] = json!([{ "at": { "clock": "radio", "offset_ticks": 5_000 }, "action": { "kind": "stop", "target": { "kind": "resource", "resource": "radio", "path": "tx/s0" } } }]);
                spec
            },
            Some(fake_profile(&temp.0)),
            None,
            Vec::new(),
            None,
            ErrorKind::Refused,
        ),
        ("sizes that overflow", fake_receive(10), Some(fake_profile(&temp.0)), Some(1_000_000), vec![u64::MAX, 1], None, ErrorKind::Protocol),
        ("sizes that do not add up", fake_receive(10), Some(fake_profile(&temp.0)), Some(1_000_000), vec![3], None, ErrorKind::Protocol),
    ];
    for (n, (what, spec, profile, duration_ns, sizes, default, kind)) in cases.into_iter().enumerate() {
        let runs = temp.0.join(format!("runs-{n}"));
        let (cfg, opens) = refusing(&runs);
        let mut server = Server::new(Config { default_profile: default, ..cfg });
        ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
        let handled = handle(&mut server, Request::Run { spec, profile, inputs: sizes, duration_ns }, Vec::new());
        assert!(handled.exit, "{what}");
        let error = err(handled);
        assert_eq!(error.kind, kind, "{what}");
        assert!(!what.contains("feed") || error.message.contains("SB-22g"), "{what}: {}", error.message);
        assert_eq!(opens.count(), 0, "{what}: the device was opened");
        assert_nothing_made(&server, &runs);
    }
    // Through the transport the refusal ends the server: the next request is not read.
    let (cfg, _) = refusing(&temp.0.join("runs-t"));
    let mut output = Vec::new();
    let bad = run_frame(&json!({}), None, Some(1_000_000));
    assert_eq!(serve(Cursor::new(format!("{HELLO}{bad}{}", frame(json!({ "op": "status" }))).into_bytes()), &mut output, cfg).unwrap(), Exit::Replied);
    assert_eq!(output.iter().filter(|byte| **byte == b'\n').count(), 2);
}

#[test]
fn ea_14_a_duration_past_the_root_is_refused_and_ends_the_server() {
    let temp = TempDir::new("run-too-long");
    // The default profile's Authority counts nanoseconds, so 5·10^18 ns is 5·10^18 ticks, over half the tick range.
    let mut server = greeted(&temp.0.join("long"));
    let handled = run(&mut server, receive_spec(1_000), None, Some(5_000_000_000_000_000_000));
    assert!(handled.exit);
    let error = err(handled);
    assert_eq!(error.kind, ErrorKind::Refused);
    assert_eq!(error.message, "EA-14: duration_ns does not fit the Run's clock");
    assert_no_run(&server);
    // The last duration that fits is not refused (the Spec's own Stop ends it at once).
    let mut server = greeted(&temp.0.join("edge"));
    let (manifest, _) = spec_ran(run(&mut server, stopping_at(receive_spec(1_000), 5_000), None, Some(i64::MAX as u64 / 2)));
    assert_eq!(manifest.termination.reason, Termination::Completed {});
}

#[test]
fn ea_14_a_refusal_after_one_open_releases_the_device_before_its_reply() {
    let temp = TempDir::new("run-late-refusal");
    let (cfg, opens) = tracked(&temp.0);
    // A UHD radio under a Simulation Authority: no device clock, so the duration is checked against a nanosecond root, after the one open.
    let mut profile = fake_profile(&temp.0);
    profile["bindings"]["sim"] = json!({ "module": { "id": "ezsdr.sim-engine", "version": { "major": 1, "minor": 0, "patch": 0 } }, "selector": {} });
    profile["authority"] = json!("sim");
    profile["environment"]["ezsdr.time"] = json!({ "class": "simulation", "start_lead_ns": 2_000_000_000u64 });
    let mut observing = Observing::new(&opens);
    let input = format!("{HELLO}{}", run_frame(&fake_receive(1_000), Some(&profile), Some(5_000_000_000_000_000_000)));
    assert_eq!(serve(Cursor::new(input.into_bytes()), &mut observing, cfg).unwrap(), Exit::Replied);
    let frames = observing.frames();
    let error = error_of(&frames[1].0);
    assert_eq!((error.kind, error.message.as_str()), (ErrorKind::Refused, "EA-14: duration_ns does not fit the Run's clock"));
    assert_eq!((opens.count(), observing.released.as_slice()), (1, &[true, true][..]));
}

#[test]
fn ea_14_an_opener_that_fails_refuses_the_run_with_its_text_and_ends_the_server() {
    let temp = TempDir::new("run-claim");
    let (cfg, opens) = refusing(&temp.0);
    let mut server = Server::new(cfg);
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let handled = run(&mut server, fake_receive(1_000), Some(fake_profile(&temp.0)), Some(10_000_000));
    assert!(handled.exit);
    let error = err(handled);
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.contains("Failed to claim device"), "{}", error.message);
    assert_eq!(opens.count(), 1);
    assert_no_run(&server);
}

#[test]
fn ea_09_a_spec_run_on_the_default_profile_feeding_the_cf32_view_fails_at_plan_with_sb_25() {
    // The default profile places `radio.rx0_sc16 -> rec.in` (EA-9): a Spec that feeds `rx0` has no link placement there, and the Run is answered
    // with its Manifest, `Failed` at the plan stage (SB-25), as any Spec the placements do not cover. A Spec feeding `rx0_sc16` runs (the test above).
    let temp = TempDir::new("spec-run-cf32-default");
    let mut server = greeted(&temp.0);
    let mut spec = receive_spec(1_000);
    spec["outputs"][0]["feed"]["port"]["port"] = json!("rx0");
    let (manifest, _) = spec_ran(run(&mut server, spec, None, Some(10_000_000)));
    let Termination::Failed { stage: Stage::Plan, reason } = &manifest.termination.reason else { panic!("{:?}", manifest.termination.reason) };
    assert!(reason.starts_with("SB-25: data link radio.rx0 -> rec.in has no link placement"), "{reason}");
}

#[test]
fn ea_14_a_run_that_fails_after_it_exists_is_answered_with_its_manifest() {
    let temp = TempDir::new("run-failed");
    let (cfg, opens) = tracked(&temp.0);
    let mut spec = fake_receive(1_000);
    spec["resources"]["radio"]["requires"]["radio.rx.s0.sample_rate_hz"]["value"] = json!(1.0e12);
    let mut observing = Observing::new(&opens);
    let input = format!("{HELLO}{}{}", run_frame(&spec, Some(&fake_profile(&temp.0)), Some(10_000_000)), frame(json!({ "op": "read", "uri": "file:///nothing" })));
    assert_eq!(serve(Cursor::new(input.into_bytes()), &mut observing, cfg).unwrap(), Exit::EndOfInput);
    let frames = observing.frames();
    let Reply::Result(Response::SpecRan { manifest, path: Some(path) }) = &frames[1].0.reply else { panic!("{:?}", frames[1].0.reply) };
    assert!(matches!(manifest.termination.reason, Termination::Failed { .. }), "{:?}", manifest.termination.reason);
    assert!(Path::new(path).exists());
    assert!(observing.released[1], "the device was held at the reply");
    assert_eq!(error_of(&frames[2].0).kind, ErrorKind::NotFound, "read is served after a failed Run too");
}

/// The gate of the departure tests: the drive adds its signal immediately before it waits for the Run's end, so the signal is there only once the Run is being driven. A bound that expires says nothing about the code (an infra marker), unless a mutant that never adds the signal is what expired it.
fn the_drive_holds_its_signal(watch: &Watch) {
    if support::eventually(|| (watch.len() == 1).then_some(())).is_none() {
        watchdog::infra::infra("the drive did not hold its signal in the watch within the bound");
        panic!("the drive did not hold its signal");
    }
}

#[test]
fn ea_15_an_input_that_ends_during_a_device_paced_spec_run_ends_it_as_client_disconnect() {
    let temp = TempDir::new("run-uhd-departure");
    let watch = Arc::new(Watch::default());
    let (cfg, _) = tracked(&temp.0);
    let mut server = watched_server(cfg, watch.clone());
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let profile = fake_profile(&temp.0);
    let driving = std::thread::spawn(move || run(&mut server, fake_receive(1_000), Some(profile), Some(3_600_000_000_000)));
    // The drive adds its signal immediately before it waits for the Run's end, which cannot come by itself (an hour of device time).
    the_drive_holds_its_signal(&watch);
    watch.fire();
    let (manifest, path) = spec_ran(driving.join().unwrap());
    assert_eq!(manifest.termination.reason, client_disconnect());
    let written: Manifest = serde_json::from_str(&std::fs::read_to_string(path.expect("written")).unwrap()).unwrap();
    assert_eq!(written.termination.reason, client_disconnect());
    assert_eq!(watch.len(), 0);
}

#[test]
fn ea_15_an_input_that_ends_during_a_simulated_spec_run_ends_it_as_client_disconnect() {
    let temp = TempDir::new("run-sim-departure");
    let watch = Arc::new(Watch::default());
    let mut server = watched_server(config(&temp.0), watch.clone());
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    // A million seconds of virtual time: the Run is still driving when the input ends.
    let driving = std::thread::spawn(move || run(&mut server, receive_spec(1_000), None, Some(1_000_000_000_000_000)));
    the_drive_holds_its_signal(&watch);
    watch.fire();
    let (manifest, _) = spec_ran(driving.join().unwrap());
    assert_eq!(manifest.termination.reason, client_disconnect());
    assert_eq!(watch.len(), 0);
}

#[test]
fn ea_10_a_refused_connect_ends_the_server() {
    let temp = TempDir::new("refused-connect-ends");
    let lease = ezsdr_kernel::run::Lease::detached(5_000, false, "t", &ezsdr_kernel::run::SystemHostClock::new()).unwrap();
    let mut unknown = ezsdr_server::default_profile(&temp.0.to_string_lossy());
    unknown["bindings"]["radio"]["module"]["id"] = json!("ezsdr.radio.nonexistent");
    let a_file = temp.0.join("a-file");
    std::fs::write(&a_file, "").unwrap();
    type Connect = (&'static str, Option<serde_json::Value>, Option<ezsdr_kernel::run::Lease>, Initial, PathBuf);
    let cases: Vec<Connect> = vec![
        ("an initial the profile cannot meet", None, None, radio_init(vec![numbered(0, &[2])], Vec::new()), temp.0.join("r1")),
        ("a name no channel has", None, None, radio_init(vec![StreamInit { channels: vec![ChannelRef::Name("loop-rx".to_owned())], ..numbered(0, &[]) }], Vec::new()), temp.0.join("r2")),
        ("a Detached lease", None, Some(lease), None, temp.0.join("r3")),
        ("an unknown Module", Some(unknown), None, None, temp.0.join("r4")),
        ("a profile that does not parse", Some(json!({ "version": 1 })), None, None, temp.0.join("r5")),
        ("a Session directory that cannot be made", None, None, None, a_file.join("below")),
    ];
    for (what, profile, lease, initial, runs) in cases {
        let mut server = Server::new(config(&runs));
        ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
        let handled = handle(&mut server, Request::Connect { profile, lease, initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
        assert!(handled.exit, "{what}");
        assert!(matches!(handled.reply, Reply::Error(_)), "{what}");
    }
    // A second `connect` is the order error: it does not end the Session it would have replaced.
    let (mut server, _) = connected(&temp.0.join("twice"));
    let handled = handle(&mut server, Request::Connect { profile: None, lease: None, initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
    assert!(!handled.exit);
    assert_eq!(err(handled).message, "EA-4: a Session is already connected");
    finish(&mut server);
    // Through the transport the refusal ends the server: the next request is not read.
    let bad = frame(json!({ "op": "connect", "initial": { "radio": { "rx": [{ "number": 0, "channels": [2] }] } } }));
    let (frames, exit) = serve_bytes(&temp.0.join("t"), format!("{HELLO}{bad}{}", frame(json!({ "op": "connect" }))).into_bytes());
    assert_eq!((exit, frames.len()), (Exit::Replied, 2));
}

#[test]
fn ea_10_connect_refuses_what_the_layout_answers_before_the_device_opens() {
    let temp = TempDir::new("layout-before-open");
    let (rx, tx) = (|streams: Vec<StreamInit>| radio_init(streams, Vec::new()), |streams: Vec<StreamInit>| radio_init(Vec::new(), streams));
    let cases: Vec<(&str, Initial, &str)> = vec![
        ("a channel past the last", rx(vec![numbered(0, &[2])]), "RM-4: no such channel c2"),
        ("a transmit channel past the last", tx(vec![numbered(0, &[0, 1, 2])]), "RM-4: no such channel c2"),
        ("a stream past the last", rx(vec![numbered(2, &[0])]), "RM-4: no such stream s2"),
        ("a name takes a number past the last", rx(vec![named("a", &[0]), named("b", &[1]), named("c", &[])]), "RM-4: no such stream s2"),
        ("a channel in two streams", rx(vec![numbered(0, &[0]), numbered(1, &[0])]), "channel c0 is given twice"),
        ("a name used twice", rx(vec![named("a", &[0]), named("a", &[1])]), "stream name a is used twice"),
        ("a stream number twice", rx(vec![numbered(0, &[0]), numbered(0, &[1])]), "rx stream s0 is given twice"),
        ("a number and a name", rx(vec![StreamInit { name: Some("x".to_owned()), ..numbered(0, &[0]) }]), "exactly one of number and name"),
        ("a channel name this profile does not give", rx(vec![StreamInit { channels: vec![ChannelRef::Name("loop-rx".to_owned())], ..numbered(0, &[]) }]), "no channel is named \"loop-rx\""),
        ("a rate that is not finite", rx(vec![StreamInit { sample_rate: Some(f64::NAN), ..numbered(0, &[0]) }]), "sample_rate is not a finite number"),
        ("a resource that is no radio", Some(BTreeMap::from([("rec".to_owned(), ResourceInit::default())])), "no radio of this profile"),
    ];
    for (n, (what, initial, message)) in cases.into_iter().enumerate() {
        let (cfg, opens) = tracked(&temp.0.join(format!("c{n}")));
        let mut server = Server::new(cfg);
        ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
        let handled =
            handle(&mut server, Request::Connect { profile: Some(uhd_profile(&temp.0)), lease: None, initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
        assert!(handled.exit, "{what}");
        let error = err(handled);
        assert!(error.message.contains(message), "{what}: {}", error.message);
        assert_eq!(opens.count(), 0, "{what}: the device was opened");
    }
    // A selector no Module reads is a typo the open would only confirm seconds later.
    let (cfg, opens) = tracked(&temp.0.join("typo"));
    let mut server = Server::new(cfg);
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let mut typo = uhd_profile(&temp.0);
    typo["bindings"]["radio"]["selector"]["recrod_rows_per_kind"] = json!(5);
    let handled = handle(&mut server, Request::Connect { profile: Some(typo), lease: None, initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
    assert!(handled.exit);
    assert!(err(handled).message.contains("UR-5: unsupported selector key `recrod_rows_per_kind`"));
    assert_eq!(opens.count(), 0);
    // So is everything else the documents answer: a `block_len` out of its bounds, a Module bound after the radio that nothing provides.
    for (what, profile) in document_only_refusals(&uhd_profile(&temp.0)) {
        let (cfg, opens) = tracked(&temp.0.join(format!("doc-{what}")));
        let mut server = Server::new(cfg);
        ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
        let handled = handle(&mut server, Request::Connect { profile: Some(profile), lease: None, initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
        assert!(handled.exit, "{what}");
        assert_eq!(err(handled).kind, ErrorKind::Refused, "{what}");
        assert_eq!(opens.count(), 0, "{what}: the device was opened");
    }
    // What only the device answers is refused after exactly one open, and the device is released before the reply.
    let (cfg, opens) = tracked_with(&temp.0.join("unlocked"), || vec![ezsdr_radio_uhd::FakeFault::ReferenceDoesNotLock]);
    let mut profile = uhd_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["reopen_on_unlock"] = json!(false);
    let mut observing = Observing::new(&opens);
    let input = format!("{HELLO}{}", frame(json!({ "op": "connect", "profile": profile })));
    assert_eq!(serve(Cursor::new(input.into_bytes()), &mut observing, cfg).unwrap(), Exit::Replied);
    assert!(error_of(&observing.frames()[1].0).message.starts_with(UNLOCKED));
    assert_eq!((opens.count(), observing.released.as_slice()), (1, &[true, true][..]));
    let (cfg, opens) = refusing(&temp.0.join("claim"));
    let mut server = Server::new(cfg);
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let handled =
        handle(&mut server, Request::Connect { profile: Some(uhd_profile(&temp.0)), lease: None, initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
    assert!(handled.exit);
    assert_eq!(opens.count(), 1);
}

#[test]
fn ea_13_read_serves_a_spec_run_s_artifacts_and_only_those() {
    let temp = TempDir::new("run-read");
    let mut server = greeted(&temp.0);
    let (manifest, path) = spec_ran(run(&mut server, receive_spec(1_000), None, Some(10_000_000)));
    let uri = recorded(&manifest).uri.clone();
    assert_eq!(read(&mut server, &uri).len(), 4_000);
    let sibling = match uri.strip_suffix(".sigmf-data") {
        Some(stem) => format!("{stem}.sigmf-meta"),
        None => format!("{uri}.sigmf-meta"),
    };
    for other in [format!("file://{}", path.unwrap()), "file:///etc/hosts".to_owned(), sibling, "mem:rec/capture_0".to_owned()] {
        let handled = handle(&mut server, Request::Read { uri: other.clone() }, Vec::new());
        assert_eq!(err(handled).kind, ErrorKind::NotFound, "{other}");
    }
}

#[test]
fn ea_14_a_run_takes_the_inputs_of_its_body() {
    let temp = TempDir::new("run-inputs");
    let input = |id: &str, bytes: &[u8]| {
        let hash = ezsdr_kernel::hash::ContentHash::of_bytes(bytes);
        json!({ "id": id, "kind": "ezsdr.input", "uri": format!("mem:{hash}"), "hash": hash, "size_bytes": bytes.len() })
    };
    let (first, second) = (vec![1u8; 800], vec![2u8; 1_600]);
    let mut spec = receive_spec(1_000);
    spec["inputs"] = json!([input("a", &first), input("b", &second)]);
    let mut server = greeted(&temp.0);
    let body = [first.clone(), second.clone()].concat();
    let handled = handle(&mut server, Request::Run { spec, profile: None, inputs: vec![800, 1_600], duration_ns: Some(10_000_000) }, body);
    let (manifest, _) = spec_ran(handled);
    let listed: Vec<_> = manifest.inputs.iter().map(|input| (input.id.as_str().to_owned(), input.size_bytes, input.hash.clone())).collect();
    let (first_hash, second_hash) = (ezsdr_kernel::hash::ContentHash::of_bytes(&first), ezsdr_kernel::hash::ContentHash::of_bytes(&second));
    assert_eq!(listed, [("a".to_owned(), 800, first_hash), ("b".to_owned(), 1_600, second_hash)]);
}

#[test]
fn ea_06_run_is_in_the_schema() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/server");
    let request: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("request_frame.v1.json")).unwrap()).unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("reply_frame.v1.json")).unwrap()).unwrap();
    let run = request["$defs"]["Request"]["oneOf"].as_array().unwrap().iter().find(|variant| variant["properties"]["op"]["const"] == "run").expect("a run request");
    for field in ["spec", "profile", "inputs", "duration_ns"] {
        assert!(run["properties"].get(field).is_some(), "run has {field}: {run}");
    }
    let ran = reply["$defs"]["Response"]["oneOf"].as_array().unwrap().iter().find(|variant| variant["properties"]["op"]["const"] == "spec_ran").expect("a spec_ran reply");
    assert!(ran["properties"].get("manifest").is_some() && ran["properties"].get("path").is_some(), "{ran}");
    let child = reply["$defs"]["Response"]["oneOf"].as_array().unwrap().iter().find(|variant| variant["properties"]["op"]["const"] == "ran").expect("the child's reply");
    assert!(child["required"].as_array().unwrap().iter().any(|name| name == "entry"), "`entry` stays required on `ran`: {child}");
}

#[test]
fn ea_15_an_unwritable_manifest_of_a_spec_run_is_still_returned() {
    let temp = TempDir::new("run-unwritable");
    let captures = temp.0.join("captures");
    std::fs::create_dir_all(&captures).unwrap();
    let runs = temp.0.join("runs");
    let in_the_way = runs.clone();
    let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| {
        // Called after the Session directory exists and before the Run: the Manifest's path becomes a directory.
        for entry in std::fs::read_dir(&in_the_way).unwrap() {
            let _ = std::fs::create_dir(entry.unwrap().path().join("manifest.json"));
        }
        Ok(Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, ..FakeConfig::default() })) as Arc<dyn Device>)
    });
    let mut server = Server::new(Config { open_device: Some(open), ..config(&runs) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let handled = run(&mut server, fake_receive(1_000), Some(fake_profile(&captures)), Some(10_000_000));
    assert!(!handled.exit);
    let (manifest, path) = spec_ran(handled);
    assert_eq!(path, None);
    assert_eq!(read(&mut server, &recorded(&manifest).uri).len(), 8_000, "a capture is still readable after a pathless reply");
}

#[test]
fn ea_09_a_run_without_a_profile_uses_the_configured_default_with_its_feeds_removed() {
    let temp = TempDir::new("run-configured");
    let (configured, explicit) = (temp.0.join("configured"), temp.0.join("explicit"));
    let mut document = ezsdr_server::default_profile(&configured.to_string_lossy());
    document["environment"]["sim.seed"] = json!(7);
    let file = temp.0.join("default.json");
    std::fs::write(&file, document.to_string()).unwrap();
    let cfg = Config { default_profile: Some(file), ..config(&temp.0.join("runs")) };
    let mut server = Server::new(cfg.clone());
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let (manifest, _) = spec_ran(run(&mut server, receive_spec(1_000), None, Some(10_000_000)));
    let body = &manifest.binding.body;
    assert!(body["bindings"]["rec"].get("feed").is_none());
    assert_eq!((body["bindings"]["rec"]["selector"]["dir"].as_str(), body["environment"]["sim.seed"].as_i64()), (Some(configured.to_str().unwrap()), Some(7)));
    assert!(Path::new(recorded(&manifest).uri.strip_prefix("file://").unwrap()).starts_with(&configured), "{}", recorded(&manifest).uri);
    // An explicit profile wins over the configured default.
    let mut own = ezsdr_server::without_feeds(&ezsdr_server::default_profile(&explicit.to_string_lossy()));
    own["environment"]["sim.seed"] = json!(9);
    let mut server = Server::new(cfg);
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let (manifest, _) = spec_ran(run(&mut server, receive_spec(1_000), Some(own), Some(10_000_000)));
    assert_eq!((manifest.binding.body["bindings"]["rec"]["selector"]["dir"].as_str(), manifest.binding.body["environment"]["sim.seed"].as_i64()), (Some(explicit.to_str().unwrap()), Some(9)));
}

#[test]
fn ea_14_the_duration_is_the_horizon_not_a_tick_count() {
    let temp = TempDir::new("run-horizon");
    let (cfg, _) = tracked(&temp.0);
    let mut server = Server::new(cfg);
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    // 100 ms of device time ends the Run before its Stop at 300 ms (300 000 ticks of 1 MS/s); read as 100 000 000 ticks of the 200 MHz root it would be 500 ms and the Stop would win.
    let (manifest, _) = spec_ran(run(&mut server, stopping_at(fake_receive(1_000), 300_000), Some(fake_profile(&temp.0)), Some(100_000_000)));
    assert_eq!(manifest.termination.reason, stopped_by_the_client());
}

#[test]
fn ea_15_an_input_that_ends_while_the_device_opens_starts_nothing() {
    // The open cannot be cancelled, but what follows it can: the opener blocks, the input ends, the open then succeeds. Nothing is opened on the device, no Manifest is written, the
    // device is released and the server exits, for a `run` and for a `connect`.
    let temp = TempDir::new("input-ended-in-open");
    let requests = [
        ("run", Request::Run { spec: fake_receive(10), profile: Some(fake_profile(&temp.0)), inputs: Vec::new(), duration_ns: Some(1_000_000) }),
        ("connect", Request::Connect { profile: Some(uhd_profile(&temp.0)), lease: None, initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }),
    ];
    for (what, request) in requests {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let go_rx = Mutex::new(go_rx);
        let made: Arc<Mutex<Option<Arc<FakeDevice>>>> = Arc::default();
        let kept = made.clone();
        let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| {
            entered_tx.send(()).unwrap();
            go_rx.lock().unwrap().recv().unwrap();
            let device = Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, ..FakeConfig::default() }));
            *kept.lock().unwrap() = Some(device.clone());
            Ok(device as Arc<dyn Device>)
        });
        let runs = temp.0.join(format!("runs-{what}"));
        let watch = Arc::new(Watch::default());
        let mut server = watched_server(Config { open_device: Some(open), ..config(&runs) }, watch.clone());
        ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
        let served = std::thread::spawn(move || {
            let handled = handle(&mut server, request, Vec::new());
            (handled, server)
        });
        recv_bounded(&entered_rx, "the opener was called");
        watch.fire();
        go_tx.send(()).unwrap();
        let (handled, server) = served.join().unwrap();
        assert!(handled.exit, "{what}");
        let error = err(handled);
        assert!(error.message.starts_with("EA-15: the client's input ended"), "{what}: {}", error.message);
        let device = made.lock().unwrap().take().expect("the device was opened");
        let calls = device.calls();
        assert!(!calls.iter().any(|call| call.starts_with("rx_open") || call.starts_with("rx_start")), "{what}: a stream was started after the input ended: {calls:?}");
        assert_eq!(Arc::strong_count(&device), 1, "{what}: the device is released");
        assert_no_run(&server);
        assert_eq!(watch.len(), 0, "{what}");
    }
}
