//! The fixtures `tests/fake.rs` and `tests/hardware.rs` share: a Run assembled as the
//! server's catalogue assembles one, on any `Device` (spec 18 §6, UR-34).
#![allow(dead_code, unused_imports)]

use ezsdr_kernel::session::InitialRequests;
use ezsdr_kernel::spec::Scalar;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration as Wall, Instant};

use ezsdr_kernel::binding::{AdmissionCheckRegistry, Binding, BindingProfile};
use ezsdr_kernel::contract::ContractRegistry;
use ezsdr_kernel::coordinator::{Assembly, RunHandleError};
use ezsdr_kernel::event::{Action, ActionId, Event, EventCollector, EventKind, EventSource, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::{ClockDomainId, ResourceId, RunId};
use ezsdr_kernel::manifest::{ArtifactRef, InputRef, Manifest};
use ezsdr_kernel::module_api::{ActionReceiver, ActionSubmitter, AttachedPort, Authority, Endpoint, ExecutionClass, Link, ModuleErrorKind, ModuleRegistry, PrepareContext, Provider, Role, Sink};
use ezsdr_kernel::plan::Fragment;
use ezsdr_kernel::policy::{EventKindRegistry, Policy};
use ezsdr_kernel::run::{RunState, Stage, StopCause, Termination};
use ezsdr_kernel::session::{Outcome, SessionAction};
use ezsdr_kernel::spec::{Constraint, Ident, Key, Namespace, Value};
use ezsdr_kernel::stream::{BurstEnd, BurstRecord, DataLinkDecl, GapCause};
use ezsdr_kernel::time::{ClockRegistry, Duration, RelativeBudget, TimePoint};
use ezsdr_radio::payloads::{RxOverflowCause, RxOverflowPayload, TimeErrorOutcome, TimeErrorPayload};
use ezsdr_radio_uhd::{Device, DeviceAuthority, FakeConfig, FakeDevice, FakeFault, TxCode, UhdRadio};
use serde_json::{Value as Json, json};

// ------------------------------------------------ the per-test wall watchdog (R05)

mod watchdog;
pub use watchdog::infra::{creation_limit, infra, rig_delay, timing};
pub use watchdog::watch;
/// A cf32 sample for the analysis helpers (#74 S3b): the device boundary carries `Iq` (sc16 codes), the analysis works on cf32.
pub type Cf32 = [f32; 2];

pub mod bench1115;
pub mod bundle;
pub mod bundle_tx;
pub mod c7;
pub mod c7_cells;
pub mod c7_rf;
pub mod c7_storm;
pub mod c7_verdict;
pub mod d9;
pub mod e3;
pub mod iii;
pub mod measurement;
pub mod mt3;
pub mod mt3_cascade;
pub mod mt3_tail;
pub mod mt3_two;
pub mod n47;
pub mod n47s5;
pub mod n74smoke;
pub mod observations;
pub mod pps;
pub mod probe_device;
pub mod raw;
pub mod replay_run;
pub mod replay_smoke;
pub mod rig;
pub mod run;
pub mod rx_replay;
pub mod s4bench;
pub mod s9bench;
pub mod sc16;
pub mod set_time;
pub mod tone;
pub mod two;
pub mod txp_b3;
pub mod v40;
pub use run::{Declared, Expect, Run, capture_markers};

// ---------------------------------------------------------------- fixtures

pub const MCR: i64 = 200_000_000;
pub const ARGS: &str = "type=fake-rig";
pub const SAFE_TX_HZ: std::ops::RangeInclusive<f64> = 999_500_000.0..=1_000_500_000.0;
/// The highest transmit sample rate a raw bench probe may use (owner, 2026-11-10; bench.md): 200 MS/s on the cabled loopback.
pub const SAFE_TX_MAX_RATE: f64 = 200e6;

pub fn ms(n: i64) -> i64 {
    n * MCR / 1_000
}

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> TempDir {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!("ezsdr-uhd-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn uhd_module() -> Json {
    json!({ "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } })
}

pub fn x3xx() -> Json {
    json!({ "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } })
}

/// The board of the device's first receive front end, which decides the bench's frequency
/// and the profile's front ends (UR-5, UR-9).
pub fn board_of(device: &dyn Device) -> ezsdr_radio::x3xx::Board {
    let name = device.front_end(ezsdr_radio_uhd::Dir::Rx, 0).unwrap_or_default();
    ezsdr_radio::x3xx::Board::of_front_end(&name).expect("the board of the device's first rx front end")
}

/// The `x3xx` layout of the device's front ends: each receive and transmit channel, in slot
/// order from slot A, whose front end is the board of slot A's kind (design 33 D5, UR-34:
/// UR-5 no longer refuses a mixed device, so a UBX in A and a CBX in B lays out slot A alone).
pub fn layout_of(device: &dyn Device) -> (Json, Json) {
    let first = board_of(device);
    let elements = |dir: ezsdr_radio_uhd::Dir| -> Json {
        let boards: Vec<&'static str> = (0..device.channels(dir).unwrap())
            .map_while(|chan| device.front_end(dir, chan).ok().and_then(|name| ezsdr_radio::x3xx::Board::of_front_end(&name)))
            .take_while(|board| *board == first)
            .map(|board| board.name())
            .collect();
        Json::Array(
            boards
                .iter()
                .enumerate()
                .map(|(index, board)| {
                    let slot = if index == 0 { "A" } else { "B" };
                    json!(format!("0:{slot}:{board}:0"))
                })
                .collect(),
        )
    };
    (elements(ezsdr_radio_uhd::Dir::Rx), elements(ezsdr_radio_uhd::Dir::Tx))
}

/// The keys `EZSDR_MEASUREMENT_SELECTOR` may carry (stage 3c-3a): the layout and the link speed.
pub const SELECTOR_KEYS: [&str; 3] = ["rx", "tx", "link_gbps"];

/// The selector `EZSDR_MEASUREMENT_SELECTOR` holds: a JSON object of `SELECTOR_KEYS` only. Whether the
/// layout fits the device is the Provider's to judge (UR-5, RM-28), not this function's.
pub fn parse_selector(text: &str) -> Result<Json, String> {
    let value: Json = serde_json::from_str(text).map_err(|error| format!("EZSDR_MEASUREMENT_SELECTOR is not JSON: {error}"))?;
    let object = value.as_object().ok_or("EZSDR_MEASUREMENT_SELECTOR must be a JSON object")?;
    if let Some(key) = object.keys().find(|key| !SELECTOR_KEYS.contains(&key.as_str())) {
        return Err(format!("EZSDR_MEASUREMENT_SELECTOR has the key `{key}`; it may carry only {SELECTOR_KEYS:?}"));
    }
    // A selector that names one direction's layout names both: the other would be inherited from the device, and the record's
    // transmitting channels would not be the ones the attenuator confirmation names.
    if object.contains_key("rx") != object.contains_key("tx") {
        return Err("EZSDR_MEASUREMENT_SELECTOR must give both `rx` and `tx`, or neither".to_owned());
    }
    // A layout that is not a list would be ignored by `effective_layout` (the device's own layout instead): refused here (Neon 8c-3 m2).
    if let Some(key) = ["rx", "tx"].into_iter().find(|key| object.get(*key).is_some_and(|value| !value.is_array())) {
        return Err(format!("EZSDR_MEASUREMENT_SELECTOR's `{key}` must be a list of layout entries"));
    }
    Ok(value)
}

thread_local! {
    static SELECTOR_OVERRIDE: std::cell::RefCell<Option<Json>> = const { std::cell::RefCell::new(None) };
}

/// The selector every `bench_profile` of this thread overlays, if one was installed.
pub fn selector_override() -> Option<Json> {
    SELECTOR_OVERRIDE.with(|cell| cell.borrow().clone())
}

/// Installs `selector` for this thread (`None` removes it); the hardware record installs the environment's once.
pub fn set_selector_override(selector: Option<Json>) {
    SELECTOR_OVERRIDE.with(|cell| *cell.borrow_mut() = selector);
}

/// Runs `body` with `selector` installed, and restores the override installed before it when it ends, also on a panic.
pub fn with_selector<T>(selector: Json, body: impl FnOnce() -> T) -> T {
    struct Restore {
        previous: Option<Json>,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            set_selector_override(self.previous.take());
        }
    }
    let restore = Restore { previous: selector_override() };
    set_selector_override(Some(selector));
    let _restore = restore;
    body()
}

#[cfg(test)]
mod selector_tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    #[test]
    fn with_selector_restores_the_previous_override_on_a_return_and_after_a_panic() {
        // The override is the thread's: the test installs, nests and unwinds on its own thread.
        let tail = json!({ "rx": ["0:A:ubx:0"], "tx": ["0:A:ubx:0"] });
        set_selector_override(Some(tail.clone()));
        with_selector(json!({ "rx": ["0:A:obx:0"], "tx": ["0:A:obx:0"] }), || ());
        assert_eq!(selector_override(), Some(tail.clone()), "the override installed before the group is restored");
        let panicked = catch_unwind(AssertUnwindSafe(|| with_selector(json!({}), || panic!("a group that panics"))));
        assert!(panicked.is_err(), "the panic reaches the caller");
        assert_eq!(selector_override(), Some(tail), "a panic restores the previous override too");
        set_selector_override(None);
        with_selector(json!({}), || ());
        assert_eq!(selector_override(), None, "no previous override leaves none");
    }
}

/// The layout elements the bench profile names: the installed selector's `rx` and `tx` where it has them, else the device's.
pub fn effective_layout(device: &dyn Device) -> (Json, Json) {
    let selector = selector_override();
    let named = |key: &str| selector.as_ref().and_then(|selector| selector.get(key)).filter(|value| value.is_array()).cloned();
    match (named("rx"), named("tx")) {
        (Some(rx), Some(tx)) => (rx, tx),
        (rx, tx) => {
            let (device_rx, device_tx) = layout_of(device);
            (rx.unwrap_or(device_rx), tx.unwrap_or(device_tx))
        }
    }
}

/// The default frequency of channel `chan`'s front end in `dir` (RM-5; a Basic/LF board's is 0 Hz), or the
/// device's first board's where the layout has no such channel.
pub fn channel_hz(device: &dyn Device, dir: ezsdr_radio_uhd::Dir, chan: usize) -> f64 {
    let (rx, tx) = effective_layout(device);
    let elements = if dir == ezsdr_radio_uhd::Dir::Rx { rx } else { tx };
    elements
        .get(chan)
        .and_then(Json::as_str)
        .and_then(|element| element.split(':').nth(2))
        .and_then(ezsdr_radio::x3xx::FrontEnd::parse)
        .map_or_else(|| board_of(device).default_frequency_hz(), ezsdr_radio::x3xx::FrontEnd::default_frequency_hz)
}

/// A fake of `x3xx`'s device, the bench's: an OBX in slot A and slot B empty, which
/// UHD reports as a second channel on its unknown board (`db_unknown.cpp`).
pub fn one_obx() -> FakeConfig {
    FakeConfig { front_ends: vec!["OBX", "Unknown (0xffff) - 0"], ..FakeConfig::default() }
}

/// A fake of `x3xx`'s device: a CBX-120 in slot A and slot B empty, which UHD
/// reports as a second channel on its unknown board (`db_unknown.cpp`).
pub fn one_cbx() -> FakeConfig {
    FakeConfig { front_ends: vec!["CBX-120", "Unknown (0xffff) - 0"], ..FakeConfig::default() }
}

/// The frequency the steps receive and transmit at: the default of the device's board
/// (UR-9), so a Session that sets none (B7) stays inside the RF envelope around it.
pub fn bench_hz(device: &dyn Device) -> f64 {
    channel_hz(device, ezsdr_radio_uhd::Dir::Rx, 0)
}

/// bench.md's RF envelope around the bench frequency (999–1001 MHz at 1 GHz and up to 2 MS/s; it bounds what a transmit channel radiates, the one automatic guard against a wrong retune): every step that transmits carries
/// it (RM-19), so that nothing but the envelope holds the transmitter to the band. It has a band around each
/// transmit channel's frequency and one `tx_enabled` entry each (RM-33).
pub fn bench_envelope(device: &dyn Device) -> Json {
    bench_envelope_at(device, 2e6)
}

/// [`bench_envelope`] for transmit rates up to `rate`: the band is the centre ± `rate` / 2, which is what RM-19 judges.
pub fn bench_envelope_at(device: &dyn Device, rate: f64) -> Json {
    let half = rate / 2.0;
    let channels = effective_layout(device).1.as_array().map_or(1, Vec::len).max(1);
    let mut bands: Vec<(f64, f64)> = Vec::new();
    for chan in 0..channels {
        let hz = channel_hz(device, ezsdr_radio_uhd::Dir::Tx, chan);
        let band = (hz - half, hz + half);
        if !bands.contains(&band) {
            bands.push(band);
        }
    }
    let bands: Vec<Json> = bands.into_iter().map(|(lo, hi)| json!({ "lo_hz": lo, "hi_hz": hi })).collect();
    json!({ "radio.rf_envelope": { "allowed_bands": bands, "max_gain_db": 0.0, "tx_enabled": vec![true; channels] } })
}

/// `profile` with the radio binding's profile the `x3xx` one and its layout the device's
/// front ends (UR-5, design 33 D5); the installed selector (`EZSDR_MEASUREMENT_SELECTOR`) is laid over it.
pub fn bench_profile(device: &dyn Device, dir: &TempDir, selector: Json, mut environment: Json, session: bool) -> Json {
    // A bench step that names no envelope gets the bench's, never `profile`'s open one (RM-19, UR-41).
    if environment.get("radio.rf_envelope").is_none() {
        environment["radio.rf_envelope"] = bench_envelope(device)["radio.rf_envelope"].clone();
    }
    let mut doc = profile(dir, selector, environment, session);
    doc["bindings"]["radio"]["profile"] = x3xx();
    let (rx, tx) = effective_layout(device);
    doc["bindings"]["radio"]["selector"]["rx"] = rx;
    doc["bindings"]["radio"]["selector"]["tx"] = tx;
    if let Some(Json::Object(overlay)) = selector_override() {
        for (key, value) in overlay {
            doc["bindings"]["radio"]["selector"][key] = value;
        }
    }
    // The bench's HG image streams over its 10 GbE port (bench.md B0.2); the HG default is 1 GbE.
    if doc["bindings"]["radio"]["selector"].get("link_gbps").is_none() {
        doc["bindings"]["radio"]["selector"]["link_gbps"] = json!([10]);
    }
    with_counting_events_bound(&doc, events_bound_override().unwrap_or(COUNTING_EVENTS_BOUND))
}

/// N, the most bodies of one counter row the Kernel delivers (RS-34a), that a bench Run asks for: the largest N a profile may ask for, because a bench reader counts bodies
/// and a count read from a list the bound cut is not the Run's count. The default (1 000) is for a Run no one counts.
pub const COUNTING_EVENTS_BOUND: u64 = 100_000;

thread_local! {
    static EVENTS_BOUND_OVERRIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn events_bound_override() -> Option<u64> {
    EVENTS_BOUND_OVERRIDE.with(|cell| cell.get())
}

/// Runs `body` with every `bench_profile` of this thread asking for N = `n` instead of [`COUNTING_EVENTS_BOUND`], and restores the previous one when it ends, also on a
/// panic: a FakeDevice rehearsal that runs a bench stage past the bound (RS-34a) needs a small N the stage's own profile builder cannot be given.
pub fn with_events_bound<T>(n: u64, body: impl FnOnce() -> T) -> T {
    struct Restore(Option<u64>);
    impl Drop for Restore {
        fn drop(&mut self) {
            EVENTS_BOUND_OVERRIDE.with(|cell| cell.set(self.0));
        }
    }
    let _restore = Restore(events_bound_override());
    EVENTS_BOUND_OVERRIDE.with(|cell| cell.set(Some(n)));
    body()
}

/// `profile` with `environment["ezsdr.events"]` asking for N = `n`, unless the profile already asks for a bound of its own.
pub fn with_counting_events_bound(profile: &Json, n: u64) -> Json {
    let mut profile = profile.clone();
    profile["environment"].as_object_mut().expect("a profile has an environment").entry("ezsdr.events").or_insert(json!({ "delivered_per_source_kind": n }));
    profile
}

/// The bench profile of `bench.md` with the fake's args (Vision §59: only the radio
/// binding, the Authority and `ezsdr.time` differ from the Mock profile).
pub fn profile(dir: &TempDir, selector: Json, environment: Json, session: bool) -> Json {
    let mut radio_selector = json!({
        "args": [ARGS], "id": "usrp",
        "rx": ["0:A:ubx:0"],
        "tx": ["0:A:ubx:0"]
    });
    radio_selector.as_object_mut().unwrap().extend(selector.as_object().cloned().unwrap_or_default());
    let mut rec = json!({
        "module": { "id": "ezsdr.sink.capture", "version": { "major": 1, "minor": 2, "patch": 0 } },
        "selector": { "dir": dir.0.to_string_lossy() }
    });
    if session {
        rec["feed"] = json!({ "port": { "component": "radio", "port": "rx0" }, "policy": "drop_oldest", "capacity": 64 });
    }
    let mut env = json!({
        "ezsdr.time": { "class": "hardware", "start_lead_ns": 2_000_000_000u64 }
    });
    env.as_object_mut().unwrap().extend(environment.as_object().cloned().unwrap_or_default());
    // UR-41: a transmit channel needs an envelope; a test that names none gets one that limits nothing.
    env.as_object_mut().unwrap().entry("radio.rf_envelope").or_insert_with(open_envelope);
    json!({
        "version": 1,
        "bindings": {
            "radio": { "module": uhd_module(), "profile": x3xx(), "selector": radio_selector },
            "rec": rec
        },
        "authority": "radio",
        "placements": { "links": [{
            "link": { "id": "ezsdr.link.host", "version": { "major": 1, "minor": 0, "patch": 0 } },
            "from": { "component": "radio", "port": "rx0" },
            "to": { "component": "rec", "port": "in" }
        }] },
        "environment": env
    })
}

/// A `radio.rf_envelope` section wider than any board (UR-41).
pub fn open_envelope() -> Json {
    json!({ "allowed_bands": [{ "lo_hz": -1e11, "hi_hz": 1e11 }] })
}

pub fn receive_spec(channels: i64, rate: f64, frequency: f64, capture: Option<i64>) -> Json {
    assert!(matches!(channels, 0 | 1), "receive_spec supports one channel, got {channels}");
    let mut output = json!({
        "id": "rec", "kind": "sink.capture", "params": {},
        "feed": { "port": { "component": "radio", "port": "rx0" }, "policy": "drop_oldest", "capacity": 64 }
    });
    if let Some(n) = capture {
        output["params"]["sink.capture_samples"] = json!(n);
    }
    let mut requires = json!({ "radio.rx.s0.sample_rate_hz": { "kind": "eq", "value": rate } });
    requires["radio.rx.c0.stream"] = json!({ "kind": "eq", "value": if channels > 0 { 0 } else { -1 } });
    requires["radio.rx.c0.frequency_hz"] = json!({ "kind": "eq", "value": frequency });
    json!({
        "version": 1,
        "requirements": { "vocabularies": [{ "id": "radio", "major": 2 }, { "id": "sink", "major": 1 }] },
        "resources": { "radio": { "kind": "radio.device", "requires": requires } },
        "outputs": [output]
    })
}

pub fn with_tx(mut spec: Json, rate: f64) -> Json {
    let requires = &mut spec["resources"]["radio"]["requires"];
    requires["radio.tx.c0.stream"] = json!({ "kind": "eq", "value": 0 });
    requires["radio.tx.s0.sample_rate_hz"] = json!({ "kind": "eq", "value": rate });
    requires["radio.tx.c0.frequency_hz"] = requires["radio.rx.c0.frequency_hz"].clone();
    spec
}

pub fn with_burst(mut spec: Json, waveform: &InputRef, repeat: bool, late: &str, offset: i64) -> Json {
    spec["schedule"] = json!([{
        "at": { "clock": "radio", "offset_ticks": offset },
        "action": {
            "kind": "tx_burst",
            "target": serde_json::to_value(resource("radio/tx/s0")).unwrap(),
            "waveform": waveform, "repeat": repeat, "late_policy": late, "metadata": {}
        }
    }]);
    spec
}

pub fn waveform_of(samples: &[(f32, f32)]) -> (Vec<u8>, InputRef) {
    let mut bytes = Vec::with_capacity(samples.len() * 8);
    for (re, im) in samples {
        bytes.extend_from_slice(&re.to_le_bytes());
        bytes.extend_from_slice(&im.to_le_bytes());
    }
    let hash = ContentHash::of_bytes(&bytes);
    let reference = ezsdr_kernel::manifest::ingest_input(Ident::parse("waveform").unwrap(), Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
    (bytes, reference)
}

/// A waveform for the transmissions added in stage 3c-3a (duplex stages and companions): `pn` scaled so that every sample's complex
/// magnitude is within bench.md's 0.5; the bound is asserted before anything is sent. (The earlier steps keep sending `pn` itself.)
pub fn transmit_waveform(n: usize) -> (Vec<u8>, InputRef) {
    waveform_of(&transmit_samples(n))
}

/// The samples of `transmit_waveform`, for a probe that compares what it receives with them.
pub fn transmit_samples(n: usize) -> Vec<(f32, f32)> {
    let samples = sc16::snap(&pn(n).into_iter().map(|(re, im)| (re * 0.875, im * 0.875)).collect::<Vec<_>>());
    assert!(samples.iter().all(|(re, im)| re.hypot(*im) <= 0.5), "bench.md RF safety: a transmit waveform's magnitude is at most 0.5");
    samples
}

pub fn tone(n: usize) -> Vec<(f32, f32)> {
    // A ramp of grid values (codes 8 192 up to 24 576, then the imaginary code -4 096): what the Provider sends is what it was given.
    (0..n).map(|i| (sc16::g(8_192 + (16_384 * i / n) as i16), sc16::g(-4_096))).collect()
}

/// A Run's Assembly as the server's catalogue builds one (EA-7): the radio, the
/// Authority on the same device, the capture Sink and the host Link.
pub fn assembly(profile_doc: &Json, device: Arc<dyn Device>, inputs: BTreeMap<ContentHash, Vec<u8>>, adjust: impl FnOnce(UhdRadio) -> UhdRadio) -> Assembly {
    assembly_with_authority(profile_doc, device, inputs, adjust, |authority| Box::new(authority))
}

/// `assembly` with the Run's Authority wrapped by `wrap`, for a test that makes the Authority's time fail.
pub fn assembly_with_authority(
    profile_doc: &Json,
    device: Arc<dyn Device>,
    inputs: BTreeMap<ContentHash, Vec<u8>>,
    adjust: impl FnOnce(UhdRadio) -> UhdRadio,
    wrap: impl FnOnce(DeviceAuthority) -> Box<dyn Authority>,
) -> Assembly {
    assembly_on(profile_doc, ezsdr_radio_uhd::Bundle::one(device), inputs, adjust, wrap)
}

/// `assembly_with_authority` over a `Bundle` of the binding's devices, one leaf per element of `args` (UR-4).
pub fn assembly_on(
    profile_doc: &Json,
    bundle: Arc<ezsdr_radio_uhd::Bundle>,
    inputs: BTreeMap<ContentHash, Vec<u8>>,
    adjust: impl FnOnce(UhdRadio) -> UhdRadio,
    wrap: impl FnOnce(DeviceAuthority) -> Box<dyn Authority>,
) -> Assembly {
    try_assembly_on(profile_doc, bundle, inputs, adjust, wrap).unwrap()
}

/// `assembly_on` that returns the Authority's refusal (UR-7) instead of panicking on it.
pub fn try_assembly_on(
    profile_doc: &Json,
    bundle: Arc<ezsdr_radio_uhd::Bundle>,
    inputs: BTreeMap<ContentHash, Vec<u8>>,
    adjust: impl FnOnce(UhdRadio) -> UhdRadio,
    wrap: impl FnOnce(DeviceAuthority) -> Box<dyn Authority>,
) -> Result<Assembly, String> {
    // A Run on the manual clock is the one a frozen clock can hang (R05); a real-clock device
    // is its own wall bound. The Assembly is built before the Run starts, so the watchdog is
    // armed before any wait a mutant could freeze.
    if bundle.host().is_manual() {
        watch();
    }
    let profile = BindingProfile::from_json(profile_doc).unwrap();
    let mut registry = ModuleRegistry::new();
    let mut checks = AdmissionCheckRegistry::new();
    let mut kinds = EventKindRegistry::with_kernel_kinds();
    ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).unwrap();
    ezsdr_sink::register(&mut registry, &mut checks, &mut kinds).unwrap();
    registry.register(ezsdr_radio_uhd::descriptor(), ezsdr_radio_uhd::factories()).unwrap();
    let link = ezsdr_kernel::module_api::Factories { link: true, ..Default::default() };
    registry.register(ezsdr_link_host::descriptor(), link).unwrap();
    registry.register_link_descriptor(ezsdr_link_host::link_descriptor()).unwrap();
    let sink = ezsdr_kernel::module_api::Factories { sink: true, ..Default::default() };
    registry.register(ezsdr_sink_capture::descriptor(), sink).unwrap();
    // One `Bundle` for the Authority and the radio, as the server builds it (UR-4).
    let clocks = Arc::new(ClockRegistry::new());
    let radio = &profile.bindings[&Ident::parse("radio").unwrap()];
    let list = ezsdr_radio_uhd::devices(radio).unwrap();
    let one = list[0].clone();
    let authority_args = match profile.bindings[&profile.authority].selector.get(&Ident::parse("authority_args").unwrap()) {
        Some(Value::Scalar(Scalar::Str(s))) => s.clone(),
        _ => one.args.clone(),
    };
    // A test of UR-6 gives the Authority another time source than the radio's.
    let authority_time_source = match profile.bindings[&profile.authority].selector.get(&Ident::parse("authority_time_source").unwrap()) {
        Some(Value::Scalar(Scalar::Str(s))) => s.clone(),
        _ => one.time_source.clone(),
    };
    // UR-7: the reference PLL misses its lock on about 4% of opens (handoff §6.2); try up to three more times, a second apart.
    let authority = open_with_pll_retries(
        || {
            let mut list = list.clone();
            list[0] = ezsdr_radio_uhd::OneDevice { args: authority_args.clone(), time_source: authority_time_source.clone(), ..one.clone() };
            DeviceAuthority::new(bundle.clone(), clocks.clone(), &list)
        },
        3,
        Wall::from_secs(1),
    )?;
    let mut clean = radio.clone();
    clean.selector.remove(&Ident::parse("authority_args").unwrap());
    clean.selector.remove(&Ident::parse("authority_time_source").unwrap());
    let mut providers: BTreeMap<Ident, Box<dyn Provider>> = BTreeMap::new();
    providers.insert(Ident::parse("radio").unwrap(), Box::new(adjust(UhdRadio::from_binding(&clean, bundle).map_err(|error| error.message)?)));
    let mut sinks: BTreeMap<Ident, Box<dyn Sink>> = BTreeMap::new();
    for (name, binding) in &profile.bindings {
        if binding.module.id.as_str() == "ezsdr.sink.capture" {
            sinks.insert(name.clone(), Box::new(ezsdr_sink_capture::CaptureSink::from_binding(binding).unwrap()));
        }
    }
    let mut links: BTreeMap<_, Box<dyn Link>> = BTreeMap::new();
    for placement in &profile.placements.links {
        links.insert(registry.resolve(&placement.link).map_err(|why| why.to_string())?, Box::new(ezsdr_link_host::HostLinkModule::new()) as Box<dyn Link>);
    }
    let mut assembly = Assembly::new(wrap(authority), clocks);
    assembly.registry = registry;
    assembly.checks = checks;
    assembly.kinds = kinds;
    assembly.providers = providers;
    assembly.sinks = sinks;
    assembly.links = links;
    assembly.inputs = inputs;
    Ok(assembly)
}

/// Runs `open`, and again up to `retries` times after the reference clock's PLL failing to lock
/// (UR-7), `pause` apart. Any other error is returned at once, so that it cannot disappear into a
/// run that then succeeds.
pub fn open_with_pll_retries<T>(mut open: impl FnMut() -> Result<T, String>, retries: usize, pause: Wall) -> Result<T, String> {
    let mut opened = open();
    for retry in 1..=retries {
        let Err(error) = &opened else { break };
        if !error.contains(ezsdr_radio_uhd::REFERENCE_DID_NOT_LOCK) {
            break;
        }
        println!("UR-7 retry {retry}: {error}");
        std::thread::sleep(pause);
        opened = open();
    }
    // The retries used up on a PLL that stays unlocked: inside a record, nothing after this can use the device (stage 3e).
    if let Err(error) = &opened {
        measurement::latch_record_on_pll_failure(error);
    }
    opened
}

/// `set_sources` for a probe that opens the device itself, with the same UR-7 retries as an Authority's open: UHD's PLL text is
/// turned into `REFERENCE_DID_NOT_LOCK` as `DeviceAuthority::new` does (authority.rs), so the retry helper recognises it.
pub fn set_sources_with_pll_retries(device: &dyn Device, clock: &str, time: &str) -> Result<(), String> {
    set_sources_with_pll_retries_every(device, clock, time, Wall::from_secs(1))
}

/// `set_sources_with_pll_retries` with the retries `pause` apart.
pub fn set_sources_with_pll_retries_every(device: &dyn Device, clock: &str, time: &str, pause: Wall) -> Result<(), String> {
    // `DeviceAuthority::new`'s `sources_error` (authority.rs) is the source of truth for the text; this probe helper is keyed on its `REFERENCE_DID_NOT_LOCK` prefix only.
    open_with_pll_retries(
        || {
            device
                .set_sources(clock, time)
                .map_err(|e| if e.message.contains("Reference Clock PLL failed to lock") { format!("{} ({e})", ezsdr_radio_uhd::REFERENCE_DID_NOT_LOCK) } else { format!("UR-7: {e}") })
        },
        3,
        pause,
    )
}

/// Whether a restart-after-resume read from a fake Run is `exact_ns` up to the clock model's tick: the root Authority extrapolates device time from its anchor (`authority.rs` `extrapolate`) and the FakeDevice
/// floors the host clock from its own zero (`count_at`), so the reader's `resumed` can be a tick or two below the device's now at the finding call, and the fake restarts on the sample grid: the figure is `exact_ns`
/// plus less than one sample period at `rate_hz`. shortcut: no bound on the tick's size is shown, only that a whole sample would be a different rule; upgrade: one anchor for the fake's Authority and device,
/// which makes the figure exact.
pub fn within_one_sample_of(actual: Option<u64>, exact_ns: u64, rate_hz: u64) -> bool {
    actual.is_some_and(|ns| (exact_ns..exact_ns + 1_000_000_000_u64.div_ceil(rate_hz)).contains(&ns))
}

pub fn fake(config: FakeConfig) -> Arc<FakeDevice> {
    // The smoke set runs on the manual clock (plan 30 §4.4): the device's time stops while
    // a Provider thread is busy, so host load cannot miss a device deadline.
    // `TxBlocks` is a permanent busy loop in `tx_send`: on a manual clock it stops the clock for good (note 51 §4.3).
    assert!(!config.faults.contains(&FakeFault::TxBlocks), "a manual-clock fake refuses FakeFault::TxBlocks: it stops the clock for good (use fake_real)");
    watch();
    Arc::new(FakeDevice::new(FakeConfig { clock: ezsdr_radio_uhd::ClockMode::Manual, ..config }))
}

/// A fake on the real host clock (plan 30 §4.4): the Authority's own diagnostics and the
/// tests that must keep a real host deadline (the wedged-thread set).
pub fn fake_real(config: FakeConfig) -> Arc<FakeDevice> {
    Arc::new(FakeDevice::new(config))
}

/// The Spec's Run, which must have started: a Run that ended at creation is judged by [`Run`] (a real-time bound is an `EZSDR-INFRA` marker
/// and one panic, any other end a panic). A caller that expects the Run to end uses [`spec_run_ended`], one that handles both [`start_spec`].
pub fn spec_run(spec: &Json, profile: &Json, device: Arc<dyn Device>, inputs: BTreeMap<ContentHash, Vec<u8>>) -> Run {
    Run::start_spec(spec, profile, assembly(profile, device, inputs, |r| r), Declared::default()).unwrap()
}

/// The Manifest of a Spec's Run that the test expects to end at creation (a refusal at `arm`, say), after the same classification of a
/// real-time bound as [`spec_run`]; what else ended it is the caller's to assert on.
pub fn spec_run_ended(spec: &Json, profile: &Json, device: Arc<dyn Device>, inputs: BTreeMap<ContentHash, Vec<u8>>) -> Manifest {
    match start_spec(spec, profile, device, inputs) {
        Err(ended) => *ended,
        Ok(run) => {
            let state = run.state();
            drop(run.finish());
            panic!("expected the Run to end at creation: {state:?}");
        }
    }
}

/// The Spec's Run, or the Manifest of one that was refused at creation, which `finish` took. A real-time bound that ended it is an
/// `EZSDR-INFRA` marker and one panic ([`Run`]), not a return.
pub fn start_spec(spec: &Json, profile: &Json, device: Arc<dyn Device>, inputs: BTreeMap<ContentHash, Vec<u8>>) -> Result<Run, Box<Manifest>> {
    let run = Run::start_spec(spec, profile, assembly(profile, device, inputs, |r| r), Declared { end: Some(Expect::Refused), ..Default::default() }).unwrap();
    if matches!(run.state(), RunState::CleanedUp { .. }) { Err(Box::new(run.finish())) } else { Ok(run) }
}

/// RM-30: no channel is in a stream unless a Session asks. The request that puts receive channel
/// c0 in stream 0, which most runs receive on, if the profile's radio has a receive channel.
pub fn rx0(profile: &Json) -> InitialRequests {
    let has_rx = profile["bindings"]["radio"]["selector"]["rx"].as_array().is_none_or(|rx| !rx.is_empty());
    let requests = if has_rx { BTreeMap::from([(Key::parse("radio.rx.c0.stream").unwrap(), Scalar::from(0))]) } else { BTreeMap::new() };
    BTreeMap::from([(Ident::parse("radio").unwrap(), requests)])
}

/// As [`rx0`], and transmit channel c0 in stream 0 too (a Session that transmits).
pub fn rx0_tx0(profile: &Json) -> InitialRequests {
    let mut initial = rx0(profile);
    initial.get_mut(&Ident::parse("radio").unwrap()).unwrap().insert(Key::parse("radio.tx.c0.stream").unwrap(), Scalar::from(0));
    initial
}

/// `initial` with these further initial values of the `radio` instance (RM-30).
pub fn with_initial(mut initial: InitialRequests, extra: &[(&str, Scalar)]) -> InitialRequests {
    initial.get_mut(&Ident::parse("radio").unwrap()).unwrap().extend(extra.iter().map(|(key, value)| (Key::parse(key).unwrap(), value.clone())));
    initial
}

/// The initial request of a transmit-only Session: transmit channel c0 in stream 0 and no receive stream.
pub fn tx_only(_profile: &Json) -> InitialRequests {
    BTreeMap::from([(Ident::parse("radio").unwrap(), BTreeMap::from([(Key::parse("radio.tx.c0.stream").unwrap(), Scalar::from(0))]))])
}

pub fn session(profile: &Json, device: Arc<dyn Device>) -> Run {
    session_with(profile, device, &rx0(profile))
}

pub fn session_with(profile: &Json, device: Arc<dyn Device>, initial: &InitialRequests) -> Run {
    session_on(profile, initial, assembly(profile, device, BTreeMap::new(), |r| r))
}

/// A Session on a prepared Assembly.
pub fn session_on(profile: &Json, initial: &InitialRequests, assembly: Assembly) -> Run {
    let run = Run::connect(profile, initial, assembly, Declared::default()).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
    run
}

pub fn running(run: &Run) {
    assert!(matches!(run.state(), RunState::Running {}), "{:?}", run.state());
}

pub fn after(run: &Run, ticks: i64) -> TimePoint {
    let now = run.now();
    TimePoint::new(now.domain(), now.ticks_in(now.domain()).unwrap() + ticks)
}

/// Advances past T0, so that a Session's streams run (UR-15's start-up).
pub fn past_t0(run: &mut Run, extra: i64) {
    let t0 = run.start_instant().unwrap();
    run.advance_to(TimePoint::new(t0.domain(), t0.ticks_in(t0.domain()).unwrap() + extra)).unwrap();
}

/// Advances past the origin of the transmit clock the Session's transmit channel registered
/// (RM-25; spec 22, VH-4), so that a burst sent then is on time.
pub fn past_tx_origin(run: &mut Run) {
    let clock = run.sample_clocks().into_iter().rev().find(|r| r.stream().is_some_and(|s| s.path() == "usrp/tx/s0") && r.ended_at.is_none()).expect("a transmit clock");
    let _ = run.advance_to(TimePoint::new(clock.origin.domain(), clock.origin.ticks_in(clock.root).unwrap() + ms(1)));
}

pub fn wait(run: &mut Run, ticks: i64) {
    let to = after(run, ticks);
    let _ = run.advance_to(to);
}

pub fn kind(name: &str) -> EventKind {
    EventKind::parse(name).unwrap()
}

/// The delivered bodies of kind `name`. It panics when the Kernel's delivery bound cut the kind's row or the fallback row (RS-34a), so that a test that counts bodies is not
/// read on a list the bound cut: raise the Run's `ezsdr.events` bound, or read with [`events_of_unchecked`] where the bound is what the test is about, or turn the cut
/// into the reader's own verdict with [`events_cut`] where the reader has one (a bench stage's `Err`, a C7 trial's inconclusive class).
pub fn events_of(manifest: &Manifest, name: &str) -> Vec<Event> {
    // The same rule is written in `ezsdr-acceptance/tests/support/mod.rs` (`bodies_of`); change both together.
    let cut = cut_rows(manifest, |row| row.kind == kind(name) || row.source == EventSource::Unforeseen {});
    assert!(cut.is_empty(), "RS-34a: the Kernel left bodies out of the delivered list ({cut:?}); `events_of({name})` counts nothing then");
    events_of_unchecked(manifest, name)
}

/// The `radio.COMMAND_REJECTED`s of `events` that do not follow a `DEVICE_LOST`: a later one is the loss's consequence, not a fault of its Action.
pub fn refusals_not_after_loss(events: &[Event]) -> impl Iterator<Item = &Event> {
    events.iter().take_while(|e| e.kind.as_str() != ezsdr_kernel::event::EventKind::DEVICE_LOST).filter(|e| e.kind == kind("radio.COMMAND_REJECTED"))
}

/// The delivered bodies of kind `name`, whatever the Kernel's delivery bound left out: the reader checks [`events_cut`] itself or is the bound's own test.
pub fn events_of_unchecked(manifest: &Manifest, name: &str) -> Vec<Event> {
    manifest.events.delivered.iter().filter(|e| e.kind == kind(name)).cloned().collect()
}

/// The counter rows the Kernel's delivery bound cut (RS-34a), one `<source> <kind>: <omitted> of <count>` line each; none when every body of the Run was delivered or
/// dropped by the ring (which the row's `dropped` tells apart). A reader that counts bodies is right only when this is empty.
pub fn events_cut(manifest: &Manifest) -> Vec<String> {
    cut_rows(manifest, |_| true)
}

fn cut_rows(manifest: &Manifest, wanted: impl Fn(&ezsdr_kernel::event::CounterRow) -> bool) -> Vec<String> {
    manifest.events.counters.iter().filter(|row| row.omitted > 0 && wanted(row)).map(|row| format!("{} {}: {} of {} omitted", row.source, row.kind, row.omitted, row.count)).collect()
}

/// The Manifest's delivered bodies for a reader that returns an error rather than panics: `Err` when any counter row was cut (RS-34a), so that no verdict is computed
/// from a count the bound shortened.
pub fn delivered(manifest: &Manifest) -> Result<&[Event], String> {
    let cut = events_cut(manifest);
    if cut.is_empty() { Ok(&manifest.events.delivered) } else { Err(format!("RS-34a: the Kernel left bodies out of the delivered list ({cut:?}); raise `ezsdr.events.delivered_per_source_kind`")) }
}

/// Check the measured prerequisites before interpreting a continuous waveform or
/// an exact capture index. Failure remains a test failure, with raw evidence;
/// it does not prove the host is at fault or rule out a runtime regression.
pub fn require_stream_timing(manifest: &Manifest, trial: &str, tx: bool) {
    // The bound counts per (source, kind), not per outcome: a body the Kernel omitted (RS-34a) could be the one that says the stream was not on time.
    let delivered = delivered(manifest).unwrap_or_else(|cut| panic!("TIMING_PRECONDITION_UNMET ({trial}): the precondition reads a list the bound cut: {cut}"));
    let mut evidence: Vec<_> = delivered
        .iter()
        .filter(|e| {
            (e.kind == kind("radio.LATE_COMMAND") && e.payload["key"].is_null())
                || e.kind == kind("radio.RX_OVERFLOW")
                || (tx && e.kind == kind("radio.TX_UNDERFLOW"))
                || (tx && e.kind == kind("radio.TIME_ERROR") && matches!(e.payload["outcome"].as_str(), Some("drop" | "plan_violation" | "late_at_device")))
        })
        .map(|e| json!({ "kind": e.kind, "time": e.time, "payload": e.payload }))
        .collect();
    if tx {
        evidence.extend(section(manifest, "rejected").as_array().unwrap().iter().filter(|r| r["reason"].as_str().is_some_and(|s| s.contains("transmit timeline expired"))).cloned());
        // A repeat that resumed (UR-22) is a stall as much as one that was abandoned: the expired timeline's `tx_resume` row, which has no report to wait for.
        evidence.extend(section(manifest, "timing").as_array().unwrap().iter().filter(|r| r["what"] == "tx_resume").cloned());
    }
    assert!(
        evidence.is_empty(),
        "TIMING_PRECONDITION_UNMET ({trial}): exact indices/uninterrupted playback require on-time, loss-free streams. Evidence: {evidence:?}; async: {}. Host scheduling or a runtime regression may cause this; see tests/README.md. The trial remains a test failure.",
        section(manifest, "async")
    );
}

/// The binding selector of a bench Run whose reader counts rows: the most rows of each kind the Module may keep (UR-5, UR-30).
pub fn throughput_selector() -> Json {
    json!({ "record_rows_per_kind": 100_000 })
}

/// What a `record_bound` section says the Provider left out of its bounded sections, one `<section>.<kind>: <count>` line each (UR-30); none when nothing was.
pub fn omitted_in(record_bound: &Json) -> Vec<String> {
    let omitted = record_bound["omitted"].as_object().into_iter().flatten();
    omitted.flat_map(|(section, kinds)| kinds.as_object().into_iter().flatten().map(move |(kind, count)| format!("{section}.{kind}: {count}"))).collect()
}

/// What the Manifest's Provider left out (UR-30): a reader that counts rows is right only when this is empty.
pub fn omitted_rows(manifest: &Manifest) -> Vec<String> {
    manifest.section(&usrp(), "ezsdr.radio.uhd.record_bound").map(omitted_in).unwrap_or_default()
}

/// The Provider's section `suffix`, whatever the Provider left out of it: the reader is the record bound's own test, or counts nothing.
pub fn section_unchecked<'a>(manifest: &'a Manifest, suffix: &str) -> &'a Json {
    manifest.section(&usrp(), &format!("ezsdr.radio.uhd.{suffix}")).unwrap_or_else(|| panic!("no section {suffix}"))
}

/// The Provider's section `suffix`. It panics when the Provider left rows out of the Manifest (UR-30), so that a test that counts rows is not read on rows the bound
/// cut: raise the binding's `record_rows_per_kind`, or read it with [`section_unchecked`] where the bound is what the test is about.
pub fn section<'a>(manifest: &'a Manifest, suffix: &str) -> &'a Json {
    let left_out = omitted_rows(manifest);
    assert!(left_out.is_empty(), "UR-30: the Provider left rows out of the Manifest ({left_out:?}); `section({suffix})` counts nothing then");
    section_unchecked(manifest, suffix)
}

/// The first artifact the Sink of `output` returned (RS-44).
pub fn capture_of(manifest: &Manifest, output: &str) -> ArtifactRef {
    manifest.artifacts.iter().find(|(o, _)| o.as_str() == output).and_then(|(_, list)| list.first()).unwrap_or_else(|| panic!("no artifact of {output}: {:?}", manifest.artifacts)).clone()
}

pub fn read_capture(artifact: &ArtifactRef, channels: usize) -> Vec<Vec<(f32, f32)>> {
    assert_eq!(artifact.contract.as_ref().map(|c| c.as_str()), Some("ezsdr.stream.cf32"), "this helper reads cf32");
    let bytes = std::fs::read(artifact.uri.strip_prefix("file://").unwrap()).unwrap();
    let mut out = vec![Vec::new(); channels];
    for frame in bytes.chunks_exact(8 * channels) {
        for (c, channel) in out.iter_mut().enumerate() {
            let at = c * 8;
            channel.push((f32::from_le_bytes(frame[at..at + 4].try_into().unwrap()), f32::from_le_bytes(frame[at + 4..at + 8].try_into().unwrap())));
        }
    }
    out
}

/// Runs a Spec until its capture is written, then finishes it.
pub fn captured(mut run: Run) -> Manifest {
    let horizon = after(&run, ms(10_000));
    let _ = run.wait_for(&[kind("sink.CAPTURE_WRITTEN")], 0, horizon);
    run.finish()
}

pub fn failure(manifest: &Manifest) -> String {
    match &manifest.termination.reason {
        ezsdr_kernel::run::Termination::Failed { reason, .. } => reason.clone(),
        _ => String::new(),
    }
}

/// The UHD instance's source: its node (KC-8), under which its sections are filed (RS-39).
pub fn usrp() -> EventSource {
    EventSource::Node { node: ResourceId::parse("usrp").unwrap() }
}

/// A resource target, `<resource>[/<path>]` (KC-23).
pub fn resource(path: &str) -> Target {
    let (resource, path) = path.split_once('/').unwrap_or((path, ""));
    Target::Resource { resource: Ident::parse(resource).unwrap(), path: path.to_owned() }
}

/// An output target (KC-23).
pub fn output(name: &str) -> Target {
    Target::Output { output: Ident::parse(name).unwrap() }
}

pub fn verb(verb: &str, target: Target, at: Option<TimePoint>, params: &[(&str, Value)]) -> SessionAction {
    SessionAction::Vocabulary {
        ns: Namespace::parse(if verb == "capture" { "sink" } else { "radio" }).unwrap(),
        verb: Ident::parse(verb).unwrap(),
        target,
        at,
        params: params.iter().map(|(k, v)| (Key::parse(k).unwrap(), v.clone())).collect(),
    }
}

pub fn set(key: &str, value: Value) -> SessionAction {
    SessionAction::SetParameter { target: resource("radio"), key: Key::parse(key).unwrap(), value, at: None }
}

pub fn admitted(entry: &ezsdr_kernel::session::LogEntry) -> bool {
    matches!(entry.outcome, Outcome::Admitted { .. })
}

pub fn bursts(manifest: &Manifest) -> Vec<BurstRecord> {
    serde_json::from_value(section(manifest, "bursts").clone()).unwrap()
}

/// The device's calls that start with `prefix`, without the untimed stop each receive open makes before its first start (UR-16): that stop is setup, not
/// experiment traffic, as T3's four-zero send is (`tx_experiment_sends`). Only a stop that follows its stream's open with no other call of that stream
/// between is setup, so a stop after a start stays, and a refused open's own `rx_open` call stays (the Module makes no stop for an open that failed). A test of the open itself reads `device.calls()`.
pub fn calls(device: &FakeDevice, prefix: &str) -> Vec<String> {
    let mut just_opened: std::collections::BTreeSet<String> = Default::default();
    let mut kept = Vec::new();
    for call in device.calls() {
        let mut words = call.split(' ');
        let (name, stream) = (words.next().unwrap_or_default(), words.next().unwrap_or_default().to_owned());
        if name == "close_streams" {
            just_opened.clear();
        } else if name == "rx_open" {
            just_opened.insert(stream);
        } else if name.starts_with("rx_") && just_opened.remove(&stream) && name == "rx_stop" {
            continue;
        }
        if call.starts_with(prefix) {
            kept.push(call);
        }
    }
    kept
}

/// T3's untimed four-zero SOB/EOB send is setup, not experiment traffic.
pub fn tx_experiment_sends(device: &FakeDevice, prefix: &str) -> Vec<String> {
    calls(device, prefix).into_iter().filter(|call| !call.contains(" at=- sob=true eob=true")).collect()
}

pub fn tx_clock_origin(manifest: &Manifest, nth: usize) -> i64 {
    manifest
        .clocks
        .sample_clocks
        .iter()
        .filter(|r| r.stream() == Some(&ResourceId::parse("usrp/tx/s0").unwrap()))
        .nth(nth)
        .unwrap()
        .origin
        .ticks_in(manifest.clocks.sample_clocks.iter().filter(|r| r.stream() == Some(&ResourceId::parse("usrp/tx/s0").unwrap())).nth(nth).unwrap().root)
        .unwrap()
}

// ---------------------------------------------------------------- the rehearsal (UR-34)
//
// The bench steps B3–B7 as functions of a device: `tests/fake.rs` calls them with a
// `FakeDevice` and `tests/hardware.rs` with a `UhdDevice`. `exact` says whether the
// loopback is sample-exact (the fake) or has to be found by correlation (a cable).

/// A QPSK pseudo-noise waveform of amplitude 0.4, for correlation (B6, B7).
pub fn pn(n: usize) -> Vec<(f32, f32)> {
    let mut state: u32 = 0x1234_5678;
    (0..n)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let bit = |b: u32| if state >> b & 1 == 1 { sc16::g(13_107) } else { -sc16::g(13_107) };
            (bit(30), bit(29))
        })
        .collect()
}

/// Where `wave` appears exactly in `samples` (a loopback without a channel).
pub fn exactly(samples: &[(f32, f32)], wave: &[(f32, f32)]) -> Option<usize> {
    (0..=samples.len().saturating_sub(wave.len())).find(|at| samples[*at..].starts_with(wave))
}

/// The complex correlation of `wave` with `samples` at every offset: `Σ conj(w)·s`.
fn correlation(samples: &[(f32, f32)], wave: &[(f32, f32)]) -> Vec<(f32, f32)> {
    (0..samples.len().saturating_sub(wave.len()))
        .map(|at| {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for ((wr, wi), (sr, si)) in wave.iter().zip(&samples[at..]) {
                re += wr * sr + wi * si;
                im += wr * si - wi * sr;
            }
            (re, im)
        })
        .collect()
}

/// How far the correlation's magnitude must peak above its median, the capture's noise
/// floor, for `correlate` to call it the waveform (noise alone peaks about 3.5 times over
/// a few thousand offsets; the bench's loop peaked about 70 times).
pub const CORRELATION_PEAK_OVER_MEDIAN: f32 = 8.0;

/// Where `wave` first appears in `samples`: the peak of their complex correlation's
/// magnitude, since a cabled loop turns the waveform by its LOs' phase offset, accepted
/// when it stands `CORRELATION_PEAK_OVER_MEDIAN` times above the median. Not a threshold
/// on the loop's gain, which is the attenuator's and the front ends' (the bench's was
/// −36.4 dB, bench-results.md session 2).
pub fn correlate(samples: &[(f32, f32)], wave: &[(f32, f32)]) -> Option<usize> {
    let magnitudes: Vec<f32> = correlation(samples, wave).into_iter().map(|(re, im)| re.hypot(im)).collect();
    let mut sorted = magnitudes.clone();
    sorted.sort_by(f32::total_cmp);
    let median = *sorted.get(sorted.len() / 2)?;
    let (at, peak) = magnitudes.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
    (*peak > CORRELATION_PEAK_OVER_MEDIAN * median).then_some(at)
}

/// The correlation with `wave` at `first` and every whole period after it, as (offset,
/// gain, phase °), the gain a fraction of the waveform's energy.
pub fn back_to_back(samples: &[(f32, f32)], wave: &[(f32, f32)], first: usize) -> Vec<(usize, f32, f32)> {
    let energy: f32 = wave.iter().map(|(re, im)| re * re + im * im).sum();
    (first..=samples.len().saturating_sub(wave.len()))
        .step_by(wave.len())
        .map(|at| {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for ((wr, wi), (sr, si)) in wave.iter().zip(&samples[at..]) {
                re += wr * sr + wi * si;
                im += wr * si - wi * sr;
            }
            (at, re.hypot(im) / energy, im.atan2(re).to_degrees())
        })
        .collect()
}

/// What a bench capture holds against `wave`: its RMS, the correlation's peak (offset,
/// magnitude and phase, the magnitude as a fraction of the waveform's energy: the loop's
/// amplitude gain) and how far it stands above the median (what `correlate` thresholds).
pub fn diagnose(what: &str, samples: &[(f32, f32)], wave: &[(f32, f32)]) {
    let energy: f32 = wave.iter().map(|(re, im)| re * re + im * im).sum();
    let rms = (samples.iter().map(|(re, im)| re * re + im * im).sum::<f32>() / samples.len().max(1) as f32).sqrt();
    let dots = correlation(samples, wave);
    let mut sorted: Vec<f32> = dots.iter().map(|(re, im)| re.hypot(*im)).collect();
    sorted.sort_by(f32::total_cmp);
    let median = sorted.get(sorted.len() / 2).copied().unwrap_or_default();
    let peak = dots.iter().enumerate().max_by(|a, b| a.1.0.hypot(a.1.1).total_cmp(&b.1.0.hypot(b.1.1)));
    println!(
        "{what}: {} samples, rms {rms:.5}; correlation peak {:?} (offset, gain, phase °); peak over median {:.1} (needs > {CORRELATION_PEAK_OVER_MEDIAN})",
        samples.len(),
        peak.map(|(at, (re, im))| (at, re.hypot(*im) / energy, im.atan2(*re).to_degrees())),
        peak.map_or(0.0, |(_, (re, im))| re.hypot(*im) / median)
    );
}

/// One rate of `hw_perf_rx_rates`, which records how its Run ended instead of asserting it: the Run is declared `Expect::Any`, so an end that is not
/// a real-time bound is reported in the returned line and a bound still fails the trial. The bench's line is the one `fake.rs` rehearses.
pub fn perf_rx_rate_trial(device: Arc<dyn Device>, rate: f64) -> String {
    let dir = TempDir::new();
    let doc = bench_profile(&*device, &dir, json!({}), json!({}), false);
    let declared = Declared { end: Some(Expect::Any), ..Default::default() };
    let mut run = Run::start_spec(&receive_spec(1, rate, bench_hz(&*device), None), &doc, assembly(&doc, device, BTreeMap::new(), |r| r), declared).unwrap();
    let horizon = after_ticks(&run, ms(5_000));
    let result = run.advance_to(horizon);
    let manifest = run.finish();
    format!(
        "B8 rate {} Msps: {result:?}; termination {:?}; overflows {}; stats {}",
        rate / 1e6,
        manifest.termination.reason,
        events_of(&manifest, "radio.RX_OVERFLOW").len(),
        section(&manifest, "stats")
    )
}

/// One lead of `hw_b8_leads`: a burst `lead_us` from its receipt, with the device's late reports counted. A measurement, so its Run is declared
/// `Expect::Any` (an end is reported, not asserted); a real-time bound still fails it. The lines it reports.
pub fn b8_lead_trial(device: Arc<dyn Device>, lead_us: i64) -> Vec<String> {
    let dir = TempDir::new();
    let envelope = bench_envelope(&*device);
    let profile = bench_profile(&*device, &dir, json!({}), envelope, true);
    let mut run = session_with(&profile, device, &rx0_tx0(&profile)).expecting(Expect::Any);
    past_t0(&mut run, ms(1));
    past_tx_origin(&mut run);
    let (bytes, _) = waveform_of(&pn(100));
    let clock = run.sample_clocks().into_iter().rev().find(|r| r.stream().is_some_and(|s| s.to_string().ends_with("usrp/tx/s0")) && r.ended_at.is_none()).unwrap();
    let at = TimePoint::new(clock.domain, (run.now().ticks_in(clock.root).unwrap() + lead_us * 200 - clock.origin.ticks_in(clock.root).unwrap()).div_euclid(200) + 1);
    let _ = run.submit(verb("send", resource("radio/tx/s0"), Some(at), &[]), Some(&bytes));
    wait(&mut run, ms(100));
    let manifest = run.finish();
    vec![
        format!("B8 lead {lead_us} µs: termination {:?}", manifest.termination.reason),
        format!("B8 lead {lead_us} µs: TIME_ERROR {:?}", events_of(&manifest, "radio.TIME_ERROR").iter().map(|e| e.payload.clone()).collect::<Vec<_>>()),
        format!("B8 lead {lead_us} µs: timing {}", section(&manifest, "timing")),
        format!("B8 lead {lead_us} µs: bursts {}", section(&manifest, "bursts")),
    ]
}

/// B3: `experiments::receive(1, 1e6, f, Some(10_000))` at the bench frequency `f` under the bench profile.
pub fn rehearse_receive_at_t0(device: Arc<dyn Device>) -> Manifest {
    let dir = TempDir::new();
    let manifest = captured(spec_run(&receive_spec(1, 1e6, bench_hz(&*device), Some(10_000)), &bench_profile(&*device, &dir, json!({}), json!({}), false), device, BTreeMap::new()));
    require_stream_timing(&manifest, "B3 receive at T0", false);
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }), "{:?}", manifest.termination);
    let map = &capture_of(&manifest, "rec").continuity[0];
    assert_eq!(map.first.ticks_in(map.domain).unwrap(), 0, "the capture starts at receive sample 0");
    assert!(map.gaps.is_empty(), "{:?}", map.gaps);
    let first = section(&manifest, "timing").as_array().unwrap().iter().find(|r| r["what"] == "first_rx_block").cloned().unwrap();
    assert_eq!(first["index"], 0);
    let rate = section(&manifest, "applied").as_array().unwrap().iter().find(|r| r["key"] == "radio.rx.s0.sample_rate_hz").cloned().unwrap();
    assert_eq!(rate["claimed"], rate["read_back"]);
    manifest
}

/// B4: a capture of 10 000 samples at receive sample 50 000 (v3 behaviour 2).
pub fn rehearse_capture_at_a_sample_index(device: Arc<dyn Device>) -> Manifest {
    let dir = TempDir::new();
    let mut spec = receive_spec(1, 1e6, bench_hz(&*device), None);
    spec["schedule"] = json!([{
        "at": { "clock": "radio", "offset_ticks": 50_000 },
        "action": { "kind": "command", "target": serde_json::to_value(output("rec")).unwrap(),
                    "ns": "sink", "verb": "capture", "params": { "sink.capture_samples": 10_000 } }
    }]);
    let manifest = captured(spec_run(&spec, &bench_profile(&*device, &dir, json!({}), json!({}), false), device, BTreeMap::new()));
    require_stream_timing(&manifest, "B4 capture at an index", false);
    let map = &capture_of(&manifest, "rec").continuity[0];
    assert_eq!(map.first.ticks_in(map.domain).unwrap(), 50_000);
    assert_eq!(map.end.ticks_in(map.domain).unwrap(), 60_000);
    manifest
}

/// B5: a receive Run at 10 Msps whose reader stalls once: RM-17's overrun gap.
pub fn rehearse_overflow(device: Arc<dyn Device>, after: Wall, stall: Wall) -> Manifest {
    let dir = TempDir::new();
    let doc = bench_profile(&*device, &dir, json!({}), json!({}), false);
    let spec = receive_spec(1, 10e6, bench_hz(&*device), Some(30_000_000));
    let mut run = Run::start_spec(&spec, &doc, assembly(&doc, device, BTreeMap::new(), |r| r.with_rx_stall(after, stall)), Declared::default()).unwrap();
    let horizon = after_ticks(&run, ms(2_000) + ms((after + stall).as_millis() as i64 + 500));
    let _ = run.advance_to(horizon);
    let manifest = run.finish();
    let overflows = events_of(&manifest, "radio.RX_OVERFLOW");
    assert!(events_of(&manifest, "ezsdr.DEVICE_LOST").is_empty(), "the stall ended the device (row 6 of plan/maintenance/45)");
    assert!(!overflows.is_empty(), "no overflow; the host's socket buffer absorbed the stall");
    let payload = ezsdr_radio::payloads::RxOverflowPayload::from_payload(&overflows[0].payload).unwrap();
    assert_eq!(payload.cause, ezsdr_radio::payloads::RxOverflowCause::Overrun);
    let map = &capture_of(&manifest, "rec").continuity[0];
    let gap = map.gaps.iter().find(|g| g.cause == ezsdr_kernel::stream::GapCause::OverflowRestart {}).expect("an overflow_restart gap");
    assert_eq!(gap.lost, Some(gap.len));
    assert_eq!(payload.lost, gap.len);
    manifest
}

/// B6: a timed burst heard by a timed capture on one device (v3 behaviour 3), then a
/// repeat captured back to back across its wraps (v3 behaviour 1).
pub fn rehearse_txrx_and_repeat(device: Arc<dyn Device>, exact: bool) -> (Manifest, Manifest) {
    let wave = pn(1_000);
    let (bytes, waveform) = waveform_of(&wave);
    let capture = |spec: &mut Json, offset: i64, n: i64| {
        spec["schedule"].as_array_mut().unwrap().push(json!({
            "at": { "clock": "radio", "offset_ticks": offset },
            "action": { "kind": "command", "target": serde_json::to_value(output("rec")).unwrap(),
                        "ns": "sink", "verb": "capture", "params": { "sink.capture_samples": n } }
        }));
    };
    let dir = TempDir::new();
    let mut burst = with_burst(with_tx(receive_spec(1, 1e6, bench_hz(&*device), None), 1e6), &waveform, false, "drop_and_flag", 10_000);
    capture(&mut burst, 10_000, 5_000);
    let inputs = BTreeMap::from([(waveform.hash.clone(), bytes.clone())]);
    let heard = captured(spec_run(&burst, &bench_profile(&*device, &dir, json!({}), bench_envelope(&*device), false), device.clone(), inputs.clone()));
    require_stream_timing(&heard, "B6 single-burst loopback", true);
    // The finite burst's own acknowledgement (a Run that drops every report has no fault), and a capture of codes' values (#74 S3c).
    assert!(n74smoke::acks(&heard, 10_000, wave.len(), 1e6) >= 1, "the finite burst's BurstAck never arrived: async {}", section(&heard, "async"));
    let samples = read_capture(&capture_of(&heard, "rec"), 1).remove(0);
    sc16::assert_on_grid(&samples, "B6 burst");
    if !exact {
        diagnose("B6 burst", &samples, &wave);
    }
    let at = if exact { exactly(&samples, &wave) } else { correlate(&samples, &wave) }
        .unwrap_or_else(|| panic!("the burst's correlation peak: async {} TIME_ERROR {:?}", section(&heard, "async"), events_of(&heard, "radio.TIME_ERROR")));
    if exact {
        assert_eq!(at, 0, "the burst at T0 + 10 000 samples is received at sample 10 000");
    }
    println!("B6: transmit-to-receive delay {at} samples");
    let dir = TempDir::new();
    let mut repeat = with_burst(with_tx(receive_spec(1, 1e6, bench_hz(&*device), None), 1e6), &waveform, true, "send_asap_and_flag", 1_000);
    capture(&mut repeat, 1_000, 4_000);
    let looped = captured(spec_run(&repeat, &bench_profile(&*device, &dir, json!({}), bench_envelope(&*device), false), device, inputs));
    require_stream_timing(&looped, "B6 repeat loopback", true);
    let samples = read_capture(&capture_of(&looped, "rec"), 1).remove(0);
    sc16::assert_on_grid(&samples, "B6 repeat");
    if !exact {
        diagnose("B6 repeat", &samples, &wave);
    }
    let start = if exact { 0 } else { correlate(&samples, &wave).expect("the repeat is heard") };
    for (i, sample) in samples[start..samples.len() - wave.len()].iter().enumerate() {
        if exact {
            assert_eq!(*sample, wave[i % wave.len()], "sample {i}: async {} TIME_ERROR {:?}", section(&looped, "async"), events_of(&looped, "radio.TIME_ERROR"));
        }
    }
    if !exact {
        // Back to back through a cable: every period after the first peak correlates with
        // the waveform at the same gain and phase (a gap or a slip would break one).
        let periods = back_to_back(&samples, &wave, start % wave.len());
        let first = periods[0];
        println!("B6 repeat: {} whole periods from sample {} (offset, gain, phase °): {periods:?}", periods.len(), start % wave.len());
        for (at, gain, phase) in &periods {
            assert!(
                *gain > 0.5 * first.1 && (phase - first.2 + 540.0).rem_euclid(360.0) - 180.0 < 20.0 && (phase - first.2 + 540.0).rem_euclid(360.0) - 180.0 > -20.0,
                "the repeat is not back to back at sample {at}: {periods:?}"
            );
        }
    }
    assert!(events_of(&looped, "radio.TX_UNDERFLOW").is_empty());
    (heard, looped)
}

/// The retune B7 expects the envelope to refuse: outside every bench band (999–1001 MHz at 1 GHz, 2.449–2.451 GHz at the CBX's 2.45 GHz).
pub const RETUNE_HZ: f64 = 1.5e9;

/// Whether `hz` lies outside every `allowed_bands` entry of a `radio.rf_envelope` value.
pub fn outside_every_band(envelope: &Json, hz: f64) -> bool {
    envelope["allowed_bands"].as_array().is_some_and(|bands| bands.iter().all(|band| !(band["lo_hz"].as_f64().unwrap() <= hz && hz <= band["hi_hz"].as_f64().unwrap())))
}

/// B7's shape from Rust: a Session that asks for transmit at connect, repeats a waveform,
/// captures it ahead of the Run's time (EA-17), and is refused a retune outside the envelope
/// during the Run (§58 #16).
pub fn rehearse_session_loopback(device: Arc<dyn Device>, exact: bool) -> Manifest {
    let dir = TempDir::new();
    let envelope = bench_envelope(&*device);
    // Before anything transmits: the refused retune must lie outside every band the envelope has (RM-19 admits a range inside any band).
    assert!(outside_every_band(&envelope["radio.rf_envelope"], RETUNE_HZ), "the refused retune {RETUNE_HZ} Hz lies inside a band of {envelope}");
    let profile = bench_profile(&*device, &dir, json!({}), envelope, true);
    let mut run = session_with(&profile, device, &rx0_tx0(&profile));
    past_t0(&mut run, ms(1));
    past_tx_origin(&mut run);
    let wave = pn(1_000);
    let (bytes, _) = waveform_of(&wave);
    assert!(admitted(&run.submit(verb("start_repeat", resource("radio/tx/s0"), None, &[]), Some(&bytes)).unwrap()));
    let at = after_ticks(&run, ms(50));
    assert!(admitted(&run.submit(verb("capture", output("rec"), Some(at), &[("sink.capture_samples", Value::from(5_000))]), None).unwrap()));
    let horizon = after_ticks(&run, ms(3_000));
    let _ = run.wait_for(&[kind("sink.CAPTURE_WRITTEN")], 0, horizon);
    let refused = run.submit(set("radio.tx.c0.frequency_hz", Value::num(RETUNE_HZ).unwrap()), None).unwrap();
    assert!(matches!(&refused.outcome, Outcome::Rejected { violations } if violations.iter().any(|violation| violation.check.as_str() == "radio.rf_envelope")), "{refused:?}");
    if !exact {
        println!("B7 refused: {:?}", refused.outcome);
    }
    let manifest = run.finish();
    require_stream_timing(&manifest, "B7 session loopback", true);
    let samples = read_capture(&capture_of(&manifest, "rec"), 1).remove(0);
    if !exact {
        diagnose("B7 capture", &samples, &wave);
        println!("B7 capture asked at {at:?}; artifact {:?}", capture_of(&manifest, "rec").continuity);
        println!("B7 sample clocks: {:?}", manifest.clocks.sample_clocks);
    }
    let found = if exact { exactly(&samples, &wave) } else { correlate(&samples, &wave) };
    assert!(found.is_some(), "the loopback holds the waveform");
    let errors = events_of(&manifest, "radio.TIME_ERROR");
    if exact {
        // On the fake, under a test binary's parallel load, the untimed repeat can miss
        // the delivery allowance and move (Review L, P1-8; Review M's runs saw 2.09 ms).
        // K6 itself is `ur_21_an_untimed_send_is_placed_after_its_delivery`'s; here a
        // device-late burst, or a move beyond the whole 5 ms lead, fails.
        let payloads: Vec<TimeErrorPayload> = errors.iter().map(|e| serde_json::from_value(e.payload.clone()).unwrap()).collect();
        let lead = ezsdr_radio_uhd::profile::DEVICE_LEAD_NS + ezsdr_radio_uhd::profile::DELIVERY_ALLOWANCE_NS;
        assert!(payloads.iter().all(|p| p.outcome != TimeErrorOutcome::LateAtDevice && p.late_by_ns.is_some_and(|late| late <= lead)), "spike K6: {payloads:?}");
    } else {
        assert!(errors.is_empty(), "no TIME_ERROR (spike K6): {errors:?}");
    }
    manifest
}

pub fn after_ticks(run: &Run, ticks: i64) -> TimePoint {
    let now = run.now();
    TimePoint::new(now.domain(), now.ticks_in(now.domain()).unwrap() + ticks)
}

/// The transmit sample `lead` root ticks from now, on the running transmit clock.
pub fn tx_at(run: &Run, lead: i64) -> TimePoint {
    let clock = run.sample_clocks().into_iter().rev().find(|r| r.stream().is_some_and(|s| s.to_string().ends_with("usrp/tx/s0")) && r.ended_at.is_none()).unwrap();
    let n = clock.root_ticks_per_tick.num() as i64;
    TimePoint::new(clock.domain, (run.now().ticks_in(clock.root).unwrap() + lead - clock.origin.ticks_in(clock.root).unwrap() + n - 1).div_euclid(n))
}

/// The phase of the one 1 ms burst of `wave` in the `rec` capture of `manifest`, in degrees, or why none was read (INCONCLUSIVE):
/// a gap, a late burst, a missing or mistimed waveform, a weak loop or a phase that moves across the burst. The capture is
/// 10 000 samples and the burst begins 5 000 samples into it, the loop's delay (35 to 44 samples, B6) later, give or take the instants' rounding.
pub fn ma1_phase(manifest: &Manifest, wave: &[(f32, f32)]) -> Result<f64, String> {
    let artifact = capture_of(manifest, "rec");
    if artifact.continuity.len() != 1 {
        return Err(format!("the capture has {} stretches, not one (a gap)", artifact.continuity.len()));
    }
    if !events_of(manifest, "radio.TIME_ERROR").is_empty() {
        return Err("the burst was late (TIME_ERROR)".to_owned());
    }
    let samples = read_capture(&artifact, 1).remove(0);
    if samples.len() < 10_000 {
        return Err(format!("the capture holds {} of 10 000 samples", samples.len()));
    }
    let offset = correlate(&samples, wave).ok_or("no waveform peak in the capture (the loopback is weak or the burst is missing)")?;
    if !(4_950..5_150).contains(&offset) {
        return Err(format!("the waveform is at sample {offset}, not at the burst's time (4 950 to 5 150)"));
    }
    let phase = tone::burst_phase(&samples, wave, offset).ok_or("the capture does not hold the whole burst")?;
    tone::phase_verdict(&phase)
}

/// One run of the MA-1 probe: a Session asks at connect for the receive and the transmit frequency at the bench frequency plus
/// 300 kHz, where the receive one is applied untimed (UR-24, D9a) and the transmit one by the enable's configuration; then one
/// 1 ms burst is sent and captured, and its phase against the known waveform is returned (`ma1_phase`). A Run-time retune no
/// longer exists (note 47 stage 2), so the timed way of the old probe is gone.
pub fn ma1_run(device: Arc<dyn Device>, wave: &[(f32, f32)], bytes: &[u8]) -> Result<f64, String> {
    let dir = TempDir::new();
    let hz = bench_hz(&*device);
    let f_new = hz + 300e3;
    assert!(SAFE_TX_HZ.contains(&f_new), "bench.md RF safety: {f_new} Hz is outside SAFE_TX_HZ (the probe is for slot A's OBX or UBX at 1 GHz)");
    let envelope = bench_envelope(&*device);
    let profile = bench_profile(&*device, &dir, json!({}), envelope, true);
    let f_new = Scalar::try_from(f_new).unwrap();
    let initial = with_initial(rx0_tx0(&profile), &[("radio.rx.c0.frequency_hz", f_new.clone()), ("radio.tx.c0.frequency_hz", f_new)]);
    let mut run = session_with(&profile, device, &initial);
    past_t0(&mut run, ms(1));
    past_tx_origin(&mut run);
    // Both instants are read before either is submitted, so that a slow submit does not move the burst in the capture.
    let (at, capture_at) = (tx_at(&run, ms(30)), after_ticks(&run, ms(25)));
    assert!(admitted(&run.submit(verb("send", resource("radio/tx/s0"), Some(at), &[]), Some(bytes)).unwrap()));
    assert!(admitted(&run.submit(verb("capture", output("rec"), Some(capture_at), &[("sink.capture_samples", Value::from(10_000))]), None).unwrap()));
    let horizon = after_ticks(&run, ms(3_000));
    let _ = run.wait_for(&[kind("sink.CAPTURE_WRITTEN")], 0, horizon);
    let manifest = run.finish();
    ma1_phase(&manifest, wave)
}

// ---------------------------------------------------------------- the rehearsal's lateness rule (note 51 stage 2c, §5.3b)

/// What a rehearsal does with one trial (`Rehearsal::classify`).
#[derive(Debug, PartialEq, Eq)]
pub enum Class {
    /// The Kernel did not admit an Action of the trial (§5.3 priority 2): a plain failure, read before any evidence.
    Refused(String),
    /// The trial carries evidence of host lateness (`iii::late_evidence`): it is not judged.
    Skip(String),
    Judge,
}

/// The trials of one rehearsal test. A trial with lateness evidence is not judged and its reason is kept; `finish` then writes the `EZSDR-TIMING:`
/// marker once and fails, so the runners re-run the test alone (`mutate.py`, `gate.py`). A plain failure panics at its trial, before any marker.
pub struct Rehearsal {
    skipped: Vec<String>,
}

impl Rehearsal {
    pub fn new() -> Rehearsal {
        Rehearsal { skipped: Vec::new() }
    }

    /// Pure: the Kernel's refusal of any Action of the trial first, then the lateness evidence, else the trial is judged.
    pub fn classify(lateness: &iii::Lateness) -> Class {
        if let Some(tone::Verdict::Fail(text)) = iii::kernel_refused(lateness) {
            return Class::Refused(text);
        }
        if let Some(why) = iii::late_evidence(lateness) {
            return Class::Skip(why);
        }
        Class::Judge
    }

    /// Runs `judge` unless the trial is refused (a panic naming `label`) or carries evidence (kept for `finish`). `judge` holds everything that reads the
    /// trial's data, its asserts included; it returns nothing, so there is no verdict a test could drop.
    pub fn trial(&mut self, label: &str, lateness: &iii::Lateness, judge: impl FnOnce()) {
        match Self::classify(lateness) {
            Class::Refused(text) => panic!("{label}: {text}"),
            Class::Skip(why) => self.skipped.push(format!("{label}: {why}")),
            Class::Judge => judge(),
        }
    }

    /// `None` when every trial was judged, else the marker's text: each skipped trial with its reason.
    pub fn finish_text(&self) -> Option<String> {
        (!self.skipped.is_empty()).then(|| format!("{} trial(s) carry evidence of host lateness and were not judged: {}", self.skipped.len(), self.skipped.join("; ")))
    }

    /// Writes the marker and fails when a trial was skipped.
    pub fn finish(self) {
        if let Some(text) = self.finish_text() {
            timing(&text);
            panic!("{text}");
        }
    }
}

#[cfg(test)]
mod rehearsal_tests {
    use super::iii::{Booked, Faults, Lateness};
    use super::tone::Verdict;
    use super::*;
    use std::cell::Cell;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn booked(what: &'static str, deadline: Option<i64>, stamp: i64, admitted: bool) -> Booked {
        Booked { what, deadline, stamp, admitted, detail: None }
    }

    fn on_time() -> Lateness {
        Lateness { time_errors: vec![], booked: vec![booked("head", Some(100), 100, true), booked("tone", Some(200), 150, true)] }
    }

    fn dropped() -> Lateness {
        Lateness { time_errors: vec![("late".to_owned(), "drop".to_owned())], booked: on_time().booked }
    }

    fn entry(ticks: i64, admitted: bool) -> ezsdr_kernel::session::LogEntry {
        ezsdr_kernel::session::LogEntry {
            seq: 0,
            time: TimePoint::new(ClockDomainId::local(1), ticks),
            action: SessionAction::Stop { target: None },
            waveform: None,
            outcome: if admitted { Outcome::Admitted { coercions: vec![], warnings: vec![], dispatched: vec![], at: None } } else { Outcome::Rejected { violations: vec![] } },
        }
    }

    fn panic_text(result: std::thread::Result<()>) -> String {
        let payload = result.expect_err("the trial should have panicked");
        payload.downcast_ref::<String>().cloned().or_else(|| payload.downcast_ref::<&str>().map(|text| (*text).to_owned())).unwrap_or_default()
    }

    #[test]
    fn a_trial_whose_only_time_error_is_late_at_device_is_judged_and_fails_unmarked() {
        let lateness = Lateness { time_errors: vec![("late".to_owned(), "late_at_device".to_owned())], booked: on_time().booked };
        let mut rehearsal = Rehearsal::new();
        let mut recorded = None;
        rehearsal.trial("t", &lateness, || recorded = Some(Verdict::Fail("the hand-over was late at the device".to_owned())));
        assert!(matches!(recorded, Some(Verdict::Fail(_))), "the closure ran and its verdict is the trial's: {recorded:?}");
        assert_eq!(rehearsal.finish_text(), None, "no marker: the failure is the trial's own");
    }

    #[test]
    fn rehearsal_skips_a_trial_with_evidence_and_never_runs_its_verdict() {
        let ran = Cell::new(false);
        let mut rehearsal = Rehearsal::new();
        rehearsal.trial("held", &dropped(), || ran.set(true));
        assert!(!ran.get(), "the verdict of a trial with evidence is not computed");
        let text = rehearsal.finish_text().expect("one trial was skipped");
        assert!(text.contains("held") && text.contains("outcome drop"), "{text}");
    }

    #[test]
    fn an_on_time_trial_with_an_underflow_is_judged_and_fails() {
        let mut rehearsal = Rehearsal::new();
        let mut recorded = None;
        rehearsal.trial("t", &on_time(), || recorded = Some(iii::fault_verdict(Faults { time_errors: 0, underflows: 1, async_faults: 0 }, 0)));
        assert!(matches!(recorded, Some(Verdict::Fail(_))), "{recorded:?}");
        assert_eq!(rehearsal.finish_text(), None);
    }

    #[test]
    fn an_on_time_trial_with_another_actions_time_error_cause_unclosed_burst_is_judged_and_fails() {
        let lateness = Lateness { time_errors: vec![("unclosed_burst".to_owned(), "drop".to_owned())], booked: on_time().booked };
        let mut rehearsal = Rehearsal::new();
        let mut recorded = None;
        rehearsal.trial("t", &lateness, || recorded = Some(iii::fault_verdict(Faults { time_errors: 1, underflows: 0, async_faults: 0 }, 0)));
        assert!(matches!(recorded, Some(Verdict::Fail(_))), "{recorded:?}");
        assert_eq!(rehearsal.finish_text(), None);
    }

    #[test]
    fn classify_returns_refused_before_skip_before_judge() {
        let refused = |lateness: &Lateness| Lateness { booked: [lateness.booked.clone(), vec![booked("calibration", Some(10), 5, false)]].concat(), ..lateness.clone() };
        assert_eq!(Rehearsal::classify(&on_time()), Class::Judge);
        assert!(matches!(Rehearsal::classify(&dropped()), Class::Skip(_)));
        assert!(matches!(Rehearsal::classify(&refused(&on_time())), Class::Refused(ref text) if text.contains("calibration")));
        assert!(matches!(Rehearsal::classify(&refused(&dropped())), Class::Refused(_)), "a refusal beside evidence is still a refusal");
    }

    #[test]
    fn rehearsal_finish_text_lists_every_skipped_trial() {
        let mut none = Rehearsal::new();
        none.trial("a", &on_time(), || {});
        none.trial("b", &on_time(), || {});
        assert_eq!(none.finish_text(), None);
        let mut some = Rehearsal::new();
        let ran = Cell::new(0);
        some.trial("a", &on_time(), || ran.set(ran.get() + 1));
        some.trial("b", &dropped(), || ran.set(ran.get() + 1));
        some.trial("c", &on_time(), || ran.set(ran.get() + 1));
        assert_eq!(ran.get(), 2, "the trials after a skipped one are judged");
        let text = some.finish_text().expect("b was skipped");
        assert!(text.contains("1 trial(s)") && text.contains("b: ") && !text.contains("a: ") && !text.contains("c: "), "{text}");
        let mut all = Rehearsal::new();
        all.trial("x", &dropped(), || unreachable!());
        all.trial("y", &dropped(), || unreachable!());
        let text = all.finish_text().expect("both were skipped");
        assert!(text.contains("2 trial(s)") && text.contains("x: ") && text.contains("y: "), "{text}");
    }

    #[test]
    fn a_refused_action_beside_lateness_evidence_fails_unmarked() {
        let lateness = Lateness { booked: [on_time().booked, vec![booked("calibration", Some(10), 5, false)]].concat(), ..dropped() };
        let mut rehearsal = Rehearsal::new();
        let ran = Cell::new(false);
        let text = panic_text(catch_unwind(AssertUnwindSafe(|| rehearsal.trial("front", &lateness, || ran.set(true)))));
        assert!(text.contains("front") && text.contains("calibration"), "{text}");
        assert!(!ran.get(), "the closure does not decide a refused trial");
        assert_eq!(rehearsal.finish_text(), None, "a refusal writes no marker");
    }

    #[test]
    fn an_earlier_action_rejected_while_the_head_and_the_tone_are_admitted_fails_unmarked() {
        let lateness = Lateness {
            time_errors: vec![],
            booked: vec![booked("capture", Some(50), 40, true), booked("calibration", Some(100), 90, false), booked("head", Some(200), 150, true), booked("tone", Some(300), 250, true)],
        };
        let mut rehearsal = Rehearsal::new();
        let ran = Cell::new(false);
        let closure = || {
            let outcome = Verdict::Inconclusive("the fake shows no tone".to_owned());
            assert!(!matches!(outcome, Verdict::Fail(_)));
            ran.set(true);
        };
        let text = panic_text(catch_unwind(AssertUnwindSafe(|| rehearsal.trial("front", &lateness, closure))));
        assert!(text.contains("calibration"), "{text}");
        assert!(!ran.get());
        assert_eq!(rehearsal.finish_text(), None);
    }

    #[test]
    fn a_stop_submit_that_returns_err_fails_with_the_error() {
        let mut lateness = Lateness::default();
        lateness.book_submit("stop", None, Err::<ezsdr_kernel::session::LogEntry, _>("boom"));
        let refused = iii::kernel_refused(&lateness);
        assert!(matches!(refused, Some(Verdict::Fail(ref text)) if text.contains("stop") && text.contains("boom")), "{refused:?}");
        let with_evidence = Lateness { time_errors: vec![("late".to_owned(), "drop".to_owned())], ..lateness };
        let mut rehearsal = Rehearsal::new();
        let ran = Cell::new(false);
        let text = panic_text(catch_unwind(AssertUnwindSafe(|| rehearsal.trial("switch", &with_evidence, || ran.set(true)))));
        assert!(text.contains("switch") && text.contains("stop") && text.contains("boom"), "{text}");
        assert!(!ran.get());
        assert_eq!(rehearsal.finish_text(), None);
        let mut ok = Lateness::default();
        ok.book_submit("stop", None, Ok::<_, String>(entry(100, true)));
        assert!(iii::kernel_refused(&ok).is_none() && iii::late_evidence(&ok).is_none(), "a Stop the Kernel took, booked untimed: neither refused nor late");
    }

    #[test]
    fn book_reads_the_kernels_stamp_and_admission_from_the_entry() {
        let mut lateness = Lateness::default();
        lateness.book("on time", Some(100), &entry(100, true));
        assert!(iii::late_evidence(&lateness).is_none() && iii::kernel_refused(&lateness).is_none());
        lateness.book("late", Some(100), &entry(101, true));
        assert!(iii::late_evidence(&lateness).is_some_and(|why| why.contains("late")));
        lateness.book("rejected", None, &entry(0, false));
        assert!(iii::kernel_refused(&lateness).is_some_and(|verdict| matches!(verdict, Verdict::Fail(text) if text.contains("rejected"))));
    }

    #[test]
    fn the_test_side_literals_equal_the_profile() {
        assert_eq!(iii::WINDOW_LEAD_NS, ezsdr_radio_uhd::profile::DEVICE_LEAD_NS);
        assert_eq!(iii::JOIN_LEAD_NS, ezsdr_radio_uhd::profile::DEVICE_LEAD_NS + ezsdr_radio_uhd::profile::DELIVERY_ALLOWANCE_NS);
        assert_eq!(iii::JOIN_LEAD_NS, ezsdr_radio::x3xx::timing().min_timed_command_lead_ns);
        assert_eq!(iii::IN_FLIGHT_NS, ezsdr_radio::x3xx::timing().tx_in_flight_ns);
    }
}
