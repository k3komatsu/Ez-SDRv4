//! `UhdRadio`: the Radio Provider role of `ezsdr.radio.uhd` (UR-5, UR-10…UR-16,
//! UR-26, UR-30). It is not stepped; three threads of its own do the work.

mod control;
pub(crate) mod core;
mod devices;
/// VH-8's seeded sequences (spec 22), shared with the other crates' tests by path.
#[cfg(test)]
#[path = "../../../ezsdr-radio/tests/generator/mod.rs"]
pub(crate) mod generator;
mod mode;
mod replay;
mod rx;
#[cfg(test)]
mod test_support;
mod tx;

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Sender};
use std::thread::JoinHandle;
use std::time::{Duration as Wall, Instant};

use ezsdr_hostmem::HOST_MEMORY;
use ezsdr_kernel::binding::Binding;
use ezsdr_kernel::event::{EventSource, Severity};
use ezsdr_kernel::id::{ClockDomainId, ResourceId};
use ezsdr_kernel::module_api::{ActionReceiver, CoerceReport, Driving, Endpoint, ExecutionClass, ModuleError, ModuleErrorKind, PrepareContext, Provider, ProviderInstance, Requested, Role, StopMode};
use ezsdr_kernel::plan::{Fragment, PrepareReport};
use ezsdr_kernel::spec::{Constraint, Ident, Key, Namespace, Scalar, Value};
use ezsdr_kernel::stream::BackPressure;
use ezsdr_kernel::time::{Duration, SampleClockHandle, TimePoint};
use ezsdr_radio::channels;
use ezsdr_radio::kinds;
use ezsdr_radio::payloads::LateCommandPayload;
use ezsdr_radio::timeline::Channels;
use ezsdr_radio::x3xx;
use serde_json::{Value as Json, json};

use self::control::Control;
use self::core::{Clock, Core, lock, stream_key};
pub use self::devices::{OneDevice, at_device, devices, distinct_serials, identify, open_args};
use self::mode::DescriptionExt;
use self::rx::{Rx, RxCmd};
use self::tx::{Tx, TxCmd};
use crate::bundle::Bundle;
use crate::device::{Device, Dir, Settings};
use crate::profile::{self, MASTER_CLOCK_HZ};

fn rejected(message: impl Into<String>) -> ModuleError {
    ModuleError::rejected(message)
}

/// The refusal `arm` gives a failed open (UR-13). A rate refusal from `check_rates` already
/// carries its `UR-13:` label, which is not doubled; the device is named after it at several devices when it is known (UR-13b).
fn open_refusal(devices: usize, error: crate::device::DeviceError) -> String {
    let reason = error.message.strip_prefix("UR-13: ").unwrap_or(&error.message);
    format!("UR-13: {}", error.device.map_or_else(|| reason.to_owned(), |i| at_device(devices, i, reason)))
}

/// The refusal `prepare` and `arm` make from a device error, after a loss it carries is published (UR-29): `cleanup` then makes no device call.
fn refuse(core: &Core, error: crate::device::DeviceError, text: impl FnOnce(crate::device::DeviceError) -> String) -> ModuleError {
    core.publish_loss(&error);
    rejected(text(error))
}

/// `ezsdr.radio.uhd.<suffix>`; the Kernel files it under the instance's source root (RS-39).
fn section(suffix: &str) -> Namespace {
    Namespace::parse(&format!("ezsdr.radio.uhd.{suffix}")).expect("a section name")
}

fn description_surfaces(description: &channels::Description, id: &ResourceId) -> (ezsdr_kernel::module_api::Resource, Option<Duration>, Json) {
    let timing = description.timing;
    (
        description.tree(id, HOST_MEMORY),
        (timing.min_timed_command_lead_ns > 0).then(|| Duration::new(ClockDomainId::HOST_MONOTONIC, timing.min_timed_command_lead_ns)),
        serde_json::to_value(description.envelope()).expect("an envelope"),
    )
}

const JOIN_BOUND: Wall = Wall::from_secs(1);

/// A point in `stop`'s stages that a unit test hooks (nothing outside the test build); `finished` reads whether a thread of the stage has ended.
#[cfg(test)]
enum JoinPoint<'a> {
    /// Before the `Shutdown`s of `dir` are sent.
    Sending { dir: Dir },
    /// After every `Shutdown` of `dir` was sent, before its stage begins.
    Enqueued { dir: Dir },
    /// A stage of `names` (those present) begins.
    Begun { names: &'a [String], finished: &'a dyn Fn(&str) -> bool },
    /// The stage found a thread unfinished before its bound ended, and is about to wait.
    Polled { names: &'a [String], round: usize, finished: &'a dyn Fn(&str) -> bool },
    /// `name` was recorded as not joined.
    Noted { names: &'a [String], name: &'a str, finished: &'a dyn Fn(&str) -> bool },
}

/// Whether the stage's thread `name` has ended (a thread already joined has); a name the stage was not given is a test's mistake.
#[cfg(test)]
fn stage_finished(stage: &[(String, Option<JoinHandle<()>>)], name: &str) -> bool {
    let (_, handle) = stage.iter().find(|(n, _)| n == name).unwrap_or_else(|| panic!("{name} is not in this stage"));
    handle.as_ref().is_none_or(JoinHandle::is_finished)
}

#[cfg(test)]
type JoinHook = dyn for<'a> Fn(&JoinPoint<'a>) + Send + Sync;

/// The test build's clock and points for the join stages: both unset is production.
#[cfg(test)]
#[derive(Default)]
struct JoinSeam {
    now: Option<Arc<dyn Fn() -> Instant + Send + Sync>>,
    at: Option<Arc<JoinHook>>,
}

/// A receive stream's owner thread (UR-15, design 33 D15): one per declared stream, in
/// both key sets.
fn rx_name(k: usize) -> String {
    format!("uhd-rx-s{k}")
}

/// A transmit stream's owner thread (UR-15, design 33 D15).
fn tx_name(k: usize) -> String {
    format!("uhd-tx-s{k}")
}

/// A stream the layout has, as `prepare` declared it (RM-29, UR-12): its number, the
/// SampleClock handle when it has channels, its channel set, and the transmit clock `arm`
/// registered at its origin (UR-13).
#[derive(Clone)]
struct PreparedStream {
    k: usize,
    handle: Option<SampleClockHandle>,
    channels: Channels,
    clock: Option<Clock>,
}

struct Prepared {
    core: Arc<Core>,
    actions: Arc<dyn ActionReceiver>,
    config: BTreeMap<Key, Value>,
    /// One entry per receive stream of the layout (RM-29).
    rx: Vec<PreparedStream>,
    /// One entry per transmit stream of the layout.
    tx: Vec<PreparedStream>,
}

struct Running {
    /// One sender per transmit stream: `Provider::stop` shuts every transmit stream down
    /// before the first receive one (RM-16, design 33 D15).
    to_tx: Vec<Sender<TxCmd>>,
    /// One sender per receive stream.
    to_rx: Vec<Sender<RxCmd>>,
    threads: Vec<(String, JoinHandle<()>)>,
}

/// The serials of the live `UhdRadio`s of this process (UR-5, design 33 D5): a second
/// binding of one device is refused before it touches the device, and dropping the
/// instance releases its serial.
fn serials() -> &'static std::sync::Mutex<BTreeSet<String>> {
    static SERIALS: std::sync::OnceLock<std::sync::Mutex<BTreeSet<String>>> = std::sync::OnceLock::new();
    SERIALS.get_or_init(|| std::sync::Mutex::new(BTreeSet::new()))
}

/// One live instance's hold on a device's serial (UR-5): the check and the insert under
/// one lock (`register_serial`, so that two threads cannot both pass), the release on
/// drop — the device need not be reachable then.
struct SerialGuard {
    serial: String,
}

impl Drop for SerialGuard {
    fn drop(&mut self) {
        serials().lock().unwrap_or_else(|e| e.into_inner()).remove(&self.serial);
    }
}

/// Registers `serial` for one live `UhdRadio`, or refuses a second (UR-5, design 33 D5): the refusal without its `UR-5: ` prefix, which the caller gives the device's name.
fn register_serial(serial: &str) -> Result<SerialGuard, String> {
    let mut live = serials().lock().unwrap_or_else(|e| e.into_inner());
    if !live.insert(serial.to_owned()) {
        return Err(format!("the serial {serial} is already bound by a live ezsdr.radio.uhd instance"));
    }
    drop(live);
    Ok(SerialGuard { serial: serial.to_owned() })
}

/// The subdev spec markup of a direction's elements (UR-5, H2): `<slot>:<front end>` per
/// element, in the layout's order, one ASCII space between them (design 33 D5).
fn subdev_markup(elements: &[(x3xx::Slot, u32)]) -> String {
    elements.iter().map(|(slot, fe)| format!("{}:{fe}", if *slot == x3xx::Slot::A { "A" } else { "B" })).collect::<Vec<_>>().join(" ")
}

/// UR-5 (design 33 D5): whether the device's front end name `found` is the layout's
/// element — its board's name as UHD begins it, and, for a Basic/LF board, the front end
/// number its name carries (`BasicRX (1)`, `db_basic_and_lf.cpp:101-111`).
fn front_end_matches(element: &channels::Element, found: &str) -> bool {
    match element.front_end.board() {
        Some(board) => found.starts_with(board.uhd_name()),
        None => {
            let base = match element.front_end {
                x3xx::FrontEnd::BasicRx => "BasicRX",
                x3xx::FrontEnd::LfRx => "LFRX",
                x3xx::FrontEnd::BasicTx => "BasicTX",
                x3xx::FrontEnd::LfTx => "LFTX",
                _ => return false,
            };
            found.starts_with(base) && found.contains(&format!("({})", element.frontend))
        }
    }
}

/// The UHD Radio Provider (spec 18).
pub struct UhdRadio {
    instance: ProviderInstance,
    /// The Spec resource this instance is bound to, as `prepare`'s fragment names it (RM-21).
    resource: String,
    device: Arc<Bundle>,
    /// Each device's `clock_source`, in `args` order: which devices' references `arm` checks and the clock poll monitors (UR-13, UR-27).
    clock_sources: Vec<String>,
    /// The epoch of the root its own Authority registers (UR-6).
    epoch: ezsdr_kernel::time::EpochRef,
    /// The description built from this binding's layout (RM-29).
    description: channels::Description,
    /// Rows of each kind the Module keeps per section (UR-5's `record_rows_per_kind`, UR-30).
    record_rows: usize,
    /// RM-41's `tx_booked_bytes`: the bound on each transmit stream's scheduled generated bytes (UR-5).
    tx_booked_bytes: u64,
    /// The margin `m` a measurement Run replaced UR-22's with (`with_measurement_resume_margin`); `None` is the profile's.
    resume_margin_ns: Option<i64>,
    /// Its hold on every device's serial (UR-5): released when this instance drops.
    _serials: Vec<SerialGuard>,
    rx_stall: Option<(Wall, Wall)>,
    #[cfg(test)]
    fail_next_rx_spawn: bool,
    /// The clock and the points a unit test drives the join stages with (nothing outside the test build).
    #[cfg(test)]
    join_seam: JoinSeam,
    /// The first open's error when the device was opened again on it (UR-7's reopen).
    reopened: Option<String>,
    prepare_called: bool,
    prepared: Option<Prepared>,
    running: Option<Running>,
    stopped: bool,
    cleaned: bool,
    detached: BTreeSet<String>,
}

/// The rows of each kind the Module keeps per section (UR-5, UR-30): the binding's `record_rows_per_kind`, an Int in 1..=100000, else 1000. Pure and
/// device-free, so that the server refuses a bad value before it opens the device.
pub fn record_rows_per_kind(binding: &Binding) -> Result<usize, ModuleError> {
    ezsdr_radio::records::rows_per_kind(&binding.selector, "UR-5").map_err(rejected)
}

/// RM-41's bound on each transmit stream's scheduled, not yet played generated bytes (UR-5): the binding's `tx_booked_bytes`, an Int >= 1, else 1 GiB. Pure and
/// device-free, so that the server refuses a bad value before it opens the device.
pub fn tx_booked_bytes(binding: &Binding) -> Result<u64, ModuleError> {
    ezsdr_radio::records::tx_booked_bytes(&binding.selector, "UR-5").map_err(rejected)
}

/// The layout the binding's selector describes for `devices` devices (UR-5, RM-28): pure and device-free, so that the server refuses a bad layout before it opens a device.
pub fn layout(binding: &Binding, devices: usize) -> Result<channels::Layout, ModuleError> {
    let layout = channels::from_selector_with(&binding.selector, devices).map_err(|why| rejected(format!("UR-5: {why}")))?;
    Ok(layout)
}

/// The selector's keys are all keys of this Module (UR-5): pure and device-free, so that the server refuses a typo before it opens the device.
pub fn check_selector(binding: &Binding) -> Result<(), ModuleError> {
    let allowed: Vec<&str> = x3xx::SELECTOR_KEYS.into_iter().chain(["args", "id", "clock_source", "time_source", "block_len", "reopen_on_unlock", "record_rows_per_kind", "tx_booked_bytes"]).collect();
    match binding.selector.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(name) => Err(rejected(format!("UR-5: unsupported selector key `{name}`{}", x3xx::removed_key(name.as_str()).unwrap_or_default()))),
        None => Ok(()),
    }
}

/// Refuses any `sim.*` section of an environment with a real radio, `sim.seed` included (UR-12): no Run with one holds a simulated radio (KC-2a), so the section would have no effect.
/// It needs the document alone, so a runtime calls it before it opens a device; `prepare` calls it too, for an embedding that does not.
pub fn check_simulation(environment: &BTreeMap<Namespace, Json>) -> Result<(), ModuleError> {
    let simulation = Namespace::parse("sim").expect("a section name");
    match environment.keys().find(|name| name.is_under(&simulation)) {
        Some(name) => Err(rejected(format!("UR-12: `{name}` has no effect on a real radio; remove it"))),
        None => Ok(()),
    }
}

/// UR-41: refuses a transmit channel in use (RM-30: one `requested` puts in a stream of `description`) when `environment` has no `radio.rf_envelope` section.
/// It needs documents alone, so a runtime calls it before it opens a device; `prepare` calls it too, for an embedding that does not.
pub fn check_rf_envelope(description: &channels::Description, requested: &BTreeMap<Key, Constraint>, environment: &BTreeMap<Namespace, Json>) -> Result<(), ModuleError> {
    if let Some((_, section)) = environment.iter().find(|(name, _)| name.as_str() == ezsdr_radio::RF_ENVELOPE_SECTION) {
        // RM-19's first refusal, here so that it comes before a device opens.
        let envelope: ezsdr_radio::RfEnvelope = serde_json::from_value(section.clone()).map_err(|error| rejected(format!("RM-19: radio.rf_envelope does not parse: {error}")))?;
        return match envelope.allowed_bands.iter().any(|band| band.lo_hz > band.hi_hz) {
            true => Err(rejected("RM-19: radio.rf_envelope has a band with lo_hz above hi_hz")),
            false => Ok(()),
        };
    }
    let id = ResourceId::parse("radio").expect("a valid id");
    let report = description.coerce(&id, &Requested { resource: id.clone(), constraints: requested.clone() })?;
    // A refused request may have dropped the channel's membership from `applied`; it is refused anyway, so say this first.
    let asked = !report.rejected.is_empty()
        && requested.iter().any(|(key, constraint)| key.as_str().starts_with("radio.tx.c") && key.as_str().ends_with(".stream") && !matches!(constraint, Constraint::Eq { value: Scalar::Int(-1) }));
    let mut config = description.defaults();
    config.extend(report.applied.into_iter().filter(|(key, _)| channels::is_configuration(key)));
    if !asked && (0..description.stream_count(Dir::Tx)).all(|k| description.stream_channels(&config, false, k as u32).is_empty()) {
        return Ok(());
    }
    Err(rejected(
        r#"UR-41: a transmit channel of a real radio needs the section radio.rf_envelope in the profile's environment, for example "radio.rf_envelope": {"allowed_bands": [{"lo_hz": 2.40e9, "hi_hz": 2.48e9}], "max_gain_db": 0.0}"#,
    ))
}

/// What a binding's document alone says (UR-5).
struct Parsed {
    devices: Vec<OneDevice>,
    resource: ResourceId,
    block_len: u32,
    record_rows: usize,
    tx_booked_bytes: u64,
    layout: channels::Layout,
}

/// Every check of a binding that needs no device, in `from_binding`'s order: the Module and profile, no feed, the selector's keys and the types and bounds of its values, the device list and the layout.
fn parse_binding(binding: &Binding) -> Result<Parsed, ModuleError> {
    binding.module.resolve_own(&crate::module_ref()).map_err(|why| rejected(format!("UR-5: {why}")))?;
    let Some(needs) = binding.profile.as_ref() else {
        return Err(rejected("UR-5: the binding names no profile; this Module runs x3xx 0.1.0".to_owned()));
    };
    needs.resolve([&profile::profile_ref()]).map_err(|why| rejected(format!("UR-5: {why}")))?;
    if binding.feed.is_some() {
        return Err(rejected("UR-5: a Provider binding carries no feed"));
    }
    check_selector(binding)?;
    let get = |name: &str| binding.selector.get(&Ident::parse(name).expect("a selector key"));
    let string = |name: &str| match get(name) {
        None => Ok(None),
        Some(Value::Scalar(Scalar::Str(s))) => Ok(Some(s.clone())),
        Some(_) => Err(rejected(format!("UR-5: selector `{name}` must be a string"))),
    };
    let devices = devices(binding)?;
    let id = string("id")?.unwrap_or_else(|| "usrp".to_owned());
    let resource = ResourceId::parse(&id).ok().filter(|resource| resource.segments().count() == 1).ok_or_else(|| rejected("UR-5: selector `id` must be one resource segment"))?;
    if get("reopen_on_unlock").is_some_and(|v| !matches!(v, Value::Scalar(Scalar::Bool(_)))) {
        return Err(rejected("UR-5: selector `reopen_on_unlock` must be a Bool"));
    }
    let block_len = match get("block_len") {
        None => profile::DEFAULT_BLOCK_LEN,
        Some(Value::Scalar(Scalar::Int(n))) if (1..=65_536).contains(n) => *n as u32,
        Some(_) => return Err(rejected("UR-5: selector `block_len` must be an Int in 1..=65536")),
    };
    let record_rows = record_rows_per_kind(binding)?;
    let tx_booked_bytes = tx_booked_bytes(binding)?;
    let layout = layout(binding, devices.len())?;
    Ok(Parsed { devices, resource, block_len, record_rows, tx_booked_bytes, layout })
}

/// The checks of `from_binding` that need no device, pure, so that the server refuses a bad document before it opens the device (UR-5): the device list and the description `from_binding` builds too (RM-29, EA-10e).
pub fn check_binding(binding: &Binding) -> Result<(Vec<OneDevice>, channels::Description), ModuleError> {
    parse_binding(binding).map(|parsed| (parsed.devices, channels::Description::new(&parsed.layout, parsed.block_len)))
}

impl UhdRadio {
    /// Builds the Provider from its binding and the devices the runtime opened for it
    /// (UR-5, UR-6, UR-10). The order is the selector, the serials, the master clock, each
    /// device's subdev spec and the front ends (design 33 D5's opening checks).
    pub fn from_binding(binding: &Binding, device: Arc<Bundle>) -> Result<UhdRadio, ModuleError> {
        let Parsed { devices, resource, block_len, record_rows, tx_booked_bytes, layout } = parse_binding(binding)?;
        let n = devices.len();
        let epoch = crate::authority::epoch(&devices);
        // The `Bundle` and the list have one length (UR-5): checked before any device call.
        if device.len() != n {
            return Err(rejected(format!("UR-5: the binding lists {n} devices but the Bundle holds {}", device.len())));
        }
        // A refusal of a device call, naming the device when there are several (UR-5, UR-2: the `Bundle` stamps the device on every error it returns).
        let refused = |e: crate::DeviceError| rejected(format!("UR-5: {}", at_device(n, e.device.unwrap_or(0), &e.message)));
        // UR-5, design 33 D5: the serials are the devices' identity and their first calls: every serial is read, no two elements may name one device, and a serial a live instance
        // already holds is refused before anything is written to a device (H4: a second binding would silently overwrite the first's spec). A refusal drops the guards taken.
        let serials = (0..n).map(|i| device.serial_of(i).map_err(refused)).collect::<Result<Vec<_>, _>>()?;
        distinct_serials(&serials)?;
        let registrations = serials.iter().enumerate().map(|(i, serial)| register_serial(serial).map_err(|why| rejected(format!("UR-5: {}", at_device(n, i, &why))))).collect::<Result<Vec<_>, _>>()?;
        let mcr = device.master_clock_rate();
        if mcr != MASTER_CLOCK_HZ {
            return Err(rejected(format!("UR-5: profile {} needs a 200 MHz master clock; the device runs at {mcr} Hz", x3xx::PROFILE)));
        }
        let description = channels::Description::new(&layout, block_len);
        let channels::Layout::X3xx { rx, tx, .. } = &layout else { unreachable!("UR-5: a UHD binding's layout is x3xx") };
        // UR-5, H1, H2: each device's channel map is set from the layout — one call per direction with elements of that device, `<slot>:<front end>` in logical order — before the
        // channels and front ends are read; a direction a device has no element in keeps its map, and a device no element names sets none and is admitted (a reference-only source).
        let mut subdev_specs = vec![BTreeMap::new(); n];
        for (i, specs) in subdev_specs.iter_mut().enumerate() {
            for (dir, elements) in [(Dir::Rx, rx), (Dir::Tx, tx)] {
                let own: Vec<_> = elements.iter().filter(|element| element.timekeeper as usize == i).map(|element| (element.slot, element.frontend)).collect();
                if own.is_empty() {
                    specs.insert(dir.name().to_owned(), Json::Null);
                    continue;
                }
                let markup = subdev_markup(&own);
                device.set_subdev_spec_of(i, dir, &markup).map_err(refused)?;
                specs.insert(dir.name().to_owned(), json!(markup));
            }
        }
        // The `Bundle` takes each direction's map from the layout: position `c` is on element `c`'s device (UR-2).
        for (dir, elements) in [(Dir::Rx, rx), (Dir::Tx, tx)] {
            if !elements.is_empty() {
                device.set_channel_map(dir, elements.iter().map(|element| element.timekeeper as usize).collect());
            }
        }
        // The layout's front ends must be the device's: UHD clips a tune outside its front
        // end's range without a warning, past the RF envelope's check. Only the layout's
        // channels: slot B empty is a channel on UHD's unknown board. The spec set from the
        // elements above is what makes the device's channels those elements' (H1): a device
        // with fewer refuses the spec itself, with UHD's text.
        for (dir, name, elements) in [(Dir::Rx, "rx", rx), (Dir::Tx, "tx", tx)] {
            for (chan, element) in elements.iter().enumerate() {
                let front_end = device.front_end(dir, chan).map_err(refused)?;
                if !front_end_matches(element, &front_end) {
                    let on = if n > 1 { format!(" (device {})", element.timekeeper) } else { String::new() };
                    return Err(rejected(format!("UR-5: the layout's {name} channel {chan}{on} is `{front_end}`, not `{}` front end {}", element.front_end.name(), element.frontend)));
                }
            }
        }
        // UR-30: the `device` section is a list, one row per device in `args` order, each completed from its own device.
        let mut rows = device.describe();
        for (i, row) in rows.as_array_mut().into_iter().flatten().enumerate() {
            if let Some(row) = row.as_object_mut() {
                row.insert("args".to_owned(), json!(devices[i].args));
                row.insert("serial".to_owned(), json!(serials[i]));
                row.insert("subdev_spec".to_owned(), serde_json::to_value(&subdev_specs[i]).expect("a spec object"));
                row.insert("sources".to_owned(), json!({ "clock_source": devices[i].clock_source, "time_source": devices[i].time_source }));
                row.insert("rates_checked".to_owned(), json!({ "rx": false, "tx": false }));
                // `time_check` is written by `render_time_check`, at the end of `from_binding`: `null` when no check was made.
            }
        }
        let clock_sources = devices.iter().map(|device| device.clock_source.clone()).collect();
        let mut sections = BTreeMap::new();
        sections.insert(section("device"), rows);
        let (tree, min_command_lead, envelope) = description_surfaces(&description, &resource);
        sections.insert(section("envelope"), envelope);
        // RM-42: the bounds' sections are there from construction, so a Run refused at any stage carries the effective values.
        sections.insert(section("limits"), ezsdr_radio::records::limits_section(record_rows, tx_booked_bytes));
        sections.insert(section("record_bound"), json!({ "omitted": {} }));
        sections.insert(section("segments"), json!([]));
        let instance = ProviderInstance {
            id: resource.clone(),
            module: crate::module_ref(),
            profile: Some(profile::profile_ref()),
            tree,
            fidelity: device.fidelity(),
            driving: Driving { stepped: false },
            min_command_lead,
            sections,
        };
        let mut radio = UhdRadio {
            instance,
            device,
            clock_sources,
            epoch,
            description,
            record_rows,
            tx_booked_bytes,
            resume_margin_ns: None,
            _serials: registrations,
            rx_stall: None,
            #[cfg(test)]
            fail_next_rx_spawn: false,
            #[cfg(test)]
            join_seam: JoinSeam::default(),
            reopened: None,
            prepare_called: false,
            resource: String::new(),
            prepared: None,
            running: None,
            stopped: false,
            cleaned: false,
            detached: BTreeSet::new(),
        };
        radio.render_time_check();
        Ok(radio)
    }

    /// Writes each device's `time_check` into the `device` section from the `Bundle`'s current record, `null` when the latest Authority made none (UR-30). `from_binding` calls it, for a
    /// builder that made the Authority first; a builder that makes it after the radio calls it once the Authority is built. The row is in the section from then on, so the Manifest
    /// of every Run has it, however early the Run ended (a Run refused before `prepare` never reaches `cleanup`, and the Kernel reads the section from `instance()`).
    pub fn render_time_check(&mut self) {
        let check = self.device.time_check();
        let Some(rows) = self.instance.sections.get_mut(&section("device")).and_then(Json::as_array_mut) else { return };
        for (i, row) in rows.iter_mut().enumerate() {
            if let Some(row) = row.as_object_mut() {
                row.insert("time_check".to_owned(), check.as_ref().map_or(Json::Null, |c| c.row(i)));
            }
        }
    }

    /// Notes that this device was opened again after the first open's reference did not
    /// lock (UR-7's reopen, done by whoever builds the Assembly): recorded in `timing`.
    pub fn with_reopened(mut self, first_error: String) -> UhdRadio {
        self.reopened = Some(first_error);
        self
    }

    /// Makes uhd-rx stop calling `rx_recv` once, for `duration`, `after` its first
    /// block: a real overflow for bench step B5 (UR-34), on stream 0, the one the current
    /// keys declare. Only Rust code reaches it (GZ-9).
    pub fn with_rx_stall(mut self, after: Wall, duration: Wall) -> UhdRadio {
        self.rx_stall = Some((after, duration));
        self
    }

    /// Replaces the resume margin `m` of UR-22 (10 ms) with `ns` for this instance, for a measurement Run (bench cell C7). Only Rust code reaches it
    /// (GZ-9): no Spec key, Binding selector or environment variable does.
    pub fn with_measurement_resume_margin(mut self, ns: i64) -> UhdRadio {
        assert!(ns >= 0, "a resume margin is not negative");
        self.resume_margin_ns = Some(ns);
        self
    }

    /// Rebuilds this measurement instance with candidate timing values; the ordinary
    /// construction path continues to use the profile's terms.
    pub fn with_measurement_timing(mut self, timing: ezsdr_radio::TimingEnvelope) -> UhdRadio {
        self.description.timing = timing;
        let (tree, min_command_lead, envelope) = description_surfaces(&self.description, &self.instance.id);
        self.instance.tree = tree;
        self.instance.min_command_lead = min_command_lead;
        self.instance.sections.insert(section("envelope"), envelope);
        self
    }

    /// Rebuilds this measurement instance with a candidate PerformanceEnvelope (RM-32), so that a Run can be
    /// admitted above the profile's link limit: an admission ceiling for a measurement, not the link's
    /// capacity. The ordinary construction path continues to use the profile's link.
    pub fn with_measurement_performance(mut self, performance: ezsdr_radio::PerformanceEnvelope) -> UhdRadio {
        self.description.performance = performance;
        let timing = self.description.timing;
        self.with_measurement_timing(timing)
    }

    fn prepared(&self) -> Result<&Prepared, ModuleError> {
        self.prepared.as_ref().ok_or_else(|| rejected("UR-12: prepare must come first"))
    }

    fn spawn(&mut self, core: &Arc<Core>, name: String, body: impl FnOnce() + Send + 'static) -> Result<(), ModuleError> {
        #[cfg(test)]
        if self.fail_next_rx_spawn && name.starts_with("uhd-rx-") {
            self.fail_next_rx_spawn = false;
            return Err(rejected(format!("UR-15: {name}: scripted thread spawn failure")));
        }
        let core_ = core.clone();
        // §4.2, M1: the host clock registers the participant before the thread runs.
        let host = core.device.host();
        let reported = name.clone();
        let handle = host
            .spawn(&name, move || {
                if catch_unwind(AssertUnwindSafe(body)).is_err() {
                    // UR-16: a panic is recorded and ends the device, whichever thread it was.
                    core_.reject_note(json!({ "thread": reported, "reason": "panicked" }));
                    core_.device_lost(None, "a Provider thread panicked");
                }
            })
            .map_err(|e| rejected(format!("UR-15: {name}: {e}")))?;
        if let Some(running) = self.running.as_mut() {
            running.threads.push((name, handle));
        }
        Ok(())
    }

    /// The instant a join stage's deadline and its expiry test read: real time (`Instant::now`) outside a unit test's seam.
    fn join_now(&self) -> Instant {
        #[cfg(test)]
        if let Some(now) = &self.join_seam.now {
            return now();
        }
        Instant::now()
    }

    #[cfg(test)]
    fn join_point(&self, point: JoinPoint<'_>) {
        if let Some(at) = &self.join_seam.at {
            at(&point);
        }
    }

    /// UR-16: the named threads that are present share one bound of real time from the stage's start; one sweep then decides which ended.
    fn join_stage(&mut self, core: &Core, names: &[String]) {
        let Some(running) = self.running.as_mut() else { return };
        let mut stage: Vec<(String, Option<JoinHandle<()>>)> = Vec::new();
        for name in names {
            if let Some(position) = running.threads.iter().position(|(n, _)| n == name) {
                let (name, handle) = running.threads.remove(position);
                stage.push((name, Some(handle)));
            }
        }
        if stage.is_empty() {
            return;
        }
        let until = self.join_now() + JOIN_BOUND;
        #[cfg(test)]
        let present: Vec<String> = stage.iter().map(|(name, _)| name.clone()).collect();
        #[cfg(test)]
        self.join_point(JoinPoint::Begun { names: &present, finished: &|name| stage_finished(&stage, name) });
        let host = core.device.host();
        #[cfg(test)]
        let mut round = 0;
        loop {
            let seen = host.generation();
            if stage.iter().all(|(_, handle)| handle.as_ref().is_some_and(JoinHandle::is_finished)) || self.join_now() >= until {
                break;
            }
            #[cfg(test)]
            {
                self.join_point(JoinPoint::Polled { names: &present, round, finished: &|name| stage_finished(&stage, name) });
                round += 1;
            }
            host.wait(None, Some(Instant::now() + Wall::from_millis(1)), seen);
        }
        let ended: Vec<bool> = stage.iter().map(|(_, handle)| handle.as_ref().is_some_and(JoinHandle::is_finished)).collect();
        for (i, ended) in ended.into_iter().enumerate() {
            if ended {
                if let Some(handle) = stage[i].1.take() {
                    let _ = handle.join();
                }
            } else {
                // UR-16: left detached; its streamer is not closed in cleanup.
                let name = stage[i].0.clone();
                core.reject_note(json!({ "thread": name, "reason": "did not join within 1 s; left detached" }));
                self.detached.insert(name.clone());
                #[cfg(test)]
                self.join_point(JoinPoint::Noted { names: &present, name: &name, finished: &|n| stage_finished(&stage, n) });
            }
        }
    }

    /// Whether each device's reference is checked at `arm` and polled (UR-13, UR-27): the devices whose 10 MHz is not their own.
    fn monitored(&self) -> Vec<bool> {
        self.clock_sources.iter().map(|source| source != "internal").collect()
    }

    fn write_sections(&mut self, core: &Core) {
        core.settle_unresolved_switches();
        core.settle_switches();
        // UR-30: the rows, the counts of what was left out and `record_bound` come from one borrow, so a row written meanwhile (a detached thread) cannot land between them.
        let sections = &mut self.instance.sections;
        for (suffix, value) in lock(&core.rec).written() {
            sections.insert(section(suffix), value);
        }
        // UR-13, UR-30: whether each direction's rate set was compared; the section keeps
        // both fields whatever the answer.
        for (i, row) in sections.get_mut(&section("device")).and_then(Json::as_array_mut).into_iter().flatten().enumerate() {
            if let Some(row) = row.as_object_mut() {
                row.insert("rates_checked".to_owned(), json!({ "rx": core.rates_checked_of(i, Dir::Rx), "tx": core.rates_checked_of(i, Dir::Tx) }));
            }
        }
    }
}

impl Provider for UhdRadio {
    fn instance(&self) -> &ProviderInstance {
        &self.instance
    }

    /// RM-29's coercion over the profile: pure, no device call (UR-11, MA-11).
    fn coerce(&self, request: &Requested) -> Result<CoerceReport, ModuleError> {
        self.description.coerce(&self.instance.id, request)
    }

    fn prepare(&mut self, f: &Fragment, ctx: PrepareContext) -> Result<PrepareReport, ModuleError> {
        if ctx.class != ExecutionClass::Hardware {
            return Err(ModuleError { kind: ModuleErrorKind::Unsupported, message: format!("UR-12: ezsdr.radio.uhd runs Hardware, not {:?}", ctx.class), detail: Json::Null });
        }
        if std::mem::replace(&mut self.prepare_called, true) {
            return Err(rejected("UR-12: prepare was already called; one fragment per instance"));
        }
        self.resource = f.id.to_string();
        if f.instance != crate::module_ref() || f.role != Role::Provider {
            return Err(rejected("UR-12: the fragment is not this Module's Provider"));
        }
        check_simulation(&ctx.environment)?;
        let requested: Requested = f
            .content
            .get("requested")
            .cloned()
            .ok_or_else(|| rejected("UR-12: the fragment has no requested configuration"))
            .and_then(|r| serde_json::from_value(r).map_err(|e| rejected(format!("UR-12: invalid Requested: {e}"))))?;
        let report = self.coerce(&requested)?;
        if let Some(refused) = report.rejected.first() {
            return Err(rejected(format!("UR-12: {}", refused.reason)));
        }
        check_rf_envelope(&self.description, &requested.constraints, &ctx.environment)?;
        // UR-6: the primary root is this device's.
        let root = ctx.time.primary_root();
        let epoch = match ctx.clocks.get(root).map(|d| d.kind) {
            Ok(ezsdr_kernel::time::ClockDomainKind::Root { epoch, .. }) => Some(epoch),
            _ => None,
        };
        if epoch.as_ref() != Some(&self.epoch) {
            return Err(rejected("UR-6: the primary root is not this device's; bind the Authority to the radio's own binding"));
        }
        let mut config = self.description.defaults();
        for (key, value) in report.applied {
            if channels::is_configuration(&key) {
                config.insert(key, value);
            }
        }
        // UR-12, RM-29: each receive stream takes the links of its two views, `rx<k>` and
        // `rx<k>_sc16`; a link on another port is refused.
        let rx_count = self.description.stream_count(Dir::Rx);
        let mut links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>> = vec![Vec::new(); rx_count];
        let mut links16: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>> = vec![Vec::new(); rx_count];
        for attached in &ctx.links {
            match &attached.endpoint {
                Endpoint::StreamOut(link) if attached.component == f.id => {
                    let port = attached.port.as_str();
                    let Some((k, view)) = channels::rx_view_of(port, rx_count) else {
                        return Err(rejected("UR-12: only a StreamOut link on this fragment's rx port may be attached"));
                    };
                    match view {
                        channels::RxView::Cf32 => links[k].push(link.clone()),
                        channels::RxView::Sc16 => links16[k].push(link.clone()),
                    }
                }
                _ => return Err(rejected("UR-12: only a StreamOut link on this fragment's rx port may be attached")),
            }
        }
        for (cf32, sc16) in links.iter().zip(&links16) {
            if let Some(reason) = ezsdr_radio::rx_link::refusal(&cf32.iter().chain(sc16).map(|link| link.policy()).collect::<Vec<BackPressure>>()) {
                return Err(rejected(reason));
            }
        }
        // KC-8: the Kernel names this instance's source root; its streams are below it.
        let EventSource::Node { node: source_root } = ctx.source else {
            return Err(rejected("KC-8: a Provider's event source root is a node"));
        };
        let core = Arc::new(Core::new(
            self.device.clone(),
            source_root,
            root,
            ctx.time.clone(),
            ctx.clocks.clone(),
            ctx.events.clone(),
            ctx.inputs.clone(),
            links,
            links16,
            self.description.clone(),
            self.record_rows,
            self.tx_booked_bytes,
            self.resume_margin_ns.unwrap_or(crate::profile::RESUME_MARGIN_NS),
        )?);
        if let Some(error) = &self.reopened {
            core.timing(json!({ "what": "reopened_on_unlock", "first_error": error }));
        }
        if let Some(ns) = self.resume_margin_ns {
            core.timing(json!({ "what": "resume_margin", "ns": ns }));
        }
        // One entry per declared stream (RM-29): a stream with no channel declares no
        // SampleClock (UR-12).
        let prepared = |dir: Dir| -> Result<Vec<PreparedStream>, ModuleError> {
            let mut streams = Vec::new();
            for k in 0..self.description.stream_count(dir) {
                let channels = self.description.stream_channels(&config, dir == Dir::Rx, k as u32);
                let mut stream = PreparedStream { k, handle: None, channels, clock: None };
                if !channels.is_empty() {
                    let rate = self.description.stream_rate(&config, dir, k);
                    let entries: Vec<(usize, Settings)> = channels
                        .iter()
                        .map(|chan| {
                            let mut settings = self.description.settings(&config, dir, k, chan as usize);
                            settings.rate = Some(rate);
                            (chan as usize, settings)
                        })
                        .collect();
                    let n = core.configure(dir, &entries, rate, k).map_err(|e| refuse(&core, e, |e| e.message))?;
                    let node = self.description.stream_node(&self.instance.id, dir, k);
                    let ratio = ezsdr_kernel::time::Rational::new(n as u64, 1).map_err(|e| rejected(format!("UR-12: {e}")))?;
                    stream.handle = Some(ctx.clocks.declare_sample_clock(node, root, ratio).map_err(|e| rejected(format!("UR-12: {e}")))?);
                }
                streams.push(stream);
            }
            Ok(streams)
        };
        let streams = prepared(Dir::Rx).and_then(|rx| prepared(Dir::Tx).map(|tx| (rx, tx)));
        let (rx, tx) = match streams {
            Ok(streams) => streams,
            Err(error) => {
                // A refused prepare discards this Core, and cleanup then has none: its records so far (rows, omissions, `record_bound`) go into the sections now.
                for (suffix, value) in lock(&core.rec).written() {
                    self.instance.sections.insert(section(suffix), value);
                }
                return Err(error);
            }
        };
        self.prepared = Some(Prepared { core, actions: ctx.actions, config: config.clone(), rx, tx });
        Ok(PrepareReport { effective: config, coercions: report.coercions, warnings: Vec::new(), components: Default::default() })
    }

    fn arm(&mut self) -> Result<(), ModuleError> {
        let monitored = self.monitored();
        let prepared = self.prepared.as_mut().ok_or_else(|| rejected("UR-13: prepare must precede arm"))?;
        let core = prepared.core.clone();
        let a = core.now();
        let s = a + core.ticks(core.description.timing.startup_latency_ns);
        core.start_up.store(s, Ordering::Release);
        // UR-13: each device whose 10 MHz is not its own is checked locked, named when there are several; a lost read is published with its device before any streamer opens.
        for i in (0..monitored.len()).filter(|&i| monitored[i]) {
            let clock_source = &self.clock_sources[i];
            match self.device.ref_locked_of(i) {
                Ok(Some(false)) if self.clock_sources.len() > 1 => return Err(rejected(format!("UR-13: device {i}'s {clock_source} reference is not locked"))),
                Ok(Some(false)) => return Err(rejected(format!("UR-13: the {clock_source} reference is not locked"))),
                Ok(_) => {}
                Err(error) => return Err(refuse(&core, error, |e| format!("UR-13: {}", at_device(self.clock_sources.len(), e.device.unwrap_or(i), &e.message)))),
            }
        }
        // UR-13: the receive streamer of every stream with channels, when its port has a
        // link; a receive stream with no link has no stream. The rates the device reports
        // are the profile's, compared after each direction's first streamer opened
        // (design 33 D5).
        // A Replay radio's graph changes precede every streamer (UR-13): its arm opens the block and connects the ports first, and opens no streamer of a Replay direction.
        let tx_replay = core.description.replay.is_some() && prepared.tx.iter().any(|stream| !stream.channels.is_empty());
        let rx_replay = core.description.rx_replay.is_some() && prepared.rx.iter().any(|stream| !stream.channels.is_empty());
        if tx_replay || rx_replay {
            replay::arm::arm(&core, &prepared.tx, &prepared.rx, self.clock_sources.len())?;
        }
        for stream in &mut prepared.rx {
            if rx_replay || stream.channels.is_empty() || !core.linked(stream.k) {
                continue;
            }
            // UR-13: the record says what the streamer now holds; a failed open or rate check holds none.
            core.open_streamer(Dir::Rx, stream.k, stream.channels).map_err(|e| refuse(&core, e, |e| open_refusal(self.clock_sources.len(), e)))?;
        }
        for stream in &mut prepared.tx {
            if stream.channels.is_empty() {
                continue;
            }
            if !tx_replay {
                core.open_streamer(Dir::Tx, stream.k, stream.channels).map_err(|e| refuse(&core, e, |e| open_refusal(self.clock_sources.len(), e)))?;
            }
            // RM-21: the open keeps the connect values the device was configured with, generation 0.
            lock(&core.streams).record_configured(stream_key(Dir::Tx, stream.k), Some(0));
            // RM-25: the first lattice instant at or after the arm instant.
            let handle = stream.handle.clone().expect("a stream with channels declared its clock");
            let n = handle.root_ticks_per_tick().num() as i64;
            let origin = ezsdr_radio::timeline::lattice(a, handle.root_ticks_per_tick()).map_err(|e| rejected(format!("UR-13: {e}")))?;
            let domain = core.clocks.register_sample_clock(&handle, origin).map_err(|e| rejected(format!("UR-13: {e}")))?;
            stream.clock = Some(Clock { domain, origin, n });
        }
        core.timing(json!({ "what": "arm", "at": a, "start_up_until": s }));
        Ok(())
    }

    fn start(&mut self, at: Option<TimePoint>) -> Result<(), ModuleError> {
        let (core, actions, config, rx_streams, tx_streams) = {
            let prepared = self.prepared()?;
            (prepared.core.clone(), prepared.actions.clone(), prepared.config.clone(), prepared.rx.clone(), prepared.tx.clone())
        };
        let now = core.now();
        let t0 = match at {
            None => now,
            Some(t) => {
                let root_tick = match core.clocks.convert(t, core.root) {
                    Ok(ezsdr_kernel::time::Converted::Exact { point }) => point.ticks_in(core.root),
                    Ok(ezsdr_kernel::time::Converted::Inexact { floor, .. }) => floor.ticks_in(core.root).map(|k| k + 1),
                    Err(e) => Err(e),
                };
                root_tick.map_err(|e| rejected(format!("UR-15: {e}")))?
            }
        };
        let s = core.start_up.load(Ordering::Acquire);
        if t0 < s {
            let payload = serde_json::to_value(LateCommandPayload { requested: core.at(t0), applied: core.at(s) }).expect("a payload");
            core.emit(&core.id, kinds::LATE_COMMAND, Severity::Warning, payload);
            return Err(rejected(format!(
                "UR-15: the start at {t0} precedes the device's start-up at {s}; the profile needs ezsdr.time.start_lead_ns ≥ {}",
                core.description.timing.startup_latency_ns
            )));
        }
        // RM-25, UR-15: each receive stream's first segment starts at T0 when its streamer
        // is open — it has channels and its port has a link —, its clock registered by
        // uhd-rx at its first block.
        let rx_first: Vec<Option<(SampleClockHandle, Channels, i64)>> =
            rx_streams.iter().map(|stream| stream.handle.as_ref().filter(|_| core.linked(stream.k)).map(|handle| (handle.clone(), stream.channels, t0))).collect();
        let mut start = control::Start { t0, rx: Vec::new(), tx: Vec::new() };
        for stream in &rx_streams {
            start.rx.push(rx_first[stream.k].as_ref().map(|(handle, channels, _)| (*channels, handle.root_ticks_per_tick().num() as i64)));
        }
        for stream in &tx_streams {
            start.tx.push(stream.clock.map(|clock| (clock, stream.channels)));
        }
        core.timing(json!({ "what": "start", "t0": t0, "lead_ns": core.ns(t0 - now) }));
        let (to_tx, from_control_tx): (Vec<_>, Vec<_>) = (0..tx_streams.len()).map(|_| mpsc::channel()).unzip();
        let (to_rx, from_control_rx): (Vec<_>, Vec<_>) = (0..rx_streams.len()).map(|_| mpsc::channel()).unzip();
        let mut from_control_tx: Vec<Option<_>> = from_control_tx.into_iter().map(Some).collect();
        let mut from_control_rx: Vec<Option<_>> = from_control_rx.into_iter().map(Some).collect();
        self.running = Some(Running { to_tx, to_rx: to_rx.clone(), threads: Vec::new() });
        // The streams' timelines first, which uhd-rx and uhd-tx read from their first turn.
        let mut control = Control::new(core.clone(), actions, config, self.monitored(), start);
        control.resource = self.resource.clone();
        let mut failed = None;
        for stream in &rx_streams {
            // UR-29, UR-15: a loss an earlier stream's owner has published stops the start
            // here — that stream is not begun, and no device call follows the loss.
            if core.is_lost() {
                failed = Some(format!("UR-15: the device was lost before stream {} was started", stream.k));
                break;
            }
            // RM-40: a receive Replay's stream records nothing until a `start_rx` (UR-15): no host start, and the Replay's owner, which takes `prepare`'s clock handle for its first segment.
            let cmds = from_control_rx[stream.k].take().expect("one receiver per stream");
            if core.description.rx_replay.is_some() && !stream.channels.is_empty() {
                let rx = replay::rx::ReplayRx::new(core.clone(), stream.k, cmds, stream.handle.clone(), stream.channels);
                if let Err(error) = self.spawn(&core, rx_name(stream.k), move || rx.run()) {
                    failed = Some(error.message);
                    break;
                }
                core.probe("start_stream", None);
                continue;
            }
            if rx_first[stream.k].is_some() {
                // UR-15: a later stream's failed start leaves the owners already begun to
                // cleanup, which joins them before closing the device's streams.
                match core.rx_start_admitted(stream.k, t0, "start_stream_first_start_before_gate") {
                    Some(Ok(())) => {}
                    Some(Err(error)) => {
                        // UR-29: a lost device is published before those owners are stopped, so
                        // that no thread calls the device after it.
                        core.publish_loss(&error);
                        failed = Some(format!("UR-15: {error}"));
                        break;
                    }
                    None => {
                        failed = Some(format!("UR-15: the device was lost before stream {} was started", stream.k));
                        break;
                    }
                }
            }
            let first = rx_first[stream.k].clone();
            let rx = Rx::new(core.clone(), stream.k, cmds, first, (stream.k == 0).then_some(self.rx_stall).flatten());
            let name = rx_name(stream.k);
            if let Err(error) = self.spawn(&core, name, move || rx.run()) {
                if rx_first[stream.k].is_some() {
                    core.rx_chain[stream.k].lock().abandon_unowned();
                }
                failed = Some(error.message);
                break;
            }
            // A test holds this point to let this stream's owner publish a loss before the
            // next stream's start reads it (UR-29, UR-15).
            core.probe("start_stream", None);
        }
        if failed.is_none() {
            for stream in &tx_streams {
                let cmds = from_control_tx[stream.k].take().expect("one receiver per stream");
                let name = tx_name(stream.k);
                // A Replay stream's owner is the Replay one.
                let spawned = if core.description.replay.is_some() && !stream.channels.is_empty() {
                    let tx = replay::tx::ReplayTx::new(core.clone(), stream.k, cmds, stream.clock, stream.channels);
                    self.spawn(&core, name, move || tx.run())
                } else {
                    let tx = Tx::new(core.clone(), stream.k, cmds, stream.clock, stream.channels);
                    self.spawn(&core, name, move || tx.run())
                };
                if let Err(error) = spawned {
                    failed = Some(error.message);
                    break;
                }
            }
        }
        if failed.is_none() {
            if let Err(error) = self.spawn(&core, "uhd-control".to_owned(), move || control.run()) {
                failed = Some(error.message);
            }
        }
        if let Some(message) = failed {
            // UR-15: the start is refused, and every owner already begun is stopped before
            // `cleanup` closes the streamers (UR-16).
            let _ = self.stop(StopMode::Abort);
            return Err(rejected(message));
        }
        Ok(())
    }

    fn stop(&mut self, mode: StopMode) -> Result<(), ModuleError> {
        if std::mem::replace(&mut self.stopped, true) {
            return Ok(());
        }
        let Some(core) = self.prepared.as_ref().map(|p| p.core.clone()) else {
            return Ok(());
        };
        let Some((to_tx, to_rx)) = self.running.as_ref().map(|r| (r.to_tx.clone(), r.to_rx.clone())) else {
            return Ok(());
        };
        // RM-16, VH-2: the streams end at the stop instant, booked at once, which uhd-rx and
        // uhd-tx read at their next turn; then, after uhd-control's, uhd-tx's and uhd-rx's stages (joined or left detached), `stop` records the segments the lines hold (UR-30) if uhd-control ran.
        let at = {
            let mut streams = lock(&core.streams);
            let at = core.now();
            streams.stop = Some((at, mode));
            streams.end(&core, at, mode == StopMode::Abort, false);
            core.release_streams(streams);
            at
        };
        let control_ran = self.running.as_ref().is_some_and(|r| r.threads.iter().any(|(n, _)| n == "uhd-control"));
        self.join_stage(&core, &["uhd-control".to_owned()]);
        // Transmit before receive (RM-16): every transmit stream's thread first, in its
        // stream's order.
        #[cfg(test)]
        self.join_point(JoinPoint::Sending { dir: Dir::Tx });
        for to_tx in &to_tx {
            let _ = to_tx.send(TxCmd::Shutdown);
        }
        #[cfg(test)]
        self.join_point(JoinPoint::Enqueued { dir: Dir::Tx });
        self.join_stage(&core, &(0..to_tx.len()).map(tx_name).collect::<Vec<_>>());
        #[cfg(test)]
        self.join_point(JoinPoint::Sending { dir: Dir::Rx });
        for to_rx in &to_rx {
            let _ = to_rx.send(RxCmd::Shutdown(mode));
        }
        #[cfg(test)]
        self.join_point(JoinPoint::Enqueued { dir: Dir::Rx });
        self.join_stage(&core, &(0..to_rx.len()).map(rx_name).collect::<Vec<_>>());
        // UR-28d: the Replay rows and records an owner left unwritten (detached, or ended by a panic) are written here, after the receive stage and before the seal.
        replay::closing::sweep(&core);
        // UR-30: the segments still on the lines, after the receive owners that may still refuse one have ended or been left detached.
        if control_ran {
            lock(&core.streams).record(&core);
        }
        core.timing(json!({ "what": "stop", "mode": format!("{mode:?}"), "at": at, "done": core.now() }));
        Ok(())
    }

    fn cleanup(&mut self) {
        if std::mem::replace(&mut self.cleaned, true) {
            return;
        }
        if self.running.is_some() && !self.stopped {
            let _ = self.stop(StopMode::Abort);
        }
        let Some(prepared) = self.prepared.take() else { return };
        let core = prepared.core;
        if !self.detached.is_empty() {
            // UR-16: a detached thread may still be inside a call on its streamer.
            core.reject_note(json!({ "leaked": "streamers", "because": self.detached.iter().collect::<Vec<_>>() }));
        } else if !core.is_lost() {
            #[cfg(test)]
            core.assert_rx_chains_reusable();
            self.device.close_streams();
        }
        // R3.7: a Replay port whose stop was not confirmed (or an owner still inside a call) leaves the device kept, not freed: its reclaim STOPs and drains the ports before it frees the handle.
        if (core.description.replay.is_some() || core.description.rx_replay.is_some()) && !core.is_lost() && (!self.detached.is_empty() || core.replay_blocks().any(|block| lock(block).unconfirmed()))
        {
            self.device.mark_lost();
        }
        self.write_sections(&core);
        self.running = None;
    }
}

#[cfg(test)]
mod tests {
    use super::core::stream_key;
    use super::*;
    use crate::ClockMode;
    use crate::device::{FakeConfig, FakeDevice};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};

    struct NoActions;
    impl ActionReceiver for NoActions {
        fn recv(&self) -> Option<ezsdr_kernel::module_api::Dispatched> {
            None
        }
    }

    /// A receive link that takes nothing, so that the receive side has a stream.
    struct NoLink;
    impl ezsdr_kernel::stream::DataLink for NoLink {
        fn publish(&self, _block: ezsdr_kernel::stream::BlockRef) -> ezsdr_kernel::stream::PublishOutcome {
            ezsdr_kernel::stream::PublishOutcome::Accepted
        }
        fn receive(&self) -> Option<(ezsdr_kernel::stream::BlockRef, ezsdr_kernel::stream::DropCarry)> {
            None
        }
        fn drops(&self) -> u64 {
            0
        }
        fn take_drop_carry(&self) -> ezsdr_kernel::stream::DropCarry {
            ezsdr_kernel::stream::DropCarry::default()
        }
        fn policy(&self) -> BackPressure {
            BackPressure::DropOldest
        }
    }

    #[test]
    fn ur_02_a_subdev_spec_markup_names_each_element_s_pair() {
        // UR-05, H2 (item 2's T0): the markup is `<slot>:<front end>` per element in the
        // list's own order, one ASCII space between them.
        assert_eq!(subdev_markup(&[(x3xx::Slot::A, 0), (x3xx::Slot::B, 0), (x3xx::Slot::B, 1)]), "A:0 B:0 B:1");
        assert_eq!(subdev_markup(&[(x3xx::Slot::B, 0), (x3xx::Slot::A, 0)]), "B:0 A:0");
        assert_eq!(subdev_markup(&[]), "");
    }

    /// A Provider bound to a fake device, whose `prepare` context is replaced by a `Prepared`
    /// of `rx` and `tx` streams with no channels, for `start`'s guard alone.
    fn prepared_with(rx: usize, tx: usize) -> UhdRadio {
        prepared_rig(rx, tx).0
    }

    /// `prepared_with`, and the device and event collector of its core's rig (`close_streams` goes to the radio's own device).
    fn prepared_rig(rx: usize, tx: usize) -> (UhdRadio, Arc<FakeDevice>, Arc<FakeDevice>, Arc<ezsdr_kernel::event::EventCollector>) {
        let (radio, radio_device, rig_device, _, events) = prepared_rig_timed(rx, tx);
        (radio, radio_device, rig_device, events)
    }

    /// `prepared_rig` with the manual clock of its core, so that a test can move the Run's time.
    fn prepared_rig_timed(rx: usize, tx: usize) -> (UhdRadio, Arc<FakeDevice>, Arc<FakeDevice>, Arc<ezsdr_kernel::time::ManualTimeAuthority>, Arc<ezsdr_kernel::event::EventCollector>) {
        prepared_rig_on(rx, tx, FakeConfig::default())
    }

    /// `prepared_rig_timed` with the rig's core on a fake of `config` (the manual clock is its own).
    fn prepared_rig_on(
        rx: usize,
        tx: usize,
        config: FakeConfig,
    ) -> (UhdRadio, Arc<FakeDevice>, Arc<FakeDevice>, Arc<ezsdr_kernel::time::ManualTimeAuthority>, Arc<ezsdr_kernel::event::EventCollector>) {
        let binding: Binding = serde_json::from_value(json!({
            "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
            "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
            "selector": { "args": ["type=fake-rig"], "rx": ["0:A:ubx:0"], "tx": ["0:A:ubx:0"] }
        }))
        .unwrap();
        let radio_device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
        let mut radio = UhdRadio::from_binding(&binding, crate::Bundle::one(radio_device.clone())).unwrap();
        let (core, rig_device, time, events) = test_support::rig_with_config(config);
        // The declared streams of the layout, for `start`'s threads alone (RM-29).
        *lock(&core.streams) = super::core::Streams::with_streams(rx, tx);
        let stream = PreparedStream { k: 0, handle: None, channels: Channels::first(0), clock: None };
        radio.prepared = Some(Prepared {
            core,
            actions: Arc::new(NoActions),
            config: BTreeMap::new(),
            rx: (0..rx).map(|k| PreparedStream { k, ..stream.clone() }).collect(),
            tx: (0..tx).map(|k| PreparedStream { k, ..stream.clone() }).collect(),
        });
        (radio, radio_device, rig_device, time, events)
    }

    struct NoSubmit;
    impl ezsdr_kernel::module_api::ActionSubmitter for NoSubmit {
        fn submit(&self, _: ezsdr_kernel::event::Action) -> Result<ezsdr_kernel::event::ActionId, Vec<ezsdr_kernel::binding::Violation>> {
            Ok(ezsdr_kernel::event::ActionId(1))
        }
    }

    /// A Provider of the `x3xx` profile on a manual-clock fake, `prepare`d with a hand-built context (as `tests/fake.rs`'s `direct_prepare`); the Core's `m` in root ticks.
    fn prepared_margin_ticks(builder: impl FnOnce(UhdRadio) -> UhdRadio) -> i64 {
        use ezsdr_kernel::event::EventCollector;
        use ezsdr_kernel::module_api::Authority;
        use ezsdr_kernel::policy::{EventKindRegistry, Policy};
        use ezsdr_kernel::time::{ClockRegistry, RelativeBudget};
        let binding: Binding = serde_json::from_value(json!({
            "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
            "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
            "selector": { "args": ["type=fake-rig"], "rx": ["0:A:ubx:0"], "tx": ["0:A:ubx:0"] }
        }))
        .unwrap();
        let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
        let bundle = crate::Bundle::one(device.clone());
        let mut radio = builder(UhdRadio::from_binding(&binding, bundle.clone()).unwrap());
        let clocks = Arc::new(ClockRegistry::new());
        let authority = crate::DeviceAuthority::new(bundle, clocks.clone(), &[OneDevice::internal("type=fake-rig")]).unwrap();
        let mut registry = ezsdr_kernel::module_api::ModuleRegistry::new();
        let (mut checks, mut kinds) = (ezsdr_kernel::binding::AdmissionCheckRegistry::new(), EventKindRegistry::with_kernel_kinds());
        ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).unwrap();
        let pairs: Vec<_> = ["usrp", "usrp/rx/s0", "usrp/tx/s0"].iter().flat_map(|s| kinds.kinds().into_iter().map(move |k| (EventSource::Node { node: ResourceId::parse(s).unwrap() }, k))).collect();
        let events = Arc::new(EventCollector::new(&pairs, &kinds.kinds(), 1024, &Policy::default()).decoding(&kinds));
        let mut ctx = PrepareContext::testing(EventSource::Node { node: ResourceId::parse("usrp").unwrap() }, authority.time(), clocks, events, Arc::new(NoActions), Arc::new(NoSubmit));
        ctx.class = ExecutionClass::Hardware;
        ctx.host_budget = RelativeBudget::new(Duration::new(ClockDomainId::HOST_MONOTONIC, 5_000_000_000)).unwrap();
        let fragment = Fragment {
            id: Ident::parse("radio").unwrap(),
            instance: crate::module_ref(),
            role: Role::Provider,
            content: json!({ "selector": {}, "requested": Requested { resource: ResourceId::parse("usrp").unwrap(), constraints: BTreeMap::new() } }),
        };
        radio.prepare(&fragment, ctx).unwrap();
        radio.prepared.as_ref().unwrap().core.resume_margin()
    }

    /// UR-22 (bt2): the builder's value reaches the Core's `m` exactly (0.2 ms, 1 ms, 10 ms, 0), through a later `with_reopened` and `prepare`; no builder leaves the profile's 10 ms.
    #[test]
    fn ur_22_the_resume_margin_builder_keeps_its_value_exactly() {
        assert_eq!(prepared_margin_ticks(|r| r), 2_000_000, "no builder: the profile's 10 ms at the 200 MHz root");
        for (ns, ticks) in [(0, 0), (200_000, 40_000), (999_999, 200_000), (1_000_000, 200_000), (10_000_000, 2_000_000)] {
            assert_eq!(prepared_margin_ticks(|r| r.with_measurement_resume_margin(ns).with_reopened("pll".to_owned())), ticks, "{ns} ns");
        }
    }

    /// S3 (UR-5, UR-30): `record_rows_per_kind` is the one parse `from_binding` and the server share; no device is involved.
    #[test]
    fn ur_05_record_rows_per_kind_is_an_int_in_1_to_100000_and_defaults_to_1000() {
        let binding = |selector: Json| -> Binding {
            let mut selector = selector;
            selector["args"] = json!(["type=fake-rig"]);
            serde_json::from_value(json!({ "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } }, "selector": selector })).unwrap()
        };
        assert_eq!(record_rows_per_kind(&binding(json!({}))).unwrap(), 1_000);
        for (value, rows) in [(1, 1), (1_000, 1_000), (100_000, 100_000)] {
            assert_eq!(record_rows_per_kind(&binding(json!({ "record_rows_per_kind": value }))).unwrap(), rows);
        }
        for value in [json!(0), json!(-1), json!(100_001), json!(1.5), json!("1000"), json!([1000]), json!(true)] {
            let error = record_rows_per_kind(&binding(json!({ "record_rows_per_kind": value.clone() }))).unwrap_err();
            assert_eq!(error.message, "UR-5: selector `record_rows_per_kind` must be an Int in 1..=100000", "{value}");
        }
    }

    /// S14 (UR-5, RM-41): `tx_booked_bytes` is the one parse `from_binding` and the server share, an Int >= 1 defaulting to 1 GiB, and an allowed selector key.
    #[test]
    fn ur_05_tx_booked_bytes_is_an_int_from_1_and_defaults_to_1_gib() {
        let binding = |selector: Json| -> Binding {
            let mut selector = selector;
            selector["args"] = json!(["type=fake-rig"]);
            serde_json::from_value(json!({ "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } }, "selector": selector })).unwrap()
        };
        assert_eq!(tx_booked_bytes(&binding(json!({}))).unwrap(), 1 << 30);
        for value in [1_u64, 4096, 1 << 40] {
            let binding = binding(json!({ "tx_booked_bytes": value }));
            assert_eq!(tx_booked_bytes(&binding).unwrap(), value);
            check_selector(&binding).expect("an allowed selector key");
        }
        for value in [json!(0), json!(-1), json!(1.5), json!("1"), json!([1]), json!(true)] {
            let error = tx_booked_bytes(&binding(json!({ "tx_booked_bytes": value.clone() }))).unwrap_err();
            assert_eq!(error.message, "UR-5: selector `tx_booked_bytes` must be an Int >= 1", "{value}");
        }
    }

    /// UR-5, RM-40: the layout takes `rx_replay`, true or false, and refuses anything but a Bool.
    #[test]
    fn rx4_d01_the_layout_takes_rx_replay() {
        let binding = |selector: Json| -> Binding {
            let mut selector = selector;
            selector["args"] = json!(["type=fake-rig"]);
            serde_json::from_value(json!({ "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } }, "selector": selector })).unwrap()
        };
        for on in [true, false] {
            let layout = layout(&binding(json!({ "rx": ["0:A:ubx:0"], "tx": ["0:A:ubx:0"], "rx_replay": on })), 1).expect("a Bool is taken");
            assert!(matches!(layout, channels::Layout::X3xx { rx_replay, .. } if rx_replay == on));
        }
        let error = layout(&binding(json!({ "rx": ["0:A:ubx:0"], "tx": ["0:A:ubx:0"], "rx_replay": 1 })), 1).unwrap_err();
        assert_eq!(error.message, "UR-5: the layout's `rx_replay` must be a Bool");
    }

    fn active_rx_chain(core: &Core, k: usize) {
        core.rx_chain[k].lock().adopt_start(core::SegmentKey { by: Some(1), origin: 0 }, 0);
    }

    #[test]
    fn rx_chain_prepare_open_requires_an_idle_chain() {
        let mut radio = prepared_with(1, 0);
        let (core, device, _, _) = test_support::rig_with_links(vec![Arc::new(NoLink)]);
        let prepared = radio.prepared.as_mut().unwrap();
        prepared.core = core.clone();
        prepared.rx[0].channels = Channels::first(1);
        active_rx_chain(&core, 0);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| radio.arm()));
        assert!(result.is_err(), "arm cannot open a streamer on an active chain");
        assert!(!device.calls().iter().any(|call| call.starts_with("rx_open")), "the chain guard ran before the prepare/arm open: {:?}", device.calls());
    }

    #[test]
    fn rx_chain_cleanup_close_requires_an_idle_chain() {
        let mut radio = prepared_with(1, 0);
        let core = radio.prepared.as_ref().unwrap().core.clone();
        active_rx_chain(&core, 0);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| radio.cleanup()));
        let message = result.err().and_then(|panic| panic.downcast_ref::<String>().cloned()).unwrap_or_default();
        assert!(message.contains("RX close_streams requires an idle device chain"), "cleanup cannot close streams while an RX chain is active: {message}");
        assert!(radio.prepared.is_none(), "cleanup reached its guarded close_streams boundary");
    }

    #[test]
    fn ur_13_arm_radiates_nothing() {
        // UR-13 (MA-13): `arm` sends only T3's four-zero flush and consumes its BurstAck; it
        // does not send any sample-bearing experiment burst.
        let binding: Binding = serde_json::from_value(json!({
            "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
            "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
            "selector": { "args": ["type=fake-rig"], "rx": ["0:A:ubx:0"], "tx": ["0:A:ubx:0"] }
        }))
        .unwrap();
        let (core, device, _time, _events) = test_support::rig();
        let mut radio = UhdRadio::from_binding(&binding, crate::Bundle::one(device.clone())).unwrap();
        let handle = core.clocks.declare_sample_clock(core.stream_node(Dir::Tx, 0), core.root, ezsdr_kernel::time::Rational::new(200, 1).unwrap()).unwrap();
        radio.prepared = Some(Prepared {
            core: core.clone(),
            actions: Arc::new(NoActions),
            config: BTreeMap::new(),
            rx: Vec::new(),
            tx: vec![PreparedStream { k: 0, handle: Some(handle), channels: Channels::first(1), clock: None }],
        });
        radio.arm().expect("arm");
        let calls = device.calls();
        let sends: Vec<_> = calls.iter().filter(|call| call.starts_with("tx_send")).collect();
        assert_eq!(sends, [&"tx_send 0 n=4 at=- sob=true eob=true"], "arm sends only its untimed T3 flush: {calls:?}");
        assert!(calls.iter().position(|call| call.starts_with("tx_open")).unwrap() < calls.iter().position(|call| call.starts_with("tx_send")).unwrap());
        assert_eq!(lock(&core.rec).device_async.iter().filter(|row| row["code"] == "BurstAck" && row["tx_flush"] == true).count(), 1, "the opener consumes the flush acknowledgement");
        assert_eq!(calls.iter().filter(|call| call.starts_with("tx_open")).count(), 1, "the transmit streamer's open: {calls:?}");
    }

    /// `arm` of one transmit stream on a fake with `faults`: the Core, the device and `arm`'s result.
    fn arm_with(faults: Vec<crate::device::FakeFault>) -> (Arc<Core>, Arc<FakeDevice>, Result<(), ModuleError>) {
        let binding: Binding = serde_json::from_value(json!({
            "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
            "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
            "selector": { "args": ["type=fake-rig"], "rx": ["0:A:ubx:0"], "tx": ["0:A:ubx:0"] }
        }))
        .unwrap();
        let (core, device, _time, _events) = test_support::rig_with(FakeConfig { faults, ..FakeConfig::default() }, Vec::new());
        let mut radio = UhdRadio::from_binding(&binding, crate::Bundle::one(device.clone())).unwrap();
        let handle = core.clocks.declare_sample_clock(core.stream_node(Dir::Tx, 0), core.root, ezsdr_kernel::time::Rational::new(200, 1).unwrap()).unwrap();
        radio.prepared = Some(Prepared {
            core: core.clone(),
            actions: Arc::new(NoActions),
            config: BTreeMap::new(),
            rx: Vec::new(),
            tx: vec![PreparedStream { k: 0, handle: Some(handle), channels: Channels::first(1), clock: None }],
        });
        let armed = radio.arm();
        (core, device, armed)
    }

    #[test]
    fn ur_75_arm_recovers_a_lost_open_flush_ack() {
        // UR-22: the open at `arm` retries an unconfirmed flush on a fresh streamer; a recovered attempt is a row, and `arm` passes.
        let (core, device, armed) = arm_with(vec![crate::device::FakeFault::DropAckOfSend(0)]);
        armed.expect("arm");
        assert_eq!(lock(&core.rec).rejected.iter().filter(|row| row["call"] == "tx_flush" && row["attempt"] == 1).count(), 1);
        assert_eq!(device.calls().iter().filter(|call| call.starts_with("tx_open")).count(), 2, "{:?}", device.calls());
        assert_eq!(device.calls().iter().filter(|call| call.starts_with("tx_close")).count(), 1, "{:?}", device.calls());
    }

    #[test]
    fn ur_75_three_unconfirmed_open_flushes_refuse_arm() {
        // UR-13: three unconfirmed attempts refuse `arm`, with the open flush named once, and the last streamer is closed.
        let (core, device, armed) = arm_with(vec![crate::device::FakeFault::DropBurstAck]);
        let error = armed.expect_err("arm refuses");
        assert!(error.message.starts_with("UR-13: the open flush (UR-22) was not confirmed after 3 attempts") && !error.message.contains("UR-13: UR-22"), "{}", error.message);
        let calls = device.calls();
        assert_eq!(calls.iter().filter(|call| call.starts_with("tx_open")).count(), 3, "{calls:?}");
        assert_eq!(calls.iter().filter(|call| call.starts_with("tx_close")).count(), 3, "{calls:?}");
        assert_eq!(lock(&core.rec).rejected.iter().filter(|row| row["call"] == "tx_flush").count(), 3);
    }

    #[test]
    fn measurement_timing_candidate_updates_every_surface_and_the_start_boundary() {
        use ezsdr_kernel::spec::{CapabilityValue, Scalar};

        let binding: Binding = serde_json::from_value(json!({
            "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
            "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
            "selector": { "args": ["type=fake-rig"], "rx": ["0:A:ubx:0"], "tx": ["0:A:ubx:0"] }
        }))
        .unwrap();
        let candidate = ezsdr_radio::TimingEnvelope {
            min_timed_command_lead_ns: 11_000_001,
            startup_latency_ns: 12_000_002,
            overflow_restart_gap_ns: 17_000_004,
            rx_start_lead_ns: 19_000_005,
            tx_in_flight_ns: 29_000_007,
        };
        let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
        {
            let ordinary = UhdRadio::from_binding(&binding, crate::Bundle::one(device.clone())).unwrap();
            assert_eq!(ordinary.description.timing, x3xx::timing());
        }
        let mut radio = UhdRadio::from_binding(&binding, crate::Bundle::one(device.clone())).unwrap().with_measurement_timing(candidate);
        assert_eq!(radio.description.timing, candidate);
        assert_eq!(radio.instance.min_command_lead, Some(Duration::new(ClockDomainId::HOST_MONOTONIC, candidate.min_timed_command_lead_ns)));
        let fields = [
            ("min_timed_command_lead_ns", candidate.min_timed_command_lead_ns),
            ("startup_latency_ns", candidate.startup_latency_ns),
            ("overflow_restart_gap_ns", candidate.overflow_restart_gap_ns),
            ("rx_start_lead_ns", candidate.rx_start_lead_ns),
            ("tx_in_flight_ns", candidate.tx_in_flight_ns),
        ];
        let envelope = &radio.instance.sections[&section("envelope")];
        for (field, value) in fields {
            let key = Key::parse(&format!("radio.timing.{field}")).unwrap();
            assert_eq!(radio.instance.tree.capabilities[&key], CapabilityValue::One { value: Scalar::from(value) }, "{field}");
            assert_eq!(envelope["timing"][field], value, "{field}");
        }

        let (core, _time, _events) = test_support::rig_on_description(device, Vec::new(), BTreeMap::new(), radio.description.clone());
        *lock(&core.streams) = core::Streams::with_streams(0, 0);
        radio.prepared = Some(Prepared { core: core.clone(), actions: Arc::new(NoActions), config: BTreeMap::new(), rx: Vec::new(), tx: Vec::new() });
        let armed_at = core.now();
        radio.arm().unwrap();
        let boundary = armed_at + core.ticks(candidate.startup_latency_ns);
        assert_eq!(core.start_up.load(Ordering::Acquire), boundary);
        let error = radio.start(Some(core.at(boundary - 1))).unwrap_err();
        assert!(error.message.contains(&format!("precedes the device's start-up at {boundary}")), "{}", error.message);
        radio.start(Some(core.at(boundary))).unwrap();
        assert!(lock(&core.rec).timing.iter().any(|row| row["what"] == "start" && row["t0"] == boundary));
        radio.stop(StopMode::Orderly).unwrap();
        radio.cleanup();
    }

    #[test]
    fn ur_25_a_refused_check_at_arm_leaves_the_set_unknown() {
        // UR-25 (S20): `arm` opens the receive streamer and the direction's rate comparison
        // refuses; the record holds no set and no configuration, so the owner opens the
        // streamer again for the next segment, where the direction's stored refusal is
        // re-enforced (UR-13, UR-36).
        let binding: Binding = serde_json::from_value(json!({
            "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
            "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
            "selector": { "args": ["type=fake-rig"], "rx": ["0:A:ubx:0"], "tx": ["0:A:ubx:0"] }
        }))
        .unwrap();
        let device: Arc<dyn Device> = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
        let mut radio = UhdRadio::from_binding(&binding, crate::Bundle::one(device)).unwrap();
        let (core, _device, _time, _events) = test_support::rig_with(FakeConfig { faults: vec![crate::device::FakeFault::RatesMismatch(0)], ..FakeConfig::default() }, vec![Arc::new(NoLink)]);
        // The direction's first comparison, refused (a grid that is not the profile's): `arm`'s own comparison re-enforces it.
        assert!(core.check_rates(Dir::Rx, 0).is_err());
        radio.prepared = Some(Prepared {
            core: core.clone(),
            actions: Arc::new(NoActions),
            config: BTreeMap::new(),
            rx: vec![PreparedStream { k: 0, handle: None, channels: Channels::first(1), clock: None }],
            tx: vec![PreparedStream { k: 0, handle: None, channels: Channels::first(0), clock: None }],
        });
        let error = radio.arm().unwrap_err();
        assert!(error.message.starts_with("UR-13:"), "{}", error.message);
        let streams = lock(&core.streams);
        let rx = streams.stream(stream_key(Dir::Rx, 0));
        assert!(matches!(rx.set, core::DeviceSet::Unknown), "the refused comparison records no set: {:?}", rx.set);
        assert_eq!(rx.configured, None, "and no configuration");
    }

    #[test]
    fn ur_29_a_loss_found_by_the_stop_on_open_at_arm_is_published_once_and_cleanup_closes_nothing() {
        // UR-16, UR-29 (#67, Sol M1): `arm`'s receive open succeeds and its untimed stop reports the
        // device lost; the loss is published before `arm` refuses, so `cleanup` frees no streamer.
        let binding: Binding = serde_json::from_value(json!({
            "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
            "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
            "selector": { "args": ["type=fake-rig"], "rx": ["0:A:ubx:0"], "tx": [] }
        }))
        .unwrap();
        let spy = Arc::new(test_support::LockSpy::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
        let mut radio = UhdRadio::from_binding(&binding, crate::Bundle::one(spy.clone())).unwrap();
        let (core, _time, events) = test_support::rig_on_description(spy.clone(), vec![Arc::new(NoLink)], BTreeMap::new(), radio.description.clone());
        spy.watch(&core);
        radio.prepared = Some(Prepared {
            core: core.clone(),
            actions: Arc::new(NoActions),
            config: BTreeMap::new(),
            rx: vec![PreparedStream { k: 0, handle: None, channels: Channels::first(1), clock: None }],
            tx: Vec::new(),
        });
        spy.refuse_rx_stop(crate::DeviceError { lost: true, message: "test: lost at the open's stop".to_owned(), device: None, reached: true });

        let error = radio.arm().unwrap_err();
        // M1: the open path rewrites the error's message (`DeviceError { message: .., ..e }`) and must keep the `Bundle`'s stamp.
        assert_eq!(*core.lost_device.lock().unwrap(), Some(Some(0)), "the published loss names device 0");
        assert!(error.message.starts_with("UR-13: UR-16: the untimed stop on open:"), "{}", error.message);
        assert!(core.is_lost());
        radio.cleanup();

        let order = spy.order();
        let stop = order.iter().position(|name| *name == "rx_stop").expect("the stop on open");
        assert!(order[stop + 1..].iter().all(|name| *name == "mark_lost"), "no device call but the loss's follows the lost stop: {order:?}");
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count(), 1, "{delivered:?}");
    }

    /// `arm`'s rig: one `LockSpy` is the radio's device and the core's, so `ref_locked` and `cleanup`'s `close_streams` (the radio's) and the
    /// opens, `rates` and `mark_lost` (the core's) land in one `order()`. A receive stream has a link and one channel; a transmit stream one channel.
    struct ArmRig {
        radio: UhdRadio,
        spy: Arc<test_support::LockSpy>,
        core: Arc<Core>,
        events: Arc<ezsdr_kernel::event::EventCollector>,
    }

    fn arm_rig(rx: bool, tx: bool, clock_source: &str, faults: Vec<crate::device::FakeFault>) -> ArmRig {
        let list = |on: bool| if on { json!(["0:A:ubx:0"]) } else { json!([]) };
        let binding: Binding = serde_json::from_value(json!({
            "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
            "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
            "selector": { "args": ["type=fake-rig"], "clock_source": [clock_source], "rx": list(rx), "tx": list(tx) }
        }))
        .unwrap();
        let spy = Arc::new(test_support::LockSpy::new(FakeConfig { clock: ClockMode::Manual, faults, ..FakeConfig::default() }));
        let bundle = crate::Bundle::one(spy.clone());
        let mut radio = UhdRadio::from_binding(&binding, bundle.clone()).unwrap();
        let links: Vec<Arc<dyn ezsdr_kernel::stream::DataLink>> = if rx { vec![Arc::new(NoLink)] } else { Vec::new() };
        let (core, _time, events) = test_support::rig_on_bundle_links(bundle, vec![links], radio.description.clone());
        spy.watch(&core);
        let stream = |on: bool| if on { vec![PreparedStream { k: 0, handle: None, channels: Channels::first(1), clock: None }] } else { Vec::new() };
        radio.prepared = Some(Prepared { core: core.clone(), actions: Arc::new(NoActions), config: BTreeMap::new(), rx: stream(rx), tx: stream(tx) });
        ArmRig { radio, spy, core, events }
    }

    impl ArmRig {
        fn device_lost_events(&self) -> Vec<ezsdr_kernel::event::Event> {
            let delivered = self.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
            delivered.into_iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).collect()
        }
    }

    /// UR-29: `arm` met the fake's `LostOnCall(call, _)`: it refuses `UR-13:` with the device's own text, after the loss is published (the state at its
    /// return), once; and `cleanup`, twice, makes no device call — after the lost one only `mark_lost` was called.
    fn assert_loss_published_at_arm(mut rig: ArmRig, call: &str) {
        let message = format!("fake: the device is gone (lost on {call})");
        let error = rig.radio.arm().unwrap_err();
        assert_eq!(error.kind, ModuleErrorKind::Rejected);
        assert_eq!(error.message, format!("UR-13: {message}"));
        assert!(rig.core.is_lost(), "the loss is published before `arm` refuses");
        assert_eq!(rig.spy.seen("mark_lost"), 1);
        rig.radio.cleanup();
        rig.radio.cleanup();
        let order = rig.spy.order();
        // `ref_locked` is not one of the spy's recorded calls: nothing was tried before it.
        let after = order.iter().rposition(|name| *name == call).map_or(&order[..], |at| &order[at + 1..]);
        assert_eq!(after, ["mark_lost"], "{order:?}");
        let lost = rig.device_lost_events();
        assert_eq!(lost.len(), 1, "{lost:?}");
        assert_eq!(lost[0].payload["message"], format!("device 0: {message}"));
    }

    #[test]
    fn ur_29_a_lost_transmit_open_at_arm_is_published_and_cleanup_closes_nothing() {
        // UR-29, #101: a transmit-only Run whose transmit open finds the device gone.
        let rig = arm_rig(false, true, "internal", vec![crate::device::FakeFault::LostOnCall("tx_open", 0)]);
        assert_loss_published_at_arm(rig, "tx_open");
    }

    #[test]
    fn ur_29_a_lost_transmit_open_after_the_receive_open_at_arm_is_published_once() {
        // UR-29, #101: the receive open and its rate check complete, then the transmit open finds the device gone.
        let rig = arm_rig(true, true, "internal", vec![crate::device::FakeFault::LostOnCall("tx_open", 0)]);
        let ArmRig { mut radio, spy, core, events } = rig;
        let error = radio.arm().unwrap_err();
        assert_eq!(error.message, "UR-13: fake: the device is gone (lost on tx_open)");
        assert!(core.is_lost());
        radio.cleanup();
        assert_eq!(spy.order(), ["rx_open", "rx_stop", "rates", "tx_open", "mark_lost"]);
        let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
        assert_eq!(delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count(), 1, "{delivered:?}");
    }

    #[test]
    fn ur_29_a_lost_reference_read_at_arm_is_published_before_any_open() {
        // UR-29, #101: the external reference's sensor read is the first device call of `arm`; nothing is opened after the loss.
        let rig = arm_rig(true, true, "external", vec![crate::device::FakeFault::LostOnCall("ref_locked", 0)]);
        assert_loss_published_at_arm(rig, "ref_locked");
    }

    #[test]
    fn ur_29_a_lost_rate_read_at_arm_is_published_and_the_streamer_is_not_closed() {
        // UR-29, UR-13, #101: the open succeeded and the direction's first rate read finds the device gone: the loss is published, no `rx_close` or
        // `tx_close` reaches the gone device, and the direction is not recorded as compared.
        for tx in [false, true] {
            let rig = arm_rig(!tx, tx, "internal", vec![crate::device::FakeFault::LostOnCall("rates", 0)]);
            let dir = if tx { Dir::Tx } else { Dir::Rx };
            let core = rig.core.clone();
            assert_loss_published_at_arm(rig, "rates");
            assert!(!core.rates_checked_of(0, dir), "{dir:?}: a lost read compared nothing");
        }
    }

    #[test]
    fn ur_13_a_refusal_at_arm_that_is_not_a_loss_is_unchanged() {
        // UR-13: a refusal that is not a loss keeps its text and kind, publishes nothing, and `cleanup` closes the device's streams once.
        use crate::device::FakeFault;
        let cases: [(&str, bool, bool, &str, FakeFault, &str); 4] = [
            ("reference sensor", true, true, "external", FakeFault::RefLockedFails(std::time::Duration::ZERO), "UR-13: fake: the reference sensor read failed"),
            ("transmit open", false, true, "internal", FakeFault::TxOpenFails(0), "UR-13: fake: scripted refusal of transmit open"),
            ("rx rates", true, false, "internal", FakeFault::RatesMismatch(0), "UR-13: the rx rates the device reports are not the profile's rate set"),
            ("tx rates", false, true, "internal", FakeFault::RatesMismatch(0), "UR-13: the tx rates the device reports are not the profile's rate set"),
        ];
        for (name, rx, tx, clock_source, fault, text) in cases {
            let mut rig = arm_rig(rx, tx, clock_source, vec![fault]);
            let error = rig.radio.arm().unwrap_err();
            assert_eq!((error.kind, error.message.as_str()), (ModuleErrorKind::Rejected, text), "{name}");
            assert!(!rig.core.is_lost(), "{name}");
            rig.radio.cleanup();
            let order = rig.spy.order();
            assert_eq!(order.iter().filter(|call| **call == "close_streams").count(), 1, "{name}: {order:?}");
            assert!(!order.contains(&"mark_lost"), "{name}: {order:?}");
            if name.ends_with("rates") {
                let rates = order.iter().position(|call| *call == "rates").unwrap();
                assert!(order[rates + 1..].iter().any(|call| call.ends_with("_close") && !call.starts_with("close")), "{name}: the refused streamer is closed at once: {order:?}");
            }
            assert!(rig.device_lost_events().is_empty(), "{name}");
        }
    }

    #[test]
    fn ur_36_a_successful_open_moves_the_generation_on_even_when_its_check_refuses() {
        // UR-36: every successful open is a new streamer, so the generation moves on; the rate
        // comparison that follows is refused by the direction's stored outcome, and then the set
        // and the configuration are unknown.
        let (core, _device, _time, _events) = test_support::rig_with(FakeConfig { faults: vec![crate::device::FakeFault::RatesMismatch(0)], ..FakeConfig::default() }, vec![Arc::new(NoLink)]);
        assert!(core.check_rates(Dir::Tx, 0).is_err());
        let before = lock(&core.streams).stream(stream_key(Dir::Tx, 0)).generation;
        assert!(core.open_streamer(Dir::Tx, 0, Channels::first(1)).is_err());
        let streams = lock(&core.streams);
        let tx = streams.stream(stream_key(Dir::Tx, 0));
        assert_eq!(tx.generation, before + 1, "the open succeeded: a new streamer");
        assert!(matches!(tx.set, core::DeviceSet::Unknown), "the refused comparison keeps no set: {:?}", tx.set);
        assert_eq!(tx.configured, None);
    }

    #[test]
    fn ur_36_a_failed_open_moves_no_generation() {
        // UR-36: a failed open is no new streamer, so the generation stands; the set is unknown.
        let config = FakeConfig { faults: vec![crate::device::FakeFault::RxOpenFails], ..FakeConfig::default() };
        let (core, _device, _time, _events) = test_support::rig_with(config, vec![Arc::new(NoLink)]);
        let before = lock(&core.streams).stream(stream_key(Dir::Rx, 0)).generation;
        assert!(core.open_streamer(Dir::Rx, 0, Channels::first(1)).is_err());
        let streams = lock(&core.streams);
        let rx = streams.stream(stream_key(Dir::Rx, 0));
        assert_eq!(rx.generation, before, "the open failed: no new streamer");
        assert!(matches!(rx.set, core::DeviceSet::Unknown), "{:?}", rx.set);
    }

    fn thread_names(radio: &UhdRadio) -> Vec<String> {
        radio.running.as_ref().unwrap().threads.iter().map(|(name, _)| name.clone()).collect()
    }

    #[test]
    fn ur_15_every_declared_stream_starts_its_own_thread() {
        // UR-15, RM-29 (U1): a layout declares a stream per channel and starts one owner per
        // stream, named for it, whether or not the stream holds a channel; `stop` joins all
        // five.
        let mut radio = prepared_with(2, 2);
        radio.start(None).unwrap();
        assert_eq!(thread_names(&radio), ["uhd-rx-s0", "uhd-rx-s1", "uhd-tx-s0", "uhd-tx-s1", "uhd-control"]);
        radio.stop(StopMode::Orderly).unwrap();
        assert!(radio.detached.is_empty(), "{:?}", radio.detached);
        assert!(radio.running.as_ref().unwrap().threads.is_empty(), "every thread was joined");
    }

    #[test]
    fn ur_15_a_failed_rx_owner_spawn_abandons_its_started_chain_before_cleanup() {
        let binding: Binding = serde_json::from_value(json!({
            "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
            "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
            "selector": { "args": ["type=fake-rig"], "rx": ["0:A:ubx:0", "0:B:ubx:0"], "tx": ["0:A:ubx:0", "0:B:ubx:0"] }
        }))
        .unwrap();
        let inner = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
        let device: Arc<dyn Device> = inner.clone();
        let mut radio = UhdRadio::from_binding(&binding, crate::Bundle::one(device)).unwrap();
        let (core, time, _) = test_support::rig_on_description_links(inner.clone(), vec![vec![Arc::new(NoLink)], Vec::new()], BTreeMap::new(), radio.description.clone());
        // A start queued seconds ahead on a held clock: the radio keeps it until something cancels it.
        let _guard = test_support::clock_guard(&inner.host());
        test_support::device_at(&core, &time, &inner, 0);
        let origin = core.ticks(5_000_000_000);
        let handle = core.clocks.declare_sample_clock(core.stream_node(Dir::Rx, 0), core.root, ezsdr_kernel::time::Rational::new(200, 1).unwrap()).unwrap();
        core.device.rx_open(0, &[0]).unwrap();
        lock(&core.streams).record_open(stream_key(Dir::Rx, 0), Some(Channels::first(1)));
        radio.prepared = Some(Prepared {
            core: core.clone(),
            actions: Arc::new(NoActions),
            config: core.description.defaults(),
            rx: vec![PreparedStream { k: 0, handle: Some(handle), channels: Channels::first(1), clock: None }, PreparedStream { k: 1, handle: None, channels: Channels::first(0), clock: None }],
            tx: (0..2).map(|k| PreparedStream { k, handle: None, channels: Channels::first(0), clock: None }).collect(),
        });
        radio.fail_next_rx_spawn = true;
        // A line with a segment (the clock is past its origin, so the stop's end cuts it after a sample), put there once `start` has built its lines (`Control::new` replaces them) and
        // before the receive owner is spawned, so that a stop that recorded without uhd-control having run would write a row (UR-30).
        let seeded = core.clone();
        test_support::probe(&core, "start_stream_first_start_before_gate", move |_| seed_transmit_line(&seeded));
        test_support::device_at(&core, &time, &inner, core.ticks(100_000_000));

        let error = radio.start(Some(core.at(origin))).unwrap_err();

        assert!(error.message.contains("scripted thread spawn failure"), "{error:?}");
        assert!(radio.stopped, "start failure ran Provider::stop");
        // UR-30: uhd-control was never spawned, so the refused start has no `segments` row.
        assert!(lock(&core.rec).segments.is_empty(), "{:?}", lock(&core.rec).segments.to_vec());
        let started = inner.calls().iter().position(|call| *call == format!("rx_start 0 {origin}")).expect("the initial RX start succeeded");
        let chain = core.rx_chain[0].lock();
        assert_eq!(chain.device(), core::RxDevice::Uncertain);
        assert_eq!(chain.segment(), None);
        assert!(chain.end_now());
        assert_eq!(chain.terminate(), Some(StopMode::Abort));
        drop(chain);

        radio.cleanup();
        let calls = inner.calls();
        let close = calls.iter().position(|call| call == "close_streams").expect("cleanup closed the streamers");
        assert!(calls[started + 1..close].iter().all(|call| !call.starts_with("rx_")), "no RX call follows the orphaned start before cleanup: {calls:?}");
        assert_eq!(calls[close + 1..].len(), 0, "close_streams is the final device call: {calls:?}");
        assert_eq!(calls.iter().filter(|call| *call == "close_streams").count(), 1);
        assert_eq!(core.rx_chain[0].lock().device(), core::RxDevice::Uncertain, "cleanup leaves the documented uncertain state");

        // The queued start outlives the close; the next open of the streamer stops it before the streamer is used (UR-16), and nothing arrives at its origin.
        core.open_streamer(Dir::Rx, 0, Channels::first(1)).unwrap();
        let calls = inner.calls();
        assert_eq!(&calls[close + 1..][..2], ["rx_open 0 [0]", "rx_stop 0 now"], "{calls:?}");
        test_support::device_at(&core, &time, &inner, origin - core.ticks(50_000_000));
        for _ in 0..6 {
            assert_eq!(inner.rx_recv(0, 2_000, Wall::from_millis(100), false), crate::device::RxRecv::Timeout, "the orphaned start delivered: {:?}", inner.calls());
        }
        assert!(inner.time_now().unwrap() >= origin + core.ticks(500_000_000));
    }

    /// A layout with two receive front ends and one transmit one (P1b).
    fn two_rx_description() -> channels::Description {
        use ezsdr_kernel::spec::{Ident, Scalar, Value};
        let selector = BTreeMap::from([
            (Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0"), Scalar::from("0:B:ubx:0")])),
            (Ident::parse("tx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")])),
        ]);
        let layout = ezsdr_radio::channels::from_selector(&selector).unwrap();
        ezsdr_radio::channels::Description::new(&layout, 2_000)
    }

    /// A `FakeDevice` whose first receive call of stream 0 finds the device lost (P1b): that
    /// stream's owner publishes the loss while `start` goes on to stream 1.
    struct LostInReceive {
        inner: Arc<FakeDevice>,
        marked: Mutex<Option<Sender<()>>>,
    }

    impl Device for LostInReceive {
        fn describe(&self) -> Json {
            self.inner.describe()
        }
        fn fidelity(&self) -> ezsdr_kernel::module_api::Fidelity {
            self.inner.fidelity()
        }
        fn master_clock_rate(&self) -> u64 {
            self.inner.master_clock_rate()
        }
        fn channels(&self, dir: Dir) -> Result<usize, crate::DeviceError> {
            self.inner.channels(dir)
        }
        fn front_end(&self, dir: Dir, chan: usize) -> Result<String, crate::DeviceError> {
            self.inner.front_end(dir, chan)
        }
        fn serial(&self) -> Result<String, crate::DeviceError> {
            self.inner.serial()
        }
        fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), crate::DeviceError> {
            self.inner.set_subdev_spec(dir, markup)
        }
        fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, crate::DeviceError> {
            self.inner.rates(dir, chan)
        }
        fn set_sources(&self, clock: &str, time: &str) -> Result<(), crate::DeviceError> {
            self.inner.set_sources(clock, time)
        }
        fn set_time_now(&self, ticks: i64) -> Result<(), crate::DeviceError> {
            self.inner.set_time_now(ticks)
        }
        fn time_now(&self) -> Result<i64, crate::DeviceError> {
            self.inner.time_now()
        }
        fn time_last_pps(&self) -> Result<i64, crate::DeviceError> {
            self.inner.time_last_pps()
        }
        fn set_time_next_pps(&self, ticks: i64) -> Result<(), crate::DeviceError> {
            self.inner.set_time_next_pps(ticks)
        }
        fn ref_locked(&self) -> Result<Option<bool>, crate::DeviceError> {
            self.inner.ref_locked()
        }
        fn lo_locked(&self, dir: crate::Dir, chan: usize) -> Result<Option<bool>, crate::DeviceError> {
            self.inner.lo_locked(dir, chan)
        }
        fn apply(&self, dir: Dir, chan: usize, settings: &Settings) -> Result<crate::device::Applied, crate::DeviceError> {
            self.inner.apply(dir, chan, settings)
        }
        fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), crate::DeviceError> {
            self.inner.rx_open(stream, channels)
        }
        fn rx_start(&self, stream: usize, at: i64) -> Result<(), crate::DeviceError> {
            self.inner.rx_start(stream, at)
        }
        fn rx_packet_samples(&self, stream: usize) -> usize {
            self.inner.rx_packet_samples(stream)
        }
        fn rx_stop(&self, stream: usize) -> Result<(), crate::DeviceError> {
            self.inner.rx_stop(stream)
        }
        fn rx_recv(&self, stream: usize, n: usize, timeout: Wall, one_packet: bool) -> crate::device::RxRecv {
            if stream == 0 {
                return crate::device::RxRecv::Failed(crate::DeviceError { lost: true, message: "test: lost in stream 0's receive".to_owned(), device: None, reached: true });
            }
            self.inner.rx_recv(stream, n, timeout, one_packet)
        }
        fn tx_open(&self, stream: usize, channels: &[usize]) -> Result<(), crate::DeviceError> {
            self.inner.tx_open(stream, channels)
        }
        fn tx_send(&self, stream: usize, samples: &[&[crate::Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: Wall) -> Result<usize, crate::DeviceError> {
            self.inner.tx_send(stream, samples, at, sob, eob, timeout)
        }
        fn tx_async(&self, stream: usize, timeout: Wall) -> Result<Option<crate::device::TxReport>, crate::DeviceError> {
            self.inner.tx_async(stream, timeout)
        }
        fn rx_close(&self, stream: usize) {
            self.inner.rx_close(stream)
        }
        fn tx_close(&self, stream: usize) {
            self.inner.tx_close(stream)
        }
        fn close_streams(&self) {
            self.inner.close_streams()
        }
        fn mark_lost(&self) {
            self.inner.mark_lost();
            if let Some(marked) = self.marked.lock().unwrap().take() {
                let _ = marked.send(());
            }
        }
        fn host(&self) -> crate::host::HostClock {
            self.inner.host()
        }
        fn raise_thread_priority(&self) -> Result<(), crate::DeviceError> {
            self.inner.raise_thread_priority()
        }
    }

    #[test]
    fn ur_15_a_loss_published_by_an_owner_stops_the_next_stream_s_start() {
        a_loss_published_by_an_owner_stops_the_next_stream_s_start(true);
    }

    #[test]
    fn ur_15_a_loss_published_by_an_owner_stops_a_next_stream_without_a_first_segment() {
        // UR-29, UR-15: a stream with no first segment makes no device call, but its owner is no more spawned after a published loss than a started stream's.
        a_loss_published_by_an_owner_stops_the_next_stream_s_start(false);
    }

    fn a_loss_published_by_an_owner_stops_the_next_stream_s_start(second_first_segment: bool) {
        // UR-29, UR-15 (P1b): stream 0's owner finds the device lost while `start` goes on;
        // the published loss stops stream 1 before any device call of its own.
        let binding: Binding = serde_json::from_value(json!({
            "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
            "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
            "selector": { "args": ["type=fake-rig"],  "rx": ["0:A:ubx:0", "0:B:ubx:0"], "tx": ["0:A:ubx:0"] }
        }))
        .unwrap();
        let inner = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
        let (mark, marked) = mpsc::channel();
        let device: Arc<dyn Device> = Arc::new(LostInReceive { inner: inner.clone(), marked: Mutex::new(Some(mark)) });
        let bundle = crate::Bundle::one(device.clone());
        let mut radio = UhdRadio::from_binding(&binding, bundle.clone()).unwrap();
        let links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>> = (0..2).map(|_| vec![Arc::new(NoLink) as Arc<dyn ezsdr_kernel::stream::DataLink>]).collect();
        let (core, _time, _events) = test_support::rig_on_bundle_links(bundle, links, two_rx_description());
        core.device.rx_open(0, &[0]).unwrap();
        core.device.rx_open(1, &[1]).unwrap();
        let handle = |k: usize| core.clocks.declare_sample_clock(core.stream_node(Dir::Rx, k), core.root, ezsdr_kernel::time::Rational::new(200, 1).unwrap()).unwrap();
        radio.prepared = Some(Prepared {
            core: core.clone(),
            actions: Arc::new(NoActions),
            config: BTreeMap::new(),
            rx: (0..2).map(|k| PreparedStream { k, handle: (k == 0 || second_first_segment).then(|| handle(k)), channels: Channels::first(1), clock: None }).collect(),
            tx: Vec::new(),
        });
        let flagged = Mutex::new(Some(marked));
        let probe_core = core.clone();
        // `start` passes this probe once per receive owner it spawned.
        let spawned = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let spawns = spawned.clone();
        test_support::probe(&core, "start_stream", move |_| {
            spawns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let Some(marked) = flagged.lock().unwrap().take() else { return };
            // The `Bundle` marks the device at the lost answer, before the owner publishes it: wait for the publication itself.
            marked.recv_timeout(Wall::from_secs(10)).expect("stream 0's receive found the device lost");
            let published = std::time::Instant::now();
            while !probe_core.is_lost() {
                assert!(published.elapsed() < std::time::Duration::from_secs(10), "stream 0's owner published the loss");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
        let error = radio.start(None).unwrap_err();
        assert_eq!(error.kind, ModuleErrorKind::Rejected, "{error:?}");
        assert!(error.message.starts_with("UR-15:"), "{}", error.message);
        assert!(!inner.calls().iter().any(|call| call.starts_with("rx_start 1")), "stream 1 was not started: {:?}", inner.calls());
        assert_eq!(spawned.load(std::sync::atomic::Ordering::SeqCst), 1, "stream 1's owner was not spawned after the published loss, with a first segment or without");
        radio.cleanup();
        let calls = inner.calls();
        assert_eq!(calls.iter().filter(|call| *call == "mark_lost").count(), 1, "{calls:?}");
        assert!(!calls.iter().any(|call| call == "close_streams"), "a lost device's streamers are not closed: {calls:?}");
    }

    /// A radio of two receive streams over a FakeDevice with `faults`, prepared and not started, with its Core and device.
    fn two_rx_prepared(faults: Vec<crate::device::FakeFault>) -> (UhdRadio, Arc<Core>, Arc<FakeDevice>) {
        let binding: Binding = serde_json::from_value(json!({
            "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
            "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
            "selector": { "args": ["type=fake-rig"],  "rx": ["0:A:ubx:0", "0:B:ubx:0"], "tx": ["0:A:ubx:0"] }
        }))
        .unwrap();
        let inner = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, faults, ..FakeConfig::default() }));
        let device: Arc<dyn Device> = inner.clone();
        let bundle = crate::Bundle::one(device.clone());
        let mut radio = UhdRadio::from_binding(&binding, bundle.clone()).unwrap();
        let links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>> = (0..2).map(|_| vec![Arc::new(NoLink) as Arc<dyn ezsdr_kernel::stream::DataLink>]).collect();
        let (core, _time, _events) = test_support::rig_on_bundle_links(bundle, links, two_rx_description());
        core.device.rx_open(0, &[0]).unwrap();
        core.device.rx_open(1, &[1]).unwrap();
        let handle = |k: usize| core.clocks.declare_sample_clock(core.stream_node(Dir::Rx, k), core.root, ezsdr_kernel::time::Rational::new(200, 1).unwrap()).unwrap();
        radio.prepared = Some(Prepared {
            core: core.clone(),
            actions: Arc::new(NoActions),
            config: BTreeMap::new(),
            rx: (0..2).map(|k| PreparedStream { k, handle: Some(handle(k)), channels: Channels::first(1), clock: None }).collect(),
            tx: Vec::new(),
        });
        (radio, core, inner)
    }

    #[test]
    fn ur_29_a_loss_published_just_before_a_later_stream_s_first_start_gate_makes_no_call() {
        // UR-29, UR-15: stream 0 is begun and its owner runs; a loss published after `start` read `!is_lost()` and before stream 1's first start's gate makes no start call for stream 1, the start is refused with UR-15's message, stream 0's owner is joined, and no receive call follows the loss.
        // One-line wrong change: no gate on that start: `rx_start 1` is called after the loss.
        let (mut radio, core, inner) = two_rx_prepared(Vec::new());
        // Stream 0's owner passes this probe on its own thread at each turn it finds the device alive: a count above 0 is that it ran before the loss.
        let owner_turns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let turns = owner_turns.clone();
        test_support::probe(&core, "rx_after_early_loss_check", move |_| {
            turns.fetch_add(1, Ordering::SeqCst);
        });
        let hook_core = core.clone();
        let (reached, seen) = (std::sync::atomic::AtomicUsize::new(0), owner_turns.clone());
        test_support::probe(&core, "start_stream_first_start_before_gate", move |_| {
            // The second stream's first start is the one the loss comes before, once stream 0's owner has taken a turn.
            if reached.fetch_add(1, Ordering::SeqCst) == 1 {
                let wait = std::time::Instant::now();
                while seen.load(Ordering::SeqCst) == 0 && wait.elapsed() < Wall::from_secs(10) {
                    std::thread::sleep(Wall::from_millis(1));
                }
                hook_core.device_lost(Some(0), "test: lost before stream 1's first start's gate");
            }
        });
        let result = radio.start(None);
        // The call log first: a start that was made after the loss is the failure, whatever `start` returned.
        let calls = inner.calls();
        let mark = calls.iter().position(|call| call == "mark_lost").expect("the loss marks the device");
        assert!(calls.iter().any(|call| call.starts_with("rx_start 0")), "stream 0 was begun: {calls:?}");
        assert!(!calls.iter().any(|call| call.starts_with("rx_start 1")), "stream 1 was not started: {calls:?}");
        assert!(calls[mark..].iter().all(|call| call == "mark_lost"), "no device call follows the loss: {calls:?}");
        let error = result.unwrap_err();
        assert_eq!(error.kind, ModuleErrorKind::Rejected, "{error:?}");
        // The gate's own refusal, not the Bundle's: a start made through the latched Bundle would carry its refusal text after "UR-15:".
        assert_eq!(error.message, "UR-15: the device was lost before stream 1 was started");
        assert!(core.is_lost(), "the pre-gate hook published the loss");
        let joined_at = owner_turns.load(Ordering::SeqCst);
        assert!(joined_at > 0, "stream 0's owner ran before the loss");
        radio.cleanup();
        assert_eq!(owner_turns.load(Ordering::SeqCst), joined_at, "stream 0's owner was joined by the refused start: it makes no turn after it");
        let calls = inner.calls();
        assert!(calls[calls.iter().position(|call| call == "mark_lost").unwrap()..].iter().all(|call| call == "mark_lost"), "cleanup makes no device call after the loss: {calls:?}");
    }

    #[test]
    fn ur_29_a_lost_later_start_is_published_by_start_itself() {
        // UR-29, UR-15 (P1a): stream 1's `rx_start` answers lost after stream 0's owner began. `start` hands that error to `publish_loss` itself, on its own thread, before it refuses. Which thread's
        // publication wins is not promised: the Bundle refuses stream 0's owner's next receive with the same answer, so the owner can publish the same event first. The call is what is observed.
        let (mut radio, core, _inner) = two_rx_prepared(vec![crate::device::FakeFault::LostOnCall("rx_start", 1)]);
        let callers = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = callers.clone();
        test_support::probe(&core, "publish_loss_of_a_lost_error", move |_| seen.lock().unwrap().push(std::thread::current().id()));
        let error = radio.start(None).unwrap_err();
        assert_eq!(error.kind, ModuleErrorKind::Rejected, "{error:?}");
        assert!(error.message.starts_with("UR-15:"), "{}", error.message);
        assert!(core.is_lost(), "the loss was published before start refused");
        let here = std::thread::current().id();
        assert_eq!(callers.lock().unwrap().iter().filter(|caller| **caller == here).count(), 1, "start passed the lost error to publish_loss once");
        radio.cleanup();
    }

    #[test]
    fn ur_26_the_control_thread_is_joined_before_every_stream() {
        // UR-26 (C1): `Provider::stop` joins uhd-control first, then the transmit streams in
        // order, then the receive streams. Five threads that never finish leave the order in
        // `rejected`.
        let mut radio = prepared_with(2, 2);
        let core = radio.prepared.as_ref().unwrap().core.clone();
        let mut senders = Vec::new();
        let mut threads = Vec::new();
        for name in ["uhd-control", "uhd-tx-s0", "uhd-tx-s1", "uhd-rx-s0", "uhd-rx-s1"] {
            let (release, wait) = mpsc::channel::<()>();
            senders.push(release);
            let handle = core
                .device
                .host()
                .spawn(name, move || {
                    let _ = wait.recv();
                })
                .unwrap();
            threads.push((name.to_owned(), handle));
        }
        let (to_tx, _tx) = mpsc::channel();
        let (to_rx, _rx) = mpsc::channel();
        radio.running = Some(Running { to_tx: vec![to_tx.clone(), to_tx], to_rx: vec![to_rx.clone(), to_rx], threads });
        radio.stop(StopMode::Orderly).unwrap();
        radio.cleanup();
        drop(senders);
        let rejected = &radio.instance.sections[&section("rejected")];
        let order: Vec<String> = rejected
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["reason"].as_str().is_some_and(|reason| reason.contains("did not join")))
            .map(|row| row["thread"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(order, ["uhd-control", "uhd-tx-s0", "uhd-tx-s1", "uhd-rx-s0", "uhd-rx-s1"], "{rejected}");
    }

    fn manual_core() -> (Arc<Core>, crate::HostClock) {
        let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
        let host = device.host();
        let (core, _time, _events) = test_support::rig_on(device, Vec::new(), 2_000);
        (core, host)
    }

    fn did_not_join(core: &Core) -> usize {
        lock(&core.rec).rejected.iter().filter(|row| row["reason"].as_str().is_some_and(|reason| reason.contains("did not join"))).count()
    }

    #[test]
    fn ur_16_join_waits_idle_on_the_manual_clock_so_a_thread_that_needs_the_clock_ends() {
        test_support::bounded("a join of a thread that sleeps on the held clock", Wall::from_secs(30), || {
            let (core, host) = manual_core();
            let mut radio = prepared_with(1, 1);
            radio.running = Some(Running { to_tx: Vec::new(), to_rx: Vec::new(), threads: Vec::new() });
            // Registered before the thread exists: the clock stays held, and so the thread's sleep pending, until the join waits.
            let _driver = host.drive();
            let h = host.clone();
            let handle = host.spawn("uhd-control", move || h.sleep(Wall::from_millis(1))).unwrap();
            radio.running.as_mut().unwrap().threads.push(("uhd-control".to_owned(), handle));
            let deadline = Instant::now() + Wall::from_secs(10);
            while host.blocked() < 1 {
                assert!(Instant::now() < deadline, "the thread entered its sleep");
                std::thread::sleep(Wall::from_millis(1));
            }
            radio.join_stage(&core, &["uhd-control".to_owned()]);
            assert_eq!(did_not_join(&core), 0, "{:?}", lock(&core.rec).rejected);
            assert!(radio.detached.is_empty());
        });
    }

    /// A stage of `threads` threads held on a channel, joined in real time (the seam unset) while the manual clock is held.
    fn the_bound_cuts_in_real_time_while_the_clock_is_held(threads: usize) {
        let (core, host) = manual_core();
        let mut radio = prepared_with(1, 1);
        radio.running = Some(Running { to_tx: Vec::new(), to_rx: Vec::new(), threads: Vec::new() });
        let names: Vec<String> = (0..threads).map(tx_name).collect();
        let mut releases = Vec::new();
        for name in &names {
            let (release, released) = mpsc::channel::<()>();
            releases.push(release);
            let handle = host
                .spawn(name, move || {
                    let _ = released.recv();
                })
                .unwrap();
            radio.running.as_mut().unwrap().threads.push((name.clone(), handle));
        }
        let (woken, woken_rx) = mpsc::channel();
        let (go, gate) = mpsc::channel::<()>();
        let joiner = {
            let (core, names) = (core.clone(), names.clone());
            std::thread::spawn(move || {
                crate::host::pause_next_wake(woken, gate);
                let began = Instant::now();
                radio.join_stage(&core, &names);
                (radio, began.elapsed())
            })
        };
        if let Err(error) = woken_rx.recv_timeout(Wall::from_secs(10)) {
            // A joiner that panicked before any wake drops the sender: a failure, not a bound.
            assert!(matches!(error, std::sync::mpsc::RecvTimeoutError::Timeout), "the joiner ended before any clock wait: {error:?}");
            test_support::infra("a clock wait of the join did not end on its own real deadline within 10 s while the clock was held");
            panic!("a clock wait of the join ended on its own real deadline while the clock was held");
        }
        let _ = go.send(());
        let (radio, elapsed) = joiner.join().unwrap();
        assert!(elapsed >= JOIN_BOUND, "{elapsed:?}");
        assert_eq!(did_not_join(&core), threads);
        assert!(names.iter().all(|name| radio.detached.contains(name)), "{:?}", radio.detached);
        drop(releases);
    }

    #[test]
    fn ur_16_the_join_bound_cuts_in_real_time_while_the_manual_clock_is_held() {
        test_support::bounded("a join of threads that hold the clock", Wall::from_secs(30), || {
            the_bound_cuts_in_real_time_while_the_clock_is_held(1);
            the_bound_cuts_in_real_time_while_the_clock_is_held(2);
        });
    }

    /// UR-16's scenarios: a radio of two streams per direction whose threads the test spawns, with `running` set by hand (as `stop`
    /// reads it), the device and event collector of its core, and nothing that waits on device time (the rig's clock is manual).
    fn running_radio() -> (UhdRadio, Arc<Core>, Arc<FakeDevice>, Arc<ezsdr_kernel::event::EventCollector>) {
        let (mut radio, _, device, events) = prepared_rig(2, 2);
        radio.running = Some(Running { to_tx: Vec::new(), to_rx: Vec::new(), threads: Vec::new() });
        let core = radio.prepared.as_ref().unwrap().core.clone();
        (radio, core, device, events)
    }

    /// A thread named `name` that panics once the returned sender is released.
    fn panics_when_released(radio: &mut UhdRadio, core: &Arc<Core>, name: &str) -> Sender<()> {
        let (release, wait) = mpsc::channel::<()>();
        radio
            .spawn(core, name.to_owned(), move || {
                let _ = wait.recv();
                panic!("test: a Provider thread panics");
            })
            .unwrap();
        release
    }

    fn thread_finished(radio: &UhdRadio, name: &str) -> bool {
        radio.running.as_ref().unwrap().threads.iter().find(|(n, _)| n == name).is_some_and(|(_, handle)| handle.is_finished())
    }

    /// Waits, in wall time, until `reached`; the test's `bounded` is the only limit.
    fn wall_until(mut reached: impl FnMut() -> bool) {
        while !reached() {
            std::thread::sleep(Wall::from_millis(1));
        }
    }

    /// Every thread the test spawned has finished, so `stop` joins finished threads only and no handler is still running.
    fn all_finished(radio: &UhdRadio) {
        wall_until(|| radio.running.as_ref().unwrap().threads.iter().all(|(_, handle)| handle.is_finished()));
    }

    fn rows(core: &Core, what: &str) -> Vec<Json> {
        lock(&core.rec).timing.iter().filter(|row| row["what"] == what).cloned().collect()
    }

    fn panic_rows(core: &Core, thread: &str) -> usize {
        lock(&core.rec).rejected.iter().filter(|row| row["thread"] == thread && row["reason"] == "panicked").count()
    }

    /// The device's `mark_lost` calls (the core's device), the `DEVICE_LOST` events and the `device_lost` rows all number one.
    /// A panic's loss names no device (UR-29), in the event's message and in the row.
    fn assert_one_loss(core: &Core, device: &FakeDevice, events: &ezsdr_kernel::event::EventCollector, message: &str) {
        assert_one_loss_of(core, device, events, &format!("device unknown: {message}"), None);
    }

    /// As `assert_one_loss`, the event's whole `message` and the row's `device` given.
    fn assert_one_loss_of(core: &Core, device: &FakeDevice, events: &ezsdr_kernel::event::EventCollector, message: &str, index: Option<usize>) {
        test_support::assert_one_device_lost(core, events, message, index);
        assert_eq!(device.calls().iter().filter(|call| *call == "mark_lost").count(), 1, "{:?}", device.calls());
    }

    /// UR-30: the stop wrote the segments still on the lines, each once: one row for each segment of a line's plan (nothing was handed back here), none twice.
    fn assert_segments_written_once(core: &Core) {
        let rows = lock(&core.rec).segments.to_vec();
        let streams = lock(&core.streams);
        let planned: usize = [Dir::Rx, Dir::Tx]
            .into_iter()
            .flat_map(|dir| (0..streams.count(dir)).map(move |k| (dir, k)))
            .filter_map(|(dir, k)| streams.line(core::stream_key(dir, k)))
            .map(|line| line.plan.len())
            .sum();
        drop(streams);
        assert!(planned > 0, "the rig holds a line with a segment, or this pins nothing");
        assert_eq!(rows.len(), planned, "{rows:?}");
        let mut keys: Vec<_> = rows.iter().map(|row| (row["direction"].as_str().unwrap().to_owned(), row["stream"].as_u64(), row["origin"]["ticks"].as_i64())).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), rows.len(), "a segment is written once: {rows:?}");
    }

    /// A transmit stream 0 line, as `Provider::stop` finds one on a layout (the stage rig prepares none): its plan holds the transmit clock's one segment.
    fn seed_transmit_line(core: &Core) {
        let config = ezsdr_radio::timeline::Config { channels: ezsdr_radio::timeline::Channels::first(1), ratio: ezsdr_kernel::time::Rational::new(100, 1).unwrap() };
        let stream = ezsdr_radio::timeline::Stream { direction: ezsdr_kernel::stream::Direction::Tx, origin: 0, config, lead: 0, call: 0, allowance: 0 };
        lock(&core.streams).lines.insert(core::stream_key(Dir::Tx, 0), ezsdr_radio::timeline::Line::new(stream));
    }

    /// The segments of the receive stream 0 line the real-owner tests start from: the Run's first segment, cut by a `Stop` at 0 (it ends at once, no sample), then `start_rx` 2 at 5 ms,
    /// a `Stop` at 40 ms and `start_rx` 4 at 50 ms (the start lead is 10 ms, so both segments have begun by the 100 ms the clock stands at).
    fn seed_receive_restarts(core: &Core) {
        let ms = |n: i64| core.ticks(n * 1_000_000);
        let config = ezsdr_radio::timeline::Config { channels: ezsdr_radio::timeline::Channels::first(1), ratio: ezsdr_kernel::time::Rational::new(200, 1).unwrap() };
        let stream = ezsdr_radio::timeline::Stream { direction: ezsdr_kernel::stream::Direction::Rx, origin: 0, config, lead: ms(10), call: 2_000, allowance: 0 };
        let mut line = ezsdr_radio::timeline::Line::new(stream);
        let key = core::stream_key(Dir::Rx, 0);
        let mut streams = lock(&core.streams);
        for (e, seq, kind) in [
            (0, 1, ezsdr_radio::timeline::Kind::Stop),
            (ms(5), 2, ezsdr_radio::timeline::Kind::Start { bound: None }),
            (ms(40), 3, ezsdr_radio::timeline::Kind::Stop),
            (ms(50), 4, ezsdr_radio::timeline::Kind::Start { bound: None }),
        ] {
            line.book(ezsdr_radio::timeline::Item { e, seq, ready: e, delivered: None, refused: false, kind }).unwrap();
            if matches!(kind, ezsdr_radio::timeline::Kind::Start { .. }) {
                streams.stream_mut(key).configs.insert(seq, Arc::new(control::ColdConfig::new(BTreeMap::new())));
            }
        }
        streams.lines.insert(key, line);
    }

    fn command_rejections(events: &ezsdr_kernel::event::EventCollector) -> usize {
        events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).iter().filter(|event| event.kind.as_str() == kinds::COMMAND_REJECTED).count()
    }

    /// The `sequence` of each `rx` row of `segments`, in the order written.
    fn segment_sequences(core: &Core) -> Vec<Json> {
        lock(&core.rec).segments.to_vec().iter().filter(|row| row["direction"] == "rx").map(|row| row["sequence"].clone()).collect()
    }

    /// A real uhd-rx for receive stream 0 on the manual-clock rig at 100 ms, whose first configure the device refuses and which waits, inside that configure (`Core::probe("apply")`), until
    /// the test releases it: it has ended its first segment and read `start_rx` 2, which `Provider::stop` finds in the plan. `done` says its thread has returned.
    struct RealOwner {
        radio: UhdRadio,
        core: Arc<Core>,
        events: Arc<ezsdr_kernel::event::EventCollector>,
        release: mpsc::Sender<()>,
        done: mpsc::Receiver<()>,
        _clock: crate::host::Driver,
    }

    fn real_owner(rows_per_kind: usize) -> RealOwner {
        let refuse = crate::device::FakeFault::WrongRate { claimed: 1e6, applied: 1e6 - 1_000.0, nth: 0 };
        let (mut radio, _, device, time, events) = prepared_rig_on(1, 1, FakeConfig { faults: vec![refuse], ..FakeConfig::default() });
        let core = radio.prepared.as_ref().unwrap().core.clone();
        let clock = test_support::clock_guard(&device.host());
        test_support::device_at(&core, &time, &device, core.ticks(100_000_000));
        *lock(&core.rec) = core::Records::with_limit(rows_per_kind);
        seed_receive_restarts(&core);
        let handle = core.clocks.declare_sample_clock(core.id.child("rx").unwrap(), core.root, ezsdr_kernel::time::Rational::new(200, 1).unwrap()).unwrap();
        let set = Channels::first(1);
        core.device.rx_open(0, &[0]).unwrap();
        lock(&core.streams).record_open(core::stream_key(Dir::Rx, 0), Some(set));
        core.device.rx_start(0, 0).unwrap();
        let (to_rx, commands) = mpsc::channel::<RxCmd>();
        let mut owner = Rx::new(core.clone(), 0, commands, Some((handle, set, 0)), None);
        let (reached, reached_rx) = mpsc::channel::<()>();
        let (release, release_rx) = mpsc::channel::<()>();
        let (first, reached, release_rx) = (AtomicBool::new(true), Mutex::new(reached), Mutex::new(release_rx));
        test_support::probe(&core, "apply", move |_| {
            if first.swap(false, Ordering::SeqCst) {
                let _ = reached.lock().unwrap().send(());
                // A bound for a lost test only; the verdict never depends on it.
                let _ = release_rx.lock().unwrap().recv_timeout(Wall::from_secs(30));
            }
        });
        radio.running = Some(Running { to_tx: Vec::new(), to_rx: vec![to_rx], threads: Vec::new() });
        radio.spawn(&core, "uhd-control".to_owned(), || {}).unwrap();
        let (done, done_rx) = mpsc::channel::<()>();
        radio
            .spawn(&core, "uhd-rx-s0".to_owned(), move || {
                loop {
                    match owner.turn() {
                        rx::Turn::Exit => break,
                        rx::Turn::Idle => std::thread::sleep(Wall::from_millis(1)),
                        rx::Turn::Busy => {}
                    }
                }
                let _ = done.send(());
            })
            .unwrap();
        // Observed, not waited for: the owner is inside the configure of `start_rx` 2.
        assert!(reached_rx.recv_timeout(Wall::from_secs(30)).is_ok(), "the owner reached its configure");
        RealOwner { radio, core, events, release, done: done_rx, _clock: clock }
    }

    #[test]
    fn ur_30_a_refusal_while_the_stop_joins_is_not_in_the_record() {
        // UR-30, #145: the record is taken after the receive stage, so a start uhd-rx refuses while `stop` joins it is not in the plan the record writes. A real owner waits in the
        // configure of `start_rx` 2 and is released when the receive stage begins (after any record taken before it): the row is `start_rx` 4's alone. With the bound at 1 (the
        // record's one row) nothing is omitted; a record taken before the join would hold two rows.
        for rows in [1, 2] {
            test_support::bounded("a refusal while the stop joins", Wall::from_secs(60), move || {
                let RealOwner { mut radio, core, events, release, done, _clock } = real_owner(rows);
                let release = Mutex::new(Some(release));
                // The stage's clock stands still, so no real-time bound decides the test: the owner is waited for.
                let clock = JoinClock::new();
                radio.join_seam.now = Some(Arc::new(move || clock.now()));
                radio.join_seam.at = Some(Arc::new(move |point| {
                    if matches!(point, JoinPoint::Begun { names, .. } if stage_of(names) == "rx") {
                        if let Some(release) = release.lock().unwrap().take() {
                            release.send(()).unwrap();
                        }
                    }
                }));
                radio.stop(StopMode::Orderly).unwrap();
                assert!(done.try_recv().is_ok(), "the owner ended inside the stage");
                assert_eq!(segment_sequences(&core), [json!(4)], "N = {rows}: {:?}", lock(&core.rec).segments.to_vec());
                assert!(lock(&core.rec).segments.omitted().is_empty(), "N = {rows}: {:?}", lock(&core.rec).segments.omitted());
                assert_eq!(command_rejections(&events), 1, "the owner booked its refusal once");
                assert!(lock(&core.streams).line(core::stream_key(Dir::Rx, 0)).unwrap().plan.iter().all(|segment| segment.by != Some(2)), "the plan dropped the refused segment");
            });
        }
    }

    #[test]
    fn ur_30_a_refusal_after_the_record_leaves_its_row_and_a_prune_after_the_end_pushes_nothing() {
        // UR-30, #145: the stated exception. The same owner is left detached when the receive stage's bound ends (the join clock advances only while the stage polls), so the record
        // holds `start_rx` 2's row too; released afterwards, it refuses the segment: the plan drops it, the row stands, nothing is written or pruned later, and it ends without a panic.
        test_support::bounded("a refusal after the record", Wall::from_secs(60), || {
            let RealOwner { mut radio, core, events, release, done, _clock } = real_owner(1_000);
            let clock = JoinClock::new();
            let seam = clock.clone();
            radio.join_seam.now = Some(Arc::new(move || seam.now()));
            radio.join_seam.at = Some(Arc::new(move |point| advance(&clock, &["rx"], point)));
            radio.stop(StopMode::Orderly).unwrap();
            assert!(radio.detached.contains("uhd-rx-s0"), "the owner was left detached");
            assert_eq!(segment_sequences(&core), [json!(2), json!(4)], "the record wrote both segments: {:?}", lock(&core.rec).segments.to_vec());
            let items = lock(&core.streams).line(core::stream_key(Dir::Rx, 0)).unwrap().items.clone();
            release.send(()).unwrap();
            assert!(done.recv_timeout(Wall::from_secs(30)).is_ok(), "the detached owner ended");
            assert_eq!(segment_sequences(&core), [json!(2), json!(4)], "the row stands, once, and nothing was added");
            let mut streams = lock(&core.streams);
            // A prune now, far past every item, changes nothing and writes nothing: the Run has ended.
            let kept = streams.line(core::stream_key(Dir::Rx, 0)).unwrap().items.clone();
            streams.prune(&core, core::stream_key(Dir::Rx, 0), i64::MAX);
            assert_eq!(streams.line(core::stream_key(Dir::Rx, 0)).unwrap().items, kept, "no prune after the end");
            let line = streams.line(core::stream_key(Dir::Rx, 0)).unwrap();
            assert!(line.plan.iter().all(|segment| segment.by != Some(2)), "the plan dropped the refused segment");
            assert!(line.items.iter().any(|item| item.seq == 2 && item.refused), "the refusal found its item");
            assert_eq!(line.items.len(), items.len(), "no prune after the end");
            drop(streams);
            assert_eq!(command_rejections(&events), 1, "the refusal was told once");
        });
    }

    #[test]
    fn ur_30_an_abort_with_a_detached_owner_leaves_no_row_for_the_restart_it_never_began() {
        // UR-30, RM-43: the owner is wedged in the configure of `start_rx` 2 and left detached when the receive stage's bound ends; `Provider::stop(Abort)` booked the end past `start_rx` 4's origin
        // (the segment the owner has not begun), so the record holds `start_rx` 2's row (a segment a `Stop` cut) and none for 4, which delivered nothing and never will; released afterwards, the
        // owner changes nothing.
        test_support::bounded("an abort with a detached owner", Wall::from_secs(60), || {
            let RealOwner { mut radio, core, events: _events, release, done, _clock } = real_owner(1_000);
            let clock = JoinClock::new();
            let seam = clock.clone();
            radio.join_seam.now = Some(Arc::new(move || seam.now()));
            radio.join_seam.at = Some(Arc::new(move |point| advance(&clock, &["rx"], point)));
            radio.stop(StopMode::Abort).unwrap();
            assert!(radio.detached.contains("uhd-rx-s0"), "the owner was left detached");
            assert_eq!(segment_sequences(&core), [json!(2)], "{:?}", lock(&core.rec).segments.to_vec());
            release.send(()).unwrap();
            assert!(done.recv_timeout(Wall::from_secs(30)).is_ok(), "the detached owner ended");
            assert_eq!(segment_sequences(&core), [json!(2)], "nothing was added after the record");
        });
    }

    /// uhd-control on transmit stream 0 with a clock, reading `actions`, for a scenario that books a Stop.
    fn control_on(core: &Arc<Core>, actions: Arc<dyn ActionReceiver>) -> Control {
        let mut config = core.description.defaults();
        config.insert(super::core::key("radio.tx.c0.stream"), Value::from(0));
        let mut start = control::Start { t0: 0, rx: vec![None; 2], tx: vec![None; 2] };
        start.tx[0] = Some((core.register(Dir::Tx, 200, 0).unwrap(), Channels::first(1)));
        Control::new(core.clone(), actions, config, vec![false], start)
    }

    fn end_items(core: &Core) -> usize {
        let streams = lock(&core.streams);
        (0..2).map(|k| streams.line(stream_key(Dir::Tx, k)).unwrap().items.iter().filter(|item| matches!(item.kind, ezsdr_radio::timeline::Kind::End { .. })).count()).sum()
    }

    fn two_panics(first: &'static str, second: &'static str) {
        test_support::bounded("two panics", Wall::from_secs(30), move || {
            let (mut radio, core, device, events) = running_radio();
            seed_transmit_line(&core);
            let (release_first, release_second) = (panics_when_released(&mut radio, &core, first), panics_when_released(&mut radio, &core, second));
            // The first panic's handler finishes before the second thread is released, so the second finder meets the published loss.
            release_first.send(()).unwrap();
            wall_until(|| thread_finished(&radio, first));
            release_second.send(()).unwrap();
            all_finished(&radio);
            radio.stop(StopMode::Orderly).unwrap();
            radio.cleanup();
            assert_one_loss(&core, &device, &events, "a Provider thread panicked");
            assert_eq!(panic_rows(&core, "uhd-control"), 1);
            assert_eq!(panic_rows(&core, "uhd-tx-s0"), 1);
            assert!(!lock(&core.rec).rejected.iter().any(|row| row["reason"].as_str().is_some_and(|reason| reason.contains("did not join"))), "{:?}", lock(&core.rec).rejected);
            assert_segments_written_once(&core);
        });
    }

    #[test]
    fn ur_16_a_uhd_control_panic_after_a_uhd_tx_panic_is_one_device_lost() {
        two_panics("uhd-tx-s0", "uhd-control");
    }

    #[test]
    fn ur_16_a_uhd_control_panic_before_a_uhd_tx_panic_is_one_device_lost() {
        two_panics("uhd-control", "uhd-tx-s0");
    }

    #[test]
    fn ur_16_a_uhd_control_panic_simultaneous_with_a_uhd_tx_panic_is_one_device_lost() {
        test_support::bounded("two simultaneous panics", Wall::from_secs(30), || {
            let (mut radio, core, device, events) = running_radio();
            seed_transmit_line(&core);
            let meet = Arc::new(std::sync::Barrier::new(2));
            for name in ["uhd-control", "uhd-tx-s0"] {
                let meet = meet.clone();
                radio
                    .spawn(&core, name.to_owned(), move || {
                        meet.wait();
                        panic!("test: a Provider thread panics");
                    })
                    .unwrap();
            }
            all_finished(&radio);
            radio.stop(StopMode::Orderly).unwrap();
            radio.cleanup();
            assert_one_loss(&core, &device, &events, "a Provider thread panicked");
            assert_eq!((panic_rows(&core, "uhd-control"), panic_rows(&core, "uhd-tx-s0")), (1, 1));
            assert_segments_written_once(&core);
        });
    }

    #[test]
    fn ur_16_a_uhd_control_panic_after_the_end_is_booked_is_one_device_lost_and_stop_still_joins() {
        test_support::bounded("a panic after the end is booked", Wall::from_secs(30), || {
            let (mut radio, radio_device, device, events) = prepared_rig(2, 2);
            radio.running = Some(Running { to_tx: Vec::new(), to_rx: Vec::new(), threads: Vec::new() });
            let core = radio.prepared.as_ref().unwrap().core.clone();
            // The state `stop` leaves before it joins uhd-control: the end booked under the lock.
            let _control = control_on(&core, Arc::new(NoActions));
            {
                let mut streams = lock(&core.streams);
                let at = core.now();
                streams.stop = Some((at, StopMode::Orderly));
                streams.end(&core, at, false, false);
                core.release_streams(streams);
            }
            let release = panics_when_released(&mut radio, &core, "uhd-control");
            release.send(()).unwrap();
            all_finished(&radio);
            radio.stop(StopMode::Orderly).unwrap();
            radio.cleanup();
            assert_one_loss(&core, &device, &events, "a Provider thread panicked");
            assert_eq!(panic_rows(&core, "uhd-control"), 1);
            // One `End` per transmit line, the stop's: the loss booked none.
            assert_eq!(end_items(&core), 2);
            let rejected = lock(&core.rec).rejected.clone();
            assert!(!rejected.iter().any(|row| row["reason"].as_str().is_some_and(|reason| reason.contains("did not join")) || row.get("leaked").is_some()), "{rejected:?}");
            // A lost device is not closed (UR-29), a panic of uhd-control now included.
            assert!(!radio_device.calls().iter().any(|call| call == "close_streams"), "{:?}", radio_device.calls());
            assert_segments_written_once(&core);
            radio.stop(StopMode::Orderly).unwrap();
            radio.cleanup();
            assert_eq!(device.calls().iter().filter(|call| *call == "mark_lost").count(), 1, "a second stop and cleanup change nothing");
            assert_segments_written_once(&core);
        });
    }

    /// The Manifest's `switches` outcome of the row of action 2.
    fn switch_outcome(radio: &UhdRadio) -> Json {
        radio.instance.sections[&section("switches")][0]["outcome"].clone()
    }

    #[test]
    fn c2_a_boundary_send_whose_worker_panicked_is_uncertain_in_the_manifest() {
        // Sol's code review, major 2: the tx worker panics after it issued the send that carries a switch's boundary sample (the book keeps the
        // send in flight: no result will come), and the panic handler publishes the loss. The Manifest is written with the row settled as a
        // send whose result is unknown: uncertain, unless a Stop's bound at or before b cancelled it first. With a clock the loss is a halt
        // (bound past b: the row waits for the result that never comes); without one nothing halted it.
        use super::tx::oracle;
        // The oracle's cell for each: no halt (the close); a halt whose bound is past b; a loss whose bound is at or before b.
        for (clock, boundary, bound) in [(false, 1, None), (true, 1, Some(2)), (true, 1_000_000_000_000, Some(1_000_000_000_000))] {
            let expected = match bound {
                None => oracle::switch_outcome_at_close(boundary, None),
                Some(bound) => oracle::switch_outcome_after_loss(boundary, bound, 0, oracle::Sent::Failed),
            };
            test_support::bounded("a worker that panicked in the boundary send", Wall::from_secs(30), move || {
                let (mut radio, core, _device, _events) = running_radio();
                let _control = clock.then(|| control_on(&core, Arc::new(NoActions)));
                {
                    let mut streams = lock(&core.streams);
                    let record = &mut streams.stream_mut(stream_key(Dir::Tx, 0)).book.record;
                    record.arm(1_000_000);
                    record.accept(0, None, 0, |_| i64::MAX, i64::MIN, ezsdr_radio::staging::Receipt::input()).unwrap();
                    record.book(None);
                    record.switch(ezsdr_kernel::event::ActionId(2), boundary, 0, true, ezsdr_radio::staging::Carried::Unissued).unwrap();
                    record.issued(ezsdr_kernel::event::ActionId(2));
                }
                lock(&core.rec).push_switch(ezsdr_kernel::event::ActionId(2), json!({ "action_id": 2, "boundary": boundary, "outcome": "pending" }));
                let release = panics_when_released(&mut radio, &core, "uhd-tx-s0");
                release.send(()).unwrap();
                all_finished(&radio);
                radio.stop(StopMode::Orderly).unwrap();
                radio.cleanup();
                assert_eq!(switch_outcome(&radio), expected.as_str(), "clock {clock}, boundary {boundary}");
                let stat = match expected.as_str() {
                    "applied" => "tx_switches_applied",
                    "cancelled" => "tx_switches_cancelled",
                    _ => "tx_switches_uncertain",
                };
                assert_eq!(lock(&core.rec).stats.get(stat), Some(&1), "the outcome is counted where it is decided: clock {clock}, boundary {boundary}");
            });
        }
    }

    #[test]
    fn ur_26_a_provider_stop_books_one_end_per_line() {
        // RM-16, UR-26: `stop` books the end of every line itself, before it joins uhd-control.
        let (mut radio, core, _device, _events) = running_radio();
        let _control = control_on(&core, Arc::new(NoActions));
        radio.stop(StopMode::Orderly).unwrap();
        assert_eq!(end_items(&core), 2);
        assert!(lock(&core.streams).stop.is_some());
    }

    #[test]
    fn ur_16_a_uhd_control_panic_with_no_stream_running_is_a_lost_device() {
        test_support::bounded("a panic with no stream running", Wall::from_secs(30), || {
            // No `Control::new`: no stream is running, but a line is seeded so that the stop's record has a segment to write once.
            let (mut radio, core, device, events) = running_radio();
            seed_transmit_line(&core);
            let release = panics_when_released(&mut radio, &core, "uhd-control");
            release.send(()).unwrap();
            all_finished(&radio);
            radio.stop(StopMode::Orderly).unwrap();
            radio.cleanup();
            assert_one_loss(&core, &device, &events, "a Provider thread panicked");
            assert_eq!(*core.lost_device.lock().unwrap(), Some(None), "a panic names no device");
            assert_eq!(panic_rows(&core, "uhd-control"), 1);
            assert_segments_written_once(&core);
        });
    }

    #[test]
    fn ur_16_a_uhd_control_panic_after_the_device_is_already_lost_is_recorded_once() {
        test_support::bounded("a panic after a loss", Wall::from_secs(30), || {
            let (mut radio, core, device, events) = running_radio();
            seed_transmit_line(&core);
            let release = panics_when_released(&mut radio, &core, "uhd-control");
            core.device_lost(Some(0), "scripted");
            release.send(()).unwrap();
            all_finished(&radio);
            radio.stop(StopMode::Orderly).unwrap();
            radio.cleanup();
            assert_one_loss_of(&core, &device, &events, "device 0: scripted", Some(0));
            assert_eq!(panic_rows(&core, "uhd-control"), 1);
            assert_segments_written_once(&core);
        });
    }

    #[test]
    fn ur_16_a_uhd_control_panic_holding_the_line_lock_does_not_deadlock_device_lost() {
        // The panic poisons `streams`; the handler's `device_lost` takes it again, through `lock`'s recovery.
        test_support::bounded("a panic holding the line lock", Wall::from_secs(30), || {
            let (mut radio, core, device, events) = running_radio();
            seed_transmit_line(&core);
            let held = core.clone();
            let (release, wait) = mpsc::channel::<()>();
            radio
                .spawn(&core, "uhd-control".to_owned(), move || {
                    let _line = lock(&held.streams);
                    let _ = wait.recv();
                    panic!("test: uhd-control panics holding the line");
                })
                .unwrap();
            release.send(()).unwrap();
            all_finished(&radio);
            assert!(core.streams.is_poisoned(), "the panic left the line poisoned");
            assert_one_loss(&core, &device, &events, "a Provider thread panicked");
            radio.stop(StopMode::Orderly).unwrap();
            radio.cleanup();
            assert_segments_written_once(&core);
            assert_eq!(panic_rows(&core, "uhd-control"), 1);
        });
    }

    /// Dispatches one Stop, then panics at the next `recv`, before it takes its lock; a second Stop stays queued.
    struct OneThenPanic {
        queue: Mutex<std::collections::VecDeque<ezsdr_kernel::module_api::Dispatched>>,
        handed: std::sync::atomic::AtomicBool,
    }
    impl ActionReceiver for OneThenPanic {
        fn recv(&self) -> Option<ezsdr_kernel::module_api::Dispatched> {
            assert!(!self.handed.load(Ordering::SeqCst), "test: uhd-control's receive panics after the first Action");
            let next = self.queue.lock().unwrap().pop_front();
            self.handed.store(next.is_some(), Ordering::SeqCst);
            next
        }
    }

    #[test]
    fn ur_16_a_uhd_control_panic_between_two_actions_books_the_first_and_leaves_the_second() {
        test_support::bounded("a panic between two Actions", Wall::from_secs(30), || {
            let (mut radio, core, device, events) = running_radio();
            let stop = |id| {
                ezsdr_kernel::module_api::Dispatched::new(
                    ezsdr_kernel::event::ActionId(id),
                    ezsdr_kernel::event::Action::Stop { target: Some(test_support::target_of(&core.tx_id)) },
                    Some(core.tx_id.clone()),
                )
            };
            let actions = Arc::new(OneThenPanic { queue: Mutex::new([stop(1), stop(2)].into()), handed: Default::default() });
            let control = control_on(&core, actions.clone());
            radio.spawn(&core, "uhd-control".to_owned(), move || control.run()).unwrap();
            all_finished(&radio);
            // The first Stop is booked and recorded; the second was never taken, and nothing refuses it.
            let applied = rows(&core, "tx_stop_applied");
            let lost = rows(&core, "device_lost");
            assert_eq!((applied.len(), lost.len()), (1, 1), "{:?}", lock(&core.rec).timing);
            assert!(lost[0]["at"].as_i64() >= applied[0]["at"].as_i64());
            assert_eq!(actions.queue.lock().unwrap().len(), 1, "the second Action is still queued");
            let delivered = events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
            assert!(!delivered.iter().any(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED), "{delivered:?}");
            let lost_events = delivered.iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).count();
            assert_eq!(lost_events, 1, "{delivered:?}");
            assert_eq!(device.calls().iter().filter(|call| *call == "mark_lost").count(), 1);
            radio.stop(StopMode::Orderly).unwrap();
            radio.cleanup();
        });
    }

    #[test]
    fn ur_16_a_uhd_control_panic_after_it_returns_does_not_write_a_second_plan_row() {
        // The stop's end is booked before uhd-control runs, so `run` returns at once; the panic that follows is a loss, and the segments are
        // the ones `stop` writes.
        test_support::bounded("a panic after uhd-control returned", Wall::from_secs(30), || {
            let (mut radio, core, device, events) = running_radio();
            let control = control_on(&core, Arc::new(NoActions));
            {
                let mut streams = lock(&core.streams);
                let at = core.now();
                streams.stop = Some((at, StopMode::Orderly));
                streams.end(&core, at, false, false);
                core.release_streams(streams);
            }
            radio
                .spawn(&core, "uhd-control".to_owned(), move || {
                    control.run();
                    panic!("test: uhd-control panics after it returned");
                })
                .unwrap();
            all_finished(&radio);
            radio.stop(StopMode::Orderly).unwrap();
            radio.cleanup();
            assert_one_loss(&core, &device, &events, "a Provider thread panicked");
            assert_eq!(panic_rows(&core, "uhd-control"), 1);
            assert_segments_written_once(&core);
        });
    }

    // The stages of `stop` (UR-16, UR-26; plan 8b-1, D-6). A stage's clock is the test's (`JoinSeam`): it moves only when a hook advances it,
    // so no verdict below reads wall time.

    /// The clock the join stages read in place of real time: it stands still until a hook advances it.
    struct JoinClock {
        base: Instant,
        offset_ns: AtomicU64,
        reads: AtomicUsize,
    }

    impl JoinClock {
        fn new() -> Arc<JoinClock> {
            Arc::new(JoinClock { base: Instant::now(), offset_ns: AtomicU64::new(0), reads: AtomicUsize::new(0) })
        }

        fn now(&self) -> Instant {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.base + self.elapsed()
        }

        fn advance(&self, by: Wall) {
            self.offset_ns.fetch_add(by.as_nanos() as u64, Ordering::SeqCst);
        }

        fn elapsed(&self) -> Wall {
            Wall::from_nanos(self.offset_ns.load(Ordering::SeqCst))
        }

        fn reads(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }
    }

    /// How far a poll of a stuck stage moves the clock: four polls make one `JOIN_BOUND`.
    const POLL_STEP: Wall = Wall::from_millis(250);

    const FIVE: [&str; 5] = ["uhd-control", "uhd-tx-s0", "uhd-tx-s1", "uhd-rx-s0", "uhd-rx-s1"];

    fn stage_of(names: &[String]) -> &'static str {
        match names.first().map(String::as_str) {
            Some("uhd-control") => "control",
            Some(name) if name.starts_with("uhd-tx-") => "tx",
            Some(name) if name.starts_with("uhd-rx-") => "rx",
            _ => "none",
        }
    }

    fn label(point: &JoinPoint<'_>) -> String {
        match point {
            JoinPoint::Sending { dir } => format!("Sending {dir:?}"),
            JoinPoint::Enqueued { dir } => format!("Enqueued {dir:?}"),
            JoinPoint::Begun { names, .. } => format!("Begun {} {}", stage_of(names), names.join(",")),
            JoinPoint::Polled { names, round, .. } => format!("Polled {} {round}", stage_of(names)),
            JoinPoint::Noted { names, name, .. } => format!("Noted {} {name}", stage_of(names)),
        }
    }

    /// A poll of a stage in `stages` moves the clock by `POLL_STEP`: virtual time passes only while the joiner polls, and only in stages whose
    /// threads are all stuck, so a stage that is to end by itself keeps a frozen clock and cannot expire.
    fn advance(clock: &JoinClock, stages: &[&str], point: &JoinPoint<'_>) {
        match point {
            JoinPoint::Polled { names, .. } if stages.contains(&stage_of(names)) => {
                clock.advance(POLL_STEP);
            }
            _ => {}
        }
    }

    /// A hook's wait for a released worker's handle to have ended. Only stub workers are waited for, never a thread that needs the clock.
    fn wait_ended(finished: &dyn Fn(&str) -> bool, name: &str) {
        let deadline = Instant::now() + Wall::from_secs(10);
        while !finished(name) {
            if Instant::now() >= deadline {
                // A worker the OS did not run for 10 s is the machine's, not the code's.
                test_support::infra(&format!("{name} did not end within 10 s of its release"));
                panic!("{name} did not end within 10 s of its release");
            }
            std::thread::sleep(Wall::from_millis(1));
        }
    }

    /// A worker held on a channel until `open` (or until its last holder is dropped).
    #[derive(Clone)]
    struct Hold(Arc<Mutex<Option<Sender<()>>>>);

    impl Hold {
        fn open(&self) {
            drop(self.0.lock().unwrap().take());
        }
    }

    /// The command queues of a `Running`, which no worker reads: a test inspects what was enqueued, at a stage boundary.
    struct Queues {
        tx: Mutex<Vec<mpsc::Receiver<TxCmd>>>,
        rx: Mutex<Vec<mpsc::Receiver<RxCmd>>>,
    }

    impl Queues {
        /// The `Shutdown`s each stream's queue held (and drains them).
        fn shutdowns(&self, dir: Dir) -> Vec<usize> {
            match dir {
                Dir::Tx => self.tx.lock().unwrap().iter().map(|queue| queue.try_iter().count()).collect(),
                Dir::Rx => self.rx.lock().unwrap().iter().map(|queue| queue.try_iter().count()).collect(),
            }
        }

        fn rx_modes(&self) -> Vec<Vec<StopMode>> {
            self.rx.lock().unwrap().iter().map(|queue| queue.try_iter().map(|RxCmd::Shutdown(mode)| mode).collect()).collect()
        }
    }

    /// Two streams per direction, real command queues the test owns, and the seam's clock.
    struct StageRig {
        radio: UhdRadio,
        core: Arc<Core>,
        radio_device: Arc<FakeDevice>,
        device: Arc<FakeDevice>,
        events: Arc<ezsdr_kernel::event::EventCollector>,
        clock: Arc<JoinClock>,
        log: Arc<Mutex<Vec<String>>>,
        queues: Arc<Queues>,
    }

    fn stage_rig() -> StageRig {
        let (radio, radio_device, device, events) = prepared_rig(2, 2);
        stage_rig_on(radio, radio_device, device, events)
    }

    /// `stage_rig` over a radio of two devices (`TwoRig`): `radio_device` is device 0's fake, `device` device 1's.
    fn stage_rig_two() -> StageRig {
        let TwoRig { radio, fakes, events, .. } = two_rig(["internal", "external"], &[0, 1], &[0, 1], [Vec::new(), Vec::new()]);
        stage_rig_on(radio, fakes[0].clone(), fakes[1].clone(), events)
    }

    fn stage_rig_on(mut radio: UhdRadio, radio_device: Arc<FakeDevice>, device: Arc<FakeDevice>, events: Arc<ezsdr_kernel::event::EventCollector>) -> StageRig {
        let ((tx0, rx_tx0), (tx1, rx_tx1)) = (mpsc::channel(), mpsc::channel());
        let ((rx0, rx_rx0), (rx1, rx_rx1)) = (mpsc::channel(), mpsc::channel());
        radio.running = Some(Running { to_tx: vec![tx0, tx1], to_rx: vec![rx0, rx1], threads: Vec::new() });
        let clock = JoinClock::new();
        let seam = clock.clone();
        radio.join_seam.now = Some(Arc::new(move || seam.now()));
        let core = radio.prepared.as_ref().unwrap().core.clone();
        StageRig {
            radio,
            core,
            radio_device,
            device,
            events,
            clock,
            log: Arc::new(Mutex::new(Vec::new())),
            queues: Arc::new(Queues { tx: Mutex::new(vec![rx_tx0, rx_tx1]), rx: Mutex::new(vec![rx_rx0, rx_rx1]) }),
        }
    }

    impl StageRig {
        /// A worker that has ended before `stop` begins.
        fn done(&mut self, name: &str) {
            let core = self.core.clone();
            self.radio.spawn(&core, name.to_owned(), || {}).unwrap();
            wall_until(|| thread_finished(&self.radio, name));
        }

        /// `done` for every one of the five threads not in `except`.
        fn done_except(&mut self, except: &[&str]) {
            for name in FIVE.iter().filter(|name| !except.contains(name)) {
                self.done(name);
            }
        }

        /// A worker held on a channel: stuck until the test or a hook opens it, or the rig drops.
        fn gated(&mut self, name: &str) -> Hold {
            let (release, wait) = mpsc::channel::<()>();
            let core = self.core.clone();
            self.radio
                .spawn(&core, name.to_owned(), move || {
                    let _ = wait.recv();
                })
                .unwrap();
            Hold(Arc::new(Mutex::new(Some(release))))
        }

        /// Installs `hook` after the log's own record of each point.
        fn hook(&mut self, hook: impl Fn(&JoinPoint<'_>) + Send + Sync + 'static) {
            let log = self.log.clone();
            self.radio.join_seam.at = Some(Arc::new(move |point: &JoinPoint<'_>| {
                log.lock().unwrap().push(label(point));
                hook(point);
            }));
        }

        /// A hook that only advances the clock in `stages`.
        fn advance_in(&mut self, stages: &'static [&'static str]) {
            let clock = self.clock.clone();
            self.hook(move |point| advance(&clock, stages, point));
        }

        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }

        fn detached(&self) -> Vec<String> {
            self.radio.detached.iter().cloned().collect()
        }

        fn close_streams_calls(&self) -> usize {
            self.radio_device.calls().iter().filter(|call| *call == "close_streams").count()
        }
    }

    fn count(log: &[String], prefix: &str) -> usize {
        log.iter().filter(|line| line.starts_with(prefix)).count()
    }

    /// The threads recorded as `did not join`, in the order they were recorded.
    fn joined_notes(core: &Core) -> Vec<String> {
        lock(&core.rec).rejected.iter().filter(|row| row["reason"].as_str().is_some_and(|reason| reason.contains("did not join"))).map(|row| row["thread"].as_str().unwrap().to_owned()).collect()
    }

    fn leaked_because(core: &Core) -> Vec<Vec<String>> {
        let rows: Vec<Json> = lock(&core.rec).rejected.iter().filter(|row| row["leaked"] == "streamers").cloned().collect();
        rows.iter().map(|row| row["because"].as_array().unwrap().iter().map(|name| name.as_str().unwrap().to_owned()).collect()).collect()
    }

    #[test]
    fn ur_16_a_transmit_stage_of_stuck_threads_takes_one_bound() {
        test_support::bounded("a transmit stage of stuck threads", Wall::from_secs(30), || {
            let mut rig = stage_rig();
            rig.done_except(&["uhd-tx-s0", "uhd-tx-s1"]);
            let _stuck = [rig.gated("uhd-tx-s0"), rig.gated("uhd-tx-s1")];
            rig.advance_in(&["tx"]);
            rig.radio.stop(StopMode::Orderly).unwrap();
            let log = rig.log();
            assert_eq!(rig.clock.elapsed(), JOIN_BOUND, "{log:?}");
            assert_eq!(count(&log, "Begun tx"), 1, "{log:?}");
            assert!(log.contains(&"Begun tx uhd-tx-s0,uhd-tx-s1".to_owned()), "{log:?}");
            assert_eq!(count(&log, "Polled tx"), 4, "{log:?}");
            assert_eq!(joined_notes(&rig.core), ["uhd-tx-s0", "uhd-tx-s1"]);
            assert_eq!(rig.detached(), ["uhd-tx-s0", "uhd-tx-s1"]);
            assert_eq!(rig.queues.shutdowns(Dir::Rx), [1, 1], "the receive Shutdowns were enqueued");
            assert!(rig.radio.running.as_ref().unwrap().threads.is_empty(), "the receive threads were joined");
            assert_eq!(rows(&rig.core, "stop").len(), 1);
        });
    }

    /// The last poll before a stage's bound ends: the clock then moves one `POLL_STEP` to the bound.
    const LAST_POLL: usize = (JOIN_BOUND.as_millis() / POLL_STEP.as_millis()) as usize - 1;

    /// `beside` ends during the stage's last poll before its bound ends (the hook moves the clock to the bound, then releases it and confirms its handle has ended),
    /// `stuck` never does: the stage joins the one and names the other, as the sweep at the bound finds them, and every `Shutdown` of the
    /// direction is in its queue before the stage begins.
    fn a_stage_joins_the_thread_that_ends_beside_a_stuck_one(dir: Dir, stage: &'static str, stuck: &'static str, beside: &'static str) {
        test_support::bounded("a stage with a thread that ends beside a stuck one", Wall::from_secs(30), move || {
            let mut rig = stage_rig();
            rig.done_except(&[stuck, beside]);
            let _stuck = rig.gated(stuck);
            let ends = rig.gated(beside);
            let (clock, queues) = (rig.clock.clone(), rig.queues.clone());
            let queued = Arc::new(Mutex::new(Vec::new()));
            let seen = queued.clone();
            rig.hook(move |point| {
                advance(&clock, &[stage], point);
                match point {
                    JoinPoint::Enqueued { dir: at } if *at == dir => seen.lock().unwrap().push(queues.shutdowns(dir)),
                    JoinPoint::Polled { names, round, finished } if stage_of(names) == stage && *round == LAST_POLL => {
                        ends.open();
                        wait_ended(*finished, beside);
                    }
                    _ => {}
                }
            });
            rig.radio.stop(StopMode::Orderly).unwrap();
            assert!(rig.log().contains(&format!("Polled {stage} {LAST_POLL}")), "{:?}", rig.log());
            assert_eq!(*queued.lock().unwrap(), [vec![1, 1]], "both Shutdowns were queued when the stage was entered: {:?}", rig.log());
            assert_eq!(joined_notes(&rig.core), [stuck]);
            assert_eq!(rig.detached(), [stuck]);
            assert!(rig.radio.running.as_ref().unwrap().threads.is_empty());
        });
    }

    #[test]
    fn ur_16_a_transmit_stage_joins_the_thread_that_ends_beside_a_stuck_one() {
        a_stage_joins_the_thread_that_ends_beside_a_stuck_one(Dir::Tx, "tx", "uhd-tx-s0", "uhd-tx-s1");
    }

    #[test]
    fn ur_16_a_receive_stage_joins_the_thread_that_ends_beside_a_stuck_one() {
        a_stage_joins_the_thread_that_ends_beside_a_stuck_one(Dir::Rx, "rx", "uhd-rx-s0", "uhd-rx-s1");
    }

    /// `stuck` holds its previous `stage`s clock out; `held` ends the moment its own stage `to` polls first: the stage has a bound of its own.
    fn a_stage_has_its_own_bound(before: &'static str, stuck: &'static str, to: &'static str, held: &'static str) {
        test_support::bounded("a stage after a stuck one", Wall::from_secs(30), move || {
            let mut rig = stage_rig();
            seed_transmit_line(&rig.core);
            rig.done_except(&[stuck, held]);
            let _stuck = rig.gated(stuck);
            let release = rig.gated(held);
            let clock = rig.clock.clone();
            rig.hook(move |point| {
                advance(&clock, &[before], point);
                match point {
                    JoinPoint::Polled { names, round: 0, finished } if stage_of(names) == to => {
                        release.open();
                        wait_ended(*finished, held);
                    }
                    _ => {}
                }
            });
            rig.radio.stop(StopMode::Orderly).unwrap();
            let log = rig.log();
            assert!(log.iter().any(|line| line == &format!("Polled {to} 0")), "the stage began inside its own bound: {log:?}");
            assert_eq!(joined_notes(&rig.core), [stuck], "{log:?}");
            assert_eq!(rig.detached(), [stuck]);
            if before == "control" {
                assert_segments_written_once(&rig.core);
            }
            assert_eq!(rows(&rig.core, "stop").len(), 1);
        });
    }

    #[test]
    fn ur_16_the_transmit_stage_has_its_own_bound_after_a_stuck_control_stage() {
        a_stage_has_its_own_bound("control", "uhd-control", "tx", "uhd-tx-s0");
    }

    #[test]
    fn ur_16_the_receive_stage_has_its_own_bound_after_a_stuck_transmit_stage() {
        a_stage_has_its_own_bound("tx", "uhd-tx-s0", "rx", "uhd-rx-s0");
    }

    /// `ends_late` ends only after the first note of its stage: the stage's decision was taken at its sweep, so it stays named and detached.
    fn a_stage_detaches_a_thread_that_ends_after_its_decision(stage: &'static str, stuck: &'static str, ends_late: &'static str) {
        test_support::bounded("a thread that ends after its stage's decision", Wall::from_secs(30), move || {
            let mut rig = stage_rig();
            rig.done_except(&[stuck, ends_late]);
            let _stuck = rig.gated(stuck);
            let late = rig.gated(ends_late);
            let ended = Arc::new(AtomicBool::new(false));
            let (clock, saw) = (rig.clock.clone(), ended.clone());
            rig.hook(move |point| {
                advance(&clock, &[stage], point);
                match point {
                    JoinPoint::Noted { name, finished, .. } if *name == stuck => {
                        late.open();
                        wait_ended(*finished, ends_late);
                        saw.store(true, Ordering::SeqCst);
                    }
                    _ => {}
                }
            });
            rig.radio.stop(StopMode::Orderly).unwrap();
            assert!(ended.load(Ordering::SeqCst), "the late thread had ended before the stage went on: {:?}", rig.log());
            assert_eq!(joined_notes(&rig.core), [stuck, ends_late]);
            assert_eq!(rig.detached(), [stuck, ends_late]);
            rig.radio.cleanup();
            assert_eq!(rig.close_streams_calls(), 0);
            assert_eq!(leaked_because(&rig.core), [vec![stuck.to_owned(), ends_late.to_owned()]]);
        });
    }

    #[test]
    fn ur_16_a_transmit_stage_detaches_a_thread_that_ends_after_its_decision() {
        a_stage_detaches_a_thread_that_ends_after_its_decision("tx", "uhd-tx-s0", "uhd-tx-s1");
    }

    #[test]
    fn ur_16_a_receive_stage_detaches_a_thread_that_ends_after_its_decision() {
        a_stage_detaches_a_thread_that_ends_after_its_decision("rx", "uhd-rx-s0", "uhd-rx-s1");
    }

    #[test]
    fn ur_16_a_stop_of_stuck_threads_takes_three_bounds_of_virtual_time() {
        test_support::bounded("a stop of five stuck threads", Wall::from_secs(30), || {
            let mut rig = stage_rig();
            seed_transmit_line(&rig.core);
            let _stuck: Vec<Hold> = FIVE.iter().map(|name| rig.gated(name)).collect();
            rig.advance_in(&["control", "tx", "rx"]);
            rig.radio.stop(StopMode::Orderly).unwrap();
            let log = rig.log();
            assert_eq!(rig.clock.elapsed(), 3 * JOIN_BOUND, "{log:?}");
            assert_eq!(count(&log, "Begun"), 3, "{log:?}");
            assert_eq!(count(&log, "Polled"), 12, "{log:?}");
            assert_eq!(joined_notes(&rig.core), FIVE);
            assert_eq!(rig.detached(), ["uhd-control", "uhd-rx-s0", "uhd-rx-s1", "uhd-tx-s0", "uhd-tx-s1"]);
            assert_segments_written_once(&rig.core);
            assert_eq!(rows(&rig.core, "stop").len(), 1);
            rig.radio.stop(StopMode::Orderly).unwrap();
            assert_eq!(rig.log(), log, "a second stop passes no point");
            assert_eq!(joined_notes(&rig.core), FIVE);
            rig.radio.cleanup();
            assert_eq!(rig.close_streams_calls(), 0);
            assert_eq!(leaked_because(&rig.core).len(), 1);
            assert_eq!(leaked_because(&rig.core)[0].len(), 5);
        });
    }

    #[test]
    fn ur_26_the_stages_enqueue_and_decide_in_order() {
        test_support::bounded("the order of the stages", Wall::from_secs(30), || {
            let mut rig = stage_rig();
            seed_transmit_line(&rig.core);
            let _stuck: Vec<Hold> = FIVE.iter().map(|name| rig.gated(name)).collect();
            let (clock, queues, core) = (rig.clock.clone(), rig.queues.clone(), rig.core.clone());
            rig.hook(move |point| {
                advance(&clock, &["control", "tx", "rx"], point);
                let notes = joined_notes(&core);
                match point {
                    JoinPoint::Begun { names, .. } if stage_of(names) == "control" => {
                        assert!(notes.is_empty());
                        assert!(lock(&core.rec).segments.is_empty());
                    }
                    // The control note comes before the first transmit send, the segments record after the receive stage (UR-30); no queue holds a Shutdown yet.
                    JoinPoint::Sending { dir: Dir::Tx } => {
                        assert_eq!(notes, ["uhd-control"]);
                        assert!(lock(&core.rec).segments.is_empty());
                        assert_eq!((queues.shutdowns(Dir::Tx), queues.shutdowns(Dir::Rx)), (vec![0, 0], vec![0, 0]));
                    }
                    JoinPoint::Enqueued { dir: Dir::Tx } => assert_eq!((queues.shutdowns(Dir::Tx), queues.shutdowns(Dir::Rx)), (vec![1, 1], vec![0, 0])),
                    // At the transmit stage's decision no receive queue holds a Shutdown.
                    JoinPoint::Begun { names, .. } | JoinPoint::Noted { names, .. } if stage_of(names) == "tx" => assert_eq!(queues.shutdowns(Dir::Rx), [0, 0]),
                    // The receive stage has begun: still no segment recorded (the record follows the stage's decision, UR-30).
                    JoinPoint::Begun { names, .. } if stage_of(names) == "rx" => assert!(lock(&core.rec).segments.is_empty()),
                    JoinPoint::Sending { dir: Dir::Rx } => {
                        assert_eq!(notes, ["uhd-control", "uhd-tx-s0", "uhd-tx-s1"]);
                        assert_eq!(queues.shutdowns(Dir::Rx), [0, 0]);
                    }
                    JoinPoint::Enqueued { dir: Dir::Rx } => {
                        assert_eq!(queues.shutdowns(Dir::Rx), [1, 1]);
                        assert_eq!(notes.len(), 3);
                        // The receive owners have not been joined: no segment is recorded yet (UR-30).
                        assert!(lock(&core.rec).segments.is_empty());
                    }
                    _ => {}
                }
            });
            rig.radio.stop(StopMode::Orderly).unwrap();
            assert_segments_written_once(&rig.core);
            let events: Vec<String> = rig.log().into_iter().filter(|line| ["Begun", "Noted", "Enqueued"].iter().any(|kind| line.starts_with(kind))).collect();
            assert_eq!(
                events,
                [
                    "Begun control uhd-control",
                    "Noted control uhd-control",
                    "Enqueued Tx",
                    "Begun tx uhd-tx-s0,uhd-tx-s1",
                    "Noted tx uhd-tx-s0",
                    "Noted tx uhd-tx-s1",
                    "Enqueued Rx",
                    "Begun rx uhd-rx-s0,uhd-rx-s1",
                    "Noted rx uhd-rx-s0",
                    "Noted rx uhd-rx-s1"
                ]
            );
        });
    }

    #[test]
    fn ur_16_a_stage_joins_two_threads_that_each_need_the_manual_clock() {
        test_support::bounded("a stage of two threads that sleep on the held clock", Wall::from_secs(30), || {
            let (core, host) = manual_core();
            let mut radio = prepared_with(1, 1);
            radio.running = Some(Running { to_tx: Vec::new(), to_rx: Vec::new(), threads: Vec::new() });
            // The seam's clock never moves, so the stage never expires: only the threads' ending ends it, and a joiner that does not idle on the device clock waits for ever.
            let frozen = JoinClock::new();
            radio.join_seam.now = Some(Arc::new(move || frozen.now()));
            // Registered before the threads exist: the clock stays held, and so the sleeps pending, until the join waits.
            let _driver = host.drive();
            let names = ["uhd-tx-s0".to_owned(), "uhd-tx-s1".to_owned()];
            for (name, millis) in names.iter().zip([1, 50]) {
                let h = host.clone();
                let handle = host.spawn(name, move || h.sleep(Wall::from_millis(millis))).unwrap();
                radio.running.as_mut().unwrap().threads.push((name.clone(), handle));
            }
            let deadline = Instant::now() + Wall::from_secs(10);
            while host.blocked() < 2 {
                if Instant::now() >= deadline {
                    test_support::infra("the two threads did not enter their sleeps within 10 s");
                    panic!("the threads entered their sleeps");
                }
                std::thread::sleep(Wall::from_millis(1));
            }
            radio.join_stage(&core, &names);
            assert_eq!(did_not_join(&core), 0, "{:?}", lock(&core.rec).rejected);
            assert!(radio.detached.is_empty());
        });
    }

    #[test]
    fn ur_16_a_stage_of_finished_threads_makes_no_poll() {
        test_support::bounded("a stop of finished threads", Wall::from_secs(30), || {
            let mut rig = stage_rig();
            rig.done_except(&[]);
            rig.advance_in(&["control", "tx", "rx"]);
            rig.radio.stop(StopMode::Orderly).unwrap();
            let log = rig.log();
            assert_eq!(count(&log, "Polled"), 0, "{log:?}");
            assert_eq!(rig.clock.elapsed(), Wall::ZERO);
            assert!(joined_notes(&rig.core).is_empty());
            assert!(rig.detached().is_empty());
            assert!(rig.radio.running.as_ref().unwrap().threads.is_empty(), "every thread was joined");
            rig.radio.cleanup();
            assert_eq!(rig.close_streams_calls(), 1);
        });
    }

    #[test]
    fn ur_16_a_stage_with_one_thread_present_reads_the_clock_once_and_waits_for_nothing() {
        test_support::bounded("a stop with only uhd-rx-s0 present", Wall::from_secs(30), || {
            let mut rig = stage_rig();
            rig.done("uhd-rx-s0");
            let (clock, reads) = (rig.clock.clone(), Arc::new(Mutex::new(Vec::new())));
            let seen = reads.clone();
            rig.hook(move |point| {
                if let JoinPoint::Begun { .. } = point {
                    seen.lock().unwrap().push(clock.reads());
                }
            });
            rig.radio.stop(StopMode::Abort).unwrap();
            assert_eq!(rig.log(), ["Sending Tx", "Enqueued Tx", "Sending Rx", "Enqueued Rx", "Begun rx uhd-rx-s0"]);
            assert_eq!(*reads.lock().unwrap(), [1], "the one stage read its deadline once; the empty stages read nothing");
            assert_eq!(rig.clock.reads(), 1, "its single check found the thread ended and read no clock");
            assert!(joined_notes(&rig.core).is_empty());
            assert!(rig.detached().is_empty());
            assert!(rig.radio.running.as_ref().unwrap().threads.is_empty(), "uhd-rx-s0 was joined");
            assert!(rig.radio.stopped);
        });
    }

    #[test]
    fn ur_16_a_thread_that_panics_in_a_stage_is_joined_and_its_peers_are_judged_alone() {
        test_support::bounded("a panic inside a stage", Wall::from_secs(30), || {
            let mut rig = stage_rig();
            rig.done_except(&["uhd-tx-s0", "uhd-tx-s1"]);
            let core = rig.core.clone();
            let panics = Hold(Arc::new(Mutex::new(Some(panics_when_released(&mut rig.radio, &core, "uhd-tx-s0")))));
            let _stuck = rig.gated("uhd-tx-s1");
            let clock = rig.clock.clone();
            rig.hook(move |point| {
                advance(&clock, &["tx"], point);
                match point {
                    JoinPoint::Begun { names, finished } if stage_of(names) == "tx" => {
                        panics.open();
                        wait_ended(*finished, "uhd-tx-s0");
                    }
                    _ => {}
                }
            });
            rig.radio.stop(StopMode::Orderly).unwrap();
            assert_eq!(panic_rows(&rig.core, "uhd-tx-s0"), 1);
            assert_one_loss(&rig.core, &rig.device, &rig.events, "a Provider thread panicked");
            assert_eq!(joined_notes(&rig.core), ["uhd-tx-s1"], "the panicked thread is joined, not named");
            assert_eq!(rig.detached(), ["uhd-tx-s1"]);
            assert!(rig.log().contains(&"Enqueued Rx".to_owned()), "the receive stage still ran");
            assert!(rig.radio.running.as_ref().unwrap().threads.is_empty());
        });
    }

    #[test]
    fn ur_16_cleanup_without_a_stop_takes_the_same_stages() {
        test_support::bounded("cleanup of a radio that was never stopped", Wall::from_secs(30), || {
            let mut rig = stage_rig();
            rig.done_except(&["uhd-tx-s0", "uhd-tx-s1"]);
            let _stuck = [rig.gated("uhd-tx-s0"), rig.gated("uhd-tx-s1")];
            rig.advance_in(&["tx"]);
            rig.radio.cleanup();
            assert_eq!(rig.queues.rx_modes(), [[StopMode::Abort], [StopMode::Abort]]);
            assert_eq!(joined_notes(&rig.core), ["uhd-tx-s0", "uhd-tx-s1"]);
            assert_eq!(rig.detached(), ["uhd-tx-s0", "uhd-tx-s1"]);
            assert_eq!(leaked_because(&rig.core), [vec!["uhd-tx-s0".to_owned(), "uhd-tx-s1".to_owned()]]);
            assert_eq!(rig.close_streams_calls(), 0);
            let log = rig.log();
            rig.radio.stop(StopMode::Orderly).unwrap();
            assert_eq!(rig.log(), log, "a stop after cleanup does nothing");
        });
    }

    // ------------------------------------------------------------ 8b-4d: the run-time facts of a radio of two devices

    /// `arm`'s rig at N = 2: two fakes on one manual clock under one `Bundle`, a radio bound to them by `from_binding` (`sources` their `clock_source` and `time_source` each; a device after the first is `external`, UR-5), and a `Core` on the same `Bundle` whose receive stream `k` holds
    /// channel `k` of the layout, on the device `rx[k]` names (so does transmit stream `k` on `tx[k]`). A device's first element is in slot A, its second in slot B.
    struct TwoRig {
        radio: UhdRadio,
        fakes: Vec<Arc<FakeDevice>>,
        /// Device 1's leaf: its `tx_async` returns the reports a test gives it first, then the fake's.
        feed: Arc<test_support::ReportFeed>,
        core: Arc<Core>,
        events: Arc<ezsdr_kernel::event::EventCollector>,
    }

    fn two_rig(sources: [&str; 2], rx: &[usize], tx: &[usize], faults: [Vec<crate::device::FakeFault>; 2]) -> TwoRig {
        let links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>> = (0..rx.len()).map(|_| vec![Arc::new(NoLink) as Arc<dyn ezsdr_kernel::stream::DataLink>]).collect();
        two_rig_views(sources, rx, tx, faults, links, Vec::new())
    }

    /// `two_rig` with the receive streams' links given: `links[k]` are stream `k`'s cf32 links, `links16[k]` its sc16 ones (RM-2).
    fn two_rig_views(
        sources: [&str; 2],
        rx: &[usize],
        tx: &[usize],
        faults: [Vec<crate::device::FakeFault>; 2],
        links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
        links16: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>>,
    ) -> TwoRig {
        let elements =
            |devices: &[usize]| -> Vec<String> { devices.iter().enumerate().map(|(at, device)| format!("{device}:{}:ubx:0", if devices[..at].contains(device) { "B" } else { "A" })).collect() };
        let binding: Binding = serde_json::from_value(json!({
            "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
            "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
            "selector": { "args": ["a", "b"], "clock_source": sources, "time_source": sources, "rx": elements(rx), "tx": elements(tx) }
        }))
        .unwrap();
        let host = crate::host::HostClock::manual();
        let [first, second] = faults;
        let fakes: Vec<Arc<FakeDevice>> = [first, second].into_iter().map(|faults| Arc::new(FakeDevice::on_clock(FakeConfig { faults, ..FakeConfig::default() }, host.clone()))).collect();
        let feed = Arc::new(test_support::ReportFeed::new(fakes[1].clone()));
        let bundle = Arc::new(crate::Bundle::new(vec![fakes[0].clone() as Arc<dyn crate::Device>, feed.clone()]).unwrap());
        let radio = UhdRadio::from_binding(&binding, bundle.clone()).unwrap();
        let (core, _time, events) = test_support::rig_on_bundle_views(bundle, links, links16, radio.description.clone());
        // A stream with channels has declared its clock at `prepare`: here at 1 MS/s.
        let streams = |dir: Dir, count: usize| {
            let handle = |k: usize| core.clocks.declare_sample_clock(core.stream_node(dir, k), core.root, ezsdr_kernel::time::Rational::new(200, 1).unwrap()).unwrap();
            (0..count).map(|k| PreparedStream { k, handle: Some(handle(k)), channels: Channels::first(0).with(k as u32), clock: None }).collect::<Vec<_>>()
        };
        let mut radio = radio;
        radio.prepared = Some(Prepared { core: core.clone(), actions: Arc::new(NoActions), config: BTreeMap::new(), rx: streams(Dir::Rx, rx.len()), tx: streams(Dir::Tx, tx.len()) });
        TwoRig { radio, fakes, feed, core, events }
    }

    impl TwoRig {
        /// The calls device `i`'s fake recorded that start with `prefix`.
        fn calls(&self, i: usize, prefix: &str) -> Vec<String> {
            self.fakes[i].calls().into_iter().filter(|call| call.starts_with(prefix)).collect()
        }

        fn device_lost_events(&self) -> Vec<ezsdr_kernel::event::Event> {
            let delivered = self.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
            delivered.into_iter().filter(|event| event.kind.as_str() == ezsdr_kernel::event::EventKind::DEVICE_LOST).collect()
        }
    }

    #[test]
    fn n74_s2_a_bundle_stream_on_the_second_device_is_linked_by_its_sc16_view() {
        // RM-2, UR-12, UR-13, UR-15: stream 1 sits on device 1 and only its `rx1_sc16` view has a (recording) link: the stream is linked (the streamer opens and starts on its own device, a clock is registered under
        // its node), stream 0 on device 0 is not (no open, no start, no clock), and a block the Run delivers arrives on that link as sc16 on stream 1's clock. The links are indexed by the global stream number, so a
        // lookup by device-local index, or by the cf32 links alone, opens device 0's streamer or none and delivers nothing here.
        let decl = ezsdr_kernel::stream::DataLinkDecl {
            id: ezsdr_kernel::id::DataLinkId::local(0),
            from: ezsdr_kernel::contract::PortRef { component: Ident::parse("radio").unwrap(), port: Ident::parse("rx1_sc16").unwrap() },
            to: ezsdr_kernel::contract::PortRef { component: Ident::parse("rec").unwrap(), port: Ident::parse("in").unwrap() },
            contract: ezsdr_radio::channels::RxView::Sc16.contract(),
            policy: BackPressure::DropOldest,
            capacity: 16,
        };
        let link = ezsdr_kernel::module_api::Link::create(&ezsdr_link_host::HostLinkModule::new(), &decl).unwrap();
        test_support::bounded("a bundle stream linked by its sc16 view", Wall::from_secs(30), move || {
            let mut rig = two_rig_views(["internal", "external"], &[0, 1], &[], [Vec::new(), Vec::new()], vec![Vec::new(), Vec::new()], vec![Vec::new(), vec![link.clone()]]);
            assert!(rig.core.linked(1) && !rig.core.linked(0), "only stream 1 is linked");
            assert!(rig.core.links(1).is_empty() && rig.core.links16(1).len() == 1, "by its sc16 view");
            let host = rig.core.device.host();
            rig.radio.arm().unwrap();
            assert_eq!((rig.calls(0, "rx_open").len(), rig.calls(1, "rx_open").len()), (0, 1), "device 1's streamer opened, device 0's not: {:?} {:?}", rig.fakes[0].calls(), rig.fakes[1].calls());
            rig.radio.start(Some(rig.core.at(rig.core.start_up.load(Ordering::Acquire)))).unwrap();
            let mut block = None;
            for _ in 0..500 {
                host.sleep(Wall::from_millis(10));
                if let Some((got, _)) = link.receive() {
                    block = Some(got);
                    break;
                }
            }
            let block = block.expect("a block of stream 1 reached the link of `rx1_sc16`");
            assert_eq!(block.header().contract.as_str(), "ezsdr.stream.sc16");
            let records = rig.core.clocks.sample_clock_records();
            let paths: Vec<_> = records.iter().filter_map(|record| Some(record.stream()?.path().to_owned())).collect();
            assert_eq!(paths, ["usrp/rx/s1"], "only stream 1 registered a clock");
            assert_eq!(block.header().first_sample_time.domain(), records[0].domain, "the block is on stream 1's clock");
            assert!(rig.calls(0, "rx_start").is_empty() && !rig.calls(1, "rx_start").is_empty(), "device 1 started, device 0 did not: {:?} {:?}", rig.fakes[0].calls(), rig.fakes[1].calls());
            rig.radio.stop(StopMode::Orderly).unwrap();
            rig.radio.cleanup();
        });
    }

    #[test]
    fn ur_27_a_radio_monitors_the_devices_that_are_not_on_their_own_reference() {
        // UR-27, UR-5: the poll monitors each device whose `clock_source` is not `internal`, by its own source: a chain `[internal, external]` monitors device 1 alone, and `[external, external]` both. One-line wrong
        // change: every device monitored by device 0's source.
        let rig = two_rig(["internal", "external"], &[0], &[], [Vec::new(), Vec::new()]);
        assert_eq!(rig.radio.monitored(), [false, true]);
        let rig = two_rig(["external", "external"], &[0], &[], [Vec::new(), Vec::new()]);
        assert_eq!(rig.radio.monitored(), [true, true]);
    }

    #[test]
    fn ur_27_the_running_poll_reaches_device_1_and_not_an_internal_device_0() {
        // UR-27, UR-14: a Session `arm` + `start` on two devices (a transmit stream on device 0), `[internal, external]`, device 1's reference unlocked from an hour in: uhd-control as `start` builds it reads device 1 at its turn (500 ms on) and reports one `CLOCK_LOST`
        // and one `clock_lost` row `{device: 1}`; device 0's reference is never read, at `arm` or after. The loss is of the clock, not of the device. One-line wrong change: `start` hands uhd-control only device 0's monitored flag.
        use crate::device::FakeFault::Unlocked;
        test_support::bounded("the running poll of two devices", Wall::from_secs(30), || {
            let mut rig = two_rig(["internal", "external"], &[], &[0], [Vec::new(), vec![Unlocked(Wall::from_secs(3_600))]]);
            let host = rig.core.device.host();
            // The reference unlocks an hour in: still locked at `arm`, whatever real time the rig took; the clock then jumps past it before `start`.
            rig.radio.arm().unwrap();
            host.advance_for_test(Wall::from_secs(3_601));
            rig.radio.start(Some(rig.core.at(rig.core.start_up.load(Ordering::Acquire)))).unwrap();
            let seen = || rig.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == ezsdr_radio::kinds::CLOCK_LOST).count();
            // Ten turns of device 1 on the device's clock; a poll that never reaches it ends the wait with a failure, not a hang.
            let mut events = 0;
            for _ in 0..500 {
                host.sleep(Wall::from_millis(10));
                events += seen();
                if events > 0 {
                    break;
                }
            }
            assert_eq!(events, 1, "device 1's unlocked reference was reported once within 5 s");
            let rows: Vec<_> = lock(&rig.core.rec).timing.iter().filter(|row| row["what"] == "clock_lost").cloned().collect();
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(rows[0]["device"], 1);
            assert!(!rig.core.is_lost(), "a clock lost is not a lost device");
            assert!(rig.calls(0, "ref_locked").is_empty(), "device 0 is on its own 10 MHz: {:?}", rig.calls(0, "ref_locked"));
            rig.radio.stop(StopMode::Orderly).unwrap();
            rig.radio.cleanup();
        });
    }

    #[test]
    fn ur_13_arm_checks_each_monitored_device() {
        // UR-13: `arm` checks each device whose 10 MHz is not its own, by its own source: in the chain `[internal, external]` device 1's unlocked reference is refused naming it, and device 0's reference (which would
        // be a loss if read) is not read; with `[external, external]` device 0's is the refusal, the other unread. One-line wrong change: the check gated by device 0's source, or by none.
        use crate::device::FakeFault::{LostOnCall, Unlocked};
        let mut rig = two_rig(["internal", "external"], &[0, 1], &[], [vec![LostOnCall("ref_locked", 0)], vec![Unlocked(Wall::ZERO)]]);
        let error = rig.radio.arm().unwrap_err();
        assert_eq!((error.kind, error.message.as_str()), (ModuleErrorKind::Rejected, "UR-13: device 1's external reference is not locked"));
        assert!(!rig.core.is_lost(), "device 0's reference was not read");
        assert!(rig.calls(0, "rx_open").is_empty() && rig.calls(1, "rx_open").is_empty(), "nothing opened after the refusal");

        let mut rig = two_rig(["external", "external"], &[0, 1], &[], [vec![Unlocked(Wall::ZERO)], vec![LostOnCall("ref_locked", 0)]]);
        let error = rig.radio.arm().unwrap_err();
        assert_eq!(error.message, "UR-13: device 0's external reference is not locked");
        assert!(!rig.core.is_lost(), "the check stops at device 0's refusal: device 1's reference was not read");
    }

    #[test]
    fn ur_13_arm_names_the_device_a_refused_reference_read_carries_not_the_one_it_read() {
        // UR-13, UR-29: device 0 answers lost to another call (what `uhd-clock` can do) before `arm`; `arm`'s read of device 1's reference is then refused with that first answer, which names device 0. The
        // rejection, the event and the row all name device 0, not the device `arm` was reading. One-line wrong change: the rejection names the loop's index.
        use crate::device::FakeFault::LostOnCall;
        let mut rig = two_rig(["internal", "external"], &[0, 1], &[], [vec![LostOnCall("time_now", 0)], Vec::new()]);
        assert!(rig.core.device.time_now_of(0).unwrap_err().lost);
        let error = rig.radio.arm().unwrap_err();
        assert_eq!(error.message, "UR-13: device 0: fake: the device is gone (lost on time_now)");
        assert!(rig.calls(1, "ref_locked").is_empty(), "device 1 was not read: {:?}", rig.calls(1, "ref_locked"));
        assert_eq!(*rig.core.lost_device.lock().unwrap(), Some(Some(0)));
        let lost = rig.device_lost_events();
        assert_eq!(lost.len(), 1, "{lost:?}");
        assert_eq!(lost[0].payload["message"], "device 0: fake: the device is gone (lost on time_now)");
        let rows: Vec<_> = lock(&rig.core.rec).timing.iter().filter(|row| row["what"] == "device_lost").cloned().collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["device"], 0);
    }

    #[test]
    fn ur_13_a_lost_follower_reference_read_at_arm_is_one_indexed_loss() {
        // UR-13, UR-29: device 1's reference read finds it gone at `arm`: one `DEVICE_LOST` naming device 1 is published before any streamer opens (no `rx_open` on either device), every leaf is marked once, and `cleanup`
        // makes no call. One-line wrong change: an open attempted after the read, or the loss unnamed.
        use crate::device::FakeFault::LostOnCall;
        let mut rig = two_rig(["internal", "external"], &[0, 1], &[], [Vec::new(), vec![LostOnCall("ref_locked", 0)]]);
        let error = rig.radio.arm().unwrap_err();
        assert_eq!(error.message, "UR-13: device 1: fake: the device is gone (lost on ref_locked)");
        assert_eq!(*rig.core.lost_device.lock().unwrap(), Some(Some(1)));
        rig.radio.cleanup();
        rig.radio.cleanup();
        for (i, fake) in rig.fakes[..2].iter().enumerate() {
            let calls = fake.calls();
            assert!(!calls.iter().any(|call| call.starts_with("rx_open") || call.starts_with("rx_close") || call == "close_streams"), "device {i}: {calls:?}");
            assert_eq!(calls.iter().filter(|call| *call == "mark_lost").count(), 1, "device {i} is marked once: {calls:?}");
        }
        let lost = rig.device_lost_events();
        assert_eq!(lost.len(), 1, "{lost:?}");
        assert_eq!(lost[0].payload["message"], "device 1: fake: the device is gone (lost on ref_locked)");
    }

    #[test]
    fn ur_13_a_follower_s_failed_reference_read_at_arm_names_the_device() {
        // UR-13, C3: device 1's reference read fails without a loss at `arm`: the refusal names device 1 (at one device the text has no name, `ur_13_a_refusal_at_arm_that_is_not_a_loss_is_unchanged`), nothing is published and no
        // streamer is opened. One-line wrong change: the device index dropped from the refusal.
        use crate::device::FakeFault::RefLockedFails;
        let mut rig = two_rig(["internal", "external"], &[0, 1], &[], [Vec::new(), vec![RefLockedFails(Wall::ZERO)]]);
        let error = rig.radio.arm().unwrap_err();
        assert_eq!((error.kind, error.message.as_str()), (ModuleErrorKind::Rejected, "UR-13: device 1: fake: the reference sensor read failed"));
        assert!(!rig.core.is_lost() && rig.device_lost_events().is_empty());
        assert!(rig.calls(0, "rx_open").is_empty() && rig.calls(1, "rx_open").is_empty(), "nothing opened after the refusal");
    }

    #[test]
    fn ur_13_a_non_lost_open_failure_on_device_1_names_the_device_at_arm() {
        // UR-13b, UR-5g: device 1's transmit open fails without a loss at `arm`: the refusal names device 1 after its `UR-13:` label (at one device the text has no name, `ur_13_a_refusal_at_arm_that_is_not_a_loss_is_unchanged`),
        // nothing is published. One-line wrong change: the name left out of an open's refusal, or put in front of the label.
        use crate::device::FakeFault::TxOpenFails;
        let mut rig = two_rig(["internal", "external"], &[0], &[1], [Vec::new(), vec![TxOpenFails(0)]]);
        let error = rig.radio.arm().unwrap_err();
        assert_eq!((error.kind, error.message.as_str()), (ModuleErrorKind::Rejected, "UR-13: device 1: fake: scripted refusal of transmit open"));
        assert!(!rig.core.is_lost() && rig.device_lost_events().is_empty());
    }

    #[test]
    fn ur_13_a_follower_s_failed_rate_read_is_no_comparison_and_names_the_device() {
        // UR-13, UR-30, C3: device 1's rate read fails without a loss: the refusal names device 1, nothing is published, and the Manifest's `rates_checked` for device 1's receive direction stays false while device 0's
        // comparison is recorded (a grid mismatch, `ur_13_a_rate_mismatch_on_device_1_is_refused_and_closes_only_its_streamer`, is a comparison). One-line wrong change: the failed read held as the direction's outcome.
        let mut rig = two_rig(["internal", "external"], &[0, 1], &[], [Vec::new(), Vec::new()]);
        rig.feed.fail_next_rates(crate::DeviceError::failed("the rate query failed"));
        let error = rig.radio.arm().unwrap_err();
        assert_eq!((error.kind, error.message.as_str()), (ModuleErrorKind::Rejected, "UR-13: device 1: the rate query failed"));
        assert!(!rig.core.is_lost() && rig.device_lost_events().is_empty());
        assert!(rig.core.rates_checked_of(0, Dir::Rx) && !rig.core.rates_checked_of(1, Dir::Rx), "device 0 compared, device 1's failed read compared nothing");
    }

    #[test]
    fn ur_13_a_rate_mismatch_on_device_1_is_refused_and_closes_only_its_streamer() {
        // UR-13: a receive stream on each device, device 1's rate grid wrong: device 0's open and comparison pass first, then device 1's is refused naming it, and only device 1's streamer is closed. Both directions' outcomes are
        // recorded, the mismatched one as compared. One-line wrong change: device 0's pass held for device 1, or the rejected streamer's close going to every leaf.
        use crate::device::FakeFault::RatesMismatch;
        let mut rig = two_rig(["internal", "external"], &[0, 1], &[], [Vec::new(), vec![RatesMismatch(0)]]);
        let error = rig.radio.arm().unwrap_err();
        assert_eq!((error.kind, error.message.as_str()), (ModuleErrorKind::Rejected, "UR-13: the rx rates device 1 reports are not the profile's rate set"));
        assert!(!rig.core.is_lost());
        assert_eq!((rig.calls(0, "rx_open").len(), rig.calls(0, "rx_close").len()), (1, 0), "device 0's streamer stays open: {:?}", rig.fakes[0].calls());
        assert_eq!((rig.calls(1, "rx_open").len(), rig.calls(1, "rx_close").len()), (1, 1), "device 1's rejected streamer is closed: {:?}", rig.fakes[1].calls());
        assert!(rig.core.rates_checked_of(0, Dir::Rx) && rig.core.rates_checked_of(1, Dir::Rx), "a mismatched direction was compared");
        assert!(!rig.core.rates_checked_of(1, Dir::Tx));
    }

    #[test]
    fn ur_13_a_lost_rate_read_on_device_1_caches_nothing_and_closes_neither_leaf() {
        // UR-13, UR-29: device 1's rate read finds it gone: the loss names device 1, its direction is not recorded as compared, no streamer is closed on either leaf, and `cleanup` makes no further call. One-line wrong change:
        // the lost read cached as an outcome, or a close sent after it.
        use crate::device::FakeFault::LostOnCall;
        let mut rig = two_rig(["internal", "external"], &[0, 1], &[], [Vec::new(), vec![LostOnCall("rates", 0)]]);
        let error = rig.radio.arm().unwrap_err();
        assert_eq!(error.message, "UR-13: device 1: fake: the device is gone (lost on rates)");
        assert_eq!(*rig.core.lost_device.lock().unwrap(), Some(Some(1)));
        assert!(rig.core.rates_checked_of(0, Dir::Rx) && !rig.core.rates_checked_of(1, Dir::Rx), "device 0 compared, device 1's lost read compared nothing");
        rig.radio.cleanup();
        for (i, fake) in rig.fakes[..2].iter().enumerate() {
            let calls = fake.calls();
            assert!(!calls.iter().any(|call| call.starts_with("rx_close") || call == "close_streams"), "device {i}: {calls:?}");
            assert_eq!(calls.last().map(String::as_str), Some("mark_lost"), "device {i}: {calls:?}");
        }
        assert_eq!(rig.device_lost_events().len(), 1);
    }

    #[test]
    fn ur_13_rates_are_read_once_per_device_and_direction() {
        // UR-13: three receive streams (one on device 0, two on device 1) and a transmit stream on device 0: each (device, direction) is read once, the second stream of device 1 and a later check reusing the stored outcome.
        // One-line wrong change: one outcome per direction (device 1 never read), or a read per open.
        let mut rig = two_rig(["internal", "external"], &[0, 1, 1], &[0], [Vec::new(), Vec::new()]);
        rig.radio.arm().unwrap();
        assert_eq!(rig.calls(0, "rates"), ["rates rx 0", "rates tx 0"], "device 0: each direction once");
        assert_eq!(rig.calls(1, "rates"), ["rates rx 0"], "device 1: one read for both its streams");
        assert!(rig.core.check_rates(Dir::Rx, 2).is_ok() && rig.core.check_rates(Dir::Rx, 1).is_ok());
        assert_eq!(rig.calls(1, "rates").len(), 1, "the stored outcome is used, not read again");
        assert!(rig.core.rates_checked_of(0, Dir::Rx) && rig.core.rates_checked_of(0, Dir::Tx) && rig.core.rates_checked_of(1, Dir::Rx) && !rig.core.rates_checked_of(1, Dir::Tx));
    }

    #[test]
    fn ur_13_two_owners_of_one_device_compare_once() {
        // UR-13: two owners open device 1's two receive streams at once and both find no outcome before the gate (a barrier at the probe holds the first until the second arrives): the set is read once, the one that waited
        // for the gate takes the stored outcome. One-line wrong change: the outcome read only before the gate (two reads).
        let rig = two_rig(["internal", "external"], &[1, 1], &[], [Vec::new(), Vec::new()]);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let hold = barrier.clone();
        test_support::probe(&rig.core, "rates_before_gate", move |_| {
            hold.wait();
        });
        let core = rig.core.clone();
        let fake = rig.fakes[1].clone();
        test_support::bounded("two owners of one device", Wall::from_secs(30), move || {
            let owners: Vec<_> = (0..2u32).map(|k| (core.clone(), k)).map(|(core, k)| std::thread::spawn(move || core.open_streamer(Dir::Rx, k as usize, Channels::first(0).with(k)))).collect();
            for owner in owners {
                owner.join().unwrap().unwrap();
            }
            let reads: Vec<_> = fake.calls().into_iter().filter(|call| call.starts_with("rates")).collect();
            assert_eq!(reads.len(), 1, "the set is read once: {reads:?}");
        });
    }

    #[test]
    fn ur_30_rates_checked_is_filled_per_row() {
        // UR-30, UR-13: receive on both devices and transmit on device 0 alone, healthy, written as the Manifest's `device` section: row 0 `{rx: true, tx: true}`, row 1 `{rx: true, tx: false}`. One-line wrong change: every row
        // copying device 0's.
        let mut rig = two_rig(["internal", "external"], &[0, 1], &[0], [Vec::new(), Vec::new()]);
        rig.radio.arm().unwrap();
        let core = rig.core.clone();
        rig.radio.write_sections(&core);
        let rows = rig.radio.instance.sections.get(&section("device")).and_then(Json::as_array).unwrap().clone();
        assert_eq!(rows.iter().map(|row| row["rates_checked"].clone()).collect::<Vec<_>>(), [json!({ "rx": true, "tx": true }), json!({ "rx": true, "tx": false })]);
    }

    #[test]
    fn ur_22_a_follower_transmit_flush_is_floored_by_its_own_device_s_time() {
        // UR-22: a transmit stream on device 1, whose clock stands 5 ms behind device 0's: the open's flush and the recovery reopen are confirmed by a fresh acknowledgement at device 1's own time, which is below device 0's;
        // a floor above device 1's time (an older burst's padded end) still refuses it, as before. One-line wrong change: the floor read from device 0 (the fresh acknowledgement refused three times).
        let rig = two_rig(["internal", "external"], &[], &[1], [Vec::new(), Vec::new()]);
        let _held = test_support::clock_guard(&rig.core.device.host());
        rig.fakes[0].set_time_now(1_000_000).unwrap();
        let set = Channels::first(1);
        let confirmed = rig.core.open_tx_confirmed(0, set, i64::MIN).expect("the open is confirmed at device 1's time");
        assert!(confirmed.ack_tick < 1_000_000, "the acknowledgement is device 1's, below device 0's time: {}", confirmed.ack_tick);
        assert!(rig.core.reopen_tx_streamer(0, set, i64::MIN).is_ok(), "the reopen likewise");
        assert!(lock(&rig.core.rec).rejected.iter().all(|row| row["call"] != "tx_flush"), "no flush attempt was refused: {:?}", lock(&rig.core.rec).rejected);
        let error = rig.core.reopen_tx_streamer(0, set, rig.fakes[1].time_now().unwrap() + 2_000_000_000).err().expect("refused");
        assert!(error.message.contains("was not confirmed"), "a floor above the acknowledgement refuses it: {error:?}");
    }

    #[test]
    fn ur_22_a_follower_acknowledgement_below_its_own_floor_is_not_the_attempt_s() {
        // UR-22: the flush's strict attempt on a transmit stream of device 1 takes only an acknowledgement at or above device 1's own time: an older one (an earlier burst's, below that floor) is set aside and the fresh one
        // that follows confirms, at its own tick, although it is below device 0's time. One-line wrong change: the floor left out of the follower's attempt (the older acknowledgement confirms), or read from device 0 (the fresh one refused).
        use crate::device::{FakeFault, TxCode, TxReport};
        let rig = two_rig(["internal", "external"], &[], &[1], [Vec::new(), vec![FakeFault::DropAckOfSend(0)]]);
        let _held = test_support::clock_guard(&rig.core.device.host());
        rig.fakes[0].set_time_now(1_000_000).unwrap();
        let p = rig.fakes[1].time_now().unwrap();
        for tick in [p - 1_000, p + 1_000] {
            rig.feed.give(TxReport { code: TxCode::BurstAck, tick: Some(tick), channel: 0 });
        }
        let confirmed = rig.core.open_tx_confirmed(0, Channels::first(1), i64::MIN).expect("the fresh acknowledgement confirms");
        assert_eq!(confirmed.ack_tick, p + 1_000, "the older acknowledgement (p - 1000) is not the attempt's");
        assert!(lock(&rig.core.rec).rejected.iter().all(|row| row["call"] != "tx_flush"), "no attempt was refused: {:?}", lock(&rig.core.rec).rejected);
    }

    /// uhd-control over every stream the layout declares, with the lines of the streams that have a link (and of every transmit stream), monitoring the devices `monitored` names.
    fn control_over(core: &Arc<Core>, monitored: Vec<bool>) -> Control {
        let start = control::Start { t0: 0, rx: vec![None; core.description.stream_count(Dir::Rx)], tx: vec![None; core.description.stream_count(Dir::Tx)] };
        Control::new(core.clone(), Arc::new(NoActions), core.description.defaults(), monitored, start)
    }

    /// The instant of every `End` item of every stream line the Core holds, in stream order (receive, then transmit).
    fn end_instants(core: &Core) -> Vec<Vec<i64>> {
        let streams = lock(&core.streams);
        [Dir::Rx, Dir::Tx]
            .into_iter()
            .flat_map(|dir| (0..core.description.stream_count(dir)).map(move |k| (dir, k)))
            .filter_map(|(dir, k)| streams.line(stream_key(dir, k)))
            .map(|line| line.items.iter().filter(|item| matches!(item.kind, ezsdr_radio::timeline::Kind::End { .. })).map(|item| item.e).collect())
            .collect()
    }

    #[test]
    fn ur_29_a_loss_on_device_1_ends_both_devices_streams_and_cleans_both_leaves() {
        // UR-29, UR-2: one loss, named for device 1 by its receive call, ends the streams of both devices at one instant, marks every leaf lost once, and afterwards no device call reaches either leaf: an admission refuses, and `cleanup`
        // closes nothing. The loss takes the owner's route: device 1's `rx_recv` fails lost and the receive owner of stream 1 publishes it. One-line wrong change: only device 1's streams ended, a leaf left unmarked, or a call made after the loss.
        use crate::device::FakeFault::Lost;
        let mut rig = two_rig(["internal", "external"], &[0, 1], &[0, 1], [Vec::new(), vec![Lost(Wall::from_secs(3_600))]]);
        rig.radio.arm().unwrap();
        let _control = control_over(&rig.core, rig.radio.monitored());
        rig.core.device.host().advance_for_test(Wall::from_secs(3_601));
        let error = match rig.core.device.rx_recv(1, 10, Wall::from_millis(1), false) {
            crate::RxRecv::Failed(error) => error,
            other => panic!("device 1's receive is lost: {other:?}"),
        };
        assert_eq!(error.device, Some(1));
        let (_to_rx, commands) = mpsc::channel();
        let stream = rig.radio.prepared.as_ref().unwrap().rx[1].clone();
        rx::Rx::new(rig.core.clone(), 1, commands, Some((stream.handle.unwrap(), stream.channels, 0)), None).receive(crate::RxRecv::Failed(error));
        test_support::assert_one_device_lost(&rig.core, &rig.events, "device 1: fake: the device is gone", Some(1));
        let ends = end_instants(&rig.core);
        assert_eq!(ends.len(), 4, "a line for each stream of both devices: {ends:?}");
        assert!(ends.iter().all(|instants| instants.len() == 1 && instants[0] == ends[0][0]), "one End on each line, all at the loss's instant: {ends:?}");
        for i in 0..2 {
            assert_eq!(rig.calls(i, "mark_lost").len(), 1, "device {i} is marked once: {:?}", rig.fakes[i].calls());
        }
        let before = [rig.fakes[0].calls(), rig.fakes[1].calls()];
        assert!(rig.core.rx_start_admitted(0, 0, "start_stream_first_start_before_gate").is_none(), "a start on device 0 is refused at the admission");
        assert!(rig.core.rx_stop_admitted(1, "rx_stop_before_gate").is_none(), "and a stop on device 1");
        rig.radio.cleanup();
        rig.radio.cleanup();
        assert_eq!([rig.fakes[0].calls(), rig.fakes[1].calls()], before, "no call after the loss's `mark_lost`");
        assert_eq!(rig.fakes[0].calls().last().map(String::as_str), Some("mark_lost"));
        assert_eq!(rig.fakes[1].calls().last().map(String::as_str), Some("mark_lost"));
    }

    #[test]
    fn ur_29_a_lost_reference_only_source_ends_the_radio() {
        // UR-29, UR-5: device 0 names no layout element (a reference-only source); its time read finds it gone at the poll: one `DEVICE_LOST` names device 0, the stream on device 1 ends and both leaves are marked. One-line wrong
        // change: an idle device's loss ignored, or the loss named for the stream's device.
        use crate::device::FakeFault::LostOnCall;
        let rig = two_rig(["internal", "external"], &[1], &[], [vec![LostOnCall("time_now", 0)], Vec::new()]);
        let mut control = control_over(&rig.core, rig.radio.monitored());
        control.begin_poll();
        rig.core.device.host().advance_for_test(Wall::from_millis(250));
        control.poll();
        assert!(rig.core.is_lost());
        let lost = rig.device_lost_events();
        assert_eq!(lost.len(), 1, "{lost:?}");
        assert_eq!(lost[0].payload["message"], "device 0: fake: the device is gone (lost on time_now)");
        assert_eq!(end_instants(&rig.core).iter().map(Vec::len).collect::<Vec<_>>(), [1], "device 1's stream ended");
        for i in 0..2 {
            assert_eq!(rig.calls(i, "mark_lost").len(), 1, "device {i} is marked once: {:?}", rig.fakes[i].calls());
        }
    }

    #[test]
    fn ur_16_stop_joins_every_transmit_of_both_devices_before_any_receive() {
        // UR-16, UR-26: a radio of two devices stops control first, then every transmit stream's thread (device 0's and device 1's), and only then enqueues the receive shutdowns and joins the receive threads; no receive queue holds a
        // Shutdown while the transmit stage is decided. One-line wrong change: the stages ordered per device, or a receive Shutdown enqueued with the transmit stage.
        test_support::bounded("the order of the stages at two devices", Wall::from_secs(30), || {
            let mut rig = stage_rig_two();
            seed_transmit_line(&rig.core);
            let _stuck: Vec<Hold> = FIVE.iter().map(|name| rig.gated(name)).collect();
            let (clock, queues) = (rig.clock.clone(), rig.queues.clone());
            rig.hook(move |point| {
                advance(&clock, &["control", "tx", "rx"], point);
                match point {
                    JoinPoint::Enqueued { dir: Dir::Tx } => assert_eq!((queues.shutdowns(Dir::Tx), queues.shutdowns(Dir::Rx)), (vec![1, 1], vec![0, 0])),
                    JoinPoint::Begun { names, .. } | JoinPoint::Noted { names, .. } if stage_of(names) == "tx" => assert_eq!(queues.shutdowns(Dir::Rx), [0, 0]),
                    _ => {}
                }
            });
            rig.radio.stop(StopMode::Orderly).unwrap();
            assert_segments_written_once(&rig.core);
            let events: Vec<String> = rig.log().into_iter().filter(|line| ["Begun", "Noted", "Enqueued"].iter().any(|kind| line.starts_with(kind))).collect();
            assert_eq!(
                events,
                [
                    "Begun control uhd-control",
                    "Noted control uhd-control",
                    "Enqueued Tx",
                    "Begun tx uhd-tx-s0,uhd-tx-s1",
                    "Noted tx uhd-tx-s0",
                    "Noted tx uhd-tx-s1",
                    "Enqueued Rx",
                    "Begun rx uhd-rx-s0,uhd-rx-s1",
                    "Noted rx uhd-rx-s0",
                    "Noted rx uhd-rx-s1"
                ]
            );
        });
    }

    #[test]
    fn ur_16_two_devices_share_one_second_per_stop_stage() {
        // UR-16: one transmit thread per device is stuck: the stage waits one bound (1 s of the seam's clock) for both, not one each, then names both and leaves them detached; nothing is closed on either device after the detach.
        // One-line wrong change: a bound per device (2 s), or `close_streams` after a detach.
        test_support::bounded("a transmit stage of one stuck thread per device", Wall::from_secs(30), || {
            let mut rig = stage_rig_two();
            rig.done_except(&["uhd-tx-s0", "uhd-tx-s1"]);
            let _stuck = [rig.gated("uhd-tx-s0"), rig.gated("uhd-tx-s1")];
            rig.advance_in(&["tx"]);
            rig.radio.stop(StopMode::Orderly).unwrap();
            let log = rig.log();
            assert_eq!(rig.clock.elapsed(), JOIN_BOUND, "one shared bound: {log:?}");
            assert_eq!(count(&log, "Begun tx"), 1, "{log:?}");
            assert_eq!(joined_notes(&rig.core), ["uhd-tx-s0", "uhd-tx-s1"]);
            assert_eq!(rig.detached(), ["uhd-tx-s0", "uhd-tx-s1"]);
            rig.radio.cleanup();
            assert_eq!([rig.radio_device.calls(), rig.device.calls()].iter().flatten().filter(|call| *call == "close_streams").count(), 0, "nothing is closed after the detach");
            assert_eq!(leaked_because(&rig.core).len(), 1);
        });
    }
}
