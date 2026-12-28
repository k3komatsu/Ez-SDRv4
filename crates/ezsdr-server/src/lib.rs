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
mod keeper;
mod process;
pub use process::run_process;
pub mod protocol;

mod transport;
pub use transport::{Exit, serve, serve_watched};
mod watch;
use watch::{Watch, Watched, unwatched};

/// Seams for the tests of EA-15's watch and of the keeper (EA-8), behind the `test-support` feature only
/// they enable: the crate's own dev-dependency on itself and `ezsdr-acceptance`'s on the crate.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    pub use crate::keeper::Seam as KeeperSeam;
    pub use crate::transport::write_reply;
    pub use crate::watch::{Watch, Watched, unwatched};

    /// A server's capture memory, a clone for a test to read (counters, probe) and to inject failures into.
    pub fn capture_store(server: &crate::Server) -> Option<ezsdr_sink_capture::CaptureStore> {
        server.live.as_ref().map(|live| live.store.clone())
    }

    /// Gives the server's keeper the hooks `seam` holds, before its first Run (RS-44d, EA-8).
    pub fn keeper_seam(server: &mut crate::Server, seam: KeeperSeam) {
        server.seam = std::sync::Arc::new(seam);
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
use ezsdr_kernel::coordinator::{self, Assembly, RunHandle, RunHandleError};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::manifest::BuildInfo;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::module_api::Pacing;
use ezsdr_kernel::run::RunState;
use ezsdr_kernel::spec::{Constraint, ExperimentSpec, Ident};
use ezsdr_kernel::time::{ClockDomainKind, ClockRegistry, Duration, TimePoint};
use ezsdr_sim::stage::StageImpl;
use ezsdr_sink_capture::{CaptureStore, MemKey, NotHeld, Take, Taken};
use keeper::FileKeeper;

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
    /// The stage implementations `sim.radios` may name, beyond the built-in ones (CH-13, MR-44).
    pub stages: Vec<StageImpl>,
    /// Opens a binding's USRP; `None` is UHD's, in a server built with `uhd` (EA-7).
    pub open_device: Option<OpenDevice>,
    /// Finds a binding's devices before the open when it lists more than one; `None` is UHD's `find` when `open_device` is `None`, and no find when a test gives an opener (EA-7).
    pub find_device: Option<FindDevice>,
    /// The BindingProfile document `connect` without a profile uses; `None` is the
    /// built-in simulated default (EA-9).
    pub default_profile: Option<PathBuf>,
    /// The program and source every Run's Manifest records as `run.build` (RS-38); [`run_process`] fills it.
    pub build: Option<BuildInfo>,
}

impl Config {
    /// A Config with `runs_dir` and nothing else configured.
    pub fn new(runs_dir: PathBuf) -> Config {
        Config { runs_dir, implementations: Vec::new(), stages: Vec::new(), open_device: None, find_device: None, default_profile: None, build: None }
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
    /// The profile a child Run gets by default: the Session's, without the recorders `connect` added (EA-9, EA-14).
    child_profile: serde_json::Value,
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
    /// Whether the server has run its top-level Spec Run, which ends its work: no Session after it, no second Run (EA-14).
    ran: bool,
    /// The keeper of generated waveforms every Run of this server shares, made with the Session directory (EA-8).
    keeper: Option<Arc<FileKeeper>>,
    /// The hooks of the keeper's tests; nothing in a default build.
    seam: Arc<keeper::Seam>,
}

/// EA-10e: a Session's feed from a receive port of a receive Replay radio holds two readout chunks of blocks (KL-64), written into the profile document the Run records.
/// The document may write a binding or a feed as an array of its members, which parses; one that must be lengthened is refused then.
fn lengthen_feeds(profile: &mut serde_json::Value, parsed: &BindingProfile, descriptions: &BTreeMap<String, ezsdr_radio::channels::Description>) -> Result<(), String> {
    for (name, binding) in &parsed.bindings {
        // A capacity of 0 stays, for SB-17 to refuse.
        let Some(feed) = binding.feed.as_ref().filter(|feed| feed.capacity > 0) else { continue };
        let Some(description) = descriptions.get(feed.port.component.as_str()) else { continue };
        let Some(needed) = description.rx_feed_capacity() else { continue };
        if ezsdr_radio::channels::rx_view_of(feed.port.port.as_str(), description.rx.len()).is_none() {
            continue;
        }
        let capacity = feed.capacity.max(needed);
        if capacity != feed.capacity {
            let written = profile.get_mut("bindings").and_then(|bindings| bindings.get_mut(name.as_str())?.get_mut("feed")?.get_mut("capacity"));
            *written.ok_or_else(|| format!("EA-10e: {name}: a receive Replay radio's feed needs a capacity of {capacity}: write the binding and its `feed` as objects, or give that capacity"))? =
                serde_json::Value::from(capacity);
        }
    }
    Ok(())
}

impl Server {
    /// A server that has not yet been greeted.
    pub fn new(config: Config) -> Server {
        Server { config, greeted: false, dir: None, live: None, readable: BTreeSet::new(), scanned: 0, watch: None, ran: false, keeper: None, seam: Arc::default() }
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
        let needs_body = matches!(request, Request::Submit { .. } | Request::RunChild { .. } | Request::Run { .. } | Request::Connect { .. });
        if !needs_body && !body.is_empty() {
            return fail(ErrorKind::Protocol, "EA-4: this request carries no body");
        }
        match request {
            Request::Hello { .. } => fail(ErrorKind::Protocol, "EA-4: hello was already said"),
            Request::Connect { profile, initial, capture_memory_bytes, session_spec, inputs } => match self.order_error() {
                Some(refused) => refused,
                None => ends_on_error(self.connect(profile, initial, capture_memory_bytes, session_spec, (inputs, body))),
            },
            Request::Run { spec, profile, inputs, duration_ns } => match self.order_error() {
                Some(refused) => refused,
                None => ends_on_error(self.run(spec, profile, inputs, duration_ns, body)),
            },
            Request::Read { uri } => self.read(&uri),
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
                    Request::RunChild { spec, profile, inputs, duration_ns } => {
                        return self.run_child(spec, profile, inputs, duration_ns, body);
                    }
                    Request::Finish {} => return self.finish(),
                    Request::Hello { .. } | Request::Connect { .. } | Request::Run { .. } | Request::Read { .. } => unreachable!("handled above"),
                };
                self.scan();
                handled
            }
        }
    }

    /// The end of the client's stream: the Run ends (EA-15).
    pub fn disconnect(&mut self) {
        if let Some(live) = self.live.take() {
            let mut run = unwatched(live.watched, live.run);
            run.disconnect();
            let manifest = run.finish();
            let _ = self.write_manifest("manifest.json", &manifest);
        }
        self.close_keeper();
    }

    /// EA-4: a server serves one Session or one Spec Run, once; the refusal is the one error of a `connect` or `run` that does not end the server.
    fn order_error(&self) -> Option<Handled> {
        if self.live.is_some() {
            return Some(fail(ErrorKind::Protocol, "EA-4: a Session is already connected"));
        }
        self.ran.then(|| fail(ErrorKind::Protocol, "EA-4: this server has run its Spec Run, which ended its work"))
    }

    /// EA-9: the profile a request names, else the configured default's document; `None` is the built-in default, which needs the Session directory.
    fn named_profile(&self, profile: Option<serde_json::Value>) -> Result<Option<serde_json::Value>, Box<Handled>> {
        match (profile, &self.config.default_profile) {
            (Some(profile), _) => Ok(Some(profile)),
            (None, Some(path)) => match std::fs::read(path).map_err(|e| e.to_string()).and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string())) {
                Ok(profile) => Ok(Some(profile)),
                Err(error) => Err(Box::new(fail(ErrorKind::Refused, format!("EA-9: {}: {error}", path.display())))),
            },
            (None, None) => Ok(None),
        }
    }

    /// Builds a Run's Assembly with the server's catalogue and `Config.stages` (EA-7).
    fn assemble(&self, profile: &serde_json::Value, inputs: BTreeMap<ContentHash, Vec<u8>>, store: Option<&CaptureStore>) -> Result<Assembly, String> {
        let mut assembly =
            catalogue::assemble(profile, inputs, self.config.implementations.clone(), self.config.open_device.as_ref(), self.config.find_device.as_ref(), store, self.config.stages.clone())?;
        assembly.build = self.config.build.clone();
        Ok(assembly)
    }

    fn connect(
        &mut self,
        profile: Option<serde_json::Value>,
        initial: Option<BTreeMap<String, protocol::ResourceInit>>,
        capture_memory_bytes: Option<u64>,
        session_spec: Option<serde_json::Value>,
        (sizes, body): (Vec<u64>, Vec<u8>),
    ) -> Handled {
        // Read first: whatever comes after (the documents, the directory, the open) is the time in which the input can end (`abandoned`).
        let ended_before = self.input_ended();
        // EA-10: what the request's own documents answer comes before the directory is made and any device opens: the `session_spec` parses and the inputs' sizes add up to the body.
        if let Some(document) = &session_spec {
            if let Err(error) = ezsdr_kernel::session::SessionSpec::from_json(document) {
                return fail(ErrorKind::Refused, error.to_string());
            }
        }
        let inputs = match split_inputs(sizes, &body) {
            Ok(inputs) => inputs,
            Err(refused) => return *refused,
        };
        let named = match self.named_profile(profile) {
            Ok(named) => named,
            Err(refused) => return *refused,
        };
        // The request is judged on the profile before the Session directory is made: of the default profile, only its captures' directory depends on it.
        let mut profile = named.clone().unwrap_or_else(|| default_profile(""));
        // EA-10: a request for a channel or stream the layouts lack is refused before any device opens, from the bindings alone.
        let parsed = match BindingProfile::from_json(&profile) {
            Ok(parsed) => parsed,
            Err(error) => return fail(ErrorKind::Refused, error.to_string()),
        };
        let channels = match catalogue::channel_tables(&parsed) {
            Ok(channels) => channels,
            Err(message) => return fail(ErrorKind::Refused, message),
        };
        let descriptions = match catalogue::descriptions(&parsed) {
            Ok(descriptions) => descriptions,
            Err(message) => return fail(ErrorKind::Refused, message),
        };
        let counts: BTreeMap<String, (u32, u32)> = descriptions.iter().map(|(name, description)| (name.clone(), (description.rx.len() as u32, description.tx.len() as u32))).collect();
        let envelopes: BTreeMap<String, serde_json::Value> =
            descriptions.iter().map(|(name, description)| (name.clone(), serde_json::to_value(description.envelope()).expect("a RadioEnvelope serializes"))).collect();
        if let Err(message) = lengthen_feeds(&mut profile, &parsed, &descriptions) {
            return fail(ErrorKind::Refused, message);
        }
        let (requests, streams) = match initial::expand(&initial.unwrap_or_default(), &counts, &channels) {
            Ok(expanded) => expanded,
            Err(message) => return fail(ErrorKind::Refused, message),
        };
        let asked = |name: &Ident| requests.get(name).map(|values| values.iter().map(|(key, value)| (key.clone(), Constraint::Eq { value: value.clone() })).collect()).unwrap_or_default();
        if let Err(message) = catalogue::check_envelopes(&parsed, asked) {
            return fail(ErrorKind::Refused, message);
        }
        let dir = match self.session_dir() {
            Ok(dir) => dir,
            Err(error) => return fail(session_dir_error_kind(&error), format!("EA-8: {error}")),
        };
        let mut child_profile = None;
        if named.is_none() {
            profile = default_profile(&dir.to_string_lossy());
            // A child's Spec declares its own outputs, and a recorder it does not name would be refused (KC-4).
            child_profile = Some(profile.clone());
            catalogue::add_recorders(&mut profile, &initial::rx_streams(&requests));
            if let Err(message) = lengthen_feeds(&mut profile, &parsed, &descriptions) {
                return fail(ErrorKind::Refused, message);
            }
        }
        // EA-10: the Session's capture memory; it allocates nothing until a Sink accepts an in-memory request (HD-17c).
        let capture_memory_bytes = capture_memory_bytes.unwrap_or(DEFAULT_CAPTURE_MEMORY_BYTES);
        let store = CaptureStore::new(capture_memory_bytes);
        let mut assembly = match self.assemble(&profile, inputs, Some(&store)) {
            Ok(assembly) => assembly,
            Err(message) => return fail(ErrorKind::Refused, message),
        };
        assembly.keeper = Some(shared_keeper(&mut self.keeper, &self.seam, &dir));
        let event_kinds = assembly.kinds.kinds();
        if self.input_ended() && !ended_before {
            return abandoned();
        }
        let clocks = assembly.clocks.clone();
        let device_paced = assembly.authority.descriptor().pacing == Pacing::Device;
        let mut run = match coordinator::connect_session_spec(&profile, &requests, session_spec.as_ref(), assembly) {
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
            envelopes,
            capture_memory_bytes,
            event_kinds,
        };
        self.live = Some(Live { run, store, clocks, child_profile: child_profile.unwrap_or(profile), device_paced, watched });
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
        let Some(session_profile) = self.live.as_ref().map(|live| live.child_profile.clone()) else {
            return fail(ErrorKind::Protocol, "EA-4: no Session is connected");
        };
        let inputs = match split_inputs(sizes, &body) {
            Ok(inputs) => inputs,
            Err(refused) => return *refused,
        };
        if let Err(refused) = require_an_end(&spec, duration_ns, "a child Run") {
            return *refused;
        }
        let profile = profile.unwrap_or_else(|| {
            // RS-25a: the Kernel's rule for a child's default profile: the Session's, minus the feeds, the Islands, their executors and the component links they place.
            let parsed = BindingProfile::from_json(&session_profile).expect("the Session's profile parsed at connect");
            serde_json::to_value(parsed.for_child_run()).expect("a profile serializes")
        });
        let device_paced = self.live.as_ref().is_some_and(|live| live.device_paced);
        // UR-41: a child that names a real radio opens no device when its envelope is missing or its Spec does not parse.
        if let (false, Ok(parsed)) = (device_paced, BindingProfile::from_json(&profile)) {
            if catalogue::names_a_radio(&parsed) {
                match ExperimentSpec::from_json(&spec) {
                    Ok(child) => {
                        if let Err(message) = catalogue::check_envelopes(&parsed, |name| child.resources.get(name).map(|r| r.requires.clone()).unwrap_or_default()) {
                            return fail(ErrorKind::Refused, message);
                        }
                    }
                    Err(unparsed) => return fail(ErrorKind::Refused, unparsed.to_string()),
                }
            }
        }
        // A device-paced Session's child would open the device again (EA-14, KG-12).
        let assembled = if device_paced { Ok(catalogue::empty_assembly()) } else { self.assemble(&profile, inputs, None) };
        let mut assembly = match assembled {
            Ok(assembly) => assembly,
            Err(message) => return fail(ErrorKind::Refused, message),
        };
        // A device-paced Session's child is refused before it plans (KC-37a), so it needs no keeper.
        if let (false, Some(dir)) = (device_paced, &self.dir) {
            assembly.keeper = Some(shared_keeper(&mut self.keeper, &self.seam, dir));
        }
        if let Err(refused) = require_a_fit(&assembly, duration_ns, "the child's clock") {
            return *refused;
        }
        let clocks = assembly.clocks.clone();
        let watch = self.watch.clone();
        // The child's reply is `ran` whatever the drive returns: its Manifest is in the log (EA-14).
        let mut driven = |child: &mut RunHandle| {
            let _ = drive(watch.as_ref(), &clocks, duration_ns, child);
        };
        let Some(live) = self.live.as_mut() else { unreachable!("the Session was connected above") };
        let (entry, manifest) = match live.run.run_child(&spec, &profile, assembly, &mut driven) {
            Ok(result) => result,
            Err(error) => return run_error(error),
        };
        let path = match &manifest {
            Some(manifest) => {
                self.report(manifest);
                // The child has run and the log holds it: a Manifest that cannot be written
                // is still returned, with no path (EA-14, as EA-15).
                self.write_manifest(&format!("child-{}.manifest.json", entry.seq), manifest).ok()
            }
            None => None,
        };
        self.scan();
        Handled::ok(Response::Ran { entry, manifest: manifest.map(Box::new), path })
    }

    /// EA-14: the one top-level Spec Run of this server. Before the Session directory is made and any device opens, the server refuses what the request and the bindings' documents alone answer: the Spec and the profile parse, the Spec has an end, a profile the client names has no `feed` (SB-22g, the Kernel's own refusal at `validation.rs`, repeated here so that it comes before the open and in its words), and the radios' selector keys, device lists and layouts are valid; the Run is driven to its end, its device is released, and only then is the reply sent. The server keeps no handle: after the reply it serves only `read`.
    fn run(&mut self, spec: serde_json::Value, profile: Option<serde_json::Value>, sizes: Vec<u64>, duration_ns: Option<u64>, body: Vec<u8>) -> Handled {
        // Read first, before the inputs are copied and hashed, the profile read and the directory made: all of that is time in which the input can end (`abandoned`).
        let ended_before = self.input_ended();
        let inputs = match split_inputs(sizes, &body) {
            Ok(inputs) => inputs,
            Err(refused) => return *refused,
        };
        let resources = match ExperimentSpec::from_json(&spec) {
            Ok(parsed) => parsed.resources,
            Err(error) => return fail(ErrorKind::Refused, error.to_string()),
        };
        if let Err(refused) = require_an_end(&spec, duration_ns, "a Spec Run") {
            return *refused;
        }
        let explicit = profile.is_some();
        let named = match self.named_profile(profile) {
            Ok(named) => named,
            Err(refused) => return *refused,
        };
        // The bindings' documents alone answer: the profile parses, a profile the client names has no `feed`, and its radios' selector keys, device lists and layouts are valid (`descriptions`, as EA-10 uses it).
        if let Some(named) = &named {
            let checked = BindingProfile::from_json(named).map_err(|e| e.to_string()).and_then(|parsed| {
                // SB-22g: a profile the client names is used as written, so a `feed` in it is refused here, before any device opens; the default's feeds are removed (EA-9).
                match parsed.bindings.iter().find(|(_, binding)| explicit && binding.feed.is_some()) {
                    Some((name, _)) => Err(format!("SB-22g: binding {name} carries `feed`, which only a Session profile may; a Spec Run declares it in `outputs[]`")),
                    None => catalogue::descriptions(&parsed).and_then(|_| catalogue::check_envelopes(&parsed, |name| resources.get(name).map(|r| r.requires.clone()).unwrap_or_default())),
                }
            });
            if let Err(message) = checked {
                return fail(ErrorKind::Refused, message);
            }
        }
        let dir = match self.session_dir() {
            Ok(dir) => dir,
            Err(error) => return fail(session_dir_error_kind(&error), format!("EA-8: {error}")),
        };
        // A Spec Run's profile has no feed (SB-22g): a profile the client names is its own, the default is the Session's default without its feeds (EA-9).
        let profile = match named {
            Some(named) if explicit => named,
            named => without_feeds(&named.unwrap_or_else(|| default_profile(&dir.to_string_lossy()))),
        };
        let mut assembly = match self.assemble(&profile, inputs, None) {
            Ok(assembly) => assembly,
            Err(message) => return fail(ErrorKind::Refused, message),
        };
        assembly.keeper = Some(shared_keeper(&mut self.keeper, &self.seam, &dir));
        if let Err(refused) = require_a_fit(&assembly, duration_ns, "the Run's clock") {
            return *refused;
        }
        if self.input_ended() && !ended_before {
            return abandoned();
        }
        let clocks = assembly.clocks.clone();
        let mut run = match coordinator::start_spec_run(&spec, &profile, assembly) {
            Ok(run) => run,
            Err(error) => return fail(ErrorKind::Refused, error.to_string()),
        };
        let failure = drive_failure(drive(self.watch.as_ref(), &clocks, duration_ns, &mut run));
        let manifest = run.finish();
        // No Run can follow (EA-14), so the keeper's thread ends once it has written what it holds.
        self.ran = true;
        self.close_keeper();
        self.report(&manifest);
        // The Run has ended: a Manifest that cannot be written is still returned, with no path (EA-14, as EA-15).
        let path = self.write_manifest("manifest.json", &manifest).ok();
        failure.unwrap_or_else(|| Handled::ok(Response::SpecRan { manifest: Box::new(manifest), path }))
    }

    fn finish(&mut self) -> Handled {
        let Some(live) = self.live.take() else {
            return fail(ErrorKind::Protocol, "EA-4: no Session is connected");
        };
        let manifest = unwatched(live.watched, live.run).finish();
        // A Manifest that cannot be written is still returned (Review I, P2-7).
        let path = self.write_manifest("manifest.json", &manifest).ok();
        self.close_keeper();
        Handled::ok(Response::Finished { manifest: Box::new(manifest), path }).exiting()
    }

    /// The end of the server's last Run (a Spec Run, `finish`, `disconnect`): the keeper takes no more offers and its thread ends when its writes do. Nothing waits for it, so a write stuck on a disk cannot hold the exit (EA-8).
    fn close_keeper(&self) {
        if let Some(keeper) = &self.keeper {
            keeper.close();
        }
    }

    /// Makes the files a finished Run's Manifest names readable: its artifacts and its kept generated waveforms (EA-13).
    fn report(&mut self, manifest: &Manifest) {
        let kept = &manifest.generated_waveforms.kept;
        self.readable.extend(manifest.artifacts.values().flatten().chain(kept).map(|artifact| artifact.uri.clone()));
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
        // A kept waveform's `file://` URI is the path as text, and `read` opens that text (EA-13): a directory that is not valid UTF-8 would give URIs that name another file.
        if self.config.runs_dir.to_str().is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("the runs directory {} is not valid UTF-8", self.config.runs_dir.display())));
        }
        std::fs::create_dir_all(&self.config.runs_dir)?;
        let pid = std::process::id();
        for n in 0u32.. {
            let candidate = self.config.runs_dir.join(format!("session-{pid}-{n}"));
            match std::fs::create_dir(&candidate) {
                Ok(()) => {
                    let dir = candidate.canonicalize()?;
                    if dir.to_str().is_none() {
                        let _ = std::fs::remove_dir(&candidate);
                        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("the Session directory {} is not valid UTF-8", dir.display())));
                    }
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

/// A Session directory that cannot be used as configured (not valid UTF-8) is the experimenter's input; anything else is an I/O failure.
fn session_dir_error_kind(error: &io::Error) -> ErrorKind {
    if error.kind() == io::ErrorKind::InvalidInput { ErrorKind::Refused } else { ErrorKind::Io }
}

/// The server's one keeper, made with the first Run that needs it (EA-8).
fn shared_keeper(slot: &mut Option<Arc<FileKeeper>>, seam: &Arc<keeper::Seam>, dir: &Path) -> Arc<FileKeeper> {
    slot.get_or_insert_with(|| Arc::new(FileKeeper::new(dir.to_path_buf(), seam.clone()))).clone()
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
            "EA-13: {uri} is no longer held: it was evicted, oldest first, to make room for later captures within this Session's capture_memory of {cap_bytes} bytes ({}); read results sooner, request with keep=True (sink.capture without sink.in_memory), or connect(capture_memory=...)",
            chunks_of_64_kib(cap_bytes)
        ),
        Take::NotHeld(NotHeld::Needed { bytes, cap }) => format!(
            "EA-13: {uri} was not held: it needed {bytes} bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of {cap} bytes ({}) had free for it; request with keep=True (sink.capture without sink.in_memory), or connect(capture_memory=...)",
            chunks_of_64_kib(*cap)
        ),
        Take::NotHeld(NotHeld::Allocation { bytes }) => format!("EA-13: {uri} was not held: the server could not allocate {bytes} bytes; request with keep=True (sink.capture without sink.in_memory)"),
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
            Handled::error(ProtocolError { termination: Some(termination.clone()), ..ProtocolError::new(ErrorKind::Ended, format!("the Run has ended: {termination}")) })
        }
        RunHandleError::NotOnPrimaryRoot { t } => fail(ErrorKind::NotOnPrimaryRoot, format!("{t} is not on the Authority's primary root")),
        RunHandleError::NotSession => fail(ErrorKind::Protocol, "the request is available only on a Session"),
        // A refusal this build does not name is told in its own words.
        error => fail(ErrorKind::Protocol, error.to_string()),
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

/// EA-15: the input ended while the request's device was opening (an open cannot be cancelled), so nothing is started: the caller drops its Assembly, which releases the device, and the server exits as at the end of input. An input already ended when the request was taken is the drive's sticky case, not this one.
fn abandoned() -> Handled {
    fail(ErrorKind::Refused, "EA-15: the client's input ended before the Run started; nothing was started").exiting()
}

/// EA-10, EA-14: a `connect` or `run` that fails ends the server, since nothing else could follow it; the order error is the one it does not end (`order_error`).
fn ends_on_error(handled: Handled) -> Handled {
    if matches!(handled.reply, Reply::Error(_)) { handled.exiting() } else { handled }
}

/// The inputs of a body, by hash, each `sizes` long in order (EA-14).
fn split_inputs(sizes: Vec<u64>, body: &[u8]) -> Result<BTreeMap<ContentHash, Vec<u8>>, Box<Handled>> {
    let total = sizes.iter().try_fold(0u64, |sum, size| sum.checked_add(*size));
    if total != Some(body.len() as u64) {
        return Err(Box::new(fail(ErrorKind::Protocol, "EA-14: the inputs' sizes do not add up to the body")));
    }
    let mut inputs = BTreeMap::new();
    let mut rest = body;
    for size in sizes {
        let (bytes, tail) = rest.split_at(size as usize);
        inputs.insert(ContentHash::of_bytes(bytes), bytes.to_vec());
        rest = tail;
    }
    Ok(inputs)
}

/// EA-14: a Run with no `duration_ns` and no scheduled `Stop {}` would never end.
fn require_an_end(spec: &serde_json::Value, duration_ns: Option<u64>, what: &str) -> Result<(), Box<Handled>> {
    if duration_ns.is_none() && !schedules_a_stop(spec) {
        return Err(Box::new(fail(ErrorKind::Refused, format!("EA-14: {what} needs duration_ns or a scheduled Stop {{}}, or it would never end"))));
    }
    Ok(())
}

/// EA-14: a duration that does not fit the Run's clock would run nothing (Review H, P2-3); it needs the Authority's root, so it is checked once the Assembly exists.
fn require_a_fit(assembly: &Assembly, duration_ns: Option<u64>, whose: &str) -> Result<(), Box<Handled>> {
    let Some(ns) = duration_ns else {
        return Ok(());
    };
    let root = assembly.authority.time().primary_root();
    // T0 + duration must be an instant: T0 is the start lead (seconds of a root that
    // counts from 0), so half the tick range leaves it room (Review I, P2-4).
    let fits = ticks(&assembly.clocks, TimePoint::new(root, 0), ns).is_some_and(|ticks| ticks <= i64::MAX / 2);
    if fits { Ok(()) } else { Err(Box::new(fail(ErrorKind::Refused, format!("EA-14: duration_ns does not fit {whose}")))) }
}

/// Drives a Spec Run to its end or `duration_ns` after its T0, and ends it too when the client's input ends (EA-14, EA-15, RS-25). A Run that ended before its T0 is left as it is.
fn drive(watch: Option<&Arc<Watch>>, clocks: &ClockRegistry, duration_ns: Option<u64>, run: &mut RunHandle) -> Result<(), RunHandleError> {
    let Some(t0) = run.start_instant() else {
        return Ok(());
    };
    let horizon = match duration_ns {
        Some(ns) => match ticks(clocks, t0, ns) {
            Some(ticks) => t0.checked_add(Duration::new(t0.domain(), ticks)).unwrap_or(TimePoint::new(t0.domain(), i64::MAX)),
            None => return Ok(()),
        },
        None => TimePoint::new(t0.domain(), i64::MAX),
    };
    let watched = watch.map(|watch| watch.add(run.disconnect_signal()));
    let result = run.run_until_end(horizon);
    unwatched(watched, result)
}

/// What a drive's result means for the request: `Ended` is the routine end of a Run that ended inside it; any other error (a refused horizon, say) is the client's to see, not a Run that ended well (EA-14).
fn drive_failure(result: Result<(), RunHandleError>) -> Option<Handled> {
    match result {
        Ok(()) | Err(RunHandleError::Ended { .. }) => None,
        Err(error) => Some(run_error(error)),
    }
}

/// Whether a Spec document schedules `Stop {}`, which ends a Run (EA-14, KC-33).
fn schedules_a_stop(spec: &serde_json::Value) -> bool {
    spec["schedule"].as_array().is_some_and(|entries| entries.iter().any(|entry| entry["action"]["kind"] == "stop" && entry["action"].get("target").is_none_or(serde_json::Value::is_null)))
}

/// The profile with every `feed` removed: a top-level `run`'s default profile (EA-14a). A child's is `BindingProfile::for_child_run` (EA-14, RS-25a).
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
    fn ea_14_a_drive_ends_normally_only_when_the_run_ended() {
        use super::{ErrorKind, Reply, drive_failure};
        use ezsdr_kernel::coordinator::RunHandleError;
        use ezsdr_kernel::run::{StopCause, Termination};
        // `Ended` is the routine end of a Run that ended inside the drive; nothing is reported.
        assert!(drive_failure(Ok(())).is_none());
        assert!(drive_failure(Err(RunHandleError::Ended { termination: Termination::Stopped { cause: StopCause::Client {} } })).is_none());
        // Any other error is the client's to see.
        let kind = |error| match drive_failure(Err(error)).expect("an error reply").reply {
            Reply::Error(error) => error.kind,
            Reply::Result(_) => panic!("an error reply"),
        };
        assert_eq!(kind(RunHandleError::NotOnPrimaryRoot { t: TimePoint::new(ClockDomainId::local(1), 0) }), ErrorKind::NotOnPrimaryRoot);
        assert_eq!(kind(RunHandleError::NotSession), ErrorKind::Protocol);
    }

    #[test]
    fn ea_13_not_held_messages() {
        use ezsdr_sink_capture::{NotHeld, Take};
        let message = |lost: Take, cap| super::not_held_message("mem:0:1:2-3/rec/capture_7", &lost, cap);
        let tail = "request with keep=True (sink.capture without sink.in_memory), or connect(capture_memory=...)";
        assert_eq!(
            message(Take::Evicted, 131_072),
            format!(
                "EA-13: mem:0:1:2-3/rec/capture_7 is no longer held: it was evicted, oldest first, to make room for later captures within this Session's capture_memory of 131072 bytes (2 chunks of 64 KiB); read results sooner, {tail}"
            )
        );
        assert_eq!(
            message(Take::NotHeld(NotHeld::Needed { bytes: 196_608, cap: 65_536 }), 65_536),
            format!(
                "EA-13: mem:0:1:2-3/rec/capture_7 was not held: it needed 196608 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 65536 bytes (1 chunk of 64 KiB) had free for it; {tail}"
            )
        );
        assert_eq!(
            message(Take::NotHeld(NotHeld::Needed { bytes: 65_536, cap: 0 }), 0),
            format!(
                "EA-13: mem:0:1:2-3/rec/capture_7 was not held: it needed 65536 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 0 bytes (0 chunks of 64 KiB) had free for it; {tail}"
            )
        );
        assert_eq!(
            message(Take::NotHeld(NotHeld::Allocation { bytes: 65_536 }), 1 << 30),
            "EA-13: mem:0:1:2-3/rec/capture_7 was not held: the server could not allocate 65536 bytes; request with keep=True (sink.capture without sink.in_memory)"
        );
        assert_eq!(message(Take::Gone, 1 << 30), "EA-13: mem:0:1:2-3/rec/capture_7 was read once and is no longer held; keep=True writes a file that can be read again");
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
