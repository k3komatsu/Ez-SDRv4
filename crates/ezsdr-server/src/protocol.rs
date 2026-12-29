//! The frames of `ezsdr.protocol` 2 (EA-2…EA-6).

use std::collections::BTreeMap;

use ezsdr_kernel::event::{Event, EventKind};
use ezsdr_kernel::id::RunId;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::run::{RunState, Termination};
use ezsdr_kernel::session::{LogEntry, SessionAction};
use ezsdr_kernel::spec::{Ident, Key, Value};
use ezsdr_kernel::time::{Duration, EpochRef, Rational, SampleClockRecord, TimePoint};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The protocol versions this server speaks (EA-3).
pub const SUPPORTED: [u32; 1] = [2];
/// The longest header line a peer may send, in bytes (EA-2).
pub const MAX_HEADER_BYTES: usize = 16 * 1024 * 1024;

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// A client's header line (EA-2).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestFrame {
    /// The request.
    pub request: Request,
    /// How many raw bytes follow the header line (EA-2).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub body_bytes: u64,
}

/// The server's header line (EA-2).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplyFrame {
    /// The reply.
    pub reply: Reply,
    /// How many raw bytes follow the header line (EA-2).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub body_bytes: u64,
}

/// One resource's initial streams, per direction (EA-10). A direction that is absent or
/// empty puts every one of its channels in no stream (RM-30).
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceInit {
    /// The receive streams.
    #[serde(default)]
    pub rx: Vec<StreamInit>,
    /// The transmit streams.
    #[serde(default)]
    pub tx: Vec<StreamInit>,
}

/// One stream `connect` sets up (EA-10): its number or its name, its channels and the
/// values it starts with. The keys of `frequency`, `gain` and `antenna` are channels of
/// this stream.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StreamInit {
    /// The stream's number; exactly one of `number` and `name` is given.
    #[serde(default)]
    pub number: Option<u32>,
    /// The stream's name, for which the server picks the number.
    #[serde(default)]
    pub name: Option<String>,
    /// The logical channels in the stream.
    pub channels: Vec<ChannelRef>,
    /// The stream's sample rate in samples per second.
    #[serde(default)]
    pub sample_rate: Option<f64>,
    /// Initial frequencies in Hz by channel: a key is the channel's decimal number or its selector's name.
    #[serde(default)]
    pub frequency: BTreeMap<String, f64>,
    /// Initial gains in dB by channel: a key is the channel's decimal number or its selector's name.
    #[serde(default)]
    pub gain: BTreeMap<String, f64>,
    /// Initial antennas by channel: a key is the channel's decimal number or its selector's name.
    #[serde(default)]
    pub antenna: BTreeMap<String, String>,
}

/// A channel of a stream: its number, or the name its radio's selector gives it (EA-10a, RM-28).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ChannelRef {
    /// A logical channel number.
    Number(u32),
    /// A channel name.
    Name(String),
}

/// A table from names to numbers, per direction (EA-10): the stream numbers the server gave
/// to stream names, or the channel numbers a selector's names stand for.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DirectionNames {
    /// Receive names.
    #[serde(default)]
    pub rx: BTreeMap<String, u32>,
    /// Transmit names.
    #[serde(default)]
    pub tx: BTreeMap<String, u32>,
}

/// What a client asks (EA-4).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// The first request: the protocol version the client speaks (EA-3).
    Hello {
        /// The version.
        protocol: u32,
    },
    /// Opens the Session, with the default profile when `profile` is absent (EA-9, EA-10).
    Connect {
        /// A BindingProfile document.
        #[serde(default)]
        profile: Option<serde_json::Value>,
        /// What the Session asks of each radio at `connect`: per resource name, its streams
        /// (EA-10); absent means every channel in no stream (RM-30).
        #[serde(default)]
        initial: Option<BTreeMap<String, ResourceInit>>,
        /// The capacity of the Session's capture memory in bytes (EA-10); absent or `null` is 1 GiB.
        #[serde(default)]
        capture_memory_bytes: Option<u64>,
        /// The Session's graph, inputs, policies and extensions, as a Spec Run's document shape: `version` is required (SB-10); absent, the implicit Spec is unchanged (EA-10).
        #[serde(default)]
        session_spec: Option<serde_json::Value>,
        /// The size of each of the `session_spec`'s inputs in the body, in order (EA-14).
        #[serde(default)]
        inputs: Vec<u64>,
    },
    /// Submits one Session Action; the body, if any, is its waveform (EA-11).
    Submit {
        /// The action.
        action: SessionAction,
    },
    /// Advances the Run to `to`, or by `by`; exactly one is given (EA-12).
    Advance {
        /// An instant on the primary root or a domain related to it.
        #[serde(default)]
        to: Option<TimePoint>,
        /// A duration on the primary root (EA-12).
        #[serde(default)]
        by: Option<Duration>,
    },
    /// Waits for an event of one of `kinds` at or after index `from` (EA-12, KC-29b).
    WaitFor {
        /// The kinds that end the wait.
        kinds: Vec<EventKind>,
        /// The first event index to consider.
        #[schemars(with = "u64")]
        from: usize,
        /// How long to wait, a duration on the primary root (EA-12); exactly one of `within`
        /// and `until` is given.
        #[serde(default)]
        within: Option<Duration>,
        /// The instant to wait until, such as a previous reply's `horizon`, so that a client
        /// that waits again keeps its deadline; exactly one of `within` and `until` is given.
        #[serde(default)]
        until: Option<TimePoint>,
    },
    /// Reads the delivered events from index `from` (EA-12, KC-29a).
    Events {
        /// The first index.
        #[schemars(with = "u64")]
        from: usize,
    },
    /// Reports the Run's state (EA-12).
    Status {},
    /// Reads an artifact this server's Runs reported (EA-13).
    Read {
        /// The artifact's URI.
        uri: String,
    },
    /// Runs a child Spec Run; the body is the inputs' bytes, concatenated (EA-14).
    RunChild {
        /// The ExperimentSpec document.
        spec: serde_json::Value,
        /// The child's BindingProfile document; derived from the Session's when absent.
        #[serde(default)]
        profile: Option<serde_json::Value>,
        /// The size of each input in the body, in order.
        #[serde(default)]
        inputs: Vec<u64>,
        /// How long the child runs after its T0, in nanoseconds.
        #[serde(default)]
        duration_ns: Option<u64>,
    },
    /// Runs the one top-level Spec Run of this server and ends its work: no Session (EA-14); the body is the inputs' bytes, concatenated.
    Run {
        /// The ExperimentSpec document.
        spec: serde_json::Value,
        /// The BindingProfile document; the default profile with every `feed` removed when absent (EA-9).
        #[serde(default)]
        profile: Option<serde_json::Value>,
        /// The size of each input in the body, in order.
        #[serde(default)]
        inputs: Vec<u64>,
        /// How long the Run lasts after its T0, in nanoseconds; absent, the Spec's scheduled `Stop {}` ends it.
        #[serde(default)]
        duration_ns: Option<u64>,
    },
    /// Ends the Session and returns its Manifest (EA-15).
    Finish {},
}

/// A result or an error (EA-4, EA-5).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)] // One reply exists per request, so its size costs nothing.
pub enum Reply {
    /// The request was carried out.
    Result(Response),
    /// It was not (EA-5).
    Error(ProtocolError),
}

/// What a carried-out request returns (EA-4).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    /// The versions (EA-3).
    Hello {
        /// The protocol version agreed.
        protocol: u32,
        /// `ezsdr-server <version>`.
        server: String,
        /// The Kernel API version the server's Modules are built against (MA-2).
        kernel_api: String,
    },
    /// The Session is open and stands at its T0 (EA-10).
    Connected {
        /// The Run's id.
        run: RunId,
        /// The Run's instant when this reply was made: at or after `start_instant`, and it may be ahead of it on a device-paced Session.
        now: TimePoint,
        /// T0.
        start_instant: TimePoint,
        /// The Session directory (EA-8).
        dir: String,
        /// The BindingProfile document the Session runs with.
        profile: serde_json::Value,
        /// The effective configuration (KC-27).
        effective: BTreeMap<Ident, BTreeMap<Key, Value>>,
        /// The primary root's nominal rate in ticks per second, from which a client counts a
        /// `Duration`'s ticks (EA-10, EA-12).
        root_rate: Rational,
        /// What the primary root's tick zero is (TM-3), from which a client finds a PPS
        /// edge when it is `pps` (EA-10, EA-16).
        root_epoch: EpochRef,
        /// The number the server gave each named stream, per resource (EA-10).
        #[serde(default)]
        streams: BTreeMap<String, DirectionNames>,
        /// The channel numbers of the names each radio's selector gives (RM-28, EA-10): one
        /// entry per Provider radio of the profile, empty for a radio that names nothing.
        #[serde(default)]
        channels: BTreeMap<String, DirectionNames>,
        /// The `RadioEnvelope` document each Provider radio records in the Manifest (RM-20,
        /// EA-10e): one entry per Provider radio of the profile, from its binding alone. Its schema is
        /// `schemas/radio/envelope`, which grows without a new protocol.
        #[serde(default)]
        envelopes: BTreeMap<String, serde_json::Value>,
        /// The capacity of the Session's capture memory in bytes that is in force (EA-10).
        capture_memory_bytes: u64,
        /// The event kinds the Run registers, the ones `wait_for` can name (EA-10).
        event_kinds: Vec<EventKind>,
    },
    /// The logged entry, admitted or rejected (EA-11).
    Submitted {
        /// The entry.
        entry: LogEntry,
        /// The `radio.COMMAND_REJECTED` events that name one of the entry's dispatched Actions by id and
        /// exist when the submit returns: the Provider refused what the Kernel admitted (EA-11, note 47 O2).
        refused: Vec<Event>,
        /// The Run's instant after the submission.
        now: TimePoint,
        /// A count, not the events: how many have been delivered so far.
        #[schemars(with = "u64")]
        events: usize,
    },
    /// Where the Run stands (EA-12).
    Advanced {
        /// The Run's instant.
        now: TimePoint,
        /// A count, not the events: how many have been delivered so far.
        #[schemars(with = "u64")]
        events: usize,
    },
    /// The first matching event, if one came (EA-12).
    Waited {
        /// Its index; absent when no event came.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(with = "Option<u64>")]
        index: Option<usize>,
        /// The event; absent when none came.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        event: Option<Event>,
        /// The Run's instant.
        now: TimePoint,
        /// The instant the wait would have stood at.
        horizon: TimePoint,
        /// A count, not the events: how many have been delivered so far.
        #[schemars(with = "u64")]
        events: usize,
    },
    /// The events from the requested index (EA-12).
    Events {
        /// The events.
        events: Vec<Event>,
        /// The index the next event will take.
        #[schemars(with = "u64")]
        next: usize,
    },
    /// The Run's state (EA-12).
    Status {
        /// The Run's id.
        run: RunId,
        /// Its lifecycle state.
        state: RunState,
        /// Its instant.
        now: TimePoint,
        /// The primary root's nominal rate in ticks per second (VE-6).
        root_rate: Rational,
        /// The effective configuration (KC-27).
        effective: BTreeMap<Ident, BTreeMap<Key, Value>>,
        /// A count, not the events: how many have been delivered so far.
        #[schemars(with = "u64")]
        events: usize,
        /// The SampleClocks registered so far, in registration order (TM-13a), from which a
        /// client places an instant on a stream's samples (EA-16, `Rx.next_at`).
        sample_clocks: Vec<SampleClockRecord>,
    },
    /// The artifact's bytes follow, `body_bytes` of them (EA-13).
    Read {},
    /// The child Run's entry and, when admitted, its Manifest (EA-14).
    Ran {
        /// The Session's log entry.
        entry: LogEntry,
        /// The child's Manifest; absent when the child was rejected.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        manifest: Option<Box<Manifest>>,
        /// Where it was written; absent when there is no Manifest or it could not be written.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// The Manifest of the top-level Spec Run, which has ended (EA-14).
    SpecRan {
        /// The Run's Manifest.
        manifest: Box<Manifest>,
        /// Where it was written; absent when it could not be.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// The Session's Manifest (EA-15).
    Finished {
        /// The Manifest.
        manifest: Box<Manifest>,
        /// Where it was written; absent when it could not be.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
}

/// Why a request was not carried out (EA-5).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// A frame or request out of the protocol.
    Protocol,
    /// A protocol version this server does not speak.
    UnsupportedProtocol,
    /// Documents refused before a Run exists.
    Refused,
    /// The Run has already been cleaned up.
    Ended,
    /// An instant the Authority's primary root cannot place (KC-29).
    NotOnPrimaryRoot,
    /// An artifact this server's Runs did not report.
    NotFound,
    /// A capture in memory the server reported and no longer holds (EA-5a).
    NotHeld,
    /// A file could not be read or written.
    Io,
}

/// An error reply (EA-5).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProtocolError {
    /// Which kind.
    pub kind: ErrorKind,
    /// What happened.
    pub message: String,
    /// The versions this server speaks, for `unsupported_protocol`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supported: Option<Vec<u32>>,
    /// How the Run ended, for `ended`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination: Option<Termination>,
}

impl ProtocolError {
    /// An error of `kind` with `message`.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> ProtocolError {
        ProtocolError { kind, message: message.into(), supported: None, termination: None }
    }
}

/// The committed schemas of the two frames (EA-6).
pub fn document_schemas() -> BTreeMap<&'static str, serde_json::Value> {
    let schema = |value: schemars::Schema| serde_json::to_value(value).expect("a generated schema is JSON");
    BTreeMap::from([
        ("request_frame", schema(ezsdr_kernel::schema::generator().into_root_schema_for::<RequestFrame>())),
        ("reply_frame", schema(ezsdr_kernel::schema::generator().into_root_schema_for::<ReplyFrame>())),
    ])
}
