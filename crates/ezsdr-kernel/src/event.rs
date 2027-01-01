//! Events, counters and the Kernel Action set —
//! `04-run-and-session.md` RS-26…RS-36, RS-48…RS-52 (Vision §29, §5, §19).

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::fmt;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::hash::ContentHash;
use crate::id::{IslandId, ResourceId};
use crate::manifest::InputRef;
use crate::module_api::UpdateClass;
use crate::module_api::{GeneratedWaveform, InputStore};
use crate::policy::{HotDecoder, Policy, Reaction};
use crate::run::RunError;
use crate::spec::{Ident, Key, Namespace, Value};
use crate::stream::LatePolicy;
use crate::time::{AbsoluteDeadline, TimePoint};

/// How bad an event is; RS-29 derives a default reaction from it (Vision §29).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Diagnostic detail.
    Debug,
    /// Normal progress.
    Info,
    /// Something is off but the Run continues.
    Warning,
    /// Something failed.
    Error,
    /// The Run cannot continue.
    Fatal,
}

/// What kind of event this is, matching `^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+$`:
/// every kind is namespaced. The Kernel owns the seven of RS-28, under `ezsdr.`, and
/// every other kind belongs to the Vocabulary or Module that emits it.
///
/// Rule: SB-1, RS-27.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct EventKind(String);

impl<'de> Deserialize<'de> for EventKind {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        crate::id::parsed(d, "an EventKind", EventKind::parse)
    }
}

impl EventKind {
    /// The Kernel's own drain reports dropped bodies with this kind (RS-35).
    pub const EVENTS_DROPPED: &'static str = "ezsdr.EVENTS_DROPPED";
    /// The Kernel's delivery bound omitted a row's bodies: one per row, at its first omission (RS-34a).
    pub const EVENTS_OMITTED: &'static str = "ezsdr.EVENTS_OMITTED";
    /// A DataLink policy refused or discarded a block (SC-20a).
    pub const LINK_BACKPRESSURE: &'static str = "ezsdr.LINK_BACKPRESSURE";
    /// A `RelativeBudget` the Kernel defines was exceeded (TM-15).
    pub const COMPONENT_DEADLINE_MISS: &'static str = "ezsdr.COMPONENT_DEADLINE_MISS";
    /// Vision §35 states in as many words that this is a Kernel policy (RS-27).
    pub const DEVICE_LOST: &'static str = "ezsdr.DEVICE_LOST";
    /// The stepping loop failed to quiesce (MA-30).
    pub const STEP_LIVELOCK: &'static str = "ezsdr.STEP_LIVELOCK";
    /// A component's Action the Run refused; the Executor dropped it and the Run went on (NX-6).
    pub const COMPONENT_ACTION_REFUSED: &'static str = "ezsdr.COMPONENT_ACTION_REFUSED";
    /// RS-33's fallback row reports every unforeseen kind under this one.
    pub const UNFORESEEN: &'static str = "ezsdr.unforeseen";

    /// [`Self::UNFORESEEN`] as a kind.
    pub(crate) fn unforeseen() -> EventKind {
        EventKind(EventKind::UNFORESEEN.to_owned())
    }

    /// Parses a kind: at least two `.`-separated segments, each
    /// `[A-Za-z][A-Za-z0-9_]*`, such as the Kernel's `ezsdr.EVENTS_DROPPED` and a
    /// Vocabulary's `test.custom` (RS-27).
    pub fn parse(s: &str) -> Result<EventKind, RunError> {
        let ok = s.contains('.')
            && s.split('.').all(|seg| {
                let mut chars = seg.chars();
                matches!(chars.next(), Some(c) if c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
            });
        if ok { Ok(EventKind(s.to_owned())) } else { Err(RunError::UnknownEventKind { kind: s.to_owned() }) }
    }

    /// The kind as written (RS-27).
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The seven kinds the Kernel registers, because it emits them itself or owns
    /// the policy for them. Every other kind belongs to its emitter's namespace: a
    /// Kernel holding a dozen radio kinds would make the thirteenth a Kernel change
    /// (RS-27).
    pub fn kernel_kinds() -> Vec<EventKind> {
        [
            EventKind::EVENTS_DROPPED,
            EventKind::EVENTS_OMITTED,
            EventKind::LINK_BACKPRESSURE,
            EventKind::COMPONENT_DEADLINE_MISS,
            EventKind::DEVICE_LOST,
            EventKind::STEP_LIVELOCK,
            EventKind::COMPONENT_ACTION_REFUSED,
        ]
        .into_iter()
        .map(|s| EventKind(s.to_owned()))
        .collect()
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where an event, a counter row or a Manifest section comes from, tagged by role, so
/// that no role is read off a path segment and no name is reserved for one.
///
/// Rule: RS-31, KC-8.
///
/// A consumer refuses a source root of a kind it does not know (OV-12c).
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventSource {
    /// A node of a Provider's resource tree: its root or a node below it (RS-31).
    Node {
        /// The node (SB-33).
        node: ResourceId,
    },
    /// A bound Sink, by the output it fills (SB-17).
    Output {
        /// The output id.
        output: Ident,
    },
    /// An Executor, by the Island it runs (MA-38).
    Island {
        /// The Island.
        island: IslandId,
    },
    /// One graph component, by the Island that places it: the source of a per-component
    /// event such as `COMPONENT_DEADLINE_MISS`, so RS-34a bounds each component's row on its own
    /// (RS-31, RS-32).
    Component {
        /// The Island that places the component (MA-39).
        island: IslandId,
        /// The component's Spec name.
        component: Ident,
    },
    /// The Kernel itself (RS-35, KC-22).
    // Written as an empty struct variant, not a unit variant: serde ignores a unit
    // variant's unknown fields even under `deny_unknown_fields`, so `{"kind":
    // "kernel","extra":1}` parsed; the schema says `additionalProperties: false`
    // (SB-9).
    Kernel {},
    /// RS-33's fallback row for a pair the plan did not foresee.
    Unforeseen {},
}

impl fmt::Display for EventSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EventSource::Node { node } => write!(f, "node {}", node.path()),
            EventSource::Output { output } => write!(f, "output {output}"),
            EventSource::Island { island } => write!(f, "island {}", island.local),
            EventSource::Component { island, component } => write!(f, "component {component} of island {}", island.local),
            EventSource::Kernel {} => f.write_str("kernel"),
            EventSource::Unforeseen {} => f.write_str("unforeseen"),
        }
    }
}

/// What an Action addresses, in the Spec's own names and tagged by role: a resource
/// with a sub-path below it, an output, or a graph component. The Kernel resolves it
/// per role (KC-23); a name the Spec does not declare in that role is refused.
///
/// Rule: RS-49, KC-23, SB-16.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    /// A Spec resource, or a node below its matched node.
    Resource {
        /// The Spec resource name.
        resource: Ident,
        /// The sub-path below the matched node, in SB-1's segment grammar; empty
        /// names the matched node itself.
        #[serde(default)]
        path: String,
    },
    /// An output's bound Sink.
    Output {
        /// The output id.
        output: Ident,
    },
    /// A graph component, reached through the Island that lists it.
    Component {
        /// The component name.
        component: Ident,
    },
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Target::Resource { resource, path } if path.is_empty() => write!(f, "resource {resource}"),
            Target::Resource { resource, path } => write!(f, "resource {resource}/{path}"),
            Target::Output { output } => write!(f, "output {output}"),
            Target::Component { component } => write!(f, "component {component}"),
        }
    }
}

/// The control-path form of an event: a source, a `TimePoint` in a named domain, a
/// severity, a kind and a schema-versioned payload (Vision §29).
///
/// Rule: RS-31.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Event {
    /// Where it came from (RS-31).
    pub source: EventSource,
    /// When, in a named domain (TM-1).
    pub time: TimePoint,
    /// How bad (RS-29).
    pub severity: Severity,
    /// What kind (RS-27).
    pub kind: EventKind,
    /// The body; its schema belongs to the kind's owner (RS-31).
    pub payload: serde_json::Value,
}

/// Largest inline payload a hot-path record carries. A larger payload is produced
/// on the control path only (RS-32).
pub const HOT_PAYLOAD_BYTES: usize = 32;

/// The length of [`ComponentDeadlineMissPayload`]'s hot-path form (RS-32).
const COMPONENT_DEADLINE_MISS_HOT_BYTES: usize = 16;

/// `ezsdr.COMPONENT_DEADLINE_MISS`'s payload: the component's declared budget and the time its
/// `step` took, both in host nanoseconds. The component is the event's source, so it is not
/// repeated here (RS-27, RS-32, TM-15).
///
/// Rule: RS-27, RS-32.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentDeadlineMissPayload {
    /// The budget the component declared, in nanoseconds of `host.monotonic` (TM-15).
    pub budget_ns: u64,
    /// How long the `step` took, in nanoseconds of `host.monotonic`.
    pub elapsed_ns: u64,
}

impl ComponentDeadlineMissPayload {
    /// The hot-path form: `budget_ns` then `elapsed_ns`, each a little-endian u64 (RS-32).
    pub fn to_hot(&self) -> [u8; COMPONENT_DEADLINE_MISS_HOT_BYTES] {
        let mut out = [0; COMPONENT_DEADLINE_MISS_HOT_BYTES];
        out[..8].copy_from_slice(&self.budget_ns.to_le_bytes());
        out[8..].copy_from_slice(&self.elapsed_ns.to_le_bytes());
        out
    }

    /// Reads the hot-path form, refusing another length (RS-32).
    pub fn from_hot(bytes: &[u8]) -> Result<ComponentDeadlineMissPayload, String> {
        let bytes: &[u8; COMPONENT_DEADLINE_MISS_HOT_BYTES] = bytes.try_into().map_err(|_| format!("RS-32: the hot-path form is {COMPONENT_DEADLINE_MISS_HOT_BYTES} bytes, not {}", bytes.len()))?;
        Ok(ComponentDeadlineMissPayload { budget_ns: u64::from_le_bytes(bytes[..8].try_into().expect("eight bytes")), elapsed_ns: u64::from_le_bytes(bytes[8..].try_into().expect("eight bytes")) })
    }

    /// Reads a delivered event's payload, the named object (RS-32b, RS-32d).
    pub fn from_payload(payload: &serde_json::Value) -> Result<ComponentDeadlineMissPayload, String> {
        if !payload.is_object() {
            return Err("RS-32b: a payload is an object".to_owned());
        }
        serde_json::from_value(payload.clone()).map_err(|error| format!("RS-32b: {error}"))
    }
}

/// `COMPONENT_DEADLINE_MISS`'s hot-path decoder (RS-32d).
pub(crate) fn decode_deadline_miss(bytes: &[u8]) -> Result<serde_json::Value, String> {
    ComponentDeadlineMissPayload::from_hot(bytes).and_then(|payload| serde_json::to_value(payload).map_err(|error| error.to_string()))
}

/// `COMPONENT_ACTION_REFUSED`'s hot-path decoder (RS-32d).
pub(crate) fn decode_component_action_refused(bytes: &[u8]) -> Result<serde_json::Value, String> {
    ComponentActionRefusedPayload::from_hot(bytes).and_then(|payload| serde_json::to_value(payload).map_err(|error| error.to_string()))
}

/// The longest `check` a hot-path [`ComponentActionRefusedPayload`] carries, in bytes (RS-32c).
const REFUSED_CHECK_BYTES: usize = HOT_PAYLOAD_BYTES - 2;

/// `ezsdr.COMPONENT_ACTION_REFUSED`'s payload: which kind of Action the Run refused, how many
/// violations refused it, and the first violation's `check`. The component is the event's source, so
/// it is not repeated here: the one that submitted the Action, or for `ezsdr.component_stopped` and
/// `ezsdr.parameter_value` the one it was addressed to (RS-27, RS-32c, NX-6, NX-8, NX-11).
///
/// Rule: RS-27, RS-32c.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentActionRefusedPayload {
    /// The refused Action's kind: `TxBurst` 0, `SetTimer` 1, `UpdateParameter` 2, `Command` 3, `Emit` 4, `Stop` 5, `Abort` 6 (RS-48).
    pub action: u8,
    /// How many violations refused it, saturating at 255.
    pub violations: u8,
    /// The first violation's `check` (KC-24), cut at 30 bytes on a character boundary; empty when the refusal named none.
    pub check: String,
}

/// The `check` of the refusal admission makes while dispatch is frozen (KC-24 step 1, RS-6 step 1).
pub(crate) const DISPATCH_FROZEN_CHECK: &str = "ezsdr.dispatch";

/// Whether a refusal of `kind` with the hot-path payload `hot` is one RS-6 step 1's freeze caused, which takes no Policy reaction (NX-6, RS-26): decided from the body's own content, so it is the same
/// wherever and whenever the body is read. The control side's [`takes_no_reaction`] and the emission's drop escalation both ask this.
pub(crate) fn is_frozen_dispatch_refusal(kind: &str, hot: &[u8]) -> bool {
    // The exact hot layout of RS-32c, the length rule `from_hot` applies to a delivered body and the NUL padding `encode` writes: anything else is not a refusal admission made, so it is not exempt.
    let Some(padded) = hot.get(2..).filter(|_| hot.len() == HOT_PAYLOAD_BYTES) else {
        return false;
    };
    let end = padded.iter().position(|&byte| byte == 0).unwrap_or(padded.len());
    kind == EventKind::COMPONENT_ACTION_REFUSED && &padded[..end] == DISPATCH_FROZEN_CHECK.as_bytes() && padded[end..].iter().all(|&byte| byte == 0)
}

/// [`is_frozen_dispatch_refusal`] for a delivered event, whose payload is the named object (RS-32d).
pub(crate) fn takes_no_reaction(event: &Event) -> bool {
    event.kind.as_str() == EventKind::COMPONENT_ACTION_REFUSED
        && ComponentActionRefusedPayload::from_payload(&event.payload).is_ok_and(|payload| is_frozen_dispatch_refusal(event.kind.as_str(), &payload.to_hot()))
}

impl ComponentActionRefusedPayload {
    /// The code of `action`'s kind in byte 0 of the hot-path form (RS-32c).
    pub fn action_code(action: &Action) -> u8 {
        match action {
            Action::TxBurst { .. } => 0,
            Action::SetTimer { .. } => 1,
            Action::UpdateParameter { .. } => 2,
            Action::Command { .. } => 3,
            Action::Emit { .. } => 4,
            Action::Stop { .. } => 5,
            Action::Abort { .. } => 6,
        }
    }

    /// The hot-path form of the refusal of an Action with code `action` (`action_code`), written from the borrowed
    /// violations: it allocates nothing (RS-32).
    pub fn hot_of(action: u8, violations: &[crate::binding::Violation]) -> [u8; HOT_PAYLOAD_BYTES] {
        Self::encode(action, u8::try_from(violations.len()).unwrap_or(u8::MAX), violations.first().map_or("", |violation| violation.check.as_str()))
    }

    /// The hot-path form: the action code, the violation count, then the check, cut to 30 bytes at a
    /// character boundary and padded with NUL (RS-32c).
    pub fn to_hot(&self) -> [u8; HOT_PAYLOAD_BYTES] {
        Self::encode(self.action, self.violations, &self.check)
    }

    fn encode(action: u8, violations: u8, check: &str) -> [u8; HOT_PAYLOAD_BYTES] {
        let mut out = [0; HOT_PAYLOAD_BYTES];
        out[0] = action;
        out[1] = violations;
        let cut = (0..=check.len().min(REFUSED_CHECK_BYTES)).rev().find(|&n| check.is_char_boundary(n)).unwrap_or(0);
        out[2..2 + cut].copy_from_slice(&check.as_bytes()[..cut]);
        out
    }

    /// Reads the hot-path form, refusing another length or a check that is not UTF-8 (RS-32c).
    pub fn from_hot(bytes: &[u8]) -> Result<ComponentActionRefusedPayload, String> {
        let bytes: &[u8; HOT_PAYLOAD_BYTES] = bytes.try_into().map_err(|_| format!("RS-32c: the hot-path form is {HOT_PAYLOAD_BYTES} bytes, not {}", bytes.len()))?;
        let padded = &bytes[2..];
        let end = padded.iter().position(|&byte| byte == 0).unwrap_or(padded.len());
        if padded[end..].iter().any(|&byte| byte != 0) {
            return Err("RS-32c: bytes follow the check's padding".to_owned());
        }
        let check = std::str::from_utf8(&padded[..end]).map_err(|_| "RS-32c: the check is not UTF-8".to_owned())?.to_owned();
        Ok(ComponentActionRefusedPayload { action: bytes[0], violations: bytes[1], check })
    }

    /// Reads a delivered event's payload, the named object (RS-32c, RS-32d).
    pub fn from_payload(payload: &serde_json::Value) -> Result<ComponentActionRefusedPayload, String> {
        if !payload.is_object() {
            return Err("RS-32c: a payload is an object".to_owned());
        }
        serde_json::from_value(payload.clone()).map_err(|error| format!("RS-32c: {error}"))
    }
}

/// A fixed-size hot-path record: pre-resolved source and kind indices rather than
/// strings, a `TimePoint`, a severity, and an inline payload.
///
/// In-process by X8, so raising the inline limit is a recompile, not a schema
/// change (decision R8).
///
/// Rule: RS-32.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct EventRecord {
    /// Index into the counter table, pre-resolved at `prepare` (RS-33).
    pub row: u32,
    /// Index into the kind table, pre-resolved at `prepare` (RS-33).
    pub kind: u32,
    /// When (TM-1).
    pub time: TimePoint,
    /// How bad (RS-29).
    pub severity: Severity,
    /// How many of `payload` are in use (RS-32).
    pub len: u8,
    /// The inline body (RS-32).
    pub payload: [u8; HOT_PAYLOAD_BYTES],
}

/// One row of the never-dropping counter table (RS-33).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CounterRow {
    /// Where from, or RS-33's fallback row (RS-33).
    pub source: EventSource,
    /// Which kind (RS-33).
    pub kind: EventKind,
    /// How many were emitted, whether or not the body survived (RS-33).
    pub count: u64,
    /// How many of them the full ring lost before they were drained (RS-35).
    pub dropped: u64,
    /// How many drained bodies the delivery bound did not deliver (RS-34a).
    /// `count = delivered bodies + dropped + omitted` for every row.
    pub omitted: u64,
}

/// A pre-resolved `(source, kind)` pair, so that the hot path resolves no strings
/// and allocates nothing (RS-32, RS-33). Its fields are private: a Module gets one
/// from [`EventSink::resolve`] and never mints or reads one. `scope` names the sink or
/// the view that minted it, so a handle from another Run or another view is refused
/// rather than counted (RS-32, MA-9; pre-freeze item 3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct EventHandle {
    /// The process-unique scope of the sink that minted it (item 3).
    scope: u64,
    /// Counter-table row.
    row: u32,
    /// Kind-table index.
    kind: u32,
}

/// The next scope to mint; starts at 1, so no scope is 0 (item 3).
static NEXT_SCOPE: AtomicU64 = AtomicU64::new(1);

/// One process-unique scope per sink and per Module view (pre-freeze item 3): one is
/// minted for each Run's collector and each view of it, so a handle names exactly one
/// sink for the life of the process. `fetch_update` never wraps — at the counter's end
/// it panics rather than repeats an id — and 2^64 sinks is unreachable.
// `fetch_update` is deprecated as `try_update` from Rust 1.99, which is above the MSRV.
#[allow(deprecated)]
fn next_scope() -> u64 {
    NEXT_SCOPE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1)).expect("a process cannot exhaust 2^64 event-sink scopes")
}

impl EventSource {
    /// Whether this source root (KC-8) admits `source`: for a Provider's node, the
    /// node itself or a descendant on a segment boundary (SB-33); for a Sink's output
    /// or an Executor's Island, exactly itself. `kernel` and `unforeseen` are inside
    /// no root, so a Module naming one is refused (RS-32, RS-33; item 3). A `component`
    /// is inside no root here: an Island's view admits its own placed components through
    /// its member set (RS-32).
    fn covers(&self, source: &EventSource) -> bool {
        match (self, source) {
            // `radio/rx` covers `radio/rx/0` and not `radio/rxx` or `radio2` (SB-33).
            (EventSource::Node { node: root }, EventSource::Node { node }) => node.is_within(root),
            (EventSource::Output { output: root }, EventSource::Output { output }) => root == output,
            (EventSource::Island { island: root }, EventSource::Island { island }) => root == island,
            _ => false,
        }
    }
}

/// Where a Module emits events. A Plugin host later maps it to an event stream
/// without a Kernel change (MA-6, MA-46). The Kernel hands each instance a root-bound
/// **view** of the Run's collector, and keeps the collector itself as its own sink
/// (pre-freeze item 3).
pub trait EventSink: Send + Sync {
    /// Pre-resolves a `(source, kind)` pair. Control path only (RS-33). A source
    /// outside the view's root is refused before RS-33's fallback can fold it in, so
    /// the fallback stays what it is: an unforeseen pair **inside** the instance's own
    /// tree (MA-5, item 3).
    fn resolve(&self, source: &EventSource, kind: &EventKind) -> Result<EventHandle, RunError>;
    /// Emits on the hot path: counts, then queues the body if the ring has room.
    /// Allocates nothing. A payload above [`HOT_PAYLOAD_BYTES`] is
    /// `PayloadTooLarge`, and a handle this sink did not mint is refused
    /// (RS-32, RS-33, RS-34; item 3).
    fn emit(&self, handle: EventHandle, time: TimePoint, severity: Severity, payload: &[u8]) -> Result<(), RunError>;
    /// Emits a full-bodied event on the control path (RS-32).
    fn emit_control(&self, event: Event) -> Result<(), RunError>;
    /// Emits `event` as the answer to Action `action` (RS-34b). Control path only, with
    /// `emit_control`'s enqueue and root check; the Kernel delivers the first answer
    /// per (Action, kind) past the row's bound for an Action the Session or the Spec's
    /// schedule dispatched. Required, with no default, so a wrapper cannot silently
    /// lose the route.
    fn emit_answer(&self, action: ActionId, event: Event) -> Result<(), RunError>;
    /// [`emit_answer`](Self::emit_answer) for an event that refuses the Action at receipt (MA-14): an
    /// `UpdateParameter` this instance has not finished with also leaves the Run's configuration,
    /// before the event can be seen (KC-27, RS-32). Required, with no default, as `emit_answer`.
    fn emit_refusal(&self, action: ActionId, event: Event) -> Result<(), RunError>;
}

/// One body drained from the collector with its counter row and, for an answer, its
/// `(Action, resolved kind index)` tag (RS-34b): what the delivery bound decides on.
pub(crate) struct Tagged {
    pub(crate) event: Event,
    pub(crate) row: usize,
    pub(crate) answer: Option<(ActionId, usize)>,
}

/// What one drain took: the bodies, and the strongest escalation raised by a drop that the same hold of the ring's lock
/// saw, which reacts after the bodies (RS-36).
pub(crate) struct Taken {
    pub(crate) bodies: Vec<Tagged>,
    pub(crate) escalation: Option<(EventKind, Reaction)>,
}

/// A control-path body waiting in the queue, with the row and kind index its handle resolved to.
struct Queued {
    event: Event,
    row: u32,
    kind: u32,
    answer: Option<ActionId>,
}

/// One row's counters read at a snapshot: `count` is every emission, `dropped` those the full
/// ring lost (RS-33, RS-35). `omitted` is the bound's, read from [`DeliveryBound`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct RowTally {
    pub(crate) count: u64,
    pub(crate) dropped: u64,
}

/// What [`DeliveryBound::admit`] decides for one drained body (RS-34a).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Verdict {
    Deliver,
    /// Not delivered; `first` is the row's first omission, which the Kernel announces once.
    Omit {
        first: bool,
    },
}

#[derive(Clone, Copy, Default)]
struct RowBudget {
    /// Slots of N used (answers and the notice row use none).
    spent: u64,
    omitted: u64,
}

/// The per-row bound on a Run's delivered events (RS-34a, RS-34b), pure: a row has N slots,
/// delivers a body while one is free and omits the rest; an answer to an answerable Action is delivered once per
/// (Action, kind) and spends no slot; the body that ends the Run is delivered (and takes a free
/// slot); the notice row is never omitted. Sealed, it admits and counts nothing.
pub(crate) struct DeliveryBound {
    limit: u64,
    notice_row: usize,
    rows: Vec<RowBudget>,
    answerable: BTreeSet<ActionId>,
    answered: BTreeSet<(ActionId, usize)>,
    sealed: bool,
}

impl DeliveryBound {
    pub(crate) fn new(limit: u64, rows: usize, notice_row: usize) -> DeliveryBound {
        DeliveryBound { limit, notice_row, rows: vec![RowBudget::default(); rows], answerable: BTreeSet::new(), answered: BTreeSet::new(), sealed: false }
    }

    /// Records an id the Session or the schedule dispatched: only its answers are spared.
    pub(crate) fn register(&mut self, id: ActionId) {
        self.answerable.insert(id);
    }

    pub(crate) fn admit(&mut self, row: usize, answer: Option<(ActionId, usize)>, ends_run: bool) -> Verdict {
        if self.sealed {
            return Verdict::Omit { first: false };
        }
        let spared = row == self.notice_row || answer.is_some_and(|(id, kind)| self.answerable.contains(&id) && self.answered.insert((id, kind)));
        let budget = &mut self.rows[row];
        if spared {
            return Verdict::Deliver;
        }
        if budget.spent < self.limit {
            budget.spent += 1;
            return Verdict::Deliver;
        }
        if ends_run {
            return Verdict::Deliver;
        }
        budget.omitted += 1;
        Verdict::Omit { first: budget.omitted == 1 }
    }

    pub(crate) fn seal(&mut self) {
        self.sealed = true;
    }

    /// Whether the cut was made: the coordinator drains nothing after it (RS-34a).
    pub(crate) fn is_sealed(&self) -> bool {
        self.sealed
    }

    /// N, the per-row budget in effect, which the Manifest records (RS-38).
    pub(crate) fn limit(&self) -> u64 {
        self.limit
    }

    pub(crate) fn omitted(&self, row: usize) -> u64 {
        self.rows[row].omitted
    }
}

/// A preallocated ring of hot-path records.
///
/// ponytail: a mutex around a fixed slice, not lock-free (decision R8's ceiling is
/// the inline size, not the lock). Locking allocates nothing, which is what RS-32
/// requires; a lock-free ring is a Phase 2 concern if contention shows up.
struct Ring {
    slots: Box<[EventRecord]>,
    head: usize,
    len: usize,
}

/// The event collector: the counter table, the bounded ring, the per-kind drop
/// counts and the escalation flags. It is also the Kernel's own sink, with its own
/// scope, distinct from every Module view's (item 3).
///
/// Rule: RS-32…RS-36.
pub struct EventCollector {
    /// The Kernel sink's scope, distinct from every view's (item 3).
    scope: u64,
    sources: Vec<EventSource>,
    source_index: BTreeMap<EventSource, usize>,
    kinds: Vec<EventKind>,
    kind_index: BTreeMap<EventKind, usize>,
    /// `(row, kind)` → counter index; the last row is the fallback (RS-33).
    index: BTreeMap<(usize, usize), usize>,
    pairs: Vec<(usize, usize)>,
    counts: Vec<AtomicU64>,
    dropped: Vec<AtomicU64>,
    /// Per counter row: the bodies the full ring lost, a running total (`dropped` is the
    /// per-kind delta the next drain reports). Both change together under the ring's lock.
    dropped_by_row: Vec<AtomicU64>,
    /// The `(kernel, EVENTS_OMITTED)` row (RS-34a).
    omitted_row: usize,
    escalate: Vec<AtomicU8>,
    /// Per kind: how the drain names a hot record's bytes (RS-32d).
    decoders: Vec<Option<HotDecoder>>,
    reactions: Vec<Option<Reaction>>,
    ring: Mutex<Ring>,
    control: Mutex<Vec<Queued>>,
    /// Test only: bumped by every emission path just before it takes its lock, the witness that
    /// an emitter is at the lock (the snapshot's forced-interleaving tests).
    #[cfg(test)]
    pre_lock_reached: AtomicU64,
    /// Test only: called by every ordinary drain right after it took the ring's bodies, with no lock held, so a test can park a drain there while an emitter runs.
    #[cfg(feature = "testing")]
    drain_hook: Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
}

impl EventCollector {
    /// Sizes the counter table at `prepare` from the plan's `(source, kind)` pairs,
    /// plus one fallback row for pairs that were not foreseen, and preallocates a
    /// ring of `ring_depth` bodies.
    ///
    /// Rule: RS-33, RS-34.
    pub fn new(pairs: &[(EventSource, EventKind)], kinds: &[EventKind], ring_depth: usize, policy: &Policy) -> EventCollector {
        let mut sources: Vec<EventSource> = Vec::new();
        let mut source_index = BTreeMap::new();
        let mut kind_list: Vec<EventKind> = kinds.to_vec();
        let mut kind_index = BTreeMap::new();
        for (i, kind) in kind_list.iter().enumerate() {
            kind_index.entry(kind.clone()).or_insert(i);
        }
        for (s, k) in pairs {
            if let Entry::Vacant(entry) = source_index.entry(s.clone()) {
                entry.insert(sources.len());
                sources.push(s.clone());
            }
            if let Entry::Vacant(entry) = kind_index.entry(k.clone()) {
                entry.insert(kind_list.len());
                kind_list.push(k.clone());
            }
        }
        // RS-33: one fallback row, not one per source, which would be unbounded
        // when a Module mislabels its source. RS-35's meta-event always exists, so
        // its source, kind and row always exist too: without the row the drain's own
        // `EVENTS_DROPPED` bodies would land on the fallback row, which reports a
        // different kind, and RS-35's invariant would read as violated for exactly
        // the kind that exists to keep it true (RS-33, RS-38).
        let mut source_of = |source: EventSource| match source_index.entry(source.clone()) {
            Entry::Vacant(entry) => {
                sources.push(source);
                *entry.insert(sources.len() - 1)
            }
            Entry::Occupied(entry) => *entry.get(),
        };
        let fallback_source = source_of(EventSource::Unforeseen {});
        let kernel_source = source_of(EventSource::Kernel {});
        let dropped_kind = EventKind(EventKind::EVENTS_DROPPED.to_owned());
        let dropped_row_kind = *kind_index.entry(dropped_kind.clone()).or_insert_with(|| {
            kind_list.push(dropped_kind);
            kind_list.len() - 1
        });

        let omitted_kind = EventKind(EventKind::EVENTS_OMITTED.to_owned());
        let omitted_row_kind = *kind_index.entry(omitted_kind.clone()).or_insert_with(|| {
            kind_list.push(omitted_kind);
            kind_list.len() - 1
        });

        let mut index = BTreeMap::new();
        let mut resolved = Vec::new();
        for (s, k) in pairs {
            let pair = (source_index[s], kind_index[k]);
            if let Entry::Vacant(entry) = index.entry(pair) {
                entry.insert(resolved.len());
                resolved.push(pair);
            }
        }
        index.entry((kernel_source, dropped_row_kind)).or_insert_with(|| {
            resolved.push((kernel_source, dropped_row_kind));
            resolved.len() - 1
        });
        let omitted_row = *index.entry((kernel_source, omitted_row_kind)).or_insert_with(|| {
            resolved.push((kernel_source, omitted_row_kind));
            resolved.len() - 1
        });
        let fallback_kind = kind_list.len();
        let unforeseen_kind = EventKind(EventKind::UNFORESEEN.to_owned());
        kind_index.entry(unforeseen_kind.clone()).or_insert(fallback_kind);
        kind_list.push(unforeseen_kind);
        index.insert((fallback_source, fallback_kind), resolved.len());
        resolved.push((fallback_source, fallback_kind));

        // RS-29: `None` marks a kind with no entry in the Run's Policy, whose
        // reaction comes from the **event's** severity at emit time — an
        // unregistered kind has no declared severity for the Kernel to look up.
        let reactions: Vec<Option<Reaction>> = kind_list.iter().map(|k| policy.table.get(k).copied()).collect();
        let counts = resolved.iter().map(|_| AtomicU64::new(0)).collect();
        let dropped_by_row = resolved.iter().map(|_| AtomicU64::new(0)).collect();
        let dropped = kind_list.iter().map(|_| AtomicU64::new(0)).collect();
        // 0 = nothing, 1 = stop, 2 = abort (RS-36).
        let escalate: Vec<AtomicU8> = kind_list.iter().map(|_| AtomicU8::new(0)).collect();
        let kernel_kinds = crate::policy::EventKindRegistry::with_kernel_kinds();
        let decoders = kind_list.iter().map(|k| kernel_kinds.decoders.get(k).copied()).collect();
        let empty = EventRecord { row: 0, kind: 0, time: TimePoint::new(crate::id::ClockDomainId::HOST_MONOTONIC, 0), severity: Severity::Debug, len: 0, payload: [0; HOT_PAYLOAD_BYTES] };
        let collector = EventCollector {
            scope: next_scope(),
            sources,
            source_index,
            kinds: kind_list,
            kind_index,
            index,
            pairs: resolved,
            counts,
            dropped,
            dropped_by_row,
            omitted_row,
            escalate,
            decoders,
            reactions,
            ring: Mutex::new(Ring { slots: vec![empty; ring_depth.max(1)].into_boxed_slice(), head: 0, len: 0 }),
            control: Mutex::new(Vec::new()),
            #[cfg(test)]
            pre_lock_reached: AtomicU64::new(0),
            #[cfg(feature = "testing")]
            drain_hook: Mutex::new(None),
        };
        // RS-32: on some platforms `Mutex` boxes its OS primitive at the first
        // lock, so the first `emit` would allocate once. Warm it here, at `prepare`,
        // where RS-33 already sizes the table.
        // ponytail: a spin or lock-free ring would remove the lock entirely; the
        // measured cost is one allocation per Run, so it is not worth the code.
        drop(collector.ring.lock());
        drop(collector.control.lock());
        collector
    }

    /// Adds the hot-path decoders `kinds` registered, a Vocabulary's beside the Kernel's own
    /// (RS-32d). Control path, before the collector is shared.
    pub fn decoding(mut self, kinds: &crate::policy::EventKindRegistry) -> EventCollector {
        for (kind, decoder) in &kinds.decoders {
            if let Some(&index) = self.kind_index.get(kind) {
                self.decoders[index] = Some(*decoder);
            }
        }
        self
    }

    /// The whole counter table, including rows whose count is zero (RS-33, RS-38). It reads
    /// under the ring's and the control queue's locks, so every row's count agrees with the
    /// bodies queued at that instant (RS-33). `omitted` is 0: the bound's tally is in the Run's
    /// snapshot, not here.
    pub fn counters(&self) -> Vec<CounterRow> {
        // The locks are held for the read only: the rows' strings are cloned after they are released.
        let tallies = {
            let ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
            let control = self.control.lock().unwrap_or_else(|e| e.into_inner());
            self.tallies(&ring, &control)
        };
        self.rows(&tallies, |_| 0)
    }

    /// The tallies as Manifest rows; `omitted` is the bound's, which only a snapshot can read
    /// (`counters()` has no bound and reports 0).
    pub(crate) fn rows(&self, tallies: &[RowTally], omitted: impl Fn(usize) -> u64) -> Vec<CounterRow> {
        tallies
            .iter()
            .zip(&self.pairs)
            .enumerate()
            .map(|(row, (t, (s, k)))| CounterRow { source: self.sources[*s].clone(), kind: self.kinds[*k].clone(), count: t.count, dropped: t.dropped, omitted: omitted(row) })
            .collect()
    }

    /// Every row's `(count, dropped)`. The two guards are the proof that the emitters are shut
    /// out: a read without the locks does not compile.
    fn tallies(&self, _ring: &Ring, _control: &[Queued]) -> Vec<RowTally> {
        self.counts.iter().zip(&self.dropped_by_row).map(|(c, d)| RowTally { count: c.load(Ordering::Relaxed), dropped: d.load(Ordering::Relaxed) }).collect()
    }

    /// The strongest pending reaction when the hot path dropped a stopping body.
    /// An `abort` takes precedence over `stop`, regardless of kind-table order.
    /// Without this a `DEVICE_LOST` arriving during an event storm would be
    /// discarded and the Run would continue on a device that is gone (RS-36). A
    /// queued body raises no flag: it is reacted to when it is drained (KC-31).
    pub fn escalation(&self) -> Option<(EventKind, Reaction)> {
        self.escalate
            .iter()
            .enumerate()
            .filter_map(|(i, f)| match f.load(Ordering::Relaxed) {
                1 => Some((self.kinds[i].clone(), Reaction::Stop)),
                2 => Some((self.kinds[i].clone(), Reaction::Abort)),
                _ => None,
            })
            .max_by_key(|(_, reaction)| *reaction == Reaction::Abort)
    }

    /// The reaction to one emission: the kind's Policy entry when it has one, and
    /// otherwise RS-29's severity-derived default. An unregistered kind carries no
    /// declared severity, so only the event itself can supply it (RS-26, RS-29).
    fn reaction(&self, kind: usize, severity: Severity) -> Reaction {
        self.reactions.get(kind).copied().flatten().unwrap_or_else(|| Policy::by_severity(severity))
    }

    /// Raises the escalation flag when the reaction is `stop` or `abort`, for a body the
    /// full ring drops (RS-36); a refusal the dispatch freeze caused raises none (NX-6).
    fn escalate(&self, kind: usize, severity: Severity, payload: &[u8]) {
        if is_frozen_dispatch_refusal(self.kinds[kind].as_str(), payload) {
            return;
        }
        let code = match self.reaction(kind, severity) {
            Reaction::Stop => 1,
            Reaction::Abort => 2,
            _ => return,
        };
        if let Some(flag) = self.escalate.get(kind) {
            flag.fetch_max(code, Ordering::Relaxed);
        }
    }

    /// Drains the ring at `at`. Returns the delivered bodies followed by one
    /// `EVENTS_DROPPED` per kind that dropped since the last drain, carrying the
    /// delta rather than a running total, stamped `at` with source `kernel`.
    ///
    /// Those are produced on the control path and never enter the ring: an
    /// `EVENTS_DROPPED` that could itself be dropped would break, under load and
    /// non-deterministically, the very invariant it exists to preserve.
    ///
    /// Rule: RS-34, RS-35.
    pub fn drain(&self, at: TimePoint) -> Vec<Event> {
        self.drain_tagged(at).bodies.into_iter().map(|t| t.event).collect()
    }

    /// [`drain`](Self::drain) with each body's counter row and answer tag, which the delivery
    /// bound decides on (RS-34a, RS-34b), and the escalation the same instant held.
    ///
    /// The ring's bodies, the drops since the last drain and the escalation flags are taken under
    /// one hold of the ring's lock: a drop or a flag that a later emission adds belongs to a later
    /// drain, which also takes the bodies queued before it, so a stopping body queued first reacts
    /// before the stop of a drop that followed it (RS-36, KC-31).
    pub(crate) fn drain_tagged(&self, at: TimePoint) -> Taken {
        // Each lock is held only for the copy, so an emitter never waits on the conversion.
        let mut ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        let records = Self::take_records(&mut ring);
        let dropped = self.take_dropped(&ring);
        let escalation = self.escalation();
        drop(ring);
        #[cfg(feature = "testing")]
        self.reach_drain_hook();
        let queued = std::mem::take(&mut *self.control.lock().unwrap_or_else(|e| e.into_inner()));
        Taken { bodies: self.tag(at, records, queued, dropped), escalation }
    }

    /// Takes every kind's drops since the last drain. The ring's guard is the proof that the emitters
    /// that add to them are held off.
    fn take_dropped(&self, _ring: &Ring) -> Vec<u64> {
        self.dropped.iter().map(|d| d.swap(0, Ordering::Relaxed)).collect()
    }

    /// Test only: installs the hook an ordinary drain calls after it took the ring's bodies.
    #[cfg(feature = "testing")]
    pub(crate) fn set_drain_hook(&self, hook: std::sync::Arc<dyn Fn() + Send + Sync>) {
        *self.drain_hook.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
    }

    /// The hook is cloned out of its slot first, so a hook that parks never holds the slot's lock.
    #[cfg(feature = "testing")]
    fn reach_drain_hook(&self) {
        let hook = self.drain_hook.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Empties the ring into a vector, in queue order.
    fn take_records(ring: &mut Ring) -> Vec<EventRecord> {
        let n = ring.len;
        let records = (0..n).map(|i| ring.slots[(ring.head + i) % ring.slots.len()]).collect();
        ring.head = 0;
        ring.len = 0;
        records
    }

    /// A hot record's payload as its named object; bytes no decoder reads, or that one panics on, stay, under `undecoded` (RS-32d). A panic let through would lose the bodies already taken from the queues (RS-35).
    fn hot_payload(&self, kind: usize, bytes: &[u8]) -> serde_json::Value {
        let named = self.decoders.get(kind).copied().flatten().and_then(|decode| std::panic::catch_unwind(|| decode(bytes)).ok()?.ok()).filter(serde_json::Value::is_object);
        named.unwrap_or_else(|| serde_json::json!({ "undecoded": bytes }))
    }

    /// The drained bodies as events with their rows and tags, then one `EVENTS_DROPPED` per kind
    /// that dropped since the last drain.
    fn tag(&self, at: TimePoint, records: Vec<EventRecord>, queued: Vec<Queued>, dropped: Vec<u64>) -> Vec<Tagged> {
        let mut out: Vec<Tagged> = records
            .into_iter()
            .map(|r| Tagged {
                row: r.row as usize,
                answer: None,
                event: Event {
                    source: self.sources[self.pairs[r.row as usize].0].clone(),
                    time: r.time,
                    severity: r.severity,
                    kind: self.kinds[r.kind as usize].clone(),
                    payload: self.hot_payload(r.kind as usize, &r.payload[..r.len as usize]),
                },
            })
            .collect();
        out.extend(queued.into_iter().map(|q| Tagged { row: q.row as usize, answer: q.answer.map(|id| (id, q.kind as usize)), event: q.event }));
        let dropped_kind = EventKind(EventKind::EVENTS_DROPPED.to_owned());
        for (i, count) in dropped.into_iter().enumerate() {
            if count > 0 {
                // RS-35's invariant is stated "for every kind", so the meta-event is
                // counted like any other body it is delivered beside (RS-33, RS-38).
                let source = EventSource::Kernel {};
                let handle = self.mint(self.scope, &source, &dropped_kind);
                self.counts[handle.row as usize].fetch_add(1, Ordering::Relaxed);
                out.push(Tagged {
                    row: handle.row as usize,
                    answer: None,
                    event: Event {
                        source,
                        time: at,
                        severity: Severity::Warning,
                        kind: dropped_kind.clone(),
                        payload: serde_json::json!({
                            "kind": self.kinds[i].as_str(),
                            "count": count,
                        }),
                    },
                });
            }
        }
        out
    }

    /// The Run's final cut (RS-34a, RS-35): under the ring's and the control queue's locks it
    /// drains, lets `admit` decide the drained bodies on `bound` (which may count notices), seals
    /// `bound` so a later drain admits nothing, and reads every row's `(count, dropped)`. A
    /// row's count, its queued bodies and its drops are then one instant's: `held` runs under
    /// the locks, before the drain, and is a no-op here.
    ///
    /// `admit` runs under both locks, so it must not call a Module, `emit*`, `counters()`,
    /// `drain*`, `snapshot` or the clock (a std `Mutex` is not re-entrant), and the drained
    /// bodies are converted and admitted under the ring's lock, which stalls a hot emitter once
    /// per Run. The identity of the two Kernel rows (`EVENTS_DROPPED`, `EVENTS_OMITTED`) and the
    /// seal assume one consumer: the one that holds the coordinator's `delivered` lock.
    pub(crate) fn snapshot(&self, at: TimePoint, bound: &mut DeliveryBound, admit: &mut dyn FnMut(&mut DeliveryBound, Taken)) -> Vec<RowTally> {
        self.snapshot_inner(at, bound, &mut || {}, admit)
    }

    /// [`snapshot`](Self::snapshot) with a hook that runs under the locks, before the drain.
    #[cfg(test)]
    fn snapshot_with(&self, at: TimePoint, bound: &mut DeliveryBound, held: &mut dyn FnMut(), admit: &mut dyn FnMut(&mut DeliveryBound, Taken)) -> Vec<RowTally> {
        self.snapshot_inner(at, bound, held, admit)
    }

    fn snapshot_inner(&self, at: TimePoint, bound: &mut DeliveryBound, held: &mut dyn FnMut(), admit: &mut dyn FnMut(&mut DeliveryBound, Taken)) -> Vec<RowTally> {
        let mut ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        let mut control = self.control.lock().unwrap_or_else(|e| e.into_inner());
        held();
        let records = Self::take_records(&mut ring);
        let dropped = self.take_dropped(&ring);
        let taken = Taken { bodies: self.tag(at, records, std::mem::take(&mut *control), dropped), escalation: self.escalation() };
        admit(bound, taken);
        bound.seal();
        self.tallies(&ring, &control)
    }

    /// Test only: how many bodies the ring and the control queue hold.
    #[cfg(feature = "testing")]
    pub(crate) fn queued(&self) -> usize {
        let ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        let control = self.control.lock().unwrap_or_else(|e| e.into_inner());
        ring.len + control.len()
    }

    /// A `DeliveryBound` of `limit` bodies per row, sized to this collector's counter table and
    /// exempting its `EVENTS_OMITTED` row.
    pub(crate) fn bound(&self, limit: u64) -> DeliveryBound {
        DeliveryBound::new(limit, self.pairs.len(), self.omitted_row)
    }

    /// The `EVENTS_OMITTED` body for `row`'s first omission, stamped `time` (the omitted body's),
    /// counted on its own row (RS-34a). It names the row's `(source, kind)`, so the fallback row
    /// is named as such, not by the kind written in the omitted body.
    pub(crate) fn omitted_notice(&self, row: usize, time: TimePoint) -> Tagged {
        let (source, kind) = self.pairs[row];
        self.counts[self.omitted_row].fetch_add(1, Ordering::Relaxed);
        Tagged {
            row: self.omitted_row,
            answer: None,
            event: Event {
                source: EventSource::Kernel {},
                time,
                severity: Severity::Warning,
                kind: EventKind(EventKind::EVENTS_OMITTED.to_owned()),
                payload: serde_json::json!({ "source": self.sources[source], "kind": self.kinds[kind].as_str() }),
            },
        }
    }

    /// Whether `handle` names this sink's counter table and was minted for `scope`,
    /// in constant time. A handle's fields are private and [`mint`](Self::mint) is
    /// their only constructor, so what a Module can still do is hold one another Run
    /// or another view minted; that is refused here, where it enters, rather than
    /// counted or panicked on (RS-32, MA-9; pre-freeze item 3).
    fn check_handle(&self, scope: u64, handle: EventHandle) -> Result<&AtomicU64, RunError> {
        if handle.scope != scope || handle.kind as usize >= self.kinds.len() || handle.row as usize >= self.counts.len() {
            return Err(RunError::ForeignEventHandle);
        }
        Ok(&self.counts[handle.row as usize])
    }

    /// Mints a handle for `(source, kind)` under `scope`. Control path only, so the hot
    /// path resolves no strings (RS-32, RS-33). An unforeseen pair merges into the
    /// fallback row, which is reported as such.
    fn mint(&self, scope: u64, source: &EventSource, kind: &EventKind) -> EventHandle {
        let si = self.source_index.get(source).copied();
        let ki = self.kind_index.get(kind).copied();
        let fallback_row = (self.pairs.len() - 1) as u32;
        match (si, ki) {
            (Some(s), Some(k)) => match self.index.get(&(s, k)) {
                Some(row) => EventHandle { scope, row: *row as u32, kind: k as u32 },
                // RS-33: an unforeseen pair merges into the fallback row, which is
                // reported as such.
                None => EventHandle { scope, row: fallback_row, kind: k as u32 },
            },
            // An unforeseen *source* must not cost the kind: RS-36's abort on
            // `DEVICE_LOST` and RS-31's delivered kind both hang off it, and a
            // second or hot-plugged device is an ordinary reason for a source the
            // plan did not foresee.
            (None, Some(k)) => EventHandle { scope, row: fallback_row, kind: k as u32 },
            _ => EventHandle { scope, row: fallback_row, kind: (self.kinds.len() - 1) as u32 },
        }
    }

    /// The hot-path body for `scope`: counts, then queues the body if the ring has
    /// room. Allocates nothing (RS-32, RS-34).
    fn emit_scoped(&self, scope: u64, handle: EventHandle, time: TimePoint, severity: Severity, payload: &[u8]) -> Result<(), RunError> {
        if payload.len() > HOT_PAYLOAD_BYTES {
            return Err(RunError::PayloadTooLarge);
        }
        // A handle from another Run or another view is refused before it counts anything
        // here (item 3). RS-33: counted before the body is queued, so a count is never lost
        // even when the body is, and in the same critical section, so a snapshot sees a count
        // and its body (or drop) together.
        let row = self.check_handle(scope, handle)?;
        #[cfg(test)]
        self.pre_lock_reached.fetch_add(1, Ordering::SeqCst);
        let mut ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        row.fetch_add(1, Ordering::Relaxed);
        if ring.len == ring.slots.len() {
            if let Some(d) = self.dropped.get(handle.kind as usize) {
                d.fetch_add(1, Ordering::Relaxed);
            }
            self.dropped_by_row[handle.row as usize].fetch_add(1, Ordering::Relaxed);
            // RS-36: a stopping body that is dropped still ends the Run, through the
            // escalation flag. A body that is queued raises none: it is reacted to when
            // it is delivered, so the cause is the first stopping event in `delivered`
            // (KC-31), not a flag raised before its body arrives (design-notes §21). The flag
            // is raised under the ring's lock with the drop tallies, so a snapshot that counts
            // the drop also sees the flag.
            self.escalate(handle.kind as usize, severity, payload);
            drop(ring);
            return Ok(());
        }
        let cap = ring.slots.len();
        let at = (ring.head + ring.len) % cap;
        let slot = &mut ring.slots[at];
        slot.row = handle.row;
        slot.kind = handle.kind;
        slot.time = time;
        slot.severity = severity;
        slot.len = payload.len() as u8;
        slot.payload[..payload.len()].copy_from_slice(payload);
        ring.len += 1;
        Ok(())
    }

    /// A root-bound view for one Module's `prepare` (RS-32, RS-33, MA-6; item 3):
    /// the counters, ring and queues stay here, and the view adds this instance's
    /// source root and one scope id of its own.
    pub fn view(self: &Arc<Self>, root: EventSource) -> Arc<dyn EventSink> {
        Arc::new(SinkView { collector: Arc::clone(self), scope: next_scope(), root, members: BTreeSet::new() })
    }

    /// [`view`](Self::view) for an Executor's Island: besides the Island itself it admits the
    /// `component` source of each of `components`, the components the Island places and no
    /// other (RS-32).
    pub fn view_of_island(self: &Arc<Self>, island: IslandId, components: BTreeSet<Ident>) -> Arc<dyn EventSink> {
        Arc::new(SinkView { collector: Arc::clone(self), scope: next_scope(), root: EventSource::Island { island }, members: components })
    }
}

/// One Module's view of the Run's collector (pre-freeze item 3). `resolve` refuses a
/// source outside `root` **before** RS-33's fallback can fold it in: the fallback stays
/// the collector's answer to an unforeseen pair inside the instance's own tree, while
/// another instance's source — or `kernel`/`unforeseen` — is a Module error.
struct SinkView {
    collector: Arc<EventCollector>,
    scope: u64,
    root: EventSource,
    /// The components an Island root places, whose `component` sources it admits (RS-32); empty for every other root.
    members: BTreeSet<Ident>,
}

impl EventSink for SinkView {
    fn resolve(&self, source: &EventSource, kind: &EventKind) -> Result<EventHandle, RunError> {
        self.check(source)?;
        Ok(self.collector.mint(self.scope, source, kind))
    }

    fn emit(&self, handle: EventHandle, time: TimePoint, severity: Severity, payload: &[u8]) -> Result<(), RunError> {
        self.collector.emit_scoped(self.scope, handle, time, severity, payload)
    }

    fn emit_control(&self, event: Event) -> Result<(), RunError> {
        self.check_root(&event)?;
        self.collector.emit_control(event)
    }

    fn emit_answer(&self, action: ActionId, event: Event) -> Result<(), RunError> {
        self.check_root(&event)?;
        self.collector.emit_answer(action, event)
    }

    fn emit_refusal(&self, action: ActionId, event: Event) -> Result<(), RunError> {
        self.check_root(&event)?;
        self.collector.emit_refusal(action, event)
    }
}

impl SinkView {
    /// Root-bound like `resolve` (MA-5, MA-9a): a Module's control event carries its own root
    /// or, for a Provider, a node below it; `kernel` and `unforeseen` are no Module's to name.
    fn check_root(&self, event: &Event) -> Result<(), RunError> {
        self.check(&event.source)
    }

    /// The one admission decision (RS-32): the root covers the source, or an Island root's own
    /// placed component names it.
    fn check(&self, source: &EventSource) -> Result<(), RunError> {
        let own_component = matches!((&self.root, source), (EventSource::Island { island: root }, EventSource::Component { island, component }) if root == island && self.members.contains(component));
        if self.root.covers(source) || own_component {
            return Ok(());
        }
        Err(RunError::EventSourceOutsideRoot { root: self.root.clone(), source: source.clone() })
    }
}

impl EventSink for EventCollector {
    fn resolve(&self, source: &EventSource, kind: &EventKind) -> Result<EventHandle, RunError> {
        // The Kernel's own sink is bound to no root: the Kernel emits from `kernel` and
        // files `DEVICE_LOST` under an instance's root (KC-30, KC-31).
        Ok(self.mint(self.scope, source, kind))
    }

    fn emit(&self, handle: EventHandle, time: TimePoint, severity: Severity, payload: &[u8]) -> Result<(), RunError> {
        self.emit_scoped(self.scope, handle, time, severity, payload)
    }

    fn emit_control(&self, event: Event) -> Result<(), RunError> {
        self.enqueue(None, event)
    }

    fn emit_answer(&self, action: ActionId, event: Event) -> Result<(), RunError> {
        self.enqueue(Some(action), event)
    }

    /// The collector has no configuration: the coordinator's `ActionView` restores before it forwards here.
    fn emit_refusal(&self, action: ActionId, event: Event) -> Result<(), RunError> {
        self.enqueue(Some(action), event)
    }
}

impl EventCollector {
    /// The control path's one enqueue, for an event and for an answer (RS-32, RS-34b): the
    /// count and the body change together under the queue's lock (RS-33).
    fn enqueue(&self, answer: Option<ActionId>, event: Event) -> Result<(), RunError> {
        let handle = self.mint(self.scope, &event.source, &event.kind);
        let row = self.check_handle(self.scope, handle)?;
        #[cfg(test)]
        self.pre_lock_reached.fetch_add(1, Ordering::SeqCst);
        let mut queue = self.control.lock().unwrap_or_else(|e| e.into_inner());
        row.fetch_add(1, Ordering::Relaxed);
        // The control path never drops a body, so it raises no escalation flag (RS-36).
        queue.push(Queued { event, row: handle.row, kind: handle.kind, answer });
        Ok(())
    }
}

// ---------------------------------------------------------------- the Kernel Action set

/// Identifies one Action of the Run, issued by the Run's counter (KC-24): an admitted Action, or a Module's `Abort` (RS-15, RS-16).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct ActionId(pub u64);

/// What a `TxBurst` transmits, by reference: a Run input by its artifact, or a waveform
/// a component generated, whose bytes travel in `Dispatched.waveform` and never in the
/// Action (RS-44, RS-44b). The Kernel writes a generated waveform's `size_bytes` and
/// `hash`; what the submitter wrote there is never read (RS-44b, RS-44c).
///
/// Rule: RS-44b, RS-49.
#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaveformRef {
    /// A Run input: the bytes are in the Run's input store under its hash (RS-44a).
    Input {
        /// The input.
        artifact: InputRef,
    },
    /// A waveform a component generated (RS-44b).
    Generated {
        /// The length of the bytes the Kernel received.
        size_bytes: u64,
        /// Their hash, when the Run's `generated_waveforms` mode hashes (RS-44c).
        hash: Option<ContentHash>,
    },
}

impl From<InputRef> for WaveformRef {
    fn from(artifact: InputRef) -> WaveformRef {
        WaveformRef::Input { artifact }
    }
}

impl WaveformRef {
    /// The hash of the bytes: an input's (it always has one, RS-44a), a generated waveform's when the Kernel computed it (RS-44c).
    pub fn hash(&self) -> Option<&ContentHash> {
        match self {
            WaveformRef::Input { artifact } => Some(&artifact.hash),
            WaveformRef::Generated { hash, .. } => hash.as_ref(),
        }
    }

    /// The length of the bytes in bytes (RS-44a, RS-44b).
    pub fn size_bytes(&self) -> u64 {
        match self {
            WaveformRef::Input { artifact } => artifact.size_bytes,
            WaveformRef::Generated { size_bytes, .. } => *size_bytes,
        }
    }

    /// The bytes a Provider transmits: an input's from the store, a generated waveform's from the
    /// `Dispatched` that carried them. The one place that picks the source (MA-5a, RS-44b).
    pub fn bytes(&self, carried: Option<&GeneratedWaveform>, inputs: &dyn InputStore) -> Option<Arc<[u8]>> {
        match self {
            WaveformRef::Input { artifact } => inputs.get(&artifact.hash),
            WaveformRef::Generated { .. } => carried.map(|waveform| waveform.bytes().clone()),
        }
    }
}

/// The closed Kernel Action set: what a component emits into the real-time path.
/// Adding a member is a breaking change (OV-12d).
///
/// Every timed Action names its instant with an `AbsoluteDeadline`, which Vision
/// §19 defines for exactly this and which TM-15 made a distinct type so that
/// envelope checks have one thing to compare.
///
/// Rule: RS-48, RS-49.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// One transmit burst. Carries no channel list: which channels a burst uses is
    /// the Radio Model's (RS-49, RM-13), and deciding it here would put a radio
    /// field in a Kernel document. A radio burst's `metadata` is empty or
    /// holds only parameters the Radio Model defines (RM-13, RM-14, RM-37, RM-44).
    TxBurst {
        /// The transmit stream (RS-49).
        target: Target,
        /// The samples, by reference; never the bytes (RS-44, RS-44b).
        waveform: WaveformRef,
        /// Whether the waveform repeats (SC-26).
        repeat: bool,
        /// The instant, in the transmit stream's SampleClock (RS-51, SC-23a).
        at: AbsoluteDeadline,
        /// What was asked for, when SC-23a advanced it onto the sample grid (RS-51).
        requested_at: Option<AbsoluteDeadline>,
        /// What to do if the lead is short (SC-27).
        late_policy: LatePolicy,
        /// Namespaced content the Kernel does not interpret (RS-49); a radio
        /// burst carries none (RM-13).
        #[serde(default)]
        metadata: BTreeMap<Key, Value>,
    },
    /// Wake at an instant (RS-49).
    SetTimer {
        /// Whose timer (RS-49).
        target: Target,
        /// When (RS-49).
        at: AbsoluteDeadline,
        /// The caller's token, returned with the wake-up (RS-49).
        token: u64,
    },
    /// Change a declared parameter under its declared update class (RS-52, Vision §27).
    UpdateParameter {
        /// Whose parameter (RS-49).
        target: Target,
        /// Which parameter (SB-2).
        key: Key,
        /// Its new value (SB-4).
        value: Value,
        /// The parameter's declared update class; an undeclared one was rejected at
        /// admission and never arrives (RS-52, RS-17).
        class: UpdateClass,
        /// The instant at or after which the update takes effect under its class.
        /// Absent means the first instant the class permits, which is what a bare
        /// `sdr.rx.gain = 20` asks for (Vision §3). Optional for every class,
        /// including `hardware_timed`: a class cannot make the field mandatory,
        /// because a `set_parameter` Session action may name no time (RS-49, RS-19,
        /// RS-14).
        at: Option<AbsoluteDeadline>,
    },
    /// A Vocabulary-defined verb sent to any target: a radio stream, a peripheral
    /// (RS-49).
    Command {
        /// Whose command (RS-49).
        target: Target,
        /// The namespace of the Vocabulary whose verb this is (RS-49).
        ns: Namespace,
        /// The verb, defined by its Vocabulary (RS-13a).
        verb: Ident,
        /// Its parameters (SB-4).
        #[serde(default)]
        params: BTreeMap<Key, Value>,
        /// When, if it is timed (RS-49).
        at: Option<AbsoluteDeadline>,
    },
    /// Produce an event (RS-31).
    Emit {
        /// Whose event (RS-49).
        target: Target,
        /// The event itself (RS-31).
        event: Event,
    },
    /// With a target it stops that resource; without one it stops the Run. Vision
    /// §3 uses the word for both, so the ambiguity is resolved in the type (RS-50).
    Stop {
        /// The resource, or the Run when absent (RS-50).
        target: Option<Target>,
    },
    /// End the Run immediately (RS-49).
    Abort {
        /// Why, uninterpreted: the Run ends `Stopped { abort { message } }` (RS-3).
        message: String,
    },
}

impl Action {
    /// The number of members, which RS-48 fixes. A test asserts it so that an
    /// eighth cannot be added without the rule being revisited (RS-48).
    pub const MEMBERS: usize = 7;

    /// What an Action addresses; `Abort` addresses the Run (RS-49).
    pub fn target(&self) -> Option<&Target> {
        match self {
            Action::TxBurst { target, .. } | Action::SetTimer { target, .. } | Action::UpdateParameter { target, .. } | Action::Command { target, .. } | Action::Emit { target, .. } => Some(target),
            Action::Stop { target } => target.as_ref(),
            Action::Abort { .. } => None,
        }
    }
}

/// An Action as a Spec schedules it: the Action without its time field, and without
/// a class for an `UpdateParameter` (RS-49a, RS-52).
///
/// A Spec cannot name a `ClockDomainId`, because domains are allocated at `prepare`
/// (SB-16, TM-13a), and every timed Action names one through its
/// `AbsoluteDeadline`. `arm` resolves the entry's `SpecTime` and substitutes it.
/// A parameter change's class is not a time and is not stated here: the target's
/// own declaration holds it, and admission reads it there (KC-24 step 5; pre-freeze
/// item 3). Without the split, `ExperimentSpec.schedule` could hold no timed Action
/// at all, which is the one thing it exists for.
///
/// Rule: RS-49a.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActionTemplate {
    /// The `tx_burst` Action without `at` (RS-49a).
    TxBurst {
        /// The transmit stream.
        target: Target,
        /// The samples, by reference.
        waveform: InputRef,
        /// Whether the waveform repeats.
        repeat: bool,
        /// What to do if the lead is short.
        late_policy: LatePolicy,
        /// Namespaced content.
        #[serde(default)]
        metadata: BTreeMap<Key, Value>,
    },
    /// The `set_timer` Action without `at` (RS-49a).
    SetTimer {
        /// Whose timer.
        target: Target,
        /// The caller's token.
        token: u64,
    },
    /// The `update_parameter` Action without `at`; `arm` substitutes the resolved
    /// deadline, so a scheduled parameter change takes effect at the instant the
    /// Spec named (RS-49a). It states no class: the parameter's declared update
    /// class is read at admission, from the target's own declaration (KC-24 step 5,
    /// RS-52; pre-freeze item 3).
    UpdateParameter {
        /// Whose parameter.
        target: Target,
        /// Which parameter.
        key: Key,
        /// Its new value.
        value: Value,
    },
    /// The `command` Action without `at` (RS-49a).
    Command {
        /// Whose command.
        target: Target,
        /// The namespace of the Vocabulary whose verb this is.
        ns: Namespace,
        /// The verb.
        verb: Ident,
        /// Its parameters.
        #[serde(default)]
        params: BTreeMap<Key, Value>,
    },
    /// The `stop` Action, which carries no time (RS-49a).
    Stop {
        /// The resource, or the Run when absent.
        target: Option<Target>,
    },
}

/// NX-7's refusal of a `Command` or an `Emit` addressed to a component, one text for the schedule's `validate()` refusal and a Session's admission refusal (KC-24 step 3a).
pub(crate) fn component_command_refusal(component: &Ident) -> String {
    format!("NX-7: a component applies no Command or Emit, and {component} is a component")
}

impl ActionTemplate {
    /// What a scheduled Action addresses, which SB-16 requires to be declared by
    /// the Spec itself in its role (RS-49a, SB-16).
    pub fn target(&self) -> Option<&Target> {
        match self {
            ActionTemplate::TxBurst { target, .. } | ActionTemplate::SetTimer { target, .. } | ActionTemplate::UpdateParameter { target, .. } | ActionTemplate::Command { target, .. } => Some(target),
            ActionTemplate::Stop { target } => target.as_ref(),
        }
    }

    /// True when `resolve` needs a deadline; the others ignore it (RS-49a).
    pub fn is_timed(&self) -> bool {
        matches!(self, ActionTemplate::TxBurst { .. } | ActionTemplate::SetTimer { .. } | ActionTemplate::UpdateParameter { .. } | ActionTemplate::Command { .. })
    }
}

/// A parameter change whose update class the Spec's declaration has not been read
/// for yet: the internal form `session::compile` and the timed schedule hand to
/// admission, which fills step 5's class from it and turns it into a finished
/// Action (KC-24 step 5, KC-17, KC-28 step 3). Crate-internal, and in no schema:
/// the Action a Module reads states its class mandatorily (RS-49a, RS-52).
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct PendingUpdate {
    /// Whose parameter (SB-2).
    pub(crate) target: Target,
    /// Which parameter (SB-2).
    pub(crate) key: Key,
    /// Its new value (SB-4).
    pub(crate) value: Value,
    /// When, once `arm` resolved the Spec's time; `None` for a Session
    /// `SetParameter` that names no time (RS-19, RS-49).
    pub(crate) at: Option<AbsoluteDeadline>,
}

/// What one kernel input is at admission's door: a finished Action, or a
/// class-pending parameter change (KC-24 step 5). The one internal form
/// `session::compile`, `resolve_template` and admission share (KC-28 step 3,
/// KC-17; pre-freeze item 3). Crate-internal: no document names it and no schema
/// carries it.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum PendingAction {
    /// A finished Action. Timed when `at` is present; a `Stop` never is (RS-49a).
    Action(Action),
    /// A class-pending parameter change, which step 5 completes.
    Update(PendingUpdate),
}

impl PendingAction {
    /// What admission resolves to a target in its own role (KC-23): the
    /// `ActionTemplate`'s rule for a finished Action, and the request's own target.
    pub(crate) fn target(&self) -> Option<&Target> {
        match self {
            PendingAction::Action(action) => action.target(),
            PendingAction::Update(pending) => Some(&pending.target),
        }
    }
}

/// Substitutes the deadline `arm` resolved, producing what admission takes
/// (RS-49a, SB-43). Private: the class-pending form never leaves the Kernel, and
/// `ActionTemplate` is the only public spelling of a scheduled Action (RS-49a).
pub(crate) fn resolve_template(template: ActionTemplate, at: AbsoluteDeadline) -> PendingAction {
    match template {
        ActionTemplate::TxBurst { target, waveform, repeat, late_policy, metadata } => {
            PendingAction::Action(Action::TxBurst { target, waveform: waveform.into(), repeat, at, requested_at: None, late_policy, metadata })
        }
        ActionTemplate::SetTimer { target, token } => PendingAction::Action(Action::SetTimer { target, at, token }),
        // RS-49a, KC-17: a scheduled parameter change is timed, and its class comes
        // from the Spec's declaration at admission; `Action::UpdateParameter.class`
        // has no value to state here (pre-freeze item 3).
        ActionTemplate::UpdateParameter { target, key, value } => PendingAction::Update(PendingUpdate { target, key, value, at: Some(at) }),
        ActionTemplate::Command { target, ns, verb, params } => PendingAction::Action(Action::Command { target, ns, verb, params, at: Some(at) }),
        ActionTemplate::Stop { target } => PendingAction::Action(Action::Stop { target }),
    }
}

// ---------------------------------------------------------------- tests

/// Unit tests of the template's resolution, which `pre-freeze item 3` moved in-crate:
/// `ActionTemplate::resolve` is no longer public, so an integration test can only read
/// the template's document shape (KC-17, RS-49a).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::LatePolicy;

    fn t(ticks: i64) -> TimePoint {
        TimePoint::new(crate::id::ClockDomainId::HOST_MONOTONIC, ticks)
    }

    fn target() -> Target {
        Target::Resource { resource: Ident::parse("radio").expect("a well-formed Ident"), path: String::new() }
    }

    #[test]
    fn rs_33_duplicate_declared_kinds_resolve_to_the_first_index() {
        // Two declarations of one kind keep the first index. In-crate, because the
        // handle's index is private now (item 3) and no public behaviour distinguishes
        // the second index; the planned pair still shares the one counter row.
        let policy = crate::policy::EventKindRegistry::with_kernel_kinds().compile(&BTreeMap::new()).expect("compiles");
        let source = EventSource::Node { node: crate::id::ResourceId::parse("radio").expect("a node") };
        let kind = EventKind::parse("test.custom").expect("parses");
        let declared_kinds = [kind.clone(), kind.clone()];
        let collector = EventCollector::new(&[(source.clone(), kind.clone())], &declared_kinds, 8, &policy);
        let handle = collector.resolve(&source, &kind).expect("the Kernel's own sink resolves any source");
        assert_eq!(handle.kind, 0, "duplicate kinds use the first declared index");
        collector.emit(handle, t(0), Severity::Info, &[]).expect("emits");
        let row = collector.counters().into_iter().find(|row| row.source == source && row.kind == kind).expect("the planned pair exists");
        assert_eq!(row.count, 1);
    }

    // ---------------------------------------------------------------- the delivery bound (RS-34a, RS-34b)

    /// Rows 0..=2 are ordinary, row 3 is the notice row.
    fn bound(limit: u64) -> DeliveryBound {
        DeliveryBound::new(limit, 4, 3)
    }

    fn ask(bound: &mut DeliveryBound, row: usize, n: usize) -> Vec<Verdict> {
        (0..n).map(|_| bound.admit(row, None, false)).collect()
    }

    const DELIVER: Verdict = Verdict::Deliver;
    const FIRST: Verdict = Verdict::Omit { first: true };
    const LATER: Verdict = Verdict::Omit { first: false };

    #[test]
    fn rs_34a_a_row_delivers_its_first_n_and_omits_the_rest() {
        let mut b = bound(3);
        assert_eq!(ask(&mut b, 0, 5), [DELIVER, DELIVER, DELIVER, FIRST, LATER], "the 4th body is the first omission, the 5th is not");
        assert_eq!(b.omitted(0), 2);
    }

    #[test]
    fn rs_34a_rows_keep_their_own_budgets() {
        // Rows 0 and 1 stand for (a, K) and (b, K); row 2 for (a, K2).
        let mut b = bound(1);
        assert_eq!(ask(&mut b, 0, 10).iter().filter(|v| **v == DELIVER).count(), 1);
        assert_eq!(b.admit(1, None, false), DELIVER, "another source of the same kind has its own budget");
        assert_eq!(b.admit(2, None, false), DELIVER, "another kind of the same source has its own budget");
    }

    #[test]
    fn rs_34b_an_answer_is_delivered_once_per_action_and_kind_and_spares_the_budget() {
        let (a1, a2) = (ActionId(1), ActionId(2));
        let mut b = bound(1);
        b.register(a1);
        b.register(a2);
        assert_eq!(b.admit(0, None, false), DELIVER, "the row is now full");
        assert_eq!(b.admit(0, Some((a1, 7)), false), DELIVER, "an answer past the bound is delivered");
        assert_eq!(b.admit(0, Some((a1, 7)), false), FIRST, "a second answer of the same (Action, kind) is bounded like any body");
        assert_eq!(b.admit(0, Some((a1, 8)), false), DELIVER, "another kind of the same Action has its own slot");
        assert_eq!(b.admit(0, Some((a2, 7)), false), DELIVER, "another Action has its own slot");
        // An answer spends no slot: N = 2, the answer first, then two ordinary bodies.
        let mut b = bound(2);
        b.register(a1);
        assert_eq!(b.admit(0, Some((a1, 7)), false), DELIVER);
        assert_eq!(ask(&mut b, 0, 2), [DELIVER, DELIVER], "the answer used no slot of N");
        assert_eq!(b.admit(0, Some((a1, 7)), false), FIRST, "and (Action, kind) again, with the row full, is bounded: the slot was recorded at the first answer");
    }

    #[test]
    fn rs_34b_an_answer_naming_an_id_that_is_not_answerable_is_bounded() {
        // An id nobody registered stands for a Module-origin id and for an unknown one.
        let mut b = bound(1);
        assert_eq!(b.admit(0, Some((ActionId(9), 7)), false), DELIVER, "the row's one slot");
        assert_eq!(b.admit(0, Some((ActionId(9), 8)), false), FIRST, "no exemption for an id the Session or the schedule did not dispatch");
    }

    #[test]
    fn rs_34b_the_event_that_ends_the_run_is_delivered_past_the_bound() {
        let mut b = bound(3);
        ask(&mut b, 0, 3);
        assert_eq!(b.admit(0, None, true), DELIVER, "the body that ends the Run is delivered past N");
        assert_eq!(b.omitted(0), 0, "and is not an omission");
        assert_eq!(b.admit(0, None, false), FIRST, "the same body without the end is omitted");
        // The cause takes a free slot when its row has one: N = 1, the row empty.
        let mut b = bound(1);
        assert_eq!(b.admit(0, None, true), DELIVER);
        assert_eq!(b.admit(0, None, false), FIRST, "the cause used the row's one slot, so the next ordinary body is omitted");
    }

    #[test]
    fn rs_34a_the_first_omission_of_a_row_is_announced_once_and_the_notice_is_never_omitted() {
        let mut b = bound(1);
        for row in 0..3 {
            assert_eq!(ask(&mut b, row, 3), [DELIVER, FIRST, LATER], "row {row}: one announcement, at its first omission");
        }
        assert_eq!(ask(&mut b, 3, 5), [DELIVER; 5], "the notice row is never omitted, though N = 1");
        assert_eq!(b.omitted(3), 0);
    }

    #[test]
    fn rs_34a_a_sealed_bound_admits_and_counts_nothing() {
        let mut b = bound(2);
        b.register(ActionId(1));
        ask(&mut b, 0, 4);
        let before: Vec<_> = (0..4).map(|r| b.omitted(r)).collect();
        b.seal();
        assert_eq!(b.admit(0, None, false), LATER);
        assert_eq!(b.admit(1, None, true), LATER, "not even the body that ends the Run");
        assert_eq!(b.admit(0, Some((ActionId(1), 7)), false), LATER, "nor an answer");
        assert_eq!(b.admit(3, None, false), LATER, "nor a notice");
        assert_eq!((0..4).map(|r| b.omitted(r)).collect::<Vec<_>>(), before);
    }

    #[test]
    fn rs_34a_the_row_identity_holds_for_any_sequence() {
        // A fixed pseudo-random sequence (an LCG, no `rand`): the tallies are exactly the verdicts
        // issued, and a row's ordinary bodies (no answer tag, not ending the Run) never exceed N.
        let mut b = bound(3);
        b.register(ActionId(1));
        b.register(ActionId(2));
        let (mut delivered, mut omitted, mut ordinary) = ([0u64; 4], [0u64; 4], [0u64; 4]);
        let mut x: u64 = 12345;
        let mut next = |m: u64| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 33) % m
        };
        for _ in 0..500 {
            let row = next(4) as usize;
            let answer = if next(4) == 0 { Some((ActionId([1, 2, 9][next(3) as usize]), next(2) as usize)) } else { None };
            let ends_run = next(16) == 0;
            match b.admit(row, answer, ends_run) {
                Verdict::Deliver => {
                    delivered[row] += 1;
                    ordinary[row] += (answer.is_none() && !ends_run && row != 3) as u64;
                }
                Verdict::Omit { .. } => omitted[row] += 1,
            }
        }
        for row in 0..4 {
            assert_eq!(b.omitted(row), omitted[row], "row {row}: the tally is the verdicts");
            assert!(ordinary[row] <= 3, "row {row}: {} ordinary bodies delivered against N = 3", ordinary[row]);
        }
        assert!(omitted.iter().sum::<u64>() > 0 && delivered.iter().sum::<u64>() > 0, "the sequence exercises both verdicts");
    }

    // ---------------------------------------------------------------- the collector and the bound (RS-33, RS-35)

    fn node(path: &str) -> EventSource {
        EventSource::Node { node: crate::id::ResourceId::parse(path).expect("a node") }
    }

    fn kind(s: &str) -> EventKind {
        EventKind::parse(s).expect("parses")
    }

    fn collector_of(pairs: &[(EventSource, EventKind)], ring: usize) -> EventCollector {
        let policy = crate::policy::EventKindRegistry::with_kernel_kinds().compile(&BTreeMap::new()).expect("compiles");
        EventCollector::new(pairs, &[], ring, &policy)
    }

    fn row_of(c: &EventCollector, source: &EventSource, k: &EventKind) -> usize {
        c.index[&(c.source_index[source], c.kind_index[k])]
    }

    fn control_event(source: &EventSource, k: &EventKind, time: i64, marker: u8) -> Event {
        Event { source: source.clone(), time: t(time), severity: Severity::Info, kind: k.clone(), payload: serde_json::json!([marker]) }
    }

    #[test]
    fn nx_06_only_the_exact_hot_layout_of_a_frozen_dispatch_refusal_takes_no_reaction() {
        // NX-6: the exemption is decided from the body's content, on the exact RS-32c layout: 32 bytes, the check exactly `ezsdr.dispatch` and NUL padding after it, on the refusal kind.
        let refused = EventKind::COMPONENT_ACTION_REFUSED;
        let hot = |check: &str| ComponentActionRefusedPayload { action: 0, violations: 1, check: check.to_owned() }.to_hot();
        assert!(is_frozen_dispatch_refusal(refused, &hot("ezsdr.dispatch")));
        for lookalike in ["ezsdr.dispatch_x", "ezsdr.dispatc", "ezsdr.dispatch.", "ezsdr.input", ""] {
            assert!(!is_frozen_dispatch_refusal(refused, &hot(lookalike)), "{lookalike:?}");
        }
        assert!(!is_frozen_dispatch_refusal(EventKind::COMPONENT_DEADLINE_MISS, &hot("ezsdr.dispatch")), "another kind with the same bytes");
        let exact = hot("ezsdr.dispatch");
        assert!(!is_frozen_dispatch_refusal(refused, &exact[..31]) && !is_frozen_dispatch_refusal(refused, &exact[..14]), "a short body is not the layout `from_hot` reads");
        let mut junk = exact;
        junk[20] = b'x';
        assert!(!is_frozen_dispatch_refusal(refused, &junk), "bytes after the check's NUL are not padding");
        // The control side reads the delivered form through the same predicate: the object, whose check may carry a NUL. A record with bytes after the padding decodes to no object, so it is not exempt, as on a drop.
        let event = |payload: serde_json::Value| Event { source: EventSource::Kernel {}, time: t(0), severity: Severity::Warning, kind: kind(refused), payload };
        assert!(takes_no_reaction(&event(serde_json::json!({ "action": 0, "violations": 1, "check": "ezsdr.dispatch" }))));
        assert!(!takes_no_reaction(&event(serde_json::json!({ "action": 0, "violations": 1, "check": "ezsdr.dispatch\u{0}x" }))));
        assert!(!takes_no_reaction(&event(serde_json::json!(exact.to_vec()))), "a bare array is no delivered body");
        assert!(!takes_no_reaction(&event(serde_json::json!({ "undecoded": junk.to_vec() }))), "bytes after the check's NUL are not exempt when delivered either");
        assert!(ComponentActionRefusedPayload::from_hot(&junk).is_err(), "so the decoder reads no refusal from them");
    }

    #[test]
    fn rs_34a_components_of_one_island_have_rows_of_their_own() {
        // Two budgeted components of one Island: each pair has its own counter row, so each has its own N (RS-34a).
        let island = crate::id::IslandId::local(0);
        let component = |name: &str| EventSource::Component { island, component: Ident::parse(name).expect("an Ident") };
        let miss = kind(EventKind::COMPONENT_DEADLINE_MISS);
        let c = collector_of(&[(component("a"), miss.clone()), (component("b"), miss.clone())], 8);
        let (row_a, row_b) = (row_of(&c, &component("a"), &miss), row_of(&c, &component("b"), &miss));
        assert_ne!(row_a, row_b, "one row per component");
        let mut b = c.bound(3);
        assert_eq!(ask(&mut b, row_a, 8), [DELIVER, DELIVER, DELIVER, FIRST, LATER, LATER, LATER, LATER], "A: three delivered, then one announcement and four more omissions");
        assert_eq!(b.omitted(row_a), 5);
        assert_eq!(b.admit(row_b, None, false), DELIVER, "B's first body is delivered although A's row is full");
        assert_eq!(b.omitted(row_b), 0);
        let notice = c.omitted_notice(row_a, t(7)).event;
        assert_eq!(notice.payload, serde_json::json!({ "source": component("a"), "kind": EventKind::COMPONENT_DEADLINE_MISS }), "the notice names A's row");
    }

    /// How many of the delivered bodies were credited to `row`.
    fn delivered_on(delivered: &[Tagged], row: usize) -> u64 {
        delivered.iter().filter(|body| body.row == row).count() as u64
    }

    /// What the coordinator does with each drained body when nothing ends the Run: the bound
    /// decides; a first omission delivers its notice, which the bound admits as a delivered body.
    fn admit_all(c: &EventCollector, bound: &mut DeliveryBound, taken: Taken, delivered: &mut Vec<Tagged>) {
        for body in taken.bodies {
            match bound.admit(body.row, body.answer, false) {
                Verdict::Deliver => delivered.push(body),
                Verdict::Omit { first: false } => {}
                Verdict::Omit { first: true } => {
                    let notice = c.omitted_notice(body.row, body.event.time);
                    assert_eq!(bound.admit(notice.row, None, false), Verdict::Deliver, "a notice is never omitted");
                    delivered.push(notice);
                }
            }
        }
    }

    #[test]
    fn rs_35_count_equals_delivered_plus_dropped_plus_omitted_per_row() {
        let (a, b_src) = (node("radio"), node("tx"));
        let (k, k2) = (kind("test.custom"), kind("test.other"));
        let c = collector_of(&[(a.clone(), k.clone()), (b_src.clone(), k.clone()), (a.clone(), k2.clone())], 8);
        let (h_a, h_b) = (c.resolve(&a, &k).expect("resolves"), c.resolve(&b_src, &k).expect("resolves"));
        let mut bound = c.bound(3);
        let mut delivered = Vec::new();
        let mut tallies = Vec::new();
        for cycle in 0..5 {
            for _ in 0..20 {
                c.emit(h_b, t(0), Severity::Info, &[]).expect("emits");
            }
            admit_all(&c, &mut bound, c.drain_tagged(t(1)), &mut delivered);
            for _ in 0..100 {
                c.emit(h_a, t(0), Severity::Info, &[]).expect("emits");
            }
            admit_all(&c, &mut bound, c.drain_tagged(t(2)), &mut delivered);
            for m in 0..3 {
                c.emit_control(control_event(&a, &k2, 0, m)).expect("emits");
            }
            if cycle < 4 {
                admit_all(&c, &mut bound, c.drain_tagged(t(3)), &mut delivered);
            } else {
                tallies = c.snapshot(t(3), &mut bound, &mut |b, bodies| admit_all(&c, b, bodies, &mut delivered));
            }
        }
        let rows = [(row_of(&c, &a, &k), (500, 3, 460, 37)), (row_of(&c, &b_src, &k), (100, 3, 60, 37)), (row_of(&c, &a, &k2), (15, 3, 0, 12))];
        for (row, (count, kept, dropped, omitted)) in rows {
            let t = tallies[row];
            assert_eq!((t.count, delivered_on(&delivered, row), t.dropped, bound.omitted(row)), (count, kept, dropped, omitted), "row {row}");
        }
        let kernel = |k: &str| row_of(&c, &EventSource::Kernel {}, &kind(k));
        let (dropped_row, omitted_row) = (kernel(EventKind::EVENTS_DROPPED), kernel(EventKind::EVENTS_OMITTED));
        assert_eq!((tallies[dropped_row].count, delivered_on(&delivered, dropped_row), bound.omitted(dropped_row)), (10, 3, 7), "the EVENTS_DROPPED row is itself bounded");
        assert_eq!(
            (tallies[omitted_row].count, delivered_on(&delivered, omitted_row), bound.omitted(omitted_row)),
            (4, 4, 0),
            "one notice per overflowing row, and the notice row is counted and never omitted"
        );
        for (row, tally) in tallies.iter().enumerate() {
            assert_eq!(tally.count, delivered_on(&delivered, row) + tally.dropped + bound.omitted(row), "row {row}: count = delivered + dropped + omitted");
        }
        assert_eq!(delivered.len() as u64, (0..tallies.len()).map(|r| delivered_on(&delivered, r)).sum::<u64>(), "every delivered body is credited to exactly one row");
    }

    #[test]
    fn rs_35_a_notice_made_while_the_snapshot_admits_is_in_the_snapshot_s_tallies() {
        // The snapshot's own drain reports a ring drop (EVENTS_DROPPED) and its admission makes a
        // notice: both are counted on rows the emitters never touch, so the tallies must be read
        // after them, and the bound is sealed behind the snapshot.
        let a = node("radio");
        let k = kind("test.custom");
        let c = collector_of(&[(a.clone(), k.clone())], 8);
        let (row, h) = (row_of(&c, &a, &k), c.resolve(&a, &k).expect("resolves"));
        for _ in 0..10 {
            c.emit(h, t(0), Severity::Info, &[]).expect("emits");
        }
        let mut bound = c.bound(3);
        let mut delivered = Vec::new();
        let tallies = c.snapshot(t(1), &mut bound, &mut |b, bodies| admit_all(&c, b, bodies, &mut delivered));
        let (dropped_row, notice_row) = (row_of(&c, &EventSource::Kernel {}, &kind(EventKind::EVENTS_DROPPED)), row_of(&c, &EventSource::Kernel {}, &kind(EventKind::EVENTS_OMITTED)));
        assert_eq!((tallies[row].count, tallies[row].dropped, delivered_on(&delivered, row), bound.omitted(row)), (10, 2, 3, 5));
        assert_eq!((tallies[dropped_row].count, tallies[notice_row].count), (1, 1), "the drop report made by the snapshot's drain and the notice made by its admission are in the tallies");
        for (r, tally) in tallies.iter().enumerate() {
            assert_eq!(tally.count, delivered_on(&delivered, r) + tally.dropped + bound.omitted(r), "row {r}: count = delivered + dropped + omitted");
        }
        assert_eq!(bound.admit(row, None, true), LATER, "the snapshot sealed the bound: a later drain admits nothing");
    }

    #[test]
    fn rs_34a_the_notice_names_the_row_and_takes_the_omitted_bodys_time() {
        let a = node("radio");
        let k = kind("test.custom");
        let c = collector_of(&[(a.clone(), k.clone())], 8);
        let notice = c.omitted_notice(row_of(&c, &a, &k), t(42));
        assert_eq!((notice.event.source.clone(), notice.event.severity, notice.event.kind.as_str(), notice.event.time), (EventSource::Kernel {}, Severity::Warning, EventKind::EVENTS_OMITTED, t(42)));
        assert_eq!(notice.event.payload, serde_json::json!({ "source": a, "kind": "test.custom" }));
        assert_eq!(notice.row, row_of(&c, &EventSource::Kernel {}, &kind(EventKind::EVENTS_OMITTED)));
        assert_eq!(c.counters()[notice.row].count, 1, "the notice is counted on its own row");
        // The fallback row is named as the fallback, not by the kind written in the omitted body.
        let fallback = c.pairs.len() - 1;
        let named = c.omitted_notice(fallback, t(0));
        assert_eq!(named.event.payload, serde_json::json!({ "source": EventSource::Unforeseen {}, "kind": EventKind::UNFORESEEN }));
    }

    #[test]
    fn rs_34a_every_collector_plans_the_notice_row() {
        let c = collector_of(&[], 8);
        let row = c.counters().into_iter().find(|row| row.source == EventSource::Kernel {} && row.kind.as_str() == EventKind::EVENTS_OMITTED).expect("the notice row exists with no planned pair");
        assert_eq!(row.count, 0);
        assert!(EventKind::kernel_kinds().iter().any(|k| k.as_str() == EventKind::EVENTS_OMITTED), "the Kernel's kind list holds the sixth kind");
    }

    /// Spawns `emit` on a scoped thread inside the snapshot's `held` hook and waits until the emitter
    /// is at its lock (bounded: an infrastructure timeout only, which a correct collector never
    /// meets; a mutant that counts before the lock meets it never either).
    fn cut_by_snapshot(c: &EventCollector, emit: impl FnOnce() + Send, row: usize) -> (RowTally, usize) {
        let mut bound = c.bound(3);
        let mut admitted = 0;
        let tally = std::thread::scope(|scope| {
            let mut emitter = None;
            let mut emit = Some(emit);
            let tallies = c.snapshot_with(
                t(0),
                &mut bound,
                &mut || {
                    emitter = Some(scope.spawn(emit.take().expect("held runs once")));
                    let start = std::time::Instant::now();
                    while c.pre_lock_reached.load(Ordering::SeqCst) < 1 {
                        assert!(start.elapsed() < std::time::Duration::from_secs(10), "EZSDR-INFRA: the emitter never reached its lock");
                        std::thread::yield_now();
                    }
                },
                &mut |_, taken| admitted += taken.bodies.len(),
            );
            emitter.expect("held ran").join().expect("the emitter returns");
            tallies[row]
        });
        (tally, admitted)
    }

    #[test]
    fn rs_34b_a_view_forwards_an_answer_with_its_action_and_a_control_event_without() {
        let a = node("radio");
        let k = kind("test.custom");
        let c = Arc::new(collector_of(&[(a.clone(), k.clone())], 8));
        let view = c.view(a.clone());
        view.emit_answer(ActionId(3), control_event(&a, &k, 0, 1)).expect("emits");
        view.emit_control(control_event(&a, &k, 0, 2)).expect("emits");
        view.emit_refusal(ActionId(4), control_event(&a, &k, 0, 3)).expect("emits");
        let drained = c.drain_tagged(t(1)).bodies;
        assert_eq!(
            drained.iter().map(|b| b.answer).collect::<Vec<_>>(),
            [Some((ActionId(3), c.kind_index[&k])), None, Some((ActionId(4), c.kind_index[&k]))],
            "the view keeps the answer's tag, and tags a control event with none"
        );
    }

    #[test]
    fn rs_35_a_hot_emission_cut_by_the_snapshot_lands_whole_on_one_side() {
        let a = node("radio");
        let k = kind("test.custom");
        let c = collector_of(&[(a.clone(), k.clone())], 8);
        let (row, h) = (row_of(&c, &a, &k), c.resolve(&a, &k).expect("resolves"));
        let (tally, admitted) = cut_by_snapshot(&c, || c.emit(h, t(7), Severity::Info, &[0xA1]).expect("emits"), row);
        assert_eq!((tally.count, admitted), (0, 0), "the snapshot holds the ring's lock: neither the count nor the body is on its side");
        assert_eq!(c.counters()[row].count, 1);
        let late = c.drain_tagged(t(1)).bodies;
        assert_eq!(late.len(), 1, "the body is on the other side of the cut");
        assert_eq!(late[0].event.payload, serde_json::json!({ "undecoded": [0xA1] }));
    }

    #[test]
    fn rs_35_a_control_emission_cut_by_the_snapshot_lands_whole_on_one_side() {
        let a = node("radio");
        let k = kind("test.custom");
        let c = collector_of(&[(a.clone(), k.clone())], 8);
        let row = row_of(&c, &a, &k);
        let (tally, admitted) = cut_by_snapshot(&c, || c.emit_control(control_event(&a, &k, 7, 0xB2)).expect("emits"), row);
        assert_eq!((tally.count, admitted), (0, 0), "the snapshot holds the queue's lock: neither the count nor the body is on its side");
        assert_eq!(c.counters()[row].count, 1);
        let late = c.drain_tagged(t(1)).bodies;
        assert_eq!((late.len(), late[0].answer), (1, None));
        assert_eq!(late[0].event.payload, serde_json::json!([0xB2]));
    }

    #[test]
    fn rs_35_an_answer_cut_by_the_snapshot_lands_whole_on_one_side() {
        // The answer's row (2) and kind index (1) differ, so a tag built from the wrong one is seen.
        let (a, b) = (node("radio"), node("tx"));
        let (k0, k) = (kind("test.custom"), kind("test.other"));
        let c = collector_of(&[(a.clone(), k0.clone()), (b, k0), (a.clone(), k.clone())], 8);
        let row = row_of(&c, &a, &k);
        assert_ne!(row, c.kind_index[&k]);
        let (tally, admitted) = cut_by_snapshot(&c, || c.emit_answer(ActionId(5), control_event(&a, &k, 7, 0xC3)).expect("emits"), row);
        assert_eq!((tally.count, admitted), (0, 0), "the snapshot holds the queue's lock: neither the count nor the answer is on its side");
        assert_eq!(c.counters()[row].count, 1);
        let late = c.drain_tagged(t(1)).bodies;
        assert_eq!(late.len(), 1);
        assert_eq!(late[0].answer, Some((ActionId(5), c.kind_index[&k])), "the answer keeps its tag through the queue");
        assert_eq!(late[0].event.payload, serde_json::json!([0xC3]));
    }

    #[test]
    fn rs_49a_a_scheduled_update_resolves_to_a_class_pending_request() {
        // RS-49a, RS-52 (item 3): a scheduled `UpdateParameter` states no class — the
        // template has no field for one — and `arm` resolves it to the class-pending
        // request that admission completes. `resolve_template` therefore cannot
        // produce a finished `Action::UpdateParameter` for it.
        let template = ActionTemplate::UpdateParameter { target: target(), key: Key::parse("test.gain").expect("a well-formed Key"), value: Value::from(true) };
        assert!(template.is_timed());
        let deadline = AbsoluteDeadline::new(t(555));
        match resolve_template(template, deadline) {
            PendingAction::Update(pending) => {
                assert_eq!(pending.target, target());
                assert_eq!(pending.value, Value::from(true));
                assert_eq!(pending.at, Some(deadline));
            }
            PendingAction::Action(other) => {
                panic!("an UpdateParameter resolves to a class-pending request: {other:?}")
            }
        }
    }

    #[test]
    fn rs_49a_a_timed_template_resolves_with_its_deadline() {
        let deadline = AbsoluteDeadline::new(t(555));
        let template = ActionTemplate::TxBurst {
            target: target(),
            waveform: InputRef {
                id: Ident::parse("wave").expect("a well-formed Ident"),
                kind: crate::spec::Namespace::parse("test.waveform").expect("a Namespace"),
                uri: "memory://wave".to_owned(),
                hash: crate::hash::ContentHash::of_bytes(b"wave"),
                size_bytes: 4,
                channels: None,
                contract: None,
            },
            repeat: false,
            late_policy: LatePolicy::SendAsapAndFlag,
            metadata: BTreeMap::new(),
        };
        match resolve_template(template, deadline) {
            PendingAction::Action(Action::TxBurst { at, requested_at, repeat, .. }) => {
                assert_eq!(at, deadline, "the resolved deadline is substituted");
                assert_eq!(requested_at, None, "a Spec's schedule states the instant; nothing is coerced");
                assert!(!repeat, "every other field survives the substitution");
            }
            other => panic!("a TxBurst template resolves to a TxBurst: {other:?}"),
        }
        let command = ActionTemplate::Command { target: target(), ns: Namespace::parse("test").expect("a Namespace"), verb: Ident::parse("go").expect("an Ident"), params: BTreeMap::new() };
        match resolve_template(command, deadline) {
            PendingAction::Action(Action::Command { ns, at, .. }) => assert_eq!((ns.as_str(), at), ("test", Some(deadline))),
            other => panic!("a Command template resolves to a Command: {other:?}"),
        }
        let untimed = ActionTemplate::Stop { target: None };
        assert!(!untimed.is_timed());
        match resolve_template(untimed, deadline) {
            PendingAction::Action(Action::Stop { target: None }) => {}
            other => panic!("an untimed Stop keeps its shape: {other:?}"),
        }
    }

    #[test]
    fn rs_49_a_command_without_its_namespace_is_refused() {
        // RS-49, RS-49a: `ns` is required, so two Vocabularies' one verb is never guessed apart.
        let doc = serde_json::json!({ "kind": "command", "target": { "kind": "resource", "resource": "radio", "path": "rx/s0" }, "verb": "start_rx", "params": {} });
        for refused in [serde_json::from_value::<Action>(doc.clone()).err(), serde_json::from_value::<ActionTemplate>(doc).err()] {
            let error = refused.expect("a command without `ns` is refused").to_string();
            assert!(error.contains("missing field `ns`"), "{error}");
        }
    }
}
