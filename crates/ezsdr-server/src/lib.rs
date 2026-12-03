//! Ez-SDR v4 server `ezsdr-server` 0.5.0: the Runtime a client drives over
//! `ezsdr.protocol` 2 (design/16-easy-api.md).
//!
//! It compiles the Modules in (EA-7), runs one Session through the Kernel's
//! `RunHandle` and answers one request at a time. It is a frontend, not a Module: it
//! holds no Run semantics of its own beyond what every client must do alike (EA-1).
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod catalogue;
mod initial;
pub mod protocol;

mod transport;
pub use transport::{Exit, serve, serve_watched};
mod watch;
use watch::{Watch, Watched, unwatched};

/// Seams for the server's own tests of EA-15's watch, behind the `test-support` feature only
/// they enable (a dev-dependency of the crate on itself).
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    pub use crate::transport::write_reply;
    pub use crate::watch::{Watch, Watched, unwatched};

    /// A server's capture memory, a clone for a test to read (counters, probe) and to inject failures into.
    pub fn capture_store(server: &crate::Server) -> Option<ezsdr_sink_capture::CaptureStore> {
        server.live.as_ref().map(|live| live.store.clone())
    }

    /// A server whose Runs' disconnect signals `watch` holds while they run, as `serve_watched` builds it.
    pub fn watched_server(config: crate::Config, watch: std::sync::Arc<Watch>) -> crate::Server {
        crate::Server::watched(config, watch)
    }
}

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ezsdr_exec_native::Implementation;
use ezsdr_kernel::binding::BindingProfile;
use ezsdr_kernel::coordinator::{self, RunHandle, RunHandleError};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::module_api::Pacing;
use ezsdr_kernel::run::{Lease, LeaseMode, RunState};
use ezsdr_kernel::time::{ClockDomainKind, ClockRegistry, Duration, TimePoint};
use ezsdr_sink_capture::{CaptureStore, MemKey, NotHeld, Take, Taken};

pub use catalogue::{FindDevice, OpenDevice, assemble, default_profile};
use protocol::{ErrorKind, ProtocolError, Reply, Request, Response, SUPPORTED};

/// The capacity of a Session's capture memory when `connect` names none: 1 GiB (EA-10).
const DEFAULT_CAPTURE_MEMORY_BYTES: u64 = 1 << 30;

/// What a server is started with (EA-7, EA-8).
#[derive(Clone)]
pub struct Config {
    /// Where the Session directory is created (EA-8).
    pub runs_dir: PathBuf,
    /// The component implementations handed to the native Executor (EA-7).
    pub implementations: Vec<Implementation>,
    /// Opens a binding's USRP; `None` is UHD's, in a server built with `uhd` (EA-7).
    pub open_device: Option<OpenDevice>,
    /// Finds a binding's devices before the open when it lists more than one; `None` is UHD's `find` when `open_device` is `None`, and no find when a test gives an opener (EA-7).
    pub find_device: Option<FindDevice>,
    /// The BindingProfile document `connect` without a profile uses; `None` is the
    /// built-in simulated default (EA-9).
    pub default_profile: Option<PathBuf>,
}

impl Config {
    /// A Config with `runs_dir` and nothing else configured.
    pub fn new(runs_dir: PathBuf) -> Config {
        Config { runs_dir, implementations: Vec::new(), open_device: None, find_device: None, default_profile: None }
    }
}

/// A reply's body: bytes in memory, a file the transport streams through one buffer, or a capture taken from the store (EA-13).
pub enum Body {
    /// The bytes themselves.
    Bytes(Vec<u8>),
    /// `len` bytes of `file`, from its start.
    File {
        /// The open file.
        file: std::fs::File,
        /// The number of bytes to send.
        len: u64,
    },
    /// A capture in memory, taken from the store: the reply owns its chunks until it is dropped, written or not (EA-13a).
    Held(Taken),
}

impl Body {
    /// The number of bytes the frame's `body_bytes` names.
    pub fn size(&self) -> u64 {
        match self {
            Body::Bytes(bytes) => bytes.len() as u64,
            Body::File { len, .. } => *len,
            Body::Held(taken) => taken.len(),
        }
    }
}

/// One reply: the frame's content, its body, and whether the server then exits.
pub struct Handled {
    /// The reply.
    pub reply: Reply,
    /// The body that follows it.
    pub body: Body,
    /// Whether the server stops after sending it (EA-3, EA-5, EA-10, EA-15).
    pub exit: bool,
}

impl Handled {
    fn ok(response: Response) -> Handled {
        Handled { reply: Reply::Result(response), body: Body::Bytes(Vec::new()), exit: false }
    }

    fn error(error: ProtocolError) -> Handled {
        Handled { reply: Reply::Error(error), body: Body::Bytes(Vec::new()), exit: false }
    }

    fn exiting(mut self) -> Handled {
        self.exit = true;
        self
    }
}

fn fail(kind: ErrorKind, message: impl Into<String>) -> Handled {
    Handled::error(ProtocolError::new(kind, message))
}

/// The live Session: the Run, its clocks and its profile document.
struct Live {
    /// Its disconnect signal in the server's watch (EA-15). Declared before `run`: fields drop in
    /// declaration order, so on an unwind the signal leaves the watch before the Run can drop (N1).
    watched: Option<Watched>,
    run: RunHandle,
    /// The Session's capture memory, shared by its Sinks (EA-10, HD-17). Declared after `run`: the Run drops first.
    store: CaptureStore,
    clocks: Arc<ClockRegistry>,
    profile: serde_json::Value,
    /// Whether its Authority paces from a device (KG-12: no child Run).
    device_paced: bool,
}

/// A server's state between requests (EA-4).
pub struct Server {
    config: Config,
    greeted: bool,
    dir: Option<PathBuf>,
    live: Option<Live>,
    /// The URIs this server's Runs reported (EA-13).
    readable: BTreeSet<String>,
    /// How far `readable` has scanned the Session's events.
    scanned: usize,
    /// The watch on the input, under `serve_watched` (EA-15).
    watch: Option<Arc<Watch>>,
}

impl Server {
    /// A server that has not yet been greeted.
    pub fn new(config: Config) -> Server {
        Server { config, greeted: false, dir: None, live: None, readable: BTreeSet::new(), scanned: 0, watch: None }
    }

    /// A server whose Runs' disconnect signals `watch` holds while they run (EA-15).
    pub(crate) fn watched(config: Config, watch: Arc<Watch>) -> Server {
        let mut server = Server::new(config);
        server.watch = Some(watch);
        server
    }

    /// Whether the watched input has ended (EA-15, A2).
    fn input_ended(&self) -> bool {
        self.watch.as_ref().is_some_and(|watch| watch.fired())
    }

    /// Whether `hello` has been answered (EA-3).
    pub fn greeted(&self) -> bool {
        self.greeted
    }

    /// The Session directory, once created (EA-8).
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// Carries out one request (EA-4).
    pub fn handle(&mut self, request: Request, body: Vec<u8>) -> Handled {
        if !self.greeted {
            return match request {
                Request::Hello { protocol } if SUPPORTED.contains(&protocol) => {
                    self.greeted = true;
                    Handled::ok(Response::Hello { protocol, server: format!("ezsdr-server {}", env!("CARGO_PKG_VERSION")), kernel_api: ezsdr_kernel::module_api::KERNEL_API.to_string() })
                }
                Request::Hello { protocol } => {
                    Handled::error(ProtocolError { supported: Some(SUPPORTED.to_vec()), ..ProtocolError::new(ErrorKind::UnsupportedProtocol, format!("EA-3: protocol {protocol} is not supported")) })
                        .exiting()
                }
                _ => fail(ErrorKind::Protocol, "EA-3: the first request must be hello").exiting(),
            };
        }
        let needs_body = matches!(request, Request::Submit { .. } | Request::RunChild { .. });
        if !needs_body && !body.is_empty() {
            return fail(ErrorKind::Protocol, "EA-4: this request carries no body");
        }
        match request {
            Request::Hello { .. } => fail(ErrorKind::Protocol, "EA-4: hello was already said"),
            Request::Connect { profile, lease, initial, capture_memory_bytes } => self.connect(profile, lease, initial, capture_memory_bytes),
            request => {
                let Some(live) = self.live.as_mut() else {
                    return fail(ErrorKind::Protocol, "EA-4: no Session is connected");
                };
                let handled = match request {
                    Request::Submit { action } => {
                        let waveform = (!body.is_empty()).then_some(body.as_slice());
                        let from = live.run.event_count();
                        match live.run.submit(action, waveform) {
                            Ok(entry) => submitted(live, entry, from),
                            Err(error) => run_error(error),
                        }
                    }
                    Request::Advance { to, by } => advance(live, to, by),
                    Request::WaitFor { kinds, from, within, until } => wait_for(live, &kinds, from, within, until),
                    Request::Events { from } => {
                        let (events, next) = live.run.events_with_end(from);
                        Handled::ok(Response::Events { next, events })
                    }
                    Request::Status {} => Handled::ok(Response::Status {
                        run: live.run.id(),
                        state: live.run.state(),
                        now: live.run.now(),
                        root_rate: live.clocks.nominal_rate(live.run.now().domain()).expect("the primary root is registered"),
                        effective: live.run.effective(),
                        events: live.run.event_count(),
                        sample_clocks: live.clocks.sample_clock_records(),
                    }),
                    Request::Read { uri } => return self.read(&uri),
                    Request::RunChild { spec, profile, inputs, duration_ns } => {
                        return self.run_child(spec, profile, inputs, duration_ns, body);
                    }
                    Request::Finish {} => return self.finish(),
                    Request::Hello { .. } | Request::Connect { .. } => unreachable!("handled above"),
                };
                self.scan();
                handled
            }
        }
    }

    /// The end of the client's stream: an Attached Lease ends the Run (EA-15).
    pub fn disconnect(&mut self) {
        if let Some(live) = self.live.take() {
            let mut run = unwatched(live.watched, live.run);
            run.disconnect();
            let manifest = run.finish();
            let _ = self.write_manifest("manifest.json", &manifest);
        }
    }

    fn connect(&mut self, profile: Option<serde_json::Value>, lease: Option<Lease>, initial: Option<BTreeMap<String, protocol::ResourceInit>>, capture_memory_bytes: Option<u64>) -> Handled {
        if self.live.is_some() {
            return fail(ErrorKind::Protocol, "EA-4: a Session is already connected");
        }
        if lease.as_ref().is_some_and(|lease| matches!(lease.mode, LeaseMode::Detached { .. })) {
            return fail(ErrorKind::Refused, "EA-10: this server ends its Session when its input ends (EA-15), so nothing could adopt a Detached Lease");
        }
        let dir = match self.session_dir() {
            Ok(dir) => dir,
            Err(error) => return fail(ErrorKind::Io, format!("EA-8: {error}")),
        };
        let profile = match (profile, &self.config.default_profile) {
            (Some(profile), _) => profile,
            (None, Some(path)) => match std::fs::read(path).map_err(|e| e.to_string()).and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string())) {
                Ok(profile) => profile,
                Err(error) => return fail(ErrorKind::Refused, format!("EA-9: {}: {error}", path.display())),
            },
            (None, None) => default_profile(&dir.to_string_lossy()),
        };
        // EA-10: the Session's capture memory; it allocates nothing until a Sink accepts an in-memory request (HD-17c).
        let capture_memory_bytes = capture_memory_bytes.unwrap_or(DEFAULT_CAPTURE_MEMORY_BYTES);
        let store = CaptureStore::new(capture_memory_bytes);
        let assembly = match assemble(&profile, BTreeMap::new(), self.config.implementations.clone(), self.config.open_device.as_ref(), self.config.find_device.as_ref(), Some(&store)) {
            Ok(assembly) => assembly,
            Err(message) => return fail(ErrorKind::Refused, message),
        };
        // EA-10: the radios' channel counts are known only now, so a request for a channel or
        // stream the layout lacks is refused here, before the Kernel creates a Run.
        let channels = match BindingProfile::from_json(&profile).map_err(|e| e.to_string()).and_then(|parsed| catalogue::channel_tables(&parsed)) {
            Ok(channels) => channels,
            Err(message) => return fail(ErrorKind::Refused, message),
        };
        let (requests, streams) = match initial::expand(&initial.unwrap_or_default(), &assembly, &channels) {
            Ok(expanded) => expanded,
            Err(message) => return fail(ErrorKind::Refused, message),
        };
        let clocks = assembly.clocks.clone();
        let device_paced = assembly.authority.descriptor().pacing == Pacing::Device;
        let mut run = match coordinator::connect(&profile, &requests, assembly, lease.unwrap_or_default()) {
            Ok(run) => run,
            Err(error) => return fail(ErrorKind::Refused, error.to_string()),
        };
        // Before the advance to T0, so an input that ends during it ends the Run (EA-15).
        let watched = self.watch.as_ref().map(|watch| watch.add(run.disconnect_signal()));
        if let (RunState::Running {}, Some(t0)) = (run.state(), run.start_instant()) {
            // A Run that ends on its way to T0 falls through to the `ended` reply below with
            // its Manifest written (Review H, P0-4); any other refusal is impossible for T0,
            // which is on the primary root by construction.
            let _ = run.advance_to(t0);
        }
        let (RunState::Running {}, Some(start_instant)) = (run.state(), run.start_instant()) else {
            let manifest = unwatched(watched, run).finish();
            let termination = manifest.termination.reason.clone();
            let _ = self.write_manifest("manifest.json", &manifest);
            return Handled::error(ProtocolError { termination: Some(termination), ..ProtocolError::new(ErrorKind::Ended, "EA-10: the Session ended while it was being connected") }).exiting();
        };
        let response = Response::Connected {
            run: run.id(),
            now: run.now(),
            start_instant,
            dir: dir.to_string_lossy().into_owned(),
            profile: profile.clone(),
            effective: run.effective(),
            root_rate: clocks.nominal_rate(run.now().domain()).expect("the primary root is registered"),
            root_epoch: match clocks.get(run.now().domain()).map(|domain| domain.kind) {
                Ok(ClockDomainKind::Root { epoch, .. }) => epoch,
                _ => unreachable!("the primary root is a registered Root (KC-3)"),
            },
            streams,
            channels,
            capture_memory_bytes,
        };
        self.live = Some(Live { run, store, clocks, profile, device_paced, watched });
        Handled::ok(response)
    }

    fn read(&mut self, uri: &str) -> Handled {
        self.scan();
        if uri.starts_with("mem:") {
            return self.read_memory(uri);
        }
        let path = uri.strip_prefix("file://").filter(|_| self.readable.contains(uri));
        let Some(path) = path else {
            return fail(ErrorKind::NotFound, format!("EA-13: {uri} is no artifact of this server's Runs"));
        };
        match std::fs::File::open(path).and_then(|file| Ok((file.metadata()?.len(), file))) {
            Ok((len, file)) => Handled { reply: Reply::Result(Response::Read { size: len }), body: Body::File { file, len }, exit: false },
            Err(error) => fail(ErrorKind::Io, format!("EA-13: {path}: {error}")),
        }
    }

    /// A `mem:` artifact: only one the Run reported (EA-13a), taken from the store once; its chunks stay out of the pool until the reply is dropped.
    fn read_memory(&mut self, uri: &str) -> Handled {
        let key = MemKey::parse(uri).filter(|_| self.readable.contains(uri));
        let (Some(key), Some(live)) = (key, self.live.as_ref()) else {
            return fail(ErrorKind::NotFound, format!("EA-13: {uri} is no artifact of this server's Runs"));
        };
        match live.store.take(&key) {
            Take::Bytes(taken) => Handled { reply: Reply::Result(Response::Read { size: taken.len() }), body: Body::Held(taken), exit: false },
            lost => fail(ErrorKind::NotHeld, not_held_message(uri, &lost, live.store.cap_bytes())),
        }
    }

    fn run_child(&mut self, spec: serde_json::Value, profile: Option<serde_json::Value>, sizes: Vec<u64>, duration_ns: Option<u64>, body: Vec<u8>) -> Handled {
        let Some(live) = self.live.as_mut() else {
            return fail(ErrorKind::Protocol, "EA-4: no Session is connected");
        };
        let total = sizes.iter().try_fold(0u64, |sum, size| sum.checked_add(*size));
        if total != Some(body.len() as u64) {
            return fail(ErrorKind::Protocol, "EA-14: the inputs' sizes do not add up to the body");
        }
        let mut inputs = BTreeMap::new();
        let mut rest = body.as_slice();
        for size in sizes {
            let (bytes, tail) = rest.split_at(size as usize);
            inputs.insert(ContentHash::of_bytes(bytes), bytes.to_vec());
            rest = tail;
        }
        if duration_ns.is_none() && !schedules_a_stop(&spec) {
            return fail(ErrorKind::Refused, "EA-14: a child Run needs duration_ns or a scheduled Stop {}, or it would never end");
        }
        let profile = profile.unwrap_or_else(|| without_feeds(&live.profile));
        // A device-paced Session's child would open the device again (EA-14, KG-12).
        let assembled = if live.device_paced {
            Ok(catalogue::empty_assembly())
        } else {
            assemble(&profile, inputs, self.config.implementations.clone(), self.config.open_device.as_ref(), self.config.find_device.as_ref(), None)
        };
        let assembly = match assembled {
            Ok(assembly) => assembly,
            Err(message) => return fail(ErrorKind::Refused, message),
        };
        let clocks = assembly.clocks.clone();
        let watch = self.watch.clone();
        if let Some(ns) = duration_ns {
            // A duration that does not fit the child's clock would run nothing (Review H, P2-3).
            let root = assembly.authority.time().primary_root();
            // T0 + duration must be an instant: T0 is the start lead (seconds of a root that
            // counts from 0), so half the tick range leaves it room (Review I, P2-4).
            let fits = ticks(&clocks, TimePoint::new(root, 0), ns).is_some_and(|ticks| ticks <= i64::MAX / 2);
            if !fits {
                return fail(ErrorKind::Refused, "EA-14: duration_ns does not fit the child's clock");
            }
        }
        let mut drive = |child: &mut RunHandle| {
            let Some(t0) = child.start_instant() else {
                return;
            };
            let horizon = match duration_ns {
                Some(ns) => match ticks(&clocks, t0, ns) {
                    Some(ticks) => t0.checked_add(Duration::new(t0.domain(), ticks)).unwrap_or(TimePoint::new(t0.domain(), i64::MAX)),
                    None => return,
                },
                None => TimePoint::new(t0.domain(), i64::MAX),
            };
            // RS-25: an input that ends while the child runs ends the child too (EA-15).
            let watched = watch.as_ref().map(|watch| watch.add(child.disconnect_signal()));
            let _ = child.run_until_end(horizon);
            unwatched(watched, ());
        };
        let (entry, manifest) = match live.run.run_child(&spec, &profile, assembly, &mut drive) {
            Ok(result) => result,
            Err(error) => return run_error(error),
        };
        let path = match &manifest {
            Some(manifest) => {
                self.readable.extend(manifest.artifacts.values().flatten().map(|artifact| artifact.uri.clone()));
                // The child has run and the log holds it: a Manifest that cannot be written
                // is still returned, with no path (EA-14, as EA-15).
                self.write_manifest(&format!("child-{}.manifest.json", entry.seq), manifest).ok()
            }
            None => None,
        };
        self.scan();
        Handled::ok(Response::Ran { entry, manifest: manifest.map(Box::new), path })
    }

    fn finish(&mut self) -> Handled {
        let Some(live) = self.live.take() else {
            return fail(ErrorKind::Protocol, "EA-4: no Session is connected");
        };
        let manifest = unwatched(live.watched, live.run).finish();
        // A Manifest that cannot be written is still returned (Review I, P2-7).
        let path = self.write_manifest("manifest.json", &manifest).ok();
        Handled::ok(Response::Finished { manifest: Box::new(manifest), path }).exiting()
    }

    /// Adds the URIs of newly delivered `sink.CAPTURE_WRITTEN` events (EA-13).
    fn scan(&mut self) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let events = live.run.events(self.scanned);
        self.scanned += events.len();
        for event in events {
            if event.kind.as_str() == ezsdr_sink::CAPTURE_WRITTEN {
                if let Ok(payload) = serde_json::from_value::<ezsdr_sink::CaptureWrittenPayload>(event.payload) {
                    self.readable.insert(payload.artifact.uri);
                }
            }
        }
    }

    /// Creates the Session directory once: `session-<pid>-<n>` with the first free `n` (EA-8).
    fn session_dir(&mut self) -> io::Result<PathBuf> {
        if let Some(dir) = &self.dir {
            return Ok(dir.clone());
        }
        std::fs::create_dir_all(&self.config.runs_dir)?;
        let pid = std::process::id();
        for n in 0u32.. {
            let candidate = self.config.runs_dir.join(format!("session-{pid}-{n}"));
            match std::fs::create_dir(&candidate) {
                Ok(()) => {
                    let dir = candidate.canonicalize()?;
                    self.dir = Some(dir.clone());
                    return Ok(dir);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        unreachable!("the directory numbers are unbounded")
    }

    fn write_manifest(&self, name: &str, manifest: &Manifest) -> io::Result<String> {
        let dir = self.dir.as_ref().ok_or_else(|| io::Error::other("no Session directory"))?;
        let path = dir.join(name);
        let text = serde_json::to_string_pretty(manifest).map_err(io::Error::other)?;
        std::fs::write(&path, text)?;
        Ok(path.to_string_lossy().into_owned())
    }
}

impl Drop for Server {
    /// Every exit — a reply that cannot be written, a panic unwinding — still finishes a
    /// live Session and writes its Manifest (EA-15; Review H, P0-4).
    fn drop(&mut self) {
        self.disconnect();
    }
}

/// "1 chunk" or "n chunks" (EA-5a).
fn chunks_of_64_kib(bytes: u64) -> String {
    match bytes / 65_536 {
        1 => "1 chunk of 64 KiB".to_owned(),
        n => format!("{n} chunks of 64 KiB"),
    }
}

/// What a `read` of a `mem:` capture the store no longer has says (EA-5a): the cause, the rounded charge and the capacity in whole chunks.
fn not_held_message(uri: &str, lost: &Take, cap_bytes: u64) -> String {
    match lost {
        Take::Evicted => format!(
            "EA-13: {uri} is no longer held: it was evicted, oldest first, to make room for later captures within this Session's capture_memory of {cap_bytes} bytes ({}); read results sooner, request with keep=True (sink.capture), or connect(capture_memory=...)",
            chunks_of_64_kib(cap_bytes)
        ),
        Take::NotHeld(NotHeld::Needed { bytes, cap }) => format!(
            "EA-13: {uri} was not held: it needed {bytes} bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of {cap} bytes ({}) had free for it; request with keep=True (sink.capture), or connect(capture_memory=...)",
            chunks_of_64_kib(*cap)
        ),
        Take::NotHeld(NotHeld::Allocation { bytes }) => format!("EA-13: {uri} was not held: the server could not allocate {bytes} bytes; request with keep=True (sink.capture)"),
        Take::Gone | Take::Bytes(_) => format!("EA-13: {uri} was read once and is no longer held; keep=True writes a file that can be read again"),
    }
}

/// EA-11 (note 47 O2): the reply to an admitted or rejected submit. A Provider's booking decision on a
/// dispatched Action exists when the Kernel's submit returns (it waits for the Provider on a device-paced
/// Run and steps it on a stepped one), so the `radio.COMMAND_REJECTED` events from `from` on that name one of
/// the entry's dispatched ids are the Provider's refusals of it. A Run that is no longer Running after a
/// dispatch may have returned from that wait early, so absence of a refusal is no success: the reply is `Ended`.
fn submitted(live: &Live, entry: ezsdr_kernel::session::LogEntry, from: usize) -> Handled {
    let dispatched = match &entry.outcome {
        ezsdr_kernel::session::Outcome::Admitted { dispatched, .. } => dispatched.clone(),
        ezsdr_kernel::session::Outcome::Rejected { .. } => Vec::new(),
    };
    if let Some(ended) = ended_after_dispatch(!dispatched.is_empty(), live.run.state()) {
        return ended;
    }
    let (events, end) = live.run.events_with_end(from);
    Handled::ok(Response::Submitted { entry, refused: refused(events, &dispatched), now: live.run.now(), events: end })
}

/// EA-11: the error that stands in for a submit's reply when it dispatched an Action and the Run is no longer Running.
fn ended_after_dispatch(dispatched: bool, state: RunState) -> Option<Handled> {
    if !dispatched {
        return None;
    }
    match state {
        RunState::Running {} => None,
        RunState::CleanedUp { termination } => Some(run_error(RunHandleError::Ended { termination })),
        _ => Some(fail(ErrorKind::Ended, "the Run is ending")),
    }
}

/// The `radio.COMMAND_REJECTED` events among `events` whose payload names one of `dispatched` (RM-22).
fn refused(events: Vec<ezsdr_kernel::event::Event>, dispatched: &[ezsdr_kernel::event::ActionId]) -> Vec<ezsdr_kernel::event::Event> {
    events
        .into_iter()
        .filter(|event| {
            event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED
                && serde_json::from_value::<ezsdr_radio::payloads::CommandRejectedPayload>(event.payload.clone()).is_ok_and(|payload| payload.action.is_some_and(|action| dispatched.contains(&action)))
        })
        .collect()
}

fn run_error(error: RunHandleError) -> Handled {
    match error {
        RunHandleError::Ended { termination } => {
            Handled::error(ProtocolError { termination: Some(termination.clone()), ..ProtocolError::new(ErrorKind::Ended, format!("the Run has ended: {termination:?}")) })
        }
        RunHandleError::NotOnPrimaryRoot { t } => fail(ErrorKind::NotOnPrimaryRoot, format!("{t} is not on the Authority's primary root")),
        RunHandleError::NotSession => fail(ErrorKind::Protocol, "the request is available only on a Session"),
    }
}

/// Nanoseconds as ticks of `at`'s domain, rounded up (EA-12).
pub fn ticks(clocks: &ClockRegistry, at: TimePoint, ns: u64) -> Option<i64> {
    let rate = clocks.nominal_rate(at.domain()).ok()?;
    let numerator = u128::from(ns) * u128::from(rate.num());
    let denominator = u128::from(rate.den()) * 1_000_000_000;
    i64::try_from(numerator.div_ceil(denominator)).ok()
}

/// `now + by` for a `Duration` on the primary root, added without rounding (EA-12): one on
/// another domain is `not_on_primary_root`, a negative one `protocol`, and a sum that is no
/// instant `not_on_primary_root` (spec 20, VF-2; issue #40).
fn later(live: &Live, by: Duration) -> Result<TimePoint, ProtocolError> {
    let now = live.run.now();
    let Ok(by_ticks) = by.ticks_in(now.domain()) else {
        return Err(ProtocolError::new(ErrorKind::NotOnPrimaryRoot, format!("EA-12: the duration counts ticks of {}, not of the primary root {}", by.domain(), now.domain())));
    };
    if by_ticks < 0 {
        return Err(ProtocolError::new(ErrorKind::Protocol, "EA-12: a duration cannot be negative"));
    }
    match now.checked_add(by) {
        Ok(t) => Ok(t),
        Err(_) => Err(ProtocolError::new(ErrorKind::NotOnPrimaryRoot, "EA-12: the duration does not fit the Run's clock")),
    }
}

fn advance(live: &mut Live, to: Option<TimePoint>, by: Option<Duration>) -> Handled {
    let target = match (to, by) {
        (Some(to), None) => to,
        (None, Some(by)) => match later(live, by) {
            Ok(target) => target,
            Err(error) => return Handled::error(error),
        },
        _ => return fail(ErrorKind::Protocol, "EA-4: advance takes exactly one of to and by"),
    };
    match live.run.advance_to(target) {
        Ok(()) => Handled::ok(Response::Advanced { now: live.run.now(), events: live.run.event_count() }),
        Err(error) => run_error(error),
    }
}

fn wait_for(live: &mut Live, kinds: &[ezsdr_kernel::event::EventKind], from: usize, within: Option<Duration>, until: Option<TimePoint>) -> Handled {
    let horizon = match (within, until) {
        (Some(within), None) => match later(live, within) {
            Ok(horizon) => horizon,
            Err(error) => return Handled::error(error),
        },
        (None, Some(until)) => until,
        _ => return fail(ErrorKind::Protocol, "EA-4: wait_for takes exactly one of within and until"),
    };
    match live.run.wait_for(kinds, from, horizon) {
        Ok(index) => {
            let (event, events) = match index {
                Some(index) => {
                    let (suffix, end) = live.run.events_with_end(index);
                    (suffix.into_iter().next(), end)
                }
                None => (None, live.run.event_count()),
            };
            Handled::ok(Response::Waited { index, event, now: live.run.now(), horizon, events })
        }
        Err(error) => run_error(error),
    }
}

/// Whether a Spec document schedules `Stop {}`, which ends a Run (EA-14, KC-33).
fn schedules_a_stop(spec: &serde_json::Value) -> bool {
    spec["schedule"].as_array().is_some_and(|entries| entries.iter().any(|entry| entry["action"]["kind"] == "stop" && entry["action"].get("target").is_none_or(serde_json::Value::is_null)))
}

/// The Session's profile with every `feed` removed: a child's profile (EA-14).
pub fn without_feeds(profile: &serde_json::Value) -> serde_json::Value {
    let mut child = profile.clone();
    if let Some(bindings) = child["bindings"].as_object_mut() {
        for binding in bindings.values_mut() {
            if let Some(binding) = binding.as_object_mut() {
                binding.remove("feed");
            }
        }
    }
    child
}

#[cfg(test)]
mod tests {
    use ezsdr_kernel::event::{ActionId, Event, EventKind, EventSource, Severity};
    use ezsdr_kernel::id::{ClockDomainId, ResourceId};
    use ezsdr_kernel::time::TimePoint;

    fn event(kind: &str, payload: serde_json::Value) -> Event {
        Event {
            source: EventSource::Node { node: ResourceId::parse("radio").unwrap() },
            time: TimePoint::new(ClockDomainId::local(1), 0),
            severity: Severity::Error,
            kind: EventKind::parse(kind).unwrap(),
            payload,
        }
    }

    #[test]
    fn ea_11_a_submit_that_dispatched_to_a_run_that_is_no_longer_running_is_ended_not_submitted() {
        use super::{Reply, ended_after_dispatch};
        use ezsdr_kernel::run::{CleanupMode, RunState, StopCause, Termination};
        let termination = Termination::Stopped { cause: StopCause::Client {} };
        // The wait for the Provider may have returned early, so absence of a refusal is no success.
        let cleaned = ended_after_dispatch(true, RunState::CleanedUp { termination: termination.clone() }).expect("a Run that ended");
        let Reply::Error(error) = cleaned.reply else { panic!("an error reply") };
        assert_eq!((error.kind, error.termination), (super::ErrorKind::Ended, Some(termination.clone())));
        let stopping = ended_after_dispatch(true, RunState::Stopping { mode: CleanupMode::Orderly }).expect("a Run that is ending");
        let Reply::Error(error) = stopping.reply else { panic!("an error reply") };
        assert_eq!((error.kind, error.termination), (super::ErrorKind::Ended, None));
        // Running, or an Action that reached no Provider (a Session Stop or Abort ends the Run itself): the reply stands.
        assert!(ended_after_dispatch(true, RunState::Running {}).is_none());
        assert!(ended_after_dispatch(false, RunState::CleanedUp { termination }).is_none());
    }

    #[test]
    fn ea_13_not_held_messages() {
        use ezsdr_sink_capture::{NotHeld, Take};
        let message = |lost: Take, cap| super::not_held_message("mem:rec/capture_7", &lost, cap);
        let tail = "request with keep=True (sink.capture), or connect(capture_memory=...)";
        assert_eq!(
            message(Take::Evicted, 131_072),
            format!(
                "EA-13: mem:rec/capture_7 is no longer held: it was evicted, oldest first, to make room for later captures within this Session's capture_memory of 131072 bytes (2 chunks of 64 KiB); read results sooner, {tail}"
            )
        );
        assert_eq!(
            message(Take::NotHeld(NotHeld::Needed { bytes: 196_608, cap: 65_536 }), 65_536),
            format!(
                "EA-13: mem:rec/capture_7 was not held: it needed 196608 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 65536 bytes (1 chunk of 64 KiB) had free for it; {tail}"
            )
        );
        assert_eq!(
            message(Take::NotHeld(NotHeld::Needed { bytes: 65_536, cap: 0 }), 0),
            format!(
                "EA-13: mem:rec/capture_7 was not held: it needed 65536 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 0 bytes (0 chunks of 64 KiB) had free for it; {tail}"
            )
        );
        assert_eq!(
            message(Take::NotHeld(NotHeld::Allocation { bytes: 65_536 }), 1 << 30),
            "EA-13: mem:rec/capture_7 was not held: the server could not allocate 65536 bytes; request with keep=True (sink.capture)"
        );
        assert_eq!(message(Take::Gone, 1 << 30), "EA-13: mem:rec/capture_7 was read once and is no longer held; keep=True writes a file that can be read again");
    }

    #[test]
    fn ea_11_the_refused_list_holds_only_this_actions_refusals() {
        // A refusal of another Action, one with no id, and an event of another kind that names the same id are not this Action's.
        let rejected = |action: Option<u64>| {
            let mut payload = serde_json::json!({ "kind": "update_parameter", "reason": "r" });
            if let Some(id) = action {
                payload["action"] = id.into();
            }
            event(ezsdr_radio::kinds::COMMAND_REJECTED, payload)
        };
        let events = vec![rejected(Some(5)), rejected(Some(6)), rejected(None), event(ezsdr_radio::kinds::LATE_COMMAND, serde_json::json!({ "action": 5 })), rejected(Some(7))];
        let mine = super::refused(events, &[ActionId(5), ActionId(7)]);
        assert_eq!(mine.len(), 2);
        assert_eq!(mine[0].payload["action"], 5);
        assert_eq!(mine[1].payload["action"], 7);
    }
}
