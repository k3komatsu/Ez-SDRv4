//! The Modules this server compiles in, and a Run's Assembly built from them (EA-7).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ezsdr_exec_native::{Implementation, NativeExecutor};
use ezsdr_kernel::binding::{AdmissionCheckRegistry, BindingProfile};
use ezsdr_kernel::coordinator::Assembly;
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::module_api::{Authority, Executor, Factories, Link, ModuleRef, ModuleRegistry, Provider, Sink};
use ezsdr_kernel::policy::EventKindRegistry;
use ezsdr_kernel::spec::{Constraint, Ident, Key, Scalar, Value};
use ezsdr_kernel::time::ClockRegistry;
use ezsdr_sim::stage::StageImpl;

use crate::protocol::DirectionNames;

const RADIO: &str = "ezsdr.radio.mock";
const SINK: &str = "ezsdr.sink.capture";
const EXECUTOR: &str = "ezsdr.exec.native";
const AUTHORITY: &str = "ezsdr.sim-engine";
const LINK: &str = "ezsdr.link.host";
const UHD: &str = "ezsdr.radio.uhd";

/// How the server opens the device an element of a binding's `args` names (EA-7, VE-5). A test
/// embedding passes one returning a `FakeDevice`; no document can (GZ-9).
pub type OpenDevice = Arc<dyn Fn(&str) -> Opened + Send + Sync>;

/// What opening a device gives: the device, or the refusal, whose `lost` says the device answered lost (UR-5h).
type Opened = Result<Arc<dyn ezsdr_radio_uhd::Device>, ezsdr_radio_uhd::DeviceError>;

/// How the server finds the devices an element of a binding's `args` names, before it opens them with more than one device (EA-7, UR-5): UHD's `find`, each result a
/// `key=value,…` string. A test embedding passes one returning scripted strings; no document can.
pub type FindDevice = Arc<dyn Fn(&str) -> Found + Send + Sync>;

/// What a find gives: the devices' `key=value,…` strings, or the refusal's text.
type Found = Result<Vec<String>, String>;

/// The refusal of both native calls in a server built without the feature `uhd`.
const NO_UHD: &str = "EA-7: ezsdr.radio.uhd: this server was built without UHD; rebuild ezsdr-server with --features uhd";

/// The binary's device: UHD's, when the server is built with the feature `uhd` (VE-5).
fn open_uhd(args: &str) -> Opened {
    if cfg!(feature = "uhd") { ezsdr_radio_uhd::open(args) } else { Err(ezsdr_radio_uhd::DeviceError::failed(NO_UHD)) }
}

/// Opens every device of `devices` in list order, each with its element's explicit `internal` sources (UR-4); with `found` (the serials `identify` returned) each opened
/// device must be the one found. A failure on one drops the leaves already opened, which is their release (UR-5); a lost answer marks them first (after a lost `serial()` that device too; a lost open keeps its own handle),
/// so each is kept (UR-5h). Refusals name the device when there are several.
fn open_devices(name: &Ident, devices: &[ezsdr_radio_uhd::OneDevice], found: Option<&[String]>, open: &dyn Fn(&str) -> Opened) -> Result<Vec<Arc<dyn ezsdr_radio_uhd::Device>>, String> {
    let refused = |i: usize, text: &str| format!("EA-7: {name}: {}", ezsdr_radio_uhd::at_device(devices.len(), i, text));
    let mut leaves = Vec::with_capacity(devices.len());
    for (i, device) in devices.iter().enumerate() {
        let leaf = open(&ezsdr_radio_uhd::open_args(&device.args))
            .map_err(|e| ezsdr_radio_uhd::mark_if_lost(&leaves, e))
            .map_err(|e| if e.message.starts_with("EA-7") { e.message } else { refused(i, &e.message) })?;
        leaves.push(leaf);
        if let Some(found) = found {
            let actual = leaves[i].serial().map_err(|e| refused(i, &ezsdr_radio_uhd::mark_if_lost(&leaves, e).message))?;
            if actual != found[i] {
                return Err(format!(
                    "EA-7: {name}: Rejected: UR-5: {}",
                    ezsdr_radio_uhd::at_device(devices.len(), i, &format!("the opened device's serial is {actual} but the find named {}", found[i]))
                ));
            }
        }
    }
    Ok(leaves)
}

/// A `Bundle::new` refusal as text: the device a failed count read stamped is named at several devices, as `from_binding` names its own (UR-2, UR-5g).
fn bundle_refusal(count: usize, error: &ezsdr_radio_uhd::DeviceError) -> String {
    error.device.map_or_else(|| error.message.clone(), |i| ezsdr_radio_uhd::at_device(count, i, &error.message))
}

/// The registries with every Vocabulary and Module of the catalogue (EA-7).
fn registries(table: Vec<StageImpl>) -> Result<(ModuleRegistry, AdmissionCheckRegistry, EventKindRegistry), String> {
    let mut registry = ModuleRegistry::new();
    let mut checks = AdmissionCheckRegistry::new();
    let mut kinds = EventKindRegistry::with_kernel_kinds();
    let fail = |what: &str, error: &dyn std::fmt::Display| format!("EA-7: cannot register {what}: {error}");
    ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).map_err(|e| fail("radio", &e))?;
    ezsdr_sim::register_with_stages(&mut registry, &mut checks, &mut kinds, table).map_err(|e| fail("sim", &e))?;
    ezsdr_sink::register(&mut registry, &mut checks, &mut kinds).map_err(|e| fail("sink", &e))?;
    let roles = [
        (ezsdr_sim_engine::descriptor(), Factories { authority: true, ..Factories::default() }),
        (ezsdr_mock_radio::descriptor(), Factories { provider: true, ..Factories::default() }),
        (ezsdr_link_host::descriptor(), Factories { link: true, ..Factories::default() }),
        (ezsdr_sink_capture::descriptor(), Factories { sink: true, ..Factories::default() }),
        (ezsdr_exec_native::descriptor(), Factories { executor: true, ..Factories::default() }),
        (ezsdr_radio_uhd::descriptor(), ezsdr_radio_uhd::factories()),
    ];
    for (descriptor, factories) in roles {
        let id = descriptor.id.clone();
        registry.register(descriptor, factories).map_err(|e| fail(id.as_str(), &e))?;
    }
    registry.register_link_descriptor(ezsdr_link_host::link_descriptor()).map_err(|e| fail(LINK, &e))?;
    Ok((registry, checks, kinds))
}

/// The channel names of every radio of the profile, one table per radio (RM-28, EA-10): the
/// names its selector gives, as numbers by direction. A name used by two radios is refused
/// whether or not a call uses names; a radio that names nothing has an empty table.
pub fn channel_tables(profile: &BindingProfile) -> Result<BTreeMap<String, DirectionNames>, String> {
    let mut tables = BTreeMap::new();
    let mut owners: BTreeMap<String, &Ident> = BTreeMap::new();
    for (name, binding) in &profile.bindings {
        if ![RADIO, UHD].contains(&binding.module.id.as_str()) {
            continue;
        }
        let names = ezsdr_radio::channels::names_of(&binding.selector).map_err(|why| format!("EA-7: {name}: {why}"))?;
        let mut table = DirectionNames::default();
        for (list, numbers) in [(&names.rx, &mut table.rx), (&names.tx, &mut table.tx)] {
            for (number, channel) in list.iter().enumerate() {
                let Some(channel) = channel else { continue };
                if let Some(other) = owners.insert(channel.clone(), name) {
                    if other != name {
                        return Err(format!("EA-7: the channel name {channel} is used by {other} and by {name}; a name is used once in a profile"));
                    }
                }
                numbers.insert(channel.clone(), number as u32);
            }
        }
        tables.insert(name.to_string(), table);
    }
    Ok(tables)
}

/// What a UHD binding's document says before any device opens, pure and device-free (an open takes seconds): every check of the Provider's binding that needs no device (UR-5: selector keys and values, `block_len`, `id`), its device list and its description (RM-29).
fn uhd_document(name: &Ident, binding: &ezsdr_kernel::binding::Binding) -> Result<(Vec<ezsdr_radio_uhd::OneDevice>, ezsdr_radio::channels::Description), String> {
    ezsdr_radio_uhd::check_binding(binding).map_err(|error| format!("EA-7: {name}: {error}"))
}

/// The description of every Provider radio of the profile, from its binding alone (RM-29): pure and device-free, so that before any device opens `connect` refuses a request for a channel or stream the layout lacks (RM-4, EA-10), returns each radio's envelope and sizes a receive Replay feed (EA-10e), and `run` refuses a binding whose document is wrong (a UHD binding's selector, an unknown Module; EA-14a).
pub fn descriptions(profile: &BindingProfile) -> Result<BTreeMap<String, ezsdr_radio::channels::Description>, String> {
    let mut descriptions = BTreeMap::new();
    for (name, binding) in &profile.bindings {
        let built = |error: &dyn std::fmt::Display| format!("EA-7: {name}: {error}");
        let description = match binding.module.id.as_str() {
            RADIO => ezsdr_mock_radio::MockRadio::from_binding(binding).map_err(|e| built(&e))?.description().clone(),
            UHD => uhd_document(name, binding)?.1,
            SINK | EXECUTOR | AUTHORITY => continue,
            other => return Err(format!("EA-7: {name}: no Module {other} in this server")),
        };
        descriptions.insert(name.to_string(), description);
    }
    Ok(descriptions)
}

/// Whether a binding of `profile` names a real radio.
pub(crate) fn names_a_radio(profile: &BindingProfile) -> bool {
    profile.bindings.values().any(|binding| binding.module.id.as_str() == UHD)
}

/// UR-41, before any device opens: each `ezsdr.radio.uhd` binding's requests (`requested`, by binding name) put no transmit channel in a stream unless the profile has a `radio.rf_envelope` section.
pub(crate) fn check_envelopes(profile: &BindingProfile, requested: impl Fn(&Ident) -> BTreeMap<Key, Constraint>) -> Result<(), String> {
    for (name, binding) in profile.bindings.iter().filter(|(_, binding)| binding.module.id.as_str() == UHD) {
        let description = uhd_document(name, binding)?.1;
        ezsdr_radio_uhd::check_rf_envelope(&description, &requested(name), &profile.environment).map_err(|e| format!("EA-7: {name}: {e}"))?;
    }
    Ok(())
}

/// Builds the Assembly of one Run from its BindingProfile document: every binding
/// must name a Module of the catalogue, the native Executor gets `implementations`, and
/// a binding of `ezsdr.radio.uhd` its devices from `open_device` (UHD's when `None`), found
/// first with `find_device` (UHD's when `open_device` is `None`; none when a test embedding
/// gives an opener only) when the binding lists more than one device (EA-7). The refusal is a
/// message naming the binding. `stages` are the stage implementations `sim.radios` may name
/// besides the built-ins: one table of built-ins plus `stages` goes to the `sim.radios` check
/// and to every MockRadio; a table `ezsdr_sim::stage::table` refuses (a control character in an id or version, a version of `-`,
/// or a repeated id, a built-in's included) is refused as `EA-7: <its refusal>` (CH-13, MR-44). Every capture Sink of the Run gets a clone of `store`, the Session's capture memory (HD-8, HD-17); a Run built with none refuses
/// in-memory requests (HD-14a).
pub fn assemble(
    profile_doc: &serde_json::Value,
    inputs: BTreeMap<ContentHash, Vec<u8>>,
    implementations: Vec<Implementation>,
    open_device: Option<&OpenDevice>,
    find_device: Option<&FindDevice>,
    store: Option<&ezsdr_sink_capture::CaptureStore>,
    stages: Vec<StageImpl>,
) -> Result<Assembly, String> {
    let profile = BindingProfile::from_json(profile_doc).map_err(|error| error.to_string())?;
    channel_tables(&profile)?;
    let table = ezsdr_sim::stage::table(&stages).map_err(|error| format!("EA-7: {error}"))?;
    let (registry, checks, kinds) = registries(table)?;
    let clocks = Arc::new(ClockRegistry::new());
    let authority_binding = profile.bindings.get(&profile.authority).ok_or_else(|| format!("EA-7: the authority {} is not bound", profile.authority))?;
    if ![AUTHORITY, UHD].contains(&authority_binding.module.id.as_str()) {
        return Err(format!("EA-7: the authority must be {AUTHORITY} or {UHD}, not {}", authority_binding.module.id));
    }
    if profile.bindings.values().filter(|binding| binding.module.id.as_str() == UHD).count() > 1 {
        return Err("EA-7: one ezsdr.radio.uhd binding per Run in this server".to_owned());
    }
    let mut links: BTreeMap<ModuleRef, Box<dyn Link>> = BTreeMap::new();
    for placement in &profile.placements.links {
        if placement.link.id.as_str() != LINK {
            return Err(format!("EA-7: no Link Module {} in this server", placement.link.id));
        }
        // A requirement no version answers gets no object: `plan` refuses it (SB-25).
        if let Ok(module) = registry.resolve(&placement.link) {
            links.insert(module, Box::new(ezsdr_link_host::HostLinkModule::new()));
        }
    }
    let mut authority: Option<Box<dyn Authority>> = None;
    let medium = ezsdr_sim::channel::Medium::new();
    let mut providers: BTreeMap<Ident, Box<dyn Provider>> = BTreeMap::new();
    let mut sinks: BTreeMap<Ident, Box<dyn Sink>> = BTreeMap::new();
    let mut executors: BTreeMap<Ident, Box<dyn Executor>> = BTreeMap::new();
    // The UHD binding last: whatever refuses without a device (another binding's Module, selector or document) comes before the open.
    for (name, binding) in profile.bindings.iter().filter(|(_, binding)| binding.module.id.as_str() != UHD).chain(profile.bindings.iter().filter(|(_, binding)| binding.module.id.as_str() == UHD)) {
        let built = |error: &dyn std::fmt::Display| format!("EA-7: {name}: {error}");
        match binding.module.id.as_str() {
            RADIO => {
                let radio = ezsdr_mock_radio::MockRadio::from_binding(binding).map_err(|e| built(&e))?;
                providers.insert(name.clone(), Box::new(radio.with_stages(stages.clone()).with_medium(medium.clone())));
            }
            SINK => {
                let mut sink = ezsdr_sink_capture::CaptureSink::from_binding(binding).map_err(|e| built(&e))?;
                if let Some(store) = store {
                    sink = sink.with_store(store.clone());
                }
                sinks.insert(name.clone(), Box::new(sink));
            }
            EXECUTOR => {
                if !binding.selector.is_empty() || binding.profile.is_some() {
                    return Err(built(&"ezsdr.exec.native reads no `selector` and no `profile`; remove them"));
                }
                let executor = NativeExecutor::new(implementations.clone()).map_err(|e| built(&e))?;
                executors.insert(name.clone(), Box::new(executor));
            }
            AUTHORITY if *name == profile.authority => {
                let engine = ezsdr_sim_engine::SimEngine::from_binding(binding, clocks.clone()).map_err(|e| built(&e))?;
                authority = Some(Box::new(engine));
            }
            UHD => {
                // UR-5, UR-12: the document's own checks (selector keys, device list, layout, any `sim.*` section) come before any device opens.
                let (devices, _) = uhd_document(name, binding)?;
                ezsdr_radio_uhd::check_simulation(&profile.environment).map_err(|e| built(&e))?;
                // UR-7's reopen (design-notes §18): an Authority refused because the X300's
                // reference PLL did not lock is built again once on a new open of every device,
                // unless the binding's `reopen_on_unlock` is false; a second refusal stands.
                let reopen = !matches!(binding.selector.get(&Ident::parse("reopen_on_unlock").expect("a selector key")), Some(Value::Scalar(Scalar::Bool(false))));
                let args: Vec<String> = devices.iter().map(|device| device.args.clone()).collect();
                let open = |args: &str| match open_device {
                    Some(open) => open(args),
                    None => open_uhd(args),
                };
                // UR-5: with more than one device each element's device is found first, so that a bad or repeated identity refuses before any open; at one device there is no find.
                let find: Option<&dyn Fn(&str) -> Found> = match (find_device, open_device) {
                    _ if devices.len() < 2 => None,
                    (Some(find), _) => Some(&**find),
                    (None, None) if !cfg!(feature = "uhd") => return Err(NO_UHD.to_owned()),
                    (None, None) => Some(&ezsdr_radio_uhd::find),
                    (None, Some(_)) => None,
                };
                let mut first_error: Option<String> = None;
                loop {
                    let found = find.map(|find| ezsdr_radio_uhd::identify(&args, find).map_err(|e| built(&e))).transpose()?;
                    let leaves = open_devices(name, &devices, found.as_deref(), &open)?;
                    // One `Bundle` per open, shared by the Provider and the Authority (UR-4, UR-6).
                    let bundle = Arc::new(ezsdr_radio_uhd::Bundle::new(leaves).map_err(|e| built(&bundle_refusal(devices.len(), &e)))?);
                    let mut radio = ezsdr_radio_uhd::UhdRadio::from_binding(binding, bundle.clone()).map_err(|e| built(&e))?;
                    if let Some(error) = &first_error {
                        radio = radio.with_reopened(error.clone());
                    }
                    if *name != profile.authority {
                        providers.insert(name.clone(), Box::new(radio));
                        break;
                    }
                    match ezsdr_radio_uhd::DeviceAuthority::new(bundle, clocks.clone(), &devices) {
                        Ok(time) => {
                            // The radio was built before the Authority: its `time_check` rows are written now (UR-30).
                            radio.render_time_check();
                            providers.insert(name.clone(), Box::new(radio));
                            authority = Some(Box::new(time));
                            break;
                        }
                        // The radio and every device go here, before the next open.
                        Err(error) if reopen && first_error.is_none() && error.starts_with(ezsdr_radio_uhd::REFERENCE_DID_NOT_LOCK) => {
                            first_error = Some(error);
                        }
                        Err(error) => return Err(built(&error)),
                    }
                }
            }
            other => return Err(format!("EA-7: {name}: no Module {other} in this server")),
        }
    }
    let mut assembly = Assembly::new(authority.expect("the authority's binding was built above"), clocks);
    assembly.registry = registry;
    assembly.checks = checks;
    assembly.kinds = kinds;
    assembly.providers = providers;
    assembly.executors = executors;
    assembly.sinks = sinks;
    assembly.links = links;
    assembly.inputs = inputs;
    Ok(assembly)
}

/// The Assembly a device-paced Session hands `run_child`: no Provider, Sink, Executor
/// or Link, and no device opened; the Kernel refuses the child before reading it
/// (EA-14, KC-37a, KG-12). Its Authority is a Simulation Engine only because an
/// Assembly must hold one.
pub fn empty_assembly() -> Assembly {
    let clocks = Arc::new(ClockRegistry::new());
    Assembly::new(Box::new(ezsdr_sim_engine::SimEngine::new(clocks.clone()).expect("a fresh registry takes a root")), clocks)
}

/// Gives the default profile's radio one recorder more, `rec<k>`, for each stream of `streams` but 0, whose recorder is `rec` (EA-9): a copy of `rec` and of its link.
pub(crate) fn add_recorders(profile: &mut serde_json::Value, streams: &BTreeSet<u32>) {
    let (rec, link) = (profile["bindings"]["rec"].clone(), profile["placements"]["links"][0].clone());
    for stream in streams.iter().filter(|stream| **stream != 0) {
        let (name, port) = (format!("rec{stream}"), format!("rx{stream}_sc16"));
        let (mut rec, mut link) = (rec.clone(), link.clone());
        rec["feed"]["port"]["port"] = port.clone().into();
        link["from"]["port"] = port.into();
        link["to"]["component"] = name.clone().into();
        profile["bindings"][name] = rec;
        profile["placements"]["links"].as_array_mut().expect("the default profile lists its links").push(link);
    }
}

/// The BindingProfile `connect` uses when the client names none (EA-9).
pub fn default_profile(dir: &str) -> serde_json::Value {
    serde_json::json!({
        "version": 1,
        "bindings": {
            "radio": {
                "module": { "id": RADIO, "version": { "major": 2, "minor": 0, "patch": 0 } },
                "selector": {
                    "id": "radio",
                    "link_gbps": [10],
                    "rx": ["0:A:ubx:0", "0:B:ubx:0"],
                    "tx": ["0:A:ubx:0", "0:B:ubx:0"]
                },
                "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } }
            },
            "rec": {
                "module": { "id": SINK, "version": { "major": 1, "minor": 2, "patch": 0 } },
                "selector": { "dir": dir },
                "feed": { "port": { "component": "radio", "port": "rx0_sc16" }, "policy": "drop_oldest", "capacity": 64 }
            },
            "sim": {
                "module": { "id": AUTHORITY, "version": { "major": 1, "minor": 0, "patch": 0 } },
                "selector": {}
            }
        },
        "authority": "sim",
        "placements": {
            "links": [{
                "link": { "id": LINK, "version": { "major": 1, "minor": 0, "patch": 0 } },
                "from": { "component": "radio", "port": "rx0_sc16" },
                "to": { "component": "rec", "port": "in" }
            }]
        },
        "environment": {
            "ezsdr.time": { "class": "simulation", "start_lead_ns": 2_000_000_000u64 },
            "sim.seed": 0,
            "sim.channel": { "couplings": [{ "tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0 }] }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ur_02_a_failed_count_read_names_its_device_at_several_devices() {
        // UR-2, UR-5g: `Bundle::new` stamps the index of the leaf whose count read failed; a refusal without an index (a rate or clock mismatch) is already worded with its devices.
        let stamped = |device| ezsdr_radio_uhd::DeviceError { device, ..ezsdr_radio_uhd::DeviceError::failed("uhd_usrp_get_rx_num_channels: boom") };
        assert_eq!(bundle_refusal(2, &stamped(Some(1))), "device 1: uhd_usrp_get_rx_num_channels: boom");
        assert_eq!(bundle_refusal(1, &stamped(Some(0))), "uhd_usrp_get_rx_num_channels: boom");
        assert_eq!(bundle_refusal(2, &stamped(None)), "uhd_usrp_get_rx_num_channels: boom");
    }
}
