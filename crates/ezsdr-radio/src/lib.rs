//! Ez-SDR v4 Radio Model Vocabulary radio 2.0.0 (design/07-radio-model.md).
#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use ezsdr_kernel::binding::{AdmissionCheck, AdmissionCheckRegistry, CheckStage, Violation};
use ezsdr_kernel::event::{ActionId, EventKind, Severity};
use ezsdr_kernel::module_api::{CompileRule, ModuleError, ModuleRegistry, UpdateClass, VerbDecl, Version, VocabularyDescriptor};
use ezsdr_kernel::policy::{EventKindDecl, EventKindRegistry, Reaction};
use ezsdr_kernel::spec::{CoercionPolicy, Ident, Key, KeyDecl, Namespace, Scalar, Value, ValueKind, close};
use ezsdr_kernel::stream::{Direction, LatePolicy};
use ezsdr_kernel::time::{SampleClockHandle, SampleClockRecord};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod channels;
pub mod device;
pub mod measurement;
pub mod records;
pub mod replay;
pub mod rx_link;
pub mod segment;
pub mod staging;
pub mod start_result;
pub mod timeline;
pub mod x3xx;

/// The Radio Model Vocabulary id and key prefix (RM-1).
pub const VOCABULARY: &str = "radio";
/// The radio device resource kind (RM-2).
pub const DEVICE_KIND: &str = "radio.device";
/// The receive stream resource kind (RM-2).
pub const RX_STREAM_KIND: &str = "radio.rx_stream";
/// The transmit stream resource kind (RM-2).
pub const TX_STREAM_KIND: &str = "radio.tx_stream";
/// The RF safety envelope section (RM-19).
pub const RF_ENVELOPE_SECTION: &str = "radio.rf_envelope";
/// The verb that starts a receive stream again after a `Stop` or after a finite segment: a `Command` on
/// `<device>/rx/s<k>` with no params or only `radio.rx.samples` (RM-12, RM-21).
pub const START_RX: &str = "start_rx";
/// Whether a `Command` is `radio.start_rx` (RM-12): the namespace counts, not the verb alone.
pub fn is_start_rx(ns: &Namespace, verb: &Ident) -> bool {
    ns == radio_namespace() && verb.as_str() == START_RX
}
/// The one parameter a `start_rx` may carry: the sample a finite receive segment it
/// begins ends at (RM-12, RM-16).
pub const RX_SAMPLES: &str = "radio.rx.samples";

/// The verb that ends the segment of one `start_rx` and no other: a `Command` on the same `<device>/rx/s<k>` with only `radio.rx.start_action` (RM-46).
pub const STOP_RX: &str = "stop_rx";
/// Whether a `Command` is `radio.stop_rx` (RM-46).
pub fn is_stop_rx(ns: &Namespace, verb: &Ident) -> bool {
    ns == radio_namespace() && verb.as_str() == STOP_RX
}
/// The one parameter of a `stop_rx`: the Action id of the `start_rx` whose segment it ends (RM-46).
pub const RX_START_ACTION: &str = "radio.rx.start_action";
/// RM-46: the refusal of a `stop_rx` whose segment reached its scheduled end.
pub const RAN_TO_ITS_END: &str = "nothing of this start is left to stop: its segment reached its scheduled end (RM-46)";

/// RM-46: the `start_rx` a `stop_rx` names. `timed` says it carries an `at` of its own (RS-19).
pub fn stop_rx_start(params: &BTreeMap<Key, Value>, timed: bool) -> Result<ActionId, String> {
    if timed {
        return Err("stop_rx acts when it is received: send it without an `at` (RM-46)".to_owned());
    }
    match params.iter().next() {
        Some((key, Value::Scalar(Scalar::Int(n)))) if params.len() == 1 && key.as_str() == RX_START_ACTION && *n >= 0 => Ok(ActionId(*n as u64)),
        _ => Err(format!("stop_rx takes one param, {RX_START_ACTION}, the Action id of the start_rx to stop (RM-46)")),
    }
}

/// The member of a receive clock's `radio` annotation that lists its channels' frequencies (RM-45).
const FREQUENCY_HZ: &str = "frequency_hz";

/// RM-45: `handle` with the frequencies in Hz its segment's channels receive at, in block order.
pub fn annotate_rx_clock(handle: SampleClockHandle, frequency_hz: &[f64]) -> SampleClockHandle {
    handle.annotated(radio_namespace().clone(), serde_json::json!({ FREQUENCY_HZ: frequency_hz }))
}

/// RM-45: the frequencies `annotate_rx_clock` gave the clock; `None` for a clock without them.
pub fn rx_clock_frequencies(clock: &SampleClockRecord) -> Option<Vec<f64>> {
    clock.annotations.get(radio_namespace())?.get(FREQUENCY_HZ)?.as_array()?.iter().map(serde_json::Value::as_f64).collect()
}

/// The recorded-sample bounds of a receive Replay radio (RM-12, RM-29): `radio.rx.record_max_samples` and `radio.rx.record_align_samples`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RecordLimits {
    /// Most samples one channel of a receive stream may record.
    pub max_samples: u64,
    /// The record's alignment in samples.
    pub align_samples: u64,
}

/// RM-12: the parameters of a `start_rx`, parsed before the Provider converts its instant:
/// none, or only `radio.rx.samples`, an Int of at least 1 (the bound of the receive segment
/// it begins). Another key is refused first, then a missing value on a receive Replay radio
/// (when `record` is `Some`), then the type and range, the record's maximum and its alignment.
pub fn start_rx_samples(params: &BTreeMap<Key, Value>, record: Option<RecordLimits>) -> Result<Option<i64>, String> {
    if let Some(key) = params.keys().find(|key| key.as_str() != RX_SAMPLES) {
        return Err(format!("RM-12: start_rx takes no param {}", key.as_str()));
    }
    let samples = match params.get(&Key::parse(RX_SAMPLES).expect("a valid Radio Model command parameter")) {
        None if record.is_some() => return Err("RM-12: start_rx on a receive Replay radio needs radio.rx.samples, the samples to record".to_owned()),
        None => return Ok(None),
        Some(Value::Scalar(Scalar::Int(n))) if *n >= 1 => *n,
        Some(_) => return Err("RM-12: start_rx radio.rx.samples must be an Int of at least 1".to_owned()),
    };
    if let Some(record) = record {
        if samples as u64 > record.max_samples {
            return Err(format!(
                "RM-12: start_rx radio.rx.samples {samples} is more than the {} samples the device memory holds per channel of this stream (radio.rx.record_max_samples)",
                record.max_samples
            ));
        }
        if samples as u64 % record.align_samples != 0 {
            return Err(format!("RM-12: start_rx radio.rx.samples {samples} is not a multiple of {} (radio.rx.record_align_samples)", record.align_samples));
        }
    }
    Ok(Some(samples))
}

/// Radio Model keys declared by RM-4.
pub mod keys {
    /// Whether transmit and receive can run simultaneously (RM-4).
    pub const FULL_DUPLEX: &str = "radio.full_duplex";
    /// Whether timed commands execute on device time (RM-4).
    pub const HARDWARE_TIME: &str = "radio.hardware_time";
    /// The rate at which a Replay radio's waveform reaches the device memory, in bytes per second (RM-4, RM-40).
    pub const TX_UPLOAD_BYTES_PER_S: &str = "radio.perf.tx_upload_bytes_per_s";
    /// The fixed part of one upload on a Replay radio, in nanoseconds (RM-4, RM-40).
    pub const TX_UPLOAD_FIXED_NS: &str = "radio.perf.tx_upload_fixed_ns";
    /// The preparation of one Replay booking before its upload, in nanoseconds (RM-4, RM-40).
    pub const TX_PREPARE_NS: &str = "radio.perf.tx_prepare_ns";
    /// The samples a Replay radio still radiates after a Stop beyond `tx_in_flight_ns` (RM-4, RM-40): the one timing key counted in samples.
    pub const TX_STOP_HELD_SAMPLES: &str = "radio.timing.tx_stop_held_samples";
    /// How long before a repeat's start a Replay radio issues the play command, in nanoseconds (RM-4, RM-40).
    pub const TX_ISSUE_LEAD_NS: &str = "radio.timing.tx_issue_lead_ns";
    /// Maximum samples a receive Replay radio records per channel of a stream (RM-4, RM-40).
    pub const RX_RECORD_MAX_SAMPLES: &str = "radio.rx.record_max_samples";
    /// Required sample-count alignment of a receive Replay record (RM-4, RM-40).
    pub const RX_RECORD_ALIGN_SAMPLES: &str = "radio.rx.record_align_samples";
    /// The rate at which a receive Replay radio reads a stream out of device memory, in bytes per second (RM-4, RM-40).
    pub const RX_READOUT_BYTES_PER_S: &str = "radio.perf.rx_readout_bytes_per_s";
    /// The fixed part of one receive Replay readout, in nanoseconds (RM-4, RM-40).
    pub const RX_READOUT_FIXED_NS: &str = "radio.perf.rx_readout_fixed_ns";
    /// Maximum samples in a repeated waveform (RM-4).
    pub const TX_REPEAT_MAX_SAMPLES: &str = "radio.tx.repeat_max_samples";
    /// Required sample-count alignment for repeated waveforms (RM-4).
    pub const TX_REPEAT_ALIGN_SAMPLES: &str = "radio.tx.repeat_align_samples";
    /// Nominal samples per receive block (RM-4).
    pub const RX_BLOCK_LEN: &str = "radio.rx.block_len";
    /// Minimum timed-command lead in nanoseconds (RM-4).
    pub const MIN_TIMED_COMMAND_LEAD_NS: &str = "radio.timing.min_timed_command_lead_ns";
    /// Startup latency in nanoseconds (RM-4).
    pub const STARTUP_LATENCY_NS: &str = "radio.timing.startup_latency_ns";
    /// Receive restart gap after overrun in nanoseconds (RM-4).
    pub const OVERFLOW_RESTART_GAP_NS: &str = "radio.timing.overflow_restart_gap_ns";
    /// Lead from a receive stream's previous cut, and from the instant its Provider is ready
    /// for it, to a new segment's first sample, in nanoseconds (RM-4, RM-25).
    pub const RX_START_LEAD_NS: &str = "radio.timing.rx_start_lead_ns";
    /// Maximum time ahead of the device that transmit samples may be handed over (RM-4, RM-15).
    pub const TX_IN_FLIGHT_NS: &str = "radio.timing.tx_in_flight_ns";
    /// Receive throughput limit in bytes per second (RM-4).
    pub const RX_BYTES_PER_S: &str = "radio.perf.rx_bytes_per_s";
    /// Transmit throughput limit in bytes per second (RM-4).
    pub const TX_BYTES_PER_S: &str = "radio.perf.tx_bytes_per_s";
    /// Wire-format bytes per complex sample (RM-4).
    pub const WIRE_BYTES_PER_SAMPLE: &str = "radio.perf.wire_bytes_per_sample";
    /// The segment a channel key numbers: `c` followed by the channel number (RM-27).
    pub const CHANNEL: &str = "c";
    /// The segment a stream key numbers: `s` followed by the stream number (RM-27).
    pub const STREAM: &str = "s";
    /// The leaves of the channel keys (RM-27).
    pub const CHANNEL_LEAVES: [&str; 7] = ["frequency_hz", "gain_db", "antenna", "stream", "frequency_step_hz", "gain_step_db", "phase_behavior_on_retune"];
    /// The leaf of the stream keys (RM-27).
    pub const STREAM_LEAF: &str = "sample_rate_hz";

    /// The concrete channel key `radio.<direction>.c<n>.<leaf>` (RM-27).
    pub fn channel(direction: &str, n: u32, leaf: &str) -> String {
        format!("radio.{direction}.{CHANNEL}{n}.{leaf}")
    }

    /// The concrete stream key `radio.<direction>.s<k>.sample_rate_hz` (RM-27).
    pub fn stream(direction: &str, k: u32) -> String {
        format!("radio.{direction}.{STREAM}{k}.{STREAM_LEAF}")
    }
}

/// Radio Model event kinds declared by RM-10.
pub mod kinds {
    /// Receive overrun or sequence loss (RM-10).
    pub const RX_OVERFLOW: &str = "radio.RX_OVERFLOW";
    /// Transmit stream underflow (RM-10).
    pub const TX_UNDERFLOW: &str = "radio.TX_UNDERFLOW";
    /// Transmit burst discontinuity (RM-10).
    pub const TX_DISCONTINUITY: &str = "radio.TX_DISCONTINUITY";
    /// Burst target was too close or past (RM-10).
    pub const TIME_ERROR: &str = "radio.TIME_ERROR";
    /// Timed control command arrived with too little lead (RM-10).
    pub const LATE_COMMAND: &str = "radio.LATE_COMMAND";
    /// Receive channels lost alignment (RM-10).
    pub const ALIGNMENT_ERROR: &str = "radio.ALIGNMENT_ERROR";
    /// Device lost its reference clock (RM-10).
    pub const CLOCK_LOST: &str = "radio.CLOCK_LOST";
    /// Provider could not carry out an admitted Action (RM-10).
    pub const COMMAND_REJECTED: &str = "radio.COMMAND_REJECTED";
    /// A receive start's configure left less than the declared command lead before the planned origin (RM-10, RM-25).
    pub const START_LEAD_SHORT: &str = "radio.START_LEAD_SHORT";
    /// Recorded receive samples left unread at the end of a Run (RM-10, RM-40).
    pub const RX_UNREAD: &str = "radio.RX_UNREAD";
    /// What became of a start that asked (RM-10, RM-44).
    pub const START_RESULT: &str = "radio.START_RESULT";
}

/// Why a Provider cancelled an accepted held transmit burst (RM-16).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReason {
    /// A stream or device `Stop` cancelled the burst.
    Stop,
    /// `Provider::stop` cancelled the burst.
    ProviderStop,
    /// Device loss cancelled the burst.
    Loss,
    /// A failed streamer reopen ended the burst's transmit clock (UR-22).
    ClockEnded,
}

/// Whether cancelling a held burst for `reason` emits `radio.COMMAND_REJECTED` (RM-16).
pub const fn cancellation_reports(reason: CancelReason) -> bool {
    matches!(reason, CancelReason::ClockEnded | CancelReason::ProviderStop)
}

/// The reason of a held burst that `Provider::stop` cancelled (RM-16), which `ezsdr.run` shows its caller.
pub const RUN_ENDED: &str = "RM-16: the Run ended before the burst began";

static RADIO_NAMESPACE: OnceLock<Namespace> = OnceLock::new();
static RF_ENVELOPE_NAMESPACE: OnceLock<Namespace> = OnceLock::new();
const CHECK_STAGES: &[CheckStage] = &[CheckStage::Validate, CheckStage::Prepare, CheckStage::Runtime];

fn radio_namespace() -> &'static Namespace {
    RADIO_NAMESPACE.get_or_init(|| Namespace::parse(VOCABULARY).expect("a valid Vocabulary namespace"))
}

fn rf_envelope_namespace() -> &'static Namespace {
    RF_ENVELOPE_NAMESPACE.get_or_init(|| Namespace::parse(RF_ENVELOPE_SECTION).expect("a valid section name"))
}

fn key_decl(name: &str, kind: ValueKind, coercible: bool, coercion_default: CoercionPolicy, update_class: Option<UpdateClass>) -> KeyDecl {
    let mut decl = KeyDecl::new(Key::parse(name).expect("a declared Radio Model key is valid"), kind, coercible, coercion_default, None);
    decl.update_class = update_class;
    decl
}

/// A declaration whose segment at `NUMBERED_SEGMENT` is followed by a number (RM-27,
/// SB-2a).
fn indexed_key_decl(name: &str, kind: ValueKind, coercible: bool, coercion_default: CoercionPolicy, update_class: Option<UpdateClass>) -> KeyDecl {
    let mut decl = KeyDecl::new(Key::parse(name).expect("a declared Radio Model key is valid"), kind, coercible, coercion_default, Some(NUMBERED_SEGMENT));
    decl.update_class = update_class;
    decl
}

/// The position of the numbered segment in every RM-27 channel and stream key.
const NUMBERED_SEGMENT: u8 = 2;

/// RM-4's and RM-27's key declarations together, in RM-1's order: the one table the
/// Vocabulary advertises and, a Provider's reading of a
/// layout configuration key's class comes from.
pub(crate) fn radio_keys() -> Vec<KeyDecl> {
    use CoercionPolicy::{Reject, Warn};
    use ValueKind::{Bool, Int, Num, Str};

    let mut declarations = vec![
        key_decl(keys::FULL_DUPLEX, Bool, false, Reject, None),
        key_decl(keys::HARDWARE_TIME, Bool, false, Reject, None),
        key_decl(keys::TX_REPEAT_MAX_SAMPLES, Int, false, Reject, None),
        key_decl(keys::TX_REPEAT_ALIGN_SAMPLES, Int, false, Reject, None),
        key_decl(keys::RX_BLOCK_LEN, Int, false, Reject, None),
        key_decl(keys::MIN_TIMED_COMMAND_LEAD_NS, Int, false, Reject, None),
        key_decl(keys::STARTUP_LATENCY_NS, Int, false, Reject, None),
        key_decl(keys::OVERFLOW_RESTART_GAP_NS, Int, false, Reject, None),
        key_decl(keys::RX_START_LEAD_NS, Int, false, Reject, None),
        key_decl(keys::TX_IN_FLIGHT_NS, Int, false, Reject, None),
        key_decl(keys::RX_BYTES_PER_S, Int, false, Reject, None),
        key_decl(keys::TX_BYTES_PER_S, Int, false, Reject, None),
        key_decl(keys::WIRE_BYTES_PER_SAMPLE, Int, false, Reject, None),
        key_decl(keys::TX_UPLOAD_BYTES_PER_S, Int, false, Reject, None),
        key_decl(keys::TX_UPLOAD_FIXED_NS, Int, false, Reject, None),
        key_decl(keys::TX_PREPARE_NS, Int, false, Reject, None),
        key_decl(keys::TX_STOP_HELD_SAMPLES, Int, false, Reject, None),
        key_decl(keys::TX_ISSUE_LEAD_NS, Int, false, Reject, None),
        key_decl(keys::RX_RECORD_MAX_SAMPLES, Int, false, Reject, None),
        key_decl(keys::RX_RECORD_ALIGN_SAMPLES, Int, false, Reject, None),
        key_decl(keys::RX_READOUT_BYTES_PER_S, Int, false, Reject, None),
        key_decl(keys::RX_READOUT_FIXED_NS, Int, false, Reject, None),
    ];
    for direction in ["rx", "tx"] {
        // A channel's frequency, gain and antenna change on a stopped stream (RM-21, RM-27
        // `cold`); a stream's rate stays classless.
        let declaration = |word: &str, leaf: &str| format!("radio.{direction}.{word}.{leaf}");
        let cold = Some(UpdateClass::Cold);
        declarations.push(indexed_key_decl(&declaration(keys::CHANNEL, "frequency_hz"), Num, true, Reject, cold));
        declarations.push(indexed_key_decl(&declaration(keys::CHANNEL, "gain_db"), Num, true, Warn, cold));
        declarations.push(indexed_key_decl(&declaration(keys::CHANNEL, "antenna"), Str, false, Reject, cold));
        declarations.push(indexed_key_decl(&declaration(keys::CHANNEL, "stream"), Int, false, Reject, None));
        declarations.push(indexed_key_decl(&declaration(keys::CHANNEL, "frequency_step_hz"), Num, false, Reject, None));
        declarations.push(indexed_key_decl(&declaration(keys::CHANNEL, "gain_step_db"), Num, false, Reject, None));
        declarations.push(indexed_key_decl(&declaration(keys::CHANNEL, "phase_behavior_on_retune"), Str, false, Reject, None));
        declarations.push(indexed_key_decl(&declaration(keys::STREAM, keys::STREAM_LEAF), Num, true, Reject, None));
    }
    declarations
}

fn radio_event_kinds() -> Vec<EventKindDecl> {
    use kinds::*;

    [
        (RX_OVERFLOW, Severity::Warning, Reaction::MarkArtifact),
        (TX_UNDERFLOW, Severity::Warning, Reaction::MarkArtifact),
        (TX_DISCONTINUITY, Severity::Warning, Reaction::MarkArtifact),
        (TIME_ERROR, Severity::Error, Reaction::MarkArtifact),
        (LATE_COMMAND, Severity::Warning, Reaction::MarkArtifact),
        (ALIGNMENT_ERROR, Severity::Error, Reaction::MarkArtifact),
        (CLOCK_LOST, Severity::Fatal, Reaction::Abort),
        (COMMAND_REJECTED, Severity::Error, Reaction::MarkArtifact),
        (START_LEAD_SHORT, Severity::Warning, Reaction::Continue),
        (RX_UNREAD, Severity::Warning, Reaction::MarkArtifact),
        (START_RESULT, Severity::Info, Reaction::Continue),
    ]
    .into_iter()
    .map(|(name, severity, default)| EventKindDecl::new(EventKind::parse(name).expect("a declared radio event kind is valid"), default, severity))
    .collect()
}

/// Describes the Radio Model Vocabulary `radio` 2.0.0 (RM-1).
pub fn vocabulary() -> VocabularyDescriptor {
    let mut vocabulary = VocabularyDescriptor::new(radio_namespace().clone(), Version::new(2, 0, 0), radio_event_kinds());
    vocabulary.keys = radio_keys();
    vocabulary.verbs = vec![
        VerbDecl::new(Ident::parse("start_repeat").expect("a valid Session verb"), CompileRule::TxBurst { repeat: true, late_policy: LatePolicy::SendAsapAndFlag }),
        VerbDecl::new(Ident::parse("send").expect("a valid Session verb"), CompileRule::TxBurst { repeat: false, late_policy: LatePolicy::DropAndFlag }),
        VerbDecl::new(Ident::parse(START_RX).expect("a valid Session verb"), CompileRule::Command {}),
        VerbDecl::new(Ident::parse(STOP_RX).expect("a valid Session verb"), CompileRule::Command {}),
    ];
    vocabulary.checks = vec![rf_envelope_namespace().clone()];
    vocabulary
}

/// `radio.RX_OVERFLOW`'s hot-path decoder (RM-24, RS-32d).
fn decode_rx_overflow(bytes: &[u8]) -> Result<serde_json::Value, String> {
    payloads::RxOverflowPayload::from_hot(bytes).and_then(|payload| serde_json::to_value(payload).map_err(|error| error.to_string()))
}

/// Registers the descriptor, RF-envelope check, event kinds and hot-path decoder in RM-1 order (RM-1).
pub fn register(registry: &mut ModuleRegistry, checks: &mut AdmissionCheckRegistry, kinds: &mut EventKindRegistry) -> Result<(), ModuleError> {
    registry.register_vocabulary(vocabulary())?;
    checks.register(Arc::new(RfEnvelopeCheck));
    for kind in radio_event_kinds() {
        kinds.register(Some(radio_namespace().clone()), kind).map_err(|error| ModuleError::rejected(format!("RM-1: {error}")))?;
    }
    let overflow = EventKind::parse(kinds::RX_OVERFLOW).expect("a declared radio event kind is valid");
    kinds.register_hot_decoder(Some(radio_namespace().clone()), &overflow, decode_rx_overflow).map_err(|error| ModuleError::rejected(format!("RM-1: {error}")))?;
    Ok(())
}

/// RF transmit constraints supplied by a BindingProfile (RM-19). The section and each of its bands is a JSON object.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RfEnvelope {
    /// Inclusive RF bands available at the site (RM-19).
    pub allowed_bands: Vec<Band>,
    /// Optional maximum transmit gain in decibels (RM-19).
    #[serde(default)]
    pub max_gain_db: Option<f64>,
    /// Which transmit channels may transmit: one value for all, or a list whose entry `n` is logical channel `n`'s (RM-19, RM-33).
    /// Absent or null, every channel may; a channel past the end of the list may not, so an empty list enables none.
    #[serde(default)]
    pub tx_enabled: Option<TxEnabled>,
    /// Optional allowed antenna names for receive and transmit (RM-19).
    #[serde(default)]
    pub antenna_ports: Option<Vec<String>>,
}

impl RfEnvelope {
    /// Reads the section `radio.rf_envelope` (RM-19). `serde` also reads a struct from a JSON list of its members, which the schema does not allow (OV-10).
    pub fn read(section: &serde_json::Value) -> Result<RfEnvelope, String> {
        let bands = section.get("allowed_bands").and_then(serde_json::Value::as_array);
        if !section.is_object() || bands.is_some_and(|bands| !bands.iter().all(serde_json::Value::is_object)) {
            return Err("the section and each of its allowed_bands must be a JSON object, as {\"lo_hz\": 2.40e9, \"hi_hz\": 2.48e9}".to_owned());
        }
        serde_json::from_value(section.clone()).map_err(|error| error.to_string())
    }
}

/// One inclusive RF band in hertz (RM-19).
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Band {
    /// Lowest allowed frequency (RM-19).
    pub lo_hz: f64,
    /// Highest allowed frequency (RM-19).
    pub hi_hz: f64,
}

/// Global or per-channel transmit enable state (RM-19).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum TxEnabled {
    /// One setting for every transmit channel (RM-19).
    All(bool),
    /// One setting per channel (RM-19).
    PerChannel(Vec<bool>),
}

/// Enforces the BindingProfile's RF safety envelope (RM-19).
pub struct RfEnvelopeCheck;

impl AdmissionCheck for RfEnvelopeCheck {
    fn section(&self) -> &Namespace {
        rf_envelope_namespace()
    }

    fn stages(&self) -> &[CheckStage] {
        CHECK_STAGES
    }

    fn check(&self, section: &serde_json::Value, effective: &BTreeMap<Ident, BTreeMap<Key, Value>>, proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>, stage: CheckStage) -> Vec<Violation> {
        let envelope: RfEnvelope = match RfEnvelope::read(section) {
            Ok(envelope) => envelope,
            Err(error) => {
                return vec![Violation::new(self.section().clone(), format!("RM-19: the section does not parse: {error}"))];
            }
        };
        if let Some(band) = envelope.allowed_bands.iter().find(|band| band.lo_hz > band.hi_hz) {
            return vec![Violation::new(self.section().clone(), format!("RM-19: band {}..{} has lo_hz > hi_hz", band.lo_hz, band.hi_hz))];
        }

        let fragments: BTreeSet<Ident> = effective.keys().chain(proposed.keys()).cloned().collect();
        let mut violations = Vec::new();
        for fragment in fragments {
            let mut configuration = effective.get(&fragment).cloned().unwrap_or_default();
            if let Some(updates) = proposed.get(&fragment) {
                configuration.extend(updates.clone());
            }
            // `requested` is what was asked (RM-19): at `validate` the configuration is the Spec's request, at `runtime` the Action's value is, and at `prepare` the check sees only what a Module reported, so it records none.
            let asked = match stage {
                CheckStage::Validate => configuration.clone(),
                CheckStage::Prepare => BTreeMap::new(),
                CheckStage::Runtime => proposed.get(&fragment).cloned().unwrap_or_default(),
            };
            check_numbered_configuration(&configuration, &asked, &envelope, &fragment, self, stage == CheckStage::Validate, &mut violations);
        }
        violations
    }
}

/// The concrete RM-27 key `key` spells: a channel's leaf or a stream's rate (RM-27).
/// `rx` is `true` for a receive channel or stream.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Concrete<'a> {
    /// `radio.<direction>.c<n>.<leaf>`.
    Channel {
        /// Whether it is a receive key.
        rx: bool,
        /// The channel number, without a leading zero (RM-27).
        number: u32,
        /// The key's leaf, one of [`keys::CHANNEL_LEAVES`].
        leaf: &'a str,
    },
    /// `radio.<direction>.s<k>.sample_rate_hz`.
    Stream {
        /// Whether it is a receive key.
        rx: bool,
        /// The stream number, without a leading zero (RM-27).
        number: u32,
    },
}

/// The one place the numbered spellings `c<n>` and `s<k>` are read (RM-27): the key `key`
/// names, if it names one. `coerce`, `is_configuration` and `RfEnvelopeCheck` all use it.
pub fn concrete(key: &Key) -> Option<Concrete<'_>> {
    let segments: Vec<&str> = key.as_str().split('.').collect();
    let [prefix, direction, segment, leaf] = <[&str; 4]>::try_from(segments.as_slice()).ok()?;
    if prefix != crate::VOCABULARY {
        return None;
    }
    let rx = match direction {
        "rx" => true,
        "tx" => false,
        _ => return None,
    };
    if let Some(number) = numbered_index(segment, keys::CHANNEL) {
        return keys::CHANNEL_LEAVES.contains(&leaf).then_some(Concrete::Channel { rx, number, leaf });
    }
    if leaf == keys::STREAM_LEAF {
        let number = numbered_index(segment, keys::STREAM)?;
        return Some(Concrete::Stream { rx, number });
    }
    None
}

/// The number `segment` spells after `word` (SB-2a's own spelling of an index): one to
/// nine ASCII digits, and no leading zero.
pub(crate) fn numbered_index(segment: &str, word: &str) -> Option<u32> {
    let digits = segment.strip_prefix(word)?;
    if digits.is_empty() || digits.len() > 9 || (digits.len() > 1 && digits.starts_with('0')) || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// RM-12, RM-13, RM-16: with a layout description (RM-29) an Action may name a stream's
/// node instead of the device: `target` is `<device>/rx/s<k>` or `<device>/tx/s<k>`, its
/// `k` written as SB-2a's index. Returns that stream's direction and number, or `None` for
/// another node. The one place such a target is read.
pub fn stream_target(device: &ezsdr_kernel::id::ResourceId, target: &ezsdr_kernel::id::ResourceId) -> Option<(Direction, u32)> {
    let stream = target.parent()?;
    if stream.parent().as_ref() != Some(device) {
        return None;
    }
    let direction = match stream.segments().last()? {
        "rx" => Direction::Rx,
        "tx" => Direction::Tx,
        _ => return None,
    };
    Some((direction, numbered_index(target.segments().last()?, keys::STREAM)?))
}

/// What an Action's resolved node names (KC-23, RM-12, RM-29): the instance's own node, one
/// of its layout streams, or something else.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Addressed {
    /// The instance's own node, `<device>`.
    Instance,
    /// One of the instance's streams.
    Stream {
        /// Its direction.
        direction: Direction,
        /// Its number.
        k: usize,
    },
    /// A node that is neither.
    Other,
}

/// RM-12, RM-29: what the resolved node `node` of an Action names for `device` — its own
/// node, one of its streams, or another node. `streams` is how many streams a direction has,
/// so that a number the instance does not have is another node.
pub fn addressed(device: &ezsdr_kernel::id::ResourceId, node: Option<&ezsdr_kernel::id::ResourceId>, streams: impl Fn(Direction) -> usize) -> Addressed {
    let Some(node) = node else { return Addressed::Other };
    if node == device {
        return Addressed::Instance;
    }
    if let Some((direction, number)) = stream_target(device, node) {
        let k = number as usize;
        if k < streams(direction) {
            return Addressed::Stream { direction, k };
        }
    }
    Addressed::Other
}

/// RM-21: the refusal of a channel's setting addressed to a stream of the Spec resource `resource`; both Providers call it.
pub fn stream_setting_refusal(resource: &str, addressed: &Addressed) -> Option<String> {
    matches!(addressed, Addressed::Stream { .. }).then(|| format!("RM-21: a channel's setting is addressed to the radio, not to a stream: address it to resource `{resource}` with no stream path"))
}

/// RM-33's per-channel judgement of a configuration that holds RM-27 channel keys.
/// `tolerant` is the `validate` stage (RM-19, SB-6a): a written value within the tolerance of a limit is judged as that limit, since the value `coerce` applies is the grid value it names; `prepare` and `runtime` judge the applied value exactly.
fn check_numbered_configuration(
    configuration: &BTreeMap<Key, Value>,
    asked: &BTreeMap<Key, Value>,
    envelope: &RfEnvelope,
    fragment: &Ident,
    check: &RfEnvelopeCheck,
    tolerant: bool,
    violations: &mut Vec<Violation>,
) {
    let mut channels: BTreeMap<(bool, i64), BTreeMap<&str, &Value>> = BTreeMap::new();
    for (key, value) in configuration {
        if let Some(Concrete::Channel { rx: is_rx, number, leaf }) = concrete(key) {
            channels.entry((is_rx, i64::from(number))).or_default().insert(leaf, value);
        }
    }
    for ((is_rx, number), values) in &channels {
        let (direction, side) = if *is_rx { ("receive", "rx") } else { ("transmit", "tx") };
        let ports = envelope.antenna_ports.is_some();
        // RM-33: what a limit needs and the configuration lacks is not judged as allowed; at `validate` an unwritten key waits for `prepare`.
        let lacks = |leaf: &str, unknown: &str, violations: &mut Vec<Violation>| {
            if !tolerant && !values.contains_key(leaf) {
                push_numbered_violation(
                    violations,
                    check,
                    fragment,
                    &channel_key(*is_rx, *number, leaf),
                    asked,
                    format!("{direction} channel {number}: radio.{side}.c{number}.{leaf} is not in the configuration, so {unknown} is unknown"),
                );
            }
        };
        // A receive channel is limited only by its antenna.
        let limited = !*is_rx || ports;
        let Some(value) = values.get("stream") else {
            if limited {
                lacks("stream", "whether it is in use", violations);
            }
            continue;
        };
        let Some(stream) = value.as_scalar().and_then(integer) else {
            if limited {
                push_numbered_violation(
                    violations,
                    check,
                    fragment,
                    &channel_key(*is_rx, *number, "stream"),
                    asked,
                    format!("{direction} channel {number}: radio.{side}.c{number}.stream is not an integer: {value}"),
                );
            }
            continue;
        };
        if stream < 0 {
            continue;
        }
        if !*is_rx {
            lacks("frequency_hz", "the range it radiates", violations);
            if envelope.max_gain_db.is_some() {
                lacks("gain_db", "its gain", violations);
            }
        }
        if ports {
            lacks("antenna", "its antenna", violations);
        }
        if !*is_rx {
            if let Some(value) = values.get("frequency_hz") {
                let key = channel_key(false, *number, "frequency_hz");
                match numeric(value) {
                    Some(frequency) => {
                        // RM-19: what the channel radiates is its stream's rate wide. At `validate` the configuration holds what the Spec wrote, so an unwritten rate leaves the carrier to judge and `prepare` judges the width.
                        let rate_key = keys::stream("tx", u32::try_from(stream).unwrap_or(u32::MAX));
                        let rate = configuration.get(&Key::parse(&rate_key).expect("a declared Radio Model key is valid"));
                        let refusal = match rate.map(numeric) {
                            Some(Some(rate)) if rate.is_finite() && rate >= 0.0 => judge_range(envelope, *number, frequency, rate, tolerant),
                            Some(_) => {
                                let rate = rate.expect("matched Some");
                                let key = Key::parse(&rate_key).expect("parsed above");
                                push_numbered_violation(violations, check, fragment, &key, asked, format!("{rate_key} is not a number of samples a second that is 0 or more: {rate}"));
                                None
                            }
                            None if tolerant => judge_range(envelope, *number, frequency, 0.0, tolerant),
                            _ => Some(format!("transmit channel {number}: {rate_key} is not in the configuration, so the range it radiates is unknown")),
                        };
                        if let Some(detail) = refusal {
                            push_numbered_violation(violations, check, fragment, &key, asked, detail);
                        }
                    }
                    None => push_numbered_violation(violations, check, fragment, &key, asked, format!("radio.tx.c{number}.frequency_hz is not a number: {value}")),
                }
            }
            if let Some(value) = values.get("gain_db") {
                let key = channel_key(false, *number, "gain_db");
                match numeric(value) {
                    Some(gain) => {
                        if let Some(maximum) = envelope.max_gain_db.filter(|maximum| gain > *maximum && !(tolerant && close(*maximum, gain))) {
                            push_numbered_violation(violations, check, fragment, &key, asked, format!("gain {gain} dB exceeds {maximum}"));
                        }
                    }
                    None => push_numbered_violation(violations, check, fragment, &key, asked, format!("radio.tx.c{number}.gain_db is not a number: {value}")),
                }
            }
            let enabled = match &envelope.tx_enabled {
                None => true,
                Some(TxEnabled::All(enabled)) => *enabled,
                Some(TxEnabled::PerChannel(list)) => usize::try_from(*number).ok().and_then(|index| list.get(index)).copied().unwrap_or(false),
            };
            if !enabled {
                let stream = values.get("stream").expect("a channel judged has a stream");
                push_numbered_violation(violations, check, fragment, &channel_key(false, *number, "stream"), asked, format!("transmit channel c{number} is not enabled (its stream is {stream})"));
            }
        }
        check_channel_antenna(values, asked, envelope, fragment, check, (*is_rx, *number), violations);
    }
}

/// RM-19: `None` when what transmit channel `number` radiates, `frequency ± rate / 2` folded at 0 Hz, lies within one allowed band, bands that touch or overlap being one; else the refusal's detail.
fn judge_range(envelope: &RfEnvelope, number: i64, frequency: f64, rate: f64, tolerant: bool) -> Option<String> {
    let at_most = |a: f64, b: f64| a <= b || tolerant && close(a, b);
    let mut sorted: Vec<(f64, f64)> = envelope.allowed_bands.iter().map(|band| (band.lo_hz, band.hi_hz)).collect();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut bands: Vec<(f64, f64)> = Vec::new();
    for (lo, hi) in sorted {
        match bands.last_mut() {
            Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
            _ => bands.push((lo, hi)),
        }
    }
    let (mut low, mut high) = (frequency - rate / 2.0, frequency + rate / 2.0);
    // A real output radiates |f|: what lies below 0 Hz comes out above it.
    if low < 0.0 {
        (low, high) = if high >= 0.0 { (0.0, high.max(-low)) } else { (-high, -low) };
    }
    if bands.iter().any(|&(lo, hi)| at_most(lo, low) && at_most(high, hi)) {
        return None;
    }
    let allowed = if bands.is_empty() { "nothing".to_owned() } else { bands.iter().map(|&(lo, hi)| span_text(lo, hi)).collect::<Vec<_>>().join(" and ") };
    let carrier = hz_text(frequency);
    let at_rate = if rate > 0.0 { format!(" and {} MS/s", decimal(rate / 1e6)) } else { String::new() };
    // The whole hertz at which the rate fits a band, so that the centre offered fits when typed back; the nearest to what was asked. A band from 0 Hz folds, so any centre down to 0 fits it.
    let nearest = bands
        .iter()
        .filter_map(|&(lo, hi)| {
            let (mut lowest, mut highest) = (if lo <= 0.0 { 0.0 } else { (lo + rate / 2.0).ceil() }, (hi - rate / 2.0).floor());
            if lo > 0.0 && lowest - rate / 2.0 < lo {
                lowest += 1.0;
            }
            if highest + rate / 2.0 > hi {
                highest -= 1.0;
            }
            (lowest <= highest).then_some((lowest, highest))
        })
        .min_by(|a, b| (frequency - frequency.clamp(a.0, a.1)).abs().total_cmp(&(frequency - frequency.clamp(b.0, b.1)).abs()));
    // A lower rate helps only a carrier that lies inside a band already.
    let radiated = frequency.abs();
    let inside = bands.iter().any(|&(lo, hi)| (lo < radiated || lo <= 0.0 && radiated == 0.0) && radiated < hi);
    let remedy = match nearest {
        Some((lowest, highest)) => {
            let centre = if frequency > highest { format!("at most {}", hz_text(highest)) } else { format!("at least {}", hz_text(lowest)) };
            format!("use a centre of {centre}{}", if rate > 0.0 && inside { " or a lower rate" } else { "" })
        }
        None if bands.is_empty() => "add a band".to_owned(),
        None => format!("no allowed band is {} wide: use a lower rate{}", hz_text(rate), if inside { "" } else { " and a centre inside a band" }),
    };
    Some(format!("transmit channel {number} at {carrier}{at_rate} radiates from {}; allowed is {allowed}: {remedy}", span_text(low, high)))
}

/// `value` to nine decimals, without the trailing zeros.
fn decimal(value: f64) -> String {
    format!("{value:.9}").trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// `2.4 GHz`, or `999 MHz` below 1 GHz: how a refusal names a frequency.
pub fn hz_text(hz: f64) -> String {
    if hz.abs() >= 1e9 { format!("{} GHz", decimal(hz / 1e9)) } else { format!("{} MHz", decimal(hz / 1e6)) }
}

/// `2.4 to 2.48 GHz`: the unit of the larger end, written once.
fn span_text(lo: f64, hi: f64) -> String {
    let (scale, unit) = if lo.abs().max(hi.abs()) >= 1e9 { (1e9, "GHz") } else { (1e6, "MHz") };
    format!("{} to {} {unit}", decimal(lo / scale), decimal(hi / scale))
}

/// `channel` is the channel's direction (`true` for receive) and number.
fn check_channel_antenna(
    values: &BTreeMap<&str, &Value>,
    asked: &BTreeMap<Key, Value>,
    envelope: &RfEnvelope,
    fragment: &Ident,
    check: &RfEnvelopeCheck,
    channel: (bool, i64),
    violations: &mut Vec<Violation>,
) {
    let (is_rx, number) = channel;
    let Some(value) = values.get("antenna") else {
        return;
    };
    let key = channel_key(is_rx, number, "antenna");
    let Some(antenna) = value.as_scalar().and_then(text) else {
        push_numbered_violation(violations, check, fragment, &key, asked, format!("radio.{} antenna is not a string: {value}", if is_rx { "rx" } else { "tx" }));
        return;
    };
    if envelope.antenna_ports.as_ref().is_some_and(|ports| !ports.iter().any(|port| port == antenna)) {
        push_numbered_violation(violations, check, fragment, &key, asked, format!("antenna {antenna} is not allowed"));
    }
}

/// The concrete key of a numbered channel (RM-33).
fn channel_key(is_rx: bool, number: i64, leaf: &str) -> Key {
    let direction = if is_rx { "rx" } else { "tx" };
    Key::parse(&keys::channel(direction, u32::try_from(number).expect("a parsed channel number"), leaf)).expect("a declared Radio Model key is valid")
}

fn push_numbered_violation(violations: &mut Vec<Violation>, check: &RfEnvelopeCheck, fragment: &Ident, key: &Key, asked: &BTreeMap<Key, Value>, detail: String) {
    let mut violation = Violation::new(check.section().clone(), format!("RM-19: {fragment}: {detail}"));
    violation.key = Some(key.clone());
    violation.requested = asked.get(key).cloned();
    violations.push(violation);
}

fn numeric(value: &Value) -> Option<f64> {
    value.as_scalar().and_then(|scalar| match scalar {
        Scalar::Int(value) => Some(*value as f64),
        Scalar::Num(value) => Some(value.get()),
        _ => None,
    })
}

fn integer(scalar: &Scalar) -> Option<i64> {
    match scalar {
        Scalar::Int(value) => Some(*value),
        _ => None,
    }
}

fn text(scalar: &Scalar) -> Option<&str> {
    match scalar {
        Scalar::Str(value) => Some(value),
        _ => None,
    }
}

/// Timing values recorded in a radio Provider's Manifest (RM-20).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimingEnvelope {
    /// Minimum lead for a timed command (RM-20). Zero is a radio that needs none.
    pub min_timed_command_lead_ns: i64,
    /// Time from arm to stream start (RM-20).
    pub startup_latency_ns: i64,
    /// The fixed part of the restart bound after an overrun: receiving restarts at the latest this long, plus the
    /// stream's receive wait (one received packet at its rate plus a delivery allowance), after the Provider reads the stream again (RM-17, RM-20).
    pub overflow_restart_gap_ns: i64,
    /// From a receive stream's previous cut, and from the instant its Provider is ready for
    /// it, to a new segment's first sample (RM-20, RM-25).
    pub rx_start_lead_ns: i64,
    /// Maximum time ahead of the device that transmit samples may be handed over (RM-20).
    pub tx_in_flight_ns: i64,
}

/// Throughput values recorded in a radio Provider's Manifest (RM-20). Each limit is on the sum over a direction's streams; a direction that
/// plays or records through the radio's own memory (Replay) is not summed (RM-7, RM-32).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PerformanceEnvelope {
    /// Receive throughput limit in bytes per second (RM-20).
    pub rx_bytes_per_s: i64,
    /// Transmit throughput limit in bytes per second (RM-20).
    pub tx_bytes_per_s: i64,
    /// Wire-format bytes per complex sample (RM-20).
    pub wire_bytes_per_sample: i64,
}

/// The profile and envelopes a radio Provider records in its Manifest (RM-20).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RadioEnvelope {
    /// The exact Provider profile applied (RM-20).
    pub profile: ezsdr_kernel::module_api::ProfileRef,
    /// The timing limits declared by the Provider (RM-20).
    pub timing: TimingEnvelope,
    /// The throughput limits declared by the Provider (RM-20).
    pub performance: PerformanceEnvelope,
    /// The Replay terms (RM-40), written only for a Replay radio; `tx` and `rx` field names are the key names without the `radio.perf.` / `radio.timing.` / `radio.rx.` prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<x3xx::ReplayTerms>,
}

/// Payload documents for Radio Model events (RM-22).
pub mod payloads {
    use ezsdr_kernel::time::TimePoint;
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    /// Whether sample loss came from an overrun or a sequence error (RM-22).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum RxOverflowCause {
        /// The radio had no room for the samples. On a Replay radio: they were not recorded, on every channel, in the radio's memory (RM-40).
        Overrun,
        /// Samples were lost between radio and host. On a Replay radio: they were recorded, and reading them out failed at every try (RM-40).
        Sequence,
    }

    /// Receive-loss event data (RM-22).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct RxOverflowPayload {
        /// The kind of receive loss (RM-22).
        pub cause: RxOverflowCause,
        /// Number of lost samples, on each channel of the stream (RM-22).
        pub lost: u64,
    }

    /// The length of [`RxOverflowPayload`]'s hot-path form (RM-24).
    pub const RX_OVERFLOW_HOT_BYTES: usize = 9;

    /// Receive samples recorded but not delivered at the end of a Run (RM-11, RM-22, RM-40).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct RxUnreadPayload {
        /// Number of recorded samples the Run did not deliver.
        pub lost: u64,
    }

    impl RxOverflowPayload {
        /// The hot-path form: the cause byte (0 overrun, 1 sequence), then `lost` as a
        /// little-endian u64 (RM-24). The Vocabulary owns this layout; the Kernel only queues
        /// the bytes (RS-32a, withdrawn).
        pub fn to_hot(&self) -> [u8; RX_OVERFLOW_HOT_BYTES] {
            let mut out = [0; RX_OVERFLOW_HOT_BYTES];
            out[0] = match self.cause {
                RxOverflowCause::Overrun => 0,
                RxOverflowCause::Sequence => 1,
            };
            out[1..9].copy_from_slice(&self.lost.to_le_bytes());
            out
        }

        /// Reads the hot-path form, refusing another length or an unknown cause (RM-24).
        pub fn from_hot(bytes: &[u8]) -> Result<RxOverflowPayload, String> {
            let bytes: &[u8; RX_OVERFLOW_HOT_BYTES] = bytes.try_into().map_err(|_| format!("RM-24: the hot-path form is {RX_OVERFLOW_HOT_BYTES} bytes, not {}", bytes.len()))?;
            let cause = match bytes[0] {
                0 => RxOverflowCause::Overrun,
                1 => RxOverflowCause::Sequence,
                other => return Err(format!("RM-24: {other} is not a cause")),
            };
            let lost = u64::from_le_bytes(bytes[1..9].try_into().expect("eight bytes"));
            Ok(RxOverflowPayload { cause, lost })
        }

        /// Reads a delivered event's payload, RM-11's object (RM-24, RS-32d).
        pub fn from_payload(payload: &serde_json::Value) -> Result<RxOverflowPayload, String> {
            if !payload.is_object() {
                return Err("RM-24: a payload is an object".to_owned());
            }
            serde_json::from_value(payload.clone()).map_err(|error| format!("RM-24: {error}"))
        }
    }

    /// The single `RX_OVERFLOW` for a block carrying one or more reported losses, `lost` the
    /// part of its jump no earlier event reported (RM-17). A loss of 0 produces none.
    pub fn rx_overflow_payload(reports: &[RxOverflowCause], lost: Option<u64>) -> Option<RxOverflowPayload> {
        let lost = lost.filter(|lost| *lost > 0)?;
        let cause = if reports.contains(&RxOverflowCause::Overrun) {
            RxOverflowCause::Overrun
        } else if reports.contains(&RxOverflowCause::Sequence) {
            RxOverflowCause::Sequence
        } else {
            return None;
        };
        Some(RxOverflowPayload { cause, lost })
    }

    /// Why a radio burst reported a time error (RM-22).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum TimeErrorCause {
        /// The target did not meet the required lead (RM-22).
        Late,
        /// A new timed block followed an unclosed burst (RM-22).
        UnclosedBurst,
    }

    /// What the Provider did about a late burst (RM-22).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum TimeErrorOutcome {
        /// Transmit as soon as possible (RM-22).
        SendAsap,
        /// Drop the burst (RM-22).
        Drop,
        /// Reject a plan-time violation at runtime (RM-22).
        PlanViolation,
        /// Refuse the burst (RM-22).
        Refused,
        /// The Provider handed the burst over in time by its own clock, and the device reported a lateness that the Provider attributes to it. The burst may
        /// not have been transmitted; it may also have been, on some channels or, when its acknowledgement was lost, on all (RM-11, VE-3).
        LateAtDevice,
        /// The repeat was late and the device radiated it anyway, so samples did go out; the Provider stopped it (RM-11).
        LateRadiated,
    }

    /// Why a transmit stream underflowed (RM-11, VE-3).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum TxUnderflowCause {
        /// The device ran out of samples inside a burst because the host was late.
        Starved,
        /// Samples of a burst were lost between host and device.
        Lost,
        /// The device's own memory ran dry (a Replay radio's DRAM), not the host (RM-11).
        Device,
    }

    /// What an underflow did to the transmission, as far as the Provider knows (RM-11).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum TxUnderflowOutcome {
        /// The Provider ended the burst or the repeat here.
        Ended,
        /// The Provider paused the repeat and plans to resume it at `resumes_at`.
        Resumes,
        /// The report ended nothing the Provider can name: samples may be missing, and the transmission may go on.
        Unknown,
    }

    /// `radio.TX_UNDERFLOW` data (RM-11, VE-3).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct TxUnderflowPayload {
        /// Why (RM-11).
        pub cause: TxUnderflowCause,
        /// What became of the transmission (RM-11).
        pub outcome: TxUnderflowOutcome,
        /// The instant the Provider planned the paused repeat to resume at (RM-11, UR-22); present with the outcome `resumes` only. The device can
        /// report the underflow after that instant: the repeat then resumes later, as a `TIME_ERROR` with the outcome `send_asap` tells.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub resumes_at: Option<TimePoint>,
    }

    /// `radio.ALIGNMENT_ERROR` data (RM-11, VE-3).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct AlignmentErrorPayload {
        /// The samples, on every channel of the stream, the misalignment removed (RM-11).
        pub lost: u64,
    }

    /// Which reference a device lost (RM-11, VE-3).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum ClockReference {
        /// The frequency reference (10 MHz).
        Frequency,
    }

    /// `radio.CLOCK_LOST` data (RM-11, VE-3).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct ClockLostPayload {
        /// The reference lost (RM-11).
        pub reference: ClockReference,
    }

    /// Timed burst error data (RM-22).
    #[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct TimeErrorPayload {
        /// Why the time error occurred (RM-22).
        pub cause: TimeErrorCause,
        /// How the Provider handled it (RM-22).
        pub outcome: TimeErrorOutcome,
        /// How late the burst was, in nanoseconds (RM-11, RM-22): by how much its target missed the earliest start the Provider judged it by, which is not
        /// the distance to `starts_at` when another booking pushes the start further; for a repeat that keeps its phase, or a part of one, how much later than asked
        /// or planned it starts; for a lateness the device reported, the report's instant less the start of the target's device burst. Absent when nothing was
        /// measured or computed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub late_by_ns: Option<i64>,
        /// The requested burst target (RM-22).
        pub target: TimePoint,
        /// The instant the Provider plans to resume a repeat at that it paused after a late report (RM-11, UR-22). Absent otherwise.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub resumes_at: Option<TimePoint>,
        /// With the outcome `send_asap`, the start the Provider gave the burst, or the resumed part of a repeat, when it told this (RM-11,
        /// RM-14). A delay of the host can move a burst later still: its burst record holds the start it had. Absent with every other outcome.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub starts_at: Option<TimePoint>,
    }

    /// Timed control-command lateness data (RM-22).
    #[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct LateCommandPayload {
        /// The requested instant (RM-22).
        pub requested: TimePoint,
        /// The instant the Provider gave the start instead of the one asked: the origin it planned, or the restart it commanded (RM-11, RM-25). Absent when it
        /// gave none. It is no evidence that samples came: `START_RESULT` tells that (RM-44).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub applied: Option<TimePoint>,
    }

    /// A receive start whose configure left less than the declared command lead before the planned origin (RM-22, RM-25).
    #[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct StartLeadShortPayload {
        /// The planned origin of the segment, which the start keeps (RM-22).
        pub requested: TimePoint,
        /// The instant the Provider, done with the start's configuration, read the clock to issue the start (RM-22).
        pub configured: TimePoint,
        /// The time left from `configured` to the origin, in whole nanoseconds, rounded toward zero (RM-22).
        pub lead_left_ns: i64,
        /// The declared command lead the start fell short of, in nanoseconds (RM-6, RM-22).
        pub min_lead_ns: i64,
    }

    /// What became of a start that asked (RM-44).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum StartOutcome {
        /// The first samples were taken, or delivered (RM-44).
        Started,
        /// A receive start answered at its receipt; no other answer follows (RM-44).
        Planned,
        /// Refused before it was booked (RM-44).
        Refused,
        /// Booked, and ended with nothing handed over (RM-44).
        NotStarted,
        /// Ended by a failure after which nobody knows whether anything went out (RM-44).
        Uncertain,
    }

    /// `radio.START_RESULT` data (RM-22, RM-44).
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct StartResultPayload {
        /// The start that asked (RM-44).
        pub action: ezsdr_kernel::event::ActionId,
        /// What became of it (RM-44).
        pub outcome: StartOutcome,
        /// On the primary root, rounded up: with `started` always, the first sample's instant; with `planned`, the planned instant, absent when there is
        /// nothing to receive; absent with every other outcome (RM-44).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub at: Option<TimePoint>,
    }

    /// Data for an admitted Action the Provider could not perform (RM-22).
    #[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct CommandRejectedPayload {
        /// The id of the Action refused, whenever the Provider still has it, at receipt or later (RM-11, MA-14). Absent when no one Action is to be named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub action: Option<ezsdr_kernel::event::ActionId>,
        /// The refused Action's `kind` tag, as the Action document spells it, or, when no Action is named, what the Provider
        /// was doing: `tx_burst`, `tx_close`, `tx_reopen` or `tx_report` on a transmit stream, `command`, `start` (a restart) or `stop` on any stream (RM-11).
        pub kind: String,
        /// Why the Provider refused the Action (RM-22).
        pub reason: String,
    }
}

/// Generates the twelve committed Radio Model schemas (RM-20, RM-22).
pub fn document_schemas() -> BTreeMap<&'static str, serde_json::Value> {
    use payloads::{
        AlignmentErrorPayload, ClockLostPayload, CommandRejectedPayload, LateCommandPayload, RxOverflowPayload, RxUnreadPayload, StartLeadShortPayload, StartResultPayload, TimeErrorPayload,
        TxUnderflowPayload,
    };

    fn of<T: JsonSchema>() -> serde_json::Value {
        serde_json::to_value(ezsdr_kernel::schema::generator().into_root_schema_for::<T>()).expect("a generated schema is JSON")
    }
    BTreeMap::from([
        ("rf_envelope", of::<RfEnvelope>()),
        ("envelope", of::<RadioEnvelope>()),
        ("rx_overflow_payload", of::<RxOverflowPayload>()),
        ("rx_unread_payload", of::<RxUnreadPayload>()),
        ("time_error_payload", of::<TimeErrorPayload>()),
        ("late_command_payload", of::<LateCommandPayload>()),
        ("start_lead_short_payload", of::<StartLeadShortPayload>()),
        ("command_rejected_payload", of::<CommandRejectedPayload>()),
        ("tx_underflow_payload", of::<TxUnderflowPayload>()),
        ("alignment_error_payload", of::<AlignmentErrorPayload>()),
        ("clock_lost_payload", of::<ClockLostPayload>()),
        ("start_result_payload", of::<StartResultPayload>()),
    ])
}

#[cfg(test)]
mod tests {
    use super::{CancelReason, RX_SAMPLES, cancellation_reports, start_rx_samples};
    use ezsdr_kernel::spec::{Key, Value};
    use std::collections::BTreeMap;

    #[test]
    fn cancellation_reports_what_the_run_or_its_clock_ended() {
        for (reason, reports) in [(CancelReason::Stop, false), (CancelReason::ProviderStop, true), (CancelReason::Loss, false), (CancelReason::ClockEnded, true)] {
            assert_eq!(cancellation_reports(reason), reports, "{reason:?}");
        }
    }

    #[test]
    fn rx1_start_rx_samples_parses_one_int_of_at_least_1() {
        let key = |name: &str| Key::parse(name).unwrap();
        let sampling = |value: Value| BTreeMap::from([(key(RX_SAMPLES), value)]);
        assert_eq!(start_rx_samples(&BTreeMap::new(), None), Ok(None));
        assert_eq!(start_rx_samples(&sampling(Value::from(1)), None), Ok(Some(1)));
        assert_eq!(start_rx_samples(&sampling(Value::from(i64::MAX)), None), Ok(Some(i64::MAX)));
        for bad in [Value::from(0), Value::from(-1), Value::from(true), Value::num(5.0).unwrap(), Value::from("5".to_owned())] {
            assert_eq!(start_rx_samples(&sampling(bad.clone()), None), Err("RM-12: start_rx radio.rx.samples must be an Int of at least 1".to_owned()), "{bad:?}");
        }
        assert_eq!(start_rx_samples(&BTreeMap::from([(key("radio.now"), Value::from(0))]), None), Err("RM-12: start_rx takes no param radio.now".to_owned()));
        assert_eq!(
            start_rx_samples(&BTreeMap::from([(key("radio.now"), Value::from(0)), (key(RX_SAMPLES), Value::from(0))]), None),
            Err("RM-12: start_rx takes no param radio.now".to_owned()),
            "an unknown key is refused before the value"
        );
    }
}
