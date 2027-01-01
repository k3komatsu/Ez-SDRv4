//! Ez-SDR v4 Module ezsdr.sink.capture 1.1.0 (design/10-host-data-path.md).
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod sigmf;
mod store;
pub use sigmf::sigmf_meta;
use sigmf::{add_frequency, add_utc};
pub use store::{CHUNK_BYTES, CaptureStore, MemKey, NotHeld, Peek, StoreStats, Take, Taken};
#[cfg(feature = "test-support")]
pub use store::{LockHold, RefillGate, RefillPoint, StoreProbe};

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;

use ezsdr_hostmem::interleave;
use ezsdr_kernel::binding::Binding;
use ezsdr_kernel::contract::DataContractId;
use ezsdr_kernel::event::{Action, ActionId, Event, EventKind, EventSink, EventSource, Severity, Target};
use ezsdr_kernel::hash::{ContentHash, ContentHasher};
use ezsdr_kernel::id::{ClockDomainId, ModuleId, RunId};
use ezsdr_kernel::manifest::ArtifactRef;
use ezsdr_kernel::module_api::{
    ActionReceiver, Dispatched, Endpoint, ModuleDescriptor, ModuleError, ModuleRef, Role, Sink, SinkDescriptor, StepOutcome, StopMode, StopOutcome, Version, VersionReq, VocabularyRequirement,
};
use ezsdr_kernel::plan::{Fragment, PrepareReport};
use ezsdr_kernel::spec::{Ident, Key, Namespace, OutputReq, Scalar, Value};
use ezsdr_kernel::stream::{BlockFlags, BlockHeader, ContinuityBuilder, ContinuityMap, DataLink, DropCarry, StreamError};
use ezsdr_kernel::time::{AbsoluteDeadline, ClockRegistry, ClockRelation, Converted, Duration, TimeAuthority, TimeError, TimePoint};
use ezsdr_sink::{CANCEL_REQUEST, CAPTURE_ARTIFACT_KIND, CAPTURE_IN_MEMORY, CAPTURE_SAMPLES, CAPTURE_WRITTEN, CaptureWrittenPayload, REQUEST_REJECTED, RequestRejectedPayload};

const CF32_CONTRACT: &str = "ezsdr.stream.cf32";
const SC16_CONTRACT: &str = "ezsdr.stream.sc16";

/// The SigMF specification version the metadata follows (HD-15).
const SIGMF_VERSION: &str = "1.2.6";

fn module_ref() -> ModuleRef {
    ModuleRef { id: ModuleId::parse("ezsdr.sink.capture").expect("a valid Module id"), version: Version::new(1, 2, 0) }
}

/// The Module descriptor for `ezsdr.sink.capture` 1.2.0 (HD-7; Phase 6, VD-1).
pub fn descriptor() -> ModuleDescriptor {
    let mut descriptor = ModuleDescriptor::new(
        module_ref(),
        vec![Role::Sink],
        vec![VocabularyRequirement { id: Namespace::parse("sink").expect("a valid Vocabulary namespace"), req: VersionReq(Version::new(1, 1, 0)) }],
    );
    descriptor.impl_hash = Some(ContentHash::of_bytes(b"ezsdr.sink.capture 1.2.0"));
    descriptor
}

/// The host-memory formats and artifact kind the capture Sink accepts (HD-7).
pub fn sink_descriptor() -> SinkDescriptor {
    SinkDescriptor::new(
        module_ref(),
        Namespace::parse("ezsdr.sink.capture").expect("a valid Sink kind"),
        vec![ezsdr_hostmem::HOST_MEMORY],
        vec![DataContractId::parse(CF32_CONTRACT).expect("a valid contract id"), DataContractId::parse(SC16_CONTRACT).expect("a valid contract id")],
        vec![Namespace::parse(CAPTURE_ARTIFACT_KIND).expect("a valid artifact kind")],
    )
}

struct Capture {
    id: Option<Ident>,
    n: u64,
    at: Option<AbsoluteDeadline>,
    written: u64,
    /// Requested with `sink.in_memory` (HD-17): its bytes go to the store, not a file.
    memory: bool,
    dest: Option<Dest>,
    bps: Option<usize>,
    contract: Option<DataContractId>,
    builders: Vec<ContinuityMap>,
    builder: Option<(ContinuityBuilder, ClockDomainId, u16)>,
    started: bool,
    /// The request's ActionId (HD-16); none for the output's own capture.
    request: Option<ActionId>,
    /// No lower bound of its own: the output's own capture, a request with no `at`, or one whose instant the Kernel chose (`Dispatched.untimed`, RS-19). Such a
    /// request that starts after another capture takes that capture's end as its only lower bound (HD-10).
    untimed: bool,
    /// Where its first continuity map starts when it inherited the end of the capture before it (HD-10): the whole interval up to its first sample is one gap.
    known_start: Option<TimePoint>,
    /// Just past the last sample it recorded.
    end: Option<TimePoint>,
}

/// Where a started capture's bytes go: one fact, not a flag beside a file (HD-10, HD-17).
enum Dest {
    File(PathBuf, HashedFile<File>),
    /// A capture in memory hashes and counts every byte it records, held by the store or not (HD-17).
    Memory {
        key: MemKey,
        hasher: ContentHasher,
        size: u64,
        held: bool,
    },
}

/// A capture's file, hashing exactly the bytes the file accepts, in order (HD-10): a
/// partial or failed write leaves the hash and size describing what reached the file.
struct HashedFile<W> {
    file: W,
    hasher: ContentHasher,
    size: u64,
}

impl<W: Write> Write for HashedFile<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let accepted = self.file.write(buf)?;
        self.hasher.update(&buf[..accepted]);
        self.size += accepted as u64;
        Ok(accepted)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Capture {
    fn new(id: Option<Ident>, n: u64, at: Option<AbsoluteDeadline>, request: Option<ActionId>, memory: bool, untimed: bool) -> Capture {
        Capture {
            request,
            id,
            n,
            at,
            written: 0,
            memory,
            dest: None,
            bps: None,
            contract: None,
            builders: Vec::new(),
            builder: None,
            started: false,
            untimed: untimed || at.is_none(),
            known_start: None,
            end: None,
        }
    }
}

/// Captures requested stream samples into hashed files and continuity records (HD-7…HD-13).
pub struct CaptureSink {
    dir: PathBuf,
    descriptor: SinkDescriptor,
    output: Option<Ident>,
    /// The event source the Kernel handed this instance (KC-8).
    source: Option<EventSource>,
    run: Option<RunId>,
    clocks: Option<Arc<ClockRegistry>>,
    /// The primary root's relation to UTC, where the Run has one (TM-18).
    utc: Option<ClockRelation>,
    time: Option<Arc<dyn TimeAuthority>>,
    events: Option<Arc<dyn EventSink>>,
    actions: Option<Arc<dyn ActionReceiver>>,
    link: Option<Arc<dyn DataLink>>,
    queue: VecDeque<Capture>,
    /// The end of the capture that finished last while another request was queued behind it, in that capture's SampleClock; none once the queue is empty (HD-10).
    seam: Option<TimePoint>,
    done: Vec<ArtifactRef>,
    /// The Session's store of captures in memory (HD-8); none for a Run that holds nothing in memory.
    store: Option<CaptureStore>,
    /// The most blocks one `step` receives in a device-paced class (HD-11); none in a stepped class. Set in every `prepare`.
    step_blocks: Option<usize>,
    /// The feed capacity read at prepare: the most blocks a link holds when a targeted `Stop` takes its carry, which the Stop then discards (HD-11).
    capacity: u32,
}

/// Blocks per step never go below this (HD-11): about 160 µs of work at 200 MS/s, a quarter of what a 64-block link holds.
const MIN_STEP_BLOCKS: u32 = 16;
/// A link holds at most `capacity` blocks once its producer has stopped, so a step of `capacity / 512` blocks drains it in 513 rounds, under `STEP_ROUND_CAP` (HD-11).
const DRAIN_ROUNDS: u32 = 512;

fn step_blocks_for(capacity: u32) -> usize {
    capacity.div_ceil(DRAIN_ROUNDS).max(MIN_STEP_BLOCKS) as usize
}

impl CaptureSink {
    /// Builds a capture Sink from its binding, refusing unsupported Module content (HD-8).
    pub fn from_binding(binding: &Binding) -> Result<CaptureSink, ModuleError> {
        binding.module.resolve_own(&module_ref()).map_err(|why| ModuleError::rejected(format!("HD-8: {why}")))?;
        if binding.profile.is_some() {
            return Err(ModuleError::rejected("HD-8: the capture Sink has no profiles"));
        }
        if binding.selector.len() != 1 {
            return Err(ModuleError::rejected("HD-8: selector must contain exactly the `dir` string"));
        }
        let dir = match binding.selector.get(&Ident::parse("dir").expect("a valid selector key")) {
            Some(Value::Scalar(Scalar::Str(dir))) => PathBuf::from(dir),
            _ => {
                return Err(ModuleError::rejected("HD-8: selector must contain exactly the `dir` string"));
            }
        };
        Ok(CaptureSink {
            dir,
            descriptor: sink_descriptor(),
            output: None,
            source: None,
            run: None,
            clocks: None,
            utc: None,
            time: None,
            events: None,
            actions: None,
            link: None,
            queue: VecDeque::new(),
            seam: None,
            done: Vec::new(),
            store: None,
            step_blocks: None,
            capacity: 0,
        })
    }

    /// Gives the Sink the Session's `CaptureStore`, so it serves `sink.in_memory` (HD-8, HD-17).
    pub fn with_store(mut self, store: CaptureStore) -> CaptureSink {
        self.store = Some(store);
        self
    }

    fn reject(&self, message: impl Into<String>) -> ModuleError {
        ModuleError::rejected(message)
    }

    fn event_for_rejection(&self, action: ActionId, kind: &str, reason: String) {
        let (Some(events), Some(time), Some(source)) = (&self.events, &self.time, &self.source) else {
            return;
        };
        let root = time.primary_root();
        let Ok(now) = time.now(root) else {
            return;
        };
        let event = Event {
            source: source.clone(),
            time: now,
            severity: Severity::Warning,
            kind: EventKind::parse(REQUEST_REJECTED).expect("a valid Sink event kind"),
            payload: serde_json::to_value(RequestRejectedPayload { action, kind: kind.to_owned(), reason }).expect("a rejection payload is JSON"),
        };
        let _ = events.emit_answer(action, event);
    }

    fn handle_action(&mut self, dispatched: Dispatched) -> Result<(), ModuleError> {
        let id = dispatched.id;
        let untimed = dispatched.untimed;
        match dispatched.action {
            // The Kernel routes by target (KC-23), so a capture that arrives here is this output's.
            Action::Command { ns, verb, params, at, .. } if ezsdr_sink::is_capture(&ns, &verb) => {
                self.request(id, untimed, at, &params);
            }
            Action::Stop { target: Some(Target::Output { output }) } if self.output.as_ref() == Some(&output) => {
                // HD-11: whatever the front's state, the Stop takes the link's carry and discards the blocks queued before it (at most `capacity` are queued at the take),
                // so no request handled afterwards records them.
                let carry = self.link.as_ref().map_or_else(DropCarry::default, |link| link.take_drop_carry());
                if let Some(link) = &self.link {
                    for _ in 0..self.capacity {
                        if link.receive().is_none() {
                            break;
                        }
                    }
                }
                if self.queue.front().is_some_and(|capture| capture.started) {
                    self.finish_front(true, carry, false)?;
                }
                // A discarded request is answered, so its client does not wait out its
                // timeout (HD-11; Review I, P2-1).
                for discarded in std::mem::take(&mut self.queue) {
                    if let Some(request) = discarded.request {
                        self.event_for_rejection(request, "command", "HD-11: discarded by a Stop for the Sink".to_owned());
                    }
                }
                self.seam = None;
            }
            Action::Command { target: Target::Output { output }, ns, verb, params, at } if self.output.as_ref() == Some(&output) && ezsdr_sink::is_cancel(&ns, &verb) => {
                self.cancel(id, untimed || at.is_none(), &params)?;
            }
            other => {
                let kind = action_kind(&other);
                self.event_for_rejection(id, kind, format!("HD-14: Action kind `{kind}` is not supported by the capture Sink"));
            }
        }
        Ok(())
    }

    /// HD-10, HD-14: queues the request a `sink.capture` makes, or answers why it cannot be served; a parameter the verb does not have is refused, never dropped.
    fn request(&mut self, id: ActionId, untimed: bool, at: Option<AbsoluteDeadline>, params: &BTreeMap<Key, Value>) {
        match self.parse_request(params) {
            Ok((n, memory)) => {
                if let (true, Some(store)) = (memory, &self.store) {
                    store.arm();
                }
                self.queue.push_back(Capture::new(None, n, at, Some(id), memory, untimed));
            }
            Err(reason) => self.event_for_rejection(id, "command", format!("HD-14: {reason}")),
        }
    }

    fn parse_request(&self, params: &BTreeMap<Key, Value>) -> Result<(u64, bool), String> {
        if let Some(key) = params.keys().find(|key| key.as_str() != CAPTURE_SAMPLES && key.as_str() != CAPTURE_IN_MEMORY) {
            return Err(format!("sink.capture takes no parameter {key}"));
        }
        let get = |key: &str| params.get(&Key::parse(key).expect("a valid Sink key"));
        let n = match get(CAPTURE_SAMPLES) {
            Some(Value::Scalar(Scalar::Int(n))) if *n >= 1 => *n as u64,
            _ => return Err(format!("a capture takes 1 sample or more ({CAPTURE_SAMPLES}, a positive Int)")),
        };
        let memory = match get(CAPTURE_IN_MEMORY) {
            None => false,
            Some(Value::Scalar(Scalar::Bool(memory))) => *memory,
            Some(_) => return Err(format!("{CAPTURE_IN_MEMORY} must be a Bool")),
        };
        if memory && self.store.is_none() {
            return Err(format!("this Run holds no capture in memory; ask sink.capture without {CAPTURE_IN_MEMORY}"));
        }
        Ok((n, memory))
    }

    /// HD-11: `sink.cancel` removes one request from the queue. A request that has not started is answered under its own id; the recording front is closed `partial`
    /// without taking the link's carry or discarding a queued block, so the next request continues from the next block. A request the queue does not hold (answered,
    /// unknown, another output's, the output's own capture) is not an error of the Run: the cancel is answered under its own id (HD-14), as is a malformed one.
    fn cancel(&mut self, id: ActionId, untimed: bool, params: &BTreeMap<Key, Value>) -> Result<(), ModuleError> {
        if !untimed {
            self.event_for_rejection(id, "command", "HD-14: sink.cancel takes effect when it is received and carries no `at`; this one carries one".to_owned());
            return Ok(());
        }
        let request = match (params.len(), params.get(&Key::parse(CANCEL_REQUEST).expect("a valid Sink key"))) {
            (1, Some(Value::Scalar(Scalar::Int(n)))) if *n >= 0 => ActionId(*n as u64),
            _ => {
                self.event_for_rejection(id, "command", format!("HD-14: sink.cancel needs exactly one parameter, {CANCEL_REQUEST}, an Int >= 0"));
                return Ok(());
            }
        };
        let Some(position) = self.queue.iter().position(|capture| capture.request == Some(request)) else {
            self.event_for_rejection(id, "command", format!("HD-14: no queued request {}", request.0));
            return Ok(());
        };
        if position == 0 && self.queue.front().is_some_and(|capture| capture.started) {
            self.finish_front(true, DropCarry::default(), false)?;
        } else {
            self.queue.remove(position);
            self.event_for_rejection(request, "command", format!("HD-11: cancelled by action {}", id.0));
        }
        if self.queue.is_empty() {
            self.seam = None;
        }
        Ok(())
    }

    fn process_block(&mut self, block: &ezsdr_kernel::stream::BlockRef, carry: DropCarry) -> Result<(), ModuleError> {
        let header = block.header().clone();
        let bps = match header.contract.as_str() {
            CF32_CONTRACT => 8,
            SC16_CONTRACT => 4,
            contract => {
                return Err(self.reject(format!("HD-10: contract {contract} is not supported by the capture Sink")));
            }
        };
        let clocks = self.clocks.as_ref().expect("prepare installs the ClockRegistry").clone();
        // HD-10: a carry goes to a capture recording before the block, or stays pending for a
        // capture that starts in it when `at` precedes the block's first sample (below); otherwise it is discarded.
        let mut carry_pending = true;
        // A capture that starts in this block: the lower bound its leading gap is clipped to,
        // and whether `at` itself precedes the block's first sample (HD-10).
        let mut starting: Option<(Option<i64>, bool)> = None;
        let mut sample = 0_usize;
        while sample < header.len as usize {
            let Some((at, untimed)) = self.queue.front().map(|capture| (capture.at, capture.untimed)) else {
                break;
            };
            let is_started = self.queue.front().is_some_and(|capture| capture.started);
            if !is_started {
                // HD-10: a seam in this block's SampleClock is the end of the capture before this request, which stood in the queue when it ended.
                let domain = header.first_sample_time.domain();
                let seam = self.seam.filter(|seam| seam.domain() == domain).and_then(|seam| seam.ticks_in(domain).ok());
                // An untimed request that inherits a seam starts at the seam and no later (its `at` is only the instant the Kernel admitted it).
                let at = if seam.is_some() && untimed { None } else { at };
                let lower = match lower_tick(&header, at, &clocks) {
                    Ok(lower) => lower,
                    Err(error) => {
                        if let Some(request) = self.queue.pop_front().and_then(|capture| capture.request) {
                            self.event_for_rejection(request, "command", format!("HD-14: capture start time cannot be converted: {error}"));
                        }
                        if self.queue.is_empty() {
                            self.seam = None;
                        }
                        continue;
                    }
                };
                let first = header.first_sample_time.ticks_in(domain).unwrap_or_default(); // own domain
                let (lower, before_block) = match seam {
                    // With a seam the capture's known start is `lower`; the carry is the interval's own when that start precedes the block (SC-30b), one rule for both.
                    Some(seam) => {
                        let lower = lower.map_or(seam, |lower| lower.max(seam));
                        (Some(lower), lower < first)
                    }
                    None => (lower, at_precedes_block(&header, at, &clocks)),
                };
                let Some(start) = sample_at_or_after(sample, &header, lower) else {
                    // HD-10: samples the Sink skips while this request waits are nobody's to record: the seam moves over them, so a successor never records them as a gap.
                    if let (Some(seam), Ok(end)) = (seam, header.end_time()) {
                        if end.ticks_in(domain).is_ok_and(|end| end > seam) {
                            self.seam = Some(end);
                        }
                    }
                    break;
                };
                sample = start;
                starting = Some((lower, before_block));
                self.start_front(bps, header.contract.clone(), header.channels)?;
                if let (Some(_), Some(lower)) = (seam, lower) {
                    self.queue.front_mut().expect("a capture is queued").known_start = Some(TimePoint::new(domain, lower));
                }
            }

            let same_contract = self.queue.front().is_some_and(|capture| capture.contract.as_ref() == Some(&header.contract));
            if !same_contract {
                // The carry also stays pending for a capture that starts in this block (HD-10).
                self.finish_front(true, if carry_pending { carry } else { DropCarry::default() }, true)?;
                continue;
            }

            let available = header.len as usize - sample;
            let needed = self.queue.front().expect("a capture is queued").n.saturating_sub(self.queue.front().expect("a capture is queued").written);
            let take = available.min(usize::try_from(needed).unwrap_or(usize::MAX));
            if take == 0 {
                self.finish_front(false, DropCarry::default(), false)?;
                continue;
            }
            let mut overlap = sliced_header(&header, sample, take)?;
            if let Some((lower, before_block)) = starting.take() {
                carry_pending &= before_block;
                clip_leading_gap(&mut overlap, lower);
            }
            let push_carry = if carry_pending {
                carry_pending = false;
                carry
            } else {
                DropCarry::default()
            };
            let bytes = interleave(block, bps, sample, sample + take);
            let expected_bytes = take.checked_mul(header.channels as usize).and_then(|n| n.checked_mul(bps)).ok_or_else(|| self.reject("HD-10: capture byte count overflows"))?;
            if bytes.len() != expected_bytes {
                return Err(self.reject("HD-10: block has no readable host bytes for its declared contract"));
            }
            let capture = self.queue.front_mut().expect("a capture is queued");
            push_continuity(capture, &overlap, push_carry)?;
            match capture.dest.as_mut().ok_or_else(|| ModuleError::rejected("HD-10: capture file was not opened"))? {
                Dest::File(path, file) => {
                    if let Err(error) = file.write_all(&bytes) {
                        let error = ModuleError::rejected(format!("HD-10: cannot write {}: {error}", path.display()));
                        // HD-13: its file holds part of a block that its continuity counts whole, so `stop` must not list it.
                        // HD-10: and its predecessor's end is nobody's seam any more.
                        self.seam = None;
                        self.queue.pop_front();
                        return Err(error);
                    }
                }
                Dest::Memory { key, hasher, size, held } => {
                    hasher.update(&bytes);
                    *size += bytes.len() as u64;
                    if *held {
                        *held = self.store.as_ref().is_some_and(|store| store.append(key, &bytes));
                    }
                }
            }
            capture.written = capture.written.saturating_add(take as u64);
            capture.end = overlap.end_time().ok();
            sample += take;
            if capture.written == capture.n {
                self.finish_front(false, DropCarry::default(), false)?;
            }
        }
        Ok(())
    }

    /// Makes every later write to the open capture's file fail, as a full disk does.
    #[cfg(feature = "test-support")]
    pub fn fail_writes(&mut self) {
        let Some(Dest::File(path, file)) = self.queue.front_mut().and_then(|capture| capture.dest.as_mut()) else { panic!("no capture has an open file") };
        file.file = File::open(path).expect("the capture's file opens read-only");
    }

    fn start_front(&mut self, bps: usize, contract: DataContractId, channels: u16) -> Result<(), ModuleError> {
        let output = self.output.as_ref().ok_or_else(|| ModuleError::rejected("HD-10: output id is missing"))?;
        // HD-16: a requested capture is named by its request's ActionId, the output's own
        // by the output; the Kernel files both under the output (RS-38).
        let front = self.queue.front().expect("a capture is queued");
        let (id, stem) = match (front.request, front.id.clone()) {
            (Some(request), _) => {
                let id = Ident::parse(&format!("capture_{}", request.0)).map_err(|error| ModuleError::rejected(format!("HD-10: {error}")))?;
                let stem = format!("{output}_{id}");
                (id, stem)
            }
            (None, Some(id)) => (id, output.to_string()),
            (None, None) => return Err(ModuleError::rejected("HD-10: a capture has neither a request nor an id")),
        };
        let dest = if let (true, Some(request), Some(store)) = (front.memory, front.request, &self.store) {
            // HD-17a: the first block's channel count and width estimate the capture; the store checks it against the capacity.
            let estimate = front.n.saturating_mul(u64::from(channels)).saturating_mul(bps as u64);
            let key = MemKey::new(output.clone(), request);
            let held = store.begin(key.clone(), estimate);
            Dest::Memory { key, hasher: ContentHasher::new(), size: 0, held }
        } else {
            let run = self.run.as_ref().ok_or_else(|| ModuleError::rejected("HD-10: Run id is missing"))?;
            let safe_run: String = run.as_str().chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
            // HD-15: the capture's file is a SigMF Dataset, whatever its contract.
            let file_name = format!("{safe_run}_{stem}.sigmf-data");
            let absolute = std::path::absolute(self.dir.join(file_name)).map_err(|error| ModuleError::rejected(format!("HD-10: cannot resolve capture path: {error}")))?;
            let file = File::create_new(&absolute).map_err(|error| ModuleError::rejected(format!("HD-10: cannot create {}: {error}", absolute.display())))?;
            Dest::File(absolute, HashedFile { file, hasher: ContentHasher::new(), size: 0 })
        };
        let capture = self.queue.front_mut().expect("a capture is queued");
        capture.id = Some(id);
        capture.dest = Some(dest);
        capture.bps = Some(bps);
        capture.contract = Some(contract);
        capture.started = true;
        Ok(())
    }

    fn finish_front(&mut self, partial: bool, carry: DropCarry, contract_change: bool) -> Result<(), ModuleError> {
        let Some(mut capture) = self.queue.pop_front() else {
            return Ok(());
        };
        // HD-10: the next request inherits this capture's end, but not across a contract change, where this capture keeps the carry (HD-10).
        self.seam = if capture.started && !self.queue.is_empty() && capture.end.is_some() && !contract_change { capture.end } else { None };
        if let Some((builder, _, _)) = capture.builder.take() {
            capture.builders.push(builder.finish(carry));
        }
        if !capture.started {
            return Ok(());
        }
        let Some(dest) = capture.dest.take() else {
            return Err(ModuleError::rejected("HD-10: started capture has no file"));
        };
        // A capture in memory is complete once the store has it or has recorded why not (HD-16); a file once it is closed.
        let (uri, hash, size_bytes, file_path) = match dest {
            Dest::File(path, mut hashed) => {
                hashed.flush().map_err(|error| ModuleError::rejected(format!("HD-10: cannot flush {}: {error}", path.display())))?;
                let HashedFile { file, hasher, size } = hashed;
                drop(file);
                (format!("file://{}", path.display()), hasher.finish(), size, Some(path))
            }
            Dest::Memory { key, hasher, size, held } => {
                let run = self.run.as_ref().ok_or_else(|| ModuleError::rejected("HD-10: Run id is missing"))?;
                if let (true, Some(store)) = (held, &self.store) {
                    store.finish(&key);
                }
                (key.uri(run), hasher.finish(), size, None)
            }
        };
        let id = capture.id.take().ok_or_else(|| ModuleError::rejected("HD-10: started capture has no id"))?;
        let mut artifact = ArtifactRef::new(id, Namespace::parse(CAPTURE_ARTIFACT_KIND).expect("a valid artifact kind"), uri, size_bytes, partial, capture.builders);
        artifact.hash = Some(hash);
        artifact.contract = capture.contract.clone();
        self.done.push(artifact);
        // HD-15: a Recording has one sample rate and one channel count, so only a
        // capture with a single ContinuityMap gets metadata, and only a file has any. The data's ArtifactRef is
        // recorded first, so a failed metadata write cannot cost the capture, and the
        // metadata is renamed into place, so a reader never sees half of it.
        if let Some(path) = file_path {
            let done = self.done.last().expect("the capture was just recorded");
            if let ([map], Some(contract)) = (done.continuity.as_slice(), capture.contract.as_ref()) {
                let clocks = self.clocks.as_ref().expect("prepare installs the ClockRegistry");
                let rate = clocks.nominal_rate(map.domain).map_err(|error| ModuleError::rejected(format!("HD-15: {error} ({})", path.display())))?;
                let mut meta = sigmf_meta(map, rate, contract, partial).map_err(|reason| ModuleError::rejected(format!("{reason} ({})", path.display())))?;
                if let Some(record) = clocks.sample_clock_record(map.domain) {
                    if let Some(frequency_hz) = ezsdr_radio::rx_clock_frequencies(&record) {
                        add_frequency(&mut meta, &frequency_hz);
                    }
                    if let Some(utc) = &self.utc {
                        add_utc(&mut meta, clocks, &record, utc);
                    }
                }
                let meta_path = path.with_extension("sigmf-meta");
                let staged = path.with_extension("sigmf-meta.partial");
                let text = serde_json::to_string_pretty(&meta).expect("SigMF metadata is JSON");
                fs::write(&staged, text).and_then(|()| fs::rename(&staged, &meta_path)).map_err(|error| ModuleError::rejected(format!("HD-15: cannot write {}: {error}", meta_path.display())))?;
            }
        }
        self.announce(self.done.last().expect("the capture was just recorded").clone(), capture.request);
        Ok(())
    }

    /// HD-16: `sink.CAPTURE_WRITTEN` with the artifact just recorded and its request's id.
    fn announce(&self, artifact: ArtifactRef, action: Option<ActionId>) {
        let (Some(events), Some(time), Some(source)) = (&self.events, &self.time, &self.source) else {
            return;
        };
        let Ok(now) = time.now(time.primary_root()) else {
            return;
        };
        let event = Event {
            source: source.clone(),
            time: now,
            severity: Severity::Info,
            kind: EventKind::parse(CAPTURE_WRITTEN).expect("a valid Sink event kind"),
            payload: serde_json::to_value(CaptureWrittenPayload { artifact, action }).expect("an ArtifactRef is JSON"),
        };
        // The written capture of a request is that Action's answer; the capture queued at prepare names no Action.
        let _ = match action {
            Some(action) => events.emit_answer(action, event),
            None => events.emit_control(event),
        };
    }
}

impl Sink for CaptureSink {
    fn descriptor(&self) -> &SinkDescriptor {
        &self.descriptor
    }

    fn prepare(&mut self, fragment: &Fragment, ctx: ezsdr_kernel::module_api::PrepareContext) -> Result<PrepareReport, ModuleError> {
        let request: OutputReq = serde_json::from_value(fragment.content.clone()).map_err(|error| ModuleError::rejected(format!("HD-9: fragment content is not an OutputReq: {error}")))?;
        let capture_samples = if request.params.is_empty() {
            None
        } else if request.params.len() == 1 {
            match request.params.get(&Key::parse(CAPTURE_SAMPLES).expect("a valid Sink key")) {
                Some(Value::Scalar(Scalar::Int(n))) if *n >= 1 => Some(*n as u64),
                Some(_) => {
                    return Err(ModuleError::rejected("HD-9: sink.capture_samples must be a positive Int"));
                }
                None => {
                    return Err(ModuleError::rejected("HD-9: params may contain only sink.capture_samples"));
                }
            }
        } else {
            return Err(ModuleError::rejected("HD-9: params may contain only sink.capture_samples"));
        };

        if ctx.links.len() != 1 {
            return Err(ModuleError::rejected("HD-9: the Sink needs exactly one input link"));
        }
        let attached = &ctx.links[0];
        if attached.component != fragment.id || attached.port.as_str() != "in" {
            return Err(ModuleError::rejected("HD-9: the input link must attach to this fragment's `in` port"));
        }
        let Endpoint::StreamIn(link) = &attached.endpoint else {
            return Err(ModuleError::rejected("HD-9: the input link must be a StreamIn endpoint"));
        };
        fs::create_dir_all(&self.dir).map_err(|error| ModuleError::rejected(format!("HD-9: cannot create capture directory: {error}")))?;

        self.output = Some(request.id.clone());
        self.source = Some(ctx.source);
        self.run = Some(ctx.run);
        self.clocks = Some(ctx.clocks);
        self.utc = ctx.relations.iter().find(|relation| relation.target() == ClockDomainId::UTC).cloned();
        self.time = Some(ctx.time);
        self.events = Some(ctx.events);
        self.actions = Some(ctx.actions);
        self.link = Some(link.clone());
        self.capacity = request.feed.capacity;
        self.step_blocks = ctx.class.device_paced().then(|| step_blocks_for(request.feed.capacity));
        self.queue.clear();
        self.seam = None;
        self.done.clear();
        if let Some(n) = capture_samples {
            self.queue.push_back(Capture::new(Some(request.id), n, None, None, false, true));
        }

        Ok(PrepareReport::new(BTreeMap::new(), Vec::new()))
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }

    fn start(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }

    fn step(&mut self, _until: TimePoint) -> Result<StepOutcome, ModuleError> {
        let mut progressed = false;
        if let Some(actions) = self.actions.clone() {
            while let Some(dispatched) = actions.recv() {
                progressed = true;
                self.handle_action(dispatched)?;
            }
        }
        if let Some(link) = self.link.clone() {
            let mut taken = 0;
            while self.step_blocks.is_none_or(|bound| taken < bound) {
                let Some((block, carry)) = link.receive() else { break };
                taken += 1;
                progressed = true;
                self.process_block(&block, carry)?;
            }
        }
        Ok(StepOutcome { progressed })
    }

    fn stop(&mut self, _mode: StopMode) -> StopOutcome {
        let mut failure = None;
        if self.queue.front().is_some_and(|capture| capture.started) {
            let carry = self.link.as_ref().map_or_else(DropCarry::default, |link| link.take_drop_carry());
            failure = self.finish_front(true, carry, false).err();
        }
        // HD-13: a request the Run ends before is answered, as one a Stop discards is.
        for request in std::mem::take(&mut self.queue).into_iter().filter_map(|capture| capture.request) {
            self.event_for_rejection(request, "command", "HD-13: the Run ended before the capture began".to_owned());
        }
        self.seam = None;
        StopOutcome { artifacts: std::mem::take(&mut self.done), failure }
    }

    fn cleanup(&mut self) {
        self.queue.clear();
        self.seam = None;
        self.done.clear();
        self.link = None;
        self.actions = None;
        self.events = None;
        self.time = None;
        self.clocks = None;
        self.utc = None;
        self.run = None;
        self.output = None;
        self.source = None;
    }
}

fn action_kind(action: &Action) -> &'static str {
    match action {
        Action::TxBurst { .. } => "tx_burst",
        Action::SetTimer { .. } => "set_timer",
        Action::UpdateParameter { .. } => "update_parameter",
        Action::Command { .. } => "command",
        Action::Emit { .. } => "emit",
        Action::Stop { .. } => "stop",
        Action::Abort { .. } => "abort",
    }
}

/// `at` in the block's SampleClock, rounded up (HD-10).
fn lower_tick(header: &BlockHeader, at: Option<AbsoluteDeadline>, clocks: &ClockRegistry) -> Result<Option<i64>, TimeError> {
    let Some(at) = at else {
        return Ok(None);
    };
    let clock = header.first_sample_time.domain();
    Ok(Some(match clocks.convert(at.time_point, clock)? {
        Converted::Exact { point } => point.ticks_in(clock)?,
        Converted::Inexact { floor, .. } => floor.ticks_in(clock)?.checked_add(1).ok_or(TimeError::Overflow)?,
    }))
}

fn sample_at_or_after(from: usize, header: &BlockHeader, lower: Option<i64>) -> Option<usize> {
    // HD-10: requests are served in queue order from the current sample, so the end
    // of the capture before this one is already a lower bound; only `at` adds one.
    let Some(lower) = lower else {
        return Some(from);
    };
    let t = header.first_sample_time;
    let first = t.ticks_in(t.domain()).ok()?; // own domain: HD-10 reads in the block's SampleClock
    let relative = i128::from(lower) - i128::from(first);
    if relative >= i128::from(header.len) {
        return None;
    }
    if relative <= from as i128 {
        return Some(from);
    }
    Some(relative as usize)
}

/// The samples of a first header's leading gap at or after the capture's start instant (0 without one).
fn leading_gap_inside(header: &BlockHeader, lower: Option<i64>) -> u64 {
    let t = header.first_sample_time;
    let first = t.ticks_in(t.domain()).unwrap_or_default(); // own domain: HD-10 reads in the block's SampleClock
    lower.map_or(0, |lower| first.saturating_sub(lower).max(0) as u64)
}

/// Whether a timed `at` itself (not its rounded-up tick) is earlier than the block's first sample, so the
/// carry received with the block can lie inside the capture's window (HD-10).
fn at_precedes_block(header: &BlockHeader, at: Option<AbsoluteDeadline>, clocks: &ClockRegistry) -> bool {
    let Some(at) = at else {
        return false;
    };
    let clock = header.first_sample_time.domain();
    let Ok(first) = header.first_sample_time.ticks_in(clock) else {
        return false;
    };
    // Inexact: `at` lies in [floor, floor + 1), so it precedes `first` exactly when floor does.
    match clocks.convert(at.time_point, clock) {
        Ok(Converted::Exact { point }) => point.ticks_in(clock).is_ok_and(|ticks| ticks < first),
        Ok(Converted::Inexact { floor, .. }) => floor.ticks_in(clock).is_ok_and(|ticks| ticks < first),
        Err(_) => false,
    }
}

/// A capture's first header keeps of its leading gap only the samples at or after
/// the capture's start instant `lower`, none without one or when the block starts at
/// it; an unknown `lost` stays unknown (HD-10, SC-13).
fn clip_leading_gap(header: &mut BlockHeader, lower: Option<i64>) {
    if !header.flags.contains(BlockFlags::GAP_BEFORE) {
        return;
    }
    let inside = leading_gap_inside(header, lower);
    if inside > 0 {
        header.lost = header.lost.map(|lost| lost.min(inside));
        return;
    }
    let gap = BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED | BlockFlags::SEQ_DISCONTINUITY | BlockFlags::ALIGNMENT | BlockFlags::OMITTED;
    header.flags = BlockFlags::from_bits(header.flags.bits() & !gap.bits());
    header.lost = None;
}

fn sliced_header(header: &BlockHeader, from: usize, len: usize) -> Result<BlockHeader, ModuleError> {
    let offset = i64::try_from(from).map_err(|error| ModuleError::rejected(format!("HD-10: sample offset is invalid: {error}")))?;
    let first_sample_time =
        header.first_sample_time.checked_add(Duration::new(header.first_sample_time.domain(), offset)).map_err(|error| ModuleError::rejected(format!("HD-10: sample time is invalid: {error}")))?;
    let len = u32::try_from(len).map_err(|error| ModuleError::rejected(format!("HD-10: overlap length is invalid: {error}")))?;
    let mut overlap = header.clone();
    overlap.first_sample_time = first_sample_time;
    overlap.len = len;
    if from != 0 {
        overlap.flags = BlockFlags::NONE;
        overlap.lost = None;
    }
    Ok(overlap)
}

fn push_continuity(capture: &mut Capture, header: &BlockHeader, carry: DropCarry) -> Result<(), ModuleError> {
    if capture.builder.is_none() {
        let domain = header.first_sample_time.domain();
        let channels = header.channels;
        let builder = match capture.known_start.take() {
            Some(start) => ContinuityBuilder::starting_at(domain, channels, false, start),
            None => ContinuityBuilder::new(domain, channels, false),
        };
        capture.builder = Some((builder, domain, channels));
    }
    let pushed = capture.builder.as_mut().expect("a continuity builder was created").0.push(header, carry);
    match pushed {
        Ok(()) => Ok(()),
        Err(StreamError::DomainChanged { .. } | StreamError::ChannelsChanged { .. }) => {
            // SC-30c: the rejected push left its carry with the outgoing builder.
            let (previous, _, _) = capture.builder.take().expect("a continuity builder exists");
            capture.builders.push(previous.finish(DropCarry::default()));
            let domain = header.first_sample_time.domain();
            let channels = header.channels;
            let mut next = ContinuityBuilder::new(domain, channels, false);
            // The carry stays with the outgoing map and is also recorded at the incoming map's first block (HD-10).
            next.push(header, carry).map_err(|error| ModuleError::rejected(format!("HD-10: continuity: {error}")))?;
            capture.builder = Some((next, domain, channels));
            Ok(())
        }
        Err(error) => Err(ModuleError::rejected(format!("HD-10: continuity: {error}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ezsdr_kernel::stream::{ChannelMask, Direction};

    /// Accepts at most `chunk` bytes a call and fails once `budget` bytes are in.
    struct Short {
        chunk: usize,
        budget: usize,
        got: Vec<u8>,
    }

    impl Write for Short {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.got.len() >= self.budget {
                return Err(io::Error::other("disk full"));
            }
            let n = buf.len().min(self.chunk).min(self.budget - self.got.len());
            self.got.extend_from_slice(&buf[..n]);
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn hd_11_step_blocks_for_scales_with_the_capacity_and_the_drain_fits_the_round_cap() {
        for (capacity, expect) in [(0, 16), (1, 16), (64, 16), (8191, 16), (8192, 16), (8193, 17), (16384, 32), (20000, 40), (1_048_576, 2048), (u32::MAX, 8_388_608)] {
            assert_eq!(step_blocks_for(capacity), expect, "capacity {capacity}");
        }
        // Progressing rounds plus the quiet one stay within 513.
        let fits = |c: u32| (c.div_ceil(step_blocks_for(c) as u32) as usize) < ezsdr_kernel::module_api::STEP_ROUND_CAP.min(513);
        assert!((1..=20_000).all(fits));
        assert!((0..32).flat_map(|k| [(1u64 << k) as u32, ((1u64 << k) + 1).min(u32::MAX as u64) as u32]).all(fits));
        assert!(fits(u32::MAX));
    }

    #[test]
    fn hd_10_the_hash_and_size_describe_the_bytes_the_file_accepted() {
        let data: Vec<u8> = (0..=255).collect();
        let mut file = HashedFile { file: Short { chunk: 7, budget: 100, got: Vec::new() }, hasher: ContentHasher::new(), size: 0 };
        assert!(file.write_all(&data[..40]).is_ok());
        assert!(file.write_all(&data[40..]).is_err(), "the disk fills during the second write");
        let HashedFile { file, hasher, size } = file;
        assert_eq!(file.got, data[..100]);
        assert_eq!(size, 100);
        assert_eq!(hasher.finish(), ContentHash::of_bytes(&file.got));
    }

    #[test]
    fn hd_10_clipping_a_leading_gap_leaves_no_orphan_qualifier() {
        let domain = ClockDomainId::local(3);
        let header = || BlockHeader {
            first_sample_time: TimePoint::new(domain, 40),
            len: 10,
            channels: 1,
            direction: Direction::Rx,
            valid: ChannelMask::full(1),
            flags: BlockFlags::GAP_BEFORE | BlockFlags::OMITTED,
            lost: Some(40),
            contract: DataContractId::parse("ezsdr.stream.cf32").expect("cf32 contract"),
        };
        for lower in [None, Some(40)] {
            let mut h = header();
            clip_leading_gap(&mut h, lower);
            assert_eq!((h.flags, h.lost), (BlockFlags::NONE, None), "lower {lower:?}");
        }
        let mut h = header();
        clip_leading_gap(&mut h, Some(10));
        assert_eq!((h.flags, h.lost), (BlockFlags::GAP_BEFORE | BlockFlags::OMITTED, Some(30)));
    }
}
