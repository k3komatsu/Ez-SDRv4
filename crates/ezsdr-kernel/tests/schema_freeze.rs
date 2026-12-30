//! `design/00-documents-and-crates.md` OV-10, OV-12, OV-22: the committed schema is the contract.
//!
//! Regenerates every document schema with the pinned settings and compares it byte
//! for byte with `schemas/`, saying whether a difference is one of shape (OV-12). `EZSDR_UPDATE_SCHEMAS=1` rewrites the files from
//! inside this test; there is no build script and no `xtask`.

use std::path::PathBuf;

use ezsdr_kernel::contract::{Port, PortRef};
use ezsdr_kernel::schema::{check_committed, document_schemas};

fn schemas_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas")
}

#[test]
fn ov_22_schema_freeze() {
    let update = std::env::var("EZSDR_UPDATE_SCHEMAS").is_ok();
    let problems = ezsdr_kernel::schema::check_committed(&schemas_dir(), &document_schemas(), update, ezsdr_kernel::schema::FROZEN);
    assert!(
        problems.is_empty(),
        "OV-10: the committed schema is the contract. Re-run with EZSDR_UPDATE_SCHEMAS=1 and, from the v4.0 release on, add a SCHEMA_CHANGELOG.md entry (OV-12).\n{}",
        problems.join("\n")
    );
}

#[test]
fn ov_12_a_frozen_schema_keeps_its_shape_under_update() {
    use std::collections::BTreeMap;
    let dir = std::env::temp_dir().join(format!("ezsdr-freeze-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let doc = |kind: &str, text: &str| BTreeMap::from([("doc", serde_json::json!({ "type": kind, "description": text }))]);
    let agrees = |schemas: &BTreeMap<_, _>| check_committed(&dir, schemas, false, true).is_empty();
    assert!(check_committed(&dir, &doc("string", "a"), true, true).is_empty(), "a new document is written after the freeze too");
    assert!(agrees(&doc("string", "a")));
    assert!(check_committed(&dir, &doc("string", "b"), true, true).is_empty(), "a description may be corrected");
    assert!(agrees(&doc("string", "b")));
    let refused = check_committed(&dir, &doc("integer", "b"), true, true);
    assert!(refused.len() == 1 && refused[0].contains("new version (OV-12, OV-12b)"), "{refused:?}");
    assert!(agrees(&doc("string", "b")), "the refused change left the committed file as it was");
    assert!(!agrees(&doc("integer", "b")), "a difference is reported");
    assert!(!check_committed(&dir, &BTreeMap::new(), true, true).is_empty(), "after the freeze an update reports a dropped or renamed document too");
    assert!(!agrees(&BTreeMap::new()), "a file no document generates is reported");
    assert!(check_committed(&dir, &doc("integer", "b"), true, false).is_empty(), "before the freeze the shape is rewritten");
    assert!(agrees(&doc("integer", "b")));
    std::fs::remove_file(dir.join("doc.v1.json")).unwrap();
    assert!(!agrees(&doc("integer", "b")), "a missing file is reported");
    std::fs::write(dir.join("doc.v1.json"), [0xff]).unwrap();
    assert!(std::panic::catch_unwind(|| check_committed(&dir, &doc("integer", "b"), true, true)).is_err(), "an unreadable file is not taken for an absent one");
    assert_eq!(std::fs::read(dir.join("doc.v1.json")).unwrap(), [0xff], "nor overwritten");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn ov_12_a_description_or_title_is_not_the_shape() {
    use ezsdr_kernel::schema::drift;
    let schema = serde_json::json!({
        "title": "Doc",
        "description": "A document.",
        "type": "object",
        "properties": {
            "description": { "type": "string", "description": "A member named so." },
            "title": { "type": "string", "default": "x" }
        },
        "$defs": { "Inner": { "title": "Inner", "type": "object",
            "default": { "description": "data, not an annotation" } } },
        "oneOf": [{ "description": "A variant.", "required": ["title"] }]
    });
    let render = ezsdr_kernel::schema::render;
    let edited = |edit: fn(&mut serde_json::Value)| {
        let mut changed = schema.clone();
        edit(&mut changed);
        drift(&render(&schema), &render(&changed))
    };
    assert_eq!(drift(&render(&schema), &render(&schema)), None);
    let annotation = Some("in a description or title only");
    assert_eq!(edited(|s| s["description"] = "Corrected.".into()), annotation);
    assert_eq!(edited(|s| s["title"] = "Renamed".into()), annotation);
    assert_eq!(edited(|s| s["properties"]["description"]["description"] = "Fixed.".into()), annotation);
    assert_eq!(edited(|s| s["$defs"]["Inner"]["title"] = "Other".into()), annotation);
    assert_eq!(edited(|s| s["oneOf"][0]["description"] = "Fixed.".into()), annotation);
    let shape = Some("in shape, which from the v4.0 release is a new version (OV-12)");
    assert_eq!(
        edited(|s| {
            s["properties"].as_object_mut().unwrap().remove("description");
        }),
        shape,
        "a property named `description` is shape"
    );
    assert_eq!(edited(|s| s["properties"]["title"]["default"] = "y".into()), shape);
    assert_eq!(edited(|s| s["$defs"]["Inner"]["default"]["description"] = "other data".into()), shape, "a default's member named `description` is data");
    assert_eq!(drift("not json", &render(&schema)), shape);
}

#[test]
fn ov_10_every_document_has_a_schema() {
    // A spot check that the list did not silently shrink: the three types the audit
    // singles out, plus the Manifest envelope.
    let schemas = document_schemas();
    for name in ["time_point", "continuity_map", "resource", "manifest", "action"] {
        assert!(schemas.contains_key(name), "{name} has no committed schema (OV-10)");
    }
    assert!(schemas.len() >= 40, "the document list shrank to {}", schemas.len());
}

#[test]
fn x8_in_process_types_have_no_schema() {
    // SampleBlock, BufferRef and the link handles are in-process only by X8; a
    // SampleBlock schema would invite someone to serialise the real-time path.
    let schemas = document_schemas();
    for name in ["sample_block", "buffer_ref", "event_record", "time_authority"] {
        assert!(!schemas.contains_key(name), "{name} must have no schema (X8)");
    }
}

#[test]
fn sc_01_port_shapes_are_pinned_by_the_schema_freeze() {
    fn properties<T: schemars::JsonSchema>() -> std::collections::BTreeSet<String> {
        let schema = serde_json::to_value(ezsdr_kernel::schema::generator().into_root_schema_for::<T>()).expect("generated schema is JSON");
        schema["properties"].as_object().expect("the document is an object").keys().cloned().collect()
    }

    assert_eq!(properties::<Port>(), ["contract", "direction", "name"].into_iter().map(str::to_owned).collect());
    assert_eq!(properties::<PortRef>(), ["component", "port"].into_iter().map(str::to_owned).collect());
}
