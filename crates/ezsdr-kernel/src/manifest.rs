//! The Manifest envelope, `InputRef` and `ArtifactRef` —
//! `04-run-and-session.md` RS-38…RS-47 (Vision §50, §51).

mod marks;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::binding::{AdmissionResult, BindingProfile};
use crate::contract::DataContractId;
use crate::event::{ActionId, CounterRow, Event, EventKind};
use crate::hash::{ContentHash, HashError};
use crate::id::{DataLinkId, RunId};
use crate::module_api::{ExecutionClass, Fidelity, ModuleRef, ProfileRef, Version};
use crate::plan::{ExecutionPlan, PrepareReport};
use crate::policy::Policy;
use crate::run::{CleanupFailure, Termination, TransitionRecord};
use crate::spec::{Coercion, ExperimentSpec, Ident, Namespace, Warning};
use crate::stream::ContinuityMap;
use crate::time::{ClockDomain, ClockRelation, SampleClockRecord, TimePoint};

#[cfg(feature = "testing")]
pub use marks::mark_open_artifacts;
#[cfg(not(feature = "testing"))]
pub(crate) use marks::mark_open_artifacts;

/// A Run input a caller supplies, by reference: what a Spec, a `session_spec`, a
/// `TxBurst` and the Manifest's `inputs` name. A produced artifact's record is
/// [`ArtifactRef`]'s; an input has none, so no document that names one carries it.
///
/// Rule: RS-44, RS-44a.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputRef {
    /// The input's name inside its Run (SB-17).
    pub id: Ident,
    /// Its kind, a namespace.
    pub kind: Namespace,
    /// Where it lives (RS-44).
    pub uri: String,
    /// The hash of its bytes (RS-45): its bytes are found by it (RS-44a, KC-9).
    pub hash: ContentHash,
    /// How big it is (RS-44).
    pub size_bytes: u64,
    /// How many channels its samples interleave; absent when the caller does not say,
    /// or for data that is no waveform (RS-44).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
    /// The contract of its samples (HD-3); absent when the caller does not say (RS-44).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<DataContractId>,
}

impl InputRef {
    /// An input whose channel count and contract the caller does not state (RS-44). The hash is taken as given.
    pub fn new(id: Ident, kind: Namespace, uri: String, hash: ContentHash, size_bytes: u64) -> Self {
        Self { id, kind, uri, hash, size_bytes, channels: None, contract: None }
    }
}

/// Large data is always by reference: a locator, a content hash and a size, never
/// the bytes (RS-44, Vision §50, §51).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArtifactRef {
    /// The artifact's name inside its Run (SB-17).
    pub id: Ident,
    /// Its kind; a Sink Module's namespace (MA-25).
    pub kind: Namespace,
    /// Where it lives (RS-44).
    pub uri: String,
    /// The hash of its bytes (RS-45); absent when its producer computed none (RS-44).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<ContentHash>,
    /// How big it is (RS-44).
    pub size_bytes: u64,
    /// The contract of its samples (HD-3); absent when its producer states none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<DataContractId>,
    /// True when it was still open at cleanup, or the Run aborted (RS-26, RS-44).
    pub partial: bool,
    /// What `mark_artifact` recorded against it (RS-30).
    #[serde(default)]
    pub marks: Vec<ArtifactMark>,
    /// The continuity metadata of SC-30, in SampleClock order. There is more than
    /// one whenever the capture spans a rate change (TM-13c), a same-rate replacement
    /// of a component's output clock (TM-13f) or a channel-count change (SC-30a):
    /// each ends one map and starts the next (RS-40).
    #[serde(default)]
    pub continuity: Vec<ContinuityMap>,
}

impl ArtifactRef {
    /// An artifact with no hash, no contract and no mark (RS-44). `continuity` is required: left empty, a capture with gaps would look like one with no record of them.
    pub fn new(id: Ident, kind: Namespace, uri: String, size_bytes: u64, partial: bool, continuity: Vec<ContinuityMap>) -> Self {
        Self { id, kind, uri, hash: None, size_bytes, contract: None, partial, marks: Vec::new(), continuity }
    }
}

/// One `mark_artifact` reaction recorded against an artifact (RS-30).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArtifactMark {
    /// Which kind triggered it (RS-30).
    pub kind: EventKind,
    /// When (RS-30).
    pub time: TimePoint,
    /// Other events of this kind fell in the artifact and are not listed (RS-30); written only when true, on the artifact's last mark of the kind.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
}

/// The `run` section of the envelope (RS-38).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunSection {
    /// Which Run (RS-1).
    pub id: RunId,
    /// Spec Run or Session (RS-1, RS-12).
    pub kind: RunKind,
    /// The parent Run, for a child (RS-25).
    pub parent: Option<RunId>,
    /// Fixed at binding resolution and never changed during the Run; absent when no
    /// plan was built, since the plan derives it (RS-42).
    pub execution_class: Option<ExecutionClass>,
    /// The weakest value per aspect over the bound Providers (RS-41, MA-42).
    pub fidelity: Fidelity,
    /// Every state transition, with its runtime instant and host UTC time (RS-5).
    pub transitions: Vec<TransitionRecord>,
    /// May be claimed only for the Simulation class with a recorded seed (RS-42).
    pub deterministic: bool,
    /// The child Runs this Session created, in creation order (RS-25a).
    #[serde(default)]
    pub children: Vec<ChildRecord>,
    /// Which code ran, as the runtime that built the Assembly gave it; absent when it gave none (RS-38).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<BuildInfo>,
}

/// The program that ran and the source it was built from (RS-38). The Kernel records it and reads nothing of it.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuildInfo {
    /// The program that ran.
    pub program: String,
    /// The version of the runtime library it runs, which for `ezsdr-server` is its own.
    pub version: String,
    /// The full git commit that library was built from; absent when the build could not read one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Whether that library's sources had local changes; absent with `revision`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<bool>,
}

impl BuildInfo {
    /// The program and the library's version, with no revision (RS-38).
    pub fn new(program: String, version: String) -> BuildInfo {
        BuildInfo { program, version, revision: None, modified: None }
    }
}

/// One child Run a Session created (RS-25a).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChildRecord {
    /// The `RunChild` entry of the parent's action log (RS-15).
    pub seq: u32,
    /// The child's id (RS-1).
    pub run: RunId,
    /// The child's Manifest hash; absent when it could not be sealed (RS-46).
    pub manifest: Option<ContentHash>,
}

/// One DataLink the Run created, with what it dropped; its endpoints are its entry
/// in `plan.links` (RS-38, SC-20).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkRecord {
    /// Which link (SC-19).
    pub link: DataLinkId,
    /// How many blocks it dropped; absent when cleanup never read it (RS-6).
    pub drops: Option<u64>,
}

/// What kind of Run this is (RS-1, RS-12).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum RunKind {
    /// Driven by an explicit ExperimentSpec.
    Spec,
    /// A Session, whose Spec is implicit and hashed like any other (RS-12).
    Session,
}

/// The `spec` section: the Spec as parsed and re-serialised canonically from the parsed
/// document (RS-45), its hash, and the source hash its caller supplied (RS-38).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpecSection {
    /// The hash of the body (RS-45).
    pub hash: ContentHash,
    /// The body itself (RS-38, RS-45).
    pub body: serde_json::Value,
    /// The hash of the code that generated the Spec, as `Assembly.spec_source`
    /// supplied it: opaque, never read by the Kernel, and outside `hash` (SB-14,
    /// RS-38).
    pub source: Option<ContentHash>,
}

impl SpecSection {
    /// The section of a parsed Spec, with the caller's source hash beside the
    /// Spec's own (RS-45, SB-14).
    pub fn of(spec: &ExperimentSpec, source: Option<ContentHash>) -> Result<SpecSection, HashError> {
        let (hash, body) = canonical(spec)?;
        Ok(SpecSection { hash, body, source })
    }
}

/// The `binding` section: the BindingProfile, `environment` included, as parsed and
/// re-serialised canonically from the parsed document (RS-38, RS-45, SB-27).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BindingSection {
    /// The hash of the body (RS-45).
    pub hash: ContentHash,
    /// The body, environment included (SB-27, RS-43).
    pub body: serde_json::Value,
}

impl BindingSection {
    /// The section of a parsed BindingProfile (RS-45).
    pub fn of(profile: &BindingProfile) -> Result<BindingSection, HashError> {
        let (hash, body) = canonical(profile)?;
        Ok(BindingSection { hash, body })
    }
}

/// A parsed document's hash and body: one document has one identity whatever
/// optional members its author spelled (RS-45).
fn canonical<T: Serialize>(doc: &T) -> Result<(ContentHash, serde_json::Value), HashError> {
    let hash = ContentHash::of(doc)?;
    let body = serde_json::to_value(doc).expect("ContentHash::of serialised it");
    Ok((hash, body))
}

/// One Module the Run used (RS-38).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModuleEntry {
    /// Which Module and version (MA-31).
    pub module: ModuleRef,
    /// Its code's hash (RS-45).
    pub impl_hash: Option<ContentHash>,
    /// Its declared profile (Vision §33).
    pub profile: Option<ProfileRef>,
}

/// The `clocks` section (RS-38, TM-13d, TM-18).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClocksSection {
    /// Every registered domain (TM-12).
    #[serde(default)]
    pub domains: Vec<ClockDomain>,
    /// In v4.0 the Run's Authority's relations only: its primary root's to `host.monotonic`
    /// and to `utc`, each with its uncertainty, and none in the Simulation class. A Provider
    /// with its own timekeeper writes that timekeeper's relation in its own section (TM-18, RS-39).
    #[serde(default)]
    pub relations: Vec<ClockRelation>,
    /// One record per SampleClock, in order, per owner (TM-13d).
    #[serde(default)]
    pub sample_clocks: Vec<SampleClockRecord>,
}

/// The `events` section: the complete counter table, including rows whose count is
/// zero, the bodies that were delivered and N (RS-33, RS-34a, RS-38).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventsSection {
    /// Every `(source, kind)` row reachable in the plan (RS-33).
    #[serde(default)]
    pub counters: Vec<CounterRow>,
    /// The bodies that survived the ring and the delivery bound (RS-34, RS-34a).
    #[serde(default)]
    pub delivered: Vec<Event>,
    /// N, the bound on one row's delivered bodies in effect; absent when the Run failed before
    /// its collector was created (RS-34a, RS-38).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 100000))]
    pub delivered_per_source_kind: Option<u64>,
}

impl EventsSection {
    /// What a stored section must satisfy beyond its shape: N lies in `1..=MAX`, and is present exactly when the counter table is (RS-34a, RS-38).
    fn check(&self) -> Result<(), String> {
        let max = crate::binding::MAX_EVENTS_BOUND;
        match (self.delivered_per_source_kind, self.counters.is_empty()) {
            (Some(n), false) if (1..=max).contains(&n) => Ok(()),
            (Some(n), false) => Err(format!("RS-34a: events.delivered_per_source_kind must be an integer in 1..={max}, not {n}")),
            (None, false) => Err("RS-34a: a Manifest with counter rows records N in effect as events.delivered_per_source_kind".to_owned()),
            (Some(_), true) => Err("RS-34a: events.delivered_per_source_kind is recorded only with the counter table".to_owned()),
            (None, true) => Ok(()),
        }
    }
}

/// The `termination` section (RS-3, RS-8a, RS-10).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TerminationSection {
    /// How it ended (RS-3).
    pub reason: Termination,
    /// When, in Run time (RS-5).
    pub at: Option<TimePoint>,
    /// When, in UTC nanoseconds (RS-5).
    pub host_utc_nanos: i64,
    /// Steps that failed or timed out; every step is attempted even when an earlier
    /// one failed (RS-6, RS-8a).
    #[serde(default)]
    pub cleanup_failures: Vec<CleanupFailure>,
    /// Every later end request that escalated the mode, failed or was a Policy
    /// reaction, in request order, beside the first (RS-10, KC-32).
    #[serde(default)]
    pub also: Vec<Termination>,
    /// The admitted Actions RS-6 step 1 discarded before their Module took them, by id
    /// (RS-16): a queued one, or one of the start's batch the end came before dispatching.
    #[serde(default)]
    pub undelivered: Vec<ActionId>,
}

/// The `prepare` section (RS-38, SB-41).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareSection {
    /// One report per fragment, under the fragment the Kernel invoked (SB-41).
    #[serde(default)]
    pub reports: BTreeMap<Ident, PrepareReport>,
}

/// A Kernel envelope with namespaced Module sections. The Kernel writes the
/// envelope; each Module writes its own section; no Provider-specific field ever
/// requires a Kernel change.
///
/// The Vision's §50 listed "random seeds" among the envelope's contents before Step 5;
/// it is not an envelope field here. The Kernel owns no random number generator, so a
/// seed is something the environment declared, and the environment is already recorded
/// under `binding.body` (RS-43).
///
/// Rule: RS-38…RS-47. Vision §50, Finding 19.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Mandatory document version, as on every other Kernel document; this build
    /// supports exactly `{1}` and refuses another (RS-38, SB-47). Vision §10
    /// requires it of the Manifest by name.
    pub version: u32,
    /// Identity, class, fidelity and the transition sequence (RS-38).
    pub run: RunSection,
    /// The resolved event reactions and severities for this Run; absent when the Run
    /// failed before its Policy compiled, as `plan` is absent when it failed before
    /// `plan()` (RS-1, RS-3, RS-26, RS-38).
    pub policy: Option<Policy>,
    /// The Spec as parsed, with its hash (RS-38, RS-45).
    pub spec: SpecSection,
    /// The BindingProfile, environment included (RS-38, SB-27).
    pub binding: BindingSection,
    /// The plan as bound (RS-38).
    pub plan: Option<ExecutionPlan>,
    /// The prepare reports, one per fragment, under the fragment invoked (SB-41).
    #[serde(default)]
    pub prepare: PrepareSection,
    /// What `validate()` matched, rejected and refused (SB-38).
    #[serde(default)]
    pub admission: AdmissionResult,
    /// The schedule entries admission coerced or warned about, by index; absent when there is
    /// none (SB-46, KC-45).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schedule: Vec<ScheduledCoercions>,
    /// The Modules and Vocabulary versions in use (RS-38).
    #[serde(default)]
    pub modules: Vec<ModuleEntry>,
    /// Vocabulary namespace to version (RS-38).
    #[serde(default)]
    pub vocabularies: BTreeMap<Namespace, Version>,
    /// Component name to implementation hash (RS-45).
    #[serde(default)]
    pub components: BTreeMap<Ident, ContentHash>,
    /// Artifacts the Run consumed, by reference; a client waveform is ingested here
    /// before the Action referencing it is admitted (RS-44a).
    #[serde(default)]
    pub inputs: Vec<InputRef>,
    /// What the Run recorded of the waveforms its components generated; always written (RS-44c, KC-45).
    #[serde(default)]
    pub generated_waveforms: GeneratedWaveformsSection,
    /// Domains, relations and SampleClock records (TM-13d, TM-18).
    #[serde(default)]
    pub clocks: ClocksSection,
    /// Counters and delivered bodies (RS-33).
    #[serde(default)]
    pub events: EventsSection,
    /// Every DataLink the Run created, in `plan.links` order (RS-38).
    #[serde(default)]
    pub links: Vec<LinkRecord>,
    /// The Session action log; absent for a Spec Run (RS-15).
    #[serde(default)]
    pub action_log: Vec<crate::session::LogEntry>,
    /// How it ended (RS-3).
    pub termination: TerminationSection,
    /// The artifacts it produced, under the output whose Sink returned them (RS-38).
    #[serde(default)]
    pub artifacts: BTreeMap<Ident, Vec<ArtifactRef>>,
    /// Namespaced Module sections, each filed under the source root of the instance
    /// that wrote it (RS-38, RS-39, RS-43).
    #[serde(default)]
    pub sections: Vec<ModuleSection>,
    /// The Manifest's own hash, computed over the Manifest with this field removed
    /// and stored beside it, never inside the hashed body. Skipped when absent, so
    /// that the hashed text does not carry `"hash": null` — a consumer implementing
    /// RS-46 as written would otherwise compute a different digest (RS-46, OV-17).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<ContentHash>,
}

/// What admission changed in one entry of the Spec's schedule: the Spec keeps the value as
/// asked, this names the one admitted for the Provider. An entry the Run's end discarded
/// before its delivery is here too (`termination.undelivered`).
///
/// Rule: SB-46, KC-45.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduledCoercions {
    /// The entry's index in `spec.body.schedule`.
    pub entry: u32,
    /// What was asked and what is applied (SB-44).
    #[serde(default)]
    pub coercions: Vec<Coercion>,
    /// The warnings the coercion policy gave (SB-46).
    #[serde(default)]
    pub warnings: Vec<Warning>,
}

/// The Manifest's `generated_waveforms`: how many generated bursts the Run admitted, which waveforms
/// it kept, and how many admitted bursts' waveforms are not kept (RS-44c). The mode is in `spec.body`.
///
/// Rule: RS-44c, KC-45.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GeneratedWaveformsSection {
    /// The generated bursts admission accepted (RS-44b).
    #[serde(default)]
    pub admitted: u64,
    /// The kept waveforms, one per distinct waveform with a complete file, in acceptance order; empty unless the Run's `generated_waveforms` policy is `keep` (RS-44d).
    #[serde(default)]
    pub kept: Vec<ArtifactRef>,
    /// The admitted bursts whose waveform is not in `kept` (RS-44c).
    #[serde(default)]
    pub not_kept: u64,
}

/// One Module section of the Manifest. The Kernel fills `source` with the writing
/// instance's source root, so two instances of one Module writing one name keep both
/// sections and no Module puts its own id in a name (RS-39).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModuleSection {
    /// The instance that wrote it (RS-39, KC-8).
    pub source: crate::event::EventSource,
    /// The section's name, under its Module's namespace (RS-39).
    pub name: Namespace,
    /// Its content, which the Module defines (RS-39).
    pub content: serde_json::Value,
}

impl Manifest {
    /// The content of section `name` written by the instance `source` (RS-39).
    pub fn section(&self, source: &crate::event::EventSource, name: &str) -> Option<&serde_json::Value> {
        self.sections.iter().find(|s| &s.source == source && s.name.as_str() == name).map(|s| &s.content)
    }
}

/// Ingests a client-supplied waveform as an input artifact **before** the Action
/// that references it is admitted: its bytes are stored, hashed by RS-45 and listed
/// in `inputs`, and the Action carries the resulting reference. An Action whose
/// reference resolves to nothing is rejected.
///
/// Vision §58 #13 requires the Easy API alone to produce a Manifest carrying the
/// waveform hash, and without this nothing turns the client's array into something
/// hashable.
///
/// Rule: RS-44a, RS-45.
pub fn ingest_input(id: Ident, kind: Namespace, uri: impl Into<String>, bytes: &[u8]) -> InputRef {
    InputRef { id, kind, uri: uri.into(), hash: ContentHash::of_bytes(bytes), size_bytes: bytes.len() as u64, channels: None, contract: None }
}

impl Manifest {
    /// Reads a stored Manifest, refusing a `version` this build does not support
    /// rather than interpreting it under version 1's defaults.
    ///
    /// The Manifest is the one document that outlives every Run, so without this
    /// the mandatory `version` RS-38 added was a field with no check: a Manifest
    /// of a later version deserialised happily and SB-47 had
    /// nothing to act on.
    ///
    /// Rule: RS-38, SB-47.
    pub fn from_json(doc: &serde_json::Value) -> Result<Manifest, crate::spec::SpecError> {
        crate::spec::check_version(doc, &[1])?;
        let manifest: Manifest = serde_json::from_value(doc.clone()).map_err(|e| crate::spec::SpecError::Structural { reason: format!("RS-38: {e}") })?;
        static SCHEMA: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        crate::schema::check_types::<Manifest>(&SCHEMA, doc)?;
        manifest.events.check().map_err(|reason| crate::spec::SpecError::Structural { reason })?;
        Ok(manifest)
    }

    /// Computes the Manifest's own hash over the body with `hash` removed, and
    /// stores it beside the body (RS-46, OV-17).
    pub fn seal(&mut self) -> Result<ContentHash, HashError> {
        // RS-42: `deterministic` may be claimed only for the Simulation class. The
        // Manifest is the artifact the claim lands in, so this is where it is
        // enforced rather than trusted.
        self.run.deterministic = self.run.deterministic && self.run.execution_class.is_some_and(|class| class.may_claim_determinism());
        // Computed into a local and stored only on success: clearing the field first
        // left a previously sealed Manifest with `hash: None` when the re-seal failed,
        // so a Manifest that had a valid hash lost it (RS-46).
        let previous = self.hash.take();
        match ContentHash::of(&self) {
            Ok(hash) => {
                self.hash = Some(hash.clone());
                Ok(hash)
            }
            Err(e) => {
                self.hash = previous;
                Err(e)
            }
        }
    }

    /// Records a Module's section, refusing a write outside its own registered
    /// namespace. The transmit burst records of SC-28 and a Provider's envelope go
    /// in that Module's section, not in the envelope (RS-39).
    pub fn write_section(&mut self, owner: &Namespace, source: crate::event::EventSource, section: Namespace, content: serde_json::Value) -> Result<(), crate::run::RunError> {
        if !section.is_under(owner) {
            return Err(crate::run::RunError::SectionNamespaceForbidden { ns: owner.to_string() });
        }
        self.sections.push(ModuleSection { source, name: section, content });
        Ok(())
    }
}
