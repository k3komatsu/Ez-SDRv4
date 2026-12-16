//! The two-device receive test on real devices or fakes (UR-34, 8b-4f): `hw_bundle_receive_two_devices` runs `run` on two USRPs, and the rehearsals in `fake.rs` run the same helper on
//! fakes. Nothing here transmits: one receive channel per device, both started by one `start(T0)`, and a `tx_open` on any device, even one closed again, is a FAIL.
//!
//! The helper identifies the devices before it opens any (`ezsdr_radio_uhd::identify` through the caller's `find`: INCONCLUSIVE on a refusal), opens each element as the server does
//! (`open_args`), reads each opened device's serial against the find's, and builds the radio and the Authority on one `Bundle` of the opened devices. A refusal of the Authority's
//! time setting is a FAIL only when an attempt showed a failure (`set_time::refusal_verdict`); any other refusal or failed call is INCONCLUSIVE. [`judge`] is the one place the
//! thresholds live: each stream's first block, converted through its own SampleClock to root ticks, lies in `[T0, T0 + step - 1]` (`step` the stream's root ticks per sample).

use std::collections::BTreeMap;
use std::sync::Arc;

use ezsdr_kernel::id::ResourceId;
use ezsdr_kernel::run::{StopCause, Termination};
use ezsdr_kernel::stream::ContinuityMap;
use ezsdr_kernel::time::SampleClockRecord;
use ezsdr_radio::x3xx::Board;
use ezsdr_radio_uhd::{Bundle, Device, DeviceError, Dir, OneDevice, identify, open_args};
use serde_json::{Value as Json, json};

use super::probe_device::ProbeDevice;
use super::run::{Declared, Expect, Run};
use super::set_time::{Report, Verdict, refusal_verdict};
use super::{TempDir, profile, section_unchecked, try_assembly_on, two, usrp};

/// The caller's device search and opener: UHD's on hardware, scripted on fakes.
pub type Find<'a> = &'a dyn Fn(&str) -> Result<Vec<String>, String>;
pub type Open<'a> = &'a dyn Fn(&str) -> Result<Arc<dyn Device>, DeviceError>;

/// Device `i`'s stream runs at `RATE * (i + 1)` (1 and 2 MS/s: two lattices, so a stream read against the other's clock is told apart) and captures `CAPTURE` samples.
const RATE: f64 = 1e6;
const CAPTURE: i64 = 10_000;

/// The `tx_open` calls `probe` saw, closed again or not, from the probe's unbounded control log: its row trace stops at `PROBE_ROW_LIMIT`.
fn tx_opens(probe: &ProbeDevice) -> usize {
    probe.control_log().iter().filter(|call| **call == "tx_open").count()
}

/// `Some(reason)` when a device saw a `tx_open`: the bundle test never transmits.
fn tx_failure(opens: &[usize]) -> Option<String> {
    let i = opens.iter().position(|n| *n > 0)?;
    Some(format!("device {i} saw {} tx_open: the bundle test never transmits", opens[i]))
}

/// What the Manifest and the Run say about one device after the Run.
#[derive(Debug, Clone)]
pub struct DeviceReading {
    pub serial: Json,
    pub subdev_spec: Json,
    pub sources: Json,
    pub rates_checked: Json,
    pub time_check: Json,
    /// The root ticks per sample of the device's stream: the lattice its first block lies on.
    pub lattice_step: i64,
    /// The root tick of the stream's first block, `None` when no block was captured.
    pub first_block_root_ticks: Option<i64>,
    /// The `tx_open` calls the device saw, closed again or not.
    pub tx_opens: usize,
    /// The Provider recorded UR-29's receive-silence loss of this device (a `device_lost` row naming it): no samples for 1 s after its stream's start.
    pub silent_loss: bool,
}

/// What `run` read once the Run ended, in the units the verdict is judged in.
#[derive(Debug, Clone)]
pub struct Reading {
    pub devices: Vec<DeviceReading>,
    /// The root tick of the Run's start instant.
    pub t0: i64,
    /// How the Run ended when it was not the client's stop (a lost device, an unlocked reference, a refused stage), as text.
    pub ended: Option<String>,
}

/// The `device_lost` row's message of UR-29's receive silence (`rx.rs`'s `timeout`).
const SILENCE: &str = "UR-29: the receive stream yielded nothing for 1 s";

/// `Fail(reason)` when a reading breaks a rule: a transmit stream opened on a device, a first block outside `[T0, T0 + step - 1]` (the first sample on the stream's lattice at or after T0),
/// or a stream with no block when the Run ended by the client's stop or by UR-29's receive-silence loss of that stream's device. A Run that ended any other way is never a PASS: with
/// every block in its window it is INCONCLUSIVE with its end, and so is a missing block it cannot explain.
pub fn judge(r: &Reading) -> Verdict {
    if let Some(reason) = tx_failure(&r.devices.iter().map(|d| d.tx_opens).collect::<Vec<_>>()) {
        return Verdict::Fail(reason);
    }
    for (i, d) in r.devices.iter().enumerate() {
        match d.first_block_root_ticks {
            Some(first) if first < r.t0 || first > r.t0 + d.lattice_step - 1 => {
                return Verdict::Fail(format!(
                    "device {i}: the first block is at root tick {first}, outside [{}, {}] (T0 {}, one sample {} ticks)",
                    r.t0,
                    r.t0 + d.lattice_step - 1,
                    r.t0,
                    d.lattice_step
                ));
            }
            None if r.ended.is_none() || d.silent_loss => return Verdict::Fail(format!("device {i}: its stream delivered no block")),
            _ => {}
        }
    }
    match &r.ended {
        Some(end) => Verdict::Inconclusive(format!("the Run ended {end}")),
        None => Verdict::Pass,
    }
}

/// The printed lines: one per device when the Run was read, then `VERDICT bundle PASS|FAIL <reason>|INCONCLUSIVE <reason>`, all under `label`.
pub fn line(label: &str, reading: Option<&Reading>, verdict: &Verdict) -> String {
    let mut lines: Vec<String> = reading
        .into_iter()
        .flat_map(|r| {
            r.devices.iter().enumerate().map(move |(i, d)| {
                format!(
                    "BUNDLE {label} device={i} serial={} subdev_spec={} sources={} rates_checked={} time_check={} t0={} step={} first_block={} tx_opens={}",
                    d.serial,
                    d.subdev_spec,
                    d.sources,
                    d.rates_checked,
                    d.time_check,
                    r.t0,
                    d.lattice_step,
                    d.first_block_root_ticks.map_or("none".to_owned(), |ticks| ticks.to_string()),
                    d.tx_opens
                )
            })
        })
        .collect();
    lines.push(match verdict {
        Verdict::Pass => "VERDICT bundle PASS".to_owned(),
        Verdict::Fail(reason) => format!("VERDICT bundle FAIL {reason}"),
        Verdict::Inconclusive(reason) => format!("VERDICT bundle INCONCLUSIVE {reason}"),
    });
    lines.join("\n")
}

/// `list`'s devices found through `find`, opened through `open` and received on, one channel each, from one start. `find` and `open` are the caller's (UHD on hardware, scripted on
/// fakes); `label` (the topology) heads each line.
pub fn run(list: &[OneDevice], find: Find, open: Open, label: &str) -> Report {
    run_with(list, find, open, label, &|_| {})
}

/// `run` with `after_build` called on the opened devices once the `Bundle` is built and before the radio is: a rehearsal's seam for a device that does something the helper does not (an
/// open of a transmit stream). Hardware tests call `run`. A `tx_open` is a FAIL on every exit once a device is opened, not only when a reading is judged.
pub fn run_with(list: &[OneDevice], find: Find, open: Open, label: &str, after_build: &dyn Fn(&[Arc<ProbeDevice>])) -> Report {
    let mut probes = Vec::new();
    let (mut verdict, reading) = attempt(list, find, open, after_build, &mut probes);
    if reading.is_none() {
        if let Some(reason) = tx_failure(&probes.iter().map(|probe| tx_opens(probe)).collect::<Vec<_>>()) {
            verdict = Verdict::Fail(reason);
        }
    }
    Report { line: line(label, reading.as_ref(), &verdict), verdict }
}

/// Device `i`'s receive element (its first receive channel, slot A) and that channel's board's default frequency, from the device's own reads: an error of a read is the text, not a panic.
fn rx_element(i: usize, device: &dyn Device) -> Result<(String, f64), String> {
    let channels = device.channels(Dir::Rx).map_err(|error| format!("device {i}'s receive channel count read failed: {error}"))?;
    if channels == 0 {
        return Err(format!("device {i} has no receive channel"));
    }
    let name = device.front_end(Dir::Rx, 0).map_err(|error| format!("device {i}'s receive front end read failed: {error}"))?;
    let board = Board::of_front_end(&name).ok_or_else(|| format!("device {i}'s first receive front end `{name}` is no board the profile describes"))?;
    Ok((format!("{i}:A:{}:0", board.name()), board.default_frequency_hz()))
}

/// Identifies `list`'s devices through `find` before any is opened, opens each as the server does, reads each opened device's serial against the find's, wraps each in a `ProbeDevice` (pushed on
/// `probes`, so the caller can read what each saw even when a later step fails) and forms the `Bundle`. `Err` is the INCONCLUSIVE reason. The sequence the transmit test shares (TX2).
pub fn open_bundle(list: &[OneDevice], find: Find, open: Open, probes: &mut Vec<Arc<ProbeDevice>>) -> Result<Arc<Bundle>, String> {
    // Identity first: a hint that finds none, several or one device twice is refused before any device is opened.
    let args: Vec<String> = list.iter().map(|one| one.args.clone()).collect();
    let found = identify(&args, find).map_err(|error| error.message)?;
    for (i, one) in list.iter().enumerate() {
        let leaf = open(&open_args(&one.args)).map_err(|error| format!("device {i} did not open: {error}"))?;
        let serial = leaf.serial().map_err(|error| format!("device {i}'s serial read failed: {error}"))?;
        if serial != found[i] {
            return Err(format!("device {i}: the opened device's serial is {serial} but the find named {}", found[i]));
        }
        probes.push(Arc::new(ProbeDevice::new(leaf)));
    }
    let leaves: Vec<Arc<dyn Device>> = probes.iter().map(|probe| probe.clone() as Arc<dyn Device>).collect();
    Bundle::new(leaves).map(Arc::new).map_err(|error| format!("the devices do not form one Bundle: {error}"))
}

fn attempt(list: &[OneDevice], find: Find, open: Open, after_build: &dyn Fn(&[Arc<ProbeDevice>]), probes: &mut Vec<Arc<ProbeDevice>>) -> (Verdict, Option<Reading>) {
    let inconclusive = |reason: String| (Verdict::Inconclusive(reason), None);
    let bundle = match open_bundle(list, find, open, probes) {
        Ok(bundle) => bundle,
        Err(reason) => return inconclusive(reason),
    };
    after_build(probes);
    // One receive channel per device, each as its own device's element; the frequency is device 0's board's default.
    let mut rx = Vec::new();
    let mut frequency = 0.0;
    for (i, probe) in probes.iter().enumerate() {
        match rx_element(i, &**probe) {
            Ok((element, hz)) => {
                rx.push(json!(element));
                if i == 0 {
                    frequency = hz;
                }
            }
            Err(reason) => return inconclusive(reason),
        }
    }
    let selector = json!({
        "args": list.iter().map(|one| &one.args).collect::<Vec<_>>(),
        "clock_source": list.iter().map(|one| &one.clock_source).collect::<Vec<_>>(),
        "time_source": list.iter().map(|one| &one.time_source).collect::<Vec<_>>(),
        "rx": rx, "tx": [],
    });
    let dir = TempDir::new();
    let doc = two::profile_with_recorders(profile(&dir, selector, json!({}), false), list.len());
    let streams: Vec<usize> = (0..list.len()).collect();
    let rates: Vec<f64> = streams.iter().map(|i| RATE * (*i + 1) as f64).collect();
    let spec = two::receive_spec_n(&streams, &rates, frequency, Some(CAPTURE));
    let assembly = match try_assembly_on(&doc, bundle.clone(), BTreeMap::new(), |radio| radio, |authority| Box::new(authority)) {
        Ok(assembly) => assembly,
        Err(error) => return (refusal_verdict(&bundle, error), None),
    };
    // The helper classifies the Run's end itself: any end is read below, none panics in the Run.
    let run = match Run::start_spec(&spec, &doc, assembly, Declared { end: Some(Expect::Any), ..Declared::default() }) {
        Ok(run) => run,
        Err(error) => return inconclusive(format!("the Run did not start: {error:?}")),
    };
    let t0 = run.start_instant();
    let manifest = two::captured_all(run, list.len());
    // Only the client's stop (`captured_all`'s finish) is a normal end: a device lost, a clock unlocked or a stage refused ends the Run on its own, and `judge` reads the end.
    let ended = (!matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} })).then(|| format!("{:?}", manifest.termination.reason));
    let (Some(t0), Some(Json::Array(rows))) = (t0, manifest.section(&usrp(), "ezsdr.radio.uhd.device")) else {
        return inconclusive(format!("the Run ended {:?} before it started receiving", manifest.termination.reason));
    };
    let t0 = t0.ticks_in(t0.domain()).expect("the start instant is on its own domain");
    let timing = section_unchecked(&manifest, "timing").as_array().cloned().unwrap_or_default();
    let devices = (0..list.len())
        .map(|i| {
            let own = ResourceId::parse(&format!("usrp/rx/s{i}")).expect("a stream id");
            let clock = manifest.clocks.sample_clocks.iter().find(|record| record.stream() == Some(&own));
            let step = clock.map_or(1, |clock| clock.root_ticks_per_tick.num().div_ceil(clock.root_ticks_per_tick.den()) as i64);
            let first = clock.and_then(|clock| {
                let artifact = manifest.artifacts.iter().find(|(output, _)| output.as_str() == format!("rec{i}")).and_then(|(_, list)| list.first())?;
                first_block_root_ticks(clock, artifact.continuity.first()?)
            });
            DeviceReading {
                serial: rows[i]["serial"].clone(),
                subdev_spec: rows[i]["subdev_spec"].clone(),
                sources: rows[i]["sources"].clone(),
                rates_checked: rows[i]["rates_checked"].clone(),
                time_check: rows[i]["time_check"].clone(),
                lattice_step: step,
                first_block_root_ticks: first,
                tx_opens: tx_opens(&probes[i]),
                silent_loss: timing.iter().any(|row| row["what"] == "device_lost" && row["device"] == i && row["message"] == SILENCE),
            }
        })
        .collect();
    let reading = Reading { devices, t0, ended };
    (judge(&reading), Some(reading))
}

/// The root tick of a stream's first sample, from the first continuity map of its artifact: the clock's origin plus the map's `first`, read on the stream's own SampleClock. A map on another domain is not
/// that stream's first block, so it gives `None` (UR-34).
pub fn first_block_root_ticks(clock: &SampleClockRecord, map: &ContinuityMap) -> Option<i64> {
    (map.domain == clock.domain).then_some(())?;
    let (num, den) = (clock.root_ticks_per_tick.num() as i128, clock.root_ticks_per_tick.den() as i128);
    Some((clock.origin.ticks_in(clock.root).ok()? as i128 + map.first.ticks_in(map.domain).ok()? as i128 * num / den) as i64)
}
