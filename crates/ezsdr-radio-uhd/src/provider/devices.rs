//! The binding's device lists (UR-5): `args`, `clock_source` and `time_source` are lists, one element per device. Pure and device-free, so that
//! the server refuses a bad list before it opens a device (an open takes seconds) and `from_binding` reads the same values.

use ezsdr_kernel::binding::Binding;
use ezsdr_kernel::module_api::ModuleError;
use ezsdr_kernel::spec::{Ident, Scalar, Value};

/// One device of a binding (UR-5): an element of each of `args`, `clock_source` and `time_source`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OneDevice {
    /// UHD's device string (the one element of `args`).
    pub args: String,
    /// The 10 MHz reference source: `internal`, `external` or `gpsdo`.
    pub clock_source: String,
    /// The PPS source: `internal`, `external` or `gpsdo`.
    pub time_source: String,
}

impl OneDevice {
    /// A device opened with `args`, its sources set as given.
    pub fn new(args: &str, clock_source: &str, time_source: &str) -> OneDevice {
        OneDevice { args: args.to_owned(), clock_source: clock_source.to_owned(), time_source: time_source.to_owned() }
    }

    /// A device opened with `args` on its own clock and PPS.
    pub fn internal(args: &str) -> OneDevice {
        OneDevice::new(args, "internal", "internal")
    }
}

/// The string list of selector key `name`, the list form shown in the reason when the value is a string. `None` when the key is absent.
fn strings(binding: &Binding, name: &str) -> Result<Option<Vec<String>>, ModuleError> {
    match binding.selector.get(&Ident::parse(name).expect("a selector key")) {
        None => Ok(None),
        Some(Value::Scalar(Scalar::Str(s))) => {
            Err(ModuleError::rejected(format!("UR-5: selector `{name}` is a list with one element per device; write [{}] instead of the string", serde_json::to_string(s).expect("a string is JSON"))))
        }
        Some(Value::List(values)) => values
            .iter()
            .enumerate()
            .map(|(i, v)| match v {
                Scalar::Str(s) => Ok(s.clone()),
                _ => Err(ModuleError::rejected(format!("UR-5: selector `{name}` must be a list of strings; element {i} is not a string"))),
            })
            .collect::<Result<_, _>>()
            .map(Some),
        Some(_) => Err(ModuleError::rejected(format!("UR-5: selector `{name}` must be a list of strings, one element per device"))),
    }
}

/// The `key=value` pairs of a UHD device string or of a find result, split on `,` and on each part's first `=`, both trimmed.
fn key_values(text: &str) -> Vec<(&str, &str)> {
    text.split(',').filter_map(|pair| pair.split_once('=')).map(|(key, value)| (key.trim(), value.trim())).collect()
}

/// Whether `key` ends in a digit: UHD's per-board index (`clock_source0`), and in a compound hint or result the device's (`addr1`, `serial0`).
fn is_indexed(key: &str) -> bool {
    key.ends_with(|c: char| c.is_ascii_digit())
}

/// `args`: UHD's device strings, one per device, none holding a source key.
fn args_list(binding: &Binding) -> Result<Vec<String>, ModuleError> {
    let args = strings(binding, "args")?.ok_or_else(|| ModuleError::rejected("UR-5: the selector needs `args`"))?;
    if args.is_empty() {
        return Err(ModuleError::rejected("UR-5: selector `args` is empty; it lists one UHD device string per device"));
    }
    for (i, element) in args.iter().enumerate() {
        // UHD also reads a per-board index after the key (`clock_source0`, `time_source1`), so the digits are not part of the name.
        let base = |key: &str| key.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned();
        let pairs = key_values(element);
        if let Some((key, _)) = pairs.iter().find(|(key, _)| ["clock_source", "time_source"].contains(&base(key).as_str())) {
            return Err(ModuleError::rejected(format!(
                "UR-5: selector `args` element {i} sets `{key}`; give the sources in the selector's per-device `clock_source` and `time_source` lists, such as `\"{}\": [\"external\"]`",
                base(key)
            )));
        }
        // A compound hint (`addr0=`, `serial1=`, or `addr=a b`) makes one handle of several motherboards, whose per-device calls address motherboard 0 only (UR-5).
        if let Some((key, _)) = pairs.iter().find(|(key, value)| is_indexed(key) || (*key == "addr" && value.contains(' '))) {
            return Err(ModuleError::rejected(format!("UR-5: `args` element {i} is a compound hint (`{key}`); give one element per device")));
        }
    }
    Ok(args)
}

/// `clock_source` or `time_source`: one of `internal`, `external` or `gpsdo` per device, `internal` for each when the key is absent.
fn source_list(binding: &Binding, name: &str, devices: usize) -> Result<Vec<String>, ModuleError> {
    let Some(sources) = strings(binding, name)? else { return Ok(vec!["internal".to_owned(); devices]) };
    if sources.len() != devices {
        return Err(ModuleError::rejected(format!("UR-5: selector `{name}` has {} elements but `args` has {devices}; one source per device", sources.len())));
    }
    match sources.iter().find(|s| !["internal", "external", "gpsdo"].contains(&s.as_str())) {
        Some(_) => Err(ModuleError::rejected(format!("UR-5: selector `{name}` must be internal, external or gpsdo"))),
        None => Ok(sources),
    }
}

/// The devices a binding names, one per element of `args`, in list order (UR-5). Refuses a string, a non-string element, an empty list, a source key or a compound hint
/// inside `args`, a source list of another length than `args`, and a device after the first whose `clock_source` or `time_source` is not `external`. Device 0's pair is
/// never refused. A runtime that opens the devices itself calls it before the first open (the server's catalogue, EA-7).
pub fn devices(binding: &Binding) -> Result<Vec<OneDevice>, ModuleError> {
    let args = args_list(binding)?;
    let clock_source = source_list(binding, "clock_source", args.len())?;
    let time_source = source_list(binding, "time_source", args.len())?;
    let list: Vec<OneDevice> = args.iter().zip(&clock_source).zip(&time_source).map(|((args, clock_source), time_source)| OneDevice::new(args, clock_source, time_source)).collect();
    for (i, device) in list.iter().enumerate().skip(1) {
        for (key, value) in [("clock_source", &device.clock_source), ("time_source", &device.time_source)] {
            if value != "external" {
                return Err(ModuleError::rejected(format!(
                    "UR-5: device {i}'s `{key}` is `{value}`; a device after the first must be `external` for both sources, so that it shares device 0's reference and PPS. Devices that do not share them belong in separate Sessions"
                )));
            }
        }
    }
    Ok(list)
}

/// `message` of a refusal about device `i` of a binding of `count` devices: as it is at one device, and with `device {i}: ` in front at several (UR-5).
pub fn at_device(count: usize, i: usize, message: &str) -> String {
    if count == 1 { message.to_owned() } else { format!("device {i}: {message}") }
}

/// The element of `args` that opens device `i`'s handle: its string with both sources explicit `internal`, so that no UHD configuration-file default can make a device depend
/// on an external reference while it is opened (UR-4, UR-7).
pub fn open_args(args: &str) -> String {
    format!("{args},clock_source=internal,time_source=internal")
}

/// Refuses two elements of `args` that name one device (UR-5): the first pair with one serial, the earlier element first. `serials` are the devices' serials in list order.
pub fn distinct_serials(serials: &[String]) -> Result<(), ModuleError> {
    for (i, serial) in serials.iter().enumerate() {
        if let Some(j) = serials[..i].iter().position(|earlier| earlier == serial) {
            return Err(ModuleError::rejected(format!("UR-5: `args` elements {j} and {i} name one device (serial {serial}); each element names its own device")));
        }
    }
    Ok(())
}

/// What `find` returns for element `i`, held to what the radio can drive (UR-5): one string of one X3xx motherboard with a serial. `find` is UHD's device search over a hint
/// (`ezsdr_radio_uhd::find` in the binary); each result string is `key=value,…`.
fn identity(i: usize, found: Vec<String>) -> Result<String, ModuleError> {
    let refuse = |what: String| ModuleError::rejected(format!("UR-5: `args` element {i} {what}"));
    let [one] = found.as_slice() else {
        return Err(refuse(if found.is_empty() { "finds no device".to_owned() } else { format!("finds {} devices; name one (`addr=` or `serial=`)", found.len()) }));
    };
    let pairs = key_values(one);
    let get = |name: &str| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| *value);
    if pairs.iter().any(|(key, _)| is_indexed(key)) {
        return Err(refuse("finds several motherboards in one handle; name one device per element".to_owned()));
    }
    match (get("type"), get("serial")) {
        (Some("x300"), Some(serial)) if !serial.is_empty() => Ok(serial.to_owned()),
        (Some("x300"), _) => Err(refuse("finds a device with no serial".to_owned())),
        (Some(other), _) => Err(refuse(format!("finds a `{other}` device; ezsdr.radio.uhd drives X3xx motherboards"))),
        (None, _) => Err(refuse("finds a device of no type; ezsdr.radio.uhd drives X3xx motherboards".to_owned())),
    }
}

/// The serials of the devices `args` names, one per element in list order, from `find` (UR-5, UR-4): each element is searched in turn, and the first that finds no device,
/// several, a device without a serial, a compound result or a type other than `x300` refuses before the next is searched; then no two elements may name one serial. The server
/// and the bench helper (`tests/common/bundle.rs`) both call it before the first open.
pub fn identify(args: &[String], find: &dyn Fn(&str) -> Result<Vec<String>, String>) -> Result<Vec<String>, ModuleError> {
    let mut serials = Vec::with_capacity(args.len());
    for (i, element) in args.iter().enumerate() {
        let found = find(element).map_err(|e| ModuleError::rejected(format!("UR-5: `args` element {i}: {e}")))?;
        serials.push(identity(i, found)?);
    }
    distinct_serials(&serials)?;
    Ok(serials)
}
