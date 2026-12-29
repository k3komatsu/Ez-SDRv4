//! Continuity derivation — `02-stream-contract.md` SC-30…SC-31d (Vision §23, §28).
//!
//! `ContinuityMap` and the per-channel validity it contains are derived by this
//! builder from block headers alone, and never assembled by hand (SC-30). Sink-side
//! derivation would let every Sink derive it differently, which is what Vision §28
//! forbids.

use serde::{Deserialize, Serialize};

use super::{BlockFlags, BlockHeader, DropCarry, StreamError};
use crate::id::ClockDomainId;
use crate::time::{Duration, TimeError, TimePoint};

/// What the **stream** lost or, for `Omitted`, left out on purpose. A derived set, which a minor may extend (SC-31, decision S16, OV-12c).
///
/// What the **link** lost is the separate `link_dropped` count, not a cause, so a
/// device overflow inside an interval that also lost a block to the link is still
/// reported as `OverflowRestart` with its sample count, beside a link-drop count of
/// one. Collapsing the two into a single cause loses the device's own diagnosis.
#[non_exhaustive]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GapCause {
    /// `GAP_BEFORE` alone (SC-31).
    Stream {},
    /// `RESTARTED`: a stream restart, as a UHD overflow produces (SC-31, OV-23a).
    OverflowRestart {},
    /// `SEQ_DISCONTINUITY`: transport sequence loss (SC-31).
    SequenceError {},
    /// `ALIGNMENT`: samples the device discarded to keep its channels aligned (SC-31).
    Alignment {},
    /// A jump with no gap flag on a lossy path (SC-31).
    LinkDrop {},
    /// `GAP_BEFORE` with `lost` less than the jump on a lossy path and no carry to
    /// explain the difference (SC-31).
    Mixed {
        /// What the stream itself reported losing.
        stream_lost: u64,
    },
    /// `GAP_BEFORE` with `OMITTED`, `lost` equal to the jump and no dropped block:
    /// samples a producer deliberately did not emit (SC-31).
    Omitted {},
    /// `GAP_BEFORE` with `lost` absent (SC-31).
    Unknown {},
}

/// An interval of missing samples in the stream (SC-30, Vision §28).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    /// Where the missing interval begins.
    pub start: TimePoint,
    /// Its extent in samples.
    pub len: u64,
    /// What the stream reported losing (or, for `Omitted`, leaving out), when known (SC-13).
    pub lost: Option<u64>,
    /// What the stream lost or left out (SC-31).
    pub cause: GapCause,
    /// How many blocks the link discarded inside the same interval. A block count,
    /// not a sample count: the samples the link lost are `len − lost`, and are
    /// unrecoverable when `lost` is absent. That is a real limit of what a dropped
    /// header can tell us, not an omission (SC-20b, SC-31).
    pub link_dropped: u32,
}

/// A channel that lost validity while the stream continued (SC-31d).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelGap {
    /// Which channel (SC-31d).
    pub channel: u16,
    /// Where the break begins (SC-31d).
    pub start: TimePoint,
    /// Its extent in samples (SC-31d).
    pub len: u64,
}

/// A contiguous run of valid samples on one channel (SC-30).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    /// First sample of the run.
    pub start: TimePoint,
    /// Its extent in samples.
    pub len: u64,
}

/// What a stream carried, per SampleClock. There is one map per SampleClock: a
/// block in another domain ends the map, and the Sink starts a new builder (SC-30).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContinuityMap {
    /// The SampleClock this map describes (SC-30).
    pub domain: ClockDomainId,
    /// The channel count, constant for the map (SC-30a).
    pub channels: u16,
    /// Per channel, the runs of valid samples (SC-14, SC-30).
    pub valid: Vec<Vec<Segment>>,
    /// Stream gaps, in order (SC-31).
    pub gaps: Vec<Gap>,
    /// Per-channel breaks, in order (SC-31d).
    pub channel_gaps: Vec<ChannelGap>,
    /// First sample the map accounts for: a first block's leading gap included (SC-30).
    pub first: TimePoint,
    /// Just past the last sample the map accounts for (SC-30).
    pub end: TimePoint,
}

/// Derives a [`ContinuityMap`] from block headers, incrementally (SC-30, decision S15).
///
/// The builder is told whether its path is lossless; on a lossless path a jump
/// without `GAP_BEFORE` is a contract violation, and on a drop-class path it is a
/// link-drop gap.
pub struct ContinuityBuilder {
    domain: ClockDomainId,
    channels: u16,
    lossless: bool,
    expected_next: Option<TimePoint>,
    first: Option<TimePoint>,
    end: Option<TimePoint>,
    /// Per channel: the segment currently being extended.
    open: Vec<Option<Segment>>,
    /// Per channel: closed segments.
    valid: Vec<Vec<Segment>>,
    /// Per channel: where a break remembered but not yet emitted began (SC-31d).
    pending: Vec<Option<TimePoint>>,
    /// The carries no Gap has recorded yet: one pushed with a contiguous block or
    /// with a rejected push, held whole for the next Gap or `finish` (SC-30b, SC-30c).
    pending_carry: DropCarry,
    gaps: Vec<Gap>,
    channel_gaps: Vec<ChannelGap>,
}

/// Ticks from `start` to `end` in `domain`, 0 when `end` is not later (SC-31d).
fn span(domain: ClockDomainId, start: TimePoint, end: TimePoint) -> u64 {
    end.checked_sub(start).and_then(|d| d.ticks_in(domain)).map_or(0, |n| n.max(0) as u64)
}

/// The cause a flag set and a `lost` count imply, `Mixed` aside (SC-31).
fn cause_from_flags(flags: BlockFlags, lost: Option<u64>) -> GapCause {
    if !flags.contains(BlockFlags::GAP_BEFORE) {
        GapCause::LinkDrop {}
    } else if flags.contains(BlockFlags::RESTARTED) {
        GapCause::OverflowRestart {}
    } else if flags.contains(BlockFlags::SEQ_DISCONTINUITY) {
        GapCause::SequenceError {}
    } else if flags.contains(BlockFlags::ALIGNMENT) {
        GapCause::Alignment {}
    } else if lost.is_some() {
        GapCause::Stream {}
    } else {
        GapCause::Unknown {}
    }
}

impl ContinuityBuilder {
    /// A builder for one SampleClock. `lossless` is false behind a drop-class link
    /// (SC-30).
    pub fn new(domain: ClockDomainId, channels: u16, lossless: bool) -> ContinuityBuilder {
        ContinuityBuilder {
            domain,
            channels,
            lossless,
            expected_next: None,
            first: None,
            end: None,
            open: vec![None; channels as usize],
            valid: vec![Vec::new(); channels as usize],
            pending: vec![None; channels as usize],
            pending_carry: DropCarry::default(),
            gaps: Vec::new(),
            channel_gaps: Vec::new(),
        }
    }

    /// A builder whose first block follows a known `start`: the sample after the last one of an earlier capture, or the capture's own start
    /// bound. A first block that begins later than `start` records the whole interval `[start, first)` as one Gap with the block's and the carry's
    /// counts and cause, instead of the zero-extent gap at the block that a builder with no known start records (SC-30b); a first block that
    /// begins at `start` records none, except for a `DropCarry` pushed with it, which is recorded in a zero-extent gap there (SC-30b), and it
    /// must not carry `GAP_BEFORE` (nothing is missing before it: `GapFlagWithoutJump`).
    ///
    /// Rule: SC-13, SC-30, SC-30b.
    pub fn starting_at(domain: ClockDomainId, channels: u16, lossless: bool, start: TimePoint) -> ContinuityBuilder {
        let mut builder = ContinuityBuilder::new(domain, channels, lossless);
        builder.expected_next = Some(start);
        builder
    }

    /// Folds one block header in, together with the [`DropCarry`] the link returned
    /// with that block (empty on a lossless path).
    ///
    /// A rejected push keeps the carry, so `finish` records it in this map: those
    /// samples belong to the domain and channel count that just ended (SC-30c).
    ///
    /// Rule: SC-12, SC-13, SC-14, SC-30, SC-30a, SC-30b, SC-30c, SC-31, SC-31c, SC-31d.
    pub fn push(&mut self, h: &BlockHeader, carry: DropCarry) -> Result<(), StreamError> {
        self.pending_carry.merge(carry);
        if h.first_sample_time.domain() != self.domain {
            // SC-30: a rate change starts a new SampleClock (TM-13c), not a gap.
            return Err(StreamError::DomainChanged { from: self.domain, to: h.first_sample_time.domain() });
        }
        if h.channels != self.channels {
            return Err(StreamError::ChannelsChanged { from: self.channels, to: h.channels });
        }
        // SC-30b: the carry's flags and counts merge into this block's.
        let carried = self.pending_carry;
        let flags = h.flags | carried.flags;
        let first = self.expected_next.is_none();
        // A builder made with a known start has an `expected_next` before its first block, but this is still the map's first block (SC-30b).
        let first_block = self.first.is_none();
        let lost = match (h.lost, carried.lost) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
        };
        let t = h.first_sample_time;
        let end = h.end_time()?;
        // SC-13: on the first block, `GAP_BEFORE` counts its `lost` back from its first
        // sample, so the gap is recorded there as at any other block (SC-30) — unless
        // blocks dropped before it leave the stream's origin unknown (SC-30b).
        let expected = match self.expected_next {
            Some(expected) => expected,
            None if h.flags.contains(BlockFlags::GAP_BEFORE) && carried.is_empty() => {
                let back = i64::try_from(h.lost.unwrap_or(0)).map_err(|_| TimeError::Overflow)?;
                t.checked_sub_duration(Duration::new(self.domain, back))?
            }
            None => t,
        };
        match t.try_cmp(expected)? {
            std::cmp::Ordering::Less => {
                return Err(StreamError::TimeOverlap { expected, got: t });
            }
            // `h.flags`, not the merged set: the claim being checked is the
            // **delivered block's**. A `GAP_BEFORE` the carry brought describes a
            // block the link dropped, which is exactly the case where the delivered
            // block is contiguous and correct.
            std::cmp::Ordering::Equal if !first && h.flags.contains(BlockFlags::GAP_BEFORE) => {
                return Err(StreamError::GapFlagWithoutJump);
            }
            // Contiguous, so there is no Gap to record the carry in; it is held whole
            // for the next one (SC-30b). A first block's carry is not: it is recorded
            // at the first block (below), never in a later Gap.
            std::cmp::Ordering::Equal if !h.flags.contains(BlockFlags::GAP_BEFORE) && !(first_block && !carried.is_empty()) => {}
            // A jump; a first block's `GAP_BEFORE` whose `lost` is absent, recorded as a
            // zero-extent gap at the block (SC-13); or a first block's carry, recorded
            // as a zero-extent gap at the block that keeps the known counts (SC-30b).
            _ => {
                let jump = t.checked_sub(expected)?.ticks_in(self.domain)? as u64;
                if !flags.contains(BlockFlags::GAP_BEFORE) && self.lossless {
                    return Err(StreamError::JumpWithoutGapFlag);
                }
                let cause = match cause_from_flags(flags, lost) {
                    GapCause::Stream {} if lost.is_some_and(|n| n < jump) && carried.blocks == 0 && !self.lossless => GapCause::Mixed { stream_lost: lost.unwrap_or(0) },
                    GapCause::Stream {} if flags.contains(BlockFlags::OMITTED) && lost == Some(jump) && carried.blocks == 0 => GapCause::Omitted {},
                    cause => cause,
                };
                self.gaps.push(Gap { start: expected, len: jump, lost, cause, link_dropped: carried.blocks });
                // Cleared only here, where a Gap carries it (SC-30b, SC-30c).
                self.pending_carry = DropCarry::default();
                // SC-31d: a pending break ends where the stream gap begins; the
                // samples after that belong to the stream's own Gap.
                self.flush_pending_at(expected);
                // A stream gap breaks every open segment, and emits no ChannelGap for
                // the channels it interrupts (SC-31b).
                self.close_open_segments();
            }
        }

        for c in 0..h.channels {
            let i = c as usize;
            if h.valid.is_set(c) {
                if let Some(start) = self.pending[i].take() {
                    // SC-31d: the break's extent is known now that the channel is back.
                    let len = span(self.domain, start, t);
                    self.channel_gaps.push(ChannelGap { channel: c, start, len });
                }
                match self.open[i].as_mut() {
                    Some(seg) => seg.len = span(self.domain, seg.start, end),
                    None => self.open[i] = Some(Segment { start: t, len: h.len as u64 }),
                }
            } else if let Some(seg) = self.open[i].take() {
                let at = seg.start.checked_add(Duration::new(self.domain, seg.len as i64))?;
                self.valid[i].push(seg);
                self.pending[i] = Some(at);
            } else if self.pending[i].is_none() && !self.valid[i].is_empty() {
                // SC-31c, SC-31d: valid earlier in the map (a closed segment), no segment open and no
                // break held: a stream gap closed the segment or ended the break, so a break starts
                // here, not at the last valid sample.
                self.pending[i] = Some(t);
            }
        }

        self.first.get_or_insert(expected);
        self.end = Some(end);
        self.expected_next = Some(end);
        Ok(())
    }

    fn close_open_segments(&mut self) {
        for i in 0..self.channels as usize {
            if let Some(seg) = self.open[i].take() {
                self.valid[i].push(seg);
            }
        }
    }

    fn flush_pending_at(&mut self, at: TimePoint) {
        for c in 0..self.channels {
            let i = c as usize;
            if let Some(start) = self.pending[i].take() {
                let len = span(self.domain, start, at);
                self.channel_gaps.push(ChannelGap { channel: c, start, len });
            }
        }
    }

    /// Closes the map. A carry that no delivered block follows is recorded as a
    /// zero-extent `Gap` at `expected_next`, carrying the cause derived from its
    /// flags, its `lost` where present, and its block count; the map's `end` does
    /// not move, because no sample after the last delivered one is accounted for.
    ///
    /// A channel that was valid somewhere in the map and is invalid at its end
    /// produces a `ChannelGap` running to the map's end; a channel that was never
    /// valid produces nothing, because never enabled is not a gap.
    ///
    /// Rule: SC-30c, SC-31c.
    pub fn finish(mut self, carry: DropCarry) -> ContinuityMap {
        let zero = TimePoint::new(self.domain, 0);
        let end = self.end.unwrap_or(zero);
        // What a contiguous push had to hold is carried forward, so the trailing Gap
        // takes it too — a stream whose last drop is followed by a contiguous block
        // and then ends has no other Gap to record it in.
        let mut carry = carry;
        carry.merge(self.pending_carry);
        if !carry.is_empty() {
            self.gaps.push(Gap {
                // SC-30c: **zero-extent**, and `end` does not move, because no
                // sample after the last delivered one is accounted for; §6's
                // pseudocode writes the same `0` (finding D15).
                start: self.expected_next.unwrap_or(end),
                len: 0,
                lost: carry.lost,
                cause: cause_from_flags(carry.flags, carry.lost),
                link_dropped: carry.blocks,
            });
        }
        for c in 0..self.channels {
            let i = c as usize;
            if let Some(start) = self.pending[i].take() {
                let len = span(self.domain, start, end);
                self.channel_gaps.push(ChannelGap { channel: c, start, len });
            }
            if let Some(seg) = self.open[i].take() {
                self.valid[i].push(seg);
            }
        }
        ContinuityMap { domain: self.domain, channels: self.channels, valid: self.valid, gaps: self.gaps, channel_gaps: self.channel_gaps, first: self.first.unwrap_or(zero), end }
    }
}

/// A jump computation that leaves the representable range is a time error, never a
/// panic (SC-30, TM-8).
impl From<TimeError> for StreamError {
    fn from(e: TimeError) -> StreamError {
        StreamError::Time(e)
    }
}
