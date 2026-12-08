//! The Kernel rig of stage E's generated waveforms (RS-44b, RS-44d): a Spec with one Provider and one Executor, a Module-origin submitter, and the bursts it submits.

use std::collections::BTreeMap;
use std::sync::Arc;

use ezsdr_kernel::coordinator::Assembly;
use ezsdr_kernel::event::{Action, WaveformRef};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::manifest::ArtifactRef;
use ezsdr_kernel::module_api::{GeneratedWaveform, Pacing};
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::time::{AbsoluteDeadline, ClockRegistry, TimePoint};

use super::{FakeHostClock, SimAuthority, mref, ns, run_checks, run_kinds, run_registry};

/// A Rig: the Simulation Authority's root clock and an Assembly with the fixture registries.
pub struct Rig {
    pub root: ClockDomainId,
    pub assembly: Assembly,
}

pub fn rig() -> Rig {
    let clocks = Arc::new(ClockRegistry::new());
    let (authority, root) = SimAuthority::new(&clocks, mref("ezsdr.test.provider"), Pacing::FreeRunning);
    let mut assembly = Assembly::new(Box::new(authority), clocks);
    assembly.registry = run_registry();
    assembly.checks = run_checks(false);
    assembly.kinds = run_kinds();
    assembly.host_clock = Arc::new(FakeHostClock::new());
    Rig { root, assembly }
}

pub fn docs(mode: &str, second_provider: bool) -> (serde_json::Value, serde_json::Value) {
    let mut component = super::recorder_component(super::cf32());
    component.id = Ident::parse("c1").unwrap();
    component.implementation.id = "c1".to_owned();
    let module = serde_json::json!({ "id": "ezsdr.test.provider", "version": { "major": 1, "minor": 0, "patch": 0 } });
    let resource = serde_json::json!({ "kind": "test.device", "requires": { "test.count": { "kind": "eq", "value": 2 } } });
    let mut spec = serde_json::json!({
        "version": 1,
        "requirements": { "vocabularies": [{ "id": "test", "major": 1 }] },
        "resources": { "radio": resource },
        "graph": { "components": { "c1": component } },
        "policies": { "generated_waveforms": mode },
    });
    let mut profile = serde_json::json!({
        "version": 1,
        "bindings": {
            "radio": { "module": module },
            "exec": { "module": { "id": "ezsdr.test.executor", "version": { "major": 1, "minor": 0, "patch": 0 } } },
        },
        "authority": "radio",
        "placements": { "islands": [{ "id": { "node": 0, "local": 0 }, "executor": "exec", "components": [{ "component": "c1", "memory_domain": { "node": 0, "local": 0 } }] }] },
    });
    if second_provider {
        spec["resources"]["radio2"] = resource;
        // Two Providers need two descriptions: the selector tells the bindings apart (KC-4).
        profile["bindings"]["radio"]["selector"] = serde_json::json!({ "slot": "a" });
        profile["bindings"]["radio2"] = serde_json::json!({ "module": module, "selector": { "slot": "b" } });
    }
    (spec, profile)
}

pub fn tx_burst(root: ClockDomainId, target: &str, at: i64, waveform: WaveformRef) -> Action {
    Action::TxBurst {
        target: super::target(target),
        waveform,
        repeat: false,
        at: AbsoluteDeadline::new(TimePoint::new(root, at)),
        requested_at: None,
        late_policy: ezsdr_kernel::stream::LatePolicy::SendAsapAndFlag,
        metadata: BTreeMap::new(),
    }
}

pub fn input_ref() -> (Vec<u8>, ArtifactRef) {
    let bytes = vec![0u8; 80];
    let hash = ContentHash::of_bytes(&bytes);
    (bytes.clone(), ezsdr_kernel::manifest::ingest_input(Ident::parse("waveform").unwrap(), ns("ezsdr.input"), format!("mem:{hash}"), &bytes))
}

pub fn wave(bytes: usize, fill: u8) -> GeneratedWaveform {
    GeneratedWaveform::new(vec![fill; bytes])
}
