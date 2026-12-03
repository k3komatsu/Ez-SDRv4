//! HD-17c diagnostic, not a gate: prints the resident set before and after the refill thread makes its reserve.
//! RSS is not an oracle (a counter shows the touch step ran, not that pages were touched), so nothing is asserted but the size of the pool.
//! Run: `cargo test -p ezsdr-sink-capture --test capture_store_rss -- --ignored --nocapture`.

use ezsdr_sink_capture::{CHUNK_BYTES, CaptureStore};

fn vm_rss_kb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("Linux /proc");
    status.lines().find_map(|line| line.strip_prefix("VmRSS:")).and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse().ok()).expect("VmRSS")
}

#[test]
#[ignore = "prints VmRSS for HD-17c's pre-touch; not a gate"]
fn n73_the_refill_reserve_is_resident() {
    let store = CaptureStore::new(1 << 30);
    let before = vm_rss_kb();
    store.arm();
    store.quiesce();
    let after = vm_rss_kb();
    let stats = store.stats();
    println!("RSS before {before} kB, after arm + quiesce {after} kB, pool {} chunks of {} bytes ({} kB)", stats.total, CHUNK_BYTES, stats.total * CHUNK_BYTES as u64 / 1024);
    assert!(stats.total > 0);
}
