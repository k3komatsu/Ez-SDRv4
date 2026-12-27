//! HD-17: the store alone, with bytes given by hand. A "chunk" of a fixture is `K` bytes of a
//! deterministic pattern, so exact bytes are compared, not lengths; every test calls `audit` after
//! each store-changing step. Threads meet at channels with a bound (note 51), never at a sleep.

use std::io::{self, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use ezsdr_kernel::event::ActionId;
use ezsdr_kernel::id::RunId;
use ezsdr_kernel::spec::Ident;
use ezsdr_sink_capture::{CHUNK_BYTES, CaptureStore, MemKey, NotHeld, Peek, RefillPoint, Take, Taken};

const K: usize = CHUNK_BYTES;
const REFILL_LOW: u64 = 64;
const REFILL_HIGH: u64 = 256;
const BOUND: Duration = Duration::from_secs(10);

/// A test bound that expired: the infra marker (note 51), then the failure.
fn infra(name: &str, message: &str) -> ! {
    let _ = io::stderr().write_all(format!("EZSDR-INFRA: {name}: {message}\n").as_bytes());
    panic!("EZSDR-INFRA: {name}: {message}");
}

/// Runs `f` on a thread and waits for it, bounded; a panic in it is a failure, an expiry an infra failure.
fn bounded<T: Send + 'static>(name: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(BOUND) {
        Ok(value) => {
            let _ = handle.join();
            value
        }
        Err(RecvTimeoutError::Disconnected) => match handle.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => panic!("{name}: the thread returned nothing"),
        },
        Err(RecvTimeoutError::Timeout) => infra(name, "did not return"),
    }
}

fn recv<T>(rx: &Receiver<T>, name: &str) -> T {
    match rx.recv_timeout(BOUND) {
        Ok(value) => value,
        Err(RecvTimeoutError::Disconnected) => panic!("{name}: the other thread ended"),
        Err(RecvTimeoutError::Timeout) => infra(name, "no message"),
    }
}

fn pat(id: u8, i: usize) -> u8 {
    (i as u32).wrapping_mul(31).wrapping_add(u32::from(id).wrapping_mul(7)).wrapping_add((i >> 8) as u32) as u8
}

fn pattern(id: u8, from: usize, len: usize) -> Vec<u8> {
    (from..from + len).map(|i| pat(id, i)).collect()
}

fn key(output: &str, action: u64) -> MemKey {
    MemKey::new(Ident::parse(output).expect("an output id"), ActionId(action))
}

/// One capture being fed by hand: `push` appends the next bytes of its pattern.
struct Rec {
    key: MemKey,
    id: u8,
    written: usize,
}

impl Rec {
    fn new(action: u64, id: u8) -> Rec {
        Rec { key: key("rec", action), id, written: 0 }
    }

    fn begin(&self, store: &CaptureStore, estimate: usize) -> bool {
        store.begin(self.key.clone(), estimate as u64)
    }

    fn push(&mut self, store: &CaptureStore, len: usize) -> bool {
        let ok = store.append(&self.key, &pattern(self.id, self.written, len));
        self.written += len;
        store.audit().expect("the store stays consistent");
        ok
    }

    /// `chunks` whole chunks, one append each.
    fn push_chunks(&mut self, store: &CaptureStore, chunks: usize) -> bool {
        (0..chunks).all(|_| self.push(store, K))
    }

    fn finish(&self, store: &CaptureStore) {
        store.finish(&self.key);
        store.audit().expect("the store stays consistent");
    }

    fn expected(&self) -> Vec<u8> {
        pattern(self.id, 0, self.written)
    }

    /// begin, `blocks` of `K` bytes each, finish.
    fn run(store: &CaptureStore, action: u64, id: u8, blocks: &[usize]) -> Rec {
        let mut rec = Rec::new(action, id);
        assert!(rec.begin(store, blocks.iter().sum::<usize>() * K));
        for &n in blocks {
            assert!(rec.push(store, n * K));
        }
        rec.finish(store);
        rec
    }
}

/// Records every `write` call as one slice.
#[derive(Default)]
struct Slices(Vec<Vec<u8>>);

impl Write for Slices {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.push(buf.to_vec());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn bytes_of(taken: &Taken) -> Vec<u8> {
    let mut slices = Slices::default();
    taken.write_to(&mut slices).expect("a body writes");
    slices.0.concat()
}

fn take_bytes(store: &CaptureStore, key: &MemKey) -> Taken {
    match store.take(key) {
        Take::Bytes(taken) => taken,
        other => panic!("{:?} should hold its bytes, got {other:?}", key),
    }
}

fn held(store: &CaptureStore, rec: &Rec) -> bool {
    matches!(store.peek(&rec.key), Peek::Held { .. })
}

#[test]
fn hd_17_a_capture_is_held_in_whole_chunks_and_read_back_exactly() {
    let store = CaptureStore::new(100 * K as u64);
    let mut action = 0;
    for size in [1, K - 1, K, K + 1, 2 * K, 2 * K + 1] {
        for cut in [1, 1_000, K + 7] {
            action += 1;
            let mut rec = Rec::new(action, 3);
            assert!(rec.begin(&store, size));
            while rec.written < size {
                assert!(rec.push(&store, cut.min(size - rec.written)));
            }
            rec.finish(&store);
            assert_eq!(store.peek(&rec.key), Peek::Held { bytes: size as u64 }, "size {size} cut {cut}");
            let taken = take_bytes(&store, &rec.key);
            assert_eq!(taken.len(), size as u64);
            let mut slices = Slices::default();
            taken.write_to(&mut slices).unwrap();
            assert!(slices.0.iter().all(|slice| slice.len() <= K), "every write is at most one chunk");
            assert_eq!(slices.0.len(), size.div_ceil(K), "one write per chunk, the last cut to the length (size {size})");
            assert_eq!(slices.0.concat(), rec.expected(), "size {size} cut {cut}");
        }
    }
}

#[test]
fn hd_17_the_cap_counts_whole_chunks_and_the_refusal_states_the_rounded_charge() {
    let store = CaptureStore::new(4 * K as u64);
    let tiny: Vec<Rec> = (1..=4)
        .map(|n| {
            let mut rec = Rec::new(n, n as u8);
            assert!(rec.begin(&store, 1));
            assert!(rec.push(&store, 1));
            rec.finish(&store);
            rec
        })
        .collect();
    assert!(tiny.iter().all(|rec| held(&store, rec)), "four one-byte captures fill four chunks");
    assert_eq!(store.stats().held, 4);
    let mut fifth = Rec::new(5, 5);
    assert!(fifth.begin(&store, 1));
    assert!(fifth.push(&store, 1));
    fifth.finish(&store);
    assert_eq!(store.peek(&tiny[0].key), Peek::Evicted, "the oldest goes");
    assert!(tiny[1..].iter().all(|rec| held(&store, rec)) && held(&store, &fifth));

    let small = CaptureStore::new(K as u64 - 1);
    assert!(!small.begin(key("rec", 1), 1), "a cap below one chunk holds nothing");
    assert_eq!(small.peek(&key("rec", 1)), Peek::NotHeld(NotHeld::Needed { bytes: K as u64, cap: K as u64 - 1 }), "the rounded charge, not 1");

    let one = CaptureStore::new(K as u64);
    let mut first = Rec::new(1, 1);
    assert!(first.begin(&one, 1) && first.push(&one, 1));
    first.finish(&one);
    assert!(held(&one, &first));
    let mut second = Rec::new(2, 2);
    assert!(second.begin(&one, 1));
    assert!(second.push(&one, 1));
    second.finish(&one);
    assert_eq!(one.peek(&first.key), Peek::Evicted);

    let odd = CaptureStore::new(70_000);
    assert_eq!(odd.cap_bytes(), 70_000);
    let mut a = Rec::new(1, 1);
    assert!(a.begin(&odd, 1) && a.push(&odd, 1));
    a.finish(&odd);
    let mut b = Rec::new(2, 2);
    assert!(b.begin(&odd, 1) && b.push(&odd, 1));
    b.finish(&odd);
    assert!(!(held(&odd, &a) && held(&odd, &b)), "70 000 bytes are one effective chunk");
}

#[test]
fn hd_17_eviction_takes_the_oldest_completed_capture_only_when_memory_is_needed() {
    let store = CaptureStore::new(10 * K as u64);
    let r1 = Rec::run(&store, 1, 1, &[4]);
    let r2 = Rec::run(&store, 2, 2, &[4]);
    let mut r3 = Rec::new(3, 3);
    assert!(r3.begin(&store, 3 * K));
    assert!(r3.push_chunks(&store, 2));
    assert!(held(&store, &r1) && held(&store, &r2), "exactly full evicts nothing");
    let stats = store.stats();
    assert_eq!(stats.held + stats.in_progress, 10);
    assert!(r3.push_chunks(&store, 1));
    assert_eq!(store.peek(&r1.key), Peek::Evicted, "only the oldest is evicted");
    assert!(held(&store, &r2));
    r3.finish(&store);
    assert_eq!(store.peek(&r3.key), Peek::Held { bytes: 3 * K as u64 });
    assert_eq!(bytes_of(&take_bytes(&store, &r3.key)), r3.expected());

    // The order is completion order: r2 begins first but r1 finishes first.
    let store = CaptureStore::new(10 * K as u64);
    let (mut late, mut early) = (Rec::new(1, 1), Rec::new(2, 2));
    assert!(late.begin(&store, 4 * K) && early.begin(&store, 4 * K));
    assert!(late.push_chunks(&store, 4) && early.push_chunks(&store, 4));
    early.finish(&store);
    late.finish(&store);
    let mut next = Rec::new(3, 3);
    assert!(next.begin(&store, 3 * K) && next.push_chunks(&store, 3));
    assert_eq!(store.peek(&early.key), Peek::Evicted, "the one that finished first is evicted");
    assert!(held(&store, &late));

    // A capture that was read frees its room: nothing is evicted.
    let store = CaptureStore::new(10 * K as u64);
    let r1 = Rec::run(&store, 1, 1, &[4]);
    let r2 = Rec::run(&store, 2, 2, &[4]);
    drop(take_bytes(&store, &r1.key));
    let mut r3 = Rec::new(3, 3);
    assert!(r3.begin(&store, 3 * K) && r3.push_chunks(&store, 3));
    assert!(held(&store, &r2), "a taken capture left room, so no other is evicted");
    assert_eq!(store.stats().evicted, 0);
}

#[test]
fn hd_17_a_capture_in_progress_is_never_evicted_and_one_that_cannot_fit_is_dropped_without_evicting() {
    // Sol's fixture: cap 10; H (2 chunks) finished unread; A (6 chunks) begun before H completes; B (2 chunks).
    fn start(store: &CaptureStore) -> (Rec, Rec, Rec) {
        let mut a = Rec::new(1, 1);
        assert!(a.begin(store, 6 * K) && a.push(store, 3 * K));
        let h = Rec::run(store, 2, 2, &[2]);
        assert!(a.push(store, 3 * K));
        let mut b = Rec::new(3, 3);
        assert!(b.begin(store, 6 * K) && b.push(store, 2 * K));
        assert!(held(store, &h));
        assert_eq!(store.peek(&a.key), Peek::InProgress { chunks: 6 });
        let stats = store.stats();
        assert_eq!((stats.held, stats.in_progress, stats.free), (2, 8, 0));
        (a, h, b)
    }
    // (1) B appends 3: the captures in progress alone would need 11 of 10, so B is dropped and nothing is evicted.
    let store = CaptureStore::new(10 * K as u64);
    let (a, h, mut b) = start(&store);
    assert!(!b.push(&store, 3 * K), "one block of 3 chunks: the captures in progress alone would need 11");
    assert_eq!(store.peek(&b.key), Peek::NotHeld(NotHeld::Needed { bytes: 5 * K as u64, cap: 10 * K as u64 }), "B's own charge (2 held + 3 asked), not the in-progress total of 11");
    assert_eq!(store.stats().free, 2, "B's chunks went back to the pool");
    assert_eq!(bytes_of(&take_bytes(&store, &h.key)), h.expected(), "H survives: nothing was evicted for B");
    assert_eq!(store.peek(&a.key), Peek::InProgress { chunks: 6 });
    a.finish(&store);
    assert_eq!(bytes_of(&take_bytes(&store, &a.key)), a.expected());
    b.finish(&store);
    assert!(matches!(store.take(&b.key), Take::Gone | Take::NotHeld(_)));

    // (2) B appends 2: H must go (12 > 10 with it, 10 without); A, begun before H completed, is neither evicted nor dropped.
    let store = CaptureStore::new(10 * K as u64);
    let (a, h, mut b) = start(&store);
    assert!(b.push(&store, 2 * K));
    assert_eq!(store.peek(&h.key), Peek::Evicted);
    assert_eq!(store.peek(&a.key), Peek::InProgress { chunks: 6 });
    a.finish(&store);
    b.finish(&store);
    assert_eq!(bytes_of(&take_bytes(&store, &a.key)), a.expected());
    assert_eq!(bytes_of(&take_bytes(&store, &b.key)), b.expected());
}

#[test]
fn hd_17_a_capture_over_the_cap_from_its_first_block_is_never_held_and_evicts_nothing() {
    let store = CaptureStore::new(10 * K as u64);
    let h1 = Rec::run(&store, 1, 1, &[3]);
    let h2 = Rec::run(&store, 2, 2, &[3]);
    let total = store.stats().total;
    assert!(!store.begin(key("rec", 3), 10 * K as u64 + 1));
    assert_eq!(store.peek(&key("rec", 3)), Peek::NotHeld(NotHeld::Needed { bytes: 11 * K as u64, cap: 10 * K as u64 }));
    assert!(held(&store, &h1) && held(&store, &h2), "nothing is evicted for a capture that cannot fit");
    assert_eq!(store.stats().total, total, "nothing is allocated");
    assert!(store.begin(key("rec", 4), 10 * K as u64), "exactly the cap is accepted");
    store.audit().unwrap();
}

#[test]
fn hd_17_a_failed_first_allocation_is_not_held() {
    let store = CaptureStore::new(10 * K as u64);
    store.inject_alloc_failure(0);
    let mut rec = Rec::new(1, 1);
    assert!(rec.begin(&store, 1), "begin allocates nothing");
    assert!(!rec.push(&store, 1), "the first chunk cannot be made");
    assert_eq!(store.peek(&rec.key), Peek::NotHeld(NotHeld::Allocation { bytes: K as u64 }));
    assert_eq!(store.stats().total, 0);
    // The refill thread fails silently and parks (R1): it becomes quiet and a later capture fails the same way.
    store.arm();
    store.quiesce();
    assert_eq!(store.stats().refill_allocs, 0);
    let mut next = Rec::new(2, 2);
    assert!(next.begin(&store, 1));
    assert!(!next.push(&store, 1));
    assert_eq!(store.peek(&next.key), Peek::NotHeld(NotHeld::Allocation { bytes: K as u64 }));
    store.audit().unwrap();
}

#[test]
fn hd_17_a_late_allocation_failure_does_not_evict_and_keeps_the_earlier_capture() {
    // H (1 chunk) and A (3 chunks) fill 4 of 5; A's next block of 2 would evict H and allocate one chunk, which fails.
    let store = CaptureStore::new(5 * K as u64);
    let h = Rec::run(&store, 1, 1, &[1]);
    let mut a = Rec::new(2, 2);
    assert!(a.begin(&store, 5 * K) && a.push_chunks(&store, 3));
    assert_eq!((store.stats().total, store.stats().free), (4, 0));
    store.inject_alloc_failure(4);
    assert!(!a.push(&store, 2 * K));
    assert_eq!(store.peek(&a.key), Peek::NotHeld(NotHeld::Allocation { bytes: K as u64 }));
    assert_eq!(store.peek(&h.key), Peek::Held { bytes: K as u64 }, "nothing was evicted");
    assert_eq!(store.stats().free, 3, "A's chunks went back to the pool");
    assert_eq!(store.stats().fallback_allocs, 4, "nothing was made by the failed block");
    assert_eq!(bytes_of(&take_bytes(&store, &h.key)), h.expected());

    // A later chunk of a multi-chunk block fails after one was made: that one joins the pool, H stays.
    let store = CaptureStore::new(8 * K as u64);
    let h = Rec::run(&store, 1, 1, &[1]);
    let mut a = Rec::new(2, 2);
    assert!(a.begin(&store, 8 * K) && a.push_chunks(&store, 3));
    store.inject_alloc_failure(5);
    assert!(!a.push(&store, 4 * K));
    assert_eq!(store.peek(&a.key), Peek::NotHeld(NotHeld::Allocation { bytes: K as u64 }));
    assert!(held(&store, &h));
    assert_eq!(store.stats().total, 5, "the chunk made before the failure stays in the pool");
    assert_eq!(store.stats().free, 4);
    assert_eq!(store.stats().fallback_allocs, 5, "the chunk made before the failure is a fallback allocation too (HD-17c)");
    assert_eq!(store.stats().fallback_allocs + store.stats().refill_allocs, store.stats().total);
}

#[test]
fn hd_17_take_gives_a_capture_once() {
    let store = CaptureStore::new(3 * K as u64);
    let rec = Rec::run(&store, 1, 1, &[1]);
    let taken = take_bytes(&store, &rec.key);
    assert_eq!(bytes_of(&taken), rec.expected());
    assert!(matches!(store.take(&rec.key), Take::Gone), "a second take gives nothing");
    assert!(matches!(store.take(&key("rec", 99)), Take::Gone), "an unknown key gives nothing");

    let mut running = Rec::new(2, 2);
    assert!(running.begin(&store, K) && running.push(&store, K / 2));
    assert!(matches!(store.take(&running.key), Take::Gone), "a capture in progress is not taken");
    assert!(running.push(&store, K / 2));
    running.finish(&store);
    assert_eq!(bytes_of(&take_bytes(&store, &running.key)), running.expected(), "it still finishes with all its bytes");

    // Evicted and not-held records repeat; a taken capture does not.
    let store = CaptureStore::new(K as u64);
    let first = Rec::run(&store, 1, 1, &[1]);
    let _second = Rec::run(&store, 2, 2, &[1]);
    assert!(matches!(store.take(&first.key), Take::Evicted));
    assert!(matches!(store.take(&first.key), Take::Evicted));
    assert!(!store.begin(key("rec", 3), 2 * K as u64));
    let why = NotHeld::Needed { bytes: 2 * K as u64, cap: K as u64 };
    assert!(matches!(store.take(&key("rec", 3)), Take::NotHeld(w) if w == why));
    assert!(matches!(store.take(&key("rec", 3)), Take::NotHeld(w) if w == why));

    // A second begin of a present key changes nothing.
    assert!(!store.begin(first.key.clone(), K as u64));
    assert!(matches!(store.take(&first.key), Take::Evicted));
}

#[test]
fn hd_17_a_body_in_hand_is_not_reused_until_it_is_dropped() {
    let store = CaptureStore::new(6 * K as u64);
    let a = Rec::run(&store, 1, 1, &[3]);
    let taken = take_bytes(&store, &a.key);
    let b = Rec::run(&store, 2, 2, &[3]);
    let stats = store.stats();
    assert_eq!((stats.total, stats.out), (6, 3));
    assert_eq!(bytes_of(&take_bytes(&store, &b.key)), b.expected());
    assert_eq!(bytes_of(&taken), a.expected(), "A's bytes survive B");
    drop(taken);
    let stats = store.stats();
    assert_eq!(stats.out, 0);
    assert_eq!(stats.free, 6, "both bodies' chunks are back");
    let before = store.stats().total;
    let _c = Rec::run(&store, 3, 3, &[3]);
    assert_eq!(store.stats().total, before, "C allocates nothing");
    store.audit().unwrap();
}

#[test]
fn hd_17_chunks_are_reused_and_the_pool_is_bounded_with_a_body_out_of_the_cap() {
    // (a) Reuse: the pool is one capture's chunks, however many cycles.
    let store = CaptureStore::new(8 * K as u64);
    for n in 0..50 {
        let rec = Rec::run(&store, n, n as u8, &[3]);
        drop(take_bytes(&store, &rec.key));
    }
    assert_eq!(store.stats().total, 3);
    let store = CaptureStore::new(4 * K as u64);
    for n in 0..50 {
        Rec::run(&store, n, n as u8, &[3]);
    }
    assert!(store.stats().total <= 4, "eviction reuses the evicted chunks");

    // (b) Sol's sequence: a body in hand is outside the cap; its chunks return to the pool when dropped.
    let store = CaptureStore::new(3 * K as u64);
    let x = Rec::run(&store, 1, 1, &[1]);
    let body = take_bytes(&store, &x.key);
    assert_eq!(store.stats().out_peak, 1);
    let y = Rec::run(&store, 2, 2, &[3]);
    drop(body);
    let stats = store.stats();
    assert_eq!((stats.free, stats.held, stats.total), (1, 3, 4), "3 held and 1 free: the pool holds cap + the body that was lent");
    store.arm();
    store.quiesce();
    assert_eq!(store.stats().refill_allocs, 0, "the pool is full: no room to grow");
    let z = Rec::run(&store, 3, 3, &[3]);
    assert_eq!(store.stats().total, 4, "Z evicts Y and allocates nothing");
    assert_eq!(store.peek(&y.key), Peek::Evicted);
    assert!(held(&store, &z));
    store.audit().unwrap();

    // (c) From the returned-body state a capture that needs fresh chunks takes them as a fallback, within cap + out_peak.
    let lent = take_bytes(&store, &z.key);
    let w = Rec::run(&store, 4, 4, &[3]);
    let stats = store.stats();
    // The 2 chunks W lacks come from the writer or from the refill thread (armed, and woken when Z took the reserve): either way the pool is now 6.
    assert_eq!((stats.out_peak, stats.total), (3, 6));
    assert_eq!(stats.fallback_allocs + stats.refill_allocs, 6);
    assert!(stats.total <= 3 + stats.out_peak, "the pool stays within cap + the most lent at once");
    drop(lent);
    assert_eq!(bytes_of(&take_bytes(&store, &w.key)), w.expected());
    store.audit().unwrap();
}

#[test]
fn hd_17_a_mem_uri_round_trips_and_other_spellings_are_refused() {
    let k = key("rec", 5);
    let run = RunId::from_string("0:1:2-3".to_owned());
    assert_eq!(k.uri(&run), "mem:0:1:2-3/rec/capture_5", "the uri names its Run");
    assert_eq!(MemKey::parse("mem:0:1:2-3/rec/capture_5"), Some(k));
    for bad in [
        "mem:r/rec/capture_05",
        "mem:r/rec/capture_+5",
        "mem:r/rec/capture_",
        "mem:r/rec/capture_18446744073709551616",
        "mem:r/Rec/capture_5",
        "mem:r/rec/other_5",
        "mem:r/rec/capture_5/x",
        "mem:rec/capture_5",
        "mem:/rec/capture_5",
        "mem:sha256:ab",
        "file:///tmp/x",
        "mem:capture_5",
        "",
    ] {
        assert_eq!(MemKey::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn hd_17_the_refill_thread_keeps_a_bounded_reserve_and_only_when_asked() {
    // (a) Nothing is allocated until a Sink arms the store; a writer's own allocations are fallbacks.
    let store = CaptureStore::new(1 << 30);
    store.quiesce();
    assert_eq!(store.stats().total, 0);
    let rec = Rec::run(&store, 1, 1, &[1]);
    store.quiesce();
    let stats = store.stats();
    assert_eq!((stats.refill_allocs, stats.fallback_allocs), (0, 1), "unarmed: only the writer allocated");
    drop(take_bytes(&store, &rec.key));

    // (b) Armed: the reserve is the high-water mark, made by the refill thread.
    let store = CaptureStore::new(1 << 30);
    store.arm();
    store.quiesce();
    let stats = store.stats();
    assert_eq!((stats.free, stats.refill_allocs, stats.fallback_allocs), (REFILL_HIGH, REFILL_HIGH, 0));

    // (c) A small cap bounds it.
    let small = CaptureStore::new(10 * K as u64);
    small.arm();
    small.quiesce();
    assert_eq!(small.stats().free, 10);
    let none = CaptureStore::new(K as u64 - 1);
    none.arm();
    none.quiesce();
    assert_eq!(none.stats().free, 0);

    // (d) A capture of 200 chunks drains the reserve and the thread tops it up again: a range, because the thread races the writer.
    let mut rec = Rec::new(2, 2);
    assert!(rec.begin(&store, 200 * K));
    assert!(rec.push_chunks(&store, 200));
    rec.finish(&store);
    store.quiesce();
    let stats = store.stats();
    assert!(stats.free >= REFILL_LOW && stats.free <= REFILL_HIGH, "free {} is within the marks", stats.free);
    assert_eq!(stats.fallback_allocs + stats.refill_allocs, stats.total);
    assert!(stats.held + stats.in_progress + stats.free <= (1 << 30) / K as u64);
    assert_eq!(bytes_of(&take_bytes(&store, &rec.key)), rec.expected());
}

#[test]
fn hd_17_a_writer_and_a_reader_on_two_threads_lose_and_duplicate_nothing() {
    const CAPTURES: u64 = 200;
    for round in [1, 2] {
        let store = CaptureStore::new(12 * K as u64);
        let (keys_tx, keys_rx) = mpsc::sync_channel::<u64>(if round == 1 { 1 << 10 } else { 0 });
        let (ack_tx, ack_rx) = mpsc::channel::<()>();
        let writer_store = store.clone();
        let writer = thread::spawn(move || {
            for n in 0..CAPTURES {
                Rec::run(&writer_store, n, (n % 200) as u8, &[1, 2]);
                if keys_tx.send(n).is_err() {
                    return;
                }
                if round == 2 {
                    // The reader has taken capture `n` and still holds it while this thread writes the next one.
                    if ack_rx.recv_timeout(BOUND).is_err() {
                        infra("T-S2-12", "no ack");
                    }
                }
            }
        });
        let (ack_tx, mut bytes_seen, mut evicted_seen) = (ack_tx, 0_u64, 0_u64);
        let mut in_hand: Option<Taken> = None;
        for _ in 0..CAPTURES {
            let n = recv(&keys_rx, "T-S2-12 key");
            let k = key("rec", n);
            match store.take(&k) {
                Take::Bytes(taken) => {
                    assert_eq!(bytes_of(&taken), pattern((n % 200) as u8, 0, 3 * K), "capture {n}");
                    bytes_seen += 1;
                    in_hand = Some(taken);
                }
                Take::Evicted => evicted_seen += 1,
                other => panic!("capture {n}: {other:?}"),
            }
            if round == 2 {
                ack_tx.send(()).unwrap();
            } else {
                in_hand = None;
            }
            store.audit().unwrap();
            let stats = store.stats();
            assert!(stats.held + stats.in_progress <= 12);
            assert!(stats.total <= 12 + stats.out_peak, "the pool bound with a body out");
        }
        writer.join().unwrap();
        drop(in_hand);
        assert_eq!(bytes_seen + evicted_seen, CAPTURES, "every capture has one outcome");
        if round == 2 {
            assert_eq!(bytes_seen, CAPTURES, "a body in hand cannot be evicted: every take succeeds");
        }
        let stats = store.stats();
        assert_eq!(stats.out, 0);
        assert!(stats.free >= stats.out_peak);
    }
}

#[test]
fn hd_17_every_chunk_is_pre_touched_by_the_path_that_allocates_it() {
    let pages = (K / 4096) as u64;
    let idle = CaptureStore::new(100 * K as u64);
    idle.quiesce();
    assert_eq!(idle.stats().pages_touched, 0, "a store that allocated nothing touched nothing");

    let store = CaptureStore::new(100 * K as u64);
    let gate = store.pause_refill(RefillPoint::BeforeAlloc);
    store.arm();
    recv(&gate.reached, "T-S2-13 reached");
    Rec::run(&store, 1, 1, &[3]); // the refill is held back: three fallback chunks
    gate.go.send(()).unwrap();
    store.quiesce();
    Rec::run(&store, 2, 2, &[3]); // from the refill's reserve
    store.quiesce();
    let stats = store.stats();
    assert!(stats.fallback_allocs >= 3 && stats.refill_allocs > 0, "{stats:?}");
    assert_eq!(stats.pages_touched, (stats.total + stats.refill_discarded) * pages, "both paths touch every page of every chunk they make");
    // Limit: the counter shows that the touch step ran, not that the pages were touched; `capture_store_rss` prints VmRSS for that.
}

#[test]
fn hd_17_a_writer_that_outruns_the_refill_falls_back_and_never_refuses() {
    let store = CaptureStore::new(64 * K as u64);
    let gate = store.pause_refill(RefillPoint::BeforeAlloc);
    store.arm();
    recv(&gate.reached, "T-S2-31 reached");
    let rec = Rec::run(&store, 1, 1, &[1; 40]); // every append is asserted true inside run
    let stats = store.stats();
    assert_eq!((stats.fallback_allocs, stats.refill_allocs, stats.total), (40, 0, 40));
    assert!(held(&store, &rec));
    gate.go.send(()).unwrap();
    store.quiesce();
    let stats = store.stats();
    assert!(stats.held + stats.free <= 64, "the refill respects the held bytes");
    assert_eq!(bytes_of(&take_bytes(&store, &rec.key)), rec.expected());
}

#[test]
fn hd_17_a_chunk_the_refill_made_while_the_store_filled_is_discarded() {
    let store = CaptureStore::new(8 * K as u64);
    let gate = store.pause_refill(RefillPoint::BeforePublish);
    store.arm();
    recv(&gate.reached, "T-S2-32 reached");
    let rec = Rec::run(&store, 1, 1, &[8]);
    assert_eq!(store.stats().held, 8);
    gate.go.send(()).unwrap();
    store.quiesce();
    let stats = store.stats();
    assert!(stats.refill_discarded >= 1, "{stats:?}");
    assert!(stats.held + stats.in_progress + stats.free <= 8);
    assert!(stats.total <= 8 + stats.out_peak, "the chunk made meanwhile is not added to the pool");
    assert!(held(&store, &rec));
}

#[test]
fn hd_17_an_arm_between_a_failed_allocation_and_the_park_is_not_lost() {
    // The refill thread fails to allocate and stops before it relocks; a Sink arms again in that gap; the memory is available once the thread goes on.
    let store = CaptureStore::new(1 << 30);
    store.inject_alloc_failure(0);
    let gate = store.pause_refill(RefillPoint::BeforePublish);
    store.arm();
    recv(&gate.reached, "T-S2-41 the failed allocation");
    store.arm();
    store.inject_alloc_failure(u64::MAX);
    gate.go.send(()).unwrap();
    store.quiesce();
    let stats = store.stats();
    assert_eq!((stats.free, stats.refill_allocs), (REFILL_HIGH, REFILL_HIGH), "the thread saw the second wake and retried");
    store.audit().unwrap();
}

#[test]
fn hd_17_the_refill_thread_starts_at_the_first_arm_and_a_failed_start_leaves_the_store_working() {
    // (a) A store nobody arms starts no thread.
    let store = CaptureStore::new(1 << 30);
    assert!(!store.stats().refill_started);
    store.arm();
    store.arm();
    store.quiesce();
    let stats = store.stats();
    assert!(stats.refill_started && !stats.refill_spawn_failed);
    assert_eq!(stats.refill_allocs, REFILL_HIGH);

    // (b) The start fails: the failure is recorded, the writers allocate for themselves, and the bytes are the same.
    let store = CaptureStore::new(1 << 30);
    store.inject_spawn_failure();
    store.arm();
    store.arm();
    store.quiesce();
    let stats = store.stats();
    assert!(stats.refill_started && stats.refill_spawn_failed, "{stats:?}");
    let rec = Rec::run(&store, 1, 1, &[3]);
    store.quiesce();
    let stats = store.stats();
    assert_eq!((stats.refill_allocs, stats.fallback_allocs, stats.total), (0, 3, 3), "{stats:?}");
    assert_eq!(bytes_of(&take_bytes(&store, &rec.key)), rec.expected());
    let probe = store.probe();
    bounded("drop of a store whose refill never started", move || drop(store));
    assert!(probe.refill_ended() && !probe.alive());
}

#[test]
fn hd_17_the_last_owner_ends_the_refill_thread_and_frees_the_pool() {
    // (a) The drop joins the refill thread, so a missing shutdown hangs it: the drop runs inside `bounded`.
    let store = CaptureStore::new(10 * K as u64);
    store.arm();
    store.quiesce();
    let probe = store.probe();
    bounded("drop of an armed store", move || drop(store));
    assert!(probe.refill_ended());
    assert!(!probe.alive(), "no clone and no Taken: the pool is gone");

    // (b) A Taken outlives the handle: the thread has ended, the chunks are still its.
    let store = CaptureStore::new(10 * K as u64);
    let rec = Rec::run(&store, 1, 1, &[2]);
    let taken = take_bytes(&store, &rec.key);
    let probe = store.probe();
    bounded("drop with a body out", move || drop(store));
    assert!(probe.refill_ended() && probe.alive());
    assert_eq!(bytes_of(&taken), rec.expected());
    drop(taken);
    assert!(!probe.alive());

    // (c) A never-armed store ends too.
    let store = CaptureStore::new(10 * K as u64);
    let probe = store.probe();
    bounded("drop of an idle store", move || drop(store));
    assert!(probe.refill_ended() && !probe.alive());
}

/// A body writer that checks the store's lock on every slice and, after `pause_after` slices, hands control to the test.
struct Gate {
    store: CaptureStore,
    slices: Vec<Vec<u8>>,
    pause_after: usize,
    reached: Option<mpsc::Sender<()>>,
    go: Receiver<()>,
}

impl Write for Gate {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        assert!(self.store.is_unlocked(), "no store lock is held while a body is written (HD-17d)");
        self.slices.push(buf.to_vec());
        if self.slices.len() == self.pause_after {
            if let Some(reached) = self.reached.take() {
                reached.send(()).unwrap();
                recv(&self.go, "T-S2-34 go");
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn hd_17_a_full_cap_body_paused_mid_write_is_intact_across_cycles() {
    let store = CaptureStore::new(4 * K as u64);
    for cycle in 0..5_u8 {
        let a = Rec::run(&store, 10 + u64::from(cycle) * 2, 10 + cycle, &[4]);
        let b_id = 100 + cycle;
        let body = take_bytes(&store, &a.key);
        assert_eq!(store.stats().out, 4);
        let (reached_tx, reached) = mpsc::channel();
        let (go, go_rx) = mpsc::channel();
        let gate_store = store.clone();
        let writer = thread::spawn(move || {
            let mut gate = Gate { store: gate_store, slices: Vec::new(), pause_after: 2, reached: Some(reached_tx), go: go_rx };
            body.write_to(&mut gate).unwrap();
            (gate.slices, body)
        });
        recv(&reached, "T-S2-34 paused");
        // While the writer is paused with the body, another thread fills the store and finishes B.
        let ops_store = store.clone();
        let b = bounded("T-S2-34 insert during the write", move || Rec::run(&ops_store, 11 + u64::from(cycle) * 2, b_id, &[4]));
        let stats = store.stats();
        assert_eq!(stats.out, 4, "the chunks are still the body's");
        assert!(stats.total <= 8);
        assert!(held(&store, &b), "the body is outside the cap");
        go.send(()).unwrap();
        let (slices, body) = writer.join().unwrap();
        assert_eq!(slices.len(), 4);
        assert!(slices.iter().all(|slice| slice.len() == K));
        assert_eq!(slices.concat(), a.expected(), "the body is A's bytes, not B's");
        drop(body);
        assert_eq!(store.stats().out, 0);
        if cycle >= 1 {
            assert_eq!(store.stats().total, 8, "the pool reuses its chunks: it does not grow per cycle");
        }
        store.audit().unwrap();
    }
}

#[test]
fn hd_17_no_store_lock_is_held_while_a_body_is_written_or_dropped() {
    let store = CaptureStore::new(4 * K as u64);
    // The probe can say "locked": it is not a constant.
    {
        let _held = store.hold_lock();
        let before = store.probe_yields();
        assert!(!store.is_unlocked());
        assert_eq!(store.probe_yields(), before, "this thread's own hold is answered from one try_lock: no spinning under load");
    }
    assert!(store.is_unlocked());
    // A hold on one store says nothing of another.
    {
        let other = CaptureStore::new(4 * K as u64);
        let _held = other.hold_lock();
        assert!(!other.is_unlocked() && store.is_unlocked(), "the ownership is per store");
    }
    let rec = Rec::run(&store, 1, 1, &[3]);
    assert!(store.is_unlocked());
    let taken = take_bytes(&store, &rec.key);
    assert!(store.is_unlocked(), "take returns no guard");
    let (_tx, go) = mpsc::channel();
    let mut gate = Gate { store: store.clone(), slices: Vec::new(), pause_after: usize::MAX, reached: None, go };
    taken.write_to(&mut gate).unwrap();
    assert_eq!(gate.slices.len(), 3, "the probe ran inside every write");
    drop(taken);
    assert!(store.is_unlocked(), "a body's drop leaves no lock");
}

#[test]
fn hd_17_the_arithmetic_is_checked_at_the_extremes() {
    let store = CaptureStore::new(u64::MAX);
    assert_eq!(store.cap_bytes(), u64::MAX);
    assert_eq!(store.stats().total, 0);
    store.arm();
    store.quiesce();
    assert_eq!(store.stats().free, REFILL_HIGH);
    assert!(!store.begin(key("rec", 1), u64::MAX), "2^48 chunks exceed the effective capacity of 2^48 - 1");
    assert_eq!(store.peek(&key("rec", 1)), Peek::NotHeld(NotHeld::Needed { bytes: u64::MAX, cap: u64::MAX }), "the footprint saturates and never wraps");
    let one = CaptureStore::new(K as u64);
    assert!(!one.begin(key("rec", 1), u64::MAX));
    assert_eq!(one.peek(&key("rec", 1)), Peek::NotHeld(NotHeld::Needed { bytes: u64::MAX, cap: K as u64 }));
    for cap in [0, K as u64 - 1] {
        let none = CaptureStore::new(cap);
        none.arm();
        none.quiesce();
        assert_eq!(none.stats().total, 0, "a cap below one chunk holds nothing and the thread allocates nothing");
        assert!(!none.begin(key("rec", 1), 1));
    }
}

#[test]
fn hd_17_the_same_action_id_on_two_outputs_is_two_entries() {
    let store = CaptureStore::new(6 * K as u64);
    let (ka, kb) = (key("rec", 7), key("rec2", 7));
    let run = RunId::from_string("r".to_owned());
    assert_ne!(ka.uri(&run), kb.uri(&run));
    for (k, id) in [(&ka, 1_u8), (&kb, 2)] {
        assert!(store.begin(k.clone(), 2 * K as u64));
        assert!(store.append(k, &pattern(id, 0, 2 * K)));
        store.finish(k);
    }
    assert_eq!(bytes_of(&take_bytes(&store, &kb)), pattern(2, 0, 2 * K));
    assert_eq!(bytes_of(&take_bytes(&store, &ka)), pattern(1, 0, 2 * K));
    // Evicting one leaves the other.
    let small = CaptureStore::new(2 * K as u64);
    for (k, id) in [(&ka, 1_u8), (&kb, 2)] {
        assert!(small.begin(k.clone(), 2 * K as u64));
        assert!(small.append(k, &pattern(id, 0, 2 * K)));
        small.finish(k);
    }
    assert_eq!(small.peek(&ka), Peek::Evicted);
    assert_eq!(small.peek(&kb), Peek::Held { bytes: 2 * K as u64 });
}

#[test]
fn hd_17_a_returned_body_larger_than_the_reserve_does_not_overflow_the_refill() {
    let store = CaptureStore::new(1 << 30);
    store.arm();
    store.quiesce();
    let rec = Rec::run(&store, 1, 1, &[1; 300]);
    drop(take_bytes(&store, &rec.key));
    store.quiesce();
    let before = store.stats();
    assert!(before.free > REFILL_HIGH, "free {} exceeds the high mark", before.free);
    let probe = store.probe();
    store.arm(); // the second request
    store.quiesce();
    let after = store.stats();
    assert_eq!((after.free, after.refill_allocs, after.total), (before.free, before.refill_allocs, before.total), "no growth past the reserve");
    assert!(!probe.refill_ended(), "the refill thread is alive");
    let next = Rec::run(&store, 2, 2, &[1; 3]);
    assert_eq!(bytes_of(&take_bytes(&store, &next.key)), next.expected());
}

#[test]
fn hd_17_a_second_finish_of_a_held_capture_changes_nothing() {
    // K1: finish(A) twice must not drop A from the live map while it stays on the completion order.
    let store = CaptureStore::new(K as u64);
    let a = Rec::run(&store, 1, 1, &[1]);
    a.finish(&store);
    assert!(held(&store, &a), "A is still held after a second finish");
    assert_eq!(store.stats().held, 1);
    // Eviction walks the completion order: it finds A, evicts it, and does not panic.
    let mut b = Rec::new(2, 2);
    assert!(b.begin(&store, K) && b.push(&store, K));
    assert_eq!(store.peek(&a.key), Peek::Evicted);
    b.finish(&store);

    // The same sequence, read instead of evicted.
    let store = CaptureStore::new(K as u64);
    let a = Rec::run(&store, 1, 1, &[1]);
    a.finish(&store);
    assert_eq!(bytes_of(&take_bytes(&store, &a.key)), a.expected(), "a second finish does not lose the capture");
    // And a finish of a key that was taken, evicted or never begun changes nothing.
    a.finish(&store);
    finish_unknown(&store);
    assert!(matches!(store.take(&a.key), Take::Gone));
}

fn finish_unknown(store: &CaptureStore) {
    store.finish(&key("rec", 99));
    assert_eq!(store.peek(&key("rec", 99)), Peek::Absent);
    store.audit().unwrap();
}

#[test]
fn hd_17_a_take_that_frees_room_wakes_the_refill_before_the_next_writer() {
    // K2: A fills the cap with an empty reserve; once A is taken (its reply still open) the room is the refill thread's to fill, not the next writer's.
    let store = CaptureStore::new(4 * K as u64);
    store.arm();
    store.quiesce();
    let a = Rec::run(&store, 1, 1, &[1; 4]);
    store.quiesce();
    assert_eq!(store.stats().free, 0, "A holds the whole cap");
    let reply = take_bytes(&store, &a.key);
    store.quiesce();
    let before = store.stats().fallback_allocs;
    let b = Rec::run(&store, 2, 2, &[1; 2]);
    assert_eq!(store.stats().fallback_allocs, before, "B's chunks came from the reserve the take woke");
    assert_eq!(bytes_of(&reply), a.expected());
    assert_eq!(bytes_of(&take_bytes(&store, &b.key)), b.expected());
}

#[test]
fn hd_17_the_refill_publishes_nothing_past_the_high_mark() {
    // K3: a chunk made while the reserve was drained is discarded when a returned body has refilled it meanwhile.
    let store = CaptureStore::new(600 * K as u64);
    store.arm();
    store.quiesce();
    assert_eq!(store.stats().free, REFILL_HIGH);
    let gate = store.pause_refill(RefillPoint::BeforePublish);
    let a = Rec::run(&store, 1, 1, &[1; 256]);
    recv(&gate.reached, "K3 reached");
    drop(take_bytes(&store, &a.key));
    assert_eq!(store.stats().free, REFILL_HIGH, "the returned body restored the reserve");
    gate.go.send(()).unwrap();
    store.quiesce();
    let stats = store.stats();
    assert_eq!((stats.free, stats.refill_discarded), (REFILL_HIGH, 1), "{stats:?}");
    store.audit().unwrap();
}
