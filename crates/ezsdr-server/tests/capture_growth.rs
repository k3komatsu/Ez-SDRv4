//! OQ1 (note 53): how much server memory and Manifest text one capture's record costs. It prints numbers and asserts nothing about them; the figures go to KL-52.
//!
//! One process per row, so one process's `VmHWM` never hides another's. Each row builds the Session with the same capacity, arms the store and waits (`quiesce`, bounded) for
//! its pool to settle before it counts anything; the pool is asserted to be `min(256, capacity in chunks)` at the start and at the end, so every row, the baseline included,
//! has the same pool (`pool_start`, `pool_end`). A baseline advances the Run by `N73_GROWTH_IDLE_TICKS`, the `run_ticks` a row with captures printed, so both have run for the same time. Two workloads, with
//! `N73_GROWTH_READ`: 1 reads each capture at once (the store is empty at the end; the capacity is 4 GiB), 0 reads none and sets the capacity to 4 chunks, so that all but the
//! last four captures are evicted and each leaves a tombstone. The record's cost is the difference of a row and its baseline, per capture: Δrss_kb / captures and
//! Δmanifest_bytes / captures, both upper bounds (they include allocator retention: freed memory the process has not given back); `held_chunks` and `out_chunks` are the bytes still held (not records); `finish_peak_kb - rss_kb` is the peak while the Manifest is assembled.
//!
//! ```text
//! for c in 1 2; do for r in 1 0; do for n in 0 300; do N73_GROWTH_CHANNELS=$c N73_GROWTH_READ=$r N73_GROWTH_CAPTURES=$n \
//!   cargo test -p ezsdr-server --test capture_growth -- --ignored --nocapture; done; done; done
//! ```

use std::collections::BTreeMap;

use ezsdr_kernel::event::{EventKind, Target};
use ezsdr_kernel::session::{Outcome, SessionAction};
use ezsdr_kernel::spec::{Ident, Key, Namespace, Value};
use ezsdr_server::protocol::{ChannelRef, Reply, Request, ResourceInit, Response, StreamInit};
use ezsdr_server::{Config, Server};

fn ok(server: &mut Server, request: Request) -> Response {
    match server.handle(request, Vec::new()).reply {
        Reply::Result(response) => response,
        Reply::Error(error) => panic!("{error:?}"),
    }
}

fn status_kb(field: &str) -> u64 {
    let text = std::fs::read_to_string("/proc/self/status").expect("/proc/self/status");
    let line = text.lines().find(|line| line.starts_with(field)).unwrap_or_else(|| panic!("no {field}"));
    line.split_whitespace().nth(1).and_then(|number| number.parse().ok()).expect("a number of kB")
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|value| value.parse().ok()).unwrap_or(default)
}

#[test]
#[ignore = "prints numbers for KL-52 (OQ1)"]
fn n73_record_growth_per_capture() {
    let channels = env_u64("N73_GROWTH_CHANNELS", 1);
    let captures = env_u64("N73_GROWTH_CAPTURES", 0);
    let read = env_u64("N73_GROWTH_READ", 1) != 0;
    let dir = std::env::temp_dir().join(format!("ezsdr-growth-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut server = Server::new(Config::new(dir.clone()));
    ok(&mut server, Request::Hello { protocol: 2 });
    let initial = Some(BTreeMap::from([(
        "radio".to_owned(),
        ResourceInit { rx: vec![StreamInit { number: Some(0), channels: (0..channels as u32).map(ChannelRef::Number).collect(), ..StreamInit::default() }], tx: Vec::new() },
    )]));
    let cap = if read { 4 << 30 } else { 4 * 64 * 1024 };
    ok(&mut server, Request::Connect { profile: None, initial, session_spec: None, inputs: Vec::new(), capture_memory_bytes: Some(cap) });
    // The baseline and every row arm the store and wait for the pool to stop growing.
    let store = ezsdr_server::test_support::capture_store(&server).expect("a Session");
    store.arm();
    // The refill thread's reserve is 256 chunks (HD-17c), and the pool never exceeds the capacity.
    let expected_pool = 256.min(cap / (64 * 1024));
    store.quiesce();
    assert_eq!(store.stats().total, expected_pool, "the pool at the start");
    let Response::Status { now: start, .. } = ok(&mut server, Request::Status {}) else { panic!() };
    let idle = env_u64("N73_GROWTH_IDLE_TICKS", 0);
    if idle > 0 {
        ok(&mut server, Request::Advance { to: None, by: Some(ezsdr_kernel::time::Duration::new(start.domain(), idle as i64)) });
    }
    let written = EventKind::parse(ezsdr_sink::CAPTURE_WRITTEN).unwrap();
    let mut cursor = 0;
    for _ in 0..captures {
        let action = SessionAction::Vocabulary {
            ns: Namespace::parse("sink").unwrap(),
            verb: Ident::parse("capture").unwrap(),
            target: Target::Output { output: Ident::parse("rec").unwrap() },
            at: None,
            params: BTreeMap::from([
                (Key::parse("sink.capture_samples").unwrap(), Value::from(100_i64)),
                (Key::parse("sink.in_memory").unwrap(), Value::Scalar(ezsdr_kernel::spec::Scalar::Bool(true))),
            ]),
        };
        let Response::Submitted { entry, .. } = ok(&mut server, Request::Submit { action }) else { panic!() };
        assert!(matches!(entry.outcome, Outcome::Admitted { .. }));
        let Response::Status { now, root_rate, .. } = ok(&mut server, Request::Status {}) else { panic!() };
        let within = ezsdr_kernel::time::Duration::new(now.domain(), root_rate.num() as i64 / root_rate.den() as i64);
        let Response::Waited { index: Some(index), event: Some(event), .. } = ok(&mut server, Request::WaitFor { kinds: vec![written.clone()], from: cursor, within: Some(within), until: None })
        else {
            panic!("a capture was not announced")
        };
        cursor = index + 1;
        let uri = event.payload["artifact"]["uri"].as_str().unwrap().to_owned();
        if read {
            let handled = server.handle(Request::Read { uri }, Vec::new());
            assert!(matches!(handled.reply, Reply::Result(Response::Read { .. })), "{:?}", handled.reply);
        }
    }
    store.quiesce();
    let stats = store.stats();
    assert_eq!(stats.total, expected_pool, "the pool at the end");
    let Response::Status { now: end, .. } = ok(&mut server, Request::Status {}) else { panic!() };
    let run_ticks = end.ticks_in(end.domain()).unwrap() - start.ticks_in(start.domain()).unwrap();
    let rss_kb = status_kb("VmRSS:");
    // Reset the peak before `finish`, so VmHWM then is the peak of assembling the Manifest.
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    let handled = server.handle(Request::Finish {}, Vec::new());
    let Reply::Result(Response::Finished { path: Some(path), .. }) = handled.reply else { panic!("{:?}", handled.reply) };
    let finish_peak_kb = status_kb("VmHWM:");
    let manifest_bytes = std::fs::metadata(path).unwrap().len();
    println!(
        "GROWTH channels={channels} captures={captures} read={read} rss_kb={rss_kb} pool_start={expected_pool} pool_end={} run_ticks={run_ticks} held_chunks={} out_chunks={} evicted={} finish_peak_kb={finish_peak_kb} manifest_bytes={manifest_bytes}",
        stats.total, stats.held, stats.out, stats.evicted
    );
    let _ = std::fs::remove_dir_all(dir);
}
