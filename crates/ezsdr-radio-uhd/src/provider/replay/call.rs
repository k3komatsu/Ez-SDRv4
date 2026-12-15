//! The one way the Provider calls a Replay method (UR-3b, UR-29; mech `loss-checked-apart-from-call`): every call checks the loss first and holds no lock across the device call. The loss answer is the one
//! `DeviceError` of the Replay layer (`lost: true`); the caller publishes it (`Core::publish_loss`). No other file of the Provider names a Replay method of the device (`rp2b_s11a`).
use std::time::Duration as Wall;

use super::super::core::Core;
use crate::device::{DeviceError, Iq};
use crate::replay::{PlayOutcome, Played, ReplayInfo, ReplayLink, ReplayPlay, ReplayPoll};

/// The calls of one device's Replay block (R3.1: a stream lives on one device). A port in these calls is the stream's port, the layout's transmit channel (`Core::tx_place`); the call makes it the device's own
/// port, and a `ReplayPoll`'s `channel` is the device's own (the block router maps it back, `block::drain`).
pub(crate) struct ReplayCall<'a> {
    core: &'a Core,
    device: usize,
}

impl<'a> ReplayCall<'a> {
    pub fn new(core: &'a Core, device: usize) -> ReplayCall<'a> {
        ReplayCall { core, device }
    }

    pub fn device(&self) -> usize {
        self.device
    }

    /// The device's own port of the stream's port `port`.
    fn local(&self, port: usize) -> usize {
        let (device, local) = self.core.tx_place(port);
        debug_assert_eq!(device, self.device, "port {port} is on device {device}");
        local
    }

    /// One call: the loss answer when the Provider knows the device lost, else the call's own. No lock is held across the device call (UR-3b: a send waiting on the link blocks no other call, and a loss
    /// is published without waiting for one); a loss published after the check is refused by the `Bundle`'s admission, which closes atomically with it, and by the device's own check under its lock.
    fn run<T>(&self, call: impl FnOnce(&crate::bundle::Bundle, usize) -> Result<T, DeviceError>) -> Result<T, DeviceError> {
        if self.core.is_lost() {
            return Err(DeviceError::lost_before_call());
        }
        // A test holds a thread here, between the check and the call: the race a published loss runs (`rp2b_s11b`).
        self.core.probe("replay_call_checked", None);
        call(&self.core.device, self.device)
    }

    /// The device's time in root ticks, checked like a Replay call (the watch's tick and the Stop window's wait read it).
    pub fn now(&self) -> Result<i64, DeviceError> {
        self.run(|bundle, device| bundle.time_now_of(device))
    }

    pub fn open(&self) -> Result<ReplayInfo, DeviceError> {
        self.run(|bundle, device| bundle.replay_open_of(device))
    }

    /// `link` names the stream's port, which is its transmit channel too (the slot is the layout's).
    pub fn connect(&self, link: &ReplayLink) -> Result<(), DeviceError> {
        let local = ReplayLink { port: self.local(link.port), tx_channel: self.local(link.tx_channel), ..*link };
        self.run(|bundle, device| bundle.replay_connect_of(device, &local))
    }

    pub fn record(&self, port: usize, offset_bytes: u64, bytes: u64) -> Result<(), DeviceError> {
        let port = self.local(port);
        self.run(|bundle, device| bundle.replay_record_of(device, port, offset_bytes, bytes))
    }

    pub fn send(&self, port: usize, samples: &[Iq], timeout: Wall) -> Result<usize, DeviceError> {
        let port = self.local(port);
        self.run(|bundle, device| bundle.replay_send_of(device, port, samples, timeout))
    }

    pub fn fullness(&self, port: usize) -> Result<u64, DeviceError> {
        let port = self.local(port);
        self.run(|bundle, device| bundle.replay_fullness_of(device, port))
    }

    pub fn restart(&self, port: usize) -> Result<(), DeviceError> {
        let port = self.local(port);
        self.run(|bundle, device| bundle.replay_record_restart_of(device, port))
    }

    pub fn play(&self, play: &ReplayPlay) -> Result<PlayOutcome, DeviceError> {
        // A test's synchronisation point before the call's loss check (UR-29a).
        self.core.probe("replay_play", None);
        let local = ReplayPlay { port: self.local(play.port), ..*play };
        self.run(|bundle, device| bundle.replay_play_of(device, &local))
    }

    /// A lease play whose caller marks it once the `Bundle` admitted it (`Bundle::replay_play_marked_of`).
    pub fn play_marked(&self, play: &ReplayPlay, mark: impl FnOnce() -> bool) -> Result<Played, DeviceError> {
        self.core.probe("replay_play", None);
        let local = ReplayPlay { port: self.local(play.port), ..*play };
        self.run(|bundle, device| bundle.replay_play_marked_of(device, &local, mark))
    }

    pub fn stop(&self, port: usize) -> Result<(), DeviceError> {
        let port = self.local(port);
        self.run(|bundle, device| bundle.replay_stop_of(device, port))
    }

    /// A STOP of the device's own port `local`, which the layout may have no channel for (the open's and a rollback's STOP of every port of the block).
    pub fn stop_local(&self, local: usize) -> Result<(), DeviceError> {
        self.run(|bundle, device| bundle.replay_stop_of(device, local))
    }

    pub fn poll(&self) -> Result<ReplayPoll, DeviceError> {
        self.run(|bundle, device| bundle.replay_poll_of(device))
    }
}
