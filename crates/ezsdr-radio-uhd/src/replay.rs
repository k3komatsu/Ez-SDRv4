//! The Replay surface of [`Device`](crate::Device) (UR-2c): the types its eleven methods take and return, and the pure rules both [`FakeDevice`](crate::FakeDevice) and
//! `UhdDevice` call, so that no rule is written twice (mech `radio-rule-implemented-twice`). Always compiled; the UHD backend is in `uhd.rs` (sub-step 2a-3).

use crate::device::{DeviceError, Dir, TxReport};

/// The block's async queue: UHD keeps one of 128 entries per BLOCK, not per port, and drops the oldest when it is full (`replay_block_control.cpp:83,835`).
pub const REPLAY_QUEUE: usize = 128;

/// Bytes of one `sc16` sample.
pub(crate) const SAMPLE_BYTES: u64 = 4;

/// What `replay_open` read from the block's registers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReplayInfo {
    /// The DRAM the block owns, in bytes.
    pub mem_bytes: u64,
    /// The bytes of one memory word; every offset and length is a multiple of it.
    pub word_bytes: u32,
    /// The block's ports.
    pub ports: usize,
    /// The largest samples-per-packet of the radios feeding a receive port; `None` without one.
    pub rx_packet: Option<u32>,
    /// The largest packet of the readout streamers, in samples; `None` without a receive port.
    pub rx_recv_max: Option<usize>,
}

/// What one Replay port does, set once at the open for the whole block (UR-2c). `roles[p]` is port `p`; ports past the table are `Unused`.
/// `slot` 0 is board A (Radio#0), 1 is board B (Radio#1); the channel numbers are the Device's own, under its current subdev specs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReplayRole {
    /// The port is not wired.
    Unused,
    /// The port plays into the transmit front end of channel `tx_channel`.
    Tx {
        /// The daughterboard slot.
        slot: usize,
        /// The Device's transmit channel.
        tx_channel: usize,
    },
    /// The port records the receive front end of channel `rx_channel`.
    Rx {
        /// The daughterboard slot.
        slot: usize,
        /// The slot's front end (the radio's output port).
        frontend: usize,
        /// The Device's receive channel.
        rx_channel: usize,
    },
}

/// One play command: `config_play(offset_bytes, buffer_bytes)` then `issue_stream_cmd(num_samps)` (two lengths: the region that is read cyclically, and how much is streamed).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReplayPlay {
    /// The port.
    pub port: usize,
    /// Where the region starts in DRAM, a multiple of the word.
    pub offset_bytes: u64,
    /// The region's length, a non-zero multiple of the word.
    pub buffer_bytes: u64,
    /// How many `sc16` samples this command streams; a whole number of words, and not zero.
    pub num_samps: u64,
    /// The device tick the command starts at; `None` starts it when the block gets to it. Behind a running no-EOB command the radio is still in its burst and the time is ignored (UR-2c).
    pub at: Option<i64>,
    /// `true`: `NUM_SAMPS_AND_DONE`, closing the burst with an end-of-burst; `false`: `NUM_SAMPS_AND_MORE`, a command of a lease chain.
    pub eob: bool,
}

/// What a play did: queued, or the command FIFO was full (UHD's `op_failed`, an expected answer and not an error).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlayOutcome {
    /// Accepted.
    Queued,
    /// The FIFO has no space; nothing was queued.
    QueueFull,
}

/// What a lease play made through `Bundle::replay_play_marked_of` did: the device's answer, or the caller's mark refused it before the device was called (`Provider::stop` took the booking's closing state, 8c-3). Not an error.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Played {
    /// The mark refused the play; the device was not called.
    Claimed,
    /// The device's own answer.
    Done(PlayOutcome),
}

/// What one `replay_poll` drained: the reports (`channel` is the port) and whether the queue was full, so that the oldest may have been dropped (F4).
#[derive(Clone, PartialEq, Debug)]
pub struct ReplayPoll {
    /// Oldest first.
    pub reports: Vec<TxReport>,
    /// `reports` filled the queue.
    pub full: bool,
    /// The record side's error codes (UHD's `rx_metadata_t` codes), oldest first; UHD sets neither their time nor their port.
    pub record: Vec<i32>,
}

/// What one `replay_recv` read of a port's readout.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReplayRecv {
    /// The first `samples` of the buffer are written; `tick` is the first one's time when the packet carries one.
    Packet {
        /// The samples written.
        samples: usize,
        /// The first sample's device tick.
        tick: Option<i64>,
        /// The command's last packet.
        eob: bool,
    },
    /// Nothing arrived within the timeout.
    Timeout,
    /// A packet was lost on the way (UHD's `out_of_sequence`).
    Sequence,
    /// Any other metadata error, by UHD's code.
    Other(i32),
}

impl ReplayPoll {
    /// The one place that decides `full`: the drained reports reached the queue's size.
    pub fn from_drained(reports: Vec<TxReport>) -> ReplayPoll {
        let full = reports.len() >= REPLAY_QUEUE;
        ReplayPoll { reports, full, record: Vec::new() }
    }
}

/// How far a Run's report stream can be trusted (F4): valid up to the last poll that was not full; a full poll may have lost reports, and no later poll makes them back.
#[derive(Clone, Copy, Default, Debug)]
pub struct ReplayWatch {
    valid_until: Option<i64>,
    lost: bool,
}

impl ReplayWatch {
    /// A poll made at device `tick`.
    pub fn observe(&mut self, tick: i64, poll: &ReplayPoll) {
        if poll.full {
            self.lost = true;
        } else if !self.lost {
            self.valid_until = Some(tick);
        }
    }

    /// The tick the reports are valid to, `None` before a clean poll.
    pub fn valid_until(&self) -> Option<i64> {
        self.valid_until
    }
}

/// The alignment and bounds rule of a region, written once (UR-2c): `offset` and `bytes` are word multiples, `bytes` is not zero and the region lies in the DRAM.
fn check_region(info: &ReplayInfo, what: &str, offset: u64, bytes: u64) -> Result<(), DeviceError> {
    let word = u64::from(info.word_bytes);
    if offset % word != 0 {
        return Err(DeviceError::failed(format!("UR-2c: {what}: offset {offset} is not a multiple of the {word}-byte word")));
    }
    if bytes == 0 || bytes % word != 0 {
        return Err(DeviceError::failed(format!("UR-2c: {what}: length {bytes} is not a non-zero multiple of the {word}-byte word")));
    }
    match offset.checked_add(bytes) {
        Some(end) if end <= info.mem_bytes => Ok(()),
        _ => Err(DeviceError::failed(format!("UR-2c: {what}: {offset}+{bytes} is past the {} bytes of memory", info.mem_bytes))),
    }
}

/// The rule of `replay_record`.
pub fn check_record(info: &ReplayInfo, offset_bytes: u64, bytes: u64) -> Result<(), DeviceError> {
    check_region(info, "record", offset_bytes, bytes)
}

/// The role of `port` in a table (`Unused` past its end).
pub(crate) fn role(roles: &[ReplayRole], port: usize) -> ReplayRole {
    roles.get(port).copied().unwrap_or(ReplayRole::Unused)
}

/// The rule of a role table both devices call (UR-3b), before anything is wired: no more roles than the block has ports, each channel where its device's subdev spec has it
/// (`spec[chan]` is `(slot, front end)`, `None` when unreadable), one transmit role to a slot and one receive role to a `(slot, front end)`.
pub fn check_roles(info: &ReplayInfo, roles: &[ReplayRole], tx_spec: &[Option<(usize, usize)>], rx_spec: &[Option<(usize, usize)>]) -> Result<(), DeviceError> {
    if roles.len() > info.ports {
        return Err(DeviceError::failed(format!("UR-13: the layout needs {} Replay ports and the device's block has {}", roles.len(), info.ports)));
    }
    for (port, &of_port) in roles.iter().enumerate() {
        let before = &roles[..port];
        match of_port {
            ReplayRole::Unused => {}
            ReplayRole::Tx { slot, tx_channel } => {
                let (at, _) = tx_spec.get(tx_channel).copied().flatten().ok_or_else(|| DeviceError::failed(format!("UR-3b: no transmit channel {tx_channel}")))?;
                if at != slot {
                    return Err(DeviceError::failed(format!("UR-3b: transmit channel {tx_channel} is slot {at}, not slot {slot}")));
                }
                if before.iter().any(|r| matches!(r, ReplayRole::Tx { slot: other, .. } if *other == slot)) {
                    return Err(DeviceError::failed(format!("UR-3b: slot {slot} has two transmit ports")));
                }
            }
            ReplayRole::Rx { slot, frontend, rx_channel } => {
                let (at, fe) = rx_spec.get(rx_channel).copied().flatten().ok_or_else(|| DeviceError::failed(format!("UR-3b: no receive channel {rx_channel}")))?;
                if (at, fe) != (slot, frontend) {
                    return Err(DeviceError::failed(format!("UR-3b: receive channel {rx_channel} is slot {at} front end {fe}, not slot {slot} front end {frontend}")));
                }
                if before.iter().any(|r| matches!(r, ReplayRole::Rx { slot: s, frontend: f, .. } if (*s, *f) == (slot, frontend))) {
                    return Err(DeviceError::failed(format!("UR-3b: slot {slot} front end {frontend} has two receive ports")));
                }
            }
        }
    }
    Ok(())
}

/// A second open of a live block takes the table it is wired for and no other: UHD connects a port once (`graph.cpp:153-198`).
pub(crate) fn check_same_roles(held: &[ReplayRole], roles: &[ReplayRole]) -> Result<(), DeviceError> {
    if roles.len() > held.len() || (0..held.len()).any(|port| role(roles, port) != role(held, port)) {
        return Err(DeviceError::failed("UR-3b: the Replay block is open with other roles; open the device again"));
    }
    Ok(())
}

/// An upload takes a port with the transmit role: no other has an upload streamer.
pub(crate) fn check_send_role(roles: &[ReplayRole], port: usize) -> Result<(), DeviceError> {
    if !matches!(role(roles, port), ReplayRole::Tx { .. }) {
        return Err(DeviceError::failed(format!("UR-3b: Replay port {port} has no transmit role")));
    }
    Ok(())
}

/// The first of `channels` that has a Replay role of this direction. An empty list is channel 0.
fn channel_with_role(roles: &[ReplayRole], dir: Dir, channels: &[usize]) -> Option<(&'static str, usize)> {
    let channels = if channels.is_empty() { &[0][..] } else { channels };
    let channel = channels.iter().copied().find(|&channel| {
        roles.iter().any(|role| match (dir, *role) {
            (Dir::Rx, ReplayRole::Rx { rx_channel: of_port, .. }) | (Dir::Tx, ReplayRole::Tx { tx_channel: of_port, .. }) => of_port == channel,
            _ => false,
        })
    })?;
    Some((if dir == Dir::Rx { "receive" } else { "transmit" }, channel))
}

/// A host streamer may not take a channel that a Replay port holds in the same direction: UHD refuses to reconnect the port (`graph.cpp:179-197`) and can cut the Replay's chain on the way out.
pub(crate) fn check_host_channels(roles: &[ReplayRole], dir: Dir, channels: &[usize]) -> Result<(), DeviceError> {
    match channel_with_role(roles, dir, channels) {
        Some((name, channel)) => Err(DeviceError::failed(format!("UR-3b: {name} channel {channel} has a Replay role; no host streamer takes it"))),
        None => Ok(()),
    }
}

/// The same rule asked the other way round: a Replay role may not take a channel on which the device ever opened a host streamer of that direction (`hosted`). A closed streamer is freed only when the last
/// call holding it returns, so its end is not followed.
pub(crate) fn check_streamer_channels(roles: &[ReplayRole], dir: Dir, hosted: &std::collections::BTreeSet<usize>) -> Result<(), DeviceError> {
    match hosted.iter().find_map(|&channel| channel_with_role(roles, dir, &[channel])) {
        Some((name, channel)) => Err(DeviceError::failed(format!("UR-3b: {name} channel {channel} has had a host streamer on this device; no Replay port takes it; open the device again"))),
        None => Ok(()),
    }
}

/// A play of a port with no role.
pub fn check_connected(port: usize, connected: bool) -> Result<(), DeviceError> {
    if !connected {
        return Err(DeviceError::failed(format!("UR-3b: Replay port {port} is not connected")));
    }
    Ok(())
}

/// A change of a subdev spec while a Replay port has a role.
pub fn check_spec_free(any_role: bool) -> Result<(), DeviceError> {
    if any_role {
        return Err(DeviceError::failed("UR-3b: the subdev spec cannot change while a Replay port has a role (set it before the block is opened)"));
    }
    Ok(())
}

/// A port the block has.
pub fn check_port(info: &ReplayInfo, port: usize) -> Result<(), DeviceError> {
    if port >= info.ports {
        return Err(DeviceError::failed(format!("UR-2b: Replay port {port} of {}", info.ports)));
    }
    Ok(())
}

/// The `(slot, front end)` of each channel of UHD's subdev markup (`A:0 B:0`: board A is slot 0, board B slot 1); `None` for a pair that is not one of these.
pub fn spec_places(markup: &str) -> Vec<Option<(usize, usize)>> {
    markup
        .split(' ')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (board, frontend) = pair.split_once(':')?;
            let slot = match board {
                "A" => 0,
                "B" => 1,
                _ => return None,
            };
            Some((slot, frontend.parse().ok()?))
        })
        .collect()
}

/// The count of `replay_rx_start`: UHD only warns at 0 and drops the command, and the count is 48 bits wide.
pub fn check_rx_count(radio_samples: u64) -> Result<(), DeviceError> {
    if radio_samples == 0 || radio_samples >> 48 != 0 {
        return Err(DeviceError::failed(format!("UR-2c: rx_start: {radio_samples} samples is not a count of 1 to 2^48 - 1")));
    }
    Ok(())
}

/// The buffer of `replay_recv` holds a whole packet (`ReplayInfo::rx_recv_max`): a shorter one would make UHD hand a packet out in fragments.
pub fn check_recv_buffer(len: usize, packet: usize) -> Result<(), DeviceError> {
    if len < packet {
        return Err(DeviceError::failed(format!("UR-2c: recv: a buffer of {len} samples is shorter than a packet of {packet}")));
    }
    Ok(())
}

/// The rule of `replay_play`: its region, and a `num_samps` that is a non-zero whole number of words (the FPGA drops a zero-word command silently; UHD truncates a partial word).
pub fn check_play(info: &ReplayInfo, play: &ReplayPlay) -> Result<(), DeviceError> {
    check_region(info, "play", play.offset_bytes, play.buffer_bytes)?;
    let bytes = play.num_samps.checked_mul(SAMPLE_BYTES);
    match bytes {
        Some(b) if b != 0 && b % u64::from(info.word_bytes) == 0 => Ok(()),
        _ => Err(DeviceError::failed(format!("UR-2c: play: {} samples is not a non-zero whole number of words", play.num_samps))),
    }
}
