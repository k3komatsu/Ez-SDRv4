//! `Bundle`: the devices one radio drives, behind the one [`Device`] the Provider, the Authority and `Core` call (UR-2). Each leaf is one device of the binding's `args`, in `args`
//! order; a radio of one device is a `Bundle` of one leaf and goes through the same code (design 8b §3.1).
//!
//! Instance channel `c` of a direction is the layout's position `c` once `set_channel_map` has given the direction its map: the position's device, and the device's local channel is the
//! position's rank among that device's positions of that direction; until then it is the `c`-th channel of the leaves' channels laid end to end, leaf 0's first. The leaves' channel counts are read once, when the `Bundle` is
//! built, and again for a direction after a `set_subdev_spec` of it: a call never reads them from a leaf first, so a leaf that is gone answers its own call. A stream lives on one leaf (D-3): the `Bundle` remembers which in a table per direction, passes the stream id to the leaf unchanged, and does not
//! hold the table across a leaf call. An error a leaf returns, and every `RxRecv::Failed` from one, carries that leaf's index in [`DeviceError::device`]; the `Bundle`'s own refusals carry none.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ezsdr_kernel::module_api::Fidelity;

use crate::device::{Applied, Device, DeviceError, Dir, Iq, RxRecv, Settings, TxReport};
use crate::host::HostClock;
use crate::set_time::TimeCheck;

/// The devices of one radio (UR-2).
pub struct Bundle {
    leaves: Vec<Arc<dyn Device>>,
    /// Each leaf's channel count per direction (`Dir as usize`), as read at construction and after the last `set_subdev_spec` of that direction.
    counts: Mutex<Vec<[usize; 2]>>,
    /// Each direction's channel map (`Dir as usize`): the device of each layout position; `None` until `set_channel_map`, which makes the leaves' channels lie end to end.
    map: Mutex<[Option<Vec<usize>>; 2]>,
    /// Each direction's open streams and the leaf each lives on: the one place a stream's leaf is kept.
    streams: [Mutex<BTreeMap<usize, usize>>; 2],
    /// Whether every leaf has been marked lost: the marking is made once, by the first `lost: true` answer or by `mark_lost`.
    marked: AtomicBool,
    /// How the last Authority construction on this `Bundle` set the devices' time: the one record the Manifest's `time_check` rows and a hardware test's verdict are read from (UR-30).
    time: Mutex<TimeSetting>,
}

/// The outcome of the last `DeviceAuthority::new` on a `Bundle` as far as the devices' time goes (UR-7, UR-30): cleared when a construction begins and written by it, so that a
/// refusal or an earlier Authority on the same `Bundle` never leaves the record of a procedure that did not set this time.
#[derive(Clone, Debug, PartialEq)]
pub enum TimeSetting {
    /// No construction has finished its time setting: none was made, one is running, or it ended on a device call that failed, a source that did not lock, a list of the wrong length, or
    /// an Authority that failed after the procedure passed (its first time read, say).
    Unset,
    /// Set at once with `set_time_now(0)`: no check was made.
    AtOnce,
    /// Set at one PPS edge, and the Authority was built.
    Passed(TimeCheck),
    /// The one-edge procedure refused after its attempts; the refusal's text is the same whatever `unjudged` is.
    Refused {
        /// Every attempt was void (a bracket too wide, a read too late), so that nothing was shown either way.
        unjudged: bool,
    },
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `error` as the leaf `handle` returned it.
fn stamped(handle: usize, error: DeviceError) -> DeviceError {
    DeviceError { device: Some(handle), ..error }
}

impl Bundle {
    /// `result` as leaf `handle` returned it: an error carries the leaf's index, and a `lost: true` one marks every leaf lost (UR-2, UR-29), the one place it is done, so no call needs to remember.
    fn stamp<T>(&self, handle: usize, result: Result<T, DeviceError>) -> Result<T, DeviceError> {
        result.map_err(|error| self.stamp_error(handle, error))
    }

    fn stamp_error(&self, handle: usize, error: DeviceError) -> DeviceError {
        if error.lost {
            self.mark_lost();
        }
        stamped(handle, error)
    }

    /// The leaves in `args` order. At least one, all running one master clock rate and reading one host clock (UR-2); a mismatch is refused, so a `Bundle` of one is never refused.
    pub fn new(leaves: Vec<Arc<dyn Device>>) -> Result<Bundle, DeviceError> {
        let Some(first) = leaves.first() else {
            return Err(DeviceError::failed("UR-2: a Bundle holds at least one device"));
        };
        for (i, leaf) in leaves.iter().enumerate().skip(1) {
            let (a, b) = (first.master_clock_rate(), leaf.master_clock_rate());
            if a != b {
                return Err(DeviceError::failed(format!("UR-2: the devices run different master clock rates: device 0 at {a} Hz, device {i} at {b} Hz")));
            }
            if !first.host().same_clock(&leaf.host()) {
                return Err(DeviceError::failed(format!("UR-2: device 0 and device {i} read different host clocks")));
            }
        }
        // A failed read refuses the construction with that leaf's error, named by its index: a count of 0 is never made up (UR-2). A loss marks every leaf before the leaves are dropped (UR-29).
        let counts = leaves
            .iter()
            .enumerate()
            .map(|(i, leaf)| Ok([leaf.channels(Dir::Rx).map_err(|e| stamped(i, e))?, leaf.channels(Dir::Tx).map_err(|e| stamped(i, e))?]))
            .collect::<Result<Vec<_>, DeviceError>>();
        let counts = counts.inspect_err(|error| {
            if error.lost {
                leaves.iter().for_each(|leaf| leaf.mark_lost());
            }
        })?;
        Ok(Bundle {
            leaves,
            counts: Mutex::new(counts),
            map: Mutex::new([None, None]),
            streams: [Mutex::new(BTreeMap::new()), Mutex::new(BTreeMap::new())],
            marked: AtomicBool::new(false),
            time: Mutex::new(TimeSetting::Unset),
        })
    }

    /// A `Bundle` of one device (UR-4); panics if the device's channel count cannot be read, so only fakes and tests call it: the server builds with `new` and refuses.
    pub fn one(leaf: Arc<dyn Device>) -> Arc<Bundle> {
        Arc::new(Bundle::new(vec![leaf]).expect("a Bundle of one leaf agrees with itself"))
    }

    /// Device `i`'s motherboard serial (UR-2): the per-device read a hardware test tells two addresses of one device by.
    pub fn serial_of(&self, i: usize) -> Result<String, DeviceError> {
        self.stamp(i, self.leaves[i].serial())
    }

    /// Whether device `i`'s reference is locked; the per-device read the clock check makes and names the device by (UR-27).
    pub fn ref_locked_of(&self, i: usize) -> Result<Option<bool>, DeviceError> {
        self.stamp(i, self.leaves[i].ref_locked())
    }

    /// The device stream `stream` of `dir` was opened on, while it is open (the Provider names a stream's device by it, UR-29).
    pub fn stream_device(&self, dir: Dir, stream: usize) -> Option<usize> {
        lock(&self.streams[dir as usize]).get(&stream).copied()
    }

    /// Every stream of `dir` that is open on the `Bundle`, in stream order.
    pub fn open_streams(&self, dir: Dir) -> Vec<usize> {
        lock(&self.streams[dir as usize]).keys().copied().collect()
    }

    /// Replaces the record of how the time was set: the Authority clears it (`Unset`) when it begins, the one-edge procedure writes `Refused` when it refuses, and the Authority writes
    /// `AtOnce` or `Passed` once it is built.
    pub(crate) fn set_time_setting(&self, setting: TimeSetting) {
        *lock(&self.time) = setting;
    }

    /// How the last Authority construction set the time (UR-30).
    pub fn time_setting(&self) -> TimeSetting {
        lock(&self.time).clone()
    }

    /// How the time was set at one PPS edge, `None` when it was not (UR-30).
    pub(crate) fn time_check(&self) -> Option<TimeCheck> {
        match self.time_setting() {
            TimeSetting::Passed(check) => Some(check),
            _ => None,
        }
    }

    /// The `time_check` row of each device (UR-30), `None` when the time was not set at one PPS edge: what a hardware test prints from the `Bundle` of an Authority it built itself.
    pub fn time_check_rows(&self) -> Option<Vec<serde_json::Value>> {
        let check = self.time_check()?;
        Some((0..self.len()).map(|i| check.row(i)).collect())
    }

    /// The number of devices (UR-2).
    pub fn len(&self) -> usize {
        self.leaves.len()
    }

    /// Whether the `Bundle` holds no device: never, `new` refuses an empty list (UR-2).
    pub fn is_empty(&self) -> bool {
        self.leaves.is_empty()
    }

    /// Sets device `i`'s reference sources (UR-2, UR-7).
    pub fn set_sources_of(&self, i: usize, clock: &str, time: &str) -> Result<(), DeviceError> {
        self.stamp(i, self.leaves[i].set_sources(clock, time))
    }

    /// Sets device `i`'s subdev spec of `dir` and re-reads its channel count (UR-2). A failed read is the error, and the old count stays: a failure is never cached as "no channel".
    pub fn set_subdev_spec_of(&self, i: usize, dir: Dir, markup: &str) -> Result<(), DeviceError> {
        self.stamp(i, self.leaves[i].set_subdev_spec(dir, markup))?;
        let count = self.stamp(i, self.leaves[i].channels(dir))?;
        lock(&self.counts)[i][dir as usize] = count;
        Ok(())
    }

    /// Sets device `i`'s time to `ticks` at once (UR-2, UR-7).
    pub fn set_time_now_of(&self, i: usize, ticks: i64) -> Result<(), DeviceError> {
        self.stamp(i, self.leaves[i].set_time_now(ticks))
    }

    /// Device `i`'s time in ticks (UR-2, UR-7).
    pub fn time_now_of(&self, i: usize) -> Result<i64, DeviceError> {
        self.stamp(i, self.leaves[i].time_now())
    }

    /// Device `i`'s time latched at its last PPS edge (UR-2, UR-7).
    pub fn time_last_pps_of(&self, i: usize) -> Result<i64, DeviceError> {
        self.stamp(i, self.leaves[i].time_last_pps())
    }

    /// Arms device `i`'s time `ticks` from its next PPS edge (UR-2, UR-7).
    pub fn set_time_next_pps_of(&self, i: usize, ticks: i64) -> Result<(), DeviceError> {
        self.stamp(i, self.leaves[i].set_time_next_pps(ticks))
    }

    /// The only device, for a method that has one answer per device: with several leaves the caller must name a device, so it is an error rather than a silent device 0 (UR-2). The singular trait calls that have an indexed twin are that twin on this device, so the two cannot route differently.
    fn only(&self, call: &str) -> Result<usize, DeviceError> {
        match self.leaves.len() {
            1 => Ok(0),
            n => Err(DeviceError::failed(format!("UR-2: {call} on a Bundle of {n} devices needs a device to ask"))),
        }
    }

    /// Gives `dir` its channel map: `devices[c]` is the device of layout position `c`, and a device's channels are numbered in the order of its positions (UR-2). A position naming a device the
    /// `Bundle` does not hold has no channel.
    pub fn set_channel_map(&self, dir: Dir, devices: Vec<usize>) {
        lock(&self.map)[dir as usize] = Some(devices);
    }

    /// The device of instance channel `chan` of `dir`, `None` when there is no such channel (UR-2).
    pub fn channel_device(&self, dir: Dir, chan: usize) -> Option<usize> {
        self.channel(dir, chan).ok().map(|(leaf, _)| leaf)
    }

    /// Instance channel `chan` of `dir` as (leaf, that leaf's channel).
    fn channel(&self, dir: Dir, chan: usize) -> Result<(usize, usize), DeviceError> {
        let no_channel = || DeviceError::failed(format!("UR-2: no {} channel {chan} on these devices", dir.name()));
        if let Some(map) = &lock(&self.map)[dir as usize] {
            let leaf = *map.get(chan).filter(|leaf| **leaf < self.leaves.len()).ok_or_else(no_channel)?;
            return Ok((leaf, map[..chan].iter().filter(|other| **other == leaf).count()));
        }
        let mut base = 0;
        for (i, counts) in lock(&self.counts).iter().enumerate() {
            let n = counts[dir as usize];
            if chan < base + n {
                return Ok((i, chan - base));
            }
            base += n;
        }
        Err(no_channel())
    }

    /// The leaf a call on `stream` of `dir` goes to: the one it was opened on, else the only leaf, whose own answer for a stream it has no streamer for is UR-33's (a wait and
    /// nothing, never a refusal that would add a row to a Run's record at N = 1).
    fn leaf_of(&self, dir: Dir, stream: usize) -> Option<usize> {
        self.stream_device(dir, stream).or_else(|| (self.leaves.len() == 1).then_some(0))
    }

    fn stream_leaf(&self, dir: Dir, stream: usize) -> Result<usize, DeviceError> {
        self.leaf_of(dir, stream).ok_or_else(|| DeviceError::failed(format!("UR-2: {} stream {stream} is not open on any device", dir.name())))
    }

    /// Opens `stream` on the one leaf all of `channels` are on (D-3), and remembers the leaf.
    fn open(&self, dir: Dir, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        let call = |leaf: &Arc<dyn Device>, local: &[usize]| match dir {
            Dir::Rx => leaf.rx_open(stream, local),
            Dir::Tx => leaf.tx_open(stream, local),
        };
        let mapped = channels.iter().map(|chan| self.channel(dir, *chan)).collect::<Result<Vec<_>, _>>()?;
        let leaf = mapped.first().map_or(0, |(leaf, _)| *leaf);
        if mapped.iter().any(|(other, _)| *other != leaf) {
            return Err(DeviceError::failed(format!("UR-2: {} stream {stream} spans devices: a stream lives on one device", dir.name())));
        }
        let local: Vec<usize> = mapped.iter().map(|(_, local)| *local).collect();
        self.stamp(leaf, call(&self.leaves[leaf], &local))?;
        lock(&self.streams[dir as usize]).insert(stream, leaf);
        Ok(())
    }

    /// Frees `stream` on its leaf, when it is open on one (UR-33: a no-op otherwise).
    fn close(&self, dir: Dir, stream: usize) {
        let known = lock(&self.streams[dir as usize]).remove(&stream);
        if let Some(leaf) = known.or_else(|| (self.leaves.len() == 1).then_some(0)) {
            match dir {
                Dir::Rx => self.leaves[leaf].rx_close(stream),
                Dir::Tx => self.leaves[leaf].tx_close(stream),
            }
        }
    }
}

impl Device for Bundle {
    /// The leaves' `describe()`s, a list in `args` order.
    fn describe(&self) -> serde_json::Value {
        serde_json::Value::Array(self.leaves.iter().map(|leaf| leaf.describe()).collect())
    }

    /// The weakest of the leaves' (RS-41).
    fn fidelity(&self) -> Fidelity {
        Fidelity::weakest(&self.leaves.iter().map(|leaf| leaf.fidelity()).collect::<Vec<_>>())
    }

    fn master_clock_rate(&self) -> u64 {
        self.leaves[0].master_clock_rate()
    }

    /// The instance's channels of `dir`: the layout's positions once the direction has a map, else the leaves' laid end to end.
    fn channels(&self, dir: Dir) -> Result<usize, DeviceError> {
        if let Some(map) = &lock(&self.map)[dir as usize] {
            return Ok(map.len());
        }
        Ok(lock(&self.counts).iter().map(|counts| counts[dir as usize]).sum())
    }

    fn front_end(&self, dir: Dir, chan: usize) -> Result<String, DeviceError> {
        let (leaf, local) = self.channel(dir, chan)?;
        self.stamp(leaf, self.leaves[leaf].front_end(dir, local))
    }

    fn serial(&self) -> Result<String, DeviceError> {
        let i = self.only("serial")?;
        self.stamp(i, self.leaves[i].serial())
    }

    fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), DeviceError> {
        self.set_subdev_spec_of(self.only("set_subdev_spec")?, dir, markup)
    }

    fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError> {
        let (leaf, local) = self.channel(dir, chan)?;
        self.stamp(leaf, self.leaves[leaf].rates(dir, local))
    }

    fn set_sources(&self, clock: &str, time: &str) -> Result<(), DeviceError> {
        self.set_sources_of(self.only("set_sources")?, clock, time)
    }

    fn set_time_now(&self, ticks: i64) -> Result<(), DeviceError> {
        self.set_time_now_of(self.only("set_time_now")?, ticks)
    }

    /// Device 0's time (UR-2).
    fn time_now(&self) -> Result<i64, DeviceError> {
        self.time_now_of(0)
    }

    fn time_last_pps(&self) -> Result<i64, DeviceError> {
        self.time_last_pps_of(self.only("time_last_pps")?)
    }

    fn set_time_next_pps(&self, ticks: i64) -> Result<(), DeviceError> {
        self.set_time_next_pps_of(self.only("set_time_next_pps")?, ticks)
    }

    /// The AND of the leaves' sensors: the first error, else `Some(false)` if any is unlocked, `Some(true)` if any is locked, `None` when none has a sensor (UR-2).
    fn ref_locked(&self) -> Result<Option<bool>, DeviceError> {
        let mut all = None;
        for i in 0..self.leaves.len() {
            all = match (all, self.ref_locked_of(i)?) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (None, one) | (one, None) => one,
                (Some(true), Some(true)) => Some(true),
            };
        }
        Ok(all)
    }

    fn apply(&self, dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError> {
        let (leaf, local) = self.channel(dir, chan)?;
        self.stamp(leaf, self.leaves[leaf].apply(dir, local, s))
    }

    fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.open(Dir::Rx, stream, channels)
    }

    fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
        let leaf = self.stream_leaf(Dir::Rx, stream)?;
        self.stamp(leaf, self.leaves[leaf].rx_start(stream, at))
    }

    fn rx_packet_samples(&self, stream: usize) -> usize {
        self.leaf_of(Dir::Rx, stream).map_or(0, |leaf| self.leaves[leaf].rx_packet_samples(stream))
    }

    fn rx_stop(&self, stream: usize) -> Result<(), DeviceError> {
        let leaf = self.stream_leaf(Dir::Rx, stream)?;
        self.stamp(leaf, self.leaves[leaf].rx_stop(stream))
    }

    fn rx_recv(&self, stream: usize, n: usize, timeout: Duration, one_packet: bool) -> RxRecv {
        let Ok(leaf) = self.stream_leaf(Dir::Rx, stream) else {
            return RxRecv::Failed(DeviceError::failed(format!("UR-2: rx stream {stream} is not open on any device")));
        };
        match self.leaves[leaf].rx_recv(stream, n, timeout, one_packet) {
            RxRecv::Failed(error) => RxRecv::Failed(self.stamp_error(leaf, error)),
            other => other,
        }
    }

    fn tx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.open(Dir::Tx, stream, channels)
    }

    fn tx_send(&self, stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: Duration) -> Result<usize, DeviceError> {
        let leaf = self.stream_leaf(Dir::Tx, stream)?;
        self.stamp(leaf, self.leaves[leaf].tx_send(stream, samples, at, sob, eob, timeout))
    }

    fn tx_async(&self, stream: usize, timeout: Duration) -> Result<Option<TxReport>, DeviceError> {
        let leaf = self.stream_leaf(Dir::Tx, stream)?;
        self.stamp(leaf, self.leaves[leaf].tx_async(stream, timeout))
    }

    fn rx_close(&self, stream: usize) {
        self.close(Dir::Rx, stream);
    }

    fn tx_close(&self, stream: usize) {
        self.close(Dir::Tx, stream);
    }

    fn close_streams(&self) {
        for leaf in &self.leaves {
            leaf.close_streams();
        }
        for table in &self.streams {
            lock(table).clear();
        }
    }

    /// The leaves' one clock (`new` refused leaves that differ).
    fn host(&self) -> HostClock {
        self.leaves[0].host()
    }

    fn mark_lost(&self) {
        if !self.marked.swap(true, Ordering::AcqRel) {
            for leaf in &self.leaves {
                leaf.mark_lost();
            }
        }
    }

    /// Applies to the calling thread whatever the device, so it is one call, on device 0 (UR-2).
    fn raise_thread_priority(&self) -> Result<(), DeviceError> {
        self.stamp(0, self.leaves[0].raise_thread_priority())
    }
}

/// A leaf that writes down every call the `Bundle` makes on it, for the `Bundle`'s tests (UR-2).
#[cfg(test)]
pub(crate) mod test_leaf {
    use std::collections::VecDeque;

    use serde_json::json;

    use super::*;

    /// The clock's reading and the line of every call, for the leaves that share one.
    pub(crate) type TimedLog = Arc<Mutex<Vec<(Duration, String)>>>;

    /// One leaf of a test `Bundle`: every `Device` method appends one line `"<method> <args>"` to
    /// its log, and a test can script the answers it needs (`fail_next`, `script_rx_recv`,
    /// `set_ref_locked`, `set_now`).
    pub(crate) struct RecSpy {
        name: String,
        host: HostClock,
        mcr: u64,
        fidelity: Fidelity,
        channels: Mutex<[usize; 2]>,
        /// How many times the `Bundle` asked for the channel count (not in `log`: it is the map's read, not a call a test follows).
        channel_reads: std::sync::atomic::AtomicUsize,
        now: Mutex<i64>,
        ref_locked: Mutex<Result<Option<bool>, DeviceError>>,
        scripted: Mutex<VecDeque<RxRecv>>,
        /// The next call of each named method answers with its error, once.
        failures: Mutex<Vec<(&'static str, DeviceError)>>,
        log: Mutex<Vec<String>>,
        /// A log several leaves write to, each line prefixed with the leaf's name: the order of calls across leaves.
        shared: Mutex<Option<Arc<Mutex<Vec<String>>>>>,
        /// A log several leaves write to, each entry the clock's reading, the leaf's name and the line: when each call was made.
        timed: Mutex<Option<TimedLog>>,
    }

    impl RecSpy {
        pub(crate) fn new(name: &str, host: HostClock, mcr: u64, fidelity: Fidelity, rx_channels: usize, tx_channels: usize) -> Arc<RecSpy> {
            Arc::new(RecSpy {
                name: name.to_owned(),
                host,
                mcr,
                fidelity,
                channels: Mutex::new([rx_channels, tx_channels]),
                channel_reads: std::sync::atomic::AtomicUsize::new(0),
                now: Mutex::new(0),
                ref_locked: Mutex::new(Ok(Some(true))),
                scripted: Mutex::new(VecDeque::new()),
                failures: Mutex::new(Vec::new()),
                log: Mutex::new(Vec::new()),
                shared: Mutex::new(None),
                timed: Mutex::new(None),
            })
        }

        /// Every line the leaf wrote, in call order.
        pub(crate) fn log(&self) -> Vec<String> {
            lock(&self.log).clone()
        }

        /// The count `channels` answers from now on, as a device that changed its subdev spec (or lost its link and answers 0) would.
        pub(crate) fn set_channels(&self, dir: Dir, n: usize) {
            lock(&self.channels)[dir as usize] = n;
        }

        pub(crate) fn channel_reads(&self) -> usize {
            self.channel_reads.load(std::sync::atomic::Ordering::SeqCst)
        }

        pub(crate) fn clear(&self) {
            lock(&self.log).clear();
        }

        /// `time_now`'s answer, and `time_last_pps`'s base.
        pub(crate) fn set_now(&self, now: i64) {
            *lock(&self.now) = now;
        }

        pub(crate) fn set_ref_locked(&self, value: Result<Option<bool>, DeviceError>) {
            *lock(&self.ref_locked) = value;
        }

        /// Queues one `rx_recv` answer, which a failure's answer is taken ahead of.
        pub(crate) fn script_rx_recv(&self, value: RxRecv) {
            lock(&self.scripted).push_back(value);
        }

        /// The next call of `method` answers with `error`, once; `method` is the trait's name.
        pub(crate) fn fail_next(&self, method: &'static str, error: DeviceError) {
            lock(&self.failures).push((method, error));
        }

        /// From now on every line this leaf logs is also pushed, as `"<name> <line>"`, to `log`.
        pub(crate) fn share_log(&self, log: Arc<Mutex<Vec<String>>>) {
            *lock(&self.shared) = Some(log);
        }

        /// From now on every line this leaf logs is also pushed, with the clock's reading and the leaf's name, to `log`.
        pub(crate) fn share_timed_log(&self, log: TimedLog) {
            *lock(&self.timed) = Some(log);
        }

        fn record(&self, line: String) {
            if let Some(timed) = lock(&self.timed).as_ref() {
                lock(timed).push((self.host.now(), format!("{} {line}", self.name)));
            }
            if let Some(shared) = lock(&self.shared).as_ref() {
                lock(shared).push(format!("{} {line}", self.name));
            }
            lock(&self.log).push(line);
        }

        /// Records the call and takes the test's error for it, if it scripted one.
        fn call(&self, method: &'static str, line: String) -> Option<DeviceError> {
            self.record(line);
            let mut failures = lock(&self.failures);
            let at = failures.iter().position(|(one, _)| *one == method)?;
            Some(failures.remove(at).1)
        }

        fn result(&self, method: &'static str, line: String) -> Result<(), DeviceError> {
            match self.call(method, line) {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }
    }

    impl Device for RecSpy {
        fn describe(&self) -> serde_json::Value {
            self.record("describe".to_owned());
            json!({ "leaf": self.name })
        }

        fn fidelity(&self) -> Fidelity {
            self.record("fidelity".to_owned());
            self.fidelity
        }

        fn master_clock_rate(&self) -> u64 {
            self.record("master_clock_rate".to_owned());
            self.mcr
        }

        fn channels(&self, dir: Dir) -> Result<usize, DeviceError> {
            self.channel_reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut failures = lock(&self.failures);
            if let Some(at) = failures.iter().position(|(one, _)| *one == "channels") {
                return Err(failures.remove(at).1);
            }
            Ok(lock(&self.channels)[dir as usize])
        }

        fn front_end(&self, dir: Dir, chan: usize) -> Result<String, DeviceError> {
            match self.call("front_end", format!("front_end {dir:?} {chan}")) {
                Some(error) => Err(error),
                None => Ok(format!("{} {dir:?} {chan}", self.name)),
            }
        }

        fn serial(&self) -> Result<String, DeviceError> {
            match self.call("serial", "serial".to_owned()) {
                Some(error) => Err(error),
                None => Ok(self.name.clone()),
            }
        }

        fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), DeviceError> {
            self.result("set_subdev_spec", format!("set_subdev_spec {dir:?} {markup:?}"))
        }

        fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError> {
            match self.call("rates", format!("rates {dir:?} {chan}")) {
                Some(error) => Err(error),
                None => Ok(vec![(1.0, 2.0, 3.0)]),
            }
        }

        fn set_sources(&self, clock: &str, time: &str) -> Result<(), DeviceError> {
            self.result("set_sources", format!("set_sources {clock:?} {time:?}"))
        }

        fn set_time_now(&self, ticks: i64) -> Result<(), DeviceError> {
            self.result("set_time_now", format!("set_time_now {ticks}"))
        }

        fn time_now(&self) -> Result<i64, DeviceError> {
            match self.call("time_now", "time_now".to_owned()) {
                Some(error) => Err(error),
                None => Ok(*lock(&self.now)),
            }
        }

        fn time_last_pps(&self) -> Result<i64, DeviceError> {
            match self.call("time_last_pps", "time_last_pps".to_owned()) {
                Some(error) => Err(error),
                None => Ok(*lock(&self.now) + 7),
            }
        }

        fn set_time_next_pps(&self, ticks: i64) -> Result<(), DeviceError> {
            self.result("set_time_next_pps", format!("set_time_next_pps {ticks}"))
        }

        fn ref_locked(&self) -> Result<Option<bool>, DeviceError> {
            match self.call("ref_locked", "ref_locked".to_owned()) {
                Some(error) => Err(error),
                None => lock(&self.ref_locked).clone(),
            }
        }

        fn apply(&self, dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError> {
            match self.call("apply", format!("apply {dir:?} {chan} {s:?}")) {
                Some(error) => Err(error),
                None => Ok(Applied { rate: 1.0, freq: 2.0, gain: 3.0, antenna: None }),
            }
        }

        fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
            self.result("rx_open", format!("rx_open {stream} {channels:?}"))
        }

        fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
            self.result("rx_start", format!("rx_start {stream} {at}"))
        }

        fn rx_packet_samples(&self, stream: usize) -> usize {
            self.record(format!("rx_packet_samples {stream}"));
            11
        }

        fn rx_stop(&self, stream: usize) -> Result<(), DeviceError> {
            self.result("rx_stop", format!("rx_stop {stream}"))
        }

        fn rx_recv(&self, stream: usize, n: usize, timeout: Duration, one_packet: bool) -> RxRecv {
            let line = format!("rx_recv {stream} {n} {timeout:?} {one_packet}");
            if let Some(error) = self.call("rx_recv", line) {
                return RxRecv::Failed(error);
            }
            lock(&self.scripted).pop_front().unwrap_or(RxRecv::Timeout)
        }

        fn tx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
            self.result("tx_open", format!("tx_open {stream} {channels:?}"))
        }

        fn tx_send(&self, stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: Duration) -> Result<usize, DeviceError> {
            let lens: Vec<usize> = samples.iter().map(|slice| slice.len()).collect();
            let line = format!("tx_send {stream} {lens:?} at={at:?} sob={sob} eob={eob} timeout={timeout:?}");
            match self.call("tx_send", line) {
                Some(error) => Err(error),
                None => Ok(lens.first().copied().unwrap_or(0)),
            }
        }

        fn tx_async(&self, stream: usize, timeout: Duration) -> Result<Option<TxReport>, DeviceError> {
            match self.call("tx_async", format!("tx_async {stream} {timeout:?}")) {
                Some(error) => Err(error),
                None => Ok(None),
            }
        }

        fn rx_close(&self, stream: usize) {
            self.record(format!("rx_close {stream}"));
        }

        fn tx_close(&self, stream: usize) {
            self.record(format!("tx_close {stream}"));
        }

        fn close_streams(&self) {
            self.record("close_streams".to_owned());
        }

        fn host(&self) -> HostClock {
            self.record("host".to_owned());
            self.host.clone()
        }

        fn mark_lost(&self) {
            self.record("mark_lost".to_owned());
        }

        fn raise_thread_priority(&self) -> Result<(), DeviceError> {
            self.result("raise_thread_priority", "raise_thread_priority".to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use ezsdr_kernel::module_api::{CoercionFidelity, EnvelopeFidelity, RfFidelity, TransportFidelity};

    use super::test_leaf::RecSpy;
    use super::*;

    /// Values that differ in every aspect, so a wrong aspect in an aggregate shows.
    fn fidelity() -> Fidelity {
        Fidelity {
            timing: EnvelopeFidelity::Envelope,
            continuity: EnvelopeFidelity::HardwareQuirk,
            coercion: CoercionFidelity::Grid,
            rf: RfFidelity::ImpairmentModel,
            transport: TransportFidelity::Model,
        }
    }

    /// A one-leaf bundle whose log is empty after construction: `Bundle::one` reads the channel counts and calls nothing else.
    fn solo(name: &str) -> (Arc<RecSpy>, Arc<Bundle>, HostClock) {
        let clock = HostClock::manual();
        let spy = RecSpy::new(name, clock.clone(), 200_000_000, fidelity(), 1, 2);
        let bundle = Bundle::one(spy.clone());
        (spy, bundle, clock)
    }

    /// Exactly one line, the expected one: a call dropped, doubled or given another argument fails.
    fn only(spy: &Arc<RecSpy>, line: &str) {
        assert_eq!(spy.log(), vec![line.to_owned()], "exactly one call with these arguments");
    }

    fn quiet(spy: &Arc<RecSpy>) {
        assert!(spy.log().is_empty(), "no call on this leaf: {:?}", spy.log());
    }

    /// The logs a method that maps an instance channel leaves: the call on its leaf and nothing on the other (the map is read from the counts the `Bundle` holds).
    fn routing(a: &Arc<RecSpy>, b: &Arc<RecSpy>, line: &str, leaf: usize) {
        open_routing(a, b, line, Some(leaf));
    }

    /// The logs an open leaves: `line` on `leaf` when there is one, nothing on the other.
    fn open_routing(a: &Arc<RecSpy>, b: &Arc<RecSpy>, line: &str, leaf: Option<usize>) {
        let expected = |own: bool| if own { vec![line.to_owned()] } else { Vec::new() };
        assert_eq!(a.log(), expected(leaf == Some(0)), "leaf 0");
        assert_eq!(b.log(), expected(leaf == Some(1)), "leaf 1");
    }

    #[test]
    fn bundle_of_one_forwards_every_trait_method_to_handle_0() {
        let (spy, bundle, clock) = solo("a");
        assert!(spy.log().is_empty(), "`Bundle::one` makes no call on its leaf: {:?}", spy.log());

        assert_eq!(bundle.describe(), serde_json::json!([{ "leaf": "a" }]));
        only(&spy, "describe");

        spy.clear();
        assert_eq!(bundle.fidelity(), fidelity());
        only(&spy, "fidelity");

        spy.clear();
        assert_eq!(bundle.master_clock_rate(), 200_000_000);
        only(&spy, "master_clock_rate");

        spy.clear();
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 1);
        assert_eq!(bundle.channels(Dir::Tx).unwrap(), 2);
        quiet(&spy);
        assert_eq!(spy.channel_reads(), 2, "the counts were read once each at construction, and never by a call");

        spy.clear();
        assert_eq!(bundle.front_end(Dir::Tx, 0).unwrap(), "a Tx 0");
        only(&spy, "front_end Tx 0");

        spy.clear();
        assert_eq!(bundle.serial().unwrap(), "a");
        only(&spy, "serial");

        spy.clear();
        bundle.set_subdev_spec(Dir::Rx, "A:0 B:0").unwrap();
        only(&spy, "set_subdev_spec Rx \"A:0 B:0\"");

        spy.clear();
        assert_eq!(bundle.rates(Dir::Tx, 1).unwrap(), vec![(1.0, 2.0, 3.0)]);
        only(&spy, "rates Tx 1");

        spy.clear();
        bundle.set_sources("gpsdo", "external").unwrap();
        only(&spy, "set_sources \"gpsdo\" \"external\"");

        spy.clear();
        bundle.set_time_now(77).unwrap();
        only(&spy, "set_time_now 77");

        spy.set_now(100);
        spy.clear();
        assert_eq!(bundle.time_now().unwrap(), 100);
        only(&spy, "time_now");

        spy.clear();
        assert_eq!(bundle.time_last_pps().unwrap(), 107);
        only(&spy, "time_last_pps");

        spy.clear();
        bundle.set_time_next_pps(500).unwrap();
        only(&spy, "set_time_next_pps 500");

        spy.clear();
        assert_eq!(bundle.ref_locked(), Ok(Some(true)));
        only(&spy, "ref_locked");

        let settings = Settings { rate: Some(1.5), freq: Some(2.5), gain: Some(3.5), antenna: Some("TX/RX".to_owned()) };
        spy.clear();
        assert_eq!(bundle.apply(Dir::Tx, 0, &settings).unwrap(), Applied { rate: 1.0, freq: 2.0, gain: 3.0, antenna: None });
        only(&spy, r#"apply Tx 0 Settings { rate: Some(1.5), freq: Some(2.5), gain: Some(3.5), antenna: Some("TX/RX") }"#);

        spy.clear();
        bundle.rx_open(5, &[0]).unwrap();
        only(&spy, "rx_open 5 [0]");

        spy.clear();
        bundle.rx_start(5, 123).unwrap();
        only(&spy, "rx_start 5 123");

        spy.clear();
        assert_eq!(bundle.rx_packet_samples(5), 11);
        only(&spy, "rx_packet_samples 5");

        spy.clear();
        bundle.rx_stop(5).unwrap();
        only(&spy, "rx_stop 5");

        spy.clear();
        assert_eq!(bundle.rx_recv(5, 100, Duration::from_millis(1), true), RxRecv::Timeout);
        only(&spy, "rx_recv 5 100 1ms true");

        spy.clear();
        bundle.tx_open(3, &[0, 1]).unwrap();
        only(&spy, "tx_open 3 [0, 1]");

        let one: [Iq; 1] = [[1.0, 2.0]];
        let two: [Iq; 2] = [[3.0, 4.0], [5.0, 6.0]];
        let samples: [&[Iq]; 2] = [&one, &two];
        spy.clear();
        assert_eq!(bundle.tx_send(3, &samples, Some(123), true, false, Duration::from_millis(2)).unwrap(), 1, "the first slice's length");
        only(&spy, "tx_send 3 [1, 2] at=Some(123) sob=true eob=false timeout=2ms");

        spy.clear();
        assert_eq!(bundle.tx_async(3, Duration::from_millis(1)).unwrap(), None);
        only(&spy, "tx_async 3 1ms");

        spy.clear();
        bundle.rx_close(5);
        only(&spy, "rx_close 5");

        spy.clear();
        bundle.tx_close(3);
        only(&spy, "tx_close 3");

        spy.clear();
        bundle.close_streams();
        only(&spy, "close_streams");

        spy.clear();
        assert!(bundle.host().same_clock(&clock), "the leaf's clock");
        only(&spy, "host");

        spy.clear();
        bundle.mark_lost();
        only(&spy, "mark_lost");

        spy.clear();
        bundle.raise_thread_priority().unwrap();
        only(&spy, "raise_thread_priority");
    }

    /// One `Bundle::one` call per failing method, with the arguments T2 gives it.
    fn failing(bundle: &Bundle, method: &str, samples: &[&[Iq]]) -> Result<(), DeviceError> {
        let settings = Settings::default();
        match method {
            "front_end" => bundle.front_end(Dir::Rx, 0).map(|_| ()),
            "serial" => bundle.serial().map(|_| ()),
            "set_subdev_spec" => bundle.set_subdev_spec(Dir::Rx, "A:0"),
            "rates" => bundle.rates(Dir::Rx, 0).map(|_| ()),
            "set_sources" => bundle.set_sources("gpsdo", "external"),
            "set_time_now" => bundle.set_time_now(1),
            "time_now" => bundle.time_now().map(|_| ()),
            "time_last_pps" => bundle.time_last_pps().map(|_| ()),
            "set_time_next_pps" => bundle.set_time_next_pps(1),
            "ref_locked" => bundle.ref_locked().map(|_| ()),
            "apply" => bundle.apply(Dir::Rx, 0, &settings).map(|_| ()),
            "rx_open" => bundle.rx_open(5, &[0]),
            "rx_start" => bundle.rx_start(5, 1),
            "rx_stop" => bundle.rx_stop(5),
            "tx_open" => bundle.tx_open(3, &[0]),
            "tx_send" => bundle.tx_send(3, samples, None, true, true, Duration::from_millis(1)).map(|_| ()),
            "tx_async" => bundle.tx_async(3, Duration::from_millis(1)).map(|_| ()),
            "raise_thread_priority" => bundle.raise_thread_priority(),
            other => panic!("no call for {other}"),
        }
    }

    #[test]
    fn bundle_of_one_stamps_device_0_on_every_error() {
        let (spy, bundle, _clock) = solo("a");
        let empty: [Iq; 0] = [];
        let some: [Iq; 1] = [[1.0, 2.0]];
        let samples: [&[Iq]; 2] = [&empty, &some];

        let methods = [
            "front_end",
            "serial",
            "set_subdev_spec",
            "rates",
            "set_sources",
            "set_time_now",
            "time_now",
            "time_last_pps",
            "set_time_next_pps",
            "ref_locked",
            "apply",
            "rx_open",
            "rx_start",
            "rx_stop",
            "tx_open",
            "tx_send",
            "tx_async",
            "raise_thread_priority",
        ];
        let mut marked_yet = false;
        for (i, method) in methods.iter().enumerate() {
            let lost = i % 2 == 0;
            let error = DeviceError { lost, message: format!("{method} failed"), device: None };
            spy.clear();
            spy.fail_next(method, error.clone());
            let got = failing(&bundle, method, &samples).unwrap_err();
            assert_eq!(got.device, Some(0), "{method}: the leaf's index is stamped");
            assert_eq!(got.lost, lost, "{method}: the leaf's `lost` is kept");
            assert_eq!(got.message, error.message, "{method}: the leaf's message is kept");
            // The first lost answer also marks the leaf (UR-29), by the Bundle's stamp; the Bundle marks once.
            let marked = if lost && !std::mem::replace(&mut marked_yet, lost) { vec![expected_line(method), "mark_lost".to_owned()] } else { vec![expected_line(method)] };
            assert_eq!(spy.log(), marked, "{method}: one call, once");
        }

        // A leaf's own `device` is the Bundle's: the stamp wins.
        spy.clear();
        spy.fail_next("serial", DeviceError { lost: false, message: "nine".to_owned(), device: Some(9) });
        assert_eq!(bundle.serial().unwrap_err().device, Some(0));

        // A `rx_recv` failure is an `RxRecv::Failed` with the stamp; a non-failure passes through as it is.
        spy.clear();
        spy.fail_next("rx_recv", DeviceError { lost: true, message: "rx_recv failed".to_owned(), device: None });
        match bundle.rx_recv(5, 10, Duration::from_millis(1), false) {
            RxRecv::Failed(error) => {
                assert_eq!(error.device, Some(0));
                assert!(error.lost);
                assert_eq!(error.message, "rx_recv failed");
            }
            other => panic!("a failed receive: {other:?}"),
        }
        spy.script_rx_recv(RxRecv::Alignment);
        assert_eq!(bundle.rx_recv(5, 10, Duration::from_millis(1), false), RxRecv::Alignment);

        // A successful call's value is the leaf's.
        spy.clear();
        spy.set_now(7);
        assert_eq!(bundle.front_end(Dir::Tx, 0), Ok("a Tx 0".to_owned()));
        assert_eq!(bundle.time_now(), Ok(7));
        assert_eq!(bundle.apply(Dir::Tx, 0, &Settings::default()).unwrap(), Applied { rate: 1.0, freq: 2.0, gain: 3.0, antenna: None });
    }

    /// The one line `failing` makes for `method`, to prove it is called once and unchanged.
    fn expected_line(method: &str) -> String {
        match method {
            "front_end" => "front_end Rx 0".to_owned(),
            "serial" => "serial".to_owned(),
            "set_subdev_spec" => "set_subdev_spec Rx \"A:0\"".to_owned(),
            "rates" => "rates Rx 0".to_owned(),
            "set_sources" => "set_sources \"gpsdo\" \"external\"".to_owned(),
            "set_time_now" => "set_time_now 1".to_owned(),
            "time_now" => "time_now".to_owned(),
            "time_last_pps" => "time_last_pps".to_owned(),
            "set_time_next_pps" => "set_time_next_pps 1".to_owned(),
            "ref_locked" => "ref_locked".to_owned(),
            "apply" => format!("apply Rx 0 {:?}", Settings::default()),
            "rx_open" => "rx_open 5 [0]".to_owned(),
            "rx_start" => "rx_start 5 1".to_owned(),
            "rx_stop" => "rx_stop 5".to_owned(),
            "tx_open" => "tx_open 3 [0]".to_owned(),
            "tx_send" => "tx_send 3 [0, 1] at=None sob=true eob=true timeout=1ms".to_owned(),
            "tx_async" => "tx_async 3 1ms".to_owned(),
            "raise_thread_priority" => "raise_thread_priority".to_owned(),
            other => panic!("no line for {other}"),
        }
    }

    #[test]
    fn bundle_m2_aggregates() {
        let clock = HostClock::manual();
        let strong = Fidelity { timing: EnvelopeFidelity::Real, continuity: EnvelopeFidelity::Envelope, coercion: CoercionFidelity::Real, rf: RfFidelity::Real, transport: TransportFidelity::Real };
        // Leaf 0 is weaker in timing, leaf 1 in rf: a first-leaf-only or last-leaf-only answer is wrong in one aspect either way.
        let timing_weak = Fidelity { timing: EnvelopeFidelity::None, ..strong };
        let rf_weak = Fidelity { rf: RfFidelity::None, ..strong };
        let a = RecSpy::new("a", clock.clone(), 200_000_000, timing_weak, 1, 1);
        let b = RecSpy::new("b", clock.clone(), 200_000_000, rf_weak, 2, 2);
        let bundle = Bundle::new(vec![a.clone(), b.clone()]).unwrap();

        // (a) the weakest per aspect, in both leaf orders.
        let weakest = bundle.fidelity();
        assert_eq!(weakest, Fidelity::weakest(&[timing_weak, rf_weak]));
        assert_eq!(weakest.timing, EnvelopeFidelity::None, "leaf 0's timing");
        assert_eq!(weakest.rf, RfFidelity::None, "leaf 1's rf");
        assert_eq!(weakest.continuity, EnvelopeFidelity::Envelope, "the stronger leaf's value where they agree");
        let swapped = Bundle::new(vec![RecSpy::new("a", clock.clone(), 200_000_000, rf_weak, 1, 1), RecSpy::new("b", clock.clone(), 200_000_000, timing_weak, 1, 1)]).unwrap();
        assert_eq!(swapped.fidelity(), weakest, "the answer follows no leaf order");

        // (b) the refusals and the one agreement.
        let slower = RecSpy::new("b", clock.clone(), 184_320_000, strong, 1, 1);
        let Err(error) = Bundle::new(vec![a.clone(), slower]) else { panic!("different master clock rates are refused") };
        for needle in ["200000000", "184320000", "device 1"] {
            assert!(error.message.contains(needle), "the rates and the device: {error}");
        }
        let elsewhere = RecSpy::new("b", HostClock::manual(), 200_000_000, strong, 1, 1);
        let Err(error) = Bundle::new(vec![a.clone(), elsewhere]) else { panic!("different host clocks are refused") };
        assert!(error.message.contains("different host clocks"), "{error}");
        assert!(Bundle::new(Vec::new()).is_err(), "at least one device");
        assert!(Bundle::new(vec![a.clone(), b.clone()]).is_ok());

        // (c) the one-valued answers come from device 0, the identity from every leaf, in order.
        a.clear();
        b.clear();
        assert_eq!(bundle.master_clock_rate(), 200_000_000);
        only(&a, "master_clock_rate");
        quiet(&b);
        a.set_now(100);
        b.set_now(200);
        a.clear();
        b.clear();
        assert_eq!(bundle.time_now(), Ok(100), "device 0's time");
        only(&a, "time_now");
        quiet(&b);
        a.clear();
        b.clear();
        assert_eq!(bundle.describe(), serde_json::json!([{ "leaf": "a" }, { "leaf": "b" }]));
        assert!(bundle.host().same_clock(&clock));

        // (d) ref_locked is the leaves' AND, the first error else, and ref_locked_of reads one leaf.
        type LeafAnswer = Result<Option<bool>, DeviceError>;
        type BundleAnswer = Result<Option<bool>, usize>;
        let cases: [(LeafAnswer, LeafAnswer, BundleAnswer); 8] = [
            (Ok(Some(true)), Ok(Some(true)), Ok(Some(true))),
            (Ok(Some(true)), Ok(Some(false)), Ok(Some(false))),
            (Ok(Some(false)), Ok(Some(true)), Ok(Some(false))),
            (Ok(None), Ok(None), Ok(None)),
            (Ok(None), Ok(Some(true)), Ok(Some(true))),
            (Ok(Some(true)), Ok(None), Ok(Some(true))),
            (Ok(Some(true)), Err(DeviceError::failed("leaf 1")), Err(1)),
            (Err(DeviceError::failed("leaf 0")), Ok(Some(true)), Err(0)),
        ];
        for (left, right, expected) in cases {
            a.set_ref_locked(left);
            b.set_ref_locked(right);
            match (bundle.ref_locked(), expected) {
                (Ok(value), Ok(want)) => assert_eq!(value, want),
                (Err(error), Err(device)) => assert_eq!(error.device, Some(device)),
                (got, want) => panic!("ref_locked gave {got:?}, wanted {want:?}"),
            }
        }
        a.set_ref_locked(Ok(Some(true)));
        b.set_ref_locked(Ok(None));
        a.clear();
        b.clear();
        assert_eq!(bundle.ref_locked_of(1), Ok(None));
        quiet(&a);
        only(&b, "ref_locked");

        // (e) mark_lost and close_streams reach both leaves once each.
        a.clear();
        b.clear();
        bundle.mark_lost();
        only(&a, "mark_lost");
        only(&b, "mark_lost");
        a.clear();
        b.clear();
        bundle.close_streams();
        only(&a, "close_streams");
        only(&b, "close_streams");

        // (f) channels is the leaves' laid end to end.
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 3, "leaf 0's 1 + leaf 1's 2");
        assert_eq!(bundle.channels(Dir::Tx).unwrap(), 3, "leaf 0's 1 + leaf 1's 2");
    }

    #[test]
    fn bundle_routes_channel_and_stream_calls_by_handle() {
        let clock = HostClock::manual();
        let a = RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let b = RecSpy::new("b", clock.clone(), 200_000_000, Fidelity::NONE, 2, 2);
        let bundle = Bundle::new(vec![a.clone(), b.clone()]).unwrap();
        a.clear();
        b.clear();
        // Instance channel, its leaf, that leaf's channel: the leaves' channels laid end to end.
        let map: [(usize, usize, usize); 3] = [(0, 0, 0), (1, 1, 0), (2, 1, 1)];
        for dir in [Dir::Rx, Dir::Tx] {
            for (chan, leaf, local) in map {
                a.clear();
                b.clear();
                let name = if leaf == 0 { "a" } else { "b" };
                assert_eq!(bundle.front_end(dir, chan).unwrap(), format!("{name} {dir:?} {local}"));
                routing(&a, &b, &format!("front_end {dir:?} {local}"), leaf);

                a.clear();
                b.clear();
                assert_eq!(bundle.rates(dir, chan).unwrap(), vec![(1.0, 2.0, 3.0)]);
                routing(&a, &b, &format!("rates {dir:?} {local}"), leaf);

                let settings = Settings { rate: Some(1.0 + chan as f64), ..Settings::default() };
                a.clear();
                b.clear();
                assert_eq!(bundle.apply(dir, chan, &settings).unwrap(), Applied { rate: 1.0, freq: 2.0, gain: 3.0, antenna: None });
                routing(&a, &b, &format!("apply {dir:?} {local} {settings:?}"), leaf);
            }

            // No instance channel 3 (the leaves have 1 + 2): the Bundle refuses from its own map, and no leaf gets the call.
            a.clear();
            b.clear();
            let settings = Settings::default();
            for call in [bundle.front_end(dir, 3).map(|_| ()), bundle.rates(dir, 3).map(|_| ()), bundle.apply(dir, 3, &settings).map(|_| ())] {
                let error = call.unwrap_err();
                assert!(!error.lost);
                assert_eq!(error.device, None, "the Bundle itself refuses, not a leaf");
                assert!(error.message.contains("channel 3"), "{}", error.message);
            }
            quiet(&a);
            quiet(&b);
        }

        // RX: a stream is opened on the one leaf all its channels are on, and the id passes unchanged.
        a.clear();
        b.clear();
        bundle.rx_open(5, &[1, 2]).unwrap();
        open_routing(&a, &b, "rx_open 5 [0, 1]", Some(1));
        assert_eq!(bundle.stream_device(Dir::Rx, 5), Some(1));

        a.clear();
        b.clear();
        bundle.rx_open(7, &[0]).unwrap();
        open_routing(&a, &b, "rx_open 7 [0]", Some(0));
        assert_eq!(bundle.stream_device(Dir::Rx, 7), Some(0));

        a.clear();
        b.clear();
        let error = bundle.rx_open(9, &[0, 1]).unwrap_err();
        assert!(!error.lost);
        assert_eq!(error.device, None);
        assert!(error.message.contains("spans devices"), "{}", error.message);
        open_routing(&a, &b, "rx_open 9 [0, 1]", None);

        a.clear();
        b.clear();
        bundle.rx_start(5, 42).unwrap();
        only(&b, "rx_start 5 42");
        quiet(&a);
        a.clear();
        b.clear();
        assert_eq!(bundle.rx_recv(5, 10, Duration::from_millis(1), false), RxRecv::Timeout);
        only(&b, "rx_recv 5 10 1ms false");
        quiet(&a);
        a.clear();
        b.clear();
        assert_eq!(bundle.rx_packet_samples(5), 11);
        only(&b, "rx_packet_samples 5");
        quiet(&a);
        a.clear();
        b.clear();
        bundle.rx_stop(5).unwrap();
        only(&b, "rx_stop 5");
        quiet(&a);

        a.clear();
        b.clear();
        bundle.rx_start(7, 43).unwrap();
        only(&a, "rx_start 7 43");
        quiet(&b);
        a.clear();
        b.clear();
        assert_eq!(bundle.rx_recv(7, 10, Duration::from_millis(1), false), RxRecv::Timeout);
        only(&a, "rx_recv 7 10 1ms false");
        quiet(&b);
        a.clear();
        b.clear();
        assert_eq!(bundle.rx_packet_samples(7), 11);
        only(&a, "rx_packet_samples 7");
        quiet(&b);
        a.clear();
        b.clear();
        bundle.rx_stop(7).unwrap();
        only(&a, "rx_stop 7");
        quiet(&b);

        // The failing call names its own leaf.
        b.fail_next("rx_start", DeviceError { lost: true, message: "b's start".to_owned(), device: None });
        let error = bundle.rx_start(5, 1).unwrap_err();
        assert_eq!(error.device, Some(1));
        assert_eq!(error.message, "b's start");
        a.fail_next("rx_start", DeviceError { lost: true, message: "a's start".to_owned(), device: None });
        let error = bundle.rx_start(7, 1).unwrap_err();
        assert_eq!(error.device, Some(0));

        assert_eq!(bundle.stream_device(Dir::Rx, 5), Some(1));
        assert_eq!(bundle.stream_device(Dir::Rx, 7), Some(0));
        assert_eq!(bundle.stream_device(Dir::Rx, 99), None);
        assert_eq!(bundle.stream_device(Dir::Tx, 5), None, "the tables are per direction");

        a.clear();
        b.clear();
        bundle.rx_close(5);
        only(&b, "rx_close 5");
        quiet(&a);
        assert_eq!(bundle.stream_device(Dir::Rx, 5), None);
        let error = bundle.rx_start(5, 1).unwrap_err();
        assert!(!error.lost);
        assert_eq!(error.device, None);
        assert!(error.message.contains("stream 5"), "{}", error.message);
        a.clear();
        b.clear();
        bundle.rx_close(99);
        quiet(&a);
        quiet(&b);

        // TX: routed like RX, not to leaf 0.
        a.clear();
        b.clear();
        bundle.tx_open(3, &[2]).unwrap();
        open_routing(&a, &b, "tx_open 3 [1]", Some(1));
        let iq: [Iq; 2] = [[1.0, 2.0], [3.0, 4.0]];
        let samples: [&[Iq]; 1] = [&iq];
        a.clear();
        b.clear();
        assert_eq!(bundle.tx_send(3, &samples, Some(9), true, true, Duration::from_millis(1)).unwrap(), 2);
        only(&b, "tx_send 3 [2] at=Some(9) sob=true eob=true timeout=1ms");
        quiet(&a);
        a.clear();
        b.clear();
        assert_eq!(bundle.tx_async(3, Duration::from_millis(1)).unwrap(), None);
        only(&b, "tx_async 3 1ms");
        quiet(&a);

        // A transmit stream 3 and a receive stream 3 live independently.
        a.clear();
        b.clear();
        bundle.rx_open(3, &[0]).unwrap();
        open_routing(&a, &b, "rx_open 3 [0]", Some(0));
        assert_eq!(bundle.stream_device(Dir::Rx, 3), Some(0));
        assert_eq!(bundle.stream_device(Dir::Tx, 3), Some(1), "the tables are per direction");
        a.clear();
        b.clear();
        bundle.rx_start(3, 11).unwrap();
        only(&a, "rx_start 3 11");
        quiet(&b);
        a.clear();
        b.clear();
        assert_eq!(bundle.tx_async(3, Duration::from_millis(1)).unwrap(), None);
        only(&b, "tx_async 3 1ms");
        quiet(&a);

        a.clear();
        b.clear();
        bundle.tx_close(3);
        only(&b, "tx_close 3");
        quiet(&a);
        assert_eq!(bundle.stream_device(Dir::Tx, 3), None);
        let error = bundle.tx_send(3, &samples, None, true, true, Duration::from_millis(1)).unwrap_err();
        assert!(!error.lost);
        assert_eq!(error.device, None);

        // A stream id no leaf has open is refused with no call; a one-leaf Bundle forwards it to its leaf.
        for method in ["rx_start", "rx_stop", "tx_send", "tx_async"] {
            a.clear();
            b.clear();
            let error = unopened(&bundle, method, &samples).unwrap_err();
            assert!(!error.lost, "{method}");
            assert_eq!(error.device, None, "{method}");
            quiet(&a);
            quiet(&b);
        }
        a.clear();
        b.clear();
        match bundle.rx_recv(99, 10, Duration::from_millis(1), false) {
            RxRecv::Failed(error) => assert!(!error.lost),
            other => panic!("a failed receive: {other:?}"),
        }
        quiet(&a);
        quiet(&b);
        a.clear();
        b.clear();
        assert_eq!(bundle.rx_packet_samples(99), 0);
        quiet(&a);
        quiet(&b);

        a.clear();
        b.clear();
        bundle.close_streams();
        only(&a, "close_streams");
        only(&b, "close_streams");
        assert_eq!(bundle.stream_device(Dir::Rx, 7), None, "the tables are emptied");
        assert_eq!(bundle.stream_device(Dir::Rx, 3), None);
        assert_eq!(bundle.stream_device(Dir::Tx, 3), None);

        let alone = RecSpy::new("alone", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let one = Bundle::one(alone.clone());
        assert!(alone.log().is_empty(), "`Bundle::one` makes no call but the channel counts' reads");
        one.rx_start(99, 1).unwrap();
        only(&alone, "rx_start 99 1");
        assert_eq!(one.stream_device(Dir::Rx, 123), None, "a stream nobody opened has no device");
        one.rx_open(123, &[0]).unwrap();
        assert_eq!(one.stream_device(Dir::Rx, 123), Some(0), "an opened stream of one leaf is device 0's");
        one.rx_close(123);
        assert_eq!(one.stream_device(Dir::Rx, 123), None, "a closed stream is forgotten");
    }

    #[test]
    fn bundle_reads_no_channel_count_before_a_call_so_a_lost_leaf_answers_its_own() {
        // UR-29: a device that is gone answers its channel count with 0 (`UhdDevice::channels` ignores the return code). A call that read the count first would refuse with
        // "no channel" and a plain failure; it must reach the leaf, whose own error says `lost`.
        let (spy, bundle, _) = solo("a");
        spy.set_channels(Dir::Tx, 0);
        let gone = || DeviceError { lost: true, message: "the link is gone".to_owned(), device: None };
        let mut marked_yet = false;
        for (method, line) in [("apply", format!("apply Tx 1 {:?}", Settings::default())), ("rates", "rates Tx 1".to_owned()), ("front_end", "front_end Tx 1".to_owned())] {
            spy.clear();
            spy.fail_next(method, gone());
            let error = match method {
                "apply" => bundle.apply(Dir::Tx, 1, &Settings::default()).map(|_| ()),
                "rates" => bundle.rates(Dir::Tx, 1).map(|_| ()),
                _ => bundle.front_end(Dir::Tx, 1).map(|_| ()),
            }
            .unwrap_err();
            assert!(error.lost, "{method}: the leaf's own error, not a refusal: {error:?}");
            assert_eq!(error.device, Some(0), "{method}");
            let marked = if std::mem::replace(&mut marked_yet, true) { vec![line.clone()] } else { vec![line.clone(), "mark_lost".to_owned()] };
            assert_eq!(spy.log(), marked, "{method}: the call, then the first lost answer's one marking");
        }
    }

    #[test]
    fn bundle_rereads_a_direction_s_channel_count_after_its_subdev_spec_is_set() {
        // UR-2: the counts are read at construction and again after `set_subdev_spec` of that direction, which is when a leaf's count changes; a refused spec leaves them.
        let (spy, bundle, _) = solo("a");
        assert_eq!((bundle.channels(Dir::Rx).unwrap(), bundle.channels(Dir::Tx).unwrap()), (1, 2));
        spy.set_channels(Dir::Rx, 2);
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 1, "no read until the spec is set");
        bundle.front_end(Dir::Rx, 1).unwrap_err();
        spy.fail_next("set_subdev_spec", DeviceError { lost: false, message: "refused".to_owned(), device: None });
        bundle.set_subdev_spec(Dir::Rx, "A:0 B:0").unwrap_err();
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 1, "a refused spec changes nothing");
        bundle.set_subdev_spec(Dir::Rx, "A:0 B:0").unwrap();
        assert_eq!((bundle.channels(Dir::Rx).unwrap(), bundle.channels(Dir::Tx).unwrap()), (2, 2), "the direction set is read again, the other is not");
        assert_eq!(bundle.front_end(Dir::Rx, 1).unwrap(), "a Rx 1");
    }

    /// Two leaves of a `Bundle` with no calls logged.
    fn two() -> (Arc<RecSpy>, Arc<RecSpy>, Bundle) {
        let clock = HostClock::manual();
        let a = RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let b = RecSpy::new("b", clock.clone(), 200_000_000, Fidelity::NONE, 2, 2);
        let bundle = Bundle::new(vec![a.clone(), b.clone()]).unwrap();
        (a, b, bundle)
    }

    #[test]
    fn bundle_set_channel_map_routes_by_the_layout() {
        // UR-2: instance channel `c` is the layout's position `c`: its device is the map's entry and its local channel the position's rank among that device's positions of the direction.
        // Receive `[1, 0, 0]` puts position 0 on device 1 and positions 1 and 2 on device 0 (locals 0 and 1); transmit `[1, 0]` interleaves the other way.
        let (a, b, bundle) = two();
        bundle.set_channel_map(Dir::Rx, vec![1, 0, 0]);
        bundle.set_channel_map(Dir::Tx, vec![1, 0]);
        assert_eq!((bundle.channels(Dir::Rx).unwrap(), bundle.channels(Dir::Tx).unwrap()), (3, 2), "the positions, not the leaves' channels");
        for (dir, positions) in [(Dir::Rx, vec![(0, 1, 0), (1, 0, 0), (2, 0, 1)]), (Dir::Tx, vec![(0, 1, 0), (1, 0, 0)])] {
            for (chan, leaf, local) in positions {
                assert_eq!(bundle.channel_device(dir, chan), Some(leaf), "{dir:?} {chan}");
                a.clear();
                b.clear();
                bundle.front_end(dir, chan).unwrap();
                routing(&a, &b, &format!("front_end {dir:?} {local}"), leaf);
                a.clear();
                b.clear();
                bundle.rates(dir, chan).unwrap();
                routing(&a, &b, &format!("rates {dir:?} {local}"), leaf);
                let settings = Settings { rate: Some(1.0), ..Settings::default() };
                a.clear();
                b.clear();
                bundle.apply(dir, chan, &settings).unwrap();
                routing(&a, &b, &format!("apply {dir:?} {local} {settings:?}"), leaf);
            }
        }
        // No position 3 in receive and none 2 in transmit, whatever the leaves hold: no device is called.
        a.clear();
        b.clear();
        assert_eq!((bundle.channel_device(Dir::Rx, 3), bundle.channel_device(Dir::Tx, 2)), (None, None));
        bundle.front_end(Dir::Rx, 3).unwrap_err();
        bundle.apply(Dir::Tx, 2, &Settings::default()).unwrap_err();
        quiet(&a);
        quiet(&b);
        // A stream number is a direction's own: stream 0 is open in receive on device 1 and in transmit on device 0 (position 1), and each call finds its own device. Opening, closing and
        // opening again follows the map.
        bundle.rx_open(0, &[0]).unwrap();
        bundle.tx_open(0, &[1]).unwrap();
        assert_eq!((a.log(), b.log()), (vec!["tx_open 0 [0]".to_owned()], vec!["rx_open 0 [0]".to_owned()]));
        assert_eq!((bundle.stream_device(Dir::Rx, 0), bundle.stream_device(Dir::Tx, 0)), (Some(1), Some(0)));
        a.clear();
        b.clear();
        bundle.rx_start(0, 5).unwrap();
        only(&b, "rx_start 0 5");
        quiet(&a);
        a.clear();
        b.clear();
        bundle.rx_close(0);
        bundle.tx_close(0);
        assert_eq!((a.log(), b.log()), (vec!["tx_close 0".to_owned()], vec!["rx_close 0".to_owned()]));
        a.clear();
        b.clear();
        bundle.rx_open(0, &[1, 2]).unwrap();
        only(&a, "rx_open 0 [0, 1]");
        quiet(&b);
        assert_eq!(bundle.stream_device(Dir::Rx, 0), Some(0));
        // A stream across the map is refused by the `Bundle`, with no call and nothing remembered.
        a.clear();
        b.clear();
        let error = bundle.rx_open(1, &[0, 1]).unwrap_err();
        assert!(error.message.contains("spans devices"), "{}", error.message);
        quiet(&a);
        quiet(&b);
        assert_eq!(bundle.open_streams(Dir::Rx), vec![0]);
        // A map naming a device the `Bundle` does not hold gives that position no channel.
        bundle.set_channel_map(Dir::Rx, vec![0, 2]);
        assert_eq!((bundle.channel_device(Dir::Rx, 0), bundle.channel_device(Dir::Rx, 1)), (Some(0), None));
    }

    #[test]
    fn bundle_an_unset_map_is_end_to_end() {
        // UR-2: until a direction has a map its channels are the leaves' laid end to end; a map on one direction leaves the other alone.
        let (a, b, bundle) = two();
        assert_eq!((bundle.channels(Dir::Rx).unwrap(), bundle.channels(Dir::Tx).unwrap()), (3, 3));
        assert_eq!((bundle.channel_device(Dir::Rx, 0), bundle.channel_device(Dir::Rx, 1), bundle.channel_device(Dir::Rx, 2)), (Some(0), Some(1), Some(1)));
        bundle.set_channel_map(Dir::Rx, vec![1]);
        assert_eq!((bundle.channels(Dir::Rx).unwrap(), bundle.channels(Dir::Tx).unwrap()), (1, 3));
        assert_eq!((bundle.channel_device(Dir::Tx, 0), bundle.channel_device(Dir::Tx, 1), bundle.channel_device(Dir::Tx, 2)), (Some(0), Some(1), Some(1)));
        a.clear();
        b.clear();
        bundle.front_end(Dir::Tx, 2).unwrap();
        routing(&a, &b, "front_end Tx 1", 1);
    }

    #[test]
    fn bundle_set_subdev_spec_of_reaches_its_device() {
        // UR-2: the spec and the count re-read reach the device named and no other; a refusal carries that device; a refused spec changes no count; the singular call refuses on two devices.
        let (a, b, bundle) = two();
        a.clear();
        b.clear();
        b.set_channels(Dir::Tx, 4);
        a.set_channels(Dir::Tx, 7);
        bundle.set_subdev_spec_of(1, Dir::Tx, "A:0 B:0").unwrap();
        assert_eq!(b.log(), vec!["set_subdev_spec Tx \"A:0 B:0\"".to_owned()]);
        quiet(&a);
        assert_eq!((b.channel_reads(), a.channel_reads()), (3, 2), "device 1's count is read again (after the two of the construction); device 0's is not");
        assert_eq!(bundle.channels(Dir::Tx).unwrap(), 1 + 4, "device 1's new count, device 0's old one");
        b.fail_next("set_subdev_spec", DeviceError { lost: false, message: "refused".to_owned(), device: None });
        let error = bundle.set_subdev_spec_of(1, Dir::Rx, "A:0").unwrap_err();
        assert_eq!((error.message.as_str(), error.device), ("refused", Some(1)));
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 3, "a refused spec changes no count");
        a.fail_next("set_subdev_spec", DeviceError { lost: false, message: "refused".to_owned(), device: None });
        assert_eq!(bundle.set_subdev_spec_of(0, Dir::Rx, "A:0").unwrap_err().device, Some(0));
        assert!(bundle.set_subdev_spec(Dir::Rx, "A:0").unwrap_err().message.contains("needs a device to ask"));
    }

    #[test]
    fn bundle_refuses_to_build_on_a_leaf_whose_channel_count_cannot_be_read() {
        // UR-2: a failed count read is the leaf's error, named by its index, never a count of 0: with two leaves a made-up 0 would shift every later channel onto the wrong leaf.
        let clock = HostClock::manual();
        let a = RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let b = RecSpy::new("b", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        b.fail_next("channels", DeviceError { lost: true, message: "b's count".to_owned(), device: None });
        let Err(error) = Bundle::new(vec![a, b]) else { panic!("a failed count read refuses the construction") };
        assert!(error.lost, "the leaf's own error: {error:?}");
        assert_eq!(error.device, Some(1), "the leaf that failed is named");
        assert_eq!(error.message, "b's count");
    }

    #[test]
    fn bundle_marks_every_leaf_lost_before_it_refuses_on_a_lost_count_read() {
        // UR-29: the refused Bundle drops its leaves, and a UhdDevice that was not marked lost is freed on a dead link, which ends the process. Every leaf is marked, none is closed; a read that fails without a loss marks none.
        let clock = HostClock::manual();
        let build = |lost: bool| {
            let a = RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
            let b = RecSpy::new("b", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
            b.fail_next("channels", DeviceError { lost, message: "b's count".to_owned(), device: None });
            assert!(Bundle::new(vec![a.clone(), b.clone()]).is_err());
            (a, b)
        };
        let (a, b) = build(true);
        for spy in [&a, &b] {
            assert!(spy.log().contains(&"mark_lost".to_owned()), "{:?}", spy.log());
            assert!(!spy.log().iter().any(|line| line.contains("close")), "nothing is closed: {:?}", spy.log());
        }
        let (a, b) = build(false);
        for spy in [&a, &b] {
            assert!(!spy.log().contains(&"mark_lost".to_owned()), "a failure that is not a loss marks nothing: {:?}", spy.log());
        }
    }

    #[test]
    fn bundle_marks_every_leaf_lost_once_on_the_first_lost_answer_of_any_call() {
        // UR-29, UR-2: the one place a leaf's error is stamped marks every leaf when it is a loss, whichever call it answered (a set_subdev_spec, a front_end, ...), so no call needs to remember; a failure that is not a loss marks none, and a second loss marks nothing again.
        let clock = HostClock::manual();
        let build = || (RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1), RecSpy::new("b", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1));
        let marks = |spy: &Arc<RecSpy>| spy.log().iter().filter(|line| *line == "mark_lost").count();
        let (a, b) = build();
        let bundle = Bundle::new(vec![a.clone(), b.clone()]).unwrap();
        b.fail_next("front_end", DeviceError { lost: false, message: "refused".to_owned(), device: None });
        bundle.front_end(Dir::Rx, 1).unwrap_err();
        assert_eq!((marks(&a), marks(&b)), (0, 0), "a failure that is not a loss marks nothing");
        b.fail_next("front_end", DeviceError { lost: true, message: "gone".to_owned(), device: None });
        bundle.front_end(Dir::Rx, 1).unwrap_err();
        assert_eq!((marks(&a), marks(&b)), (1, 1), "every leaf is marked by one leaf's loss");
        a.fail_next("rates", DeviceError { lost: true, message: "gone too".to_owned(), device: None });
        bundle.rates(Dir::Rx, 0).unwrap_err();
        assert_eq!((marks(&a), marks(&b)), (1, 1), "the second loss marks nothing again");
        // A lost `set_subdev_spec` of a Bundle of one: the Provider's construction refuses on it and drops the Bundle.
        let (spy, solo_bundle, _) = solo("c");
        spy.fail_next("set_subdev_spec", DeviceError { lost: true, message: "gone".to_owned(), device: None });
        solo_bundle.set_subdev_spec(Dir::Rx, "A:0").unwrap_err();
        assert_eq!(marks(&spy), 1);
        assert!(!spy.log().iter().any(|line| line.contains("close")), "nothing is closed: {:?}", spy.log());
    }

    #[test]
    fn bundle_returns_a_failed_channel_count_reread_and_keeps_the_old_count() {
        // UR-2: the re-read after a `set_subdev_spec` that went through returns a failure as the leaf's error; the cached count is not replaced by it.
        let (spy, bundle, _) = solo("a");
        spy.set_channels(Dir::Rx, 2);
        spy.fail_next("channels", DeviceError { lost: true, message: "gone".to_owned(), device: None });
        let error = bundle.set_subdev_spec(Dir::Rx, "A:0 B:0").unwrap_err();
        assert!(error.lost, "{error:?}");
        assert_eq!(error.device, Some(0));
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 1, "a failed read caches nothing");
        assert!(spy.log().contains(&"mark_lost".to_owned()), "a lost leaf is marked before its Bundle can be dropped: {:?}", spy.log());
        assert!(!spy.log().iter().any(|line| line.contains("close")), "nothing is closed: {:?}", spy.log());
        bundle.set_subdev_spec(Dir::Rx, "A:0 B:0").unwrap();
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 2, "the next read is taken");
    }

    /// A never-opened stream's call, by the trait method's name.
    fn unopened(bundle: &Bundle, method: &str, samples: &[&[Iq]]) -> Result<(), DeviceError> {
        match method {
            "rx_start" => bundle.rx_start(99, 1),
            "rx_stop" => bundle.rx_stop(99),
            "tx_send" => bundle.tx_send(99, samples, None, true, true, Duration::from_millis(1)).map(|_| ()),
            "tx_async" => bundle.tx_async(99, Duration::from_millis(1)).map(|_| ()),
            other => panic!("no call for {other}"),
        }
    }

    #[test]
    fn bundle_per_device_methods_reach_their_device() {
        // UR-2: the indexed methods the time procedure uses reach the device named, with their arguments unchanged, and nothing else; each stamps the error it returns with that
        // device, and a loss marks every device once. The singular trait calls are the same calls on the only device, so a Bundle of one answers both alike.
        let clock = HostClock::manual();
        let a = RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let b = RecSpy::new("b", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let bundle = Bundle::new(vec![a.clone(), b.clone()]).unwrap();
        assert_eq!((bundle.len(), bundle.is_empty()), (2, false));
        a.clear();
        b.clear();
        b.set_now(41);
        bundle.set_sources_of(1, "external", "external").unwrap();
        assert_eq!(bundle.time_now_of(1).unwrap(), 41);
        assert_eq!(bundle.time_last_pps_of(1).unwrap(), 48);
        bundle.set_time_next_pps_of(1, 500).unwrap();
        bundle.set_time_now_of(1, 9).unwrap();
        assert_eq!(b.log(), vec!["set_sources \"external\" \"external\"", "time_now", "time_last_pps", "set_time_next_pps 500", "set_time_now 9"], "device 1's calls, unchanged, once each");
        quiet(&a);

        a.clear();
        b.clear();
        a.set_now(10);
        assert_eq!(bundle.time_now_of(0).unwrap(), 10);
        only(&a, "time_now");
        quiet(&b);

        a.clear();
        b.clear();
        assert_eq!(bundle.serial_of(1).unwrap(), "b");
        only(&b, "serial");
        quiet(&a);

        let marks = |spy: &Arc<RecSpy>| spy.log().iter().filter(|line| *line == "mark_lost").count();
        a.clear();
        b.clear();
        let run = |method: &str, i: usize| match method {
            "set_sources" => bundle.set_sources_of(i, "internal", "internal"),
            "serial" => bundle.serial_of(i).map(|_| ()),
            "time_now" => bundle.time_now_of(i).map(|_| ()),
            "time_last_pps" => bundle.time_last_pps_of(i).map(|_| ()),
            "set_time_now" => bundle.set_time_now_of(i, 1),
            _ => bundle.set_time_next_pps_of(i, 1),
        };
        for method in ["set_sources", "serial", "time_now", "time_last_pps", "set_time_next_pps", "set_time_now"] {
            for (i, spy) in [(0, &a), (1, &b)] {
                spy.fail_next(method, DeviceError { lost: false, message: "refused".to_owned(), device: None });
                let error = run(method, i).unwrap_err();
                assert_eq!((error.lost, error.device), (false, Some(i)), "{method} on device {i}: the error carries the device it came from");
            }
        }
        assert_eq!((marks(&a), marks(&b)), (0, 0), "a failure that is not a loss marks nothing");
        b.fail_next("time_last_pps", DeviceError { lost: true, message: "gone".to_owned(), device: None });
        let error = bundle.time_last_pps_of(1).unwrap_err();
        assert_eq!((error.lost, error.device), (true, Some(1)));
        assert_eq!((marks(&a), marks(&b)), (1, 1), "one device's loss marks every device");
        a.fail_next("set_time_next_pps", DeviceError { lost: true, message: "gone too".to_owned(), device: None });
        bundle.set_time_next_pps_of(0, 1).unwrap_err();
        assert_eq!((marks(&a), marks(&b)), (1, 1), "the second loss marks nothing again");
    }

    #[test]
    fn bundle_singular_methods_refuse_on_two_devices() {
        let clock = HostClock::manual();
        let a = RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let b = RecSpy::new("b", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let bundle = Bundle::new(vec![a.clone(), b.clone()]).unwrap();
        for method in ["serial", "set_sources", "set_time_now", "set_subdev_spec", "time_last_pps", "set_time_next_pps"] {
            a.clear();
            b.clear();
            let error = singular(&bundle, method).unwrap_err();
            assert!(!error.lost, "{method}");
            assert_eq!(error.device, None, "{method}: the Bundle refuses, no leaf is named");
            assert!(error.message.contains(method), "{method}: {}", error.message);
            quiet(&a);
            quiet(&b);
        }

        // M6: the priority is the calling thread's, whatever the device: one call, on device 0, not refused.
        a.clear();
        b.clear();
        bundle.raise_thread_priority().unwrap();
        only(&a, "raise_thread_priority");
        quiet(&b);
        a.fail_next("raise_thread_priority", DeviceError { lost: false, message: "no priority".to_owned(), device: None });
        assert_eq!(bundle.raise_thread_priority().unwrap_err().device, Some(0), "the call is device 0's");

        let alone = RecSpy::new("alone", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let one = Bundle::one(alone.clone());
        alone.set_now(30);
        alone.clear();
        assert_eq!(one.serial().unwrap(), "alone");
        only(&alone, "serial");
        alone.clear();
        one.set_sources("gpsdo", "external").unwrap();
        only(&alone, "set_sources \"gpsdo\" \"external\"");
        alone.clear();
        one.set_time_now(77).unwrap();
        only(&alone, "set_time_now 77");
        alone.clear();
        one.set_subdev_spec(Dir::Tx, "A:0").unwrap();
        only(&alone, "set_subdev_spec Tx \"A:0\"");
        alone.clear();
        assert_eq!(one.time_last_pps().unwrap(), 37);
        only(&alone, "time_last_pps");
        alone.clear();
        one.set_time_next_pps(500).unwrap();
        only(&alone, "set_time_next_pps 500");
        alone.clear();
        one.raise_thread_priority().unwrap();
        only(&alone, "raise_thread_priority");
    }

    /// A singular call, by the trait method's name.
    fn singular(bundle: &Bundle, method: &str) -> Result<(), DeviceError> {
        match method {
            "serial" => bundle.serial().map(|_| ()),
            "set_sources" => bundle.set_sources("gpsdo", "external"),
            "set_time_now" => bundle.set_time_now(1),
            "set_subdev_spec" => bundle.set_subdev_spec(Dir::Rx, "A:0"),
            "time_last_pps" => bundle.time_last_pps().map(|_| ()),
            "set_time_next_pps" => bundle.set_time_next_pps(1),
            other => panic!("no call for {other}"),
        }
    }
}
