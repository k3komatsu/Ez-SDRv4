//! The binding's device lists (UR-5): `args`, `clock_source` and `time_source` are lists, one element per device. Pure and device-free, so that
//! the server refuses a bad list before it opens a device (an open takes seconds) and `from_binding` reads the same values.

use ezsdr_kernel::binding::Binding;
use ezsdr_kernel::module_api::ModuleError;
use ezsdr_kernel::spec::{Ident, Scalar, Value};

/// The one device of a binding, until a radio drives several (UR-5).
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

/// `args`: UHD's device strings, one per device, none holding a source key.
fn args_list(binding: &Binding) -> Result<Vec<String>, ModuleError> {
    let args = strings(binding, "args")?.ok_or_else(|| ModuleError::rejected("UR-5: the selector needs `args`"))?;
    if args.is_empty() {
        return Err(ModuleError::rejected("UR-5: selector `args` is empty; it lists one UHD device string per device, one device for now"));
    }
    for (i, element) in args.iter().enumerate() {
        // UHD also reads a per-board index after the key (`clock_source0`, `time_source1`), so the digits are not part of the name.
        let base = |key: &str| key.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned();
        let key = element.split(',').filter_map(|pair| pair.split_once('=')).map(|(key, _)| key.trim()).find(|key| ["clock_source", "time_source"].contains(&base(key).as_str()));
        if let Some(key) = key {
            return Err(ModuleError::rejected(format!(
                "UR-5: selector `args` element {i} sets `{key}`; give the sources in the selector's per-device `clock_source` and `time_source` lists, such as `\"{}\": [\"external\"]`",
                base(key)
            )));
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

/// The device a binding names: one element of each list, until a radio drives several devices. Refuses a string, a non-string element, an empty
/// list, a source key inside `args`, a source list of another length than `args`, and more than one device. A runtime that opens the device itself
/// calls it before the open (the server's catalogue, EA-7).
pub fn one_device(binding: &Binding) -> Result<OneDevice, ModuleError> {
    let args = args_list(binding)?;
    // The device count first: two devices with one source each is "one device for now", not a length mismatch.
    if args.len() > 1 {
        return Err(ModuleError::rejected(format!("UR-5: selector `args` lists {} devices; one device for now", args.len())));
    }
    let clock_source = source_list(binding, "clock_source", args.len())?;
    let time_source = source_list(binding, "time_source", args.len())?;
    Ok(OneDevice { args: args[0].clone(), clock_source: clock_source[0].clone(), time_source: time_source[0].clone() })
}
