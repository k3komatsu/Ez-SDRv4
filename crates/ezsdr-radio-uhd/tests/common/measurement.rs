//! Measurement-record construction and pure trial classification for the UHD bench.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration as Wall, Instant};

use super::{Declared, Expect, Run};
use ezsdr_kernel::binding::{Binding, BindingProfile};
use ezsdr_kernel::event::EventSource;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::manifest::{ArtifactRef, InputRef, Manifest};
use ezsdr_kernel::module_api::{Link, LinkDescriptor, ModuleError};
use ezsdr_kernel::run::RunState;
use ezsdr_kernel::session::SessionAction;
use ezsdr_kernel::spec::{Ident, Key};
use ezsdr_kernel::stream::{BackPressure, BlockHeader, BlockRef, BurstEnd, ContinuityBuilder, ContinuityMap, DataLink, DataLinkDecl, Direction, DropCarry, PublishOutcome, StreamError};
use ezsdr_kernel::time::{Rational, SampleClockRecord, TimePoint};
use ezsdr_radio::channels;
use ezsdr_radio::device::Grid;
use ezsdr_radio::measurement::{self as model, Condition, Device as DeviceRecord, Host, Load, Observation, Record, Rule, Source, StreamCondition, StreamRef, ValueRecord};
use ezsdr_radio_uhd::{Device, Dir, RxRecv, Settings};
use serde_json::{Value as Json, json};

mod multichannel;
pub use multichannel::*;
mod h4;
pub use h4::*;

/// The optional environment variable that names the layout and link of the record's device.
pub const SELECTOR_ENV: &str = "EZSDR_MEASUREMENT_SELECTOR";

const REQUIRED_ENV: [&str; 8] = [
    "EZSDR_MEASUREMENT_OUTPUT",
    "EZSDR_MEASUREMENT_MBOARD",
    "EZSDR_MEASUREMENT_FPGA_IMAGE",
    "EZSDR_MEASUREMENT_HOST_NAME",
    "EZSDR_MEASUREMENT_SETTINGS_SCRIPT",
    "EZSDR_MEASUREMENT_SETTINGS_VERSION",
    "EZSDR_MEASUREMENT_LOAD",
    "EZSDR_MEASUREMENT_COMMIT",
];

/// Metadata required before a hardware measurement may run.
#[derive(Clone, Debug)]
pub struct Metadata {
    pub output: Option<PathBuf>,
    pub mboard: String,
    pub fpga_image: String,
    pub uhd_version: Option<String>,
    pub host: Host,
    pub load: Load,
    pub commit: String,
    /// `EZSDR_MEASUREMENT_SELECTOR`, parsed: the layout the record's groups run on (stage 3c-3a).
    pub selector: Option<Json>,
}

/// Validates all measurement environment values without reading process-global state.
pub fn metadata_from_env(values: &BTreeMap<String, String>) -> Result<Metadata, String> {
    let required = |name: &str| -> Result<String, String> {
        let value = values.get(name).ok_or_else(|| format!("{name} is required"))?;
        if value.trim().is_empty() {
            return Err(format!("{name} must not be empty"));
        }
        Ok(value.clone())
    };
    let output = PathBuf::from(required(REQUIRED_ENV[0])?);
    if !output.is_absolute() {
        return Err("EZSDR_MEASUREMENT_OUTPUT must be an absolute path".to_owned());
    }
    validate_output_path(&output)?;
    let load = match required(REQUIRED_ENV[6])?.as_str() {
        "none" => Load::None,
        "h4" => Load::H4,
        other => return Err(format!("EZSDR_MEASUREMENT_LOAD must be `none` or `h4`, got `{other}`")),
    };
    Ok(Metadata {
        output: Some(output),
        mboard: required(REQUIRED_ENV[1])?,
        fpga_image: required(REQUIRED_ENV[2])?,
        uhd_version: None,
        host: Host { name: required(REQUIRED_ENV[3])?, settings_script: required(REQUIRED_ENV[4])?, settings_version: required(REQUIRED_ENV[5])? },
        load,
        commit: required(REQUIRED_ENV[7])?,
        selector: values.get(SELECTOR_ENV).map(|text| super::parse_selector(text)).transpose()?,
    })
}

fn validate_output_path(output: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(output) {
        Ok(_) => return Err(format!("measurement output already exists: {}", output.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot inspect measurement output {}: {error}", output.display())),
    }
    let parent = output.parent().unwrap_or_else(|| Path::new("/"));
    if !parent.is_dir() {
        return Err(format!("measurement output parent is not a directory: {}", parent.display()));
    }
    Ok(())
}

/// Reads the required values from the process environment and applies the same validation.
pub fn process_metadata() -> Result<Metadata, String> {
    let values: BTreeMap<String, String> = REQUIRED_ENV.iter().chain([&SELECTOR_ENV]).filter_map(|name| std::env::var(name).ok().map(|value| ((*name).to_owned(), value))).collect();
    metadata_from_env(&values)
}

/// The explicit non-hardware metadata used by a FakeDevice rehearsal record.
pub fn rehearsal_metadata() -> Metadata {
    Metadata {
        output: None,
        mboard: "FakeDevice".to_owned(),
        fpga_image: "not_applicable".to_owned(),
        uhd_version: Some("not_applicable".to_owned()),
        host: Host { name: "test".to_owned(), settings_script: "test".to_owned(), settings_version: "test".to_owned() },
        load: Load::None,
        commit: "test".to_owned(),
        selector: None,
    }
}

/// Gets the radio binding from the same profile document used to assemble a Run.
pub fn radio_binding(document: &Json) -> Result<Binding, String> {
    let profile = BindingProfile::from_json(document).map_err(|error| error.to_string())?;
    profile.bindings.get(&Ident::parse("radio").map_err(|error| error.to_string())?).cloned().ok_or_else(|| "the profile has no radio binding".to_owned())
}

/// Builds the Radio Model description for the binding's selector.
pub fn description(binding: &Binding, block_len: u32) -> Result<channels::Description, String> {
    let layout = channels::from_selector(&binding.selector)?;
    Ok(channels::Description::new(&layout, block_len))
}

/// Builds a complete record, replacing only the comparable rows supplied by a measurement group.
pub fn build_record(source: Source, binding: &Binding, device: &dyn Device, metadata: &Metadata, measurements: MeasurementGroup, description: &channels::Description) -> Result<Record, String> {
    let serial = device.serial().map_err(|error| error.message)?;
    build_record_with_identity(source, binding, device.describe(), serial, metadata, measurements, description)
}

/// `build_record` with the device's identity already read, so that a record can be written after a
/// measurement group left the device's control port unusable (stage 3c-2c).
pub fn build_record_with_identity(
    source: Source,
    binding: &Binding,
    device_description: Json,
    serial: String,
    metadata: &Metadata,
    measurements: MeasurementGroup,
    description: &channels::Description,
) -> Result<Record, String> {
    let device_uhd_version = device_description.get("uhd_version").and_then(Json::as_str).filter(|version| !version.trim().is_empty()).map(str::to_owned);
    let uhd_version = match (source, device_uhd_version) {
        (_, Some(version)) => version,
        (Source::Fake, None) => metadata.uhd_version.clone().ok_or_else(|| "FakeDevice rehearsal metadata must provide uhd_version".to_owned())?,
        (Source::Hardware, None) => return Err("device metadata does not include a nonempty uhd_version".to_owned()),
    };
    binding.profile.as_ref().ok_or_else(|| "radio binding has no profile".to_owned())?;
    let profile = ezsdr_radio_uhd::profile::profile_ref();
    // A `NotCompared` key is no `values` row (RM-35): the group's measured row stays in the record as an observation.
    let (not_compared, measured): (Vec<_>, Vec<_>) = measurements.values.into_iter().partition(|row| model::rule(record_key(row).as_str()) == Some(Rule::NotCompared));
    let mut observations = measurements.observations;
    for row in not_compared {
        let (test, trials, condition) = match (&row, source) {
            (ValueRecord::Measured { test, trials, condition, .. }, Source::Hardware) => (test.clone(), *trials, Some(condition.clone())),
            _ => ("tests/hardware.rs::hw_measurements_record".to_owned(), 1, None),
        };
        let row = if source == Source::Fake { ValueRecord::Unmeasured { key: record_key(&row).clone(), reason: FAKE_REASON.to_owned() } } else { row };
        observations.push(observation(format!("not_compared_{}", record_key(&row).as_str().replace('.', "_")), test, condition, trials, json!({ "row": row }))?);
    }
    Ok(Record {
        schema: model::Schema::V1,
        source,
        profile,
        selector: binding.selector.clone(),
        device: DeviceRecord { serial, mboard: metadata.mboard.clone(), fpga_image: metadata.fpga_image.clone(), uhd_version },
        host: metadata.host.clone(),
        load: metadata.load,
        commit: metadata.commit.clone(),
        conditions: measurements.conditions,
        values: merge_values(source, description, measured)?,
        observations,
    })
}

const FAKE_REASON: &str = "FakeDevice は実機の証拠ではない";

fn merge_values(source: Source, description: &channels::Description, measured: Vec<ValueRecord>) -> Result<Vec<ValueRecord>, String> {
    let mut values: BTreeMap<Key, ValueRecord> = unmeasured_values(description)
        .into_iter()
        .map(|value| match &value {
            ValueRecord::Unmeasured { key, .. } | ValueRecord::Measured { key, .. } => (key.clone(), value),
        })
        .collect();
    let mut supplied = BTreeSet::new();
    for value in measured {
        let key = match &value {
            ValueRecord::Unmeasured { key, .. } | ValueRecord::Measured { key, .. } => key.clone(),
        };
        if !values.contains_key(&key) {
            return Err(format!("measurement supplied an unknown or non-comparable key `{}`", key.as_str()));
        }
        if !supplied.insert(key.clone()) {
            return Err(format!("measurement supplied `{}` more than once", key.as_str()));
        }
        let value = if source == Source::Fake { ValueRecord::Unmeasured { key: key.clone(), reason: FAKE_REASON.to_owned() } } else { value };
        values.insert(key, value);
    }
    Ok(values.into_values().collect())
}

/// Emits one row for each comparable capability and none for `NotCompared` keys.
pub fn unmeasured_values(description: &channels::Description) -> Vec<ValueRecord> {
    model::profile_values(description)
        .keys()
        .filter(|key| model::rule(key.as_str()).is_some_and(|rule| rule != Rule::NotCompared))
        .map(|key| ValueRecord::Unmeasured { key: key.clone(), reason: unmeasured_reason(key.as_str()).to_owned() })
        .collect()
}

fn unmeasured_reason(key: &str) -> &'static str {
    if key.starts_with("radio.rx.c") || key.starts_with("radio.tx.c") {
        if key.ends_with(".frequency_hz") || key.ends_with(".frequency_step_hz") {
            return "Not measured in this record; Phase 8 stage 3c-2c measures the profile frequency grid by untimed apply read-back.";
        }
        if key.ends_with(".gain_db") || key.ends_with(".gain_step_db") || key.ends_with(".antenna") {
            return "Not measured in this record; Phase 8 stage 3c-2a measures raw Device coercion read-back.";
        }
    }
    if key.starts_with("radio.rx.s") || key.starts_with("radio.tx.s") {
        return "Not measured in this record; Phase 8 stage 3c-2a measures raw Device sample-rate read-back.";
    }
    match key {
        "radio.timing.min_timed_command_lead_ns" | "radio.perf.rx_bytes_per_s" | "radio.full_duplex" | "radio.hardware_time" => {
            "Not measured in this record; the Phase 8 stage 3b-2 measurement group has not been run."
        }
        "radio.timing.tx_in_flight_ns" => "Not measured in this record; the Phase 8 stage 3b-2 group is deleted, and the value rests on the bench rows in `plan/phase8/bench-results.md`.",
        "radio.timing.rx_start_lead_ns" => "Not measured in this record; note 47 stage 3 measures the start lead of `start_rx`.",
        "radio.timing.overflow_restart_gap_ns" => "Not measured in this record; the overflow gap group was not run.",
        _ => "Not measured in Phase 8 stage 3b-1; independent measurement or channel-specific calibration is required.",
    }
}

/// Creates a validated observation from a JSON object.
pub fn observation(name: impl Into<String>, test: impl Into<String>, condition: Option<String>, trials: u32, result: Json) -> Result<Observation, String> {
    let Json::Object(result) = result else { return Err("an observation result must be a JSON object".to_owned()) };
    Ok(Observation { name: name.into(), test: test.into(), condition, trials, result: result.into_iter().collect(), note: None })
}

/// Appends one result collected by a raw hardware probe to this test thread's record buffer.
pub fn push_raw_observation(name: &str, trials: u32, result: Json) {
    RAW_OBSERVATIONS.with(|observations| {
        observations.borrow_mut().push(observation(name, format!("tests/hardware.rs::{name}"), None, trials, result).unwrap_or_else(|error| panic!("invalid raw observation {name}: {error}")));
    });
}

/// Clears the current thread's raw observations before a measurement suite run.
pub fn clear_raw_observations() {
    RAW_OBSERVATIONS.with(|observations| observations.borrow_mut().clear());
}

/// Takes the current thread's raw observations after the probes finish.
pub fn take_raw_observations() -> Vec<Observation> {
    RAW_OBSERVATIONS.with(|observations| std::mem::take(&mut *observations.borrow_mut()))
}

thread_local! {
    static RAW_OBSERVATIONS: RefCell<Vec<Observation>> = const { RefCell::new(Vec::new()) };
}

/// Writes a record once and refuses to replace any existing path.
pub fn write_record(path: &Path, record: &Record) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(record).map_err(|error| error.to_string())?;
    let mut file = OpenOptions::new().write(true).create_new(true).open(path).map_err(|error| format!("cannot create measurement output {}: {error}", path.display()))?;
    file.write_all(&bytes).map_err(|error| format!("cannot write measurement output {}: {error}", path.display()))
}

/// Saves a structurally valid record before returning profile-value disagreements to the caller.
pub fn write_record_before_profile_assert(path: &Path, record: &Record, description: &channels::Description) -> Result<Vec<model::Violation>, String> {
    // A multiple's measured operand must be positive; `compare` reports that in the same words as a profile disagreement.
    for value in &record.values {
        if let ValueRecord::Measured { key, worst: model::Worst::Number(measured), .. } = value {
            if model::rule(key.as_str()) == Some(Rule::Multiple) && (measured.is_nan() || *measured <= 0.0) {
                return Err(format!("measurement record validation: {} is not a positive measured multiple", key.as_str()));
            }
        }
    }
    let violations = model::compare(record, description);
    let structural: Vec<_> = violations
        .iter()
        .filter(|violation| {
            !matches!(violation.reason.as_str(),
                reason if reason.starts_with("profile value ")
                    || reason.starts_with("profile antenna set ")
                    || reason.starts_with("profile grid is not a subset ")
                    || reason == "profile claims true but the measured result is false"
                    || reason == "profile phase guarantee is stronger than the measured guarantee"
            )
        })
        .collect();
    if !structural.is_empty() {
        return Err(format!("measurement record validation: {structural:?}"));
    }
    write_record(path, record)?;
    Ok(violations)
}

/// One possible origin of failure evidence in a trial.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProviderTimeError {
    Drop,
    SendAsap,
    Refused,
    PlanViolation,
    LateAtDevice,
}

/// A signal retained from the Provider, device, or Run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EvidenceKind {
    ProviderTimeError(ProviderTimeError),
    LateCommand,
    CommandRejected,
    AsyncTimeError,
    OtherAsync,
    Underflow,
    UnderflowInPacket,
    SequenceError,
    SequenceErrorInBurst,
    BurstAck,
    ShortSendRejected,
    RxOverflow,
    UnknownTimeError,
}

/// Evidence with the device/Run tick used for conservative trial attribution.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TimedEvidence {
    pub tick: Option<i64>,
    pub span: Option<(i64, i64)>,
    pub kind: EvidenceKind,
}

/// The record-derived evidence expected from one booked trial.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TrialRecord {
    pub samples: u64,
    pub end_tick: i64,
}

/// Which observation completes a trial's expected record interval.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrialCompletion {
    ReceiveCapture,
    TransmitBurstAck,
}

/// All evidence attributed to one sequential trial.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TrialEvidence {
    pub start_tick: i64,
    pub end_tick: i64,
    pub open: bool,
    pub admitted: bool,
    pub expected_samples: u64,
    pub expected_end_tick: i64,
    pub completion: TrialCompletion,
    pub record: Option<TrialRecord>,
    pub burst_ack_ticks: Vec<i64>,
    pub evidence: Vec<EvidenceKind>,
    pub unattributable: bool,
}

impl TrialEvidence {
    pub fn new(start_tick: i64, end_tick: i64, expected_samples: u64, expected_end_tick: i64, completion: TrialCompletion) -> TrialEvidence {
        TrialEvidence {
            start_tick,
            end_tick,
            open: false,
            admitted: true,
            expected_samples,
            expected_end_tick,
            completion,
            record: None,
            burst_ack_ticks: Vec::new(),
            evidence: Vec::new(),
            unattributable: false,
        }
    }
}

/// The mutually exclusive result used by the measurement summarizer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrialClass {
    AdmissionRejection,
    ProviderFailure,
    DeviceFailure,
    Incomplete,
    Unattributable,
    Success,
}

/// Assigns one event only to a uniquely matching trial; ambiguous and out-of-range evidence fails a trial.
pub fn attribute_evidence(trials: &mut [TrialEvidence], evidence: TimedEvidence) {
    let (matches, can_attribute): (Vec<usize>, bool) = if let Some((start, end)) = evidence.span {
        let matches: Vec<usize> = trials.iter().enumerate().filter(|(_, trial)| start < trial.end_tick && end > trial.start_tick).map(|(index, _)| index).collect();
        let contained = matches.len() == 1 && start >= trials[matches[0]].start_tick && end <= trials[matches[0]].end_tick;
        (matches, contained)
    } else if let Some(tick) = evidence.tick {
        (trials.iter().enumerate().filter(|(_, trial)| trial.start_tick <= tick && tick < trial.end_tick).map(|(index, _)| index).collect(), true)
    } else {
        (Vec::new(), false)
    };
    match matches.as_slice() {
        [index] if can_attribute => trials[*index].evidence.push(evidence.kind),
        [] => mark_unattributable(trials, evidence.tick),
        indexes => {
            for index in indexes {
                trials[*index].unattributable = true;
            }
        }
    }
}

fn mark_unattributable(trials: &mut [TrialEvidence], tick: Option<i64>) {
    let target = trials.iter().rposition(|trial| trial.open).or_else(|| match tick {
        Some(tick) if trials.first().is_some_and(|trial| tick < trial.start_tick) => Some(0),
        Some(tick) => trials.iter().rposition(|trial| trial.start_tick <= tick).or(Some(0)),
        None => trials.len().checked_sub(1),
    });
    if let Some(index) = target {
        trials[index].unattributable = true;
    }
}

/// Classifies a trial only after its record, samples, end, and device acknowledgement agree.
pub fn classify_trial(trial: &TrialEvidence) -> TrialClass {
    if !trial.admitted {
        return TrialClass::AdmissionRejection;
    }
    if trial.unattributable || trial.evidence.contains(&EvidenceKind::UnknownTimeError) {
        return TrialClass::Unattributable;
    }
    let provider = trial.evidence.iter().any(|evidence| {
        matches!(
            evidence,
            EvidenceKind::ProviderTimeError(ProviderTimeError::Drop | ProviderTimeError::SendAsap | ProviderTimeError::Refused | ProviderTimeError::PlanViolation)
                | EvidenceKind::LateCommand
                | EvidenceKind::CommandRejected
        )
    });
    let device = trial.evidence.iter().any(|evidence| {
        matches!(
            evidence,
            EvidenceKind::ProviderTimeError(ProviderTimeError::LateAtDevice)
                | EvidenceKind::AsyncTimeError
                | EvidenceKind::Underflow
                | EvidenceKind::UnderflowInPacket
                | EvidenceKind::SequenceError
                | EvidenceKind::SequenceErrorInBurst
                | EvidenceKind::OtherAsync
                | EvidenceKind::RxOverflow
        )
    });
    if provider && device {
        return TrialClass::Unattributable;
    }
    if provider {
        return TrialClass::ProviderFailure;
    }
    if device {
        return TrialClass::DeviceFailure;
    }
    let Some(record) = trial.record else { return TrialClass::Incomplete };
    let missing_completion = match trial.completion {
        TrialCompletion::ReceiveCapture => false,
        TrialCompletion::TransmitBurstAck => !trial.evidence.contains(&EvidenceKind::BurstAck),
    };
    if record.samples != trial.expected_samples
        || (trial.completion == TrialCompletion::TransmitBurstAck && record.end_tick != trial.expected_end_tick)
        || missing_completion
        || trial.evidence.contains(&EvidenceKind::ShortSendRejected)
    {
        return TrialClass::Incomplete;
    }
    TrialClass::Success
}

/// Which edge of a candidate sweep is being summarized.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SummaryMode {
    MinimumLead,
    Capacity,
}

/// Trial classifications recorded for one candidate value.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CandidateStage {
    pub value: u64,
    pub trials: Vec<TrialClass>,
}

/// The per-condition counts retained even when no comparable value can be selected.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ConditionCounts {
    pub candidates: usize,
    pub passing: usize,
    pub under_trialed: usize,
}

/// A conservative candidate summary; 3b-1 does not convert it into a measured value.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CandidateSummary {
    pub worst: Option<u64>,
    pub limiting_condition: Option<String>,
    pub unmeasured_reason: Option<String>,
    pub conditions: BTreeMap<String, ConditionCounts>,
}

/// Applies the successful-suffix lead rule or successful-prefix capacity rule across conditions.
pub fn summarize_candidates(mode: SummaryMode, candidates: &BTreeMap<String, Vec<CandidateStage>>, required_trials: usize) -> Result<CandidateSummary, String> {
    if candidates.is_empty() {
        return Err("at least one condition is required".to_owned());
    }
    if required_trials == 0 {
        return Err("required_trials must be positive".to_owned());
    }
    let mut common: Option<BTreeSet<u64>> = None;
    let mut eligible_by_condition = BTreeMap::new();
    let mut sorted = BTreeMap::new();
    for (condition, stages) in candidates {
        if condition.trim().is_empty() || stages.is_empty() {
            return Err("each condition needs an id and candidate stages".to_owned());
        }
        let mut stages = stages.clone();
        stages.sort_by_key(|stage| stage.value);
        if stages.windows(2).any(|pair| pair[0].value == pair[1].value) {
            return Err(format!("condition `{condition}` repeats a candidate value"));
        }
        let passing: Vec<bool> = stages.iter().map(|stage| stage.trials.len() >= required_trials && stage.trials.iter().all(|trial| *trial == TrialClass::Success)).collect();
        let eligible: BTreeSet<u64> = match mode {
            SummaryMode::MinimumLead => (0..stages.len()).filter(|index| passing[*index..].iter().all(|passed| *passed)).map(|index| stages[index].value).collect(),
            SummaryMode::Capacity => {
                let prefix = passing.iter().take_while(|passed| **passed).count();
                (0..prefix).map(|index| stages[index].value).collect()
            }
        };
        eligible_by_condition.insert(condition.clone(), eligible.clone());
        common = Some(match common {
            Some(common) => common.intersection(&eligible).copied().collect(),
            None => eligible,
        });
        sorted.insert(condition.clone(), stages);
    }
    let common = common.unwrap_or_default();
    if common.is_empty() {
        return Ok(CandidateSummary {
            worst: None,
            limiting_condition: None,
            unmeasured_reason: Some("No candidate value satisfies every condition's successful edge rule with the required complete trials.".to_owned()),
            conditions: counts(&sorted, required_trials),
        });
    }
    let values: Vec<u64> = common.into_iter().collect();
    let worst = match mode {
        SummaryMode::MinimumLead => values.first().copied(),
        SummaryMode::Capacity => values.last().copied(),
    };
    let limiting_condition = worst.and_then(|worst| {
        eligible_by_condition
            .iter()
            .find(|(_, eligible)| match mode {
                SummaryMode::MinimumLead => eligible.range(..worst).next().is_none(),
                SummaryMode::Capacity => eligible.range((std::ops::Bound::Excluded(worst), std::ops::Bound::Unbounded)).next().is_none(),
            })
            .map(|(condition, _)| condition.clone())
    });
    Ok(CandidateSummary { worst, limiting_condition, unmeasured_reason: None, conditions: counts(&sorted, required_trials) })
}

fn counts(stages: &BTreeMap<String, Vec<CandidateStage>>, required: usize) -> BTreeMap<String, ConditionCounts> {
    stages
        .iter()
        .map(|(condition, stages)| {
            let passing = stages.iter().filter(|stage| stage.trials.len() >= required && stage.trials.iter().all(|trial| *trial == TrialClass::Success)).count();
            let under_trialed = stages.iter().filter(|stage| stage.trials.len() < required).count();
            (condition.clone(), ConditionCounts { candidates: stages.len(), passing, under_trialed })
        })
        .collect()
}

/// Constructs a valid stream condition for the selected layout.
pub fn stream_condition(direction: Direction, stream: u32, channels: Vec<u32>, sample_rate_hz: f64) -> StreamCondition {
    StreamCondition { direction, stream, channels, sample_rate_hz }
}

/// A reference to one declared stream in a condition.
pub fn stream_ref(direction: Direction, stream: u32) -> StreamRef {
    StreamRef { direction, stream }
}

/// Returns every comparable key as a set for exact-key assertions.
pub fn comparable_keys(description: &channels::Description) -> BTreeSet<Key> {
    model::profile_values(description).keys().filter(|key| model::rule(key.as_str()).is_some_and(|rule| rule != Rule::NotCompared)).cloned().collect()
}

/// Candidate sweeps and trial counts for one hardware measurement suite.
#[derive(Clone, Debug)]
pub struct MeasurementPlan {
    pub timed_command_leads_ns: Vec<u64>,
    /// The candidates of the `start_rx` start-lead group, which note 47 stage 3 adds.
    pub rx_start_leads_ns: Vec<u64>,
    /// The receive rates the start-lead group runs at (default 1 MS/s: the record's own conditions), one condition per rate.
    pub rx_start_rates_hz: Vec<u64>,
    /// How many receive channels the start-lead group's stream carries: 1, or 2 where the layout has two UBX/OBX channels.
    pub rx_start_channels: usize,
    /// The transmit rates the command-lead group runs at (default 1 MS/s: the record's own condition), one condition per rate.
    pub timed_command_tx_rates_hz: Vec<u64>,
    pub rx_rates_hz: Vec<u64>,
    pub tx_throughput_rates_hz: Vec<u64>,
    pub overflow_rates_hz: Vec<u64>,
    pub overflow_stall_ms: Vec<u64>,
    pub overflow_after_ms: u64,
    pub step_trials: usize,
    pub overflow_trials: usize,
    pub throughput_seconds: u64,
    pub loopback_trials: usize,
    pub interval_ns: u64,
    /// Wall-clock limit of the whole raw group (coercion), in milliseconds.
    pub raw_group_limit_ms: u64,
    /// Points of each channel's frequency read-back sweep.
    pub frequency_points: usize,
    /// The network interfaces whose byte counters each throughput trial reads (`EZSDR_MEASUREMENT_NICS`).
    pub nics: Vec<String>,
    /// Complex samples of the TX throughput trials' repeating waveform, the whole artifact (`EZSDR_TX_WAVEFORM_SAMPLES`).
    pub tx_waveform_samples: usize,
}

/// A positive count from `values[name]`, `default` when the name is absent.
pub fn env_count(values: &BTreeMap<String, String>, name: &str, default: u64) -> Result<u64, String> {
    let Some(value) = values.get(name) else { return Ok(default) };
    let parsed = value.parse::<u64>().map_err(|_| format!("{name} must be a positive integer"))?;
    if parsed == 0 {
        return Err(format!("{name} must be positive"));
    }
    Ok(parsed)
}

/// A comma-separated list of positive integers from `values[name]` (the bench's candidate sweeps), `default` when the name is absent.
pub fn env_list(values: &BTreeMap<String, String>, name: &str, default: &[u64]) -> Result<Vec<u64>, String> {
    let Some(value) = values.get(name) else { return Ok(default.to_vec()) };
    value
        .split(',')
        .map(|part| match part.trim().parse::<u64>() {
            Ok(0) | Err(_) => Err(format!("{name} must be comma-separated positive integers, got {part:?}")),
            Ok(parsed) => Ok(parsed),
        })
        .collect()
}

impl Default for MeasurementPlan {
    fn default() -> Self {
        MeasurementPlan {
            timed_command_leads_ns: vec![500_000, 1_000_000, 1_500_000, 2_000_000, 3_000_000, 5_000_000, 10_000_000],
            rx_start_leads_ns: vec![3_000_000, 5_000_000, 10_000_000, 25_000_000, 50_000_000, 100_000_000],
            rx_start_rates_hz: vec![1_000_000],
            rx_start_channels: 1,
            timed_command_tx_rates_hz: vec![1_000_000],
            rx_rates_hz: vec![10_000_000, 20_000_000, 25_000_000, 40_000_000, 50_000_000, 100_000_000, 200_000_000],
            tx_throughput_rates_hz: vec![10_000_000, 20_000_000, 25_000_000, 40_000_000, 50_000_000, 100_000_000, 200_000_000],
            overflow_rates_hz: vec![1_000_000, 10_000_000, 25_000_000, 50_000_000],
            // INFERRED from the 50 MB receive socket buffer: each stall exceeds its
            // approximate fill time at the configured wire rate (RM-17, bench B5).
            overflow_stall_ms: vec![20_000, 2_000, 1_000, 500],
            overflow_after_ms: 500,
            step_trials: 100,
            overflow_trials: 5,
            throughput_seconds: 60,
            loopback_trials: 20,
            interval_ns: 20_000_000,
            raw_group_limit_ms: 300_000,
            frequency_points: 200,
            nics: Vec::new(),
            tx_waveform_samples: 1_000,
        }
    }
}

impl MeasurementPlan {
    /// A bounded reopen pass: half of each base count/duration, rounded up and never zero.
    pub fn reopened_plan(&self) -> MeasurementPlan {
        MeasurementPlan { step_trials: self.step_trials.div_ceil(2).max(1), throughput_seconds: self.throughput_seconds.div_ceil(2).max(1), ..self.clone() }
    }

    /// Small, deterministic-stage inputs for the FakeDevice record rehearsal.
    pub fn rehearsal() -> MeasurementPlan {
        MeasurementPlan {
            timed_command_leads_ns: vec![1_000_000, 2_000_000],
            rx_start_leads_ns: vec![3_000_000, 5_000_000],
            rx_start_rates_hz: vec![1_000_000],
            rx_start_channels: 1,
            timed_command_tx_rates_hz: vec![1_000_000],
            rx_rates_hz: vec![390_625],
            // Transmit starts at 1 MS/s on `x3xx` (KL-40); receive keeps 390.625 kS/s.
            tx_throughput_rates_hz: vec![1_000_000],
            overflow_rates_hz: vec![1_000_000],
            overflow_stall_ms: vec![300],
            overflow_after_ms: 200,
            step_trials: 1,
            overflow_trials: 1,
            throughput_seconds: 1,
            loopback_trials: 1,
            interval_ns: 20_000_000,
            raw_group_limit_ms: 300_000,
            frequency_points: 20,
            nics: Vec::new(),
            tx_waveform_samples: 1_000,
        }
    }

    /// Validates the values before a device is opened or any measurement Run starts.
    pub fn validate(&self) -> Result<(), String> {
        let candidates = [
            ("timed command lead", &self.timed_command_leads_ns),
            ("receive start lead", &self.rx_start_leads_ns),
            ("receive start rate", &self.rx_start_rates_hz),
            ("command lead transmit rate", &self.timed_command_tx_rates_hz),
            ("receive rate", &self.rx_rates_hz),
            ("transmit throughput rate", &self.tx_throughput_rates_hz),
            ("overflow rate", &self.overflow_rates_hz),
        ];
        for (name, values) in candidates {
            if values.is_empty() || values.contains(&0) || values.windows(2).any(|pair| pair[0] >= pair[1]) {
                return Err(format!("{name} candidates must be nonempty, positive and strictly ascending"));
            }
        }
        if !(1..=2).contains(&self.rx_start_channels) {
            return Err("the receive start-lead group runs on 1 or 2 channels".to_owned());
        }
        if self.overflow_stall_ms.len() != self.overflow_rates_hz.len() || self.overflow_stall_ms.contains(&0) || self.overflow_after_ms == 0 {
            return Err("overflow rates need one positive stall duration each and a positive pre-stall interval".to_owned());
        }
        if self.step_trials == 0
            || self.overflow_trials == 0
            || self.throughput_seconds == 0
            || self.loopback_trials == 0
            || self.interval_ns == 0
            || self.raw_group_limit_ms == 0
            || self.frequency_points < 4
        {
            return Err("measurement counts, the raw group limit and the inter-trial interval must be positive, with at least 4 frequency points".to_owned());
        }
        let step_observations = [
            self.timed_command_leads_ns.len().checked_mul(self.timed_command_tx_rates_hz.len()).ok_or("command-lead stage count overflow")?,
            self.rx_start_leads_ns.len().checked_mul(2).and_then(|stages| stages.checked_mul(self.rx_start_rates_hz.len())).ok_or("receive-start stage count overflow")?,
        ];
        for stages in step_observations {
            if stages.checked_mul(self.step_trials).is_none_or(|trials| trials > u32::MAX as usize) {
                return Err("measurement observation exceeds the record's u32 trial limit".to_owned());
            }
        }
        if self.rx_rates_hz.len() > u32::MAX as usize {
            return Err("receive-throughput observation count exceeds the record's u32 trial limit".to_owned());
        }
        if self.tx_throughput_rates_hz.len() > u32::MAX as usize {
            return Err("transmit-throughput observation count exceeds the record's u32 trial limit".to_owned());
        }
        if self.overflow_rates_hz.len().checked_mul(self.overflow_trials).is_none_or(|trials| trials > u32::MAX as usize) {
            return Err("overflow observation exceeds the record's u32 trial limit".to_owned());
        }
        if self.loopback_trials > u32::MAX as usize {
            return Err("EZSDR_MEASURE_LOOPBACK_TRIALS exceeds the record's u32 trial limit".to_owned());
        }
        Ok(())
    }

    /// Parses the supported count overrides without consulting global state.
    pub fn from_env(values: &BTreeMap<String, String>) -> Result<MeasurementPlan, String> {
        let defaults = MeasurementPlan::default();
        let plan = MeasurementPlan {
            timed_command_leads_ns: env_list(values, "EZSDR_MEASURE_TIMED_LEADS_NS", &defaults.timed_command_leads_ns)?,
            timed_command_tx_rates_hz: env_list(values, "EZSDR_MEASURE_TIMED_LEAD_TX_RATES_HZ", &defaults.timed_command_tx_rates_hz)?,
            rx_start_leads_ns: env_list(values, "EZSDR_MEASURE_RX_START_LEADS_NS", &defaults.rx_start_leads_ns)?,
            rx_start_rates_hz: env_list(values, "EZSDR_MEASURE_RX_START_RATES_HZ", &defaults.rx_start_rates_hz)?,
            rx_start_channels: usize::try_from(env_count(values, "EZSDR_MEASURE_RX_START_CHANNELS", 1)?).map_err(|_| "EZSDR_MEASURE_RX_START_CHANNELS is too large".to_owned())?,
            overflow_after_ms: env_count(values, "EZSDR_MEASURE_OVERFLOW_AFTER_MS", defaults.overflow_after_ms)?,
            step_trials: usize::try_from(env_count(values, "EZSDR_MEASURE_STEP_TRIALS", 100)?).map_err(|_| "EZSDR_MEASURE_STEP_TRIALS is too large".to_owned())?,
            overflow_trials: usize::try_from(env_count(values, "EZSDR_MEASURE_OVERFLOW_TRIALS", 5)?).map_err(|_| "EZSDR_MEASURE_OVERFLOW_TRIALS is too large".to_owned())?,
            throughput_seconds: env_count(values, "EZSDR_MEASURE_THROUGHPUT_SECS", 60)?,
            loopback_trials: usize::try_from(env_count(values, "EZSDR_MEASURE_LOOPBACK_TRIALS", 20)?).map_err(|_| "EZSDR_MEASURE_LOOPBACK_TRIALS is too large".to_owned())?,
            nics: values.get("EZSDR_MEASUREMENT_NICS").or(values.get("EZSDR_BENCH_NIC")).map(|text| text.split_whitespace().map(str::to_owned).collect()).unwrap_or_default(),
            tx_waveform_samples: usize::try_from(env_count(values, "EZSDR_TX_WAVEFORM_SAMPLES", 1_000)?)
                .ok()
                .filter(|samples| *samples > 0)
                .ok_or_else(|| "EZSDR_TX_WAVEFORM_SAMPLES must be a positive count".to_owned())?,
            ..MeasurementPlan::default()
        };
        plan.validate()?;
        Ok(plan)
    }

    /// The environment variables [`MeasurementPlan::from_env`] reads.
    pub const ENV_NAMES: [&'static str; 13] = [
        "EZSDR_MEASURE_STEP_TRIALS",
        "EZSDR_MEASURE_OVERFLOW_TRIALS",
        "EZSDR_MEASURE_THROUGHPUT_SECS",
        "EZSDR_MEASURE_LOOPBACK_TRIALS",
        "EZSDR_MEASUREMENT_NICS",
        "EZSDR_BENCH_NIC",
        "EZSDR_MEASURE_TIMED_LEADS_NS",
        "EZSDR_MEASURE_TIMED_LEAD_TX_RATES_HZ",
        "EZSDR_MEASURE_RX_START_LEADS_NS",
        "EZSDR_MEASURE_RX_START_RATES_HZ",
        "EZSDR_MEASURE_RX_START_CHANNELS",
        "EZSDR_MEASURE_OVERFLOW_AFTER_MS",
        "EZSDR_TX_WAVEFORM_SAMPLES",
    ];

    /// Reads only the documented environment variables and validates before opening a device.
    pub fn process_env() -> Result<MeasurementPlan, String> {
        let values = Self::ENV_NAMES.iter().filter_map(|name| std::env::var(name).ok().map(|value| ((*name).to_owned(), value))).collect();
        MeasurementPlan::from_env(&values)
    }
}

const RAW_TEST: &str = "tests/hardware.rs::hw_measurements_record";

/// The wall-clock limit and the first-failure latch of the raw group (coercion, stage 3c-2c).
///
/// Each device call of the group checks the latch before it, so once a failure is latched or the
/// limit has passed, nothing more is sent. A wedged control port needs a power cycle.
pub struct RawGroup {
    started: Instant,
    limit: Wall,
    /// Elapsed time added by a test, so that a limit can pass at a chosen call.
    skew_ns: AtomicU64,
    failure: Mutex<Option<String>>,
    stopped: AtomicBool,
}

impl RawGroup {
    pub fn new(plan: &MeasurementPlan) -> RawGroup {
        RawGroup::with_limit(Wall::from_millis(plan.raw_group_limit_ms))
    }

    pub fn with_limit(limit: Wall) -> RawGroup {
        RawGroup { started: Instant::now(), limit, skew_ns: AtomicU64::new(0), failure: Mutex::new(None), stopped: AtomicBool::new(false) }
    }

    pub fn failure(&self) -> Option<String> {
        self.failure.lock().unwrap().clone()
    }

    /// Adds `by` to the elapsed time the limit is compared with (tests only).
    pub fn advance_elapsed(&self, by: Wall) {
        self.skew_ns.fetch_add(u64::try_from(by.as_nanos()).unwrap_or(u64::MAX), Ordering::AcqRel);
    }

    fn elapsed(&self) -> Wall {
        self.started.elapsed() + Wall::from_nanos(self.skew_ns.load(Ordering::Acquire))
    }

    /// Records the first failure only.
    pub fn fail(&self, reason: impl Into<String>) {
        let mut failure = self.failure.lock().unwrap();
        if failure.is_none() {
            *failure = Some(reason.into());
        }
        self.stopped.store(true, Ordering::Release);
    }

    /// Whether the group has stopped; the limit is checked here, before each call.
    pub fn halted(&self) -> bool {
        if !self.stopped.load(Ordering::Acquire) && self.elapsed() >= self.limit {
            self.fail(format!("the raw group passed its {} ms wall-clock limit", self.limit.as_millis()));
        }
        self.stopped.load(Ordering::Acquire)
    }

    fn unmeasured(&self, key: Key, what: &str) -> Option<ValueRecord> {
        self.failure().map(|failure| ValueRecord::Unmeasured { key, reason: format!("Phase 8 stage 3c-2c stopped the raw group before {what} was complete: {failure}.") })
    }
}

#[derive(Clone, Copy, Debug)]
enum NumericSetting {
    Rate,
    Frequency,
    Gain,
}

#[derive(Clone, Debug)]
struct NumericReadback {
    requested: f64,
    returned: Option<f64>,
    error: Option<String>,
}

#[derive(Clone, Debug)]
struct AntennaReadback {
    requested: String,
    returned: Option<String>,
    error: Option<String>,
}

fn apply_numeric(device: &dyn Device, dir: Dir, channel: usize, setting: NumericSetting, requested: f64) -> NumericReadback {
    let settings = match setting {
        NumericSetting::Rate => Settings { rate: Some(requested), ..Settings::default() },
        NumericSetting::Frequency => Settings { freq: Some(requested), ..Settings::default() },
        NumericSetting::Gain => Settings { gain: Some(requested), ..Settings::default() },
    };
    match device.apply(dir, channel, &settings) {
        Ok(applied) => {
            let returned = match setting {
                NumericSetting::Rate => applied.rate,
                NumericSetting::Frequency => applied.freq,
                NumericSetting::Gain => applied.gain,
            };
            if returned.is_finite() {
                NumericReadback { requested, returned: Some(returned), error: None }
            } else {
                NumericReadback { requested, returned: None, error: Some(format!("non-finite {setting:?} read-back")) }
            }
        }
        Err(error) => NumericReadback { requested, returned: None, error: Some(error.message) },
    }
}

fn apply_antenna(device: &dyn Device, dir: Dir, channel: usize, requested: &str) -> AntennaReadback {
    match device.apply(dir, channel, &Settings { antenna: Some(requested.to_owned()), ..Settings::default() }) {
        Ok(applied) => AntennaReadback { requested: requested.to_owned(), returned: applied.antenna, error: None },
        Err(error) => AntennaReadback { requested: requested.to_owned(), returned: None, error: Some(error.message) },
    }
}

fn grid_points(grid: &Grid) -> Result<Vec<f64>, String> {
    match grid {
        Grid::Values(values) if !values.is_empty() && values.iter().all(|value| value.is_finite()) && values.windows(2).all(|pair| pair[0] < pair[1]) => Ok(values.clone()),
        Grid::Values(_) => Err("profile Values grid is empty, non-finite or not ascending".to_owned()),
        Grid::Integer { lo, hi } if lo <= hi => Ok((*lo..=*hi).map(|value| value as f64).collect()),
        Grid::Integer { .. } => Err("profile Integer grid has lo > hi".to_owned()),
        Grid::Step { lo, hi, step } if lo.is_finite() && hi.is_finite() && step.is_finite() && lo <= hi && *step > 0.0 => {
            let mut points = Vec::new();
            let mut value = grid.at_or_above(*lo).ok_or("profile Step grid has no first point")?;
            while value <= *hi {
                points.push(value);
                let next = value + step;
                if next <= value {
                    return Err("profile Step grid did not advance".to_owned());
                }
                value = next;
            }
            if points.is_empty() { Err("profile Step grid has no points".to_owned()) } else { Ok(points) }
        }
        Grid::Step { .. } => Err("profile Step grid is not enumerable".to_owned()),
    }
}

fn fine_gain_points(grid: &Grid) -> Result<Vec<f64>, String> {
    let step = grid.step();
    if !step.is_finite() || step <= 0.0 || !grid.min().is_finite() || !grid.max().is_finite() {
        return Err("profile gain grid has no finite positive step".to_owned());
    }
    let lo = grid.min();
    let hi = grid.max();
    let spacing = step / 5.0;
    let intervals = ((hi - lo) / spacing).floor();
    let count = usize::try_from(intervals as u64).map_err(|_| "gain sweep has too many points")?;
    let mut points: Vec<_> = (0..=count)
        .map(|index| {
            let value = lo + index as f64 * step / 5.0;
            (value * 1_000_000_000.0).round() / 1_000_000_000.0
        })
        .collect();
    if points.last().is_none_or(|last| *last < hi) {
        points.push((hi * 1_000_000_000.0).round() / 1_000_000_000.0);
    }
    Ok(points)
}

/// `count` frequency requests over the grid: both ends exactly, and between them positions
/// that alternate between a whole MHz and an off-MHz point (stage 3c-2c).
fn frequency_sweep_points(grid: &Grid, count: usize) -> Result<Vec<f64>, String> {
    let (lo, hi) = (grid.min(), grid.max());
    if count < 4 || !lo.is_finite() || !hi.is_finite() || lo >= hi {
        return Err("profile frequency grid cannot produce the requested sweep".to_owned());
    }
    let mut points = vec![lo];
    for index in 1..count - 1 {
        let target = lo + (hi - lo) * index as f64 / (count - 1) as f64;
        let wanted = if index % 2 == 0 { (target / 1e6).round() * 1e6 } else { (target / 1e6).floor() * 1e6 + 370_000.0 };
        let point = grid.nearest(wanted.clamp(lo, hi)).ok_or_else(|| format!("profile frequency grid has no value near {wanted}"))?;
        if point > points[points.len() - 1] && point < hi {
            points.push(point);
        }
    }
    points.push(hi);
    Ok(points)
}

const FREQUENCY_READBACK_TOLERANCE_HZ: f64 = 0.05;
const FREQUENCY_STEP_HZ: f64 = 1.0;

/// `frequency_hz` and `frequency_step_hz` from one sweep: a value only if every request was read
/// back within 0.05 Hz. The points between those sampled are INFERRED (stage 3c-2c).
fn frequency_values(keys: [&str; 2], points: &[NumericReadback], requests: &[f64], condition: &str, test: &str) -> Result<[ValueRecord; 2], String> {
    let parse = |key: &str| Key::parse(key).map_err(|error| error.to_string());
    let unmeasured = |reason: String| -> Result<[ValueRecord; 2], String> {
        Ok([ValueRecord::Unmeasured { key: parse(keys[0])?, reason: reason.clone() }, ValueRecord::Unmeasured { key: parse(keys[1])?, reason }])
    };
    if let Some(error) = numeric_readback_error(points) {
        return unmeasured(format!("Phase 8 stage 3c-2c frequency read-back failed: {error}."));
    }
    if points.len() != requests.len() {
        return unmeasured(format!("Phase 8 stage 3c-2c frequency sweep stopped after {} of {} requests.", points.len(), requests.len()));
    }
    let mut worst = 0.0_f64;
    for point in points {
        let Some(returned) = point.returned else {
            return unmeasured(format!("Phase 8 stage 3c-2c frequency request {} had no read-back.", point.requested));
        };
        let difference = (returned - point.requested).abs();
        if difference > FREQUENCY_READBACK_TOLERANCE_HZ {
            return unmeasured(format!("Phase 8 stage 3c-2c frequency request {} read back as {returned}, {difference} Hz away (limit {FREQUENCY_READBACK_TOLERANCE_HZ} Hz).", point.requested));
        }
        worst = worst.max(difference);
    }
    let (lo, hi) = (requests[0], requests[requests.len() - 1]);
    let trials = observation_trials(points.len())?;
    Ok([
        ValueRecord::Measured {
            key: parse(keys[0])?,
            worst: model::Worst::Grid(model::GridValue::Step { lo, hi, step: FREQUENCY_STEP_HZ }),
            trials,
            condition: condition.to_owned(),
            test: test.to_owned(),
        },
        ValueRecord::Measured { key: parse(keys[1])?, worst: model::Worst::Number(worst * 2.0), trials, condition: condition.to_owned(), test: test.to_owned() },
    ])
}

fn numeric_points_json(points: &[NumericReadback]) -> Json {
    // serde_json's `float_roundtrip` (ezsdr-kernel) keeps every f64 exact through a parse/serialize round trip.
    json!(
        points
            .iter()
            .map(|point| json!({
                "requested": point.requested,
                "readback": point.returned,
                "error": point.error.as_deref(),
            }))
            .collect::<Vec<_>>()
    )
}

fn antenna_points_json(points: &[AntennaReadback]) -> Json {
    json!(
        points
            .iter()
            .map(|point| json!({
                "requested": point.requested,
                "readback": point.returned.as_deref(),
                "error": point.error.as_deref(),
            }))
            .collect::<Vec<_>>()
    )
}

fn gain_readback_matches(requested: f64, returned: f64) -> bool {
    (requested - returned).abs() <= 1e-9
}

fn rate_readback_matches(requested: f64, returned: f64) -> bool {
    (requested - returned).abs() <= requested.abs().max(returned.abs()) * 1e-12
}

fn numeric_readback_error(points: &[NumericReadback]) -> Option<String> {
    points.iter().find_map(|point| point.error.as_ref().map(|error| format!("request {}: {error}", point.requested)))
}

fn coercion_grid_value(key: &str, points: &[NumericReadback], condition: &str, test: &str, matches: impl Fn(f64, f64) -> bool) -> Result<ValueRecord, String> {
    let key = Key::parse(key).map_err(|error| error.to_string())?;
    if let Some(error) = numeric_readback_error(points) {
        return Ok(ValueRecord::Unmeasured { key, reason: format!("Phase 8 stage 3c-2a read-back failed: {error}.") });
    }
    let values: Vec<_> = points.iter().filter_map(|point| point.returned.filter(|actual| matches(point.requested, *actual)).map(|_| point.requested)).collect();
    if values.is_empty() {
        return Ok(ValueRecord::Unmeasured { key, reason: "Phase 8 stage 3c-2a had no request read back at its requested value.".to_owned() });
    }
    Ok(ValueRecord::Measured { key, worst: model::Worst::Grid(model::GridValue::Values { values }), trials: observation_trials(points.len())?, condition: condition.to_owned(), test: test.to_owned() })
}

fn gain_step_value(key: &str, points: &[NumericReadback], condition: &str, test: &str) -> Result<ValueRecord, String> {
    let key = Key::parse(key).map_err(|error| error.to_string())?;
    if let Some(error) = numeric_readback_error(points) {
        return Ok(ValueRecord::Unmeasured { key, reason: format!("Phase 8 stage 3c-2a read-back failed: {error}.") });
    }
    let mut values: Vec<_> = points.iter().filter_map(|point| point.returned).collect();
    values.sort_by(f64::total_cmp);
    values.dedup_by(|left, right| (*left - *right).abs() <= 1e-9);
    let Some(step) = values.windows(2).map(|pair| pair[1] - pair[0]).reduce(f64::max) else {
        return Ok(ValueRecord::Unmeasured { key, reason: "Phase 8 stage 3c-2a gain sweep returned fewer than two distinct values.".to_owned() });
    };
    Ok(ValueRecord::Measured { key, worst: model::Worst::Number(step), trials: observation_trials(points.len())?, condition: condition.to_owned(), test: test.to_owned() })
}

fn antenna_value(key: &str, points: &[AntennaReadback], condition: &str, test: &str) -> Result<ValueRecord, String> {
    let key = Key::parse(key).map_err(|error| error.to_string())?;
    if let Some(error) = points.iter().find_map(|point| point.error.as_ref().map(|error| format!("request {}: {error}", point.requested))) {
        return Ok(ValueRecord::Unmeasured { key, reason: format!("Phase 8 stage 3c-2a read-back failed: {error}.") });
    }
    if points.iter().any(|point| point.returned.is_none()) {
        return Ok(ValueRecord::Unmeasured { key, reason: "Phase 8 stage 3c-2a returned no antenna read-back.".to_owned() });
    }
    let values = points.iter().filter(|point| point.returned.as_deref() == Some(point.requested.as_str())).map(|point| point.requested.clone()).collect();
    Ok(ValueRecord::Measured { key, worst: model::Worst::Texts(values), trials: observation_trials(points.len())?, condition: condition.to_owned(), test: test.to_owned() })
}

/// The requests in turn, each one an untimed `apply`; the first error, or the group's limit, ends the sweep.
fn sweep_numeric(device: &dyn Device, raw: &RawGroup, dir: Dir, channel: usize, setting: NumericSetting, requests: &[f64]) -> Vec<NumericReadback> {
    let mut points = Vec::new();
    for requested in requests {
        if raw.halted() {
            break;
        }
        let point = apply_numeric(device, dir, channel, setting, *requested);
        if let Some(error) = &point.error {
            raw.fail(format!("{} channel {channel} {setting:?} request {requested}: {error}", dir.name()));
        }
        points.push(point);
    }
    points
}

fn sweep_antenna(device: &dyn Device, raw: &RawGroup, dir: Dir, channel: usize, requests: &[String]) -> Vec<AntennaReadback> {
    let mut points = Vec::new();
    for requested in requests {
        if raw.halted() {
            break;
        }
        let point = apply_antenna(device, dir, channel, requested);
        if let Some(error) = &point.error {
            raw.fail(format!("{} channel {channel} antenna request {requested}: {error}", dir.name()));
        }
        points.push(point);
    }
    points
}

fn raw_condition(id: &str) -> Condition {
    Condition { id: id.to_owned(), streams: vec![], concurrent: vec![], reopened: false }
}

fn coercion_observation(name: String, condition: &str, result: Json, trials: usize) -> Result<Observation, String> {
    observation(name, RAW_TEST, Some(condition.to_owned()), observation_trials(trials.max(1))?, result)
}

fn key_name(direction: Dir, channel: usize, field: &str) -> String {
    format!("radio.{}.c{channel}.{field}", direction.name())
}

/// Measures the profile's gain, antenna, frequency and sample-rate coercions by untimed `apply`
/// and read-back. No streamer is opened. The first device error or the group's limit (`raw`) ends
/// every later call; the keys that were not finished are `unmeasured`.
pub fn measure_coercion(device: Arc<dyn Device>, description: &channels::Description, plan: &MeasurementPlan, raw: &RawGroup) -> Result<MeasurementGroup, String> {
    let condition = "raw-device-coercion";
    let mut group = MeasurementGroup { conditions: vec![raw_condition(condition)], ..MeasurementGroup::default() };
    let test = RAW_TEST;
    for (dir, channels) in [(Dir::Rx, &description.rx), (Dir::Tx, &description.tx)] {
        for (channel_index, channel) in channels.iter().enumerate() {
            // The transmitter sits at its safe 1 GHz while the gain and antenna sweeps run.
            if dir == Dir::Tx {
                sweep_numeric(&*device, raw, dir, channel_index, NumericSetting::Frequency, &[1_000_000_000.0]);
            }

            let gain_key = key_name(dir, channel_index, "gain_db");
            match grid_points(&channel.gain) {
                Ok(requests) => {
                    let points = sweep_numeric(&*device, raw, dir, channel_index, NumericSetting::Gain, &requests);
                    group.values.push(match raw.unmeasured(Key::parse(&gain_key).map_err(|parse| parse.to_string())?, "the gain sweep") {
                        Some(value) => value,
                        None => coercion_grid_value(&gain_key, &points, condition, test, gain_readback_matches)?,
                    });
                    group.observations.push(coercion_observation(
                        format!("raw_coercion_{}_c{}_gain_db", dir.name(), channel_index),
                        condition,
                        json!({ "points": numeric_points_json(&points) }),
                        points.len(),
                    )?);
                }
                Err(error) => {
                    let key = Key::parse(&gain_key).map_err(|parse| parse.to_string())?;
                    group.values.push(ValueRecord::Unmeasured { key, reason: format!("Phase 8 stage 3c-2a could not enumerate the gain grid: {error}.") });
                    group.observations.push(coercion_observation(format!("raw_coercion_{}_c{}_gain_db", dir.name(), channel_index), condition, json!({ "error": error, "points": [] }), 1)?);
                }
            }

            let gain_step_key = key_name(dir, channel_index, "gain_step_db");
            match fine_gain_points(&channel.gain) {
                Ok(requests) => {
                    let points = sweep_numeric(&*device, raw, dir, channel_index, NumericSetting::Gain, &requests);
                    group.values.push(match raw.unmeasured(Key::parse(&gain_step_key).map_err(|parse| parse.to_string())?, "the gain-step sweep") {
                        Some(value) => value,
                        None => gain_step_value(&gain_step_key, &points, condition, test)?,
                    });
                    group.observations.push(coercion_observation(
                        format!("raw_coercion_{}_c{}_gain_step_db", dir.name(), channel_index),
                        condition,
                        json!({ "points": numeric_points_json(&points) }),
                        points.len(),
                    )?);
                }
                Err(error) => {
                    let key = Key::parse(&gain_step_key).map_err(|parse| parse.to_string())?;
                    group.values.push(ValueRecord::Unmeasured { key, reason: format!("Phase 8 stage 3c-2a could not sweep the gain grid: {error}.") });
                    group.observations.push(coercion_observation(format!("raw_coercion_{}_c{}_gain_step_db", dir.name(), channel_index), condition, json!({ "error": error, "points": [] }), 1)?);
                }
            }

            let antenna_key = key_name(dir, channel_index, "antenna");
            let antenna_points = sweep_antenna(&*device, raw, dir, channel_index, &channel.antennas);
            group.values.push(match raw.unmeasured(Key::parse(&antenna_key).map_err(|parse| parse.to_string())?, "the antenna sweep") {
                Some(value) => value,
                None => antenna_value(&antenna_key, &antenna_points, condition, test)?,
            });
            group.observations.push(coercion_observation(
                format!("raw_coercion_{}_c{}_antenna", dir.name(), channel_index),
                condition,
                json!({ "points": antenna_points_json(&antenna_points) }),
                antenna_points.len(),
            )?);

            // The whole profile grid, both ends and off-MHz points between them, by untimed apply. The
            // transmitter sends nothing (no streamer, gain 0) and is not held to SAFE_TX_HZ here: the
            // bench's attenuator and cables are rated to 18 GHz (owner, 2026-10-27; check them before running).
            let frequency_keys = [key_name(dir, channel_index, "frequency_hz"), key_name(dir, channel_index, "frequency_step_hz")];
            let frequency_name = format!("raw_coercion_{}_c{}_frequency_hz", dir.name(), channel_index);
            match frequency_sweep_points(&channel.frequency, plan.frequency_points) {
                Ok(requests) => {
                    if dir == Dir::Tx {
                        sweep_numeric(&*device, raw, dir, channel_index, NumericSetting::Gain, &[0.0]);
                    }
                    let points = sweep_numeric(&*device, raw, dir, channel_index, NumericSetting::Frequency, &requests);
                    if dir == Dir::Tx {
                        sweep_numeric(&*device, raw, dir, channel_index, NumericSetting::Frequency, &[1_000_000_000.0]);
                    }
                    let values = match raw.unmeasured(Key::parse(&frequency_keys[0]).map_err(|parse| parse.to_string())?, "the frequency sweep") {
                        Some(first) => [first, raw.unmeasured(Key::parse(&frequency_keys[1]).map_err(|parse| parse.to_string())?, "the frequency sweep").expect("the group has stopped")],
                        None => frequency_values([&frequency_keys[0], &frequency_keys[1]], &points, &requests, condition, test)?,
                    };
                    group.values.extend(values);
                    group.observations.push(coercion_observation(
                        frequency_name,
                        condition,
                        json!({
                            "points": numeric_points_json(&points),
                            "tolerance_hz": FREQUENCY_READBACK_TOLERANCE_HZ,
                            "grid_between_points": "INFERRED: the points between those sampled are taken to read back as the first; the value's step is the profile's 1 Hz",
                        }),
                        points.len(),
                    )?);
                }
                Err(error) => {
                    for key in &frequency_keys {
                        group.values.push(ValueRecord::Unmeasured {
                            key: Key::parse(key).map_err(|parse| parse.to_string())?,
                            reason: format!("Phase 8 stage 3c-2c could not sweep the frequency grid: {error}."),
                        });
                    }
                    group.observations.push(coercion_observation(frequency_name, condition, json!({ "error": error, "points": [] }), 1)?);
                }
            }

            // shortcut: Description has no stream membership, so rate probes use channel indices until a layout supplies it.
            let rate_key = format!("radio.{}.s{}.sample_rate_hz", dir.name(), channel_index);
            match grid_points(&description.rates) {
                Ok(requests) => {
                    let points = sweep_numeric(&*device, raw, dir, channel_index, NumericSetting::Rate, &requests);
                    group.values.push(match raw.unmeasured(Key::parse(&rate_key).map_err(|parse| parse.to_string())?, "the sample-rate sweep") {
                        Some(value) => value,
                        None => coercion_grid_value(&rate_key, &points, condition, test, rate_readback_matches)?,
                    });
                    group.observations.push(coercion_observation(
                        format!("raw_coercion_{}_s{}_sample_rate_hz", dir.name(), channel_index),
                        condition,
                        json!({ "points": numeric_points_json(&points) }),
                        points.len(),
                    )?);
                }
                Err(error) => {
                    let key = Key::parse(&rate_key).map_err(|parse| parse.to_string())?;
                    group.values.push(ValueRecord::Unmeasured { key, reason: format!("Phase 8 stage 3c-2a could not enumerate the sample-rate grid: {error}.") });
                    group.observations.push(coercion_observation(format!("raw_coercion_{}_s{}_sample_rate_hz", dir.name(), channel_index), condition, json!({ "error": error, "points": [] }), 1)?);
                }
            }
        }
    }
    Ok(group)
}

/// Restores the unstreamed bench state after raw-device measurement: 1 Msps, 1 GHz, 0 dB,
/// and each channel's profile antenna. The first error stops it (`raw` latches it); a group that
/// has stopped restores nothing.
pub fn restore_measurement_defaults(device: &dyn Device, description: &channels::Description, raw: &RawGroup) -> Result<(), String> {
    for (dir, channel_list) in [(Dir::Rx, &description.rx), (Dir::Tx, &description.tx)] {
        for (channel_index, channel) in channel_list.iter().enumerate() {
            if raw.halted() {
                return Err(format!("the raw group stopped before restoring {dir:?} channel {channel_index}: {}", raw.failure().unwrap_or_default()));
            }
            if let Err(error) = device.apply(
                dir,
                channel_index,
                &Settings { rate: Some(channels::DEFAULT_SAMPLE_RATE_HZ), freq: Some(1_000_000_000.0), gain: Some(0.0), antenna: Some(channel.default_antenna.clone()) },
            ) {
                let message = format!("could not restore {:?} channel {channel_index}: {}", dir, error.message);
                raw.fail(message.clone());
                return Err(message);
            }
        }
    }
    Ok(())
}

/// The raw group's state: the shared latch, and the restore that must run (a panic included)
/// unless the group stopped on a failure, after which the handle gets no more calls.
struct RawRun<'a> {
    device: &'a dyn Device,
    description: &'a channels::Description,
    raw: RawGroup,
    restored: bool,
}

impl Drop for RawRun<'_> {
    fn drop(&mut self) {
        if !self.restored {
            let _ = restore_measurement_defaults(self.device, self.description, &self.raw);
        }
    }
}

/// The raw group: coercion, then the restore of the unstreamed bench state.
/// Returns the group, why the group stopped if it did, and the restore's error: the last two are the
/// caller's to report once the record is written. After a stop the caller should leak the device
/// handle (`std::mem::forget`): its teardown would touch the control port.
pub fn measure_raw_group(device: Arc<dyn Device>, description: &channels::Description, plan: &MeasurementPlan) -> Result<(MeasurementGroup, Option<String>, Option<String>), String> {
    let mut run = RawRun { device: &*device, description, raw: RawGroup::new(plan), restored: false };
    let mut group = measure_coercion(device.clone(), description, plan, &run.raw)?;
    run.restored = true;
    let (status, error) = match run.raw.failure() {
        Some(failure) => ("skipped", Some(format!("the group stopped ({failure}); nothing was sent to the device afterwards, which may need a power cycle"))),
        None => match restore_measurement_defaults(&*device, description, &run.raw) {
            Ok(()) => ("restored", None),
            Err(error) => ("failed", Some(error)),
        },
    };
    // Read after the restore: a restore that failed latched the group too.
    let stopped = run.raw.failure();
    group.observations.push(observation("raw_restore", RAW_TEST, None, 1, json!({ "status": status, "detail": error }))?);
    Ok((group, stopped, error.filter(|_| status == "failed")))
}

/// The device handle of a record run. Once a group has failed, dropping it would run UHD's
/// teardown on a control port that failed, so a failed lease leaks the handle instead, also when
/// the run unwinds (a panic while the record is written).
pub struct DeviceLease {
    device: Option<Arc<dyn Device>>,
    failed: bool,
}

impl DeviceLease {
    pub fn new(device: Arc<dyn Device>) -> DeviceLease {
        // Leaked unless the run is marked clean: a panic anywhere before that point leaks it too.
        DeviceLease { device: Some(device), failed: true }
    }

    /// A clone for one use; do not keep it across the record's writing.
    pub fn device(&self) -> Arc<dyn Device> {
        self.device.clone().expect("the lease holds its device until dropped")
    }

    pub fn mark_clean(&mut self) {
        self.failed = false;
    }

    pub fn is_clean(&self) -> bool {
        !self.failed
    }

    pub fn strong_count(&self) -> usize {
        Arc::strong_count(self.device.as_ref().expect("the lease holds its device until dropped"))
    }

    /// Drops the old guarded handle and opens again only when no record owner can still use it.
    pub fn reopen(self, guard: Arc<GuardedDevice>, opener: impl FnOnce() -> Arc<dyn Device>) -> Result<Arc<GuardedDevice>, String> {
        let guard_device: Arc<dyn Device> = guard.clone();
        let same_device = Arc::ptr_eq(self.device.as_ref().expect("the lease holds its device until dropped"), &guard_device);
        drop(guard_device);
        if !same_device {
            drop(guard);
            return Err("the guarded handle does not belong to this device lease".to_owned());
        }
        if let Some(reason) = record_latch_reason() {
            drop(guard);
            return Err(format!("the record latch is set ({reason})"));
        }
        if !self.is_clean() {
            drop(guard);
            return Err("the device lease is not clean".to_owned());
        }
        drop(guard);
        let owners = self.strong_count();
        if owners != 1 {
            return Err(format!("the device still has {owners} strong owners; expected only the lease"));
        }
        drop(self);
        Ok(open_record_guard(opener))
    }
}

impl Drop for DeviceLease {
    fn drop(&mut self) {
        // shortcut: the wedged handle is leaked so its teardown does not touch the control port; a power cycle is needed anyway.
        if self.failed {
            std::mem::forget(self.device.take());
        }
    }
}

/// Runs the raw group as the record's last group, and marks the lease clean only when neither it,
/// the restore nor any earlier group failed. Returns why the group stopped (read after the restore) and the
/// restore's error.
pub fn run_raw_group_leased(lease: &mut DeviceLease, groups: &mut GroupRun, description: &channels::Description, plan: &MeasurementPlan) -> (Option<String>, Option<String>) {
    let (mut stopped, mut restored) = (None, None);
    let device = lease.device();
    groups.run("raw_coercion", &raw_group_keys(description), || {
        let (group, stop, restore_error) = measure_raw_group(device.clone(), description, plan)?;
        (stopped, restored) = (stop, restore_error);
        Ok(group)
    });
    drop(device);
    if stopped.is_none() && restored.is_none() && groups.failed().is_empty() {
        lease.mark_clean();
    }
    (stopped, restored)
}

/// A measurement of one Provider group: the same shape for each, so a record run can name and key it.
pub type ProviderMeasure = fn(Arc<dyn Device>, &MeasurementPlan) -> Result<MeasurementGroup, String>;

/// The Provider groups in the order the record runs them, each with the value keys it supplies.
pub fn provider_groups() -> [(&'static str, ProviderMeasure, &'static [&'static str]); 8] {
    [
        ("min_timed_command_lead", measure_min_timed_command_lead, &["radio.timing.min_timed_command_lead_ns"]),
        ("rx_start_lead", measure_rx_start_lead, &["radio.timing.rx_start_lead_ns"]),
        ("rx_throughput", measure_rx_throughput, &["radio.perf.rx_bytes_per_s"]),
        ("overflow_restart_gap", measure_overflow_restart_gap, &["radio.timing.overflow_restart_gap_ns"]),
        ("tx_throughput", measure_tx_throughput, &["radio.perf.tx_bytes_per_s"]),
        ("full_duplex", measure_full_duplex, &["radio.full_duplex", "radio.hardware_time"]),
        // The companion groups come after every group that decides a value, and carry no value key: a failure of one is its own.
        ("rx_start_lead_with_tx", measure_rx_start_lead_with_tx, &[]),
        ("overflow_restart_gap_with_tx", measure_overflow_restart_gap_with_tx, &[]),
    ]
}

/// The value keys the raw group supplies: each channel's gain, antenna and frequency keys and each stream's rate.
pub fn raw_group_keys(description: &channels::Description) -> Vec<String> {
    unmeasured_values(description)
        .into_iter()
        .map(|value| match value {
            ValueRecord::Measured { key, .. } | ValueRecord::Unmeasured { key, .. } => key.as_str().to_owned(),
        })
        .filter(|key| {
            ["gain_db", "gain_step_db", "antenna", "frequency_hz", "frequency_step_hz", "sample_rate_hz"].iter().any(|leaf| key.ends_with(&format!(".{leaf}")))
                && ["radio.rx.", "radio.tx."].iter().any(|prefix| key.starts_with(prefix))
        })
        .collect()
}

/// Whether the record's raw probes can run on `selector`'s layout. They drive device channel 0, slot A, at 1 GHz, so with a
/// selector they run only when its receive and transmit channel 0 (each when named) are slot A on a UBX or OBX; otherwise
/// the error says what the layout has instead, and no probe touches the device.
pub fn raw_probes_applicable(selector: Option<&Json>) -> Result<(), String> {
    let Some(selector) = selector else { return Ok(()) };
    for key in ["rx", "tx"] {
        if let Some(element) = selector.get(key).and_then(Json::as_array).and_then(|elements| elements.first()).and_then(Json::as_str) {
            if !["0:A:ubx:0", "0:A:obx:0"].contains(&channels::split_entry(element).0) {
                return Err(format!("the raw probes drive slot A's UBX or OBX at 1 GHz, and this layout's `{key}` channel 0 is `{element}`"));
            }
        }
    }
    Ok(())
}

/// Runs the record's raw probes in `groups`, or, when `applicable` is an error, none of them: each is recorded as an
/// observation that it did not apply to the layout (not a failure), and no call reaches the device.
pub fn run_raw_probes(groups: &mut GroupRun, probes: &[(&str, fn())], applicable: Result<(), String>) {
    for (name, probe) in probes {
        match &applicable {
            Ok(()) => groups.probe(name, *probe),
            Err(reason) => groups.probe(name, || push_raw_observation(name, 1, json!({ "status": "inapplicable_to_this_layout", "reason": reason }))),
        }
    }
}

/// A probe's arrays longer than this are summarised in the record and kept whole in a rows file.
const SUMMARISED_ARRAY_LEN: usize = 20;

/// Summarises every array of more than `SUMMARISED_ARRAY_LEN` elements in `value`: the count, the
/// minimum, median and maximum of numbers, the counts of a class-like field, the first and last rows
/// and the rows that carry an error. The whole of each such array goes to `sink` as
/// `(path, index, row)`, for a rows file outside the record (stage 3c-2c, record size).
fn summarise_value(value: &Json, path: &str, sink: &mut Vec<(String, usize, Json)>) -> Json {
    match value {
        Json::Array(rows) if rows.len() > SUMMARISED_ARRAY_LEN => {
            for (index, row) in rows.iter().enumerate() {
                sink.push((path.to_owned(), index, row.clone()));
            }
            let mut summary = serde_json::Map::new();
            summary.insert("summarised_rows".to_owned(), json!(rows.len()));
            summary.insert("rows_path".to_owned(), json!(path));
            let numbers: Vec<f64> = rows.iter().filter_map(Json::as_f64).collect();
            if numbers.len() == rows.len() {
                let mut sorted = numbers;
                sorted.sort_by(f64::total_cmp);
                summary.insert("min".to_owned(), json!(sorted[0]));
                summary.insert("median".to_owned(), json!(sorted[sorted.len() / 2]));
                summary.insert("max".to_owned(), json!(sorted[sorted.len() - 1]));
            }
            let mut counts = serde_json::Map::new();
            for field in ["class", "classification", "kind", "call", "code", "direction"] {
                let mut by_value: BTreeMap<String, u64> = BTreeMap::new();
                for row in rows {
                    if let Some(text) = row.get(field).and_then(Json::as_str) {
                        *by_value.entry(text.to_owned()).or_default() += 1;
                    }
                }
                if !by_value.is_empty() {
                    counts.insert(field.to_owned(), json!(by_value));
                }
            }
            if !counts.is_empty() {
                summary.insert("counts".to_owned(), Json::Object(counts));
            }
            let mut ignore = Vec::new();
            let mut small = |row: &Json, label: String| summarise_value(row, &label, &mut ignore);
            summary.insert("first".to_owned(), json!(rows.iter().take(3).enumerate().map(|(i, row)| small(row, format!("{path}[{i}]"))).collect::<Vec<_>>()));
            summary.insert("last".to_owned(), json!(rows.iter().enumerate().skip(rows.len() - 3).map(|(i, row)| small(row, format!("{path}[{i}]"))).collect::<Vec<_>>()));
            let outliers: Vec<Json> = rows
                .iter()
                .enumerate()
                .filter(|(_, row)| ["error", "apply_error"].iter().any(|field| row.get(*field).is_some_and(|found| !found.is_null())))
                .take(5)
                .map(|(i, row)| small(row, format!("{path}[{i}]")))
                .collect();
            if !outliers.is_empty() {
                summary.insert("outliers".to_owned(), json!(outliers));
            }
            Json::Object(summary)
        }
        Json::Array(rows) => Json::Array(rows.iter().enumerate().map(|(index, row)| summarise_value(row, &format!("{path}[{index}]"), sink)).collect()),
        Json::Object(fields) => {
            Json::Object(fields.iter().map(|(name, field)| (name.clone(), summarise_value(field, &if path.is_empty() { name.clone() } else { format!("{path}.{name}") }, sink))).collect())
        }
        other => other.clone(),
    }
}

/// A probe's observation with its long arrays summarised; the whole rows go to `<rows_dir>/<name>.jsonl`.
fn summarise_observation(mut row: Observation, rows_dir: Option<&Path>) -> Observation {
    let mut sink = Vec::new();
    let result = summarise_value(&Json::Object(row.result.clone().into_iter().collect()), "", &mut sink);
    if let Json::Object(fields) = result {
        row.result = fields.into_iter().collect();
    }
    if let (Some(dir), false) = (rows_dir, sink.is_empty()) {
        let written = std::fs::create_dir_all(dir).and_then(|()| {
            let mut file = std::fs::File::create(dir.join(format!("{}.jsonl", row.name)))?;
            for (path, index, whole) in &sink {
                writeln!(file, "{}", json!({ "path": path, "index": index, "row": whole }))?;
            }
            Ok(())
        });
        row.note = Some(match written {
            Ok(()) => format!("the whole rows of each summarised array are in {}/{}.jsonl", dir.display(), row.name),
            Err(error) => format!("the summarised rows could not be written: {error}"),
        });
    }
    row
}

/// Runs the record's groups one by one. A group or raw probe that returns `Err` or panics is a
/// failed group: its keys are `unmeasured` with the failure, an observation keeps the failure, and
/// the next group runs. After each group the values and observations so far go to a `.partial.json`
/// beside the record, for diagnosis only.
pub struct GroupRun {
    measured: MeasurementGroup,
    completed: Vec<String>,
    failed: Vec<(String, String)>,
    probes: BTreeSet<String>,
    partial: Option<PathBuf>,
    rows_dir: Option<PathBuf>,
}

impl GroupRun {
    pub fn new(output: Option<&Path>) -> GroupRun {
        let partial = output.map(|path| {
            let mut name = path.as_os_str().to_owned();
            name.push(".partial.json");
            PathBuf::from(name)
        });
        let rows_dir = output.map(|path| {
            let mut name = path.as_os_str().to_owned();
            name.push(".rows");
            PathBuf::from(name)
        });
        GroupRun { measured: MeasurementGroup::default(), completed: Vec::new(), failed: Vec::new(), probes: BTreeSet::new(), partial, rows_dir }
    }

    pub fn partial_path(&self) -> Option<&Path> {
        self.partial.as_deref()
    }

    pub fn failed(&self) -> &[(String, String)] {
        &self.failed
    }

    /// The raw probes that ran (pushed an observation) or failed: the set the record expects whole.
    pub fn probes(&self) -> &BTreeSet<String> {
        &self.probes
    }

    pub fn panic_text(payload: Box<dyn std::any::Any + Send>) -> String {
        match payload.downcast::<String>() {
            Ok(text) => format!("panic: {text}"),
            Err(payload) => payload.downcast_ref::<&str>().map_or_else(|| "panic with a non-text payload".to_owned(), |text| format!("panic: {text}")),
        }
    }

    /// Records a failure that is no group's: the device could not be opened or described.
    pub fn record_failure(&mut self, name: &str, error: String) {
        self.fail(name, &[], error);
        self.write_partial();
    }

    fn fail(&mut self, name: &str, keys: &[String], error: String) {
        for key in keys {
            if let Ok(key) = Key::parse(key) {
                self.measured.values.push(ValueRecord::Unmeasured { key, reason: format!("Phase 8 stage 3c-2c: group `{name}` failed: {error}") });
            }
        }
        if let Ok(row) = observation(format!("group_failure_{name}"), RAW_TEST, None, 1, json!({ "group": name, "error": error })) {
            self.measured.observations.push(row);
        }
        self.failed.push((name.to_owned(), error));
    }

    /// Runs one group; a failure becomes `unmeasured` rows for `keys`.
    pub fn run(&mut self, name: &str, keys: &[String], measure: impl FnOnce() -> Result<MeasurementGroup, String>) {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(measure)) {
            Ok(Ok(group)) => match self.measured.append(group) {
                Ok(()) => self.completed.push(name.to_owned()),
                Err(error) => self.fail(name, keys, error),
            },
            Ok(Err(error)) => self.fail(name, keys, error),
            Err(payload) => self.fail(name, keys, Self::panic_text(payload)),
        }
        self.write_partial();
    }

    /// Reopened measurements replace the base row with a conservative combination, never a duplicate key.
    pub fn run_reopened(&mut self, name: &str, keys: &[String], mode: ReopenedMerge, measure: impl FnOnce() -> Result<MeasurementGroup, String>) {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(measure));
        let result = match outcome {
            Ok(result) => result,
            Err(payload) => Err(Self::panic_text(payload)),
        };
        match result {
            Ok(group) => match self.measured.merge_reopened(group, keys, mode) {
                Ok(()) => self.completed.push(name.to_owned()),
                Err(error) => self.record_reopened_failure(name, keys, error),
            },
            Err(error) => self.record_reopened_failure(name, keys, error),
        }
        self.write_partial();
    }

    /// A skipped reopen cannot leave the earlier value as if it were the complete evidence.
    pub fn skip_reopened(&mut self, keys: &[String], reason: &str) {
        self.measured.invalidate_values(keys, reason);
        self.measured
            .observations
            .push(observation("provider_reopen", "tests/hardware.rs::hw_measurements_record", None, 1, json!({ "status": "skipped", "reason": reason })).expect("the reopen observation is valid"));
        self.write_partial();
    }

    pub fn fail_reopened(&mut self, name: &str, keys: &[String], error: String) {
        self.record_reopened_failure(name, keys, error);
        self.write_partial();
    }

    fn record_reopened_failure(&mut self, name: &str, keys: &[String], error: String) {
        self.measured.invalidate_values(keys, &format!("reopened group `{name}` failed: {error}"));
        if let Ok(row) = observation(format!("group_failure_{name}"), RAW_TEST, None, 1, json!({ "group": name, "error": error })) {
            self.measured.observations.push(row);
        }
        self.failed.push((name.to_owned(), error));
    }

    /// The pair of the two measured throughput limits, run once both values are decided (stage 3e): a group of its own with no
    /// value key, so its failure is its own. A latched record does not run it.
    pub fn run_duplex_pair(&mut self, plan: &MeasurementPlan, wire_bytes: u64, device: impl FnOnce() -> Arc<dyn Device>) {
        let limits = duplex_limits(&self.measured);
        self.run("duplex_at_the_measured_limits", &[], || match record_latch_reason() {
            Some(reason) => Err(format!("not run: the device handle is latched ({reason}); nothing is sent to it")),
            None => measure_duplex_at_limits(device(), plan, limits, wire_bytes),
        });
    }

    /// Runs one raw hardware probe, which pushes its observation on this thread; a panic is a failed probe.
    pub fn probe(&mut self, name: &str, run: impl FnOnce()) {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
        for row in take_raw_observations() {
            self.probes.insert(row.name.clone());
            self.measured.observations.push(summarise_observation(row, self.rows_dir.as_deref()));
        }
        match outcome {
            Ok(()) => self.completed.push(name.to_owned()),
            Err(payload) => {
                self.probes.insert(name.to_owned());
                self.fail(name, &[], Self::panic_text(payload));
            }
        }
        self.write_partial();
    }

    fn write_partial(&self) {
        let Some(path) = &self.partial else { return };
        let document = json!({
            "completed": self.completed,
            "failed": self.failed.iter().map(|(group, error)| json!({ "group": group, "error": error })).collect::<Vec<_>>(),
            "values": self.measured.values,
            "observations": self.measured.observations,
        });
        match serde_json::to_vec_pretty(&document) {
            Ok(bytes) => {
                if let Err(error) = std::fs::write(path, bytes) {
                    println!("partial record {}: {error}", path.display());
                }
            }
            Err(error) => println!("partial record {}: {error}", path.display()),
        }
    }

    /// The groups' values and observations, taken.
    pub fn take(&mut self) -> MeasurementGroup {
        std::mem::take(&mut self.measured)
    }

    pub fn remove_partial(&self) {
        if let Some(path) = &self.partial {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// One group returns only comparable value rows and observations; fake records replace the
/// rows with `unmeasured` while preserving these observations.
#[derive(Clone, Debug, Default)]
pub struct MeasurementGroup {
    pub conditions: Vec<Condition>,
    pub values: Vec<ValueRecord>,
    pub observations: Vec<Observation>,
}

impl MeasurementGroup {
    pub fn append(&mut self, mut other: MeasurementGroup) -> Result<(), String> {
        for condition in other.conditions.drain(..) {
            if let Some(existing) = self.conditions.iter().find(|row| row.id == condition.id) {
                if existing != &condition {
                    return Err(format!("measurement condition `{}` changed within one record", condition.id));
                }
            } else {
                self.conditions.push(condition);
            }
        }
        self.values.append(&mut other.values);
        self.observations.append(&mut other.observations);
        Ok(())
    }

    fn invalidate_values(&mut self, keys: &[String], reason: &str) {
        for key in keys {
            let parsed = Key::parse(key).expect("a reopened key is valid");
            let mut found = false;
            for value in &mut self.values {
                if record_key(value) == &parsed {
                    *value = ValueRecord::Unmeasured { key: parsed.clone(), reason: reason.to_owned() };
                    found = true;
                }
            }
            if !found {
                self.values.push(ValueRecord::Unmeasured { key: parsed, reason: reason.to_owned() });
            }
        }
    }

    fn merge_reopened(&mut self, mut reopened: MeasurementGroup, keys: &[String], mode: ReopenedMerge) -> Result<(), String> {
        reopened.mark_reopened();
        for (index, condition) in reopened.conditions.iter().enumerate() {
            if reopened.conditions[..index].iter().any(|previous| previous.id == condition.id) || self.conditions.iter().any(|previous| previous.id == condition.id) {
                return Err(format!("reopened condition `{}` is duplicated", condition.id));
            }
        }
        for key in keys {
            if reopened.values.iter().filter(|value| record_key(value).as_str() == key).count() != 1 {
                return Err(format!("reopened measurement must provide exactly one `{key}` value"));
            }
            if self.values.iter().filter(|value| record_key(value).as_str() == key).count() != 1 {
                return Err(format!("base measurement must provide exactly one `{key}` value"));
            }
        }
        let replacements: Vec<_> = keys
            .iter()
            .map(|key| {
                let base = self.values.iter().find(|value| record_key(value).as_str() == key).expect("validated base value");
                let reopened = reopened.values.iter().find(|value| record_key(value).as_str() == key).expect("validated reopened value");
                combine_reopened_value(base, reopened, key, mode)
            })
            .collect();
        let additions = MeasurementGroup { conditions: reopened.conditions, values: Vec::new(), observations: reopened.observations };
        self.append(additions)?;
        for (key, replacement) in keys.iter().zip(replacements) {
            let parsed = Key::parse(key).map_err(|error| error.to_string())?;
            *self.values.iter_mut().find(|value| record_key(value) == &parsed).expect("validated base value") = replacement;
        }
        Ok(())
    }

    fn mark_reopened(&mut self) {
        let ids: BTreeMap<String, String> = self.conditions.iter().map(|condition| (condition.id.clone(), format!("reopened-{}", condition.id))).collect();
        for condition in &mut self.conditions {
            condition.id = ids[&condition.id].clone();
            condition.reopened = true;
        }
        for value in &mut self.values {
            if let ValueRecord::Measured { condition, .. } = value {
                if let Some(reopened) = ids.get(condition) {
                    *condition = reopened.clone();
                }
            }
        }
        for row in &mut self.observations {
            row.name = format!("reopened_{}", row.name);
            if let Some(condition) = row.condition.as_mut() {
                if let Some(reopened) = ids.get(condition) {
                    *condition = reopened.clone();
                }
            }
            let mut result = Json::Object(std::mem::take(&mut row.result).into_iter().collect());
            rewrite_condition_ids(&mut result, &ids);
            if let Json::Object(result) = result {
                row.result = result.into_iter().collect();
            }
        }
    }
}

fn record_key(value: &ValueRecord) -> &Key {
    match value {
        ValueRecord::Measured { key, .. } | ValueRecord::Unmeasured { key, .. } => key,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReopenedMerge {
    Minimum,
    Maximum,
}

fn combine_reopened_value(base: &ValueRecord, reopened: &ValueRecord, key: &str, mode: ReopenedMerge) -> ValueRecord {
    let parsed = Key::parse(key).expect("the reopened key is valid");
    if let ValueRecord::Unmeasured { reason, .. } = reopened {
        return ValueRecord::Unmeasured { key: parsed, reason: format!("reopened measurement is unmeasured: {reason}") };
    }
    if let ValueRecord::Unmeasured { reason, .. } = base {
        return ValueRecord::Unmeasured { key: parsed, reason: format!("base measurement is unmeasured: {reason}") };
    }
    let (ValueRecord::Measured { worst: model::Worst::Number(base_worst), .. }, ValueRecord::Measured { worst: model::Worst::Number(reopened_worst), .. }) = (base, reopened) else {
        return ValueRecord::Unmeasured { key: parsed, reason: "base and reopened measurements must both be measured numeric values".to_owned() };
    };
    if !base_worst.is_finite() || !reopened_worst.is_finite() {
        return ValueRecord::Unmeasured { key: parsed, reason: "base and reopened measurements must be finite".to_owned() };
    }
    match mode {
        ReopenedMerge::Minimum if base_worst <= reopened_worst => base.clone(),
        ReopenedMerge::Maximum if base_worst >= reopened_worst => base.clone(),
        _ => reopened.clone(),
    }
}

fn rewrite_condition_ids(value: &mut Json, ids: &BTreeMap<String, String>) {
    match value {
        Json::String(text) => {
            if let Some(reopened) = ids.get(text) {
                *text = reopened.clone();
            }
        }
        Json::Array(rows) => {
            for row in rows {
                rewrite_condition_ids(row, ids);
            }
        }
        Json::Object(fields) => {
            for field in fields.values_mut() {
                rewrite_condition_ids(field, ids);
            }
        }
        _ => {}
    }
}

/// The booked interval and expected record for one sequential trial in a Run.
#[derive(Clone, Debug)]
pub struct TrialPlan {
    pub start_tick: i64,
    pub end_tick: i64,
    pub admitted: bool,
    pub expected_target: Option<TimePoint>,
    pub expected_samples: u64,
    pub expected_end_tick: i64,
    pub booked_tick: Option<i64>,
    pub completion: TrialCompletion,
    pub capture_index: Option<usize>,
    pub capture_target: Option<TimePoint>,
    pub cold_capture: bool,
}

fn default_timing() -> ezsdr_radio::TimingEnvelope {
    ezsdr_radio::x3xx::timing()
}

fn candidate_timing(field: &str, value: u64) -> Result<ezsdr_radio::TimingEnvelope, String> {
    let value = i64::try_from(value).map_err(|_| format!("{field} candidate exceeds i64"))?;
    let mut timing = default_timing();
    match field {
        "min_timed_command_lead_ns" => timing.min_timed_command_lead_ns = value,
        "rx_start_lead_ns" => timing.rx_start_lead_ns = value,
        _ => return Err(format!("unsupported candidate timing field `{field}`")),
    }
    Ok(timing)
}

fn candidate_session(device: Arc<dyn Device>, timing: ezsdr_radio::TimingEnvelope) -> Result<(Run, super::TempDir), String> {
    candidate_session_asking(device, timing, super::rx0)
}

/// A Session that asks for what `asking` names at `connect` (RM-30: no channel is in a stream unless asked).
fn candidate_session_asking(device: Arc<dyn Device>, timing: ezsdr_radio::TimingEnvelope, asking: impl Fn(&Json) -> ezsdr_kernel::session::InitialRequests) -> Result<(Run, super::TempDir), String> {
    let dir = super::TempDir::new();
    let mut doc = super::bench_profile(&*device, &dir, Json::Object(Default::default()), super::bench_envelope(&*device), true);
    let initial = asking(&doc);
    // The band reaches as wide as the fastest transmit rate asked for (RM-19).
    let rate = initial.values().flatten().filter(|(key, _)| key.as_str().starts_with("radio.tx.s")).filter_map(|(_, value)| match value {
        ezsdr_kernel::spec::Scalar::Num(rate) => Some(rate.get()),
        _ => None,
    });
    doc["environment"]["radio.rf_envelope"] = super::bench_envelope_at(&*device, rate.fold(2e6, f64::max))["radio.rf_envelope"].clone();
    let run = Run::connect(&doc, &initial, super::assembly(&doc, device, Default::default(), |radio| radio.with_measurement_timing(timing)), Declared::default()).map_err(|error| error.to_string())?;
    Ok((run, dir))
}

fn ticks_for_ns(ns: u64, master_clock_hz: u64) -> Result<i64, String> {
    let ticks = (u128::from(ns) * u128::from(master_clock_hz)).div_ceil(1_000_000_000);
    i64::try_from(ticks).map_err(|_| "device-tick conversion overflow".to_owned())
}

fn root_now(run: &Run) -> Result<(ClockDomainId, i64), String> {
    let now = run.now();
    let domain = now.domain();
    Ok((domain, now.ticks_in(domain).map_err(|error| error.to_string())?))
}

/// Why a Spec Run that validate or prepare refused has no T0: its termination. `None` for a Run that started.
fn rejected_run_reason(run: &Run) -> Option<String> {
    if run.start_instant().is_some() {
        return None;
    }
    Some(match run.state() {
        RunState::CleanedUp { termination } => format!("{termination:?}"),
        other => format!("the Run has no T0 and is {other:?}"),
    })
}

/// [`rejected_run_reason`] for [`super::start_spec`]'s result: a Run that ended at creation is its termination.
fn rejected_start_reason(started: &Result<Run, Box<Manifest>>) -> Option<String> {
    match started {
        Ok(run) => rejected_run_reason(run),
        Err(ended) => Some(format!("{:?}", ended.termination.reason)),
    }
}

fn stream_clock(run: &Run, direction: Direction) -> Result<SampleClockRecord, String> {
    let suffix = match direction {
        Direction::Rx => "usrp/rx/s0",
        Direction::Tx => "usrp/tx/s0",
    };
    run.sample_clocks()
        .into_iter()
        .rev()
        .find(|clock| clock.stream().is_some_and(|s| s.to_string().ends_with(suffix)) && clock.ended_at.is_none())
        .ok_or_else(|| format!("no active {direction:?} stream-0 SampleClock"))
}

fn sample_at_or_after(clock: &SampleClockRecord, root_tick: i64) -> Result<(TimePoint, i64), String> {
    let origin = clock.origin.ticks_in(clock.root).map_err(|error| error.to_string())?;
    let offset = i128::from(root_tick) - i128::from(origin);
    let num = i128::from(clock.root_ticks_per_tick.num());
    let den = i128::from(clock.root_ticks_per_tick.den());
    let sample = if offset <= 0 { 0 } else { (offset * den + num - 1) / num };
    let root = i128::from(origin) + (sample * num + den - 1) / den;
    let sample = i64::try_from(sample).map_err(|_| "sample target overflow".to_owned())?;
    let root = i64::try_from(root).map_err(|_| "root target overflow".to_owned())?;
    Ok((TimePoint::new(clock.domain, sample), root))
}

fn sample_root_tick(clock: &SampleClockRecord, sample_tick: i64) -> Result<i64, String> {
    let origin = clock.origin.ticks_in(clock.root).map_err(|error| error.to_string())?;
    let num = i128::from(clock.root_ticks_per_tick.num());
    let den = i128::from(clock.root_ticks_per_tick.den());
    let scaled = i128::from(sample_tick) * num;
    if scaled.rem_euclid(den) != 0 {
        return Err("sample instant is not an integral device tick".to_owned());
    }
    i64::try_from(i128::from(origin) + scaled / den).map_err(|_| "sample root tick overflow".to_owned())
}

fn sample_target(run: &Run, direction: Direction, lead_ns: u64, device: &dyn Device) -> Result<(TimePoint, i64), String> {
    let clock = stream_clock(run, direction)?;
    let (root, now) = root_now(run)?;
    if root != clock.root {
        return Err("Run now and stream clock have different roots".to_owned());
    }
    sample_at_or_after(&clock, now.checked_add(ticks_for_ns(lead_ns, device.master_clock_rate())?).ok_or("target root tick overflow")?)
}

fn effective_lead_ns(target_root: i64, receipt_time: TimePoint, root: ClockDomainId, master_clock_hz: u64) -> Result<(i64, i64), String> {
    let receipt_tick = receipt_time.ticks_in(root).map_err(|error| error.to_string())?;
    let lead_ns = i64::try_from((i128::from(target_root) - i128::from(receipt_tick)) * 1_000_000_000 / i128::from(master_clock_hz)).map_err(|_| "effective lead overflow".to_owned())?;
    Ok((receipt_tick, lead_ns))
}

fn advance_root(run: &mut Run, root: ClockDomainId, tick: i64) -> Result<(), String> {
    run.advance_to(TimePoint::new(root, tick)).map_err(|error| error.to_string())
}

/// Advances to the transmit clock a Session asked for at connect, so a burst sent then is on time.
pub fn await_tx(run: &mut Run) {
    super::past_t0(run, super::ms(1));
    super::past_tx_origin(run);
}

pub fn start_repeat(run: &mut Run, bytes: &[u8]) -> Result<(), String> {
    let entry = run.submit(super::verb("start_repeat", super::resource("radio/tx/s0"), None, &[]), Some(bytes)).map_err(|error| error.to_string())?;
    if !super::admitted(&entry) {
        return Err(format!("repeat was not admitted: {:?}", entry.outcome));
    }
    Ok(())
}

fn tx_trial(run: &mut Run, device: &dyn Device, bytes: &[u8], samples: u64, lead_ns: u64, interval_ns: u64) -> Result<(TrialPlan, i64), String> {
    let (target, target_root) = sample_target(run, Direction::Tx, lead_ns, device)?;
    let entry = run.submit(super::verb("send", super::resource("radio/tx/s0"), Some(target), &[]), Some(bytes)).map_err(|error| error.to_string())?;
    let clock = stream_clock(run, Direction::Tx)?;
    let (receipt_tick, effective_lead_ns) = effective_lead_ns(target_root, entry.time, clock.root, device.master_clock_rate())?;
    let root = clock.root;
    let end_sample = target
        .ticks_in(clock.domain)
        .map_err(|error| error.to_string())?
        .checked_add(i64::try_from(samples).map_err(|_| "burst sample count exceeds i64".to_owned())?)
        .ok_or("burst end sample overflow")?;
    let expected_end_tick = sample_root_tick(&clock, end_sample)?;
    let end_tick = expected_end_tick.checked_add(ticks_for_ns(interval_ns, device.master_clock_rate())?).ok_or("trial end tick overflow")?;
    advance_root(run, root, end_tick)?;
    Ok((
        TrialPlan {
            start_tick: receipt_tick,
            end_tick,
            admitted: super::admitted(&entry),
            expected_target: Some(target),
            expected_samples: samples,
            expected_end_tick,
            booked_tick: Some(receipt_tick),
            completion: TrialCompletion::TransmitBurstAck,
            capture_index: None,
            capture_target: None,
            cold_capture: false,
        },
        effective_lead_ns,
    ))
}

fn duplex_condition(id: &str) -> Condition {
    Condition {
        id: id.to_owned(),
        streams: vec![stream_condition(Direction::Rx, 0, vec![0], 1e6), stream_condition(Direction::Tx, 0, vec![0], 1e6)],
        concurrent: vec![stream_ref(Direction::Rx, 0), stream_ref(Direction::Tx, 0)],
        reopened: false,
    }
}

fn rx_condition(id: &str, rate: f64) -> Condition {
    Condition { id: id.to_owned(), streams: vec![stream_condition(Direction::Rx, 0, vec![0], rate)], concurrent: vec![], reopened: false }
}

/// `profile`'s transmit-only asking with transmit stream 0 at `rate_hz`; the profile's own default rate (1 MS/s) asks for nothing more.
fn tx_asking_at(profile: &Json, rate_hz: u64) -> ezsdr_kernel::session::InitialRequests {
    let initial = super::tx_only(profile);
    if rate_hz == 1_000_000 {
        return initial;
    }
    super::with_initial(initial, &[("radio.tx.s0.sample_rate_hz", ezsdr_kernel::spec::Scalar::try_from(rate_hz as f64).expect("a transmit rate"))])
}

/// Provider-path `radio.timing.min_timed_command_lead_ns` sweep (UR-21), one condition per transmit rate of the plan
/// (the record's own run is 1 MS/s alone, condition `tx-1msps`).
pub fn measure_min_timed_command_lead(device: Arc<dyn Device>, plan: &MeasurementPlan) -> Result<MeasurementGroup, String> {
    plan.validate()?;
    let (bytes, _) = super::waveform_of(&super::pn(100));
    let mut candidates = BTreeMap::new();
    let mut conditions = Vec::new();
    let mut rows = Vec::new();
    let mut total = 0usize;
    for rate in &plan.timed_command_tx_rates_hz {
        let condition = tx_rate_id(*rate);
        let mut stages = Vec::new();
        for value in &plan.timed_command_leads_ns {
            let (mut run, _dir) = candidate_session_asking(device.clone(), candidate_timing("min_timed_command_lead_ns", *value)?, |profile| tx_asking_at(profile, *rate))?;
            await_tx(&mut run);
            let mut trials: Vec<TrialPlan> = Vec::new();
            let mut effective = Vec::new();
            for _ in 0..plan.step_trials {
                let (trial, lead) = tx_trial(&mut run, &*device, &bytes, 100, *value, plan.interval_ns)?;
                if let Some(previous) = trials.last_mut() {
                    previous.end_tick = trial.start_tick;
                }
                trials.push(trial);
                effective.push(Some(lead));
            }
            let manifest = run.finish();
            let evidence = evidence_from_manifest(&manifest, &trials)?;
            let classes: Vec<_> = evidence.iter().map(classify_trial).collect();
            rows.push(tx_candidate_stage_json(&condition, *value, &classes, &effective, &evidence));
            stages.push(CandidateStage { value: *value, trials: classes });
            total += plan.step_trials;
        }
        candidates.insert(condition.clone(), stages);
        conditions.push(tx_rate_condition(&condition, *rate));
    }
    let summary = summarize_candidates(SummaryMode::MinimumLead, &candidates, plan.step_trials)?;
    let measured = numeric_value("radio.timing.min_timed_command_lead_ns", &summary, &candidates, plan.step_trials, "tests/hardware.rs::hw_measurements_record")?;
    Ok(MeasurementGroup {
        conditions,
        values: vec![measured],
        observations: vec![observation(
            "provider_min_timed_command_lead",
            "tests/hardware.rs::hw_measurements_record",
            (candidates.len() == 1).then(|| candidates.keys().next().cloned()).flatten(),
            observation_trials(total)?,
            json!({ "interval_ns": plan.interval_ns, "candidates": rows }),
        )?],
    })
}

/// The receive-restart conditions of note 47 stage 3: the values unchanged, and a retune across the board's
/// 1 GHz tuning-path boundary on every restart (UBX `db_ubx.cpp:1153-1172`, OBX `obx_expert.cpp:293-300`;
/// the endpoints are on opposite sides and never 1 GHz itself).
pub const RX_START_LEAD_RETUNE_HZ: (f64, f64) = (999_500_000.0, 1_000_500_000.0);

/// One restart of the receive start-lead group: the origin the Module booked (its registered SampleClock, not the device
/// call), the device's `rx_start` tick, the first block after it, and the two reports that make the stage fail. `lead_left_ns`
/// is the remaining lead at every candidate, from the configure record when it holds one, never only from the warning.
#[derive(Clone, Debug)]
struct RxStartTrial {
    expected: Option<i64>,
    origin: Option<i64>,
    first_tick: Option<i64>,
    started: bool,
    late: bool,
    short: bool,
    lead_left_ns: Option<i64>,
}

/// Whether one restart of the group succeeded: no `LATE_COMMAND` and no `START_LEAD_SHORT`, the start issued, and both
/// the device start and the first published block at the booked origin. A late-then-restarted start is a failure even
/// though samples arrive. The first block at the booked origin is also the group's `GAP_BEFORE` check: the Sink sets that
/// flag only when its first block starts after the requested origin, and the first device block exactly at the booked
/// origin is the same fact, with no capture artifact (which would measure the Sink, not the restart).
fn rx_start_trial_class(trial: &RxStartTrial) -> TrialClass {
    if trial.late || trial.short {
        TrialClass::ProviderFailure
    } else if !trial.started || trial.expected.is_none() {
        TrialClass::Incomplete
    } else if trial.origin != trial.expected || trial.first_tick != trial.expected {
        TrialClass::ProviderFailure
    } else {
        TrialClass::Success
    }
}

/// The device time a restart or a loopback waits for its first sample or its SampleClock (#83: the bound is the device's, not the host's).
pub const DEVICE_WAIT_MS: i64 = 2_000;

/// Advances the Run one millisecond of device time at a time until `done` answers true, or until `limit_ms` of device time has
/// passed since the call (an absolute deadline, fixed at the start), or once the Run has ended (`advance_to` would fail and time
/// would stop); whether `done` did. A host that runs the device's threads late delays the answer, not the bound (#83, plan 30 §4.5).
pub fn advance_until(run: &mut Run, limit_ms: i64, mut done: impl FnMut(&Run) -> bool) -> bool {
    let deadline = super::after(run, super::ms(limit_ms));
    let domain = deadline.domain();
    let end = deadline.ticks_in(domain).unwrap();
    loop {
        if done(run) {
            return true;
        }
        if run.now().ticks_in(domain).unwrap() >= end || matches!(run.state(), RunState::CleanedUp { .. }) {
            return false;
        }
        super::wait(run, super::ms(1));
    }
}

/// The booking both S9's body and `restart_trial` submit: a stream-scoped `Stop`, then the per-channel values when given, each
/// admitted on the control path before anything else is sent.
pub fn book_receive_stop(run: &mut Run, values: Option<(f64, f64)>, channels: usize) -> Result<(), String> {
    let stop = run.submit(SessionAction::Stop { target: Some(super::resource("radio/rx/s0")) }, None).map_err(|error| error.to_string())?;
    if !super::admitted(&stop) {
        return Err(format!("the receive Stop was not admitted: {:?}", stop.outcome));
    }
    if let Some((frequency, gain)) = values {
        let keys: Vec<(String, f64)> = (0..channels).flat_map(|channel| [(format!("radio.rx.c{channel}.frequency_hz"), frequency), (format!("radio.rx.c{channel}.gain_db"), gain)]).collect();
        for (key, value) in keys {
            let key = key.as_str();
            let entry = run.submit(super::set(key, ezsdr_kernel::spec::Value::num(value).ok_or("invalid receive value")?), None).map_err(|error| error.to_string())?;
            if !super::admitted(&entry) {
                return Err(format!("{key} was not admitted on the stopped stream: {:?}", entry.outcome));
            }
        }
    }
    Ok(())
}

/// One restart: a stream-scoped `Stop`, the condition's values (when `set_values`), then an untimed `start_rx`; waits
/// until the start's first sample or the device time bound, then for the SampleClock the Module registered for the restart.
fn restart_trial(run: &mut Run, probe: &super::probe_device::ProbeDevice, lead_ns: u64, values: Option<(f64, f64)>, channels: usize) -> Result<RxStartTrial, String> {
    book_receive_stop(run, values, channels)?;
    let clocks_before = run.sample_clocks().len();
    // The probe keeps a bounded record (PROBE_ROW_LIMIT); a receive at 100 MS/s fills it in a few trials, so each trial reads its own.
    probe.clear_rows();
    let start_index = probe.count("rx_start");
    let start = run.submit(super::verb("start_rx", super::resource("radio/rx/s0"), None, &[]), None).map_err(|error| error.to_string())?;
    if !super::admitted(&start) {
        return Ok(RxStartTrial { expected: None, origin: None, first_tick: None, started: false, late: false, short: false, lead_left_ns: None });
    }
    super::wait(run, super::ms(i64::try_from(lead_ns / 1_000_000).map_err(|_| "receive lead exceeds i64 ms".to_owned())? + 60));
    let mut got = None;
    advance_until(run, DEVICE_WAIT_MS, |_| {
        got = super::probe_device::rx_start_and_sample(probe, start_index);
        got.is_some()
    });
    let (origin, first_tick) = match &got {
        Some(row) => (row["rx_start"]["at"].as_i64(), row["rx_sample"]["outcome"]["first_tick"].as_i64()),
        None => (None, None),
    };
    // The Module registers the restart's SampleClock at its first block (UR-17); its origin is the booked instant.
    let mut expected = None;
    if advance_until(run, DEVICE_WAIT_MS, |run| run.sample_clocks().len() > clocks_before) {
        let clocks = run.sample_clocks();
        expected = clocks
            .iter()
            .rev()
            .find(|clock| clock.stream().is_some_and(|s| s.to_string().ends_with("usrp/rx/s0")) && clock.ended_at.is_none())
            .and_then(|clock| clock.origin.ticks_in(clock.root).ok());
    }
    probe.rows_complete()?;
    Ok(RxStartTrial { expected, origin, first_tick, started: origin.is_some(), late: false, short: false, lead_left_ns: None })
}

/// The tick a `LATE_COMMAND` or `START_LEAD_SHORT` payload names as the planned origin.
fn requested_tick(event: &ezsdr_kernel::event::Event) -> Option<i64> {
    event.payload["requested"]["ticks"].as_i64()
}

/// The remaining lead of one restart's configure, from the configure record: the start attempt's origin minus the last
/// receive `applied` row's `at` before the booked origin (the SampleClock's), in nanoseconds. It is read whether or not
/// a `START_LEAD_SHORT` warning was emitted, and can be negative when the configure ended after the attempt.
fn configure_lead_left(manifest: &Manifest, before: Option<i64>, origin: Option<i64>, master_clock_hz: u64) -> Option<i64> {
    let (before, origin) = (before?, origin?);
    let completion = super::section(manifest, "applied")
        .as_array()?
        .iter()
        .filter(|row| row["key"].as_str().is_some_and(|key| key.starts_with("radio.rx.")))
        .filter_map(|row| row["at"]["ticks"].as_i64())
        .filter(|at| *at < before)
        .max()?;
    i64::try_from((i128::from(origin) - i128::from(completion)) * 1_000_000_000 / i128::from(master_clock_hz)).ok()
}

/// One stage of the receive start-lead group read from the Run's delivered events: each trial is marked late or short when a
/// `radio.LATE_COMMAND` or `radio.START_LEAD_SHORT` event names the trial's origin as its `requested` tick, classified, and
/// written into the stage's JSON row. A trial's remaining lead comes from `configure_lead` first (the configure record, which
/// the caller holds) and from the smallest warning's payload when the record holds no row.
fn restart_stage(condition: &str, value: u64, delivered: &[ezsdr_kernel::event::Event], trials: &mut [RxStartTrial], configure_lead: impl Fn(&RxStartTrial) -> Option<i64>) -> (Json, Vec<TrialClass>) {
    let (late_kind, short_kind) = (super::kind("radio.LATE_COMMAND"), super::kind("radio.START_LEAD_SHORT"));
    let late: Vec<i64> = delivered.iter().filter(|event| event.kind == late_kind).filter_map(requested_tick).collect();
    let short: Vec<(i64, i64)> = delivered.iter().filter(|event| event.kind == short_kind).filter_map(|event| requested_tick(event).zip(event.payload["lead_left_ns"].as_i64())).collect();
    for trial in trials.iter_mut() {
        let short_event = trial.origin.and_then(|origin| short.iter().filter(|(at, _)| *at == origin).map(|(_, lead)| *lead).min());
        if let Some(origin) = trial.origin {
            trial.late = late.contains(&origin);
        }
        trial.short = short_event.is_some();
        trial.lead_left_ns = configure_lead(trial).or(short_event);
    }
    let classes: Vec<TrialClass> = trials.iter().map(rx_start_trial_class).collect();
    let mut stage = candidate_stage_json(condition, value, &classes, &[]);
    if let Some(rows) = stage["trials"].as_array_mut() {
        for (row, trial) in rows.iter_mut().zip(trials.iter()) {
            row["expected_origin"] = json!(trial.expected);
            row["origin"] = json!(trial.origin);
            row["first_tick"] = json!(trial.first_tick);
            row["started"] = json!(trial.started);
            row["late_command"] = json!(trial.late);
            row["start_lead_short"] = json!(trial.short);
            row["lead_left_ns"] = json!(trial.lead_left_ns);
        }
    }
    stage["smallest_lead_left_ns"] = json!(trials.iter().filter_map(|trial| trial.lead_left_ns).min());
    (stage, classes)
}

/// The companion group's Session: the profile's default asking plus `COMPANION_RATE_HZ` for the transmit stream at
/// connect, and the rate the clock then reads back; a profile that cannot express the rate runs the companion at its
/// default and says so.
fn companion_session(device: Arc<dyn Device>, timing: ezsdr_radio::TimingEnvelope) -> Result<(Run, super::TempDir, u64), String> {
    let default_rate = 1_000_000;
    let read_back = |run: &Run| stream_clock(run, Direction::Tx).ok().map(|clock| clock.nominal_rate.num() / clock.nominal_rate.den());
    match candidate_session_asking(device.clone(), timing, asking_with_companion_rate) {
        Ok((run, dir)) => {
            let rate = read_back(&run).unwrap_or(default_rate);
            if rate != COMPANION_RATE_HZ {
                println!("n47 start lead: the companion's transmit rate reads back {rate} S/s, not {COMPANION_RATE_HZ} S/s; its condition names the read-back");
            }
            Ok((run, dir, rate))
        }
        Err(error) => {
            println!("n47 start lead: the transmit rate {COMPANION_RATE_HZ} S/s is not expressible at connect ({error}); the companion runs at the profile's default {default_rate} S/s");
            let (run, dir) = candidate_session_asking(device, timing, super::rx0_tx0)?;
            let rate = read_back(&run).unwrap_or(default_rate);
            Ok((run, dir, rate))
        }
    }
}
/// The companion Session's initial asking: the transmit channel in stream 0 and `COMPANION_RATE_HZ` for its rate.
fn asking_with_companion_rate(profile: &Json) -> ezsdr_kernel::session::InitialRequests {
    let rate = ezsdr_kernel::spec::Scalar::try_from(COMPANION_RATE_HZ as f64).expect("a companion rate");
    super::with_initial(super::rx0_tx0(profile), &[("radio.tx.s0.sample_rate_hz", rate)])
}

/// The receive `start_rx` start lead (UR-25, RM-6): for each candidate lead, restarts of a stopped stream with the
/// values unchanged (`restart-same`) and across the board's 1 GHz tuning-path boundary on every restart
/// (`restart-retune`); a stage succeeds only when no restart is late, reports a short lead, or begins off its booked
/// origin.
pub fn measure_rx_start_lead(device: Arc<dyn Device>, plan: &MeasurementPlan) -> Result<MeasurementGroup, String> {
    rx_start_lead_group(device, plan, false)
}

/// The same group with a transmit stream repeating at `COMPANION_RATE_HZ` in the profile: its own group, an observation
/// that decides no value, so that an error here never discards `measure_rx_start_lead`'s result.
pub fn measure_rx_start_lead_with_tx(device: Arc<dyn Device>, plan: &MeasurementPlan) -> Result<MeasurementGroup, String> {
    rx_start_lead_group(device, plan, true)
}

/// `profile`'s receive asking with the stream at `rate_hz` and carrying `channels` channels (the default 1 MS/s and one channel ask for nothing more).
fn rx_start_asking(profile: &Json, rate_hz: u64, channels: usize) -> ezsdr_kernel::session::InitialRequests {
    let mut extra = Vec::new();
    if channels > 1 {
        extra.push(("radio.rx.c1.stream", ezsdr_kernel::spec::Scalar::from(0)));
    }
    if rate_hz != 1_000_000 {
        extra.push(("radio.rx.s0.sample_rate_hz", ezsdr_kernel::spec::Scalar::try_from(rate_hz as f64).expect("a receive rate")));
    }
    super::with_initial(super::rx0(profile), &extra)
}

/// Why the layout cannot carry a two-channel receive stream across the bench's 1 GHz retune: both of its first two receive channels must be a UBX or an OBX.
fn rx_two_channel_gate(device: &dyn Device) -> Result<(), String> {
    let (rx, _) = super::effective_layout(device);
    let elements: Vec<&str> = rx.as_array().into_iter().flatten().filter_map(Json::as_str).collect();
    if elements.len() < 2 {
        return Err(format!("the layout has {} receive channel(s)", elements.len()));
    }
    for (channel, element) in elements.iter().take(2).enumerate() {
        let board = element.split(':').nth(2).and_then(ezsdr_radio::x3xx::FrontEnd::parse).and_then(ezsdr_radio::x3xx::FrontEnd::board);
        if !matches!(board, Some(ezsdr_radio::x3xx::Board::Ubx | ezsdr_radio::x3xx::Board::Obx)) {
            return Err(format!("receive channel {channel} is `{element}`: the retune across 1 GHz needs a UBX or an OBX"));
        }
    }
    Ok(())
}

fn rx_start_lead_group(device: Arc<dyn Device>, plan: &MeasurementPlan, companion_group: bool) -> Result<MeasurementGroup, String> {
    plan.validate()?;
    if companion_group {
        if let Some(skipped) = companion_inapplicable(&device, "provider_rx_start_lead_with_tx")? {
            return Ok(skipped);
        }
    }
    // The companion group keeps the record's own shape (1 MS/s, one channel); the rates and channels are the solo group's.
    let shapes: Vec<(u64, usize)> = if companion_group { vec![(1_000_000, 1)] } else { plan.rx_start_rates_hz.iter().map(|rate| (*rate, plan.rx_start_channels)).collect() };
    if plan.rx_start_channels == 2 && !companion_group {
        if let Err(reason) = rx_two_channel_gate(&*device) {
            return Ok(MeasurementGroup {
                observations: vec![observation(
                    "provider_rx_start_lead",
                    "tests/hardware.rs::hw_measurements_record",
                    None,
                    1,
                    json!({ "status": "skipped_two_channels_not_runnable", "reason": reason }),
                )?],
                ..MeasurementGroup::default()
            });
        }
    }
    let mut condition_rows = Vec::new();
    let mut candidates: BTreeMap<String, Vec<CandidateStage>> = BTreeMap::new();
    let mut observation_stages = Vec::new();
    let mut total = 0usize;
    let (companion_bytes, _) = super::transmit_waveform(1_000);
    let mut companion_rate = COMPANION_RATE_HZ;
    for (shape_rate_hz, shape_channels) in &shapes {
        for (retune, id) in [(false, "restart-same"), (true, "restart-retune")] {
            let shape = if (*shape_rate_hz, *shape_channels) == (1_000_000, 1) { id.to_owned() } else { format!("{id}-{}-{shape_channels}ch", rate_condition(*shape_rate_hz)) };
            let condition = if companion_group { format!("{shape}-with-tx") } else { shape };
            let mut stages = Vec::new();
            for value in &plan.rx_start_leads_ns {
                let probe = Arc::new(super::probe_device::ProbeDevice::new(device.clone()));
                let timing = candidate_timing("rx_start_lead_ns", *value)?;
                let (mut run, _dir, rate) = if companion_group {
                    let (run, dir, rate) = companion_session(probe.clone(), timing)?;
                    (run, dir, rate)
                } else {
                    let (run, dir) = candidate_session_asking(probe.clone(), timing, |profile| rx_start_asking(profile, *shape_rate_hz, *shape_channels))?;
                    (run, dir, 0)
                };
                if companion_group {
                    companion_rate = rate;
                }
                super::past_t0(&mut run, super::ms(100));
                if companion_group {
                    super::past_tx_origin(&mut run);
                    start_repeat(&mut run, &companion_bytes)?;
                }
                // The setup restart puts the stream on the condition's first values; the trials then restart it.
                let first_frequency = RX_START_LEAD_RETUNE_HZ.0;
                let mut frequency = first_frequency;
                let mut gain = 6.0;
                let setup = restart_trial(&mut run, &probe, *value, Some((frequency, gain)), *shape_channels)?;
                if !setup.started {
                    return Err(format!("{condition} {value}: the setup restart did not begin"));
                }
                let mut trials = Vec::new();
                for index in 0..plan.step_trials {
                    if retune {
                        frequency = if frequency == RX_START_LEAD_RETUNE_HZ.0 { RX_START_LEAD_RETUNE_HZ.1 } else { RX_START_LEAD_RETUNE_HZ.0 };
                        gain = if index % 2 == 0 { 3.0 } else { 6.0 };
                    }
                    let values = retune.then_some((frequency, gain));
                    trials.push(restart_trial(&mut run, &probe, *value, values, *shape_channels)?);
                }
                let manifest = run.finish();
                let master_clock_hz = device.master_clock_rate();
                let (mut stage, classes) =
                    restart_stage(&condition, *value, super::delivered(&manifest)?, &mut trials, |trial| configure_lead_left(&manifest, trial.expected, trial.origin, master_clock_hz));
                if companion_group {
                    stage["companion"] = companion_observation(&manifest, Direction::Tx, companion_rate)?;
                    stage["companion_rate_hz"] = json!(companion_rate);
                }
                observation_stages.push(stage);
                stages.push(CandidateStage { value: *value, trials: classes });
                total += plan.step_trials;
            }
            candidates.insert(condition.clone(), stages);
            condition_rows.push(if companion_group {
                companion_condition_at(&condition, Direction::Rx, 1_000_000, Direction::Tx, companion_rate)
            } else {
                Condition {
                    id: condition.clone(),
                    streams: vec![stream_condition(Direction::Rx, 0, (0..*shape_channels as u32).collect(), *shape_rate_hz as f64)],
                    concurrent: vec![],
                    reopened: false,
                }
            });
        }
    }
    if companion_group {
        return Ok(MeasurementGroup {
            conditions: condition_rows,
            values: vec![],
            observations: vec![observation(
                "provider_rx_start_lead_with_tx",
                "tests/hardware.rs::hw_measurements_record",
                None,
                observation_trials(total)?,
                json!({ "observation_only": true, "interval_ns": plan.interval_ns, "candidates": observation_stages }),
            )?],
        });
    }
    let summary = summarize_candidates(SummaryMode::MinimumLead, &candidates, plan.step_trials)?;
    let measured = numeric_value("radio.timing.rx_start_lead_ns", &summary, &candidates, plan.step_trials, "tests/hardware.rs::hw_measurements_record")?;
    Ok(MeasurementGroup {
        conditions: condition_rows,
        values: vec![measured],
        observations: vec![observation(
            "provider_rx_start_lead",
            "tests/hardware.rs::hw_measurements_record",
            None,
            observation_trials(total)?,
            json!({ "interval_ns": plan.interval_ns, "candidates": observation_stages }),
        )?],
    })
}

/// Submits a capture of `samples` at `target` on the output `rec`; whether the Session admitted it.
fn capture_action(run: &mut Run, target: TimePoint, samples: i64) -> Result<bool, String> {
    let entry =
        run.submit(super::verb("capture", super::output("rec"), Some(target), &[("sink.capture_samples", ezsdr_kernel::spec::Value::from(samples))]), None).map_err(|error| error.to_string())?;
    Ok(super::admitted(&entry))
}

fn tx_rate_condition(id: &str, rate_hz: u64) -> Condition {
    Condition { id: id.to_owned(), streams: vec![stream_condition(Direction::Tx, 0, vec![0], rate_hz as f64)], concurrent: vec![], reopened: false }
}

fn clock_rate_matches(clock: &SampleClockRecord, rate_hz: u64) -> bool {
    u128::from(clock.nominal_rate.num()) == u128::from(rate_hz) * u128::from(clock.nominal_rate.den())
}

fn companion_inapplicable(device: &Arc<dyn Device>, name: &str) -> Result<Option<MeasurementGroup>, String> {
    let dir = super::TempDir::new();
    let doc = super::bench_profile(&**device, &dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
    let layout = description(&radio_binding(&doc)?, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN)?;
    if !layout.rx.is_empty() && !layout.tx.is_empty() {
        return Ok(None);
    }
    Ok(Some(MeasurementGroup {
        observations: vec![observation(
            name,
            "tests/hardware.rs::hw_measurements_record",
            None,
            1,
            json!({ "status": "skipped_no_opposite_direction", "rx_channels": layout.rx.len(), "tx_channels": layout.tx.len() }),
        )?],
        ..MeasurementGroup::default()
    }))
}

#[derive(Clone, Debug)]
pub struct OverflowGap {
    cause: String,
    domain: Option<ClockDomainId>,
    start_sample: Option<i64>,
    len: u64,
    lost: Option<u64>,
    nanoseconds: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct OverflowRestartEstimate {
    gap_end_sample: Option<i64>,
    reader_resume_sample: Option<i64>,
    pub nanoseconds: Option<u64>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct OverflowTrialEvidence {
    pub class: TrialClass,
    pub overflow_count: usize,
    overflow_causes: Vec<String>,
    payload_lost: Vec<Option<u64>>,
    gaps: Vec<OverflowGap>,
    pub gap_ns: Option<u64>,
    pub restart_after_resume: OverflowRestartEstimate,
    /// The packet and the block length the stream's first block was read with, as the Run recorded them (`first_rx_block`); `None` when it recorded none, which makes the trial `Incomplete`.
    pub packet_samples: Option<u64>,
    pub block_len: Option<u64>,
    sample_clock_rate_matches: bool,
}

impl OverflowTrialEvidence {
    /// The receive wait of this trial's own stream (`receive_wait_ns` of its recorded packet and block) at `rate_hz`: the term RM-17's bound adds to G. `None` without a recorded packet or block.
    pub fn wait_ns(&self, rate_hz: u64) -> Option<u64> {
        Some(receive_wait_ns(self.block_len?, self.packet_samples?, rate_hz))
    }
}

fn samples_to_ns_ceil(samples: u64, rate_hz: u64) -> Option<u64> {
    if rate_hz == 0 {
        return None;
    }
    u64::try_from((u128::from(samples) * 1_000_000_000).div_ceil(u128::from(rate_hz))).ok()
}

/// The restart-after-resume time of one overflow trial (RM-17): the root tick of the first sample after the gap, less the root tick at which the reader resumed (the `rx_stall` row's `resumed`, UR-34),
/// in ns and rounded up once, at the end; the stream's own SampleClock (`clock`: its origin and root ticks a sample) places the gap's end on the root. `reader_resume_sample` is the first sample at or
/// after the resume, for the record only. A resume after the gap's end is `None` with its reason.
fn restart_after_resume_estimate(gap_start_sample: i64, gap_len: u64, rate_hz: u64, resumed: i64, clock: &SampleClockRecord) -> OverflowRestartEstimate {
    let unavailable = |reason: String, gap_end_sample, reader_resume_sample| OverflowRestartEstimate { gap_end_sample, reader_resume_sample, nanoseconds: None, reason: Some(reason) };
    let Some(gap_end_sample) = i64::try_from(gap_len).ok().and_then(|len| gap_start_sample.checked_add(len)) else {
        return unavailable("overflow gap end sample overflow".to_owned(), None, None);
    };
    let Ok(origin) = clock.origin.ticks_in(clock.root) else {
        return unavailable("the sample clock's origin is not on its root".to_owned(), Some(gap_end_sample), None);
    };
    // A sample is num/den root ticks, so the gap's end is (origin * den + gap_end * num) / den on the root; the first sample at or after the resume is ceil((resumed - origin) * den / num).
    let (num, den) = (i128::from(clock.root_ticks_per_tick.num()), i128::from(clock.root_ticks_per_tick.den()));
    let resume_scaled = (i128::from(resumed) - i128::from(origin)) * den;
    let Some(reader_resume_sample) = i64::try_from(-(-resume_scaled).div_euclid(num)).ok() else {
        return unavailable("reader-resume sample conversion overflow".to_owned(), Some(gap_end_sample), None);
    };
    // The difference in root ticks, times den; negative when the reader resumed after the gap's end.
    let difference = i128::from(gap_end_sample) * num - resume_scaled;
    if difference < 0 {
        let samples_before = i128::from(reader_resume_sample) - i128::from(gap_end_sample);
        return unavailable(format!("gap ends {samples_before} samples before the reader resume"), Some(gap_end_sample), Some(reader_resume_sample));
    }
    // ns = root ticks * (1e9 / rate_hz) * den / num: a sample is 1e9 / rate_hz ns.
    let nanoseconds = (rate_hz != 0).then(|| (difference as u128 * 1_000_000_000).div_ceil(rate_hz as u128 * num as u128)).and_then(|ns| u64::try_from(ns).ok());
    match nanoseconds {
        Some(nanoseconds) => OverflowRestartEstimate { gap_end_sample: Some(gap_end_sample), reader_resume_sample: Some(reader_resume_sample), nanoseconds: Some(nanoseconds), reason: None },
        None => unavailable("restart-after-resume time conversion overflow".to_owned(), Some(gap_end_sample), Some(reader_resume_sample)),
    }
}

/// What the Provider's `timing` rows record of the stream and its stall (UR-17, UR-34): the root tick at which the reader resumed (the `rx_stall` row, written after the sleep), and the packet and
/// the block length the stream's first block was read with (`first_rx_block`). A missing row or a field that is not an unsigned number is `None`; a recorded packet of 0 is a value (the packet is
/// unknown, the block is the wait), a missing one is not.
struct StallRows {
    resumed: Option<i64>,
    packet_samples: Option<u64>,
    block_len: Option<u64>,
}

fn stall_rows(timing: &Json) -> StallRows {
    let rows = timing.as_array().map(Vec::as_slice).unwrap_or_default();
    let first = |what: &str| rows.iter().find(|row| row["what"] == what);
    StallRows {
        resumed: first("rx_stall").and_then(|row| row["resumed"].as_i64()),
        packet_samples: first("first_rx_block").and_then(|row| row["packet_samples"].as_u64()),
        block_len: first("first_rx_block").and_then(|row| row["block_len"].as_u64()),
    }
}

/// The Provider's `timing` rows of a Run's Manifest; none when the Run never reached the Provider (a refused Run), so that a row-less Manifest is an `Incomplete` trial, not a panic.
fn timing_rows(manifest: &Manifest) -> Json {
    manifest.section(&super::usrp(), "ezsdr.radio.uhd.timing").cloned().unwrap_or_else(|| json!([]))
}

/// The receive wait `w` (RM-17, UR-17) in ns, rounded up: one packet at the rate plus the delivery allowance, at most 100 ms. `packet_samples` is the stream's packet as the Run recorded it (0, unknown,
/// falls back to the block); the arithmetic is `x3xx::rx_wait_ticks` on a 1 ns root. The one definition of w for the bench tools (S4's bound, the record's value, S9's window).
pub fn receive_wait_ns(block_len: u64, packet_samples: u64, rate_hz: u64) -> u64 {
    let ratio = Rational::new(1_000_000_000, rate_hz.max(1)).expect("a positive ratio");
    ezsdr_radio::x3xx::rx_wait_ticks(block_len, packet_samples, ratio, ezsdr_radio::x3xx::DELIVERY_ALLOWANCE_NS, ezsdr_radio::x3xx::RX_WAIT_MAX_NS).max(0) as u64
}

/// S6: the overrun event and the `overflow_restart` gap name one stream, one clock and one first lost sample.
fn overflow_event_agrees(event: &Json, gap: &OverflowGap, clocks: &[SampleClockRecord]) -> bool {
    let Some(domain) = gap.domain else { return false };
    let Some(time) = serde_json::from_value::<TimePoint>(event["time"].clone()).ok() else { return false };
    let Some(clock) = clocks.iter().find(|clock| clock.domain == domain) else { return false };
    let same_domain = time.domain() == domain;
    let stream_agrees = clock.stream().is_some_and(|s| s.to_string().ends_with("usrp/rx/s0"));
    let tick_agrees = time.ticks_in(time.domain()).ok() == gap.start_sample;
    let source_agrees = serde_json::from_value::<EventSource>(event["source"].clone()).is_ok_and(|source| matches!(source, EventSource::Node { node } if Some(&node) == clock.stream()));
    same_domain && stream_agrees && tick_agrees && source_agrees
}

/// One overflow Run's evidence: the delivered events, the published headers' map, the Run's sample clocks and the Provider's `timing` rows (`timing_rows`), which give the reader's resume instant and the
/// stream's packet and block (UR-34, UR-17). A trial without the resume row, the packet or the block is `Incomplete`.
fn extract_overflow_trial(events: &Json, artifacts: &Json, clocks: &[SampleClockRecord], rate_hz: u64, timing: &Json) -> OverflowTrialEvidence {
    let overflow_rows: Vec<_> = events.as_array().into_iter().flatten().filter(|event| event["kind"] == "radio.RX_OVERFLOW").collect();
    let payloads: Vec<_> = overflow_rows.iter().map(|event| ezsdr_radio::payloads::RxOverflowPayload::from_payload(&event["payload"]).ok()).collect();
    let overflow_causes = payloads
        .iter()
        .map(|payload| {
            match payload.map(|payload| payload.cause) {
                Some(ezsdr_radio::payloads::RxOverflowCause::Overrun) => "overrun",
                Some(ezsdr_radio::payloads::RxOverflowCause::Sequence) => "sequence",
                None => "invalid",
            }
            .to_owned()
        })
        .collect();
    let payload_lost: Vec<_> = payloads.iter().map(|payload| payload.map(|payload| payload.lost)).collect();
    let artifacts_for_capture = artifacts["rec"].as_array();
    let one_complete_capture = artifacts_for_capture.is_some_and(|rows| rows.len() == 1 && rows[0]["partial"] == false);
    let maps = artifacts_for_capture.and_then(|rows| rows.first()).and_then(|artifact| artifact["continuity"].as_array());
    let mut gaps = Vec::new();
    if let Some(maps) = maps {
        for map in maps {
            let map_domain = serde_json::from_value::<ClockDomainId>(map["domain"].clone()).ok();
            for gap in map["gaps"].as_array().into_iter().flatten() {
                let len = gap["len"].as_u64().unwrap_or_default();
                let cause = gap["cause"]["kind"].as_str().unwrap_or("invalid").to_owned();
                let start_sample =
                    map_domain.and_then(|domain| serde_json::from_value::<TimePoint>(gap["start"].clone()).ok().filter(|start| start.domain() == domain).and_then(|start| start.ticks_in(domain).ok()));
                gaps.push(OverflowGap { cause, domain: map_domain, start_sample, len, lost: gap["lost"].as_u64(), nanoseconds: samples_to_ns_ceil(len, rate_hz) });
            }
        }
    }
    let rate_matches = clocks
        .iter()
        .filter(|clock| clock.stream().is_some_and(|s| s.to_string().ends_with("usrp/rx/s0")))
        .collect::<Vec<_>>()
        .as_slice()
        .first()
        .is_some_and(|clock| clocks.iter().filter(|candidate| candidate.stream().is_some_and(|s| s.to_string().ends_with("usrp/rx/s0"))).count() == 1 && clock_rate_matches(clock, rate_hz));
    let overflow_gaps: Vec<_> = gaps.iter().filter(|gap| gap.cause == "overflow_restart").collect();
    let rows = stall_rows(timing);
    let gap_clock = overflow_gaps.first().and_then(|gap| gap.domain).and_then(|domain| clocks.iter().find(|clock| clock.domain == domain));
    let restart_after_resume = match (overflow_gaps.as_slice(), rows.resumed, gap_clock) {
        ([gap], Some(resumed), Some(clock)) => gap.start_sample.map_or_else(
            || OverflowRestartEstimate { gap_end_sample: None, reader_resume_sample: None, nanoseconds: None, reason: Some("overflow gap has no sample-clock start".to_owned()) },
            |start| restart_after_resume_estimate(start, gap.len, rate_hz, resumed, clock),
        ),
        _ => OverflowRestartEstimate {
            gap_end_sample: None,
            reader_resume_sample: None,
            nanoseconds: None,
            reason: Some("restart estimate needs one overflow_restart gap, its sample clock and the rx_stall row's resume instant".to_owned()),
        },
    };
    let valid = one_complete_capture
        && rows.resumed.is_some()
        && rows.packet_samples.is_some()
        && rows.block_len.is_some()
        && maps.is_some_and(|maps| maps.len() == 1)
        && rate_matches
        && overflow_rows.len() == 1
        && payloads.first().is_some_and(|payload| payload.is_some_and(|payload| payload.cause == ezsdr_radio::payloads::RxOverflowCause::Overrun))
        && overflow_gaps.len() == 1
        && overflow_gaps[0].len > 0
        && overflow_gaps[0].lost == Some(overflow_gaps[0].len)
        && payload_lost.first().copied().flatten() == Some(overflow_gaps[0].len)
        && overflow_rows.first().is_some_and(|event| overflow_event_agrees(event, overflow_gaps[0], clocks));
    OverflowTrialEvidence {
        class: if valid { TrialClass::Success } else { TrialClass::Incomplete },
        overflow_count: overflow_rows.len(),
        overflow_causes,
        payload_lost,
        gap_ns: valid.then(|| overflow_gaps[0].nanoseconds).flatten(),
        gaps,
        restart_after_resume,
        packet_samples: rows.packet_samples,
        block_len: rows.block_len,
        sample_clock_rate_matches: rate_matches,
    }
}

#[derive(Clone, Debug)]
struct OverflowSummary {
    worst_gap_ns: Option<u64>,
    limiting_rate_hz: Option<u64>,
    maximum_restart_after_resume_ns: Option<u64>,
    maximum_restart_rate_hz: Option<u64>,
    maximum_restart_by_rate: BTreeMap<u64, Option<u64>>,
    /// The record's value (RM-17, C6): the largest restart-after-resume less its own cell's receive wait (saturating at 0), and the rate cell that holds it.
    worst_less_wait_ns: Option<u64>,
    worst_less_wait_rate_hz: Option<u64>,
    successful_by_rate: BTreeMap<u64, usize>,
    unmeasured_reason: Option<String>,
}

fn summarize_overflow_gaps(candidates: &BTreeMap<u64, Vec<OverflowTrialEvidence>>, required_trials: usize) -> Result<OverflowSummary, String> {
    if candidates.is_empty() {
        return Err("at least one overflow rate is required".to_owned());
    }
    if required_trials == 0 {
        return Err("required overflow trials must be positive".to_owned());
    }
    let mut successful_by_rate = BTreeMap::new();
    let mut maximum = None::<(u64, u64)>;
    let mut maximum_restart = None::<(u64, u64)>;
    let mut worst_less_wait = None::<(u64, u64)>;
    let mut maximum_restart_by_rate = BTreeMap::new();
    let mut insufficient = Vec::new();
    for (rate, trials) in candidates {
        if *rate == 0 || trials.is_empty() {
            return Err("overflow rates and trial lists must be nonempty and positive".to_owned());
        }
        let successful: Vec<_> = trials.iter().filter(|trial| overflow_trial_complete(trial.class, trial.restart_after_resume.nanoseconds, trial.wait_ns(*rate).is_some())).collect();
        successful_by_rate.insert(*rate, successful.len());
        if successful.len() < required_trials {
            insufficient.push(format!("{rate} Hz: {} complete overflow trials, need {required_trials}", successful.len()));
        }
        let mut rate_restart_maximum = None;
        for trial in successful {
            if let Some(gap_ns) = trial.gap_ns {
                if maximum.is_none_or(|(_, current)| gap_ns > current) {
                    maximum = Some((*rate, gap_ns));
                }
            }
            if let Some(restart_ns) = trial.restart_after_resume.nanoseconds {
                if rate_restart_maximum.is_none_or(|current| restart_ns > current) {
                    rate_restart_maximum = Some(restart_ns);
                }
                if maximum_restart.is_none_or(|(_, current)| restart_ns > current) {
                    maximum_restart = Some((*rate, restart_ns));
                }
                // The wait is this trial's own (its recorded packet and block); a complete trial always has them.
                let Some(wait_ns) = trial.wait_ns(*rate) else { continue };
                let less_wait = restart_ns.saturating_sub(wait_ns);
                if worst_less_wait.is_none_or(|(_, current)| less_wait > current) {
                    worst_less_wait = Some((*rate, less_wait));
                }
            }
        }
        maximum_restart_by_rate.insert(*rate, rate_restart_maximum);
    }
    let (worst_gap_ns, limiting_rate_hz) = maximum.map_or((None, None), |(rate, gap)| (Some(gap), Some(rate)));
    let (maximum_restart_after_resume_ns, maximum_restart_rate_hz) = maximum_restart.map_or((None, None), |(rate, gap)| (Some(gap), Some(rate)));
    let (worst_less_wait_ns, worst_less_wait_rate_hz) = worst_less_wait.map_or((None, None), |(rate, gap)| (Some(gap), Some(rate)));
    Ok(OverflowSummary {
        worst_gap_ns,
        limiting_rate_hz,
        maximum_restart_after_resume_ns,
        maximum_restart_rate_hz,
        maximum_restart_by_rate,
        worst_less_wait_ns,
        worst_less_wait_rate_hz,
        successful_by_rate,
        unmeasured_reason: (!insufficient.is_empty()).then(|| format!("Insufficient complete overflow trials: {}.", insufficient.join("; "))),
    })
}

/// A trial that counts for the overflow value and for S4: one complete overflow, and a restart-after-resume estimate (S21).
/// A trial also needs its bound's inputs (the recorded packet and block, `has_wait`): without them it has no w, and S4 and the record could not judge it.
pub fn overflow_trial_complete(class: TrialClass, restart_ns: Option<u64>, has_wait: bool) -> bool {
    class == TrialClass::Success && restart_ns.is_some() && has_wait
}

const OVERFLOW_GAP_KEY: &str = "radio.timing.overflow_restart_gap_ns";

/// The overflow group's one value row: `Measured` only when `summary` has no `unmeasured_reason` (every rate cell complete) and a restart-after-resume exists; the `worst` is the largest
/// restart-after-resume less its cell's receive wait, in nanoseconds (the lower bound the profile's fixed part G must reach, RM-17), the condition is the rate cell that holds it, `trials` the
/// complete trials in that cell. Otherwise `Unmeasured` with the reason.
fn overflow_value(summary: &OverflowSummary) -> Result<ValueRecord, String> {
    let key = Key::parse(OVERFLOW_GAP_KEY).map_err(|error| error.to_string())?;
    if let Some(reason) = &summary.unmeasured_reason {
        return Ok(ValueRecord::Unmeasured { key, reason: reason.clone() });
    }
    if let (Some(ns), Some(rate)) = (summary.worst_less_wait_ns, summary.worst_less_wait_rate_hz) {
        let trials = summary.successful_by_rate[&rate];
        return Ok(ValueRecord::Measured {
            key,
            worst: model::Worst::Number(ns as f64),
            trials: u32::try_from(trials).map_err(|_| "measured trial count exceeds u32".to_owned())?,
            condition: rate_condition(rate),
            test: "tests/hardware.rs::hw_measurements_record".to_owned(),
        });
    }
    Ok(ValueRecord::Unmeasured { key, reason: "no complete overflow trial carries a restart-after-resume estimate".to_owned() })
}

pub fn overflow_wait_ms(after_ms: u64, stall_ms: u64) -> Result<u64, String> {
    let stall_recovery_ms = stall_ms.checked_mul(2).ok_or("overflow Run horizon overflow")?;
    2_000u64.checked_add(after_ms).and_then(|ms| ms.checked_add(stall_recovery_ms)).and_then(|ms| ms.checked_add(500)).ok_or_else(|| "overflow Run horizon overflow".to_owned())
}

/// The one Sink output S4's Spec asks for: one sample. A Spec needs a Sink output, but S4 reads its gap from the published
/// headers, never from the file, so nothing large is written at any rate.
pub const OVERFLOW_CAPTURE_SAMPLES: i64 = 1;

/// The receive Spec of one S4 overflow Run: one channel at `rate_hz`, tuned to `frequency`, and a capture of
/// [`OVERFLOW_CAPTURE_SAMPLES`] samples.
pub fn overflow_receive_spec(rate_hz: u64, frequency: f64) -> Json {
    super::receive_spec(1, rate_hz as f64, frequency, Some(OVERFLOW_CAPTURE_SAMPLES))
}

/// The continuity maps the published block headers form, plus whether a push was refused: S4's evidence, derived by the same
/// kernel [`ContinuityBuilder`] the capture Sink uses (`ezsdr-sink-capture`'s `push_continuity`).
#[derive(Default)]
pub struct HeaderMapsState {
    current: Option<ContinuityBuilder>,
    maps: Vec<ContinuityMap>,
    blocks: u64,
    failed: bool,
}

impl HeaderMapsState {
    /// Folds one published block's header in. A domain or channel change closes the map and starts a new one with that header,
    /// as the capture Sink does; any other refusal marks the evidence unusable.
    fn push(&mut self, header: &BlockHeader) {
        if self.current.is_none() {
            self.current = Some(ContinuityBuilder::new(header.first_sample_time.domain(), header.channels, false));
        }
        let builder = self.current.as_mut().expect("a continuity builder was created");
        match builder.push(header, DropCarry::default()) {
            Ok(()) => self.blocks += 1,
            Err(StreamError::DomainChanged { .. } | StreamError::ChannelsChanged { .. }) => {
                // SC-30c: the rejected push left its carry with the outgoing builder.
                let previous = self.current.take().expect("a continuity builder exists");
                self.maps.push(previous.finish(DropCarry::default()));
                let mut next = ContinuityBuilder::new(header.first_sample_time.domain(), header.channels, false);
                if next.push(header, DropCarry::default()).is_ok() {
                    self.blocks += 1;
                } else {
                    self.failed = true;
                }
                self.current = Some(next);
            }
            Err(_) => self.failed = true,
        }
    }

    /// Closes the open map and returns every map when at least one block was recorded and no push was refused.
    fn finish(&mut self) -> Option<Vec<ContinuityMap>> {
        if let Some(builder) = self.current.take() {
            self.maps.push(builder.finish(DropCarry::default()));
        }
        (self.blocks > 0 && !self.failed).then(|| std::mem::take(&mut self.maps))
    }
}

/// The header recorder's shared state: written by the link's `publish`, read once after the Run by [`overflow_artifacts`].
pub type HeaderMaps = Arc<Mutex<HeaderMapsState>>;

/// The published headers as the capture's `ArtifactRef` shape, so that `extract_overflow_trial` reads it unchanged: the headers'
/// map has the shape the capture's ArtifactRef had; `partial: false` because the recorder saw every published block. `{}` when
/// nothing was recorded or a push was refused.
pub fn overflow_artifacts(maps: &HeaderMaps) -> Json {
    match maps.lock().unwrap().finish() {
        Some(continuity) => json!({ "rec": [{ "partial": false, "continuity": continuity }] }),
        None => json!({}),
    }
}

/// `ezsdr_link_host::HostLinkModule` that records every published block's header into a [`ContinuityBuilder`] before queuing it
/// (the S9 `FirstBlockLink` pattern; D1: no production surface).
pub struct HeaderMapLink {
    inner: ezsdr_link_host::HostLinkModule,
    maps: HeaderMaps,
}

impl HeaderMapLink {
    pub fn new(maps: HeaderMaps) -> HeaderMapLink {
        HeaderMapLink { inner: ezsdr_link_host::HostLinkModule::new(), maps }
    }
}

impl Link for HeaderMapLink {
    fn descriptor(&self) -> &LinkDescriptor {
        self.inner.descriptor()
    }

    fn create(&self, decl: &DataLinkDecl) -> Result<Arc<dyn DataLink>, ModuleError> {
        Ok(Arc::new(HeaderRecording { inner: self.inner.create(decl)?, maps: self.maps.clone() }))
    }
}

/// The link itself, recording each published block's header before it is queued; every other method delegates.
struct HeaderRecording {
    inner: Arc<dyn DataLink>,
    maps: HeaderMaps,
}

impl DataLink for HeaderRecording {
    fn publish(&self, block: BlockRef) -> PublishOutcome {
        self.maps.lock().unwrap().push(block.header());
        self.inner.publish(block)
    }

    fn receive(&self) -> Option<(BlockRef, DropCarry)> {
        self.inner.receive()
    }

    fn drops(&self) -> u64 {
        self.inner.drops()
    }

    fn take_drop_carry(&self) -> DropCarry {
        self.inner.take_drop_carry()
    }

    fn policy(&self) -> BackPressure {
        self.inner.policy()
    }
}

/// The Run's Manifest, its termination if validate or prepare refused it (it then never ran), and the published headers as the
/// capture's artifact shape; `companion` adds a transmit stream repeating at `COMPANION_RATE_HZ`.
pub fn overflow_manifest(device: Arc<dyn Device>, rate_hz: u64, after_ms: u64, stall_ms: u64, companion: bool) -> Result<(Manifest, Option<String>, Json), String> {
    let dir = super::TempDir::new();
    let environment = if companion { super::bench_envelope_at(&*device, COMPANION_RATE_HZ as f64) } else { Json::Object(Default::default()) };
    let doc = super::bench_profile(&*device, &dir, Json::Object(Default::default()), environment, false);
    let mut spec = overflow_receive_spec(rate_hz, super::bench_hz(&*device));
    let mut inputs = BTreeMap::new();
    if companion {
        let (bytes, waveform) = super::transmit_waveform(1_000);
        spec = tx_at_channel_zero_frequency(super::with_burst(super::with_tx(spec, COMPANION_RATE_HZ as f64), &waveform, true, "send_asap_and_flag", 0), &*device);
        inputs.insert(waveform.hash.clone(), bytes);
    }
    let declared = Declared { end: Some(Expect::Refused), ..Default::default() };
    let mut assembly = super::assembly(&doc, device.clone(), inputs, |radio| radio.with_rx_stall(Wall::from_millis(after_ms), Wall::from_millis(stall_ms)));
    // D1: the links a test creates through the Assembly are the objects the Kernel attaches to the Provider's ports, so a recording
    // wrapper around the host Link sees each published block without new production surface.
    let maps: HeaderMaps = Default::default();
    for link in assembly.links.values_mut() {
        *link = Box::new(HeaderMapLink::new(maps.clone()));
    }
    let mut run = Run::start_spec(&spec, &doc, assembly, declared).map_err(|error| error.to_string())?;
    if let Some(reason) = rejected_run_reason(&run) {
        return Ok((run.finish(), Some(reason), json!({})));
    }
    let wait_ms = overflow_wait_ms(after_ms, stall_ms)?;
    let wait_ns = wait_ms.checked_mul(1_000_000).ok_or("overflow Run horizon overflow")?;
    let (root, now) = root_now(&run)?;
    let horizon = now.checked_add(ticks_for_ns(wait_ns, device.master_clock_rate())?).ok_or("overflow Run horizon overflow")?;
    advance_root(&mut run, root, horizon)?;
    let manifest = run.finish();
    Ok((manifest, None, overflow_artifacts(&maps)))
}

/// The overflow gap at the highest rate with a transmit stream repeating at `COMPANION_RATE_HZ`: its own group, an observation
/// that decides no value, so that an error here never discards `measure_overflow_restart_gap`'s result.
pub fn measure_overflow_restart_gap_with_tx(device: Arc<dyn Device>, plan: &MeasurementPlan) -> Result<MeasurementGroup, String> {
    plan.validate()?;
    if let Some(skipped) = companion_inapplicable(&device, "provider_overflow_restart_gap_with_tx")? {
        return Ok(skipped);
    }
    let rate_hz = *plan.overflow_rates_hz.last().ok_or("no overflow rate")?;
    let stall_ms = *plan.overflow_stall_ms.last().ok_or("no overflow stall")?;
    let condition = format!("{}-with-tx", rate_condition(rate_hz));
    let mut trials = Vec::new();
    for _ in 0..plan.overflow_trials {
        let (manifest, rejection, artifacts) = overflow_manifest(device.clone(), rate_hz, plan.overflow_after_ms, stall_ms, true)?;
        let events = serde_json::to_value(super::delivered(&manifest)?).map_err(|error| error.to_string())?;
        let mut evidence = extract_overflow_trial(&events, &artifacts, &manifest.clocks.sample_clocks, rate_hz, &timing_rows(&manifest));
        evidence.class = if rejection.is_some() { TrialClass::AdmissionRejection } else { evidence.class };
        trials.push((evidence, rejection, companion_observation(&manifest, Direction::Tx, COMPANION_RATE_HZ)?));
    }
    let gap_ns: Vec<_> = trials.iter().filter(|(evidence, ..)| evidence.class == TrialClass::Success).filter_map(|(evidence, ..)| evidence.gap_ns).collect();
    Ok(MeasurementGroup {
        conditions: vec![companion_condition(&condition, Direction::Rx, rate_hz, Direction::Tx)],
        values: vec![],
        observations: vec![observation(
            "provider_overflow_restart_gap_with_tx",
            "tests/hardware.rs::hw_measurements_record",
            Some(condition.clone()),
            observation_trials(plan.overflow_trials)?,
            json!({
                "observation_only": true, "rate_hz": rate_hz, "stall_ms": stall_ms, "after_ms": plan.overflow_after_ms, "companion_tx_rate_hz": COMPANION_RATE_HZ,
                "maximum_gap_ns_of_successful_trials": gap_ns.iter().max(),
                "trials": trials.iter().enumerate().map(|(index, (evidence, rejection, companion))| json!({
                    "trial": index, "class": trial_class_name(evidence.class), "run_termination": rejection, "companion": companion,
                    "overflow_count": evidence.overflow_count, "payload_lost": evidence.payload_lost, "gap_ns": evidence.gap_ns,
                    "restart_after_resume_ns": evidence.restart_after_resume.nanoseconds, "packet_samples": evidence.packet_samples, "block_len": evidence.block_len,
                    "gaps": evidence.gaps.iter().map(|gap| json!({ "cause": gap.cause, "len_samples": gap.len, "lost": gap.lost, "gap_ns": gap.nanoseconds })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            }),
        )?],
    })
}

/// One overflow Run at `rate_hz` with the reader stalled for `stall_ms` from `after_ms` after the first block: its evidence, and the reason
/// validate or prepare refused it (then it never ran, and its class is `AdmissionRejection`).
pub fn overflow_trial(device: &Arc<dyn Device>, rate_hz: u64, stall_ms: u64, after_ms: u64) -> Result<(OverflowTrialEvidence, Option<String>), String> {
    let (manifest, rejection, artifacts) = overflow_manifest(device.clone(), rate_hz, after_ms, stall_ms, false)?;
    let events = serde_json::to_value(super::delivered(&manifest)?).map_err(|error| error.to_string())?;
    let mut evidence = extract_overflow_trial(&events, &artifacts, &manifest.clocks.sample_clocks, rate_hz, &timing_rows(&manifest));
    if rejection.is_some() {
        evidence.class = TrialClass::AdmissionRejection;
    }
    Ok((evidence, rejection))
}

/// `trials` of [`overflow_trial`] in a row.
pub fn overflow_cell(device: &Arc<dyn Device>, rate_hz: u64, stall_ms: u64, after_ms: u64, trials: usize) -> Result<Vec<(OverflowTrialEvidence, Option<String>)>, String> {
    (0..trials).map(|_| overflow_trial(device, rate_hz, stall_ms, after_ms)).collect()
}

/// Provider-path overflow restart-gap measurement, retaining non-overflowing trials as failures (RM-17).
pub fn measure_overflow_restart_gap(device: Arc<dyn Device>, plan: &MeasurementPlan) -> Result<MeasurementGroup, String> {
    plan.validate()?;
    let mut by_rate = BTreeMap::new();
    let mut rejection_by_rate = BTreeMap::new();
    for (rate_hz, stall_ms) in plan.overflow_rates_hz.iter().zip(&plan.overflow_stall_ms) {
        let (trials, rejections): (Vec<_>, Vec<_>) = overflow_cell(&device, *rate_hz, *stall_ms, plan.overflow_after_ms, plan.overflow_trials)?.into_iter().unzip();
        by_rate.insert(*rate_hz, trials);
        rejection_by_rate.insert(*rate_hz, rejections);
    }
    overflow_group(plan, &by_rate, &rejection_by_rate)
}

fn overflow_group(plan: &MeasurementPlan, by_rate: &BTreeMap<u64, Vec<OverflowTrialEvidence>>, rejection_by_rate: &BTreeMap<u64, Vec<Option<String>>>) -> Result<MeasurementGroup, String> {
    let conditions = plan.overflow_rates_hz.iter().map(|rate| rx_condition(&rate_condition(*rate), *rate as f64)).collect();
    let summary = summarize_overflow_gaps(by_rate, plan.overflow_trials)?;
    let rate_observations: Vec<_> = by_rate
        .iter()
        .map(|(rate, trials)| {
            json!({
                "rate_hz": rate,
                "after_ms": plan.overflow_after_ms,
                "stall_ms": plan.overflow_stall_ms[plan.overflow_rates_hz.iter().position(|candidate| candidate == rate).unwrap()],
                "successful_trials": summary.successful_by_rate.get(rate),
                    "required_successful_trials": plan.overflow_trials,
                    "maximum_restart_after_resume_ns": summary.maximum_restart_by_rate.get(rate),
                    "trials": trials.iter().enumerate().map(|(index, trial)| json!({
                        "trial": index, "class": trial_class_name(trial.class),
                        "run_termination": rejection_by_rate[rate][index],
                        "overflow_count": trial.overflow_count, "overflow_causes": trial.overflow_causes,
                        "payload_lost": trial.payload_lost, "sample_clock_rate_matches": trial.sample_clock_rate_matches,
                        "restart_after_resume_ns": trial.restart_after_resume.nanoseconds,
                        "restart_after_resume_reason": trial.restart_after_resume.reason,
                        "gap_end_sample": trial.restart_after_resume.gap_end_sample,
                        "reader_resume_sample": trial.restart_after_resume.reader_resume_sample,
                        "packet_samples": trial.packet_samples, "block_len": trial.block_len,
                        "gaps": trial.gaps.iter().map(|gap| json!({ "cause": gap.cause, "len_samples": gap.len, "lost": gap.lost, "gap_ns": gap.nanoseconds })).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let total = plan.overflow_trials * plan.overflow_rates_hz.len();
    let group = MeasurementGroup {
        conditions,
        values: vec![overflow_value(&summary)?],
        observations: vec![observation(
            "provider_overflow_restart_gap",
            "tests/hardware.rs::hw_measurements_record",
            None,
            observation_trials(total)?,
            json!({
                "after_ms": plan.overflow_after_ms,
                "gap_rule": "gap_ns = ceil(lost_samples * 1e9 / sample_rate_hz)",
                "gap_scope": "the full RM-17 continuity gap includes loss during the configured reader stall and socket-backlog drain; it is not UHD recovery time alone",
                "restart_after_resume_rule": "restart_after_resume_ns = ceil((gap_end_root_tick - resumed) * 1e9 / (rate_hz * root_ticks_per_sample)) with gap_end_root_tick = clock_origin + gap_end_sample * root_ticks_per_sample, rounded once at the end, `resumed` being the rx_stall row's root tick written after the reader's sleep; negative results are null",
                "restart_after_resume_interpretation": "the reader's recorded resume instant, not the first sample; it includes draining buffered samples",
                "value_rule": "the row's worst = the largest (restart_after_resume_ns - receive_wait_ns of that trial's recorded packet and block), saturating at 0: the lower bound for the profile's G (RM-17: restart <= G + w)",
                "maximum_less_wait_ns": summary.worst_less_wait_ns,
                "maximum_less_wait_rate_hz": summary.worst_less_wait_rate_hz,
                "maximum_gap_ns": summary.worst_gap_ns,
                "maximum_rate_hz": summary.limiting_rate_hz,
                "maximum_restart_after_resume_ns": summary.maximum_restart_after_resume_ns,
                "maximum_restart_rate_hz": summary.maximum_restart_rate_hz,
                "unmeasured_reason": summary.unmeasured_reason,
                "rate_measurements": rate_observations,
            }),
        )?],
    };
    Ok(group)
}

fn rate_condition(rate_hz: u64) -> String {
    if rate_hz % 1_000_000 == 0 { format!("rx-{}msps", rate_hz / 1_000_000) } else { format!("rx-{rate_hz}hz") }
}

/// Provider-path receive capacity sweep over duration-sized Runs (UR-34).
pub fn measure_rx_throughput(device: Arc<dyn Device>, plan: &MeasurementPlan) -> Result<MeasurementGroup, String> {
    rx_throughput_group(device, plan, true)
}

/// The reopen pass repeats only the single-stream receive sweep, not multi-channel families.
pub fn measure_reopened_rx_throughput(device: Arc<dyn Device>, plan: &MeasurementPlan) -> Result<MeasurementGroup, String> {
    rx_throughput_group(device, plan, false)
}

fn rx_throughput_group(device: Arc<dyn Device>, plan: &MeasurementPlan, include_multichannel: bool) -> Result<MeasurementGroup, String> {
    plan.validate()?;
    let mut stages = Vec::new();
    let mut observations = Vec::new();
    let mut conditions = Vec::new();
    let dir = super::TempDir::new();
    let doc = super::bench_profile(&*device, &dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
    let binding = radio_binding(&doc)?;
    let description = description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN)?;
    let wire_bytes = u64::try_from(description.performance.wire_bytes_per_sample).map_err(|_| "wire bytes per sample is negative".to_owned())?;
    for rate in &plan.rx_rates_hz {
        let id = rate_condition(*rate);
        let dir = super::TempDir::new();
        let doc = super::bench_profile(&*device, &dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
        let spec = super::receive_spec(1, *rate as f64, super::bench_hz(&*device), None);
        let started = super::start_spec(&spec, &doc, device.clone(), Default::default());
        let bytes_per_second = rate.checked_mul(wire_bytes).ok_or("receive bytes per second overflow")?;
        // A Run that validate or prepare refused has no T0: the rate is an admission rejection, not a group failure.
        if let Some(reason) = rejected_start_reason(&started) {
            stages.push(CandidateStage { value: bytes_per_second, trials: vec![TrialClass::AdmissionRejection] });
            conditions.push(rx_condition(&id, *rate as f64));
            let stage = candidate_stage_json(&id, bytes_per_second, &[TrialClass::AdmissionRejection], &[None]);
            observations.push(observation(
                format!("provider_rx_throughput_{rate}"),
                "tests/hardware.rs::hw_measurements_record",
                Some(id),
                1,
                json!({ "rate_hz": rate, "duration_secs": plan.throughput_seconds, "run_termination": reason, "stage": stage }),
            )?);
            continue;
        }
        let Ok(mut run) = started else { unreachable!("a Run that ended at creation was rejected above") };
        let t0 = run.start_instant().ok_or("receive Run has no T0")?;
        let root = t0.domain();
        let start = t0.ticks_in(root).map_err(|error| error.to_string())?;
        let duration_ticks = device.master_clock_rate().checked_mul(plan.throughput_seconds).ok_or("throughput duration overflow")?;
        let horizon = start.checked_add(i64::try_from(duration_ticks).map_err(|_| "throughput horizon overflow".to_owned())?).ok_or("throughput horizon overflow")?;
        advance_root(&mut run, root, horizon)?;
        let packet = device.rx_packet_samples(0).max(1) as u64;
        let manifest = run.finish();
        let actual = super::section(&manifest, "stats")["rx_samples"].as_i64().unwrap_or_default().max(0) as u64;
        let mut rx_clocks = manifest.clocks.sample_clocks.iter().filter(|clock| clock.stream().is_some_and(|s| s.to_string().ends_with("usrp/rx/s0")));
        let interval = rx_clocks.next().and_then(|clock| if rx_clocks.next().is_some() { None } else { expected_rx_samples(clock, *rate, device.master_clock_rate()) });
        let (interval_ticks, expected) = interval.map_or((None, None), |(ticks, samples)| (Some(ticks), Some(samples)));
        let overflow = super::delivered(&manifest)?.iter().any(|event| event.kind.as_str() == "radio.RX_OVERFLOW");
        let class = throughput_trial_class(actual, expected, packet, overflow);
        stages.push(CandidateStage { value: bytes_per_second, trials: vec![class] });
        conditions.push(rx_condition(&id, *rate as f64));
        let stage = candidate_stage_json(&id, bytes_per_second, &[class], &[None]);
        observations.push(observation(
            format!("provider_rx_throughput_{rate}"),
            "tests/hardware.rs::hw_measurements_record",
            Some(id),
            1,
            json!({ "rate_hz": rate, "duration_secs": plan.throughput_seconds, "sample_clock_interval_ticks": interval_ticks,
                "expected_samples": expected, "actual_samples": actual, "packet_samples": packet,
                "rx_overflow": overflow, "wire_bytes_per_sample": wire_bytes, "stage": stage }),
        )?);
    }
    // The layout's other conditions (two or more channels, a stream each way) are added to the one-channel sweep.
    let extra = if include_multichannel { extra_throughput(&device, plan, Direction::Rx, description.rx.len(), wire_bytes)? } else { ExtraThroughput::default() };
    if !extra.stages.is_empty() {
        let mut family: Vec<FamilyStage> = plan
            .rx_rates_hz
            .iter()
            .zip(&stages)
            .map(|(rate, stage)| FamilyStage { condition: rate_condition(*rate), family: "rx-sweep".to_owned(), bytes: stage.value, class: stage.trials.first().copied() })
            .collect();
        family.extend(extra.stages);
        let (row, capacity) = throughput_value("radio.perf.rx_bytes_per_s", &family)?;
        conditions.extend(extra.conditions);
        observations.extend(extra.observations);
        observations.push(observation("provider_rx_throughput_capacity", "tests/hardware.rs::hw_measurements_record", None, 1, capacity)?);
        return Ok(MeasurementGroup { conditions, values: vec![row], observations });
    }
    let one_condition = BTreeMap::from([("rx-throughput".to_owned(), stages.clone())]);
    let summary = summarize_candidates(SummaryMode::Capacity, &one_condition, 1)?;
    let row = capacity_value(&summary, &plan.rx_rates_hz, &stages, "tests/hardware.rs::hw_measurements_record")?;
    Ok(MeasurementGroup { conditions, values: vec![row], observations })
}

fn capacity_value(summary: &CandidateSummary, rates_hz: &[u64], stages: &[CandidateStage], test: &str) -> Result<ValueRecord, String> {
    let key = Key::parse("radio.perf.rx_bytes_per_s").map_err(|error| error.to_string())?;
    match summary.worst {
        Some(bytes) => {
            let (rate, stage) = rates_hz.iter().zip(stages).find(|(_, stage)| stage.value == bytes).ok_or("selected throughput candidate has no rate")?;
            Ok(ValueRecord::Measured { key, worst: model::Worst::Number(bytes as f64), trials: observation_trials(stage.trials.len())?, condition: rate_condition(*rate), test: test.to_owned() })
        }
        None => Ok(ValueRecord::Unmeasured { key, reason: summary.unmeasured_reason.clone().unwrap_or_else(|| "No receive-throughput candidate completed a full successful trial.".to_owned()) }),
    }
}

fn tx_rate_id(rate_hz: u64) -> String {
    if rate_hz % 1_000_000 == 0 { format!("tx-{}msps", rate_hz / 1_000_000) } else { format!("tx-{rate_hz}hz") }
}

fn tx_bytes_per_second(rate_hz: u64, wire_bytes_per_sample: u64) -> Result<u64, String> {
    rate_hz.checked_mul(wire_bytes_per_sample).ok_or_else(|| "transmit bytes per second overflow".to_owned())
}

fn tx_capacity_value(summary: &CandidateSummary, rates_hz: &[u64], stages: &[CandidateStage], test: &str) -> Result<ValueRecord, String> {
    let key = Key::parse("radio.perf.tx_bytes_per_s").map_err(|error| error.to_string())?;
    match summary.worst {
        Some(bytes) => {
            let (rate, stage) = rates_hz.iter().zip(stages).find(|(_, stage)| stage.value == bytes).ok_or("selected transmit-throughput candidate has no rate")?;
            Ok(ValueRecord::Measured { key, worst: model::Worst::Number(bytes as f64), trials: observation_trials(stage.trials.len())?, condition: tx_rate_id(*rate), test: test.to_owned() })
        }
        None => Ok(ValueRecord::Unmeasured { key, reason: summary.unmeasured_reason.clone().unwrap_or_else(|| "No transmit-throughput candidate completed a full successful trial.".to_owned()) }),
    }
}

fn summarize_tx_throughput(stages: &[CandidateStage]) -> Result<CandidateSummary, String> {
    summarize_candidates(SummaryMode::Capacity, &BTreeMap::from([("tx-throughput".to_owned(), stages.to_vec())]), 1)
}

#[derive(Clone, Debug)]
struct TxThroughputEvidence {
    class: TrialClass,
    actual_samples: Option<u64>,
    burst_count: usize,
    /// The `blocks` of each burst row: how many device sends the Provider made in it (SC-28).
    burst_blocks: Vec<u64>,
    burst_target: Option<TimePoint>,
    burst_start_tick: Option<i64>,
    burst_target_matches_schedule: bool,
    burst_ack_count: usize,
    burst_ack_tick: Option<i64>,
    minimum_ack_tick: Option<i64>,
    ack_elapsed_ticks: Option<i64>,
    ack_elapsed_samples: Option<u64>,
    minimum_samples: Option<u64>,
    tx_samples_minus_ack_elapsed_samples: Option<i64>,
    underflow_events: usize,
    /// When the first `TX_UNDERFLOW` came, in nanoseconds after the burst's start.
    first_underflow_ns: Option<i64>,
    async_failures: Vec<String>,
    short_send_rejections: Vec<String>,
}

struct TxThroughputInput<'a> {
    stats: &'a Json,
    async_reports: &'a Json,
    events: &'a Json,
    bursts: &'a Json,
    rejected: &'a Json,
    clocks: &'a [SampleClockRecord],
    scheduled_target: TimePoint,
    rate_hz: u64,
    master_clock_hz: u64,
    duration_secs: u64,
    /// The transmit stream whose SampleClock (`usrp/tx/s<stream>`) the evidence reads.
    stream: usize,
}

fn samples_for_root_ticks(ticks: i64, rate_hz: u64, master_clock_hz: u64) -> Option<u64> {
    if ticks < 0 || master_clock_hz == 0 {
        return None;
    }
    let samples = u128::try_from(ticks).ok()?.checked_mul(u128::from(rate_hz))? / u128::from(master_clock_hz);
    u64::try_from(samples).ok()
}

fn tx_throughput_evidence(input: TxThroughputInput<'_>) -> TxThroughputEvidence {
    let TxThroughputInput { stats, async_reports, events, bursts, rejected, clocks, scheduled_target, rate_hz, master_clock_hz, duration_secs, stream } = input;
    let actual_samples = stats.get("tx_samples").and_then(Json::as_u64).or_else(|| stats.get("tx_samples").and_then(Json::as_i64).and_then(|samples| u64::try_from(samples).ok()));
    let burst_rows = bursts.as_array().cloned().unwrap_or_default();
    let burst_count = burst_rows.len();
    let burst_blocks: Vec<u64> = burst_rows.iter().filter_map(|row| row["blocks"].as_u64()).collect();
    // The first record: a repeat that resumed after an underflow or a late drop has one record per part (UR-22); only a single record is a complete burst.
    let burst = burst_rows.first();
    let burst_target = burst.and_then(|row| serde_json::from_value::<TimePoint>(row["target"].clone()).ok());
    let tx_suffix = format!("usrp/tx/s{stream}");
    let tx_clocks: Vec<_> = clocks.iter().filter(|clock| clock.stream().is_some_and(|s| s.to_string().ends_with(&tx_suffix))).collect();
    let tx_clock = (tx_clocks.len() == 1).then(|| tx_clocks[0]);
    let burst_start_tick = burst_target.and_then(|target| tx_clock.filter(|clock| clock.domain == target.domain()).and_then(|_| point_root_tick(target, clocks).ok()));
    let burst_target_matches_schedule = burst_target == Some(scheduled_target);
    let burst_ends_on_stop = burst.is_some_and(|row| serde_json::from_value::<BurstEnd>(row["end"].clone()).ok() == Some(BurstEnd::Stop));
    let minimum_ack_tick = burst_start_tick.and_then(|start| duration_secs.checked_mul(master_clock_hz).and_then(|ticks| i64::try_from(ticks).ok()).and_then(|ticks| start.checked_add(ticks)));
    let minimum_samples = duration_secs.checked_mul(rate_hz);
    let burst_acks: Vec<_> = async_reports.as_array().into_iter().flatten().filter(|report| report["code"] == "BurstAck" && report["tx_flush"] != true).map(|report| report["tick"].as_i64()).collect();
    let burst_ack_count = burst_acks.len();
    let burst_ack_tick = (burst_ack_count == 1).then(|| burst_acks[0]).flatten();
    let ack_elapsed_ticks = burst_ack_tick.zip(burst_start_tick).and_then(|(ack, start)| ack.checked_sub(start));
    let ack_elapsed_samples = ack_elapsed_ticks.and_then(|ticks| samples_for_root_ticks(ticks, rate_hz, master_clock_hz));
    let tx_samples_minus_ack_elapsed_samples = actual_samples.zip(ack_elapsed_samples).and_then(|(actual, elapsed)| i64::try_from(i128::from(actual) - i128::from(elapsed)).ok());
    // Another stream's underflow is not this stream's evidence; one that names no source counts for every stream.
    let this_stream = |event: &&Json| event["source"]["node"]["path"].as_str().is_none_or(|path| path.ends_with(&format!("tx/s{stream}")));
    let underflow_events = events.as_array().into_iter().flatten().filter(|event| event["kind"] == "radio.TX_UNDERFLOW").filter(this_stream).count();
    let first_underflow_tick = events
        .as_array()
        .into_iter()
        .flatten()
        .filter(|event| event["kind"] == "radio.TX_UNDERFLOW")
        .filter(this_stream)
        .filter_map(|event| serde_json::from_value::<TimePoint>(event["time"].clone()).ok().and_then(|time| point_root_tick(time, clocks).ok()))
        .min();
    let first_underflow_ns =
        first_underflow_tick.zip(burst_start_tick).and_then(|(underflow, start)| i64::try_from((i128::from(underflow) - i128::from(start)) * 1_000_000_000 / i128::from(master_clock_hz)).ok());
    let async_failures: Vec<_> = async_reports
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|report| report["code"].as_str())
        .filter(|code| matches!(*code, "Underflow" | "UnderflowInPacket" | "TimeError") || code.starts_with("SeqError"))
        .map(str::to_owned)
        .collect();
    let short_send_rejections: Vec<_> = rejected
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["reason"].as_str())
        .filter(|reason| reason.contains("short send") || reason.contains("send did not complete"))
        .map(str::to_owned)
        .collect();
    let complete_burst = burst_count == 1 && burst_ends_on_stop && burst_target_matches_schedule && burst_start_tick.is_some();
    let enough_samples = actual_samples.zip(minimum_samples).is_some_and(|(actual, minimum)| actual >= minimum);
    let ack_after_minimum = burst_ack_tick.zip(minimum_ack_tick).is_some_and(|(ack, minimum)| ack >= minimum);
    let class = if underflow_events > 0 || !async_failures.is_empty() || !short_send_rejections.is_empty() {
        TrialClass::DeviceFailure
    } else if burst_ack_count > 1 || burst_count > 1 {
        TrialClass::Unattributable
    } else if !complete_burst || !enough_samples || !ack_after_minimum {
        TrialClass::Incomplete
    } else {
        TrialClass::Success
    };
    TxThroughputEvidence {
        class,
        actual_samples,
        burst_count,
        burst_blocks,
        burst_target,
        burst_start_tick,
        burst_target_matches_schedule,
        burst_ack_count,
        burst_ack_tick,
        minimum_ack_tick,
        ack_elapsed_ticks,
        ack_elapsed_samples,
        minimum_samples,
        tx_samples_minus_ack_elapsed_samples,
        underflow_events,
        first_underflow_ns,
        async_failures,
        short_send_rejections,
    }
}

/// Provider-path transmit capacity sweep over duration-sized repeat Runs (UR-34).
pub fn measure_tx_throughput(device: Arc<dyn Device>, plan: &MeasurementPlan) -> Result<MeasurementGroup, String> {
    plan.validate()?;
    let dir = super::TempDir::new();
    let doc = super::bench_profile(&*device, &dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
    let mut conditions = Vec::new();
    let mut stages = Vec::new();
    let mut observations = Vec::new();
    let tx_description = description(&radio_binding(&doc)?, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN)?;
    let wire_bytes = u64::try_from(tx_description.performance.wire_bytes_per_sample).map_err(|_| "wire bytes per sample is negative".to_owned())?;
    for rate in &plan.tx_throughput_rates_hz {
        let id = tx_rate_id(*rate);
        let (bytes, waveform) = super::waveform_of(&super::pn(plan.tx_waveform_samples));
        let run_dir = super::TempDir::new();
        // UR-30: a repeat that resumes thousands of times in a trial keeps its first rows only; this reader counts rows, so it asks for the most the selector allows.
        let profile = super::bench_profile(&*device, &run_dir, super::throughput_selector(), Json::Object(Default::default()), false);
        let spec = tx_at_channel_zero_frequency(
            super::with_burst(super::with_tx(super::receive_spec(0, *rate as f64, super::bench_hz(&*device), None), *rate as f64), &waveform, true, "send_asap_and_flag", 0),
            &*device,
        );
        let inputs = BTreeMap::from([(waveform.hash.clone(), bytes.clone())]);
        let started = super::start_spec(&spec, &profile, device.clone(), inputs);
        if let Some(reason) = rejected_start_reason(&started) {
            let value = tx_bytes_per_second(*rate, wire_bytes)?;
            stages.push(CandidateStage { value, trials: vec![TrialClass::AdmissionRejection] });
            conditions.push(tx_rate_condition(&id, *rate));
            let stage = candidate_stage_json(&id, value, &[TrialClass::AdmissionRejection], &[None]);
            observations.push(observation(
                format!("provider_tx_throughput_{rate}"),
                "tests/hardware.rs::hw_measurements_record",
                Some(id),
                1,
                json!({ "rate_hz": rate, "duration_secs": plan.throughput_seconds, "run_termination": reason, "stage": stage }),
            )?);
            continue;
        }
        let Ok(mut run) = started else { unreachable!("a Run that ended at creation was rejected above") };
        let clock = stream_clock(&run, Direction::Tx)?;
        if !clock_rate_matches(&clock, *rate) {
            return Err(format!("TX throughput Run declared the wrong SampleClock rate for {rate} Hz"));
        }
        let t0 = run.start_instant().ok_or("TX throughput Run has no T0")?;
        if t0.domain() != clock.root {
            return Err("TX throughput T0 and SampleClock have different root clocks".to_owned());
        }
        let t0_tick = t0.ticks_in(clock.root).map_err(|error| error.to_string())?;
        let (scheduled_target, burst_start_root_tick) = sample_at_or_after(&clock, t0_tick)?;
        let duration_ticks = device.master_clock_rate().checked_mul(plan.throughput_seconds).ok_or("TX throughput duration overflow")?;
        let horizon = burst_start_root_tick.checked_add(i64::try_from(duration_ticks).map_err(|_| "TX throughput horizon overflow")?).ok_or("TX throughput horizon overflow")?;
        advance_root(&mut run, clock.root, horizon)?;
        let manifest = run.finish();
        let left_out = super::omitted_rows(&manifest);
        if !left_out.is_empty() {
            return Err(format!("TX throughput Run: the Provider left rows out of the Manifest ({left_out:?}); raise `record_rows_per_kind`"));
        }
        let stats = manifest.section(&super::usrp(), "ezsdr.radio.uhd.stats").ok_or("TX throughput Run has no stats section")?;
        let async_reports = manifest.section(&super::usrp(), "ezsdr.radio.uhd.async").ok_or("TX throughput Run has no async section")?;
        let bursts = manifest.section(&super::usrp(), "ezsdr.radio.uhd.bursts").ok_or("TX throughput Run has no burst section")?;
        let rejected = manifest.section(&super::usrp(), "ezsdr.radio.uhd.rejected").ok_or("TX throughput Run has no rejected section")?;
        let events = serde_json::to_value(super::delivered(&manifest)?).map_err(|error| error.to_string())?;
        let evidence = tx_throughput_evidence(TxThroughputInput {
            stats,
            async_reports,
            events: &events,
            bursts,
            rejected,
            clocks: &manifest.clocks.sample_clocks,
            scheduled_target,
            rate_hz: *rate,
            master_clock_hz: device.master_clock_rate(),
            duration_secs: plan.throughput_seconds,
            stream: 0,
        });
        let value = tx_bytes_per_second(*rate, wire_bytes)?;
        stages.push(CandidateStage { value, trials: vec![evidence.class] });
        conditions.push(tx_rate_condition(&id, *rate));
        let stage = candidate_stage_json(&id, value, &[evidence.class], &[None]);
        observations.push(observation(
            format!("provider_tx_throughput_{rate}"),
            "tests/hardware.rs::hw_measurements_record",
            Some(id),
            1,
            json!({ "rate_hz": rate, "duration_secs": plan.throughput_seconds,
                "scheduled_burst_target": scheduled_target, "burst_target": evidence.burst_target,
                "burst_target_matches_schedule": evidence.burst_target_matches_schedule,
                "burst_start_tick": evidence.burst_start_tick, "burst_ack_count": evidence.burst_ack_count,
                "burst_ack_tick": evidence.burst_ack_tick, "minimum_ack_tick": evidence.minimum_ack_tick,
                "ack_elapsed_ticks": evidence.ack_elapsed_ticks, "ack_elapsed_samples": evidence.ack_elapsed_samples,
                "minimum_samples": evidence.minimum_samples, "actual_samples": evidence.actual_samples,
                "tx_samples_minus_ack_elapsed_samples": evidence.tx_samples_minus_ack_elapsed_samples,
                "burst_count": evidence.burst_count, "burst_blocks": evidence.burst_blocks, "tx_underflow_events": evidence.underflow_events,
                "first_underflow_ns_after_burst_start": evidence.first_underflow_ns, "async_failures": evidence.async_failures, "short_send_rejections": evidence.short_send_rejections,
                "stage": stage }),
        )?);
    }
    let extra = extra_throughput(&device, plan, Direction::Tx, tx_description.tx.len(), wire_bytes)?;
    if !extra.stages.is_empty() {
        let mut family: Vec<FamilyStage> = plan
            .tx_throughput_rates_hz
            .iter()
            .zip(&stages)
            .map(|(rate, stage)| FamilyStage { condition: tx_rate_id(*rate), family: "tx-sweep".to_owned(), bytes: stage.value, class: stage.trials.first().copied() })
            .collect();
        family.extend(extra.stages);
        let (row, capacity) = throughput_value("radio.perf.tx_bytes_per_s", &family)?;
        conditions.extend(extra.conditions);
        observations.extend(extra.observations);
        observations.push(observation("provider_tx_throughput_capacity", "tests/hardware.rs::hw_measurements_record", None, 1, capacity)?);
        return Ok(MeasurementGroup { conditions, values: vec![row], observations });
    }
    let summary = summarize_tx_throughput(&stages)?;
    let row = tx_capacity_value(&summary, &plan.tx_throughput_rates_hz, &stages, "tests/hardware.rs::hw_measurements_record")?;
    Ok(MeasurementGroup { conditions, values: vec![row], observations })
}

/// `spec` with transmit channel 0 at its own board's default frequency (`with_tx` copies the receive channel's).
pub fn tx_at_channel_zero_frequency(mut spec: Json, device: &dyn Device) -> Json {
    spec["resources"]["radio"]["requires"]["radio.tx.c0.frequency_hz"] = json!({ "kind": "eq", "value": super::channel_hz(device, Dir::Tx, 0) });
    spec
}

fn expected_rx_samples(clock: &SampleClockRecord, rate_hz: u64, master_clock_hz: u64) -> Option<(i64, u64)> {
    let start = clock.origin.ticks_in(clock.root).ok()?;
    let end = clock.ended_at?.ticks_in(clock.root).ok()?;
    let interval = end.checked_sub(start)?;
    if interval <= 0 || master_clock_hz == 0 {
        return None;
    }
    let samples = (interval as u128).checked_mul(u128::from(rate_hz))? / u128::from(master_clock_hz);
    Some((interval, u64::try_from(samples).ok()?))
}

fn throughput_trial_class(actual: u64, expected: Option<u64>, packet: u64, overflow: bool) -> TrialClass {
    if overflow {
        TrialClass::DeviceFailure
    } else if expected.is_some_and(|expected| actual.abs_diff(expected) <= packet) {
        TrialClass::Success
    } else {
        TrialClass::Incomplete
    }
}

fn loopback_values(classes: &[TrialClass], exact_starts: &[bool], heard: &[bool]) -> (bool, bool) {
    (classes.iter().zip(heard).all(|(class, heard)| *class == TrialClass::Success && *heard), classes.iter().zip(exact_starts).all(|(class, exact)| *class == TrialClass::Success && *exact))
}

/// Provider-path full-duplex and timed-capture rehearsal (UR-34).
pub fn measure_full_duplex(device: Arc<dyn Device>, plan: &MeasurementPlan) -> Result<MeasurementGroup, String> {
    plan.validate()?;
    let condition = "duplex-1msps";
    let wave = super::pn(1_000);
    let (bytes, _) = super::waveform_of(&wave);
    let mut target_rows = Vec::new();
    let mut classes = Vec::new();
    let mut first_matches = Vec::new();
    let mut heard = Vec::new();
    for index in 0..plan.loopback_trials {
        let opened = candidate_session_asking(device.clone(), default_timing(), super::rx0_tx0)?;
        // A Session that opened without T0 was refused by validate or prepare.
        if let Some(reason) = rejected_run_reason(&opened.0) {
            classes.push(TrialClass::AdmissionRejection);
            first_matches.push(false);
            heard.push(false);
            target_rows.push(json!({ "trial": index, "class": "AdmissionRejection", "run_termination": reason, "hardware_time": false, "waveform_found": false }));
            continue;
        }
        let (mut run, _dir) = opened;
        let t0 = run.start_instant().ok_or("loopback Run has no T0")?;
        let root = t0.domain();
        let trial_start = t0.ticks_in(root).map_err(|error| error.to_string())?;
        await_tx(&mut run);
        start_repeat(&mut run, &bytes)?;
        // uhd-rx registers the receive SampleClock at its first block, which a loaded host can run after this call (#83).
        advance_until(&mut run, DEVICE_WAIT_MS, |run| stream_clock(run, Direction::Rx).is_ok());
        let active = stream_clock(&run, Direction::Rx)?;
        let (_, now) = root_now(&run)?;
        let capture_target = sample_at_or_after(&active, now.checked_add(ticks_for_ns(50_000_000, device.master_clock_rate())?).ok_or("loopback capture target overflow")?)?.0;
        let first = capture_target.ticks_in(active.domain).map_err(|error| error.to_string())?;
        let from_events = run.events(0).len();
        let capture_admitted = capture_action(&mut run, capture_target, 5_000)?;
        let horizon = TimePoint::new(root, now.checked_add(ticks_for_ns(3_000_000_000, device.master_clock_rate())?).ok_or("loopback horizon overflow")?);
        let written = run.wait_for(&[super::kind("sink.CAPTURE_WRITTEN")], from_events, horizon).map_err(|error| error.to_string())?;
        let event_rows = run.events(from_events);
        let end_tick = written
            .and_then(|_| event_rows.iter().find(|event| event.kind == super::kind("sink.CAPTURE_WRITTEN")).map(|event| event.time))
            .and_then(|time| time.ticks_in(root).ok())
            .unwrap_or_else(|| root_now(&run).map_or(now, |(_, tick)| tick));
        let interval_end = end_tick.checked_add(ticks_for_ns(plan.interval_ns, device.master_clock_rate())?).ok_or("duplex trial end overflow")?;
        advance_root(&mut run, root, interval_end)?;
        let manifest = run.finish();
        let capture = serde_json::to_value(&manifest.artifacts).map_err(|error| error.to_string())?;
        let capture_ref = manifest.artifacts.get(&Ident::parse("rec").map_err(|error| error.to_string())?).and_then(|artifacts| artifacts.first());
        let capture_first = capture_ref.and_then(|artifact| artifact.continuity.first()).map(|map| map.first);
        let exact_start = capture_first == Some(capture_target);
        let samples = capture_ref.and_then(read_capture_samples);
        let found = samples.as_ref().and_then(|samples| super::correlate(samples, &wave)).is_some();
        let mut trial = TrialPlan {
            start_tick: trial_start,
            end_tick: end_tick.checked_add(ticks_for_ns(plan.interval_ns, device.master_clock_rate())?).ok_or("duplex trial end overflow")?,
            admitted: capture_admitted,
            expected_target: None,
            expected_samples: 5_000,
            expected_end_tick: 0,
            booked_tick: Some(now),
            completion: TrialCompletion::ReceiveCapture,
            capture_index: Some(0),
            capture_target: Some(capture_target),
            cold_capture: false,
        };
        let evidence = evidence_from_sections(
            super::section(&manifest, "bursts"),
            super::section(&manifest, "async"),
            super::section(&manifest, "rejected"),
            &serde_json::to_value(super::delivered(&manifest)?).map_err(|error| error.to_string())?,
            &capture,
            &manifest.clocks.sample_clocks,
            std::slice::from_mut(&mut trial),
        )?;
        let mut class = classify_trial(&evidence[0]);
        if !found && class == TrialClass::Success {
            class = TrialClass::Incomplete;
        }
        classes.push(class);
        first_matches.push(exact_start);
        heard.push(found);
        target_rows.push(json!({
            "trial": index, "class": format!("{class:?}"), "capture_first": capture_first.map(|point| point.ticks_in(point.domain()).unwrap_or_default()),
            "requested_capture_first": first, "hardware_time": exact_start, "waveform_found": found,
        }));
    }
    let (full_duplex, hardware_time) = loopback_values(&classes, &first_matches, &heard);
    let rejected = classes.contains(&TrialClass::AdmissionRejection);
    let value = |key: &str, worst: bool| -> Result<ValueRecord, String> {
        if rejected {
            return Ok(ValueRecord::Unmeasured {
                key: Key::parse(key).map_err(|error| error.to_string())?,
                reason: "Phase 8 stage 3c-2c: validate or prepare refused a loopback Run, so no trial measured it.".to_owned(),
            });
        }
        Ok(ValueRecord::Measured {
            key: Key::parse(key).map_err(|error| error.to_string())?,
            worst: model::Worst::Boolean(worst),
            trials: observation_trials(plan.loopback_trials)?,
            condition: condition.to_owned(),
            test: "tests/hardware.rs::hw_measurements_record".to_owned(),
        })
    };
    Ok(MeasurementGroup {
        conditions: vec![duplex_condition(condition)],
        values: vec![value("radio.full_duplex", full_duplex)?, value("radio.hardware_time", hardware_time)?],
        observations: vec![observation(
            "provider_full_duplex",
            "tests/hardware.rs::hw_measurements_record",
            Some(condition.to_owned()),
            observation_trials(plan.loopback_trials)?,
            json!({ "interval_ns": plan.interval_ns, "trials": target_rows, "full_duplex": full_duplex, "hardware_time": hardware_time }),
        )?],
    })
}

fn read_capture_samples(artifact: &ArtifactRef) -> Option<Vec<(f32, f32)>> {
    assert_eq!(artifact.contract.as_ref().map(|c| c.as_str()), Some("ezsdr.stream.cf32"), "this helper reads cf32");
    if artifact.partial {
        return None;
    }
    let path = artifact.uri.strip_prefix("file://")?;
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() % 8 != 0 {
        return None;
    }
    bytes.chunks_exact(8).map(|frame| Some((f32::from_le_bytes(frame[0..4].try_into().ok()?), f32::from_le_bytes(frame[4..8].try_into().ok()?)))).collect()
}

/// The six Manifest-derived outcomes for one trial. This accepts only immutable JSON sections
/// and the pre-booked plan, so attribution and completion can be unit-tested without a Device.
pub fn extract_trial_evidence(
    bursts: &Json,
    async_reports: &Json,
    rejected: &Json,
    radio_events: &Json,
    artifacts: &Json,
    clocks: &[SampleClockRecord],
    plans: &[TrialPlan],
) -> Result<Vec<TrialEvidence>, String> {
    let mut trials: Vec<_> = plans
        .iter()
        .map(|plan| {
            let mut trial = TrialEvidence::new(plan.start_tick, plan.end_tick, plan.expected_samples, plan.expected_end_tick, plan.completion);
            trial.admitted = plan.admitted;
            trial
        })
        .collect();
    if let Some(rows) = bursts.as_array() {
        for burst in rows {
            let Some(target) = serde_json::from_value::<TimePoint>(burst["target"].clone()).ok() else { continue };
            let matching: Vec<_> = plans.iter().enumerate().filter(|(_, plan)| plan.expected_target == Some(target)).map(|(i, _)| i).collect();
            if let [index] = matching.as_slice() {
                let plan = &plans[*index];
                let samples = burst["samples"].as_u64().unwrap_or_default();
                let end = serde_json::from_value::<BurstEnd>(burst["end"].clone()).ok();
                if trials[*index].record.is_some() {
                    trials[*index].unattributable = true;
                } else if end == Some(BurstEnd::Eob) {
                    let clock = clocks.iter().find(|clock| clock.domain == target.domain()).ok_or_else(|| "burst target has no SampleClock record".to_owned())?;
                    let end_sample = target
                        .ticks_in(target.domain())
                        .map_err(|error| error.to_string())?
                        .checked_add(i64::try_from(samples).map_err(|_| "burst sample count exceeds i64".to_owned())?)
                        .ok_or("burst end sample overflow")?;
                    let end_tick = sample_root_tick(clock, end_sample)?;
                    trials[*index].record = Some(TrialRecord { samples, end_tick });
                } else {
                    trials[*index].record = Some(TrialRecord { samples, end_tick: plan.expected_end_tick.saturating_sub(1) });
                }
            }
        }
    }
    for (index, plan) in plans.iter().enumerate() {
        if plan.completion == TrialCompletion::ReceiveCapture {
            trials[index].record = capture_record(artifacts, clocks, plan);
        }
    }
    if let Some(rows) = radio_events.as_array() {
        for event in rows {
            let name = event["kind"].as_str().unwrap_or_default();
            if name == "radio.TIME_ERROR" {
                let evidence = match event["payload"]["outcome"].as_str() {
                    Some("drop") => EvidenceKind::ProviderTimeError(ProviderTimeError::Drop),
                    Some("send_asap") => EvidenceKind::ProviderTimeError(ProviderTimeError::SendAsap),
                    Some("refused") => EvidenceKind::ProviderTimeError(ProviderTimeError::Refused),
                    Some("plan_violation") => EvidenceKind::ProviderTimeError(ProviderTimeError::PlanViolation),
                    Some("late_at_device") => EvidenceKind::ProviderTimeError(ProviderTimeError::LateAtDevice),
                    _ => EvidenceKind::UnknownTimeError,
                };
                let target = serde_json::from_value::<TimePoint>(event["payload"]["target"].clone()).ok();
                let matching: Vec<_> = plans.iter().enumerate().filter(|(_, plan)| target.is_some() && plan.expected_target == target).map(|(i, _)| i).collect();
                let tick = event_tick(event, clocks);
                if let [index] = matching.as_slice() {
                    if tick.is_some_and(|tick| plans[*index].start_tick <= tick && tick < plans[*index].end_tick) {
                        trials[*index].evidence.push(evidence);
                    } else {
                        trials[*index].unattributable = true;
                    }
                } else {
                    attribute_manifest_evidence(&mut trials, TimedEvidence { tick, span: None, kind: evidence });
                }
            } else {
                let kind = match name {
                    "radio.LATE_COMMAND" => EvidenceKind::LateCommand,
                    "radio.COMMAND_REJECTED" => EvidenceKind::CommandRejected,
                    "radio.RX_OVERFLOW" => EvidenceKind::RxOverflow,
                    "radio.TX_UNDERFLOW" => EvidenceKind::Underflow,
                    _ => continue,
                };
                attribute_manifest_evidence(&mut trials, TimedEvidence { tick: event_tick(event, clocks), span: None, kind });
            }
        }
    }
    if let Some(rows) = async_reports.as_array() {
        for report in rows {
            let kind = match report["code"].as_str().unwrap_or_default() {
                "BurstAck" => {
                    let tick = report["tick"].as_i64();
                    let Some(tick) = tick else {
                        for (index, plan) in plans.iter().enumerate() {
                            if plan.completion == TrialCompletion::TransmitBurstAck {
                                trials[index].unattributable = true;
                            }
                        }
                        continue;
                    };
                    let matching: Vec<_> = plans
                        .iter()
                        .enumerate()
                        .filter(|(_, plan)| {
                            plan.completion == TrialCompletion::TransmitBurstAck
                                && plan.start_tick <= tick
                                && tick < plan.end_tick
                                && plan.expected_target.and_then(|target| point_root_tick(target, clocks).ok()).is_some_and(|target| tick >= target)
                        })
                        .map(|(index, _)| index)
                        .collect();
                    if let [index] = matching.as_slice() {
                        trials[*index].burst_ack_ticks.push(tick);
                    } else {
                        for index in matching {
                            trials[index].unattributable = true;
                        }
                    }
                    continue;
                }
                "TimeError" => EvidenceKind::AsyncTimeError,
                "Underflow" => EvidenceKind::Underflow,
                "UnderflowInPacket" => EvidenceKind::UnderflowInPacket,
                "SeqError" => EvidenceKind::SequenceError,
                "SeqErrorInBurst" => EvidenceKind::SequenceErrorInBurst,
                _ => EvidenceKind::OtherAsync,
            };
            attribute_manifest_evidence(&mut trials, TimedEvidence { tick: report["tick"].as_i64(), span: None, kind });
        }
    }
    for trial in &mut trials {
        if trial.completion == TrialCompletion::TransmitBurstAck {
            match trial.burst_ack_ticks.len() {
                1 => trial.evidence.push(EvidenceKind::BurstAck),
                0 => {}
                _ => trial.unattributable = true,
            }
        }
    }
    if let Some(rows) = rejected.as_array() {
        if rows.iter().any(|row| row["reason"].as_str().is_some_and(|reason| reason.contains("send did not complete") || reason.contains("short send"))) {
            for (index, plan) in plans.iter().enumerate() {
                if plan.completion == TrialCompletion::TransmitBurstAck {
                    trials[index].evidence.push(EvidenceKind::ShortSendRejected);
                }
            }
        }
    }
    Ok(trials)
}

fn attribute_manifest_evidence(trials: &mut [TrialEvidence], evidence: TimedEvidence) {
    attribute_evidence(trials, evidence);
}

fn event_tick(event: &Json, clocks: &[SampleClockRecord]) -> Option<i64> {
    let point = serde_json::from_value::<TimePoint>(event["time"].clone()).ok()?;
    point_root_tick(point, clocks).ok()
}

fn point_root_tick(point: TimePoint, clocks: &[SampleClockRecord]) -> Result<i64, String> {
    if let Some(clock) = clocks.iter().find(|clock| clock.root == point.domain()) {
        return point.ticks_in(clock.root).map_err(|error| error.to_string());
    }
    let clock = clocks.iter().find(|clock| clock.domain == point.domain()).ok_or("event time has no known device root")?;
    sample_root_tick(clock, point.ticks_in(clock.domain).map_err(|error| error.to_string())?)
}

fn capture_record(artifacts: &Json, clocks: &[SampleClockRecord], plan: &TrialPlan) -> Option<TrialRecord> {
    let artifact = artifacts.get("rec")?.as_array()?.get(plan.capture_index?)?;
    if artifact.get("partial")?.as_bool()? {
        return None;
    }
    let maps = artifact.get("continuity")?.as_array()?;
    if maps.is_empty() {
        return None;
    }
    let mut samples = 0u64;
    for map in maps {
        if !map.get("gaps")?.as_array()?.is_empty() || !map.get("channel_gaps")?.as_array()?.is_empty() {
            return None;
        }
        let first: TimePoint = serde_json::from_value(map.get("first")?.clone()).ok()?;
        let end: TimePoint = serde_json::from_value(map.get("end")?.clone()).ok()?;
        let domain: ClockDomainId = serde_json::from_value(map.get("domain")?.clone()).ok()?;
        if first.domain() != domain || end.domain() != domain {
            return None;
        }
        let len = end.ticks_in(end.domain()).ok()?.checked_sub(first.ticks_in(first.domain()).ok()?)?;
        samples = samples.checked_add(u64::try_from(len).ok()?)?;
    }
    if samples != plan.expected_samples {
        return None;
    }
    if plan.cold_capture {
        if maps.len() != 2 {
            return None;
        }
        let capture_first: TimePoint = serde_json::from_value(maps[0].get("first")?.clone()).ok()?;
        if plan.capture_target.is_some_and(|target| target != capture_first) {
            return None;
        }
        let first_domain: ClockDomainId = serde_json::from_value(maps[0].get("domain")?.clone()).ok()?;
        let second_domain: ClockDomainId = serde_json::from_value(maps[1].get("domain")?.clone()).ok()?;
        if first_domain == second_domain {
            return None;
        }
        let old = clocks.iter().find(|clock| clock.domain == first_domain)?;
        let new = clocks.iter().find(|clock| clock.domain == second_domain)?;
        if old.stream() != new.stream() || old.root != new.root || !old.stream().is_some_and(|s| s.to_string().ends_with("usrp/rx/s0")) {
            return None;
        }
        let ended = old.ended_at?;
        let ended_root = ended.ticks_in(old.root).ok()?;
        if new.origin.ticks_in(new.root).ok()? <= ended_root {
            return None;
        }
        let origin_root = old.origin.ticks_in(old.root).ok()?;
        let numerator = i128::from(old.root_ticks_per_tick.num());
        let denominator = i128::from(old.root_ticks_per_tick.den());
        let elapsed = (i128::from(ended_root) - i128::from(origin_root)) * denominator;
        if elapsed.rem_euclid(numerator) != 0 {
            return None;
        }
        let e1 = elapsed / numerator;
        let recorded_end: TimePoint = serde_json::from_value(maps[0].get("end")?.clone()).ok()?;
        let new_first: TimePoint = serde_json::from_value(maps[1].get("first")?.clone()).ok()?;
        if i128::from(recorded_end.ticks_in(first_domain).ok()?) != e1 || new_first.ticks_in(second_domain).ok()? != 0 {
            return None;
        }
    }
    Some(TrialRecord { samples, end_tick: plan.expected_end_tick })
}

fn observation_trials(trials: usize) -> Result<u32, String> {
    u32::try_from(trials).map_err(|_| "measurement observation exceeds the record's u32 trial limit".to_owned())
}

fn evidence_from_sections(
    bursts: &Json,
    async_reports: &Json,
    rejected: &Json,
    radio_events: &Json,
    artifacts: &Json,
    clocks: &[SampleClockRecord],
    plans: &[TrialPlan],
) -> Result<Vec<TrialEvidence>, String> {
    extract_trial_evidence(bursts, async_reports, rejected, radio_events, artifacts, clocks, plans)
}

fn evidence_from_manifest(manifest: &Manifest, plans: &[TrialPlan]) -> Result<Vec<TrialEvidence>, String> {
    let events = serde_json::to_value(super::delivered(manifest)?).map_err(|error| error.to_string())?;
    let artifacts = serde_json::to_value(&manifest.artifacts).map_err(|error| error.to_string())?;
    evidence_from_sections(super::section(manifest, "bursts"), super::section(manifest, "async"), super::section(manifest, "rejected"), &events, &artifacts, &manifest.clocks.sample_clocks, plans)
}

pub fn trial_class_name(class: TrialClass) -> &'static str {
    match class {
        TrialClass::AdmissionRejection => "AdmissionRejection",
        TrialClass::ProviderFailure => "ProviderFailure",
        TrialClass::DeviceFailure => "DeviceFailure",
        TrialClass::Incomplete => "Incomplete",
        TrialClass::Unattributable => "Unattributable",
        TrialClass::Success => "Success",
    }
}

fn candidate_stage_json(condition: &str, value: u64, trials: &[TrialClass], effective_leads_ns: &[Option<i64>]) -> Json {
    let mut counts = BTreeMap::from([("AdmissionRejection", 0usize), ("ProviderFailure", 0), ("DeviceFailure", 0), ("Incomplete", 0), ("Unattributable", 0), ("Success", 0)]);
    for trial in trials {
        *counts.get_mut(trial_class_name(*trial)).expect("all trial classes are listed") += 1;
    }
    json!({ "condition": condition, "candidate": value, "classes": counts, "effective_lead_ns": effective_leads_ns,
        "trials": trials.iter().enumerate().map(|(index, class)| json!({ "trial": index, "class": trial_class_name(*class), "effective_lead_ns": effective_leads_ns.get(index) })).collect::<Vec<_>>() })
}

fn tx_candidate_stage_json(condition: &str, value: u64, trials: &[TrialClass], effective_leads_ns: &[Option<i64>], evidence: &[TrialEvidence]) -> Json {
    let mut stage = candidate_stage_json(condition, value, trials, effective_leads_ns);
    if let Some(rows) = stage["trials"].as_array_mut() {
        for (row, trial) in rows.iter_mut().zip(evidence) {
            row["expected_end_tick"] = json!(trial.expected_end_tick);
            row["burst_ack_ticks"] = json!(trial.burst_ack_ticks);
            row["burst_ack_offsets_from_expected_end_ticks"] = json!(trial.burst_ack_ticks.iter().map(|tick| tick.checked_sub(trial.expected_end_tick)).collect::<Vec<_>>());
        }
    }
    stage
}

fn cold_candidate_stage_json(condition: &str, value: u64, trials: &[TrialClass], effective_leads_ns: &[Option<i64>], from_rate_hz: u64, to_rate_hz: u64, trial_count: usize) -> Json {
    let mut stage = candidate_stage_json(condition, value, trials, effective_leads_ns);
    stage["rate_pair_hz"] = json!([from_rate_hz, to_rate_hz]);
    stage["trial_transitions_hz"] = json!((0..trial_count).map(|index| { if index % 2 == 0 { [from_rate_hz, to_rate_hz] } else { [to_rate_hz, from_rate_hz] } }).collect::<Vec<_>>());
    stage
}

fn numeric_value(key: &str, summary: &CandidateSummary, candidates: &BTreeMap<String, Vec<CandidateStage>>, required_trials: usize, test: &str) -> Result<ValueRecord, String> {
    let key = Key::parse(key).map_err(|error| error.to_string())?;
    let Some(worst) = summary.worst else {
        return Ok(ValueRecord::Unmeasured { key, reason: summary.unmeasured_reason.clone().unwrap_or_else(|| "No candidate satisfies the successful-edge rule.".to_owned()) });
    };
    let condition = summary.limiting_condition.as_deref().ok_or("selected measurement has no limiting condition")?;
    let trials = candidates.get(condition).and_then(|stages| stages.iter().find(|stage| stage.value == worst)).map(|stage| stage.trials.len()).unwrap_or(required_trials);
    Ok(ValueRecord::Measured {
        key,
        worst: model::Worst::Number(worst as f64),
        trials: u32::try_from(trials).map_err(|_| "measured trial count exceeds u32".to_owned())?,
        condition: condition.to_owned(),
        test: test.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ezsdr_kernel::contract::{DataContractId, PortRef};
    use ezsdr_kernel::id::DataLinkId;
    use ezsdr_kernel::stream::{BlockFlags, ChannelMask, SampleBlock};

    #[test]
    fn every_environment_name_the_plan_reads_is_listed_and_lists_are_checked() {
        let values: BTreeMap<String, String> = [
            ("EZSDR_MEASURE_STEP_TRIALS", "7"),
            ("EZSDR_MEASURE_OVERFLOW_TRIALS", "8"),
            ("EZSDR_MEASURE_THROUGHPUT_SECS", "9"),
            ("EZSDR_MEASURE_LOOPBACK_TRIALS", "10"),
            ("EZSDR_MEASUREMENT_NICS", "eth0 eth1"),
            ("EZSDR_BENCH_NIC", "ignored"),
            ("EZSDR_MEASURE_TIMED_LEADS_NS", "3500000, 4000000"),
            ("EZSDR_MEASURE_TIMED_LEAD_TX_RATES_HZ", "1000000,10000000"),
            ("EZSDR_MEASURE_RX_START_LEADS_NS", "3000000,4000000,5000000"),
            ("EZSDR_MEASURE_RX_START_RATES_HZ", "10000000,100000000"),
            ("EZSDR_MEASURE_RX_START_CHANNELS", "2"),
            ("EZSDR_MEASURE_OVERFLOW_AFTER_MS", "100"),
            ("EZSDR_TX_WAVEFORM_SAMPLES", "20000"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
        assert_eq!(values.keys().map(String::as_str).collect::<BTreeSet<_>>(), MeasurementPlan::ENV_NAMES.into_iter().collect::<BTreeSet<_>>(), "this test names every variable `process_env` reads");
        let plan = MeasurementPlan::from_env(&values).unwrap();
        assert_eq!((plan.step_trials, plan.overflow_trials, plan.throughput_seconds, plan.loopback_trials), (7, 8, 9, 10));
        assert_eq!(plan.nics, ["eth0", "eth1"]);
        assert_eq!(plan.timed_command_leads_ns, [3_500_000, 4_000_000]);
        assert_eq!(plan.timed_command_tx_rates_hz, [1_000_000, 10_000_000]);
        assert_eq!(plan.rx_start_leads_ns, [3_000_000, 4_000_000, 5_000_000]);
        assert_eq!(plan.rx_start_rates_hz, [10_000_000, 100_000_000]);
        assert_eq!((plan.rx_start_channels, plan.overflow_after_ms, plan.tx_waveform_samples), (2, 100, 20_000));
        let with = |name: &str, value: &str| MeasurementPlan::from_env(&BTreeMap::from([(name.to_owned(), value.to_owned())]));
        assert!(with("EZSDR_MEASURE_RX_START_RATES_HZ", "10000000,1000000").is_err(), "descending");
        assert!(with("EZSDR_MEASURE_RX_START_RATES_HZ", "1000000,1000000").is_err(), "repeated");
        assert!(with("EZSDR_MEASURE_TIMED_LEADS_NS", "0,1").is_err(), "a zero rung");
        assert!(with("EZSDR_MEASURE_TIMED_LEADS_NS", "1,x").is_err(), "not a number");
        assert!(with("EZSDR_MEASURE_RX_START_CHANNELS", "3").is_err(), "the group runs on 1 or 2 channels");
        assert_eq!(MeasurementPlan::from_env(&BTreeMap::new()).unwrap().rx_start_rates_hz, [1_000_000], "the record's own plan is unchanged");
    }

    #[test]
    fn reopened_plan_halves_counts_rounding_up_and_never_zero() {
        let mut plan = MeasurementPlan { step_trials: 3, throughput_seconds: 5, ..MeasurementPlan::default() };
        let reopened = plan.reopened_plan();
        assert_eq!((reopened.step_trials, reopened.throughput_seconds), (2, 3));
        plan.step_trials = 0;
        plan.throughput_seconds = 0;
        let reopened = plan.reopened_plan();
        assert_eq!((reopened.step_trials, reopened.throughput_seconds), (1, 1));
    }

    #[test]
    fn coercion_readbacks_keep_only_exact_gain_rate_and_antenna_values() {
        let points = vec![NumericReadback { requested: 1.0, returned: Some(1.0 + 1e-13), error: None }, NumericReadback { requested: 2.0, returned: Some(2.1), error: None }];
        let gain = coercion_grid_value("radio.rx.c0.gain_db", &points, "coercion", "test", gain_readback_matches).unwrap();
        assert!(matches!(gain, ValueRecord::Measured { worst: model::Worst::Grid(model::GridValue::Values { values }), .. } if values == [1.0]));
        let rate = coercion_grid_value("radio.rx.s0.sample_rate_hz", &points, "coercion", "test", rate_readback_matches).unwrap();
        assert!(matches!(rate, ValueRecord::Measured { worst: model::Worst::Grid(model::GridValue::Values { values }), .. } if values == [1.0]));
        assert!(!gain_readback_matches(1.0, 1.0 + 1e-8));
        assert!(!rate_readback_matches(1.0, 1.0 + 1e-10));
        let failed =
            coercion_grid_value("radio.rx.c0.gain_db", &[NumericReadback { requested: 3.0, returned: None, error: Some("set_gain failed".to_owned()) }], "coercion", "test", |requested, actual| {
                requested == actual
            })
            .unwrap();
        assert!(matches!(failed, ValueRecord::Unmeasured { reason, .. } if reason.contains("set_gain failed")));

        let half_db = (0..=5).map(|index| NumericReadback { requested: index as f64 / 10.0, returned: Some(if index < 3 { 0.0 } else { 0.5 }), error: None }).collect::<Vec<_>>();
        let one_db = (0..=5).map(|index| NumericReadback { requested: index as f64 / 5.0, returned: Some(if index < 3 { 0.0 } else { 1.0 }), error: None }).collect::<Vec<_>>();
        let uneven = [0.0, 0.5, 1.5].into_iter().map(|value| NumericReadback { requested: value, returned: Some(value), error: None }).collect::<Vec<_>>();
        assert!(matches!(gain_step_value("radio.rx.c0.gain_step_db", &half_db, "coercion", "test").unwrap(), ValueRecord::Measured { worst: model::Worst::Number(value), .. } if value == 0.5));
        assert!(matches!(gain_step_value("radio.rx.c0.gain_step_db", &one_db, "coercion", "test").unwrap(), ValueRecord::Measured { worst: model::Worst::Number(value), .. } if value == 1.0));
        assert!(matches!(gain_step_value("radio.rx.c0.gain_step_db", &uneven, "coercion", "test").unwrap(), ValueRecord::Measured { worst: model::Worst::Number(value), .. } if value == 1.0));
        let antennas = vec![
            AntennaReadback { requested: "RX2".to_owned(), returned: Some("RX2".to_owned()), error: None },
            AntennaReadback { requested: "TX/RX".to_owned(), returned: Some("RX2".to_owned()), error: None },
        ];
        assert!(matches!(antenna_value("radio.rx.c0.antenna", &antennas, "coercion", "test").unwrap(), ValueRecord::Measured { worst: model::Worst::Texts(values), .. } if values == ["RX2"]));
        assert!(matches!(
            antenna_value("radio.rx.c0.antenna", &[AntennaReadback { requested: "RX2".to_owned(), returned: None, error: None }], "coercion", "test").unwrap(),
            ValueRecord::Unmeasured { .. }
        ));
        assert_eq!(fine_gain_points(&Grid::Step { lo: 0.0, hi: 0.5, step: 0.5 }).unwrap(), [0.0, 0.1, 0.2, 0.3, 0.4, 0.5]);
    }

    #[test]
    fn gain_grid_comparison_rejects_a_profile_point_missing_from_readback() {
        let device = super::super::fake(super::super::one_obx());
        let dir = super::super::TempDir::new();
        let doc = super::super::bench_profile(&*device, &dir, Json::Object(Default::default()), super::super::bench_envelope(&*device), false);
        let binding = radio_binding(&doc).unwrap();
        let description = description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN).unwrap();
        let mut record = build_record(Source::Fake, &binding, &*device, &rehearsal_metadata(), MeasurementGroup::default(), &description).unwrap();
        record.source = Source::Hardware;
        record.conditions.push(raw_condition("coercion"));
        let key = Key::parse("radio.rx.c0.gain_db").unwrap();
        let all = grid_points(&description.rx[0].gain).unwrap();
        let set = |record: &mut Record, values: Vec<f64>| {
            let row = record
                .values
                .iter_mut()
                .find(|row| match row {
                    ValueRecord::Measured { key: found, .. } | ValueRecord::Unmeasured { key: found, .. } => found == &key,
                })
                .unwrap();
            *row = ValueRecord::Measured {
                key: key.clone(),
                worst: model::Worst::Grid(model::GridValue::Values { values }),
                trials: 64,
                condition: "coercion".to_owned(),
                test: "tests/hardware.rs::hw_measurements_record".to_owned(),
            };
        };
        set(&mut record, all.clone());
        assert!(model::compare(&record, &description).iter().all(|violation| violation.key != key.as_str()));
        let mut missing = all;
        missing.retain(|value| *value != 0.5);
        set(&mut record, missing);
        assert!(model::compare(&record, &description).iter().any(|violation| violation.key == key.as_str() && violation.reason.starts_with("profile grid is not a subset")));
    }

    fn synthetic_clock(domain: ClockDomainId, stream: &str, origin: i64, ended_at: Option<i64>) -> SampleClockRecord {
        let root = ClockDomainId::local(20);
        SampleClockRecord {
            owner: ezsdr_kernel::time::SampleClockOwner::Stream(ezsdr_kernel::id::ResourceId::parse(stream).unwrap()),
            domain,
            root,
            root_ticks_per_tick: ezsdr_kernel::time::Rational::new(1, 1).unwrap(),
            origin: TimePoint::new(root, origin),
            ended_at: ended_at.map(|tick| TimePoint::new(root, tick)),
            nominal_rate: ezsdr_kernel::time::Rational::new(1, 1).unwrap(),
            estimate: None,
            annotations: Default::default(),
        }
    }

    fn synthetic_tx_plan(start_tick: i64, end_tick: i64, target_tick: i64) -> TrialPlan {
        let target = TimePoint::new(ClockDomainId::local(21), target_tick);
        TrialPlan {
            start_tick,
            end_tick,
            admitted: true,
            expected_target: Some(target),
            expected_samples: 4,
            expected_end_tick: target_tick + 4,
            booked_tick: Some(start_tick),
            completion: TrialCompletion::TransmitBurstAck,
            capture_index: None,
            capture_target: None,
            cold_capture: false,
        }
    }

    fn synthetic_burst(target: TimePoint, samples: u64, end: &str) -> Json {
        json!([{ "target": target, "samples": samples, "end": end }])
    }

    fn synthetic_radio_event(kind: &str, tick: i64, payload: Json) -> Json {
        json!([{ "kind": kind, "time": TimePoint::new(ClockDomainId::local(20), tick), "payload": payload }])
    }

    #[test]
    fn effective_lead_uses_the_action_receipt_instead_of_a_later_clock_read() {
        let target = 300;
        let root = ClockDomainId::local(21);
        let receipt = 100;
        let later_post_submit_read = 150;
        assert_eq!(effective_lead_ns(target, TimePoint::new(root, receipt), root, 1_000_000_000).unwrap(), (receipt, 200));
        assert_eq!(effective_lead_ns(target, TimePoint::new(root, later_post_submit_read), root, 1_000_000_000).unwrap(), (later_post_submit_read, 150));
    }

    #[test]
    fn cold_observations_record_both_rates_and_each_transition_direction() {
        let stage = cold_candidate_stage_json("cold-1msps-2msps", 1, &[TrialClass::Success; 2], &[None, None], 1_000_000, 2_000_000, 2);
        assert_eq!(stage["rate_pair_hz"], json!([1_000_000, 2_000_000]));
        assert_eq!(stage["trial_transitions_hz"], json!([[1_000_000, 2_000_000], [2_000_000, 1_000_000]]));
    }

    fn complete(start: i64) -> TrialEvidence {
        let mut trial = TrialEvidence::new(start, start + 10, 4, start + 10, TrialCompletion::TransmitBurstAck);
        trial.record = Some(TrialRecord { samples: 4, end_tick: start + 10 });
        trial.evidence.push(EvidenceKind::BurstAck);
        trial
    }

    fn complete_receive(start: i64) -> TrialEvidence {
        let mut trial = TrialEvidence::new(start, start + 10, 4, start + 10, TrialCompletion::ReceiveCapture);
        trial.record = Some(TrialRecord { samples: 4, end_tick: start + 10 });
        trial
    }

    #[test]
    fn classify_trial_failure_origin_and_completion_evidence() {
        let mut trial = complete(10);
        assert_eq!(classify_trial(&trial), TrialClass::Success);
        assert_eq!(classify_trial(&complete_receive(10)), TrialClass::Success, "an RX capture ends from its complete record, not a TX BurstAck");
        trial.admitted = false;
        assert_eq!(classify_trial(&trial), TrialClass::AdmissionRejection);

        for error in [ProviderTimeError::Drop, ProviderTimeError::SendAsap, ProviderTimeError::Refused, ProviderTimeError::PlanViolation] {
            let mut trial = complete(10);
            trial.evidence.push(EvidenceKind::ProviderTimeError(error));
            assert_eq!(classify_trial(&trial), TrialClass::ProviderFailure, "{error:?}");
        }
        for error in [EvidenceKind::LateCommand, EvidenceKind::CommandRejected] {
            let mut trial = complete(10);
            trial.evidence.push(error);
            assert_eq!(classify_trial(&trial), TrialClass::ProviderFailure, "{error:?}");
        }
        for error in [
            EvidenceKind::ProviderTimeError(ProviderTimeError::LateAtDevice),
            EvidenceKind::AsyncTimeError,
            EvidenceKind::Underflow,
            EvidenceKind::UnderflowInPacket,
            EvidenceKind::SequenceError,
            EvidenceKind::SequenceErrorInBurst,
        ] {
            let mut trial = complete(10);
            trial.evidence.push(error);
            assert_eq!(classify_trial(&trial), TrialClass::DeviceFailure, "{error:?}");
        }
        let mut ambiguous = complete(10);
        ambiguous.evidence.extend([EvidenceKind::ProviderTimeError(ProviderTimeError::Drop), EvidenceKind::AsyncTimeError]);
        assert_eq!(classify_trial(&ambiguous), TrialClass::Unattributable);
    }

    #[test]
    fn incomplete_or_unattributable_trials_never_pass() {
        let mut missing = complete(0);
        missing.record = None;
        assert_eq!(classify_trial(&missing), TrialClass::Incomplete);
        let mut no_ack = complete(0);
        no_ack.evidence.clear();
        assert_eq!(classify_trial(&no_ack), TrialClass::Incomplete);
        let mut wrong_samples = complete(0);
        wrong_samples.record.as_mut().unwrap().samples -= 1;
        assert_eq!(classify_trial(&wrong_samples), TrialClass::Incomplete);
        let mut wrong_end = complete(0);
        wrong_end.record.as_mut().unwrap().end_tick -= 1;
        assert_eq!(classify_trial(&wrong_end), TrialClass::Incomplete);
        let mut short_send = complete(0);
        short_send.evidence.push(EvidenceKind::ShortSendRejected);
        assert_eq!(classify_trial(&short_send), TrialClass::Incomplete);

        let mut trials = vec![complete(0), complete(20)];
        attribute_evidence(&mut trials, TimedEvidence { tick: Some(10), span: None, kind: EvidenceKind::BurstAck });
        assert!(trials[0].unattributable, "an interval-end report belongs to neither adjacent trial");
        assert_eq!(classify_trial(&trials[0]), TrialClass::Unattributable);
        trials[0].unattributable = false;
        trials[0].open = true;
        attribute_evidence(&mut trials, TimedEvidence { tick: None, span: None, kind: EvidenceKind::BurstAck });
        assert!(trials[0].unattributable, "tick-free report fails the open trial");
        trials[0].open = false;
        attribute_evidence(&mut trials, TimedEvidence { tick: Some(99), span: None, kind: EvidenceKind::BurstAck });
        assert!(trials[1].unattributable, "an out-of-range report fails the preceding trial");
        let mut spanning = vec![complete(0), complete(20)];
        attribute_evidence(&mut spanning, TimedEvidence { tick: None, span: Some((5, 25)), kind: EvidenceKind::BurstAck });
        assert!(spanning.iter().all(|trial| trial.unattributable), "an acknowledgement spanning trials is ambiguous");
        assert!(spanning.iter().all(|trial| classify_trial(trial) == TrialClass::Unattributable));

        for span in [(5, 15), (-5, 5)] {
            let mut crossing = vec![complete(0)];
            attribute_evidence(&mut crossing, TimedEvidence { tick: None, span: Some(span), kind: EvidenceKind::BurstAck });
            assert!(crossing[0].unattributable, "a span crossing one trial edge is not contained: {span:?}");
        }
        let mut contained = vec![complete(0)];
        attribute_evidence(&mut contained, TimedEvidence { tick: None, span: Some((5, 10)), kind: EvidenceKind::BurstAck });
        assert!(!contained[0].unattributable, "a span contained in its trial is attributable");

        let mut before_first = vec![complete(10)];
        attribute_evidence(&mut before_first, TimedEvidence { tick: Some(0), span: None, kind: EvidenceKind::LateCommand });
        assert!(before_first[0].unattributable, "failure evidence before the first trial invalidates it");

        let mut matched_async = vec![complete(0)];
        attribute_evidence(&mut matched_async, TimedEvidence { tick: Some(5), span: None, kind: EvidenceKind::AsyncTimeError });
        assert_eq!(classify_trial(&matched_async[0]), TrialClass::DeviceFailure, "a report inside the trial is device evidence");
        let mut unmatched_async = vec![complete(0)];
        attribute_evidence(&mut unmatched_async, TimedEvidence { tick: Some(99), span: None, kind: EvidenceKind::AsyncTimeError });
        assert_eq!(classify_trial(&unmatched_async[0]), TrialClass::Unattributable, "a report outside every trial cannot be credited to it");
    }

    #[test]
    fn manifest_evidence_classifies_tx_ack_and_out_of_range_failure_evidence() {
        let clock = synthetic_clock(ClockDomainId::local(21), "usrp/tx/s0", 0, None);
        let clocks = [clock];
        let plan = synthetic_tx_plan(90, 120, 100);
        let burst = synthetic_burst(plan.expected_target.unwrap(), 4, "eob");
        let ack = json!([{ "code": "BurstAck", "tick": 102 }]);
        let empty = json!([]);
        let no_artifacts = json!({});
        let evidence = |plan: &TrialPlan, bursts: &Json, async_rows: &Json, rejected: &Json, events: &Json| {
            extract_trial_evidence(bursts, async_rows, rejected, events, &no_artifacts, &clocks, std::slice::from_ref(plan)).unwrap()
        };

        let completed = evidence(&plan, &burst, &ack, &empty, &empty);
        assert_eq!(classify_trial(&completed[0]), TrialClass::Success, "the ACK need not equal the exclusive sample end");
        assert_eq!(completed[0].burst_ack_ticks, [102]);
        let tx_stage = tx_candidate_stage_json("tx-1msps", 1, &[TrialClass::Success], &[Some(3)], &completed);
        assert_eq!(tx_stage["trials"][0]["expected_end_tick"], 104);
        assert_eq!(tx_stage["trials"][0]["burst_ack_offsets_from_expected_end_ticks"], json!([-2]));
        assert_eq!(classify_trial(&evidence(&plan, &burst, &empty, &empty, &empty)[0]), TrialClass::Incomplete, "a missing ACK does not complete a recorded burst");
        let multiple_acks = json!([{ "code": "BurstAck", "tick": 101 }, { "code": "BurstAck", "tick": 103 }]);
        assert_eq!(classify_trial(&evidence(&plan, &burst, &multiple_acks, &empty, &empty)[0]), TrialClass::Unattributable, "multiple ACKs in one isolated trial cannot be assigned");
        let before_trial = synthetic_radio_event("radio.RX_OVERFLOW", 89, json!({}));
        assert_eq!(classify_trial(&evidence(&plan, &burst, &ack, &empty, &before_trial)[0]), TrialClass::Unattributable, "a known failure before the first trial invalidates it");
        let after_trial = synthetic_radio_event("radio.RX_OVERFLOW", 120, json!({}));
        assert_eq!(classify_trial(&evidence(&plan, &burst, &ack, &empty, &after_trial)[0]), TrialClass::Unattributable, "a known failure after the last trial invalidates it");

        let mut rejected_plan = plan.clone();
        rejected_plan.admitted = false;
        assert_eq!(classify_trial(&evidence(&rejected_plan, &empty, &empty, &empty, &empty)[0]), TrialClass::AdmissionRejection);

        let provider_error = synthetic_radio_event("radio.TIME_ERROR", 95, json!({ "outcome": "drop", "target": plan.expected_target }));
        assert_eq!(classify_trial(&evidence(&plan, &empty, &empty, &empty, &provider_error)[0]), TrialClass::ProviderFailure);
        let device_error = synthetic_radio_event("radio.RX_OVERFLOW", 95, json!({}));
        assert_eq!(classify_trial(&evidence(&plan, &empty, &empty, &empty, &device_error)[0]), TrialClass::DeviceFailure);
        assert_eq!(classify_trial(&evidence(&plan, &burst, &empty, &empty, &empty)[0]), TrialClass::Incomplete, "a burst record without its ACK is incomplete");
        let truncated = synthetic_burst(plan.expected_target.unwrap(), 4, "discontinuity");
        assert_eq!(classify_trial(&evidence(&plan, &truncated, &ack, &empty, &empty)[0]), TrialClass::Incomplete, "a started but non-EOB burst is incomplete");

        let tickless = json!([{ "code": "TimeError", "tick": null }]);
        assert_eq!(classify_trial(&evidence(&plan, &empty, &tickless, &empty, &empty)[0]), TrialClass::Unattributable);
        let unknown_time_error = synthetic_radio_event("radio.TIME_ERROR", 95, json!({ "outcome": "future_outcome", "target": plan.expected_target }));
        assert_eq!(classify_trial(&evidence(&plan, &burst, &ack, &empty, &unknown_time_error)[0]), TrialClass::Unattributable, "an unknown TIME_ERROR outcome cannot be ignored");
        let short_send = json!([{ "reason": "UR-22: a send did not complete within 1 s" }]);
        assert_eq!(classify_trial(&evidence(&plan, &burst, &ack, &short_send, &empty)[0]), TrialClass::Incomplete);

        let first = synthetic_tx_plan(90, 104, 100);
        let second = synthetic_tx_plan(104, 220, 200);
        let crossing_ack = json!([{ "code": "BurstAck", "tick": 104 }]);
        let crossed = extract_trial_evidence(&synthetic_burst(first.expected_target.unwrap(), 4, "eob"), &crossing_ack, &empty, &empty, &no_artifacts, &clocks, &[first, second]).unwrap();
        assert!(crossed.iter().all(|trial| classify_trial(trial) == TrialClass::Incomplete), "a boundary ACK before the next target cannot complete either trial");
    }

    #[test]
    fn cold_capture_evidence_requires_two_contiguous_clock_segments() {
        let old_domain = ClockDomainId::local(21);
        let new_domain = ClockDomainId::local(22);
        let old = synthetic_clock(old_domain, "usrp/rx/s0", 0, Some(200));
        let new = synthetic_clock(new_domain, "usrp/rx/s0", 250, None);
        let target = TimePoint::new(old_domain, 100);
        let plan = TrialPlan {
            start_tick: 90,
            end_tick: 400,
            admitted: true,
            expected_target: None,
            expected_samples: 200,
            expected_end_tick: 0,
            booked_tick: Some(150),
            completion: TrialCompletion::ReceiveCapture,
            capture_index: Some(0),
            capture_target: Some(target),
            cold_capture: true,
        };
        let map = |domain, first, end| {
            json!({
                "domain": domain, "gaps": [], "channel_gaps": [],
                "first": TimePoint::new(domain, first), "end": TimePoint::new(domain, end),
            })
        };
        let artifacts = json!({ "rec": [{ "partial": false, "continuity": [map(old_domain, 100, 200), map(new_domain, 0, 100)] }] });
        let empty = json!([]);
        let evidence = extract_trial_evidence(&empty, &empty, &empty, &empty, &artifacts, &[old.clone(), new], std::slice::from_ref(&plan)).unwrap();
        assert_eq!(classify_trial(&evidence[0]), TrialClass::Success);

        let mut with_gap = artifacts.clone();
        with_gap["rec"][0]["continuity"][0]["gaps"] = json!([{ "len": 1 }]);
        let evidence = extract_trial_evidence(&empty, &empty, &empty, &empty, &with_gap, std::slice::from_ref(&old), std::slice::from_ref(&plan)).unwrap();
        assert_eq!(classify_trial(&evidence[0]), TrialClass::Incomplete);
        let wrong_origin = synthetic_clock(new_domain, "usrp/rx/s0", 200, None);
        let evidence = extract_trial_evidence(&empty, &empty, &empty, &empty, &artifacts, &[old, wrong_origin], &[plan]).unwrap();
        assert_eq!(classify_trial(&evidence[0]), TrialClass::Incomplete, "the new clock origin must follow the old clock's cut");
    }

    #[test]
    fn throughput_success_requires_sample_tolerance_and_no_overflow() {
        let clock = synthetic_clock(ClockDomainId::local(21), "usrp/rx/s0", 100, Some(1_200));
        let (interval, expected) = expected_rx_samples(&clock, 1_000, 1_000).unwrap();
        assert_eq!((interval, expected), (1_100, 1_100), "the recorded interval includes delayed shutdown");
        let missing_end = synthetic_clock(ClockDomainId::local(21), "usrp/rx/s0", 100, None);
        assert_eq!(expected_rx_samples(&missing_end, 1_000, 1_000), None, "without an ended SampleClock there is no measured interval");
        assert_eq!(throughput_trial_class(1_100, Some(expected), 100, false), TrialClass::Success);
        assert_eq!(throughput_trial_class(1_200, Some(expected), 100, false), TrialClass::Success, "a one-packet difference is within the permitted tolerance");
        assert_eq!(throughput_trial_class(900, Some(expected), 100, false), TrialClass::Incomplete, "a sample deficit beyond one packet remains incomplete");
        assert_eq!(throughput_trial_class(1_100, None, 100, false), TrialClass::Incomplete, "a SampleClock without an end cannot define an expected count");
        assert_eq!(throughput_trial_class(1_100, Some(expected), 100, true), TrialClass::DeviceFailure, "an overflow fails even with the expected sample count");
    }

    /// The Provider's `timing` rows of an overflow Run: the reader resumed at root tick `resumed` (`rx_stall`, UR-34) and the first block was read with the X300's 1 996-sample packet and a 2 000-sample block
    /// (`first_rx_block`, UR-17).
    fn stall_timing(resumed: i64) -> Json {
        json!([
            { "what": "first_rx_block", "index": 0, "host_delay_ms": 1, "packet_samples": 1_996, "block_len": 2_000 },
            { "what": "rx_stall", "ms": 1, "resumed": resumed },
        ])
    }

    /// A sample clock `ratio` root ticks a sample, its sample zero at root tick `origin`.
    fn clock_at(origin: i64, ratio: (u64, u64)) -> SampleClockRecord {
        SampleClockRecord { root_ticks_per_tick: ezsdr_kernel::time::Rational::new(ratio.0, ratio.1).unwrap(), ..synthetic_clock(ClockDomainId::local(21), "usrp/rx/s0", origin, None) }
    }

    #[test]
    fn overflow_evidence_requires_one_overrun_one_matching_gap_and_the_measured_rate() {
        let domain = ClockDomainId::local(21);
        let mut clock = synthetic_clock(domain, "usrp/rx/s0", 0, None);
        clock.nominal_rate = ezsdr_kernel::time::Rational::new(1_000_000, 1).unwrap();
        let clocks = [clock.clone()];
        let event = |cause: &str, lost: u64| {
            json!([{
                "source": { "kind": "node", "node": { "node": 0, "path": "usrp/rx/s0" } },
                "time": TimePoint::new(domain, 2_000),
                "kind": "radio.RX_OVERFLOW",
                "payload": { "cause": cause, "lost": lost },
            }])
        };
        let gap = |len: u64, lost: Json| json!({ "start": TimePoint::new(domain, 2_000), "cause": { "kind": "overflow_restart" }, "len": len, "lost": lost });
        let artifacts = |gaps: Json| {
            json!({ "rec": [{ "partial": false, "continuity": [{
            "domain": domain, "first": TimePoint::new(domain, 0), "end": TimePoint::new(domain, 3_000), "gaps": gaps, "channel_gaps": []
        }] }] })
        };
        let extract = |events: &Json, artifacts: &Json, rate| extract_overflow_trial(events, artifacts, &clocks, rate, &stall_timing(2_000));
        let complete = extract(&event("overrun", 50), &artifacts(json!([gap(50, json!(50))])), 1_000_000);
        assert_eq!(complete.class, TrialClass::Success);
        assert_eq!(complete.gap_ns, Some(50_000));
        assert_eq!(complete.gaps[0].len, 50);
        assert_eq!(complete.restart_after_resume.nanoseconds, Some(50_000));
        let mut partial_capture = artifacts(json!([gap(50, json!(50))]));
        partial_capture["rec"][0]["partial"] = json!(true);
        assert_eq!(extract(&event("overrun", 50), &partial_capture, 1_000_000).class, TrialClass::Incomplete, "a partial capture cannot provide a complete overflow trial");
        assert_eq!(samples_to_ns_ceil(1, 3), Some(333_333_334), "fractional sample periods round upward conservatively");
        assert_eq!(extract(&json!([]), &artifacts(json!([gap(50, json!(50))])), 1_000_000).class, TrialClass::Incomplete, "a capture gap without exactly one RX_OVERFLOW is not evidence");
        assert_eq!(
            extract(&json!([event("overrun", 50)[0].clone(), event("overrun", 50)[0].clone()]), &artifacts(json!([gap(50, json!(50))])), 1_000_000).class,
            TrialClass::Incomplete,
            "duplicate overflow reports are not collapsed"
        );
        assert_eq!(extract(&event("sequence", 50), &artifacts(json!([gap(50, json!(50))])), 1_000_000).class, TrialClass::Incomplete, "a sequence report cannot stand in for an overrun");
        assert_eq!(extract(&event("overrun", 50), &artifacts(json!([])), 1_000_000).class, TrialClass::Incomplete);
        assert_eq!(extract(&event("overrun", 50), &artifacts(json!([gap(50, json!(50)), gap(60, json!(60))])), 1_000_000).class, TrialClass::Incomplete);
        assert_eq!(extract(&event("overrun", 51), &artifacts(json!([gap(50, json!(50))])), 1_000_000).class, TrialClass::Incomplete, "the event's lost count must equal the continuity gap");
        assert_eq!(extract(&event("overrun", 50), &artifacts(json!([gap(50, json!(49))])), 1_000_000).class, TrialClass::Incomplete, "the gap must report losing its entire length");
        assert_eq!(extract(&event("overrun", 50), &artifacts(json!([gap(50, json!(50))])), 2_000_000).class, TrialClass::Incomplete, "the clock must prove the requested rate");
    }

    #[test]
    fn overflow_evidence_requires_the_event_and_the_gap_to_agree() {
        let domain = ClockDomainId::local(21);
        let mut clock = synthetic_clock(domain, "usrp/rx/s0", 0, None);
        clock.nominal_rate = ezsdr_kernel::time::Rational::new(1_000_000, 1).unwrap();
        let clocks = [clock];
        let matching = || {
            json!([{
                "source": { "kind": "node", "node": { "node": 0, "path": "usrp/rx/s0" } },
                "time": TimePoint::new(domain, 2_000),
                "kind": "radio.RX_OVERFLOW",
                "payload": { "cause": "overrun", "lost": 50 },
            }])
        };
        let artifacts = json!({ "rec": [{ "partial": false, "continuity": [{
            "domain": domain, "first": TimePoint::new(domain, 0), "end": TimePoint::new(domain, 3_000),
            "gaps": [{ "start": TimePoint::new(domain, 2_000), "cause": { "kind": "overflow_restart" }, "len": 50, "lost": 50 }], "channel_gaps": []
        }] }] });
        let extract = |events: &Json, clocks: &[SampleClockRecord]| extract_overflow_trial(events, &artifacts, clocks, 1_000_000, &stall_timing(2_000));
        let complete = extract(&matching(), &clocks);
        assert_eq!(complete.class, TrialClass::Success);

        let mut other_domain = matching();
        other_domain[0]["time"] = json!(TimePoint::new(ClockDomainId::local(22), 2_000));
        assert_eq!(extract(&other_domain, &clocks).class, TrialClass::Incomplete, "the event's clock domain must be the capture map's");
        let mut other_tick = matching();
        other_tick[0]["time"] = json!(TimePoint::new(domain, 2_001));
        assert_eq!(extract(&other_tick, &clocks).class, TrialClass::Incomplete, "the event must name the gap's first lost sample");
        let mut no_time = matching();
        no_time[0].as_object_mut().unwrap().remove("time");
        assert_eq!(extract(&no_time, &clocks).class, TrialClass::Incomplete, "an event without a timestamp cannot complete a trial");
        let mut unparsable_time = matching();
        unparsable_time[0]["time"] = json!("x");
        assert_eq!(extract(&unparsable_time, &clocks).class, TrialClass::Incomplete, "an unparsable timestamp cannot complete a trial");

        let mut other_clock = synthetic_clock(domain, "other/rx/s0", 0, None);
        other_clock.nominal_rate = ezsdr_kernel::time::Rational::new(1_000_000, 1).unwrap();
        let mut rate_clock = synthetic_clock(ClockDomainId::local(22), "usrp/rx/s0", 0, None);
        rate_clock.nominal_rate = ezsdr_kernel::time::Rational::new(1_000_000, 1).unwrap();
        let mut other_stream = matching();
        other_stream[0]["source"]["node"]["path"] = json!("other/rx/s0");
        assert_eq!(extract(&other_stream, &[other_clock, rate_clock]).class, TrialClass::Incomplete, "the clock at the event's domain must name the usrp/rx/s0 stream");
        // Only the event's source node differs: the clock at the event's domain is still `usrp/rx/s0`, so only the source check refuses it.
        let mut other_source = matching();
        other_source[0]["source"]["node"]["path"] = json!("other/rx/s0");
        assert_eq!(extract(&other_source, &clocks).class, TrialClass::Incomplete, "the event's source must be the clock's stream");
    }

    #[test]
    fn overflow_restart_after_resume_estimate_uses_the_resume_row_and_nulls_negative_results() {
        // T18: the gap's end tick less the row's resume instant, in ns rounded up once. One root tick a sample, origin 100: resume tick 1 200 is sample 1 100.
        let estimate = restart_after_resume_estimate(1_050, 250, 1_000, 1_200, &clock_at(100, (1, 1)));
        assert_eq!((estimate.gap_end_sample, estimate.reader_resume_sample, estimate.nanoseconds), (Some(1_300), Some(1_100), Some(200_000_000)));
        // 1e9 / 3 root ticks a sample (a 3 Hz stream on a 1 GHz root): the resume sample (for the record) rounds up, so one tick past sample 0 is sample 1, and a tick past sample 1's own tick is sample 2; the
        // time is the root-tick difference rounded up once: sample 1 is at 333 333 333.33 ns and the reader resumed 1 ns after the origin, 333 333 332.33 ns before it.
        let third = clock_at(0, (1_000_000_000, 3));
        let (zero, one, two) = (restart_after_resume_estimate(1, 0, 3, 0, &third), restart_after_resume_estimate(1, 0, 3, 1, &third), restart_after_resume_estimate(2, 0, 3, 333_333_334, &third));
        assert_eq!((zero.reader_resume_sample, zero.nanoseconds), (Some(0), Some(333_333_334)), "resume at the origin is sample 0: a sample a third of a second later");
        assert_eq!((one.reader_resume_sample, one.nanoseconds), (Some(1), Some(333_333_333)), "the difference of the root ticks, rounded up once, not of the samples");
        assert_eq!((two.reader_resume_sample, two.nanoseconds), (Some(2), Some(333_333_333)), "333 333 334 ticks is 1.000000002 samples (sample 2 for the record): 666 666 666.67 less 333 333 334 ns");
        // The result follows the row: a resume a block (65 536 samples) later gives a restart shorter by that block (the first-sample estimate on A2 was 129 ms more than G + w at this block: 274.336 ms against 144.996 ms).
        let block = clock_at(0, (1, 1));
        let early = restart_after_resume_estimate(40_000, 144_996, 1_000_000, 30_000, &block);
        let late = restart_after_resume_estimate(40_000, 144_996, 1_000_000, 30_000 + 65_536, &block);
        assert_eq!((early.nanoseconds, late.nanoseconds), (Some(154_996_000), Some(89_460_000)));
        // A resume after the gap's end is not a restart-after-resume: None with its reason.
        let negative = restart_after_resume_estimate(500, 100, 1_000, 1_200, &clock_at(100, (1, 1)));
        assert_eq!((negative.gap_end_sample, negative.reader_resume_sample, negative.nanoseconds), (Some(600), Some(1_100), None));
        assert!(negative.reason.as_deref().is_some_and(|reason| reason.contains("before the reader resume")));
        // A resume before the clock's origin is a negative sample.
        let before = restart_after_resume_estimate(10, 0, 1_000, 99, &clock_at(100, (1, 1)));
        assert_eq!(before.reader_resume_sample, Some(-1));
    }

    #[test]
    fn the_restart_after_resume_is_the_root_tick_difference_rounded_once_at_the_end() {
        // V1 (Sol): 1 MS/s on a 200 MHz root, 200 root ticks (1 000 ns) a sample. The reader resumed one root tick (5 ns) after sample 1 000; the restart is sample 1 000 + 144 997. The elapsed time is
        // 144 997 samples less 5 ns = 144 996 995 ns: above G + w = 144 996 000 ns. Rounding the resume up to sample 1 001 first would read exactly the bound.
        let clock = clock_at(0, (200, 1));
        let resumed = 1_000 * 200 + 1;
        let above = restart_after_resume_estimate(1_000, 144_997, 1_000_000, resumed, &clock);
        assert_eq!(above.nanoseconds, Some(144_996_995), "{above:?}");
        // The resume on the sample's own tick and one tick before it: the whole samples, and 5 ns more.
        assert_eq!(restart_after_resume_estimate(1_000, 144_996, 1_000_000, 1_000 * 200, &clock).nanoseconds, Some(144_996_000));
        assert_eq!(restart_after_resume_estimate(1_000, 144_996, 1_000_000, 1_000 * 200 - 1, &clock).nanoseconds, Some(144_996_005));
        // A gap that ends exactly at the resume is 0 ns; one tick before it is not a restart after resume.
        assert_eq!(restart_after_resume_estimate(1_000, 0, 1_000_000, 1_000 * 200, &clock).nanoseconds, Some(0));
        assert_eq!(restart_after_resume_estimate(1_000, 0, 1_000_000, 1_000 * 200 + 1, &clock).nanoseconds, None);
    }

    #[test]
    fn an_overflow_trial_without_its_resume_row_is_incomplete_and_unmeasured() {
        // T18c: otherwise valid evidence loses its class when the `rx_stall` row, the packet or the block is missing; there is no fallback to the first sample or to a constant. A recorded packet of 0 is a value
        // (the default fake: unknown, the block is the wait), not a missing one.
        let domain = ClockDomainId::local(21);
        let mut clock = synthetic_clock(domain, "usrp/rx/s0", 0, None);
        clock.nominal_rate = ezsdr_kernel::time::Rational::new(1_000_000, 1).unwrap();
        let clocks = [clock];
        let events = json!([{
            "source": { "kind": "node", "node": { "node": 0, "path": "usrp/rx/s0" } },
            "time": TimePoint::new(domain, 2_000), "kind": "radio.RX_OVERFLOW", "payload": { "cause": "overrun", "lost": 50 },
        }]);
        let artifacts = json!({ "rec": [{ "partial": false, "continuity": [{
            "domain": domain, "first": TimePoint::new(domain, 0), "end": TimePoint::new(domain, 3_000),
            "gaps": [{ "start": TimePoint::new(domain, 2_000), "cause": { "kind": "overflow_restart" }, "len": 50, "lost": 50 }], "channel_gaps": []
        }] }] });
        let extract = |timing: &Json| extract_overflow_trial(&events, &artifacts, &clocks, 1_000_000, timing);
        let whole = extract(&stall_timing(2_000));
        assert_eq!((whole.class, whole.restart_after_resume.nanoseconds, whole.packet_samples, whole.block_len), (TrialClass::Success, Some(50_000), Some(1_996), Some(2_000)));
        let without = |what: &str| json!(stall_timing(2_000).as_array().unwrap().iter().filter(|row| row["what"] != what).collect::<Vec<_>>());
        let no_resume = extract(&without("rx_stall"));
        assert_eq!((no_resume.class, no_resume.restart_after_resume.nanoseconds), (TrialClass::Incomplete, None), "no rx_stall row: the first sample does not stand in for the resume");
        let no_block_row = extract(&without("first_rx_block"));
        assert_eq!((no_block_row.class, no_block_row.packet_samples, no_block_row.block_len), (TrialClass::Incomplete, None, None), "no first_rx_block row: no packet and no block");
        let mut no_packet = stall_timing(2_000);
        no_packet[0].as_object_mut().unwrap().remove("packet_samples");
        assert_eq!(extract(&no_packet).class, TrialClass::Incomplete, "a missing packet is not a packet of 0");
        let mut no_block = stall_timing(2_000);
        no_block[0].as_object_mut().unwrap().remove("block_len");
        assert_eq!(extract(&no_block).class, TrialClass::Incomplete, "a missing block length is not a value");
        let mut unknown = stall_timing(2_000);
        unknown[0]["packet_samples"] = json!(0);
        let zero = extract(&unknown);
        assert_eq!(
            (zero.class, zero.packet_samples, zero.wait_ns(1_000_000)),
            (TrialClass::Success, Some(0), Some(5_000_000)),
            "a recorded packet of 0 is the unknown-packet case: the block's 5 ms wait"
        );
        assert_eq!(extract(&json!([])).class, TrialClass::Incomplete, "a Run with no timing rows");
        // At the record boundary an Incomplete trial is no complete trial: the overflow value is unmeasured.
        let summary = summarize_overflow_gaps(&BTreeMap::from([(1_000_000, vec![no_resume])]), 1).unwrap();
        assert!(matches!(overflow_value(&summary).unwrap(), ValueRecord::Unmeasured { .. }), "a trial without its resume row leaves the row unmeasured");
        let summary = summarize_overflow_gaps(&BTreeMap::from([(1_000_000, vec![whole])]), 1).unwrap();
        assert!(matches!(overflow_value(&summary).unwrap(), ValueRecord::Measured { .. }), "the same evidence with its row is measured");
    }

    #[test]
    fn overflow_wait_horizon_allows_capture_to_finish_after_the_stall() {
        assert_eq!(overflow_wait_ms(500, 20_000).unwrap(), 43_000, "the horizon includes the TX/RX start lead, pre-stall interval, stall, one stall-length drain allowance, and margin");
        assert!(overflow_wait_ms(500, u64::MAX).is_err(), "horizon arithmetic must reject overflow");
    }

    /// One receive block as `rx.rs` builds it: one channel, cf32 host bytes.
    fn header_block(domain: u32, first: i64, len: u32, flags: BlockFlags, lost: Option<u64>) -> BlockRef {
        let header = BlockHeader {
            first_sample_time: TimePoint::new(ClockDomainId::local(domain), first),
            len,
            channels: 1,
            direction: Direction::Rx,
            valid: ChannelMask::full(1),
            flags,
            lost,
            contract: DataContractId::parse("ezsdr.stream.cf32").unwrap(),
        };
        Arc::new(SampleBlock::new_host(header, ezsdr_hostmem::HOST_MEMORY, Arc::from(vec![0u8; len as usize * 8]), 8).unwrap())
    }

    /// A declared host link, as `s9bench.rs` builds one.
    fn header_data_link_decl() -> DataLinkDecl {
        DataLinkDecl {
            id: DataLinkId::local(0),
            from: PortRef { component: Ident::parse("radio").unwrap(), port: Ident::parse("rx0").unwrap() },
            to: PortRef { component: Ident::parse("rec").unwrap(), port: Ident::parse("in").unwrap() },
            contract: DataContractId::parse("ezsdr.stream.cf32").unwrap(),
            policy: BackPressure::DropOldest,
            capacity: 8,
        }
    }

    #[test]
    fn overflow_headers_form_the_capture_map_and_a_complete_trial() {
        let domain = ClockDomainId::local(21);
        let mut clock = synthetic_clock(domain, "usrp/rx/s0", 0, None);
        clock.nominal_rate = ezsdr_kernel::time::Rational::new(1_000_000, 1).unwrap();
        let maps: HeaderMaps = Default::default();
        let link = HeaderMapLink::new(maps.clone()).create(&header_data_link_decl()).unwrap();
        let blocks = [
            header_block(21, 0, 100, BlockFlags::NONE, None),
            header_block(21, 100, 100, BlockFlags::NONE, None),
            header_block(21, 250, 100, BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED, Some(50)),
        ];
        for block in &blocks {
            assert_eq!(link.publish(block.clone()), PublishOutcome::Accepted);
        }
        // The recorder forwards every block it recorded, in order and unchanged.
        let received: Vec<TimePoint> = (0..3).map(|_| link.receive().expect("a queued block").0.header().first_sample_time).collect();
        assert_eq!(received, [TimePoint::new(domain, 0), TimePoint::new(domain, 100), TimePoint::new(domain, 250)]);
        let artifacts = overflow_artifacts(&maps);
        let maps_json = artifacts["rec"][0]["continuity"].as_array().expect("one capture-shaped map list");
        assert_eq!((artifacts["rec"][0]["partial"].clone(), maps_json.len()), (json!(false), 1));
        assert_eq!(maps_json[0]["first"], json!(TimePoint::new(domain, 0)));
        let gaps = maps_json[0]["gaps"].as_array().unwrap();
        assert_eq!(gaps.len(), 1, "{artifacts}");
        assert_eq!(
            (gaps[0]["start"].clone(), gaps[0]["len"].as_u64(), gaps[0]["lost"].as_u64(), gaps[0]["cause"]["kind"].as_str()),
            (json!(TimePoint::new(domain, 200)), Some(50), Some(50), Some("overflow_restart")),
            "{artifacts}"
        );
        let event = json!([{
            "source": { "kind": "node", "node": { "node": 0, "path": "usrp/rx/s0" } },
            "time": TimePoint::new(domain, 200),
            "kind": "radio.RX_OVERFLOW",
            "payload": { "cause": "overrun", "lost": 50 },
        }]);
        let evidence = extract_overflow_trial(&event, &artifacts, &[clock.clone()], 1_000_000, &stall_timing(200));
        assert_eq!(evidence.class, TrialClass::Success, "{evidence:?}");
        assert!(evidence.restart_after_resume.nanoseconds.is_some(), "{evidence:?}");

        // A domain change closes the map, so the trial cannot read one capture map (Incomplete).
        let changed: HeaderMaps = Default::default();
        let link = HeaderMapLink::new(changed.clone()).create(&header_data_link_decl()).unwrap();
        for block in [header_block(21, 0, 100, BlockFlags::NONE, None), header_block(22, 0, 100, BlockFlags::NONE, None)] {
            let _ = link.publish(block);
        }
        let artifacts = overflow_artifacts(&changed);
        assert_eq!(artifacts["rec"][0]["continuity"].as_array().map(Vec::len), Some(2), "{artifacts}");
        assert_eq!(extract_overflow_trial(&json!([]), &artifacts, &[clock], 1_000_000, &stall_timing(200)).class, TrialClass::Incomplete);

        // Nothing published, or a refused push: no evidence.
        let empty: HeaderMaps = Default::default();
        assert_eq!(overflow_artifacts(&empty), json!({}));
        let refused: HeaderMaps = Default::default();
        let link = HeaderMapLink::new(refused.clone()).create(&header_data_link_decl()).unwrap();
        for block in [header_block(21, 0, 100, BlockFlags::NONE, None), header_block(21, 50, 100, BlockFlags::NONE, None)] {
            let _ = link.publish(block);
        }
        assert_eq!(overflow_artifacts(&refused), json!({}));
    }

    #[test]
    fn overflow_receive_spec_asks_for_one_sample() {
        assert_eq!(OVERFLOW_CAPTURE_SAMPLES, 1, "S4 reads its gap from the headers; the Sink only needs an output");
        let spec = overflow_receive_spec(1_000_000, 1e9);
        assert_eq!(spec["outputs"][0]["params"]["sink.capture_samples"], json!(OVERFLOW_CAPTURE_SAMPLES));
    }

    #[test]
    fn an_overflow_summary_makes_one_lower_bound_row_or_says_why_not() {
        let complete = |gap_ns, restart_ns| OverflowTrialEvidence {
            class: TrialClass::Success,
            overflow_count: 1,
            overflow_causes: vec!["overrun".to_owned()],
            payload_lost: vec![Some(1)],
            gaps: vec![],
            gap_ns: Some(gap_ns),
            restart_after_resume: OverflowRestartEstimate { gap_end_sample: None, reader_resume_sample: None, nanoseconds: Some(restart_ns), reason: None },
            packet_samples: Some(1_996),
            block_len: Some(2_000),
            sample_clock_rate_matches: true,
        };
        // A restart is its cell's receive wait plus some extra: w is 4 996 000 ns at 1 MS/s, 3 199 600 ns at 10 MS/s and 3 079 840 ns at 25 MS/s (a 1 996-sample packet and the 3 ms allowance).
        // The worst gap (60 000 ns at 25 MS/s), the largest raw restart (1 MS/s, w + 6 000 ns) and the largest restart less w (9 000 ns at 10 MS/s) are at three different rates.
        const W1: u64 = 4_996_000;
        const W10: u64 = 3_199_600;
        const W25: u64 = 3_079_840;
        let candidates = BTreeMap::from([
            (1_000_000, vec![complete(50_000, W1 + 5_000), complete(51_000, W1 + 6_000)]),
            (10_000_000, vec![complete(52_000, W10 + 9_000), complete(53_000, W10 + 7_000)]),
            (25_000_000, vec![complete(60_000, W25 + 4_000), complete(55_000, W25 + 3_000)]),
        ]);
        let summary = summarize_overflow_gaps(&candidates, 2).unwrap();
        assert_eq!((summary.worst_gap_ns, summary.limiting_rate_hz), (Some(60_000), Some(25_000_000)), "the worst gap is at its own rate, not the worst restart's rate");
        assert_eq!(
            (summary.maximum_restart_after_resume_ns, summary.maximum_restart_rate_hz),
            (Some(W1 + 6_000), Some(1_000_000)),
            "the largest raw restart-after-resume names the rate that holds it"
        );
        assert_eq!((summary.worst_less_wait_ns, summary.worst_less_wait_rate_hz), (Some(9_000), Some(10_000_000)), "the value is the largest restart less its own cell's w, at the rate that holds it");
        assert_eq!(
            summary.maximum_restart_by_rate,
            BTreeMap::from([(1_000_000, Some(W1 + 6_000)), (10_000_000, Some(W10 + 9_000)), (25_000_000, Some(W25 + 4_000))]),
            "each rate keeps its own largest raw restart-after-resume"
        );
        let row = overflow_value(&summary).unwrap();
        assert!(matches!(&row, ValueRecord::Measured { key, .. } if key.as_str() == "radio.timing.overflow_restart_gap_ns"), "a complete summary is one measured lower-bound row: {row:?}");
        let ValueRecord::Measured { worst, condition, trials, test, .. } = row else { panic!("a complete summary must be Measured") };
        assert_eq!(worst, model::Worst::Number(9_000.0), "the row's worst is the maximum restart-after-resume less w, not the worst gap and not the raw maximum");
        assert_eq!(condition, "rx-10msps", "the condition is the rate cell that holds the value");
        assert_eq!(trials, 2, "the trials are the complete trials of that cell");
        assert_eq!(test, "tests/hardware.rs::hw_measurements_record", "the row names the hardware record test");
        // A restart below its cell's w saturates at 0 (a late read the first time it is seen cannot make the bound negative).
        let below = summarize_overflow_gaps(&BTreeMap::from([(1_000_000, vec![complete(50_000, W1 - 1)])]), 1).unwrap();
        assert_eq!(below.worst_less_wait_ns, Some(0), "saturating at 0");

        let mut incomplete = complete(58_000, W25 + 10_000);
        incomplete.class = TrialClass::Incomplete;
        incomplete.gap_ns = None;
        let under_trialed = BTreeMap::from([
            (1_000_000, vec![complete(50_000, W1 + 5_000), complete(51_000, W1 + 6_000)]),
            (10_000_000, vec![complete(52_000, W10 + 9_000), complete(53_000, W10 + 7_000)]),
            (25_000_000, vec![complete(60_000, W25 + 4_000), incomplete]),
        ]);
        let summary = summarize_overflow_gaps(&under_trialed, 2).unwrap();
        assert_eq!(summary.worst_gap_ns, Some(60_000), "observations retain the maximum even when the required trial count is short");
        assert_eq!(summary.worst_less_wait_ns, Some(9_000), "an incomplete trial's estimate is not included in the summary");
        let reason = summary.unmeasured_reason.clone().unwrap_or_else(|| panic!("one incomplete rate cell must state a reason"));
        assert!(reason.contains("25000000 Hz") && reason.contains("need 2"), "the reason names the under-trialed rate and its count: {reason}");
        let row = overflow_value(&summary).unwrap();
        assert!(
            matches!(&row, ValueRecord::Unmeasured { reason, .. } if reason.contains("25000000 Hz") && reason.contains("need 2")),
            "an under-trialed cell leaves the row unmeasured with that reason: {row:?}"
        );
    }

    #[test]
    fn an_overflow_summary_with_a_missing_estimate_is_unmeasured() {
        let trial = |class, gap_ns: u64, restart_ns: Option<u64>| OverflowTrialEvidence {
            class,
            overflow_count: 1,
            overflow_causes: vec!["overrun".to_owned()],
            payload_lost: vec![Some(1)],
            gaps: vec![],
            gap_ns: Some(gap_ns),
            restart_after_resume: OverflowRestartEstimate { gap_end_sample: None, reader_resume_sample: None, nanoseconds: restart_ns, reason: None },
            packet_samples: Some(1_996),
            block_len: Some(2_000),
            sample_clock_rate_matches: true,
        };
        // 1 MS/s has both trials `Success`, but one carries no restart-after-resume estimate: one complete trial.
        // 10 MS/s has estimates of its own, and a larger gap, so neither may stand in for the missing one.
        let candidates = BTreeMap::from([
            (1_000_000, vec![trial(TrialClass::Success, 40_000, Some(4_000)), trial(TrialClass::Success, 41_000, None)]),
            (10_000_000, vec![trial(TrialClass::Success, 80_000, Some(8_000)), trial(TrialClass::Success, 81_000, Some(9_000))]),
        ]);
        let summary = summarize_overflow_gaps(&candidates, 2).unwrap();
        let reason = summary.unmeasured_reason.clone().unwrap_or_else(|| panic!("a Success trial without an estimate is not a complete overflow trial"));
        assert!(reason.contains("1000000 Hz") && reason.contains("1 complete overflow trials, need 2"), "the reason names the rate whose estimate is missing: {reason}");
        assert!(matches!(&overflow_value(&summary).unwrap(), ValueRecord::Unmeasured { .. }), "the value stays unmeasured although the other rate has estimates");
        assert!(overflow_trial_complete(TrialClass::Success, Some(1), true), "a Success trial with an estimate and its bound's inputs is complete");
        assert!(!overflow_trial_complete(TrialClass::Success, None, true), "a Success trial without an estimate is not complete");
        assert!(!overflow_trial_complete(TrialClass::Success, Some(1), false), "a Success trial without its recorded packet or block has no bound and is not complete");
        assert!(!overflow_trial_complete(TrialClass::Incomplete, Some(1), true), "an Incomplete trial is not complete even with an estimate");
        assert!(!overflow_trial_complete(TrialClass::DeviceFailure, Some(1), true), "a DeviceFailure trial is not complete even with an estimate");
    }

    #[test]
    fn an_overflow_group_with_synthetic_evidence_emits_or_withholds_its_row() {
        let evidence = |gap_ns, restart_ns| OverflowTrialEvidence {
            class: TrialClass::Success,
            overflow_count: 1,
            overflow_causes: vec!["overrun".to_owned()],
            payload_lost: vec![Some(1)],
            gaps: vec![],
            gap_ns: Some(gap_ns),
            restart_after_resume: OverflowRestartEstimate { gap_end_sample: None, reader_resume_sample: None, nanoseconds: restart_ns, reason: None },
            packet_samples: Some(1_996),
            block_len: Some(2_000),
            sample_clock_rate_matches: true,
        };
        let plan = MeasurementPlan { overflow_rates_hz: vec![1_000_000, 10_000_000], overflow_stall_ms: vec![20_000, 2_000], overflow_trials: 2, ..MeasurementPlan::rehearsal() };
        let rejection_by_rate = BTreeMap::from([(1_000_000, vec![None, None]), (10_000_000, vec![None, None])]);
        // w: 4 996 000 ns at 1 MS/s, 3 199 600 ns at 10 MS/s.
        let by_rate = BTreeMap::from([
            (1_000_000, vec![evidence(50_000, Some(4_996_000 + 5_000)), evidence(51_000, Some(4_996_000 + 6_000))]),
            (10_000_000, vec![evidence(52_000, Some(3_199_600 + 7_000)), evidence(53_000, Some(3_199_600 + 9_000))]),
        ]);
        let group = overflow_group(&plan, &by_rate, &rejection_by_rate).unwrap();
        assert_eq!(group.values.len(), 1, "the overflow group emits exactly one value row");
        assert!(
            matches!(&group.values[0], ValueRecord::Measured { worst: model::Worst::Number(worst), condition, .. } if *worst == 9_000.0 && condition == "rx-10msps"),
            "complete evidence at both rates is measured with the cross-rate maximum less w: {:?}",
            group.values[0]
        );
        assert!(group.conditions.iter().any(|condition| condition.id == "rx-10msps"), "the value's condition is among the group's conditions");
        let observation = |group: &MeasurementGroup| {
            group.observations.iter().find(|row| row.name == "provider_overflow_restart_gap").cloned().unwrap_or_else(|| panic!("the group has no provider_overflow_restart_gap observation"))
        };
        let row = observation(&group);
        assert!(
            row.result.contains_key("maximum_restart_after_resume_ns") && row.result.contains_key("rate_measurements"),
            "the complete group's observation keeps its restart maximum and rate measurements"
        );

        let missing = BTreeMap::from([
            (1_000_000, vec![evidence(50_000, Some(4_996_000 + 5_000)), evidence(51_000, None)]),
            (10_000_000, vec![evidence(52_000, Some(3_199_600 + 7_000)), evidence(53_000, Some(3_199_600 + 9_000))]),
        ]);
        let group = overflow_group(&plan, &missing, &rejection_by_rate).unwrap();
        assert_eq!(group.values.len(), 1, "the overflow group still emits exactly one value row");
        assert!(matches!(&group.values[0], ValueRecord::Unmeasured { reason, .. } if reason.contains("1000000 Hz")), "one missing estimate at 1 MS/s withholds the row: {:?}", group.values[0]);
        let row = observation(&group);
        assert!(
            row.result.contains_key("maximum_restart_after_resume_ns") && row.result.contains_key("rate_measurements"),
            "the withheld group's observation keeps its restart maximum and rate measurements"
        );
    }

    #[test]
    fn an_overflow_group_with_synthetic_evidence_is_compared_in_a_hardware_record() {
        // T15 (OVR-13): the record's value is the largest restart-after-resume less its own cell's w, compared with the profile's G (140 ms). w is 4 996 000 ns at 1 MS/s and 3 199 600 ns at 10 MS/s with the
        // X300's 1 996-sample packet, so G + w passes (143 199 600 ns at 10 MS/s) and one ns more is the one violation.
        let evidence = |packet: u64, restart_ns| OverflowTrialEvidence {
            class: TrialClass::Success,
            overflow_count: 1,
            overflow_causes: vec!["overrun".to_owned()],
            payload_lost: vec![Some(1)],
            gaps: vec![],
            gap_ns: Some(1),
            restart_after_resume: OverflowRestartEstimate { gap_end_sample: None, reader_resume_sample: None, nanoseconds: Some(restart_ns), reason: None },
            packet_samples: Some(packet),
            block_len: Some(2_000),
            sample_clock_rate_matches: true,
        };
        let plan = MeasurementPlan { overflow_rates_hz: vec![1_000_000, 10_000_000], overflow_stall_ms: vec![20_000, 2_000], overflow_trials: 2, ..MeasurementPlan::rehearsal() };
        let rejection_by_rate = BTreeMap::from([(1_000_000, vec![None, None]), (10_000_000, vec![None, None])]);
        let dir = super::super::TempDir::new();
        let document = super::super::profile(&dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
        let binding = radio_binding(&document).unwrap();
        let uhd = description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN).unwrap();
        let violations = |one_m: [(u64, u64); 2], ten_m: [u64; 2]| {
            let by_rate =
                BTreeMap::from([(1_000_000, vec![evidence(one_m[0].0, one_m[0].1), evidence(one_m[1].0, one_m[1].1)]), (10_000_000, vec![evidence(1_996, ten_m[0]), evidence(1_996, ten_m[1])])]);
            let group = overflow_group(&plan, &by_rate, &rejection_by_rate).unwrap();
            let record = build_record_with_identity(Source::Hardware, &binding, json!({ "uhd_version": "4.10.0.0" }), "SERIAL".to_owned(), &rehearsal_metadata(), group, &uhd).unwrap();
            let key = Key::parse(OVERFLOW_GAP_KEY).unwrap();
            let value = record.values.iter().find(|value| match value {
                ValueRecord::Measured { key: found, .. } | ValueRecord::Unmeasured { key: found, .. } => found == &key,
            });
            assert!(value.is_some_and(|value| matches!(value, ValueRecord::Measured { .. })), "the measured overflow row survives merge_values in a hardware record");
            model::compare(&record, &uhd).into_iter().filter(|violation| violation.key == OVERFLOW_GAP_KEY).collect::<Vec<_>>()
        };
        let calm = [(1_996, 70_000_000); 2];
        assert!(violations(calm, [70_000_000, 70_000_000]).is_empty(), "a maximum at or below the profile's value is no violation");
        // G + w at both rates passes; 10 MS/s one ns above G + w is the one violation (the 1 MS/s cell, at G + 4 996 000 ns, stays within).
        assert!(violations([(1_996, 144_996_000); 2], [143_199_600, 143_199_600]).is_empty(), "restart-after-resume of exactly G + w at 1 and 10 MS/s is no violation");
        assert_eq!(violations([(1_996, 144_996_000); 2], [143_199_600, 143_199_601]).len(), 1, "one ns above G + w at 10 MS/s is the one violation");
        // The recorded packet decides w: a device that reported 1 000 samples has w = 4 ms, so 144.5 ms is 140.5 ms above G (the constant 1 996 would read 139.504 ms and pass).
        assert_eq!(violations([(1_000, 144_500_000), (1_000, 144_000_000)], [70_000_000, 70_000_000]).len(), 1, "w from the recorded packet, not from a constant");
        assert!(violations([(1_000, 144_000_000), (1_000, 144_000_000)], [70_000_000, 70_000_000]).is_empty(), "G + 4 ms with the recorded packet of 1 000 passes");
    }

    /// A completed FakeDevice overflow Run's Manifest (a 1 MS/s stream stalled for 300 ms from 200 ms after its first block), its published headers and the root ticks a sample (200 on the fake's 200 MHz root).
    fn overflow_run_on_the_fake(packet: usize, companion: bool) -> (Manifest, Json) {
        let device: Arc<dyn Device> = super::super::fake(ezsdr_radio_uhd::FakeConfig { rx_packet: Some(packet), ..super::super::one_obx() });
        let (manifest, rejection, artifacts) = overflow_manifest(device, 1_000_000, 200, 300, companion).unwrap();
        assert_eq!(rejection, None, "the Run was admitted");
        (manifest, artifacts)
    }

    /// The Run's evidence with its `rx_stall` row's `resumed` moved by `shift` root ticks.
    fn overflow_evidence_shifted(manifest: &Manifest, artifacts: &Json, shift: i64) -> OverflowTrialEvidence {
        let events = serde_json::to_value(super::super::delivered(manifest).unwrap()).unwrap();
        let mut timing = timing_rows(manifest);
        for row in timing.as_array_mut().unwrap().iter_mut().filter(|row| row["what"] == "rx_stall") {
            // The clock model's two anchors can put the reader's read a tick or two below the device's now at the finding call (`within_one_sample_of`), and the fake restarts on the grid:
            // the row is snapped up to the 200-tick sample grid (1 MS/s on the 200 MHz root, stream origin 0) before it is moved, so that the Run's figure is G + w exactly and a moved row is a whole sample.
            row["resumed"] = json!((row["resumed"].as_i64().unwrap() + 199).div_euclid(200) * 200 + shift);
        }
        extract_overflow_trial(&events, artifacts, &manifest.clocks.sample_clocks, 1_000_000, &timing)
    }

    #[test]
    fn an_overflow_record_reads_the_resume_and_w_from_a_completed_fake_run() {
        // T15b (OVR-13, OVR-20b): the Manifest is a completed FakeDevice Run's, not a hand-built one. Its unmodified extraction first: the resume row, the packet and the block it recorded, and a restart-after-resume
        // of exactly G + w (the fake restarts G plus the wait handed to the finding call after the reader's resume). Then only the `rx_stall` row moves, by one sample (200 root ticks, 1 us at 1 MS/s): later is
        // inside the bound, earlier is one sample above it, which the record reports as the one violation. With a device that reported 1 000 samples w is 4 ms, so a constant 1 996 (w 4.996 ms) would pass it.
        let plan = MeasurementPlan { overflow_rates_hz: vec![1_000_000], overflow_stall_ms: vec![300], overflow_trials: 1, ..MeasurementPlan::rehearsal() };
        let dir = super::super::TempDir::new();
        let document = super::super::profile(&dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
        let binding = radio_binding(&document).unwrap();
        let uhd = description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN).unwrap();
        let violations = |evidence: OverflowTrialEvidence| {
            let group = overflow_group(&plan, &BTreeMap::from([(1_000_000, vec![evidence])]), &BTreeMap::from([(1_000_000, vec![None])])).unwrap();
            let record = build_record_with_identity(Source::Hardware, &binding, json!({ "uhd_version": "4.10.0.0" }), "SERIAL".to_owned(), &rehearsal_metadata(), group, &uhd).unwrap();
            model::compare(&record, &uhd).into_iter().filter(|violation| violation.key == OVERFLOW_GAP_KEY).count()
        };
        for (packet, bound_ns) in [(1_996, 144_996_000), (1_000, 144_000_000)] {
            let (manifest, artifacts) = overflow_run_on_the_fake(packet, false);
            let whole = overflow_evidence_shifted(&manifest, &artifacts, 0);
            assert_eq!((whole.class, whole.packet_samples, whole.block_len), (TrialClass::Success, Some(packet as u64), Some(2_000)), "packet {packet}: what the Run recorded: {whole:?}");
            assert_eq!(whole.restart_after_resume.nanoseconds, Some(bound_ns), "packet {packet}: G + w from the recorded resume: {whole:?}");
            assert_eq!(violations(whole), 0, "packet {packet}: a restart at G + w is no violation");
            let later = overflow_evidence_shifted(&manifest, &artifacts, 200);
            assert_eq!((later.restart_after_resume.nanoseconds, violations(later)), (Some(bound_ns - 1_000), 0), "packet {packet}: a resume one sample later is inside the bound");
            let earlier = overflow_evidence_shifted(&manifest, &artifacts, -200);
            assert_eq!(earlier.restart_after_resume.nanoseconds, Some(bound_ns + 1_000), "packet {packet}: a resume one sample earlier");
            assert_eq!(violations(earlier), 1, "packet {packet}: one sample above G + w is the one violation (w from the recorded packet)");
        }
    }

    #[test]
    fn the_companion_transmit_group_reads_the_resume_row_and_stays_observation_only() {
        // T15c: `measure_overflow_restart_gap_with_tx` reads the same rows through the same extraction. Its group is an observation that decides no value; its trial rows carry the recorded packet and block and the
        // restart-after-resume. A Run whose `rx_stall` row is missing is Incomplete (no fallback to the first sample), and a moved row moves the figure by its sample.
        let device: Arc<dyn Device> = super::super::fake(ezsdr_radio_uhd::FakeConfig { rx_packet: Some(1_000), ..super::super::one_obx() });
        let group = measure_overflow_restart_gap_with_tx(device, &MeasurementPlan::rehearsal()).unwrap();
        assert!(group.values.is_empty(), "the companion group decides no value");
        let observation = group.observations.iter().find(|row| row.name == "provider_overflow_restart_gap_with_tx").expect("the companion observation");
        let trial = &observation.result["trials"][0];
        assert_eq!((trial["class"].as_str(), trial["packet_samples"].as_u64(), trial["block_len"].as_u64()), (Some("Success"), Some(1_000), Some(2_000)), "the recorded packet and block: {trial}");
        // The same G + w as the receive-only Run, up to the clock model's tick (`within_one_sample_of`).
        assert!(super::super::within_one_sample_of(trial["restart_after_resume_ns"].as_u64(), 144_000_000, 1_000_000), "G + w from the recorded resume: {trial}");
        let (manifest, artifacts) = overflow_run_on_the_fake(1_000, true);
        let whole = overflow_evidence_shifted(&manifest, &artifacts, 0);
        assert_eq!((whole.class, whole.restart_after_resume.nanoseconds), (TrialClass::Success, Some(144_000_000)), "the companion Run's unmodified extraction: {whole:?}");
        assert_eq!(overflow_evidence_shifted(&manifest, &artifacts, -200).restart_after_resume.nanoseconds, Some(144_001_000), "the resume row moves the figure by one sample");
        let events = serde_json::to_value(super::super::delivered(&manifest).unwrap()).unwrap();
        let rows: Vec<Json> = timing_rows(&manifest).as_array().unwrap().iter().filter(|row| row["what"] != "rx_stall").cloned().collect();
        let without = extract_overflow_trial(&events, &artifacts, &manifest.clocks.sample_clocks, 1_000_000, &json!(rows));
        assert_eq!((without.class, without.restart_after_resume.nanoseconds), (TrialClass::Incomplete, None), "no resume row: Incomplete, nothing computed from the first sample");
    }

    #[test]
    fn tx_throughput_uses_the_burst_target_ack_elapsed_and_minimum_samples() {
        let domain = ClockDomainId::local(21);
        let mut clock = synthetic_clock(domain, "usrp/tx/s0", 100, None);
        clock.nominal_rate = ezsdr_kernel::time::Rational::new(1_000, 1).unwrap();
        let target = TimePoint::new(domain, 2_000);
        let bursts = json!([{ "target": target, "samples": 1_000, "end": "stop" }]);
        let empty = json!([]);
        let ack = json!([{ "code": "BurstAck", "tick": 3_100 }]);
        let evaluate = |samples, async_reports: &Json, events: &Json, bursts: &Json, rejected: &Json, scheduled_target| {
            tx_throughput_evidence(TxThroughputInput {
                stats: &json!({ "tx_samples": samples }),
                async_reports,
                events,
                bursts,
                rejected,
                clocks: &[clock.clone()],
                scheduled_target,
                rate_hz: 1_000,
                master_clock_hz: 1_000,
                duration_secs: 1,
                stream: 0,
            })
        };
        let complete = evaluate(1_000, &ack, &empty, &bursts, &empty, target);
        assert_eq!(complete.class, TrialClass::Success, "an unended TX SampleClock does not prevent a completed repeat measurement");
        assert_eq!(
            (complete.burst_start_tick, complete.burst_ack_tick, complete.ack_elapsed_samples, complete.minimum_samples, complete.tx_samples_minus_ack_elapsed_samples),
            (Some(2_100), Some(3_100), Some(1_000), Some(1_000), Some(0))
        );
        assert_eq!(evaluate(1_100, &ack, &empty, &bursts, &empty, target).class, TrialClass::Success, "already-handed-over in-flight samples are not rejected by an upper bound");
        assert_eq!(evaluate(999, &ack, &empty, &bursts, &empty, target).class, TrialClass::Incomplete, "fewer than D times rate samples cannot pass");
        assert_eq!(evaluate(1_000, &json!([]), &empty, &bursts, &empty, target).class, TrialClass::Incomplete, "no BurstAck leaves the repeat incomplete");
        assert_eq!(
            evaluate(1_000, &json!([{ "code": "BurstAck", "tick": 3_100 }, { "code": "BurstAck", "tick": 3_200 }]), &empty, &bursts, &empty, target).class,
            TrialClass::Unattributable,
            "multiple acknowledgements cannot be assigned to one interval"
        );
        assert_eq!(
            evaluate(1_000, &json!([{ "code": "BurstAck", "tick": 1_500 }]), &empty, &bursts, &empty, target).class,
            TrialClass::Incomplete,
            "an ACK after clock arm but before burst start plus D is too early"
        );
        assert_eq!(
            evaluate(1_000, &json!([{ "code": "BurstAck", "tick": 3_099 }]), &empty, &bursts, &empty, target).class,
            TrialClass::Incomplete,
            "an ACK after burst start but before the D-second boundary is too early"
        );
        assert_eq!(evaluate(1_000, &ack, &empty, &bursts, &empty, TimePoint::new(domain, 1_999)).class, TrialClass::Incomplete, "the run must record the scheduled burst target");
        let underflow = json!([{ "kind": "radio.TX_UNDERFLOW" }]);
        assert_eq!(evaluate(1_000, &ack, &underflow, &bursts, &empty, target).class, TrialClass::DeviceFailure, "TX_UNDERFLOW fails an otherwise complete interval");
        for code in ["Underflow", "UnderflowInPacket", "SeqError", "SeqErrorInBurst", "TimeError"] {
            assert_eq!(evaluate(1_000, &json!([{ "code": code }]), &empty, &bursts, &empty, target).class, TrialClass::DeviceFailure, "{code} is device failure evidence");
        }
        assert_eq!(evaluate(1_000, &ack, &empty, &bursts, &json!([{ "reason": "short send" }]), target).class, TrialClass::DeviceFailure, "short-send rejections are device failures");
        assert_eq!(
            evaluate(1_000, &ack, &empty, &json!([bursts[0].clone(), bursts[0].clone()]), &empty, target).class,
            TrialClass::Unattributable,
            "multiple burst records cannot provide one start boundary"
        );
        assert_eq!(tx_bytes_per_second(10_000_000, 4).unwrap(), 40_000_000);
        let stages = vec![CandidateStage { value: 40_000_000, trials: vec![TrialClass::Success] }, CandidateStage { value: 80_000_000, trials: vec![TrialClass::DeviceFailure] }];
        let summary = summarize_tx_throughput(&stages).unwrap();
        assert!(matches!(tx_capacity_value(&summary, &[10_000_000, 20_000_000], &stages, "test").unwrap(), ValueRecord::Measured {
            key, worst: model::Worst::Number(40_000_000.0), condition, ..
        } if key.as_str() == "radio.perf.tx_bytes_per_s" && condition == "tx-10msps"));
    }

    #[test]
    fn loopback_success_separates_waveform_from_requested_sample_time() {
        assert_eq!(loopback_values(&[TrialClass::Success], &[true], &[true]), (true, true));
        assert_eq!(loopback_values(&[TrialClass::Success], &[false], &[true]), (true, false));
        assert_eq!(loopback_values(&[TrialClass::Success], &[true], &[false]), (false, true));
        assert_eq!(loopback_values(&[TrialClass::DeviceFailure], &[true], &[true]), (false, false));
    }

    #[test]
    fn measured_rows_keep_the_selected_boundary_and_limiting_condition() {
        let stages = |failed: &[u64]| {
            [1, 2, 3].into_iter().map(|value| CandidateStage { value, trials: vec![if failed.contains(&value) { TrialClass::ProviderFailure } else { TrialClass::Success }; 2] }).collect()
        };
        let candidates = BTreeMap::from([("restart-same".to_owned(), stages(&[1])), ("restart-retune".to_owned(), stages(&[1, 2]))]);
        let summary = summarize_candidates(SummaryMode::MinimumLead, &candidates, 2).unwrap();
        let measured = numeric_value("radio.timing.rx_start_lead_ns", &summary, &candidates, 2, "tests/hardware.rs::hw_measurements_record").unwrap();
        assert!(matches!(measured, ValueRecord::Measured {
            key, worst: model::Worst::Number(3.0), trials: 2, condition, test
        } if key.as_str() == "radio.timing.rx_start_lead_ns" && condition == "restart-retune"
            && test == "tests/hardware.rs::hw_measurements_record"));

        let rates = [10_000_000, 20_000_000, 40_000_000];
        let capacity = vec![
            CandidateStage { value: 20, trials: vec![TrialClass::Success] },
            CandidateStage { value: 40, trials: vec![TrialClass::Success] },
            CandidateStage { value: 80, trials: vec![TrialClass::DeviceFailure] },
        ];
        let candidates = BTreeMap::from([("rx-throughput".to_owned(), capacity.clone())]);
        let summary = summarize_candidates(SummaryMode::Capacity, &candidates, 1).unwrap();
        let measured = capacity_value(&summary, &rates, &capacity, "tests/hardware.rs::hw_measurements_record").unwrap();
        assert!(matches!(measured, ValueRecord::Measured {
            key, worst: model::Worst::Number(40.0), trials: 1, condition, ..
        } if key.as_str() == "radio.perf.rx_bytes_per_s" && condition == "rx-20msps"));
    }

    #[test]
    fn rx_start_lead_group_runs_on_the_fake() {
        // One configure delay, three candidates: the rehearsal holds a LATE candidate as well as successful ones and every
        // trial records its remaining lead from the configure record, warning or not. Whether a candidate is SHORT depends on the
        // test thread's own delays between a stop and the start, so `a_restart_stage_reports_what_the_events_say` judges the SHORT
        // report from synthetic events instead. The manual clock (#83) makes the 5 ms configure a device-time delay,
        // so a loaded host cannot turn the 10 ms candidate into a late or short one.
        let mut plan = MeasurementPlan::rehearsal();
        plan.rx_start_leads_ns = vec![3_000_000, 5_000_000, 10_000_000];
        let device = super::super::fake(ezsdr_radio_uhd::FakeConfig { apply_delay: Wall::from_millis(5), ..ezsdr_radio_uhd::FakeConfig::default() });
        let group = measure_rx_start_lead(device, &plan).unwrap();
        let row = group.observations.iter().find(|row| row.name == "provider_rx_start_lead").expect("the group's observation");
        let stages = row.result["candidates"].as_array().expect("the candidate stages");
        let conditions: Vec<&str> = stages.iter().map(|stage| stage["condition"].as_str().unwrap()).collect();
        assert_eq!(conditions, ["restart-same"; 3].into_iter().chain(["restart-retune"; 3]).collect::<Vec<_>>());
        assert!(stages.iter().any(|stage| stage["trials"][0]["late_command"] == true), "a LATE candidate: {stages:?}");
        for condition in ["restart-same", "restart-retune"] {
            let successful = stages
                .iter()
                .find(|stage| stage["condition"].as_str() == Some(condition) && stage["candidate"].as_u64() == Some(10_000_000))
                .unwrap_or_else(|| panic!("{condition} 10000000: {stages:?}"));
            assert_eq!(successful["classes"]["Success"].as_u64(), Some(1), "the 10 ms candidate passes: {successful:?}");
            assert!(
                successful["smallest_lead_left_ns"].as_i64().is_some_and(|ns| ns >= 5_000_000),
                "the successful candidate's remaining lead is origin minus the configure's completion: {successful:?}"
            );
        }
        for stage in stages {
            for trial in stage["trials"].as_array().expect("trials") {
                assert!(trial["lead_left_ns"].as_i64().is_some(), "every trial records its remaining lead: {trial:?}");
            }
        }
        assert!(matches!(&group.values[0], ValueRecord::Measured { worst: model::Worst::Number(ns), .. } if *ns == 10_000_000.0), "{:?}", group.values);
    }

    #[test]
    fn a_restart_stage_reports_what_the_events_say() {
        use ezsdr_kernel::event::{Event, EventKind, EventSource, Severity};
        use ezsdr_kernel::id::ResourceId;
        use ezsdr_radio::payloads::{LateCommandPayload, StartLeadShortPayload};
        let at = |ticks: i64| TimePoint::new(ClockDomainId::local(1), ticks);
        let event = |kind: &str, payload: Json| Event {
            source: EventSource::Node { node: ResourceId::parse("usrp").unwrap() },
            time: at(0),
            severity: Severity::Warning,
            kind: EventKind::parse(kind).unwrap(),
            payload,
        };
        let late = |requested: i64| serde_json::to_value(LateCommandPayload { requested: at(requested), applied: Some(at(requested + 1)) }).unwrap();
        let short =
            |requested: i64, lead_left_ns: i64| serde_json::to_value(StartLeadShortPayload { requested: at(requested), configured: at(requested - 1), lead_left_ns, min_lead_ns: 10_000 }).unwrap();
        let mut unreadable = short(400, 1);
        unreadable["requested"]["ticks"] = json!("400");
        let delivered = vec![
            event("radio.LATE_COMMAND", late(100)),
            event("radio.START_LEAD_SHORT", short(200, 7_000)),
            event("radio.START_LEAD_SHORT", short(200, 3_000)),
            event("radio.START_LEAD_SHORT", short(999, 1)),
            event("radio.START_LEAD_SHORT", unreadable),
            event("radio.START_LEAD_SHORT", short(600, 8_000)),
            // The event's kind decides which report it is, whatever its payload: a short's payload under the late kind is a late
            // command, and a late command's payload under the short kind (no `lead_left_ns`) is not a short.
            event("radio.LATE_COMMAND", short(700, 2_000)),
            event("radio.START_LEAD_SHORT", late(800)),
        ];
        let trial = |origin: Option<i64>| RxStartTrial { expected: origin, origin, first_tick: origin, started: origin.is_some(), late: false, short: false, lead_left_ns: None };
        let mut trials: Vec<RxStartTrial> = [Some(100), Some(200), Some(300), None, Some(400), Some(500), Some(600), Some(700), Some(800)].map(trial).to_vec();
        // The configure record answers for one trial only; the others take the warning's payload, when there is one.
        let (stage, classes) = restart_stage("restart-same", 5_000_000, &delivered, &mut trials, |trial| (trial.origin == Some(600)).then_some(-5));
        // (late, short, lead_left_ns) of each trial: a late command at 100; the smaller of two shorts at 200; a short at another
        // origin, an origin that is none, a short whose requested tick is not a number, and no event at all, each unflagged; a short whose
        // configure record answers; the two events whose kind and payload disagree.
        let flags: Vec<(bool, bool, Option<i64>)> = trials.iter().map(|trial| (trial.late, trial.short, trial.lead_left_ns)).collect();
        assert_eq!(
            flags,
            [
                (true, false, None),
                (false, true, Some(3_000)),
                (false, false, None),
                (false, false, None),
                (false, false, None),
                (false, false, None),
                (false, true, Some(-5)),
                (true, false, None),
                (false, false, None),
            ]
        );
        use TrialClass::{Incomplete, ProviderFailure, Success};
        assert_eq!(classes, [ProviderFailure, ProviderFailure, Success, Incomplete, Success, Success, ProviderFailure, ProviderFailure, Success]);
        assert_eq!((stage["condition"].as_str(), stage["candidate"].as_u64()), (Some("restart-same"), Some(5_000_000)));
        assert_eq!((stage["classes"]["ProviderFailure"].as_u64(), stage["classes"]["Success"].as_u64(), stage["classes"]["Incomplete"].as_u64()), (Some(4), Some(4), Some(1)));
        assert_eq!(stage["smallest_lead_left_ns"].as_i64(), Some(-5), "the smallest remaining lead over the trials");
        let rows = stage["trials"].as_array().expect("one row per trial");
        assert_eq!(rows.len(), trials.len());
        for (row, (trial, class)) in rows.iter().zip(trials.iter().zip(&classes)) {
            assert_eq!(row["class"].as_str(), Some(trial_class_name(*class)), "{row:?}");
            assert_eq!(
                (&row["expected_origin"], &row["origin"], &row["first_tick"], &row["started"], &row["late_command"], &row["start_lead_short"], &row["lead_left_ns"]),
                (&json!(trial.expected), &json!(trial.origin), &json!(trial.first_tick), &json!(trial.started), &json!(trial.late), &json!(trial.short), &json!(trial.lead_left_ns)),
                "the row reports the trial: {row:?}"
            );
        }
    }

    #[test]
    fn a_restart_trial_on_a_probe_that_dropped_rows_is_an_error_not_a_trial() {
        // The probe already holds more rows than its limit: whatever the trial finds is an incomplete record, so the trial is refused rather than classified.
        let device: Arc<dyn Device> = super::super::fake(ezsdr_radio_uhd::FakeConfig::default());
        let probe = Arc::new(super::super::probe_device::ProbeDevice::new(device));
        let timing = candidate_timing("rx_start_lead_ns", 10_000_000).unwrap();
        let (mut run, _dir) = candidate_session_asking(probe.clone(), timing, |profile| rx_start_asking(profile, 1_000_000, 1)).unwrap();
        super::super::past_t0(&mut run, super::super::ms(100));
        assert!(restart_trial(&mut run, &probe, 10_000_000, None, 1).is_ok(), "a probe that dropped nothing gives a trial");
        probe.overfill();
        let error = restart_trial(&mut run, &probe, 10_000_000, None, 1).unwrap_err();
        assert!(error.contains("dropped") && error.contains("rows"), "{error}");
    }

    #[test]
    fn a_restart_trial_fails_on_a_late_or_short_start_or_an_origin_it_missed() {
        let trial = |expected, origin, first_tick, started, late, short| RxStartTrial { expected, origin, first_tick, started, late, short, lead_left_ns: None };
        assert_eq!(rx_start_trial_class(&trial(Some(10), Some(10), Some(10), true, false, false)), TrialClass::Success);
        assert_eq!(rx_start_trial_class(&trial(Some(10), Some(10), Some(10), true, true, false)), TrialClass::ProviderFailure);
        assert_eq!(rx_start_trial_class(&trial(Some(10), Some(10), Some(10), true, false, true)), TrialClass::ProviderFailure);
        assert_eq!(rx_start_trial_class(&trial(None, None, None, false, false, false)), TrialClass::Incomplete);
        // 1 ms = 200 000 ticks: a start the Module planned at O but issued at O + 1 ms fails, whether the device's
        // start or the first published block is the shifted one.
        assert_eq!(rx_start_trial_class(&trial(Some(10_000), Some(210_000), Some(210_000), true, false, false)), TrialClass::ProviderFailure);
        assert_eq!(rx_start_trial_class(&trial(Some(10_000), Some(10_000), Some(210_000), true, false, false)), TrialClass::ProviderFailure);
        assert_eq!(
            rx_start_trial_class(&trial(Some(10_000), Some(210_000), Some(10_000), true, false, false)),
            TrialClass::ProviderFailure,
            "the device start is shifted while the first block is not"
        );
        // No booked SampleClock to judge against is incomplete, not a pass.
        assert_eq!(rx_start_trial_class(&trial(None, Some(10_000), Some(10_000), true, false, false)), TrialClass::Incomplete);
    }

    #[test]
    fn candidate_summaries_use_successful_suffix_prefix_trial_counts_and_condition_intersection() {
        let pass = || CandidateStage { value: 0, trials: vec![TrialClass::Success; 2] };
        let stages = |values: &[u64], pass_mask: &[bool]| {
            values.iter().zip(pass_mask).map(|(value, passed)| CandidateStage { value: *value, trials: vec![if *passed { TrialClass::Success } else { TrialClass::ProviderFailure }; 2] }).collect()
        };
        let mut conditions = BTreeMap::from([("load-none".to_owned(), stages(&[1, 2, 3, 4], &[true, false, true, true]))]);
        let lead = summarize_candidates(SummaryMode::MinimumLead, &conditions, 2).unwrap();
        assert_eq!(lead.worst, Some(3));
        conditions.insert(
            "load-h4".to_owned(),
            vec![
                CandidateStage { value: 1, trials: vec![TrialClass::ProviderFailure; 2] },
                CandidateStage { value: 2, trials: vec![TrialClass::Success; 2] },
                CandidateStage { value: 3, trials: vec![TrialClass::Success, TrialClass::DeviceFailure] },
                CandidateStage { value: 4, trials: vec![TrialClass::Success; 2] },
            ],
        );
        let intersection = summarize_candidates(SummaryMode::MinimumLead, &conditions, 2).unwrap();
        assert_eq!(intersection.worst, Some(4), "every trial at a candidate must pass in every condition");
        assert_eq!(intersection.conditions["load-none"].candidates, 4);

        let asymmetric = BTreeMap::from([("condition-a".to_owned(), stages(&[1, 2, 3], &[true, false, true])), ("condition-b".to_owned(), stages(&[1, 3], &[true, true]))]);
        assert_eq!(summarize_candidates(SummaryMode::MinimumLead, &asymmetric, 2).unwrap().worst, Some(3));
        assert_eq!(summarize_candidates(SummaryMode::Capacity, &asymmetric, 2).unwrap().worst, Some(1));

        let under_trialed_asymmetric = BTreeMap::from([
            (
                "condition-a".to_owned(),
                vec![
                    CandidateStage { value: 1, trials: vec![TrialClass::Success; 2] },
                    CandidateStage { value: 2, trials: vec![TrialClass::Success] },
                    CandidateStage { value: 3, trials: vec![TrialClass::Success; 2] },
                ],
            ),
            ("condition-b".to_owned(), stages(&[1, 3], &[true, true])),
        ]);
        let lead = summarize_candidates(SummaryMode::MinimumLead, &under_trialed_asymmetric, 2).unwrap();
        assert_eq!(lead.worst, Some(3), "an under-trialled stage cannot be hidden by another condition omitting it");
        assert_eq!(lead.conditions["condition-a"].under_trialed, 1);
        assert_eq!(summarize_candidates(SummaryMode::Capacity, &under_trialed_asymmetric, 2).unwrap().worst, Some(1));

        let capacity = BTreeMap::from([("one".to_owned(), stages(&[1, 2, 3], &[true, false, true]))]);
        assert_eq!(summarize_candidates(SummaryMode::Capacity, &capacity, 2).unwrap().worst, Some(1));
        let none = BTreeMap::from([("one".to_owned(), stages(&[1, 2], &[false, false]))]);
        let summary = summarize_candidates(SummaryMode::MinimumLead, &none, 2).unwrap();
        assert_eq!(summary.worst, None);
        assert!(!summary.unmeasured_reason.unwrap().is_empty());
        let under_trialed =
            BTreeMap::from([("one".to_owned(), vec![CandidateStage { value: 1, trials: vec![TrialClass::Success] }, CandidateStage { value: 2, trials: vec![TrialClass::Success; 2] }])]);
        let summary = summarize_candidates(SummaryMode::MinimumLead, &under_trialed, 2).unwrap();
        assert_eq!(summary.worst, Some(2));
        assert_eq!(summary.conditions["one"].under_trialed, 1);
        let under_trialed_only = BTreeMap::from([("one".to_owned(), vec![CandidateStage { value: 1, trials: vec![TrialClass::Success] }])]);
        let summary = summarize_candidates(SummaryMode::Capacity, &under_trialed_only, 2).unwrap();
        assert_eq!(summary.worst, None);
        assert!(summary.unmeasured_reason.as_deref().is_some_and(|reason| !reason.is_empty()));
        let not_intersecting = BTreeMap::from([("a".to_owned(), vec![pass()]), ("b".to_owned(), vec![CandidateStage { value: 2, trials: vec![TrialClass::Success; 2] }])]);
        let no_intersection = summarize_candidates(SummaryMode::MinimumLead, &not_intersecting, 2).unwrap();
        assert_eq!(no_intersection.worst, None);
        assert!(no_intersection.unmeasured_reason.as_deref().is_some_and(|reason| reason.contains("No candidate value satisfies")));
        assert!(summarize_candidates(SummaryMode::Capacity, &none, 2).unwrap().unmeasured_reason.is_some());
    }

    #[test]
    fn measurement_record_has_exact_unmeasured_keys_and_valid_conditions() {
        let dir = super::super::TempDir::new();
        let document = super::super::profile(&dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
        let binding = radio_binding(&document).unwrap();
        let uhd = description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN).unwrap();
        let device = super::super::fake(ezsdr_radio_uhd::FakeConfig::default());
        let condition = Condition { id: "rx0".to_owned(), streams: vec![stream_condition(Direction::Rx, 0, vec![0], 1e6)], concurrent: vec![], reopened: false };
        let observation = observation("raw_probe", "tests/hardware.rs::raw_probe", Some("rx0".to_owned()), 1, serde_json::json!({"lead_ticks": 10})).unwrap();
        let hardware_error = build_record(Source::Hardware, &binding, &*device, &rehearsal_metadata(), MeasurementGroup::default(), &uhd).unwrap_err();
        assert!(hardware_error.contains("uhd_version"), "{hardware_error}");
        let mut no_profile = binding.clone();
        no_profile.profile = None;
        assert!(build_record(Source::Fake, &no_profile, &*device, &rehearsal_metadata(), MeasurementGroup::default(), &uhd,).is_err(), "profile must come from the binding");
        let mut no_fake_version = rehearsal_metadata();
        no_fake_version.uhd_version = None;
        assert!(build_record(Source::Fake, &binding, &*device, &no_fake_version, MeasurementGroup::default(), &uhd,).is_err(), "FakeDevice version metadata must be explicit");
        let record =
            build_record(Source::Fake, &binding, &*device, &rehearsal_metadata(), MeasurementGroup { conditions: vec![condition], values: vec![], observations: vec![observation] }, &uhd).unwrap();
        let keys: BTreeSet<_> = record
            .values
            .iter()
            .map(|value| match value {
                ValueRecord::Unmeasured { key, reason } => {
                    assert!(!reason.trim().is_empty());
                    key.clone()
                }
                ValueRecord::Measured { key, .. } => panic!("3b-1 must not measure {}", key.as_str()),
            })
            .collect();
        assert!(!keys.is_empty());
        assert!(keys.contains(&Key::parse("radio.timing.min_timed_command_lead_ns").unwrap()));
        assert_eq!(keys.len(), record.values.len(), "comparable values are unique");
        assert_eq!(keys, comparable_keys(&uhd));
        assert_eq!(record.device.serial, device.serial().unwrap());
        assert_eq!(record.profile, ezsdr_radio_uhd::profile::profile_ref());
        assert_eq!(record.selector, binding.selector);
        assert_eq!(record.device.uhd_version, "not_applicable");
        assert_eq!(record.observations[0].condition.as_deref(), Some("rx0"));
        assert_eq!(record.observations[0].result["lead_ticks"], 10);

        let reason = |key: &str| {
            record
                .values
                .iter()
                .find_map(|value| match value {
                    ValueRecord::Unmeasured { key: found, reason } if found.as_str() == key => Some(reason.as_str()),
                    _ => None,
                })
                .expect("the comparable key has an unmeasured reason")
        };
        let gain_reason = reason("radio.rx.c0.gain_db");
        let antenna_reason = reason("radio.rx.c0.antenna");
        let sample_rate_reason = reason("radio.rx.s0.sample_rate_hz");
        let lead_reason = reason("radio.timing.min_timed_command_lead_ns");
        let startup_reason = reason("radio.timing.startup_latency_ns");
        let overflow_reason = reason("radio.timing.overflow_restart_gap_ns");
        assert!(gain_reason.contains("3c-2a") && gain_reason.contains("coercion read-back"), "{gain_reason}");
        assert!(antenna_reason.contains("3c-2a") && antenna_reason.contains("coercion read-back"), "{antenna_reason}");
        assert!(sample_rate_reason.contains("3c-2a") && sample_rate_reason.contains("sample-rate read-back"), "{sample_rate_reason}");
        assert!(lead_reason.contains("has not been run"), "{lead_reason}");
        assert!(startup_reason.contains("3b-1"), "{startup_reason}");
        assert!(overflow_reason.contains("overflow gap group"));
        assert_ne!(lead_reason, startup_reason);
        let no_pass = BTreeMap::from([("tx-1msps".to_owned(), vec![CandidateStage { value: 1, trials: vec![TrialClass::ProviderFailure] }])]);
        let summary = summarize_candidates(SummaryMode::MinimumLead, &no_pass, 1).unwrap();
        let failed_row = numeric_value("radio.timing.min_timed_command_lead_ns", &summary, &no_pass, 1, "test").unwrap();
        let failed_reason = match failed_row {
            ValueRecord::Unmeasured { reason, .. } => reason,
            ValueRecord::Measured { .. } => panic!("failed candidates cannot produce a measurement"),
        };
        assert_ne!(failed_reason, lead_reason, "not-run and measured-but-failed records need distinct reasons");

        let mut duplicate = record.clone();
        duplicate.values.push(duplicate.values[0].clone());
        let duplicate_key = match &duplicate.values[0] {
            ValueRecord::Unmeasured { key, .. } | ValueRecord::Measured { key, .. } => key.as_str(),
        };
        assert!(model::compare(&duplicate, &uhd).iter().any(|violation| { violation.key == duplicate_key && violation.reason.contains("more than once") }));

        let bytes = serde_json::to_vec(&record).unwrap();
        let round_trip: Record = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(round_trip, record);
        let mut fake_record = round_trip;
        fake_record.source = Source::Fake;
        let violations = model::compare(&fake_record, &uhd);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert_eq!(violations[0].key, "source");

        let mut bad_condition = record;
        bad_condition.observations[0].condition = Some("missing".to_owned());
        assert!(model::compare(&bad_condition, &uhd).iter().any(|violation| violation.key == "observations"));
    }

    #[test]
    fn profile_disagreement_is_written_after_structural_validation() {
        let dir = super::super::TempDir::new();
        let document = super::super::profile(&dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
        let binding = radio_binding(&document).unwrap();
        let description = description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN).unwrap();
        let device = super::super::fake(ezsdr_radio_uhd::FakeConfig::default());
        let mut record = build_record(Source::Fake, &binding, &*device, &rehearsal_metadata(), MeasurementGroup::default(), &description).unwrap();
        record.source = Source::Hardware;
        record.conditions.push(tx_rate_condition("tx-1msps", 1_000_000));
        assert!(description.full_duplex, "the test profile advertises full duplex");
        record.conditions.push(duplex_condition("duplex-1msps"));
        let key = Key::parse("radio.timing.min_timed_command_lead_ns").unwrap();
        let profile_value = match model::profile_values(&description).get(&key).unwrap() {
            model::Worst::Number(value) => value + 1.0,
            other => panic!("expected a numeric lead profile, got {other:?}"),
        };
        let value = ValueRecord::Measured {
            key: key.clone(),
            worst: model::Worst::Number(profile_value),
            trials: 1,
            condition: "tx-1msps".to_owned(),
            test: "tests/hardware.rs::hw_measurements_record".to_owned(),
        };
        let row = record
            .values
            .iter_mut()
            .find(|row| {
                matches!(row,
            ValueRecord::Unmeasured { key: found, .. } if found == &key)
            })
            .unwrap();
        *row = value;
        let duplex_key = Key::parse("radio.full_duplex").unwrap();
        let row = record
            .values
            .iter_mut()
            .find(|row| {
                matches!(row,
            ValueRecord::Unmeasured { key: found, .. } if found == &duplex_key)
            })
            .unwrap();
        *row = ValueRecord::Measured {
            key: duplex_key.clone(),
            worst: model::Worst::Boolean(false),
            trials: 1,
            condition: "duplex-1msps".to_owned(),
            test: "tests/hardware.rs::hw_measurements_record".to_owned(),
        };

        let path = dir.0.join("measurement.json");
        let violations = write_record_before_profile_assert(&path, &record, &description).unwrap();
        assert!(violations.iter().any(|violation| violation.key == key.as_str() && violation.reason.starts_with("profile value ")));
        assert!(violations.iter().any(|violation| violation.key == duplex_key.as_str() && violation.reason == "profile claims true but the measured result is false"));
        let saved: Record = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved, record, "a valid but profile-disagreeing record remains available for diagnosis");
        let invalid_path = dir.0.join("invalid-measurement.json");
        let mut zero_alignment = record.clone();
        let align_key = Key::parse("radio.tx.repeat_align_samples").unwrap();
        let row = zero_alignment
            .values
            .iter_mut()
            .find(|row| {
                matches!(row,
            ValueRecord::Unmeasured { key: found, .. } if found == &align_key)
            })
            .unwrap();
        *row = ValueRecord::Measured { key: align_key, worst: model::Worst::Number(0.0), trials: 1, condition: "tx-1msps".to_owned(), test: "tests/hardware.rs::hw_measurements_record".to_owned() };
        assert!(write_record_before_profile_assert(&invalid_path, &zero_alignment, &description).is_err());
        assert!(!invalid_path.exists(), "a zero alignment is not a profile disagreement and is not written");
        let mut invalid = record;
        invalid.source = Source::Fake;
        assert!(write_record_before_profile_assert(&invalid_path, &invalid, &description).is_err());
        assert!(!invalid_path.exists(), "record-shape violations are rejected before writing");
    }

    #[test]
    fn raw_probe_results_are_observations_only() {
        clear_raw_observations();
        let names = [
            "hw_b8_raw_device_lead",
            "hw_b8_raw_restart_lead",
            "hw_b8_raw_in_flight_window",
            "hw_b8_raw_burst_gap",
            "hw_b8_raw_empty_eob_gap",
            "hw_b8_raw_timed_tune_phase",
            "hw_b6_delay_by_rate",
            "hw_b8_stop_end",
        ];
        for (index, name) in names.iter().enumerate() {
            push_raw_observation(name, 1, serde_json::json!({"raw_value": index + 10}));
        }
        let observations = take_raw_observations();
        assert_eq!(observations.len(), names.len());
        for (index, (row, name)) in observations.iter().zip(names).enumerate() {
            assert_eq!(row.name, name);
            assert_eq!(row.result["raw_value"], index + 10);
        }
        let dir = super::super::TempDir::new();
        let document = super::super::profile(&dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
        let binding = radio_binding(&document).unwrap();
        let description = description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN).unwrap();
        let device = super::super::fake(ezsdr_radio_uhd::FakeConfig::default());
        let record = build_record(Source::Fake, &binding, &*device, &rehearsal_metadata(), MeasurementGroup { observations, ..MeasurementGroup::default() }, &description).unwrap();
        assert!(record.values.iter().all(|value| matches!(value, ValueRecord::Unmeasured { reason, .. } if !reason.trim().is_empty())));
        let violations = model::compare(&record, &description);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert_eq!(violations[0].key, "source");
        assert!(record.observations.iter().all(|row| row.result.contains_key("raw_value")));
    }

    #[test]
    fn measurement_plan_from_env_uses_defaults_and_rejects_invalid_counts() {
        assert_eq!(MeasurementPlan::default().overflow_trials, 5);
        let defaults = MeasurementPlan::from_env(&BTreeMap::new()).unwrap();
        assert_eq!((defaults.step_trials, defaults.overflow_trials, defaults.throughput_seconds, defaults.loopback_trials), (100, 5, 60, 20));
        assert_eq!(defaults.rx_start_leads_ns, [3_000_000, 5_000_000, 10_000_000, 25_000_000, 50_000_000, 100_000_000]);
        assert_eq!(MeasurementPlan::rehearsal().rx_start_leads_ns, [3_000_000, 5_000_000]);
        for plan in [MeasurementPlan::default(), MeasurementPlan::rehearsal()] {
            assert!(plan.rx_start_leads_ns.iter().all(|lead| candidate_timing("rx_start_lead_ns", *lead).is_ok()));
        }
        assert_eq!(defaults.overflow_rates_hz, [1_000_000, 10_000_000, 25_000_000, 50_000_000]);
        assert_eq!(defaults.overflow_stall_ms.len(), defaults.overflow_rates_hz.len());
        assert_eq!(defaults.tx_throughput_rates_hz, defaults.rx_rates_hz);
        let values = BTreeMap::from([
            ("EZSDR_MEASURE_STEP_TRIALS".to_owned(), "2".to_owned()),
            ("EZSDR_MEASURE_OVERFLOW_TRIALS".to_owned(), "3".to_owned()),
            ("EZSDR_MEASURE_THROUGHPUT_SECS".to_owned(), "3".to_owned()),
            ("EZSDR_MEASURE_LOOPBACK_TRIALS".to_owned(), "4".to_owned()),
        ]);
        let custom = MeasurementPlan::from_env(&values).unwrap();
        assert_eq!((custom.step_trials, custom.overflow_trials, custom.throughput_seconds, custom.loopback_trials), (2, 3, 3, 4));
        for name in ["EZSDR_MEASURE_STEP_TRIALS", "EZSDR_MEASURE_OVERFLOW_TRIALS", "EZSDR_MEASURE_THROUGHPUT_SECS", "EZSDR_MEASURE_LOOPBACK_TRIALS"] {
            for invalid in ["0", "not-a-number"] {
                assert!(MeasurementPlan::from_env(&BTreeMap::from([(name.to_owned(), invalid.to_owned())])).is_err(), "{name}={invalid}");
            }
        }
        let mut no_overflow_trials = defaults;
        no_overflow_trials.overflow_trials = 0;
        assert!(no_overflow_trials.validate().is_err());
        let mut missing_stall = MeasurementPlan::default();
        missing_stall.overflow_stall_ms.pop();
        assert!(missing_stall.validate().is_err());
    }

    #[test]
    fn measurement_group_merges_only_supplied_comparable_values() {
        let dir = super::super::TempDir::new();
        let document = super::super::profile(&dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
        let binding = radio_binding(&document).unwrap();
        let description = description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN).unwrap();
        let key = Key::parse("radio.timing.min_timed_command_lead_ns").unwrap();
        let measured = ValueRecord::Measured {
            key: key.clone(),
            worst: model::Worst::Number(1_000_000.0),
            trials: 1,
            condition: "tx-1msps".to_owned(),
            test: "tests/hardware.rs::hw_measurements_record".to_owned(),
        };
        let hardware = merge_values(Source::Hardware, &description, vec![measured.clone()]).unwrap();
        assert_eq!(hardware.len(), comparable_keys(&description).len());
        assert_eq!(hardware.iter().filter(|row| matches!(row, ValueRecord::Measured { .. })).count(), 1);
        assert!(hardware.iter().any(|row| row == &measured), "the supplied hardware measurement is preserved exactly");
        let fake = merge_values(Source::Fake, &description, vec![measured]).unwrap();
        assert!(fake.iter().all(|row| matches!(row, ValueRecord::Unmeasured { .. })));
        assert!(fake.iter().any(|row| matches!(row, ValueRecord::Unmeasured { key: found, reason }
            if found == &key && reason == "FakeDevice は実機の証拠ではない")));
    }

    #[test]
    fn a_not_compared_value_is_an_observation_and_no_values_row() {
        let dir = super::super::TempDir::new();
        let document = super::super::profile(&dir, Json::Object(Default::default()), Json::Object(Default::default()), false);
        let binding = radio_binding(&document).unwrap();
        let description = description(&binding, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN).unwrap();
        let key = Key::parse("radio.perf.tx_bytes_per_s").unwrap();
        let tx = ValueRecord::Measured {
            key: key.clone(),
            worst: model::Worst::Number(400_000_000.0),
            trials: 3,
            condition: "tx-100msps".to_owned(),
            test: "tests/hardware.rs::hw_measurements_record".to_owned(),
        };
        let group = |condition: Condition| MeasurementGroup { conditions: vec![condition], values: vec![tx.clone()], observations: Vec::new() };
        let condition = tx_rate_condition("tx-100msps", 100_000_000);
        for source in [Source::Hardware, Source::Fake] {
            let record = build_record_with_identity(source, &binding, json!({ "uhd_version": "4.10.0" }), "SERIAL".to_owned(), &rehearsal_metadata(), group(condition.clone()), &description).unwrap();
            assert!(record.values.iter().all(|row| record_key(row) != &key), "{source:?}: the key is no `values` row");
            let row = record.observations.iter().find(|row| row.name == "not_compared_radio_perf_tx_bytes_per_s").expect("the row stays as an observation");
            let kept = &row.result["row"];
            if source == Source::Hardware {
                assert_eq!((kept["status"].as_str(), kept["worst"].as_f64(), row.trials, row.condition.as_deref()), (Some("measured"), Some(400_000_000.0), 3, Some("tx-100msps")));
            } else {
                assert_eq!(kept["status"], "unmeasured");
            }
            assert!(model::compare(&record, &description).iter().all(|violation| violation.key != key.as_str()), "{source:?}");
        }
    }

    #[test]
    fn metadata_and_writer_fail_closed() {
        use ezsdr_kernel::module_api::ProfileRef;

        let temp = super::super::TempDir::new();
        let valid = BTreeMap::from([
            (REQUIRED_ENV[0].to_owned(), temp.0.join("metadata-record.json").to_string_lossy().into_owned()),
            (REQUIRED_ENV[1].to_owned(), "X310".to_owned()),
            (REQUIRED_ENV[2].to_owned(), "HG".to_owned()),
            (REQUIRED_ENV[3].to_owned(), "usrp-lnx03".to_owned()),
            (REQUIRED_ENV[4].to_owned(), "usrp-net.sh".to_owned()),
            (REQUIRED_ENV[5].to_owned(), "1".to_owned()),
            (REQUIRED_ENV[6].to_owned(), "none".to_owned()),
            (REQUIRED_ENV[7].to_owned(), "abc123".to_owned()),
        ]);
        for name in REQUIRED_ENV {
            let mut missing = valid.clone();
            missing.remove(name);
            assert!(metadata_from_env(&missing).is_err(), "missing {name}");
            let mut empty = valid.clone();
            empty.insert(name.to_owned(), " ".to_owned());
            assert!(metadata_from_env(&empty).is_err(), "empty {name}");
        }
        let mut invalid_load = valid.clone();
        invalid_load.insert(REQUIRED_ENV[6].to_owned(), "h3".to_owned());
        assert!(metadata_from_env(&invalid_load).is_err());
        let mut h4 = valid.clone();
        h4.insert(REQUIRED_ENV[6].to_owned(), "h4".to_owned());
        assert_eq!(metadata_from_env(&h4).unwrap().load, Load::H4);
        let mut relative = valid.clone();
        relative.insert(REQUIRED_ENV[0].to_owned(), "record.json".to_owned());
        assert!(metadata_from_env(&relative).is_err());

        let existing_output = temp.0.join("existing-record.json");
        std::fs::write(&existing_output, b"existing").unwrap();
        let mut existing = valid.clone();
        existing.insert(REQUIRED_ENV[0].to_owned(), existing_output.to_string_lossy().into_owned());
        assert!(metadata_from_env(&existing).is_err(), "an existing record is rejected before the hardware entry runs");
        let mut missing_parent = valid.clone();
        missing_parent.insert(REQUIRED_ENV[0].to_owned(), temp.0.join("missing-parent").join("record.json").to_string_lossy().into_owned());
        assert!(metadata_from_env(&missing_parent).is_err(), "a missing output parent is rejected before the hardware entry runs");

        let path = temp.0.join("record.json");
        std::fs::write(&path, b"existing").unwrap();
        let before = std::fs::read(&path).unwrap();
        let record = Record {
            schema: model::Schema::V1,
            source: Source::Fake,
            profile: ProfileRef { name: "x3xx".to_owned(), version: ezsdr_kernel::module_api::Version::new(0, 1, 0) },
            selector: BTreeMap::new(),
            device: DeviceRecord { serial: "test".to_owned(), mboard: "test".to_owned(), fpga_image: "test".to_owned(), uhd_version: "test".to_owned() },
            host: Host { name: "test".to_owned(), settings_script: "test".to_owned(), settings_version: "test".to_owned() },
            load: Load::None,
            commit: "test".to_owned(),
            conditions: vec![],
            values: vec![],
            observations: vec![],
        };
        assert!(write_record(&path, &record).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let new_path = temp.0.join("new-record.json");
        write_record(&new_path, &record).unwrap();
        let saved: Record = serde_json::from_slice(&std::fs::read(new_path).unwrap()).unwrap();
        assert_eq!(saved, record);
    }

    #[test]
    fn frequency_sweep_covers_both_ends_and_mixes_whole_and_off_mhz_points() {
        let grid = Grid::Step { lo: 10_000_000.0, hi: 8_400_000_000.0, step: 1.0 };
        let points = frequency_sweep_points(&grid, 200).unwrap();
        assert_eq!((points[0], *points.last().unwrap()), (10_000_000.0, 8_400_000_000.0));
        assert!(points.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(points.len() >= 190 && points.len() <= 200, "{}", points.len());
        let whole = points.iter().filter(|point| *point % 1e6 == 0.0).count();
        assert!(whole >= 90 && points.len() - whole >= 90, "{whole} whole-MHz of {}", points.len());
        assert!(frequency_sweep_points(&grid, 3).is_err());
        assert!(frequency_sweep_points(&Grid::Step { lo: 5.0, hi: 5.0, step: 1.0 }, 20).is_err());
    }

    #[test]
    fn frequency_values_need_every_point_within_a_twentieth_of_a_hertz() {
        let keys = ["radio.rx.c0.frequency_hz", "radio.rx.c0.frequency_step_hz"];
        let requests = [10_000_000.0, 1_500_000.5 + 2e6, 8_400_000_000.0];
        let read = |offsets: [f64; 3]| -> Vec<NumericReadback> {
            requests.iter().zip(offsets).map(|(requested, offset)| NumericReadback { requested: *requested, returned: Some(requested + offset), error: None }).collect()
        };
        let [frequency, step] = frequency_values(keys, &read([0.0, 0.04, -0.03]), &requests, "raw-device-coercion", "t").unwrap();
        assert!(
            matches!(&frequency, ValueRecord::Measured { worst: model::Worst::Grid(model::GridValue::Step { lo, hi, step }), trials: 3, .. }
            if (*lo, *hi, *step) == (10_000_000.0, 8_400_000_000.0, 1.0)),
            "{frequency:?}"
        );
        assert!(matches!(&step, ValueRecord::Measured { worst: model::Worst::Number(value), .. } if (*value - 0.08).abs() < 1e-9), "{step:?}");
        for bad in [[0.0, 0.06, 0.0], [0.0, 0.0, -0.5]] {
            let values = frequency_values(keys, &read(bad), &requests, "raw-device-coercion", "t").unwrap();
            assert!(values.iter().all(|value| matches!(value, ValueRecord::Unmeasured { reason, .. } if reason.contains("away"))), "{values:?}");
        }
        let mut failed = read([0.0; 3]);
        failed[1] = NumericReadback { requested: requests[1], returned: None, error: Some("the apply failed".to_owned()) };
        assert!(
            frequency_values(keys, &failed, &requests, "raw-device-coercion", "t")
                .unwrap()
                .iter()
                .all(|value| matches!(value, ValueRecord::Unmeasured { reason, .. } if reason.contains("the apply failed")))
        );
        let short = read([0.0; 3]);
        assert!(
            frequency_values(keys, &short[..2], &requests, "raw-device-coercion", "t")
                .unwrap()
                .iter()
                .all(|value| matches!(value, ValueRecord::Unmeasured { reason, .. } if reason.contains("2 of 3")))
        );
    }
}
