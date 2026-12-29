//! uhd-tx for a Replay stream (UR-28, 8c-2b-3): the single-stream owner. A booking is uploaded in its order on the device link (`LinkQueue`), held until `issue_lead` before its start, claimed at the
//! issue edge, judged late against the declared device lead and handed to the device (the head of every port, then each port's first continuation). The repeat then runs on a lease of two commands
//! of about a second each (RM-40): each port's command is refilled when the one before it ends. A Stop, a refused issue or a report that ends a port settles every port that accepted a command (STOP,
//! its own UNDERFLOW, the zero play and its matched `BurstAck`) before the stream is `Idle`; a port that does not confirm by its deadline is unusable and refuses the next booking. The causes of an
//! ending and the Manifest rows are in `write_end`. One thread per stream, one `pass` per turn, no lock held across a device call (UR-3b); every device call goes through `ReplayCall` (UR-29).
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration as Wall;

use ezsdr_kernel::event::{ActionId, Severity};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::stream::{BurstTracker, LateOutcome};
use ezsdr_kernel::time::Rational;
use ezsdr_kernel::time::TimePoint;
use ezsdr_radio::kinds;
use ezsdr_radio::payloads::{TimeErrorCause, TimeErrorOutcome, TimeErrorPayload};
use ezsdr_radio::replay::{self, Span};
use ezsdr_radio::timeline::Channels;
use ezsdr_radio::x3xx::{REPLAY_ZERO_SAMPLES, ReplayTxTerms};
use serde_json::json;

use super::super::core::{Clock, Core, Locked, Streams, lock, stream_key};
use super::super::tx::{Held, TxCmd, report_cancelled};
use super::arm::check_record;
use super::block::{self, Why};
use super::call::ReplayCall;
use super::closing::{self, By, Closing};
use crate::device::{Device, DeviceError, Dir, Iq, TxCode};
use crate::replay::{PlayOutcome, Played, ReplayPlay};
use ezsdr_radio::replay::Dram;

/// One upload chunk in samples: 256 KiB of `sc16` (Q5, INFERRED).
const CHUNK_SAMPLES: usize = 65_536;
/// The longest a chunk's call waits (a host-time bound of the send): bounded apart from the whole upload's deadline, so that a stop never waits out a slow link (INFERRED).
const CHUNK_WAIT: Wall = Wall::from_millis(100);
/// The fixed part of the whole upload's deadline `3 x declared + 1 s` (INFERRED).
pub(super) const DEADLINE_FIXED: Wall = Wall::from_secs(1);
/// How long `Shutdown` lets the owner settle its ports, in host time: under `Provider::stop`'s join bound.
const SHUTDOWN_BOUND: Wall = Wall::from_millis(800);
/// How far before a command's computed end its chain's UNDERFLOW still shows the chain ran out of commands (INFERRED: the measured early offsets are 814-1342 ticks, 8c-3 bench item).
pub(super) const STARVE_TOL_NS: i64 = 100_000;
/// How close to the end of a port's last command a time read must be for a refill to be refused: the chain has run dry, or runs dry while the call is made, and a command accepted then would start
/// untimed and out of phase (INFERRED: one quantity, the call's latency; the early offsets of the dry edge are `STARVE_TOL_NS`'s, a different one; 8c-3 bench item).
pub(super) const REFILL_MARGIN_NS: i64 = 100_000;
/// How long the owner's drains may keep failing without a loss before the repeat is ended and stopped: a stream that cannot be watched is not left playing (INFERRED).
pub(super) const DRAIN_FAIL_NS: i64 = 10_000_000;
/// The refusal texts of a Replay booking, each in one place (R5 to R7, UR-39). Q3 option A, as the owner was shown the list on 2026-12-10: the texts the code gives, with R5 naming the port and the consequence.
pub(crate) mod text {
    /// R5: a booking on a radio one of whose ports did not confirm its stop.
    pub fn unusable(port: usize) -> String {
        format!("UR-21: Replay port {port} did not confirm its stop; the radio is not usable until the device is opened again")
    }
    /// R5 or its upload twin (UR-39): the text names the cause.
    pub fn unusable_for(port: usize, why: super::Why) -> String {
        match why {
            super::Why::Stop => unusable(port),
            super::Why::Upload => format!("UR-21: Replay port {port} could not be cleared of an unfinished upload; the radio is not usable until the device is opened again"),
            super::Why::Record => format!("UR-17: Replay port {port} did not stop recording; the radio is not usable until the device is opened again"),
            super::Why::Readout => format!("UR-17: Replay port {port} did not stop reading out; the radio is not usable until the device is opened again"),
        }
    }
    pub const NO_UPLOAD: &str = "UR-21: the repeated waveform has no upload";
    /// R6: an upload that was refused, with the reason the step gives.
    pub const UPLOAD_DEADLINE: &str = "UR-21: the upload did not finish within its deadline";
    pub fn upload_not_timed(message: &str) -> String {
        format!("UR-21: the upload could not be timed: {message}")
    }
    pub fn upload_not_begun(message: &str) -> String {
        format!("UR-21: the upload could not begin: {message}")
    }
    pub fn upload_failed(message: &str) -> String {
        format!("UR-21: the upload failed: {message}")
    }
    pub fn upload_not_checked(message: &str) -> String {
        format!("UR-21: the upload could not be checked: {message}")
    }
    /// R7: a play command the device did not take at the issue, with the port it was refused on.
    pub fn issue_no_time(port: usize, message: &str) -> String {
        format!("UR-21: the device's time could not be read for port {port}: {message}")
    }
    pub fn issue_queue_full(port: usize) -> String {
        format!("UR-21: the device's command queue was full for port {port}")
    }
    pub fn issue_refused(port: usize, message: &str) -> String {
        format!("UR-21: the device refused the repeat on port {port}: {message}")
    }
    /// A repeat late at the claim that its policy moves and that cannot be moved.
    pub const MOVE_CLOCK_RANGE: &str = "UR-21: the late repeat cannot be moved to a start that fits the transmit clock";
    pub const MOVE_OVERLAPS: &str = "UR-21: the moved start overlaps an accepted booking";
    pub const LATENESS_UNKNOWN: &str = "UR-21: the burst's lateness cannot be told on the transmit clock";
    /// A user's Stop that a port did not confirm, with no sign that the port ended (UR-28b).
    pub fn stop_unconfirmed(port: usize) -> String {
        format!(
            "UR-28b: transmit port {port} did not confirm your Stop and may still be transmitting. Close the session and connect again: opening the radio resets it. Until then the radio cannot be used."
        )
    }
    /// The same, of a port that reported its own end but could not be closed.
    pub fn stop_unclosed(port: usize) -> String {
        format!("UR-28b: transmit port {port} stopped transmitting, but the radio could not finish closing it. Close the session and connect again; until then the radio cannot be used.")
    }
}

/// Where the stream's one booking is (§2.2 of the plan). `Issuing` is inside one pass: no other thread observes it between a claim and the pass's end.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Phase {
    Idle,
    Uploading,
    Held,
    Issuing,
    Issued,
    /// A clean poll at or after `at + issue_lead` was seen: the repeat is observed to be playing (UR-28d).
    Live,
    Settling,
    Lost,
}

/// Why a booking ended (UR-28d): the label of an `end` row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Cause {
    /// A Stop (or `Provider::stop`) booked it.
    Stop,
    /// The device ended it: its memory ran dry with a successor queued, or an error it reported.
    Device,
    /// The chain ran out of commands: the owner did not refill in time.
    Starved,
    /// The repeat was late at the device and radiated from its own start.
    LateRadiated,
    /// The device was lost.
    Lost,
    /// Nothing was radiated by it (a Stop before the issue, a refused issue, a late drop), or only a partial issue was.
    Cancelled,
}

impl Cause {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Cause::Stop => "stop",
            Cause::Device => "device",
            Cause::Starved => "starved",
            Cause::LateRadiated => "late_radiated",
            Cause::Lost => "lost",
            Cause::Cancelled => "cancelled",
        }
    }

    /// The repeat ended on the device's side: no Stop booked it.
    fn ends(self) -> bool {
        matches!(self, Cause::Device | Cause::Starved | Cause::LateRadiated)
    }
}

/// UR-28d: why the UNDERFLOW at `u` ended a port's chain, from what the port was handed. A command whose call returned before `u` and that starts at or after it was certainly queued: the device's own
/// memory ran dry (`Device`). Otherwise the chain starved when `u` is within `tol` of the end of the last command that had returned before `u`; a command whose call returned at or after `u` is not counted
/// (it may have been accepted after the dry edge).
pub(crate) fn classify(history: &[Accepted], u: i64, tol: i64) -> Cause {
    let returned: Vec<&Accepted> = history.iter().filter(|a| a.kind == Kind::Lease && a.tick_after < u).collect();
    if returned.iter().any(|a| a.start >= u) {
        return Cause::Device;
    }
    match returned.last() {
        Some(last) if u.saturating_add(tol) >= last.end => Cause::Starved,
        _ => Cause::Device,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Lease,
    Zero,
}

/// A command the device accepted: expectations (`start`, `end`) and the device ticks read before and after the call. Never a verdict.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Accepted {
    pub kind: Kind,
    pub start: i64,
    pub end: i64,
    pub tick_before: i64,
    pub tick_after: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PortState {
    Idle,
    Running,
    /// STOPped at `t0` (the device tick read just before the call); only a report ticked at or after `t0` and drained after drain number `after` (read before the call) confirms it.
    Stopping {
        t0: i64,
        after: u64,
    },
    /// The zero play was issued after the tick `before`, with `drain` drains done before the call; only a `BurstAck` ticked at or after `before` and drained after `drain` closes the port (#142).
    Closing {
        before: i64,
        drain: u64,
    },
    Closed,
    Unusable,
}

pub(crate) struct PortRec {
    pub port: usize,
    /// The commands handed to the port, oldest first: the lease's last few and, in a settlement, the zero play. The one record of what the port was given.
    pub accepted: Vec<Accepted>,
    pub state: PortState,
    /// Lease commands accepted since the booking was issued: the next one's index (a sub-period part cycles with it).
    leases: u64,
    /// The STOP was confirmed but the zero play's time read failed: the zero play is made again on the next turn.
    zero_due: bool,
    /// The tick of the UNDERFLOW that confirmed this port's STOP or showed its chain dry: where its radiation observably ended.
    ended_at: Option<i64>,
}

impl PortRec {
    /// The lease is due a refill: the command before the last has ended (the chain holds two, RM-40).
    fn refill_due(&self, now: i64) -> bool {
        self.state == PortState::Running && self.accepted.len() >= 2 && now >= self.accepted[self.accepted.len() - 2].end
    }

    /// The port was idle from `u` on: every command accepted had returned before `u` and none starts at or after it (nothing was queued behind the one that ended), so nothing is left to stop. A chain that
    /// ran dry, and a DRAM that ran out in the last command, are both so.
    fn idle_at(&self, u: i64) -> bool {
        !self.accepted.is_empty() && self.accepted.iter().all(|a| a.tick_after < u && a.start < u)
    }
}

/// The booking being uploaded or played.
struct Active {
    held: Held,
    order: u64,
    /// Samples of the tiled upload per port, its bytes and its place in the DRAM.
    tile: u64,
    share: Vec<Span>,
    declared: i64,
    recorded: Vec<bool>,
    cursor: Vec<u64>,
    /// A send of this booking failed: the samples it handed over before failing are not in `cursor`.
    unknown_send: Option<usize>,
    deadline: Option<i64>,
    /// The device tick of the owner's first upload pass, with the booking at the head of the link queue: the upload's start on the link (the `upload` row's `started_at_tick`).
    started: i64,
    /// The drain count and the device tick when the repeat's first command was handed over: a stashed report of an earlier drain or tick is not this repeat's.
    since: (u64, i64),
    /// Every port's memory reported the whole waveform: nothing of the upload is left on a block's input.
    landed: bool,
}

struct Settle {
    /// The window `W` after the first STOP's tick (R3.3); `deadline` is set when that tick is read.
    w: i64,
    deadline: Option<i64>,
    /// The booking was refused: the reason, said when the ports are settled.
    refusal: Option<String>,
    /// Why it ended (UR-28d); a cause that is the device's own (`Cause::ends`) leaves the ledger and the stream's record as the repeat's end when the ports are settled.
    cause: Cause,
    /// The first TIME_ERROR's tick of a late repeat.
    error_tick: Option<i64>,
    /// The tick of the repeat's first TIME_ERROR, whatever the cause that ended it: a late head the owner read after a Stop is still counted from its error sample.
    late: Option<i64>,
    /// The late head was told, with a tick or without: once a repeat.
    told_late: bool,
    order: u64,
}

/// `ReplayTx::halt_or_lost` on the parts it reads, for a caller that holds a borrow of the owner's booking (the claim).
fn halt_or_lost_on(core: &Core, k: usize, streams: &Streams) -> bool {
    core.is_lost() || streams.stream(stream_key(Dir::Tx, k)).book.list.halted()
}

pub(crate) struct ReplayTx {
    core: Arc<Core>,
    k: usize,
    /// The device the stream lives on (RM-39) and whose block, link queue and ports its calls use.
    device: usize,
    cmds: Receiver<TxCmd>,
    clock: Option<Clock>,
    ports: Vec<PortRec>,
    phase: Phase,
    active: Option<Active>,
    settle: Option<Settle>,
    terms: ReplayTxTerms,
    channels: Channels,
    /// The device tick of the first of the drains that failed without a loss since the last that worked.
    drain_failed: Option<i64>,
    /// The port a settlement left unconfirmed by its STOP (not by an upload), and whether it had reported its end; taken when told.
    unconfirmed: Option<(usize, bool)>,
    /// A user's Stop was read while the ports were still to be settled.
    stop_owed: bool,
}

impl ReplayTx {
    pub fn new(core: Arc<Core>, k: usize, cmds: Receiver<TxCmd>, clock: Option<Clock>, channels: Channels) -> ReplayTx {
        let terms = core.description.replay.expect("a Replay radio");
        let ports = channels.iter().map(|port| PortRec { port: port as usize, accepted: Vec::new(), state: PortState::Idle, leases: 0, zero_due: false, ended_at: None }).collect();
        let device = channels.iter().next().map_or(0, |port| core.tx_place(port as usize).0);
        // The burst tracker the headers go through (UR-28d) lives in the block, with the closing state that feeds it.
        if let Some(clock) = clock {
            lock(core.replay_block(device)).trackers.insert(k, BurstTracker::new(clock.domain));
        }
        ReplayTx { core, k, device, cmds, clock, ports, phase: Phase::Idle, active: None, settle: None, terms, channels, drain_failed: None, unconfirmed: None, stop_owed: false }
    }

    pub fn run(mut self) {
        let host = self.core.device.host();
        loop {
            if let Ok(TxCmd::Shutdown) | Err(TryRecvError::Disconnected) = self.cmds.try_recv() {
                return self.shutdown();
            }
            if !self.pass() {
                host.sleep(Wall::from_micros(200));
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn terms(&self) -> ReplayTxTerms {
        self.terms
    }

    #[cfg(test)]
    pub(crate) fn phase(&self) -> Phase {
        self.phase
    }

    #[cfg(test)]
    pub(crate) fn ports(&self) -> &[PortRec] {
        &self.ports
    }

    /// `Provider::stop` after the Run's end was read from the list: the owner settles what it holds, within a host-time bound; a port it could not confirm keeps the device (R3.7).
    pub(crate) fn shutdown(mut self) {
        let host = self.core.device.host();
        let begun = host.now();
        // At least one turn: a booking or a halt the list still holds is read and cancelled (UR-26) even by an owner that is idle.
        loop {
            if !self.pass() {
                host.sleep(Wall::from_millis(1));
            }
            if matches!(self.phase, Phase::Idle | Phase::Lost) || host.now().saturating_sub(begun) >= SHUTDOWN_BOUND {
                break;
            }
        }
        // A repeat the bound ran out on still has its records to close: from what the owner saw (observed where every port that radiated confirmed, else expected), the ports unconfirmed (UR-28d, R3.7).
        if self.active.is_some() {
            match self.phase {
                Phase::Held | Phase::Uploading => self.cancelled_rows(Cause::Cancelled),
                Phase::Issuing | Phase::Issued | Phase::Live | Phase::Settling => {
                    let (cause, error_tick, late) = self.settle.as_ref().map_or((Cause::Stop, None, None), |settle| (settle.cause, settle.error_tick, settle.late));
                    self.write_end(cause, error_tick, late);
                }
                Phase::Idle | Phase::Lost => {}
            }
        }
        // UR-26: after a loss the list holds no halt for what is left (a loss pushes none, a Stop after it is dropped): every booking received and never issued is reported by `Provider::stop` and leaves the link queue.
        if self.core.is_lost() {
            self.cancel_remaining_at_shutdown();
        }
        // Whatever is not idle or lost now was not confirmed.
        let unconfirmed = !matches!(self.phase, Phase::Idle | Phase::Lost) || self.ports.iter().any(|rec| rec.state == PortState::Unusable);
        lock(self.core.replay_block(self.device)).set_unconfirmed((Dir::Tx, self.k), unconfirmed);
    }

    /// A halt is queued on the stream's list (a Stop, `Provider::stop` or the Run's end the owner has not read) or the device is lost: it wins over what the owner is about to do to its booking (RM-16, RM-41).
    fn halt_or_lost(&self, streams: &Streams) -> bool {
        halt_or_lost_on(&self.core, self.k, streams)
    }

    /// The bookings a loss left that no halt took (held, unread or begun and unissued) are reported by `Provider::stop` and leave the link queue, once; no device call (UR-26, UR-29).
    fn cancel_remaining_at_shutdown(&mut self) {
        self.drain_lost();
        let held = lock(&self.core.streams).stream_mut(stream_key(Dir::Tx, self.k)).book.cancel_all();
        self.report_cancelled(ezsdr_radio::CancelReason::ProviderStop, held);
    }

    /// One turn: the list, then the phase's step. True when the turn did something (the run loop's idle wait follows a false).
    pub(crate) fn pass(&mut self) -> bool {
        if self.core.is_lost() {
            self.enter_lost();
            return false;
        }
        let mut did = self.read_list();
        let step = match self.phase {
            Phase::Idle => self.begin(),
            Phase::Uploading => self.upload(),
            Phase::Held => self.issue_edge(),
            Phase::Issued | Phase::Live => self.running(),
            Phase::Settling => self.settle_step(),
            Phase::Issuing | Phase::Lost => Ok(false),
        };
        did |= self.guard(step);
        did
    }

    /// A loss is published and ends the owner's calls; any other error was handled by the step.
    fn guard(&mut self, step: Result<bool, DeviceError>) -> bool {
        match step {
            Ok(did) => did,
            Err(error) => {
                self.lose(&error);
                // An error that is not a loss is no work: the run loop sleeps before the turn is tried again.
                error.lost
            }
        }
    }

    fn lose(&mut self, error: &DeviceError) {
        if error.lost || self.core.is_lost() {
            self.core.publish_loss(error);
            self.enter_lost();
        } else {
            self.core.reject_note(json!({ "what": "replay_owner_error", "stream": self.k, "error": error.message }));
        }
    }

    /// The stream's list in receipt order: a booking is held, a halt cancels what was held before it and ends what the owner is doing (UR-21, UR-26).
    pub(super) fn read_list(&mut self) -> bool {
        let mut did = false;
        loop {
            let read = self.pop_list();
            match read {
                None => return did,
                Some(ezsdr_radio::staging::Read::Booking(held)) => {
                    lock(&self.core.streams).stream_mut(stream_key(Dir::Tx, self.k)).book.list.held.insert(held.k, held);
                }
                Some(ezsdr_radio::staging::Read::Halt { reason, cancelled, bound }) => {
                    let text = self.report_cancelled(reason, cancelled);
                    let step = self.halt(reason, text, bound);
                    self.guard(step);
                }
            }
            did = true;
        }
    }

    /// The next thing the stream's list holds, read under `streams`; a halt is noted in the closing slot in the same section (`Provider::stop`'s peek no longer sees it), and `halt_read` is a test's probe of the gap after it.
    fn pop_list(&self) -> Option<ezsdr_radio::staging::Read<Held>> {
        let (read, dropped) = {
            let mut streams = lock(&self.core.streams);
            let read = streams.stream_mut(stream_key(Dir::Tx, self.k)).book.read();
            if matches!(read, Some(ezsdr_radio::staging::Read::Halt { .. })) {
                closing::note_halt(&self.core, self.device, self.k);
            }
            // RM-44: where the list is found empty, all that can still be sent is held or the owner's, so what was dropped never is.
            let dropped = if read.is_none() { streams.sweep_dropped(self.k) } else { Vec::new() };
            (read, dropped)
        };
        for (action, outcome) in dropped {
            self.core.tell(None, action, outcome, None);
        }
        self.core.probe("halt_read", None);
        read
    }

    /// The bookings a read halt cancelled leave the link queue and are reported (UR-26); the halt's text.
    fn report_cancelled(&self, reason: ezsdr_radio::CancelReason, cancelled: BTreeMap<i64, Held>) -> &'static str {
        let text = if reason == ezsdr_radio::CancelReason::Stop { "UR-26: cancelled by Stop" } else { ezsdr_radio::RUN_ENDED };
        for held in cancelled.into_values() {
            self.leave_queue(held.order);
            report_cancelled(&self.core, held.who(), text, reason);
        }
        text
    }

    /// A lost device ends the owner's calls, not its reports (UR-26): the halts the list holds were received before the loss and cancel the bookings they were queued after, as without it: each is reported
    /// and leaves the link queue, the begun one too (its `end` rows `cancelled`), with no device call.
    fn drain_lost(&mut self) {
        loop {
            let read = self.pop_list();
            match read {
                None => return,
                Some(ezsdr_radio::staging::Read::Booking(held)) => {
                    lock(&self.core.streams).stream_mut(stream_key(Dir::Tx, self.k)).book.list.held.insert(held.k, held);
                }
                Some(ezsdr_radio::staging::Read::Halt { reason, cancelled, .. }) => {
                    let text = self.report_cancelled(reason, cancelled);
                    self.cancel_begun_at_loss(text, reason);
                }
            }
        }
    }

    /// The booking the owner had begun and not issued is cancelled by a halt read at a loss as `halt` cancels it, with no device call.
    fn cancel_begun_at_loss(&mut self, text: &str, reason: ezsdr_radio::CancelReason) {
        if !matches!(self.phase, Phase::Uploading | Phase::Held) {
            return;
        }
        let Some(active) = self.active.take() else { return };
        self.phase = Phase::Idle;
        self.cancelled_rows(Cause::Cancelled);
        self.leave_queue(Some(active.order));
        report_cancelled(&self.core, active.held.who(), text, reason);
    }

    fn leave_queue(&self, order: Option<u64>) {
        if let Some(order) = order {
            lock(&self.core.streams).replay.done(self.device, order);
        }
    }

    /// A halt reaches the booking the owner holds: before its issue it is cancelled (no RF: nothing was handed over), after it every port that accepted a command is stopped (F5). A booking cancelled before its issue is reported whether or not a restart answered lost (UR-26).
    fn halt(&mut self, reason: ezsdr_radio::CancelReason, text: &str, bound: Option<i64>) -> Result<bool, DeviceError> {
        // UR-28b: by the halt's own reason, for `Cause::Stop` is `Provider::stop`'s too.
        if reason == ezsdr_radio::CancelReason::Stop {
            match self.phase {
                Phase::Issuing | Phase::Issued | Phase::Live | Phase::Settling => self.stop_owed = true,
                Phase::Idle | Phase::Uploading | Phase::Held | Phase::Lost => self.tell_stop(),
            }
        }
        match self.phase {
            Phase::Uploading | Phase::Held => {
                // Before the restarts, which may find a loss: the burst is refused or the loss's, never both (RM-44).
                if let Some(active) = &self.active {
                    report_cancelled(&self.core, active.held.who(), text, reason);
                }
                self.cancel_before_issue()?;
                Ok(true)
            }
            Phase::Issuing | Phase::Issued | Phase::Live => {
                // A user Stop's deadline is the Stop term its own receipt carries (`max(s, at) + W`, RM-40); the Provider's own stop and every STOP the owner makes itself count from the owner's own tick, or from `at` when the
                // repeat has not started (`stop_ports`, R3.3).
                self.begin_settle(Cause::Stop, None, None, if reason == ezsdr_radio::CancelReason::Stop { bound } else { None })
            }
            Phase::Settling | Phase::Idle | Phase::Lost => Ok(false),
        }
    }

    /// UR-28b: a user's Stop that a port of this stream did not confirm, told once; it names no Action.
    fn tell_stop(&mut self) {
        if let Some((port, ended)) = self.unconfirmed.take() {
            let reason = if ended { text::stop_unclosed(port) } else { text::stop_unconfirmed(port) };
            self.core.command_rejected(None, "stop", &reason);
        }
    }

    // ---------------------------------------------------------------- Idle -> Uploading

    /// `Provider::stop` took this stream's closing state or swept its block: nothing is begun and the booking stays in the list for the shutdown (UR-26).
    fn stop_took_closing(&self) -> bool {
        let block = lock(self.core.replay_block(self.device));
        block.swept || block.closing.get(&self.k).is_some_and(|slot| slot.claimed)
    }

    /// A held booking, the earliest first, begins its upload; a port that did not confirm its stop refuses it (R5).
    pub(super) fn begin(&mut self) -> Result<bool, DeviceError> {
        if self.clock.is_none() {
            return Ok(false);
        }
        // `Provider::stop` took this stream's closing state: nothing is begun and the booking stays in the list for the shutdown (UR-26); the claimed slot stays for the Run (8c-3).
        if self.stop_took_closing() {
            return Ok(false);
        }
        let key = stream_key(Dir::Tx, self.k);
        let (dram, share_samples) = {
            let block = lock(self.core.replay_block(self.device));
            (block.dram.clone(), self.core.description.repeat_max_samples)
        };
        let Some(dram) = dram else { return Ok(false) };
        let held = {
            let mut streams = lock(&self.core.streams);
            let held = &mut streams.stream_mut(key).book.list.held;
            held.keys().next().copied().and_then(|k| held.remove(&k))
        };
        let Some(held) = held else { return Ok(false) };
        let Some(order) = held.order else {
            self.core.reject_note(json!({ "what": "replay_owner_error", "stream": self.k, "error": "a booking with no order" }));
            return Ok(true);
        };
        // The radio is unusable once any Replay port of the radio, on any device, did not confirm its stop, this stream's or another's.
        let unusable = self.core.unusable_port().or_else(|| self.ports.iter().find(|rec| rec.state == PortState::Unusable).map(|rec| (rec.port, Why::Stop)));
        if let Some((port, why)) = unusable {
            // A halt queued or a loss published since the turn began owns the booking (RM-16, UR-26): it stays in the list for it.
            let core = self.core.clone();
            let mut streams = lock(&core.streams);
            if self.halt_or_lost(&streams) {
                streams.stream_mut(key).book.list.held.insert(held.k, held);
                return Ok(false);
            }
            self.refuse_unstarted(Some(streams), order, held.k, held.who(), text::unusable_for(port, why));
            return Ok(true);
        }
        let len = held.waveform_len as u64;
        let (Some(tile), Some(bytes)) = (replay::tile_samples(len, share_samples), replay::upload_bytes(len, share_samples, self.ports.len() as u64)) else {
            self.refuse_unstarted(None, order, held.k, held.who(), text::NO_UPLOAD.to_owned());
            return Ok(true);
        };
        // Staged values (RM-21): the radio is idle here (the last repeat is settled), so the booking's snapshot goes to the device before this repeat is uploaded, and long before its issue.
        let applied = match self.apply_values(&held) {
            Err(error) if error.lost || error.abandoned() => {
                // The booking stays in the list: a halt read at the loss, the Stop or the shutdown reports it (UR-26).
                lock(&self.core.streams).stream_mut(key).book.list.held.insert(held.k, held);
                return if error.lost { Err(error) } else { Ok(false) };
            }
            other => other,
        };
        // The sweep may have passed while the owner was inside `apply_values` (no slot, so no tombstone): whatever `apply_values` answered, nothing is written and the booking goes back to the list for the shutdown (UR-26).
        if lock(self.core.replay_block(self.device)).swept {
            lock(&self.core.streams).stream_mut(key).book.list.held.insert(held.k, held);
            return Ok(false);
        }
        if let Err(error) = applied {
            self.refuse_unstarted(None, order, held.k, held.who(), error.message);
            return Ok(true);
        }
        let share = self.ports.iter().map(|rec| dram.shares[self.core.tx_place(rec.port).1]).collect();
        let declared = self.core.ticks(super::declared_upload_ns(&self.terms, bytes));
        let n = self.ports.len();
        let slot = Closing::new(self.clock.expect("checked"), &held, self.ports.iter().map(|rec| rec.port));
        // The sweep may have passed while the owner was inside `apply_values`: it left no tombstone for a slot that did not exist, so its flag says so. The booking goes back to the list for the shutdown (UR-26).
        {
            let mut block = lock(self.core.replay_block(self.device));
            if block.swept {
                drop(block);
                lock(&self.core.streams).stream_mut(key).book.list.held.insert(held.k, held);
                return Ok(false);
            }
            block.closing.insert(self.k, slot);
        }
        self.active =
            Some(Active { held, order, tile, share, declared, recorded: vec![false; n], unknown_send: None, cursor: vec![0; n], deadline: None, started: 0, since: (0, i64::MIN), landed: false });
        self.phase = Phase::Uploading;
        Ok(true)
    }

    /// The booking's values go to the device when it does not hold their generation (R4, UR-12): untimed, outside any repeat. A refused configure refuses the booking (R5) and the device then holds none.
    fn apply_values(&self, held: &Held) -> Result<(), DeviceError> {
        let (Some(generation), Some(clock)) = (held.settings.generation(), self.clock) else { return Ok(()) };
        let key = stream_key(Dir::Tx, self.k);
        if lock(&self.core.streams).stream(key).configured == Some(generation) {
            return Ok(());
        }
        let result = held.settings.configure_tx(&self.core, self.channels, self.k, self.core.mcr as f64 / clock.n as f64);
        lock(&self.core.streams).note_tx_configure(key, generation, &result, self.core.is_lost());
        result
    }

    /// A booking the owner gave up, dropped or refused leaves the ledger, the declared link schedule and the stream's overlap record (RM-15, C6), in one section. The record piece goes only while the ledger
    /// still holds the booking: a Stop that cancelled it has cleared the record already, and a later booking at the same start owns that piece now.
    fn give_back(&self, order: u64, start: i64, close_at: Option<i64>) {
        self.give_back_in(&mut lock(&self.core.streams), order, start, close_at);
    }

    /// `give_back` in a section of the streams lock the caller holds (a refusal checks for a halt or a loss and gives the booking back in one section).
    fn give_back_in(&self, streams: &mut Streams, order: u64, start: i64, close_at: Option<i64>) {
        let now = self.core.now();
        // The record of a Run that has ended or a device that was lost is not rewritten (RM-16): `Provider::stop` and a loss leave the ledger entry, which only a Stop removes. A repeat settling across
        // `Provider::stop` reaches here with its `close_at`, which would lower the end's `until` and ended regions.
        if streams.replay.holds(order) && !streams.ended {
            let stream = streams.stream_mut(stream_key(Dir::Tx, self.k));
            // A repeat the device ended did radiate: its record ends at the end the device reported (`close_at`), by the Replay Stop rule (no host close margin: `stop_decision` of a Stop that radiated nothing
            // more), and keeps its radiated span. A booking refused or never started leaves the record (RM-15).
            if let Some(at) = close_at {
                if let Some(clock) = stream.clock {
                    if let Some(reach) = super::reach(&self.core, &self.terms, clock, at, None) {
                        let decision = super::stop_decision(None, clock, false, at, reach);
                        stream.book.stop_played((decision.bound, decision.region), i64::MAX);
                    }
                }
            } else {
                stream.book.drop_piece(start, None);
            }
        }
        streams.replay.dropped(order, now, super::chunk_hold(&self.core, &self.terms));
    }

    /// A booking that never reached the device: out of the ledger and the queue, a rejected command with its id. `streams` is the section the caller checked for a halt or a loss in, when it did.
    fn refuse_unstarted(&mut self, streams: Option<Locked<'_, Streams>>, order: u64, start: i64, who: (Option<ActionId>, bool), reason: String) {
        let mut streams = streams.unwrap_or_else(|| lock(&self.core.streams));
        self.give_back_in(&mut streams, order, start, None);
        streams.replay.done(self.device, order);
        let refusal = streams.take_refusal(who);
        drop(streams);
        self.cancelled_rows(Cause::Cancelled);
        self.core.tell_refusal(refusal, &reason);
    }

    // ---------------------------------------------------------------- Uploading

    fn upload(&mut self) -> Result<bool, DeviceError> {
        let call = ReplayCall::new(&self.core, self.device);
        let Some(active) = self.active.as_mut() else { return Ok(false) };
        if !lock(&self.core.streams).replay.is_head(self.device, active.order, self.core.now()) {
            return Ok(false);
        }
        let now = match call.now() {
            Ok(now) => now,
            Err(error) if error.lost => return Err(error),
            Err(error) => return self.refuse_upload(text::upload_not_timed(&error.message)),
        };
        if active.deadline.is_none() {
            active.started = now;
        }
        let deadline = *active.deadline.get_or_insert(now.saturating_add(active.declared.saturating_mul(3)).saturating_add(self.core.ticks(DEADLINE_FIXED.as_nanos() as i64)));
        if now > deadline {
            return self.refuse_upload(text::UPLOAD_DEADLINE.to_owned());
        }
        let dram = lock(self.core.replay_block(self.device)).dram.clone().expect("arm planned the DRAM");
        let bytes = active.tile * 4;
        for i in 0..self.ports.len() {
            let port = self.ports[i].port;
            if !active.recorded[i] {
                if let Err(reason) = check_record(&dram, active.share[i].start, bytes, false) {
                    return self.refuse_upload(format!("UR-21: {reason}"));
                }
                match call.record(port, active.share[i].start, bytes) {
                    Ok(()) => active.recorded[i] = true,
                    Err(error) if error.lost => return Err(error),
                    Err(error) => return self.refuse_upload(text::upload_not_begun(&error.message)),
                }
                return Ok(true);
            }
            if active.cursor[i] < active.tile {
                let wave = &active.held.waveform()[i];
                let n = (active.tile - active.cursor[i]).min(CHUNK_SAMPLES as u64) as usize;
                let chunk: Vec<Iq> = (0..n).map(|j| wave[((active.cursor[i] + j as u64) % wave.len() as u64) as usize]).collect();
                match call.send(port, &chunk, CHUNK_WAIT) {
                    Ok(sent) => active.cursor[i] += sent as u64,
                    Err(error) if error.lost => return Err(error),
                    Err(error) => {
                        // A send refused before the call put nothing on the wire; any other may have handed over bytes that are not counted (UR-13d).
                        if error.reached {
                            active.unknown_send = Some(i);
                        }
                        return self.refuse_upload(text::upload_failed(&error.message));
                    }
                }
                return Ok(true);
            }
        }
        // Everything is sent: each port's memory must hold it in full before the booking is held (UR-13d: a send returning is not a landed write).
        for rec in &self.ports {
            match call.fullness(rec.port) {
                Ok(landed) if landed == bytes => {}
                Ok(_) => return Ok(false),
                Err(error) if error.lost => return Err(error),
                Err(error) => return self.refuse_upload(text::upload_not_checked(&error.message)),
            }
        }
        active.landed = true;
        // The completion is the tick read after the last fullness check that found the memory full: judged against the deadline and written as the finish, so a check that returns late is not credited as on time.
        let done = match call.now() {
            Ok(done) => done,
            Err(error) if error.lost => return Err(error),
            Err(error) => return self.refuse_upload(text::upload_not_timed(&error.message)),
        };
        let Some(active) = self.active.as_mut() else { return Ok(false) };
        if done > deadline {
            // The memory holds everything (nothing is left on the input to flush): the refusal is for the time only.
            return self.refuse_upload(text::UPLOAD_DEADLINE.to_owned());
        }
        let order = active.order;
        let (hash, tile, started) = (hash_text(active.held.open.waveform_hash), active.tile, active.started);
        // The rows and the finish tick are the slot's, written only while the owner holds it (the stop wrote the booking's rows, or will).
        closing::with_slot(&self.core, self.device, self.k, |slot| {
            slot.upload_done = done;
            for rec in &self.ports {
                self.core.replay_row(json!({ "row": "upload", "stream": self.k, "port": rec.port, "waveform_hash": hash, "bytes": tile * 4, "started_at_tick": started, "finished_at_tick": done }));
            }
        });
        self.leave_queue(Some(order));
        self.phase = Phase::Held;
        Ok(true)
    }

    /// An upload that failed or ran out of time: every record begun is restarted, the booking leaves the queue and the ledger, and its command is rejected with its id.
    fn refuse_upload(&mut self, reason: String) -> Result<bool, DeviceError> {
        self.refuse_upload_in(None, reason)
    }

    /// `refuse_upload` with the section of the streams lock the caller checked for a halt or a loss in (the booking is given back in it).
    fn refuse_upload_in(&mut self, streams: Option<Locked<'_, Streams>>, reason: String) -> Result<bool, DeviceError> {
        let who = self.active.as_ref().map_or((None, false), |active| active.held.who());
        let core = self.core.clone();
        let mut streams = streams.unwrap_or_else(|| lock(&core.streams));
        let refusal = streams.take_refusal(who);
        let cancelled = self.cancel_in(Some(streams));
        self.core.tell_refusal(refusal, &reason);
        cancelled?;
        Ok(true)
    }

    /// The booking is given up before anything was issued: each begun record restarted (RM-16), its place in the link queue and the ledger given back.
    fn cancel_before_issue(&mut self) -> Result<(), DeviceError> {
        self.cancel_in(None)
    }

    fn cancel_in(&mut self, streams: Option<Locked<'_, Streams>>) -> Result<(), DeviceError> {
        let Some(active) = self.leave_ledger(streams) else { return Ok(()) };
        self.cancelled_rows(Cause::Cancelled);
        self.restart_ports(active)
    }

    /// The booking leaves the owner, the ledger and the queue, which holds the link until the tombstone's instant (RM-40), in one section of the streams lock: the caller's, when it checked for a halt or a
    /// loss in it. Returns the booking for `restart_ports`.
    fn leave_ledger(&mut self, streams: Option<Locked<'_, Streams>>) -> Option<Active> {
        let active = self.active.take()?;
        self.phase = Phase::Idle;
        let mut streams = streams.unwrap_or_else(|| lock(&self.core.streams));
        self.give_back_in(&mut streams, active.order, active.held.k, None);
        streams.replay.done(self.device, active.order);
        Some(active)
    }

    /// Each begun record of a booking given up is restarted (no call after a loss).
    fn restart_ports(&mut self, active: Active) -> Result<(), DeviceError> {
        // An upload whose memory reported full has all its samples in it; any other that sent something may still have samples on the block's input (UR-13d).
        let held = active.landed;
        // The port whose send is unknown is marked unusable first: the drains of the others, which can take a bound each, then run with the radio already refusing.
        let mut order: Vec<usize> = (0..self.ports.len()).collect();
        order.sort_by_key(|&i| active.unknown_send != Some(i));
        for i in order {
            if !active.recorded[i] {
                continue;
            }
            let port = self.ports[i].port;
            let result = if !held && active.unknown_send == Some(i) {
                self.set_unclear(port, active.cursor[i] * 4, "the send failed after it may have reached the device")
            } else if !held && active.cursor[i] > 0 {
                self.land_input(port, active.cursor[i] * 4)
            } else {
                ReplayCall::new(&self.core, self.device).restart(port)
            };
            match result {
                // A loss ends the owner's calls: the other ports get none (the booking left the queue in `leave_ledger`).
                Err(error) if error.lost => return Err(error),
                Err(error) => self.core.reject_note(json!({ "what": "replay_restart", "port": port, "error": error.message })),
                Ok(()) => {}
            }
        }
        Ok(())
    }

    /// A cancelled upload's record, restarted only once every sample it was handed has landed (UR-13d, UR-28b): a restart resets the address and counters but keeps what is still queued on the block's
    /// input, which would land in the next waveform's record. The fullness counts the words written to the memory, the block stalls rather than drops, and a sent chunk lands within one chunk's link time (VERIFIED
    /// `axis_replay.v:626,693,755`; the transport's bound is INFERRED), so a fullness of `sent` bytes proves nothing of this record is left on the input. A fullness that does not get there within `C` plus one chunk's
    /// link time, or a device read that fails on the way, leaves the input unproven: the port is unusable (`set_unclear`). The link queue, not the drain, passes the link on at `freed`.
    fn land_input(&mut self, port: usize, sent: u64) -> Result<(), DeviceError> {
        let call = ReplayCall::new(&self.core, self.device);
        let host = self.core.device.host();
        let bound = self.core.ticks(super::declared_upload_ns(&self.terms, replay::UPLOAD_CHUNK_BYTES));
        let drained = (|| -> Result<bool, DeviceError> {
            let until = call.now()?.saturating_add(bound);
            loop {
                let last = call.fullness(port)?;
                if last >= sent {
                    return Ok(true);
                }
                let now = call.now()?;
                if now >= until {
                    return Ok(false);
                }
                host.sleep(Wall::from_micros(200));
            }
        })();
        match drained {
            Ok(true) => call.restart(port),
            Ok(false) => self.set_unclear(port, sent, "the fullness did not reach the bytes sent within the bound"),
            Err(error) if error.lost => Err(error),
            Err(error) => self.set_unclear(port, sent, &format!("a device read failed: {}", error.message)),
        }
    }

    /// The cancelled upload's input cannot be proven clear: the port is unusable, and with it every Replay booking of the radio (UR-39), until the device is opened again; the record is restarted all the same.
    fn set_unclear(&mut self, port: usize, sent: u64, why: &str) -> Result<(), DeviceError> {
        self.core.reject_note(json!({ "what": "replay_input_not_landed", "port": port, "sent_bytes": sent, "why": why }));
        if let Some(i) = self.ports.iter().position(|rec| rec.port == port) {
            self.ports[i].state = PortState::Unusable;
        }
        lock(self.core.replay_block(self.device)).set_unusable((Dir::Tx, self.k), Some((port, Why::Upload)));
        ReplayCall::new(&self.core, self.device).restart(port)
    }

    // ---------------------------------------------------------------- Held -> Issuing -> Issued

    /// The issue edge: at `issue_due` the owner claims the booking (no Stop booked before the claim), judges it against the declared device lead and issues it.
    pub(super) fn issue_edge(&mut self) -> Result<bool, DeviceError> {
        let (Some(clock), Some(at_k)) = (self.clock, self.active.as_ref().map(|active| active.held.k)) else { return Ok(false) };
        let Some(due) = clock.try_instant(at_k).and_then(|at| at.checked_sub(self.core.ticks(self.terms.tx_issue_lead_ns))) else { return Ok(false) };
        let call = ReplayCall::new(&self.core, self.device);
        let now = call.now()?;
        if now < due {
            return Ok(false);
        }
        // The radio is unusable once any Replay port of the radio, on any device, did not confirm its stop (UR-39, R5), also one that went unusable after this booking was uploaded: nothing is issued.
        let unusable = self.core.unusable_port();
        if let Some((port, why)) = unusable {
            // A halt queued or a loss published since the time was read owns the booking: the refusal waits for it (RM-16, UR-26).
            let core = self.core.clone();
            let streams = lock(&core.streams);
            if self.halt_or_lost(&streams) {
                return Ok(false);
            }
            return self.refuse_upload_in(Some(streams), text::unusable_for(port, why));
        }
        // The claim, in one section of the streams lock (no device call inside): a Stop booked before it is read first and cancels the booking; one booked after it finds the booking claimed, so a Stop
        // radiates exactly when a play was handed over. The lateness is judged on the device's time read above.
        let active = self.active.as_mut().expect("held");
        let target = clock.try_instant(at_k).unwrap_or(i64::MIN);
        let verdict =
            super::claim_floor(&self.core, clock, now).map(|floor| (floor, replay::late_outcome(active.held.policy, at_k, floor, target, |behind| self.core.late_by_in(self.core.root, behind))));
        let core = self.core.clone();
        let mut streams = lock(&core.streams);
        // A halt wins (RM-16, RM-41): a Stop queued, or a loss (`Streams::end` pushes no halt for it) published since the time was read, leaves the booking to be cancelled and the record as it is.
        if halt_or_lost_on(&self.core, self.k, &streams) {
            return Ok(false);
        }
        self.core.probe("replay_claim", Some(&streams));
        // RM-14: the start a send-asap move takes: the floor's sample, or for an on-time repeat the first period counted from its instant at or after it, with the lateness from that instant.
        let moved_start = |floor: replay::StartFloor, late_by| {
            if !active.held.on_time {
                return clock.try_instant(floor.k).map(|_| (floor.k, late_by));
            }
            let next = ezsdr_radio::staging::repeat_boundary(active.held.k, active.held.waveform_len as i64, floor.k)?;
            // The new start and its issue edge fit the clock, or the burst is dropped as for any start that does not.
            clock.try_instant(next)?.checked_sub(self.core.ticks(self.terms.tx_issue_lead_ns))?;
            let t = active.held.target.ticks_in(clock.domain).ok()?;
            Some((next, self.core.late_by(clock, next.checked_sub(t)?).ok()?))
        };
        let moved = match verdict {
            Some((floor, Ok(LateOutcome::SendAsap { late_by }))) => moved_start(floor, late_by),
            _ => None,
        };
        let late_by = match verdict {
            Some((_, Ok(LateOutcome::OnTime {}))) => None,
            Some((_, Ok(LateOutcome::SendAsap { .. }))) if moved.is_some() => {
                let (next, late_by) = moved.expect("checked");
                // The record follows the booking (a refused move drops its piece, RM-14) and so do the ledger and the booking itself (carry-in m1).
                let (old, order, id) = (active.held.k, active.order, active.held.settings.action());
                if streams.stream_mut(stream_key(Dir::Tx, self.k)).book.move_start(id, old, next, None, None, |_, _| Ok(())).is_err() {
                    // The refused move dropped the record's piece; the ledger entry goes in the same section.
                    streams.replay.dropped(order, self.core.now(), super::chunk_hold(&self.core, &self.terms));
                    return self.refuse_late(streams, Some(late_by), text::MOVE_OVERLAPS.to_owned());
                }
                active.held.k = next;
                streams.replay.moved(order, next);
                Some(late_by)
            }
            Some((_, Ok(LateOutcome::SendAsap { late_by }))) => {
                return self.refuse_late(streams, Some(late_by), text::MOVE_CLOCK_RANGE.to_owned());
            }
            Some((_, Ok(late))) => {
                return self.drop_late(streams, late);
            }
            Some((_, Err(error))) => {
                return self.refuse_late(streams, None, format!("UR-21: {error}"));
            }
            None => {
                return self.refuse_late(streams, None, text::LATENESS_UNKNOWN.to_owned());
            }
        };
        // RM-14: an on-time repeat moved a period ahead may not be due yet: it stays held, unclaimed, until its new issue edge, and a Stop before that cancels it.
        let waits =
            late_by.is_some() && active.held.on_time && clock.try_instant(active.held.k).and_then(|at| at.checked_sub(self.core.ticks(self.terms.tx_issue_lead_ns))).is_some_and(|due| now < due);
        if waits {
            let (moved_to, late_by) = (active.held.k, late_by.expect("checked"));
            drop(streams);
            closing::with_slot(&self.core, self.device, self.k, |slot| slot.moved(moved_to, late_by));
            self.moved_time_error(late_by);
            return Ok(true);
        }
        streams.replay.claim(active.order);
        let moved_to = active.held.k;
        self.phase = Phase::Issuing;
        drop(streams);
        // The slot follows: the claim-time move (the record counts from the moved start) and the issue begun (a close from here on is the issue's).
        closing::with_slot(&self.core, self.device, self.k, |slot| {
            slot.issuing = true;
            if let Some(late_by) = late_by {
                slot.moved(moved_to, late_by);
            }
        });
        if let Some(late_by) = late_by {
            self.moved_time_error(late_by);
        }
        self.issue(clock)
    }

    /// The `TIME_ERROR { send_asap }` of a move at the claim, with the new start (RM-11).
    fn moved_time_error(&self, late_by: ezsdr_kernel::time::Duration) {
        let Some(active) = self.active.as_ref() else { return };
        let starts_at = self.clock.map(|clock| TimePoint::new(clock.domain, active.held.k));
        self.time_error_at(active.held.target, TimeErrorOutcome::SendAsap, late_by, starts_at);
    }

    fn time_error_at(&self, target: TimePoint, outcome: TimeErrorOutcome, late_by: ezsdr_kernel::time::Duration, starts_at: Option<TimePoint>) {
        let payload =
            serde_json::to_value(TimeErrorPayload { cause: TimeErrorCause::Late, outcome, late_by_ns: late_by.ticks_in(ClockDomainId::HOST_MONOTONIC).ok(), target, resumes_at: None, starts_at })
                .expect("a payload");
        self.core.emit_at(&self.core.stream_node(Dir::Tx, self.k), kinds::TIME_ERROR, Severity::Error, payload, self.core.event_time(self.clock.map(|c| c.domain), self.core.now()));
    }

    /// A booking late at the claim, or of unknown lateness (`late_by` none), that the policy does not drop and the radio cannot play: refused by name, with `TIME_ERROR { refused }` when it is late.
    fn refuse_late(&mut self, mut streams: Locked<'_, Streams>, late_by: Option<ezsdr_kernel::time::Duration>, reason: String) -> Result<bool, DeviceError> {
        let Some((target, who)) = self.active.as_ref().map(|active| (active.held.target, active.held.who())) else { return Ok(false) };
        let refusal = streams.take_refusal(who);
        let left = self.leave_ledger(Some(streams));
        if let Some(late_by) = late_by {
            self.time_error_at(target, TimeErrorOutcome::Refused, late_by, None);
        }
        self.core.tell_refusal(refusal, &reason);
        if let Some(active) = left {
            self.cancelled_rows(Cause::Cancelled);
            self.restart_ports(active)?;
        }
        Ok(true)
    }

    /// A booking too late at the claim whose policy drops it (or whose plan was violated): nothing was handed over; the burst is told late and the booking leaves the ledger.
    fn drop_late(&mut self, streams: Locked<'_, Streams>, late: LateOutcome) -> Result<bool, DeviceError> {
        let (outcome, late_by) = match late {
            LateOutcome::PlanViolation { late_by } => (TimeErrorOutcome::PlanViolation, late_by),
            LateOutcome::Drop { late_by } => (TimeErrorOutcome::Drop, late_by),
            LateOutcome::SendAsap { .. } | LateOutcome::OnTime {} => return Ok(false),
        };
        // The claim section the caller checked for a halt or a loss in gives the booking back; the reports follow outside the lock.
        let target = self.active.as_ref().map(|active| active.held.target);
        let left = self.leave_ledger(Some(streams));
        if let Some(target) = target {
            self.time_error_at(target, outcome, late_by, None);
        }
        self.core.reject_note(json!({ "kind": "tx_burst", "reason": "UR-21: the late policy dropped the burst" }));
        if let Some(active) = left {
            self.cancelled_rows(Cause::Cancelled);
            self.restart_ports(active)?;
        }
        Ok(true)
    }

    /// Lease command `j` of the booking on port `i` (RM-40): whole periods of the tiled buffer, about a second of them, or, for a period over a second, the `j`th part of the period in turn.
    /// Returns the DRAM offset and buffer bytes of the command and its samples.
    fn lease_command(&self, clock: Clock, i: usize, j: u64) -> (u64, u64, u64) {
        let active = self.active.as_ref().expect("a booking");
        let len = active.held.waveform_len as u64;
        let rate = Rational::new(u64::try_from(self.core.ticks(1_000_000_000)).unwrap_or(1).max(1), u64::try_from(clock.n).unwrap_or(1).max(1)).expect("a rate");
        match replay::sub_period_parts(len, rate).filter(|parts| parts.len() > 1) {
            Some(parts) => {
                let part = parts[(j % parts.len() as u64) as usize];
                (active.share[i].start + part.start * 4, part.len * 4, part.len)
            }
            None => (active.share[i].start, active.tile * 4, replay::periods_per_command(len, rate) * len),
        }
    }

    /// Hands lease command `j` to port `i`: the head carries `at`, a continuation none. The command is recorded with the device ticks read before and after the call; its expected span follows the
    /// port's last command (`begin`). A play this stream's own device answered lost is recorded too (it may hold it, Q10), and a time read after the call that fails leaves the tick after it unknown (`i64::MAX`: the
    /// command may have been accepted after any dry edge).
    fn play_lease(&mut self, clock: Clock, i: usize, at: Option<i64>, begin: i64, before: i64) -> Result<Played, DeviceError> {
        let call = ReplayCall::new(&self.core, self.device);
        let (offset_bytes, buffer_bytes, num) = self.lease_command(clock, i, self.ports[i].leases);
        let play = ReplayPlay { port: self.ports[i].port, offset_bytes, buffer_bytes, num_samps: num, at, eob: false };
        let end = begin.saturating_add((num as i64).saturating_mul(clock.n));
        let (core, device, k) = (self.core.clone(), self.device, self.k);
        // The command is marked in flight once the `Bundle` admitted the call, and not made at all when `Provider::stop` took the booking's closing state (D2a, D6).
        let outcome = match call.play_marked(&play, || closing::mark(&core, device, k, i, end, num)) {
            Ok(Played::Claimed) => return Ok(Played::Claimed),
            Err(error) => {
                // An error of the call itself, a loss or not, leaves it unknown whether the device holds the command, so the port is taken to hold it and is stopped. Only a call refused before it was handed over proves nothing was taken. When it was taken is unknown as well: an UNDERFLOW of the command before shows no end of it.
                if error.reached {
                    self.record_lease(clock, i, begin, before, i64::MAX, num);
                } else {
                    self.clear_in_flight();
                }
                return Err(error);
            }
            Ok(Played::Done(outcome)) => outcome,
        };
        if outcome == PlayOutcome::Queued {
            let after = match call.now() {
                Ok(after) => after,
                Err(error) if error.lost => {
                    self.record_lease(clock, i, begin, before, i64::MAX, num);
                    return Err(error);
                }
                Err(_) => i64::MAX,
            };
            self.record_lease(clock, i, begin, before, after, num);
        } else {
            self.clear_in_flight();
        }
        Ok(Played::Done(outcome))
    }

    /// The play was not taken by the device (refused, full, not reached): the command is no longer in flight.
    fn clear_in_flight(&self) {
        closing::with_slot(&self.core, self.device, self.k, |slot| slot.in_flight = None);
    }

    fn record_lease(&mut self, clock: Clock, i: usize, begin: i64, before: i64, after: i64, num: u64) {
        let end = begin.saturating_add((num as i64).saturating_mul(clock.n));
        let rec = &mut self.ports[i];
        rec.accepted.push(Accepted { kind: Kind::Lease, start: begin, end, tick_before: before, tick_after: after });
        // The lease keeps its last commands: what a refill and an ending are judged from.
        if rec.accepted.len() > 4 {
            rec.accepted.remove(0);
        }
        rec.state = PortState::Running;
        rec.leases += 1;
        // The stream's span is its longest port's: the command is new to the record when this port is the first to be given it (UR-28d).
        closing::with_slot(&self.core, self.device, self.k, |slot| {
            slot.in_flight = None;
            let port = &mut slot.ports[i];
            port.leases += 1;
            port.last_lease_end = Some(end);
            if port.leases > slot.obs.count() {
                slot.obs.issued(num, end);
            }
        });
    }

    /// The commands of the booking: every port's head (timed, the same `at`), then every port's first continuation. A refusal or an error on any call settles the ports that accepted one.
    fn issue(&mut self, clock: Clock) -> Result<bool, DeviceError> {
        let active = self.active.as_ref().expect("claimed");
        let (start, who) = (active.held.k, active.held.who());
        let at = clock.try_instant(start).expect("checked at the claim");
        let drain = lock(self.core.replay_block(self.device)).drains();
        for round in 0..2usize {
            for i in 0..self.ports.len() {
                let port = self.ports[i].port;
                let begin = match self.ports[i].accepted.last() {
                    Some(last) => last.end,
                    None => at,
                };
                let call = ReplayCall::new(&self.core, self.device);
                let before = match call.now() {
                    Ok(before) => before,
                    Err(error) if error.lost => return Err(error),
                    Err(error) => return self.issue_refused(who, text::issue_no_time(port, &error.message)),
                };
                if round == 0 && i == 0 {
                    self.active.as_mut().expect("claimed").since = (drain, before);
                    closing::with_slot(&self.core, self.device, self.k, |slot| slot.issued_at = before);
                }
                match self.play_lease(clock, i, if round == 0 { Some(at) } else { None }, begin, before) {
                    Ok(Played::Done(PlayOutcome::Queued)) => {}
                    Ok(Played::Done(PlayOutcome::QueueFull)) => return self.issue_refused(who, text::issue_queue_full(port)),
                    // `Provider::stop` took the booking's closing state: no more commands are handed over, and no refusal is made of it (D6).
                    Ok(Played::Claimed) => return self.stopped_in_issue(),
                    Err(error) if error.lost => return Err(error),
                    Err(error) => return self.issue_refused(who, text::issue_refused(port, &error.message)),
                }
            }
        }
        self.write_issue_rows();
        closing::with_slot(&self.core, self.device, self.k, |slot| {
            slot.issued = true;
            slot.issuing = false;
        });
        self.phase = Phase::Issued;
        // RM-44: every port took its play and its first continuation.
        if let (Some(id), true) = who {
            let outcome = lock(&self.core.streams).asked.begin(id);
            self.core.tell(None, id, outcome, Some(at));
        }
        Ok(true)
    }

    /// `Provider::stop` took the closing state while the commands were being handed over: the ports that accepted one are settled (cause `stop`), or the stream goes `Idle` when none did. Nothing is refused or
    /// reported: the stop wrote the rows (D6).
    fn stopped_in_issue(&mut self) -> Result<bool, DeviceError> {
        if self.ports.iter().all(|rec| rec.accepted.is_empty()) {
            if let Some(active) = self.active.take() {
                self.give_back(active.order, active.held.k, None);
                self.leave_queue(Some(active.order));
            }
            self.phase = Phase::Idle;
            return Ok(true);
        }
        self.begin_settle(Cause::Stop, None, None, None)
    }

    // ---------------------------------------------------------------- Issued: the lease

    /// One turn of a running repeat (UR-28c, UR-28d). The reports the device holds are read every turn, so a late head or a port that ended is noticed within a turn: a stashed report that ends a port settles
    /// the stream with its cause (a chain that ended is not fed again: a refill would start an untimed command). A clean poll at or after `at + issue_lead` makes the repeat `Live`, and the headers the polls
    /// vouch for go to the burst tracker. A port whose command before the last has ended is then handed its next command; a refill the device answers full is made again on the next turn, one it refuses ends
    /// the repeat. Drains that keep failing without a loss end it too: it cannot be watched.
    fn running(&mut self) -> Result<bool, DeviceError> {
        let Some(clock) = self.clock else { return Ok(false) };
        let core = self.core.clone();
        let call = ReplayCall::new(&core, self.device);
        let now = call.now()?;
        match block::drain(&self.core, self.device) {
            Err(error) if error.lost => return Err(error),
            Err(error) => {
                self.core.reject_note(json!({ "what": "replay_drain", "stream": self.k, "error": error.message }));
                let since = *self.drain_failed.get_or_insert(now);
                if now.saturating_sub(since) >= self.core.ticks(DRAIN_FAIL_NS) {
                    self.tell_ending(Cause::Device, None, None, false);
                    return self.begin_settle(Cause::Device, None, None, None);
                }
                return Ok(false);
            }
            Ok(_) => self.drain_failed = None,
        }
        let tol = self.core.ticks(STARVE_TOL_NS);
        let (endings, valid_until) = {
            let mut block = lock(self.core.replay_block(self.device));
            let mut found = Vec::new();
            for rec in self.ports.iter().filter(|rec| rec.state == PortState::Running) {
                let ending = block.pending(rec.port).into_iter().find(|stashed| ends_port(stashed.report.code) && self.own_report(stashed));
                found.extend(ending.map(|stashed| (rec.port, stashed.report)));
            }
            if found.is_empty() {
                for rec in &self.ports {
                    block.take(rec.port);
                }
            }
            (found, block.valid_until())
        };
        if !endings.is_empty() {
            // Every port that ended is looked at (a port with nothing queued behind its ended command needs no STOP); the stream's cause is the earliest report's.
            let mut first: Option<(i64, Cause, Option<i64>, bool)> = None;
            for (port, report) in endings {
                let idx = self.ports.iter().position(|rec| rec.port == port).expect("a port of the stream");
                let rec = &mut self.ports[idx];
                let (cause, error_tick) = match (report.code, report.tick) {
                    (TxCode::TimeError, tick) => (Cause::LateRadiated, tick),
                    (TxCode::Underflow | TxCode::UnderflowInPacket, Some(u)) => {
                        // Nothing was queued behind the command that ended: the report is the port's confirmation and it is not STOPped.
                        if rec.idle_at(u) {
                            rec.ended_at = Some(u);
                            closing::with_slot(&core, self.device, self.k, |slot| slot.ports[idx].ended_at = Some(u));
                        }
                        let cause = classify(&rec.accepted, u, tol);
                        (cause, (cause == Cause::Device).then_some(u))
                    }
                    _ => (Cause::Device, None),
                };
                let seq = matches!(report.code, TxCode::SeqError | TxCode::SeqErrorInBurst);
                if first.is_none_or(|(tick, ..)| report.tick.unwrap_or(i64::MAX) < tick) {
                    first = Some((report.tick.unwrap_or(i64::MAX), cause, error_tick, seq));
                }
            }
            let (tick, cause, error_tick, seq) = first.expect("an ending");
            self.tell_ending(cause, error_tick, (tick != i64::MAX).then_some(tick), seq);
            return self.begin_settle(cause, error_tick, None, None);
        }
        self.observe(valid_until);
        let margin = self.core.ticks(REFILL_MARGIN_NS);
        let mut queued = false;
        for i in 0..self.ports.len() {
            if !self.ports[i].refill_due(now) {
                continue;
            }
            let begin = self.ports[i].accepted.last().expect("a due port has commands").end;
            // A time read that fails is tried again on the next turn (after the owner's sleep): the lease still has its second command, and the other ports are looked at.
            let before = match call.now() {
                Ok(before) => before,
                Err(error) if error.lost => return Err(error),
                Err(error) => {
                    self.core.reject_note(json!({ "what": "replay_owner_error", "stream": self.k, "error": error.message }));
                    continue;
                }
            };
            // The chain has run dry by the owner's own time: a command handed now would start untimed, out of phase (RM-40). Nothing is handed over and the repeat ends as starved.
            if before.saturating_add(margin) >= begin {
                self.tell_ending(Cause::Starved, None, None, false);
                return self.begin_settle(Cause::Starved, None, None, None);
            }
            match self.play_lease(clock, i, None, begin, before) {
                Ok(Played::Done(PlayOutcome::Queued)) => {
                    queued = true;
                    let after = self.ports[i].accepted.last().map_or(i64::MAX, |last| last.tick_after);
                    if after != i64::MAX {
                        closing::with_slot(&core, self.device, self.k, |slot| slot.ports[i].refilled_after = Some(after));
                    }
                    // The call returned at or after the chain's dry edge, or its return time is unknown: the command may have been accepted after it and be streaming untimed (R3.5): the port is stopped.
                    if after.saturating_add(margin) >= begin {
                        self.tell_ending(Cause::Starved, None, None, false);
                        return self.begin_settle(Cause::Starved, None, None, None);
                    }
                }
                Ok(Played::Done(PlayOutcome::QueueFull)) => {}
                // `Provider::stop` took the booking's closing state: nothing more is handed over, and the repeat is settled as a Stop ends it (D6).
                Ok(Played::Claimed) => return self.begin_settle(Cause::Stop, None, None, None),
                Err(error) if error.lost => return Err(error),
                Err(error) => {
                    self.core.reject_note(json!({ "what": "replay_refill", "port": self.ports[i].port, "error": error.message }));
                    self.tell_ending(Cause::Starved, None, None, false);
                    return self.begin_settle(Cause::Starved, None, None, None);
                }
            }
        }
        // A turn that queued nothing (a full queue, a failed read) is no progress: the run loop sleeps before the next.
        Ok(queued)
    }

    /// Only a report of a drain completed after the repeat's first command (the drain count was read before its first call) and ticked at or after it is this repeat's: an earlier one (another stream's
    /// drain stashed it) ends nothing. A TIME_ERROR ticked before the repeat's start is not its lateness (UR-28d).
    fn own_report(&self, stashed: &block::Stashed) -> bool {
        let Some(active) = self.active.as_ref() else { return true };
        let (since_drain, since_tick) = active.since;
        let start = self.clock.and_then(|clock| clock.try_instant(active.held.k)).filter(|_| stashed.report.code == TxCode::TimeError);
        stashed.drain > since_drain && stashed.report.tick.is_none_or(|tick| tick >= since_tick && start.is_none_or(|start| tick >= start))
    }

    /// The event of an ending the device caused (UR-28d), timed on the stream's SampleClock at the report's tick when it has one, else at now (RM-11): a late repeat that radiated from its own start (`TIME_ERROR`, the lateness from the first error
    /// tick), or a chain that ran out of commands or memory (`TX_UNDERFLOW`; a sequence error is `lost`, as UR-28 has it). A Stop's own UNDERFLOW tells nothing (RC1).
    fn tell_ending(&self, cause: Cause, error_tick: Option<i64>, at: Option<i64>, seq: bool) {
        use ezsdr_radio::payloads::{TxUnderflowCause, TxUnderflowOutcome, TxUnderflowPayload};
        let node = self.core.stream_node(Dir::Tx, self.k);
        let time = self.core.event_time(self.clock.map(|c| c.domain), at.unwrap_or_else(|| self.core.now()));
        match (cause, self.active.as_ref(), self.clock) {
            (Cause::LateRadiated, Some(active), Some(clock)) => {
                // A report without a tick measures no lateness.
                let late_by_ns = error_tick.zip(clock.try_instant(active.held.k)).map(|(e, at)| self.core.ns(e.saturating_sub(at)));
                let payload = serde_json::to_value(TimeErrorPayload {
                    cause: TimeErrorCause::Late,
                    outcome: TimeErrorOutcome::LateRadiated,
                    late_by_ns,
                    target: active.held.target,
                    resumes_at: None,
                    starts_at: None,
                })
                .expect("a payload");
                self.core.emit_at(&node, kinds::TIME_ERROR, Severity::Error, payload, time);
            }
            (Cause::Starved | Cause::Device, ..) => {
                let cause = match (seq, cause) {
                    (true, _) => TxUnderflowCause::Lost,
                    (false, Cause::Starved) => TxUnderflowCause::Starved,
                    (false, _) => TxUnderflowCause::Device,
                };
                let payload = serde_json::to_value(TxUnderflowPayload { cause, outcome: TxUnderflowOutcome::Ended, resumes_at: None }).expect("a payload");
                self.core.emit_at(&node, kinds::TX_UNDERFLOW, Severity::Warning, payload, time);
            }
            _ => {}
        }
    }

    /// A clean poll (`valid_until`) is the evidence the repeat plays: at or after `at + issue_lead` it makes the repeat `Live`, and each command it vouches for the end of is fed to the tracker as a header.
    fn observe(&mut self, valid_until: Option<i64>) {
        let (Some(clock), Some(valid)) = (self.clock, valid_until) else { return };
        let settle = self.core.ticks(self.terms.tx_issue_lead_ns);
        let Some(active) = self.active.as_ref() else { return };
        if self.phase == Phase::Issued && clock.try_instant(active.held.k).is_some_and(|at| valid >= at.saturating_add(settle)) {
            self.phase = Phase::Live;
        }
        closing::observe(&self.core, self.device, self.k, valid);
    }

    /// The `issue` rows of the booking, once: a port per row, for the ports that were handed a command.
    fn write_issue_rows(&mut self) {
        closing::write_issue_rows(&self.core, self.device, self.k);
    }

    /// The `end` rows of the booking and the last headers of its burst record (UR-28d, Q10), written from the booking's closing state in its device's block, once, by the first to take it (`closing::close`).
    /// Returns the tick the record ends at when it was observed.
    fn write_end(&mut self, cause: Cause, error_tick: Option<i64>, late: Option<i64>) -> Option<i64> {
        closing::close(&self.core, self.device, self.k, By::Owner { cause, error_tick, late })
    }

    /// The booking ended before anything was handed over (a Stop before the issue, a refused issue or upload, a late drop, a loss before the issue): an `end` row per port that says nothing was radiated.
    fn cancelled_rows(&self, cause: Cause) {
        closing::cancelled(&self.core, self.device, self.k, self.ports.iter().map(|rec| rec.port), cause);
    }

    /// The device was lost (UR-29): what the repeat had been handed counts to the end of the last command, including a play the device answered lost (`expected`, Q10), with `confirmed_until` apart from
    /// it; a booking held but not issued is closed with `radiated: false` and goes back to the list, where the shutdown reports it by `Provider::stop` with the bookings no halt took (UR-26). Once, because it is entered from the `Lost` phase only by a phase that wrote nothing; no device call.
    fn enter_lost(&mut self) {
        // The halts received before the loss were queued first: they cancel what they cancel as without it (UR-26).
        self.drain_lost();
        if self.active.is_some() {
            match self.phase {
                Phase::Held | Phase::Uploading => {
                    self.cancelled_rows(Cause::Lost);
                    if let Some(active) = self.active.take() {
                        lock(&self.core.streams).stream_mut(stream_key(Dir::Tx, self.k)).book.list.held.insert(active.held.k, active.held);
                    }
                }
                Phase::Issuing => {
                    self.write_issue_rows();
                    self.write_end(Cause::Lost, None, None);
                }
                Phase::Issued | Phase::Live | Phase::Settling => {
                    let (error_tick, late) = self.settle.as_ref().map_or((None, None), |settle| (settle.error_tick, settle.late));
                    self.write_end(Cause::Lost, error_tick, late);
                }
                _ => {}
            }
        }
        self.phase = Phase::Lost;
    }

    /// An issue call was refused: when no port accepted anything nothing was started; otherwise every port that did is stopped and settled before the stream is idle.
    fn issue_refused(&mut self, who: (Option<ActionId>, bool), reason: String) -> Result<bool, DeviceError> {
        let (order, start) = self.active.as_ref().map(|active| (active.order, active.held.k)).expect("claimed");
        if self.ports.iter().all(|rec| rec.accepted.is_empty()) {
            self.active = None;
            self.phase = Phase::Idle;
            self.refuse_unstarted(None, order, start, who, reason);
            return Ok(true);
        }
        self.write_issue_rows();
        self.begin_settle(Cause::Cancelled, None, Some(reason), None)
    }

    // ---------------------------------------------------------------- Settling

    /// The ports that accepted a command are STOPped (`stop_ports`) and their confirmations awaited within one window `W` of the first STOP.
    /// `bound` is the deadline of a user Stop (`max(s, at) + W` of its booking); otherwise it is `W` after the later of the first STOP's own tick and the issued repeat's start `at` (RM-40). `cause` says why it ended (UR-28d).
    fn begin_settle(&mut self, cause: Cause, error_tick: Option<i64>, refusal: Option<String>, bound: Option<i64>) -> Result<bool, DeviceError> {
        // RM-44: a port took a play: nobody knows what went out of a start not yet told `started`.
        if let Some((Some(id), true)) = self.active.as_ref().map(|active| active.held.who()) {
            lock(&self.core.streams).asked.doubt(id);
        }
        let w = super::stop_window(&self.core, &self.terms, self.clock.expect("a stream with a clock").n);
        let order = self.active.as_ref().map_or(u64::MAX, |active| active.order);
        self.drain_failed = None;
        self.settle = Some(Settle { w, deadline: bound, refusal, cause, error_tick, late: error_tick.filter(|_| cause == Cause::LateRadiated), told_late: cause == Cause::LateRadiated, order });
        self.mirror_settle();
        self.phase = Phase::Settling;
        self.stop_ports()?;
        Ok(true)
    }

    /// The settlement's cause, error tick and late tick, for the booking's closing state.
    fn mirror_settle(&self) {
        let settle = self.settle.as_ref().map(|settle| (settle.cause, settle.error_tick, settle.late));
        closing::with_slot(&self.core, self.device, self.k, |slot| slot.settle = settle);
    }

    /// The zero play of port `i` (EOB, the DUC reset, #142), after its STOP's own UNDERFLOW: the port is `Closing` until a `BurstAck` ticked at or after the play and drained after it closes it. A play
    /// that fails or is refused leaves the port unusable. The settlement's deadline starts here when no STOP had started it.
    fn zero_close(&mut self, i: usize, dram: &Dram) -> Result<(), DeviceError> {
        let call = ReplayCall::new(&self.core, self.device);
        let port = self.ports[i].port;
        let drain = lock(self.core.replay_block(self.device)).drains();
        let before = match call.now() {
            Ok(before) => before,
            Err(error) if error.lost => return Err(error),
            // The STOP is confirmed and only the zero play is missing: it is tried again on the next turn, and the deadline still runs.
            Err(_) => {
                self.ports[i].zero_due = true;
                return Ok(());
            }
        };
        self.ports[i].zero_due = false;
        if let Some(settle) = self.settle.as_mut() {
            settle.deadline.get_or_insert(before.saturating_add(settle.w));
        }
        let zero = ReplayPlay { port, offset_bytes: dram.zero.start, buffer_bytes: dram.zero.len, num_samps: REPLAY_ZERO_SAMPLES, at: None, eob: true };
        match call.play(&zero) {
            Ok(PlayOutcome::Queued) => {
                let after = match call.now() {
                    Err(error) if error.lost => return Err(error),
                    read => read.unwrap_or(before),
                };
                self.ports[i].accepted.push(Accepted { kind: Kind::Zero, start: before, end: before, tick_before: before, tick_after: after });
                self.ports[i].state = PortState::Closing { before, drain };
            }
            Ok(PlayOutcome::QueueFull) => self.ports[i].state = PortState::Unusable,
            Err(error) if error.lost => return Err(error),
            Err(_) => self.ports[i].state = PortState::Unusable,
        }
        Ok(())
    }

    /// STOPs every port that accepted a command and is still running, each with its own tick read just before its call and the drain count read before it (a drain that finishes while the call is made
    /// may carry the confirmation). A time read or a STOP that fails without a loss leaves its port running: the next pass makes the attempt again, and the other ports are not held up by it.
    fn stop_ports(&mut self) -> Result<(), DeviceError> {
        let call = ReplayCall::new(&self.core, self.device);
        for i in 0..self.ports.len() {
            if self.ports[i].accepted.is_empty() || self.ports[i].state != PortState::Running || self.ports[i].zero_due || self.ports[i].ended_at.is_some() {
                continue;
            }
            let after = lock(self.core.replay_block(self.device)).drains();
            let t0 = match call.now() {
                Ok(t0) => t0,
                Err(error) if error.lost => return Err(error),
                Err(error) => {
                    self.core.reject_note(json!({ "what": "replay_owner_error", "stream": self.k, "error": error.message }));
                    continue;
                }
            };
            if let Some(settle) = self.settle.as_mut() {
                let at = self.active.as_ref().and_then(|active| self.clock.and_then(|clock| clock.try_instant(active.held.k)));
                settle.deadline.get_or_insert(t0.max(at.unwrap_or(t0)).saturating_add(settle.w));
            }
            match call.stop(self.ports[i].port) {
                Ok(()) => self.ports[i].state = PortState::Stopping { t0, after },
                Err(error) if error.lost => return Err(error),
                Err(error) => self.core.reject_note(json!({ "what": "replay_stop", "port": self.ports[i].port, "error": error.message })),
            }
        }
        Ok(())
    }

    /// One turn of the settlement: a failed STOP is made again, the router's reports are matched to the owner's own commands by tick and drain (a late report of an earlier STOP confirms nothing of this
    /// Run's), each STOP's own UNDERFLOW starts its zero play and the `BurstAck` of a later drain than that play's closes the port. A port not closed by the deadline (`max(s, at) + W`) is unusable.
    fn settle_step(&mut self) -> Result<bool, DeviceError> {
        if self.settle.is_none() {
            return Ok(false);
        }
        self.stop_ports()?;
        // A drain that fails without a loss changes nothing here: what is stashed is read and the deadline still runs.
        match block::drain(&self.core, self.device) {
            Err(error) if error.lost => return Err(error),
            Err(error) => self.core.reject_note(json!({ "what": "replay_drain", "stream": self.k, "error": error.message })),
            Ok(_) => {}
        }
        let core = self.core.clone();
        let call = ReplayCall::new(&core, self.device);
        let dram = lock(self.core.replay_block(self.device)).dram.clone().expect("arm planned the DRAM");
        // A confirmation counts when it is ticked by the deadline, whenever the owner reads it (RM-40: the report's own tick is the evidence).
        let limit = self.settle.as_ref().and_then(|settle| settle.deadline);
        let within = |tick: i64| limit.is_none_or(|limit| tick <= limit);
        let mut did = false;
        // A zero play whose time read failed is made again first, even if the deadline has passed this turn: an EOB of zeros is harmless and the port is marked unusable below.
        for i in 0..self.ports.len() {
            if self.ports[i].zero_due && matches!(self.ports[i].state, PortState::Running | PortState::Stopping { .. }) {
                self.zero_close(i, &dram)?;
                did |= !self.ports[i].zero_due;
            }
        }
        for i in 0..self.ports.len() {
            let port = self.ports[i].port;
            let reports = lock(self.core.replay_block(self.device)).take(port);
            for stashed in reports {
                let tick = stashed.report.tick;
                match self.ports[i].state {
                    // A port whose chain ran dry before any STOP (an UNDERFLOW ticked after every command it was given had returned, about when the last was due to end) has nothing to stop and its STOP
                    // answers nothing: that UNDERFLOW is its confirmation, whenever it was drained (UR-28b).
                    PortState::Running | PortState::Stopping { .. }
                        if matches!(stashed.report.code, TxCode::Underflow | TxCode::UnderflowInPacket) && tick.is_some_and(|u| within(u) && self.ports[i].idle_at(u)) =>
                    {
                        self.ports[i].ended_at = tick;
                        closing::with_slot(&core, self.device, self.k, |slot| slot.ports[i].ended_at = tick);
                        self.zero_close(i, &dram)?;
                        did = true;
                    }
                    PortState::Stopping { t0, after }
                        if matches!(stashed.report.code, TxCode::Underflow | TxCode::UnderflowInPacket) && stashed.drain > after && tick.is_some_and(|tick| tick >= t0 && within(tick)) =>
                    {
                        self.ports[i].ended_at = tick;
                        closing::with_slot(&core, self.device, self.k, |slot| slot.ports[i].ended_at = tick);
                        self.zero_close(i, &dram)?;
                        did = true;
                    }
                    // A late head the owner reads after a Stop (or another ending): it is told, once a repeat, and the record counts from its first error sample, the cause stays.
                    _ if stashed.report.code == TxCode::TimeError && self.own_report(&stashed) => {
                        let Some(settle) = self.settle.as_mut() else { continue };
                        settle.late = settle.late.or(tick);
                        let told = std::mem::replace(&mut settle.told_late, true);
                        self.mirror_settle();
                        if !told {
                            self.tell_ending(Cause::LateRadiated, tick, tick, false);
                        }
                    }
                    PortState::Closing { before, drain } if stashed.report.code == TxCode::BurstAck && stashed.drain > drain && tick.is_some_and(|tick| tick >= before && within(tick)) => {
                        self.ports[i].state = PortState::Closed;
                        did = true;
                    }
                    _ => {}
                }
            }
        }
        let past = match self.settle.as_ref().and_then(|settle| settle.deadline) {
            Some(deadline) => match call.now() {
                Ok(now) => now > deadline,
                Err(error) if error.lost => return Err(error),
                Err(_) => false,
            },
            None => false,
        };
        if past {
            for rec in &mut self.ports {
                if matches!(rec.state, PortState::Running | PortState::Stopping { .. } | PortState::Closing { .. }) {
                    rec.state = PortState::Unusable;
                    did = true;
                }
            }
        }
        if self.ports.iter().all(|rec| matches!(rec.state, PortState::Idle | PortState::Closed | PortState::Unusable)) {
            self.finish_settle();
            did = true;
        }
        Ok(did)
    }

    /// Every touched port is closed or unusable: a refused booking is told, its place in the ledger is given back, and the stream is idle.
    fn finish_settle(&mut self) {
        let settle = self.settle.take().expect("settling");
        let closed_at = self.write_end(settle.cause, settle.error_tick, settle.late);
        let unusable = self.ports.iter().find(|rec| rec.state == PortState::Unusable).map(|rec| (rec.port, Why::Stop));
        lock(self.core.replay_block(self.device)).set_unusable((Dir::Tx, self.k), unusable);
        // A port that gave no sign of its end is the one to name: it may still radiate.
        self.unconfirmed = self.ports.iter().filter(|rec| rec.state == PortState::Unusable).min_by_key(|rec| rec.ended_at.is_some()).map(|rec| (rec.port, rec.ended_at.is_some()));
        for rec in &mut self.ports {
            rec.accepted.clear();
            rec.leases = 0;
            rec.zero_due = false;
            rec.ended_at = None;
            if rec.state == PortState::Closed {
                rec.state = PortState::Idle;
            }
        }
        let mut refusal = None;
        if settle.refusal.is_some() || settle.cause.ends() {
            if let Some(active) = &self.active {
                // A repeat the device ended and no port confirmed keeps its radiated span to the instant it was settled (the Replay Stop rule).
                let close_at = closed_at.or_else(|| settle.cause.ends().then(|| self.core.now()));
                let mut streams = lock(&self.core.streams);
                self.give_back_in(&mut streams, settle.order, active.held.k, close_at.filter(|_| settle.refusal.is_none()));
                refusal = settle.refusal.map(|reason| (streams.take_refusal(active.held.who()), reason));
            }
        }
        if let Some((refusal, reason)) = refusal {
            self.core.tell_refusal(refusal, &reason);
        }
        self.active = None;
        self.phase = Phase::Idle;
        if std::mem::take(&mut self.stop_owed) {
            self.tell_stop();
        }
    }
}

/// A report that ends the port's run on its own: the device ran out of commands, or a sequence or time error (`running` tells the causes apart).
fn ends_port(code: TxCode) -> bool {
    matches!(code, TxCode::Underflow | TxCode::UnderflowInPacket | TxCode::TimeError | TxCode::SeqError | TxCode::SeqErrorInBurst)
}

/// The text of a waveform's content hash for a row (`sha256:<hex>`), or `null` when the booking carries none.
fn hash_text(hash: Option<[u8; 32]>) -> serde_json::Value {
    hash.map_or(serde_json::Value::Null, |digest| json!(ezsdr_kernel::hash::ContentHash::from_digest(digest).to_string()))
}
