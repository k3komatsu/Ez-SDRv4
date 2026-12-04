use std::path::{Path, PathBuf};

use ezsdr_mock_radio::BLOCK_LEN;
use ezsdr_radio::channels::{self, Description};
use ezsdr_radio::measurement::{self, Record};
use ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN;
const FIXTURE: &str = include_str!("../../ezsdr-radio/tests/fixtures/measurement/records/valid.json");

fn descriptions(record: &Record) -> (Description, Description) {
    let layout = channels::from_selector(&record.selector).expect("measurement selector is a valid x3xx layout");
    (Description::new(&layout, BLOCK_LEN, &ezsdr_mock_radio::Profile::terms()), Description::new(&layout, DEFAULT_BLOCK_LEN, &ezsdr_radio_uhd::profile::terms()))
}

/// The commits whose `hw_measurements_record` read the overflow group's restart from the capture's first sample (the old estimate: the first sample plus the configured delay and stall, not the reader's resume,
/// and without `w` subtracted), so their `radio.timing.overflow_restart_gap_ns` row is a historical observation, not a lower bound for G (RM-17). A new record's commit is not listed.
const OLD_RESTART_ESTIMATE_COMMITS: &[&str] = &["2a1e3d783606a1755a1f79dbcf7ace4e72ea5063"];

/// The record as the current G comparison reads it: the overflow row of an old-estimate record is `Unmeasured` (the archived file keeps its number).
fn without_old_restart_estimate(mut record: Record) -> Record {
    if OLD_RESTART_ESTIMATE_COMMITS.contains(&record.commit.as_str()) {
        for value in &mut record.values {
            if let measurement::ValueRecord::Measured { key, .. } = value
                && key.as_str() == ezsdr_radio::keys::OVERFLOW_RESTART_GAP_NS
            {
                *value = measurement::ValueRecord::Unmeasured {
                    key: key.clone(),
                    reason: "Measured from the capture's first sample by the pre-RM-17-bound tools; remeasure with the recorded resume instant.".to_owned(),
                };
            }
        }
    }
    record
}

struct FileComparison {
    file: PathBuf,
    mock_violations: Vec<measurement::Violation>,
    uhd_violations: Vec<measurement::Violation>,
}

fn records_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../ezsdr-radio/measurements")
}

fn compare_files(directory: &Path) -> Vec<FileComparison> {
    if !directory.is_dir() {
        return Vec::new();
    }
    let mut files = std::fs::read_dir(directory)
        .expect("the Radio Model measurements directory is readable")
        .map(|entry| entry.expect("a measurement directory entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "json"))
        .collect::<Vec<_>>();
    files.sort();
    let mut comparisons = Vec::with_capacity(files.len());
    for file in files {
        let bytes = std::fs::read(&file).unwrap_or_else(|error| panic!("{}: {error}", file.display()));
        let record = without_old_restart_estimate(serde_json::from_slice(&bytes).unwrap_or_else(|error| panic!("{}: invalid measurement record: {error}", file.display())));
        let (mock, uhd) = descriptions(&record);
        comparisons.push(FileComparison { file, mock_violations: measurement::compare(&record, &mock), uhd_violations: measurement::compare(&record, &uhd) });
    }
    comparisons
}

fn check_comparison(comparison: &FileComparison) -> Result<(), String> {
    if !comparison.mock_violations.is_empty() {
        return Err(format!("{} MockRadio: {:?}", comparison.file.display(), comparison.mock_violations));
    }
    if !comparison.uhd_violations.is_empty() {
        return Err(format!("{} UHD Module: {:?}", comparison.file.display(), comparison.uhd_violations));
    }
    Ok(())
}

fn assert_files_pass(directory: &Path) {
    for comparison in compare_files(directory) {
        let result = check_comparison(&comparison);
        assert!(result.is_ok(), "{result:?}");
    }
}

#[test]
fn measurement_files_compare_against_mock_and_uhd_descriptions() {
    assert_files_pass(&records_dir());
}

#[test]
fn measurement_fixture_files_enforce_provider_specific_rejections() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ezsdr-radio/tests/fixtures/measurement/records");
    let comparisons = compare_files(&directory);
    assert_eq!(comparisons.len(), 3);

    let find = |name: &str| comparisons.iter().find(|item| item.file.file_name().is_some_and(|file| file == name)).unwrap();
    let both = find("both-reject.json");
    for (provider, violations) in [("MockRadio", &both.mock_violations), ("UHD", &both.uhd_violations)] {
        for (key, reason) in [("radio.timing.min_timed_command_lead_ns", "below measured"), ("radio.perf.rx_bytes_per_s", "exceeds measured")] {
            assert!(violations.iter().any(|violation| violation.key == key && violation.reason.contains(reason)), "{provider} must reject {key}: {violations:?}");
        }
    }
    let both_gate = check_comparison(both);
    assert!(matches!(both_gate.as_ref(), Err(error) if error.contains("MockRadio")), "the shared gate must report MockRadio first: {both_gate:?}");

    let uhd_only = find("uhd-only-rejects.json");
    assert!(uhd_only.mock_violations.is_empty(), "MockRadio must accept the 300 MSample repeat maximum: {:?}", uhd_only.mock_violations);
    assert!(uhd_only.uhd_violations.iter().any(|violation| violation.key == "radio.tx.repeat_max_samples"), "UHD must reject the 300 MSample repeat maximum: {:?}", uhd_only.uhd_violations);
    let uhd_gate = check_comparison(uhd_only);
    assert!(matches!(uhd_gate.as_ref(), Err(error) if error.contains("UHD Module")), "the shared gate must reject UHD's fixture: {uhd_gate:?}");

    let valid = find("valid.json");
    assert!(valid.mock_violations.is_empty(), "MockRadio rejects the passing fixture: {:?}", valid.mock_violations);
    assert!(valid.uhd_violations.is_empty(), "UHD rejects the passing fixture: {:?}", valid.uhd_violations);
    let valid_gate = check_comparison(valid);
    assert!(valid_gate.is_ok(), "the shared gate must accept the passing fixture: {valid_gate:?}");
}

#[test]
fn fake_source_is_rejected_by_both_providers_only_for_source() {
    let mut record: Record = serde_json::from_str(FIXTURE).unwrap();
    record.source = measurement::Source::Fake;
    let (mock, uhd) = descriptions(&record);
    for (provider, description) in [("MockRadio", &mock), ("UHD", &uhd)] {
        let violations = measurement::compare(&record, description);
        assert_eq!(violations.len(), 1, "{provider}: {violations:?}");
        assert_eq!(violations[0].key, "source", "{provider}: {violations:?}");
    }
}

#[test]
fn an_old_estimate_overflow_row_is_not_a_lower_bound_for_g() {
    // V6 (Sol): the archived 2026-11-30 overflow rows were counted from the capture's first sample. One of them, raised above G, passes the comparison as `Unmeasured` and fails as a measurement; a record of
    // another commit with the same number is a measurement.
    let path = records_dir().join("2026-11-30-347D541-a-ubx.json");
    let mut record: Record = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for value in &mut record.values {
        if let measurement::ValueRecord::Measured { key, worst, .. } = value
            && key.as_str() == ezsdr_radio::keys::OVERFLOW_RESTART_GAP_NS
        {
            *worst = serde_json::from_value(serde_json::json!(900_000_000.0)).unwrap();
        }
    }
    let (_, uhd) = descriptions(&record);
    assert!(measurement::compare(&record, &uhd).iter().any(|violation| violation.key == ezsdr_radio::keys::OVERFLOW_RESTART_GAP_NS), "a measured 900 ms is above G");
    let current = without_old_restart_estimate(record.clone());
    assert!(measurement::compare(&current, &uhd).is_empty(), "the old estimate is not compared: {:?}", measurement::compare(&current, &uhd));
    let mut new = record;
    new.commit = "0".repeat(40);
    assert!(!measurement::compare(&without_old_restart_estimate(new), &uhd).is_empty(), "a record of another commit keeps its row");
}
