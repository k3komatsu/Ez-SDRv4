//! A fake Provider whose receive clock is placed by estimate (spec 01 TM-13b, TM-13d; spec 02 SC-13): the device cannot be told when to start, so it registers its clock at its estimate of the
//! first sample's root tick, publishes a block only once the Authority's `now` has reached the block's end, and, when more samples are held than `hold_cap`, ends the clock, discards what it
//! held and places a new one. The shape H1's real Provider follows; a Stop wins a restart (it registers no clock after Stop began).
//! Test code (PO-11 does not scan it).
#![allow(dead_code)]

use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use ezsdr_kernel::id::{ClockDomainId, ResourceId};
use ezsdr_kernel::module_api::{CoerceReport, Endpoint, ModuleError, Provider, ProviderInstance, StopMode};
use ezsdr_kernel::plan::{Fragment, PrepareReport};
use ezsdr_kernel::stream::{BlockFlags, DataLink, PublishOutcome};
use ezsdr_kernel::time::{ClockEstimate, ClockRegistry, Rational, SampleClockHandle, TimeAuthority, TimePoint};

use super::doubles::TestProvider;
use super::run_doubles::Probe;
use super::{block, header};

/// An overflow of `i64` in the arithmetic of the fake's counts and ends: refused, never wrapped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Overflow;

/// How many samples the clock counts by root tick `now`: ⌊max(0, now − origin) · (10^6 + ppm) · den / (10^6 · num)⌋, in `i128`, `Err` when it does not fit `i64`.
/// With `ppm` 0 it is the samples whose time has come on the root; with a `ppm` it is what a device whose crystal is off by that much has handed over.
pub fn samples_by(now: i64, origin: i64, ratio: Rational, ppm: i64) -> Result<i64, Overflow> {
    let elapsed = (i128::from(now) - i128::from(origin)).max(0);
    let scaled = elapsed.checked_mul(1_000_000 + i128::from(ppm)).and_then(|v| v.checked_mul(i128::from(ratio.den()))).ok_or(Overflow)?;
    let divisor = 1_000_000 * i128::from(ratio.num());
    i64::try_from(scaled / divisor).map_err(|_| Overflow)
}

/// What a device holds that the root has not reached: `n` samples handed over, `k` whose time has come; a backlog (`k` above `n`) is not held.
pub fn held(n: i64, k: i64) -> i64 {
    (n - k).max(0)
}

/// The root tick at which `samples` samples from `origin` end, an inexact end rounded up.
pub fn end_of(origin: i64, samples: i64, ratio: Rational) -> Result<i64, Overflow> {
    let ticks = (i128::from(samples) * i128::from(ratio.num()) + i128::from(ratio.den()) - 1) / i128::from(ratio.den());
    i64::try_from(ticks).ok().and_then(|ticks| origin.checked_add(ticks)).ok_or(Overflow)
}

/// One clock of the stream and what its producer owes the link on it.
pub struct Span {
    pub domain: ClockDomainId,
    pub origin: i64,
    pub ratio: Rational,
    /// The index of the next sample the device hands over; a discarded block is counted (RM-38).
    pub next: i64,
    /// One past the last sample the link accepted.
    pub accepted_until: i64,
    /// The link has not yet accepted the block that tells this clock follows a restart.
    pub restart: bool,
}

impl Span {
    /// A clock the user's start placed.
    pub fn started(domain: ClockDomainId, origin: i64, ratio: Rational) -> Span {
        Span { domain, origin, ratio, next: 0, accepted_until: 0, restart: false }
    }

    /// A clock placed to resume the stream after a loss: its first block tells so (SC-13).
    pub fn restarted(domain: ClockDomainId, origin: i64, ratio: Rational) -> Span {
        Span { domain, origin, ratio, next: 0, accepted_until: 0, restart: true }
    }

    /// The flags and `lost` of the next block, made before it is published.
    pub fn header(&self, _len: u32) -> (BlockFlags, Option<u64>) {
        if self.restart {
            (BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, (self.next > 0).then_some(self.next as u64))
        } else if self.next > self.accepted_until {
            (BlockFlags::GAP_BEFORE, Some((self.next - self.accepted_until) as u64))
        } else {
            (BlockFlags::NONE, None)
        }
    }

    /// What `publish` answered for a block of `len` samples: the samples are counted as handed over whatever the answer, and the link has accepted them unless it was `Full`.
    pub fn after_publish(&mut self, len: u32, outcome: PublishOutcome) {
        self.next += i64::from(len);
        if outcome != PublishOutcome::Full {
            self.accepted_until = self.next;
            self.restart = false;
        }
    }
}

/// `G` and `R` for the two flags the fake sets, `-` for none.
pub fn flag_text(flags: BlockFlags) -> String {
    let mut text = String::new();
    if flags.contains(BlockFlags::GAP_BEFORE) {
        text.push('G');
    }
    if flags.contains(BlockFlags::RESTARTED) {
        text.push('R');
    }
    if text.is_empty() { "-".to_owned() } else { text }
}

type Gate = (Mutex<bool>, Condvar);

struct State {
    stopping: bool,
    /// The running clock; `None` between the end of one and the registration of the next.
    span: Option<Span>,
    held_max: i64,
    restarts: u32,
}

struct Shared {
    state: Mutex<State>,
    before: Gate,
    after: Gate,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn open(gate: &Gate) {
    *gate.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    gate.1.notify_all();
}

fn wait(gate: &Gate) {
    let mut opened = gate.0.lock().unwrap_or_else(|e| e.into_inner());
    while !*opened {
        opened = gate.1.wait(opened).unwrap_or_else(|e| e.into_inner());
    }
}

/// What the worker thread needs, fixed at `start`.
struct Worker {
    shared: Arc<Shared>,
    probe: Probe,
    time: Arc<dyn TimeAuthority>,
    clocks: Arc<ClockRegistry>,
    links: Vec<Arc<dyn DataLink>>,
    stream: ResourceId,
    ratio: Rational,
    len: i64,
    ppm: i64,
    cap: i64,
    estimate: ClockEstimate,
    pause_before: Option<u32>,
    pause_after: Option<u32>,
}

impl Worker {
    fn record(&self, line: impl AsRef<str>) {
        self.probe.record(format!("fake:{}", line.as_ref()));
    }

    fn now(&self) -> i64 {
        let root = self.time.primary_root();
        self.time.now(root).and_then(|t| t.ticks_in(root)).expect("the primary root is governed")
    }

    fn root(&self) -> ClockDomainId {
        self.time.primary_root()
    }

    /// The Stop path: ends the running clock where its last sample ended; one that published nothing ends at its origin (TM-13b).
    fn end_on_stop(&self, st: &mut State) {
        let Some(span) = st.span.take() else { return };
        match end_of(span.origin, span.next, span.ratio) {
            Ok(ended_at) => {
                if self.clocks.end(span.domain, TimePoint::new(self.root(), ended_at)).is_err() {
                    self.record(format!("end_failed:{}", span.domain.local));
                } else {
                    self.record(format!("end:{}:{ended_at}", span.domain.local));
                }
            }
            Err(Overflow) => self.record("overflow"),
        }
    }

    fn run(&self) {
        let len = self.len;
        loop {
            let mut st = self.shared.lock();
            // 1. A Stop that began ends the clock and the worker.
            if st.stopping {
                self.end_on_stop(&mut st);
                break;
            }
            // 2. `now` is read once.
            let now = self.now();
            let State { span, held_max, .. } = &mut *st;
            let Some(span) = span.as_mut() else { break };
            let (Ok(n), Ok(k)) = (samples_by(now, span.origin, self.ratio, self.ppm), samples_by(now, span.origin, self.ratio, 0)) else {
                self.record("overflow");
                break;
            };
            // 3. Every block whose end has come on the root and that the device has handed over.
            while span.next + len <= n.min(k) {
                let (flags, lost) = span.header(len as u32);
                let first = span.next;
                let mut h = header(TimePoint::new(span.domain, first), len as u32, 1);
                h.flags = flags;
                h.lost = lost;
                let published = block(h);
                let mut outcome = PublishOutcome::Accepted;
                for link in &self.links {
                    outcome = link.publish(published.clone());
                }
                let lost_text = lost.map_or("-".to_owned(), |lost| lost.to_string());
                self.record(format!("pub:{}:{first}:{len}:{}:{lost_text}:{outcome:?}:{now}", span.domain.local, flag_text(flags)));
                span.after_publish(len as u32, outcome);
            }
            // 4. What the device holds that the root has not reached (the backlog, samples whose time has come, is not held).
            let held = held(n, k);
            *held_max = (*held_max).max(held);
            // 5. Past the cap: end the clock, discard what is held and place a new one.
            if held > self.cap {
                let Ok(ended_at) = end_of(span.origin, span.next, span.ratio) else {
                    self.record("overflow");
                    break;
                };
                if self.clocks.end(span.domain, TimePoint::new(self.root(), ended_at)).is_err() {
                    self.record(format!("end_failed:{}", span.domain.local));
                }
                self.record(format!("restart:{}:{ended_at}:{}", span.domain.local, n - span.next));
                st.span = None;
                st.restarts += 1;
                let index = st.restarts;
                drop(st);
                if self.pause_before == Some(index) {
                    self.record("paused:before");
                    wait(&self.shared.before);
                }
                let mut st = self.shared.lock();
                // A Stop that began while the lock was free wins: no clock is registered (TM-13b).
                if st.stopping {
                    self.record("restart_skipped");
                    break;
                }
                let origin = self.now();
                let registered =
                    self.clocks.declare_sample_clock(self.stream.clone(), self.root(), self.ratio).and_then(|handle| self.clocks.register_estimated_sample_clock(&handle, origin, self.estimate));
                let Ok(domain) = registered else {
                    self.record("register_failed");
                    break;
                };
                st.span = Some(Span::restarted(domain, origin, self.ratio));
                self.record(format!("registered:{}:{origin}", domain.local));
                drop(st);
                if self.pause_after == Some(index) {
                    self.record("paused:after");
                    wait(&self.shared.after);
                }
                continue;
            }
            drop(st);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let held_max = self.shared.lock().held_max;
        self.record(format!("held_max:{held_max}"));
    }
}

/// What `prepare` leaves for `start`.
struct Prepared {
    time: Arc<dyn TimeAuthority>,
    clocks: Arc<ClockRegistry>,
    links: Vec<Arc<dyn DataLink>>,
    stream: ResourceId,
    handle: SampleClockHandle,
}

/// The Provider. Records `fake:<line>` into `probe`: `started`, `pub`, `restart`, `registered`, `restart_skipped`, `end`, `paused:before|after` and `held_max` (the formats are in the tests).
pub struct UntimedFake {
    inner: TestProvider,
    probe: Probe,
    ratio: Rational,
    block_len: u32,
    ppm: i64,
    hold_cap: i64,
    estimate: ClockEstimate,
    pause_before: Option<u32>,
    pause_after: Option<u32>,
    prepared: Option<Prepared>,
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl UntimedFake {
    /// A Provider at `path` with a 1 kS/s clock of 10-sample blocks and no drift.
    pub fn new(path: &str, probe: &Probe) -> UntimedFake {
        UntimedFake {
            inner: TestProvider::new(path, 2),
            probe: probe.clone(),
            ratio: Rational::new(1_000_000, 1).expect("a valid ratio"),
            block_len: 10,
            ppm: 0,
            hold_cap: 20,
            estimate: ClockEstimate::default(),
            pause_before: None,
            pause_after: None,
            prepared: None,
            shared: Arc::new(Shared {
                state: Mutex::new(State { stopping: false, span: None, held_max: 0, restarts: 0 }),
                before: (Mutex::new(false), Condvar::new()),
                after: (Mutex::new(false), Condvar::new()),
            }),
            worker: None,
        }
    }

    /// Root ticks per sample.
    pub fn ratio(mut self, num: u64, den: u64) -> UntimedFake {
        self.ratio = Rational::new(num, den).expect("a valid ratio");
        self
    }

    /// Samples per block.
    pub fn block_len(mut self, n: u32) -> UntimedFake {
        self.block_len = n;
        self
    }

    /// How far the device's crystal is off, in parts per million (±50 000 at most).
    pub fn ppm(mut self, p: i64) -> UntimedFake {
        assert!(p.abs() <= 50_000, "test: a crystal at most 5 % off");
        self.ppm = p;
        self
    }

    /// The most samples it holds before it restarts, counted in samples.
    pub fn hold_cap(mut self, n: i64) -> UntimedFake {
        self.hold_cap = n;
        self
    }

    /// The estimate its clocks carry.
    pub fn estimate(mut self, e: ClockEstimate) -> UntimedFake {
        self.estimate = e;
        self
    }

    /// Stops the worker at its `i`-th restart, after it ended the clock and before it takes the lock to decide: only Stop opens the gate.
    pub fn pause_before_decision(mut self, i: u32) -> UntimedFake {
        self.pause_before = Some(i);
        self
    }

    /// Stops the worker at its `i`-th restart, after it registered the new clock: only Stop opens the gate.
    pub fn pause_after_register(mut self, i: u32) -> UntimedFake {
        self.pause_after = Some(i);
        self
    }

    fn record(&self, line: impl AsRef<str>) {
        self.probe.record(format!("fake:{}", line.as_ref()));
    }
}

impl Provider for UntimedFake {
    fn instance(&self) -> &ProviderInstance {
        self.inner.instance()
    }

    fn coerce(&self, request: &ezsdr_kernel::module_api::Requested) -> Result<CoerceReport, ModuleError> {
        self.inner.coerce(request)
    }

    fn prepare(&mut self, f: &Fragment, ctx: ezsdr_kernel::module_api::PrepareContext) -> Result<PrepareReport, ModuleError> {
        self.record("prepare");
        let stream = self.inner.instance().id.child("rx").map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
        let handle = ctx.clocks.declare_sample_clock(stream.clone(), ctx.time.primary_root(), self.ratio).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
        let links = ctx
            .links
            .iter()
            .filter_map(|attached| match &attached.endpoint {
                Endpoint::StreamOut(link) => Some(link.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        if links.len() != 1 {
            return Err(ModuleError::rejected(format!("test: the rig has {} output links, expected one", links.len())));
        }
        self.prepared = Some(Prepared { time: ctx.time.clone(), clocks: ctx.clocks.clone(), links, stream, handle });
        self.inner.prepare(f, ctx)
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        self.record("arm");
        Ok(())
    }

    fn start(&mut self, at: Option<TimePoint>) -> Result<(), ModuleError> {
        let prepared = self.prepared.take().ok_or_else(|| ModuleError::rejected("test: not prepared"))?;
        let root = prepared.time.primary_root();
        let origin = match at {
            Some(t0) => t0.ticks_in(root),
            None => prepared.time.now(root).and_then(|t| t.ticks_in(root)),
        }
        .map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
        let domain = prepared.clocks.register_estimated_sample_clock(&prepared.handle, origin, self.estimate).map_err(|e| ModuleError::rejected(format!("test: {e}")))?;
        self.shared.lock().span = Some(Span::started(domain, origin, self.ratio));
        self.record(format!("started:{}:{origin}", domain.local));
        let worker = Worker {
            shared: self.shared.clone(),
            probe: self.probe.clone(),
            time: prepared.time,
            clocks: prepared.clocks,
            links: prepared.links,
            stream: prepared.stream,
            ratio: self.ratio,
            len: i64::from(self.block_len),
            ppm: self.ppm,
            cap: self.hold_cap,
            estimate: self.estimate,
            pause_before: self.pause_before,
            pause_after: self.pause_after,
        };
        self.worker = Some(std::thread::spawn(move || worker.run()));
        Ok(())
    }

    fn stop(&mut self, _mode: StopMode) -> Result<(), ModuleError> {
        self.record("stop");
        self.shared.lock().stopping = true;
        open(&self.shared.before);
        open(&self.shared.after);
        // The worker never blocks once the gates are open, so a plain join (outside the lock) cannot hang.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        Ok(())
    }

    fn cleanup(&mut self) {
        self.record("cleanup");
        self.prepared = None;
    }
}
