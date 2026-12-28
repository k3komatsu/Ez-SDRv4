//! The rigs of the N = 2 end-to-end tests (8b-4c): two fakes on one manual clock that write one shared order of the calls the chain's rule is about and mark every receive sample with
//! the device it came from, a Spec that receives one stream per entry and one recorder per stream, and the wait for all their captures.

#![allow(dead_code, unused_imports, clippy::unused_unit)]

use std::sync::{Arc, Mutex};
use std::time::Duration as Wall;

use ezsdr_kernel::module_api::Fidelity;
use ezsdr_radio_uhd::{Applied, Bundle, Device, DeviceError, Dir, FakeConfig, FakeDevice, HostClock, Iq, RxRecv, Settings, TxReport};
use serde_json::{Value as Json, json};

use super::{Manifest, Run, after, kind, ms};

/// Forwards `Device` methods to `self.inner`.
macro_rules! forward {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        $(fn $name(&self, $($arg: $ty),*) -> $ret { self.inner.$name($($arg),*) })*
    };
}
pub(crate) use forward;

/// Every `set_time_next_pps` as `(device, ticks, the manual clock's instant before the call, the instant after it)`.
pub type Arms = Arc<Mutex<Vec<(usize, i64, Wall, Wall)>>>;

/// A fake that notes `<index> <call>` in `order` for the calls whose order across devices a test reads (`set_sources`, `set_time_next_pps`, `rx_open`, `rx_start`) and adds the code `MARK * (index + 1)`
/// to the imaginary part of every receive sample, so that a capture says which device served it.
struct Tagged {
    inner: Arc<FakeDevice>,
    index: usize,
    order: Arc<Mutex<Vec<String>>>,
    arms: Arms,
}

impl Tagged {
    fn note(&self, call: String) {
        self.order.lock().unwrap().push(format!("{} {call}", self.index));
    }
}

/// The code a device adds to the imaginary part of its receive samples, times its index plus one: the ramp the fake serves has a zero imaginary part.
pub const MARK: i16 = 1_000;

/// The device a sample came from, read from its imaginary part (the cf32 view of the marked code).
pub fn device_of(sample: (f32, f32)) -> usize {
    (sample.1 / ezsdr_radio_uhd::cf32_from_iq([MARK, 0])[0]).round() as usize - 1
}

impl Device for Tagged {
    forward! {
        describe() -> Json;
        fidelity() -> Fidelity;
        master_clock_rate() -> u64;
        channels(dir: Dir) -> Result<usize, DeviceError>;
        front_end(dir: Dir, chan: usize) -> Result<String, DeviceError>;
        serial() -> Result<String, DeviceError>;
        set_subdev_spec(dir: Dir, markup: &str) -> Result<(), DeviceError>;
        rates(dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError>;
        set_time_now(ticks: i64) -> Result<(), DeviceError>;
        time_now() -> Result<i64, DeviceError>;
        time_last_pps() -> Result<i64, DeviceError>;
        ref_locked() -> Result<Option<bool>, DeviceError>;
        lo_locked(dir: Dir, chan: usize) -> Result<Option<bool>, DeviceError>;
        apply(dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError>;
        rx_packet_samples(stream: usize) -> usize;
        rx_stop(stream: usize) -> Result<(), DeviceError>;
        tx_open(stream: usize, channels: &[usize]) -> Result<(), DeviceError>;
        tx_send(stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: Wall) -> Result<usize, DeviceError>;
        tx_async(stream: usize, timeout: Wall) -> Result<Option<TxReport>, DeviceError>;
        rx_close(stream: usize) -> ();
        tx_close(stream: usize) -> ();
        close_streams() -> ();
        host() -> HostClock;
        mark_lost() -> ();
        raise_thread_priority() -> Result<(), DeviceError>;
    }

    fn set_sources(&self, clock: &str, time: &str) -> Result<(), DeviceError> {
        self.note("set_sources".to_owned());
        self.inner.set_sources(clock, time)
    }

    fn set_time_next_pps(&self, ticks: i64) -> Result<(), DeviceError> {
        self.note("set_time_next_pps".to_owned());
        let before = self.inner.host().now();
        let result = self.inner.set_time_next_pps(ticks);
        self.arms.lock().unwrap().push((self.index, ticks, before, self.inner.host().now()));
        result
    }

    fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.note(format!("rx_open {stream}"));
        self.inner.rx_open(stream, channels)
    }

    fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
        self.note(format!("rx_start {stream}"));
        self.inner.rx_start(stream, at)
    }

    fn rx_recv(&self, stream: usize, n: usize, timeout: Wall, one_packet: bool) -> RxRecv {
        let mut got = self.inner.rx_recv(stream, n, timeout, one_packet);
        if let RxRecv::Samples { samples, .. } = &mut got {
            samples.iter_mut().flatten().for_each(|sample| sample[1] += MARK * (self.index + 1) as i16);
        }
        got
    }
}

/// The fakes of a bundle of `configs` on one manual clock, the `Bundle` of them, and `order`: the calls of every device the rig notes, in the order they were made (the clock is manual, so no
/// two devices' calls are told apart by time, and one lock orders them).
pub struct Rig {
    pub fakes: Vec<Arc<FakeDevice>>,
    pub bundle: Arc<Bundle>,
    pub order: Arc<Mutex<Vec<String>>>,
    /// Every `set_time_next_pps` as `(device, ticks, the manual clock's instant before the call, the instant after it)`, in call order: the fake's own instant lies between them.
    pub arms: Arms,
}

impl Rig {
    /// The noted calls of device `i`, in order, without its index.
    pub fn of(&self, i: usize) -> Vec<String> {
        let own = format!("{i} ");
        self.order.lock().unwrap().iter().filter_map(|call| call.strip_prefix(&own).map(str::to_owned)).collect()
    }

    /// Every noted call, with its device's index first, in the order they were made.
    pub fn all(&self) -> Vec<String> {
        self.order.lock().unwrap().clone()
    }
}

pub fn two_fakes(configs: Vec<FakeConfig>) -> Rig {
    let host = HostClock::manual();
    let order = Arc::new(Mutex::new(Vec::new()));
    let arms = Arc::new(Mutex::new(Vec::new()));
    let fakes: Vec<Arc<FakeDevice>> = configs.into_iter().map(|config| Arc::new(FakeDevice::on_clock(config, host.clone()))).collect();
    let leaves: Vec<Arc<dyn Device>> =
        fakes.iter().enumerate().map(|(index, inner)| Arc::new(Tagged { inner: inner.clone(), index, order: order.clone(), arms: arms.clone() }) as Arc<dyn Device>).collect();
    Rig { fakes, bundle: Arc::new(Bundle::new(leaves).expect("fakes on one clock form a Bundle")), order, arms }
}

/// A Spec that receives channel `c<k>` in stream `streams[k]` (`-1`, no stream, is not supported here), each stream at `rates[stream]`, with one recorder `rec<s>` per stream `s`,
/// capturing `capture` samples when given. `profile_with_recorders` gives the Profile its recorders and links.
pub fn receive_spec_n(streams: &[usize], rates: &[f64], frequency: f64, capture: Option<i64>) -> Json {
    let mut requires = json!({});
    for (s, rate) in rates.iter().enumerate() {
        requires[format!("radio.rx.s{s}.sample_rate_hz")] = json!({ "kind": "eq", "value": rate });
    }
    for (c, s) in streams.iter().enumerate() {
        requires[format!("radio.rx.c{c}.stream")] = json!({ "kind": "eq", "value": s });
        requires[format!("radio.rx.c{c}.frequency_hz")] = json!({ "kind": "eq", "value": frequency });
    }
    let outputs: Vec<Json> = (0..rates.len())
        .map(|s| {
            let mut output = json!({
                "id": format!("rec{s}"), "kind": "sink.capture", "params": {},
                "feed": { "port": { "component": "radio", "port": format!("rx{s}") }, "policy": "drop_oldest", "capacity": 64 }
            });
            if let Some(n) = capture {
                output["params"]["sink.capture_samples"] = json!(n);
            }
            output
        })
        .collect();
    json!({
        "version": 1,
        "requirements": { "vocabularies": [{ "id": "radio", "major": 2 }, { "id": "sink", "major": 1 }] },
        "resources": { "radio": { "kind": "radio.device", "requires": requires } },
        "outputs": outputs
    })
}

/// `profile` (made with `session = false`) with its recorder `rec` replaced by `rec0` … `rec<n-1>`, each fed by the radio's port `rx<s>` through its own Link.
pub fn profile_with_recorders(mut profile: Json, n: usize) -> Json {
    let recorder = profile["bindings"].as_object_mut().unwrap().remove("rec").expect("the profile's recorder");
    let link = profile["placements"]["links"][0].clone();
    profile["placements"]["links"] = json!([]);
    for s in 0..n {
        profile["bindings"][format!("rec{s}")] = recorder.clone();
        let mut own = link.clone();
        own["from"]["port"] = json!(format!("rx{s}"));
        own["to"]["component"] = json!(format!("rec{s}"));
        profile["placements"]["links"].as_array_mut().unwrap().push(own);
    }
    profile
}

/// Runs a Spec until `n` captures are written, then finishes it.
pub fn captured_all(mut run: Run, n: usize) -> Manifest {
    let horizon = after(&run, ms(10_000));
    let mut from = 0;
    for _ in 0..n {
        match run.wait_for(&[kind("sink.CAPTURE_WRITTEN")], from, horizon) {
            Ok(Some(at)) => from = at + 1,
            _ => break,
        }
    }
    run.finish()
}
