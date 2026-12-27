//! The `x3xx` and `ideal` layout profiles the Mock presents (MR-3, design 33 D5).

use std::collections::BTreeMap;

use ezsdr_kernel::id::{MemoryDomainId, ResourceId};
use ezsdr_kernel::module_api::{CoerceReport, CoercionFidelity, EnvelopeFidelity, Fidelity, ModuleError, Requested, Resource, RfFidelity, TransportFidelity};
use ezsdr_kernel::spec::{Key, Value};
use ezsdr_kernel::stream::Direction;
use ezsdr_kernel::time::Rational;
use ezsdr_radio::channels;
use ezsdr_radio::x3xx;
use ezsdr_radio::{RadioEnvelope, TimingEnvelope};

/// The samples in one receive block (MR-3).
pub const BLOCK_LEN: u32 = 2_000;

/// Which profile the Mock presents (MR-3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProfileKind {
    /// The measured-envelope target for an X3xx (MR-3, design 33 D5).
    X3xx,
    /// A wide-range, no-latency test profile (MR-3).
    Ideal,
}

/// One profile (MR-3), described by its layout's numbered channel and stream keys.
#[derive(Clone, PartialEq, Debug)]
pub struct Profile {
    /// The selected profile (MR-3).
    pub kind: ProfileKind,
    /// The layout description, built once when the binding is read (RM-29).
    description: channels::Description,
    /// RM-30's defaults, the `effective` an unconstrained key takes (MR-5).
    defaults: BTreeMap<Key, Value>,
}

/// MR-44: the transmit path delay of the `x3xx` profile, in samples.
const X3XX_TX_PATH_DELAY: i64 = 45;

impl Profile {
    /// The profile of a binding, with the description built once from its layout (RM-29).
    pub(crate) fn new(kind: ProfileKind, layout: channels::Layout) -> Profile {
        let description = channels::Description::new(&layout, BLOCK_LEN);
        let defaults = description.defaults();
        Profile { kind, description, defaults }
    }

    pub(crate) fn channels(&self) -> &channels::Description {
        &self.description
    }

    /// The number of logical channels in this profile's direction (MR-3, RM-29).
    pub(crate) fn channel_count(&self, direction: Direction) -> usize {
        match direction {
            Direction::Rx => self.description.rx.len(),
            Direction::Tx => self.description.tx.len(),
        }
    }

    /// A channel's LO behaviour (RM-29) and MockRadio's own path delay (MR-44).
    pub(crate) fn channel_model_terms(&self, direction: Direction, channel: usize) -> (&str, i64) {
        // MR-44: the `x3xx` loop delay is a value of this simulation, not a claim about a radio; it is all on the transmit side.
        let (channel, delay) = match direction {
            Direction::Rx => (&self.description.rx[channel], 0),
            Direction::Tx => (&self.description.tx[channel], if self.kind == ProfileKind::X3xx { X3XX_TX_PATH_DELAY } else { 0 }),
        };
        (&channel.phase_behavior_on_retune, delay)
    }

    /// RM-30's defaults of this profile's key set (MR-5).
    pub(crate) fn defaults(&self) -> &BTreeMap<Key, Value> {
        &self.defaults
    }

    /// RM-29's tree of this profile (MR-4).
    pub(crate) fn tree(&self, device: &ResourceId, memory_domain: MemoryDomainId) -> Resource {
        self.description.tree(device, memory_domain)
    }

    /// RM-5's, RM-7's and RM-8's coercion of this profile's key set (MR-6, RM-30).
    pub(crate) fn coerce(&self, device: &ResourceId, request: &Requested) -> Result<CoerceReport, ModuleError> {
        self.description.coerce(device, request)
    }

    /// The number of the instance's receive streams (RM-29, MR-10).
    pub(crate) fn rx_streams(&self) -> usize {
        self.description.rx.len()
    }

    /// The number of the instance's transmit streams (RM-29).
    pub(crate) fn tx_streams(&self) -> usize {
        self.description.tx.len()
    }

    /// A stream's node path below the device (RM-29).
    pub(crate) fn stream_path(&self, direction: Direction, k: usize) -> String {
        let side = if direction == Direction::Rx { "rx" } else { "tx" };
        format!("{side}/s{k}")
    }

    /// The decimation of `rate` on `x3xx` (MR-7); `ideal` has an arbitrary integer rate.
    pub(crate) fn decimation(&self, rate: f64) -> Option<u64> {
        match self.kind {
            ProfileKind::X3xx => x3xx::decimation(x3xx::MASTER_CLOCK_HZ, rate),
            ProfileKind::Ideal => None,
        }
    }

    /// MR-35: the exact-zero samples a receive start at decimation `decimation` begins with on `x3xx` (`x3xx::rx_fill_samples`); none on `ideal`.
    pub(crate) fn rx_head_samples(&self, decimation: u64) -> i64 {
        match self.kind {
            ProfileKind::X3xx => x3xx::rx_fill_samples(decimation) as i64,
            ProfileKind::Ideal => 0,
        }
    }

    /// RM-29, RM-40: the Replay terms of a Replay radio, none for a host radio.
    pub(crate) fn replay_terms(&self) -> Option<x3xx::ReplayTxTerms> {
        self.description.replay
    }

    /// RM-29, RM-40: the receive Replay terms of a receive Replay radio, none for a host radio.
    pub(crate) fn rx_replay(&self) -> Option<x3xx::ReplayRxTerms> {
        self.description.rx_replay
    }

    /// RM-40: the packet `w_r` waits for, never the host path's.
    pub(crate) fn rx_replay_spp(&self) -> u64 {
        x3xx::RX_REPLAY_PACKET_SAMPLES
    }

    pub(crate) fn repeat_max_samples(&self) -> u64 {
        self.description.repeat_max_samples
    }

    pub(crate) fn repeat_align_samples(&self) -> u64 {
        self.description.repeat_align_samples
    }

    pub(crate) fn block_len(&self) -> u32 {
        BLOCK_LEN
    }

    /// One receive call, in samples, for RM-25's ready instant after a cut: on `x3xx` the
    /// longer of `block_len` and the X300's packet (`x3xx::RX_PACKET_SAMPLES`, UHD's
    /// `max_num_samps` at MTU 9000), as the UHD Module's; none on `ideal`, ready at receipt
    /// (MR-3, MR-18; spec 22, VH-4).
    pub(crate) fn rx_call_samples(&self) -> i64 {
        match self.kind {
            ProfileKind::X3xx => i64::from(self.block_len()).max(x3xx::RX_PACKET_SAMPLES as i64),
            ProfileKind::Ideal => 0,
        }
    }

    /// RM-17's receive wait `w` in root ticks at `ratio` root ticks a sample, `x3xx::rx_wait_ticks` over the Mock's own block and the X300's packet; `allowance_ticks` and `cap_ticks` are the
    /// delivery allowance and `x3xx::RX_WAIT_MAX_NS` in the caller's root ticks. `ideal` has no wait: an overrun on it loses nothing (MR-3, MR-21).
    pub(crate) fn rx_wait_ticks(&self, ratio: Rational, allowance_ticks: i64, cap_ticks: i64) -> i64 {
        match self.kind {
            ProfileKind::X3xx => x3xx::rx_wait_ticks(u64::from(self.block_len()), x3xx::RX_PACKET_SAMPLES, ratio, allowance_ticks, cap_ticks),
            ProfileKind::Ideal => 0,
        }
    }

    /// The delivery allowance after that call, in nanoseconds (MR-3).
    pub(crate) fn delivery_allowance_ns(&self) -> i64 {
        match self.kind {
            ProfileKind::X3xx => ezsdr_radio::x3xx::DELIVERY_ALLOWANCE_NS,
            ProfileKind::Ideal => 0,
        }
    }

    /// RM-14: the device lead, the declared command lead less the delivery allowance, that a booking's decision instant, its late
    /// verdict and its `SendAsap` placement read (the UHD Module's `DEVICE_LEAD_NS`).
    pub(crate) fn device_lead_ns(&self) -> i64 {
        self.description.timing.min_timed_command_lead_ns - self.delivery_allowance_ns()
    }

    pub(crate) fn timing(&self) -> TimingEnvelope {
        self.description.timing
    }

    pub(crate) fn fidelity(&self) -> Fidelity {
        match self.kind {
            ProfileKind::X3xx => {
                Fidelity { timing: EnvelopeFidelity::Envelope, continuity: EnvelopeFidelity::Envelope, coercion: CoercionFidelity::Grid, rf: RfFidelity::None, transport: TransportFidelity::None }
            }
            ProfileKind::Ideal => Fidelity::NONE,
        }
    }

    pub(crate) fn envelope(&self) -> RadioEnvelope {
        self.description.envelope()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T4 (OVR A2): the profile's receive wait is the vocabulary's on `x3xx` (one packet of 1 996 samples at the stream's rate plus the 3 ms allowance, at most 100 ms) and zero on `ideal`,
    /// in root ticks of a 1 GHz root: 1 MS/s 4 996 000, 10 MS/s 3 199 600, the grid's bottom (98 039.2 S/s, 10 200 ticks a sample) 23 359 200 (RM-17, MR-3).
    #[test]
    fn mr_3_the_x3xx_receive_wait_is_the_vocabulary_s_and_ideal_s_is_zero() {
        let element = || Value::List(vec![ezsdr_kernel::spec::Scalar::from("0:A:ubx:0")]);
        let selector = BTreeMap::from([(ezsdr_kernel::spec::Ident::parse("rx").unwrap(), element()), (ezsdr_kernel::spec::Ident::parse("tx").unwrap(), element())]);
        let x3xx = Profile::new(ProfileKind::X3xx, channels::from_selector_with(&selector, 1).unwrap());
        let ideal = Profile::new(ProfileKind::Ideal, channels::ideal_from_selector(&BTreeMap::new()).unwrap());
        for (ratio, expected) in [(1_000, 4_996_000), (100, 3_199_600), (10_200, 23_359_200)] {
            let ratio = Rational::new(ratio, 1).unwrap();
            assert_eq!(x3xx.rx_wait_ticks(ratio, 3_000_000, 100_000_000), expected, "x3xx at {ratio:?} ticks a sample");
            assert_eq!(ideal.rx_wait_ticks(ratio, 0, 100_000_000), 0, "ideal at {ratio:?} ticks a sample");
        }
    }
}
