//! What every `<prefix>_schema_freeze` test runs (OV-12, OV-22, PO-7). Tests only.

use std::collections::BTreeMap;
use std::path::Path;

use super::{drift, render};

/// Whether v4.0 is released, which makes each published schema's shape immutable (OV-12). Set at the release, never back.
pub const FROZEN: bool = false;

/// The committed file name for a document type (OV-10). Every document is at version 1 until the first change after the v4.0 release (OV-12b).
fn file_name(name: &str) -> String {
    format!("{name}.v1.json")
}

/// Compares `schemas` with the files committed in `dir`, both ways, and returns each problem; empty when they agree (OV-22).
///
/// With `update` it writes the files instead, except, once `frozen`, one that would change shape: that is a new version, in a file of its own (OV-12).
/// It sees only the files that are there: a committed file deleted by hand is written again as a new document, which its diff shows.
///
/// # Panics
/// When `dir` cannot be read or written.
pub fn check_committed(dir: &Path, schemas: &BTreeMap<&'static str, serde_json::Value>, update: bool, frozen: bool) -> Vec<String> {
    let mut problems = Vec::new();
    if update {
        std::fs::create_dir_all(dir).expect("the schema directory is writable");
    }
    if !update || frozen {
        // A committed schema no registered type generates is a frozen contract for nothing.
        for entry in std::fs::read_dir(dir).expect("the schema directory is readable") {
            let file = entry.expect("an entry").file_name().to_string_lossy().into_owned();
            if file.ends_with(".json") && !schemas.keys().any(|name| file_name(name) == file) {
                problems.push(format!("{file}: no registered document generates it"));
            }
        }
    }
    for (name, schema) in schemas {
        let path = dir.join(file_name(name));
        let rendered = render(schema);
        let committed = match std::fs::read_to_string(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            read => Some(read.expect("the committed schema is readable")),
        };
        let how = committed.as_deref().and_then(|committed| drift(committed, &rendered));
        if update {
            if frozen && how.is_some_and(|how| how.starts_with("in shape")) {
                problems.push(format!("{name}: not rewritten: its shape is frozen, so this change is a new version (OV-12, OV-12b)"));
            } else {
                std::fs::write(&path, &rendered).expect("the schema directory is writable");
            }
        } else if committed.is_none() {
            problems.push(format!("{name}: no committed schema at {}", path.display()));
        } else if let Some(how) = how {
            problems.push(format!("{name}: differs from the committed schema {how}"));
        }
    }
    problems
}
