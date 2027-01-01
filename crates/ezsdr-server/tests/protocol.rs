//! Spec 16's server tests (design/16-easy-api.md §5).

// The shared per-test wall watchdog (plan 30 §7, R05): a manual clock a mutant freezes would
// hang the test until the harness's timeout; this aborts instead. One implementation, shared
// with `ezsdr-radio-uhd`'s `tests/common` and `ezsdr-acceptance`'s `tests/uhd.rs`.
#[path = "../../ezsdr-radio-uhd/tests/common/watchdog.rs"]
mod watchdog;

#[path = "protocol/connect_spec.rs"]
mod connect_spec;
#[path = "protocol/spec_run.rs"]
mod spec_run;
mod support;

use ezsdr_kernel::spec::Scalar;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ezsdr_kernel::event::{EventKind, EventSource, Target};
use ezsdr_kernel::id::ResourceId;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::run::{Stage, StopCause, Termination};
use ezsdr_kernel::session::{Outcome, SessionAction};
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::time::{ClockDomain, ClockRegistry, Duration, EpochRef, Rational, TimePoint};
use ezsdr_radio_uhd::{Device, FakeConfig, FakeDevice, FakeReplayConfig};
use ezsdr_server::protocol::{ChannelRef, DirectionNames, ErrorKind, ProtocolError, Reply, ReplyFrame, Request, ResourceInit, Response, StreamInit};
use ezsdr_server::test_support::write_reply;
use ezsdr_server::{Body, Config, Exit, Handled, Server, serve};
use serde_json::json;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        // Every test of this file builds its server with `FakeDevice` (the manual clock,
        // plan 30 §4.4) and starts with a `TempDir`: arm the shared watchdog here (R05).
        watchdog::watch();
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!("ezsdr-server-{}-{name}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn config(dir: &Path) -> Config {
    Config::new(dir.to_path_buf())
}

/// The one door every test of this file sends a request through (note 51 §5.4). The diagnostic delay (`EZSDR_RIG_DELAY_MS` ms, at the point
/// `server` or `all` of `EZSDR_RIG_DELAY_AT`; both unset on a gate run) comes after the reply is back, as `run.rs` delays after a call returns.
fn handle(server: &mut Server, request: Request, body: Vec<u8>) -> Handled {
    let handled = server.handle(request, body);
    watchdog::infra::rig_delay("server");
    handled
}

/// The profile of a child Run of a Session on `profile` (EA-14, RS-25a): the Kernel's rule, which `run_child` applies by default.
fn for_child_run(profile: &serde_json::Value) -> serde_json::Value {
    serde_json::to_value(ezsdr_kernel::binding::BindingProfile::from_json(profile).unwrap().for_child_run()).unwrap()
}

fn ok(handled: Handled) -> Response {
    match handled.reply {
        Reply::Result(response) => response,
        Reply::Error(error) => panic!("expected a result, got {error:?}"),
    }
}

fn err(handled: Handled) -> ProtocolError {
    match handled.reply {
        Reply::Error(error) => error,
        Reply::Result(response) => panic!("expected an error, got {response:?}"),
    }
}

fn greeted(dir: &Path) -> Server {
    let mut server = Server::new(config(dir));
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    server
}

/// RM-30: no channel is in a stream unless a Session asks; most runs receive on c0.
fn rx0() -> Initial {
    Some(BTreeMap::from([("radio".to_owned(), ResourceInit { rx: vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0)], ..StreamInit::default() }], tx: Vec::new() })]))
}

/// As [`rx0`], and transmit channel c0 in stream 0 too: a loopback.
fn loopback() -> Initial {
    Some(BTreeMap::from([(
        "radio".to_owned(),
        ResourceInit {
            rx: vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0)], ..StreamInit::default() }],
            tx: vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0)], ..StreamInit::default() }],
        },
    )]))
}

fn connected(dir: &Path) -> (Server, TimePoint) {
    connected_with(dir, rx0())
}

fn connected_with(dir: &Path, initial: Initial) -> (Server, TimePoint) {
    let mut server = greeted(dir);
    let Response::Connected { now, .. } = ok(handle(&mut server, Request::Connect { profile: None, initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new())) else {
        panic!("connect")
    };
    (server, now)
}

fn submit(server: &mut Server, action: SessionAction, body: Vec<u8>) -> ezsdr_kernel::session::LogEntry {
    match ok(handle(server, Request::Submit { action }, body)) {
        Response::Submitted { entry, .. } => entry,
        other => panic!("{other:?}"),
    }
}

fn resource(name: &str, path: &str) -> Target {
    Target::Resource { resource: Ident::parse(name).unwrap(), path: path.to_owned() }
}

fn set(key: &str, value: Value) -> SessionAction {
    SessionAction::SetParameter { target: resource("radio", ""), key: Key::parse(key).unwrap(), value, at: None }
}

fn repeat() -> SessionAction {
    SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_repeat").unwrap(), target: resource("radio", "tx/s0"), at: None, params: BTreeMap::new() }
}

fn capture(n: i64) -> SessionAction {
    SessionAction::Vocabulary {
        ns: Namespace::parse("sink").unwrap(),
        verb: Ident::parse("capture").unwrap(),
        target: Target::Output { output: Ident::parse("rec").unwrap() },
        at: None,
        params: BTreeMap::from([(Key::parse("sink.capture_samples").unwrap(), Value::from(n))]),
    }
}

fn written() -> EventKind {
    EventKind::parse(ezsdr_sink::CAPTURE_WRITTEN).unwrap()
}

/// The UHD Module holds sc16 codes: a waveform meant to come back unchanged sits on their grid (#74).
fn on_the_sc16_grid(x: [f32; 2]) -> [f32; 2] {
    // Written here, not the production helpers (RM-2): `D(Q(x))`, `Q(x) = rne(fl32(x * 32767))` clamped to the i16 range, `D(q) = q * fl32(1/32767)`.
    x.map(|c| (c * 32_767.0).round_ties_even().clamp(-32_768.0, 32_767.0) * f32::from_bits(0x3800_0100))
}

/// One channel of little-endian cf32: sample `k` is `(k + 1, -(k + 1)) / 4096`.
fn ramp(len: usize) -> Vec<u8> {
    (0..len)
        .flat_map(|k| {
            let [v, w] = on_the_sc16_grid([(k + 1) as f32 / 4096.0, -((k + 1) as f32) / 4096.0]);
            v.to_le_bytes().into_iter().chain(w.to_le_bytes())
        })
        .collect()
}

/// Captures `n` samples and returns the artifact's URI and the Run's time after the wait.
fn capture_uri(server: &mut Server, n: i64) -> (String, TimePoint) {
    let Response::Status { events, now, .. } = ok(handle(server, Request::Status {}, Vec::new())) else { panic!() };
    let entry = submit(server, capture(n), Vec::new());
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
    let within = Duration::new(now.domain(), 1_000_000_000);
    let Response::Waited { event: Some(event), now, .. } = ok(handle(server, Request::WaitFor { kinds: vec![written()], from: events, within: Some(within), until: None }, Vec::new())) else {
        panic!("no capture")
    };
    (event.payload["artifact"]["uri"].as_str().unwrap().to_owned(), now)
}

/// `read`'s reply as a client receives it: the frame and the body `write_reply` streams after it.
fn read(server: &mut Server, uri: &str) -> Vec<u8> {
    let handled = handle(server, Request::Read { uri: uri.to_owned() }, Vec::new());
    let mut output = Vec::new();
    write_reply(&mut output, &handled).unwrap();
    let Response::Read {} = ok(handled) else { panic!() };
    let (frame, body) = reply_from(&mut BufReader::new(Cursor::new(output))).unwrap();
    assert_eq!(frame.body_bytes, body.len() as u64);
    body
}

fn finish(server: &mut Server) -> (Manifest, String) {
    let handled = handle(server, Request::Finish {}, Vec::new());
    assert!(handled.exit);
    let Response::Finished { manifest, path } = ok(handled) else { panic!() };
    (*manifest, path.expect("the Manifest was written"))
}

/// Runs `serve` over `input` and returns the reply frames, their bodies and the exit.
fn serve_bytes(dir: &Path, input: Vec<u8>) -> (Vec<(ReplyFrame, Vec<u8>)>, Exit) {
    let mut output = Vec::new();
    let exit = serve(Cursor::new(input), &mut output, config(dir)).unwrap();
    let mut reader = BufReader::new(Cursor::new(output));
    (std::iter::from_fn(|| reply_from(&mut reader)).collect(), exit)
}

/// A script handed over one frame at a time, `@RUN@` in a frame replaced by the Run id of the `connected` reply written
/// by then: a `mem:` URI names its Run, which the script cannot know.
struct Script {
    frames: std::collections::VecDeque<String>,
    output: Arc<Mutex<Vec<u8>>>,
    pending: Cursor<Vec<u8>>,
}

impl Script {
    fn reader(frames: impl IntoIterator<Item = String>, output: &Arc<Mutex<Vec<u8>>>) -> BufReader<Script> {
        BufReader::new(Script { frames: frames.into_iter().collect(), output: output.clone(), pending: Cursor::new(Vec::new()) })
    }
}

impl std::io::Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pending.position() == self.pending.get_ref().len() as u64 {
            let Some(mut frame) = self.frames.pop_front() else { return Ok(0) };
            if frame.contains("@RUN@") {
                let output = String::from_utf8_lossy(&self.output.lock().unwrap()).into_owned();
                let run = output.split_once("\"run\":\"").and_then(|(_, rest)| rest.split_once('"')).expect("a connected reply").0.to_owned();
                frame = frame.replace("@RUN@", &run);
            }
            self.pending = Cursor::new(frame.into_bytes());
        }
        self.pending.read(buf)
    }
}

/// The next reply frame and its body, or `None` at the end of the output; a read error (a
/// timeout included) fails the test.
fn reply_from(reader: &mut impl BufRead) -> Option<(ReplyFrame, Vec<u8>)> {
    let mut line = String::new();
    if reader.read_line(&mut line).expect("a reply") == 0 {
        return None;
    }
    let frame: ReplyFrame = serde_json::from_str(&line).unwrap();
    let mut body = vec![0; frame.body_bytes as usize];
    reader.read_exact(&mut body).unwrap();
    Some((frame, body))
}

fn error_of(frame: &ReplyFrame) -> &ProtocolError {
    match &frame.reply {
        Reply::Error(error) => error,
        Reply::Result(result) => panic!("expected an error, got {result:?}"),
    }
}

const HELLO: &str = "{\"request\":{\"op\":\"hello\",\"protocol\":2}}\n";

#[test]
fn ea_02_framing() {
    let temp = TempDir::new("framing");
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (HELLO.trim_end().as_bytes().to_vec(), "EA-2: the stream ended inside a header"),
        (b"not json\n".to_vec(), "EA-2: the header is not a JSON object"),
        (b"[1]\n".to_vec(), "EA-2: the header is not a JSON object"),
        (b"{\"request\":{\"op\":\"status\"},\"body_bytes\":-1}\n".to_vec(), "EA-2: body_bytes is not a count"),
        ([HELLO.as_bytes(), b"{\"request\":{\"op\":\"status\"},\"body_bytes\":10}\nabc"].concat(), "EA-2: the stream ended inside a body"),
    ];
    for (input, message) in cases {
        let (frames, exit) = serve_bytes(&temp.0, input);
        assert_eq!(exit, Exit::BadFrame, "{message}");
        let error = error_of(&frames.last().unwrap().0);
        assert_eq!(error.kind, ErrorKind::Protocol);
        assert!(error.message.starts_with(message), "{} does not start with {message}", error.message);
    }
    // A header over 16 MiB: whitespace is valid JSON, so only the limit refuses it.
    let mut huge = b"{\"request\":{\"op\":\"hello\",\"protocol\":1}".to_vec();
    huge.resize(16 * 1024 * 1024 + 8, b' ');
    huge.extend_from_slice(b"}\n");
    let (frames, exit) = serve_bytes(&temp.0, huge);
    assert_eq!(exit, Exit::BadFrame);
    assert_eq!(error_of(&frames[0].0).message, "EA-2: the header is longer than 16 MiB");
}

#[test]
fn ea_03_handshake() {
    let temp = TempDir::new("handshake");
    let mut server = Server::new(config(&temp.0));
    let handled = handle(&mut server, Request::Hello { protocol: 2 }, Vec::new());
    assert!(!handled.exit);
    let Response::Hello { protocol, server: name, kernel_api } = ok(handled) else { panic!() };
    assert_eq!((protocol, name.as_str(), kernel_api.as_str()), (2, "ezsdr-server 0.5.0", "4.0.0"));

    let handled = handle(&mut Server::new(config(&temp.0)), Request::Hello { protocol: 1 }, Vec::new());
    assert!(handled.exit);
    let error = err(handled);
    assert_eq!(error.kind, ErrorKind::UnsupportedProtocol);
    assert_eq!(error.supported, Some(vec![2]));

    let handled = handle(&mut Server::new(config(&temp.0)), Request::Status {}, Vec::new());
    assert!(handled.exit);
    assert_eq!(err(handled).kind, ErrorKind::Protocol);

    // A first frame that does not decode ends the handshake as well (Review I, P1-B).
    for first in ["{\"request\":{\"op\":\"nope\"}}\n", "{\"request\":{\"op\":\"hello\",\"protocol\":2,\"x\":1}}\n"] {
        let (frames, exit) = serve_bytes(&temp.0, format!("{first}{HELLO}").into_bytes());
        assert_eq!(exit, Exit::BadFrame, "{first}");
        assert_eq!(frames.len(), 1);
        assert_eq!(error_of(&frames[0].0).kind, ErrorKind::Protocol);
    }
}

#[test]
fn ea_04_a_body_on_hello_is_refused_like_any_other() {
    let temp = TempDir::new("hello-body");
    let input = b"{\"request\":{\"op\":\"hello\",\"protocol\":2},\"body_bytes\":1}\nx".to_vec();
    let (frames, exit) = serve_bytes(&temp.0, input);
    assert_eq!((frames.len(), error_of(&frames[0].0).message.as_str()), (1, "EA-4: this request carries no body"));
    assert_eq!(exit, Exit::Replied);
}

#[test]
fn ea_04_an_optional_reply_member_with_no_value_is_left_out() {
    let temp = TempDir::new("absent-members");
    let (mut server, now) = connected(&temp.0);
    let entry = submit(&mut server, SessionAction::Stop { target: None }, Vec::new());
    let (manifest, _) = finish(&mut server);
    let manifest = Box::new(manifest);
    for (response, absent) in [
        (Response::Waited { index: None, event: None, now, horizon: now, events: 0 }, &["index", "event"][..]),
        (Response::Ran { entry, manifest: None, path: None }, &["manifest", "path"]),
        (Response::SpecRan { manifest: manifest.clone(), path: None }, &["path"]),
        (Response::Finished { manifest, path: None }, &["path"]),
    ] {
        let written = serde_json::to_value(&response).unwrap();
        for member in absent {
            assert!(written.get(member).is_none(), "{member} is written: {}", written["op"]);
        }
    }
}

#[test]
fn ea_06_the_schema_has_no_platform_width() {
    for (name, schema) in &ezsdr_server::protocol::document_schemas() {
        assert!(!schema.to_string().contains(r#""format":"uint""#), "{name}: a platform-width integer");
    }
}

#[test]
fn ea_04_requests() {
    let temp = TempDir::new("requests");
    let mut server = greeted(&temp.0);
    assert_eq!(err(handle(&mut server, Request::Submit { action: set("radio.tx.c0.stream", Value::from(0)) }, Vec::new())).kind, ErrorKind::Protocol);
    assert_eq!(err(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new())).kind, ErrorKind::Protocol);
    ok(handle(&mut server, Request::Connect { profile: None, initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(err(handle(&mut server, Request::Connect { profile: None, initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new())).kind, ErrorKind::Protocol);
    assert_eq!(err(handle(&mut server, Request::Status {}, vec![1])).kind, ErrorKind::Protocol, "a request without a body refuses one");
    assert_eq!(err(handle(&mut server, Request::Advance { to: None, by: None }, Vec::new())).kind, ErrorKind::Protocol);
    finish(&mut server);
}

#[test]
fn ea_05_errors() {
    let temp = TempDir::new("errors");
    let (mut server, now) = connected(&temp.0);
    let unrelated = TimePoint::new(ezsdr_kernel::id::ClockDomainId::local(999), now.ticks_in(now.domain()).unwrap() + 10);
    assert_eq!(err(handle(&mut server, Request::Advance { to: Some(unrelated), by: None }, Vec::new())).kind, ErrorKind::NotOnPrimaryRoot);
    let stop = submit(&mut server, SessionAction::Stop { target: None }, Vec::new());
    assert!(matches!(stop.outcome, Outcome::Admitted { .. }));
    let ended = err(handle(&mut server, Request::Submit { action: set("radio.tx.c0.stream", Value::Scalar(Scalar::Int(0))) }, Vec::new()));
    assert_eq!(ended.kind, ErrorKind::Ended);
    assert_eq!(ended.termination, Some(Termination::Stopped { cause: StopCause::Client {} }));
    let (manifest, _) = finish(&mut server);
    assert_eq!(manifest.action_log.len(), 1, "the Stop is the only logged action");
}

#[test]
fn ea_06_schema_freeze() {
    let update = std::env::var("EZSDR_UPDATE_SCHEMAS").is_ok();
    let problems = ezsdr_kernel::schema::check_committed(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/server"),
        &ezsdr_server::protocol::document_schemas(),
        update,
        ezsdr_kernel::schema::FROZEN,
    );
    assert!(problems.is_empty(), "EA-6: schema freeze failed:\n{}", problems.join("\n"));
}

#[test]
fn ea_07_a_profile_naming_an_unknown_module_is_refused() {
    let temp = TempDir::new("unknown-module");
    let mut profile = ezsdr_server::default_profile(&temp.0.to_string_lossy());
    profile["bindings"]["radio"]["module"]["id"] = json!("ezsdr.radio.nonexistent");
    let mut server = greeted(&temp.0);
    let handled = handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
    assert!(handled.exit, "a refused connect ends the server (#132)");
    let error = err(handled);
    assert_eq!(error.kind, ErrorKind::Refused);
    assert_eq!(error.message, "EA-7: radio: no Module ezsdr.radio.nonexistent in this server");
}

struct Scale;

impl ezsdr_sim::stage::Stage for Scale {
    fn begin(&mut self, _: &ezsdr_sim::stage::Begin) {}

    fn process(&mut self, samples: &mut [ezsdr_sim::stage::Iq]) {
        for sample in samples {
            sample.re *= 0.5;
            sample.im *= 0.5;
        }
    }
}

fn make_scale(_: &serde_json::Value, _: ezsdr_sim::stage::StageContext) -> Result<Box<dyn ezsdr_sim::stage::Stage>, String> {
    Ok(Box::new(Scale))
}

fn stage_impl(id: &str) -> ezsdr_sim::stage::StageImpl {
    ezsdr_sim::stage::StageImpl::new(id, format!("{id} 1"), ezsdr_sim::stage::Make::Stage(make_scale))
}

/// An `ideal` Mock loopback whose recorder reads the cf32 view `rx0`; with `stage`, channel 0's transmit chain is `test.scale`.
fn ideal_loopback_profile(dir: &Path, stage: bool) -> serde_json::Value {
    let mut profile = ezsdr_server::default_profile(&dir.to_string_lossy());
    let radio = &mut profile["bindings"]["radio"];
    radio["selector"] = json!({ "id": "radio", "rx": 1, "tx": 1 });
    radio["profile"] = json!({ "name": "ideal", "version": { "major": 2, "minor": 0, "patch": 0 } });
    profile["bindings"]["rec"]["feed"]["port"]["port"] = json!("rx0");
    profile["placements"]["links"][0]["from"]["port"] = json!("rx0");
    if stage {
        profile["environment"]["sim.radios"] = json!({ "radio": { "tx": { "0": { "stages": [{ "model": "test.scale", "version": "test.scale 1" }] } } } });
    }
    profile
}

/// A repeat on the ideal loopback through `stages`, captured from `rec`: 1 000 cf32 samples.
fn ideal_loopback_capture(dir: &Path, profile: &serde_json::Value, stages: Vec<ezsdr_sim::stage::StageImpl>) -> Vec<(f32, f32)> {
    let mut server = Server::new(Config { stages, ..config(dir) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let connected = handle(&mut server, Request::Connect { profile: Some(profile.clone()), initial: loopback(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
    let Response::Connected { .. } = ok(connected) else { panic!() };
    assert!(matches!(submit(&mut server, repeat(), ramp(1_000)).outcome, Outcome::Admitted { .. }));
    let (now, _, _) = status(&mut server);
    handle(&mut server, Request::Advance { to: None, by: Some(Duration::new(now.domain(), 60_000_000)) }, Vec::new());
    let (uri, _) = capture_uri(&mut server, 1_000);
    let bytes = read(&mut server, &uri);
    finish(&mut server);
    assert_eq!(bytes.len(), 1_000 * 8, "cf32 samples from rx0");
    bytes.chunks_exact(8).map(|b| (f32::from_le_bytes(b[..4].try_into().unwrap()), f32::from_le_bytes(b[4..8].try_into().unwrap()))).collect()
}

#[test]
fn ea_07_the_stage_table_reaches_the_check_and_the_mock() {
    let plain_temp = TempDir::new("stage-table-plain");
    let plain = ideal_loopback_capture(&plain_temp.0, &ideal_loopback_profile(&plain_temp.0, false), Vec::new());
    let scaled_temp = TempDir::new("stage-table-scaled");
    let scaled = ideal_loopback_capture(&scaled_temp.0, &ideal_loopback_profile(&scaled_temp.0, true), vec![stage_impl("test.scale")]);
    assert_eq!(scaled.len(), plain.len());
    assert!(plain.iter().any(|&(re, im)| re != 0.0 || im != 0.0), "the unscaled Session hears the loopback");
    for (index, (got, base)) in scaled.iter().zip(&plain).enumerate() {
        let want = (base.0 * 0.5, base.1 * 0.5);
        assert_eq!(*got, want, "sample {index} is the stage's half of the unscaled Session");
    }

    // The same environment on a server with no `Config.stages`: validate refuses the model.
    let temp = TempDir::new("stage-table-absent");
    let mut server = Server::new(config(&temp.0));
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let handled = handle(
        &mut server,
        Request::Connect { profile: Some(ideal_loopback_profile(&temp.0, true)), initial: loopback(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None },
        Vec::new(),
    );
    assert!(handled.exit, "a refused connect ends the server");
    let error = err(handled);
    assert_eq!(error.kind, ErrorKind::Ended, "{}", error.message);
    let Some(Termination::Failed { stage, reason }) = error.termination else { panic!("{:?}", error.termination) };
    assert_eq!(stage, Stage::Validate, "{reason}");
    assert!(reason.contains("not in this server"), "{reason}");
}

#[test]
fn ea_07_two_stage_implementations_with_one_id_are_refused() {
    let temp = TempDir::new("stage-dups");
    let profile = ezsdr_server::default_profile(&temp.0.to_string_lossy());
    let assemble = |stages: Vec<ezsdr_sim::stage::StageImpl>| ezsdr_server::assemble(&profile, BTreeMap::new(), Vec::new(), None, None, None, stages);
    let duplicate = assemble(vec![stage_impl("test.scale"), stage_impl("test.scale")]).err().expect("a repeated id");
    assert_eq!(duplicate, "EA-7: two stage implementations are registered as test.scale");
    let builtin = assemble(vec![stage_impl("gain_table")]).err().expect("a built-in id repeated");
    assert_eq!(builtin, "EA-7: two stage implementations are registered as gain_table");
    let mut tabbed = stage_impl("test.tab");
    tabbed.version = "a\tb".to_owned();
    let refused = assemble(vec![tabbed]).err().expect("a control character in a version");
    assert_eq!(refused, "EA-7: stage test.tab: an id or version must not contain a control character, and a version must not be \"-\"");
    let mut dash = stage_impl("test.dash");
    dash.version = "-".to_owned();
    assert!(assemble(vec![dash]).is_err(), "the version - is the listing's mark of a built-in");
    assert!(assemble(vec![stage_impl("test.scale"), stage_impl("test.other")]).is_ok(), "two distinct ids are accepted");
}

/// A Spec Run on the default profile's radio recording `n` samples from its receive port.
fn receive_spec(n: i64) -> serde_json::Value {
    json!({
        "version": 1,
        "requirements": { "vocabularies": [{ "id": "radio", "major": 2 }, { "id": "sink", "major": 1 }] },
        "resources": { "radio": { "kind": "radio.device", "requires": {
            "radio.rx.c0.stream": { "kind": "eq", "value": 0 },
            "radio.rx.s0.sample_rate_hz": { "kind": "eq", "value": 1.0e6 }
        } } },
        "outputs": [{
            "id": "rec", "kind": "sink.capture", "params": { "sink.capture_samples": n },
            "feed": { "port": { "component": "radio", "port": "rx0_sc16" }, "policy": "drop_oldest", "capacity": 64 }
        }]
    })
}

fn run_child(server: &mut Server, spec: serde_json::Value, profile: Option<serde_json::Value>, duration_ns: Option<u64>) -> Handled {
    handle(server, Request::RunChild { spec, profile, inputs: Vec::new(), duration_ns }, Vec::new())
}

#[test]
fn ea_08_the_manifests_are_written_to_the_session_directory() {
    let temp = TempDir::new("manifests");
    let (mut server, _) = connected(&temp.0);
    let Response::Ran { entry, manifest: Some(child), path: Some(child_path) } = ok(run_child(&mut server, receive_spec(1_000), None, Some(10_000_000))) else { panic!() };
    let dir = server.dir().unwrap().to_path_buf();
    assert_eq!(dir.file_name().unwrap().to_string_lossy(), format!("session-{}-0", std::process::id()));
    assert_eq!(PathBuf::from(&child_path), dir.join(format!("child-{}.manifest.json", entry.seq)));
    let written: Manifest = serde_json::from_str(&std::fs::read_to_string(&child_path).unwrap()).unwrap();
    assert_eq!(written, *child);
    let (manifest, path) = finish(&mut server);
    assert_eq!(PathBuf::from(&path), dir.join("manifest.json"));
    let written: Manifest = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written, manifest);
    // A second server in the same runs directory takes the next free number.
    let (mut second, _) = connected(&temp.0);
    assert_eq!(second.dir().unwrap().file_name().unwrap().to_string_lossy(), format!("session-{}-1", std::process::id()));
    finish(&mut second);
}

#[test]
fn ea_09_the_default_profile_loops_back() {
    let temp = TempDir::new("loopback");
    let (mut server, _) = connected_with(&temp.0, loopback());
    let waveform = ramp(1_000);
    assert!(matches!(submit(&mut server, repeat(), waveform.clone()).outcome, Outcome::Admitted { .. }));
    // The untimed repeat goes out 2 ms after it is admitted (RS-19), and 60 ms of Run time
    // puts the waveform on the air (RM-25).
    let (now, _, _) = status(&mut server);
    handle(&mut server, Request::Advance { to: None, by: Some(Duration::new(now.domain(), 60_000_000)) }, Vec::new());
    let (uri, _) = capture_uri(&mut server, 3_000);
    let bytes = read(&mut server, &uri);
    // The default recorder is fed from `rx0_sc16` (EA-9): 4 bytes per sample, I then Q as little-endian i16.
    assert_eq!(bytes.len(), 3_000 * 4);
    // The repeat is continuous, so the capture is the waveform at some offset, rotated by
    // the two LOs' phases (the `x3xx` profile draws them, MR-34): one unit phasor per sample.
    // The code `q` is read as `D(q) = q * fl32(1/32767)`, written here and not taken from the production helpers (RM-2).
    let step = f32::from_bits(0x3800_0100);
    let code = |b: &[u8]| (f64::from(i16::from_le_bytes(b[..2].try_into().unwrap()) as f32 * step), f64::from(i16::from_le_bytes(b[2..4].try_into().unwrap()) as f32 * step));
    let complex = |b: &[u8]| (f32::from_le_bytes(b[..4].try_into().unwrap()) as f64, f32::from_le_bytes(b[4..8].try_into().unwrap()) as f64);
    let captured: Vec<_> = bytes.chunks_exact(4).map(code).collect();
    let sent: Vec<_> = waveform.chunks_exact(8).map(complex).collect();
    assert_eq!((captured.len(), sent.len()), (3_000, 1_000));
    let norm = |(re, im): (f64, f64)| (re * re + im * im).sqrt();
    // The waveform is on the sc16 grid and the capture is rotated and then quantized once (RM-2): half a step per component, h = 0.5 / 32767 = 1.53e-5,
    // so a magnitude is off by at most sqrt(2) h = 2.16e-5, and the residual against the fitted phasor by at most that plus the phasor's own error, bounded below.
    let offset = (0..1_000).find(|k| (norm(captured[0]) - norm(sent[*k])).abs() < 2.2e-5).expect("the capture holds the waveform");
    // The phasor by least squares over the whole capture: one sample's ratio carries that sample's quantization error, large against a small sample.
    let shifted: Vec<_> = (0..captured.len()).map(|index| sent[(offset + index) % 1_000]).collect();
    let (mut numerator, mut denominator) = ((0.0, 0.0), 0.0);
    for (y, x) in captured.iter().zip(&shifted) {
        numerator = (numerator.0 + y.0 * x.0 + y.1 * x.1, numerator.1 + y.1 * x.0 - y.0 * x.1);
        denominator += x.0 * x.0 + x.1 * x.1;
    }
    let phasor = (numerator.0 / denominator, numerator.1 / denominator);
    // The least-squares phasor's own error: p_fit - p = sum(conj(x) e) / sum|x|^2, at most e sqrt(N) / ||x|| by Cauchy-Schwarz with |e| <= sqrt(2) h.
    let e = 2f64.sqrt() * 0.5 / 32767.0;
    let phasor_error = e * (captured.len() as f64).sqrt() / denominator.sqrt();
    assert!((norm(phasor) - 1.0).abs() <= phasor_error + 1e-6, "a 0 dB loopback keeps the amplitude: {} within {phasor_error}", norm(phasor));
    let x_max = shifted.iter().map(|x| norm(*x)).fold(0.0, f64::max);
    let bound = e + x_max * phasor_error + 1e-6;
    for (index, (y, x)) in captured.iter().zip(&shifted).enumerate() {
        let (re, im) = (x.0 * phasor.0 - x.1 * phasor.1, x.0 * phasor.1 + x.1 * phasor.0);
        assert!(norm((y.0 - re, y.1 - im)) <= bound, "captured sample {index}");
    }
    let (manifest, _) = finish(&mut server);
    assert!(!manifest.events.delivered.iter().any(|event| event.kind.as_str() == "radio.TIME_ERROR"));
}

#[test]
fn ea_09_the_default_recorder_is_fed_from_the_sc16_view() {
    // EA-9, #74: the default profile names `rx0_sc16` in the feed and in its placement, and the recorder writes 4 bytes per sample, the sc16 wire's.
    let profile = ezsdr_server::default_profile("/unused");
    assert_eq!((profile["bindings"]["rec"]["feed"]["port"]["port"].as_str(), profile["placements"]["links"][0]["from"]["port"].as_str()), (Some("rx0_sc16"), Some("rx0_sc16")));
    let temp = TempDir::new("default-sc16");
    let (mut server, _) = connected(&temp.0);
    let (uri, _) = capture_uri(&mut server, 100);
    assert_eq!(read(&mut server, &uri).len(), 100 * 4);
    finish(&mut server);
}

#[test]
fn ea_10_connect_stands_at_t0() {
    let temp = TempDir::new("t0");
    let mut server = greeted(&temp.0);
    let Response::Connected { now, start_instant, dir, profile, root_epoch, .. } =
        ok(handle(&mut server, Request::Connect { profile: None, initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!()
    };
    assert_eq!(now, start_instant);
    assert_eq!(now.ticks_in(now.domain()).unwrap(), 2_000_000_000, "the 2 s start lead on a nanosecond root");
    // The simulated root's epoch is no PPS edge (EA-10).
    assert!(matches!(root_epoch, ezsdr_kernel::time::EpochRef::Arbitrary { .. }), "{root_epoch:?}");
    assert_eq!(profile, ezsdr_server::default_profile(&dir));
    finish(&mut server);
}

#[test]
fn ea_10_a_failed_connect_writes_its_manifest() {
    let temp = TempDir::new("failed-connect");
    let blocker = temp.0.join("a-file");
    std::fs::write(&blocker, b"").unwrap();
    let profile = ezsdr_server::default_profile(&blocker.join("captures").to_string_lossy());
    let mut server = greeted(&temp.0);
    let handled = handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
    assert!(handled.exit);
    let error = err(handled);
    assert_eq!(error.kind, ErrorKind::Ended);
    assert!(matches!(error.termination, Some(Termination::Failed { stage: Stage::Prepare, .. })));
    let written: Manifest = serde_json::from_str(&std::fs::read_to_string(server.dir().unwrap().join("manifest.json")).unwrap()).unwrap();
    assert!(matches!(written.termination.reason, Termination::Failed { stage: Stage::Prepare, .. }));
}

// ---------------------------------------------------------------- connect's initial streams (EA-10, RS-12)

type Initial = Option<BTreeMap<String, ResourceInit>>;
/// The radio's effective values and the stream names the reply gave.
type Joined = (BTreeMap<Key, Value>, BTreeMap<String, DirectionNames>);

/// `initial` for the default profile's `radio`.
fn radio_init(rx: Vec<StreamInit>, tx: Vec<StreamInit>) -> Initial {
    Some(BTreeMap::from([("radio".to_owned(), ResourceInit { rx, tx })]))
}

fn numbered(number: u32, channels: &[u32]) -> StreamInit {
    StreamInit { number: Some(number), channels: channels.iter().map(|c| ChannelRef::Number(*c)).collect(), ..StreamInit::default() }
}

fn named(name: &str, channels: &[u32]) -> StreamInit {
    StreamInit { number: None, name: Some(name.to_owned()), ..numbered(0, channels) }
}

/// `connect` with `initial`; the reply's effective values of `radio` and its stream names.
fn connect_with(server: &mut Server, initial: Initial) -> Result<Joined, ProtocolError> {
    let handled = handle(server, Request::Connect { profile: None, initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
    match handled.reply {
        Reply::Result(Response::Connected { mut effective, streams, .. }) => Ok((effective.remove(&Ident::parse("radio").unwrap()).unwrap(), streams)),
        Reply::Result(other) => panic!("{other:?}"),
        Reply::Error(error) => Err(error),
    }
}

fn membership(effective: &BTreeMap<Key, Value>, direction: &str) -> Vec<i64> {
    (0..2)
        .map(|n| match &effective[&Key::parse(&format!("radio.{direction}.c{n}.stream")).unwrap()] {
            Value::Scalar(Scalar::Int(k)) => *k,
            other => panic!("{other:?}"),
        })
        .collect()
}

/// That no Run was made: the server wrote no Manifest, which every failed Run it makes does (EA-10).
fn assert_no_run(server: &Server) {
    assert!(server.dir().is_none_or(|dir| !dir.join("manifest.json").exists()), "a Run was created and sealed");
}

#[test]
fn ea_09_the_default_profile_connects_with_no_stream() {
    // RM-30: no channel is in a stream unless the Session asks; the default profile's recorder
    // is still linked to the radio's receive port `rx0`, and the Session connects and nothing flows.
    let temp = TempDir::new("no-stream");
    let mut server = greeted(&temp.0);
    let (effective, streams) = connect_with(&mut server, None).expect("connects");
    assert_eq!((membership(&effective, "rx"), membership(&effective, "tx")), (vec![-1, -1], vec![-1, -1]));
    assert!(streams.get("radio").is_none_or(|names| names.rx.is_empty() && names.tx.is_empty()));
    let (now, rate, _) = status(&mut server);
    ok(handle(&mut server, Request::Advance { to: None, by: Some(seconds(now, rate, 1)) }, Vec::new()));
    let Response::Status { sample_clocks, .. } = ok(handle(&mut server, Request::Status {}, Vec::new())) else { panic!() };
    assert!(sample_clocks.is_empty(), "no stream, no SampleClock: {sample_clocks:?}");
    let (manifest, _) = finish(&mut server);
    assert!(manifest.artifacts.is_empty(), "nothing was recorded");
    assert!(manifest.clocks.sample_clocks.is_empty());
}

#[test]
fn ea_10_a_direction_list_is_the_whole_channel_set() {
    let temp = TempDir::new("whole-set");
    let mut server = greeted(&temp.0);
    let (effective, _) = connect_with(&mut server, radio_init(Vec::new(), vec![numbered(0, &[1])])).expect("connects");
    assert_eq!(membership(&effective, "tx"), vec![-1, 0], "the one channel listed, and not c0");
    assert_eq!(membership(&effective, "rx"), vec![-1, -1], "a direction left out is in no stream");
    let (manifest, _) = finish(&mut server);
    let requires = &manifest.spec.body["resources"]["radio"]["requires"];
    assert_eq!(requires["radio.tx.c1.stream"], json!({ "kind": "eq", "value": 0 }), "the request reaches the Spec: {requires}");
    assert_eq!(manifest.spec.body["requirements"]["vocabularies"], json!([{ "id": "radio", "major": 2 }]));
}

#[test]
fn ea_10_two_streams_and_an_empty_direction() {
    let temp = TempDir::new("two-streams");
    let mut server = greeted(&temp.0);
    let (effective, _) = connect_with(&mut server, radio_init(vec![numbered(1, &[0]), numbered(0, &[1])], Vec::new())).expect("connects");
    assert_eq!(membership(&effective, "rx"), vec![1, 0], "streams by number, whatever order they are listed in");
    let (manifest, _) = finish(&mut server);
    assert_eq!(manifest.spec.body["resources"]["radio"]["requires"].as_object().unwrap().len(), 2, "only what was listed is asked");
    // `[]` and an absent direction are the same Session: every channel in no stream.
    let mut empty = greeted(&TempDir::new("empty").0);
    let (effective, _) = connect_with(&mut empty, radio_init(Vec::new(), Vec::new())).expect("connects");
    assert_eq!((membership(&effective, "rx"), membership(&effective, "tx")), (vec![-1, -1], vec![-1, -1]));
}

#[test]
fn ea_10_a_named_stream_gets_a_number_from_the_server() {
    let temp = TempDir::new("named");
    let mut server = greeted(&temp.0);
    let (effective, streams) = connect_with(&mut server, radio_init(vec![named("main", &[0]), numbered(0, &[1])], vec![named("out", &[0]), named("aux", &[1])])).expect("connects");
    assert_eq!(membership(&effective, "rx"), vec![1, 0], "the explicit 0 is kept and the name takes the smallest number left");
    assert_eq!(membership(&effective, "tx"), vec![0, 1], "names are numbered in request order");
    let names = &streams["radio"];
    assert_eq!((names.rx.get("main"), names.tx.get("out"), names.tx.get("aux")), (Some(&1), Some(&0), Some(&1)));
    finish(&mut server);
}

#[test]
fn ea_10_a_stream_name_is_used_once_across_both_directions() {
    let temp = TempDir::new("names");
    let mut server = greeted(&temp.0);
    let error = connect_with(&mut server, radio_init(vec![named("main", &[0])], vec![named("main", &[0])])).expect_err("one name for an rx and a tx stream");
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.contains("stream name main is used twice"), "{}", error.message);
    assert_no_run(&server);
    // One rule in both languages: non-empty, not only the digits 0-9, no ':', '#', white space or control character.
    for bad in ["", "3", "0123456789", "a:b", "a#b", "a b", "a\tb", "\u{1c}", "\u{3000}", "a\u{85}", "a\u{7f}"] {
        let error = connect_with(&mut server, radio_init(vec![named(bad, &[0])], Vec::new())).expect_err("not a stream name");
        assert!(error.message.contains("is not a stream name"), "{bad:?}: {}", error.message);
    }
    let (_, streams) =
        connect_with(&mut server, radio_init(vec![named("main", &[0]), named("\u{ff11}\u{ff12}", &[1])], vec![named("out", &[0])])).expect("distinct names connect, full-width digits among them");
    assert_eq!((streams["radio"].rx["main"], streams["radio"].tx["out"]), (0, 0));
    finish(&mut server);
}

#[test]
fn ea_10_a_request_the_layout_cannot_meet_is_refused_before_any_run() {
    let temp = TempDir::new("refused");
    let mut server = greeted(&temp.0);
    let (rx, tx) = (|streams: Vec<StreamInit>| radio_init(streams, Vec::new()), |streams: Vec<StreamInit>| radio_init(Vec::new(), streams));
    let cases: Vec<(&str, Initial, &str)> = vec![
        ("a channel past the last", rx(vec![numbered(0, &[2])]), "RM-4: no such channel c2; the radio's rx channels are c0 to c1"),
        ("the last channel is c1, not c0", tx(vec![numbered(0, &[0, 1, 2])]), "RM-4: no such channel c2; the radio's tx channels are c0 to c1"),
        ("a stream past the last", rx(vec![numbered(2, &[0])]), "RM-4: no such stream s2; the radio's rx streams are s0 to s1"),
        ("a name takes a number past the last", rx(vec![named("a", &[0]), named("b", &[1]), named("c", &[])]), "RM-4: no such stream s2"),
        ("a channel in two streams", rx(vec![numbered(0, &[0]), numbered(1, &[0])]), "channel c0 is given twice"),
        ("a channel twice in one stream", rx(vec![numbered(0, &[1, 1])]), "channel c1 is given twice"),
        ("a stream number twice", rx(vec![numbered(0, &[0]), numbered(0, &[1])]), "rx stream s0 is given twice"),
        ("a number and a name", rx(vec![StreamInit { name: Some("x".to_owned()), ..numbered(0, &[0]) }]), "exactly one of number and name"),
        (
            "a channel name this profile does not give",
            rx(vec![StreamInit { channels: vec![ChannelRef::Name("loop-rx".to_owned())], ..numbered(0, &[]) }]),
            "no channel is named \"loop-rx\"; this profile names none, so give its number",
        ),
        ("a value for a channel the stream lacks", rx(vec![StreamInit { gain: BTreeMap::from([("1".to_owned(), 5.0)]), ..numbered(0, &[0]) }]), "c1 has a value but is not a channel of its stream"),
        (
            "a value key written \"00\" beside \"0\" is no number and no legal name",
            rx(vec![StreamInit { gain: BTreeMap::from([("0".to_owned(), 5.0), ("00".to_owned(), 6.0)]), ..numbered(0, &[0]) }]),
            "\"00\" is not a channel name",
        ),
        (
            "a value key written \"+0\" is a name, and this profile gives none",
            rx(vec![StreamInit { gain: BTreeMap::from([("0".to_owned(), 5.0), ("+0".to_owned(), 6.0)]), ..numbered(0, &[0]) }]),
            "no channel is named \"+0\"",
        ),
        ("a value keyed by a name this profile does not give", rx(vec![StreamInit { gain: BTreeMap::from([("loop-rx".to_owned(), 5.0)]), ..numbered(0, &[0]) }]), "no channel is named \"loop-rx\""),
        ("a rate that is not finite", rx(vec![StreamInit { sample_rate: Some(f64::NAN), ..numbered(0, &[0]) }]), "sample_rate is not a finite number"),
        ("a frequency that is not finite", rx(vec![StreamInit { frequency: BTreeMap::from([("0".to_owned(), f64::INFINITY)]), ..numbered(0, &[0]) }]), "frequency_hz is not a finite number"),
        ("a resource that is no radio", Some(BTreeMap::from([("rec".to_owned(), ResourceInit::default())])), "no radio of this profile"),
    ];
    for (what, initial, message) in cases {
        let error = connect_with(&mut server, initial).expect_err(what);
        assert_eq!(error.kind, ErrorKind::Refused, "{what}: {}", error.message);
        assert!(error.message.contains(message), "{what}: {}", error.message);
        assert_no_run(&server);
    }
    // The boundary the refusals sit on: the last channel and the last stream of each direction.
    let (effective, _) = connect_with(&mut server, radio_init(vec![numbered(1, &[1])], vec![numbered(1, &[0, 1])])).expect("the last stream and channel exist");
    assert_eq!((membership(&effective, "rx"), membership(&effective, "tx")), (vec![-1, 1], vec![1, 1]));
    finish(&mut server);
}

// ---------------------------------------------------------------- channel names (RM-28, EA-10a)

type Tables = BTreeMap<String, DirectionNames>;

/// The default profile with the radio's layout lists replaced.
fn profile_with(dir: &Path, rx: &[&str], tx: &[&str]) -> serde_json::Value {
    let mut profile = ezsdr_server::default_profile(&dir.to_string_lossy());
    profile["bindings"]["radio"]["selector"]["rx"] = json!(rx);
    profile["bindings"]["radio"]["selector"]["tx"] = json!(tx);
    profile
}

/// The owner's named layout: rx c0 `loop-rx`, c1 `side`; tx c0 `loop-tx`, c1 unnamed.
fn named_profile(dir: &Path) -> serde_json::Value {
    profile_with(dir, &["0:A:ubx:0#loop-rx", "0:B:ubx:0#side"], &["0:A:ubx:0#loop-tx", "0:B:ubx:0"])
}

/// A second Mock radio, `second`, with one channel each way, named `r2-rx` and `r2-tx`.
fn two_radios(dir: &Path) -> serde_json::Value {
    let mut profile = named_profile(dir);
    let mut second = profile["bindings"]["radio"].clone();
    second["selector"]["id"] = json!("second");
    second["selector"]["rx"] = json!(["0:A:ubx:0#r2-rx"]);
    second["selector"]["tx"] = json!(["0:A:ubx:0#r2-tx"]);
    profile["bindings"]["second"] = second;
    profile
}

struct Named {
    effective: BTreeMap<Ident, BTreeMap<Key, Value>>,
    streams: Tables,
    channels: Tables,
}

fn connect_profile(server: &mut Server, profile: serde_json::Value, initial: Initial) -> Result<Named, ProtocolError> {
    match handle(server, Request::Connect { profile: Some(profile), initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()).reply {
        Reply::Result(Response::Connected { effective, streams, channels, .. }) => Ok(Named { effective, streams, channels }),
        Reply::Result(other) => panic!("{other:?}"),
        Reply::Error(error) => Err(error),
    }
}

fn radio_values<'a>(connected: &'a Named, radio: &str) -> &'a BTreeMap<Key, Value> {
    &connected.effective[&Ident::parse(radio).unwrap()]
}

fn name_ref(name: &str) -> ChannelRef {
    ChannelRef::Name(name.to_owned())
}

fn init_of(radio: &str, rx: Vec<StreamInit>, tx: Vec<StreamInit>) -> Initial {
    Some(BTreeMap::from([(radio.to_owned(), ResourceInit { rx, tx })]))
}

fn stream_of(number: u32, channels: Vec<ChannelRef>) -> StreamInit {
    StreamInit { number: Some(number), channels, ..StreamInit::default() }
}

fn bad_names() -> Vec<String> {
    let cases: serde_json::Value = serde_json::from_str(include_str!("../../ezsdr-radio/tests/fixtures/names.json")).unwrap();
    cases["bad"].as_array().unwrap().iter().map(|name| name.as_str().unwrap().to_owned()).collect()
}

#[test]
fn ea_10_a_named_selector_connects_as_the_unnamed_one_and_the_record_holds_numbers() {
    // RM-28: the same layout with and without names, the same call by numbers: the same effective
    // values, Spec, admission and log; the names are only in the recorded profile, never in a key,
    // a target or an event.
    let run = |profile_of: &dyn Fn(&Path) -> serde_json::Value| {
        let temp = TempDir::new("named-same");
        let mut server = greeted(&temp.0);
        let initial = init_of("radio", vec![StreamInit { gain: BTreeMap::from([("1".to_owned(), 7.0)]), sample_rate: Some(2.0e6), ..numbered(0, &[0, 1]) }], vec![numbered(0, &[0])]);
        let connected = connect_profile(&mut server, profile_of(&temp.0), initial).expect("connects");
        // A transmit gain on a stopped stream is admitted and logged by its numbered key.
        let entry = submit(&mut server, set("radio.tx.c0.gain_db", Value::num(9.0).unwrap()), Vec::new());
        assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
        submit(&mut server, repeat(), Vec::new());
        let (manifest, _) = finish(&mut server);
        (connected.effective, manifest)
    };
    let (plain_effective, plain) = run(&|dir| profile_with(dir, &["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]));
    let (named_effective, named) = run(&|dir| named_profile(dir));
    assert_eq!(plain_effective, named_effective, "the effective values");
    let section = |m: &Manifest, name: &str| serde_json::to_value(m).unwrap()[name].clone();
    for name in ["spec", "admission", "action_log", "events", "clocks"] {
        assert_eq!(section(&plain, name), section(&named, name), "{name}");
        let text = section(&named, name).to_string();
        assert!(!text.contains("loop-rx") && !text.contains("side") && !text.contains("loop-tx") && !text.contains('#'), "{name} holds a name: {text}");
    }
    let radio_keys = named.action_log.iter().map(|entry| format!("{:?}", entry.action)).collect::<String>();
    assert!(radio_keys.contains("radio.tx.c0.gain_db"), "the log's key is the numbered one: {radio_keys}");
    assert!(section(&named, "binding").to_string().contains("0:A:ubx:0#loop-rx"), "the recorded profile carries the names");
    assert!(!section(&plain, "binding").to_string().contains('#'));
    assert_ne!(section(&plain, "binding"), section(&named, "binding"));
}

#[test]
fn ea_09_a_bad_selector_name_is_refused_before_any_run() {
    let temp = TempDir::new("bad-selector-name");
    let mut server = greeted(&temp.0);
    let mut refuse = |rx: &[&str], tx: &[&str], needle: &str| {
        let error = connect_profile(&mut server, profile_with(&temp.0, rx, tx), None).err().expect("refused");
        assert_eq!(error.kind, ErrorKind::Refused, "{rx:?} {tx:?}");
        assert!(error.message.starts_with("EA-7: radio: ") && error.message.contains(needle), "{rx:?} {tx:?}: {}", error.message);
    };
    for name in bad_names() {
        refuse(&[&format!("0:A:ubx:0#{name}")], &[], "has the name");
    }
    refuse(&["0:A:ubx:0#a", "0:B:ubx:0#a"], &[], "repeats the name `a`");
    refuse(&["0:A:ubx:0#a"], &["0:A:ubx:0#a"], "repeats the name `a`");
    assert_no_run(&server);
}

#[test]
fn ea_09_a_name_is_unique_in_the_whole_profile() {
    let temp = TempDir::new("name-unique");
    let mut server = greeted(&temp.0);
    let clash = |rx: &str, tx: &str| {
        let mut profile = two_radios(&temp.0);
        profile["bindings"]["second"]["selector"]["rx"] = json!([rx]);
        profile["bindings"]["second"]["selector"]["tx"] = json!([tx]);
        profile
    };
    // Whether or not the call uses names, and in either direction.
    for (profile, initial) in [
        (clash("0:A:ubx:0#loop-rx", "0:A:ubx:0#r2-tx"), None),
        (clash("0:A:ubx:0#r2-rx", "0:A:ubx:0#loop-tx"), None),
        (clash("0:A:ubx:0#loop-tx", "0:A:ubx:0#r2-tx"), init_of("radio", vec![numbered(0, &[0])], Vec::new())),
        (clash("0:A:ubx:0#side", "0:A:ubx:0#r2-tx"), init_of("second", Vec::new(), vec![numbered(0, &[0])])),
    ] {
        let error = connect_profile(&mut server, profile, initial).err().expect("refused");
        assert_eq!(error.kind, ErrorKind::Refused);
        assert!(error.message.starts_with("EA-7: the channel name ") && error.message.contains("radio and by second") || error.message.contains("second and by radio"), "{}", error.message);
        assert_no_run(&server);
    }
    let connected = connect_profile(&mut server, two_radios(&temp.0), None).expect("distinct names connect");
    assert_eq!(connected.channels.len(), 2);
    finish(&mut server);
}

#[test]
fn ea_10_a_channel_name_is_resolved_to_its_number() {
    let temp = TempDir::new("name-resolve");
    let mut server = greeted(&temp.0);
    let at = |connected: &Named, key: &str| radio_values(connected, "radio")[&Key::parse(key).unwrap()].clone();
    // A number beside a name, and value keys by name or by number: `loop-rx` is c0, held here as the number 0, and `side` is c1.
    let initial = init_of(
        "radio",
        vec![StreamInit {
            gain: BTreeMap::from([("side".to_owned(), 5.0), ("0".to_owned(), 6.0)]),
            frequency: BTreeMap::from([("loop-rx".to_owned(), 2.4e9)]),
            ..stream_of(0, vec![ChannelRef::Number(0), name_ref("side")])
        }],
        vec![StreamInit { antenna: BTreeMap::from([("loop-tx".to_owned(), "TX/RX".to_owned())]), ..stream_of(0, vec![name_ref("loop-tx")]) }],
    );
    let connected = connect_profile(&mut server, named_profile(&temp.0), initial).expect("connects");
    assert_eq!((membership(radio_values(&connected, "radio"), "rx"), membership(radio_values(&connected, "radio"), "tx")), (vec![0, 0], vec![0, -1]));
    assert_eq!(at(&connected, "radio.rx.c1.gain_db"), Value::num(5.0).unwrap(), "`side` is c1");
    assert_eq!(at(&connected, "radio.rx.c0.gain_db"), Value::num(6.0).unwrap(), "the number 0 is c0");
    assert_eq!(at(&connected, "radio.rx.c0.frequency_hz"), Value::num(2.4e9).unwrap(), "`loop-rx` is c0");
    assert_eq!(at(&connected, "radio.tx.c0.antenna"), Value::from("TX/RX".to_owned()));
    finish(&mut server);
    // A number for a channel its stream holds by name, and a name for one it holds by number.
    let mut server = greeted(&TempDir::new("name-resolve-mixed").0);
    let temp = TempDir::new("name-resolve-b");
    let initial = init_of(
        "radio",
        vec![
            StreamInit { gain: BTreeMap::from([("0".to_owned(), 3.0)]), ..stream_of(0, vec![name_ref("loop-rx")]) },
            StreamInit { gain: BTreeMap::from([("side".to_owned(), 4.0)]), ..stream_of(1, vec![ChannelRef::Number(1)]) },
        ],
        Vec::new(),
    );
    let connected = connect_profile(&mut server, named_profile(&temp.0), initial).expect("both spellings of one channel are the one channel");
    assert_eq!(at(&connected, "radio.rx.c0.gain_db"), Value::num(3.0).unwrap());
    assert_eq!(at(&connected, "radio.rx.c1.gain_db"), Value::num(4.0).unwrap());
    finish(&mut server);
}

#[test]
fn ea_10_a_key_is_a_number_only_when_it_is_a_canonical_ascii_decimal() {
    // `+0`, `-0` and full-width digits are legal names; with them on c1, a number-looking parse would pick c0.
    let temp = TempDir::new("name-spelling");
    let mut server = greeted(&temp.0);
    for name in ["+0", "-0", "\u{ff11}", "00a"] {
        let profile = profile_with(&temp.0, &["0:A:ubx:0", &format!("0:B:ubx:0#{name}")], &["0:A:ubx:0", "0:B:ubx:0"]);
        let initial = init_of("radio", vec![StreamInit { gain: BTreeMap::from([(name.to_owned(), 5.0)]), ..stream_of(0, vec![name_ref(name)]) }], Vec::new());
        let connected = connect_profile(&mut server, profile, initial).unwrap_or_else(|e| panic!("{name:?}: {}", e.message));
        assert_eq!(membership(radio_values(&connected, "radio"), "rx"), vec![-1, 0], "{name:?} is c1");
        assert_eq!(radio_values(&connected, "radio")[&Key::parse("radio.rx.c1.gain_db").unwrap()], Value::num(5.0).unwrap(), "{name:?}");
        assert_eq!(connected.channels["radio"].rx[name], 1);
        finish(&mut server);
        server = greeted(&TempDir::new("name-spelling-next").0);
    }
    // Digits only is never a name: written with a leading zero, past u32 or full of zeros, it is refused.
    for text in ["00", "01", "4294967296", "18446744073709551616"] {
        let initial = init_of("radio", vec![StreamInit { gain: BTreeMap::from([(text.to_owned(), 5.0)]), ..stream_of(0, vec![ChannelRef::Number(0)]) }], Vec::new());
        let error = connect_profile(&mut server, named_profile(&temp.0), initial).err().expect(text);
        assert!(error.message.contains("is not a channel name"), "{text}: {}", error.message);
        assert_no_run(&server);
    }
    // A channel written as a name that is digits only is refused the same way.
    let error = connect_profile(&mut server, named_profile(&temp.0), init_of("radio", vec![stream_of(0, vec![name_ref("1")])], Vec::new())).err().unwrap();
    assert!(error.message.contains("is not a channel name"), "{}", error.message);
}

#[test]
fn ea_10_a_name_that_cannot_be_resolved_is_refused() {
    let temp = TempDir::new("name-refused");
    let mut server = greeted(&temp.0);
    let rx = |stream: StreamInit| init_of("radio", vec![stream], Vec::new());
    let tx = |stream: StreamInit| init_of("radio", Vec::new(), vec![stream]);
    let cases: Vec<(&str, Initial, &str)> = vec![
        ("an unknown name", rx(stream_of(0, vec![name_ref("nowhere")])), "no channel is named \"nowhere\"; the names are \"loop-rx\", \"side\", \"loop-tx\""),
        ("a transmit name in rx", rx(stream_of(0, vec![name_ref("loop-tx")])), "is a transmit channel, not a receive channel"),
        ("a receive name in tx", tx(stream_of(0, vec![name_ref("side")])), "is a receive channel, not a transmit channel"),
        ("a name twice", rx(stream_of(0, vec![name_ref("side"), name_ref("side")])), "channel c1 is given twice"),
        ("a name and its number", rx(stream_of(0, vec![name_ref("side"), ChannelRef::Number(1)])), "channel c1 is given twice"),
        (
            "a name in two streams",
            rx(stream_of(0, vec![name_ref("side")]))
                .map(|mut i| {
                    i.get_mut("radio").unwrap().rx.push(stream_of(1, vec![name_ref("side")]));
                    i
                })
                .unwrap()
                .into(),
            "channel c1 is given twice",
        ),
        (
            "two value keys for one channel",
            rx(StreamInit { gain: BTreeMap::from([("1".to_owned(), 5.0), ("side".to_owned(), 6.0)]), ..stream_of(0, vec![ChannelRef::Number(1)]) }),
            "gain_db has two values for c1",
        ),
        (
            "two antenna keys for one channel",
            rx(StreamInit { antenna: BTreeMap::from([("1".to_owned(), "RX2".to_owned()), ("side".to_owned(), "TX/RX".to_owned())]), ..stream_of(0, vec![name_ref("side")]) }),
            "antenna has two values for c1",
        ),
        (
            "a value for a name not in the stream",
            rx(StreamInit { gain: BTreeMap::from([("side".to_owned(), 5.0)]), ..stream_of(0, vec![name_ref("loop-rx")]) }),
            "c1 has a value but is not a channel of its stream",
        ),
        (
            "a value keyed by a name of the other direction",
            rx(StreamInit { gain: BTreeMap::from([("loop-tx".to_owned(), 5.0)]), ..stream_of(0, vec![ChannelRef::Number(0)]) }),
            "is a transmit channel, not a receive channel",
        ),
    ];
    for (what, initial, message) in cases {
        let error = connect_profile(&mut server, named_profile(&temp.0), initial).err().expect(what);
        assert_eq!(error.kind, ErrorKind::Refused, "{what}: {}", error.message);
        assert!(error.message.contains(message), "{what}: {}", error.message);
        assert_no_run(&server);
    }
}

#[test]
fn ea_10_a_stream_of_names_goes_to_the_radio_that_owns_them() {
    let temp = TempDir::new("name-owner");
    let mut server = greeted(&temp.0);
    // Written under `radio`, a radio that exists, and under a key that names no radio at all.
    for key in ["radio", "nowhere"] {
        let initial = init_of(key, vec![StreamInit { name: Some("main".to_owned()), number: None, ..stream_of(0, vec![name_ref("r2-rx")]) }], vec![stream_of(0, vec![name_ref("r2-tx")])]);
        let connected = connect_profile(&mut server, two_radios(&temp.0), initial).unwrap_or_else(|e| panic!("{key}: {}", e.message));
        assert_eq!(connected.effective[&Ident::parse("second").unwrap()][&Key::parse("radio.rx.c0.stream").unwrap()], Value::from(0), "{key}");
        assert_eq!(membership(radio_values(&connected, "radio"), "rx"), vec![-1, -1], "{key}: the radio of the key keeps its defaults");
        assert_eq!(connected.streams["second"].rx["main"], 0, "{key}: the stream name is the owner's");
        assert!(!connected.streams.contains_key("radio"), "{key}");
        finish(&mut server);
        server = greeted(&TempDir::new("name-owner-next").0);
    }
    // Stream numbers are the owner's: two streams numbered 0 on two radios are two streams; two on one radio are not.
    let initial = init_of("radio", vec![stream_of(0, vec![name_ref("side")]), stream_of(0, vec![name_ref("r2-rx")])], Vec::new());
    let connected = connect_profile(&mut server, two_radios(&temp.0), initial).expect("one stream 0 on each radio");
    assert_eq!(
        (membership(radio_values(&connected, "radio"), "rx"), connected.effective[&Ident::parse("second").unwrap()][&Key::parse("radio.rx.c0.stream").unwrap()].clone()),
        (vec![-1, 0], Value::from(0))
    );
    finish(&mut server);
    let mut server = greeted(&TempDir::new("name-owner-twice").0);
    let initial = init_of("radio", vec![stream_of(0, vec![name_ref("side")]), stream_of(0, vec![name_ref("loop-rx")])], Vec::new());
    let error = connect_profile(&mut server, two_radios(&temp.0), initial).err().expect("refused");
    assert!(error.message.contains("rx stream s0 is given twice"), "{}", error.message);
    // A stream of numbers is not moved: under a key naming no radio it is refused as before.
    let error = connect_profile(&mut server, two_radios(&temp.0), init_of("nowhere", vec![numbered(0, &[0])], Vec::new())).err().expect("refused");
    assert!(error.message.contains("no radio of this profile"), "{}", error.message);
    assert_no_run(&server);
}

#[test]
fn ea_10_a_stream_of_two_radios_is_refused() {
    let temp = TempDir::new("name-mixed");
    let mut server = greeted(&temp.0);
    let rx = |stream: StreamInit| init_of("radio", vec![stream], Vec::new());
    let cases: Vec<(&str, Initial, &str)> = vec![
        ("names of two radios", rx(stream_of(0, vec![name_ref("loop-rx"), name_ref("r2-rx")])), "mixes the channels of radios"),
        ("a number of radio, a name of second", rx(stream_of(0, vec![ChannelRef::Number(0), name_ref("r2-rx")])), "mixes channel numbers of radio with channel names of radio second"),
        (
            "a value key by number beside a name of second",
            rx(StreamInit { gain: BTreeMap::from([("0".to_owned(), 1.0)]), ..stream_of(0, vec![name_ref("r2-rx")]) }),
            "mixes channel numbers of radio with channel names of radio second",
        ),
        (
            "a value key by name of second beside a number",
            rx(StreamInit { gain: BTreeMap::from([("r2-rx".to_owned(), 1.0)]), ..stream_of(0, vec![ChannelRef::Number(0)]) }),
            "mixes channel numbers of radio with channel names of radio second",
        ),
        (
            "a number written under the other radio",
            init_of("second", vec![stream_of(0, vec![ChannelRef::Number(0), name_ref("side")])], Vec::new()),
            "mixes channel numbers of second with channel names of radio radio",
        ),
    ];
    for (what, initial, message) in cases {
        let error = connect_profile(&mut server, two_radios(&temp.0), initial).err().expect(what);
        assert_eq!(error.kind, ErrorKind::Refused, "{what}");
        assert!(error.message.contains(message), "{what}: {}", error.message);
        assert_no_run(&server);
    }
    // The same number and name on the radio that owns both is one stream.
    let connected =
        connect_profile(&mut server, two_radios(&temp.0), init_of("second", vec![stream_of(0, vec![ChannelRef::Number(0)])], vec![stream_of(0, vec![name_ref("r2-tx")])])).expect("one radio");
    assert_eq!(connected.effective[&Ident::parse("second").unwrap()][&Key::parse("radio.tx.c0.stream").unwrap()], Value::from(0));
    finish(&mut server);
}

#[test]
fn ea_10_connected_carries_the_channel_name_table() {
    let temp = TempDir::new("name-table");
    let mut server = greeted(&temp.0);
    let table = |pairs: &[(&str, u32)]| pairs.iter().map(|(name, n)| ((*name).to_owned(), *n)).collect::<BTreeMap<_, _>>();
    // With no `initial`, and an unnamed second tx entry: the table lists only named entries, by position.
    let connected = connect_profile(&mut server, named_profile(&temp.0), None).expect("connects");
    assert_eq!(connected.channels["radio"].rx, table(&[("loop-rx", 0), ("side", 1)]));
    assert_eq!(connected.channels["radio"].tx, table(&[("loop-tx", 0)]));
    assert_eq!(connected.channels.len(), 1);
    finish(&mut server);
    // A name on the second entry only keeps its position; an entry per radio, empty for an unnamed one.
    let mut server = greeted(&TempDir::new("name-table-two").0);
    let mut profile = two_radios(&temp.0);
    profile["bindings"]["radio"]["selector"]["rx"] = json!(["0:A:ubx:0", "0:B:ubx:0#late"]);
    profile["bindings"]["second"]["selector"]["rx"] = json!(["0:A:ubx:0"]);
    profile["bindings"]["second"]["selector"]["tx"] = json!(["0:A:ubx:0"]);
    let connected = connect_profile(&mut server, profile, init_of("radio", vec![numbered(0, &[0])], Vec::new())).expect("connects");
    assert_eq!(connected.channels["radio"].rx, table(&[("late", 1)]));
    assert_eq!(connected.channels["second"], DirectionNames::default(), "a radio that names nothing has an empty table");
    assert_eq!(connected.channels.len(), 2, "the sink and the Authority are no radios");
    finish(&mut server);
    // An `ideal` radio names nothing.
    let mut server = greeted(&TempDir::new("name-table-ideal").0);
    let mut profile = named_profile(&temp.0);
    profile["bindings"]["radio"]["profile"] = json!({ "name": "ideal", "version": { "major": 2, "minor": 0, "patch": 0 } });
    profile["bindings"]["radio"]["selector"] = json!({ "id": "radio", "rx": 2, "tx": 2 });
    let connected = connect_profile(&mut server, profile, None).expect("connects");
    assert_eq!(connected.channels["radio"], DirectionNames::default());
    finish(&mut server);
}

#[test]
fn ea_14_a_child_run_repeats_its_parent_s_selector_names_included() {
    // A name is part of the binding (RM-28): the Kernel keeps the selector opaque, so a child whose
    // binding drops or changes a name binds another instance than its parent (RS-25a).
    let temp = TempDir::new("name-child");
    let mut server = greeted(&temp.0);
    let parent = named_profile(&temp.0);
    connect_profile(&mut server, parent.clone(), init_of("radio", vec![numbered(0, &[0])], Vec::new())).expect("connects");
    let child = |profile: serde_json::Value| for_child_run(&profile);
    let derived = ok(run_child(&mut server, receive_spec(1_000), None, Some(10_000_000)));
    let Response::Ran { entry, .. } = derived else { panic!() };
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "the derived profile repeats the names");
    let Response::Ran { entry, .. } = ok(run_child(&mut server, receive_spec(1_000), Some(child(parent.clone())), Some(10_000_000))) else { panic!() };
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "the same names: {:?}", entry.outcome);
    let mut stripped = parent.clone();
    stripped["bindings"]["radio"]["selector"]["rx"] = json!(["0:A:ubx:0", "0:B:ubx:0"]);
    let mut renamed = parent.clone();
    renamed["bindings"]["radio"]["selector"]["rx"] = json!(["0:A:ubx:0#loop-in", "0:B:ubx:0#side"]);
    for (what, profile) in [("names removed", stripped), ("a name changed", renamed)] {
        let Response::Ran { entry, manifest: None, .. } = ok(run_child(&mut server, receive_spec(1_000), Some(child(profile)), Some(10_000_000))) else { panic!("{what}") };
        let Outcome::Rejected { violations } = entry.outcome else { panic!("{what}: admitted") };
        assert!(violations[0].reason.starts_with("RS-25a: radio binds an instance its parent does not"), "{what}: {}", violations[0].reason);
    }
    // A child's own profile with a duplicate name is refused at assembly, as a connect's is.
    let mut clash = two_radios(&temp.0);
    clash["bindings"]["second"]["selector"]["rx"] = json!(["0:A:ubx:0#loop-rx"]);
    let refused = err(run_child(&mut server, receive_spec(1_000), Some(child(clash)), Some(10_000_000)));
    assert!(refused.message.contains("a name is used once in a profile"), "{}", refused.message);
    finish(&mut server);
}

#[test]
fn ea_10_a_wrong_typed_initial_is_a_protocol_error() {
    // The frame's types are the schema's: a string where a list of channels goes never reaches a Session.
    let temp = TempDir::new("typed");
    let connect = "{\"request\":{\"op\":\"connect\",\"initial\":{\"radio\":{\"rx\":[{\"number\":0,\"channels\":\"all\"}]}}}}\n";
    let (frames, _) = serve_bytes(&temp.0, [HELLO.as_bytes(), connect.as_bytes()].concat());
    assert_eq!(error_of(&frames[1].0).kind, ErrorKind::Protocol, "{:?}", frames[1].0.reply);
    let unknown = "{\"request\":{\"op\":\"connect\",\"initial\":{\"radio\":{\"rx\":[{\"number\":0,\"channels\":[0],\"bandwidth\":1}]}}}}\n";
    let (frames, _) = serve_bytes(&temp.0, [HELLO.as_bytes(), unknown.as_bytes()].concat());
    assert_eq!(error_of(&frames[1].0).kind, ErrorKind::Protocol, "an unknown member is refused, not ignored: {:?}", frames[1].0.reply);
}

#[test]
fn ea_10_initial_requests_name_their_resource() {
    // Two radios: the numbered maps configure the one the resource name gives, and the other keeps RM-30's defaults.
    let temp = TempDir::new("two-radios");
    let mut profile = ezsdr_server::default_profile(&temp.0.to_string_lossy());
    let mut second = profile["bindings"]["radio"].clone();
    second["selector"]["id"] = json!("second");
    // One channel each way, so a channel c1 is the first radio's and no one else's.
    second["selector"]["rx"] = json!(["0:A:ubx:0"]);
    second["selector"]["tx"] = json!(["0:B:ubx:0"]);
    profile["bindings"]["second"] = second;
    let mut server = greeted(&temp.0);
    let initial = |channel| Some(BTreeMap::from([("second".to_owned(), ResourceInit { rx: vec![numbered(0, &[channel])], tx: Vec::new() })]));
    let error = err(handle(&mut server, Request::Connect { profile: Some(profile.clone()), initial: initial(1), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert!(error.message.contains("RM-4: no such channel c1"), "`second` has one receive channel: {}", error.message);
    assert_no_run(&server);
    let initial = initial(0);
    let Response::Connected { effective, .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(profile), initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!()
    };
    let rx_c0 = |name: &str| effective[&Ident::parse(name).unwrap()][&Key::parse("radio.rx.c0.stream").unwrap()].clone();
    assert_eq!((rx_c0("second"), rx_c0("radio")), (Value::from(0), Value::from(-1)));
    finish(&mut server);
}

#[test]
fn ea_09_initial_requests_mean_the_same_under_every_profile_source() {
    // The built-in default, the same profile sent explicitly and one a configured file holds ask the same.
    let temp = TempDir::new("sources");
    let initial = || radio_init(vec![numbered(0, &[1])], vec![numbered(0, &[0])]);
    let reply = |config: Config, profile: Option<serde_json::Value>| {
        let mut server = Server::new(config);
        ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
        let Response::Connected { effective, .. } =
            ok(handle(&mut server, Request::Connect { profile, initial: initial(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
        else {
            panic!()
        };
        finish(&mut server);
        effective
    };
    let profile = ezsdr_server::default_profile(&temp.0.to_string_lossy());
    let path = temp.0.join("lab.json");
    std::fs::write(&path, serde_json::to_vec(&profile).unwrap()).unwrap();
    let built_in = reply(config(&temp.0), None);
    assert_eq!(built_in, reply(config(&temp.0), Some(profile)), "the profile sent explicitly");
    assert_eq!(built_in, reply(Config { default_profile: Some(path), ..config(&temp.0) }, None), "the configured default profile");
    let radio = &built_in[&Ident::parse("radio").unwrap()];
    assert_eq!((membership(radio, "rx"), membership(radio, "tx")), (vec![-1, 0], vec![0, -1]));
}

#[test]
fn ea_06_connect_initial_is_in_the_schema() {
    // The frames' committed schemas carry the initial streams, with a channel an integer or a
    // name (so that channel names add no schema change) and the server's name table in the reply.
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/server");
    let request: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("request_frame.v1.json")).unwrap()).unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("reply_frame.v1.json")).unwrap()).unwrap();
    let text = request.to_string();
    assert!(text.contains("\"initial\"") && text.contains("\"StreamInit\"") && text.contains("\"ChannelRef\""), "{text}");
    let channel = &request["$defs"]["ChannelRef"];
    let kinds: Vec<_> = channel["anyOf"].as_array().unwrap().iter().map(|v| v["type"].as_str().unwrap().to_owned()).collect();
    assert_eq!(kinds, ["integer", "string"], "{channel}");
    assert!(reply.to_string().contains("\"streams\"") && reply.to_string().contains("\"DirectionNames\"") && reply.to_string().contains("\"channels\""));
}

#[test]
fn ea_11_submit_returns_the_logged_entry() {
    let temp = TempDir::new("submit");
    let (mut server, _) = connected_with(&temp.0, loopback());
    let admitted = submit(&mut server, repeat(), ramp(1_000));
    let rejected = submit(&mut server, set("radio.rx.s0.sample_rate_hz", Value::num(1.0e12).unwrap()), Vec::new());
    assert!(matches!(admitted.outcome, Outcome::Admitted { .. }));
    assert!(matches!(rejected.outcome, Outcome::Rejected { .. }), "a rejection is a result, not an error");
    assert_eq!((admitted.seq, rejected.seq), (0, 1));
    let (manifest, _) = finish(&mut server);
    assert_eq!(manifest.action_log, vec![admitted, rejected]);
}

#[test]
fn ea_12_time_and_events() {
    let temp = TempDir::new("time");
    let (mut server, now) = connected(&temp.0);
    let root = status(&mut server).0.domain();
    let Response::Advanced { now: later, .. } = ok(handle(&mut server, Request::Advance { to: None, by: Some(Duration::new(root, 1_000_000)) }, Vec::new())) else { panic!() };
    assert_eq!(later.ticks_in(later.domain()).unwrap() - now.ticks_in(now.domain()).unwrap(), 1_000_000, "1 ms on a nanosecond root");
    // A wait that returns early echoes the horizon it would have stood at, not `now`
    // (Review I, P2-5).
    let Response::Status { events: before, now: asked, .. } = ok(handle(&mut server, Request::Status {}, Vec::new())) else { panic!() };
    submit(&mut server, capture(500), Vec::new());
    let Response::Waited { index: Some(_), now: early, horizon: far, .. } =
        ok(handle(&mut server, Request::WaitFor { kinds: vec![written()], from: before, within: Some(Duration::new(root, 1_000_000_000)), until: None }, Vec::new()))
    else {
        panic!()
    };
    assert_eq!(far.ticks_in(far.domain()).unwrap(), asked.ticks_in(asked.domain()).unwrap() + 1_000_000_000);
    assert!(early.ticks_in(early.domain()).unwrap() < far.ticks_in(far.domain()).unwrap());
    let (uri, at) = capture_uri(&mut server, 2_000);
    let Response::Events { events, next } = ok(handle(&mut server, Request::Events { from: 0 }, Vec::new())) else { panic!() };
    let index = events.iter().rposition(|event| event.kind == written()).unwrap();
    assert_eq!(next, events.len());
    assert_eq!(events[index].payload["artifact"]["uri"], json!(uri));
    assert_eq!(events[index].time, at, "the wait ended at the round that delivered the event");
    let Response::Events { events: tail, .. } = ok(handle(&mut server, Request::Events { from: index }, Vec::new())) else { panic!() };
    assert_eq!(tail[0], events[index]);
    let Response::Waited { index: none, now: horizon, .. } =
        ok(handle(&mut server, Request::WaitFor { kinds: vec![written()], from: next, within: Some(Duration::new(root, 3_000_000)), until: None }, Vec::new()))
    else {
        panic!()
    };
    assert_eq!(none, None);
    assert_eq!(horizon.ticks_in(horizon.domain()).unwrap(), at.ticks_in(at.domain()).unwrap() + 3_000_000);
    // `until` keeps a deadline across waits: the reply's `horizon` is where it would stand.
    let deadline = TimePoint::new(horizon.domain(), horizon.ticks_in(horizon.domain()).unwrap() + 2_000_000);
    let Response::Waited { index: none, now: stood, horizon: echoed, .. } =
        ok(handle(&mut server, Request::WaitFor { kinds: vec![written()], from: next, within: None, until: Some(deadline) }, Vec::new()))
    else {
        panic!()
    };
    assert_eq!((none, stood, echoed), (None, deadline, deadline));
    assert_eq!(err(handle(&mut server, Request::WaitFor { kinds: vec![], from: 0, within: Some(Duration::new(root, 1)), until: Some(deadline) }, Vec::new())).kind, ErrorKind::Protocol);
    finish(&mut server);
}

#[test]
fn ea_12_durations_round_up() {
    let clocks = ClockRegistry::new();
    let root = clocks.allocate_id().unwrap();
    clocks.register(ClockDomain::root(root, Rational::new(3, 1).unwrap(), EpochRef::Arbitrary { set_by: "test".to_owned() })).unwrap();
    let at = TimePoint::new(root, 0);
    assert_eq!(ezsdr_server::ticks(&clocks, at, 1), Some(1), "a nanosecond on a 3 Hz clock is one tick, rounded up");
    assert_eq!(ezsdr_server::ticks(&clocks, at, 1_000_000_000), Some(3));
    assert_eq!(ezsdr_server::ticks(&clocks, at, 0), Some(0));
}

#[test]
fn ea_12_a_duration_counts_the_primary_root() {
    // EA-12 (spec 20, VF-2): `by` and `within` are the Kernel's `Duration` on the Session's
    // primary root, added to `now` without rounding; another domain and a negative count
    // are refused, and the Run does not move.
    let temp = TempDir::new("duration-root");
    let (mut server, t0) = connected(&temp.0);
    let elsewhere = Duration::new(ezsdr_kernel::id::ClockDomainId::local(999), 7);
    let error = err(handle(&mut server, Request::Advance { to: None, by: Some(elsewhere) }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::NotOnPrimaryRoot);
    assert_eq!(error.message, format!("EA-12: the duration counts ticks of {}, not of the primary root {}", elsewhere.domain(), t0.domain()));
    let backwards = Duration::new(t0.domain(), -1);
    assert_eq!(err(handle(&mut server, Request::WaitFor { kinds: vec![written()], from: 0, within: Some(backwards), until: None }, Vec::new())).kind, ErrorKind::Protocol);
    let error = err(handle(&mut server, Request::Advance { to: None, by: Some(Duration::new(t0.domain(), i64::MAX)) }, Vec::new()));
    assert_eq!((error.kind, error.message.as_str()), (ErrorKind::NotOnPrimaryRoot, "EA-12: the duration does not fit the Run's clock"));
    let Response::Advanced { now, .. } = ok(handle(&mut server, Request::Advance { to: None, by: Some(Duration::new(t0.domain(), 7)) }, Vec::new())) else { panic!() };
    assert_eq!(now, TimePoint::new(t0.domain(), t0.ticks_in(t0.domain()).unwrap() + 7));
    finish(&mut server);
}

#[test]
fn ea_08_a_runs_directory_that_is_not_utf_8_is_refused_with_its_name() {
    // A kept waveform's `file://` URI is the path as text and `read` opens that text, so the directory must be valid UTF-8 (EA-8, EA-13).
    use std::os::unix::ffi::OsStrExt;
    let temp = TempDir::new("runs-not-utf8");
    let runs = temp.0.join(std::ffi::OsStr::from_bytes(b"runs-\xff"));
    let mut server = Server::new(Config::new(runs.clone()));
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let error = err(handle(&mut server, Request::Connect { profile: None, initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.starts_with("EA-8: the runs directory ") && error.message.ends_with(" is not valid UTF-8") && error.message.contains("runs-"), "{}", error.message);
    assert!(!runs.exists(), "nothing was created");
}

#[test]
fn ea_08_a_directory_that_cannot_be_made_is_named() {
    // The runs directory is under a file, so it cannot be made: the error names it and stays an I/O error.
    let temp = TempDir::new("runs-under-a-file");
    let file = temp.0.join("file");
    std::fs::write(&file, b"").unwrap();
    let runs = file.join("runs");
    let mut server = Server::new(Config::new(runs.clone()));
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let error = err(handle(&mut server, Request::Connect { profile: None, initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Io);
    assert!(error.message.starts_with(&format!("EA-8: cannot create the directory {}: ", runs.display())), "{}", error.message);
}

#[test]
fn ea_08_a_session_directory_whose_canonical_path_is_not_utf_8_is_refused_and_not_left() {
    // The configured path is UTF-8 (a symlink), its target is not: the canonical Session directory would give URIs `read` cannot open. The directory made to find that out is removed.
    use std::os::unix::ffi::OsStrExt;
    let temp = TempDir::new("canonical-not-utf8");
    let real = temp.0.join(std::ffi::OsStr::from_bytes(b"real-\xff"));
    std::fs::create_dir(&real).unwrap();
    let link = temp.0.join("runs");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut server = Server::new(Config::new(link));
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let error = err(handle(&mut server, Request::Connect { profile: None, initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.starts_with("EA-8: the Session directory ") && error.message.ends_with(" is not valid UTF-8"), "{}", error.message);
    assert_eq!(std::fs::read_dir(&real).unwrap().count(), 0, "the directory made to check the path is removed");
}

#[test]
fn ea_13_a_deleted_artifact_file_is_an_io_error_and_the_session_continues() {
    let temp = TempDir::new("read-deleted");
    let (mut server, _) = connected(&temp.0);
    let (uri, _) = capture_uri(&mut server, 100);
    std::fs::remove_file(uri.strip_prefix("file://").unwrap()).unwrap();
    let handled = handle(&mut server, Request::Read { uri: uri.clone() }, Vec::new());
    assert!(matches!(&handled.body, Body::Bytes(bytes) if bytes.is_empty()), "an error carries no body");
    assert_eq!(err(handled).kind, ErrorKind::Io);
    let (_, _, events) = status(&mut server);
    assert!(events > 0, "the next request is served");
    finish(&mut server);
}

#[test]
fn ea_13_a_file_shorter_than_its_header_ends_the_session_with_its_manifest() {
    let temp = TempDir::new("read-short");
    let (mut server, _) = connected(&temp.0);
    let dir = server.dir().unwrap().to_path_buf();
    let (uri, _) = capture_uri(&mut server, 100);
    // `read` names the file's length (400); the file then ends inside the body.
    let handled = handle(&mut server, Request::Read { uri: uri.clone() }, Vec::new());
    assert!(matches!(&handled.body, Body::File { len: 400, .. }));
    std::fs::OpenOptions::new().write(true).open(uri.strip_prefix("file://").unwrap()).unwrap().set_len(300).unwrap();
    let mut output = Vec::new();
    let error = write_reply(&mut output, &handled).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
    let line_end = output.iter().position(|byte| *byte == b'\n').unwrap();
    let frame: ReplyFrame = serde_json::from_slice(&output[..line_end]).unwrap();
    assert_eq!((frame.body_bytes, output.len() - line_end - 1), (400, 300), "the header named 400 bytes and 300 were written");
    // `serve` returns this error, and the server's drop then writes the Manifest (EA-15).
    drop(server);
    assert_eq!(written_manifest(&dir).termination.reason, client_disconnect());
}

#[test]
fn ea_13_a_file_that_grew_is_sent_only_up_to_the_length_its_header_names() {
    let temp = TempDir::new("read-grown");
    let (mut server, _) = connected(&temp.0);
    let (uri, _) = capture_uri(&mut server, 100);
    let handled = handle(&mut server, Request::Read { uri: uri.clone() }, Vec::new());
    std::fs::OpenOptions::new().append(true).open(uri.strip_prefix("file://").unwrap()).unwrap().write_all(&[7; 5_000]).unwrap();
    let mut output = Vec::new();
    write_reply(&mut output, &handled).unwrap();
    let line_end = output.iter().position(|byte| *byte == b'\n').unwrap();
    assert_eq!(output.len() - line_end - 1, 400, "the frame names 400 bytes and no more follow");
    finish(&mut server);
}

#[test]
fn ea_13_read_serves_only_reported_artifacts() {
    let temp = TempDir::new("read");
    let (mut server, _) = connected(&temp.0);
    let (uri, _) = capture_uri(&mut server, 100);
    assert_eq!(read(&mut server, &uri).len(), 400);
    let manifest = format!("file://{}", server.dir().unwrap().join("manifest.json").display());
    for uri in [manifest, "file:///etc/hosts".to_owned(), uri.replace(".sigmf-data", ".sigmf-meta"), format!("{uri}/../x"), format!("{uri}x")] {
        let error = err(handle(&mut server, Request::Read { uri: uri.clone() }, Vec::new()));
        assert_eq!(error.kind, ErrorKind::NotFound, "{uri}");
    }
    finish(&mut server);
}

// ---------------------------------------------------------------- #128: the Run's event bound reaches the replies

/// A Mock Session connected with `ezsdr.events` at `bound` and the given extra environment sections (RS-34a).
fn bounded_session(dir: &Path, bound: u64, extra: &[(&str, serde_json::Value)]) -> Server {
    let mut profile = ezsdr_server::default_profile(&dir.join("captures").to_string_lossy());
    profile["environment"]["ezsdr.events"] = json!({ "delivered_per_source_kind": bound });
    for (name, value) in extra {
        profile["environment"][*name] = value.clone();
    }
    let mut server = greeted(dir);
    connect_profile(&mut server, profile, rx0()).expect("the bound is valid");
    server
}

/// The refusal a reply carries, as the payload it names the Action by.
fn refusal_payload(refused: &[ezsdr_kernel::event::Event]) -> ezsdr_radio::payloads::CommandRejectedPayload {
    assert_eq!(refused.len(), 1, "{refused:?}");
    serde_json::from_value(refused[0].payload.clone()).unwrap()
}

#[test]
fn ea_13_read_serves_every_capture_past_the_bound() {
    // S4: at N = 1 three captures of one recorder all return their artifact and `read` serves each: a capture's announcement is the answer to its request, so the bound never cuts it.
    let temp = TempDir::new("read-past-bound");
    let mut server = bounded_session(&temp.0, 1, &[]);
    let uris: Vec<String> = (0..3).map(|_| capture_uri(&mut server, 100).0).collect();
    assert_eq!(uris.iter().collect::<std::collections::BTreeSet<_>>().len(), 3, "three artifacts: {uris:?}");
    for uri in &uris {
        assert_eq!(read(&mut server, uri).len(), 400, "{uri}");
    }
    finish(&mut server);
}

#[test]
fn ea_11_a_refusal_past_the_bound_is_in_the_submit_reply() {
    // S5: at N = 1 every refused value is still in its own submit reply, naming its own Action: a refusal of a Session's Action is an answer and is never cut.
    let temp = TempDir::new("refused-past-bound");
    let mut server = bounded_session(&temp.0, 1, &[]);
    for hz in [1.1e9, 1.2e9, 1.3e9] {
        let (entry, refused) = submitted(&mut server, set("radio.rx.c0.frequency_hz", Value::num(hz).unwrap()));
        assert_eq!(refusal_payload(&refused).action, Some(dispatched_of(&entry)[0]), "{hz}");
    }
    finish(&mut server);
}

/// Four `rx_overflow` faults a Run apart enough that each is reported on its own block (the x3xx restart gap is 140 ms, so 1, 300, 600 and 900 ms).
fn spaced_overflows() -> serde_json::Value {
    json!([1, 300, 600, 900].map(|ms: u64| json!({ "at_ns": ms * 1_000_000, "fault": "rx_overflow", "target": "radio" })))
}

fn overflow_rows(manifest: &Manifest) -> Vec<(u64, u64, u64)> {
    manifest.events.counters.iter().filter(|row| row.kind.as_str() == ezsdr_radio::kinds::RX_OVERFLOW && row.count > 0).map(|row| (row.count, row.dropped, row.omitted)).collect()
}

#[test]
fn ea_12_the_reply_index_is_the_delivered_length_past_the_bound() {
    // S9, R7c: N = 2 delivers two of four overflows and the notice; no reply counts an omitted body, and `Events{from: k}` serves the entry at index k of `Events{from: 0}`.
    let temp = TempDir::new("reply-index");
    let mut server = bounded_session(&temp.0, 2, &[("sim.faults", spaced_overflows())]);
    let (now, rate, _) = status(&mut server);
    let Response::Advanced { events: advanced, .. } = ok(handle(&mut server, Request::Advance { to: None, by: Some(seconds(now, rate, 1)) }, Vec::new())) else { panic!() };
    let Response::Events { events, next } = ok(handle(&mut server, Request::Events { from: 0 }, Vec::new())) else { panic!() };
    assert_eq!(status(&mut server).2, events.len(), "Status counts the delivered list");
    assert_eq!((advanced, next), (events.len(), events.len()), "Advanced and Events end at the delivered length");
    let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(kinds.iter().filter(|kind| **kind == ezsdr_radio::kinds::RX_OVERFLOW).count(), 2, "{kinds:?}");
    assert_eq!(kinds.iter().filter(|kind| **kind == "ezsdr.EVENTS_OMITTED").count(), 1, "{kinds:?}");
    for (k, event) in events.iter().enumerate() {
        let Response::Events { events: tail, next: end } = ok(handle(&mut server, Request::Events { from: k }, Vec::new())) else { panic!() };
        assert_eq!((&tail[0], tail.len(), end), (event, events.len() - k, next), "from {k}");
    }
    let (manifest, _) = finish(&mut server);
    assert_eq!(overflow_rows(&manifest), [(4, 0, 2)]);
}

#[test]
fn ea_12_an_events_request_past_the_end_answers_with_the_end() {
    // W4: `from` past the delivered length gives no events and `next` at the end, not at `from`. (That every reply takes its suffix and end from one `events_with_end` is a review check, plan §7.3.)
    let temp = TempDir::new("events-past-the-end");
    let (mut server, _) = connected(&temp.0);
    capture_uri(&mut server, 100);
    let (_, _, length) = status(&mut server);
    assert!(length >= 1, "the capture was announced");
    let Response::Events { events, next } = ok(handle(&mut server, Request::Events { from: length + 10 }, Vec::new())) else { panic!() };
    assert_eq!((events.len(), next), (0, length));
    finish(&mut server);
}

#[test]
fn ea_14_a_child_manifest_that_cannot_be_written_is_still_returned() {
    let temp = TempDir::new("child-write");
    let (mut server, _) = connected(&temp.0);
    let dir = server.dir().unwrap().to_path_buf();
    std::fs::create_dir(dir.join("child-0.manifest.json")).unwrap();
    let Response::Ran { entry, manifest: Some(child), path: None } = ok(run_child(&mut server, receive_spec(1_000), None, Some(10_000_000))) else { panic!() };
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }));
    let artifact = child.artifacts.values().flatten().find(|artifact| artifact.id.as_str() == "rec").unwrap();
    assert_eq!(read(&mut server, &artifact.uri).len(), 4_000, "its artifacts are still readable");
    let (parent, _) = finish(&mut server);
    assert_eq!(parent.action_log.len(), 1);
}

#[test]
fn ea_14_run_child() {
    let temp = TempDir::new("child");
    let (mut server, now) = connected(&temp.0);
    // The derived profile: the Session's without `feed`, which a Spec Run refuses (SB-22g).
    let Response::Ran { entry, manifest: Some(child), .. } = ok(run_child(&mut server, receive_spec(1_000), None, Some(10_000_000))) else { panic!() };
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }));
    assert_eq!(child.termination.reason, Termination::Stopped { cause: StopCause::Client {} }, "{:?}", child.termination.reason);
    let artifact = child.artifacts.values().flatten().find(|artifact| artifact.id.as_str() == "rec").unwrap();
    assert_eq!(artifact.size_bytes, 4_000);
    assert_eq!(read(&mut server, &artifact.uri).len(), 4_000, "a child's artifact is readable");
    let Response::Status { now: after, .. } = ok(handle(&mut server, Request::Status {}, Vec::new())) else { panic!() };
    assert_eq!(after, now, "the Session stood still while its child ran");

    // A Spec that schedules its own stop needs no duration.
    let mut stopping = receive_spec(1_000);
    stopping["schedule"] = json!([{ "at": { "clock": "radio", "offset_ticks": 5_000 }, "action": { "kind": "stop" } }]);
    let Response::Ran { manifest: Some(stopped), .. } = ok(run_child(&mut server, stopping, None, None)) else { panic!() };
    assert_eq!(stopped.termination.reason, Termination::Completed {});

    // Neither: refused before the Kernel sees it (and before it could run forever).
    let refused = err(run_child(&mut server, receive_spec(1_000), None, None));
    assert_eq!(refused.kind, ErrorKind::Refused);
    assert!(refused.message.starts_with("EA-14: a child Run needs duration_ns or a scheduled Stop"));

    let mut elsewhere = for_child_run(&ezsdr_server::default_profile(&server.dir().unwrap().to_string_lossy()));
    elsewhere["bindings"]["radio"]["selector"]["id"] = json!("another");
    let Response::Ran { entry, manifest: None, path: None } = ok(run_child(&mut server, receive_spec(1_000), Some(elsewhere), Some(10_000_000))) else { panic!() };
    let Outcome::Rejected { violations } = entry.outcome else { panic!() };
    assert_eq!(violations[0].check, Namespace::parse("ezsdr.run_child").unwrap());

    let (manifest, _) = finish(&mut server);
    assert_eq!(manifest.run.children.len(), 2);
}

#[test]
fn ea_15_finish_and_disconnect() {
    let temp = TempDir::new("finish");
    let (frames, exit) = serve_bytes(&temp.0, format!("{HELLO}{{\"request\":{{\"op\":\"connect\"}}}}\n{{\"request\":{{\"op\":\"finish\"}}}}\n{{\"request\":{{\"op\":\"status\"}}}}\n").into_bytes());
    assert_eq!(exit, Exit::Replied);
    assert_eq!(frames.len(), 3, "nothing is read after finish");
    assert!(matches!(frames[2].0.reply, Reply::Result(Response::Finished { .. })));

    let (frames, exit) = serve_bytes(&temp.0, format!("{HELLO}{{\"request\":{{\"op\":\"connect\"}}}}\n").into_bytes());
    assert_eq!(exit, Exit::EndOfInput);
    let Reply::Result(Response::Connected { dir, .. }) = &frames[1].0.reply else { panic!() };
    let written: Manifest = serde_json::from_str(&std::fs::read_to_string(Path::new(dir).join("manifest.json")).unwrap()).unwrap();
    assert_eq!(written.termination.reason, Termination::Stopped { cause: StopCause::ClientDisconnect {} });
}

#[test]
fn ea_07_list_stages_prints_the_table() {
    // EA-7, CH-13: `--list-stages` prints the stage table, one line per entry, and exits without reading its input.
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_ezsdr-server"))
        .arg("--list-stages")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().expect("stdin is piped");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("--list-stages did not exit while its stdin stayed open");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let mut stdout = String::new();
    child.stdout.take().unwrap().read_to_string(&mut stdout).unwrap();
    let mut stderr = String::new();
    child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    assert_eq!(stdout, "gain_table\t-\tstage\niq_imbalance\t-\tstage\ndc_offset\t-\tstage\npa_table\t-\tstage\nfir\t-\tstage\ndc_notch\t-\tstage\n", "stdout lists the built-in stages");
    assert_eq!(stderr, "", "stdout alone carries the table");
    assert!(status.success(), "--list-stages status: {status}");
    drop(stdin);
}

fn no_fail_stop() -> ! {
    panic!("--list-stages never reaches the fail-stop")
}

#[test]
fn ea_07_list_stages_refuses_a_repeated_id() {
    // EA-7: a table with a repeated id is refused before anything is listed, with status 2.
    let args = vec!["--list-stages".to_owned()].into_iter();
    let code = ezsdr_server::run_process("ezsdr-test", args, Vec::new(), vec![stage_impl("test.twice"), stage_impl("test.twice")], no_fail_stop);
    assert_eq!(format!("{code:?}"), format!("{:?}", std::process::ExitCode::from(2)), "a repeated id exits 2");
    let args = vec!["--list-stages".to_owned()].into_iter();
    let code = ezsdr_server::run_process("ezsdr-test", args, Vec::new(), vec![stage_impl("test.once")], no_fail_stop);
    assert_eq!(format!("{code:?}"), format!("{:?}", std::process::ExitCode::SUCCESS), "one id lists and exits 0");
}

#[test]
fn ea_binary_speaks_the_protocol() {
    let temp = TempDir::new("binary");
    let mut child =
        std::process::Command::new(env!("CARGO_BIN_EXE_ezsdr-server")).arg("--runs-dir").arg(&temp.0).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |request: &str| {
        stdin.write_all(request.as_bytes()).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        let frame: ReplyFrame = serde_json::from_str(&line).unwrap();
        frame.reply
    };
    assert!(matches!(ask(HELLO), Reply::Result(Response::Hello { protocol: 2, .. })));
    assert!(matches!(ask("{\"request\":{\"op\":\"connect\"}}\n"), Reply::Result(Response::Connected { .. })));
    let Reply::Result(Response::Finished { path: Some(path), .. }) = ask("{\"request\":{\"op\":\"finish\"}}\n") else { panic!() };
    assert!(Path::new(&path).starts_with(temp.0.canonicalize().unwrap()));
    assert!(child.wait().unwrap().success());
}

#[test]
fn rs_38_the_shipped_server_s_manifest_names_the_build() {
    // RS-38: the program, its version and, in this repository's checkout, the commit and whether the sources differ from it; nothing of them outside one.
    let temp = TempDir::new("build");
    let mut child =
        std::process::Command::new(env!("CARGO_BIN_EXE_ezsdr-server")).arg("--runs-dir").arg(&temp.0).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let requests = format!("{HELLO}{{\"request\":{{\"op\":\"connect\"}}}}\n{{\"request\":{{\"op\":\"finish\"}}}}\n");
    // The input stays open until the replies are read: its end would end the Session first (EA-15).
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(requests.as_bytes()).unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map(|line| serde_json::from_str::<ReplyFrame>(&line.unwrap()).unwrap().reply);
    let Some(Reply::Result(Response::Finished { manifest, .. })) = lines.nth(2) else { panic!("no Manifest") };
    assert!(child.wait().unwrap().success());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git").arg("--no-optional-locks").arg("-C").arg(&root).args(args).output().ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim_end().to_owned())
    };
    let revision = root.join(".git").exists().then(|| git(&["rev-parse", "HEAD"])).flatten();
    let modified = revision.as_ref().map(|_| !git(&["status", "--porcelain", "--", "crates", "Cargo.toml", "Cargo.lock"]).unwrap().is_empty());
    let build = manifest.run.build.expect("a server records its build");
    assert_eq!((build.program.as_str(), build.version.as_str()), ("ezsdr-server", env!("CARGO_PKG_VERSION")));
    assert_eq!((build.revision, build.modified), (revision, modified));
    // A server embedded without `run_process` gives none.
    let (mut embedded, _) = connected(&temp.0);
    assert_eq!(finish(&mut embedded).0.run.build, None);
}

#[test]
fn ea_05_a_request_that_does_not_decode_costs_only_itself() {
    // The header is framed before the request is decoded, so an unknown field, an unknown
    // request or a malformed Kernel document is a `protocol` error and the Session goes on
    // (Review H, P1-1); its body is consumed with it.
    let temp = TempDir::new("undecodable");
    let requests = [
        HELLO.to_owned(),
        "{\"request\":{\"op\":\"connect\"}}\n".to_owned(),
        "{\"request\":{\"op\":\"status\"},\"extra\":1}\n".to_owned(),
        "{\"request\":{\"op\":\"nope\"},\"body_bytes\":3}\nabc".to_owned(),
        "{\"request\":{\"op\":\"submit\",\"action\":{\"kind\":\"set_paramter\"}}}\n".to_owned(),
        "{\"request\":{\"op\":\"status\"}}\n".to_owned(),
        "{\"request\":{\"op\":\"finish\"}}\n".to_owned(),
    ];
    let (frames, exit) = serve_bytes(&temp.0, requests.concat().into_bytes());
    assert_eq!(exit, Exit::Replied);
    for frame in &frames[2..5] {
        let error = error_of(&frame.0);
        assert_eq!(error.kind, ErrorKind::Protocol);
        assert!(error.message.starts_with("EA-2: not a request frame"), "{}", error.message);
    }
    assert!(matches!(frames[5].0.reply, Reply::Result(Response::Status { .. })));
    let Reply::Result(Response::Finished { manifest, .. }) = &frames[6].0.reply else { panic!() };
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
}

#[test]
fn ea_15_every_exit_writes_the_manifest() {
    // Dropping a server with a live Session — an unwritable reply, a panic — finishes it
    // and writes its Manifest (Review H, P0-4).
    let temp = TempDir::new("dropped");
    let (server, _) = connected(&temp.0);
    let dir = server.dir().unwrap().to_path_buf();
    drop(server);
    let written: Manifest = serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(written.termination.reason, Termination::Stopped { cause: StopCause::ClientDisconnect {} });

    // A reader that stops after a few kilobytes: a reply cannot be written, and the
    // Manifest still is.
    struct Closing(usize);
    impl Write for Closing {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.0 < bytes.len() {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            self.0 -= bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let runs = TempDir::new("closed");
    let input = format!("{HELLO}{{\"request\":{{\"op\":\"connect\"}}}}\n{}", "{\"request\":{\"op\":\"status\"}}\n".repeat(50)).into_bytes();
    assert!(serve(Cursor::new(input), Closing(8_000), config(&runs.0)).is_err());
    let session = std::fs::read_dir(&runs.0).unwrap().next().unwrap().unwrap().path();
    let written: Manifest = serde_json::from_str(&std::fs::read_to_string(session.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(written.termination.reason, Termination::Stopped { cause: StopCause::ClientDisconnect {} });
    let mut greeted = Server::new(config(&runs.0));
    ok(handle(&mut greeted, Request::Hello { protocol: 2 }, Vec::new()));
    ok(handle(&mut greeted, Request::Connect { profile: None, initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    let dir = greeted.dir().unwrap().to_path_buf();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _held = greeted;
        panic!("a panic while the Session is live");
    }));
    assert!(result.is_err());
    assert!(dir.join("manifest.json").exists(), "the unwinding server wrote its Manifest");
}

#[test]
fn ea_10_a_run_that_ends_on_its_way_to_t0_writes_its_manifest() {
    let temp = TempDir::new("lost-at-start");
    let mut profile = ezsdr_server::default_profile(&temp.0.join("captures").to_string_lossy());
    profile["environment"]["sim.faults"] = json!([{ "at_ns": 0, "fault": "device_lost", "target": "radio" }]);
    let mut server = greeted(&temp.0);
    let handled = handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
    assert!(handled.exit);
    let error = err(handled);
    assert_eq!(error.kind, ErrorKind::Ended);
    let written: Manifest = serde_json::from_str(&std::fs::read_to_string(server.dir().unwrap().join("manifest.json")).unwrap()).unwrap();
    assert_eq!(Some(written.termination.reason), error.termination);
}

#[test]
fn ea_14_refusals_before_a_child_runs() {
    let temp = TempDir::new("child-refusals");
    let (mut server, _) = connected(&temp.0);
    let refuse = |server: &mut Server, spec: serde_json::Value, inputs: Vec<u64>, duration_ns: Option<u64>, body: Vec<u8>| {
        err(handle(server, Request::RunChild { spec, profile: None, inputs, duration_ns }, body))
    };
    // Sizes that overflow, or do not add up, are refused and change nothing (Review H, P0-3).
    let overflow = refuse(&mut server, receive_spec(10), vec![u64::MAX, 1], Some(1_000_000), Vec::new());
    assert_eq!((overflow.kind, overflow.message.as_str()), (ErrorKind::Protocol, "EA-14: the inputs' sizes do not add up to the body"));
    assert_eq!(refuse(&mut server, receive_spec(10), vec![3], Some(1_000_000), vec![0; 4]).kind, ErrorKind::Protocol);
    // A targeted Stop does not end a Run: without a duration it is refused (KC-33).
    let mut targeted = receive_spec(10);
    targeted["schedule"] = json!([{ "at": { "clock": "radio", "offset_ticks": 5_000 }, "action": { "kind": "stop", "target": { "kind": "resource", "resource": "radio", "path": "tx/s0" } } }]);
    assert!(refuse(&mut server, targeted, Vec::new(), None, Vec::new()).message.starts_with("EA-14: a child Run needs duration_ns"));
    // A duration that does not fit the child's clock (Review H, P2-3).
    assert_eq!(refuse(&mut server, receive_spec(10), Vec::new(), Some(u64::MAX), Vec::new()).message, "EA-14: duration_ns does not fit the child's clock");
    // Half the tick range is the bound: 5·10^18 ns on a nanosecond root is over it (Review I, P2-4).
    // First with a spec the child cannot compile: past the bound the check must refuse before the child is built, so an admitted duration
    // fails here with another message instead of running 5·10^18 ns.
    assert_eq!(refuse(&mut server, json!({}), Vec::new(), Some(5_000_000_000_000_000_000), Vec::new()).message, "EA-14: duration_ns does not fit the child's clock");
    assert_eq!(refuse(&mut server, receive_spec(10), Vec::new(), Some(5_000_000_000_000_000_000), Vec::new()).message, "EA-14: duration_ns does not fit the child's clock");
    let (manifest, _) = finish(&mut server);
    assert!(manifest.action_log.is_empty(), "no refused request reached the log");
}

#[test]
fn ea_15_a_manifest_that_cannot_be_written_is_still_returned() {
    let temp = TempDir::new("unwritable");
    let (mut server, _) = connected(&temp.0);
    let dir = server.dir().unwrap().to_path_buf();
    let mut permissions = std::fs::metadata(&dir).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&dir, permissions.clone()).unwrap();
    let handled = handle(&mut server, Request::Finish {}, Vec::new());
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&dir, permissions).unwrap();
    assert!(handled.exit);
    let Response::Finished { manifest, path } = ok(handled) else { panic!() };
    assert_eq!(path, None, "the write failed (Review I, P2-7)");
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
}

// ---------------------------------------------------------------- Phase 7 (VE-5, VE-6)

/// A Session profile on one USRP whose binding is also the Authority (VE-5, UR-6).
fn uhd_profile(dir: &Path) -> serde_json::Value {
    json!({
        "version": 1,
        "bindings": {
            "radio": {
                "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
                "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
                "selector": {
                    "args": ["addr=192.0.2.1"],
                    "rx": ["0:A:ubx:0", "0:B:ubx:0"],
                    "tx": ["0:A:ubx:0", "0:B:ubx:0"]
                }
            },
            "rec": {
                "module": { "id": "ezsdr.sink.capture", "version": { "major": 1, "minor": 2, "patch": 0 } },
                "selector": { "dir": dir.to_string_lossy() },
                "feed": { "port": { "component": "radio", "port": "rx0" }, "policy": "drop_oldest", "capacity": 64 }
            }
        },
        "authority": "radio",
        "placements": { "links": [{
            "link": { "id": "ezsdr.link.host", "version": { "major": 1, "minor": 0, "patch": 0 } },
            "from": { "component": "radio", "port": "rx0" },
            "to": { "component": "rec", "port": "in" }
        }] },
        "environment": {
            "ezsdr.time": { "class": "hardware", "start_lead_ns": 2_000_000_000u64 },
            "radio.rf_envelope": { "allowed_bands": [{ "lo_hz": 999_000_000.0, "hi_hz": 1_001_000_000.0 }], "max_gain_db": 0.0, "tx_enabled": [true] }
        }
    })
}

/// A server whose devices are `FakeDevice`s, counting the opens (VE-5; GZ-9).
fn fake_server(dir: &Path) -> (Server, Arc<AtomicU64>) {
    let opened = Arc::new(AtomicU64::new(0));
    let count = opened.clone();
    let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, ..FakeConfig::default() })) as Arc<dyn Device>)
    });
    let mut server = Server::new(Config { open_device: Some(open), ..config(dir) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    (server, opened)
}

fn fake_session(dir: &Path) -> (Server, Arc<AtomicU64>) {
    fake_session_with(dir, rx0())
}

fn fake_session_with(dir: &Path, initial: Initial) -> (Server, Arc<AtomicU64>) {
    let (mut server, opened) = fake_server(dir);
    let Response::Connected { .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(uhd_profile(dir)), initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    (server, opened)
}

/// A server whose devices are `FakeDevice`s, recording every argument its opener receives (UR-5): a test reads what the binding handed `open`.
fn recording_server(dir: &Path) -> (Server, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let open: ezsdr_server::OpenDevice = Arc::new(move |args: &str| {
        record.lock().unwrap().push(args.to_owned());
        Ok(Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, ..FakeConfig::default() })) as Arc<dyn Device>)
    });
    let mut server = Server::new(Config { open_device: Some(open), ..config(dir) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    (server, seen)
}

#[test]
fn ur_12_a_sim_section_refuses_a_usrp_connect_and_run_before_any_open() {
    let temp = TempDir::new("ur12-sim-named");
    let mut profile = uhd_profile(&temp.0);
    profile["environment"]["sim.seed"] = json!(0);
    let run = Request::Run { spec: receive_spec(10), profile: Some(ezsdr_server::without_feeds(&profile)), inputs: Vec::new(), duration_ns: Some(1_000_000) };
    let connect = Request::Connect { profile: Some(profile), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None };
    for request in [connect, run] {
        let (mut server, opened) = fake_server(&temp.0);
        let text = format!("{:?}", handle(&mut server, request, Vec::new()).reply);
        assert!(text.contains("EA-7: radio: ") && text.contains("UR-12: `sim.seed` has no effect on a real radio; remove it"), "{text}");
        assert_eq!(opened.load(Ordering::SeqCst), 0, "no device was opened");
    }
}

#[test]
fn ur_41_a_transmit_stream_without_the_envelope_refuses_a_usrp_connect_and_run_before_any_open() {
    let temp = TempDir::new("ur41-no-envelope");
    let mut profile = uhd_profile(&temp.0);
    profile["environment"].as_object_mut().unwrap().remove("radio.rf_envelope");
    let mut spec = receive_spec(10);
    spec["resources"]["radio"]["requires"]["radio.tx.c0.stream"] = json!({ "kind": "eq", "value": 0 });
    let run = Request::Run { spec, profile: Some(ezsdr_server::without_feeds(&profile)), inputs: Vec::new(), duration_ns: Some(1_000_000) };
    let connect = Request::Connect { profile: Some(profile.clone()), initial: loopback(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None };
    for request in [connect, run] {
        let (mut server, opened) = fake_server(&temp.0);
        let text = format!("{:?}", handle(&mut server, request, Vec::new()).reply);
        assert!(text.contains("EA-7: radio: ") && text.contains("UR-41: a transmit channel of a real radio needs the section radio.rf_envelope"), "{text}");
        assert_eq!(opened.load(Ordering::SeqCst), 0, "no device was opened");
    }
    // A simulated Session's child that names the radio opens none either.
    let (mut server, opened) = fake_server(&temp.0);
    ok(handle(&mut server, Request::Connect { profile: None, initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    let mut spec = receive_spec(10);
    spec["resources"]["radio"]["requires"]["radio.tx.c0.stream"] = json!({ "kind": "eq", "value": 0 });
    let child = Request::RunChild { spec, profile: Some(ezsdr_server::without_feeds(&profile)), inputs: Vec::new(), duration_ns: Some(1_000_000) };
    let text = format!("{:?}", handle(&mut server, child, Vec::new()).reply);
    assert!(text.contains("UR-41: "), "{text}");
    assert_eq!(opened.load(Ordering::SeqCst), 0, "no device was opened");
    // Nor does a child whose Spec does not parse, with the envelope or without.
    for named in [profile.clone(), uhd_profile(&temp.0)] {
        let child = Request::RunChild { spec: json!({}), profile: Some(ezsdr_server::without_feeds(&named)), inputs: Vec::new(), duration_ns: Some(1_000_000) };
        assert_eq!(err(handle(&mut server, child, Vec::new())).kind, ErrorKind::Refused);
        assert_eq!(opened.load(Ordering::SeqCst), 0, "no device was opened");
    }
    // Receive only needs none.
    let (mut server, opened) = fake_server(&temp.0);
    let reply = handle(&mut server, Request::Connect { profile: Some(profile), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()).reply;
    assert!(matches!(reply, Reply::Result(Response::Connected { .. })), "{reply:?}");
    assert_eq!(opened.load(Ordering::SeqCst), 1);
}

fn status(server: &mut Server) -> (TimePoint, Rational, usize) {
    let Response::Status { now, root_rate, events, .. } = ok(handle(server, Request::Status {}, Vec::new())) else { panic!() };
    (now, root_rate, events)
}

/// `s` seconds as a `Duration` on the primary root, counted from its `root_rate` (EA-12).
fn seconds(now: TimePoint, rate: Rational, s: u64) -> Duration {
    Duration::new(now.domain(), (s * rate.num()).div_ceil(rate.den()) as i64)
}

/// Captures `n` samples at `at` and returns the written artifact (EA-17).
fn capture_at(server: &mut Server, n: i64, at: TimePoint) -> ezsdr_kernel::manifest::ArtifactRef {
    let (now, rate, events) = status(server);
    let SessionAction::Vocabulary { ns, verb, target, params, .. } = capture(n) else { unreachable!() };
    let entry = submit(server, SessionAction::Vocabulary { ns, verb, target, at: Some(at), params }, Vec::new());
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
    let within = seconds(now, rate, 3);
    let Response::Waited { event: Some(event), .. } = ok(handle(server, Request::WaitFor { kinds: vec![written()], from: events, within: Some(within), until: None }, Vec::new())) else {
        panic!("no capture")
    };
    serde_json::from_value::<ezsdr_sink::CaptureWrittenPayload>(event.payload).unwrap().artifact
}

/// The instant on the primary root of an artifact's first sample (TM-13d).
fn first_on_root(manifest: &Manifest, artifact: &ezsdr_kernel::manifest::ArtifactRef) -> i64 {
    let map = &artifact.continuity[0];
    let clock = manifest.clocks.sample_clocks.iter().find(|record| record.domain == map.domain).expect("the capture's SampleClock");
    assert_eq!(clock.root_ticks_per_tick.den(), 1);
    clock.origin.ticks_in(clock.origin.domain()).unwrap() + map.first.ticks_in(map.first.domain()).unwrap() * clock.root_ticks_per_tick.num() as i64
}

fn complex(bytes: &[u8]) -> Vec<(f32, f32)> {
    bytes.chunks_exact(8).map(|b| (f32::from_le_bytes(b[..4].try_into().unwrap()), f32::from_le_bytes(b[4..].try_into().unwrap()))).collect()
}

#[test]
fn ea_12_a_duration_is_whole_root_ticks() {
    // EA-12 (spec 20, VF-2): on the FakeDevice's 200 MHz root a `Duration` counts root
    // ticks, not nanoseconds: 2 000 000 000 ticks are 10 s, so a wait that returns at once
    // has its horizon at least 1 000 000 000 ticks after its `now` (as nanoseconds, 400 000 000).
    let temp = TempDir::new("duration-ticks");
    let (mut server, _) = fake_server(&temp.0);
    let Response::Connected { now, root_rate, .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(uhd_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    assert_eq!(root_rate, Rational::new(200_000_000, 1).unwrap());
    let (at, _, _) = status(&mut server);
    capture_at(&mut server, 100, TimePoint::new(at.domain(), at.ticks_in(at.domain()).unwrap() + 20_000_000));
    let within = Duration::new(now.domain(), 2_000_000_000);
    let Response::Waited { index: Some(_), now, horizon, .. } = ok(handle(&mut server, Request::WaitFor { kinds: vec![written()], from: 0, within: Some(within), until: None }, Vec::new())) else {
        panic!("the capture was delivered")
    };
    assert!(horizon.ticks_in(horizon.domain()).unwrap() - now.ticks_in(now.domain()).unwrap() >= 1_000_000_000, "horizon {horizon}, now {now}");
    finish(&mut server);
}

#[test]
fn ea_07_a_uhd_profile_without_the_feature_is_refused() {
    let temp = TempDir::new("uhd-refused");
    let mut server = greeted(&temp.0);
    let error = err(handle(&mut server, Request::Connect { profile: Some(uhd_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Refused);
    if cfg!(feature = "uhd") {
        // UHD's own refusal: nothing answers at TEST-NET-1.
        assert!(error.message.starts_with("EA-7: radio: uhd_usrp_make: "), "{}", error.message);
    } else {
        assert_eq!(error.message, "EA-7: ezsdr.radio.uhd: this server was built without UHD; rebuild ezsdr-server with --features uhd");
    }
}

#[test]
fn ea_07_a_session_on_the_fake_device() {
    let temp = TempDir::new("uhd-session");
    let (mut server, opened) = fake_session_with(&temp.0, loopback());
    assert_eq!(opened.load(Ordering::SeqCst), 1);
    let wave: Vec<u8> = ramp(1_000);
    assert!(matches!(submit(&mut server, repeat(), wave.clone()).outcome, Outcome::Admitted { .. }));
    let (now, _, _) = status(&mut server);
    // The repeat starts within a restart lead (50 ms); a capture 100 ms ahead is inside it.
    let artifact = capture_at(&mut server, 3_000, TimePoint::new(now.domain(), now.ticks_in(now.domain()).unwrap() + 20_000_000));
    let captured = complex(&read(&mut server, &artifact.uri));
    let sent = complex(&wave);
    assert_eq!(captured.len(), 3_000);
    // The fake loops transmit to receive sample for sample (UR-33): the waveform, repeated.
    let offset = (0..1_000).find(|k| captured[0] == sent[*k]).expect("the capture holds the waveform");
    for (index, sample) in captured.iter().enumerate() {
        assert_eq!(*sample, sent[(offset + index) % 1_000], "captured sample {index}");
    }
    let (manifest, _) = finish(&mut server);
    assert_eq!(manifest.run.execution_class, Some(ezsdr_kernel::module_api::ExecutionClass::Hardware));
}

#[test]
fn ea_07_the_uhd_authority_takes_the_binding_s_sources() {
    // UR-6, UR-7: the server builds the Authority with the binding's sources; the time
    // source sets the device's time at the next PPS (Review L, L13).
    use ezsdr_kernel::time::EpochRef;
    let set_by = "ezsdr.radio.uhd.set_time_next_pps:addr=192.0.2.1".to_owned();
    for (clock_source, epoch) in [("external", EpochRef::Pps { set_by: set_by.clone() }), ("internal", EpochRef::Arbitrary { set_by: set_by.clone() })] {
        let temp = TempDir::new("uhd-sources");
        let device = Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, ..FakeConfig::default() }));
        let held = device.clone();
        let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| Ok(held.clone() as Arc<dyn Device>));
        let mut server = Server::new(Config { open_device: Some(open), ..config(&temp.0) });
        ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
        let mut profile = uhd_profile(&temp.0);
        profile["bindings"]["radio"]["selector"]["time_source"] = json!(["external"]);
        profile["bindings"]["radio"]["selector"]["clock_source"] = json!([clock_source]);
        // UR-6 accepts the Authority's own root, a PPS root only with a locked clock, and
        // `connected` names its epoch (EA-10).
        let Response::Connected { root_epoch, .. } =
            ok(handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
        else {
            panic!()
        };
        assert_eq!(root_epoch, epoch, "{clock_source}");
        let calls = device.calls();
        assert!(calls.iter().any(|c| *c == format!("set_sources {clock_source} external")), "{calls:?}");
        assert!(calls.iter().any(|c| c == "set_time_next_pps 0"), "the time is set at one PPS edge: {calls:?}");
        assert!(!calls.iter().any(|c| c.contains("unknown_pps")), "{calls:?}");
        // The radio is built before the Authority here: its `time_check` rows are written once the Authority exists (UR-30).
        let (manifest, _) = finish(&mut server);
        let usrp = EventSource::Node { node: ResourceId::parse("usrp").unwrap() };
        let rows = manifest.section(&usrp, "ezsdr.radio.uhd.device").expect("the UHD device section");
        assert_eq!(rows[0]["time_check"]["method"], "next_pps", "{rows}");
    }
}

#[test]
fn ur_06_the_provider_and_the_authority_share_one_bundle() {
    // UR-4, UR-6: one `Bundle` per open, shared by the Provider and the Authority. Two
    // `Bundle`s over one leaf would each keep their own `marked`/`counts`, so a loss marked
    // through one would not be seen by the other.
    let temp = TempDir::new("uhd-one-bundle");
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, ..FakeConfig::default() }));
    let held = device.clone();
    let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| Ok(held.clone() as Arc<dyn Device>));
    let mut server = Server::new(Config { open_device: Some(open), ..config(&temp.0) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let Response::Connected { .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(uhd_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    // The test's `device`, the opener's `held`, and the one `Bundle`'s leaf entry: 3.
    assert_eq!(Arc::strong_count(&device), 3, "one Bundle holds the leaf: a second Bundle over it (one per consumer instead of one per open) would raise this");
    finish(&mut server);
}

#[test]
fn ea_07_the_device_is_released_when_the_session_ends() {
    // D-1 (ezsdr-radio-uhd's design-notes §15): once the Session has ended no thread holds
    // the device — no Provider thread and no `uhd-clock` — so the server's exit, on the
    // thread that served it, cannot race UHD's static teardown with a device call or the
    // device's free.
    let temp = TempDir::new("uhd-released");
    let made = Arc::new(std::sync::Mutex::new(std::sync::Weak::<FakeDevice>::new()));
    let keep = made.clone();
    let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| {
        let device = Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, ..FakeConfig::default() }));
        *keep.lock().unwrap() = Arc::downgrade(&device);
        Ok(device as Arc<dyn Device>)
    });
    let mut server = Server::new(Config { open_device: Some(open), ..config(&temp.0) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    ok(handle(&mut server, Request::Connect { profile: Some(uhd_profile(&temp.0)), initial: loopback(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert!(matches!(submit(&mut server, repeat(), ramp(1_000)).outcome, Outcome::Admitted { .. }));
    finish(&mut server);
    assert!(made.lock().unwrap().upgrade().is_none(), "a thread still holds the device after the Session ended");
}

/// A server whose `n`th open (0-based) gives a device whose reference does not lock,
/// for each `n` in `unlocked`; counts the opens.
fn unlocking_server(dir: &Path, unlocked: &'static [u64]) -> (Server, Arc<AtomicU64>) {
    let opened = Arc::new(AtomicU64::new(0));
    let count = opened.clone();
    let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| {
        let n = count.fetch_add(1, Ordering::SeqCst);
        let faults = if unlocked.contains(&n) { vec![ezsdr_radio_uhd::FakeFault::ReferenceDoesNotLock] } else { Vec::new() };
        Ok(Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, faults, ..FakeConfig::default() })) as Arc<dyn Device>)
    });
    let mut server = Server::new(Config { open_device: Some(open), ..config(dir) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    (server, opened)
}

const UNLOCKED: &str = "EA-7: radio: UR-7: the reference clock did not lock to its internal source within UHD's 30 s; connecting again usually succeeds (";

#[test]
fn ea_07_a_reference_that_does_not_lock_refuses_the_connect_with_its_reason() {
    // UR-7 (ezsdr-radio-uhd's design-notes §18): opened again once, and the second open's
    // reference does not lock either: the client is told so.
    let temp = TempDir::new("uhd-unlocked");
    let (mut server, opened) = unlocking_server(&temp.0, &[0, 1]);
    let error = err(handle(&mut server, Request::Connect { profile: Some(uhd_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.starts_with(UNLOCKED) && error.message.contains("succeeds (device 0: "), "{}", error.message);
    assert_eq!(opened.load(Ordering::SeqCst), 2);
}

#[test]
fn ea_07_a_fake_without_a_pps_is_refused_with_the_ur_7_text_and_not_reopened() {
    // UR-7d: the time cannot be set at one PPS edge (no PPS reaches the device): Connect is refused with UR-7's text, and the device is not opened again (the reopen is for a reference
    // that did not lock, `REFERENCE_DID_NOT_LOCK`, and nothing else).
    let temp = TempDir::new("uhd-no-pps");
    let opened = Arc::new(AtomicU64::new(0));
    let count = opened.clone();
    let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, faults: vec![ezsdr_radio_uhd::FakeFault::NoPps], ..FakeConfig::default() })) as Arc<dyn Device>)
    });
    let mut server = Server::new(Config { open_device: Some(open), ..config(&temp.0) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let mut profile = uhd_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["time_source"] = json!(["external"]);
    let error = err(handle(&mut server, Request::Connect { profile: Some(profile), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Refused);
    assert_eq!(error.message, "EA-7: radio: UR-7: the devices did not take one PPS edge after 3 attempts: no PPS edge on device 0 within 1100 ms");
    assert_eq!(opened.load(Ordering::SeqCst), 1, "no reopen");
}

#[test]
fn ea_07_the_reopen_with_an_external_pps_carries_the_replacement_s_time_check() {
    // UR-7, UR-30: the first open's reference does not lock, the replacement's does and its time is set at one PPS edge: the Manifest has the reopen and a `time_check` of the one-edge procedure. (It cannot tell the replacement's record from the first open's: the Authority is built on a thread that does not drive the clock, so the attempts of neither can be pinned.)
    let temp = TempDir::new("uhd-reopen-pps");
    let (mut server, opened) = unlocking_server(&temp.0, &[0]);
    let mut profile = uhd_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["time_source"] = json!(["external"]);
    let Response::Connected { .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(profile), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    assert_eq!(opened.load(Ordering::SeqCst), 2);
    let (manifest, _) = finish(&mut server);
    let usrp = EventSource::Node { node: ResourceId::parse("usrp").unwrap() };
    let timing = manifest.section(&usrp, "ezsdr.radio.uhd.timing").expect("the UHD timing section");
    assert!(timing.as_array().unwrap().iter().any(|r| r["what"] == "reopened_on_unlock"), "{timing}");
    let rows = manifest.section(&usrp, "ezsdr.radio.uhd.device").expect("the UHD device section");
    assert_eq!(rows[0]["time_check"]["method"], "next_pps", "the one-edge procedure's record: {rows}");
}

#[test]
fn ea_07_a_connect_refused_before_prepare_still_records_the_time_check() {
    // UR-30: the Run ends at Validate or Plan, so the UHD fragment's `prepare` and `cleanup` never run; the Manifest written by the server still has the time check.
    let temp = TempDir::new("uhd-before-prepare");
    let (mut server, _opened) = fake_server(&temp.0);
    let mut profile = uhd_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["time_source"] = json!(["external"]);
    let initial = Some(BTreeMap::from([("radio".to_owned(), ResourceInit { rx: vec![StreamInit { sample_rate: Some(1.0e9), ..numbered(0, &[0]) }], tx: Vec::new() })]));
    let handled = handle(&mut server, Request::Connect { profile: Some(profile), initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
    let error = err(handled);
    assert_eq!(error.kind, ErrorKind::Ended, "{}", error.message);
    assert!(matches!(&error.termination, Some(Termination::Failed { stage: Stage::Validate | Stage::Plan, .. })), "refused before any prepare: {:?}", error.termination);
    let written: Manifest = serde_json::from_str(&std::fs::read_to_string(server.dir().unwrap().join("manifest.json")).unwrap()).unwrap();
    let usrp = EventSource::Node { node: ResourceId::parse("usrp").unwrap() };
    let rows = written.section(&usrp, "ezsdr.radio.uhd.device").expect("the UHD device section");
    assert_eq!(rows[0]["time_check"]["method"], "next_pps", "{rows}");
}

#[test]
fn ea_10_an_unconfirmed_open_flush_ends_connect_at_arm() {
    // UR-13, UR-22: three unconfirmed open flushes refuse Connect at `arm`: the reply is `ended` with the stage and the reason, and the Manifest is written.
    let temp = TempDir::new("uhd-open-flush");
    let open: ezsdr_server::OpenDevice = Arc::new(|_args: &str| {
        Ok(Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, faults: vec![ezsdr_radio_uhd::FakeFault::DropBurstAck], ..FakeConfig::default() })) as Arc<dyn Device>)
    });
    let mut server = Server::new(Config { open_device: Some(open), ..config(&temp.0) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let handled = handle(&mut server, Request::Connect { profile: Some(uhd_profile(&temp.0)), initial: loopback(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new());
    assert!(handled.exit);
    let error = err(handled);
    assert_eq!(error.kind, ErrorKind::Ended);
    let Some(Termination::Failed { stage: Stage::Arm, reason }) = &error.termination else { panic!("{:?}", error.termination) };
    assert!(reason.contains("UR-13: the open flush (UR-22) was not confirmed after 3 attempts"), "{reason}");
    let written: Manifest = serde_json::from_str(&std::fs::read_to_string(server.dir().unwrap().join("manifest.json")).unwrap()).unwrap();
    assert!(matches!(written.termination.reason, Termination::Failed { stage: Stage::Arm, .. }));
}

#[test]
fn ea_07_a_reference_that_locks_on_the_reopen_connects() {
    // UR-7's reopen: the first open's reference does not lock, the second's does; the
    // Session runs, and its Manifest records the reopen with the first error.
    let temp = TempDir::new("uhd-reopened");
    let (mut server, opened) = unlocking_server(&temp.0, &[0]);
    let Response::Connected { .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(uhd_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    assert_eq!(opened.load(Ordering::SeqCst), 2);
    let (manifest, _) = finish(&mut server);
    let usrp = EventSource::Node { node: ResourceId::parse("usrp").unwrap() };
    let timing = manifest.section(&usrp, "ezsdr.radio.uhd.timing").expect("the UHD timing section");
    let reopened = timing.as_array().unwrap().iter().find(|r| r["what"] == "reopened_on_unlock").unwrap_or_else(|| panic!("{timing}"));
    assert!(reopened["first_error"].as_str().unwrap().starts_with("UR-7: the reference clock did not lock"), "{reopened}");
}

#[test]
fn ea_07_the_reopen_of_one_device_is_not_a_second_binding() {
    // UR-7, UR-5: the reopen is a new handle of the same physical device — the same serial
    // — taken after the first `UhdRadio` was dropped, so the one-live-instance rule does
    // not refuse it; an instance whose registration outlived it would.
    let temp = TempDir::new("uhd-reopen-serial");
    let opened = Arc::new(AtomicU64::new(0));
    let count = opened.clone();
    let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| {
        let n = count.fetch_add(1, Ordering::SeqCst);
        let faults = if n == 0 { vec![ezsdr_radio_uhd::FakeFault::ReferenceDoesNotLock] } else { Vec::new() };
        Ok(Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, serial: "REOPEN5".to_owned(), faults, ..FakeConfig::default() })) as Arc<dyn Device>)
    });
    let mut server = Server::new(Config { open_device: Some(open), ..config(&temp.0) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let Response::Connected { .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(uhd_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    assert_eq!(opened.load(Ordering::SeqCst), 2);
    let (manifest, _) = finish(&mut server);
    let usrp = EventSource::Node { node: ResourceId::parse("usrp").unwrap() };
    let timing = manifest.section(&usrp, "ezsdr.radio.uhd.timing").expect("the UHD timing section");
    assert!(timing.as_array().unwrap().iter().any(|r| r["what"] == "reopened_on_unlock"), "{timing}");
}

#[test]
fn ea_07_the_reopen_can_be_switched_off() {
    // UR-7's reopen is the binding's to refuse: `reopen_on_unlock: false` refuses at the
    // first open's failure.
    let temp = TempDir::new("uhd-no-reopen");
    let (mut server, opened) = unlocking_server(&temp.0, &[0]);
    let mut profile = uhd_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["reopen_on_unlock"] = json!(false);
    let error = err(handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert!(error.message.starts_with(UNLOCKED), "{}", error.message);
    assert_eq!(opened.load(Ordering::SeqCst), 1);
}

#[test]
fn ea_07_a_bad_record_rows_per_kind_is_refused_with_the_ur_5_text_before_the_device_opens() {
    // UR-5, UR-30: the binding's `record_rows_per_kind` is an Int in 1..=100000; the refusal is the UR-5 selector's, through the catalogue's `EA-7: <name>: ` prefix
    // like any other selector refusal (no new Python error class: it arrives as `connect`'s refusal), and it comes before the device opens.
    for value in [json!(0), json!(100_001), json!("1000"), json!(1.5)] {
        let temp = TempDir::new("uhd-record-rows");
        let (mut server, opened) = fake_server(&temp.0);
        let mut profile = uhd_profile(&temp.0);
        profile["bindings"]["radio"]["selector"]["record_rows_per_kind"] = value.clone();
        let error = err(handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
        assert_eq!(error.kind, ErrorKind::Refused, "{value}");
        assert_eq!(error.message, "EA-7: radio: Rejected: UR-5: selector `record_rows_per_kind` must be an Int in 1..=100000", "{value}");
        assert_eq!(opened.load(Ordering::SeqCst), 0, "{value}: refused before the device opens");
    }
}

#[test]
fn ea_07_a_bad_tx_booked_bytes_is_refused_with_the_ur_5_text_before_the_device_opens() {
    // S14' (RM-41, UR-5): the binding's `tx_booked_bytes` is an Int >= 1; the refusal is the UR-5 selector's, before the device opens, like `record_rows_per_kind`'s.
    for value in [json!(0), json!(-1), json!("1"), json!(1.5)] {
        let temp = TempDir::new("uhd-tx-booked");
        let (mut server, opened) = fake_server(&temp.0);
        let mut profile = uhd_profile(&temp.0);
        profile["bindings"]["radio"]["selector"]["tx_booked_bytes"] = value.clone();
        let error = err(handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
        assert_eq!(error.kind, ErrorKind::Refused, "{value}");
        assert_eq!(error.message, "EA-7: radio: Rejected: UR-5: selector `tx_booked_bytes` must be an Int >= 1", "{value}");
        assert_eq!(opened.load(Ordering::SeqCst), 0, "{value}: refused before the device opens");
    }
}

#[test]
fn ea_07_a_lost_device_ends_the_session_with_its_manifest() {
    // Review S, TG-S3 (F4): a device lost during a Session stops the Run by Policy; Finish
    // still returns the Manifest and writes it, and the device was marked lost first.
    let temp = TempDir::new("uhd-lost");
    let device = Arc::new(FakeDevice::new(FakeConfig {
        clock: ezsdr_radio_uhd::ClockMode::Manual,
        faults: vec![ezsdr_radio_uhd::FakeFault::Lost(std::time::Duration::from_millis(3_000))],
        ..FakeConfig::default()
    }));
    let held = device.clone();
    let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| Ok(held.clone() as Arc<dyn Device>));
    let mut server = Server::new(Config { open_device: Some(open), ..config(&temp.0) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let Response::Connected { .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(uhd_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    let lost = EventKind::parse(EventKind::DEVICE_LOST).unwrap();
    let (now, rate, _) = status(&mut server);
    let _ = handle(&mut server, Request::WaitFor { kinds: vec![lost], from: 0, within: Some(seconds(now, rate, 5)), until: None }, Vec::new());
    let (manifest, path) = finish(&mut server);
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Policy { event: EventKind::parse(EventKind::DEVICE_LOST).unwrap() } });
    assert!(Path::new(&path).exists(), "{path}");
    assert!(device.calls().iter().any(|c| c == "mark_lost"), "{:?}", device.calls());
}

#[test]
fn ea_07_two_uhd_bindings_are_refused() {
    let temp = TempDir::new("uhd-two");
    let (mut server, opened) = fake_server(&temp.0);
    let mut profile = uhd_profile(&temp.0);
    profile["bindings"]["second"] = profile["bindings"]["radio"].clone();
    let error = err(handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Refused);
    assert_eq!(error.message, "EA-7: one ezsdr.radio.uhd binding per Run in this server");
    assert_eq!(opened.load(Ordering::SeqCst), 0, "refused before any device opens");
}

#[test]
fn ur_05_a_string_args_is_refused_with_the_list_form() {
    // UR-5 (EA-7): the binding's `args` is a list, one element per device; a string is refused before any device opens, showing the list to write.
    let temp = TempDir::new("uhd-string-args");
    let (mut server, seen) = recording_server(&temp.0);
    let mut profile = uhd_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["args"] = json!("type=fake-rig");
    let error = err(handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Refused);
    assert_eq!(error.message, "EA-7: radio: Rejected: UR-5: selector `args` is a list with one element per device; write [\"type=fake-rig\"] instead of the string");
    assert!(seen.lock().unwrap().is_empty(), "refused before the device opens: {:?}", seen.lock().unwrap());
}

#[test]
fn ur_05_a_one_entry_list_connects_as_today() {
    // UR-5: a one-element `args` connects, and the opener receives the element's string, sources explicit (UR-4) — not the list text — once; the Manifest's device section keeps its shape.
    let temp = TempDir::new("uhd-one-entry");
    let (mut server, seen) = recording_server(&temp.0);
    let mut profile = uhd_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["args"] = json!(["type=fake-rig"]);
    let Response::Connected { root_epoch, .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(profile), initial: loopback(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    assert!(matches!(root_epoch, EpochRef::Arbitrary { .. }), "the root epoch keeps its form: {root_epoch:?}");
    assert_eq!(seen.lock().unwrap().as_slice(), ["type=fake-rig,clock_source=internal,time_source=internal"], "the opener receives the element's string with both sources explicit, once");
    assert!(matches!(submit(&mut server, repeat(), ramp(1_000)).outcome, Outcome::Admitted { .. }));
    let (manifest, _) = finish(&mut server);
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }), "{:?}", manifest.termination.reason);
    let usrp = EventSource::Node { node: ResourceId::parse("usrp").unwrap() };
    assert_eq!(manifest.section(&usrp, "ezsdr.radio.uhd.device").expect("the device section")[0]["args"], json!("type=fake-rig"), "the Manifest records the element's string");
}

#[test]
fn ur_05_a_source_key_inside_an_element_is_refused() {
    // UR-5: the sources are the selector's per-device lists, never a key inside UHD's device string; the element is split on `,` and each part on its
    // first `=`, the key trimmed, and trailing digits (UHD's per-board index) dropped for the match. The refusal names the key as written (the first
    // one, when the element holds both) and points at the list without the digits.
    let temp = TempDir::new("uhd-source-in-element");
    for (element, written, base) in [
        ("clock_source=external", "clock_source", "clock_source"),
        ("time_source=gpsdo", "time_source", "time_source"),
        ("type=fake-rig,clock_source=internal", "clock_source", "clock_source"),
        ("type=fake-rig , time_source = external", "time_source", "time_source"),
        ("type=fake-rig,clock_source0=external", "clock_source0", "clock_source"),
        ("type=fake-rig,time_source1=external", "time_source1", "time_source"),
    ] {
        let (mut server, seen) = recording_server(&temp.0);
        let mut profile = uhd_profile(&temp.0);
        profile["bindings"]["radio"]["selector"]["args"] = json!([element]);
        let error = err(handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
        assert_eq!(error.kind, ErrorKind::Refused, "{element}");
        let expected = format!(
            "EA-7: radio: Rejected: UR-5: selector `args` element 0 sets `{written}`; give the sources in the selector's per-device `clock_source` and `time_source` lists, such as `\"{base}\": [\"external\"]`"
        );
        assert_eq!(error.message, expected, "{element}");
        assert!(seen.lock().unwrap().is_empty(), "{element}: refused before the device opens");
    }
    // One key of an element with both is named, and only one.
    let (mut server, seen) = recording_server(&temp.0);
    let mut profile = uhd_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["args"] = json!(["type=fake-rig,time_source=internal,clock_source=external"]);
    let error = err(handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Refused);
    let named = ["clock_source", "time_source"].into_iter().filter(|key| error.message.contains(&format!("sets `{key}`"))).count();
    assert_eq!(named, 1, "{}", error.message);
    assert!(error.message.contains("per-device `clock_source` and `time_source` lists"), "{}", error.message);
    assert!(seen.lock().unwrap().is_empty(), "refused before the device opens");
}

#[test]
fn ur_05_args_that_name_no_device_or_many_are_refused_before_the_open() {
    // UR-5: `args` is a non-empty list of strings; every other shape is refused pure, before any device opens.
    let temp = TempDir::new("uhd-args-list");
    let cases = [
        (json!([]), "UR-5: selector `args` is empty; it lists one UHD device string per device"),
        (json!([1]), "UR-5: selector `args` must be a list of strings; element 0 is not a string"),
        (json!({ "a": "b" }), "UR-5: selector `args` must be a list of strings, one element per device"),
        (
            json!(["a", "b"]),
            "UR-5: device 1's `clock_source` is `internal`; a device after the first must be `external` for both sources, so that it shares device 0's reference and PPS. Devices that do not share them belong in separate Sessions",
        ),
    ];
    for (args, reason) in cases {
        let (mut server, seen) = recording_server(&temp.0);
        let mut profile = uhd_profile(&temp.0);
        profile["bindings"]["radio"]["selector"]["args"] = args.clone();
        let error = err(handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
        assert_eq!(error.kind, ErrorKind::Refused, "{args}");
        assert_eq!(error.message, format!("EA-7: radio: Rejected: {reason}"), "{args}");
        assert!(seen.lock().unwrap().is_empty(), "{args}: refused before the device opens");
    }
    // A list of lists cannot even be a selector value: a Kernel `Value` is one level (SB-4), so the profile's own parse refuses it, before the Module is asked.
    // This refusal does not name the key (`args`): the Kernel parse comes first.
    let (mut server, seen) = recording_server(&temp.0);
    let mut profile = uhd_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["args"] = json!([["x"]]);
    let error = err(handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.starts_with("SB-21:"), "{}", error.message);
    assert!(seen.lock().unwrap().is_empty(), "refused before the device opens: {:?}", seen.lock().unwrap());
}

#[test]
fn ur_05_a_source_list_is_a_list_of_the_args_length() {
    // UR-5: one source per device; the length check comes before the values' (the twin's unit test has the whole table).
    let temp = TempDir::new("uhd-source-length");
    let (mut server, seen) = recording_server(&temp.0);
    let mut profile = uhd_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["clock_source"] = json!(["external", "external"]);
    let error = err(handle(&mut server, Request::Connect { profile: Some(profile), initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Refused);
    assert_eq!(error.message, "EA-7: radio: Rejected: UR-5: selector `clock_source` has 2 elements but `args` has 1; one source per device");
    assert!(seen.lock().unwrap().is_empty(), "refused before the device opens: {:?}", seen.lock().unwrap());
}

// ---------------------------------------------------------------- Phase 8b (EA-7, UR-4, UR-5: a binding of several devices)

/// The scripted pair of USRPs of the server's several-device path (EA-7, UR-4, UR-5): hint `addr=a0` finds serial `S0` and opens a `FakeDevice` of that serial, `addr=a1` `S1`; the
/// devices of one open pass share one manual `HostClock`, which a new pass (the open of `a0`) starts. `trace` has one line per call in call order: `find <hint>`, and `open
/// <args> (alive <n>)` with `n` the number of the devices opened before it that are still alive.
struct Pair {
    trace: Arc<Mutex<Vec<String>>>,
    leaves: Arc<Mutex<Vec<std::sync::Weak<FakeDevice>>>>,
    kept: Arc<Mutex<Vec<Arc<FakeDevice>>>>,
}

type Finder = fn(&str) -> Result<Vec<String>, String>;

/// How a [`Pair`] misbehaves, by open ordinal (0-based over the whole connect): a fault, a failing open, a serial other than the device's own.
struct PairScript {
    faults: Vec<(usize, ezsdr_radio_uhd::FakeFault)>,
    fail_open: Option<usize>,
    /// Whether that failing open answers `lost: true` (UR-5h).
    open_lost: bool,
    serials: Vec<(usize, &'static str)>,
    /// What the find answers a hint; `None` gives the server no finder.
    finder: Option<Finder>,
    /// Keep every opened device alive for the test to read its calls.
    keep: bool,
}

fn found_pair(hint: &str) -> Result<Vec<String>, String> {
    Ok(vec![format!("type=x300,serial=S{}", hint.chars().last().unwrap())])
}

fn script() -> PairScript {
    PairScript { faults: Vec::new(), fail_open: None, open_lost: false, serials: Vec::new(), finder: Some(found_pair), keep: false }
}

/// The live-serial registry is the process's (UR-5): the tests that open the pair's serials `S0` and `S1` take this one at a time.
fn alone() -> std::sync::MutexGuard<'static, ()> {
    static PAIRS: Mutex<()> = Mutex::new(());
    PAIRS.lock().unwrap_or_else(|e| e.into_inner())
}

fn pair_server(dir: &Path, script: PairScript) -> (Server, Pair) {
    let pair = Pair { trace: Arc::default(), leaves: Arc::default(), kept: Arc::default() };
    let (trace, leaves, kept) = (pair.trace.clone(), pair.leaves.clone(), pair.kept.clone());
    let host = Mutex::new(ezsdr_radio_uhd::HostClock::manual());
    let opened = AtomicU64::new(0);
    let PairScript { faults, fail_open, open_lost, serials, finder, keep } = script;
    let open: ezsdr_server::OpenDevice = Arc::new(move |args: &str| {
        let n = opened.fetch_add(1, Ordering::SeqCst) as usize;
        let alive = leaves.lock().unwrap().iter().filter(|leaf| leaf.upgrade().is_some()).count();
        trace.lock().unwrap().push(format!("open {args} (alive {alive})"));
        if fail_open == Some(n) {
            return Err(ezsdr_radio_uhd::DeviceError { lost: open_lost, ..ezsdr_radio_uhd::DeviceError::failed("boom") });
        }
        let device = args.strip_prefix("addr=a").and_then(|rest| rest.chars().next()).and_then(|c| c.to_digit(10)).map_or(0, |d| d as usize);
        let mut host = host.lock().unwrap();
        if device == 0 {
            *host = ezsdr_radio_uhd::HostClock::manual();
        }
        let serial = serials.iter().find(|(at, _)| *at == n).map_or(format!("S{device}"), |(_, serial)| (*serial).to_owned());
        let faults = faults.iter().filter(|(at, _)| *at == n).map(|(_, fault)| fault.clone()).collect();
        let fake = Arc::new(FakeDevice::on_clock(FakeConfig { serial, faults, ..FakeConfig::default() }, host.clone()));
        leaves.lock().unwrap().push(Arc::downgrade(&fake));
        if keep {
            kept.lock().unwrap().push(fake.clone());
        }
        Ok(fake as Arc<dyn Device>)
    });
    let find_trace = pair.trace.clone();
    let find_device = finder.map(|finder| -> ezsdr_server::FindDevice {
        Arc::new(move |hint: &str| {
            find_trace.lock().unwrap().push(format!("find {hint}"));
            finder(hint)
        })
    });
    let mut server = Server::new(Config { open_device: Some(open), find_device, ..config(dir) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    (server, pair)
}

impl Pair {
    fn trace(&self) -> Vec<String> {
        self.trace.lock().unwrap().clone()
    }

    fn opens(&self) -> usize {
        self.trace().iter().filter(|line| line.starts_with("open ")).count()
    }

    fn alive(&self) -> usize {
        self.leaves.lock().unwrap().iter().filter(|leaf| leaf.upgrade().is_some()).count()
    }
}

/// A chain of the pair: device 0 on its own reference, device 1 following it (UR-5); receive channel 0 on device 0 and 1 on device 1, transmit on device 0.
fn pair_profile(dir: &Path) -> serde_json::Value {
    let mut profile = uhd_profile(dir);
    let selector = &mut profile["bindings"]["radio"]["selector"];
    selector["args"] = json!(["addr=a0", "addr=a1"]);
    selector["clock_source"] = json!(["internal", "external"]);
    selector["time_source"] = json!(["internal", "external"]);
    selector["rx"] = json!(["0:A:ubx:0", "1:A:ubx:0"]);
    profile
}

/// `pair_profile` with its one device 0 (a one-device binding).
fn one_of_pair_profile(dir: &Path) -> serde_json::Value {
    let mut profile = pair_profile(dir);
    let selector = &mut profile["bindings"]["radio"]["selector"];
    selector["args"] = json!(["addr=a0"]);
    selector["clock_source"] = json!(["internal"]);
    selector["time_source"] = json!(["internal"]);
    selector["rx"] = json!(["0:A:ubx:0"]);
    profile
}

fn connect_refused(server: &mut Server, profile: serde_json::Value, initial: Initial) -> ProtocolError {
    err(handle(server, Request::Connect { profile: Some(profile), initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
}

const A0: &str = "open addr=a0,clock_source=internal,time_source=internal";
const A1: &str = "open addr=a1,clock_source=internal,time_source=internal";

#[test]
fn ea_07_two_devices_open_in_list_order_with_explicit_internal_sources() {
    let _alone = alone();
    // EA-7, UR-4, UR-5: with two devices each element is found first, in list order, then opened in list order with both sources explicit `internal` (no configuration-file default can
    // make the follower wait on a reference at its open); one Bundle of the two is the radio, whose Manifest names both.
    let temp = TempDir::new("pair-order");
    let (mut server, pair) = pair_server(&temp.0, script());
    let Response::Connected { .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(pair_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    assert_eq!(pair.trace(), ["find addr=a0", "find addr=a1", &format!("{A0} (alive 0)"), &format!("{A1} (alive 1)")]);
    let (manifest, _) = finish(&mut server);
    let usrp = EventSource::Node { node: ResourceId::parse("usrp").unwrap() };
    let rows = manifest.section(&usrp, "ezsdr.radio.uhd.device").expect("the device section");
    assert_eq!(rows.as_array().unwrap().iter().map(|row| row["args"].clone()).collect::<Vec<_>>(), [json!("addr=a0"), json!("addr=a1")], "{rows}");
}

#[test]
fn ea_07_a_follower_not_external_never_calls_the_open_hook_or_the_find() {
    let _alone = alone();
    // UR-5: a device after the first must be `external` for both sources; the refusal is the list's, pure, before the first find and the first open.
    for (clock, time, key, value) in [
        (["internal", "internal"], ["internal", "external"], "clock_source", "internal"),
        (["internal", "external"], ["internal", "gpsdo"], "time_source", "gpsdo"),
        (["external", "internal"], ["internal", "external"], "clock_source", "internal"),
    ] {
        let temp = TempDir::new("pair-follower");
        let (mut server, pair) = pair_server(&temp.0, script());
        let mut profile = pair_profile(&temp.0);
        profile["bindings"]["radio"]["selector"]["clock_source"] = json!(clock);
        profile["bindings"]["radio"]["selector"]["time_source"] = json!(time);
        let error = connect_refused(&mut server, profile, None);
        assert_eq!(error.kind, ErrorKind::Refused, "{clock:?} {time:?}");
        assert_eq!(
            error.message,
            format!(
                "EA-7: radio: Rejected: UR-5: device 1's `{key}` is `{value}`; a device after the first must be `external` for both sources, so that it shares device 0's reference and PPS. Devices that do not share them belong in separate Sessions"
            ),
            "{clock:?} {time:?}"
        );
        assert!(pair.trace().is_empty(), "{clock:?} {time:?}: {:?}", pair.trace());
    }
}

#[test]
fn ea_07_wrong_length_lists_are_refused_before_any_open() {
    let _alone = alone();
    // UR-5: each per-device list has one entry per element of `args` and a timekeeper is a device of the binding; the refusals are the parser's, pure, before the first find.
    let cases = [
        ("clock_source", json!(["internal"]), "UR-5: selector `clock_source` has 1 elements but `args` has 2; one source per device"),
        ("time_source", json!(["internal", "external", "external"]), "UR-5: selector `time_source` has 3 elements but `args` has 2; one source per device"),
    ];
    for (key, value, reason) in cases {
        let temp = TempDir::new("pair-lengths");
        let (mut server, pair) = pair_server(&temp.0, script());
        let mut profile = pair_profile(&temp.0);
        profile["bindings"]["radio"]["selector"][key] = value;
        let error = connect_refused(&mut server, profile, None);
        assert_eq!(error.kind, ErrorKind::Refused, "{key}");
        assert_eq!(error.message, format!("EA-7: radio: Rejected: {reason}"), "{key}");
        assert!(pair.trace().is_empty(), "{key}: {:?}", pair.trace());
    }
    let temp = TempDir::new("pair-timekeeper");
    let (mut server, pair) = pair_server(&temp.0, script());
    let mut profile = pair_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["rx"] = json!(["0:A:ubx:0", "2:A:ubx:0"]);
    let error = connect_refused(&mut server, profile, None);
    assert!(error.message.starts_with("EA-7: radio: Rejected: ") && error.message.contains("this binding has 2 device(s), numbered 0 to 1"), "{}", error.message);
    assert!(pair.trace().is_empty(), "{:?}", pair.trace());
}

#[test]
fn ea_07_an_identity_that_cannot_be_proved_is_refused_before_any_open() {
    let _alone = alone();
    // UR-5: with two devices a find that names no device, a device without a serial, a compound handle, a type other than `x300`, or two elements of one serial refuses before the first
    // open, naming the element; the first bad element refuses before the next is searched.
    let cases: [(Finder, &str, usize); 5] = [
        (|_| Ok(Vec::new()), "UR-5: `args` element 0 finds no device", 1),
        (|_| Ok(vec!["type=x300".to_owned()]), "UR-5: `args` element 0 finds a device with no serial", 1),
        (|_| Ok(vec!["type=x300,serial0=S0,serial1=S1".to_owned()]), "UR-5: `args` element 0 finds several motherboards in one handle; name one device per element", 1),
        (
            |hint| if hint.ends_with("a0") { found_pair(hint) } else { Ok(vec!["type=b200,serial=B1".to_owned()]) },
            "UR-5: `args` element 1 finds a `b200` device; ezsdr.radio.uhd drives X3xx motherboards",
            2,
        ),
        (|_| Ok(vec!["type=x300,serial=SAME".to_owned()]), "UR-5: `args` elements 0 and 1 name one device (serial SAME); each element names its own device", 2),
    ];
    for (finder, reason, finds) in cases {
        let temp = TempDir::new("pair-identity");
        let (mut server, pair) = pair_server(&temp.0, PairScript { finder: Some(finder), ..script() });
        let error = connect_refused(&mut server, pair_profile(&temp.0), None);
        assert_eq!(error.kind, ErrorKind::Refused, "{reason}");
        assert_eq!(error.message, format!("EA-7: radio: Rejected: {reason}"), "{reason}");
        assert_eq!(pair.trace().iter().filter(|line| line.starts_with("find ")).count(), finds, "{reason}: {:?}", pair.trace());
        assert_eq!(pair.opens(), 0, "{reason}: refused before the first open");
    }
}

#[test]
fn ea_07_a_live_radio_s_serial_is_refused_after_one_open_and_the_fake_is_dropped() {
    let _alone = alone();
    // UR-5: the device whose serial a live radio holds is refused by `from_binding` (the registry is the backstop after the opens; a duplicate within one binding is refused before
    // any open by `identify`): one open of the held device's element, the refusal naming the serial, the opened fake dropped; the same binding connects once the live radio is gone.
    let temp = TempDir::new("pair-live");
    let (mut first, _held) = pair_server(&temp.0, script());
    let Response::Connected { .. } =
        ok(handle(&mut first, Request::Connect { profile: Some(pair_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    let (mut second, probe) = pair_server(&temp.0, script());
    let error = connect_refused(&mut second, one_of_pair_profile(&temp.0), rx0());
    assert_eq!(error.kind, ErrorKind::Refused);
    assert_eq!(error.message, "EA-7: radio: Rejected: UR-5: the serial S0 is already bound by a live ezsdr.radio.uhd instance");
    assert_eq!(probe.opens(), 1);
    assert_eq!(probe.alive(), 0, "the opened device was dropped by the refusal");
    finish(&mut first);
    let Response::Connected { .. } =
        ok(handle(&mut second, Request::Connect { profile: Some(one_of_pair_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect after the first radio dropped")
    };
    finish(&mut second);
}

#[test]
fn ea_07_element_1_failing_to_open_names_device_1_and_releases_device_0() {
    let _alone = alone();
    // UR-5: an element that fails to open refuses the connect naming the device, and the devices opened before it are dropped (the release) before the refusal is returned;
    // nothing of the binding stays alive.
    let temp = TempDir::new("pair-open-fails");
    let (mut server, pair) = pair_server(&temp.0, PairScript { fail_open: Some(1), ..script() });
    let error = connect_refused(&mut server, pair_profile(&temp.0), rx0());
    assert_eq!(error.kind, ErrorKind::Refused);
    assert_eq!(error.message, "EA-7: radio: device 1: boom");
    assert_eq!(pair.opens(), 2);
    assert_eq!(pair.alive(), 0, "device 0 was released");
}

#[test]
fn ea_07_an_opened_device_must_be_the_found_one() {
    let _alone = alone();
    // UR-5: the serial of an opened device is the one its element's find named; one that is not (another device answered the address) is refused naming the device and both
    // serials, and the leaves are dropped.
    let temp = TempDir::new("pair-serial");
    let (mut server, pair) = pair_server(&temp.0, PairScript { serials: vec![(1, "S9")], ..script() });
    let error = connect_refused(&mut server, pair_profile(&temp.0), rx0());
    assert_eq!(error.kind, ErrorKind::Refused);
    assert_eq!(error.message, "EA-7: radio: Rejected: UR-5: device 1: the opened device's serial is S9 but the find named S1");
    assert_eq!(pair.opens(), 2);
    assert_eq!(pair.alive(), 0, "both leaves were released");
}

/// `pair_profile` over three devices: device 2 follows device 0 and no layout element names it (a reference-only source, UR-5h).
fn trio_profile(dir: &Path) -> serde_json::Value {
    let mut profile = pair_profile(dir);
    let selector = &mut profile["bindings"]["radio"]["selector"];
    selector["args"] = json!(["addr=a0", "addr=a1", "addr=a2"]);
    selector["clock_source"] = json!(["internal", "external", "external"]);
    selector["time_source"] = json!(["internal", "external", "external"]);
    profile
}

/// The `n`th open's device answers every call lost, its `serial()` first.
fn gone_at(n: usize) -> Vec<(usize, ezsdr_radio_uhd::FakeFault)> {
    vec![(n, ezsdr_radio_uhd::FakeFault::Lost(std::time::Duration::ZERO))]
}

/// A profile, the element whose step answers lost, and whether each opened device is marked.
type MarkCase = (fn(&Path) -> serde_json::Value, usize, &'static [bool]);

/// Connects `profile` on a pair server scripted by `script` (with `keep`), expecting a refusal: the refusal's text, the number of opens and whether each opened device is marked lost, in open order.
fn refused_marks(name: &str, profile: fn(&Path) -> serde_json::Value, script: PairScript) -> (String, usize, Vec<bool>) {
    let temp = TempDir::new(name);
    let (mut server, pair) = pair_server(&temp.0, PairScript { keep: true, ..script });
    let error = connect_refused(&mut server, profile(&temp.0), rx0());
    assert_eq!(error.kind, ErrorKind::Refused);
    let marked = pair.kept.lock().unwrap().iter().map(|device| device.marked_lost()).collect();
    (error.message, pair.opens(), marked)
}

#[test]
fn ur_05h_a_lost_serial_marks_every_device_opened() {
    let _alone = alone();
    // UR-5h, UR-29: element `at`'s `serial()` answers lost: every device opened, the failing one included, is marked, so a UhdDevice is kept; no later element opens; the text is unchanged.
    let cases: [MarkCase; 4] = [(pair_profile, 0, &[true]), (pair_profile, 1, &[true, true]), (trio_profile, 1, &[true, true]), (trio_profile, 2, &[true, true, true])];
    for (profile, at, want) in cases {
        let (message, opens, marked) = refused_marks("serial-lost", profile, PairScript { faults: gone_at(at), ..script() });
        assert_eq!(message, format!("EA-7: radio: device {at}: fake: the device is gone"), "lost serial at {at}");
        assert_eq!((opens, marked.as_slice()), (at + 1, want), "lost serial at {at}: opens, and each opened device marked");
    }
}

#[test]
fn ur_05h_a_lost_open_marks_every_device_opened_before_it() {
    let _alone = alone();
    // UR-5h, UR-29: element `at`'s open answers lost (no device exists for it): every device opened before it is marked; the text is unchanged.
    let cases: [MarkCase; 4] = [(pair_profile, 0, &[]), (pair_profile, 1, &[true]), (trio_profile, 1, &[true]), (trio_profile, 2, &[true, true])];
    for (profile, at, want) in cases {
        let (message, opens, marked) = refused_marks("open-lost", profile, PairScript { fail_open: Some(at), open_lost: true, ..script() });
        assert_eq!(message, format!("EA-7: radio: device {at}: boom"), "lost open at {at}");
        assert_eq!((opens, marked.as_slice()), (at + 1, want), "lost open at {at}: opens, and each opened device marked");
    }
}

#[test]
fn ur_05h_a_refusal_that_is_not_a_loss_marks_no_device() {
    let _alone = alone();
    // UR-5h: a failed open that is not a loss, and an opened device that is not the found one, mark nothing: the devices are released as before (the `ea_07_*` tests see them dropped).
    let (message, opens, marked) = refused_marks("open-fails", pair_profile, PairScript { fail_open: Some(1), ..script() });
    assert_eq!((message.as_str(), opens, marked.as_slice()), ("EA-7: radio: device 1: boom", 2, &[false][..]));
    let (message, opens, marked) = refused_marks("serial-other", trio_profile, PairScript { serials: vec![(1, "S9")], ..script() });
    assert_eq!((message.as_str(), opens, marked.as_slice()), ("EA-7: radio: Rejected: UR-5: device 1: the opened device's serial is S9 but the find named S1", 2, &[false, false][..]));
}

#[test]
fn ea_07_one_device_is_not_found() {
    let _alone = alone();
    // UR-5: with one device there is no find: a finder that would refuse is never called and the open proceeds; the opener receives the element with explicit sources.
    let temp = TempDir::new("pair-no-find-at-one");
    let (mut server, pair) = pair_server(&temp.0, PairScript { finder: Some(|_| Err("no search at one device".to_owned())), ..script() });
    let Response::Connected { .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(one_of_pair_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    assert_eq!(pair.trace(), [format!("{A0} (alive 0)")]);
    finish(&mut server);
}

#[test]
fn ea_07_the_find_is_skipped_only_by_a_test_embedding_without_a_finder() {
    let _alone = alone();
    // EA-7: an embedding that gives `open_device` and no `find_device` is an explicit fake-only bypass: two devices open with no find (and no serial check).
    let temp = TempDir::new("pair-no-finder");
    let (mut server, pair) = pair_server(&temp.0, PairScript { finder: None, serials: vec![(1, "S9")], ..script() });
    let Response::Connected { .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(pair_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    assert_eq!(pair.trace(), [format!("{A0} (alive 0)"), format!("{A1} (alive 1)")]);
    finish(&mut server);
}

#[cfg(not(feature = "uhd"))]
#[test]
fn ea_07_a_server_without_uhd_refuses_the_native_find_and_open_alike() {
    let _alone = alone();
    // EA-7: without the feature `uhd` the native find (two devices) and the native open (one) are refused with one text, after the lists' own checks.
    let temp = TempDir::new("pair-no-uhd");
    for profile in [one_of_pair_profile(&temp.0), pair_profile(&temp.0)] {
        let mut server = greeted(&temp.0);
        let error = connect_refused(&mut server, profile, rx0());
        assert_eq!(error.kind, ErrorKind::Refused);
        assert_eq!(error.message, "EA-7: ezsdr.radio.uhd: this server was built without UHD; rebuild ezsdr-server with --features uhd");
    }
}

const UNLOCKED_1: &str = "EA-7: radio: UR-7: the reference clock did not lock to its external source within UHD's 30 s; connecting again usually succeeds (device 1: ";

#[test]
fn ea_07_the_reference_failing_to_lock_on_device_1_reopens_the_whole_bundle_once() {
    let _alone = alone();
    // UR-7, UR-5: device 1's reference does not lock on the first pass; the whole radio is dropped and every element is found and opened again, in list order, with explicit
    // sources, the old pair dead before the first replacement opens (`alive 0` at its open); the Manifest records the reopen with the first error.
    let temp = TempDir::new("pair-reopen");
    let (mut server, pair) = pair_server(&temp.0, PairScript { faults: vec![(1, ezsdr_radio_uhd::FakeFault::ReferenceDoesNotLock)], ..script() });
    let Response::Connected { .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(pair_profile(&temp.0)), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    let a0 = format!("{A0} (alive 0)");
    let a1 = format!("{A1} (alive 1)");
    assert_eq!(pair.trace(), ["find addr=a0", "find addr=a1", &a0, &a1, "find addr=a0", "find addr=a1", &a0, &a1]);
    let (manifest, _) = finish(&mut server);
    let usrp = EventSource::Node { node: ResourceId::parse("usrp").unwrap() };
    let timing = manifest.section(&usrp, "ezsdr.radio.uhd.timing").expect("the UHD timing section");
    let reopened = timing.as_array().unwrap().iter().find(|r| r["what"] == "reopened_on_unlock").unwrap_or_else(|| panic!("{timing}"));
    assert!(reopened["first_error"].as_str().unwrap().starts_with("UR-7: the reference clock did not lock to its external source"), "{reopened}");
    assert!(reopened["first_error"].as_str().unwrap().contains("(device 1: "), "{reopened}");
}

#[test]
fn ea_07_the_reopen_finds_again_and_checks_the_serials_again() {
    let _alone = alone();
    // UR-5: the replacement pass is judged as the first: a device that answers its address with another serial on the second pass is refused by the serial check, naming the device.
    let temp = TempDir::new("pair-reopen-serial");
    let (mut server, pair) = pair_server(&temp.0, PairScript { faults: vec![(1, ezsdr_radio_uhd::FakeFault::ReferenceDoesNotLock)], serials: vec![(3, "S9")], ..script() });
    let error = connect_refused(&mut server, pair_profile(&temp.0), rx0());
    assert_eq!(error.message, "EA-7: radio: Rejected: UR-5: device 1: the opened device's serial is S9 but the find named S1");
    assert_eq!(pair.trace().iter().filter(|line| line.starts_with("find ")).count(), 4, "{:?}", pair.trace());
    assert_eq!(pair.opens(), 4);
    assert_eq!(pair.alive(), 0);
}

#[test]
fn ea_07_a_second_lock_failure_stands() {
    let _alone = alone();
    // UR-7: the reopen happens once: a reference that does not lock on the replacement either is refused with the device's reason, after four opens.
    let temp = TempDir::new("pair-second-failure");
    let faults = vec![(1, ezsdr_radio_uhd::FakeFault::ReferenceDoesNotLock), (3, ezsdr_radio_uhd::FakeFault::ReferenceDoesNotLock)];
    let (mut server, pair) = pair_server(&temp.0, PairScript { faults, ..script() });
    let error = connect_refused(&mut server, pair_profile(&temp.0), rx0());
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.starts_with(UNLOCKED_1), "{}", error.message);
    assert_eq!(pair.opens(), 4);
    assert_eq!(pair.alive(), 0);
}

#[test]
fn ea_07_a_layout_of_65_receive_channels_on_33_devices_is_refused_before_any_find_or_open() {
    // UR-5, RM-28: a direction holds at most 64 elements however many devices name them; the parser's refusal comes before the first find (33 devices, 65 receive elements).
    let _alone = alone();
    let temp = TempDir::new("pair-65");
    let (mut server, pair) = pair_server(&temp.0, script());
    let mut profile = pair_profile(&temp.0);
    let selector = &mut profile["bindings"]["radio"]["selector"];
    selector["args"] = json!((0..33).map(|i| format!("addr=a{i}")).collect::<Vec<_>>());
    selector["clock_source"] = json!((0..33).map(|i| if i == 0 { "internal" } else { "external" }).collect::<Vec<_>>());
    selector["time_source"] = selector["clock_source"].clone();
    selector["rx"] = json!((0..65).map(|c| format!("{}:{}:ubx:0", c / 2, if c % 2 == 0 { "A" } else { "B" })).collect::<Vec<_>>());
    let error = connect_refused(&mut server, profile, None);
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.starts_with("EA-7: radio: Rejected: UR-5: ") && error.message.contains("65"), "{}", error.message);
    assert!(pair.trace().is_empty(), "{:?}", pair.trace());
}

#[test]
fn ea_07_a_terminal_failure_on_the_second_pass_stands_with_its_own_reason() {
    // UR-7, UR-5i: the first pass's reference does not lock; on the replacement device 1 sees no PPS, which is another reason: refused with that one, after four opens, nothing left alive.
    let _alone = alone();
    let temp = TempDir::new("pair-second-terminal");
    let faults = vec![(1, ezsdr_radio_uhd::FakeFault::ReferenceDoesNotLock), (3, ezsdr_radio_uhd::FakeFault::NoPps)];
    let (mut server, pair) = pair_server(&temp.0, PairScript { faults, ..script() });
    let mut profile = pair_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["time_source"] = json!(["external", "external"]);
    let error = connect_refused(&mut server, profile, rx0());
    assert_eq!(error.kind, ErrorKind::Refused);
    assert_eq!(error.message, "EA-7: radio: UR-7: the devices did not take one PPS edge after 3 attempts: device 1: no PPS edge by the check (its last_pps stayed 0)");
    assert_eq!(pair.opens(), 4);
    assert_eq!(pair.alive(), 0);
}

#[test]
fn ea_07_no_reopen_after_a_terminal_failure_on_device_1() {
    let _alone = alone();
    // UR-7: only a reference that did not lock is opened again: device 1 seeing no PPS refuses with UR-7's text after one pass.
    let temp = TempDir::new("pair-terminal");
    let (mut server, pair) = pair_server(&temp.0, PairScript { faults: vec![(1, ezsdr_radio_uhd::FakeFault::NoPps)], ..script() });
    let mut profile = pair_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["time_source"] = json!(["external", "external"]);
    let error = connect_refused(&mut server, profile, rx0());
    assert_eq!(error.kind, ErrorKind::Refused);
    assert_eq!(error.message, "EA-7: radio: UR-7: the devices did not take one PPS edge after 3 attempts: device 1: no PPS edge by the check (its last_pps stayed 0)");
    assert_eq!(pair.opens(), 2, "no reopen");
    assert_eq!(pair.alive(), 0, "every device was released");
}

#[test]
fn ea_07_reopen_on_unlock_false_reopens_nothing_at_n_2() {
    let _alone = alone();
    // UR-7: `reopen_on_unlock: false` refuses at the first pass's failure, with two devices as with one.
    let temp = TempDir::new("pair-no-reopen");
    let (mut server, pair) = pair_server(&temp.0, PairScript { faults: vec![(1, ezsdr_radio_uhd::FakeFault::ReferenceDoesNotLock)], ..script() });
    let mut profile = pair_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["reopen_on_unlock"] = json!(false);
    let error = connect_refused(&mut server, profile, rx0());
    assert!(error.message.starts_with(UNLOCKED_1), "{}", error.message);
    assert_eq!(pair.opens(), 2);
    assert_eq!(pair.alive(), 0, "every device was released");
}

#[test]
fn ea_07_rm_39_is_refused_at_connect_with_initial() {
    let _alone = alone();
    // RM-39: an initial stream that holds a channel of each device fails the Run at Validate, naming the key, before any `apply` or stream open reaches a device.
    let temp = TempDir::new("pair-rm39");
    let (mut server, pair) = pair_server(&temp.0, PairScript { keep: true, ..script() });
    let initial = Some(BTreeMap::from([(
        "radio".to_owned(),
        ResourceInit { rx: vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0), ChannelRef::Number(1)], ..StreamInit::default() }], tx: Vec::new() },
    )]));
    let error = connect_refused(&mut server, pair_profile(&temp.0), initial);
    assert_eq!(error.kind, ErrorKind::Ended);
    let Some(Termination::Failed { stage: Stage::Validate, reason }) = &error.termination else { panic!("{:?}", error.termination) };
    assert!(reason.contains("radio.rx.c1.stream") && reason.contains("RM-39: rx stream s0 holds channel c0 of device 0 and channel c1 of device 1; a stream lives on one device"), "{reason}");
    let kept = pair.kept.lock().unwrap();
    assert_eq!(kept.len(), 2);
    for fake in kept.iter() {
        let calls = fake.calls();
        assert!(calls.iter().any(|call| call.starts_with("set_subdev_spec ")), "the radio was built on this device: {calls:?}");
        assert!(!calls.iter().any(|call| call.starts_with("apply ") || call.starts_with("rx_open ")), "{calls:?}");
    }
}

/// The default Mock profile over two X3xx devices: `devices: 2`, a receive layout on both and a recorder on each device's receive port. The shared list is removed (a one-entry list is refused with two devices, RM-28).
fn two_device_mock_profile(dir: &Path) -> serde_json::Value {
    let mut profile = ezsdr_server::default_profile(&dir.to_string_lossy());
    let selector = profile["bindings"]["radio"]["selector"].as_object_mut().unwrap();
    selector.remove("link_gbps");
    selector.insert("devices".to_owned(), json!(2));
    selector.insert("rx".to_owned(), json!(["0:A:ubx:0", "1:A:ubx:0"]));
    // A second recorder on receive port rx1: a stream with no link does not start (MR-7), so stream 1 runs only with one.
    let mut rec1 = profile["bindings"]["rec"].clone();
    rec1["selector"]["dir"] = json!(dir.join("rec1").to_string_lossy());
    rec1["feed"]["port"]["port"] = json!("rx1");
    profile["bindings"]["rec1"] = rec1;
    let mut link1 = profile["placements"]["links"][0].clone();
    link1["from"]["port"] = json!("rx1");
    link1["to"]["component"] = json!("rec1");
    profile["placements"]["links"].as_array_mut().unwrap().push(link1);
    profile
}

#[test]
fn ea_07_rm_39_is_refused_at_connect_with_initial_on_the_mock() {
    // EA-7d, RM-39: the Mock twin of the UHD test above: with `devices: 2` a stream that holds a channel of each device fails the Run at Validate, naming the key. With one device the element
    // `1:A:ubx:0` would be refused at assembly instead, so the Validate-stage reason also shows the count reached the parser.
    let temp = TempDir::new("mock-rm39");
    let mut server = greeted(&temp.0);
    let error = connect_refused(&mut server, two_device_mock_profile(&temp.0), init_of("radio", vec![numbered(0, &[0, 1])], Vec::new()));
    assert_eq!(error.kind, ErrorKind::Ended);
    let Some(Termination::Failed { stage: Stage::Validate, reason }) = &error.termination else { panic!("{:?}", error.termination) };
    assert!(reason.contains("radio.rx.c1.stream") && reason.contains("RM-39: rx stream s0 holds channel c0 of device 0 and channel c1 of device 1; a stream lives on one device"), "{reason}");
}

#[test]
fn ea_07_a_mock_with_two_devices_runs_a_session() {
    // MR-2, D-5: a Session on a Mock of two devices, one receive stream each, runs; its root is the simulation's `Arbitrary` epoch, the recorded profile holds the count and the layout, and the
    // Mock writes no `device` section (that is the UHD Module's, UR-30).
    let temp = TempDir::new("mock-two-devices");
    let mut server = greeted(&temp.0);
    let Response::Connected { now, root_epoch, effective, .. } = ok(handle(
        &mut server,
        Request::Connect {
            profile: Some(two_device_mock_profile(&temp.0)),
            initial: init_of("radio", vec![numbered(0, &[0]), numbered(1, &[1])], Vec::new()),
            session_spec: None,
            inputs: Vec::new(),
            capture_memory_bytes: None,
        },
        Vec::new(),
    )) else {
        panic!("connect")
    };
    assert_eq!(root_epoch, EpochRef::Arbitrary { set_by: "sim.run_start".to_owned() });
    // Both initial streams were applied: stream 0 holds c0 (device 0) and stream 1 holds c1 (device 1).
    assert_eq!(membership(&effective[&Ident::parse("radio").unwrap()], "rx"), vec![0, 1]);
    ok(handle(&mut server, Request::Advance { to: None, by: Some(Duration::new(now.domain(), 60_000_000)) }, Vec::new()));
    let (manifest, _) = finish(&mut server);
    // Stream 1 ran: its SampleClock is registered with its first block (RM-25), and its segment holds c1 alone.
    let streams: Vec<&str> = manifest.clocks.sample_clocks.iter().filter_map(|record| Some(record.stream()?.path())).collect();
    assert_eq!(streams, ["radio/rx/s0", "radio/rx/s1"]);
    let radio = EventSource::Node { node: ResourceId::parse("radio").unwrap() };
    let segments = manifest.section(&radio, "ezsdr.radio.mock.segments").expect("the Mock's segments section").as_array().unwrap();
    assert_eq!(
        segments.iter().map(|row| (row["direction"].clone(), row["stream"].clone(), row["channels"].clone())).collect::<Vec<_>>(),
        [(json!("rx"), json!(0), json!([0])), (json!("rx"), json!(1), json!([1]))]
    );
    let selector = &manifest.binding.body["bindings"]["radio"]["selector"];
    assert_eq!((&selector["devices"], &selector["rx"]), (&json!(2), &json!(["0:A:ubx:0", "1:A:ubx:0"])), "{selector}");
    assert!(!manifest.sections.iter().any(|section| section.name.as_str().ends_with("device")), "{:?}", manifest.sections.iter().map(|section| section.name.as_str()).collect::<Vec<_>>());
}

#[test]
fn ea_09_the_configured_default_profile_is_used() {
    let temp = TempDir::new("configured-default");
    let mut profile = ezsdr_server::default_profile(&temp.0.to_string_lossy());
    profile["environment"]["sim.seed"] = json!(7);
    let path = temp.0.join("lab.json");
    std::fs::write(&path, serde_json::to_vec(&profile).unwrap()).unwrap();
    let mut server = Server::new(Config { default_profile: Some(path), ..config(&temp.0) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let Response::Connected { profile: used, .. } =
        ok(handle(&mut server, Request::Connect { profile: None, initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!()
    };
    assert_eq!(used, profile);
    finish(&mut server);

    let missing = temp.0.join("missing.json");
    let mut server = Server::new(Config { default_profile: Some(missing.clone()), ..config(&temp.0) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    let error = err(handle(&mut server, Request::Connect { profile: None, initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.starts_with(&format!("EA-9: {}: ", missing.display())), "{}", error.message);
}

#[test]
fn ea_09_the_binary_reads_ezsdr_profile() {
    let temp = TempDir::new("binary-profile");
    let mut profile = ezsdr_server::default_profile(&temp.0.to_string_lossy());
    profile["environment"]["sim.seed"] = json!(11);
    let path = temp.0.join("lab.json");
    std::fs::write(&path, serde_json::to_vec(&profile).unwrap()).unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_ezsdr-server"))
        .arg("--runs-dir")
        .arg(&temp.0)
        .env("EZSDR_PROFILE", &path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |request: &str| {
        stdin.write_all(request.as_bytes()).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str::<ReplyFrame>(&line).unwrap().reply
    };
    assert!(matches!(ask(HELLO), Reply::Result(Response::Hello { .. })));
    let Reply::Result(Response::Connected { profile: used, .. }) = ask("{\"request\":{\"op\":\"connect\"}}\n") else { panic!() };
    assert_eq!(used, profile);
    assert!(matches!(ask("{\"request\":{\"op\":\"finish\"}}\n"), Reply::Result(Response::Finished { .. })));
    assert!(child.wait().unwrap().success());
}

#[test]
fn ea_12_status_carries_the_root_rate() {
    let temp = TempDir::new("root-rate");
    let (mut server, _) = connected(&temp.0);
    let (now, rate, _) = status(&mut server);
    assert_eq!(rate, Rational::new(1_000_000_000, 1).unwrap());
    // Past the receive stream's first sample, so that the Run has a SampleClock at another rate.
    let _ = handle(&mut server, Request::WaitFor { kinds: vec![written()], from: 0, within: Some(Duration::new(now.domain(), 3_000_000)), until: None }, Vec::new());
    let Reply::Result(response) = handle(&mut server, Request::Status {}, Vec::new()).reply else { panic!() };
    assert_eq!(serde_json::to_value(response).unwrap()["root_rate"], json!({ "num": 1_000_000_000u64, "den": 1 }));
    finish(&mut server);
}

#[test]
fn ea_14_a_child_of_a_device_paced_session_opens_no_device() {
    let temp = TempDir::new("uhd-child");
    let (mut server, opened) = fake_session(&temp.0);
    let Response::Ran { entry, manifest: None, path: None } = ok(run_child(&mut server, receive_spec(1_000), None, Some(10_000_000))) else { panic!() };
    let Outcome::Rejected { violations } = entry.outcome else { panic!("{:?}", entry.outcome) };
    assert!(violations[0].reason.contains("KG-12"), "{}", violations[0].reason);
    assert_eq!(opened.load(Ordering::SeqCst), 1, "only the parent's device was opened");
    finish(&mut server);
}

#[test]
fn ea_13_a_keep_child_of_a_device_paced_session_is_refused_before_it_plans() {
    // KC-37a refuses any child of a device-paced Session, whatever its policy: no keeper is involved and no child Manifest exists to name a kept file (sequence 25(c)).
    let temp = TempDir::new("uhd-keep-child");
    let (mut server, opened) = fake_session(&temp.0);
    let mut spec = receive_spec(1_000);
    spec["policies"] = json!({ "generated_waveforms": "keep" });
    let Response::Ran { entry, manifest: None, path: None } = ok(run_child(&mut server, spec, None, Some(10_000_000))) else { panic!() };
    let Outcome::Rejected { violations } = entry.outcome else { panic!("{:?}", entry.outcome) };
    assert!(violations[0].reason.contains("KC-37a"), "{}", violations[0].reason);
    assert_eq!(opened.load(Ordering::SeqCst), 1, "only the parent's device was opened");
    finish(&mut server);
}

#[test]
fn ea_17_a_capture_ahead_starts_at_its_instant() {
    let temp = TempDir::new("uhd-ahead");
    let (mut server, _) = fake_session(&temp.0);
    let (now, rate, _) = status(&mut server);
    // 50 ms of the root, from its rate: a client's `after(0.05)` (VE-6).
    let ahead = i64::try_from((50 * u128::from(rate.num())).div_ceil(1_000 * u128::from(rate.den()))).unwrap();
    let at = TimePoint::new(now.domain(), now.ticks_in(now.domain()).unwrap() + ahead);
    let artifact = capture_at(&mut server, 1_000, at);
    let (manifest, _) = finish(&mut server);
    let first = first_on_root(&manifest, &artifact);
    // A test thread delayed between the instant and the request makes the capture start
    // later; it never starts before it, and it holds its 1 000 samples. The exact start is
    // pinned on a Spec by `uhd_59_receive_capture_starts_at_the_requested_index`.
    assert!(first >= at.ticks_in(at.domain()).unwrap(), "the first sample at {first}, asked {}", at.ticks_in(at.domain()).unwrap());
    let map = &artifact.continuity[0];
    assert_eq!(map.end.ticks_in(map.end.domain()).unwrap() - map.first.ticks_in(map.first.domain()).unwrap(), 1_000, "the map names the samples it holds");
}

#[test]
fn ea_17_a_capture_at_a_passed_instant_says_where_it_started() {
    let temp = TempDir::new("uhd-passed");
    let (mut server, _) = fake_session(&temp.0);
    let (now, rate, _) = status(&mut server);
    let back = i64::try_from((20 * u128::from(rate.num())).div_ceil(1_000 * u128::from(rate.den()))).unwrap();
    let at = TimePoint::new(now.domain(), now.ticks_in(now.domain()).unwrap() - back);
    let artifact = capture_at(&mut server, 1_000, at);
    let (manifest, _) = finish(&mut server);
    let first = first_on_root(&manifest, &artifact);
    // The samples at `at` were delivered before the request arrived: it starts later.
    assert!(first > at.ticks_in(at.domain()).unwrap(), "the first sample at {first}, asked {}", at.ticks_in(at.domain()).unwrap());
    assert_eq!(
        artifact.continuity[0].end.ticks_in(artifact.continuity[0].end.domain()).unwrap() - artifact.continuity[0].first.ticks_in(artifact.continuity[0].first.domain()).unwrap(),
        1_000,
        "the map names the samples it holds"
    );
}

#[test]
fn kc_23_an_output_target_cannot_address_a_provider() {
    let temp = TempDir::new("audit-target");
    let (mut server, _) = connected(&temp.0);
    let entry = submit(
        &mut server,
        SessionAction::SetParameter { target: Target::Output { output: Ident::parse("radio").unwrap() }, key: Key::parse("radio.rx.c0.gain_db").unwrap(), value: Value::num(3.0).unwrap(), at: None },
        vec![],
    );
    assert!(
        matches!(entry.outcome, Outcome::Rejected { ref violations }
        if violations.iter().any(|v| v.reason.starts_with("KC-23: output radio"))),
        "radio is not an output: {entry:?}"
    );
}

// ---------------------------------------------------------------- note 47 stage 3, O2: a Provider's refusal reaches the submit reply (EA-11)

/// The reply of a submit: the entry and the Provider's refusals.
fn submitted(server: &mut Server, action: SessionAction) -> (ezsdr_kernel::session::LogEntry, Vec<ezsdr_kernel::event::Event>) {
    submitted_with(server, action, Vec::new())
}

fn submitted_with(server: &mut Server, action: SessionAction, body: Vec<u8>) -> (ezsdr_kernel::session::LogEntry, Vec<ezsdr_kernel::event::Event>) {
    match ok(handle(server, Request::Submit { action }, body)) {
        Response::Submitted { entry, refused, .. } => (entry, refused),
        other => panic!("{other:?}"),
    }
}

fn dispatched_of(entry: &ezsdr_kernel::session::LogEntry) -> Vec<ezsdr_kernel::event::ActionId> {
    match &entry.outcome {
        Outcome::Admitted { dispatched, .. } => dispatched.clone(),
        other => panic!("{other:?}"),
    }
}

fn start_rx(at: Option<TimePoint>) -> SessionAction {
    SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), target: resource("radio", "rx/s0"), at, params: BTreeMap::new() }
}

fn rx_stop() -> SessionAction {
    SessionAction::Stop { target: Some(resource("radio", "rx/s0")) }
}

#[test]
fn ea_11_a_provider_refusal_is_in_the_submit_reply_on_a_stepped_run() {
    // The Kernel admits a value for a streaming stream; the Mock refuses it as the Action is booked, and the reply carries its event, matched by the Action's id.
    let temp = TempDir::new("refused-stepped");
    let (mut server, _) = connected(&temp.0);
    let (entry, refused) = submitted(&mut server, set("radio.rx.c0.frequency_hz", Value::num(1.1e9).unwrap()));
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].kind.as_str(), ezsdr_radio::kinds::COMMAND_REJECTED);
    assert_eq!(serde_json::from_value::<ezsdr_radio::payloads::CommandRejectedPayload>(refused[0].payload.clone()).unwrap().action, Some(dispatched_of(&entry)[0]));
    // Another Action's refusal is not in this one's reply: the next submit is accepted (a Stop) and its list is empty; a second refused value has only its own event.
    let (stop, none) = submitted(&mut server, rx_stop());
    assert!(matches!(stop.outcome, Outcome::Admitted { .. }));
    assert!(none.is_empty(), "{none:?}");
    let (accepted, none) = submitted(&mut server, set("radio.rx.c0.frequency_hz", Value::num(1.2e9).unwrap()));
    assert!(matches!(accepted.outcome, Outcome::Admitted { .. }) && none.is_empty(), "a stopped stream stages the value: {none:?}");
    let (_, again) = submitted(&mut server, start_rx(None));
    assert!(again.is_empty());
    let (second, refused) = submitted(&mut server, set("radio.rx.c0.frequency_hz", Value::num(1.3e9).unwrap()));
    assert_eq!(refused.len(), 1, "the stream streams again: {refused:?}");
    assert_eq!(serde_json::from_value::<ezsdr_radio::payloads::CommandRejectedPayload>(refused[0].payload.clone()).unwrap().action, Some(dispatched_of(&second)[0]));
    finish(&mut server);
}

#[test]
fn ea_11_a_start_is_answered_over_the_protocol() {
    // RM-44 on a device-paced Run: a submit's reply carries at most the refusals already sent, never the answer; the history carries the refusal, then the answer.
    let temp = TempDir::new("start-answered");
    let (mut server, _) = fake_session_with(&temp.0, loopback());
    let (now, _, events) = status(&mut server);
    let asking = || SessionAction::Vocabulary {
        ns: Namespace::parse("radio").unwrap(),
        verb: Ident::parse("start_repeat").unwrap(),
        target: resource("radio", "tx/s0"),
        at: None,
        params: BTreeMap::from([(Key::parse("radio.report_start").unwrap(), Value::from(true))]),
    };
    let (taken, refused) = submitted_with(&mut server, asking(), ramp(1_000));
    assert!(refused.is_empty(), "{refused:?}");
    // A second repeat over the first: refused as uhd-control books it.
    let (second, refused) = submitted_with(&mut server, asking(), ramp(1_000));
    let ids = [dispatched_of(&taken)[0], dispatched_of(&second)[0]];
    assert_eq!(refused.iter().map(|event| (event.kind.as_str(), event.payload["action"].as_u64())).collect::<Vec<_>>(), [(ezsdr_radio::kinds::COMMAND_REJECTED, Some(ids[1].0))]);
    let kind = EventKind::parse(ezsdr_radio::kinds::START_RESULT).unwrap();
    // The refused one is answered at its receipt; the taken one's answer is waited for from there.
    let Response::Events { events: history, .. } = ok(handle(&mut server, Request::Events { from: events }, Vec::new())) else { panic!() };
    let refused_at = history.iter().position(|event| event.kind == kind).expect("`refused`");
    if !history[refused_at + 1..].iter().any(|event| event.kind == kind) {
        let within = seconds(now, status(&mut server).1, 3);
        let from = events + refused_at + 1;
        let Response::Waited { event: Some(_), .. } = ok(handle(&mut server, Request::WaitFor { kinds: vec![kind], from, within: Some(within), until: None }, Vec::new())) else { panic!("`started`") };
    }
    let Response::Events { events: history, .. } = ok(handle(&mut server, Request::Events { from: events }, Vec::new())) else { panic!() };
    let of = |id: u64| -> Vec<String> {
        history
            .iter()
            .filter(|event| event.payload.get("action").and_then(serde_json::Value::as_u64) == Some(id))
            .map(|event| event.payload.get("outcome").map_or_else(|| event.kind.as_str().to_owned(), |outcome| outcome.as_str().unwrap().to_owned()))
            .collect()
    };
    assert_eq!((of(ids[0].0), of(ids[1].0)), (vec!["started".to_owned()], vec![ezsdr_radio::kinds::COMMAND_REJECTED.to_owned(), "refused".to_owned()]), "{history:?}");
    finish(&mut server);
}

#[test]
fn ea_11_a_kernel_rejection_and_a_capture_have_an_empty_refused_list() {
    let temp = TempDir::new("refused-empty");
    let (mut server, _) = connected_with(&temp.0, loopback());
    let (rejected, none) = submitted(&mut server, set("radio.rx.s0.sample_rate_hz", Value::num(1.0e12).unwrap()));
    assert!(matches!(rejected.outcome, Outcome::Rejected { .. }) && none.is_empty());
    let (_, none) = submitted(&mut server, capture(100));
    assert!(none.is_empty(), "a Sink's request is not a Provider refusal: {none:?}");
    finish(&mut server);
}

#[test]
fn ea_11_a_provider_refusal_is_in_the_submit_reply_on_a_device_paced_run() {
    // The same on a device-paced Run: submit waits for uhd-control to book the Action (KC-21a), so its refusal exists when the reply is built.
    let temp = TempDir::new("refused-paced");
    let (mut server, _) = fake_session(&temp.0);
    let (entry, refused) = submitted(&mut server, set("radio.rx.c0.frequency_hz", Value::num(1.0e9).unwrap()));
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(serde_json::from_value::<ezsdr_radio::payloads::CommandRejectedPayload>(refused[0].payload.clone()).unwrap().action, Some(dispatched_of(&entry)[0]));
    let (_, none) = submitted(&mut server, rx_stop());
    assert!(none.is_empty(), "{none:?}");
    finish(&mut server);
}

#[test]
fn ea_11_a_start_of_a_streaming_stream_is_refused_in_the_submit_reply_on_both_kinds_of_run() {
    // RM-21: the Run begins streaming, so a `start_rx` before a `Stop` is refused by the Provider, and the reply names it by the Action's id; after a
    // `Stop` the same start is accepted (empty list), and a second one while that start is booked is refused again.
    for name in ["stepped", "device-paced"] {
        let temp = TempDir::new(&format!("start-refused-{name}"));
        let mut server = if name == "stepped" { connected(&temp.0).0 } else { fake_session(&temp.0).0 };
        let (entry, refused) = submitted(&mut server, start_rx(None));
        assert_eq!(refused.len(), 1, "{name}: {refused:?}");
        let payload = serde_json::from_value::<ezsdr_radio::payloads::CommandRejectedPayload>(refused[0].payload.clone()).unwrap();
        assert_eq!((payload.action, payload.kind.as_str()), (Some(dispatched_of(&entry)[0]), "command"), "{name}");
        assert!(payload.reason.contains("without radio.rx.samples") && payload.reason.contains("Stop"), "{name}: {}", payload.reason);
        let (_, none) = submitted(&mut server, rx_stop());
        assert!(none.is_empty(), "{name}: {none:?}");
        let (_, none) = submitted(&mut server, start_rx(None));
        assert!(none.is_empty(), "{name}: {none:?}");
        let (second, refused) = submitted(&mut server, start_rx(None));
        assert_eq!(refused.len(), 1, "{name}: {refused:?}");
        assert_eq!(serde_json::from_value::<ezsdr_radio::payloads::CommandRejectedPayload>(refused[0].payload.clone()).unwrap().action, Some(dispatched_of(&second)[0]), "{name}");
        finish(&mut server);
    }
}

#[test]
fn ea_11_a_start_the_line_cannot_represent_is_refused_in_the_submit_reply_with_its_id() {
    // RM-25: an `at` whose lattice instant overflows is refused at the Provider's booking; the refusal carries the Action's id, so the reply lists it
    // (without the id the Python call would return as a success).
    let temp = TempDir::new("start-overflow");
    let (mut server, _) = fake_session(&temp.0);
    let (now, _, _) = status(&mut server);
    let (_, none) = submitted(&mut server, rx_stop());
    assert!(none.is_empty(), "{none:?}");
    let (entry, refused) = submitted(&mut server, start_rx(Some(TimePoint::new(now.domain(), i64::MAX))));
    assert_eq!(refused.len(), 1, "{refused:?}");
    let payload = serde_json::from_value::<ezsdr_radio::payloads::CommandRejectedPayload>(refused[0].payload.clone()).unwrap();
    assert_eq!((payload.action, payload.kind.as_str()), (Some(dispatched_of(&entry)[0]), "command"));
    assert!(payload.reason.starts_with("RM-25:"), "{}", payload.reason);
    finish(&mut server);

    // The same on a stepped Run (MockRadio): a refusal with the id, not a failed Run; the Run continues.
    let temp = TempDir::new("start-overflow-stepped");
    let (mut server, now) = connected(&temp.0);
    let (_, none) = submitted(&mut server, rx_stop());
    assert!(none.is_empty(), "{none:?}");
    let (entry, refused) = submitted(&mut server, start_rx(Some(TimePoint::new(now.domain(), i64::MAX))));
    assert_eq!(refused.len(), 1, "stepped: {refused:?}");
    let payload = serde_json::from_value::<ezsdr_radio::payloads::CommandRejectedPayload>(refused[0].payload.clone()).unwrap();
    assert_eq!((payload.action, payload.kind.as_str()), (Some(dispatched_of(&entry)[0]), "command"), "stepped");
    assert!(payload.reason.starts_with("RM-25:"), "stepped: {}", payload.reason);
    let (_, none) = submitted(&mut server, start_rx(None));
    assert!(none.is_empty(), "the Run continues and takes a later start: {none:?}");
    finish(&mut server);
}

// ---------------------------------------------------------------- #89: the watched input (EA-15)

use support::{BOUND, eventually};

/// A server served by `serve_watched` on a thread: the test feeds its input, one `read` per item
/// (an error included), and reads its replies from a socket.
struct Watched {
    feed: Option<std::sync::mpsc::Sender<std::io::Result<Vec<u8>>>>,
    reader: BufReader<std::os::unix::net::UnixStream>,
    served: std::thread::JoinHandle<std::io::Result<Exit>>,
}

/// The input `serve_watched` reads: what the test fed, then its end when the feed is dropped.
struct Fed {
    from: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
    rest: Vec<u8>,
}

impl Read for Fed {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.rest.is_empty() {
            match self.from.recv() {
                Ok(item) => self.rest = item?,
                Err(_) => return Ok(0),
            }
        }
        let n = buffer.len().min(self.rest.len());
        buffer[..n].copy_from_slice(&self.rest[..n]);
        self.rest.drain(..n);
        Ok(n)
    }
}

fn watched(config: Config) -> Watched {
    let (feed, from) = std::sync::mpsc::channel();
    let (client, output) = std::os::unix::net::UnixStream::pair().unwrap();
    let served = std::thread::spawn(move || ezsdr_server::serve_watched(Fed { from, rest: Vec::new() }, output, config));
    Watched { feed: Some(feed), reader: BufReader::new(client), served }
}

impl Watched {
    fn send(&mut self, request: Request, body: &[u8]) {
        let mut frame = serde_json::to_vec(&json!({ "request": request, "body_bytes": body.len() })).unwrap();
        frame.push(b'\n');
        frame.extend_from_slice(body);
        self.feed.as_ref().expect("the input has not ended").send(Ok(frame)).unwrap();
    }

    /// The input's next read returns `error`.
    fn fail(&mut self, error: std::io::Error) {
        self.feed.as_ref().expect("the input has not ended").send(Err(error)).unwrap();
    }

    /// Ends the client's input: its departure.
    fn leave(&mut self) {
        self.feed = None;
    }

    fn reply(&mut self) -> Option<Reply> {
        reply_from(&mut self.reader).map(|(frame, _)| frame.reply)
    }

    fn result(&mut self) -> Response {
        match self.reply().expect("a reply") {
            Reply::Result(response) => response,
            Reply::Error(error) => panic!("expected a result, got {error:?}"),
        }
    }

    /// Every reply until the server's output ends.
    fn rest(&mut self) -> Vec<Reply> {
        std::iter::from_fn(|| self.reply()).collect()
    }

    fn exit(self) -> Exit {
        self.served.join().unwrap().unwrap()
    }

    /// `hello` and `connect`: the Session's directory, `now` and root rate. Only from here on does a
    /// reply that takes longer than [`BOUND`] fail the test: `connect` may take seconds on a loaded host.
    fn join(&mut self, profile: Option<serde_json::Value>, initial: Initial) -> (PathBuf, TimePoint, Rational) {
        self.send(Request::Hello { protocol: 2 }, &[]);
        self.result();
        self.send(Request::Connect { profile, initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, &[]);
        let Response::Connected { dir, now, root_rate, .. } = self.result() else { panic!("connected") };
        self.reader.get_ref().set_read_timeout(Some(BOUND)).unwrap();
        (PathBuf::from(dir), now, root_rate)
    }
}

/// Whether a capture's `*.sigmf-meta` appears in `dir` within [`BOUND`]: in Simulation, the
/// control thread is then inside the request that waits (KG-2).
fn meta_appears(dir: &Path) -> bool {
    meta_appears_within(dir, BOUND)
}

/// As [`meta_appears`], for up to `bound`.
fn meta_appears_within(dir: &Path, bound: std::time::Duration) -> bool {
    support::within(bound, || std::fs::read_dir(dir).unwrap().any(|entry| entry.unwrap().path().extension().is_some_and(|ext| ext == "sigmf-meta")).then_some(())).is_some()
}

fn written_manifest(dir: &Path) -> Manifest {
    serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).unwrap()).unwrap()
}

fn ticks_of(t: TimePoint) -> i64 {
    t.ticks_in(t.domain()).unwrap()
}

fn advance_by(now: TimePoint, rate: Rational, s: u64) -> Request {
    Request::Advance { to: None, by: Some(seconds(now, rate, s)) }
}

fn client_disconnect() -> Termination {
    Termination::Stopped { cause: StopCause::ClientDisconnect {} }
}

fn ended_by_departure(reply: &Reply) -> bool {
    matches!(reply, Reply::Error(error) if error.kind == ErrorKind::Ended && error.termination == Some(client_disconnect()))
}

#[test]
fn ea_15_an_input_that_ends_during_an_advance_ends_the_session() {
    let temp = TempDir::new("watched-advance");
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, ..FakeConfig::default() }));
    let held = device.clone();
    let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| Ok(held.clone() as Arc<dyn Device>));
    let mut client = watched(Config { open_device: Some(open), ..config(&temp.0) });
    let (dir, now, rate) = client.join(Some(uhd_profile(&temp.0)), loopback());
    client.send(Request::Submit { action: repeat() }, &ramp(1_000));
    let Response::Submitted { entry, .. } = client.result() else { panic!("submitted") };
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
    // The `submitted` reply proves a booking, not a send: wait for a timed payload send (the
    // untimed flush every transmit stream sends when it opens has `at=-`).
    let timed = |calls: &[String]| calls.iter().position(|call| call.starts_with("tx_send 0 n=") && !call.contains("n=0 ") && !call.contains("at=-"));
    let sent = eventually(|| timed(&device.calls())).unwrap_or_else(|| panic!("no timed payload send: {:?}", device.calls()));
    client.send(advance_by(now, rate, 3_600), &[]);
    // Not for the verdict, which holds either way: it lets the control thread take the advance
    // first, so the run usually rehearses the bench's path, a waiting request cut (20 of 20 runs).
    std::thread::sleep(std::time::Duration::from_millis(100));
    client.send(Request::Status {}, &[]);
    client.leave();
    // Whether the advance was taken before the end is a race: cut (`ended`) or skipped (A2).
    let replies = client.rest();
    let branch = if replies.is_empty() { "the advance was skipped" } else { "the advance was served and cut" };
    assert!(replies.len() <= 1 && replies.iter().all(ended_by_departure), "{branch}: {replies:?}");
    assert_eq!(client.exit(), Exit::EndOfInput, "{branch}");
    let manifest = written_manifest(&dir);
    assert_eq!(manifest.termination.reason, client_disconnect(), "{branch}");
    assert!(ticks_of(manifest.termination.at.unwrap()) < ticks_of(now) + seconds(now, rate, 3_600).ticks_in(now.domain()).unwrap(), "{branch}");
    let calls = device.calls();
    let eob = calls.iter().rposition(|call| call.starts_with("tx_send 0 ") && call.ends_with("eob=true")).unwrap_or_else(|| panic!("{branch}: no end of burst: {calls:?}"));
    let closed = calls.iter().position(|call| call == "close_streams").unwrap_or_else(|| panic!("{branch}: streams not closed: {calls:?}"));
    assert!(sent < eob && eob < closed, "{branch}: {calls:?}");
}

#[test]
fn ea_15_an_input_that_ends_during_a_simulated_advance_ends_the_session_and_nothing_after_it_is_served() {
    let temp = TempDir::new("watched-simulated");
    let mut client = watched(config(&temp.0));
    let (dir, now, rate) = client.join(None, rx0());
    client.send(Request::Submit { action: capture(1_000) }, &[]);
    let Response::Submitted { entry, .. } = client.result() else { panic!("submitted") };
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
    client.send(advance_by(now, rate, 1_000_000), &[]);
    assert!(meta_appears(&dir), "the advance is not being served");
    // The control thread is inside the advance: `status` can be taken only after the end.
    client.send(Request::Status {}, &[]);
    client.leave();
    let replies = client.rest();
    assert!(replies.len() == 1 && ended_by_departure(&replies[0]), "{replies:?}");
    assert_eq!(client.exit(), Exit::EndOfInput);
    let manifest = written_manifest(&dir);
    assert_eq!(manifest.termination.reason, client_disconnect());
    assert!(ticks_of(manifest.termination.at.unwrap()) < ticks_of(now) + seconds(now, rate, 1_000_000).ticks_in(now.domain()).unwrap());
}

#[test]
fn ea_15_an_input_that_ends_during_a_child_run_ends_the_child() {
    let temp = TempDir::new("watched-child");
    let mut client = watched(config(&temp.0));
    let (dir, _, _) = client.join(None, rx0());
    client.send(Request::RunChild { spec: receive_spec(1_000), profile: None, inputs: Vec::new(), duration_ns: Some(1_000_000_000_000_000) }, &[]);
    // The wait covers the child's assembly and pipeline, which take seconds on a loaded host as
    // `connect` does; no verdict rests on it expiring, so it is the watchdog's, not BOUND.
    assert!(meta_appears_within(&dir, std::time::Duration::from_secs(60)), "the child is not running");
    client.leave();
    let replies = client.rest();
    let [Reply::Result(Response::Ran { manifest: Some(child), path: Some(path), .. })] = &replies[..] else { panic!("{replies:?}") };
    assert_eq!(child.termination.reason, client_disconnect());
    assert!(path.ends_with("child-0.manifest.json"), "{path}");
    assert_eq!(client.exit(), Exit::EndOfInput);
    let manifest = written_manifest(&dir);
    assert_eq!(manifest.termination.reason, client_disconnect());
    assert_eq!(manifest.run.children.len(), 1);
}

#[test]
fn ea_15_a_read_error_during_an_advance_ends_the_session() {
    let temp = TempDir::new("watched-error");
    let mut client = watched(config(&temp.0));
    let (dir, now, rate) = client.join(None, rx0());
    // An interrupted read is retried: no departure.
    client.fail(std::io::ErrorKind::Interrupted.into());
    client.send(Request::Submit { action: capture(1_000) }, &[]);
    let Response::Submitted { entry, .. } = client.result() else { panic!("submitted") };
    assert!(matches!(entry.outcome, Outcome::Admitted { .. }), "{:?}", entry.outcome);
    client.send(advance_by(now, rate, 1_000_000), &[]);
    assert!(meta_appears(&dir), "the advance is not being served");
    client.fail(std::io::Error::other("the connection failed"));
    let replies = client.rest();
    assert!(replies.len() == 1 && ended_by_departure(&replies[0]), "{replies:?}");
    assert_eq!(client.exit(), Exit::EndOfInput);
    assert_eq!(written_manifest(&dir).termination.reason, client_disconnect());
}

#[test]
fn ea_10_a_lease_member_and_lease_actions_are_refused_as_unknown() {
    let temp = TempDir::new("no-lease");
    let ask = |lines: &[&str]| {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_ezsdr-server"))
            .arg("--runs-dir")
            .arg(&temp.0)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        stdin.write_all(HELLO.as_bytes()).unwrap();
        reply_from(&mut stdout).expect("hello");
        let mut last = None;
        for line in lines {
            stdin.write_all(format!("{line}\n").as_bytes()).unwrap();
            last = reply_from(&mut stdout);
        }
        drop(stdin);
        child.wait().unwrap();
        last.expect("a reply").0
    };
    let refused = ask(&[r#"{"request":{"op":"connect","lease":{"mode":{"kind":"attached"}}}}"#]);
    assert_eq!(error_of(&refused).kind, ErrorKind::Protocol);
    assert!(error_of(&refused).message.contains("unknown field `lease`"), "{}", error_of(&refused).message);
    for kind in ["adopt", "renew", "release"] {
        let submit = json!({ "request": { "op": "submit", "action": { "kind": kind } } }).to_string();
        let refused = ask(&[r#"{"request":{"op":"connect"}}"#, &submit]);
        assert_eq!(error_of(&refused).kind, ErrorKind::Protocol, "{kind}");
        assert!(error_of(&refused).message.contains(&format!("unknown variant `{kind}`")), "{}", error_of(&refused).message);
    }
}

#[test]
fn ea_15_the_binary_exits_0_when_its_client_closes_both_pipes_during_a_request() {
    let temp = TempDir::new("binary-departure");
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_ezsdr-server"))
        .arg("--runs-dir")
        .arg(&temp.0)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |request: &str| {
        stdin.write_all(request.as_bytes()).unwrap();
        stdin.flush().unwrap();
        reply_from(&mut stdout).expect("a reply").0.reply
    };
    assert!(matches!(ask(HELLO), Reply::Result(Response::Hello { .. })));
    let Reply::Result(Response::Connected { dir, now, root_rate, .. }) = ask("{\"request\":{\"op\":\"connect\",\"initial\":{\"radio\":{\"rx\":[{\"number\":0,\"channels\":[0]}]}}}}\n") else {
        panic!("connected")
    };
    let submit = serde_json::to_string(&json!({ "request": Request::Submit { action: capture(1_000) } })).unwrap();
    assert!(matches!(ask(&format!("{submit}\n")), Reply::Result(Response::Submitted { .. })));
    let advance = serde_json::to_string(&json!({ "request": advance_by(now, root_rate, 1_000_000) })).unwrap();
    stdin.write_all(format!("{advance}\n").as_bytes()).unwrap();
    stdin.flush().unwrap();
    let dir = PathBuf::from(dir);
    assert!(meta_appears(&dir), "the advance is not being served");
    // Its output first, so the cut `ended` reply meets a closed pipe (Rust ignores SIGPIPE).
    drop(stdout);
    drop(stdin);
    let Some(status) = eventually(|| child.try_wait().unwrap()) else {
        child.kill().unwrap();
        panic!("the server did not exit");
    };
    let mut stderr = String::new();
    child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    assert!(status.success(), "{status:?}: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(written_manifest(&dir).termination.reason, client_disconnect());
}

#[test]
fn ea_15_the_binary_exits_with_status_3_after_the_failstop_delay_when_it_cannot_finish() {
    let temp = TempDir::new("binary-failstop");
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_ezsdr-server"))
        .arg("--runs-dir")
        .arg(&temp.0)
        .env("EZSDR_SERVER_FAILSTOP_SECS", "2")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut send = |request: &Request| {
        stdin.write_all(format!("{}\n", json!({ "request": request })).as_bytes()).unwrap();
        stdin.flush().unwrap();
    };
    let mut ask = |request: Request| {
        send(&request);
        reply_from(&mut stdout).expect("a reply").0.reply
    };
    assert!(matches!(ask(Request::Hello { protocol: 2 }), Reply::Result(Response::Hello { .. })));
    let initial =
        Some(BTreeMap::from([("radio".to_owned(), ResourceInit { rx: vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0)], ..StreamInit::default() }], tx: Vec::new() })]));
    let Reply::Result(Response::Connected { now, .. }) = ask(Request::Connect { profile: None, initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }) else {
        panic!("connected")
    };
    assert!(matches!(ask(Request::Submit { action: capture(40_000) }), Reply::Result(Response::Submitted { .. })));
    let within = Some(Duration::new(now.domain(), 1_000_000_000));
    let Reply::Result(Response::Waited { event: Some(event), .. }) = ask(Request::WaitFor { kinds: vec![written()], from: 0, within, until: None }) else { panic!("no capture") };
    let uri = event.payload["artifact"]["uri"].as_str().unwrap().to_owned();
    // The 320 kB body of this reply, which nobody reads, fills the stdout pipe: the server blocks in the write, where it cannot see its own input end.
    send(&Request::Read { uri });
    let mut header = String::new();
    stdout.read_line(&mut header).unwrap();
    assert!(header.contains("\"read\""), "{header}");
    drop(stdin);
    // `ended` is taken after the close, and each poll's instant before its `try_wait`: the last poll that found the server alive proves
    // it lived until at least then, whenever the parent is scheduled, so a backstop that fires at once finds no such poll.
    let ended = std::time::Instant::now();
    let mut alive_until = ended;
    let Some(status) = eventually(|| {
        let polled = std::time::Instant::now();
        let status = child.try_wait().unwrap();
        if status.is_none() {
            alive_until = polled;
        }
        status
    }) else {
        watchdog::infra::infra("the server did not exit within the test's bound");
        child.kill().unwrap();
        let _ = child.wait();
        panic!("the server did not exit");
    };
    assert_eq!(status.code(), Some(3));
    let lived = alive_until.duration_since(ended);
    assert!(lived >= std::time::Duration::from_secs(1), "the backstop fired long before its 2 s delay: the server was last seen alive {lived:?} after its input ended");
}

// ---------------------------------------------------------------- #73: capture in memory (EA-5a, EA-10b, EA-13a)

use ezsdr_kernel::event::ActionId;
use ezsdr_kernel::hash::ContentHash;
use ezsdr_sink::CaptureWrittenPayload;
use ezsdr_sink_capture::{CHUNK_BYTES, CaptureStore, MemKey, NotHeld, Peek, RefillPoint};
use std::sync::mpsc;

/// Samples in one chunk of the default profile's one-channel sc16 recorder; `chunks(k)` is `k` chunks of them.
const CHUNK_SAMPLES: i64 = (CHUNK_BYTES / 4) as i64;

fn chunks(k: i64) -> i64 {
    CHUNK_SAMPLES * k
}

/// As `chunks`, for a recorder fed from the cf32 view (the UHD profile's, 8 bytes per sample).
fn cf32_chunks(k: i64) -> i64 {
    CHUNK_SAMPLES / 2 * k
}

fn capture_in_memory_on(output: &str, n: i64) -> SessionAction {
    SessionAction::Vocabulary {
        ns: Namespace::parse("sink").unwrap(),
        verb: Ident::parse("capture").unwrap(),
        target: Target::Output { output: Ident::parse(output).unwrap() },
        at: None,
        params: BTreeMap::from([(Key::parse("sink.capture_samples").unwrap(), Value::from(n)), (Key::parse("sink.in_memory").unwrap(), Value::Scalar(Scalar::Bool(true)))]),
    }
}

fn capture_in_memory(n: i64) -> SessionAction {
    capture_in_memory_on("rec", n)
}

/// A Session on the default profile with `capture_memory_bytes` and the echo of it.
fn connect_cap(dir: &Path, cap: Option<u64>) -> (Server, u64) {
    let mut server = greeted(dir);
    let Response::Connected { capture_memory_bytes, .. } =
        ok(handle(&mut server, Request::Connect { profile: None, initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: cap }, Vec::new()))
    else {
        panic!("connect")
    };
    (server, capture_memory_bytes)
}

fn store_of(server: &Server) -> CaptureStore {
    ezsdr_server::test_support::capture_store(server).expect("a Session is connected")
}

/// A test bound that expired (note 51): the infra marker, then the failure.
fn infra(name: &str) -> ! {
    watchdog::infra::infra(&format!("{name} did not return"));
    panic!("EZSDR-INFRA: {name} did not return");
}

/// Runs `f` on a thread and waits for it, bounded; a panic in it is a failure, an expiry an infra failure.
fn bounded<T: Send + 'static>(name: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(BOUND) {
        Ok(value) => {
            let _ = handle.join();
            value
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => match handle.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => panic!("{name}: the thread returned nothing"),
        },
        Err(mpsc::RecvTimeoutError::Timeout) => infra(name),
    }
}

fn recv_bounded<T>(rx: &mpsc::Receiver<T>, name: &str) -> T {
    match rx.recv_timeout(BOUND) {
        Ok(value) => value,
        Err(mpsc::RecvTimeoutError::Disconnected) => panic!("{name}: the other thread ended"),
        Err(mpsc::RecvTimeoutError::Timeout) => infra(name),
    }
}

/// The id of the one Action a submit dispatched.
fn dispatched(server: &mut Server, action: SessionAction) -> ActionId {
    let entry = submit(server, action, Vec::new());
    let Outcome::Admitted { dispatched, .. } = entry.outcome else { panic!("{:?}", entry.outcome) };
    assert_eq!(dispatched.len(), 1);
    dispatched[0]
}

/// The artifact announced for `action`, waiting from event `from` (a capture is told apart by its Action id, never by being the next one).
fn announced_for(server: &mut Server, action: ActionId, from: usize) -> ezsdr_kernel::manifest::ArtifactRef {
    let mut from = from;
    for _ in 0..64 {
        let (now, rate, _) = status(server);
        let Response::Waited { index: Some(index), event: Some(event), .. } =
            ok(handle(server, Request::WaitFor { kinds: vec![written()], from, within: Some(seconds(now, rate, 3)), until: None }, Vec::new()))
        else {
            panic!("{action:?} was not announced")
        };
        let payload: CaptureWrittenPayload = serde_json::from_value(event.payload).unwrap();
        if payload.action == Some(action) {
            return payload.artifact;
        }
        from = index + 1;
    }
    panic!("{action:?} was not announced");
}

/// Requests a capture in memory of `n` samples on `rec` and returns its announced artifact.
fn memory_capture(server: &mut Server, n: i64) -> ezsdr_kernel::manifest::ArtifactRef {
    let (_, _, from) = status(server);
    let id = dispatched(server, capture_in_memory(n));
    announced_for(server, id, from)
}

fn mem_key(uri: &str) -> MemKey {
    MemKey::parse(uri).expect("a mem: URI")
}

fn read_error(server: &mut Server, uri: &str) -> ProtocolError {
    err(handle(server, Request::Read { uri: uri.to_owned() }, Vec::new()))
}

/// "1 chunk" or "n chunks".
fn chunks_text(n: u64) -> String {
    if n == 1 { "1 chunk".to_owned() } else { format!("{n} chunks") }
}

fn evicted_text(uri: &str, cap: u64) -> String {
    format!(
        "EA-13: {uri} is no longer held: it was evicted, oldest first, to make room for later captures within this Session's capture_memory of {cap} bytes ({} of 64 KiB); read results sooner, request with keep=True (sink.capture without sink.in_memory), or connect(capture_memory=...)",
        chunks_text(cap / 65_536)
    )
}

fn needed_text(uri: &str, bytes: u64, cap: u64) -> String {
    format!(
        "EA-13: {uri} was not held: it needed {bytes} bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of {cap} bytes ({} of 64 KiB) had free for it; request with keep=True (sink.capture without sink.in_memory), or connect(capture_memory=...)",
        chunks_text(cap / 65_536)
    )
}

fn once_text(uri: &str) -> String {
    format!("EA-13: {uri} was read once and is no longer held; keep=True writes a file that can be read again")
}

fn data_files(dir: &Path) -> usize {
    std::fs::read_dir(dir).into_iter().flatten().filter(|entry| entry.as_ref().unwrap().path().to_string_lossy().ends_with(".sigmf-data")).count()
}

/// A request frame as the client writes it.
fn frame_of(request: &Request) -> String {
    format!("{}\n", json!({ "request": serde_json::to_value(request).unwrap() }))
}

#[test]
fn ea_10_capture_memory_defaults_and_is_echoed() {
    // Absent: 1 GiB, and nothing is allocated or started at connect (HD-17c).
    let temp = TempDir::new("cap-default");
    let (mut server, cap) = connect_cap(&temp.0, None);
    assert_eq!(cap, 1_073_741_824);
    let stats = store_of(&server).stats();
    assert_eq!((stats.total, stats.refill_started), (0, false));
    finish(&mut server);
    // A value is echoed; `null` is the default.
    let temp = TempDir::new("cap-echo");
    assert_eq!(connect_cap(&temp.0, Some(5_000_000)).1, 5_000_000);
    let temp = TempDir::new("cap-null");
    let (frames, _) = serve_bytes(&temp.0, format!("{HELLO}{{\"request\":{{\"op\":\"connect\",\"capture_memory_bytes\":null}}}}\n").into_bytes());
    assert!(matches!(frames[1].0.reply, Reply::Result(Response::Connected { capture_memory_bytes: 1_073_741_824, .. })), "{:?}", frames[1].0.reply);
    // What each capacity holds: 0 and a sub-chunk value nothing (the rounded charge is stated), 70 000 one chunk (HD-17a).
    for (cap, held) in [(0_u64, false), (65_535, false), (70_000, true)] {
        let temp = TempDir::new("cap-holds");
        let (mut server, echoed) = connect_cap(&temp.0, Some(cap));
        assert_eq!(echoed, cap);
        let artifact = memory_capture(&mut server, 100);
        let peek = store_of(&server).peek(&mem_key(&artifact.uri));
        if held {
            assert_eq!(peek, Peek::Held { bytes: 400 }, "{cap}");
        } else {
            assert_eq!(peek, Peek::NotHeld(NotHeld::Needed { bytes: 65_536, cap }), "{cap}");
        }
        finish(&mut server);
    }
}

#[test]
fn ea_10_capture_memory_decode_recovers() {
    let temp = TempDir::new("cap-decode");
    let connect = |value: &str| format!("{{\"request\":{{\"op\":\"connect\",\"capture_memory_bytes\":{value}}}}}\n");
    let mut input = HELLO.to_owned();
    for bad in ["-1", "\"x\"", "1.5", "18446744073709551616"] {
        input.push_str(&connect(bad));
    }
    input.push_str(&connect("18446744073709551615"));
    input.push_str("{\"request\":{\"op\":\"finish\"}}\n");
    let (frames, exit) = serve_bytes(&temp.0, input.into_bytes());
    assert_eq!(exit, Exit::Replied);
    for frame in &frames[1..5] {
        assert_eq!(error_of(&frame.0).kind, ErrorKind::Protocol, "{:?}", frame.0.reply);
    }
    assert!(matches!(frames[5].0.reply, Reply::Result(Response::Connected { capture_memory_bytes: u64::MAX, .. })), "the largest u64 is valid, and the stream is usable after a bad field");
    assert!(matches!(frames[6].0.reply, Reply::Result(Response::Finished { .. })));
}

#[test]
fn ea_13_a_capture_in_memory_is_read_once() {
    let temp = TempDir::new("mem-once");
    let (mut server, _) = connect_cap(&temp.0, None);
    let dir = server.dir().unwrap().to_path_buf();
    let artifact = memory_capture(&mut server, 100);
    assert!(artifact.uri.starts_with("mem:") && artifact.uri.contains("/rec/capture_"), "{}", artifact.uri);
    let body = read(&mut server, &artifact.uri);
    assert_eq!(body.len(), 400);
    assert_eq!(Some(ContentHash::of_bytes(&body)), artifact.hash, "the body is the bytes the record hashes");
    assert_eq!(data_files(&dir), 0);
    assert_eq!(data_files(&dir.join("captures")), 0, "no capture file was written");
    let error = read_error(&mut server, &artifact.uri);
    assert_eq!((error.kind, error.message.as_str()), (ErrorKind::NotHeld, once_text(&artifact.uri).as_str()));
    // Reading adds nothing to the Session's events (Q34): its count is the list's length.
    for _ in 0..3 {
        memory_capture(&mut server, 100);
    }
    let (_, _, events) = status(&mut server);
    let Response::Events { next, .. } = ok(handle(&mut server, Request::Events { from: 0 }, Vec::new())) else { panic!() };
    assert_eq!(events, next);
    finish(&mut server);
}

#[test]
fn ea_13_an_evicted_capture_is_not_held() {
    let temp = TempDir::new("mem-evicted");
    let cap = 2 * CHUNK_BYTES as u64;
    let (mut server, _) = connect_cap(&temp.0, Some(cap));
    let artifacts: Vec<_> = (0..3).map(|_| memory_capture(&mut server, 100)).collect();
    let error = read_error(&mut server, &artifacts[0].uri);
    assert_eq!((error.kind, error.message), (ErrorKind::NotHeld, evicted_text(&artifacts[0].uri, cap)));
    for artifact in &artifacts[1..] {
        assert_eq!(Some(ContentHash::of_bytes(&read(&mut server, &artifact.uri))), artifact.hash);
    }
    finish(&mut server);
    // A capture never held on a sub-chunk capacity names the rounded charge, not its own 400 bytes.
    let temp = TempDir::new("mem-subchunk");
    let (mut server, _) = connect_cap(&temp.0, Some(65_535));
    let artifact = memory_capture(&mut server, 100);
    let error = read_error(&mut server, &artifact.uri);
    assert_eq!((error.kind, error.message), (ErrorKind::NotHeld, needed_text(&artifact.uri, 65_536, 65_535)));
    finish(&mut server);
}

#[test]
fn ea_13_a_capture_never_held_says_why() {
    let cap = CHUNK_BYTES as u64;
    let n = chunks(2) + 10_000;
    let temp = TempDir::new("mem-never");
    let (mut server, _) = connect_cap(&temp.0, Some(cap));
    let artifact = memory_capture(&mut server, n);
    let error = read_error(&mut server, &artifact.uri);
    assert_eq!((error.kind, error.message), (ErrorKind::NotHeld, needed_text(&artifact.uri, 196_608, cap)), "three chunks of 42 768 samples at 4 bytes");
    let (manifest, _) = finish(&mut server);
    // The record is the one a large capacity gives (P1): the same history in a second Session.
    let temp = TempDir::new("mem-never-large");
    let (mut large, _) = connect_cap(&temp.0, None);
    let reference = memory_capture(&mut large, n);
    let held = manifest.artifacts.values().flatten().next().unwrap();
    assert_eq!((held.size_bytes, held.partial), (n as u64 * 4, false));
    assert_eq!((&held.hash, held.size_bytes, &held.continuity), (&reference.hash, reference.size_bytes, &reference.continuity));
    finish(&mut large);
}

#[test]
fn ea_13_an_allocation_failure_reads_as_not_held() {
    let temp = TempDir::new("mem-alloc");
    let (mut server, _) = connect_cap(&temp.0, None);
    store_of(&server).inject_alloc_failure(0);
    let artifact = memory_capture(&mut server, 100);
    let error = read_error(&mut server, &artifact.uri);
    assert_eq!(error.kind, ErrorKind::NotHeld);
    assert_eq!(
        error.message,
        format!("EA-13: {} was not held: the server could not allocate 65536 bytes; request with keep=True (sink.capture without sink.in_memory)", artifact.uri),
        "not the read-once text"
    );
    finish(&mut server);
}

#[test]
fn ea_13_an_unreported_mem_uri_is_not_found() {
    let temp = TempDir::new("mem-unreported");
    let (mut server, _) = connect_cap(&temp.0, None);
    let store = store_of(&server);
    for uri in ["mem:rec/capture_999", "mem:sha256:00", "mem:rec"] {
        assert_eq!(read_error(&mut server, uri).kind, ErrorKind::NotFound, "{uri}");
    }
    // A capture in progress: submitted, the Run not yet advanced (its id is the submit's).
    let (_, _, from) = status(&mut server);
    let id = dispatched(&mut server, capture_in_memory(chunks(2)));
    let Response::Status { run, .. } = ok(handle(&mut server, Request::Status {}, Vec::new())) else { panic!() };
    let run = run.as_str();
    let uri = format!("mem:{run}/rec/capture_{}", id.0);
    assert_eq!(read_error(&mut server, &uri).kind, ErrorKind::NotFound, "in progress");
    // A held capture the Run never reported: planted in the store, read before any announcement.
    let planted = MemKey::new(Ident::parse("rec").unwrap(), ActionId(777));
    assert!(store.begin(planted.clone(), 100));
    assert!(store.append(&planted, &[1; 100]));
    store.finish(&planted);
    assert_eq!(store.peek(&planted), Peek::Held { bytes: 100 });
    let spellings = ["rec/capture_777", "rec/capture_0777", "rec/capture_777/x", "REC/capture_777"].map(|tail| format!("mem:{run}/{tail}"));
    for uri in spellings.iter().map(String::as_str).chain(["mem:rec/capture_777"]) {
        assert_eq!(read_error(&mut server, uri).kind, ErrorKind::NotFound, "{uri}");
    }
    assert_eq!(store.peek(&planted), Peek::Held { bytes: 100 }, "the refused reads took nothing");
    // The real capture completes, is reported, and reads once.
    let artifact = announced_for(&mut server, id, from);
    assert_eq!(artifact.uri, uri);
    assert_eq!(read(&mut server, &uri).len() as u64, artifact.size_bytes);
    finish(&mut server);
}

/// A body writer that skips the frame's header line, probes the store's lock on every body slice and, after `pause_after` slices, hands control to the test.
struct GateWrite {
    store: CaptureStore,
    header_seen: bool,
    slices: Vec<Vec<u8>>,
    pause_after: usize,
    reached: Option<mpsc::Sender<()>>,
    go: mpsc::Receiver<()>,
}

impl Write for GateWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if !self.header_seen {
            self.header_seen = true;
            return Ok(buf.len());
        }
        assert!(self.store.is_unlocked(), "no store lock is held while a body is written (HD-17d)");
        self.slices.push(buf.to_vec());
        if self.slices.len() == self.pause_after {
            if let Some(reached) = self.reached.take() {
                reached.send(()).unwrap();
                recv_bounded(&self.go, "the writer's go");
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// `write_reply` of `handled` on a thread of its own, paused after `pause_after` body slices.
struct Gated {
    reached: mpsc::Receiver<()>,
    go: mpsc::Sender<()>,
    writer: std::thread::JoinHandle<(Vec<Vec<u8>>, Handled)>,
}

fn write_gated(handled: Handled, store: CaptureStore, pause_after: usize) -> Gated {
    let (reached_tx, reached) = mpsc::channel();
    let (go, go_rx) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        let mut gate = GateWrite { store, header_seen: false, slices: Vec::new(), pause_after, reached: Some(reached_tx), go: go_rx };
        write_reply(&mut gate, &handled).unwrap();
        (gate.slices, handled)
    });
    recv_bounded(&reached, "the writer paused");
    Gated { reached, go, writer }
}

impl Gated {
    /// Lets the writer go on and returns what it wrote and the reply it was writing.
    fn finish(self) -> (Vec<Vec<u8>>, Handled) {
        let _ = &self.reached;
        self.go.send(()).unwrap();
        let writer = self.writer;
        bounded("the paused writer finished", move || writer.join().unwrap())
    }
}

#[test]
fn ea_13_a_full_cap_body_in_hand_neither_blocks_the_run_nor_is_reused() {
    let temp = TempDir::new("mem-body-in-hand");
    let cap = 3 * CHUNK_BYTES as u64;
    let (mut server, _) = connect_cap(&temp.0, Some(cap));
    let store = store_of(&server);
    // No refill thread: a lock probe in the writer would otherwise see the other thread's short critical section as a held lock.
    store.inject_spawn_failure();
    let mut total_after_first = 0;
    for cycle in 0..2 {
        let a = memory_capture(&mut server, chunks(3));
        let handled = handle(&mut server, Request::Read { uri: a.uri.clone() }, Vec::new());
        assert_eq!(handled.body.size(), 3 * CHUNK_BYTES as u64);
        let stats = store.stats();
        assert_eq!((stats.out, stats.held), (3, 0), "the body is out of the cap, taken, not yet written");
        let gated = write_gated(handled, store.clone(), 2);
        // While the writer is paused with the body, the Run goes on: B fills the whole capacity and is announced.
        let (server_back, b) = bounded("an insert while a body is being written", move || {
            let b = memory_capture(&mut server, chunks(3));
            (server, b)
        });
        server = server_back;
        assert_eq!(store.peek(&mem_key(&b.uri)), Peek::Held { bytes: 3 * CHUNK_BYTES as u64 }, "the body is outside the cap");
        let stats = store.stats();
        assert_eq!(stats.out, 3, "the chunks are still the body's");
        assert!(stats.total <= 6, "{stats:?}");
        let (slices, handled) = gated.finish();
        assert_eq!(slices.len(), 3);
        assert!(slices.iter().all(|slice| slice.len() == CHUNK_BYTES));
        assert_eq!(Some(ContentHash::of_bytes(&slices.concat())), a.hash, "the body is A's bytes, not B's");
        drop(handled);
        assert_eq!(store.stats().out, 0);
        assert_eq!(Some(ContentHash::of_bytes(&read(&mut server, &b.uri))), b.hash, "B reads once");
        store.audit().unwrap();
        if cycle == 0 {
            total_after_first = store.stats().total;
        } else {
            assert_eq!(store.stats().total, total_after_first, "the pool is reused, it does not grow per cycle");
        }
    }
    finish(&mut server);
}

#[test]
fn ea_13_a_body_that_cannot_be_written_ends_the_session_through_serve() {
    let temp = TempDir::new("mem-write-fails");
    let (now, rate) = session_clock();
    let requests = [
        Request::Hello { protocol: 2 },
        Request::Connect { profile: None, initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None },
        Request::Submit { action: capture_in_memory(100) },
        // The wait for the announcement comes first: else the read is `not_found` and writes no body.
        Request::WaitFor { kinds: vec![written()], from: 0, within: Some(seconds(now, rate, 3)), until: None },
    ];
    let mut input: Vec<String> = requests.iter().map(frame_of).collect();
    input.push(frame_of(&Request::Read { uri: "mem:@RUN@/rec/capture_1".to_owned() }));
    input.push(frame_of(&Request::Submit { action: capture_in_memory(100) }));
    let output = Arc::new(Mutex::new(Vec::new()));
    let result = serve(Script::reader(input, &output), FailingWriter { output: output.clone(), body_next: false, body_written: 0 }, config(&temp.0));
    assert!(result.is_err(), "serve returns the write error, not an Exit: {result:?}");
    // The frames up to the read's header, then 300 of its 400 body bytes and nothing after.
    let output = output.lock().unwrap().clone();
    let (mut at, mut frames) = (0, Vec::new());
    let present = loop {
        let end = at + output[at..].iter().position(|byte| *byte == b'\n').expect("a frame header");
        let frame: ReplyFrame = serde_json::from_slice(&output[at..end]).unwrap();
        at = end + 1;
        let size = frame.body_bytes as usize;
        let last = matches!(frame.reply, Reply::Result(Response::Read { .. }));
        let named = frame.body_bytes;
        frames.push(frame);
        if last {
            break (named, output.len() - at);
        }
        at += size;
    };
    assert_eq!(present, (400, 300), "the header named 400 bytes and 300 were written, and no later frame follows");
    // `serve` dropped its server on the error: the Manifest names the client's departure and records no trailing submit.
    let manifest = written_manifest(&temp.0.join(format!("session-{}-0", std::process::id())));
    assert_eq!(manifest.termination.reason, client_disconnect());
    assert_eq!(manifest.action_log.len(), 1, "the capture's submit only: the trailing submit was not served");
}

/// A `Write` that takes every frame up to the `read` reply's header, accepts the first 300 bytes of the body however its writes are cut (a short write, `Ok(n)`), and fails on the next call.
struct FailingWriter {
    output: Arc<Mutex<Vec<u8>>>,
    body_next: bool,
    body_written: usize,
}

impl Write for FailingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut output = self.output.lock().unwrap();
        if self.body_next {
            let n = buf.len().min(300 - self.body_written);
            if n == 0 {
                return Err(std::io::Error::other("the pipe broke"));
            }
            output.extend_from_slice(&buf[..n]);
            self.body_written += n;
            return Ok(n);
        }
        self.body_next = serde_json::from_slice::<ReplyFrame>(buf).is_ok_and(|frame| matches!(frame.reply, Reply::Result(Response::Read { .. })));
        output.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The primary root's instant and rate of a throwaway Session of the default profile (`serve` scripts are written before their Session exists).
fn session_clock() -> (TimePoint, Rational) {
    // Its own runs directory, so its Manifest is never the one a test looks for in its own.
    let temp = TempDir::new("session-clock");
    let (mut server, now) = connected(&temp.0);
    let (_, rate, _) = status(&mut server);
    finish(&mut server);
    (now, rate)
}

#[test]
fn ea_13_the_borrowed_reply_keeps_the_chunks_out_until_handled_drops() {
    let temp = TempDir::new("mem-borrowed");
    let (mut server, _) = connect_cap(&temp.0, None);
    let store = store_of(&server);
    let artifact = memory_capture(&mut server, chunks(2));
    let handled = handle(&mut server, Request::Read { uri: artifact.uri.clone() }, Vec::new());
    // A writer that fails on the body: the borrowed reply still owns the chunks.
    struct Broken;
    impl Write for Broken {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if buf.len() == CHUNK_BYTES { Err(std::io::Error::other("the pipe broke")) } else { Ok(buf.len()) }
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    assert!(write_reply(&mut Broken, &handled).is_err());
    assert_eq!(store.stats().out, 2, "a failed write returns nothing: the reply owns the chunks");
    let error = read_error(&mut server, &artifact.uri);
    assert_eq!((error.kind, error.message), (ErrorKind::NotHeld, once_text(&artifact.uri)), "read once: no give-back");
    drop(handled);
    let stats = store.stats();
    assert_eq!((stats.out, stats.free >= 2), (0, true), "the chunks return when the reply is dropped");
    finish(&mut server);
}

#[test]
fn ea_13_every_capture_in_memory_is_read_past_the_event_bound() {
    let temp = TempDir::new("mem-past-bound");
    let mut server = bounded_session(&temp.0, 1, &[]);
    let artifacts: Vec<_> = (0..3).map(|_| memory_capture(&mut server, 100)).collect();
    for artifact in &artifacts {
        assert_eq!(Some(ContentHash::of_bytes(&read(&mut server, &artifact.uri))), artifact.hash, "{}", artifact.uri);
    }
    finish(&mut server);
}

#[test]
fn ea_06_connect_capture_memory_is_in_the_schema() {
    let schemas = ezsdr_server::protocol::document_schemas();
    let text = |name: &str| serde_json::to_string(&schemas[name]).unwrap();
    assert!(text("request_frame").contains("capture_memory_bytes"), "Connect carries it");
    assert!(text("reply_frame").contains("capture_memory_bytes"), "Connected carries it");
    assert!(text("reply_frame").contains("not_held"), "ErrorKind has it");
}

#[test]
fn ea_13_a_capture_in_memory_has_the_same_reply_frame_as_a_file() {
    let temp = TempDir::new("mem-frame");
    let (now, rate) = session_clock();
    // Two receive channels in one stream: a three-chunk capture of 24 576 two-channel samples at 4 bytes.
    let initial = Some(BTreeMap::from([(
        "radio".to_owned(),
        ResourceInit { rx: vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0), ChannelRef::Number(1)], ..StreamInit::default() }], tx: Vec::new() },
    )]));
    let n = 3 * CHUNK_BYTES as i64 / 8;
    let requests = [
        Request::Hello { protocol: 2 },
        Request::Connect { profile: None, initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None },
        Request::Submit { action: capture_in_memory(n) },
        Request::WaitFor { kinds: vec![written()], from: 0, within: Some(seconds(now, rate, 3)), until: None },
        Request::Read { uri: "mem:@RUN@/rec/capture_1".to_owned() },
        Request::Read { uri: "mem:@RUN@/rec/capture_1".to_owned() },
        Request::Finish {},
    ];
    struct Tee(Arc<Mutex<Vec<u8>>>);
    impl Write for Tee {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    struct Counting(Vec<usize>, Arc<Mutex<Vec<u8>>>);
    impl Write for Counting {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.push(buf.len());
            self.1.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    // The frames and their bodies through a buffer; the sizes of the writes through a second serve of the same script.
    let input: Vec<String> = requests.iter().map(frame_of).collect();
    let output = Arc::new(Mutex::new(Vec::new()));
    let exit = serve(Script::reader(input.clone(), &output), Tee(output.clone()), config(&temp.0)).unwrap();
    assert_eq!(exit, Exit::Replied);
    let mut replies = BufReader::new(Cursor::new(output.lock().unwrap().clone()));
    let frames: Vec<_> = std::iter::from_fn(|| reply_from(&mut replies)).collect();
    let Reply::Result(Response::Waited { event: Some(event), .. }) = &frames[3].0.reply else { panic!("{:?}", frames[3].0.reply) };
    let artifact = serde_json::from_value::<CaptureWrittenPayload>(event.payload.clone()).unwrap().artifact;
    assert_eq!(artifact.size_bytes, 3 * CHUNK_BYTES as u64);
    assert!(matches!(frames[4].0.reply, Reply::Result(Response::Read {})) && frames[4].0.body_bytes == artifact.size_bytes, "{:?}", frames[4].0);
    assert_eq!(frames[4].0.body_bytes, artifact.size_bytes);
    assert_eq!(Some(ContentHash::of_bytes(&frames[4].1)), artifact.hash, "the body is the capture's bytes");
    let error = error_of(&frames[5].0);
    assert_eq!(error.kind, ErrorKind::NotHeld);
    assert_eq!(frames[5].0.body_bytes, 0, "an error reply carries no body");
    let temp = TempDir::new("mem-frame-writes");
    let output = Arc::new(Mutex::new(Vec::new()));
    let mut counting = Counting(Vec::new(), output.clone());
    serve(Script::reader(input, &output), &mut counting, config(&temp.0)).unwrap();
    assert!(counting.0.iter().all(|size| *size <= CHUNK_BYTES.max(64 * 1024)), "no write exceeds a chunk: {:?}", counting.0.iter().max());
    assert_eq!(counting.0.iter().filter(|size| **size == CHUNK_BYTES).count(), 3, "three body writes of one chunk each");
}

/// The `radio` of the UHD profile on the fake device, with a second recorder `rec2` on its second receive stream.
fn two_recorder_profile(dir: &Path) -> serde_json::Value {
    let mut profile = uhd_profile(dir);
    profile["bindings"]["rec2"] = json!({
        "module": { "id": "ezsdr.sink.capture", "version": { "major": 1, "minor": 2, "patch": 0 } },
        "selector": { "dir": dir.to_string_lossy() },
        "feed": { "port": { "component": "radio", "port": "rx1" }, "policy": "drop_oldest", "capacity": 64 }
    });
    profile["environment"]["radio.rf_envelope"]["tx_enabled"] = json!([true, true]);
    profile["placements"]["links"].as_array_mut().unwrap().push(json!({
        "link": { "id": "ezsdr.link.host", "version": { "major": 1, "minor": 0, "patch": 0 } },
        "from": { "component": "radio", "port": "rx1" },
        "to": { "component": "rec2", "port": "in" }
    }));
    profile
}

/// A second pattern: sample `k` is `(2(k + 1), k + 1) / 4096`.
fn ramp_b(len: usize) -> Vec<u8> {
    (0..len)
        .flat_map(|k| {
            let v = (k + 1) as f32 / 4096.0;
            let [a, b] = on_the_sc16_grid([2.0 * v, v]);
            a.to_le_bytes().into_iter().chain(b.to_le_bytes())
        })
        .collect()
}

fn repeat_on(stream: &str) -> SessionAction {
    SessionAction::Vocabulary { ns: Namespace::parse("radio").unwrap(), verb: Ident::parse("start_repeat").unwrap(), target: resource("radio", stream), at: None, params: BTreeMap::new() }
}

fn two_streams() -> Initial {
    let stream = |number, channel| StreamInit { number: Some(number), channels: vec![ChannelRef::Number(channel)], ..StreamInit::default() };
    Some(BTreeMap::from([("radio".to_owned(), ResourceInit { rx: vec![stream(0, 0), stream(1, 1)], tx: vec![stream(0, 0), stream(1, 1)] })]))
}

/// Whether `captured` is `sent` repeated, from some offset, sample for sample (the fake loops transmit to receive exactly, UR-33).
fn is_the_repeat_of(captured: &[u8], sent: &[u8]) -> bool {
    let (captured, sent) = (complex(captured), complex(sent));
    (0..sent.len()).any(|offset| captured.iter().enumerate().all(|(index, sample)| *sample == sent[(offset + index) % sent.len()]))
}

/// A timed capture in memory of `n` samples on `output`, 20 ms of root ticks ahead of the Run's instant.
fn memory_capture_soon(server: &mut Server, output: &str, n: i64) -> ActionId {
    let (now, _, _) = status(server);
    let at = TimePoint::new(now.domain(), ticks_of(now) + 20_000_000);
    let SessionAction::Vocabulary { ns, verb, target, params, .. } = capture_in_memory_on(output, n) else { unreachable!() };
    dispatched(server, SessionAction::Vocabulary { ns, verb, target, at: Some(at), params })
}

/// A device-paced Session of the two-recorder profile with `cap` bytes of capture memory.
fn two_recorder_session(cap: u64, name: &str) -> (Server, TempDir) {
    let temp = TempDir::new(name);
    let (mut server, _) = fake_server(&temp.0);
    let Response::Connected { capture_memory_bytes, .. } = ok(handle(
        &mut server,
        Request::Connect { profile: Some(two_recorder_profile(&temp.0)), initial: two_streams(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: Some(cap) },
        Vec::new(),
    )) else {
        panic!("connect")
    };
    assert_eq!(capture_memory_bytes, cap);
    (server, temp)
}

#[test]
fn ea_13_two_recorders_share_one_capture_memory() {
    // The Runs are device-paced: every wait for an announcement is inside one bound per Session (note 51).
    bounded("two recorders, both held", || {
        let (wave_a, wave_b) = (ramp(1_000), ramp_b(1_000));
        // (1) Two chunks, one per recorder, both held, read in reverse order.
        let (mut server, _temp) = two_recorder_session(2 * CHUNK_BYTES as u64, "two-recorders");
        let store = store_of(&server);
        submit(&mut server, repeat_on("tx/s0"), wave_a.clone());
        submit(&mut server, repeat_on("tx/s1"), wave_b.clone());
        let (_, _, from) = status(&mut server);
        let id_a = memory_capture_soon(&mut server, "rec", cf32_chunks(1));
        let id_b = memory_capture_soon(&mut server, "rec2", cf32_chunks(1));
        let artifact_a = announced_for(&mut server, id_a, from);
        let artifact_b = announced_for(&mut server, id_b, from);
        let Response::Status { run, .. } = ok(handle(&mut server, Request::Status {}, Vec::new())) else { panic!() };
        let run = run.as_str();
        assert_ne!(artifact_a.hash, artifact_b.hash, "the precondition: the two channels carry different samples");
        assert_eq!((artifact_a.uri.as_str(), artifact_b.uri.as_str()), (format!("mem:{run}/rec/capture_{}", id_a.0).as_str(), format!("mem:{run}/rec2/capture_{}", id_b.0).as_str()));
        assert!(matches!(store.peek(&mem_key(&artifact_a.uri)), Peek::Held { .. }) && matches!(store.peek(&mem_key(&artifact_b.uri)), Peek::Held { .. }), "both held at two chunks");
        let body_b = read(&mut server, &artifact_b.uri);
        let body_a = read(&mut server, &artifact_a.uri);
        assert_eq!((Some(ContentHash::of_bytes(&body_a)), Some(ContentHash::of_bytes(&body_b))), (artifact_a.hash.clone(), artifact_b.hash.clone()));
        assert!(is_the_repeat_of(&body_a, &wave_a) && !is_the_repeat_of(&body_a, &wave_b), "rec holds channel 0's pattern");
        assert!(is_the_repeat_of(&body_b, &wave_b) && !is_the_repeat_of(&body_b, &wave_a), "rec2 holds channel 1's pattern");
        finish(&mut server);
    });
    bounded("two recorders, one chunk", || {
        let (wave_a, wave_b) = (ramp(1_000), ramp_b(1_000));
        // (2) One chunk, sequential: B evicts A, so one store serves both recorders.
        let (mut server, _temp) = two_recorder_session(CHUNK_BYTES as u64, "one-chunk");
        submit(&mut server, repeat_on("tx/s0"), wave_a);
        submit(&mut server, repeat_on("tx/s1"), wave_b);
        let (_, _, from) = status(&mut server);
        let id_a = memory_capture_soon(&mut server, "rec", cf32_chunks(1));
        let artifact_a = announced_for(&mut server, id_a, from);
        let id_b = memory_capture_soon(&mut server, "rec2", cf32_chunks(1));
        let artifact_b = announced_for(&mut server, id_b, from);
        let error = read_error(&mut server, &artifact_a.uri);
        assert_eq!((error.kind, error.message), (ErrorKind::NotHeld, evicted_text(&artifact_a.uri, CHUNK_BYTES as u64)), "A was evicted by B");
        assert_eq!(Some(ContentHash::of_bytes(&read(&mut server, &artifact_b.uri))), artifact_b.hash);
        finish(&mut server);
    });
}

#[test]
fn ea_13_device_paced_reads_and_inserts_lose_and_duplicate_nothing() {
    let temp = TempDir::new("mem-paced");
    let (mut server, _) = fake_server(&temp.0);
    let Response::Connected { .. } = ok(handle(
        &mut server,
        Request::Connect { profile: Some(uhd_profile(&temp.0)), initial: loopback(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: Some(4 * CHUNK_BYTES as u64) },
        Vec::new(),
    )) else {
        panic!("connect")
    };
    let store = store_of(&server);
    store.inject_spawn_failure();
    submit(&mut server, repeat_on("tx/s0"), ramp(1_000));
    // Every wait for an announcement is bounded (note 51): a Run that stops would otherwise hang the suite.
    let one_chunk_capture = |server: &mut Server| {
        let (_, _, from) = status(server);
        let id = memory_capture_soon(server, "rec", 2_000);
        announced_for(server, id, from)
    };
    let paced = |server: Server| {
        bounded("a paced capture", move || {
            let mut server = server;
            let artifact = one_chunk_capture(&mut server);
            (server, artifact)
        })
    };
    // Eight captures, each read at once: every hash matches, none is lost.
    for _ in 0..8 {
        let artifact;
        (server, artifact) = paced(server);
        assert_eq!(Some(ContentHash::of_bytes(&read(&mut server, &artifact.uri))), artifact.hash);
    }
    // Eight with no read: the first four are evicted in completion order, the last four read once each.
    let mut artifacts = Vec::new();
    for _ in 0..8 {
        let artifact;
        (server, artifact) = paced(server);
        artifacts.push(artifact);
    }
    for artifact in &artifacts[..4] {
        let error = read_error(&mut server, &artifact.uri);
        assert_eq!((error.kind, error.message), (ErrorKind::NotHeld, evicted_text(&artifact.uri, 4 * CHUNK_BYTES as u64)), "{}", artifact.uri);
    }
    for artifact in &artifacts[4..] {
        assert_eq!(Some(ContentHash::of_bytes(&read(&mut server, &artifact.uri))), artifact.hash, "{}", artifact.uri);
    }
    // A body of two chunks, written one slice at a time: a capture is requested, waited for and announced between the slices.
    let (server_back, long) = bounded("a two-chunk paced capture", move || {
        let (_, _, from) = status(&mut server);
        let id = memory_capture_soon(&mut server, "rec", cf32_chunks(2));
        let long = announced_for(&mut server, id, from);
        (server, long)
    });
    server = server_back;
    let handled = handle(&mut server, Request::Read { uri: long.uri.clone() }, Vec::new());
    let gated = write_gated(handled, store.clone(), 1);
    let (server_back, inserted) = bounded("an insert between two slices of a body", move || {
        let artifact = one_chunk_capture(&mut server);
        (server, artifact)
    });
    server = server_back;
    assert_eq!(store.peek(&mem_key(&inserted.uri)), Peek::Held { bytes: 16_000 }, "the insert was not blocked by the write");
    let (slices, handled) = gated.finish();
    assert_eq!(Some(ContentHash::of_bytes(&slices.concat())), long.hash, "the body written across the insert is the capture's");
    drop(handled);
    store.audit().unwrap();
    finish(&mut server);
}

/// Advances the Run by `ms` milliseconds of its primary root.
fn advance_ms(server: &mut Server, ms: u64) {
    let (now, rate, _) = status(server);
    let ticks = (u128::from(rate.num()) * u128::from(ms)).div_ceil(u128::from(rate.den()) * 1_000) as i64;
    ok(handle(server, Request::Advance { to: None, by: Some(Duration::new(now.domain(), ticks)) }, Vec::new()));
}

#[test]
fn ea_14_a_child_in_memory_capture_is_refused_and_parent_bytes_survive() {
    let temp = TempDir::new("mem-child");
    let (mut server, _) = connect_cap(&temp.0, None);
    let store = store_of(&server);
    let a = memory_capture(&mut server, 100);
    assert_eq!(store.stats().held, 1);
    let mut spec = receive_spec(1_000);
    spec["schedule"] = json!([{
        "at": { "clock": "radio", "offset_ticks": 1_000 },
        "action": { "kind": "command", "target": { "kind": "output", "output": "rec" }, "ns": "sink", "verb": "capture", "params": { "sink.capture_samples": 100, "sink.in_memory": true } }
    }]);
    let Response::Ran { manifest: Some(child), .. } = ok(run_child(&mut server, spec, None, Some(10_000_000))) else { panic!("the child ran") };
    let rejected: Vec<_> = child.events.delivered.iter().filter(|event| event.kind.as_str() == "sink.REQUEST_REJECTED").collect();
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert!(rejected[0].payload["reason"].as_str().unwrap().contains("HD-14: this Run holds no capture in memory"), "{:?}", rejected[0].payload);
    let artifacts: Vec<_> = child.artifacts.values().flatten().collect();
    assert!(!artifacts.is_empty() && artifacts.iter().all(|artifact| artifact.uri.starts_with("file://")), "{artifacts:?}");
    assert_eq!(read(&mut server, &artifacts[0].uri).len() as u64, artifacts[0].size_bytes, "a file result is readable");
    assert_eq!(store.stats().held, 1, "the parent's bytes were not touched");
    assert_eq!(Some(ContentHash::of_bytes(&read(&mut server, &a.uri))), a.hash, "and read once with the right hash");
    status(&mut server);
    assert!(matches!(store.peek(&mem_key(&memory_capture(&mut server, 100).uri)), Peek::Held { .. }), "a later Session capture is held");
    finish(&mut server);
}

/// What a Session recorded of three captures, read as `policy` says, on a store of `cap` bytes.
fn history(cap: Option<u64>, policy: &str) -> (serde_json::Value, serde_json::Value, serde_json::Value) {
    let temp = TempDir::new(&format!("mem-history-{policy}"));
    let (mut server, _) = connect_cap(&temp.0, cap);
    let c1 = memory_capture(&mut server, 100);
    if policy == "at_once" {
        read(&mut server, &c1.uri);
    }
    memory_capture(&mut server, 100);
    memory_capture(&mut server, 100);
    if policy == "after_c3" {
        read(&mut server, &c1.uri);
    }
    let (manifest, _) = finish(&mut server);
    // A `mem:` URI names its Run, the one thing two histories differ in by right.
    let run = format!("mem:{}/", manifest.run.id.as_str());
    let same = |value: serde_json::Value| serde_json::from_str(&value.to_string().replace(&run, "mem:RUN/")).unwrap();
    (same(serde_json::to_value(&manifest.artifacts).unwrap()), same(serde_json::to_value(&manifest.events).unwrap()), serde_json::to_value(&manifest.action_log).unwrap())
}

#[test]
fn ea_13_a_history_does_not_depend_on_when_a_capture_was_read() {
    let reference = history(None, "unread");
    for (cap, policy) in [(None, "at_once"), (None, "after_c3"), (Some(CHUNK_BYTES as u64), "evicted"), (Some(0), "never_held")] {
        assert_eq!(history(cap, policy), reference, "{policy}: the Manifest's artifacts, events and action log do not change with the store's verdict");
    }
}

#[test]
fn ea_15_the_session_end_keeps_the_record_and_releases_the_store() {
    // (1) A held and unread, B in progress at `finish`: both are in the Manifest, B partial, with the record a file capture of the same request gives.
    let temp = TempDir::new("mem-end");
    let (mut server, _) = connect_cap(&temp.0, None);
    let dir = server.dir().unwrap().to_path_buf();
    let probe = store_of(&server).probe();
    let a = memory_capture(&mut server, 100);
    dispatched(&mut server, capture_in_memory(chunks(4)));
    advance_ms(&mut server, 20);
    let (manifest, _) = finish(&mut server);
    drop(server);
    let artifacts: Vec<_> = manifest.artifacts.values().flatten().collect();
    assert_eq!(artifacts.len(), 2, "{artifacts:?}");
    assert_eq!((artifacts[0].hash.clone(), artifacts[0].partial), (a.hash.clone(), false));
    assert!(artifacts[1].partial && artifacts[1].size_bytes > 0, "B is partial");
    assert_eq!((data_files(&dir), data_files(&dir.join("captures"))), (0, 0));
    assert!(!probe.alive() && probe.refill_ended(), "the store's last owner went with the Session");
    let temp = TempDir::new("mem-end-file");
    let (mut reference, _) = connect_cap(&temp.0, None);
    submit(&mut reference, capture(chunks(4)), Vec::new());
    advance_ms(&mut reference, 20);
    let (reference, _) = finish(&mut reference);
    let file = reference.artifacts.values().flatten().next().unwrap();
    assert_eq!(
        (&artifacts[1].hash, artifacts[1].size_bytes, artifacts[1].partial),
        (&file.hash, file.size_bytes, file.partial),
        "a partial capture in memory is the record of the same capture in a file"
    );
    // (2) A Session dropped without finish writes the same kind of record.
    let temp = TempDir::new("mem-end-drop");
    let (mut dropped, _) = connect_cap(&temp.0, None);
    let dir = dropped.dir().unwrap().to_path_buf();
    let c = memory_capture(&mut dropped, 100);
    drop(dropped);
    let written = written_manifest(&dir);
    assert_eq!(written.termination.reason, client_disconnect());
    assert_eq!(written.artifacts.values().flatten().next().unwrap().hash, c.hash);
    // (3) A fresh Session starts empty: both Sessions run the same Actions, and each URI names its own Run, so neither takes the other's for its own capture.
    let loopback_session = |name: &str| {
        let temp = TempDir::new(name);
        let mut server = greeted(&temp.0);
        connect_profile(&mut server, ezsdr_server::default_profile(&temp.0.join("captures").to_string_lossy()), loopback()).expect("connects");
        (server, temp)
    };
    let (mut first, _first_dir) = loopback_session("mem-end-one");
    submit(&mut first, repeat(), ramp_b(1_000));
    advance_ms(&mut first, 20);
    let first_capture = memory_capture(&mut first, 100);
    let (mut fresh, _fresh_dir) = loopback_session("mem-end-two");
    submit(&mut fresh, repeat(), ramp(1_000));
    advance_ms(&mut fresh, 20);
    assert_eq!(read_error(&mut fresh, &first_capture.uri).kind, ErrorKind::NotFound, "the first Session's URI is no artifact here before this Session's own capture");
    let own = memory_capture(&mut fresh, 100);
    assert_ne!(own.uri, first_capture.uri, "the URI names the Run");
    assert_eq!(own.uri.split_once("/").map(|(_, rest)| rest), first_capture.uri.split_once("/").map(|(_, rest)| rest), "all else is the same after the same Actions");
    assert_eq!(read_error(&mut fresh, &first_capture.uri).kind, ErrorKind::NotFound, "the first Session's URI takes nothing of this one's");
    assert_ne!(own.hash, first_capture.hash, "with other bytes");
    let bytes = read(&mut fresh, &own.uri);
    assert_eq!(Some(ContentHash::of_bytes(&bytes)), own.hash, "the URI names this Session's own bytes");
    assert_eq!(read(&mut first, &first_capture.uri).len(), bytes.len());
    finish(&mut first);
    // (5) The capacity is in no profile and no Manifest.
    let (manifest, path) = finish(&mut fresh);
    assert!(!serde_json::to_string(&manifest).unwrap().contains("capture_memory"));
    assert!(!std::fs::read_to_string(path).unwrap().contains("capture_memory"));
    assert!(!serde_json::to_string(&manifest.binding).unwrap().contains("capture_memory"));
}

#[test]
fn ea_13_the_control_path_never_allocates_and_the_sink_arms_the_refill() {
    let temp = TempDir::new("mem-arm");
    let (mut server, _) = connect_cap(&temp.0, None);
    let store = store_of(&server);
    // Nothing arms: a file capture, a refused value, a wrong target.
    dispatched(&mut server, capture(10));
    dispatched(&mut server, capture_in_memory(0));
    dispatched(&mut server, capture_in_memory(-1));
    let _ = submit(&mut server, capture_in_memory_on("nope", 10), Vec::new());
    assert!(!store.stats().refill_started, "only an accepted in-memory request arms");
    // The control path allocates and touches nothing: the refill thread is held before its first chunk, and `submit` has returned.
    let gate = store.pause_refill(RefillPoint::BeforeAlloc);
    let (_, _, from) = status(&mut server);
    let id = dispatched(&mut server, capture_in_memory(10_000));
    let stats = store.stats();
    assert_eq!((stats.total, stats.refill_allocs), (0, 0), "submit allocated nothing");
    announced_for(&mut server, id, from);
    recv_bounded(&gate.reached, "the refill thread reached its first chunk");
    gate.go.send(()).unwrap();
    store.quiesce();
    assert!(store.stats().refill_allocs > 0, "after the Run went on, the refill thread filled its reserve");
    finish(&mut server);

    // An over-cap request arms on acceptance and is not held; the reserve is bounded by the capacity.
    let temp = TempDir::new("mem-arm-over");
    let (mut server, _) = connect_cap(&temp.0, Some(2 * CHUNK_BYTES as u64));
    let store = store_of(&server);
    let id = dispatched(&mut server, capture_in_memory(chunks(10)));
    advance_ms(&mut server, 20);
    store.quiesce();
    assert!(store.stats().total <= 2, "{:?}", store.stats());
    assert_eq!(store.peek(&MemKey::new(Ident::parse("rec").unwrap(), id)), Peek::NotHeld(NotHeld::Needed { bytes: 10 * CHUNK_BYTES as u64, cap: 2 * CHUNK_BYTES as u64 }));
    finish(&mut server);

    // i64::MAX samples: the estimate saturates, nothing panics, the capture is never held.
    let temp = TempDir::new("mem-arm-max");
    let (mut server, _) = connect_cap(&temp.0, None);
    let id = dispatched(&mut server, capture_in_memory(i64::MAX));
    advance_ms(&mut server, 20);
    assert!(matches!(store_of(&server).peek(&MemKey::new(Ident::parse("rec").unwrap(), id)), Peek::NotHeld(NotHeld::Needed { bytes: u64::MAX, .. })));
    finish(&mut server);
}

// ---------------------------------------------------------------- RX-5: connected envelopes and Session feeds (EA-10e)

fn connected_response(dir: &Path, profile: serde_json::Value, initial: Initial) -> (Server, Response) {
    let mut server = greeted(dir);
    let response = ok(handle(&mut server, Request::Connect { profile: Some(profile), initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    (server, response)
}

fn replay_fake_server(dir: &Path) -> Server {
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, replay: Some(FakeReplayConfig::default()), ..FakeConfig::default() }));
    let held = device.clone();
    let open: ezsdr_server::OpenDevice = Arc::new(move |_args: &str| Ok(held.clone() as Arc<dyn Device>));
    let mut server = Server::new(Config { open_device: Some(open), ..config(dir) });
    ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
    server
}

#[test]
fn ea_10e_connected_gives_each_radio_its_envelope() {
    let radio = EventSource::Node { node: ResourceId::parse("radio").unwrap() };
    let usrp = EventSource::Node { node: ResourceId::parse("usrp").unwrap() };
    // A Mock host radio: no replay member, and only the radio is in `envelopes`.
    let temp = TempDir::new("env-mock-host");
    let profile = ezsdr_server::default_profile(&temp.0.to_string_lossy());
    let (mut server, response) = connected_response(&temp.0, profile, rx0());
    let Response::Connected { envelopes, .. } = response else { panic!() };
    assert_eq!(envelopes.len(), 1, "only Provider radios: {:?}", envelopes.keys().collect::<Vec<_>>());
    let (manifest, _) = finish(&mut server);
    let section = manifest.section(&radio, "ezsdr.radio.mock.envelope").expect("the Mock envelope section");
    assert_eq!(envelopes.get("radio"), Some(section));
    assert!(section.get("replay").is_none(), "{section}");

    // A Mock receive Replay radio: the same section with `replay.rx`.
    let temp = TempDir::new("env-mock-replay");
    let mut profile = ezsdr_server::default_profile(&temp.0.to_string_lossy());
    profile["bindings"]["radio"]["selector"]["rx_replay"] = json!(true);
    profile["bindings"]["radio"]["selector"]["link_gbps"] = json!([10]);
    let (mut server, response) = connected_response(&temp.0, profile, rx0());
    let Response::Connected { envelopes, .. } = response else { panic!() };
    assert_eq!(envelopes.len(), 1);
    let (manifest, _) = finish(&mut server);
    let section = manifest.section(&radio, "ezsdr.radio.mock.envelope").expect("the Mock envelope section");
    assert_eq!(envelopes.get("radio"), Some(section));
    assert!(section["replay"]["rx"].is_object(), "{section}");

    // UHD on the FakeDevice with receive Replay.
    let temp = TempDir::new("env-uhd-replay");
    let mut server = replay_fake_server(&temp.0);
    let mut profile = uhd_profile(&temp.0);
    profile["bindings"]["radio"]["selector"]["rx_replay"] = json!(true);
    profile["bindings"]["radio"]["selector"]["link_gbps"] = json!([10]);
    let Response::Connected { envelopes, .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(profile), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    assert_eq!(envelopes.len(), 1);
    let (manifest, _) = finish(&mut server);
    let section = manifest.section(&usrp, "ezsdr.radio.uhd.envelope").expect("the UHD envelope section");
    assert_eq!(envelopes.get("radio"), Some(section));
    assert!(section["replay"]["rx"].is_object(), "{section}");
}

fn feed_profile(dir: &Path, selector: serde_json::Value, capacity: u32, port: &str) -> serde_json::Value {
    let mut profile = ezsdr_server::default_profile(&dir.to_string_lossy());
    for (key, value) in selector.as_object().expect("selector keys") {
        profile["bindings"]["radio"]["selector"][key.as_str()] = value.clone();
    }
    profile["bindings"]["rec"]["feed"]["capacity"] = json!(capacity);
    profile["bindings"]["rec"]["feed"]["port"]["port"] = json!(port);
    profile["placements"]["links"][0]["from"]["port"] = json!(port);
    profile
}

fn recorded_feed_capacity(profile: &serde_json::Value) -> u64 {
    profile["bindings"]["rec"]["feed"]["capacity"].as_u64().expect("a feed capacity")
}

fn mock_feed_session(dir: &Path, profile: serde_json::Value) -> (u64, u64) {
    let (mut server, response) = connected_response(dir, profile, rx0());
    let Response::Connected { profile: used, .. } = response else { panic!("connect") };
    let connected = recorded_feed_capacity(&used);
    let (manifest, _) = finish(&mut server);
    (connected, recorded_feed_capacity(&manifest.binding.body))
}

fn uhd_feed_session(dir: &Path, selector: serde_json::Value) -> (u64, u64) {
    let mut profile = uhd_profile(dir);
    for (key, value) in selector.as_object().expect("selector keys") {
        profile["bindings"]["radio"]["selector"][key.as_str()] = value.clone();
    }
    let mut server = replay_fake_server(dir);
    let Response::Connected { profile: used, .. } =
        ok(handle(&mut server, Request::Connect { profile: Some(profile), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    else {
        panic!("connect")
    };
    let connected = recorded_feed_capacity(&used);
    let (manifest, _) = finish(&mut server);
    (connected, recorded_feed_capacity(&manifest.binding.body))
}

#[test]
fn ea_10e_a_receive_replay_feed_is_lengthened() {
    let temp = TempDir::new("feed-lengthened");
    // 10 GbE at block_len 2 000: ceil(262 144 / 2 000) = 132 blocks, twice is 264.
    let profile = feed_profile(&temp.0, json!({ "rx_replay": true, "link_gbps": [10] }), 64, "rx0_sc16");
    assert_eq!(mock_feed_session(&temp.0, profile), (264, 264));
    // 1 GbE at block_len 2 000 from the cf32 view: ceil(65 536 / 2 000) = 33 blocks, twice is 66.
    let profile = feed_profile(&temp.0, json!({ "rx_replay": true, "link_gbps": [1] }), 64, "rx0");
    assert_eq!(mock_feed_session(&temp.0, profile), (66, 66));
    // UHD on the FakeDevice at 10 GbE and block_len 256: 262 144 / 256 = 1 024 blocks, twice is 2 048.
    assert_eq!(uhd_feed_session(&temp.0, json!({ "rx_replay": true, "link_gbps": [10], "block_len": 256 })), (2_048, 2_048));
    // A capacity already larger is kept.
    let profile = feed_profile(&temp.0, json!({ "rx_replay": true, "link_gbps": [10] }), 5_000, "rx0_sc16");
    assert_eq!(mock_feed_session(&temp.0, profile), (5_000, 5_000));
    // A host radio and a transmit-only Replay radio keep their 64.
    let profile = feed_profile(&temp.0, json!({ "link_gbps": [10] }), 64, "rx0_sc16");
    assert_eq!(mock_feed_session(&temp.0, profile), (64, 64));
    let profile = feed_profile(&temp.0, json!({ "tx_replay": true, "link_gbps": [10] }), 64, "rx0_sc16");
    assert_eq!(mock_feed_session(&temp.0, profile), (64, 64));
    // A capacity of 0 is refused as on a host radio, not lengthened.
    let refusals = [json!({ "rx_replay": true, "link_gbps": [10] }), json!({ "link_gbps": [10] })].map(|selector| {
        let profile = feed_profile(&temp.0, selector, 0, "rx0_sc16");
        let mut server = greeted(&temp.0);
        err(handle(&mut server, Request::Connect { profile: Some(profile), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()))
    });
    assert_eq!(refusals[0].kind, refusals[1].kind);
    assert!(format!("{:?}", refusals[0]).contains("SB-17"), "{:?}", refusals[0]);
    // A feed written as an array of its members is no feed (SB-9), whatever its capacity.
    let connect = |profile| {
        let mut server = greeted(&temp.0);
        let request = Request::Connect { profile: Some(profile), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None };
        let reply = handle(&mut server, request, Vec::new());
        (server, reply)
    };
    let as_array = |capacity: u32| {
        let mut profile = feed_profile(&temp.0, json!({ "rx_replay": true, "link_gbps": [10] }), capacity, "rx0_sc16");
        let feed = profile["bindings"]["rec"]["feed"].take();
        profile["bindings"]["rec"]["feed"] = json!([feed["port"], feed["policy"], feed["capacity"]]);
        profile
    };
    for capacity in [64, 300] {
        let (_server, reply) = connect(as_array(capacity));
        let error = err(reply);
        assert_eq!((error.kind, error.message.as_str()), (ErrorKind::Refused, "OV-10: /bindings/rec/feed is not of type \"object\", which the schema asks for"));
    }
    // A feed whose port is not one of the radio's receive ports is left alone: the connect fails at plan, and the binding it records keeps 64.
    let profile = feed_profile(&temp.0, json!({ "rx_replay": true, "link_gbps": [10] }), 64, "tx0");
    let mut server = greeted(&temp.0);
    let error = err(handle(&mut server, Request::Connect { profile: Some(profile), initial: rx0(), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new()));
    assert_eq!(error.kind, ErrorKind::Ended);
    let written: Manifest = serde_json::from_str(&std::fs::read_to_string(server.dir().unwrap().join("manifest.json")).unwrap()).unwrap();
    assert_eq!(recorded_feed_capacity(&written.binding.body), 64);
}

/// EA-7: the native Executor reads neither a `selector` nor a `profile`, so a binding that writes one is refused.
#[test]
fn ea_07_an_executor_binding_with_a_selector_or_a_profile_is_refused() {
    let temp = TempDir::new("exec-settings");
    for (member, value) in [("selector", json!({ "threads": 2 })), ("profile", json!({ "name": "fast" }))] {
        let mut profile = ezsdr_server::default_profile(&temp.0.to_string_lossy());
        profile["bindings"]["exec"] = json!({ "module": { "id": "ezsdr.exec.native" } });
        profile["bindings"]["exec"][member] = value;
        let refused = ezsdr_server::assemble(&profile, BTreeMap::new(), Vec::new(), None, None, None, Vec::new()).err().expect(member);
        assert_eq!(refused, "EA-7: exec: ezsdr.exec.native reads no `selector` and no `profile`; remove them");
    }
}

#[test]
fn se_05_ch_02_ch_13_a_run_refuses_an_output_s_name_at_validate() {
    let temp = TempDir::new("sim-output");
    let mut server = greeted(&temp.0);
    let mut profile = ezsdr_server::without_feeds(&ezsdr_server::default_profile(&temp.0.join("cap").to_string_lossy()));
    profile["placements"] = json!({ "links": [{ "link": { "id": "ezsdr.link.host" }, "from": { "component": "radio", "port": "rx0_sc16" }, "to": { "component": "rec", "port": "in" } }] });
    profile["environment"]["sim.faults"] = json!([{ "at_ns": 1, "fault": "rx_overflow", "target": "rec" }]);
    profile["environment"]["sim.channel"] = json!({ "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "rec", "rx_channel": 0, "gain_db": 0.0 }] });
    profile["environment"]["sim.radios"] = json!({ "rec": {} });
    let handled = handle(&mut server, Request::Run { spec: receive_spec(10), profile: Some(profile), inputs: Vec::new(), duration_ns: Some(1_000_000) }, Vec::new());
    let text = format!("{:?}", handled.reply);
    for refusal in ["SE-5: fault target rec", "CH-2: rec", "CH-13: rec"] {
        assert!(text.contains(&format!("{refusal} names no resource of this Run; its resources are `radio`")), "{refusal}: {text}");
    }
}
