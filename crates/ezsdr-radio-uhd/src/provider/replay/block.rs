//! The Replay block's report router (UR-28, 8c-2b). One block per device, with its own lock: a stash of drained reports per port, and the one `ReplayWatch` of the drains. A drain reads the block's
//! queue once for every port, writes each report as a raw row of `async` in drain order, exactly once, and stashes it for its port's owner (`take`); an owner never reads the device's queue itself.
use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};

use serde_json::json;

use super::super::core::{Core, lock};
use super::call::ReplayCall;
use crate::device::{DeviceError, Dir, TxReport};
use crate::replay::ReplayWatch;
use ezsdr_radio::replay::Dram;

/// One drained report and the number of the drain that read it (the first drain is 1).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Stashed {
    pub report: TxReport,
    pub drain: u64,
}

/// One device link's upload order (RM-40, 8c-2b-3a; `Admission` keeps one per device): the bookings admitted to it and not yet uploaded or cancelled, by order of receipt. Only the head may send a chunk, whichever owner runs first; an owner
/// that finished or cancelled its upload leaves it. It lives in `Admission`, under the `streams` lock Control registers an order under; this is dispatch state, never the declared schedule (`Admission::uploads`).
#[derive(Default)]
pub(crate) struct LinkQueue {
    pending: BTreeSet<u64>,
    /// The instant (root ticks) a cancelled head that left the queue holds the link until (RM-40); the latest hold of a head that left, never moved backwards.
    held_until: Option<i64>,
}

impl LinkQueue {
    pub fn register(&mut self, order: u64) {
        self.pending.insert(order);
    }

    /// Whether `order` is the head and may send a chunk at `now` (root ticks): a cancelled head holds the link until its tombstone's instant.
    pub fn is_head(&self, order: u64, now: i64) -> bool {
        self.pending.first() == Some(&order) && self.held_until.is_none_or(|at| now >= at)
    }

    /// `order` leaves the queue; a head that leaves with a tombstone's instant holds the link until it, and an earlier tombstone never shortens the hold.
    pub fn done(&mut self, order: u64, freed: Option<i64>) {
        if let Some(at) = freed.filter(|_| self.pending.first() == Some(&order)) {
            self.held_until = Some(self.held_until.map_or(at, |prev| prev.max(at)));
        }
        self.pending.remove(&order);
    }

    #[cfg(test)]
    pub fn contains(&self, order: u64) -> bool {
        self.pending.contains(&order)
    }
}

/// Why a Replay port makes the radio unusable (UR-39): the refusal text names it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Why {
    /// Its stop was not confirmed (R5).
    Stop,
    /// An unfinished upload could not be cleared from its input (UR-13d).
    Upload,
    /// A receive port did not stop recording (UR-17).
    Record,
    /// A receive port did not stop reading out (UR-17).
    Readout,
}

#[derive(Default)]
pub(crate) struct ReplayBlock {
    /// Per stream port (the layout's transmit channel, not the device's own number).
    stash: Vec<VecDeque<Stashed>>,
    watch: ReplayWatch,
    drains: u64,
    /// Serialises the drains: held across a drain's device calls, so nothing else is under it (UR-29a).
    gate: Arc<Mutex<()>>,
    /// The DRAM plan arm checked against the registers: the shares the owners upload into.
    pub dram: Option<Dram>,
    /// The largest packet of a readout, in samples, as the open read it: the size of a receive owner's buffer.
    pub rx_recv_max: usize,
    /// Streams, by direction and number, whose owner ended with a port whose stop it could not confirm: the device is kept, not freed, at the Run's end (R3.7).
    unconfirmed: BTreeSet<(Dir, usize)>,
    /// Per stream, the port whose stop it could not confirm, or that could not be cleared of an unfinished upload, and which: one makes every Replay booking of the radio refused until the device is opened again.
    unusable: std::collections::BTreeMap<(Dir, usize), (usize, Why)>,
    /// Per Replay stream, what the end of its current booking needs (UR-28d Q10): the owner's one record of it, which `Provider::stop` may take first.
    pub(super) closing: std::collections::BTreeMap<usize, super::closing::Closing>,
    /// Per Replay stream, the burst tracker the headers go through (UR-28d).
    pub(super) trackers: std::collections::BTreeMap<usize, ezsdr_kernel::stream::BurstTracker>,
    /// `Provider::stop`'s sweep has passed this block: no booking is begun (no slot is inserted) any more, like one over a claimed tombstone.
    pub(super) swept: bool,
}

impl ReplayBlock {
    /// What port `port`'s owner has not read yet, oldest first; a report is read once.
    pub fn take(&mut self, port: usize) -> Vec<Stashed> {
        self.stash.get_mut(port).map(|queue| queue.drain(..).collect()).unwrap_or_default()
    }

    /// What port `port`'s owner has not read yet, without reading it.
    pub fn pending(&self, port: usize) -> Vec<Stashed> {
        self.stash.get(port).map(|queue| queue.iter().copied().collect()).unwrap_or_default()
    }

    /// The Run begins: what arm's own drains read (the open's settle, the zero close) is not any owner's and not the Run's watch (a full drain there would freeze it for the Run).
    pub fn clear(&mut self) {
        self.stash.clear();
        self.watch = ReplayWatch::default();
    }

    /// The number of drains so far: a report is read as an answer to a call only when a later drain than the call's saw it.
    pub fn drains(&self) -> u64 {
        self.drains
    }

    /// The owner of `stream` ended with a port unconfirmed, or confirmed again.
    pub fn set_unconfirmed(&mut self, stream: (Dir, usize), unconfirmed: bool) {
        if unconfirmed {
            self.unconfirmed.insert(stream);
        } else {
            self.unconfirmed.remove(&stream);
        }
    }

    pub fn unconfirmed(&self) -> bool {
        !self.unconfirmed.is_empty()
    }

    /// The owner of `stream` ended with `port` unusable for `why`, or with none.
    pub fn set_unusable(&mut self, stream: (Dir, usize), port: Option<(usize, Why)>) {
        self.set_unconfirmed(stream, port.is_some());
        match port {
            Some(port) => self.unusable.insert(stream, port),
            None => self.unusable.remove(&stream),
        };
    }

    /// A port that did not confirm its stop or could not be cleared of an unfinished upload, if any stream has one.
    pub fn unusable_port(&self) -> Option<(usize, Why)> {
        self.unusable.values().next().copied()
    }

    /// A late report of an earlier Run's port, as the stash would hold it (a test).
    #[cfg(test)]
    pub fn inject(&mut self, port: usize, report: TxReport, drain: u64) {
        if self.stash.len() <= port {
            self.stash.resize_with(port + 1, VecDeque::new);
        }
        self.stash[port].push_back(Stashed { report, drain });
    }

    /// Stream `k`'s closing slot: `Some(true)` when `Provider::stop` took it (a tombstone), `Some(false)` while its owner holds it (a test).
    #[cfg(test)]
    pub fn closing_claimed(&self, stream: usize) -> Option<bool> {
        self.closing.get(&stream).map(|slot| slot.claimed)
    }

    /// How far the drained reports are complete (F4): the device tick of the last clean poll.
    pub fn valid_until(&self) -> Option<i64> {
        self.watch.valid_until()
    }
}

/// The name of a record report's code (UHD's `rx_metadata_t` codes).
fn record_code(code: i32) -> String {
    match code {
        0x1 => "Timeout",
        0x2 => "LateCommand",
        0x4 => "BrokenChain",
        0x8 => "Overflow",
        0xc => "Alignment",
        0xf => "BadPacket",
        other => return format!("RecordError:{other:#x}"),
    }
    .to_owned()
}

/// One drain of device `device`'s block queue, for every port: the tick is read before the poll (a report that arrives between them is the next drain's, and the watch never claims more than the poll
/// saw). The drain's own gate is held across its device calls, so two drains never interleave and the rows keep drain order; the block's lock is taken only to write the result, so no booking, loss
/// publication or `cleanup` waits for a device call (UR-29a). A report's `channel` is the device's own port: it is the stream's port `core.tx_ports_of(device)[channel]` (R3.1), and a drain reads one
/// device, never another's queue. Returns the drain's number.
pub(crate) fn drain(core: &Core, device: usize) -> Result<u64, DeviceError> {
    let call = ReplayCall::new(core, device);
    let gate = lock(core.replay_block(device)).gate.clone();
    let _gate = lock(&gate);
    let tick = call.now()?;
    let poll = call.poll()?;
    let ports = core.tx_ports_of(device);
    let mut block = lock(core.replay_block(device));
    block.drains += 1;
    let drain = block.drains;
    block.watch.observe(tick, &poll);
    // The record side's codes name no port and no tick, and decide nothing: rows only (design 8c RX 8.1).
    for code in &poll.record {
        let row = json!({ "code": record_code(*code), "tick": null, "channel": null, "device": device, "replay": true, "record": true, "drain": drain });
        core.async_row(row, false);
    }
    for report in &poll.reports {
        core.async_row(json!({ "code": format!("{:?}", report.code), "tick": report.tick, "channel": report.channel, "device": device, "replay": true, "drain": drain }), false);
        // A report of a port the layout has no channel for is in the record and no owner's.
        let Some(&port) = ports.get(report.channel) else { continue };
        if block.stash.len() <= port {
            block.stash.resize_with(port + 1, VecDeque::new);
        }
        block.stash[port].push_back(Stashed { report: TxReport { channel: port, ..*report }, drain });
    }
    Ok(drain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rx4_a03_the_two_directions_of_a_stream_number_keep_their_own_records() {
        // Transmit stream 0 and receive stream 0 are unusable at once, on different ports: giving one back leaves the other.
        for (first, second) in [(Dir::Tx, Dir::Rx), (Dir::Rx, Dir::Tx)] {
            let mut block = ReplayBlock::default();
            block.set_unusable((first, 0), Some((3, Why::Stop)));
            block.set_unusable((second, 0), Some((5, Why::Stop)));
            assert!(block.unconfirmed());
            block.set_unusable((first, 0), None);
            assert_eq!((block.unusable_port(), block.unconfirmed()), (Some((5, Why::Stop)), true), "{first:?} given back");
            block.set_unusable((second, 0), None);
            assert_eq!((block.unusable_port(), block.unconfirmed()), (None, false));
        }
    }
}
