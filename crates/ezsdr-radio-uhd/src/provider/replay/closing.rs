//! What the end of a Replay booking needs, kept in its device's block (UR-28d Q10, 8c-3): per stream, one `Closing` that the owner fills as each command is admitted and each report is read, and
//! that `close` turns into the `end` rows and the burst record. The first to take it under the block's lock writes (the owner, or `Provider::stop` for an owner it left detached); the other finds it
//! claimed and writes nothing. A section makes no device call and never takes `streams` (the order is `streams` -> block -> `rec`).
use crate::device::Dir;
use ezsdr_kernel::contract::DataContractId;
use ezsdr_kernel::stream::{BlockFlags, BlockHeader, BurstOpen, BurstStep, BurstTracker, ChannelMask, Direction, LateOutcome};
use ezsdr_kernel::time::{Duration, TimePoint};
use serde_json::json;

use super::super::core::{Clock, Core, burst_key, lock, rejected_key, stream_key};
use super::super::tx::Held;
use super::block::ReplayBlock;
use super::obs::{Header, Observed};
use super::tx::Cause;

/// One port of the booking: what the `end` and `issue` rows read of it.
pub(super) struct ClosingPort {
    pub port: usize,
    /// Lease commands handed to the port (the count the owner's `PortRec` keeps).
    pub leases: u64,
    /// The end of the last lease command handed to the port.
    pub last_lease_end: Option<i64>,
    pub ended_at: Option<i64>,
    pub refilled_after: Option<i64>,
}

/// A lease play the `Bundle` admitted whose call has not returned (D2a): counted as handed over.
pub(super) struct InFlight {
    /// The port's index among the stream's ports.
    pub port: usize,
    /// The port's lease count the command makes (`leases + 1`).
    pub ordinal: u64,
    pub end: i64,
    pub num: u64,
}

pub(crate) struct Closing {
    pub(super) ports: Vec<ClosingPort>,
    pub(super) in_flight: Option<InFlight>,
    /// The claim was passed and the commands are being handed over / every head and continuation was handed over.
    pub(super) issuing: bool,
    pub(super) issued: bool,
    pub(super) issued_at: i64,
    pub(super) upload_done: i64,
    pub(super) issue_rows: bool,
    /// The settlement's cause, error tick and late tick, once it began.
    pub(super) settle: Option<(Cause, Option<i64>, Option<i64>)>,
    pub(super) clock: Clock,
    pub(super) at_k: i64,
    pub(super) open: BurstOpen,
    pub(super) target: TimePoint,
    /// The booking was moved at the claim (send-asap): the lateness its burst record carries.
    pub(super) late: Option<Duration>,
    pub(super) obs: Observed,
    /// `Provider::stop` took the state: the owner writes nothing of it any more.
    pub(super) claimed: bool,
    /// The owner read a halt on the stream's list (the stop's peek no longer sees it): it keeps its precedence over a loss (D4).
    pub(super) halted: bool,
}

#[cfg(test)]
impl Closing {
    /// The state a sweep tells apart (tests): which transitions the slot has made.
    pub(super) fn signature(&self) -> String {
        let ports: Vec<_> = self.ports.iter().map(|port| (port.leases, port.ended_at.is_some(), port.refilled_after.is_some())).collect();
        format!("{}{}{}{}{:?}{:?}", self.issuing, self.issued, self.upload_done != 0, self.in_flight.is_some(), self.settle.map(|settle| settle.0), ports)
    }
}

/// Who closes the booking.
pub(crate) enum By {
    /// The owner, for a booking it ended before any command was handed over: `end` rows that say nothing radiated.
    Unissued(Cause),
    /// The owner, for an issued booking.
    Owner { cause: Cause, error_tick: Option<i64>, late: Option<i64> },
    /// `Provider::stop` for an owner that did not write: `lost` is the device's state and `halted` an unread halt on the stream's list (D4).
    Stop { lost: bool, halted: bool },
}

impl Closing {
    pub(super) fn new(clock: Clock, held: &Held, ports: impl Iterator<Item = usize>) -> Closing {
        let ports = ports.map(|port| ClosingPort { port, leases: 0, last_lease_end: None, ended_at: None, refilled_after: None }).collect();
        Closing {
            ports,
            in_flight: None,
            issuing: false,
            issued: false,
            issued_at: 0,
            upload_done: 0,
            issue_rows: false,
            settle: None,
            clock,
            at_k: held.k,
            open: held.open,
            target: held.target,
            late: None,
            obs: Observed::new(held.k),
            claimed: false,
            halted: false,
        }
    }

    /// The first sample is `k` now (a send-asap move at the claim), `late_by` late.
    pub(super) fn moved(&mut self, k: i64, late_by: Duration) {
        self.at_k = k;
        self.obs = Observed::new(k);
        self.late = Some(late_by);
    }

    /// The `issue` rows of the booking, once: a port per row, for the ports that were handed a command.
    fn write_issue_rows(&mut self, core: &Core, stream: usize) {
        if std::mem::replace(&mut self.issue_rows, true) {
            return;
        }
        let at = self.clock.try_instant(self.at_k).unwrap_or(i64::MIN);
        let hold_ns = core.ns(self.issued_at.saturating_sub(self.upload_done)).max(0);
        for rec in self.ports.iter().filter(|rec| rec.leases > 0) {
            core.replay_row(json!({ "row": "issue", "stream": stream, "port": rec.port, "at": at, "issued_at_tick": self.issued_at, "hold_ns": hold_ns }));
        }
    }

    /// The booking ended before anything was handed over: an `end` row per port that says nothing was radiated.
    fn write_cancelled(&self, core: &Core, stream: usize, cause: Cause) {
        write_cancelled(core, stream, self.ports.iter().map(|rec| rec.port), cause);
    }

    /// The `end` rows of the booking and the last headers of its burst record (UR-28d, Q10): a repeat is counted to the end its ports were observed to stop at (the confirming UNDERFLOWs; `observed`),
    /// or, when a port did not confirm, to the end of the last command handed over (`expected`). A late repeat is counted from its first error tick. A booking that radiated nothing
    /// (`cancelled`) leaves no record. Returns the tick the record ends at when it was observed.
    #[allow(clippy::too_many_arguments)]
    fn write_end(&mut self, core: &Core, stream: usize, cause: Cause, error_tick: Option<i64>, late: Option<i64>, valid: Option<i64>, mut tracker: Option<&mut BurstTracker>) -> Option<i64> {
        let clock = self.clock;
        let radiating: Vec<usize> = (0..self.ports.len()).filter(|&i| self.ports[i].leases > 0).collect();
        let confirmed = !radiating.is_empty() && radiating.iter().all(|&i| self.ports[i].ended_at.is_some());
        // One rule for the rows and the record, a loss included (Q10, decided by the owner 2026-12-10): observed when every port that radiated confirmed its stop, else the end of the last command handed over.
        let observed = if confirmed { radiating.iter().filter_map(|&i| self.ports[i].ended_at).max() } else { None };
        let ports: Vec<usize> = radiating.iter().map(|&i| self.ports[i].port).collect();
        for rec in &self.ports {
            let (end_tick, kind) = match rec.ended_at.filter(|_| confirmed) {
                Some(u) => (Some(u), "observed"),
                None => (rec.last_lease_end, "expected"),
            };
            let mut row = serde_json::Map::new();
            row.insert("row".into(), json!("end"));
            row.insert("stream".into(), json!(stream));
            row.insert("port".into(), json!(rec.port));
            row.insert("cause".into(), json!(cause.as_str()));
            row.insert("radiated".into(), json!(rec.leases > 0));
            if let Some(tick) = end_tick {
                row.insert("end_tick".into(), json!(tick));
                row.insert("end_kind".into(), json!(kind));
            }
            if let Some(tick) = error_tick.or(late) {
                row.insert("error_tick".into(), json!(tick));
            }
            if let (Cause::Starved, Some(after), Some(end)) = (cause, rec.refilled_after, end_tick) {
                row.insert("since_last_refill_ns".into(), json!(core.ns(end.saturating_sub(after)).max(0)));
            }
            if let Some(valid) = valid {
                row.insert("confirmed_until".into(), json!(valid));
            }
            if ports.len() > 1 {
                row.insert("ports".into(), json!(ports));
            }
            core.replay_row(serde_json::Value::Object(row));
        }
        // A partial issue (a loss between the heads of the ports) radiated on some ports only: its rows are written and no record is made (UR-28d).
        // `issuing` stays set after an aborted issue; `settle.is_none()` is what tells a partial issue from a settled one.
        let partial = self.issuing && !self.issued && self.settle.is_none() && radiating.len() < self.ports.len();
        if cause == Cause::Cancelled || partial || self.settle.is_some_and(|(settle, ..)| settle == Cause::Cancelled) {
            return observed;
        }
        let (handed_k, at_k) = (self.obs.handed_to(), self.at_k);
        let handed_tick = clock.try_instant(handed_k);
        let end_tick = observed.or(handed_tick);
        let end_k = end_tick.and_then(|tick| clock.try_at_or_after(tick)).unwrap_or(handed_k).max(at_k);
        let late_start = late;
        let start_k = late_start.and_then(|tick| clock.try_at_or_after(tick));
        // The lateness is from the applied start, as the event's (`tell_ending`), in whatever domain the booking's target was given.
        let late_by = late_start.zip(clock.try_instant(at_k)).and_then(|(e, applied)| core.late_by_in(core.root, e.saturating_sub(applied)).ok());
        let headers = self.obs.close(start_k, end_k);
        let opened = std::mem::take(&mut self.obs.opened);
        for header in headers {
            self.feed(core, stream, tracker.as_deref_mut(), header, late_by);
        }
        // A repeat has no end of its own: a Stop, a starvation, a device ending and a loss all close the burst as the Run's stop does (SC-25).
        if opened {
            if let Some(record) = tracker.and_then(BurstTracker::stop) {
                lock(&core.rec).bursts.push(burst_key(stream, false), serde_json::to_value(record).expect("a record"));
            }
        }
        observed
    }

    /// One block header of the repeat through the burst tracker (UR-28d): the first carries `START_OF_BURST` with what the record needs. `late_start` is the lateness of a repeat counted from its
    /// error sample: the record's target is that sample, the booking's own `at` its `requested_target` (SC-29a). A record the tracker completes goes to `bursts`.
    fn feed(&self, core: &Core, stream: usize, tracker: Option<&mut BurstTracker>, header: Header, late_start: Option<Duration>) {
        let open = header.sob.then(|| {
            let mut open = self.open;
            // The receipt-time lateness and requested target stay; a later one (the claim's, the error's) replaces the lateness and adds the target the booking asked for.
            if let Some(late_by) = late_start.or(self.late) {
                open.late = Some(LateOutcome::SendAsap { late_by });
                open.requested_target = open.requested_target.or(Some(self.target));
            }
            open
        });
        let flags = if header.sob { BlockFlags::NONE | BlockFlags::START_OF_BURST } else { BlockFlags::NONE };
        let channels = self.ports.len().max(1) as u16;
        let block = BlockHeader {
            first_sample_time: TimePoint::new(self.clock.domain, header.k),
            len: header.len,
            channels,
            direction: Direction::Tx,
            valid: ChannelMask::full(channels),
            flags,
            lost: None,
            contract: DataContractId::parse("ezsdr.stream.cf32").expect("cf32"),
        };
        if header.sob {
            core.stat("tx_bursts", 1);
        }
        core.stat("tx_samples", i64::from(header.len));
        let Some(tracker) = tracker else { return };
        match tracker.on_block(&block, open) {
            Ok(BurstStep::Ended { record }) => lock(&core.rec).bursts.push(burst_key(stream, false), serde_json::to_value(record).expect("a record")),
            Ok(_) => {}
            Err(error) => {
                let row = json!({ "burst_tracker": error.to_string() });
                lock(&core.rec).rejected.push(rejected_key(&row), row);
            }
        }
    }
}

/// The `end` rows of a booking that radiated nothing, a port each.
fn write_cancelled(core: &Core, stream: usize, ports: impl Iterator<Item = usize>, cause: Cause) {
    for port in ports {
        core.replay_row(json!({ "row": "end", "stream": stream, "port": port, "cause": cause.as_str(), "radiated": false }));
    }
}

/// A section of stream `k`'s closing slot for its owner: nothing when the slot is gone or `Provider::stop` claimed it (the owner then writes and records nothing of the booking).
pub(super) fn with_slot<R>(core: &Core, device: usize, k: usize, f: impl FnOnce(&mut Closing) -> R) -> Option<R> {
    lock(core.replay_block(device)).closing.get_mut(&k).filter(|slot| !slot.claimed).map(f)
}

/// The mark of an admitted lease play (D2a): `port`'s next command, ending at `end`, is in flight. False when the slot is gone or claimed: the play is not made (D6).
pub(super) fn mark(core: &Core, device: usize, k: usize, port: usize, end: i64, num: u64) -> bool {
    with_slot(core, device, k, |slot| slot.in_flight = Some(InFlight { port, ordinal: slot.ports[port].leases + 1, end, num })).is_some()
}

/// The headers a clean poll up to `valid` vouches for go to the tracker (UR-28d); nothing once the slot is claimed.
pub(super) fn observe(core: &Core, device: usize, k: usize, valid: i64) {
    let mut guard = lock(core.replay_block(device));
    let ReplayBlock { closing, trackers, .. } = &mut *guard;
    let Some(slot) = closing.get_mut(&k).filter(|slot| !slot.claimed) else { return };
    for header in slot.obs.due(Some(valid)) {
        slot.feed(core, k, trackers.get_mut(&k), header, None);
    }
}

/// The `issue` rows of the booking, once (nothing once the slot is claimed).
pub(super) fn write_issue_rows(core: &Core, device: usize, k: usize) {
    with_slot(core, device, k, |slot| slot.write_issue_rows(core, k));
}

/// The booking ended before anything was handed over, whoever its slot belongs to: its owner's rows (`radiated: false`) through the slot when it has one, directly when it was refused before it was begun
/// (it has none), and nothing when `Provider::stop` took the slot.
pub(super) fn cancelled(core: &Core, device: usize, k: usize, ports: impl Iterator<Item = usize>, cause: Cause) {
    let mut block = lock(core.replay_block(device));
    if block.closing.contains_key(&k) {
        close_in(core, &mut block, k, By::Unissued(cause));
    } else if !block.swept {
        write_cancelled(core, k, ports, cause);
    }
}

/// The owner read a halt off its stream's list: the slot keeps it, since `Provider::stop`'s peek no longer finds it (D4). Called under `streams`, where the halt was popped (the order is `streams` -> block).
pub(super) fn note_halt(core: &Core, device: usize, k: usize) {
    with_slot(core, device, k, |slot| slot.halted = true);
}

/// Closes stream `k`'s booking on `device`: the first to take the slot writes its rows and record, and a later one writes nothing. The owner's end removes the slot; the stop's leaves it claimed, for the
/// Run. Returns the tick the record was observed to end at, when the caller wrote it.
pub(crate) fn close(core: &Core, device: usize, k: usize, by: By) -> Option<i64> {
    close_in(core, &mut lock(core.replay_block(device)), k, by)
}

fn close_in(core: &Core, block: &mut ReplayBlock, k: usize, by: By) -> Option<i64> {
    let valid = block.valid_until();
    let ReplayBlock { closing, trackers, .. } = block;
    let slot = closing.get_mut(&k)?;
    if slot.claimed {
        return None;
    }
    let by_stop = matches!(by, By::Stop { .. });
    // A command admitted whose call has not returned is counted as handed over, as if recorded (Q10).
    if let Some(flight) = slot.in_flight.take() {
        let port = &mut slot.ports[flight.port];
        port.leases = port.leases.max(flight.ordinal);
        port.last_lease_end = port.last_lease_end.max(Some(flight.end));
        if flight.ordinal > slot.obs.count() {
            slot.obs.issued(flight.num, flight.end);
        }
    }
    // The stop's cause, in the order of the in-time paths (D4): a halt received before the loss keeps its precedence; an issued booking is `lost`, or ends as its settlement says (the shutdown's rule).
    let by = match by {
        By::Stop { lost, halted } if !(slot.issuing || slot.issued) => By::Unissued(if lost && !(halted || slot.halted) { Cause::Lost } else { Cause::Cancelled }),
        By::Stop { lost, .. } => {
            let (cause, error_tick, late) = slot.settle.unwrap_or((Cause::Stop, None, None));
            By::Owner { cause: if lost { Cause::Lost } else { cause }, error_tick, late }
        }
        owner => owner,
    };
    let observed = match by {
        By::Unissued(cause) => {
            slot.write_cancelled(core, k, cause);
            None
        }
        By::Owner { cause, error_tick, late } => {
            slot.write_issue_rows(core, k);
            slot.write_end(core, k, cause, error_tick, late, valid, trackers.get_mut(&k))
        }
        By::Stop { .. } => unreachable!("the stop's cause is chosen above"),
    };
    if by_stop {
        slot.claimed = true;
    } else {
        closing.remove(&k);
    }
    observed
}

/// `Provider::stop`'s sweep (UR-28d, D4, D5): every slot an owner left open, a detached owner's or a panicked one's, is closed by the stop, and each block is marked swept so that an owner that was inside `apply_values`
/// (no slot yet) begins nothing after it. Which slots are open is read under each block alone, the loss flag and each stream's unread halt under `streams` alone (the list is only peeked: its one reader stays the owner),
/// then each slot is closed under its block (the order is `streams` -> block -> `rec`; no device call). Accepted race: a loss published between the flag read and the close leaves an issued booking's cause `stop`
/// (the loss-after-the-claim case of D4).
pub(crate) fn sweep(core: &Core) {
    if core.description.replay.is_none() {
        return;
    }
    let open: Vec<(usize, usize)> = core
        .replay_blocks()
        .enumerate()
        .flat_map(|(device, block)| {
            let mut block = lock(block);
            block.swept = true;
            block.closing.iter().filter(|(_, slot)| !slot.claimed).map(|(&k, _)| (device, k)).collect::<Vec<_>>()
        })
        .collect();
    if open.is_empty() {
        return;
    }
    let (lost, halted) = {
        let streams = lock(&core.streams);
        (core.is_lost(), open.iter().map(|&(_, k)| streams.stream(stream_key(Dir::Tx, k)).book.list.halted()).collect::<Vec<_>>())
    };
    for (&(device, k), halted) in open.iter().zip(halted) {
        close(core, device, k, By::Stop { lost, halted });
    }
}
