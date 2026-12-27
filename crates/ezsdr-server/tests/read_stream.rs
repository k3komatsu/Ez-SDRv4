//! EA-13's streaming of a `read` body, alone in its own test binary: it measures the process's peak resident size (`VmHWM`),
//! which any other test of the process would raise.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use ezsdr_kernel::event::{EventKind, Target};
use ezsdr_kernel::session::SessionAction;
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_kernel::time::Duration;
use ezsdr_server::protocol::{ChannelRef, Reply, Request, ResourceInit, Response, StreamInit};
use ezsdr_server::test_support::write_reply;
use ezsdr_server::{Body, Config, Server};

/// The peak resident size of this process, in bytes (Linux).
fn vm_hwm() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse::<u64>().unwrap() * 1024
}

/// Counts what is written after the frame's header line, and keeps nothing.
#[derive(Default)]
struct Counting {
    header_done: bool,
    body: u64,
}

impl Write for Counting {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.header_done {
            self.body += bytes.len() as u64;
        } else if let Some(end) = bytes.iter().position(|byte| *byte == b'\n') {
            self.header_done = true;
            self.body += (bytes.len() - end - 1) as u64;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Removes the scratch directory when the test ends, whether or not its assertions held.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn call(server: &mut Server, request: Request) -> Response {
    match server.handle(request, Vec::new()).reply {
        Reply::Result(response) => response,
        Reply::Error(error) => panic!("{error:?}"),
    }
}

#[test]
fn ea_13_a_large_file_is_streamed_through_a_fixed_buffer() {
    // On /tmp (a tmpfs): the 3 GiB file is sparse, so it holds no data pages.
    let dir = std::env::temp_dir().join(format!("ezsdr-server-{}-read-stream", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let _scratch = Scratch(dir.clone());
    let mut server = Server::new(Config::new(dir.clone()));
    call(&mut server, Request::Hello { protocol: 2 });
    let initial = BTreeMap::from([("radio".to_owned(), ResourceInit { rx: vec![StreamInit { number: Some(0), channels: vec![ChannelRef::Number(0)], ..StreamInit::default() }], tx: Vec::new() })]);
    let Response::Connected { now, .. } = call(&mut server, Request::Connect { profile: None, initial: Some(initial), session_spec: None, inputs: Vec::new(), capture_memory_bytes: None }) else {
        panic!()
    };
    let capture = SessionAction::Vocabulary {
        ns: Namespace::parse("sink").unwrap(),
        verb: Ident::parse("capture").unwrap(),
        target: Target::Output { output: Ident::parse("rec").unwrap() },
        at: None,
        params: BTreeMap::from([(Key::parse("sink.capture_samples").unwrap(), Value::from(100))]),
    };
    call(&mut server, Request::Submit { action: capture });
    let written = EventKind::parse(ezsdr_sink::CAPTURE_WRITTEN).unwrap();
    let within = Duration::new(now.domain(), 1_000_000_000);
    let Response::Waited { event: Some(event), .. } = call(&mut server, Request::WaitFor { kinds: vec![written], from: 0, within: Some(within), until: None }) else { panic!("no capture") };
    let uri = event.payload["artifact"]["uri"].as_str().unwrap().to_owned();
    let path = PathBuf::from(uri.strip_prefix("file://").unwrap());

    let size: u64 = 3 << 30;
    std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(size).unwrap();
    let before = vm_hwm();
    let handled = server.handle(Request::Read { uri }, Vec::new());
    assert!(matches!(&handled.body, Body::File { len, .. } if *len == size));
    let mut sink = Counting::default();
    write_reply(&mut sink, &handled).unwrap();
    // Linux adds up per-CPU counts roughly for VmHWM, so a later reading can be a little below an earlier one.
    let grown = vm_hwm().saturating_sub(before);
    assert_eq!(sink.body, size, "the client receives every byte");
    assert!(grown < 64 << 20, "the peak resident size grew by {grown} bytes while a 3 GiB body was written");
}
