//! The Replay surface of [`Device`](crate::Device) (UR-2c): the types its nine methods take and return, and the pure rules both [`FakeDevice`](crate::FakeDevice) and
//! `UhdDevice` call, so that no rule is written twice (mech `radio-rule-implemented-twice`). Always compiled; the UHD backend is in `uhd.rs` (sub-step 2a-3).

use crate::device::{DeviceError, TxReport};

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
}

/// Which front end a Replay port feeds: `slot` 0 is board A (Radio#0:0), 1 is board B (Radio#1:0); `tx_channel` is the Device's transmit channel number of that front end.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReplayLink {
    /// The Replay port.
    pub port: usize,
    /// The daughterboard slot.
    pub slot: usize,
    /// The transmit channel of the Device's current subdev spec that the slot's front end is.
    pub tx_channel: usize,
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
}

impl ReplayPoll {
    /// The one place that decides `full`: the drained reports reached the queue's size.
    pub fn from_drained(reports: Vec<TxReport>) -> ReplayPoll {
        let full = reports.len() >= REPLAY_QUEUE;
        ReplayPoll { reports, full }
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

/// The rule of `replay_connect` both devices call (UR-3b): the link's slot is the slot of its `tx_channel` in the device's transmit spec (`channel_slot`, `None` when the spec has no such channel).
pub fn check_link(link: &ReplayLink, channel_slot: Option<usize>) -> Result<(), DeviceError> {
    let slot = channel_slot.ok_or_else(|| DeviceError::failed(format!("UR-3b: no transmit channel {}", link.tx_channel)))?;
    if slot != link.slot {
        return Err(DeviceError::failed(format!("UR-3b: transmit channel {} is slot {slot}, not slot {}", link.tx_channel, link.slot)));
    }
    Ok(())
}

/// The rules of connecting that both devices call (UR-3b): a port connects once (UHD's graph refuses a second connect of an output port, `graph.cpp:179-198`, and a
/// `set_subdev_spec` leaves the Replay edges where they are, `multi_usrp_rfnoc.cpp:2834-2843`), so rebinding needs a new device and a transmit spec cannot change while a port is connected;
/// a play needs a connected port.
pub fn check_connect_once(port: usize, connected: bool) -> Result<(), DeviceError> {
    if connected {
        return Err(DeviceError::failed(format!("UR-3b: Replay port {port} is already connected (a port connects once)")));
    }
    Ok(())
}

/// A play of a port that was never connected.
pub fn check_connected(port: usize, connected: bool) -> Result<(), DeviceError> {
    if !connected {
        return Err(DeviceError::failed(format!("UR-3b: Replay port {port} is not connected")));
    }
    Ok(())
}

/// A change of the transmit subdev spec while a Replay port is connected.
pub fn check_spec_free(any_connected: bool) -> Result<(), DeviceError> {
    if any_connected {
        return Err(DeviceError::failed("UR-3b: the transmit subdev spec cannot change while a Replay port is connected (set it before connecting)"));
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

/// The slot of channel `chan` in UHD's subdev markup (`A:0 B:0`: board A is slot 0, board B slot 1).
pub fn spec_slot(markup: &str, chan: usize) -> Option<usize> {
    match markup.split(' ').filter(|pair| !pair.is_empty()).nth(chan)?.split(':').next()? {
        "A" => Some(0),
        "B" => Some(1),
        _ => None,
    }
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
