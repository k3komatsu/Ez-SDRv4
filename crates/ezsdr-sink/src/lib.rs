//! Ez-SDR v4 Sink Vocabulary sink 1.1.0 (design/10-host-data-path.md).
#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::collections::BTreeMap;

use ezsdr_kernel::binding::AdmissionCheckRegistry;
use ezsdr_kernel::event::{EventKind, Severity};
use ezsdr_kernel::module_api::{CompileRule, ModuleError, ModuleRegistry, UpdateClass, VerbDecl, Version, VocabularyDescriptor};
use ezsdr_kernel::policy::{EventKindDecl, EventKindRegistry, Reaction};
use ezsdr_kernel::spec::{CoercionPolicy, Ident, Key, KeyDecl, Namespace, ValueKind};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The Sink Vocabulary id and key prefix (HD-6).
pub const VOCABULARY: &str = "sink";
/// The sample-count key requested by the `capture` verb (HD-6).
pub const CAPTURE_SAMPLES: &str = "sink.capture_samples";
/// The sample-count key requested by the `capture_in_memory` verb (HD-6a).
pub const CAPTURE_IN_MEMORY_SAMPLES: &str = "sink.capture_in_memory_samples";
/// The verb that cancels one queued or recording capture request (HD-6, HD-11).
pub const CANCEL_VERB: &str = "cancel";
/// Whether a `Command` is `sink.cancel` (HD-11): the namespace counts, not the verb alone.
pub fn is_cancel(ns: &Namespace, verb: &Ident) -> bool {
    ns.as_str() == VOCABULARY && verb.as_str() == CANCEL_VERB
}
/// The `cancel` verb's one parameter: the ActionId of the request it cancels (HD-6).
pub const CANCEL_REQUEST: &str = "sink.request";
/// The kind of artifact written by the capture Sink (HD-6).
pub const CAPTURE_ARTIFACT_KIND: &str = "sink.capture";
/// The event kind emitted when a capture request cannot be served (HD-14).
pub const REQUEST_REJECTED: &str = "sink.REQUEST_REJECTED";
/// The event kind emitted when a capture's artifact is recorded (HD-16).
pub const CAPTURE_WRITTEN: &str = "sink.CAPTURE_WRITTEN";

fn sink_namespace() -> Namespace {
    Namespace::parse(VOCABULARY).expect("a valid Vocabulary namespace")
}

/// The event kinds HD-6 declares, which `vocabulary()` and `register()` both carry.
fn event_kinds() -> Vec<EventKindDecl> {
    vec![
        EventKindDecl { kind: EventKind::parse(REQUEST_REJECTED).expect("a valid Sink event kind"), default: Reaction::Continue, severity: Severity::Warning },
        EventKindDecl { kind: EventKind::parse(CAPTURE_WRITTEN).expect("a valid Sink event kind"), default: Reaction::Continue, severity: Severity::Info },
    ]
}

/// Describes the `sink` Vocabulary 1.1.0 (HD-6; Phase 6, VD-1).
pub fn vocabulary() -> VocabularyDescriptor {
    let namespace = sink_namespace();
    VocabularyDescriptor {
        id: namespace.clone(),
        version: Version::new(1, 1, 0),
        prefix: namespace,
        keys: [CAPTURE_SAMPLES, CAPTURE_IN_MEMORY_SAMPLES]
            .into_iter()
            .map(|key| KeyDecl {
                key: Key::parse(key).expect("a valid Sink key"),
                indexed: None,
                kind: ValueKind::Int,
                coercible: false,
                coercion_default: CoercionPolicy::Reject,
                update_class: Some(UpdateClass::BlockBoundary),
            })
            .collect(),
        event_kinds: event_kinds(),
        verbs: [("capture", CAPTURE_SAMPLES), ("capture_in_memory", CAPTURE_IN_MEMORY_SAMPLES)]
            .into_iter()
            .map(|(verb, key)| VerbDecl {
                verb: Ident::parse(verb).expect("a valid Session verb"),
                // RS-14, RS-52 (pre-freeze item 3): the rule names the key only; the
                // update class comes from that key's own declaration at admission.
                compiles_to: CompileRule::UpdateParameter { key: Key::parse(key).expect("a valid Sink key") },
            })
            .chain(std::iter::once(VerbDecl { verb: Ident::parse(CANCEL_VERB).expect("a valid Session verb"), compiles_to: CompileRule::Command {} }))
            .collect(),
        checks: Vec::new(),
    }
}

/// Registers the Vocabulary and its event kinds under owner `sink` (HD-6).
pub fn register(registry: &mut ModuleRegistry, _checks: &mut AdmissionCheckRegistry, kinds: &mut EventKindRegistry) -> Result<(), ModuleError> {
    registry.register_vocabulary(vocabulary())?;
    for decl in event_kinds() {
        kinds.register(Some(sink_namespace()), decl).map_err(|error| ModuleError::rejected(format!("HD-6: {error}")))?;
    }
    Ok(())
}

/// Payload for a rejected capture request or unsupported Action (HD-14).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestRejectedPayload {
    /// The id of the Action it refuses, which the Kernel gave it at dispatch (HD-16,
    /// MA-14).
    pub action: ezsdr_kernel::event::ActionId,
    /// That Action's kind tag (HD-14).
    pub kind: String,
    /// The reason the Sink could not carry out the request (HD-14).
    pub reason: String,
}

/// Payload of `sink.CAPTURE_WRITTEN`: the artifact the Sink just recorded (HD-16).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureWrittenPayload {
    /// The recorded capture, as the Sink's `stop` will return it (HD-16).
    pub artifact: ezsdr_kernel::manifest::ArtifactRef,
    /// The id of the capture request it served; absent for the output's own capture
    /// (HD-16, MA-14).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ezsdr_kernel::event::ActionId>,
}

/// Generates the Sink Vocabulary's committed schemas (HD-14, HD-16).
pub fn document_schemas() -> BTreeMap<&'static str, serde_json::Value> {
    BTreeMap::from([
        ("request_rejected_payload", serde_json::to_value(ezsdr_kernel::schema::generator().into_root_schema_for::<RequestRejectedPayload>()).expect("a generated schema is JSON")),
        ("capture_written_payload", serde_json::to_value(ezsdr_kernel::schema::generator().into_root_schema_for::<CaptureWrittenPayload>()).expect("a generated schema is JSON")),
    ])
}
