//! The Replay radio's arm (UR-13, 8c-2b-2; per device since R3.1). The graph changes (the block's open, which wires every port for its role and stops the radios and the ports) precede every C API streamer, so
//! this runs before the receive loop of `arm` and opens no streamer of a Replay direction. The sequence: open the block with the ports' roles, read the device time `s`, check the DRAM plan, wait for the longer of
//! the Stop window `s + W` and the receive wait's cap and drain the reports a port left playing gives, sweep every used port (UR-13d) and drain what it left, write the zero region, compare the rate set of each
//! Replay direction, zero-play every transmit port and wait for its matched `BurstAck`. A live refusal rolls back (every port and radio STOPped again and settled, a record restarted, a transmit port
//! zero-closed once the zero region is written); a loss is published and nothing is called after it (UR-29). Each device that has a Replay channel is armed in turn, with its own block, plan and ports (a
//! device with none is never opened as a Replay device); a refusal on one device rolls back every device armed before it.
use std::time::Duration as Wall;

use ezsdr_kernel::module_api::ModuleError;
use ezsdr_kernel::time::Rational;
use ezsdr_radio::replay::{Dram, DramRefusal, Span, plan_dram, rx_window_ticks};
use ezsdr_radio::x3xx::{self, REPLAY_ZERO_SAMPLES, RX_REPLAY_PACKET_SAMPLES, ReplayTxTerms};

use super::super::core::{Core, lock};
use super::super::{PreparedStream, open_refusal, refuse, rejected};
use super::block;
use super::call::ReplayCall;
use crate::device::{Device, DeviceError, Dir, TxCode};
use crate::host::HostClock;
use crate::replay::{PlayOutcome, ReplayInfo, ReplayPlay, ReplayRecv};

/// How long a zero play's acknowledgement is waited for, in device time: the play is 8 192 samples, which is under a second down to 10 kS/s.
const ACK_BOUND: Wall = Wall::from_secs(2);
/// The longest single wait of a poll loop.
const STEP: Wall = Wall::from_millis(1);
/// What a wait on the device's time may take on the host's clock beyond the time it waits for, so that a device whose time stands still does not hang the arm.
pub(super) const STALL_MARGIN: Wall = Wall::from_secs(1);
/// The sweep's bounds (owner 2026-12-22; bench RX-0's 505 sweep rows took two passes at most): passes, and the host time of all of them.
pub(super) const SWEEP_PASSES: usize = 8;
pub(super) const SWEEP_BOUND: Wall = Wall::from_secs(1);
/// How long after its records a sweep first looks (bench 2026-12-23, X300, 20 traced overruns at D = 1, 2, 20 and 200: the 44 to 71 kB stuck behind an overrun read 0, once 2 048 B, 0.1 ms after the record,
/// all of them 0.2 ms after it, and nothing changed in the 10 ms after).
pub(super) const SWEEP_LAND: Wall = Wall::from_millis(1);
/// The record each receive port proves itself with at the arm, in radio packets, and how often it is made (UR-13d). A process killed while a radio recorded leaves the chain so that the next record lacks its
/// head (bench 2026-12-23, X300 at D = 200: 4 to 500 samples in 9 of 10 opens; every later record was whole. The cause, the DDC, is INFERRED).
const PRIME_PACKETS: u64 = 2;
const PRIME_ATTEMPTS: u32 = 4;
/// How long a receive port's readout is received before it is taken as one that does not end.
const READOUT_BOUND: Wall = Wall::from_secs(1);

/// The rule of a record (A10): a zero write is exactly the zero region, and nothing else may touch it; an upload record lies below it.
pub(crate) fn check_record(dram: &Dram, offset: u64, bytes: u64, zero: bool) -> Result<(), String> {
    let z = dram.zero;
    if zero {
        return if (offset, bytes) == (z.start, z.len) { Ok(()) } else { Err(format!("the zero write is the zero region {}+{}, not {offset}+{bytes}", z.start, z.len)) };
    }
    match offset.checked_add(bytes) {
        Some(end) if end <= z.start => Ok(()),
        _ => Err(format!("a record {offset}+{bytes} reaches the zero region at {}", z.start)),
    }
}

/// What a failed arm has done to the device, for its rollback.
#[derive(Default)]
struct Done {
    /// A record was begun on port 0 (the zero write) and its data not yet sent.
    recording: bool,
    /// The zero region, once the plan is known.
    zero: Option<ezsdr_radio::replay::Span>,
}

/// The Stop window of the slowest transmit stream, in root ticks (RM-16, RM-40): the wait after a STOP that every stream's reports are in.
fn window(core: &Core, terms: &ReplayTxTerms, streams: &[PreparedStream]) -> i64 {
    streams
        .iter()
        .filter(|stream| !stream.channels.is_empty())
        .filter_map(|stream| stream.handle.as_ref())
        .map(|handle| super::stop_window(core, terms, handle.root_ticks_per_tick().num() as i64))
        .max()
        .unwrap_or(0)
}

/// A refusal the arm itself makes of device `device`, which is named at several (UR-13b).
fn stuck(device: usize, message: String) -> DeviceError {
    DeviceError { device: Some(device), ..DeviceError::failed(message) }
}

/// The end, on the host's clock, of a wait that should take `expected`: the device's time is not trusted to end it.
fn unstalled(core: &Core, device: usize, deadline: Wall) -> Result<(), DeviceError> {
    if core.device.host().now() < deadline { Ok(()) } else { Err(stuck(device, "UR-13: the device's time did not advance".to_owned())) }
}

/// Waits until the device's time reaches `target` (the host clock waits, and the device's time is read each turn).
fn wait_until(core: &Core, call: &ReplayCall, target: i64) -> Result<(), DeviceError> {
    let host = core.device.host();
    let mut deadline = None;
    loop {
        let now = call.now()?;
        if now >= target {
            return Ok(());
        }
        unstalled(core, call.device(), *deadline.get_or_insert_with(|| host.now() + Wall::from_nanos(core.ns(target - now).max(0) as u64) + STALL_MARGIN))?;
        host.sleep(Wall::from_nanos(core.ns(target - now).max(1) as u64).min(STEP * 10));
    }
}

/// What a [`Sweep`] is after a step.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Swept {
    /// The first look or a window is under way: step again at this host instant.
    Wait(Wall),
    /// Every port stayed empty over a window.
    Quiet,
    /// This port did not stop recording within the bounds.
    Stuck(usize),
}

/// The sweep (UR-13d): a port's input may still hold the last process's words (or an overrun's), and they would head the next record. Every port records into its own share and is restarted until its count stays
/// zero over a window, so that those words are taken and thrown away. It never sleeps: [`Sweep::step`] makes one pass's device calls and says when the next is due. The window and the bound are the host clock's.
pub(crate) struct Sweep {
    /// Each port with its share.
    ports: Vec<(usize, Span)>,
    window: Wall,
    passes: usize,
    bound: Wall,
    used: usize,
    /// The first look, set with the records.
    look: Option<Wall>,
    /// Set at the first step, after the records.
    deadline: Wall,
    moving: Vec<usize>,
    /// The window under way: the counts at its start and its end.
    open: Option<(Vec<u64>, Wall)>,
}

impl Sweep {
    pub fn new(ports: Vec<(usize, Span)>, window: Wall, passes: usize, bound: Wall) -> Sweep {
        let moving = ports.iter().map(|&(port, _)| port).collect();
        Sweep { ports, window, passes, bound, used: 0, look: None, deadline: Wall::ZERO, moving, open: None }
    }

    pub fn step(&mut self, call: &ReplayCall, host: &HostClock) -> Result<Swept, DeviceError> {
        let first = if let Some((first, until)) = &self.open {
            if host.now() < *until {
                return Ok(Swept::Wait(*until));
            }
            let mut still = Vec::new();
            for (&port, &first) in self.moving.iter().zip(first) {
                if call.fullness_local(port)? != 0 || first != 0 {
                    still.push(port);
                }
            }
            (self.moving, self.open) = (still, None);
            let Some(&stuck) = self.moving.first() else { return Ok(Swept::Quiet) };
            if self.used >= self.passes {
                return Ok(Swept::Stuck(stuck));
            }
            for &port in &self.moving {
                call.restart_local(port)?;
            }
            self.counts(call)?
        } else {
            let Some(look) = self.look else {
                // The range is the port's own share before any restart: a port's default range is the whole memory.
                for &(port, share) in &self.ports {
                    call.record_local(port, share.start, share.len)?;
                }
                let now = host.now();
                self.deadline = now + self.bound;
                self.look = Some(now + SWEEP_LAND);
                return Ok(Swept::Wait(now + SWEEP_LAND));
            };
            if host.now() < look {
                return Ok(Swept::Wait(look));
            }
            let mut first = self.counts(call)?;
            // What has landed by now is taken before the window, so that one window does: an overrun's remainder (SWEEP_LAND). Once a sweep, and it counts as a pass.
            if first.iter().any(|&count| count != 0) {
                for (&port, count) in self.moving.iter().zip(&mut first) {
                    if *count != 0 {
                        call.restart_local(port)?;
                        *count = call.fullness_local(port)?;
                    }
                }
                self.used += 1;
            }
            first
        };
        self.used += 1;
        // A window is never cut short: what is left of the bound either holds it or ends the sweep.
        let now = host.now();
        if now + self.window > self.deadline {
            return Ok(Swept::Stuck(self.moving[0]));
        }
        self.open = Some((first, now + self.window));
        Ok(Swept::Wait(now + self.window))
    }

    fn counts(&self, call: &ReplayCall) -> Result<Vec<u64>, DeviceError> {
        self.moving.iter().map(|&port| call.fullness_local(port)).collect()
    }
}

/// The arm's sweep of `ports`, each with its share. The window is one packet at the lowest rate (the last process's rate is unknown).
fn sweep(core: &Core, call: &ReplayCall, ports: Vec<(usize, Span)>) -> Result<(), DeviceError> {
    let lowest = x3xx::decimations().iter().copied().max().expect("a rate");
    let ratio = Rational::new(lowest, 1).expect("a decimation");
    let window = rx_window_ticks(RX_REPLAY_PACKET_SAMPLES, ratio, core.ticks(x3xx::DELIVERY_ALLOWANCE_NS), core.ticks(x3xx::RX_WAIT_MAX_NS));
    let window = Wall::from_nanos(core.ns(window) as u64);
    let host = core.device.host();
    let mut sweep = Sweep::new(ports, window, SWEEP_PASSES, SWEEP_BOUND);
    loop {
        match sweep.step(call, &host)? {
            Swept::Wait(until) => host.sleep(until.saturating_sub(host.now())),
            Swept::Quiet => return Ok(()),
            Swept::Stuck(port) => return Err(stuck(call.device(), format!("UR-13: Replay port {port} did not stop recording; the radio is not usable until the device is opened again"))),
        }
    }
}

/// Records [`PRIME_PACKETS`] on every receive port that a stream holds, until each record is whole: what the chain loses after a kill is taken by these, not by the first segment. The radios run at the rate
/// `prepare` configured, which the segments' own configure repeats; were it another, no port would be whole. That the Replay graph's commit keeps it is measured at D = 200 (2026-12-23: the counts were whole), INFERRED at the others. The reports are drained here and reach no row and no owner.
fn prove(core: &Core, call: &ReplayCall, info: &ReplayInfo, dram: &Dram, rx: &[PreparedStream]) -> Result<(), DeviceError> {
    let device = call.device();
    let packet = u64::from(info.rx_packet.unwrap_or_default());
    let samples = PRIME_PACKETS * packet;
    let first = core.tx_ports_of(device).len();
    // Each port with its share and decimation. A channel no stream holds has no rate.
    let mut short: Vec<(usize, Span, i64)> = core
        .rx_ports_of(device)
        .iter()
        .enumerate()
        .filter_map(|(i, &channel)| {
            let handle = rx.iter().find(|stream| stream.channels.iter().any(|held| held as usize == channel))?.handle.as_ref()?;
            Some((first + i, dram.shares[first + i], handle.root_ticks_per_tick().num() as i64))
        })
        .collect();
    let host = core.device.host();
    let lead = core.ticks(ezsdr_radio::timeline::start_lead_ns(&core.description.timing));
    for attempt in 1.. {
        if short.is_empty() {
            break;
        }
        for &(port, share, _) in &short {
            call.record_local(port, share.start, share.len)?;
        }
        let at = call.now()?.saturating_add(lead);
        let mut until = at;
        // Each port with the end of its command.
        let mut ends = Vec::new();
        for &(port, _, n) in &short {
            call.rx_start_local(port, samples * n as u64, at)?;
            let ratio = Rational::new(n as u64, 1).expect("a decimation");
            let window = rx_window_ticks(packet, ratio, core.ticks(x3xx::DELIVERY_ALLOWANCE_NS), core.ticks(x3xx::RX_WAIT_MAX_NS));
            ends.push((port, at + samples as i64 * n));
            until = until.max(at + samples as i64 * n + window);
        }
        let stall = host.now() + Wall::from_nanos(core.ns(until - call.now()?).max(0) as u64) + STALL_MARGIN;
        loop {
            let now = call.now()?;
            let late = now >= until;
            let mut still = Vec::new();
            for &port in &short {
                // Whole only once the command has ended: a radio that decimates less passes the count while it streams.
                let ended = ends.iter().any(|&(of, end)| of == port.0 && now >= end);
                if !ended || call.fullness_local(port.0)? != samples * 4 {
                    still.push(port);
                }
            }
            short = still;
            if short.is_empty() || late {
                break;
            }
            unstalled(core, device, stall)?;
            host.sleep(STEP);
        }
        drop(call.poll()?);
        if let Some(&(port, _, _)) = short.first() {
            if attempt == PRIME_ATTEMPTS {
                return Err(stuck(device, format!("UR-13: Replay port {port} did not record {samples} samples in full; the radio is not usable until the device is opened again")));
            }
            // Its words may still come: each radio STOPped and its port swept before the next record.
            for &(port, _, _) in &short {
                call.rx_stop(Some(port))?;
            }
            sweep(core, call, short.iter().map(|&(port, share, _)| (port, share)).collect())?;
        }
    }
    Ok(())
}

/// Receives and discards what a readout of the last process still delivers on each of the receive ports `ports`, until a receive times out.
fn drain_readouts(core: &Core, call: &ReplayCall, ports: std::ops::Range<usize>, packet: usize) -> Result<(), DeviceError> {
    let host = core.device.host();
    let mut buf = vec![[0i16, 0i16]; packet];
    for port in ports {
        let deadline = host.now() + READOUT_BOUND;
        while call.recv_local(port, &mut buf, STEP)? != ReplayRecv::Timeout {
            if host.now() >= deadline {
                return Err(stuck(call.device(), format!("UR-13: Replay port {port} did not stop reading out; the radio is not usable until the device is opened again")));
            }
        }
    }
    Ok(())
}

/// One drain whose reports nobody wants: they are in the record already (UR-28), and the stash is emptied so that a later owner does not read them as its own.
fn drain_and_discard(core: &Core, device: usize) -> Result<(), DeviceError> {
    block::drain(core, device)?;
    let mut block = lock(core.replay_block(device));
    core.tx_ports_of(device).into_iter().for_each(|port| drop(block.take(port)));
    Ok(())
}

/// The zero region's upload landed in the memory in full: `send` returning means the host queued the packets, not that the block wrote them (UR-13d). Waited for in device time, then refused.
fn landed(core: &Core, call: &ReplayCall, port: usize, bytes: u64) -> Result<(), DeviceError> {
    let host = core.device.host();
    let deadline = call.now()?.saturating_add(core.ticks(ACK_BOUND.as_nanos() as i64));
    let stall = host.now() + ACK_BOUND + STALL_MARGIN;
    loop {
        if call.fullness(port)? == bytes {
            return Ok(());
        }
        if call.now()? >= deadline {
            return Err(DeviceError::failed("UR-13: the zero region did not land in the device's memory in full"));
        }
        unstalled(core, call.device(), stall)?;
        host.sleep(STEP);
    }
}

/// A STOP's settlement (#142): the window `s + W` after the STOP, then a drain.
fn settle(core: &Core, call: &ReplayCall, s: i64, w: i64) -> Result<(), DeviceError> {
    wait_until(core, call, s.saturating_add(w))?;
    drain_and_discard(core, call.device())
}

/// Plays the zero region once, with EOB, on each of `ports` and waits for each port's matched `BurstAck` (its tick at or after the time read before the plays): the play resets the DUC, so that the
/// next timed repeat honours its `at` (#142).
fn zero_close(core: &Core, call: &ReplayCall, ports: &[usize], zero: ezsdr_radio::replay::Span) -> Result<(), DeviceError> {
    if ports.is_empty() {
        return Ok(());
    }
    let before = call.now()?;
    for &port in ports {
        if call.play(&ReplayPlay { port, offset_bytes: zero.start, buffer_bytes: zero.len, num_samps: REPLAY_ZERO_SAMPLES, at: None, eob: true })? == PlayOutcome::QueueFull {
            return Err(DeviceError::failed(format!("UR-13: the zero play of port {port} was refused: the command queue is full")));
        }
    }
    let host = core.device.host();
    let deadline = before.saturating_add(core.ticks(ACK_BOUND.as_nanos() as i64));
    let stall = host.now() + ACK_BOUND + STALL_MARGIN;
    let mut pending = ports.to_vec();
    loop {
        block::drain(core, call.device())?;
        {
            let mut block = lock(core.replay_block(call.device()));
            pending.retain(|&port| !block.take(port).iter().any(|stashed| stashed.report.code == TxCode::BurstAck && stashed.report.tick.is_some_and(|tick| tick >= before)));
        }
        if pending.is_empty() {
            return Ok(());
        }
        if call.now()? >= deadline {
            return Err(DeviceError::failed(format!("UR-13: the zero play of port {pending:?} was not acknowledged")));
        }
        unstalled(core, call.device(), stall)?;
        host.sleep(STEP);
    }
}

pub(crate) fn arm(core: &Core, streams: &[PreparedStream], rx: &[PreparedStream], devices: usize) -> Result<(), ModuleError> {
    let fail = |error: DeviceError| refuse(core, error, |e| open_refusal(devices, e));
    // `W` is the transmit streams' alone: a receive Replay radio with no transmit Replay has none.
    let w = core.description.replay.map_or(0, |terms| window(core, &terms, streams));
    // A Replay stream lives on one device: RM-39 refuses a stream across two at `validate`, so none reaches here.
    debug_assert!(
        streams.iter().all(|stream| stream.channels.iter().map(|port| core.tx_place(port as usize).0).collect::<Vec<_>>().windows(2).all(|pair| pair[0] == pair[1])),
        "RM-39: a stream across devices"
    );
    let mut armed: Vec<(usize, ReplayInfo, Done)> = Vec::new();
    let mut result = Ok(());
    for device in (0..devices).filter(|device| !core.replay_roles(*device).is_empty()) {
        let call = ReplayCall::new(core, device);
        // A refused open (no Replay image, a role the specs do not have, a failed build) has played and recorded nothing: nothing to roll back on this device.
        let info = match call.open(&core.replay_roles(device)) {
            Ok(info) => info,
            Err(error) => {
                result = Err(fail(error));
                break;
            }
        };
        armed.push((device, info, Done::default()));
        let (_, info, done) = armed.last_mut().expect("just pushed");
        result = steps(core, &call, info, w, done, rx, devices);
        if result.is_err() {
            break;
        }
    }
    if result.is_err() && !core.is_lost() {
        for (device, info, done) in &armed {
            if let Err(error) = rollback(core, &ReplayCall::new(core, *device), info, w, done) {
                // A loss ends the rollback (no call follows it); any other failure is noted and the later devices are rolled back too.
                if core.publish_loss(&error) {
                    break;
                }
                core.reject_note(serde_json::json!({ "what": "replay_arm_rollback", "device": device, "error": error.message }));
            }
        }
    }
    // The Run's watch and the owners' stashes begin here, whatever arm drained.
    for block in core.replay_blocks() {
        lock(block).clear();
    }
    result
}

fn steps(core: &Core, call: &ReplayCall, info: &ReplayInfo, w: i64, done: &mut Done, streams: &[PreparedStream], devices: usize) -> Result<(), ModuleError> {
    let fail = |error: DeviceError| refuse(core, error, |e| open_refusal(devices, e));
    let device = call.device();
    let (tx, rx) = (core.tx_ports_of(device), core.rx_ports_of(device));
    // The open's STOPs are its last device calls and the graph work before them takes device time: `s` is read after it returned, inside the rolled-back steps, so `s + W` is never before the STOPs' own window.
    let s = call.now().map_err(fail)?;
    let dram = plan_dram(info.mem_bytes, u64::from(info.word_bytes), tx.len() as u64, rx.len() as u64, info.ports as u64).map_err(|refusal| match refusal {
        DramRefusal::PortsExceeded { needed, ports } => rejected(format!("UR-13: the layout needs {needed} Replay ports and the device's block has {ports}")),
        other => rejected(format!("UR-13: the device's DRAM has no Replay plan: {other:?}")),
    })?;
    let (share, word) = (dram.share_bytes, dram.word_bytes);
    // The profile declares the smallest share over the devices of each direction (RM-29): a device with fewer channels has a larger one, which holds what the profile promises.
    let transmit = (!tx.is_empty()).then_some((core.description.repeat_max_samples, core.description.repeat_align_samples));
    let receive = core.description.rx_replay.filter(|_| !rx.is_empty()).map(|terms| (terms.record_max_samples, terms.record_align_samples));
    for (samples, align) in transmit.into_iter().chain(receive) {
        let (profile_share, profile_word) = (samples * 4, align * 4);
        if share < profile_share || word != profile_word {
            return Err(rejected(format!("UR-13: the device's DRAM plan (a share of {share} bytes, a {word}-byte word) is not the profile's ({profile_share} bytes, {profile_word}-byte word)")));
        }
    }
    // A longer packet than the profile declares would make the Mock's `w_r` shorter than the device's (UR-13b).
    if let Some(packet) = info.rx_packet.filter(|&packet| u64::from(packet) > RX_REPLAY_PACKET_SAMPLES) {
        return Err(fail(stuck(device, format!("UR-13: the device's receive Replay packet of {packet} samples is longer than the {RX_REPLAY_PACKET_SAMPLES} the profile declares"))));
    }
    {
        let mut block = lock(core.replay_block(device));
        (block.dram, block.rx_recv_max) = (Some(dram.clone()), info.rx_recv_max.unwrap_or_default());
    }
    // The ports the open STOPped may still report (a chain's UNDERFLOW, a continuous play's ACK), and words may still be on their way to an input: waited for, not trusted early (#142).
    settle(core, call, s, w.max(core.ticks(x3xx::RX_WAIT_MAX_NS))).map_err(fail)?;
    sweep(core, call, dram.shares.iter().copied().enumerate().collect()).map_err(fail)?;
    drain_readouts(core, call, tx.len()..tx.len() + rx.len(), info.rx_recv_max.unwrap_or_default()).map_err(fail)?;
    drain_and_discard(core, device).map_err(fail)?;
    prove(core, call, info, &dram, streams).map_err(fail)?;
    // The zeros are written after the sweep, so that no old word lands on them, and are the transmit ports' alone.
    if let Some(&first) = tx.first() {
        zero_write(core, call, &dram, first, done, fail)?;
    }
    // The rate set is compared once the graph is built (A7), for each Replay direction; the applied rate itself is `configure`'s read-back.
    if let Some(&channel) = tx.first() {
        core.check_rates(Dir::Tx, channel).map_err(fail)?;
    }
    if let Some(&channel) = rx.first() {
        core.check_rates(Dir::Rx, channel).map_err(fail)?;
    }
    zero_close(core, call, &tx, dram.zero).map_err(fail)
}

/// Records the zero region on the device's first transmit port and uploads it (UR-13d).
fn zero_write(core: &Core, call: &ReplayCall, dram: &Dram, first: usize, done: &mut Done, fail: impl Fn(DeviceError) -> ModuleError + Copy) -> Result<(), ModuleError> {
    check_record(dram, dram.zero.start, dram.zero.len, true).map_err(|e| rejected(format!("UR-13: {e}")))?;
    call.record(first, dram.zero.start, dram.zero.len).map_err(fail)?;
    done.recording = true;
    let zeros = vec![[0i16, 0i16]; REPLAY_ZERO_SAMPLES as usize];
    let sent = call.send(first, &zeros, Wall::from_secs(1)).map_err(fail)?;
    if sent != zeros.len() {
        return Err(rejected(format!("UR-13: the zero write sent {sent} of {} samples", zeros.len())));
    }
    landed(core, call, first, dram.zero.len).map_err(fail)?;
    done.recording = false;
    done.zero = Some(dram.zero);
    Ok(())
}

/// A live refusal after the open: every port and radio of the device STOPped again and settled, a begun record restarted, each port zero-closed once the zero region is written. A call's loss is the caller's to publish.
fn rollback(core: &Core, call: &ReplayCall, info: &ReplayInfo, w: i64, done: &Done) -> Result<(), DeviceError> {
    // Every one is tried: a STOP that fails without a loss must not leave the others running.
    let mut failed = None;
    let mut tried = |answer: Result<(), DeviceError>| match answer {
        Err(error) if !error.lost => {
            failed.get_or_insert(error);
            Ok(())
        }
        answer => answer,
    };
    tried(call.rx_stop(None))?;
    if done.recording {
        tried(call.restart(core.tx_ports_of(call.device())[0]))?;
    }
    for local in 0..info.ports {
        tried(call.stop_local(local))?;
    }
    if let Some(error) = failed {
        return Err(error);
    }
    let s = call.now()?;
    settle(core, call, s, w)?;
    match done.zero {
        Some(zero) => zero_close(core, call, &core.tx_ports_of(call.device()), zero),
        None => Ok(()),
    }
}
