//! `Bundle`: the devices one radio drives, behind the one [`Device`] the Provider, the Authority and `Core` call (UR-2). Each leaf is one device of the binding's `args`, in `args`
//! order; a radio of one device is a `Bundle` of one leaf and goes through the same code (design 8b §3.1).
//!
//! Instance channel `c` of a direction is the layout's position `c` once `set_channel_map` has given the direction its map: the position's device, and the device's local channel is the
//! position's rank among that device's positions of that direction; until then it is the `c`-th channel of the leaves' channels laid end to end, leaf 0's first. The leaves' channel counts are read once, when the `Bundle` is
//! built, and again for a direction after a `set_subdev_spec` of it: a call never reads them from a leaf first, so a leaf that is gone answers its own call. A stream lives on one leaf (D-3): the `Bundle` remembers which in a table per direction, passes the stream id to the leaf unchanged, and does not
//! hold the table across a leaf call. An error a leaf returns, and every `RxRecv::Failed` from one, carries that leaf's index in [`DeviceError::device`]; the `Bundle`'s own mapping refusals carry none, and a call refused after a loss (UR-29) carries the first lost answer's device, or none after a bare `mark_lost`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use ezsdr_kernel::module_api::Fidelity;

use crate::device::{Applied, Device, DeviceError, Dir, Iq, RxRecv, Settings, TxReport};
use crate::host::HostClock;
use crate::replay::{PlayOutcome, ReplayInfo, ReplayPlay, ReplayPoll, ReplayRecv, ReplayRole};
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
    /// The admission latch (UR-29): once set, every call that would reach a leaf is refused. One atomic store, no lock and no leaf callback, so the Provider sets it under its stream lock.
    closed: AtomicBool,
    /// The first `lost: true` answer a leaf gave, set (by `stamp_error` only, never under the Provider's locks) before `closed` is stored: a refused call returns it, and reading it never blocks.
    cause: OnceLock<DeviceError>,
    /// How many calls the latch has refused: what a test reads to tell a call the Provider's own gate stopped from one the `Bundle` refused.
    #[cfg(test)]
    refused: std::sync::atomic::AtomicUsize,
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

/// A refusal on the way to a `Bundle` (UR-5h, UR-29): a `lost` error marks every device opened so far, before the caller drops them, as a `Bundle` marks its leaves, so none is
/// freed on a dead link. `Bundle::new` and a runtime's open loop both refuse through it.
pub fn mark_if_lost(leaves: &[Arc<dyn Device>], error: DeviceError) -> DeviceError {
    if error.lost {
        leaves.iter().for_each(|leaf| leaf.mark_lost());
    }
    error
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `error` as the leaf `handle` returned it.
fn stamped(handle: usize, error: DeviceError) -> DeviceError {
    DeviceError { device: Some(handle), ..error }
}

impl Bundle {
    /// `result` as leaf `handle` returned it: an error carries the leaf's index, and a `lost: true` one closes admission and marks every leaf lost (UR-2, UR-29), the one place it is done, so no call needs to remember.
    fn stamp<T>(&self, handle: usize, result: Result<T, DeviceError>) -> Result<T, DeviceError> {
        result.map_err(|error| self.stamp_error(handle, error))
    }

    fn stamp_error(&self, handle: usize, error: DeviceError) -> DeviceError {
        let error = stamped(handle, error);
        if error.lost {
            // The cause first, then the latch (a caller that sees the latch reads the cause), then the leaves: no call is admitted while they are marked.
            let _ = self.cause.set(error.clone());
            self.close_admission();
            self.mark_leaves();
        }
        error
    }

    /// Marks every leaf lost, once (UR-2): the first call does it, a later one finds it done.
    fn mark_leaves(&self) {
        if !self.marked.swap(true, Ordering::AcqRel) {
            for leaf in &self.leaves {
                leaf.mark_lost();
            }
        }
    }

    /// Closes admission: from now on every call that would reach a leaf is refused (UR-29). One atomic store, no lock and no leaf callback, so the Provider may call it under its stream lock; the leaves are marked by `mark_lost`.
    pub(crate) fn close_admission(&self) {
        self.closed.store(true, Ordering::Release);
    }

    /// Refuses a call once admission is closed: `lost: true` with the first lost answer a leaf gave, or, when none was given (a bare `mark_lost` or Provider publication), the generic text with no device (UR-29). Never blocks.
    fn admit(&self) -> Result<(), DeviceError> {
        if !self.closed.load(Ordering::Acquire) {
            return Ok(());
        }
        #[cfg(test)]
        self.refused.fetch_add(1, Ordering::SeqCst);
        Err(self.cause.get().cloned().map_or_else(
            || DeviceError { lost: true, message: "UR-29: the device was lost before the call".to_owned(), device: None, reached: false },
            |cause| DeviceError { reached: false, ..cause },
        ))
    }

    /// How many calls admission has refused (tests).
    #[cfg(test)]
    pub(crate) fn refusals(&self) -> usize {
        self.refused.load(Ordering::SeqCst)
    }

    /// The one place a leaf call is made (UR-29): refused once admission is closed, else the leaf's answer stamped with its index.
    fn call<T>(&self, handle: usize, f: impl FnOnce(&dyn Device) -> Result<T, DeviceError>) -> Result<T, DeviceError> {
        self.admit()?;
        self.stamp(handle, f(&*self.leaves[handle]))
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
        let counts = counts.map_err(|error| mark_if_lost(&leaves, error))?;
        Ok(Bundle {
            leaves,
            counts: Mutex::new(counts),
            map: Mutex::new([None, None]),
            streams: [Mutex::new(BTreeMap::new()), Mutex::new(BTreeMap::new())],
            marked: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            cause: OnceLock::new(),
            #[cfg(test)]
            refused: std::sync::atomic::AtomicUsize::new(0),
            time: Mutex::new(TimeSetting::Unset),
        })
    }

    /// A `Bundle` of one device (UR-4); panics if the device's channel count cannot be read, so only fakes and tests call it: the server builds with `new` and refuses.
    pub fn one(leaf: Arc<dyn Device>) -> Arc<Bundle> {
        Arc::new(Bundle::new(vec![leaf]).expect("a Bundle of one leaf agrees with itself"))
    }

    /// Device `i`'s motherboard serial (UR-2): the per-device read a hardware test tells two addresses of one device by.
    pub fn serial_of(&self, i: usize) -> Result<String, DeviceError> {
        self.call(i, |leaf| leaf.serial())
    }

    /// Whether device `i`'s reference is locked; the per-device read the clock check makes and names the device by (UR-27).
    pub fn ref_locked_of(&self, i: usize) -> Result<Option<bool>, DeviceError> {
        self.call(i, |leaf| leaf.ref_locked())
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
        self.call(i, |leaf| leaf.set_sources(clock, time))
    }

    /// Sets device `i`'s subdev spec of `dir` and re-reads its channel count (UR-2). A failed read is the error, and the old count stays: a failure is never cached as "no channel".
    pub fn set_subdev_spec_of(&self, i: usize, dir: Dir, markup: &str) -> Result<(), DeviceError> {
        self.call(i, |leaf| leaf.set_subdev_spec(dir, markup))?;
        lock(&self.streams[dir as usize]).retain(|_, leaf| *leaf != i);
        let count = self.call(i, |leaf| leaf.channels(dir))?;
        lock(&self.counts)[i][dir as usize] = count;
        Ok(())
    }

    /// Sets device `i`'s time to `ticks` at once (UR-2, UR-7).
    pub fn set_time_now_of(&self, i: usize, ticks: i64) -> Result<(), DeviceError> {
        self.call(i, |leaf| leaf.set_time_now(ticks))
    }

    /// Device `i`'s time in ticks (UR-2, UR-7).
    pub fn time_now_of(&self, i: usize) -> Result<i64, DeviceError> {
        self.call(i, |leaf| leaf.time_now())
    }

    /// Device `i`'s time latched at its last PPS edge (UR-2, UR-7).
    pub fn time_last_pps_of(&self, i: usize) -> Result<i64, DeviceError> {
        self.call(i, |leaf| leaf.time_last_pps())
    }

    /// Arms device `i`'s time `ticks` from its next PPS edge (UR-2, UR-7).
    pub fn set_time_next_pps_of(&self, i: usize, ticks: i64) -> Result<(), DeviceError> {
        self.call(i, |leaf| leaf.set_time_next_pps(ticks))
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
        let call = |leaf: &dyn Device, local: &[usize]| match dir {
            Dir::Rx => leaf.rx_open(stream, local),
            Dir::Tx => leaf.tx_open(stream, local),
        };
        let mapped = channels.iter().map(|chan| self.channel(dir, *chan)).collect::<Result<Vec<_>, _>>()?;
        let leaf = mapped.first().map_or(0, |(leaf, _)| *leaf);
        if mapped.iter().any(|(other, _)| *other != leaf) {
            return Err(DeviceError::failed(format!("UR-2: {} stream {stream} spans devices: a stream lives on one device", dir.name())));
        }
        let local: Vec<usize> = mapped.iter().map(|(_, local)| *local).collect();
        self.call(leaf, |leaf| call(leaf, &local))?;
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
        self.call(leaf, |leaf| leaf.front_end(dir, local))
    }

    fn serial(&self) -> Result<String, DeviceError> {
        let i = self.only("serial")?;
        self.call(i, |leaf| leaf.serial())
    }

    fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), DeviceError> {
        self.set_subdev_spec_of(self.only("set_subdev_spec")?, dir, markup)
    }

    fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError> {
        let (leaf, local) = self.channel(dir, chan)?;
        self.call(leaf, |leaf| leaf.rates(dir, local))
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

    fn lo_locked(&self, dir: Dir, chan: usize) -> Result<Option<bool>, DeviceError> {
        let (leaf, local) = self.channel(dir, chan)?;
        self.call(leaf, |leaf| leaf.lo_locked(dir, local))
    }

    fn apply(&self, dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError> {
        let (leaf, local) = self.channel(dir, chan)?;
        self.call(leaf, |l| l.apply(dir, local, s))
    }

    fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        self.open(Dir::Rx, stream, channels)
    }

    fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
        let leaf = self.stream_leaf(Dir::Rx, stream)?;
        self.call(leaf, |leaf| leaf.rx_start(stream, at))
    }

    fn rx_packet_samples(&self, stream: usize) -> usize {
        self.leaf_of(Dir::Rx, stream).map_or(0, |leaf| self.leaves[leaf].rx_packet_samples(stream))
    }

    fn rx_stop(&self, stream: usize) -> Result<(), DeviceError> {
        let leaf = self.stream_leaf(Dir::Rx, stream)?;
        self.call(leaf, |leaf| leaf.rx_stop(stream))
    }

    fn rx_recv(&self, stream: usize, n: usize, timeout: Duration, one_packet: bool) -> RxRecv {
        let Ok(leaf) = self.stream_leaf(Dir::Rx, stream) else {
            return RxRecv::Failed(DeviceError::failed(format!("UR-2: rx stream {stream} is not open on any device")));
        };
        if let Err(refusal) = self.admit() {
            return RxRecv::Failed(refusal);
        }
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
        self.call(leaf, |leaf| leaf.tx_send(stream, samples, at, sob, eob, timeout))
    }

    fn tx_async(&self, stream: usize, timeout: Duration) -> Result<Option<TxReport>, DeviceError> {
        // A stream no leaf opened goes to leaf 0, which has no streamer for it and answers as at one leaf (UR-33: no report).
        let leaf = self.stream_device(Dir::Tx, stream).unwrap_or(0);
        self.call(leaf, |leaf| leaf.tx_async(stream, timeout))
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
        self.close_admission();
        self.mark_leaves();
    }

    /// Applies to the calling thread whatever the device, so it is one call, on device 0 (UR-2).
    fn raise_thread_priority(&self) -> Result<(), DeviceError> {
        self.stamp(0, self.leaves[0].raise_thread_priority())
    }

    fn replay_open(&self, roles: &[ReplayRole]) -> Result<ReplayInfo, DeviceError> {
        self.replay_open_of(self.only("replay_open")?, roles)
    }

    fn replay_rx_start(&self, port: usize, radio_samples: u64, at: i64) -> Result<(), DeviceError> {
        self.replay_rx_start_of(self.only("replay_rx_start")?, port, radio_samples, at)
    }

    fn replay_recv(&self, port: usize, buf: &mut [Iq], timeout: Duration) -> Result<ReplayRecv, DeviceError> {
        self.replay_recv_of(self.only("replay_recv")?, port, buf, timeout)
    }

    fn replay_rx_stop(&self, port: Option<usize>) -> Result<(), DeviceError> {
        self.replay_rx_stop_of(self.only("replay_rx_stop")?, port)
    }

    fn replay_record(&self, port: usize, offset_bytes: u64, bytes: u64) -> Result<(), DeviceError> {
        self.replay_record_of(self.only("replay_record")?, port, offset_bytes, bytes)
    }

    fn replay_send(&self, port: usize, samples: &[Iq], timeout: Duration) -> Result<usize, DeviceError> {
        self.replay_send_of(self.only("replay_send")?, port, samples, timeout)
    }

    fn replay_fullness(&self, port: usize) -> Result<u64, DeviceError> {
        self.replay_fullness_of(self.only("replay_fullness")?, port)
    }

    fn replay_record_restart(&self, port: usize) -> Result<(), DeviceError> {
        self.replay_record_restart_of(self.only("replay_record_restart")?, port)
    }

    fn replay_play(&self, play: &ReplayPlay) -> Result<PlayOutcome, DeviceError> {
        self.replay_play_of(self.only("replay_play")?, play)
    }

    fn replay_stop(&self, port: usize) -> Result<(), DeviceError> {
        self.replay_stop_of(self.only("replay_stop")?, port)
    }

    fn replay_poll(&self) -> Result<ReplayPoll, DeviceError> {
        self.replay_poll_of(self.only("replay_poll")?)
    }
}

impl Bundle {
    /// Device `i`'s Replay calls (UR-2b), as `serial_of` and `time_now_of` are: the leaf's own answer is stamped with `i` and a loss latched by `call`, which refuses a device no leaf is. A stream lives on one device
    /// (RM-39), so the Provider names the device of its stream and the port is that device's own.
    pub fn replay_open_of(&self, i: usize, roles: &[ReplayRole]) -> Result<ReplayInfo, DeviceError> {
        self.replay_call(i, |leaf| leaf.replay_open(roles))
    }

    /// Starts the radio of device `i`'s receive port (UR-2b).
    pub fn replay_rx_start_of(&self, i: usize, port: usize, radio_samples: u64, at: i64) -> Result<(), DeviceError> {
        self.replay_call(i, |leaf| leaf.replay_rx_start(port, radio_samples, at))
    }

    /// One packet of the readout of device `i`'s receive port; it waits in the leaf, holding no `Bundle` lock.
    pub fn replay_recv_of(&self, i: usize, port: usize, buf: &mut [Iq], timeout: Duration) -> Result<ReplayRecv, DeviceError> {
        self.replay_call(i, |leaf| leaf.replay_recv(port, buf, timeout))
    }

    /// STOPs receive radios of device `i` (UR-2b).
    pub fn replay_rx_stop_of(&self, i: usize, port: Option<usize>) -> Result<(), DeviceError> {
        self.replay_call(i, |leaf| leaf.replay_rx_stop(port))
    }

    /// Begins a record on device `i`'s port (UR-13d).
    pub fn replay_record_of(&self, i: usize, port: usize, offset_bytes: u64, bytes: u64) -> Result<(), DeviceError> {
        self.replay_call(i, |leaf| leaf.replay_record(port, offset_bytes, bytes))
    }

    /// Sends samples into device `i`'s open record.
    pub fn replay_send_of(&self, i: usize, port: usize, samples: &[Iq], timeout: Duration) -> Result<usize, DeviceError> {
        self.replay_call(i, |leaf| leaf.replay_send(port, samples, timeout))
    }

    /// The bytes landed in device `i`'s port record.
    pub fn replay_fullness_of(&self, i: usize, port: usize) -> Result<u64, DeviceError> {
        self.replay_call(i, |leaf| leaf.replay_fullness(port))
    }

    /// Restarts device `i`'s port record.
    pub fn replay_record_restart_of(&self, i: usize, port: usize) -> Result<(), DeviceError> {
        self.replay_call(i, |leaf| leaf.replay_record_restart(port))
    }

    /// A play command on device `i`.
    pub fn replay_play_of(&self, i: usize, play: &ReplayPlay) -> Result<PlayOutcome, DeviceError> {
        self.replay_call(i, |leaf| leaf.replay_play(play))
    }

    /// A play command on device `i` whose caller marks it once admitted: `mark` runs inside the admitted call, before the leaf, under no `Bundle` or leaf lock, and answers whether the play is made; `false` answers
    /// `Played::Claimed` without calling the leaf. A call refused at admission never runs `mark`.
    pub(crate) fn replay_play_marked_of(&self, i: usize, play: &ReplayPlay, mark: impl FnOnce() -> bool) -> Result<crate::replay::Played, DeviceError> {
        self.replay_call(i, |leaf| if mark() { leaf.replay_play(play).map(crate::replay::Played::Done) } else { Ok(crate::replay::Played::Claimed) })
    }

    /// A STOP of device `i`'s port.
    pub fn replay_stop_of(&self, i: usize, port: usize) -> Result<(), DeviceError> {
        self.replay_call(i, |leaf| leaf.replay_stop(port))
    }

    /// One drain of device `i`'s report queues.
    pub fn replay_poll_of(&self, i: usize) -> Result<ReplayPoll, DeviceError> {
        self.replay_call(i, |leaf| leaf.replay_poll())
    }

    /// A call on device `i`: the mapping refusal of a device no leaf is comes first, not lost and not counted as a refused call, as for the indexed calls of UR-2.
    fn replay_call<T>(&self, i: usize, f: impl FnOnce(&dyn Device) -> Result<T, DeviceError>) -> Result<T, DeviceError> {
        if i >= self.leaves.len() {
            return Err(DeviceError::failed(format!("UR-2: no device {i} among the {} of this Bundle", self.leaves.len())).unsent());
        }
        self.call(i, f)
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

    /// A hook and the method whose next call runs it.
    type OnCall = (&'static str, Box<dyn FnOnce() + Send>);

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
        /// Runs when the next call of the named method begins (after it is recorded, outside every lock of the leaf), once: a test's way to close the `Bundle` while a call is in flight (UR-29).
        on_call: Mutex<Option<OnCall>>,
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
                on_call: Mutex::new(None),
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

        /// `f` runs once, when the next call of `method` (the trait's name) begins.
        pub(crate) fn on_call(&self, method: &'static str, f: impl FnOnce() + Send + 'static) {
            *lock(&self.on_call) = Some((method, Box::new(f)));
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

        /// Runs the hook `on_call` set for `method`, once, outside every lock of the leaf.
        fn run_hook(&self, method: &'static str) {
            let hook = {
                let mut slot = lock(&self.on_call);
                if slot.as_ref().is_some_and(|(name, _)| *name == method) { slot.take().map(|(_, f)| f) } else { None }
            };
            if let Some(hook) = hook {
                hook();
            }
        }

        /// Records the call and takes the test's error for it, if it scripted one.
        fn call(&self, method: &'static str, line: String) -> Option<DeviceError> {
            self.record(line);
            self.run_hook(method);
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
        fn lo_locked(&self, _dir: crate::Dir, _chan: usize) -> Result<Option<bool>, crate::DeviceError> {
            Ok(None)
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
            self.run_hook("mark_lost");
        }

        fn raise_thread_priority(&self) -> Result<(), DeviceError> {
            self.result("raise_thread_priority", "raise_thread_priority".to_owned())
        }

        fn replay_open(&self, roles: &[ReplayRole]) -> Result<ReplayInfo, DeviceError> {
            self.result("replay_open", format!("replay_open {roles:?}")).map(|()| ReplayInfo { mem_bytes: 1 << 20, word_bytes: 8, ports: 2, rx_packet: None, rx_recv_max: None })
        }

        fn replay_rx_start(&self, port: usize, radio_samples: u64, at: i64) -> Result<(), DeviceError> {
            self.result("replay_rx_start", format!("replay_rx_start {port} {radio_samples} {at}"))
        }

        fn replay_recv(&self, port: usize, buf: &mut [Iq], timeout: Duration) -> Result<ReplayRecv, DeviceError> {
            self.result("replay_recv", format!("replay_recv {port} {} {timeout:?}", buf.len())).map(|()| ReplayRecv::Timeout)
        }

        fn replay_rx_stop(&self, port: Option<usize>) -> Result<(), DeviceError> {
            self.result("replay_rx_stop", format!("replay_rx_stop {port:?}"))
        }

        fn replay_record(&self, port: usize, offset_bytes: u64, bytes: u64) -> Result<(), DeviceError> {
            self.result("replay_record", format!("replay_record {port} {offset_bytes} {bytes}"))
        }

        fn replay_send(&self, port: usize, samples: &[Iq], timeout: Duration) -> Result<usize, DeviceError> {
            self.result("replay_send", format!("replay_send {port} {} {timeout:?}", samples.len())).map(|()| samples.len())
        }

        fn replay_fullness(&self, port: usize) -> Result<u64, DeviceError> {
            self.result("replay_fullness", format!("replay_fullness {port}")).map(|()| 0)
        }

        fn replay_record_restart(&self, port: usize) -> Result<(), DeviceError> {
            self.result("replay_record_restart", format!("replay_record_restart {port}"))
        }

        fn replay_play(&self, play: &ReplayPlay) -> Result<PlayOutcome, DeviceError> {
            self.result("replay_play", format!("replay_play {play:?}")).map(|()| PlayOutcome::Queued)
        }

        fn replay_stop(&self, port: usize) -> Result<(), DeviceError> {
            self.result("replay_stop", format!("replay_stop {port}"))
        }

        fn replay_poll(&self) -> Result<ReplayPoll, DeviceError> {
            self.result("replay_poll", "replay_poll".to_owned()).map(|()| ReplayPoll::from_drained(Vec::new()))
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

        let one: [Iq; 1] = [[32767, 32767]];
        let two: [Iq; 2] = [[32767, 32767], [32767, 32767]];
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
        let empty: [Iq; 0] = [];
        let some: [Iq; 1] = [[32767, 32767]];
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
        for (i, method) in methods.iter().enumerate() {
            // A fresh Bundle for each method: a lost answer closes admission (UR-29), so the next call on the same Bundle would be refused.
            let (spy, bundle, _clock) = solo("a");
            let lost = i % 2 == 0;
            let error = DeviceError { lost, message: format!("{method} failed"), device: None, reached: true };
            spy.clear();
            spy.fail_next(method, error.clone());
            let got = failing(&bundle, method, &samples).unwrap_err();
            assert_eq!(got.device, Some(0), "{method}: the leaf's index is stamped");
            assert_eq!(got.lost, lost, "{method}: the leaf's `lost` is kept");
            assert_eq!(got.message, error.message, "{method}: the leaf's message is kept");
            // A lost answer also marks the leaf (UR-29), by the Bundle's stamp.
            let marked = if lost { vec![expected_line(method), "mark_lost".to_owned()] } else { vec![expected_line(method)] };
            assert_eq!(spy.log(), marked, "{method}: one call, once");
        }

        // A leaf's own `device` is the Bundle's: the stamp wins.
        let (spy, bundle, _clock) = solo("a");
        spy.fail_next("serial", DeviceError { lost: false, message: "nine".to_owned(), device: Some(9), reached: true });
        assert_eq!(bundle.serial().unwrap_err().device, Some(0));

        // A `rx_recv` failure is an `RxRecv::Failed` with the stamp; a non-failure passes through as it is.
        let (spy, bundle, _clock) = solo("a");
        spy.fail_next("rx_recv", DeviceError { lost: true, message: "rx_recv failed".to_owned(), device: None, reached: true });
        match bundle.rx_recv(5, 10, Duration::from_millis(1), false) {
            RxRecv::Failed(error) => {
                assert_eq!(error.device, Some(0));
                assert!(error.lost);
                assert_eq!(error.message, "rx_recv failed");
            }
            other => panic!("a failed receive: {other:?}"),
        }
        let (spy, bundle, _clock) = solo("a");
        spy.script_rx_recv(RxRecv::Alignment);
        assert_eq!(bundle.rx_recv(5, 10, Duration::from_millis(1), false), RxRecv::Alignment);

        // A successful call's value is the leaf's.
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
        let iq: [Iq; 2] = [[32767, 32767], [32767, 32767]];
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

        // A stream id no leaf has open is refused with no call (`tx_async` is passed to leaf 0: the next test); a one-leaf Bundle forwards it to its leaf.
        for method in ["rx_start", "rx_stop", "tx_send"] {
            a.clear();
            b.clear();
            let error = unopened(&bundle, method, &samples).unwrap_err();
            assert!(!error.lost, "{method}");
            assert_eq!(error.device, None, "{method}");
            assert!(error.message.contains("UR-2") && error.message.contains("stream 99"), "{method}: {}", error.message);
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

        // The failing call names its own leaf; the call after it, on the other leaf, is refused with that first answer (UR-29), last because a lost answer closes the Bundle.
        let (a, b, bundle) = two();
        bundle.rx_open(5, &[1]).unwrap();
        bundle.rx_open(7, &[0]).unwrap();
        b.fail_next("rx_start", DeviceError { lost: true, message: "b's start".to_owned(), device: None, reached: true });
        let error = bundle.rx_start(5, 1).unwrap_err();
        assert_eq!(error.device, Some(1));
        assert_eq!(error.message, "b's start");
        a.clear();
        a.fail_next("rx_start", DeviceError { lost: true, message: "a's start".to_owned(), device: None, reached: true });
        let error = bundle.rx_start(7, 1).unwrap_err();
        assert_eq!((error.lost, error.device, error.message.as_str()), (true, Some(1), "b's start"), "refused with the first answer, not leaf a's");
        quiet(&a);
        assert_eq!(bundle.stream_device(Dir::Rx, 5), Some(1));
        assert_eq!(bundle.stream_device(Dir::Rx, 7), Some(0));
    }

    #[test]
    fn bundle_tx_async_on_a_stream_no_leaf_opened_reaches_leaf_0_and_tx_send_is_refused() {
        // UR-2, UR-33: at two leaves the report read of a stream nobody opened is leaf 0's, which has no streamer for it and answers no report (as a Bundle of one does); a send on it is refused.
        let (a, b, bundle) = two();
        a.clear();
        b.clear();
        assert_eq!(bundle.tx_async(99, Duration::from_millis(1)).unwrap(), None);
        only(&a, "tx_async 99 1ms");
        quiet(&b);
        a.clear();
        let error = bundle.tx_send(99, &[], None, true, true, Duration::from_millis(1)).unwrap_err();
        assert!(!error.lost && error.device.is_none() && error.message == "UR-2: tx stream 99 is not open on any device", "{error:?}");
        quiet(&a);
        quiet(&b);
    }

    #[test]
    fn bundle_reads_no_channel_count_before_a_call_so_a_lost_leaf_answers_its_own() {
        // UR-29: a device that is gone answers its channel count with 0 (`UhdDevice::channels` ignores the return code). A call that read the count first would refuse with
        // "no channel" and a plain failure; it must reach the leaf, whose own error says `lost`.
        let gone = || DeviceError { lost: true, message: "the link is gone".to_owned(), device: None, reached: true };
        for (method, line) in [("apply", format!("apply Tx 1 {:?}", Settings::default())), ("rates", "rates Tx 1".to_owned()), ("front_end", "front_end Tx 1".to_owned())] {
            // A fresh Bundle for each: a lost answer closes admission (UR-29).
            let (spy, bundle, _) = solo("a");
            spy.set_channels(Dir::Tx, 0);
            spy.fail_next(method, gone());
            let error = match method {
                "apply" => bundle.apply(Dir::Tx, 1, &Settings::default()).map(|_| ()),
                "rates" => bundle.rates(Dir::Tx, 1).map(|_| ()),
                _ => bundle.front_end(Dir::Tx, 1).map(|_| ()),
            }
            .unwrap_err();
            assert!(error.lost, "{method}: the leaf's own error, not a refusal: {error:?}");
            assert_eq!(error.device, Some(0), "{method}");
            assert_eq!(spy.log(), vec![line, "mark_lost".to_owned()], "{method}: the call, then the first lost answer's one marking");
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
        spy.fail_next("set_subdev_spec", DeviceError { lost: false, message: "refused".to_owned(), device: None, reached: true });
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
        b.fail_next("set_subdev_spec", DeviceError { lost: false, message: "refused".to_owned(), device: None, reached: true });
        let error = bundle.set_subdev_spec_of(1, Dir::Rx, "A:0").unwrap_err();
        assert_eq!((error.message.as_str(), error.device), ("refused", Some(1)));
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 3, "a refused spec changes no count");
        a.fail_next("set_subdev_spec", DeviceError { lost: false, message: "refused".to_owned(), device: None, reached: true });
        assert_eq!(bundle.set_subdev_spec_of(0, Dir::Rx, "A:0").unwrap_err().device, Some(0));
        assert!(bundle.set_subdev_spec(Dir::Rx, "A:0").unwrap_err().message.contains("needs a device to ask"));
    }

    #[test]
    fn bundle_set_subdev_spec_of_drops_that_devices_streams_in_that_direction() {
        // UR-2, UR-33: a new subdev spec disconnects device i's streamers of that direction, so the Bundle forgets those streams and leaves the other device's and direction's.
        let (a, b, bundle) = two();
        bundle.rx_open(5, &[1]).unwrap();
        bundle.rx_open(7, &[0]).unwrap();
        bundle.tx_open(3, &[1]).unwrap();
        a.clear();
        b.clear();
        b.fail_next("set_subdev_spec", DeviceError { lost: false, message: "refused".to_owned(), device: None, reached: true });
        assert!(bundle.set_subdev_spec_of(1, Dir::Rx, "A:0").is_err());
        assert_eq!(bundle.stream_device(Dir::Rx, 5), Some(1), "a refused spec changes no stream map");
        bundle.set_subdev_spec_of(1, Dir::Rx, "A:0 B:0").unwrap();
        assert_eq!(bundle.stream_device(Dir::Rx, 5), None, "device 1's receive stream went with its spec");
        assert_eq!(bundle.stream_device(Dir::Rx, 7), Some(0), "device 0's receive stream stays");
        assert_eq!(bundle.stream_device(Dir::Tx, 3), Some(1), "device 1's transmit stream stays");
        assert_eq!(b.log(), vec!["set_subdev_spec Rx \"A:0\"".to_owned(), "set_subdev_spec Rx \"A:0 B:0\"".to_owned()]);
        quiet(&a);
    }

    #[test]
    fn bundle_refuses_to_build_on_a_leaf_whose_channel_count_cannot_be_read() {
        // UR-2: a failed count read is the leaf's error, named by its index, never a count of 0: with two leaves a made-up 0 would shift every later channel onto the wrong leaf.
        let clock = HostClock::manual();
        let a = RecSpy::new("a", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        let b = RecSpy::new("b", clock.clone(), 200_000_000, Fidelity::NONE, 1, 1);
        b.fail_next("channels", DeviceError { lost: true, message: "b's count".to_owned(), device: None, reached: true });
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
            b.fail_next("channels", DeviceError { lost, message: "b's count".to_owned(), device: None, reached: true });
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
        b.fail_next("front_end", DeviceError { lost: false, message: "refused".to_owned(), device: None, reached: true });
        bundle.front_end(Dir::Rx, 1).unwrap_err();
        assert_eq!((marks(&a), marks(&b)), (0, 0), "a failure that is not a loss marks nothing");
        b.fail_next("front_end", DeviceError { lost: true, message: "gone".to_owned(), device: None, reached: true });
        bundle.front_end(Dir::Rx, 1).unwrap_err();
        assert_eq!((marks(&a), marks(&b)), (1, 1), "every leaf is marked by one leaf's loss");
        // A closed Bundle refuses the next call (UR-29), so a second lost answer never comes: the second marking is an explicit one, and marks nothing again.
        a.fail_next("rates", DeviceError { lost: true, message: "gone too".to_owned(), device: None, reached: true });
        let error = bundle.rates(Dir::Rx, 0).unwrap_err();
        assert!(error.lost && error.message == "gone", "refused with the first answer: {error:?}");
        assert!(!a.log().iter().any(|line| line.starts_with("rates")), "the refused call did not reach the leaf: {:?}", a.log());
        bundle.mark_lost();
        assert_eq!((marks(&a), marks(&b)), (1, 1), "the second marking marks nothing again");
        // A lost `set_subdev_spec` of a Bundle of one: the Provider's construction refuses on it and drops the Bundle.
        let (spy, solo_bundle, _) = solo("c");
        spy.fail_next("set_subdev_spec", DeviceError { lost: true, message: "gone".to_owned(), device: None, reached: true });
        solo_bundle.set_subdev_spec(Dir::Rx, "A:0").unwrap_err();
        assert_eq!(marks(&spy), 1);
        assert!(!spy.log().iter().any(|line| line.contains("close")), "nothing is closed: {:?}", spy.log());
    }

    #[test]
    fn bundle_returns_a_failed_channel_count_reread_and_keeps_the_old_count() {
        // UR-2: the re-read after a `set_subdev_spec` that went through returns a failure as the leaf's error; the cached count is not replaced by it.
        let (spy, bundle, _) = solo("a");
        spy.set_channels(Dir::Rx, 2);
        spy.fail_next("channels", DeviceError { lost: true, message: "gone".to_owned(), device: None, reached: true });
        let error = bundle.set_subdev_spec(Dir::Rx, "A:0 B:0").unwrap_err();
        assert!(error.lost, "{error:?}");
        assert_eq!(error.device, Some(0));
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 1, "a failed read caches nothing");
        assert!(spy.log().contains(&"mark_lost".to_owned()), "a lost leaf is marked before its Bundle can be dropped: {:?}", spy.log());
        assert!(!spy.log().iter().any(|line| line.contains("close")), "nothing is closed: {:?}", spy.log());
        // The loss closed the Bundle (UR-29): the next call is refused with that answer, not made.
        let again = bundle.set_subdev_spec(Dir::Rx, "A:0 B:0").unwrap_err();
        assert_eq!((again.lost, again.device, again.message.as_str()), (true, Some(0), "gone"));
        // A failure that is not a loss: the old count stays and the next read is taken.
        let (spy, bundle, _) = solo("b");
        spy.set_channels(Dir::Rx, 2);
        spy.fail_next("channels", DeviceError { lost: false, message: "refused".to_owned(), device: None, reached: true });
        assert!(!bundle.set_subdev_spec(Dir::Rx, "A:0 B:0").unwrap_err().lost);
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 1, "a failed read caches nothing");
        bundle.set_subdev_spec(Dir::Rx, "A:0 B:0").unwrap();
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 2, "the next read is taken");
    }

    /// A never-opened stream's call, by the trait method's name.
    fn unopened(bundle: &Bundle, method: &str, samples: &[&[Iq]]) -> Result<(), DeviceError> {
        match method {
            "rx_start" => bundle.rx_start(99, 1),
            "rx_stop" => bundle.rx_stop(99),
            "tx_send" => bundle.tx_send(99, samples, None, true, true, Duration::from_millis(1)).map(|_| ()),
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
                spy.fail_next(method, DeviceError { lost: false, message: "refused".to_owned(), device: None, reached: true });
                let error = run(method, i).unwrap_err();
                assert_eq!((error.lost, error.device), (false, Some(i)), "{method} on device {i}: the error carries the device it came from");
            }
        }
        assert_eq!((marks(&a), marks(&b)), (0, 0), "a failure that is not a loss marks nothing");
        b.fail_next("time_last_pps", DeviceError { lost: true, message: "gone".to_owned(), device: None, reached: true });
        let error = bundle.time_last_pps_of(1).unwrap_err();
        assert_eq!((error.lost, error.device), (true, Some(1)));
        assert_eq!((marks(&a), marks(&b)), (1, 1), "one device's loss marks every device");
        a.fail_next("set_time_next_pps", DeviceError { lost: true, message: "gone too".to_owned(), device: None, reached: true });
        let before = a.log();
        let error = bundle.set_time_next_pps_of(0, 1).unwrap_err();
        assert_eq!((error.lost, error.device, error.message.as_str()), (true, Some(1), "gone"), "refused with the first answer");
        assert_eq!(a.log(), before, "the refused call did not reach the leaf");
        bundle.mark_lost();
        assert_eq!((marks(&a), marks(&b)), (1, 1), "the second marking marks nothing again");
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
        a.fail_next("raise_thread_priority", DeviceError { lost: false, message: "no priority".to_owned(), device: None, reached: true });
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

    /// A one-leaf Bundle with a valid receive stream 5 and transmit stream 3, closed by a lost answer `"gone"` to a `serial` call; the leaf's log is cleared.
    fn closed_solo() -> (Arc<RecSpy>, Arc<Bundle>) {
        let (spy, bundle, _) = solo("a");
        bundle.rx_open(5, &[0]).unwrap();
        bundle.tx_open(3, &[0]).unwrap();
        spy.fail_next("serial", DeviceError { lost: true, message: "gone".to_owned(), device: None, reached: true });
        assert_eq!(bundle.serial().unwrap_err().message, "gone");
        spy.clear();
        (spy, bundle)
    }

    #[test]
    fn bundle_a_refused_call_returns_the_first_lost_answer() {
        // UR-29: after the first lost answer every call is refused with that answer's device and message, whichever leaf the call names, and no leaf is called; a later `mark_lost` changes neither.
        let (a, b, bundle) = two();
        b.fail_next("time_now", DeviceError { lost: true, message: "link down".to_owned(), device: None, reached: true });
        let first = bundle.time_now_of(1).unwrap_err();
        assert_eq!((first.lost, first.device, first.message.as_str()), (true, Some(1), "link down"));
        let marks = |spy: &Arc<RecSpy>| spy.log().iter().filter(|line| *line == "mark_lost").count();
        a.clear();
        b.clear();
        for call in [bundle.ref_locked_of(0).map(|_| ()), bundle.serial_of(0).map(|_| ())] {
            let error = call.unwrap_err();
            assert_eq!((error.lost, error.device, error.message.as_str()), (true, Some(1), "link down"));
        }
        bundle.mark_lost();
        let error = bundle.ref_locked_of(0).unwrap_err();
        assert_eq!((error.lost, error.device, error.message.as_str()), (true, Some(1), "link down"), "a later mark_lost does not replace the cause");
        assert_eq!(bundle.refusals(), 3);
        assert_eq!(a.log(), Vec::<String>::new(), "leaf a was not called");
        assert_eq!(b.log(), Vec::<String>::new(), "leaf b was not called");
        assert_eq!((marks(&a), marks(&b)), (0, 0), "the marking was made once, by the first answer");
    }

    #[test]
    fn bundle_closed_by_a_bare_mark_lost_refuses_with_the_generic_cause() {
        // UR-29: a close with no answer (the Provider's publication, `mark_lost`) refuses with the generic text and no device.
        let (a, _b, bundle) = two();
        bundle.mark_lost();
        a.clear();
        let error = bundle.time_now_of(0).unwrap_err();
        assert_eq!((error.lost, error.device, error.message.as_str(), error.reached), (true, None, "UR-29: the device was lost before the call", false));
        assert_eq!(a.log(), Vec::<String>::new());
        // `close_admission` alone (what Core calls under its stream lock) refuses as well and calls no leaf.
        let (a, _b, bundle) = two();
        a.clear();
        bundle.close_admission();
        assert!(bundle.serial_of(0).unwrap_err().lost);
        assert_eq!(a.log(), Vec::<String>::new(), "no leaf callback: a bare close marks no leaf");
    }

    #[test]
    fn bundle_a_lost_answer_closes_admission_before_it_marks_the_leaves() {
        // UR-29: the thread that stamps a lost answer closes admission before it marks the leaves, so a call made while the leaves are being marked (here from leaf a's `mark_lost`, on the
        // stamping thread) is refused with the answer and reaches no leaf.
        let (a, b, bundle) = two();
        let bundle = Arc::new(bundle);
        b.fail_next("time_now", DeviceError { lost: true, message: "link down".to_owned(), device: None, reached: true });
        let during = Arc::new(Mutex::new(None));
        {
            let (bundle, during) = (Arc::downgrade(&bundle), during.clone());
            a.on_call("mark_lost", move || {
                let bundle = bundle.upgrade().expect("the bundle is alive");
                *lock(&during) = Some(bundle.ref_locked_of(0).map(|_| ()));
            });
        }
        let first = bundle.time_now_of(1).unwrap_err();
        assert_eq!((first.lost, first.device), (true, Some(1)));
        let refused = lock(&during).take().expect("leaf a was marked").unwrap_err();
        assert_eq!((refused.lost, refused.device, refused.message.as_str()), (true, Some(1), "link down"), "the call made while the leaves were being marked was refused with the answer");
        assert!(!a.log().iter().any(|line| line.starts_with("ref_locked")), "it reached no leaf: {:?}", a.log());
    }

    #[test]
    fn bundle_a_lost_answer_to_a_call_admitted_before_a_bare_close_becomes_the_cause() {
        // UR-29: a call admitted before the latch runs to its end; its lost answer, arriving after a bare close, is kept as the cause the later refusals carry.
        let (spy, bundle, _) = solo("a");
        let slot = Arc::new(Mutex::new(Arc::downgrade(&bundle)));
        let hook_slot = slot.clone();
        spy.on_call("time_now", move || {
            if let Some(bundle) = lock(&hook_slot).upgrade() {
                bundle.close_admission();
            }
        });
        spy.fail_next("time_now", DeviceError { lost: true, message: "in flight".to_owned(), device: None, reached: true });
        assert_eq!(bundle.time_now_of(0).unwrap_err().message, "in flight", "the admitted call ran to its end");
        let error = bundle.serial_of(0).unwrap_err();
        assert_eq!((error.lost, error.device, error.message.as_str()), (true, Some(0), "in flight"));
    }

    #[test]
    fn bundle_a_refusal_never_waits_for_a_cause_being_set() {
        // UR-29: the latch is closed by a bare store; a refused call reads the cause with `get`, which does not wait for an initialisation in progress (it sees none and the generic text). The cause's
        // initialiser is held open on another thread while the refusal is made here.
        let (_spy, bundle, _) = solo("a");
        let (inside, entered) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let holder = {
            let bundle = bundle.clone();
            std::thread::spawn(move || {
                bundle.cause.get_or_init(|| {
                    inside.send(()).unwrap();
                    let _ = held.recv();
                    DeviceError { lost: true, message: "late cause".to_owned(), device: Some(0), reached: true }
                });
            })
        };
        if entered.recv_timeout(Duration::from_secs(10)).is_err() {
            std::io::Write::write_all(&mut std::io::stderr(), b"EZSDR-INFRA: bundle_a_refusal_never_waits_for_a_cause_being_set: the initialiser did not run within 10 s\n").unwrap();
            panic!("the initialiser ran");
        }
        bundle.close_admission();
        let (done, refused) = std::sync::mpsc::channel();
        let caller = {
            let bundle = bundle.clone();
            std::thread::spawn(move || {
                let _ = done.send(bundle.serial_of(0).unwrap_err());
            })
        };
        let error = match refused.recv_timeout(Duration::from_secs(10)) {
            Ok(error) => error,
            Err(_) => {
                // Straight to stderr, which libtest does not capture: `mutate.py` reads the marker to count a bound, not a kill.
                std::io::Write::write_all(&mut std::io::stderr(), b"EZSDR-INFRA: bundle_a_refusal_never_waits_for_a_cause_being_set: the refusal waited for the cause's initialiser\n").unwrap();
                let _ = release.send(());
                panic!("a refusal waited for the cause being set");
            }
        };
        assert!(error.lost && error.message == "UR-29: the device was lost before the call", "{error:?}");
        release.send(()).unwrap();
        holder.join().unwrap();
        caller.join().unwrap();
        assert_eq!(bundle.serial_of(0).unwrap_err().message, "late cause", "once set, the cause is returned");
    }

    #[test]
    fn bundle_a_failure_that_is_not_a_loss_closes_nothing_and_the_next_call_is_made() {
        // UR-29, UR-27: only `lost: true` closes the Bundle; a read that fails otherwise is followed by one that is made (the 1 s rule needs it).
        let (spy, bundle, _) = solo("a");
        spy.fail_next("time_now", DeviceError { lost: false, message: "late".to_owned(), device: None, reached: true });
        assert!(!bundle.time_now_of(0).unwrap_err().lost);
        spy.set_now(9);
        assert_eq!(bundle.time_now_of(0), Ok(9));
        assert_eq!(spy.log(), ["time_now", "time_now"]);
        assert_eq!(bundle.refusals(), 0);
    }

    /// Every method that reaches a leaf, called once on `bundle`: its result must be a refusal and the leaves' logs must not change. `indexed`: also the `_of` methods and the routed ones of device 1.
    fn assert_every_call_refused(bundle: &Bundle, leaves: &[&Arc<RecSpy>], stream_calls: &[(&str, usize)], expected: (bool, Option<usize>, &str), indexed: bool) {
        let empty: [Iq; 0] = [];
        let some: [Iq; 1] = [[32767, 32767]];
        let samples: [&[Iq]; 2] = [&empty, &some];
        let one: [Iq; 1] = [[32767, 32767]];
        let routed: [&[Iq]; 1] = [&one];
        let before: Vec<Vec<String>> = leaves.iter().map(|leaf| leaf.log()).collect();
        let mut refused = bundle.refusals();
        let mut check = |name: String, error: DeviceError| {
            assert_eq!((error.lost, error.device, error.message.as_str()), expected, "{name}");
            refused += 1;
            assert_eq!(bundle.refusals(), refused, "{name}: one refusal");
            assert_eq!(leaves.iter().map(|leaf| leaf.log()).collect::<Vec<_>>(), before, "{name}: no leaf was called");
        };
        if !indexed {
            for method in [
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
            ] {
                check(method.to_owned(), failing(bundle, method, &samples).unwrap_err());
            }
        } else {
            type Call<'a> = Box<dyn Fn() -> Result<(), DeviceError> + 'a>;
            let calls: Vec<(&str, Call)> = vec![
                ("serial_of", Box::new(|| bundle.serial_of(1).map(|_| ()))),
                ("ref_locked_of", Box::new(|| bundle.ref_locked_of(1).map(|_| ()))),
                ("set_sources_of", Box::new(|| bundle.set_sources_of(1, "internal", "internal"))),
                ("set_subdev_spec_of", Box::new(|| bundle.set_subdev_spec_of(1, Dir::Rx, "A:0"))),
                ("set_time_now_of", Box::new(|| bundle.set_time_now_of(1, 1))),
                ("time_now_of", Box::new(|| bundle.time_now_of(1).map(|_| ()))),
                ("time_last_pps_of", Box::new(|| bundle.time_last_pps_of(1).map(|_| ()))),
                ("set_time_next_pps_of", Box::new(|| bundle.set_time_next_pps_of(1, 1))),
                ("front_end", Box::new(|| bundle.front_end(Dir::Rx, 1).map(|_| ()))),
                ("rates", Box::new(|| bundle.rates(Dir::Tx, 2).map(|_| ()))),
                ("apply", Box::new(|| bundle.apply(Dir::Rx, 2, &Settings::default()).map(|_| ()))),
                ("rx_open", Box::new(|| bundle.rx_open(9, &[0]))),
                ("tx_open", Box::new(|| bundle.tx_open(9, &[0]))),
            ];
            for (name, call) in calls {
                check(name.to_owned(), call().unwrap_err());
            }
        }
        for (method, stream) in stream_calls {
            let result = match *method {
                "rx_start" => bundle.rx_start(*stream, 1),
                "rx_stop" => bundle.rx_stop(*stream),
                "tx_send" => bundle.tx_send(*stream, &routed, None, true, true, Duration::from_millis(1)).map(|_| ()),
                "tx_async" => bundle.tx_async(*stream, Duration::from_millis(1)).map(|_| ()),
                _ => match bundle.rx_recv(*stream, 10, Duration::from_millis(1), false) {
                    RxRecv::Failed(error) => Err(error),
                    other => panic!("rx_recv on a closed Bundle: {other:?}"),
                },
            };
            check(format!("{method} {stream}"), result.unwrap_err());
        }
    }

    #[test]
    fn bundle_a_closed_bundle_makes_no_leaf_call_in_any_method_that_reaches_one() {
        // UR-29: N = 1, closed by a lost answer, with valid streams open: every call that would reach the leaf is refused with the first answer, and the leaf's log does not change. Singular calls only at N = 1.
        let (spy, bundle) = closed_solo();
        assert_every_call_refused(&bundle, &[&spy], &[("rx_recv", 5), ("rx_start", 5), ("rx_stop", 5), ("tx_send", 3), ("tx_async", 3)], (true, Some(0), "gone"), false);
        // N = 2, closed by a bare `mark_lost`: the indexed and routed calls, the generic cause.
        let (a, b, bundle) = two();
        bundle.rx_open(5, &[1]).unwrap();
        bundle.tx_open(3, &[2]).unwrap();
        bundle.mark_lost();
        a.clear();
        b.clear();
        assert_every_call_refused(
            &bundle,
            &[&a, &b],
            &[("rx_recv", 5), ("rx_start", 5), ("rx_stop", 5), ("tx_send", 3), ("tx_async", 3)],
            (true, None, "UR-29: the device was lost before the call"),
            true,
        );
        // The Bundle's own mapping refusals are not losses and come first, as before.
        for method in ["serial", "set_sources", "set_time_now", "set_subdev_spec", "time_last_pps", "set_time_next_pps"] {
            let error = singular(&bundle, method).unwrap_err();
            assert!(!error.lost, "{method}: {error:?}");
        }
        assert!(!bundle.rx_start(99, 1).unwrap_err().lost, "a stream no leaf opened");
        assert!(!bundle.front_end(Dir::Rx, 7).unwrap_err().lost, "no such channel");
        quiet(&a);
        quiet(&b);
    }

    #[test]
    fn bundle_a_closed_bundle_still_forwards_the_calls_that_touch_no_device_or_only_release() {
        // UR-29, F4: what the closing does not change: these reach the leaf as before (the leaf decides what a lost device keeps). Asserts no more than today's forwarding.
        let (a, b, bundle) = two();
        bundle.rx_open(5, &[1]).unwrap();
        bundle.tx_open(3, &[2]).unwrap();
        bundle.mark_lost();
        a.clear();
        b.clear();
        assert_eq!(bundle.rx_packet_samples(5), 11);
        only(&b, "rx_packet_samples 5");
        b.clear();
        bundle.rx_close(5);
        only(&b, "rx_close 5");
        b.clear();
        bundle.tx_close(3);
        only(&b, "tx_close 3");
        b.clear();
        assert_eq!(bundle.describe(), serde_json::json!([{ "leaf": "a" }, { "leaf": "b" }]));
        only(&a, "describe");
        only(&b, "describe");
        a.clear();
        b.clear();
        bundle.raise_thread_priority().unwrap();
        only(&a, "raise_thread_priority");
        quiet(&b);
        assert_eq!(bundle.refusals(), 0, "none of them is refused");
    }

    #[test]
    fn bundle_a_close_between_a_subdev_spec_and_its_count_reread_refuses_the_reread() {
        // UR-29: `set_subdev_spec_of` is two leaf calls; a close that lands between them refuses the second (the count read is not in the leaf's log, so its counter is read).
        let (spy, bundle, _) = solo("a");
        spy.set_channels(Dir::Rx, 2);
        let slot = Arc::new(Mutex::new(Arc::downgrade(&bundle)));
        let hook_slot = slot.clone();
        spy.on_call("set_subdev_spec", move || {
            if let Some(bundle) = lock(&hook_slot).upgrade() {
                bundle.mark_lost();
            }
        });
        let reads = spy.channel_reads();
        let error = bundle.set_subdev_spec_of(0, Dir::Rx, "A:0 B:0").unwrap_err();
        assert!(error.lost, "{error:?}");
        assert_eq!(spy.channel_reads(), reads, "the count was not re-read");
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 1, "the old count stays");
        // Twin: not closed, the count is re-read and cached.
        let (spy, bundle, _) = solo("b");
        spy.set_channels(Dir::Rx, 2);
        let reads = spy.channel_reads();
        bundle.set_subdev_spec_of(0, Dir::Rx, "A:0 B:0").unwrap();
        assert_eq!(spy.channel_reads(), reads + 1);
        assert_eq!(bundle.channels(Dir::Rx).unwrap(), 2);
    }

    type ReplayCall = Box<dyn Fn(&Bundle) -> Result<(), DeviceError>>;

    /// The Replay methods as calls on a `Bundle`, each with the line a leaf logs for it.
    fn replay_calls() -> Vec<(&'static str, String, ReplayCall)> {
        let roles = [ReplayRole::Tx { slot: 1, tx_channel: 1 }];
        let play = ReplayPlay { port: 1, offset_bytes: 8, buffer_bytes: 16, num_samps: 4, at: Some(9), eob: false };
        let wait = Duration::from_millis(5);
        vec![
            ("replay_open", format!("replay_open {roles:?}"), Box::new(move |b: &Bundle| b.replay_open(&roles).map(|_| ()))),
            ("replay_rx_start", "replay_rx_start 1 4 9".to_owned(), Box::new(|b: &Bundle| b.replay_rx_start(1, 4, 9))),
            ("replay_recv", format!("replay_recv 1 2 {wait:?}"), Box::new(move |b: &Bundle| b.replay_recv(1, &mut [[0; 2]; 2], wait).map(|_| ()))),
            ("replay_rx_stop", "replay_rx_stop Some(1)".to_owned(), Box::new(|b: &Bundle| b.replay_rx_stop(Some(1)))),
            ("replay_record", "replay_record 1 8 16".to_owned(), Box::new(|b: &Bundle| b.replay_record(1, 8, 16))),
            ("replay_send", format!("replay_send 1 1 {wait:?}"), Box::new(move |b: &Bundle| b.replay_send(1, &[[1, 2]], wait).map(|_| ()))),
            ("replay_fullness", "replay_fullness 1".to_owned(), Box::new(|b: &Bundle| b.replay_fullness(1).map(|_| ()))),
            ("replay_record_restart", "replay_record_restart 1".to_owned(), Box::new(|b: &Bundle| b.replay_record_restart(1))),
            ("replay_play", format!("replay_play {play:?}"), Box::new(move |b: &Bundle| b.replay_play(&play).map(|_| ()))),
            ("replay_stop", "replay_stop 1".to_owned(), Box::new(|b: &Bundle| b.replay_stop(1))),
            ("replay_poll", "replay_poll".to_owned(), Box::new(|b: &Bundle| b.replay_poll().map(|_| ()))),
        ]
    }

    #[test]
    fn rp2_16_bundle_of_one_passes_replay_calls_and_a_lost_one_stamps_and_latches() {
        // UR-2b, UR-29: the one leaf sees each call with its arguments, once; a leaf's `lost: true` answer is stamped with device 0, closes admission and marks the leaf, and every later Replay call
        // is refused with that answer and reaches no leaf.
        let (spy, bundle, _clock) = solo("a");
        spy.clear();
        for (method, line, call) in replay_calls() {
            call(&bundle).unwrap_or_else(|e| panic!("{method}: {e:?}"));
            only(&spy, &line);
            spy.clear();
        }
        for (method, line, call) in replay_calls() {
            let (spy, bundle, _clock) = solo("a");
            spy.clear();
            spy.fail_next(method, DeviceError { lost: true, message: format!("{method} gone"), device: None, reached: true });
            let got = call(&bundle).unwrap_err();
            assert_eq!((got.lost, got.device, got.message.as_str()), (true, Some(0), format!("{method} gone").as_str()), "{method}");
            assert_eq!(spy.log(), vec![line, "mark_lost".to_owned()], "{method}: one call, then the mark");
            spy.clear();
            for (later, _, again) in replay_calls() {
                let refused = again(&bundle).unwrap_err();
                assert!(refused.lost && refused.device == Some(0) && refused.message == format!("{method} gone"), "{later} after {method}: {refused:?}");
            }
            quiet(&spy);
        }
    }

    type ReplayCallOf = Box<dyn Fn(&Bundle, usize) -> Result<(), DeviceError>>;

    /// The Replay methods as calls on device `i` of a `Bundle`, each with the line a leaf logs for it.
    fn replay_calls_of() -> Vec<(&'static str, String, ReplayCallOf)> {
        let roles = [ReplayRole::Tx { slot: 1, tx_channel: 1 }];
        let play = ReplayPlay { port: 1, offset_bytes: 8, buffer_bytes: 16, num_samps: 4, at: Some(9), eob: false };
        let wait = Duration::from_millis(5);
        vec![
            ("replay_open", format!("replay_open {roles:?}"), Box::new(move |b: &Bundle, i| b.replay_open_of(i, &roles).map(|_| ()))),
            ("replay_rx_start", "replay_rx_start 1 4 9".to_owned(), Box::new(|b: &Bundle, i| b.replay_rx_start_of(i, 1, 4, 9))),
            ("replay_recv", format!("replay_recv 1 2 {wait:?}"), Box::new(move |b: &Bundle, i| b.replay_recv_of(i, 1, &mut [[0; 2]; 2], wait).map(|_| ()))),
            ("replay_rx_stop", "replay_rx_stop Some(1)".to_owned(), Box::new(|b: &Bundle, i| b.replay_rx_stop_of(i, Some(1)))),
            ("replay_record", "replay_record 1 8 16".to_owned(), Box::new(|b: &Bundle, i| b.replay_record_of(i, 1, 8, 16))),
            ("replay_send", format!("replay_send 1 1 {wait:?}"), Box::new(move |b: &Bundle, i| b.replay_send_of(i, 1, &[[1, 2]], wait).map(|_| ()))),
            ("replay_fullness", "replay_fullness 1".to_owned(), Box::new(|b: &Bundle, i| b.replay_fullness_of(i, 1).map(|_| ()))),
            ("replay_record_restart", "replay_record_restart 1".to_owned(), Box::new(|b: &Bundle, i| b.replay_record_restart_of(i, 1))),
            ("replay_play", format!("replay_play {play:?}"), Box::new(move |b: &Bundle, i| b.replay_play_of(i, &play).map(|_| ()))),
            ("replay_stop", "replay_stop 1".to_owned(), Box::new(|b: &Bundle, i| b.replay_stop_of(i, 1))),
            ("replay_poll", "replay_poll".to_owned(), Box::new(|b: &Bundle, i| b.replay_poll_of(i).map(|_| ()))),
        ]
    }

    #[test]
    fn rp2b_md01_each_replay_call_of_a_device_reaches_exactly_its_leaf_with_the_local_port() {
        // R3.1: `replay_*_of(i, ..)` is the leaf `i`'s call with the arguments given (the device's own port), once, and no other leaf sees it; the singular calls stay refused on a Bundle of two (rp2_16_bundle_of_two_*).
        for device in [0usize, 1] {
            for (method, line, call) in replay_calls_of() {
                let (a, b, bundle) = two();
                a.clear();
                b.clear();
                call(&bundle, device).unwrap_or_else(|e| panic!("{method} on device {device}: {e:?}"));
                let (own, other) = if device == 0 { (&a, &b) } else { (&b, &a) };
                only(own, &line);
                quiet(other);
            }
        }
        let (_, _, bundle) = two();
        let error = bundle.replay_open(&[]).unwrap_err();
        assert!(!error.lost && error.message.contains("needs a device to ask"), "{error:?}");
    }

    #[test]
    fn rp2b_md02_a_device_no_leaf_has_is_refused_without_a_leaf_call_or_a_loss() {
        let (a, b, bundle) = two();
        a.clear();
        b.clear();
        for (method, _, call) in replay_calls_of() {
            let error = call(&bundle, 2).unwrap_err();
            assert!(!error.lost && error.message.contains("no device 2"), "{method}: {error:?}");
        }
        quiet(&a);
        quiet(&b);
        assert_eq!(bundle.refusals(), 0, "the mapping refusal, not admission's");
        // A loss on one leaf closes admission for every leaf (UR-29): the other's call is then refused with the loss, and reaches no leaf.
        b.fail_next("replay_stop", DeviceError { lost: true, message: "gone".to_owned(), device: None, reached: true });
        assert!(bundle.replay_stop_of(1, 0).unwrap_err().lost);
        a.clear();
        let refused = bundle.replay_stop_of(0, 0).unwrap_err();
        assert!(refused.lost && refused.message == "gone", "{refused:?}");
        quiet(&a);
    }

    #[test]
    fn rp2_16_bundle_of_two_refuses_every_replay_call_without_a_loss() {
        // UR-2b: which leaf owns a port is decided in 8c-2b; until then a Bundle of several refuses, not lost, and calls no leaf.
        let (a, b, bundle) = two();
        a.clear();
        b.clear();
        for (method, _, call) in replay_calls() {
            let error = call(&bundle).unwrap_err();
            assert!(!error.lost && error.message.contains("needs a device to ask"), "{method}: {error:?}");
        }
        quiet(&a);
        quiet(&b);
    }

    #[test]
    fn rp2_16c_a_bundle_names_the_mapping_refusal_before_admission_and_stamps_a_plain_error() {
        // As every singular call: the Bundle's own refusal comes first, so a closed Bundle of two still answers it, not lost and not counted as a refused call.
        let (_a, _b, bundle) = two();
        bundle.mark_lost();
        for (method, _, call) in replay_calls() {
            let error = call(&bundle).unwrap_err();
            assert!(!error.lost && error.message.contains("needs a device to ask"), "{method}: {error:?}");
        }
        assert_eq!(bundle.refusals(), 0, "no call was refused by admission");
        // A leaf's plain error is stamped with the leaf, is not a loss, and leaves admission open.
        for (method, line, call) in replay_calls() {
            let (spy, bundle, _clock) = solo("a");
            spy.clear();
            spy.fail_next(method, DeviceError { lost: false, message: "plain".to_owned(), device: None, reached: true });
            let got = call(&bundle).unwrap_err();
            assert_eq!((got.lost, got.device), (false, Some(0)), "{method}");
            assert_eq!(spy.log(), vec![line.clone()], "{method}: no mark_lost");
            call(&bundle).unwrap_or_else(|e| panic!("{method} after a plain error: {e:?}"));
        }
    }
}
