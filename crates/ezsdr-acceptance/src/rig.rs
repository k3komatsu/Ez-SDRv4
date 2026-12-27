//! Real Module assembly and artifact helpers for the acceptance tests.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ezsdr_kernel::coordinator::Assembly;
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::manifest::{ArtifactRef, Manifest};
use ezsdr_kernel::module_api::{ModuleRef, Version};
use serde_json::{Value as JsonValue, json};

/// A test-specific temporary capture directory that is removed on drop.
pub struct TempDir(pub PathBuf);

impl TempDir {
    /// Creates a unique capture directory under the host temporary directory.
    pub fn new(test: &str) -> TempDir {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let safe: String = test.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect();
        let path = std::env::temp_dir().join(format!("ezsdr-acc-{}-{safe}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed),));
        fs::create_dir_all(&path).expect("create capture directory");
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The layout every binding of the rig declares, with a UBX in slot A and slot B for
/// `x3xx` and two channels per direction for `ideal` (design 33 D5).
fn layout(profile: &str, selector: JsonValue) -> JsonValue {
    crate::layout::binding_selector(profile, selector)
}

/// A profile document: `x3xx` 0.1.0, or `ideal` 2.0.0 (design 33 D5).
fn profile_json(name: &str) -> JsonValue {
    let version = if name == "x3xx" { json!({ "major": 0, "minor": 1, "patch": 0 }) } else { json!({ "major": 2, "minor": 0, "patch": 0 }) };
    json!({ "name": name, "version": version })
}

/// Builds the portable BindingProfile used by Spec Runs.
pub fn spec_profile(profile: &str, selector: JsonValue, dir: &Path, environment: JsonValue) -> JsonValue {
    profile_document(profile, selector, dir, environment, false)
}

/// Builds the BindingProfile used by Sessions, with a feeder link on the recorder.
pub fn session_profile(profile: &str, selector: JsonValue, dir: &Path, environment: JsonValue) -> JsonValue {
    profile_document(profile, selector, dir, environment, true)
}

/// The `ezsdr.time` section every acceptance profile carries, under the caller's own
/// sections. A 2 s start lead is MR-11's floor for an `x3xx` profile.
fn env_section(extra: JsonValue) -> serde_json::Map<String, JsonValue> {
    let mut env = serde_json::Map::new();
    env.insert("ezsdr.time".to_owned(), json!({ "class": "simulation", "start_lead_ns": 2_000_000_000u64 }));
    if let Some(extra) = extra.as_object() {
        env.extend(extra.clone());
    }
    env
}

/// The capture Sink's binding, fed from `component`'s receive port when a Session
/// profile is one and left unfed for a Spec Run, which declares its feed in `outputs[]`.
fn recorder(dir: &Path, component: Option<&str>) -> JsonValue {
    let mut recorder = json!({
        "module": { "id": "ezsdr.sink.capture", "version": { "major": 1, "minor": 2, "patch": 0 } },
        "selector": { "dir": dir.to_string_lossy() }
    });
    if let Some(component) = component {
        recorder["feed"] = crate::experiments::rx_feed(component, 0);
    }
    recorder
}

fn profile_document(profile: &str, selector: JsonValue, dir: &Path, environment: JsonValue, session: bool) -> JsonValue {
    json!({
        "version": 1,
        "bindings": {
            "radio": {
                "module": { "id": "ezsdr.radio.mock", "version": { "major": 2, "minor": 0, "patch": 0 } },
                "selector": layout(profile, selector),
                "profile": profile_json(profile)
            },
            "rec": recorder(dir, session.then_some("radio")),
            "sim": {
                "module": { "id": "ezsdr.sim-engine", "version": { "major": 1, "minor": 0, "patch": 0 } },
                "selector": {}
            }
        },
        "authority": "sim",
        "placements": {
            "links": [{
                "link": link_module(),
                "from": { "component": "radio", "port": "rx0" },
                "to": { "component": "rec", "port": "in" }
            }]
        },
        "environment": env_section(environment)
    })
}

/// Builds the BindingProfile of [`crate::experiments::link`]: one simulated radio per
/// resource (device ids `dev_tx` and `dev_rx`, whatever the resources are called), the
/// recorder on `rx`, and `environment` (with the rig's time section).
pub fn link_profile(profile: &str, tx: &str, rx: &str, rx_jitter: bool, dir: &Path, environment: JsonValue) -> JsonValue {
    link_document(profile, tx, rx, rx_jitter, dir, environment, false)
}

/// Builds the Session BindingProfile of two simulated radios `tx` and `rx`, with the
/// recorder fed from `rx`'s receive port.
pub fn link_session_profile(profile: &str, tx: &str, rx: &str, dir: &Path, environment: JsonValue) -> JsonValue {
    link_document(profile, tx, rx, false, dir, environment, true)
}

fn link_document(profile: &str, tx: &str, rx: &str, rx_jitter: bool, dir: &Path, environment: JsonValue, session: bool) -> JsonValue {
    let radio = |id: String, jitter: bool| {
        json!({
            "module": { "id": "ezsdr.radio.mock", "version": { "major": 2, "minor": 0, "patch": 0 } },
            "selector": layout(profile, json!({ "id": id, "block_len_jitter": jitter })),
            "profile": profile_json(profile)
        })
    };
    let mut bindings = serde_json::Map::new();
    bindings.insert(tx.to_owned(), radio("dev_tx".to_owned(), false));
    bindings.insert(rx.to_owned(), radio("dev_rx".to_owned(), rx_jitter));
    bindings.insert("rec".to_owned(), recorder(dir, session.then_some(rx)));
    bindings.insert(
        "sim".to_owned(),
        json!({
            "module": { "id": "ezsdr.sim-engine", "version": { "major": 1, "minor": 0, "patch": 0 } },
            "selector": {}
        }),
    );
    json!({
        "version": 1,
        "bindings": bindings,
        "authority": "sim",
        "placements": {
        "links": [{ "link": link_module(), "from": { "component": rx, "port": "rx0" }, "to": { "component": "rec", "port": "in" } }]
        },
        "environment": env_section(environment)
    })
}

/// Builds the BindingProfile of [`crate::experiments::ping_pong`]: one simulated radio per
/// resource (device ids `dev_<name>`), the recorder on `pinger`'s receive port, the native
/// Executor `exec` running the Island that holds `responder`, and `environment` (with the
/// rig's time section). `jitter` turns on the responder radio's block-length jitter.
pub fn ping_pong_profile(profile: &str, pinger: &str, responder_radio: &str, jitter: bool, dir: &Path, environment: JsonValue) -> JsonValue {
    let radio = |id: String, jitter: bool| {
        json!({
            "module": { "id": "ezsdr.radio.mock", "version": { "major": 2, "minor": 0, "patch": 0 } },
            "selector": layout(profile, json!({ "id": id, "block_len_jitter": jitter })),
            "profile": profile_json(profile)
        })
    };
    let mut bindings = serde_json::Map::new();
    bindings.insert(pinger.to_owned(), radio(format!("dev_{pinger}"), false));
    bindings.insert(responder_radio.to_owned(), radio(format!("dev_{responder_radio}"), jitter));
    bindings.insert("rec".to_owned(), recorder(dir, None));
    bindings.insert(
        "exec".to_owned(),
        json!({
            "module": { "id": "ezsdr.exec.native", "version": { "major": 1, "minor": 0, "patch": 0 } },
            "selector": {}
        }),
    );
    bindings.insert(
        "sim".to_owned(),
        json!({
            "module": { "id": "ezsdr.sim-engine", "version": { "major": 1, "minor": 0, "patch": 0 } },
            "selector": {}
        }),
    );
    json!({
        "version": 1,
        "bindings": bindings,
        "authority": "sim",
        "placements": {
            "islands": [{ "id": { "node": 0, "local": 0 }, "executor": "exec",
                          "components": [{ "component": "responder", "memory_domain": { "node": 0, "local": 0 } }] }],
            "links": [
                { "link": link_module(), "from": { "component": pinger, "port": "rx0" }, "to": { "component": "rec", "port": "in" } },
                { "link": link_module(), "from": { "component": responder_radio, "port": "rx0" }, "to": { "component": "responder", "port": "rx" } }
            ]
        },
        "environment": env_section(environment)
    })
}

/// Builds the real Modules named by a BindingProfile, with the server's catalogue (EA-7)
/// and the Phase 5 responder, the Beacon, the PDU chain's detector and Reactor and stage D2's reference producers handed to the native Executor.
pub fn assemble(profile_doc: &JsonValue, inputs: BTreeMap<ContentHash, Vec<u8>>) -> Assembly {
    assemble_with_stages(profile_doc, inputs, crate::lab::stages())
}

/// As [`assemble`], with `stages` for `sim.radios` in place of the example `lab` stages (EA-7, CH-13).
pub fn assemble_with_stages(profile_doc: &JsonValue, inputs: BTreeMap<ContentHash, Vec<u8>>, stages: Vec<ezsdr_sim::stage::StageImpl>) -> Assembly {
    let mut implementations = vec![crate::responder::implementation(), crate::beacon::implementation(), crate::generator::implementation()];
    implementations.extend(crate::pdu_chain::implementations());
    implementations.extend(crate::stream_clock::implementations());
    ezsdr_server::assemble(profile_doc, inputs, implementations, None, None, None, stages).expect("valid acceptance BindingProfile")
}

/// Builds the BindingProfile of one USRP (`ezsdr.radio.uhd`, profile `x3xx`, device
/// id `usrp`) that is also the Authority, cabled (HardwareInLoop), with the recorder on its
/// receive port and `environment` beside the time section (Phase 7, VE-5).
pub fn uhd_profile(dir: &Path, session: bool, environment: JsonValue) -> JsonValue {
    let mut env = serde_json::Map::new();
    env.insert("ezsdr.time".to_owned(), json!({ "class": "hardware_in_loop", "start_lead_ns": 2_000_000_000u64 }));
    env.insert("ezsdr.rf_path".to_owned(), json!({ "path": "cabled" }));
    if let Some(extra) = environment.as_object() {
        env.extend(extra.clone());
    }
    json!({
        "version": 1,
        "bindings": {
            "radio": {
                "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
                "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
                "selector": {
                    "args": ["addr=192.0.2.1"], "id": "usrp",
                    "rx": ["0:A:ubx:0", "0:B:ubx:0"],
                    "tx": ["0:A:ubx:0", "0:B:ubx:0"]
                }
            },
            "rec": recorder(dir, session.then_some("radio"))
        },
        "authority": "radio",
        "placements": {
            "links": [{
                "link": link_module(),
                "from": { "component": "radio", "port": "rx0" },
                "to": { "component": "rec", "port": "in" }
            }]
        },
        "environment": env
    })
}

/// Builds a UHD profile's Modules with the server's catalogue, its device being
/// `device` (a `FakeDevice` in these tests; GZ-9).
pub fn assemble_on(profile_doc: &JsonValue, inputs: BTreeMap<ContentHash, Vec<u8>>, device: Arc<dyn ezsdr_radio_uhd::Device>) -> Assembly {
    let open: ezsdr_server::OpenDevice = Arc::new(move |_: &str| Ok(device.clone()));
    ezsdr_server::assemble(profile_doc, inputs, Vec::new(), Some(&open), None, None, Vec::new()).expect("valid acceptance BindingProfile")
}

/// Removes run-unique fields from a Manifest for deterministic comparisons.
pub fn determinism_projection(manifest: &Manifest) -> JsonValue {
    fn strip_utc(value: &mut JsonValue) {
        match value {
            JsonValue::Object(object) => {
                object.remove("host_utc_nanos");
                for value in object.values_mut() {
                    strip_utc(value);
                }
            }
            JsonValue::Array(values) => values.iter_mut().for_each(strip_utc),
            _ => {}
        }
    }
    let mut value = serde_json::to_value(manifest).expect("Manifest serializes");
    if let Some(object) = value.as_object_mut() {
        object.remove("hash");
    }
    if let Some(run) = value.get_mut("run").and_then(JsonValue::as_object_mut) {
        run.remove("id");
    }
    // `artifacts` is `{output: [ArtifactRef]}` (RS-38).
    if let Some(outputs) = value.get_mut("artifacts").and_then(JsonValue::as_object_mut) {
        for artifact in outputs.values_mut().filter_map(JsonValue::as_array_mut).flatten() {
            if let Some(object) = artifact.as_object_mut() {
                object.remove("uri");
            }
        }
    }
    // A `sink.CAPTURE_WRITTEN` event carries its artifact, and so its Run-unique URI
    // (Phase 6, VD-1).
    if let Some(events) = value.pointer_mut("/events/delivered").and_then(JsonValue::as_array_mut) {
        for event in events {
            if let Some(object) = event.pointer_mut("/payload/artifact").and_then(JsonValue::as_object_mut) {
                object.remove("uri");
            }
        }
    }
    strip_utc(&mut value);
    value
}

/// Reads interleaved little-endian cf32 samples from a capture artifact.
pub fn read_capture(artifact: &ArtifactRef, channels: usize) -> Vec<Vec<(f32, f32)>> {
    assert!(channels > 0, "a capture needs at least one channel");
    assert_eq!(artifact.contract.as_ref().map(|c| c.as_str()), Some("ezsdr.stream.cf32"), "this helper reads cf32");
    let path = artifact.uri.strip_prefix("file://").expect("capture URI is a file URI");
    let bytes = fs::read(path).expect("read capture file");
    let frame_bytes = channels.checked_mul(8).expect("capture frame size fits");
    assert_eq!(bytes.len() % frame_bytes, 0, "capture ends on a complete frame");
    let mut output = vec![Vec::with_capacity(bytes.len() / frame_bytes); channels];
    for frame in bytes.chunks_exact(frame_bytes) {
        for (channel, samples) in output.iter_mut().enumerate() {
            let offset = channel * 8;
            samples.push((f32::from_le_bytes(frame[offset..offset + 4].try_into().expect("real sample")), f32::from_le_bytes(frame[offset + 4..offset + 8].try_into().expect("imaginary sample"))));
        }
    }
    output
}

fn link_module() -> ModuleRef {
    ModuleRef { id: ezsdr_link_host::descriptor().id, version: Version::new(1, 0, 0) }
}
