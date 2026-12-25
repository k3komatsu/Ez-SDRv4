//! The description built from a layout of mixed daughterboards, one channel and
//! stream key per logical channel (RM-27…RM-32, design 33 D1…D9).
//!
//! It reads the selector's layout — `"<timekeeper>:<slot>:<board>:<frontend>"` per logical
//! channel, with an optional `#<name>` after it (RM-28) — and exposes each channel's configuration under its own numbered key (RM-27).

use std::collections::BTreeMap;

use ezsdr_kernel::binding::satisfies;
use ezsdr_kernel::contract::{DataContractId, Port, PortDirection};
use ezsdr_kernel::id::{MemoryDomainId, ResourceId};
use ezsdr_kernel::module_api::{CoerceReport, ModuleError, ProfileRef, RejectedRequest, Requested, Resource, Version};
use ezsdr_kernel::spec::{CapabilityValue, Coercion, Constraint, Ident, Key, Namespace, Scalar, Value};

use crate::device::{Grid, coerce_antenna, coerce_numeric, num, rejected};
use crate::replay;
use crate::timeline::{CHANNEL_LIMIT, Channels};
use crate::x3xx::{self, FrontEnd, Image, ReplayRxTerms, ReplayTxTerms, Slot};
use crate::{Concrete, PerformanceEnvelope, RX_STREAM_KIND, RadioEnvelope, TX_STREAM_KIND, TimingEnvelope, keys};

/// The profile name of a description that has no motherboard (RM-29).
pub const IDEAL_PROFILE: &str = "ideal";
/// Its version (RM-29).
pub const IDEAL_PROFILE_VERSION: Version = Version::new(2, 0, 0);
/// The rate every stream defaults to, in samples per second (RM-30).
pub const DEFAULT_SAMPLE_RATE_HZ: f64 = 1_000_000.0;

/// One logical channel's front end in a layout (RM-28).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Element {
    /// The timekeeper it belongs to, below the count the caller of `from_selector_with` gave.
    pub timekeeper: u32,
    /// Its slot.
    pub slot: Slot,
    /// Its daughterboard kind.
    pub front_end: FrontEnd,
    /// UHD's front end number on that board.
    pub frontend: u32,
}

/// A binding's layout: the mixed boards of the `x3xx` selector, or the `ideal`
/// description's channel counts (RM-28).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Layout {
    /// An `x3xx` layout of mixed daughterboards.
    X3xx {
        /// The master clock; the only accepted value is [`x3xx::MASTER_CLOCK_HZ`], for every timekeeper.
        master_clock_hz: u64,
        /// The FPGA image of timekeeper 0.
        image: Image,
        /// The number of 10 GbE links of timekeeper 0.
        links: u8,
        /// The speed of one link, 10 or 1 GbE: the slowest timekeeper's (RM-32).
        link_gbps: u8,
        /// The `tx_replay` selector key (RM-28): radio-wide, Replay's transmit on every device that has a transmit channel (RM-29, RM-40).
        replay: bool,
        /// The `rx_replay` selector key (RM-28): radio-wide, Replay's receive on every device that has a receive channel (RM-29, RM-40).
        rx_replay: bool,
        /// The receive channels, in order; the position is the logical channel number.
        rx: Vec<Element>,
        /// The transmit channels, in order.
        tx: Vec<Element>,
    },
    /// The `ideal` description's channel counts.
    Ideal {
        /// Receive channels.
        rx: u32,
        /// Transmit channels.
        tx: u32,
    },
}

impl Layout {
    /// The number of receive and of transmit channels (RM-4): the stream count of each direction, one stream per channel. It is what `Description::new` builds its channels from, so a request checked against it before a device opens meets the same bound the Provider declares afterwards.
    pub fn counts(&self) -> (usize, usize) {
        match self {
            Layout::X3xx { rx, tx, .. } => (rx.len(), tx.len()),
            Layout::Ideal { rx, tx } => (*rx as usize, *tx as usize),
        }
    }
}

/// One logical channel's front end values (RM-29).
#[derive(Clone, PartialEq, Debug)]
pub struct Channel {
    /// The selector element, absent for `ideal`.
    pub element: Option<Element>,
    /// The tuning range.
    pub frequency: Grid,
    /// The gain range.
    pub gain: Grid,
    /// The antenna names this direction offers.
    pub antennas: Vec<String>,
    /// RM-30's default antenna.
    pub default_antenna: String,
    /// `radio.{rx,tx}.c<n>.phase_behavior_on_retune`.
    pub phase_behavior_on_retune: String,
    /// RM-30's default frequency.
    pub default_frequency_hz: f64,
    /// `radio.{rx,tx}.c<n>.path_delay_samples` (RM-23).
    pub path_delay_samples: i64,
}

/// A radio description built from a layout (RM-29): the motherboard's values and one
/// [`Channel`] per logical channel and direction.
#[derive(Clone, PartialEq, Debug)]
pub struct Description {
    /// The profile this describes (RM-20).
    pub profile: ProfileRef,
    /// The device's rate grid: every receive stream's, and what the device reports (UR-13).
    pub rates: Grid,
    /// Every transmit stream's rate grid (RM-8, RM-29): `rates`, but on `x3xx` only from 1 MS/s up (KL-40).
    pub tx_rates: Grid,
    /// Whether an `Eq` rate must be a whole number of hertz.
    pub whole_hertz_rates: bool,
    /// The receive channels, in logical-number order.
    pub rx: Vec<Channel>,
    /// The transmit channels, in logical-number order.
    pub tx: Vec<Channel>,
    /// `radio.full_duplex`.
    pub full_duplex: bool,
    /// `radio.hardware_time`.
    pub hardware_time: bool,
    /// `radio.tx.repeat_max_samples`.
    pub repeat_max_samples: u64,
    /// `radio.tx.repeat_align_samples`.
    pub repeat_align_samples: u64,
    /// The Replay terms (RM-29, RM-40): `Some` exactly when the layout's `tx_replay` is on and some device has a transmit channel.
    pub replay: Option<ReplayTxTerms>,
    /// The receive Replay terms (RM-29, RM-40): `Some` exactly when the layout's `rx_replay` is on and some device has a receive channel.
    pub rx_replay: Option<ReplayRxTerms>,
    /// The most samples one readout command of a receive Replay port asks for, by the link (RM-40, `x3xx::rx_readout_chunk_samples`), on a radio with receive Replay terms; else 0.
    pub rx_readout_chunk_samples: u64,
    /// `radio.rx.block_len`.
    pub block_len: u32,
    /// The TimingEnvelope (RM-6).
    pub timing: TimingEnvelope,
    /// The PerformanceEnvelope (RM-7).
    pub performance: PerformanceEnvelope,
}

fn ident(name: &str) -> Ident {
    Ident::parse(name).expect("a selector key")
}

/// The list `selector[name]` holds, one entry per timekeeper: `None` when absent, and a refusal for a non-list or a list of another length (RM-28).
fn per_timekeeper<'a>(selector: &'a BTreeMap<Ident, Value>, name: &str, of: &str, timekeepers: usize) -> Result<Option<&'a [Scalar]>, String> {
    match selector.get(&ident(name)) {
        None => Ok(None),
        Some(Value::List(values)) if values.len() == timekeepers => Ok(Some(values)),
        Some(Value::List(values)) => Err(format!("the layout's `{name}` has {} entries; this binding has {timekeepers} timekeepers, one entry each", values.len())),
        Some(_) => Err(format!("the layout's `{name}` must be a list of {of}")),
    }
}

/// The integers `selector[name]` holds, one per timekeeper, each one of `allowed`; `default` per timekeeper when absent (RM-28).
fn ints_per_timekeeper(selector: &BTreeMap<Ident, Value>, name: &str, allowed: &[i64], default: &[i64]) -> Result<Vec<i64>, String> {
    let Some(values) = per_timekeeper(selector, name, "integers", default.len())? else { return Ok(default.to_vec()) };
    values
        .iter()
        .enumerate()
        .map(|(k, value)| match value {
            Scalar::Int(value) if allowed.contains(value) => Ok(*value),
            Scalar::Int(value) => Err(format!("the layout's `{name}` at timekeeper {k} must be one of {allowed:?}, not {value}")),
            _ => Err(format!("the layout's `{name}` must be a list of integers")),
        })
        .collect()
}

/// Reads the `x3xx` selector's layout and shared values for one timekeeper (RM-28): `from_selector_with` with one.
pub fn from_selector(selector: &BTreeMap<Ident, Value>) -> Result<Layout, String> {
    from_selector_with(selector, 1)
}

/// Reads the `x3xx` selector's layout and shared values for `timekeepers` timekeepers, numbered from 0 (RM-28): each of the shared lists is absent or has one entry
/// per timekeeper, an element names a timekeeper below the count, and a direction holds at most 64 elements. `timekeepers` is at least 1.
pub fn from_selector_with(selector: &BTreeMap<Ident, Value>, timekeepers: usize) -> Result<Layout, String> {
    // Only the one master clock is accepted, so it is checked and not kept.
    ints_per_timekeeper(selector, "master_clock_hz", &[x3xx::MASTER_CLOCK_HZ as i64], &vec![x3xx::MASTER_CLOCK_HZ as i64; timekeepers])?;
    let images = match per_timekeeper(selector, "image", "strings", timekeepers)? {
        None => vec![Image::Hg; timekeepers],
        Some(values) => values
            .iter()
            .enumerate()
            .map(|(k, value)| match value {
                Scalar::Str(name) => Image::parse(name).ok_or_else(|| format!("`{name}` is not an FPGA image at timekeeper {k}; `hg` or `xg`")),
                _ => Err("the layout's `image` must be a list of strings".to_owned()),
            })
            .collect::<Result<Vec<_>, _>>()?,
    };
    let links = ints_per_timekeeper(selector, "links", &[1, 2], &vec![1; timekeepers])?;
    let by_image: Vec<i64> = images.iter().map(|image| if *image == Image::Hg { 1 } else { 10 }).collect();
    let link_gbps = ints_per_timekeeper(selector, "link_gbps", &[1, 10], &by_image)?;
    // The Layout holds timekeeper 0's `image` and `links` (no reader needs the rest) and the slowest link.
    let (image, links, link_gbps) = (images[0], links[0] as u8, link_gbps.iter().copied().min().expect("at least one timekeeper") as u8);

    let list = |name: &str| -> Result<Vec<Element>, String> {
        let values = match selector.get(&ident(name)) {
            None => return Err(format!("the `x3xx` selector needs `{name}`, its channel layout")),
            Some(Value::List(values)) => values,
            Some(_) => return Err(format!("the layout's `{name}` must be a list of strings")),
        };
        // The channel numbers a block's channel set can name (`timeline::Channels`).
        if values.len() > CHANNEL_LIMIT as usize {
            return Err(format!("the layout's `{name}` lists {} channels; at most {CHANNEL_LIMIT} are numbered", values.len()));
        }
        values
            .iter()
            .enumerate()
            .map(|(position, value)| match value {
                Scalar::Str(raw) => element(raw, name, position, timekeepers),
                _ => Err(format!("the layout's `{name}` element at position {position} must be a string")),
            })
            .collect()
    };
    let rx = list("rx")?;
    let tx = list("tx")?;
    let replay = match selector.get(&ident("tx_replay")) {
        None => false,
        Some(Value::Scalar(Scalar::Bool(on))) => *on,
        Some(_) => return Err("the layout's `tx_replay` must be a Bool".to_owned()),
    };
    let rx_replay = match selector.get(&ident("rx_replay")) {
        None => false,
        Some(Value::Scalar(Scalar::Bool(value))) => *value,
        Some(_) => return Err("the layout's `rx_replay` must be a Bool".to_owned()),
    };
    let layout = Layout::X3xx { master_clock_hz: x3xx::MASTER_CLOCK_HZ, image, links, link_gbps, replay, rx_replay, rx, tx };
    check_layout(&layout, timekeepers)?;
    if let Layout::X3xx { replay, rx_replay, rx, tx, .. } = &layout {
        replay_plans(*replay, *rx_replay, rx, tx)?;
    }
    names_of(selector)?;
    Ok(layout)
}

/// The names a layout's channels carry, by logical channel number in each direction (RM-28).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ChannelNames {
    /// The receive channels' names; `None` for an entry without one.
    pub rx: Vec<Option<String>>,
    /// The transmit channels' names.
    pub tx: Vec<Option<String>>,
}

/// Why `name` is no channel or stream name, or `None` when it is one (RM-28, EA-10a): it is
/// non-empty, not only ASCII digits, and holds no `:`, `#`, white space or control character.
pub fn name_error(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("is empty")
    } else if name.bytes().all(|b| b.is_ascii_digit()) {
        Some("is only the digits 0-9")
    } else if name.contains([':', '#']) || name.chars().any(|c| c.is_whitespace() || c.is_control()) {
        Some("holds ':', '#', white space or a control character")
    } else {
        None
    }
}

/// The number `text` spells when it is a canonical ASCII decimal (digits only, no leading zero,
/// a `u32`); any other spelling is a name (EA-10a).
pub fn canonical_number(text: &str) -> Option<u32> {
    let canonical = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) && (text == "0" || !text.starts_with('0'));
    if canonical { text.parse().ok() } else { None }
}

/// The two views of a receive stream (RM-2): `rx<k>` is `cf32`, `rx<k>_sc16` is `sc16`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RxView {
    /// `ezsdr.stream.cf32`, 8 B per sample.
    Cf32,
    /// `ezsdr.stream.sc16`, 4 B per sample: the wire's codes.
    Sc16,
}

impl RxView {
    /// The view's DataContract (RM-2, SC-4).
    pub fn contract(self) -> DataContractId {
        DataContractId::parse(match self {
            RxView::Cf32 => "ezsdr.stream.cf32",
            RxView::Sc16 => "ezsdr.stream.sc16",
        })
        .expect("a stream contract")
    }

    /// The view's bytes per sample (HD-3, SC-4).
    pub fn bytes_per_sample(self) -> u32 {
        match self {
            RxView::Cf32 => 8,
            RxView::Sc16 => 4,
        }
    }
}

/// The suffix of the `sc16` view's port name (RM-2).
const SC16_SUFFIX: &str = "_sc16";

/// Receive stream `k`'s port name in `view` (RM-2, RM-29).
pub fn rx_port(k: usize, view: RxView) -> String {
    match view {
        RxView::Cf32 => format!("rx{k}"),
        RxView::Sc16 => format!("rx{k}{SC16_SUFFIX}"),
    }
}

/// The stream and view a port name names among `streams` receive streams (RM-2): exactly `rx<k>` or `rx<k>_sc16`, `k` canonical decimal and below `streams`.
pub fn rx_view_of(port: &str, streams: usize) -> Option<(usize, RxView)> {
    let rest = port.strip_prefix("rx")?;
    let (digits, view) = match rest.strip_suffix(SC16_SUFFIX) {
        Some(digits) => (digits, RxView::Sc16),
        None => (rest, RxView::Cf32),
    };
    let k = canonical_number(digits)? as usize;
    (k < streams).then_some((k, view))
}

/// The part of a layout entry before its `#name`, and the name (RM-28). The one place `#` is read.
pub fn split_entry(raw: &str) -> (&str, Option<&str>) {
    match raw.split_once('#') {
        Some((element, name)) => (element, Some(name)),
        None => (raw, None),
    }
}

/// Reads the names of the selector's `rx` and `tx` lists (RM-28): each must follow
/// [`name_error`], and no name is used twice in the radio, in either direction. A selector
/// whose `rx` or `tx` is no list of strings (`ideal`'s counts) names nothing.
pub fn names_of(selector: &BTreeMap<Ident, Value>) -> Result<ChannelNames, String> {
    let mut names = ChannelNames::default();
    let mut seen: BTreeMap<String, (&str, usize)> = BTreeMap::new();
    for direction in ["rx", "tx"] {
        let Some(Value::List(values)) = selector.get(&ident(direction)) else { continue };
        for (position, value) in values.iter().enumerate() {
            let Scalar::Str(raw) = value else { continue };
            let name = split_entry(raw).1;
            if let Some(name) = name {
                if let Some(why) = name_error(name) {
                    return Err(format!("the layout's `{direction}` element at position {position} `{raw}` has the name `{name}`, which {why}"));
                }
                if let Some((other, at)) = seen.insert(name.to_owned(), (direction, position)) {
                    return Err(format!("the layout's `{direction}` element at position {position} `{raw}` repeats the name `{name}` of `{other}` position {at}"));
                }
            }
            (if direction == "rx" { &mut names.rx } else { &mut names.tx }).push(name.map(str::to_owned));
        }
    }
    Ok(names)
}

/// Reads the `ideal` selector's channel counts (RM-28): integers 0…64, one channel for
/// receive and none for transmit when absent.
pub fn ideal_from_selector(selector: &BTreeMap<Ident, Value>) -> Result<Layout, String> {
    let count = |name: &str, default: u32| -> Result<u32, String> {
        match selector.get(&ident(name)) {
            None => Ok(default),
            Some(Value::Scalar(Scalar::Int(value))) if (0..=64).contains(value) => Ok(*value as u32),
            Some(Value::Scalar(Scalar::Int(value))) => Err(format!("the `ideal` selector's `{name}` is a channel count in 0…64, not {value}")),
            Some(_) => Err(format!("the `ideal` selector's `{name}` is a channel count, an integer")),
        }
    };
    Ok(Layout::Ideal { rx: count("rx", 1)?, tx: count("tx", 0)? })
}

/// Parses one `"<timekeeper>:<slot>:<board>:<frontend>"` element, naming its position
/// and value in every refusal (RM-28).
fn element(raw: &str, direction: &str, position: usize, timekeepers: usize) -> Result<Element, String> {
    let fields: Vec<&str> = split_entry(raw).0.split(':').collect();
    let Ok([timekeeper, slot, board, frontend]) = <[&str; 4]>::try_from(fields.as_slice()) else {
        return Err(format!("the layout's `{direction}` element at position {position} `{raw}` is not `<timekeeper>:<slot>:<board>:<frontend>`"));
    };
    let timekeeper: u32 = timekeeper.parse().map_err(|_| format!("the layout's `{direction}` element at position {position} `{raw}` has no timekeeper number"))?;
    if timekeeper as usize >= timekeepers {
        return Err(format!(
            "the layout's `{direction}` element at position {position} `{raw}` names timekeeper {timekeeper}; this binding has {timekeepers} device(s), numbered 0 to {}",
            timekeepers - 1
        ));
    }
    let slot = Slot::parse(slot).ok_or_else(|| format!("the layout's `{direction}` element at position {position} `{raw}` names slot `{slot}`, not A or B"))?;
    let front_end = FrontEnd::parse(board).ok_or_else(|| format!("the layout's `{direction}` element at position {position} `{raw}` names the board `{board}`, which this stage does not describe"))?;
    let frontend: u32 = frontend.parse().map_err(|_| format!("the layout's `{direction}` element at position {position} `{raw}` has no front end number"))?;
    if !front_end.frontends().contains(&frontend) {
        return Err(format!("the layout's `{direction}` element at position {position} `{raw}` names front end {frontend}; `{}` has {:?}", front_end.name(), front_end.frontends()));
    }
    let direction_ok = if direction == "rx" { front_end.receives() } else { front_end.transmits() };
    if !direction_ok {
        let carries = if direction == "rx" { "receive" } else { "transmit" };
        return Err(format!("the layout's `{direction}` element at position {position} `{raw}` names `{}`, which does not {carries}", front_end.name()));
    }
    Ok(Element { timekeeper, slot, front_end, frontend })
}

/// RM-28's layout constraints: one board kind per slot of a timekeeper and direction, no repeated
/// front end, no second board kind beside a duplex board, and the clock-compatibility
/// table over every pair of board kinds on one timekeeper. A refusal about a slot names its timekeeper
/// when the binding has several.
fn check_layout(layout: &Layout, timekeepers: usize) -> Result<(), String> {
    let Layout::X3xx { rx, tx, .. } = layout else {
        return Ok(());
    };
    if rx.is_empty() && tx.is_empty() {
        return Err("the layout names no front end".to_owned());
    }
    let of = |timekeeper: u32| if timekeepers > 1 { format!(" of timekeeper {timekeeper}") } else { String::new() };
    for (direction, elements) in [("rx", rx), ("tx", tx)] {
        let mut kinds: BTreeMap<(u32, Slot), FrontEnd> = BTreeMap::new();
        let mut seen: Vec<(u32, Slot, u32)> = Vec::new();
        for (position, element) in elements.iter().enumerate() {
            if let Some(other) = kinds.insert((element.timekeeper, element.slot), element.front_end) {
                if other != element.front_end {
                    return Err(format!(
                        "the layout's `{direction}` element at position {position} `{}` front end {} sits in slot {:?}{}, which already carries `{}`",
                        element.front_end.name(),
                        element.frontend,
                        element.slot,
                        of(element.timekeeper),
                        other.name()
                    ));
                }
            }
            x3xx::check_repeat(direction, position, element.timekeeper, element.slot, element.frontend, element.front_end.name(), &seen).map_err(|why| format!("{why}{}", of(element.timekeeper)))?;
            seen.push((element.timekeeper, element.slot, element.frontend));
        }
    }
    for (position, rx_element) in rx.iter().enumerate() {
        let Some(tx_element) = tx.iter().find(|tx_element| tx_element.slot == rx_element.slot && tx_element.timekeeper == rx_element.timekeeper) else {
            continue;
        };
        let duplex = rx_element.front_end.board().is_some() || tx_element.front_end.board().is_some();
        if !duplex {
            continue;
        }
        if rx_element.front_end != tx_element.front_end {
            return Err(format!(
                "the layout's `rx` element at position {position} (timekeeper {}, slot {:?}, `{}` front end {}) sits in a slot that also carries `{}`; a duplex board carries both directions and admits no other board there",
                rx_element.timekeeper,
                rx_element.slot,
                rx_element.front_end.name(),
                rx_element.frontend,
                tx_element.front_end.name()
            ));
        }
    }
    // A daughterboard's clock is shared per direction across both slots, so the
    // compatibility table is consulted for every pair of different board kinds on one
    // timekeeper (RM-28).
    let elements: Vec<&Element> = rx.iter().chain(tx.iter()).collect();
    for (position, element) in elements.iter().enumerate() {
        for other in &elements[position + 1..] {
            if element.timekeeper == other.timekeeper && element.front_end != other.front_end && !x3xx::boards_compatible(element.front_end, other.front_end) {
                return Err(format!("the layout's boards `{}` and `{}` cannot share timekeeper {}'s clocks", element.front_end.name(), other.front_end.name(), element.timekeeper));
            }
        }
    }
    Ok(())
}

/// RM-40: each device's DRAM plan over the channels its `tx_replay` and `rx_replay` take, transmit first; a device whose counted channels outnumber the Replay block's
/// ports is refused.
fn replay_plans(tx_replay: bool, rx_replay: bool, rx: &[Element], tx: &[Element]) -> Result<Vec<(u32, u64, u64, replay::Dram)>, String> {
    let mut per_device: BTreeMap<u32, (u64, u64)> = BTreeMap::new();
    if tx_replay {
        for element in tx {
            per_device.entry(element.timekeeper).or_default().0 += 1;
        }
    }
    if rx_replay {
        for element in rx {
            per_device.entry(element.timekeeper).or_default().1 += 1;
        }
    }
    let mut plans = Vec::new();
    for (device, (tx_count, rx_count)) in per_device {
        match replay::plan_dram(x3xx::REPLAY_DRAM_BYTES, x3xx::REPLAY_WORD_BYTES, tx_count, rx_count, x3xx::REPLAY_PORTS) {
            Ok(dram) => plans.push((device, tx_count, rx_count, dram)),
            Err(replay::DramRefusal::PortsExceeded { needed, ports }) => {
                let channels = if rx_count == 1 { "channel" } else { "channels" };
                return Err(format!("RM-40: device {device} needs {needed} Replay ports ({tx_count} transmit, {rx_count} receive {channels}); its Replay block has {ports}"));
            }
            Err(other) => unreachable!("a counted device has at least one channel and the Replay block's DRAM is large enough for its ports: {other:?}"),
        }
    }
    Ok(plans)
}

/// The smallest share over `shares` (RM-40).
fn smallest_share<'a>(shares: impl Iterator<Item = &'a replay::Dram>) -> Option<&'a replay::Dram> {
    shares.min_by_key(|dram| dram.share_bytes)
}

/// RM-29, RM-40: `radio.tx.repeat_max_samples`, `radio.tx.repeat_align_samples` and the Replay terms of an `x3xx` layout. A host radio declares the stream's
/// 2^32 - 1 and 1; a Replay radio the smallest share over the devices that count a channel in that direction, and `None` terms when no device counts one.
fn replay_values(tx_replay: bool, rx_replay: bool, link_gbps: u8, rx: &[Element], tx: &[Element]) -> (u64, u64, Option<ReplayTxTerms>, Option<ReplayRxTerms>) {
    let host = (u64::from(u32::MAX), 1, None);
    let plans = replay_plans(tx_replay, rx_replay, rx, tx).expect("from_selector_with refuses a layout over the ports");
    let transmit = smallest_share(plans.iter().filter(|(_, tx_count, _, _)| *tx_count > 0).map(|(_, _, _, dram)| dram));
    let (repeat_max_samples, repeat_align_samples, replay) = match transmit {
        Some(dram) => (dram.repeat_max_samples(), dram.repeat_align_samples(), Some(x3xx::replay_terms(link_gbps))),
        None => host,
    };
    let rx_replay = smallest_share(plans.iter().filter(|(_, _, rx_count, _)| *rx_count > 0).map(|(_, _, _, dram)| dram)).map(|dram| x3xx::replay_rx_terms(link_gbps, dram));
    (repeat_max_samples, repeat_align_samples, replay, rx_replay)
}

impl Description {
    /// The description `layout` describes (RM-29).
    pub fn new(layout: &Layout, block_len: u32) -> Description {
        let timing = match layout {
            Layout::X3xx { .. } => x3xx::timing(),
            Layout::Ideal { .. } => TimingEnvelope { min_timed_command_lead_ns: 0, startup_latency_ns: 0, overflow_restart_gap_ns: 0, rx_start_lead_ns: 0, tx_in_flight_ns: 0 },
        };
        Description::build(layout, block_len, timing)
    }

    /// The description of `layout` with `timing`.
    fn build(layout: &Layout, block_len: u32, timing: TimingEnvelope) -> Description {
        match layout {
            Layout::X3xx { master_clock_hz, link_gbps, replay, rx_replay, rx, tx, .. } => {
                let (repeat_max_samples, repeat_align_samples, tx_terms, rx_terms) = replay_values(*replay, *rx_replay, *link_gbps, rx, tx);
                Description {
                    profile: x3xx::profile_ref(),
                    rates: Grid::Values(x3xx::rates(*master_clock_hz)),
                    tx_rates: Grid::Values(x3xx::tx_rates(*master_clock_hz)),
                    whole_hertz_rates: false,
                    rx: rx.iter().map(|element| Channel::of(*element, true, *master_clock_hz)).collect(),
                    tx: tx.iter().map(|element| Channel::of(*element, false, *master_clock_hz)).collect(),
                    full_duplex: true,
                    hardware_time: true,
                    repeat_max_samples,
                    repeat_align_samples,
                    replay: tx_terms,
                    rx_replay: rx_terms,
                    rx_readout_chunk_samples: if rx_terms.is_some() { x3xx::rx_readout_chunk_samples(*link_gbps) } else { 0 },
                    block_len,
                    timing,
                    performance: x3xx::performance(*link_gbps),
                }
            }
            Layout::Ideal { rx, tx } => Description {
                profile: ProfileRef { name: IDEAL_PROFILE.to_owned(), version: IDEAL_PROFILE_VERSION },
                rates: Grid::Integer { lo: 1, hi: 1_000_000_000 },
                tx_rates: Grid::Integer { lo: 1, hi: 1_000_000_000 },
                whole_hertz_rates: true,
                rx: (0..*rx).map(|_| Channel::ideal(true)).collect(),
                tx: (0..*tx).map(|_| Channel::ideal(false)).collect(),
                full_duplex: true,
                hardware_time: true,
                repeat_max_samples: u64::from(u32::MAX),
                repeat_align_samples: 1,
                replay: None,
                rx_replay: None,
                rx_readout_chunk_samples: 0,
                block_len,
                timing,
                performance: PerformanceEnvelope { rx_bytes_per_s: 1_i64 << 62, tx_bytes_per_s: 1_i64 << 62, wire_bytes_per_sample: 8 },
            },
        }
    }

    /// The envelope a radio Provider records (RM-20).
    pub fn envelope(&self) -> RadioEnvelope {
        let replay = if self.replay.is_some() || self.rx_replay.is_some() { Some(x3xx::ReplayTerms { tx: self.replay, rx: self.rx_replay }) } else { None };
        RadioEnvelope { profile: self.profile.clone(), timing: self.timing, performance: self.performance, replay }
    }

    /// EA-10e, KL-64: the capacity a drop-class feed from one of this radio's receive ports needs so
    /// that a readout chunk does not overflow it: twice the blocks of one readout chunk at
    /// `radio.rx.block_len`; `None` without receive Replay terms.
    pub fn rx_feed_capacity(&self) -> Option<u32> {
        self.rx_replay?;
        let blocks = self.rx_readout_chunk_samples.div_ceil(u64::from(self.block_len.max(1)));
        u32::try_from(2 * blocks).ok()
    }

    /// RM-29's tree: one stream node per channel and direction, and two receive ports per
    /// receive stream, `rx<k>` and `rx<k>_sc16` (RM-2). Channel and timekeeper nodes are not built.
    pub fn tree(&self, device: &ResourceId, memory_domain: MemoryDomainId) -> Resource {
        let stream = |direction: &str, k: usize, kind: &str| Resource {
            id: device.child(&format!("{direction}/s{k}")).expect("a valid stream id"),
            kind: Namespace::parse(kind).expect("a radio stream kind"),
            capabilities: BTreeMap::new(),
            children: Vec::new(),
            ports: Vec::new(),
            memory_domains: Vec::new(),
            shareable: false,
        };
        Resource {
            id: device.clone(),
            kind: Namespace::parse(crate::DEVICE_KIND).expect("the radio device kind"),
            capabilities: self.capabilities(),
            children: (0..self.rx.len()).map(|k| stream("rx", k, RX_STREAM_KIND)).chain((0..self.tx.len()).map(|k| stream("tx", k, TX_STREAM_KIND))).collect(),
            ports: (0..self.rx.len())
                .flat_map(|k| [RxView::Cf32, RxView::Sc16].map(|view| (k, view)))
                .map(|(k, view)| Port { name: Ident::parse(&rx_port(k, view)).expect("a receive port name"), direction: PortDirection::Out, contract: view.contract() })
                .collect(),
            memory_domains: vec![memory_domain],
            shareable: false,
        }
    }

    pub(crate) fn capabilities(&self) -> BTreeMap<Key, CapabilityValue> {
        let range = |min, max| CapabilityValue::Range { min, max };
        let one = |value| CapabilityValue::One { value };
        let mut capabilities = BTreeMap::new();
        for direction in [Direction::Rx, Direction::Tx] {
            let channels = direction.channels(self);
            let count = channels.len() as i64;
            for (number, channel) in channels.iter().enumerate() {
                let number = number as u32;
                capabilities.insert(channel_setting(direction, number, "frequency_hz"), range(num(channel.frequency.min()), num(channel.frequency.max())));
                capabilities.insert(channel_setting(direction, number, "gain_db"), range(num(channel.gain.min()), num(channel.gain.max())));
                capabilities.insert(channel_setting(direction, number, "antenna"), CapabilityValue::AnyOf { values: channel.antennas.iter().map(|name| Scalar::from(name.as_str())).collect() });
                capabilities.insert(channel_setting(direction, number, "stream"), range(Scalar::Int(-1), Scalar::Int(count - 1)));
                capabilities.insert(channel_setting(direction, number, "frequency_step_hz"), one(num(channel.frequency.step())));
                capabilities.insert(channel_setting(direction, number, "gain_step_db"), one(num(channel.gain.step())));
                capabilities.insert(channel_setting(direction, number, "phase_behavior_on_retune"), one(Scalar::from(channel.phase_behavior_on_retune.as_str())));
                capabilities.insert(channel_setting(direction, number, "path_delay_samples"), one(Scalar::Int(channel.path_delay_samples)));
            }
            for k in 0..channels.len() {
                capabilities.insert(stream_setting(direction, k as u32), rates(direction.grid(self)));
            }
        }
        for (name, value) in [
            (keys::FULL_DUPLEX, Scalar::Bool(self.full_duplex)),
            (keys::HARDWARE_TIME, Scalar::Bool(self.hardware_time)),
            (keys::TX_REPEAT_MAX_SAMPLES, Scalar::Int(i64::try_from(self.repeat_max_samples).expect("a profile limit fits i64"))),
            (keys::TX_REPEAT_ALIGN_SAMPLES, Scalar::Int(self.repeat_align_samples as i64)),
            (keys::RX_BLOCK_LEN, Scalar::Int(i64::from(self.block_len))),
            (keys::MIN_TIMED_COMMAND_LEAD_NS, Scalar::Int(self.timing.min_timed_command_lead_ns)),
            (keys::STARTUP_LATENCY_NS, Scalar::Int(self.timing.startup_latency_ns)),
            (keys::OVERFLOW_RESTART_GAP_NS, Scalar::Int(self.timing.overflow_restart_gap_ns)),
            (keys::RX_START_LEAD_NS, Scalar::Int(self.timing.rx_start_lead_ns)),
            (keys::TX_IN_FLIGHT_NS, Scalar::Int(self.timing.tx_in_flight_ns)),
            (keys::RX_BYTES_PER_S, Scalar::Int(self.performance.rx_bytes_per_s)),
            (keys::TX_BYTES_PER_S, Scalar::Int(self.performance.tx_bytes_per_s)),
            (keys::WIRE_BYTES_PER_SAMPLE, Scalar::Int(self.performance.wire_bytes_per_sample)),
        ] {
            capabilities.insert(Key::parse(name).expect("a declared radio key"), one(value));
        }
        // RM-29: the five Replay keys are declared on a Replay radio only.
        if let Some(terms) = &self.replay {
            for (name, value) in [
                (keys::TX_UPLOAD_BYTES_PER_S, i64::try_from(terms.tx_upload_bytes_per_s).expect("a profile value fits i64")),
                (keys::TX_UPLOAD_FIXED_NS, terms.tx_upload_fixed_ns),
                (keys::TX_PREPARE_NS, terms.tx_prepare_ns),
                (keys::TX_STOP_HELD_SAMPLES, i64::try_from(terms.tx_stop_held_samples).expect("a profile value fits i64")),
                (keys::TX_ISSUE_LEAD_NS, terms.tx_issue_lead_ns),
            ] {
                capabilities.insert(Key::parse(name).expect("a declared radio key"), one(Scalar::Int(value)));
            }
        }
        // RM-29: the four receive Replay keys are declared on a receive Replay radio only.
        if let Some(terms) = &self.rx_replay {
            for (name, value) in [
                (keys::RX_RECORD_MAX_SAMPLES, i64::try_from(terms.record_max_samples).expect("a profile value fits i64")),
                (keys::RX_RECORD_ALIGN_SAMPLES, i64::try_from(terms.record_align_samples).expect("a profile value fits i64")),
                (keys::RX_READOUT_BYTES_PER_S, i64::try_from(terms.rx_readout_bytes_per_s).expect("a profile value fits i64")),
                (keys::RX_READOUT_FIXED_NS, terms.rx_readout_fixed_ns),
            ] {
                capabilities.insert(Key::parse(name).expect("a declared radio key"), one(Scalar::Int(value)));
            }
        }
        capabilities
    }

    /// RM-30's defaults: every channel of both directions is in no stream, and every
    /// stream starts at 1 Msps.
    pub fn defaults(&self) -> BTreeMap<Key, Value> {
        let mut defaults = BTreeMap::new();
        for direction in [Direction::Rx, Direction::Tx] {
            let channels = direction.channels(self);
            for (number, channel) in channels.iter().enumerate() {
                let number = number as u32;
                defaults.insert(channel_setting(direction, number, "frequency_hz"), Value::from(num(channel.default_frequency_hz)));
                defaults.insert(channel_setting(direction, number, "gain_db"), Value::from(num(0.0)));
                defaults.insert(channel_setting(direction, number, "antenna"), Value::from(channel.default_antenna.as_str()));
                defaults.insert(channel_setting(direction, number, "stream"), Value::from(-1_i64));
            }
            for k in 0..channels.len() {
                defaults.insert(stream_setting(direction, k as u32), Value::from(num(DEFAULT_SAMPLE_RATE_HZ)));
            }
        }
        defaults
    }

    /// RM-3, RM-30: the set of channels `configuration` puts in stream `k` of one
    /// direction — the numbered channels whose `radio.d.c<n>.stream` is `k`, smallest
    /// number first, which is the order a block's channels come in.
    pub fn stream_channels(&self, configuration: &BTreeMap<Key, Value>, rx: bool, k: u32) -> Channels {
        let direction = Direction::of(rx);
        let mut channels = Channels::first(0);
        for number in 0..direction.channels(self).len() as u32 {
            if stream_of(configuration, direction, number) == i64::from(k) {
                channels = channels.with(number);
            }
        }
        channels
    }

    /// RM-30's, RM-31's and RM-32's coercion; pure (MA-11).
    pub fn coerce(&self, device: &ResourceId, request: &Requested) -> Result<CoerceReport, ModuleError> {
        if request.resource != *device {
            return Err(ModuleError::rejected(format!("RM-30: the request names {}, not this device", request.resource)));
        }
        let mut report = CoerceReport::default();
        let capabilities = self.capabilities();
        for (key, constraint) in &request.constraints {
            match crate::concrete(key) {
                Some(Concrete::Channel { rx, number, leaf }) => self.coerce_channel(Direction::of(rx), number, leaf, key, constraint, &mut report),
                Some(Concrete::Stream { rx, number }) => self.coerce_stream_rate(Direction::of(rx), number, key, constraint, &mut report),
                None => match capabilities.get(key) {
                    Some(capability) => coerce_capability(key, constraint, capability, &mut report),
                    None => report.rejected.push(rejected(key, constraint, "RM-4: not a radio key".to_owned())),
                },
            }
        }
        let mut effective = self.defaults();
        for (key, value) in &report.applied {
            if is_configuration(key) {
                effective.insert(key.clone(), value.clone());
            }
        }
        for (violation, reason) in self.violations(&effective) {
            let key = self.attributed(&violation, request).unwrap_or(violation);
            report.applied.remove(&key);
            if report.rejected.iter().any(|rejection| rejection.key == key) {
                continue;
            }
            let requested = request.constraints.get(&key).cloned().unwrap_or(Constraint::Present {});
            report.rejected.push(RejectedRequest { key, requested, reason });
        }
        report.warnings.clear();
        Ok(report)
    }

    fn coerce_channel(&self, direction: Direction, number: u32, leaf: &str, key: &Key, constraint: &Constraint, report: &mut CoerceReport) {
        let channels = direction.channels(self);
        let Some(channel) = channels.get(number as usize) else {
            report.rejected.push(rejected(key, constraint, format!("RM-4: no such channel c{number}")));
            return;
        };
        let result = match leaf {
            "frequency_hz" => coerce_numeric(key, constraint, &channel.frequency, Some(&Value::from(num(channel.default_frequency_hz))), false),
            "gain_db" => coerce_numeric(key, constraint, &channel.gain, Some(&Value::from(num(0.0))), false),
            "antenna" => coerce_antenna(constraint, &channel.antennas, Some(&Value::from(channel.default_antenna.as_str()))),
            "stream" => coerce_stream(constraint, channels.len() as i64 - 1, -1),
            _ => {
                let capability = match leaf {
                    "frequency_step_hz" => CapabilityValue::One { value: num(channel.frequency.step()) },
                    "gain_step_db" => CapabilityValue::One { value: num(channel.gain.step()) },
                    "phase_behavior_on_retune" => CapabilityValue::One { value: Scalar::from(channel.phase_behavior_on_retune.as_str()) },
                    _ => CapabilityValue::One { value: Scalar::Int(channel.path_delay_samples) },
                };
                coerce_capability(key, constraint, &capability, report);
                return;
            }
        };
        match result {
            Ok((value, coercion)) => {
                report.applied.insert(key.clone(), value);
                if let Some(coercion) = coercion {
                    report.coercions.push(coercion);
                }
            }
            Err(reason) => report.rejected.push(rejected(key, constraint, reason)),
        }
    }

    /// RM-21: whether a channel's `frequency_hz`, `gain_db` or `antenna` may take `value` on `configuration` with no coercion report: the value the key takes (RM-30's
    /// coercion of `Eq`), when that changes nothing and RM-31 holds with it; else why not.
    pub(crate) fn takes(&self, configuration: &BTreeMap<Key, Value>, key: &Key, rx: bool, number: u32, leaf: &str, value: &Value) -> Result<Value, String> {
        let direction = Direction::of(rx);
        let Some(channel) = direction.channels(self).get(number as usize) else { return Err(format!("{key}: no such channel c{number}")) };
        let refused = || {
            let allowed = match leaf {
                "antenna" => format!("one of {:?}", channel.antennas),
                _ => match if leaf == "frequency_hz" { &channel.frequency } else { &channel.gain } {
                    Grid::Values(values) => format!("one of {values:?}"),
                    Grid::Integer { lo, hi } => format!("an integer in {lo}..{hi}"),
                    Grid::Step { lo, hi, step: 0.0 } => format!("a number in {lo}..{hi}"),
                    Grid::Step { lo, hi, step } => format!("a multiple of {step} in {lo}..{hi}"),
                },
            };
            format!("{key} = {} is not a value the description takes: {allowed}", serde_json::json!(value))
        };
        let mut report = CoerceReport::default();
        let constraint = Constraint::Eq { value: value.as_scalar().ok_or_else(refused)?.clone() };
        self.coerce_channel(direction, number, leaf, key, &constraint, &mut report);
        let applied = report.applied.remove(key).filter(|_| report.coercions.is_empty()).ok_or_else(refused)?;
        // Of the staged keys only a receive antenna is read by a rule of the whole configuration (RM-31), so the others cost no scan: the UHD Module holds its streams' lock here.
        if rx && leaf == "antenna" {
            let mut overlaid = configuration.clone();
            overlaid.insert(key.clone(), applied.clone());
            if let Some((_, why)) = self.full_duplex(&overlaid).into_iter().find(|(broken, _)| broken == key) {
                return Err(format!("{key} = {}: {why}", serde_json::json!(value)));
            }
        }
        Ok(applied)
    }

    fn coerce_stream_rate(&self, direction: Direction, number: u32, key: &Key, constraint: &Constraint, report: &mut CoerceReport) {
        if number as usize >= direction.channels(self).len() {
            report.rejected.push(rejected(key, constraint, format!("RM-4: no such stream s{number}")));
            return;
        }
        match coerce_numeric(key, constraint, direction.grid(self), Some(&Value::from(num(DEFAULT_SAMPLE_RATE_HZ))), self.whole_hertz_rates) {
            Ok((value, coercion)) => {
                report.applied.insert(key.clone(), value);
                if let Some(coercion) = coercion {
                    report.coercions.push(coercion);
                }
            }
            Err(reason) => report.rejected.push(rejected(key, constraint, reason)),
        }
    }

    /// RM-31's, RM-32's and RM-39's judgement of a whole configuration (RM-30): each violation's
    /// key and why, with no request. RM-31 names the receive channel's `antenna` key,
    /// RM-32 the direction's first stream that holds a channel, its rate key, and RM-39 the
    /// `stream` key of the channel that puts a stream on a second timekeeper.
    pub fn violations(&self, configuration: &BTreeMap<Key, Value>) -> Vec<(Key, String)> {
        let mut violations = self.full_duplex(configuration);
        violations.extend(self.throughput(configuration));
        violations.extend(self.one_timekeeper_streams(configuration));
        violations
    }

    /// The key of `request` an instance-wide violation is charged to (RM-30): the
    /// violation's own key when the request names it, otherwise the key of the change the
    /// request carries that caused it — RM-31's transmit channel's `stream` key, or
    /// RM-32's rate key, or its channel's `stream` key. None when the request names no
    /// key of the violation.
    fn attributed(&self, violation: &Key, request: &Requested) -> Option<Key> {
        if request.constraints.contains_key(violation) {
            return Some(violation.clone());
        }
        let key = match crate::concrete(violation)? {
            Concrete::Channel { rx: true, number, leaf: "antenna" } => self.duplex_stream_key(number),
            Concrete::Stream { rx, .. } => self.direction_keys(Direction::of(rx)).into_iter().find(|key| request.constraints.contains_key(key)),
            _ => None,
        }?;
        request.constraints.contains_key(&key).then_some(key)
    }

    /// The transmit channel's `stream` key on the duplex board that carries receive
    /// channel `number` (RM-31).
    fn duplex_stream_key(&self, number: u32) -> Option<Key> {
        let rx = self.rx.get(number as usize)?.element?;
        self.tx.iter().enumerate().find_map(|(tx_number, tx)| {
            let tx = tx.element?;
            (tx.timekeeper == rx.timekeeper && tx.slot == rx.slot && tx.front_end == rx.front_end).then(|| channel_setting(Direction::Tx, tx_number as u32, "stream"))
        })
    }

    /// One direction's stream keys, the rate of each stream first, then each channel's
    /// membership (RM-32).
    fn direction_keys(&self, direction: Direction) -> Vec<Key> {
        let count = direction.channels(self).len();
        (0..count).map(|k| stream_setting(direction, k as u32)).chain((0..count).map(|number| channel_setting(direction, number as u32, "stream"))).collect()
    }

    /// RM-31 on `configuration`: every receive channel of a duplex board whose transmit
    /// channel is in a stream has antenna `RX2`.
    fn full_duplex(&self, configuration: &BTreeMap<Key, Value>) -> Vec<(Key, String)> {
        let mut violations: Vec<(Key, String)> = Vec::new();
        for (tx_number, tx) in self.tx.iter().enumerate() {
            let Some(tx_element) = tx.element else {
                continue;
            };
            let Some(board) = tx_element.front_end.board() else {
                continue;
            };
            if stream_of(configuration, Direction::Tx, tx_number as u32) < 0 {
                continue;
            }
            for (rx_number, rx) in self.rx.iter().enumerate() {
                let Some(rx_element) = rx.element else {
                    continue;
                };
                if rx_element.timekeeper != tx_element.timekeeper || rx_element.slot != tx_element.slot || rx_element.front_end != tx_element.front_end {
                    continue;
                }
                let Some(antenna) = configuration.get(&channel_setting(Direction::Rx, rx_number as u32, "antenna")).and_then(Value::as_scalar).and_then(text) else {
                    continue;
                };
                if antenna == "RX2" {
                    continue;
                }
                let key = channel_setting(Direction::Rx, rx_number as u32, "antenna");
                let reason = format!("RM-31: receive channel c{rx_number} of `{}` cannot use antenna {antenna} while transmit channel c{tx_number} is in a stream", board.name());
                if !violations.iter().any(|(existing, _)| *existing == key) {
                    violations.push((key, reason));
                }
            }
        }
        violations
    }

    /// RM-39 on `configuration`: the channels of one stream share one timekeeper. The violation is charged to the `stream` key of the stream's lowest-numbered channel on
    /// another timekeeper than the stream's first channel's.
    fn one_timekeeper_streams(&self, configuration: &BTreeMap<Key, Value>) -> Vec<(Key, String)> {
        let mut violations = Vec::new();
        for direction in [Direction::Rx, Direction::Tx] {
            let channels = direction.channels(self);
            for k in 0..channels.len() {
                let mut members =
                    (0..channels.len()).filter(|number| stream_of(configuration, direction, *number as u32) == k as i64).filter_map(|number| Some((number, channels[number].element?.timekeeper)));
                let Some((first, timekeeper)) = members.next() else { continue };
                let Some((other, other_timekeeper)) = members.find(|(_, other)| *other != timekeeper) else { continue };
                let reason = format!(
                    "RM-39: {} stream s{k} holds channel c{first} of timekeeper {timekeeper} and channel c{other} of timekeeper {other_timekeeper}; a stream lives on one device",
                    direction.name()
                );
                violations.push((channel_setting(direction, other as u32, "stream"), reason));
            }
        }
        violations
    }

    /// RM-32 on `configuration`: in each direction, the channels in a stream at its rate,
    /// against one link's bytes per second.
    fn throughput(&self, configuration: &BTreeMap<Key, Value>) -> Vec<(Key, String)> {
        let mut violations = Vec::new();
        for direction in [Direction::Rx, Direction::Tx] {
            // RM-32: a Replay radio's samples reach the device at the Replay transfer (RM-40), not at the stream's rate.
            let replay = match direction {
                Direction::Tx => self.replay.is_some(),
                Direction::Rx => self.rx_replay.is_some(),
            };
            if replay {
                continue;
            }
            let count = direction.channels(self).len();
            let mut need = 0.0;
            let mut first = None;
            for k in 0..count {
                let members = (0..count).filter(|number| stream_of(configuration, direction, *number as u32) == k as i64).count();
                let rate = configuration.get(&stream_setting(direction, k as u32)).and_then(Value::as_scalar).and_then(numeric).unwrap_or(0.0);
                if members > 0 && first.is_none() {
                    first = Some(k as u32);
                }
                need += members as f64 * rate;
            }
            let need = need * self.performance.wire_bytes_per_sample as f64;
            let cap = direction.bytes_per_s(&self.performance) as f64;
            if need <= cap {
                continue;
            }
            let Some(k) = first else {
                continue;
            };
            violations.push((stream_setting(direction, k), format!("RM-32: {} needs {need} B/s, one link carries {cap}", direction.name())));
        }
        violations
    }
}

impl Channel {
    fn of(element: Element, receive: bool, master_clock_hz: u64) -> Channel {
        let front_end = element.front_end;
        let (rx_antennas, tx_antennas) = front_end.antennas();
        Channel {
            element: Some(element),
            frequency: front_end.frequency(master_clock_hz),
            gain: front_end.gain(),
            antennas: if receive { rx_antennas } else { tx_antennas },
            default_antenna: front_end.default_antenna(receive),
            phase_behavior_on_retune: front_end.phase_behavior_on_retune().to_owned(),
            default_frequency_hz: front_end.default_frequency_hz(),
            path_delay_samples: front_end.path_delay_samples(receive),
        }
    }

    fn ideal(receive: bool) -> Channel {
        Channel {
            element: None,
            frequency: Grid::Step { lo: 0.0, hi: 1_000_000_000_000.0, step: 0.0 },
            gain: Grid::Step { lo: -200.0, hi: 200.0, step: 0.0 },
            antennas: if receive { vec!["RX2".to_owned(), "TX/RX".to_owned()] } else { vec!["TX/RX".to_owned()] },
            default_antenna: if receive { "RX2" } else { "TX/RX" }.to_owned(),
            phase_behavior_on_retune: "deterministic".to_owned(),
            default_frequency_hz: 1_000_000_000.0,
            path_delay_samples: 0,
        }
    }
}

/// One direction of a description (RM-27).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Direction {
    Rx,
    Tx,
}

impl Direction {
    /// The direction an RM-27 key's `rx` flag names (RM-27).
    fn of(rx: bool) -> Direction {
        if rx { Direction::Rx } else { Direction::Tx }
    }

    fn name(self) -> &'static str {
        match self {
            Direction::Rx => "rx",
            Direction::Tx => "tx",
        }
    }

    fn channels(self, description: &Description) -> &[Channel] {
        match self {
            Direction::Rx => &description.rx,
            Direction::Tx => &description.tx,
        }
    }

    /// The rate grid of a stream of this direction (RM-8).
    pub(crate) fn grid(self, description: &Description) -> &Grid {
        match self {
            Direction::Rx => &description.rates,
            Direction::Tx => &description.tx_rates,
        }
    }

    fn bytes_per_s(self, performance: &PerformanceEnvelope) -> i64 {
        match self {
            Direction::Rx => performance.rx_bytes_per_s,
            Direction::Tx => performance.tx_bytes_per_s,
        }
    }
}

/// The rate grid of a stream of the receive (`rx`) or transmit direction (RM-8): the one place that chooses it for callers outside this module.
pub(crate) fn rate_grid(rx: bool, description: &Description) -> &Grid {
    (if rx { Direction::Rx } else { Direction::Tx }).grid(description)
}

/// Whether `key` is one of RM-30's configuration keys, which `effective` holds.
pub fn is_configuration(key: &Key) -> bool {
    match crate::concrete(key) {
        Some(Concrete::Channel { leaf, .. }) => {
            matches!(leaf, "frequency_hz" | "gain_db" | "antenna" | "stream")
        }
        Some(Concrete::Stream { .. }) => true,
        None => false,
    }
}

fn channel_setting(direction: Direction, number: u32, leaf: &str) -> Key {
    Key::parse(&keys::channel(direction.name(), number, leaf)).expect("a declared radio key")
}

fn stream_setting(direction: Direction, number: u32) -> Key {
    Key::parse(&keys::stream(direction.name(), number)).expect("a declared radio key")
}

fn stream_of(effective: &BTreeMap<Key, Value>, direction: Direction, number: u32) -> i64 {
    effective.get(&channel_setting(direction, number, "stream")).and_then(Value::as_scalar).and_then(integer).unwrap_or(-1)
}

fn rates(grid: &Grid) -> CapabilityValue {
    match grid {
        Grid::Values(values) => CapabilityValue::AnyOf { values: values.iter().rev().map(|rate| num(*rate)).collect() },
        grid => CapabilityValue::Range { min: num(grid.min()), max: num(grid.max()) },
    }
}

fn coerce_capability(key: &Key, constraint: &Constraint, capability: &CapabilityValue, report: &mut CoerceReport) {
    match satisfies(constraint, capability) {
        Ok(true) => {
            if let CapabilityValue::One { value } = capability {
                report.applied.insert(key.clone(), Value::from(value.clone()));
            }
        }
        _ => report.rejected.push(rejected(key, constraint, format!("RM-8: the device declares {capability}"))),
    }
}

fn coerce_stream(constraint: &Constraint, max: i64, default: i64) -> Result<(Value, Option<Coercion>), String> {
    let grid = Grid::Integer { lo: -1, hi: max };
    let number = match constraint {
        Constraint::Eq { value: Scalar::Int(value) } | Constraint::Min { value: Scalar::Int(value) } | Constraint::Max { value: Scalar::Int(value) } => *value as f64,
        Constraint::Range { min, max: upper } => {
            let lower = min.as_ref().map(integer_bound).transpose()?.unwrap_or(-1) as f64;
            let upper = upper.as_ref().map(integer_bound).transpose()?.unwrap_or(max) as f64;
            let Some(value) = grid.at_or_above(lower).filter(|value| *value <= upper) else {
                return Err(format!("RM-8: no stream satisfies {constraint}"));
            };
            return Ok((Value::from(value as i64), None));
        }
        Constraint::Set { values } => {
            let Some(value) = values.iter().filter_map(|value| integer_bound(value).ok()).find(|value| *value >= -1 && *value <= max) else {
                return Err(format!("RM-8: no stream satisfies {constraint}"));
            };
            return Ok((Value::from(value), None));
        }
        Constraint::Present {} => return Ok((Value::from(default), None)),
        _ => return Err("RM-4: a channel's stream must be an integer".to_owned()),
    };
    let selected = match constraint {
        Constraint::Eq { .. } => grid.nearest(number),
        Constraint::Min { .. } => grid.at_or_above(number),
        Constraint::Max { .. } => grid.at_or_below(number),
        _ => None,
    }
    .filter(|value| value.fract() == 0.0)
    .ok_or_else(|| format!("RM-8: stream is outside -1..={max}"))?;
    Ok((Value::from(selected as i64), None))
}

fn integer_bound(value: &Scalar) -> Result<i64, String> {
    match value {
        Scalar::Int(value) => Ok(*value),
        _ => Err("RM-4: a channel's stream must be an integer".to_owned()),
    }
}

fn integer(scalar: &Scalar) -> Option<i64> {
    match scalar {
        Scalar::Int(value) => Some(*value),
        _ => None,
    }
}

fn numeric(scalar: &Scalar) -> Option<f64> {
    match scalar {
        Scalar::Int(value) => Some(*value as f64),
        Scalar::Num(value) => Some(value.get()),
        _ => None,
    }
}

fn text(scalar: &Scalar) -> Option<&str> {
    match scalar {
        Scalar::Str(value) => Some(value),
        _ => None,
    }
}
