use std::path::{Path, PathBuf};

use ezsdr_radio::channels::{self, Description};
use ezsdr_radio::measurement::{self, Record};
use ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN;
const FIXTURE: &str = include_str!("../../ezsdr-radio/tests/fixtures/measurement/records/valid.json");

/// The one description both Providers build from the record's selector (RM-29): since 8c-1b they differ in nothing a record compares.
fn description(record: &Record) -> Description {
    let layout = channels::from_selector(&record.selector).expect("measurement selector is a valid x3xx layout");
    Description::new(&layout, DEFAULT_BLOCK_LEN)
}

/// The commits whose `hw_measurements_record` read the overflow group's restart from the capture's first sample (the old estimate: the first sample plus the configured delay and stall, not the reader's resume,
/// and without `w` subtracted), so their `radio.timing.overflow_restart_gap_ns` row is a historical observation, not a lower bound for G (RM-17). A new record's commit is not listed.
const OLD_RESTART_ESTIMATE_COMMITS: &[&str] = &["2a1e3d783606a1755a1f79dbcf7ace4e72ea5063"];

/// The record as the current comparison reads it: the overflow row of an old-estimate record is `Unmeasured`, and its `path_delay_samples` rows, of a capability
/// since withdrawn (RM-23), are dropped (the archived file keeps both).
fn without_old_restart_estimate(mut record: Record) -> Record {
    if OLD_RESTART_ESTIMATE_COMMITS.contains(&record.commit.as_str()) {
        record.values.retain(|value| !matches!(value, measurement::ValueRecord::Unmeasured { key, .. } if key.as_str().ends_with(".path_delay_samples")));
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
    violations: Vec<measurement::Violation>,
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
        comparisons.push(FileComparison { violations: measurement::compare(&record, &description(&record)), file });
    }
    comparisons
}

fn check_comparison(comparison: &FileComparison) -> Result<(), String> {
    if !comparison.violations.is_empty() {
        return Err(format!("{}: {:?}", comparison.file.display(), comparison.violations));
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
fn measurement_fixture_files_are_judged_by_one_description() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ezsdr-radio/tests/fixtures/measurement/records");
    let comparisons = compare_files(&directory);
    assert_eq!(comparisons.len(), 2);

    let find = |name: &str| comparisons.iter().find(|item| item.file.file_name().is_some_and(|file| file == name)).unwrap();
    let both = find("both-reject.json");
    for (key, reason) in [("radio.timing.min_timed_command_lead_ns", "below measured"), ("radio.perf.rx_bytes_per_s", "exceeds measured")] {
        assert!(both.violations.iter().any(|violation| violation.key == key && violation.reason.contains(reason)), "must reject {key}: {:?}", both.violations);
    }
    assert!(check_comparison(both).is_err(), "the gate must reject the failing fixture");

    let valid = find("valid.json");
    assert!(valid.violations.is_empty(), "the passing fixture is rejected: {:?}", valid.violations);
    let valid_gate = check_comparison(valid);
    assert!(valid_gate.is_ok(), "the shared gate must accept the passing fixture: {valid_gate:?}");
}

#[test]
fn fake_source_is_rejected_by_both_providers_only_for_source() {
    let mut record: Record = serde_json::from_str(FIXTURE).unwrap();
    record.source = measurement::Source::Fake;
    let violations = measurement::compare(&record, &description(&record));
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].key, "source", "{violations:?}");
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
    let uhd = description(&record);
    assert!(measurement::compare(&record, &uhd).iter().any(|violation| violation.key == ezsdr_radio::keys::OVERFLOW_RESTART_GAP_NS), "a measured 900 ms is above G");
    let current = without_old_restart_estimate(record.clone());
    assert!(measurement::compare(&current, &uhd).is_empty(), "the old estimate is not compared: {:?}", measurement::compare(&current, &uhd));
    let mut new = record;
    new.commit = "0".repeat(40);
    assert!(!measurement::compare(&without_old_restart_estimate(new), &uhd).is_empty(), "a record of another commit keeps its row");
}
