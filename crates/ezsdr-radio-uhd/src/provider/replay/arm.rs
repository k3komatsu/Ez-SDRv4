//! The Replay radio's arm (UR-13, 8c-2b-2; per device since R3.1). The graph changes (the block's open, the ports' connects) precede every C API streamer, so this runs before the receive loop of `arm` and opens no
//! transmit streamer. The sequence: read the device time `s`, open the block (which STOPs every port itself, #142), check the DRAM plan, wait for the Stop window `s + W` and drain the reports a
//! port left playing gives, write the zero region, connect each port, compare the rate set, zero-play every port and wait for its matched `BurstAck`. A live refusal rolls back (every port STOPped
//! again and settled, a record restarted, a connected port zero-closed); a loss is published and nothing is called after it (UR-29). Each device that has a transmit channel is armed in turn, with its own block, plan and
//! ports (a device with none is never opened as a Replay device); a refusal on one device rolls back every device armed before it.
use std::time::Duration as Wall;

use ezsdr_kernel::module_api::ModuleError;
use ezsdr_radio::replay::{Dram, DramRefusal, plan_dram};
use ezsdr_radio::x3xx::{REPLAY_ZERO_SAMPLES, ReplayTxTerms, Slot};

use super::super::core::{Core, lock};
use super::super::{PreparedStream, open_refusal, refuse, rejected};
use super::block;
use super::call::ReplayCall;
use crate::device::{Device, DeviceError, Dir, TxCode};
use crate::replay::{PlayOutcome, ReplayInfo, ReplayLink, ReplayPlay};

/// How long a zero play's acknowledgement is waited for, in device time: the play is 8 192 samples, which is under a second down to 10 kS/s.
const ACK_BOUND: Wall = Wall::from_secs(2);
/// The longest single wait of a poll loop.
const STEP: Wall = Wall::from_millis(1);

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
    /// The ports connected so far.
    connected: Vec<usize>,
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

/// Waits until the device's time reaches `target` (the host clock waits, and the device's time is read each turn).
fn wait_until(core: &Core, call: &ReplayCall, target: i64) -> Result<(), DeviceError> {
    let host = core.device.host();
    loop {
        let now = call.now()?;
        if now >= target {
            return Ok(());
        }
        host.sleep(Wall::from_nanos(core.ns(target - now).max(1) as u64).min(STEP * 10));
    }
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
    loop {
        if call.fullness(port)? == bytes {
            return Ok(());
        }
        if call.now()? >= deadline {
            return Err(DeviceError::failed("UR-13: the zero region did not land in the device's memory in full"));
        }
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
        host.sleep(STEP);
    }
}

/// The ports' links: port `p` is the `p`-th transmit channel of the layout, on that channel's slot (RM-40).
fn link(core: &Core, port: usize) -> Result<ReplayLink, ModuleError> {
    let slot = core.description.tx[port].element.map(|element| element.slot).ok_or_else(|| rejected(format!("UR-13: transmit channel {port} has no slot")))?;
    Ok(ReplayLink { port, slot: usize::from(slot == Slot::B), tx_channel: port })
}

pub(crate) fn arm(core: &Core, streams: &[PreparedStream], devices: usize) -> Result<(), ModuleError> {
    let terms = core.description.replay.expect("a Replay radio");
    let fail = |error: DeviceError| refuse(core, error, |e| open_refusal(devices, e));
    let w = window(core, &terms, streams);
    // A Replay stream lives on one device: RM-39 refuses a stream across two at `validate`, so none reaches here.
    debug_assert!(
        streams.iter().all(|stream| stream.channels.iter().map(|port| core.tx_place(port as usize).0).collect::<Vec<_>>().windows(2).all(|pair| pair[0] == pair[1])),
        "RM-39: a stream across devices"
    );
    let mut armed: Vec<(usize, ReplayInfo, Done)> = Vec::new();
    let mut result = Ok(());
    for device in (0..devices).filter(|device| !core.tx_ports_of(*device).is_empty()) {
        let call = ReplayCall::new(core, device);
        // A block with no Replay image is the open's refusal, before anything on this device was changed: nothing to roll back there.
        let info = match call.open() {
            Ok(info) => info,
            Err(error) => {
                result = Err(fail(error));
                break;
            }
        };
        armed.push((device, info, Done::default()));
        let (_, info, done) = armed.last_mut().expect("just pushed");
        result = steps(core, &call, info, w, done, devices);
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

fn steps(core: &Core, call: &ReplayCall, info: &ReplayInfo, w: i64, done: &mut Done, devices: usize) -> Result<(), ModuleError> {
    let fail = |error: DeviceError| refuse(core, error, |e| open_refusal(devices, e));
    let device = call.device();
    let ports = core.tx_ports_of(device);
    // The open's STOPs are its last device calls and the graph work before them takes device time: `s` is read after it returned, inside the rolled-back steps, so `s + W` is never before the STOPs' own window.
    let s = call.now().map_err(fail)?;
    let dram = plan_dram(info.mem_bytes, u64::from(info.word_bytes), ports.len() as u64, 0, info.ports as u64).map_err(|refusal| match refusal {
        DramRefusal::PortsExceeded { needed, ports } => rejected(format!("UR-13: the layout needs {needed} Replay ports and the device's block has {ports}")),
        other => rejected(format!("UR-13: the device's DRAM has no Replay plan: {other:?}")),
    })?;
    let (share, word) = (dram.share_bytes, dram.word_bytes);
    let (profile_share, profile_word) = (core.description.repeat_max_samples * 4, core.description.repeat_align_samples * 4);
    // The profile declares the smallest share over the devices (RM-29): a device with fewer transmit channels has a larger one, which holds what the profile promises.
    if share < profile_share || word != profile_word {
        return Err(rejected(format!("UR-13: the device's DRAM plan (a share of {share} bytes, a {word}-byte word) is not the profile's ({profile_share} bytes, {profile_word}-byte word)")));
    }
    lock(core.replay_block(device)).dram = Some(dram.clone());
    // The ports the open STOPped may still report (a chain's UNDERFLOW, a continuous play's ACK): waited for, not trusted early (#142).
    settle(core, call, s, w).map_err(fail)?;
    check_record(&dram, dram.zero.start, dram.zero.len, true).map_err(|e| rejected(format!("UR-13: {e}")))?;
    let first = ports[0];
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
    for &port in &ports {
        call.connect(&link(core, port)?).map_err(fail)?;
        done.connected.push(port);
    }
    // The rate set is compared once the graph is built (A7); the applied rate itself is `configure`'s read-back.
    core.check_rates(Dir::Tx, ports[0]).map_err(fail)?;
    zero_close(core, call, &done.connected, dram.zero).map_err(fail)
}

/// A live refusal after the open: every port of the device STOPped again and settled, a begun record restarted, each connected port zero-closed. A call's loss is the caller's to publish.
fn rollback(core: &Core, call: &ReplayCall, info: &ReplayInfo, w: i64, done: &Done) -> Result<(), DeviceError> {
    if done.recording {
        call.restart(core.tx_ports_of(call.device())[0])?;
    }
    for local in 0..info.ports {
        call.stop_local(local)?;
    }
    let s = call.now()?;
    settle(core, call, s, w)?;
    match done.zero {
        Some(zero) => zero_close(core, call, &done.connected, zero),
        None => Ok(()),
    }
}
