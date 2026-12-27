//! The per-Session store of captures held in memory (HD-17): one capacity for every Sink that
//! shares it, 64 KiB chunks, a pool that never shrinks, and one refill thread that keeps a
//! bounded reserve of already-touched chunks off the data thread (HD-17c).
//!
//! The mutex is private; no method calls out while it is held (HD-17d).

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

use ezsdr_kernel::event::ActionId;
use ezsdr_kernel::id::RunId;
use ezsdr_kernel::spec::Ident;

/// The size of one chunk of the pool, in bytes (HD-17a); the cap is counted in whole chunks.
pub const CHUNK_BYTES: usize = 64 * 1024;
const PAGE_BYTES: usize = 4096;
/// The refill thread tops the free list up to `REFILL_HIGH` chunks once it falls below `REFILL_LOW` (HD-17c).
const REFILL_LOW: u64 = 64;
const REFILL_HIGH: u64 = 256;

type Chunk = Box<[u8]>;

fn chunks_for(bytes: u64) -> u64 {
    bytes.div_ceil(CHUNK_BYTES as u64)
}

fn footprint(chunks: u64) -> u64 {
    chunks.saturating_mul(CHUNK_BYTES as u64)
}

/// The identity of a capture in memory: its output and the ActionId that requested it (HD-17).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct MemKey {
    output: Ident,
    action: ActionId,
}

impl MemKey {
    /// The key of `output`'s capture requested by `action`.
    pub fn new(output: Ident, action: ActionId) -> MemKey {
        MemKey { output, action }
    }

    /// The output that recorded it.
    pub fn output(&self) -> &Ident {
        &self.output
    }

    /// The request that asked for it.
    pub fn action(&self) -> ActionId {
        self.action
    }

    /// `mem:<run id>/<output id>/capture_<action id>`, the artifact's `uri` (HD-17): it names its Run, so no other Run's
    /// server takes it for a capture of its own.
    pub fn uri(&self, run: &RunId) -> String {
        format!("mem:{}/{}/capture_{}", run.as_str(), self.output.as_str(), self.action.0)
    }

    /// The key a canonical `mem:` URI names, whichever Run it names; any other spelling is `None`.
    pub fn parse(uri: &str) -> Option<MemKey> {
        let (run, rest) = uri.strip_prefix("mem:")?.split_once('/')?;
        let (output, id) = rest.split_once('/')?;
        let action = ActionId(id.strip_prefix("capture_")?.parse::<u64>().ok()?);
        let key = MemKey::new(Ident::parse(output).ok()?, action);
        (!run.is_empty() && key.uri(&RunId::from_string(run.to_owned())) == uri).then_some(key)
    }
}

/// Why a capture is not held, as the store keeps it (HD-17a2).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum NotHeld {
    /// The capture needed `bytes` (counted in whole chunks) and the capacity is `cap` bytes.
    Needed {
        /// The rounded charge that did not fit.
        bytes: u64,
        /// The store's capacity `C` in bytes.
        cap: u64,
    },
    /// A chunk of `bytes` could not be allocated.
    Allocation {
        /// The size of the chunk that failed.
        bytes: u64,
    },
}

enum Gone {
    Evicted,
    NotHeld(NotHeld),
}

/// What `take` gives (HD-17b).
pub enum Take {
    /// The capture's bytes, once; the caller owns them.
    Bytes(Taken),
    /// The capture was evicted to make room for later ones.
    Evicted,
    /// The capture was never held.
    NotHeld(NotHeld),
    /// Nothing: unknown, in progress, or already taken.
    Gone,
}

impl std::fmt::Debug for Take {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Take::Bytes(taken) => write!(f, "Bytes({} bytes)", taken.len()),
            Take::Evicted => f.write_str("Evicted"),
            Take::NotHeld(why) => write!(f, "NotHeld({why:?})"),
            Take::Gone => f.write_str("Gone"),
        }
    }
}

/// What `peek` says of a key, without taking it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Peek {
    /// No record of the key.
    Absent,
    /// Being written; `chunks` charged so far.
    InProgress {
        /// Chunks charged to the capture so far.
        chunks: u64,
    },
    /// Complete and held.
    Held {
        /// The capture's length in bytes.
        bytes: u64,
    },
    /// Evicted.
    Evicted,
    /// Never held.
    NotHeld(NotHeld),
}

/// Counters of the store, in chunks except `pages_touched` (tests and the bench read them).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct StoreStats {
    /// Chunks in the pool.
    pub total: u64,
    /// Chunks free.
    pub free: u64,
    /// Chunks of completed captures held.
    pub held: u64,
    /// Chunks of captures being written.
    pub in_progress: u64,
    /// Chunks lent to readers (outside the cap).
    pub out: u64,
    /// The most chunks lent at once.
    pub out_peak: u64,
    /// Captures evicted.
    pub evicted: u64,
    /// Captures not held.
    pub not_held: u64,
    /// Chunks the refill thread made and published.
    pub refill_allocs: u64,
    /// Chunks a writer made itself because none was free (HD-17c).
    pub fallback_allocs: u64,
    /// Chunks the refill thread made and discarded because the store filled meanwhile.
    pub refill_discarded: u64,
    /// Pages written by chunk creation.
    pub pages_touched: u64,
    /// The first `arm` has tried to start the refill thread (HD-17c).
    pub refill_started: bool,
    /// That start failed: the store runs on its writers' own allocations (HD-17c).
    pub refill_spawn_failed: bool,
}

struct Body {
    chunks: Vec<Chunk>,
    len: u64,
}

enum Entry {
    InProgress(Body),
    Held(Body),
}

impl Inner {
    /// Adds `n` chunks to the pool and keeps the free list's capacity at the pool size, so that returning a body never reallocates it (HD-17d).
    fn grow(&mut self, n: u64) {
        self.total += n;
        let pool = usize::try_from(self.total).unwrap_or(usize::MAX);
        if self.free.capacity() < pool {
            self.free.reserve(pool - self.free.len());
        }
    }
}

impl Entry {
    fn body(&self) -> &Body {
        match self {
            Entry::InProgress(body) | Entry::Held(body) => body,
        }
    }
}

#[derive(Default)]
struct Inner {
    live: BTreeMap<MemKey, Entry>,
    gone: BTreeMap<MemKey, Gone>,
    /// Held keys, completion order, oldest first.
    order: VecDeque<MemKey>,
    free: Vec<Chunk>,
    total: u64,
    held: u64,
    in_progress: u64,
    out: u64,
    out_peak: u64,
    evicted: u64,
    not_held: u64,
    armed: bool,
    shutdown: bool,
    /// Bumped by every event that may give the refill thread work: it stays parked after a failed allocation until this changes.
    wake_seq: u64,
    /// The refill thread has nothing to do (or is parked after a failed allocation).
    quiet: bool,
}

struct Core {
    cap_bytes: u64,
    cap_chunks: u64,
    inner: Mutex<Inner>,
    wake: Condvar,
    quiet: Condvar,
    refill_allocs: AtomicU64,
    fallback_allocs: AtomicU64,
    refill_discarded: AtomicU64,
    pages_touched: AtomicU64,
    /// Chunks made, for the failure seam.
    made: AtomicU64,
    /// The first `arm` has tried to start the refill thread, and whether that failed.
    refill_started: AtomicBool,
    refill_spawn_failed: AtomicBool,
    #[cfg(feature = "test-support")]
    seam: seam::Seam,
}

struct Handle {
    core: Arc<Core>,
    /// The refill thread, started by the first `arm`; the lock also serialises that start.
    refill: Mutex<Option<JoinHandle<()>>>,
    #[cfg_attr(not(feature = "test-support"), allow(dead_code))]
    ended: Arc<AtomicBool>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        {
            let mut inner = self.core.lock();
            inner.shutdown = true;
            self.core.wake.notify_all();
        }
        match self.refill.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(thread) => {
                let _ = thread.join();
            }
            None => self.ended.store(true, Ordering::SeqCst),
        }
    }
}

/// The Session's store of captures in memory, shared by every Sink of the Run (HD-17); cloning shares it.
#[derive(Clone)]
pub struct CaptureStore(Arc<Handle>);

impl Core {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One new zeroed chunk, every page written (a first touch off the Sink's own path when the refill thread makes it); `None` when memory is refused.
    fn alloc_chunk(&self) -> Option<Chunk> {
        #[cfg(feature = "test-support")]
        if self.made.load(Ordering::SeqCst) >= self.seam.fail_after.load(Ordering::SeqCst) {
            return None;
        }
        let mut chunk = Vec::new();
        chunk.try_reserve_exact(CHUNK_BYTES).ok()?;
        chunk.resize(CHUNK_BYTES, 0);
        self.pages_touched.fetch_add((CHUNK_BYTES / PAGE_BYTES) as u64, Ordering::SeqCst);
        self.made.fetch_add(1, Ordering::SeqCst);
        Some(chunk.into_boxed_slice())
    }

    fn wake_refill(&self, inner: &mut Inner) {
        inner.wake_seq = inner.wake_seq.wrapping_add(1);
        inner.quiet = false;
        self.wake.notify_all();
    }

    /// Wakes the refill thread when the reserve is below the low mark; it decides whether the cap leaves room to fill.
    fn wake_if_low(&self, inner: &mut Inner) {
        if inner.armed && (inner.free.len() as u64) < REFILL_LOW {
            self.wake_refill(inner);
        }
    }

    fn tombstone(inner: &mut Inner, key: &MemKey, gone: Gone) {
        if matches!(gone, Gone::NotHeld(_)) {
            inner.not_held += 1;
        }
        inner.gone.insert(key.clone(), gone);
    }

    /// Ends a capture in progress as not held: its chunks go back to the pool.
    fn drop_capture(inner: &mut Inner, key: &MemKey, why: NotHeld) {
        if let Some(Entry::InProgress(body)) = inner.live.remove(key) {
            inner.in_progress = inner.in_progress.saturating_sub(body.chunks.len() as u64);
            inner.free.extend(body.chunks);
        }
        Core::tombstone(inner, key, Gone::NotHeld(why));
    }
}

impl CaptureStore {
    /// A store with capacity `cap_bytes`; it starts no thread and allocates nothing until a Sink arms it (HD-17c).
    pub fn new(cap_bytes: u64) -> CaptureStore {
        let core = Arc::new(Core {
            cap_bytes,
            cap_chunks: cap_bytes / CHUNK_BYTES as u64,
            inner: Mutex::new(Inner { quiet: true, ..Inner::default() }),
            wake: Condvar::new(),
            quiet: Condvar::new(),
            refill_allocs: AtomicU64::new(0),
            fallback_allocs: AtomicU64::new(0),
            refill_discarded: AtomicU64::new(0),
            pages_touched: AtomicU64::new(0),
            made: AtomicU64::new(0),
            refill_started: AtomicBool::new(false),
            refill_spawn_failed: AtomicBool::new(false),
            #[cfg(feature = "test-support")]
            seam: seam::Seam::default(),
        });
        CaptureStore(Arc::new(Handle { core, refill: Mutex::new(None), ended: Arc::new(AtomicBool::new(false)) }))
    }

    fn core(&self) -> &Core {
        &self.0.core
    }

    /// The capacity `C` in bytes.
    pub fn cap_bytes(&self) -> u64 {
        self.core().cap_bytes
    }

    /// A Sink accepted an in-memory request: the refill thread may now keep its reserve (HD-17c).
    /// The first call starts that thread (the one thread spawn; if it fails the store runs on its writers' own allocations and says so in `stats`); every later call only takes the store's locks briefly, waits for no refill and allocates nothing.
    pub fn arm(&self) {
        let core = self.core();
        let mut slot = self.0.refill.lock().unwrap_or_else(|e| e.into_inner());
        if !core.refill_started.swap(true, Ordering::SeqCst) {
            match refill::start(&self.0.core, &self.0.ended) {
                Some(thread) => *slot = Some(thread),
                None => core.refill_spawn_failed.store(true, Ordering::SeqCst),
            }
        }
        if slot.is_some() {
            let mut inner = core.lock();
            inner.armed = true;
            core.wake_refill(&mut inner);
        }
    }

    /// Opens `key` with the first block's size estimate; false when it is not held (recorded) or the key is present.
    pub fn begin(&self, key: MemKey, estimate_bytes: u64) -> bool {
        let core = self.core();
        let mut inner = core.lock();
        if inner.live.contains_key(&key) || inner.gone.contains_key(&key) {
            return false;
        }
        let chunks = chunks_for(estimate_bytes);
        if chunks > core.cap_chunks {
            Core::tombstone(&mut inner, &key, Gone::NotHeld(NotHeld::Needed { bytes: footprint(chunks), cap: core.cap_bytes }));
            return false;
        }
        inner.live.insert(key, Entry::InProgress(Body { chunks: Vec::new(), len: 0 }));
        true
    }

    /// Adds `bytes` to the capture in progress; false when it was dropped as not held (recorded) or is not in progress.
    pub fn append(&self, key: &MemKey, bytes: &[u8]) -> bool {
        let core = self.core();
        let mut inner = core.lock();
        let (have, len) = match inner.live.get(key) {
            Some(Entry::InProgress(body)) => (body.chunks.len() as u64, body.len),
            _ => return false,
        };
        let extra = chunks_for(len.saturating_add(bytes.len() as u64)).saturating_sub(have);
        if extra > 0 {
            if inner.in_progress.saturating_add(extra) > core.cap_chunks {
                // The captures in progress alone need more than the capacity: eviction cannot help, so nothing is evicted.
                Core::drop_capture(&mut inner, key, NotHeld::Needed { bytes: footprint(have + extra), cap: core.cap_bytes });
                return false;
            }
            let over = inner.held.saturating_add(inner.in_progress).saturating_add(extra).saturating_sub(core.cap_chunks);
            let (mut freed, mut planned) = (0_u64, 0_usize);
            for oldest in &inner.order {
                if freed >= over {
                    break;
                }
                freed += inner.live[oldest].body().chunks.len() as u64;
                planned += 1;
            }
            let missing = extra.saturating_sub((inner.free.len() as u64).saturating_add(freed));
            let mut fresh = Vec::new();
            for _ in 0..missing {
                let Some(chunk) = core.alloc_chunk() else {
                    // Nothing was evicted: the chunks made so far join the pool (and count as the writer's own) and the capture ends as not held.
                    core.fallback_allocs.fetch_add(fresh.len() as u64, Ordering::SeqCst);
                    inner.grow(fresh.len() as u64);
                    inner.free.append(&mut fresh);
                    Core::drop_capture(&mut inner, key, NotHeld::Allocation { bytes: CHUNK_BYTES as u64 });
                    return false;
                };
                fresh.push(chunk);
            }
            core.fallback_allocs.fetch_add(fresh.len() as u64, Ordering::SeqCst);
            for _ in 0..planned {
                let oldest = inner.order.pop_front().expect("the plan counted this key");
                if let Some(Entry::Held(body)) = inner.live.remove(&oldest) {
                    inner.held = inner.held.saturating_sub(body.chunks.len() as u64);
                    inner.free.extend(body.chunks);
                }
                inner.evicted += 1;
                Core::tombstone(&mut inner, &oldest, Gone::Evicted);
            }
            inner.grow(fresh.len() as u64);
            inner.free.append(&mut fresh);
            let inner = &mut *inner;
            let split = inner.free.len() - extra as usize;
            if let Some(Entry::InProgress(body)) = inner.live.get_mut(key) {
                body.chunks.extend(inner.free.drain(split..));
            }
            inner.in_progress += extra;
            core.wake_if_low(inner);
        }
        if let Some(Entry::InProgress(body)) = inner.live.get_mut(key) {
            let mut at = body.len as usize;
            let mut rest = bytes;
            while !rest.is_empty() {
                let (index, offset) = (at / CHUNK_BYTES, at % CHUNK_BYTES);
                let n = rest.len().min(CHUNK_BYTES - offset);
                body.chunks[index][offset..offset + n].copy_from_slice(&rest[..n]);
                at += n;
                rest = &rest[n..];
            }
            body.len = at as u64;
        }
        true
    }

    /// Completes `key`: it becomes held and the youngest on the completion order.
    pub fn finish(&self, key: &MemKey) {
        let mut inner = self.core().lock();
        // Only a capture in progress completes: a repeated finish leaves a held (or gone) key as it is.
        if !matches!(inner.live.get(key), Some(Entry::InProgress(_))) {
            return;
        }
        let Some(Entry::InProgress(body)) = inner.live.remove(key) else { unreachable!("matched above") };
        let chunks = body.chunks.len() as u64;
        inner.in_progress = inner.in_progress.saturating_sub(chunks);
        inner.held += chunks;
        inner.live.insert(key.clone(), Entry::Held(body));
        inner.order.push_back(key.clone());
    }

    /// Gives a completed capture's bytes once and forgets them (HD-17b).
    pub fn take(&self, key: &MemKey) -> Take {
        let mut inner = self.core().lock();
        if matches!(inner.live.get(key), Some(Entry::Held(_))) {
            let Some(Entry::Held(body)) = inner.live.remove(key) else { unreachable!("matched above") };
            inner.order.retain(|queued| queued != key);
            let chunks = body.chunks.len() as u64;
            inner.held = inner.held.saturating_sub(chunks);
            inner.out += chunks;
            inner.out_peak = inner.out_peak.max(inner.out);
            self.core().wake_if_low(&mut inner);
            return Take::Bytes(Taken { chunks: body.chunks, len: body.len, core: self.0.core.clone() });
        }
        if inner.live.contains_key(key) {
            return Take::Gone;
        }
        match inner.gone.get(key) {
            Some(Gone::Evicted) => Take::Evicted,
            Some(Gone::NotHeld(why)) => Take::NotHeld(why.clone()),
            None => Take::Gone,
        }
    }

    /// What the store knows of `key`, without taking it.
    pub fn peek(&self, key: &MemKey) -> Peek {
        let inner = self.core().lock();
        match (inner.live.get(key), inner.gone.get(key)) {
            (Some(Entry::InProgress(body)), _) => Peek::InProgress { chunks: body.chunks.len() as u64 },
            (Some(Entry::Held(body)), _) => Peek::Held { bytes: body.len },
            (None, Some(Gone::Evicted)) => Peek::Evicted,
            (None, Some(Gone::NotHeld(why))) => Peek::NotHeld(why.clone()),
            (None, None) => Peek::Absent,
        }
    }

    /// The store's counters.
    pub fn stats(&self) -> StoreStats {
        let core = self.core();
        let inner = core.lock();
        StoreStats {
            total: inner.total,
            free: inner.free.len() as u64,
            held: inner.held,
            in_progress: inner.in_progress,
            out: inner.out,
            out_peak: inner.out_peak,
            evicted: inner.evicted,
            not_held: inner.not_held,
            refill_allocs: core.refill_allocs.load(Ordering::SeqCst),
            fallback_allocs: core.fallback_allocs.load(Ordering::SeqCst),
            refill_discarded: core.refill_discarded.load(Ordering::SeqCst),
            pages_touched: core.pages_touched.load(Ordering::SeqCst),
            refill_started: core.refill_started.load(Ordering::SeqCst),
            refill_spawn_failed: core.refill_spawn_failed.load(Ordering::SeqCst),
        }
    }

    /// Recomputes the counters from the entries and checks the invariants: `total = free + held + in_progress + out`, the charged chunks within the capacity, the pool bound, the completion order.
    pub fn audit(&self) -> Result<(), String> {
        let core = self.core();
        let inner = core.lock();
        let (mut held, mut in_progress, mut held_keys) = (0_u64, 0_u64, 0_usize);
        for (key, entry) in &inner.live {
            let body = entry.body();
            let chunks = body.chunks.len() as u64;
            if chunks != chunks_for(body.len) {
                return Err(format!("{:?}: {chunks} chunks for {} bytes", key, body.len));
            }
            match entry {
                Entry::Held(_) => {
                    held += chunks;
                    held_keys += 1;
                    if !inner.order.contains(key) {
                        return Err(format!("{:?} is held but not on the completion order", key));
                    }
                }
                Entry::InProgress(_) => in_progress += chunks,
            }
        }
        if held != inner.held || in_progress != inner.in_progress {
            return Err(format!("counters held {} / in progress {} but the entries say {held} / {in_progress}", inner.held, inner.in_progress));
        }
        if inner.order.len() != held_keys {
            return Err(format!("the completion order has {} keys for {held_keys} held captures", inner.order.len()));
        }
        let free = inner.free.len() as u64;
        if (inner.free.capacity() as u64) < inner.total {
            return Err(format!("the free list's capacity {} is below the pool of {}", inner.free.capacity(), inner.total));
        }
        if inner.total != free + held + in_progress + inner.out {
            return Err(format!("total {} is not free {free} + held {held} + in progress {in_progress} + out {}", inner.total, inner.out));
        }
        if held + in_progress > core.cap_chunks {
            return Err(format!("charged chunks {} exceed the capacity of {}", held + in_progress, core.cap_chunks));
        }
        if inner.total > core.cap_chunks.saturating_add(inner.out_peak) {
            return Err(format!("the pool of {} chunks exceeds the capacity {} plus the peak lent {}", inner.total, core.cap_chunks, inner.out_peak));
        }
        Ok(())
    }
}

/// A completed capture's bytes, owned by the caller and outside the capacity (HD-17b); its chunks return to the pool when it is dropped.
pub struct Taken {
    chunks: Vec<Chunk>,
    len: u64,
    core: Arc<Core>,
}

impl Taken {
    /// The capture's length in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// True for a capture of no bytes.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Writes the bytes, one `write_all` per chunk, holding no lock (HD-17d).
    pub fn write_to(&self, out: &mut impl Write) -> io::Result<()> {
        let mut left = usize::try_from(self.len).unwrap_or(usize::MAX);
        for chunk in &self.chunks {
            let n = left.min(CHUNK_BYTES);
            out.write_all(&chunk[..n])?;
            left -= n;
        }
        Ok(())
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        let mut inner = self.core.lock();
        inner.out = inner.out.saturating_sub(self.chunks.len() as u64);
        debug_assert!(inner.free.capacity() >= inner.free.len() + self.chunks.len(), "returning a body must not reallocate the free list (HD-17d)");
        inner.free.append(&mut self.chunks);
    }
}

mod refill;
#[cfg(feature = "test-support")]
mod seam;
#[cfg(feature = "test-support")]
pub use seam::{LockHold, RefillGate, RefillPoint, StoreProbe};
