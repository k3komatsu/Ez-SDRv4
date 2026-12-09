//! Phase 10 stage E, sub-step S3b (RS-44d, EA-8, EA-13, EA-15): the server's keeper. A `Server` with the generator and the responder runs Specs under `generated_waveforms: keep`, and the tests look at
//! the files the shipped keeper leaves in the Session directory, at what `read` serves, and at the server's exit with a keeper that never returns.
//!
//! Every test that can wait on the keeper keeps its `Server` in a helper thread `V` (`Remote`) and holds only channels, so a mutant that hangs fails a `recv_timeout` instead of hanging the test.

mod observe;
mod support;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use ezsdr_acceptance::{generator, responder, rig};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::stream::BurstRecord;
use ezsdr_server::protocol::{ErrorKind, Reply, Request, Response};
use ezsdr_server::test_support::{KeeperSeam, keeper_seam};
use ezsdr_server::{Body, Config, Handled, Server};
use observe::{GeneratedCarrier, generated_carrier};
use serde_json::{Value as Json, json};
use support::section;

/// Every wait for something that must happen at once: its expiry is the failure.
const BOUND: Duration = Duration::from_secs(10);
/// A wait for a Run that ends only after RS-8a's 5 s of step 5.
const SLOW: Duration = Duration::from_secs(60);
/// The child's or Spec Run's length from its T0: long enough for the generator's timers (the first at 13.3 ms, each burst 3 ms later).
const DURATION_NS: u64 = 60_000_000;

fn server(temp: &rig::TempDir, seam: KeeperSeam) -> Server {
    let mut server = Server::new(Config { implementations: vec![responder::implementation(), generator::implementation()], ..Config::new(temp.0.join("runs")) });
    keeper_seam(&mut server, seam);
    result(server.handle(Request::Hello { protocol: 2 }, Vec::new()));
    server
}

fn result(handled: Handled) -> Response {
    match handled.reply {
        Reply::Result(response) => response,
        Reply::Error(error) => panic!("{error:?}"),
    }
}

/// The inputs' sizes and their bodies, in the order the request lists them.
fn inputs_of(c: &GeneratedCarrier) -> (Vec<u64>, Vec<u8>) {
    (c.inputs.values().map(|bytes| bytes.len() as u64).collect(), c.inputs.values().flatten().copied().collect())
}

fn spec_run_request(c: &GeneratedCarrier) -> (Request, Vec<u8>) {
    let (inputs, body) = inputs_of(c);
    (Request::Run { spec: c.spec.clone(), profile: Some(c.profile.clone()), inputs, duration_ns: Some(DURATION_NS) }, body)
}

fn child_request(c: &GeneratedCarrier) -> (Request, Vec<u8>) {
    let (inputs, body) = inputs_of(c);
    (Request::RunChild { spec: c.spec.clone(), profile: Some(c.profile.clone()), inputs, duration_ns: Some(DURATION_NS) }, body)
}

/// A Session on the carrier's radios and Authority with no Executor, which only a child places (the pattern of `v58_09_a_reactor_runs_in_a_child_run_of_a_session`); `c` supplies the documents only.
fn connect_request(c: &GeneratedCarrier) -> (Request, Vec<u8>) {
    let mut profile: Json = c.profile.clone();
    profile["bindings"].as_object_mut().unwrap().remove("exec");
    profile["bindings"]["rec"]["feed"] = ezsdr_acceptance::experiments::rx_feed("a", 0);
    profile["placements"] = json!({ "links": [c.profile["placements"]["links"][0].clone()] });
    (Request::Connect { profile: Some(profile), lease: None, initial: None, session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }, Vec::new())
}

/// The directories the server made under the runs directory of `temp`.
fn sessions(temp: &rig::TempDir) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(temp.0.join("runs")).map(|entries| entries.map(|entry| entry.unwrap().path()).collect()).unwrap_or_default();
    found.sort();
    found
}

/// The names in `dir` that the keeper may have made, sorted.
fn generated_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).filter(|name| name.starts_with("generated-")).collect();
    names.sort();
    names
}

fn bursts(manifest: &Manifest) -> Vec<BurstRecord> {
    serde_json::from_value(section(manifest, "dev_b", "ezsdr.radio.mock.bursts").clone()).unwrap()
}

fn uri_in(dir: &Path, name: &str) -> String {
    format!("file://{}", dir.join(name).display())
}

/// The hook between the keeper's write and its answer, as the test holds it. `reached` receives `m` when the keeper's thread stops there; sending on `proceed` lets it go on; `done` receives `m` when its attempt
/// ended (answered, and a file it must not leave removed); `exited` fires when the thread ends.
struct Gate {
    reached: Receiver<u64>,
    /// What the Session directory held at each `before_written` and the length of the file about to be reported: the file is complete and nothing else of the keeper's is there, or the order is wrong.
    published: Receiver<(Vec<String>, u64)>,
    proceed: Sender<()>,
    done: Receiver<u64>,
    exited: Receiver<()>,
}

fn gated() -> (KeeperSeam, Gate) {
    let (reached_tx, reached) = channel();
    let (proceed, proceed_rx) = channel::<()>();
    let (done_tx, done) = channel();
    let (published_tx, published) = channel();
    let (exited_tx, exited) = channel();
    let proceed_rx = Mutex::new(proceed_rx);
    let seam = KeeperSeam {
        between: Box::new(move |m| {
            let _ = reached_tx.send(m);
            let _ = proceed_rx.lock().unwrap().recv();
            Ok(())
        }),
        before_written: Box::new(move |_, path| {
            let _ = published_tx.send((generated_in(path.parent().unwrap()), std::fs::metadata(path).map_or(u64::MAX, |meta| meta.len())));
        }),
        done: Box::new(move |m| {
            let _ = done_tx.send(m);
        }),
        exited: Box::new(move || {
            let _ = exited_tx.send(());
        }),
        ..KeeperSeam::default()
    };
    (seam, Gate { reached, published, proceed, done, exited })
}

enum Command {
    Handle(Box<Request>, Vec<u8>),
    Drop,
}

/// A `Server` in a helper thread: requests go in by channel, replies come back by channel. A reply never arrives from a server whose request is still in progress.
struct Remote {
    commands: Sender<Command>,
    replies: Receiver<Option<(Reply, bool)>>,
}

impl Remote {
    fn spawn(server: Server) -> Remote {
        let (commands, incoming) = channel::<Command>();
        let (outgoing, replies) = channel();
        std::thread::spawn(move || {
            let mut server = Some(server);
            for command in incoming {
                let reply = match command {
                    Command::Handle(request, body) => server.as_mut().map(|server| {
                        let handled = server.handle(*request, body);
                        (handled.reply, handled.exit)
                    }),
                    Command::Drop => {
                        drop(server.take());
                        None
                    }
                };
                let _ = outgoing.send(reply);
            }
        });
        Remote { commands, replies }
    }

    fn send(&self, (request, body): (Request, Vec<u8>)) {
        self.commands.send(Command::Handle(Box::new(request), body)).unwrap();
    }

    /// The reply to the oldest request not yet answered, with whether the server exits after it.
    fn reply(&self, bound: Duration) -> (Response, bool) {
        match self.replies.recv_timeout(bound) {
            Ok(Some((Reply::Result(response), exit))) => (response, exit),
            Ok(Some((Reply::Error(error), _))) => panic!("{error:?}"),
            Ok(None) => panic!("the server was already dropped"),
            Err(RecvTimeoutError::Timeout) => panic!("no reply within {bound:?}"),
            Err(RecvTimeoutError::Disconnected) => panic!("the server's thread ended"),
        }
    }

    /// Drops the server on its thread and waits for it.
    fn drop_server(&self) {
        self.commands.send(Command::Drop).unwrap();
        assert!(matches!(self.replies.recv_timeout(BOUND), Ok(None)), "the server was not dropped within {BOUND:?}");
    }
}

fn read_file(server: &mut Server, uri: &str) -> Option<Vec<u8>> {
    let handled = server.handle(Request::Read { uri: uri.to_owned() }, Vec::new());
    match (handled.reply, handled.body) {
        (Reply::Result(Response::Read { size }), Body::File { file, len }) => {
            assert_eq!(size, len, "{uri}");
            let mut bytes = Vec::new();
            file.take(len).read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes.len() as u64, size, "{uri}");
            Some(bytes)
        }
        (Reply::Error(error), _) if matches!(error.kind, ErrorKind::NotFound) => None,
        (reply, _) => panic!("{reply:?}"),
    }
}

fn spec_ran(response: Response) -> Manifest {
    let Response::SpecRan { manifest, .. } = response else { panic!("not a Spec Run's reply") };
    *manifest
}

fn ran(response: Response) -> Manifest {
    let Response::Ran { manifest: Some(manifest), .. } = response else { panic!("the child was refused or has no Manifest") };
    *manifest
}

#[test]
fn ea_08_kept_waveforms_are_cf32_files_in_the_session_directory() {
    let temp = rig::TempDir::new("ea-08-cf32");
    let mut server = server(&temp, KeeperSeam::default());
    let c = generated_carrier(&temp, "keep", "seq:4", "fresh", 2);
    let (request, body) = spec_run_request(&c);
    let manifest = spec_ran(result(server.handle(request, body)));
    let dir = server.dir().unwrap().to_path_buf();
    let kept = &manifest.generated_waveforms.kept;
    assert_eq!((manifest.generated_waveforms.admitted, kept.len(), manifest.generated_waveforms.not_kept), (2, 2, 0), "{:?}", manifest.termination.cleanup_failures);
    let records = bursts(&manifest);
    for (n, (token, name)) in [(1, "seq"), (2, "seq")].into_iter().enumerate() {
        let file = &kept[n];
        assert_eq!(file.uri, uri_in(&dir, &format!("generated-{n}.cf32")), "kept in acceptance order, `m` counting the attempts");
        assert_eq!((file.kind.as_str(), file.id.as_str(), file.partial), ("ezsdr.generated", format!("generated_{n}").as_str(), false));
        assert!(file.marks.is_empty() && file.continuity.is_empty(), "{file:?}");
        // Three independent sources: the bytes the generator makes in the test, the file, and the Mock's record of the burst.
        let expected = generator::waveform_bytes(name, 4, 1, token, false);
        let on_disk = std::fs::read(dir.join(format!("generated-{n}.cf32"))).unwrap();
        assert_eq!(on_disk, expected, "token {token}");
        assert_eq!(file.size_bytes, expected.len() as u64);
        assert_eq!(ContentHash::of_bytes(&on_disk), file.hash);
        let record = records.iter().find(|record| record.waveform_hash.as_ref() == Some(&file.hash)).unwrap_or_else(|| panic!("no burst of token {token}: {records:?}"));
        assert_eq!(record.waveform_len, Some(4));
    }
    // The Session directory also holds the Manifest and any capture; this checks only the keeper's names.
    assert_eq!(generated_in(&dir), ["generated-0.cf32", "generated-1.cf32"], "no file the Manifest does not name remains");
}

/// The keeper answers the Kernel only after the file is complete, so no Manifest names a file before it is whole. The order is read at the keeper's own seam: the directory and the file's length as
/// `before_written` sees them, which no timing decides. There is no `.part` and no rename: the keeper writes the final name in place. The test's work between `reached` and `proceed` is a directory
/// listing, milliseconds: if it outlasted step 5's 5 s deadline (RS-8a) the late `written` would return `false` and the file would be removed.
#[test]
fn ea_08_the_keeper_names_the_file_only_once_it_is_complete() {
    let temp = rig::TempDir::new("ea-08-complete");
    let (seam, gate) = gated();
    let remote = Remote::spawn(server(&temp, seam));
    let c = generated_carrier(&temp, "keep", "a:4", "fresh", 1);
    remote.send(spec_run_request(&c));
    assert_eq!(gate.reached.recv_timeout(BOUND), Ok(0), "the keeper's thread reached the hook");
    let dir = sessions(&temp).remove(0);
    assert_eq!(generated_in(&dir), ["generated-0.cf32"], "the file is written in place: no `.part`, no other name");
    assert_eq!(std::fs::metadata(dir.join("generated-0.cf32")).unwrap().len(), 32, "4 samples of 8 bytes, written before the hook");
    gate.proceed.send(()).unwrap();
    assert_eq!(gate.published.recv_timeout(BOUND), Ok((vec!["generated-0.cf32".to_owned()], 32)), "complete before `written` was called");
    assert_eq!(gate.done.recv_timeout(BOUND), Ok(0));
    assert_eq!(generated_in(&dir), ["generated-0.cf32"]);
    let manifest = spec_ran(remote.reply(SLOW).0);
    assert_eq!(manifest.generated_waveforms.kept.len(), 1);
    assert_eq!(manifest.generated_waveforms.kept[0].uri, uri_in(&dir, "generated-0.cf32"));
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
}

/// A Session on `server` and two successive child Runs under `keep`: the first offers `a:4`, the second `b:4`. Returns the Session directory and the children's Manifests.
fn two_children(temp: &rig::TempDir, server: &mut Server) -> (PathBuf, Manifest, Manifest) {
    let (session_temp, second_temp) = (rig::TempDir::new("two-children-session"), rig::TempDir::new("two-children-second"));
    let session = generated_carrier(&session_temp, "keep", "a:4", "fresh", 1);
    result(server.handle(connect_request(&session).0, Vec::new()));
    let dir = server.dir().unwrap().to_path_buf();
    let first = generated_carrier(temp, "keep", "a:4", "fresh", 1);
    let (request, body) = child_request(&first);
    let one = ran(result(server.handle(request, body)));
    let second = generated_carrier(&second_temp, "keep", "b:4", "fresh", 1);
    let (request, body) = child_request(&second);
    let two = ran(result(server.handle(request, body)));
    (dir, one, two)
}

/// A Session whose directory holds a foreign file `generated-0.cf32` (known bytes) where attempt 0 goes, then two child Runs under `keep`: the first fails at that name and the foreign file is
/// unchanged; the second keeps its waveform under the next number, so a name is never reused.
#[test]
fn ea_08_a_foreign_file_at_the_name_is_preserved_and_fails_its_attempt() {
    let temp = rig::TempDir::new("ea-08-foreign");
    let (session_temp, second_temp) = (rig::TempDir::new("foreign-session"), rig::TempDir::new("foreign-second"));
    let mut server = server(&temp, KeeperSeam::default());
    let session = generated_carrier(&session_temp, "keep", "a:4", "fresh", 1);
    result(server.handle(connect_request(&session).0, Vec::new()));
    let dir = server.dir().unwrap().to_path_buf();
    let foreign = dir.join("generated-0.cf32");
    std::fs::write(&foreign, b"not ours").unwrap();

    let first = generated_carrier(&temp, "keep", "a:4", "fresh", 1);
    let (request, body) = child_request(&first);
    let one = ran(result(server.handle(request, body)));
    assert!(one.generated_waveforms.kept.is_empty(), "attempt 0 found a file at its name and failed");
    assert_eq!((one.generated_waveforms.admitted, one.generated_waveforms.not_kept), (1, 1));
    let hash = ContentHash::of_bytes(&generator::waveform_bytes("a", 4, 1, 1, false));
    let failures: Vec<_> = one.termination.cleanup_failures.iter().filter(|failure| failure.reason.contains("RS-44d")).collect();
    assert_eq!(failures.len(), 1, "{:?}", one.termination.cleanup_failures);
    assert!(failures[0].reason.contains("generated_0") && failures[0].reason.contains(&hash.to_string()) && failures[0].reason.contains("exists"), "{}", failures[0].reason);
    assert_eq!(std::fs::read(&foreign).unwrap(), b"not ours", "a file the keeper did not create is never removed or written");

    // A failure stops keeping only in its own Run: the second child keeps its waveform, and under the next number.
    let second = generated_carrier(&second_temp, "keep", "b:4", "fresh", 1);
    let (request, body) = child_request(&second);
    let two = ran(result(server.handle(request, body)));
    assert_eq!(two.generated_waveforms.kept.len(), 1, "{:?}", two.termination.cleanup_failures);
    assert_eq!(two.generated_waveforms.kept[0].uri, uri_in(&dir, "generated-1.cf32"), "`m` advanced at the failed attempt");
    assert_eq!(read_file(&mut server, &two.generated_waveforms.kept[0].uri).unwrap(), generator::waveform_bytes("b", 4, 1, 1, false));
    assert_eq!(generated_in(&dir), ["generated-0.cf32", "generated-1.cf32"], "a hole is allowed and a name is never reused");
    assert_eq!(std::fs::read(&foreign).unwrap(), b"not ours");
}

/// Sol M3: a foreign file that replaces the keeper's own after its write is never removed or overwritten. The keeper is parked after its write; its Run ends without the file (step 5's 5 s); the test
/// replaces the file at the path by a foreign one; the keeper is released, its `written` is refused, and it removes the path only if it is still the file it created.
#[test]
fn ea_08_a_file_put_at_our_name_after_our_write_is_never_removed() {
    let temp = rig::TempDir::new("ea-08-swapped");
    let (seam, gate) = gated();
    let remote = Remote::spawn(server(&temp, seam));
    let c = generated_carrier(&temp, "keep", "a:4", "fresh", 1);
    remote.send(spec_run_request(&c));
    assert_eq!(gate.reached.recv_timeout(BOUND), Ok(0));
    let manifest = spec_ran(remote.reply(SLOW).0);
    assert!(manifest.generated_waveforms.kept.is_empty() && manifest.generated_waveforms.not_kept == 1, "{:?}", manifest.generated_waveforms);
    let path = sessions(&temp).remove(0).join("generated-0.cf32");
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, b"foreign").unwrap();
    gate.proceed.send(()).unwrap();
    assert_eq!(gate.done.recv_timeout(BOUND), Ok(0), "the attempt ended after its refused `written`");
    assert_eq!(std::fs::read(&path).ok().as_deref(), Some(&b"foreign"[..]), "the foreign file stays");
}

/// Sol M2: the keeper holds at most its bound of offered, unanswered bytes across every Run of the server. Child 1 parks the keeper in its first write and ends without the file (step 5's 5 s); child 2's offer would pass the
/// bound and is refused at once, with the reason in its Manifest, not queued behind the stuck write; once the first write returns the bytes are no longer held, and child 3 keeps its file under the next number.
#[test]
fn ea_08_a_stuck_keeper_holds_at_most_its_bound_across_runs() {
    let temp = rig::TempDir::new("ea-08-bound");
    let (seam, gate) = gated();
    // A waveform of 4 samples is 32 bytes: one fits under 40, two do not.
    let remote = Remote::spawn(server(&temp, KeeperSeam { unwritten_bound: 40, ..seam }));
    let session_temp = rig::TempDir::new("bound-session");
    remote.send(connect_request(&generated_carrier(&session_temp, "keep", "a:4", "fresh", 1)));
    remote.reply(BOUND);
    remote.send(child_request(&generated_carrier(&temp, "keep", "a:4", "fresh", 1)));
    assert_eq!(gate.reached.recv_timeout(BOUND), Ok(0), "the keeper is parked in child 1's write");
    let one = ran(remote.reply(SLOW).0);
    assert_eq!(one.generated_waveforms.not_kept, 1);
    let (second_temp, third_temp) = (rig::TempDir::new("bound-second"), rig::TempDir::new("bound-third"));
    remote.send(child_request(&generated_carrier(&second_temp, "keep", "b:4", "fresh", 1)));
    let two = ran(remote.reply(BOUND).0);
    assert!(two.generated_waveforms.kept.is_empty() && two.generated_waveforms.not_kept == 1, "{:?}", two.generated_waveforms);
    let reasons: Vec<_> = two.termination.cleanup_failures.iter().map(|failure| (failure.reason.as_str(), failure.timed_out)).collect();
    assert!(reasons.iter().any(|(reason, _)| reason.contains("32 bytes behind (bound 40)")), "{reasons:?}");
    assert!(reasons.iter().all(|(_, timed_out)| !timed_out), "the refused offer was not queued behind the stuck write: {reasons:?}");
    gate.proceed.send(()).unwrap();
    assert_eq!(gate.done.recv_timeout(BOUND), Ok(0), "child 1's write returned and its refused `written` removed the file");
    gate.proceed.send(()).unwrap();
    remote.send(child_request(&generated_carrier(&third_temp, "keep", "c:4", "fresh", 1)));
    let three = ran(remote.reply(SLOW).0);
    let dir = sessions(&temp).remove(0);
    assert_eq!(three.generated_waveforms.kept.len(), 1, "{:?}", three.termination.cleanup_failures);
    assert_eq!(three.generated_waveforms.kept[0].uri, uri_in(&dir, "generated-1.cf32"), "child 2's refused offer used no number");
    assert_eq!(generated_in(&dir), ["generated-1.cf32"]);
}

#[test]
fn ea_08_an_io_error_after_the_write_removes_our_file_and_leaves_a_hole() {
    let temp = rig::TempDir::new("ea-08-io");
    // The bound (40 bytes) holds one 32-byte waveform, not two: if the failed write's bytes stayed counted as held, child 2's offer would be refused.
    let seam = KeeperSeam { between: Box::new(|m| if m == 0 { Err(std::io::Error::other("injected")) } else { Ok(()) }), unwritten_bound: 40, ..KeeperSeam::default() };
    let mut server = server(&temp, seam);
    let (dir, one, two) = two_children(&temp, &mut server);
    assert!(one.generated_waveforms.kept.is_empty() && one.generated_waveforms.not_kept == 1, "{:?}", one.generated_waveforms);
    assert!(one.termination.cleanup_failures.iter().any(|failure| failure.reason.contains("RS-44d") && failure.reason.contains("injected")), "{:?}", one.termination.cleanup_failures);
    assert_eq!(two.generated_waveforms.kept.len(), 1, "{:?}", two.termination.cleanup_failures);
    assert_eq!(two.generated_waveforms.kept[0].uri, uri_in(&dir, "generated-1.cf32"), "no hole is filled");
    assert_eq!(generated_in(&dir), ["generated-1.cf32"], "the file the keeper created is gone");
}

#[test]
fn ea_08_a_late_written_is_refused_and_the_file_is_removed() {
    let temp = rig::TempDir::new("ea-08-late");
    let (seam, gate) = gated();
    let remote = Remote::spawn(server(&temp, seam));
    let c = generated_carrier(&temp, "keep", "a:4", "fresh", 1);
    remote.send(spec_run_request(&c));
    assert_eq!(gate.reached.recv_timeout(BOUND), Ok(0));
    // The keeper stays at the hook past step 5's 5 s (RS-8a) and the assembly: the Run ends without the file.
    let manifest = spec_ran(remote.reply(SLOW).0);
    let dir = sessions(&temp).remove(0);
    assert!(manifest.generated_waveforms.kept.is_empty() && manifest.generated_waveforms.not_kept == 1, "{:?}", manifest.generated_waveforms);
    gate.proceed.send(()).unwrap();
    // `done` is sent after the answer and the removal, so checking the directory before it would prove nothing.
    assert_eq!(gate.done.recv_timeout(BOUND), Ok(0));
    assert_eq!(generated_in(&dir), Vec::<String>::new(), "the keeper wrote the file, `written` returned false and the keeper removed it");
}

#[test]
fn ea_13_read_serves_a_kept_waveform_and_only_a_reported_one() {
    // (a) A Spec Run.
    let temp = rig::TempDir::new("ea-13-spec");
    let mut server = server(&temp, KeeperSeam::default());
    let c = generated_carrier(&temp, "keep", "a:4", "fresh", 1);
    let (request, body) = spec_run_request(&c);
    let manifest = spec_ran(result(server.handle(request, body)));
    let dir = server.dir().unwrap().to_path_buf();
    let kept = &manifest.generated_waveforms.kept;
    assert_eq!(kept.len(), 1, "{:?}", manifest.termination.cleanup_failures);
    assert_eq!(read_file(&mut server, &kept[0].uri).as_deref(), Some(generator::waveform_bytes("a", 4, 1, 1, false).as_slice()));
    std::fs::write(dir.join("stray.cf32"), b"x").unwrap();
    for other in [uri_in(&dir, "stray.cf32"), uri_in(&dir, "manifest.json"), format!("file://{}/../{}/generated-0.cf32", dir.display(), dir.file_name().unwrap().to_string_lossy())] {
        assert_eq!(read_file(&mut server, &other), None, "{other}");
    }

    // (b) A Session with two successive child Runs: distinct names and bytes, and the first's file is still served after the second ended.
    let temp = rig::TempDir::new("ea-13-children");
    let mut server = self::server(&temp, KeeperSeam::default());
    let (dir, one, two) = two_children(&temp, &mut server);
    let (first, second) = (&one.generated_waveforms.kept, &two.generated_waveforms.kept);
    assert!(first.len() == 1 && second.len() == 1, "{:?} {:?}", one.termination.cleanup_failures, two.termination.cleanup_failures);
    assert_eq!((first[0].uri.clone(), second[0].uri.clone()), (uri_in(&dir, "generated-0.cf32"), uri_in(&dir, "generated-1.cf32")));
    assert_ne!(first[0].hash, second[0].hash);
    assert_eq!(read_file(&mut server, &first[0].uri).as_deref(), Some(generator::waveform_bytes("a", 4, 1, 1, false).as_slice()), "the first child's file after the second child");
    assert_eq!(read_file(&mut server, &second[0].uri).as_deref(), Some(generator::waveform_bytes("b", 4, 1, 1, false).as_slice()));
}

#[test]
fn ea_15_a_wedged_keeper_does_not_wedge_the_server_s_exit() {
    let temp = rig::TempDir::new("ea-15-wedged");
    let (seam, gate) = gated();
    let remote = Remote::spawn(server(&temp, seam));
    let session_temp = rig::TempDir::new("wedged-session");
    let session = generated_carrier(&session_temp, "keep", "a:4", "fresh", 1);
    remote.send(connect_request(&session));
    remote.reply(BOUND);
    let c = generated_carrier(&temp, "keep", "a:4", "fresh", 1);
    remote.send(child_request(&c));
    assert_eq!(gate.reached.recv_timeout(BOUND), Ok(0), "the keeper's thread is parked between its write and its report");
    // Step 5 gives up after RS-8a's 5 s and the child's Manifest comes back without the file.
    let child = ran(remote.reply(SLOW).0);
    assert_eq!(child.generated_waveforms.not_kept, 1);
    assert!(child.termination.cleanup_failures.iter().any(|failure| failure.timed_out), "{:?}", child.termination.cleanup_failures);
    // The exit does not wait for the keeper: the reply to `finish` and the server's drop both come with `proceed` unsent.
    remote.send((Request::Finish {}, Vec::new()));
    let (finished, exit) = remote.reply(BOUND);
    assert!(matches!(finished, Response::Finished { .. }) && exit);
    remote.drop_server();
    gate.proceed.send(()).unwrap();
    assert_eq!(gate.done.recv_timeout(BOUND), Ok(0));
    assert_eq!(gate.exited.recv_timeout(BOUND), Ok(()), "the keeper's thread ends once its write has returned");
    let dir = sessions(&temp).remove(0);
    assert_eq!(generated_in(&dir), Vec::<String>::new(), "its late `written` was refused and the file removed");
}

/// A server that is still alive after `end` ended its last Run: the keeper's thread, which has written its one waveform, must end because the keeper was closed, not because the server was dropped (EA-8).
fn the_keeper_ends_while_the_server_lives(name: &str, end: impl FnOnce(&mut Server, &rig::TempDir)) {
    let temp = rig::TempDir::new(name);
    let (seam, gate) = gated();
    gate.proceed.send(()).unwrap();
    let mut server = server(&temp, seam);
    end(&mut server, &temp);
    assert_eq!(gate.exited.recv_timeout(BOUND), Ok(()), "the keeper's thread ends while the server is alive");
    assert_eq!(gate.done.try_recv(), Ok(0), "after writing its waveform");
}

/// A Session and one child Run under `keep` on `server`.
fn a_session_with_one_kept_child(server: &mut Server, temp: &rig::TempDir) {
    let session_temp = rig::TempDir::new("ends-session");
    let session = generated_carrier(&session_temp, "keep", "a:4", "fresh", 1);
    result(server.handle(connect_request(&session).0, Vec::new()));
    let child = generated_carrier(temp, "keep", "a:4", "fresh", 1);
    let (request, body) = child_request(&child);
    assert_eq!(ran(result(server.handle(request, body))).generated_waveforms.kept.len(), 1);
}

#[test]
fn ea_08_the_keeper_ends_when_a_spec_run_ends() {
    the_keeper_ends_while_the_server_lives("ea-08-ends-run", |server, temp| {
        let (request, body) = spec_run_request(&generated_carrier(temp, "keep", "a:4", "fresh", 1));
        assert_eq!(spec_ran(result(server.handle(request, body))).generated_waveforms.kept.len(), 1);
    });
}

#[test]
fn ea_08_the_keeper_ends_when_the_session_finishes() {
    the_keeper_ends_while_the_server_lives("ea-08-ends-finish", |server, temp| {
        a_session_with_one_kept_child(server, temp);
        assert!(matches!(result(server.handle(Request::Finish {}, Vec::new())), Response::Finished { .. }));
    });
}

#[test]
fn ea_08_the_keeper_ends_when_the_client_disconnects() {
    the_keeper_ends_while_the_server_lives("ea-08-ends-disconnect", |server, temp| {
        a_session_with_one_kept_child(server, temp);
        server.disconnect();
    });
}
