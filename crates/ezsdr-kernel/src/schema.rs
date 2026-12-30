//! JSON Schema generation for every document type — `design/00-documents-and-crates.md` §2
//! (rules `OV-10`…`OV-13`).
//!
//! Rust types are the authoring source; the generated schema is committed under
//! `schemas/<name>.v<version>.json` and **is the contract**: non-Rust consumers read
//! it, and `schema_freeze` fails the build when regeneration does not reproduce it
//! byte for byte (OV-10).
//!
//! Is generating the schema still "schema-first" in the Vision's sense? Vision §10's
//! rule is that nothing is defined only as a Rust type and re-described by hand.
//! Nothing here is re-described by hand: the schema is generated, committed,
//! reviewed and is the artefact every other language reads.
//!
//! In-process types have no schema by design: `SampleBlock`, `BufferRef`, memory
//! pools and their handles, link handles, `EventSink`, `ActionReceiver`, every trait
//! object and `TimeAuthority` (X8).

use std::collections::BTreeMap;

use schemars::{JsonSchema, SchemaGenerator, generate::SchemaSettings};

#[cfg(feature = "testing")]
mod freeze;
#[cfg(feature = "testing")]
pub use freeze::{FROZEN, check_committed};

/// The pinned generator settings. Changing them is a deliberate change whose schema
/// diff is reviewed and whose `schema_freeze` failure is the gate (OV-11).
pub fn generator() -> SchemaGenerator {
    SchemaSettings::draft2020_12().into_generator()
}

fn schema_of<T: JsonSchema>() -> serde_json::Value {
    serde_json::to_value(generator().into_root_schema_for::<T>()).expect("a generated schema is JSON")
}

/// Inserts one entry per document type. Only the inserts are generated: the function
/// is declared below, because `kernel_surface` does not read macro bodies and a public
/// item inside one is invisible to the allow-list that is the Kernel's own review
/// checklist (OV-23).
macro_rules! document_inserts {
    ($out:ident, $($name:literal => $t:ty),* $(,)?) => {
        $( $out.insert($name, schema_of::<$t>()); )*
    };
}

/// Every document type that has a committed schema, by file stem.
///
/// Serialisation conventions, so that non-Rust consumers get discriminators:
/// data-carrying enums use an internal tag, unit-only enums serialise as
/// `snake_case` strings, and namespaced opaque sections are `serde_json::Value`
/// with `additionalProperties: true` (OV-13).
///
/// Rule: OV-10, OV-13.
pub fn document_schemas() -> BTreeMap<&'static str, serde_json::Value> {
    let mut out = BTreeMap::new();
    document_inserts! {
        out,
    // Shared time definitions (TM-19).
    "clock_domain"          => crate::time::ClockDomain,
    "clock_relation"        => crate::time::ClockRelation,
    "time_point"            => crate::time::TimePoint,
    "duration"              => crate::time::Duration,
    "relative_budget"       => crate::time::RelativeBudget,
    "absolute_deadline"     => crate::time::AbsoluteDeadline,
    "sample_clock_record"   => crate::time::SampleClockRecord,
    // Stream Contract records (S18).
    "data_contract"         => crate::contract::DataContract,
    "data_link_decl"        => crate::stream::DataLinkDecl,
    "continuity_map"        => crate::stream::ContinuityMap,
    "gap"                   => crate::stream::Gap,
    "burst_record"          => crate::stream::BurstRecord,
    // Spec and binding (SB-9, SB-21).
    "experiment_spec"       => crate::spec::ExperimentSpec,
    "session_spec"          => crate::session::SessionSpec,
    "binding_profile"       => crate::binding::BindingProfile,
    "admission_result"      => crate::binding::AdmissionResult,
    "violation"             => crate::binding::Violation,
    "coercion"              => crate::spec::Coercion,
    "execution_plan"        => crate::plan::ExecutionPlan,
    "fragment"              => crate::plan::Fragment,
    "prepare_report"        => crate::plan::PrepareReport,
    "coerce_report"         => crate::module_api::CoerceReport,
    "requested"             => crate::module_api::Requested,
    // Module API (MA-46).
    "module_descriptor"     => crate::module_api::ModuleDescriptor,
    "vocabulary_descriptor" => crate::module_api::VocabularyDescriptor,
    "provider_instance"     => crate::module_api::ProviderInstance,
    "resource"              => crate::module_api::Resource,
    "executor_descriptor"   => crate::module_api::ExecutorDescriptor,
    "sink_descriptor"       => crate::module_api::SinkDescriptor,
    "link_descriptor"       => crate::module_api::LinkDescriptor,
    "authority_descriptor"  => crate::module_api::AuthorityDescriptor,
    "component_descriptor"  => crate::module_api::ComponentDescriptor,
    "island_decl"           => crate::module_api::IslandDecl,
    "execution_class"       => crate::module_api::ExecutionClass,
    "fidelity"              => crate::module_api::Fidelity,
    "module_error"          => crate::module_api::ModuleError,
    "stop_mode"             => crate::module_api::StopMode,
    "step_outcome"          => crate::module_api::StepOutcome,
    "stop_outcome"          => crate::module_api::StopOutcome,
    "dispatched"            => crate::module_api::Dispatched,
    // Run, Session and Manifest (RS-49, RS-38).
    "action"                => crate::event::Action,
    "action_template"       => crate::event::ActionTemplate,
    "event"                 => crate::event::Event,
    "component_deadline_miss_payload" => crate::event::ComponentDeadlineMissPayload,
    "component_action_refused_payload" => crate::event::ComponentActionRefusedPayload,
    "log_entry"             => crate::session::LogEntry,
    "policy"                => crate::policy::Policy,
    "stop_cause"            => crate::run::StopCause,
    "artifact_ref"          => crate::manifest::ArtifactRef,
    "content_hash"          => crate::hash::ContentHash,
    "manifest"              => crate::manifest::Manifest,
    }
    out
}

/// Refuses a document whose JSON has another type somewhere than `T`'s schema gives there. `serde` alone reads a list as a struct's members in order
/// and `{"stop": null}` as the word `stop`, which the schema, the contract, refuses. Run it on a document `T` has been read from: it checks types,
/// fixed words and the members' schemas, and leaves the rest to `T`.
///
/// Rule: OV-10, SB-9.
pub(crate) fn check_types<T: JsonSchema>(schema: &std::sync::OnceLock<serde_json::Value>, doc: &serde_json::Value) -> Result<(), crate::spec::SpecError> {
    let root = schema.get_or_init(schema_of::<T>);
    match misfit(root, root, doc, "") {
        None => Ok(()),
        Some((at, wanted)) => Err(crate::spec::SpecError::Structural { reason: format!("OV-10: {at} is not {wanted}, which the schema asks for") }),
    }
}

/// The place in `value` and the type wanted there, where `value` does not fit `schema`.
fn misfit(root: &serde_json::Value, schema: &serde_json::Value, value: &serde_json::Value, at: &str) -> Option<(String, String)> {
    use serde_json::Value;
    let Value::Object(schema) = schema else {
        return (schema == &Value::Bool(false)).then(|| (at.to_owned(), "absent".to_owned()));
    };
    if let Some(name) = schema.get("$ref").and_then(Value::as_str) {
        let target = root.pointer(name.trim_start_matches('#')).expect("a generated schema refers within itself");
        if let Some(found) = misfit(root, target, value, at) {
            return Some(found);
        }
    }
    if let Some(wanted) = schema.get("type") {
        let is = |name: &Value| match name.as_str() {
            Some("null") => value.is_null(),
            Some("boolean") => value.is_boolean(),
            Some("integer" | "number") => value.is_number(),
            Some("string") => value.is_string(),
            Some("array") => value.is_array(),
            _ => value.is_object(),
        };
        if !wanted.as_array().map_or_else(|| is(wanted), |names| names.iter().any(is)) {
            return Some((at.to_owned(), format!("of type {wanted}")));
        }
    }
    if let Some(wanted) = schema.get("const").filter(|wanted| *wanted != value) {
        return Some((at.to_owned(), wanted.to_string()));
    }
    for alternatives in ["anyOf", "oneOf"].iter().filter_map(|name| schema.get(*name)?.as_array()) {
        let found: Option<Vec<_>> = alternatives.iter().map(|schema| misfit(root, schema, value, at)).collect();
        // Every alternative refuses it. One refused for its type says more than one that knows no such member, and that one more than one whose fixed word differs; then the one that read furthest, the first of equals.
        let says = |(at, wanted): &(String, String)| (if wanted.starts_with("of type") { 2 } else { u8::from(wanted == "absent") }, at.matches('/').count());
        if let Some(found) = found.and_then(|found| found.into_iter().rev().max_by_key(says)) {
            return Some(found);
        }
    }
    match value {
        Value::Object(members) => members.iter().find_map(|(name, value)| {
            let schema = schema.get("properties").and_then(|known| known.get(name)).or_else(|| schema.get("additionalProperties"))?;
            misfit(root, schema, value, &format!("{at}/{name}"))
        }),
        Value::Array(items) => {
            let schema = schema.get("items")?;
            items.iter().enumerate().find_map(|(i, value)| misfit(root, schema, value, &format!("{at}/{i}")))
        }
        _ => None,
    }
}

/// The committed form of a schema: pretty-printed JSON with a trailing newline, so
/// that a diff is readable and `schema_freeze`'s byte comparison is stable (OV-10).
pub fn render(schema: &serde_json::Value) -> String {
    let mut s = serde_json::to_string_pretty(schema).expect("a schema is JSON");
    s.push('\n');
    s
}

/// How a committed schema differs from the regenerated one, or `None` when they are
/// byte-identical (OV-10). A difference only in `description` or `title` is not a
/// change of shape, so from the v4.0 release it is a correction of the committed file rather
/// than a new version (OV-12).
pub fn drift(committed: &str, rendered: &str) -> Option<&'static str> {
    if committed == rendered {
        return None;
    }
    let shape = |text: &str| {
        let mut schema = serde_json::from_str::<serde_json::Value>(text).ok()?;
        strip_annotations(&mut schema);
        Some(schema)
    };
    match (shape(committed), shape(rendered)) {
        (Some(a), Some(b)) if a == b => Some("in a description or title only"),
        _ => Some("in shape, which from the v4.0 release is a new version (OV-12)"),
    }
}

/// Removes every `description` and `title` keyword, and nothing a schema's data
/// names so: a property called `description` and a default holding one stay.
fn strip_annotations(schema: &mut serde_json::Value) {
    match schema {
        serde_json::Value::Object(map) => {
            map.remove("description");
            map.remove("title");
            for (keyword, value) in map.iter_mut() {
                match keyword.as_str() {
                    "default" | "const" | "enum" | "examples" => {}
                    "properties" | "patternProperties" | "$defs" => {
                        if let serde_json::Value::Object(named) = value {
                            named.values_mut().for_each(strip_annotations);
                        }
                    }
                    _ => strip_annotations(value),
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(strip_annotations),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ov_10_the_alternative_with_the_documents_own_word_is_judged() {
        // `b` takes a list where `a` takes an object: a list under the word `a` fits neither.
        let of = |word: &str, x: &str| json!({ "type": "object", "properties": { "kind": { "const": word }, "x": { "type": x } }, "additionalProperties": false });
        let schema = json!({ "oneOf": [of("a", "object"), of("b", "array")] });
        let at = |doc: serde_json::Value| misfit(&schema, &schema, &doc, "").map(|(at, _)| at);
        assert_eq!(at(json!({ "kind": "a", "x": {} })), None);
        assert_eq!(at(json!({ "kind": "b", "x": [] })), None);
        assert_eq!(at(json!({ "kind": "a", "x": [] })).as_deref(), Some("/x"));
        // `kind` sorts after `c`, which only the second alternative knows.
        let schema = json!({ "oneOf": [of("a", "object"), { "type": "object", "properties": { "kind": { "const": "b" }, "c": { "type": "object" } }, "additionalProperties": false }] });
        assert_eq!(misfit(&schema, &schema, &json!({ "kind": "b", "c": [] }), ""), Some(("/c".to_owned(), "of type \"object\"".to_owned())));
        assert_eq!(at(json!({ "kind": "b", "y": 1 })).as_deref(), Some("/y"));
        assert_eq!(at(json!({ "kind": "c", "x": {} })).as_deref(), Some("/kind"));
    }
}
